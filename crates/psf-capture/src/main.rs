//! `psf-capture`: the daemon and its subcommands.

mod bridge;

use anyhow::{Context, Result, bail};
use capture_device::{
    Analysts, BacklashConfig, Compensated, Images, OwnerConfig, Rig, frame::now_ms,
};
use capture_driver_regain::{
    CameraSelection, MountAddress, MountMake, MountSelection, RegainCamera, RegainFilterWheel,
    RegainFocuser, RegainMount, Site, WorkerMount, Workers,
};
use capture_driver_sim::{Defocus, FocusLink, SimCamera, SimFilterWheel, SimFocuser, View};
use capture_imaging::ImageFolder;
use capture_imaging::sky::Sky;
use capture_imaging::worker::{self, Worker};
use capture_server::AppState;
use capture_server::access::{Access, reach};
use capture_server::accounts::{self, Account, Accounts};
use capture_server::log::Log;
use capture_store::Journal;
use capture_types::{DeviceId, DeviceState, FocusDirection, JournalRecord, Role};
use clap::{Parser, Subcommand};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The address the daemon serves when given none.
const DEFAULT_LISTEN: &str = "127.0.0.1:7340";

#[derive(Parser)]
#[command(
    name = "psf-capture",
    version,
    about = "PSF Capture: runs a telescope rig"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Runs the daemon.
    Run(Box<RunArgs>),
    /// Measures and solves frames for the daemon, which starts it.
    #[command(hide = true)]
    Worker {
        #[arg(long)]
        catalogs: Option<PathBuf>,
    },
    /// Is a daemon's MCP server for a program that starts one, such as a
    /// desktop app, and passes its calls on to the daemon, here or on
    /// another computer. A program that opens MCP servers by their address
    /// does without: give it http://HOST:7340/api/mcp.
    Mcp(bridge::BridgeArgs),
    /// Lists the serial ports, to find a mount's.
    Ports,
    /// Lists the cameras, focusers, filter wheels and serial ports of this
    /// computer. Stop the daemon and other camera programs first: looking
    /// opens each camera.
    Devices {
        /// The ZWO SDK library. Defaults to the one beside the worker.
        #[arg(long, value_name = "PATH")]
        regain_sdk: Option<PathBuf>,
        /// The folder that holds regain-device. Defaults to this program's.
        #[arg(long, value_name = "DIR")]
        regain_workers: Option<PathBuf>,
        /// Lists regain's simulated devices.
        #[arg(long)]
        regain_simulate: bool,
    },
    /// Manages the accounts that may sign in, and their API tokens. A
    /// running daemon follows a change at once.
    Users {
        /// The daemon's data folder, if it was given one.
        #[arg(long, global = true)]
        data_dir: Option<PathBuf>,
        #[command(subcommand)]
        command: UsersCommand,
    },
}

#[derive(clap::Args)]
struct RunArgs {
    /// The address to serve the console and API on. Use 0.0.0.0:7340 for
    /// every device on your network, such as a phone; that needs an
    /// account first. See `psf-capture users add`.
    #[arg(long, default_value = DEFAULT_LISTEN)]
    listen: SocketAddr,
    /// Adds simulated devices: regain's simulated iOptron mount, a
    /// guide camera, and a main camera, focuser and filter wheel. The
    /// focuser's drive has backlash, and the main camera's stars blur
    /// with its focus.
    #[arg(long)]
    simulate: bool,
    /// Where the daemon keeps its journal and accounts, and guiding its
    /// calibrations and logs. Defaults to a psf-capture folder in the user's
    /// local application data.
    #[arg(long)]
    data_dir: Option<PathBuf>,
    /// Where the mount keeps its position state between runs. Defaults to
    /// a file in the data folder for a real mount, and to none for the
    /// simulated one.
    #[arg(long)]
    mount_state: Option<PathBuf>,
    #[command(flatten)]
    images: ImageArgs,
    /// The folder with Seiza's star catalog and blind index, which frames
    /// are solved with, and its object catalog, which has the targets'
    /// names. Defaults to where Seiza installs them.
    #[arg(long, value_name = "DIR")]
    catalogs: Option<PathBuf>,
    #[command(flatten)]
    mount: MountArgs,
    #[command(flatten)]
    regain: RegainArgs,
}

/// A mount through regain's own driver. With --simulate it takes the place
/// of the simulated mount, and the simulated cameras look where it points.
#[derive(clap::Args, Debug, Clone, Default)]
#[command(group = clap::ArgGroup::new("mount_at").args(["mount_port", "mount_tcp", "mount_simulate"]))]
struct MountArgs {
    /// Adds a mount by its make.
    #[arg(long, value_enum, value_name = "MAKE", requires_all = ["mount_at", "site"])]
    regain_mount: Option<Make>,
    /// The serial port it is on, such as COM4 or /dev/ttyUSB0. See
    /// `psf-capture ports`.
    #[arg(long, value_name = "PORT", requires = "regain_mount")]
    mount_port: Option<String>,
    /// The port's rate, if it is not the make's usual one: 115200 for
    /// iOptron, 9600 for the others.
    #[arg(long, value_name = "RATE", requires = "mount_port")]
    mount_baud: Option<u32>,
    /// Its address on the network, such as 192.168.1.40:8899.
    #[arg(long, value_name = "HOST:PORT", requires = "regain_mount")]
    mount_tcp: Option<String>,
    /// Takes regain's simulated mount of that make, through the same worker
    /// as a real one.
    #[arg(long, requires = "regain_mount")]
    mount_simulate: bool,
    /// Where the mount stands, in degrees, north and east positive, such as
    /// 40.7,-74. A minus sign first needs --site=-33.9,18.4.
    #[arg(long, value_name = "LAT,LON", value_parser = site, requires = "regain_mount")]
    site: Option<Site>,
}

