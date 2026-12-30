//! What watches the weather and the roof, and what the rig does about it.
//!
//! Each source is an Alpaca device, asked by a task of its own. How far it
//! is believed follows the rules of Field Kit, the N.I.N.A. plugin; see
//! `evidence`. Every enabled source has to be safe. There is no vote.
//!
//! When one no longer is, the supervisor in `act` sees to the equipment,
//! whoever uses it: it gives up exposures, stops the mount and parks it, as
//! far as the source asks for. It closes a roof that it was told it may, and
//! never opens one. What takes frames by itself asks [`Safety::refuses`]
//! first.
//!
//! A roof that is not known to be open keeps the mount from moving, unless
//! the telescope fits under it. That holds for every command, a person's
//! too.

use alpaca::{Alpaca, Answer};
use capture_device::frame::now_ms;
use capture_device::{DeviceError, Guard, Rig};
use capture_types::{
    DeviceClass, DeviceCommand, EventKind, JournalRecord, RoofState, SafetyCause, SafetyDrill,
    SafetyKind, SafetyOverride, SafetyReading, SafetyResponse, SafetySettings, SafetySource,
    SafetySourceState, SafetyState, SafetyStep, SafetyTest, SafetyVerdict,
};
use evidence::Evidence;
use std::hash::{BuildHasher, Hasher};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::{Duration, Instant, SystemTime};
use tokio::sync::watch;
use tokio::task::AbortHandle;

mod act;
mod alpaca;
mod clearance;
pub use clearance::FlipWindow;
mod evidence;
mod follow;
mod limits;
mod opening;
mod rehearsal;
mod roof;

pub use roof::{Roof, RoofPace};

/// The file in the daemon's data folder.
pub const FILE: &str = "safety.json";
/// How often what is known is looked at, whether or not anything answers.
const LOOK: Duration = Duration::from_millis(250);
/// A computer that did nothing for so long was asleep.
const ASLEEP: Duration = Duration::from_secs(30);
/// The longest anyone may answer for a source, in minutes.
const LONGEST_OVERRIDE: f64 = 720.0;

/// How long things take. The defaults are for real equipment.
#[derive(Debug, Clone, Copy)]
pub struct Pace {
    /// How long to wait before a failed request is sent again. It doubles
    /// with each one in a row.
    pub first_wait: Duration,
    pub longest_wait: Duration,
    /// How long the mount has to park, and to stop.
    pub parks: Duration,
    pub stops: Duration,
    pub roof: RoofPace,
}

impl Default for Pace {
    fn default() -> Self {
        Self {
            first_wait: Duration::from_millis(500),
            longest_wait: Duration::from_secs(30),
            parks: Duration::from_secs(300),
            stops: Duration::from_secs(10),
            roof: RoofPace::default(),
        }
    }
}

impl Pace {
    /// How long to wait after so many failures in a row: between half of the
    /// time and all of it, so that many rigs do not ask at once.
    fn wait(&self, failures: u32) -> Duration {
        let factor = 1u32.checked_shl(failures.saturating_sub(1));
        let most = self.first_wait.saturating_mul(factor.unwrap_or(u32::MAX));
        // each hasher has keys of its own
        let random = std::hash::RandomState::new().build_hasher().finish();
        let share = 0.5 + (random as f64 / u64::MAX as f64) / 2.0;
        most.min(self.longest_wait).mul_f64(share)
    }
}

/// Why no frame is to be taken now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    pub reason: String,
    /// When that is over, if it is known.
    pub until_ms: Option<u64>,
}

/// What has to be done if the daemon dies.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Emergency {
    /// Every roof that is asked how it stands, if one of them may be closed.
    pub roofs: Vec<SafetySource>,
    /// It is being done, so nobody should wait for the daemon to come back.
    pub at_once: bool,
}

/// What someone asked for.
#[derive(Debug, Clone, Copy)]
struct Asked {
    wanted: SafetyResponse,
    cause: SafetyCause,
    /// Whether the cameras' coolers end, too.
    warm: bool,
}

enum Job {
    Protect(Asked),
    Open(Box<opening::Open>),
}

/// A startup hold is independent of weather. It cannot be overridden by
/// accepting conditions or ending a drill.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RestartHold {
    Checking,
    Review,
}

impl RestartHold {
    pub fn reason(self) -> &'static str {
        match self {
            Self::Checking => "Checking equipment after restart",
            Self::Review => "Review equipment in Run",
        }
    }

    fn allows(self, command: &DeviceCommand) -> bool {
        use DeviceCommand::*;
        match command {
            Abort {}
            | Park {}
            | Tracking { enabled: false }
            | Lamp { brightness: 0 }
            | CoolerOff {} => true,
            Expose { save: true, .. } => false,
            // Let a person make corrections while automatic work stays held.
            _ => self == Self::Review,
        }
    }
}

/// The rig's safety.
#[derive(Clone)]
pub struct Safety {
    shared: Arc<Shared>,
}

struct Shared {
    rig: Arc<Rig>,
    clearance: std::sync::OnceLock<clearance::Clearance>,
    local: limits::Local,
    pace: Pace,
    began: Instant,
    now: Mutex<Now>,
    verdict: watch::Sender<SafetyVerdict>,
    /// What has yet to be done with the equipment.
    owed: watch::Sender<Option<SafetyResponse>>,
    /// What someone wants done, whether or not it is safe.
    asked: watch::Sender<Option<Job>>,
    /// How often a person has stopped all of the rig.
    stops: AtomicU64,
    /// How often the supervisor has begun to see to the equipment.
    acts: AtomicU64,
    /// How many use the rig by themselves.
    enlisted: AtomicUsize,
    closing: watch::Sender<bool>,
}

