//! `psf-capture`: the daemon and its subcommands.

mod bridge;
mod earth;
mod ephemeris;
mod equipment;
mod inspect;
mod op;
mod recovery;
mod service;
mod watchdog;

use anyhow::{Context, Result, bail};
use capture_device::Analysts;
use capture_driver_regain::{CameraSelection, Site};
use capture_imaging::ImageFolder;
use capture_imaging::worker::{self, Worker};
use capture_server::AppState;
use capture_server::access::{Access, reach};
use capture_server::accounts::{self, Account, Accounts};
use capture_server::log::Log;
use capture_store::Journal;
use capture_types::{
    CameraSetup, FilterWheelSetup, FocusDirection, FocuserSetup, FoundPort, JournalRecord,
    MountConnection, MountMake, MountSetup, Role, Setup,
};
use clap::{Parser, Subcommand};
use equipment::{Built, Parts, RigSetup};
use std::fs::File;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::Notify;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;
use watchdog::Keeper;

const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The address the daemon serves when given none.
const DEFAULT_LISTEN: &str = "127.0.0.1:7340";

/// How long the devices have to stop.
const SHUTDOWN: Duration = Duration::from_secs(5);

/// The journal's file in the data folder.
const JOURNAL: &str = "journal.sqlite";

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
    /// Serve the Live relay beside PSF Guard.
    LiveRelay {
        /// PSF Guard's private base URL.
        #[arg(long)]
        guard: String,
        /// The public PSF Guard URL used by rigs and browsers.
        #[arg(long)]
        public_url: String,
        /// Loopback listener for the reverse proxy.
        #[arg(long, default_value = "127.0.0.1:7341")]
        listen: SocketAddr,
    },
    /// Measures and solves frames for the daemon, which starts it.
    #[command(hide = true)]
    Worker {
        #[arg(long)]
        catalogs: Option<PathBuf>,
    },
    /// Stops the mount if the daemon dies, which starts it.
    #[command(hide = true)]
    Watchdog(watchdog::WatchdogArgs),
    /// Is a daemon's MCP server for a program that starts one, such as a
    /// desktop app, and passes its calls on to the daemon, here or on
    /// another computer. A program that opens MCP servers by their address
    /// does without: give it http://HOST:7340/api/mcp.
    Mcp(bridge::BridgeArgs),
    /// Has the computer start the daemon by itself.
    Service {
        #[command(subcommand)]
        command: service::ServiceCommand,
    },
    /// Fetch site-specific positions from NASA/JPL Horizons.
    Ephemeris(ephemeris::Args),
    /// Inspect, download or import the rig's Earth orientation bulletin.
    Earth(earth::Args),
    /// Record an active local PHD2 session without issuing guide commands.
    RecordGuide {
        /// A new output folder. The parent must exist.
        folder: PathBuf,
        /// Local PHD2 event server port.
        #[arg(long, default_value_t = 4400)]
        port: u16,
        /// Number of guide steps to request, up to 1000.
        #[arg(long, default_value_t = 30)]
        frames: usize,
        /// Total recording deadline in seconds.
        #[arg(long, default_value_t = 300)]
        timeout: u64,
        /// Request full FITS frames. Supply PHD2's own local image directory.
        #[arg(long)]
        full_dir: Option<PathBuf>,
    },
    /// Measure recorded PHD2 guide stars offline. Prints JSON.
    ReplayStars {
        folder: PathBuf,
        /// Maximum distance between recorded and measured centroids in pixels.
        #[arg(long, default_value_t = 0.25)]
        tolerance: f64,
        /// Exit unsuccessfully for missed frames or different positions.
        #[arg(long)]
        strict: bool,
    },
    /// Check a pointing model offline from an exported survey. Prints JSON.
    ModelCheck {
        survey: PathBuf,
        /// Omit solved field numbers from this fit only. Repeat or separate with commas.
        #[arg(long, value_delimiter = ',')]
        exclude: Vec<u8>,
        /// Include all solved fields, ignoring the exported exclusion list.
        #[arg(long, conflicts_with = "exclude")]
        all: bool,
        /// Fail if coverage, readings or validation need review.
        #[arg(long)]
        strict: bool,
    },
    /// Compare alternating Capture and PHD2 blocks from a JSON schedule.
    CompareGuide {
        schedule: PathBuf,
        /// Fail if the mean RMS difference exceeds the margin or data is incomplete.
        #[arg(long)]
        strict: bool,
    },
    /// Compare PHD2 or Capture guide logs offline. Prints JSON.
    ReplayGuide {
        /// Guide logs, one or more, in the order to compare.
        #[arg(required = true)]
        logs: Vec<PathBuf>,
        /// Maximum correction difference per step, in pixels.
        #[arg(long, default_value_t = capture_guide::replay::TOLERANCE)]
        tolerance: f64,
        /// Exit unsuccessfully for incomplete or mismatched replays.
        #[arg(long)]
        strict: bool,
    },
    /// Remeasure a saved autofocus folder or reference manifest offline.
    ReplayFocus {
        /// Folder with run.json, or the path to a JSON report.
        report: PathBuf,
        /// Fit individual stars and report the focus gradient in steps.
        #[arg(long)]
        field: bool,
        /// Maximum difference in best position (steps).
        #[arg(long, default_value_t = 2.0)]
        steps: f64,
        /// Maximum difference per frame and at best focus (pixels).
        #[arg(long, default_value_t = 0.05)]
        hfr: f64,
    },
    /// Check, start and control local sequences on a running daemon.
    Op(op::Operations),
    /// Show the running daemon, active runs and saved counts.
    Status(inspect::Query),
    /// Show restart evidence from the daemon or a local journal.
    Recovery(recovery::Inspect),
    /// Check the running rig without touching hardware.
    Doctor(inspect::Query),
    /// Check saved files and report rig details without operating equipment.
    Bench(inspect::Bench),
    /// Lists the serial ports, to find a mount's.
    Ports,
    /// Discover local devices, or read the daemon with --running.
    /// For offline discovery, stop all camera programs first. It opens each camera.
    Devices {
        /// Read the running daemon. Never open hardware.
        #[arg(long)]
        running: bool,
        #[command(flatten)]
        query: inspect::Query,
        /// The ZWO SDK library. Defaults to the one beside the worker, or
        /// else to N.I.N.A.'s.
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

/// Without any equipment here, the rig has what was set up in the console.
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
    /// Writes the log to this file instead of the terminal. It is begun anew
    /// if it is over 20 MB when the daemon starts, and the last one kept
    /// beside it.
    #[arg(long, value_name = "PATH")]
    log_file: Option<PathBuf>,
    /// Stops the daemon once this file is there, and removes it.
    #[arg(long, hide = true)]
    quit_file: Option<PathBuf>,
    /// Installed jobs must open the original journal. Manual runs may initialize one.
    #[arg(long, hide = true, requires = "data_dir")]
    service_journal: Option<String>,
    #[command(flatten)]
    images: ImageArgs,
    /// Save local frames as fits (default) or xisf. For equipment
    /// specified on the command line. Otherwise choose in Setup.
    #[arg(long, value_name = "FORMAT")]
    image_format: Option<capture_types::ImageFormat>,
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
    /// If the daemon dies and is not back after so many minutes, the mount
    /// stops tracking. A slew is stopped at once.
    #[arg(
        long,
        value_name = "MINUTES",
        default_value_t = 5,
        requires = "regain_mount"
    )]
    mount_stop_after: u32,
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
    /// Also change its equipment.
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
    /// worker, or else to N.I.N.A.'s.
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
    /// Has regain simulate the equipment that is set up in the console, to
    /// try that.
    #[arg(long, hide = true)]
    simulate_setup: bool,
}

