//! Whole plans, carried out on a simulated rig.

mod bench;
mod fake;

use axum::http::StatusCode;
use bench::{ATTENDED, Bench, all_night, goals, guided, id, until_dawn};
use capture_device::DeviceError;
use capture_device::frame::now_ms;
use capture_director::Timing;
use capture_types::*;
use serde_json::{Value, json};
use std::sync::atomic::Ordering;
use std::time::Duration;

#[test]
fn plan_fixtures_stay_above_the_horizon_at_lower_culmination() {
    for goal in goals() {
        let (_, dec) = capture_astro::apparent(goal.place, now_ms());
        let (_, low) = capture_astro::horizontal_at_angle(bench::BENCH_LATITUDE, 12., dec);
        assert!(low > 20., "{} dips to {low}°", goal.target);
    }
}

fn refused<T: std::fmt::Debug>(result: Result<T, DeviceError>, why: &str) {
    match result {
        Err(DeviceError::Rejected(e)) => assert!(e.contains(why), "{e}"),
        other => panic!("{other:?}"),
    }
}

fn waits_for_judgement(run: &PlanRun) -> bool {
    matches!(&run.stage, PlanStage::Waiting { reason, .. } if reason.contains("judge"))
}

/// The goals of the frames that were saved, in order.
fn frames(story: &[JournalRecord]) -> Vec<&str> {
    let of = story.iter().filter_map(|record| match record {
        JournalRecord::PlanFrame { goal_id, .. } => Some(goal_id.as_str()),
        _ => None,
    });
    of.collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_plan_is_carried_out_told_and_sent() {
    let bench = Bench::new(all_night(), goals()).await;
    let settings = DirectorSettings {
        guide: Some(guided()),
        ..bench.director.state().settings
    };
    bench.director.set(settings).unwrap();
    bench.director.refresh().await.unwrap();
    let state = bench.director.start(ATTENDED).unwrap();
    assert!(!state.run.unwrap().stage.ended());

    let run = bench.until(waits_for_judgement).await;
    assert_eq!((run.taken, run.stage.ended()), (3, false));
    // each frame is in the ledger that PSF Guard got, and was sent to it
    bench.heard(|said| said.images.len() == 3).await;
    bench.heard(|said| said.saved("second") == 1).await;
    {
        let said = bench.guard.said();
        assert_eq!(said.saved("first"), 2);
        let done: Vec<_> = (said.operations.iter())
            .filter(|e| e.to_string().contains("dither"))
            .collect();
        assert!(!done.is_empty(), "nothing was dithered");
        for (name, bytes) in &said.images {
            assert!(name.ends_with(".fits"), "{name}");
            let fits = seiza_fits::FitsImage::from_bytes(bytes).unwrap();
            assert!(matches!(
                fits.header_str("OBJECT").map(str::trim_end),
                Some("M81" | "M101")
            ));
        }
        assert!(said.back.is_empty());
    }
    let story = bench.story();
    assert_eq!(frames(&story), ["first", "first", "second"]);
    let dithers = story
        .iter()
        .filter(|r| matches!(r, JournalRecord::GuidingDithered { .. }));
    assert_eq!(dithers.count(), 1);
    assert_eq!(bench.emptied().await.sent, 3);
    // nothing is left to take, so nothing tracks
    assert!(!bench.mount().tracking && !bench.mount().parked);

    // one frame was no good, which the rig learns and mends
    bench.guard.said().plan_anew(|goals| {
        (goals[0].accepted, goals[0].pending) = (1, 0);
    });
    bench.director.refresh().await.unwrap();
    bench.until(|run| run.taken == 4).await;
    bench.heard(|said| said.saved("first") == 3).await;
    assert_eq!(bench.guard.said().back, ["reconciled"]);

    let state = bench.director.stop().unwrap();
    assert_eq!(state.run.unwrap().stage, PlanStage::Stopping {});
    let run = bench.until(|run| run.stage.ended()).await;
    assert!(matches!(run.stage, PlanStage::Stopped { .. }), "{run:?}");
    refused(bench.director.stop(), "not being carried out");
    bench.rig.shutdown(Duration::from_secs(5));
}

async fn wait_for_disk(check: impl Fn() -> bool) {
    tokio::time::timeout(Duration::from_secs(20), async {
        while !check() {
            tokio::time::sleep(Duration::from_millis(10)).await
        }
    })
    .await
    .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cooling_timeout_in_a_plan_keeps_the_goal_for_resume() {
    let mut wanted = goals();
    wanted.truncate(1);
    wanted[0].requested = 1;
    let bench = Bench::new(all_night(), wanted).await;
    let policy = capture_types::RunCooling {
        target_c: -40,
        tolerance_c: 0.1,
        within_seconds: 1,
        settle_seconds: 0,
    };
    bench
        .director
        .set(DirectorSettings {
            cooling: Some(policy),
            ..bench.director.state().settings
        })
        .unwrap();
    bench.director.refresh().await.unwrap();
    bench.director.start(ATTENDED).unwrap();
    let run = bench.until(|r| paused(r) || r.stage.ended()).await;
    assert!(paused(&run), "{run:?}");
    assert_eq!(run.taken, 0);
    assert!(bench.guard.said().images.is_empty());
    let camera = bench.rig.get("camera").unwrap();
    wait_for_disk(||matches!(camera.snapshot().state,Some(capture_types::DeviceState::Camera(c)) if c.temperature_c==Some(-40.))).await;
    bench.director.resume().unwrap();
    let done = bench.until(waits_for_judgement).await;
    assert_eq!(done.taken, 1);
    bench.director.stop().unwrap();
    bench.until(|r| r.stage.ended()).await;
    bench.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn calibration_policy_holds_guard_before_the_first_light() {
    let mut wanted = goals();
    wanted.truncate(1);
    wanted[0].requested = 1;
    let bench = Bench::new(all_night(), wanted).await;
    bench.guide_skew.store(true, Ordering::SeqCst);
    let mut guide = guided();
    guide.settings.poor_calibration = Some(CalibrationPolicy::Recalibrate);
    bench
        .director
        .set(DirectorSettings {
            guide: Some(guide),
            ..bench.director.state().settings
        })
        .unwrap();
    bench.director.refresh().await.unwrap();
    bench.director.start(ATTENDED).unwrap();
    let run = bench
        .until(|r| paused(r) || r.stage.ended() || r.taken > 0)
        .await;
    assert!(
        matches!(run.stage, PlanStage::Paused { reason: Some(ref why) } if why.contains("Check calibration")),
        "{run:?}"
    );
    assert_eq!(run.taken, 0);
    assert!(frames(&bench.story()).is_empty());
    assert!(bench.guard.said().images.is_empty());
    bench.guide_skew.store(false, Ordering::SeqCst);
    bench.director.resume().unwrap();
    let run = bench.until(waits_for_judgement).await;
    assert_eq!(run.taken, 1);
    bench.heard(|s| s.images.len() == 1).await;
    bench.director.stop().unwrap();
    bench.until(|r| r.stage.ended()).await;
    bench.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn guide_loss_pauses_the_plan_then_only_uploads_the_replacement() {
    let mut wanted = goals();
    wanted.truncate(1);
    wanted[0].requested = 1;
    wanted[0].seconds = 1.;
    let bench = Bench::new(all_night(), wanted).await;
    let mut guide = guided();
    guide.loss = Some(GuideLoss {
        after_seconds: 0.05,
        interrupt: true,
        retries: 0,
    });
    bench
        .director
        .set(DirectorSettings {
            guide: Some(guide),
            ..bench.director.state().settings
        })
        .unwrap();
    bench.director.refresh().await.unwrap();
    bench.director.start(ATTENDED).unwrap();
    let camera = bench.rig.get("camera").unwrap();
    wait_for_disk(|| {
        matches!(
            camera.snapshot().running,
            Some(DeviceCommand::Expose {
                save: true,
                image_type: ImageType::Light,
                ..
            })
        )
    })
    .await;
    bench.guide_clouds.store(true, Ordering::SeqCst);
    let run = bench
        .until(|r| paused(r) || r.stage.ended() || r.taken > 0)
        .await;
    assert!(paused(&run), "{run:?}");
    assert_eq!(run.taken, 0);
    assert!(frames(&bench.story()).is_empty());
    assert!(bench.guard.said().images.is_empty());
    bench.guide_clouds.store(false, Ordering::SeqCst);
    bench.director.resume().unwrap();
    let run = bench.until(waits_for_judgement).await;
    assert_eq!(run.taken, 1);
    bench.heard(|s| s.images.len() == 1).await;
    assert_eq!(frames(&bench.story()).len(), 1);
    let files = bench
        .rig
        .journal()
        .captures(Some(&id("camera")), None, 10)
        .unwrap();
    assert_eq!(files.len(), 1);
    let JournalRecord::FrameSaved { file, .. } = &files[0].record else {
        panic!()
    };
    let path = bench.rig.images().unwrap().path(file).unwrap();
    assert_eq!(bench.guard.said().images[0].1, std::fs::read(path).unwrap());
    bench.director.stop().unwrap();
    bench.until(|r| r.stage.ended()).await;
    bench.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_late_plan_save_is_held_and_sent_once() {
    let mut wanted = goals();
    wanted.truncate(1);
    wanted[0].requested = 1;
    let bench = Bench::new(all_night(), wanted).await;
    let finish = bench.disk.stall();
    bench.director.start(ATTENDED).unwrap();
    let run = bench
        .until(
            |r| matches!(&r.stage,PlanStage::Paused{reason:Some(why)} if why.contains("timed out")),
        )
        .await;
    assert_eq!(run.taken, 0);
    assert!(bench.guard.said().images.is_empty());
    assert!(bench.director.resume().is_err());
    let journal = bench.rig.journal();
    wait_for_disk(|| {
        journal
            .pending_frames()
            .unwrap()
            .first()
            .is_some_and(|p| p.prepared.is_some())
    })
    .await;
    let pending = journal.pending_frames().unwrap().pop().unwrap();
    assert!(journal.capture(pending.issued).unwrap().is_none());
    let camera = id("camera");
    let frame = bench.rig.get("camera").unwrap().frame().unwrap();
    assert_eq!(frame.summary.retry_save, None);
    assert!(
        bench
            .runs
            .retry_save(&camera, pending.issued)
            .await
            .is_err()
    );
    finish.send(()).unwrap();
    bench
        .until(|r| r.taken == 1 && matches!(r.stage, PlanStage::Paused { .. }))
        .await;
    bench.heard(|s| s.images.len() == 1).await;
    let JournalRecord::FrameSaved { file, .. } =
        journal.capture(pending.issued).unwrap().unwrap().record
    else {
        panic!()
    };
    let path = bench.rig.images().unwrap().path(&file).unwrap();
    assert_eq!(bench.guard.said().images[0].1, std::fs::read(path).unwrap());
    bench.director.resume().unwrap();
    let run = bench.until(waits_for_judgement).await;
    assert_eq!(run.taken, 1);
    assert_eq!(frames(&bench.story()).len(), 1);
    assert_eq!(
        journal
            .captures(Some(&id("camera")), None, 10)
            .unwrap()
            .len(),
        1
    );
    bench.director.stop().unwrap();
    bench.until(|r| r.stage.ended()).await;
    bench.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_late_local_save_counts_once_across_pause_and_restart() {
    let mut bench = Bench::new(all_night(), goals()).await;
    let camera = id("camera");
    let request = json!({"camera":"camera","steps":[{"count":1,"seconds":0.1},{"count":1,"seconds":0.1,"image_type":"dark"}]});
    bench.disk.full.store(true, Ordering::SeqCst);
    bench
        .runs
        .start(serde_json::from_value(request).unwrap())
        .unwrap();
    wait_for_disk(||bench.runs.latest().iter().any(|r|matches!(&r.stage,ExposureStage::Paused{reason:Some(why)} if why.contains("Disk full")))).await;
    assert!(!bench.rig.journal().writing(&camera).unwrap());
    assert!(
        bench
            .rig
            .journal()
            .captures(Some(&camera), None, 10)
            .unwrap()
            .is_empty()
    );
    bench.disk.full.store(false, Ordering::SeqCst);
    let finish = bench.disk.stall();
    bench.runs.resume(&camera).unwrap();
    wait_for_disk(|| {
        bench
            .runs
            .latest()
            .iter()
            .any(|r| matches!(r.stage, ExposureStage::Paused { .. }))
    })
    .await;
    assert_eq!(bench.runs.latest()[0].taken, [0, 0]);
    let issued = bench.rig.journal().pending_frames().unwrap()[0].issued;
    assert_eq!(
        bench
            .rig
            .get("camera")
            .unwrap()
            .frame()
            .unwrap()
            .summary
            .retry_save,
        None
    );
    assert!(bench.runs.retry_save(&camera, issued).await.is_err());
    assert!(bench.runs.resume(&camera).is_err());
    assert!(matches!(
        bench
            .rig
            .get("camera")
            .unwrap()
            .command(DeviceCommand::Expose {
                settings: None,
                seconds: 0.1,
                image_type: ImageType::Dark,
                save: true,
                object: None
            })
            .await,
        Err(DeviceError::Storage(_))
    ));
    finish.send(()).unwrap();
    wait_for_disk(|| !bench.rig.journal().writing(&camera).unwrap()).await;
    wait_for_disk(|| bench.runs.latest()[0].taken == [1, 0]).await;
    bench.restart(all_night()).await;
    assert!(bench.runs.retry_save(&camera, issued).await.is_err());
    assert_eq!(bench.runs.latest()[0].taken, [1, 0]);
    bench.runs.resume(&camera).unwrap();
    wait_for_disk(|| bench.runs.latest().iter().any(|r| r.stage.ended())).await;
    assert_eq!(bench.runs.latest()[0].taken, [1, 1]);
    assert_eq!(
        bench
            .rig
            .journal()
            .captures(Some(&camera), None, 10)
            .unwrap()
            .len(),
        2
    );
    assert!(bench.guard.said().images.is_empty());
    bench.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn fits_headers_follow_the_exact_exposure() {
    use sha2::{Digest, Sha256};
    let mut wanted = goals();
    wanted.truncate(1);
    wanted[0].seconds = 1.2;
    wanted[0].requested = 1;
    let goal_id = wanted[0].id.to_owned();
    let bench = Bench::new(all_night(), wanted).await;
    {
        let mut guard = bench.guard.said();
        guard.readout = (2, 1);
        guard.plan_anew(|_| {});
    }
    bench.rig.set_site(55., -1.25);
    bench.rig.set_optics(
        capture_types::DeviceId::new("camera"),
        capture_types::Optics {
            telescope: Some("Test scope".into()),
            star_profile: None,
            focal_length_mm: Some(600.),
            aperture_mm: Some(100.),
            bandpass_nm: [("R".into(), 85.)].into(),
        },
    );
    let settings = DirectorSettings {
        guide: Some(guided()),
        ..bench.director.state().settings
    };
    bench.director.set(settings).unwrap();
    bench.director.refresh().await.unwrap();
    bench.director.start(ATTENDED).unwrap();
    bench.until(waits_for_judgement).await;
    bench.heard(|said| said.images.len() == 1).await;
    bench.director.stop().unwrap();
    bench.until(|r| r.stage.ended()).await;
    let camera = bench.rig.get("camera").unwrap();
    camera
        .command(DeviceCommand::Expose {
            settings: None,
            seconds: 0.15,
            image_type: ImageType::Light,
            save: true,
            object: Some("Manual".into()),
        })
        .await
        .unwrap();
    let sequence = json!({"camera":"camera","steps":[{"count":1,"seconds":0.2},{"count":1,"seconds":0.1,"image_type":"dark"}]});
    bench
        .runs
        .start(serde_json::from_value(sequence).unwrap())
        .unwrap();
    tokio::time::timeout(Duration::from_secs(20), async {
        while !bench
            .runs
            .latest()
            .iter()
            .any(|run| matches!(run.stage, ExposureStage::Done {}))
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let story = bench.story();
    let receipts: Vec<_> = story
        .iter()
        .filter_map(|r| match r {
            JournalRecord::PlanFrame {
                capture_id, file, ..
            } => Some((capture_id, file)),
            _ => None,
        })
        .collect();
    assert_eq!(receipts.len(), 1);
    let (capture_id, planned) = receipts[0];
    let files: Vec<_> = story
        .iter()
        .filter_map(|r| match r {
            JournalRecord::FrameSaved {
                frame: Some(frame),
                file,
                sha256,
                ..
            } => Some((frame, file, sha256)),
            _ => None,
        })
        .collect();
    assert_eq!(files.len(), 4);
    let mut evidence = Vec::new();
    for ((frame, file, sha256), kind) in files
        .into_iter()
        .zip(["guided", "manual", "unguided", "dark"])
    {
        let path = bench.rig.images().unwrap().path(file).unwrap();
        let bytes = std::fs::read(path).unwrap();
        assert_eq!(
            Sha256::digest(&bytes)
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>(),
            *sha256
        );
        let fits = seiza_fits::FitsImage::from_bytes(&bytes).unwrap();
        if kind == "guided" {
            assert_eq!(file, planned);
            assert_eq!(bytes, bench.guard.said().images[0].1);
            assert_eq!(frame.plan_capture_id.as_ref(), Some(capture_id));
            assert_eq!(
                frame.plan_series,
                Some((bench.run().unwrap().started_at_ms, goal_id.clone()))
            );
            assert!(frame.guide_rms_arcsec.is_some(), "{frame:?}");
            assert_eq!(
                fits.header_str("PGCAPID").map(str::trim_end),
                Some(capture_id.as_str())
            );
            assert!(fits.header_f64("PGGRMS").is_some());
            assert_eq!(fits.header_f64("XBINNING"), Some(2.));
            assert_eq!(fits.header_f64("READMODE"), Some(1.));
        } else {
            assert!(frame.plan_series.is_none());
            assert!(frame.plan_capture_id.is_none() && frame.guide_rms_arcsec.is_none());
            assert!(fits.header_str("PGCAPID").is_none() && fits.header_f64("PGGRMS").is_none());
        }
        if let Some(folder) = std::env::var_os("CAPTURE_FITS_EVIDENCE") {
            let folder = std::path::PathBuf::from(folder);
            std::fs::write(folder.join(format!("{kind}.fits")), &bytes).unwrap();
            evidence.push(json!({"kind":kind,"sha256":sha256,"frame":frame}));
            std::fs::write(
                folder.join("records.json"),
                serde_json::to_vec(&evidence).unwrap(),
            )
            .unwrap();
        }
    }
    bench.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn at_dawn_the_mount_parks_and_the_work_goes_back() {
    let mut wanted = goals();
    wanted[0].requested = 1000;
    let bench = Bench::new(until_dawn(8_000), wanted).await;
    bench.director.start(ATTENDED).unwrap();
    let run = bench.until(|run| run.stage.ended()).await;
    let reason = "The night is over".to_owned();
    assert_eq!(run.stage, PlanStage::Done { reason });
    assert!(run.taken > 0);
    assert!(bench.mount().parked);
    let said = bench.guard.said();
    assert_eq!(said.back, ["released"]);
    let saved = said.saved("first") + said.saved("second");
    assert_eq!(saved, run.taken as usize);
    let story = bench.story();
    assert!(matches!(
        story.last(),
        Some(JournalRecord::PlanEnded { taken, .. }) if *taken == run.taken
    ));
    bench.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_frame_that_cannot_be_got_ready_before_dawn_is_not_begun() {
    let mut timing = until_dawn(4_000);
    timing.longest_step = Duration::from_secs(3);
    let bench = Bench::new(timing, goals()).await;
    bench.director.start(ATTENDED).unwrap();
    let run = bench
        .until(|run| !matches!(run.stage, PlanStage::Working { .. }))
        .await;
    assert!(matches!(run.stage, PlanStage::Waiting { .. }), "{run:?}");
    let run = bench.until(|run| run.stage.ended()).await;
    assert!(matches!(run.stage, PlanStage::Done { .. }), "{run:?}");
    assert_eq!(run.taken, 0);
    assert!(bench.mount().parked);
    assert_eq!(bench.guard.said().back, ["released"]);
    bench.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_plan_goes_on_without_psf_guard() {
    let mut wanted = goals();
    wanted[0].requested = 6;
    let bench = Bench::new(all_night(), wanted).await;
    bench.director.start(ATTENDED).unwrap();
    bench.until(|run| run.taken == 1).await;
    bench.guard.said().down = true;
    let run = bench.until(|run| run.taken == 7).await;
    assert!(!run.stage.ended());
    assert!(bench.guard.said().events.len() < 14);
    let state = bench.director.state();
    assert!(state.uploads.waiting >= 5, "{:?}", state.uploads);
    // and it hears of all once it is back
    bench.guard.said().down = false;
    bench.director.refresh().await.unwrap();
    let said = bench.guard.said();
    assert_eq!((said.saved("first"), said.saved("second")), (6, 1));
    assert!(said.back.is_empty());
    drop(said);
    bench.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn clouds_are_waited_out() {
    let bench = Bench::new(all_night(), goals()).await;
    bench.clouds.store(true, Ordering::SeqCst);
    bench.director.start(ATTENDED).unwrap();
    let run = bench
        .until(|run| matches!(run.stage, PlanStage::Retrying { .. }))
        .await;
    assert_eq!(run.taken, 0);
    tokio::time::sleep(Duration::from_millis(300)).await;
    bench.clouds.store(false, Ordering::SeqCst);
    let run = bench.until(waits_for_judgement).await;
    assert_eq!(run.taken, 3);
    // a failed try is no frame, and needs no other work
    bench.heard(|said| said.saved("second") == 1).await;
    assert!(bench.guard.said().back.is_empty());
    bench.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stop_ends_the_plan_even_while_it_waits() {
    let mut timing = all_night();
    timing.waits = vec![Duration::from_secs(600)];
    let bench = Bench::new(timing, goals()).await;
    bench.clouds.store(true, Ordering::SeqCst);
    bench.director.start(ATTENDED).unwrap();
    bench
        .until(|run| matches!(run.stage, PlanStage::Retrying { .. }))
        .await;
    let camera = bench.rig.get("camera").unwrap();
    camera.command(DeviceCommand::Abort {}).await.unwrap();
    let run = bench.until(|run| run.stage.ended()).await;
    assert!(
        matches!(&run.stage, PlanStage::Stopped { reason } if reason.contains("equipment")),
        "{run:?}"
    );
    assert!(!bench.mount().tracking && !bench.mount().parked);

    // another one goes on with the same work
    bench.clouds.store(false, Ordering::SeqCst);
    bench.director.start(ATTENDED).unwrap();
    let run = bench.until(waits_for_judgement).await;
    assert_eq!(run.taken, 3);
    assert!(bench.guard.said().back.is_empty());
    bench.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_mount_flips_when_the_target_has_crossed() {
    let mut wanted = goals();
    wanted.truncate(1);
    wanted[0].requested = 60;
    wanted[0].angle = Some(45);
    // it crosses the meridian in eight seconds, and is flipped a second
    // later
    let (ra, dec) = wanted[0].place;
    let now = now_ms();
    let (ra_hours, _) = capture_astro::apparent((ra, dec), now);
    let sidereal = (ra_hours - 8.0 / 3600.0).rem_euclid(24.0);
    let mount = MountState {
        pier_side: Some(PierSide::West),
        sidereal_zero_ms: Some(capture_astro::sidereal_zero(sidereal, now)),
        ..bench::MOUNT
    };
    let bench = Bench::with(mount, all_night(), wanted).await;
    bench
        .safety
        .set_clearance(
            capture_types::MountLimits {
                allow_assumed: true,
                ..Default::default()
            },
            (35., 0.),
        )
        .unwrap();
    let settings = DirectorSettings {
        flip: Some(MeridianFlip {
            at_minutes: 1.0 / 60.0,
            track_until_minutes: Some(0.0),
            refocus: false,
            park_on_failure: false,
        }),
        ..bench.director.state().settings
    };
    bench.director.set(settings).unwrap();
    bench.director.refresh().await.unwrap();
    bench.director.start(ATTENDED).unwrap();
    let run = bench.until(waits_for_judgement).await;
    assert_eq!(run.taken, 60);
    assert_eq!(bench.mount().pier_side, Some(PierSide::East));
    let flipped = |r: &JournalRecord| matches!(r, JournalRecord::MeridianFlipped { .. });
    let story = bench.story();
    let flip = story.iter().position(flipped).unwrap();
    let before = frames(&story[..flip]).len();
    assert!((1..60).contains(&before), "{before} before the flip");
    assert_eq!(story.iter().filter(|r| flipped(r)).count(), 1);
    let rotations = story
        .iter()
        .filter_map(|r| match r {
            JournalRecord::CommandIssued {
                command: DeviceCommand::Rotate { degrees },
                ..
            } => Some(*degrees),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(rotations, [45., 225.]);
    // it centred before, and again after
    let centred = |r: &&JournalRecord| matches!(r, JournalRecord::CenteringFinished { .. });
    assert_eq!(story.iter().filter(centred).count(), 2);
    bench.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_restart_ends_the_run_if_the_rig_is_set_so_and_keeps_its_work() {
    let mut wanted = goals();
    (wanted[0].requested, wanted[0].seconds) = (4, 0.4);
    let mut bench = Bench::new(all_night(), wanted).await;
    let settings = DirectorSettings {
        resume: false,
        ..bench.director.state().settings
    };
    bench.director.set(settings).unwrap();
    // Block the second file after its checksum is durable. "Exposing" can
    // precede the actual camera command on a busy host.
    let publish = bench.disk.stall_after(1);
    bench.director.start(ATTENDED).unwrap();
    wait_for_disk(|| {
        bench.run().is_some_and(|run| run.taken == 1)
            && bench
                .rig
                .journal()
                .pending_frames()
                .unwrap()
                .iter()
                .any(|p| p.prepared.is_some())
    })
    .await;
    bench.director.close();
    publish.send(()).unwrap();
    bench.restart(all_night()).await;
    let run = bench.run().unwrap();
    // The receipt written during shutdown counts in both the console and PSF Guard.
    assert_eq!(run.taken, 2);
    assert!(
        matches!(&run.stage, PlanStage::Stopped { reason } if reason.contains("daemon")),
        "{run:?}"
    );
    // the frame under way was saved, which the journal tells the ledger
    bench.heard(|said| said.saved("first") == 2).await;
    bench.heard(|said| said.images.len() == 2).await;
    bench.director.start(ATTENDED).unwrap();
    bench.until(waits_for_judgement).await;
    bench.heard(|said| said.saved("second") == 1).await;
    let said = bench.guard.said();
    assert_eq!(said.saved("first"), 4);
    assert!(said.back.is_empty(), "{:?}", said.back);
    drop(said);
    bench.rig.shutdown(Duration::from_secs(5));
}

/// A plan with a frame taken and the next one under way.
async fn under_way(timing: Timing) -> Bench {
    let mut wanted = goals();
    (wanted[0].requested, wanted[0].seconds) = (4, 0.4);
    let bench = Bench::new(timing, wanted).await;
    bench.director.start(ATTENDED).unwrap();
    bench.light_in_progress(1).await;
    bench
}

fn paused(run: &PlanRun) -> bool {
    matches!(run.stage, PlanStage::Paused { .. })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn paused_plan_retains_focus_and_ignores_manual_frames_across_restart() {
    let mut wanted = goals();
    wanted.truncate(1);
    wanted[0].seconds = 0.6;
    let mut bench = Bench::session(bench::MOUNT, all_night(), wanted, true).await;
    let focus = AutofocusRequest {
        camera: id("camera"),
        seconds: 0.001,
        step: 100,
        side: 4,
        save: false,
    };
    bench.director.start(ATTENDED).unwrap();
    bench.light_in_progress(0).await;
    bench.director.queue_focus(focus.clone()).unwrap();
    refused(bench.director.queue_focus(focus.clone()), "already");
    refused(
        bench
            .director
            .measure_backlash(capture_types::BacklashRequest {
                request: focus.clone(),
                pairs: 2,
                firmware: None,
            }),
        "Pause the plan",
    );
    let pausing = bench.director.pause().unwrap();
    assert_eq!(pausing.run.unwrap().stage, PlanStage::Pausing {});
    let run = bench.until(paused).await;
    assert_eq!(run.taken, 1);
    bench.director.remove_focus().unwrap();
    refused(bench.director.remove_focus(), "No autofocus");
    bench.director.queue_focus(focus.clone()).unwrap();
    let command = DeviceCommand::Expose {
        settings: None,
        seconds: 0.35,
        image_type: ImageType::Light,
        save: true,
        object: Some("Manual".into()),
    };
    let camera = bench.rig.get("camera").unwrap();
    tokio::join!(biased; async { camera.command(command).await.unwrap() }, async {
        // Test the window between admission and the driver's exposure.
        assert!(camera.busy());
        refused(bench.director.resume(), "busy");
    });
    bench
        .rig
        .get("wheel")
        .unwrap()
        .command(DeviceCommand::SelectFilter { slot: 0 })
        .await
        .unwrap();
    let manual = camera.frame().unwrap().summary.file.unwrap();
    bench.restart(all_night()).await;
    let run = bench.until(paused).await;
    assert_eq!(run.focus_next.as_ref(), Some(&focus));
    assert_eq!(run.taken, 1);
    bench.director.resume().unwrap();
    let failed = bench.until(|run| run.taken == 2 || paused(run)).await;
    assert_eq!(failed.taken, 1);
    assert!(
        matches!(failed.stage, PlanStage::Paused{reason: Some(ref why)} if why.contains("Autofocus")),
        "{failed:?}"
    );
    assert_eq!(failed.focus_next, None);
    bench
        .director
        .queue_focus(AutofocusRequest {
            seconds: 0.25,
            ..focus
        })
        .unwrap();
    bench.director.resume().unwrap();
    let run = bench.until(|run| run.taken == 2 || paused(run)).await;
    assert_eq!(run.taken, 2, "{run:?}");
    assert_eq!(run.focus_next, None);
    bench.heard(|said| said.images.len() == 2).await;
    let story = bench.story();
    assert_eq!(frames(&story), ["first", "first"]);
    assert!(
        !story
            .iter()
            .any(|r| matches!(r,JournalRecord::PlanFrame{file,..} if *file==manual))
    );
    assert_eq!(
        story
            .iter()
            .filter(|r| matches!(r, JournalRecord::AutofocusStarted { .. }))
            .count(),
        2
    );
    bench.director.stop().unwrap();
    bench.until(|run| run.stage.ended()).await;
    bench.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_paused_plan_refuses_a_disconnected_mount_and_still_ends_at_dawn() {
    let mut bench = under_way(all_night()).await;
    bench.director.pause().unwrap();
    let count = bench.until(paused).await.taken;
    bench.unplugged.store(true, Ordering::SeqCst);
    let mount = bench.rig.get("mount").unwrap();
    let wait = async {
        while mount.summary().connection == Connection::Connected {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(5), wait)
        .await
        .unwrap();
    refused(bench.director.resume(), "Connect");
    bench.unplugged.store(false, Ordering::SeqCst);
    tokio::time::timeout(Duration::from_secs(8), async {
        while mount.summary().connection != Connection::Connected {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    bench
        .restart_with(all_night(), |kept| {
            kept["running"]["tonight"][0]["dawn_ms"] = json!(now_ms() + 5_000);
        })
        .await;
    bench.until(paused).await;
    let run = bench.until(|run| run.stage.ended()).await;
    assert_eq!(run.taken, count);
    assert!(matches!(run.stage, PlanStage::Done { .. }));
    assert!(bench.mount().parked);
    bench.rig.shutdown(Duration::from_secs(5));
}

fn stopped_as(run: &PlanRun, why: &str) {
    let PlanStage::Stopped { reason } = &run.stage else {
        panic!("{run:?}")
    };
    assert!(reason.contains(why), "{reason}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn equipment_review_holds_a_returning_plan_until_deliberate_resume() {
    use capture_safety::RestartHold;
    let mut bench = under_way(all_night()).await;
    let safety = bench.safety.clone();
    bench
        .restart_with(all_night(), |_| {
            safety.set_restart(Some(RestartHold::Checking))
        })
        .await;
    let waiting = bench.until(|r| matches!(&r.stage, PlanStage::Waiting { reason, .. } if reason==RestartHold::Checking.reason())).await;
    bench.rig.get("camera").unwrap().halt().await.unwrap();
    let resumed = || {
        bench
            .story()
            .iter()
            .any(|r| matches!(r, JournalRecord::PlanResumed {}))
    };
    assert!(!resumed());
    safety.set_restart(Some(RestartHold::Review));
    let held = bench.until(|r| matches!(&r.stage,PlanStage::Paused {reason} if reason.as_deref()==Some(RestartHold::Review.reason()))).await;
    assert_eq!(held.taken, waiting.taken);
    assert!(!resumed());
    assert!(bench.director.resume().is_err());
    safety.set_restart(None);
    assert!(matches!(
        bench.run().unwrap().stage,
        PlanStage::Paused { .. }
    ));
    bench.director.resume().unwrap();
    bench.until(waits_for_judgement).await;
    assert!(resumed());
    bench.director.stop().unwrap();
    bench.until(|r| r.stage.ended()).await;
    bench.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_plan_goes_on_when_the_daemon_is_back() {
    let mut bench = under_way(all_night()).await;
    let started_at_ms = bench.run().unwrap().started_at_ms;
    bench.restart(all_night()).await;
    let run = bench.until(waits_for_judgement).await;
    assert_eq!(run.started_at_ms, started_at_ms);
    bench.heard(|said| said.saved("second") == 1).await;
    assert_eq!(bench.guard.said().saved("first"), 4);
    let resumed = |record: &&JournalRecord| matches!(record, JournalRecord::PlanResumed {});
    assert_eq!(bench.story().iter().filter(resumed).count(), 1);

    // the wait before that can be stopped, by either button
    let slow = Timing {
        back: Duration::from_secs(60),
        ..all_night()
    };
    bench.restart(slow.clone()).await;
    let waits = |run: &PlanRun| matches!(&run.stage, PlanStage::Waiting { reason, .. } if reason.contains("shortly"));
    bench.until(waits).await;
    refused(bench.director.start(ATTENDED), "already");
    bench.director.stop().unwrap();
    let run = bench.until(|run| run.stage.ended()).await;
    stopped_as(&run, "Someone");
    // nor does one that was stopped go on
    bench.restart(all_night()).await;
    assert_eq!(bench.run(), None);
    bench.director.start(ATTENDED).unwrap();
    bench.until(waits_for_judgement).await;
    bench.restart(slow).await;
    bench.until(waits).await;
    let camera = bench.rig.get("camera").unwrap();
    camera.command(DeviceCommand::Abort {}).await.unwrap();
    let run = bench.until(|run| run.stage.ended()).await;
    stopped_as(&run, "stopped the equipment");
    bench.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_daemon_that_is_back_after_dawn_parks_the_mount() {
    let mut bench = under_way(all_night()).await;
    assert!(!bench.mount().parked);
    // Simulate the absence only after the first light. Daemon setup and
    // slewing cannot eat into the mock night on a slow host.
    bench
        .restart_with(all_night(), |kept| {
            kept["running"]["tonight"][0]["dawn_ms"] = json!(now_ms() - 1_000);
        })
        .await;
    let run = bench.until(|run| run.stage.ended()).await;
    assert!(matches!(run.stage, PlanStage::Done { .. }), "{run:?}");
    assert!(bench.mount().parked);
    bench.heard(|said| said.back.len() == 1).await;
    bench.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_plan_does_not_go_on_for_ever() {
    // long after its night, someone may be at the rig
    let mut bench = under_way(all_night()).await;
    let over = |kept: &mut Value| {
        kept["running"]["tonight"][0]["dawn_ms"] = json!(now_ms() - 2 * 3_600_000);
    };
    bench.restart_with(all_night(), over).await;
    stopped_as(&bench.run().unwrap(), "See whether the mount is parked");
    assert!(!bench.mount().parked, "nothing moves");

    // the plan may be what ends the daemon
    bench.director.start(ATTENDED).unwrap();
    bench
        .until(|run| matches!(run.stage, PlanStage::Waiting { .. }) || run.taken > 0)
        .await;
    let often = |kept: &mut Value| kept["running"]["restarts"] = json!(5);
    bench.restart_with(all_night(), often).await;
    stopped_as(&bench.run().unwrap(), "5 times");

    // an older version did not say which night it was for
    bench.director.start(ATTENDED).unwrap();
    let older = |kept: &mut Value| {
        let running = kept["running"].as_object_mut().unwrap();
        running.remove("tonight");
        running.remove("restarts");
    };
    bench.restart_with(all_night(), older).await;
    stopped_as(&bench.run().unwrap(), "The daemon stopped");
    bench.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_rig_without_leave_says_what_to_do() {
    let bench = Bench::new(all_night(), goals()).await;
    bench.guard.said().allows = false;
    bench.director.start(ATTENDED).unwrap();
    let run = bench
        .until(|run| matches!(run.stage, PlanStage::Waiting { .. }))
        .await;
    assert!(
        matches!(&run.stage, PlanStage::Waiting { reason, .. } if reason.contains("Allow it")),
        "{run:?}"
    );

    // nothing changes under a plan
    let again = bench.director.start(ATTENDED);
    refused(again, "already");
    let settings = bench.director.state().settings;
    refused(bench.director.set(settings), "Stop it first");
    refused(bench.director.unpair().await, "Stop it first");
    let request = ExposureRequest {
        cloud_guard: false,
        mount_dither: None,
        camera: id("camera"),
        steps: vec![ExposureStep {
            auto_flat: None,
            settings: None,
            filter: None,
            seconds: 0.1,
            image_type: ImageType::Light,
            count: 1,
        }],
        rounds: 1,
        center_on: None,
        guide: None,
        flip: None,
        cooling: None,
        limits: None,
    };
    refused(bench.runs.start(request.clone()), "plan");
    bench.director.stop().unwrap();
    bench.until(|run| run.stage.ended()).await;
    bench.runs.start(request).unwrap();
    bench.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn frames_wait_until_psf_guard_takes_them() {
    let bench = Bench::new(all_night(), goals()).await;
    bench.guard.said().takes = false;
    bench.director.start(ATTENDED).unwrap();
    bench.until(waits_for_judgement).await;
    let state = bench.director.state();
    assert_eq!(state.uploads.waiting, 3);
    let problem = state.uploads.problem.unwrap();
    assert!(problem.contains("off"), "{problem}");
    bench.director.stop().unwrap();
    bench.until(|run| run.stage.ended()).await;

    // one that it never wants does not hold up the others
    {
        let mut said = bench.guard.said();
        (said.takes, said.refuses) = (true, Some(StatusCode::CONFLICT));
    }
    let settings = bench.director.state().settings;
    bench.director.set(settings).unwrap();
    assert_eq!(bench.emptied().await.refused, 3);
    // the journal is told just after the list is empty
    let refused = |r: &&JournalRecord| matches!(r, JournalRecord::UploadRefused { .. });
    bench
        .journaled(|story| story.iter().filter(refused).count() == 3)
        .await;
    assert!(
        bench
            .rig
            .journal()
            .last_of("frame_uploaded")
            .unwrap()
            .is_none()
    );
    bench.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cloud_hold_at_dawn_returns_the_plan_and_never_unparks() {
    let mut wanted = goals();
    wanted.truncate(1);
    wanted[0].requested = 1000;
    let b = Bench::new(until_dawn(9_000), wanted).await;
    b.no_stars.store(true, Ordering::SeqCst);
    b.director
        .set(DirectorSettings {
            cloud_guard: true,
            ..b.director.state().settings
        })
        .unwrap();
    b.director.start(ATTENDED).unwrap();
    let held = b
        .until(|run| run.cloud.is_some() || run.stage.ended())
        .await;
    assert_eq!(held.taken, 3, "{held:?}");
    assert_eq!(held.cloud.as_ref().unwrap().reason, "No stars");
    let end = b.until(|run| run.stage.ended()).await;
    assert_eq!(
        end.stage,
        PlanStage::Done {
            reason: "The night is over".into()
        }
    );
    assert_eq!(end.taken, 3);
    assert!(b.mount().parked);
    assert_eq!(b.guard.said().saved("first"), 3);
    assert_eq!(b.guard.said().back, ["released"]);
    let mut parked = false;
    for record in &b.story() {
        if let JournalRecord::CommandIssued { command, .. } = record {
            if matches!(command, DeviceCommand::Park {}) {
                parked = true;
            }
            if parked {
                assert!(!matches!(command, DeviceCommand::Unpark {}));
            }
        }
    }
    assert!(parked);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restart_checks_the_original_limits_before_resuming() {
    let mut b = Bench::new(all_night(), goals()).await;
    b.director.start(ATTENDED).unwrap();
    b.until(waits_for_judgement).await;
    b.restart_with(all_night(), |kept| {
        kept["settings"]["flip"] = json!({"at_minutes":6});
    })
    .await;
    let run = b.until(|r| r.stage.ended()).await;
    assert!(matches!(run.stage, PlanStage::Stopped {reason} if reason.contains("limits changed")));
    assert_eq!(run.taken, 3);
    assert!(b.mount().parked);
    assert_eq!(frames(&b.story()), ["first", "first", "second"]);
    b.director.close();
    b.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_clock_discrepancy_blocks_plans_until_rechecked() {
    let mut b = Bench::new(all_night(), goals()).await;
    b.guard.said().skew_ms = 120_000;
    assert!(
        b.director
            .refresh()
            .await
            .unwrap_err()
            .to_string()
            .contains("Clock")
    );
    refused(b.director.start(ATTENDED), "Clock");
    b.guard.said().down = true;
    b.restart(all_night()).await;
    refused(b.director.start(ATTENDED), "Clock");
    {
        let mut said = b.guard.said();
        said.down = false;
        said.skew_ms = 0;
    }
    b.director.refresh().await.unwrap();
    b.director.start(ATTENDED).unwrap();
    b.until(waits_for_judgement).await;
    b.guard.said().skew_ms = -90_000;
    assert!(b.director.refresh().await.is_err());
    let run = b.until(|r| r.stage.ended()).await;
    assert!(
        matches!(&run.stage,PlanStage::Stopped{reason} if reason.contains("Clock")),
        "{run:?}"
    );
    assert!(b.mount().parked && !b.mount().tracking);
    b.director.close();
    b.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn slow_uploads_leave_capture_free_and_follow_the_rig_limit() {
    let mut b = Bench::new(all_night(), goals()).await;
    let set = |kib_per_second| UploadLimit { kib_per_second };
    assert_eq!(b.director.state().uploads.limit_kib_s, None);
    b.director.limit_uploads(set(1)).unwrap();
    b.director.start(ATTENDED).unwrap();
    b.heard(|s| s.uploads_started > 0).await;
    let run = b.until(waits_for_judgement).await;
    assert_eq!(run.taken, 3);
    let queued = b.director.state().uploads;
    assert_eq!(queued.limit_kib_s, Some(1));
    assert_eq!(queued.waiting, 3);
    assert_eq!(queued.sent, 0);
    let changed = b.director.limit_uploads(set(0)).unwrap();
    assert_eq!(changed.uploads.limit_kib_s, None);
    assert_eq!(changed.run.unwrap().started_at_ms, run.started_at_ms);
    assert_eq!(b.emptied().await.sent, 3);
    assert_eq!(b.guard.said().uploads_started, 3);
    assert_eq!(b.guard.said().images.len(), 3);
    assert_eq!(
        b.rig
            .journal()
            .recent_of("frame_uploaded", 4)
            .unwrap()
            .len(),
        3
    );
    b.director.stop().unwrap();
    b.until(|r| r.stage.ended()).await;
    b.director.limit_uploads(set(2048)).unwrap();
    b.restart(all_night()).await;
    assert_eq!(b.director.state().uploads.limit_kib_s, Some(2048));
    b.director.close();
    b.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unacknowledged_upload_retries_the_same_file() {
    let mut first = goals().remove(0);
    first.requested = 1;
    let mut b = Bench::new(all_night(), vec![first]).await;
    b.guard.said().lose_reply = true;
    b.director.start(ATTENDED).unwrap();
    b.until(waits_for_judgement).await;
    b.heard(|s| s.images.len() == 1 && s.saved("first") == 1)
        .await;
    wait_for_disk(|| b.director.state().uploads.problem.is_some()).await;
    b.director.stop().unwrap();
    b.until(|r| r.stage.ended()).await;
    let attempts = b.guard.said().posts.len();
    assert!(attempts > 0);
    assert!(b.rig.journal().last_of("frame_uploaded").unwrap().is_none());
    assert_eq!(b.director.state().uploads.waiting, 1);
    b.guard.said().lose_reply = false;
    b.restart(all_night()).await;
    b.director.refresh().await.unwrap();
    b.emptied().await;
    let said = b.guard.said();
    assert!(said.posts.len() > attempts);
    assert!(said.posts.iter().all(|hash| *hash == said.posts[0]));
    let confirmations = b.rig.journal().recent_of("frame_uploaded", 10).unwrap();
    assert_eq!(confirmations.len(), 1, "{confirmations:?}");
    let capture_types::JournalRecord::FrameUploaded { bytes, sha256, .. } =
        &confirmations[0].record
    else {
        panic!("wrong confirmation")
    };
    assert_eq!(sha256, &said.posts[0]);
    assert_eq!(*bytes, said.images[0].1.len() as u64);
    assert_eq!(said.images.len(), 1);
    assert_eq!(said.saved("first"), 1);
    drop(said);
    b.director.close();
    b.rig.shutdown(Duration::from_secs(5));
}

/// The previous grant still has frames. The coordinator changes the target
/// and either retires the old grant or issues the next one before going away.
async fn lost_handoff(at: &'static str) {
    let mut desired = goals();
    desired[0].seconds = 1.5;
    let timing = || Timing {
        look: Duration::from_millis(300),
        ..all_night()
    };
    let mut bench = Bench::new(timing(), desired).await;
    bench.director.start(ATTENDED).unwrap();
    bench
        .until(|r| {
            matches!(
                r.stage,
                PlanStage::Working {
                    step: PlanStep::Exposing
                }
            )
        })
        .await;
    let old = {
        let mut server = bench.guard.said();
        server.lose_handoff = Some(at);
        server.plan_anew(|goals| {
            goals.remove(0);
        });
        server.work.as_ref().unwrap().0.clone()
    };
    let folder = bench.data.path().join("plans");
    let files = [
        folder.join(format!("{old}.ledger")),
        folder.join(format!("{old}.json")),
    ];
    bench.director.refresh().await.unwrap();
    bench
        .heard(|said| said.down && said.back == ["reconciled"])
        .await;
    let waiting = |r: &PlanRun| matches!(r.stage, PlanStage::Waiting { .. });
    bench.until(waiting).await;
    assert_eq!(frames(&bench.story()), ["first"]);
    if at == "reconcile" {
        assert!(files.iter().all(|p| p.exists()));
    } else {
        wait_for_disk(|| files.iter().all(|p| !p.exists())).await;
    }
    bench
        .restart_with(timing(), |kept| {
            if at == "reconcile" {
                assert_eq!(kept["work"]["reconciling"], true);
                assert_eq!(kept["work"]["id"], old);
            } else {
                assert_ne!(kept["work"]["id"], old);
                assert_eq!(kept["work"]["standing"], "asked");
            }
        })
        .await;
    bench.until(waiting).await;
    assert_eq!(frames(&bench.story()), ["first"]);
    {
        let mut server = bench.guard.said();
        server.down = false;
        server.lose_handoff = None;
    }
    bench.director.refresh().await.unwrap();
    let run = bench.until(waits_for_judgement).await;
    assert_eq!(run.taken, 2);
    assert_eq!(frames(&bench.story()), ["first", "second"]);
    wait_for_disk(|| files.iter().all(|p| !p.exists())).await;
    bench.director.stop().unwrap();
    bench.until(|r| r.stage.ended()).await;
    assert_eq!(bench.guard.said().back.len(), 1);
    bench.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn lost_handoff_reply_never_reopens_a_reconciled_ledger() {
    lost_handoff("reconcile").await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn lost_handoff_grant_reply_never_runs_the_old_target() {
    lost_handoff("grant").await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn preview_loops_borrow_a_paused_plan_without_receipts_or_uploads() {
    let bench = under_way(all_night()).await;
    let camera = id("camera");
    let preview = capture_types::LoopRequest {
        camera: camera.clone(),
        seconds: 0.1,
        image_type: ImageType::Light,
    };
    refused(bench.director.start_loop(preview.clone()), "Pause the plan");
    bench.director.pause().unwrap();
    let before = bench.until(paused).await;
    bench.director.start_loop(preview).unwrap();
    refused(bench.director.resume(), "End the loop");
    tokio::time::timeout(Duration::from_secs(15), async {
        while bench.runs.camera_loops()[0].frames < 2 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(bench.until(paused).await.taken, before.taken);
    bench.runs.end_loop(&camera).unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        while bench.runs.camera_loops()[0].stage.active() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(frames(&bench.story()).len() as u64, u64::from(before.taken));
    bench.director.resume().unwrap();
    bench.until(|run| run.taken > before.taken).await;
    bench.director.stop().unwrap();
    let done = bench.until(|r| r.stage.ended()).await;
    let count = done.taken as usize;
    bench.heard(|said| said.images.len() == count).await;
    let story = bench.story();
    assert_eq!(frames(&story).len(), count);
    assert_eq!(
        story
            .iter()
            .filter(|r| matches!(r, JournalRecord::FrameSaved { .. }))
            .count(),
        count
    );
    bench.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn equipment_hold_interrupts_a_managed_light_and_restores_before_any_decision() {
    let mut wanted = goals();
    wanted.truncate(1);
    (wanted[0].seconds, wanted[0].requested) = (2.5, 2);
    let mut b = Bench::session(bench::MOUNT, all_night(), wanted, true).await;
    let idle = b.director.hold_automation(false).unwrap();
    refused(b.director.start(ATTENDED), "equipment hold");
    b.director.release_automation(idle.since_ms).unwrap();
    b.director.start(ATTENDED).unwrap();
    b.light_in_progress(0).await;
    let held = b.director.hold_automation(true).unwrap();
    assert_eq!(b.until(paused).await.taken, 0);
    refused(b.director.resume(), "equipment hold");
    // Crash between the rig journal commit and the plan's own pause.
    b.restart_with(all_night(), |kept| {
        kept["running"]["paused"] = json!(false);
        kept["running"]["pause_reason"] = json!(null);
    })
    .await;
    let paused_run = b.until(paused).await;
    assert_eq!(paused_run.taken, 0);
    assert_eq!(b.runs.automation_hold(), Some(held));
    refused(b.director.resume(), "equipment hold");
    b.director.release_automation(held.since_ms).unwrap();
    assert!(paused(&b.run().unwrap()));
    b.director.resume().unwrap();
    b.until(|r| r.taken == 1).await;
    b.director.stop().unwrap();
    b.until(|r| r.stage.ended()).await;
    b.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn guard_can_dither_without_opening_the_guide_camera() {
    let b = Bench::new(all_night(), goals()).await;
    let settings = DirectorSettings {
        mount_dither: Some(MountDither {
            every: 1,
            radius_ms: 200,
            settle_seconds: 0.1,
            ra_only: false,
        }),
        ..b.director.state().settings
    };
    refused(
        b.director.set(DirectorSettings {
            guide: Some(guided()),
            ..settings.clone()
        }),
        "guided or mount",
    );
    b.director.set(settings).unwrap();
    b.director.refresh().await.unwrap();
    b.director.start(ATTENDED).unwrap();
    let run = b.until(waits_for_judgement).await;
    assert_eq!(run.taken, 3);
    let story = b.story();
    let order: Vec<_> = story
        .iter()
        .filter_map(|s| match s {
            JournalRecord::PlanFrame { goal_id, .. } => Some(goal_id.as_str()),
            JournalRecord::GuidingStarted { .. } => Some("unexpected guide"),
            JournalRecord::MountDithered { .. } => Some("shift"),
            _ => None,
        })
        .collect();
    assert_eq!(order, ["first", "shift", "first", "second"]);
    b.director.stop().unwrap();
    b.until(|r| r.stage.ended()).await;
    b.rig.shutdown(Duration::from_secs(5));
}

fn change(action: PlanAction) -> PlanChange {
    PlanChange {
        action,
        target_id: matches!(action, PlanAction::SkipTarget | PlanAction::Flip)
            .then(|| "target-first".into()),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn skip_target_defers_one_decision_and_preserves_the_exact_plan_after_restart() {
    let mut wanted = goals();
    wanted[0].seconds = 0.6;
    let mut b = Bench::new(all_night(), wanted).await;
    refused(
        b.director.queue_action(change(PlanAction::Recenter)),
        "No active plan",
    );
    b.director.start(ATTENDED).unwrap();
    let run = b.light_in_progress(0).await;
    assert_eq!(run.target.as_ref().unwrap().id, "target-first");
    let skip = change(PlanAction::SkipTarget);
    refused(
        b.director.queue_action(PlanChange {
            target_id: Some("target-old".into()),
            ..skip.clone()
        }),
        "Target changed",
    );
    refused(
        b.director.queue_action(change(PlanAction::Dither)),
        "Enable guiding",
    );
    refused(
        b.director.queue_action(change(PlanAction::Flip)),
        "flip time",
    );
    b.director.queue_action(skip.clone()).unwrap();
    refused(
        b.director.queue_action(change(PlanAction::Recenter)),
        "Remove",
    );
    b.director.pause().unwrap();
    let run = b.until(paused).await;
    assert_eq!(run.taken, 1);
    b.director.remove_action().unwrap();
    refused(b.director.remove_action(), "No action");
    b.director.queue_action(skip.clone()).unwrap();
    b.restart(all_night()).await;
    let run = b.until(paused).await;
    assert_eq!(run.action_next, Some(skip));
    assert_eq!(run.target.unwrap().name, "M81");
    b.director.resume().unwrap();
    let run = b.until(waits_for_judgement).await;
    assert_eq!(run.action_next, None);
    assert_eq!(run.taken, 3);
    assert_eq!(frames(&b.story()), ["first", "second", "first"]);
    b.heard(|said| said.saved("first") == 2 && said.saved("second") == 1)
        .await;
    b.director.stop().unwrap();
    b.until(|r| r.stage.ended()).await;
    b.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn skip_target_with_no_other_work_is_one_wait_without_losing_a_light() {
    let mut wanted = goals();
    wanted.truncate(1);
    wanted[0].seconds = 0.5;
    let b = Bench::new(all_night(), wanted).await;
    b.director.start(ATTENDED).unwrap();
    b.light_in_progress(0).await;
    b.director
        .queue_action(change(PlanAction::SkipTarget))
        .unwrap();
    b.until(waits_for_judgement).await;
    let story = b.story();
    assert_eq!(frames(&story), ["first", "first"]);
    assert_eq!(story.iter().filter(|r|matches!(r, JournalRecord::PlanAction{ action:PlanAction::SkipTarget,detail } if detail=="No alternate target")).count(),1);
    b.director.stop().unwrap();
    b.until(|r| r.stage.ended()).await;
    b.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn guard_action_shares_scheduled_dither_and_recenters_once() {
    let mut wanted = goals();
    wanted.truncate(1);
    wanted[0].requested = 4;
    wanted[0].seconds = 0.5;
    let b = Bench::new(all_night(), wanted).await;
    let settings = DirectorSettings {
        mount_dither: Some(MountDither {
            every: 1,
            radius_ms: 100,
            settle_seconds: 0.3,
            ra_only: true,
        }),
        ..b.director.state().settings
    };
    b.director.set(settings).unwrap();
    b.director.refresh().await.unwrap();
    b.director.start(ATTENDED).unwrap();
    b.light_in_progress(0).await;
    b.director.queue_action(change(PlanAction::Dither)).unwrap();
    let moving = b
        .until(|r| {
            r.stage
                == PlanStage::Working {
                    step: PlanStep::Dithering,
                }
        })
        .await;
    assert_eq!(moving.action_next, None);
    refused(
        b.director.queue_action(change(PlanAction::Dither)),
        "Already dithering",
    );
    b.light_in_progress(1).await;
    b.director
        .queue_action(change(PlanAction::Recenter))
        .unwrap();
    b.until(waits_for_judgement).await;
    let order: Vec<_> = b
        .story()
        .iter()
        .filter_map(|s| match s {
            JournalRecord::PlanFrame { .. } => Some("light"),
            JournalRecord::CenteringFinished { .. } => Some("center"),
            JournalRecord::MountDithered { .. } => Some("shift"),
            _ => None,
        })
        .collect();
    assert_eq!(
        order,
        [
            "center", "light", "shift", "light", "center", "light", "shift", "light"
        ]
    );
    b.director.stop().unwrap();
    b.until(|r| r.stage.ended()).await;
    b.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn guard_action_can_withdraw_a_flip_and_wait_for_the_configured_crossing() {
    let mut wanted = goals();
    wanted.truncate(1);
    wanted[0].seconds = 0.6;
    wanted[0].requested = 3;
    let now = now_ms();
    let (ra, _) = capture_astro::apparent(wanted[0].place, now);
    let mount = MountState {
        parked: false,
        tracking: true,
        pier_side: Some(PierSide::West),
        sidereal_zero_ms: Some(capture_astro::sidereal_zero(
            (ra - 12. / 3600.).rem_euclid(24.),
            now,
        )),
        ..bench::MOUNT
    };
    let b = Bench::with(mount, all_night(), wanted).await;
    b.director
        .set(DirectorSettings {
            flip: Some(MeridianFlip {
                at_minutes: 1. / 60.,
                track_until_minutes: Some(-1. / 60.),
                refocus: false,
                park_on_failure: true,
            }),
            ..b.director.state().settings
        })
        .unwrap();
    b.director.refresh().await.unwrap();
    b.director.start(ATTENDED).unwrap();
    b.light_in_progress(0).await;
    let flip = change(PlanAction::Flip);
    b.director.queue_action(flip.clone()).unwrap();
    let waits = |r: &PlanRun| matches!(r.stage, PlanStage::AwaitingFlip { .. });
    let waiting = b.until(waits).await;
    assert_eq!(waiting.action_next, Some(flip.clone()));
    b.director.remove_action().unwrap();
    b.light_in_progress(1).await;
    assert_eq!(b.mount().pier_side, Some(PierSide::West));
    b.director.queue_action(flip).unwrap();
    b.until(waits).await;
    let done = b.until(waits_for_judgement).await;
    assert_eq!(done.action_next, None);
    assert_eq!(b.mount().pier_side, Some(PierSide::East));
    assert_eq!(frames(&b.story()), ["first", "first", "first"]);
    b.director.stop().unwrap();
    b.until(|r| r.stage.ended()).await;
    b.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn guard_action_dither_can_precede_the_cadence_and_pause_on_lost_tracking() {
    let mut wanted = goals();
    wanted.truncate(1);
    wanted[0].seconds = 0.6;
    let b = Bench::new(all_night(), wanted).await;
    b.director
        .set(DirectorSettings {
            mount_dither: Some(MountDither {
                every: 8,
                radius_ms: 100,
                settle_seconds: 1.5,
                ra_only: true,
            }),
            ..b.director.state().settings
        })
        .unwrap();
    b.director.refresh().await.unwrap();
    b.director.start(ATTENDED).unwrap();
    b.light_in_progress(0).await;
    b.director.queue_action(change(PlanAction::Dither)).unwrap();
    b.until(|r| {
        r.stage
            == PlanStage::Working {
                step: PlanStep::Dithering,
            }
            && b.rig.get("guide").unwrap().summary().held_by.as_deref() == Some("Mount dither")
    })
    .await;
    b.rig
        .get("mount")
        .unwrap()
        .command(DeviceCommand::Tracking { enabled: false })
        .await
        .unwrap();
    let stopped = b.until(paused).await;
    assert_eq!(stopped.taken, 1);
    assert_eq!(stopped.action_next, None);
    b.director.resume().unwrap();
    let done = b.until(waits_for_judgement).await;
    assert_eq!(done.taken, 2);
    let story = b.story();
    assert_eq!(
        story
            .iter()
            .filter(|r| matches!(
                r,
                JournalRecord::CommandIssued {
                    command: DeviceCommand::PulseGuide { .. },
                    ..
                }
            ))
            .count(),
        1
    );
    b.director.stop().unwrap();
    b.until(|r| r.stage.ended()).await;
    b.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn policy_pause_on_a_plan_expires_and_keeps_manual_dithers() {
    let mut wanted = goals();
    wanted.truncate(1);
    wanted[0].requested = 4;
    wanted[0].seconds = 0.55;
    let b = Bench::new(all_night(), wanted).await;
    b.director
        .set(DirectorSettings {
            mount_dither: Some(MountDither {
                every: 1,
                radius_ms: 100,
                settle_seconds: 0.1,
                ra_only: true,
            }),
            ..b.director.state().settings
        })
        .unwrap();
    b.director.refresh().await.unwrap();
    b.director.start(ATTENDED).unwrap();
    b.light_in_progress(0).await;
    b.director.pause().unwrap();
    let paused = b.until(paused).await;
    let q = PausePolicy {
        run: PolicyRun {
            camera: id("camera"),
            plan: true,
            started_at_ms: paused.started_at_ms,
        },
        policy: RunPolicy::Dither,
        seconds: 1,
        reason: None,
    };
    let actor = CommandActor {
        source: CommandSource::Live,
        account: Some("Observer".into()),
        token_label: None,
    };
    let held = capture_device::operator::run(actor.clone(), async {
        b.director.pause_policy(q.clone()).unwrap()
    })
    .await;
    assert_eq!(held[0].actor, actor);
    let expires = ReleasePolicy {
        run: q.run.clone(),
        id: held[0].id.clone(),
    };
    b.until(|r| r.policy_holds.is_empty()).await;
    assert!(
        b.story()
            .iter()
            .any(|e| matches!(e, JournalRecord::PolicyResumed { expired: true, .. }))
    );
    let held = b
        .director
        .pause_policy(PausePolicy { seconds: 300, ..q })
        .unwrap();
    refused(b.director.release_policy(expires), "ended");
    b.director.resume().unwrap();
    b.light_in_progress(2).await;
    assert_eq!(b.director.state().run.unwrap().policy_holds, held);
    b.director.queue_action(change(PlanAction::Dither)).unwrap();
    let waiting = b.until(waits_for_judgement).await;
    assert_eq!(waiting.taken, 4);
    assert_eq!(
        b.story()
            .iter()
            .filter(|ev| matches!(ev, JournalRecord::MountDithered { .. }))
            .count(),
        1
    );
    b.director.stop().unwrap();
    let done = b.until(|r| r.stage.ended()).await;
    assert!(done.policy_holds.is_empty());
    b.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reservation_pauses_a_guard_plan_at_a_light_boundary_and_needs_resume() {
    let mut wanted = goals();
    wanted.truncate(1);
    wanted[0].requested = 3;
    wanted[0].seconds = 0.65;
    let b = Bench::new(all_night(), wanted).await;
    b.director.refresh().await.unwrap();
    b.director.start(ATTENDED).unwrap();
    b.light_in_progress(0).await;
    let operator = CommandActor {
        source: CommandSource::Console,
        account: Some("Observer".into()),
        token_label: None,
    };
    let hold = capture_device::operator::run(operator.clone(), async {
        b.director.reserve_device(ReserveDevice {
            device: id("mount"),
            seconds: 120,
            reason: None,
        })
    })
    .await
    .unwrap();
    let paused = b
        .until(|r| matches!(&r.stage, PlanStage::Paused { .. }))
        .await;
    assert_eq!(paused.taken, 1);
    refused(b.director.resume(), "Release");
    capture_device::operator::run(operator, async {
        b.rig.release_device(&ReleaseDevice {
            device: id("mount"),
            id: hold.id,
        })
    })
    .await
    .unwrap();
    assert_eq!(b.director.state().run.unwrap().stage, paused.stage);
    b.director.resume().unwrap();
    let waiting = b.until(waits_for_judgement).await;
    assert_eq!(waiting.taken, 3);
    b.director.stop().unwrap();
    b.until(|r| r.stage.ended()).await;
    b.rig.shutdown(Duration::from_secs(5));
}

fn attach_routine(bench: &Bench, hooks: Vec<RoutineHook>, steps: Vec<RoutineStep>) {
    bench
        .director
        .save_routines(RoutineBook {
            revision: 0,
            routines: vec![Routine {
                name: "Night".into(),
                camera: id("camera"),
                hooks,
                steps,
            }],
        })
        .unwrap();
}

fn routine_results(bench: &Bench) -> Vec<RoutineRun> {
    bench
        .story()
        .into_iter()
        .filter_map(|e| match e {
            JournalRecord::RoutineProgress { run }
                if !matches!(
                    run.stage,
                    RoutineStage::Running {} | RoutineStage::Cancelling {}
                ) =>
            {
                Some(*run)
            }
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn routine_visits_keep_the_same_target_when_a_filter_drops_out_of_the_grant() {
    let guard = fake::Guard::start().await;
    let mut server = guard.said();
    let first = goals().remove(0);
    server.shared_targets = true;
    server.goals = vec![
        first.clone(),
        fake::Goal {
            id: "red",
            filter: 2,
            ..first
        },
    ];
    let config = serde_json::json!({});
    let before = server.plan(&config, "one");
    let id = &before["targets"][0]["id"];
    assert_eq!(id, "target-first");
    assert_eq!(before["targets"].as_array().unwrap().len(), 1);
    assert_eq!(before["bindings"][1]["target_id"], *id);
    server.plan_anew(|goals| goals[0].accepted = goals[0].requested);
    let after = server.plan(&config, "two");
    assert_eq!(before["targets"], after["targets"]);
    assert_eq!(after["bindings"].as_array().unwrap().len(), 1);
    assert_eq!(after["bindings"][0]["goal_id"], "red");
    assert_eq!(after["bindings"][0]["target_id"], *id);
    server.plan_anew(|goals| goals[1].pending = goals[1].requested);
    assert_eq!(
        server.plan(&config, "done")["targets"],
        serde_json::json!([])
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn routine_visits_span_filters_and_scheduler_polls() {
    use RoutineHook::*;
    let mut wanted = goals();
    wanted.push(fake::Goal {
        id: "another-filter",
        filter: 2,
        priority: 50,
        requested: 3,
        accepted: 1,
        pending: 1,
        ..wanted[0].clone()
    });
    let mut timing = until_dawn(10_000);
    timing.look = Duration::from_millis(300);
    let b = Bench::new(timing, wanted).await;
    {
        let mut guard = b.guard.said();
        guard.shared_targets = true;
        guard.plan_anew(|_| {});
    }
    b.director.refresh().await.unwrap();
    attach_routine(
        &b,
        vec![
            SessionStart,
            SessionEnd,
            BeforeWait,
            AfterWait,
            BeforeNewTarget,
            AfterNewTarget,
            AfterEachExposure,
            AfterEachTarget,
            AfterTargetComplete,
        ],
        vec![RoutineStep::Snapshot {}],
    );
    b.director.start(ATTENDED).unwrap();
    let r = b.until(|r| r.stage.ended()).await;
    assert!(matches!(r.stage, PlanStage::Done { .. }), "{r:?}");
    assert_eq!(
        frames(&b.story()),
        ["first", "first", "another-filter", "second"]
    );
    let results = routine_results(&b);
    assert!(
        results
            .iter()
            .all(|r| matches!(r.stage, RoutineStage::Complete {})),
        "{results:?}"
    );
    assert_eq!(
        results.iter().map(|r| r.hook.unwrap()).collect::<Vec<_>>(),
        [
            SessionStart,
            BeforeNewTarget,
            AfterNewTarget,
            AfterEachExposure,
            AfterEachExposure,
            AfterEachExposure,
            AfterTargetComplete,
            AfterEachTarget,
            BeforeNewTarget,
            AfterNewTarget,
            AfterEachExposure,
            AfterTargetComplete,
            AfterEachTarget,
            BeforeWait,
            AfterWait,
            SessionEnd,
        ]
    );
    assert!(
        results.last().unwrap().results[0]
            .result
            .to_lowercase()
            .contains("parked")
    );
    b.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn routine_failure_needs_operator_and_cannot_be_retried_as_a_light() {
    let b = Bench::new(all_night(), goals()).await;
    attach_routine(
        &b,
        vec![RoutineHook::BeforeNewTarget],
        vec![RoutineStep::CheckTracking {}],
    );
    b.director.start(ATTENDED).unwrap();
    let r = b
        .until(
            |r| matches!(&r.stage, PlanStage::Paused{reason:Some(why)} if why.contains("tracking")),
        )
        .await;
    assert_eq!(r.taken, 0);
    assert!(frames(&b.story()).is_empty());
    assert_eq!(routine_results(&b).len(), 1);
    assert!(matches!(
        routine_results(&b)[0].stage,
        RoutineStage::Failed { .. }
    ));
    refused(
        b.director.save_routines(RoutineBook {
            revision: 1,
            routines: vec![],
        }),
        "End the plan",
    );
    b.director.stop().unwrap();
    b.until(|r| r.stage.ended()).await;
    b.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn routine_wait_cannot_hold_up_parking_at_dawn() {
    // Allow the simulated target slew to settle even under load.
    // The 60 s routine must still be interrupted well before completion.
    let b = Bench::new(until_dawn(10_000), goals()).await;
    attach_routine(
        &b,
        vec![RoutineHook::AfterNewTarget],
        vec![RoutineStep::Wait { seconds: 60 }],
    );
    b.director.start(ATTENDED).unwrap();
    let r = tokio::time::timeout(Duration::from_secs(15), b.until(|r| r.stage.ended()))
        .await
        .unwrap();
    assert_eq!(r.taken, 0);
    assert!(b.mount().parked);
    assert!(matches!(r.stage, PlanStage::Done { .. }), "{r:?}");
    let results = routine_results(&b);
    assert_eq!(results.len(), 1, "{results:?}");
    assert!(
        matches!(results[0].stage, RoutineStage::Cancelled {}),
        "{results:?}"
    );
    b.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn recipe_rejects_unsupported_later_goals_before_unparking() {
    let b = Bench::new(all_night(), goals()).await;
    for (input, why) in [
        (json!({"readout_mode":12}), "readout mode 12"),
        (json!({"binning":{"x":3,"y":3}}), "binning 3×3"),
        (json!({"binning":{"x":2,"y":1}}), "square binning"),
        (json!({"gain":3000}), "gain"),
        (json!({"offset":900}), "offset"),
    ] {
        {
            let mut guard = b.guard.said();
            guard.cameras.insert("second", input);
            guard.plan_anew(|_| {});
        }
        let plan = b.director.refresh().await.unwrap().plan.unwrap();
        assert!(plan.goals[1].problem.is_some(), "{plan:?}");
        refused(b.director.start(ATTENDED), why);
    }
    {
        let mut guard = b.guard.said();
        guard.cameras.clear();
        guard.plan_anew(|goals| goals[1].angle = Some(30));
    }
    let plan = b.director.refresh().await.unwrap().plan.unwrap();
    assert_eq!(plan.goals[1].angle_degrees, Some(30.));
    refused(b.director.start(ATTENDED), "rotator");
    assert!(b.mount().parked);
    assert!(
        b.story()
            .iter()
            .all(|e| !matches!(e, JournalRecord::CommandIssued { .. }))
    );
    b.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn recipe_settings_and_solved_angle_reach_the_retried_light() {
    let mut wanted = goals();
    wanted[0].requested = 1;
    wanted[0].angle = Some(45);
    let b = Bench::configured(bench::MOUNT, all_night(), wanted, false, false, true).await;
    {
        let mut guard = b.guard.said();
        guard.cameras.insert(
            "first",
            json!({"binning":{"x":2,"y":2},"readout_mode":1, "gain":135,"offset":8}),
        );
        guard.plan_anew(|_| {});
    }
    let plan = b.director.refresh().await.unwrap().plan.unwrap();
    let first = &plan.goals[0];
    assert_eq!(
        (first.bin, first.readout_mode, first.gain, first.offset),
        (Some(2), Some(1), Some(135), Some(8))
    );
    b.director.start(ATTENDED).unwrap();
    b.until(waits_for_judgement).await;
    b.heard(|s| s.images.len() == 2).await;
    b.director.stop().unwrap();
    b.until(|r| r.stage.ended()).await;
    let story = b.story();
    let attempted = story
        .iter()
        .filter_map(|e| match e {
            JournalRecord::CommandIssued {
                command:
                    DeviceCommand::Expose {
                        image_type: ImageType::Light,
                        save: true,
                        settings: Some(s),
                        ..
                    },
                ..
            } => Some((s.bin, s.readout_mode, s.gain, s.offset)),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(
        attempted,
        [
            (Some(2), Some(1), Some(135), Some(8)),
            (Some(2), Some(1), Some(135), Some(8)),
            (Some(1), Some(0), Some(87), Some(32)),
        ]
    );
    assert_eq!(frames(&story), ["first", "second"]);
    for (_, data) in &b.guard.said().images {
        let fits = seiza_fits::FitsImage::from_bytes(data).unwrap();
        let target = fits.header_str("OBJECT").unwrap().trim_end();
        let values = ["XBINNING", "YBINNING", "READMODE", "GAIN", "OFFSET"]
            .map(|key| fits.header_f64(key).unwrap());
        match target {
            "M81" => {
                assert_eq!(values, [2., 2., 1., 135., 8.]);
                for key in ["ROTMECH", "PSFREQPA", "PSFSOLPA"] {
                    assert_eq!(fits.header_f64(key), Some(45.), "{key}");
                }
            }
            "M101" => {
                assert_eq!(values, [1., 1., 0., 87., 32.]);
                assert_eq!(fits.header_f64("PSFREQPA"), None);
                assert_eq!(fits.header_f64("PSFSOLPA"), None);
            }
            _ => panic!("{target}"),
        }
    }
    b.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn recipe_rechecks_the_angle_and_dispatch_after_a_slow_preparation() {
    for change in [false, true] {
        let mut wanted = goals();
        wanted.truncate(1);
        wanted[0].requested = 1;
        wanted[0].angle = Some(35);
        let b = Bench::new(all_night(), wanted).await;
        attach_routine(
            &b,
            vec![RoutineHook::AfterNewTarget],
            vec![RoutineStep::Wait { seconds: 2 }],
        );
        b.director.start(ATTENDED).unwrap();
        b.journaled(|story|story.iter().any(|e|matches!(e,JournalRecord::RoutineProgress{run} if matches!(run.stage,RoutineStage::Running{})))).await;
        if change {
            {
                let mut guard = b.guard.said();
                guard.plan_anew(|goals| goals[0].angle = Some(75));
                guard.readout = (2, 1);
            }
            let plan = b.director.refresh().await.unwrap().plan.unwrap();
            assert_eq!(plan.goals[0].angle_degrees, Some(75.));
        } else {
            b.rig
                .get("rotator")
                .unwrap()
                .command(DeviceCommand::Rotate { degrees: 63. })
                .await
                .unwrap();
        }
        b.until(waits_for_judgement).await;
        b.heard(|s| s.images.len() == 1).await;
        b.director.stop().unwrap();
        b.until(|r| r.stage.ended()).await;
        let story = b.story();
        assert_eq!(frames(&story), ["first"]);
        let looks = story
            .iter()
            .filter_map(|r| match r {
                JournalRecord::CenteringFinished { centering } => Some(centering.looks.len()),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(looks, [2, 2], "{looks:?}");
        let fits = seiza_fits::FitsImage::from_bytes(&b.guard.said().images[0].1).unwrap();
        let angle = if change { 75. } else { 35. };
        for key in ["ROTMECH", "PSFREQPA", "PSFSOLPA"] {
            assert_eq!(fits.header_f64(key), Some(angle), "{key}");
        }
        assert_eq!(
            fits.header_f64("READMODE"),
            Some(if change { 1. } else { 0. })
        );
        b.rig.shutdown(Duration::from_secs(5));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn recipe_rotator_reconnect_updates_unchanged_plan() {
    let mut wanted = goals();
    wanted[0].angle = Some(60);
    let b = Bench::new(all_night(), wanted).await;
    let before = b.guard.said().sent;
    let motor = b.rig.get("rotator").unwrap();
    for connected in [false, true] {
        b.unplugged.store(!connected, Ordering::SeqCst);
        tokio::time::timeout(Duration::from_secs(10), async {
            while (motor.snapshot().connection == Connection::Connected) != connected {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        let plan = b.director.refresh().await.unwrap().plan.unwrap();
        assert_eq!(plan.goals[0].problem.is_none(), connected, "{plan:?}");
        assert_eq!(b.guard.said().sent, before);
        if !connected {
            refused(b.director.start(ATTENDED), "rotator");
        }
    }
    b.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn absolute_hfr_holds_a_managed_plan_without_retrying_the_same_bad_focus() {
    let mut targets = goals();
    targets.truncate(1);
    let mut b = Bench::session(bench::MOUNT, all_night(), targets, true).await;
    capture_focus::Autofocus::new(b.rig.clone())
        .set_triggers(AutofocusTriggers {
            request: AutofocusRequest {
                camera: id("camera"),
                seconds: 0.1,
                step: 100,
                side: 4,
                save: false,
            },
            filter: false,
            degrees: None,
            minutes: None,
            hfr_percent: None,
            thermal: None,
            hfr_limit_px: Some(0.1),
        })
        .unwrap();
    b.restart(all_night()).await;
    b.director.refresh().await.unwrap();
    b.director.start(ATTENDED).unwrap();
    for resume in [false, true] {
        if resume {
            b.director.resume().unwrap();
        }
        let held = b
            .until(|r| paused(r) || r.stage.ended() || r.taken > 0)
            .await;
        assert!(paused(&held), "{held:?}");
        assert!(format!("{:?}", held.stage).contains("HFR"), "{held:?}");
        assert_eq!(held.taken, 0);
        assert_eq!(
            b.rig
                .journal()
                .recent_of("autofocus_finished", 10)
                .unwrap()
                .len(),
            1
        );
        assert!(b.guard.said().images.is_empty());
    }
    b.director.stop().unwrap();
    b.until(|r| r.stage.ended()).await;
    b.rig.shutdown(Duration::from_secs(5));
}
