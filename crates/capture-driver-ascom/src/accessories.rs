//! Absolute ASCOM focusers and filter wheels. A lost answer is never a
//! reason to repeat motion. Re-read both motion and position before use.
use super::{Connection, Result, uncertain};
use capture_device::{DeviceError, Driver, DriverInfo, Interrupt, not_for};
use capture_types::{DeviceClass, DeviceCommand, DeviceState, FilterWheelState, FocuserState};
use std::time::{Duration, Instant};

pub struct Focuser<T>(T);
impl<T: Connection> Focuser<T> {
    pub fn new(api: T) -> Self {
        Self(api)
    }

    fn read(&mut self) -> Result<FocuserState> {
        self.0.connect()?;
        if !self.0.get::<bool>("absolute")? {
            return Err(DeviceError::Rejected("Select an absolute focuser".into()));
        }
        let max_position = self.0.get::<i32>("maxstep")?;
        let moving = self.0.get("ismoving")?;
        let position = self.0.get("position")?;
        if max_position <= 0 || !(0..=max_position).contains(&position) {
            return Err(DeviceError::Failed("Check focuser position".into()));
        }
        Ok(FocuserState {
            can_abort: None,
            position,
            max_position,
            moving,
            temperature_compensation: self.0.optional("tempcomp")?,
            temperature_c: self.0.optional("temperature")?,
            last_direction: None,
            approach: None,
            overshoot: 0,
            uncompensated: false,
        })
    }

    fn halt(&mut self) -> Result<()> {
        if !self.0.get::<bool>("ismoving").map_err(uncertain)? {
            return Ok(());
        }
        self.0.put("halt", &[]).map_err(uncertain)?;
        let t = Instant::now();
        while self.0.get::<bool>("ismoving").map_err(uncertain)? {
            if t.elapsed() > Duration::from_secs(5) {
                return Err(uncertain("Focuser still moving"));
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        Ok(())
    }
}

impl<T: Connection> Driver for Focuser<T> {
    fn info(&self) -> DriverInfo {
        DriverInfo {
            class: DeviceClass::Focuser,
            name: "Focuser".into(),
            backend: self.0.backend(),
        }
    }
    fn state(&mut self) -> Result<DeviceState> {
        self.read().map(DeviceState::Focuser)
    }
    fn command(&mut self, command: &DeviceCommand, stop: &Interrupt) -> Result<()> {
        let to = match command {
            DeviceCommand::MoveFocuser { position } => *position,
            DeviceCommand::Abort {} => return self.halt(),
            _ => return Err(not_for(DeviceClass::Focuser, command)),
        };
        let state = self.read()?;
        if state.moving {
            return Err(DeviceError::Rejected("Wait for the focuser".into()));
        }
        if !(0..=state.max_position).contains(&to) {
            return Err(DeviceError::Rejected("Outside focuser travel".into()));
        }
        if to == state.position {
            return Ok(());
        }
        let limit = self.0.get::<i32>("maxincrement")?;
        if limit <= 0 || state.position.abs_diff(to) > limit as u32 {
            return Err(DeviceError::Rejected(format!("Move up to {limit} steps")));
        }
        stop.check()?;
        self.0.put("move", &[("Position", to.to_string())])?;
        let since = Instant::now();
        loop {
            if !stop.sleep(Duration::from_millis(60)) {
                self.halt()?;
                return Err(DeviceError::Aborted("Focus stopped".into()));
            }
            if since.elapsed() > Duration::from_secs(300) {
                self.halt()?;
                return Err(uncertain("Focus timed out"));
            }
            if !self.0.get::<bool>("ismoving").map_err(uncertain)? {
                let actual = self.0.get::<i32>("position").map_err(uncertain)?;
                if actual != to {
                    return Err(DeviceError::Failed(format!(
                        "Focus stopped at {actual}, expected {to}"
                    )));
                }
                return Ok(());
            }
        }
    }
    fn close(&mut self) {
        self.0.close();
    }
}

pub struct FilterWheel<T> {
    api: T,
    names: Vec<String>,
}
impl<T: Connection> FilterWheel<T> {
    pub fn new(api: T, names: Vec<String>) -> Self {
        Self { api, names }
    }
    fn read(&mut self) -> Result<FilterWheelState> {
        self.api.connect()?;
        let mut slots: Vec<String> = self.api.get("names")?;
        if slots.is_empty() || slots.len() > 256 {
            return Err(DeviceError::Failed("Check wheel size".into()));
        }
        if !self.names.is_empty() {
            if self.names.len() != slots.len() {
                return Err(DeviceError::Rejected(format!(
                    "Name all {} filters",
                    slots.len()
                )));
            }
            slots.clone_from(&self.names);
        }
        for (i, name) in slots.iter().enumerate() {
            if name.trim().is_empty()
                || name.len() > 200
                || name.chars().any(char::is_control)
                || slots[..i].contains(name)
            {
                return Err(DeviceError::Rejected(
                    "Assign unique filter names in Setup".into(),
                ));
            }
        }
        let at: i32 = self.api.get("position")?;
        if !(-1..slots.len() as i32).contains(&at) {
            return Err(DeviceError::Failed("Unknown filter slot".into()));
        }
        Ok(FilterWheelState {
            slots,
            moving: at == -1,
            current: at.try_into().ok(),
        })
    }
}

impl<T: Connection> Driver for FilterWheel<T> {
    fn info(&self) -> DriverInfo {
        DriverInfo {
            class: DeviceClass::FilterWheel,
            name: "Filter wheel".into(),
            backend: self.api.backend(),
        }
    }
    fn state(&mut self) -> Result<DeviceState> {
        self.read().map(DeviceState::FilterWheel)
    }
    fn command(&mut self, command: &DeviceCommand, stop: &Interrupt) -> Result<()> {
        let DeviceCommand::SelectFilter { slot } = *command else {
            return Err(not_for(DeviceClass::FilterWheel, command));
        };
        let state = self.read()?;
        if state.moving {
            return Err(DeviceError::Rejected("Wait for the wheel".into()));
        }
        if slot as usize >= state.slots.len() {
            return Err(DeviceError::Rejected("Check filter slot".into()));
        }
        if state.current == Some(slot) {
            return Ok(());
        }
        stop.check()?;
        self.api
            .put("position", &[("Position", slot.to_string())])?;
        // ASCOM has no wheel halt. Wait until a slot is actually in place.
        let since = Instant::now();
        loop {
            std::thread::sleep(Duration::from_millis(100));
            if since.elapsed() > Duration::from_secs(60) {
                return Err(uncertain("Wheel timed out"));
            }
            match self.api.get::<i32>("position").map_err(uncertain)? {
                -1 => continue,
                p if p == slot as i32 => return Ok(()),
                p => {
                    return Err(DeviceError::Failed(format!(
                        "Wheel stopped at {p}, expected {slot}"
                    )));
                }
            }
        }
    }
    fn close(&mut self) {
        self.api.close();
    }
}
