//! Compare two sets of readings. A saved target or pose is never a command.
use capture_types::{
    Backend, CoverPosition, EquipmentCheck, EquipmentMark, EquipmentReading as R, LampState,
    PositionState, RecoveryPhase, RecoveryPoint, RecoveryReport, RestartKind, RigAction,
    RigCheckpoint, RoofState,
};

pub(super) const MAX_GAP_MS: u64 = 15 * 60 * 1000;
pub(super) const FRESH_MS: u64 = 5_000;

pub(super) fn recent(previous: &RigCheckpoint, now: &RigCheckpoint) -> bool {
    previous.at_ms >= previous.started_ms
        && previous.started_ms != 0
        && previous.at_ms <= now.started_ms
        && now.at_ms >= now.started_ms
        && now.at_ms.saturating_sub(previous.at_ms) <= MAX_GAP_MS
        && previous.compared_with(now) != Some(RestartKind::ClockMismatch)
}

/// A command, a task or any journal commit after the heartbeat can
/// reveal a backward clock. Do not change the age of the readings.
pub(super) fn newest_evidence(origin: &RecoveryPoint) -> u64 {
    std::iter::once(origin.previous.at_ms)
        .chain(
            origin
                .last_write
                .iter()
                .chain(origin.interrupted_start.iter())
                .map(|e| e.at_ms.max(e.latest_ms)),
        )
        .chain(origin.interrupted.iter().map(|i| i.at_ms))
        .chain(origin.tasks.iter().map(|t| t.started_at_ms.max(t.at_ms)))
        .max()
        .unwrap_or_default()
}

pub(super) fn needs_check(origin: &RecoveryPoint, start: &RigCheckpoint) -> bool {
    let p = &origin.previous;
    !p.clean
        || newest_evidence(origin) > start.started_ms
        || (start.at_ms.saturating_sub(p.at_ms) <= MAX_GAP_MS
            && p.compared_with(start) == Some(RestartKind::ClockMismatch))
        || !origin.interrupted.is_empty()
        || !origin.tasks.is_empty()
        || !p.runs.is_empty()
        || !start.runs.is_empty()
        || p.plan.is_some()
        || start.plan.is_some()
        || origin.restarts > 1
        || (origin.incomplete && p.version != 0)
}

fn model_matches(backend: Backend, before: &Option<String>, after: &Option<String>) -> bool {
    before == after
        && (before.as_ref().is_some_and(|name| !name.trim().is_empty())
            || backend == Backend::Simulator)
}

pub(super) fn same_device(old: &EquipmentMark, live: &EquipmentMark) -> bool {
    compare_device(old, live, true)
}

// Unknown models never trigger automatic action or approval. An operator
// may accept two consistent, complete sets of live readings explicitly.
fn compare_device(old: &EquipmentMark, live: &EquipmentMark, automatic: bool) -> bool {
    let matches = |a: &Option<String>, b: &Option<String>| {
        if automatic {
            model_matches(old.backend, a, b)
        } else {
            a == b
        }
    };
    if !old.connected
        || !live.connected
        || live.id != old.id
        || live.name != old.name
        || live.backend != old.backend
        || live.class != old.class
    {
        return false;
    }
    match (&old.reading, &live.reading) {
        (
            Some(R::Camera {
                model: a,
                width: w,
                height: h,
                ..
            }),
            Some(R::Camera {
                model: b,
                width: x,
                height: y,
                ..
            }),
        ) => (w, h) == (x, y) && *x != 0 && *y != 0 && matches(a, b),
        (Some(R::Mount { model: a, .. }), Some(R::Mount { model: b, .. })) => matches(a, b),
        (Some(a), Some(b)) => std::mem::discriminant(a) == std::mem::discriminant(b),
        _ => false,
    }
}

fn degrees(a: f64, b: f64) -> f64 {
    let d = (a - b).abs().rem_euclid(360.);
    d.min(360. - d)
}

