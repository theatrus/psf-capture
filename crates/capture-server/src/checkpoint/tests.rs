use super::*;
use crate::Access;
use capture_device::{DeviceError, Driver, DriverInfo, Interrupt, OwnerConfig, Rig};
use capture_types::{Backend, CameraState, DeviceCommand, DeviceId, RigAction};
use std::sync::atomic::{AtomicU32, Ordering};

#[derive(Clone, Copy, PartialEq)]
enum ResultOfStop {
    Idle,
    LostReply,
    Busy,
}

struct Survivor {
    calls: Arc<AtomicU32>,
    when_stopped: ResultOfStop,
}
impl Driver for Survivor {
    fn info(&self) -> DriverInfo {
        DriverInfo {
            class: DeviceClass::Camera,
            name: "Camera".into(),
            backend: Backend::Alpaca,
        }
    }
    fn state(&mut self) -> Result<DeviceState, DeviceError> {
        Ok(DeviceState::Camera(CameraState {
            model: Some("Camera A".into()),
            width: 100,
            height: 75,
            can_abort: Some(true),
            busy: Some(
                self.calls.load(Ordering::SeqCst) == 0 || self.when_stopped == ResultOfStop::Busy,
            ),
            ..Default::default()
        }))
    }
    fn command(&mut self, c: &DeviceCommand, _: &Interrupt) -> Result<(), DeviceError> {
        assert!(matches!(c, DeviceCommand::Abort {}), "replayed {c:?}");
        self.calls.fetch_add(1, Ordering::SeqCst);
        if self.when_stopped == ResultOfStop::LostReply {
            return Err(DeviceError::Uncertain("No reply".into()));
        }
        Ok(())
    }
}

fn boot(app: &mut AppState, setup: &Setup) -> Checkpoints {
    let entry = app
        .rig
        .record(JournalRecord::Started {
            version: "test".into(),
        })
        .unwrap();
    app.begin_checkpoint(setup, entry.seq, entry.at_ms).unwrap()
}

async fn interrupted(result: ResultOfStop) -> (AppState, Arc<AtomicU32>) {
    let calls = Arc::new(AtomicU32::new(0));
    let mut rig = Rig::in_memory().unwrap();
    let id = DeviceId::new("camera");
    rig.add(
        id.clone(),
        Box::new(Survivor {
            calls: calls.clone(),
            when_stopped: result,
        }),
        OwnerConfig {
            poll_interval: Duration::from_millis(25),
            ..Default::default()
        },
    )
    .unwrap();
    let rig = Arc::new(rig);
    assert!(
        rig.get("camera")
            .unwrap()
            .settled(Duration::from_secs(2))
            .await
    );
    let mut app = AppState::new(rig.clone(), "test", Access::loopback());
    let book = boot(&mut app, &Setup::default());
    let intent = rig
        .journal()
        .append(
            Some(&id),
            JournalRecord::CommandIssued {
                command: DeviceCommand::look(45.),
                actor: None,
            },
        )
        .unwrap();
    let mut before = book.sample(&app).unwrap();
    let observed = &mut before.devices[0];
    observed.operation = Some(RigAction::Expose);
    observed.since_ms = Some(intent.at_ms);
    rig.journal().save_checkpoint(&before, false).unwrap();
    (app, calls)
}

