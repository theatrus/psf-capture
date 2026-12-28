//! A mount through a `regain-device MAKE mount serve` worker of its own.
//!
//! The worker holds the serial port or the socket, and wraps the driver in
//! regain's position guard, which keeps what it knows in a file. So a hung
//! link is ended with its process, and a mount that lost its count while
//! nobody was connected is caught when the next worker starts.
//!
//! A mount need not be there when the daemon starts, and may go away: its
//! power is off, its cable is pulled. regain sends nothing more over a link
//! on which one exchange failed, until it is opened again. This driver does
//! that by itself, more and more seldom. Opening a link moves nothing, and
//! no command is ever sent twice, except a stop.

use crate::Workers;
use crate::mount::RegainMount;
use crate::worker::{Retry, start};
use anyhow::{Context, Result, bail};
use capture_device::{DeviceError, Driver, DriverInfo, Interrupt};
use capture_types::{Backend, DeviceClass, DeviceCommand, DeviceState, MountMake};
use regain_core::accessory::AccessoryWorker;
use regain_mount::worker::Address;
use regain_mount::{
    Capabilities, Equatorial, GuideDirection, Identity, Mount, PierSide, PositionState, Site,
    Status, local_sidereal_time,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// How long a worker may take to open the mount's link and introduce it.
const OPEN_TIMEOUT: Duration = Duration::from_secs(20);
/// How long a request may take. regain ends an exchange with the mount
/// after 3 s at most, and a request has a few.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);
/// How long a mount takes to come to a halt at most.
const HALT: Duration = Duration::from_secs(10);
/// How long a mount has to park.
const PARKS: Duration = Duration::from_secs(300);
/// So many times in a row it has to say that it is parked.
const CONFIRMS: u32 = 3;
/// How often a mount may refuse the site and time before it is used
/// without them.
const REFUSALS: u32 = 2;
/// regain's simulated mounts start at this sidereal time, whatever the
/// clock says. The Sky-Watcher's goes by the clock.
const SIMULATED_SIDEREAL_TIME: f64 = 6.0;

/// regain's word for a make.
fn vendor(make: MountMake) -> &'static str {
    match make {
        MountMake::Zwo => "zwo",
        MountMake::Ioptron => "ioptron",
        MountMake::Skywatcher => "skywatcher",
        MountMake::TenMicron => "10micron",
    }
}

fn name(make: MountMake) -> &'static str {
    match make {
        MountMake::Zwo => "ZWO AM mount",
        MountMake::Ioptron => "iOptron mount",
        MountMake::Skywatcher => "Sky-Watcher mount",
        MountMake::TenMicron => "10Micron mount",
    }
}

/// The name of the file a mount's position state is kept in.
pub fn state_file(make: MountMake) -> String {
    format!("mount-{}.json", vendor(make))
}

/// Which mount to connect, and how.
#[derive(Debug, Clone)]
pub struct MountSelection {
    pub make: MountMake,
    pub address: Address,
    /// The make's usual rate, if not given.
    pub baud: Option<u32>,
    /// Where it stands.
    pub site: Site,
    /// The file for the position state. Without one, a mount that lost its
    /// position between two connections is not caught.
    pub state: Option<PathBuf>,
}

impl MountSelection {
    fn arguments(&self) -> Vec<String> {
        let mut arguments = vec![vendor(self.make).into(), "mount".into(), "serve".into()];
        match &self.address {
            Address::Serial(port) => arguments.extend(["--port".into(), port.clone()]),
            Address::Tcp(address) => arguments.extend(["--tcp".into(), address.clone()]),
            Address::Simulation => arguments.push("--simulate".into()),
        }
        if let Some(baud) = self.baud {
            arguments.extend(["--baud".into(), baud.to_string()]);
        }
        let Site {
            latitude,
            longitude,
        } = self.site;
        arguments.extend(["--site".into(), format!("{latitude},{longitude}")]);
        if let Some(state) = &self.state {
            arguments.extend(["--state".into(), state.display().to_string()]);
        }
        arguments
    }

    fn sidereal_time(&self) -> f64 {
        if self.address == Address::Simulation && self.make != MountMake::Skywatcher {
            return SIMULATED_SIDEREAL_TIME;
        }
        local_sidereal_time(since_1970().as_secs_f64(), self.site.longitude)
    }
}

fn since_1970() -> Duration {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    now.unwrap_or_default()
}

