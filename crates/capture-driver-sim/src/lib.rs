//! Simulated devices.
//!
//! The guide camera draws a star field with tomoshibi's synthetic frames
//! (stars with known positions, read and shot noise, a hot pixel) and
//! measures each frame with tomoshibi's port of PHD2's star finder, as the
//! guider will. A frame is returned at once; the exposure time is
//! recorded, not waited for.

use capture_device::{DeviceError, Driver, DriverInfo, not_for};
use capture_types::{
    Backend, CameraState, DeviceClass, DeviceCommand, DeviceState, FrameSummary, StarSummary,
};
use tomoshibi::GuideFrame;
use tomoshibi::autofind::{AutoFindParams, MULTI_STAR_LIST_SIZE, auto_find};
use tomoshibi_synth::{Scene, StarSpec};

/// The longest exposure the simulated camera takes, in seconds.
pub const MAX_EXPOSURE_SECONDS: f64 = 3600.0;

/// A simulated guide camera.
pub struct SimCamera {
    width: usize,
    height: usize,
    /// Stars as (x, y, flux at 1 s, sigma).
    stars: Vec<(f64, f64, f64, f64)>,
    sequence: u64,
    last: Option<FrameSummary>,
    pixels: Vec<u16>,
}

impl Default for SimCamera {
    fn default() -> Self {
        Self::new(640, 480)
    }
}

impl SimCamera {
    pub fn new(width: usize, height: usize) -> Self {
        // a fixed field, spread over the frame and well inside its edges
        let mut rng = tomoshibi_synth::Rng::new(7);
        let stars = (0..10)
            .map(|i| {
                let x = 40.0 + rng.uniform() * (width as f64 - 80.0);
                let y = 40.0 + rng.uniform() * (height as f64 - 80.0);
                let flux = 40_000.0 / f64::from(i + 1);
                (x, y, flux, 1.4 + rng.uniform() * 0.4)
            })
            .collect();
        Self {
            width,
            height,
            stars,
            sequence: 0,
            last: None,
            pixels: Vec::new(),
        }
    }

    /// The newest frame's pixels, row by row.
    pub fn pixels(&self) -> &[u16] {
        &self.pixels
    }

    fn expose(&mut self, seconds: f64) -> Result<(), DeviceError> {
        if !(seconds > 0.0 && seconds <= MAX_EXPOSURE_SECONDS) {
            return Err(DeviceError::Rejected(format!(
                "Exposure must be more than 0 and at most {MAX_EXPOSURE_SECONDS} s"
            )));
        }
        self.sequence += 1;
        // a slow drift, so frames differ as a mount's would
        let drift = self.sequence as f64 * 0.25;
        let mut scene = Scene::new(self.width, self.height, 600.0)
            .with_noise(8.0, 1.0)
            .with_hot_pixel(17, 23, 65_000);
        for &(x, y, flux, sigma) in &self.stars {
            scene = scene.with_star(StarSpec {
                x: x + drift,
                y: y - drift * 0.5,
                flux: flux * seconds.min(10.0),
                sigma,
            });
        }
        self.pixels = scene.render(self.sequence);
        let frame = GuideFrame::new(self.width, self.height, self.pixels.clone())
            .map_err(|e| DeviceError::Failed(format!("{e:?}")))?;
        let stars = auto_find(
            &frame,
            &AutoFindParams {
                max_stars: MULTI_STAR_LIST_SIZE,
                ..AutoFindParams::default()
            },
        )
        .map(|found| {
            found
                .stars
                .iter()
                .map(|f| StarSummary {
                    x: f.star.x,
                    y: f.star.y,
                    hfd: f.star.hfd,
                    snr: f.star.snr,
                })
                .collect()
        })
        .unwrap_or_default();
        let sum: f64 = self.pixels.iter().map(|&p| f64::from(p)).sum();
        self.last = Some(FrameSummary {
            sequence: self.sequence,
            exposure_seconds: seconds,
            mean_adu: sum / self.pixels.len() as f64,
            max_adu: self.pixels.iter().copied().max().unwrap_or(0),
            stars,
        });
        Ok(())
    }
}

impl Driver for SimCamera {
    fn info(&self) -> DriverInfo {
        DriverInfo {
            class: DeviceClass::Camera,
            name: "Simulated guide camera".into(),
            backend: Backend::Simulator,
        }
    }

    fn state(&mut self) -> Result<DeviceState, DeviceError> {
        Ok(DeviceState::Camera(CameraState {
            width: self.width as u32,
            height: self.height as u32,
            exposing: false,
            last_frame: self.last.clone(),
        }))
    }

    fn command(&mut self, command: &DeviceCommand) -> Result<(), DeviceError> {
        match *command {
            DeviceCommand::Expose { seconds } => self.expose(seconds),
            _ => Err(not_for(DeviceClass::Camera, command)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn last(camera: &mut SimCamera) -> FrameSummary {
        match camera.state().unwrap() {
            DeviceState::Camera(c) => c.last_frame.expect("a frame"),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn frames_carry_stars_the_finder_sees() {
        let mut camera = SimCamera::default();
        camera
            .command(&DeviceCommand::Expose { seconds: 2.0 })
            .unwrap();
        let frame = last(&mut camera);
        assert_eq!(frame.sequence, 1);
        assert_eq!(camera.pixels().len(), 640 * 480);
        assert!(
            frame.mean_adu > 590.0 && frame.mean_adu < 700.0,
            "{frame:?}"
        );
        assert!(
            frame.stars.len() >= 5,
            "the finder sees most of the ten stars: {:?}",
            frame.stars
        );
        let brightest = &frame.stars[0];
        assert!(brightest.hfd > 1.0 && brightest.hfd < 6.0, "{brightest:?}");
        assert!(
            frame
                .stars
                .iter()
                .all(|s| (s.x - 17.0).abs() > 2.0 || (s.y - 23.0).abs() > 2.0),
            "the hot pixel is not a star"
        );

        camera
            .command(&DeviceCommand::Expose { seconds: 2.0 })
            .unwrap();
        assert_eq!(last(&mut camera).sequence, 2);
    }

    #[test]
    fn bad_exposures_and_other_commands_are_refused() {
        let mut camera = SimCamera::default();
        for seconds in [0.0, -1.0, f64::NAN, 4000.0] {
            assert!(matches!(
                camera.command(&DeviceCommand::Expose { seconds }),
                Err(DeviceError::Rejected(_))
            ));
        }
        assert!(matches!(
            camera.command(&DeviceCommand::Park {}),
            Err(DeviceError::Rejected(_))
        ));
    }
}