#[derive(clap::ValueEnum, Debug, Clone, Copy, Default)]
enum Approach {
    #[default]
    Outward,
    Inward,
}

/// The serial a flag gave, if it gave one.
fn serial(flag: &str) -> Option<String> {
    Some(flag.to_owned()).filter(|s| !s.is_empty())
}

impl RunArgs {
    /// The equipment on the command line, or None if it names none.
    fn setup(&self) -> Result<Option<Setup>> {
        let (mount, regain) = (&self.mount, &self.regain);
        let camera = |model: &Option<String>, serial: &Option<String>, direct_usb| {
            model.clone().map(|model| CameraSetup {
                driver: None,
                model,
                serial: serial.clone(),
                direct_usb,
            })
        };
        let simulated = |flag: &Option<String>, instead: &str| {
            let instead = regain.regain_simulate.then(|| instead.to_owned());
            flag.clone().or(instead)
        };
        let model = CameraSelection::simulated().name;
        let main = simulated(&regain.regain_camera, &model);
        let guide = simulated(&regain.regain_guide_camera, &model);
        let real = Setup {
            image_format: None,
            simulate: false,
            optics: None,
            clearance: None,
            rotator: None,
            panel: None,
            power: None,
            mount: mount.setup(),
            main_camera: camera(&main, &regain.regain_camera_serial, regain.regain_direct),
            guide_camera: camera(
                &guide,
                &regain.regain_guide_camera_serial,
                regain.regain_guide_direct,
            ),
            focuser: simulated(&regain.regain_focuser, "").map(|flag| FocuserSetup {
                driver: None,
                serial: serial(&flag),
                approach: match regain.focus_approach {
                    Approach::Outward => FocusDirection::Outward,
                    Approach::Inward => FocusDirection::Inward,
                },
                overshoot: regain.focus_overshoot,
            }),
            filter_wheel: simulated(&regain.regain_wheel, "").map(|flag| FilterWheelSetup {
                driver: None,
                serial: serial(&flag),
                filters: regain.filters.clone(),
            }),
        };
        // regain's two simulated cameras are the same
        if !regain.regain_simulate {
            real.check().map_err(anyhow::Error::msg)?;
        }
        let mut setup = Setup {
            simulate: self.simulate,
            ..real
        };
        if setup.is_empty() {
            anyhow::ensure!(
                self.image_format.is_none(),
                "Choose the image format in Setup or specify command-line equipment"
            );
            return Ok(None);
        }
        setup.image_format = self.image_format;
        Ok(Some(setup))
    }
}

