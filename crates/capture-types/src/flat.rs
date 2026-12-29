//! Measure flats in raw 16-bit ADU. The initial exposure is the step's
//! duration and every adjustment stays in the operator's allowed interval.
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum FlatSource {
    Panel,
    Twilight,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub struct AutoFlat {
    pub source: FlatSource,
    /// Request a verified device level for this step. Omit for manual illumination.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub brightness: Option<u32>,
    pub target_adu: u16,
    pub tolerance_percent: f64,
    pub min_seconds: f64,
    pub max_seconds: f64,
    /// Optional absolute mechanical angle, in degrees.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub rotation: Option<f64>,
}

impl AutoFlat {
    pub fn check(self, seconds: f64) -> Result<(), String> {
        if let Some(level) = self.brightness {
            if self.source != FlatSource::Panel {
                return Err("Use brightness with panel flats".into());
            }
            if level == 0 {
                return Err("Choose a positive panel level".into());
            }
        }
        if !(1_000..=60_000).contains(&self.target_adu) {
            return Err("Flat target must be 1000–60000 ADU".into());
        }
        if !(1.0..=20.0).contains(&self.tolerance_percent)
            || f64::from(self.target_adu) * (1. + self.tolerance_percent / 100.) >= 65_000.
        {
            return Err("Use 1–20% tolerance below saturation".into());
        }
        if !(self.min_seconds > 0.
            && self.max_seconds <= 3600.
            && self.min_seconds <= seconds
            && seconds <= self.max_seconds)
        {
            return Err("Start inside flat exposure limits (0–3600 s)".into());
        }
        if self
            .rotation
            .is_some_and(|angle| !(0.0..360.0).contains(&angle))
        {
            return Err("Use an angle from 0° to under 360°".into());
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct FlatReading {
    pub source: FlatSource,
    pub target_adu: u16,
    pub median_adu: u16,
    pub clipped_percent: f64,
    pub accepted: bool,
    pub rotation: Option<f64>,
}
