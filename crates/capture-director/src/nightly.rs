//! A single opt-in dusk trigger. Nothing in a cached program can arm it.
use super::*;
use capture_types::{Connection, Nightly, NightlyAction, NightlyCommand, PositionState, Setup};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

const CHANGED: &str = "Schedule changed. Reload and check the next start";
const RIG_CHANGED: &str = "Review equipment and safety before resuming";
const RETRY: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct Schedule {
    id: String,
    site: Site,
    configuration: String,
    suspended: bool,
    next: Option<Night>,
    last_start_ms: Option<u64>,
    reason: Option<String>,
}

impl Schedule {
    pub(super) fn shown(&self) -> Nightly {
        let next = self.next.filter(|_| !self.suspended);
        Nightly {
            id: self.id.clone(),
            suspended: self.suspended,
            next_start_ms: next.map(|n| n.dusk_ms),
            dawn_ms: next.map(|n| n.dawn_ms),
            last_start_ms: self.last_start_ms,
            reason: self.reason.clone(),
        }
    }

    fn advance(&mut self, from: u64, sun_below: f64) {
        match next_dusk(self.site, from, sun_below) {
            Ok(night) => {
                self.next = Some(night);
                self.reason = None;
            }
            Err(why) => {
                self.next = None;
                self.reason = Some(why);
            }
        }
    }
}

/// Skip an already open observing window when arming. Never infer the
/// next night by adding 24 hours to an earlier dusk.
fn next_dusk(site: Site, from: u64, sun_below: f64) -> Result<Night, String> {
    let mut night = night::night(site, from, sun_below)?;
    if night.dusk_ms <= from {
        night = night::night(site, night.dawn_ms.saturating_add(1), sun_below)?;
    }
    if night.dusk_ms <= from || night.dawn_ms <= night.dusk_ms {
        return Err("Check the next dusk".into());
    }
    Ok(night)
}

