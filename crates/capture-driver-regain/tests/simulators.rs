//! regain's simulated camera, EAF and EFW, driven through the worker this
//! crate builds, by way of each device's owner, as the daemon drives them.

use capture_device::{
    BacklashConfig, Compensated, DeviceError, Driver, Interrupt, OwnerConfig, Rig,
};
use capture_driver_regain::{
    CameraSelection, RegainCamera, RegainFilterWheel, RegainFocuser, Workers,
};
use capture_types::{
    CameraSetting, CameraState, Connection, DeviceCommand, DeviceId, DeviceState, FocusDirection,
    FrameAnalysis,
};
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

fn workers() -> Workers {
    let worker = Path::new(env!("CARGO_BIN_EXE_regain-device"));
    Workers::new(worker.parent().unwrap(), true).unwrap()
}

#[test]
fn reports_the_selected_backend_before_opening_a_device() {
    use capture_types::Backend;
    let worker = Path::new(env!("CARGO_BIN_EXE_regain-device"));
    for (flag, expected) in [(false, Backend::Regain), (true, Backend::Simulator)] {
        let set = Workers::new(worker.parent().unwrap(), flag).unwrap();
        let camera = RegainCamera::new(&set, CameraSelection::simulated());
        let wheel = RegainFilterWheel::new(&set, None, vec![]);
        let focuser = RegainFocuser::new(&set, None);
        assert_eq!(camera.info().backend, expected);
        assert_eq!(wheel.info().backend, expected);
        assert_eq!(focuser.info().backend, expected);
    }
}

fn config() -> OwnerConfig {
    OwnerConfig {
        poll_interval: Duration::from_millis(50),
        command_deadline: Duration::from_secs(30),
    }
}

fn state(rig: &Rig, id: &str) -> DeviceState {
    rig.get(id).unwrap().summary().state.expect("a state")
}

