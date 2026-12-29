use super::{Connection, uncertain};
use capture_device::{DeviceError, Driver, DriverInfo, Interrupt, not_for};
use capture_types::{
    Backend, DeviceClass, DeviceCommand, DeviceState, RotatorState, RotatorTravel,
};
use std::time::{Duration, Instant};

pub struct Rotator<T> {
    api: T,
    travel: RotatorTravel,
}

impl<T: Connection> Rotator<T> {
    pub fn new(api: T, travel: RotatorTravel) -> Result<Self, DeviceError> {
        travel.check().map_err(DeviceError::Rejected)?;
        Ok(Self { api, travel })
    }

    fn read(&mut self) -> Result<RotatorState, DeviceError> {
        self.api.connect()?;
        if self.api.get::<u32>("interfaceversion")? < 3 {
            return Err(DeviceError::Rejected(
                "Use a rotator with mechanical position (v3+)".into(),
            ));
        }
        let moving = self.api.get("ismoving")?;
        let degrees = self.api.get::<f64>("mechanicalposition")?;
        if !(0.0..360.).contains(&degrees) {
            return Err(DeviceError::Lost("Invalid mechanical position".into()));
        }
        Ok(RotatorState {
            degrees,
            moving,
            travel: self.travel,
        })
    }

    fn halt(&mut self) -> Result<(), DeviceError> {
        self.api.put("halt", &[])?;
        if self.api.get::<bool>("ismoving").map_err(uncertain)? {
            return Err(uncertain("Rotator still moving"));
        }
        Ok(())
    }
}

impl<T: Connection> Driver for Rotator<T> {
    fn info(&self) -> DriverInfo {
        DriverInfo {
            class: DeviceClass::Rotator,
            backend: self.api.backend(),
            name: if self.api.backend() == Backend::Ascom {
                "ASCOM rotator"
            } else {
                "Alpaca rotator"
            }
            .into(),
        }
    }

    fn state(&mut self) -> Result<DeviceState, DeviceError> {
        self.read().map(DeviceState::Rotator)
    }

    fn command(
        &mut self,
        command: &DeviceCommand,
        interrupt: &Interrupt,
    ) -> Result<(), DeviceError> {
        let target = match command {
            DeviceCommand::Rotate { degrees } => *degrees,
            DeviceCommand::Abort {} => return self.halt(),
            _ => return Err(not_for(DeviceClass::Rotator, command)),
        };
        let state = self.read()?;
        if state.moving {
            return Err(DeviceError::Rejected("Wait for the rotator".into()));
        }
        self.travel
            .allow(state.degrees, target)
            .map_err(DeviceError::Rejected)?;
        interrupt.check()?;
        self.api
            .put("movemechanical", &[("Position", target.to_string())])?;
        let since = Instant::now();
        loop {
            if !interrupt.sleep(Duration::from_millis(100)) {
                self.halt()?;
                return Err(DeviceError::Aborted("Rotation stopped".into()));
            }
            if since.elapsed() > Duration::from_secs(120) {
                self.halt()?;
                return Err(uncertain("Rotation timed out"));
            }
            if !self.api.get::<bool>("ismoving").map_err(uncertain)? {
                let now = self
                    .api
                    .get::<f64>("mechanicalposition")
                    .map_err(uncertain)?;
                if (0.0..360.).contains(&now)
                    && ((now - target + 180.).rem_euclid(360.) - 180.).abs() <= 0.1
                {
                    return Ok(());
                }
                return Err(DeviceError::Failed(format!(
                    "Rotator stopped at {now:.2}°, expected {target:.2}°"
                )));
            }
        }
    }

    fn close(&mut self) {
        self.api.close();
    }
}
