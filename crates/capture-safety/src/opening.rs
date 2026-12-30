//! One attended opening. No saved or replayed request can start it.
//! The safety supervisor owns the command through readback, even if the
//! browser leaves. The first loss of evidence cancels the decision.

use crate::{Alpaca, Answer, Job, Now, Safety, Shared, rejected};
use capture_device::{DeviceError, frame::now_ms, operator, owner::RoofMotion};
use capture_types::{
    CommandActor, Connection, DeviceState, JournalRecord, PositionState, RoofCheck, RoofState,
    SafetyKind, SafetyPhase, SafetyResponse, SafetySource, SafetyState, SafetyStep,
};
use std::time::{Duration, Instant};
use uuid::Uuid;

const CONFIRM: Duration = Duration::from_secs(20);
const GLANCE: Duration = Duration::from_millis(50);
const MOUNT_AGE: Duration = Duration::from_secs(5);

pub(super) struct Offer {
    check: RoofCheck,
    actor: CommandActor,
    issued: Instant,
    stops: u64,
}

pub(super) struct Movement {
    roof: String,
    cancelled: Option<String>,
}

pub(super) struct Open {
    source: SafetySource,
    stops: u64,
    began: Instant,
    _permit: RoofMotion,
}

impl Now {
    pub(super) fn allow_safety_change(&mut self) -> Result<(), DeviceError> {
        if self.opening.is_some() {
            return Err(rejected("Wait for the roof to stop"));
        }
        self.offer = None;
        self.follow.changed();
        Ok(())
    }

    /// A closed shutter normally vetoes a light. For this decision a
    /// *freshly closed* shutter is required instead. Neither overrides
    /// nor the ordinary grace period can authorize an opening.
    fn opening_evidence(
        &self,
        at: Duration,
        name: &str,
        moving: bool,
    ) -> Result<&SafetySource, String> {
        if let Some(hold) = self.restart {
            return Err(hold.reason().into());
        }
        if self.follow.busy() || self.follow.hold().is_some() {
            return Err("Check dome following first".into());
        }
        if self.unreadable.is_some()
            || self.closing
            || self.owed().is_some()
            || (!moving && self.busy)
        {
            return Err("Wait for the safety response".into());
        }
        let mut weather = false;
        let mut selected = None;
        for w in self.enabled() {
            let source = &w.source;
            let label = &source.name;
            if w.drill || w.overridden.is_some() {
                return Err(format!("End the drill or override for {label}"));
            }
            let fresh = w.fresh.is_some_and(|last| {
                at.saturating_sub(last).as_secs_f64() < source.timing().max_age_seconds
            });
            if !fresh || w.evidence.failed_checks != 0 {
                return Err(format!("Wait for a fresh reading from {label}"));
            }
            if source.kind == SafetyKind::Roof {
                let shutter = w.evidence.reading.and_then(|r| r.roof);
                if label == name {
                    if !source.opens || !source.closes {
                        return Err(format!("Opening is off for {name}"));
                    }
                    if !self.real_mount && !source.simulated {
                        return Err("Connect a real mount to verify clearance".into());
                    }
                    match shutter {
                        Some(RoofState::Closed) => {}
                        Some(RoofState::Opening | RoofState::Open) if moving => {}
                        _ => return Err(format!("Check {name}. Confirm it is closed")),
                    }
                    selected = Some(source);
                } else if !matches!(shutter, Some(RoofState::Closed | RoofState::Open)) {
                    return Err(format!("Check {label} before moving {name}"));
                }
                continue;
            }
            if w.evidence.phase != SafetyPhase::Safe || !w.evidence.permits {
                return Err(format!("Check {label}. {}", w.reason()));
            }
            weather |= source.kind == SafetyKind::Monitor;
        }
        if !weather {
            return Err("Connect a safety monitor".into());
        }
        selected.ok_or_else(|| format!("Enable {name} first"))
    }

    /// Latch a brief unsafe transition even between two polls of the shutter.
    pub(super) fn recheck_opening(&mut self, at: Duration) {
        if let Some(offer) = &self.offer
            && (offer.issued.elapsed() >= CONFIRM
                || now_ms() >= offer.check.expires_ms
                || self.opening_evidence(at, &offer.check.roof, false).is_err())
        {
            self.offer = None;
        }
        if let Some(active) = &self.opening
            && active.cancelled.is_none()
            && let Err(why) = self.opening_evidence(at, &active.roof, true)
            && let Some(active) = &mut self.opening
        {
            active.cancelled = Some(why);
        }
    }
}