/// One source, and what is known of it.
struct Watched {
    /// Tells its task from one it had before.
    id: u64,
    source: SafetySource,
    evidence: Evidence,
    /// Monotonic start of the last successful poll. Even a single failed
    /// attempt withdraws this evidence for an attended opening.
    fresh: Option<Duration>,
    answered_at_ms: Option<u64>,
    safe_at_ms: Option<u64>,
    /// Until when someone answers for it, by either clock.
    overridden: Option<(Duration, u64)>,
    /// Whether it was last known to be safe, as the journal has it.
    known: Option<bool>,
    /// It counts as unsafe, whatever it says, until that is seen to.
    drill: bool,
    task: Option<AbortHandle>,
    dome: Option<(Instant, capture_types::DomeStatus)>,
    observer: Option<AbortHandle>,
}

impl Watched {
    fn new(id: u64, source: SafetySource) -> Self {
        Self {
            id,
            evidence: Evidence::new(source.timing()),
            source,
            fresh: None,
            answered_at_ms: None,
            safe_at_ms: None,
            overridden: None,
            known: None,
            drill: false,
            task: None,
            dome: None,
            observer: None,
        }
    }

    /// Asks it nothing more.
    fn leave(&mut self) {
        if let Some(task) = self.observer.take() {
            task.abort();
        }
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }

    fn passes(&self) -> bool {
        !self.drill && (self.evidence.permits || self.overridden.is_some())
    }

    fn reason(&self) -> &str {
        match self.drill {
            true => "It counts as not safe, for a drill",
            false => &self.evidence.reason,
        }
    }

    /// Whether it asks for something to be done: from when it was known to
    /// be unsafe until it is safe again.
    fn asks(&self) -> bool {
        self.drill || (!self.passes() && self.known == Some(false))
    }

    /// Whether what is known of it still holds for `source`.
    fn same(&self, source: &SafetySource) -> bool {
        let what = |s: &SafetySource| (s.kind, s.address.clone(), s.device, s.connect, s.enabled);
        what(&self.source) == what(source)
            && self.source.timing() == source.timing()
            && self.source.limit == source.limit
            && self.source.simulated == source.simulated
            && self.source.follows == source.follows
    }

    fn state(&self) -> SafetySourceState {
        let e = &self.evidence;
        SafetySourceState {
            network: alpaca::address(&self.source.address)
                .ok()
                .and_then(|u| capture_types::NetworkLink::Bridge.for_host(u.host_str()?)),
            limit: self.source.limit,
            name: self.source.name.clone(),
            kind: self.source.kind,
            response: self.source.response,
            enabled: self.source.enabled,
            closes: self.source.closes,
            opens: self.source.opens,
            follows: self.source.follows,
            dome: None,
            drill: self.drill,
            phase: e.phase,
            permits: e.permits,
            reason: e.reason.clone(),
            reading: e.reading,
            answered_at_ms: self.answered_at_ms,
            safe_at_ms: self.safe_at_ms,
            failed_checks: e.failed_checks,
            unsafe_readings: e.unsafe_readings,
            safe_readings: e.safe_readings,
            overridden_until_ms: self.overridden.map(|(_, at_ms)| at_ms),
        }
    }
}

impl Drop for Watched {
    fn drop(&mut self) {
        self.leave();
    }
}

struct Now {
    restart: Option<RestartHold>,
    folder: Option<PathBuf>,
    /// Why nobody knows what should watch the rig.
    unreadable: Option<String>,
    settings: SafetySettings,
    watched: Vec<Watched>,
    last_id: u64,
    /// Whether all of them passed at the last look.
    safe: bool,
    /// It was unsafe, so plans wait a while once it no longer is.
    wary: bool,
    safe_since: Option<(Duration, u64)>,
    /// What was done with the equipment since a source asked for it.
    done: Option<SafetyResponse>,
    /// Whether that was more than to find it standing still. What could not
    /// be done then is still to be done later.
    acted: bool,
    /// The supervisor is at it.
    busy: bool,
    finish_cooling: bool,
    follow: follow::Follow,
    offer: Option<opening::Offer>,
    opening: Option<opening::Movement>,
    step: Option<SafetyStep>,
    /// A roof is being closed, or will be once the mount is parked. That is
    /// not safe, whatever it says of itself.
    closing: bool,
    /// So no mount may move any more.
    still: bool,
    /// What did not work the last time, and why it was tried.
    trouble: Option<(String, SafetyCause)>,
    /// What its mount says holds for a real telescope.
    mount_limit: Option<String>,
    rehearsal: Option<Box<capture_types::FlipReport>>,
    real_mount: bool,
    published: Option<SafetyState>,
    looked: (Instant, SystemTime),
}

/// What one look found out.
struct Look {
    records: Vec<JournalRecord>,
    state: SafetyState,
    owed: Option<SafetyResponse>,
    news: bool,
}

impl Now {
    fn enabled(&self) -> impl Iterator<Item = &Watched> {
        self.watched.iter().filter(|w| w.source.enabled)
    }

