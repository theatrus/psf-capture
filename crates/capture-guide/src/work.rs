//! Guiding under way: sets tomoshibi up, and follows what it says until it
//! is over.

mod assistant;
pub(crate) mod motion;
mod pec;

use crate::calibration::{Calibrations, Fits, Stored};
use crate::clock::LocalClock;
use crate::devices::{Camera, Devices, Mount};
use crate::{Now, Shared, mount_state, plain, publish, settle};
use capture_device::{Claim, DeviceError, Ending, Frame, Rig, frame::now_ms};
use capture_tomoshibi::clock::Clock;
use capture_tomoshibi::device::CameraProperties;
use capture_tomoshibi::event::{AlertKind, GuideStepEvent};
use capture_tomoshibi::{Command, Event, EventRecord, Runner, Session, SessionConfig};
use capture_types::{
    CalibrationPolicy, EventKind, GUIDE_STEPS, GuideDirection, GuideRms, GuideStage, GuideStep,
    Guiding, JournalRecord,
};
use std::fs::{self, File};
use std::io::Write;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::runtime::Handle;
use tomoshibi::Direction;
use tomoshibi::control::{ControlFailure, SettleDone};
use tomoshibi::log_writer::{CameraInfo, ExposureInfo, GuideLogWriter, LogSetup};
use tomoshibi::mount::AxisMove;
use tomoshibi::profile::RigProfile;
use tomoshibi::saved_calibration::SavedCalibration;
use tomoshibi::setup;

/// How often it looks whether it is to end, while the guider says nothing.
const LOOK: Duration = Duration::from_millis(50);
/// How many pulses in a row may fail.
const PULSE_FAILURES: u32 = 5;
/// The size of a pixel that the camera does not tell, in micrometres. Only
/// the image scale matters, which comes from the settings.
const PIXEL: f64 = 3.75;
/// The sidereal rate, in arcseconds a second.
const SIDEREAL: f64 = 15.041;

pub(crate) struct Work {
    rig: Arc<Rig>,
    shared: Arc<Shared>,
    calibrations: Arc<Calibrations>,
    devices: Devices,
    correction: Arc<Mutex<Option<capture_types::GuideCorrection>>>,
    guiding: Guiding,
    motion: Option<motion::Follow>,
    settles: u64,
    settling: bool,
    focusing: bool,
    settled: bool,
    lost: bool,
    period: pec::Period,
    /// The size of the guide frames.
    frame: (usize, usize),
    /// The calibration in use, as it is kept.
    stored: Option<Stored>,
    rotation: Option<(u64, Option<f64>)>,
    /// A rejected calibration ends this session before it can report
    /// a successful settle to the capture loop.
    held: Option<String>,
    retry_calibration: bool,
    /// The next one to be saved is new.
    fresh: bool,
    /// How far the last dither went, and when, until it has settled.
    dither: Option<(f64, Instant)>,
}

impl Work {
    pub fn new(
        rig: Arc<Rig>,
        shared: Arc<Shared>,
        calibrations: Arc<Calibrations>,
        claim: Claim,
        runtime: Handle,
        guiding: Guiding,
        table: Option<Arc<capture_astro::ephemeris::Ephemeris>>,
    ) -> Self {
        let devices = Devices {
            rig: rig.clone(),
            claim: Arc::new(claim),
            camera: guiding.request.settings.camera.clone(),
            mount: guiding.mount.clone(),
            runtime,
            fault: Arc::new(Mutex::new(None)),
            history: Arc::new(super::evidence::History::new(
                rig.clone(),
                guiding.request.settings.camera.clone(),
            )),
        };
        Self {
            rig,
            shared,
            calibrations,
            devices,
            correction: Arc::default(),
            guiding,
            motion: table.map(motion::Follow::new),
            settles: 0,
            settling: true,
            focusing: false,
            settled: false,
            lost: false,
            period: pec::Period::default(),
            frame: (0, 0),
            stored: None,
            rotation: None,
            held: None,
            retry_calibration: false,
            fresh: false,
            dither: None,
        }
    }