impl Shared {
    fn parked(&self) -> Result<Vec<String>, String> {
        let mut names = Vec::new();
        for device in self.mounts() {
            let snapshot = device.snapshot();
            let name = &device.info().name;
            if snapshot.connection != Connection::Connected
                || snapshot.read_at.is_none_or(|at| at.elapsed() >= MOUNT_AGE)
                || snapshot.motion_blocked
                || snapshot.running.is_some()
                || !matches!(snapshot.state, Some(DeviceState::Mount(m)) if
                    m.parked && !m.tracking && !m.slewing && m.fault.is_none()
                    && m.position_state != PositionState::Unknown)
            {
                return Err(format!("Verify park on {name}"));
            }
            names.push(device.id().0.clone());
        }
        if names.is_empty() {
            return Err("Connect and park the mount".into());
        }
        Ok(names)
    }

    fn allowed(&self, stops: u64) -> Result<(), String> {
        if *self.closing.borrow() || self.people() != stops {
            return Err("Stopped by operator".into());
        }
        self.parked()?;
        Ok(())
    }

    pub(super) async fn finish_opening(&self) {
        while self.lock().opening.is_some() {
            tokio::time::sleep(GLANCE).await;
        }
    }
}

impl Safety {
    /// Check the named roof and issue a short-lived, single-use decision.
    /// No equipment is moved or reserved while the person is deciding.
    pub fn check_roof(&self, roof: &str) -> Result<RoofCheck, DeviceError> {
        let shared = &self.shared;
        let _idle = shared.rig.begin_roof_motion()?;
        let stops = shared.people();
        shared.look();
        let parked = shared.parked().map_err(rejected)?;
        let mut now = shared.lock();
        now.offer = None;
        now.follow.changed();
        if *shared.closing.borrow() {
            return Err(rejected("The daemon is stopping"));
        }
        let source = now
            .opening_evidence(shared.began.elapsed(), roof, false)
            .map_err(rejected)?;
        let check = RoofCheck {
            roof: roof.into(),
            weather: now
                .enabled()
                .filter(|w| w.source.kind == SafetyKind::Monitor)
                .map(|w| w.source.name.clone())
                .collect(),
            parked,
            simulated: source.simulated,
            confirmation: Uuid::new_v4().to_string(),
            expires_ms: now_ms() + CONFIRM.as_millis() as u64,
        };
        now.offer = Some(Offer {
            check: check.clone(),
            actor: operator::current(),
            issued: Instant::now(),
            stops,
        });
        Ok(check)
    }

    /// Queue one attended opening. Only the supervisor may move the roof.
    pub fn open_roof(&self, roof: &str, confirmation: &str) -> Result<SafetyState, DeviceError> {
        let shared = &self.shared;
        let permit = shared.rig.begin_roof_motion()?;
        shared.look();
        let actor = operator::current();
        // Reading the stop counters takes the device ownership lock. Keep
        // it outside the supervisor lock, just like the follow decision.
        let stops = shared.people();
        {
            let mut now = shared.lock();
            let matches = |o: &Offer| {
                o.actor == actor
                    && o.check.roof == roof
                    && o.check.confirmation == confirmation
                    && o.issued.elapsed() < CONFIRM
                    && now_ms() < o.check.expires_ms
            };
            let offer = now
                .offer
                .take_if(|o| matches(o))
                .ok_or_else(|| rejected("Check the roof again"))?;
            if stops != offer.stops || *shared.closing.borrow() {
                return Err(rejected("Stopped by operator"));
            }
            shared.parked().map_err(rejected)?;
            let source = now
                .opening_evidence(shared.began.elapsed(), roof, false)
                .map_err(rejected)?
                .clone();
            shared
                .rig
                .record(JournalRecord::RoofOpening {
                    roof: roof.into(),
                    actor,
                })
                .map_err(|e| DeviceError::Failed(format!("Could not log the opening. {e}")))?;
            now.busy = true;
            now.step = Some(SafetyStep::Opening);
            now.opening = Some(Movement {
                roof: roof.into(),
                cancelled: None,
            });
            now.trouble = None;
            // A previous Close may still count as done while this roof
            // remains closed. A fresh weather request must take priority.
            now.done = now.asked_for().map(|r| r.min(SafetyResponse::Stop));
            let open = Open {
                source,
                stops: offer.stops,
                began: Instant::now(),
                _permit: permit,
            };
            shared.asked.send_replace(Some(Job::Open(Box::new(open))));
        }
        Ok(shared.look())
    }

