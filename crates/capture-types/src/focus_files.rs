//! Focus storage. All public actions use journal IDs or a short-lived
//! preview, never a file path supplied by the client.
use crate::DeviceId;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum FocusFileCommand {
    Protect { run: u64, protected: bool },
    Preview { runs: Vec<u64> },
    Remove { preview: String },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct FocusFileChange {
    pub camera: DeviceId,
    /// Sequence of the terminal autofocus report.
    pub run: u64,
    pub protected: bool,
    /// Cumulative capture IDs retired for this run.
    pub removed: Vec<u64>,
    pub removed_bytes: u64,
    /// A crash between intent and confirmation always blocks another deletion.
    pub pending: bool,
    pub problem: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct FocusFiles {
    pub id: u64,
    pub camera: DeviceId,
    pub started_at_ms: u64,
    pub folder: String,
    pub frames: u32,
    pub bytes: u64,
    pub protected: bool,
    pub removed: u32,
    pub blocked: Option<String>,
    pub problem: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct FocusFilePage {
    pub runs: Vec<FocusFiles>,
    pub before: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct FocusCleanup {
    pub preview: Option<String>,
    pub expires_at_ms: Option<u64>,
    pub runs: Vec<FocusFiles>,
    /// Frames in the preview, or files actually removed on confirmation.
    pub frames: u32,
    pub bytes: u64,
}
