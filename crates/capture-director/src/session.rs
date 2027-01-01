//! The rig carrying out its plan, for one night.
//!
//! PSF Guard's planner, which runs here too, says before each frame which
//! one is next. The rest is as in an exposure run, done with the same
//! [`Operations`]. A failure is tried again until dawn, since clouds pass.
//!
//! While it is not safe, the plan waits. The equipment may be stopped and
//! parked meanwhile, which is not a person's stop: once it has been safe
//! for a while, the plan goes on by itself.

mod hooks;

use crate::Shared;
use crate::changed::Change;
use crate::client::{Granted, Trouble};
use crate::kept::{Held, Standing};
use crate::night::Night;
use crate::report;
use crate::work::{self, Broken, Work};
use capture_astro::separation_arcsec;
use capture_device::DeviceError;
use capture_device::frame::now_ms;
use capture_session::{Miss, Operations, Wanted, cloud};
use capture_types::{
    CenterOn, DeviceState, DirectorSettings, ImageType, JournalRecord, PlanAction, PlanFrame,
    PlanStage, PlanStep, SafetyVerdict,
};
use psf_guard_director_core::Decision;
use psf_guard_director_core::preparation::{Estimates, Next, Operation};
use psf_guard_director_core::program::{LocalState, PointingContext, Recipe, Target};
use psf_guard_director_core::visibility::Site;
use reqwest::StatusCode;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};
use uuid::Uuid;

/// How long to wait after each failure in a row. The last one is for all
/// that follow.
pub(crate) const WAITS: [Duration; 5] = [
    Duration::from_secs(10),
    Duration::from_secs(30),
    Duration::from_secs(60),
    Duration::from_secs(120),
    Duration::from_secs(300),
];
/// The mount does not track through waits from this one on.
const LONG: Duration = Duration::from_secs(60);
/// How long to wait if a frame was not begun after all.
const PAUSE: Duration = Duration::from_secs(1);
/// Work is not begun this close to its end, in milliseconds.
const LAST_MS: u64 = 60_000;
/// How often the daemon may come back without a frame in between. After that
/// the plan itself may be what ends it.
pub(crate) const RESTARTS: u32 = 5;
/// How long after dawn a daemon that comes back still sees its plan to the
/// end, which parks the mount. Later on, someone may be at the rig.
pub(crate) const LATE_MS: u64 = 3_600_000;
/// How often the mount is told to park at dawn, if it is stopped on its way.
const PARKS: u32 = 3;
/// How far a comet may move before it is centred again, in arcseconds.
const DRIFTED: f64 = 120.0;
/// How far the guide star is moved if only the plan asks for a dither.
const DITHER: f64 = 5.0;
/// How far off a target may end up, in arcseconds.
const TOLERANCE: f64 = 60.0;
/// How long the steps before a frame take, for the planner.
const ESTIMATES: Estimates = Estimates {
    unpark_ms: 30_000,
    center_ms: 120_000,
    before_target_ms: 60_000,
    dither_ms: 20_000,
    filter_ms: 10_000,
    readout_ms: 0,
    capture_overhead_ms: 10_000,
};

/// How a plan's run ended.
enum End {
    /// Before the night did.
    Stopped(String),
    Done(String),
}

pub(crate) struct Session {
    pub(crate) shared: Arc<Shared>,
    pub(crate) ops: Operations,
    clouds: cloud::Watch,
    drift: capture_session::Drift,
    pub(crate) settings: DirectorSettings,
    pub(crate) site: Site,
    pub(crate) night: Night,
    /// Whether someone stays with the rig, if nothing else watches it.
    attended: bool,
    /// What was under way ended because it is not safe.
    held: bool,
    /// The ledger failed, so this work cannot go on.
    broken: bool,
    limits_changed: bool,
    pending_save: Option<Arc<Work>>,
    /// The target the mount was centred on, and where that was.
    on: Option<(String, CenterOn)>,
    /// The lights through each filter since the last dither.
    undithered: BTreeMap<String, u32>,
    failures: usize,
    /// The mount stands still, as there is nothing to take.
    resting: bool,
    boundaries: hooks::Boundaries,
    /// The latest time the ledger was given, which must not go back.
    clock_ms: u64,
    /// When the run was started, if the daemon came back to it and has yet
    /// to see whether the rig is ready.
    back: Option<u64>,
    /// The daemon came back, and has yet to give the devices their time.
    returns: bool,
}

fn failed(why: impl Into<String>) -> Miss {
    Miss::Failed(DeviceError::Failed(why.into()))
}

/// How an operation ended, for the ledger. One that a person cut short did
/// not succeed.
fn outcome<T>(result: &Result<T, Miss>, done: impl Fn(&T) -> bool) -> Result<(), work::Miss> {
    match result {
        Ok(t) if done(t) => Ok(()),
        Ok(_) => Err(work::Miss::Failed("a person stopped the plan".into())),
        Err(Miss::Pause(why)) => Err(work::Miss::Failed(why.clone())),
        Err(Miss::Failed(e @ DeviceError::Uncertain(_))) => {
            Err(work::Miss::Uncertain(e.to_string()))
        }
        Err(Miss::Failed(e)) => Err(work::Miss::Failed(e.to_string())),
    }
}

/// An active safety refusal takes priority over an ordinary wait.
fn current_wait(
    verdict: &SafetyVerdict,
    attended: bool,
    reason: String,
    until_ms: Option<u64>,
) -> (String, Option<u64>) {
    match capture_safety::refuses(verdict, attended) {
        Some(refusal) => (refusal.reason, refusal.until_ms),
        None => (reason, until_ms),
    }
}

/// Why the planner has nothing, as a person reads it.
fn why(reason: &str) -> String {
    match reason {
        "pending_assessment" => "Every frame is taken, and PSF Guard has yet to judge them",
        "accepted_goal_met" => "The plan has every frame it wants",
        "future_window" => "The plan's targets are not up yet",
        "assignment_not_started" => "The plan has not begun yet",
        "observing_night_window_too_short" => "No frame of the plan ends before dawn",
        "moon_avoidance" => {
            "The Moon is too bright for what is left of the plan, or too close to it"
        }
        "no_authorized_feasible_work" => "Nothing in the plan can be taken for now",
        other => return format!("The planner waits: {other}"),
    }
    .into()
}

