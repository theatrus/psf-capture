//! Attended commissioning measurements. The survey never writes a mount model.
use crate::{DeviceId, PierSide, PlateSolution};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct SurveyRequest {
    pub camera: DeviceId,
    /// Seconds per unsaved frame.
    pub seconds: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum SurveyCommand {
    /// Single-use ID from the latest acknowledged preview.
    Start {
        id: String,
    },
    Stop {
        id: String,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(tag = "stage", rename_all = "snake_case")]
pub enum SurveyStage {
    Preview {},
    Slewing { point: u8 },
    Solving { point: u8 },
    Done {},
    Stopped {},
    Failed { reason: String },
}

impl SurveyStage {
    pub fn active(&self) -> bool {
        matches!(self, Self::Slewing { .. } | Self::Solving { .. })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct SurveySample {
    pub sequence: u64,
    pub midpoint_ms: u64,
    pub hour_angle: f64,
    pub solution: PlateSolution,
    /// Signed tangent-plane offsets from the commanded apparent position.
    pub west_arcsec: f64,
    pub north_arcsec: f64,
    pub separation_arcsec: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct SurveyPoint {
    /// The exact apparent coordinates approved for this slew.
    pub ra_hours: f64,
    pub dec_degrees: f64,
    pub azimuth: f64,
    pub altitude: f64,
    /// Excluded before the survey started.
    pub blocked: Option<String>,
    /// The frame was unusable. Never included in the statistics.
    pub problem: Option<String>,
    pub sample: Option<SurveySample>,
}

/// Single-side, first-order equatorial pointing terms. Errors are formal
/// one-sigma uncertainties, not bounds on unmodelled mechanical effects.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct SurveyFit {
    pub cone_arcsec: f64,
    pub cone_sigma_arcsec: f64,
    pub polar_arcsec: f64,
    pub polar_sigma_arcsec: f64,
    pub residual_rms_arcsec: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct SurveyStats {
    pub used: u8,
    pub median_arcsec: f64,
    pub rms_arcsec: f64,
    pub worst_arcsec: f64,
    pub mean_west_arcsec: f64,
    pub mean_north_arcsec: f64,
    pub fit: Option<SurveyFit>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct PointingSurvey {
    pub id: String,
    pub request: SurveyRequest,
    pub mount: DeviceId,
    pub pier_side: Option<PierSide>,
    pub previewed_at_ms: u64,
    pub expires_at_ms: u64,
    pub started_at_ms: Option<u64>,
    pub ended_at_ms: Option<u64>,
    pub stage: SurveyStage,
    pub points: Vec<SurveyPoint>,
    pub stats: Option<SurveyStats>,
}
