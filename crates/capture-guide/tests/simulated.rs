//! Guiding a simulated mount that drifts, whose pulses move the stars that
//! the guide camera sees.

use capture_device::{DeviceError, Driver, DriverInfo, Interrupt, OwnerConfig, Rig, not_for};
use capture_driver_sim::SimCamera;
use capture_guide::Guider;
use capture_types::*;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

fn id(id: &str) -> DeviceId {
    DeviceId::new(id)
}

/// Pixels a pulse moves the star, for each millisecond: half the sidereal
/// rate at 4″ a pixel.
const RATE: f64 = 7.5 / 4.0 / 1000.0;
/// How long a guide exposure is.
const SECONDS: f64 = 0.01;
/// How the camera is turned on the sky.
const TURNED: f64 = 0.5;

/// The sky, as the camera sees it.
struct Sky {
    /// Where the mount has moved the stars, in pixels west and north.
    at: (f64, f64),
    /// How far they drift with every frame.
    drift: (f64, f64),
    clouds: bool,
    /// Non-perpendicular axes for calibration checks.
    shear: f64,
    /// The mount ignores pulses.
    stuck: bool,
    guide_rate: f64,
    /// The mount has flipped, and the camera is upside down.
    flipped: bool,
    longest: u32,
}

struct Mount {
    sky: Arc<Mutex<Sky>>,
    state: MountState,
}

impl Driver for Mount {
    fn info(&self) -> DriverInfo {
        DriverInfo {
            class: DeviceClass::Mount,
            name: "The mount".into(),
            backend: Backend::Simulator,
        }
    }
    fn state(&mut self) -> Result<DeviceState, DeviceError> {
        let sky = self.sky.lock().unwrap();
        self.state.guide_rate = Some(sky.guide_rate);
        self.state.pier_side = Some(match sky.flipped {
            true => PierSide::East,
            false => PierSide::West,
        });
        Ok(DeviceState::Mount(self.state.clone()))
    }
    fn command(&mut self, command: &DeviceCommand, _: &Interrupt) -> Result<(), DeviceError> {
        match *command {
            // the pulse is over at once, so that the tests are too
            DeviceCommand::PulseGuide {
                direction,
                milliseconds,
            } => {
                let mut sky = self.sky.lock().unwrap();
                sky.longest = sky.longest.max(milliseconds);
                if sky.stuck {
                    return Ok(());
                }
                let far = f64::from(milliseconds) * RATE;
                match direction {
                    GuideDirection::West => sky.at.0 += far,
                    GuideDirection::East => sky.at.0 -= far,
                    GuideDirection::North => sky.at.1 += far,
                    GuideDirection::South => sky.at.1 -= far,
                }
            }
            DeviceCommand::Slew { .. } | DeviceCommand::Abort {} => {}
            DeviceCommand::Tracking { enabled } => self.state.tracking = enabled,
            DeviceCommand::Park {} => self.state.parked = true,
            DeviceCommand::Unpark {} => self.state.parked = false,
            _ => return Err(not_for(DeviceClass::Mount, command)),
        }
        Ok(())
    }
}

struct Bench {
    rig: Arc<Rig>,
    guider: Guider,
    sky: Arc<Mutex<Sky>>,
}

