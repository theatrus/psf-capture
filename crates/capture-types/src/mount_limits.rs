//! Local travel and observing limits. All coordinates are degrees,
//! except for the signed hour angles, in sidereal hours.
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(default, deny_unknown_fields)]
pub struct MountLimits {
    pub min_altitude: f64,
    pub max_altitude: f64,
    pub min_declination: f64,
    pub max_declination: f64,
    /// Rising azimuth east of north. Interpolate across 360° too.
    pub horizon: Vec<HorizonPoint>,
    /// Hour-angle range of each physical pier side, when known.
    pub pier: Option<PierLimits>,
    /// A home path is an opaque controller action. Allow it only
    /// when the operator has checked clearance for that path.
    pub home_clear: bool,
    /// Allow the position the mount assumed at start.
    pub allow_assumed: bool,
}

impl Default for MountLimits {
    fn default() -> Self {
        Self {
            min_altitude: 0.,
            max_altitude: 90.,
            min_declination: -90.,
            max_declination: 90.,
            horizon: Vec::new(),
            pier: None,
            home_clear: false,
            allow_assumed: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub struct HorizonPoint {
    pub azimuth: f64,
    pub altitude: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub struct PierLimits {
    pub east_min: f64,
    pub east_max: f64,
    pub west_min: f64,
    pub west_max: f64,
}

impl MountLimits {
    pub fn check(&self) -> Result<(), String> {
        fn range(name: &str, low: f64, high: f64, bound: f64) -> Result<(), String> {
            if low >= -bound && high <= bound && low < high {
                Ok(())
            } else {
                Err(format!("Check {name} limits (−{bound} to {bound})"))
            }
        }
        range("altitude", self.min_altitude, self.max_altitude, 90.)?;
        range(
            "declination",
            self.min_declination,
            self.max_declination,
            90.,
        )?;
        if let Some(p) = self.pier {
            range("east pier", p.east_min, p.east_max, 12.)?;
            range("west pier", p.west_min, p.west_max, 12.)?;
        }
        if self.horizon.len() > 720 {
            return Err("Use up to 720 horizon points".into());
        }
        let mut last = None;
        for p in &self.horizon {
            if !(0.0..360.).contains(&p.azimuth) || last.is_some_and(|a| a >= p.azimuth) {
                return Err("List horizon azimuths in ascending order from 0 to below 360°".into());
            }
            if !(-90.0..=90.).contains(&p.altitude) {
                return Err("Use horizon altitudes from −90 to 90°".into());
            }
            last = Some(p.azimuth);
        }
        Ok(())
    }
    pub fn floor(&self, azimuth: f64) -> f64 {
        let horizon = &self.horizon;
        if horizon.is_empty() {
            return self.min_altitude;
        }
        let az = azimuth.rem_euclid(360.);
        let i = horizon.partition_point(|p| p.azimuth <= az);
        let left = horizon[(i + horizon.len() - 1) % horizon.len()];
        let right = horizon[i % horizon.len()];
        let width = if i == 0 || i == horizon.len() {
            right.azimuth + 360. - left.azimuth
        } else {
            right.azimuth - left.azimuth
        };
        let f = (az - left.azimuth).rem_euclid(360.) / width;
        self.min_altitude
            .max(left.altitude + (right.altitude - left.altitude) * f)
    }
}
