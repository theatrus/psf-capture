//! Only the loopback Alpaca simulator ever receives a shutter command.
use super::*;
use capture_device::operator;

const OPEN: &str = "PUT openshutter";
const HALT: &str = "PUT abortslew";

fn console(account: &str) -> CommandActor {
    CommandActor {
        source: CommandSource::Console,
        account: Some(account.into()),
        token_label: None,
    }
}

async fn bench(response: SafetyResponse) -> Bench {
    let mut parked = standing();
    (parked.parked, parked.tracking) = (true, false);
    let bench = Bench::with(parked, false, |server| {
        server.sky().shutter = 1;
        let mut roof = server.roof();
        roof.opens = true;
        settings([server.source(SafetyKind::Monitor, response), roof])
    })
    .await;
    bench
        .until("safe weather, closed roof", |s| {
            !s.acting
                && s.sources[0].phase == SafetyPhase::Safe
                && s.sources[1].phase == SafetyPhase::Unsafe
        })
        .await;
    bench
}

impl Bench {
    async fn check(&self) -> Result<RoofCheck, DeviceError> {
        operator::run(console("Pat"), async { self.safety.check_roof("Roof") }).await
    }

    async fn confirm(&self, check: &RoofCheck) -> Result<SafetyState, DeviceError> {
        operator::run(console("Pat"), async {
            self.safety.open_roof(&check.roof, &check.confirmation)
        })
        .await
    }

    async fn opening(&self) -> RoofCheck {
        let check = self.check().await.unwrap();
        let state = self.confirm(&check).await.unwrap();
        assert_eq!(state.step, Some(SafetyStep::Opening));
        assert!(state.acting && state.blocked.is_some());
        assert!(self.safety.emergency().at_once);
        check
    }

    async fn moving(&self) {
        self.until("command sent", |_| self.server.times(OPEN) == 1)
            .await;
    }

    async fn checked(&self) -> SafetyState {
        self.until("opening finished", |s| !s.acting).await
    }
}

#[tokio::test]
async fn an_open_reply_is_not_an_open_shutter_and_is_never_replayed() {
    let b = bench(SafetyResponse::Close).await;
    b.server.sky().open_reply = Mood::Status(503);
    let check = b.opening().await;
    assert_eq!(check.weather, ["Weather"]);
    assert_eq!(check.parked, ["mount"]);
    assert!(b.check().await.is_err());
    assert!(b.confirm(&check).await.is_err());
    assert!(b.safety.set(b.safety.settings()).is_err());
    assert!(
        b.safety
            .answer_for(&SafetyOverride {
                source: "Weather".into(),
                minutes: 1.
            })
            .is_err()
    );
    assert!(b.rig.begin_setup().is_err());
    assert!(b.tell(DeviceCommand::Unpark {}).await.is_err());
    b.moving().await;
    let state = b.checked().await;
    assert_eq!(state.trouble, None);
    b.until_safe().await;
    assert_eq!(b.server.times(OPEN), 1);
    assert_eq!(b.server.times(HALT), 0);
    assert_eq!(b.server.sky().shutter, 0);
    assert!(!b.safety.emergency().at_once);
    assert!(b.confirm(&check).await.is_err());
    assert!(b.rig.begin_setup().is_ok());
    let story = b.story();
    let start = story
        .iter()
        .position(|r| {
            matches!(r, JournalRecord::RoofOpening {actor, ..}
        if actor == &console("Pat"))
        })
        .unwrap();
    let done = story
        .iter()
        .position(|r| matches!(r, JournalRecord::RoofChecked { problem: None, .. }))
        .unwrap();
    assert!(start < done);
    assert!(!format!("{story:?}").contains(&check.confirmation));
}

