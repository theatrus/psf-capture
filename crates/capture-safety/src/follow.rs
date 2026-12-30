//! Attended, integrated telescope following. Only the controller chooses
//! the azimuth. Every enable has one owner, one attempt and a readback.
//! Independent polls never delay the shutter or safety monitor.
use crate::{Alpaca, Answer, Now, Safety, Shared, Watched, rejected};
use capture_device::{DeviceError, Rig, frame::now_ms, operator, owner::RoofMotion};
use capture_types::{
    CommandActor, CommandSource, Connection, DeviceCommand, DeviceState, DomePhase as Phase,
    DomeStatus, FollowCheck, JournalRecord, PositionState, RoofState, SafetyKind, SafetyPhase,
    SafetySource, SafetyState, SafetyVerdict,
};
use sha2::{Digest, Sha256};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use uuid::Uuid;

const OFFER: Duration = Duration::from_secs(20);
const READ: Duration = Duration::from_secs(3);
const FRESH: Duration = Duration::from_secs(5);
const TICK: Duration = Duration::from_millis(100);

#[derive(Default)]
pub(super) struct Follow {
    offer: Option<Proposal>,
    active: Option<Active>,
    held: Option<Review>,
    epoch: u64,
}

struct Review {
    name: String,
    controller: String,
    why: String,
}