async fn bench() -> Bench {
    let sky = Arc::new(Mutex::new(Sky {
        at: (0.0, 0.0),
        drift: (0.03, -0.02),
        clouds: false,
        stuck: false,
        shear: 0.0,
        guide_rate: 0.5,
        flipped: false,
        longest: 0,
    }));
    let seen = sky.clone();
    let camera = SimCamera::new(320, 240)
        .in_real_time()
        .looking_at(Box::new(move || {
            let mut sky = seen.lock().unwrap();
            let drift = sky.drift;
            sky.at.0 += drift.0;
            sky.at.1 += drift.1;
            if sky.clouds {
                return Some(Vec::new());
            }
            let over = if sky.flipped {
                std::f64::consts::PI
            } else {
                0.0
            };
            let (sin, cos) = (TURNED + over).sin_cos();
            let (x, y) = sky.at;
            let x = x + y * sky.shear;
            let (dx, dy) = (x * cos - y * sin, x * sin + y * cos);
            // the camera makes them fainter for a short exposure
            let stars = [(150.0, 110.0, 60_000.0), (90.0, 160.0, 25_000.0)];
            Some(
                stars
                    .map(|(x, y, flux)| (x + dx, y + dy, flux / SECONDS))
                    .into(),
            )
        }));
    let mount = Mount {
        sky: sky.clone(),
        state: MountState {
            model: None,
            ra_hours: 1.0,
            dec_degrees: 0.0,
            position_state: PositionState::Assumed,
            pier_side: Some(PierSide::West),
            tracking: true,
            slewing: false,
            parked: false,
            at_home: false,
            homing: Homing::Search,
            controls: None,
            can_set_home: true,
            can_guide: true,
            guide_rate: None,
            sidereal_zero_ms: None,
            fault: None,
        },
    };
    let mut rig = Rig::in_memory().unwrap();
    let devices: [(&str, Box<dyn Driver>); 3] = [
        ("camera", Box::new(camera)),
        ("mount", Box::new(mount)),
        ("other", Box::new(SimCamera::new(64, 48))),
    ];
    for (name, driver) in devices {
        let config = OwnerConfig {
            poll_interval: Duration::from_millis(5),
            ..OwnerConfig::default()
        };
        rig.add(id(name), driver, config).unwrap();
    }
    rig.set_light_path(id("camera"), vec![id("mount")]);
    for device in rig.devices() {
        assert!(device.settled(Duration::from_secs(5)).await);
    }
    let rig = Arc::new(rig);
    Bench {
        guider: Guider::new(rig.clone()),
        rig,
        sky,
    }
}

fn request() -> GuideRequest {
    GuideRequest {
        settings: GuideSettings {
            scale_arcsec: Some(4.0),
            settle_seconds: 0,
            settle_within_seconds: 20,
            ..GuideSettings::new(id("camera"), SECONDS)
        },
        recalibrate: false,
    }
}

impl Bench {
    /// Guides until it has settled.
    async fn guiding(&self) -> Guiding {
        self.guider.start(request()).unwrap();
        let guiding = self.settled(0).await;
        assert_eq!(guiding.stage, GuideStage::Guiding {}, "{guiding:?}");
        guiding
    }

    async fn settled(&self, before: u64) -> Guiding {
        let settled = self.guider.settled(before);
        tokio::time::timeout(Duration::from_secs(60), settled)
            .await
            .expect("it settles or ends")
            .unwrap()
    }

    /// Waits until it stands as `is` says.
    async fn until(&self, is: impl Fn(&Guiding) -> bool) -> Guiding {
        let look = async {
            loop {
                match self.guider.latest() {
                    Some(guiding) if is(&guiding) => return guiding,
                    _ => tokio::time::sleep(Duration::from_millis(5)).await,
                }
            }
        };
        tokio::time::timeout(Duration::from_secs(60), look)
            .await
            .unwrap_or_else(|_| panic!("{:?}", self.guider.latest()))
    }

    /// How it ended, with everything let go.
    async fn over(&self) -> GuideStage {
        let ended = self.until(|g| g.stage.ended()).await;
        for device in self.rig.devices() {
            assert_eq!(device.snapshot().held_by, None);
        }
        // and as the journal has it, without the steps
        let journaled = Guider::new(self.rig.clone()).latest().unwrap();
        assert_eq!((&journaled.stage, journaled.steps.len()), (&ended.stage, 0));
        ended.stage
    }

    async fn mount(&self, command: DeviceCommand) {
        let mount = self.rig.get("mount").unwrap();
        mount.command(command).await.unwrap();
    }

    /// The journal's entries of one kind.
    fn journaled(&self, is: impl Fn(&JournalRecord) -> bool) -> Vec<JournalRecord> {
        let entries = self.rig.journal().recent(None, 500).unwrap();
        entries
            .into_iter()
            .map(|entry| entry.record)
            .filter(|record| is(record))
            .collect()
    }

