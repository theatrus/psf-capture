//! Exposure runs: a list of frames that the daemon takes by itself.
//!
//! A run goes on without a client. Each frame is an ordinary exposure, so
//! a light has its camera focused first when that is due, and a frame
//! counts once it is on the disk. What fails is tried again a few times,
//! with longer waits, and then the run pauses for a person.
//!
//! A run holds no device. Between two of its frames anyone may use the
//! equipment, and the run waits until they are done. An abort pauses it,
//! since whoever sent that wants the equipment still.
//!
//! Every frame and every pause goes in the journal. A run that the daemon
//! did not live to finish comes back paused: nothing starts to expose
//! because a computer did.

use capture_device::{DeviceError, DeviceHandle, Rig, frame::now_ms};
use capture_focus::Autofocus;
use capture_store::StoreError;
use capture_types::{
    Connection, DeviceClass, DeviceCommand, DeviceId, DeviceState, EventKind, ExposureRequest,
    ExposureRun, ExposureStage, ExposureStep, ImageType, JournalRecord,
};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;
use tokio::sync::watch;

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
/// How many entries are read back, to find each camera's last run.
const PAST: usize = 2_000;

/// What a person wants of a run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Wanted {
    Frames,
    Pause,
    End,
}

struct Kept {
    run: ExposureRun,
    /// Sent anew also when it does not change, which ends a wait.
    wanted: watch::Sender<Wanted>,
    /// Whether the mount tracked as the run was started or resumed. It
    /// stays so: a run is not resumed onto a mount that stands still.
    tracked: bool,
}

type Runs = BTreeMap<DeviceId, Kept>;

/// The rig's exposure runs, one for each camera.
pub struct ExposureRuns {
    rig: Arc<Rig>,
    focus: Arc<Autofocus>,
    runs: Arc<Mutex<Runs>>,
    waits: Arc<[Duration]>,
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
    pub fn new(rig: Arc<Rig>, focus: Arc<Autofocus>) -> Self {
        Self::with_waits(rig, focus, &WAITS)
    }

    /// With other waits after failures, for tests.
    pub fn with_waits(rig: Arc<Rig>, focus: Arc<Autofocus>, waits: &[Duration]) -> Self {
        let runs = last_runs(&rig).unwrap_or_else(|e| {
            tracing::warn!(error = %e, "the past exposure runs cannot be read");
            Runs::new()
        });
        Self {
            rig,
            focus,
            runs: Arc::new(Mutex::new(runs)),
            waits: waits.into(),
            closing: watch::Sender::new(false),
        }
    }

    /// Each camera's run: the one under way, or the last one.
    pub fn latest(&self) -> Vec<ExposureRun> {
        lock(&self.runs).values().map(|k| k.run.clone()).collect()
    }

    /// Has the runs start nothing more, as the daemon stops.
    pub fn close(&self) {
        self.closing.send_replace(true);
    }

    /// Starts a run and returns at once; the rig's bus carries its
    /// progress. Must be called inside a Tokio runtime.
    pub fn start(&self, request: ExposureRequest) -> Result<ExposureRun, DeviceError> {
        self.check(&request)?;
        let mut runs = lock(&self.runs);
        let camera = request.camera.clone();
        if runs.get(&camera).is_some_and(|k| !k.run.stage.ended()) {
            return Err(rejected(format!(
                "{camera} already has a run. End that one first"
            )));
        }
        let run = ExposureRun {
            started_at_ms: now_ms(),
            taken: vec![0; request.steps.len()],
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
            tracked: false,
        };
        self.go_on(&mut kept);
        runs.insert(camera, kept);
        publish(&self.rig, &run);
        Ok(run)
    }

    /// Pauses a run once the frame under way is done.
    pub fn pause(&self, camera: &DeviceId) -> Result<ExposureRun, DeviceError> {
        self.change(camera, |kept| match kept.run.stage {
            ExposureStage::Paused { .. } => Err(rejected("The run is paused already")),
            _ => {
                kept.run.stage = ExposureStage::Pausing {};
                kept.wanted.send_replace(Wanted::Pause);
                Ok(false)
            }
        })
    }

    /// Goes on with a run that is paused, or is about to be. One that waits
    /// to try again does so now.
    pub fn resume(&self, camera: &DeviceId) -> Result<ExposureRun, DeviceError> {
        self.change(camera, |kept| {
            let paused = matches!(kept.run.stage, ExposureStage::Paused { .. });
            if paused {
                // the equipment may have changed since
                self.check(&kept.run.request)?;
            }
            kept.run.stage = ExposureStage::Running {};
            kept.wanted.send_replace(Wanted::Frames);
            if paused {
                self.go_on(kept);
            }
            Ok(paused)
        })
    }