/// The makes regain has a mount driver for.
#[derive(clap::ValueEnum, Debug, Clone, Copy)]
enum Make {
    /// AM3, AM5 and their successors.
    Zwo,
    /// The CEM, GEM and HEM mounts that speak version 3 of its language.
    Ioptron,
    /// Its motor controllers, without SynScan.
    Skywatcher,
    #[value(name = "10micron")]
    TenMicron,
}

fn site(text: &str) -> Result<Site, String> {
    let (latitude, longitude) = text.split_once(',').ok_or("a site is LAT,LON")?;
    let degrees = |text: &str| text.trim().parse().map_err(|_| "not a number of degrees");
    Site::new(degrees(latitude)?, degrees(longitude)?).map_err(|e| e.to_string())
}

/// The rig's mount.
enum RigMount {
    /// The simulated rig's own, with the file for its position state. There
    /// is none without --simulate.
    Simulated(Option<PathBuf>),
    /// One that was asked for.
    Worker(MountSelection),
}

impl MountArgs {
    /// The mount, if there is one, with its position state in `folder`
    /// unless it is kept elsewhere.
    fn selection(&self, state: Option<PathBuf>, folder: &Path) -> Option<MountSelection> {
        let make = match self.regain_mount? {
            Make::Zwo => MountMake::ZwoAm,
            Make::Ioptron => MountMake::Ioptron,
            Make::Skywatcher => MountMake::SkyWatcher,
            Make::TenMicron => MountMake::TenMicron,
        };
        let address = match (&self.mount_port, &self.mount_tcp) {
            (Some(port), _) => MountAddress::Serial(port.clone()),
            (_, Some(address)) => MountAddress::Tcp(address.clone()),
            _ => MountAddress::Simulation,
        };
        // a simulated mount starts anew each time, and must not spoil what
        // is known of a real one
        let kept = (address != MountAddress::Simulation).then(|| folder.join(make.state_file()));
        Some(MountSelection {
            make,
            address,
            baud: self.mount_baud,
            site: self.site?,
            state: state.or(kept),
        })
    }
}

#[derive(Subcommand)]
enum UsersCommand {
    /// Adds an account, and asks for its password.
    Add {
        name: String,
        #[arg(long, value_enum)]
        role: RoleName,
        #[command(flatten)]
        password: PasswordSource,
    },
    /// Lists the accounts.
    List,
    /// Changes an account's password, which signs it out everywhere and
    /// ends its tokens.
    Password {
        name: String,
        #[command(flatten)]
        password: PasswordSource,
    },
    /// Changes what an account may do.
    Role {
        name: String,
        #[arg(value_enum)]
        role: RoleName,
    },
    /// Removes an account, which signs it out everywhere.
    Remove { name: String },
    /// Manages API tokens, with which a program such as an agent does what
    /// an account may.
    Token {
        #[command(subcommand)]
        command: TokenCommand,
    },
}

#[derive(Subcommand)]
enum TokenCommand {
    /// Makes a token and shows it, this once.
    Create {
        /// The account it acts as.
        name: String,
        /// What it is for, such as "claude on my laptop".
        #[arg(long)]
        label: String,
        /// The most it may do. The account's own role, if not given.
        #[arg(long, value_enum)]
        role: Option<RoleName>,
        /// Ends it after so many days.
        #[arg(long, value_name = "N", value_parser = clap::value_parser!(u32).range(1..=3650))]
        days: Option<u32>,
    },
    /// Lists the tokens, without their secrets.
    List,
    /// Ends a token at once.
    Revoke {
        /// Its ID in the list.
        id: String,
    },
}

fn unix_seconds() -> u64 {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    now.map_or(0, |d| d.as_secs())
}

/// Returns what to print, and whether the accounts changed.
fn token(accounts: &mut Accounts, command: TokenCommand) -> Result<(String, bool)> {
    Ok(match command {
        TokenCommand::Create {
            name,
            label,
            role,
            days,
        } => {
            let ends_at = days.map(|days| unix_seconds() + u64::from(days) * 86_400);
            let (made, text) = accounts.add_token(&name, &label, role.map(Role::from), ends_at)?;
            let what = format!(
                "Token {} for {name}, {:?}. It is not shown again:",
                made.id, made.role
            );
            (format!("{what}\n{text}"), true)
        }
        TokenCommand::Revoke { id } => {
            let gone = accounts.revoke_token(&id)?;
            (format!("Revoked {id}, {}", gone.label), true)
        }
        TokenCommand::List => {
            let lines = accounts.tokens.iter().map(|t| {
                let ends = match t.ends_at {
                    None => "does not end".into(),
                    Some(at) => match at.saturating_sub(unix_seconds()).div_ceil(86_400) {
                        0 => "has ended".into(),
                        days => format!("ends in {days} days"),
                    },
                };
                format!("{}\t{}\t{:?}\t{ends}\t{}", t.id, t.account, t.role, t.label)
            });
            let list = lines.collect::<Vec<_>>().join("\n");
            (
                if list.is_empty() {
                    "No tokens".into()
                } else {
                    list
                },
                false,
            )
        }
    })
}