    /// Raise Stop immediately. The returned future checks the same shutter
    /// after the supervisor has handled the interruption. A device list
    /// alone cannot confirm that an opening was stopped.
    pub fn stop_and_confirm(&self) -> impl Future<Output = Result<(), String>> + '_ {
        let source = {
            let now = self.shared.lock();
            self.shared
                .stops
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            now.opening.as_ref().and_then(|active| {
                now.settings
                    .closable()
                    .find(|s| s.name == active.roof)
                    .cloned()
            })
        };
        self.shared.rig.cancel_power_change();
        async move {
            self.shared.confirm_follow_stop().await?;
            let Some(source) = source else { return Ok(()) };
            let mut roof = self.shared.roof(source);
            let limit =
                self.shared.pace.roof.answers * 3 + self.shared.pace.stops + Duration::from_secs(1);
            let check = async {
                self.finish_opening().await;
                roof.state().await
            };
            match tokio::time::timeout(limit, check).await {
                Ok(Ok(RoofState::Closed)) => Ok(()),
                Ok(Ok(RoofState::Open)) => Err(format!("{} is open. Check the roof", roof.name())),
                Ok(Ok(RoofState::Closing)) => Err(format!("{} is closing", roof.name())),
                _ => Err(format!(
                    "{} may still be moving. Check the roof",
                    roof.name()
                )),
            }
        }
    }

    /// Let the supervisor stop a shutter in motion before leaving the rig.
    pub async fn finish_opening(&self) {
        self.shared.finish_opening().await;
        self.shared.finish_follow().await;
    }
}

impl Shared {
    fn still_clear(&self, open: &Open) -> Result<(), String> {
        self.allowed(open.stops)?;
        self.look();
        let now = self.lock();
        let active = now.opening.as_ref().ok_or("Opening cancelled")?;
        match &active.cancelled {
            Some(why) => Err(why.clone()),
            None => Ok(()),
        }
    }

    async fn cancel_opening(&self, open: &Open) -> String {
        loop {
            if let Err(why) = self.still_clear(open) {
                return why;
            }
            tokio::time::sleep(GLANCE).await;
        }
    }

    /// Ask the physical safety monitors directly once more before moving.
    /// An unexpected answer also reaches the regular safety policy.
    pub(super) async fn ask_weather(&self) -> Result<(), String> {
        let monitors: Vec<_> = self
            .lock()
            .enabled()
            .filter(|w| w.source.kind == SafetyKind::Monitor)
            .map(|w| (w.id, w.source.clone()))
            .collect();
        for (id, source) in monitors {
            let name = source.name.clone();
            let mut monitor = Alpaca::new(source);
            let answer = monitor.ask().await;
            if !matches!(&answer, Answer::Reading(r) if r.safe) {
                self.heard(id, &answer, monitor.sent, true);
                return Err(format!("Check {name} before moving"));
            }
        }
        Ok(())
    }

    async fn try_open(&self, open: &Open) -> Result<(), String> {
        let mut roof = self.roof(open.source.clone());
        let ready = async {
            self.out_of_the_way(std::slice::from_ref(&open.source))
                .await?;
            self.ask_weather().await?;
            roof.ready_to_open().await
        };
        tokio::select! {
            biased;
            why = self.cancel_opening(open) => return Err(why),
            check = tokio::time::timeout(CONFIRM, ready) => {
                check.map_err(|_| "Roof checks timed out")??;
            }
        }
        // From the instant of dispatch a dropped reply is ambiguous.
        // Never send a second Open, even if the client reconnects.
        self.still_clear(open)?;
        let sent = roof.open(self.cancel_opening(open)).await?;
        self.still_clear(open)?;
        let id = self
            .lock()
            .enabled()
            .find(|w| w.source.name == open.source.name)
            .map(|w| w.id)
            .ok_or("Roof changed")?;
        let reading = capture_types::SafetyReading {
            safe: true,
            sample: None,
            roof: Some(RoofState::Open),
        };
        self.heard(id, &Answer::Reading(reading), sent, true);
        self.still_clear(open)
    }

    pub(super) async fn open(&self, open: Open) {
        let result = self.try_open(&open).await;
        if result.is_err() {
            // Also stop any mount moved from a hand controller.
            let halts = self
                .mounts()
                .filter(|d| {
                    matches!(d.snapshot().state,
                Some(DeviceState::Mount(m)) if !m.parked || m.tracking || m.slewing)
                })
                .map(|device| device.halt());
            let _ =
                tokio::time::timeout(self.pace.stops, futures_util::future::join_all(halts)).await;
        }
        self.end_opening(open, result.err());
    }

    pub(super) fn end_opening(&self, open: Open, problem: Option<String>) {
        let roof = open.source.name;
        if let Some(why) = &problem {
            tracing::warn!(roof, why, "opening not confirmed");
        }
        self.record(JournalRecord::RoofChecked {
            roof,
            problem: problem.clone(),
            seconds: open.began.elapsed().as_secs_f64(),
        });
        let mut now = self.lock();
        now.opening = None;
        now.step = None;
        now.trouble = problem.map(|why| (why, capture_types::SafetyCause::Asked));
    }
}
