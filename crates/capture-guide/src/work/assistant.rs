//! Drift check on a single star. We never start the correction loop.
//! Only the optional Dec test can request pulses, with a per-command
//! limit, a total travel budget and no retry on an uncertain result.
use super::*;
use crate::{
    darks::Corrector,
    inspection::{self, Inspection},
    rejected,
};
use capture_types::{
    DecBacklash, DeviceCommand, GuideAdvice, GuideAssistant, GuideDrift, LONGEST_PULSE_MS,
    MountState, PositionState,
};
use tomoshibi::{
    GuideFrame, Star,
    assistant::{GaSample, GaSetup, GuidingAssistant},
    backlash::{
        BacklashMeasurement, BacklashMeasurementResult, MeasurementFrame, MeasurementQuality,
    },
    transform::{MountTransform, Point},
};

/// Includes clearing, measurement and return motion, both ways.
const TOTAL_PULSE_MS: u32 = 90_000;
const TEST_TIMEOUT: Duration = Duration::from_secs(240);
const PULSES: u32 = 96;

struct Sample {
    star: Star,
    frame: Frame,
}

impl Sample {
    fn point(&self) -> Point {
        Point::new(self.star.x, self.star.y)
    }
}

struct Check {
    profile: RigProfile,
    mount: MountState,
    correction: Option<Corrector>,
    axes: MountTransform,
    scale: f64,
    ga: GuidingAssistant,
    setup: GaSetup,
}

fn failed(why: &str) -> DeviceError {
    DeviceError::Failed(why.to_owned())
}

impl Work {
    fn test(&mut self) -> &mut GuideAssistant {
        self.guiding.assistant.as_deref_mut().expect("assistant")
    }

    /// Recheck before every frame and again before moving. A concurrent
    /// slew also cancels our guide claim at the mount owner.
    fn tracking(&self, start: &MountState) -> Result<(), DeviceError> {
        if self.devices.claim.ending() != Ending::None {
            return Err(DeviceError::Aborted("Guide test cancelled".into()));
        }
        let mount = self.rig.get(&self.devices.mount.0).expect("claimed mount");
        let at = mount_state(mount)?;
        if at.slewing
            || !at.tracking
            || at.parked
            || at.position_state == PositionState::Unknown
            || at.guide_rate != start.guide_rate
            || at.pier_side != start.pier_side
        {
            return rejected("Check mount position and tracking");
        }
        Ok(())
    }

    fn sample(
        &mut self,
        mut frame: Frame,
        near: Option<Point>,
        corrector: Option<&Corrector>,
    ) -> Result<Sample, DeviceError> {
        if (frame.width, frame.height) != self.frame {
            return rejected("Guide image size changed");
        }
        if let Some(master) = corrector {
            let mut corrected = GuideFrame::new(frame.width, frame.height, frame.pixels.to_vec())
                .map_err(|e| DeviceError::Failed(e.to_string()))?;
            master.apply(&self.rig, &frame, &mut corrected);
            self.show_correction();
            frame.pixels = corrected.into_data().into();
        }
        // Never switch to a fresh candidate after losing the original
        // star, even between strokes of a backlash measurement.
        let star = match near {
            None => inspection::candidate(&frame),
            Some(p) => inspection::measure(&frame, p.x, p.y),
        }
        .filter(|s| {
            s.was_found()
                && [s.snr, s.mass, s.hfd, s.x, s.y]
                    .iter()
                    .all(|v| v.is_finite())
        })
        .ok_or_else(|| {
            failed(if near.is_some() {
                "Guide star lost"
            } else {
                "No guide star"
            })
        })?;
        if Inspection::saturated(&star) {
            return rejected("Star saturated. Shorten exposure");
        }
        if let Some(p) = near
            && (star.x - p.x).hypot(star.y - p.y) > 12.0
        {
            return rejected("Guide star moved too far");
        }
        self.shared.lock_star(Some((frame.clone(), star)));
        Ok(Sample { frame, star })
    }

