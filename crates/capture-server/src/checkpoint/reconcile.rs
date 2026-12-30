//! One startup pass, then operator-initiated read-only checks. There is
//! never a retry of a protective command, even after another process loss.
use super::{
    AppState, Checkpoints, Duration, Instant, JoinHandle, RecoveryPhase, RecoveryReport,
    RestartHold, Review, RigCheckpoint, api, assess,
};
use capture_store::now_ms;
use capture_types::{
    Connection, DeviceCommand, DeviceId, EquipmentMark, EquipmentReading as R, EventKind,
    LampState, PlanStage, ProtectiveAction, RecoveryDecision, RecoveryPoint, RigAction, SafetyKind,
    SafetyPhase,
};
use std::collections::BTreeMap;

const READ_LIMIT: Duration = Duration::from_secs(9);
const ACTION_LIMIT: Duration = Duration::from_secs(10);

type Readings = BTreeMap<DeviceId, Instant>;

/// Both the command and the last observation must refer to the same device.
/// A park, a cover or roof movement can be protective. Never interrupt one.
pub(super) fn protect(
    origin: &RecoveryPoint,
    live: &RigCheckpoint,
    device: &EquipmentMark,
) -> Option<DeviceCommand> {
    let p = &origin.previous;
    if origin.restarts != 1
        || origin.incomplete
        || p.clean
        || p.setup != live.setup
        || assess::newest_evidence(origin) > live.started_ms
        || !assess::recent(p, live)
        || !device.connected
        || device.operation.is_some()
        || device
            .observed_ms
            .is_none_or(|t| t > live.at_ms || live.at_ms - t > assess::FRESH_MS)
    {
        return None;
    }
    let old = p.devices.iter().find(|old| old.id == device.id)?;
    if !assess::same_device(old, device)
        || old
            .observed_ms
            .is_none_or(|t| t > p.at_ms || p.at_ms - t > assess::MAX_GAP_MS)
    {
        return None;
    }
    // The lamp-on command can have finished before an interrupted flat.
    // Extinguish only the same lit panel held for this automatic sequence.
    if old.owner.as_deref() == Some(capture_session::AUTOMATIC_FLATS)
        && let (
            Some(R::CoverCalibrator {
                lamp: LampState::Ready,
                brightness: Some(a),
                ..
            }),
            Some(R::CoverCalibrator {
                lamp: LampState::Ready,
                brightness: Some(b),
                ..
            }),
        ) = (&old.reading, &device.reading)
        && a == b
        && *a > 0
    {
        return Some(DeviceCommand::Lamp { brightness: 0 });
    }
    let interrupted = origin
        .interrupted
        .iter()
        .find(|i| i.device == device.id.0)?;
    if interrupted.at_ms > live.at_ms
        || live.at_ms - interrupted.at_ms > assess::MAX_GAP_MS
        || old.operation != Some(interrupted.action)
        || old
            .since_ms
            .is_none_or(|since| since.abs_diff(interrupted.at_ms) > 5_000)
    {
        return None;
    }
    match (device.reading.as_ref()?, interrupted.action) {
        (
            R::Camera {
                busy: Some(true),
                can_abort: Some(true),
                ..
            },
            RigAction::Expose,
        )
        | (
            R::Mount {
                slewing: true,
                parked: false,
                ..
            },
            RigAction::Slew | RigAction::FindHome,
        )
        | (R::Focuser { moving: true, .. }, RigAction::MoveFocuser)
        | (R::Rotator { moving: true, .. }, RigAction::Rotate) => Some(DeviceCommand::Abort {}),
        (
            R::CoverCalibrator {
                lamp: LampState::Ready | LampState::Changing,
                ..
            },
            RigAction::Lamp,
        ) => Some(DeviceCommand::Lamp { brightness: 0 }),
        _ => None,
    }
}

fn shutters_ready(app: &AppState) -> bool {
    app.safety
        .state()
        .sources
        .iter()
        .filter(|s| s.enabled && s.kind == SafetyKind::Roof)
        .all(|s| {
            s.answered_at_ms.is_some()
                && s.dome.as_ref().is_none_or(|d| d.observed_ms.is_some())
                && s.failed_checks == 0
                && !s.drill
                && !matches!(
                    s.phase,
                    SafetyPhase::Stale
                        | SafetyPhase::Faulted
                        | SafetyPhase::Unknown
                        | SafetyPhase::Grace
                )
        })
}

