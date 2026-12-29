//! A focus shift is relative to a fixed wheel, slot list and reference
//! filter. Store the individual measurements so they can be reviewed.
use crate::{AutofocusRequest, DeviceId};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum OffsetCommand {
    Measure {
        request: AutofocusRequest,
        reference: u32,
        slot: u32,
        pairs: u32,
    },
    Enable {
        camera: DeviceId,
        enabled: bool,
    },
    Clear {
        camera: DeviceId,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct FilterOffsets {
    pub request: AutofocusRequest,
    pub focuser: DeviceId,
    pub wheel: DeviceId,
    pub slots: Vec<String>,
    pub reference: u32,
    pub enabled: bool,
    pub estimates: Vec<OffsetEstimate>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct OffsetEstimate {
    pub slot: u32,
    pub samples: Vec<OffsetSample>,
    /// Median shift in steps. Positive means outward.
    pub steps: i32,
    /// Sample standard deviation of the measured shifts in steps.
    pub scatter: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct OffsetSample {
    pub at_ms: u64,
    pub reference_position: i32,
    pub filter_position: i32,
    pub reference_hfr: f64,
    pub filter_hfr: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum OffsetWork {
    Measure {
        reference: String,
        filter: String,
        pair: u32,
        pairs: u32,
        through: String,
    },
    Apply {
        reference: String,
        imaging_slot: u32,
        steps: i32,
        reference_position: Option<i32>,
    },
}

impl FilterOffsets {
    pub fn steps(&self, slot: u32) -> Option<i32> {
        if slot == self.reference {
            return Some(0);
        }
        self.estimates
            .iter()
            .find(|e| e.slot == slot && e.samples.len() >= 2)
            .map(|e| e.steps)
    }
}
