//! regain's simulated camera, EAF and EFW, driven through the worker this
//! crate builds, by way of each device's owner, as the daemon drives them.

use capture_device::{BacklashConfig, Compensated, DeviceError, OwnerConfig, Rig};
use capture_driver_regain::{
    CameraSelection, RegainCamera, RegainFilterWheel, RegainFocuser, Workers,
};
use capture_types::{
    Connection, DeviceCommand, DeviceId, DeviceState, FocusDirection, FrameAnalysis,
};
use std::path::Path;
use std::time::{Duration, Instant};

fn workers() -> Workers {
    let worker = Path::new(env!("CARGO_BIN_EXE_regain-device"));
    Workers::new(worker.parent().unwrap(), true).unwrap()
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
async fn the_simulated_camera_takes_frames() {
    let camera = RegainCamera::connect(&workers(), CameraSelection::simulated()).unwrap();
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
    let camera = RegainCamera::connect(&workers(), CameraSelection::simulated()).unwrap();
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
    let focuser = RegainFocuser::connect(&workers(), None).unwrap();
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
    let wheel =
        RegainFilterWheel::connect(&workers(), None, vec!["L".into(), "R".into(), "G".into()])
            .unwrap();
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

#[test]
fn a_wrong_serial_or_folder_does_not_connect() {
    assert!(RegainFocuser::connect(&workers(), Some("FFFFFFFFFFFFFFFF".into())).is_err());
    let names = (1..=8).map(|i| format!("F{i}")).collect();
    assert!(RegainFilterWheel::connect(&workers(), None, names).is_err());
    let missing = std::env::temp_dir().join("psf-capture-no-such-folder");
    assert!(Workers::new(missing, true).is_err());
}
