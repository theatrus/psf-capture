//! Exposure runs: a list of frames that the daemon takes by itself.
//!
//! A run goes on without a client. Each frame is an ordinary exposure, so
//! a light has its camera focused first when that is due, and a frame
//! counts once it is on the disk. What fails is tried again a few times,
//! with longer waits, and then the run pauses for a person.
//!
//! A run can have a target. The mount is then sent there and centred before
//! the first light, each time the run is resumed, and when it was moved
//! between two frames.
//!
//! A run can guide, from before its first light until it pauses or ends, and
//! dither between lights. It waits for the guiding to settle before each
//! light. Guiding that someone else started on the same camera will do, and
//! is left on.
//!
//! It can take its target past the meridian, too: no light is begun that
//! would last too long before the flip, and the mount is sent to the target
//! anew once it is due. A mount that then stays on its side is stopped.
//!
//! No light is taken while something says that it is not safe. The run pauses
//! then, whether or not the equipment was stopped too, and stays so until a
//! person resumes it. Frames that need no sky go on.
//!
//! A manual loop holds just the preview camera until End loop or Abort.
//! Its unsaved frames never enter the sequence or the focus queue.
//!
//! A run holds no device. Between two of its frames anyone may use the
//! equipment, and the run waits until they are done. An abort pauses it,
//! since whoever sent that wants the equipment still.
//!
//! Every frame and every pause goes in the journal. A run that the daemon
//! did not live to finish comes back paused: nothing starts to expose
//! because a computer did.

use capture_device::{DeviceError, Rig, frame::now_ms};
use capture_focus::Autofocus;
use capture_guide::Guider;
use capture_pointing::Pointing;
use capture_safety::Safety;
use capture_store::StoreError;
use capture_types::{
    AutofocusRequest, CenterOn, DeviceClass, DeviceId, EventKind, ExposureRequest, ExposureRun,
    ExposureStage, ExposureStep, ImageType, JournalRecord, MeridianFlip, RunAction, RunGuiding,
    SavedSequence,
};
use ops::{Tools, centering, mount_state, tracks};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;
use tokio::sync::watch;
use turns::Turns;

mod automation;
mod check;
mod drift;
pub use drift::Drift;
mod flats;
pub use flats::AUTOMATIC_FLATS;
mod limits;
mod looping;
mod meridian;
mod motion;
mod mount_dither;
mod ops;
pub mod policy;
mod pulse;
pub use pulse::{AccessoryWork, HomeSearch, PulseTest};
mod rehearsal;
mod routines;
mod turns;

pub use ops::{Miss, Operations, Wanted, cloud, requested_flip};

/// The longest exposure, in seconds.
const LONGEST: f64 = 3600.0;
const MOST_STEPS: usize = 50;
const MOST_FRAMES: u64 = 10_000;
/// How long to wait after each failure in a row. After the last, the run
/// pauses.
const WAITS: [Duration; 5] = [
    Duration::from_secs(10),
    Duration::from_secs(30),
    Duration::from_secs(60),
    Duration::from_secs(120),
    Duration::from_secs(300),
];
/// How long to wait for a lost guide star before guiding starts anew.
const LOST: Duration = Duration::from_secs(60);
/// How far from the meridian a flip may be, in minutes.
const FURTHEST_FLIP: f64 = 120.0;

struct Kept {
    run: ExposureRun,
    /// The current light has passed the point where a sweep can be inserted.
    /// Protected by the same lock as the queue and frame counts.
    light_started: bool,
    /// Sent anew also when it does not change, which ends a wait.
    wanted: watch::Sender<Wanted>,
}

impl Kept {
    fn has_light(&self) -> bool {
        let run = &self.run;
        let left: u64 = run
            .request
            .steps
            .iter()
            .zip(&run.taken)
            .filter(|(step, _)| step.image_type == ImageType::Light)
            .map(|(step, &taken)| {
                u64::from(step.count) * u64::from(run.request.rounds) - u64::from(taken)
            })
            .sum();
        left > u64::from(self.light_started)
    }
}

type Runs = BTreeMap<DeviceId, Kept>;

/// The rig's exposure runs, one for each camera.
pub struct ExposureRuns {
    rig: Arc<Rig>,
    focus: Arc<Autofocus>,
    pointing: Arc<Pointing>,
    guider: Arc<Guider>,
    safety: Safety,
    runs: Arc<Mutex<Runs>>,
    loops: looping::Loops,
    pulse: Arc<tokio::sync::Semaphore>,
    automation: Mutex<Option<capture_types::AutomationHold>>,
    library: Mutex<BTreeMap<String, ExposureRequest>>,
    routines: routines::Registry,
    rehearsal: Mutex<Option<watch::Sender<Wanted>>>,
    clock: limits::Clock,
    turns: Turns,
    waits: Arc<[Duration]>,
    lost: Duration,
    /// Turns true when the daemon stops.
    closing: watch::Sender<bool>,
}

fn lock(runs: &Mutex<Runs>) -> MutexGuard<'_, Runs> {
    runs.lock().unwrap_or_else(|p| p.into_inner())
}

fn rejected(why: impl Into<String>) -> DeviceError {
    DeviceError::Rejected(why.into())
}

impl ExposureRuns {
    /// Reads each camera's last run back from the journal.
    pub fn new(
        rig: Arc<Rig>,
        focus: Arc<Autofocus>,
        pointing: Arc<Pointing>,
        guider: Arc<Guider>,
        safety: Safety,
    ) -> Self {
        Self::with_waits(rig, focus, pointing, guider, safety, &WAITS, LOST)
    }

    /// With other waits, after failures and for a lost guide star, for
    /// tests.
    pub fn with_waits(
        rig: Arc<Rig>,
        focus: Arc<Autofocus>,
        pointing: Arc<Pointing>,
        guider: Arc<Guider>,
        safety: Safety,
        waits: &[Duration],
        lost: Duration,
    ) -> Self {
        focus.use_guider(&guider);
        let runs = last_runs(&rig).unwrap_or_else(|e| {
            tracing::warn!(error = %e, "the past exposure runs cannot be read");
            Runs::new()
        });
        let mut library = BTreeMap::new();
        match rig.journal().sequence_changes() {
            Ok(changes) => {
                for entry in changes {
                    if let JournalRecord::SequenceChanged {
                        name,
                        request: Some(request),
                    } = entry.record
                    {
                        library.insert(name, *request);
                    }
                }
            }
            Err(e) => tracing::warn!(error = %e, "cannot read saved sequences"),
        }
        Self {
            loops: Default::default(),
            pulse: Arc::new(tokio::sync::Semaphore::new(1)),
            library: Mutex::new(library),
            routines: routines::Registry::restore(&rig),
            automation: Mutex::new(automation::restore(&rig)),
            rehearsal: Mutex::new(None),
            clock: Arc::new(now_ms),
            rig,
            focus,
            pointing,
            guider,
            safety,
            runs: Arc::new(Mutex::new(runs)),
            turns: Turns::default(),
            waits: waits.into(),
            lost,
            closing: watch::Sender::new(false),
        }
    }

    /// An observing clock in UTC milliseconds, for simulations.
    pub fn with_clock(mut self, clock: impl Fn() -> u64 + Send + Sync + 'static) -> Self {
        self.clock = Arc::new(clock);
        self
    }