// The label alone could now refer to a simulator or a different bridge.
fn controller(source: &SafetySource) -> String {
    let endpoint = crate::alpaca::address(&source.address)
        .map(|url| url.to_string())
        .unwrap_or_default();
    let key = format!("{}:{}:{}", source.device, source.simulated, endpoint);
    Sha256::digest(key)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

impl Review {
    fn matches(&self, s: &SafetySource) -> bool {
        s.enabled
            && s.follows
            && s.kind == SafetyKind::Roof
            && s.name == self.name
            && controller(s) == self.controller
    }
}

struct Proposal {
    check: FollowCheck,
    actor: CommandActor,
    at: Instant,
    stops: u64,
}

struct Active {
    dome: String,
    phase: Phase,
    ending: Option<CommandActor>,
    interrupted: Option<String>,
}

fn readings(w: &Watched) -> Option<&DomeStatus> {
    w.dome
        .as_ref()
        .filter(|(at, _)| at.elapsed() < FRESH)
        .map(|(_, d)| d)
}

fn console() -> Result<CommandActor, DeviceError> {
    let actor = operator::current();
    if actor.source != CommandSource::Console {
        return Err(rejected("Use the rig console"));
    }
    Ok(actor)
}

impl Follow {
    /// Only one dome can be enlisted at a time. A process exit never
    /// transfers its authority to a new process. Require an observed stop.
    pub(super) fn recover(rig: &Rig) -> Self {
        let held = match rig.journal().last_of("dome_follow") {
            Ok(Some(entry)) => match entry.record {
                JournalRecord::DomeFollow {
                    dome,
                    phase,
                    controller,
                    ..
                } if phase != Phase::Off => Some(Review {
                    name: dome,
                    controller,
                    why: "Verify dome after restart".into(),
                }),
                _ => None,
            },
            Err(_) => Some(Review {
                name: "Dome".into(),
                controller: String::new(),
                why: "Check the dome journal".into(),
            }),
            _ => None,
        };
        Self {
            held,
            ..Self::default()
        }
    }

    pub(super) fn changed(&mut self) {
        self.offer = None;
    }

    pub(super) fn pending(&self) -> bool {
        self.offer.is_some()
    }

    pub(super) fn check_sources(&self, sources: &[SafetySource]) -> Result<(), DeviceError> {
        if self.busy() {
            return Err(rejected("End dome following first"));
        }
        if let Some(r) = &self.held
            && !sources.iter().any(|s| r.matches(s))
        {
            return Err(rejected(format!(
                "Restore the {} controller and verify stop",
                r.name
            )));
        }
        Ok(())
    }

    pub(super) fn busy(&self) -> bool {
        self.active.is_some()
    }

    pub(super) fn hold(&self) -> Option<String> {
        if let Some(r) = &self.held {
            return Some(format!("{}: {}", r.name, r.why));
        }
        let a = self.active.as_ref()?;
        if a.interrupted.is_some() {
            return Some(format!("{}: Check dome", a.dome));
        }
        None
    }

    pub(super) fn status(&self, w: &Watched) -> Option<DomeStatus> {
        if !w.source.enabled || !w.source.follows {
            return None;
        }
        let mut d = readings(w).cloned().unwrap_or(DomeStatus {
            phase: if w.dome.is_some() {
                Phase::Unknown
            } else {
                Phase::Checking
            },
            slaved: None,
            moving: None,
            observed_ms: None,
            problem: None,
        });
        if let Some(a) = self.active.as_ref().filter(|a| a.dome == w.source.name) {
            d.phase = a.phase;
            d.problem.clone_from(&a.interrupted);
        } else if let Some(r) = self.held.as_ref().filter(|r| r.name == w.source.name) {
            if !r.matches(&w.source) {
                d.phase = Phase::Unconfirmed;
                d.problem = Some("Restore the original dome controller".into());
                return Some(d);
            }
            d.phase = if stopped(&d) {
                Phase::Interrupted
            } else {
                Phase::Unconfirmed
            };
            d.problem = Some(r.why.clone());
        }
        Some(d)
    }
}

fn stopped(d: &DomeStatus) -> bool {
    d.slaved == Some(false) && d.moving == Some(false)
}

fn journal(
    source: &SafetySource,
    phase: Phase,
    actor: &CommandActor,
    problem: Option<String>,
) -> JournalRecord {
    JournalRecord::DomeFollow {
        dome: source.name.clone(),
        controller: controller(source),
        phase,
        actor: actor.clone(),
        problem,
    }
}

impl Now {
    fn follow_evidence(
        &self,
        at: Duration,
        name: &str,
        starting: bool,
    ) -> Result<&SafetySource, String> {
        if let Some(hold) = self.restart {
            return Err(hold.reason().into());
        }
        if self.unreadable.is_some()
            || self.busy
            || self.closing
            || self.owed().is_some()
            || self.opening.is_some()
            || self.trouble.is_some()
            || self.follow.held.is_some()
            || self.mount_limit.is_some()
            || self.rehearsal.as_ref().is_some_and(|r| r.active())
        {
            return Err("Check Safety".into());
        }
        let mut selected = None;
        let mut monitor = false;
        for w in self.enabled() {
            let s = &w.source;
            let age = s.timing().max_age_seconds.min(30.);
            if w.drill
                || w.overridden.is_some()
                || w.evidence.failed_checks != 0
                || !w.evidence.permits
                || w.evidence.phase != SafetyPhase::Safe
                || w.fresh
                    .is_none_or(|f| at.saturating_sub(f).as_secs_f64() >= age)
            {
                return Err(format!("Check {}", s.name));
            }
            monitor |= s.kind == SafetyKind::Monitor;
            if s.kind == SafetyKind::Roof && s.name == name {
                if !s.follows {
                    return Err("Allow following first".into());
                }
                if !self.real_mount && !s.simulated {
                    return Err("Connect a real mount".into());
                }
                if w.evidence.reading.and_then(|r| r.roof) != Some(RoofState::Open) {
                    return Err(format!("Check the shutter on {name}"));
                }
                if starting && !readings(w).is_some_and(|d| d.phase == Phase::Off && stopped(d)) {
                    return Err("Verify dome is idle".into());
                }
                selected = Some(s);
            }
        }
        if !monitor {
            return Err("Connect a safety monitor".into());
        }
        selected.ok_or_else(|| "Enable dome following first".into())
    }

    /// A brief loss cancels even if the next reading is already safe.
    pub(super) fn recheck_follow(&mut self, at: Duration) {
        if let Some(o) = &self.follow.offer
            && (o.at.elapsed() >= OFFER
                || now_ms() >= o.check.expires_ms
                || self.follow_evidence(at, &o.check.dome, true).is_err())
        {
            self.follow.offer = None;
        }
        if let Some(a) = &self.follow.active
            && a.interrupted.is_none()
            && let Err(why) = self.follow_evidence(at, &a.dome, false)
            && let Some(a) = &mut self.follow.active
        {
            a.interrupted = Some(why);
        }
    }
}

impl Safety {
    pub fn check_follow(&self, name: &str) -> Result<FollowCheck, DeviceError> {
        let actor = console()?;
        let shared = &self.shared;
        let _safe = shared.rig.begin_roof_motion()?;
        let stops = shared.people();
        let mount = shared.telescope(true).map_err(rejected)?;
        if !matches!(shared.look().verdict, SafetyVerdict::Safe {}) || *shared.closing.borrow() {
            return Err(rejected("Check Safety"));
        }
        let mut now = shared.lock();
        now.follow.offer = None;
        now.offer = None;
        if now.follow.busy() {
            return Err(rejected("End dome following first"));
        }
        let source = now
            .follow_evidence(shared.began.elapsed(), name, true)
            .map_err(rejected)?;
        let check = FollowCheck {
            dome: name.into(),
            mount,
            simulated: source.simulated,
            weather: now
                .enabled()
                .filter(|w| w.source.kind == SafetyKind::Monitor)
                .map(|w| w.source.name.clone())
                .collect(),
            confirmation: Uuid::new_v4().to_string(),
            expires_ms: now_ms() + OFFER.as_millis() as u64,
        };
        now.follow.offer = Some(Proposal {
            check: check.clone(),
            actor,
            at: Instant::now(),
            stops,
        });
        Ok(check)
    }

    pub fn follow(&self, name: &str, confirmation: &str) -> Result<SafetyState, DeviceError> {
        let actor = console()?;
        let shared = &self.shared;
        let permit = shared.rig.begin_roof_motion()?;
        let mount = shared.telescope(true).map_err(rejected)?;
        if !matches!(shared.look().verdict, SafetyVerdict::Safe {}) || *shared.closing.borrow() {
            return Err(rejected("Check Safety"));
        }
        let stops_at_confirm = shared.people();
        let (source, stops) = {
            let mut now = shared.lock();
            let offer = now
                .follow
                .offer
                .take_if(|o| {
                    o.check.dome == name
                        && o.check.confirmation == confirmation
                        && o.check.mount == mount
                        && o.actor == actor
                        && o.at.elapsed() < OFFER
                        && now_ms() < o.check.expires_ms
                        && o.stops == stops_at_confirm
                })
                .ok_or_else(|| rejected("Check dome again"))?;
            if now.follow.busy() {
                return Err(rejected("End dome following first"));
            }
            let source = now
                .follow_evidence(shared.began.elapsed(), name, true)
                .map_err(rejected)?
                .clone();
            shared
                .rig
                .record(journal(&source, Phase::Starting, &actor, None))
                .map_err(|e| DeviceError::Failed(format!("Could not log dome start. {e}")))?;
            now.follow.epoch = now.follow.epoch.wrapping_add(1);
            now.follow.active = Some(Active {
                dome: name.into(),
                phase: Phase::Starting,
                ending: None,
                interrupted: None,
            });
            (source, offer.stops)
        };
        tokio::spawn(shared.clone().own_dome(source, stops, permit, actor));
        Ok(shared.look())
    }

    /// An operator can always end our own following. No call here ever
    /// takes over a controller started by another client or an earlier boot.
    pub fn end_follow(&self, name: &str) -> Result<SafetyState, DeviceError> {
        let actor = console()?;
        let shared = &self.shared;
        {
            let mut now = shared.lock();
            let active = now
                .follow
                .active
                .as_mut()
                .filter(|a| a.dome == name)
                .ok_or_else(|| rejected("Check the dome controller"))?;
            if active.ending.is_none() {
                active.ending = Some(actor);
                active.phase = Phase::Stopping;
            }
        }
        Ok(shared.look())
    }

    pub async fn clear_follow(&self, name: &str) -> Result<SafetyState, DeviceError> {
        let actor = console()?;
        let shared = &self.shared;
        let _safe = shared.rig.begin_roof_motion()?;
        let (mut source, id, epoch) = {
            let now = shared.lock();
            let r = now
                .follow
                .held
                .as_ref()
                .filter(|r| r.name == name)
                .ok_or_else(|| rejected("Check dome again"))?;
            let w = now
                .enabled()
                .find(|w| r.matches(&w.source))
                .ok_or_else(|| rejected("Restore the original dome controller"))?;
            if !readings(w).is_some_and(stopped) {
                return Err(rejected("Confirm the dome is stopped at the controller"));
            }
            (w.source.clone(), w.id, now.follow.epoch)
        };
        // A cached stop enables the button. The decision requires a new,
        // read-only observation from the very same controller.
        source.connect = false;
        let observed = sample(&mut Alpaca::new(source.clone())).await;
        let idle = stopped(&observed.1);
        let result = {
            let mut now = shared.lock();
            if now.follow.epoch != epoch || now.follow.held.is_none() {
                return Err(rejected("Check dome again"));
            }
            let w = now
                .watched
                .iter_mut()
                .find(|w| w.id == id)
                .ok_or_else(|| rejected("Check dome again"))?;
            if !readings(w).is_some_and(stopped) {
                return Err(rejected("Check dome again"));
            }
            w.dome = Some(observed);
            now.follow.epoch = now.follow.epoch.wrapping_add(1);
            if idle {
                shared
                    .rig
                    .record(journal(&source, Phase::Off, &actor, None))
                    .map_err(|e| {
                        DeviceError::Failed(format!("Could not log the dome check. {e}"))
                    })?;
                now.follow.held = None;
                Ok(())
            } else {
                Err(rejected("Confirm the dome is stopped at the controller"))
            }
        };
        let state = shared.look();
        result.map(|()| state)
    }

    pub fn check_dome_idle(&self) -> Result<(), DeviceError> {
        let now = self.shared.lock();
        if now.follow.busy() {
            return Err(rejected("End dome following first"));
        }
        if let Some(why) = now.follow.hold() {
            return Err(rejected(why));
        }
        Ok(())
    }
}

impl Shared {
    pub(super) fn telescope(&self, start: bool) -> Result<String, String> {
        let mut mounts = self.mounts();
        let d = mounts.next().ok_or("Connect a mount")?;
        if mounts.next().is_some() {
            return Err("Select a single mount".into());
        }
        let s = d.snapshot();
        let moving = matches!(
            s.running,
            Some(DeviceCommand::Slew { .. } | DeviceCommand::PulseGuide { .. })
        );
        if s.connection != Connection::Connected
            || s.motion_blocked
            || (s.running.is_some() && (start || !moving))
            || (!moving && s.read_at.is_none_or(|t| t.elapsed() >= FRESH))
            || !matches!(s.state,Some(DeviceState::Mount(m)) if m.fault.is_none() &&
                m.position_state != PositionState::Unknown && (!start || !m.slewing))
        {
            return Err(format!("Check {}", d.info().name));
        }
        Ok(d.id().0.clone())
    }

    pub(super) async fn observe_dome(self: Arc<Self>, id: u64, source: SafetySource) {
        let mut alpaca = Alpaca::new(source.clone());
        loop {
            let epoch = {
                let now = self.lock();
                if !now.enabled().any(|w| w.id == id) {
                    return;
                }
                (!now
                    .follow
                    .active
                    .as_ref()
                    .is_some_and(|a| a.dome == source.name))
                .then_some(now.follow.epoch)
            };
            if let Some(epoch) = epoch {
                let observed = sample(&mut alpaca).await;
                {
                    let mut now = self.lock();
                    if now.follow.epoch == epoch
                        && let Some(w) = now.watched.iter_mut().find(|w| w.id == id)
                    {
                        w.dome = Some(observed);
                    }
                }
                self.look();
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    }

    pub(super) async fn finish_follow(&self) {
        while self.lock().follow.busy() {
            tokio::time::sleep(TICK).await;
        }
    }
}

async fn sample(alpaca: &mut Alpaca) -> (Instant, DomeStatus) {
    let at = Instant::now();
    let when = now_ms();
    let result = tokio::time::timeout(READ, alpaca.following()).await;
    let (phase, slaved, moving) = match result {
        Ok(Ok(Some((on, turning)))) => (
            if on { Phase::External } else { Phase::Off },
            Some(on),
            Some(turning),
        ),
        Ok(Ok(None)) => (Phase::Unsupported, None, None),
        _ => (Phase::Unknown, None, None),
    };
    (
        at,
        DomeStatus {
            phase,
            slaved,
            moving,
            observed_ms: (phase != Phase::Unknown).then_some(when),
            problem: (phase == Phase::Unknown).then(|| "Check dome connection".into()),
        },
    )
}

impl Shared {
    fn current_dome(
        &self,
        source: &SafetySource,
        stops: u64,
        starting: bool,
    ) -> Result<(), String> {
        if *self.closing.borrow() || self.people() != stops {
            return Err("Follow stopped".into());
        }
        self.telescope(starting)?;
        let now = self.lock();
        let a = now.follow.active.as_ref().ok_or("Follow ended")?;
        if let Some(why) = &a.interrupted {
            return Err(why.clone());
        }
        if a.ending.is_some() {
            return Err("Follow ended".into());
        }
        now.follow_evidence(self.began.elapsed(), &source.name, false)?;
        Ok(())
    }

    async fn cancelled_follow(&self, source: &SafetySource, stops: u64, starting: bool) -> String {
        loop {
            if let Err(why) = self.current_dome(source, stops, starting) {
                return why;
            }
            tokio::time::sleep(TICK).await;
        }
    }

    fn remember(&self, name: &str, sample: (Instant, DomeStatus)) {
        if let Some(w) = self
            .lock()
            .watched
            .iter_mut()
            .find(|w| w.source.name == name)
        {
            w.dome = Some(sample);
        }
    }
}

impl Shared {
    async fn follow_session(
        &self,
        source: &SafetySource,
        stops: u64,
        permit: RoofMotion,
        actor: &CommandActor,
        alpaca: &mut Alpaca,
        sent: &mut bool,
    ) -> String {
        let name = source.name.as_str();
        let prepare = async {
            self.ask_weather().await?;
            if !matches!(alpaca.ask().await,Answer::Reading(r) if r.roof==Some(RoofState::Open)) {
                return Err("Check shutter".to_string());
            }
            let sample = sample(alpaca).await;
            let idle = stopped(&sample.1);
            self.remember(name, sample);
            if !idle {
                return Err("Verify dome is idle".into());
            }
            self.current_dome(source, stops, true)
        };
        tokio::select! {
            biased;
            why = self.cancelled_follow(source,stops,true)=>return why,
            check=tokio::time::timeout(FRESH, prepare) =>match check {
                Ok(Ok(()))=>{},
                Ok(Err(why))=>return why,
                Err(_)=>return "Dome checks timed out".into(),
            }
        }
        // The enable is never retried, even if a reply is lost. Wait for
        // the bounded send to finish before any request to disable it.
        *sent = true;
        if alpaca.follow(true, READ).await.is_err() {
            return "Dome start unconfirmed".into();
        }
        let mut permit = Some(permit);
        loop {
            let seen = tokio::select! {
                biased;
                why = self.cancelled_follow(source,stops,permit.is_some())=>return why,
                sample = sample(alpaca) => sample,
            };
            let on = seen.1.slaved;
            self.remember(name, seen);
            if on != Some(true) {
                if on == Some(false) {
                    *sent = false;
                }
                return if on.is_none() {
                    "Dome reading lost"
                } else {
                    "Following stopped"
                }
                .into();
            }
            if let Err(why) = self.current_dome(source, stops, permit.is_some()) {
                return why;
            }
            if permit.is_some() {
                let mut now = self.lock();
                if let Some(a) = &mut now.follow.active {
                    if a.ending.is_some() || a.interrupted.is_some() {
                        return "Follow ended".into();
                    }
                    if self
                        .rig
                        .record(journal(source, Phase::Following, actor, None))
                        .is_err()
                    {
                        return "Check dome journal".into();
                    }
                    a.phase = Phase::Following;
                }
                drop(now);
                drop(permit.take());
            }
            self.look();
            tokio::select! {
                biased;
                why = self.cancelled_follow(source,stops,false)=>return why,
                () = tokio::time::sleep(Duration::from_secs(1))=>{}
            }
        }
    }

    async fn own_dome(
        self: Arc<Self>,
        source: SafetySource,
        stops: u64,
        permit: RoofMotion,
        actor: CommandActor,
    ) {
        let mut alpaca = Alpaca::new(source.clone());
        let mut sent = false;
        let why = self
            .follow_session(&source, stops, permit, &actor, &mut alpaca, &mut sent)
            .await;
        let name = &source.name;
        let (ending, problem) = {
            let mut now = self.lock();
            let Some(a) = now.follow.active.as_mut() else {
                return;
            };
            let orderly = a.ending.is_some() || *self.closing.borrow();
            if !orderly && a.interrupted.is_none() {
                a.interrupted = Some(why);
            }
            a.phase = Phase::Stopping;
            (a.ending.clone().unwrap_or_default(), a.interrupted.clone())
        };
        self.record(journal(&source, Phase::Stopping, &ending, problem.clone()));
        self.look();
        // Never use AbortSlew. A protective shutter close may be in progress.
        // One attempt to relinquish following, then only observations.
        let lost = sent && alpaca.follow(false, READ).await.is_err();
        let confirmed = tokio::time::timeout(FRESH, async {
            loop {
                let observed = sample(&mut alpaca).await;
                let stopped = stopped(&observed.1);
                self.remember(name, observed);
                if stopped {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
        })
        .await
        .is_ok();
        {
            let mut now = self.lock();
            let mut problem = if !confirmed {
                Some("Dome stop unconfirmed".into())
            } else if lost {
                Some("Check the lost stop reply".into())
            } else {
                problem
            };
            let phase = if !confirmed {
                Phase::Unconfirmed
            } else if problem.is_some() {
                Phase::Interrupted
            } else {
                Phase::Off
            };
            if self
                .rig
                .record(journal(&source, phase, &ending, problem.clone()))
                .is_err()
            {
                problem = Some("Check dome journal".into());
            }
            now.follow.held = problem.map(|why| Review {
                name: name.clone(),
                controller: controller(&source),
                why,
            });
            now.follow.active = None;
            now.follow.epoch = now.follow.epoch.wrapping_add(1);
        }
        self.look();
    }
}

impl Follow {
    pub(super) fn guard(&self, command: &DeviceCommand) -> Result<(), String> {
        if self.active.is_some() && matches!(command, DeviceCommand::Power { .. }) {
            return Err("End dome following first".into());
        }
        let ending = self
            .active
            .as_ref()
            .filter(|a| a.ending.is_some() || a.phase == Phase::Stopping);
        if let Some(why) = self
            .hold()
            .or_else(|| ending.map(|_| "Wait for dome".into()))
            && matches!(
                command,
                DeviceCommand::Expose { .. }
                    | DeviceCommand::Unpark {}
                    | DeviceCommand::Slew { .. }
                    | DeviceCommand::FindHome {}
                    | DeviceCommand::Tracking { enabled: true }
                    | DeviceCommand::PulseGuide { .. }
                    | DeviceCommand::Rotate { .. }
            )
        {
            return Err(why);
        }
        Ok(())
    }
}

impl Shared {
    pub(super) async fn confirm_follow_stop(&self) -> Result<(), String> {
        if tokio::time::timeout(
            READ * 2 + FRESH + Duration::from_secs(2),
            self.finish_follow(),
        )
        .await
        .is_err()
        {
            return Err("Check dome. Stop timed out".into());
        }
        let now = self.lock();
        if let Some(r) = &now.follow.held
            && !now
                .enabled()
                .any(|w| r.matches(&w.source) && readings(w).is_some_and(stopped))
        {
            return Err(format!(
                "{} may still be following. Check dome controller",
                r.name
            ));
        }
        Ok(())
    }
}
