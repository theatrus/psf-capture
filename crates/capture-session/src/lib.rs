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
//! A run holds no device. Between two of its frames anyone may use the
//! equipment, and the run waits until they are done. An abort pauses it,
//! since whoever sent that wants the equipment still.
//!
//! Every frame and every pause goes in the journal. A run that the daemon
//! did not live to finish comes back paused: nothing starts to expose
//! because a computer did.

use capture_astro::{Place, j2000, separation_arcsec};
use capture_device::{DeviceError, DeviceHandle, Rig, frame::now_ms};
use capture_focus::Autofocus;
use capture_guide::Guider;
use capture_pointing::Pointing;
use capture_store::StoreError;
use capture_types::{
    CenterOn, CenteringRequest, CenteringStage, Connection, DeviceClass, DeviceCommand, DeviceId,
    DeviceState, EventKind, ExposureRequest, ExposureRun, ExposureStage, ExposureStep,
    GuideRequest, GuideStage, Guiding, ImageType, JournalRecord, MountState, RunGuiding,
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
/// How long to wait for a lost guide star before guiding starts anew.
const LOST: Duration = Duration::from_secs(60);
/// How far a mount may be from where it was centred, in arcseconds, by its
/// own account, before it is centred again. Guiding moves it by less.
const MOVED: f64 = 300.0;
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
    pointing: Arc<Pointing>,
    guider: Arc<Guider>,
    runs: Arc<Mutex<Runs>>,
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
    ) -> Self {
        Self::with_waits(rig, focus, pointing, guider, &WAITS, LOST)
    }

    /// With other waits, after failures and for a lost guide star, for
    /// tests.
    pub fn with_waits(
        rig: Arc<Rig>,
        focus: Arc<Autofocus>,
        pointing: Arc<Pointing>,
        guider: Arc<Guider>,
        waits: &[Duration],
        lost: Duration,
    ) -> Self {
        let runs = last_runs(&rig).unwrap_or_else(|e| {
            tracing::warn!(error = %e, "the past exposure runs cannot be read");
            Runs::new()
        });
        Self {
            rig,
            focus,
            pointing,
            guider,
            runs: Arc::new(Mutex::new(runs)),
            waits: waits.into(),
            lost,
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
        let mount = self.rig.behind(&camera, DeviceClass::Mount);
        kept.tracked |= mount.is_some_and(|m| tracks(m) == Some(true));
        let worker = Worker {
            stops: self.rig.get(&camera.0).map_or(0, DeviceHandle::stops),
            tracked: kept.tracked,
            rig: self.rig.clone(),
            focus: self.focus.clone(),
            pointing: self.pointing.clone(),
            guider: self.guider.clone(),
            lost: self.lost,
            centered_at: None,
            guided: None,
            undithered: 0,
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
            center_on,
            guide,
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
                self.rig.filter_slot(camera, filter)?;
            }
        }
        if let Some(on) = center_on {
            self.pointing.check(&centering(camera, on))?;
        }
        if let Some(guide) = guide {
            let (guided_by, mount) = self.guider.check(&guide.settings)?;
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

fn centering(camera: &DeviceId, on: &CenterOn) -> CenteringRequest {
    CenteringRequest {
        camera: camera.clone(),
        on: on.clone(),
    }
}

/// A mount's state. None if it cannot be asked.
fn mount_state(mount: &DeviceHandle) -> Option<MountState> {
    let now = mount.snapshot();
    match now.state {
        Some(DeviceState::Mount(m)) if now.connection == Connection::Connected => Some(m),
        _ => None,
    }
}

fn tracks(mount: &DeviceHandle) -> Option<bool> {
    mount_state(mount).map(|m| m.tracking)
}

/// Where a mount says it points.
fn place(mount: &DeviceHandle) -> Option<Place> {
    mount_state(mount).map(|m| j2000(m.ra_hours, m.dec_degrees, now_ms()))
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
    pointing: Arc<Pointing>,
    guider: Arc<Guider>,
    runs: Arc<Mutex<Runs>>,
    waits: Arc<[Duration]>,
    lost: Duration,
    wanted: watch::Receiver<Wanted>,
    closing: watch::Receiver<bool>,
    camera: DeviceId,
    /// The camera's aborts when the run was started or resumed.
    stops: u64,
    /// Whether the mount tracked then, or since it was centred.
    tracked: bool,
    /// Where the mount said it pointed once it had been centred.
    centered_at: Option<Place>,
    /// The guiding this run started, by when it did.
    guided: Option<u64>,
    /// The lights taken since the last dither.
    undithered: u32,
}

impl Worker {
    async fn go(mut self) {
        let mut closing = self.closing.clone();
        tokio::select! {
            biased;
            // left in the journal as it was, so a restart finds it paused
            _ = closing.wait_for(|closing| *closing) => {}
            () = async {
                self.take_all().await;
                self.stop_guiding().await;
            } => {}
        }
    }

    /// The guiding under way, if this run started it.
    fn own_guiding(&self) -> Option<Guiding> {
        let guiding = self.guider.latest()?;
        (Some(guiding.started_at_ms) == self.guided).then_some(guiding)
    }

    /// Stops what guiding this run started.
    async fn stop_guiding(&mut self) {
        if self.own_guiding().is_some_and(|g| !g.stage.ended()) {
            self.guider.stop();
            self.guider.ended().await;
        }
        // so that its end is not taken for a person's doing
        self.guided = None;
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

    /// The run's target, and how it guides.
    fn plan(&self) -> (Option<CenterOn>, Option<RunGuiding>) {
        let runs = lock(&self.runs);
        let run = runs.get(&self.camera).map(|kept| &kept.run.request);
        run.map_or((None, None), |r| (r.center_on.clone(), r.guide.clone()))
    }

    /// Whether the mount has yet to be centred, or was moved since.
    fn astray(&self) -> bool {
        let mount = self.rig.behind(&self.camera, DeviceClass::Mount);
        if mount.and_then(mount_state).is_some_and(|m| m.slewing) {
            return true;
        }
        match (self.centered_at, mount.and_then(place)) {
            (None, _) => true,
            (Some(then), Some(now)) => separation_arcsec(then, now) > MOVED,
            // a mount that cannot be asked cannot be centred either
            (Some(_), None) => false,
        }
    }

    /// Has the mount centre the run's target.
    async fn center(&mut self, on: &CenterOn) -> Result<(), Miss> {
        self.centered_at = None;
        let request = centering(&self.camera, on);
        let ended = self.pointing.center(request, self.stops).await?;
        match ended.stage {
            CenteringStage::Centered { .. } => {}
            CenteringStage::Failed { reason } => {
                let why = format!("The target could not be centred: {reason}");
                return Err(Miss::Failed(DeviceError::Failed(why)));
            }
            CenteringStage::Cancelled {} => {
                return Err(Miss::Pause("Someone cancelled the centring".into()));
            }
            _ => return Err(Miss::Pause("Someone stopped the equipment".into())),
        }
        let mount = self.rig.behind(&self.camera, DeviceClass::Mount);
        self.centered_at = mount.and_then(place);
        self.tracked = true;
        Ok(())
    }

    /// Has the run's guide camera guide, and dithers if that is due. `true`
    /// once it has settled, `false` if a person wanted something else
    /// meanwhile.
    async fn guide(&mut self, plan: &RunGuiding) -> Result<bool, Miss> {
        let camera = &plan.settings.camera;
        if let Some(own) = self.own_guiding() {
            match own.stage {
                GuideStage::Ended {} => {
                    return Err(Miss::Pause("Someone stopped the guiding".into()));
                }
                GuideStage::Stopped {} => {
                    return Err(Miss::Pause("Someone stopped the equipment".into()));
                }
                _ => {}
            }
        }
        match self.guider.latest().filter(|g| !g.stage.ended()) {
            Some(now) if now.request.settings.camera == *camera => {}
            Some(now) => {
                let other = now.request.settings.camera;
                return Err(Miss::Failed(rejected(format!("{other} is guiding"))));
            }
            None => {
                let started = self.guider.start(GuideRequest {
                    settings: plan.settings.clone(),
                    recalibrate: false,
                })?;
                self.guided = Some(started.started_at_ms);
            }
        }
        if !self.settle(0).await? {
            return Ok(false);
        }
        let due = |every: u32| self.undithered >= every;
        if let Some(dither) = plan.dither.as_ref().filter(|d| due(d.every)) {
            let before = self.guider.dither(dither.pixels).await?;
            self.undithered = 0;
            return self.settle(before).await;
        }
        Ok(true)
    }

    /// Waits until guiding has settled more than `before` times. `false` if
    /// a person wants something else.
    async fn settle(&mut self, before: u64) -> Result<bool, Miss> {
        let failed = |why: String| Miss::Failed(DeviceError::Failed(why));
        let camera = self.rig.get(&self.camera.0).expect("checked at the start");
        loop {
            let guiding = tokio::select! {
                biased;
                () = camera.stopped(self.stops) => {
                    return Err(Miss::Pause("Someone stopped the equipment".into()));
                }
                _ = self.wanted.wait_for(|wanted| *wanted != Wanted::Frames) => return Ok(false),
                guiding = self.guider.settled(before) => guiding,
                () = tokio::time::sleep(self.lost) => self.guider.latest(),
            };
            return match guiding.map(|g| g.stage) {
                Some(GuideStage::Guiding {}) => Ok(true),
                Some(GuideStage::StarLost {}) => {
                    // the next try may find another star
                    self.stop_guiding().await;
                    Err(failed("The guide star is lost".into()))
                }
                Some(GuideStage::Failed { reason }) => {
                    Err(failed(format!("Guiding failed: {reason}")))
                }
                Some(GuideStage::Ended {}) => {
                    Err(Miss::Pause("Someone stopped the guiding".into()))
                }
                Some(GuideStage::Stopped {}) => {
                    Err(Miss::Pause("Someone stopped the equipment".into()))
                }
                // calibrating or settling takes longer
                _ => continue,
            };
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
        if step.image_type == ImageType::Light {
            let (on, guide) = self.plan();
            let centered = on.is_none() || self.centered_at.is_some();
            if centered && self.tracked && path.iter().any(|d| tracks(d) == Some(false)) {
                return Err(Miss::Pause("The mount no longer tracks".into()));
            }
            if let Some(on) = on
                && self.astray()
            {
                // the mount is about to move
                self.stop_guiding().await;
                self.center(&on).await?;
                // a person may have paused it meanwhile
                if *self.wanted.borrow() != Wanted::Frames {
                    return Ok(false);
                }
            }
            if let Some(plan) = guide
                && !self.guide(&plan).await?
            {
                return Ok(false);
            }
        }
        if let Some(filter) = &step.filter {
            let (wheel, slot, there) = self.rig.filter_slot(&self.camera, filter)?;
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
        if step.image_type == ImageType::Light {
            self.undithered += 1;
        }
        Ok(true)
    }
}
