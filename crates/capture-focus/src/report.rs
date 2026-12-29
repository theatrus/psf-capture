//! What a run leaves beside its frames.

use capture_device::Rig;
use capture_types::{AutofocusRun, FocusDirection, FrameStats, FrameSummary, JournalRecord};
use serde::{Deserialize, Serialize};

/// The report's name in the run's folder.
pub const FILE: &str = "run.json";
/// Rises when a reader of the last version could misread the report.
pub const VERSION: u32 = 1;

/// A run with everything needed to go through it again: the frames are
/// files beside it, and this has where each was taken and what was found.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Report {
    pub version: u32,
    /// What wrote it.
    pub software: String,
    pub run: AutofocusRun,
    /// Missing in reports written before detector and fit provenance.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub measurement: Option<Measurement>,
    /// The end of the focuser's travel. It starts at 0.
    pub max_position: i32,
    /// The direction moves end in, and how far one the other way goes past
    /// its target first.
    pub approach: Option<FocusDirection>,
    pub overshoot: u32,
    /// Every frame, in the order they were taken.
    pub frames: Vec<ReportFrame>,
    /// Where no frame was taken, since the end of travel left no room to
    /// take up the backlash.
    pub skipped: Vec<i32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReportFrame {
    /// The camera's number for it.
    pub sequence: u64,
    /// Its file, in the report's folder. None if it could not be saved.
    pub file: Option<String>,
    pub purpose: Purpose,
    /// With the file name relative to this report for portable replays.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame: Option<FrameSummary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub receipt: Option<Receipt>,
    /// As the focuser reported it.
    pub position: i32,
    pub temperature_c: Option<f64>,
    /// What was measured. None if the run ended first, or if `problem`
    /// says why it could not be.
    pub stats: Option<FrameStats>,
    pub problem: Option<String>,
}

/// What a run took a frame for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Purpose {
    /// The size of the stars before anything moved.
    Start,
    /// A point of the curve.
    Point,
    /// Whether best focus is as good as the curve says.
    Check,
}

/// Exact measurement profile used by the in-process and worker paths.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Measurement {
    pub detector: String,
    pub profile: String,
    #[serde(default)]
    pub star_profile: capture_types::StarProfile,
    pub defocus: bool,
    pub min_stars: u32,
    pub step: f64,
    pub max_outliers: usize,
    pub confidence: f64,
    pub min_r_squared: f64,
    pub max_hfr_ratio: f64,
    pub patience: usize,
    pub max_points: usize,
}

impl Measurement {
    pub(super) fn of(step: i32, star_profile: capture_types::StarProfile) -> Self {
        let rules = focus_curve::Rules::new(f64::from(step));
        Self {
            detector: "seiza-stars 0.8.0".into(),
            profile: "Hocus Focus 4".into(),
            star_profile,
            defocus: true,
            min_stars: super::FEWEST_STARS,
            step: rules.step,
            max_outliers: rules.max_outliers,
            confidence: rules.confidence,
            min_r_squared: super::LEAST_R_SQUARED,
            max_hfr_ratio: super::WORSE,
            patience: super::PATIENCE,
            max_points: super::MOST_POINTS,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Receipt {
    pub bytes: u64,
    pub sha256: String,
}

impl Receipt {
    pub(super) fn of(rig: &Rig, frame: &FrameSummary) -> Option<Self> {
        let entry = rig.journal().capture(frame.capture_id?).ok()??;
        let JournalRecord::FrameSaved {
            file,
            bytes,
            sha256,
            ..
        } = entry.record
        else {
            return None;
        };
        (Some(file) == frame.file).then_some(Self { bytes, sha256 })
    }
}

#[test]
fn detector_version_matches_the_pinned_dependency() {
    let name = Measurement::of(100, Default::default()).detector;
    let (detector, version) = name.split_once(' ').unwrap();
    let lock = include_str!("../../../Cargo.lock").replace("\r\n", "\n");
    assert!(lock.contains(&format!("name = \"{detector}\"\nversion = \"{version}\"")));
}
