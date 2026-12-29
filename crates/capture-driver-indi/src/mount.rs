//! The driver's epoch-of-date vector is the only slew target. Never
//! send coordinates until ON_COORD_SET confirms TRACK (never SYNC).
use crate::{
    Result,
    link::{Link, TICK, failed, uncertain},
};
use capture_device::{DeviceError, Interrupt, frame::now_ms, telescope};
use capture_types::{
    DeviceCommand, GuideDirection, Homing, MountControls, MountState, PierSide, PositionState,
};
use std::time::{Duration, Instant};

const EOD: &str = "EQUATORIAL_EOD_COORD";
const MODE: &str = "ON_COORD_SET";
const TRACK: &str = "TELESCOPE_TRACK_STATE";
const PARK: &str = "TELESCOPE_PARK";
const STOP: &str = "TELESCOPE_ABORT_MOTION";
const PIER: &str = "TELESCOPE_PIER_SIDE";
const NS: &str = "TELESCOPE_TIMED_GUIDE_NS";
const WE: &str = "TELESCOPE_TIMED_GUIDE_WE";
const ACK: Duration = Duration::from_secs(5);
pub const REQUIRED: &[&str] = &[EOD, TRACK];

fn pair(link: &Link, name: &str, yes: &str, no: &str) -> Option<bool> {
    let (a, b) = (link.on(name, yes), link.on(name, no));
    (a != b).then_some(a)
}
fn moving(link: &Link) -> bool {
    [EOD, PARK, "TELESCOPE_MOTION_NS", "TELESCOPE_MOTION_WE"]
        .iter()
        .any(|k| link.prop(k).is_ok_and(|p| p.busy()))
}
fn controls(link: &Link) -> MountControls {
    let abort = link.writable(STOP, "ABORT");
    MountControls {
        abort,
        track_before_slew: false,
        park: abort && link.writable(PARK, "PARK"),
        unpark: link.writable(PARK, "UNPARK"),
        slew: abort
            && link.writable(EOD, "RA")
            && link.writable(EOD, "DEC")
            && (link.writable(MODE, "TRACK") || link.on(MODE, "TRACK")),
        track: link.writable(TRACK, "TRACK_ON") && link.writable(TRACK, "TRACK_OFF"),
    }
}
fn guide_rate(link: &Link) -> Option<f64> {
    let ns = link.number("GUIDE_RATE", "GUIDE_RATE_NS").ok()?;
    let we = link.number("GUIDE_RATE", "GUIDE_RATE_WE").ok()?;
    (ns > 0. && (ns - we).abs() < 0.0001).then_some(ns)
}
fn can_guide(link: &Link) -> bool {
    [
        (NS, "TIMED_GUIDE_N"),
        (NS, "TIMED_GUIDE_S"),
        (WE, "TIMED_GUIDE_W"),
        (WE, "TIMED_GUIDE_E"),
    ]
    .iter()
    .all(|&(v, k)| link.writable(v, k))
}

pub fn state(link: &mut Link, name: &str, longitude: Option<f64>) -> Result<MountState> {
    let mut sample = vec![EOD, TRACK];
    if link.has(PARK) {
        sample.push(PARK);
    }
    if link.has(PIER) {
        sample.push(PIER);
    }
    link.sample(&sample)?;
    let ra_hours = link.number(EOD, "RA")?;
    let ra_hours = if ra_hours == 24. { 0. } else { ra_hours };
    let dec_degrees = link.number(EOD, "DEC")?;
    if !telescope::valid(ra_hours, dec_degrees) {
        return Err(failed("Check mount coordinates"));
    }
    let tracking =
        pair(link, TRACK, "TRACK_ON", "TRACK_OFF").ok_or_else(|| failed("Check tracking state"))?;
    let slewing = moving(link);
    let parked = if link.has(PARK) && !link.prop(PARK)?.busy() {
        pair(link, PARK, "PARK", "UNPARK").ok_or_else(|| failed("Check park state"))?
    } else {
        false
    };
    let pier_side = pair(link, PIER, "PIER_EAST", "PIER_WEST")
        .map(|east| if east { PierSide::East } else { PierSide::West });
    let at = now_ms();
    let sidereal_zero_ms = longitude
        .or_else(|| link.number("GEOGRAPHIC_COORD", "LONG").ok())
        .map(|lon| capture_astro::sidereal_zero(capture_astro::local_sidereal(lon, at) / 15., at));
    let fault = sample
        .iter()
        .find(|k| link.prop(k).is_ok_and(|p| p.alert()))
        .map(|k| link.error(k).to_string());
    Ok(MountState {
        model: Some(name.into()),
        controls: Some(controls(link)),
        ra_hours,
        dec_degrees,
        tracking,
        slewing,
        parked,
        at_home: false,
        position_state: PositionState::Assumed,
        homing: Homing::None,
        can_set_home: false,
        pier_side,
        can_guide: can_guide(link),
        guide_rate: guide_rate(link),
        sidereal_zero_ms,
        fault,
    })
}

pub fn stop_if_moving(link: &mut Link) -> Result<()> {
    link.refresh()?;
    if moving(link) {
        abort(link)?;
    }
    Ok(())
}