    fn follow_star(&mut self, check: &Check, previous: &Sample) -> Result<Sample, DeviceError> {
        self.tracking(&check.mount)?;
        let frame = self.devices.look(self.guiding.request.settings.seconds)?;
        let next = self.sample(frame, Some(previous.point()), check.correction.as_ref())?;
        // A disappearing star next to a bright neighbour can still yield a
        // centroid. Stop the test rather than move on that measurement.
        let ratio = next.star.mass / previous.star.mass;
        if !(0.33..=3.0).contains(&ratio) {
            return rejected("Guide star brightness changed");
        }
        Ok(next)
    }

    pub(super) fn assess(&mut self) -> Result<(), DeviceError> {
        let (frame, mount) = self.prepare()?;
        self.tracking(&mount)?;
        let saved = self
            .stored
            .as_ref()
            .ok_or_else(|| failed("Calibrate the guide camera first"))?
            .saved
            .clone();
        let scale = self
            .guiding
            .request
            .settings
            .scale_arcsec
            .expect("checked scale");
        let cal = saved.calibration;
        if !cal.has_dec() || !cal.y_rate.is_finite() || cal.y_rate <= 0. {
            return rejected("Calibrate both axes first");
        }
        let profile = self.profile(&frame, mount.guide_rate, mount.dec_degrees);
        let correction = self.shared.darks.prepare(
            &self.rig,
            &self.devices.camera,
            &frame,
            self.correction.clone(),
        );
        self.show_correction();
        let mut current = self.sample(frame, None, correction.as_ref())?;
        let mut setup = GaSetup::from_mount(
            &mut profile.build_mount(),
            scale,
            Some(mount.dec_degrees.to_radians()),
            current.star.hfd,
        );
        setup.focal_length_mm = f64::from(profile.focal_length_mm);
        setup.pixel_size_um = profile.pixel_size_um;
        setup.binning = profile.binning;
        setup.max_hw_binning = profile.max_hw_binning;
        setup.calibration_issue = saved.issue;
        setup.calibration_details = Some(saved.details);
        let mut check = Check {
            ga: GuidingAssistant::new(profile.exposure_ms, profile.multi_star, 0),
            profile,
            mount,
            correction,
            scale,
            setup,
            axes: MountTransform::new(cal),
        };
        let lock = current.point();
        let started = Instant::now();
        let mut last_update = None;
        loop {
            let elapsed = started.elapsed();
            let p = current.point();
            check.ga.add_sample(&GaSample {
                time_ms: elapsed.as_millis() as u64,
                mount_offset: check
                    .axes
                    .camera_to_mount(Point::new(p.x - lock.x, p.y - lock.y)),
                snr: current.star.snr,
                mass: current.star.mass,
            });
            let seconds = elapsed.as_secs() as u32;
            if last_update != Some(seconds) {
                last_update = Some(seconds);
                let test = self.test();
                test.samples = check.ga.sample_count() as u32;
                test.elapsed_seconds = seconds;
                test.drift = drift(&check);
                self.stage(GuideStage::Measuring {});
            }
            if seconds >= self.test().duration_seconds {
                break;
            }
            current = self.follow_star(&check, &current)?;
        }
        if check.ga.sample_count() < 5 || self.test().drift.is_none() {
            return rejected("Too few samples. Increase duration");
        }
        check.setup.star_hfd = current.star.hfd;
        if self.test().backlash {
            self.measure_backlash(&mut check, current)?;
        }
        self.tracking(&check.mount)?;
        if check.ga.long_enough() {
            let rec = check.ga.recommend(&check.setup);
            let valid = self
                .test()
                .result
                .as_ref()
                .is_some_and(|r| r.problem.is_none());
            self.test().recommendation = Some(GuideAdvice {
                min_seconds: rec.min_exposure_s,
                max_seconds: rec.max_exposure_s,
                ra_min_move: rec.ra_min_move,
                dec_min_move: rec.dec_min_move,
                backlash_ms: rec.backlash_comp_ms.filter(|_| valid),
            });
        }
        self.test().complete = true;
        self.keep();
        Ok(())
    }