/// Compare stable controls and pose. Do not treat sensor noise, a tracking
/// clock tick, or a vanishing RA scale near the pole as a new decision.
fn changes(a: &R, b: &R) -> Vec<String> {
    let mut notes = Vec::new();
    let mut changed = |condition: bool, note: &str| {
        if condition {
            notes.push(note.to_owned())
        }
    };
    match (a, b) {
        (
            R::Camera {
                gain: g,
                offset: o,
                target_c: c,
                temperature_c: t,
                ..
            },
            R::Camera {
                gain,
                offset,
                target_c,
                temperature_c,
                ..
            },
        ) => {
            changed(g != gain, "Gain changed");
            changed(o != offset, "Offset changed");
            changed(c != target_c, "Cooler changed");
            changed(
                match (*t, *temperature_c) {
                    (Some(a), Some(b)) => (a - b).abs() > 5.,
                    _ => t.is_some() != temperature_c.is_some(),
                },
                "Temperature changed",
            );
        }
        (
            R::Mount {
                parked: p,
                tracking: t,
                position_state: q,
                ra_hours: r,
                dec_degrees: d,
                ..
            },
            R::Mount {
                parked,
                tracking,
                position_state,
                ra_hours,
                dec_degrees,
                ..
            },
        ) => {
            changed(p != parked, "Park changed");
            changed(t != tracking, "Tracking changed");
            changed(q != position_state, "Position trust changed");
            changed(
                !parked
                    && ((d - dec_degrees).abs() > 0.25
                        || degrees(r * 15., ra_hours * 15.) * d.to_radians().cos().abs() > 0.25),
                "Pointing changed",
            );
        }
        (R::Focuser { position: a, .. }, R::Focuser { position: b, .. }) => {
            changed(a != b, "Focus changed")
        }
        (R::Rotator { degrees: a, .. }, R::Rotator { degrees: b, .. }) => {
            changed(degrees(*a, *b) > 0.25, "Angle changed")
        }
        (
            R::FilterWheel {
                slot: a, filter: c, ..
            },
            R::FilterWheel {
                slot: b, filter: d, ..
            },
        ) => changed(a != b || c != d, "Filter changed"),
        (
            R::CoverCalibrator {
                cover: a, lamp: c, ..
            },
            R::CoverCalibrator {
                cover: b, lamp: d, ..
            },
        ) => {
            changed(a != b, "Cover changed");
            changed(c != d, "Lamp changed");
        }
        (R::Switch { channels: a }, R::Switch { channels: b }) => {
            changed(a != b, "Outputs changed")
        }
        _ => changed(true, "Device changed"),
    }
    notes
}

pub(super) fn obstacle(mark: &EquipmentMark, now: u64) -> Option<&'static str> {
    if !mark.connected || mark.reading.is_none() {
        return Some("Reconnect");
    }
    if mark
        .observed_ms
        .is_none_or(|at| at > now || now - at > FRESH_MS)
    {
        return Some("Reading expired");
    }
    if mark.operation.is_some() {
        return Some("Wait for device");
    }
    match mark.reading.as_ref()? {
        R::Camera {
            busy: Some(true), ..
        } => Some("Camera busy"),
        R::Camera { busy: None, .. } => Some("Check shutter"),
        R::Mount { slewing: true, .. }
        | R::Focuser { moving: true, .. }
        | R::Rotator { moving: true, .. }
        | R::FilterWheel { moving: true, .. }
        | R::CoverCalibrator {
            cover: CoverPosition::Moving,
            ..
        } => Some("Still moving"),
        R::Mount {
            position_state: PositionState::Unknown,
            ..
        } => Some("Verify position"),
        R::Mount {
            parked: true,
            tracking: true,
            ..
        } => Some("Check tracking"),
        R::FilterWheel { slot: None, .. } => Some("Select filter"),
        R::CoverCalibrator {
            cover: CoverPosition::Unknown | CoverPosition::Error,
            ..
        } => Some("Check cover"),
        R::CoverCalibrator {
            lamp: LampState::Ready | LampState::Changing,
            ..
        } => Some("Turn lamp off"),
        R::CoverCalibrator {
            lamp: LampState::Error | LampState::Unknown,
            ..
        } => Some("Check lamp"),
        R::Switch { channels }
            if channels
                .iter()
                .any(|c| c.enabled.is_none() && c.value.is_none()) =>
        {
            Some("Check outputs")
        }
        _ => None,
    }
}

