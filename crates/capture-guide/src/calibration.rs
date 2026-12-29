//! The calibrations guiding has made, kept from one night to the next.
//!
//! Each side of the pier has its own. The camera is upside down on the
//! other one, and whether the mount's declination axis then turns the other
//! way too differs from mount to mount, which PHD2 leaves to a setting.
//! Another calibration takes a few minutes, once, and cannot be set wrong.

use crate::plain;
use capture_types::{DeviceId, GuideCalibration, PierSide};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use tomoshibi::calibration::CalibrationIssue;
use tomoshibi::saved_calibration::{RestoreAdvisory, RestoreContext, SavedCalibration};
use tomoshibi::transform;

/// How much the image scale may differ from a calibration's.
const SAME_SCALE: f64 = 0.05;

/// One camera's calibration.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Stored {
    pub camera: DeviceId,
    pub mount: DeviceId,
    pub scale_arcsec: Option<f64>,
    /// Of the frames it was made on, in pixels.
    pub frame: (usize, usize),
    pub made_at_ms: u64,
    /// Journal sequence and physical angle when this calibration was made.
    #[serde(default)]
    pub rotation: Option<(u64, Option<f64>)>,
    pub saved: SavedCalibration,
}

/// What a calibration has to fit to be used again.
pub(crate) struct Fits<'a> {
    pub rotation: Option<(u64, Option<f64>)>,
    pub camera: &'a DeviceId,
    pub mount: &'a DeviceId,
    /// None if the mount does not say.
    pub pier_side: Option<PierSide>,
    pub scale_arcsec: Option<f64>,
    pub frame: (usize, usize),
    pub guide_rate: Option<f64>,
}

/// tomoshibi's name for a side of the pier.
pub(crate) fn guider_side(side: Option<PierSide>) -> transform::PierSide {
    match side {
        Some(PierSide::East) => transform::PierSide::East,
        Some(PierSide::West) => transform::PierSide::West,
        None => transform::PierSide::Unknown,
    }
}

impl Stored {
    /// The camera, and the side of the pier it was made on.
    fn key(&self) -> (DeviceId, &'static str) {
        (self.camera.clone(), side(self.saved.original_pier_side))
    }

    fn fits(&self, now: &Fits) -> bool {
        let scale = match (self.scale_arcsec, now.scale_arcsec) {
            (Some(then), Some(now)) => (then / now - 1.0).abs() <= SAME_SCALE,
            (then, now) => then == now,
        };
        let context = RestoreContext {
            guide_speeds: now.guide_rate.map(|rate| (rate, rate)),
            ..RestoreContext::default()
        };
        let slower = |a: &RestoreAdvisory| matches!(a, RestoreAdvisory::GuideSpeedsChanged { .. });
        scale
            && self.rotation == now.rotation
            && self.mount == *now.mount
            && self.frame == now.frame
            && !self.saved.check(&context).iter().any(slower)
    }

    /// The calibration, for people.
    pub fn summary(&self) -> GuideCalibration {
        let c = &self.saved.calibration;
        let problem = match self.saved.issue {
            CalibrationIssue::None => None,
            CalibrationIssue::Steps => Some("Too few calibration steps"),
            CalibrationIssue::Orthogonality => Some("Axes out of square"),
            CalibrationIssue::Rates => Some("Unexpected RA and Dec rates"),
            CalibrationIssue::Different => Some("Large change from last calibration"),
        };
        let details = &self.saved.details;
        GuideCalibration {
            ra_steps: u32::try_from(details.ra_step_count).ok(),
            dec_steps: u32::try_from(details.dec_step_count).ok(),
            axis_error: c.has_dec().then_some(details.orthogonality_error),
            pier_side: match self.saved.original_pier_side {
                transform::PierSide::East => Some(PierSide::East),
                transform::PierSide::West => Some(PierSide::West),
                transform::PierSide::Unknown => None,
            },
            made_at_ms: self.made_at_ms,
            ra_degrees: c.x_angle.to_degrees(),
            dec_degrees: c.y_angle.to_degrees(),
            ra_rate: c.x_rate * 1000.0,
            dec_rate: c.has_dec().then_some(c.y_rate * 1000.0),
            declination: c.declination.map(f64::to_degrees),
            problem: problem.map(Into::into),
        }
    }
}

/// A side of the pier, as a file's name ends.
fn side(side: transform::PierSide) -> &'static str {
    match side {
        transform::PierSide::East => "-east",
        transform::PierSide::West => "-west",
        transform::PierSide::Unknown => "",
    }
}

/// Each guide camera's last calibration on each side of the pier.
#[derive(Default)]
pub(crate) struct Calibrations {
    folder: OnceLock<PathBuf>,
    known: Mutex<BTreeMap<(DeviceId, &'static str), Stored>>,
}

impl Calibrations {
    pub fn keep_in(&self, folder: PathBuf) {
        let _ = self.folder.set(folder);
    }

    /// Where the guide logs go.
    pub fn folder(&self) -> Option<&PathBuf> {
        self.folder.get()
    }

    fn file(&self, (camera, side): &(DeviceId, &str)) -> Option<PathBuf> {
        let folder = self.folder.get()?;
        Some(folder.join(format!("calibration-{}{side}.json", plain(camera))))
    }

    /// The camera's calibration on the side the mount is on, if it still
    /// holds.
    pub fn find(&self, fits: &Fits) -> Option<Stored> {
        let known = self.known.lock().unwrap_or_else(|p| p.into_inner());
        let key = (fits.camera.clone(), side(guider_side(fits.pier_side)));
        let stored = known.get(&key).cloned().or_else(|| {
            let text = fs::read(self.file(&key)?).ok()?;
            serde_json::from_slice::<Stored>(&text)
                .inspect_err(|e| tracing::warn!(error = %e, "a calibration cannot be read"))
                .ok()
        })?;
        // two names may make the same file
        (stored.key() == key && stored.fits(fits)).then_some(stored)
    }

    /// Keeps a calibration in place of the camera's last one on that side.
    pub fn keep(&self, stored: &Stored) {
        let mut known = self.known.lock().unwrap_or_else(|p| p.into_inner());
        let key = stored.key();
        known.insert(key.clone(), stored.clone());
        let Some(file) = self.file(&key) else {
            return;
        };
        let write = || -> std::io::Result<()> {
            if let Some(folder) = file.parent() {
                fs::create_dir_all(folder)?;
            }
            // one that is cut short must not take the old one's place
            let new = file.with_extension("new");
            fs::write(&new, serde_json::to_vec_pretty(stored)?)?;
            fs::rename(&new, &file)
        };
        if let Err(e) = write() {
            tracing::warn!(file = %file.display(), error = %e, "the calibration could not be kept");
        }
    }
}