    /// Why the mount may not move, for the roof's sake.
    fn blocked(&self) -> Option<String> {
        if self.opening.is_some() {
            return Some("The roof is opening".into());
        }
        if self.still {
            return Some("The roof is being closed".into());
        }
        if self.unreadable.is_some() {
            return Some("Nobody knows whether the rig has a roof".into());
        }
        let roofs = self
            .enabled()
            .filter(|w| w.source.kind == SafetyKind::Roof && !w.source.clears);
        let shut = roofs.into_iter().find(|w| !w.passes())?;
        let (name, why) = (&shut.source.name, shut.reason());
        Some(format!("{name} is not known to be open. {why}"))
    }

    /// The most that a source asks for now.
    fn asked_for(&self) -> Option<SafetyResponse> {
        let asked = self.enabled().filter(|w| w.asks());
        asked.map(|w| w.source.response).max()
    }

    fn owed(&self) -> Option<SafetyResponse> {
        let can = match self.asked_for()? {
            // it parks later, if the roof opens before the weather is good
            SafetyResponse::Park if self.blocked().is_some() => SafetyResponse::Stop,
            other => other,
        };
        (can > self.done.unwrap_or(SafetyResponse::Hold)).then_some(can)
    }

    fn verdict(&mut self, at: Duration, at_ms: u64) -> SafetyVerdict {
        if let Some(reason) = &self.unreadable {
            let reason = reason.clone();
            return SafetyVerdict::Unsafe { reason };
        }
        if self.enabled().next().is_none() {
            if let Some(reason) = self.follow.hold() {
                return SafetyVerdict::Unsafe { reason };
            }
            (self.wary, self.safe) = (false, false);
            return SafetyVerdict::Unwatched {};
        }
        // one that does not answer cannot make it safe, only leave it so
        let passes = |w: &Watched| match self.safe {
            true => w.passes(),
            false => w.passes() && (w.overridden.is_some() || w.evidence.failed_checks == 0),
        };
        let mut bad: Vec<_> = self
            .enabled()
            .filter(|w| !passes(w))
            .map(|w| format!("{}: {}", w.source.name, w.reason()))
            .collect();
        if let Some(why) = self.follow.hold() {
            bad.push(why);
        }
        if self.opening.is_some() && bad.is_empty() {
            bad.push("The roof is opening".into());
        }
        if self.closing && bad.is_empty() {
            bad.push("The roof is being closed".into());
        }
        let asked = self.closing || self.enabled().any(Watched::asks);
        self.wary |= asked;
        if !bad.is_empty() {
            (self.safe, self.safe_since) = (false, None);
            let reason = bad.join(". ");
            return SafetyVerdict::Unsafe { reason };
        }
        self.safe = true;
        if self.wary {
            let wait = Duration::from_secs_f64(self.settings.resume_minutes * 60.0);
            let (since, since_ms) = *self.safe_since.get_or_insert((at, at_ms));
            if at.saturating_sub(since) < wait {
                let until_ms = since_ms + wait.as_millis() as u64;
                return SafetyVerdict::Settling { until_ms };
            }
            self.wary = false;
        }
        // The local Sun and disk limits veto work. They cannot supply the
        // independent weather or roof monitoring an unattended plan needs.
        if self.enabled().all(|w| w.source.local()) {
            return SafetyVerdict::Unwatched {};
        }
        SafetyVerdict::Safe {}
    }

    fn look(&mut self, at: Duration, at_ms: u64) -> Look {
        let mut records = Vec::new();
        for w in self.watched.iter_mut().filter(|w| w.source.enabled) {
            w.evidence.expire(at);
            let source = || w.source.name.clone();
            if w.overridden.is_some_and(|(until, _)| at >= until) {
                w.overridden = None;
                records.push(JournalRecord::SafetyOverrideEnded { source: source() });
            }
            let known = match (w.evidence.permits, w.evidence.phase.confirmed()) {
                (true, _) => true,
                (_, true) => false,
                _ => continue,
            };
            if w.known != Some(known) {
                w.known = Some(known);
                records.push(match known {
                    true => JournalRecord::SourceSafe { source: source() },
                    false => JournalRecord::SourceUnsafe {
                        source: source(),
                        reason: w.evidence.reason.clone(),
                        response: w.source.response,
                    },
                });
            }
        }
        if !self.enabled().any(Watched::asks) {
            (self.done, self.acted) = (None, false);
            self.trouble.take_if(|(_, why)| *why == SafetyCause::Unsafe);
        }
        self.recheck_opening(at);
        self.recheck_follow(at);
        let verdict = self.verdict(at, at_ms);
        let owed = self.owed();
        let state = SafetyState {
            mount_limit: self.mount_limit.clone(),
            rehearsal: self.rehearsal.clone(),
            verdict,
            sources: self
                .watched
                .iter()
                .map(|w| {
                    let mut source = w.state();
                    source.dome = self.follow.status(w);
                    source
                })
                .collect(),
            blocked: self.blocked(),
            acting: self.busy || owed.is_some(),
            step: self.step,
            trouble: self.trouble.as_ref().map(|(what, _)| what.clone()),
        };
        let news = self.published.as_ref() != Some(&state);
        if news {
            self.published = Some(state.clone());
        }
        Look {
            records,
            state,
            owed,
            news,
        }
    }

