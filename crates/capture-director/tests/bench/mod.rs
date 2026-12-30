//! A simulated rig that is paired with a stand-in for PSF Guard, whose
//! targets never set.

use crate::fake::{Goal, Guard, Said};
use capture_device::frame::now_ms;
use capture_device::images::Exposure;
use capture_device::{
    Analyst, DeviceError, Driver, DriverInfo, Frame, Images, InProcess, Interrupt, OwnerConfig,
    Rig, not_for,
};
use capture_director::{Director, Timing};
use capture_driver_sim::{Defocus, FocusLink, SimCamera, SimFilterWheel, SimFocuser};
use capture_focus::Autofocus;
use capture_guide::Guider;
use capture_imaging::ImageFolder;
use capture_pointing::{Patience, Pointing};
use capture_safety::Safety;
use capture_session::ExposureRuns;
use capture_store::Journal;
use capture_types::*;
use serde_json::Value;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Someone stays with the rig.
pub const ATTENDED: PlanStart = PlanStart { attended: true };

pub fn id(id: &str) -> DeviceId {
    DeviceId::new(id)
}

/// How far guide pulses have moved the guide camera's stars, in pixels.
type Shift = Arc<Mutex<(f64, f64)>>;

/// A mount that says it is where it was sent, at once. It takes the side of
/// the pier the meridian asks for, if it has a sidereal time.
struct Mount(
    MountState,
    Shift,
    Option<(Instant, bool)>,
    Arc<AtomicBool>,
    Arc<AtomicBool>,
);

/// How long it takes to park, or to unpark. It takes the command at once.
const PARKS: Duration = Duration::from_millis(400);

pub const MOUNT: MountState = MountState {
    model: None,
    ra_hours: 5.0,
    dec_degrees: 20.0,
    position_state: PositionState::Assumed,
    pier_side: None,
    tracking: false,
    slewing: false,
    parked: true,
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
            backend: Backend::Simulator,
        }
    }
    fn state(&mut self) -> Result<DeviceState, DeviceError> {
        if self.3.load(Ordering::SeqCst) {
            return Err(DeviceError::Lost("Unplugged".into()));
        }
        if let Some((_, parked)) = self.2.take_if(|(at, _)| at.elapsed() >= PARKS) {
            (self.0.parked, self.0.slewing) = (parked, false);
        }
        Ok(DeviceState::Mount(self.0.clone()))
    }
    fn command(&mut self, command: &DeviceCommand, _: &Interrupt) -> Result<(), DeviceError> {
        match *command {
            DeviceCommand::Slew { .. } if self.0.parked => {
                return Err(DeviceError::Rejected("It is parked".into()));
            }
            DeviceCommand::Slew {
                ra_hours,
                dec_degrees,
            } => {
                (self.0.ra_hours, self.0.dec_degrees) = (ra_hours, dec_degrees);
                if self.4.load(Ordering::SeqCst) {
                    return Ok(());
                }
                self.0.pier_side = self.0.sidereal_zero_ms.map(|zero| {
                    match capture_astro::hour_angle(ra_hours, zero, now_ms()) >= 0.0 {
                        true => PierSide::East,
                        false => PierSide::West,
                    }
                });
            }
            DeviceCommand::Tracking { enabled } => self.0.tracking = enabled,
            DeviceCommand::Park {} => {
                (self.0.slewing, self.0.tracking) = (true, false);
                self.2 = Some((Instant::now(), true));
            }
            DeviceCommand::Unpark {} => self.2 = Some((Instant::now(), false)),
            DeviceCommand::Abort {} => {}
            DeviceCommand::PulseGuide {
                direction,
                milliseconds,
            } => {
                let far = f64::from(milliseconds) * 7.5 / 4.0 / 1000.0;
                let across = far * self.0.dec_degrees.to_radians().cos();
                let mut shift = self.1.lock().unwrap();
                match direction {
                    GuideDirection::West => shift.0 += across,
                    GuideDirection::East => shift.0 -= across,
                    GuideDirection::North => shift.1 -= far,
                    GuideDirection::South => shift.1 += far,
                }
            }
            _ => return Err(not_for(DeviceClass::Mount, command)),
        }
        Ok(())
    }
}

/// Finds the camera where the mount says it is, unless there are clouds.
struct Solves(Arc<AtomicBool>, Arc<AtomicBool>);

