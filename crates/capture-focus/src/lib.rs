//! Autofocus: sweeps the focuser, fits the focus curve and moves to best
//! focus.
//!
//! A run holds its camera, focuser and filter wheel, so nothing else
//! commands them meanwhile. It measures the stars where the focuser is,
//! walks until both arms of the curve are there, fits it, moves to its
//! lowest point and looks whether the stars are as small there as they
//! should be. The rules of the walk and the fits are `focus-curve`'s.
//!
//! A run that fails or is cancelled puts the focuser back where it was. One
//! that is stopped, with Stop or an abort, leaves it: Stop means that
//! nothing moves.
//!
//! The next point is exposed while the last is measured, never further
//! ahead, so no frame waits in memory for long.
//!
//! Its frames are saved in a folder of the run's own, with a [`Report`], so
//! that the run can be gone through again without the telescope. Focus
//! matters more than the files: a run goes on when they cannot be written.
//!
//! A run can also start by itself, before a light that is to be saved, if
//! the camera's [`AutofocusTriggers`] say it is due. The light waits for it
//! in [`Autofocus::command`].

mod advice;
mod backlash;
mod files;
mod offsets;
mod quality;
pub mod replay;
mod report;
pub mod surface;
mod thermal;
mod triggers;

pub use report::{Measurement, Purpose, Receipt, Report, ReportFrame};

use capture_device::{
    Claim, DeviceError, DeviceHandle, EndClaim, Ending, Images, Rig, frame::now_ms,
};
use capture_store::StoreError;
use capture_types::{
    AutofocusReason, AutofocusRequest, AutofocusRun, AutofocusStage, AutofocusTriggers, Connection,
    DeviceClass, DeviceCommand, DeviceId, DeviceState, EventKind, FocusCurve, FocusDirection,
    FocusPoint, FocuserState, FrameAnalysis, FrameHfr, FrameSummary, ImageType, JournalEntry,
    JournalRecord, LeftOut,
};
use focus_curve::{Curve, GiveUp, Next, Point, Rules, Walk, WalkConfig, best_focus};
use quality::Quality;
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;
use tokio::sync::{broadcast, watch};
use tokio::task::JoinHandle;
use triggers::{Conditions, Watch};

/// What holds the devices, as others are told.
pub const NAME: &str = "Autofocus";

/// The fewest stars a point may come from.
const FEWEST_STARS: u32 = 2;
/// How many steps one way the walk goes without a smaller star.
const PATIENCE: usize = 8;
/// The most points a run measures. A step far too small for the telescope
/// would otherwise go on for hours.
const MOST_POINTS: usize = 60;
/// The least of the points' variation a curve must explain.
const LEAST_R_SQUARED: f64 = 0.7;
/// How much larger than at the start the stars may be at the end.
const WORSE: f64 = 1.15;
/// How long to wait for a frame's measurements. The analyst has a deadline
/// of its own; this one is there if that fails.
const MEASURED_WITHIN: Duration = Duration::from_secs(600);
/// How long the image folder may take over the run's folder or its report.
/// A network share that hangs must not keep the devices.
const FILED_WITHIN: Duration = Duration::from_secs(10);
/// The longest exposure, in seconds.
const LONGEST: f64 = 60.0;
/// How many points draw the curve.
const LINE: i32 = 60;
/// How many past runs are read back, to find each camera's last one.
const PAST_RUNS: usize = 32;

/// The rig's autofocus. One run goes at a time.
pub struct Autofocus {
    rig: Arc<Rig>,
    latest: Arc<Mutex<Latest>>,
    file_preview: Mutex<Option<files::Preview>>,
    /// Where the lights of each camera with a focuser wait for focus, one
    /// at a time, and hear how the ones before were measured.
    gates: HashMap<DeviceId, tokio::sync::Mutex<broadcast::Receiver<FrameAnalysis>>>,
    /// Turns true when the daemon stops.
    closing: watch::Sender<bool>,
}

#[derive(Default)]
struct Latest {
    run: Option<AutofocusRun>,
    /// Ends the run under way.
    end: Option<EndClaim>,
    guider: Option<std::sync::Weak<capture_guide::Guider>>,
    /// When runs start by themselves, for the cameras that anyone has set
    /// it for.
    triggers: Vec<AutofocusTriggers>,
    /// What changed since each camera's last run.
    watches: HashMap<DeviceId, Watch>,
    profiles: Vec<capture_types::FilterOffsets>,
    anchors: HashMap<DeviceId, offsets::Anchor>,
}

fn lock(latest: &Mutex<Latest>) -> MutexGuard<'_, Latest> {
    latest.lock().unwrap_or_else(|p| p.into_inner())
}

impl Autofocus {
    /// Bind scheduled, manually requested and standalone sweeps to the
    /// same live guider as this rig's capture runs.
    pub fn use_guider(&self, guider: &Arc<capture_guide::Guider>) {
        lock(&self.latest).guider = Some(Arc::downgrade(guider));
    }

    /// Reads the last runs and the triggers back from the journal.
    pub fn new(rig: Arc<Rig>) -> Self {
        let run = last_run(&rig).unwrap_or_else(|e| {
            tracing::warn!(error = %e, "the last autofocus run cannot be read");
            None
        });
        let watches = past_runs(&rig, run.as_ref()).unwrap_or_else(|e| {
            tracing::warn!(error = %e, "the past autofocus runs cannot be read");
            HashMap::new()
        });
        let mut triggers = last_triggers(&rig).unwrap_or_else(|e| {
            tracing::error!(error = %e, "autofocus will not start by itself: its settings cannot be read");
            Vec::new()
        });
        for t in &mut triggers {
            thermal::restore(&rig, t);
        }
        let cameras = rig.devices().iter().filter(|d| {
            d.info().class == DeviceClass::Camera
                && rig.behind(d.id(), DeviceClass::Focuser).is_some()
        });
        let profiles = offsets::saved(&rig);
        let gates = cameras.map(|c| (c.id().clone(), tokio::sync::Mutex::new(c.analyses())));
        Self {
            gates: gates.collect(),
            file_preview: Mutex::new(None),
            rig,
            latest: Arc::new(Mutex::new(Latest {
                run,
                end: None,
                guider: None,
                triggers,
                profiles,
                anchors: HashMap::new(),
                watches,
            })),
            closing: watch::Sender::new(false),
        }
    }

    /// Refuses the lights that wait for focus, as the daemon stops.
    pub fn close(&self) {
        self.closing.send_replace(true);
    }

    /// The run under way, or the last one.
    pub fn latest(&self) -> Option<AutofocusRun> {
        lock(&self.latest).run.clone()
    }

