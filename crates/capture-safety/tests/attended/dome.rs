//! Every request goes to a dedicated loopback simulator.
use super::*;
use capture_device::operator;
use capture_types::DomePhase as Phase;

fn person(name: &str) -> CommandActor {
    CommandActor {
        source: CommandSource::Console,
        account: Some(name.into()),
        token_label: None,
    }
}

async fn setup(on: bool, supports: bool, slaved: bool) -> Bench {
    let b = Bench::with(standing(), false, |server| {
        server.sky().can_follow = supports;
        server.sky().slaved = slaved;
        server.sky().shutter = 0;
        let mut dome = server.roof();
        dome.follows = on;
        settings([
            server.source(SafetyKind::Monitor, SafetyResponse::Hold),
            dome,
        ])
    })
    .await;
    b.until_safe().await;
    if on {
        b.phase(if !supports {
            Phase::Unsupported
        } else if slaved {
            Phase::External
        } else {
            Phase::Off
        })
        .await;
    }
    b
}

impl Bench {
    async fn phase(&self, p: Phase) -> DomeStatus {
        self.until(&format!("dome {p:?}"), |s| {
            s.sources[1].dome.as_ref().is_some_and(|d| d.phase == p)
        })
        .await
        .sources[1]
            .dome
            .clone()
            .unwrap()
    }
    async fn ready_to_follow(&self) -> Result<FollowCheck, DeviceError> {
        operator::run(person("Sam"), async { self.safety.check_follow("Roof") }).await
    }
    async fn start_dome(&self, c: &FollowCheck) -> Result<SafetyState, DeviceError> {
        operator::run(person("Sam"), async {
            self.safety.follow(&c.dome, &c.confirmation)
        })
        .await
    }
    async fn follow_mount(&self) {
        let c = self.ready_to_follow().await.unwrap();
        self.start_dome(&c).await.unwrap();
        let d = self.phase(Phase::Following).await;
        assert_eq!(d.slaved, Some(true));
    }
    async fn end_dome(&self) -> Result<SafetyState, DeviceError> {
        operator::run(person("Sam"), async { self.safety.end_follow("Roof") }).await
    }
    async fn clear_dome(&self) -> Result<SafetyState, DeviceError> {
        operator::run(person("Sam"), async {
            self.safety.clear_follow("Roof").await
        })
        .await
    }
}

#[tokio::test]
async fn leave_unsupported_roll_off_and_externally_controlled_roofs_alone() {
    for (on, supports, active) in [
        (false, true, false),
        (true, false, false),
        (true, true, true),
    ] {
        let b = setup(on, supports, active).await;
        assert!(b.ready_to_follow().await.is_err());
        assert!(b.end_dome().await.is_err());
        assert!(b.clear_dome().await.is_err());
        b.safety.stop_and_confirm().await.unwrap();
        if !on {
            assert_eq!(b.server.times("GET canslave"), 0);
        }
        if !supports {
            assert_eq!(b.server.times("GET slaved"), 0);
        }
        assert!(b.server.sky().changes.is_empty());
        assert_eq!(b.server.times("PUT abortslew"), 0);
        b.safety.close();
    }
}

#[tokio::test]
async fn attended_once_then_read_back_and_end_without_touching_the_shutter() {
    let b = setup(true, true, false).await;
    assert!(b.safety.check_follow("Roof").is_err());
    let c = b.ready_to_follow().await.unwrap();
    assert_eq!(c.weather, ["Weather"]);
    assert_eq!(c.mount, "mount");
    assert!(
        operator::run(person("Other"), async {
            b.safety.follow("Roof", &c.confirmation)
        })
        .await
        .is_err()
    );
    b.start_dome(&c).await.unwrap();
    b.phase(Phase::Following).await;
    assert!(b.start_dome(&c).await.is_err());
    assert!(b.safety.check_dome_idle().is_err());
    assert!(b.safety.set(b.safety.settings()).is_err());
    b.server.sky().slewing = true;
    b.until("following a turn", |s| {
        s.sources[1].dome.as_ref().unwrap().moving == Some(true)
    })
    .await;
    b.server.sky().slewing = false;
    let ending = b.end_dome().await.unwrap();
    assert!(matches!(ending.verdict, SafetyVerdict::Safe {}));
    b.phase(Phase::Off).await;
    assert!(b.safety.check_dome_idle().is_ok());
    assert_eq!(b.server.sky().changes, [true, false]);
    for req in ["PUT openshutter", "PUT closeshutter", "PUT abortslew"] {
        assert_eq!(b.server.times(req), 0, "{req}");
    }
    let entries = b.rig.journal().recent_of("dome_follow", 10).unwrap();
    assert_eq!(entries.len(), 4);
    assert!(entries.iter().all(|e|matches!(&e.record,JournalRecord::DomeFollow{actor,..} if actor.account.as_deref()==Some("Sam"))));
    b.safety.close();
}

