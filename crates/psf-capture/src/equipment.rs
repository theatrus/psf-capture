//! The rig's equipment: what is set up, and the rig made of it.
//!
//! It comes from the command line, or from [`FILE`] in the data folder,
//! which the console and agents change. A rig does not change once it is
//! made, so a new setup ends the one there is and makes another, while the
//! daemon goes on.

use anyhow::{Context, Result};
use capture_device::{Analysts, BacklashConfig, Compensated, OwnerConfig, Rig};
use capture_device::{Driver, frame::now_ms};
use capture_driver_ascom::{self as ascom, com::Com};
use capture_driver_indi::Indi;
use capture_driver_regain::{
    CameraSelection, MountAddress, MountSelection, RegainCamera, RegainFilterWheel, RegainFocuser,
    RegainMount, RegainPanel, Site, WorkerMount, Workers,
};
use capture_driver_sim::{Defocus, FocusLink, SimCamera, SimFilterWheel, SimFocuser, View};
use capture_imaging::sky::Sky;
use capture_server::Equipment;
use capture_store::Journal;
use capture_types::{
    DeviceClass, DeviceId, DeviceState, Discovery, DriverChoice, FocusDirection, FoundDriver,
    FoundEquipment, MountConnection, MountSetup, NetworkLink, PanelSetup, Setup, SetupState,
};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use tokio::sync::watch;

/// The setup's file in the data folder.
pub const FILE: &str = "setup.json";

/// The simulated focuser: travel, slack and where focus lies.
const SIM_FOCUSER_MAX: i32 = 50_000;
const SIM_FOCUSER_START: i32 = 25_000;
const SIM_FOCUSER_BACKLASH: i32 = 40;
/// Slow enough to be stopped partway, at 5 s for the whole travel.
const SIM_FOCUSER_STEP: Duration = Duration::from_micros(100);
const SIM_BEST_FOCUS: i32 = 25_300;

/// How long a regain device's commands may take, beyond an exposure's own
/// length: a download with regain's retries, or an EAF's longest move.
const CAMERA_DEADLINE: Duration = Duration::from_secs(120);
const FOCUSER_DEADLINE: Duration = Duration::from_secs(1300);
const WHEEL_DEADLINE: Duration = Duration::from_secs(90);
/// A command may wait for an attempt to connect the mount.
const MOUNT_DEADLINE: Duration = Duration::from_secs(40);

/// The id for a regain device: the plain one, or regain- in front when the
/// simulated rig already has it.
fn regain_id(rig: &Rig, id: &str) -> DeviceId {
    if rig.get(id).is_some() {
        DeviceId::new(format!("regain-{id}"))
    } else {
        DeviceId::new(id)
    }
}

/// The simulated cameras' image scales, in arcseconds for each pixel.
const SIM_GUIDE_SCALE: f64 = 4.0;
const SIM_MAIN_SCALE: f64 = 2.5;
/// How far north of where the simulated mount says the cameras point, in
/// arcseconds. A real mount is off too.
const SIM_POINTING_ERROR: f64 = 180.0;
/// How far a turn of its worm takes the mount to either side in right
/// ascension, in arcseconds, and how long the turn takes, in seconds.
const SIM_PERIODIC_ERROR: f64 = 6.0;
const SIM_WORM_PERIOD: f64 = 300.0;
/// How fast it drifts north, in arcseconds a second, as one does that is
/// not quite aligned with the pole.
const SIM_DRIFT: f64 = 0.01;

/// How far the cameras point from where the simulated mount says, in
/// arcseconds east and north, once it has run for so long. It gives guiding
/// something to correct.
fn wander(run: Duration) -> (f64, f64) {
    let seconds = run.as_secs_f64();
    let turn = std::f64::consts::TAU * seconds / SIM_WORM_PERIOD;
    (
        SIM_PERIODIC_ERROR * turn.sin(),
        SIM_POINTING_ERROR + SIM_DRIFT * seconds,
    )
}

/// A local synthetic field when there is no catalog. Project its original
/// centre into the current frame so the simulator responds to real guide
/// commands, including at RA wrap. A long slew starts a fresh field.
#[derive(Default)]
struct GuideField {
    origin: Option<((f64, f64), (f64, f64))>,
}

impl GuideField {
    fn shift(&mut self, center: (f64, f64), wander: (f64, f64)) -> (f64, f64) {
        let ((ra, dec), (east, north)) = *self.origin.get_or_insert((center, wander));
        let offset = (
            (wander.0 - east) / SIM_GUIDE_SCALE,
            (wander.1 - north) / SIM_GUIDE_SCALE,
        );
        let wcs =
            seiza::Wcs::from_center_scale_rotation(center, offset, SIM_GUIDE_SCALE, 0., false);
        if let Some((dx, dy)) = wcs.world_to_pixel(ra, dec)
            && dx.abs() < 320.
            && dy.abs() < 240.
        {
            return (dx, dy);
        }
        self.origin = Some((center, wander));
        (0., 0.)
    }
}

/// The real sky where the simulated mount points, for a simulated camera.
/// The mount wanders from `since` on.
fn sky_behind(
    rig: &Rig,
    sky: &Arc<Sky>,
    since: Instant,
    scale: f64,
    size: (u32, u32),
    rotates: bool,
) -> Option<View> {
    let mount = rig.get("mount")?.view();
    let rotator = rig.get("rotator").filter(|_| rotates).map(|r| r.view());
    let sky = sky.clone();
    Some(Box::new(move || {
        let Some(DeviceState::Mount(mount)) = mount().state else {
            return None;
        };
        let angle = match rotator.as_ref().and_then(|view| view().state) {
            Some(DeviceState::Rotator(r)) if r.travel.reversed => -r.degrees,
            Some(DeviceState::Rotator(r)) => r.degrees,
            _ => 0.,
        };
        let stars = sky.stars_at_angle(
            &mount,
            now_ms(),
            wander(since.elapsed()),
            scale,
            size,
            angle,
        );
        // a magnitude 8 star gives four million a second, enough to solve a
        // short exposure
        let flux = |magnitude: f64| 4e6 * 10_f64.powf(-0.4 * (magnitude - 8.0));
        let stars = stars.iter().map(|s| (s.x, s.y, flux(s.magnitude)));
        Some(stars.collect())
    }))
}

