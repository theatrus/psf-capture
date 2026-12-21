//! regain's device worker, for the devices PSF Capture drives through it.
//!
//! regain's camera session and accessory drivers start a worker named
//! `regain-device` and talk to it on its pipes. This one is built from the
//! regain revision the workspace pins, so it always matches the session
//! that drives it. It carries only the backends capture uses: ZWO cameras
//! (SDK and Direct USB), the EAF and EFW, and USB port recovery.

use anyhow::{Result, bail};

fn main() -> Result<()> {
    let result = run();
    regain_zwo::asi::flush_diagnostics();
    result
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
        ("zwo", "efw" | "eaf") => {
            regain_zwo::accessories::worker::run(std::iter::once(device).chain(rest).collect())
        }
        _ => bail!(
            "PSF Capture's regain worker\nUsage: regain-device zwo camera-sdk|camera-direct|efw|eaf \
             [arguments]\n       regain-device usb reset|cycle TARGET"
        ),
    }
}
