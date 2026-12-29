//! Temperature moves use one verified focus point. The motor position
//! predicted from it is absolute even after many fractional corrections.
//! A saved reference is only a starting point for a fresh verification.
use super::*;
use capture_device::{BacklashConfig, focuser};
use capture_types::{Backend, FocusReference, TemperatureFocus};
use sha2::{Digest, Sha256};

const NIGHT_GAP: u64 = 6 * 60 * 60 * 1000;
const OLDEST: u64 = 30 * 24 * 60 * 60 * 1000;
const FRESH: Duration = Duration::from_secs(15);

fn profile(rig: &Rig, id: &DeviceId) -> Option<String> {
    let camera = rig.get(&id.0)?;
    let mut path = Vec::new();
    for d in std::iter::once(camera).chain(rig.light_path(id)) {
        let info = d.info();
        if rig.focus_profile().is_none() && info.backend != Backend::Simulator {
            return None;
        }
        path.push((d.id(), &info.name, &info.backend));
    }
    let bytes = serde_json::to_vec(&(rig.focus_profile(), rig.camera_profile(id), path)).ok()?;
    use std::fmt::Write;
    let mut key = String::with_capacity(64);
    for byte in Sha256::digest(bytes) {
        write!(key, "{byte:02x}").ok()?;
    }
    Some(key)
}

pub(super) fn restore(rig: &Rig, t: &mut AutofocusTriggers) {
    if let Some(v) = &t.thermal
        && (v.profile.is_none() || v.profile != profile(rig, &t.request.camera))
    {
        t.thermal = None;
    }
}

fn ready(d: &DeviceHandle) -> Option<DeviceState> {
    let s = d.snapshot();
    if s.connection != Connection::Connected
        || s.motion_blocked
        || s.running.is_some()
        || s.read_at?.elapsed() > FRESH
    {
        return None;
    }
    s.state
}

fn reading(d: &DeviceHandle) -> Option<FocuserState> {
    let DeviceState::Focuser(f) = ready(d)? else {
        return None;
    };
    (!f.moving
        && (0..=f.max_position).contains(&f.position)
        && (-100.0..=100.0).contains(&f.temperature_c?))
    .then_some(f)
}

fn filter(rig: &Rig, id: &DeviceId) -> Option<(Option<u32>, Option<String>)> {
    let Some(d) = rig.behind(id, DeviceClass::FilterWheel) else {
        return Some((None, None));
    };
    let DeviceState::FilterWheel(w) = ready(d)? else {
        return None;
    };
    let slot = w.current?;
    (!w.moving).then_some((Some(slot), Some(w.slots.get(slot as usize)?.clone())))
}

pub(super) fn reference(rig: &Rig, run: &AutofocusRun, position: i32) -> Option<FocusReference> {
    let id = &run.request.camera;
    let at = reading(rig.behind(id, DeviceClass::Focuser)?)?;
    let (slot, filter) = filter(rig, id)?;
    if at.uncompensated || at.position != position {
        return None;
    }
    Some(FocusReference {
        profile: profile(rig, id)?,
        at_ms: now_ms(),
        position,
        temperature_c: at.temperature_c?,
        filter,
        slot,
        max_position: at.max_position,
    })
}

fn permitted(t: &TemperatureFocus, at: &FocuserState) -> bool {
    match at.temperature_compensation {
        Some(active) => !active,
        None => t.driver_off,
    }
}

fn valid(t: &TemperatureFocus, at: &FocuserState) -> bool {
    t.steps_per_c.is_finite()
        && t.steps_per_c != 0.0
        && t.steps_per_c.abs() <= 10000.
        && (1..=10000).contains(&t.max_steps)
        && t.max_steps <= at.max_position as u32
}

pub(super) fn validate(rig: &Rig, triggers: &mut AutofocusTriggers) -> Result<(), DeviceError> {
    let Some(t) = &mut triggers.thermal else {
        return Ok(());
    };
    let id = &triggers.request.camera;
    let reject = |s: &str| DeviceError::Rejected(s.into());
    let current = profile(rig, id).ok_or_else(|| reject("Check the focus setup"))?;
    if t.profile.as_ref().is_some_and(|p| p != &current) {
        return Err(reject("Setup changed. Review temperature moves"));
    }
    let at = rig
        .behind(id, DeviceClass::Focuser)
        .and_then(reading)
        .ok_or_else(|| reject("Check the focuser temperature"))?;
    if !valid(t, &at) {
        return Err(reject(
            "Use ±1–10000 steps/°C or a fraction. Limit moves to 1–10000 steps within travel",
        ));
    }
    if !permitted(t, &at) {
        return Err(reject("Turn off driver compensation first"));
    }
    if at.temperature_compensation.is_some() {
        t.driver_off = false;
    }
    t.profile = Some(current);
    Ok(())
}

