//! regain's native drivers as PSF Capture devices.
//!
//! - [`WorkerMount`]: a mount through its own `regain-device` worker, with
//!   regain's position guard, connected again whenever it is lost.
//!   [`RegainMount`] is the same in this process, for the simulated rig.
//! - [`RegainCamera`]: a ZWO or QHY camera through `regain-core`'s camera
//!   session, which keeps regain's recovery ladder and remembered
//!   settings. The vendor SDK or the Direct USB code runs in a
//!   `regain-device` worker process that the session supervises.
//! - [`search`]: looks for cameras, focusers, wheels and serial ports.
//! - [`RegainFocuser`] and [`RegainFilterWheel`]: a ZWO EAF and EFW, each
//!   through its own `regain-device` worker on newline JSON.
//!
//! `regain-device` is built from this crate, at the regain revision the
//! workspace pins, so the worker always speaks the same wire version as
//! the session that drives it. regain looks for it by that name, in the
//! folder [`Workers`] names: the daemon's own folder by default, where
//! `cargo build` puts it.
//!
//! regain's calls are async; capture's drivers are not. Each camera and
//! accessory owns a small tokio runtime and blocks on it from its owner
//! thread. The runtime has a thread of its own, so a worker's diagnostic
//! output is read while the owner is between calls, and a worker never
//! stalls on a full pipe.

mod accessory;
mod camera;
mod memory;
mod mount;
mod mount_worker;
mod worker;

pub use accessory::{RegainFilterWheel, RegainFocuser, RegainPanel};
pub use camera::{CameraSelection, RegainCamera};
pub use mount::RegainMount;
pub use mount_worker::{MountSelection, WorkerMount, recovery_mount, state_file};
pub use regain_mount::Site;
pub use regain_mount::worker::Address as MountAddress;

use anyhow::{Context, Result, bail};
use capture_types::{Backend, FoundCamera, FoundEquipment, FoundPort};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// The worker executable's name, which regain fixes.
pub const WORKER: &str = "regain-device";

/// The ZWO SDK's library, which is not part of PSF Capture.
const ZWO_LIBRARY: &str = if cfg!(windows) {
    "ASICamera2.dll"
} else if cfg!(target_os = "macos") {
    "libASICamera2.dylib"
} else {
    "libASICamera2.so"
};
/// How long the devices have to let go before a search.
const LET_GO: Duration = Duration::from_secs(20);

/// Where regain's worker executable is, and whether its devices are
/// regain's own simulators. The devices of one rig share one.
#[derive(Debug, Clone)]
pub struct Workers {
    directory: PathBuf,
    simulate: bool,
    sdk: Option<PathBuf>,
    shared: Arc<Shared>,
}

/// What the devices of one rig have in common.
#[derive(Debug, Default)]
struct Shared {
    inner: Mutex<Inner>,
    changed: Condvar,
}

#[derive(Debug, Default)]
struct Inner {
    /// A search is under way, so each device lets go of its own.
    searching: bool,
    /// How many devices are connected.
    open: usize,
    /// The settings files of the cameras that stay cold when they close.
    cold: HashSet<PathBuf>,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|p| p.into_inner())
    }
}

/// Held by a device while it is connected.
struct Connected(Arc<Shared>);

impl Drop for Connected {
    fn drop(&mut self) {
        self.0.lock().open -= 1;
        self.0.changed.notify_all();
    }
}

/// Held while a search is under way.
struct Searching(Arc<Shared>);

impl Drop for Searching {
    fn drop(&mut self) {
        self.0.lock().searching = false;
    }
}

impl Workers {
    /// Workers in `directory`, which must hold `regain-device`.
    pub fn new(directory: impl AsRef<Path>, simulate: bool) -> Result<Self> {
        let directory = directory.as_ref();
        let directory = std::fs::canonicalize(directory)
            .with_context(|| format!("The worker folder {} is missing", directory.display()))?;
        let workers = Self {
            directory,
            simulate,
            sdk: None,
            shared: Arc::default(),
        };
        if !workers.executable().is_file() {
            bail!(
                "{} is missing. Build it with `cargo build -p capture-driver-regain`, which puts \
                 it beside psf-capture",
                workers.executable().display()
            );
        }
        Ok(workers)
    }