#[derive(clap::Args)]
struct PasswordSource {
    /// Reads the password from this file's first line instead of asking.
    #[arg(long, value_name = "PATH")]
    password_file: Option<PathBuf>,
}

impl PasswordSource {
    fn read(&self) -> Result<String> {
        if let Some(path) = &self.password_file {
            let text = std::fs::read_to_string(path)
                .with_context(|| format!("Could not read {}", path.display()))?;
            return Ok(text.lines().next().unwrap_or_default().to_owned());
        }
        let password = rpassword::prompt_password(format!(
            "Password, at least {} characters: ",
            accounts::MIN_PASSWORD
        ))
        .context("Could not ask for a password; use --password-file")?;
        if rpassword::prompt_password("The same again: ")? != password {
            bail!("The two passwords differ");
        }
        Ok(password)
    }
}

/// What an account may do; each role may do what the ones before it may.
#[derive(clap::ValueEnum, Debug, Clone, Copy)]
enum RoleName {
    /// Watch the rig.
    View,
    /// Also command its equipment.
    Operate,
    /// Also change its setup. Nothing needs this yet.
    Configure,
}

impl From<RoleName> for Role {
    fn from(name: RoleName) -> Self {
        match name {
            RoleName::View => Self::View,
            RoleName::Operate => Self::Operate,
            RoleName::Configure => Self::Configure,
        }
    }
}

fn users(folder: &Path, command: UsersCommand) -> Result<()> {
    let path = folder.join(accounts::FILE);
    let mut accounts = Accounts::load(&path)?;
    let done = match command {
        UsersCommand::List => {
            for account in &accounts.accounts {
                println!("{}\t{:?}", account.name, account.role);
            }
            if accounts.is_empty() {
                println!("No accounts in {}", path.display());
            }
            return Ok(());
        }
        UsersCommand::Add {
            name,
            role,
            password,
        } => {
            accounts.add(Account::new(&name, role.into(), &password.read()?)?)?;
            format!("Added {name}")
        }
        UsersCommand::Password { name, password } => {
            accounts.set_password(&name, &password.read()?)?;
            format!("Changed the password of {name}")
        }
        UsersCommand::Role { name, role } => {
            accounts.get_mut(&name)?.role = role.into();
            format!("Changed the role of {name}")
        }
        UsersCommand::Token { command } => {
            let (text, changed) = token(&mut accounts, command)?;
            if !changed {
                println!("{text}");
                return Ok(());
            }
            text
        }
        UsersCommand::Remove { name } => {
            accounts.remove(&name)?;
            format!("Removed {name}")
        }
    };
    accounts.save(&path)?;
    println!("{done}");
    if accounts.is_empty() {
        println!("No accounts are left, so a daemon now answers only at this computer's address");
    }
    Ok(())
}

/// Where frames are saved.
#[derive(clap::Args, Debug, Clone)]
struct ImageArgs {
    /// The folder frames are saved in, one folder a night. Defaults to
    /// images in the data folder.
    #[arg(long, value_name = "DIR")]
    images: Option<PathBuf>,
    /// How much of the images' disk to keep free, in GB. No exposure that
    /// is to be saved starts with less.
    #[arg(long, value_name = "GB", default_value_t = capture_imaging::DEFAULT_FLOOR / capture_imaging::GB)]
    keep_free: u64,
}

impl ImageArgs {
    fn open(&self, data: &Path) -> Result<ImageFolder> {
        let folder = self.images.clone().unwrap_or_else(|| data.join("images"));
        let floor = self.keep_free.saturating_mul(capture_imaging::GB);
        ImageFolder::open(folder, floor).context("Could not open the image folder")
    }
}

/// Devices through regain's camera session and accessory workers.
#[derive(clap::Args, Debug, Clone, Default)]
struct RegainArgs {
    /// Adds regain's own simulated ZWO camera, a second one as the guide
    /// camera, EAF and EFW, through the same worker as real ones.
    #[arg(long, conflicts_with_all = ["regain_camera", "regain_guide_camera", "regain_focuser", "regain_wheel"])]
    regain_simulate: bool,
    /// Adds the main camera by its model name, such as "ZWO ASI2600MM Pro".
    /// `psf-capture devices` lists the names.
    #[arg(long, value_name = "MODEL")]
    regain_camera: Option<String>,
    /// The camera's serial, to choose one of two of the same model.
    #[arg(long, value_name = "SERIAL", requires = "regain_camera")]
    regain_camera_serial: Option<String>,
    /// Uses regain's Direct USB backend for the camera, not the ZWO SDK.
    #[arg(long, requires = "regain_camera")]
    regain_direct: bool,
    /// Adds the guide camera by its model name, such as "ZWO ASI220MM Mini".
    #[arg(long, value_name = "MODEL")]
    regain_guide_camera: Option<String>,
    /// The guide camera's serial.
    #[arg(long, value_name = "SERIAL", requires = "regain_guide_camera")]
    regain_guide_camera_serial: Option<String>,
    /// Uses regain's Direct USB backend for the guide camera.
    #[arg(long, requires = "regain_guide_camera")]
    regain_guide_direct: bool,
    /// The ZWO SDK library, for both cameras. Defaults to the one beside the
    /// worker.
    #[arg(long, value_name = "PATH")]
    regain_sdk: Option<PathBuf>,
    /// Adds a ZWO EAF; give its serial when more than one is connected.
    #[arg(long, value_name = "SERIAL", num_args = 0..=1, default_missing_value = "")]
    regain_focuser: Option<String>,
    /// Adds a ZWO EFW; give its serial when more than one is connected.
    #[arg(long, value_name = "SERIAL", num_args = 0..=1, default_missing_value = "")]
    regain_wheel: Option<String>,
    /// The filters in the EFW, by slot, separated by commas.
    #[arg(long, value_name = "NAMES", value_delimiter = ',')]
    filters: Vec<String>,
    /// The way the EAF's moves end, to take up backlash.
    #[arg(long, value_enum, default_value_t = Approach::Outward)]
    focus_approach: Approach,
    /// How far past the target, in steps, a move against the approach
    /// goes before it comes back. 0 leaves backlash to the EAF's firmware.
    #[arg(long, value_name = "STEPS", default_value_t = 0)]
    focus_overshoot: u32,
    /// The folder that holds regain-device. Defaults to the daemon's own.
    #[arg(long, value_name = "DIR")]
    regain_workers: Option<PathBuf>,
}