fn fingerprint(value: &impl Serialize) -> String {
    let bytes = serde_json::to_vec(value).expect("serializable configuration");
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

pub(super) fn setup_key(setup: &Setup) -> String {
    fingerprint(setup)
}

pub(super) fn pause(kept: &mut Kept, why: &str) {
    if let Some(schedule) = &mut kept.nightly
        && !schedule.suspended
    {
        schedule.id = Uuid::new_v4().to_string();
        schedule.suspended = true;
        schedule.reason = Some(why.into());
    }
}

/// Compute the next twilight without holding the coordinator lock.
pub(super) fn following(
    shared: &Shared,
    night: Night,
    settings: &DirectorSettings,
) -> Option<Schedule> {
    let mut candidate = shared.lock().kept.nightly.clone()?;
    if candidate.suspended || candidate.next.is_some_and(|n| n.dusk_ms >= night.dawn_ms) {
        return None;
    }
    candidate.advance(night.dawn_ms, settings.sun_below_degrees);
    Some(candidate)
}

pub(super) fn claim(kept: &mut Kept, night: Night, at: u64, following: Option<Schedule>) {
    let until = kept.claimed_until_ms.unwrap_or_default().max(night.dawn_ms);
    kept.claimed_until_ms = Some(until);
    if let Some(schedule) = &mut kept.nightly {
        schedule.last_start_ms = Some(at);
        if !schedule.suspended && schedule.next.is_none_or(|n| n.dusk_ms < until) {
            // An operator may have armed another schedule meanwhile. The
            // scheduler will work out its next window from the durable claim.
            let found = following.filter(|s| s.id == schedule.id && until == night.dawn_ms);
            schedule.next = found.as_ref().and_then(|s| s.next);
            schedule.reason = found.and_then(|s| s.reason);
        }
    }
}

fn source_ready(shared: &Shared, settings: &DirectorSettings) -> Result<(), DeviceError> {
    if !settings.park {
        return Err(rejected("Enable Park at dawn"));
    }
    if !shared
        .runs
        .safety()
        .settings()
        .sources
        .iter()
        .any(|s| s.enabled)
    {
        return Err(rejected("Enable safety monitoring"));
    }
    Ok(())
}

impl Now {
    pub(super) fn observing_site(&self) -> Option<Site> {
        self.site
            .or_else(|| self.issued.as_ref().and_then(|(plan, _)| plan.rig.site))
            .or_else(|| self.work.as_ref().map(|work| work.constraints.rig.site))
    }
}

impl Director {
    /// Change only future starts. Editing the schedule never starts, stops
    /// or resumes a running plan.
    pub fn nightly(&self, command: NightlyCommand) -> Result<DirectorState, DeviceError> {
        use NightlyAction::*;
        let shared = &self.shared;
        shared.folder().map_err(rejected)?;
        let mut now = shared.lock();
        let existing = now.kept.nightly.as_ref();
        if existing.map(|s| s.id.as_str()) != command.id.as_deref()
            || (existing.is_none() != (command.action == Enable))
        {
            return Err(rejected(CHANGED));
        }
        let (schedule, detail) = match command.action {
            Cancel => (None, "Nightly starts cancelled"),
            Suspend => {
                let mut paused = existing.unwrap().clone();
                if paused.suspended {
                    return Err(rejected("Schedule already suspended"));
                }
                paused.id = Uuid::new_v4().to_string();
                paused.suspended = true;
                paused.reason = None;
                (Some(paused), "Nightly starts suspended")
            }
            Enable | Resume => {
                if existing.is_some_and(|s| !s.suspended) {
                    return Err(rejected("Schedule already active"));
                }
                if now.kept.pairing.is_none() {
                    return Err(rejected("Pair PSF Guard first"));
                }
                let settings = &now.kept.settings;
                source_ready(shared, settings)?;
                if now.kept.clock_wrong {
                    return Err(rejected(guard::CHECK_CLOCK));
                }
                let site = now
                    .observing_site()
                    .ok_or_else(|| rejected("Set the observing site"))?;
                let from = now_ms()
                    .max(now.kept.claimed_until_ms.unwrap_or_default())
                    .max(
                        now.kept
                            .running
                            .as_ref()
                            .and_then(|r| r.tonight)
                            .map_or(0, |(n, _)| n.dawn_ms),
                    );
                let next = match shared.timing.night {
                    Some((dusk_ms, dawn_ms)) if dusk_ms > from && dawn_ms > dusk_ms => {
                        Night { dusk_ms, dawn_ms }
                    }
                    _ => next_dusk(site, from, settings.sun_below_degrees).map_err(rejected)?,
                };
                let schedule = Schedule {
                    id: Uuid::new_v4().to_string(),
                    site,
                    configuration: shared.configuration(settings),
                    suspended: false,
                    next: Some(next),
                    reason: None,
                    last_start_ms: existing.and_then(|s| s.last_start_ms),
                };
                (
                    Some(schedule),
                    if command.action == Enable {
                        "Nightly starts enabled"
                    } else {
                        "Nightly starts resumed"
                    },
                )
            }
        };
        now.keep(|k| k.nightly = schedule)
            .map_err(|e| DeviceError::Failed(format!("Cannot save schedule. {e}")))?;
        drop(now);
        shared.schedule_changed.notify_one();
        shared.schedule_event(detail);
        Ok(shared.state())
    }

    /// Emergency Stop also prevents any future automatic start. A failure to
    /// persist the suspension must never prevent a device abort.
    pub fn stop_nights(&self) -> Result<(), DeviceError> {
        let mut now = self.shared.lock();
        if now.kept.nightly.as_ref().is_none_or(|s| s.suspended) {
            return Ok(());
        }
        let why = "Suspended by Stop";
        let result = now.keep(|k| pause(k, why));
        if result.is_err() {
            pause(&mut now.kept, why);
        }
        drop(now);
        self.shared.schedule_changed.notify_one();
        self.shared.schedule_event(why);
        result.map_err(|e| {
            DeviceError::Failed(format!(
                "Cannot save suspension. Disable nightly starts before restart. {e}"
            ))
        })
    }
}

impl Shared {
    fn configuration(&self, settings: &DirectorSettings) -> String {
        let inputs = (
            self.setup_key.get(),
            settings,
            self.runs.safety().settings(),
        );
        fingerprint(&inputs)
    }

    fn schedule_event(&self, detail: &str) {
        let next_start_ms = self.state().nightly.and_then(|s| s.next_start_ms);
        self.record(JournalRecord::Nightly {
            detail: detail.into(),
            next_start_ms,
        });
        self.publish();
    }
}

#[derive(Clone)]
pub(super) struct Due {
    id: String,
    night: Night,
    checked_ms: u64,
}

impl Due {
    fn current<'a>(&self, now: &'a Now) -> Result<&'a Schedule, DeviceError> {
        now.kept
            .nightly
            .as_ref()
            .filter(|s| !s.suspended && s.id == self.id && s.next == Some(self.night))
            .ok_or_else(|| rejected(CHANGED))
    }

    /// Called again under the same lock as persistence. No await, command
    /// or network call separates this comparison from claiming the night.
    pub(super) fn recheck(
        &self,
        shared: &Shared,
        now: &Now,
        settings: &DirectorSettings,
        at: u64,
    ) -> Result<(), DeviceError> {
        let schedule = self.current(now)?;
        if shared.configuration(settings) != schedule.configuration
            || now.observing_site() != Some(schedule.site)
        {
            return Err(rejected(RIG_CHANGED));
        }
        if at < self.night.dusk_ms
            || at >= self.night.dawn_ms
            || now
                .kept
                .claimed_until_ms
                .is_some_and(|ms| ms > self.night.dusk_ms)
            || now.kept.running.is_some()
            || *shared.closing.borrow()
        {
            return Err(rejected("Check the observing window"));
        }
        if now.kept.clock_wrong
            || at < self.checked_ms
            || !now
                .checked_clock_ms
                .is_some_and(|t| t >= self.checked_ms && t <= at)
        {
            return Err(rejected(guard::CHECK_CLOCK));
        }
        if now.problem.is_some()
            || now.pulled_at_ms < self.checked_ms
            || now.pulled_at_ms > at
            || at - self.checked_ms > 90_000
        {
            return Err(rejected("Waiting for a fresh Guard plan"));
        }
        let (issued, _) = now
            .issued
            .as_ref()
            .ok_or_else(|| rejected("Waiting for a Guard plan"))?;
        let assignment = &issued.program.assignment;
        if issued.issued_at_ms > at.saturating_add(30_000)
            || assignment.valid_from_ms > at
            || assignment.expires_at_ms <= at
        {
            return Err(rejected("Waiting for a valid Guard plan"));
        }
        let plan = now
            .plan
            .as_ref()
            .ok_or_else(|| rejected("Waiting for a Guard plan"))?;
        if !plan.goals.iter().any(|g| g.accepted < g.wanted) {
            return Err(rejected("Waiting for targets"));
        }
        if let Some(why) = plan.goals.iter().find_map(|g| g.problem.as_ref()) {
            return Err(rejected(why));
        }
        let pairing = now
            .kept
            .pairing
            .as_ref()
            .ok_or_else(|| rejected("Pair PSF Guard first"))?;
        let report = report::report(&shared.rig, settings, pairing.rig_id).map_err(rejected)?;
        if report.configuration != issued.program.configuration
            || !matches!(&now.told,Some((accepted,true)) if *accepted == report)
        {
            return Err(rejected("Check Guard equipment"));
        }
        source_ready(shared, settings)?;
        shared
            .runs
            .safety()
            .unattended_clearance()
            .map_err(rejected)?;
        Ok(())
    }
}

