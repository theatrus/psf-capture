//! PSF Guard as the rig's Director.
//!
//! PSF Guard plans: it knows the projects, how many frames of each they
//! still want, and which the sky allows. This crate pairs the rig with one,
//! tells it what equipment the rig has, shows it what the rig does, and gets
//! the plan. PSF Guard takes a rig as a client that asks, so nothing has to
//! reach the rig from outside.
//!
//! It is the same tie N.I.N.A.'s Director plugin has, with the same types,
//! which come from PSF Guard's own repository. So does the planner that
//! picks each frame, which runs here: the rig goes on with its plan when PSF
//! Guard cannot be reached.
//!
//! A plan starts for one night at an operator's request or under an
//! explicitly enabled nightly schedule on a monitored rig.

use capture_device::frame::now_ms;
use capture_device::{DeviceError, Rig};
use capture_session::{ExposureRuns, Wanted};
use capture_types::{
    DeviceClass, DeviceCommand, DeviceId, DeviceState, DirectorLink, DirectorPairing, DirectorPlan,
    DirectorSettings, DirectorState, EquipmentReport, EventKind, FrameUploads, JournalEntry,
    JournalRecord, PlanRun, PlanStage, PlanStart, PlanStep, SafetyVerdict,
};
use changed::Change;
use client::{Client, Issued, Pulled, Report, Trouble};
use kept::{Held, Kept, Pairing, Running, Standing, Upload};
use night::Night;
use psf_guard_director_core::visibility::Site;
use serde_json::{Value, json};
use session::{LATE_MS, NoWork, RESTARTS, Session};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;
use tokio::sync::{Notify, watch};
use uuid::Uuid;
use work::{Recovered, Work};

mod changed;
mod client;
mod guard;
mod intervention;
mod kept;
mod live;
mod moonlight;
mod nightly;
mod policy;
use capture_astro::night;
pub use live::LiveTarget;
mod plan;
mod recipe;
mod report;
mod session;
mod transfer;
mod uploads;
mod work;

/// How often PSF Guard is asked, and told what the rig does.
const EVERY: Duration = Duration::from_secs(60);
/// The same while the rig carries its plan out.
const OFTEN: Duration = Duration::from_secs(15);
/// How long what it is told holds, in milliseconds, before it counts as old.
const FRESH_MS: u64 = 150_000;
/// The longest filter name, in bytes.
const LONGEST_NAME: usize = 100;
/// The longest exposure to centre with, in seconds.
const LONGEST_CENTERING: f64 = 60.0;
/// The furthest below the horizon the Sun can be asked to be. The sky gets
/// no darker.
const DARKEST: f64 = 18.0;
/// Among how many of the newest frames one of the plan's is looked for.
const RECENT: usize = 50;

fn rejected(why: impl Into<String>) -> DeviceError {
    DeviceError::Rejected(why.into())
}

/// When a plan's run does things. The defaults are for a real night.
#[derive(Debug, Clone)]
pub struct Timing {
    /// How long to wait after each failure in a row. The last one is for all
    /// that follow.
    pub waits: Vec<Duration>,
    /// Dusk and dawn, in milliseconds since the Unix epoch, instead of the
    /// Sun's.
    pub night: Option<(u64, u64)>,
    /// How long a step before a frame is reckoned to take at most, when the
    /// planner looks for one that ends before dawn.
    pub longest_step: Duration,
    /// How long a daemon that is back waits before it goes on.
    pub back: Duration,
    /// Maximum time between decisions for an idle planner.
    pub look: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            waits: session::WAITS.into(),
            night: None,
            longest_step: Duration::from_secs(600),
            back: Duration::from_secs(60),
            look: Duration::from_secs(60),
        }
    }
}

/// The rig's tie to PSF Guard.
#[derive(Clone)]
pub struct Director {
    shared: Arc<Shared>,
}

struct Shared {
    rig: Arc<Rig>,
    runs: Arc<ExposureRuns>,
    timing: Timing,
    /// What a person wants of the plan's run.
    wanted: watch::Sender<Wanted>,
    client: Result<Client, Trouble>,
    /// Tells this run of the daemon from others.
    session: Uuid,
    now: Mutex<Now>,
    setup: std::sync::OnceLock<(Option<PathBuf>, guard::Bounds)>,
    setup_key: std::sync::OnceLock<String>,
    schedule_changed: Notify,
    /// Held while PSF Guard is spoken to, so that two answers cannot
    /// overtake each other.
    speaking: tokio::sync::Mutex<()>,
    /// Asks for the next look now rather than when it is due.
    wake: Notify,
    /// PSF Guard has another plan than before, or none any more.
    changed: Notify,
    /// Another frame waits to be sent.
    sends: Notify,
    upload_rate: transfer::Rate,
    closing: watch::Sender<bool>,
    policy_timers: Mutex<Vec<policy::Timer>>,
}

struct Now {
    /// Where to keep [`Kept`]. None keeps it only as long as the daemon runs.
    folder: Option<PathBuf>,
    kept: Kept,
    /// What PSF Guard was last told of the equipment, and whether it took it.
    told: Option<(Report, bool)>,
    /// Why it has not been told.
    waits: String,
    reached_at_ms: Option<u64>,
    problem: Option<String>,
    issued: Option<(Box<Issued>, String)>,
    plan: Option<DirectorPlan>,
    no_plan: Option<String>,
    /// When PSF Guard last said which plan it has.
    pulled_at_ms: u64,
    checked_clock_ms: Option<u64>,
    /// The last of the work's events that this plan counts.
    counted: Option<u64>,
    /// Where the rig stands, as its own setup has it.
    site: Option<Site>,
    /// The work the rig has, once it began.
    work: Option<Arc<Work>>,
    run: Option<PlanRun>,
    /// What became of the frames sent since the daemon started.
    uploads: FrameUploads,
}

impl Now {
    fn new(folder: Option<PathBuf>, kept: Kept) -> Self {
        Self {
            folder,
            kept,
            told: None,
            waits: "PSF Guard has not been reached yet".into(),
            reached_at_ms: None,
            problem: None,
            issued: None,
            plan: None,
            no_plan: None,
            pulled_at_ms: 0,
            checked_clock_ms: None,
            counted: None,
            site: None,
            work: None,
            run: None,
            uploads: FrameUploads::default(),
        }
    }

