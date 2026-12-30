//! Standard INDI CCD properties, in unbinned hardware coordinates.
//! <https://docs.indilib.org/drivers/standard-properties/>
use crate::{
    Result, image,
    link::{Link, TICK, failed, uncertain},
};
use capture_device::{DeviceError, Frame, Interrupt, Sensor, Shot, frame::now_ms, not_for};
use capture_types::{
    CameraModes, CameraSetting, CameraState, Cooler, DeviceClass, DeviceCommand, ExposureSettings,
    ImageType, Readout, RegionLimits,
};
use std::time::{Duration, Instant};

const EXPOSURE: &str = "CCD_EXPOSURE";
const DURATION: &str = "CCD_EXPOSURE_VALUE";
const ABORT: &str = "CCD_ABORT_EXPOSURE";
const INFO: &str = "CCD_INFO";
const FRAME: &str = "CCD_FRAME";
const BIN: &str = "CCD_BINNING";
const TYPE: &str = "CCD_FRAME_TYPE";
const TEMP: &str = "CCD_TEMPERATURE";
const CELSIUS: &str = "CCD_TEMPERATURE_VALUE";
const COOLER: &str = "CCD_COOLER";
const LIMIT: Duration = Duration::from_secs(5);

fn reject(s: impl Into<String>) -> DeviceError {
    DeviceError::Rejected(s.into())
}

fn limits(link: &Link, name: &str, key: &str) -> Option<(i32, i32)> {
    if !link.writable(name, key) {
        return None;
    }
    let p = link.prop(name).ok()?.get(key)?;
    let (min, max) = (p.min?.ceil(), p.max?.floor());
    (min <= max && min >= i32::MIN as f64 && max <= i32::MAX as f64)
        .then_some((min as i32, max as i32))
}
fn control(link: &Link, name: &str, key: &str) -> Option<CameraSetting> {
    let (min, max) = limits(link, name, key)?;
    let value = link.number(name, key).ok()?;
    (value.fract() == 0. && (min..=max).contains(&(value as i32))).then_some(CameraSetting {
        min,
        max,
        value: value as i32,
    })
}
fn cooler(link: &Link) -> Option<Cooler> {
    let (min_c, max_c) = limits(link, TEMP, CELSIUS)?;
    if !link.writable(COOLER, "COOLER_OFF") || !link.writable(COOLER, "COOLER_ON") {
        return None;
    }
    let power_percent = link
        .number("CCD_COOLER_POWER", "CCD_COOLER_VALUE")
        .ok()
        .filter(|v| (0.0..=100.).contains(v))
        .map(|v| v.round() as i32);
    Some(Cooler {
        target_c: link.target_c,
        power_percent,
        min_c,
        max_c,
    })
}
pub fn state(link: &Link, device: &str, last: Option<&Frame>) -> Result<CameraState> {
    let dimension = |key| -> Result<u32> {
        let v = link.number(INFO, key)?;
        if v.fract() != 0. || !(1.0..=u32::MAX as f64).contains(&v) {
            return Err(failed("Check CCD dimensions"));
        }
        Ok(v as u32)
    };
    let (width, height) = (dimension("CCD_MAX_X")?, dimension("CCD_MAX_Y")?);
    if width as u64 * height as u64 > 256 * 1024 * 1024
        || !link.writable(EXPOSURE, DURATION)
        || !link.has("CCD1")
    {
        return Err(failed("Check INDI camera capabilities"));
    }
    let bins = match (limits(link, BIN, "HOR_BIN"), limits(link, BIN, "VER_BIN")) {
        (Some((x, a)), Some((y, b))) => {
            let range = x.max(y).max(1)..=a.min(b).min(1024);
            if range.is_empty() {
                return Err(failed("Check binning limits"));
            }
            range.map(|n| n as u32).collect()
        }
        _ => vec![1],
    };
    let region = ["X", "Y", "WIDTH", "HEIGHT"]
        .iter()
        .all(|k| link.writable(FRAME, k))
        .then(|| RegionLimits {
            min_width: limits(link, FRAME, "WIDTH").map_or(1, |(n, _)| n.max(1) as u32),
            min_height: limits(link, FRAME, "HEIGHT").map_or(1, |(n, _)| n.max(1) as u32),
            ..Default::default()
        });
    let exposure = link.prop(EXPOSURE)?;
    Ok(CameraState {
        busy: (!exposure.alert()).then(|| exposure.busy()),
        model: Some(device.into()),
        width,
        height,
        can_abort: Some(link.writable(ABORT, "ABORT")),
        modes: CameraModes {
            bins,
            region,
            ..Default::default()
        },
        gain: control(link, "CCD_GAIN", "GAIN"),
        offset: control(link, "CCD_OFFSET", "OFFSET"),
        cooler: cooler(link),
        temperature_c: link
            .number(TEMP, CELSIUS)
            .ok()
            .filter(|_| link.prop(TEMP).is_ok_and(|p| !p.alert())),
        temperature_at_ms: link.temperature_at_ms,
        last_frame: last.map(|f| f.summary.clone()),
        ..Default::default()
    })
}

