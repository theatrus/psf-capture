//! Angles as measured in solved frames and in the rotator's own coordinates.
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub struct AlpacaAddress {
    /// Host and port, without a path or credentials.
    pub address: String,
    pub number: u32,
}

impl AlpacaAddress {
    pub fn check(&self) -> Result<(), String> {
        let Some((host, port)) = self.address.rsplit_once(':') else {
            return Err("Enter the Alpaca host and port".into());
        };
        let ipv6 = host
            .strip_prefix('[')
            .and_then(|s| s.strip_suffix(']'))
            .is_some_and(|s| s.parse::<std::net::Ipv6Addr>().is_ok());
        if host.is_empty()
            || host.len() > 253
            || (!ipv6
                && !host
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-')))
            || !port.parse::<u16>().is_ok_and(|p| p > 0)
            || self.number > i32::MAX as u32
        {
            return Err("Check the Alpaca address and device number".into());
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub struct SkyAngle {
    pub degrees: f64,
    pub tolerance: f64,
}

impl SkyAngle {
    pub fn check(self) -> Result<(), String> {
        if !(0.0..360.).contains(&self.degrees) || !(0.01..=10.).contains(&self.tolerance) {
            return Err(
                "Use a sky angle from 0 to below 360° and tolerance from 0.01 to 10°".into(),
            );
        }
        Ok(())
    }
    /// Smallest signed correction from the solved angle.
    pub fn correction(self, measured: f64) -> Result<Option<f64>, String> {
        self.check()?;
        if !measured.is_finite() {
            return Err("Unknown camera angle".into());
        }
        let delta = turn(measured, self.degrees);
        Ok((delta.abs() > self.tolerance).then_some(delta))
    }
}

fn turn(from: f64, to: f64) -> f64 {
    (to - from + 180.).rem_euclid(360.) - 180.
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub struct RotatorSetup {
    /// Both absent on a simulated rig.
    pub alpaca: Option<AlpacaAddress>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub ascom: Option<crate::AscomAddress>,
    pub travel: RotatorTravel,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub struct RotatorTravel {
    pub min_degrees: f64,
    pub max_degrees: f64,
    /// Increasing the mechanical angle decreases the sky angle.
    pub reversed: bool,
}

impl RotatorTravel {
    pub fn check(self) -> Result<(), String> {
        if !(self.min_degrees >= 0.
            && self.min_degrees < self.max_degrees
            && self.max_degrees <= 360.)
        {
            return Err("Check rotator limits (0–360°)".into());
        }
        Ok(())
    }

    /// A restricted arc may not cross the zero seam, even when
    /// both endpoints are inside it. Never guess which way to go
    /// for a half turn with a restricted arc.
    pub fn allow(self, from: f64, to: f64) -> Result<(), String> {
        self.check()?;
        let okay = |value: f64| {
            (0.0..360.).contains(&value) && (self.min_degrees..=self.max_degrees).contains(&value)
        };
        let full = self.min_degrees == 0. && self.max_degrees == 360.;
        if !okay(from) || !okay(to) || (!full && (to - from).abs() >= 180.) {
            return Err(format!(
                "Rotator limit. {from:.2}° to {to:.2}° outside safe travel ({}–{}°)",
                self.min_degrees, self.max_degrees
            ));
        }
        Ok(())
    }

    pub fn destination(self, from: f64, delta: f64) -> Result<f64, String> {
        let to = (from + if self.reversed { -delta } else { delta }).rem_euclid(360.);
        self.allow(from, to)?;
        Ok(to)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct RotatorState {
    pub degrees: f64,
    pub moving: bool,
    pub travel: RotatorTravel,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub struct VerifyAngle {
    pub started_at_ms: u64,
    pub looks: usize,
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn shortest_turn_preserves_sign_and_respects_cables() {
        let goal = SkyAngle {
            degrees: 1.,
            tolerance: 0.1,
        };
        let delta = goal.correction(359.).unwrap().unwrap();
        assert_eq!(delta, 2.);
        assert_eq!(goal.correction(1.02), Ok(None));
        let mut travel = RotatorTravel {
            min_degrees: 0.,
            max_degrees: 360.,
            reversed: false,
        };
        assert_eq!(travel.destination(359., delta), Ok(1.));
        travel.reversed = true;
        assert_eq!(travel.destination(1., delta), Ok(359.));
        travel.max_degrees = 355.;
        assert!(travel.destination(2., 10.).is_err());
        assert!(travel.allow(2., 250.).is_err());
        assert!(travel.allow(355., 355.1).is_err());
        assert!(travel.allow(0., 180.).is_err());
        assert!(goal.correction(f64::NAN).is_err());
    }
}
