//! Operator controls scoped to a single sequence or managed plan.

use crate::{CommandActor, DeviceId};
use serde::{Deserialize, Serialize};

/// Only optional work can be suspended.
#[derive(Debug, Copy, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum RunPolicy {
    Autofocus,
    Filter,
    Temperature,
    Elapsed,
    Hfr,
    Dither,
    Drift,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct PolicyRun {
    pub camera: DeviceId,
    pub plan: bool,
    pub started_at_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct PausePolicy {
    pub run: PolicyRun,
    pub policy: RunPolicy,
    /// 1 to 43200 seconds. Ends earlier if the run or daemon stops.
    pub seconds: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct ReleasePolicy {
    pub run: PolicyRun,
    /// Identify the precise pause, including when a rule was paused again.
    pub id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct PolicyHold {
    pub id: String,
    pub policy: RunPolicy,
    pub since_ms: u64,
    pub until_ms: u64,
    pub actor: CommandActor,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub reason: Option<String>,
}

impl RunPolicy {
    pub fn paused(self, holds: &[PolicyHold], now_ms: u64) -> bool {
        holds
            .iter()
            .any(|h| h.policy == self && now_ms >= h.since_ms && now_ms < h.until_ms)
    }
}