    fn next_id(&mut self) -> u64 {
        self.last_id += 1;
        self.last_id
    }
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Now> {
        self.now.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn record(&self, record: JournalRecord) {
        if let Err(e) = self.rig.record(record) {
            tracing::error!(error = %e, "journal");
        }
    }

    /// Looks at what is known now, and tells everyone what is new.
    fn look(&self) -> SafetyState {
        let look = {
            let mut now = self.lock();
            if now.follow.pending() && self.telescope(true).is_err() {
                now.follow.changed();
            }
            let look = now.look(self.began.elapsed(), now_ms());
            // in one go with the state, so nobody sees it unsafe and
            // nothing done about it
            self.owed.send_if_modified(|owed| {
                let new = *owed != look.owed;
                *owed = look.owed;
                new
            });
            self.verdict.send_if_modified(|verdict| {
                let new = *verdict != look.state.verdict;
                verdict.clone_from(&look.state.verdict);
                new
            });
            look
        };
        for record in look.records {
            match &record {
                JournalRecord::SourceUnsafe { source, reason, .. } => {
                    tracing::warn!(source, reason, "not safe");
                }
                JournalRecord::SourceSafe { source } => tracing::info!(source, "safe"),
                _ => {}
            }
            self.record(record);
        }
        if look.news {
            let safety = Box::new(look.state.clone());
            self.rig.bus().publish(EventKind::Safety { safety });
        }
        look.state
    }

    /// Takes in that a roof says it is closed, without waiting until it is
    /// asked the next time.
    fn saw_closed(&self, name: &str) {
        let mut now = self.lock();
        let at = self.began.elapsed();
        if let Some(w) = now.watched.iter_mut().find(|w| w.source.name == name) {
            let closed = SafetyReading {
                sample: None,
                safe: false,
                roof: Some(RoofState::Closed),
            };
            w.evidence.checked(&Answer::Reading(closed), at, at);
            w.fresh = Some(at);
            w.answered_at_ms = Some(now_ms());
        }
    }

    /// Looks again and again, since what is known grows old by itself.
    async fn keep_looking(self: Arc<Self>) {
        loop {
            tokio::time::sleep(LOOK).await;
            let slept = {
                let mut now = self.lock();
                let (then, wall) = now.looked;
                now.looked = (Instant::now(), SystemTime::now());
                // some clocks stand still while the computer sleeps
                then.elapsed() > ASLEEP
                    || wall.elapsed().unwrap_or_default() > then.elapsed() + ASLEEP
            };
            if slept {
                tracing::warn!("the computer slept, so what is known of the weather is too old");
                let mut now = self.lock();
                let sources = std::mem::take(&mut now.watched);
                for old in &sources {
                    let id = now.next_id();
                    let mut new = Watched::new(id, old.source.clone());
                    new.overridden = old.overridden;
                    self.watch(&mut new);
                    now.watched.push(new);
                }
            }
            self.look();
        }
    }

    /// Starts to ask a source.
    fn watch(self: &Arc<Self>, watched: &mut Watched) {
        if watched.source.enabled {
            let task = self.clone().ask(watched.id, watched.source.clone());
            watched.task = Some(tokio::spawn(task).abort_handle());
            if watched.source.follows {
                let observe = self
                    .clone()
                    .observe_dome(watched.id, watched.source.clone());
                watched.observer = Some(tokio::spawn(observe).abort_handle());
            }
        }
    }

    /// Asks one source for as long as it is one.
    async fn ask(self: Arc<Self>, id: u64, source: SafetySource) {
        let timing = source.timing();
        let mut alpaca = Alpaca::new(source.clone());
        let mut failures = 0u32;
        loop {
            let mut next = Duration::from_secs_f64(timing.poll_seconds);
            for attempt in 1..=timing.attempts {
                let (answer, sent) = if source.local() {
                    let sent = Instant::now();
                    (self.local.ask(&self.rig, &source, sent).await, sent)
                } else {
                    (alpaca.ask().await, alpaca.sent)
                };
                let last = attempt == timing.attempts;
                if !self.heard(id, &answer, sent, last) {
                    return;
                }
                match answer {
                    Answer::Reading(_) => {
                        failures = 0;
                        break;
                    }
                    Answer::Fault(_) => {
                        if source.limit.is_none() {
                            next = self.pace.longest_wait;
                        }
                        break;
                    }
                    Answer::Failed { after, .. } => {
                        failures = failures.saturating_add(1);
                        let wait = self.pace.wait(failures).max(after.unwrap_or_default());
                        match last {
                            true => next = next.max(wait),
                            false => tokio::time::sleep(wait).await,
                        }
                    }
                }
            }
            tokio::time::sleep(next).await;
        }
    }

    /// Takes in what a source answered. False if it is no longer one.
    fn heard(&self, id: u64, answer: &Answer, sent: Instant, last: bool) -> bool {
        {
            let mut now = self.lock();
            let Some(w) = now.watched.iter_mut().find(|w| w.id == id) else {
                return false;
            };
            let at = self.began.elapsed();
            let asked = sent.saturating_duration_since(self.began);
            w.fresh = matches!(answer, Answer::Reading(_)).then_some(asked);
            match answer {
                // A missing numeric observation is not evidence of safety.
                Answer::Failed { why, .. } if w.source.limit.is_some() => {
                    w.evidence.checked(&Answer::Fault(why.clone()), asked, at)
                }
                Answer::Failed { why, .. } if !last => w.evidence.attempt_failed(at, why),
                _ => w.evidence.checked(answer, asked, at),
            }
            if let Answer::Reading(reading) = answer {
                w.answered_at_ms = Some(now_ms());
                if reading.safe {
                    let ago = reading.sample.map_or_else(
                        || u64::try_from(sent.elapsed().as_millis()).unwrap_or(u64::MAX),
                        |s| (s.age_seconds * 1000.) as u64,
                    );
                    w.safe_at_ms = Some(now_ms().saturating_sub(ago));
                }
            }
        }
        self.look();
        true
    }
}

/// Keeps the mount still under a roof.
struct UnderRoof(Weak<Shared>);

impl Guard for UnderRoof {
    fn may_adjust_focus(&self) -> Result<(), String> {
        let shared = self.0.upgrade().ok_or("Safety unavailable")?;
        if let Some(hold @ RestartHold::Checking) = shared.lock().restart {
            return Err(hold.reason().into());
        }
        let state = shared.look();
        if let Some(reason) = state.mount_limit {
            return Err(reason);
        }
        Safety::motion_clearance(state, true)
    }