pub(super) fn idle(rig: &Rig, camera: &DeviceHandle) -> bool {
    std::iter::once(camera)
        .chain(
            [DeviceClass::Focuser, DeviceClass::FilterWheel]
                .into_iter()
                .filter_map(|class| rig.behind(camera.id(), class)),
        )
        .all(|d| !d.busy() && d.snapshot().held_by.is_none())
}

pub(super) fn enabled(rig: &Rig, id: &DeviceId, t: Option<&TemperatureFocus>) -> bool {
    let Some(t) = t else { return false };
    let Some(f) = rig.behind(id, DeviceClass::Focuser) else {
        return false;
    };
    reading(f).is_some_and(|at| valid(t, &at) && permitted(t, &at))
        && f.may_adjust_focus().is_ok()
        && filter(rig, id).is_some()
        && t.profile.is_some()
        && t.profile == profile(rig, id)
}

#[derive(Debug, Clone)]
pub(super) struct Anchor {
    reference: FocusReference,
    expected: i32,
    applied: i32,
    last_seq: u64,
    last_light: Option<u64>,
    pending: bool,
}

impl Anchor {
    pub(super) fn new(run: &AutofocusRun, seq: u64) -> Option<Self> {
        let AutofocusStage::Focused { position, hfr } = run.stage else {
            return None;
        };
        if run.guide_error.is_some() || run.hfr_limit_px.is_some_and(|l| hfr > l) {
            return None;
        }
        Some(Self {
            reference: run.reference.clone()?,
            expected: position,
            applied: 0,
            last_seq: seq,
            last_light: Some(now_ms()),
            pending: false,
        })
    }

    pub(super) fn restore(rig: &Rig, run: &AutofocusRun, seq: u64) -> Option<Self> {
        let mut anchor = Self::new(run, seq)?;
        anchor.last_light = None;
        // A later manual command always wins, even after a restart.
        let last = rig
            .journal()
            .last_command(&run.focuser)
            .ok()?
            .unwrap_or_default();
        if last > seq {
            let entry = rig.journal().last_of("focus_adjusted").ok()??;
            let JournalRecord::FocusAdjusted {
                camera,
                position,
                initial: false,
                ..
            } = entry.record
            else {
                return None;
            };
            if camera != run.request.camera || entry.seq <= last {
                return None;
            }
            anchor.shift(position, entry.seq);
        }
        Some(anchor)
    }

    pub(super) fn cold(&self) -> bool {
        self.last_light
            .is_none_or(|time| now_ms().saturating_sub(time) >= NIGHT_GAP)
    }

    pub(super) fn light(&mut self, frame: &FrameSummary) {
        // A cold reference can never become verified by taking a light.
        if !self.cold() {
            self.last_light = Some(now_ms());
            self.pending = !frame.mount_moved && !frame.guide_lost;
        }
    }

    pub(super) fn shift(&mut self, position: i32, seq: u64) {
        self.expected = position;
        self.last_seq = seq;
    }
}

struct Move {
    before: FocuserState,
    position: i32,
    delta: i32,
    initial: bool,
}

fn target(
    reference: &FocusReference,
    at: &FocuserState,
    t: &TemperatureFocus,
    offset: i32,
) -> Option<(i32, i32)> {
    let change = ((at.temperature_c? - reference.temperature_c) * t.steps_per_c).round();
    if !change.is_finite() || change.abs() > f64::from(t.max_steps) {
        return None;
    }
    let delta = change as i32;
    let base = reference.position.checked_add(delta)?;
    let position = base.checked_add(offset)?;
    if base < 0
        || base > at.max_position
        || position < 0
        || position > at.max_position
        || position == at.position
        || position.abs_diff(at.position) > t.max_steps
    {
        return None;
    }
    if let Some(approach) = at.approach {
        let config = BacklashConfig {
            approach,
            overshoot: at.overshoot,
        };
        let plan = focuser::plan(
            at.position,
            position,
            at.last_direction,
            config,
            at.max_position,
        );
        if !plan.compensated
            || plan
                .legs
                .iter()
                .any(|p| p.abs_diff(at.position) > t.max_steps)
        {
            return None;
        }
    }
    Some((position, delta))
}