    /// Guides until something ends it. The devices are let go as it
    /// returns.
    pub fn go(mut self) -> GuideStage {
        if self.guiding.assistant.is_some() {
            let result = self.assess();
            let stage = if self.devices.claim.ending() > Ending::None {
                self.over(String::new())
            } else {
                match result {
                    Ok(()) => GuideStage::Ended {},
                    Err(err) => self.over(err.to_string()),
                }
            };
            self.devices.history.finish();
            return stage;
        }
        let mut stage = self.attempt();
        if self.can_retry(&stage) {
            // The first runner has stopped. Keep the same exclusive claim
            // and stop signal across the one permitted fresh measurement.
            self.guiding.retry_reason = self.held.take();
            self.retry_calibration = false;
            self.stored = None;
            self.fresh = false;
            self.guiding.calibration = None;
            self.stage(GuideStage::Starting {});
            stage = self.attempt();
        }
        if let GuideStage::Failed { reason } | GuideStage::Held { reason } = &stage {
            self.devices.history.loss(reason);
        }
        self.devices.history.finish();
        stage
    }

    fn can_retry(&self, stage: &GuideStage) -> bool {
        matches!(stage, GuideStage::Held { .. })
            && self.guiding.request.settings.poor_calibration
                == Some(CalibrationPolicy::Recalibrate)
            && self.guiding.retry_reason.is_none()
            && self.retry_calibration
            && self.devices.claim.ending() == Ending::None
    }

    fn check_calibration(&mut self, problem: Option<String>) -> Option<String> {
        // A measurement always needs valid geometry. Do not replace the
        // operator's normal guiding policy when journaling a test.
        let policy = self
            .guiding
            .request
            .settings
            .poor_calibration
            .unwrap_or_default();
        if self.motion.is_none()
            && self.guiding.assistant.is_none()
            && policy == CalibrationPolicy::Warn
        {
            return None;
        }
        self.retry_calibration = problem.is_some();
        self.held = problem.map(|why| format!("Check calibration · {why}"));
        self.held.clone()
    }

    fn attempt(&mut self) -> GuideStage {
        if self.devices.claim.ending() != Ending::None {
            return self.over(String::new());
        }
        let clock = Arc::new(LocalClock::default());
        let session = match self.set_up(&clock) {
            Ok(session) => session,
            Err(e) => return self.over(e.to_string()),
        };
        let runner = Runner::spawn(session, clock);
        let guider = runner.handle();
        let events = guider.subscribe().and_then(|events| {
            guider.call(Command::Connect)?;
            let settings = &self.guiding.request.settings;
            guider.send(Command::Guide {
                settle: settle(settings),
                recalibrate: false,
                roi: None,
            })?;
            Ok(events)
        });
        let stage = match events {
            Ok(events) => {
                if let Some(live) = self.shared.lock().as_mut() {
                    live.guider = Some(guider);
                }
                self.follow(&events)
            }
            Err(e) => self.over(format!("The guider did not start: {e:?}")),
        };
        let retry = self.can_retry(&stage);
        if retry {
            if let Some(live) = self.shared.lock().as_mut() {
                live.guider = None;
                live.inspection = None;
            }
        } else {
            // End any exposure in flight when releasing this guide claim.
            self.devices.claim.end().cancel();
        }
        drop(runner.shutdown());
        if retry && self.devices.claim.ending() != Ending::None {
            return self.over(String::new());
        }
        stage
    }

    /// Take the first frame and check the mount, rotator and saved calibration.
    fn prepare(&mut self) -> Result<(Frame, capture_types::MountState), DeviceError> {
        let settings = self.guiding.request.settings.clone();
        let frame = self.devices.look(settings.seconds)?;
        self.frame = (frame.width, frame.height);
        let mount = self.rig.get(&self.guiding.mount.0);
        let mount = mount_state(mount.expect("devices are never removed"))?;
        let turned = self
            .rig
            .journal()
            .last_of("camera_turned")
            .map_err(|e| DeviceError::Storage(e.to_string()))?
            .map_or(0, |r| r.seq);
        let mut degrees = None;
        for rotator in self
            .rig
            .devices()
            .iter()
            .filter(|d| d.info().class == capture_types::DeviceClass::Rotator)
        {
            let snapshot = rotator.snapshot();
            match snapshot.state {
                Some(capture_types::DeviceState::Rotator(at))
                    if !at.moving
                        && snapshot.connection == capture_types::Connection::Connected =>
                {
                    degrees = Some(at.degrees)
                }
                _ => {
                    return Err(DeviceError::Rejected(
                        "Check rotator position before guiding".into(),
                    ));
                }
            }
        }
        self.rotation = (degrees.is_some() || turned > 0).then_some((turned, degrees));
        if !self.guiding.request.recalibrate && self.guiding.retry_reason.is_none() {
            self.stored = self.calibrations.find(&Fits {
                rotation: self.rotation,
                camera: &settings.camera,
                mount: &self.guiding.mount,
                pier_side: mount.pier_side,
                scale_arcsec: settings.scale_arcsec,
                frame: self.frame,
                guide_rate: mount.guide_rate,
            });
        }
        self.guiding.calibration = self.stored.as_ref().map(Stored::summary);
        self.publish();
        let problem = self
            .guiding
            .calibration
            .as_ref()
            .and_then(|c| c.problem.clone());
        if let Some(reason) = self.check_calibration(problem) {
            return Err(DeviceError::Rejected(reason));
        }

        Ok((frame, mount))
    }