fn abort(link: &mut Link) -> Result<()> {
    link.switch(STOP, "ABORT")?;
    let mut still = 0;
    let until = Instant::now() + ACK;
    loop {
        link.sample(&[EOD, TRACK]).map_err(uncertain)?;
        still = if !moving(link) { still + 1 } else { 0 };
        if still >= 3 {
            return Ok(());
        }
        if Instant::now() >= until {
            return Err(uncertain("Waiting for mount stop"));
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

fn start(
    link: &mut Link,
    property: &str,
    values: &[(&str, String)],
    stop: &Interrupt,
    accepted: impl Fn(&Link) -> bool,
) -> Result<()> {
    stop.check()?;
    let rev = link.issue(property, values)?;
    let until = Instant::now() + ACK;
    loop {
        if stop.is_raised() {
            abort(link).map_err(uncertain)?;
            return Err(DeviceError::Aborted("Mount stopped".into()));
        }
        if link.updated(property, rev)? && accepted(link) {
            return Ok(());
        }
        if Instant::now() >= until {
            return Err(uncertain(format!("Check {property}")));
        }
        link.pump(TICK).map_err(uncertain)?;
    }
}

fn pulse(link: &mut Link, direction: GuideDirection, ms: u32, stop: &Interrupt) -> Result<()> {
    let (axis, active, other) = match direction {
        GuideDirection::North => (NS, "TIMED_GUIDE_N", "TIMED_GUIDE_S"),
        GuideDirection::South => (NS, "TIMED_GUIDE_S", "TIMED_GUIDE_N"),
        GuideDirection::West => (WE, "TIMED_GUIDE_W", "TIMED_GUIDE_E"),
        GuideDirection::East => (WE, "TIMED_GUIDE_E", "TIMED_GUIDE_W"),
    };
    if link.prop(axis)?.busy() {
        return Err(DeviceError::Rejected("Guide pulse in progress".into()));
    }
    let range = link
        .prop(axis)?
        .get(active)
        .ok_or_else(|| failed("Missing guide direction"))?;
    if range.min.is_some_and(|m| m > ms as f64) || range.max.is_some_and(|m| m < ms as f64) {
        return Err(DeviceError::Rejected("Check pulse duration".into()));
    }
    stop.check()?;
    let duration = Duration::from_millis(ms.into());
    let at = Instant::now();
    let rev = link.issue(axis, &[(active, ms.to_string()), (other, "0".into())])?;
    link.wait_for(axis, rev, ACK + duration, None, true)?;
    // Some devices acknowledge receipt immediately. Pulses are bounded.
    std::thread::sleep(duration.saturating_sub(at.elapsed()));
    Ok(())
}

pub fn command(
    link: &mut Link,
    name: &str,
    longitude: Option<f64>,
    cmd: &DeviceCommand,
    stop: &Interrupt,
) -> Result<()> {
    use DeviceCommand::*;
    if matches!(cmd, Abort {}) {
        if !controls(link).abort {
            return Err(DeviceError::Rejected("No mount abort".into()));
        }
        return abort(link);
    }
    if matches!(cmd, Tracking { enabled: false }) {
        return start(link, TRACK, &[("TRACK_OFF", "On".into())], stop, |l| {
            l.on(TRACK, "TRACK_OFF")
        });
    }
    let now = state(link, name, longitude)?;
    telescope::check(&now, cmd)?;
    match *cmd {
        Tracking { enabled: true } if now.tracking => Ok(()),
        Tracking { enabled: true } => start(link, TRACK, &[("TRACK_ON", "On".into())], stop, |l| {
            l.on(TRACK, "TRACK_ON")
        }),
        Park {} if now.parked => Ok(()),
        Unpark {} if !now.parked => Ok(()),
        Park {} => start(link, PARK, &[("PARK", "On".into())], stop, |l| {
            l.on(PARK, "PARK") || moving(l)
        }),
        Unpark {} => start(link, PARK, &[("UNPARK", "On".into())], stop, |l| {
            l.on(PARK, "UNPARK")
        }),
        Slew {
            ra_hours,
            dec_degrees,
        } => {
            stop.check()?;
            if link.writable(MODE, "TRACK") {
                link.switch(MODE, "TRACK")?;
            } else {
                link.sample(&[MODE])?;
            }
            if !link.on(MODE, "TRACK") || link.on(MODE, "SYNC") || link.on(MODE, "SLEW") {
                return Err(DeviceError::Rejected(
                    "Set INDI coordinate mode to Track".into(),
                ));
            }
            let fields = [
                ("RA", ra_hours.to_string()),
                ("DEC", dec_degrees.to_string()),
            ];
            start(link, EOD, &fields, stop, |l| {
                moving(l)
                    || (l
                        .number(EOD, "RA")
                        .is_ok_and(|ra| (ra - ra_hours).abs() < 0.001)
                        && l.number(EOD, "DEC")
                            .is_ok_and(|dec| (dec - dec_degrees).abs() < 0.01))
            })
        }
        PulseGuide {
            direction,
            milliseconds,
        } => pulse(link, direction, milliseconds, stop),
        _ => Err(capture_device::not_for(
            capture_types::DeviceClass::Mount,
            cmd,
        )),
    }
}