impl Analyst for Solves {
    fn analyse(&mut self, frame: &Frame) -> Result<FrameStats, String> {
        if self.1.load(Ordering::SeqCst)
            && (frame.metadata.plan_capture_id.is_some()
                || frame.summary.image_type == ImageType::Focus)
        {
            return Ok(FrameStats::default());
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
        Ok(PlateSolution {
            ra_hours: ra / 15.0,
            dec_degrees: dec,
            scale_arcsec: 1.0,
            rotation_degrees: exposure
                .after
                .iter()
                .find_map(|d| match d.state {
                    Some(DeviceState::Rotator(r)) => Some(
                        (r.degrees
                            + if mount.pier_side == Some(PierSide::East) {
                                180.
                            } else {
                                0.
                            })
                        .rem_euclid(360.),
                    ),
                    _ => None,
                })
                .unwrap_or_default(),
            mirrored: false,
            matched_stars: 50,
            rms_arcsec: 0.5,
            mount_offset_arcsec: None,
        })
    }
}

mod storage;
pub struct Bench {
    pub disk: Arc<storage::Disk>,
    pub guard: Guard,
    pub rig: Arc<Rig>,
    pub runs: Arc<ExposureRuns>,
    pub safety: Safety,
    pub director: Director,
    /// The frames to centre with cannot be solved.
    pub clouds: Arc<AtomicBool>,
    pub guide_clouds: Arc<AtomicBool>,
    pub guide_skew: Arc<AtomicBool>,
    pub no_stars: Arc<AtomicBool>,
    #[allow(dead_code)] // stuck pier is injected by the host matrix
    pub stuck: Arc<AtomicBool>,
    pub unplugged: Arc<AtomicBool>,
    /// Where the director keeps things.
    pub data: tempfile::TempDir,
    _images: tempfile::TempDir,
}

/// The mount and the optional rotator share a simulated USB hub.
struct Motor(capture_driver_sim::SimRotator, Arc<AtomicBool>);

impl Driver for Motor {
    fn info(&self) -> DriverInfo {
        self.0.info()
    }
    fn state(&mut self) -> Result<DeviceState, DeviceError> {
        if self.1.load(Ordering::SeqCst) {
            return Err(DeviceError::Lost("Rotator unplugged".into()));
        }
        self.0.state()
    }
    fn command(
        &mut self,
        command: &DeviceCommand,
        interrupt: &Interrupt,
    ) -> Result<(), DeviceError> {
        self.0.command(command, interrupt)
    }
}

/// One failed acquisition. Centering and focus exposures pass through.
struct RetryCamera(SimCamera, bool);
impl Driver for RetryCamera {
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
        if matches!(
            command,
            DeviceCommand::Expose {
                image_type: ImageType::Light,
                save: true,
                ..
            }
        ) && std::mem::take(&mut self.1)
        {
            return Err(DeviceError::Failed("Lost first readout".into()));
        }
        self.0.command(command, interrupt)
    }
}

/// Both fields must clear the fake profile's 20° floor at every sidereal
/// hour. At 55° N the lower culmination of M101 is only about 19.3°.
pub const BENCH_LATITUDE: f64 = 60.;

/// Three frames in all, that wait for nothing.
pub fn goals() -> Vec<Goal> {
    let first = Goal {
        id: "first",
        target: "M81",
        place: (148.9, 69.0),
        angle: None,
        priority: 90,
        seconds: 0.2,
        filter: 1,
        requested: 2,
        accepted: 0,
        pending: 0,
    };
    let second = Goal {
        id: "second",
        target: "M101",
        place: (210.8, 54.3),
        priority: 10,
        filter: 2,
        requested: 1,
        ..first.clone()
    };
    vec![first, second]
}

/// A night that ends so many milliseconds from now.
pub fn until_dawn(ms: u64) -> Timing {
    Timing {
        waits: vec![Duration::from_millis(50)],
        night: Some((0, now_ms() + ms)),
        longest_step: Duration::from_millis(50),
        back: Duration::from_millis(50),
        look: Duration::from_secs(60),
    }
}

pub fn all_night() -> Timing {
    until_dawn(6 * 3_600_000)
}

/// What a plan is carried out with, when the rig guides too.
pub fn guided() -> RunGuiding {
    let settings = GuideSettings {
        scale_arcsec: Some(4.0),
        settle_seconds: 0,
        settle_within_seconds: 20,
        ..GuideSettings::new(id("guide"), GUIDE_SECONDS)
    };
    RunGuiding {
        follow_target: false,
        loss: None,
        settings,
        dither: Some(Dither {
            every: 1,
            pixels: 4.0,
        }),
    }
}

const GUIDE_SECONDS: f64 = 0.01;
/// How long a test waits for anything.
const PATIENCE: Duration = Duration::from_secs(60);

impl Bench {
    /// The rig, paired, with its plan.
    pub async fn new(timing: Timing, goals: Vec<Goal>) -> Self {
        Self::with(MOUNT, timing, goals).await
    }

    pub async fn with(mount: MountState, timing: Timing, goals: Vec<Goal>) -> Self {
        Self::session(mount, timing, goals, false).await
    }