    fn set_up(&mut self, clock: &LocalClock) -> Result<Session, DeviceError> {
        let (frame, mount) = self.prepare()?;
        let mut profile = self.profile(&frame, mount.guide_rate, mount.dec_degrees);
        profile.calibration = self.stored.as_ref().map(|s| s.saved.clone());
        profile.auto_restore_calibration = Some(self.stored.is_some());
        let ra = self
            .guiding
            .request
            .settings
            .predictive_pec
            .map(|settings| self.period.configure(&mut profile, settings))
            .transpose()?;
        let properties = CameraProperties {
            name: frame.sensor.model.clone(),
            width: frame.width,
            height: frame.height,
            pixel_size_um: Some(profile.pixel_size_um),
            gain: frame.sensor.gain.and_then(|gain| i32::try_from(gain).ok()),
            has_shutter: false,
        };
        let correction = self.shared.darks.prepare(
            &self.rig,
            &self.devices.camera,
            &frame,
            self.correction.clone(),
        );
        self.show_correction();
        let log = self.log(clock, &profile, mount.guide_rate, &frame);
        let config = SessionConfig {
            stop_after_pulse_failures: Some(PULSE_FAILURES),
            // so that no two nights dither along the same path
            dither_seed: self.guiding.started_at_ms,
            ..SessionConfig::new(profile)
        };
        let camera = Camera {
            correction,
            devices: self.devices.clone(),
            properties,
        };
        let output = Mount(self.devices.clone());
        let mut session =
            Session::new(config, Box::new(camera), Box::new(output), Arc::new(*clock));
        if let Some(ra) = ra {
            session = session.with_ra_algorithm(ra);
        }
        session.set_log(log);
        Ok(session)
    }

    /// PHD2's settings for a new rig, as its wizard makes them from the
    /// image scale.
    fn profile(&self, frame: &Frame, guide_rate: Option<f64>, declination: f64) -> RigProfile {
        let settings = &self.guiding.request.settings;
        let name = settings.camera.0.clone();
        let speed = guide_rate
            .filter(|rate| *rate > 0.0)
            .unwrap_or(setup::DEFAULT_GUIDE_SPEED);
        let pixel = frame.sensor.pixel_um.unwrap_or(PIXEL);
        let mut profile = match settings.scale_arcsec {
            Some(scale) => {
                // the focal length that makes the scale
                let focal = (206.265 * pixel / scale).round().max(1.0) as u32;
                let mut profile = setup::new_profile(&name, focal, pixel, 1, speed, false);
                profile.calibration_step_ms = setup::calibration_step_ms(
                    focal,
                    pixel,
                    1,
                    speed,
                    setup::DEFAULT_STEPS,
                    declination,
                    profile.calibration_distance,
                );
                profile
            }
            None => RigProfile {
                name,
                pixel_size_um: pixel,
                guide_speed: speed,
                multi_star: true,
                ..RigProfile::default()
            },
        };
        profile.exposure_ms = (settings.seconds * 1000.0).round() as u32;
        profile.bayer = frame.sensor.bayer.is_some();
        profile
    }

