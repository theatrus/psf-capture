//! INDI's standard absolute focus and filter slot properties.
use crate::{
    Result,
    link::{Link, failed, uncertain},
};
use capture_device::{DeviceError, Interrupt, not_for};
use capture_types::{DeviceClass, DeviceCommand, FilterWheelState, FocuserState};
use std::time::Duration;

const POSITION: &str = "ABS_FOCUS_POSITION";
const STEPS: &str = "FOCUS_ABSOLUTE_POSITION";
const HALT: &str = "FOCUS_ABORT_MOTION";
const FILTER: &str = "FILTER_SLOT";
const SLOT: &str = "FILTER_SLOT_VALUE";

fn bounds(link: &Link, name: &str, key: &str) -> Result<(i32, i32, i32)> {
    let value = link.number(name, key)?;
    let item = link.prop(name)?.get(key).unwrap();
    let min = item.min.unwrap_or(0.);
    let max = item.max.unwrap_or(-1.);
    if !link.writable(name, key)
        || min < 0.
        || max > i32::MAX as f64
        || !(min..=max).contains(&value)
        || [value, min, max].iter().any(|n| n.fract() != 0.)
    {
        return Err(failed(format!("Check {name} limits")));
    }
    Ok((min as i32, max as i32, value as i32))
}

pub fn focuser(link: &Link) -> Result<FocuserState> {
    let (_, max_position, position) = bounds(link, POSITION, STEPS)?;
    let prop = link.prop(POSITION)?;
    if prop.alert() {
        return Err(link.error(POSITION));
    }
    Ok(FocuserState {
        temperature_compensation: None,
        can_abort: Some(link.writable(HALT, "ABORT")),
        position,
        max_position,
        moving: prop.busy(),
        temperature_c: link.number("FOCUS_TEMPERATURE", "TEMPERATURE").ok(),
        last_direction: None,
        approach: None,
        overshoot: 0,
        uncompensated: false,
    })
}
fn halt(link: &mut Link) -> Result<()> {
    if !link.prop(POSITION)?.busy() {
        return Ok(());
    }
    let rev = link.issue(HALT, &[("ABORT", "On".into())])?;
    link.wait_for(POSITION, rev, Duration::from_secs(5), None, true)
        .map_err(uncertain)
}
pub fn focus(link: &mut Link, command: &DeviceCommand, stop: &Interrupt) -> Result<()> {
    let position = match *command {
        DeviceCommand::Abort {} => return halt(link),
        DeviceCommand::MoveFocuser { position } => position,
        _ => return Err(not_for(DeviceClass::Focuser, command)),
    };
    let state = focuser(link)?;
    if state.moving {
        return Err(DeviceError::Rejected("Focuser busy".into()));
    }
    let (min, max, _) = bounds(link, POSITION, STEPS)?;
    if !(min..=max).contains(&position) {
        return Err(DeviceError::Rejected(format!(
            "Move between {min} and {max}"
        )));
    }
    if position == state.position {
        return Ok(());
    }
    stop.check()?;
    let rev = link.issue(POSITION, &[(STEPS, position.to_string())])?;
    let interrupt = state.can_abort.unwrap_or(false).then_some(stop);
    match link.wait_for(POSITION, rev, Duration::from_secs(180), interrupt, true) {
        Err(DeviceError::Aborted(_)) => {
            // Even if the first busy event is still in transit, abort the move just sent.
            link.issue(HALT, &[("ABORT", "On".into())])
                .map_err(uncertain)?;
            link.wait_for(POSITION, rev, Duration::from_secs(5), None, true)
                .map_err(uncertain)?;
            return Err(DeviceError::Aborted("Focus stopped".into()));
        }
        result => result?,
    }
    if focuser(link).map_err(uncertain)?.position != position {
        return Err(uncertain("Check focuser position"));
    }
    Ok(())
}

pub fn wheel(link: &Link, filters: &[String]) -> Result<FilterWheelState> {
    let (min, count, value) = bounds(link, FILTER, SLOT)?;
    if min != 1 || !(1..=256).contains(&count) {
        return Err(failed("Check filter count"));
    }
    let prop = link.prop(FILTER)?;
    if prop.alert() {
        return Err(link.error(FILTER));
    }
    let names = link.prop("FILTER_NAME").ok();
    let slots = if filters.is_empty() {
        (1..=count)
            .map(|n| {
                names
                    .and_then(|p| p.value(&format!("FILTER_SLOT_NAME_{n}")))
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .unwrap_or_else(|| format!("Filter {n}"))
            })
            .collect()
    } else {
        filters.to_vec()
    };
    if slots.len() != count as usize
        || slots
            .iter()
            .enumerate()
            .any(|(i, s)| s.trim().is_empty() || slots[..i].contains(s))
    {
        return Err(failed(format!("Set {count} distinct filter names")));
    }
    Ok(FilterWheelState {
        slots,
        current: (!prop.busy()).then_some((value - 1) as u32),
        moving: prop.busy(),
    })
}

pub fn select(
    link: &mut Link,
    filters: &[String],
    command: &DeviceCommand,
    stop: &Interrupt,
) -> Result<()> {
    let DeviceCommand::SelectFilter { slot } = *command else {
        return Err(not_for(DeviceClass::FilterWheel, command));
    };
    let state = wheel(link, filters)?;
    if slot as usize >= state.slots.len() {
        return Err(DeviceError::Rejected("Check filter slot".into()));
    }
    if state.moving {
        return Err(DeviceError::Rejected("Wheel busy".into()));
    }
    if state.current == Some(slot) {
        return Ok(());
    }
    stop.check()?;
    let rev = link.issue(FILTER, &[(SLOT, (slot + 1).to_string())])?;
    link.wait_for(FILTER, rev, Duration::from_secs(90), None, true)?;
    if wheel(link, filters).map_err(uncertain)?.current != Some(slot) {
        return Err(uncertain("Check filter position"));
    }
    Ok(())
}
