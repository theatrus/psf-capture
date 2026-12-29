//! Autofocus on a simulated rig, whose focuser's drive has slack and whose
//! camera blurs with it.

use capture_device::images::{Exposure, Saved};
use capture_device::{BacklashConfig, Compensated, DeviceError, Images, OwnerConfig, Rig, frame};
use capture_driver_sim::{Defocus, FocusLink, SimCamera, SimFilterWheel, SimFocuser};
use capture_focus::{Autofocus, Purpose, Report};
use capture_imaging::ImageFolder;
use capture_store::Journal;
use capture_types::*;
use focus_curve::{Point, Rules, best_focus};
use seiza_fits::{FitsImage, Pixels};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

#[path = "simulated/files.rs"]
mod files;
#[path = "simulated/thermal.rs"]
mod thermal;

const BEST: i32 = 5_000;

struct Setup {
    start: i32,
    max: i32,
    approach: FocusDirection,
    real_time: bool,
    shift: i32,
    images: Option<Arc<dyn Images>>,
}

impl Default for Setup {
    fn default() -> Self {
        Self {
            start: 4_700,
            max: 10_000,
            approach: FocusDirection::Outward,
            real_time: false,
            shift: 0,
            images: None,
        }
    }
}

#[derive(Clone, Copy)]
struct Readout {
    c: Option<f64>,
    compensation: Option<bool>,
    busy: bool,
    slow: bool,
}

struct Probe(SimFocuser, Arc<std::sync::Mutex<Readout>>);

impl capture_device::Driver for Probe {
    fn info(&self) -> capture_device::DriverInfo {
        self.0.info()
    }

    fn state(&mut self) -> Result<DeviceState, DeviceError> {
        let mut state = self.0.state()?;
        let v = *self.1.lock().unwrap();
        if let DeviceState::Focuser(f) = &mut state {
            f.temperature_c = v.c;
            f.temperature_compensation = v.compensation;
            f.moving |= v.busy;
        }
        Ok(state)
    }

    fn command(
        &mut self,
        command: &DeviceCommand,
        interrupt: &capture_device::Interrupt,
    ) -> Result<(), DeviceError> {
        if matches!(command, DeviceCommand::MoveFocuser { .. })
            && self.1.lock().unwrap().slow
            && !interrupt.sleep(Duration::from_secs(8))
        {
            return interrupt.check();
        }
        self.0.command(command, interrupt)
    }
}

struct Bench {
    probe: Arc<std::sync::Mutex<Readout>>,
    rig: Arc<Rig>,
    focus: Arc<Autofocus>,
    link: FocusLink,
    wheel_fault: Arc<AtomicUsize>,
}

fn id(id: &str) -> DeviceId {
    DeviceId::new(id)
}

struct Wheel(SimFilterWheel, Arc<AtomicUsize>);
impl capture_device::Driver for Wheel {
    fn info(&self) -> capture_device::DriverInfo {
        self.0.info()
    }
    fn state(&mut self) -> Result<DeviceState, DeviceError> {
        let mut state = self.0.state()?;
        if self.1.load(Ordering::SeqCst) == 1
            && let DeviceState::FilterWheel(w) = &mut state
        {
            w.current = None;
        }
        Ok(state)
    }
    fn command(
        &mut self,
        command: &DeviceCommand,
        interrupt: &capture_device::Interrupt,
    ) -> Result<(), DeviceError> {
        if self.1.load(Ordering::SeqCst) == 2
            && matches!(command, DeviceCommand::SelectFilter { .. })
        {
            return Err(DeviceError::Failed("Jammed filter".into()));
        }
        self.0.command(command, interrupt)
    }
}

impl Setup {
    async fn build(self) -> Bench {
        let link = FocusLink::default();
        let defocus = Defocus {
            link: link.clone(),
            best: BEST,
            sigma_per_step: 0.01,
        };
        let mut camera = SimCamera::new(400, 300).with_defocus("camera", defocus);
        if self.real_time {
            camera = camera.in_real_time();
        }
        let focuser = SimFocuser::new(self.start, self.max, 40, link.clone())
            .with_step_time(Duration::from_nanos(100));
        let probe = Arc::new(std::sync::Mutex::new(Readout {
            c: Some(12.),
            compensation: Some(false),
            busy: false,
            slow: false,
        }));
        let focuser = Probe(focuser, probe.clone());
        let backlash = BacklashConfig {
            approach: self.approach,
            overshoot: 100,
        };
        let mut rig = match self.images {
            Some(images) => Rig::saving(Arc::new(Journal::in_memory().unwrap()), images),
            None => Rig::in_memory().unwrap(),
        };
        let wheel_fault = Arc::new(AtomicUsize::new(0));
        let wheel = Wheel(
            SimFilterWheel::new(["L", "R"]).with_focus_offsets(link.clone(), vec![0, self.shift]),
            wheel_fault.clone(),
        );
        for (name, driver) in [
            (
                "camera",
                Box::new(camera) as Box<dyn capture_device::Driver>,
            ),
            (
                "focuser",
                Box::new(Compensated::new(Box::new(focuser), backlash)),
            ),
            ("wheel", Box::new(wheel)),
            ("other", Box::new(SimCamera::new(320, 240))),
        ] {
            let mut config = OwnerConfig::default();
            if name == "focuser" {
                config.poll_interval = Duration::from_millis(15);
            }
            rig.add(id(name), driver, config).unwrap();
        }
        rig.set_focus_profile(format!("{:?}/{}", self.approach, self.shift).into_bytes());
        rig.set_light_path(id("camera"), vec![id("focuser"), id("wheel")]);
        for device in rig.devices() {
            assert!(device.settled(Duration::from_secs(5)).await);
        }
        let rig = Arc::new(rig);
        Bench {
            probe,
            focus: Arc::new(Autofocus::new(rig.clone())),
            rig,
            wheel_fault,
            link,
        }
    }
}