impl Shared {
    pub(super) fn unattended(
        &self,
        due: &Due,
        settings: &DirectorSettings,
        camera: &DeviceId,
        site: Site,
        night: Night,
    ) -> Result<(), DeviceError> {
        {
            let now = self.lock();
            if due.current(&now)?.site != site || due.night != night {
                return Err(rejected("Check dusk and site"));
            }
            due.recheck(self, &now, settings, now_ms())?;
        }
        if self.runs.latest().iter().any(|r| !r.stage.ended()) {
            return Err(rejected("End the local run first"));
        }
        if !self.runs.routines()?.active.is_empty() {
            return Err(rejected("Finish the routine first"));
        }
        let allow_assumed = self
            .bounds()
            .limits
            .as_ref()
            .is_some_and(|l| l.allow_assumed);
        for id in std::iter::once(camera).chain(settings.guide.iter().map(|g| &g.settings.camera)) {
            let camera = self
                .rig
                .get(&id.0)
                .ok_or_else(|| rejected(format!("Connect {id}")))?;
            for device in std::iter::once(camera).chain(self.rig.light_path(id)) {
                let state = device.snapshot();
                if state.connection != Connection::Connected
                    || state.state.is_none()
                    || state.motion_blocked
                    || state
                        .read_at
                        .is_none_or(|t| t.elapsed() > Duration::from_secs(15))
                {
                    return Err(rejected(format!("Check {}", device.id())));
                }
                if state.reservation.is_some() || state.held_by.is_some() || state.running.is_some()
                {
                    return Err(rejected(format!("{} is in use", device.id())));
                }
                if let Some(DeviceState::Mount(m)) = state.state {
                    if m.fault.is_some()
                        || m.slewing
                        || m.position_state == PositionState::Unknown
                        || m.position_state == PositionState::Assumed && !allow_assumed
                    {
                        return Err(rejected("Check mount position"));
                    }
                    if m.controls
                        .is_some_and(|c| !c.slew || !c.park || !c.abort || (m.parked && !c.unpark))
                    {
                        return Err(rejected("Check mount controls"));
                    }
                }
            }
        }
        Ok(())
    }

