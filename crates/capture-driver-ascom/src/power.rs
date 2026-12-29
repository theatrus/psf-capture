//! ASCOM Switch V2/V3. A box may also expose heaters, sensors and
//! adjustable supplies. Only a previously approved binary output can
//! receive a SetSwitch. Keep that rule below every control surface.
use crate::{Connection, Result, uncertain};
use capture_device::{DeviceError, Driver, DriverInfo, Interrupt, not_for};
use capture_types::{
    Backend, DeviceClass, DeviceCommand, DeviceState, MAX_CHANNELS, PowerChannel, PowerOutput,
    PowerState, valid_switch_name,
};
use serde::de::DeserializeOwned;
use std::time::{Duration, Instant};

pub trait SwitchConnection: Connection {
    fn channel<T: DeserializeOwned>(&mut self, method: &str, id: u16) -> Result<T>;
}

pub fn power<T: SwitchConnection>(api: T, outputs: Vec<PowerOutput>) -> impl Driver {
    Power::new(Remote { api, version: 0 }, outputs)
}

pub fn simulated_power(outputs: Vec<PowerOutput>) -> impl Driver {
    Power::new(Bench(false), outputs)
}

trait SwitchBox: Send {
    fn backend(&self) -> Backend;
    fn open(&mut self) -> Result<()>;
    /// A read must never silently reconnect and carry over a confirmation.
    fn identity(&mut self) -> Result<(String, u16)>;
    fn describe(&mut self, id: u16) -> Result<PowerChannel>;
    fn read(&mut self, channel: &mut PowerChannel) -> Result<()>;
    fn set(&mut self, id: u16, enabled: bool) -> Result<()>;
    fn close(&mut self) {}
}

struct Remote<T> {
    api: T,
    version: u32,
}

fn bad(why: &str) -> DeviceError {
    DeviceError::Failed(why.into())
}

impl<T: SwitchConnection> SwitchBox for Remote<T> {
    fn backend(&self) -> Backend {
        self.api.backend()
    }
    fn open(&mut self) -> Result<()> {
        self.api.connect()?;
        self.version = self.api.get("interfaceversion")?;
        if self.version < 2 {
            return Err(bad("Use an ASCOM Switch V2 or newer"));
        }
        Ok(())
    }
    fn identity(&mut self) -> Result<(String, u16)> {
        if !self.api.get::<bool>("connected")? {
            return Err(DeviceError::Lost("Power disconnected".into()));
        }
        let name: String = self.api.get("name")?;
        let count = self.api.get("maxswitch")?;
        if !valid_switch_name(&name) || !(1..=MAX_CHANNELS).contains(&count) {
            return Err(bad("Check the switch name and channel count"));
        }
        Ok((name, count))
    }
    fn describe(&mut self, id: u16) -> Result<PowerChannel> {
        let name: String = self.api.channel("getswitchname", id)?;
        let min: f64 = self.api.channel("minswitchvalue", id)?;
        let max: f64 = self.api.channel("maxswitchvalue", id)?;
        let step: f64 = self.api.channel("switchstep", id)?;
        if !valid_switch_name(&name)
            || !(max - min).is_finite()
            || max <= min
            || !step.is_finite()
            || step < 0.
        {
            return Err(bad("Invalid switch name or limits"));
        }
        Ok(PowerChannel {
            id,
            name,
            writable: self.api.channel("canwrite", id)?,
            min,
            max,
            step,
            enabled: None,
            value: None,
            revision: None,
        })
    }
    fn read(&mut self, channel: &mut PowerChannel) -> Result<()> {
        let id = channel.id;
        channel.value = None;
        channel.enabled = None;
        if channel.step == channel.max - channel.min {
            if self.version >= 3
                && channel.writable
                && self.api.channel("canasync", id)?
                && !self.api.channel::<bool>("statechangecomplete", id)?
            {
                return Ok(());
            }
            let on = self.api.channel("getswitch", id)?;
            channel.enabled = Some(on);
            channel.value = Some(if on { channel.max } else { channel.min });
        } else {
            let value: f64 = self.api.channel("getswitchvalue", id)?;
            if value.is_finite() {
                channel.value = Some(value);
            }
        }
        Ok(())
    }
    fn set(&mut self, id: u16, enabled: bool) -> Result<()> {
        self.api.put(
            "setswitch",
            &[("Id", id.to_string()), ("State", enabled.to_string())],
        )
    }
    fn close(&mut self) {
        self.api.close();
    }
}

struct Power<B> {
    bus: B,
    outputs: Vec<PowerOutput>,
    last: Option<PowerState>,
    described: Option<Instant>,
}

fn changed() -> DeviceError {
    DeviceError::Rejected("Check the output and confirm again".into())
}

impl<B: SwitchBox> Power<B> {
    fn new(bus: B, outputs: Vec<PowerOutput>) -> Self {
        Self {
            bus,
            outputs,
            last: None,
            described: None,
        }
    }

    fn approved(&self, device: &str, c: &PowerChannel) -> bool {
        c.writable
            && c.enabled.is_some()
            && self
                .outputs
                .iter()
                .any(|v| v.device == device && v.id == c.id && v.name == c.name)
    }