impl Session {
    pub(crate) fn new(
        shared: Arc<Shared>,
        ops: Operations,
        settings: DirectorSettings,
        site: Site,
        night: Night,
        attended: bool,
        back: Option<u64>,
    ) -> Self {
        let stamp = shared
            .lock()
            .run
            .as_ref()
            .expect("plan started")
            .started_at_ms;
        Self {
            shared,
            drift: capture_session::Drift::new(ops.camera().saved_solves()),
            clouds: cloud::Watch::new(settings.cloud_guard, stamp, now_ms)
                .with_site(site.latitude_degrees, site.longitude_degrees),
            ops,
            settings,
            site,
            night,
            attended,
            held: false,
            broken: false,
            limits_changed: false,
            pending_save: None,
            on: None,
            undithered: BTreeMap::new(),
            failures: 0,
            resting: false,
            boundaries: hooks::Boundaries::new(stamp),
            clock_ms: 0,
            back,
            returns: back.is_some(),
        }
    }

    pub(crate) async fn go(mut self) {
        let mut closing = self.shared.closing.subscribe();
        tokio::select! {
            biased;
            // the ledger says how far it was, and a restart that it ended
            _ = closing.wait_for(|closing| *closing) => {}
            () = async {
                let ended = match self.run_checked().await {
                    End::Done(reason) => {
                        self.stage(PlanStage::Finishing {});
                        self.shared.runs.finish_manual();
                        self.finish().await;
                        self.ops.give_back();
                        // whoever wants the mount left alone wants the roof
                        // left open
                        if self.settings.park {
                            self.ops.safety().close_for_the_night();
                        }
                        self.finish_routines().await;
                        self.shared.ended(PlanStage::Done { reason });
                        return;
                    }
                    End::Stopped(reason) => {
                        self.stage(PlanStage::Stopping {});
                        self.shared.runs.finish_manual();
                        PlanStage::Stopped { reason }
                    },
                };
                self.ops.stop_guiding().await;
                self.ops.give_back();
                self.shared.ended(ended);
                if let Some(((_, on), flip)) = self.on.take().zip(self.settings.flip.take()) {
                    self.ops.watch_meridian(&on, &flip).await;
                }
            } => {}
        }
    }

    fn stage(&self, stage: PlanStage) {
        self.shared.change_run(|run| run.stage = stage);
    }

    fn step(&self, step: PlanStep) {
        self.stage(PlanStage::Working { step });
    }

    fn policy_holds(&self) -> Vec<capture_types::PolicyHold> {
        self.shared
            .lock()
            .run
            .as_ref()
            .map(|r| r.policy_holds.clone())
            .unwrap_or_default()
    }

    fn times(&mut self) -> (u64, u64) {
        self.clock_ms = self.clock_ms.max(now_ms());
        (self.clock_ms, self.night.dawn_ms)
    }

    /// What the ledger said. One that fails is not used again.
    fn wrote<T>(&mut self, result: Result<T, Broken>) -> Result<T, Miss> {
        result.map_err(|e| {
            self.broken = true;
            failed(e.to_string())
        })
    }

    fn estimates(&self) -> Estimates {
        let most = self.shared.timing.longest_step.as_millis() as u64;
        Estimates {
            unpark_ms: ESTIMATES.unpark_ms.min(most),
            center_ms: ESTIMATES.center_ms.min(most),
            before_target_ms: ESTIMATES.before_target_ms.min(most),
            dither_ms: ESTIMATES.dither_ms.min(most),
            filter_ms: ESTIMATES.filter_ms.min(most),
            readout_ms: ESTIMATES.readout_ms,
            capture_overhead_ms: ESTIMATES.capture_overhead_ms.min(most),
        }
    }

    /// Gives the devices time to connect, and whoever is at the rig time to
    /// stop it.
    async fn come_back(&mut self) -> Result<(), Miss> {
        let wait = self.shared.timing.back;
        self.stage(PlanStage::Waiting {
            reason: "The daemon is back, and the plan goes on shortly".into(),
            until_ms: Some(now_ms() + wait.as_millis() as u64),
        });
        self.ops.wait(wait).await
    }

    /// What is seen to when a person starts a plan.
    fn ready(&self, since_ms: u64) -> Result<(), Miss> {
        if now_ms() < since_ms {
            // one without a battery is wrong until it has asked the network
            return Err(failed("The computer's clock is behind"));
        }
        let camera = self.ops.camera().id();
        Ok(self.shared.ready(camera, &self.settings)?)
    }

    async fn run_checked(&mut self) -> End {
        let shared = self.shared.clone();
        let camera = self.ops.camera().id().clone();
        let owned = if shared.invalid().await {
            self.ops.wanted() == Wanted::Frames
        } else {
            let result = {
                let work = self.carry_out();
                tokio::pin!(work);
                tokio::select! {
                    biased;
                    () = shared.changed_limits() => {
                        // Do not drop an open preparation or the receipt for
                        // a light already on disk. Wake the loop and drain it.
                        let owned = shared.wanted.send_replace(Wanted::End) == Wanted::Frames;
                        if owned && let Some(handle) = shared.rig.get(&camera.0) {
                            let _ = handle.halt().await;
                        }
                        work.await;
                        Err(owned)
                    }
                    end = &mut work => Ok(end),
                }
            };
            match result {
                Ok(end) if !self.limits_changed => return end,
                Ok(_) => self.ops.wanted() == Wanted::Frames,
                Err(owned) => owned,
            }
        };
        self.on = None;
        self.stage(PlanStage::Stopping {});
        // A daemon restart must never resume work after a constraint trip.
        if let Err(e) = shared.lock().keep(|kept| {
            kept.running = None;
            if let Some(held) = &mut kept.work {
                held.finishing = true;
            }
        }) {
            tracing::error!(error = %e, "could not persist the stop for changed limits");
        }
        let mut reason = String::from(if shared.lock().kept.clock_wrong {
            crate::guard::CHECK_CLOCK
        } else {
            "Site or limits changed. Check setup"
        });
        if owned && self.ops.recover().await.is_ok() && !self.ops.safety().state().acting {
            self.finish().await;
            if self.settings.park && !self.ops.mount_state().is_some_and(|m| m.parked) {
                reason.push_str(". Check park");
            }
        }
        End::Stopped(reason)
    }