    fn note_wait(&self, due: &Due, reason: &str) {
        let mut now = self.lock();
        let Ok(s) = due.current(&now) else {
            return;
        };
        if s.reason.as_deref() == Some(reason) {
            return;
        }
        let change = |k: &mut Kept| {
            if reason == RIG_CHANGED {
                pause(k, reason);
            } else if let Some(s) = &mut k.nightly {
                s.reason = Some(reason.into());
            }
        };
        if let Err(e) = now.keep(change) {
            tracing::error!(error=%e, "Cannot keep schedule status");
            change(&mut now.kept);
        }
        drop(now);
        self.schedule_event(reason);
    }

    async fn schedule_step(self: &Arc<Self>) -> Duration {
        let (schedule, settings, running, claimed_until) = {
            let now = self.lock();
            let Some(s) = now.kept.nightly.as_ref().filter(|s| !s.suspended) else {
                return Duration::from_secs(3600);
            };
            (
                s.clone(),
                now.kept.settings.clone(),
                now.runs(),
                now.kept.claimed_until_ms.unwrap_or_default(),
            )
        };
        if self.configuration(&settings) != schedule.configuration {
            let mut now = self.lock();
            if now
                .kept
                .nightly
                .as_ref()
                .is_some_and(|s| s.id == schedule.id)
            {
                if let Err(e) = now.keep(|k| pause(k, RIG_CHANGED)) {
                    tracing::error!(error=%e, "Cannot suspend schedule");
                    pause(&mut now.kept, RIG_CHANGED);
                }
                drop(now);
                self.schedule_event(RIG_CHANGED);
            }
            return RETRY;
        }
        let at = now_ms();
        let Some(night) = schedule
            .next
            .filter(|n| n.dawn_ms > at && n.dusk_ms >= claimed_until)
        else {
            let mut advanced = schedule.clone();
            advanced.advance(at.max(claimed_until), settings.sun_below_degrees);
            let wait = if advanced.next.is_none() {
                Duration::from_secs(3600)
            } else {
                RETRY
            };
            if advanced.next == schedule.next && advanced.reason == schedule.reason {
                return wait;
            }
            let mut now = self.lock();
            if now
                .kept
                .nightly
                .as_ref()
                .is_some_and(|s| s.id == schedule.id && s.next == schedule.next)
                && now.keep(|k| k.nightly = Some(advanced)).is_ok()
            {
                drop(now);
                self.schedule_event("Checked next dusk");
            }
            return wait;
        };
        if running {
            return RETRY;
        }
        if at < night.dusk_ms {
            return Duration::from_millis(night.dusk_ms - at).min(RETRY);
        }
        let due = Due {
            id: schedule.id,
            night,
            checked_ms: at,
        };
        // A previously downloaded plan can sustain an ongoing run. It
        // cannot authorize an entirely new unattended night.
        let director = Director {
            shared: self.clone(),
        };
        let result = match director.refresh().await {
            Ok(_) => director.start_for(PlanStart { attended: false }, Some(&due)),
            Err(_) if self.lock().kept.clock_wrong => Err(rejected(guard::CHECK_CLOCK)),
            Err(_) => Err(rejected("Waiting for PSF Guard")),
        };
        match result {
            Ok(_) => self.schedule_event("Scheduled start"),
            Err(e) => self.note_wait(&due, &e.to_string()),
        }
        self.timing
            .waits
            .first()
            .copied()
            .unwrap_or(RETRY)
            .clamp(Duration::from_millis(250), RETRY)
    }