fn configure(link: &mut Link, name: &str, fields: &[(&str, i64)]) -> Result<()> {
    let matches = |link: &Link| {
        fields
            .iter()
            .all(|(key, n)| link.number(name, key).ok() == Some(*n as f64))
    };
    if link.prop(name)?.busy() {
        return Err(reject(format!("{name} busy")));
    }
    if matches(link) && !link.prop(name)?.alert() {
        return Ok(());
    }
    let values: Vec<_> = fields.iter().map(|(k, v)| (*k, v.to_string())).collect();
    let rev = link.issue(name, &values)?;
    link.wait_for(name, rev, LIMIT, None, true)?;
    if !matches(link) {
        return Err(uncertain(format!("Check {name}")));
    }
    Ok(())
}
fn controls(link: &mut Link, gain: Option<i32>, offset: Option<i32>) -> Result<()> {
    if let Some(n) = gain {
        configure(link, "CCD_GAIN", &[("GAIN", n.into())])?;
    }
    if let Some(n) = offset {
        configure(link, "CCD_OFFSET", &[("OFFSET", n.into())])?;
    }
    Ok(())
}
fn setup(link: &mut Link, read: Readout, kind: ImageType) -> Result<()> {
    if link.on("UPLOAD_MODE", "UPLOAD_LOCAL") {
        return Err(reject("Set INDI upload to Client or Both"));
    }
    if link.has("CCD_TRANSFER_FORMAT") && !link.on("CCD_TRANSFER_FORMAT", "FORMAT_FITS") {
        return Err(reject("Set INDI transfer format to FITS"));
    }
    let frame = match kind {
        ImageType::Dark => "FRAME_DARK",
        ImageType::Flat => "FRAME_FLAT",
        ImageType::Bias => "FRAME_BIAS",
        _ => "FRAME_LIGHT",
    };
    if !link.on(TYPE, frame) && (link.has(TYPE) || frame != "FRAME_LIGHT") {
        link.switch(TYPE, frame)?;
        if !link.on(TYPE, frame) {
            return Err(failed("Check CCD frame type"));
        }
    }
    let (r, b) = (read.region, i64::from(read.bin));
    if link.has(BIN) {
        configure(link, BIN, &[("HOR_BIN", b), ("VER_BIN", b)])?;
    }
    if link.has(FRAME) {
        configure(
            link,
            FRAME,
            &[
                ("X", i64::from(r.x) * b),
                ("Y", i64::from(r.y) * b),
                ("WIDTH", i64::from(r.width) * b),
                ("HEIGHT", i64::from(r.height) * b),
            ],
        )?;
    }
    Ok(())
}

fn cooling(link: &mut Link, state: &CameraState, target: Option<i32>) -> Result<()> {
    let limits = state.cooler.ok_or_else(|| reject("No cooler control"))?;
    let Some(t) = target else {
        link.switch(COOLER, "COOLER_OFF")?;
        if !link.on(COOLER, "COOLER_OFF") {
            return Err(uncertain("Check cooler"));
        }
        link.target_c = None;
        return Ok(());
    };
    if !(limits.min_c..=limits.max_c).contains(&t) {
        return Err(reject("Check target temperature"));
    }
    if !link.on(COOLER, "COOLER_ON") {
        // Some drivers keep the switch Busy while the sensor cools.
        // Wait for the new On value, not for thermal equilibrium.
        let rev = link.issue(COOLER, &[("COOLER_ON", "On".into())])?;
        let until = Instant::now() + LIMIT;
        while !link.updated(COOLER, rev)? || !link.on(COOLER, "COOLER_ON") {
            if Instant::now() >= until {
                return Err(uncertain("Check cooler"));
            }
            link.pump(TICK).map_err(uncertain)?;
        }
    }
    let rev = link.issue(TEMP, &[(CELSIUS, t.to_string())])?;
    let until = Instant::now() + LIMIT;
    while !link.updated(TEMP, rev)? {
        if Instant::now() >= until {
            return Err(uncertain("Check temperature target"));
        }
        link.pump(TICK).map_err(uncertain)?;
    }
    // The value now reports sensor temperature, not the target.
    link.target_c = Some(t);
    Ok(())
}

fn halt(link: &mut Link) -> Result<()> {
    // Abort is confirmed by the exposure vector returning to idle.
    // The switch itself may reset before the shutter stops.
    let rev = link
        .issue(ABORT, &[("ABORT", "On".into())])
        .map_err(uncertain)?;
    link.wait_for(EXPOSURE, rev, LIMIT, None, true)
        .map_err(uncertain)?;
    link.image = None;
    Ok(())
}