/// What a worker says about its mount, as [`Status`].
#[derive(Deserialize)]
struct Report {
    position: Equatorial,
    position_state: PositionState,
    pier_side: Option<PierSide>,
    tracking: bool,
    slewing: bool,
    parked: bool,
    at_home: bool,
    pulse_guiding: bool,
    guide_rate: Option<f64>,
    fault: Option<String>,
}

/// The driver at the other end of a worker's pipes.
struct Remote {
    // None only while it is dropped
    worker: Option<AccessoryWorker>,
    runtime: tokio::runtime::Runtime,
    identity: Identity,
    capabilities: Capabilities,
}

impl Remote {
    /// Starts a worker, which opens the mount.
    fn open(workers: &Workers, selection: &MountSelection) -> Result<Self> {
        let started = start(workers, &selection.arguments())?;
        let (mut worker, runtime) = (started.worker, started.runtime);
        let first = runtime.block_on(async {
            let identity = worker
                .request_with_timeout(json!({"command": "identity"}), OPEN_TIMEOUT)
                .await?;
            let can = worker
                .request_with_timeout(json!({"command": "capabilities"}), REQUEST_TIMEOUT)
                .await?;
            anyhow::Ok((identity, can))
        });
        let (identity, can) = match first {
            Ok(first) => first,
            Err(e) => return Err(started.said.explain(&runtime, e)),
        };
        let text = |name: &str| identity[name].as_str().unwrap_or("unknown").to_owned();
        let can = |name: &str| can[name] == true;
        Ok(Self {
            identity: Identity {
                model: text("model"),
                firmware: text("firmware"),
            },
            capabilities: Capabilities {
                park: can("park"),
                unpark: can("unpark"),
                home: can("home"),
                home_search: can("home_search"),
                set_home: can("set_home"),
                absolute_encoders: can("absolute_encoders"),
                sync: can("sync"),
                pulse_guide: can("pulse_guide"),
                set_guide_rate: can("set_guide_rate"),
                set_site: can("set_site"),
                set_time: can("set_time"),
            },
            worker: Some(worker),
            runtime,
        })
    }

    fn ask(&mut self, request: Value, within: Duration) -> Result<Value> {
        let worker = self.worker.as_mut().context("The worker has ended")?;
        self.runtime
            .block_on(worker.request_with_timeout(request, within))
    }

    fn tell(&mut self, request: Value) -> Result<()> {
        self.ask(request, REQUEST_TIMEOUT).map(|_| ())
    }
}

impl Drop for Remote {
    fn drop(&mut self) {
        if let Some(worker) = self.worker.take() {
            // the end of its input has it stop a slew
            self.runtime.block_on(worker.close());
        }
    }
}

impl Mount for Remote {
    fn identity(&self) -> &Identity {
        &self.identity
    }

    fn capabilities(&self) -> Capabilities {
        self.capabilities
    }

    fn status(&mut self) -> Result<Status> {
        let report = self.ask(json!({"command": "status"}), REQUEST_TIMEOUT)?;
        let report: Report =
            serde_json::from_value(report).context("The worker's status makes no sense")?;
        Ok(Status {
            position: report.position,
            position_state: report.position_state,
            pier_side: report.pier_side,
            tracking: report.tracking,
            slewing: report.slewing,
            parked: report.parked,
            at_home: report.at_home,
            pulse_guiding: report.pulse_guiding,
            guide_rate: report.guide_rate,
            fault: report.fault,
        })
    }

    fn slew(&mut self, target: Equatorial) -> Result<()> {
        let Equatorial {
            ra_hours,
            dec_degrees,
        } = target;
        self.tell(json!({"command": "slew", "ra_hours": ra_hours, "dec_degrees": dec_degrees}))
    }

    fn abort(&mut self) -> Result<()> {
        self.tell(json!({"command": "abort"}))
    }

    fn set_tracking(&mut self, enabled: bool) -> Result<()> {
        self.tell(json!({"command": "tracking", "enabled": enabled}))
    }

    fn pulse_guide(&mut self, direction: GuideDirection, ms: u32) -> Result<()> {
        // a Sky-Watcher's driver answers at the pulse's end
        let within = REQUEST_TIMEOUT + Duration::from_millis(ms.into());
        let request = json!({"command": "pulse", "direction": direction, "ms": ms});
        self.ask(request, within).map(|_| ())
    }

