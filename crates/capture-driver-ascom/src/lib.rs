//! ASCOM device behavior shared by Alpaca and the Windows COM host.
//! Only a device owner calls a connection, including for state reads.
use capture_device::{DeviceError, Interrupt};
use capture_types::Backend;
use serde::de::DeserializeOwned;
use std::sync::Arc;

mod accessories;
mod camera;
pub mod com;
mod mount;
mod panel;
mod power;
mod rotator;
pub use accessories::{FilterWheel, Focuser};
pub use camera::Camera;
pub use mount::Telescope;
pub use panel::panel;
pub use power::{SwitchConnection, power, simulated_power};
pub use rotator::Rotator;

pub type Result<T> = std::result::Result<T, DeviceError>;

/// A transport submits each action once. A failed read must distinguish
/// an unsupported feature from a broken connection. A missing answer to
/// an action leaves its outcome uncertain.
pub trait Connection: Send {
    fn backend(&self) -> Backend;
    fn connect(&mut self) -> Result<()>;
    /// Changes only after a fresh session replaces a lost driver.
    fn generation(&self) -> u64 {
        0
    }
    fn get<T: DeserializeOwned>(&mut self, method: &str) -> Result<T>;
    fn put(&mut self, method: &str, args: &[(&str, String)]) -> Result<()>;
    fn image(&mut self, width: usize, height: usize, stop: &Interrupt) -> Result<Arc<[u16]>>;
    fn close(&mut self);

    /// Optional properties may explicitly report NotImplemented. Transport
    /// errors, bad JSON and malformed values must still end this read.
    fn optional<T: DeserializeOwned>(&mut self, name: &str) -> Result<Option<T>> {
        match self.get(name) {
            Ok(value) => Ok(Some(value)),
            Err(DeviceError::Rejected(_)) => Ok(None),
            Err(e) => Err(e),
        }
    }
}

fn uncertain(e: impl std::fmt::Display) -> DeviceError {
    DeviceError::Uncertain(format!("Check device state. {e}"))
}
