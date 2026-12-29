//! Optional cover and flat-field lamp in front of the main camera.
use crate::{AlpacaAddress, AscomAddress, FlatSource, ImageType};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(tag = "driver", rename_all = "snake_case", deny_unknown_fields)]
pub enum PanelSetup {
    Simulator,
    Ofp2 { serial: String },
    Alpaca { device: AlpacaAddress },
    Ascom { device: AscomAddress },
}

impl PanelSetup {
    pub fn check(&self, simulate: bool) -> Result<(), String> {
        if simulate != matches!(self, Self::Simulator) {
            return Err("Match the panel to the rig's simulation setting".into());
        }
        match self {
            Self::Simulator => Ok(()),
            Self::Ofp2 { serial }
                if serial.is_empty()
                    || serial.len() > 128
                    || serial.chars().any(|c| c.is_control())
                    || serial.trim() != serial =>
            {
                Err("Enter the OFP2 USB serial".into())
            }
            Self::Ofp2 { .. } => Ok(()),
            Self::Alpaca { device } => device.check(),
            Self::Ascom { device } => device.check(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum CoverPosition {
    Absent,
    Closed,
    Moving,
    Open,
    Unknown,
    Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum LampState {
    Absent,
    Off,
    Changing,
    Ready,
    Unknown,
    Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct PanelState {
    pub cover: CoverPosition,
    pub lamp: LampState,
    pub brightness: Option<u32>,
    pub max_brightness: Option<u32>,
}

impl PanelState {
    pub fn dark(&self) -> bool {
        self.lamp == LampState::Absent
            || (self.lamp == LampState::Off && self.brightness == Some(0))
    }

    pub fn lit(&self) -> bool {
        self.lamp == LampState::Ready
            && self
                .brightness
                .zip(self.max_brightness)
                .is_some_and(|(n, max)| (1..=max).contains(&n))
    }

    pub fn check_brightness(&self, level: u32) -> Result<(), String> {
        let Some(max) = self
            .max_brightness
            .filter(|max| *max > 0 && self.lamp != LampState::Absent)
        else {
            return Err("Connect a lamp".into());
        };
        if !(1..=max).contains(&level) {
            return Err(format!("Use lamp level 1–{max}"));
        }
        Ok(())
    }

    pub fn can_light(&self, level: u32) -> Result<(), String> {
        self.check_brightness(level)?;
        if !matches!(self.cover, CoverPosition::Closed | CoverPosition::Absent) {
            return Err("Close the cover".into());
        }
        if !self.dark() && !self.lit() {
            return Err("Check the lamp".into());
        }
        Ok(())
    }

    /// An actual readback is required. A successful command alone cannot
    /// establish which light reached the sensor.
    pub fn permits(&self, image: ImageType, source: Option<FlatSource>) -> Result<(), String> {
        use CoverPosition::{Absent, Closed, Open};
        let sky = matches!(self.cover, Open | Absent);
        let covered = matches!(self.cover, Closed | Absent);
        match (image, source) {
            (ImageType::Dark | ImageType::Bias, _) if self.dark() && covered => Ok(()),
            (ImageType::Dark | ImageType::Bias, _) => {
                Err("Turn off the lamp and close the cover".into())
            }
            (ImageType::Flat, Some(FlatSource::Panel)) if self.lamp != LampState::Absent => {
                if covered && self.lit() {
                    Ok(())
                } else {
                    Err("Close the cover and light the panel".into())
                }
            }
            (ImageType::Flat, None) if covered && self.lit() => Ok(()),
            _ if sky && self.dark() => Ok(()),
            _ => Err("Turn off the lamp and open the cover".into()),
        }
    }
}
