use crate::EarthQuality;
use serde::{Deserialize, Serialize};

/// Operator-supplied observing conditions. Never passed to a driver.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub struct Atmosphere {
    pub pressure_hpa: f64,
    pub temperature_c: f64,
    pub humidity_percent: f64,
    pub wavelength_nm: f64,
}

/// An altitude check or a field at the configured site. Moving objects
/// carry the same local position receipt as a centering request.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(tag = "source", rename_all = "snake_case", deny_unknown_fields)]
pub enum SightLine {
    Altitude { degrees: f64 },
    Target { on: Box<crate::CenterOn> },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub struct RefractionRequest {
    pub conditions: Atmosphere,
    pub field: SightLine,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct RefractionReport {
    pub at_ms: u64,
    pub geometric_degrees: f64,
    pub observed_degrees: f64,
    pub lift_arcsec: f64,
    pub low: bool,
    pub azimuth_degrees: Option<f64>,
    pub orientation: Option<EarthQuality>,
    pub conditions: Atmosphere,
}
