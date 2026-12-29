//! Temporary manual access to a single device. The live reservation is
//! deliberately never reconstructed from the journal.
use crate::{CommandActor, DeviceId};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct ReserveDevice {
    pub device: DeviceId,
    /// Includes the time spent waiting for the previous operation to finish.
    pub seconds: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct ReleaseDevice {
    pub device: DeviceId,
    /// A delayed release cannot end a later reservation.
    pub id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct DeviceReservation {
    pub id: String,
    pub actor: CommandActor,
    pub since_ms: u64,
    pub until_ms: u64,
    /// Previously admitted work may finish. Wait for ready before intervening.
    pub ready: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub reason: Option<String>,
}
