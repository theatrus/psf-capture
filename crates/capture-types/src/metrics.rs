//! Configured limits can use a local reading or an individual sensor
//! reported by an Alpaca ObservingConditions device.
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum SafetyMetric {
    WindSpeed,
    WindGust,
    Humidity,
    CloudCover,
    RainRate,
    LowTemperature,
    HighTemperature,
    SunAltitude,
    DiskFree,
}

impl SafetyMetric {
    pub fn sensor(self) -> Option<&'static str> {
        Some(match self {
            Self::WindSpeed => "WindSpeed",
            Self::WindGust => "WindGust",
            Self::Humidity => "Humidity",
            Self::CloudCover => "CloudCover",
            Self::RainRate => "RainRate",
            Self::LowTemperature | Self::HighTemperature => "Temperature",
            Self::SunAltitude | Self::DiskFree => return None,
        })
    }

    pub fn minimum(self) -> bool {
        matches!(self, Self::DiskFree | Self::LowTemperature)
    }

    pub fn unit(self) -> &'static str {
        match self {
            Self::WindSpeed | Self::WindGust => "m/s",
            Self::Humidity | Self::CloudCover => "%",
            Self::RainRate => "mm/h",
            Self::LowTemperature | Self::HighTemperature => "°C",
            Self::SunAltitude => "°",
            Self::DiskFree => "GB",
        }
    }

    pub fn valid(self, value: f64) -> bool {
        value.is_finite()
            && match self {
                Self::Humidity | Self::CloudCover => (0.0..=100.).contains(&value),
                Self::SunAltitude => (-90.0..=90.).contains(&value),
                Self::LowTemperature | Self::HighTemperature => (-273.15..=500.).contains(&value),
                _ => value >= 0.,
            }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub struct SafetyLimit {
    pub metric: SafetyMetric,
    pub threshold: f64,
}

impl SafetyLimit {
    pub fn allows(self, value: f64) -> bool {
        self.metric.valid(value)
            && if self.metric.minimum() {
                value >= self.threshold
            } else {
                value <= self.threshold
            }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct SafetySample {
    pub limit: SafetyLimit,
    pub value: f64,
    /// How old the observation was at the start of this request.
    pub age_seconds: f64,
}
