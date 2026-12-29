//! Automatic panel changes and emergency interruptions.
use super::*;

#[derive(Clone, Default)]
struct Lamp(Arc<Mutex<Status>>);

#[derive(Default)]
struct Status {
    commands: Vec<u32>,
    level: u32,
    wrong: bool,
    no_off: bool,
    lost: bool,
}

impl Driver for Lamp {
    fn info(&self) -> DriverInfo {
        DriverInfo {
            class: DeviceClass::CoverCalibrator,
            backend: Backend::Simulator,
            name: "Flat panel".into(),
        }
    }

    fn state(&mut self) -> Result<DeviceState, DeviceError> {
        let level = self.0.lock().unwrap().level;
        Ok(DeviceState::CoverCalibrator(PanelState {
            cover: CoverPosition::Closed,
            lamp: if level > 0 {
                LampState::Ready
            } else {
                LampState::Off
            },
            brightness: Some(level),
            max_brightness: Some(255),
        }))
    }

    fn command(&mut self, cmd: &DeviceCommand, _: &Interrupt) -> Result<(), DeviceError> {
        let mut s = self.0.lock().unwrap();
        let level = match *cmd {
            DeviceCommand::Lamp { brightness } => brightness,
            DeviceCommand::Abort {} => 0,
            _ => return Err(not_for(DeviceClass::CoverCalibrator, cmd)),
        };
        s.commands.push(level);
        if level == 0 && s.no_off {
            return Err(DeviceError::Uncertain("Lamp still on".into()));
        }
        s.level = if level > 0 && s.wrong {
            level + 1
        } else {
            level
        };
        if level > 0 && s.lost {
            return Err(DeviceError::Uncertain("No lamp reply".into()));
        }
        Ok(())
    }
}

fn illuminated(filter: &str, level: u32) -> ExposureStep {
    let mut step = auto_flat(FlatSource::Panel, filter, 20.);
    step.auto_flat.as_mut().unwrap().brightness = Some(level);
    step
}
async fn run_lamp(real_time: bool) -> (Bench, Lamp) {
    let lamp = Lamp::default();
    (
        bench_with_panel(MOUNT, real_time, 0, &SOON, Some(Box::new(lamp.clone()))).await,
        lamp,
    )
}

async fn lit(bench: &Bench) {
    bench
        .until(|run| matches!(run.stage, ExposureStage::FindingFlat { .. }))
        .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn sets_one_level_per_step_and_records_readback_on_every_saved_flat() {
    let (b, lamp) = run_lamp(false).await;
    let steps = vec![illuminated("L", 33), illuminated("Ha", 92)];
    b.runs.start(request(steps, 1)).unwrap();
    let run = b
        .until(|r| r.stage.ended() || matches!(r.stage, ExposureStage::Paused { .. }))
        .await;
    assert_eq!(run.stage, ExposureStage::Done {});
    assert_eq!(run.taken, [2, 2]);
    assert_eq!(lamp.0.lock().unwrap().commands, [33, 0, 92, 0]);
    let mut counts = 0;
    for entry in b.rig.journal().recent(None, 250).unwrap().into_iter().rev() {
        if let JournalRecord::FrameSaved {
            frame: Some(frame),
            file,
            ..
        } = entry.record
        {
            let level = if counts < 2 { 33 } else { 92 };
            counts += 1;
            let image = seiza_fits::FitsImage::open(&b.dir.path().join(file)).unwrap();
            assert_eq!(image.header_f64("FLATLVL"), Some(f64::from(level)));
            assert_eq!(frame.panel_brightness, Some(level));
            assert_eq!(frame.run_frame, Some((run.started_at_ms, counts)));
        }
    }
    assert_eq!(counts, 4);
}

#[tokio::test(flavor = "multi_thread")]
async fn missing_lamp_bad_level_and_twilight_fail_before_light_or_probe() {
    let none = bench(false, 0, &SOON).await;
    let valid = illuminated("L", 33);
    assert!(none.runs.start(request(vec![valid.clone()], 1)).is_err());
    let (b, lamp) = run_lamp(false).await;
    let mut sky = valid.clone();
    sky.auto_flat.as_mut().unwrap().source = FlatSource::Twilight;
    for invalid in [sky, illuminated("L", 0), illuminated("L", 256)] {
        assert!(
            b.runs
                .start(request(vec![valid.clone(), invalid], 1))
                .is_err()
        );
    }
    assert!(lamp.0.lock().unwrap().commands.is_empty());
    assert!(b.files().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn no_replay_on_lost_on_reply_wrong_readback_or_unconfirmed_off() {
    for mode in 0..3 {
        let (b, lamp) = run_lamp(false).await;
        {
            let mut s = lamp.0.lock().unwrap();
            s.lost = mode == 0;
            s.wrong = mode == 1;
            s.no_off = mode == 2;
        }
        b.runs
            .start(request(
                vec![illuminated("L", 33), illuminated("Ha", 55)],
                1,
            ))
            .unwrap();
        let (run, why) = b.paused().await;
        assert!(why.is_some());
        let s = lamp.0.lock().unwrap();
        assert_eq!(s.commands, [33, 0]);
        if s.no_off {
            assert!(why.unwrap().contains("Check the lamp"));
            assert_eq!(run.taken, [2, 0]);
        } else {
            assert_eq!(s.level, 0);
            assert_eq!(run.taken, [0, 0]);
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn manual_lamp_off_during_probe_does_not_auto_relight() {
    let (b, lamp) = run_lamp(true).await;
    b.runs
        .start(request(vec![illuminated("L", 55)], 1))
        .unwrap();
    lit(&b).await;
    b.command("panel", DeviceCommand::Lamp { brightness: 0 })
        .await;
    let (run, why) = b.paused().await;
    assert!(why.is_some());
    assert_eq!(run.taken, [0]);
    let s = lamp.0.lock().unwrap();
    assert_eq!(s.level, 0);
    assert_eq!(s.commands.iter().filter(|&&n| n > 0).count(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn pause_step_end_and_shutdown_leave_the_panel_dark() {
    let (b, lamp) = run_lamp(true).await;
    b.runs
        .start(request(vec![illuminated("L", 55)], 1))
        .unwrap();
    lit(&b).await;
    b.runs.pause(&id("camera")).unwrap();
    b.paused().await;
    assert_eq!(lamp.0.lock().unwrap().level, 0);
    b.runs.step(&id("camera")).unwrap();
    assert_eq!(b.paused().await.0.taken, [1]);
    assert_eq!(lamp.0.lock().unwrap().level, 0);
    b.runs.resume(&id("camera")).unwrap();
    lit(&b).await;
    b.runs.end(&id("camera")).unwrap();
    b.until(|r| r.stage.ended()).await;
    assert_eq!(lamp.0.lock().unwrap().level, 0);
    b.runs
        .start(request(vec![illuminated("Ha", 77)], 1))
        .unwrap();
    lit(&b).await;
    b.runs.close();
    tokio::time::timeout(Duration::from_secs(4), async {
        while lamp.0.lock().unwrap().level != 0 {
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(lamp.0.lock().unwrap().commands.last(), Some(&0));
}