    fn may(
        &self,
        id: &capture_types::DeviceId,
        class: DeviceClass,
        command: &DeviceCommand,
    ) -> Result<(), String> {
        if let Some(shared) = self.0.upgrade() {
            if let Some(hold) = shared.lock().restart
                && !hold.allows(command)
            {
                return Err(hold.reason().into());
            }
            shared.lock().follow.guard(command)?;
            if matches!(command, DeviceCommand::Power { .. }) {
                let state = shared.look();
                if state.acting
                    || state.trouble.is_some()
                    || state.rehearsal.is_some_and(|r| r.active())
                {
                    return Err("Check safety before changing power".into());
                }
                if let Some(reason) = refuses(&state.verdict, true) {
                    return Err(reason.reason);
                }
            }
            // Repeat the numeric checks at dispatch. This also covers a
            // manual test frame or focus exposure from the paused console.
            if matches!(
                command,
                DeviceCommand::Expose {
                    image_type: capture_types::ImageType::Light
                        | capture_types::ImageType::Focus
                        | capture_types::ImageType::Guide,
                    ..
                }
            ) {
                let now = shared.lock();
                if let Some(source) = now
                    .enabled()
                    .find(|w| w.source.limit.is_some() && !w.passes())
                {
                    return Err(format!("{}: {}", source.source.name, source.reason()));
                }
            }
            if let DeviceCommand::Expose {
                image_type: capture_types::ImageType::Light,
                save,
                ..
            } = command
                && let Some(report) = shared.lock().rehearsal.as_ref()
            {
                if report.held() {
                    return Err("Check the failed flip in Mount before taking lights".into());
                }
                // Centring needs unsaved plate solves during the rehearsal.
                if *save && report.active() {
                    return Err("Wait for the flip check".into());
                }
            }
            // Neither a manual move nor a frame may start while the
            // other is in progress on the same optical path.
            match command {
                DeviceCommand::Rotate { .. } if class == DeviceClass::Rotator => {
                    if shared.rig.devices().iter().any(|d| {
                        d.info().class == DeviceClass::Camera
                            && shared
                                .rig
                                .behind(d.id(), DeviceClass::Rotator)
                                .is_some_and(|r| r.id() == id)
                            && matches!(d.snapshot().running, Some(DeviceCommand::Expose { .. }))
                    }) {
                        return Err("Wait for the exposure before rotating".into());
                    }
                }
                DeviceCommand::FindHome {} if class == DeviceClass::Mount => {
                    if shared.rig.devices().iter().any(|c| {
                        c.info().class == DeviceClass::Camera
                            && shared.rig.uses(c.id(), id)
                            && matches!(c.snapshot().running, Some(DeviceCommand::Expose { .. }))
                    }) {
                        return Err("Wait for the exposure".into());
                    }
                }
                DeviceCommand::Expose { .. } if class == DeviceClass::Camera => {
                    if let Some(mount) = shared.rig.behind(id, DeviceClass::Mount) {
                        let inspect = matches!(
                            command,
                            DeviceCommand::Expose {
                                save: false,
                                image_type: capture_types::ImageType::Light,
                                ..
                            }
                        );
                        mount.home_clearance(inspect).map_err(|e| e.to_string())?;
                    }
                    if let Some(r) = shared.rig.behind(id, DeviceClass::Rotator) {
                        let s = r.snapshot();
                        if matches!(s.running, Some(DeviceCommand::Rotate { .. }))
                            || matches!(s.state,Some(capture_types::DeviceState::Rotator(at)) if at.moving)
                        {
                            return Err("Wait for the rotator".into());
                        }
                    }
                }
                _ => {}
            }
            if let Some(limits) = shared.clearance.get() {
                limits.check(&shared.rig, id, class, command)?;
            }
        }
        let moves = match command {
            // it only says where the mount stands
            DeviceCommand::SetHome {} => false,
            DeviceCommand::PulseGuide { .. } => true,
            other => other.moves(),
        };
        if !matches!(class, DeviceClass::Mount | DeviceClass::Rotator) || !moves {
            return Ok(());
        }
        let blocked = self.0.upgrade().and_then(|shared| {
            let mut now = shared.lock();
            now.watched
                .iter_mut()
                .for_each(|w| w.evidence.expire(shared.began.elapsed()));
            now.blocked()
        });
        match blocked {
            Some(why) => Err(format!("The mount stays where it is. {why}")),
            None => Ok(()),
        }
    }
}

/// Someone who uses the rig by themselves. Until this is dropped, the
/// equipment is seen to even if it stands still for now.
pub struct Enlisted(Arc<Shared>);

impl Drop for Enlisted {
    fn drop(&mut self) {
        self.0.enlisted.fetch_sub(1, Ordering::SeqCst);
    }
}

fn load(folder: &Path) -> std::io::Result<SafetySettings> {
    let text = match std::fs::read(folder.join(FILE)) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Default::default()),
        Err(e) => return Err(e),
    };
    let settings: SafetySettings = serde_json::from_slice(&text)?;
    settings.check().map_err(std::io::Error::other)?;
    Ok(settings)
}