    /// Forgets all that PSF Guard said.
    fn anew(&mut self) {
        let next = Self::new(self.folder.take(), std::mem::take(&mut self.kept));
        let last = std::mem::replace(self, next);
        self.site = last.site;
        self.work = last.work;
        self.run = last.run;
        self.uploads = last.uploads;
    }

    /// Whether the rig carries its plan out.
    fn runs(&self) -> bool {
        self.run.as_ref().is_some_and(|run| !run.stage.ended())
    }

    /// Changes what is kept, once it is on the disk.
    fn keep(&mut self, change: impl FnOnce(&mut Kept)) -> std::io::Result<()> {
        let mut kept = self.kept.clone();
        change(&mut kept);
        if let Some(folder) = &self.folder {
            kept.save(folder)?;
        }
        self.kept = kept;
        Ok(())
    }
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Now> {
        self.now.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn state(&self) -> DirectorState {
        let now = self.lock();
        let link = now.kept.pairing.as_ref().map(|pairing| DirectorLink {
            address: pairing.address.clone(),
            in_the_open: client::in_the_open(&pairing.address),
            reached_at_ms: now.reached_at_ms,
            problem: now.problem.clone(),
            report: match &now.told {
                Some((_, true)) => EquipmentReport::Taken {},
                Some((_, false)) => EquipmentReport::Offered {},
                None => EquipmentReport::Waiting {
                    reason: now.waits.clone(),
                },
            },
        });
        DirectorState {
            nightly: now.kept.nightly.as_ref().map(nightly::Schedule::shown),
            link,
            camera: report::camera(&self.rig, &now.kept.settings),
            settings: now.kept.settings.clone(),
            plan: now.plan.clone(),
            no_plan: now.no_plan.clone(),
            run: now.run.clone(),
            uploads: FrameUploads {
                limit_kib_s: (now.kept.upload_limit_kib_s != 0)
                    .then_some(now.kept.upload_limit_kib_s),
                waiting: u32::try_from(now.kept.uploads.len()).unwrap_or(u32::MAX),
                ..now.uploads.clone()
            },
        }
    }

    fn publish(&self) {
        let director = Box::new(self.state());
        self.rig.bus().publish(EventKind::Director { director });
    }

    fn record(&self, record: JournalRecord) {
        if let Err(e) = self.rig.record(record) {
            tracing::error!(error = %e, "journal");
        }
    }

    fn client(&self) -> Result<&Client, DeviceError> {
        let failed = |e: &Trouble| DeviceError::Failed(e.to_string());
        self.client.as_ref().map_err(failed)
    }

    /// Exposures whose plan leaves gain and offset to the camera are taken
    /// with what it was set to when it first said so, until someone says
    /// otherwise.
    fn settings(&self) -> DirectorSettings {
        let mut now = self.lock();
        let mut settings = now.kept.settings.clone();
        let camera = report::camera(&self.rig, &settings);
        if let Some(state) = camera.and_then(|camera| report::camera_state(&self.rig, &camera)) {
            settings.gain = settings.gain.or(state.gain.map(|g| g.value));
            settings.offset = settings.offset.or(state.offset.map(|o| o.value));
        }
        if settings != now.kept.settings
            && let Err(e) = now.keep(|kept| kept.settings = settings.clone())
        {
            tracing::error!(error = %e, "the gain and offset for plans could not be kept");
        }
        settings
    }

    /// Whom the rig is paired with, and what to reach it with.
    fn paired(&self) -> Result<(&Client, Pairing, Uuid), NoWork> {
        let client = self.client.as_ref();
        let client = client.map_err(|e| NoWork::Not(e.to_string()))?;
        let now = self.lock();
        match (&now.kept.pairing, now.kept.profile_id) {
            (Some(pairing), Some(profile)) => Ok((client, pairing.clone(), profile)),
            _ => Err(NoWork::Not("The rig is not paired with a PSF Guard".into())),
        }
    }

    /// Tells PSF Guard of the equipment if it does not know it yet, what the
    /// plan's work came to, and what the rig does, and gets the plan if it
    /// is another one. Fails if PSF Guard cannot be reached.
    async fn look(&self) -> Result<(), NoWork> {
        let _alone = self.speaking.lock().await;
        let Ok((client, pairing, profile)) = self.paired() else {
            return Ok(());
        };
        let result = self.exchange(client, &pairing, profile).await;
        let mut away = Ok(());
        {
            let mut now = self.lock();
            if now.kept.pairing.as_ref() != Some(&pairing) {
                return Ok(());
            }
            match result {
                Ok(()) => {
                    if now.problem.take().is_some() {
                        tracing::info!("PSF Guard answers again");
                    }
                    now.reached_at_ms = Some(now_ms());
                }
                Err(trouble) => {
                    let problem = trouble.to_string();
                    if now.problem.as_ref() != Some(&problem) {
                        tracing::warn!(%problem, "PSF Guard");
                    }
                    now.problem = Some(problem);
                    if let why @ NoWork::Away(_) = trouble.into() {
                        away = Err(why);
                    }
                }
            }
        }
        self.publish();
        if away.is_ok() {
            self.finish_offline().await?;
        }
        away
    }

    /// Called with the coordinator lock held. Replay the original ledger,
    /// then retire that allocation exactly once. A moved telescope no
    /// longer qualifies for a parked release, so reconcile it instead.
    async fn finish_offline(&self) -> Result<(), NoWork> {
        let (work, camera) = {
            let now = self.lock();
            if now.runs() || !now.kept.work.as_ref().is_some_and(|w| w.finishing) {
                return Ok(());
            }
            let work = now
                .work
                .clone()
                .ok_or_else(|| NoWork::Not("Check the pending ledger".into()))?;
            (work, report::camera(&self.rig, &now.kept.settings))
        };
        let parked = camera
            .and_then(|id| self.rig.behind(&id, DeviceClass::Mount))
            .is_some_and(|m| {
                matches!(m.snapshot().state,
                Some(DeviceState::Mount(mount)) if mount.parked && !mount.slewing)
            });
        let whole = parked
            && work.clean().unwrap_or(false)
            && self.held(&work).is_some_and(|h| !h.reconciling);
        self.return_work(whole.then_some(&work)).await
    }

    async fn exchange(
        &self,
        client: &Client,
        pairing: &Pairing,
        profile: Uuid,
    ) -> Result<(), Trouble> {
        let settings = self.settings();
        let mut equipment_changed = false;
        match report::report(&self.rig, &settings, pairing.rig_id) {
            Ok(report) => {
                let known = matches!(&self.lock().told, Some((told, _)) if *told == report);
                if !known {
                    let taken = client.report(pairing, profile, &report, now_ms()).await?;
                    tracing::info!(taken, "PSF Guard was told of the equipment");
                    self.lock().told = Some((report, taken));
                    equipment_changed = true;
                }
            }
            Err(waits) => self.lock().waits = waits,
        }
        // one that it does not take must not keep the plan away
        let told = self.tell(client, pairing, profile).await;
        if let Err(e @ (Trouble::Unreachable(_) | Trouble::Forgotten)) = told {
            return Err(e);
        }
        let counted = told.as_ref().ok().copied().flatten();
        let (status, revision, tag) = {
            let status = self.status(&settings);
            let now = self.lock();
            let issued = now.issued.as_ref();
            let revision = issued.map(|(issued, _)| issued.revision.clone());
            (status, revision, issued.map(|(_, tag)| tag.clone()))
        };
        let sent = now_ms();
        let received = client
            .status(
                pairing,
                profile,
                self.session,
                revision.as_deref(),
                status,
                sent,
            )
            .await?;
        if let Some(ms) = received {
            self.compare_clock(sent, ms, now_ms())?;
        }
        self.lock().checked_clock_ms = received.map(|_| sent);
        if self.lock().kept.clock_wrong {
            return Err(Trouble::Odd(guard::CHECK_CLOCK.into()));
        }
        // the report's standing changes when someone accepts it over there,
        // which shows only in the plan
        let pulled = client.program(pairing, profile, tag.as_deref()).await?;
        let mut now = self.lock();
        now.pulled_at_ms = now_ms();
        now.counted = counted;
        let another = !matches!(pulled, Pulled::Unchanged);
        match pulled {
            Pulled::Unchanged => {
                // The program ETag excludes local equipment state. A motor
                // that just reconnected can make the very same plan usable.
                if equipment_changed && let Some((issued, _)) = &now.issued {
                    let report = now
                        .told
                        .as_ref()
                        .map(|(r, _)| r)
                        .filter(|r| r.configuration == issued.program.configuration);
                    now.plan = Some(plan::shown(issued, report));
                }
            }
            Pulled::None(why) => {
                (now.issued, now.plan, now.no_plan) = (None, None, Some(why));
            }
            Pulled::New { issued, tag } => {
                let planned_for = &issued.program.configuration;
                let report = match &mut now.told {
                    Some((report, taken)) if report.configuration == *planned_for => {
                        *taken = true;
                        Some(&*report)
                    }
                    _ => None,
                };
                let plan = plan::shown(&issued, report);
                now.plan = Some(plan);
                (now.issued, now.no_plan) = (Some((issued, tag)), None);
            }
        }
        drop(now);
        if another {
            self.changed.notify_waiters();
        }
        told.map(|_| ())
    }

    /// Tells PSF Guard what it does not know yet of the work the rig has:
    /// how each frame ended, and each step before it. Returns the last event
    /// it knows of.
    async fn tell(
        &self,
        client: &Client,
        pairing: &Pairing,
        profile: Uuid,
    ) -> Result<Option<u64>, Trouble> {
        // not in one go, as `begun` takes the lock as well
        let work = self.lock().work.clone();
        let Some(work) = work.filter(|work| self.begun(work)) else {
            return Ok(None);
        };
        let own = |e: work::Broken| Trouble::Own(e.to_string());
        let odd = |e: serde_json::Error| Trouble::Odd(e.to_string());
        for path in ["checkin", "operations"] {
            loop {
                let Some(held) = self.held(&work) else {
                    return Ok(None);
                };
                let (last, page) = if path == "checkin" {
                    let events = work.events(held.events).map_err(own)?;
                    let page = serde_json::to_value(&events).map_err(odd)?;
                    (events.last().map(|e| e.sequence), page)
                } else {
                    let events = work.operations(held.operations).map_err(own)?;
                    let page = serde_json::to_value(&events).map_err(odd)?;
                    (events.last().map(|e| e.sequence), page)
                };
                let Some(last) = last else { break };
                let told = client.tell(pairing, profile, path, work.ledger_id, page);
                if told.await?.acknowledged_through < last {
                    return Err(Trouble::Odd("it does not have all it was told".into()));
                }
                let kept = self.lock().keep(|kept| {
                    if let Some(held) = kept.work.as_mut().filter(|held| held.id == work.id) {
                        match path {
                            "checkin" => held.events = last,
                            _ => held.operations = last,
                        }
                    }
                });
                // telling it the same again does no harm
                kept.map_err(|e| Trouble::Own(format!("What PSF Guard knows is not kept: {e}")))?;
            }
        }
        Ok(self.held(&work).map(|held| held.events))
    }

    /// What is kept of `work`, once PSF Guard knows that it began.
    fn held(&self, work: &Work) -> Option<Held> {
        let held = self.lock().kept.work.clone()?;
        (held.id == work.id && held.standing == Standing::Started).then_some(held)
    }

    fn begun(&self, work: &Work) -> bool {
        self.held(work).is_some()
    }

    /// Check-in may still need an old ledger after its authority to
    /// expose ended. Only a current, unreturned grant may run offline.
    fn may_expose(&self, work: &Work) -> bool {
        self.held(work)
            .is_some_and(|h| !h.finishing && !h.reconciling)
    }

    /// The equipment PSF Guard plans for, by the name it was told.
    fn planned_for(&self) -> Option<String> {
        match &self.lock().told {
            Some((report, true)) => Some(report.configuration.id.clone()),
            _ => None,
        }
    }

    /// Whether PSF Guard's plan has become another one than `work`.
    fn change(&self, work: &Work, now_ms: u64) -> Change {
        let now = self.lock();
        if now.no_plan.is_some() && now.pulled_at_ms > work.issued.issued_at_ms {
            return Change::Other;
        }
        let plan = now.issued.as_ref().map(|(issued, _)| issued);
        let Some(plan) = plan.filter(|p| p.issued_at_ms > work.issued.issued_at_ms) else {
            return Change::Same;
        };
        let Ok(saved) = work.saved() else {
            return Change::Same;
        };
        match changed::change(&work.issued, plan, &saved, now_ms, now.pulled_at_ms) {
            // it may only not count the newest frame yet
            Change::More if now.counted != work.last_event().ok() => Change::Same,
            change => change,
        }
    }

    fn folder(&self) -> Result<PathBuf, String> {
        let folder = self.lock().folder.clone();
        folder.ok_or_else(|| "The daemon has nowhere to keep a plan's work".into())
    }

    /// Writes down which work PSF Guard counts the rig as having.
    fn hold(&self, held: Option<Held>) -> Result<(), NoWork> {
        let kept = self.lock().keep(|kept| kept.work = held);
        kept.map_err(|e| NoWork::Not(format!("The plan's work could not be kept: {e}")))
    }

    fn stand(&self, standing: Standing) -> Result<(), NoWork> {
        let held = self.lock().kept.work.clone();
        self.hold(held.map(|held| Held { standing, ..held }))
    }

    /// Gives the rig's work back to PSF Guard, which has to hear all of it
    /// first. Only once nothing moves or exposes. `whole` is the work, if it
    /// ended in good order with the mount parked.
    async fn give_back(&self, whole: Option<&Work>) -> Result<(), NoWork> {
        let _alone = self.speaking.lock().await;
        if let Some(work) = whole {
            self.lock()
                .keep(|kept| {
                    if let Some(held) = kept.work.as_mut().filter(|h| h.id == work.id) {
                        held.finishing = true;
                    }
                })
                .map_err(|e| NoWork::Not(format!("Could not keep the terminal receipt. {e}")))?;
        }
        self.return_work(whole).await
    }

    async fn return_work(&self, whole: Option<&Work>) -> Result<(), NoWork> {
        let (client, pairing, profile) = self.paired()?;
        let Some(held) = self.lock().kept.work.clone() else {
            return Ok(());
        };
        let told = match self.tell(client, &pairing, profile).await {
            Ok(_) => true,
            Err(e @ (Trouble::Unreachable(_) | Trouble::Forgotten)) => return Err(e.into()),
            // A temporary outage during check-in has not transferred
            // authority. Keep the terminal ledger for a parked release.
            Err(e @ Trouble::Refused { status, .. }) if status.is_server_error() => {
                return Err(e.into());
            }
            Err(e) => {
                tracing::error!(error = %e, "PSF Guard does not take what the plan came to");
                false
            }
        };
        let last = whole.filter(|_| told).and_then(|w| w.last_event().ok());
        let released = match whole.zip(last) {
            Some((work, last)) => {
                let released = client.release(&pairing, profile, held.id, work.ledger_id, last);
                match released.await {
                    Err(Trouble::Refused { status, message }) if !status.is_server_error() => {
                        tracing::warn!(message, "PSF Guard does not count the work as done");
                        false
                    }
                    other => other.map(|()| true)?,
                }
            }
            None => false,
        };
        if !released {
            // Mark this durably before Guard could have retired the grant.
            if !held.reconciling {
                self.hold(Some(Held {
                    reconciling: true,
                    ..held.clone()
                }))?;
            }
            client.reconcile(&pairing, profile, held.id).await?;
        }
        self.hold(None)?;
        let (folder, retired) = {
            let mut now = self.lock();
            (now.folder.clone().filter(|_| told), now.work.take())
        };
        if let Some(folder) = folder {
            Work::forget(&folder, held.id, retired.as_deref());
        }
        Ok(())
    }

    /// A filter's name, as PSF Guard was told of it.
    fn filter_name(&self, id: &str) -> String {
        let settings = self.lock().kept.settings.clone();
        let report = report::report(&self.rig, &settings, Uuid::nil());
        let name = report.ok().and_then(|mut r| r.filter_names.remove(id));
        name.unwrap_or_else(|| id.to_owned())
    }

    /// Changes the run under way, and publishes it. One that is to stop
    /// says so until it has.
    fn change_run(&self, change: impl FnOnce(&mut PlanRun)) {
        {
            let mut now = self.lock();
            let Some(run) = now.run.as_mut().filter(|run| !run.stage.ended()) else {
                return;
            };
            let stopping = matches!(run.stage, PlanStage::Stopping {});
            let pausing = matches!(run.stage, PlanStage::Pausing {});
            change(run);
            if stopping && !run.stage.ended() {
                run.stage = PlanStage::Stopping {};
            } else if pausing
                && !run.stage.ended()
                && !matches!(
                    run.stage,
                    PlanStage::Paused { .. } | PlanStage::Finishing {} | PlanStage::Stopping {}
                )
            {
                run.stage = PlanStage::Pausing {};
            }
        }
        self.publish();
    }

    fn ended(&self, stage: PlanStage) {
        let (PlanStage::Stopped { reason } | PlanStage::Done { reason }) = &stage else {
            return;
        };
        let reason = reason.clone();
        tracing::info!(reason, "the plan's run ended");
        // Snapshot readers and the event stream must agree. Keep the
        // terminal state private until its final count is in the journal.
        let mut now = self.lock();
        let Some(run) = now.run.as_mut() else { return };
        (run.stage, run.frame, run.focus_next) = (stage, None, None);
        run.action_next = None;
        run.choice = None;
        run.policy_holds.clear();
        run.target = None;
        run.cloud = None;
        let taken = run.taken;
        if let Err(e) = now.keep(|kept| kept.running = None) {
            tracing::error!(error = %e, "the end of the plan's run could not be kept");
        }
        self.record(JournalRecord::PlanEnded { reason, taken });
        drop(now);
        self.publish();
        self.wake.notify_one();
    }

    /// The newest frames in the journal, the newest first.
    fn saved(&self) -> Vec<JournalEntry> {
        let saved = self.rig.journal().recent_of("frame_saved", RECENT);
        saved.unwrap_or_else(|e| {
            tracing::error!(error = %e, "journal");
            Vec::new()
        })
    }

    /// Counts a frame that is on the disk, and has it sent.
    fn taken(&self, capture_id: &str, goal_id: &str, target: &str, issued: Option<u64>) {
        // A manual exposure can finish before this task wakes up. The
        // command receipt identifies exactly the file that belongs here.
        let saved = issued.and_then(|id| self.rig.journal().capture(id).ok().flatten());
        if let Some(JournalRecord::FrameSaved { file, sha256, .. }) = saved.map(|e| e.record) {
            self.have(Recovered {
                capture_id: capture_id.into(),
                goal_id: goal_id.into(),
                target: target.into(),
                file,
                sha256,
            });
        }
        self.count_frame();
    }

    fn count_frame(&self) {
        self.change_run(|run| run.taken += 1);
        let mut now = self.lock();
        let taken = now.run.as_ref().map_or(0, |run| run.taken);
        let kept = now.keep(|kept| {
            if let Some(running) = &mut kept.running {
                (running.taken, running.restarts) = (taken, 0);
            }
        });
        if let Err(e) = kept {
            tracing::warn!(error = %e, "how many frames the plan took is not kept");
        }
        drop(now);
        self.wake.notify_one();
    }

    fn have(&self, frame: Recovered) {
        self.record(JournalRecord::PlanFrame {
            capture_id: frame.capture_id,
            goal_id: frame.goal_id,
            target: frame.target,
            file: frame.file.clone(),
        });
        self.send(Upload {
            file: frame.file,
            sha256: frame.sha256,
        });
    }

    /// Opens the work the last daemon had. The run it left under way shows
    /// until [`Shared::go_on`] says what becomes of it.
    fn reopen(&self) {
        let now = self.lock();
        let (folder, held, mut running) = (
            now.folder.clone(),
            now.kept.work.clone(),
            now.kept.running.clone(),
        );
        let camera = report::camera(&self.rig, &now.kept.settings);
        drop(now);
        let held = held.filter(|held| held.standing == Standing::Started);
        if let Some((folder, held)) = folder.zip(held) {
            let opened = Work::open(&folder, held.id, now_ms()).and_then(|work| {
                if camera
                    .as_ref()
                    .is_some_and(|camera| self.rig.storage_clear(camera).is_err())
                {
                    return Ok((work, None));
                }
                let frame = work.recover(camera.as_ref(), &self.saved(), now_ms());
                frame.map(|frame| (work, frame)).map_err(|e| e.to_string())
            });
            match opened {
                Ok((work, frame)) => {
                    if let Some(frame) = frame {
                        self.have(frame);
                        if let Some(running) = &mut running {
                            running.taken += 1;
                            if let Err(e) = self.lock().keep(|k| k.running = Some(running.clone()))
                            {
                                tracing::error!(error=%e,"counting recovered frame");
                            }
                        }
                    }
                    self.lock().work = Some(Arc::new(work));
                }
                Err(e) => tracing::error!(error = e, "the plan's work cannot go on"),
            }
        }
        if let Some(running) = running {
            self.lock().run = Some(PlanRun {
                policy_holds: vec![],
                cloud: None,
                started_at_ms: running.since_ms,
                stage: if running.paused {
                    PlanStage::Pausing {}
                } else {
                    PlanStage::Waiting {
                        reason: "The daemon is starting".into(),
                        until_ms: None,
                    }
                },
                focus_next: running.focus_next,
                target: running.target,
                action_next: running.action_next,
                taken: running.taken,
                frame: None,
                choice: None,
            });
        }
    }

    /// Goes on with the run the last daemon left under way, or ends it.
    fn go_on(self: &Arc<Self>) {
        let Some(running) = self.lock().kept.running.clone() else {
            return;
        };
        if let Err(reason) = self.come_back(running) {
            self.ended(PlanStage::Stopped { reason });
        }
    }

    /// Why the run cannot go on, if not.
    fn come_back(self: &Arc<Self>, mut running: Running) -> Result<(), String> {
        if self
            .lock()
            .kept
            .work
            .as_ref()
            .is_some_and(|held| held.finishing)
        {
            return Err("Night ended. Waiting for PSF Guard".into());
        }
        let settings = self.settings();
        let Some((night, site)) = running.tonight.filter(|_| settings.resume) else {
            return Err("The daemon stopped during the plan".into());
        };
        if now_ms() > night.dawn_ms + LATE_MS {
            return Err(
                "The night was over before the daemon came back. See whether the mount is parked"
                    .into(),
            );
        }
        if running.restarts >= RESTARTS {
            return Err(format!(
                "The daemon came back {RESTARTS} times without a frame in between"
            ));
        }
        running.bounds.get_or_insert_with(|| self.bounds());
        running.restarts += 1;
        let (since_ms, attended) = (running.since_ms, running.attended);
        let camera = report::camera(&self.rig, &settings).ok_or("The rig has no camera")?;
        let ops = self.runs.lend(&camera, self.wanted.subscribe());
        let ops = ops.map_err(|e| e.to_string())?;
        // A crash can fall between persisting the rig hold and pausing
        // this plan. Never carry an old automatic decision past a hold.
        let mut now = self.lock();
        if self.runs.automation_hold().is_some() {
            running.paused = true;
            running
                .pause_reason
                .get_or_insert_with(|| "Equipment hold".into());
        }
        let paused = running.paused;
        if paused {
            self.wanted.send_replace(Wanted::Pause);
        }
        now.keep(|kept| kept.running = Some(running))
            .map_err(|e| format!("The plan's restart could not be kept: {e}"))?;
        drop(now);
        self.carry_out(Session::new(
            self.clone(),
            ops,
            settings,
            site,
            night,
            attended,
            Some(since_ms),
        ));
        Ok(())
    }

    fn carry_out(self: &Arc<Self>, session: Session) {
        let task = tokio::spawn(session.go());
        // one that crashed must not seem to go on
        let watching = self.clone();
        tokio::spawn(async move {
            if let Err(e) = task.await {
                tracing::error!(error = %e, "the plan's run crashed");
                let reason = "The plan's run crashed".into();
                watching.ended(PlanStage::Stopped { reason });
            }
        });
    }

    /// Whether the rig can begin a plan's frames with `camera`.
    fn ready(&self, camera: &DeviceId, settings: &DirectorSettings) -> Result<(), DeviceError> {
        self.runs.check_plan_routines(camera, settings)?;
        if let Some(device) = self.rig.get(&camera.0) {
            device.sky_path()?;
        }
        if self.lock().kept.clock_wrong {
            return Err(rejected(guard::CHECK_CLOCK));
        }
        self.rig.storage_clear(camera)?;
        {
            let now = self.lock();
            let issued = now
                .issued
                .as_ref()
                .map(|(p, _)| p.as_ref())
                .or_else(|| now.work.as_ref().map(|w| &w.issued));
            if let Some(p) = issued {
                recipe::validate(&self.rig, camera, p).map_err(rejected)?;
            }
        }
        if self.rig.behind(camera, DeviceClass::Mount).is_none() {
            return Err(rejected(format!("{camera} has no mount to point it")));
        }
        let images = self.rig.images();
        let images = images.ok_or_else(|| rejected("The rig has no folder to save images in"))?;
        images.ready().map_err(rejected)?;
        self.runs.check_cooling(camera, settings.cooling)?;
        if let Some(dither) = settings.mount_dither {
            self.runs
                .check_mount_dither(camera, dither, settings.guide.is_some(), true)?;
        }
        if let Some(guide) = &settings.guide {
            self.runs.check_guiding(camera, guide)?;
        }
        if let Some(flip) = &settings.flip {
            self.runs.check_flip(camera, flip)?;
        }
        Ok(())
    }

    /// What the rig does, in the words PSF Guard shows.
    fn status(&self, settings: &DirectorSettings) -> Value {
        let mut status = json!({ "phase": "Idle", "fresh_for_ms": FRESH_MS });
        let Some(camera) = report::camera(&self.rig, settings) else {
            return status;
        };
        let exposing = self.rig.get(&camera.0).and_then(|c| c.summary().running);
        if matches!(exposing, Some(DeviceCommand::Expose { .. })) {
            status["phase"] = json!("Exposing");
        }
        let run = self.lock().run.clone().filter(|run| !run.stage.ended());
        let mount = self.rig.behind(&camera, DeviceClass::Mount);
        if let Some(DeviceState::Mount(mount)) = mount.and_then(|m| m.snapshot().state) {
            let (ra, dec) = capture_astro::j2000(mount.ra_hours, mount.dec_degrees, now_ms());
            status["pointing"] = json!({ "ra_degrees": ra, "dec_degrees": dec });
            if mount.parked {
                status["phase"] = json!("Parked");
            }
        }
        if let Some(run) = run {
            let phase = match &run.stage {
                PlanStage::Working { step } => match step {
                    PlanStep::Asking => "Asking for work",
                    PlanStep::Unparking => "Unparking",
                    PlanStep::Centering => "Centering",
                    PlanStep::Guiding => "Guiding",
                    PlanStep::Dithering => "Dithering",
                    PlanStep::Preparing => "Preparing",
                    PlanStep::Exposing => "Exposing",
                },
                PlanStage::Waiting { reason, .. } => {
                    status["wait_reason"] = json!(reason);
                    "Waiting"
                }
                PlanStage::Retrying { reason, .. } => {
                    status["errors"] = json!([reason]);
                    "Trying again"
                }
                PlanStage::AwaitingFlip { .. } => "Waiting for the meridian flip",
                PlanStage::Pausing {} => "Pausing",
                PlanStage::Paused { .. } => "Paused",
                PlanStage::Stopping {} => "Stopping",
                _ => "Finishing",
            };
            status["phase"] = json!(phase);
            if let Some(frame) = &run.frame {
                status["goal_id"] = json!(frame.goal_id);
                status["target_name"] = json!(frame.target);
            }
        }
        status
    }
}

impl Director {
    /// `runs` lends the operations that plans are carried out with.
    pub fn new(rig: Arc<Rig>, runs: Arc<ExposureRuns>) -> Self {
        Self::with_timing(rig, runs, Timing::default())
    }

