use super::*;
use capture_types::{GuideDirection, Homing};

#[derive(Clone)]
struct Bridge {
    backend: Backend,
    state: Arc<Mutex<Option<MountState>>>,
    commands: Arc<Mutex<Vec<DeviceCommand>>>,
}

impl Bridge {
    fn new(backend: Backend) -> Self {
        Self {
            backend,
            state: Arc::new(Mutex::new(Some(still()))),
            commands: Default::default(),
        }
    }

    fn change(&self, f: impl FnOnce(&mut MountState)) {
        f(self.state.lock().unwrap().as_mut().unwrap());
    }
}

fn still() -> MountState {
    MountState {
        model: Some("Bridge simulator".into()),
        ra_hours: 0.,
        dec_degrees: 45.,
        position_state: PositionState::Assumed,
        pier_side: None,
        tracking: false,
        slewing: false,
        parked: false,
        at_home: false,
        homing: Homing::GoTo,
        controls: None,
        can_set_home: false,
        can_guide: true,
        guide_rate: None,
        sidereal_zero_ms: None,
        fault: None,
    }
}

impl Driver for Bridge {
    fn info(&self) -> DriverInfo {
        DriverInfo {
            class: DeviceClass::Mount,
            name: "Bridge".into(),
            backend: self.backend,
        }
    }
    fn state(&mut self) -> Result<DeviceState, DeviceError> {
        self.state
            .lock()
            .unwrap()
            .clone()
            .map(DeviceState::Mount)
            .ok_or_else(|| DeviceError::Lost("Cable".into()))
    }
    fn command(&mut self, command: &DeviceCommand, _: &Interrupt) -> Result<(), DeviceError> {
        self.commands.lock().unwrap().push(command.clone());
        match command {
            DeviceCommand::Slew { .. } | DeviceCommand::PulseGuide { .. } => {
                Err(DeviceError::Uncertain("Lost reply".into()))
            }
            DeviceCommand::Tracking { enabled } => {
                self.change(|s| s.tracking = *enabled);
                Ok(())
            }
            DeviceCommand::Abort {} => {
                self.change(|s| s.slewing = false);
                Ok(())
            }
            _ => panic!("unexpected hardware action {command:?}"),
        }
    }
}

async fn boot(db: &Arc<Journal>, mount: &Bridge, profile: &[u8]) -> Rig {
    let mut rig = Rig::new(db.clone());
    rig.set_mount_profile(profile);
    let cfg = OwnerConfig {
        poll_interval: Duration::from_millis(50),
        ..Default::default()
    };
    rig.add(DeviceId::new("m"), Box::new(mount.clone()), cfg)
        .unwrap();
    assert!(rig.get("m").unwrap().settled(Duration::from_secs(8)).await);
    rig
}

