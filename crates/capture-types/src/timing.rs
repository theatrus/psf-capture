//! Timings observed during real operations. One load is one instance of
//! the rig. Reusing an ID after an equipment change never mixes samples.
use crate::DeviceId;
use serde::{Deserialize, Serialize};

#[derive(Debug, Copy, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum TimedStep {
    SlewSettle,
    Center,
    FilterChange,
    FocusMove,
    FocusSpeed,
    Rotate,
    Readout,
    Save,
    CaptureOverhead,
    Dither,
    Autofocus,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct StepTime {
    pub step: TimedStep,
    /// Milliseconds, except FocusSpeed which uses steps per second.
    pub value: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct Measurements {
    /// First DeviceAdded entry for this equipment load.
    pub setup: u64,
    pub readings: Vec<StepTime>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct TimingSample {
    pub seq: u64,
    pub issued: Option<u64>,
    pub at_ms: u64,
    pub value: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct StepSummary {
    pub device: DeviceId,
    pub step: TimedStep,
    pub count: usize,
    pub median: f64,
    /// Median absolute deviation. A single observation has no spread estimate.
    pub mad: Option<f64>,
    pub p90: f64,
    pub samples: Vec<TimingSample>,
}

/// Observed 90th percentiles with at least five independent timings.
/// Only populated fields are suitable for review as preparation estimates.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct ObservedTimes {
    pub camera: DeviceId,
    pub filter_ms: Option<u64>,
    pub center_ms: Option<u64>,
    pub capture_overhead_ms: Option<u64>,
    pub dither_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct TimingReport {
    pub current: u64,
    pub setup: u64,
    pub earlier: Option<u64>,
    pub through_ms: Option<u64>,
    pub truncated: bool,
    pub times: Vec<StepSummary>,
    pub step_times: Vec<ObservedTimes>,
}
