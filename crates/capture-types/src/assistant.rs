//! An uncorrected drift sample and optional Dec backlash check. Each
//! result is part of its GuidingFinished journal entry.
use crate::{GuideDirection, GuideSettings};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub struct AssistantRequest {
    /// Guide camera and exposure. Requires a good, matching calibration.
    pub settings: GuideSettings,
    /// Sample for 15 to 1800 seconds. Recommendations require 120 s.
    pub duration_seconds: u32,
    /// Opt in to an additional north/south pulse test after sampling.
    #[serde(default)]
    pub backlash: bool,
}

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct GuideAssistant {
    pub duration_seconds: u32,
    pub backlash: bool,
    pub elapsed_seconds: u32,
    pub samples: u32,
    pub drift: Option<GuideDrift>,
    pub pulses: u32,
    pub pulse_ms: u32,
    pub direction: Option<GuideDirection>,
    pub result: Option<DecBacklash>,
    pub recommendation: Option<GuideAdvice>,
    pub complete: bool,
}

/// Drift in guide camera pixels per minute, fast motion in pixels RMS.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct GuideDrift {
    pub ra_per_min: f64,
    pub dec_per_min: f64,
    pub ra_rms: f64,
    pub dec_rms: f64,
    pub polar_error_arcmin: Option<f64>,
    pub snr: f64,
}

/// Measurements can be inconclusive. Never offer a correction on those.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct DecBacklash {
    pub pixels: f64,
    pub milliseconds: i32,
    pub sigma_ms: f64,
    pub problem: Option<String>,
    /// Measured positions in pixels on the Dec axis, in order of travel.
    pub north: Vec<f64>,
    pub south: Vec<f64>,
}

/// Recommendations only. Capture never changes the profile automatically.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct GuideAdvice {
    pub min_seconds: f64,
    pub max_seconds: f64,
    pub ra_min_move: f64,
    pub dec_min_move: f64,
    pub backlash_ms: Option<i32>,
}