    /// Each camera's run: the one under way, or the last one.
    pub fn latest(&self) -> Vec<ExposureRun> {
        lock(&self.runs).values().map(|k| k.run.clone()).collect()
    }

    /// Save a failed local exposure again. No shutter command is sent.
    pub async fn retry_save(&self, camera: &DeviceId, issued: u64) -> Result<(), DeviceError> {
        if lock(&self.runs).get(camera).is_some_and(|k| {
            !k.run.stage.ended() && !matches!(k.run.stage, ExposureStage::Paused { .. })
        }) {
            return Err(rejected("Pause the run first"));
        }
        let result = self
            .focus
            .command(camera, capture_types::DeviceCommand::RetrySave { issued })
            .await;
        if matches!(result, Err(DeviceError::Rejected(_))) {
            return result;
        }
        // A timed-out write can still finish while the run is paused.
        follow_save(
            self.rig.clone(),
            self.runs.clone(),
            camera.clone(),
            self.closing.subscribe(),
        );
        result
    }

    /// Saved drafts, including those whose equipment has since changed.
    pub fn sequences(&self) -> Vec<SavedSequence> {
        Self::list(&self.library.lock().unwrap_or_else(|e| e.into_inner()))
    }

    fn list(library: &BTreeMap<String, ExposureRequest>) -> Vec<SavedSequence> {
        library
            .iter()
            .map(|(name, request)| SavedSequence {
                name: name.clone(),
                request: request.clone(),
            })
            .collect()
    }

    /// Save or delete a draft without taking equipment or altering a run.
    pub fn set_sequence(
        &self,
        name: String,
        request: Option<ExposureRequest>,
    ) -> Result<Vec<SavedSequence>, DeviceError> {
        if name.trim().is_empty()
            || name.trim() != name
            || name.chars().count() > 64
            || name.contains(['/', '\\'])
            || name.chars().any(char::is_control)
            || matches!(name.as_str(), "." | "..")
        {
            return Err(rejected(
                "Use 1–64 characters without slashes or outer spaces",
            ));
        }
        if let Some(request) = &request {
            self.check_settings(request, false)?;
        }
        let mut library = self.library.lock().unwrap_or_else(|e| e.into_inner());
        if !library.contains_key(&name) {
            if request.is_none() {
                return Err(rejected("Sequence not found"));
            }
            if library.len() >= 100 {
                return Err(rejected("Remove a saved sequence first (100 max)"));
            }
        }
        self.rig
            .record(JournalRecord::SequenceChanged {
                name: name.clone(),
                request: request.clone().map(Box::new),
            })
            .map_err(|e| DeviceError::Failed(format!("Cannot update sequences: {e}")))?;
        if let Some(request) = request {
            library.insert(name, request);
        } else {
            library.remove(&name);
        }
        let sequences = Self::list(&library);
        self.rig.bus().publish(EventKind::Sequences {
            sequences: sequences.clone(),
        });
        Ok(sequences)
    }

    /// Has the runs start nothing more, as the daemon stops.
    pub fn close(&self) {
        self.closing.send_replace(true);
        self.finish_manual();
        self.stop_rehearsal();
    }

    /// Starts a run and returns at once; the rig's bus carries its
    /// progress. Must be called inside a Tokio runtime.
    pub fn start(&self, request: ExposureRequest) -> Result<ExposureRun, DeviceError> {
        let mut runs = lock(&self.runs);
        let started_at_ms = (self.clock)();
        let deadline = self.start_checks(&request, &runs, started_at_ms).accept()?;
        let camera = request.camera.clone();
        // A run stamp must be unique even with a coarse observing clock.
        let started_at_ms = runs.get(&camera).map_or(started_at_ms, |previous| {
            started_at_ms.max(previous.run.started_at_ms.saturating_add(1))
        });
        let run = ExposureRun {
            requires_tracking: self
                .rig
                .behind(&camera, DeviceClass::Mount)
                .is_some_and(|mount| tracks(mount) == Some(true)),
            policy_holds: vec![],
            single: false,
            lights_since_dither: has_dither(&request).then_some(0),
            cloud: None,
            started_at_ms,
            deadline,
            taken: vec![0; request.steps.len()],
            focus_next: None,
            action_next: None,
            stage: ExposureStage::Running {},
            request,
        };
        self.rig
            .record(JournalRecord::ExposureRun {
                run: Box::new(run.clone()),
            })
            .map_err(|e| {
                DeviceError::Failed(format!(
                    "The journal could not record the run, so it was not started: {e}"
                ))
            })?;
        let mut kept = Kept {
            run: run.clone(),
            wanted: watch::Sender::new(Wanted::Frames),
            light_started: false,
        };
        self.go_on(&mut kept);
        runs.insert(camera, kept);
        publish(&self.rig, &run);
        Ok(run)
    }

    fn not_lent(&self, camera: &DeviceId) -> Result<(), DeviceError> {
        if self.safety.state().rehearsal.is_some_and(|r| r.active()) {
            return Err(rejected("Wait for the flip check"));
        }
        match self.turns.lent(camera) {
            true => Err(rejected(format!(
                "{camera} is busy with PSF Guard's plan. Stop that first"
            ))),
            false => Ok(()),
        }
    }

    /// Lends what a run is made of to someone who takes a camera's lights
    /// in an order of their own. No run starts or goes on with the camera
    /// until they are dropped. Refused while one is under way.
    pub fn lend(
        &self,
        camera: &DeviceId,
        wanted: watch::Receiver<Wanted>,
    ) -> Result<Operations, DeviceError> {
        let runs = lock(&self.runs);
        let resting =
            |k: &Kept| k.run.stage.ended() || matches!(k.run.stage, ExposureStage::Paused { .. });
        if runs.get(camera).is_some_and(|k| !resting(k)) {
            return Err(rejected(format!(
                "{camera} has an exposure run under way. Pause or end that first"
            )));
        }
        self.check_loops()?;
        let loan = self.turns.lend(camera);
        let loan = loan.ok_or_else(|| rejected(format!("{camera} is busy already")))?;
        let turn = self.turns.next(camera);
        let (tools, camera) = (self.tools(), camera.clone());
        let mut ops = Operations::new(tools, camera, turn, Some(loan), wanted, false);
        ops.enlisted = Some(self.safety.enlist());
        Ok(ops)
    }

    /// What watches the weather and the roof.
    pub fn safety(&self) -> &Safety {
        &self.safety
    }

    fn tools(&self) -> Tools {
        Tools {
            routines: self.routines.clone(),
            rig: self.rig.clone(),
            focus: self.focus.clone(),
            pointing: self.pointing.clone(),
            guider: self.guider.clone(),
            safety: self.safety.clone(),
            lost: self.lost,
        }
    }

    /// Check a one-shot sweep for a managed plan on the same hardware.
    pub fn validate_focus(&self, request: &AutofocusRequest) -> Result<(), DeviceError> {
        self.focus.validate(request)
    }

    /// Queue a single sweep before this run's next light. A test frame or a
    /// calibration must never consume the request.
    pub fn queue_focus(&self, request: AutofocusRequest) -> Result<ExposureRun, DeviceError> {
        self.focus.validate(&request)?;
        let camera = request.camera.clone();
        self.change(&camera, |kept| {
            let run = &mut kept.run;
            if matches!(run.stage, ExposureStage::Ending {}) {
                return Err(rejected("The run is ending"));
            }
            if run.focus_next.is_some() {
                return Err(rejected("Autofocus is already queued"));
            }
            if !kept.has_light() {
                return Err(rejected("No lights left to focus for"));
            }
            kept.run.focus_next = Some(request);
            Ok(true)
        })
    }

