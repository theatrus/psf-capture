//! One attended switch box. Output approvals belong to the selected driver.
use crate::{AlpacaAddress, AscomAddress};
use serde::{Deserialize, Serialize};

pub const MAX_CHANNELS: u16 = 128;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(tag = "via", rename_all = "snake_case", deny_unknown_fields)]
pub enum PowerDriver {
    Simulator,
    Ascom { device: AscomAddress },
    Alpaca { device: AlpacaAddress },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub struct PowerOutput {
    pub device: String,
    pub id: u16,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub struct PowerSetup {
    pub driver: PowerDriver,
    pub outputs: Vec<PowerOutput>,
}

pub fn valid_switch_name(name: &str) -> bool {
    !name.trim().is_empty() && name.len() <= 256 && !name.chars().any(char::is_control)
}

impl PowerSetup {
    pub fn check(&self, simulate: bool) -> Result<(), String> {
        if simulate != matches!(self.driver, PowerDriver::Simulator) {
            return Err("Match power to the rig's simulation setting".into());
        }
        match &self.driver {
            PowerDriver::Simulator => (),
            PowerDriver::Ascom { device } => device.check()?,
            PowerDriver::Alpaca { device } => device.check()?,
        }
        let mut ids = std::collections::HashSet::new();
        for channel in &self.outputs {
            if channel.id >= MAX_CHANNELS
                || !ids.insert(channel.id)
                || !valid_switch_name(&channel.name)
                || !valid_switch_name(&channel.device)
                || self.outputs[0].device != channel.device
            {
                return Err("Check the approved power outputs".into());
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct PowerChannel {
    pub id: u16,
    pub name: String,
    pub writable: bool,
    pub min: f64,
    pub max: f64,
    pub step: f64,
    pub value: Option<f64>,
    /// Only two-state channels have an on/off reading.
    pub enabled: Option<bool>,
    /// A single-use reference to this output's confirmed state. None for
    /// unapproved, read-only, variable or unavailable channels.
    pub revision: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct PowerState {
    pub name: String,
    pub channels: Vec<PowerChannel>,
}
