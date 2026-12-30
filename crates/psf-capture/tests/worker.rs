//! The analysis worker as its own process, through the real executable.

use capture_astro::j2000;
use capture_device::images::Exposure;
use capture_device::{Analyst, Driver, Frame, Interrupt, Sensor, Shot, frame};
use capture_driver_sim::SimCamera;
use capture_imaging::sky::Sky;
use capture_imaging::worker::{Deadline, Worker};
use capture_types::{
    Backend, Connection, DeviceClass, DeviceCommand, DeviceId, DeviceState, DeviceSummary,
    ImageType, MountState, PlateSolution, PositionState,
};
use seiza::blind::{BlindIndex, BlindParams};
use seiza::catalog::{TileCatalog, TileSetBuilder};
use std::path::Path;
use std::time::{Duration, Instant};

const PROGRAM: &str = env!("CARGO_BIN_EXE_psf-capture");

/// A sky with one star.
fn sky() -> Frame {
    let (width, height) = (320_usize, 240_usize);
    let mut pixels = Vec::new();
    for y in 0..height {
        for x in 0..width {
            let r2 = (x as f64 - 150.0).powi(2) + (y as f64 - 100.0).powi(2);
            let noise = (x * 31 + y * 17) % 13;
            pixels.push((600.0 + 20_000.0 * (-r2 / 8.0).exp()) as u16 + noise as u16);
        }
    }
    let shot = Shot {
        sequence: 1,
        seconds: 1.0,
        image_type: ImageType::Light,
        started_at_ms: 0,
        sensor: Sensor::default(),
    };
    Frame::new(width, height, pixels, shot).unwrap()
}

fn worker(program: &str, arguments: &[&str], base: Duration) -> Worker {
    let arguments = arguments.iter().map(Into::into).collect();
    let deadline = Deadline {
        base,
        per_megapixel: Duration::ZERO,
    };
    Worker::new(program.into(), arguments, deadline)
}

fn kill(process: u32) {
    let process = process.to_string();
    let mut command = if cfg!(windows) {
        let mut command = std::process::Command::new("taskkill");
        command.args(["/F", "/PID", &process]);
        command
    } else {
        let mut command = std::process::Command::new("kill");
        command.args(["-9", &process]);
        command
    };
    assert!(command.output().unwrap().status.success());
}

#[test]
fn worker_and_in_process_use_each_rigs_star_profile_even_in_focus_mode() {
    use capture_device::InProcess;
    use capture_types::StarProfile::*;
    let mut sky = sky();
    let mut worker = worker(PROGRAM, &["worker"], Duration::from_secs(30));
    for kind in [ImageType::Light, ImageType::Focus] {
        sky.summary.image_type = kind;
        for profile in [WideField, LongFocal, Standard] {
            sky.metadata.optics.star_profile = Some(profile);
            let here = InProcess.analyse(&sky).unwrap();
            assert_eq!(here.star_profile, profile);
            let there = worker.analyse(&sky).unwrap();
            assert_eq!(there, here);
        }
    }
}

