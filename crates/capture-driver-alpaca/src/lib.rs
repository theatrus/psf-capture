//! ASCOM Alpaca devices. The device owner runs the blocking client.
//! Only connected hardware receives motion commands.
mod discovery;
pub use discovery::discover;
mod imagebytes;
mod wire;

use capture_device::{DeviceError, Driver};
use capture_types::AlpacaAddress;

pub fn power(
    address: &AlpacaAddress,
    outputs: Vec<capture_types::PowerOutput>,
) -> Result<impl Driver + use<>, DeviceError> {
    let api = wire::Api::new(address, "switch", 3)?;
    Ok(capture_driver_ascom::power(api, outputs))
}

pub fn panel(address: &AlpacaAddress) -> Result<impl Driver + use<>, DeviceError> {
    let api = wire::Api::new(address, "covercalibrator", 2)?;
    Ok(capture_driver_ascom::panel(api))
}

pub fn rotator(
    address: &AlpacaAddress,
    travel: capture_types::RotatorTravel,
) -> Result<impl Driver + use<>, DeviceError> {
    capture_driver_ascom::Rotator::new(wire::Api::new(address, "rotator", 4)?, travel)
}

pub fn telescope(address: &AlpacaAddress) -> Result<impl Driver + use<>, DeviceError> {
    let api = wire::Api::new(address, "telescope", 4)?;
    Ok(capture_driver_ascom::Telescope::new(api))
}

pub fn camera(name: String, address: &AlpacaAddress) -> Result<impl Driver + use<>, DeviceError> {
    let api = wire::Api::new(address, "camera", 4)?;
    Ok(capture_driver_ascom::Camera::new(name, api))
}

pub fn focuser(address: &AlpacaAddress) -> Result<impl Driver + use<>, DeviceError> {
    let api = wire::Api::new(address, "focuser", 4)?;
    Ok(capture_driver_ascom::Focuser::new(api))
}

pub fn wheel(
    address: &AlpacaAddress,
    names: Vec<String>,
) -> Result<impl Driver + use<>, DeviceError> {
    let api = wire::Api::new(address, "filterwheel", 3)?;
    Ok(capture_driver_ascom::FilterWheel::new(api, names))
}
