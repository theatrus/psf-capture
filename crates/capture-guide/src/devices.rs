//! The rig's devices, as tomoshibi knows a guide camera and a mount.
//!
//! tomoshibi's calls block, on its session's own thread, so each waits
//! there for the device's owner.

use crate::calibration::guider_side;
use crate::mount_state;
use capture_device::{Claim, DeviceError, Frame, Rig};
use capture_tomoshibi::device::{
    CameraProperties, DeviceError as Fault, GuideCamera, GuideOutput, MountReport,
};
use capture_types::{DeviceCommand, DeviceId, GuideDirection, ImageType, LONGEST_PULSE_MS};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::runtime::Handle;
use tomoshibi::calibration::Coordinates;
use tomoshibi::transform::{GuidePulse, Pointing};
use tomoshibi::{Direction, GuideFrame};

/// What both of them hold.
#[derive(Clone)]
pub(crate) struct Devices {
    pub rig: Arc<Rig>,
    pub claim: Arc<Claim>,
    pub camera: DeviceId,
    pub mount: DeviceId,
    pub runtime: Handle,
    /// Why the camera failed last, for whoever asks why guiding ended.
    pub fault: Arc<Mutex<Option<String>>>,
    pub history: Arc<crate::evidence::History>,
}

impl Devices {
    /// Takes one guide frame.
    pub fn look(&self, seconds: f64) -> Result<Frame, DeviceError> {
        let expose = DeviceCommand::Expose {
            settings: None,
            seconds,
            image_type: ImageType::Guide,
            save: false,
            object: None,
        };
        self.runtime
            .block_on(self.claim.command(&self.camera, expose))?;
        let camera = self.rig.get(&self.camera.0);
        let frame = camera.and_then(|camera| camera.frame());
        let frame =
            frame.ok_or_else(|| DeviceError::Failed("The guide camera gave no frame".into()))?;
        self.history.push(&frame);
        Ok(frame)
    }
}

pub(crate) struct Camera {
    pub correction: Option<super::darks::Corrector>,
    pub devices: Devices,
    pub properties: CameraProperties,
}

impl GuideCamera for Camera {
    fn connect(&mut self) -> Result<(), Fault> {
        Ok(())
    }

    fn disconnect(&mut self) {}

    fn is_connected(&self) -> bool {
        // its owner connects it, and says so if it is gone
        true
    }

    fn properties(&self) -> CameraProperties {
        self.properties.clone()
    }

    fn capture(&mut self, exposure_ms: u32, _: u32) -> Result<GuideFrame, Fault> {
        let seconds = Duration::from_millis(exposure_ms.into()).as_secs_f64();
        let taken = self.devices.look(seconds).and_then(|frame| {
            let mut light = GuideFrame::new(frame.width, frame.height, frame.pixels.to_vec())
                .map_err(|e| DeviceError::Failed(e.to_string()))?;
            if let Some(master) = &self.correction {
                master.apply(&self.devices.rig, &frame, &mut light);
            }
            Ok(light)
        });
        taken.map_err(|e| {
            let why = e.to_string();
            let mut fault = self.devices.fault.lock().unwrap_or_else(|p| p.into_inner());
            *fault = Some(format!("The guide camera failed: {why}"));
            Fault::Failed(why)
        })
    }
}

pub(crate) struct Mount(pub Devices);

impl GuideOutput for Mount {
    fn name(&self) -> String {
        let mount = self.0.rig.get(&self.0.mount.0);
        mount.map_or_else(|| self.0.mount.0.clone(), |m| m.info().name.clone())
    }

    fn connect(&mut self) -> Result<(), Fault> {
        Ok(())
    }

    fn disconnect(&mut self) {}

    fn is_connected(&self) -> bool {
        true
    }

    fn pulse(&mut self, pulse: GuidePulse, _: u32) -> Result<(), Fault> {
        let direction = match pulse.direction {
            Direction::North => GuideDirection::North,
            Direction::South => GuideDirection::South,
            Direction::East => GuideDirection::East,
            Direction::West => GuideDirection::West,
        };
        // calibration near the pole may ask for longer ones than a mount
        // is given
        let mut left = u32::try_from(pulse.duration_ms).unwrap_or_default();
        while left > 0 {
            let milliseconds = left.min(LONGEST_PULSE_MS);
            left -= milliseconds;
            let command = DeviceCommand::PulseGuide {
                direction,
                milliseconds,
            };
            let sent = self.0.claim.pulse(&self.0.mount, command);
            self.0
                .runtime
                .block_on(sent)
                .map_err(|e| Fault::Failed(e.to_string()))?;
        }
        Ok(())
    }

    fn report(&mut self) -> Option<MountReport> {
        let mount = mount_state(self.0.rig.get(&self.0.mount.0)?).ok()?;
        Some(MountReport {
            pointing: Pointing {
                declination: Some(mount.dec_degrees.to_radians()),
                right_ascension: Some((mount.ra_hours * 15.0).to_radians()),
                pier_side: guider_side(mount.pier_side),
                ..Pointing::default()
            },
            coordinates: Some(Coordinates {
                ra: mount.ra_hours,
                dec: mount.dec_degrees,
            }),
            guide_speeds: mount.guide_rate.map(|rate| (rate, rate)),
        })
    }
}
