//! regain's device worker, for the devices PSF Capture drives through it.
//!
//! regain's camera session and accessory drivers start a worker named
//! `regain-device` and talk to it on its pipes. This one is built from the
//! regain revision the workspace pins, so it always matches the session
//! that drives it. It carries only the backends capture uses: ZWO and QHY
//! cameras (SDK and Direct USB), the EAF, EFW, OFP2, USB port recovery, and mounts.

use anyhow::{Result, bail};
use std::process::ExitCode;

fn main() -> ExitCode {
    let result = run();
    regain_zwo::asi::flush_diagnostics();
    if let Err(e) = result {
        // on one line, which the daemon shows as the reason
        eprintln!("Error: {e:#}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

fn run() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let vendor = args.next().unwrap_or_default();
    if vendor == "usb" {
        return regain_transport::usb::run(args.collect());
    }
    let device = args.next().unwrap_or_default();
    let rest: Vec<String> = args.collect();
    match (vendor.as_str(), device.as_str()) {
        ("zwo", "camera-sdk") => regain_zwo::asi::sdk::run(rest),
        ("zwo", "camera-direct") => regain_zwo::asi::direct::run(rest),
        ("deepskydad", "ofp2") => regain_deepskydad::ofp2::worker::run(rest),
        ("qhy", "camera-sdk") => regain_qhy::sdk::run(rest),
        #[cfg(windows)]
        ("qhy", "camera-direct") => regain_qhy::direct::run(rest),
        ("zwo", "efw" | "eaf") => {
            regain_zwo::accessories::worker::run(std::iter::once(device).chain(rest).collect())
        }
        ("zwo", "mount") => regain_zwo::mount::worker::run(rest),
        ("ioptron", "mount") => regain_ioptron::worker::run(rest),
        ("skywatcher", "mount") => regain_skywatcher::worker::run(rest),
        ("10micron", "mount") => regain_10micron::worker::run(rest),
        _ => bail!(
            "PSF Capture's regain worker\nUsage: regain-device zwo camera-sdk|camera-direct|efw|eaf \
             [arguments]\n       regain-device qhy camera-sdk|camera-direct [arguments]\n       \
             regain-device zwo|ioptron|skywatcher|10micron mount status|serve \
             --port PATH|--tcp HOST:PORT [--baud N] [--site LAT,LON] [--state PATH]\n       \
             regain-device deepskydad ofp2 list-details|status|serve [--serial USB_SERIAL]\n       \
             regain-device usb reset|cycle TARGET"
        ),
    }
}