    /// Ends the run under way and has the focuser go back. Returns whether
    /// there was one.
    pub fn cancel(&self) -> bool {
        let latest = lock(&self.latest);
        if let Some(end) = &latest.end {
            end.cancel();
        }
        latest.end.is_some()
    }

    /// When runs start by themselves, for each camera that anyone has set
    /// it for.
    pub fn triggers(&self) -> Vec<AutofocusTriggers> {
        lock(&self.latest).triggers.clone()
    }

    /// Sets when runs start by themselves for one camera. Returns the
    /// settings of every camera that has any.
    pub fn set_triggers(
        &self,
        mut triggers: AutofocusTriggers,
    ) -> Result<Vec<AutofocusTriggers>, DeviceError> {
        let rejected = |why: &str| Err(DeviceError::Rejected(why.into()));
        let within = |value: Option<f64>, most: f64| value.is_none_or(|v| v > 0.0 && v <= most);
        self.check(&triggers.request)?;
        thermal::validate(&self.rig, &mut triggers)?;
        if !within(triggers.degrees, 100.0) {
            return rejected("The change in temperature must be more than 0 °C, and at most 100");
        }
        if !within(triggers.hfr_percent, 1000.0) {
            return rejected("The stars' growth must be more than 0%, and at most 1000");
        }
        if !within(triggers.hfr_limit_px, 1000.) {
            return rejected("Use an HFR limit above 0 and up to 1000 px");
        }
        if triggers.minutes == Some(0) {
            return rejected("The time between runs must be at least a minute");
        }
        // locked until it is sent, so two changes are recorded, kept and
        // sent in the same order
        let mut latest = lock(&self.latest);
        let mut all = latest.triggers.clone();
        all.retain(|t| t.request.camera != triggers.request.camera);
        all.push(triggers);
        self.rig
            .record(JournalRecord::AutofocusTriggersSet {
                triggers: all.clone(),
            })
            .map_err(|e| {
                DeviceError::Failed(format!(
                    "The journal could not record the settings, so they were not changed: {e}"
                ))
            })?;
        latest.triggers = all.clone();
        self.rig.bus().publish(EventKind::AutofocusTriggers {
            triggers: all.clone(),
        });
        Ok(all)
    }

    /// Runs a command for one device. A light that is to be saved gets its
    /// camera focused first, if that is due; everything else goes straight
    /// to the device.
    ///
    /// Optional triggers are best effort. An abort, loss of guiding, an
    /// unresolved filter offset or a failed absolute limit holds the light.
    pub async fn command(&self, id: &DeviceId, command: DeviceCommand) -> Result<(), DeviceError> {
        let stops = self.rig.get(&id.0).map_or(0, DeviceHandle::stops);
        self.command_unless_stopped(id, command, stops).await
    }

    /// Runs autofocus now if it is due before the camera's next light, so
    /// that the light itself does not have to wait for it. Fails if someone
    /// has aborted the camera since its [`DeviceHandle::stops`] was `stops`.
    pub async fn ready(&self, id: &DeviceId, stops: u64) -> Result<(), DeviceError> {
        self.ready_for_run(id, stops, &[]).await
    }

    pub async fn ready_for_run(
        &self,
        id: &DeviceId,
        stops: u64,
        holds: &[capture_types::PolicyHold],
    ) -> Result<(), DeviceError> {
        let (Some(device), Some(gate)) = (self.rig.get(&id.0), self.gates.get(id)) else {
            return Ok(());
        };
        if self.triggers_of(id).is_none() {
            return Ok(());
        }
        let mut measured = gate.lock().await;
        self.focus_first(device, &mut measured, stops, holds).await
    }

    /// As [`Autofocus::command`], unless someone has aborted the device
    /// since its [`DeviceHandle::stops`] was `stops`.
    pub async fn command_unless_stopped(
        &self,
        id: &DeviceId,
        command: DeviceCommand,
        stops: u64,
    ) -> Result<(), DeviceError> {
        self.command_with_frame(id, command, stops).await.map(drop)
    }

    /// The exact exposure receipt is needed when associating an
    /// asynchronous measurement with its run.
    pub async fn command_with_frame(
        &self,
        id: &DeviceId,
        command: DeviceCommand,
        stops: u64,
    ) -> Result<Option<FrameSummary>, DeviceError> {
        self.command_with_metadata(id, command, stops, None).await
    }

    /// Keep the receipt and target coordinates with the exact exposure
    /// through any required focus work.
    pub async fn command_with_metadata(
        &self,
        id: &DeviceId,
        command: DeviceCommand,
        stops: u64,
        metadata: Option<capture_device::Metadata>,
    ) -> Result<Option<FrameSummary>, DeviceError> {
        self.command_for_run(id, command, stops, metadata, &[])
            .await
    }

    /// Repeat the trigger check at dispatch with this run's active pauses.
    pub async fn command_for_run(
        &self,
        id: &DeviceId,
        command: DeviceCommand,
        stops: u64,
        metadata: Option<capture_device::Metadata>,
        holds: &[capture_types::PolicyHold],
    ) -> Result<Option<FrameSummary>, DeviceError> {
        let Some(device) = self.rig.get(&id.0) else {
            return Err(DeviceError::Rejected(format!("The rig has no device {id}")));
        };
        if matches!(command, DeviceCommand::Abort {}) {
            return device.command(command).await.map(|()| None);
        }
        let light = match command {
            DeviceCommand::Expose {
                seconds,
                image_type: ImageType::Light,
                save: true,
                ..
            } if seconds.is_finite() && seconds > 0.0 => Some(seconds),
            _ => None,
        };
        let (Some(seconds), Some(gate)) = (light, self.gates.get(id)) else {
            return device
                .command_with_metadata(command, Some(stops), metadata)
                .await;
        };
        if self.triggers_of(id).is_none() {
            return device
                .command_with_metadata(command, Some(stops), metadata)
                .await;
        }

        let ready = async {
            let mut measured = gate.lock().await;
            self.focus_first(device, &mut measured, stops, holds)
                .await?;
            Ok(measured)
        };
        let mut closing = self.closing.subscribe();
        // held until the light is taken, so that lights go one at a time
        let _gate = tokio::select! {
            biased;
            _ = closing.wait_for(|closing| *closing) => {
                return Err(DeviceError::Aborted("The daemon is stopping".into()));
            }
            ready = ready => ready?,
        };
        let _train = self.verified_train(id)?;
        let filter = filter_behind(&self.rig, id);
        let receipt = device
            .command_with_metadata(command, Some(stops), metadata)
            .await?;
        if let Some(frame) = &receipt {
            let mut latest = lock(&self.latest);
            let watch = latest.watches.entry(id.clone()).or_default();
            watch.took(frame.sequence, filter, seconds);
            watch.quality.took(frame);
            if let Some(anchor) = &mut watch.thermal {
                anchor.light(frame);
            }
        }
        Ok(receipt)
    }