    fn park(&mut self) -> Result<()> {
        self.tell(json!({"command": "park"}))
    }

    fn unpark(&mut self) -> Result<()> {
        self.tell(json!({"command": "unpark"}))
    }

    fn find_home(&mut self) -> Result<()> {
        self.tell(json!({"command": "home"}))
    }

    fn search_home(&mut self) -> Result<()> {
        self.tell(json!({"command": "home_search"}))
    }

    fn set_home_here(&mut self) -> Result<()> {
        self.tell(json!({"command": "set_home"}))
    }

    fn confirm_position(&mut self) -> Result<()> {
        self.tell(json!({"command": "confirm_position"}))
    }

    fn set_site(&mut self, site: Site) -> Result<()> {
        let Site {
            latitude,
            longitude,
        } = site;
        self.tell(json!({"command": "site", "latitude": latitude, "longitude": longitude}))
    }

    fn set_time(&mut self, unix_seconds: i64, utc_offset_hours: f64) -> Result<()> {
        self.tell(json!({
            "command": "time",
            "unix_seconds": unix_seconds,
            "utc_offset_hours": utc_offset_hours,
        }))
    }
}

/// Tells a mount where it stands and what time it is.
///
/// Only one that needs both: a mount that keeps its own clock (10Micron)
/// keeps its own site too, and may hold a pointing model made with it. And
/// only one that stands still, since a new time shifts the right ascension
/// it reports, under a run or guiding that goes on.
fn tell_site_and_time(mount: &mut Remote, site: Site) -> Result<()> {
    let can = mount.capabilities();
    if !(can.set_site && can.set_time) {
        return Ok(());
    }
    let now = mount.status()?;
    if now.tracking || now.slewing {
        tracing::info!("the mount is moving, so it keeps the site and time it has");
        return Ok(());
    }
    mount.set_site(site)?;
    // it takes whole seconds, and half of one is 7.5" of right ascension
    let next = since_1970().as_secs() + 1;
    std::thread::sleep(Duration::from_secs(next).saturating_sub(since_1970()));
    let offset = f64::from(chrono::Local::now().offset().local_minus_utc()) / 3600.0;
    mount.set_time(i64::try_from(next)?, offset)
}

/// How a mount was when it was stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WasMoving {
    pub slewing: bool,
    pub tracking: bool,
    /// Whether it tracks now.
    pub still_tracking: bool,
}

