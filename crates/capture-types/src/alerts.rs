//! Delivery health is safe to show on the console. Endpoint and credentials
//! belong to the local daemon configuration only.
use serde::{Deserialize, Serialize};

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct AlertStatus {
    /// A configured and running receiver worker.
    pub enabled: bool,
    pub pending: u16,
    pub sent: u64,
    pub failed: u64,
    pub dropped: u64,
    pub last_sent_ms: Option<u64>,
    pub last_attempt_ms: Option<u64>,
    /// Static diagnosis or an HTTP status. Never a response body or URL.
    pub problem: Option<String>,
    pub testing: bool,
    pub test_after_ms: Option<u64>,
    pub test_ok: Option<bool>,
}
