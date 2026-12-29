use super::*;

fn ridge(bench: &Bench, ahead: u64) {
    let on = target(vec![]).center_on.unwrap();
    let time = now_ms() + ahead * 1000;
    let (ra, dec) = capture_astro::apparent((on.ra_hours * 15., on.dec_degrees), time);
    let ha = capture_astro::hour_angle(ra, bench.mount().sidereal_zero_ms.unwrap(), time);
    let az = capture_astro::horizontal_at_angle(35., ha, dec).0;
    let limits = MountLimits {
        allow_assumed: true,
        horizon: vec![
            HorizonPoint {
                azimuth: az - 0.08,
                altitude: 0.,
            },
            HorizonPoint {
                azimuth: az,
                altitude: 85.,
            },
            HorizonPoint {
                azimuth: az + 0.08,
                altitude: 0.,
            },
        ],
        ..Default::default()
    };
    bench.safety.set_clearance(limits, (35., 0.)).unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_ridge_during_the_untracked_wait_pauses_before_the_flip() {
    let (b, _) = rehearsal_bench(false).await;
    ridge(&b, 30);
    let run = ExposureRequest {
        flip: flips(420., Some(365.)),
        ..target(vec![step(None, 90., 1)])
    };
    b.runs.start(run).unwrap();
    let (paused, reason) = b.paused().await;
    let why = reason.unwrap();
    assert!(
        why.contains("Flip wait") && why.contains("Horizon"),
        "{why}"
    );
    assert_eq!(paused.taken, [0]);
    assert!(b.flipped().is_empty() && b.files().is_empty() && b.centerings().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn the_next_light_must_also_clear_the_horizon_after_the_flip() {
    let (b, _) = rehearsal_bench(false).await;
    ridge(&b, 30);
    let run = ExposureRequest {
        flip: flips(0., None),
        ..target(vec![step(None, 90., 1)])
    };
    b.runs.start(run).unwrap();
    let (paused, reason) = b.paused().await;
    let why = reason.unwrap();
    assert!(
        why.contains("After flip") && why.contains("Horizon"),
        "{why}"
    );
    assert_eq!(paused.taken, [0]);
    assert!(b.flipped().is_empty() && b.files().is_empty() && b.centerings().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn flip_rehearsal_rejects_a_blocked_destination_pier_side() {
    let (b, request) = rehearsal_bench(false).await;
    let limits = MountLimits {
        allow_assumed: true,
        pier: Some(PierLimits {
            west_min: -12.,
            west_max: 0.5,
            east_min: 0.25,
            east_max: 12.,
        }),
        ..Default::default()
    };
    b.safety.set_clearance(limits, (35., 0.)).unwrap();
    refused(
        b.runs.rehearsal(FlipCommand::Preview {
            request: request.clone(),
        }),
        "After flip · East pier limit",
    );
    refused(
        b.runs.rehearsal(FlipCommand::Start {
            request,
            expected_side: PierSide::West,
        }),
        "East pier limit",
    );
    assert!(b.flipped().is_empty() && b.files().is_empty() && b.centerings().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_queued_flip_checks_the_tracked_interval_before_accepting_the_action() {
    let b = crossing_in(60.).await;
    ridge(&b, 30);
    let camera = id("camera");
    b.runs
        .start(ExposureRequest {
            flip: flips(1., Some(-1.)),
            ..target(vec![step(None, 0.4, 5)])
        })
        .unwrap();
    b.until(|r| r.taken[0] == 1).await;
    refused(
        b.runs.queue_action(&camera, RunAction::Flip),
        "Before flip · Horizon",
    );
    assert!(b.run("camera").unwrap().action_next.is_none());
    b.runs.end(&camera).unwrap();
    b.until(|run| run.stage.ended()).await;
    assert!(b.flipped().is_empty());
    b.rig.shutdown(Duration::from_secs(5));
}

pub(super) fn clear(b: &Bench) {
    b.safety
        .set_clearance(
            MountLimits {
                allow_assumed: true,
                ..Default::default()
            },
            (35., 0.),
        )
        .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn equipment_stop_during_a_clear_wait_keeps_the_run_paused_until_resume() {
    let b = crossing_in(30.).await;
    clear(&b);
    let camera = id("camera");
    b.runs
        .start(ExposureRequest {
            flip: flips(1., None),
            ..target(vec![step(None, 45., 1)])
        })
        .unwrap();
    b.until(AWAITS).await;
    b.command("camera", DeviceCommand::Abort {}).await;
    let (paused, why) = b.paused().await;
    assert!(why.unwrap().contains("stopped the equipment"));
    assert_eq!(paused.taken, [0]);
    b.runs.resume(&camera).unwrap();
    b.until(AWAITS).await;
    b.runs.end(&camera).unwrap();
    let run = b.until(|run| run.stage.ended()).await;
    assert_eq!(run.taken, [0]);
    assert!(b.flipped().is_empty() && b.files().is_empty() && b.centerings().is_empty());
    b.rig.shutdown(Duration::from_secs(5));
}