    /// Withdraw a sweep that has not started yet.
    pub fn remove_focus(&self, camera: &DeviceId) -> Result<ExposureRun, DeviceError> {
        self.change(camera, |kept| {
            kept.run
                .focus_next
                .take()
                .ok_or_else(|| rejected("No autofocus queued"))?;
            Ok(true)
        })
    }

    /// Insert one mount or guide operation before the next light.
    /// Autofocus can still be queued independently after this operation.
    pub fn queue_action(
        &self,
        camera: &DeviceId,
        action: RunAction,
    ) -> Result<ExposureRun, DeviceError> {
        self.change(camera, |kept| {
            let run = &kept.run;
            if matches!(run.stage, ExposureStage::Ending {}) || !kept.has_light() {
                return Err(rejected("No lights left"));
            }
            if run.action_next.is_some() {
                return Err(rejected("Remove the queued action first"));
            }
            if action == RunAction::Dither && matches!(run.stage, ExposureStage::Dithering {}) {
                return Err(rejected("Already dithering"));
            }
            let request = &run.request;
            match action {
                RunAction::Dither if let Some(settings) = request.mount_dither => {
                    self.check_mount_dither(
                        camera,
                        settings,
                        request.guide.is_some(),
                        request.center_on.is_some(),
                    )?;
                }
                RunAction::Dither => {
                    let guide = request
                        .guide
                        .as_ref()
                        .ok_or_else(|| rejected("Enable guiding first"))?;
                    self.check_field_guiding(camera, guide, request.center_on.as_ref())?;
                }
                RunAction::Recenter | RunAction::Flip => {
                    let on = request
                        .center_on
                        .as_ref()
                        .ok_or_else(|| rejected("Choose a target first"))?;
                    self.pointing.check(&centering(camera, on))?;
                    if action == RunAction::Flip {
                        let flip = request
                            .flip
                            .as_ref()
                            .ok_or_else(|| rejected("Set a flip time first"))?;
                        self.check_flip(camera, flip)?;
                        let mount = self
                            .rig
                            .behind(camera, DeviceClass::Mount)
                            .and_then(mount_state);
                        let seconds = run.next_step().map_or(0., |i| request.steps[i].seconds);
                        let recovery =
                            ops::recovery_seconds(&self.rig, &self.focus, camera, on, flip);
                        ops::check_requested(
                            &self.safety,
                            &self.pointing,
                            mount,
                            on,
                            flip,
                            seconds + recovery,
                        )?;
                    }
                }
            }
            kept.run.action_next = Some(action);
            Ok(true)
        })
    }

    /// Cancel an action up to the moment the operation begins.
    pub fn remove_action(&self, camera: &DeviceId) -> Result<ExposureRun, DeviceError> {
        self.change(camera, |kept| {
            let action = kept
                .run
                .action_next
                .take()
                .ok_or_else(|| rejected("No action queued"))?;
            if action == RunAction::Flip {
                // Recheck whether a regular exposure still fits before the limit.
                kept.wanted.send_modify(|_| {});
            }
            Ok(true)
        })
    }

    /// Pauses a run once the frame under way is done.
    pub fn pause(&self, camera: &DeviceId) -> Result<ExposureRun, DeviceError> {
        self.change(camera, |kept| match kept.run.stage {
            ExposureStage::Paused { .. } => Err(rejected("The run is paused already")),
            _ => {
                kept.run.stage = ExposureStage::Pausing {};
                kept.wanted.send_if_modified(|wanted| {
                    if *wanted != Wanted::Frames {
                        return false;
                    }
                    *wanted = Wanted::Pause;
                    true
                });
                Ok(false)
            }
        })
    }

    /// Goes on with a run that is paused, or is about to be. One that waits
    /// to try again does so now.
    pub fn resume(&self, camera: &DeviceId) -> Result<ExposureRun, DeviceError> {
        self.continue_run(camera, false)
    }

    /// From pause, take one scheduled frame with all its preparation. A
    /// failed attempt, autofocus image or flat probe never spends the step.
    pub fn step(&self, camera: &DeviceId) -> Result<ExposureRun, DeviceError> {
        self.continue_run(camera, true)
    }

    fn continue_run(&self, camera: &DeviceId, single: bool) -> Result<ExposureRun, DeviceError> {
        self.change(camera, |kept| {
            self.check_automation()?;
            self.check_available(camera, kept.run.request.guide.as_ref())?;
            let paused = matches!(kept.run.stage, ExposureStage::Paused { .. });
            if single && !paused {
                return Err(rejected("Pause the run before stepping"));
            }
            if paused {
                self.not_lent(camera)?;
                self.check_camera_loops(&kept.run.request)?;
                self.local_routines(&kept.run.request)?;
                // the equipment may have changed since
                if kept.run.request.cloud_guard
                    && cloud::held(&self.rig, camera, kept.run.started_at_ms, (self.clock)())?
                {
                    self.rig.storage_clear(camera)?;
                    self.check_settings(&kept.run.request, true)?;
                } else {
                    self.run_checks(&kept.run.request).accept()?;
                }
                reconcile(&self.rig, &mut kept.run)
                    .map_err(|e| DeviceError::Storage(e.to_string()))?;
                if let Some(device) = self.rig.get(&camera.0)
                    && let Some(i) = kept.run.next_step()
                {
                    device.panel_ready(&kept.run.request.steps[i])?;
                }
            }
            kept.run.stage = ExposureStage::Running {};
            kept.wanted.send_replace(Wanted::Frames);
            if paused {
                kept.run.single = single;
                self.go_on(kept);
            }
            Ok(paused)
        })
    }

    /// Ends a run once the frame under way is done.
    pub fn end(&self, camera: &DeviceId) -> Result<ExposureRun, DeviceError> {
        self.change(camera, |kept| {
            // nobody works on a paused run
            self.check_available(camera, kept.run.request.guide.as_ref())?;
            let paused = matches!(kept.run.stage, ExposureStage::Paused { .. });
            if paused {
                reconcile(&self.rig, &mut kept.run)
                    .map_err(|e| DeviceError::Storage(e.to_string()))?;
                kept.run.policy_holds.clear();
                kept.run.focus_next = None;
                kept.run.action_next = None;
            }
            kept.run.stage = match paused {
                true => ExposureStage::Ended {},
                false => ExposureStage::Ending {},
            };
            kept.wanted.send_replace(Wanted::End);
            Ok(paused)
        })
    }

    /// Changes a run that has not ended, and publishes it. `change` returns
    /// whether the journal needs it too.
    fn change(
        &self,
        camera: &DeviceId,
        change: impl FnOnce(&mut Kept) -> Result<bool, DeviceError>,
    ) -> Result<ExposureRun, DeviceError> {
        let mut runs = lock(&self.runs);
        let kept = runs.get_mut(camera).filter(|k| !k.run.stage.ended());
        let kept = kept.ok_or_else(|| rejected(format!("{camera} has no run under way")))?;
        if change(kept)? {
            record(&self.rig, &kept.run);
        }
        publish(&self.rig, &kept.run);
        Ok(kept.run.clone())
    }

