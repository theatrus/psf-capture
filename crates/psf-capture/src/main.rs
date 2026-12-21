//! `psf-capture`: the daemon and its subcommands.

use anyhow::{Context, Result, bail};
use capture_device::{BacklashConfig, Compensated, OwnerConfig, Rig};
use capture_driver_sim::{Defocus, FocusLink, SimCamera, SimFilterWheel, SimFocuser};
use capture_server::AppState;
use capture_store::Journal;
use capture_types::{DeviceId, FocusDirection, JournalRecord};
use clap::{Parser, Subcommand};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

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
    Run {
        /// The address to serve the API on. Loopback only until accounts
        /// exist.
        #[arg(long, default_value = DEFAULT_LISTEN)]
        listen: SocketAddr,
        /// Adds simulated devices: regain's simulated iOptron mount, a
        /// guide camera, and a main camera, focuser and filter wheel. The
        /// focuser's drive has backlash, and the main camera's stars blur
        /// with its focus.
        #[arg(long)]
        simulate: bool,
        /// Where the daemon keeps its journal. Defaults to a psf-capture
        /// folder in the user's local application data.
        #[arg(long)]
        data_dir: Option<PathBuf>,
        /// Where the mount keeps its position state between runs.
        #[arg(long)]
        mount_state: Option<PathBuf>,
    },
}

/// No accounts yet, so a command could come from anyone who reaches the
/// port: serve loopback only.
fn check_listen(listen: SocketAddr) -> Result<()> {
    if !listen.ip().is_loopback() {
        bail!(
            "{listen} is not a loopback address. PSF Capture has no accounts yet, and anyone who \
             reached it could move the mount; serve 127.0.0.1 or [::1]"
        );
    }
    Ok(())
}

/// The simulated focuser: travel, slack and where focus lies.
const SIM_FOCUSER_MAX: i32 = 50_000;
const SIM_FOCUSER_START: i32 = 25_000;
const SIM_FOCUSER_BACKLASH: i32 = 40;
const SIM_BEST_FOCUS: i32 = 25_300;

fn build_rig(journal: Arc<Journal>, simulate: bool, mount_state: Option<PathBuf>) -> Result<Rig> {
    let mut rig = Rig::new(journal);
    if simulate {
        rig.add(
            DeviceId::new("mount"),
            Box::new(capture_driver_regain::RegainMount::simulated_ioptron(
                mount_state,
            )?),
            OwnerConfig::default(),
        )?;
        rig.add(
            DeviceId::new("guide-camera"),
            Box::new(SimCamera::default()),
            OwnerConfig::default(),
        )?;
        let link = FocusLink::default();
        rig.add(
            DeviceId::new("main-camera"),
            Box::new(SimCamera::new(800, 600).with_defocus(
                "Simulated main camera",
                Defocus {
                    link: link.clone(),
                    best: SIM_BEST_FOCUS,
                    sigma_per_step: 0.01,
                },
            )),
            OwnerConfig::default(),
        )?;
        rig.add(
            DeviceId::new("focuser"),
            Box::new(Compensated::new(
                Box::new(SimFocuser::new(
                    SIM_FOCUSER_START,
                    SIM_FOCUSER_MAX,
                    SIM_FOCUSER_BACKLASH,
                    link,
                )),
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

fn open_journal(data_dir: Option<PathBuf>) -> Result<(PathBuf, Journal)> {
    let dir = match data_dir {
        Some(dir) => dir,
        None => dirs::data_local_dir()
            .context("This system names no local application data folder; pass --data-dir")?
            .join("psf-capture"),
    };
    std::fs::create_dir_all(&dir)
        .with_context(|| format!("Could not create the data folder {}", dir.display()))?;
    let path = dir.join("journal.sqlite");
    let journal = Journal::open(&path)
        .with_context(|| format!("Could not open the journal {}", path.display()))?;
    Ok((path, journal))
}

async fn run(
    listen: SocketAddr,
    simulate: bool,
    data_dir: Option<PathBuf>,
    mount_state: Option<PathBuf>,
) -> Result<()> {
    check_listen(listen)?;
    let (journal_path, journal) = open_journal(data_dir)?;
    tracing::info!(journal = %journal_path.display(), "journal");
    let journal = Arc::new(journal);
    journal.append(
        None,
        JournalRecord::Started {
            version: VERSION.into(),
        },
    )?;
    let rig = Arc::new(build_rig(journal, simulate, mount_state)?);
    let listener = tokio::net::TcpListener::bind(listen)
        .await
        .with_context(|| format!("Could not listen on {listen}"))?;
    tracing::info!(address = %listener.local_addr()?, devices = rig.devices().len(), "serving");
    let state = AppState::new(rig.clone(), VERSION);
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
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .init();
    match Cli::parse().command {
        Command::Run {
            listen,
            simulate,
            data_dir,
            mount_state,
        } => tokio::runtime::Runtime::new()?.block_on(run(listen, simulate, data_dir, mount_state)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn serves_loopback_only() {
        assert!(check_listen(DEFAULT_LISTEN.parse().unwrap()).is_ok());
        assert!(check_listen("[::1]:7340".parse().unwrap()).is_ok());
        assert!(check_listen("0.0.0.0:7340".parse().unwrap()).is_err());
        assert!(check_listen("192.168.1.20:7340".parse().unwrap()).is_err());
    }

    fn memory() -> Arc<Journal> {
        Arc::new(Journal::in_memory().unwrap())
    }

    #[test]
    fn the_simulated_rig_has_each_class_phase_0_needs() {
        let rig = build_rig(memory(), true, None).unwrap();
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
            build_rig(memory(), false, None)
                .unwrap()
                .devices()
                .is_empty()
        );
    }

    #[test]
    fn the_journal_goes_in_the_data_folder() {
        let dir = std::env::temp_dir().join(format!("psf-capture-main-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (path, journal) = open_journal(Some(dir.join("nested"))).unwrap();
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
    }
}