/// Require actual owner polls since this check began, including a second
/// one after any stop. Reading a cached snapshot twice does not count.
async fn readings(app: &AppState, since: Instant, prior: &Readings) -> Readings {
    let mut current = Readings::new();
    while since.elapsed() < READ_LIMIT {
        current.clear();
        for device in app.rig.devices() {
            let snap = device.snapshot();
            if let Some(at) = snap.read_at
                && at >= since
                && prior.get(device.id()).is_none_or(|p| at > *p)
                && snap.connection == Connection::Connected
                && snap.running.is_none()
                // A persistent position hold forbids motion but still
                // allows a fresh read to authorize a matching stop.
                && (!snap.motion_blocked || snap.position_check.is_some())
            {
                current.insert(device.id().clone(), at);
            }
        }
        if current.len() == app.rig.devices().len() && shutters_ready(app) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(90)).await;
    }
    current
}

async fn stop_once(
    app: &AppState,
    origin: &RecoveryPoint,
    live: &RigCheckpoint,
    fresh: &Readings,
) -> Result<Vec<ProtectiveAction>, String> {
    let mut work = tokio::task::JoinSet::new();
    for current in &live.devices {
        let Some(command) = protect(origin, live, current) else {
            continue;
        };
        if !fresh.contains_key(&current.id) {
            continue;
        }
        let rig = app.rig.clone();
        let id = current.id.clone();
        let safety = app.safety.clone();
        let ending = app.stopping.subscribe();
        work.spawn(async move {
            let device = rig.get(&id.0)?;
            let state = safety.state();
            if state.acting
                || state.trouble.is_some()
                || device.snapshot().running.is_some()
                || device.stops() != 0
                || *ending.borrow()
            {
                return None;
            }
            let at_ms = now_ms();
            let action = RigAction::from(&command);
            let result = tokio::time::timeout(ACTION_LIMIT, async {
                match command {
                    DeviceCommand::Abort {} => device.halt().await,
                    other => device.command(other).await,
                }
            })
            .await;
            let problem = match result {
                Ok(Ok(())) => None,
                Ok(Err(_)) => Some("Check stop".into()),
                Err(_) => Some("Stop timed out".into()),
            };
            Some(ProtectiveAction {
                device: device.id().clone(),
                action,
                at_ms,
                problem,
            })
        });
    }
    let mut actions = vec![];
    while let Some(done) = work.join_next().await {
        // Joining a failed worker must never authorize startup.
        if let Some(action) = done.map_err(|e| e.to_string())? {
            actions.push(action);
        }
    }
    actions.sort_by(|a, b| a.device.cmp(&b.device));
    Ok(actions)
}

fn pause_plan(app: &AppState) -> Result<(), String> {
    if app.director.state().run.as_ref().is_some_and(|plan| {
        !plan.stage.ended()
            && !matches!(
                plan.stage,
                PlanStage::Pausing {}
                    | PlanStage::Paused { .. }
                    | PlanStage::Stopping {}
                    | PlanStage::Finishing {}
            )
    }) {
        app.director.pause_recovery().map_err(|e| e.to_string())?;
    }
    Ok(())
}

struct Polls {
    first: Readings,
    last: Readings,
    actions: Vec<ProtectiveAction>,
    protection: u64,
}

async fn observe(app: &AppState, book: &Checkpoints, automatic: bool) -> Result<Polls, String> {
    let protection = app.safety.acts();
    let first = readings(app, Instant::now(), &Readings::new()).await;
    let mut actions = vec![];
    let report = api::report(book);
    if automatic
        && app.safety.acts() == protection
        && report.restart != Some(capture_types::RestartKind::ClockMismatch)
        && let Some(origin) = report.origin
    {
        let live = book.sample(app).map_err(|e| e.to_string())?;
        actions = stop_once(app, &origin, &live, &first).await?;
    }
    let last = readings(app, Instant::now(), &first).await;
    Ok(Polls {
        first,
        last,
        actions,
        protection,
    })
}

