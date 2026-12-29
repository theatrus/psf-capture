//! INDI 1.7 over TCP. Drivers speak only to the configured server.
//! Image BLOBs pass through Seiza FITS before reaching the camera owner.
mod accessories;
mod camera;
mod image;
mod link;
mod mount;
#[cfg(test)]
mod tests;
mod wire;

use capture_device::{DeviceError, Driver, DriverInfo, Frame, Interrupt, not_for};
use capture_types::{Backend, DeviceClass, DeviceCommand, DeviceState, DriverChoice};
use link::Link;
pub use link::discover;
use std::time::{Duration, Instant};

type Result<T> = std::result::Result<T, DeviceError>;

/// One device role on a potentially shared server. Connecting and sampling
/// happen on the owner thread. Only reads start a new session after loss.
pub struct Indi {
    address: String,
    device: String,
    class: DeviceClass,
    filters: Vec<String>,
    link: Option<Link>,
    retry: Instant,
    delay: Duration,
    last: Option<Frame>,
    longitude: Option<f64>,
}

impl Indi {
    pub fn new(
        address: &str,
        device: &str,
        class: DeviceClass,
        filters: Vec<String>,
    ) -> Result<Self> {
        DriverChoice::Indi {
            address: address.into(),
            device: device.into(),
        }
        .check()
        .map_err(DeviceError::Rejected)?;
        Ok(Self {
            address: address.into(),
            device: device.into(),
            class,
            filters,
            link: None,
            retry: Instant::now(),
            delay: Duration::from_secs(1),
            last: None,
            longitude: None,
        })
    }

    pub fn mount(address: &str, device: &str, longitude: f64) -> Result<Self> {
        if !(-180.0..=180.0).contains(&longitude) {
            return Err(DeviceError::Rejected("Check site longitude".into()));
        }
        let mut driver = Self::new(address, device, DeviceClass::Mount, vec![])?;
        driver.longitude = Some(longitude);
        Ok(driver)
    }

    fn read(&mut self) -> Result<DeviceState> {
        use DeviceClass::*;
        let required: &[&str] = match self.class {
            Camera => &["CCD_EXPOSURE", "CCD1", "CCD_INFO"],
            Focuser => &["ABS_FOCUS_POSITION"],
            FilterWheel => &["FILTER_SLOT"],
            Mount => mount::REQUIRED,
            _ => return Err(DeviceError::Rejected("Unsupported INDI device".into())),
        };
        let link = match &mut self.link {
            Some(link) => {
                link.refresh()?;
                link
            }
            None => {
                if Instant::now() < self.retry {
                    return Err(link::lost("Waiting to reconnect"));
                }
                let session = Link::open(&self.address, &self.device, required);
                if session.is_err() {
                    self.retry = Instant::now() + self.delay;
                    self.delay = (self.delay * 2).min(Duration::from_secs(30));
                }
                self.link.insert(session?)
            }
        };
        match self.class {
            Camera => {
                link.sample_temperature()?;
                Ok(DeviceState::Camera(camera::state(
                    link,
                    &self.device,
                    self.last.as_ref(),
                )?))
            }
            Mount => Ok(DeviceState::Mount(mount::state(
                link,
                &self.device,
                self.longitude,
            )?)),
            Focuser => Ok(DeviceState::Focuser(accessories::focuser(link)?)),
            FilterWheel => Ok(DeviceState::FilterWheel(accessories::wheel(
                link,
                &self.filters,
            )?)),
            _ => unreachable!(),
        }
    }

    fn apply(&mut self, command: &DeviceCommand, stop: &Interrupt) -> Result<()> {
        use DeviceClass::*;
        if !matches!(command, DeviceCommand::Abort {}) {
            stop.check()?;
        }
        let link = self
            .link
            .as_mut()
            .ok_or_else(|| link::lost("Wait for device status"))?;
        link.refresh()?;
        match self.class {
            Camera => camera::command(link, &self.device, &mut self.last, command, stop),
            Mount => mount::command(link, &self.device, self.longitude, command, stop),
            Focuser => accessories::focus(link, command, stop),
            FilterWheel => accessories::select(link, &self.filters, command, stop),
            _ => Err(not_for(self.class, command)),
        }
    }

    fn finish<T>(&mut self, result: Result<T>) -> Result<T> {
        if matches!(
            result,
            Err(DeviceError::Lost(_) | DeviceError::Uncertain(_))
        ) {
            // Retire both the pending responses and any in-flight image.
            self.link = None;
        } else if result.is_ok() {
            self.delay = Duration::from_secs(1);
        }
        result
    }
}

impl Driver for Indi {
    fn info(&self) -> DriverInfo {
        DriverInfo {
            class: self.class,
            backend: Backend::Indi,
            name: self.device.clone(),
        }
    }
    fn state(&mut self) -> Result<DeviceState> {
        let result = self.read();
        self.finish(result)
    }
    fn command(&mut self, command: &DeviceCommand, stop: &Interrupt) -> Result<()> {
        let result = self.apply(command, stop);
        self.finish(result)
    }
    fn frame(&self) -> Option<Frame> {
        self.last.clone()
    }
    fn close(&mut self) {
        if self.class == DeviceClass::Mount
            && let Some(link) = self.link.as_mut()
        {
            let _ = mount::stop_if_moving(link);
        }
        // CONNECTION is shared, even by other roles of the same camera.
        self.link = None;
    }
}
