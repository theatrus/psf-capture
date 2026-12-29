//! Preconditions shared by the INDI and ASCOM mount adapters. Rig policy
//! and travel limits also run in the usual owner and safety paths.
use crate::{DeviceError, not_for};
use capture_types::{
    DeviceClass, DeviceCommand, Homing, LONGEST_PULSE_MS, MountState, PositionState,
};

pub fn valid(ra: f64, dec: f64) -> bool {
    (0.0..24.0).contains(&ra) && (-90.0..=90.0).contains(&dec)
}

pub fn check(state: &MountState, cmd: &DeviceCommand) -> Result<(), DeviceError> {
    use DeviceCommand::*;
    let deny = |reason: &str| Err(DeviceError::Rejected(reason.into()));
    let controls = state
        .controls
        .ok_or_else(|| DeviceError::Failed("Missing mount controls".into()))?;
    match cmd {
        Abort {} if !controls.abort => return deny("No mount abort"),
        Tracking { .. } if !controls.track => return deny("No tracking control"),
        Abort {} | Tracking { enabled: false } => return Ok(()),
        _ => {}
    }
    if state.slewing {
        return deny("Wait for slew");
    }
    if let Some(fault) = &state.fault {
        return deny(fault);
    }
    if state.position_state == PositionState::Unknown {
        return deny("Check mount position");
    }
    if state.parked && !matches!(cmd, Unpark {} | Park {}) {
        return deny("Unpark first");
    }
    match *cmd {
        Slew { .. } if !controls.slew => deny("No slew control"),
        Slew {
            ra_hours,
            dec_degrees,
        } if !valid(ra_hours, dec_degrees) => deny("Check RA and Dec"),
        Park {} if !controls.park => deny("No park control"),
        Unpark {} if !controls.unpark => deny("No unpark control"),
        FindHome {} if state.homing == Homing::None => deny("No home control"),
        PulseGuide { .. } if !state.can_guide || !state.tracking => {
            deny("Check guiding and tracking")
        }
        PulseGuide { milliseconds, .. } if !(1..=LONGEST_PULSE_MS).contains(&milliseconds) => {
            deny("Check pulse length")
        }
        Slew { .. } | Tracking { .. } | Park {} | Unpark {} | FindHome {} | PulseGuide { .. } => {
            Ok(())
        }
        _ => Err(not_for(DeviceClass::Mount, cmd)),
    }
}