/// regain's workers in `folder`, or beside this program.
pub fn workers(folder: Option<&Path>, simulate: bool) -> Result<Workers> {
    match folder {
        Some(folder) => Workers::new(folder, simulate),
        None => Workers::beside_executable(simulate),
    }
}

/// How a mount is reached. What is known of its position is kept in
/// `folder`, or in the file `state`.
pub fn mount_selection(
    mount: &MountSetup,
    folder: Option<&Path>,
    state: Option<PathBuf>,
) -> Result<MountSelection> {
    let (address, baud) = match mount.connection.clone() {
        MountConnection::Serial { port, baud } => (MountAddress::Serial(port), baud),
        MountConnection::Network { address } => (MountAddress::Tcp(address), None),
        MountConnection::Driver { .. } => anyhow::bail!("Use the selected mount driver"),
        MountConnection::Simulated {} => (MountAddress::Simulation, None),
    };
    let mut selection = MountSelection {
        make: mount.make,
        address,
        baud,
        site: Site::new(mount.latitude, mount.longitude)?,
        state,
    };
    if selection.state.is_none()
        && let Some(folder) = folder
    {
        selection.state = selection.state_in(folder)?;
    }
    Ok(selection)
}

/// The watchdog uses the same bridge as the running owner.
pub fn bridge_mount(driver: &DriverChoice, site: &MountSetup) -> Result<Box<dyn Driver>> {
    Ok(match driver {
        DriverChoice::Indi { address, device } => {
            Box::new(Indi::mount(address, device, site.longitude)?)
        }
        DriverChoice::Ascom { device } => {
            Box::new(ascom::Telescope::new(Com::new(DeviceClass::Mount, device)?))
        }
        DriverChoice::Alpaca { device } => Box::new(capture_driver_alpaca::telescope(device)?),
    })
}

/// What every rig of this daemon is made with, whatever its equipment.
pub struct Parts {
    pub journal: Arc<Journal>,
    /// None saves no frames.
    pub images: Option<capture_imaging::ImageFolder>,
    /// None measures frames in this process.
    pub analysts: Option<Analysts>,
    /// Whether the simulated cameras see the real stars, from `catalogs`.
    pub sky: bool,
    pub catalogs: Option<PathBuf>,
    /// Where a camera's settings and a mount's position state are kept.
    pub folder: Option<PathBuf>,
    /// Another file for the position state.
    pub mount_state: Option<PathBuf>,
    /// Where regain-device is, if not beside this program.
    pub workers: Option<PathBuf>,
    /// The ZWO SDK's library, if not where it is looked for.
    pub sdk: Option<PathBuf>,
    /// Whether regain simulates its devices.
    pub simulate_workers: bool,
}

/// A rig, with what it was made of.
pub struct Built {
    pub rig: Rig,
    /// None if nothing in it needs any.
    pub workers: Option<Workers>,
    pub setup: Setup,
}

/// Homing and watchdog handoffs identify the driver and endpoint alike.
pub fn mount_profile(mount: &MountSetup) -> Result<Vec<u8>> {
    Ok(serde_json::to_vec(&(&mount.make, &mount.connection))?)
}

fn path(ids: &[&str]) -> Vec<DeviceId> {
    ids.iter().copied().map(DeviceId::new).collect()
}

fn config(command_deadline: Duration) -> OwnerConfig {
    OwnerConfig {
        command_deadline,
        ..OwnerConfig::default()
    }
}

fn needs_workers(setup: &Setup) -> bool {
    matches!(&setup.panel, Some(PanelSetup::Ofp2 { .. }))
        || setup
            .mount
            .as_ref()
            .is_some_and(|m| !matches!(m.connection, MountConnection::Driver { .. }))
        || [&setup.main_camera, &setup.guide_camera]
            .into_iter()
            .flatten()
            .any(|c| c.driver.is_none())
        || setup.focuser.as_ref().is_some_and(|f| f.driver.is_none())
        || setup
            .filter_wheel
            .as_ref()
            .is_some_and(|w| w.driver.is_none())
}

impl Parts {
    fn workers(&self) -> Result<Workers> {
        let workers = workers(self.workers.as_deref(), self.simulate_workers)?;
        Ok(workers.with_sdk(self.sdk.clone()))
    }

    /// A rig without any device yet.
    fn empty(&self, format: capture_types::ImageFormat) -> Rig {
        let mut rig = match &self.images {
            Some(images) => Rig::saving(
                self.journal.clone(),
                Arc::new(images.clone().with_format(format)),
            ),
            None => Rig::new(self.journal.clone()),
        };
        if let Some(analysts) = &self.analysts {
            rig.set_analysts(analysts.clone());
        }
        rig
    }

