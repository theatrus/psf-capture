//! regain's native drivers as PSF Capture devices.
//!
//! - [`WorkerMount`]: a mount through its own `regain-device` worker, with
//!   regain's position guard, connected again whenever it is lost.
//!   [`RegainMount`] is the same in this process, for the simulated rig.
//! - [`RegainCamera`]: a ZWO or QHY camera through `regain-core`'s camera
//!   session, which keeps regain's recovery ladder and remembered
//!   settings. The vendor SDK or the Direct USB code runs in a
//!   `regain-device` worker process that the session supervises.
//! - [`devices`]: the cameras, focusers and wheels that are connected.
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
mod mount;
mod mount_worker;
mod worker;

pub use accessory::{RegainFilterWheel, RegainFocuser};
pub use camera::{CameraSelection, RegainCamera};
pub use mount::RegainMount;
pub use mount_worker::{MountMake, MountSelection, WorkerMount};
pub use regain_mount::Site;
pub use regain_mount::worker::Address as MountAddress;

use anyhow::{Context, Result, bail};
use std::path::{Path, PathBuf};

/// The worker executable's name, which regain fixes.
pub const WORKER: &str = "regain-device";

/// Where regain's worker executable is, and whether its devices are
/// regain's own simulators.
#[derive(Debug, Clone)]
pub struct Workers {
    directory: PathBuf,
    simulate: bool,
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

    pub fn directory(&self) -> &Path {
        &self.directory
    }

    pub fn simulate(&self) -> bool {
        self.simulate
    }

    /// How regain's camera session starts them. The ZWO SDK is not part of
    /// PSF Capture, and `needs_sdk` says that it has to be there.
    fn regain(&self, sdk: Option<PathBuf>, needs_sdk: bool) -> Result<regain_core::Runtime> {
        let library = if cfg!(windows) {
            "ASICamera2.dll"
        } else if cfg!(target_os = "macos") {
            "libASICamera2.dylib"
        } else {
            "libASICamera2.so"
        };
        let sdk = sdk.unwrap_or_else(|| self.directory.join(library));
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

/// The computer's serial ports, each with what is known of what is on it.
pub fn serial_ports() -> Result<Vec<(String, String)>> {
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
        (port.port_name, what)
    });
    Ok(ports.collect())
}

/// What can be connected, or why that is not known.
pub struct Found {
    /// What was looked for.
    pub what: &'static str,
    /// One line for each device: a camera's model, or an accessory's serial.
    pub devices: Result<Vec<String>>,
}

/// Looks for cameras, through the vendor's SDK and through regain's Direct
/// USB, and for the EAF and EFW. No camera may be in use: the SDK opens
/// each one to see what it is.
pub fn devices(workers: &Workers, sdk: Option<PathBuf>) -> Result<Vec<Found>> {
    let runtime = runtime()?;
    let cameras = |direct: bool| {
        let regain = workers.regain(sdk.clone(), !direct)?;
        let token = regain_core::CancellationToken::new();
        let found = runtime.block_on(regain.list(direct, camera::diagnostics(), &token))?;
        let names = found
            .as_array()
            .context("The worker's list makes no sense")?;
        let names = names.iter().filter_map(|camera| camera["name"].as_str());
        Ok(names.map(str::to_owned).collect())
    };
    let accessories = |kind: &str| {
        let mut command = std::process::Command::new(workers.executable());
        command.args(["zwo", kind, "list-details"]);
        if workers.simulate() {
            command.arg("--simulate");
        }
        let output = command.output().context("Could not start the worker")?;
        if !output.status.success() {
            bail!("{}", String::from_utf8_lossy(&output.stderr).trim());
        }
        let found: Vec<serde_json::Value> = serde_json::from_slice(&output.stdout)?;
        let serials = found.iter().map(|one| &one["identity"]["serial"]);
        Ok(serials
            .map(|serial| serial.as_str().unwrap_or("no serial").to_owned())
            .collect())
    };
    let found = |what, devices| Found { what, devices };
    Ok(vec![
        found("Cameras, by the vendor's SDK", cameras(false)),
        found("Cameras, by Direct USB", cameras(true)),
        found("ZWO EAF", accessories("eaf")),
        found("ZWO EFW", accessories("efw")),
    ])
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