fn plan(
    rig: &Rig,
    latest: &Mutex<Latest>,
    id: &DeviceId,
    t: &TemperatureFocus,
    initial: bool,
) -> Option<Move> {
    if !enabled(rig, id, Some(t)) {
        return None;
    }
    let f = rig.behind(id, DeviceClass::Focuser)?;
    let before = reading(f)?;
    let (slot, name) = filter(rig, id)?;
    let latest = lock(latest);
    let saved = latest
        .triggers
        .iter()
        .find(|v| v.request.camera == *id)?
        .thermal
        .as_ref()?;
    let anchor = latest.watches.get(id)?.thermal.as_ref()?;
    let r = &anchor.reference;
    let age = now_ms().checked_sub(r.at_ms)?;
    if t != saved
        || Some(&r.profile) != t.profile.as_ref()
        || r.max_position != before.max_position
        || age > OLDEST
        || initial != anchor.cold()
        || before.position != anchor.expected
        || before.uncompensated
        || (initial && !t.use_reference)
        || rig
            .journal()
            .last_command(f.id())
            .ok()?
            .is_some_and(|seq| seq > anchor.last_seq)
    {
        return None;
    }
    // For measured offsets the selected filter can differ from the one
    // used for verification. Use the absolute position of the reference
    // filter as the thermal origin and preserve the active offset.
    let offset = if let Some(p) = latest
        .profiles
        .iter()
        .find(|p| p.enabled && p.request.camera == *id)
    {
        if Some(p.reference) != r.slot || p.slots.get(p.reference as usize) != r.filter.as_ref() {
            return None;
        }
        if initial {
            if slot != r.slot || name != r.filter {
                return None;
            }
            0
        } else {
            let base = latest.anchors.get(id)?;
            if slot != Some(base.slot)
                || base.position != before.position
                || base.base != r.position.checked_add(anchor.applied)?
            {
                return None;
            }
            base.position.checked_sub(base.base)?
        }
    } else {
        if slot != r.slot
            || name != r.filter
            || (!initial && before.position != r.position.checked_add(anchor.applied)?)
        {
            return None;
        }
        0
    };
    let (position, delta) = target(r, &before, t, offset)?;
    Some(Move {
        before,
        position,
        delta,
        initial,
    })
}

impl Move {
    async fn apply(
        &self,
        rig: &Rig,
        claim: &Claim,
        id: &DeviceId,
    ) -> Result<(FocuserState, u64), DeviceError> {
        let f = rig.behind(id, DeviceClass::Focuser).ok_or_else(stopped)?;
        claim
            .thermal_move(f.id(), self.position, self.before.clone())
            .await?;
        let at = focuser_state(rig, f.id())?;
        if at.moving || at.position != self.position || at.uncompensated {
            return Err(DeviceError::FocusHold("Check focuser position".into()));
        }
        let entry = rig
            .record(JournalRecord::FocusAdjusted {
                camera: id.clone(),
                position: at.position,
                steps: at.position - self.before.position,
                temperature_c: self.before.temperature_c.expect("validated temperature"),
                initial: self.initial,
            })
            .map_err(|e| DeviceError::Storage(e.to_string()))?;
        Ok((at, entry.seq))
    }
}

impl Autofocus {
    pub(super) async fn correct(
        &self,
        camera: &DeviceHandle,
        stops: u64,
        t: &TemperatureFocus,
    ) -> Result<(), DeviceError> {
        let id = camera.id();
        let pending = lock(&self.latest)
            .watches
            .get_mut(id)
            .and_then(|w| w.thermal.as_mut())
            .is_some_and(|a| std::mem::take(&mut a.pending));
        if !pending || plan(&self.rig, &self.latest, id, t, false).is_none() {
            return Ok(());
        }
        let Some(f) = self.rig.behind(id, DeviceClass::Focuser) else {
            return Ok(());
        };
        let mut devices = vec![id.clone(), f.id().clone()];
        devices.extend(
            self.rig
                .behind(id, DeviceClass::FilterWheel)
                .map(|w| w.id().clone()),
        );
        let Ok(claim) = Claim::take(self.rig.clone(), devices, "Temperature focus") else {
            return Ok(());
        };
        if camera.stops() != stops {
            return Err(stopped());
        }
        let guide = lock(&self.latest)
            .guider
            .as_ref()
            .and_then(std::sync::Weak::upgrade);
        let hold = match guide {
            Some(g) => g.hold_for_focus(id).await?,
            None => None,
        };
        let result = async {
            if camera.stops() != stops || claim.ending() != Ending::None {
                return Err(stopped());
            }
            let Some(next) = plan(&self.rig, &self.latest, id, t, false) else {
                return Ok(());
            };
            let (at, seq) = next.apply(&self.rig, &claim, id).await?;
            let mut latest = lock(&self.latest);
            if let Some(base) = latest.anchors.get_mut(id) {
                base.base += at.position - base.position;
                base.position = at.position;
            }
            if let Some(a) = latest.watches.get_mut(id).and_then(|w| w.thermal.as_mut()) {
                a.applied = next.delta;
                a.shift(at.position, seq);
            }
            Ok(())
        }
        .await;
        if let Some(hold) = hold
            && claim.ending() != Ending::Stopped
        {
            hold.resume().await?;
        }
        result
    }
}

impl Sweep {
    pub(super) async fn use_reference(&mut self) -> Result<(), DeviceError> {
        if !self.allow_reference {
            return Ok(());
        }
        let id = &self.run.request.camera;
        let t = lock(&self.latest)
            .triggers
            .iter()
            .find(|v| v.request.camera == *id)
            .and_then(|v| v.thermal.clone());
        let Some(t) = t.filter(|t| t.use_reference) else {
            return Ok(());
        };
        if let Some(next) = plan(&self.rig, &self.latest, id, &t, true) {
            let (at, _) = next.apply(&self.rig, &self.claim, id).await?;
            self.moved = true;
            self.at = at;
        }
        Ok(())
    }
}