    pub fn build(&self, setup: &Setup) -> Result<Built> {
        let mut rig = self.empty(setup.image_format.unwrap_or_default());
        rig.set_focus_profile(serde_json::to_vec(&(setup, self.simulate_workers))?);
        if let Some(optics) = &setup.optics {
            rig.set_optics(DeviceId::new("main-camera"), optics.clone());
        }
        let native = needs_workers(setup);
        let workers = native.then(|| self.workers()).transpose()?;
        // the mount first: the simulated cameras look where it points
        if let Some(mount) = &setup.mount {
            rig.set_mount_profile(&mount_profile(mount)?);
            let driver: Box<dyn Driver> = match &mount.connection {
                MountConnection::Driver { driver } => bridge_mount(driver, mount)?,
                _ => Box::new(
                    WorkerMount::new(
                        workers.as_ref().context("Missing mount worker")?,
                        mount_selection(mount, self.folder.as_deref(), self.mount_state.clone())?,
                    )
                    .with_clock_floor(
                        capture_server::Checkpoints::mount_clock_floor(&self.journal)
                            .map_err(|e| {
                                tracing::error!(%e, "cannot verify clock before mount setup");
                            })
                            .ok()
                            .flatten(),
                    ),
                ),
            };
            let network = match &mount.connection {
                MountConnection::Driver { driver } => driver.network(),
                MountConnection::Network { address } => NetworkLink::Direct.for_address(address),
                _ => None,
            };
            rig.add_linked(
                DeviceId::new("mount"),
                driver,
                config(MOUNT_DEADLINE),
                network,
            )?;
        }
        if let Some(rotator) = &setup.rotator {
            let driver: Box<dyn Driver> = match (&rotator.alpaca, &rotator.ascom) {
                (None, None) if setup.simulate => {
                    Box::new(capture_driver_sim::SimRotator::new(rotator.travel))
                }
                (None, Some(address)) if !setup.simulate => Box::new(ascom::Rotator::new(
                    Com::new(DeviceClass::Rotator, address)?,
                    rotator.travel,
                )?),
                (Some(address), None) if !setup.simulate => {
                    Box::new(capture_driver_alpaca::rotator(address, rotator.travel)?)
                }
                _ => anyhow::bail!("Check rotator connection"),
            };
            rig.add_linked(
                DeviceId::new("rotator"),
                driver,
                config(Duration::from_secs(160)),
                rotator
                    .alpaca
                    .as_ref()
                    .and_then(|a| NetworkLink::Bridge.for_address(&a.address)),
            )?;
        }
        if let Some(power) = &setup.power {
            use capture_types::PowerDriver;
            power.check(setup.simulate).map_err(anyhow::Error::msg)?;
            let outputs = power.outputs.clone();
            let network = match &power.driver {
                PowerDriver::Alpaca { device } => NetworkLink::Bridge.for_address(&device.address),
                _ => None,
            };
            let driver: Box<dyn Driver> = match &power.driver {
                PowerDriver::Simulator => Box::new(ascom::simulated_power(outputs)),
                PowerDriver::Ascom { device } => Box::new(ascom::power(
                    Com::new(DeviceClass::Switch, device)?,
                    outputs,
                )),
                PowerDriver::Alpaca { device } => {
                    Box::new(capture_driver_alpaca::power(device, outputs)?)
                }
            };
            rig.add_linked(
                DeviceId::new("power"),
                driver,
                OwnerConfig {
                    poll_interval: Duration::from_secs(2),
                    ..config(Duration::from_secs(30))
                },
                network,
            )?;
        }
        if let Some(panel) = &setup.panel {
            panel.check(setup.simulate).map_err(anyhow::Error::msg)?;
            let driver: Box<dyn Driver> = match panel {
                PanelSetup::Simulator => Box::new(RegainPanel::simulated()?),
                PanelSetup::Ofp2 { serial } => {
                    Box::new(capture_device::panel::Panel::new(RegainPanel::new(
                        workers.as_ref().context("Missing panel worker")?,
                        serial.clone(),
                    )))
                }
                PanelSetup::Alpaca { device } => Box::new(capture_driver_alpaca::panel(device)?),
                PanelSetup::Ascom { device } => Box::new(ascom::panel(Com::new(
                    DeviceClass::CoverCalibrator,
                    device,
                )?)),
            };
            let network = match panel {
                PanelSetup::Alpaca { device } => NetworkLink::Bridge.for_address(&device.address),
                _ => None,
            };
            rig.add_linked(
                DeviceId::new("panel"),
                driver,
                config(Duration::from_secs(120)),
                network,
            )?;
        }
        if setup.simulate {
            self.add_simulated(&mut rig)?;
        }
        self.add_devices(&mut rig, setup, workers.as_ref())?;
        if setup.rotator.is_some() || setup.panel.is_some() {
            let id = DeviceId::new("main-camera");
            let mut train: Vec<_> = rig.light_path(&id).iter().map(|d| d.id().clone()).collect();
            if setup.rotator.is_some() {
                train.push(DeviceId::new("rotator"));
            }
            if setup.panel.is_some() {
                train.push(DeviceId::new("panel"));
            }
            rig.set_light_path(id, train);
        }
        Ok(Built {
            rig,
            workers,
            setup: setup.clone(),
        })
    }

    /// The file that keeps what a real camera is set to.
    fn settings(&self, id: &DeviceId) -> Option<PathBuf> {
        let folder = self.folder.as_ref().filter(|_| !self.simulate_workers)?;
        Some(folder.join(format!("{id}.json")))
    }