    /// Ends a run once the frame under way is done.
    pub fn end(&self, camera: &DeviceId) -> Result<ExposureRun, DeviceError> {
        self.change(camera, |kept| {
            // nobody works on a paused run
            let paused = matches!(kept.run.stage, ExposureStage::Paused { .. });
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
        let mount = behind(&self.rig, &camera, DeviceClass::Mount);
        kept.tracked |= mount.is_some_and(|m| tracks(m) == Some(true));
        let worker = Worker {
            stops: self.rig.get(&camera.0).map_or(0, DeviceHandle::stops),
            tracked: kept.tracked,
            rig: self.rig.clone(),
            focus: self.focus.clone(),
            runs: self.runs.clone(),
            waits: self.waits.clone(),
            wanted: kept.wanted.subscribe(),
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
                    kept.run.stage = paused("The run crashed");
                    record(&rig, &kept.run);
                    publish(&rig, &kept.run);
                }
            }
        });
    }

    fn check(&self, request: &ExposureRequest) -> Result<(), DeviceError> {
        let ExposureRequest {
            camera,
            steps,
            rounds,
        } = request;
        let known = self.rig.get(&camera.0);
        if known.is_none_or(|c| c.info().class != DeviceClass::Camera) {
            return Err(rejected(format!("The rig has no camera {camera}")));
        }
        if self.rig.images().is_none() {
            return Err(rejected("This rig has no folder to save frames in"));
        }
        if steps.is_empty() || steps.len() > MOST_STEPS {
            return Err(rejected(format!("A run has 1 to {MOST_STEPS} steps")));
        }
        for step in steps {
            if !(step.seconds > 0.0 && step.seconds <= LONGEST) {
                return Err(rejected(format!("An exposure takes up to {LONGEST} s")));
            }
            if step.image_type == ImageType::Focus {
                return Err(rejected("Frames to focus on are autofocus's to take"));
            }
            if step.count == 0 {
                return Err(rejected("Each step needs at least one frame"));
            }
            if let Some(filter) = &step.filter {
                slot(&self.rig, camera, filter)?;
            }
        }
        if *rounds == 0 || request.frames() > MOST_FRAMES {
            return Err(rejected(format!("A run has 1 to {MOST_FRAMES} frames")));
        }
        Ok(())
    }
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

/// Each camera's last run in the journal.
fn last_runs(rig: &Rig) -> Result<Runs, StoreError> {
    let mut runs = Runs::new();
    for entry in rig.journal().recent_of("exposure_run", PAST)? {
        let JournalRecord::ExposureRun { run } = entry.record else {
            continue;
        };
        let mut run = *run;
        if !run.stage.ended() && !matches!(run.stage, ExposureStage::Paused { .. }) {
            run.stage = paused("The daemon stopped during the run");
        }
        // the newest comes first
        runs.entry(run.request.camera.clone()).or_insert(Kept {
            run,
            wanted: watch::Sender::new(Wanted::Pause),
            tracked: false,
        });
    }
    Ok(runs)
}

/// The device of a class that a camera looks through.
fn behind<'a>(rig: &'a Rig, camera: &DeviceId, class: DeviceClass) -> Option<&'a DeviceHandle> {
    let path = rig.light_path(camera);
    path.into_iter().find(|d| d.info().class == class)
}

/// Where a filter is: its wheel, its slot, and whether that is in the light
/// path now.
fn slot<'a>(
    rig: &'a Rig,
    camera: &DeviceId,
    filter: &str,
) -> Result<(&'a DeviceHandle, u32, bool), DeviceError> {
    let wheel = behind(rig, camera, DeviceClass::FilterWheel)
        .ok_or_else(|| rejected(format!("{camera} has no filter wheel")))?;
    let Some(DeviceState::FilterWheel(state)) = wheel.snapshot().state else {
        return Err(DeviceError::Lost(
            "The filter wheel has not said which filters it has".into(),
        ));
    };
    let slot = state.slots.iter().position(|name| name == filter);
    let slot = slot.and_then(|slot| u32::try_from(slot).ok());
    let slot = slot.ok_or_else(|| rejected(format!("The filter wheel has no filter {filter}")))?;
    Ok((wheel, slot, state.current == Some(slot)))
}

/// Whether a mount tracks. None if it cannot be asked.
fn tracks(mount: &DeviceHandle) -> Option<bool> {
    let now = mount.snapshot();
    match now.state {
        Some(DeviceState::Mount(m)) if now.connection == Connection::Connected => Some(m.tracking),
        _ => None,
    }
}

/// Why a frame was not taken.
enum Miss {
    /// Another try may help.
    Failed(DeviceError),
    /// The run has to wait for a person.
    Pause(String),
}

impl From<DeviceError> for Miss {
    fn from(e: DeviceError) -> Self {
        match e {
            DeviceError::Aborted(_) => Self::Pause("Someone stopped the equipment".into()),
            e => Self::Failed(e),
        }
    }
}