fn receive(link: &mut Link, shot: Shot, stop: &Interrupt) -> Result<Frame> {
    let rev = link.issue(EXPOSURE, &[(DURATION, shot.seconds.to_string())])?;
    let until = Instant::now() + Duration::from_secs_f64(shot.seconds + 45.);
    let mut acknowledged = false;
    loop {
        if link.updated(EXPOSURE, rev)? {
            let prop = link.prop(EXPOSURE)?;
            acknowledged = true;
            if prop.state == "Idle" {
                return Err(DeviceError::Aborted("Exposure stopped".into()));
            }
            if prop.state == "Ok"
                && let Some(bytes) = link.image.take()
            {
                return image::decode(&bytes, shot);
            }
        }
        if link.image.is_some() && !acknowledged {
            return Err(uncertain(
                "Image arrived before the exposure was acknowledged",
            ));
        }
        // Check for a BLOB alert even if no bytes arrived.
        link.updated("CCD1", rev)?;
        if stop.is_raised() && link.writable(ABORT, "ABORT") {
            halt(link)?;
            return Err(DeviceError::Aborted("Exposure stopped".into()));
        }
        if Instant::now() >= until {
            if link.prop(EXPOSURE)?.busy() && link.writable(ABORT, "ABORT") {
                halt(link)?;
            }
            return Err(uncertain("No complete exposure and image"));
        }
        link.pump(TICK).map_err(uncertain)?;
    }
}
fn shoot(link: &mut Link, mut shot: Shot, stop: &Interrupt) -> Result<Frame> {
    stop.check()?;
    link.expect_image(true)?;
    shot.started_at_ms = now_ms();
    let result = receive(link, shot, stop);
    let disarm = link.expect_image(false);
    let frame = result?;
    disarm.map_err(uncertain)?;
    Ok(frame)
}

pub fn command(
    link: &mut Link,
    device: &str,
    last: &mut Option<Frame>,
    cmd: &DeviceCommand,
    stop: &Interrupt,
) -> Result<()> {
    if matches!(cmd, DeviceCommand::Abort {}) {
        if !link.prop(EXPOSURE)?.busy() {
            return Ok(());
        }
        if !link.writable(ABORT, "ABORT") {
            return Err(reject("Wait for exposure"));
        }
        return halt(link);
    }
    stop.check()?;
    let state = state(link, device, last.as_ref())?;
    if link.prop(EXPOSURE)?.busy() {
        return Err(reject("Camera busy"));
    }
    let (settings, seconds, image_type) = match *cmd {
        DeviceCommand::SetCamera { gain, offset } => {
            state
                .readout(ExposureSettings {
                    gain,
                    offset,
                    ..Default::default()
                })
                .map_err(reject)?;
            return controls(link, gain, offset);
        }
        DeviceCommand::Cool { target_c } => return cooling(link, &state, Some(target_c)),
        DeviceCommand::CoolerOff {} => return cooling(link, &state, None),
        DeviceCommand::Expose {
            seconds,
            image_type,
            settings,
            ..
        } => (settings.unwrap_or_default(), seconds, image_type),
        _ => return Err(not_for(DeviceClass::Camera, cmd)),
    };
    let read = state.readout(settings).map_err(reject)?;
    let item = link
        .prop(EXPOSURE)?
        .get(DURATION)
        .ok_or_else(|| failed("Check CCD_EXPOSURE"))?;
    let min = item.min.unwrap_or(0.).max(0.);
    let max = item.max.unwrap_or(3600.).min(3600.);
    let seconds = if seconds == 0. && image_type == ImageType::Bias {
        min
    } else {
        seconds
    };
    if !(min..=max).contains(&seconds) || seconds == 0. && image_type != ImageType::Bias {
        return Err(reject(format!("Set exposure between {min:.4} and {max} s")));
    }
    setup(link, read, image_type)?;
    let gain = state.gain.map(|n| n.value);
    let offset = state.offset.map(|n| n.value);
    let shot = Shot {
        sequence: last.as_ref().map_or(1, |f| f.summary.sequence + 1),
        seconds,
        image_type,
        started_at_ms: 0,
        sensor: Sensor {
            readout: Some(read),
            model: device.into(),
            gain: settings.gain.or(gain).map(i64::from),
            offset: settings.offset.or(offset).map(i64::from),
            pixel_um: link
                .number(INFO, "CCD_PIXEL_SIZE_X")
                .ok()
                .filter(|v| *v > 0.),
            bayer: None,
            temperature_c: state.temperature_c,
            target_c: state.cooler.and_then(|c| c.target_c).map(f64::from),
        },
    };
    let result =
        controls(link, settings.gain, settings.offset).and_then(|_| shoot(link, shot, stop));
    if matches!(
        result,
        Err(DeviceError::Lost(_) | DeviceError::Uncertain(_))
    ) {
        return result.map(drop);
    }
    if settings.gain.is_some() || settings.offset.is_some() {
        if link.prop(EXPOSURE)?.busy() {
            return Err(uncertain("Check gain and offset"));
        }
        controls(link, settings.gain.and(gain), settings.offset.and(offset)).map_err(uncertain)?;
    }
    *last = Some(result?);
    Ok(())
}