    pub fn with_timing(rig: Arc<Rig>, runs: Arc<ExposureRuns>, timing: Timing) -> Self {
        Self {
            shared: Arc::new(Shared {
                rig,
                runs,
                timing,
                wanted: watch::Sender::new(Wanted::Frames),
                client: Client::new(),
                session: Uuid::new_v4(),
                now: Mutex::new(Now::new(None, Kept::default())),
                setup: std::sync::OnceLock::new(),
                setup_key: std::sync::OnceLock::new(),
                schedule_changed: Notify::new(),
                speaking: tokio::sync::Mutex::default(),
                wake: Notify::new(),
                changed: Notify::new(),
                sends: Notify::new(),
                upload_rate: transfer::Rate::default(),
                closing: watch::Sender::new(false),
                policy_timers: Mutex::default(),
            }),
        }
    }

    /// Where the rig stands, by its own setup: its latitude and longitude in
    /// degrees, north and east positive. Else PSF Guard has to know.
    pub fn stands_at(&self, latitude: f64, longitude: f64) {
        self.shared.lock().site = Some(Site {
            latitude_degrees: latitude,
            longitude_degrees: longitude,
            elevation_meters: 0.0,
        });
    }

    /// Keeps the pairing, the settings and the plan's work in `folder`, and
    /// reads what is there.
    pub fn keep_in(&self, folder: PathBuf) {
        let kept = Kept::load(&folder).unwrap_or_else(|e| {
            let file = folder.join(kept::FILE);
            tracing::error!(file = %file.display(), error = %e, "the pairing with PSF Guard cannot be read, so the rig counts as not paired");
            Kept::default()
        });
        {
            let mut now = self.shared.lock();
            let site = now.site;
            self.shared.upload_rate.set(kept.upload_limit_kib_s);
            *now = Now::new(Some(folder), kept);
            now.site = site;
        }
        self.shared.reopen();
    }

