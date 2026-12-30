//! Exposure runs on a simulated rig.

#[path = "../../capture-safety/tests/fake/mod.rs"]
mod fake;

use capture_device::frame::now_ms;
use capture_device::images::{Exposure, Saved};
use capture_device::{
    Analyst, DeviceError, Driver, DriverInfo, Frame, Images, InProcess, Interrupt, OwnerConfig,
    Rig, not_for,
};
use capture_driver_sim::{Defocus, FocusLink, SimCamera, SimFilterWheel, SimFocuser};
use capture_focus::Autofocus;
use capture_guide::Guider;
use capture_imaging::ImageFolder;
use capture_pointing::{Patience, Pointing};
use capture_safety::Safety;
use capture_session::ExposureRuns;
#[path = "simulated/horizon.rs"]
mod horizon;
#[path = "simulated/lamp.rs"]
mod lamp;
#[path = "simulated/moving.rs"]
mod moving;
#[path = "simulated/retry_save.rs"]
mod retry_save;
#[path = "../../capture-astro/tests/support/mod.rs"]
mod support;
use capture_store::Journal;
use capture_types::*;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

fn id(id: &str) -> DeviceId {
    DeviceId::new(id)
}

/// How far guide pulses have moved the guide camera's stars, in pixels.
type Shift = Arc<Mutex<(f64, f64)>>;

/// A mount that says it is where it was sent, at once. It takes the side of
/// the pier the meridian asks for, if it has a sidereal time and does not
/// balk.
struct Mount(MountState, Shift, Arc<AtomicBool>, Arc<AtomicBool>, Backend);

const MOUNT: MountState = MountState {
    model: None,
    ra_hours: 5.0,
    dec_degrees: 20.0,
    position_state: PositionState::Assumed,
    pier_side: None,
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
};

impl Driver for Mount {
    fn info(&self) -> DriverInfo {
        DriverInfo {
            class: DeviceClass::Mount,
            name: "A mount".into(),
            backend: self.4,
        }
    }
    fn state(&mut self) -> Result<DeviceState, DeviceError> {
        if self.4 == Backend::Indi && self.3.load(Ordering::SeqCst) {
            self.0.tracking = false;
            self.0.ra_hours = 9.;
            self.0.dec_degrees = 40.;
            return Err(DeviceError::Lost("Mount powered off".into()));
        }
        Ok(DeviceState::Mount(self.0.clone()))
    }
    fn command(&mut self, command: &DeviceCommand, _: &Interrupt) -> Result<(), DeviceError> {
        match *command {
            DeviceCommand::Slew {
                ra_hours,
                dec_degrees,
            } => {
                (self.0.ra_hours, self.0.dec_degrees) = (ra_hours, dec_degrees);
                if self.3.load(Ordering::SeqCst) {
                    self.0.position_state = PositionState::Unknown;
                }
                let balks = self.2.load(Ordering::SeqCst);
                if let Some(zero) = self.0.sidereal_zero_ms.filter(|_| !balks) {
                    let past = capture_astro::hour_angle(ra_hours, zero, now_ms()) >= 0.0;
                    let side = if past { PierSide::East } else { PierSide::West };
                    self.0.pier_side = Some(side);
                }
            }
            DeviceCommand::Tracking { enabled } => self.0.tracking = enabled,
            DeviceCommand::Park {} => self.0.parked = true,
            DeviceCommand::Unpark {} => self.0.parked = false,
            DeviceCommand::Abort {} => {}
            DeviceCommand::PulseGuide {
                direction,
                milliseconds,
            } => {
                let far = f64::from(milliseconds) * 7.5 / 4.0 / 1000.0;
                let across = far * self.0.dec_degrees.to_radians().cos();
                let mut shift = self.1.lock().unwrap();
                match direction {
                    // Report the controller's motion as well as the displacement
                    // in the guide image so calibration can measure axis parity.
                    GuideDirection::West => {
                        shift.0 += across;
                        self.0.ra_hours -= far * 4. / 54_000.;
                    }
                    GuideDirection::East => {
                        shift.0 -= across;
                        self.0.ra_hours += far * 4. / 54_000.;
                    }
                    GuideDirection::North => {
                        shift.1 -= far;
                        self.0.dec_degrees += far * 4. / 3600.;
                    }
                    GuideDirection::South => {
                        shift.1 += far;
                        self.0.dec_degrees -= far * 4. / 3600.;
                    }
                }
            }
            _ => return Err(not_for(DeviceClass::Mount, command)),
        }
        Ok(())
    }
}

/// Measures frames, and says the camera points a degree from where the
/// mount says, or fails for as long as there are clouds.
type StarCounts = Arc<Mutex<std::collections::VecDeque<u32>>>;
struct Solves(Arc<AtomicBool>, Arc<AtomicUsize>, StarCounts);

impl Analyst for Solves {
    fn analyse(&mut self, frame: &Frame) -> Result<FrameStats, String> {
        // The drift fixture supplies a synthetic solve. Schedule it as soon
        // as that light arrives, before analysis can be superseded on a busy runner.
        if self.1.load(Ordering::SeqCst) != 0 && frame.summary.capture_id.is_some() {
            return Ok(FrameStats::default());
        }
        if frame.summary.exposure_seconds == 0.25
            && let Some(star_count) = self.2.lock().unwrap().pop_front()
        {
            return Ok(FrameStats {
                star_count,
                ..Default::default()
            });
        }
        InProcess.analyse(frame)
    }
    fn solve(&mut self, exposure: &Exposure) -> Result<PlateSolution, String> {
        if self.0.load(Ordering::SeqCst) {
            return Err("Clouds".into());
        }
        let mount = exposure.after.iter().find_map(|d| match &d.state {
            Some(DeviceState::Mount(m)) => Some(m),
            _ => None,
        });
        let mount = mount.ok_or("There is no mount")?;
        let at_ms = exposure.frame.summary.started_at_ms;
        let (ra, dec) = capture_astro::j2000(mount.ra_hours, mount.dec_degrees, at_ms);
        // Displace exactly one saved light, never a centering exposure.
        let drift = if exposure.frame.summary.capture_id.is_some() {
            self.1.swap(0, Ordering::SeqCst) as f64 / 3600.
        } else {
            0.
        };
        Ok(PlateSolution {
            ra_hours: ra / 15.0,
            dec_degrees: dec + 1.0 + drift,
            scale_arcsec: 1.0,
            rotation_degrees: 0.0,
            mirrored: false,
            matched_stars: 50,
            rms_arcsec: 0.5,
            mount_offset_arcsec: None,
        })
    }
}

/// An image folder whose disk fails for the first few frames.
struct Failing(ImageFolder, AtomicUsize);

impl Images for Failing {
    fn ready(&self) -> Result<(), String> {
        self.0.ready()
    }
    fn save(&self, exposure: &Exposure) -> Result<Saved, String> {
        let left = self
            .1
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1));
        match left {
            Ok(_) => Err("The disk went away".into()),
            Err(_) => self.0.save(exposure),
        }
    }
    fn new_folder(&self, camera: &DeviceId, kind: ImageType, at: u64) -> Result<String, String> {
        self.0.new_folder(camera, kind, at)
    }
    fn save_beside(&self, folder: &str, name: &str, bytes: &[u8]) -> Result<Saved, String> {
        self.0.save_beside(folder, name, bytes)
    }
}

struct Unplug(SimCamera, Arc<AtomicBool>);
impl Driver for Unplug {
    fn info(&self) -> DriverInfo {
        self.0.info()
    }
    fn state(&mut self) -> Result<DeviceState, DeviceError> {
        self.0.state()
    }
    fn frame(&self) -> Option<Frame> {
        self.0.frame()
    }
    fn command(
        &mut self,
        command: &DeviceCommand,
        interrupt: &Interrupt,
    ) -> Result<(), DeviceError> {
        if self.1.swap(false, Ordering::SeqCst) {
            return Err(DeviceError::Lost("Guide camera disconnected".into()));
        }
        self.0.command(command, interrupt)
    }
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum CoolerFault {
    #[default]
    Normal,
    Stale,
    Hot,
    Power,
    NoAbort,
    Lost,
}

struct Chilled(SimCamera, Arc<Mutex<CoolerFault>>);
impl Driver for Chilled {
    fn info(&self) -> DriverInfo {
        self.0.info()
    }
    fn frame(&self) -> Option<Frame> {
        self.0.frame()
    }
    fn state(&mut self) -> Result<DeviceState, DeviceError> {
        let DeviceState::Camera(mut c) = self.0.state()? else {
            unreachable!()
        };
        match *self.1.lock().unwrap() {
            CoolerFault::Normal => {}
            CoolerFault::NoAbort => c.can_abort = Some(false),
            CoolerFault::Stale => c.temperature_at_ms = Some(1),
            CoolerFault::Hot => c.temperature_c = Some(39.),
            CoolerFault::Power => c.cooler.as_mut().unwrap().target_c = None,
            CoolerFault::Lost => return Err(DeviceError::Lost("Camera unplugged".into())),
        }
        Ok(DeviceState::Camera(c))
    }
    fn command(
        &mut self,
        command: &DeviceCommand,
        interrupt: &Interrupt,
    ) -> Result<(), DeviceError> {
        self.0.command(command, interrupt)
    }
}

struct Bench {
    flat_rates: Arc<Mutex<std::collections::VecDeque<f64>>>,
    thermal: Arc<Mutex<CoolerFault>>,
    unplug: Arc<AtomicBool>,
    safety: Safety,
    rig: Arc<Rig>,
    focus: Arc<Autofocus>,
    pointing: Arc<Pointing>,
    guider: Arc<Guider>,
    runs: ExposureRuns,
    /// Neither the frames to centre with nor the guide camera see stars.
    clouds: Arc<AtomicBool>,
    guide_skew: Arc<AtomicBool>,
    counts: StarCounts,
    drift: Arc<AtomicUsize>,
    /// The mount stays on its side of the pier.
    balks: Arc<AtomicBool>,
    lose_position: Arc<AtomicBool>,
    /// Where the frames go.
    dir: tempfile::TempDir,
}

fn pointing(rig: &Arc<Rig>) -> Pointing {
    let patience = Patience {
        settle: Duration::from_millis(10),
        ..Patience::default()
    };
    Pointing::with_patience(rig.clone(), patience)
}

/// How long something may take to happen.
const PATIENCE: Duration = Duration::from_secs(60);
const SOON: [Duration; 2] = [Duration::from_millis(20); 2];
/// How long a run waits for a lost guide star.
const LOST: Duration = Duration::from_millis(300);

/// A rig whose exposures take their time if `real_time`, and whose disk
/// fails for the first `failures` frames.
async fn bench(real_time: bool, failures: usize, waits: &[Duration]) -> Bench {
    bench_with(MOUNT, real_time, failures, waits).await
}

async fn bench_with(
    mount: MountState,
    real_time: bool,
    failures: usize,
    waits: &[Duration],
) -> Bench {
    bench_with_panel(mount, real_time, failures, waits, None).await
}

async fn bench_with_panel(
    mount: MountState,
    real_time: bool,
    failures: usize,
    waits: &[Duration],
    panel: Option<Box<dyn Driver>>,
) -> Bench {
    bench_with_backend(mount, real_time, failures, waits, panel, Backend::Simulator).await
}

async fn bench_with_backend(
    mount: MountState,
    real_time: bool,
    failures: usize,
    waits: &[Duration],
    panel: Option<Box<dyn Driver>>,
    backend: Backend,
) -> Bench {
    let dir = tempfile::tempdir().unwrap();
    let folder = ImageFolder::open(dir.path(), 0).unwrap();
    let images = Failing(folder, AtomicUsize::new(failures));
    let link = FocusLink::default();
    let defocus = Defocus {
        link: link.clone(),
        best: 5_000,
        sigma_per_step: 0.01,
    };
    let flat_rates = Arc::new(Mutex::new(std::collections::VecDeque::new()));
    let rates = flat_rates.clone();
    let mut camera = SimCamera::new(320, 240)
        .with_flat_rate(move || rates.lock().unwrap().pop_front().unwrap_or(29400.))
        .with_settings()
        .with_defocus("camera", defocus);
    if real_time {
        camera = camera.in_real_time();
    }
    let focuser = SimFocuser::new(4_900, 10_000, 0, link).with_step_time(Duration::from_nanos(100));
    let wheel = SimFilterWheel::new(["L", "R", "Ha"]).with_slot_time(Duration::from_millis(1));
    let clouds = Arc::new(AtomicBool::new(false));
    let balks = Arc::new(AtomicBool::new(false));
    let lose_position = Arc::new(AtomicBool::new(false));
    let (shift, sky) = (Shift::default(), clouds.clone());
    let guide_skew = Arc::new(AtomicBool::new(false));
    let skew = guide_skew.clone();
    let seen = shift.clone();
    let unplug = Arc::new(AtomicBool::new(false));
    let guide = SimCamera::new(320, 240)
        .in_real_time()
        .looking_at(Box::new(move || {
            if sky.load(Ordering::SeqCst) {
                return Some(Vec::new());
            }
            let (x, y) = *seen.lock().unwrap();
            let x = if skew.load(Ordering::SeqCst) {
                x + 0.42 * y
            } else {
                x
            };
            Some(vec![(150.0 + x, 110.0 + y, 60_000.0 / GUIDE_SECONDS)])
        }));
    let thermal = Arc::new(Mutex::new(CoolerFault::Normal));
    let devices: [(&str, Box<dyn Driver>); 7] = [
        (
            "rotator",
            Box::new(capture_driver_sim::SimRotator::new(RotatorTravel {
                min_degrees: 0.,
                max_degrees: 120.,
                reversed: false,
            })),
        ),
        (
            "camera",
            Box::new(Chilled(camera.with_cooler(30.), thermal.clone())),
        ),
        ("focuser", Box::new(focuser)),
        ("wheel", Box::new(wheel)),
        (
            "mount",
            Box::new(Mount(
                mount,
                shift,
                balks.clone(),
                lose_position.clone(),
                backend,
            )),
        ),
        ("guide", Box::new(Unplug(guide, unplug.clone()))),
        ("other", Box::new(SimCamera::new(320, 240))),
    ];
    let mut rig = Rig::saving(Arc::new(Journal::in_memory().unwrap()), Arc::new(images));
    let sky = clouds.clone();
    let drift = Arc::new(AtomicUsize::new(0));
    let counts = StarCounts::default();
    let stars = counts.clone();
    let offset = drift.clone();
    rig.set_analysts(Arc::new(move || {
        Box::new(Solves(sky.clone(), offset.clone(), stars.clone()))
    }));
    let mut train = vec![id("mount"), id("focuser"), id("wheel"), id("rotator")];
    if panel.is_some() {
        train.push(id("panel"));
    }
    for (name, driver) in devices.into_iter().chain(panel.map(|p| ("panel", p))) {
        rig.add(id(name), driver, OwnerConfig::default()).unwrap();
    }
    rig.set_light_path(id("camera"), train);
    rig.set_light_path(id("guide"), vec![id("mount")]);
    for device in rig.devices() {
        assert!(device.settled(Duration::from_secs(5)).await);
    }
    let rig = Arc::new(rig);
    let focus = Arc::new(Autofocus::new(rig.clone()));
    let pointing = Arc::new(pointing(&rig));
    let guider = Arc::new(Guider::new(rig.clone()));
    let safety = Safety::new(rig.clone());
    Bench {
        flat_rates,
        thermal,
        unplug,
        runs: ExposureRuns::with_waits(
            rig.clone(),
            focus.clone(),
            pointing.clone(),
            guider.clone(),
            safety.clone(),
            waits,
            LOST,
        ),
        safety,
        pointing,
        guider,
        clouds,
        guide_skew,
        counts,
        drift,
        balks,
        lose_position,
        rig,
        focus,
        dir,
    }
}

impl Bench {
    fn run(&self, camera: &str) -> Option<ExposureRun> {
        let mut all = self.runs.latest().into_iter();
        all.find(|r| r.request.camera.0 == camera)
    }

    /// Waits for the main camera's run to be as `is` says.
    #[track_caller]
    fn until(&self, is: impl Fn(&ExposureRun) -> bool) -> impl Future<Output = ExposureRun> {
        let from = std::panic::Location::caller();
        self.wait_until(is, from)
    }