    fn snapshot(&mut self) -> Result<PowerState> {
        // Dropping the previous state on any error invalidates old
        // confirmations, including across a reconnect to the same box.
        let previous = self.last.take();
        if previous.is_none() {
            self.bus.open()?;
        }
        let (name, count) = self.bus.identity()?;
        let same = previous
            .as_ref()
            .filter(|s| s.name == name && s.channels.len() == usize::from(count));
        let refresh = self
            .described
            .is_none_or(|t| t.elapsed() >= Duration::from_secs(30));
        let mut channels = Vec::new();
        let start = Instant::now();
        for id in 0..count {
            if start.elapsed() > Duration::from_secs(15) {
                return Err(bad("Power scan timed out"));
            }
            let old = same.map(|s| &s.channels[usize::from(id)]);
            let mut c = match old {
                Some(c) if !refresh => c.clone(),
                _ => self.bus.describe(id)?,
            };
            c.revision = None;
            // A failed sensor reading need not hide all the other channels.
            match self.bus.read(&mut c) {
                Ok(()) => (),
                Err(DeviceError::Failed(_) | DeviceError::Rejected(_)) => {
                    c.value = None;
                    c.enabled = None;
                }
                Err(e) => return Err(e),
            }
            if self.approved(&name, &c) {
                c.revision = old
                    .and_then(|value| {
                        let mut old = value.clone();
                        let revision = old.revision.take();
                        if c == old { revision } else { None }
                    })
                    .or_else(|| Some(uuid::Uuid::new_v4().to_string()));
            }
            channels.push(c);
        }
        if refresh || same.is_none() {
            self.described = Some(start);
        }
        Ok(PowerState { name, channels })
    }

    fn current(&mut self, state: &PowerState, id: u16) -> Result<PowerChannel> {
        let (device, count) = self.bus.identity()?;
        if device != state.name || usize::from(count) != state.channels.len() || id >= count {
            return Err(changed());
        }
        let mut channel = self.bus.describe(id)?;
        self.bus.read(&mut channel)?;
        if !self.approved(&device, &channel) {
            return Err(changed());
        }
        Ok(channel)
    }
}

impl<B: SwitchBox> Driver for Power<B> {
    fn info(&self) -> DriverInfo {
        DriverInfo {
            class: DeviceClass::Switch,
            name: "Power".into(),
            backend: self.bus.backend(),
        }
    }

    fn state(&mut self) -> Result<DeviceState> {
        let state = self.snapshot()?;
        self.last = Some(state.clone());
        Ok(DeviceState::Switch(state))
    }

    fn command(&mut self, command: &DeviceCommand, stop: &Interrupt) -> Result<()> {
        let DeviceCommand::Power {
            id,
            name,
            enabled,
            revision,
        } = command
        else {
            return Err(not_for(DeviceClass::Switch, command));
        };
        stop.check()?;
        let state = self.last.take().ok_or_else(changed)?;
        let mut expected = state
            .channels
            .get(usize::from(*id))
            .cloned()
            .ok_or_else(changed)?;
        if expected.revision.take().as_ref() != Some(revision)
            || expected.name != *name
            || expected.enabled != Some(!enabled)
            || self.current(&state, *id)? != expected
        {
            return Err(changed());
        }
        stop.check()?;
        self.bus.set(*id, *enabled)?;
        expected.enabled = Some(*enabled);
        expected.value = Some(if *enabled { expected.max } else { expected.min });
        if self.current(&state, *id).map_err(uncertain)? != expected {
            return Err(uncertain("Power readback differs"));
        }
        Ok(())
    }

    fn close(&mut self) {
        self.bus.close();
    }
}

/// A binary outlet, a variable heater and a read-only sensor.
struct Bench(bool);

impl SwitchBox for Bench {
    fn backend(&self) -> Backend {
        Backend::Simulator
    }
    fn open(&mut self) -> Result<()> {
        Ok(())
    }
    fn identity(&mut self) -> Result<(String, u16)> {
        Ok(("Simulated power".into(), 3))
    }
    fn describe(&mut self, id: u16) -> Result<PowerChannel> {
        let (name, max, step) = match id {
            0 => ("Fan", 1., 1.),
            1 => ("Dew heater", 100., 1.),
            2 => ("Supply (V)", 16., 0.1),
            _ => return Err(changed()),
        };
        Ok(PowerChannel {
            id,
            name: name.into(),
            writable: id != 2,
            min: 0.,
            max,
            step,
            value: None,
            enabled: None,
            revision: None,
        })
    }
    fn read(&mut self, c: &mut PowerChannel) -> Result<()> {
        c.enabled = (c.id == 0).then_some(self.0);
        c.value = Some(match c.id {
            0 => f64::from(self.0),
            1 => 35.,
            _ => 12.6,
        });
        Ok(())
    }
    fn set(&mut self, id: u16, enabled: bool) -> Result<()> {
        if id != 0 {
            return Err(changed());
        }
        self.0 = enabled;
        Ok(())
    }
}