    fn add_devices(&self, rig: &mut Rig, setup: &Setup, workers: Option<&Workers>) -> Result<()> {
        let native = || workers.context("Missing native worker");
        // the focuser and wheel take these ids below
        let behind = [
            "mount".into(),
            regain_id(rig, "focuser").0,
            regain_id(rig, "filter-wheel").0,
        ];
        for (camera, id, path) in [
            (
                &setup.main_camera,
                "main-camera",
                behind.map(DeviceId::new).to_vec(),
            ),
            (&setup.guide_camera, "guide-camera", path(&["mount"])),
        ] {
            let Some(camera) = camera else { continue };
            let id = regain_id(rig, id);
            let driver: Box<dyn Driver> = match &camera.driver {
                Some(DriverChoice::Ascom { device }) => Box::new(ascom::Camera::new(
                    camera.model.clone(),
                    Com::new(DeviceClass::Camera, device)?,
                )),
                Some(DriverChoice::Indi { address, device }) => {
                    Box::new(Indi::new(address, device, DeviceClass::Camera, vec![])?)
                }
                Some(DriverChoice::Alpaca { device }) => {
                    Box::new(capture_driver_alpaca::camera(camera.model.clone(), device)?)
                }
                None => Box::new(
                    RegainCamera::new(
                        native()?,
                        CameraSelection {
                            name: camera.model.clone(),
                            serial: camera.serial.clone(),
                            direct: camera.direct_usb,
                            settings: self.settings(&id),
                        },
                    )
                    .with_cooling_evidence(
                        capture_server::Checkpoints::cooling_window(rig.journal(), setup, &id),
                    ),
                ),
            };
            rig.set_camera_profile(
                id.clone(),
                serde_json::to_vec(&(camera, self.simulate_workers))?,
            );
            rig.set_light_path(id.clone(), path);
            rig.add_linked(
                id,
                driver,
                config(CAMERA_DEADLINE),
                camera.driver.as_ref().and_then(DriverChoice::network),
            )?;
        }
        if let Some(focuser) = &setup.focuser {
            let driver: Box<dyn Driver> = match &focuser.driver {
                Some(DriverChoice::Ascom { device }) => {
                    Box::new(ascom::Focuser::new(Com::new(DeviceClass::Focuser, device)?))
                }
                Some(DriverChoice::Indi { address, device }) => {
                    Box::new(Indi::new(address, device, DeviceClass::Focuser, vec![])?)
                }
                Some(DriverChoice::Alpaca { device }) => {
                    Box::new(capture_driver_alpaca::focuser(device)?)
                }
                None => Box::new(RegainFocuser::new(native()?, focuser.serial.clone())),
            };
            let backlash = BacklashConfig {
                approach: focuser.approach,
                overshoot: focuser.overshoot,
            };
            rig.add_linked(
                regain_id(rig, "focuser"),
                Box::new(Compensated::new(driver, backlash)),
                config(FOCUSER_DEADLINE),
                focuser.driver.as_ref().and_then(DriverChoice::network),
            )?;
        }
        if let Some(wheel) = &setup.filter_wheel {
            let driver: Box<dyn Driver> = match &wheel.driver {
                Some(DriverChoice::Ascom { device }) => Box::new(ascom::FilterWheel::new(
                    Com::new(DeviceClass::FilterWheel, device)?,
                    wheel.filters.clone(),
                )),
                Some(DriverChoice::Indi { address, device }) => Box::new(Indi::new(
                    address,
                    device,
                    DeviceClass::FilterWheel,
                    wheel.filters.clone(),
                )?),
                Some(DriverChoice::Alpaca { device }) => {
                    Box::new(capture_driver_alpaca::wheel(device, wheel.filters.clone())?)
                }
                None => Box::new(RegainFilterWheel::new(
                    native()?,
                    wheel.serial.clone(),
                    wheel.filters.clone(),
                )),
            };
            rig.add_linked(
                regain_id(rig, "filter-wheel"),
                driver,
                config(WHEEL_DEADLINE),
                wheel.driver.as_ref().and_then(DriverChoice::network),
            )?;
        }
        Ok(())
    }

    /// Adds the simulated devices, with a mount unless the rig has one.
    fn add_simulated(&self, rig: &mut Rig) -> Result<()> {
        if rig.get("mount").is_none() {
            let mount = RegainMount::simulated_ioptron(self.mount_state.clone())?;
            rig.add(
                DeviceId::new("mount"),
                Box::new(mount),
                OwnerConfig::default(),
            )?;
        }
        rig.set_light_path(DeviceId::new("guide-camera"), path(&["mount"]));
        rig.set_light_path(
            DeviceId::new("main-camera"),
            path(&["mount", "focuser", "filter-wheel"]),
        );
        let sky = self.sky.then(|| Sky::open(self.catalogs.as_deref()));
        let sky = sky.and_then(|sky| {
            sky.inspect_err(|e| tracing::info!("the simulated cameras see a made-up sky: {e}"))
                .ok()
        });
        let (sky, since) = (sky.map(Arc::new), Instant::now());
        let look = |camera: SimCamera, scale: f64, size: (u32, u32), rotates: bool| {
            let sky = sky.as_ref();
            match sky.and_then(|sky| sky_behind(rig, sky, since, scale, size, rotates)) {
                Some(view) => camera.looking_at(view),
                None => camera,
            }
        };
        let guide = match (sky.is_none(), rig.get("mount")) {
            (true, Some(mount)) if mount.info().backend == capture_types::Backend::Simulator => {
                let view = mount.view();
                let mut field = GuideField::default();
                SimCamera::default().with_field_motion(move || {
                    let Some(DeviceState::Mount(at)) = view().state else {
                        return None;
                    };
                    let (dx, dy) =
                        field.shift((at.ra_hours * 15., at.dec_degrees), wander(since.elapsed()));
                    Some((dx, dy, at.pier_side == Some(capture_types::PierSide::East)))
                })
            }
            _ => look(SimCamera::default(), SIM_GUIDE_SCALE, (640, 480), false),
        };
        let main = look(
            SimCamera::new(800, 600).with_focus_field(),
            SIM_MAIN_SCALE,
            (800, 600),
            true,
        );
        let main = match rig.get("panel") {
            Some(panel) => {
                let status = panel.view();
                main.with_flat_rate(move || match status().state {
                    Some(DeviceState::CoverCalibrator(at)) if at.lit() => {
                        29400. * f64::from(at.brightness.unwrap_or(0)) / 2048.
                    }
                    _ => 29400.,
                })
            }
            None => main,
        };
        let link = FocusLink::default();
        let defocus = Defocus {
            link: link.clone(),
            best: SIM_BEST_FOCUS,
            sigma_per_step: 0.01,
        };
        let main = main
            .with_defocus("Simulated main camera", defocus)
            .with_settings()
            .with_cooler(4.);
        let focuser = SimFocuser::new(
            SIM_FOCUSER_START,
            SIM_FOCUSER_MAX,
            SIM_FOCUSER_BACKLASH,
            link.clone(),
        );
        let backlash = BacklashConfig {
            approach: FocusDirection::Outward,
            overshoot: 100,
        };
        let focuser =
            Compensated::new(Box::new(focuser.with_step_time(SIM_FOCUSER_STEP)), backlash);
        let mut add = |id: &str, driver: Box<dyn Driver>| {
            rig.add(DeviceId::new(id), driver, OwnerConfig::default())
        };
        add("guide-camera", Box::new(guide.in_real_time()))?;
        add("main-camera", Box::new(main.in_real_time()))?;
        add("focuser", Box::new(focuser))?;
        add(
            "filter-wheel",
            Box::new(
                SimFilterWheel::default()
                    .with_focus_offsets(link, vec![0, 100, -50, 150, 200, 75, -80]),
            ),
        )?;
        Ok(())
    }
}

