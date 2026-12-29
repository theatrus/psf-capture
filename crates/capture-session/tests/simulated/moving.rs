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