    async fn carry_out(&mut self) -> End {
        loop {
            match self.ops.wanted() {
                Wanted::End => return End::Stopped("Someone stopped the plan".into()),
                Wanted::Pause | Wanted::Interrupt => {
                    if let Some(end) = self.manual().await {
                        return end;
                    }
                    continue;
                }
                Wanted::Frames => {}
            }
            let went = match self.turn().await {
                Ok(Some(end)) => return end,
                Err(Miss::Failed(_)) if !self.held && self.clouds.failed_center(&mut self.ops) => {
                    continue;
                }
                Err(Miss::Failed(e)) if !self.held && !self.ops.overruled() => self.retry(e).await,
                went => went.map(|_| ()),
            };
            let held = std::mem::take(&mut self.held);
            let went = match went {
                // the next turn waits for as long as it takes
                Err(_) if self.ops.overruled() => {
                    self.on = None;
                    self.undithered.clear();
                    self.ops.recover().await
                }
                Err(Miss::Failed(_)) if held => Ok(()),
                went => went,
            };
            match went {
                Ok(()) => {}
                Err(Miss::Pause(reason)) => return End::Stopped(reason),
                Err(Miss::Failed(e)) => return End::Stopped(e.to_string()),
            }
        }
    }

    /// Keep the loan and safety registration, but stop the guider and
    /// release the individual devices. Do not leave a preparation open.
    async fn manual(&mut self) -> Option<End> {
        self.ops.stop_guiding().await;
        self.undithered.clear();
        self.resting = true;
        self.returns = false;
        let mut wanted = self.shared.wanted.subscribe();
        if !wanted.borrow().paused() {
            return None;
        }
        let kept = self.shared.lock().kept.running.clone()?;
        let reason = kept.pause_reason;
        self.shared.change_run(|run| {
            run.stage = PlanStage::Paused {
                reason: reason.clone(),
            };
            run.frame = None;
            run.choice = None;
        });
        self.shared.record(JournalRecord::PlanPaused { reason });
        loop {
            if let Err(e) = self.reconcile_save() {
                return Some(End::Stopped(e));
            }
            let (now, dawn) = self.times();
            if now >= dawn {
                if self.ops.wanted() == Wanted::End {
                    return None;
                }
                // A cancelled manual test must not block the dawn park.
                self.ops.after_manual_work();
                return Some(End::Done("The night is over".into()));
            }
            if let Some(flip) = &self.settings.flip
                && let Err(e) = self.ops.guard_tracking(flip).await
            {
                tracing::error!(error = %e, "the paused mount could not be stopped");
            }
            tokio::select! {
                _ = wanted.changed() => break,
                () = tokio::time::sleep(Duration::from_millis((dawn-now).min(1000))) => {}
            }
        }
        if let Err(e) = self.reconcile_save() {
            return Some(End::Stopped(e));
        }
        if self.ops.wanted() == Wanted::Frames {
            self.ops.after_manual_work();
            self.resting = false;
            self.on = None;
            self.back = Some(kept.since_ms);
            self.failures = 0;
            // A valid assignment still works offline. Recheck any change
            // while the operator was in control before choosing a goal.
            let _ = self.shared.look().await;
        }
        None
    }

    /// A late managed light still belongs to its reservation. Recovery
    /// consumes that reservation once before we ask for more work.
    fn reconcile_save(&mut self) -> Result<(), String> {
        let camera = self.ops.camera().id();
        if self.pending_save.is_none() || self.shared.rig.storage_clear(camera).is_err() {
            return Ok(());
        }
        if let Some(work) = self.pending_save.take()
            && let Some(frame) = work
                .recover(Some(camera), &self.shared.saved(), now_ms())
                .map_err(|e| e.to_string())?
        {
            self.shared.have(frame);
            self.shared.count_frame();
        }
        Ok(())
    }

    /// Waits before another try.
    async fn retry(&mut self, e: DeviceError) -> Result<(), Miss> {
        let waits = &self.shared.timing.waits;
        let last = waits.len().saturating_sub(1);
        let wait = waits.get(self.failures.min(last)).copied();
        // but not past dawn, when the mount parks
        let (now, dawn) = self.times();
        let left = Duration::from_millis(dawn.saturating_sub(now));
        let wait = wait.unwrap_or_default().min(left);
        self.failures += 1;
        tracing::warn!(error = %e, "the plan has to try again");
        self.stage(PlanStage::Retrying {
            reason: e.to_string(),
            at_ms: now_ms() + wait.as_millis() as u64,
        });
        if wait >= LONG
            && let Err(e) = self.rest().await
        {
            tracing::warn!(error = %e, "the mount could not be stopped");
        }
        self.ops.wait(wait).await
    }

    /// Fails while it is not safe to go on.
    fn safe(&mut self) -> Result<(), Miss> {
        let verdict = self.ops.safety().verdict();
        match capture_safety::refuses(&verdict, self.attended) {
            Some(refusal) => {
                self.held = true;
                Err(failed(refusal.reason))
            }
            None => Ok(()),
        }
    }

    /// What became of an operation, which a person did not end if the
    /// equipment was stopped for safety.
    fn judged<T>(&self, went: Result<T, Miss>) -> Result<T, Miss> {
        match went {
            Err(_) if self.ops.overruled() => Err(failed("It was not safe to go on")),
            went => went,
        }
    }