/// Which equipment the rig has, and where that is kept.
pub struct RigSetup {
    parts: Parts,
    /// None if the command line decides.
    file: Option<PathBuf>,
    inner: Mutex<Inner>,
    // A modal setup dialog may stay open for minutes. Keep state reads
    // available and reject competing edits immediately.
    edit: Mutex<()>,
    /// Counts the changes.
    changes: watch::Sender<u64>,
}

struct Inner {
    setup: Setup,
    problem: Option<String>,
    /// The present rig's, which let go for a search.
    workers: Option<Workers>,
}

mod profiles;

impl RigSetup {
    // Callers hold the edit lock from comparison through the atomic write.
    fn apply_setup(&self, setup: Setup) -> Result<SetupState, String> {
        setup.check()?;
        if setup.ascom_drivers().next().is_some() {
            let found = ascom::com::discover().map_err(|e| e.to_string())?;
            for (class, address) in setup.ascom_drivers() {
                if !found.iter().any(|d|d.class==class && matches!(&d.driver,DriverChoice::Ascom{device}
                    if device.bits==address.bits && device.prog_id.eq_ignore_ascii_case(&address.prog_id))) {
                    return Err(format!("Choose an installed ASCOM driver for {class:?}"));
                }
            }
        }
        if let (Some(file), mut inner) = (&self.file, self.lock())
            && (setup != inner.setup || inner.problem.is_some())
        {
            write(file, &setup).map_err(|e| format!("The setup was not kept: {e:#}"))?;
            inner.setup = setup;
            inner.problem = None;
            drop(inner);
            self.changes.send_modify(|changes| *changes += 1);
        }
        let state = self.state();
        match &state.fixed {
            Some(why) => Err(why.clone()),
            None => Ok(state),
        }
    }

    fn new(parts: Parts, file: Option<PathBuf>, setup: Setup, problem: Option<String>) -> Self {
        Self {
            parts,
            file,
            edit: Mutex::new(()),
            inner: Mutex::new(Inner {
                setup,
                problem,
                workers: None,
            }),
            changes: watch::Sender::new(0),
        }
    }

    /// The equipment on the command line, which only that changes.
    pub fn fixed(parts: Parts, setup: Setup) -> Self {
        Self::new(parts, None, setup, None)
    }

    /// The equipment kept in `file`, or none yet. A file that makes no sense
    /// is a problem to show in the console, and not one to end the daemon.
    pub fn kept_in(parts: Parts, file: PathBuf) -> Self {
        let read = match std::fs::read(&file) {
            Ok(text) => serde_json::from_slice::<Setup>(&text)
                .map_err(|e| e.to_string())
                .and_then(|setup| setup.check().map(|()| setup)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Setup::default()),
            Err(e) => Err(e.to_string()),
        };
        let (setup, problem) = match read {
            Ok(setup) => (setup, None),
            Err(e) => {
                let problem = format!("{} cannot be used: {e}", file.display());
                tracing::error!("{problem}");
                (Setup::default(), Some(problem))
            }
        };
        Self::new(parts, Some(file), setup, problem)
    }

    fn editing(&self) -> Result<MutexGuard<'_, ()>, String> {
        self.edit
            .try_lock()
            .map_err(|_| "Finish driver setup first".into())
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|p| p.into_inner())
    }

    pub fn source(&self) -> Option<PathBuf> {
        self.file.clone()
    }

    /// Makes the rig as it is set up now. If it cannot be made, that is a
    /// problem to show, with a rig of nothing; or an error, if only the
    /// command line could put it right.
    pub fn build(&self) -> Result<Built> {
        let mut inner = self.lock();
        let built = match self.parts.build(&inner.setup) {
            Ok(built) => built,
            Err(e) if self.file.is_none() => return Err(e),
            Err(e) => {
                let problem = format!("The equipment cannot be connected: {e:#}");
                tracing::error!("{problem}");
                inner.problem = Some(problem);
                Built {
                    rig: self.parts.empty(Default::default()),
                    workers: None,
                    setup: Setup::default(),
                }
            }
        };
        inner.workers = built.workers.clone();
        Ok(built)
    }

    /// Resolves once the setup has changed from now.
    pub fn changed(&self) -> impl Future<Output = ()> + Send + 'static {
        let mut changes = self.changes.subscribe();
        async move {
            // the sender lives as long as the daemon
            let _ = changes.changed().await;
        }
    }

    /// Has the cameras of a rig that is about to end cooled again by the
    /// next one, if they are in it.
    pub fn keep_cold(&self, before: &Setup, workers: Option<&Workers>) {
        let Some(workers) = workers else { return };
        for id in staying(before, &self.lock().setup) {
            if let Some(settings) = self.parts.settings(&DeviceId::new(id)) {
                workers.keep_cold(settings);
            }
        }
    }
}