    pub async fn session(mount: MountState, timing: Timing, goals: Vec<Goal>, focus: bool) -> Self {
        Self::build(mount, timing, goals, focus, false).await
    }

    pub async fn build(
        mount: MountState,
        timing: Timing,
        goals: Vec<Goal>,
        focus: bool,
        on_disk: bool,
    ) -> Self {
        Self::configured(mount, timing, goals, focus, on_disk, false).await
    }

    pub async fn configured(
        mount: MountState,
        timing: Timing,
        goals: Vec<Goal>,
        focus: bool,
        on_disk: bool,
        retry_camera: bool,
    ) -> Self {
        let with_rotator = goals.iter().any(|g| g.angle.is_some());
        let guard = Guard::start().await;
        {
            let mut said = guard.said();
            if retry_camera {
                for goal in &goals {
                    said.cameras
                        .insert(goal.id, serde_json::json!({"gain":87,"offset":32}));
                }
            }
            (said.goals, said.latitude) = (goals, BENCH_LATITUDE);
        }
        let images = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let disk = Arc::new(storage::Disk::new(
            ImageFolder::open(images.path(), 0).unwrap(),
        ));
        let folder: Arc<dyn Images> = disk.clone();
        let shift = Shift::default();
        let seen = shift.clone();
        let guide_clouds = Arc::new(AtomicBool::new(false));
        let obscured = guide_clouds.clone();
        let guide_skew = Arc::new(AtomicBool::new(false));
        let skew = guide_skew.clone();
        let guide = SimCamera::new(320, 240)
            .in_real_time()
            .looking_at(Box::new(move || {
                if obscured.load(Ordering::SeqCst) {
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
        let wheel = SimFilterWheel::new(["L", "R", "Ha"]).with_slot_time(Duration::from_millis(1));
        let unplugged = Arc::new(AtomicBool::new(false));
        let stuck = Arc::new(AtomicBool::new(false));
        let link = FocusLink::default();
        let camera = if focus {
            SimCamera::new(800, 600).with_focus_field().with_defocus(
                "Camera",
                Defocus {
                    link: link.clone(),
                    best: 5_000,
                    sigma_per_step: 0.01,
                },
            )
        } else {
            SimCamera::new(320, 240)
        };
        let camera = camera.with_cooler(30.).in_real_time();
        let camera: Box<dyn Driver> = if retry_camera {
            Box::new(RetryCamera(camera.with_settings(), true))
        } else {
            Box::new(camera)
        };
        let devices: [(&str, Box<dyn Driver>); 4] = [
            ("camera", camera),
            ("wheel", Box::new(wheel)),
            (
                "mount",
                Box::new(Mount(mount, shift, None, unplugged.clone(), stuck.clone())),
            ),
            ("guide", Box::new(guide)),
        ];
        let journal = if on_disk {
            Journal::open(&data.path().join("journal.sqlite")).unwrap()
        } else {
            Journal::in_memory().unwrap()
        };
        let mut rig = Rig::saving(Arc::new(journal), folder);
        let clouds = Arc::new(AtomicBool::new(false));
        let sky = clouds.clone();
        let no_stars = Arc::new(AtomicBool::new(false));
        let dark = no_stars.clone();
        rig.set_analysts(Arc::new(move || {
            Box::new(Solves(sky.clone(), dark.clone()))
        }));
        for (name, driver) in devices {
            rig.add(id(name), driver, OwnerConfig::default()).unwrap();
        }
        let mut path = vec![id("mount"), id("wheel")];
        if focus {
            let focuser =
                SimFocuser::new(4_900, 10_000, 0, link).with_step_time(Duration::from_nanos(100));
            rig.add(id("focuser"), Box::new(focuser), OwnerConfig::default())
                .unwrap();
            path.push(id("focuser"));
        }
        if with_rotator {
            let travel = RotatorTravel {
                min_degrees: 0.,
                max_degrees: 360.,
                reversed: false,
            };
            let motor = Motor(
                capture_driver_sim::SimRotator::new(travel),
                unplugged.clone(),
            );
            rig.add(id("rotator"), Box::new(motor), OwnerConfig::default())
                .unwrap();
            path.push(id("rotator"));
        }
        rig.set_light_path(id("camera"), path);
        rig.set_light_path(id("guide"), vec![id("mount")]);
        for device in rig.devices() {
            assert!(device.settled(Duration::from_secs(5)).await);
        }
        let rig = Arc::new(rig);
        let safety = Safety::new(rig.clone());
        safety.begin();
        let runs = runs(&rig, &safety);
        let director = Director::with_timing(rig.clone(), runs.clone(), timing);
        director.keep_in(data.path().into());
        director.begin();
        let address = guard.address.clone();
        let code = guard.code.clone();
        director
            .pair(DirectorPairing { address, code })
            .await
            .unwrap();
        director
            .set(DirectorSettings {
                camera: Some(id("camera")),
                center_seconds: 0.05,
                ..DirectorSettings::default()
            })
            .unwrap();
        let state = director.refresh().await.unwrap();
        assert!(state.plan.is_some(), "{state:?}");
        Self {
            guard,
            disk,
            rig,
            runs,
            safety,
            director,
            clouds,
            guide_clouds,
            guide_skew,
            no_stars,
            stuck,
            unplugged,
            data,
            _images: images,
        }
    }

    /// The daemon goes, and another one comes, with the same rig.
    pub async fn restart(&mut self, timing: Timing) {
        self.restart_with(timing, |_| {}).await;
    }

    /// Changes what is kept while the daemon is away.
    pub async fn restart_with(&mut self, timing: Timing, change: impl FnOnce(&mut Value)) {
        self.director.close();
        // what it left under way comes to its end
        tokio::time::sleep(Duration::from_millis(600)).await;
        // A real restart cannot share a still-running camera thread.
        // Under load, a light plus its durable receipt can exceed 600 ms.
        self.rig.get("camera").unwrap().idle().await;
        self.rig.storage_clear(&id("camera")).unwrap();
        let file = self.data.path().join("director.json");
        let mut kept = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        change(&mut kept);
        std::fs::write(&file, kept.to_string()).unwrap();
        self.runs = runs(&self.rig, &self.safety);
        self.director = Director::with_timing(self.rig.clone(), self.runs.clone(), timing);
        self.director.keep_in(self.data.path().into());
        self.director.begin();
    }

    pub fn run(&self) -> Option<PlanRun> {
        self.director.state().run
    }

    /// Exposing announces a plan decision. Pause or a reservation before
    /// camera admission can still prevent that light from starting.
    pub async fn light_in_progress(&self, taken: u32) -> PlanRun {
        let camera = self.rig.get("camera").unwrap();
        self.until(|r| {
            r.taken == taken
                && r.stage
                    == PlanStage::Working {
                        step: PlanStep::Exposing,
                    }
                && matches!(
                    camera.snapshot().running,
                    Some(DeviceCommand::Expose {
                        save: true,
                        image_type: ImageType::Light,
                        ..
                    })
                )
        })
        .await
    }

    /// Waits for the plan's run to be as `is` says.
    pub async fn until(&self, is: impl Fn(&PlanRun) -> bool) -> PlanRun {
        let begun = Instant::now();
        while begun.elapsed() < PATIENCE {
            if let Some(run) = self.run().filter(&is) {
                return run;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("never: {:?}\n{:#?}", self.director.state(), self.story());
    }

    /// Waits until PSF Guard was told what `is` asks for.
    pub async fn heard(&self, is: impl Fn(&Said) -> bool) {
        let begun = Instant::now();
        while begun.elapsed() < PATIENCE {
            if is(&self.guard.said()) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("never heard: {:?}", self.director.state());
    }

    /// Waits until no frame waits to be sent.
    pub async fn emptied(&self) -> FrameUploads {
        let begun = Instant::now();
        while begun.elapsed() < PATIENCE {
            let uploads = self.director.state().uploads;
            if uploads.waiting == 0 {
                return uploads;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("they still wait: {:?}", self.director.state());
    }

    /// Waits until the journal is as `is` says.
    pub async fn journaled(&self, is: impl Fn(&[JournalRecord]) -> bool) {
        let begun = Instant::now();
        while begun.elapsed() < PATIENCE {
            if is(&self.story()) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("never in the journal: {:#?}", self.story());
    }

    /// The plan's records in the journal, the oldest first.
    pub fn story(&self) -> Vec<JournalRecord> {
        let entries = self.rig.journal().recent(None, 1000).unwrap();
        let mut story: Vec<_> = entries.into_iter().map(|e| e.record).collect();
        story.reverse();
        story
    }

    pub fn mount(&self) -> MountState {
        match self.rig.get("mount").unwrap().summary().state {
            Some(DeviceState::Mount(mount)) => mount,
            other => panic!("{other:?}"),
        }
    }
}

fn runs(rig: &Arc<Rig>, safety: &Safety) -> Arc<ExposureRuns> {
    let patience = Patience {
        settle: Duration::from_millis(10),
        ..Patience::default()
    };
    let pointing = Arc::new(Pointing::with_patience(rig.clone(), patience));
    let focus = Arc::new(Autofocus::new(rig.clone()));
    let guider = Arc::new(Guider::new(rig.clone()));
    let safety = safety.clone();
    Arc::new(ExposureRuns::new(
        rig.clone(),
        focus,
        pointing,
        guider,
        safety,
    ))
}
