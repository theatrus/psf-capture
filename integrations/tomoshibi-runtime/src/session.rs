// Ported in part from PHD2 (https://github.com/OpenPHDGuiding/phd2),
// src/myframe.cpp (DoTryReconnect, the camera reconnect limits),
// src/myframe_events.cpp (OnExposeComplete on a capture error,
// OnMoveComplete on a failed move), src/camera.cpp
// (DisconnectWithAlert on a capture timeout, the default timeout) and
// src/guider.cpp (GetExposedState), at commit 9174a18.
//
// myframe.cpp:
// Created by Craig Stark.
// Copyright (c) 2006-2010 Craig Stark.
// Refactored by Bret McKee
// Copyright (c) 2012 Bret McKee
// All rights reserved.
//
// myframe_events.cpp, camera.cpp:
// Created by Craig Stark.
// Copyright (c) 2006-2010 Craig Stark.
// All rights reserved.
//
// guider.cpp:
// Created by Bret McKee
// Copyright (c) 2012 Bret McKee
// All rights reserved.
//
// Distributed under the BSD 3-Clause licence. The conditions and the
// disclaimer are in LICENSES/PHD2.txt.
//
// Rust port copyright (c) 2026 the tomoshibi contributors. The frame loop
// around the ported parts is original work.

//! A guiding session: a camera, a guide output, the guider, the
//! controller and the frame pipeline, run one frame at a time.
//!
//! [`Session::step`] takes a frame and does everything that follows from
//! it: the pipeline, the guider, the pulses, the controller, the guide log
//! and the events. It returns how long to wait before the next frame, or
//! `None` when there is nothing to do until a command comes.
//! [`Session::command`] applies a command between frames. The
//! [`crate::runner`] runs both on a thread of their own.
//!
//! Faults are handled as PHD2 handles them:
//!
//! - A camera that does not deliver a frame within the timeout past the
//!   exposure (15 seconds by default) is disconnected and reconnected, at
//!   most three times a minute. If it reconnects, exposures go on and so
//!   does guiding. If not, capture stops, and with it guiding.
//! - Any other capture error stops capture and guiding.
//! - A pulse refused because the mount is slewing stops guiding, and the
//!   Dec pulse is not sent after a refused RA pulse.
//! - Other failed pulses are reported and guiding goes on, as in PHD2,
//!   unless [`SessionConfig::stop_after_pulse_failures`] is set: then that
//!   many failures in a row stop guiding. A hung guide output fails each
//!   pulse after its length and two seconds, as PHD2's ASCOM driver does.
//!
//! Differences from PHD2:
//!
//! - After a capture error PHD2 resets the guider, dropping the star; the
//!   session keeps it, so looping can start again on the same star.
//! - Darks are taken by the session between frames, as a run that a
//!   command starts and another can abandon; PHD2 takes them in a dialog.
//! - A single frame is not shown to the guider.

use std::collections::VecDeque;
use std::io::Write;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender};

use tomoshibi::calibration::{CalibrationFailure, CalibrationSettings, sanity_check};
use tomoshibi::control::{ControlReport, Controller, GuideOptions};
use tomoshibi::darks::{DarkFrame, DarkLibrary, DefectMapBuilder};
use tomoshibi::dither::{DitherSettings, Ditherer};
use tomoshibi::exposure::{AutoExposure, DelayState};
use tomoshibi::guider::{FrameContext, FrameReport, Guider, GuiderEvent, GuiderState, Pause};
use tomoshibi::log_writer::GuideLogWriter;
use tomoshibi::mount::GuideMount;
use tomoshibi::pipeline::FramePipeline;
use tomoshibi::profile::RigProfile;
use tomoshibi::saved_calibration::{RestoreContext, SavedCalibration, default_auto_restore};
use tomoshibi::transform::{GuidePulse, PierSide, Point, Pointing};
use tomoshibi::{GuideFrame, calibration::CalibrationIssue};

use crate::clock::Clock;
use crate::command::{Command, CommandError, ExposureSetting, FrameSnapshot, Reply, Status};
use crate::device::{DeviceError, GuideCamera, GuideOutput, MountReport, PULSE_TIMEOUT_GRACE_MS};
use crate::event::{AlertKind, AppState, Event, EventRecord, GuideStepEvent};

/// PHD2's `DefaultGuideCameraTimeoutMs`.
pub const DEFAULT_CAMERA_TIMEOUT_MS: u32 = 15_000;
/// PHD2's `MIN_TIMEOUT_MS`.
pub const MIN_CAMERA_TIMEOUT_MS: u32 = 5_000;
/// PHD2 tries to reconnect a camera at most this many times...
pub const MAX_RECONNECT_ATTEMPTS: usize = 3;
/// ...in this many milliseconds.
pub const RECONNECT_WINDOW_MS: u64 = 60_000;

/// How a session runs.
#[derive(Clone, Debug)]
pub struct SessionConfig {
    pub profile: RigProfile,
    /// How long past the exposure to wait for a frame. PHD2 allows no
    /// less than five seconds.
    pub camera_timeout_ms: u32,
    pub dither: DitherSettings,
    pub dither_seed: u64,
    /// Stop guiding after this many failed pulses in a row. PHD2 never
    /// does.
    pub stop_after_pulse_failures: Option<u32>,
}