    /// Stays in touch with PSF Guard until [`Director::close`], and goes on
    /// with the plan that the last daemon left under way.
    pub fn begin(&self) {
        self.shared.go_on();
        let shared = self.shared.clone();
        tokio::spawn(async move {
            let mut closing = shared.closing.subscribe();
            let looks = async {
                loop {
                    let _ = shared.look().await;
                    let runs = shared.lock().runs();
                    let every = if runs { OFTEN } else { EVERY };
                    let _ = tokio::time::timeout(every, shared.wake.notified()).await;
                }
            };
            tokio::select! {
                () = looks => {}
                () = shared.clone().send_all() => {}
                () = shared.clone().schedule_loop() => {}
                _ = closing.wait_for(|closing| *closing) => {}
            }
        });
    }

    /// Carries the plan out for the night under way, or for the next one.
    /// While it is not safe it waits. Something, or someone, has to know.
    pub fn start(&self, how: PlanStart) -> Result<DirectorState, DeviceError> {
        self.start_for(how, None)
    }

    fn start_for(
        &self,
        how: PlanStart,
        scheduled: Option<&nightly::Due>,
    ) -> Result<DirectorState, DeviceError> {
        let shared = &self.shared;
        shared.runs.check_automation()?;
        shared.paired().map_err(|e| rejected(e.to_string()))?;
        shared.folder().map_err(rejected)?;
        let settings = shared.settings();
        if shared
            .lock()
            .kept
            .work
            .as_ref()
            .is_some_and(|held| held.finishing)
        {
            shared.wake.notify_one();
            return Err(rejected("Waiting for PSF Guard to release the last plan"));
        }
        if shared.lock().runs() {
            return Err(rejected("The plan is being carried out already"));
        }
        let watched = shared.runs.safety().verdict() != SafetyVerdict::Unwatched {};
        if !how.attended && !watched {
            return Err(rejected(
                "Nothing watches the weather or the roof. Set up a safety source, or say \
                 that someone stays with the rig tonight",
            ));
        }
        let camera = report::camera(&shared.rig, &settings);
        let camera = camera.ok_or_else(|| rejected("The rig has no camera"))?;
        shared.ready(&camera, &settings)?;
        let site = shared.lock().observing_site();
        let site = site.ok_or_else(|| {
            rejected("Nobody knows where the rig is. Set its site up here or in PSF Guard")
        })?;
        let night = match shared.timing.night {
            Some((dusk_ms, dawn_ms)) => Night { dusk_ms, dawn_ms },
            None => night::night(site, now_ms(), settings.sun_below_degrees).map_err(rejected)?,
        };
        let bounds = shared.bounds();
        if shared.local_changed(&bounds) {
            return Err(rejected("Check site and limits. Restart the daemon"));
        }
        if let Some(due) = scheduled {
            shared.unattended(due, &settings, &camera, site, night)?;
        }
        let following = nightly::following(shared, night, &settings);
        let ops = shared.runs.lend(&camera, shared.wanted.subscribe())?;
        let started_at_ms = now_ms();
        {
            let mut now = shared.lock();
            shared.runs.check_automation()?;
            shared
                .runs
                .check_available(&camera, settings.guide.as_ref())?;
            // Recheck after the camera loan, while manual panel work
            // cannot race the transition to a live plan.
            shared.runs.check_pulse()?;
            if let Some(device) = shared.rig.get(&camera.0) {
                device.sky_path()?;
            }
            if now.runs() || now.kept.settings != settings {
                return Err(rejected("Check the current plan"));
            }
            if let Some(due) = scheduled {
                due.recheck(shared, &now, &settings, started_at_ms)?;
            }
            let running = Running {
                bounds: Some(bounds),
                since_ms: started_at_ms,
                taken: 0,
                tonight: Some((night, site)),
                restarts: 0,
                attended: how.attended,
                paused: false,
                pause_reason: None,
                focus_next: None,
                target: None,
                action_next: None,
            };
            now.keep(|kept| {
                nightly::claim(kept, night, started_at_ms, following);
                kept.running = Some(running);
            })
            .map_err(|e| DeviceError::Failed(format!("The plan's start could not be kept: {e}")))?;
            now.run = Some(PlanRun {
                policy_holds: vec![],
                cloud: None,
                started_at_ms,
                stage: PlanStage::Working {
                    step: PlanStep::Asking,
                },
                taken: 0,
                frame: None,
                choice: None,
                focus_next: None,
                target: None,
                action_next: None,
            });
            shared.wanted.send_replace(Wanted::Frames);
        }
        shared.schedule_changed.notify_one();
        shared.record(JournalRecord::PlanStarted {});
        shared.publish();
        shared.carry_out(Session::new(
            shared.clone(),
            ops,
            settings,
            site,
            night,
            how.attended,
            None,
        ));
        Ok(shared.state())
    }