pub(super) fn inspect(origin: &RecoveryPoint, current: EquipmentMark, now: u64) -> EquipmentCheck {
    let mut notes = vec![];
    let problem = obstacle(&current, now);
    if let Some(reason) = problem {
        notes.push(reason.to_owned());
    }
    if current.connected {
        match origin.previous.devices.iter().find(|d| d.id == current.id) {
            None => notes.push("New device".into()),
            Some(old) if !old.connected || old.reading.is_none() => {
                notes.push("No prior reading".into())
            }
            Some(old) if !same_device(old, &current) => {
                notes.push(
                    if compare_device(old, &current, false) {
                        "Verify identity"
                    } else {
                        "Identity changed"
                    }
                    .into(),
                );
            }
            Some(old) => {
                if old.observed_ms.is_none_or(|at| {
                    at > origin.previous.at_ms
                        || origin.previous.at_ms - at
                            > if old.operation.is_some() {
                                MAX_GAP_MS
                            } else {
                                30_000
                            }
                }) {
                    notes.push("Old reading".into());
                }
                if let (Some(a), Some(b)) = (&old.reading, &current.reading) {
                    notes.extend(changes(a, b));
                }
            }
        }
    }
    for i in origin.interrupted.iter().filter(|i| {
        i.device == current.id.0 && !matches!(i.action, RigAction::OpenRoof | RigAction::DomeFollow)
    }) {
        if i.action != RigAction::Expose || i.at_ms > now || now - i.at_ms > MAX_GAP_MS {
            let note = match i.action {
                RigAction::FindHome
                | RigAction::Slew
                | RigAction::SetHome
                | RigAction::Unpark
                | RigAction::Park => "Check mount",
                RigAction::Power => "Verify output",
                RigAction::Expose => "Check old exposure",
                _ => "Check interrupted command",
            }
            .to_owned();
            if !notes.contains(&note) {
                notes.push(note);
            }
        }
    }
    EquipmentCheck {
        current,
        blocked: problem.is_some(),
        notes,
    }
}

fn same_shutter(a: &capture_types::ShutterMark, b: &capture_types::ShutterMark) -> bool {
    let flags =
        |s: &capture_types::ShutterMark| s.dome.as_ref().map(|d| (d.phase, d.slaved, d.moving));
    a.name == b.name && a.state == b.state && flags(a) == flags(b)
}