    /// A camera's triggers, if any is on.
    fn triggers_of(&self, camera: &DeviceId) -> Option<AutofocusTriggers> {
        self.effective(camera)
    }

    /// Runs autofocus if it is due, and returns once it has ended. Fails if
    /// the camera was stopped meanwhile.
    async fn focus_first(
        &self,
        camera: &DeviceHandle,
        measured: &mut broadcast::Receiver<FrameAnalysis>,
        stops: u64,
        holds: &[capture_types::PolicyHold],
    ) -> Result<(), DeviceError> {
        let id = camera.id();
        let idle = thermal::idle(&self.rig, camera);
        // what is under way may change what is due, and a run needs all of
        // them
        camera.idle().await;
        for class in [DeviceClass::Focuser, DeviceClass::FilterWheel] {
            if let Some(device) = self.rig.behind(id, class) {
                device.idle().await;
            }
        }
        if self
            .triggers_of(id)
            .is_some_and(|t| t.hfr_limit_px.is_some())
        {
            self.await_quality(camera, measured, stops).await?;
        }
        // nothing can be exposed now, so the camera itself may say why
        let now = camera.snapshot();
        if now.held_by.is_some() || now.connection != Connection::Connected {
            return Ok(());
        }
        if camera.stops() != stops {
            return Err(stopped());
        }
        // it may have been changed during the wait
        let Some(mut triggers) = self.triggers_of(id) else {
            return Ok(());
        };
        // Apply only to this decision. Offset anchors and absolute filter
        // moves below are still required, even with all triggers paused.
        use capture_types::RunPolicy::*;
        let at = now_ms();
        let all = Autofocus.paused(holds, at);
        if all || Temperature.paused(holds, at) {
            triggers.degrees = None;
            triggers.thermal = None;
        }
        if all || Elapsed.paused(holds, at) {
            triggers.minutes = None;
        }
        if all || Hfr.paused(holds, at) {
            triggers.hfr_percent = None;
        }
        if all || Filter.paused(holds, at) {
            triggers.filter = false;
        }
        let focuser = self.rig.behind(id, DeviceClass::Focuser);
        let state = focuser.and_then(|f| focuser_state(&self.rig, f.id()).ok());
        if !idle || !thermal::enabled(&self.rig, id, triggers.thermal.as_ref()) {
            triggers.thermal = None;
        }
        let conditions = Conditions {
            at_ms: now_ms(),
            filter: filter_behind(&self.rig, id),
            temperature_c: state.and_then(|f| f.temperature_c),
        };
        let due = {
            let mut latest = lock(&self.latest);
            let watch = latest.watches.entry(id.clone()).or_default();
            loop {
                match measured.try_recv() {
                    Ok(analysis) => watch.measured(&analysis),
                    // too many to keep: the newest matter
                    Err(broadcast::error::TryRecvError::Lagged(_)) => {}
                    Err(_) => break,
                }
            }
            watch
                .quality
                .required(triggers.hfr_limit_px, all || Hfr.paused(holds, at))?
                .or_else(|| watch.due(&triggers, &conditions))
                .or_else(|| {
                    (triggers.thermal.is_some()
                        && watch.thermal.as_ref().is_some_and(thermal::Anchor::cold))
                    .then_some(AutofocusReason::NoRun {})
                })
        };
        let offsets = self.active_offsets(id).is_some();
        let need_base = offsets && !lock(&self.latest).anchors.contains_key(id);
        let Some(reason) = due.or_else(|| need_base.then_some(AutofocusReason::NoRun {})) else {
            self.shift(id, stops).await?;
            if let Some(t) = triggers.thermal {
                self.correct(camera, stops, &t).await?;
            }
            return Ok(());
        };
        tracing::info!(camera = %id, ?reason, "autofocus is due");
        let limit = triggers.hfr_limit_px;
        let run = match self.begin_with(
            triggers.request,
            Some(reason.clone()),
            Some(stops),
            None,
            triggers.thermal.is_some(),
        ) {
            Ok((_, run)) => run,
            // Optional triggers are best effort. A hard limit needs evidence.
            Err(e) => {
                if limit.is_some() {
                    return Err(DeviceError::FocusHold(format!("Check focus. {e}")));
                }
                if offsets {
                    return Err(e);
                }
                tracing::warn!(error = %e, "autofocus could not start");
                let record = JournalRecord::AutofocusSkipped {
                    camera: id.clone(),
                    reason,
                    problem: e.to_string(),
                };
                if let Err(e) = self.rig.record(record) {
                    tracing::error!(error = %e, "journal");
                }
                return Ok(());
            }
        };
        match run.await {
            Ok(Some(AutofocusRun {
                guide_error: Some(reason),
                ..
            })) => Err(DeviceError::Aborted(reason)),
            Ok(Some(AutofocusRun {
                stage: AutofocusStage::Stopped { .. },
                ..
            })) => Err(stopped()),
            Ok(Some(AutofocusRun {
                stage: AutofocusStage::Focused { hfr, .. },
                ..
            })) => Quality::Verified {
                px: hfr,
                live: true,
                exceeded: true,
            }
            .required(limit, false)
            .map(|_| ()),
            Ok(Some(AutofocusRun {
                stage: AutofocusStage::Failed { reason, .. },
                ..
            })) if limit.is_some() => Err(DeviceError::FocusHold(format!("Check focus. {reason}"))),
            _ if limit.is_some() => Err(DeviceError::FocusHold("Focus unverified. Run AF".into())),
            Ok(Some(AutofocusRun {
                stage: AutofocusStage::Failed { reason, .. },
                ..
            })) if offsets => Err(DeviceError::Aborted(reason)),
            _ if offsets => Err(DeviceError::Aborted("Check filter focus".into())),
            _ => Ok(()),
        }
    }

    /// Starts a run and returns at once; the rig's bus carries its
    /// progress. Must be called inside a Tokio runtime.
    pub fn start(&self, request: AutofocusRequest) -> Result<AutofocusRun, DeviceError> {
        Ok(self.begin(request, None, None)?.0)
    }

    /// Checks the settings and optical path without moving the focuser.
    pub fn validate(&self, request: &AutofocusRequest) -> Result<(), DeviceError> {
        self.check(request).map(|_| ())
    }