    /// Does the next thing. None to go on after it.
    async fn turn(&mut self) -> Result<Option<End>, Miss> {
        if let Some(hold) = self.ops.safety().restart() {
            match hold {
                capture_safety::RestartHold::Checking => {
                    self.stage(PlanStage::Waiting {
                        reason: hold.reason().into(),
                        until_ms: None,
                    });
                    if self.ops.wait(PAUSE).await.is_err() {
                        // An automatic quiesce may stop a surviving exposure.
                        // recover() still refuses a person's Stop.
                        self.ops.recover().await?;
                    }
                }
                capture_safety::RestartHold::Review => {
                    self.shared.pause_for(Some(hold.reason().into()))?;
                }
            }
            return Ok(None);
        }
        if std::mem::take(&mut self.returns) {
            if self.ops.check().is_err() {
                self.ops.recover().await?;
            }
            self.shared.record(JournalRecord::PlanResumed {});
            self.come_back().await?;
            return Ok(None);
        }
        self.ops.check()?;
        let (now, dawn) = self.times();
        if now >= dawn {
            return Ok(Some(End::Done("The night is over".into())));
        }
        if let Some(since_ms) = self.back {
            self.ready(since_ms)?;
            self.back = None;
        }
        let recovery = cloud::Recovery {
            guide: self.settings.guide.as_ref(),
            flip: self.settings.flip.as_ref(),
            deadline: Some(dawn),
        };
        let shared = self.shared.clone();
        let tell = move |cloud| shared.change_run(|run| run.cloud = cloud);
        match self.clouds.service(&mut self.ops, recovery, tell).await? {
            cloud::Status::Ready => {}
            cloud::Status::Waiting => {
                self.on = None;
                self.undithered.clear();
                self.failures = 0;
                return Ok(None);
            }
            cloud::Status::Exhausted => return Ok(Some(End::Done("Cloud budget spent".into()))),
        }
        if !self.start_routines().await? {
            return Ok(None);
        }
        // before dusk too, so that a person learns early if there is none
        let Some(work) = self.work().await? else {
            return Ok(None);
        };
        if self.ops.wanted() != Wanted::Frames {
            return Ok(None);
        }
        let (now, dawn) = self.times();
        if now >= dawn {
            return Ok(Some(End::Done("The night is over".into())));
        }
        if now < self.night.dusk_ms {
            let dusk = Some(self.night.dusk_ms);
            self.idle("It is not dark yet".into(), dusk).await?;
            return Ok(None);
        }
        let verdict = self.ops.safety().verdict();
        if let Some(refusal) = capture_safety::refuses(&verdict, self.attended) {
            self.idle_while(&verdict, refusal.reason, refusal.until_ms)
                .await?;
            return Ok(None);
        }
        let (now, dawn) = self.times();
        if !self.boundaries.started {
            return Ok(None);
        }
        let skipped = self.shared.take_action(PlanAction::SkipTarget)?;
        let skip = skipped.as_ref().and_then(|q| q.target_id.as_deref());
        if self.ops.wanted() != Wanted::Frames {
            return Ok(None);
        }
        let next = self.wrote(work.next(now, dawn, skip))?;
        if skip.is_some() {
            let note = match &next {
                Decision::Acquire { goal_id, .. } => {
                    format!("Selected {}", self.wrote(work.goal(goal_id))?.target.name)
                }
                _ => "No alternate target".into(),
            };
            self.shared.action_note(PlanAction::SkipTarget, note);
        }
        let goal = match &next {
            Decision::Acquire { goal_id, .. } => Some(goal_id.as_str()),
            _ => None,
        };
        let choice = self.moonlight(&work, goal, (now, dawn));
        let shown = choice.clone().filter(|_| goal.is_some());
        self.shared.change_run(|run| run.choice = shown);
        let reason = match next {
            Decision::Acquire { goal_id, .. } => {
                if !self.supported(&work)? || !self.visit(&work, &goal_id, skip).await? {
                    return Ok(None);
                }
                self.resting = false;
                if !self.frame(&work, &goal_id).await? && self.ops.wanted() == Wanted::Frames {
                    // whatever was in the way, it is not looked at in haste
                    self.ops.wait(PAUSE).await?;
                }
                return Ok(None);
            }
            Decision::Complete { reason } if reason == "observing_night_ended" => {
                return Ok(Some(End::Done("The night is over".into())));
            }
            Decision::Wait { reason }
            | Decision::Complete { reason }
            | Decision::CheckIn { reason }
            | Decision::Continue { reason }
            | Decision::Stop { reason } => reason,
        };
        if reason == "moon_avoidance" && self.settings.park && !self.resting {
            self.rest().await?;
            self.ops.park(true).await?;
            self.resting = true;
        }
        let message = if skip.is_some() {
            "No alternate target".into()
        } else {
            choice.unwrap_or_else(|| why(&reason))
        };
        self.idle(message, None).await?;
        Ok(None)
    }

    /// Why moonlight decides what is taken now, or that nothing is. The
    /// decision stands without it.
    fn moonlight(&self, work: &Work, goal: Option<&str>, at: (u64, u64)) -> Option<String> {
        let costs = work.moonlight_costs(at.0, at.1).unwrap_or_else(|e| {
            tracing::debug!(error = %e, "what moonlight costs is not known");
            Vec::new()
        });
        crate::moonlight::reason(&costs, goal, |id| match work.goal(id) {
            Ok(goal) => self.shared.filter_name(&goal.recipe.filter_id),
            Err(_) => id.to_owned(),
        })
    }

    /// Lets the mount stand still, for as long as there is nothing to take.
    async fn rest(&mut self) -> Result<(), DeviceError> {
        self.on = None;
        self.undithered.clear();
        self.ops.rest().await
    }

    /// Waits a while, or until PSF Guard has another plan.
    async fn idle(&mut self, reason: String, until_ms: Option<u64>) -> Result<(), Miss> {
        let verdict = self.ops.safety().verdict();
        // A safety change during the planner decision may already be
        // reflected in this verdict. Waiting for the *next* change while
        // still showing the old plan reason hides the current interlock.
        let (reason, until_ms) = current_wait(&verdict, self.attended, reason, until_ms);
        self.idle_while(&verdict, reason, until_ms).await
    }

    /// The same, and no longer than what watches the rig says `verdict`.
    async fn idle_while(
        &mut self,
        verdict: &SafetyVerdict,
        reason: String,
        until_ms: Option<u64>,
    ) -> Result<(), Miss> {
        if self.ops.wanted() != Wanted::Frames {
            return Ok(());
        }
        if !self.resting {
            self.rest().await?;
            self.resting = true;
        }
        if !self.begin_wait().await? {
            return Ok(());
        }
        self.stage(PlanStage::Waiting { reason, until_ms });
        let next = until_ms.unwrap_or(self.night.dawn_ms);
        let wait = self
            .shared
            .timing
            .look
            .min(Duration::from_millis(next.saturating_sub(now_ms())));
        let changed = self.shared.changed.notified();
        let safety = self.ops.safety().clone();
        tokio::select! {
            waited = self.ops.wait(wait) => waited,
            () = changed => Ok(()),
            () = safety.other_than(verdict) => Ok(()),
        }
    }