    /// Opens a log in PHD2's format, if they are kept.
    fn log(
        &self,
        clock: &LocalClock,
        profile: &RigProfile,
        guide_rate: Option<f64>,
        frame: &Frame,
    ) -> Option<GuideLogWriter<Box<dyn Write + Send>>> {
        let folder = self.calibrations.folder()?.join("logs");
        let now = clock.timestamp();
        let mut stamp = now.replace(' ', "_").replace(':', "");
        if self.guiding.retry_reason.is_some() {
            stamp.push_str("_retry");
        }
        let camera = plain(&self.guiding.request.settings.camera);
        let open = || {
            fs::create_dir_all(&folder)?;
            let file = create_log(&folder, &format!("GuideLog_{stamp}_{camera}"))?;
            let mount = self.rig.get(&self.guiding.mount.0);
            let setup = LogSetup {
                profile: profile.name.clone(),
                // The rounded focal length used to plan calibration is
                // inferred, not a measured property of the guide scope.
                pixel_scale: self.guiding.request.settings.scale_arcsec.unwrap_or(1.0),
                binning: frame.sensor.readout.map_or(1, |r| r.bin),
                exposure: ExposureInfo {
                    duration_ms: profile.exposure_ms,
                    auto: None,
                    variable_delay: None,
                },
                camera: Some(CameraInfo {
                    name: frame.sensor.model.replace(['\r', '\n'], " "),
                    gain: frame.sensor.gain.and_then(|n| i32::try_from(n).ok()),
                    width: frame.width,
                    height: frame.height,
                    pixel_size_um: frame.sensor.pixel_um,
                    dark_exposure_ms: self
                        .guiding
                        .correction
                        .as_ref()
                        .filter(|c| {
                            c.mode == capture_types::GuideDarkMode::Dark && c.problem.is_none()
                        })
                        .map(|_| profile.exposure_ms),
                    defect_map: self.guiding.correction.as_ref().is_some_and(|c| {
                        c.mode == capture_types::GuideDarkMode::Defects && c.problem.is_none()
                    }),
                }),
                mount_name: mount.map(|m| m.info().name.clone()).unwrap_or_default(),
                guide_speeds: guide_rate.map(|rate| (rate * SIDEREAL, rate * SIDEREAL)),
                ..LogSetup::default()
            };
            let program = format!("psf-capture {} with tomoshibi", env!("CARGO_PKG_VERSION"));
            GuideLogWriter::new(
                Box::new(file) as Box<dyn Write + Send>,
                setup,
                &program,
                &now,
            )
        };
        open()
            .inspect_err(|e| tracing::warn!(error = %e, "there is no guide log"))
            .ok()
    }