    /// Focus once at an operator's request, independent of automatic triggers.
    /// Unlike a routine trigger, a failed or cancelled sweep needs attention
    /// before the exposure run can continue.
    pub async fn requested(
        &self,
        request: AutofocusRequest,
        stops: u64,
    ) -> Result<(), DeviceError> {
        let (_keep, cancel) = watch::channel(false);
        if self.requested_while(request, stops, cancel).await? {
            Ok(())
        } else {
            Err(DeviceError::Failed("Autofocus cancelled".into()))
        }
    }

    /// Return false on cancellation after restoration. An equipment stop
    /// or a failed return is still an error.
    pub async fn requested_while(
        &self,
        request: AutofocusRequest,
        stops: u64,
        mut cancel: watch::Receiver<bool>,
    ) -> Result<bool, DeviceError> {
        let gate = self.gates.get(&request.camera).ok_or_else(|| {
            DeviceError::Rejected(format!("The rig has no camera {}", request.camera))
        })?;
        let _guard = tokio::select! {
            biased;
            ()=async{let _=cancel.wait_for(|c|*c).await;}=>return Ok(false),
            lock=gate.lock()=>lock,
        };
        let (start, mut task) =
            self.begin(request, Some(AutofocusReason::Requested {}), Some(stops))?;
        let result = tokio::select! {
            biased;
            run=&mut task=>run,
            ()=async{let _=cancel.wait_for(|c|*c).await;}=>{
                {
                    let latest=lock(&self.latest);
                    if latest.run.as_ref().is_some_and(|r|r.started_at_ms==start.started_at_ms && r.request.camera==start.request.camera)
                        && let Some(end)=&latest.end {end.cancel();}
                }
                task.await
            }
        };
        match result.ok().flatten().map(|run| run.stage) {
            Some(AutofocusStage::Focused { .. }) => Ok(true),
            Some(AutofocusStage::Stopped { .. }) => Err(stopped()),
            Some(AutofocusStage::Cancelled { .. }) => Ok(false),
            Some(AutofocusStage::Failed { reason, .. }) => {
                Err(DeviceError::Failed(format!("Autofocus failed. {reason}")))
            }
            _ => Err(DeviceError::Failed("Autofocus did not finish".into())),
        }
    }

    /// Whether a run could be asked for so. Returns its camera, its focuser
    /// and its step.
    fn check(
        &self,
        request: &AutofocusRequest,
    ) -> Result<(&DeviceHandle, &DeviceHandle, i32), DeviceError> {
        let rejected = |why: String| Err(DeviceError::Rejected(why));
        if !(request.seconds > 0.0 && request.seconds <= LONGEST) {
            return rejected(format!("An exposure to focus with takes up to {LONGEST} s"));
        }
        if !(3..=10).contains(&request.side) {
            return rejected("A curve needs 3 to 10 points on each side".into());
        }
        let Some(step) = i32::try_from(request.step).ok().filter(|&step| step > 0) else {
            return rejected("The step between points must be more than 0".into());
        };
        let camera = self.rig.get(&request.camera.0);
        let Some(camera) = camera.filter(|c| c.info().class == DeviceClass::Camera) else {
            return rejected(format!("The rig has no camera {}", request.camera));
        };
        let Some(focuser) = self.rig.behind(&request.camera, DeviceClass::Focuser) else {
            return rejected(format!("{} has no focuser", request.camera));
        };
        Ok((camera, focuser, step))
    }

    /// Starts a run. The task ends with it, and returns it as it ended.
    fn begin(
        &self,
        request: AutofocusRequest,
        reason: Option<AutofocusReason>,
        stops: Option<u64>,
    ) -> Result<(AutofocusRun, JoinHandle<Option<AutofocusRun>>), DeviceError> {
        self.begin_with(request, reason, stops, None, true)
    }
    fn begin_with(
        &self,
        request: AutofocusRequest,
        reason: Option<AutofocusReason>,
        stops: Option<u64>,
        measurement: Option<Calibration>,
        allow_reference: bool,
    ) -> Result<(AutofocusRun, JoinHandle<Option<AutofocusRun>>), DeviceError> {
        let (camera, focuser, step) = self.check(&request)?;
        let wheel = self.rig.behind(&request.camera, DeviceClass::FilterWheel);

        // held before the state is read, so it stays true
        let mut devices = vec![request.camera.clone(), focuser.id().clone()];
        devices.extend(wheel.map(|w| w.id().clone()));
        let claim = Claim::take(self.rig.clone(), devices, NAME)?;
        // From here on a stop cancels the claim. Honour earlier stops too.
        if stops.is_some_and(|before| camera.stops() != before) {
            return Err(stopped());
        }
        let at = focuser_state(&self.rig, focuser.id())?;
        if step > at.max_position {
            return Err(DeviceError::Rejected(format!(
                "The step is longer than the focuser's travel, {}",
                at.max_position
            )));
        }
        let filter = filter_behind(&self.rig, &request.camera);
        let (offsets, backlash, reservation) = match measurement {
            Some(Calibration::Backlash {
                pairs,
                firmware,
                reservation,
            }) => {
                let report = backlash::plan(&request, &at, pairs, firmware)?;
                (None, Some(Box::new(report)), Some(reservation))
            }
            Some(Calibration::Offsets {
                reference,
                slot,
                pairs,
            }) => (
                self.plan_offsets(&request, focuser.id(), Some((reference, slot, pairs)))?,
                None,
                None,
            ),
            None => (self.plan_offsets(&request, focuser.id(), None)?, None, None),
        };
        let (offset_plan, offset) = offsets.unzip();
        let run = AutofocusRun {
            reference: None,
            hfr_limit_px: self
                .triggers_of(&request.camera)
                .and_then(|t| t.hfr_limit_px),
            backlash,
            offset,
            guide_error: None,
            focuser: focuser.id().clone(),
            started_at_ms: now_ms(),
            stage: AutofocusStage::Starting {},
            start_position: at.position,
            start_hfr: None,
            temperature_c: at.temperature_c,
            filter,
            points: Vec::new(),
            curve: None,
            folder: None,
            not_saved: None,
            reason,
            request,
        };
        self.rig
            .record(JournalRecord::AutofocusStarted {
                backlash: run.backlash.clone(),
                request: run.request.clone(),
                focuser: run.focuser.clone(),
                position: run.start_position,
                reason: run.reason.clone(),
            })
            .map_err(|e| {
                DeviceError::Failed(format!(
                    "The journal could not record the run, so it was not started: {e}"
                ))
            })?;
        lock(&self.latest).end = Some(claim.end());
        let sweep = Sweep {
            allow_reference,
            measured_focus: None,
            reservation,
            offset_plan,
            results: camera.analyses(),
            ahead: at.approach.unwrap_or(FocusDirection::Outward).sign(),
            step,
            at,
            moved: false,
            frames: Vec::new(),
            skipped: Vec::new(),
            claim,
            rig: self.rig.clone(),
            latest: self.latest.clone(),
            run: run.clone(),
        };
        sweep.publish();
        let task = tokio::spawn(sweep.go());
        // a run that crashed lets its devices go, and must not seem to go on
        let (rig, latest) = (self.rig.clone(), self.latest.clone());
        let ended = tokio::spawn(async move {
            if let Err(e) = task.await {
                tracing::error!(error = %e, "autofocus crashed");
                let crashed = lock(&latest).run.clone();
                if let Some(mut run) = crashed.filter(|run| !run.stage.ended()) {
                    run.stage = AutofocusStage::Failed {
                        reason: "The run crashed. The focuser may be out of focus".into(),
                        position: None,
                    };
                    finish(&rig, &latest, run);
                }
            }
            lock(&latest).run.clone()
        });
        Ok((run, ended))
    }
}

