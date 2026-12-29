//! Plans on a rig whose weather and roof are watched.

#[path = "../../capture-safety/tests/fake/mod.rs"]
mod alpaca;
#[allow(dead_code)]
mod bench;
mod fake;

use alpaca::{Server, settings};
use bench::{ATTENDED, Bench, all_night, goals, until_dawn};
use capture_types::*;
use fake::Goal;
use std::time::Duration;

/// Nobody stays with it.
const ALONE: PlanStart = PlanStart { attended: false };

/// Two long frames of one target.
fn long() -> Vec<Goal> {
    let mut one = goals().remove(0);
    one.seconds = 1.5;
    vec![one]
}

async fn watched(bench: &Bench, kinds: &[(SafetyKind, SafetyResponse)]) -> Server {
    let server = Server::start().await;
    let sources = kinds.iter().map(|&(kind, does)| server.source(kind, does));
    bench.safety.set(settings(sources)).unwrap();
    server
}

async fn weather(bench: &Bench, response: SafetyResponse) -> Server {
    watched(bench, &[(SafetyKind::Monitor, response)]).await
}

fn waits_for(run: &PlanRun, what: &str) -> bool {
    matches!(&run.stage, PlanStage::Waiting { reason, .. } if reason.contains(what))
}

fn exposes(run: &PlanRun) -> bool {
    let step = PlanStep::Exposing;
    run.stage == PlanStage::Working { step }
}

/// Whether all its frames are taken.
fn is_through(run: &PlanRun) -> bool {
    waits_for(run, "judge")
}