    fn follow(&mut self, events: &Receiver<EventRecord>) -> GuideStage {
        loop {
            if self.devices.claim.ending() > Ending::None {
                return self.over(String::new());
            }
            if let Err(why) = self.update_motion(false) {
                self.held = Some(why);
                return self.over(String::new());
            }
            match events.recv_timeout(LOOK) {
                Ok(event) => {
                    if let Some(why) = self.hear(event) {
                        return self.over(why);
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => {
                    return self.over("The guider crashed".into());
                }
            }
        }
    }

    /// The stage it ends in: by someone's doing, or else because of `why`.
    fn over(&self, why: String) -> GuideStage {
        match self.devices.claim.ending() {
            Ending::Stopped => GuideStage::Stopped {},
            Ending::Cancelled if self.shared.asked() => GuideStage::Ended {},
            Ending::Cancelled => GuideStage::Failed {
                reason: "The mount was given something else to do".into(),
            },
            Ending::None => match &self.held {
                Some(reason) => GuideStage::Held {
                    reason: reason.clone(),
                },
                None => GuideStage::Failed { reason: why },
            },
        }
    }

    /// Why guiding stopped by itself.
    fn fault(&self) -> String {
        let fault = self.devices.fault.lock();
        let fault = fault.unwrap_or_else(|p| p.into_inner()).take();
        fault
            .or_else(|| self.guiding.warning.clone())
            .unwrap_or_else(|| "Guiding stopped by itself".into())
    }

    fn show_correction(&mut self) {
        let actual = self
            .correction
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if self.guiding.correction != actual {
            self.guiding.correction = actual;
            self.publish();
        }
    }

    /// Takes in what the guider says. Returns why it is over, if it is.
    fn hear(&mut self, record: EventRecord) -> Option<String> {
        self.show_correction();
        match record.event {
            Event::StartGuiding if self.motion.is_some() => {
                if let Err(why) = self.update_motion(true) {
                    self.held = Some(why.clone());
                    return Some(why);
                }
            }
            Event::LockPositionShiftLimitReached if self.motion.is_some() => {
                self.held = Some("Guide star reached the edge. Recenter".into());
                return self.held.clone();
            }
            Event::StartCalibration => {
                self.guiding.calibration = None;
                self.stage(GuideStage::Calibrating {
                    direction: GuideDirection::West,
                    step: 0,
                });
            }
            Event::Calibrating(step) => {
                self.shared.calibration_star(step.x, step.y);
                let direction = match step.direction.as_str() {
                    "West" => GuideDirection::West,
                    "East" => GuideDirection::East,
                    "South" => GuideDirection::South,
                    // it goes north to take up the slack in the gears, too
                    _ => GuideDirection::North,
                };
                let step = u32::try_from(step.step).unwrap_or_default();
                self.stage(GuideStage::Calibrating { direction, step });
            }
            Event::CalibrationComplete => self.fresh = true,
            Event::CalibrationSaved(saved) => return self.calibrated(*saved),
            Event::CalibrationFailed(why) => {
                self.check_calibration(Some(why.clone()));
                return Some(format!(
                    "{why}. See that the mount moves and the star is clear"
                ));
            }
            Event::Paused => {
                self.focusing = true;
                self.stand();
            }
            Event::Resumed => {
                self.focusing = false;
                self.settling = true;
                self.stand();
            }
            Event::SettleBegin => {
                self.settling = true;
                self.stand();
            }
            Event::GuidingDithered { dx, dy } => {
                self.dither = Some((dx.hypot(dy), Instant::now()));
            }
            Event::SettleDone(done) => return self.settle_done(done),
            Event::GuideStep(step) => self.step(&step, record.unix_time),
            Event::StarLost { .. } if self.lost => self.shared.lock_star(None),
            Event::StarLost { .. } => {
                self.shared.lock_star(None);
                self.lost = true;
                let at = capture_device::frame::now_ms();
                self.guiding.lost_since_ms = Some(at);
                if !self.focusing
                    && !self.settling
                    && self.dither.is_none()
                    && matches!(self.guiding.stage, GuideStage::Guiding {})
                {
                    self.shared
                        .losses
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .start(self.guiding.started_at_ms, at);
                }
                self.devices.history.loss("Star lost");
                self.stand();
            }
            Event::GuidingStopped => return Some(self.fault()),
            Event::PulseFailed { error, .. } => {
                self.warn(format!("A guide pulse failed: {error}"));
            }
            Event::Alert {
                message,
                kind: AlertKind::Warning | AlertKind::Error,
            } => {
                // the calibration's own summary says it better
                if !message.starts_with("The calibration may be poor") {
                    self.warn(message);
                }
            }
            _ => {}
        }
        None
    }

    fn settle_done(&mut self, done: SettleDone) -> Option<String> {
        if self.motion.is_some()
            && done.error.is_none()
            && !self
                .guiding
                .motion
                .as_ref()
                .is_some_and(|m| m.camera_px_hour.is_some())
        {
            self.held = Some("Check moving target guiding".into());
            return self.held.clone();
        }
        let settled = match done.error {
            None => true,
            Some(ControlFailure::SettleTimeout) => {
                let within = self.guiding.request.settings.settle_within_seconds;
                self.guiding.warning = Some(format!("It did not settle within {within} s"));
                false
            }
            Some(ControlFailure::NoGuideStar) => {
                return Some("No star to guide on was found".into());
            }
            Some(_) => return Some(self.fault()),
        };
        if let Some((pixels, since)) = self.dither.take() {
            self.record(JournalRecord::GuidingDithered {
                camera: self.devices.camera.clone(),
                pixels,
                settled_seconds: settled.then(|| since.elapsed().as_secs_f64()),
            });
        }
        self.settling = false;
        self.settled = settled;
        self.settles += 1;
        self.stand();
        None
    }

    fn calibrated(&mut self, saved: SavedCalibration) -> Option<String> {
        let fresh = std::mem::take(&mut self.fresh);
        let made_at_ms = match &self.stored {
            // the same one, adjusted for where the mount points now
            Some(stored) if !fresh => stored.made_at_ms,
            _ => now_ms(),
        };
        let stored = Stored {
            rotation: self.rotation,
            camera: self.devices.camera.clone(),
            mount: self.guiding.mount.clone(),
            scale_arcsec: self.guiding.request.settings.scale_arcsec,
            frame: self.frame,
            made_at_ms,
            saved,
        };
        self.calibrations.keep(&stored);
        let calibration = stored.summary();
        self.stored = Some(stored);
        let problem = calibration.problem.clone();
        self.guiding.calibration = Some(calibration.clone());
        if fresh {
            self.record(JournalRecord::GuidingCalibrated {
                camera: self.devices.camera.clone(),
                calibration,
            });
        }
        self.publish();
        self.check_calibration(problem)
    }

    fn step(&mut self, event: &GuideStepEvent, unix_time: f64) {
        if std::mem::take(&mut self.lost) {
            self.guiding.lost_since_ms = None;
            self.stand();
        }
        let report = &event.report;
        let (Some(step), Some(star)) = (&report.step, &report.star) else {
            return;
        };
        self.shared.lock_star(
            self.devices
                .history
                .frame(event.frame)
                .map(|frame| (frame, *star)),
        );
        // east and north are positive
        let signed = |axis: &AxisMove| match axis.direction {
            Direction::East | Direction::North => axis.duration_ms,
            Direction::West | Direction::South => -axis.duration_ms,
        };
        let step = GuideStep {
            pec_period_seconds: self.period.get(),
            frame: event.frame,
            at_ms: (unix_time * 1000.0) as u64,
            ra: step.mount_offset.x,
            dec: step.mount_offset.y,
            ra_pulse_ms: signed(&step.ra),
            dec_pulse_ms: signed(&step.dec),
            snr: star.snr,
            hfd: star.hfd,
            settling: self.settling,
        };
        self.rig.guide_sample(
            &self.guiding.mount,
            &step,
            self.guiding.request.settings.scale_arcsec,
        );
        let steps = &mut self.guiding.steps;
        if steps.len() >= GUIDE_STEPS {
            steps.remove(0);
        }
        steps.push(step.clone());
        let rms = GuideRms::of(steps);
        self.guiding.rms = rms;
        self.keep();
        self.rig.bus().publish(EventKind::GuideStep { step, rms });
    }

    fn warn(&mut self, warning: String) {
        tracing::warn!(warning, "guiding");
        self.guiding.warning = Some(warning);
        self.publish();
    }

    /// The stage of guiding that has begun.
    fn stand(&mut self) {
        if self.focusing {
            self.stage(GuideStage::Focusing {});
            return;
        }
        self.stage(match (self.lost, self.settling) {
            (true, _) => GuideStage::StarLost {},
            (_, true) => GuideStage::Settling {},
            _ => GuideStage::Guiding {},
        });
    }

    fn stage(&mut self, stage: GuideStage) {
        if self.settling || self.focusing || !matches!(stage, GuideStage::StarLost {}) {
            self.shared
                .losses
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .end(self.guiding.started_at_ms, capture_device::frame::now_ms());
        }
        self.guiding.stage = stage;
        self.publish();
    }

    /// Lets whoever asks know how it stands.
    fn keep(&self) {
        self.shared.now.send_replace(Now {
            guiding: Some(self.guiding.clone()),
            settles: self.settles,
            settled: self.settled,
        });
    }

    fn publish(&self) {
        self.keep();
        publish(&self.rig, &self.guiding);
    }

    fn record(&self, record: JournalRecord) {
        if let Err(e) = self.rig.record(record) {
            tracing::error!(error = %e, "journal");
        }
    }
}

/// Logs have whole-second local timestamps. A fast retry or a clock
/// change must never truncate the previous session.
fn create_log(folder: &std::path::Path, stem: &str) -> std::io::Result<File> {
    let mut path = folder.join(format!("{stem}.txt"));
    for i in 1..=1000 {
        match File::create_new(&path) {
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                path = folder.join(format!("{stem}_{i}.txt"));
            }
            other => return other,
        }
    }
    File::create_new(path)
}

#[test]
fn a_retry_in_the_same_second_keeps_both_logs() {
    let dir = tempfile::tempdir().unwrap();
    for bytes in [b"first".as_slice(), b"retry"] {
        create_log(dir.path(), "same")
            .unwrap()
            .write_all(bytes)
            .unwrap();
    }
    assert_eq!(fs::read(dir.path().join("same.txt")).unwrap(), b"first");
    assert_eq!(fs::read(dir.path().join("same_1.txt")).unwrap(), b"retry");
}
