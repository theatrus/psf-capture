//! Local ASCOM drivers. Each device owns one helper. Only a connection
//! check can create a new one. Never replay a command after losing a reply.
use super::{Connection, Result, uncertain};
use capture_device::{DeviceError, Interrupt};
use capture_types::{AscomAddress, Backend, DeviceClass, DriverChoice, DriverDialog, FoundDriver};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

#[cfg(windows)]
mod host;
#[cfg(all(test, windows))]
mod tests;
#[cfg(windows)]
use host::Host;

const START: Duration = Duration::from_secs(20);
const CALL: Duration = Duration::from_secs(6);

#[derive(Clone, Copy)]
enum Bundle {
    Installed,
    #[cfg(all(test, windows))]
    Fixture,
}

#[cfg(not(windows))]
struct Host;
#[cfg(not(windows))]
impl Host {
    fn spawn(_: u8, _: Bundle) -> Result<Self> {
        Err(windows_only())
    }
    fn json(&mut self, _: Value, _: Duration) -> Result<Value> {
        Err(windows_only())
    }
    fn image(&mut self, _: usize, _: usize, _: &Interrupt) -> Result<Arc<[u16]>> {
        Err(windows_only())
    }
    fn close(&mut self) {}
}

fn windows_only() -> DeviceError {
    DeviceError::Rejected("Local ASCOM drivers require Windows".into())
}

const CLASSES: &[(DeviceClass, &str)] = &[
    (DeviceClass::Camera, "Camera"),
    (DeviceClass::Mount, "Telescope"),
    (DeviceClass::FilterWheel, "FilterWheel"),
    (DeviceClass::Focuser, "Focuser"),
    (DeviceClass::Rotator, "Rotator"),
    (DeviceClass::CoverCalibrator, "CoverCalibrator"),
    (DeviceClass::Switch, "Switch"),
];

fn decode<T: DeserializeOwned>(value: Value) -> Result<T> {
    serde_json::from_value(value)
        .map_err(|e| DeviceError::Failed(format!("Unexpected ASCOM value: {e}")))
}

#[derive(Deserialize)]
struct Registration {
    kind: String,
    id: String,
    name: String,
    bits: u8,
}

/// List registered drivers in each registry view without opening one.
pub fn discover() -> Result<Vec<FoundDriver>> {
    let mut found = Vec::new();
    for bits in [64, 32] {
        let mut host = Host::spawn(bits, Bundle::Installed)?;
        if !decode::<bool>(host.json(json!({"op":"session"}), START)?)? {
            return Err(DeviceError::Rejected(
                "Start PSF Capture at Windows sign-in to use ASCOM".into(),
            ));
        }
        let registrations: Vec<Registration> = decode(host.json(json!({"op":"list"}), START)?)?;
        host.close();
        for r in registrations {
            let Some(&(class, _)) = CLASSES.iter().find(|(_, key)| *key == r.kind) else {
                continue;
            };
            let device = AscomAddress {
                prog_id: r.id,
                bits,
            };
            if r.bits == bits && device.check().is_ok() {
                found.push(FoundDriver {
                    class,
                    name: r.name,
                    driver: DriverChoice::Ascom { device },
                });
            }
        }
    }
    found.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(found)
}

/// An explicit, disconnected setup request on the signed-in Windows desktop.
pub fn dialog(request: &DriverDialog) -> Result<()> {
    let com = Com::new(request.class, &request.device)?;
    let mut host = com.open()?;
    host.json(json!({"op":"setup"}), Duration::from_secs(300))?;
    host.close();
    Ok(())
}

pub struct Com {
    kind: &'static str,
    address: AscomAddress,
    bundle: Bundle,
    host: Option<Host>,
    generation: u64,
    retry_at: Option<Instant>,
    limit: Duration,
}

impl Com {
    pub fn new(class: DeviceClass, address: &AscomAddress) -> Result<Self> {
        address.check().map_err(DeviceError::Rejected)?;
        if !cfg!(windows) {
            return Err(windows_only());
        }
        let &(_, kind) = CLASSES
            .iter()
            .find(|(c, _)| *c == class)
            .ok_or_else(|| DeviceError::Rejected("Unsupported ASCOM device".into()))?;
        Ok(Self {
            kind,
            address: address.clone(),
            bundle: Bundle::Installed,
            host: None,
            generation: 0,
            retry_at: None,
            limit: CALL,
        })
    }
    fn open(&self) -> Result<Host> {
        let mut host = Host::spawn(self.address.bits, self.bundle)?;
        let request = json!({"op":"open","kind":self.kind,"id":self.address.prog_id});
        let bits: u8 = decode(host.json(request, START)?)?;
        if bits != self.address.bits {
            return Err(DeviceError::Lost("Wrong ASCOM host bitness".into()));
        }
        Ok(host)
    }

    fn call<R>(&mut self, action: impl FnOnce(&mut Host) -> Result<R>) -> Result<R> {
        let host = self
            .host
            .as_mut()
            .ok_or_else(|| DeviceError::Lost("Reconnect the ASCOM driver".into()))?;
        let result = action(host);
        if matches!(result, Err(DeviceError::Lost(_) | DeviceError::Aborted(_))) {
            self.host = None;
        }
        result
    }
}

impl crate::SwitchConnection for Com {
    fn channel<T: DeserializeOwned>(&mut self, method: &str, id: u16) -> Result<T> {
        let limit = self.limit;
        self.call(|host| {
            decode(host.json(
                json!({"op":"indexed","key":method,"args":[id.to_string()]}),
                limit,
            )?)
        })
    }
}

impl Connection for Com {
    fn backend(&self) -> Backend {
        Backend::Ascom
    }
    fn generation(&self) -> u64 {
        self.generation
    }
    fn connect(&mut self) -> Result<()> {
        if self.retry_at.is_some_and(|t| t > Instant::now()) {
            return Err(DeviceError::Lost(
                "Waiting to reconnect the ASCOM driver".into(),
            ));
        }
        if self.host.is_none() {
            self.retry_at = Some(Instant::now() + Duration::from_secs(5));
            self.host = Some(self.open()?);
            self.generation += 1;
        }
        let result = self.call(|host| decode::<bool>(host.json(json!({"op":"connect"}), START)?));
        match result {
            Ok(true) => {
                self.retry_at = None;
                Ok(())
            }
            result => {
                self.retry_at = Some(Instant::now() + Duration::from_secs(5));
                self.host = None;
                Err(result
                    .err()
                    .unwrap_or_else(|| DeviceError::Lost("ASCOM driver disconnected".into())))
            }
        }
    }
    fn get<T: DeserializeOwned>(&mut self, method: &str) -> Result<T> {
        let limit = self.limit;
        self.call(|host| decode(host.json(json!({"op":"get","key":method}), limit)?))
    }
    fn put(&mut self, method: &str, args: &[(&str, String)]) -> Result<()> {
        let limit = self.limit;
        let values: Vec<_> = args.iter().map(|(_, v)| v).collect();
        self.call(|host| host.json(json!({"op":"put","key":method,"args":values}), limit))
            .map(|_| ())
            .map_err(|e| match e {
                DeviceError::Lost(_) => uncertain(e),
                other => other,
            })
    }
    fn image(&mut self, width: usize, height: usize, stop: &Interrupt) -> Result<Arc<[u16]>> {
        stop.check()?;
        self.call(|host| host.image(width, height, stop))
    }
    fn close(&mut self) {
        if let Some(mut host) = self.host.take() {
            host.close();
        }
    }
}