    /// The work to take frames of: what the rig has, or else new work. None
    /// if there is none yet, once it has waited.
    async fn work(&mut self) -> Result<Option<Arc<Work>>, Miss> {
        let (now, _) = self.times();
        let has = self.shared.lock().work.clone();
        let mut old = None;
        if let Some(work) = has {
            let clean = work.clean();
            let good = self.wrote(clean).unwrap_or(false)
                && !self.broken
                && self.shared.may_expose(&work)
                && work.assignment().expires_at_ms > now + LAST_MS;
            let change = self.shared.change(&work, now);
            let leave = change == Change::Other || change == Change::More && self.resting;
            if good && !leave {
                return Ok(Some(work));
            }
            tracing::info!(good, ?change, "the plan needs new work");
            // what the rig has will do for as long as PSF Guard is away
            if good {
                old = Some(work);
            }
        }
        self.step(PlanStep::Asking);
        match self.renew().await {
            Ok(work) => {
                self.broken = false;
                Ok(Some(work))
            }
            Err(NoWork::Miss(miss)) => Err(miss),
            Err(NoWork::Away(why))
                if old
                    .as_ref()
                    .is_some_and(|work| self.shared.may_expose(work)) =>
            {
                tracing::warn!(why, "PSF Guard is away, so the plan goes on as it was");
                Ok(old)
            }
            Err(NoWork::Away(why) | NoWork::Not(why)) => {
                drop(old);
                self.idle(why, None).await?;
                Ok(None)
            }
        }
    }

    /// Gives back what work the rig has, and gets new work.
    async fn renew(&mut self) -> Result<Arc<Work>, NoWork> {
        let shared = self.shared.clone();
        let configuration_id = shared.planned_for().ok_or_else(|| {
            NoWork::Not("PSF Guard does not plan for the rig's equipment yet".into())
        })?;
        let held = shared.lock().kept.work.clone();
        let mut id = None;
        if let Some(held) = held {
            match held.standing {
                Standing::Asked if !held.reconciling => id = Some(held.id),
                Standing::Asked | Standing::Given | Standing::Started => {
                    shared.look().await?;
                    // PSF Guard takes the rig's word that nothing moves
                    self.rest().await.map_err(|e| NoWork::Miss(e.into()))?;
                    shared.give_back(None).await?;
                }
            }
        }
        let id = match id {
            Some(id) => id,
            None => {
                let id = Uuid::new_v4();
                shared.hold(Some(Held {
                    id,
                    finishing: false,
                    reconciling: false,
                    standing: Standing::Asked,
                    events: 0,
                    operations: 0,
                }))?;
                id
            }
        };
        let (client, pairing, profile) = shared.paired()?;
        let issued = match client.work(&pairing, profile, id, &configuration_id).await {
            Ok(Granted::Work(issued)) => issued,
            Ok(Granted::Over) => {
                shared.hold(None)?;
                return Err(NoWork::Not("PSF Guard ended the rig's work".into()));
            }
            Ok(Granted::Wait(seconds)) => {
                return Err(NoWork::Not(format!(
                    "PSF Guard has no work for the rig. It is asked again in {seconds} s"
                )));
            }
            Err(Trouble::Refused { status, message }) if status == StatusCode::CONFLICT => {
                // it may have been given for other equipment, and the answer lost
                shared.give_back(None).await?;
                return Err(NoWork::Not(format!(
                    "PSF Guard gives this rig no work. Allow it in the rig's setup there. \
                     PSF Guard says: {message}"
                )));
            }
            Err(e) => return Err(e.into()),
        };
        let folder = shared.folder().map_err(NoWork::Not)?;
        let (site, now) = (self.site, now_ms());
        // the sky for a whole day is worked out here
        let kept =
            tokio::task::spawn_blocking(move || Work::keep(&folder, id, *issued, site, now)).await;
        let kept = kept.map_err(|e| NoWork::Not(format!("The plan could not be read: {e}")))?;
        let work = Arc::new(kept.map_err(NoWork::Not)?);
        shared.stand(Standing::Given)?;
        client.start(&pairing, profile, id, work.ledger_id).await?;
        shared.stand(Standing::Started)?;
        shared.lock().work = Some(work.clone());
        tracing::info!(goals = work.assignment().goals.len(), "PSF Guard gave work");
        shared.wake.notify_one();
        Ok(work)
    }

    fn supported(&self, work: &Work) -> Result<bool, Miss> {
        let camera = self.ops.camera();
        if camera.snapshot().connection != capture_types::Connection::Connected {
            return Err(failed(format!("Reconnect {}", camera.id())));
        }
        if let Err(why) = crate::recipe::validate(&self.shared.rig, camera.id(), &work.issued) {
            if self.ops.wanted() == Wanted::Frames {
                self.shared.pause_for(Some(why))?;
            }
            return Ok(false);
        }
        Ok(true)
    }

