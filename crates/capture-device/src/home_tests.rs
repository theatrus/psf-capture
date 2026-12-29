use super::*;
use capture_types::Backend;
use std::sync::atomic::AtomicUsize;

#[derive(Debug, Clone, Copy)]
enum Reply {
    Stale,
    Assumed,
    Lost,
    Missing,
    Found,
}

#[derive(Default)]
struct Counts {
    reads: AtomicUsize,
    aborts: AtomicUsize,
}

struct Mount {
    reply: Reply,
    sent: bool,
    counts: Arc<Counts>,
}

impl Driver for Mount {
    fn info(&self) -> DriverInfo {
        DriverInfo {
            class: DeviceClass::Mount,
            name: "Home simulator".into(),
            backend: Backend::Simulator,
        }
    }

    fn state(&mut self) -> Result<DeviceState, DeviceError> {
        let read = if self.sent {
            self.counts.reads.fetch_add(1, Ordering::SeqCst) + 1
        } else {
            0
        };
        if matches!(self.reply, Reply::Missing) && read == 1 {
            return Err(DeviceError::Lost("Read lost".into()));
        }
        let moving = matches!(self.reply, Reply::Stale) && (2..=3).contains(&read);
        let assumed = matches!(self.reply, Reply::Assumed);
        Ok(DeviceState::Mount(MountState {
            model: None,
            ra_hours: 0.,
            dec_degrees: 90.,
            position_state: if assumed {
                PositionState::Assumed
            } else {
                PositionState::Known
            },
            pier_side: None,
            tracking: false,
            slewing: moving,
            parked: false,
            at_home: !moving,
            homing: Homing::Search,
            controls: None,
            can_set_home: true,
            can_guide: true,
            guide_rate: None,
            sidereal_zero_ms: None,
            fault: None,
        }))
    }

    fn command(&mut self, command: &DeviceCommand, _: &Interrupt) -> Result<(), DeviceError> {
        match command {
            DeviceCommand::FindHome {} => {
                self.sent = true;
                if matches!(self.reply, Reply::Lost) {
                    return Err(DeviceError::Uncertain("No reply".into()));
                }
            }
            DeviceCommand::Abort {} => {
                self.counts.aborts.fetch_add(1, Ordering::SeqCst);
            }
            _ => {}
        }
        Ok(())
    }
}

const HOME_CMD: DeviceCommand = DeviceCommand::FindHome {};
fn journal() -> Arc<Journal> {
    Arc::new(Journal::in_memory().unwrap())
}

async fn rig(reply: Reply, journal: Arc<Journal>) -> (Rig, Arc<Counts>) {
    let counts = Arc::new(Counts::default());
    let driver = Mount {
        counts: counts.clone(),
        reply,
        sent: false,
    };
    let mut rig = Rig::new(journal);
    rig.add(DeviceId::new("m"), Box::new(driver), OwnerConfig::default())
        .unwrap();
    assert!(rig.get("m").unwrap().settled(Duration::from_secs(5)).await);
    (rig, counts)
}

async fn blocked(m: &DeviceHandle) {
    assert!(m.home_ready().is_err());
    assert!(m.snapshot().motion_blocked);
    for command in [
        DeviceCommand::Tracking { enabled: true },
        DeviceCommand::Park {},
        DeviceCommand::PulseGuide {
            direction: capture_types::GuideDirection::North,
            milliseconds: 1,
        },
    ] {
        assert!(matches!(
            m.command(command).await,
            Err(DeviceError::Rejected(_))
        ));
    }
}

#[tokio::test]
async fn caller_disconnect_and_one_stale_home_flag_cannot_release_the_mount() {
    let (r, counts) = rig(Reply::Stale, journal()).await;
    let m = r.get("m").unwrap();
    let sent = m.send(HOME_CMD, Output::default()).unwrap();
    drop(sent);
    assert!(m.busy() && m.home_ready().is_err());
    assert!(matches!(
        m.command(HOME_CMD).await,
        Err(DeviceError::Rejected(_))
    ));
    assert!(matches!(
        m.command(DeviceCommand::SetHome {}).await,
        Err(DeviceError::Rejected(_))
    ));
    tokio::time::timeout(Duration::from_secs(10), m.idle())
        .await
        .unwrap();
    assert!(counts.reads.load(Ordering::SeqCst) >= 5);
    m.home_ready().unwrap();
    assert!(m.summary().home.unwrap().verified());
    assert!(r.shutdown(Duration::from_secs(2)).is_empty());
}

#[tokio::test]
async fn a_sensor_search_cannot_accept_an_assumed_position_or_outlive_its_deadline() {
    let (r, counts) = rig(Reply::Assumed, journal()).await;
    let m = r.get("m").unwrap();
    let sent = m
        .send(
            HOME_CMD,
            Output {
                home_by: Some(Instant::now() + Duration::from_millis(800)),
                ..Default::default()
            },
        )
        .unwrap();
    assert!(matches!(
        m.answer(sent).await,
        Err(DeviceError::Uncertain(_))
    ));
    assert_eq!(counts.aborts.load(Ordering::SeqCst), 1);
    assert!(
        m.summary()
            .home
            .unwrap()
            .reason
            .unwrap()
            .contains("timed out")
    );
    blocked(m).await;
    assert!(r.shutdown(Duration::from_secs(2)).is_empty());
}

#[tokio::test]
async fn lost_ack_or_read_blocks_motion_even_after_a_clean_reconnect() {
    for reply in [Reply::Lost, Reply::Missing] {
        let db = journal();
        let (r, counts) = rig(reply, db.clone()).await;
        let m = r.get("m").unwrap();
        assert!(matches!(
            m.command(HOME_CMD).await,
            Err(DeviceError::Uncertain(_))
        ));
        assert_eq!(counts.aborts.load(Ordering::SeqCst), 1);
        assert_eq!(m.summary().connection, Connection::Connected);
        blocked(m).await;
        assert!(r.shutdown(Duration::from_secs(2)).is_empty());
        let (r, _) = rig(Reply::Found, db.clone()).await;
        let m = r.get("m").unwrap();
        blocked(m).await;
        m.command(HOME_CMD).await.unwrap();
        assert!(db.home_check(m.id(), "").unwrap().unwrap().verified());
        m.home_ready().unwrap();
        assert!(r.shutdown(Duration::from_secs(2)).is_empty());
    }
}

#[tokio::test]
async fn incomplete_search_survives_restart_and_can_be_confirmed_explicitly() {
    let db = journal();
    db.append(
        Some(&DeviceId::new("m")),
        JournalRecord::HomeChecked {
            profile: String::new(),
            check: Some(HomeCheck {
                issued: 4,
                started_at_ms: 10,
                finished_at_ms: None,
                reason: None,
                position: None,
            }),
        },
    )
    .unwrap();
    let (r, _) = rig(Reply::Found, db.clone()).await;
    let m = r.get("m").unwrap();
    blocked(m).await;
    assert!(db.home_check(m.id(), "second-mount").unwrap().is_none());
    m.command(DeviceCommand::ConfirmPosition {}).await.unwrap();
    assert!(db.home_check(m.id(), "").unwrap().is_none());
    m.home_ready().unwrap();
    assert!(r.shutdown(Duration::from_secs(2)).is_empty());
}