/// Takes one run's frames until it pauses or ends.
struct Worker {
    rig: Arc<Rig>,
    focus: Arc<Autofocus>,
    runs: Arc<Mutex<Runs>>,
    waits: Arc<[Duration]>,
    wanted: watch::Receiver<Wanted>,
    closing: watch::Receiver<bool>,
    camera: DeviceId,
    /// The camera's aborts when the run was started or resumed.
    stops: u64,
    /// Whether the mount tracked then.
    tracked: bool,
}

impl Worker {
    async fn go(mut self) {
        let mut closing = self.closing.clone();
        tokio::select! {
            biased;
            // left in the journal as it was, so a restart finds it paused
            _ = closing.wait_for(|closing| *closing) => {}
            () = self.take_all() => {}
        }
    }

    async fn take_all(&mut self) {
        let mut failures = 0;
        while let Some((index, step)) = self.next() {
            match self.take(&step).await {
                Ok(true) => {
                    failures = 0;
                    self.taken(index);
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
                    if let Err(reason) = self.wait(wait, e.to_string()).await {
                        return self.pause(reason);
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
            record(&self.rig, &kept.run);
        }
        publish(&self.rig, &kept.run);
    }

    fn pause(&self, reason: String) {
        tracing::warn!(camera = %self.camera, reason, "the exposure run paused");
        self.update(|kept| {
            kept.run.stage = match *kept.wanted.borrow() {
                Wanted::End => ExposureStage::Ended {},
                _ => paused(reason),
            };
            true
        });
    }

    fn taken(&self, index: usize) {
        self.update(|kept| {
            kept.run.taken[index] += 1;
            true
        });
    }

    /// The next frame's step. None once the run is to stop here, and says
    /// so in its stage.
    fn next(&mut self) -> Option<(usize, ExposureStep)> {
        let mut runs = lock(&self.runs);
        let kept = runs.get_mut(&self.camera)?;
        // seen under the lock that changes it, so none is missed
        let wanted = *self.wanted.borrow_and_update();
        let next = kept.run.next_step();
        let stage = match (next, wanted) {
            (None, _) => ExposureStage::Done {},
            (_, Wanted::End) => ExposureStage::Ended {},
            (_, Wanted::Pause) => ExposureStage::Paused { reason: None },
            (Some(index), Wanted::Frames) => {
                if kept.run.stage != (ExposureStage::Running {}) {
                    kept.run.stage = ExposureStage::Running {};
                    publish(&self.rig, &kept.run);
                }
                return Some((index, kept.run.request.steps[index].clone()));
            }
        };
        tracing::info!(camera = %self.camera, ?stage, "exposure run");
        kept.run.stage = stage;
        record(&self.rig, &kept.run);
        publish(&self.rig, &kept.run);
        None
    }

    /// Waits before another try. A person's wish or an abort ends the wait;
    /// `Err` says why the run has to pause.
    async fn wait(&mut self, wait: Duration, reason: String) -> Result<(), String> {
        let at_ms = now_ms() + u64::try_from(wait.as_millis()).unwrap_or(u64::MAX);
        self.update(|kept| {
            // the next look finds what else is wanted
            if *kept.wanted.borrow() == Wanted::Frames {
                kept.run.stage = ExposureStage::Retrying { reason, at_ms };
            }
            false
        });
        let camera = self.rig.get(&self.camera.0).expect("checked at the start");
        tokio::select! {
            () = tokio::time::sleep(wait) => Ok(()),
            _ = self.wanted.changed() => Ok(()),
            () = camera.stopped(self.stops) => Err("Someone stopped the equipment".into()),
        }
    }

    /// Takes one frame. `false` if a person wanted something else before it
    /// began.
    async fn take(&mut self, step: &ExposureStep) -> Result<bool, Miss> {
        let camera = self.rig.get(&self.camera.0).expect("checked at the start");
        let path = self.rig.light_path(&self.camera);
        let free = async {
            camera.free().await;
            for device in &path {
                device.free().await;
            }
        };
        tokio::select! {
            biased;
            () = camera.stopped(self.stops) => {
                return Err(Miss::Pause("Someone stopped the equipment".into()));
            }
            // a person who pauses need not wait for whoever has the camera
            _ = self.wanted.wait_for(|wanted| *wanted != Wanted::Frames) => return Ok(false),
            () = free => {}
        }
        if step.image_type == ImageType::Light
            && self.tracked
            && path.iter().any(|d| tracks(d) == Some(false))
        {
            return Err(Miss::Pause("The mount no longer tracks".into()));
        }
        if let Some(filter) = &step.filter {
            let (wheel, slot, there) = slot(&self.rig, &self.camera, filter)?;
            if !there {
                wheel.command(DeviceCommand::SelectFilter { slot }).await?;
            }
        }
        let expose = DeviceCommand::Expose {
            seconds: step.seconds,
            image_type: step.image_type,
            save: true,
        };
        let taken = self
            .focus
            .command_unless_stopped(&self.camera, expose, self.stops);
        taken.await?;
        Ok(true)
    }
}