impl MountArgs {
    fn setup(&self) -> Option<MountSetup> {
        let make = match self.regain_mount? {
            Make::Zwo => MountMake::Zwo,
            Make::Ioptron => MountMake::Ioptron,
            Make::Skywatcher => MountMake::Skywatcher,
            Make::TenMicron => MountMake::TenMicron,
        };
        let connection = match (&self.mount_port, &self.mount_tcp) {
            (Some(port), _) => MountConnection::Serial {
                port: port.clone(),
                baud: self.mount_baud,
            },
            (_, Some(address)) => MountConnection::Network {
                address: address.clone(),
            },
            _ => MountConnection::Simulated {},
        };
        let site = self.site?;
        Some(MountSetup {
            make,
            connection,
            latitude: site.latitude,
            longitude: site.longitude,
            stop_after_minutes: self.mount_stop_after,
        })
    }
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

fn data_location(data_dir: Option<PathBuf>) -> Result<PathBuf> {
    Ok(match data_dir {
        Some(dir) => dir,
        None => dirs::data_local_dir()
            .context("This system names no local application data folder; pass --data-dir")?
            .join("psf-capture"),
    })
}

fn data_folder(data_dir: Option<PathBuf>) -> Result<PathBuf> {
    let dir = data_location(data_dir)?;
    std::fs::create_dir_all(&dir)
        .with_context(|| format!("Could not create the data folder {}", dir.display()))?;
    Ok(dir)
}

fn open_journal(folder: &Path) -> Result<(PathBuf, Journal)> {
    let path = folder.join(JOURNAL);
    let journal = Journal::open(&path)
        .with_context(|| format!("Could not open the journal {}", path.display()))?;
    Ok((path, journal))
}

/// How large a log file may be when the daemon starts.
const LOG_BYTES: u64 = 20_000_000;

fn log_file(path: &Path) -> Result<File> {
    let open = || -> std::io::Result<File> {
        if let Some(folder) = path.parent() {
            std::fs::create_dir_all(folder)?;
        }
        if std::fs::metadata(path).is_ok_and(|now| now.len() > LOG_BYTES) {
            let mut last = path.as_os_str().to_owned();
            last.push(".1");
            std::fs::rename(path, last)?;
        }
        File::options().create(true).append(true).open(path)
    };
    open().with_context(|| format!("Could not open the log {}", path.display()))
}

/// Waits until the file is there.
async fn appears(file: &Path) {
    let mut looks = tokio::time::interval(Duration::from_secs(1));
    loop {
        looks.tick().await;
        if file.exists() {
            return;
        }
    }
}

/// Waits until someone or the system stops the daemon.
async fn told_to_stop() {
    #[cfg(windows)]
    {
        use tokio::signal::windows::{ctrl_break, ctrl_close, ctrl_shutdown};
        // the terminal's window closing gives a program a few seconds
        if let (Ok(mut broken), Ok(mut closed), Ok(mut down)) =
            (ctrl_break(), ctrl_close(), ctrl_shutdown())
        {
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {}
                _ = broken.recv() => {}
                _ = closed.recv() => {}
                _ = down.recv() => {}
            }
            return;
        }
    }
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        if let Ok(mut ended) = signal(SignalKind::terminate()) {
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {}
                _ = ended.recv() => {}
            }
            return;
        }
    }
    let _ = tokio::signal::ctrl_c().await;
}