    /// Stops carrying the plan out, once the frame under way is done. The
    /// mount stays where it is.
    pub fn stop(&self) -> Result<DirectorState, DeviceError> {
        let shared = &self.shared;
        if !shared.lock().runs() {
            return Err(rejected("The plan is not being carried out"));
        }
        shared.change_run(|run| {
            if !matches!(run.stage, PlanStage::Finishing {}) {
                run.stage = PlanStage::Stopping {};
            }
        });
        // before the run takes notice, which may be at once
        let state = shared.state();
        shared.wanted.send_replace(Wanted::End);
        Ok(state)
    }

    /// Fails while the plan is carried out, which needs things to stay as
    /// they are.
    fn at_rest(&self) -> Result<(), DeviceError> {
        match self.shared.lock().runs() {
            true => Err(rejected("The plan is being carried out. Stop it first")),
            false => Ok(()),
        }
    }

    /// Asks nothing more, as the daemon stops.
    pub fn close(&self) {
        self.shared.closing.send_replace(true);
    }

    pub fn state(&self) -> DirectorState {
        self.shared.state()
    }

    /// Redeems a pairing code. The rig is then this PSF Guard's, and no
    /// longer another's.
    pub async fn pair(&self, wanted: DirectorPairing) -> Result<DirectorState, DeviceError> {
        self.at_rest()?;
        let shared = &self.shared;
        let address = client::address(&wanted.address).map_err(rejected)?;
        let code = client::code(&wanted.code).map_err(rejected)?;
        let client = shared.client()?;
        {
            let _alone = shared.speaking.lock().await;
            // a code is spent by asking, so the file has to be there before
            let unkept = |e| DeviceError::Failed(format!("The pairing could not be kept: {e}"));
            let profile = {
                let mut now = shared.lock();
                let profile = now.kept.profile_id.unwrap_or_else(Uuid::new_v4);
                now.keep(|kept| kept.profile_id = Some(profile))
                    .map_err(unkept)?;
                profile
            };
            let paired = client.pair(&address, &code, profile).await;
            let pairing = paired.map_err(|e| match e {
                Trouble::Refused { message, .. } => rejected(message),
                other => DeviceError::Failed(other.to_string()),
            })?;
            let record = JournalRecord::DirectorPaired {
                address: pairing.address.clone(),
            };
            tracing::info!(address = %pairing.address, "paired with PSF Guard");
            let mut now = shared.lock();
            let (of, old) = ((pairing.catalog_id, pairing.rig_id), now.kept.work.clone());
            let another = now.kept.work_of != Some(of);
            now.keep(|kept| {
                kept.live.clear();
                kept.nightly = None;
                kept.pairing = Some(pairing);
                kept.work_of = Some(of);
                if another {
                    (kept.work, kept.uploads) = (None, Vec::new());
                }
            })
            .map_err(unkept)?;
            now.anew();
            if another {
                let retired = now.work.take();
                if let Some((folder, old)) = now.folder.as_ref().zip(old) {
                    Work::forget(folder, old.id, retired.as_deref());
                }
            }
            drop(now);
            shared.record(record);
            shared.sends.notify_one();
        }
        let _ = shared.look().await;
        Ok(shared.state())
    }