#[test]
fn a_worker_measures_as_the_daemon_would_and_is_replaced_when_it_dies() {
    let sky = sky();
    let here = frame::measure(sky.width, sky.height, &sky.pixels, None, false).unwrap();
    assert_eq!(here.stars.len(), 1, "{here:?}");

    let mut worker = worker(PROGRAM, &["worker"], Duration::from_secs(30));
    assert_eq!(worker.process(), None, "none until it is needed");
    assert_eq!(worker.analyse(&sky), Ok(here.clone()));
    let first = worker.process().unwrap();
    assert_eq!(worker.analyse(&sky), Ok(here.clone()));
    assert_eq!(worker.process(), Some(first), "kept for the next frame");

    kill(first);
    let started = Instant::now();
    while worker.process().is_some() {
        assert!(started.elapsed() < Duration::from_secs(20), "still alive");
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(worker.analyse(&sky), Ok(here));
    assert!(worker.process().is_some_and(|p| p != first));
}

#[test]
fn a_worker_that_hangs_is_ended_and_one_that_cannot_start_says_so() {
    // it takes the request, or as much as the pipe holds, and says nothing
    let (program, arguments): (_, &[&str]) = if cfg!(windows) {
        ("ping", &["-n", "60", "127.0.0.1"])
    } else {
        ("sleep", &["60"])
    };
    let started = Instant::now();
    let mut hung = worker(program, arguments, Duration::from_millis(500));
    let late = hung.analyse(&sky()).unwrap_err();
    // ping talks, which is no reply either
    assert!(
        late.contains("did not finish") || (cfg!(windows) && late.contains("ended early")),
        "{late}"
    );
    assert!(started.elapsed() < Duration::from_secs(20));
    assert_eq!(hung.process(), None);

    // one that ends with the frame in hand
    let mut gone = worker(PROGRAM, &["--version"], Duration::from_secs(30));
    let ended = gone.analyse(&sky()).unwrap_err();
    assert!(ended.contains("ended early"), "{ended}");

    let mut none = worker("no-such-program", &[], Duration::from_secs(5));
    assert!(
        none.analyse(&sky())
            .unwrap_err()
            .contains("could not start")
    );
}

/// Writes a star catalog and blind index of made-up stars around a place.
fn made_up_catalog(folder: &Path, (ra, dec): (f64, f64)) {
    let mut random = 7_u64;
    let mut next = || {
        random = random
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (random >> 11) as f64 / (1_u64 << 53) as f64
    };
    let mut stars = TileSetBuilder::new(180, 2025.5, "made up");
    for _ in 0..20_000 {
        let (x, y, m) = (next() - 0.5, next() - 0.5, next());
        stars.add(ra + x * 16.0, dec + y * 12.0, (4.0 + m * 8.5) as f32);
    }
    let path = folder.join("stars-gaia.bin");
    stars.write_to(&path).unwrap();
    let stars = TileCatalog::open(&path).unwrap();
    BlindIndex::build(&stars, &BlindParams::default())
        .write_to(&folder.join("blind-gaia16.idx"))
        .unwrap();
}

/// A mount that says it is at (J-now) hours and degrees.
fn mount_at(ra_hours: f64, dec_degrees: f64) -> MountState {
    MountState {
        model: None,
        ra_hours,
        dec_degrees,
        pier_side: None,
        position_state: PositionState::Assumed,
        tracking: true,
        slewing: false,
        parked: false,
        at_home: false,
        homing: capture_types::Homing::Search,
        controls: None,
        can_set_home: true,
        can_guide: true,
        guide_rate: None,
        sidereal_zero_ms: None,
        fault: None,
    }
}

#[test]
fn a_worker_solves_the_frame_it_measured() {
    let folder = tempfile::tempdir().unwrap();
    made_up_catalog(folder.path(), (150.0, 40.0));
    let catalogs = folder.path().to_str().unwrap();
    let start = || {
        let arguments = ["worker", "--catalogs", catalogs];
        worker(PROGRAM, &arguments, Duration::from_secs(60))
    };

    // 3′ north and 1.5′ east of where the mount says
    let (size, scale) = ((900, 700), 3.8);
    let truth = mount_at(10.0, 40.0);
    let expose = |scale: f64| {
        let sky = Sky::open(Some(folder.path())).unwrap();
        let seen = truth.clone();
        let view = move || {
            let stars = sky.stars(&seen, frame::now_ms(), (90.0, 180.0), scale, size);
            let flux = |m: f64| 1e6 * 10_f64.powf(-0.4 * (m - 8.0));
            Some(
                stars
                    .iter()
                    .map(|s| (s.x, s.y, flux(s.magnitude)))
                    .collect(),
            )
        };
        let mut camera = SimCamera::new(900, 700).looking_at(Box::new(view));
        let look = DeviceCommand::look(1.0);
        camera.command(&look, &Interrupt::default()).unwrap();
        camera.frame().unwrap()
    };
    let frame = expose(scale);

    let id = DeviceId::new("camera");
    let solve_frame = |worker: &mut Worker, mount: Option<MountState>, frame: &Frame| {
        let path: Vec<_> = mount
            .map(|mount| DeviceSummary {
                network: None,
                id: DeviceId::new("mount"),
                class: DeviceClass::Mount,
                name: "mount".into(),
                backend: Backend::Simulator,
                connection: Connection::Connected,
                running: None,
                home: None,
                position_check: None,
                running_since_ms: None,
                state: Some(DeviceState::Mount(mount)),
                age_ms: Some(0),
                held_by: None,
                reservation: None,
                looks_through: Vec::new(),
            })
            .into_iter()
            .collect();
        worker.analyse(frame).unwrap();
        worker.solve(&Exposure {
            camera: &id,
            frame,
            before: &path,
            after: &path,
            folder: None,
            object: None,
        })
    };
    let solve = |w: &mut Worker, m| solve_frame(w, m, &frame);
    let right = |s: &PlateSolution| {
        assert!((s.scale_arcsec - scale).abs() < 0.01, "{s:?}");
        let up = s.rotation_degrees;
        assert!(up.min(360.0 - up) < 0.1 && !s.mirrored, "{s:?}");
        assert!(s.matched_stars > 30 && s.rms_arcsec < scale, "{s:?}");
    };

    // nothing is known at first
    let mut first = start();
    let blind = solve(&mut first, None).unwrap();
    right(&blind);
    assert_eq!(blind.mount_offset_arcsec, None);

    // then the mount's place, and the scale from before
    let hinted = solve(&mut first, Some(truth.clone())).unwrap();
    right(&hinted);
    let off = hinted.mount_offset_arcsec.unwrap();
    assert!((off - 90_f64.hypot(180.0)).abs() < 6.0, "{off}");
    let says = j2000(truth.ra_hours, truth.dec_degrees, frame::now_ms());
    let north = (hinted.dec_degrees - says.1) * 3600.0;
    let east = (hinted.ra_hours * 15.0 - says.0) * says.1.to_radians().cos() * 3600.0;
    assert!((north - 180.0).abs() < 6.0, "{north}");
    assert!((east - 90.0).abs() < 6.0, "{east}");
    assert!((hinted.ra_hours - blind.ra_hours).abs() < 1e-3);
    assert!((hinted.dec_degrees - blind.dec_degrees).abs() < 1e-2);

    // a mount that is lost does not spoil it
    let lost = solve(&mut first, Some(mount_at(3.0, -20.0))).unwrap();
    right(&lost);
    assert!(lost.mount_offset_arcsec.unwrap() > 3600.0 * 60.0);

    // one that does not know its place gives no hint, but how far off it is
    // may show that it was right after all
    let unknown = MountState {
        position_state: PositionState::Unknown,
        ..truth.clone()
    };
    let doubted = solve(&mut first, Some(unknown)).unwrap();
    right(&doubted);
    let off = doubted.mount_offset_arcsec.unwrap();
    assert!((off - 90_f64.hypot(180.0)).abs() < 6.0, "{off}");

    // where the whole sky cannot be searched, the mount's place will do
    std::fs::remove_file(folder.path().join("blind-gaia16.idx")).unwrap();
    let mut second = start();
    assert!(solve(&mut second, None).is_err());
    right(&solve(&mut second, Some(truth.clone())).unwrap());

    // A two-by-two image and an unbinned crop of the same width, taken
    // with the same optics. No blind index can rescue a wrong guess here.
    let optical = |mut f: Frame, bin| {
        f.sensor.pixel_um = Some(3.8);
        f.metadata.optics.focal_length_mm = Some(412.53);
        f.sensor.readout = Some(capture_types::Readout {
            bin,
            readout_mode: 0,
            region: capture_types::Region {
                x: 0,
                y: 0,
                width: 900,
                height: 700,
            },
        });
        f
    };
    let mut third = start();
    let mut binned = optical(frame.clone(), 2);
    right(&solve_frame(&mut third, Some(truth.clone()), &binned).unwrap());
    let crop = optical(expose(scale / 2.), 1);
    let narrow = solve_frame(&mut third, Some(truth.clone()), &crop).unwrap();
    assert!(
        (narrow.scale_arcsec - scale / 2.).abs() < 0.01,
        "{narrow:?}"
    );
    assert!(narrow.matched_stars >= 12);

    // The focal length was entered with an extra zero. A trusted
    // position still lets the ladder find the real field.
    binned.metadata.optics.focal_length_mm = Some(4125.3);
    assert!(solve_frame(&mut start(), None, &binned).is_err());
    right(&solve_frame(&mut start(), Some(truth), &binned).unwrap());
}

#[test]
fn previews_match_in_process_and_recover_without_interrupting_analysis() {
    use capture_imaging::preview::{MAX_SIDE, View};
    let mut frame = sky();
    frame.sensor.bayer = Some("GRBG");
    let mut analyst = worker(PROGRAM, &["worker"], Duration::from_secs(30));
    let mut renderer = worker(PROGRAM, &["worker"], Duration::from_secs(30));
    let stats = analyst.analyse(&frame).unwrap();
    let measuring = analyst.process().unwrap();
    assert!(
        renderer
            .preview(&frame, View::tile(300, 1, 50, 50, false), MAX_SIDE)
            .is_err()
    );
    assert!(renderer.process().is_none());
    for view in [
        View::default(),
        View::tile(1, 7, 100, 85, true),
        View::tile(295, 231, 25, 9, false),
    ] {
        let here = view.render(&frame, 128).unwrap();
        let bytes = renderer.preview(&frame, view, 128).unwrap();
        assert_eq!(here.len(), bytes.len());
        assert!(here == bytes);
    }
    let pid = renderer.process().unwrap();
    assert_ne!(pid, measuring);
    #[cfg(target_os = "linux")]
    {
        let nice = |pid| {
            let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap();
            stat.rsplit_once(')')
                .unwrap()
                .1
                .split_whitespace()
                .nth(16)
                .unwrap()
                .parse::<i32>()
                .unwrap()
        };
        let base = nice(std::process::id());
        for child in [pid, measuring] {
            assert_eq!(nice(child), (base + 10).min(19));
        }
    }
    kill(pid);
    let started = Instant::now();
    while renderer.process().is_some() {
        assert!(started.elapsed() < Duration::from_secs(20));
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(renderer.preview(&frame, View::default(), MAX_SIDE).is_ok());
    assert_ne!(renderer.process(), Some(pid));
    assert_eq!(analyst.process(), Some(measuring));
    assert_eq!(analyst.analyse(&frame).unwrap(), stats);
}
