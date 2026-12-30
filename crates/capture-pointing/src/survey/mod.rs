//! Attended pointing survey. Preview cannot claim or command devices.
//! A single-use preview fixes the mount, camera and exact list of slews.
mod fit;
mod grid;
pub(super) mod model;
mod run;

use super::{Pointing, polar::tracking, rejected};
use capture_astro::separation_arcsec;
use capture_device::{Claim, DeviceError, DeviceHandle, EndClaim, Rig, frame::now_ms};
use capture_types::{
    Connection, DeviceClass, DeviceCommand, DeviceState, EventKind, JournalRecord, MountState,
    PointingSurvey, SurveyCommand, SurveyEquipment, SurveyRequest, SurveyStage,
};
use grid::{Grid, Position, location};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

type Site = (f64, f64);
type Result<T> = std::result::Result<T, DeviceError>;
const NAME: &str = "Pointing survey";
const EXPIRES: Duration = Duration::from_secs(120);
const MAX_TIME: Duration = Duration::from_secs(30 * 60);

struct Preview {
    report: PointingSurvey,
    grid: Grid,
    origin: Position,
    checked: Instant,
}

#[derive(Default)]
pub(super) struct State {
    preview: Option<Preview>,
    last: Option<PointingSurvey>,
    end: Option<EndClaim>,
}

impl State {
    pub(super) fn restore(rig: &Rig) -> Self {
        let mut state = Self::default();
        if let Ok(Some(entry)) = rig.journal().last_of("pointing_survey")
            && let JournalRecord::PointingSurvey { survey } = entry.record
        {
            let mut report = *survey;
            if report.stage.active() {
                report.interrupted = Some(capture_types::SurveyInterruption {
                    at_ms: entry.at_ms,
                    stage: report.stage.clone(),
                });
                report.stage = SurveyStage::Failed {
                    reason: "Daemon restarted. Check mount".into(),
                };
                report.ended_at_ms = Some(now_ms());
                let _ = record(rig, &report);
            }
            state.last = Some(report);
        }
        state
    }
}

fn lock(state: &Mutex<State>) -> MutexGuard<'_, State> {
    state.lock().unwrap_or_else(|p| p.into_inner())
}

fn record(rig: &Rig, report: &PointingSurvey) -> Result<()> {
    rig.record(JournalRecord::PointingSurvey {
        survey: Box::new(report.clone()),
    })
    .map(|_| ())
    .map_err(|e| DeviceError::Failed(format!("Cannot save pointing survey. {e}")))
}

fn publish(rig: &Rig, report: &PointingSurvey) {
    rig.bus().publish(EventKind::PointingSurvey {
        survey: Box::new(report.clone()),
    });
}

fn current(mount: &DeviceHandle) -> Result<MountState> {
    if mount
        .snapshot()
        .read_at
        .is_none_or(|t| t.elapsed() > Duration::from_secs(15))
    {
        return rejected("Wait for a fresh mount position");
    }
    let state = tracking(mount)?;
    if state.controls.is_some_and(|c| !c.slew || !c.abort) {
        return rejected("Survey needs slew and abort controls");
    }
    Ok(state)
}

fn check_position(at: Position, expected: Position) -> Result<()> {
    if separation_arcsec((at.0 * 15., at.1), (expected.0 * 15., expected.1)) > 120. {
        return rejected("Mount moved. Check position");
    }
    Ok(())
}

fn equipment(
    rig: &Rig,
    request: &SurveyRequest,
    mount: &DeviceHandle,
    at: &MountState,
) -> Result<SurveyEquipment> {
    let camera = rig
        .get(&request.camera.0)
        .ok_or_else(|| DeviceError::Rejected("Connect the camera".into()))?;
    let Some(DeviceState::Camera(c)) = camera.snapshot().state else {
        return rejected("Wait for camera details");
    };
    Ok(SurveyEquipment {
        mount_name: mount.info().name.clone(),
        mount_backend: mount.info().backend,
        mount_model: at.model.clone(),
        camera_name: camera.info().name.clone(),
        camera_backend: camera.info().backend,
        camera_model: c.model,
    })
}

impl Pointing {
    pub fn survey(&self) -> Option<PointingSurvey> {
        lock(&self.survey).last.clone()
    }