/// Opens a mount only to stop it: its slew, and its tracking too if
/// `tracking`. For when no daemon has it. Fails unless the mount says that
/// it has stopped.
pub fn stop_mount(
    workers: &Workers,
    selection: &MountSelection,
    tracking: bool,
) -> Result<WasMoving> {
    let mut mount = Remote::open(workers, selection)?;
    let was = mount.status()?;
    if was.slewing {
        mount.abort()?;
    }
    if tracking && (was.tracking || was.slewing) {
        mount.set_tracking(false)?;
    }
    let deadline = Instant::now() + HALT;
    loop {
        let now = mount.status()?;
        if !now.slewing && !(tracking && now.tracking) {
            return Ok(WasMoving {
                slewing: was.slewing,
                tracking: was.tracking,
                still_tracking: now.tracking,
            });
        }
        if Instant::now() > deadline {
            bail!("The mount was told to stop, and still moves");
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// Parks a mount through a worker of its own, and waits until the mount has
/// said a few times that it is parked. For when no daemon has it. False if
/// `give_way` said so meanwhile; the mount is stopped then. One that is not
/// parked and may not move is stopped, and that is an error.
pub fn park_mount(
    workers: &Workers,
    selection: &MountSelection,
    may_move: bool,
    mut give_way: impl FnMut() -> Result<bool>,
) -> Result<bool> {
    let mut mount = Remote::open(workers, selection)?;
    let began = Instant::now();
    let wait = || std::thread::sleep(Duration::from_millis(200));
    let mut now = mount.status()?;
    if now.slewing {
        // on its way to park, maybe, but nobody knows
        mount.abort()?;
        while mount.status()?.slewing {
            if began.elapsed() > HALT {
                bail!("The mount was told to stop, and still moves");
            }
            wait();
        }
        now = mount.status()?;
    }
    if !now.parked {
        if !may_move {
            bail!("The mount is not parked, and cannot under a roof that is not known to be open");
        }
        mount.park()?;
    }
    let mut confirmed = 0;
    loop {
        let now = mount.status()?;
        if let Some(fault) = now.fault {
            bail!("{fault}");
        }
        if now.parked && now.position_state == PositionState::Unknown {
            bail!("The mount says that it is parked, but does not know where it points");
        }
        confirmed = match now.parked && !now.slewing && !now.tracking {
            true => confirmed + 1,
            false => 0,
        };
        if confirmed >= CONFIRMS {
            return Ok(true);
        }
        if give_way()? {
            // the worker stops a slew as it ends
            return Ok(false);
        }
        if began.elapsed() > PARKS {
            bail!(
                "The mount had not parked after {} minutes",
                PARKS.as_secs() / 60
            );
        }
        wait();
    }
}

/// A mount through its own worker, which it connects again when it loses
/// it.
pub struct WorkerMount {
    workers: Workers,
    selection: MountSelection,
    connected: Option<RegainMount>,
    retry: Retry,
    /// How often the mount has refused its site and time in a row.
    refused: u32,
}

impl WorkerMount {
    /// Connects nothing yet: the owner's first look does.
    pub fn new(workers: &Workers, selection: MountSelection) -> Self {
        Self {
            workers: workers.clone(),
            selection,
            connected: None,
            retry: Retry::new("the mount"),
            refused: 0,
        }
    }

    fn open(&mut self) -> Result<RegainMount> {
        let mut remote = Remote::open(&self.workers, &self.selection)?;
        if self.refused < REFUSALS {
            if let Err(e) = tell_site_and_time(&mut remote, self.selection.site) {
                self.refused += 1;
                // an answer it did not expect ends regain's session as well
                return Err(e.context("The mount did not take its site and time"));
            }
            self.refused = 0;
        } else {
            tracing::warn!("the mount refuses its site and time, so it is used without them");
        }
        let name = name(self.selection.make);
        let hours = self.selection.sidereal_time();
        Ok(RegainMount::over(name, Box::new(remote)).with_sidereal_time(hours))
    }

    fn connect(&mut self) -> Result<&mut RegainMount, DeviceError> {
        match self.open() {
            Ok(mount) => {
                tracing::info!(model = mount.model(), "the mount is connected");
                self.retry.connected();
                Ok(self.connected.insert(mount))
            }
            Err(e) => Err(self.retry.failed(&e)),
        }
    }

    /// Ends the worker, so that the next look starts another.
    fn retire(&mut self, reason: String) -> DeviceError {
        self.connected = None;
        self.retry.gone(reason)
    }

    /// Stops the mount, over a new link if this one is dead. A stop is the
    /// one command that may be sent again.
    fn stop(&mut self, interrupt: &Interrupt) -> Result<(), DeviceError> {
        if let Some(mount) = &mut self.connected {
            match stop_and_hear(mount, interrupt) {
                Ok(()) => return Ok(()),
                Err(e) => self.retire(e.to_string()),
            };
        }
        stop_and_hear(self.connect()?, interrupt)
    }
}

/// Mounts do not answer a stop, and one that went into a dead link looks
/// like any other. So the mount has to say something after it.
fn stop_and_hear(mount: &mut RegainMount, interrupt: &Interrupt) -> Result<(), DeviceError> {
    mount.command(&DeviceCommand::Abort {}, interrupt)?;
    mount.state().map(|_| ())
}

impl Driver for WorkerMount {
    fn info(&self) -> DriverInfo {
        DriverInfo {
            class: DeviceClass::Mount,
            name: name(self.selection.make).into(),
            backend: Backend::Regain,
        }
    }

    fn state(&mut self) -> Result<DeviceState, DeviceError> {
        let mount = match &mut self.connected {
            Some(mount) => mount,
            None if !self.retry.due() => return Err(self.retry.lost()),
            None => self.connect()?,
        };
        match mount.state() {
            Ok(state) => Ok(state),
            // regain is done with a link that failed once
            Err(e) => Err(self.retire(e.to_string())),
        }
    }

    fn command(
        &mut self,
        command: &DeviceCommand,
        interrupt: &Interrupt,
    ) -> Result<(), DeviceError> {
        if matches!(command, DeviceCommand::Abort {}) {
            return self.stop(interrupt);
        }
        match &mut self.connected {
            Some(mount) => mount.command(command, interrupt),
            None => Err(self.retry.lost()),
        }
    }

    fn close(&mut self) {
        if let Some(mut mount) = self.connected.take() {
            mount.close();
        }
    }
}