pub(super) fn assess(report: &mut RecoveryReport, live: &RigCheckpoint) {
    let Some(origin) = &report.origin else { return };
    let p = &origin.previous;
    if origin.incomplete {
        report.notes.push("Incomplete checkpoint".into());
    }
    if p.setup != live.setup {
        report.notes.push("Setup changed".into());
    }
    if origin.restarts > 1 {
        report.notes.push("Restarted during review".into());
    }
    let mut blocked = false;
    let newest = newest_evidence(origin);
    if newest > live.started_ms || live.at_ms < live.started_ms || p.started_ms > p.at_ms {
        report.notes.push("Check system clock".into());
        blocked = live.at_ms < newest || live.at_ms < live.started_ms;
    } else if live.at_ms.saturating_sub(p.at_ms) > MAX_GAP_MS || p.started_ms == 0 {
        report.notes.push("Old checkpoint".into());
    } else if report.restart == Some(RestartKind::ClockMismatch)
        || p.compared_with(live) == Some(RestartKind::ClockMismatch)
    {
        report.notes.push("Check system clock".into());
    } else if report.restart == Some(RestartKind::LikelyReboot)
        || p.compared_with(live) == Some(RestartKind::LikelyReboot)
    {
        // Even matching values cannot prove a powered rig kept its reference.
        report.notes.push("Verify equipment after reboot".into());
    }
    for prev in &p.devices {
        if !live.devices.iter().any(|m| m.id == prev.id) {
            report.notes.push(format!("{} removed", prev.name));
        }
    }
    for task in &origin.tasks {
        use capture_types::RecoveryTask;
        let note = match task.task {
            RecoveryTask::Autofocus { .. } => "Check focus",
            RecoveryTask::Centering {} => "Check pointing",
            RecoveryTask::Polar { .. } => "Check alignment",
            RecoveryTask::Survey { .. } => "Check survey position",
            RecoveryTask::Flip { .. } => "Check pier side",
            // Guiding always acquires and settles a fresh star. A lost
            // pulse command or suspect position has its own check.
            RecoveryTask::Guiding {} => continue,
        };
        report.notes.push(note.into());
    }
    for pending in &origin.interrupted {
        if pending.action == RigAction::OpenRoof {
            report
                .notes
                .push(format!("Check {} opening", pending.device));
        } else if pending.action == RigAction::DomeFollow {
            if !live.shutters.iter().any(|s| s.name == pending.device) {
                report
                    .notes
                    .push(format!("Check {} in Safety", pending.device));
                blocked = true;
            }
        } else if !live.devices.iter().any(|d| d.id.0 == pending.device) {
            report.notes.push(format!("Check {}", pending.device));
        }
    }
    for old in &p.shutters {
        if !live.shutters.iter().any(|r| r.name == old.name) {
            report.notes.push(format!("{} removed", old.name));
        }
    }
    for shutter in &live.shutters {
        let name = &shutter.name;
        if !matches!(shutter.state, Some(RoofState::Open | RoofState::Closed))
            || shutter
                .observed_ms
                .is_none_or(|at| at > live.at_ms || live.at_ms - at > 30_000)
        {
            report.notes.push(format!("Check {name} shutter"));
            blocked = true;
            continue;
        }
        if let Some(d) = &shutter.dome {
            use capture_types::DomePhase::*;
            if !matches!(d.phase, Off | External | Unsupported)
                || d.moving == Some(true)
                || d.observed_ms
                    .is_none_or(|at| at > live.at_ms || live.at_ms - at > FRESH_MS)
            {
                report.notes.push(match d.phase {
                    Interrupted => format!("Verify {name} stop in Safety"),
                    Unconfirmed => format!("Check {name} at controller"),
                    _ => format!("Verify {name} motion"),
                });
                blocked = true;
                continue;
            }
            if d.phase == External {
                report.notes.push(format!("{name} following externally"));
                continue;
            }
        }
        if origin
            .interrupted
            .iter()
            .any(|i| i.action == RigAction::DomeFollow && &i.device == name)
        {
            report.notes.push(format!("{name} follow interrupted"));
        } else if !p.shutters.iter().any(|old| same_shutter(old, shutter)) {
            report.notes.push(format!("{name} changed"));
        }
    }
    for action in &report.actions {
        if action.problem.is_some() {
            report
                .notes
                .push(format!("{} stop unconfirmed", action.device.0));
        }
    }
    report.shutters = live.shutters.clone();
    report.devices = live
        .devices
        .iter()
        .cloned()
        .map(|d| inspect(origin, d, live.at_ms))
        .collect();
    if blocked {
        report.phase = RecoveryPhase::Blocked;
    }
}

pub(super) fn verdict(report: &RecoveryReport) -> RecoveryPhase {
    if report.phase == RecoveryPhase::Blocked || report.devices.iter().any(|c| c.blocked) {
        return RecoveryPhase::Blocked;
    }
    if !report.notes.is_empty() || report.devices.iter().any(|c| !c.notes.is_empty()) {
        return RecoveryPhase::Review;
    }
    RecoveryPhase::Verified
}

/// Bind the console decision to these readings. A changed target, output,
/// identity, severity or even a newly discovered problem needs fresh review.
pub(super) fn unchanged(last: &RecoveryReport, now: &RecoveryReport) -> bool {
    last.notes == now.notes
        && last.devices.len() == now.devices.len()
        && last.shutters.len() == now.shutters.len()
        && last
            .shutters
            .iter()
            .all(|a| now.shutters.iter().any(|b| same_shutter(a, b)))
        && last.devices.iter().all(|a| {
            now.devices.iter().any(|b| {
                let (x, y) = (&a.current, &b.current);
                a.notes == b.notes
                    && !b.blocked
                    && compare_device(x, y, false)
                    && x.reading
                        .as_ref()
                        .zip(y.reading.as_ref())
                        .is_some_and(|(before, after)| changes(before, after).is_empty())
            })
        })
}