async fn until(m: &DeviceHandle, condition: impl Fn(&Snapshot) -> bool) {
    let start = Instant::now();
    while !condition(&m.snapshot()) {
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "check {:?}",
            m.summary()
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

const POINT: DeviceCommand = DeviceCommand::Slew {
    ra_hours: 1.,
    dec_degrees: 45.,
};
const PULSE: DeviceCommand = DeviceCommand::PulseGuide {
    direction: GuideDirection::North,
    milliseconds: 1,
};
const VERIFY: DeviceCommand = DeviceCommand::ConfirmPosition {};

async fn blocked(m: &DeviceHandle, why: PositionIssue) -> u64 {
    let check = m.summary().position_check.unwrap();
    assert_eq!(check.reason, why);
    assert!(m.snapshot().motion_blocked);
    assert!(m.home_ready().is_err());
    for command in [
        DeviceCommand::Tracking { enabled: true },
        DeviceCommand::Park {},
        DeviceCommand::Unpark {},
        DeviceCommand::FindHome {},
        POINT,
        PULSE,
    ] {
        assert!(matches!(
            m.command(command).await,
            Err(DeviceError::Rejected(_))
        ));
    }
    check.at_ms
}

#[tokio::test]
async fn lost_contact_blocks_motion_across_setups_and_restarts() {
    let db = Arc::new(Journal::in_memory().unwrap());
    let bridge = Bridge::new(Backend::Indi);
    let rig = boot(&db, &bridge, b"indi-1").await;
    let m = rig.get("m").unwrap();
    assert!(m.summary().position_check.is_none());
    *bridge.state.lock().unwrap() = None;
    until(m, |s| matches!(s.connection, Connection::Lost { .. })).await;
    let at = blocked(m, PositionIssue::ConnectionLost).await;
    *bridge.state.lock().unwrap() = Some(still());
    until(m, |s| s.connection == Connection::Connected).await;
    assert!(
        matches!(m.summary().state, Some(DeviceState::Mount(x)) if x.position_state == PositionState::Unknown)
    );
    assert_eq!(at, blocked(m, PositionIssue::ConnectionLost).await);
    assert!(rig.shutdown(Duration::from_secs(3)).is_empty());
    let other = boot(&db, &bridge, b"indi-2").await;
    assert!(other.get("m").unwrap().summary().position_check.is_none());
    assert!(other.shutdown(Duration::from_secs(3)).is_empty());
    let same = boot(&db, &bridge, b"indi-1").await;
    let m = same.get("m").unwrap();
    assert_eq!(at, blocked(m, PositionIssue::ConnectionLost).await);
    until(m, |s| s.position_check.is_some_and(|p| p.readings == 3)).await;
    m.command(VERIFY).await.unwrap();
    assert!(bridge.commands.lock().unwrap().is_empty());
    assert!(m.home_ready().is_ok());
    assert!(
        matches!(m.summary().state, Some(DeviceState::Mount(x)) if x.position_state == PositionState::Assumed)
    );
    assert!(same.shutdown(Duration::from_secs(3)).is_empty());
    let again = boot(&db, &bridge, b"indi-1").await;
    assert!(again.get("m").unwrap().summary().position_check.is_none());
    assert!(again.shutdown(Duration::from_secs(3)).is_empty());
}

#[tokio::test]
async fn loss_of_the_previous_owner_is_a_hold_even_without_a_motion_record() {
    let db = Arc::new(Journal::in_memory().unwrap());
    let bridge = Bridge::new(Backend::Alpaca);
    db.append(
        Some(&DeviceId::new("m")),
        JournalRecord::MountWatch {
            profile: Rig::mount_fingerprint(b"alpaca"),
            watch: MountWatch::Open,
        },
    )
    .unwrap();
    bridge.change(|m| m.tracking = true);
    let rig = boot(&db, &bridge, b"alpaca").await;
    let m = rig.get("m").unwrap();
    blocked(m, PositionIssue::Restarted).await;
    assert!(m.command(VERIFY).await.is_err());
    m.command(DeviceCommand::Tracking { enabled: false })
        .await
        .unwrap();
    m.command(DeviceCommand::Abort {}).await.unwrap();
    until(m, |s| s.position_check.is_some_and(|p| p.readings == 3)).await;
    // Change the position after the last good sample, before acceptance.
    bridge.change(|m| m.ra_hours = 2.);
    assert!(m.command(VERIFY).await.is_err());
    blocked(m, PositionIssue::Restarted).await;
    assert_eq!(bridge.commands.lock().unwrap().len(), 2);
    assert!(rig.shutdown(Duration::from_secs(3)).is_empty());
}

#[tokio::test]
async fn contradictory_samples_and_uncertain_motion_remain_held_after_a_good_poll() {
    for issue in [
        PositionIssue::ConflictingReadings,
        PositionIssue::MotionUncertain,
    ] {
        let db = Arc::new(Journal::in_memory().unwrap());
        let bridge = Bridge::new(Backend::Ascom);
        let rig = boot(&db, &bridge, b"ascom").await;
        let m = rig.get("m").unwrap();
        if issue == PositionIssue::ConflictingReadings {
            bridge.change(|m| {
                m.tracking = true;
                m.parked = true;
            });
        } else {
            assert!(matches!(
                m.command(POINT).await,
                Err(DeviceError::Uncertain(_))
            ));
        }
        until(m, |s| s.motion_blocked).await;
        bridge.change(|m| *m = still());
        until(m, |s| s.position_check.is_some_and(|p| p.readings >= 1)).await;
        blocked(m, issue).await;
        assert!(rig.shutdown(Duration::from_secs(3)).is_empty());
    }
}