    fn calibrations(&self) -> usize {
        self.journaled(|r| matches!(r, JournalRecord::GuidingCalibrated { .. }))
            .len()
    }
}

fn refused<T: std::fmt::Debug>(result: Result<T, DeviceError>, why: &str) {
    match result {
        Err(DeviceError::Rejected(e)) => assert!(e.contains(why), "{e}"),
        other => panic!("{other:?}"),
    }
}

fn failed(stage: GuideStage, why: &str) {
    match stage {
        GuideStage::Failed { reason } => assert!(reason.contains(why), "{reason}"),
        other => panic!("{other:?}"),
    }
}

/// How many guide logs there are.
fn logs(folder: &Path) -> usize {
    std::fs::read_dir(folder.join("logs")).unwrap().count()
}

#[tokio::test(flavor = "multi_thread")]
async fn rotation_invalidates_the_previous_guide_calibration() {
    let bench = bench().await;
    let first = bench.guiding().await.calibration.unwrap();
    bench.guider.stop();
    bench.over().await;
    bench
        .rig
        .record(JournalRecord::CameraTurned { by: Some(42.) })
        .unwrap();
    let second = bench.guiding().await.calibration.unwrap();
    assert_ne!(first.made_at_ms, second.made_at_ms);
    assert_eq!(bench.calibrations(), 2);
    bench.guider.stop();
    bench.over().await;
    bench.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread")]
async fn it_calibrates_once_and_holds_the_star() {
    let bench = bench().await;
    let folder = tempfile::tempdir().unwrap();
    bench.guider.keep_in(folder.path().to_path_buf());
    let guiding = bench.guiding().await;
    let made = guiding.calibration.expect("it calibrated");
    assert_eq!(made.problem, None);
    let rate = RATE * 1000.0;
    assert!((made.ra_rate / rate - 1.0).abs() < 0.1, "{made:?}");
    assert!(
        (made.dec_rate.unwrap() / rate - 1.0).abs() < 0.1,
        "{made:?}"
    );
    // east is the other way than west
    let turned = TURNED.to_degrees();
    assert!((made.ra_degrees - turned + 180.0).abs() < 5.0, "{made:?}");
    assert!((made.dec_degrees - turned - 90.0).abs() < 5.0, "{made:?}");

    // it drifts by several pixels meanwhile, and is brought back
    let guiding = bench
        .until(|g| g.rms.is_some_and(|rms| rms.steps >= 100))
        .await;
    let inspection = bench.guider.inspect(&id("camera")).unwrap();
    assert_eq!(inspection.source, StarSource::Locked);
    let star = inspection.star().unwrap();
    // The setup exposure came first. A newer exposure may already have
    // arrived by the time the browser asks for the step.
    let session_frame = inspection.frame.summary.sequence - 1;
    let published = bench
        .until(|g| g.steps.iter().any(|s| u64::from(s.frame) == session_frame))
        .await;
    let matched = published
        .steps
        .iter()
        .find(|s| u64::from(s.frame) == session_frame)
        .unwrap();
    assert_eq!((star.snr, star.hfd), (matched.snr, matched.hfd));
    let rms = guiding.rms.unwrap();
    assert!(rms.total < 0.5, "{rms:?}");
    assert!(guiding.steps.len() <= GUIDE_STEPS);
    let east = guiding.steps.iter().map(|s| s.ra_pulse_ms).sum::<i32>();
    let north = guiding.steps.iter().map(|s| s.dec_pulse_ms).sum::<i32>();
    assert!(east > 0 && north > 0, "it drifts the other way");
    assert!(bench.sky.lock().unwrap().longest <= LONGEST_PULSE_MS);
    refused(bench.guider.start(request()), "already");
    assert!(bench.guider.stop());
    assert_eq!(bench.over().await, GuideStage::Ended {});
    assert!(!bench.guider.stop());
    assert_eq!((bench.calibrations(), logs(folder.path())), (1, 1));
    let path = std::fs::read_dir(folder.path().join("logs"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let recorded = std::fs::read_to_string(&path).unwrap();
    let parsed = tomoshibi::guide_log::GuideLog::parse(&recorded);
    let block = &parsed.sessions[0];
    assert_eq!(block.settings.exposure_ms, Some(SECONDS * 1000.));
    assert_eq!(block.settings.pixel_scale, request().settings.scale_arcsec);
    let report = capture_guide::replay::replay(&path, capture_guide::replay::TOLERANCE).unwrap();
    let report = serde_json::to_value(report).unwrap();
    assert!(report["sessions"][0]["samples"].as_u64().unwrap() > 0);

    // another night, by another process
    let other = Guider::new(bench.rig.clone());
    other.keep_in(folder.path().to_path_buf());
    let bench = Bench {
        guider: other,
        ..bench
    };
    let again = bench.guiding().await.calibration.unwrap();
    assert_eq!(
        (again.made_at_ms, bench.calibrations()),
        (made.made_at_ms, 1)
    );
    bench.guider.stop();
    bench.over().await;

    // a mount set to another guide rate moves otherwise
    bench.sky.lock().unwrap().guide_rate = 0.8;
    tokio::time::sleep(Duration::from_millis(100)).await;
    bench.guiding().await;
    assert_eq!(bench.calibrations(), 2);
    bench.guider.stop();
    bench.over().await;
    let recalibrate = GuideRequest {
        recalibrate: true,
        ..request()
    };
    bench.guider.start(recalibrate).unwrap();
    bench.settled(0).await;
    assert_eq!(bench.calibrations(), 3);
    bench.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_dither_moves_the_star_and_settles() {
    let bench = bench().await;
    refused(bench.guider.dither(3.0).await, "Nothing is guiding");
    bench.guiding().await;
    refused(bench.guider.dither(0.0).await, "pixels");
    let was = bench.sky.lock().unwrap().at;
    let mut settles = 0;
    let mut moved: f64 = 0.0;
    for _ in 0..3 {
        settles = bench.guider.dither(6.0).await.unwrap();
        let guiding = bench.settled(settles).await;
        assert_eq!(guiding.stage, GuideStage::Guiding {});
        let at = bench.sky.lock().unwrap().at;
        moved = moved.max((at.0 - was.0).hypot(at.1 - was.1));
    }
    assert_eq!(settles, 3, "each is one more");
    assert!(moved > 1.5, "{moved}");
    let dithers = bench.journaled(|r| matches!(r, JournalRecord::GuidingDithered { .. }));
    assert_eq!(dithers.len(), 3);
    for dither in dithers {
        let JournalRecord::GuidingDithered {
            pixels,
            settled_seconds,
            ..
        } = dither
        else {
            unreachable!();
        };
        assert!(pixels > 0.0 && settled_seconds.is_some());
    }
    bench.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread")]
async fn what_moves_the_mount_ends_it() {
    let bench = bench().await;
    bench.guiding().await;
    let slew = DeviceCommand::Slew {
        ra_hours: 2.0,
        dec_degrees: 10.0,
    };
    bench.mount(slew).await;
    failed(bench.over().await, "something else to do");

    // even while it calibrates
    let recalibrate = GuideRequest {
        recalibrate: true,
        ..request()
    };
    bench.guider.start(recalibrate).unwrap();
    bench
        .until(|g| matches!(g.stage, GuideStage::Calibrating { .. }))
        .await;
    bench.mount(DeviceCommand::Abort {}).await;
    assert_eq!(bench.over().await, GuideStage::Stopped {});
    bench.guiding().await;
    let camera = bench.rig.get("camera").unwrap();
    refused(
        camera.command(DeviceCommand::look(1.0)).await,
        "Guiding is using",
    );
    camera.command(DeviceCommand::Abort {}).await.unwrap();
    assert_eq!(bench.over().await, GuideStage::Stopped {});
    bench.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_lost_star_is_waited_for_and_none_at_all_ends_it() {
    let bench = bench().await;
    bench.guiding().await;
    bench.sky.lock().unwrap().clouds = true;
    bench.until(|g| g.stage == GuideStage::StarLost {}).await;
    let view = bench.guider.inspect(&id("camera")).unwrap();
    assert_eq!(view.source, StarSource::Lost);
    assert!(view.star().is_none());
    bench.sky.lock().unwrap().clouds = false;
    bench.until(|g| g.stage == GuideStage::Guiding {}).await;
    assert_eq!(
        bench.guider.inspect(&id("camera")).unwrap().source,
        StarSource::Locked
    );
    bench.guider.stop();
    bench.over().await;

    bench.sky.lock().unwrap().clouds = true;
    bench.guider.start(request()).unwrap();
    failed(bench.over().await, "No star");

    {
        let mut sky = bench.sky.lock().unwrap();
        (sky.clouds, sky.stuck, sky.drift) = (false, true, (0.0, 0.0));
    }
    let recalibrate = GuideRequest {
        recalibrate: true,
        ..request()
    };
    bench.guider.start(recalibrate).unwrap();
    failed(bench.over().await, "See that the mount moves");
    bench.rig.shutdown(Duration::from_secs(5));
}

fn policy(choice: CalibrationPolicy) -> GuideRequest {
    let mut run = request();
    run.settings.poor_calibration = Some(choice);
    run
}

#[tokio::test(flavor = "multi_thread")]
async fn suspect_calibration_warns_holds_on_restore_then_measures_once() {
    let mut bench = bench().await;
    let folder = tempfile::tempdir().unwrap();
    bench.guider.keep_in(folder.path().to_path_buf());
    bench.sky.lock().unwrap().shear = 0.42;
    let first = bench.guiding().await.calibration.unwrap();
    assert!(first.axis_error.unwrap().abs() > 12.0, "{first:?}");
    assert!(first.ra_steps.unwrap() > 0 && first.dec_steps.unwrap() > 0);
    assert_eq!(first.pier_side, Some(PierSide::West));
    assert_eq!(first.problem.as_deref(), Some("Axes out of square"));
    bench.guider.stop();
    bench.over().await;
    assert_eq!(bench.calibrations(), 1);

    let guide_test = assessment(true);
    bench.guider.assistant(guide_test, ()).unwrap();
    assert!(matches!(bench.over().await, GuideStage::Held { .. }));
    assert_eq!(bench.calibrations(), 1);

    // Reopen both the journal and the saved calibration. A strict run
    // must not settle with a calibration accepted by the old policy.
    bench.guider = Guider::new(bench.rig.clone());
    bench.guider.keep_in(folder.path().to_path_buf());
    bench.sky.lock().unwrap().longest = 0;
    bench.guider.start(policy(CalibrationPolicy::Hold)).unwrap();
    assert!(matches!(bench.over().await, GuideStage::Held { reason } if reason.contains("square")));
    assert_eq!(bench.sky.lock().unwrap().longest, 0);
    assert_eq!(bench.calibrations(), 1);
    let journal = Guider::new(bench.rig.clone()).latest().unwrap();
    assert_eq!(
        journal.request.settings.poor_calibration,
        Some(CalibrationPolicy::Hold)
    );
    assert_eq!(journal.calibration.unwrap().made_at_ms, first.made_at_ms);

    bench.sky.lock().unwrap().shear = 0.0;
    bench
        .guider
        .start(policy(CalibrationPolicy::Recalibrate))
        .unwrap();
    let fresh = bench.settled(0).await;
    assert_eq!(fresh.stage, GuideStage::Guiding {}, "{fresh:?}");
    assert!(fresh.retry_reason.is_some());
    assert_eq!(fresh.calibration.unwrap().problem, None);
    assert_eq!(bench.calibrations(), 2);
    bench.guider.stop();
    bench.over().await;
    bench.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread")]
async fn fresh_bad_geometry_stops_after_one_retry_and_stop_can_interrupt_it() {
    let bench = bench().await;
    bench.sky.lock().unwrap().shear = 0.42;
    let mut strict = policy(CalibrationPolicy::Recalibrate);
    strict.recalibrate = true;
    bench.guider.start(strict.clone()).unwrap();
    let end = bench.settled(0).await;
    assert!(matches!(end.stage, GuideStage::Held { .. }), "{end:?}");
    assert!(end.retry_reason.is_some() && end.steps.is_empty());
    assert_eq!(bench.calibrations(), 2);
    bench.over().await;

    bench.guider.start(strict).unwrap();
    bench
        .until(|g| g.retry_reason.is_some() && matches!(g.stage, GuideStage::Calibrating { .. }))
        .await;
    bench.guider.stop();
    assert_eq!(bench.over().await, GuideStage::Ended {});
    assert_eq!(bench.calibrations(), 3);
    bench.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread")]
async fn failed_calibration_never_settles_or_retries_forever() {
    let bench = bench().await;
    {
        let mut sky = bench.sky.lock().unwrap();
        sky.stuck = true;
        sky.drift = (0.0, 0.0);
    }
    bench
        .guider
        .start(policy(CalibrationPolicy::Recalibrate))
        .unwrap();
    let end = bench.settled(0).await;
    assert!(matches!(end.stage, GuideStage::Held { .. }), "{end:?}");
    assert!(end.retry_reason.is_some());
    assert_eq!(bench.calibrations(), 0);
    bench.over().await;
    bench.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread")]
async fn what_cannot_work_is_refused() {
    let bench = bench().await;
    let start = |change: &dyn Fn(&mut GuideSettings)| {
        let mut request = request();
        change(&mut request.settings);
        bench.guider.start(request)
    };
    refused(start(&|s| s.camera = id("mount")), "no camera");
    refused(start(&|s| s.camera = id("other")), "no mount");
    refused(start(&|s| s.seconds = f64::NAN), "exposure");
    refused(start(&|s| s.scale_arcsec = Some(0.0)), "scale");
    refused(start(&|s| s.settle_pixels = 0.0), "Settling");
    refused(start(&|s| s.settle_seconds = 60), "Settling");
    bench.mount(DeviceCommand::Park {}).await;
    refused(start(&|_| {}), "parked");
    bench.mount(DeviceCommand::Unpark {}).await;
    let tracking = |enabled| DeviceCommand::Tracking { enabled };
    bench.mount(tracking(false)).await;
    refused(start(&|_| {}), "track");
    assert_eq!(bench.guider.latest(), None);

    // the daemon stopped before it could say how it ended
    bench
        .rig
        .record(JournalRecord::GuidingStarted {
            request: request(),
            mount: id("mount"),
        })
        .unwrap();
    let last = Guider::new(bench.rig.clone()).latest().unwrap();
    failed(last.stage, "The daemon stopped");
    bench.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread")]
async fn each_side_of_the_pier_has_its_calibration() {
    let bench = bench().await;
    let mut made = Vec::new();
    for flipped in [false, true, false, true] {
        bench.sky.lock().unwrap().flipped = flipped;
        tokio::time::sleep(Duration::from_millis(100)).await;
        made.push(bench.guiding().await.calibration.unwrap());
        let held = bench
            .until(|g| g.rms.is_some_and(|rms| rms.steps >= 20))
            .await;
        assert!(held.rms.unwrap().total < 0.5, "{held:?}");
        bench.guider.stop();
        bench.over().await;
    }
    assert_eq!(bench.calibrations(), 2);
    assert_eq!(made[0].made_at_ms, made[2].made_at_ms);
    assert_eq!(made[1].made_at_ms, made[3].made_at_ms);
    let turn = (made[0].ra_degrees - made[1].ra_degrees).abs();
    assert!((turn - 180.0).abs() < 5.0, "{turn}");
    bench.rig.shutdown(Duration::from_secs(5));
}

async fn darks_complete(guider: &Guider) -> GuideDarks {
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            let library = guider.darks();
            if library.job.as_ref().is_some_and(|job| !job.active) {
                return library;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("darks finished")
}

#[tokio::test]
async fn dark_job_claims_until_cancel_and_restores_the_selected_master() {
    let bench = bench().await;
    let folder = tempfile::tempdir().unwrap();
    let guider = &bench.guider;
    guider.keep_in(folder.path().to_path_buf());
    let stack =
        |seconds, frames, covered| guider.build_darks(id("camera"), seconds, frames, covered);
    refused(stack(SECONDS, 3, false), "Cover");
    refused(stack(SECONDS, 0, true), "2 to");
    let active = stack(0.5, 12, true).unwrap().job.unwrap();
    assert!(active.active);
    refused(stack(SECONDS, 3, true), "progress");
    refused(guider.start(request()), "darks");
    refused(
        guider
            .edit_darks(GuideDarkAction::Cancel { id: active.id - 1 })
            .await,
        "current",
    );
    guider
        .edit_darks(GuideDarkAction::Cancel { id: active.id })
        .await
        .unwrap();
    let aborted = darks_complete(guider).await;
    assert!(aborted.items.is_empty() && aborted.job.unwrap().stopping);
    let built = stack(SECONDS, 3, true).unwrap().job.unwrap();
    let library = darks_complete(guider).await;
    assert_eq!(library.items.len(), 1, "{library:?}");
    assert_eq!(library.items[0].mode, GuideDarkMode::Off);
    assert_eq!(library.job.unwrap().done, 3);
    let action = GuideDarkAction::Select {
        id: built.id,
        mode: GuideDarkMode::Dark,
    };
    guider.edit_darks(action).await.unwrap();
    let restored = Guider::new(bench.rig.clone());
    restored.keep_in(folder.path().to_path_buf());
    let saved = restored.darks();
    assert_eq!(saved.items[0].mode, GuideDarkMode::Dark);
    assert!(saved.job.is_none());
    restored.start(request()).unwrap();
    let guiding = tokio::time::timeout(Duration::from_secs(60), restored.settled(0))
        .await
        .unwrap()
        .unwrap();
    let correction = guiding.correction.unwrap();
    assert_eq!(correction.mode, GuideDarkMode::Dark, "{correction:?}");
    assert_eq!(correction.id, built.id);
    // Settling at zero seconds can finish before the first RMS sample.
    let tracked = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let live = restored.latest().unwrap();
            if live.rms.is_some() || live.stage.ended() {
                break live;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert!(tracked.rms.is_some(), "{tracked:?}");
    assert_eq!(tracked.correction.unwrap(), correction);
    restored.stop();
    tokio::time::timeout(Duration::from_secs(10), async {
        while !restored.latest().unwrap().stage.ended() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    bench.rig.shutdown(Duration::from_secs(5));
}

fn assessment(backlash: bool) -> AssistantRequest {
    let mut settings = request().settings;
    settings.seconds = 0.05;
    AssistantRequest {
        settings,
        duration_seconds: 15,
        backlash,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn assistant_tracks_drift_then_measures_backlash_without_correcting() {
    let b = bench().await;
    b.guiding().await;
    b.guider.stop();
    b.over().await;
    {
        let mut sky = b.sky.lock().unwrap();
        sky.longest = 0;
        sky.drift = (0.005, -0.0025);
    }
    b.guider.assistant(assessment(true), ()).unwrap();
    let mid = b
        .until(|g| g.stage.ended() || g.assistant.as_ref().is_some_and(|a| a.samples >= 12))
        .await;
    assert_eq!(mid.stage, GuideStage::Measuring {}, "{mid:?}");
    assert_eq!(b.sky.lock().unwrap().longest, 0);
    assert!(b.guider.inspect(&id("camera")).unwrap().star().is_some());
    let done = b.settled(0).await;
    assert_eq!(done.stage, GuideStage::Ended {}, "{done:?}");
    let result = done.assistant.unwrap();
    assert!(result.complete && result.recommendation.is_none());
    assert!(result.samples > 25 && result.pulses > 3 && result.pulses <= 96);
    let drift = result.drift.unwrap();
    assert!(
        drift.ra_per_min.abs() > 1.0 && drift.dec_per_min.abs() > 0.8,
        "{drift:?}"
    );
    let test = result.result.as_ref().unwrap();
    assert!(!test.north.is_empty() && !test.south.is_empty(), "{test:?}");
    assert!(test.milliseconds.abs() < 500, "{test:?}");
    assert!(b.sky.lock().unwrap().longest <= LONGEST_PULSE_MS);
    let journal = Guider::new(b.rig.clone()).latest().unwrap();
    assert_eq!(journal.request.settings.poor_calibration, None);
    assert_eq!(journal.assistant.unwrap().pulses, result.pulses);
    assert_eq!(b.calibrations(), 1);
    b.over().await;
    b.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread")]
async fn assistant_requires_calibration_and_releases_the_camera_on_cancel_or_loss() {
    let b = bench().await;
    let mut wrong = assessment(false);
    wrong.duration_seconds = 14;
    refused(b.guider.assistant(wrong, ()), "15");
    let mut wrong = assessment(false);
    wrong.settings.scale_arcsec = None;
    refused(b.guider.assistant(wrong, ()), "scale");
    b.guider.assistant(assessment(true), ()).unwrap();
    failed(b.over().await, "Calibrate");
    assert_eq!(b.sky.lock().unwrap().longest, 0);
    b.guiding().await;
    b.guider.stop();
    b.over().await;
    b.sky.lock().unwrap().longest = 0;
    b.guider.assistant(assessment(false), ()).unwrap();
    b.until(|g| matches!(g.stage, GuideStage::Measuring {}))
        .await;
    refused(b.guider.start(request()), "already");
    b.guider.stop();
    assert_eq!(b.over().await, GuideStage::Ended {});
    assert!(!b.guider.latest().unwrap().assistant.unwrap().complete);
    b.guider.assistant(assessment(true), ()).unwrap();
    b.until(|g| matches!(g.stage, GuideStage::Measuring {}))
        .await;
    b.sky.lock().unwrap().clouds = true;
    failed(b.over().await, "lost");
    assert_eq!(b.sky.lock().unwrap().longest, 0);
    b.sky.lock().unwrap().clouds = false;
    assert!(b.guiding().await.assistant.is_none());
    b.guider.stop();
    b.over().await;
    b.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread")]
async fn predictive_pec_guides_dithers_and_starts_clean_after_recalibration() {
    let bench = bench().await;
    let mut fixed = request();
    for invalid in [0.0, f64::NAN, f64::INFINITY, 86401.0] {
        fixed.settings.predictive_pec = Some(PecSettings {
            worm_seconds: Some(invalid),
        });
        refused(bench.guider.start(fixed.clone()), "worm period");
    }
    fixed.settings.predictive_pec = Some(PecSettings {
        worm_seconds: Some(2.),
    });
    fixed.settings.seconds = 1.;
    refused(bench.guider.start(fixed.clone()), "half a worm");
    fixed.settings.seconds = SECONDS;
    fixed.settings.predictive_pec = Some(PecSettings {
        worm_seconds: Some(468.75),
    });
    bench.guider.start(fixed.clone()).unwrap();
    assert_eq!(bench.settled(0).await.stage, GuideStage::Guiding {});
    let underway = bench.until(|g| g.steps.len() >= 25).await;
    assert!(
        underway
            .steps
            .iter()
            .all(|s| s.pec_period_seconds == Some(468.75))
    );
    assert!(underway.steps.iter().any(|s| s.ra_pulse_ms != 0));
    let before = bench.guider.dither(3.).await.unwrap();
    assert_eq!(bench.settled(before).await.stage, GuideStage::Guiding {});
    assert!(bench.guider.stop());
    assert_eq!(bench.over().await, GuideStage::Ended {});

    let mut auto = fixed;
    auto.settings.predictive_pec = Some(PecSettings::default());
    auto.recalibrate = true;
    bench.guider.start(auto.clone()).unwrap();
    assert_eq!(bench.settled(0).await.stage, GuideStage::Guiding {});
    let fresh = bench.until(|g| g.steps.len() >= 15).await;
    assert_eq!(fresh.request, auto);
    assert!(fresh.steps.iter().all(|s| s.pec_period_seconds.is_none()));
    assert!(bench.guider.stop());
    assert_eq!(bench.over().await, GuideStage::Ended {});
    assert!(
        bench
            .guiding()
            .await
            .request
            .settings
            .predictive_pec
            .is_none()
    );
    assert!(bench.guider.stop());
    assert_eq!(bench.over().await, GuideStage::Ended {});
}