    /// Takes one frame, with all that it needs first. False if something
    /// else is to be done instead.
    async fn frame(&mut self, work: &Arc<Work>, goal_id: &str) -> Result<bool, Miss> {
        let goal = self.wrote(work.goal(goal_id))?;
        let (target, recipe) = (goal.target.clone(), goal.recipe.clone());
        let configuration = goal.configuration.clone();
        let settings = crate::recipe::settings(&recipe).map_err(Miss::Pause)?;
        let seconds = recipe.exposure_ms as f64 / 1000.0;
        let place = target.position_at(now_ms() + recipe.exposure_ms / 2);
        let on = CenterOn {
            motion: None,
            angle: target.position_angle_mas.map(|a| capture_types::SkyAngle {
                degrees: (f64::from(a) / 3_600_000.).rem_euclid(360.),
                tolerance: 0.5,
            }),
            name: Some(target.name.clone()),
            ra_hours: (place.ra_degrees / 15.0).rem_euclid(24.0),
            dec_degrees: place.dec_degrees,
            seconds: self.settings.center_seconds,
            filter: None,
            tolerance_arcsec: TOLERANCE,
        };
        let frame = PlanFrame {
            goal_id: goal_id.into(),
            target: target.name.clone(),
            filter: self.shared.filter_name(&recipe.filter_id),
            settings: Some(settings),
            angle_degrees: on.angle.map(|a| a.degrees),
            seconds,
        };
        self.shared.show_target(&target.id, &target.name)?;
        self.shared.change_run(|run| run.frame = Some(frame));
        if let Some(policy) = self.settings.cooling {
            let shared = self.shared.clone();
            let tell = move |until_ms| {
                shared.change_run(|run| run.stage = PlanStage::Cooling { until_ms })
            };
            match self.ops.cool(policy, tell).await {
                Ok(true) => self.safe()?,
                Ok(false) => return Ok(false),
                Err(Miss::Pause(reason))
                    if self.ops.wanted() == Wanted::Frames && !self.ops.overruled() =>
                {
                    self.shared.pause_for(Some(reason))?;
                    return Ok(false);
                }
                Err(e) => return Err(e),
            }
        }
        self.step(PlanStep::Preparing);
        let flip = self.settings.flip.clone();
        let mut requested = false;
        if let Some(change) = self
            .shared
            .queued()
            .filter(|q| q.action == PlanAction::Flip)
        {
            if change.target_id.as_deref() == Some(&target.id) {
                requested = true;
            } else if self.shared.take_action(PlanAction::Flip)?.is_some() {
                self.shared
                    .action_note(PlanAction::Flip, "Removed. Target changed");
            }
        }
        let mut due = false;
        if let Some(flip) = &flip {
            let shared = self.shared.clone();
            let tell = move |at_ms: Option<u64>| {
                let stage = match at_ms {
                    Some(at_ms) => PlanStage::AwaitingFlip { at_ms },
                    None => PlanStage::Working {
                        step: PlanStep::Preparing,
                    },
                };
                shared.change_run(|run| run.stage = stage);
            };
            let waiting = self
                .ops
                .wait_for_flip(&on, flip, seconds, requested, &tell)
                .await;
            if requested
                && let Err(Miss::Pause(reason)) = &waiting
                && self.ops.wanted() == Wanted::Frames
                && !self.ops.overruled()
            {
                self.shared.pause_for(Some(reason.clone()))?;
                return Ok(false);
            }
            match waiting? {
                Some(flips) => due = flips,
                None => return Ok(false),
            }
        }
        let place = |on: &CenterOn| (on.ra_hours * 15.0, on.dec_degrees);
        let same = self.on.as_ref().is_some_and(|(id, was)| {
            *id == target.id
                && was.angle == on.angle
                && separation_arcsec(place(was), place(&on)) <= DRIFTED
        });
        let recenter = self
            .shared
            .queued()
            .is_some_and(|q| q.action == PlanAction::Recenter);
        let holds = self.policy_holds();
        let drift = same
            && self.drift.correction_due(&self.shared.rig, &on)
            && !capture_types::RunPolicy::Drift.paused(&holds, now_ms());
        let there = same && !due && !recenter && !drift && !self.ops.astray();
        if there && self.ops.stalled() {
            return Err(Miss::Pause("The mount no longer tracks".into()));
        }
        let can_dither = (self.settings.guide.is_some() || self.settings.mount_dither.is_some())
            && !capture_types::RunPolicy::Dither.paused(&holds, now_ms());
        let undithered = self.undithered.get(&recipe.filter_id).copied();
        let local = LocalState {
            previous_pointing: there.then(|| PointingContext {
                configuration_id: configuration.id.clone(),
                target: target.clone(),
            }),
            configuration,
            mount_parked: self.ops.mount_state().is_some_and(|m| m.parked),
            rotator_connected: self.ops.rotator_connected(),
            filter_exposures_since_dither: undithered.filter(|_| can_dither).unwrap_or(0),
        };
        let id = Uuid::new_v4().to_string();
        let times = self.times();
        let begun = work.begin(&id, goal_id, local, self.estimates(), times);
        if !self.wrote(begun)? {
            // the planner picks another one once this does not fit at all
            let reason = "The next frame would not end in time".into();
            self.idle(reason, None).await?;
            return Ok(false);
        }
        let ready = self
            .get_ready(work, &id, (&target, &recipe), &on, requested && due)
            .await;
        let ready = match ready {
            Ok(true) if self.ops.wanted() == Wanted::Frames && self.shared.queued().is_none() => {
                self.see_to_it(&recipe, &on).await
            }
            Ok(true) => Ok(false),
            other => other,
        };
        let ready = if matches!(ready, Ok(true)) && self.shared.invalid().await {
            self.limits_changed = true;
            Err(Miss::Pause("Site or limits changed".into()))
        } else {
            // A late change during filter selection or focus needs another decision.
            ready
                .map(|ready| {
                    ready && self.ops.wanted() == Wanted::Frames && self.shared.queued().is_none()
                })
                .and_then(|ok| {
                    if !ok
                        || self.ops.turned()
                        || self.shared.change(work, now_ms()) == Change::Other
                    {
                        return Ok(false);
                    }
                    self.supported(work)
                })
        };
        if !matches!(ready, Ok(true)) {
            // one whose end nobody knows stays open, and ends this work
            if let Err(e) = work.close(&id) {
                tracing::warn!(error = %e, "the plan's ledger");
            }
            return ready;
        }
        let (capture, times) = (Uuid::new_v4().to_string(), self.times());
        let reserved = work.reserve(&id, &capture, times);
        if !self.wrote(reserved)? {
            let closed = work.close(&id);
            self.wrote(closed)?;
            return Ok(false);
        }
        let listener = self.clouds.listen(&self.ops);
        self.step(PlanStep::Exposing);
        let began = Instant::now();
        let name = Some(target.name.clone());
        let metadata = capture_device::Metadata {
            plan_capture_id: Some(capture.clone()),
            plan_series: self
                .shared
                .lock()
                .run
                .as_ref()
                .map(|run| (run.started_at_ms, goal_id.to_owned())),
            site: Some((self.site.latitude_degrees, self.site.longitude_degrees)),
            target: Some((on.ra_hours * 15., on.dec_degrees)),
            ..Default::default()
        };
        let taken = self
            .ops
            .expose(
                seconds,
                ImageType::Light,
                name,
                Some(metadata),
                Some(settings),
                &self.policy_holds(),
            )
            .await;
        if let Err(DeviceError::Storage(reason)) = &taken {
            // Leave the reservation open until the writer reports a
            // receipt, including when the daemon stops during the hold.
            if self.ops.wanted() == Wanted::Frames {
                self.shared.pause_for(Some(reason.clone()))?;
            }
            self.pending_save = Some(work.clone());
            return Ok(false);
        }
        let taken = self.judged(taken.map_err(Miss::from));
        let elapsed = began.elapsed().as_millis() as u64;
        let result = if matches!(taken, Ok(None)) {
            let reason = if self.ops.wanted().paused() {
                "Equipment hold. Light interrupted"
            } else {
                "Guide star lost. Light interrupted"
            };
            Err(work::Miss::Failed(reason.into()))
        } else {
            outcome(&taken, |_| true)
        };
        let recorded = work.exposed(&capture, elapsed, result);
        self.wrote(recorded)?;
        let Some(saved) = taken? else {
            return Ok(false);
        };
        self.failures = 0;
        self.drift.captured(&saved);
        *self.undithered.entry(recipe.filter_id).or_default() += 1;
        self.shared
            .taken(&capture, goal_id, &target.name, saved.capture_id);
        self.clouds.saved(&self.ops, &on, &saved, listener).await;
        self.light_saved(work, &target.id).await?;
        Ok(true)
    }

