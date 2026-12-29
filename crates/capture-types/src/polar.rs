//! Attended polar alignment from plate solves at constant declination.
use crate::DeviceId;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub struct PolarRequest {
    pub camera: DeviceId,
    /// Seconds per unsaved solve frame.
    pub seconds: f64,
    /// Right ascension in degrees per step, positive east, negative west.
    pub step_degrees: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum PolarCommand {
    Start { request: PolarRequest },
    Finish { started_at_ms: u64 },
    Stop { started_at_ms: u64 },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct PolarAdjustment {
    /// Positive raises the pole. Negative lowers it.
    pub raise_arcmin: f64,
    /// Direction to move the visible end of the axis, positive east.
    pub east_arcmin: f64,
    /// Great circle distance to the true pole.
    pub error_arcmin: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(tag = "stage", rename_all = "snake_case")]
pub enum PolarStage {
    Solving { point: u8 },
    Slewing { point: u8 },
    Adjusting {},
    Done {},
    Stopped {},
    Failed { reason: String },
}

impl PolarStage {
    pub fn ended(&self) -> bool {
        matches!(self, Self::Done {} | Self::Stopped {} | Self::Failed { .. })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct PolarAlignment {
    pub request: PolarRequest,
    pub mount: DeviceId,
    pub started_at_ms: u64,
    pub measured_at_ms: Option<u64>,
    pub stage: PolarStage,
    pub solves: u32,
    pub before: Option<PolarAdjustment>,
    pub current: Option<PolarAdjustment>,
}