    fn survey_mount(&self, request: &SurveyRequest) -> Result<(&DeviceHandle, Site)> {
        if !(0.1..=30.).contains(&request.seconds) {
            return rejected("Use 0.1–30 s exposures");
        }
        let site = self
            .rig
            .site()
            .ok_or_else(|| DeviceError::Rejected("Set the site first".into()))?;
        let camera = self
            .rig
            .get(&request.camera.0)
            .filter(|c| c.info().class == DeviceClass::Camera)
            .ok_or_else(|| DeviceError::Rejected("Select a camera".into()))?;
        if camera.snapshot().connection != Connection::Connected {
            return rejected("Connect the camera");
        }
        let mount = self
            .rig
            .behind(&request.camera, DeviceClass::Mount)
            .ok_or_else(|| DeviceError::Rejected("Connect a mount".into()))?;
        let now = now_ms();
        grid::dark(site, now, now + MAX_TIME.as_millis() as u64)?;
        camera.may(&DeviceCommand::look(request.seconds))?;
        Ok((mount, site))
    }

    pub fn preview_survey(&self, request: SurveyRequest) -> Result<PointingSurvey> {
        self.rig.available_path(&request.camera)?;
        let (mount, site) = self.survey_mount(&request)?;
        let at = current(mount)?;
        let now = now_ms();
        let grid = Grid::new(site, &at, now)?;
        let origin = location(&at);
        let report = PointingSurvey {
            equipment: Some(equipment(&self.rig, &request, mount, &at)?),
            review: None,
            interrupted: None,
            id: uuid::Uuid::new_v4().to_string(),
            request,
            mount: mount.id().clone(),
            pier_side: at.pier_side,
            previewed_at_ms: now,
            expires_at_ms: now + EXPIRES.as_millis() as u64,
            started_at_ms: None,
            ended_at_ms: None,
            stage: SurveyStage::Preview {},
            points: grid.preview(mount, origin, now),
            stats: None,
        };
        let mut state = lock(&self.survey);
        if state.end.is_some() {
            return rejected("Survey in progress");
        }
        state.preview = Some(Preview {
            report: report.clone(),
            grid,
            origin,
            checked: Instant::now(),
        });
        Ok(report)
    }

    pub fn survey_command(&self, command: SurveyCommand) -> Result<PointingSurvey> {
        let mut state = lock(&self.survey);
        let id = match command {
            SurveyCommand::Start { id } => id,
            SurveyCommand::Stop { id } => {
                if let (Some(end), Some(report)) = (&state.end, &state.last)
                    && report.id == id
                {
                    end.cancel();
                    return Ok(report.clone());
                }
                return rejected("No matching survey");
            }
        };
        if state.end.is_some() {
            return rejected("Survey in progress");
        }
        let Some(preview) = state.preview.as_ref().filter(|p| p.report.id == id) else {
            return rejected("Preview the grid again");
        };
        if preview.checked.elapsed() >= EXPIRES
            || !(preview.report.previewed_at_ms..preview.report.expires_at_ms).contains(&now_ms())
        {
            return rejected("Preview expired. Check the grid again");
        }
        let mut report = preview.report.clone();
        let camera = &report.request.camera;
        let mut devices = vec![camera.clone()];
        devices.extend(self.rig.light_path(camera).iter().map(|d| d.id().clone()));
        let claim = Claim::take(self.rig.clone(), devices, NAME)?;
        let (mount, site) = self.survey_mount(&report.request)?;
        let grid = preview.grid;
        if site != grid.site || mount.id() != &report.mount {
            return rejected("Setup changed. Preview again");
        }
        let at = current(mount)?;
        let now = now_ms();
        if report.equipment.as_ref() != Some(&equipment(&self.rig, &report.request, mount, &at)?) {
            return rejected("Equipment changed. Preview again");
        }
        grid.same_side(&at, now)?;
        check_position(location(&at), preview.origin)?;
        let mut from = location(&at);
        let mut first = None;
        for (i, point) in report
            .points
            .iter()
            .enumerate()
            .filter(|(_, p)| p.blocked.is_none())
        {
            first.get_or_insert(i);
            let to = grid::target(point);
            grid.path(mount, from, to, now)?;
            from = to;
        }
        let Some(first) = first else {
            return rejected("No clear positions");
        };
        report.stage = SurveyStage::Slewing {
            point: (first + 1) as u8,
        };
        report.started_at_ms = Some(now);
        record(&self.rig, &report)?;
        *state = State {
            preview: None,
            last: Some(report.clone()),
            end: Some(claim.end()),
        };
        publish(&self.rig, &report);
        drop(state);
        run::start(self, claim, grid, location(&at), report.clone());
        Ok(report)
    }
}