    /// Has a task take the run's frames.
    fn go_on(&self, kept: &mut Kept) {
        let camera = kept.run.request.camera.clone();
        let mount = self.rig.behind(&camera, DeviceClass::Mount);
        kept.run.requires_tracking |= mount.is_some_and(|m| tracks(m) == Some(true));
        let mut ops = Operations::new(
            self.tools(),
            camera.clone(),
            self.turns.next(&camera),
            None,
            kept.wanted.subscribe(),
            kept.run.requires_tracking,
        );
        ops.enlisted = needs_the_sky(&kept.run.request).then(|| self.safety.enlist());
        let clock = self.clock.clone();
        let worker = Worker {
            clouds: cloud::Watch::new(
                kept.run.request.cloud_guard,
                kept.run.started_at_ms,
                move || clock(),
            ),
            drift: drift::Drift::new(ops.camera().saved_solves()),
            cutoff: limits::Cutoff {
                clock: self.clock.clone(),
                deadline: kept.run.deadline.clone(),
            },
            alarm: kept.wanted.clone(),
            ops,
            tuning: None,
            panel_stops: self
                .rig
                .behind(&camera, DeviceClass::CoverCalibrator)
                .map(|d| d.stops()),
            rig: self.rig.clone(),
            runs: self.runs.clone(),
            waits: self.waits.clone(),
            closing: self.closing.subscribe(),
            camera,
        };
        let (rig, runs, camera) = (self.rig.clone(), self.runs.clone(), worker.camera.clone());
        let task = tokio::spawn(worker.go());
        // a run that crashed must not seem to go on
        tokio::spawn(async move {
            if let Err(e) = task.await {
                tracing::error!(error = %e, "an exposure run crashed");
                if let Some(kept) = lock(&runs).get_mut(&camera) {
                    kept.light_started = false;
                    kept.run.single = false;
                    kept.run.stage = paused("The run crashed");
                    record(&rig, &kept.run);
                    publish(&rig, &kept.run);
                }
            }
        });
    }

    fn check_settings(
        &self,
        request: &ExposureRequest,
        parked_wait: bool,
    ) -> Result<(), DeviceError> {
        limits::check(&self.rig, request)?;
        if request.cloud_guard && (request.center_on.is_none() || self.rig.site().is_none()) {
            return Err(rejected("Choose a target and set the site for cloud holds"));
        }
        let ExposureRequest {
            camera,
            steps,
            rounds,
            center_on,
            guide,
            flip,
            cooling,
            limits: _,
            cloud_guard: _,
            mount_dither,
        } = request;
        let known = self.rig.get(&camera.0);
        if known.is_none_or(|c| c.info().class != DeviceClass::Camera) {
            return Err(rejected(format!("The rig has no camera {camera}")));
        }
        if self.rig.images().is_none() {
            return Err(rejected("This rig has no folder to save frames in"));
        }
        self.check_cooling(camera, *cooling)?;
        if steps.is_empty() || steps.len() > MOST_STEPS {
            return Err(rejected(format!("A run has 1 to {MOST_STEPS} steps")));
        }
        for step in steps {
            flats::check(&self.rig, camera, step)?;
            if !(step.seconds > 0.0 && step.seconds <= LONGEST) {
                return Err(rejected(format!("An exposure takes up to {LONGEST} s")));
            }
            if step.image_type == ImageType::Focus {
                return Err(rejected("Frames to focus on are autofocus's to take"));
            }
            if let Some(settings) = step.settings {
                let Some(capture_types::DeviceState::Camera(state)) =
                    known.as_ref().and_then(|c| c.snapshot().state)
                else {
                    return Err(rejected("Connect the camera to verify step settings"));
                };
                state.readout(settings).map_err(rejected)?;
            }
            if step.count == 0 {
                return Err(rejected("Each step needs at least one frame"));
            }
            if let Some(filter) = &step.filter {
                self.rig.filter_slot(camera, filter)?;
            }
        }
        if let Some(on) = center_on {
            if parked_wait {
                self.pointing.check_target(&centering(camera, on))?;
            } else {
                self.pointing.check(&centering(camera, on))?;
            }
            if on.angle.is_some() && self.rig.behind(camera, DeviceClass::Rotator).is_none() {
                return Err(rejected(
                    "Use Mount for manual rotation or connect a rotator",
                ));
            }
        }
        if let Some(flip) = flip {
            if center_on.is_none() {
                return Err(rejected(
                    "A run that flips the mount needs a target to go back to",
                ));
            }
            self.check_flip(camera, flip)?;
        }
        if let Some(settings) = mount_dither {
            if !steps.iter().any(|step| step.image_type == ImageType::Light) {
                return Err(rejected("Dithering needs lights"));
            }
            self.check_mount_dither(
                camera,
                *settings,
                guide.is_some(),
                parked_wait || center_on.is_some(),
            )?;
        }
        if let Some(guide) = guide {
            self.check_field_guiding(camera, guide, center_on.as_ref())?;
        }
        if *rounds == 0 || request.frames() > MOST_FRAMES {
            return Err(rejected(format!("A run has 1 to {MOST_FRAMES} frames")));
        }
        Ok(())
    }

    /// Whether `camera`'s mount can be flipped so.
    pub fn check_flip(&self, camera: &DeviceId, flip: &MeridianFlip) -> Result<(), DeviceError> {
        if flip.refocus {
            self.focus
                .validate(&rehearsal::sweep(&self.focus, camera)?)?;
        }
        if !(0.0..=FURTHEST_FLIP).contains(&flip.at_minutes) {
            return Err(rejected(format!(
                "The mount can flip up to {FURTHEST_FLIP} minutes after the meridian"
            )));
        }
        if !(-FURTHEST_FLIP..=flip.at_minutes).contains(&flip.track_until()) {
            return Err(rejected(format!(
                "Tracking can stop from {FURTHEST_FLIP} minutes before the meridian until \
                 the flip"
            )));
        }
        let mount = self.rig.behind(camera, DeviceClass::Mount);
        if mount
            .and_then(mount_state)
            .is_none_or(|m| m.sidereal_zero_ms.is_none())
        {
            return Err(rejected(
                "Nobody knows when the mount's targets cross the meridian: it has no site",
            ));
        }
        Ok(())
    }

    /// Whether `camera`'s lights can be guided so.
    pub fn check_guiding(&self, camera: &DeviceId, guide: &RunGuiding) -> Result<(), DeviceError> {
        self.check_field_guiding(camera, guide, None)
    }

