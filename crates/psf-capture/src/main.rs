//! `psf-capture`: the daemon and its subcommands.

use anyhow::{Context, Result, bail};
use capture_device::{OwnerConfig, Rig};
use capture_server::AppState;
use capture_types::DeviceId;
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
        /// Adds simulated devices: regain's simulated iOptron mount and a
        /// guide camera drawing synthetic stars.
        #[arg(long)]
        simulate: bool,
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

fn build_rig(simulate: bool, mount_state: Option<PathBuf>) -> Result<Rig> {
    let mut rig = Rig::new();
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
            Box::new(capture_driver_sim::SimCamera::default()),
            OwnerConfig::default(),
        )?;
    }
    Ok(rig)
}

async fn run(listen: SocketAddr, simulate: bool, mount_state: Option<PathBuf>) -> Result<()> {
    check_listen(listen)?;
    let rig = Arc::new(build_rig(simulate, mount_state)?);
    let listener = tokio::net::TcpListener::bind(listen)
        .await
        .with_context(|| format!("Could not listen on {listen}"))?;
    tracing::info!(address = %listener.local_addr()?, devices = rig.devices().len(), "serving");
    let state = AppState {
        rig: rig.clone(),
        version: VERSION,
    };
    capture_server::serve(listener, state, async {
        let _ = tokio::signal::ctrl_c().await;
        tracing::info!("stopping");
    })
    .await?;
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
            mount_state,
        } => tokio::runtime::Runtime::new()?.block_on(run(listen, simulate, mount_state)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serves_loopback_only() {
        assert!(check_listen(DEFAULT_LISTEN.parse().unwrap()).is_ok());
        assert!(check_listen("[::1]:7340".parse().unwrap()).is_ok());
        assert!(check_listen("0.0.0.0:7340".parse().unwrap()).is_err());
        assert!(check_listen("192.168.1.20:7340".parse().unwrap()).is_err());
    }

    #[test]
    fn the_simulated_rig_has_a_mount_and_a_guide_camera() {
        let rig = build_rig(true, None).unwrap();
        let ids: Vec<_> = rig.devices().iter().map(|d| d.id().0.clone()).collect();
        assert_eq!(ids, ["mount", "guide-camera"]);
        assert!(rig.shutdown(Duration::from_secs(2)).is_empty());
        assert!(build_rig(false, None).unwrap().devices().is_empty());
    }

    #[test]
    fn the_command_line_parses() {
        Cli::try_parse_from(["psf-capture", "run", "--simulate"]).unwrap();
        Cli::try_parse_from(["psf-capture", "run", "--listen", "127.0.0.1:9000"]).unwrap();
        assert!(Cli::try_parse_from(["psf-capture", "run", "--listen", "nowhere"]).is_err());
    }
}