fn stopped() -> DeviceError {
    DeviceError::Aborted("It was stopped while the light waited for focus".into())
}

/// The filter a camera looks through, if that is known.
fn filter_behind(rig: &Rig, camera: &DeviceId) -> Option<String> {
    let wheel = rig.behind(camera, DeviceClass::FilterWheel)?;
    match wheel.snapshot().state {
        Some(DeviceState::FilterWheel(w)) => w.slots.get(w.current? as usize).cloned(),
        _ => None,
    }
}

/// The triggers as they were last set.
fn last_triggers(rig: &Rig) -> Result<Vec<AutofocusTriggers>, StoreError> {
    let entry = rig.journal().last_of("autofocus_triggers_set")?;
    Ok(match entry.map(|e| e.record) {
        Some(JournalRecord::AutofocusTriggersSet { triggers }) => triggers,
        _ => Vec::new(),
    })
}

/// How each camera's last run left it. `last` is the rig's last run. A
/// camera whose run the daemon did not live to finish has none: where that
/// left the focuser is anyone's guess.
fn past_runs(
    rig: &Rig,
    last: Option<&AutofocusRun>,
) -> Result<HashMap<DeviceId, Watch>, StoreError> {
    let last = last.filter(|r| !backlash::restored(r));
    let mut watches = HashMap::new();
    for entry in rig.journal().recent_of("autofocus_finished", PAST_RUNS)? {
        let JournalRecord::AutofocusFinished { run } = entry.record else {
            continue;
        };
        if backlash::restored(&run) {
            continue;
        }
        let camera = &run.request.camera;
        let unfinished =
            last.filter(|last| last.request.camera == *camera && last.started_at_ms > entry.at_ms);
        if unfinished.is_none() && !watches.contains_key(camera) {
            let mut watch = Watch::default();
            watch.ran(conditions(&run, entry.at_ms));
            watch.quality = Quality::after(&run, false);
            watch.thermal = thermal::Anchor::restore(rig, &run, entry.seq);
            watches.insert(camera.clone(), watch);
        }
    }
    Ok(watches)
}

/// What the triggers compare with after a run that ended at `at_ms`. None
/// if it left the focuser neither in focus nor where it was before.
fn conditions(run: &AutofocusRun, at_ms: u64) -> Option<Conditions> {
    if run.backlash.is_some() {
        return None;
    }
    let counts = match run.stage {
        AutofocusStage::Focused { .. } => true,
        AutofocusStage::Failed { position, .. } | AutofocusStage::Cancelled { position } => {
            position.is_some_and(|p| 2 * p.abs_diff(run.start_position) <= run.request.step)
        }
        _ => false,
    };
    counts.then(|| Conditions {
        at_ms,
        filter: run.filter.clone(),
        temperature_c: run.temperature_c,
    })
}

/// The last run in the journal. One that the daemon did not live to finish
/// has failed.
fn last_run(rig: &Rig) -> Result<Option<AutofocusRun>, StoreError> {
    let started = rig.journal().last_of("autofocus_started")?;
    let finished = rig.journal().last_of("autofocus_finished")?;
    let Some(started) = started else {
        return Ok(None);
    };
    if let Some(JournalEntry {
        seq,
        record: JournalRecord::AutofocusFinished { run },
        ..
    }) = finished
        && seq > started.seq
    {
        return Ok(Some(*run));
    }
    let JournalRecord::AutofocusStarted {
        backlash,
        request,
        focuser,
        position,
        reason,
    } = started.record
    else {
        return Ok(None);
    };
    Ok(Some(AutofocusRun {
        reference: None,
        hfr_limit_px: None,
        backlash,
        offset: None,
        guide_error: None,
        request,
        focuser,
        started_at_ms: started.at_ms,
        stage: AutofocusStage::Failed {
            reason: format!(
                "The daemon stopped during the run. The focuser started from {position} and may \
                 not be back there"
            ),
            position: None,
        },
        start_position: position,
        start_hfr: None,
        temperature_c: None,
        filter: None,
        points: Vec::new(),
        curve: None,
        folder: None,
        not_saved: None,
        reason,
    }))
}

/// Reports a run that has ended.
fn finish(rig: &Rig, latest: &Mutex<Latest>, run: AutofocusRun) {
    let record = JournalRecord::AutofocusFinished {
        run: Box::new(run.clone()),
    };
    let seq = rig.record(record).map_or_else(
        |e| {
            tracing::error!(error = %e, "journal");
            None
        },
        |entry| Some(entry.seq),
    );
    {
        let mut latest = lock(latest);
        latest.run = Some(run.clone());
        latest.end = None;
        if !backlash::restored(&run) {
            offsets::finished(&mut latest, &run);
            let watch = latest.watches.entry(run.request.camera.clone());
            let watch = watch.or_default();
            watch.ran(conditions(&run, now_ms()));
            watch.quality = Quality::after(&run, true);
            watch.thermal = seq.and_then(|s| thermal::Anchor::new(&run, s));
        }
    }
    rig.bus()
        .publish(EventKind::Autofocus { run: Box::new(run) });
}

