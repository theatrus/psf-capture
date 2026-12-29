//! One on-demand rolling preview per daemon. No camera claims, writes or
//! changes to plan counts. A different run, filter or view starts afresh.
use super::{ApiError, AppState, Capture, IntoResponse, Path, Response, State, header, ok};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use capture_device::{Frame, images::Images};
use capture_imaging::{stack::Stack, worker::Worker};
use capture_types::{FrameSummary, ImageType, StackPreview};
use std::{
    path::{Path as FilePath, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::{sync::Mutex, time::Instant};

const RECENT: usize = 128;
const BACKFILL: usize = 8;
const MAX_LIGHTS: u32 = 512;
const IDLE: Duration = Duration::from_secs(10 * 60);

#[derive(Clone, Default)]
pub(crate) struct Cache {
    program: Option<PathBuf>,
    slot: Arc<Mutex<Slot>>,
}

#[derive(Default)]
struct Slot {
    session: Option<Session>,
    sweeping: bool,
}

struct Session {
    renderer: Renderer,
    report: StackPreview,
    used: Instant,
}

enum Renderer {
    Worker(Box<Worker>),
    Embedded(Stack),
}

impl Renderer {
    fn new(program: Option<&FilePath>) -> Self {
        match program {
            Some(program) => Self::Worker(Box::new(Worker::for_stack(program.into()))),
            None => Self::Embedded(Stack::default()),
        }
    }

    fn add(&mut self, frame: &Frame, count: u32) -> Result<bool, String> {
        match self {
            Self::Worker(worker) => worker.stack_add(frame, count),
            Self::Embedded(stack) => stack.push(
                count,
                frame.width,
                frame.height,
                &frame.pixels,
                frame.sensor.bayer.is_some(),
            ),
        }
    }

    fn image(&mut self, count: u32) -> Result<Vec<u8>, String> {
        match self {
            Self::Worker(worker) => worker.stack_preview(count),
            Self::Embedded(stack) => stack.preview(count),
        }
    }
}

impl Cache {
    pub(crate) fn new(program: PathBuf) -> Self {
        Self {
            program: Some(program),
            ..Self::default()
        }
    }

    // A weak reference keeps neither the worker nor the rig alive.
    fn expire(&self) {
        let weak = Arc::downgrade(&self.slot);
        tokio::spawn(async move {
            let mut delay = IDLE;
            loop {
                tokio::time::sleep(delay).await;
                let Some(slot) = weak.upgrade() else { return };
                let mut guard = slot.lock().await;
                let Some(session) = guard.session.as_ref() else {
                    guard.sweeping = false;
                    return;
                };
                delay = IDLE.saturating_sub(session.used.elapsed());
                if delay.is_zero() {
                    guard.sweeping = false;
                    let expired = guard.session.take();
                    drop(guard);
                    tokio::task::spawn_blocking(move || drop(expired));
                    return;
                }
            }
        });
    }
}

fn compatible(light: &FrameSummary, candidate: &FrameSummary) -> bool {
    let same_run = match (&light.run_frame, &light.plan_series) {
        (Some((start, _)), None) => {
            candidate
                .run_frame
                .is_some_and(|(other, _)| other == *start)
                && candidate.plan_series.is_none()
        }
        (None, Some(series)) => {
            candidate.plan_series.as_ref() == Some(series) && candidate.run_frame.is_none()
        }
        _ => false,
    };
    same_run
        && light.image_type == ImageType::Light
        && candidate.image_type == ImageType::Light
        && light.backend == candidate.backend
        && light.filter == candidate.filter
        && light.object == candidate.object
        && light.width == candidate.width
        && light.height == candidate.height
        && light.bayer == candidate.bayer
        && light.settings == candidate.settings
        && light.exposure_seconds == candidate.exposure_seconds
}

pub(crate) async fn show(
    State(s): State<AppState>,
    Path(id): Path<u64>,
) -> Result<Response, ApiError> {
    let latest = Capture::find(&s, id)?;
    let frame = latest
        .frame
        .as_deref()
        .filter(|f| compatible(f, f))
        .ok_or_else(|| ApiError::BadRequest("Choose a saved run light".into()))?;
    let images = s
        .rig
        .images()
        .cloned()
        .ok_or_else(|| ApiError::NotFound("No image folder".into()))?;
    // A cancelled request must not free the slot until the blocking work
    // finishes. Limit waiting behind another console's registration.
    let mut slot = tokio::time::timeout(Duration::from_secs(8), s.stacks.slot.clone().lock_owned())
        .await
        .map_err(|_| ApiError::TooMany("Stack busy".into()))?;
    let mut recent: Vec<_> = s
        .rig
        .journal()
        .captures(Some(&latest.camera), Some(latest.seq), RECENT)
        .map_err(|e| ApiError::Internal(e.to_string()))?
        .into_iter()
        .filter_map(Capture::from_entry)
        .filter(|capture| {
            capture
                .frame
                .as_deref()
                .is_some_and(|f| compatible(frame, f))
        })
        .take(BACKFILL)
        .collect();
    recent.insert(0, latest);
    if !slot.sweeping {
        slot.sweeping = true;
        s.stacks.expire();
    }
    let program = s.stacks.program.clone();
    let report = tokio::task::spawn_blocking(move || {
        let session = update(
            slot.session.take(),
            program.as_deref(),
            images.as_ref(),
            recent,
        )?;
        let report = session.report.clone();
        slot.session = Some(session);
        Ok::<_, ApiError>(report)
    })
    .await
    .map_err(|e| ApiError::Internal(e.to_string()))??;
    Ok(([(header::CACHE_CONTROL, "no-store")], ok(report)).into_response())
}

fn update(
    session: Option<Session>,
    program: Option<&FilePath>,
    images: &dyn Images,
    mut newest_first: Vec<Capture>,
) -> Result<Session, ApiError> {
    // Continuity requires the last considered ID in the matching subset.
    // A missed update, a process restart or a backwards jump can rebuild
    // from at most eight saved lights, never the whole night.
    let next = session.and_then(|s| {
        let n = newest_first.iter().position(|c| c.id == s.report.id)?;
        (s.report.accepted + s.report.skipped + n as u32 <= MAX_LIGHTS).then_some((s, n))
    });
    let mut session = if let Some((mut existing, n)) = next {
        existing.used = Instant::now();
        if n == 0 {
            return Ok(existing);
        }
        newest_first.truncate(n);
        existing
    } else {
        newest_first.truncate(BACKFILL);
        let head = &newest_first[0];
        Session {
            renderer: Renderer::new(program),
            used: Instant::now(),
            report: StackPreview {
                id: head.id,
                camera: head.camera.clone(),
                first_id: 0,
                accepted: 0,
                skipped: 0,
                latest_accepted: false,
                exposure_seconds: 0.,
                filter: head.frame.as_ref().and_then(|f| f.filter.clone()),
                jpeg: String::new(),
            },
        }
    };
    let count = &mut session.report;
    let mut unreadable = false;
    for capture in newest_first.into_iter().rev() {
        count.id = capture.id;
        count.latest_accepted = false;
        let expected = capture.frame.as_deref().expect("run light");
        if expected.mount_moved || expected.guide_lost {
            count.skipped += 1;
            continue;
        }
        let Ok(frame) =
            images.load_verified(&capture.saved, capture.id, &capture.camera, Some(expected))
        else {
            unreadable = true;
            count.skipped += 1;
            continue;
        };
        // Never register pixels with a different crop, bin or CFA. Also
        // honor flags carried by the image on older journal revisions.
        if expected.settings != frame.summary.settings || expected.bayer != frame.summary.bayer {
            unreadable = true;
            count.skipped += 1;
            continue;
        }
        if frame.summary.mount_moved || frame.summary.guide_lost {
            count.skipped += 1;
            continue;
        }
        if session
            .renderer
            .add(&frame, count.accepted)
            .map_err(ApiError::Internal)?
        {
            if count.accepted == 0 {
                count.first_id = capture.id;
            }
            count.accepted += 1;
            count.latest_accepted = true;
            count.exposure_seconds += expected.exposure_seconds;
        } else {
            count.skipped += 1;
        }
    }
    if count.accepted == 0 {
        return Err(ApiError::BadRequest(
            if unreadable {
                "Check saved files"
            } else {
                "No aligned lights"
            }
            .into(),
        ));
    }
    count.jpeg = STANDARD.encode(
        session
            .renderer
            .image(count.accepted)
            .map_err(ApiError::Internal)?,
    );
    session.used = Instant::now();
    Ok(session)
}

#[cfg(test)]
mod tests {
    use super::*;
    use capture_device::{Sensor, Shot};
    use capture_types::ExposureSettings;

    #[test]
    fn require_one_series_and_matching_light_settings() {
        let mut a = Frame::new(
            1,
            1,
            vec![1],
            Shot {
                sequence: 1,
                seconds: 10.,
                image_type: ImageType::Light,
                started_at_ms: 1001,
                sensor: Sensor::default(),
            },
        )
        .unwrap()
        .summary;
        assert!(!compatible(&a, &a));
        a.run_frame = Some((1000, 1));
        a.filter = Some("Ha".into());
        a.object = Some("M 42".into());
        let mut b = a.clone();
        b.run_frame = Some((1000, 2));
        assert!(compatible(&a, &b));
        b.run_frame = Some((1001, 1));
        assert!(!compatible(&a, &b));
        b.run_frame = None;
        b.plan_series = Some((1000, "core".into()));
        assert!(!compatible(&a, &b));
        a.plan_series = b.plan_series.clone();
        assert!(!compatible(&a, &b));
        a.run_frame = None;
        assert!(compatible(&a, &b));
        for other in [
            FrameSummary {
                plan_series: Some((1000, "outer".into())),
                ..a.clone()
            },
            FrameSummary {
                image_type: ImageType::Dark,
                ..a.clone()
            },
            FrameSummary {
                exposure_seconds: 20.,
                ..a.clone()
            },
            FrameSummary {
                object: None,
                ..a.clone()
            },
            FrameSummary {
                filter: Some("OIII".into()),
                ..a.clone()
            },
            FrameSummary {
                bayer: Some("RGGB".into()),
                ..a.clone()
            },
            FrameSummary {
                settings: Some(ExposureSettings {
                    bin: Some(2),
                    ..Default::default()
                }),
                ..a.clone()
            },
        ] {
            assert!(!compatible(&a, &other), "{other:?}");
        }
    }
}
