//! What a run leaves beside its frames.

use capture_types::{AutofocusRun, FocusDirection, FrameStats};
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