/// Replaces the file in one step.
fn save(settings: &SafetySettings, folder: &Path) -> std::io::Result<()> {
    let mut file = tempfile::NamedTempFile::new_in(folder)?;
    file.write_all(&serde_json::to_vec_pretty(settings)?)?;
    file.as_file().sync_all()?;
    file.persist(folder.join(FILE))?;
    Ok(())
}

fn rejected(why: impl Into<String>) -> DeviceError {
    DeviceError::Rejected(why.into())
}

/// Whether the sources can be asked, or what is wrong with them.
fn check(settings: &SafetySettings) -> Result<(), String> {
    settings.check()?;
    for (i, source) in settings.sources.iter().enumerate() {
        let of = |s: &SafetySource| {
            (
                s.kind,
                s.device,
                s.limit.map(|l| l.metric),
                alpaca::address(&s.address).ok(),
            )
        };
        if !source.local() {
            alpaca::address(&source.address).map_err(|e| format!("{}: {e}", source.name))?;
        }
        // the same one twice is no second opinion
        if let Some(other) = settings.sources[..i].iter().find(|s| of(s) == of(source)) {
            return Err(format!(
                "{} and {} are the same device",
                other.name, source.name
            ));
        }
    }
    Ok(())
}

/// What a verdict means for whoever takes frames of the sky by themselves.
/// `attended` says that someone watches a rig that nothing else does.
pub fn refuses(verdict: &SafetyVerdict, attended: bool) -> Option<Refusal> {
    let (reason, until_ms) = match verdict {
        SafetyVerdict::Safe {} => return None,
        SafetyVerdict::Unwatched {} if attended => return None,
        SafetyVerdict::Unwatched {} => {
            let reason = "Nothing watches the weather or the roof any more";
            (reason.into(), None)
        }
        SafetyVerdict::Settling { until_ms } => {
            let reason = "It is safe again, and has to stay so for a while";
            (reason.into(), Some(*until_ms))
        }
        SafetyVerdict::Unsafe { reason } => (format!("It is not safe. {reason}"), None),
    };
    Some(Refusal { reason, until_ms })
}

impl Safety {
    /// Has a word in every command to `rig` from now on.
    pub fn new(rig: Arc<Rig>) -> Self {
        Self::with_pace(rig, Pace::default())
    }

    pub fn with_pace(rig: Arc<Rig>, pace: Pace) -> Self {
        let shared = Arc::new(Shared {
            pace,
            began: Instant::now(),
            now: Mutex::new(Now {
                restart: None,
                folder: None,
                unreadable: None,
                settings: SafetySettings::default(),
                watched: Vec::new(),
                last_id: 0,
                safe: false,
                wary: false,
                safe_since: None,
                done: None,
                acted: false,
                busy: false,
                finish_cooling: false,
                offer: None,
                follow: follow::Follow::recover(&rig),
                opening: None,
                step: None,
                closing: false,
                still: false,
                trouble: None,
                real_mount: false,
                mount_limit: None,
                rehearsal: rehearsal::last(&rig),
                published: None,
                looked: (Instant::now(), SystemTime::now()),
            }),
            clearance: Default::default(),
            local: Default::default(),
            verdict: watch::Sender::new(SafetyVerdict::Unwatched {}),
            owed: watch::Sender::new(None),
            asked: watch::Sender::new(None),
            stops: AtomicU64::new(0),
            acts: AtomicU64::new(0),
            enlisted: AtomicUsize::new(0),
            closing: watch::Sender::new(false),
            rig,
        });
        // what there is from the start is no news
        shared.lock().look(Duration::ZERO, 0);
        // not the other way round too, or neither would ever go
        let guard = UnderRoof(Arc::downgrade(&shared));
        shared.rig.set_guard(Arc::new(guard));
        Self { shared }
    }

    /// Keeps the settings in `folder`, and reads what is there. If that
    /// cannot be read, it is not safe.
    pub fn keep_in(&self, folder: PathBuf) {
        {
            let mut now = self.shared.lock();
            match load(&folder) {
                Ok(settings) => {
                    now.watched = Vec::new();
                    for source in &settings.sources {
                        let id = now.next_id();
                        now.watched.push(Watched::new(id, source.clone()));
                    }
                    now.settings = settings;
                }
                Err(e) => {
                    let file = folder.join(FILE);
                    tracing::error!(file = %file.display(), error = %e, "what watches the rig cannot be read, so it counts as unsafe");
                    now.unreadable = Some(format!(
                        "What watches the weather and the roof cannot be read: {e}. Set it up again"
                    ));
                }
            }
            now.folder = Some(folder);
        }
        self.shared.look();
    }

