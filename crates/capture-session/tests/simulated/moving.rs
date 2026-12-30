use super::*;
use capture_astro::ephemeris::{Ephemeris, install};

fn selected(b: &Bench) -> (Ephemeris, ExposureRequest) {
    let first = now_ms() / 60_000 * 60_000 - 25 * 60_000;
    let folder = b.dir.path().join("ephemerides");
    let table = install(&folder, &support::moving(first)).unwrap();
    b.rig.set_site(40., -75.);
    b.pointing.load_ephemerides(folder);
    let t = table.target(first).unwrap();
    let mut req = target(vec![step(None, 0.1, 1)]);
    let on = req.center_on.as_mut().unwrap();
    on.motion = t.motion;
    on.name = Some(t.name);
    on.ra_hours = t.ra_hours;
    on.dec_degrees = t.dec_degrees;
    (table, req)
}

#[tokio::test(flavor = "multi_thread")]
async fn moving_position_uses_the_light_midpoint_in_seiza_fits() {
    let b = bench(false, 0, &SOON).await;
    let (table, req) = selected(&b);
    let selected_ra = req.center_on.as_ref().unwrap().ra_hours;
    b.runs.start(req).unwrap();
    let run = b.until(|r| r.stage.ended()).await;
    assert_eq!(run.stage, ExposureStage::Done {});
    let journal = b
        .rig
        .journal()
        .captures(Some(&id("camera")), None, 1)
        .unwrap();
    let JournalRecord::FrameSaved {
        frame: Some(frame),
        file,
        ..
    } = &journal[0].record
    else {
        panic!()
    };
    let midpoint = frame.started_at_ms + (frame.exposure_seconds * 500.).round() as u64;
    let (expected, _) = table.position(midpoint).unwrap();
    let image = seiza_fits::FitsImage::open(&b.dir.path().join(file)).unwrap();
    let parts = image
        .header_str("OBJCTRA")
        .unwrap()
        .split_whitespace()
        .map(|n| n.parse::<f64>().unwrap())
        .collect::<Vec<_>>();
    let hours = parts[0] + parts[1] / 60. + parts[2] / 3600.;
    assert!(
        (hours * 15. - expected).abs() * 3600. < 0.08,
        "{hours} h vs {expected}°"
    );
    assert!((hours - selected_ra).abs() * 15. > 0.24);
    assert_eq!(image.header_str("OBJECT").unwrap().trim(), "Test Rock");
    b.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_light_must_fit_in_the_moving_table_before_any_slew() {
    let mut b = bench(false, 0, &SOON).await;
    let (table, mut req) = selected(&b);
    let end = table.end();
    b.runs = b.runs.with_clock(move || end - 2_000);
    req.steps[0].seconds = 5.;
    b.runs.start(req).unwrap();
    let run = b.until(|r| r.stage.ended()).await;
    assert_eq!(
        run.stage,
        ExposureStage::Limited {
            reason: "Refresh positions".into()
        }
    );
    assert!(b.centerings().is_empty() && b.files().is_empty());
    b.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread")]
async fn moving_horizon_and_pier_limits_are_checked_before_slewing() {
    for pier in [false, true] {
        let m = MountState {
            pier_side: Some(PierSide::East),
            sidereal_zero_ms: Some(capture_astro::sidereal_zero(11.9, now_ms())),
            ..MOUNT
        };
        let b = bench_with(m, false, 0, &SOON).await;
        let (_, req) = selected(&b);
        b.safety
            .set_clearance(
                MountLimits {
                    allow_assumed: true,
                    min_altitude: if pier { 0. } else { 80. },
                    pier: pier.then_some(PierLimits {
                        east_min: -2.,
                        east_max: 0.25,
                        west_min: -6.,
                        west_max: 0.25,
                    }),
                    ..Default::default()
                },
                (40., -75.),
            )
            .unwrap();
        refused(
            b.runs.start(req),
            if pier { "pier limit" } else { "Horizon" },
        );
        assert!(b.centerings().is_empty() && b.files().is_empty());
        b.rig.shutdown(Duration::from_secs(5));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn follow_a_verified_field_in_the_owned_guide_session() {
    let b = bench(true, 0, &SOON).await;
    let (table, mut request) = selected(&b);
    request.guide = guided(1, None).guide;
    let guide = request.guide.as_mut().unwrap();
    guide.follow_target = true;
    guide.settings.scale_arcsec = None;
    assert!(
        b.runs
            .start(request.clone())
            .unwrap_err()
            .to_string()
            .contains("guide scale")
    );
    request.guide.as_mut().unwrap().settings.scale_arcsec = Some(4.);
    let mut fixed = request.clone();
    fixed.center_on.as_mut().unwrap().motion = None;
    assert!(
        b.runs
            .start(fixed)
            .unwrap_err()
            .to_string()
            .contains("moving target")
    );
    request.steps[0].count = 2;
    request.steps[0].seconds = 0.5;
    b.runs.start(request).unwrap();
    let started = b
        .until(|run| {
            run.stage.ended()
                || matches!(run.stage, ExposureStage::Paused { .. })
                || matches!(
                    b.rig.get("camera").unwrap().snapshot().running,
                    Some(DeviceCommand::Expose { save: true, .. })
                )
        })
        .await;
    let guiding = b.guider.latest();
    assert!(
        matches!(started.stage, ExposureStage::Running {}),
        "{:?} · {guiding:?}",
        started.stage
    );
    let guiding = guiding.unwrap();
    let motion = guiding.motion.as_ref().unwrap();
    assert_eq!(motion.table, table.id());
    assert!(
        (450.0..550.0).contains(&motion.east_arcsec_hour),
        "{motion:?}"
    );
    let [x, y] = motion.camera_px_hour.unwrap();
    assert!(
        (x.hypot(y) - motion.east_arcsec_hour / 4.).abs() < 2.,
        "{motion:?}"
    );
    assert!(
        x < 0.,
        "A target moving east needs eastward corrections · {motion:?}"
    );
    b.runs.pause(&id("camera")).unwrap();
    let (paused, _) = b.paused().await;
    assert_eq!(paused.taken, [1]);
    b.no_guiding().await;
    b.runs.resume(&id("camera")).unwrap();
    let done = b
        .until(|r| r.stage.ended() || matches!(r.stage, ExposureStage::Paused { .. }))
        .await;
    assert_eq!(done.stage, ExposureStage::Done {});
    assert_eq!(done.taken, [2]);
    b.no_guiding().await;
    assert_ne!(
        guiding.started_at_ms,
        b.guider.latest().unwrap().started_at_ms
    );
    assert!(b.mount().tracking);
}

#[tokio::test(flavor = "multi_thread")]
async fn follow_never_takes_a_sky_or_camera_from_an_independent_guider() {
    let b = bench(false, 0, &SOON).await;
    let (table, mut request) = selected(&b);
    let guide = guiding();
    for when in [table.start(), table.start() + 1000, table.end() - 1] {
        let motion = capture_guide::guide_motion(&table, &guide, when).unwrap();
        assert!(motion.east_arcsec_hour > 0. && motion.camera_px_hour.is_none());
    }
    for when in [table.start() - 1, table.end(), table.end() + 1] {
        assert!(capture_guide::guide_motion(&table, &guide, when).is_err());
    }
    let started = b
        .guider
        .start(GuideRequest {
            settings: guide,
            recalibrate: false,
        })
        .unwrap();
    request.guide = guided(1, None).guide;
    request.guide.as_mut().unwrap().follow_target = true;
    refused(
        b.runs.start(request),
        "Stop guiding before changing targets",
    );
    assert!(b.centerings().is_empty());
    let live = b.guider.latest().unwrap();
    assert_eq!(live.started_at_ms, started.started_at_ms);
    assert!(!live.stage.ended() && live.motion.is_none());
    assert!(b.guider.stop());
    b.no_guiding().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_moving_target_requires_good_calibration_even_with_the_default_warning_policy() {
    let b = bench(true, 0, &SOON).await;
    b.guide_skew.store(true, Ordering::SeqCst);
    let (_, mut request) = selected(&b);
    request.guide = guided(1, None).guide;
    request.guide.as_mut().unwrap().follow_target = true;
    b.runs.start(request).unwrap();
    let held = b
        .until(|r| matches!(r.stage, ExposureStage::Paused { .. }) || r.stage.ended())
        .await;
    assert!(
        matches!(&held.stage, ExposureStage::Paused { reason: Some(why) } if why.contains("calibration")),
        "{:?}",
        held.stage
    );
    assert_eq!(held.taken, [0]);
    b.no_guiding().await;
}
