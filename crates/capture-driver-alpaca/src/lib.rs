//! ASCOM Alpaca devices. The device owner runs the blocking client.
//! Only connected hardware receives motion commands.
mod imagebytes;
mod rotator;
mod wire;
pub use rotator::Rotator;

use capture_device::{DeviceError, Driver};
use capture_types::AlpacaAddress;

pub fn camera(name: String, address: &AlpacaAddress) -> Result<impl Driver, DeviceError> {
    let api = wire::Api::new(address, "camera", 4)?;
    Ok(capture_driver_ascom::Camera::new(name, api))
}