fn evaluate(
    app: &AppState,
    report: &mut RecoveryReport,
    live: &RigCheckpoint,
    polls: Polls,
    request: Option<&Review>,
) {
    report.notes.clear();
    report.actions.extend(polls.actions);
    assess::assess(report, live);
    for checked in &mut report.devices {
        let id = &checked.current.id;
        let snapshot = app.rig.get(&id.0).map(|d| d.snapshot());
        if !polls.first.contains_key(id)
            || !polls.last.contains_key(id)
            || snapshot.as_ref().is_none_or(|s| {
                s.motion_blocked || s.connection != Connection::Connected || s.running.is_some()
            })
        {
            if !checked.blocked {
                checked.notes.push("Read device again".into());
            }
            checked.blocked = true;
        }
        for action in report.actions.iter_mut().filter(|a| &a.device == id) {
            if checked.blocked && action.problem.is_none() {
                action.problem = Some("Check stop".into());
            }
        }
    }
    let state = app.safety.state();
    if state.acting
        || state.trouble.is_some()
        || !shutters_ready(app)
        || app.safety.acts() != polls.protection
    {
        if report.phase != RecoveryPhase::Blocked {
            report.notes.push("Check Safety".into());
        }
        report.phase = RecoveryPhase::Blocked;
    }
    // A held dome may be missing from the current setup. Never clear
    // that hold, even when every *visible* controller reports idle.
    if report.phase != RecoveryPhase::Blocked
        && let Err(why) = app.safety.check_dome_idle()
    {
        report.phase = RecoveryPhase::Blocked;
        report.notes.push(why.to_string());
    }
    report.phase = assess::verdict(report);
    if let Some(accept) = request.and_then(|r| r.accept.as_ref())
        && report.phase == RecoveryPhase::Review
        && assess::unchanged(accept, report)
    {
        report.accepted = true;
        report.phase = RecoveryPhase::Verified;
    }
    report.checked_at_ms = Some(live.at_ms);
    report.review =
        (report.phase == RecoveryPhase::Review).then(|| uuid::Uuid::new_v4().to_string());
}

fn finish(
    app: &AppState,
    book: &Checkpoints,
    polls: Polls,
    request: Option<Review>,
) -> Result<(), String> {
    let _writer = book.0.writing.lock().unwrap_or_else(|e| e.into_inner());
    if *app.stopping.borrow() {
        return Ok(());
    }
    let mut report = api::report(book);
    let live = book.sample(app).map_err(|e| e.to_string())?;
    evaluate(app, &mut report, &live, polls, request.as_ref());
    let released = report.phase == RecoveryPhase::Verified;
    if !released {
        pause_plan(app)?;
    }
    let mut notes = report.notes.clone();
    for item in &report.devices {
        notes.extend(
            item.notes
                .iter()
                .map(|n| format!("{} · {n}", item.current.name)),
        );
    }
    let Some(origin) = report.origin.as_ref() else {
        return Err("Missing recovery point".into());
    };
    let decision = RecoveryDecision {
        session: report.session.clone(),
        previous_at_ms: origin.previous.at_ms,
        actor: request.map(|r| r.actor),
        phase: report.phase,
        notes,
        accepted: report.accepted,
    };
    let entry = app
        .rig
        .journal()
        .decide_recovery(&live, decision)
        .map_err(|e| e.to_string())?;
    {
        let mut latest = book.lock();
        latest.point = Some(live);
        latest.reviewed = report.review.as_ref().map(|_| Instant::now());
        latest.fault = None;
        latest.report = Some(report);
        app.safety
            .set_restart((!released).then_some(RestartHold::Review));
    }
    book.publish(app);
    app.rig.bus().publish(EventKind::Journal { entry });
    Ok(())
}

fn failed(app: &AppState, book: &Checkpoints, why: String) {
    tracing::error!(why, "equipment verification failed");
    if let Err(e) = pause_plan(app) {
        tracing::error!(why = e, "could not preserve plan pause");
    }
    let mut latest = book.lock();
    latest.fault = Some(why);
    latest.reviewed = None;
    if let Some(report) = &mut latest.report {
        report.phase = RecoveryPhase::Blocked;
        report.notes = vec!["Check journal and retry".into()];
        report.review = None;
    }
    app.safety.set_restart(Some(RestartHold::Review));
    drop(latest);
    book.publish(app);
}

pub(crate) fn verify(app: &AppState) -> Option<JoinHandle<()>> {
    let book = app.checkpoints.clone()?;
    if api::report(&book).phase != RecoveryPhase::Checking {
        return None;
    }
    let app = app.clone();
    Some(tokio::spawn(async move {
        let mut ending = app.stopping.subscribe();
        loop {
            let requested = book.lock().request.take();
            let observed = tokio::select! {
                biased;
                _=ending.wait_for(|v| *v)=>return,
                result=observe(&app,&book,requested.is_none())=>result,
            };
            let state = app.clone();
            let current = book.clone();
            match tokio::task::spawn_blocking(move || {
                finish(&state, &current, observed?, requested)
            })
            .await
            {
                Ok(Ok(())) => {}
                Ok(Err(e)) => failed(&app, &book, e),
                Err(e) => failed(&app, &book, e.to_string()),
            }
            if app.safety.restart().is_none() {
                return;
            }
            tokio::select! {
                biased;
                _=ending.wait_for(|v|*v)=>return,
                ()=book.0.wake.notified()=>{},
            }
        }
    }))
}