/// The cameras that a changed setup leaves as they are.
fn staying(before: &Setup, now: &Setup) -> Vec<&'static str> {
    [
        (&before.main_camera, &now.main_camera, "main-camera"),
        (&before.guide_camera, &now.guide_camera, "guide-camera"),
    ]
    .into_iter()
    .filter(|(before, now, _)| before.as_ref().is_some_and(|c| c.driver.is_none()) && before == now)
    .map(|(_, _, id)| id)
    .collect()
}

/// Writes the whole file or none of it.
fn write(file: &Path, setup: &impl serde::Serialize) -> Result<()> {
    let new = file.with_extension("new");
    std::fs::write(&new, serde_json::to_vec_pretty(setup)?)?;
    std::fs::rename(&new, file).with_context(|| format!("Could not write {}", file.display()))
}

impl Equipment for RigSetup {
    fn state(&self) -> SetupState {
        let inner = self.lock();
        let fixed = "Setup locked by command line. Restart without equipment flags to edit";
        SetupState {
            ascom: cfg!(windows).then_some(true),
            setup: inner.setup.clone(),
            fixed: self.file.is_none().then(|| fixed.into()),
            problem: inner.problem.clone(),
        }
    }

    fn change(&self, setup: Setup) -> Result<SetupState, String> {
        let _editing = self.editing()?;
        self.apply_setup(setup)
    }

    fn profiles(&self) -> Result<capture_types::SetupProfiles, String> {
        self.read_profiles()
    }

    fn edit_profile(
        &self,
        edit: capture_types::ProfileEdit,
    ) -> Result<capture_types::SetupProfiles, String> {
        self.keep_profile(edit)
    }

    fn switch_profile(&self, choice: capture_types::ProfileSwitch) -> Result<SetupState, String> {
        self.activate(choice)
    }

    fn dialog(&self, request: capture_types::DriverDialog) -> Result<(), String> {
        let _editing = self.editing()?;
        if self.file.is_none() {
            return Err("Setup locked by command line".into());
        }
        if self
            .lock()
            .setup
            .ascom_drivers()
            .any(|(_, d)| d.prog_id.eq_ignore_ascii_case(&request.device.prog_id))
        {
            return Err("Remove this driver and save Setup before opening its dialog".into());
        }
        ascom::com::dialog(&request).map_err(|e| e.to_string())
    }

    fn discover(&self, request: Discovery) -> Result<Vec<FoundDriver>, String> {
        match request {
            Discovery::Ascom {} => ascom::com::discover().map_err(|e| e.to_string()),
            Discovery::Indi { address } => {
                capture_driver_indi::discover(&address).map_err(|e| e.to_string())
            }
            Discovery::Alpaca { address } => {
                capture_driver_alpaca::discover(address.as_deref()).map_err(|e| e.to_string())
            }
        }
    }

