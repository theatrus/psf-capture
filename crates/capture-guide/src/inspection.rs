//! Star profiles for the console. Only the tiny association between a
//! measurement and its frame is made on the guide thread. Finding a
//! candidate and rendering previews are on-demand work for the caller.
use super::{Guider, Shared};
use capture_device::{Frame, frame::bin};
use capture_types::{DeviceId, GuideStage, ImageType, StarSource};
use tomoshibi::{
    FindMode, GuideFrame, Star,
    autofind::{AutoFindParams, Saturation, auto_find},
    star::find_near,
};

pub(crate) enum Selection {
    Lock(Box<Frame>, Star),
    Calibration(f64, f64),
}

impl Shared {
    pub(crate) fn calibration_star(&self, x: f64, y: f64) {
        if let Some(live) = self.lock().as_mut() {
            live.inspection = Some(Selection::Calibration(x, y));
        }
    }
    pub(crate) fn lock_star(&self, pair: Option<(Frame, Star)>) {
        if let Some(live) = self.lock().as_mut() {
            live.inspection = pair.map(|(frame, star)| Selection::Lock(Box::new(frame), star));
        }
    }
}

pub struct Inspection {
    pub frame: Frame,
    pub source: StarSource,
    measured: Option<Star>,
    near: Option<(f64, f64)>,
}

impl Guider {
    /// With a live lock the camera may already be ahead of the guider.
    /// Serve the exact exposure named by the step until the next one.
    pub fn inspect(&self, camera: &DeviceId) -> Option<Inspection> {
        let device = self.rig.get(&camera.0)?;
        let live = self.shared.lock();
        let now = self.shared.now.borrow();
        let guiding = now
            .guiding
            .as_ref()
            .filter(|g| &g.request.settings.camera == camera);
        let mut near = None;
        let mut frame = device.frame()?;
        let mut measured = None;
        let source = if let (Some(live), Some(g)) = (live.as_ref(), guiding) {
            if matches!(g.stage, GuideStage::Focusing {}) {
                StarSource::Paused
            } else if g.lost_since_ms.is_some() || matches!(g.stage, GuideStage::StarLost {}) {
                StarSource::Lost
            } else {
                match &live.inspection {
                    Some(Selection::Lock(observed, star)) => {
                        frame = observed.as_ref().clone();
                        measured = Some(*star);
                        StarSource::Locked
                    }
                    Some(Selection::Calibration(x, y))
                        if matches!(g.stage, GuideStage::Calibrating { .. }) =>
                    {
                        near = Some((*x, *y));
                        StarSource::Calibrating
                    }
                    _ => StarSource::Waiting,
                }
            }
        } else {
            match frame.summary.image_type {
                ImageType::Light => StarSource::Candidate,
                ImageType::Guide => StarSource::Last,
                _ => return None,
            }
        };
        Some(Inspection {
            frame,
            source,
            measured,
            near,
        })
    }
}

impl Inspection {
    /// Use the guide engine's measurement unmodified. During calibration
    /// the engine reports a position. Re-measure near it on the displayed
    /// frame. A plain preview has no lock, so offer a candidate only.
    pub fn star(&self) -> Option<Star> {
        let result = match self.source {
            StarSource::Locked => self.measured,
            StarSource::Calibrating => self.near.and_then(|(x, y)| measure(&self.frame, x, y)),
            StarSource::Candidate => candidate(&self.frame),
            _ => None,
        };
        result.filter(|s| {
            s.was_found()
                && s.x >= 0.
                && s.y >= 0.
                && s.x < self.frame.width as f64
                && s.y < self.frame.height as f64
                && [s.snr, s.mass, s.hfd].iter().all(|v| v.is_finite())
        })
    }

    pub fn saturated(star: &Star) -> bool {
        star.result == tomoshibi::FindResult::Saturated || star.peak == u16::MAX
    }
}

pub(crate) fn candidate(frame: &Frame) -> Option<Star> {
    // Bound the size of the guide engine's search workspace even on a
    // full-frame main camera. Always report the native centroid and HFD.
    let factor = frame.width.max(frame.height).div_ceil(2048);
    let (width, height, pixels) = bin(frame, factor);
    let guide = GuideFrame::new(width, height, pixels.into_owned()).ok()?;
    let result = auto_find(
        &guide,
        &AutoFindParams {
            saturation: Saturation::Detect,
            ..Default::default()
        },
    )
    .ok()?;
    let star = result.stars.first()?.star;
    if factor == 1 {
        return Some(star);
    }
    let full = |p: f64| (p + 0.5) * factor as f64 - 0.5;
    measure(frame, full(star.x), full(star.y))
}

pub(crate) fn measure(frame: &Frame, x: f64, y: f64) -> Option<Star> {
    if !(x >= 0. && y >= 0. && x < frame.width as f64 && y < frame.height as f64) {
        return None;
    }
    let left = (x as usize).saturating_sub(32);
    let top = (y as usize).saturating_sub(32);
    let w = 65.min(frame.width - left);
    let h = 65.min(frame.height - top);
    let pixels = (top..top + h)
        .flat_map(|row| {
            let i = row * frame.width + left;
            &frame.pixels[i..i + w]
        })
        .copied()
        .collect();
    let window = GuideFrame::new(w, h, pixels).ok()?;
    let limits = AutoFindParams::default();
    let mut star = find_near(
        &window,
        limits.search_region,
        x - left as f64,
        y - top as f64,
        FindMode::Centroid,
        limits.min_hfd,
        limits.max_hfd,
        0,
    );
    star.x += left as f64;
    star.y += top as f64;
    Some(star)
}