#[derive(clap::ValueEnum, Debug, Clone, Copy, Default)]
enum Approach {
    #[default]
    Outward,
    Inward,
}

impl RegainArgs {
    fn any(&self) -> bool {
        self.regain_simulate
            || self.regain_camera.is_some()
            || self.regain_guide_camera.is_some()
            || self.regain_focuser.is_some()
            || self.regain_wheel.is_some()
    }
}

/// The serial a flag gave, if it gave one.
fn serial(flag: &Option<String>) -> Option<String> {
    flag.clone().filter(|s| !s.is_empty())
}

/// Without accounts a command could come from anyone who reaches the port,
/// so only loopback is served.
fn check_listen(listen: SocketAddr, accounts: &Accounts) -> Result<()> {
    if !listen.ip().is_loopback() && accounts.is_empty() {
        bail!(
            "{listen} can be reached from other computers, and this daemon has no accounts, so \
             anyone there could move the mount. Add one first: psf-capture users add NAME --role \
             operate"
        );
    }
    Ok(())
}

/// The simulated focuser: travel, slack and where focus lies.
const SIM_FOCUSER_MAX: i32 = 50_000;
const SIM_FOCUSER_START: i32 = 25_000;
const SIM_FOCUSER_BACKLASH: i32 = 40;
/// Slow enough to be stopped partway, at 5 s for the whole travel.
const SIM_FOCUSER_STEP: Duration = Duration::from_micros(100);
const SIM_BEST_FOCUS: i32 = 25_300;

/// How long a regain device's commands may take, beyond an exposure's own
/// length: a download with regain's retries, or an EAF's longest move.
const REGAIN_CAMERA_DEADLINE: Duration = Duration::from_secs(120);
const REGAIN_FOCUSER_DEADLINE: Duration = Duration::from_secs(1300);
const REGAIN_WHEEL_DEADLINE: Duration = Duration::from_secs(90);
/// A command may wait for an attempt to connect the mount.
const REGAIN_MOUNT_DEADLINE: Duration = Duration::from_secs(40);

/// The id for a regain device: the plain one, or regain- in front when the
/// simulated rig already has it.
fn regain_id(rig: &Rig, id: &str) -> DeviceId {
    if rig.get(id).is_some() {
        DeviceId::new(format!("regain-{id}"))
    } else {
        DeviceId::new(id)
    }
}

fn workers(dir: Option<&PathBuf>, simulate: bool) -> Result<Workers> {
    match dir {
        Some(dir) => Workers::new(dir, simulate),
        None => Workers::beside_executable(simulate),
    }
}

impl RegainArgs {
    fn workers(&self) -> Result<Workers> {
        workers(self.regain_workers.as_ref(), self.regain_simulate)
    }

    /// The main camera, then the guide camera.
    fn cameras(&self) -> Result<[Option<CameraSelection>; 2]> {
        if self.regain_simulate {
            let simulated = CameraSelection::simulated();
            return Ok([Some(simulated.clone()), Some(simulated)]);
        }
        let camera = |name: &Option<String>, serial: &Option<String>, direct| {
            name.clone().map(|name| CameraSelection {
                name,
                serial: serial.clone(),
                direct,
                sdk: self.regain_sdk.clone(),
                settings: None,
            })
        };
        let (name, serial) = (&self.regain_camera, &self.regain_camera_serial);
        let (guide, guide_serial) = (&self.regain_guide_camera, &self.regain_guide_camera_serial);
        if name.is_some() && name == guide && (serial.is_none() || guide_serial.is_none()) {
            bail!(
                "Both cameras are the same model, so give --regain-camera-serial and \
                 --regain-guide-camera-serial"
            );
        }
        if name.is_some() && name == guide && serial == guide_serial {
            bail!("The main camera and the guide camera have the same serial");
        }
        Ok([
            camera(name, serial, self.regain_direct),
            camera(guide, guide_serial, self.regain_guide_direct),
        ])
    }
}