    fn check_field_guiding(
        &self,
        camera: &DeviceId,
        guide: &RunGuiding,
        on: Option<&CenterOn>,
    ) -> Result<(), DeviceError> {
        let (guided_by, mount) = self.guider.check(&guide.settings)?;
        if guide.follow_target {
            let on = on
                .filter(|on| on.motion.is_some())
                .ok_or_else(|| rejected("Choose a moving target in a local run"))?;
            let at = capture_device::frame::now_ms();
            self.pointing.position_at(on, at)?;
            let table = self
                .pointing
                .ephemeris(on)?
                .ok_or_else(|| rejected("Refresh target positions"))?;
            capture_guide::guide_motion(&table, &guide.settings, at)?;
        }
        if let Some(loss) = guide.loss
            && (!(0.0..=3600.).contains(&loss.after_seconds) || loss.retries > 5)
        {
            return Err(rejected("Allow 0–3600 seconds and up to 5 guide retries"));
        }
        if guided_by.id() == camera {
            return Err(rejected("The run's own camera cannot guide it"));
        }
        let own = self.rig.behind(camera, DeviceClass::Mount);
        if own.is_none_or(|own| own.id() != mount.id()) {
            return Err(rejected(format!(
                "{} is not on {camera}'s mount",
                guided_by.id()
            )));
        }
        if let Some(dither) = &guide.dither {
            Guider::check_dither(dither.pixels)?;
            if dither.every == 0 {
                return Err(rejected("Dithering is after every so many lights"));
            }
        }
        Ok(())
    }
}

fn has_dither(request: &ExposureRequest) -> bool {
    request.mount_dither.is_some() || request.guide.as_ref().is_some_and(|g| g.dither.is_some())
}

fn needs_the_sky(request: &ExposureRequest) -> bool {
    let light =
        |step: &ExposureStep| step.image_type == ImageType::Light || step.auto_flat.is_some();
    request.steps.iter().any(light)
}

fn publish(rig: &Rig, run: &ExposureRun) {
    rig.bus().publish(EventKind::ExposureRun {
        run: Box::new(run.clone()),
    });
}

fn record(rig: &Rig, run: &ExposureRun) {
    let record = JournalRecord::ExposureRun {
        run: Box::new(run.clone()),
    };
    if let Err(e) = rig.record(record) {
        tracing::error!(error = %e, "journal");
    }
}

fn paused(reason: impl Into<String>) -> ExposureStage {
    ExposureStage::Paused {
        reason: Some(reason.into()),
    }
}

fn count(run: &ExposureRun) -> u64 {
    run.taken.iter().map(|&n| u64::from(n)).sum()
}

/// Count only a persisted sequence frame, including a late receipt.
fn saved(run: &mut ExposureRun, index: usize) {
    run.taken[index] += 1;
    if run.request.steps[index].image_type == ImageType::Light
        && let Some(n) = &mut run.lights_since_dither
    {
        *n = n.saturating_add(1);
    }
}

/// A frame can finish before the run's next checkpoint or after its
/// timeout. Only advance over contiguous receipts from this run.
fn reconcile(rig: &Rig, run: &mut ExposureRun) -> Result<(), StoreError> {
    let mut total = count(run);
    for position in rig
        .journal()
        .saved_positions(&run.request.camera, run.started_at_ms, total)?
    {
        if position != total + 1 {
            break;
        }
        let Some(index) = run.next_step() else { break };
        saved(run, index);
        total = position;
    }
    Ok(())
}

/// Each camera's last run in the journal.
fn last_runs(rig: &Rig) -> Result<Runs, StoreError> {
    let mut runs = Runs::new();
    for entry in rig.journal().latest_exposure_runs()? {
        let JournalRecord::ExposureRun { run } = entry.record else {
            continue;
        };
        let mut run = *run;
        run.policy_holds.clear();
        run.single = false;
        if run.lights_since_dither.is_none() && has_dither(&run.request) {
            run.lights_since_dither = Some(0);
        }
        reconcile(rig, &mut run)?;
        if !run.stage.ended() && !matches!(run.stage, ExposureStage::Paused { .. }) {
            run.stage = paused("The daemon stopped during the run");
        }
        runs.entry(run.request.camera.clone()).or_insert(Kept {
            run,
            wanted: watch::Sender::new(Wanted::Pause),
            light_started: false,
        });
    }
    Ok(runs)
}

// Wait without holding equipment. Subscribe before checking the receipt
// so a fast writer cannot race the pause or an operator's retry.
fn follow_save(
    rig: Arc<Rig>,
    runs: Arc<Mutex<Runs>>,
    camera: DeviceId,
    mut closing: watch::Receiver<bool>,
) {
    let Some(stamp) = lock(&runs).get(&camera).map(|k| k.run.started_at_ms) else {
        return;
    };
    let mut events = rig.bus().subscribe(None).receiver;
    if rig.storage_clear(&camera).is_ok() {
        refresh_late(&rig, &runs, &camera, stamp);
        return;
    }
    tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = closing.wait_for(|closed|*closed) => return,
                event = events.recv() => match event {
                    Ok(event) if !matches!(event.kind, EventKind::Journal {..}) => continue,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
                    _ => {}
                }
            }
            if rig.storage_clear(&camera).is_ok() {
                refresh_late(&rig, &runs, &camera, stamp);
                return;
            }
        }
    });
}

fn refresh_late(rig: &Rig, runs: &Mutex<Runs>, camera: &DeviceId, stamp: u64) {
    let mut runs = lock(runs);
    let Some(kept) = runs.get_mut(camera) else {
        return;
    };
    let run = &mut kept.run;
    if run.started_at_ms != stamp
        || !matches!(
            run.stage,
            ExposureStage::Paused { .. } | ExposureStage::Ended { .. }
        )
    {
        return;
    }
    let before = count(run);
    if let Err(e) = reconcile(rig, run) {
        tracing::error!(error=%e,"checking delayed frame");
    } else if before != count(run) {
        if matches!(run.stage, ExposureStage::Paused { .. }) {
            run.stage = paused("Frame saved");
        }
        record(rig, run);
        publish(rig, run);
    }
}

/// What a run is to do beside its steps.
struct Plan {
    on: Option<CenterOn>,
    guide: Option<RunGuiding>,
    flip: Option<MeridianFlip>,
}

/// Takes one run's frames until it pauses or ends.
struct Worker {
    clouds: cloud::Watch,
    drift: drift::Drift,
    cutoff: limits::Cutoff,
    alarm: watch::Sender<Wanted>,
    ops: Operations,
    rig: Arc<Rig>,
    runs: Arc<Mutex<Runs>>,
    waits: Arc<[Duration]>,
    closing: watch::Receiver<bool>,
    camera: DeviceId,
    tuning: Option<flats::Tuning>,
    panel_stops: Option<u64>,
}

impl Worker {
    async fn go(mut self) {
        let mut closing = self.closing.clone();
        tokio::select! {
            biased;
            // left in the journal as it was, so a restart finds it paused
            _ = closing.wait_for(|closing| *closing) => {}
            () = async {
                let cutoff = self.cutoff.clone();
                let alarm = self.alarm.clone();
                let run = async {
                    let capture = self.take_all();
                    tokio::pin!(capture);
                    tokio::select! {
                        () = &mut capture => {}
                        () = cutoff.alarm() => {
                            alarm.send_if_modified(|wanted| {
                                if *wanted != Wanted::Frames { return false; }
                                *wanted = Wanted::End;
                                true
                            });
                            capture.await;
                        }
                    }
                };
                run.await;
                self.ops.enlisted = None;
                self.ops.stop_guiding().await;
                let Plan { on, flip, .. } = self.plan();
                if let Some((on, flip)) = on.zip(flip) {
                    self.ops.watch_meridian(&on, &flip).await;
                }
            } => {}
        }
    }

    async fn session_hook(&mut self, hook: capture_types::RoutineHook) -> Result<(), DeviceError> {
        let stamp = lock(&self.runs)[&self.camera].run.started_at_ms;
        let holds = self.policy_holds();
        self.ops.hook(hook, stamp, &holds).await.map(drop)
    }

