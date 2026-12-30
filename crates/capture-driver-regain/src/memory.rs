//! Keep Regain's position file private to the selected controller. Regain
//! owns its contents and atomic replacements. Capture binds the pathname
//! before handing it to a worker, including the watchdog's worker.
use crate::{MountAddress, MountSelection};
use anyhow::{Context, Result, ensure};
use capture_device::Rig;
use capture_types::{MountConnection, MountMake};
use regain_mount::PositionState;
use serde::Deserialize;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};

/// Check the required fields explicitly. Regain accepts old partial
/// records by defaulting a missing position to Assumed.
#[derive(Debug, Deserialize)]
struct Saved {
    position_state: PositionState,
    at_home: bool,
    #[serde(rename = "homing")]
    _homing: bool,
    #[serde(rename = "driver")]
    _driver: serde_json::Value,
}

#[derive(Debug)]
pub(crate) struct Memory {
    state: PathBuf,
    binding: PathBuf,
    profile: String,
}

impl MountSelection {
    fn profile(&self) -> Result<String> {
        let connection = match &self.address {
            MountAddress::Serial(port) => MountConnection::Serial {
                port: port.clone(),
                baud: self.baud,
            },
            MountAddress::Tcp(address) => MountConnection::Network {
                address: address.clone(),
            },
            MountAddress::Simulation => MountConnection::Simulated {},
        };
        profile(self.make, &connection)
    }

    /// An old make-only file can describe a different controller. Keep it
    /// intact. A changed connection starts with a fresh reference check.
    pub fn state_in(&self, folder: &Path) -> Result<Option<PathBuf>> {
        if self.address == MountAddress::Simulation {
            return Ok(None);
        }
        let legacy = crate::state_file(self.make);
        let prefix = legacy.trim_end_matches(".json");
        Ok(Some(
            folder.join(format!("{prefix}-{}.json", self.profile()?)),
        ))
    }

    pub(crate) fn bind(&self) -> Result<Option<Memory>> {
        let simulated = self.address == MountAddress::Simulation;
        match &self.state {
            Some(path) => Memory::open(path, self.profile()?, simulated).map(Some),
            None if simulated => Ok(None),
            None => anyhow::bail!("Choose a mount state file"),
        }
    }
}

fn profile(make: MountMake, connection: &MountConnection) -> Result<String> {
    Ok(Rig::mount_fingerprint(&serde_json::to_vec(&(
        make, connection,
    ))?))
}

fn create(path: &Path, body: &[u8]) -> Result<()> {
    let mut file = File::create_new(path)?;
    file.write_all(body)?;
    file.sync_all()?;
    Ok(())
}

fn regular(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.into()),
        Ok(m) => {
            ensure!(
                m.is_file() && m.len() < 1024 * 1024,
                "Invalid mount state file"
            );
            Ok(true)
        }
    }
}

impl Memory {
    pub(crate) fn simulated(path: &Path) -> Result<Self> {
        let key = profile(MountMake::Ioptron, &MountConnection::Simulated {})?;
        Self::open(path, key, true)
    }

    fn open(path: &Path, profile: String, simulated: bool) -> Result<Self> {
        ensure!(path.to_str().is_some(), "Use a UTF-8 mount state path");
        ensure!(
            !path
                .extension()
                .is_some_and(|s| s.eq_ignore_ascii_case("tmp")),
            "Use a .json mount state file"
        );
        let mut name = path.as_os_str().to_owned();
        name.push(".connection");
        let this = Self {
            state: path.to_owned(),
            binding: name.into(),
            profile,
        };
        let present = regular(path)?;
        if regular(&this.binding)? {
            this.check_binding()?;
        } else {
            ensure!(
                !present,
                "Unbound mount file. Choose a new --mount-state file"
            );
            create(&this.binding, this.profile.as_bytes())?;
        }
        // The worker writes through this sibling. Do not follow a link
        // or let a second state file use it as its own durable record.
        regular(&path.with_extension("tmp"))?;
        if !present && simulated {
            // A new simulator has no previous at-home reading. Let its
            // guard record the simulator's actual starting position.
            return Ok(this);
        }
        if !present {
            // A missing reference never means a known position. Regain
            // can establish one itself when the mount has absolute encoders.
            let state = PositionState::Unknown;
            create(
                path,
                &serde_json::to_vec(&serde_json::json!({
                    "position_state": state, "at_home": false, "homing": false, "driver": null
                }))?,
            )?;
        }
        this.read()?;
        Ok(this)
    }

    fn check_binding(&self) -> Result<()> {
        ensure!(
            regular(&self.binding)? && fs::read(&self.binding)? == self.profile.as_bytes(),
            "Mount file belongs to another connection. Choose a new --mount-state file"
        );
        Ok(())
    }

    fn read(&self) -> Result<Saved> {
        ensure!(regular(&self.state)?, "Mount state file missing");
        serde_json::from_slice(&fs::read(&self.state)?).context("Check the mount state file")
    }

    /// The guard reports failed writes on stderr and continues. Check
    /// that the durable safety fields actually followed this status.
    pub(crate) fn verify(&self, status: &regain_mount::Status) -> Result<()> {
        self.check_binding()?;
        let saved = self.read()?;
        ensure!(
            saved.position_state == status.position_state && saved.at_home == status.at_home,
            "Mount position was not saved. Check the data disk"
        );
        Ok(())
    }
}

// This records a successful response to both commands. It is not an
// independent measurement of controller time. An incomplete pair must
// survive a lost worker, daemon or computer.
#[derive(Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
struct SetupStamp {
    profile: String,
    latitude: f64,
    longitude: f64,
    at_ms: u64,
    accepted: bool,
}

impl Memory {
    fn site_path(&self) -> PathBuf {
        let mut name = self.state.as_os_str().to_owned();
        name.push(".site");
        name.into()
    }

    fn setup(&self) -> Result<Option<SetupStamp>> {
        let path = self.site_path();
        if !regular(&path)? {
            return Ok(None);
        }
        let saved: SetupStamp =
            serde_json::from_slice(&fs::read(path)?).context("Check the mount site file")?;
        ensure!(
            saved.profile == self.profile,
            "Mount site belongs to another connection"
        );
        ensure!(
            saved.at_ms <= capture_device::frame::now_ms(),
            "Check the computer clock"
        );
        Ok(Some(saved))
    }

    pub(crate) fn check_setup(&self, site: regain_mount::Site) -> Result<()> {
        let saved = self
            .setup()?
            .context("Set mount site and time with tracking stopped")?;
        ensure!(
            saved.accepted,
            "Mount setup interrupted. Reconnect with tracking stopped"
        );
        ensure!(
            (saved.latitude - site.latitude).abs() < 1e-9
                && (saved.longitude - site.longitude).abs() < 1e-9,
            "Site changed. Reconnect with tracking stopped"
        );
        Ok(())
    }

    pub(crate) fn record_setup(&self, site: regain_mount::Site, accepted: bool) -> Result<()> {
        self.check_binding()?;
        self.setup()?;
        let path = self.site_path();
        let dir = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let mut temp = tempfile::NamedTempFile::new_in(dir)?;
        serde_json::to_writer(
            &mut temp,
            &SetupStamp {
                profile: self.profile.clone(),
                at_ms: capture_device::frame::now_ms(),
                latitude: site.latitude,
                longitude: site.longitude,
                accepted,
            },
        )?;
        temp.as_file().sync_all()?;
        temp.persist(&path).map_err(|e| e.error)?;
        #[cfg(unix)]
        File::open(dir)?.sync_all()?;
        Ok(())
    }
}