    fn search(&self) -> Result<FoundEquipment, String> {
        let workers = self.lock().workers.clone();
        let workers = workers.map_or_else(|| self.parts.workers(), Ok);
        let found = workers.and_then(|workers| capture_driver_regain::search(&workers));
        found.map_err(|e| format!("{e:#}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ImageArgs;
    use capture_types::{CameraSetup, DeviceCommand, FocuserSetup, ImageType, JournalRecord};

    #[test]
    fn guard_paths_follow_the_watchdog_connection_and_keep_legacy_files() {
        let folder = tempfile::tempdir().unwrap();
        let root = folder.path();
        let make = capture_types::MountMake::Ioptron;
        let legacy = root.join(capture_driver_regain::state_file(make));
        std::fs::write(&legacy, b"mount A").unwrap();
        let mut setup = MountSetup {
            make,
            connection: MountConnection::Network {
                address: "127.0.0.1:1983".into(),
            },
            latitude: 35.0,
            longitude: -75.0,
            stop_after_minutes: 5,
        };
        let key = |m: &MountSetup| {
            let selected = mount_selection(m, Some(root), None).unwrap();
            let path = selected.state.unwrap();
            let id = Rig::mount_fingerprint(&mount_profile(m).unwrap());
            assert!(path.file_name().unwrap().to_str().unwrap().contains(&id));
            path
        };
        let a = key(&setup);
        assert_ne!(a, legacy);
        setup.latitude = 36.0;
        assert_eq!(key(&setup), a);
        setup.connection = MountConnection::Network {
            address: "127.0.0.1:1984".into(),
        };
        assert_ne!(key(&setup), a);
        setup.connection = MountConnection::Serial {
            port: "COM6".into(),
            baud: Some(115200),
        };
        assert_ne!(key(&setup), a);
        setup.connection = MountConnection::Simulated {};
        assert!(
            mount_selection(&setup, Some(root), None)
                .unwrap()
                .state
                .is_none()
        );
        assert_eq!(std::fs::read(&legacy).unwrap(), b"mount A");
    }

    #[test]
    fn guide_field_tracks_mount_pulses_and_restarts_after_a_long_slew() {
        let mut field = GuideField::default();
        field.shift((359.999, 60.), (0., 180.));
        let (dx, dy) = field.shift((0.001, 60.), (0., 180.));
        assert!((dx - 0.9).abs() < 0.001 && dy.abs() < 0.001);
        let (dx, dy) = field.shift((359.999, 60. + 12. / 3600.), (-4., 182.));
        assert!((dx + 1.).abs() < 0.001 && (dy - 3.5).abs() < 0.001);
        assert_eq!(field.shift((180., -30.), (0., 190.)), (0., 0.));
        assert_eq!(field.shift((90., 20.), (0., 190.)), (0., 0.));
    }

    fn parts(folder: Option<&Path>) -> Parts {
        Parts {
            journal: Arc::new(Journal::in_memory().unwrap()),
            images: None,
            analysts: None,
            sky: false,
            catalogs: None,
            folder: folder.map(Into::into),
            mount_state: None,
            workers: None,
            sdk: None,
            simulate_workers: false,
        }
    }

    fn simulated() -> Setup {
        Setup {
            simulate: true,
            ..Setup::default()
        }
    }

    fn focuser() -> Setup {
        Setup {
            focuser: Some(FocuserSetup {
                driver: None,
                serial: None,
                approach: FocusDirection::Outward,
                overshoot: 0,
            }),
            ..Setup::default()
        }
    }

    #[test]
    fn the_simulated_rig_has_each_class_phase_0_needs() {
        let rig = parts(None).build(&simulated()).unwrap().rig;
        let ids: Vec<_> = rig.devices().iter().map(|d| d.id().0.clone()).collect();
        assert_eq!(
            ids,
            [
                "mount",
                "guide-camera",
                "main-camera",
                "focuser",
                "filter-wheel"
            ]
        );
        assert!(rig.shutdown(Duration::from_secs(2)).is_empty());
        let added = rig.journal().recent(None, 100).unwrap().into_iter();
        let added = added.filter(|e| matches!(e.record, JournalRecord::DeviceAdded { .. }));
        assert_eq!(added.count(), 5);
        let nothing = parts(None).build(&Setup::default()).unwrap().rig;
        assert!(nothing.devices().is_empty());
    }

    #[tokio::test]
    async fn a_saved_frame_names_the_filter_only_for_the_camera_behind_it() {
        let dir = tempfile::tempdir().unwrap();
        let args = ImageArgs {
            images: None,
            keep_free: 0,
        };
        let parts = Parts {
            images: Some(args.open(dir.path()).unwrap()),
            ..parts(None)
        };
        let rig = parts.build(&simulated()).unwrap().rig;
        for id in ["mount", "focuser", "filter-wheel"] {
            assert!(rig.get(id).unwrap().settled(Duration::from_secs(5)).await);
        }
        let expose = DeviceCommand::Expose {
            settings: None,
            seconds: 0.01,
            image_type: ImageType::Light,
            save: true,
            object: None,
        };
        let mut files = Vec::new();
        for id in ["main-camera", "guide-camera"] {
            let camera = rig.get(id).unwrap();
            camera.command(expose.clone()).await.unwrap();
            files.push(camera.frame().unwrap().summary.file.expect("a file"));
        }
        assert!(files[0].contains("_main-camera_LIGHT_L_"), "{files:?}");
        assert!(files[1].contains("_guide-camera_LIGHT_0.01s"), "{files:?}");
        for file in files {
            assert!(dir.path().join("images").join(file).exists());
        }
        rig.shutdown(Duration::from_secs(2));
    }

    #[test]
    fn a_setup_is_kept_and_what_is_wrong_is_shown() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join(FILE);
        let open = |workers: Option<PathBuf>| {
            let parts = Parts {
                workers,
                ..parts(Some(folder.path()))
            };
            RigSetup::kept_in(parts, file.clone())
        };
        let kept = open(None);
        assert!(kept.state().setup.is_empty() && kept.state().problem.is_none());
        assert_eq!(kept.change(simulated()).unwrap().setup, simulated());
        assert_eq!(*kept.changes.borrow(), 1);
        kept.change(simulated()).unwrap();
        assert_eq!(*kept.changes.borrow(), 1, "nothing changed");
        assert_eq!(kept.build().unwrap().rig.devices().len(), 5);
        assert_eq!(open(None).state().setup, simulated());

        // without the workers there is a rig of nothing, which says why
        let nowhere = open(Some(folder.path().join("nowhere")));
        nowhere.change(focuser()).unwrap();
        assert!(nowhere.build().unwrap().rig.devices().is_empty());
        let problem = nowhere.state().problem.unwrap();
        assert!(problem.contains("missing"), "{problem}");
        // and saving the same again tries again
        assert_eq!(nowhere.change(focuser()).unwrap().problem, None);
        assert_eq!(*nowhere.changes.borrow(), 2);

        std::fs::write(&file, "{\"mount\": 7}").unwrap();
        let broken = open(None);
        assert!(broken.state().problem.unwrap().contains(FILE));
        assert!(broken.build().unwrap().rig.devices().is_empty());
        assert_eq!(broken.change(Setup::default()).unwrap().problem, None);
        assert!(open(None).state().problem.is_none());
    }

    fn edit(
        revision: u32,
        name: &str,
        action: capture_types::ProfileAction,
    ) -> capture_types::ProfileEdit {
        capture_types::ProfileEdit {
            revision,
            name: name.into(),
            action,
        }
    }

    #[test]
    fn named_setups_are_durable_and_switch_only_after_the_reviewed_comparison() {
        use capture_types::{Optics, ProfileAction::*, ProfileSwitch};
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join(FILE);
        let open = || RigSetup::kept_in(parts(Some(folder.path())), file.clone());
        let rig = open();
        let field = Setup {
            optics: Some(Optics {
                telescope: Some("Field scope".into()),
                focal_length_mm: Some(580.),
                ..Default::default()
            }),
            ..simulated()
        };
        let saved = rig
            .edit_profile(edit(
                0,
                "Night",
                Create {
                    setup: field.clone(),
                },
            ))
            .unwrap();
        assert_eq!(*rig.changes.borrow(), 0);
        assert!(!file.exists());
        let rig = open();
        assert_eq!(rig.profiles().unwrap(), saved);
        assert!(
            rig.edit_profile(edit(1, "night", Create { setup: simulated() }))
                .is_err()
        );
        assert!(rig.edit_profile(edit(0, "Night", Remove {})).is_err());
        assert!(
            rig.edit_profile(edit(
                1,
                "Night",
                Update {
                    setup: Setup {
                        simulate: true,
                        ..focuser()
                    }
                }
            ))
            .is_err()
        );
        let mut choice = ProfileSwitch {
            revision: 1,
            name: "Night".into(),
            current: Setup::default(),
            saved: field.clone(),
        };
        let choose = |saved, current| {
            rig.switch_profile(ProfileSwitch {
                saved,
                current,
                ..choice.clone()
            })
        };
        assert!(choose(simulated(), Setup::default()).is_err());
        assert!(choose(field.clone(), simulated()).is_err());
        assert!(rig.state().setup.is_empty());
        assert_eq!(rig.switch_profile(choice.clone()).unwrap().setup, field);
        assert_eq!(open().state().setup, field);
        assert_eq!(*rig.changes.borrow(), 1);
        choice.current = field.clone();
        rig.edit_profile(edit(1, "Night", Update { setup: simulated() }))
            .unwrap();
        assert!(rig.switch_profile(choice).is_err());
        let left = rig.edit_profile(edit(2, "Night", Remove {})).unwrap();
        assert!(left.profiles.is_empty());
        assert_eq!(open().profiles().unwrap(), left);
        assert_eq!(
            open().state().setup,
            field,
            "deletion leaves the active rig alone"
        );
        assert_eq!(*rig.changes.borrow(), 1);

        let bad = folder.path().join("setups.json");
        std::fs::write(&bad, "bad data").unwrap();
        assert!(
            open()
                .edit_profile(edit(0, "New", Create { setup: simulated() }))
                .is_err()
        );
        assert_eq!(std::fs::read_to_string(bad).unwrap(), "bad data");
        assert_eq!(open().state().setup, field);
    }

    #[test]
    fn a_failed_setup_switch_leaves_the_equipment_and_file_in_place() {
        use capture_types::{ProfileAction::*, ProfileSwitch};
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join(FILE);
        let rig = RigSetup::kept_in(
            Parts {
                workers: Some(folder.path().join("missing")),
                ..parts(None)
            },
            file.clone(),
        );
        rig.change(simulated()).unwrap();
        let original = std::fs::read(&file).unwrap();
        let attempt = |revision: u32, name: &str, target: Setup| {
            let book = rig
                .edit_profile(edit(
                    revision,
                    name,
                    Create {
                        setup: target.clone(),
                    },
                ))
                .unwrap();
            let err = rig
                .switch_profile(ProfileSwitch {
                    revision: book.revision,
                    name: name.into(),
                    saved: target,
                    current: simulated(),
                })
                .unwrap_err();
            assert_eq!(std::fs::read(&file).unwrap(), original);
            assert_eq!(rig.state().setup, simulated());
            assert_eq!(*rig.changes.borrow(), 1);
            err
        };
        assert!(attempt(0, "Offline", focuser()).contains("regain"));
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let reply = std::thread::spawn(move || {
            use std::io::{Read, Write};
            let (mut socket, _) = listener.accept().unwrap();
            let mut req = [0; 4096];
            let n = socket.read(&mut req).unwrap();
            assert!(
                String::from_utf8_lossy(&req[..n])
                    .to_lowercase()
                    .starts_with("get /management/v1/configureddevices")
            );
            let empty = r#"{"Value":[],"ErrorNumber":0,"ErrorMessage":""}"#;
            write!(socket, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{empty}",empty.len()).unwrap();
        });
        let camera = Setup {
            main_camera: Some(CameraSetup {
                model: "Absent".into(),
                serial: None,
                direct_usb: false,
                driver: Some(DriverChoice::Alpaca {
                    device: capture_types::AlpacaAddress { address, number: 5 },
                }),
            }),
            ..Setup::default()
        };
        let why = attempt(1, "Observatory", camera);
        reply.join().unwrap();
        assert!(why.contains("Camera unavailable"), "{why}");

        std::fs::create_dir(file.with_extension("new")).unwrap();
        assert!(attempt(2, "Disconnected", Setup::default()).contains("not kept"));
        let fixed = RigSetup::fixed(parts(None), simulated());
        assert!(
            fixed
                .edit_profile(edit(0, "Test", Create { setup: simulated() }))
                .is_err()
        );
    }

    #[test]
    fn only_the_cameras_that_stay_are_kept_cold() {
        let camera = |model: &str| {
            Some(CameraSetup {
                driver: None,
                model: model.into(),
                serial: None,
                direct_usb: false,
            })
        };
        let before = Setup {
            main_camera: camera("A"),
            guide_camera: camera("B"),
            ..focuser()
        };
        let fewer = Setup {
            focuser: None,
            ..before.clone()
        };
        assert_eq!(staying(&before, &fewer), ["main-camera", "guide-camera"]);
        let other = Setup {
            main_camera: camera("C"),
            ..before.clone()
        };
        assert_eq!(staying(&before, &other), ["guide-camera"]);
        assert!(staying(&before, &simulated()).is_empty());
    }

    #[test]
    fn the_command_line_has_the_last_word() {
        let workers = Some(std::env::temp_dir().join("psf-capture-no-workers-here"));
        let parts = Parts {
            workers,
            ..parts(None)
        };
        let fixed = RigSetup::fixed(parts, focuser());
        assert!(fixed.state().fixed.is_some());
        let refused = fixed.change(simulated()).unwrap_err();
        assert!(refused.contains("command line"), "{refused}");
        assert_eq!(fixed.state().setup, focuser());
        let Err(error) = fixed.build() else {
            panic!("a rig without its worker")
        };
        assert!(format!("{error:#}").contains("missing"), "{error:#}");
    }
}