async fn run(args: RunArgs, log: Log) -> Result<()> {
    tracing::info!(version = VERSION, process = std::process::id(), "starting");
    let named = args.setup()?;
    let RunArgs {
        listen,
        data_dir,
        mount_state,
        images,
        catalogs,
        regain,
        quit_file,
        service_journal,
        ..
    } = args;
    let folder = if service_journal.is_some() {
        data_location(data_dir)?
    } else {
        data_folder(data_dir)?
    };
    check_listen(listen, &Accounts::load(&folder.join(accounts::FILE))?)?;
    let _claim = watchdog::claim(&folder)?;
    if let Err(error) = capture_astro::earth::activate(&folder) {
        tracing::warn!(%error, "check Earth orientation data, using UTC");
    }
    if let Some(file) = &quit_file {
        // it was for the last daemon
        let _ = std::fs::remove_file(file);
    }
    let (journal_path, journal) = if let Some(expected) = service_journal {
        let path = folder.join(JOURNAL);
        let db = Journal::open_service(&path, &expected)
            .with_context(|| format!("Check the installed journal at {}", path.display()))?;
        (path, db)
    } else {
        open_journal(&folder)?
    };
    tracing::info!(journal = %journal_path.display(), "journal");
    // Mark this boot before opening the image root or recovering any
    // receipts. Recovery writes can complete older intents, but cannot
    // advance the last event of the process that lost them.
    let boot = journal.append(
        None,
        JournalRecord::Started {
            version: VERSION.into(),
        },
    )?;
    let images = images.open(&folder)?;
    tracing::info!(folder = %images.folder().display(), "images");
    let journal = Arc::new(journal);
    if let Err(error) = capture_device::images::reconcile(&journal, &images) {
        tracing::error!(%error, "saved frames need review");
    }
    let mut boundary = (boot.seq, boot.at_ms);
    let parts = Parts {
        journal: journal.clone(),
        images: Some(images),
        analysts: Some(analysts(catalogs.clone())?),
        sky: true,
        catalogs: catalogs.clone(),
        folder: Some(folder.clone()),
        mount_state: mount_state.clone(),
        workers: regain.regain_workers.clone(),
        sdk: regain.regain_sdk,
        simulate_workers: regain.regain_simulate || regain.simulate_setup,
    };
    let equipment = Arc::new(match named {
        Some(setup) => RigSetup::fixed(parts, setup),
        None => RigSetup::kept_in(parts, folder.join(equipment::FILE)),
    });
    let listener = tokio::net::TcpListener::bind(listen)
        .await
        .with_context(|| format!("Could not listen on {listen}"))?;
    let listener = Arc::new(listener);
    let address = listener.local_addr()?;
    let access = Arc::new(Access::new(&folder, address)?);
    if let Some(address) = reach(address) {
        tracing::info!(
            "On your phone, open http://{address}/. Nothing encrypts it, so use a network you trust"
        );
    }
    let stop = Arc::new(Notify::new());
    let stopped = stop.clone();
    let quits = quit_file.clone();
    tokio::spawn(async move {
        let quits = async {
            match &quits {
                Some(file) => appears(file).await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            () = told_to_stop() => {}
            () = quits => {}
        }
        tracing::info!("stopping");
        stopped.notify_one();
    });
    // one turn for each setup
    loop {
        let handoff = watchdog::handoff(&folder)?;
        let Built {
            rig,
            workers,
            setup,
        } = equipment.build()?;
        let rig = Arc::new(rig);
        let mut state = AppState::new(rig.clone(), VERSION, access.clone())
            .with_preview_workers(std::env::current_exe()?)
            .with_catalogs(catalogs.clone())
            .with_ephemerides(folder.join("ephemerides"))
            .with_alerts_in(&folder)
            .with_log(log.clone())
            .with_guiding_in(folder.join("guiding"))
            .with_safety_in(folder.clone())
            .with_director_in(folder.clone())
            .with_equipment(equipment.clone())
            .with_setup_watch(equipment.source(), &setup);
        // Use the rig actually built. A rejected saved setup can yield an
        // empty rig, and a pending change belongs to the next iteration.
        let mount = setup
            .mount
            .as_ref()
            .filter(|m| m.connection != MountConnection::Simulated {});
        state.safety().set_real_mount(mount.is_some());
        if let Some(limits) = &setup.clearance {
            // The built-in iOptron simulator uses 40° N, 75° W and its
            // own sidereal clock. A configured mount supplies its own site.
            let site = setup
                .mount
                .as_ref()
                .map(|m| (m.latitude, m.longitude))
                .or_else(|| setup.simulate.then_some((40., -75.)))
                .context("Mount limits need a site")?;
            state
                .safety()
                .set_clearance(limits.clone(), site)
                .map_err(anyhow::Error::msg)?;
        }
        if let Some(mount) = &setup.mount {
            state = state.with_site(mount.latitude, mount.longitude);
        } else if setup.simulate {
            // Match the built-in iOptron sky and its horizon checks.
            state = state.with_site(40., -75.);
        }
        let checkpoints = state.begin_checkpoint(&setup, boundary.0, boundary.1)?;
        let watch = match mount {
            Some(mount) => {
                let keeper =
                    Keeper::new(&folder, regain.regain_workers.clone(), mount_state.clone());
                Some(
                    keeper
                        .arm(
                            mount.clone(),
                            state.safety().clone(),
                            journal.service_identity()?,
                        )
                        .await?,
                )
            }
            None => None,
        };
        drop(handoff);
        tracing::info!(%address, devices = rig.devices().len(), "serving");
        let (changed, stop) = (equipment.changed(), stop.clone());
        let (why, end) = tokio::sync::oneshot::channel();
        capture_server::serve(listener.clone(), state, async move {
            let stops = tokio::select! {
                () = stop.notified() => true,
                () = changed => false,
            };
            let _ = why.send(stops);
        })
        .await?;
        let stops = end.await.unwrap_or(true);
        let stopping = stops.then(|| rig.record(JournalRecord::Stopping {}));
        if !stops {
            equipment.keep_cold(&setup, workers.as_ref());
        }
        let ended = tokio::task::spawn_blocking(move || rig.shutdown(SHUTDOWN));
        let stuck = ended.await?;
        if !stuck.is_empty() {
            tracing::warn!(?stuck, "devices did not stop in time");
        }
        // Only disarm after the drivers have released their equipment.
        let closing = match watch {
            Some(_) if !stuck.is_empty() => {
                anyhow::bail!("Devices still busy. Leaving the mount to the watchdog")
            }
            Some(watch) => watch.finish().await?,
            None => false,
        };
        if stops || closing {
            if let Some(record) = stopping {
                record?;
            }
            if stuck.is_empty() && !closing {
                checkpoints.closed(&journal)?;
            }
            if let Some(file) = &quit_file {
                // whoever put it there waits for that
                let _ = std::fs::remove_file(file);
            }
            return Ok(());
        }
        if !stuck.is_empty() {
            anyhow::bail!("Devices still busy. Check them before switching setups");
        }
        checkpoints.closed(&journal)?;
        // Start the next session only after the old owners are gone.
        // Their final writes must precede this boundary for both clock
        // checks and searches for interrupted commands.
        let entry = journal.append(None, JournalRecord::SetupChanged {})?;
        boundary = (entry.seq, entry.at_ms);
    }
}

fn main() -> Result<()> {
    let command = Cli::parse().command;
    // Fail before even the log file can create a missing mount point.
    if let Command::Run(args) = &command
        && let Some(expected) = &args.service_journal
    {
        let path = data_location(args.data_dir.clone())?.join(JOURNAL);
        Journal::check_service(&path, expected)
            .with_context(|| format!("Check the installed journal at {}", path.display()))?;
    }
    let filter =
        tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into());
    let lines = tracing_subscriber::fmt::layer();
    let log = Log::default();
    let subscriber = tracing_subscriber::registry().with(filter);
    match &command {
        // their replies have standard output to themselves
        Command::Worker { .. }
        | Command::Mcp(_)
        | Command::Earth(_)
        | Command::Ephemeris(_)
        | Command::RecordGuide { .. }
        | Command::ReplayStars { .. }
        | Command::ReplayGuide { .. }
        | Command::ModelCheck { .. }
        | Command::CompareGuide { .. }
        | Command::ReplayFocus { .. }
        | Command::Op(_)
        | Command::Bench(_)
        | Command::Doctor(_)
        | Command::Recovery(_)
        | Command::Status(_)
        | Command::Devices { .. } => subscriber
            .with(lines.with_ansi(false).with_writer(std::io::stderr))
            .init(),
        // nobody reads its output
        Command::Watchdog(args) => {
            let file = std::sync::Mutex::new(watchdog::log_file(args)?);
            let lines = lines.with_ansi(false).with_writer(file);
            subscriber.with(lines).init();
        }
        Command::Run(args) if args.log_file.is_some() => {
            let path = args.log_file.as_deref().expect("just seen");
            let file = std::sync::Mutex::new(log_file(path)?);
            let lines = lines.with_ansi(false).with_writer(file);
            subscriber.with(lines).with(log.clone()).init();
            // standard error may go nowhere
            std::panic::set_hook(Box::new(|panic| tracing::error!("{panic}")));
        }
        _ => subscriber.with(lines).with(log.clone()).init(),
    }
    match command {
        Command::Earth(args) => tokio::runtime::Runtime::new()?.block_on(earth::run(args)),
        Command::Ephemeris(args) => {
            tokio::runtime::Runtime::new()?.block_on(ephemeris::fetch(args))
        }
        Command::RecordGuide {
            folder,
            port,
            frames,
            timeout,
            full_dir,
        } => {
            let report = capture_guide::recording::record(
                &folder,
                port,
                frames,
                timeout,
                full_dir.as_deref(),
            )?;
            println!("{}", serde_json::to_string_pretty(&report)?);
            anyhow::ensure!(report.complete(), "Some guide frames were missed");
            Ok(())
        }
        Command::ReplayStars {
            folder,
            tolerance,
            strict,
        } => {
            let report = capture_guide::recording::replay(&folder, tolerance)?;
            println!("{}", serde_json::to_string_pretty(&report)?);
            anyhow::ensure!(
                !strict || report.matches(),
                "Guide stars differ or could not be verified"
            );
            Ok(())
        }
        Command::ModelCheck {
            survey,
            all,
            exclude,
            strict,
        } => {
            use std::io::Read;
            let mut input = Vec::new();
            std::fs::File::open(survey)?
                .take(1_048_577)
                .read_to_end(&mut input)?;
            anyhow::ensure!(
                input.len() <= 1_048_576,
                "Expected a single survey up to 1 MiB"
            );
            let survey: capture_types::PointingSurvey =
                serde_json::from_slice(&input).context("Read an exported pointing survey")?;
            let fields = if !all && exclude.is_empty() {
                survey.review.as_ref().map_or(&[][..], |r| &r.excluded)
            } else {
                &exclude
            };
            let review = capture_pointing::check_model(&survey, fields);
            println!(
                "{}",
                serde_json::to_string_pretty(&serde_json::json!({
                    "survey":survey.id, "mount":survey.mount, "camera":survey.request.camera,
                    "pier_side":survey.pier_side, "equipment":survey.equipment, "review":review
                }))?
            );
            anyhow::ensure!(review.candidate.is_some(), "Cannot fit this survey");
            anyhow::ensure!(
                !strict || review.issues.is_empty(),
                "Review the model before using the results"
            );
            Ok(())
        }
        Command::CompareGuide { schedule, strict } => {
            let report = capture_guide::replay::compare(&schedule).map_err(anyhow::Error::msg)?;
            println!("{}", serde_json::to_string_pretty(&report)?);
            anyhow::ensure!(
                !strict || report.within_margin(),
                "Guide blocks are incomplete or exceed the RMS margin"
            );
            Ok(())
        }
        Command::ReplayGuide {
            logs,
            tolerance,
            strict,
        } => {
            let reports = logs
                .iter()
                .map(|path| {
                    capture_guide::replay::replay(path, tolerance).map_err(anyhow::Error::msg)
                })
                .collect::<Result<Vec<_>>>()?;
            println!("{}", serde_json::to_string_pretty(&reports)?);
            anyhow::ensure!(
                !strict || reports.iter().all(|r| r.matches()),
                "Guide replay differed or could not verify every session"
            );
            Ok(())
        }
        Command::ReplayFocus {
            report,
            steps,
            hfr,
            field,
        } => {
            let compare = if field {
                capture_focus::replay::replay_with_field
            } else {
                capture_focus::replay::replay
            };
            let result = compare(&report, steps, hfr).map_err(anyhow::Error::msg)?;
            println!("{}", serde_json::to_string_pretty(&result)?);
            anyhow::ensure!(
                result.matches(),
                "Autofocus replay differs from the reference"
            );
            Ok(())
        }
        Command::Worker { catalogs } => {
            worker::run(catalogs).context("The daemon's end of the pipe failed")
        }
        Command::LiveRelay {
            guard,
            public_url,
            listen,
        } => tokio::runtime::Runtime::new()?.block_on(capture_server::live::serve(
            listen,
            &guard,
            &public_url,
        )),
        Command::Run(args) => {
            let ran = tokio::runtime::Runtime::new()?.block_on(run(*args, log));
            ran.inspect_err(|e| tracing::error!("the daemon ends: {e:#}"))
        }
        Command::Service { command } => service::run(command, |options| {
            let command = ["psf-capture", "run"].map(String::from);
            let options = command.iter().chain(options);
            match Cli::try_parse_from(options)?.command {
                Command::Run(args) => {
                    let named = args.setup()?;
                    let folder = data_folder(args.data_dir)?;
                    check_listen(args.listen, &Accounts::load(&folder.join(accounts::FILE))?)?;
                    Ok((folder, named))
                }
                _ => bail!("These are not options of psf-capture run"),
            }
        }),
        Command::Watchdog(args) => watchdog::run(&args),
        Command::Mcp(args) => {
            let runtime = tokio::runtime::Runtime::new()?;
            let served = runtime.block_on(bridge::run(args));
            // a read of standard input cannot be ended, so do not wait for it
            runtime.shutdown_background();
            served
        }
        Command::Op(ops) => ops.execute(),
        Command::Status(query) => query.show(inspect::View::Status),
        Command::Recovery(inspect) => inspect.show(),
        Command::Doctor(query) => query.show(inspect::View::Doctor),
        Command::Bench(bench) => bench.show(),
        Command::Ports => {
            let ports = capture_driver_regain::serial_ports()?;
            if ports.is_empty() {
                println!("No serial ports. Is the mount switched on, and its driver installed?");
            }
            for FoundPort { port, what } in ports {
                println!("{port}\t{what}");
            }
            Ok(())
        }
        Command::Devices {
            running,
            query,
            regain_sdk,
            regain_workers,
            regain_simulate,
        } => {
            if running || query != inspect::Query::default() {
                anyhow::ensure!(
                    regain_sdk.is_none() && regain_workers.is_none() && !regain_simulate,
                    "Use regain options for offline discovery only"
                );
                return query.show(inspect::View::Devices);
            }
            let workers = equipment::workers(regain_workers.as_deref(), regain_simulate)?;
            let found = capture_driver_regain::search(&workers.with_sdk(regain_sdk))?;
            let list = |what: &str, devices: Vec<String>| {
                println!("{what}:");
                if devices.is_empty() {
                    println!("  none");
                }
                devices.iter().for_each(|device| println!("  {device}"));
            };
            let cameras = |direct: bool| {
                let cameras = found.cameras.iter().filter(|c| c.direct_usb == direct);
                cameras.map(|c| c.model.clone()).collect()
            };
            list("Cameras, by the maker's library", cameras(false));
            list("Cameras, by Direct USB", cameras(true));
            list("ZWO EAF", found.focusers.clone());
            list("ZWO EFW", found.filter_wheels.clone());
            let ports = found.serial_ports.iter();
            let ports = ports.map(|FoundPort { port, what }| format!("{port}\t{what}"));
            list("Serial ports", ports.collect());
            for problem in &found.problems {
                println!("Not known: {problem}");
            }
            Ok(())
        }
        Command::Users { data_dir, command } => users(&data_folder(data_dir)?, command),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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

    fn setup(args: &[&str]) -> Result<Option<Setup>> {
        let args = ["psf-capture", "run"].iter().chain(args);
        let Command::Run(args) = Cli::try_parse_from(args)?.command else {
            panic!("not run")
        };
        args.setup()
    }

    #[test]
    fn command_line_format_only_applies_to_named_equipment() {
        let run = setup(&["--simulate", "--image-format", "xisf"])
            .unwrap()
            .unwrap();
        assert_eq!(run.image_format, Some(capture_types::ImageFormat::Xisf));
        run.check().unwrap();
        assert!(setup(&["--simulate", "--image-format", "jpg"]).is_err());
        assert!(setup(&["--image-format", "xisf"]).is_err());
        assert!(
            setup(&["--simulate"])
                .unwrap()
                .unwrap()
                .image_format
                .is_none()
        );
    }

    #[test]
    fn the_command_line_names_the_equipment() {
        assert_eq!(setup(&[]).unwrap(), None, "the console decides");
        assert_eq!(setup(&["--listen", "127.0.0.1:9000"]).unwrap(), None);
        assert!(setup(&["--listen", "nowhere"]).is_err());
        assert!(setup(&["--simulate"]).unwrap().unwrap().simulate);
        let real = setup(&[
            "--regain-camera",
            "ZWO ASI2600MM Pro",
            "--regain-focuser",
            "--regain-wheel",
            "0102030405060708",
            "--filters",
            "L,R,G,B",
            "--focus-overshoot",
            "120",
        ]);
        let real = real.unwrap().unwrap();
        assert_eq!(real.main_camera.unwrap().model, "ZWO ASI2600MM Pro");
        assert_eq!(real.guide_camera, None);
        let focuser = real.focuser.unwrap();
        assert_eq!((focuser.serial, focuser.overshoot), (None, 120));
        let wheel = real.filter_wheel.unwrap();
        assert_eq!(wheel.serial.as_deref(), Some("0102030405060708"));
        assert_eq!(wheel.filters, ["L", "R", "G", "B"]);
        let all = setup(&["--regain-simulate"]).unwrap().unwrap();
        assert!(all.guide_camera.is_some() && all.focuser.is_some() && all.filter_wheel.is_some());
        // regain's simulators are all or nothing
        assert!(setup(&["--regain-simulate", "--regain-focuser"]).is_err());
        assert!(setup(&["--regain-direct"]).is_err());
    }

    #[test]
    fn a_mount_needs_its_address_and_its_site() {
        let mount = |more: &[&str]| {
            let args = [&["--regain-mount"], more].concat();
            setup(&args).map(|setup| setup.unwrap().mount.unwrap())
        };
        let port = ["ioptron", "--mount-port", "COM4", "--site=-33.9,18.4"];
        let serial = mount(&port).unwrap();
        let connection = MountConnection::Serial {
            port: "COM4".into(),
            baud: None,
        };
        assert_eq!(serial.connection, connection);
        assert_eq!((serial.latitude, serial.longitude), (-33.9, 18.4));
        assert_eq!(serial.stop_after_minutes, 5);
        let made_up = mount(&["10micron", "--mount-simulate", "--site", "40,-75"]).unwrap();
        assert_eq!(made_up.connection, MountConnection::Simulated {});
        for wrong in [
            &["ioptron", "--mount-port", "COM4"][..],
            &["ioptron", "--site", "40,-75"],
            &["ioptron", "--mount-port", "COM4", "--site", "95,0"],
            &["ioptron", "--mount-port", "COM4", "--site", "40"],
            &["ioptron", "--mount-tcp", "nowhere", "--site", "40,-75"],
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
            assert!(mount(wrong).is_err(), "{wrong:?}");
        }
        assert!(setup(&["--mount-port", "COM4"]).is_err());
    }

    #[test]
    fn two_cameras_of_one_model_need_their_serials() {
        let cameras = |more: &[&str]| setup(&[&["--regain-camera", "A"], more].concat());
        let two = cameras(&["--regain-guide-camera", "B", "--regain-guide-direct"]);
        let two = two.unwrap().unwrap();
        assert!(!two.main_camera.unwrap().direct_usb);
        let guide = two.guide_camera.unwrap();
        assert_eq!((guide.model.as_str(), guide.direct_usb), ("B", true));
        assert!(cameras(&["--regain-guide-camera", "A"]).is_err());
        let serials = ["--regain-camera-serial", "1", "--regain-guide-camera", "A"];
        let guide = ["--regain-guide-camera-serial", "2"];
        assert!(cameras(&[&serials[..], &guide[..]].concat()).is_ok());
    }
}