#[tokio::test(flavor = "multi_thread")]
async fn a_temporary_readout_preserves_the_manual_controls() {
    use capture_types::{ExposureSettings, ImageType, Region};
    let mut rig = Rig::in_memory().unwrap();
    let driver = RegainCamera::new(&workers(), CameraSelection::simulated());
    rig.add(DeviceId::new("camera"), Box::new(driver), config())
        .unwrap();
    let handle = rig.get("camera").unwrap();
    assert!(handle.settled(Duration::from_secs(10)).await);
    let before = camera(&rig);
    assert_eq!(before.modes.bins, [1, 2, 4]);
    assert_eq!(before.modes.readout_modes, [0]);
    let region = Region {
        x: 16,
        y: 4,
        width: 160,
        height: 80,
    };
    let settings = ExposureSettings {
        gain: Some(151),
        offset: Some(35),
        bin: Some(2),
        readout_mode: Some(0),
        region: Some(region),
    };
    let command = |s| DeviceCommand::Expose {
        seconds: 0.01,
        image_type: ImageType::Light,
        save: false,
        object: None,
        settings: Some(s),
    };
    let bad = ExposureSettings {
        region: Some(Region {
            width: 159,
            ..region
        }),
        ..settings
    };
    assert!(matches!(
        handle.command(command(bad)).await,
        Err(DeviceError::Rejected(_))
    ));
    handle.command(command(settings)).await.unwrap();
    let frame = handle.frame().unwrap();
    assert_eq!((frame.width, frame.height), (160, 80));
    assert_eq!(frame.summary.settings, Some(settings));
    assert!(frame.sensor.bayer.is_none());
    handle.command(DeviceCommand::look(0.01)).await.unwrap();
    let next = handle.frame().unwrap();
    assert_eq!((next.width, next.height), (960, 640));
    assert_eq!(next.sensor.gain, before.gain.map(|s| s.value.into()));
    assert_eq!(next.sensor.offset, before.offset.map(|s| s.value.into()));
    assert_eq!(next.sensor.bayer, Some("RGGB"));
    rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_simulated_camera_takes_frames() {
    let camera = RegainCamera::new(&workers(), CameraSelection::simulated());
    let mut rig = Rig::in_memory().unwrap();
    rig.add(DeviceId::new("camera"), Box::new(camera), config())
        .unwrap();
    let handle = rig.get("camera").unwrap();
    assert!(handle.settled(Duration::from_secs(5)).await);
    assert_eq!(handle.summary().connection, Connection::Connected);
    assert!(
        handle.info().name.starts_with("ZWO Simulated"),
        "{}",
        handle.info().name
    );

    for _ in 0..2 {
        handle.command(DeviceCommand::look(0.01)).await.unwrap();
    }
    let DeviceState::Camera(camera) = state(&rig, "camera") else {
        panic!("not a camera")
    };
    assert_eq!((camera.width, camera.height), (960, 640));
    let frame = camera.last_frame.expect("a frame");
    assert_eq!(frame.sequence, 2);
    assert_eq!(frame.exposure_seconds, 0.01);
    // measured in its own time
    let deadline = Instant::now() + Duration::from_secs(30);
    let stats = loop {
        let DeviceState::Camera(camera) = state(&rig, "camera") else {
            panic!("not a camera")
        };
        if let Some(FrameAnalysis::Done { sequence: 2, stats }) = camera.last_analysis {
            break stats;
        }
        assert!(Instant::now() < deadline, "{:?}", camera.last_analysis);
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    assert!(stats.max_adu > 0, "{stats:?}");
    let age = capture_device::frame::now_ms().abs_diff(frame.started_at_ms);
    assert!(age < 60_000, "regain's start time, {age} ms ago");
    let sensor = handle.frame().unwrap().sensor;
    assert_eq!(sensor.model, "ZWO Simulated");
    assert!(sensor.gain.is_some() && sensor.offset.is_some());
    assert_eq!((sensor.pixel_um, sensor.bayer), (Some(3.76), Some("RGGB")));

    assert!(matches!(
        handle.command(DeviceCommand::look(-1.0)).await,
        Err(DeviceError::Rejected(_))
    ));
    assert!(matches!(
        handle.command(DeviceCommand::Park {}).await,
        Err(DeviceError::Rejected(_))
    ));
    assert!(rig.shutdown(Duration::from_secs(10)).is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn an_abort_ends_an_exposure_and_the_next_one_works() {
    let camera = RegainCamera::new(&workers(), CameraSelection::simulated());
    let mut rig = Rig::in_memory().unwrap();
    rig.add(DeviceId::new("camera"), Box::new(camera), config())
        .unwrap();
    let handle = rig.get("camera").unwrap();
    let started = Instant::now();
    let (exposed, aborted) = tokio::join!(handle.command(DeviceCommand::look(60.0)), async {
        // the simulated exposure is under way by then
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert!(handle.summary().running.is_some());
        handle.command(DeviceCommand::Abort {}).await
    });
    assert!(
        matches!(exposed, Err(DeviceError::Aborted(_))),
        "{exposed:?}"
    );
    aborted.unwrap();
    assert!(started.elapsed() < Duration::from_secs(20));

    handle.command(DeviceCommand::look(0.01)).await.unwrap();
    assert_eq!(handle.frame().unwrap().summary.sequence, 1);
    assert!(rig.shutdown(Duration::from_secs(10)).is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn the_simulated_eaf_moves_with_backlash_compensation() {
    let focuser = RegainFocuser::new(&workers(), None);
    let mut rig = Rig::in_memory().unwrap();
    rig.add(
        DeviceId::new("focuser"),
        Box::new(Compensated::new(
            Box::new(focuser),
            BacklashConfig {
                approach: FocusDirection::Outward,
                overshoot: 100,
            },
        )),
        config(),
    )
    .unwrap();
    let handle = rig.get("focuser").unwrap();
    assert!(handle.settled(Duration::from_secs(5)).await);
    assert!(
        handle.info().name.starts_with("ZWO EAF"),
        "{}",
        handle.info().name
    );
    let DeviceState::Focuser(start) = state(&rig, "focuser") else {
        panic!("not a focuser")
    };
    assert_eq!(start.max_position, 60_000);
    assert_eq!(start.last_direction, None);
    assert!(start.temperature_c.is_some());

    // inward from the simulator's start: overshoot, then come back out
    let target = start.position - 5_000;
    handle
        .command(DeviceCommand::MoveFocuser { position: target })
        .await
        .unwrap();
    let DeviceState::Focuser(there) = state(&rig, "focuser") else {
        panic!("not a focuser")
    };
    assert_eq!(there.position, target);
    assert_eq!(there.last_direction, Some(FocusDirection::Outward));
    assert!(!there.moving);

    assert!(matches!(
        handle
            .command(DeviceCommand::MoveFocuser { position: 70_000 })
            .await,
        Err(DeviceError::Rejected(_))
    ));
    handle.command(DeviceCommand::Abort {}).await.unwrap();
    assert!(rig.shutdown(Duration::from_secs(10)).is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn the_simulated_efw_selects_named_slots() {
    let wheel = RegainFilterWheel::new(&workers(), None, vec!["L".into(), "R".into(), "G".into()]);
    let mut rig = Rig::in_memory().unwrap();
    rig.add(DeviceId::new("wheel"), Box::new(wheel), config())
        .unwrap();
    let handle = rig.get("wheel").unwrap();
    assert!(handle.settled(Duration::from_secs(5)).await);
    let DeviceState::FilterWheel(start) = state(&rig, "wheel") else {
        panic!("not a wheel")
    };
    assert_eq!(start.slots.len(), 7);
    assert_eq!(&start.slots[..4], ["L", "R", "G", "Filter 4"]);
    assert_eq!(start.current, Some(0));

    handle
        .command(DeviceCommand::SelectFilter { slot: 2 })
        .await
        .unwrap();
    let DeviceState::FilterWheel(there) = state(&rig, "wheel") else {
        panic!("not a wheel")
    };
    assert_eq!(there.current, Some(2));
    assert!(matches!(
        handle
            .command(DeviceCommand::SelectFilter { slot: 9 })
            .await,
        Err(DeviceError::Rejected(_))
    ));
    assert!(rig.shutdown(Duration::from_secs(10)).is_empty());
}

/// Adds one device, and waits for its first look to end.
async fn connection(driver: Box<dyn capture_device::Driver>) -> Connection {
    let mut rig = Rig::in_memory().unwrap();
    rig.add(DeviceId::new("one"), driver, config()).unwrap();
    let handle = rig.get("one").unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        match handle.summary().connection {
            Connection::Connecting if Instant::now() < deadline => {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            seen => {
                assert!(rig.shutdown(Duration::from_secs(10)).is_empty());
                return seen;
            }
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn what_is_not_there_is_lost_and_says_why() {
    let workers = workers();
    let eaf = RegainFocuser::new(&workers, Some("FFFFFFFFFFFFFFFF".into()));
    let mut other = CameraSelection::simulated();
    other.name = "ZWO ASI2600MM Pro".into();
    let camera = RegainCamera::new(&workers, other);
    let (eaf, camera) = tokio::join!(connection(Box::new(eaf)), connection(Box::new(camera)));
    for (seen, why) in [(eaf, "found 0"), (camera, "")] {
        let Connection::Lost { reason } = seen else {
            panic!("{seen:?}")
        };
        assert!(
            reason.contains(why) && reason.contains("keeps trying"),
            "{reason}"
        );
    }
    let names = (1..=8).map(|i| format!("F{i}")).collect();
    let wheel = RegainFilterWheel::new(&workers, None, names);
    let Connection::Faulted { reason } = connection(Box::new(wheel)).await else {
        panic!("a wheel with too many filters")
    };
    assert!(reason.contains("7 slots"), "{reason}");
    let real = Workers::new(workers.executable().parent().unwrap(), false)
        .unwrap()
        .with_sdk(Some(std::env::temp_dir().join("psf-capture-no-such-sdk")));
    let camera = connection(Box::new(RegainCamera::new(
        &real,
        CameraSelection::simulated(),
    )))
    .await;
    assert!(
        format!("{camera:?}").contains("The ZWO SDK is not at"),
        "{camera:?}"
    );
    let missing = std::env::temp_dir().join("psf-capture-no-such-folder");
    assert!(Workers::new(missing, true).is_err());
}

fn camera(rig: &Rig) -> CameraState {
    let DeviceState::Camera(camera) = state(rig, "camera") else {
        panic!("not a camera")
    };
    camera
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cameras_settings_are_checked_and_outlive_a_crash() {
    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join("camera.json");
    let workers = workers();
    let rig = || {
        let mut selection = CameraSelection::simulated();
        selection.settings = Some(file.clone());
        let mut rig = Rig::in_memory().unwrap();
        let camera = RegainCamera::new(&workers, selection);
        rig.add(DeviceId::new("camera"), Box::new(camera), config())
            .unwrap();
        rig
    };
    let first = rig();
    let handle = first.get("camera").unwrap();
    assert!(handle.settled(Duration::from_secs(10)).await);
    let start = camera(&first);
    assert!(start.model.unwrap().contains("serial"));
    let gain = start.gain.unwrap();
    assert_eq!((gain.value, gain.min, gain.max), (100, 0, 600));
    assert_eq!(start.temperature_c, Some(-10.0));

    let set = |gain, offset| DeviceCommand::SetCamera { gain, offset };
    handle.command(set(Some(120), None)).await.unwrap();
    handle.command(set(None, Some(30))).await.unwrap();
    // neither is set when one does not fit
    for wrong in [
        set(Some(200), Some(101)),
        set(None, None),
        DeviceCommand::Cool { target_c: -60 },
    ] {
        let refused = handle.command(wrong).await;
        assert!(
            matches!(refused, Err(DeviceError::Rejected(_))),
            "{refused:?}"
        );
    }
    handle
        .command(DeviceCommand::Cool { target_c: -15 })
        .await
        .unwrap();
    let is = |camera: &CameraState| {
        let value = |setting: Option<CameraSetting>| setting.unwrap().value;
        let cooler = camera.cooler.unwrap();
        (value(camera.gain), value(camera.offset), cooler.target_c)
    };
    assert_eq!(is(&camera(&first)), (120, 30, Some(-15)));
    handle.command(DeviceCommand::look(0.01)).await.unwrap();
    let sensor = handle.frame().unwrap().sensor;
    assert_eq!((sensor.gain, sensor.offset), (Some(120), Some(30)));
    assert_eq!(sensor.target_c, Some(-15.0));

    // a daemon that starts while this one's file says so finds it as after
    // a crash
    let second = rig();
    assert!(
        second
            .get("camera")
            .unwrap()
            .settled(Duration::from_secs(10))
            .await
    );
    assert_eq!(is(&camera(&second)), (120, 30, Some(-15)));
    // A daemon that has a checkpoint also requires a matching target,
    // time window and serial. Work on a separate copy of the preference.
    let prefs: serde_json::Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    assert!(prefs["serial"].is_string());
    let original_target = start.cooler.unwrap().target_c;
    assert_ne!(original_target, Some(-15));
    let previous = camera(&first).model.unwrap();
    let prior = |target_c, until_ms| capture_types::CoolingEvidence {
        model: previous.clone(),
        target_c,
        from_ms: 0,
        until_ms,
    };
    for (serial_ok, evidence, expected) in [
        (
            true,
            Some(capture_types::CoolingEvidence {
                model: "same name, other camera".into(),
                ..prior(-15, u64::MAX)
            }),
            (120, 30, original_target),
        ),
        (true, Some(prior(-15, u64::MAX)), (120, 30, Some(-15))),
        (true, Some(prior(-15, 1)), (120, 30, original_target)),
        (true, Some(prior(-6, u64::MAX)), (120, 30, original_target)),
        (true, None, (120, 30, original_target)),
        (
            false,
            Some(prior(-15, u64::MAX)),
            (100, start.offset.unwrap().value, original_target),
        ),
    ] {
        let mut info = prefs.clone();
        if !serial_ok {
            info["serial"] = "another".into();
        }
        let path = folder.path().join("check.json");
        std::fs::write(&path, info.to_string()).unwrap();
        let mut selection = CameraSelection::simulated();
        selection.settings = Some(path);
        let driver = RegainCamera::new(&workers, selection).with_cooling_evidence(evidence);
        let mut trial = Rig::in_memory().unwrap();
        trial
            .add(DeviceId::new("camera"), Box::new(driver), config())
            .unwrap();
        assert!(
            trial
                .get("camera")
                .unwrap()
                .settled(Duration::from_secs(10))
                .await
        );
        assert_eq!(is(&camera(&trial)), expected);
        assert!(trial.shutdown(Duration::from_secs(10)).is_empty());
    }
    // one that ends in good order leaves the cooler off, and the gain
    assert!(first.shutdown(Duration::from_secs(10)).is_empty());
    let kept = std::fs::read_to_string(&file).unwrap();
    let kept: serde_json::Value = serde_json::from_str(&kept).unwrap();
    assert_eq!(kept["cool_to_c"], serde_json::Value::Null);
    assert_eq!(kept["gain"], 120);
    let handle = second.get("camera").unwrap();
    handle.command(DeviceCommand::CoolerOff {}).await.unwrap();
    assert_eq!(camera(&second).cooler.unwrap().target_c, None);
    // unless the next rig is to go on with it
    let cool = DeviceCommand::Cool { target_c: -20 };
    handle.command(cool).await.unwrap();
    workers.keep_cold(file.clone());
    assert!(second.shutdown(Duration::from_secs(10)).is_empty());
    let third = rig();
    let handle = third.get("camera").unwrap();
    assert!(handle.settled(Duration::from_secs(10)).await);
    assert_eq!(is(&camera(&third)), (120, 30, Some(-20)));
    assert!(third.shutdown(Duration::from_secs(10)).is_empty());
}

/// Looks at a device whose worker is killed until it is back, and gives why
/// it was lost.
fn after_a_kill<D: Driver>(driver: &mut D, worker: fn(&D) -> Option<u32>) -> String {
    driver.state().unwrap();
    let first = worker(driver).expect("a worker").to_string();
    let killed = if cfg!(windows) {
        Command::new("taskkill")
            .args(["/F", "/PID", &first])
            .output()
    } else {
        Command::new("kill").args(["-9", &first]).output()
    };
    assert!(killed.unwrap().status.success());
    let (deadline, mut lost) = (Instant::now() + Duration::from_secs(30), None);
    loop {
        match driver.state() {
            Err(DeviceError::Lost(reason)) => lost = Some(reason),
            Ok(_) if lost.is_some() => break,
            Ok(_) => {}
            Err(e) => panic!("{e:?}"),
        }
        assert!(Instant::now() < deadline, "{lost:?}");
        std::thread::sleep(Duration::from_millis(100));
    }
    assert_ne!(worker(driver).unwrap().to_string(), first);
    lost.unwrap()
}

#[test]
fn a_camera_whose_worker_dies_goes_on_with_its_settings() {
    let mut camera = RegainCamera::new(&workers(), CameraSelection::simulated());
    let interrupt = Interrupt::default();
    camera.state().unwrap();
    let gain = DeviceCommand::SetCamera {
        gain: Some(77),
        offset: None,
    };
    for command in [gain, DeviceCommand::Cool { target_c: -20 }] {
        camera.command(&command, &interrupt).unwrap();
    }
    after_a_kill(&mut camera, RegainCamera::worker_id);
    let Ok(DeviceState::Camera(state)) = camera.state() else {
        panic!("not a camera")
    };
    assert_eq!(state.gain.unwrap().value, 77);
    assert_eq!(state.cooler.unwrap().target_c, Some(-20));
    let look = DeviceCommand::look(0.01);
    camera.command(&look, &interrupt).unwrap();
    assert_eq!(camera.frame().unwrap().sensor.gain, Some(77));
    camera.close();
}

#[test]
fn a_focuser_whose_worker_dies_is_connected_again() {
    let mut focuser = RegainFocuser::new(&workers(), None);
    after_a_kill(&mut focuser, RegainFocuser::worker_id);
    focuser.close();
}

#[test]
fn the_connected_devices_are_listed() {
    let found = capture_driver_regain::search(&workers()).unwrap();
    let by = |direct: bool| {
        let cameras = found.cameras.iter().filter(move |c| c.direct_usb == direct);
        cameras.map(|c| c.model.as_str()).collect::<Vec<_>>()
    };
    assert_eq!(by(false), ["ZWO Simulated"]);
    assert!(by(true).len() > 1, "{found:?}");
    assert_eq!((found.focusers.len(), found.filter_wheels.len()), (1, 1));
    assert!(found.problems.is_empty(), "{found:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_devices_let_go_for_a_search_and_come_back() {
    let folder = tempfile::tempdir().unwrap();
    let workers = workers();
    let camera = CameraSelection {
        settings: Some(folder.path().join("camera.json")),
        ..CameraSelection::simulated()
    };
    let mut rig = Rig::in_memory().unwrap();
    let mut add = |id: &str, driver: Box<dyn Driver>| {
        rig.add(DeviceId::new(id), driver, config()).unwrap();
    };
    add("camera", Box::new(RegainCamera::new(&workers, camera)));
    add("focuser", Box::new(RegainFocuser::new(&workers, None)));
    let (camera, focuser) = (rig.get("camera").unwrap(), rig.get("focuser").unwrap());
    let there = async || {
        for device in [camera, focuser] {
            let deadline = Instant::now() + Duration::from_secs(30);
            while device.snapshot().connection != Connection::Connected {
                assert!(Instant::now() < deadline, "{:?}", device.snapshot());
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }
    };
    there().await;
    let cool = DeviceCommand::Cool { target_c: -20 };
    camera.command(cool).await.unwrap();
    let looking = {
        let workers = workers.clone();
        tokio::task::spawn_blocking(move || capture_driver_regain::search(&workers))
    };
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if let Connection::Lost { reason } = camera.snapshot().connection {
            assert!(reason.contains("to look for equipment"), "{reason}");
            break;
        }
        assert!(Instant::now() < deadline && !looking.is_finished());
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let found = looking.await.unwrap().unwrap();
    assert!(found.problems.is_empty(), "{found:?}");
    there().await;
    let DeviceState::Camera(state) = state(&rig, "camera") else {
        panic!("not a camera")
    };
    assert_eq!(state.cooler.unwrap().target_c, Some(-20));
    rig.shutdown(Duration::from_secs(10));
}

#[test]
fn deep_sky_dad_cover_and_lamp_through_the_worker() {
    use capture_device::panel::Panel;
    use capture_driver_regain::RegainPanel;
    use capture_types::{CoverPosition, LampState};
    let mut panel = Panel::new(RegainPanel::new(&workers(), "SIM-OFP2".into()));
    let status = |panel: &mut Panel<RegainPanel>| {
        let DeviceState::CoverCalibrator(at) = panel.state().unwrap() else {
            panic!()
        };
        at
    };
    let stop = Interrupt::default();
    let at = status(&mut panel);
    assert!(at.dark());
    assert_eq!(at.max_brightness, Some(4096));
    panel
        .command(&DeviceCommand::Cover { open: false }, &stop)
        .unwrap();
    assert_eq!(status(&mut panel).cover, CoverPosition::Closed);
    assert!(
        panel
            .command(&DeviceCommand::Lamp { brightness: 4097 }, &stop)
            .is_err()
    );
    panel
        .command(&DeviceCommand::Lamp { brightness: 1777 }, &stop)
        .unwrap();
    let lit = status(&mut panel);
    assert_eq!(lit.brightness, Some(1777));
    assert_eq!(lit.lamp, LampState::Ready);
    assert!(
        panel
            .command(&DeviceCommand::Cover { open: true }, &stop)
            .is_err()
    );
    panel.command(&DeviceCommand::Abort {}, &stop).unwrap();
    assert!(status(&mut panel).dark());
    panel
        .command(&DeviceCommand::Cover { open: true }, &stop)
        .unwrap();
    assert_eq!(status(&mut panel).cover, CoverPosition::Open);
    assert!(
        panel
            .command(&DeviceCommand::Lamp { brightness: 200 }, &stop)
            .is_err()
    );
    panel.close();
}
