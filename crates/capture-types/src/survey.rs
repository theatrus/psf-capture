//! Attended commissioning measurements. The survey never writes a mount model.
use crate::{Backend, DeviceId, PierSide, PlateSolution, PositionState};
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

/// The instruments in use at the start of this survey. No driver addresses.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct SurveyEquipment {
    pub camera_name: String,
    pub camera_backend: Backend,
    pub camera_model: Option<String>,
    pub mount_name: String,
    pub mount_backend: Backend,
    pub mount_model: Option<String>,
}

/// Clearance sampled along the nominal route immediately before dispatch.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct SurveyPath {
    pub checked_ms: u64,
    pub from_ra_hours: f64,
    pub from_dec_degrees: f64,
    pub samples: u16,
    pub lowest_deg: f64,
    pub highest_deg: f64,
}

/// A reported position is distinct from a requested target and raw encoders.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct SurveyReference {
    pub started_ms: u64,
    pub exposure_seconds: f64,
    pub observed_ms: u64,
    pub mount_ra_hours: f64,
    pub mount_dec_degrees: f64,
    pub position: PositionState,
    pub pier_side: Option<PierSide>,
    /// Local sidereal time at the exposure midpoint on the survey clock.
    pub sidereal_hours: f64,
    /// Apparent coordinates of the plate solution at that same instant.
    pub apparent_ra_hours: f64,
    pub apparent_dec_degrees: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct SurveySample {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub reference: Option<SurveyReference>,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub path: Option<SurveyPath>,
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

/// Independent prediction for one field, trained on the other fields.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct SurveyPrediction {
    pub field: u8,
    pub error_arcsec: f64,
    pub residual_arcsec: f64,
    pub outlier: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct SurveyCandidate {
    pub predictions: Vec<SurveyPrediction>,
    pub raw_rms_arcsec: f64,
    pub test_rms_arcsec: f64,
    pub fit: SurveyFit,
    /// IH, ID, CH, NP, MA and ME in arcseconds. Diagnostic only.
    pub terms_arcsec: [f64; 6],
    pub ha_span_hours: f64,
    pub dec_span_degrees: f64,
    pub threshold_arcsec: f64,
}

/// No mount write is implied by a successful check.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct SurveyReview {
    pub used: Vec<u8>,
    pub excluded: Vec<u8>,
    pub issues: Vec<String>,
    pub candidate: Option<SurveyCandidate>,
}

/// Last durable survey stage before an unplanned process exit.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct SurveyInterruption {
    pub at_ms: u64,
    pub stage: SurveyStage,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct PointingSurvey {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub interrupted: Option<SurveyInterruption>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub equipment: Option<SurveyEquipment>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub review: Option<SurveyReview>,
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