    /// Workers beside the running executable.
    pub fn beside_executable(simulate: bool) -> Result<Self> {
        let exe = std::env::current_exe().context("The daemon cannot find its own executable")?;
        let directory = exe
            .parent()
            .context("The daemon's executable has no folder")?;
        Self::new(directory, simulate)
    }

    /// Takes the ZWO SDK's library from `sdk`, not from where it is found.
    pub fn with_sdk(mut self, sdk: Option<PathBuf>) -> Self {
        self.sdk = sdk;
        self
    }

    /// Leaves the sensor's target in this settings file when its camera
    /// closes, so that the next to open it cools it again.
    pub fn keep_cold(&self, settings: PathBuf) {
        self.shared.lock().cold.insert(settings);
    }

    fn stays_cold(&self, settings: Option<&PathBuf>) -> bool {
        settings.is_some_and(|file| self.shared.lock().cold.contains(file))
    }

    fn searching(&self) -> bool {
        self.shared.lock().searching
    }

    /// Counts a device as connected. Fails while a search is under way.
    fn connected(&self) -> Result<Connected> {
        let mut inner = self.shared.lock();
        if inner.searching {
            bail!("{SEARCHING}");
        }
        inner.open += 1;
        Ok(Connected(self.shared.clone()))
    }

    /// Has every device let go, and waits until they have.
    fn search(&self) -> Result<Searching> {
        let mut inner = self.shared.lock();
        if inner.searching {
            bail!("A search is under way already");
        }
        inner.searching = true;
        let searching = Searching(self.shared.clone());
        let deadline = Instant::now() + LET_GO;
        while inner.open > 0 {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                // or its drop would wait for this lock
                drop(inner);
                bail!("A device did not let go for the search");
            }
            let woken = self.shared.changed.wait_timeout(inner, left);
            inner = woken.unwrap_or_else(|p| p.into_inner()).0;
        }
        drop(inner);
        Ok(searching)
    }

    /// The ZWO SDK's library: the one that was given, or the one beside the
    /// worker, or N.I.N.A.'s.
    fn sdk(&self) -> PathBuf {
        if let Some(sdk) = &self.sdk {
            return sdk.clone();
        }
        let beside = self.directory.join(ZWO_LIBRARY);
        if beside.is_file() || !cfg!(all(windows, target_arch = "x86_64")) {
            return beside;
        }
        let nina = std::env::var_os("ProgramFiles").map(|programs| {
            Path::new(&programs)
                .join("N.I.N.A. - Nighttime Imaging 'N' Astronomy")
                .join(r"External\x64\ASI")
                .join(ZWO_LIBRARY)
        });
        nina.filter(|sdk| sdk.is_file()).unwrap_or(beside)
    }

    pub fn simulate(&self) -> bool {
        self.simulate
    }

    /// Camera and accessory workers all inherit this flag. A mount
    /// selects its own simulator with its address.
    fn backend(&self) -> Backend {
        if self.simulate {
            Backend::Simulator
        } else {
            Backend::Regain
        }
    }

    /// How regain's camera session starts them. `needs_sdk` says that the
    /// ZWO SDK has to be there.
    fn regain(&self, needs_sdk: bool) -> Result<regain_core::Runtime> {
        let sdk = self.sdk();
        if needs_sdk && !self.simulate && !sdk.is_file() {
            let sdk = sdk.display().to_string();
            // Windows' own mark of a canonical path
            bail!("The ZWO SDK is not at {}", sdk.trim_start_matches(r"\\?\"));
        }
        Ok(regain_core::Runtime {
            directory: self.directory.clone(),
            sdk,
            simulate: self.simulate,
            sdk_simulation: None,
        })
    }

    pub fn executable(&self) -> PathBuf {
        self.directory
            .join(format!("{WORKER}{}", std::env::consts::EXE_SUFFIX))
    }
}

/// Why a device is lost while a search is under way.
const SEARCHING: &str = "It was let go to look for equipment";

/// The computer's serial ports.
pub fn serial_ports() -> Result<Vec<FoundPort>> {
    use serialport::SerialPortType;
    let ports = serialport::available_ports().context("Could not list the serial ports")?;
    let ports = ports.into_iter().map(|port| {
        let what = match port.port_type {
            SerialPortType::UsbPort(usb) => {
                let known = [usb.manufacturer, usb.product, usb.serial_number];
                let known: Vec<_> = known.into_iter().flatten().collect();
                format!("USB {:04x}:{:04x} {}", usb.vid, usb.pid, known.join(", "))
            }
            SerialPortType::BluetoothPort => "Bluetooth".into(),
            SerialPortType::PciPort => "built in".into(),
            SerialPortType::Unknown => "unknown".into(),
        };
        FoundPort {
            port: port.port_name,
            what,
        }
    });
    Ok(ports.collect())
}

/// Looks for cameras, through the vendor's SDK and through regain's Direct
/// USB, for the EAF and EFW, and for serial ports. The SDK opens each
/// camera to see what it is. So the devices of `workers` let go of theirs
/// first, and connect them again after it.
pub fn search(workers: &Workers) -> Result<FoundEquipment> {
    let runtime = runtime()?;
    let _searching = workers.search()?;
    let cameras = |direct_usb: bool| {
        let regain = workers.regain(!direct_usb)?;
        let token = regain_core::CancellationToken::new();
        let found = runtime.block_on(regain.list(direct_usb, camera::diagnostics(), &token))?;
        let names = found
            .as_array()
            .context("The worker's list makes no sense")?;
        let names = names.iter().filter_map(|camera| camera["name"].as_str());
        let found = names.map(|model| FoundCamera {
            model: model.into(),
            direct_usb,
        });
        anyhow::Ok(found.collect::<Vec<_>>())
    };
    let accessories = |kind: &str| {
        let mut command = std::process::Command::new(workers.executable());
        command.args(["zwo", kind, "list-details"]);
        if workers.simulate() {
            command.arg("--simulate");
        }
        let output = command.output().context("Could not start the worker")?;
        if !output.status.success() {
            let said = String::from_utf8_lossy(&output.stderr);
            bail!("{}", said.trim().trim_start_matches("Error: "));
        }
        let found: Vec<serde_json::Value> = serde_json::from_slice(&output.stdout)?;
        let serials = found.iter().map(|one| one["identity"]["serial"].as_str());
        Ok(serials.flatten().map(str::to_owned).collect::<Vec<_>>())
    };
    let mut problems = Vec::new();
    let mut problem = |what: &str, e: anyhow::Error| problems.push(format!("{what}: {e:#}"));
    let mut found = FoundEquipment::default();
    for (direct_usb, what) in [
        (false, "Cameras, by the maker's library"),
        (true, "Cameras, by Direct USB"),
    ] {
        match cameras(direct_usb) {
            Ok(more) => found.cameras.extend(more),
            Err(e) => problem(what, e),
        }
    }
    match accessories("eaf") {
        Ok(serials) => found.focusers = serials,
        Err(e) => problem("ZWO EAF", e),
    }
    match accessories("efw") {
        Ok(serials) => found.filter_wheels = serials,
        Err(e) => problem("ZWO EFW", e),
    }
    match serial_ports() {
        Ok(ports) => found.serial_ports = ports,
        Err(e) => problem("Serial ports", e),
    }
    found.problems = problems;
    Ok(found)
}

/// A runtime for one device's regain calls, with one thread of its own.
fn runtime() -> Result<tokio::runtime::Runtime> {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .thread_name("regain")
        .enable_all()
        .build()
        .context("Could not start a runtime for the device")
}
