//! A support snapshot. No setup paths, target names, user names,
//! equipment addresses, credentials or free-form driver errors.
use super::{Backend, DeviceClass, DeviceId, NetworkLink, PlanAction, SafetyKind, SafetyPhase};
use serde::{Deserialize, Serialize};

/// No site coordinates or local paths. Dates are UTC, times Unix ms.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum EarthQuality {
    Measured,
    Predicted,
    Outside,
    Missing,
    Invalid,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct EarthSample {
    pub dut1_seconds: f64,
    pub x_arcsec: f64,
    pub y_arcsec: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct EarthReport {
    pub at_ms: u64,
    pub quality: EarthQuality,
    pub sample: Option<EarthSample>,
    pub first_ms: Option<u64>,
    pub last_ms: Option<u64>,
    pub measured_ms: Option<u64>,
    pub sha256: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct RigReport {
    pub version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub earth: Option<EarthReport>,
    pub os: String,
    pub arch: String,
    pub at_ms: u64,
    pub uptime_seconds: u64,
    pub site_configured: bool,
    pub safety: String,
    pub guard: String,
    pub uploads_waiting: u32,
    pub devices: Vec<DeviceReport>,
    pub sources: Vec<SourceReport>,
    pub runs: Vec<RunReport>,
    pub findings: Vec<Finding>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct DeviceReport {
    pub id: DeviceId,
    pub class: DeviceClass,
    pub backend: Backend,
    pub network: Option<NetworkLink>,
    pub connection: String,
    pub age_ms: Option<u64>,
    pub command: Option<String>,
    pub claimed: bool,
    pub motion_blocked: bool,
    pub frame: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct SourceReport {
    /// One-based index in Safety, including disabled sources.
    pub source: usize,
    pub kind: SafetyKind,
    pub enabled: bool,
    pub network: Option<NetworkLink>,
    pub phase: SafetyPhase,
    pub permits: bool,
    pub overridden: bool,
    pub drill: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct RunReport {
    pub plan: bool,
    pub camera: Option<DeviceId>,
    pub stage: String,
    pub taken: u64,
    pub total: Option<u64>,
    pub focus_next: bool,
    pub action_next: Option<PlanAction>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct Finding {
    pub severity: Severity,
    pub subject: String,
    pub action: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Warning,
    Blocked,
}

/// A fresh disk check, independent of the live or saved preview.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct CaptureCheck {
    pub id: u64,
    pub camera: DeviceId,
    /// Only the backend on the original receipt. Older runs have none.
    pub backend: Option<Backend>,
    pub checked_at_ms: u64,
    pub format: Option<super::ImageFormat>,
    pub receipt_bytes: u64,
    pub receipt_sha256: String,
    pub result: FileCheck,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum FileCheck {
    Verified {
        image_type: super::ImageType,
        width: u32,
        height: u32,
        exposure_seconds: f64,
        started_at_ms: u64,
        plan_capture_id: Option<String>,
    },
    Failed {
        reason: FileProblem,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum FileProblem {
    Missing,
    Changed,
    Unavailable,
    Invalid,
    Mismatch,
}

/// A transient, registered preview of saved lights through one filter.
/// Counts here are independent of acquisition progress and grading.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct StackPreview {
    /// Latest saved exposure considered, including a possible rejection.
    pub id: u64,
    pub camera: DeviceId,
    pub first_id: u64,
    pub accepted: u32,
    pub skipped: u32,
    pub latest_accepted: bool,
    pub exposure_seconds: f64,
    pub filter: Option<String>,
    /// A stretched monochrome overview in base64.
    pub jpeg: String,
}