/// Adds regain's devices. The settings of real cameras are kept in `folder`.
fn add_regain(rig: &mut Rig, args: &RegainArgs, folder: Option<&Path>) -> Result<()> {
    let simulate = args.regain_simulate;
    let workers = args.workers()?;
    // the regain focuser and wheel take these ids below
    let main_path = [
        "mount".into(),
        regain_id(rig, "focuser").0,
        regain_id(rig, "filter-wheel").0,
    ];
    let paths = [
        main_path.map(DeviceId::new).to_vec(),
        vec![DeviceId::new("mount")],
    ];
    let cameras = args
        .cameras()?
        .into_iter()
        .zip(["main-camera", "guide-camera"]);
    for ((camera, id), path) in cameras.zip(paths) {
        let Some(mut camera) = camera else { continue };
        let id = regain_id(rig, id);
        camera.settings = folder
            .filter(|_| !simulate)
            .map(|folder| folder.join(format!("{id}.json")));
        rig.set_light_path(id.clone(), path);
        rig.add(
            id,
            Box::new(RegainCamera::new(&workers, camera)),
            OwnerConfig {
                command_deadline: REGAIN_CAMERA_DEADLINE,
                ..OwnerConfig::default()
            },
        )?;
    }
    if simulate || args.regain_focuser.is_some() {
        let driver = RegainFocuser::new(&workers, serial(&args.regain_focuser));
        let id = regain_id(rig, "focuser");
        rig.add(
            id,
            Box::new(Compensated::new(
                Box::new(driver),
                BacklashConfig {
                    approach: match args.focus_approach {
                        Approach::Outward => FocusDirection::Outward,
                        Approach::Inward => FocusDirection::Inward,
                    },
                    overshoot: args.focus_overshoot,
                },
            )),
            OwnerConfig {
                command_deadline: REGAIN_FOCUSER_DEADLINE,
                ..OwnerConfig::default()
            },
        )?;
    }
    if simulate || args.regain_wheel.is_some() {
        let wheel = serial(&args.regain_wheel);
        let driver = RegainFilterWheel::new(&workers, wheel, args.filters.clone());
        let id = regain_id(rig, "filter-wheel");
        rig.add(
            id,
            Box::new(driver),
            OwnerConfig {
                command_deadline: REGAIN_WHEEL_DEADLINE,
                ..OwnerConfig::default()
            },
        )?;
    }
    Ok(())
}

