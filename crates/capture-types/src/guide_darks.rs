//! Guide-camera calibration frames. Corrections never affect science frames.
use super::{DeviceId, ExposureSettings};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum GuideDarkMode {
    #[default]
    Off,
    Dark,
    Defects,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum GuideDarkAction {
    /// The operator must cover the camera first, including shutterless cameras.
    Build {
        camera: DeviceId,
        seconds: f64,
        frames: u32,
        covered: bool,
    },
    Cancel {
        id: u64,
    },
    Select {
        id: u64,
        mode: GuideDarkMode,
    },
    Discard {
        id: u64,
    },
}

/// One stack of covered frames, with settings as read from the camera.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct GuideDark {
    /// Unique across builds, in Unix milliseconds.
    pub id: u64,
    pub camera: DeviceId,
    pub model: String,
    pub exposure_ms: u32,
    pub frames: u32,
    pub width: u32,
    pub height: u32,
    pub settings: Option<ExposureSettings>,
    pub gain: Option<i64>,
    pub offset: Option<i64>,
    pub temperature_c: Option<f64>,
    pub median: u16,
    pub hot: u32,
    pub cold: u32,
    pub mode: GuideDarkMode,
    pub problem: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct GuideDarkJob {
    pub id: u64,
    pub camera: DeviceId,
    pub exposure_ms: u32,
    pub total: u32,
    pub done: u32,
    pub active: bool,
    pub stopping: bool,
    pub problem: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct GuideDarks {
    pub items: Vec<GuideDark>,
    pub job: Option<GuideDarkJob>,
    pub problem: Option<String>,
}

/// What was used on the most recent frame, or why the guider used raw pixels.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct GuideCorrection {
    pub id: u64,
    pub mode: GuideDarkMode,
    pub problem: Option<String>,
}