#[tokio::test]
async fn changes_and_stop_withdraw_a_pending_decision() {
    let b = setup(true, true, false).await;
    let c = b.ready_to_follow().await.unwrap();
    b.safety.stop();
    assert!(b.start_dome(&c).await.is_err());
    let c = b.ready_to_follow().await.unwrap();
    b.server.sky().safe = false;
    b.until_done().await;
    b.server.sky().safe = true;
    b.until_safe().await;
    assert!(b.start_dome(&c).await.is_err());
    b.safety.set_real_mount(false);
    assert!(b.ready_to_follow().await.is_err());
    b.safety.set_real_mount(true);
    let c = b.ready_to_follow().await.unwrap();
    b.server.sky().slaved = true;
    let _ = b.start_dome(&c).await;
    b.phase(Phase::Unconfirmed).await;
    assert!(b.server.sky().changes.is_empty());
    b.safety.close();
}

#[tokio::test]
async fn acknowledged_but_ignored_enable_is_never_replayed() {
    let b = setup(true, true, false).await;
    b.server.sky().ignores_follow = true;
    b.start_dome(&b.ready_to_follow().await.unwrap())
        .await
        .unwrap();
    b.phase(Phase::Interrupted).await;
    assert!(b.safety.check_dome_idle().is_err());
    assert_eq!(b.server.sky().changes, [true]);
    b.clear_dome().await.unwrap();
    b.phase(Phase::Off).await;
    assert!(b.safety.check_dome_idle().is_ok());
    b.safety.close();
}

#[tokio::test]
async fn interrupted_ownership_is_durable_and_a_restart_never_writes_to_the_controller() {
    let b = setup(true, true, false).await;
    b.follow_mount().await;
    let settings = b.safety.settings();
    // Construct a new supervisor from the same journal, as after a crash.
    // No command to end the original supervisor yet.
    let next = Safety::new(b.rig.clone());
    next.set_real_mount(true);
    next.begin();
    // A new controller under the old label cannot confirm the stop.
    let mut replacement = settings.clone();
    replacement.sources[1].device += 1;
    assert!(next.set(replacement).is_err());
    let mut disabled = settings.clone();
    disabled.sources[1].follows = false;
    assert!(next.set(disabled).is_err());
    next.set(settings).unwrap();
    assert!(next.check_dome_idle().is_err());
    tokio::time::sleep(Duration::from_millis(600)).await;
    let state = next.state();
    assert!(matches!(state.verdict, SafetyVerdict::Unsafe { .. }));
    assert_eq!(
        state.sources[1].dome.as_ref().unwrap().phase,
        Phase::Unconfirmed
    );
    assert!(
        operator::run(person("Sam"), async { next.clear_follow("Roof").await })
            .await
            .is_err()
    );
    assert_eq!(b.server.sky().changes, [true]);
    next.close();
    b.safety.close();
    b.safety.finish_opening().await;
    assert_eq!(b.server.sky().changes, [true, false]);
}

#[tokio::test]
async fn weather_loss_or_stop_ends_following_but_never_halts_a_protective_shutter_close() {
    for action in ["rain", "shutter", "stop"] {
        let b = setup(true, true, false).await;
        b.follow_mount().await;
        match action {
            "rain" => b.server.sky().safe = false,
            "shutter" => b.server.sky().shutter = 3,
            _ => b.safety.stop_and_confirm().await.unwrap(),
        }
        b.phase(Phase::Interrupted).await;
        assert_eq!(b.server.sky().changes, [true, false]);
        assert_eq!(b.server.times("PUT abortslew"), 0);
        assert_eq!(b.server.times("PUT openshutter"), 0);
        assert!(
            b.tell(DeviceCommand::Tracking { enabled: true })
                .await
                .is_err()
        );
        b.server.sky().shutter = 0;
        b.server.sky().safe = true;
        b.clear_dome().await.unwrap();
        b.until_safe().await;
        b.safety.close();
    }
}