impl SessionConfig {
    pub fn new(profile: RigProfile) -> Self {
        Self {
            profile,
            camera_timeout_ms: DEFAULT_CAMERA_TIMEOUT_MS,
            dither: DitherSettings::default(),
            dither_seed: 1,
            stop_after_pulse_failures: None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum JobKind {
    Darks,
    DefectMap { cold: u8, hot: u8 },
}

/// A dark or defect map run.
struct Job {
    kind: JobKind,
    exposures_ms: Vec<u32>,
    frames_per_exposure: u32,
    index: usize,
    frames: Vec<GuideFrame>,
    darks: Vec<DarkFrame>,
    done: u32,
}

impl Job {
    fn total(&self) -> u32 {
        self.frames_per_exposure * self.exposures_ms.len() as u32
    }
}

pub struct Session {
    config: SessionConfig,
    camera: Box<dyn GuideCamera>,
    output: Box<dyn GuideOutput>,
    clock: Arc<dyn Clock>,

    guider: Guider,
    mount: GuideMount,
    controller: Controller,
    ditherer: Ditherer,
    pipeline: FramePipeline,
    auto_exposure: Option<AutoExposure>,
    exposure_ms: u32,

    capturing: bool,
    single_frame: Option<u32>,
    job: Option<Job>,
    reconnect_attempts: VecDeque<u64>,
    pulse_failures: u32,

    frames: u32,
    guiding_started_ms: u64,
    last_frame: Option<FrameSnapshot>,
    saved: Option<SavedCalibration>,
    log: Option<GuideLogWriter<Box<dyn Write + Send>>>,

    subscribers: Vec<Sender<EventRecord>>,
    events_sent: u64,
    last_app_state: AppState,
    last_guider_state: GuiderState,
    calibration_steps_sent: usize,
}

impl Session {
    pub fn new(
        config: SessionConfig,
        camera: Box<dyn GuideCamera>,
        output: Box<dyn GuideOutput>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        let profile = &config.profile;
        let guider = Guider::new(profile.guider_settings());
        let mount = profile.build_mount();
        let pipeline = FramePipeline::new(profile.pipeline_settings());
        let auto_exposure = profile.auto_exposure;
        let exposure_ms = profile.starting_exposure_ms();
        let ditherer = Ditherer::new(config.dither, config.dither_seed);
        let last_guider_state = guider.state();
        Self {
            camera,
            output,
            clock,
            guider,
            mount,
            controller: Controller::new(),
            ditherer,
            pipeline,
            auto_exposure,
            exposure_ms,
            capturing: false,
            single_frame: None,
            job: None,
            reconnect_attempts: VecDeque::new(),
            pulse_failures: 0,
            frames: 0,
            guiding_started_ms: 0,
            last_frame: None,
            saved: None,
            log: None,
            subscribers: Vec::new(),
            events_sent: 0,
            last_app_state: AppState::Stopped,
            last_guider_state,
            calibration_steps_sent: 0,
            config: SessionConfig {
                camera_timeout_ms: config.camera_timeout_ms.max(MIN_CAMERA_TIMEOUT_MS),
                ..config
            },
        }
    }

    /// Events from now on.
    pub fn subscribe(&mut self) -> Receiver<EventRecord> {
        let (tx, rx) = mpsc::channel();
        self.subscribers.push(tx);
        rx
    }

    pub fn add_subscriber(&mut self, tx: Sender<EventRecord>) {
        self.subscribers.push(tx);
    }

    /// Writes a guide log from now on.
    pub fn set_log(&mut self, log: Option<GuideLogWriter<Box<dyn Write + Send>>>) {
        self.log = log;
    }

    pub fn take_log(&mut self) -> Option<GuideLogWriter<Box<dyn Write + Send>>> {
        self.log.take()
    }

    /// The profile, with the saved calibration as it now stands.
    pub fn profile(&self) -> &RigProfile {
        &self.config.profile
    }

    pub fn guider(&self) -> &Guider {
        &self.guider
    }

    pub fn mount(&self) -> &GuideMount {
        &self.mount
    }

    pub fn pipeline(&self) -> &FramePipeline {
        &self.pipeline
    }

    /// Replaces the frame pipeline, as when darks are loaded.
    pub fn set_pipeline(&mut self, pipeline: FramePipeline) {
        self.pipeline = pipeline;
    }

    /// Whether [`step`](Self::step) has work to do.
    pub fn is_active(&self) -> bool {
        self.job.is_some()
            || self.single_frame.is_some()
            || (self.capturing && self.guider.pause() != Pause::Full)
    }

    /// The state a client sees, as PHD2's `Guider::GetExposedState`.
    pub fn app_state(&self) -> AppState {
        if self.guider.pause() != Pause::None {
            return AppState::Paused;
        }
        if !self.capturing {
            return AppState::Stopped;
        }
        match self.guider.state() {
            GuiderState::Selecting => {
                if self.guider.current_position().is_some() {
                    AppState::Selected
                } else {
                    AppState::Looping
                }
            }
            GuiderState::Selected | GuiderState::Calibrated => AppState::Selected,
            GuiderState::Calibrating => AppState::Calibrating,
            GuiderState::Guiding => {
                if self.guider.is_locked() {
                    AppState::Guiding
                } else {
                    AppState::LostLock
                }
            }
        }
    }

    /// How many events the session has sent.
    pub fn events_sent(&self) -> u64 {
        self.events_sent
    }

    fn emit(&mut self, event: Event) {
        self.events_sent += 1;
        let record = EventRecord {
            seq: self.events_sent,
            unix_time: self.clock.unix_time(),
            event,
        };
        self.subscribers
            .retain(|tx| tx.send(record.clone()).is_ok());
    }

    fn alert(&mut self, message: impl Into<String>, kind: AlertKind) {
        self.emit(Event::Alert {
            message: message.into(),
            kind,
        });
    }

    fn calibrating_or_guiding(&self) -> bool {
        matches!(
            self.guider.state(),
            GuiderState::Calibrating | GuiderState::Calibrated | GuiderState::Guiding
        )
    }

    fn mount_report(&mut self) -> Option<MountReport> {
        if self.output.is_connected() {
            self.output.report()
        } else {
            None
        }
    }

    fn calibration_settings(&mut self) -> CalibrationSettings {
        let mut settings = self.config.profile.calibration_settings();
        if let Some(speeds) = self.mount_report().and_then(|r| r.guide_speeds) {
            settings.guide_speeds = Some(speeds);
        }
        settings
    }

    fn now_ms(&self) -> u64 {
        self.clock.now_ms()
    }

    /// Emits what changed in the guider's state and the app state since
    /// they were last looked at.
    fn track_state(&mut self) {
        let state = self.guider.state();
        let was = self.last_guider_state;
        if state != was {
            if state == GuiderState::Calibrating {
                self.calibration_steps_sent = 0;
                self.emit(Event::StartCalibration);
            }
            let active = |s| {
                matches!(
                    s,
                    GuiderState::Calibrating | GuiderState::Calibrated | GuiderState::Guiding
                )
            };
            if active(was) && !active(state) {
                self.emit(Event::GuidingStopped);
            }
            self.last_guider_state = state;
        }
        let app = self.app_state();
        if app != self.last_app_state {
            self.last_app_state = app;
            self.emit(Event::AppState(app));
        }
    }

    fn control_events(&mut self, report: ControlReport) {
        if report.settle_begin {
            self.emit(Event::SettleBegin);
        }
        if let Some(p) = report.settling {
            self.emit(Event::Settling(p));
        }
        if let Some(done) = report.done {
            if let Some(log) = self.log.as_mut() {
                let msg = if done.succeeded() {
                    "SettleDone".to_owned()
                } else {
                    format!("SettleDone, error {:?}", done.error)
                };
                let _ = log.settling_state_change(&msg);
            }
            self.emit(Event::SettleDone(done));
        }
    }

    fn stop_guiding_now(&mut self) {
        if self.calibrating_or_guiding() {
            self.guider.stop_guiding(&mut self.mount);
        }
        let now = self.now_ms();
        let report = self
            .controller
            .abort(&mut self.guider, &mut self.mount, now);
        self.control_events(report);
        if let Some(log) = self.log.as_mut() {
            let ts = self.clock.timestamp();
            let _ = log.guiding_stopped(now, &ts);
        }
    }

    // ---- commands ----

    /// Applies a command.
    pub fn command(&mut self, command: Command) -> Result<Reply, CommandError> {
        let result = self.apply(command);
        self.track_state();
        result
    }

    fn apply(&mut self, command: Command) -> Result<Reply, CommandError> {
        match command {
            Command::Connect => self.connect(),
            Command::Disconnect => {
                self.stop_capture();
                self.job = None;
                self.camera.disconnect();
                self.output.disconnect();
                self.emit_equipment();
                Ok(Reply::Ok)
            }
            Command::Loop => {
                self.need_camera()?;
                if self.job.is_some() || self.single_frame.is_some() {
                    return Err(CommandError::Busy);
                }
                if !self.capturing {
                    self.capturing = true;
                    if let Some(auto) = self.auto_exposure {
                        self.exposure_ms = auto.reset();
                    }
                }
                Ok(Reply::Ok)
            }
            Command::StopCapture => {
                self.stop_capture();
                if self.job.is_some() {
                    self.end_job(Some("stopped".to_owned()));
                }
                Ok(Reply::Ok)
            }
            Command::FindStar { roi } => {
                let frame = self.frame()?;
                match self.guider.auto_select(&frame, roi, &self.mount) {
                    Ok(p) => {
                        self.emit(Event::StarSelected(p));
                        self.emit(Event::LockPositionSet(p));
                        Ok(Reply::Point(p))
                    }
                    Err(_) => Err(CommandError::NoStar),
                }
            }
            Command::DeselectStar => {
                self.stop_guiding_now();
                self.guider.reset(&mut self.mount);
                self.emit(Event::LockPositionLost);
                Ok(Reply::Ok)
            }
            Command::SetLockPosition { x, y, exact } => {
                let frame = self.frame()?;
                let p = if exact {
                    let p = Point::new(x, y);
                    if !self.guider.move_lock_to(p, &frame, &mut self.mount) {
                        return Err(CommandError::InvalidLockPosition);
                    }
                    p
                } else {
                    self.guider
                        .select_star(&frame, x, y)
                        .map_err(|_| CommandError::InvalidLockPosition)?
                };
                if let Some(log) = self.log.as_mut() {
                    let _ = log.lock_position_set(&self.guider);
                }
                self.emit(Event::LockPositionSet(p));
                Ok(Reply::Point(p))
            }
            Command::Guide {
                settle,
                recalibrate,
                roi,
            } => {
                self.need_camera()?;
                self.need_output()?;
                if self.job.is_some() || self.single_frame.is_some() {
                    return Err(CommandError::Busy);
                }
                self.capturing = true;
                let calibration = self.calibration_settings();
                let now = self.now_ms();
                let report = self
                    .controller
                    .guide(
                        GuideOptions {
                            force_recalibration: recalibrate,
                            roi,
                        },
                        calibration,
                        settle,
                        &mut self.guider,
                        &mut self.mount,
                        now,
                    )
                    .map_err(CommandError::Control)?;
                self.control_events(report);
                Ok(Reply::Ok)
            }
            Command::Dither {
                pixels,
                ra_only,
                settle,
            } => {
                let now = self.now_ms();
                let (delta, report) = self
                    .controller
                    .dither(
                        pixels,
                        ra_only,
                        settle,
                        &mut self.ditherer,
                        &mut self.guider,
                        &mut self.mount,
                        now,
                    )
                    .map_err(CommandError::Control)?;
                if let Some(log) = self.log.as_mut() {
                    let _ = log.dithered(delta.x, delta.y, &self.guider);
                }
                self.emit(Event::GuidingDithered {
                    dx: delta.x,
                    dy: delta.y,
                });
                self.control_events(report);
                Ok(Reply::Point(delta))
            }
            Command::SetPaused { paused, full } => {
                let pause = match (paused, full) {
                    (false, _) => Pause::None,
                    (true, false) => Pause::Looping,
                    (true, true) => Pause::Full,
                };
                let was = self.guider.pause();
                if pause != was {
                    self.guider.set_paused(pause, &mut self.mount);
                    if pause == Pause::None {
                        self.emit(Event::Resumed);
                    } else if was == Pause::None {
                        self.emit(Event::Paused);
                    }
                }
                Ok(Reply::Ok)
            }
            Command::StopGuiding => {
                self.stop_guiding_now();
                Ok(Reply::Ok)
            }
            Command::SetExposure(setting) => {
                match setting {
                    ExposureSetting::Fixed(ms) => {
                        if ms == 0 {
                            return Err(CommandError::Invalid("exposure must be positive".into()));
                        }
                        self.auto_exposure = None;
                        self.exposure_ms = ms;
                    }
                    ExposureSetting::Auto => {
                        let auto = self.config.profile.auto_exposure.unwrap_or_default();
                        self.auto_exposure = Some(auto);
                        self.exposure_ms = auto.reset();
                    }
                }
                Ok(Reply::Ok)
            }
            Command::ClearCalibration => {
                if self.calibrating_or_guiding() {
                    return Err(CommandError::Busy);
                }
                self.mount.clear_calibration();
                Ok(Reply::Ok)
            }
            Command::FlipCalibration => {
                if !self.mount.flip_calibration() {
                    return Err(CommandError::NotCalibrated);
                }
                self.emit(Event::CalibrationDataFlipped);
                self.refresh_saved();
                Ok(Reply::Ok)
            }
            Command::GuidePulse(pulse) => {
                self.need_output()?;
                if self.calibrating_or_guiding() {
                    return Err(CommandError::Busy);
                }
                if pulse.duration_ms <= 0 {
                    return Err(CommandError::Invalid(
                        "pulse length must be positive".into(),
                    ));
                }
                let timeout = pulse.duration_ms as u32 + PULSE_TIMEOUT_GRACE_MS;
                self.output
                    .pulse(pulse, timeout)
                    .map_err(CommandError::Device)?;
                if let Some(log) = self.log.as_mut() {
                    let _ = log.manual_guide(pulse.direction, pulse.duration_ms);
                }
                Ok(Reply::Ok)
            }
            Command::SetGuideOutputEnabled(enabled) => {
                self.mount.set_guiding_enabled(enabled);
                Ok(Reply::Ok)
            }
            Command::SetDecGuideMode(mode) => {
                self.mount.settings.dec_guide_mode = mode;
                Ok(Reply::Ok)
            }
            Command::SetLockShift(shift) => {
                self.guider.set_lock_shift(Some(shift), &self.mount);
                Ok(Reply::Ok)
            }
            Command::EnableLockShift(enable) => {
                self.guider.enable_lock_shift(enable);
                Ok(Reply::Ok)
            }
            Command::SetExposureDelay(delay) => {
                self.config.profile.exposure_delay = delay;
                Ok(Reply::Ok)
            }
            Command::CaptureSingleFrame { exposure_ms } => {
                self.need_camera()?;
                if self.capturing || self.job.is_some() || self.single_frame.is_some() {
                    return Err(CommandError::Busy);
                }
                let ms = exposure_ms.unwrap_or(self.exposure_ms);
                if ms == 0 {
                    return Err(CommandError::Invalid("exposure must be positive".into()));
                }
                self.single_frame = Some(ms);
                Ok(Reply::Ok)
            }
            Command::TakeDarks {
                exposures_ms,
                frames,
            } => self.start_job(JobKind::Darks, exposures_ms, frames),
            Command::BuildDefectMap {
                exposure_ms,
                frames,
                cold_aggressiveness,
                hot_aggressiveness,
            } => self.start_job(
                JobKind::DefectMap {
                    cold: cold_aggressiveness,
                    hot: hot_aggressiveness,
                },
                vec![exposure_ms],
                frames,
            ),
            Command::AbortJob => {
                if self.job.is_none() {
                    return Err(CommandError::Invalid("no run under way".into()));
                }
                self.end_job(Some("aborted".to_owned()));
                Ok(Reply::Ok)
            }
            Command::RestoreCalibration => {
                if self.calibrating_or_guiding() {
                    return Err(CommandError::Busy);
                }
                if !self.restore_calibration() {
                    return Err(CommandError::NotCalibrated);
                }
                Ok(Reply::Ok)
            }
            Command::Status => Ok(Reply::Status(Box::new(self.status()))),
            Command::StarImage => Ok(Reply::Frame(self.last_frame.clone())),
            Command::Calibration => {
                Ok(Reply::Calibration(self.current_calibration().map(Box::new)))
            }
            Command::Profile => Ok(Reply::Profile(Box::new(self.config.profile.clone()))),
            Command::Shutdown => {
                self.stop_capture();
                if self.job.is_some() {
                    self.end_job(Some("shutting down".to_owned()));
                }
                Ok(Reply::Ok)
            }
        }
    }

    fn need_camera(&self) -> Result<(), CommandError> {
        if self.camera.is_connected() {
            Ok(())
        } else {
            Err(CommandError::CameraNotConnected)
        }
    }

    fn need_output(&self) -> Result<(), CommandError> {
        if self.output.is_connected() {
            Ok(())
        } else {
            Err(CommandError::OutputNotConnected)
        }
    }

    fn frame(&self) -> Result<Arc<GuideFrame>, CommandError> {
        self.last_frame
            .as_ref()
            .map(|f| Arc::clone(&f.frame))
            .ok_or(CommandError::NoFrame)
    }

    fn emit_equipment(&mut self) {
        let camera = self.camera.is_connected();
        let output = self.output.is_connected();
        self.emit(Event::EquipmentChanged { camera, output });
    }

    fn connect(&mut self) -> Result<Reply, CommandError> {
        let mut result = Ok(Reply::Ok);
        if !self.camera.is_connected()
            && let Err(e) = self.camera.connect()
        {
            result = Err(CommandError::Device(e));
        }
        // a profile that gives no pixel size takes the camera's
        if self.camera.is_connected()
            && self.config.profile.pixel_size_um <= 0.0
            && let Some(px) = self.camera.properties().pixel_size_um
        {
            self.config.profile.pixel_size_um = px;
        }
        if !self.output.is_connected()
            && let Err(e) = self.output.connect()
            && result.is_ok()
        {
            result = Err(CommandError::Device(e));
        }
        self.emit_equipment();
        if self.output.is_connected()
            && self.camera.is_connected()
            && !self.mount.is_calibrated()
            && self.config.profile.auto_restore_calibration == Some(true)
        {
            self.restore_calibration();
        }
        result
    }

    /// Puts the profile's calibration back on the mount. Whether there
    /// was one to put back.
    fn restore_calibration(&mut self) -> bool {
        let Some(saved) = self.config.profile.calibration.clone() else {
            return false;
        };
        let report = self.mount_report();
        let profile_px = self.config.profile.pixel_size_um;
        let ctx = RestoreContext {
            guide_speeds: report.and_then(|r| r.guide_speeds),
            profile_pixel_size_um: (profile_px > 0.0).then_some(profile_px),
            camera_pixel_size_um: if self.camera.is_connected() {
                self.camera.properties().pixel_size_um
            } else {
                None
            },
            pier_side_known: report.is_some_and(|r| r.pointing.pier_side != PierSide::Unknown),
        };
        let advisories = saved.restore(&mut self.mount, &ctx);
        if self.mount.is_calibrated() {
            self.saved = Some(saved);
        }
        self.emit(Event::CalibrationRestored(advisories));
        true
    }

    /// The calibration in use, as it would be saved.
    fn current_calibration(&self) -> Option<SavedCalibration> {
        let t = self.mount.transform()?;
        let mut saved = self.saved.clone()?;
        saved.calibration = *t.calibration();
        Some(saved)
    }

    /// Stores the mount's calibration if a flip or an adjustment changed
    /// it.
    fn refresh_saved(&mut self) {
        let ts = self.clock.timestamp();
        let changed = match self.saved.as_mut() {
            Some(saved) => saved.refresh(&self.mount, &ts),
            None => false,
        };
        if changed {
            let saved = self.saved.clone().expect("saved");
            self.config.profile.calibration = Some(saved.clone());
            self.emit(Event::CalibrationSaved(Box::new(saved)));
        }
    }

    fn stop_capture(&mut self) {
        let was = self.capturing || self.single_frame.is_some();
        self.capturing = false;
        self.single_frame = None;
        if self.calibrating_or_guiding() || !self.controller.is_idle() {
            self.stop_guiding_now();
        }
        // PHD2 reports guiding stopped before capture
        self.track_state();
        if was {
            self.emit(Event::LoopingExposuresStopped);
        }
    }

    fn start_job(
        &mut self,
        kind: JobKind,
        exposures_ms: Vec<u32>,
        frames: u32,
    ) -> Result<Reply, CommandError> {
        self.need_camera()?;
        if self.calibrating_or_guiding() || self.job.is_some() || self.single_frame.is_some() {
            return Err(CommandError::Busy);
        }
        if frames == 0 || exposures_ms.is_empty() || exposures_ms.contains(&0) {
            return Err(CommandError::Invalid(
                "a run needs frames and positive exposures".into(),
            ));
        }
        if self.capturing {
            self.stop_capture();
        }
        self.camera.set_shutter_closed(true);
        if !self.camera.properties().has_shutter {
            self.alert(
                "Cover the guide scope: the camera has no shutter.",
                AlertKind::Info,
            );
        }
        self.job = Some(Job {
            kind,
            exposures_ms,
            frames_per_exposure: frames,
            index: 0,
            frames: Vec::new(),
            darks: Vec::new(),
            done: 0,
        });
        Ok(Reply::Ok)
    }

    fn end_job(&mut self, failure: Option<String>) {
        self.camera.set_shutter_closed(false);
        let Some(job) = self.job.take() else {
            return;
        };
        if let Some(why) = failure {
            self.emit(Event::JobFailed(why));
            return;
        }
        match job.kind {
            JobKind::Darks => {
                let mut library = DarkLibrary::new();
                for d in job.darks {
                    library.add(d);
                }
                self.pipeline.darks = library;
                self.emit(Event::DarksComplete {
                    exposures_ms: job.exposures_ms,
                });
            }
            JobKind::DefectMap { cold, hot } => {
                let dark = &job.darks[0];
                let mut builder = DefectMapBuilder::new(dark);
                builder.set_aggressiveness(cold, hot);
                let map = builder.build();
                let defects = map.len();
                self.pipeline.defect_map = Some(map);
                self.emit(Event::DefectMapComplete { defects });
            }
        }
    }

    // ---- frames ----

    /// Takes a frame and does what follows from it. Returns how long to
    /// wait before the next, or `None` when there is nothing to do until
    /// a command comes.
    pub fn step(&mut self) -> Option<u64> {
        let next = if self.job.is_some() {
            self.step_job()
        } else if let Some(ms) = self.single_frame {
            self.step_single(ms);
            None
        } else if self.is_active() {
            self.step_frame()
        } else {
            None
        };
        self.track_state();
        next
    }

    fn step_job(&mut self) -> Option<u64> {
        let timeout = self.config.camera_timeout_ms;
        let exposure = {
            let job = self.job.as_ref().expect("job");
            job.exposures_ms[job.index]
        };
        let frame = match self.camera.capture(exposure, timeout) {
            Ok(f) => f,
            Err(e) => {
                self.end_job(Some(format!("capture failed: {e}")));
                return None;
            }
        };
        let job = self.job.as_mut().expect("job");
        job.frames.push(frame);
        job.done += 1;
        let (done, total) = (job.done, job.total());
        let mut failure = None;
        if job.frames.len() as u32 == job.frames_per_exposure {
            match DarkFrame::average(&job.frames, exposure) {
                Ok(d) => job.darks.push(d),
                Err(e) => failure = Some(format!("could not average the darks: {e:?}")),
            }
            job.frames.clear();
            job.index += 1;
        }
        let finished = job.index == job.exposures_ms.len();
        self.emit(Event::JobProgress { done, total });
        if failure.is_some() || finished {
            self.end_job(failure);
            None
        } else {
            Some(0)
        }
    }

    fn step_single(&mut self, exposure: u32) {
        self.single_frame = None;
        let error = match self.camera.capture(exposure, self.config.camera_timeout_ms) {
            Ok(raw) => {
                self.frames += 1;
                let processed = self.pipeline.process(raw, exposure, None);
                self.last_frame = Some(FrameSnapshot {
                    frame: Arc::new(processed.frame),
                    number: self.frames,
                    star: None,
                });
                None
            }
            Err(e) => Some(e.to_string()),
        };
        self.emit(Event::SingleFrameComplete { error });
    }

    fn step_frame(&mut self) -> Option<u64> {
        if !self.camera.is_connected() {
            self.capture_failed("The camera is not connected.");
            return None;
        }
        let exposure = self.exposure_ms;
        let raw = match self.camera.capture(exposure, self.config.camera_timeout_ms) {
            Ok(f) => f,
            Err(DeviceError::Timeout) => return self.camera_timed_out(exposure),
            Err(e) => {
                self.capture_failed(&format!("Error reported capturing image: {e}"));
                return None;
            }
        };
        self.frames += 1;
        let frame = self.pipeline.process(raw, exposure, None).frame;

        let report = self.mount_report();
        let pointing = report.map(|r| r.pointing).unwrap_or(Pointing {
            binning: self.config.profile.binning.max(1) as u16,
            ..Pointing::default()
        });
        let ctx = FrameContext {
            time_ms: self.now_ms(),
            exposure_ms: exposure,
            auto_exposure: self.auto_exposure.is_some(),
            coordinates: report.and_then(|r| r.coordinates),
            pointing,
        };
        let report = self.guider.update(&frame, &ctx, &mut self.mount);
        self.send_pulses(&report.pulses);
        let now = self.now_ms();
        let control = self
            .controller
            .update(&frame, &mut self.guider, &mut self.mount, now);

        if let Some(log) = self.log.as_mut() {
            let ts = self.clock.timestamp();
            if log
                .frame(&report, &self.guider, &mut self.mount, now, &ts)
                .is_err()
            {
                self.log = None;
                self.alert("The guide log could not be written.", AlertKind::Warning);
            }
        }
        self.frame_events(&report, now);
        self.control_events(control);

        if let Some(auto) = self.auto_exposure {
            self.exposure_ms = auto.next(exposure, &report);
        }
        self.last_frame = Some(FrameSnapshot {
            frame: Arc::new(frame),
            number: self.frames,
            star: report.star,
        });
        if !self.is_active() {
            return None;
        }
        let state = DelayState::of(&self.guider, &self.mount, self.controller.is_idle());
        Some(u64::from(
            self.config.profile.exposure_delay.delay_ms(state),
        ))
    }

    fn frame_events(&mut self, report: &FrameReport, now: u64) {
        // calibration steps, before the calibrator goes away
        if let Some(cal) = self.guider.calibrator() {
            let steps: Vec<_> =
                cal.log()[self.calibration_steps_sent.min(cal.log().len())..].to_vec();
            self.calibration_steps_sent += steps.len();
            for s in steps {
                self.emit(Event::Calibrating(s));
            }
        }
        if self.last_guider_state != GuiderState::Calibrating
            && report.state == GuiderState::Calibrating
        {
            // track_state sends StartCalibration; let it run first
            self.track_state();
        }
        let guiding = self.guider.is_guiding();
        let time_s = if guiding {
            now.saturating_sub(self.guiding_started_ms) as f64 / 1000.0
        } else {
            0.0
        };
        let avg_dist = self.guider.current_error_smoothed(now, false);
        for e in &report.events {
            match e {
                GuiderEvent::StarSelected(p) => {
                    self.emit(Event::StarSelected(*p));
                    self.emit(Event::LockPositionSet(*p));
                }
                GuiderEvent::StarLost(result) => {
                    let (mass, snr, hfd) = report
                        .star
                        .map_or((0.0, 0.0, 0.0), |s| (s.mass, s.snr, s.hfd));
                    self.emit(Event::StarLost {
                        frame: self.frames,
                        time_s,
                        star_mass: mass,
                        snr,
                        hfd,
                        avg_dist,
                        result: *result,
                    });
                }
                GuiderEvent::CalibrationComplete(result) => {
                    let previous = self.saved.as_ref().map(|s| (&s.calibration, &s.details));
                    let issue = sanity_check(
                        &result.calibration,
                        &result.details,
                        previous,
                        self.config.profile.dec_compensation,
                    );
                    let ts = self.clock.timestamp();
                    let saved = SavedCalibration::new(
                        result,
                        issue,
                        &ts,
                        self.config.profile.focal_length_mm,
                    );
                    if self.config.profile.auto_restore_calibration.is_none() {
                        let reports = self.mount_report().is_some();
                        self.config.profile.auto_restore_calibration =
                            Some(default_auto_restore(reports));
                    }
                    self.config.profile.calibration = Some(saved.clone());
                    self.saved = Some(saved.clone());
                    self.emit(Event::CalibrationComplete);
                    self.emit(Event::CalibrationSaved(Box::new(saved)));
                    if issue != CalibrationIssue::None {
                        self.alert(
                            format!("The calibration may be poor: {issue:?}."),
                            AlertKind::Warning,
                        );
                    }
                }
                GuiderEvent::CalibrationFailed(f) => {
                    let why = match f {
                        CalibrationFailure::RaDidNotMove => {
                            "RA Calibration Failed: star did not move enough"
                        }
                        CalibrationFailure::BacklashNotCleared => {
                            "Backlash Clearing Failed: star did not move enough"
                        }
                        CalibrationFailure::DecDidNotMove => {
                            "DEC Calibration Failed: star did not move enough"
                        }
                        CalibrationFailure::NotRunning => "Calibration failed",
                    };
                    self.emit(Event::CalibrationFailed(why.to_owned()));
                }
                GuiderEvent::GuidingStarted(_) => {
                    self.guiding_started_ms = now;
                    self.refresh_saved();
                    self.emit(Event::StartGuiding);
                }
                GuiderEvent::CalibrationInvalid => {
                    self.alert(
                        "The image scale changed, so the calibration was dropped. Recalibrate.",
                        AlertKind::Warning,
                    );
                }
                GuiderEvent::LockShiftLimitReached => {
                    self.emit(Event::LockPositionShiftLimitReached);
                }
                GuiderEvent::BacklashMeasured(_) => {}
            }
        }
        match report.state {
            GuiderState::Guiding
                if report.step.is_some() && report.star.is_some_and(|s| s.result.was_found()) =>
            {
                self.emit(Event::GuideStep(Box::new(GuideStepEvent {
                    frame: self.frames,
                    time_s,
                    report: report.clone(),
                    avg_dist,
                })));
            }
            GuiderState::Selecting | GuiderState::Selected => {
                self.emit(Event::LoopingExposures {
                    frame: self.frames,
                    star: report.star,
                });
            }
            _ => {}
        }
    }

    fn send_pulses(&mut self, pulses: &[GuidePulse]) {
        for &pulse in pulses {
            let timeout = pulse.duration_ms.max(0) as u32 + PULSE_TIMEOUT_GRACE_MS;
            let result = if self.output.is_connected() {
                self.output.pulse(pulse, timeout)
            } else {
                Err(DeviceError::NotConnected)
            };
            match result {
                Ok(()) => self.pulse_failures = 0,
                Err(DeviceError::Slewing) => {
                    self.emit(Event::PulseFailed {
                        pulse,
                        error: DeviceError::Slewing,
                    });
                    if self.calibrating_or_guiding() {
                        self.alert(
                            "The mount is slewing, so guiding stopped.",
                            AlertKind::Warning,
                        );
                        self.stop_guiding_now();
                    }
                    break;
                }
                Err(error) => {
                    self.pulse_failures += 1;
                    self.emit(Event::PulseFailed { pulse, error });
                    if let Some(n) = self.config.stop_after_pulse_failures
                        && self.pulse_failures >= n
                        && self.calibrating_or_guiding()
                    {
                        self.alert(
                            format!("{n} guide pulses in a row failed, so guiding stopped."),
                            AlertKind::Error,
                        );
                        self.stop_guiding_now();
                        break;
                    }
                }
            }
        }
    }

    /// PHD2's `DisconnectWithAlert(CAPT_FAIL_TIMEOUT)` and
    /// `DoTryReconnect`.
    fn camera_timed_out(&mut self, exposure: u32) -> Option<u64> {
        self.camera.disconnect();
        let timeout = self.config.camera_timeout_ms;
        self.alert(
            format!(
                "After {:.1} sec the camera has not completed a {:.1} sec exposure, so it has \
                 been disconnected to prevent other problems.\nSeveral attempts will be made to \
                 reconnect the camera.",
                f64::from(exposure + timeout) / 1000.0,
                f64::from(exposure) / 1000.0
            ),
            AlertKind::Error,
        );
        self.emit_equipment();

        let now = self.now_ms();
        while self
            .reconnect_attempts
            .front()
            .is_some_and(|&t| now.saturating_sub(t) > RECONNECT_WINDOW_MS)
        {
            self.reconnect_attempts.pop_front();
        }
        if self.reconnect_attempts.len() + 1 > MAX_RECONNECT_ATTEMPTS {
            self.capture_failed(&format!(
                "More than {MAX_RECONNECT_ATTEMPTS} camera reconnect attempts in less than {} seconds.",
                RECONNECT_WINDOW_MS / 1000
            ));
            return None;
        }
        self.reconnect_attempts.push_back(now);
        match self.camera.connect() {
            Ok(()) => {
                self.emit_equipment();
                Some(0)
            }
            Err(e) => {
                self.capture_failed(&format!("Camera reconnect failed: {e}"));
                None
            }
        }
    }

    /// PHD2's `OnExposeComplete` with an error.
    fn capture_failed(&mut self, why: &str) {
        self.capturing = false;
        self.stop_guiding_now();
        self.track_state();
        self.emit(Event::LoopingExposuresStopped);
        self.alert(why.to_owned(), AlertKind::Error);
    }

    fn status(&self) -> Status {
        let profile = &self.config.profile;
        Status {
            app_state: self.app_state(),
            camera_connected: self.camera.is_connected(),
            output_connected: self.output.is_connected(),
            capturing: self.capturing,
            paused: self.guider.pause() != Pause::None,
            calibrated: self.mount.is_calibrated(),
            settling: self.controller.is_settling(),
            exposure_ms: self.exposure_ms,
            auto_exposure: self.auto_exposure.is_some(),
            lock_position: self.guider.lock_position(),
            star: self.guider.current_position(),
            guide_output_enabled: self.mount.guiding_enabled(),
            dec_guide_mode: self.mount.settings.dec_guide_mode,
            lock_shift: self.guider.lock_shift(),
            lock_shift_enabled: self.guider.lock_shift_enabled(),
            lock_shift_camera_rate: self.guider.lock_shift_camera_rate(),
            pixel_scale: profile.pixel_scale(),
            search_region: profile.search_region,
            frame_size: self
                .last_frame
                .as_ref()
                .map(|f| (f.frame.width(), f.frame.height())),
            camera_frame_size: self.camera.is_connected().then(|| {
                let p = self.camera.properties();
                (p.width, p.height)
            }),
            camera_name: self.camera.properties().name,
            output_name: self.output.name(),
            profile_name: profile.name.clone(),
            binning: profile.binning.max(1),
            exposure_delay: profile.exposure_delay,
            frames: self.frames,
            job: self.job.as_ref().map(|j| (j.done, j.total())),
        }
    }
}

// Capture extension. The rest of this file follows the pinned runtime.
impl Session {
    /// Install an RA algorithm before handing the session to the runner.
    pub fn with_ra_algorithm(
        mut self,
        algorithm: Box<dyn tomoshibi::algorithm::GuideAlgorithm + Send>,
    ) -> Self {
        self.mount.set_x_algorithm(algorithm);
        self
    }
}