    /// Forgets the pairing. PSF Guard still lists the rig's credential,
    /// which someone has to remove there. Frames that were not sent wait
    /// for the rig to be paired with it again.
    pub async fn unpair(&self) -> Result<DirectorState, DeviceError> {
        self.at_rest()?;
        let shared = &self.shared;
        {
            let _alone = shared.speaking.lock().await;
            let mut now = shared.lock();
            if now.kept.pairing.is_none() {
                return Err(rejected("The rig is not paired with a PSF Guard"));
            }
            now.keep(|kept| {
                kept.pairing = None;
                kept.live.clear();
                kept.nightly = None;
            })
            .map_err(|e| {
                DeviceError::Failed(format!(
                    "The rig is still paired, since that could not be kept: {e}"
                ))
            })?;
            now.anew();
        }
        shared.record(JournalRecord::DirectorUnpaired {});
        shared.publish();
        Ok(shared.state())
    }

    /// Changes what plans need to know of the rig, and tells PSF Guard.
    pub fn set(&self, mut settings: DirectorSettings) -> Result<DirectorState, DeviceError> {
        self.at_rest()?;
        let seconds = settings.center_seconds;
        if !(seconds > 0.0 && seconds <= LONGEST_CENTERING) {
            return Err(rejected(format!(
                "An exposure to centre with takes up to {LONGEST_CENTERING} s"
            )));
        }
        if !(0.0..=DARKEST).contains(&settings.sun_below_degrees) {
            return Err(rejected(format!(
                "The Sun can be asked to be 0 to {DARKEST}° below the horizon"
            )));
        }
        if let Some(dither) = settings.mount_dither {
            ExposureRuns::validate_mount_dither(dither, settings.guide.is_some())?;
        }
        let dither = settings.guide.as_ref().and_then(|g| g.dither.as_ref());
        if dither.is_some_and(|dither| dither.every == 0) {
            return Err(rejected("Dithering is after every so many lights"));
        }
        let shared = &self.shared;
        if let Some(camera) = &settings.camera {
            self.is_camera(camera)?;
        }
        if let Some(filter) = settings.filter.take() {
            let filter = filter.trim();
            if filter.len() > LONGEST_NAME || filter.chars().any(char::is_control) {
                return Err(rejected("That cannot be a filter's name"));
            }
            settings.filter = (!filter.is_empty()).then(|| filter.to_owned());
        }
        shared
            .lock()
            .keep(|kept| {
                if kept.settings != settings {
                    nightly::pause(kept, "Plan settings changed");
                }
                kept.settings = settings;
            })
            .map_err(|e| DeviceError::Failed(format!("The settings could not be kept: {e}")))?;
        shared.publish();
        shared.wake.notify_one();
        shared.sends.notify_one();
        Ok(shared.state())
    }

    fn is_camera(&self, id: &DeviceId) -> Result<(), DeviceError> {
        let class = self.shared.rig.get(&id.0).map(|d| d.info().class);
        match class {
            Some(DeviceClass::Camera) => Ok(()),
            Some(_) => Err(rejected(format!("{id} is not a camera"))),
            None => Err(rejected(format!("The rig has no {id}"))),
        }
    }

    /// Asks PSF Guard now, rather than when the next look is due.
    pub async fn refresh(&self) -> Result<DirectorState, DeviceError> {
        if self.shared.lock().kept.pairing.is_none() {
            return Err(rejected("The rig is not paired with a PSF Guard"));
        }
        self.shared.sends.notify_one();
        let _ = self.shared.look().await;
        let state = self.shared.state();
        match state.link.as_ref().and_then(|link| link.problem.clone()) {
            Some(problem) => Err(DeviceError::Failed(problem)),
            None => Ok(state),
        }
    }
}
