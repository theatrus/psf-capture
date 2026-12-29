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
    bench.until(|run| waits_for(run, "any more")).await;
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