    /// Does what the planner wants before the frame. False if it, or a
    /// person, wants something else instead.
    async fn get_ready(
        &mut self,
        work: &Arc<Work>,
        id: &str,
        what: (&Target, &Recipe),
        on: &CenterOn,
        flip_requested: bool,
    ) -> Result<bool, Miss> {
        loop {
            if self.ops.wanted() != Wanted::Frames {
                return Ok(false);
            }
            let times = self.times();
            let next = work.advance(id, times);
            let command = match self.wrote(next)? {
                Next::Run(command) => command,
                Next::ReadyToReserve { .. } => {
                    if self.shared.take_action(PlanAction::Dither)?.is_some() {
                        let went = self.operate(&Operation::Dither, what.0, on).await;
                        return self.intervention_result(went, true);
                    }
                    return Ok(true);
                }
                Next::InFlight { .. } | Next::Decision(_) => return Ok(false),
            };
            let manual = match &command.operation {
                Operation::Center { .. } => self
                    .shared
                    .take_action(if flip_requested {
                        PlanAction::Flip
                    } else {
                        PlanAction::Recenter
                    })?
                    .is_some(),
                Operation::Dither => self.shared.take_action(PlanAction::Dither)?.is_some(),
                _ => false,
            };
            let began = Instant::now();
            let went = if self.ops.wanted() != Wanted::Frames
                || (!manual
                    && matches!(command.operation, Operation::Dither)
                    && capture_types::RunPolicy::Dither.paused(&self.policy_holds(), now_ms()))
                || (flip_requested
                    && matches!(command.operation, Operation::Center { .. })
                    && !manual)
            {
                Ok(false)
            } else {
                self.operate(&command.operation, what.0, on).await
            };
            let went = self.judged(went);
            let elapsed = began.elapsed().as_millis() as u64;
            let (now, _) = self.times();
            let ended = outcome(&went, |went| *went);
            let told = work.completed(&command, now, elapsed, ended);
            self.wrote(told)?;
            if !self.intervention_result(
                went,
                manual
                    || matches!(command.operation, Operation::Dither)
                        && self.settings.mount_dither.is_some(),
            )? {
                return Ok(false);
            }
        }
    }

    /// An uncertain pulse or an operator's failed request needs inspection.
    /// The ledger has already received the actual result.
    fn intervention_result(&self, result: Result<bool, Miss>, hold: bool) -> Result<bool, Miss> {
        if hold
            && self.ops.wanted() == Wanted::Frames
            && !self.ops.overruled()
            && let Err(e) = &result
        {
            let reason = match e {
                Miss::Pause(reason) => reason.clone(),
                Miss::Failed(e) => e.to_string(),
            };
            self.shared.pause_for(Some(reason))?;
            return Ok(false);
        }
        result
    }

    async fn operate(
        &mut self,
        operation: &Operation,
        target: &Target,
        on: &CenterOn,
    ) -> Result<bool, Miss> {
        // it may have been while PSF Guard was asked
        self.ops.check()?;
        self.safe()?;
        match operation {
            Operation::Unpark => {
                self.step(PlanStep::Unparking);
                self.ops.park(false).await?;
                Ok(true)
            }
            Operation::Center { .. } => {
                self.step(PlanStep::Centering);
                self.on = None;
                self.undithered.clear();
                let flip = self.settings.flip.as_ref();
                self.ops.center(on, flip).await?;
                self.drift.centered();
                self.on = Some((target.id.clone(), on.clone()));
                Ok(self.ops.wanted() == Wanted::Frames)
            }
            Operation::BeforeTarget => self.guide().await,
            Operation::Dither => {
                self.step(PlanStep::Dithering);
                if let Some(settings) = self.settings.mount_dither {
                    if !self.ops.mount_dither(settings).await? {
                        return Ok(false);
                    }
                    self.undithered.clear();
                    return Ok(true);
                }
                let guide = self.settings.guide.as_ref();
                let dither = guide.and_then(|guide| guide.dither.as_ref());
                let pixels = dither.map_or(DITHER, |dither| dither.pixels);
                // the guiding may have ended since
                if !self.guide().await? || !self.ops.dither(pixels).await? {
                    return Ok(false);
                }
                self.undithered.clear();
                Ok(true)
            }
            Operation::SwitchFilter { filter_id } => {
                self.step(PlanStep::Preparing);
                if let Some(slot) = report::slot(filter_id) {
                    self.ops.select_slot(slot).await?;
                }
                Ok(true)
            }
            // Validate preparation here. Apply it under the same camera
            // command as the light, after any intervening focus frames.
            Operation::SetReadoutMode { mode } => match self.ops.camera().snapshot().state {
                Some(DeviceState::Camera(c)) if c.modes.readout_modes.contains(mode) => Ok(true),
                _ => Err(failed(format!("The camera has no readout mode {mode}"))),
            },
        }
    }