    async fn take_all(&mut self) {
        use capture_types::RoutineHook;
        if let Err(e) = self.session_hook(RoutineHook::SessionStart).await {
            return self.pause(e.to_string());
        }
        let mut failures = 0;
        loop {
            if lock(&self.runs)[&self.camera].run.next_step().is_none() {
                match self.clouds.finish(&mut self.ops).await {
                    Err(Miss::Pause(reason)) => return self.pause(reason),
                    Err(Miss::Failed(e)) => return self.pause(e.to_string()),
                    Ok(()) => {
                        if let Err(e) = self.session_hook(RoutineHook::SessionEnd).await {
                            return self.pause(e.to_string());
                        }
                        self.next();
                        return;
                    }
                }
            }
            let Plan { guide, flip, .. } = self.plan();
            let recovery = cloud::Recovery {
                guide: guide.as_ref(),
                flip: flip.as_ref(),
                deadline: self.cutoff.deadline.as_ref().map(|d| d.at_ms),
            };
            let (runs, camera, rig) = (&self.runs, &self.camera, &self.rig);
            let tell = |cloud| {
                let mut runs = lock(runs);
                let kept = runs.get_mut(camera).unwrap();
                kept.run.cloud = cloud;
                publish(rig, &kept.run);
            };
            match self.clouds.service(&mut self.ops, recovery, tell).await {
                Ok(cloud::Status::Exhausted) => {
                    self.update(|kept| {
                        kept.light_started = false;
                        kept.run.single = false;
                        kept.run.stage = ExposureStage::Limited {
                            reason: "Cloud budget spent".into(),
                        };
                        kept.run.policy_holds.clear();
                        kept.run.focus_next = None;
                        kept.run.action_next = None;
                        true
                    });
                    return;
                }
                Ok(cloud::Status::Waiting) => {
                    failures = 0;
                    self.drift.centered();
                    self.reset_dither();
                    if self.ops.wanted() == Wanted::Frames && self.cutoff.reached(0.001).is_none() {
                        continue;
                    }
                }
                Ok(cloud::Status::Ready) => {}
                Err(Miss::Pause(why)) => return self.pause(why),
                Err(Miss::Failed(e)) => return self.pause(e.to_string()),
            }
            let Some((index, step)) = self.next() else {
                return;
            };
            let taken = self.take(&step).await;
            if matches!(&taken, Err(Miss::Pause(_)))
                && self.rig.storage_clear(&self.camera).is_err()
            {
                return self.pause("Save pending. Check the image folder".into());
            }
            if taken.is_err() && self.ops.overruled() {
                if step.image_type == ImageType::Light || step.auto_flat.is_some() {
                    let now = self.ops.safety().forbids();
                    let why = now.unwrap_or_else(|| "It was not safe for a while".into());
                    return self.pause(why);
                }
                match self.ops.recover().await {
                    Ok(()) => continue,
                    Err(Miss::Pause(reason)) => return self.pause(reason),
                    Err(Miss::Failed(e)) => return self.pause(e.to_string()),
                }
            }
            if matches!(taken, Err(Miss::Failed(_))) && self.clouds.failed_center(&mut self.ops) {
                continue;
            }
            match taken {
                Ok(true) => {
                    failures = 0;
                    self.taken(index);
                    // The receipt and updated count precede optional work.
                    // A failure here must never retry the light.
                    if step.image_type == ImageType::Light
                        && let Err(e) = self.session_hook(RoutineHook::AfterEachExposure).await
                    {
                        return self.pause(e.to_string());
                    }
                }
                Ok(false) => {}
                Err(Miss::Pause(reason)) => return self.pause(reason),
                Err(Miss::Failed(e)) => {
                    let Some(&wait) = self.waits.get(failures) else {
                        let times = failures + 1;
                        return self.pause(format!("{e}. That was failure {times} in a row"));
                    };
                    failures += 1;
                    tracing::warn!(camera = %self.camera, error = %e, "a frame failed");
                    match self.wait(wait, e.to_string()).await {
                        Ok(()) => {}
                        Err(Miss::Pause(reason)) => return self.pause(reason),
                        Err(Miss::Failed(e)) => return self.pause(e.to_string()),
                    }
                }
            }
        }
    }

    /// Changes the run, unless a person ended it first.
    fn update(&self, change: impl FnOnce(&mut Kept) -> bool) {
        let mut runs = lock(&self.runs);
        let kept = runs.get_mut(&self.camera).expect("a run is never removed");
        if change(kept) {
            kept.run.requires_tracking |= self.ops.tracked;
            record(&self.rig, &kept.run);
        }
        publish(&self.rig, &kept.run);
    }

    fn pause(&self, reason: String) {
        tracing::warn!(camera = %self.camera, reason, "the exposure run paused");
        self.update(|kept| {
            kept.light_started = false;
            kept.run.single = false;
            if let Err(e) = reconcile(&self.rig, &mut kept.run) {
                tracing::error!(error=%e,"checking delayed frame");
            }
            kept.run.stage = match *kept.wanted.borrow() {
                Wanted::End => ExposureStage::Ended {},
                _ => paused(reason),
            };
            if kept.run.stage.ended() {
                kept.run.policy_holds.clear();
                kept.run.focus_next = None;
                kept.run.action_next = None;
            }
            true
        });
        follow_save(
            self.rig.clone(),
            self.runs.clone(),
            self.camera.clone(),
            self.closing.clone(),
        );
    }

    fn taken(&self, index: usize) {
        self.update(|kept| {
            kept.light_started = false;
            saved(&mut kept.run, index);
            if kept.run.single && kept.run.next_step().is_some() {
                // Don't undo an operator's End or a deadline alarm.
                kept.wanted.send_if_modified(|wanted| {
                    if *wanted != Wanted::Frames {
                        return false;
                    }
                    *wanted = Wanted::Pause;
                    true
                });
            }
            true
        });
    }

    /// The next frame's step. None once the run is to stop here, and says
    /// so in its stage.
    fn next(&mut self) -> Option<(usize, ExposureStep)> {
        let mut runs = lock(&self.runs);
        let kept = runs.get_mut(&self.camera)?;
        kept.light_started = false;
        // seen under the lock that changes it, so none is missed
        let wanted = *self.ops.wanted.borrow_and_update();
        let next = kept.run.next_step().map(|i| {
            let mut step = kept.run.request.steps[i].clone();
            flats::Tuning::adjust(&mut self.tuning, i, &mut step);
            (i, step)
        });
        let limit = next
            .as_ref()
            .and_then(|(_, step)| self.cutoff.reached(step.seconds));
        let stage = match (next, wanted, limit) {
            (None, _, _) => ExposureStage::Done {},
            (_, _, Some(stage)) => stage,
            (_, Wanted::End, _) => ExposureStage::Ended {},
            (_, Wanted::Pause | Wanted::Interrupt, _) => ExposureStage::Paused { reason: None },
            (Some(next), Wanted::Frames, None) => {
                if kept.run.stage != (ExposureStage::Running {}) {
                    kept.run.stage = ExposureStage::Running {};
                    publish(&self.rig, &kept.run);
                }
                return Some(next);
            }
        };
        tracing::info!(camera = %self.camera, ?stage, "exposure run");
        if stage.ended() {
            kept.run.cloud = None;
            kept.run.policy_holds.clear();
            kept.run.focus_next = None;
            kept.run.action_next = None;
        }
        kept.run.single = false;
        kept.run.stage = stage;
        record(&self.rig, &kept.run);
        publish(&self.rig, &kept.run);
        None
    }

