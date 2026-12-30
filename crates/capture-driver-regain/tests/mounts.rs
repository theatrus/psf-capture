//! Mounts through the worker this crate builds: each make's simulator, and
//! one over a real connection that breaks.

mod fake;

use capture_device::{DeviceError, OwnerConfig, Rig};
use capture_driver_regain::{MountAddress, MountSelection, Site, WorkerMount, Workers, state_file};
use capture_types::{
    Connection, DeviceCommand, DeviceId, DeviceState, GuideDirection, Homing, MountMake,
    MountState, PositionState,
};
use fake::FakeMount;
use std::path::Path;
use std::time::{Duration, Instant};

const HERE: Site = Site {
    latitude: 40.0,
    longitude: -75.0,
};

fn rig_with(selection: MountSelection) -> Rig {
    rig_with_time(selection, Some(0))
}

fn rig_with_time(selection: MountSelection, floor: Option<u64>) -> Rig {
    let backend = match selection.address {
        MountAddress::Simulation => capture_types::Backend::Simulator,
        _ => capture_types::Backend::Regain,
    };
    let worker = Path::new(env!("CARGO_BIN_EXE_regain-device"));
    let workers = Workers::new(worker.parent().unwrap(), false).unwrap();
    let mut rig = Rig::in_memory().unwrap();
    rig.add(
        DeviceId::new("mount"),
        Box::new(WorkerMount::new(&workers, selection).with_clock_floor(floor)),
        OwnerConfig {
            poll_interval: Duration::from_millis(50),
            command_deadline: Duration::from_secs(30),
        },
    )
    .unwrap();
    assert_eq!(rig.get("mount").unwrap().summary().backend, backend);
    rig
}

fn over_tcp(fake: &FakeMount, state: &Path) -> Rig {
    rig_with(tcp(fake, state))
}

fn tcp(fake: &FakeMount, state: &Path) -> MountSelection {
    MountSelection {
        make: MountMake::Ioptron,
        address: MountAddress::Tcp(fake.address.to_string()),
        baud: None,
        site: HERE,
        state: Some(state.into()),
    }
}

fn connection(rig: &Rig) -> Connection {
    rig.get("mount").unwrap().summary().connection
}