impl Bench {
    /// Waits for the run to be as `is` says.
    async fn until(&self, is: impl Fn(&AutofocusRun) -> bool) -> AutofocusRun {
        for _ in 0..12_000 {
            if let Some(run) = self.focus.latest().filter(&is) {
                return run;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("never: {:?}", self.focus.latest());
    }

    async fn ended(&self) -> AutofocusRun {
        self.until(|run| run.stage.ended()).await
    }

    fn position(&self) -> i32 {
        match self.rig.get("focuser").unwrap().snapshot().state {
            Some(DeviceState::Focuser(f)) => f.position,
            other => panic!("{other:?}"),
        }
    }

    fn free(&self) -> bool {
        self.rig.summaries().iter().all(|d| d.held_by.is_none())
    }
}

fn request(seconds: f64, step: u32) -> AutofocusRequest {
    AutofocusRequest {
        camera: id("camera"),
        seconds,
        step,
        side: 4,
        save: false,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn it_finds_focus_whichever_way_moves_end() {
    for approach in [FocusDirection::Outward, FocusDirection::Inward] {
        for start in [4_700, 5_600] {
            let setup = Setup {
                start,
                approach,
                ..Setup::default()
            };
            let bench = setup.build().await;
            bench.focus.start(request(5.0, 100)).unwrap();
            let run = bench.ended().await;
            let AutofocusStage::Focused { position, hfr } = run.stage else {
                panic!("{run:?}")
            };
            // where the optics are is what counts: slack hides from the
            // position
            let off = (bench.link.optics() - BEST).abs();
            assert!(off < 25, "{off} steps off: {run:?}");
            assert_eq!(bench.position(), position);
            let start_hfr = run.start_hfr.unwrap();
            assert!(hfr < start_hfr, "{hfr} {start_hfr}");
            let curve = run.curve.unwrap();
            assert!(curve.r_squared > 0.95, "{curve:?}");
            assert!((curve.hfr - hfr).abs() < 0.3, "{curve:?} {hfr}");
            assert_eq!(run.filter.as_deref(), Some("L"));
            assert!(run.points.len() >= 8, "{}", run.points.len());
            assert!(bench.free());

            // the journal has the report, and that no frame was kept
            let entries = bench.rig.journal().recent(None, 1).unwrap();
            let JournalRecord::AutofocusFinished { run: reported } = &entries[0].record else {
                panic!("{entries:?}")
            };
            assert_eq!(Some((**reported).clone()), bench.focus.latest());
            assert_eq!((run.folder, run.not_saved), (None, None));
            // which a restart reads back
            let again = Autofocus::new(bench.rig.clone());
            assert_eq!(again.latest(), bench.focus.latest());
            bench.rig.shutdown(Duration::from_secs(5));
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn others_may_not_command_its_devices() {
    let setup = Setup {
        real_time: true,
        ..Setup::default()
    };
    let bench = setup.build().await;
    bench.focus.start(request(0.3, 100)).unwrap();
    let refused = |result: Result<(), DeviceError>| match result {
        Err(DeviceError::Rejected(why)) => assert!(why.contains("Autofocus is using"), "{why}"),
        other => panic!("{other:?}"),
    };
    let command = |device: &'static str, command| bench.rig.get(device).unwrap().command(command);
    refused(command("focuser", DeviceCommand::MoveFocuser { position: 0 }).await);
    refused(command("camera", DeviceCommand::look(0.1)).await);
    refused(command("wheel", DeviceCommand::SelectFilter { slot: 1 }).await);
    command("other", DeviceCommand::look(0.1)).await.unwrap();
    assert!(matches!(
        bench.focus.start(request(0.3, 100)),
        Err(DeviceError::Rejected(_))
    ));
    let held = bench.rig.get("focuser").unwrap().summary().held_by;
    assert_eq!(held.as_deref(), Some("Autofocus"));

    // cancelled, it goes back and lets go
    bench.until(|run| run.points.len() >= 2).await;
    assert!(bench.focus.cancel());
    let run = bench.ended().await;
    assert_eq!(
        run.stage,
        AutofocusStage::Cancelled {
            position: Some(4_700)
        }
    );
    assert_eq!(bench.position(), 4_700);
    assert!(bench.free());
    assert!(!bench.focus.cancel(), "it is over");
    command("focuser", DeviceCommand::MoveFocuser { position: 4_800 })
        .await
        .unwrap();
    bench.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_abort_ends_the_run_and_moves_nothing() {
    // each of the two, whichever the run is using at the time
    for device in ["camera", "focuser"] {
        let setup = Setup {
            real_time: true,
            ..Setup::default()
        };
        let bench = setup.build().await;
        // an exposure too long to wait for
        bench.focus.start(request(60.0, 100)).unwrap();
        tokio::time::sleep(Duration::from_millis(300)).await;
        let started = std::time::Instant::now();
        let abort = DeviceCommand::Abort {};
        bench.rig.get(device).unwrap().command(abort).await.unwrap();
        let run = bench.ended().await;
        assert!(started.elapsed() < Duration::from_secs(5));
        let position = Some(bench.position());
        assert_eq!(run.stage, AutofocusStage::Stopped { position }, "{device}");
        assert!(bench.free());
        // the camera takes commands again
        let look = DeviceCommand::look(0.05);
        bench
            .rig
            .get("camera")
            .unwrap()
            .command(look)
            .await
            .unwrap();
        bench.rig.shutdown(Duration::from_secs(5));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_that_fails_puts_the_focuser_back() {
    // focus is past the end of travel
    let setup = Setup {
        start: 4_650,
        max: 4_800,
        ..Setup::default()
    };
    let bench = setup.build().await;
    bench.focus.start(request(5.0, 100)).unwrap();
    let run = bench.ended().await;
    let AutofocusStage::Failed { reason, position } = &run.stage else {
        panic!("{run:?}")
    };
    assert!(reason.contains("past the end"), "{reason}");
    assert_eq!(*position, Some(4_650));
    assert_eq!(bench.position(), 4_650);
    assert!(run.points.iter().all(|p| (0..=4_800).contains(&p.position)));
    assert!(bench.free());
    bench.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread")]
async fn no_stars_is_said_so() {
    let bench = Setup::default().build().await;
    bench.focus.start(request(0.000_1, 100)).unwrap();
    let run = bench.ended().await;
    let AutofocusStage::Failed { reason, .. } = &run.stage else {
        panic!("{run:?}")
    };
    assert!(reason.contains("Too few stars"), "{reason}");
    assert_eq!(run.start_hfr, None);
    assert!(run.points.iter().all(|p| p.problem.is_some()));
    assert_eq!(bench.position(), 4_700);
    bench.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_the_daemon_did_not_finish_has_failed() {
    let bench = Setup::default().build().await;
    let record = JournalRecord::AutofocusStarted {
        backlash: None,
        request: request(2.0, 100),
        focuser: id("focuser"),
        position: 4_700,
        reason: None,
    };
    bench.rig.record(record).unwrap();
    let run = Autofocus::new(bench.rig.clone()).latest().unwrap();
    let AutofocusStage::Failed { reason, .. } = run.stage else {
        panic!("{run:?}")
    };
    assert!(reason.contains("started from 4700"), "{reason}");
    bench.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread")]
async fn requests_that_make_no_sense_are_refused() {
    let bench = Setup::default().build().await;
    let good = request(1.0, 100);
    let bad = [
        AutofocusRequest {
            seconds: 0.0,
            ..good.clone()
        },
        AutofocusRequest {
            seconds: f64::NAN,
            ..good.clone()
        },
        AutofocusRequest {
            step: 0,
            ..good.clone()
        },
        AutofocusRequest {
            step: 20_000,
            ..good.clone()
        },
        AutofocusRequest {
            side: 1,
            ..good.clone()
        },
        AutofocusRequest {
            camera: id("nope"),
            ..good.clone()
        },
        AutofocusRequest {
            camera: id("focuser"),
            ..good.clone()
        },
        // a camera without a focuser
        AutofocusRequest {
            camera: id("other"),
            ..good
        },
    ];
    for request in bad {
        let result = bench.focus.start(request.clone());
        assert!(
            matches!(result, Err(DeviceError::Rejected(_))),
            "{request:?}"
        );
        assert!(bench.free(), "{request:?}");
    }
    assert!(bench.focus.latest().is_none());
    bench.rig.shutdown(Duration::from_secs(5));
}

fn saving(seconds: f64) -> AutofocusRequest {
    AutofocusRequest {
        save: true,
        ..request(seconds, 100)
    }
}

/// Runs the sweep with its frames going to `images`.
async fn run_into(images: Arc<dyn Images>, request: AutofocusRequest) -> AutofocusRun {
    let setup = Setup {
        images: Some(images),
        ..Setup::default()
    };
    let bench = setup.build().await;
    bench.focus.start(request).unwrap();
    let run = bench.ended().await;
    bench.rig.shutdown(Duration::from_secs(5));
    run
}

#[tokio::test(flavor = "multi_thread")]
async fn a_saved_run_can_be_gone_through_again() {
    let dir = tempfile::tempdir().unwrap();
    let images = Arc::new(ImageFolder::open(dir.path(), 0).unwrap());
    let run = run_into(images, saving(5.0)).await;
    assert!(
        matches!(run.stage, AutofocusStage::Focused { .. }),
        "{run:?}"
    );
    assert_eq!(run.not_saved, None);

    // moved elsewhere, as it would be to look into it
    let folder = dir.path().join("sent");
    std::fs::rename(dir.path().join(run.folder.as_ref().unwrap()), &folder).unwrap();
    let report = std::fs::read(folder.join("run.json")).unwrap();
    let report: Report = serde_json::from_slice(&report).unwrap();
    let result = capture_focus::replay::replay(&folder, 2., 0.05).unwrap();
    assert!(result.matches(), "{result:?}");
    assert!(
        result
            .sweeps
            .iter()
            .all(|s| s.receipts_verified == s.frames.len())
    );
    assert_eq!(report.run, run);
    let settings = report.measurement.as_ref().unwrap();
    assert_eq!(settings.star_profile, capture_types::StarProfile::Standard);
    // Native reports and journal measurements before profiles were Standard.
    let mut legacy = serde_json::to_value(&report).unwrap();
    legacy["measurement"]
        .as_object_mut()
        .unwrap()
        .remove("star_profile");
    for item in legacy["frames"].as_array_mut().unwrap() {
        if let Some(stats) = item["stats"].as_object_mut() {
            stats.remove("star_profile");
        }
    }
    assert_eq!(serde_json::from_value::<Report>(legacy).unwrap(), report);
    assert!(settings.defocus && settings.detector.starts_with("seiza-stars "));
    assert_eq!(settings.step, f64::from(run.request.step));
    for item in &report.frames {
        let summary = item.frame.as_ref().unwrap();
        assert_eq!(summary.file, item.file);
        assert_eq!(summary.sequence, item.sequence);
        assert_eq!(summary.image_type, ImageType::Focus);
        assert!(summary.capture_id.is_some());
        let receipt = item.receipt.as_ref().unwrap();
        assert_eq!(receipt.sha256.len(), 64);
        assert_eq!(
            receipt.bytes,
            folder
                .join(item.file.as_ref().unwrap())
                .metadata()
                .unwrap()
                .len()
        );
    }
    assert_eq!(report.approach, Some(FocusDirection::Outward));
    assert_eq!((report.overshoot, report.max_position), (100, 10_000));
    let advice = run.curve.as_ref().unwrap().advice.as_ref().unwrap();
    let check = report.frames.last().unwrap().stats.as_ref().unwrap();
    assert_eq!(advice.snr20, check.stars.get(19).map(|s| s.snr));
    let files = std::fs::read_dir(&folder).unwrap().count();
    assert_eq!(files, report.frames.len() + 1, "and nothing else");
    let count = |purpose| {
        let of = report.frames.iter().filter(|f| f.purpose == purpose);
        of.count()
    };
    assert_eq!(count(Purpose::Start), 1);
    assert_eq!(count(Purpose::Point), run.points.len());
    assert!(count(Purpose::Check) >= 1);

    // the files alone give the same measurements
    let mut points = Vec::new();
    for noted in &report.frames {
        let image = FitsImage::open(&folder.join(noted.file.as_ref().unwrap())).unwrap();
        let type_ = image.header_str("IMAGETYP").map(str::trim_end);
        assert_eq!(type_, Some("FOCUS"));
        assert_eq!(
            image.header_f64("FOCPOS"),
            Some(f64::from(noted.position)),
            "{noted:?}"
        );
        let Pixels::U16(pixels) = &image.pixels else {
            panic!("not 16-bit")
        };
        let stats = frame::measure(image.width, image.height, pixels, None, true).unwrap();
        assert_eq!(noted.stats.as_ref(), Some(&stats));
        if noted.purpose == Purpose::Point {
            let hfr = stats.hfr.unwrap();
            points.push(Point {
                position: f64::from(noted.position),
                hfr: hfr.median,
                spread: hfr.spread,
            });
        }
    }
    // and those the same curve
    let rules = Rules::new(f64::from(run.request.step));
    let curve = best_focus(&points, run.request.side as usize, &rules).unwrap();
    let found = run.curve.unwrap();
    assert_eq!(
        (curve.fit.position, curve.fit.hfr),
        (found.position, found.hfr)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_that_fails_leaves_its_frames_too() {
    let dir = tempfile::tempdir().unwrap();
    let images = Arc::new(ImageFolder::open(dir.path(), 0).unwrap());
    let run = run_into(images, saving(0.000_1)).await;
    let folder = dir.path().join(run.folder.as_ref().unwrap());
    let report = std::fs::read(folder.join("run.json")).unwrap();
    let report: Report = serde_json::from_slice(&report).unwrap();
    let result = capture_focus::replay::replay(&folder, 2., 0.05).unwrap();
    assert!(result.matches(), "{result:?}");
    assert!(
        result
            .sweeps
            .iter()
            .all(|s| s.receipts_verified == s.frames.len())
    );
    assert!(matches!(report.run.stage, AutofocusStage::Failed { .. }));
    for noted in &report.frames {
        assert!(folder.join(noted.file.as_ref().unwrap()).exists());
    }
}

/// An image folder whose disk fails at one frame.
struct Failing {
    folder: ImageFolder,
    left: AtomicUsize,
}

impl Images for Failing {
    fn ready(&self) -> Result<(), String> {
        self.folder.ready()
    }
    fn save(&self, exposure: &Exposure) -> Result<Saved, String> {
        match self.left.fetch_sub(1, Ordering::SeqCst) {
            0 => Err("The disk went away".into()),
            _ => self.folder.save(exposure),
        }
    }
    fn new_folder(&self, camera: &DeviceId, kind: ImageType, at: u64) -> Result<String, String> {
        self.folder.new_folder(camera, kind, at)
    }
    fn save_beside(&self, folder: &str, name: &str, bytes: &[u8]) -> Result<Saved, String> {
        self.folder.save_beside(folder, name, bytes)
    }
}

/// An image folder with room for the run's folder but not for its frames.
struct Filling(ImageFolder, AtomicUsize);

impl Images for Filling {
    fn ready(&self) -> Result<(), String> {
        match self.1.fetch_add(1, Ordering::SeqCst) {
            0..3 => Ok(()),
            _ => Err("The disk is full".into()),
        }
    }
    fn save(&self, exposure: &Exposure) -> Result<Saved, String> {
        self.0.save(exposure)
    }
    fn new_folder(&self, camera: &DeviceId, kind: ImageType, at: u64) -> Result<String, String> {
        self.0.new_folder(camera, kind, at)
    }
    fn save_beside(&self, folder: &str, name: &str, bytes: &[u8]) -> Result<Saved, String> {
        self.0.save_beside(folder, name, bytes)
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_disk_that_fails_does_not_stop_the_run() {
    let dir = tempfile::tempdir().unwrap();
    let open = |floor| ImageFolder::open(dir.path(), floor).unwrap();
    let read = |run: &AutofocusRun| -> Report {
        let folder = dir.path().join(run.folder.as_ref().unwrap());
        serde_json::from_slice(&std::fs::read(folder.join("run.json")).unwrap()).unwrap()
    };
    let focused = |run: &AutofocusRun, why: &str| {
        let good = matches!(run.stage, AutofocusStage::Focused { .. });
        assert!(good, "{run:?}");
        assert!(run.not_saved.as_ref().unwrap().contains(why), "{run:?}");
    };

    // full from the start: there is no folder at all
    let run = run_into(Arc::new(open(u64::MAX)), saving(5.0)).await;
    focused(&run, "is kept free");
    assert_eq!(run.folder, None);
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);

    // one frame is taken but not written, and is measured all the same
    let failing = Failing {
        folder: open(0),
        left: AtomicUsize::new(3),
    };
    let run = run_into(Arc::new(failing), saving(5.0)).await;
    focused(&run, "went away");
    let report = read(&run);
    let lost: Vec<_> = report.frames.iter().filter(|f| f.file.is_none()).collect();
    assert_eq!(lost.len(), 1);
    assert!(lost[0].stats.is_some());

    // full from the third frame on
    let run = run_into(Arc::new(Filling(open(0), AtomicUsize::new(0))), saving(5.0)).await;
    focused(&run, "full");
    let report = read(&run);
    let saved = report.frames.iter().filter(|f| f.file.is_some());
    assert_eq!(saved.count(), 2);
    assert!(report.frames.iter().all(|f| f.stats.is_some()));
}

fn pair() -> OffsetCommand {
    OffsetCommand::Measure {
        request: request(5., 100),
        reference: 0,
        slot: 1,
        pairs: 2,
    }
}

impl Bench {
    fn filter(&self) -> Option<u32> {
        match self.rig.get("wheel").unwrap().snapshot().state {
            Some(DeviceState::FilterWheel(w)) => w.current,
            _ => None,
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn offsets_measure_then_apply_the_same_reference_after_requested_manual_and_automatic_af() {
    let dir = tempfile::tempdir().unwrap();
    let bench = Setup {
        shift: 120,
        images: Some(Arc::new(ImageFolder::open(dir.path(), 0).unwrap())),
        ..Setup::default()
    }
    .build()
    .await;
    let start = bench.position();
    let mut measurement = pair();
    if let OffsetCommand::Measure { request, .. } = &mut measurement {
        request.save = true;
    }
    bench.focus.offset_command(measurement).unwrap();
    let run = bench.ended().await;
    let folder = dir.path().join(run.folder.as_ref().unwrap());
    let result = capture_focus::replay::replay(&folder, 2., 0.05).unwrap();
    assert!(result.matches(), "{result:?}");
    assert!(
        result
            .sweeps
            .iter()
            .all(|s| s.receipts_verified == s.frames.len())
    );
    assert_eq!(result.sweeps.len(), 4);
    let AutofocusStage::Measured { steps, scatter } = run.stage else {
        panic!("{run:?}")
    };
    assert!(
        (steps - 120).abs() < 25 && scatter < 20.,
        "{steps} +/- {scatter}"
    );
    assert_eq!(bench.filter(), Some(0));
    assert_eq!(bench.position(), start);
    let saved = bench.focus.offsets();
    assert_eq!(saved[0].estimates[0].samples.len(), 2);
    assert!(!saved[0].enabled);
    assert_eq!(Autofocus::new(bench.rig.clone()).offsets(), saved);
    bench
        .focus
        .offset_command(OffsetCommand::Enable {
            camera: id("camera"),
            enabled: true,
        })
        .unwrap();
    bench
        .command("wheel", DeviceCommand::SelectFilter { slot: 1 })
        .await
        .unwrap();
    let camera = bench.rig.get("camera").unwrap();
    let stops = camera.stops();
    bench
        .focus
        .requested(request(5., 100), stops)
        .await
        .unwrap();
    let done = bench.ended().await;
    assert_eq!(done.filter.as_deref(), Some("R"));
    let Some(OffsetWork::Apply {
        reference_position: Some(base),
        ..
    }) = done.offset
    else {
        panic!()
    };
    assert_eq!(bench.position(), base + steps);
    assert!(bench.link.optics().abs_diff(BEST + 120) < 30);
    assert_eq!(bench.filter(), Some(1));
    // A filter change uses the stored anchor without accumulating shifts.
    for slot in [0, 1, 0, 1] {
        bench
            .command("wheel", DeviceCommand::SelectFilter { slot })
            .await
            .unwrap();
        assert!(bench.light().await.is_none());
        assert_eq!(
            bench.position(),
            if slot == 0 { base } else { base + steps }
        );
    }
    bench.focus.start(request(5., 100)).unwrap();
    let run = bench.ended().await;
    assert!(matches!(run.stage, AutofocusStage::Focused { .. }));
    assert!(matches!(run.offset, Some(OffsetWork::Apply { .. })));
    assert_eq!(bench.filter(), Some(1));
    // A new process must measure a fresh base before a light.
    let again = Autofocus::new(bench.rig.clone());
    let before = bench.position();
    bench.wheel_fault.store(2, Ordering::SeqCst);
    let rejected = again.command(&id("camera"), light(5.)).await.unwrap_err();
    assert!(rejected.to_string().contains("Jammed filter"), "{rejected}");
    assert_eq!(bench.position(), before);
    assert_eq!(bench.filter(), Some(1));
    bench.wheel_fault.store(0, Ordering::SeqCst);
    again.command(&id("camera"), light(5.)).await.unwrap();
    assert!(matches!(
        again.latest().unwrap().reason,
        Some(AutofocusReason::NoRun {})
    ));
    assert_eq!(bench.filter(), Some(1));
    assert!(bench.link.optics().abs_diff(BEST + 120) < 30);
    assert!(bench.free());
    bench.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread")]
async fn offsets_fail_on_unknown_filter_and_never_count_a_jammed_pair() {
    let bench = Setup::default().build().await;
    bench.wheel_fault.store(1, Ordering::SeqCst);
    bench
        .command("wheel", DeviceCommand::SelectFilter { slot: 1 })
        .await
        .unwrap();
    assert!(
        bench
            .focus
            .offset_command(pair())
            .unwrap_err()
            .to_string()
            .contains("Unknown filter")
    );
    bench.wheel_fault.store(0, Ordering::SeqCst);
    bench
        .command("wheel", DeviceCommand::SelectFilter { slot: 1 })
        .await
        .unwrap();
    bench.wheel_fault.store(2, Ordering::SeqCst);
    bench.focus.offset_command(pair()).unwrap();
    let run = bench.ended().await;
    assert!(
        matches!(run.stage,AutofocusStage::Failed{ref reason,..} if reason.contains("Jam")),
        "{run:?}"
    );
    assert!(bench.focus.offsets().is_empty());
    assert_eq!(bench.filter(), Some(1));
    assert!(bench.free());
    bench.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread")]
async fn offsets_cancel_restores_the_wheel_and_rejects_partial_calibration() {
    let bench = Setup {
        real_time: true,
        ..Setup::default()
    }
    .build()
    .await;
    bench
        .command("wheel", DeviceCommand::SelectFilter { slot: 1 })
        .await
        .unwrap();
    let at = bench.position();
    bench.focus.offset_command(pair()).unwrap();
    bench
        .until(|r| r.offset.is_some() && bench.filter() == Some(0))
        .await;
    assert!(bench.focus.cancel());
    let run = bench.ended().await;
    assert!(
        matches!(run.stage, AutofocusStage::Cancelled { .. }),
        "{run:?}"
    );
    assert!(bench.focus.offsets().is_empty());
    assert_eq!(bench.filter(), Some(1));
    assert_eq!(bench.position(), at);
    bench.rig.shutdown(Duration::from_secs(5));
}

fn triggers() -> AutofocusTriggers {
    AutofocusTriggers {
        request: request(5.0, 100),
        filter: false,
        degrees: None,
        minutes: None,
        hfr_percent: None,
        thermal: None,
        hfr_limit_px: None,
    }
}

/// A light that is to be saved.
fn light(seconds: f64) -> DeviceCommand {
    DeviceCommand::Expose {
        settings: None,
        seconds,
        image_type: ImageType::Light,
        save: true,
        object: None,
    }
}

/// A bench that saves its frames, and where.
async fn saving_bench(real_time: bool) -> (Bench, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let images = Arc::new(ImageFolder::open(dir.path(), 0).unwrap());
    let setup = Setup {
        images: Some(images),
        real_time,
        ..Setup::default()
    };
    (setup.build().await, dir)
}

impl Bench {
    async fn command(&self, device: &str, command: DeviceCommand) -> Result<(), DeviceError> {
        self.focus.command(&id(device), command).await
    }

    /// Takes a light, waits for its measurements, and says why it was
    /// focused first, if it was.
    async fn light(&self) -> Option<AutofocusReason> {
        let before = self.focus.latest().map(|run| run.started_at_ms);
        self.command("camera", light(5.0)).await.unwrap();
        for _ in 0..4_000 {
            let camera = self.camera();
            let frame = camera.last_frame.unwrap();
            assert_eq!(frame.image_type, ImageType::Light);
            assert!(frame.file.is_some());
            match camera.last_analysis {
                Some(FrameAnalysis::Done { sequence, .. }) if sequence == frame.sequence => {
                    let run = self.focus.latest();
                    let new = run.filter(|run| Some(run.started_at_ms) != before);
                    return new.map(|run| run.reason.expect("nobody asked for it"));
                }
                _ => tokio::time::sleep(Duration::from_millis(5)).await,
            }
        }
        panic!("never measured");
    }

    fn camera(&self) -> CameraState {
        match self.rig.get("camera").unwrap().snapshot().state {
            Some(DeviceState::Camera(camera)) => camera,
            other => panic!("{other:?}"),
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_light_is_focused_first_when_that_is_due() {
    let (bench, _dir) = saving_bench(false).await;
    let look = DeviceCommand::look(5.0);
    let select = |slot| DeviceCommand::SelectFilter { slot };
    // nobody has asked for it
    assert_eq!(bench.light().await, None);

    let on = AutofocusTriggers {
        filter: true,
        hfr_percent: Some(15.0),
        ..triggers()
    };
    let kept = bench.focus.set_triggers(on.clone()).unwrap();
    assert_eq!(kept, std::slice::from_ref(&on));
    // only a light that is kept is worth it
    bench.command("camera", look).await.unwrap();
    assert!(bench.focus.latest().is_none());
    assert_eq!(bench.light().await, Some(AutofocusReason::NoRun {}));
    let run = bench.focus.latest().unwrap();
    assert!(
        matches!(run.stage, AutofocusStage::Focused { .. }),
        "{run:?}"
    );
    assert!((bench.link.optics() - BEST).abs() < 25);
    assert_eq!(bench.light().await, None);

    bench.command("wheel", select(1)).await.unwrap();
    assert!(bench.free(), "a filter alone starts nothing");
    assert_eq!(
        bench.light().await,
        Some(AutofocusReason::Filter {
            from: Some("L".into()),
            to: "R".into()
        })
    );

    // stars that have grown, as when the tube has cooled
    for _ in 0..3 {
        assert_eq!(bench.light().await, None);
    }
    let away = DeviceCommand::MoveFocuser {
        position: BEST + 200,
    };
    bench.command("focuser", away).await.unwrap();
    for _ in 0..2 {
        assert_eq!(bench.light().await, None);
    }
    let Some(AutofocusReason::Hfr { from, to }) = bench.light().await else {
        panic!("{:?}", bench.focus.latest())
    };
    assert!(to > 1.15 * from, "{from} {to}");
    assert!((bench.link.optics() - BEST).abs() < 25);

    // a restart knows the settings and the last run
    let again = Autofocus::new(bench.rig.clone());
    assert_eq!(again.triggers(), [on]);
    let before = again.latest();
    again.command(&id("camera"), light(5.0)).await.unwrap();
    assert_eq!(again.latest(), before);
    bench.command("wheel", select(0)).await.unwrap();
    again.command(&id("camera"), light(5.0)).await.unwrap();
    assert_ne!(again.latest(), before);

    // and with all of them off it is left alone
    bench.focus.set_triggers(triggers()).unwrap();
    bench.command("wheel", select(1)).await.unwrap();
    assert_eq!(bench.light().await, None);
    bench.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_that_finds_no_focus_is_not_tried_before_every_light() {
    let (bench, _dir) = saving_bench(false).await;
    let blind = AutofocusTriggers {
        request: request(0.000_1, 100),
        filter: true,
        ..triggers()
    };
    bench.focus.set_triggers(blind).unwrap();
    // the light is taken all the same
    assert_eq!(bench.light().await, Some(AutofocusReason::NoRun {}));
    let run = bench.focus.latest().unwrap();
    assert!(matches!(run.stage, AutofocusStage::Failed { .. }));
    assert_eq!(bench.light().await, None);

    // one the daemon did not live to finish does not count as a run
    let started = JournalRecord::AutofocusStarted {
        backlash: None,
        request: request(5.0, 100),
        focuser: id("focuser"),
        position: 4_700,
        reason: None,
    };
    tokio::time::sleep(Duration::from_millis(5)).await;
    bench.rig.record(started).unwrap();
    let again = Autofocus::new(bench.rig.clone());
    again.command(&id("camera"), light(5.0)).await.unwrap();
    let reason = again.latest().unwrap().reason;
    assert_eq!(reason, Some(AutofocusReason::NoRun {}));
    bench.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_light_goes_ahead_when_autofocus_cannot_start() {
    let (bench, _dir) = saving_bench(false).await;
    let far = AutofocusTriggers {
        request: request(5.0, 20_000),
        filter: true,
        ..triggers()
    };
    bench.focus.set_triggers(far).unwrap();
    assert_eq!(bench.light().await, None);
    let skipped = bench.rig.journal().last_of("autofocus_skipped").unwrap();
    let Some(JournalRecord::AutofocusSkipped {
        reason, problem, ..
    }) = skipped.map(|e| e.record)
    else {
        panic!("not in the journal")
    };
    assert_eq!(reason, AutofocusReason::NoRun {});
    assert!(problem.contains("travel"), "{problem}");
    bench.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread")]
async fn lights_wait_their_turn_and_stop_refuses_them() {
    let (bench, _dir) = saving_bench(true).await;
    let on = AutofocusTriggers {
        request: request(0.3, 100),
        filter: true,
        ..triggers()
    };
    bench.focus.set_triggers(on).unwrap();
    let ask = || {
        let focus = bench.focus.clone();
        tokio::spawn(async move { focus.command(&id("camera"), light(0.3)).await })
    };

    // stopped, neither the light that waits nor the one behind it is taken
    let waiting = [ask(), ask()];
    bench.until(|run| !run.points.is_empty()).await;
    let abort = DeviceCommand::Abort {};
    bench.command("camera", abort).await.unwrap();
    for light in waiting {
        let result = light.await.unwrap();
        assert!(matches!(result, Err(DeviceError::Aborted(_))), "{result:?}");
    }
    let last = bench.camera().last_frame.unwrap();
    assert_eq!(last.image_type, ImageType::Focus);

    // it left the focuser partway, so the next lights need another run.
    // Cancelled, they are taken, and one run was enough for both
    let waiting = [ask(), ask()];
    let run = |run: &AutofocusRun| !run.stage.ended() && !run.points.is_empty();
    let started = bench.until(run).await.started_at_ms;
    assert!(bench.focus.cancel());
    for light in waiting {
        light.await.unwrap().unwrap();
    }
    let run = bench.focus.latest().unwrap();
    assert!(matches!(run.stage, AutofocusStage::Cancelled { .. }));
    assert_eq!(run.started_at_ms, started);
    assert_eq!(run.reason, Some(AutofocusReason::NoRun {}));
    let last = bench.camera().last_frame.unwrap();
    assert_eq!(last.image_type, ImageType::Light);

    // and a daemon that stops does not wait for the run
    let select = DeviceCommand::SelectFilter { slot: 1 };
    bench.command("wheel", select).await.unwrap();
    let light = ask();
    bench.until(|run| !run.stage.ended()).await;
    bench.focus.close();
    let result = tokio::time::timeout(Duration::from_secs(1), light).await;
    let result = result.expect("at once").unwrap();
    assert!(matches!(result, Err(DeviceError::Aborted(_))), "{result:?}");
    bench.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread")]
async fn triggers_that_make_no_sense_are_refused() {
    let bench = Setup::default().build().await;
    let nobody = AutofocusRequest {
        camera: id("other"),
        ..request(5.0, 100)
    };
    let bad = [
        AutofocusTriggers {
            request: nobody,
            ..triggers()
        },
        AutofocusTriggers {
            degrees: Some(0.0),
            ..triggers()
        },
        AutofocusTriggers {
            degrees: Some(f64::NAN),
            ..triggers()
        },
        AutofocusTriggers {
            hfr_percent: Some(-5.0),
            ..triggers()
        },
        AutofocusTriggers {
            minutes: Some(0),
            ..triggers()
        },
    ];
    for triggers in bad {
        let result = bench.focus.set_triggers(triggers.clone());
        assert!(
            matches!(result, Err(DeviceError::Rejected(_))),
            "{triggers:?}"
        );
    }
    assert!(bench.focus.triggers().is_empty());
    bench.rig.shutdown(Duration::from_secs(5));
}

fn survey(seconds: f64) -> BacklashRequest {
    BacklashRequest {
        request: request(seconds, 80),
        pairs: 2,
        firmware: Some(false),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn backlash_measures_slack_and_returns_to_the_normal_approach() {
    let dir = tempfile::tempdir().unwrap();
    let images = Arc::new(ImageFolder::open(dir.path(), 0).unwrap());
    let bench = Setup {
        start: 5020,
        images: Some(images),
        ..Setup::default()
    }
    .build()
    .await;
    let mut input = survey(5.);
    input.request.save = true;
    bench.focus.measure_backlash(input, ()).unwrap();
    let run = bench.ended().await;
    let b = run.backlash.as_ref().unwrap();
    assert_eq!(run.stage, AutofocusStage::Calibrated {});
    assert_eq!(bench.position(), 5020);
    assert_eq!(bench.link.optics(), 4980);
    assert!(b.restored && bench.free());
    assert_eq!(b.sweeps.len(), 4);
    assert_eq!(b.warning, None);
    let v = b.estimate.as_ref().unwrap();
    assert!((v.steps - 40.).abs() <= 8.);
    assert!(v.uncertainty > 0.);
    assert!(
        v.overshoot
            .is_some_and(|x| x as f64 > v.steps && x < b.preload)
    );
    assert!((80..=138).contains(&v.advice.step), "{v:?}");
    assert!(v.advice.seconds > 0. && v.advice.seconds <= 20.);
    assert!(v.advice.relative_error.is_some_and(|v| v < 0.1));
    assert_eq!(run.not_saved, None);
    let folder = dir.path().join(run.folder.as_ref().unwrap());
    let checked = capture_focus::replay::replay(&folder, 0.01, 0.001).unwrap();
    assert_eq!(checked.sweeps.len(), 4);
    assert!(
        checked
            .sweeps
            .iter()
            .all(|s| s.receipts_verified == s.frames.len())
    );
    assert!(checked.matches(), "{checked:?}");
    bench.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread")]
async fn backlash_limits_are_checked_before_moving() {
    let bench = Setup {
        start: 400,
        ..Setup::default()
    }
    .build()
    .await;
    for (pairs, step) in [(2, 80), (2, i32::MAX as u32), (1, 10), (4, 10)] {
        let mut test = survey(1.);
        test.pairs = pairs;
        test.request.step = step;
        assert!(matches!(
            bench.focus.measure_backlash(test, ()),
            Err(DeviceError::Rejected(_))
        ));
        assert!(bench.free());
    }
    assert_eq!(bench.position(), 400);
    assert!(bench.focus.latest().is_none());
    bench.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread")]
async fn backlash_cancel_returns_but_stop_never_moves_again() {
    for stop in [false, true] {
        let b = Setup {
            start: 5020,
            real_time: true,
            ..Setup::default()
        }
        .build()
        .await;
        b.focus.measure_backlash(survey(60.), ()).unwrap();
        b.until(|_| b.position() == 4700).await;
        if stop {
            b.rig
                .get("camera")
                .unwrap()
                .command(DeviceCommand::Abort {})
                .await
                .unwrap();
        } else {
            assert!(b.focus.cancel());
        }
        let run = b.ended().await;
        let report = run.backlash.unwrap();
        assert!(report.estimate.is_none());
        assert_eq!(report.restored, !stop);
        if stop {
            assert_eq!(
                run.stage,
                AutofocusStage::Stopped {
                    position: Some(4700)
                }
            );
        } else {
            assert_eq!(
                run.stage,
                AutofocusStage::Cancelled {
                    position: Some(5020)
                }
            );
        }
        assert!(b.free());
        b.rig.shutdown(Duration::from_secs(5));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn backlash_suppresses_correction_with_unknown_or_enabled_firmware() {
    for firmware in [None, Some(true)] {
        let b = Setup {
            start: 5020,
            ..Setup::default()
        }
        .build()
        .await;
        let mut input = survey(5.);
        input.firmware = firmware;
        b.focus.measure_backlash(input, ()).unwrap();
        let run = b.ended().await;
        let report = run.backlash.unwrap();
        assert_eq!(run.stage, AutofocusStage::Calibrated {});
        assert!(report.warning.is_some());
        assert!(report.estimate.unwrap().overshoot.is_none());
        b.rig.shutdown(Duration::from_secs(5));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn backlash_returns_early_on_weak_stars() {
    let b = Setup {
        start: 5020,
        ..Setup::default()
    }
    .build()
    .await;
    b.focus.measure_backlash(survey(0.0001), ()).unwrap();
    let run = b.ended().await;
    assert!(matches!(
        run.stage,
        AutofocusStage::Failed {
            position: Some(5020),
            ..
        }
    ));
    let report = run.backlash.unwrap();
    assert_eq!(report.sweeps.len(), 1);
    assert!(report.restored && report.estimate.is_none());
    b.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread")]
async fn absolute_hfr_checks_the_exact_previous_light_once_without_waiting_for_manual_frames() {
    let (b, _dir) = saving_bench(false).await;
    b.focus
        .set_triggers(AutofocusTriggers {
            hfr_limit_px: Some(2.5),
            ..triggers()
        })
        .unwrap();
    assert!(matches!(
        b.light().await,
        Some(AutofocusReason::HfrLimit {
            measured_px: None,
            ..
        })
    ));
    let first = b.focus.latest().unwrap();
    b.command("camera", DeviceCommand::look(0.01))
        .await
        .unwrap();
    assert_eq!(b.light().await, None);
    b.command(
        "focuser",
        DeviceCommand::MoveFocuser {
            position: BEST + 300,
        },
    )
    .await
    .unwrap();
    b.command("camera", light(5.)).await.unwrap();
    // No test-side wait for the analysis. The policy must await its own receipt.
    assert_eq!(b.focus.latest().unwrap().started_at_ms, first.started_at_ms);
    assert!(
        matches!(b.light().await,Some(AutofocusReason::HfrLimit {measured_px:Some(px),..}) if px>2.5)
    );
    assert_eq!(b.light().await, None);
    assert_eq!(
        b.rig
            .journal()
            .recent_of("autofocus_finished", 10)
            .unwrap()
            .len(),
        2
    );
    b.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread")]
async fn absolute_hfr_holds_a_poor_or_failed_sweep_across_restart_until_manual_recovery() {
    for blind in [false, true] {
        let (b, _dir) = saving_bench(false).await;
        let on = AutofocusTriggers {
            hfr_limit_px: Some(if blind { 4. } else { 0.1 }),
            request: request(if blind { 0.0001 } else { 5. }, 100),
            ..triggers()
        };
        b.focus.set_triggers(on.clone()).unwrap();
        let id = id("camera");
        let first = b.command("camera", light(5.)).await.unwrap_err();
        assert!(matches!(first, DeviceError::FocusHold(_)), "{first:?}");
        let before = b.focus.latest().unwrap();
        assert_eq!(matches!(before.stage, AutofocusStage::Failed { .. }), blind);
        let again = Autofocus::new(b.rig.clone());
        for focus in [b.focus.as_ref(), &again] {
            assert!(matches!(
                focus.command(&id, light(5.)).await,
                Err(DeviceError::FocusHold(_))
            ));
            assert_eq!(focus.latest().unwrap().started_at_ms, before.started_at_ms);
        }
        assert!(
            b.rig
                .journal()
                .recent_of("frame_saved", 10)
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            b.rig
                .journal()
                .recent_of("autofocus_finished", 10)
                .unwrap()
                .len(),
            1
        );
        assert!(b.free());
        b.command("camera", DeviceCommand::look(1.)).await.unwrap();
        if blind {
            b.focus.start(request(5., 100)).unwrap();
            assert!(matches!(
                b.ended().await.stage,
                AutofocusStage::Focused { .. }
            ));
        } else {
            b.focus
                .set_triggers(AutofocusTriggers {
                    hfr_limit_px: Some(4.),
                    ..on
                })
                .unwrap();
        }
        assert_eq!(b.light().await, None);
        b.rig.shutdown(Duration::from_secs(5));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn xisf_focus_reports_replay_without_converting_samples() {
    for profile in [
        capture_types::StarProfile::WideField,
        capture_types::StarProfile::LongFocal,
    ] {
        replay_xisf(profile).await;
    }
}

async fn replay_xisf(profile: capture_types::StarProfile) {
    let dir = tempfile::tempdir().unwrap();
    let images = ImageFolder::open(dir.path(), 0)
        .unwrap()
        .with_format(ImageFormat::Xisf);
    let b = Setup {
        images: Some(Arc::new(images)),
        ..Setup::default()
    }
    .build()
    .await;
    let request = saving(5.);
    b.rig.set_optics(
        request.camera.clone(),
        capture_types::Optics {
            star_profile: Some(profile),
            ..Default::default()
        },
    );
    b.focus.start(request).unwrap();
    let run = b.ended().await;
    b.rig.shutdown(Duration::from_secs(5));
    assert!(
        matches!(run.stage, AutofocusStage::Focused { .. }),
        "{run:?}"
    );
    assert_eq!(run.not_saved, None);
    let folder = dir.path().join(run.folder.as_ref().unwrap());
    let report: Report =
        serde_json::from_slice(&std::fs::read(folder.join("run.json")).unwrap()).unwrap();
    assert!(report.frames.len() >= 5);
    assert!(
        report
            .frames
            .iter()
            .all(|f| f.file.as_ref().unwrap().ends_with(".xisf"))
    );
    assert_eq!(report.measurement.as_ref().unwrap().star_profile, profile);
    assert!(
        report
            .frames
            .iter()
            .all(|f| f.stats.as_ref().unwrap().star_profile == profile)
    );
    let replay = capture_focus::replay::replay_with_field(&folder, 2., 0.05).unwrap();
    assert!(replay.sweeps.iter().all(|s| s.surface.is_some()));
    assert!(replay.matches(), "{replay:?}");
    assert!(replay.sweeps.iter().all(|s| s.star_profile == profile));
    assert!(
        replay
            .sweeps
            .iter()
            .all(|s| s.receipts_verified == s.frames.len())
    );
    let path = folder.join(report.frames[0].file.as_ref().unwrap());
    let mut modified = std::fs::read(&path).unwrap();
    modified[0] ^= 1;
    std::fs::write(&path, &modified).unwrap();
    let mismatch = capture_focus::replay::replay(&folder, 2., 0.05).unwrap_err();
    assert!(
        mismatch.contains("Frame differs from receipt"),
        "{mismatch}"
    );
    modified[0] ^= 1;
    std::fs::write(path, modified).unwrap();
    let mut switched = report;
    switched.measurement.as_mut().unwrap().star_profile = capture_types::StarProfile::Standard;
    for sample in &mut switched.frames {
        sample.stats.as_mut().unwrap().star_profile = capture_types::StarProfile::Standard;
    }
    std::fs::write(
        folder.join("run.json"),
        serde_json::to_vec(&switched).unwrap(),
    )
    .unwrap();
    let error = capture_focus::replay::replay(&folder, 2., 0.05).unwrap_err();
    assert!(error.contains("Expected star profile"), "{error}");
}
