//! A paired focus survey records both directions before making a suggestion.
use crate::{AutofocusRequest, FocusCurve, FocusDirection, FocusPoint};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub struct BacklashRequest {
    pub request: AutofocusRequest,
    /// Two or three complete outward/inward pairs.
    pub pairs: u32,
    /// Operator's check of compensation in the driver or focuser.
    /// Unknown suppresses a software overshoot recommendation.
    #[serde(default)]
    pub firmware: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct BacklashReport {
    pub pairs: u32,
    pub firmware: Option<bool>,
    pub approach: Option<FocusDirection>,
    pub overshoot: u32,
    /// Unmeasured steps before the first point after a reversal.
    pub preload: u32,
    /// Only true after the start position has been read back.
    pub restored: bool,
    /// The live points and curve are on the enclosing run.
    pub direction: Option<FocusDirection>,
    pub sweeps: Vec<FocusSweep>,
    pub estimate: Option<BacklashEstimate>,
    pub warning: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct FocusSweep {
    pub direction: FocusDirection,
    pub points: Vec<FocusPoint>,
    pub curve: Option<FocusCurve>,
    pub temperature_c: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct BacklashEstimate {
    /// Mean outward minus inward vertex, in motor steps.
    pub steps: f64,
    /// Uncertainty of one pair, including repeatability and fit error.
    pub uncertainty: f64,
    pub approach: FocusDirection,
    pub overshoot: Option<u32>,
    pub advice: FocusAdvice,
}

/// A single repeatable change to try on the next sweep. Never applied
/// automatically. The signal is from Seiza's flux-ranked star summaries.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct FocusAdvice {
    pub step: u32,
    pub step_limited: bool,
    pub seconds: f64,
    pub exposure_limited: bool,
    /// The 20th brightest star in the frame nearest best focus.
    pub snr20: Option<f64>,
    /// Vertex standard deviation divided by the sampled step. Lower is better.
    pub relative_error: Option<f64>,
}