async fn until(rig: &Rig, what: &str, is: impl Fn(&MountState) -> bool) -> MountState {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let now = rig.get("mount").unwrap().summary();
        if let (Connection::Connected, Some(DeviceState::Mount(m))) = (&now.connection, &now.state)
            && is(m)
        {
            return m.clone();
        }
        assert!(Instant::now() < deadline, "never {what}: {now:?}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

async fn until_lost(rig: &Rig) -> String {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if let Connection::Lost { reason } = connection(rig) {
            return reason;
        }
        assert!(Instant::now() < deadline, "still {:?}", connection(rig));
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

async fn send(rig: &Rig, command: DeviceCommand) -> Result<(), DeviceError> {
    rig.get("mount").unwrap().command(command).await
}

/// A slew to what crosses the meridian in two hours.
fn away(mount: &MountState) -> DeviceCommand {
    let now = capture_device::frame::now_ms();
    let zero = mount.sidereal_zero_ms.expect("its site is known");
    DeviceCommand::Slew {
        ra_hours: (capture_astro::hour_angle(0.0, zero, now) + 2.0).rem_euclid(24.0),
        dec_degrees: 45.0,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn every_make_slews_guides_and_parks_through_its_worker() {
    let makes = [
        (MountMake::Zwo, "ZWO"),
        (MountMake::Ioptron, "iOptron CEM40"),
        (MountMake::Skywatcher, "Sky-Watcher"),
        (MountMake::TenMicron, "10micron"),
    ];
    let runs = makes.map(|(make, model)| async move {
        let folder = tempfile::tempdir().unwrap();
        let rig = rig_with(MountSelection {
            make,
            address: MountAddress::Simulation,
            baud: None,
            site: HERE,
            state: Some(folder.path().join(state_file(make))),
        });
        let start = until(&rig, "connected", |_| true).await;
        assert!(start.model.as_ref().unwrap().contains(model), "{start:?}");
        assert_ne!(start.position_state, PositionState::Unknown, "{make:?}");
        if start.parked {
            send(&rig, DeviceCommand::Unpark {}).await.unwrap();
        }
        send(&rig, away(&start)).await.unwrap();
        let there = until(&rig, "there", |m| {
            !m.slewing && m.tracking && (m.dec_degrees - 45.0).abs() < 0.1
        })
        .await;
        let zero = there.sidereal_zero_ms.unwrap();
        let now = capture_device::frame::now_ms();
        let angle = capture_astro::hour_angle(there.ra_hours, zero, now);
        assert!(
            (angle + 2.0).abs() < 0.05,
            "{make:?} at {angle} h: {there:?}"
        );

        let north = DeviceCommand::PulseGuide {
            direction: GuideDirection::North,
            milliseconds: 1_000,
        };
        send(&rig, north).await.unwrap();
        let moved = until(&rig, "tracking", |m| m.tracking).await;
        assert!(moved.dec_degrees > there.dec_degrees, "{make:?}");
        send(&rig, DeviceCommand::Park {}).await.unwrap();
        until(&rig, "parked", |m| m.parked && !m.slewing).await;
        let refused = send(&rig, away(&start)).await;
        assert!(
            matches!(refused, Err(DeviceError::Rejected(_))),
            "{refused:?}"
        );
        assert!(rig.shutdown(Duration::from_secs(10)).is_empty());
        assert!(folder.path().join(state_file(make)).exists());
    });
    let tasks: Vec<_> = runs.into_iter().map(tokio::spawn).collect();
    for task in tasks {
        task.await.unwrap();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_mount_is_told_where_it_is_unless_it_moves() {
    let folder = tempfile::tempdir().unwrap();
    let state = folder.path().join("mount.json");
    let fake = FakeMount::listen("127.0.0.1:0", "0122", HERE).unwrap();
    let told = |heard: &[String]| {
        let any = |start: &str| heard.iter().any(|c| c.starts_with(start));
        [any(":SLO-27000000#"), any(":SLA+14400000#"), any(":SUT")]
    };
    let rig = over_tcp(&fake, &state);
    let start = until(&rig, "connected", |_| true).await;
    assert!(start.model.as_ref().unwrap().contains("CEM120-EC2"));
    assert_eq!(start.position_state, PositionState::Unknown);
    assert!(send(&rig, away(&start)).await.is_err());
    send(&rig, DeviceCommand::ConfirmPosition {}).await.unwrap();
    assert_eq!(start.homing, Homing::Search);
    let heard = fake.heard();
    assert_eq!(told(&heard), [true; 3], "{heard:?}");
    // the time it was told is the time it is
    let time = heard.iter().find_map(|c| c.strip_prefix(":SUT")).unwrap();
    let time: i64 = time.trim_end_matches('#').parse().unwrap();
    let now = i64::try_from(capture_device::frame::now_ms()).unwrap();
    let off = now - (time + regain_ioptron::J2000_UNIX * 1_000);
    assert!((0..5_000).contains(&off), "{off} ms");
    send(&rig, away(&start)).await.unwrap();
    until(&rig, "there", |m| m.tracking && !m.slewing).await;
    assert!(rig.shutdown(Duration::from_secs(10)).is_empty());
    assert!(fake.mount(|m| m.tracking), "it goes on without the daemon");
    fake.heard();

    let rig = over_tcp(&fake, &state);
    let again = until(&rig, "connected", |_| true).await;
    assert!(again.tracking);
    assert_eq!(told(&fake.heard()), [false; 3]);
    assert!(rig.shutdown(Duration::from_secs(10)).is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pulled_cable_is_survived_and_a_lost_position_noticed() {
    let folder = tempfile::tempdir().unwrap();
    let state = folder.path().join("mount.json");
    let fake = FakeMount::listen("127.0.0.1:0", "0122", HERE).unwrap();
    // its power is off when the daemon starts
    fake.plug(false);
    let rig = over_tcp(&fake, &state);
    until_lost(&rig).await;
    let refused = send(&rig, DeviceCommand::Unpark {}).await;
    assert!(matches!(refused, Err(DeviceError::Lost(_))), "{refused:?}");
    fake.plug(true);
    let start = until(&rig, "connected", |_| true).await;
    send(&rig, DeviceCommand::ConfirmPosition {}).await.unwrap();
    send(&rig, away(&start)).await.unwrap();
    let there = until(&rig, "there", |m| m.tracking && !m.slewing).await;

    // the cable: the mount tracks on, and nothing is sent to move it
    fake.heard();
    fake.plug(false);
    until_lost(&rig).await;
    fake.plug(true);
    let back = until(&rig, "back", |_| true).await;
    assert!(back.tracking);
    assert_eq!(back.position_state, PositionState::Assumed);
    assert!((back.dec_degrees - there.dec_degrees).abs() < 0.01);
    let heard = fake.heard();
    let harmless =
        |c: &String| [":MountInfo#", ":FW1#", ":GLS#", ":GEP#", ":AG#"].contains(&c.as_str());
    assert!(heard.iter().all(harmless), "{heard:?}");

    // the power: it says it is at home, and is not
    fake.plug(false);
    fake.mount(|m| m.power_cycle(Instant::now()));
    until_lost(&rig).await;
    fake.plug(true);
    let lost = until(&rig, "back", |_| true).await;
    assert_eq!(lost.position_state, PositionState::Unknown);
    let refused = send(&rig, away(&lost)).await;
    assert!(
        matches!(refused, Err(DeviceError::Rejected(_))),
        "{refused:?}"
    );
    send(&rig, DeviceCommand::FindHome {}).await.unwrap();
    until(&rig, "found", |m| m.position_state == PositionState::Known).await;
    send(&rig, away(&lost)).await.unwrap();
    assert!(rig.shutdown(Duration::from_secs(10)).is_empty());
    assert!(!fake.mount(|m| m.slewing()), "no slew outlives the daemon");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stop_gets_through_a_link_that_has_just_failed() {
    let folder = tempfile::tempdir().unwrap();
    let fake = FakeMount::listen("127.0.0.1:0", "0122", HERE).unwrap();
    let rig = over_tcp(&fake, &folder.path().join("mount.json"));
    let start = until(&rig, "connected", |_| true).await;
    send(&rig, DeviceCommand::ConfirmPosition {}).await.unwrap();
    fake.mount(|m| m.slew_rate = 2.0);
    send(&rig, away(&start)).await.unwrap();
    until(&rig, "slewing", |m| m.slewing).await;
    fake.plug(false);
    fake.plug(true);
    send(&rig, DeviceCommand::Abort {}).await.unwrap();
    assert!(!fake.mount(|m| m.slewing()));
    until(&rig, "still", |m| !m.slewing).await;
    assert!(rig.shutdown(Duration::from_secs(10)).is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_port_that_is_not_there_is_named() {
    let rig = rig_with(MountSelection {
        make: MountMake::Skywatcher,
        address: MountAddress::Serial("NOPORT77".into()),
        baud: None,
        site: HERE,
        state: None,
    });
    let reason = until_lost(&rig).await;
    assert!(reason.contains("NOPORT77"), "{reason}");
    assert!(rig.shutdown(Duration::from_secs(10)).is_empty());
}

async fn held(rig: &Rig, expected: &str) {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let summary = rig.get("mount").unwrap().summary();
        if let Connection::Faulted { reason } = &summary.connection {
            assert!(reason.contains(expected), "{reason}");
            let Some(DeviceState::Mount(m)) = summary.state else {
                panic!("no mount")
            };
            assert_eq!(m.position_state, PositionState::Unknown);
            assert!(m.sidereal_zero_ms.is_none());
            return;
        }
        assert!(Instant::now() < deadline, "not held: {summary:?}");
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
}

async fn stops_only(rig: &Rig) {
    for command in [
        DeviceCommand::Park {},
        DeviceCommand::ConfirmPosition {},
        DeviceCommand::FindHome {},
        DeviceCommand::Tracking { enabled: true },
        DeviceCommand::Slew {
            ra_hours: 5.0,
            dec_degrees: 40.0,
        },
    ] {
        assert!(send(rig, command).await.is_err());
    }
    send(rig, DeviceCommand::Abort {}).await.unwrap();
    send(rig, DeviceCommand::Tracking { enabled: false })
        .await
        .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_different_mount_or_damaged_record_allows_only_stops() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("explicit.json");
    let first = FakeMount::listen("127.0.0.1:0", "0122", HERE).unwrap();
    let other = FakeMount::listen("127.0.0.1:0", "0122", HERE).unwrap();
    let rig = over_tcp(&first, &path);
    until(&rig, "first", |m| {
        m.position_state == PositionState::Unknown
    })
    .await;
    send(&rig, DeviceCommand::ConfirmPosition {}).await.unwrap();
    until(&rig, "verified", |m| {
        m.position_state == PositionState::Assumed
    })
    .await;
    assert!(rig.shutdown(Duration::from_secs(10)).is_empty());
    let original = std::fs::read(&path).unwrap();

    other.mount(|m| m.tracking = true);
    let rig = over_tcp(&other, &path);
    held(&rig, "another connection").await;
    stops_only(&rig).await;
    assert!(!other.mount(|m| m.tracking));
    assert!(rig.shutdown(Duration::from_secs(10)).is_empty());
    assert_eq!(std::fs::read(&path).unwrap(), original);

    let rig = over_tcp(&first, &path);
    until(&rig, "same controller", |m| {
        m.position_state == PositionState::Assumed
    })
    .await;
    assert!(rig.shutdown(Duration::from_secs(10)).is_empty());
    std::fs::write(&path, "{}").unwrap();
    let rig = over_tcp(&first, &path);
    held(&rig, "Check the mount state file").await;
    stops_only(&rig).await;
    assert!(rig.shutdown(Duration::from_secs(10)).is_empty());
    assert_eq!(std::fs::read(&path).unwrap(), b"{}");
    std::fs::remove_file(&path).unwrap();
    let rig = over_tcp(&first, &path);
    until(&rig, "missing file", |m| {
        m.position_state == PositionState::Unknown
    })
    .await;
    assert!(rig.shutdown(Duration::from_secs(10)).is_empty());
}

fn no_setup(heard: Vec<String>) {
    assert!(
        !heard.iter().any(|cmd| [":SLO", ":SLA", ":SUT", ":SG"]
            .iter()
            .any(|prefix| cmd.starts_with(prefix))),
        "{heard:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn partial_site_setup_survives_a_worker_restart_and_watchdog() {
    let folder = tempfile::tempdir().unwrap();
    let state = folder.path().join("mount.json");
    let site = folder.path().join("mount.json.site");
    let accepted = || {
        serde_json::from_slice::<serde_json::Value>(&std::fs::read(&site).unwrap()).unwrap()["accepted"].as_bool().unwrap()
    };
    let fake = FakeMount::listen("127.0.0.1:0", "0122", HERE).unwrap();
    // Establish a valid reference and setting before the interruption.
    let rig = over_tcp(&fake, &state);
    until(&rig, "first", |_| true).await;
    send(&rig, DeviceCommand::ConfirmPosition {}).await.unwrap();
    assert!(rig.shutdown(Duration::from_secs(10)).is_empty());
    assert!(accepted());
    fake.heard();

    fake.refuse_time(true);
    let rig = over_tcp(&fake, &state);
    held(&rig, "Site or time failed").await;
    assert_eq!(
        fake.heard()
            .iter()
            .filter(|c| c.starts_with(":SUT"))
            .count(),
        2
    );
    stops_only(&rig).await;
    assert!(rig.shutdown(Duration::from_secs(10)).is_empty());
    assert!(!accepted());

    // The watchdog opens a read/stop link. A known axis position by
    // itself cannot stand in for an acknowledged controller setup.
    let selected = tcp(&fake, &state);
    tokio::task::spawn_blocking(move || {
        use capture_device::{Driver, Interrupt};
        let worker = Path::new(env!("CARGO_BIN_EXE_regain-device"));
        let workers = Workers::new(worker.parent().unwrap(), false).unwrap();
        let mut mount = capture_driver_regain::recovery_mount(&workers, &selected).unwrap();
        let DeviceState::Mount(snapshot) = mount.state().unwrap() else {
            panic!()
        };
        assert_eq!(snapshot.position_state, PositionState::Unknown);
        assert!(snapshot.fault.unwrap().contains("setup interrupted"));
        let stop = Interrupt::default();
        assert!(mount.command(&DeviceCommand::Park {}, &stop).is_err());
        mount.command(&DeviceCommand::Abort {}, &stop).unwrap();
        mount.close();
    })
    .await
    .unwrap();
    no_setup(fake.heard());

    fake.refuse_time(false);
    fake.mount(|m| m.tracking = true);
    let rig = over_tcp(&fake, &state);
    held(&rig, "setup interrupted").await;
    stops_only(&rig).await;
    assert!(rig.shutdown(Duration::from_secs(10)).is_empty());
    no_setup(fake.heard());
    assert!(!accepted());
    let rig = over_tcp(&fake, &state);
    until(&rig, "complete setup", |m| {
        m.position_state == PositionState::Assumed
    })
    .await;
    assert!(accepted());
    assert!(rig.shutdown(Duration::from_secs(10)).is_empty());
    fake.heard();

    // A new location invalidates this proof while the controller tracks.
    let mut changed = tcp(&fake, &state);
    changed.site.longitude += 1.0;
    fake.mount(|m| m.tracking = true);
    let rig = rig_with(changed);
    held(&rig, "Site changed").await;
    stops_only(&rig).await;
    assert!(rig.shutdown(Duration::from_secs(10)).is_empty());
    no_setup(fake.heard());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_clock_rollback_prevents_any_site_or_time_write() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("mount.json");
    let fake = FakeMount::listen("127.0.0.1:0", "0122", HERE).unwrap();
    for floor in [None, Some(capture_device::frame::now_ms() + 60_000)] {
        let rig = rig_with_time(tcp(&fake, &path), floor);
        held(&rig, "Check computer clock").await;
        stops_only(&rig).await;
        assert!(rig.shutdown(Duration::from_secs(10)).is_empty());
        no_setup(fake.heard());
    }
}