async fn wait(app: &AppState, book: &Checkpoints) -> RecoveryReport {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let checked = api::report(book);
            if checked.phase != RecoveryPhase::Checking {
                return checked;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{:?} {:?}", api::report(book), app.rig.summaries()))
}

#[tokio::test]
async fn confirm_idle_after_one_protective_command_even_if_the_response_is_lost() {
    for (result, expected) in [
        (ResultOfStop::Idle, RecoveryPhase::Verified),
        (ResultOfStop::Busy, RecoveryPhase::Blocked),
        (ResultOfStop::LostReply, RecoveryPhase::Review),
    ] {
        let (mut app, calls) = interrupted(result).await;
        let book = boot(&mut app, &Setup::default());
        assert_eq!(app.safety.restart(), Some(RestartHold::Checking));
        let worker = verify(&app).unwrap();
        let report = wait(&app, &book).await;
        assert_eq!(report.phase, expected, "{report:?}");
        assert_eq!(report.actions.len(), 1);
        assert_eq!(
            report.actions[0].problem.is_some(),
            result != ResultOfStop::Idle
        );
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(
            app.safety.check_restart().is_ok(),
            result == ResultOfStop::Idle
        );
        assert!(app.rig.journal().last_of("recovery").unwrap().is_some());
        app.stopping.send_replace(true);
        worker.await.unwrap();
        app.rig.shutdown(Duration::from_secs(2));
    }
}

#[tokio::test]
async fn a_new_setup_never_stops_or_accepts_a_surviving_busy_camera() {
    let (mut app, calls) = interrupted(ResultOfStop::Idle).await;
    let book = boot(
        &mut app,
        &Setup {
            simulate: true,
            ..Default::default()
        },
    );
    let worker = verify(&app).unwrap();
    let report = wait(&app, &book).await;
    assert_eq!(report.phase, RecoveryPhase::Blocked, "{report:?}");
    assert!(report.notes.contains(&"Setup changed".into()));
    assert!(report.review.is_none());
    assert!(report.devices[0].blocked);
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    app.stopping.send_replace(true);
    worker.await.unwrap();
    app.rig.shutdown(Duration::from_secs(2));
}

#[tokio::test]
async fn require_recent_identity_and_an_interruption_even_to_stop_a_busy_device() {
    let (mut app, calls) = interrupted(ResultOfStop::Idle).await;
    let book = boot(&mut app, &Setup::default());
    let live = book.sample(&app).unwrap();
    let report = api::report(&book);
    let original = report.origin.unwrap();
    let stop = |o: &capture_types::RecoveryPoint| reconcile::protect(o, &live, &live.devices[0]);
    assert_eq!(stop(&original), Some(DeviceCommand::Abort {}));
    let mut stale = original.clone();
    stale.previous.at_ms = live.started_ms - assess::MAX_GAP_MS - 1;
    stale.previous.started_ms = stale.previous.at_ms - 1000;
    assert!(!assess::recent(&stale.previous, &live));
    assert_eq!(stop(&stale), None);
    let mut backward = original.clone();
    backward.previous.at_ms = live.started_ms + 1;
    assert!(!assess::recent(&backward.previous, &live));
    assert_eq!(stop(&backward), None);
    let mut later_write = original.clone();
    later_write.last_write = Some(capture_types::RecoveryEvent {
        seq: original.previous.through + 1,
        at_ms: live.started_ms,
        latest_ms: live.started_ms + 1,
    });
    assert_eq!(stop(&later_write), None);
    let mut future_task = original.clone();
    future_task.tasks.push(capture_types::InterruptedTask {
        seq: original.previous.through,
        at_ms: live.started_ms,
        started_at_ms: live.started_ms + 1,
        device: DeviceId::new("mount"),
        camera: DeviceId::new("guide"),
        task: capture_types::RecoveryTask::Guiding {},
    });
    assert_eq!(stop(&future_task), None);
    let mut newer = original.clone();
    newer.restarts = 2;
    assert_eq!(stop(&newer), None);
    let mut missing = original.clone();
    missing.interrupted.clear();
    assert_eq!(stop(&missing), None);
    let mut replaced = original;
    if let Some(EquipmentReading::Camera { model, .. }) = &mut replaced.previous.devices[0].reading
    {
        *model = Some("Camera B".into());
    }
    assert_eq!(stop(&replaced), None);
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    app.rig.shutdown(Duration::from_secs(2));
}

#[tokio::test]
async fn extinguish_only_the_matching_lamp_claimed_for_automatic_flats() {
    use capture_types::{CoverPosition, LampState};
    let (mut app, _) = interrupted(ResultOfStop::Idle).await;
    let book = boot(&mut app, &Setup::default());
    let live = book.sample(&app).unwrap();
    let mut origin = api::report(&book).origin.unwrap();
    origin.interrupted.clear();
    let panel = |brightness| EquipmentReading::CoverCalibrator {
        cover: CoverPosition::Closed,
        lamp: LampState::Ready,
        brightness: Some(brightness),
    };
    let mut current = live.devices[0].clone();
    current.class = DeviceClass::CoverCalibrator;
    current.reading = Some(panel(1200));
    origin.previous.devices = vec![current.clone()];
    assert!(reconcile::protect(&origin, &live, &current).is_none());
    origin.previous.devices[0].owner = Some(capture_session::AUTOMATIC_FLATS.into());
    assert_eq!(
        reconcile::protect(&origin, &live, &current),
        Some(DeviceCommand::Lamp { brightness: 0 })
    );
    current.reading = Some(panel(1201));
    assert!(reconcile::protect(&origin, &live, &current).is_none());
    app.rig.shutdown(Duration::from_secs(2));
}

#[tokio::test]
async fn an_unknown_model_needs_an_explicit_decision_on_unchanged_readings() {
    let (mut app, calls) = interrupted(ResultOfStop::Idle).await;
    let book = boot(&mut app, &Setup::default());
    let mut report = api::report(&book);
    let mut live = book.sample(&app).unwrap();
    let d = &mut live.devices[0];
    if let Some(EquipmentReading::Camera { model, busy, .. }) = &mut d.reading {
        *model = None;
        *busy = Some(false);
    }
    report.origin.as_mut().unwrap().previous.devices[0] = d.clone();
    assert!(!assess::same_device(d, d));
    assess::assess(&mut report, &live);
    assert_eq!(assess::verdict(&report), RecoveryPhase::Review);
    assert!(assess::unchanged(&report, &report));
    let mut changed = report.clone();
    if let Some(EquipmentReading::Camera { model, .. }) = &mut changed.devices[0].current.reading {
        *model = Some("Another model".into());
    }
    assert!(!assess::unchanged(&report, &changed));
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    app.rig.shutdown(Duration::from_secs(2));
}

#[tokio::test]
async fn an_open_task_matters_even_when_no_device_command_is_pending() {
    use capture_types::{FlipStage, InterruptedTask, PolarStage, RecoveryTask, SurveyStage};
    let (mut app, calls) = interrupted(ResultOfStop::Idle).await;
    let book = boot(&mut app, &Setup::default());
    let mut live = book.sample(&app).unwrap();
    live.devices.clear();
    for (task, expected) in [
        (
            RecoveryTask::Autofocus {
                start_position: 1234,
            },
            Some("Check focus"),
        ),
        (
            RecoveryTask::Polar {
                stage: PolarStage::Adjusting {},
            },
            Some("Check alignment"),
        ),
        (RecoveryTask::Centering {}, Some("Check pointing")),
        (
            RecoveryTask::Survey {
                stage: SurveyStage::Solving { point: 3 },
            },
            Some("Check survey position"),
        ),
        (
            RecoveryTask::Flip {
                stage: FlipStage::Centering,
            },
            Some("Check pier side"),
        ),
        (RecoveryTask::Guiding {}, None),
    ] {
        let mut r = api::report(&book);
        let origin = r.origin.as_mut().unwrap();
        origin.previous.devices.clear();
        origin.previous.clean = true;
        origin.interrupted.clear();
        assert!(!assess::needs_check(origin, &live));
        origin.tasks.push(InterruptedTask {
            seq: 7,
            at_ms: origin.previous.at_ms,
            started_at_ms: origin.previous.started_ms,
            camera: DeviceId::new("main"),
            device: DeviceId::new("other"),
            task,
        });
        assert!(assess::needs_check(origin, &live));
        assess::assess(&mut r, &live);
        if let Some(note) = expected {
            assert_eq!(r.notes, [note]);
            assert_eq!(assess::verdict(&r), RecoveryPhase::Review);
        } else {
            assert_eq!(assess::verdict(&r), RecoveryPhase::Verified);
        }
    }
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    app.rig.shutdown(Duration::from_secs(2));
}

#[tokio::test]
async fn clean_handoff_keeps_the_sample_time_and_later_shutdown_evidence() {
    let rig = Arc::new(Rig::in_memory().unwrap());
    let mut app = AppState::new(rig.clone(), "test", Access::loopback());
    let old = boot(&mut app, &Setup::default());
    let sample = old.lock().point.clone().unwrap();
    tokio::time::sleep(Duration::from_millis(20)).await;
    let stop = rig.record(JournalRecord::Stopping {}).unwrap();
    old.closed(rig.journal()).unwrap();
    let next = boot(&mut app, &Setup::default());
    let report = api::report(&next);
    let origin = report.origin.unwrap();
    assert_eq!(report.phase, RecoveryPhase::Ready);
    assert!(origin.previous.clean);
    assert_eq!(origin.previous.at_ms, sample.at_ms);
    assert_eq!(origin.previous.through, sample.through);
    let event = origin.last_write.as_ref().unwrap();
    assert_eq!((event.seq, event.at_ms), (stop.seq, stop.at_ms));

    // A genuine backward jump after a clean stop still holds startup.
    let mut rollback = next.sample(&app).unwrap();
    rollback.started_ms = stop.at_ms.saturating_sub(1);
    assert!(assess::needs_check(&origin, &rollback));
}

#[test]
fn checkpoint_labels_follow_rounds_and_distinguish_auto_flats() {
    use serde_json::{from_value, json, to_value};
    let name = "星".repeat(120);
    let mut run: ExposureRun = from_value(json!({
        "request": {
            "camera": "main",
            "rounds": 2,
            "steps": [
                {"seconds": 2.0, "count": 1},
                {"seconds": 0.25, "count": 2, "filter": "R\n\u{1b}",
                    "image_type": "flat", "auto_flat": {
                      "source": "panel", "target_adu": 28000, "tolerance_percent": 5.0,
                      "min_seconds": 0.001, "max_seconds": 5.0}},
            ],
            "center_on": {"name": name, "ra_hours": 12.0, "dec_degrees": -5.0, "seconds": 0.5},
        },
        "taken": [2, 2], "started_at_ms": 102, "stage": {"stage": "running"},
    }))
    .unwrap();
    let at = mark_run(run.clone());
    assert_eq!((at.saved, at.total, at.next_step), (4, Some(6), Some(2)));
    assert_eq!(at.target.as_deref(), Some("星".repeat(96).as_str()));
    let frame = at.work.as_ref().unwrap().frame.as_ref().unwrap();
    assert_eq!(frame.filter.as_deref(), Some("R"));
    assert_eq!(frame.image_type, ImageType::Flat);
    assert_eq!(frame.seconds, None);

    let mut old = to_value(at).unwrap();
    for key in ["total", "target", "work"] {
        old.as_object_mut().unwrap().remove(key);
    }
    let old: RunMark = from_value(old).unwrap();
    assert_eq!((old.target, old.total, old.work), (None, None, None));
    assert_eq!(old.saved, 4);

    run.request.center_on.as_mut().unwrap().name = None;
    run.taken[1] = 4;
    let done = mark_run(run);
    assert_eq!(done.target.as_deref(), Some("RA 12.0000 h · Dec -5.000°"));
    assert_eq!(done.next_step, None);
    assert_eq!(done.work.unwrap().frame, None);
}

#[tokio::test]
async fn reboot_estimate_requires_the_new_boot_to_fit_in_the_gap() {
    use capture_types::RestartKind::*;
    let (mut app, calls) = interrupted(ResultOfStop::Idle).await;
    let book = boot(&mut app, &Setup::default());
    let mut report = api::report(&book);
    let mut start = book.sample(&app).unwrap();
    start.devices.clear();
    let origin = report.origin.as_mut().unwrap();
    origin.interrupted.clear();
    let p = &mut origin.previous;
    p.devices.clear();
    p.uptime_seconds = Some(5000);
    let when = p.at_ms + 60_000;
    assert_eq!(p.restart(when, Some(5060)), Some(SameBoot));
    assert_eq!(p.restart(when, Some(5063)), Some(SameBoot));
    assert_eq!(p.restart(when, Some(5064)), Some(ClockMismatch));
    assert_eq!(p.restart(when, Some(4900)), Some(ClockMismatch));
    assert_eq!(p.restart(when, Some(5600)), Some(ClockMismatch));
    assert_eq!(p.restart(p.at_ms - 1, Some(1)), Some(ClockMismatch));
    assert_eq!(p.restart(when, None), None);
    assert_eq!(p.restart(when, Some(0)), None);
    assert_eq!(p.restart(when, Some(u64::MAX)), None);
    let mut json = serde_json::to_value(&*p).unwrap();
    json.as_object_mut().unwrap().remove("uptime_seconds");
    let older: RigCheckpoint = serde_json::from_value(json).unwrap();
    assert_eq!(older.restart(when, Some(5560)), None);

    start.at_ms = when;
    start.started_ms = when;
    start.uptime_seconds = Some(20);
    report.restart = p.compared_with(&start);
    assert_eq!(report.restart, Some(LikelyReboot));
    assert!(assess::recent(p, &start));
    assess::assess(&mut report, &start);
    assert_eq!(report.notes, ["Verify equipment after reboot"]);
    assert_eq!(assess::verdict(&report), RecoveryPhase::Review);

    // Even a correction between startup and the second poll cannot
    // erase contradictory evidence at startup.
    start.uptime_seconds = Some(5060);
    report.notes.clear();
    report.restart = Some(ClockMismatch);
    assess::assess(&mut report, &start);
    assert_eq!(report.notes, ["Check system clock"]);
    assert_eq!(assess::verdict(&report), RecoveryPhase::Review);
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    app.rig.shutdown(Duration::from_secs(2));
}

#[tokio::test]
async fn a_recent_time_conflict_disables_automatic_device_setup_and_stops() {
    let (mut app, calls) = interrupted(ResultOfStop::Idle).await;
    let db = app.rig.journal();
    let setup = Setup::default();
    let mut p = db.last_checkpoint().unwrap().unwrap();
    let orig = p.clone();
    let camera = p.devices[0].id.clone();
    p.devices[0].backend = Backend::Regain;
    let Some(EquipmentReading::Camera {
        model, target_c, ..
    }) = &mut p.devices[0].reading
    else {
        panic!("Expected a camera");
    };
    *model = Some("test".into());
    *target_c = Some(-10);
    db.save_checkpoint(&p, false).unwrap();
    assert!(Checkpoints::cooling_window(db, &setup, &camera).is_some());
    assert!(Checkpoints::mount_clock_floor(db).unwrap().is_some());
    let conflict = Some(uptime().unwrap() + 3_600);
    p.uptime_seconds = conflict;
    db.save_checkpoint(&p, false).unwrap();
    assert!(Checkpoints::cooling_window(db, &setup, &camera).is_none());
    assert_eq!(Checkpoints::mount_clock_floor(db).unwrap(), None);
    db.save_checkpoint(
        &RigCheckpoint {
            uptime_seconds: conflict,
            ..orig
        },
        false,
    )
    .unwrap();
    let book = boot(&mut app, &setup);
    let worker = verify(&app).unwrap();
    let report = wait(&app, &book).await;
    assert_eq!(
        report.restart,
        Some(capture_types::RestartKind::ClockMismatch)
    );
    assert!(report.notes.contains(&"Check system clock".into()));
    assert_eq!(report.phase, RecoveryPhase::Blocked);
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    app.stopping.send_replace(true);
    worker.await.unwrap();
    app.rig.shutdown(Duration::from_secs(2));
}