#[tokio::test]
async fn the_decision_belongs_to_one_operator_and_one_setup() {
    let b = bench(SafetyResponse::Hold).await;
    assert!(b.safety.check_roof("Roof").is_err());
    let check = b.check().await.unwrap();
    assert!(
        operator::run(console("Lee"), async {
            b.safety.open_roof("Roof", &check.confirmation)
        })
        .await
        .is_err()
    );
    b.safety.stop();
    assert!(b.confirm(&check).await.is_err());
    let check = b.check().await.unwrap();
    let mut settings = b.safety.settings();
    settings.sources[1].device = 7;
    b.safety.set(settings.clone()).unwrap();
    assert!(b.confirm(&check).await.is_err());
    settings.sources[1].opens = false;
    b.safety.set(settings).unwrap();
    b.until_shut().await;
    assert!(b.check().await.is_err());
    assert_eq!(b.server.times(OPEN), 0);
}

#[tokio::test]
async fn permission_is_lost_on_an_override_or_a_brief_weather_change() {
    let b = bench(SafetyResponse::Hold).await;
    let check = b.check().await.unwrap();
    b.server.sky().safe = false;
    b.until("weather", |s| !s.sources[0].permits).await;
    b.server.sky().safe = true;
    b.until("weather clear", |s| s.sources[0].permits).await;
    assert!(b.confirm(&check).await.is_err());
    let permit = b.check().await.unwrap();
    let mut answer = SafetyOverride {
        source: "Weather".into(),
        minutes: 1.,
    };
    b.safety.answer_for(&answer).unwrap();
    answer.minutes = 0.;
    b.safety.answer_for(&answer).unwrap();
    assert!(b.confirm(&permit).await.is_err());
    b.safety.set_real_mount(false);
    assert!(b.check().await.is_err());
    b.safety.set_real_mount(true);
    b.pushed.store(true, Ordering::SeqCst);
    b.mount(|m| m.slewing).await;
    assert!(b.check().await.is_err());
    assert_eq!(b.server.times(OPEN), 0);
}

#[tokio::test]
async fn stop_before_dispatch_sends_no_motion_commands() {
    let b = bench(SafetyResponse::Hold).await;
    let check = b.opening().await;
    b.safety.stop();
    assert!(b.checked().await.trouble.is_some());
    assert_eq!(b.server.times(OPEN), 0);
    assert_eq!(b.server.times(HALT), 0);
    assert!(b.confirm(&check).await.is_err());
}

#[tokio::test]
async fn stop_interrupts_a_slow_driver_and_releases_the_rig() {
    let b = bench(SafetyResponse::Hold).await;
    b.server.sky().open_reply = Mood::Slow(Duration::from_secs(30));
    b.server.sky().opens = Some(Duration::from_secs(60));
    b.opening().await;
    b.moving().await;
    let interrupted = b.safety.stop_and_confirm();
    let state = tokio::time::timeout(Duration::from_secs(4), b.checked())
        .await
        .unwrap();
    assert!(state.trouble.unwrap().contains("Stop unconfirmed"));
    assert!(
        interrupted
            .await
            .unwrap_err()
            .contains("may still be moving")
    );
    assert_eq!(b.server.times(OPEN), 1);
    assert_eq!(b.server.times(HALT), 1);
    assert!(b.rig.begin_setup().is_ok());
}

#[tokio::test]
async fn even_a_weather_hold_stops_the_shutter() {
    let b = bench(SafetyResponse::Hold).await;
    b.server.sky().opens = Some(Duration::from_secs(60));
    b.opening().await;
    b.moving().await;
    b.server.sky().safe = false;
    assert!(b.checked().await.trouble.is_some());
    assert_eq!(b.server.times(OPEN), 1);
    assert_eq!(b.server.times(HALT), 1);
    assert_eq!(b.server.times(CLOSE), 0);
}