    /// Asks every source from now on, until [`Safety::close`]. Must be
    /// called inside a Tokio runtime.
    pub fn begin(&self) {
        let shared = self.shared.clone();
        {
            let mut now = shared.lock();
            now.looked = (Instant::now(), SystemTime::now());
            now.watched.iter_mut().for_each(|w| shared.watch(w));
        }
        tokio::spawn(async move {
            let mut closing = shared.closing.subscribe();
            tokio::select! {
                () = async {
                    let _ = closing.wait_for(|closing| *closing).await;
                    shared.finish_opening().await;
                    shared.finish_follow().await;
                } => {}
                () = shared.clone().keep_looking() => {}
                () = shared.clone().guard_tracking() => {}
                () = shared.clone().supervise() => {}
            }
            // what they said stays known for as long as it holds
            shared.lock().watched.iter_mut().for_each(Watched::leave);
        });
    }

    /// Asks nothing more, as the daemon stops.
    pub fn close(&self) {
        self.shared.closing.send_replace(true);
    }

    pub fn state(&self) -> SafetyState {
        self.shared.look()
    }

    /// Only the daemon's checkpoint verifier changes this hold.
    pub fn set_restart(&self, hold: Option<RestartHold>) {
        self.shared.lock().restart = hold;
    }

    pub fn restart(&self) -> Option<RestartHold> {
        self.shared.lock().restart
    }

    pub fn check_restart(&self) -> Result<(), DeviceError> {
        match self.restart() {
            Some(hold) => Err(rejected(hold.reason())),
            None => Ok(()),
        }
    }

    pub fn settings(&self) -> SafetySettings {
        self.shared.lock().settings.clone()
    }

    /// Changes what watches the rig. What is known of a source that stays as
    /// it is holds; every other one has to say anew that it is safe.
    pub fn set(&self, settings: SafetySettings) -> Result<SafetyState, DeviceError> {
        check(&settings).map_err(rejected)?;
        let shared = &self.shared;
        {
            let mut now = shared.lock();
            now.allow_safety_change()?;
            now.follow.check_sources(&settings.sources)?;
            if let Some(folder) = &now.folder {
                save(&settings, folder).map_err(|e| {
                    DeviceError::Failed(format!("What watches the rig could not be kept: {e}"))
                })?;
            }
            let mut old = std::mem::take(&mut now.watched);
            for source in &settings.sources {
                let same = |w: &Watched| w.source.name == source.name && w.same(source);
                let watched = match old.iter().position(same) {
                    Some(i) => {
                        let mut same = old.swap_remove(i);
                        same.source = source.clone();
                        same
                    }
                    None => {
                        let mut new = Watched::new(now.next_id(), source.clone());
                        shared.watch(&mut new);
                        new
                    }
                };
                now.watched.push(watched);
            }
            (now.settings, now.unreadable) = (settings, None);
        }
        shared.record(JournalRecord::SafetyChanged {});
        Ok(shared.look())
    }

    /// Has someone answer for a source for a while, or no longer. That ends
    /// with the daemon.
    pub fn answer_for(&self, wanted: &SafetyOverride) -> Result<SafetyState, DeviceError> {
        if !(0.0..=LONGEST_OVERRIDE).contains(&wanted.minutes) {
            return Err(rejected(format!(
                "Someone can answer for a source for up to {LONGEST_OVERRIDE} minutes"
            )));
        }
        let shared = &self.shared;
        let source = wanted.source.clone();
        let record = {
            let mut now = shared.lock();
            now.allow_safety_change()?;
            let found = now.watched.iter_mut().find(|w| w.source.name == source);
            let found = found.filter(|w| w.source.enabled);
            let w = found.ok_or_else(|| rejected(format!("Nothing asks a {source}")))?;
            if wanted.minutes == 0.0 {
                if w.overridden.take().is_none() {
                    return Err(rejected(format!("Nobody answers for {source}")));
                }
                JournalRecord::SafetyOverrideEnded { source }
            } else {
                let long = Duration::from_secs_f64(wanted.minutes * 60.0);
                let until_ms = now_ms() + long.as_millis() as u64;
                w.overridden = Some((shared.began.elapsed() + long, until_ms));
                // whoever does need not wait for the weather to settle
                now.wary = false;
                JournalRecord::SafetyOverridden { source, until_ms }
            }
        };
        tracing::warn!(?record, "safety");
        shared.record(record);
        Ok(shared.look())
    }

    /// Says whether what the mount says holds for a real telescope. Until it
    /// does, only a simulated roof closes over one.
    pub fn set_real_mount(&self, real: bool) {
        self.shared.lock().real_mount = real;
    }

    fn ask_for(&self, asked: Asked) -> Result<SafetyState, DeviceError> {
        {
            let mut now = self.shared.lock();
            if now.busy || now.owed().is_some() {
                return Err(rejected(
                    "The rig is being stopped, parked or closed already",
                ));
            }
            now.busy = true;
            now.offer = None;
            self.shared.asked.send_replace(Some(Job::Protect(asked)));
        }
        Ok(self.shared.look())
    }

    fn may_close(&self) -> bool {
        self.shared.lock().settings.closable().next().is_some()
    }