fn focuser_state(rig: &Rig, id: &DeviceId) -> Result<FocuserState, DeviceError> {
    let snapshot = rig.get(&id.0).map(|d| d.snapshot());
    match snapshot {
        Some(s) if s.connection == Connection::Connected => match s.state {
            Some(DeviceState::Focuser(state)) => Ok(state),
            _ => Err(DeviceError::Failed("The focuser gave no position".into())),
        },
        _ => Err(DeviceError::Lost("The focuser is not connected".into())),
    }
}

/// Why a run found no focus, in words for whoever asked for it.
struct Problem(String);

impl From<DeviceError> for Problem {
    fn from(e: DeviceError) -> Self {
        Self(e.to_string())
    }
}

enum Calibration {
    Offsets {
        reference: u32,
        slot: u32,
        pairs: u32,
    },
    Backlash {
        reservation: Box<dyn Send + Sync>,
        pairs: u32,
        firmware: Option<bool>,
    },
}

/// A run under way.
struct Sweep {
    allow_reference: bool,
    measured_focus: Option<capture_types::FocusReference>,
    reservation: Option<Box<dyn Send + Sync>>,
    offset_plan: Option<offsets::Plan>,
    rig: Arc<Rig>,
    claim: Claim,
    latest: Arc<Mutex<Latest>>,
    run: AutofocusRun,
    results: broadcast::Receiver<FrameAnalysis>,
    step: i32,
    /// The way moves end: 1 outward, -1 inward.
    ahead: i32,
    /// The focuser, as it was after its last move.
    at: FocuserState,
    moved: bool,
    /// Every frame so far, for the report.
    frames: Vec<ReportFrame>,
    /// Where the slack could not be taken up, so nothing was measured.
    skipped: Vec<i32>,
}

/// Has the image folder do something, within its time.
async fn filed<T: Send + 'static>(
    rig: &Rig,
    work: impl FnOnce(&dyn Images) -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    let images = rig.images().cloned();
    let images = images.ok_or("This rig has no folder to save images in")?;
    let work = tokio::task::spawn_blocking(move || work(&*images));
    match tokio::time::timeout(FILED_WITHIN, work).await {
        Ok(Ok(done)) => done,
        Ok(Err(e)) => Err(format!("Saving crashed: {e}")),
        Err(_) => Err("The image folder did not answer in time".into()),
    }
}

impl Sweep {
    fn publish(&self) {
        lock(&self.latest).run = Some(self.run.clone());
        self.rig.bus().publish(EventKind::Autofocus {
            run: Box::new(self.run.clone()),
        });
    }

    fn stage(&mut self, stage: AutofocusStage) {
        self.run.stage = stage;
        self.publish();
    }

    /// Makes the folder for the run's frames.
    async fn make_folder(&mut self) {
        let (camera, started) = (self.run.request.camera.clone(), self.run.started_at_ms);
        let made = filed(&self.rig, move |images| {
            images.ready()?;
            images.new_folder(&camera, ImageType::Focus, started)
        });
        match made.await {
            Ok(folder) => {
                self.claim.save_in(folder.clone());
                self.run.folder = Some(folder);
            }
            Err(why) => self.not_saved(why),
        }
        self.publish();
    }

    fn not_saved(&mut self, why: String) {
        tracing::warn!(why, "autofocus goes on without saving");
        self.run.not_saved = Some(why);
    }

    /// Writes the report beside the frames, once the run has its result.
    async fn save_report(&mut self) {
        let Some(folder) = self.run.folder.clone() else {
            return;
        };
        let report = Report {
            version: report::VERSION,
            measurement: Some(Measurement::of(
                self.step,
                self.rig.star_profile(&self.run.request.camera),
            )),
            software: concat!("PSF Capture ", env!("CARGO_PKG_VERSION")).into(),
            run: self.run.clone(),
            max_position: self.at.max_position,
            approach: self.at.approach,
            overshoot: self.at.overshoot,
            frames: std::mem::take(&mut self.frames),
            skipped: std::mem::take(&mut self.skipped),
        };
        let saved = filed(&self.rig, move |images| {
            let text = serde_json::to_vec_pretty(&report).map_err(|e| e.to_string())?;
            images.save_beside(&folder, report::FILE, &text)
        });
        if let Err(why) = saved.await {
            self.not_saved(format!("The report could not be saved: {why}"));
        }
    }

    fn guide_failed(&mut self, error: DeviceError) -> AutofocusStage {
        let reason = error.to_string();
        self.run.guide_error = Some(reason.clone());
        let position = focuser_state(&self.rig, &self.run.focuser)
            .ok()
            .map(|f| f.position);
        AutofocusStage::Failed { reason, position }
    }

    async fn go(mut self) {
        let began = std::time::Instant::now();
        if self.run.request.save {
            self.make_folder().await;
        }
        let guider = lock(&self.latest)
            .guider
            .as_ref()
            .and_then(std::sync::Weak::upgrade);
        let hold = match guider {
            Some(g) => g.hold_for_focus(&self.run.request.camera).await,
            None => Ok(None),
        };
        let stage = match hold {
            Err(e) => self.guide_failed(e),
            Ok(hold) => {
                let stage = if self.run.backlash.is_some() {
                    self.run_backlash().await
                } else if let Err(e) = self.use_reference().await {
                    self.put_back(e.to_string()).await
                } else {
                    self.run_sweep().await
                };
                match hold {
                    Some(hold) if self.claim.ending() != Ending::Stopped => {
                        self.stage(AutofocusStage::SettlingGuide {});
                        let resumed = hold.resume().await;
                        if self.claim.ending() == Ending::Stopped {
                            let position = focuser_state(&self.rig, &self.run.focuser)
                                .ok()
                                .map(|f| f.position);
                            AutofocusStage::Stopped { position }
                        } else {
                            match resumed {
                                Ok(()) => stage,
                                Err(e) => self.guide_failed(e),
                            }
                        }
                    }
                    _ => stage,
                }
            }
        };
        tracing::info!(?stage, points = self.run.points.len(), "autofocus ended");
        if matches!(stage, AutofocusStage::Focused { .. }) && self.run.offset.is_none() {
            self.rig.measured(
                &self.run.request.camera,
                capture_types::TimedStep::Autofocus,
                began.elapsed(),
            );
        }
        self.run.stage = stage;
        if let AutofocusStage::Focused { hfr, .. } = self.run.stage
            && self.run.hfr_limit_px.is_none_or(|limit| hfr <= limit)
            && self.claim.ending() == Ending::None
        {
            self.run.reference = self.measured_focus.take();
        }
        self.save_report().await;
        let Self {
            rig,
            claim,
            reservation,
            latest,
            run,
            ..
        } = self;
        // whoever hears that it ended may command the devices
        drop(claim);
        drop(reservation);
        finish(&rig, &latest, run);
    }