    /// Waits before another try. A person's wish or an abort ends the wait.
    async fn wait(&mut self, wait: Duration, reason: String) -> Result<(), Miss> {
        let at_ms = now_ms() + u64::try_from(wait.as_millis()).unwrap_or(u64::MAX);
        self.update(|kept| {
            kept.light_started = false;
            // the next look finds what else is wanted
            if *kept.wanted.borrow() == Wanted::Frames {
                kept.run.stage = ExposureStage::Retrying { reason, at_ms };
            }
            false
        });
        self.ops.wait(wait).await
    }

    fn policy_holds(&self) -> Vec<capture_types::PolicyHold> {
        lock(&self.runs)[&self.camera].run.policy_holds.clone()
    }

    fn drift_due(&mut self, on: &CenterOn) -> bool {
        self.drift.correction_due(&self.rig, on)
            && !capture_types::RunPolicy::Drift
                .paused(&self.policy_holds(), capture_device::frame::now_ms())
    }

    /// Consume the request and publish the active stage in one turn.
    /// A scheduled dither and a button press at the same boundary share a move.
    fn begin_dither(&self, every: Option<u32>) -> Option<bool> {
        let mut runs = lock(&self.runs);
        let kept = runs.get_mut(&self.camera).expect("a run is never removed");
        let manual = !kept.light_started && kept.run.action_next == Some(RunAction::Dither);
        let due = every.is_some_and(|n| kept.run.lights_since_dither.unwrap_or(0) >= n)
            && !capture_types::RunPolicy::Dither
                .paused(&kept.run.policy_holds, capture_device::frame::now_ms());
        if *kept.wanted.borrow() != Wanted::Frames || !(manual || due) {
            return None;
        }
        kept.run.stage = ExposureStage::Dithering {};
        if manual {
            kept.run.action_next = None;
            record(&self.rig, &kept.run);
        }
        publish(&self.rig, &kept.run);
        Some(manual)
    }

    fn reset_dither(&self) {
        self.update(|kept| {
            if matches!(kept.run.stage, ExposureStage::Dithering {}) {
                kept.run.stage = ExposureStage::Running {};
            }
            kept.run
                .lights_since_dither
                .as_mut()
                .is_some_and(|count| std::mem::take(count) != 0)
        });
    }

    fn action(&self) -> Option<RunAction> {
        let runs = lock(&self.runs);
        let kept = runs.get(&self.camera)?;
        (!kept.light_started)
            .then_some(kept.run.action_next)
            .flatten()
    }

    /// Take the action under the same lock as Pause and Remove. If an
    /// operator queued a different one, it still gets its turn.
    fn consume(&self, action: RunAction) -> bool {
        let mut runs = lock(&self.runs);
        let kept = runs.get_mut(&self.camera).expect("a run is never removed");
        if kept.light_started
            || *kept.wanted.borrow() != Wanted::Frames
            || kept.run.action_next != Some(action)
        {
            return false;
        }
        kept.run.action_next = None;
        record(&self.rig, &kept.run);
        publish(&self.rig, &kept.run);
        true
    }

    /// Pick up a request once, after the filter is in place. Further
    /// requests belong to the following light, even if a flip takes time.
    fn begin_light(&self) -> Option<Option<AutofocusRequest>> {
        let mut runs = lock(&self.runs);
        let kept = runs.get_mut(&self.camera)?;
        if kept.light_started {
            return Some(None);
        }
        // A late queue request during guiding or filter selection gets
        // another pass through preparation before the shutter opens.
        if *kept.wanted.borrow() != Wanted::Frames || kept.run.action_next.is_some() {
            return None;
        }
        kept.light_started = true;
        let request = kept.run.focus_next.take();
        if request.is_some() {
            record(&self.rig, &kept.run);
            publish(&self.rig, &kept.run);
        }
        Some(request)
    }

    fn plan(&self) -> Plan {
        let runs = lock(&self.runs);
        let run = &runs.get(&self.camera).expect("a run is never removed").run;
        Plan {
            on: run.request.center_on.clone(),
            guide: run.request.guide.clone(),
            flip: run.request.flip.clone(),
        }
    }

    /// Gets everything ready for a light. `false` if a person wants
    /// something else meanwhile.
    async fn prepare(&mut self, step: &ExposureStep) -> Result<bool, Miss> {
        let Plan { on, guide, flip } = self.plan();
        if let Some(active) = self.ops.guider.latest().filter(|g| !g.stage.ended())
            && self.ops.guided != Some(active.started_at_ms)
            && self.rig.uses(&self.camera, &active.mount)
            && (active.motion.is_some() || guide.as_ref().is_some_and(|g| g.follow_target))
        {
            return Err(Miss::Pause("Stop guiding before changing targets".into()));
        }
        let flip = on.as_ref().zip(flip.as_ref());
        let mut centred = false;
        let mut followed = false;
        loop {
            let mut due = false;
            if let Some((on, flip)) = flip {
                let (rig, runs, camera) = (&self.rig, &self.runs, &self.camera);
                let tell = |at_ms: Option<u64>| awaits_flip(rig, runs, camera, at_ms);
                let requested = self.action() == Some(RunAction::Flip);
                let ready = self
                    .ops
                    .wait_for_flip(on, flip, step.seconds, requested, &tell);
                match ready.await? {
                    Some(flips) => due = flips,
                    None => return Ok(false),
                }
            }
            let there = on.is_none() || self.ops.centered();
            if there && !due && self.ops.stalled() {
                return Err(Miss::Pause("The mount no longer tracks".into()));
            }
            if self.ops.wanted() != Wanted::Frames || self.cutoff.reached(step.seconds).is_some() {
                return Ok(false);
            }
            self.safe()?;
            let manual =
                self.consume(RunAction::Recenter) || (due && self.consume(RunAction::Flip));
            let current = self.refreshed(on.as_ref())?;
            let drift = current.as_ref().is_some_and(|on| self.drift_due(on));
            let moved = current.as_ref().is_some_and(|on| self.left_field(on));
            if let Some(on) = &current
                && (manual || drift || due || moved || !centred && self.ops.astray())
            {
                if moved && centred {
                    if followed {
                        return Err(Miss::Pause(
                            "Target moved during setup. Check exposure and tolerance".into(),
                        ));
                    }
                    followed = true;
                }
                let result = self.ops.center(on, flip.map(|(_, flip)| flip)).await;
                if (manual || drift)
                    && let Err(Miss::Failed(e)) = &result
                {
                    return Err(Miss::Pause(e.to_string()));
                }
                result?;
                self.drift.centered();
                centred = true;
                // a person may have paused it meanwhile
                if self.ops.wanted() != Wanted::Frames {
                    return Ok(false);
                }
            }
            let mount_dither = lock(&self.runs)[&self.camera].run.request.mount_dither;
            if let Some(settings) = mount_dither
                && self.begin_dither(Some(settings.every)).is_some()
            {
                if !self.ops.mount_dither(settings).await? {
                    return Ok(false);
                }
                self.reset_dither();
                if self.ops.wanted() != Wanted::Frames {
                    return Ok(false);
                }
            }
            if let Some(guide) = &guide {
                if !self.ops.guide_field(guide, on.as_ref()).await? {
                    return Ok(false);
                }
                if self.ops.wanted() != Wanted::Frames {
                    return Ok(false);
                }
                self.safe()?;
                if let Some(manual) = self.begin_dither(guide.dither.as_ref().map(|d| d.every)) {
                    let pixels = guide.dither.as_ref().map_or(5.0, |d| d.pixels);
                    let result = self.ops.dither(pixels).await;
                    if manual && let Err(Miss::Failed(e)) = &result {
                        return Err(Miss::Pause(e.to_string()));
                    }
                    let settled = result?;
                    if !settled {
                        return Ok(false);
                    }
                    self.reset_dither();
                    if self.ops.wanted() != Wanted::Frames {
                        return Ok(false);
                    }
                }
            }
            if let Some(filter) = &step.filter {
                self.ops.select_filter(filter).await?;
            }
            self.safe()?;
            let Some(focus) = self.begin_light() else {
                return Ok(false);
            };
            if let Some(request) = focus {
                self.ops.focus_once(request).await?;
            } else if self.ops.wanted() == Wanted::Frames {
                self.ops.focus(&self.policy_holds()).await?;
            }
            // A pause or end during a sweep must not start another exposure.
            if self.ops.wanted() != Wanted::Frames {
                return Ok(false);
            }
            // A solve may have arrived while we focused or settled.
            if self
                .refreshed(on.as_ref())?
                .as_ref()
                .is_some_and(|on| self.left_field(on) || self.drift_due(on))
            {
                continue;
            }
            let Some((on, flip)) = flip else {
                return Ok(true);
            };
            // all of that takes its time, and so does autofocus
            if self.ops.fits(on, flip, step.seconds)? {
                return Ok(true);
            }
        }
    }

