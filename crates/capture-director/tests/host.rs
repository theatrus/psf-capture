//! PSF Capture's equivalents of the Director plugin's 13 host cases.
//! See docs/director-matrix.md for the contract and reproducible evidence.
#[path = "../../capture-safety/tests/fake/mod.rs"]
mod alpaca;
#[allow(dead_code)]
mod bench;
mod fake;

use bench::{ATTENDED, Bench, all_night, goals, until_dawn};
use capture_types::*;
use serde_json::json;
use std::ops::{Deref, DerefMut};
use std::sync::atomic::Ordering;
use std::time::Duration;

struct Case(&'static str, Bench);

impl Deref for Case {
    type Target = Bench;
    fn deref(&self) -> &Bench {
        &self.1
    }
}
impl DerefMut for Case {
    fn deref_mut(&mut self) -> &mut Bench {
        &mut self.1
    }
}

/// Only simulated equipment and fake service traffic. Never copy a
/// director.json or any coordinator credentials into a test artifact.
impl Drop for Case {
    fn drop(&mut self) {
        self.director.close();
        self.runs.close();
        self.safety.close();
        if let Some(folder) = std::env::var_os("PSF_MATRIX_OUT") {
            let folder = std::path::PathBuf::from(folder);
            let said = self.guard.said();
            let evidence = json!({
                "case":self.0, "passed":!std::thread::panicking(),
                "run":self.run(), "journal":self.story(),
                "events":said.events, "operations":said.operations, "handoff":said.back,
                "upload_attempts":said.posts,"retired":said.retired,
                "uploads":said.images.iter().map(|(name,bytes)|json!({"file":name,"bytes":bytes.len()})).collect::<Vec<_>>(),
                "mount":self.mount(),
            });
            let result = std::fs::create_dir_all(&folder).and_then(|_| {
                std::fs::write(
                    folder.join(format!("{}.json", self.0)),
                    evidence.to_string(),
                )
            });
            if let Err(e) = result {
                eprintln!("Failed to keep matrix evidence: {e}");
                if !std::thread::panicking() {
                    panic!("Missing evidence");
                }
            }
        }
        self.rig.shutdown(Duration::from_secs(5));
    }
}

fn frames(b: &Bench) -> Vec<String> {
    b.story()
        .into_iter()
        .filter_map(|record| match record {
            JournalRecord::PlanFrame { goal_id, .. } => Some(goal_id),
            _ => None,
        })
        .collect()
}

fn exposing(r: &PlanRun) -> bool {
    matches!(
        r.stage,
        PlanStage::Working {
            step: PlanStep::Exposing
        }
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn offline_native() {
    let mut b = Case(
        "offline-native",
        Bench::new(until_dawn(9_000), goals()).await,
    );
    b.director.start(ATTENDED).unwrap();
    b.until(exposing).await;
    b.guard.said().down = true;
    let done = b.until(|run| run.stage.ended()).await;
    assert_eq!(done.taken, 3, "{done:?}");
    assert!(b.mount().parked);
    assert!(b.guard.said().back.is_empty());
    b.restart(all_night()).await;
    assert!(
        b.director.start(ATTENDED).is_err(),
        "stale allocation restarted"
    );
    b.guard.said().down = false;
    b.director.refresh().await.unwrap();
    b.heard(|s| s.back == ["released"]).await;
    b.emptied().await;
    b.director.refresh().await.unwrap();
    let said = b.guard.said();
    assert_eq!(said.back, ["released"]);
    assert_eq!((said.saved("first"), said.saved("second")), (2, 1));
    assert_eq!(said.images.len(), 3);
    assert_eq!(frames(&b), ["first", "first", "second"]);
    assert!(b.mount().parked);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn deferred_checkin() {
    let mut b = Case("deferred-checkin", Bench::new(all_night(), goals()).await);
    b.director.start(ATTENDED).unwrap();
    b.until(exposing).await;
    b.guard.said().defer = true;
    b.until(|run| run.taken == 3).await;
    b.director.stop().unwrap();
    b.until(|r| r.stage.ended()).await;
    assert_eq!(b.guard.said().saved("first"), 0);
    // Only ledger check-ins are deferred here. A lost upload response
    // is exercised separately in plan.rs.
    b.emptied().await;
    b.restart(all_night()).await;
    b.guard.said().defer = false;
    b.director.refresh().await.unwrap();
    b.emptied().await;
    let events = b.guard.said().events.clone();
    b.director.refresh().await.unwrap();
    b.restart(all_night()).await;
    b.director.refresh().await.unwrap();
    let said = b.guard.said();
    assert_eq!(said.events, events);
    assert_eq!(said.posts.len(), 3);
    assert_eq!((said.saved("first"), said.saved("second")), (2, 1));
    assert_eq!(said.images.len(), 3);
    assert_eq!(frames(&b).len(), 3);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn priority_refresh() {
    let mut goals = goals();
    goals[0].seconds = 1.2;
    let b = Case("priority-refresh", Bench::new(all_night(), goals).await);
    b.director.start(ATTENDED).unwrap();
    b.until(exposing).await;
    b.guard.said().plan_anew(|goals| goals[1].priority = 100);
    b.director.refresh().await.unwrap();
    b.until(|run| run.taken == 3).await;
    b.heard(|s| s.saved("first") == 2 && s.saved("second") == 1 && s.images.len() == 3)
        .await;
    assert_eq!(frames(&b), ["first", "second", "first"]);
    b.director.stop().unwrap();
    b.until(|r| r.stage.ended()).await;
    assert_eq!(b.guard.said().back.len(), 1);
}

async fn interrupt(case: &'static str, source: SafetyKind, response: SafetyResponse) {
    let mut first = goals().remove(0);
    first.seconds = 1.8;
    first.requested = 1;
    let b = Case(case, Bench::new(all_night(), vec![first]).await);
    let server = alpaca::Server::start().await;
    b.safety
        .set(alpaca::settings([server.source(source, response)]))
        .unwrap();
    b.director.start(PlanStart { attended: false }).unwrap();
    b.light_in_progress(0).await;
    if source == SafetyKind::Roof {
        server.sky().shutter = 1;
    } else {
        server.sky().safe = false;
    }
    let held = b
        .until(|r| matches!(r.stage, PlanStage::Waiting { .. }))
        .await;
    alpaca::at_rest(&b.safety).await;
    assert_eq!(held.taken, 0);
    assert_eq!(b.mount().parked, response == SafetyResponse::Park);
    assert!(frames(&b).is_empty());
    assert!(b.guard.said().images.is_empty());
    server.sky().shutter = 0;
    server.sky().safe = true;
    b.until(|r| r.taken == 1).await;
    b.heard(|s| s.saved("first") == 1 && s.images.len() == 1)
        .await;
    b.director.stop().unwrap();
    b.until(|r| r.stage.ended()).await;
    assert_eq!(frames(&b), ["first"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unsafe_park() {
    interrupt("unsafe-park", SafetyKind::Monitor, SafetyResponse::Park).await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unsafe_stop() {
    interrupt("unsafe-stop", SafetyKind::Monitor, SafetyResponse::Stop).await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn enclosure() {
    interrupt("enclosure", SafetyKind::Roof, SafetyResponse::Stop).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn moon_wait() {
    let b = Case("moon-wait", Bench::new(all_night(), goals()).await);
    {
        let mut state = b.guard.said();
        state.moon = Some("first");
        state.revision += 1;
    }
    b.director.refresh().await.unwrap();
    b.director.start(ATTENDED).unwrap();
    let waiting = b
        .until(|r| r.taken > 0 && matches!(r.stage, PlanStage::Waiting { .. }))
        .await;
    assert!(
        matches!(&waiting.stage,PlanStage::Waiting{reason,..} if reason.contains("Moon")),
        "{waiting:?}"
    );
    assert!(b.mount().parked);
    assert_eq!(frames(&b), ["second"]);
    b.heard(|s| s.images.len() == 1 && s.saved("second") == 1)
        .await;
    b.director.stop().unwrap();
    b.until(|r| r.stage.ended()).await;
}

fn slow_retry() -> capture_director::Timing {
    let mut t = all_night();
    t.waits = vec![Duration::from_secs(5)];
    t
}

async fn no_capture(b: &Case) {
    let state = b
        .until(|r| {
            matches!(
                r.stage,
                PlanStage::Retrying { .. } | PlanStage::Paused { .. }
            ) || r.taken > 0
                || r.stage.ended()
        })
        .await;
    assert_eq!(state.taken, 0, "{state:?}");
    if !state.stage.ended() {
        b.director.stop().unwrap();
        b.until(|r| r.stage.ended()).await;
    }
    assert!(frames(b).is_empty());
    let said = b.guard.said();
    assert!(said.images.is_empty());
    assert_eq!(said.saved("first") + said.saved("second"), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn center_failure() {
    let b = Case("center-failure", Bench::new(slow_retry(), goals()).await);
    b.clouds.store(true, Ordering::SeqCst);
    b.director.start(ATTENDED).unwrap();
    no_capture(&b).await;
    assert!(b.story().iter().any(|r| matches!(r,JournalRecord::CenteringFinished{centering} if matches!(centering.stage,CenteringStage::Failed{..}))));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn focus_failure() {
    let b = Case(
        "focus-failure",
        Bench::session(bench::MOUNT, slow_retry(), goals(), true).await,
    );
    b.no_stars.store(true, Ordering::SeqCst);
    b.director.start(ATTENDED).unwrap();
    b.director
        .queue_focus(AutofocusRequest {
            camera: bench::id("camera"),
            seconds: 0.001,
            step: 100,
            side: 4,
            save: false,
        })
        .unwrap();
    no_capture(&b).await;
    assert!(
        b.story()
            .iter()
            .any(|r| matches!(r, JournalRecord::AutofocusFinished { .. }))
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn flip_failure() {
    let mut goals = goals();
    goals.truncate(1);
    let now = capture_device::frame::now_ms();
    let (ra, _) = capture_astro::apparent(goals[0].place, now);
    let mount = MountState {
        parked: false,
        pier_side: Some(PierSide::West),
        sidereal_zero_ms: Some(capture_astro::sidereal_zero(
            (ra + 0.25).rem_euclid(24.),
            now,
        )),
        ..bench::MOUNT
    };
    let b = Case(
        "flip-failure",
        Bench::with(mount, slow_retry(), goals).await,
    );
    b.stuck.store(true, Ordering::SeqCst);
    b.director
        .set(DirectorSettings {
            flip: Some(MeridianFlip {
                at_minutes: 1.,
                track_until_minutes: Some(1.),
                refocus: false,
                park_on_failure: true,
            }),
            ..b.director.state().settings
        })
        .unwrap();
    b.director.refresh().await.unwrap();
    b.director.start(ATTENDED).unwrap();
    no_capture(&b).await;
    assert!(b.mount().parked && !b.mount().tracking);
}

async fn constraint_change(name: &'static str) {
    let mut b = Case(name, Bench::new(all_night(), goals()).await);
    let mut setup = Setup {
        mount: Some(MountSetup {
            latitude: 40.,
            longitude: -75.,
            make: MountMake::Ioptron,
            connection: MountConnection::Simulated {},
            stop_after_minutes: 5,
        }),
        clearance: Some(MountLimits::default()),
        ..Setup::default()
    };
    let file = b.data.path().join("setup.json");
    let original = serde_json::to_vec(&setup).unwrap();
    std::fs::write(&file, &original).unwrap();
    let timestamp = std::fs::metadata(&file).unwrap().modified().unwrap();
    b.director.watch_setup(Some(file.clone()), &setup);
    b.director
        .set(DirectorSettings {
            center_seconds: 8.,
            ..b.director.state().settings
        })
        .unwrap();
    b.director.refresh().await.unwrap();
    b.director.start(ATTENDED).unwrap();
    let camera = b.rig.get("camera").unwrap();
    b.until(|r| {
        matches!(
            r.stage,
            PlanStage::Working {
                step: PlanStep::Centering
            }
        ) && matches!(camera.summary().running, Some(DeviceCommand::Expose { .. }))
    })
    .await;
    let allocation = {
        let mut said = b.guard.said();
        said.down = true;
        said.work.as_ref().unwrap().0.clone()
    };
    let began = std::time::Instant::now();
    if name == "meridian-change" {
        let saved = b.data.path().join("director.json");
        let mut profile: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&saved).unwrap()).unwrap();
        profile["settings"]["flip"] = json!({"at_minutes":6});
        let mut temporary = tempfile::NamedTempFile::new_in(b.data.path()).unwrap();
        serde_json::to_writer(&mut temporary, &profile).unwrap();
        temporary.persist(saved).unwrap();
    } else {
        if name == "horizon-change" {
            setup.clearance.as_mut().unwrap().horizon = vec![
                HorizonPoint {
                    azimuth: 0.,
                    altitude: 80.,
                },
                HorizonPoint {
                    azimuth: 180.,
                    altitude: 80.,
                },
            ];
        } else {
            setup.mount.as_mut().unwrap().latitude += 1.;
        }
        let mut temporary = tempfile::NamedTempFile::new_in(b.data.path()).unwrap();
        serde_json::to_writer(&mut temporary, &setup).unwrap();
        temporary.as_file().set_modified(timestamp).unwrap();
        temporary.persist(&file).unwrap();
    }
    let end = b.until(|r| r.stage.ended()).await;
    assert!(
        matches!(&end.stage, PlanStage::Stopped{reason} if reason.contains("limits changed")),
        "{end:?}"
    );
    assert!(
        began.elapsed() < Duration::from_secs(6),
        "centering ran to completion"
    );
    assert_eq!(end.taken, 0);
    assert!(camera.summary().running.is_none() && camera.summary().held_by.is_none());
    assert!(b.mount().parked && !b.mount().tracking && !b.mount().slewing);
    assert!(!b.story().iter().any(|r| matches!(
        r,
        JournalRecord::FrameSaved { .. } | JournalRecord::PlanFrame { .. }
    )));
    std::fs::write(file, original).unwrap();
    b.restart(all_night()).await;
    assert!(b.run().is_none());
    b.guard.said().down = false;
    b.director.refresh().await.unwrap();
    b.heard(|s| s.retired.iter().any(|(id, _)| id == &allocation))
        .await;
    b.director.refresh().await.unwrap();
    assert!(b.mount().parked && !b.mount().tracking && frames(&b).is_empty());
    let said = b.guard.said();
    assert!(said.images.is_empty());
    // The host may already have reconciled a previous allocation while
    // refreshing its setup. Check the one actually interrupted in the field.
    let ended: Vec<_> = said
        .retired
        .iter()
        .filter(|(id, _)| id == &allocation)
        .map(|(_, kind)| *kind)
        .collect();
    assert_eq!(ended, ["released"], "{:?}", said.retired);
    assert!(said.work.is_none());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn horizon_change() {
    constraint_change("horizon-change").await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn site_change() {
    constraint_change("site-change").await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn meridian_change() {
    constraint_change("meridian-change").await;
}
