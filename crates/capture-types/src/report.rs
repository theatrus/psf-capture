//! A support snapshot. No setup paths, target names, user names,
//! equipment addresses, credentials or free-form driver errors.
use super::{Backend, DeviceClass, DeviceId, NetworkLink, PlanAction, SafetyKind, SafetyPhase};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct RigReport {
    pub version: String,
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