    fn measure_backlash(
        &mut self,
        check: &mut Check,
        mut current: Sample,
    ) -> Result<(), DeviceError> {
        let started = Instant::now();
        let rate = check.axes.calibration().y_rate;
        let mut measurement = BacklashMeasurement::new(Some(rate), check.ga.dec_drift_per_min());
        let mut total_ms = 0;
        self.stage(GuideStage::Backlash {});
        loop {
            self.tracking(&check.mount)?;
            let exposure = MeasurementFrame {
                position: current.point(),
                frame_size: (current.frame.width, current.frame.height),
                max_move_px: 12,
                calibration_step_ms: check.profile.calibration_step_ms,
                time_ms: started.elapsed().as_millis() as u64,
            };
            let pulse = measurement.step(&exposure, |p| check.axes.camera_to_mount(p));
            if measurement.is_done() {
                break;
            }
            // Initialization establishes a reference without a pulse.
            // Continue with a new measurement on the next frame.
            let Some(pulse) = pulse else {
                if started.elapsed() >= TEST_TIMEOUT {
                    return rejected("Backlash test limit");
                }
                current = self.follow_star(check, &current)?;
                continue;
            };
            let direction = match pulse.direction {
                Direction::North => GuideDirection::North,
                Direction::South => GuideDirection::South,
                _ => return rejected("Unexpected guide direction"),
            };
            let mut left = u32::try_from(pulse.duration_ms).unwrap_or_default();
            if left == 0 || left > TOTAL_PULSE_MS - total_ms || f64::from(left) * rate > 12. {
                return rejected("Backlash travel limit");
            }
            while left > 0 {
                self.tracking(&check.mount)?;
                if self.test().pulses >= PULSES || started.elapsed() >= TEST_TIMEOUT {
                    return rejected("Backlash test limit");
                }
                let milliseconds = left.min(LONGEST_PULSE_MS);
                left -= milliseconds;
                total_ms += milliseconds;
                let test = self.test();
                test.direction = Some(direction);
                test.pulse_ms = milliseconds;
                test.pulses += 1;
                self.publish();
                let pulse = DeviceCommand::PulseGuide {
                    direction,
                    milliseconds,
                };
                self.devices
                    .runtime
                    .block_on(self.devices.claim.pulse(&self.devices.mount, pulse))?;
            }
            current = self.follow_star(check, &current)?;
        }
        let measured = measurement.result();
        let test = self.test();
        test.direction = None;
        test.result = Some(backlash(&measured));
        check.ga.backlash_measured(measured);
        Ok(())
    }
}

fn drift(check: &Check) -> Option<GuideDrift> {
    let stats = check
        .ga
        .measurements(check.scale, check.setup.declination)?;
    let polar = stats.polar_alignment_error;
    Some(GuideDrift {
        ra_per_min: stats.ra_drift_per_min,
        dec_per_min: stats.dec_drift_per_min,
        ra_rms: stats.ra_rms,
        dec_rms: stats.dec_rms,
        polar_error_arcmin: (polar.is_finite() && check.mount.dec_degrees.abs() < 85.)
            .then_some(polar),
        snr: stats.mean_snr,
    })
}

fn backlash(value: &BacklashMeasurementResult) -> DecBacklash {
    use MeasurementQuality::*;
    let problem = match value.quality {
        Valid if value.failure.is_none() && !value.exempted => None,
        TooFewNorth => Some("Too few north moves"),
        TooFewSouth => Some("Too few south moves"),
        BacklashNotCleared => Some("Backlash did not clear"),
        Sanity => Some("Erratic Dec motion"),
        Valid => Some("Backlash inconclusive"),
    };
    DecBacklash {
        pixels: value.backlash_px,
        milliseconds: value.backlash_ms,
        sigma_ms: value.sigma_ms,
        problem: problem.map(Into::into),
        north: value.north_steps.clone(),
        south: value.south_steps.clone(),
    }
}