#[tokio::test]
async fn lost_enable_reply_ends_the_session_and_never_retries_enable() {
    let b = setup(true, true, false).await;
    b.server.sky().follow_reply = Mood::Status(503);
    b.start_dome(&b.ready_to_follow().await.unwrap())
        .await
        .unwrap();
    b.phase(Phase::Interrupted).await;
    assert_eq!(b.server.sky().changes, [true, false]);
    assert!(!b.server.sky().slaved);
    assert!(b.ready_to_follow().await.is_err());
    b.clear_dome().await.unwrap();
    b.safety.close();
}

#[tokio::test]
async fn missing_dome_readback_holds_until_it_returns_without_blocking_weather() {
    let b = setup(true, true, false).await;
    b.follow_mount().await;
    let before = b.server.times("GET issafe");
    b.server.sky().follow_read = Mood::Status(503);
    b.phase(Phase::Unconfirmed).await;
    assert!(b.server.times("GET issafe") > before);
    assert!(b.clear_dome().await.is_err());
    assert_eq!(b.server.sky().changes, [true, false]);
    b.server.sky().follow_read = Mood::Well;
    b.phase(Phase::Interrupted).await;
    b.clear_dome().await.unwrap();
    b.phase(Phase::Off).await;
    b.safety.close();
}

#[tokio::test]
async fn a_hand_controller_ending_following_holds_work_without_a_spurious_write() {
    let b = setup(true, true, false).await;
    b.follow_mount().await;
    b.server.sky().slaved = false;
    b.phase(Phase::Interrupted).await;
    assert_eq!(b.server.sky().changes, [true]);
    assert!(b.ready_to_follow().await.is_err());
    b.clear_dome().await.unwrap();
    b.safety.close();
}

#[tokio::test]
async fn abort_without_confirmation_reports_that_the_dome_may_still_be_active() {
    let b = setup(true, true, false).await;
    b.follow_mount().await;
    b.server.sky().ignores_follow = true;
    assert!(b.safety.stop_and_confirm().await.is_err());
    b.phase(Phase::Unconfirmed).await;
    assert_eq!(b.server.sky().changes, [true, false]);
    assert!(b.clear_dome().await.is_err());
    b.server.sky().slaved = false;
    b.phase(Phase::Interrupted).await;
    b.clear_dome().await.unwrap();
    b.safety.close();
}

#[tokio::test]
async fn verify_stop_takes_a_new_reading_even_if_the_cached_one_was_idle() {
    let b = setup(true, true, false).await;
    b.follow_mount().await;
    b.server.sky().slaved = false;
    b.phase(Phase::Interrupted).await;
    // The controller changes its mind between the screen refresh and the click.
    b.server.sky().slaved = true;
    assert!(b.clear_dome().await.is_err());
    b.phase(Phase::Unconfirmed).await;
    assert!(b.safety.check_dome_idle().is_err());
    b.server.sky().slaved = false;
    b.phase(Phase::Interrupted).await;
    let before = b.server.times("GET slaved");
    b.clear_dome().await.unwrap();
    assert!(b.server.times("GET slaved") > before);
    assert_eq!(b.server.sky().changes, [true]);
    assert!(b.safety.check_dome_idle().is_ok());
    b.safety.close();
}

#[tokio::test]
async fn lost_connection_even_with_plausible_readings_ends_following() {
    let b = setup(true, true, false).await;
    b.follow_mount().await;
    b.server.sky().connected = false;
    b.phase(Phase::Unconfirmed).await;
    assert_eq!(b.server.sky().changes, [true, false]);
    assert!(b.clear_dome().await.is_err());
    b.server.sky().connected = true;
    b.phase(Phase::Interrupted).await;
    b.clear_dome().await.unwrap();
    b.safety.close();
}