#[tokio::test]
async fn renewed_rain_reissues_a_protective_close_after_a_closed_night() {
    let b = bench(SafetyResponse::Close).await;
    b.server.sky().safe = false;
    b.until("first weather response", |s| {
        !s.sources[0].permits && !s.acting
    })
    .await;
    b.server.sky().safe = true;
    b.until("safe again", |s| s.sources[0].permits).await;
    b.server.sky().opens = Some(Duration::from_secs(60));
    b.opening().await;
    b.moving().await;
    b.server.sky().safe = false;
    b.until("protected", |s| b.server.times(CLOSE) >= 1 && !s.acting)
        .await;
    assert_eq!(b.server.times(OPEN), 1);
    assert_eq!(b.server.times(HALT), 1);
    assert_eq!(b.server.sky().shutter, 1);
}

#[tokio::test]
async fn an_independent_close_is_left_alone() {
    let b = bench(SafetyResponse::Close).await;
    b.server.sky().opens = Some(Duration::from_secs(60));
    b.opening().await;
    b.moving().await;
    {
        let mut sky = b.server.sky();
        sky.opening = None;
        sky.shutter = 3;
    }
    assert!(b.checked().await.trouble.is_some());
    assert_eq!(b.server.times(OPEN), 1);
    assert_eq!(b.server.times(HALT), 0);
    assert_eq!(b.server.times(CLOSE), 0);
}

#[tokio::test]
async fn an_unmoving_shutter_times_out_and_never_retries() {
    let b = bench(SafetyResponse::Stop).await;
    b.server.sky().opens = None;
    b.opening().await;
    assert!(b.checked().await.trouble.unwrap().contains("stayed closed"));
    assert_eq!(b.server.times(OPEN), 1);
    assert_eq!(b.server.times(HALT), 1);
}

#[tokio::test]
async fn a_moving_mount_stops_the_shutter_and_the_mount() {
    let b = bench(SafetyResponse::Hold).await;
    b.server.sky().opens = Some(Duration::from_secs(60));
    b.opening().await;
    b.moving().await;
    b.pushed.store(true, Ordering::SeqCst);
    assert!(b.checked().await.trouble.is_some());
    assert_eq!(b.server.times(HALT), 1);
    assert!(b.told(&DeviceCommand::Abort {}) > 0);
}

#[tokio::test]
async fn stopping_the_daemon_halts_the_shutter_before_leaving() {
    let b = bench(SafetyResponse::Hold).await;
    b.server.sky().opens = Some(Duration::from_secs(60));
    b.opening().await;
    b.moving().await;
    b.safety.close();
    tokio::time::timeout(Duration::from_secs(5), b.safety.finish_opening())
        .await
        .unwrap();
    assert_eq!(b.server.times(HALT), 1);
    assert!(b.check().await.is_err());
}

#[tokio::test]
async fn no_monitor_override_or_lost_reading_cannot_clear_a_roof() {
    let b = bench(SafetyResponse::Hold).await;
    let mut settings = b.safety.settings();
    settings.sources[0].enabled = false;
    b.safety.set(settings.clone()).unwrap();
    assert!(b.check().await.is_err());
    settings.sources[0].enabled = true;
    b.safety.set(settings).unwrap();
    b.until("monitor", |s| s.sources[0].permits).await;
    b.safety
        .answer_for(&SafetyOverride {
            source: "Roof".into(),
            minutes: 1.,
        })
        .unwrap();
    assert!(b.check().await.is_err());
    b.safety
        .answer_for(&SafetyOverride {
            source: "Roof".into(),
            minutes: 0.,
        })
        .unwrap();
    b.until_shut().await;
    let check = b.check().await.unwrap();
    b.server.sky().mood = Mood::Status(503);
    b.until("missed check", |s| s.sources[0].failed_checks > 0)
        .await;
    assert!(b.confirm(&check).await.is_err());
    assert!(b.check().await.is_err());
    assert_eq!(b.server.times(OPEN), 0);
}

#[tokio::test]
async fn a_turning_dome_cannot_be_told_to_open() {
    let b = bench(SafetyResponse::Hold).await;
    b.server.sky().slewing = true;
    b.opening().await;
    assert!(b.checked().await.trouble.unwrap().contains("dome"));
    assert_eq!(b.server.times(OPEN), 0);
    assert_eq!(b.server.times(HALT), 0);
}