    /// Ends a run that found no focus.
    async fn put_back(&mut self, reason: String) -> AutofocusStage {
        let start = self.run.start_position;
        let mut left = String::new();
        if self.claim.ending() < Ending::Stopped && self.moved {
            self.stage(AutofocusStage::Returning {
                reason: reason.clone(),
            });
            let back = DeviceCommand::MoveFocuser { position: start };
            if let Err(e) = self.claim.restore(&self.run.focuser, back).await {
                tracing::warn!(error = %e, "the focuser was not put back");
                left = format!(". The focuser could not go back to {start}: {e}");
            }
        }
        let position = focuser_state(&self.rig, &self.run.focuser)
            .ok()
            .map(|f| f.position);
        match self.claim.ending() {
            Ending::Stopped => AutofocusStage::Stopped { position },
            Ending::Cancelled if left.is_empty() => AutofocusStage::Cancelled { position },
            Ending::Cancelled => AutofocusStage::Failed {
                reason: format!("The run was cancelled{left}"),
                position,
            },
            Ending::None => AutofocusStage::Failed {
                reason: format!("{reason}{left}"),
                position,
            },
        }
    }

    /// Finds best focus and leaves the focuser there. Returns the position
    /// and the size of the stars.
    async fn find(&mut self) -> Result<(i32, f64), Problem> {
        let frame = self.expose(Purpose::Start).await?;
        self.run.start_hfr = self.measured(frame).await?.ok().map(|hfr| hfr.median);

        let mut centre = self.at.position;
        for again in [true, false] {
            self.walk(centre).await?;
            let curve = self.fit().ok_or_else(|| {
                Problem("No curve fits the points. A longer exposure may find more stars".into())
            })?;
            if curve.fit.r_squared < LEAST_R_SQUARED {
                return Err(Problem(format!(
                    "The points are too uneven for a curve: it explains {:.0}% of how they differ",
                    100.0 * curve.fit.r_squared.max(0.0)
                )));
            }
            let position = curve.fit.position.round() as i32;
            let (low, high) = self.measured_range();
            // a guess at focus from outside the points gets one more look,
            // unless it is wild
            let span = high - low;
            let near = (low - span..=high + span).contains(&position)
                && (0..=self.at.max_position).contains(&position);
            if !(low..=high).contains(&position) {
                if again && near {
                    centre = position;
                    continue;
                }
                return Err(Problem(format!(
                    "The curve puts best focus at {position}, outside the points measured"
                )));
            }

            self.stage(AutofocusStage::Checking { position });
            self.move_to(position).await?;
            let frame = self.expose(Purpose::Check).await?;
            let hfr = self
                .measured(frame)
                .await?
                .map_err(|why| Problem(format!("Best focus could not be checked: {why}")))?;
            match self.run.start_hfr {
                Some(start) if hfr.median > WORSE * start => {
                    if again {
                        centre = position;
                        continue;
                    }
                    return Err(Problem(format!(
                        "The stars were larger at the best focus found, {position}, than at the \
                         start: {:.2} px, not {start:.2} px",
                        hfr.median
                    )));
                }
                _ => {
                    self.measured_focus =
                        thermal::reference(&self.rig, &self.run, self.at.position);
                    self.suggest(&curve, self.frames.len() - 1);
                    return Ok((self.at.position, hfr.median));
                }
            }
        }
        unreachable!("the second look returns")
    }

    /// Measures points around `centre` until both arms are there.
    async fn walk(&mut self, centre: i32) -> Result<(), Problem> {
        let side = self.run.request.side as usize;
        let mut walk = Walk::new(WalkConfig {
            start: centre,
            step: self.step,
            side,
            ahead: self.ahead,
            travel: 0..=self.at.max_position,
            patience: PATIENCE,
        });
        loop {
            match walk.advance() {
                Next::Measure(positions) => self.measure(&mut walk, positions).await?,
                Next::Done => return Ok(()),
                Next::GiveUp(why) => {
                    return Err(Problem(
                        match why {
                            GiveUp::NoStars => {
                                "Too few stars were found. A longer exposure may show more"
                            }
                            GiveUp::NoMinimum => {
                                "The stars got no smaller either way. The step may be too small, \
                                 or focus is far from here"
                            }
                            GiveUp::EndOfTravel => {
                                "Best focus seems to be past the end of the focuser's travel"
                            }
                        }
                        .into(),
                    ));
                }
            }
            if self.run.points.len() >= MOST_POINTS {
                return Err(Problem(format!(
                    "No best focus in {MOST_POINTS} points. A larger step may find it"
                )));
            }
        }
    }

    /// Measures `positions` in order, exposing each while the one before
    /// is measured.
    async fn measure(&mut self, walk: &mut Walk, positions: Vec<i32>) -> Result<(), Problem> {
        let mut waiting: VecDeque<(i32, u64)> = VecDeque::new();
        for position in positions {
            self.stage(AutofocusStage::Measuring { position });
            self.move_to(position).await?;
            if self.at.uncompensated {
                // no room to take up the slack, so the optics may not have
                // followed
                walk.blocked(position);
                self.skipped.push(position);
                continue;
            }
            if waiting.len() > 1 {
                self.collect(walk, &mut waiting).await?;
            }
            let frame = self.expose(Purpose::Point).await?;
            waiting.push_back((self.at.position, frame));
        }
        while !waiting.is_empty() {
            self.collect(walk, &mut waiting).await?;
        }
        Ok(())
    }

    /// Adds the point that has waited longest.
    async fn collect(
        &mut self,
        walk: &mut Walk,
        waiting: &mut VecDeque<(i32, u64)>,
    ) -> Result<(), Problem> {
        let Some((position, frame)) = waiting.pop_front() else {
            return Ok(());
        };
        let (hfr, problem) = match self.measured(frame).await? {
            Ok(hfr) => (Some(hfr), None),
            Err(why) => (None, Some(why)),
        };
        walk.record(position, hfr.map(|hfr| hfr.median));
        self.run.points.push(FocusPoint {
            position,
            hfr,
            problem,
            left_out: None,
        });
        self.fit();
        self.publish();
        Ok(())
    }

    async fn move_to(&mut self, position: i32) -> Result<(), Problem> {
        self.moved = true;
        let focuser = &self.run.focuser;
        self.claim
            .command(focuser, DeviceCommand::MoveFocuser { position })
            .await?;
        self.at = focuser_state(&self.rig, focuser)?;
        // some focusers stop at a limit of their own without a word
        if (self.at.position - position).abs() * 2 > self.step {
            return Err(Problem(format!(
                "The focuser was sent to {position} but is at {}. It may have reached its limit",
                self.at.position
            )));
        }
        Ok(())
    }