    /// Fails if no light is to be taken now.
    fn safe(&self) -> Result<(), Miss> {
        match self.ops.safety().forbids() {
            Some(why) => Err(Miss::Pause(why)),
            None => Ok(()),
        }
    }

    /// Takes one frame. `false` if a person wanted something else before it
    /// began.
    async fn take(&mut self, step: &ExposureStep) -> Result<bool, Miss> {
        let position = {
            let runs = lock(&self.runs);
            let run = &runs[&self.camera].run;
            (run.started_at_ms, count(run) + 1)
        };
        // Use the existing failure budget for temporary disk errors. Retry
        // the original pixels before focusing, dithering or opening a shutter.
        if let Some(frame) = self.ops.camera().frame()
            && frame.summary.run_frame == Some(position)
            && let Some(issued) = frame.summary.retry_save
        {
            if !self.ops.free().await? || self.ops.wanted() != Wanted::Frames {
                return Ok(false);
            }
            let listener = self.clouds.listen(&self.ops);
            let saved = self
                .ops
                .camera()
                .command_with_frame(
                    capture_types::DeviceCommand::RetrySave { issued },
                    self.ops.stops,
                )
                .await?
                .ok_or_else(|| Miss::Pause("Missing save receipt".into()))?;
            if step.image_type == ImageType::Light {
                if let Some(on) = self.plan().on {
                    self.clouds.saved(&self.ops, &on, &saved, listener).await;
                }
                self.drift.captured(&saved);
            }
            return Ok(true);
        }
        if step.auto_flat.is_some() {
            self.ops.stop_guiding().await;
            if self.ops.guider.latest().is_some_and(|g| !g.stage.ended()) {
                return Err(Miss::Pause("Stop guiding for automatic flats".into()));
            }
        }
        if !self.ops.free().await? || self.cutoff.reached(step.seconds).is_some() {
            return Ok(false);
        }
        let light = step.image_type == ImageType::Light;
        if step.auto_flat.is_some() {
            self.safe()?;
        }
        let cooling = lock(&self.runs)[&self.camera].run.request.cooling;
        if let Some(policy) = cooling {
            if light {
                self.safe()?;
            }
            let (runs, camera, rig) = (&self.runs, &self.camera, &self.rig);
            let tell = |until_ms| {
                let mut runs = lock(runs);
                let kept = runs.get_mut(camera).unwrap();
                if *kept.wanted.borrow() == Wanted::Frames {
                    kept.run.stage = ExposureStage::Cooling { until_ms };
                    publish(rig, &kept.run);
                }
            };
            if !self.ops.cool(policy, tell).await? || self.cutoff.reached(step.seconds).is_some() {
                return Ok(false);
            }
            let mut runs = lock(runs);
            let kept = runs.get_mut(camera).unwrap();
            if matches!(kept.run.stage, ExposureStage::Cooling { .. }) {
                kept.run.stage = ExposureStage::Running {};
                publish(rig, &kept.run);
            }
        }
        if light {
            self.safe()?;
            if !self.prepare(step).await? {
                return Ok(false);
            }
            // all of that takes its time
            self.safe()?;
        } else if let Some(filter) = &step.filter {
            self.ops.select_filter(filter).await?;
        }
        if self.ops.wanted() != Wanted::Frames || self.cutoff.reached(step.seconds).is_some() {
            return Ok(false);
        }
        if light {
            self.ops
                .camera()
                .may(&capture_types::DeviceCommand::look(step.seconds))
                .map_err(|e| Miss::Pause(e.to_string()))?;
        }
        if !self.ops.temperature_ready(cooling) {
            return Ok(false);
        }
        let target = self.plan().on.filter(|_| light);
        if let Some(config) = step.auto_flat {
            return self.flat(step, config, position).await;
        }
        let metadata = Some(capture_device::Metadata {
            run_frame: Some(position),
            moving: self.moving_field(target.as_ref())?,
            target: target
                .as_ref()
                .map(|on| (on.ra_hours * 15., on.dec_degrees)),
            ..Default::default()
        });
        let listener = self.clouds.listen(&self.ops);
        let object = target.as_ref().and_then(|on| on.name.clone());
        let holds = self.policy_holds();
        let taken = self.ops.expose(
            step.seconds,
            step.image_type,
            object,
            metadata,
            step.settings,
            &holds,
        );
        let Some(frame) = taken.await? else {
            return Ok(false);
        };
        if light {
            if let Some(on) = target.as_ref() {
                self.clouds.saved(&self.ops, on, &frame, listener).await;
            }
            self.drift.captured(&frame);
        }
        Ok(true)
    }
}

/// Says when the flip a run waits for is due, or that it goes on.
fn awaits_flip(rig: &Rig, runs: &Mutex<Runs>, camera: &DeviceId, at_ms: Option<u64>) {
    let mut runs = lock(runs);
    let kept = runs.get_mut(camera).expect("a run is never removed");
    match at_ms {
        // the next look finds what else is wanted
        Some(at_ms) if *kept.wanted.borrow() == Wanted::Frames => {
            kept.run.stage = ExposureStage::AwaitingFlip { at_ms };
        }
        None if matches!(kept.run.stage, ExposureStage::AwaitingFlip { .. }) => {
            kept.run.stage = ExposureStage::Running {};
        }
        _ => {}
    }
    publish(rig, &kept.run);
}
