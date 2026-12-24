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

use crate::mount::RegainMount;
use crate::{Workers, runtime};
use anyhow::{Context, Result, bail};
use capture_device::{DeviceError, Driver, DriverInfo, Interrupt};
use capture_types::{Backend, DeviceClass, DeviceCommand, DeviceState};
use regain_core::accessory::AccessoryWorker;
use regain_mount::worker::Address;
use regain_mount::{
    Capabilities, Equatorial, GuideDirection, Identity, Mount, PierSide, PositionState, Site,
    Status, local_sidereal_time,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncBufReadExt, BufReader};

/// How long a worker may take to open the mount's link and introduce it.
const OPEN_TIMEOUT: Duration = Duration::from_secs(20);
/// How long a request may take. regain ends an exchange with the mount
/// after 3 s at most, and a request has a few.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);
/// How long to wait after a failed attempt to connect; twice as long each
/// time, up to the most.
const FIRST_WAIT: Duration = Duration::from_secs(1);
const LONGEST_WAIT: Duration = Duration::from_secs(30);
/// How often a mount may refuse the site and time before it is used
/// without them.
const REFUSALS: u32 = 2;
/// regain's simulated mounts start at this sidereal time, whatever the
/// clock says. The Sky-Watcher's goes by the clock.
const SIMULATED_SIDEREAL_TIME: f64 = 6.0;

/// Whose mount it is, which decides the language it speaks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MountMake {
    ZwoAm,
    Ioptron,
    SkyWatcher,
    TenMicron,
}

impl MountMake {
    fn vendor(self) -> &'static str {
        match self {
            Self::ZwoAm => "zwo",
            Self::Ioptron => "ioptron",
            Self::SkyWatcher => "skywatcher",
            Self::TenMicron => "10micron",
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::ZwoAm => "ZWO AM mount",
            Self::Ioptron => "iOptron mount",
            Self::SkyWatcher => "Sky-Watcher mount",
            Self::TenMicron => "10Micron mount",
        }
    }

    /// The name of the file its position state is kept in.
    pub fn state_file(self) -> String {
        format!("mount-{}.json", self.vendor())
    }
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
        let mut arguments = vec![self.make.vendor().into(), "mount".into(), "serve".into()];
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
        if self.address == Address::Simulation && self.make != MountMake::SkyWatcher {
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

/// Why a worker ended, from the last thing it wrote.
fn last_words(lines: &Mutex<String>) -> String {
    let line = lines.lock().unwrap_or_else(|p| p.into_inner());
    line.strip_prefix("Error: ").unwrap_or(&line).to_owned()
}

impl Remote {
    /// Starts a worker, which opens the mount.
    fn open(workers: &Workers, selection: &MountSelection) -> Result<Self> {
        let runtime = runtime()?;
        let mut command = tokio::process::Command::new(workers.executable());
        command
            .args(selection.arguments())
            .kill_on_drop(true)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let said = Arc::new(Mutex::new(String::new()));
        let (mut worker, reader) = runtime.block_on(async {
            let mut child = command
                .spawn()
                .with_context(|| format!("Could not start {}", workers.executable().display()))?;
            let stderr = child.stderr.take().context("The worker has no stderr")?;
            let said = said.clone();
            let reader = tokio::spawn(async move {
                let mut lines = BufReader::new(stderr).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    if !line.trim().is_empty() {
                        tracing::debug!("the mount's worker: {line}");
                        *said.lock().unwrap_or_else(|p| p.into_inner()) = line;
                    }
                }
            });
            anyhow::Ok((AccessoryWorker::new(child)?, reader))
        })?;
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
            Err(e) => {
                // it says why on its way out
                let _ = runtime
                    .block_on(async { tokio::time::timeout(Duration::from_secs(1), reader).await });
                match last_words(&said) {
                    words if words.is_empty() => return Err(e),
                    words => bail!("{words}"),
                }
            }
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

/// A mount through its own worker, which it connects again when it loses
/// it.
pub struct WorkerMount {
    workers: Workers,
    selection: MountSelection,
    connected: Option<RegainMount>,
    /// Why it is not connected.
    reason: String,
    /// When to try again, and how long to wait after that.
    next: Instant,
    wait: Duration,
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
            reason: String::new(),
            next: Instant::now(),
            wait: FIRST_WAIT,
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
        let name = self.selection.make.name();
        let hours = self.selection.sidereal_time();
        Ok(RegainMount::over(name, Box::new(remote)).with_sidereal_time(hours))
    }

    fn connect(&mut self) -> Result<&mut RegainMount, DeviceError> {
        match self.open() {
            Ok(mount) => {
                tracing::info!(model = mount.model(), "the mount is connected");
                self.wait = FIRST_WAIT;
                Ok(self.connected.insert(mount))
            }
            Err(e) => {
                let reason = format!("{e:#}");
                if reason != self.reason {
                    tracing::warn!("could not connect the mount, trying again: {reason}");
                    self.reason = reason;
                }
                self.next = Instant::now() + self.wait;
                self.wait = (self.wait * 2).min(LONGEST_WAIT);
                Err(self.lost())
            }
        }
    }

    fn lost(&self) -> DeviceError {
        DeviceError::Lost(format!("{}. The daemon keeps trying", self.reason))
    }

    /// Ends the worker, so that the next look starts another.
    fn retire(&mut self, reason: String) -> DeviceError {
        tracing::warn!("lost the mount: {reason}");
        self.connected = None;
        self.reason = reason;
        self.next = Instant::now();
        self.lost()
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
            name: self.selection.make.name().into(),
            backend: Backend::Regain,
        }
    }

    fn state(&mut self) -> Result<DeviceState, DeviceError> {
        let mount = match &mut self.connected {
            Some(mount) => mount,
            None if Instant::now() < self.next => return Err(self.lost()),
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
            None => Err(self.lost()),
        }
    }

    fn close(&mut self) {
        if let Some(mut mount) = self.connected.take() {
            mount.close();
        }
    }
}