    /// Stops everything, parks the mount and closes the roof. It returns at
    /// once, and that goes on.
    pub fn close_roof(&self) -> Result<SafetyState, DeviceError> {
        if !self.may_close() {
            return Err(rejected("There is no roof that may be closed from here"));
        }
        self.ask_for(Asked {
            wanted: SafetyResponse::Close,
            cause: SafetyCause::Asked,
            warm: false,
        })
    }

    /// The same, and ends the cameras' cooling. Without a roof that may be
    /// closed, it does the rest.
    pub fn shut_down(&self) -> Result<SafetyState, DeviceError> {
        let wanted = match self.may_close() {
            true => SafetyResponse::Close,
            false => SafetyResponse::Park,
        };
        self.ask_for(Asked {
            wanted,
            cause: SafetyCause::Asked,
            warm: true,
        })
    }

    /// Closes the roof as a plan's night is over, if there is one that may
    /// be closed.
    pub fn close_for_the_night(&self) {
        let asked = Asked {
            wanted: SafetyResponse::Close,
            cause: SafetyCause::Dawn,
            warm: false,
        };
        if self.may_close()
            && let Err(e) = self.ask_for(asked)
        {
            tracing::warn!(error = %e, "the roof is not closed for the night");
        }
    }

    /// Has a source count as unsafe until the rig has done all that it asks
    /// for, which is real.
    pub fn drill(&self, wanted: &SafetyDrill) -> Result<SafetyState, DeviceError> {
        let source = wanted.source.clone();
        {
            let mut now = self.shared.lock();
            if now.busy || now.unreadable.is_some() || now.enabled().any(Watched::asks) {
                return Err(rejected(
                    "Something is not safe now, so a drill has to wait",
                ));
            }
            now.allow_safety_change()?;
            let found = now.watched.iter_mut().find(|w| w.source.name == source);
            let found = found.filter(|w| w.source.enabled);
            let w = found.ok_or_else(|| rejected(format!("Nothing asks a {source}")))?;
            if w.source.response == SafetyResponse::Hold {
                return Err(rejected(format!(
                    "If {source} is not safe, the rig only waits, so there is nothing to see"
                )));
            }
            w.drill = true;
        }
        self.shared.record(JournalRecord::SafetyDrilled { source });
        Ok(self.shared.look())
    }

    /// Stops a roof that is being closed, and gives up what else is being
    /// done, as a person stops the whole rig.
    pub fn stop(&self) {
        self.shared.rig.cancel_power_change();
        self.shared.stops.fetch_add(1, Ordering::SeqCst);
    }

    /// What has to be done if the daemon dies now.
    pub fn emergency(&self) -> Emergency {
        let now = self.shared.lock();
        if now.settings.closable().next().is_none() {
            return Emergency::default();
        }
        let roofs = now.settings.sources.iter();
        let roofs = roofs.filter(|s| s.enabled && s.kind == SafetyKind::Roof);
        Emergency {
            roofs: roofs.cloned().collect(),
            at_once: now.closing || now.opening.is_some(),
        }
    }

    /// Test a source on this rig without changing its live verdict.
    pub async fn test_here(&self, source: SafetySource) -> Result<SafetyTest, DeviceError> {
        let mut test = source;
        if test.kind == SafetyKind::Limit {
            test.response = SafetyResponse::Hold;
        }
        if !test.local() {
            return Self::test(test).await;
        }
        let settings = SafetySettings {
            sources: vec![test.clone()],
            ..Default::default()
        };
        check(&settings).map_err(rejected)?;
        Ok(limits::test(&self.shared.local, &self.shared.rig, &test).await)
    }

    /// Asks a source once, which counts for nothing.
    pub async fn test(source: SafetySource) -> Result<SafetyTest, DeviceError> {
        let settings = SafetySettings {
            sources: vec![source.clone()],
            ..Default::default()
        };
        check(&settings).map_err(rejected)?;
        Ok(Alpaca::test(source).await)
    }

    /// Why no frame of the sky is to be taken now. `attended` says that
    /// someone watches a rig that nothing else does.
    pub fn refuses(&self, attended: bool) -> Option<Refusal> {
        refuses(&self.shared.look().verdict, attended)
    }

    /// Why no frame of the sky is to be taken at all, even if a person asks
    /// for it, who need not wait for the weather to settle.
    pub fn forbids(&self) -> Option<String> {
        match self.shared.look().verdict {
            SafetyVerdict::Unsafe { reason } => Some(format!("It is not safe. {reason}")),
            _ => None,
        }
    }

    pub fn verdict(&self) -> SafetyVerdict {
        self.shared.look().verdict
    }

    /// Waits until all sources together say something else than `seen`.
    pub async fn other_than(&self, seen: &SafetyVerdict) {
        let mut verdicts = self.shared.verdict.subscribe();
        // the sender is `self`, so the wait cannot fail
        let _ = verdicts.wait_for(|now| now != seen).await;
    }

    /// Says that someone uses the rig by themselves from now on.
    pub fn enlist(&self) -> Enlisted {
        self.shared.enlisted.fetch_add(1, Ordering::SeqCst);
        Enlisted(self.shared.clone())
    }

    /// How often the equipment was stopped or parked, for whoever wants to
    /// know whether that is why something ended.
    pub fn acts(&self) -> u64 {
        self.shared.acts.load(Ordering::SeqCst)
    }
}