    async fn wait_until(
        &self,
        is: impl Fn(&ExposureRun) -> bool,
        from: &std::panic::Location<'_>,
    ) -> ExposureRun {
        let begun = Instant::now();
        while begun.elapsed() < PATIENCE {
            if let Some(run) = self.run("camera").filter(&is) {
                return run;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let journal = self.rig.journal().recent(None, 60).unwrap();
        for entry in journal.iter().rev() {
            eprintln!("{} {:?} {:?}", entry.at_ms, entry.device, entry.record);
        }
        panic!("never, from {from}: {:?}", self.run("camera"));
    }

    async fn paused(&self) -> (ExposureRun, Option<String>) {
        let run = self
            .until(|run| matches!(run.stage, ExposureStage::Paused { .. }))
            .await;
        match run.stage.clone() {
            ExposureStage::Paused { reason } => (run, reason),
            _ => unreachable!(),
        }
    }

    async fn command(&self, device: &str, command: DeviceCommand) {
        let device = self.rig.get(device).unwrap();
        device.command(command).await.unwrap();
    }

    /// The names of the files that were saved, oldest first.
    fn files(&self) -> Vec<String> {
        let mut found = Vec::new();
        let mut folders = vec![self.dir.path().to_owned()];
        while let Some(folder) = folders.pop() {
            for entry in std::fs::read_dir(folder).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    if path.file_name().is_some_and(|name| name != "GUIDE") {
                        folders.push(path);
                    }
                } else if path.extension().is_some_and(|e| e == "fits") {
                    found.push(path.file_stem().unwrap().to_str().unwrap().to_owned());
                }
            }
        }
        // by the frame's number, which ends the name
        found.sort_by_key(|name| name.rsplit('_').next().unwrap().to_owned());
        found
    }
}

fn step(filter: Option<&str>, seconds: f64, count: u32) -> ExposureStep {
    ExposureStep {
        auto_flat: None,
        settings: None,
        filter: filter.map(Into::into),
        seconds,
        image_type: ImageType::Light,
        count,
    }
}

fn auto_flat(source: FlatSource, filter: &str, degrees: f64) -> ExposureStep {
    ExposureStep {
        image_type: ImageType::Flat,
        auto_flat: Some(AutoFlat {
            source,
            brightness: None,
            target_adu: 30000,
            tolerance_percent: 5.,
            min_seconds: 0.01,
            max_seconds: 5.,
            rotation: Some(degrees),
        }),
        settings: Some(ExposureSettings {
            gain: Some(100),
            offset: Some(31),
            bin: Some(2),
            ..Default::default()
        }),
        ..step(Some(filter), 1., 2)
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn automatic_flats_reprobe_on_filter_and_rotation_and_never_save_a_trial() {
    let bench = bench(false, 0, &SOON).await;
    let steps = vec![
        auto_flat(FlatSource::Panel, "L", 20.),
        auto_flat(FlatSource::Twilight, "Ha", 75.),
    ];
    // Saturation, a panel, then rapidly brightening sky that settles.
    bench
        .flat_rates
        .lock()
        .unwrap()
        .extend([89000., 29400., 29400., 29400., 15000., 45000., 29400.]);
    bench.runs.start(request(steps, 1)).unwrap();
    let run = bench
        .until(|run| run.stage.ended() || matches!(run.stage, ExposureStage::Paused { .. }))
        .await;
    assert_eq!(run.stage, ExposureStage::Done {});
    assert_eq!(run.taken, vec![2, 2]);
    assert_eq!(bench.files().len(), 4);
    let log = bench.rig.journal().recent(None, 250).unwrap();
    let mut saved = vec![];
    let mut trials = vec![];
    for item in log.into_iter().rev() {
        match item.record {
            JournalRecord::FlatTrial { reading, .. } => trials.push(reading),
            JournalRecord::FrameSaved {
                frame: Some(frame),
                file,
                ..
            } => {
                let data = std::fs::read(bench.dir.path().join(file)).unwrap();
                for key in [
                    "FLATSRC", "FLATTGT", "FLATMED", "FLATCLIP", "ROTMECH", "EXPTIME", "GAIN",
                    "OFFSET", "XBINNING",
                ] {
                    assert!(
                        data.as_chunks::<80>()
                            .0
                            .iter()
                            .take(150)
                            .any(|c| c.starts_with(key.as_bytes())),
                        "missing {key}"
                    );
                }
                saved.push(frame);
            }
            _ => {}
        }
    }
    assert!(trials.len() > 2);
    assert!(trials.iter().all(|t| !t.accepted));
    assert!(trials[0].clipped_percent > 90.);
    assert_eq!(saved.len(), 4);
    for (i, frame) in saved.iter().enumerate() {
        let read = frame.flat.unwrap();
        assert!(read.accepted && read.median_adu.abs_diff(30000) <= 1500);
        assert_eq!(frame.run_frame, Some((run.started_at_ms, (i + 1) as u64)));
        assert_eq!(read.rotation, Some(if i < 2 { 20. } else { 75. }));
        assert_eq!(
            frame.filter.as_deref(),
            Some(if i < 2 { "L" } else { "Ha" })
        );
        let settings = frame.settings.unwrap();
        assert_eq!(
            (settings.gain, settings.offset, settings.bin),
            (Some(100), Some(31), Some(2))
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn automatic_flats_pause_on_unreachable_signal_and_reject_unsafe_angles() {
    let bench = bench(false, 0, &SOON).await;
    let mut flat = auto_flat(FlatSource::Twilight, "R", 180.);
    refused(
        bench.runs.start(request(vec![flat.clone()], 1)),
        "Rotator limit",
    );
    let config = flat.auto_flat.as_mut().unwrap();
    config.rotation = Some(80.);
    config.max_seconds = 1.;
    bench.flat_rates.lock().unwrap().push_back(1000.);
    bench.runs.start(request(vec![flat], 1)).unwrap();
    let (paused, reason) = bench.paused().await;
    assert!(reason.unwrap().contains("exposure limits"));
    assert_eq!(paused.taken, vec![0]);
    assert!(bench.files().is_empty());
    bench.runs.resume(&id("camera")).unwrap();
    let done = bench.until(|run| run.stage.ended()).await;
    assert_eq!(done.taken, vec![2]);
}

#[tokio::test(flavor = "multi_thread")]
async fn automatic_flats_end_during_probe_is_final() {
    let bench = bench(true, 0, &SOON).await;
    let flat = auto_flat(FlatSource::Panel, "Ha", 0.);
    bench.runs.start(request(vec![flat], 1)).unwrap();
    bench
        .until(|run| matches!(run.stage, ExposureStage::FindingFlat { .. }))
        .await;
    bench.runs.end(&id("camera")).unwrap();
    let run = bench.until(|run| run.stage.ended()).await;
    assert_eq!(run.taken, vec![0]);
    assert!(bench.files().is_empty());
    assert!(bench.rig.get("wheel").unwrap().summary().held_by.is_none());
}

fn request(steps: Vec<ExposureStep>, rounds: u32) -> ExposureRequest {
    ExposureRequest {
        cloud_guard: false,
        mount_dither: None,
        camera: id("camera"),
        steps,
        rounds,
        center_on: None,
        guide: None,
        flip: None,
        cooling: None,
        limits: None,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn step_overrides_are_scoped_to_one_light_even_after_a_pause() {
    use capture_types::{ExposureSettings, Region};
    let bench = bench(true, 0, &SOON).await;
    let camera = id("camera");
    let overrides = ExposureSettings {
        gain: Some(155),
        offset: Some(17),
        bin: Some(2),
        readout_mode: Some(1),
        region: Some(Region {
            x: 3,
            y: 2,
            width: 120,
            height: 84,
        }),
    };
    let configured = |settings| ExposureStep {
        settings: Some(settings),
        ..step(None, 0.12, 1)
    };
    for bad in [
        ExposureSettings {
            bin: Some(4),
            ..overrides
        },
        ExposureSettings {
            readout_mode: Some(99),
            ..overrides
        },
        ExposureSettings {
            gain: Some(-1),
            ..overrides
        },
        ExposureSettings {
            region: Some(Region {
                x: u32::MAX,
                ..overrides.region.unwrap()
            }),
            ..overrides
        },
    ] {
        assert!(matches!(
            bench.runs.start(request(vec![configured(bad)], 1)),
            Err(DeviceError::Rejected(_))
        ));
    }
    bench
        .runs
        .start(request(
            vec![
                step(None, 0.6, 1),
                configured(overrides),
                step(None, 0.1, 1),
            ],
            1,
        ))
        .unwrap();
    let handle = bench.rig.get("camera").unwrap();
    bench
        .until(|_| {
            matches!(
                handle.snapshot().running,
                Some(DeviceCommand::Expose { .. })
            )
        })
        .await;
    bench.runs.pause(&camera).unwrap();
    let (paused, _) = bench.paused().await;
    assert_eq!(paused.taken, [1, 0, 0]);
    bench
        .command(
            "camera",
            DeviceCommand::SetCamera {
                gain: Some(90),
                offset: Some(24),
            },
        )
        .await;
    bench.runs.resume(&camera).unwrap();
    bench.until(|r| r.stage.ended()).await;
    let journal = bench
        .rig
        .journal()
        .captures(Some(&camera), None, 5)
        .unwrap();
    assert_eq!(journal.len(), 3);
    let JournalRecord::FrameSaved {
        frame: Some(frame),
        file,
        ..
    } = &journal[1].record
    else {
        panic!()
    };
    assert_eq!(frame.settings, Some(overrides));
    assert_eq!((frame.width, frame.height), (120, 84));
    let bytes = std::fs::read(bench.dir.path().join(file)).unwrap();
    for (key, value) in [
        ("GAIN", 155),
        ("OFFSET", 17),
        ("XBINNING", 2),
        ("YBINNING", 2),
        ("XORGSUBF", 6),
        ("YORGSUBF", 4),
        ("READMODE", 1),
        ("NAXIS1", 120),
        ("NAXIS2", 84),
    ] {
        let card = bytes
            .as_chunks::<80>()
            .0
            .iter()
            .find(|c| c.starts_with(key.as_bytes()))
            .unwrap();
        assert_eq!(
            std::str::from_utf8(&card[10..30]).unwrap().trim(),
            value.to_string(),
            "{key}"
        );
    }
    let last = handle.frame().unwrap();
    let defaults = last.summary.settings.unwrap();
    assert_eq!((last.width, last.height), (320, 240));
    assert_eq!(
        (
            defaults.gain,
            defaults.offset,
            defaults.bin,
            defaults.readout_mode
        ),
        (Some(90), Some(24), Some(1), Some(0))
    );
    bench.rig.shutdown(Duration::from_secs(5));
}

fn cooled(wait: u32) -> ExposureRequest {
    ExposureRequest {
        cooling: Some(RunCooling {
            target_c: 0,
            tolerance_c: 0.5,
            within_seconds: wait,
            settle_seconds: 0,
        }),
        ..request(vec![step(None, 0.15, 1)], 1)
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn clearance_holds_a_light_that_would_cross_a_pier_limit() {
    let m = MountState {
        position_state: PositionState::Known,
        pier_side: Some(PierSide::West),
        sidereal_zero_ms: Some(capture_astro::sidereal_zero(
            5.,
            capture_device::frame::now_ms(),
        )),
        ..MOUNT
    };
    let b = bench_with(m, true, 0, &SOON).await;
    b.safety
        .set_clearance(
            MountLimits {
                pier: Some(PierLimits {
                    east_min: 0.,
                    east_max: 12.,
                    west_min: -12.,
                    west_max: 0.01,
                }),
                ..Default::default()
            },
            (0., 0.),
        )
        .unwrap();
    b.safety.begin();
    b.runs
        .start(request(vec![step(None, 0.2, 1), step(None, 90., 1)], 1))
        .unwrap();
    let (run, reason) = b.paused().await;
    let reason = reason.unwrap();
    assert!(
        reason.contains("West pier limit") && reason.contains(" in "),
        "{reason}"
    );
    assert_eq!(run.taken, [1, 0]);
    assert_eq!(b.files().len(), 1);
    b.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread")]
async fn cooling_requires_a_cooler_and_waits_for_fresh_samples() {
    let b = bench(true, 0, &SOON).await;
    refused(
        b.runs.start(ExposureRequest {
            camera: id("other"),
            ..cooled(5)
        }),
        "no cooler",
    );
    let mut wanted = cooled(15);
    wanted.cooling.as_mut().unwrap().settle_seconds = 1;
    let before = Instant::now();
    b.runs.start(wanted).unwrap();
    b.until(|r| matches!(r.stage, ExposureStage::Cooling { .. }))
        .await;
    assert!(b.files().is_empty());
    b.complete_lights(1).await;
    assert!(before.elapsed() >= Duration::from_secs(1));
    let frame = b.rig.get("camera").unwrap().frame().unwrap();
    assert_eq!(frame.sensor.temperature_c, Some(0.));
    assert_eq!(frame.sensor.target_c, Some(0.));
    b.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread")]
async fn cooling_pauses_on_stale_temperature_no_power_and_failed_settle() {
    for (kind, reason) in [
        (CoolerFault::Stale, "fresh"),
        (CoolerFault::Hot, "outside"),
        (CoolerFault::Power, "power"),
    ] {
        let b = bench(true, 0, &SOON).await;
        *b.thermal.lock().unwrap() = kind;
        b.runs.start(cooled(2)).unwrap();
        let (run, why) = b.paused().await;
        let why = why.unwrap();
        assert!(why.contains(reason), "{why}");
        assert_eq!(run.taken, [0]);
        assert!(b.files().is_empty());
        b.rig.shutdown(Duration::from_secs(5));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn cooling_rechecks_a_reconnected_camera_and_stop_is_prompt() {
    let b = bench(true, 0, &SOON).await;
    *b.thermal.lock().unwrap() = CoolerFault::Hot;
    b.runs.start(cooled(30)).unwrap();
    b.until(|r| matches!(r.stage, ExposureStage::Cooling { .. }))
        .await;
    *b.thermal.lock().unwrap() = CoolerFault::Lost;
    let d = b.rig.get("camera").unwrap();
    b.until(|_| d.snapshot().connection != Connection::Connected)
        .await;
    *b.thermal.lock().unwrap() = CoolerFault::Stale;
    b.until(|_| d.snapshot().connection == Connection::Connected)
        .await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(b.files().is_empty());
    *b.thermal.lock().unwrap() = CoolerFault::Normal;
    b.complete_lights(1).await;
    *b.thermal.lock().unwrap() = CoolerFault::Hot;
    b.until(
        |_| matches!(d.snapshot().state,Some(DeviceState::Camera(c)) if c.temperature_c==Some(39.)),
    )
    .await;
    let next = b.runs.start(cooled(60)).unwrap();
    b.until(|r| matches!(r.stage, ExposureStage::Cooling { .. }))
        .await;
    b.runs.end(&next.request.camera).unwrap();
    let ended = tokio::time::timeout(Duration::from_secs(5), b.until(|r| r.stage.ended()))
        .await
        .unwrap();
    assert_eq!(ended.taken, [0]);
    assert_eq!(b.files().len(), 1);
    b.rig.shutdown(Duration::from_secs(5));
}

fn refused<T: std::fmt::Debug>(result: Result<T, DeviceError>, why: &str) {
    match result {
        Err(DeviceError::Rejected(e)) => assert!(e.contains(why), "{e}"),
        other => panic!("{other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn run_deadline_crosses_midnight_and_excludes_a_light_that_would_overrun() {
    let mut bench = bench(true, 0, &SOON).await;
    let midnight = 1_797_811_200_000;
    let clock = Arc::new(AtomicU64::new(midnight - 300));
    let read = clock.clone();
    bench.runs = bench.runs.with_clock(move || read.load(Ordering::SeqCst));
    let mut lights = request(vec![step(None, 0.5, 3)], 1);
    lights.limits = Some(RunLimits {
        stop_at_ms: Some(midnight + 400),
        ..RunLimits::default()
    });
    bench.runs.start(lights).unwrap();
    let handle = bench.rig.get("camera").unwrap();
    bench.until(|_| handle.snapshot().running.is_some()).await;
    clock.store(midnight + 10, Ordering::SeqCst);
    let run = bench.until(|r| r.stage.ended()).await;
    assert_eq!(run.taken, [1]);
    assert_eq!(
        run.stage,
        ExposureStage::Limited {
            reason: "Stop time".into()
        }
    );
    assert_eq!(bench.files().len(), 1);
    let last = bench
        .rig
        .journal()
        .last_of("exposure_run")
        .unwrap()
        .unwrap();
    assert_eq!(
        last.record,
        JournalRecord::ExposureRun { run: Box::new(run) }
    );
    bench.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread")]
async fn resuming_after_dawn_keeps_the_original_night_even_after_restart() {
    let mut bench = bench(true, 0, &SOON).await;
    let midnight = 1_797_811_200_000;
    bench.runs = bench.runs.with_clock(move || midnight);
    let mut lights = request(vec![step(None, 0.2, 3)], 1);
    lights.limits = Some(RunLimits {
        dawn: true,
        ..RunLimits::default()
    });
    refused(bench.runs.start(lights.clone()), "site");
    bench.rig.set_site(51.5, 0.);
    let started = bench.runs.start(lights).unwrap();
    let dawn = started.deadline.unwrap();
    assert_eq!(dawn.reason, "Dawn");
    assert!(dawn.at_ms > midnight && dawn.at_ms < midnight + 9 * 3_600_000);
    bench.runs.pause(&id("camera")).unwrap();
    let (paused, _) = bench.paused().await;
    let after = dawn.at_ms + 100;
    bench.runs = ExposureRuns::new(
        bench.rig.clone(),
        bench.focus.clone(),
        bench.pointing.clone(),
        bench.guider.clone(),
        bench.safety.clone(),
    )
    .with_clock(move || after);
    bench.runs.resume(&id("camera")).unwrap();
    let ended = bench.until(|r| r.stage.ended()).await;
    assert_eq!(ended.deadline, Some(dawn));
    assert_eq!(ended.taken, paused.taken);
    assert_eq!(
        ended.stage,
        ExposureStage::Limited {
            reason: "Dawn".into()
        }
    );
    bench.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread")]
async fn low_targets_end_before_moving_the_mount() {
    let bench = bench(false, 0, &SOON).await;
    bench.rig.set_site(60., 0.);
    let mut lights = request(vec![step(None, 0.2, 3)], 1);
    lights.limits = Some(RunLimits {
        min_altitude_degrees: Some(45.),
        ..RunLimits::default()
    });
    refused(bench.runs.start(lights.clone()), "target");
    lights.center_on = target(Vec::new()).center_on;
    bench.runs.start(lights).unwrap();
    let run = bench.until(|r| r.stage.ended()).await;
    assert_eq!(
        run.stage,
        ExposureStage::Limited {
            reason: "Altitude 45°".into()
        }
    );
    assert!(bench.centerings().is_empty());
    assert!(bench.files().is_empty());
    bench.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread")]
async fn sequences_survive_restart_independently_of_the_live_run() {
    let bench = bench(true, 0, &SOON).await;
    let original = request(vec![step(Some("L"), 0.1, 2)], 2);
    let save = |name: &str, request| bench.runs.set_sequence(name.to_owned(), request);
    refused(save(" ", Some(original.clone())), "characters");
    refused(save("a/b", Some(original.clone())), "slashes");
    assert!(save("Bad", Some(request(vec![step(Some("missing"), 1., 1)], 1))).is_err());
    save("M 42", Some(original.clone())).unwrap();
    save("Remove", Some(original.clone())).unwrap();
    assert!(bench.runs.latest().is_empty());
    let active = bench.runs.sequences()[0].request.clone();
    bench.runs.start(active).unwrap();
    let edited = guided(9, Some(3));
    save("M 42", Some(edited.clone())).unwrap();
    save("Remove", None).unwrap();
    let run = bench.until(|r| r.stage.ended()).await;
    assert_eq!(run.request, original);
    assert_eq!(run.taken, [4]);
    let again = ExposureRuns::new(
        bench.rig.clone(),
        bench.focus.clone(),
        bench.pointing.clone(),
        bench.guider.clone(),
        bench.safety.clone(),
    );
    assert_eq!(
        again.sequences(),
        vec![capture_types::SavedSequence {
            name: "M 42".into(),
            request: edited
        }]
    );
    assert_eq!(again.latest(), vec![run]);
    bench.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread")]
async fn it_takes_every_frame_in_order() {
    let bench = bench(false, 0, &SOON).await;
    let steps = vec![step(Some("Ha"), 3.0, 2), step(Some("L"), 1.0, 1)];
    let run = bench.runs.start(request(steps, 2)).unwrap();
    assert_eq!(
        (run.taken, run.stage),
        (vec![0, 0], ExposureStage::Running {})
    );
    let run = bench.until(|run| run.stage.ended()).await;
    assert_eq!(run.stage, ExposureStage::Done {});
    assert_eq!(run.taken, [4, 2]);
    let filters: Vec<_> = bench
        .files()
        .iter()
        .map(|f| f.split('_').nth_back(2).unwrap().to_owned())
        .collect();
    assert_eq!(filters, ["Ha", "Ha", "L", "Ha", "Ha", "L"]);

    // over, so nothing more can be asked of it, and another can start
    refused(bench.runs.pause(&id("camera")), "no run");
    refused(bench.runs.resume(&id("camera")), "no run");
    refused(bench.runs.end(&id("camera")), "no run");
    let again = bench.runs.start(request(vec![step(None, 1.0, 1)], 1));
    again.unwrap();
    bench
        .until(|run| run.stage.ended() && run.taken == [1])
        .await;
    bench.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_that_cannot_work_is_refused() {
    let bench = bench(false, 0, &SOON).await;
    let refuse = |request, why| refused(bench.runs.start(request), why);
    let one = || vec![step(None, 1.0, 1)];
    let of = |camera: &str| ExposureRequest {
        camera: id(camera),
        ..request(one(), 1)
    };
    refuse(of("nobody"), "no camera");
    refuse(of("wheel"), "no camera");
    refuse(request(vec![], 1), "1 to 50 steps");
    refuse(request(one(), 0), "1 to 10000 frames");
    refuse(request(vec![step(None, 1.0, u32::MAX)], u32::MAX), "frames");
    refuse(request(vec![step(None, 1.0, 0)], 1), "at least one");
    for seconds in [0.0, -1.0, f64::NAN, 3_601.0] {
        refuse(request(vec![step(None, seconds, 1)], 1), "3600 s");
    }
    refuse(request(vec![step(Some("Hb"), 1.0, 1)], 1), "no filter Hb");
    let focus = ExposureStep {
        image_type: ImageType::Focus,
        ..step(None, 1.0, 1)
    };
    refuse(request(vec![focus], 1), "autofocus");
    let filtered = ExposureRequest {
        camera: id("other"),
        ..request(vec![step(Some("L"), 1.0, 1)], 1)
    };
    refuse(filtered, "no filter wheel");
    assert!(bench.runs.latest().is_empty());
    assert!(bench.files().is_empty());

    let rig = Arc::new(Rig::in_memory().unwrap());
    let focus = Arc::new(Autofocus::new(rig.clone()));
    refused(
        ExposureRuns::new(
            rig.clone(),
            focus,
            Arc::new(pointing(&rig)),
            Arc::new(Guider::new(rig.clone())),
            Safety::new(rig.clone()),
        )
        .start(of("camera")),
        "no camera",
    );
    bench.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_person_can_pause_it_go_on_and_end_it() {
    let bench = bench(true, 0, &SOON).await;
    let camera = id("camera");
    let long = || request(vec![step(None, 0.2, 100)], 1);
    bench.runs.start(long()).unwrap();
    refused(bench.runs.start(long()), "already has a run");
    // another camera has its own
    let other = ExposureRequest {
        camera: id("other"),
        ..request(vec![step(None, 0.1, 1)], 1)
    };
    bench.runs.start(other).unwrap();

    bench.until(|run| run.taken == [1]).await;
    // between two frames it would pause at once
    let handle = bench.rig.get("camera").unwrap();
    while handle.snapshot().running.is_none() {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let run = bench.runs.pause(&camera).unwrap();
    assert_eq!(run.stage, ExposureStage::Pausing {});
    let (run, reason) = bench.paused().await;
    assert_eq!(reason, None);
    // the frame under way was finished, not lost
    let taken = run.taken[0] as usize;
    assert!(taken >= 2, "{run:?}");
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(bench.run("camera").unwrap(), run, "nothing goes on");
    refused(bench.runs.pause(&camera), "paused already");

    bench.runs.resume(&camera).unwrap();
    bench.until(|run| run.taken[0] as usize > taken).await;
    // a pause can be taken back
    bench.runs.pause(&camera).unwrap();
    let run = bench.runs.resume(&camera).unwrap();
    assert_eq!(run.stage, ExposureStage::Running {});
    let more = run.taken[0] + 2;
    bench.until(|run| run.taken[0] >= more).await;

    let run = bench.runs.end(&camera).unwrap();
    assert_eq!(run.stage, ExposureStage::Ending {});
    let run = bench.until(|run| run.stage.ended()).await;
    assert_eq!(run.stage, ExposureStage::Ended {});
    let lights = bench
        .files()
        .iter()
        .filter(|f| f.contains("camera"))
        .count();
    assert_eq!(lights, run.taken[0] as usize);
    assert_eq!(bench.run("other").unwrap().stage, ExposureStage::Done {});
    bench.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread")]
async fn stop_pauses_it() {
    let bench = bench(true, 0, &SOON).await;
    let camera = id("camera");
    bench
        .runs
        .start(request(vec![step(None, 30.0, 2)], 1))
        .unwrap();
    let handle = bench.rig.get("camera").unwrap();
    while handle.snapshot().running.is_none() {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    bench.command("camera", DeviceCommand::Abort {}).await;
    let (run, reason) = bench.paused().await;
    assert!(reason.unwrap().contains("stopped the equipment"));
    assert_eq!(run.taken, [0], "a stopped frame does not count");
    assert!(bench.files().is_empty());
    // it can be ended there and then
    let run = bench.runs.end(&camera).unwrap();
    assert_eq!(run.stage, ExposureStage::Ended {});
    bench.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_temporary_write_failure_retries_the_same_exposure() {
    let bench = bench(false, 2, &SOON).await;
    let steps = vec![step(None, 1.0, 3)];
    bench.runs.start(request(steps, 1)).unwrap();
    let run = bench.until(|run| run.stage.ended()).await;
    assert_eq!((run.stage, run.taken), (ExposureStage::Done {}, vec![3]));
    assert_eq!(bench.files().len(), 3);
    assert_eq!(
        bench
            .rig
            .get("camera")
            .unwrap()
            .frame()
            .unwrap()
            .summary
            .sequence,
        3
    );
    bench.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread")]
async fn it_pauses_when_every_try_fails() {
    let bench = bench(false, 3, &SOON).await;
    let steps = vec![step(None, 1.0, 1)];
    bench.runs.start(request(steps, 1)).unwrap();
    let (run, reason) = bench.paused().await;
    let reason = reason.unwrap();
    assert!(reason.contains("went away"), "{reason}");
    assert!(reason.contains("failure 3 in a row"), "{reason}");
    assert_eq!(run.taken, [0]);
    // the disk is back
    bench.runs.resume(&id("camera")).unwrap();
    let run = bench.until(|run| run.stage.ended()).await;
    assert_eq!((run.stage, run.taken), (ExposureStage::Done {}, vec![1]));
    bench.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_person_or_a_stop_cuts_a_wait_short() {
    let camera = id("camera");
    let retrying = |run: &ExposureRun| matches!(run.stage, ExposureStage::Retrying { .. });
    let bench = bench(false, 4, &[Duration::from_secs(3_600); 9]).await;
    let one = || request(vec![step(None, 1.0, 1)], 1);
    let began = std::time::Instant::now();
    bench.runs.start(one()).unwrap();

    let run = bench.until(retrying).await;
    let ExposureStage::Retrying { reason, at_ms } = run.stage else {
        unreachable!()
    };
    assert!(reason.contains("went away"), "{reason}");
    assert!(at_ms > run.started_at_ms + 3_500_000);
    bench.runs.pause(&camera).unwrap();
    assert_eq!(bench.paused().await.1, None);

    bench.runs.resume(&camera).unwrap();
    bench.until(retrying).await;
    bench.command("camera", DeviceCommand::Abort {}).await;
    assert!(bench.paused().await.1.unwrap().contains("stopped"));

    // resume tries again at once: two more failures, then it works
    bench.runs.resume(&camera).unwrap();
    while !bench.run("camera").unwrap().stage.ended() {
        if bench.run("camera").is_some_and(|run| retrying(&run)) {
            bench.runs.resume(&camera).unwrap();
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(bench.run("camera").unwrap().taken, [1]);
    assert!(began.elapsed() < Duration::from_secs(60));
    bench.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread")]
async fn it_does_not_take_lights_once_the_mount_stands_still() {
    let bench = bench(true, 0, &SOON).await;
    let steps = vec![step(None, 0.2, 50)];
    bench.runs.start(request(steps, 1)).unwrap();
    bench.until(|run| run.taken[0] >= 1).await;
    let track = |enabled| DeviceCommand::Tracking { enabled };
    bench.command("mount", track(false)).await;
    let (run, reason) = bench.paused().await;
    assert_eq!(reason.as_deref(), Some("The mount no longer tracks"));
    // nor does it on being told to go on
    bench.runs.resume(&id("camera")).unwrap();
    let (still, _) = bench.paused().await;
    assert_eq!(still.taken, run.taken);
    bench.command("mount", track(true)).await;
    bench.runs.resume(&id("camera")).unwrap();
    bench.until(|now| now.taken[0] > run.taken[0]).await;
    bench.runs.close();
    bench.rig.shutdown(Duration::from_secs(5));

    // a mount that stood still from the start is left to the person
    let bench = self::bench(false, 0, &SOON).await;
    bench.command("mount", track(false)).await;
    let steps = vec![step(None, 1.0, 2)];
    bench.runs.start(request(steps, 1)).unwrap();
    let run = bench.until(|run| run.stage.ended()).await;
    assert_eq!(run.taken, [2]);
    bench.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_restart_finds_it_paused_where_it_was() {
    let bench = bench(true, 0, &SOON).await;
    let steps = vec![step(Some("R"), 0.2, 4)];
    bench.runs.start(request(steps, 1)).unwrap();
    bench.until(|run| run.taken == [2]).await;
    bench.runs.close();
    bench.rig.get("camera").unwrap().free().await;
    let left = bench.run("camera").unwrap();

    let again = ExposureRuns::with_waits(
        bench.rig.clone(),
        bench.focus.clone(),
        bench.pointing.clone(),
        bench.guider.clone(),
        bench.safety.clone(),
        &SOON,
        LOST,
    );
    let bench = Bench {
        runs: again,
        ..bench
    };
    let (run, reason) = bench.paused().await;
    assert!(reason.unwrap().contains("daemon stopped"));
    // The camera may have finished one more frame after the run task
    // closed. The on-disk receipts are authoritative.
    assert!((left.taken[0]..=left.taken[0] + 1).contains(&run.taken[0]));
    assert_eq!(run.taken[0] as usize, bench.files().len());
    for gate in [
        capture_safety::RestartHold::Checking,
        capture_safety::RestartHold::Review,
    ] {
        bench.safety.set_restart(Some(gate));
        let camera = bench.rig.get("camera").unwrap();
        assert!(camera.may(&DeviceCommand::Abort {}).is_ok());
        assert_eq!(
            camera.may(&DeviceCommand::look(0.2)).is_ok(),
            gate == capture_safety::RestartHold::Review
        );
        let mut save = DeviceCommand::look(0.2);
        if let DeviceCommand::Expose { save, .. } = &mut save {
            *save = true;
        }
        assert!(camera.may(&save).is_err());
        assert!(bench.runs.resume(&id("camera")).is_err());
        assert!(bench.runs.step(&id("camera")).is_err());
        assert!(
            bench
                .runs
                .start(request(vec![step(None, 0.2, 1)], 1))
                .is_err()
        );
        assert_eq!(bench.run("camera").unwrap().taken, run.taken);
    }
    bench.safety.set_restart(None);
    bench.runs.resume(&id("camera")).unwrap();
    let run = bench.until(|run| run.stage.ended()).await;
    assert_eq!((run.stage, run.taken), (ExposureStage::Done {}, vec![4]));

    assert_eq!(bench.files().len(), 4);
    // and one that is over stays so
    let again = ExposureRuns::new(
        bench.rig.clone(),
        bench.focus.clone(),
        bench.pointing.clone(),
        bench.guider.clone(),
        bench.safety.clone(),
    );
    assert_eq!(again.latest(), bench.runs.latest());
    bench.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread")]
async fn no_light_is_taken_while_it_is_not_safe() {
    let bench = bench(true, 0, &SOON).await;
    let server = fake::Server::start().await;
    bench.safety.begin();
    let watched = |response| bench.safety.set(server.weather(response)).unwrap();
    watched(SafetyResponse::Stop);
    let safe = async || {
        while bench.safety.forbids().is_some() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    safe().await;

    // the frame under way is given up
    let lights = vec![step(None, 1.5, 4)];
    bench.runs.start(request(lights.clone(), 1)).unwrap();
    bench.until(|run| run.taken == [1]).await;
    server.sky().safe = false;
    let (run, reason) = bench.paused().await;
    let reason = reason.unwrap();
    assert!(
        reason.contains("Weather: It says it is not safe"),
        "{reason}"
    );
    assert_eq!(run.taken, [1]);
    fake::at_rest(&bench.safety).await;
    refused(bench.runs.resume(&id("camera")), "not safe");
    bench.runs.end(&id("camera")).unwrap();
    refused(bench.runs.start(request(lights.clone(), 1)), "not safe");

    for source in [FlatSource::Twilight, FlatSource::Panel] {
        refused(
            bench
                .runs
                .start(request(vec![auto_flat(source, "Ha", 70.)], 1)),
            "not safe",
        );
    }
    // which darks need not wait for, nor end for
    let dark = ExposureStep {
        image_type: ImageType::Dark,
        ..step(None, 0.4, 6)
    };
    bench.runs.start(request(vec![dark], 1)).unwrap();
    bench.until(|run| run.taken == [1]).await;
    server.sky().safe = true;
    safe().await;
    server.sky().safe = false;
    let run = bench.until(|run| run.stage.ended()).await;
    assert_eq!((run.stage, run.taken), (ExposureStage::Done {}, vec![6]));

    // one that only holds has the frame end
    watched(SafetyResponse::Hold);
    server.sky().safe = true;
    safe().await;
    bench.runs.start(request(lights, 1)).unwrap();
    bench.until(|run| run.taken == [1]).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    server.sky().safe = false;
    assert_eq!(bench.paused().await.0.taken, [2]);
    server.sky().safe = true;
    safe().await;
    bench.runs.resume(&id("camera")).unwrap();
    let run = bench.until(|run| run.stage.ended()).await;
    assert_eq!(run.taken, [4]);
    bench.rig.shutdown(Duration::from_secs(5));
}

fn sweep() -> AutofocusRequest {
    AutofocusRequest {
        camera: id("camera"),
        seconds: 5.0,
        step: 100,
        side: 4,
        save: false,
    }
}

#[tokio::test]
async fn queued_focus_runs_once_on_the_next_lights_filter() {
    let bench = bench(false, 0, &SOON).await;
    let camera = id("camera");
    let dark = ExposureStep {
        image_type: ImageType::Dark,
        ..step(Some("R"), 1.0, 1)
    };
    let steps = vec![dark, step(Some("Ha"), 5.0, 2)];
    // On this runtime the worker starts after we yield.
    bench.runs.start(request(steps, 1)).unwrap();
    bench.runs.pause(&camera).unwrap();
    bench.paused().await;
    let queued = bench.runs.queue_focus(sweep()).unwrap();
    assert_eq!(queued.focus_next, Some(sweep()));
    refused(bench.runs.queue_focus(sweep()), "already queued");

    // Manual frame and filter commands do not advance the queue.
    bench
        .command("wheel", DeviceCommand::SelectFilter { slot: 0 })
        .await;
    bench
        .command(
            "camera",
            DeviceCommand::Expose {
                settings: None,
                seconds: 0.3,
                image_type: ImageType::Light,
                save: false,
                object: None,
            },
        )
        .await;
    assert_eq!(bench.run("camera").unwrap(), queued);
    // An automatic filter trigger must not cause a second sweep.
    bench
        .focus
        .set_triggers(AutofocusTriggers {
            request: sweep(),
            filter: true,
            minutes: None,
            degrees: None,
            hfr_percent: None,
            thermal: None,
            hfr_limit_px: None,
        })
        .unwrap();
    bench.runs.resume(&camera).unwrap();
    let run = bench
        .until(|run| run.stage.ended() || matches!(run.stage, ExposureStage::Paused { .. }))
        .await;
    assert_eq!(run.stage, ExposureStage::Done {});
    assert_eq!(run.taken, [1, 2]);
    assert!(run.focus_next.is_none());
    assert_eq!(bench.files().len(), 3);
    let journal = bench.rig.journal().recent(None, 200).unwrap();
    let mut counts = vec![];
    let mut focused_at = vec![];
    for event in journal.into_iter().rev() {
        match event.record {
            JournalRecord::ExposureRun { run } => counts = run.taken,
            JournalRecord::AutofocusFinished { run } => {
                assert_eq!(run.reason, Some(AutofocusReason::Requested {}));
                assert_eq!(run.filter.as_deref(), Some("Ha"));
                assert!(matches!(run.stage, AutofocusStage::Focused { .. }));
                focused_at.push(counts.clone());
            }
            _ => {}
        }
    }
    assert_eq!(focused_at, [vec![1, 0]]);
    bench.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test]
async fn queued_focus_can_be_removed_and_cannot_outlive_a_run() {
    let bench = bench(false, 0, &SOON).await;
    let camera = id("camera");
    refused(bench.runs.queue_focus(sweep()), "no run");
    let flat = ExposureStep {
        image_type: ImageType::Flat,
        ..step(None, 1.0, 1)
    };
    bench.runs.start(request(vec![flat], 1)).unwrap();
    refused(bench.runs.queue_focus(sweep()), "No lights");
    bench.until(|run| run.stage.ended()).await;
    bench
        .runs
        .start(request(vec![step(None, 1.0, 1)], 1))
        .unwrap();
    refused(
        bench
            .runs
            .queue_focus(AutofocusRequest { side: 2, ..sweep() }),
        "3 to 10",
    );
    bench.runs.queue_focus(sweep()).unwrap();
    let removed = bench.runs.remove_focus(&camera).unwrap();
    assert!(removed.focus_next.is_none());
    refused(bench.runs.remove_focus(&camera), "No autofocus");
    bench.runs.queue_focus(sweep()).unwrap();
    bench.runs.pause(&camera).unwrap();
    let (run, _) = bench.paused().await;
    assert_eq!(run.focus_next, Some(sweep()));
    let ended = bench.runs.end(&camera).unwrap();
    assert!(ended.focus_next.is_none());
    assert!(bench.focus.latest().is_none());
    bench.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread")]
async fn queuing_mid_frame_then_cancelling_the_sweep_pauses_before_the_next_light() {
    let bench = bench(true, 0, &SOON).await;
    let camera = id("camera");
    let handle = bench.rig.get("camera").unwrap();
    bench
        .runs
        .start(request(vec![step(Some("L"), 0.5, 2)], 1))
        .unwrap();
    bench.until(|_| handle.snapshot().running.is_some()).await;
    bench
        .runs
        .queue_focus(AutofocusRequest {
            seconds: 0.3,
            ..sweep()
        })
        .unwrap();
    bench
        .until(|_| bench.focus.latest().is_some_and(|run| !run.stage.ended()))
        .await;
    assert!(bench.focus.cancel());
    let (run, reason) = bench.paused().await;
    assert_eq!(reason.as_deref(), Some("Autofocus cancelled"));
    assert_eq!(run.taken, [1]);
    assert!(run.focus_next.is_none());
    bench.runs.resume(&camera).unwrap();
    bench.until(|_| handle.snapshot().running.is_some()).await;
    refused(bench.runs.queue_focus(sweep()), "No lights");
    let done = bench.until(|run| run.stage.ended()).await;
    assert_eq!(done.taken, [2]);
    bench.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test]
async fn a_queued_sweep_survives_restart_and_a_pause_during_it_holds_the_light() {
    let mut bench = bench(false, 0, &SOON).await;
    let camera = id("camera");
    let focus = sweep();
    bench
        .runs
        .start(request(vec![step(Some("Ha"), 0.1, 1)], 1))
        .unwrap();
    bench.runs.pause(&camera).unwrap();
    bench.paused().await;
    bench.runs.queue_focus(focus.clone()).unwrap();
    bench.runs.close();
    bench.runs = ExposureRuns::new(
        bench.rig.clone(),
        bench.focus.clone(),
        bench.pointing.clone(),
        bench.guider.clone(),
        bench.safety.clone(),
    );
    let (restored, _) = bench.paused().await;
    assert_eq!(restored.focus_next, Some(focus));
    assert!(bench.focus.latest().is_none());
    let mut events = bench.rig.bus().subscribe(None).receiver;
    bench.runs.resume(&camera).unwrap();
    tokio::time::timeout(PATIENCE, async {
        loop {
            let event = events.recv().await.unwrap();
            if matches!(&event.kind, EventKind::Autofocus { run } if !run.stage.ended()) {
                break;
            }
        }
    })
    .await
    .unwrap();
    bench.runs.pause(&camera).unwrap();
    let (held, reason) = bench.paused().await;
    assert_eq!(reason, None);
    assert!(held.focus_next.is_none());
    assert_eq!(held.taken, [0]);
    assert!(bench.files().is_empty());
    let focused = bench.focus.latest().unwrap();
    assert_eq!(focused.filter.as_deref(), Some("Ha"));
    assert!(
        matches!(focused.stage, AutofocusStage::Focused { .. }),
        "{:?}",
        focused.stage
    );
    bench.runs.resume(&camera).unwrap();
    let done = bench.until(|run| run.stage.ended()).await;
    assert_eq!(done.taken, [1]);
    assert_eq!(bench.focus.latest(), Some(focused));
    bench.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test]
async fn too_few_stars_in_a_queued_sweep_pauses_before_the_light() {
    let bench = bench(false, 0, &SOON).await;
    bench
        .runs
        .start(request(vec![step(Some("Ha"), 0.1, 1)], 1))
        .unwrap();
    bench
        .runs
        .queue_focus(AutofocusRequest {
            seconds: 0.001,
            ..sweep()
        })
        .unwrap();
    let (run, reason) = bench.paused().await;
    assert!(reason.unwrap().contains("Autofocus failed. Too few stars"));
    assert!(matches!(
        bench.focus.latest().unwrap().stage,
        AutofocusStage::Failed { .. }
    ));
    assert!(run.focus_next.is_none());
    assert_eq!(run.taken, [0]);
    assert!(bench.files().is_empty());
    bench.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test]
async fn stopping_equipment_during_queued_focus_prevents_the_light() {
    let bench = bench(true, 0, &SOON).await;
    bench
        .runs
        .start(request(vec![step(None, 0.1, 1)], 1))
        .unwrap();
    bench.runs.queue_focus(sweep()).unwrap();
    let camera = bench.rig.get("camera").unwrap();
    bench.until(|_| camera.snapshot().running.is_some()).await;
    bench.command("camera", DeviceCommand::Abort {}).await;
    let (paused, reason) = bench.paused().await;
    assert!(reason.unwrap().contains("stopped the equipment"));
    assert_eq!(paused.taken, [0]);
    assert!(bench.files().is_empty());
    assert!(matches!(
        bench.focus.latest().unwrap().stage,
        AutofocusStage::Stopped { .. }
    ));
    bench.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test]
async fn an_impossible_sweep_pauses_without_taking_a_light() {
    let bench = bench(false, 0, &SOON).await;
    bench
        .runs
        .start(request(vec![step(None, 1.0, 1)], 1))
        .unwrap();
    bench
        .runs
        .queue_focus(AutofocusRequest {
            step: 20_000,
            ..sweep()
        })
        .unwrap();
    let (run, reason) = bench.paused().await;
    assert!(reason.unwrap().contains("travel"));
    assert_eq!(run.taken, [0]);
    assert!(run.focus_next.is_none());
    assert!(bench.files().is_empty());
    bench.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread")]
async fn its_lights_are_focused_first_when_that_is_due() {
    let bench = bench(false, 0, &SOON).await;
    let triggers = AutofocusTriggers {
        request: AutofocusRequest {
            camera: id("camera"),
            seconds: 5.0,
            step: 100,
            side: 4,
            save: false,
        },
        filter: true,
        degrees: None,
        minutes: None,
        hfr_percent: None,
        thermal: None,
        hfr_limit_px: None,
    };
    bench.focus.set_triggers(triggers).unwrap();
    let steps = vec![step(Some("L"), 5.0, 2), step(Some("Ha"), 5.0, 2)];
    bench.runs.start(request(steps, 1)).unwrap();
    let run = bench.until(|run| run.stage.ended()).await;
    assert_eq!((run.stage, run.taken), (ExposureStage::Done {}, vec![2, 2]));
    let mut focused = bench
        .rig
        .journal()
        .recent_of("autofocus_finished", 9)
        .unwrap();
    focused.reverse();
    let filters: Vec<_> = focused
        .iter()
        .map(|entry| match &entry.record {
            JournalRecord::AutofocusFinished { run } => run.filter.clone().unwrap(),
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(filters, ["L", "Ha"]);
    bench.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread")]
async fn it_waits_for_whoever_has_the_equipment() {
    let bench = bench(true, 0, &SOON).await;
    let focus = AutofocusRequest {
        camera: id("camera"),
        seconds: 0.2,
        step: 100,
        side: 4,
        save: false,
    };
    bench.focus.start(focus).unwrap();
    bench
        .runs
        .start(request(vec![step(None, 0.1, 1)], 1))
        .unwrap();
    let run = bench.until(|run| run.stage.ended()).await;
    assert_eq!((run.stage, run.taken), (ExposureStage::Done {}, vec![1]));
    assert!(bench.focus.latest().unwrap().stage.ended());

    // and one that waits can be ended at once
    let focus = bench.focus.latest().unwrap().request;
    bench.focus.start(focus).unwrap();
    bench
        .runs
        .start(request(vec![step(None, 0.1, 1)], 1))
        .unwrap();
    bench.runs.end(&id("camera")).unwrap();
    let run = bench.until(|run| run.stage.ended()).await;
    assert_eq!((run.stage, run.taken), (ExposureStage::Ended {}, vec![0]));
    assert!(!bench.focus.latest().unwrap().stage.ended());
    bench.focus.cancel();
    bench.rig.shutdown(Duration::from_secs(5));
}

fn target(steps: Vec<ExposureStep>) -> ExposureRequest {
    ExposureRequest {
        center_on: Some(CenterOn {
            motion: None,
            angle: None,
            name: None,
            ra_hours: 5.5881,
            dec_degrees: -5.3911,
            seconds: 0.05,
            filter: Some("L".into()),
            tolerance_arcsec: 30.0,
        }),
        ..request(steps, 1)
    }
}

impl Bench {
    /// How each centring ended, oldest first.
    fn centerings(&self) -> Vec<CenteringStage> {
        let entries = self.rig.journal().recent_of("centering_finished", 99);
        let stages = entries.unwrap().into_iter().map(|e| match e.record {
            JournalRecord::CenteringFinished { centering } => centering.stage,
            other => panic!("{other:?}"),
        });
        let mut stages: Vec<_> = stages.collect();
        stages.reverse();
        stages
    }

    fn mount(&self) -> MountState {
        match self.rig.get("mount").unwrap().snapshot().state {
            Some(DeviceState::Mount(m)) => m,
            other => panic!("{other:?}"),
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn it_centres_its_target_and_again_once_the_mount_was_moved() {
    let bench = bench(true, 0, &SOON).await;
    // darks need no target, and lights go through their own filter
    let dark = ExposureStep {
        image_type: ImageType::Dark,
        ..step(None, 0.05, 1)
    };
    let steps = vec![dark, step(Some("Ha"), 0.3, 6)];
    bench
        .command("mount", DeviceCommand::Tracking { enabled: false })
        .await;
    bench.runs.start(target(steps)).unwrap();
    bench.until(|run| run.taken == [1, 0]).await;
    bench.until(|run| run.taken == [1, 2]).await;
    let centred = |n: usize| {
        let stages = bench.centerings();
        assert_eq!(stages.len(), n, "{stages:?}");
        for stage in stages {
            assert!(
                matches!(stage, CenteringStage::Centered { .. }),
                "{stage:?}"
            );
        }
    };
    centred(1);
    // the frames point a degree north of where the mount says
    let there = bench.mount();
    assert!(
        there.tracking && (there.dec_degrees + 6.39).abs() < 0.2,
        "{there:?}"
    );

    // A 5″ guide correction is inside the 30″ plate-solve tolerance.
    // A larger displacement can trigger a correction as soon as its
    // first saved solve arrives, before the subsequent manual slew.
    let nudge = DeviceCommand::Slew {
        ra_hours: there.ra_hours,
        dec_degrees: there.dec_degrees + 5.0 / 3600.0,
    };
    bench.command("mount", nudge).await;
    bench.until(|run| run.taken == [1, 4]).await;
    centred(1);
    let away = DeviceCommand::Slew {
        ra_hours: 9.0,
        dec_degrees: 40.0,
    };
    bench.command("mount", away).await;
    let run = bench.until(|run| run.stage.ended()).await;
    assert_eq!((run.stage, run.taken), (ExposureStage::Done {}, vec![1, 6]));
    centred(2);
    assert!((bench.mount().dec_degrees - there.dec_degrees).abs() < 0.03);
    // the frames it solved were not kept, and the rest are through Ha
    let files = bench.files();
    assert_eq!(files.len(), 7, "{files:?}");
    assert_eq!(files.iter().filter(|f| f.contains("_Ha_")).count(), 6);
    bench.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread")]
async fn solved_lights_detect_drift_even_when_the_mount_has_not_moved() {
    let bench = bench(true, 0, &SOON).await;
    bench.drift.store(200, Ordering::SeqCst);
    bench.runs.start(target(vec![step(None, 0.3, 5)])).unwrap();
    let run = bench.until(|r| r.stage.ended()).await;
    assert_eq!(run.taken, [5]);
    assert_eq!(bench.centerings().len(), 2);
    let report = bench.rig.timings(None).unwrap();
    let row = |step| report.times.iter().find(|r| r.step == step).unwrap();
    assert_eq!(row(TimedStep::Center).count, 2);
    assert!(row(TimedStep::SlewSettle).count >= 2);
    assert!(
        row(TimedStep::Center)
            .samples
            .iter()
            .all(|s| s.issued.is_none() && s.value > 0.)
    );
    let events = bench.rig.journal().recent_of("pointing_drift", 10).unwrap();
    assert_eq!(events.len(), 1);
    assert!(
        matches!(events[0].record, JournalRecord::PointingDrift { off_arcsec, .. } if (off_arcsec - 200.).abs() < 1.)
    );
    assert_eq!(bench.files().len(), 5);
    bench.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread")]
async fn failed_drift_correction_pauses_without_discarding_the_original_light() {
    let bench = bench(true, 0, &SOON).await;
    bench.drift.store(200, Ordering::SeqCst);
    bench.runs.start(target(vec![step(None, 0.5, 5)])).unwrap();
    bench
        .until(|_| bench.drift.load(Ordering::SeqCst) == 0)
        .await;
    bench.clouds.store(true, Ordering::SeqCst);
    let (run, why) = bench.paused().await;
    assert!(why.unwrap().contains("centred"));
    assert!((1..5).contains(&run.taken[0]));
    assert_eq!(bench.files().len(), run.taken[0] as usize);
    assert_eq!(bench.centerings().len(), 2);
    bench.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_slew_during_a_light_is_flagged_in_the_recording() {
    let bench = bench(true, 0, &SOON).await;
    let camera = bench.rig.get("camera").unwrap();
    bench
        .runs
        .start(request(vec![step(None, 0.6, 1)], 1))
        .unwrap();
    bench.until(|_| camera.snapshot().running.is_some()).await;
    bench
        .command(
            "mount",
            DeviceCommand::Slew {
                ra_hours: 4.,
                dec_degrees: 20.,
            },
        )
        .await;
    bench.until(|r| r.stage.ended()).await;
    assert!(camera.frame().unwrap().summary.mount_moved);
    let entry = bench.rig.journal().last_of("frame_saved").unwrap().unwrap();
    assert!(
        matches!(entry.record, JournalRecord::FrameSaved { issued, frame: Some(f), .. } if f.capture_id == Some(issued) && f.mount_moved)
    );
    assert_eq!(bench.files().len(), 1);
    bench.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread")]
async fn it_takes_no_light_until_its_target_is_centred() {
    let bench = bench(true, 0, &SOON).await;
    let camera = id("camera");
    let lights = || target(vec![step(None, 0.1, 2)]);
    refused(
        bench.runs.start(ExposureRequest {
            camera: id("other"),
            ..lights()
        }),
        "no mount",
    );

    // clouds, for every try
    bench.clouds.store(true, Ordering::SeqCst);
    bench.runs.start(lights()).unwrap();
    let (run, reason) = bench.paused().await;
    let reason = reason.unwrap();
    assert!(
        reason.contains("Clouds") && reason.contains("failure 3"),
        "{reason}"
    );
    assert_eq!((run.taken, bench.centerings().len()), (vec![0], 3));

    // cancelled, and stopped
    let centring = async || {
        let began = bench.centerings().len();
        bench.runs.resume(&camera).unwrap();
        while bench.pointing.latest().unwrap().stage.ended() {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        assert_eq!(bench.centerings().len(), began);
    };
    centring().await;
    assert!(bench.pointing.cancel());
    assert!(bench.paused().await.1.unwrap().contains("cancelled"));
    centring().await;
    bench.command("camera", DeviceCommand::Abort {}).await;
    assert!(bench.paused().await.1.unwrap().contains("stopped"));

    // a parked mount is a person's to unpark
    bench.command("mount", DeviceCommand::Park {}).await;
    refused(bench.runs.resume(&camera), "parked");
    assert_eq!(bench.run("camera").unwrap().taken, [0]);
    assert!(bench.files().is_empty());
    bench.rig.shutdown(Duration::from_secs(5));
}

/// How long a guide exposure is.
const GUIDE_SECONDS: f64 = 0.01;

fn guiding() -> GuideSettings {
    GuideSettings {
        scale_arcsec: Some(4.0),
        settle_seconds: 0,
        settle_within_seconds: 20,
        ..GuideSettings::new(id("guide"), GUIDE_SECONDS)
    }
}

/// Lights that are guided, and dithered after every so many.
fn guided(count: u32, every: Option<u32>) -> ExposureRequest {
    ExposureRequest {
        guide: Some(RunGuiding {
            follow_target: false,
            loss: None,
            settings: guiding(),
            dither: every.map(|every| Dither { every, pixels: 4.0 }),
        }),
        ..target(vec![step(None, 0.2, count)])
    }
}

impl Bench {
    /// What the journal says of guiding and centring, oldest first.
    fn story(&self) -> Vec<&'static str> {
        let entries = self.rig.journal().recent(None, 1000).unwrap();
        let mut story: Vec<_> = entries
            .iter()
            .filter_map(|entry| match &entry.record {
                JournalRecord::CenteringFinished { .. } => Some("centred"),
                JournalRecord::GuidingStarted { .. } => Some("guides"),
                JournalRecord::GuidingDithered { .. } => Some("dithered"),
                JournalRecord::MountDithered { .. } => Some("shift"),
                JournalRecord::GuidingFinished { guiding } => Some(match guiding.stage {
                    GuideStage::Ended {} => "ended",
                    GuideStage::Stopped {} => "stopped",
                    _ => "failed",
                }),
                JournalRecord::FrameSaved {
                    frame: Some(frame), ..
                } if frame.run_frame.is_some() && frame.image_type == ImageType::Light => {
                    Some("light")
                }
                _ => None,
            })
            .collect();
        story.reverse();
        story
    }

    async fn no_guiding(&self) {
        tokio::time::timeout(Duration::from_secs(20), self.guider.ended())
            .await
            .expect("it ends");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn queued_operations_use_the_next_light_and_share_automatic_work() {
    let bench = bench(true, 0, &SOON).await;
    let camera = id("camera");
    let handle = bench.rig.get("camera").unwrap();
    let mut request = guided(3, Some(1));
    request.steps[0].seconds = 0.5;
    bench.runs.start(request).unwrap();
    bench
        .until(|_| {
            matches!(
                handle.snapshot().running,
                Some(DeviceCommand::Expose { save: true, .. })
            )
        })
        .await;
    bench.runs.queue_action(&camera, RunAction::Dither).unwrap();
    refused(
        bench.runs.queue_action(&camera, RunAction::Recenter),
        "Remove",
    );
    bench
        .until(|r| {
            r.taken == [1]
                && matches!(
                    handle.snapshot().running,
                    Some(DeviceCommand::Expose { save: true, .. })
                )
        })
        .await;
    bench
        .runs
        .queue_action(&camera, RunAction::Recenter)
        .unwrap();
    let run = bench.until(|run| run.stage.ended()).await;
    assert_eq!(run.taken, [3]);
    assert_eq!(run.action_next, None);
    assert_eq!(bench.centerings().len(), 2);
    assert_eq!(
        bench.story().iter().filter(|s| **s == "dithered").count(),
        2
    );
    bench.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_manual_recenter_holds_the_light_and_waits_for_the_operator() {
    let bench = bench(true, 0, &SOON).await;
    let camera = id("camera");
    let handle = bench.rig.get("camera").unwrap();
    bench.runs.start(target(vec![step(None, 0.5, 2)])).unwrap();
    bench
        .until(|_| {
            matches!(
                handle.snapshot().running,
                Some(DeviceCommand::Expose { save: true, .. })
            )
        })
        .await;
    bench.clouds.store(true, Ordering::SeqCst);
    bench
        .runs
        .queue_action(&camera, RunAction::Recenter)
        .unwrap();
    let (paused, why) = bench.paused().await;
    assert!(why.unwrap().contains("centred"));
    assert_eq!(paused.taken, [1]);
    assert_eq!(paused.action_next, None);
    assert_eq!(bench.centerings().len(), 2);
    bench.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_paused_run_can_add_remove_or_end_with_an_action() {
    let bench = bench(true, 0, &SOON).await;
    let camera = id("camera");
    bench.runs.start(target(vec![step(None, 0.2, 3)])).unwrap();
    bench.runs.pause(&camera).unwrap();
    bench.paused().await;
    refused(
        bench.runs.queue_action(&camera, RunAction::Dither),
        "guiding",
    );
    refused(
        bench.runs.queue_action(&camera, RunAction::Flip),
        "flip time",
    );
    bench
        .runs
        .queue_action(&camera, RunAction::Recenter)
        .unwrap();
    assert_eq!(bench.runs.remove_action(&camera).unwrap().action_next, None);
    bench
        .runs
        .queue_action(&camera, RunAction::Recenter)
        .unwrap();
    let ended = bench.runs.end(&camera).unwrap();
    assert!(ended.stage.ended());
    assert_eq!(ended.action_next, None);
    assert!(bench.files().is_empty());
    bench.rig.shutdown(Duration::from_secs(5));
}

fn protected(interrupt: bool, grace: f64, retries: u32, count: u32) -> ExposureRequest {
    let mut request = guided(count, Some(1));
    request.center_on = None;
    request.steps[0].seconds = 1.;
    let guide = request.guide.as_mut().unwrap();
    guide.loss = Some(GuideLoss {
        interrupt,
        after_seconds: grace,
        retries,
    });
    request
}

impl Bench {
    async fn loss_on_light(&self, request: ExposureRequest) {
        self.runs.start(request).unwrap();
        let camera = self.rig.get("camera").unwrap();
        self.until(|_| {
            matches!(
                camera.snapshot().running,
                Some(DeviceCommand::Expose {
                    image_type: ImageType::Light,
                    ..
                })
            )
        })
        .await;
        self.clouds.store(true, Ordering::SeqCst);
        self.until(|run| {
            // An immediate abort can finish between two polls.
            matches!(&run.stage,ExposureStage::Paused {reason:Some(why)} if why.contains("Guide star lost")) || self.guider.latest().is_some_and(|g| {
                matches!(g.stage, GuideStage::StarLost {}) && g.lost_since_ms.is_some()
            })
        })
        .await;
    }
    async fn complete_lights(&self, count: u32) {
        let run = self
            .until(|r| r.stage.ended() || matches!(r.stage, ExposureStage::Paused { .. }))
            .await;
        assert_eq!(run.stage, ExposureStage::Done {});
        assert_eq!(run.taken, [count]);
        assert_eq!(
            self.rig
                .journal()
                .captures(Some(&id("camera")), None, 50)
                .unwrap()
                .len(),
            count as usize
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn guide_loss_keeps_and_marks_the_light_and_archives_only_guide_frames() {
    let bench = bench(true, 0, &SOON).await;
    bench.loss_on_light(protected(false, 0., 2, 2)).await;
    tokio::time::sleep(Duration::from_millis(90)).await;
    bench.clouds.store(false, Ordering::SeqCst);
    bench.complete_lights(2).await;
    let main = bench
        .rig
        .journal()
        .captures(Some(&id("camera")), None, 10)
        .unwrap();
    let JournalRecord::FrameSaved {
        frame: Some(f),
        file,
        ..
    } = &main[1].record
    else {
        panic!()
    };
    assert!(f.guide_lost);
    let bytes = std::fs::read(bench.dir.path().join(file)).unwrap();
    assert!(String::from_utf8_lossy(&bytes[..5760]).contains("GUIDELOS"));
    let guide = bench
        .rig
        .journal()
        .captures(Some(&id("guide")), None, 10)
        .unwrap();
    assert!((2..=6).contains(&guide.len()), "{}", guide.len());
    for entry in guide {
        let JournalRecord::FrameSaved {
            frame: Some(f),
            file,
            ..
        } = entry.record
        else {
            panic!()
        };
        assert_eq!(f.image_type, ImageType::Guide);
        assert!(
            f.run_frame.is_none()
                && f.plan_capture_id.is_none()
                && bench.dir.path().join(file).exists()
        );
    }
    assert!(bench.story().contains(&"dithered"));
    bench.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread")]
async fn guide_loss_retries_the_same_light_after_reacquiring() {
    let bench = bench(true, 0, &SOON).await;
    bench.loss_on_light(protected(true, 0.2, 2, 1)).await;
    bench
        .until(|_| {
            bench
                .rig
                .journal()
                .recent_of("command_finished", 20)
                .unwrap()
                .iter()
                .any(|e| {
                    e.device.as_ref() == Some(&id("camera"))
                        && matches!(
                            e.record,
                            JournalRecord::CommandFinished {
                                outcome: Outcome::Aborted { .. },
                                ..
                            }
                        )
                })
        })
        .await;
    bench.clouds.store(false, Ordering::SeqCst);
    bench.complete_lights(1).await;
    assert_eq!(bench.files().len(), 1);
    assert_eq!(bench.rig.get("camera").unwrap().stops_by_people(), 0);
    bench.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread")]
async fn guide_loss_shorter_than_grace_keeps_the_exposure_and_session() {
    let bench = bench(true, 0, &SOON).await;
    bench.loss_on_light(protected(true, 0.75, 0, 1)).await;
    bench.clouds.store(false, Ordering::SeqCst);
    bench.complete_lights(1).await;
    assert_eq!(bench.story().iter().filter(|s| **s == "guides").count(), 1);
    bench.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread")]
async fn guide_loss_with_a_disconnected_camera_retries_once() {
    let bench = bench(true, 0, &SOON).await;
    bench.runs.start(protected(true, 0.5, 1, 1)).unwrap();
    bench
        .until(|_| {
            bench
                .rig
                .get("camera")
                .unwrap()
                .snapshot()
                .running
                .is_some()
        })
        .await;
    bench.unplug.store(true, Ordering::SeqCst);
    bench.complete_lights(1).await;
    assert_eq!(bench.story().iter().filter(|s| **s == "guides").count(), 2);
    bench.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread")]
async fn guide_loss_exhaustion_pauses_without_saving_an_interrupted_light() {
    let bench = bench(true, 0, &SOON).await;
    bench.loss_on_light(protected(true, 0., 0, 1)).await;
    let (run, why) = bench.paused().await;
    assert_eq!(run.taken, [0]);
    assert!(why.unwrap().contains("Guide star lost"));
    assert!(bench.files().is_empty());
    bench.rig.shutdown(Duration::from_secs(5));
}

fn off_axis() -> ExposureRequest {
    let mut request = guided(1, None);
    request.center_on = None;
    let settings = &mut request.guide.as_mut().unwrap().settings;
    settings.off_axis = true;
    settings.settle_within_seconds = 3;
    request
}

async fn start_off_axis(bench: &Bench, seconds: f64) {
    bench.runs.start(off_axis()).unwrap();
    bench
        .runs
        .queue_focus(AutofocusRequest { seconds, ..sweep() })
        .unwrap();
    bench
        .until(|_| {
            bench
                .guider
                .latest()
                .is_some_and(|g| matches!(g.stage, GuideStage::Focusing {}))
        })
        .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn off_axis_focus_keeps_a_borrowed_guider_and_settles_before_the_light() {
    let bench = bench(false, 0, &SOON).await;
    let mut events = bench.rig.bus().subscribe(None).receiver;
    let request = off_axis();
    let owner = bench
        .guider
        .start(GuideRequest {
            settings: request.guide.as_ref().unwrap().settings.clone(),
            recalibrate: false,
        })
        .unwrap();
    bench
        .focus
        .set_triggers(AutofocusTriggers {
            request: sweep(),
            filter: true,
            minutes: None,
            degrees: None,
            hfr_percent: None,
            thermal: None,
            hfr_limit_px: None,
        })
        .unwrap();
    bench.runs.start(request).unwrap();
    let run = bench
        .until(|r| r.stage.ended() || matches!(r.stage, ExposureStage::Paused { .. }))
        .await;
    assert_eq!(
        run.stage,
        ExposureStage::Done {},
        "{:?}",
        bench.focus.latest()
    );
    assert_eq!(run.taken, [1]);
    let mut held = false;
    let mut order = vec![];
    while let Ok(event) = events.try_recv() {
        match event.kind {
            EventKind::Guiding { guiding } => match guiding.stage {
                GuideStage::Focusing {} => {
                    if !held {
                        order.push("held");
                    }
                    held = true;
                }
                GuideStage::Settling {} if held => {
                    held = false;
                    order.push("settling");
                }
                GuideStage::Guiding {} if order.last() == Some(&"settling") => {
                    order.push("settled")
                }
                _ => {}
            },
            EventKind::GuideStep { .. } if held => panic!("guide step during sweep"),
            EventKind::Autofocus { run }
                if matches!(run.stage, AutofocusStage::Measuring { .. }) =>
            {
                assert!(held, "{order:?}");
                if order.last() == Some(&"held") {
                    order.push("sweep");
                }
            }
            EventKind::Journal { entry }
                if matches!(entry.record, JournalRecord::FrameSaved { .. }) =>
            {
                order.push("light")
            }
            _ => {}
        }
    }
    assert_eq!(order, ["held", "sweep", "settling", "settled", "light"]);
    let guiding = bench.guider.latest().unwrap();
    assert_eq!(guiding.started_at_ms, owner.started_at_ms);
    assert_eq!(guiding.stage, GuideStage::Guiding {});
    bench.guider.stop();
    bench.no_guiding().await;
    bench.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread")]
async fn off_axis_cancellation_restores_the_borrowed_session() {
    let bench = bench(true, 0, &SOON).await;
    bench
        .guider
        .start(GuideRequest {
            settings: off_axis().guide.unwrap().settings,
            recalibrate: false,
        })
        .unwrap();
    start_off_axis(&bench, 0.25).await;
    assert!(bench.focus.cancel());
    let (run, reason) = bench.paused().await;
    assert_eq!(reason.as_deref(), Some("Autofocus cancelled"));
    assert_eq!(run.taken, [0]);
    assert_eq!(bench.guider.latest().unwrap().stage, GuideStage::Guiding {});
    bench.guider.stop();
    bench.no_guiding().await;
    bench.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread")]
async fn off_axis_never_restarts_a_guider_that_someone_stopped() {
    let bench = bench(false, 0, &SOON).await;
    start_off_axis(&bench, 5.).await;
    assert!(bench.guider.stop());
    let (run, reason) = bench.paused().await;
    assert_eq!(run.taken, [0]);
    assert!(reason.unwrap().to_lowercase().contains("guid"));
    bench.no_guiding().await;
    assert_eq!(bench.story(), ["guides", "ended"]);
    bench.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread")]
async fn off_axis_star_loss_holds_the_next_light() {
    let bench = bench(false, 0, &SOON).await;
    start_off_axis(&bench, 5.).await;
    bench.clouds.store(true, Ordering::SeqCst);
    let (run, reason) = bench.paused().await;
    assert_eq!(run.taken, [0]);
    assert!(reason.unwrap().to_lowercase().contains("guid"));
    assert!(bench.files().is_empty());
    bench.no_guiding().await;
    bench.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread")]
async fn off_axis_stop_does_not_resume_corrections() {
    let bench = bench(true, 0, &SOON).await;
    start_off_axis(&bench, 0.25).await;
    bench.command("camera", DeviceCommand::Abort {}).await;
    assert_eq!(bench.paused().await.0.taken, [0]);
    bench.no_guiding().await;
    assert!(bench.files().is_empty());
    assert_eq!(
        bench
            .rig
            .journal()
            .recent_of("guiding_started", 4)
            .unwrap()
            .len(),
        1
    );
    bench.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread")]
async fn calibration_policy_holds_a_run_until_the_operator_remeasures() {
    let b = bench(true, 0, &SOON).await;
    b.guide_skew.store(true, Ordering::SeqCst);
    let mut request = guided(1, None);
    request.center_on = None;
    request.guide.as_mut().unwrap().settings.poor_calibration = Some(CalibrationPolicy::Hold);
    b.runs.start(request).unwrap();
    let (run, reason) = b.paused().await;
    assert!(reason.unwrap_or_default().contains("Check calibration"));
    assert_eq!(run.taken, [0]);
    assert!(!b.story().contains(&"light"));
    assert!(matches!(
        b.guider.latest().unwrap().stage,
        GuideStage::Held { .. }
    ));

    // Even a manually started guider cannot bypass a stricter run.
    b.guider
        .start(GuideRequest {
            settings: guiding(),
            recalibrate: false,
        })
        .unwrap();
    assert!(
        b.guider
            .settled(0)
            .await
            .unwrap()
            .calibration
            .unwrap()
            .problem
            .is_some()
    );
    b.runs.resume(&id("camera")).unwrap();
    let (run, reason) = b.paused().await;
    assert_eq!(run.taken, [0]);
    assert!(reason.unwrap_or_default().contains("Recalibrate guider"));
    assert!(b.guider.stop());
    b.no_guiding().await;

    b.guide_skew.store(false, Ordering::SeqCst);
    b.guider
        .start(GuideRequest {
            settings: guiding(),
            recalibrate: true,
        })
        .unwrap();
    assert!(
        b.guider
            .settled(0)
            .await
            .unwrap()
            .calibration
            .unwrap()
            .problem
            .is_none()
    );
    b.runs.resume(&id("camera")).unwrap();
    assert_eq!(b.until(|r| r.stage.ended()).await.taken, [1]);
    b.guider.stop();
    b.no_guiding().await;
    b.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread")]
async fn it_guides_its_lights_and_dithers_between_them() {
    let bench = bench(true, 0, &SOON).await;
    bench.runs.start(guided(5, Some(2))).unwrap();
    let run = bench.until(|run| run.stage.ended()).await;
    assert_eq!((run.stage, run.taken), (ExposureStage::Done {}, vec![5]));
    bench.no_guiding().await;
    let story = [
        "centred", "guides", "light", "light", "dithered", "light", "light", "dithered", "light",
        "ended",
    ];
    let told = bench.story();
    assert_eq!(told, story, "{told:?}");
    bench.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread")]
async fn guiding_that_ends_is_started_again_unless_a_person_ended_it() {
    let bench = bench(true, 0, &SOON).await;
    let camera = id("camera");
    bench.runs.start(guided(30, None)).unwrap();
    bench.until(|run| run.taken == [1]).await;
    assert!(bench.guider.stop());
    let (_, reason) = bench.paused().await;
    assert!(reason.unwrap().contains("stopped the guiding"));

    // the mount goes elsewhere, and is brought back
    bench.runs.resume(&camera).unwrap();
    bench.until(|run| run.taken[0] >= 3).await;
    let away = DeviceCommand::Slew {
        ra_hours: 9.0,
        dec_degrees: 40.0,
    };
    let centred = bench.centerings().len();
    bench.command("mount", away).await;
    let had = bench.run("camera").unwrap().taken[0];
    bench.until(|run| run.taken[0] >= had + 2).await;
    assert_eq!(bench.centerings().len(), centred + 1);

    // an abort to the guide camera is one to the run
    bench.command("guide", DeviceCommand::Abort {}).await;
    let (_, reason) = bench.paused().await;
    assert!(reason.unwrap().contains("stopped the equipment"));

    // a run that a person pauses lets go of the guiding
    bench.runs.resume(&camera).unwrap();
    let had = bench.run("camera").unwrap().taken[0];
    bench.until(|run| run.taken[0] > had).await;
    bench.runs.pause(&camera).unwrap();
    bench.paused().await;
    bench.no_guiding().await;
    assert_eq!(bench.story().last(), Some(&"ended"));
    bench.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_lost_guide_star_holds_the_next_light_up() {
    let bench = bench(true, 0, &SOON).await;
    let steps = vec![step(None, 0.2, 9)];
    let request = ExposureRequest {
        center_on: None,
        ..guided(9, None)
    };
    bench
        .runs
        .start(ExposureRequest { steps, ..request })
        .unwrap();
    bench.until(|run| run.taken == [1]).await;
    bench.clouds.store(true, Ordering::SeqCst);
    let (run, reason) = bench.paused().await;
    let reason = reason.unwrap();
    assert!(reason.contains("No star"), "{reason}");
    assert!(run.taken[0] <= 2, "{run:?}");
    bench.clouds.store(false, Ordering::SeqCst);
    bench.runs.resume(&id("camera")).unwrap();
    bench.until(|r| r.taken[0] > run.taken[0]).await;
    bench.runs.end(&id("camera")).unwrap();
    bench.no_guiding().await;
    bench.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread")]
async fn someone_elses_guiding_will_do_and_is_left_on() {
    let bench = bench(true, 0, &SOON).await;
    let refuse = |change: &dyn Fn(&mut RunGuiding), why| {
        let mut request = guided(1, Some(1));
        change(request.guide.as_mut().unwrap());
        refused(bench.runs.start(request), why);
    };
    refuse(&|g| g.settings.camera = id("other"), "no mount");
    refuse(&|g| g.settings.camera = id("camera"), "own camera");
    refuse(&|g| g.dither.as_mut().unwrap().every = 0, "Dithering");
    refuse(&|g| g.dither.as_mut().unwrap().pixels = 0.0, "dither");

    let own = GuideRequest {
        settings: guiding(),
        recalibrate: false,
    };
    bench.guider.start(own).unwrap();
    let request = ExposureRequest {
        center_on: None,
        ..guided(2, None)
    };
    bench.runs.start(request).unwrap();
    let run = bench.until(|run| run.stage.ended()).await;
    assert_eq!(run.stage, ExposureStage::Done {});
    assert_eq!(bench.story(), ["guides", "light", "light"]);
    let guiding = bench.guider.latest().unwrap();
    assert_eq!(guiding.stage, GuideStage::Guiding {});
    bench.guider.stop();
    bench.no_guiding().await;
    bench.rig.shutdown(Duration::from_secs(5));
}

async fn rehearsal_bench(real_time: bool) -> (Bench, FlipRequest) {
    let on = target(vec![]).center_on.unwrap();
    let now = now_ms();
    let (ra_hours, dec_degrees) = capture_astro::apparent((on.ra_hours * 15., on.dec_degrees), now);
    let m = MountState {
        ra_hours,
        dec_degrees,
        pier_side: Some(PierSide::West),
        sidereal_zero_ms: Some(capture_astro::sidereal_zero(ra_hours + 0.1, now)),
        ..MOUNT
    };
    let request = FlipRequest {
        camera: id("camera"),
        on,
        flip: flips(0., None).unwrap(),
        guide: None,
    };
    (bench_with(m, real_time, 0, &SOON).await, request)
}

impl Bench {
    fn start_check(&self, request: FlipRequest) -> FlipReport {
        self.runs
            .rehearsal(FlipCommand::Start {
                request,
                expected_side: PierSide::West,
            })
            .unwrap()
    }
    async fn report(&self, condition: impl Fn(&FlipReport) -> bool) -> FlipReport {
        let started = Instant::now();
        loop {
            let report = *self.safety.state().rehearsal.unwrap();
            if condition(&report) {
                return report;
            }
            assert!(started.elapsed() < PATIENCE, "{report:?}");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn rehearsal_previews_then_recovers_guiding_and_focus_without_saving_a_light() {
    let (bench, mut request) = rehearsal_bench(false).await;
    request.flip.refocus = true;
    refused(
        bench.runs.rehearsal(FlipCommand::Preview {
            request: request.clone(),
        }),
        "AF sweep",
    );
    bench
        .focus
        .set_triggers(AutofocusTriggers {
            request: sweep(),
            filter: true,
            minutes: None,
            degrees: None,
            hfr_percent: None,
            thermal: None,
            hfr_limit_px: None,
        })
        .unwrap();
    bench
        .guider
        .start(GuideRequest {
            settings: guiding(),
            recalibrate: false,
        })
        .unwrap();
    let active = bench.guider.settled(0).await.unwrap();
    let preview = bench
        .runs
        .rehearsal(FlipCommand::Preview { request })
        .unwrap();
    assert_eq!(preview.request.guide, Some(guiding()));
    assert_eq!(bench.mount().pier_side, Some(PierSide::West));
    assert!(bench.safety.state().rehearsal.is_none());
    refused(
        bench.runs.rehearsal(FlipCommand::Start {
            request: preview.request.clone(),
            expected_side: PierSide::East,
        }),
        "changed",
    );
    bench.start_check(preview.request);
    let result = bench.report(|r| !r.active()).await;
    assert_eq!(result.stage, FlipStage::Passed, "{result:?}");
    assert_eq!(result.to, Some(PierSide::East));
    assert!(result.off_arcsec.unwrap() <= result.request.on.tolerance_arcsec);
    assert!(result.centered_at_ms.unwrap() <= result.settled_at_ms.unwrap());
    assert!(result.settled_at_ms.unwrap() <= result.focused_at_ms.unwrap());
    assert!(result.focused_at_ms.unwrap() <= result.finished_at_ms.unwrap());
    let guide = bench.guider.latest().unwrap();
    assert_ne!(guide.started_at_ms, active.started_at_ms);
    assert_eq!(guide.stage, GuideStage::Guiding {});
    assert!(bench.files().is_empty());
    bench.guider.stop();
    bench.no_guiding().await;
    bench.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread")]
async fn rehearsal_parks_on_a_failed_side_change_and_holds_lights_until_review() {
    let (bench, mut request) = rehearsal_bench(true).await;
    request.flip.park_on_failure = true;
    bench.balks.store(true, Ordering::SeqCst);
    let first = bench.start_check(request);
    let during = Arc::new(Rig::new(Arc::new(Journal::in_memory().unwrap())));
    during
        .record(JournalRecord::FlipRehearsal {
            report: Box::new(first),
        })
        .unwrap();
    let restored = Safety::new(during);
    assert!(restored.state().rehearsal.unwrap().held());
    let result = bench.report(|r| !r.active()).await;
    assert!(result.held(), "{result:?}");
    assert!(result.reason.unwrap().contains("stayed on the west side"));
    assert!(bench.mount().parked && !bench.mount().tracking);
    let camera = bench.rig.get("camera").unwrap();
    refused(camera.may(&DeviceCommand::look(1.)), "failed flip");
    refused(
        bench
            .runs
            .rehearsal(FlipCommand::Acknowledge { started_at_ms: 1 }),
        "latest",
    );
    bench
        .runs
        .rehearsal(FlipCommand::Acknowledge {
            started_at_ms: result.started_at_ms,
        })
        .unwrap();
    camera.may(&DeviceCommand::look(1.)).unwrap();
    bench.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread")]
async fn rehearsal_never_parks_blind_after_losing_position() {
    let (bench, mut request) = rehearsal_bench(true).await;
    request.flip.park_on_failure = true;
    bench.lose_position.store(true, Ordering::SeqCst);
    bench.start_check(request);
    let result = bench.report(|r| !r.active()).await;
    assert!(result.held(), "{result:?}");
    assert_eq!(bench.mount().position_state, PositionState::Unknown);
    assert!(!bench.mount().parked && !bench.mount().tracking);
    bench.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread")]
async fn rehearsal_requires_a_guide_star_before_passing() {
    let (bench, mut request) = rehearsal_bench(true).await;
    request.guide = Some(guiding());
    bench.start_check(request);
    bench.report(|r| r.stage == FlipStage::Guiding).await;
    bench.clouds.store(true, Ordering::SeqCst);
    let result = bench.report(|r| !r.active()).await;
    assert!(result.held(), "{result:?}");
    assert_eq!(result.to, Some(PierSide::East));
    assert!(!bench.mount().tracking && bench.files().is_empty());
    bench.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread")]
async fn rehearsal_stop_cancels_the_solve_without_parking_or_resuming() {
    let (bench, mut request) = rehearsal_bench(true).await;
    request.flip.park_on_failure = true;
    request.on.seconds = 5.0;
    let started = bench.start_check(request);
    let stamp = started.started_at_ms;
    refused(
        bench.runs.start(target(vec![step(None, 0.1, 1)])),
        "flip check",
    );
    bench
        .runs
        .rehearsal(FlipCommand::Stop {
            started_at_ms: stamp,
        })
        .unwrap();
    let result = tokio::time::timeout(Duration::from_secs(3), bench.report(|r| !r.active()))
        .await
        .expect("Stop must interrupt the five second solve exposure");
    assert_eq!(result.stage, FlipStage::Stopped, "{result:?}");
    assert!(result.held() && !bench.mount().tracking && !bench.mount().parked);
    assert!(bench.files().is_empty());
    bench.rig.shutdown(Duration::from_secs(5));
}

/// A rig whose target crosses the meridian in so many seconds.
async fn crossing_in(seconds: f64) -> Bench {
    let on = target(Vec::new()).center_on.unwrap();
    let now = now_ms();
    let (ra_hours, _) = capture_astro::apparent((on.ra_hours * 15.0, on.dec_degrees), now);
    let sidereal = (ra_hours - seconds / 3600.0).rem_euclid(24.0);
    let mount = MountState {
        pier_side: Some(PierSide::West),
        sidereal_zero_ms: Some(capture_astro::sidereal_zero(sidereal, now)),
        ..MOUNT
    };
    bench_with(mount, true, 0, &SOON).await
}

/// Flips so many seconds after the meridian, and tracks until then or until
/// `track_until`.
fn flips(at: f64, track_until: Option<f64>) -> Option<MeridianFlip> {
    Some(MeridianFlip {
        at_minutes: at / 60.0,
        refocus: false,
        park_on_failure: false,
        track_until_minutes: track_until.map(|seconds| seconds / 60.0),
    })
}

impl Bench {
    /// The sides the mount has flipped to, oldest first.
    fn flipped(&self) -> Vec<PierSide> {
        let entries = self.rig.journal().recent_of("meridian_flipped", 9);
        let sides = entries.unwrap().into_iter().map(|e| match e.record {
            JournalRecord::MeridianFlipped { pier_side, .. } => pier_side,
            other => panic!("{other:?}"),
        });
        let mut sides: Vec<_> = sides.collect();
        sides.reverse();
        sides
    }

    async fn until_mount(&self, is: impl Fn(&MountState) -> bool) {
        for _ in 0..2_000 {
            if is(&self.mount()) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("never: {:?}", self.mount());
    }
}

const AWAITS: fn(&ExposureRun) -> bool =
    |run| matches!(run.stage, ExposureStage::AwaitingFlip { .. });

#[tokio::test(flavor = "multi_thread")]
async fn queued_flip_waits_for_the_mount_limit_and_can_be_cancelled() {
    let bench = crossing_in(6.0).await;
    horizon::clear(&bench);
    let camera = id("camera");
    let request = ExposureRequest {
        flip: flips(1., Some(-1.)),
        ..target(vec![step(None, 0.4, 5)])
    };
    bench.runs.start(request).unwrap();
    bench.until(|r| r.taken[0] == 1).await;
    bench.runs.queue_action(&camera, RunAction::Flip).unwrap();
    let waiting = bench.until(AWAITS).await;
    assert!(waiting.taken[0] <= 2 && bench.flipped().is_empty());
    bench.runs.remove_action(&camera).unwrap();
    bench.until(|r| r.taken[0] > waiting.taken[0]).await;
    bench.runs.queue_action(&camera, RunAction::Flip).unwrap();
    let waiting = bench.until(AWAITS).await;
    assert!(waiting.action_next.is_some());
    bench.until_mount(|m| !m.tracking).await;
    assert!(bench.flipped().is_empty());
    let run = bench.until(|run| run.stage.ended()).await;
    assert_eq!(run.stage, ExposureStage::Done {});
    assert_eq!(run.action_next, None);
    assert_eq!(run.taken, [5]);
    assert_eq!(bench.flipped(), [PierSide::East]);
    bench.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread")]
async fn it_flips_once_the_target_has_crossed_the_meridian() {
    // a slow computer has to have centred it by then
    let bench = crossing_in(4.0).await;
    let run = ExposureRequest {
        flip: flips(2.0, None),
        ..target(vec![step(None, 0.3, 4), step(None, 2.5, 3)])
    };
    bench.runs.start(run).unwrap();
    // one of the longer lights fits before it, with a second to spare
    let waits = bench.until(AWAITS).await;
    assert!(waits.taken[1] < 3, "{waits:?}");
    assert_eq!(bench.mount().pier_side, Some(PierSide::West));
    assert!(bench.mount().tracking && bench.flipped().is_empty());
    let ExposureStage::AwaitingFlip { at_ms } = waits.stage else {
        unreachable!()
    };
    // it no longer waits once the mount is on its way
    let flips = bench.until(|run| !AWAITS(run)).await;
    assert_eq!(flips.stage, ExposureStage::Running {});
    assert_eq!(flips.taken, waits.taken);
    let run = bench.until(|run| run.stage.ended()).await;
    assert_eq!((run.stage, run.taken), (ExposureStage::Done {}, vec![4, 3]));
    assert_eq!(bench.mount().pier_side, Some(PierSide::East));
    assert_eq!(bench.flipped(), [PierSide::East]);
    assert_eq!(bench.centerings().len(), 2);
    let entries = bench.rig.journal().recent_of("meridian_flipped", 1);
    let late = entries.unwrap()[0].at_ms.checked_sub(at_ms);
    assert!(late.is_some_and(|late| late < 3_000), "{late:?}");
    bench.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread")]
async fn tracking_stops_where_it_is_told_to_until_the_flip() {
    let bench = crossing_in(3.0).await;
    horizon::clear(&bench);
    let run = ExposureRequest {
        flip: flips(1.0, Some(-2.0)),
        ..target(vec![step(None, 0.3, 12)])
    };
    bench.runs.start(run).unwrap();
    bench.until(AWAITS).await;
    bench.until_mount(|m| !m.tracking).await;
    assert_eq!(bench.mount().pier_side, Some(PierSide::West));
    // whoever pauses it there does not have it flip
    bench.runs.pause(&id("camera")).unwrap();
    let (run, reason) = bench.paused().await;
    assert_eq!(reason, None);
    tokio::time::sleep(Duration::from_millis(3_500)).await;
    assert!(!bench.mount().tracking);
    assert_eq!(bench.mount().pier_side, Some(PierSide::West));
    bench.runs.resume(&id("camera")).unwrap();
    let left = 12 - run.taken[0];
    let run = bench.until(|run| run.stage.ended()).await;
    assert!(left > 0 && run.taken == [12], "{left}");
    let mount = bench.mount();
    assert_eq!(
        (mount.pier_side, mount.tracking),
        (Some(PierSide::East), true)
    );
    bench.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_mount_that_does_not_flip_is_stopped() {
    let bench = crossing_in(4.0).await;
    let run = ExposureRequest {
        flip: flips(1.0, None),
        ..target(vec![step(None, 0.3, 30)])
    };
    bench.runs.start(run).unwrap();
    bench.until(|run| run.taken[0] > 0).await;
    assert_eq!(bench.mount().pier_side, Some(PierSide::West));
    bench.balks.store(true, Ordering::SeqCst);
    let (_, reason) = bench.paused().await;
    let reason = reason.unwrap();
    assert!(reason.contains("stayed on the west side"), "{reason}");
    assert!(reason.contains("failure 3 in a row"), "{reason}");
    assert!(!bench.mount().tracking && bench.flipped().is_empty());
    // the person frees it, and has the run go on
    bench.balks.store(false, Ordering::SeqCst);
    bench.runs.resume(&id("camera")).unwrap();
    let run = bench.until(|run| run.stage.ended()).await;
    assert_eq!((run.stage, run.taken), (ExposureStage::Done {}, vec![30]));
    bench.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_that_rests_does_not_track_past_the_meridian() {
    let bench = crossing_in(2.0).await;
    let run = ExposureRequest {
        flip: flips(1.0, None),
        ..target(vec![step(None, 0.1, 1)])
    };
    bench.runs.start(run).unwrap();
    let run = bench.until(|run| run.stage.ended()).await;
    assert_eq!(run.stage, ExposureStage::Done {});
    assert!(bench.mount().tracking);
    bench.until_mount(|m| !m.tracking).await;
    assert!(bench.flipped().is_empty());
    bench.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread")]
async fn guiding_goes_on_after_a_flip_with_a_calibration_of_its_own() {
    let bench = crossing_in(8.0).await;
    let run = guided(6, None);
    let run = ExposureRequest {
        flip: flips(1.0, None),
        center_on: target(Vec::new()).center_on,
        steps: vec![step(None, 0.5, 30)],
        ..run
    };
    bench.runs.start(run).unwrap();
    let run = bench.until(|run| run.stage.ended()).await;
    assert_eq!((run.stage, run.taken), (ExposureStage::Done {}, vec![30]));
    assert_eq!(bench.flipped(), [PierSide::East]);
    let calibrated = bench.rig.journal().recent_of("guiding_calibrated", 9);
    assert_eq!(calibrated.unwrap().len(), 2);
    let ended = bench
        .rig
        .journal()
        .recent_of("guiding_finished", 9)
        .unwrap();
    for entry in ended {
        let JournalRecord::GuidingFinished { guiding } = entry.record else {
            unreachable!()
        };
        assert_eq!(guiding.stage, GuideStage::Ended {}, "the run stopped it");
    }
    bench.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_flip_that_cannot_work_is_refused() {
    let bench = crossing_in(60.0).await;
    let run = |flip| ExposureRequest {
        flip,
        ..target(vec![step(None, 0.1, 1)])
    };
    let nowhere = ExposureRequest {
        center_on: None,
        ..run(flips(60.0, None))
    };
    refused(bench.runs.start(nowhere), "needs a target");
    refused(bench.runs.start(run(flips(-60.0, None))), "after the");
    refused(bench.runs.start(run(flips(9e9, None))), "after the");
    refused(bench.runs.start(run(flips(f64::NAN, None))), "after the");
    refused(bench.runs.start(run(flips(60.0, Some(61.0)))), "until the");
    bench.rig.shutdown(Duration::from_secs(5));

    let bench = self::bench(false, 0, &SOON).await;
    refused(bench.runs.start(run(flips(60.0, None))), "it has no site");
    bench.rig.shutdown(Duration::from_secs(5));
}

async fn cloudy(counts: &[u32]) -> (Bench, Arc<AtomicU64>, ExposureRequest) {
    let mut b = bench(false, 0, &SOON).await;
    b.counts.lock().unwrap().extend(counts);
    let now = now_ms();
    // Put the target on the meridian at the start of the simulation.
    let lon =
        (5.5881 * 15. - capture_astro::local_sidereal(0., now) + 180.).rem_euclid(360.) - 180.;
    b.rig.set_site(35., lon);
    let clock = Arc::new(AtomicU64::new(now));
    let read = clock.clone();
    b.runs = b.runs.with_clock(move || read.load(Ordering::SeqCst));
    let mut plan = target(vec![step(Some("R"), 0.25, 7)]);
    plan.cloud_guard = true;
    (b, clock, plan)
}

async fn monitored(b: &Bench) -> fake::Server {
    let server = fake::Server::start().await;
    let weather = server.source(SafetyKind::Monitor, SafetyResponse::Stop);
    b.safety
        .set(fake::settings([weather, server.roof()]))
        .unwrap();
    b.safety.begin();
    tokio::time::timeout(PATIENCE, async {
        while !matches!(b.safety.verdict(), SafetyVerdict::Safe {}) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    server
}

#[tokio::test]
async fn cloud_holds_park_and_retry_the_same_filter_without_counting_probes() {
    let (b, clock, plan) = cloudy(&[100, 102, 99, 40, 42, 10, 79, 80, 90, 100]).await;
    let _server = monitored(&b).await;
    b.runs.start(plan).unwrap();
    let held = b.until(|r| r.cloud.is_some()).await;
    let hold = held.cloud.unwrap();
    assert_eq!(hold.reason, "Star count down");
    assert_eq!(hold.field.filter.as_deref(), Some("R"));
    assert_eq!(hold.reference, Some(100.));
    assert_eq!(held.taken, [6]);
    assert_eq!(hold.retry_at_ms, clock.load(Ordering::SeqCst) + 300_000);
    clock.store(hold.retry_at_ms, Ordering::SeqCst);
    let again = b
        .until(|r| r.cloud.as_ref().is_some_and(|h| h.blocked.is_some()))
        .await
        .cloud
        .unwrap();
    assert!(
        again.blocked.as_ref().unwrap().contains("79 stars"),
        "{again:?}"
    );
    assert_eq!(again.expires_at_ms, hold.expires_at_ms);
    assert_eq!(b.files().len(), 6);
    clock.store(again.retry_at_ms, Ordering::SeqCst);
    let done = b.until(|r| r.stage.ended()).await;
    assert!(matches!(done.stage, ExposureStage::Done {}));
    assert!(done.cloud.is_none());
    assert_eq!(done.taken, [7]);
    assert!(b.counts.lock().unwrap().is_empty());
    assert_eq!(b.files().len(), 7);
    assert_eq!(b.centerings().len(), 3);
}

#[tokio::test]
async fn cloud_holds_need_evidence_and_a_restart_never_resets_the_budget() {
    let (mut b, clock, plan) = cloudy(&[0, 0, 0]).await;
    b.runs.start(plan).unwrap();
    let hold = b.until(|r| r.cloud.is_some()).await.cloud.unwrap();
    assert_eq!(hold.reason, "No stars");
    clock.store(hold.retry_at_ms, Ordering::SeqCst);
    let held = b
        .until(|r| r.cloud.as_ref().is_some_and(|h| h.blocked.is_some()))
        .await;
    assert_eq!(held.taken, [3]);
    assert_eq!(b.centerings().len(), 1);
    b.runs.pause(&id("camera")).unwrap();
    b.paused().await;
    b.runs.close();
    let read = clock.clone();
    b.runs = ExposureRuns::new(
        b.rig.clone(),
        b.focus.clone(),
        b.pointing.clone(),
        b.guider.clone(),
        b.safety.clone(),
    )
    .with_clock(move || read.load(Ordering::SeqCst));
    clock.store(hold.expires_at_ms, Ordering::SeqCst);
    b.runs.resume(&id("camera")).unwrap();
    let end = b.until(|r| r.stage.ended()).await;
    assert!(
        matches!(end.stage, ExposureStage::Limited {ref reason} if reason == "Cloud budget spent"),
        "{end:?}"
    );
    assert_eq!(b.centerings().len(), 1);
    assert!(
        matches!(b.rig.get("mount").unwrap().snapshot().state, Some(DeviceState::Mount(m)) if m.parked)
    );
    assert_eq!(b.files().len(), 3);
}

#[tokio::test]
async fn cloud_hold_after_two_failed_centering_solves_skips_normal_retries() {
    let (b, _clock, plan) = cloudy(&[]).await;
    b.clouds.store(true, Ordering::SeqCst);
    b.runs.start(plan).unwrap();
    let held = b.until(|run| run.cloud.is_some()).await;
    assert_eq!(held.taken, [0]);
    assert_eq!(held.cloud.unwrap().reason, "Two solves failed");
    assert_eq!(b.centerings().len(), 1);
    b.runs.end(&id("camera")).unwrap();
    b.until(|r| r.stage.ended()).await;
    assert!(b.files().is_empty());
}

#[tokio::test]
async fn cloud_hold_checks_the_roof_and_horizon_before_any_unpark() {
    let (b, clock, plan) = cloudy(&[0, 0, 0]).await;
    let server = monitored(&b).await;
    b.runs.start(plan).unwrap();
    let hold = b.until(|r| r.cloud.is_some()).await.cloud.unwrap();
    let site = b.rig.site().unwrap();
    let now = clock.load(Ordering::SeqCst);
    let high = (5.5881 * 15., -5.39);
    assert!(b.safety.cloud_clearance(site, high, now).is_ok());
    assert!(
        b.safety
            .cloud_clearance(site, (high.0 + 180., high.1), now)
            .is_err()
    );
    server.sky().shutter = 1;
    tokio::time::timeout(PATIENCE, async {
        while b.safety.cloud_clearance(site, high, now).is_ok() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    clock.store(hold.retry_at_ms, Ordering::SeqCst);
    b.until(|r| {
        r.cloud.as_ref().is_some_and(|h| h.blocked.is_some())
            || matches!(r.stage, ExposureStage::Paused { .. })
    })
    .await;
    assert_eq!(b.centerings().len(), 1);
    assert!(
        !b.rig
            .journal()
            .recent(None, 200)
            .unwrap()
            .iter()
            .any(|e| matches!(
                e.record,
                JournalRecord::CommandIssued {
                    command: DeviceCommand::Unpark {},
                    ..
                }
            ))
    );
    b.runs.end(&id("camera")).unwrap();
}

#[tokio::test]
async fn clouds_on_the_final_frame_park_without_another_trial() {
    let (b, _clock, mut plan) = cloudy(&[0, 0, 0]).await;
    plan.steps[0].count = 3;
    b.runs.start(plan).unwrap();
    let done = b.until(|run| run.stage.ended()).await;
    assert_eq!(done.stage, ExposureStage::Done {});
    assert!(
        matches!(b.rig.get("mount").unwrap().snapshot().state, Some(DeviceState::Mount(m)) if m.parked)
    );
    assert_eq!(done.taken, [3]);
    assert_eq!(b.centerings().len(), 1);
}

impl Bench {
    /// Called without yielding from a single-thread test. Pause before
    /// any worker can start the first exposure.
    async fn start_paused(&self, request: ExposureRequest) {
        let camera = request.camera.clone();
        self.runs.start(request).unwrap();
        refused(self.runs.step(&camera), "Pause");
        self.runs.pause(&camera).unwrap();
        refused(self.runs.step(&camera), "Pause");
        let (paused, why) = self.paused().await;
        assert_eq!(why, None);
        assert!(!paused.single);
        assert!(paused.taken.iter().all(|n| *n == 0));
    }

    fn restart_runs(&mut self) {
        self.runs.close();
        self.runs = ExposureRuns::with_waits(
            self.rig.clone(),
            self.focus.clone(),
            self.pointing.clone(),
            self.guider.clone(),
            self.safety.clone(),
            &SOON,
            LOST,
        );
    }
}

#[tokio::test]
async fn a_restarted_run_returns_to_its_target_after_bridge_reference_loss() {
    let mut b = bench_with_backend(MOUNT, false, 0, &SOON, None, Backend::Indi).await;
    let camera = id("camera");
    b.start_paused(target(vec![step(Some("Ha"), 0.1, 2)])).await;
    b.runs.step(&camera).unwrap();
    let (first, _) = b.paused().await;
    assert_eq!(first.taken, [1]);
    let aimed = b.mount();
    let m = b.rig.get("mount").unwrap();
    b.lose_position.store(true, Ordering::SeqCst);
    tokio::time::timeout(PATIENCE, async {
        while m.summary().position_check.is_none() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    b.lose_position.store(false, Ordering::SeqCst);
    b.restart_runs();
    let m = b.rig.get("mount").unwrap();
    tokio::time::timeout(PATIENCE, async {
        while m.summary().position_check.is_none_or(|p| p.readings != 3) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    assert!(b.runs.resume(&camera).is_err());
    assert!(b.runs.step(&camera).is_err());
    m.command(DeviceCommand::ConfirmPosition {}).await.unwrap();
    assert_eq!(b.mount().dec_degrees, 40.);
    assert_eq!(b.files().len(), 1);
    assert_eq!(b.paused().await.0.started_at_ms, first.started_at_ms);
    b.runs.resume(&camera).unwrap();
    let done = b.until(|run| run.stage.ended()).await;
    assert_eq!(done.stage, ExposureStage::Done {});
    assert_eq!(done.taken, [2]);
    assert_eq!(b.centerings().len(), 2);
    assert!((b.mount().ra_hours - aimed.ra_hours).abs() < 0.01);
    assert!((b.mount().dec_degrees - aimed.dec_degrees).abs() < 0.03);
    assert_eq!(b.files().len(), 2);
    b.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test]
async fn stepping_runs_queued_focus_then_one_frame_and_the_last_frame_finishes() {
    let b = bench(false, 0, &SOON).await;
    let camera = id("camera");
    b.start_paused(request(
        vec![step(Some("Ha"), 0.1, 1), step(Some("L"), 0.1, 1)],
        1,
    ))
    .await;
    b.runs.queue_focus(sweep()).unwrap();
    let running = b.runs.step(&camera).unwrap();
    assert!(running.single);
    refused(b.runs.step(&camera), "Pause");
    let (one, why) = b.paused().await;
    assert_eq!(why, None);
    assert_eq!(one.taken, [1, 0]);
    assert!(!one.single);
    assert!(one.focus_next.is_none());
    let focused = b.focus.latest().unwrap();
    assert_eq!(focused.filter.as_deref(), Some("Ha"));
    assert!(matches!(focused.stage, AutofocusStage::Focused { .. }));
    b.runs.step(&camera).unwrap();
    let done = b.until(|r| r.stage.ended()).await;
    assert_eq!(done.stage, ExposureStage::Done {});
    assert_eq!(done.taken, [1, 1]);
    assert!(!done.single);
    assert_eq!(b.focus.latest(), Some(focused));
    assert_eq!(b.files().len(), 2);
    b.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test]
async fn stepping_counts_only_saved_frames_including_after_a_retry() {
    let b = bench(false, 4, &SOON).await;
    let camera = id("camera");
    b.start_paused(request(vec![step(None, 0.2, 3)], 1)).await;
    b.runs.step(&camera).unwrap();
    let (paused, why) = b.paused().await;
    assert!(why.unwrap().contains("failure 3"));
    assert!(!paused.single);
    assert_eq!(paused.taken, [0]);
    b.runs.step(&camera).unwrap();
    let (paused, why) = b.paused().await;
    assert_eq!(why, None);
    assert_eq!(paused.taken, [1]);
    assert!(!paused.single);
    assert!(!b.runs.resume(&camera).unwrap().single);
    let done = b.until(|r| r.stage.ended()).await;
    assert_eq!(done.taken, [3]);
    assert_eq!(b.files().len(), 3);
    b.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test]
async fn stepping_counts_a_flat_after_its_trials() {
    let b = bench(false, 0, &SOON).await;
    let camera = id("camera");
    b.start_paused(request(vec![auto_flat(FlatSource::Panel, "L", 20.)], 1))
        .await;
    b.runs.step(&camera).unwrap();
    let (paused, why) = b.paused().await;
    assert_eq!(why, None);
    assert_eq!(paused.taken, [1]);
    assert_eq!(b.files().len(), 1);
    b.runs.end(&camera).unwrap();
    b.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test]
async fn stepping_keeps_the_dither_interval_even_after_restart() {
    let mut b = bench(true, 0, &SOON).await;
    let camera = id("camera");
    b.start_paused(guided(4, Some(2))).await;
    for expected in 1..=3 {
        b.runs.step(&camera).unwrap();
        let (paused, why) = b.paused().await;
        assert_eq!(why, None);
        assert_eq!(paused.taken, [expected]);
        assert_eq!(paused.lights_since_dither, Some((expected - 1) % 2 + 1));
        b.no_guiding().await;
        assert_eq!(
            b.story().iter().filter(|s| **s == "dithered").count(),
            usize::from(expected == 3)
        );
        if expected == 2 {
            b.restart_runs();
        }
    }
    b.runs.end(&camera).unwrap();
    b.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test]
async fn stepping_keeps_the_stop_time_and_end_wins_during_an_exposure() {
    let mut b = bench(true, 0, &SOON).await;
    let camera = id("camera");
    let midnight = 1_797_811_200_000;
    let clock = Arc::new(AtomicU64::new(midnight));
    let read = clock.clone();
    b.runs = b.runs.with_clock(move || read.load(Ordering::SeqCst));
    let mut lights = request(vec![step(None, 0.5, 3)], 1);
    lights.limits = Some(RunLimits {
        stop_at_ms: Some(midnight + 1000),
        ..Default::default()
    });
    b.start_paused(lights).await;
    clock.store(midnight + 700, Ordering::SeqCst);
    b.runs.step(&camera).unwrap();
    let stopped = b.until(|r| r.stage.ended()).await;
    assert!(matches!(stopped.stage, ExposureStage::Limited { .. }));
    assert!(!stopped.single);
    assert_eq!(stopped.taken, [0]);
    b.start_paused(request(vec![step(None, 0.4, 3)], 1)).await;
    b.runs.step(&camera).unwrap();
    let handle = b.rig.get("camera").unwrap();
    b.until(|_| handle.snapshot().running.is_some()).await;
    b.runs.end(&camera).unwrap();
    let stopped = b.until(|r| r.stage.ended()).await;
    assert_eq!(stopped.stage, ExposureStage::Ended {});
    assert!(!stopped.single);
    assert_eq!(stopped.taken, [1]);
    b.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test]
async fn stepping_never_restarts_automatically() {
    let mut b = bench(true, 0, &SOON).await;
    let camera = id("camera");
    b.start_paused(request(vec![step(None, 0.3, 3)], 1)).await;
    b.runs.step(&camera).unwrap();
    b.runs.close();
    tokio::task::yield_now().await;
    b.restart_runs();
    let (paused, why) = b.paused().await;
    assert!(why.unwrap().contains("daemon stopped"));
    assert_eq!(paused.taken, [0]);
    assert!(!paused.single);
    b.runs.resume(&camera).unwrap();
    let done = b.until(|r| r.stage.ended()).await;
    assert_eq!(done.stage, ExposureStage::Done {});
    assert_eq!(done.taken, [3]);
    b.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test]
async fn preview_of_a_guided_run_never_moves_equipment_or_consumes_a_turn() {
    use capture_types::RunUse;
    let b = bench(false, 0, &SOON).await;
    let mut plan = guided(3, Some(2));
    plan.steps.push(step(Some("R"), 1.2, 2));
    plan.rounds = 4;
    let before = b.rig.journal().recent(None, 100).unwrap();
    let report = b.runs.preview(plan.clone());
    assert_eq!(report.request, plan);
    assert!(report.blockers.is_empty(), "{report:?}");
    assert_eq!(report.frames, 20);
    assert!((report.min_seconds - 12.).abs() < 1e-6);
    assert_eq!(report.max_seconds, report.min_seconds);
    let uses = |name| {
        report
            .claims
            .iter()
            .find(|c| c.device == id(name))
            .unwrap()
            .uses
            .clone()
    };
    assert!(uses("camera").contains(&RunUse::Expose));
    assert!(uses("wheel").contains(&RunUse::Filter));
    assert!(uses("mount").contains(&RunUse::Center));
    assert!(uses("mount").contains(&RunUse::Pulse));
    assert!(uses("guide").contains(&RunUse::Guide));
    assert!(uses("focuser").contains(&RunUse::Path));
    assert!(
        report
            .claims
            .iter()
            .all(|c| c.connected && !c.busy && c.held_by.is_none())
    );
    assert!(!report.claims.iter().any(|c| c.device == id("other")));
    assert!(b.runs.latest().is_empty());
    assert!(b.files().is_empty());
    assert_eq!(b.rig.journal().recent(None, 100).unwrap(), before);
    b.start_paused(plan.clone()).await;
    let paused = b.run("camera").unwrap();
    let report = b.runs.preview(plan.clone());
    assert_eq!(
        report.blockers,
        [b.runs.start(plan).unwrap_err().to_string()]
    );
    assert_eq!(b.run("camera").unwrap(), paused);
    b.runs.end(&id("camera")).unwrap();
    b.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test]
async fn preview_matches_refusals_and_resolves_deadlines_and_flat_ranges() {
    let mut b = bench(false, 0, &SOON).await;
    let now = 1_797_811_200_000;
    b.runs = b.runs.with_clock(move || now);
    for plan in [
        request(vec![step(Some("missing"), 1., 1)], 1),
        request(vec![step(None, 0., 1)], 1),
        request(vec![step(None, 1., 1)], 0),
        request(vec![step(None, 1., u32::MAX)], u32::MAX),
        request(vec![], 2),
    ] {
        let report = b.runs.preview(plan.clone());
        assert_eq!(
            report.blockers,
            [b.runs.start(plan).unwrap_err().to_string()]
        );
    }
    let mut plan = request(
        vec![auto_flat(FlatSource::Panel, "R", 20.), step(None, 2., 1)],
        2,
    );
    plan.limits = Some(RunLimits {
        stop_at_ms: Some(now + 3500),
        ..Default::default()
    });
    let report = b.runs.preview(plan.clone());
    assert_eq!(report.frames, 6);
    assert_eq!(report.checked_at_ms, now);
    assert!((report.min_seconds - 4.04).abs() < 1e-6);
    assert_eq!(report.max_seconds, 24.);
    assert!(report.warnings.iter().any(|w| w.contains("Stop time")));
    assert!(report.blockers.is_empty());
    b.start_paused(plan).await;
    assert_eq!(b.run("camera").unwrap().deadline, report.deadline);
    b.runs.end(&id("camera")).unwrap();
    b.rig.shutdown(Duration::from_secs(5));
}

fn previews(camera: &str, seconds: f64) -> capture_types::LoopRequest {
    capture_types::LoopRequest {
        camera: id(camera),
        seconds,
        image_type: ImageType::Light,
    }
}

impl Bench {
    async fn loop_until(
        &self,
        camera: &str,
        check: impl Fn(&capture_types::CameraLoop) -> bool,
    ) -> capture_types::CameraLoop {
        tokio::time::timeout(PATIENCE, async {
            loop {
                if let Some(p) = self
                    .runs
                    .camera_loops()
                    .into_iter()
                    .find(|p| p.request.camera.0 == camera && check(p))
                {
                    return p;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("loop {camera} timed out: {:?}", self.runs.camera_loops()))
    }
}

#[tokio::test]
async fn camera_loop_finishes_a_non_abortable_exposure_and_releases_the_camera() {
    let b = bench(true, 0, &SOON).await;
    *b.thermal.lock().unwrap() = CoolerFault::NoAbort;
    let owner = b.rig.get("camera").unwrap();
    tokio::time::timeout(PATIENCE, async {
        while !matches!(owner.snapshot().state,Some(DeviceState::Camera(c)) if c.can_abort == Some(false)) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }).await.unwrap();
    b.runs.start_loop(previews("camera", 0.6), false).unwrap();
    let at_end = b
        .loop_until("camera", |_| owner.snapshot().running.is_some())
        .await;
    let ending = b.runs.end_loop(&id("camera")).unwrap();
    assert_eq!(ending.stage, capture_types::LoopStage::Finishing {});
    assert_eq!(owner.summary().held_by.as_deref(), Some("Preview"));
    let done = b.loop_until("camera", |p| !p.stage.active()).await;
    assert_eq!(done.frames, at_end.frames + 1);
    assert_eq!(done.stage, capture_types::LoopStage::Stopped {});
    assert!(owner.frame().unwrap().summary.file.is_none());
    assert_eq!(owner.summary().held_by, None);
    assert!(b.files().is_empty());
    b.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test]
async fn camera_loop_leaves_a_paused_sequence_and_focus_queue_alone() {
    let mut b = bench(true, 0, &SOON).await;
    let camera = id("camera");
    let lights = request(vec![step(None, 0.1, 2)], 1);
    let req = previews("camera", 0.12);
    b.start_paused(lights.clone()).await;
    b.runs.queue_focus(sweep()).unwrap();
    let before = b.run("camera").unwrap();
    b.runs.start_loop(req.clone(), false).unwrap();
    refused(b.runs.start_loop(req.clone(), false), "already");
    refused(b.runs.step(&camera), "End the loop");
    refused(b.runs.resume(&camera), "End the loop");
    b.loop_until("camera", |p| p.frames >= 2).await;
    let owner = b.rig.get("camera").unwrap();
    assert_eq!(owner.summary().held_by.as_deref(), Some("Preview"));
    let frame = owner.frame().unwrap();
    assert!(frame.summary.run_frame.is_none() && frame.summary.file.is_none());
    let closing = b.runs.end_loop(&camera).unwrap();
    let finished = b.loop_until("camera", |p| !p.stage.active()).await;
    assert_eq!(finished.stage, capture_types::LoopStage::Stopped {});
    assert!((closing.frames..=closing.frames + 1).contains(&finished.frames));
    assert_eq!(owner.summary().held_by, None);
    assert!(b.files().is_empty());
    assert_eq!(b.run("camera").unwrap(), before);
    b.runs.end(&camera).unwrap();
    b.restart_runs();
    assert!(b.runs.camera_loops().is_empty());
    b.runs.start(lights).unwrap();
    refused(b.runs.start_loop(req, false), "Pause the run");
    let complete = b.until(|r| r.stage.ended()).await;
    assert_eq!(complete.taken, [2]);
    assert_eq!(b.files().len(), 2);
    b.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test]
async fn camera_loop_ends_on_abort_or_loss_and_blocks_guiding_only_on_its_camera() {
    let b = bench(true, 0, &SOON).await;
    for camera in ["camera", "guide"] {
        b.runs.start_loop(previews(camera, 0.2), false).unwrap();
    }
    b.loop_until("guide", |p| p.frames >= 1).await;
    b.unplug.store(true, Ordering::SeqCst);
    let guide = b.loop_until("guide", |p| !p.stage.active()).await;
    assert!(
        matches!(guide.stage, capture_types::LoopStage::Failed { .. }),
        "{guide:?}"
    );
    let main = b.loop_until("camera", |p| p.frames >= 1).await;
    assert!(main.stage.active());
    b.command("camera", DeviceCommand::Abort {}).await;
    let ended = b.loop_until("camera", |p| !p.stage.active()).await;
    assert_eq!(ended.stage, capture_types::LoopStage::Stopped {});
    assert!(
        b.rig
            .devices()
            .iter()
            .all(|d| d.summary().held_by.is_none())
    );
    assert!(b.files().is_empty());
    b.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test]
async fn camera_loop_checks_other_claims_settings_and_daemon_shutdown() {
    let b = bench(true, 0, &SOON).await;
    for bad in [0., f64::INFINITY, -0.3, 3601.] {
        refused(b.runs.start_loop(previews("camera", bad), false), "3600");
    }
    refused(
        b.runs.start_loop(previews("mount", 0.1), false),
        "no camera",
    );
    for kind in [ImageType::Guide, ImageType::Focus] {
        let mut invalid = previews("camera", 0.1);
        invalid.image_type = kind;
        refused(b.runs.start_loop(invalid, false), "Light");
    }
    b.runs.start_loop(previews("guide", 0.3), false).unwrap();
    let plan = guided(3, None);
    refused(b.runs.start(plan.clone()), "End the loop on guide");
    assert!(!b.runs.preview(plan).blockers.is_empty());
    b.runs.start(request(vec![step(None, 0.2, 1)], 1)).unwrap();
    b.until(|r| r.stage.ended()).await;
    b.loop_until("guide", |p| p.frames >= 1).await;
    b.runs.close();
    b.loop_until("guide", |p| !p.stage.active()).await;
    refused(
        b.runs.start_loop(previews("camera", 0.1), false),
        "stopping",
    );
    b.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread")]
async fn camera_loop_cannot_start_or_continue_sky_frames_when_unsafe() {
    let b = bench(true, 0, &SOON).await;
    let server = fake::Server::start().await;
    b.safety.begin();
    b.safety.set(server.weather(SafetyResponse::Stop)).unwrap();
    tokio::time::timeout(PATIENCE, async {
        while b.safety.forbids().is_some() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    b.runs.start_loop(previews("camera", 0.3), false).unwrap();
    b.loop_until("camera", |p| p.frames >= 1).await;
    server.sky().safe = false;
    b.loop_until("camera", |p| !p.stage.active()).await;
    fake::at_rest(&b.safety).await;
    refused(
        b.runs
            .pulse_test(&id("mount"), GuideDirection::East, 100)
            .map(drop),
        "not safe",
    );
    refused(
        b.runs.start_loop(previews("camera", 0.1), false),
        "not safe",
    );
    assert!(b.rig.get("camera").unwrap().summary().held_by.is_none());
    b.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test]
async fn test_pulses_do_not_steal_guiding_or_move_a_light() {
    let b = bench(true, 0, &SOON).await;
    let pulse = |ms| b.runs.pulse_test(&id("mount"), GuideDirection::West, ms);
    refused(pulse(0).map(drop), "3000");
    refused(pulse(3001).map(drop), "3000");
    b.command("mount", DeviceCommand::Tracking { enabled: false })
        .await;
    refused(pulse(100).map(drop), "tracking");
    b.command("mount", DeviceCommand::Tracking { enabled: true })
        .await;
    b.runs.start_loop(previews("guide", 0.1), false).unwrap();
    b.loop_until("guide", |p| p.frames >= 1).await;
    let test = pulse(200).unwrap();
    refused(pulse(200).map(drop), "Wait");
    let lights = request(vec![step(None, 0.2, 2)], 1);
    refused(b.runs.start(lights.clone()), "pulse");
    test.send().await.unwrap();
    b.loop_until("guide", |p| p.frames >= 2).await;
    assert_eq!(
        b.rig
            .journal()
            .recent(None, 100)
            .unwrap()
            .iter()
            .filter(|e| matches!(
                &e.record,
                JournalRecord::CommandIssued {
                    command: DeviceCommand::PulseGuide {
                        direction: GuideDirection::West,
                        milliseconds: 200
                    },
                    actor: Some(_)
                }
            ))
            .count(),
        1
    );
    b.runs.end_loop(&id("guide")).unwrap();
    b.loop_until("guide", |p| !p.stage.active()).await;
    b.runs.start(lights).unwrap();
    refused(pulse(150).map(drop), "Pause the run");
    b.runs.pause(&id("camera")).unwrap();
    b.paused().await;
    let test = pulse(100).unwrap();
    refused(b.runs.resume(&id("camera")), "pulse");
    test.send().await.unwrap();
    b.guider
        .start(GuideRequest {
            settings: guiding(),
            recalibrate: false,
        })
        .unwrap();
    refused(pulse(150).map(drop), "Guiding");
    assert!(!b.guider.latest().unwrap().stage.ended());
    assert!(b.guider.stop());
    b.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test]
async fn guide_darks_wait_for_pause_block_resume_and_end_on_shutdown() {
    let b = bench(true, 0, &SOON).await;
    b.guider.keep_in(b.dir.path().join("guiding"));
    let request = guided(3, None);
    b.runs.start(request).unwrap();
    let build = || b.runs.build_darks(id("guide"), 0.3, 10, true, false);
    refused(build(), "Pause the run");
    b.runs.pause(&id("camera")).unwrap();
    b.paused().await;
    build().unwrap();
    refused(b.runs.resume(&id("camera")), "Finish darks");
    refused(b.runs.step(&id("camera")), "Finish darks");
    b.runs.close();
    tokio::time::timeout(PATIENCE, async {
        while b.guider.stacking().is_some() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert!(b.guider.darks().items.is_empty());
    assert!(b.rig.get("guide").unwrap().summary().held_by.is_none());
    b.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread")]
async fn assistant_waits_for_pause_reserves_the_mount_and_never_counts_as_a_light() {
    let b = bench(true, 0, &SOON).await;
    let assistant = || {
        b.runs.guide_assistant(AssistantRequest {
            settings: guiding(),
            duration_seconds: 120,
            backlash: true,
        })
    };
    let camera = id("camera");
    b.runs.start(guided(10, None)).unwrap();
    refused(assistant(), "Pause the run");
    b.until(|run| run.taken[0] >= 1).await;
    b.runs.pause(&camera).unwrap();
    let (paused, _) = b.paused().await;
    b.no_guiding().await;
    assistant().unwrap();
    refused(b.runs.resume(&camera), "guide test");
    refused(b.runs.step(&camera), "guide test");
    refused(
        b.runs.build_darks(id("guide"), 1., 5, true, false),
        "guide test",
    );
    let owner = b.rig.get("camera").unwrap();
    assert_eq!(owner.summary().held_by.as_deref(), Some("Guide test"));
    assert!(owner.command(DeviceCommand::look(0.1)).await.is_err());
    b.runs.finish_manual();
    b.no_guiding().await;
    assert!(owner.summary().held_by.is_none());
    assert_eq!(b.guider.latest().unwrap().assistant.unwrap().pulses, 0);
    assert_eq!(b.paused().await.0.taken, paused.taken);
    b.runs.resume(&camera).unwrap();
    let end = b.until(|r| r.stage.ended()).await;
    assert_eq!(end.taken, [10]);
    b.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_holds_for_different_ra_settings_then_starts_its_own_guide_model() {
    let bench = bench(true, 0, &SOON).await;
    bench
        .guider
        .start(GuideRequest {
            settings: guiding(),
            recalibrate: false,
        })
        .unwrap();
    let mut request = ExposureRequest {
        center_on: None,
        ..guided(1, None)
    };
    let pec = Some(PecSettings {
        worm_seconds: Some(480.),
    });
    request.guide.as_mut().unwrap().settings.predictive_pec = pec;
    bench.runs.start(request).unwrap();
    let (held, why) = bench.paused().await;
    assert_eq!(held.taken, vec![0]);
    assert_eq!(why.as_deref(), Some("Stop guiding to change RA settings"));
    assert!(bench.guider.stop());
    bench.no_guiding().await;
    bench.runs.resume(&id("camera")).unwrap();
    assert_eq!(
        bench.until(|r| r.stage.ended()).await.stage,
        ExposureStage::Done {}
    );
    assert_eq!(
        bench
            .guider
            .latest()
            .unwrap()
            .request
            .settings
            .predictive_pec,
        pec
    );
    bench.no_guiding().await;
    bench.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread")]
async fn equipment_hold_stops_both_cameras_and_survives_a_restart() {
    let mut b = bench(true, 0, &SOON).await;
    let scheduled = request(vec![step(None, 12., 2)], 1);
    for name in ["camera", "guide"] {
        b.runs
            .start(ExposureRequest {
                camera: id(name),
                ..scheduled.clone()
            })
            .unwrap();
    }
    b.until(|_| {
        ["camera", "guide"].iter().all(|name| {
            matches!(
                b.rig.get(name).unwrap().snapshot().running,
                Some(DeviceCommand::Expose { .. })
            )
        })
    })
    .await;
    let hold = b.runs.hold_automation(false).unwrap();
    assert!(!hold.interrupt);
    refused(b.runs.release_automation(hold.since_ms), "pause");
    refused(b.runs.resume(&id("guide")), "equipment hold");
    let stop = b.runs.hold_automation(true).unwrap();
    assert!(stop.interrupt);
    assert_eq!(stop.since_ms, hold.since_ms);
    let held = b.until(|_| {
        b.runs
            .latest()
            .iter()
            .all(|run| matches!(run.stage, ExposureStage::Paused { .. }))
    });
    tokio::time::timeout(Duration::from_secs(5), held)
        .await
        .unwrap();
    for name in ["camera", "guide"] {
        assert_eq!(b.run(name).unwrap().taken, [0]);
        assert_eq!(b.rig.get(name).unwrap().stops_by_people(), 0);
    }
    assert!(b.files().is_empty());
    b.restart_runs();
    assert_eq!(b.runs.automation_hold(), Some(stop));
    refused(b.runs.release_automation(hold.since_ms + 1), "current");
    refused(b.runs.resume(&id("camera")), "equipment hold");
    refused(b.runs.step(&id("camera")), "equipment hold");
    b.runs.end(&id("guide")).unwrap();
    refused(
        b.runs.start(ExposureRequest {
            camera: id("guide"),
            ..scheduled.clone()
        }),
        "equipment hold",
    );
    b.command("camera", DeviceCommand::look(0.05)).await;
    b.runs.release_automation(hold.since_ms).unwrap();
    b.restart_runs();
    assert_eq!(b.runs.automation_hold(), None);
    assert_eq!(b.paused().await.0.taken, [0]);
    b.runs.end(&id("camera")).unwrap();
    b.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread")]
async fn equipment_hold_finishes_exactly_one_frame_and_preserves_queued_focus() {
    let b = bench(true, 0, &SOON).await;
    let camera = id("camera");
    b.runs.start(request(vec![step(None, 0.5, 2)], 1)).unwrap();
    b.until(|_| {
        matches!(
            b.rig.get("camera").unwrap().snapshot().running,
            Some(DeviceCommand::Expose { .. })
        )
    })
    .await;
    let focus = AutofocusRequest {
        seconds: 2.5,
        ..sweep()
    };
    b.runs.queue_focus(focus.clone()).unwrap();
    let hold = b.runs.hold_automation(false).unwrap();
    let held = b.paused().await.0;
    assert_eq!(held.taken, [1]);
    assert_eq!(held.focus_next, Some(focus));
    b.runs.release_automation(hold.since_ms).unwrap();
    assert!(matches!(
        b.run("camera").unwrap().stage,
        ExposureStage::Paused { .. }
    ));
    b.runs.resume(&camera).unwrap();
    let done = b
        .until(|r| r.stage.ended() || matches!(r.stage, ExposureStage::Paused { .. }))
        .await;
    assert_eq!(done.taken, [2], "{:?}", done.stage);
    assert!(done.focus_next.is_none());
    b.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread")]
async fn equipment_hold_keeps_a_tracking_rig_protected_and_resume_checks_weather_again() {
    let b = bench(true, 0, &SOON).await;
    let server = fake::Server::start().await;
    b.safety.begin();
    b.safety.set(server.weather(SafetyResponse::Park)).unwrap();
    tokio::time::timeout(PATIENCE, async {
        while b.safety.forbids().is_some() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    b.start_paused(request(vec![step(None, 0.5, 2)], 1)).await;
    let hold = b.runs.hold_automation(false).unwrap();
    server.sky().safe = false;
    tokio::time::timeout(PATIENCE, async {
        while !matches!(b.rig.get("mount").unwrap().snapshot().state, Some(DeviceState::Mount(m)) if m.parked) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }).await.unwrap();
    fake::at_rest(&b.safety).await;
    b.runs.release_automation(hold.since_ms).unwrap();
    assert!(b.runs.resume(&id("camera")).is_err());
    assert_eq!(b.paused().await.0.taken, [0]);
    b.rig.shutdown(Duration::from_secs(5));
}

fn open_loop(every: u32, settle_seconds: f64) -> ExposureRequest {
    ExposureRequest {
        mount_dither: Some(MountDither {
            every,
            settle_seconds,
            radius_ms: 200,
            ra_only: true,
        }),
        ..request(vec![step(None, 0.3, 4)], 1)
    }
}

#[tokio::test]
async fn mount_dithers_only_between_lights_with_a_new_interval_after_dither_next() {
    let b = bench(true, 0, &SOON).await;
    let camera = b.rig.get("camera").unwrap();
    b.runs.start(open_loop(2, 0.1)).unwrap();
    b.until(|_| {
        matches!(
            camera.snapshot().running,
            Some(DeviceCommand::Expose { save: true, .. })
        )
    })
    .await;
    b.runs.queue_action(camera.id(), RunAction::Dither).unwrap();
    let done = b.until(|r| r.stage.ended()).await;
    assert_eq!(done.taken, [4]);
    assert_eq!(
        b.story(),
        ["light", "shift", "light", "light", "shift", "light"]
    );
    let logs = b.rig.journal().recent(None, 1000).unwrap();
    let mut target = 0_i32;
    let mut pulses = vec![];
    let mut offsets = vec![];
    for item in logs.iter().rev() {
        match &item.record {
            JournalRecord::MountDithered {
                east_ms,
                north_ms,
                settle_ms,
                ..
            } => {
                assert_eq!(*north_ms, 0);
                assert!(*settle_ms >= 100);
                target += east_ms;
                assert!(target.abs() <= 200);
                offsets.push(*east_ms);
            }
            JournalRecord::CommandIssued {
                command:
                    DeviceCommand::PulseGuide {
                        direction,
                        milliseconds,
                    },
                ..
            } => {
                assert!(matches!(
                    direction,
                    GuideDirection::East | GuideDirection::West
                ));
                pulses.push(
                    *milliseconds as i32
                        * if *direction == GuideDirection::East {
                            1
                        } else {
                            -1
                        },
                )
            }
            _ => {}
        }
    }
    assert_eq!(offsets, pulses);
    b.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test]
async fn mount_dither_holds_sibling_cameras_and_losing_tracking_interrupts_the_settle() {
    let b = bench(true, 0, &SOON).await;
    let sibling = b.rig.get("guide").unwrap();
    b.runs.start(open_loop(1, 5.)).unwrap();
    b.until(|r| {
        matches!(r.stage, ExposureStage::Dithering {})
            && sibling.summary().held_by.as_deref() == Some("Mount dither")
    })
    .await;
    refused(
        b.runs.queue_action(&id("camera"), RunAction::Dither),
        "Already dithering",
    );
    refused(
        sibling.command(DeviceCommand::look(0.1)).await,
        "Mount dither",
    );
    b.command("mount", DeviceCommand::Tracking { enabled: false })
        .await;
    let (paused, why) = b.paused().await;
    assert!(why.is_some_and(|s| s.contains("dither")));
    assert_eq!(paused.taken, [1]);
    assert_eq!(b.story(), ["light"]);
    assert_eq!(sibling.summary().held_by, None);
    refused(b.runs.resume(&id("camera")), "tracking");
    b.runs.end(&id("camera")).unwrap();
    b.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test]
async fn mount_dither_pause_settles_once_and_step_keeps_the_cadence() {
    let mut b = bench(true, 0, &SOON).await;
    let camera = id("camera");
    b.start_paused(open_loop(1, 0.3)).await;
    b.runs.step(&camera).unwrap();
    assert_eq!(b.paused().await.0.lights_since_dither, Some(1));
    b.restart_runs();
    b.runs.resume(&camera).unwrap();
    b.until(|r| {
        matches!(r.stage, ExposureStage::Dithering {})
            && b.rig.journal().recent(None, 30).unwrap().iter().any(|e| {
                matches!(
                    e.record,
                    JournalRecord::CommandIssued {
                        command: DeviceCommand::PulseGuide { .. },
                        ..
                    }
                )
            })
    })
    .await;
    b.runs.pause(&camera).unwrap();
    let (paused, why) = b.paused().await;
    assert_eq!(why, None);
    assert_eq!(paused.lights_since_dither, Some(0));
    assert_eq!(paused.taken, [1]);
    b.runs.step(&camera).unwrap();
    assert_eq!(b.paused().await.0.taken, [2]);
    assert_eq!(b.story(), ["light", "shift", "light"]);
    b.runs.end(&camera).unwrap();
    b.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test]
async fn mount_dither_requires_known_tracking_and_valid_exclusive_settings() {
    let b = bench(false, 0, &SOON).await;
    let mut req = open_loop(1, 0.1);
    req.guide = guided(2, None).guide;
    refused(b.runs.start(req), "guided or mount");
    refused(b.runs.start(open_loop(0, 1.)), "least one");
    for seconds in [0., 0.09, 60.1, f64::NAN] {
        refused(b.runs.start(open_loop(1, seconds)), "settling time");
    }
    for radius in [0, 1501, u32::MAX] {
        let mut req = open_loop(1, 0.1);
        req.mount_dither.as_mut().unwrap().radius_ms = radius;
        refused(b.runs.start(req), "radius");
    }
    let mut req = open_loop(1, 0.1);
    req.steps[0].image_type = ImageType::Dark;
    refused(b.runs.start(req), "needs lights");
    b.command("mount", DeviceCommand::Tracking { enabled: false })
        .await;
    refused(b.runs.start(open_loop(1, 0.1)), "tracking");
    b.rig.shutdown(Duration::from_secs(5));
}

fn pause_rule(b: &Bench, policy: RunPolicy) -> PausePolicy {
    PausePolicy {
        run: PolicyRun {
            camera: id("camera"),
            plan: false,
            started_at_ms: b.run("camera").unwrap().started_at_ms,
        },
        policy,
        seconds: 600,
        reason: Some("  Test change  ".into()),
    }
}

#[tokio::test]
async fn policy_pause_suppresses_both_focus_checks_but_keeps_manual_work_and_the_saved_rule() {
    use capture_session::policy::Edit;
    let b = bench(false, 0, &SOON).await;
    let camera = id("camera");
    let triggers = AutofocusTriggers {
        request: sweep(),
        filter: true,
        degrees: None,
        minutes: None,
        hfr_percent: None,
        thermal: None,
        hfr_limit_px: None,
    };
    b.focus.set_triggers(triggers.clone()).unwrap();
    b.start_paused(request(
        vec![step(Some("L"), 5., 2), step(Some("Ha"), 5., 2)],
        1,
    ))
    .await;
    let q = pause_rule(&b, RunPolicy::Filter);
    let holds = b.runs.local_policy(&Edit::Pause(q.clone())).unwrap();
    let focus_count = || {
        b.rig
            .journal()
            .recent_of("autofocus_finished", 20)
            .unwrap()
            .len()
    };
    b.runs.step(&camera).unwrap();
    assert_eq!(b.paused().await.0.taken, [1, 0]);
    assert_eq!(focus_count(), 0);
    b.runs.queue_focus(sweep()).unwrap();
    b.runs.step(&camera).unwrap();
    assert_eq!(b.paused().await.0.taken, [2, 0]);
    assert_eq!(focus_count(), 1);
    b.runs
        .local_policy(&Edit::Resume(ReleasePolicy {
            run: q.run,
            id: holds[0].id.clone(),
        }))
        .unwrap();
    b.runs.resume(&camera).unwrap();
    let ended = b.until(|r| r.stage.ended()).await;
    assert_eq!(ended.taken, [2, 2]);
    assert_eq!(focus_count(), 2);
    assert_eq!(b.focus.triggers(), [triggers]);
    b.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test]
async fn policy_pause_is_scoped_timed_and_volatile() {
    use capture_session::policy::Edit;
    let mut b = bench(false, 0, &SOON).await;
    b.start_paused(open_loop(1, 0.1)).await;
    let hold = pause_rule(&b, RunPolicy::Dither);
    let edit = |q| b.runs.local_policy(&Edit::Pause(q));
    for seconds in [0, 43_201, u32::MAX] {
        refused(
            edit(PausePolicy {
                seconds,
                ..hold.clone()
            }),
            "12 h",
        );
    }
    refused(
        edit(PausePolicy {
            reason: Some("x".repeat(121)),
            ..hold.clone()
        }),
        "120",
    );
    refused(edit(pause_rule(&b, RunPolicy::Drift)), "off");
    refused(edit(pause_rule(&b, RunPolicy::Autofocus)), "off");
    refused(
        edit(PausePolicy {
            run: PolicyRun {
                started_at_ms: 0,
                ..hold.run.clone()
            },
            ..hold.clone()
        }),
        "Run changed",
    );
    let first = edit(hold.clone()).unwrap()[0].clone();
    refused(edit(hold.clone()), "already");
    assert_eq!(first.reason.as_deref(), Some("Test change"));
    assert_eq!(first.until_ms - first.since_ms, 600_000);
    assert!(RunPolicy::Dither.paused(std::slice::from_ref(&first), first.until_ms - 1));
    assert!(!RunPolicy::Dither.paused(std::slice::from_ref(&first), first.until_ms));
    let release = ReleasePolicy {
        run: hold.run.clone(),
        id: first.id,
    };
    b.runs.local_policy(&Edit::Resume(release.clone())).unwrap();
    let second = edit(hold.clone()).unwrap();
    refused(b.runs.local_policy(&Edit::Expire(release)), "ended");
    let camera = id("camera");
    for n in 1..=2 {
        b.runs.step(&camera).unwrap();
        let run = b.paused().await.0;
        assert_eq!(run.policy_holds, second);
        assert_eq!(run.taken, [n]);
    }
    assert_eq!(b.story(), ["light", "light"]);
    b.runs.queue_action(&camera, RunAction::Dither).unwrap();
    b.runs.step(&camera).unwrap();
    assert_eq!(b.paused().await.0.taken, [3]);
    assert_eq!(b.story(), ["light", "light", "shift", "light"]);
    b.restart_runs();
    assert!(b.run("camera").unwrap().policy_holds.is_empty());
    b.runs.resume(&camera).unwrap();
    let run = b.until(|r| r.stage.ended()).await;
    assert_eq!(run.taken, [4]);
    assert_eq!(
        b.story(),
        ["light", "light", "shift", "light", "shift", "light"]
    );
    b.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test]
async fn policy_pause_still_measures_drift_and_keeps_the_initial_and_requested_center() {
    use capture_session::policy::Edit;
    let b = bench(true, 0, &SOON).await;
    b.drift.store(200, Ordering::SeqCst);
    let camera = id("camera");
    b.start_paused(target(vec![step(None, 0.35, 6)])).await;
    b.runs
        .local_policy(&Edit::Pause(pause_rule(&b, RunPolicy::Drift)))
        .unwrap();
    b.runs.resume(&camera).unwrap();
    b.until(|r| r.taken[0] >= 3).await;
    assert_eq!(b.centerings().len(), 1);
    assert!(
        !b.rig
            .journal()
            .recent_of("pointing_drift", 5)
            .unwrap()
            .is_empty()
    );
    b.runs.queue_action(&camera, RunAction::Recenter).unwrap();
    let done = b.until(|r| r.stage.ended()).await;
    assert_eq!(done.taken, [6]);
    assert!(done.policy_holds.is_empty());
    assert_eq!(b.centerings().len(), 2);
    b.rig.shutdown(Duration::from_secs(5));
}

fn observer(name: &str) -> CommandActor {
    CommandActor {
        source: CommandSource::Console,
        account: Some(name.into()),
        token_label: None,
    }
}

#[tokio::test]
async fn reservation_drains_the_active_light_but_not_an_independent_camera() {
    use capture_device::{Claim, operator};
    let b = bench(true, 0, &SOON).await;
    let camera = id("camera");
    let main = b.rig.get("camera").unwrap();
    let f = b.rig.get("focuser").unwrap();
    let req = ReserveDevice {
        device: id("focuser"),
        seconds: 90,
        reason: Some("  Check travel ".into()),
    };
    refused(b.runs.reserve_device(req.clone()), "operator");
    b.runs.start(request(vec![step(None, 0.75, 3)], 1)).unwrap();
    tokio::time::timeout(PATIENCE, async {
        while main.snapshot().running.is_none() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    let owner = observer("Rowan");
    let r = operator::run(owner.clone(), async { b.runs.reserve_device(req.clone()) })
        .await
        .unwrap();
    assert!(!r.ready);
    assert_eq!(r.reason.as_deref(), Some("Check travel"));
    let move_to = DeviceCommand::MoveFocuser { position: 4950 };
    refused(
        operator::run(owner.clone(), f.command(move_to.clone())).await,
        "Wait",
    );
    assert!(Claim::take(b.rig.clone(), vec![camera.clone()], "Another operation").is_err());
    b.runs
        .start(ExposureRequest {
            camera: id("other"),
            ..request(vec![step(None, 0.1, 1)], 1)
        })
        .unwrap();
    let (paused, _) = b.paused().await;
    assert_eq!(paused.taken, [1]);
    refused(b.runs.resume(&camera), "Release");
    refused(b.runs.step(&camera), "Release");
    tokio::time::timeout(Duration::from_secs(4), async {
        while !f.summary().reservation.as_ref().unwrap().ready
            || b.run("other").unwrap().taken != [1]
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let key = ReleaseDevice {
        device: id("focuser"),
        id: r.id,
    };
    let stranger = observer("Jules");
    refused(
        operator::run(stranger.clone(), async { b.rig.release_device(&key) }).await,
        "owner",
    );
    refused(
        operator::run(stranger.clone(), f.command(move_to.clone())).await,
        "reserved",
    );
    refused(
        operator::run(stranger.clone(), main.command(DeviceCommand::look(0.1))).await,
        "reserved",
    );
    operator::run(owner.clone(), f.command(move_to))
        .await
        .unwrap();
    let claim = operator::run(owner.clone(), async {
        Claim::take(b.rig.clone(), vec![camera.clone(), id("focuser")], "Focus")
    })
    .await
    .unwrap();
    // Someone else can still stop the device and its claim.
    operator::run(stranger, f.command(DeviceCommand::Abort {}))
        .await
        .unwrap();
    assert_eq!(claim.ending(), capture_device::Ending::Stopped);
    drop(claim);
    operator::run(owner, async { b.rig.release_device(&key) })
        .await
        .unwrap();
    assert!(f.snapshot().reservation.is_none());
    assert_eq!(b.run("camera").unwrap().stage, paused.stage);
    b.runs.resume(&camera).unwrap();
    let done = b.until(|r| r.stage.ended()).await;
    assert_eq!(done.taken, [3]);
    b.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test]
async fn reservation_expires_and_a_late_release_cannot_take_a_new_one() {
    use capture_device::operator;
    let b = bench(false, 0, &SOON).await;
    let handle = b.rig.get("camera").unwrap();
    let check = async {
        let req = ReserveDevice {
            device: id("camera"),
            seconds: 1,
            reason: None,
        };
        for seconds in [0, 43_201] {
            refused(
                b.runs.reserve_device(ReserveDevice {
                    seconds,
                    ..req.clone()
                }),
                "12 h",
            );
        }
        let old = b.runs.reserve_device(req.clone()).unwrap();
        assert!(old.ready);
        refused(b.runs.reserve_device(req.clone()), "already");
        refused(
            b.runs.start(request(vec![step(None, 0.1, 1)], 1)),
            "Release",
        );
        tokio::time::timeout(Duration::from_secs(3), async {
            while handle.summary().reservation.is_some() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        let entries = b.rig.journal().recent(None, 60).unwrap();
        assert!(entries.iter().any(|e| {
            matches!(&e.record, JournalRecord::DeviceReleased { expired: true, id, .. } if *id == old.id)
        }));
        let current = b
            .runs
            .reserve_device(ReserveDevice {
                seconds: 120,
                ..req
            })
            .unwrap();
        refused(
            b.rig.release_device(&ReleaseDevice {
                device: id("camera"),
                id: old.id,
            }),
            "reservation",
        );
        assert_eq!(handle.summary().reservation, Some(current.clone()));
        b.rig
            .release_device(&ReleaseDevice {
                device: id("camera"),
                id: current.id,
            })
            .unwrap();
    };
    operator::run(observer("Morgan"), check).await;
    b.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test]
async fn measured_timings_use_real_exposures_moves_and_journal_ids() {
    let b = bench(true, 0, &SOON).await;
    b.command("wheel", DeviceCommand::SelectFilter { slot: 0 })
        .await;
    for slot in [1, 2, 1, 0, 1] {
        b.command("wheel", DeviceCommand::SelectFilter { slot })
            .await;
    }
    // A no-op must not lower the median. A rejected motion has no timing.
    b.command("wheel", DeviceCommand::SelectFilter { slot: 1 })
        .await;
    b.command("focuser", DeviceCommand::MoveFocuser { position: 5000 })
        .await;
    let f = b.rig.get("focuser").unwrap();
    assert!(
        f.command(DeviceCommand::MoveFocuser { position: -1 })
            .await
            .is_err()
    );
    b.runs.start(request(vec![step(None, 0.06, 5)], 1)).unwrap();
    let run = b.until(|r| r.stage.ended()).await;
    assert_eq!(run.taken, [5]);
    let report = b.rig.timings(None).unwrap();
    assert!(!report.truncated && report.earlier.is_none());
    assert!(report.setup > 0 && report.current == report.setup);
    let row = |step| report.times.iter().find(|r| r.step == step).unwrap();
    let filter = row(TimedStep::FilterChange);
    assert_eq!(filter.count, 5);
    assert!(filter.mad.is_some() && filter.p90 >= filter.median);
    assert_eq!(row(TimedStep::FocusMove).count, 1);
    assert_eq!(row(TimedStep::FocusSpeed).mad, None);
    assert!(
        (row(TimedStep::FocusSpeed).median * row(TimedStep::FocusMove).median / 1000. - 100.).abs()
            < 1e-6
    );
    let overhead = row(TimedStep::CaptureOverhead);
    assert_eq!(overhead.count, 5);
    for (i, o) in overhead.samples.iter().enumerate() {
        let download = &row(TimedStep::Readout).samples[i];
        let save = &row(TimedStep::Save).samples[i];
        assert_eq!(download.seq, save.seq);
        assert!((download.value + save.value - o.value).abs() < 1e-6);
        let event = b
            .rig
            .journal()
            .recent(Some(o.seq + 1), 1)
            .unwrap()
            .pop()
            .unwrap();
        assert!(
            matches!(event.record,JournalRecord::CommandFinished{issued,outcome:Outcome::Done,..} if Some(issued)==o.issued)
        );
    }
    let times = report
        .step_times
        .iter()
        .find(|t| t.camera == id("camera"))
        .unwrap();
    assert_eq!(times.capture_overhead_ms, Some(overhead.p90.ceil() as u64));
    assert_eq!(times.filter_ms, Some(filter.p90.ceil() as u64));
    assert_eq!(times.center_ms, None);
    assert!(report.step_times.iter().all(|t| t.camera != id("other")));
    b.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test]
async fn backlash_holds_a_paused_run_and_does_not_consume_the_queue() {
    let b = bench(true, 0, &SOON).await;
    let id = id("camera");
    let survey = || {
        b.runs.measure_backlash(BacklashRequest {
            request: sweep(),
            pairs: 2,
            firmware: None,
        })
    };
    b.runs.start(request(vec![step(None, 0.35, 3)], 1)).unwrap();
    refused(survey(), "Pause");
    b.runs.pause(&id).unwrap();
    let before = b.paused().await.0.taken;
    b.runs.queue_focus(sweep()).unwrap();
    survey().unwrap();
    refused(b.runs.resume(&id), "focus test");
    refused(b.runs.step(&id), "focus test");
    assert!(b.focus.cancel());
    tokio::time::timeout(Duration::from_secs(5), async {
        while !b.focus.latest().unwrap().stage.ended() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let after = b.run("camera").unwrap();
    assert_eq!(after.taken, before);
    assert_eq!(after.focus_next, Some(sweep()));
    b.runs.remove_focus(&id).unwrap();
    b.runs.resume(&id).unwrap();
    let done = b.until(|r| r.stage.ended()).await;
    assert_eq!(done.taken, [3]);
    b.rig.shutdown(Duration::from_secs(5));
}

fn routine(name: &str, hooks: Vec<RoutineHook>, steps: Vec<RoutineStep>) -> Routine {
    Routine {
        name: name.into(),
        camera: id("camera"),
        hooks,
        steps,
    }
}
fn book(routines: Vec<Routine>) -> RoutineBook {
    RoutineBook {
        revision: 0,
        routines,
    }
}
fn invoke(name: &str) -> InvokeRoutine {
    InvokeRoutine {
        revision: 1,
        name: name.into(),
    }
}

async fn routine_done(runs: &ExposureRuns, id: &str) -> RoutineRun {
    tokio::time::timeout(Duration::from_secs(12), async {
        loop {
            let state = runs.routines().unwrap();
            if let Some(done) = state
                .recent
                .into_iter()
                .chain(state.interrupted)
                .find(|r| r.id == id)
            {
                return done;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn routine_validation_and_manual_invocation_are_revision_checked() {
    use RoutineStep::*;
    let b = bench(false, 0, &SOON).await;
    let ready = routine(
        "Ready",
        vec![],
        vec![
            CheckDevice {
                device: id("camera"),
            },
            Snapshot {},
            Note {
                text: "Ready".into(),
            },
        ],
    );
    let saved = book(vec![ready.clone()]);
    refused(
        b.runs.check_routines(book(vec![ready.clone(), ready])),
        "Duplicate",
    );
    let invalid = |hooks: Vec<RoutineHook>, steps: Vec<RoutineStep>| {
        b.runs
            .check_routines(book(vec![routine("Wrong", hooks, steps)]))
    };
    refused(invalid(vec![], vec![]), "1–16");
    refused(invalid(vec![], vec![Snapshot {}; 17]), "1–16");
    refused(invalid(vec![], vec![Wait { seconds: 200 }; 2]), "total");
    refused(
        invalid(vec![RoutineHook::Unsafe], vec![Wait { seconds: 3 }]),
        "Safety",
    );
    refused(
        invalid(
            vec![RoutineHook::SessionEnd],
            vec![Autofocus { request: sweep() }],
        ),
        "Focus",
    );
    refused(
        invalid(
            vec![],
            vec![CheckDevice {
                device: id("missing"),
            }],
        ),
        "Unknown",
    );
    let preview = b.runs.check_routines(saved.clone()).unwrap();
    assert_eq!(preview.book, saved);
    assert_eq!(b.runs.routines().unwrap().book.revision, 0);
    assert_eq!(
        b.runs.save_routines(saved.clone()).unwrap().book.revision,
        1
    );
    refused(b.runs.save_routines(saved), "changed");
    refused(
        b.runs.run_routine(InvokeRoutine {
            revision: 0,
            ..invoke("Ready")
        }),
        "changed",
    );
    let started = b.runs.run_routine(invoke("Ready")).unwrap();
    let done = routine_done(&b.runs, &started.id).await;
    assert_eq!(done.stage, RoutineStage::Complete {});
    assert_eq!(done.results.len(), 3);
    assert_eq!(done.results[2].result, "Ready");
    assert!(b.files().is_empty());
    let restored = ExposureRuns::new(
        b.rig.clone(),
        b.focus.clone(),
        b.pointing.clone(),
        b.guider.clone(),
        b.safety.clone(),
    );
    let state = restored.routines().unwrap();
    assert_eq!(state.recent, [done]);
    assert_eq!(state.book.revision, 1);
    b.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test]
async fn routine_interruption_survives_restart_without_repeating_steps() {
    use RoutineStep::*;
    let b = bench(false, 0, &SOON).await;
    b.runs
        .save_routines(book(vec![routine(
            "Delay",
            vec![],
            vec![Wait { seconds: 100 }, Snapshot {}],
        )]))
        .unwrap();
    let first = b.runs.run_routine(invoke("Delay")).unwrap();
    let lights = request(vec![step(None, 0.2, 1)], 1);
    refused(b.runs.start(lights.clone()), "routine");
    refused(b.runs.cancel_routine("stale"), "finished");
    b.runs.cancel_routine(&first.id).unwrap();
    let done = routine_done(&b.runs, &first.id).await;
    assert_eq!(done.stage, RoutineStage::Cancelled {});
    let second = b.runs.run_routine(invoke("Delay")).unwrap();
    refused(b.runs.cancel_routine(&first.id), "finished");
    // Simulate the last durable event left when the process is killed.
    b.runs.cancel_routine(&second.id).unwrap();
    routine_done(&b.runs, &second.id).await;
    b.rig
        .record(JournalRecord::RoutineProgress {
            run: Box::new(second.clone()),
        })
        .unwrap();
    let restored = ExposureRuns::new(
        b.rig.clone(),
        b.focus.clone(),
        b.pointing.clone(),
        b.guider.clone(),
        b.safety.clone(),
    );
    let state = restored.routines().unwrap();
    assert!(state.active.is_empty());
    assert_eq!(state.interrupted[0].id, second.id);
    assert!(state.interrupted[0].results.is_empty());
    refused(restored.start(lights.clone()), "interrupted");
    refused(restored.acknowledge_routine(&first.id), "No such");
    restored.acknowledge_routine(&second.id).unwrap();
    restored.start(lights).unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        while !restored.latest()[0].stage.ended() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(b.files().len(), 1);
    b.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test]
async fn routine_cancel_returns_focus_and_skips_remaining_work() {
    let b = bench(true, 0, &SOON).await;
    let steps = vec![
        RoutineStep::Autofocus { request: sweep() },
        RoutineStep::Note {
            text: "Finished".into(),
        },
    ];
    b.runs
        .save_routines(book(vec![routine("Focus", vec![], steps)]))
        .unwrap();
    let r = b.runs.run_routine(invoke("Focus")).unwrap();
    tokio::time::timeout(Duration::from_secs(3), async {
        while b.focus.latest().is_none() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    b.runs.cancel_routine(&r.id).unwrap();
    let done = routine_done(&b.runs, &r.id).await;
    assert_eq!(done.stage, RoutineStage::Cancelled {});
    assert!(done.results.is_empty());
    assert_eq!(
        b.focus.latest().unwrap().stage,
        AutofocusStage::Cancelled {
            position: Some(4900)
        }
    );
    b.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test]
async fn routine_boundary_follows_the_receipt_and_resume_does_not_repeat_start() {
    use RoutineHook::*;
    let b = bench(false, 0, &SOON).await;
    let hooks = vec![SessionStart, AfterEachExposure, SessionEnd];
    b.runs
        .save_routines(book(vec![routine(
            "Log",
            hooks,
            vec![RoutineStep::Snapshot {}],
        )]))
        .unwrap();
    let camera = id("camera");
    b.start_paused(request(vec![step(None, 0.2, 3)], 1)).await;
    b.runs.step(&camera).unwrap();
    b.paused().await;
    b.runs.resume(&camera).unwrap();
    let done = b.until(|r| r.stage.ended()).await;
    assert_eq!(done.taken, [3]);
    let events = b.rig.journal().recent(None, 200).unwrap();
    let mut order = Vec::new();
    for e in events.iter().rev() {
        match &e.record {
            JournalRecord::RoutineProgress { run } if run.stage == RoutineStage::Complete {} => {
                assert_eq!(run.session_ms, Some(done.started_at_ms));
                assert_eq!(run.results.len(), 1);
                order.push(run.hook);
            }
            JournalRecord::FrameSaved { .. } => order.push(None),
            _ => (),
        }
    }
    // Step pauses before optional work, and Resume does not repeat it.
    assert_eq!(
        order,
        [
            Some(SessionStart),
            None,
            None,
            Some(AfterEachExposure),
            None,
            Some(AfterEachExposure),
            Some(SessionEnd)
        ]
    );
    assert!(b.runs.routines().unwrap().active.is_empty());
    b.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test]
async fn routine_failure_holds_the_next_frame_and_never_retries_a_saved_light() {
    let b = bench(false, 0, &SOON).await;
    b.runs
        .save_routines(book(vec![routine(
            "Track",
            vec![RoutineHook::AfterEachExposure],
            vec![
                RoutineStep::CheckTracking {},
                RoutineStep::Note {
                    text: "passed".into(),
                },
            ],
        )]))
        .unwrap();
    b.command("mount", DeviceCommand::Tracking { enabled: false })
        .await;
    b.runs.start(request(vec![step(None, 0.2, 2)], 1)).unwrap();
    let (paused, why) = b.paused().await;
    assert_eq!(paused.taken, [1]);
    assert!(why.unwrap().contains("tracking"));
    let failed = &b.runs.routines().unwrap().recent[0];
    assert!(matches!(failed.stage, RoutineStage::Failed { .. }));
    assert!(failed.results.is_empty());
    b.command("mount", DeviceCommand::Tracking { enabled: true })
        .await;
    b.runs.resume(&id("camera")).unwrap();
    let done = b.until(|r| r.stage.ended()).await;
    assert_eq!(done.taken, [2]);
    assert_eq!(b.files().len(), 2);
    b.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test]
async fn routine_duplicate_duties_are_checked_on_both_sides() {
    let b = bench(false, 0, &SOON).await;
    let focus = routine(
        "F",
        vec![RoutineHook::SessionStart],
        vec![RoutineStep::Autofocus { request: sweep() }],
    );
    let triggers = AutofocusTriggers {
        request: sweep(),
        filter: true,
        minutes: None,
        degrees: None,
        hfr_percent: None,
        thermal: None,
        hfr_limit_px: None,
    };
    b.runs.set_routine_safe_triggers(triggers.clone()).unwrap();
    refused(
        b.runs.save_routines(book(vec![focus.clone()])),
        "refocus triggers",
    );
    b.runs
        .set_routine_safe_triggers(AutofocusTriggers {
            filter: false,
            ..triggers.clone()
        })
        .unwrap();
    let mut again = focus.clone();
    again.name = "Other".into();
    refused(
        b.runs
            .save_routines(book(vec![focus.clone(), again.clone()])),
        "already",
    );
    again.hooks = vec![RoutineHook::AfterEachExposure];
    refused(
        b.runs.save_routines(book(vec![focus.clone(), again])),
        "Autofocus",
    );
    let saved = b.runs.save_routines(book(vec![focus])).unwrap();
    assert_eq!(
        saved
            .duties
            .iter()
            .find(|d| d.camera == id("camera"))
            .unwrap()
            .autofocus,
        "Routine · F"
    );
    refused(
        b.runs.set_routine_safe_triggers(triggers),
        "routine autofocus",
    );
    b.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread")]
async fn routine_safety_snapshot_waits_for_the_park_and_recovery_never_resumes() {
    let b = bench(true, 0, &SOON).await;
    let server = fake::Server::start().await;
    b.safety.begin();
    b.safety.set(server.weather(SafetyResponse::Park)).unwrap();
    tokio::time::timeout(PATIENCE, async {
        while b.safety.verdict() != (SafetyVerdict::Safe {}) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    b.runs
        .save_routines(book(vec![routine(
            "Weather",
            vec![RoutineHook::Unsafe, RoutineHook::Safe],
            vec![RoutineStep::Snapshot {}],
        )]))
        .unwrap();
    b.runs.watch_safety_hooks();
    b.start_paused(request(vec![step(None, 1., 2)], 1)).await;
    let hold = b.runs.hold_automation(false).unwrap();
    server.sky().safe = false;
    let report = async |hook| {
        tokio::time::timeout(PATIENCE, async {
            loop {
                let state = b.runs.routines().unwrap();
                if let Some(r) = state.recent.into_iter().find(|r| r.hook == Some(hook)) {
                    break r;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap()
    };
    let parked = report(RoutineHook::Unsafe).await;
    assert_eq!(parked.stage, RoutineStage::Complete {});
    assert!(parked.results[0].result.contains("Parked"), "{parked:?}");
    server.sky().safe = true;
    let safe = report(RoutineHook::Safe).await;
    assert!(safe.results[0].result.contains("Parked"));
    assert_eq!(b.runs.routines().unwrap().recent.len(), 2);
    b.runs.release_automation(hold.since_ms).unwrap();
    assert_eq!(b.paused().await.0.taken, [0]);
    b.runs.close();
    b.safety.close();
    b.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread")]
async fn routine_cools_then_dithers_without_unbudgeted_frames() {
    use RoutineHook::*;
    let b = bench(true, 0, &SOON).await;
    b.runs
        .save_routines(book(vec![
            routine(
                "Chill",
                vec![SessionStart],
                vec![RoutineStep::Cool {
                    policy: cooled(15).cooling.unwrap(),
                }],
            ),
            routine(
                "Shift",
                vec![AfterEachExposure],
                vec![RoutineStep::Dither { pixels: 2. }],
            ),
        ]))
        .unwrap();
    refused(b.runs.start(guided(2, Some(1))), "dither");
    let mut twice = guided(2, None);
    twice.cooling = cooled(10).cooling;
    refused(b.runs.start(twice), "cool");
    b.runs.start(guided(2, None)).unwrap();
    b.complete_lights(2).await;
    let state = b.runs.routines().unwrap();
    assert_eq!(state.recent.len(), 3, "{state:?}");
    assert!(
        state
            .recent
            .iter()
            .all(|r| matches!(r.stage, RoutineStage::Complete {}))
    );
    assert_eq!(
        b.rig
            .get("camera")
            .unwrap()
            .frame()
            .unwrap()
            .sensor
            .target_c,
        Some(0.)
    );
    assert_eq!(b.story().iter().filter(|&&s| s == "dithered").count(), 2);
    b.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test]
async fn routine_focus_uses_the_session_camera_before_the_first_light() {
    let b = bench(false, 0, &SOON).await;
    b.runs
        .save_routines(book(vec![routine(
            "Focus",
            vec![RoutineHook::SessionStart],
            vec![RoutineStep::Autofocus { request: sweep() }],
        )]))
        .unwrap();
    b.runs.start(request(vec![step(None, 0.2, 2)], 1)).unwrap();
    b.complete_lights(2).await;
    let state = b.runs.routines().unwrap();
    assert_eq!(state.recent.len(), 1);
    assert_eq!(state.recent[0].results[0].result, "Focused");
    assert!(matches!(
        b.focus.latest().unwrap().stage,
        AutofocusStage::Focused { .. }
    ));
    b.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test]
async fn routine_cancel_before_focus_admission_never_moves_equipment() {
    let b = bench(false, 0, &SOON).await;
    let (_stop, cancel) = tokio::sync::watch::channel(true);
    let stops = b.rig.get("camera").unwrap().stops();
    assert!(
        !b.focus
            .requested_while(sweep(), stops, cancel)
            .await
            .unwrap()
    );
    assert!(b.focus.latest().is_none());
    assert!(
        b.rig
            .journal()
            .recent(None, 100)
            .unwrap()
            .iter()
            .all(|e| !matches!(e.record, JournalRecord::CommandIssued { .. }))
    );
    b.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test(flavor = "multi_thread")]
async fn absolute_hfr_holds_a_run_without_saving_or_repeating_the_sweep() {
    let b = bench(false, 0, &SOON).await;
    let camera = id("camera");
    let settings = AutofocusTriggers {
        request: sweep(),
        filter: false,
        degrees: None,
        minutes: None,
        hfr_percent: None,
        thermal: None,
        hfr_limit_px: Some(0.1),
    };
    b.focus.set_triggers(settings.clone()).unwrap();
    b.runs
        .start(request(vec![step(Some("L"), 5., 2)], 1))
        .unwrap();
    let (held, why) = b.paused().await;
    assert!(why.as_deref().unwrap().contains("HFR"), "{why:?}");
    assert_eq!(held.taken, [0]);
    let first = b.focus.latest().unwrap().started_at_ms;
    b.runs.resume(&camera).unwrap();
    let (held, why) = b.paused().await;
    assert!(why.as_deref().unwrap().contains("HFR"), "{why:?}");
    assert_eq!(held.taken, [0]);
    assert_eq!(first, b.focus.latest().unwrap().started_at_ms);
    assert!(b.files().is_empty());
    b.focus
        .set_triggers(AutofocusTriggers {
            hfr_limit_px: Some(4.),
            ..settings
        })
        .unwrap();
    b.runs.resume(&camera).unwrap();
    let done = b.until(|r| r.stage.ended()).await;
    assert_eq!(done.taken, [2]);
    assert_eq!(done.stage, ExposureStage::Done {});
    assert_eq!(b.files().len(), 2);
    assert_eq!(first, b.focus.latest().unwrap().started_at_ms);
    b.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test]
async fn a_restart_preserves_tracking_required_by_the_run() {
    let mut b = bench(true, 0, &SOON).await;
    b.start_paused(request(vec![step(None, 0.1, 2)], 1)).await;
    b.command("mount", DeviceCommand::Tracking { enabled: false })
        .await;
    b.restart_runs();
    b.runs.resume(&id("camera")).unwrap();
    let stopped = b
        .until(|r| !matches!(r.stage, ExposureStage::Running { .. }) || r.taken[0] > 0)
        .await;
    assert_eq!(stopped.taken, [0]);
    let (_, reason) = b.paused().await;
    assert_eq!(reason.as_deref(), Some("The mount no longer tracks"));
    assert!(b.files().is_empty());
    b.command("mount", DeviceCommand::Tracking { enabled: true })
        .await;
    b.runs.resume(&id("camera")).unwrap();
    b.until(|r| r.stage.ended()).await;
    assert_eq!(b.files().len(), 2);
    b.rig.shutdown(Duration::from_secs(5));
}

#[tokio::test]
async fn a_restart_keeps_a_quiet_camera_after_a_busy_cameras_long_night() {
    let mut b = bench(false, 0, &SOON).await;
    b.start_paused(request(vec![step(None, 0.01, 4)], 1)).await;
    let quiet = b.run("camera").unwrap();
    let mut busy = quiet.clone();
    busy.request.camera = id("second");
    for i in 0..2050 {
        busy.started_at_ms += 1;
        busy.taken[0] = i % 3;
        b.rig
            .record(JournalRecord::ExposureRun {
                run: Box::new(busy.clone()),
            })
            .unwrap();
    }
    b.restart_runs();
    assert_eq!(b.run("camera").as_ref(), Some(&quiet));
    assert_eq!(b.run("second").as_ref(), Some(&busy));
    b.rig.shutdown(Duration::from_secs(5));
}
