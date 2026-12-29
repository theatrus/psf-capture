//! ICoverCalibrator, shared by the COM host and Alpaca. A motorized
//! cover, a lamp or both can be present. Read only supported properties.
use crate::{Connection, Result};
use capture_device::{
    DeviceError, Driver, DriverInfo,
    panel::{Action, Control, Panel},
};
use capture_types::{Backend, CoverPosition, DeviceClass, LampState, PanelState};

struct Accessory<T>(T);

pub fn panel<T: Connection>(api: T) -> impl Driver {
    Panel::new(Accessory(api))
}

impl<T: Connection> Control for Accessory<T> {
    fn info(&self) -> DriverInfo {
        DriverInfo {
            class: DeviceClass::CoverCalibrator,
            backend: self.0.backend(),
            name: if self.0.backend() == Backend::Ascom {
                "ASCOM panel"
            } else {
                "Alpaca panel"
            }
            .into(),
        }
    }

    fn read(&mut self) -> Result<PanelState> {
        let api = &mut self.0;
        api.connect()?;
        let version = api.get::<u32>("interfaceversion")?;
        let mut cover = match api.get::<u32>("coverstate")? {
            0 => CoverPosition::Absent,
            1 => CoverPosition::Closed,
            2 => CoverPosition::Moving,
            3 => CoverPosition::Open,
            4 => CoverPosition::Unknown,
            5 => CoverPosition::Error,
            _ => return Err(DeviceError::Failed("Invalid cover state".into())),
        };
        let mut lamp = match api.get::<u32>("calibratorstate")? {
            0 => LampState::Absent,
            1 => LampState::Off,
            2 => LampState::Changing,
            3 => LampState::Ready,
            4 => LampState::Unknown,
            5 => LampState::Error,
            _ => return Err(DeviceError::Failed("Invalid lamp state".into())),
        };
        let (brightness, max_brightness) = if lamp == LampState::Absent {
            (None, None)
        } else {
            let max = api.get::<u32>("maxbrightness")?;
            let n = api.get::<u32>("brightness")?;
            if max == 0 || max > i32::MAX as u32 || n > max || (lamp == LampState::Off && n != 0) {
                lamp = LampState::Error;
            }
            (Some(n), Some(max))
        };
        if version >= 2 {
            if !matches!(cover, CoverPosition::Absent | CoverPosition::Error)
                && api.get("covermoving")?
            {
                cover = CoverPosition::Moving;
            }
            if !matches!(lamp, LampState::Absent | LampState::Error)
                && api.get("calibratorchanging")?
            {
                lamp = LampState::Changing;
            }
        }
        Ok(PanelState {
            cover,
            lamp,
            brightness,
            max_brightness,
        })
    }

    fn apply(&mut self, action: Action) -> Result<()> {
        match action {
            Action::Cover(true) => self.0.put("opencover", &[]),
            Action::Cover(false) => self.0.put("closecover", &[]),
            Action::Halt => self.0.put("haltcover", &[]),
            Action::Lamp(0) => self.0.put("calibratoroff", &[]),
            Action::Lamp(n) => self.0.put("calibratoron", &[("Brightness", n.to_string())]),
        }
    }

    fn close(&mut self) {
        self.0.close();
    }
}