#[tokio::test(flavor = "multi_thread")]
async fn a_plan_needs_someone_or_something_to_watch() {
    let bench = Bench::new(all_night(), goals()).await;
    let refused = bench.director.start(ALONE).unwrap_err().to_string();
    assert!(refused.contains("Nothing watches"), "{refused}");
    // the roof may well be shut as it is started
    let server = watched(&bench, &[(SafetyKind::Roof, SafetyResponse::Stop)]).await;
    server.sky().shutter = 1;
    bench.director.start(ALONE).unwrap();
    bench.until(|run| waits_for(run, "It is closed")).await;
    assert!(bench.mount().parked);
    server.sky().shutter = 0;
    let run = bench.until(is_through).await;
    assert_eq!(run.taken, 3);

    // without it, nobody knows any more
    bench.safety.set(SafetySettings::default()).unwrap();
    // This must wake on the safety change, before the next 60 s plan poll.
    tokio::time::timeout(
        Duration::from_secs(10),
        bench.until(|run| waits_for(run, "any more")),
    )
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_manual_pause_does_not_suspend_weather_protection() {
    let bench = Bench::new(all_night(), long()).await;
    let server = weather(&bench, SafetyResponse::Park).await;
    bench.director.start(ALONE).unwrap();
    bench.until(exposes).await;
    bench.director.pause().unwrap();
    let run = bench
        .until(|r| matches!(r.stage, PlanStage::Paused { .. }))
        .await;
    assert_eq!(run.taken, 1);
    let hold = bench.director.hold_automation(false).unwrap();
    server.sky().safe = false;
    tokio::time::timeout(Duration::from_secs(20), async {
        while !bench.mount().parked {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .unwrap();
    assert!(bench.director.resume().is_err());
    bench.director.release_automation(hold.since_ms).unwrap();
    assert!(bench.director.resume().is_err());
    assert!(matches!(
        bench.run().unwrap().stage,
        PlanStage::Paused { .. }
    ));
    bench.director.stop().unwrap();
    bench.until(|run| run.stage.ended()).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn it_waits_for_the_weather_and_goes_on() {
    let bench = Bench::new(all_night(), long()).await;
    let server = weather(&bench, SafetyResponse::Park).await;
    bench.director.start(ALONE).unwrap();
    bench.until(exposes).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    server.sky().safe = false;
    bench
        .until(|run| waits_for(run, "It says it is not safe"))
        .await;
    alpaca::at_rest(&bench.safety).await;
    assert!(bench.mount().parked);
    // as it was given up, it does not count
    assert_eq!(bench.run().unwrap().taken, 0);

    server.sky().safe = true;
    let run = bench.until(is_through).await;
    assert_eq!(run.taken, 2);
    let story = bench.story();
    let parked = |r: &&JournalRecord| {
        let good = (SafetyAction::Parked, &None);
        matches!(r, JournalRecord::SafetyActed { action, problem, .. } if (*action, problem) == good)
    };
    assert_eq!(story.iter().filter(parked).count(), 1);
    let ends = |r: &JournalRecord| matches!(r, JournalRecord::PlanEnded { .. });
    assert!(!story.iter().any(ends), "{story:#?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_frame_under_way_may_end() {
    let bench = Bench::new(all_night(), long()).await;
    let server = weather(&bench, SafetyResponse::Hold).await;
    bench.director.start(ALONE).unwrap();
    bench.until(exposes).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    server.sky().safe = false;
    let run = bench.until(|run| waits_for(run, "not safe")).await;
    assert_eq!(run.taken, 1);
    assert_eq!(bench.safety.acts(), 0);
    // it need not follow the sky meanwhile
    assert!(!bench.mount().tracking && !bench.mount().parked);
    server.sky().safe = true;
    assert_eq!(bench.until(is_through).await.taken, 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_person_can_still_stop_it() {
    let bench = Bench::new(all_night(), long()).await;
    let server = weather(&bench, SafetyResponse::Stop).await;
    bench.director.start(ALONE).unwrap();
    bench.until(exposes).await;
    server.sky().safe = false;
    bench.until(|run| waits_for(run, "not safe")).await;
    let camera = bench.rig.get("camera").unwrap();
    camera.command(DeviceCommand::Abort {}).await.unwrap();
    let run = bench.until(|run| run.stage.ended()).await;
    assert!(matches!(run.stage, PlanStage::Stopped { .. }));
    server.sky().safe = true;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(bench.run().unwrap().stage.ended());
}

#[tokio::test(flavor = "multi_thread")]
async fn dawn_comes_under_a_shut_roof() {
    let bench = Bench::new(until_dawn(8_000), long()).await;
    let roof = (SafetyKind::Roof, SafetyResponse::Stop);
    let server = watched(&bench, &[roof]).await;
    bench.director.start(ALONE).unwrap();
    bench.until(|run| run.taken > 0).await;
    server.sky().shutter = 3;
    let run = bench.until(|run| run.stage.ended()).await;
    assert!(matches!(run.stage, PlanStage::Done { .. }), "{run:?}");
    // it would have hit the roof on its way
    let mount = bench.mount();
    assert!(!mount.parked && !mount.tracking);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_roof_closes_at_dawn() {
    let bench = Bench::new(until_dawn(8_000), long()).await;
    let server = Server::start().await;
    let roof = SafetySource {
        simulated: true,
        ..server.roof()
    };
    bench.safety.set(settings([roof])).unwrap();
    bench.director.start(ALONE).unwrap();
    bench.until(|run| run.taken > 0).await;
    assert_eq!(server.times("PUT closeshutter"), 0);
    bench.until(|run| run.stage.ended()).await;
    assert!(bench.mount().parked);
    let shut = async {
        while server.sky().shutter != 1 || bench.safety.state().acting {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    let shut = tokio::time::timeout(Duration::from_secs(20), shut).await;
    shut.expect("it closes");
    let dawn = |r: &JournalRecord| {
        let good = (SafetyAction::Closed, SafetyCause::Dawn, &None);
        matches!(r, JournalRecord::SafetyActed { action, cause, problem, .. }
            if (*action, *cause, problem) == good)
    };
    // the last record may only just be on its way
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(bench.story().iter().any(dawn), "{:#?}", bench.story());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_daemon_that_comes_back_looks_first() {
    let mut bench = Bench::new(all_night(), long()).await;
    let server = weather(&bench, SafetyResponse::Park).await;
    bench.director.start(ALONE).unwrap();
    bench.until(|run| run.taken == 1).await;
    server.sky().safe = false;
    bench.until(|run| waits_for(run, "not safe")).await;
    bench.restart(all_night()).await;
    bench.until(|run| waits_for(run, "not safe")).await;
    server.sky().safe = true;
    assert_eq!(bench.until(is_through).await.taken, 2);

    // a plan that nobody and nothing watches does not go on either
    bench.director.stop().unwrap();
    bench.until(|run| run.stage.ended()).await;
    bench.safety.set(SafetySettings::default()).unwrap();
    bench.director.start(ATTENDED).unwrap();
    bench.until(is_through).await;
    let alone = |kept: &mut serde_json::Value| kept["running"]["attended"] = false.into();
    bench.restart_with(all_night(), alone).await;
    bench.until(|run| waits_for(run, "any more")).await;
}

fn schedule(b: &Bench, action: NightlyAction) -> Option<Nightly> {
    let id = b.director.state().nightly.map(|s| s.id);
    b.director
        .nightly(NightlyCommand { action, id })
        .unwrap()
        .nightly
}

fn observing_window(length_ms: u64) -> capture_director::Timing {
    let mut timing = until_dawn(length_ms + 3500);
    timing.night.as_mut().unwrap().0 = capture_device::frame::now_ms() + 3500;
    timing
}

fn located() -> MountState {
    MountState {
        position_state: PositionState::Known,
        ..bench::MOUNT
    }
}

async fn schedule_until(b: &Bench, check: impl Fn(&Nightly) -> bool) {
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            if b.director.state().nightly.is_some_and(|s| check(&s)) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or_else(|_| {
        panic!(
            "Missed schedule state: {:?}, run: {:?}",
            b.director.state().nightly,
            b.run()
        )
    });
}

#[tokio::test(flavor = "multi_thread")]
async fn nightly_starts_after_dusk_only_once_even_if_the_daemon_restarts() {
    let timing = observing_window(12000);
    let (dusk, dawn) = timing.night.unwrap();
    let mut b = Bench::with(located(), timing.clone(), goals()).await;
    assert!(b.director.state().nightly.is_none());
    let enable = NightlyCommand {
        action: NightlyAction::Enable,
        id: None,
    };
    assert!(
        b.director
            .nightly(enable.clone())
            .unwrap_err()
            .to_string()
            .contains("monitor")
    );
    let _weather = weather(&b, SafetyResponse::Park).await;
    let armed = b.director.nightly(enable.clone()).unwrap().nightly.unwrap();
    assert_eq!(armed.next_start_ms, Some(dusk));
    assert!(b.director.nightly(enable).is_err());
    assert!(b.run().is_none());
    b.restart(timing.clone()).await;
    assert_eq!(b.director.state().nightly, Some(armed));
    schedule_until(&b, |s| s.last_start_ms.is_some()).await;
    let run = b.until(is_through).await;
    assert!(run.started_at_ms >= dusk);
    assert_eq!(run.taken, 3);
    let later = b.director.state().nightly.unwrap();
    assert!(later.next_start_ms.unwrap() >= dawn);
    assert_eq!(later.last_start_ms, Some(run.started_at_ms));
    b.emptied().await;
    b.restart(timing.clone()).await;
    let done = b.until(|r| r.stage.ended()).await;
    assert!(matches!(done.stage, PlanStage::Done { .. }), "{done:?}");
    assert!(b.mount().parked);
    assert_eq!(done.taken, 3);
    assert_eq!(done.started_at_ms, run.started_at_ms);
    assert_eq!(b.director.state().nightly, Some(later));
    assert_eq!(
        b.story()
            .iter()
            .filter(|e| matches!(e, JournalRecord::PlanStarted {}))
            .count(),
        1
    );
}

async fn blocked_on(b: &Bench, why: &str) {
    schedule_until(b, |s| {
        s.reason.as_ref().is_some_and(|reason| reason.contains(why))
    })
    .await;
    assert!(b.mount().parked);
    assert!(b.run().is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn nightly_rechecks_the_coordinator_clock_weather_hold_and_ownership() {
    let b = Bench::with(located(), observing_window(60_000), long()).await;
    let _server = weather(&b, SafetyResponse::Park).await;
    let source = b.safety.settings().sources[0].name.clone();
    let answer = |minutes| {
        b.safety
            .answer_for(&SafetyOverride {
                source: source.clone(),
                minutes,
            })
            .unwrap()
    };
    answer(5.);
    b.guard.said().down = true;
    schedule(&b, NightlyAction::Enable);
    blocked_on(&b, "PSF Guard").await;
    {
        let mut guard = b.guard.said();
        guard.down = false;
        guard.skew_ms = -120_000;
    }
    blocked_on(&b, "Clock").await;
    b.guard.said().skew_ms = 0;
    blocked_on(&b, &source).await;
    let hold = b.director.hold_automation(false).unwrap();
    answer(0.);
    blocked_on(&b, "hold").await;
    let device = DeviceId::new("camera");
    let actor = CommandActor {
        source: CommandSource::Console,
        account: Some("Observer".into()),
        token_label: None,
    };
    let reservation = capture_device::operator::run(actor.clone(), async {
        b.director.reserve_device(ReserveDevice {
            device: device.clone(),
            seconds: 120,
            reason: None,
        })
    })
    .await
    .unwrap();
    b.director.release_automation(hold.since_ms).unwrap();
    blocked_on(&b, "camera").await;
    capture_device::operator::run(actor, async {
        b.rig.release_device(&ReleaseDevice {
            device,
            id: reservation.id,
        })
    })
    .await
    .unwrap();
    schedule_until(&b, |s| s.last_start_ms.is_some()).await;
    b.until(exposes).await;
    schedule(&b, NightlyAction::Suspend);
    assert!(!b.run().unwrap().stage.ended());
    b.director.stop().unwrap();
    b.until(|run| run.stage.ended()).await;
    assert!(schedule(&b, NightlyAction::Cancel).is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn nightly_manual_start_claims_the_window_and_stop_survives_reboot() {
    let timing = observing_window(60_000);
    let mut b = Bench::with(located(), timing.clone(), goals()).await;
    let _server = weather(&b, SafetyResponse::Park).await;
    let armed = schedule(&b, NightlyAction::Enable).unwrap();
    let paused = schedule(&b, NightlyAction::Suspend).unwrap();
    assert!(paused.suspended && paused.next_start_ms.is_none());
    assert!(
        b.director
            .nightly(NightlyCommand {
                action: NightlyAction::Resume,
                id: Some(armed.id)
            })
            .is_err()
    );
    schedule(&b, NightlyAction::Resume);
    let state = b.director.start(ATTENDED).unwrap();
    let later = state.nightly.unwrap().next_start_ms.unwrap();
    assert!(later >= timing.night.unwrap().1);
    b.director.stop().unwrap();
    b.until(|run| run.stage.ended()).await;
    b.restart(timing.clone()).await;
    tokio::time::sleep(Duration::from_millis(4000)).await;
    assert!(b.run().is_none());
    assert_eq!(
        b.director.state().nightly.unwrap().next_start_ms,
        Some(later)
    );
    b.director.stop_nights().unwrap();
    b.restart(timing).await;
    assert!(b.director.state().nightly.unwrap().suspended);
    assert!(b.run().is_none());
    b.director.unpair().await.unwrap();
    assert!(b.director.state().nightly.is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn nightly_holds_for_an_expired_assignment_and_an_unconfirmed_mount() {
    let b = Bench::new(observing_window(60_000), goals()).await;
    let _server = weather(&b, SafetyResponse::Park).await;
    {
        let mut guard = b.guard.said();
        let old = capture_device::frame::now_ms() - 2 * 86_400_000;
        guard.windows.insert("first", (old, old + 3_600_000));
        guard.revision += 1;
    }
    schedule(&b, NightlyAction::Enable);
    blocked_on(&b, "valid Guard plan").await;
    {
        let mut guard = b.guard.said();
        guard.windows.clear();
        guard.revision += 1;
    }
    blocked_on(&b, "mount position").await;
    b.safety.set(SafetySettings::default()).unwrap();
    schedule_until(&b, |s| s.suspended).await;
    assert!(b.mount().parked);
    assert!(b.run().is_none());
}
