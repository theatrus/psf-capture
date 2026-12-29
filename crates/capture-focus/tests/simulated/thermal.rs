use super::*;
use std::sync::atomic::AtomicBool;

fn setting() -> AutofocusTriggers {
    AutofocusTriggers {
        thermal: Some(TemperatureFocus {
            steps_per_c: -20.25,
            max_steps: 200,
            use_reference: true,
            driver_off: false,
            profile: None,
        }),
        ..triggers()
    }
}

struct Clearance(AtomicBool);
impl capture_device::Guard for Clearance {
    fn may(&self, _: &DeviceId, _: DeviceClass, _: &DeviceCommand) -> Result<(), String> {
        Ok(())
    }
    fn may_adjust_focus(&self) -> Result<(), String> {
        self.0
            .load(Ordering::SeqCst)
            .then_some(())
            .ok_or("Unsafe".into())
    }
}

impl Bench {
    async fn read(&self, c: Option<f64>, compensation: Option<bool>, busy: bool) {
        *self.probe.lock().unwrap() = Readout {
            c,
            compensation,
            busy,
            slow: false,
        };
        for _ in 0..500 {
            if let Some(DeviceState::Focuser(v)) = self.rig.get("focuser").unwrap().snapshot().state
                && v.temperature_c == c
                && v.temperature_compensation == compensation
                && v.moving == busy
            {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("missing probe reading")
    }

    async fn degrees(&self, c: f64) {
        self.read(Some(c), Some(false), false).await
    }

    fn moves(&self) -> Vec<JournalEntry> {
        self.rig.journal().recent_of("focus_adjusted", 100).unwrap()
    }

    async fn establish(&self) -> i32 {
        let settings = self.focus.set_triggers(setting()).unwrap();
        assert_eq!(
            settings[0]
                .thermal
                .as_ref()
                .unwrap()
                .profile
                .as_ref()
                .unwrap()
                .len(),
            64
        );
        assert_eq!(self.light().await, Some(AutofocusReason::NoRun {}));
        let r = self
            .focus
            .latest()
            .unwrap()
            .reference
            .expect("verified focus");
        assert_eq!(r.temperature_c, 12.);
        assert_eq!(r.filter.as_deref(), Some("L"));
        assert_eq!(r.slot, Some(0));
        assert_eq!(r.position, self.position());
        r.position
    }

    fn restart(&mut self) {
        self.focus = Arc::new(Autofocus::new(self.rig.clone()));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn correct_once_per_light_from_the_last_verified_position() {
    let (b, _dir) = saving_bench(false).await;
    let p = b.establish().await;
    b.degrees(13.).await;
    let cam = b.rig.get("camera").unwrap();
    for policy in [RunPolicy::Autofocus, RunPolicy::Temperature] {
        b.focus
            .ready_for_run(
                cam.id(),
                cam.stops(),
                &[PolicyHold {
                    id: "manual".into(),
                    policy,
                    since_ms: 0,
                    until_ms: u64::MAX,
                    actor: CommandActor {
                        source: CommandSource::Console,
                        account: None,
                        token_label: None,
                    },
                    reason: None,
                }],
            )
            .await
            .unwrap();
        assert_eq!(b.position(), p);
    }
    b.focus.ready(cam.id(), cam.stops()).await.unwrap();
    assert_eq!(b.position(), p - 20);
    b.degrees(14.).await;
    assert_eq!(b.light().await, None);
    assert_eq!(b.position(), p - 20, "same light already prepared");
    assert_eq!(b.moves().len(), 1);
    for (temp, step) in [(14., -41), (15., -61), (11., 20), (32., 20), (12., 0)] {
        b.degrees(temp).await;
        assert_eq!(b.light().await, None);
        assert_eq!(b.position(), p + step);
    }
    assert_eq!(b.moves().len(), 5);
}

#[tokio::test(flavor = "multi_thread")]
async fn restore_only_a_matching_reference_then_verify_it_again() {
    let (mut b, _dir) = saving_bench(false).await;
    let p = b.establish().await;
    b.degrees(11.).await;
    b.light().await;
    b.degrees(10.).await;
    b.restart();
    assert_eq!(b.light().await, Some(AutofocusReason::NoRun {}));
    let latest = b.focus.latest().unwrap();
    assert_eq!(latest.reference.unwrap().temperature_c, 10.);
    assert_eq!(latest.start_position, p + 20);
    assert!(
        matches!(b.moves()[0].record,JournalRecord::FocusAdjusted {position,steps:21,initial:true,..} if position==p+41)
    );
    assert_eq!(b.moves().len(), 2);
    b.restart();
    b.degrees(9.).await;
    b.command("wheel", DeviceCommand::SelectFilter { slot: 1 })
        .await
        .unwrap();
    assert_eq!(b.light().await, Some(AutofocusReason::NoRun {}));
    assert_eq!(b.moves().len(), 2);
    assert_eq!(
        b.focus
            .latest()
            .unwrap()
            .reference
            .unwrap()
            .filter
            .as_deref(),
        Some("R")
    );
    let other = Setup {
        approach: FocusDirection::Inward,
        ..Setup::default()
    }
    .build()
    .await;
    let saved = b.focus.triggers();
    assert!(other.focus.set_triggers(saved[0].clone()).is_err());
    other
        .rig
        .record(JournalRecord::AutofocusTriggersSet { triggers: saved })
        .unwrap();
    assert_eq!(Autofocus::new(other.rig).triggers()[0].thermal, None);
}

#[tokio::test(flavor = "multi_thread")]
async fn never_undo_a_manual_move_even_after_restart() {
    let (mut b, _dir) = saving_bench(false).await;
    let p = b.establish().await;
    b.degrees(13.).await;
    for position in [p + 35, p] {
        b.command("focuser", DeviceCommand::MoveFocuser { position })
            .await
            .unwrap();
        assert_eq!(b.light().await, None);
        assert_eq!(b.position(), position);
    }
    b.restart();
    b.degrees(14.).await;
    assert_eq!(b.light().await, None);
    assert_eq!(b.position(), p);
    assert!(b.moves().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn suppress_moves_when_unsafe_busy_blind_or_already_compensating() {
    let (b, _dir) = saving_bench(false).await;
    let guard = Arc::new(Clearance(AtomicBool::new(true)));
    b.rig.set_guard(guard.clone());
    let p = b.establish().await;
    b.degrees(11.).await;
    guard.0.store(false, Ordering::SeqCst);
    b.light().await;
    guard.0.store(true, Ordering::SeqCst);
    for (temp, mode, busy) in [
        (Some(11.), Some(true), false),
        (Some(11.), None, false),
        (Some(11.), Some(false), true),
        (None, Some(false), false),
    ] {
        b.read(temp, mode, busy).await;
        assert!(b.focus.set_triggers(setting()).is_err());
        assert!(b.light().await.is_none());
        assert_eq!(b.position(), p);
    }
    b.read(Some(10.), None, false).await;
    let mut checked = setting();
    checked.thermal.as_mut().unwrap().driver_off = true;
    b.focus.set_triggers(checked.clone()).unwrap();
    b.light().await;
    assert_eq!(b.position(), p + 41);
    b.read(Some(9.), Some(true), false).await;
    assert!(b.focus.set_triggers(checked).is_err());
    b.light().await;
    assert_eq!(b.moves().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn stop_cancels_the_move_and_suppresses_the_pending_light() {
    let (b, _dir) = saving_bench(false).await;
    let p = b.establish().await;
    b.degrees(11.).await;
    b.probe.lock().unwrap().slow = true;
    let before = b.camera().last_frame.unwrap().sequence;
    let focus = b.focus.clone();
    let light = tokio::spawn(async move { focus.command(&id("camera"), light(5.)).await });
    let motor = b.rig.get("focuser").unwrap();
    for _ in 0..500 {
        if motor.snapshot().running.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert!(motor.snapshot().running.is_some());
    b.command("camera", DeviceCommand::Abort {}).await.unwrap();
    assert!(matches!(light.await.unwrap(), Err(DeviceError::Aborted(_))));
    assert_eq!(b.camera().last_frame.unwrap().sequence, before);
    assert_eq!(b.position(), p);
    assert!(b.moves().is_empty());
    assert!(motor.snapshot().held_by.is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn thermal_corrections_preserve_the_filter_offset_anchor() {
    let dir = tempfile::tempdir().unwrap();
    let b = Setup {
        shift: 120,
        images: Some(Arc::new(ImageFolder::open(dir.path(), 0).unwrap())),
        ..Setup::default()
    }
    .build()
    .await;
    b.focus.offset_command(pair()).unwrap();
    let AutofocusStage::Measured { steps, .. } = b.ended().await.stage else {
        panic!("missing measurement")
    };
    b.focus
        .offset_command(OffsetCommand::Enable {
            camera: id("camera"),
            enabled: true,
        })
        .unwrap();
    let p = b.establish().await;
    for (slot, temp, expected) in [
        (1, 10., p + 41 + steps),
        (0, 9., p + 61),
        (1, 12., p + steps),
    ] {
        b.command("wheel", DeviceCommand::SelectFilter { slot })
            .await
            .unwrap();
        b.degrees(temp).await;
        assert_eq!(b.light().await, None);
        assert_eq!(b.position(), expected);
    }
    assert_eq!(b.moves().len(), 3);
}

#[tokio::test(flavor = "multi_thread")]
async fn reject_bad_settings_and_bound_every_leg_including_overshoot() {
    let (b, _dir) = saving_bench(false).await;
    for (slope, steps) in [
        (0., 100),
        (f64::INFINITY, 100),
        (10001., 100),
        (12., 0),
        (-12., 10001),
    ] {
        let mut s = setting();
        s.thermal.as_mut().unwrap().steps_per_c = slope;
        s.thermal.as_mut().unwrap().max_steps = steps;
        assert!(b.focus.set_triggers(s).is_err());
    }
    let p = b.establish().await;
    b.degrees(18.).await; // -122 plus 100 steps of backlash exceeds 200.
    b.light().await;
    assert_eq!(b.position(), p);
    b.degrees(6.).await;
    b.light().await;
    assert_eq!(b.position(), p + 122);
    assert_eq!(b.moves().len(), 1);
}
