//! A quality hold is independent of the weather supervisor.
use crate::{CenterOn, ExposureSettings};
use serde::{Deserialize, Serialize};

/// Keep the actual light's framing and readout. A probe in another band
/// or at a different gain is not evidence that this field has cleared.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct CloudField {
    pub on: CenterOn,
    pub filter: Option<String>,
    pub seconds: f64,
    pub settings: Option<ExposureSettings>,
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct CloudHold {
    pub field: CloudField,
    pub reason: String,
    pub blocked: Option<String>,
    pub reference: Option<f64>,
    pub retry_at_ms: u64,
    /// Absolute end of the remaining nightly allowance, including retries.
    pub expires_at_ms: u64,
    /// None while parked. Trials are never counted as science frames.
    pub trial: Option<u8>,
}