/// Has each camera's frames measured and solved by a worker process of its
/// own.
fn analysts(catalogs: Option<PathBuf>) -> Result<Analysts> {
    let program = std::env::current_exe().context("Could not find this program's own file")?;
    Ok(Arc::new(move || {
        let mut arguments = vec!["worker".into()];
        if let Some(folder) = &catalogs {
            arguments.extend(["--catalogs".into(), folder.into()]);
        }
        Box::new(Worker::new(
            program.clone(),
            arguments,
            worker::Deadline::default(),
        ))
    }))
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

/// The real sky where the simulated mount points, for a simulated camera.
/// The mount wanders from `since` on.
fn sky_behind(
    rig: &Rig,
    sky: &Arc<Sky>,
    since: Instant,
    scale: f64,
    size: (u32, u32),
) -> Option<View> {
    let mount = rig.get("mount")?.view();
    let sky = sky.clone();
    Some(Box::new(move || {
        let Some(DeviceState::Mount(mount)) = mount().state else {
            return None;
        };
        let stars = sky.stars(&mount, now_ms(), wander(since.elapsed()), scale, size);
        // a magnitude 8 star gives four million a second, enough to solve a
        // short exposure
        let flux = |magnitude: f64| 4e6 * 10_f64.powf(-0.4 * (magnitude - 8.0));
        let stars = stars.iter().map(|s| (s.x, s.y, flux(s.magnitude)));
        Some(stars.collect())
    }))
}

/// The rig without regain's cameras, focuser and wheel, which
/// [`add_regain`] adds.
fn build_rig(
    journal: Arc<Journal>,
    images: Option<Arc<dyn Images>>,
    analysts: Option<Analysts>,
    simulate: bool,
    sky: Option<Sky>,
    mount: RigMount,
    regain: &RegainArgs,
) -> Result<Rig> {
    let mut rig = match images {
        Some(images) => Rig::saving(journal, images),
        None => Rig::new(journal),
    };
    if let Some(analysts) = analysts {
        rig.set_analysts(analysts);
    }
    match mount {
        RigMount::Worker(mount) => rig.add(
            DeviceId::new("mount"),
            Box::new(WorkerMount::new(&regain.workers()?, mount)),
            OwnerConfig {
                command_deadline: REGAIN_MOUNT_DEADLINE,
                ..OwnerConfig::default()
            },
        )?,
        RigMount::Simulated(state) if simulate => rig.add(
            DeviceId::new("mount"),
            Box::new(RegainMount::simulated_ioptron(state)?),
            OwnerConfig::default(),
        )?,
        RigMount::Simulated(_) => {}
    }
    if simulate {
        let path = |ids: &[&str]| ids.iter().copied().map(DeviceId::new).collect();
        rig.set_light_path(DeviceId::new("guide-camera"), path(&["mount"]));
        rig.set_light_path(
            DeviceId::new("main-camera"),
            path(&["mount", "focuser", "filter-wheel"]),
        );
        let (sky, since) = (sky.map(Arc::new), Instant::now());
        let look = |camera: SimCamera, scale: f64, size: (u32, u32)| {
            let sky = sky.as_ref();
            match sky.and_then(|sky| sky_behind(&rig, sky, since, scale, size)) {
                Some(view) => camera.looking_at(view),
                None => camera,
            }
        };
        let guide = look(SimCamera::default(), SIM_GUIDE_SCALE, (640, 480));
        let main = look(SimCamera::new(800, 600), SIM_MAIN_SCALE, (800, 600));
        rig.add(
            DeviceId::new("guide-camera"),
            Box::new(guide.in_real_time()),
            OwnerConfig::default(),
        )?;
        let link = FocusLink::default();
        rig.add(
            DeviceId::new("main-camera"),
            Box::new(
                main.with_defocus(
                    "Simulated main camera",
                    Defocus {
                        link: link.clone(),
                        best: SIM_BEST_FOCUS,
                        sigma_per_step: 0.01,
                    },
                )
                .in_real_time(),
            ),
            OwnerConfig::default(),
        )?;
        rig.add(
            DeviceId::new("focuser"),
            Box::new(Compensated::new(
                Box::new(
                    SimFocuser::new(
                        SIM_FOCUSER_START,
                        SIM_FOCUSER_MAX,
                        SIM_FOCUSER_BACKLASH,
                        link,
                    )
                    .with_step_time(SIM_FOCUSER_STEP),
                ),
                BacklashConfig {
                    approach: FocusDirection::Outward,
                    overshoot: 100,
                },
            )),
            OwnerConfig::default(),
        )?;
        rig.add(
            DeviceId::new("filter-wheel"),
            Box::new(SimFilterWheel::default()),
            OwnerConfig::default(),
        )?;
    }
    Ok(rig)
}

fn data_folder(data_dir: Option<PathBuf>) -> Result<PathBuf> {
    let dir = match data_dir {
        Some(dir) => dir,
        None => dirs::data_local_dir()
            .context("This system names no local application data folder; pass --data-dir")?
            .join("psf-capture"),
    };
    std::fs::create_dir_all(&dir)
        .with_context(|| format!("Could not create the data folder {}", dir.display()))?;
    Ok(dir)
}

fn open_journal(folder: &Path) -> Result<(PathBuf, Journal)> {
    let path = folder.join("journal.sqlite");
    let journal = Journal::open(&path)
        .with_context(|| format!("Could not open the journal {}", path.display()))?;
    Ok((path, journal))
}

async fn run(args: RunArgs, log: Log) -> Result<()> {
    let RunArgs {
        listen,
        simulate,
        data_dir,
        mount_state,
        images,
        catalogs,
        mount,
        regain,
    } = args;
    let folder = data_folder(data_dir)?;
    let mount = match mount.selection(mount_state.clone(), &folder) {
        Some(mount) => RigMount::Worker(mount),
        None => RigMount::Simulated(mount_state),
    };
    check_listen(listen, &Accounts::load(&folder.join(accounts::FILE))?)?;
    let (journal_path, journal) = open_journal(&folder)?;
    tracing::info!(journal = %journal_path.display(), "journal");
    let images = images.open(&folder)?;
    tracing::info!(folder = %images.folder().display(), "images");
    let journal = Arc::new(journal);
    journal.append(
        None,
        JournalRecord::Started {
            version: VERSION.into(),
        },
    )?;
    let sky = simulate.then(|| Sky::open(catalogs.as_deref()));
    let sky = sky.and_then(|sky| {
        sky.inspect_err(|e| tracing::info!("the simulated cameras see a made-up sky: {e}"))
            .ok()
    });
    let mut rig = build_rig(
        journal,
        Some(Arc::new(images)),
        Some(analysts(catalogs.clone())?),
        simulate,
        sky,
        mount,
        &regain,
    )?;
    if regain.any() {
        add_regain(&mut rig, &regain, Some(&folder))?;
    }
    let rig = Arc::new(rig);
    let listener = tokio::net::TcpListener::bind(listen)
        .await
        .with_context(|| format!("Could not listen on {listen}"))?;
    let address = listener.local_addr()?;
    tracing::info!(%address, devices = rig.devices().len(), "serving");
    if let Some(address) = reach(address) {
        tracing::info!(
            "On your phone, open http://{address}/. Nothing encrypts it, so use a network you trust"
        );
    }
    let state = AppState::new(rig.clone(), VERSION, Access::new(&folder, address)?)
        .with_catalogs(catalogs)
        .with_log(log)
        .with_guiding_in(folder.join("guiding"));
    capture_server::serve(listener, state, async {
        let _ = tokio::signal::ctrl_c().await;
        tracing::info!("stopping");
    })
    .await?;
    if let Err(e) = rig.record(JournalRecord::Stopping {}) {
        tracing::error!(error = %e, "journal");
    }
    let stuck = tokio::task::spawn_blocking(move || rig.shutdown(Duration::from_secs(5))).await?;
    if !stuck.is_empty() {
        tracing::warn!(?stuck, "devices did not stop in time");
    }
    Ok(())
}

fn main() -> Result<()> {
    let command = Cli::parse().command;
    let filter =
        tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into());
    let lines = tracing_subscriber::fmt::layer();
    let log = Log::default();
    let subscriber = tracing_subscriber::registry().with(filter);
    match command {
        // their replies have standard output to themselves
        Command::Worker { .. } | Command::Mcp(_) => subscriber
            .with(lines.with_ansi(false).with_writer(std::io::stderr))
            .init(),
        _ => subscriber.with(lines).with(log.clone()).init(),
    }
    match command {
        Command::Worker { catalogs } => {
            worker::serve(std::io::stdin().lock(), std::io::stdout().lock(), catalogs)
                .context("The daemon's end of the pipe failed")
        }
        Command::Run(args) => tokio::runtime::Runtime::new()?.block_on(run(*args, log)),
        Command::Mcp(args) => {
            let runtime = tokio::runtime::Runtime::new()?;
            let served = runtime.block_on(bridge::run(args));
            // a read of standard input cannot be ended, so do not wait for it
            runtime.shutdown_background();
            served
        }
        Command::Ports => {
            let ports = capture_driver_regain::serial_ports()?;
            if ports.is_empty() {
                println!("No serial ports. Is the mount switched on, and its driver installed?");
            }
            for (port, what) in ports {
                println!("{port}\t{what}");
            }
            Ok(())
        }
        Command::Devices {
            regain_sdk,
            regain_workers,
            regain_simulate,
        } => {
            let workers = workers(regain_workers.as_ref(), regain_simulate)?;
            for found in capture_driver_regain::devices(&workers, regain_sdk)? {
                println!("{}:", found.what);
                match found.devices {
                    Ok(devices) if devices.is_empty() => println!("  none"),
                    Ok(devices) => devices.iter().for_each(|device| println!("  {device}")),
                    Err(e) => println!("  not known: {e:#}"),
                }
            }
            println!("Serial ports:");
            let ports = capture_driver_regain::serial_ports()?;
            if ports.is_empty() {
                println!("  none");
            }
            for (port, what) in ports {
                println!("  {port}\t{what}");
            }
            Ok(())
        }
        Command::Users { data_dir, command } => users(&data_folder(data_dir)?, command),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use capture_types::{DeviceCommand, ImageType};

    #[test]
    fn serves_the_network_only_with_accounts() {
        let folder = tempfile::tempdir().unwrap();
        let accounts = || Accounts::load(&folder.path().join(accounts::FILE)).unwrap();
        let ok = |listen: &str| check_listen(listen.parse().unwrap(), &accounts()).is_ok();
        assert!(ok(DEFAULT_LISTEN) && ok("[::1]:7340"));
        assert!(!ok("0.0.0.0:7340") && !ok("192.168.1.20:7340"));

        let file = folder.path().join("password");
        std::fs::write(&file, "a dark clear night\n").unwrap();
        let add = |name: &str| UsersCommand::Add {
            name: name.into(),
            role: RoleName::Operate,
            password: PasswordSource {
                password_file: Some(file.clone()),
            },
        };
        users(folder.path(), add("ada")).unwrap();
        assert!(ok("0.0.0.0:7340"));
        assert!(users(folder.path(), add("ada")).is_err(), "taken");
        assert!(users(folder.path(), add("a b")).is_err(), "not a name");
        let role = UsersCommand::Role {
            name: "ada".into(),
            role: RoleName::View,
        };
        users(folder.path(), role).unwrap();
        assert_eq!(accounts().get("ada").unwrap().role, Role::View);
        let create = |days| UsersCommand::Token {
            command: TokenCommand::Create {
                name: "ada".into(),
                label: "agent".into(),
                role: Some(RoleName::Configure),
                days,
            },
        };
        users(folder.path(), create(Some(30))).unwrap();
        let made = accounts().tokens[0].clone();
        assert_eq!(made.role, Role::View, "no more than its account");
        assert!(made.ends_at.unwrap() > unix_seconds() + 29 * 86_400);
        let list = token(&mut accounts(), TokenCommand::List).unwrap().0;
        assert!(list.contains("ends in 30 days\tagent"), "{list}");
        let revoke = TokenCommand::Revoke { id: made.id };
        users(folder.path(), UsersCommand::Token { command: revoke }).unwrap();
        assert!(accounts().tokens.is_empty());

        std::fs::write(&file, "too short\n").unwrap();
        assert!(users(folder.path(), add("bob")).is_err());
        users(folder.path(), UsersCommand::Remove { name: "ada".into() }).unwrap();
        assert!(!ok("0.0.0.0:7340"));
    }

    fn memory() -> Arc<Journal> {
        Arc::new(Journal::in_memory().unwrap())
    }

    #[test]
    fn the_simulated_rig_has_each_class_phase_0_needs() {
        let rig = build_rig(
            memory(),
            None,
            None,
            true,
            None,
            RigMount::Simulated(None),
            &RegainArgs::default(),
        )
        .unwrap();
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
        let added = rig
            .journal()
            .recent(None, 100)
            .unwrap()
            .into_iter()
            .filter(|e| matches!(e.record, JournalRecord::DeviceAdded { .. }))
            .count();
        assert_eq!(added, 5);
        assert!(
            build_rig(
                memory(),
                None,
                None,
                false,
                None,
                RigMount::Simulated(None),
                &RegainArgs::default()
            )
            .unwrap()
            .devices()
            .is_empty()
        );
    }

    #[tokio::test]
    async fn a_saved_frame_names_the_filter_only_for_the_camera_behind_it() {
        let dir = tempfile::tempdir().unwrap();
        let args = ImageArgs {
            images: None,
            keep_free: 0,
        };
        let images = Arc::new(args.open(dir.path()).unwrap());
        let regain = RegainArgs::default();
        let rig = build_rig(
            memory(),
            Some(images),
            None,
            true,
            None,
            RigMount::Simulated(None),
            &regain,
        )
        .unwrap();
        for id in ["mount", "focuser", "filter-wheel"] {
            assert!(rig.get(id).unwrap().settled(Duration::from_secs(5)).await);
        }
        let expose = DeviceCommand::Expose {
            seconds: 0.01,
            image_type: ImageType::Light,
            save: true,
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
    fn regain_devices_need_their_worker() {
        let regain = RegainArgs {
            regain_simulate: true,
            regain_workers: Some(std::env::temp_dir().join("psf-capture-no-workers-here")),
            ..RegainArgs::default()
        };
        let mut rig = Rig::in_memory().unwrap();
        let Err(error) = add_regain(&mut rig, &regain, None) else {
            panic!("a rig without its worker")
        };
        assert!(format!("{error:#}").contains("missing"), "{error:#}");
    }

    #[test]
    fn the_journal_goes_in_the_data_folder() {
        let dir = std::env::temp_dir().join(format!("psf-capture-main-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (path, journal) =
            open_journal(&data_folder(Some(dir.join("nested"))).unwrap()).unwrap();
        assert_eq!(path, dir.join("nested").join("journal.sqlite"));
        journal.append(None, JournalRecord::Stopping {}).unwrap();
        assert!(Path::new(&path).exists());
        drop(journal);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_command_line_parses() {
        Cli::try_parse_from(["psf-capture", "run", "--simulate"]).unwrap();
        Cli::try_parse_from(["psf-capture", "run", "--listen", "127.0.0.1:9000"]).unwrap();
        assert!(Cli::try_parse_from(["psf-capture", "run", "--listen", "nowhere"]).is_err());
        let Command::Run(args) = Cli::try_parse_from([
            "psf-capture",
            "run",
            "--regain-camera",
            "ZWO ASI2600MM Pro",
            "--regain-focuser",
            "--regain-wheel",
            "0102030405060708",
            "--filters",
            "L,R,G,B",
            "--focus-overshoot",
            "120",
        ])
        .unwrap()
        .command
        else {
            panic!("not run")
        };
        let regain = args.regain;
        assert_eq!(regain.regain_camera.as_deref(), Some("ZWO ASI2600MM Pro"));
        assert_eq!(serial(&regain.regain_focuser), None);
        assert!(regain.regain_focuser.is_some());
        assert_eq!(
            serial(&regain.regain_wheel).as_deref(),
            Some("0102030405060708")
        );
        assert_eq!(regain.filters, ["L", "R", "G", "B"]);
        assert_eq!(regain.focus_overshoot, 120);
        assert!(regain.any());
        // regain's simulators are all or nothing
        assert!(
            Cli::try_parse_from([
                "psf-capture",
                "run",
                "--regain-simulate",
                "--regain-focuser"
            ])
            .is_err()
        );
        assert!(Cli::try_parse_from(["psf-capture", "run", "--regain-direct"]).is_err());
    }

    #[test]
    fn a_mount_needs_its_address_and_its_site() {
        let parse = |more: &[&str]| {
            let args = ["psf-capture", "run", "--regain-mount"];
            Cli::try_parse_from(args.iter().chain(more))
        };
        let selection = |more: &[&str]| {
            let Command::Run(args) = parse(more).unwrap().command else {
                panic!("not run")
            };
            let folder = Path::new("data");
            args.mount.selection(args.mount_state, folder).unwrap()
        };
        let serial = selection(&["ioptron", "--mount-port", "COM4", "--site=-33.9,18.4"]);
        assert_eq!(serial.address, MountAddress::Serial("COM4".into()));
        assert_eq!(serial.site, Site::new(-33.9, 18.4).unwrap());
        let kept = serial.state.expect("a file");
        assert_eq!(kept, Path::new("data").join("mount-ioptron.json"));
        let made_up = selection(&["10micron", "--mount-simulate", "--site", "40,-75"]);
        assert_eq!(made_up.address, MountAddress::Simulation);
        assert_eq!(made_up.state, None);
        for wrong in [
            &["ioptron", "--mount-port", "COM4"][..],
            &["ioptron", "--site", "40,-75"],
            &["ioptron", "--mount-port", "COM4", "--site", "95,0"],
            &["ioptron", "--mount-port", "COM4", "--site", "40"],
            &[
                "ioptron",
                "--mount-port",
                "COM4",
                "--mount-simulate",
                "--site",
                "4,5",
            ],
            &["meade", "--mount-port", "COM4", "--site", "40,-75"],
        ] {
            assert!(parse(wrong).is_err(), "{wrong:?}");
        }
        let alone = ["psf-capture", "run", "--mount-port", "COM4"];
        assert!(Cli::try_parse_from(alone).is_err());
    }

    #[test]
    fn two_cameras_of_one_model_need_their_serials() {
        let cameras = |more: &[&str]| {
            let args = ["psf-capture", "run", "--regain-camera", "A"];
            let cli = Cli::try_parse_from(args.iter().chain(more)).unwrap();
            let Command::Run(args) = cli.command else {
                panic!("not run")
            };
            args.regain.cameras()
        };
        let [main, guide] = cameras(&["--regain-guide-camera", "B", "--regain-guide-direct"])
            .unwrap()
            .map(Option::unwrap);
        assert_eq!((main.name.as_str(), main.direct), ("A", false));
        assert_eq!((guide.name.as_str(), guide.direct), ("B", true));
        assert!(cameras(&[]).unwrap()[1].is_none());
        let same = |main: &str, guide: &str| {
            let serials = ["--regain-camera-serial", main];
            let guide = [
                "--regain-guide-camera",
                "A",
                "--regain-guide-camera-serial",
                guide,
            ];
            cameras(&[&serials[..], &guide[..]].concat())
        };
        assert!(cameras(&["--regain-guide-camera", "A"]).is_err());
        assert!(same("1", "1").is_err());
        assert!(same("1", "2").is_ok());
    }
}