    /// Sees that something guides, if that is wanted.
    async fn guide(&mut self) -> Result<bool, Miss> {
        let Some(guide) = self.settings.guide.clone() else {
            return Ok(true);
        };
        self.step(PlanStep::Guiding);
        match self.ops.guide(&guide).await {
            Err(Miss::Pause(reason))
                if self.ops.wanted() == Wanted::Frames && !self.ops.overruled() =>
            {
                self.shared.pause_for(Some(reason))?;
                Ok(false)
            }
            result => result,
        }
    }

    /// What has to be right as the frame begins, whatever the plan says.
    async fn see_to_it(&mut self, recipe: &Recipe, on: &CenterOn) -> Result<bool, Miss> {
        if !self.guide().await? {
            return Ok(false);
        }
        self.step(PlanStep::Preparing);
        if !self.ops.free().await? {
            return Ok(false);
        }
        self.safe()?;
        if !self.at_target().await? || self.ops.wanted() != Wanted::Frames {
            return Ok(false);
        }
        self.safe()?;
        if let Some(request) = self.shared.take_focus()? {
            if let Err(trouble) = self.ops.focus_once(request).await {
                if self.ops.wanted() == Wanted::Frames
                    && !self.ops.overruled()
                    && let Miss::Pause(reason) = &trouble
                {
                    self.shared.pause_for(Some(reason.clone()))?;
                    return Ok(false);
                }
                return Err(trouble);
            }
        } else if self.ops.wanted() == Wanted::Frames
            && let Err(trouble) = self.ops.focus(&self.policy_holds()).await
        {
            if !self.ops.overruled()
                && let Miss::Pause(reason) = &trouble
                && self.ops.wanted() == Wanted::Frames
            {
                self.shared.pause_for(Some(reason.clone()))?;
                return Ok(false);
            }
            return Err(trouble);
        }
        if self.ops.wanted() != Wanted::Frames {
            return Ok(false);
        }
        self.ops.check()?;
        self.safe()?;
        if self.ops.stalled() {
            return Err(Miss::Pause("The mount no longer tracks".into()));
        }
        // A solve can arrive during a filter change, guiding or autofocus.
        // Replan before reserving a light at a displaced pointing.
        if self.drift.correction_due(&self.shared.rig, on)
            && !capture_types::RunPolicy::Drift.paused(&self.policy_holds(), now_ms())
        {
            return Ok(false);
        }
        if let Err(e) = self.ops.camera().may(&capture_types::DeviceCommand::look(
            recipe.exposure_ms as f64 / 1000.,
        )) {
            self.shared.pause_for(Some(e.to_string()))?;
            return Ok(false);
        }
        if !self.ops.temperature_ready(self.settings.cooling) {
            return Ok(false);
        }
        let seconds = recipe.exposure_ms as f64 / 1000.0;
        match &self.settings.flip {
            // all of that took its time
            Some(flip) => Ok(self.ops.fits(on, flip, seconds)?),
            None => Ok(true),
        }
    }

    /// Parks, and gives PSF Guard what is left to tell.
    async fn finish(&mut self) {
        self.ops.stop_guiding().await;
        let mut parked = false;
        // what is stopped for safety on its way has another chance
        for _ in 0..PARKS {
            if self.ops.overruled()
                && let Err(e) = self.ops.recover().await
            {
                tracing::warn!(error = %NoWork::Miss(e), "the mount is left to whoever stopped it");
                break;
            }
            if !self.settings.park {
                break;
            }
            let went = self.ops.park(true).await;
            parked = went.is_ok();
            if let Err(e) = went {
                tracing::error!(error = %NoWork::Miss(e), "the mount did not park");
            }
            if !self.ops.overruled() {
                break;
            }
        }
        if !parked {
            let rested = self.rest().await;
            if let Err(e) = &rested {
                tracing::error!(error = %e, "the mount could not be stopped");
            }
            // PSF Guard must not hear that nothing moves
            if rested.is_err() || self.ops.mount_state().is_none_or(|m| m.slewing) {
                return;
            }
        }
        let work = self.shared.lock().work.clone();
        let whole = work.filter(|work| {
            parked
                && !self.broken
                && work.clean().unwrap_or(false)
                && self.shared.held(work).is_some_and(|h| !h.reconciling)
        });
        if let Err(e) = self.shared.give_back(whole.as_deref()).await {
            tracing::warn!(why = %e, "the plan's work is given back the next time");
        }
    }
}

/// Why the rig has no work.
pub(crate) enum NoWork {
    /// PSF Guard cannot be reached.
    Away(String),
    /// It gives none, or what it gives cannot be used.
    Not(String),
    /// The rig is not ready to give back what it has.
    Miss(Miss),
}

impl std::fmt::Display for NoWork {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Away(why) | Self::Not(why) | Self::Miss(Miss::Pause(why)) => f.write_str(why),
            Self::Miss(Miss::Failed(e)) => e.fmt(f),
        }
    }
}

impl From<Trouble> for NoWork {
    fn from(trouble: Trouble) -> Self {
        let why = trouble.to_string();
        match trouble {
            Trouble::Unreachable(_) | Trouble::Forgotten => Self::Away(why),
            Trouble::Refused { status, .. } if status.is_server_error() => Self::Away(why),
            _ => Self::Not(why),
        }
    }
}

#[test]
fn safety_changed_during_a_plan_decision_takes_priority_over_grading() {
    let plan = |verdict: SafetyVerdict, attended| {
        current_wait(&verdict, attended, why("pending_assessment"), Some(123))
    };
    let unwatched = SafetyVerdict::Unwatched {};
    assert!(plan(unwatched.clone(), false).0.contains("Nothing watches"));
    assert_eq!(
        plan(unwatched, true),
        (why("pending_assessment"), Some(123))
    );
    let unsafe_now = SafetyVerdict::Unsafe {
        reason: "Roof closed".into(),
    };
    assert!(plan(unsafe_now, true).0.contains("Roof closed"));
    assert_eq!(
        plan(SafetyVerdict::Settling { until_ms: 321 }, false).1,
        Some(321)
    );
}