    /// Takes a frame, saves it if it can be, and returns its number.
    async fn expose(&mut self, purpose: Purpose) -> Result<u64, Problem> {
        let before = self.last_frame().map(|f| f.sequence);
        match self.take(self.run.folder.is_some()).await {
            Ok(()) => {}
            // there is no room for it any more, or it was taken but could
            // not be written: neither keeps it from being measured
            Err(DeviceError::Storage(why))
                if self.run.folder.is_some()
                    && self.rig.storage_clear(&self.run.request.camera).is_ok() =>
            {
                // With a confirmed refusal, measure in memory. A write
                // timeout keeps its slot and must never repeat the shot.
                if self.last_frame().map(|f| f.sequence) == before {
                    self.take(false).await?;
                }
                self.not_saved(why);
            }
            Err(DeviceError::Rejected(why)) if self.run.folder.is_some() => {
                self.take(false).await?;
                self.not_saved(why);
            }
            Err(DeviceError::Failed(why))
                if self.run.folder.is_some() && self.last_frame().map(|f| f.sequence) != before =>
            {
                self.not_saved(why);
            }
            Err(e) => return Err(e.into()),
        }
        let frame = self
            .last_frame()
            .ok_or_else(|| Problem("The camera gave no frame".into()))?;
        // by its name alone, so the folder can be moved
        let file = frame
            .file
            .as_deref()
            .and_then(|name| name.rsplit('/').next())
            .map(str::to_owned);
        let receipt = Receipt::of(&self.rig, &frame);
        let mut summary = frame.clone();
        summary.file = file.clone();
        self.frames.push(ReportFrame {
            sequence: frame.sequence,
            file,
            frame: Some(summary),
            receipt,
            purpose,
            position: self.at.position,
            temperature_c: self.at.temperature_c,
            stats: None,
            problem: None,
        });
        Ok(frame.sequence)
    }

    async fn take(&self, save: bool) -> Result<(), DeviceError> {
        let command = DeviceCommand::Expose {
            settings: None,
            seconds: self.run.request.seconds,
            image_type: ImageType::Focus,
            save,
            object: None,
        };
        self.claim.command(&self.run.request.camera, command).await
    }

    fn last_frame(&self) -> Option<FrameSummary> {
        let camera = self.rig.get(&self.run.request.camera.0)?;
        match camera.snapshot().state {
            Some(DeviceState::Camera(camera)) => camera.last_frame,
            _ => None,
        }
    }

    /// Waits for a frame's measurements: the size of its stars, or why
    /// there is none.
    async fn measured(&mut self, frame: u64) -> Result<Result<FrameHfr, String>, Problem> {
        let results = &mut self.results;
        let noted = self.frames.iter_mut().find(|f| f.sequence == frame);
        let found = async {
            loop {
                match results.recv().await {
                    Ok(FrameAnalysis::Done { sequence, stats }) if sequence == frame => {
                        let hfr = usable(stats.hfr).map_err(str::to_owned);
                        if let Some(noted) = noted {
                            noted.stats = Some(stats);
                        }
                        return Ok(hfr);
                    }
                    Ok(FrameAnalysis::Failed { sequence, reason }) if sequence == frame => {
                        if let Some(noted) = noted {
                            noted.problem = Some(reason.clone());
                        }
                        return Ok(Err(reason));
                    }
                    Ok(_) => {}
                    Err(e) => {
                        return Err(Problem(format!("The measurements were lost: {e}")));
                    }
                }
            }
        };
        match self
            .claim
            .wait(tokio::time::timeout(MEASURED_WITHIN, found))
            .await?
        {
            Ok(found) => found,
            Err(_) => Err(Problem("Measuring a frame took too long".into())),
        }
    }

    fn measured_range(&self) -> (i32, i32) {
        let seen = self.run.points.iter().filter(|p| p.hfr.is_some());
        seen.fold((i32::MAX, i32::MIN), |(low, high), p| {
            (low.min(p.position), high.max(p.position))
        })
    }

    /// Fits the points so far, and notes which the curve leaves out.
    fn fit(&mut self) -> Option<Curve> {
        let curve = fit_points(
            &mut self.run.points,
            self.run.request.side as usize,
            self.step,
        );
        self.run.curve = curve.as_ref().map(|c| self.draw(c));
        curve
    }

    fn draw(&self, curve: &Curve) -> FocusCurve {
        let used = self.run.points.iter().filter(|p| p.left_out.is_none());
        let used = used.filter(|p| p.hfr.is_some());
        let (low, high) = used.fold((i32::MAX, i32::MIN), |(low, high), p| {
            (low.min(p.position), high.max(p.position))
        });
        let (low, high) = (f64::from(low), f64::from(high));
        let line = (0..=LINE).map(|i| {
            let position = low + (high - low) * f64::from(i) / f64::from(LINE);
            (position, curve.fit.at(position))
        });
        FocusCurve {
            advice: None,
            position: curve.fit.position,
            hfr: curve.fit.hfr,
            position_error: curve.fit.position_error,
            r_squared: curve.fit.r_squared,
            stability: curve.stability,
            line: line.collect(),
        }
    }
}

fn usable(hfr: Option<FrameHfr>) -> Result<FrameHfr, &'static str> {
    match hfr {
        Some(hfr) if hfr.stars >= FEWEST_STARS => Ok(hfr),
        Some(_) => Err("There was only one star"),
        None => Err("There were no stars"),
    }
}

/// The live sweep and the offline replay use the same point selection.
fn fit_points(measured: &mut [FocusPoint], side: usize, step: i32) -> Option<Curve> {
    let points: Vec<Point> = measured.iter().filter_map(as_point).collect();
    // Four points always fit, so they show nothing.
    let curve = (points.len() > 4)
        .then(|| best_focus(&points, side, &Rules::new(f64::from(step))))
        .flatten();
    for point in measured {
        let left = |out: &[Point]| as_point(point).is_some_and(|p| out.contains(&p));
        point.left_out = match &curve {
            Some(c) if left(&c.outliers) => Some(LeftOut::Outlier),
            Some(c) if left(&c.far) => Some(LeftOut::Far),
            _ => None,
        };
    }
    curve
}

fn as_point(point: &FocusPoint) -> Option<Point> {
    let hfr = point.hfr?;
    Some(Point {
        position: f64::from(point.position),
        hfr: hfr.median,
        spread: hfr.spread,
    })
}