    pub(super) async fn schedule_loop(self: Arc<Self>) {
        // Allow the operator to intervene after a boot, just as on recovery.
        tokio::time::sleep(self.timing.back).await;
        loop {
            let wait = self.schedule_step().await;
            tokio::select! {
                _ = self.schedule_changed.notified() => {},
                _ = tokio::time::sleep(wait) => {},
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dawn_advances_to_the_next_local_dusk_even_if_the_clock_moves_back() {
        const MIDNIGHT: u64 = 1_797_811_200_000;
        const DAY: u64 = 86_400_000;
        for (lat, lon) in [(40., -105.), (-34., 151.), (0., 179.98), (0., -179.98)] {
            let site = Site {
                latitude_degrees: lat,
                longitude_degrees: lon,
                elevation_meters: 0.,
            };
            let mut from = MIDNIGHT;
            for _ in 0..2 {
                let n = next_dusk(site, from, 12.).unwrap();
                assert!(n.dusk_ms > from && n.dawn_ms > n.dusk_ms);
                let midnight = n.dusk_ms + (n.dawn_ms - n.dusk_ms) / 2;
                assert_eq!(night::night(site, midnight, 12.).unwrap(), n);
                let next = next_dusk(site, n.dawn_ms, 12.).unwrap();
                assert_eq!(
                    next_dusk(site, midnight, 12.).unwrap(),
                    next,
                    "never arm mid-night"
                );
                assert!((22 * 3_600_000..26 * 3_600_000).contains(&(next.dusk_ms - n.dusk_ms)));
                let mut kept = Kept {
                    nightly: Some(Schedule {
                        id: "test".into(),
                        site,
                        configuration: String::new(),
                        suspended: false,
                        next: Some(n),
                        last_start_ms: None,
                        reason: None,
                    }),
                    ..Kept::default()
                };
                let mut following = kept.nightly.clone().unwrap();
                following.advance(n.dawn_ms, 12.);
                claim(&mut kept, n, n.dusk_ms, Some(following));
                let until = kept.claimed_until_ms.unwrap();
                assert_eq!(until, n.dawn_ms);
                assert_eq!(kept.nightly.as_ref().unwrap().next, Some(next));
                // Even cancelling and re-arming after a backwards clock step
                // must respect the durable end of the night already claimed.
                assert_eq!(
                    next_dusk(site, (midnight - DAY).max(until), 12.).unwrap(),
                    next
                );
                from = n.dawn_ms;
            }
        }
        let polar = Site {
            latitude_degrees: -85.,
            longitude_degrees: 20.,
            elevation_meters: 0.,
        };
        assert!(next_dusk(polar, MIDNIGHT, 12.).is_err());
    }
}
