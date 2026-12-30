//! A moving field follows sidereal guide stars by shifting their lock.
//! The controller stays sidereal. This session owns every shift and pulse.
use super::{Work, mount_state};
use capture_astro::ephemeris::Ephemeris;
use capture_device::{DeviceError, frame::now_ms};
use capture_tomoshibi::{Command, command::Reply};
use capture_types::{GuideMotion, GuideSettings, PositionState};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use tomoshibi::{
    guider::{LockShift, ShiftUnits},
    transform::{GuideParity, Point},
};

const REFRESH: Duration = Duration::from_secs(5);
const MAX_CLOCK_ERROR: u64 = 2_000;
const HALF_WINDOW_MS: u64 = 10_000;

/// Horizons apparent angles are in hours of RA and degrees of Dec.
/// Take the short arc, also across 0 h. Tomoshibi accepts dRA/dt and
/// projects by cos(Dec) itself. Use the projected value for the UI.
fn rates(a: (f64, f64), b: (f64, f64), elapsed_ms: u64, dec: f64) -> (f64, f64) {
    let per_hour = 3600. * 3_600_000. / elapsed_ms as f64;
    let ra = ((b.0 - a.0 + 12.).rem_euclid(24.) - 12.) * 15.;
    (
        ra * per_hour * dec.to_radians().cos(),
        (b.1 - a.1) * per_hour,
    )
}

fn bounded(east: f64, north: f64, scale: f64, exposure: f64) -> Result<(), DeviceError> {
    let speed = east.hypot(north) / 3600.;
    if !(speed <= 1. && speed * exposure <= 0.5 * scale) {
        return Err(DeviceError::Rejected(
            "Target too fast. Shorten guide exposures or turn off Follow target".into(),
        ));
    }
    Ok(())
}

/// Validate the actual positions on both sides of the rate estimate.
/// Do not extrapolate at either edge of the immutable table.
pub fn guide_motion(
    table: &Ephemeris,
    settings: &GuideSettings,
    at: u64,
) -> Result<GuideMotion, DeviceError> {
    let scale = settings
        .scale_arcsec
        .ok_or_else(|| DeviceError::Rejected("Set the guide scale to follow a target".into()))?;
    let first = at.saturating_sub(HALF_WINDOW_MS).max(table.start());
    let last = at.saturating_add(HALF_WINDOW_MS).min(table.end());
    if at < table.start() || at >= table.end() {
        return Err(DeviceError::Rejected("Refresh target positions".into()));
    }
    let observed = |when| {
        table
            .position(when)
            .and_then(|_| table.observed(when))
            .map_err(|why| DeviceError::Rejected(why.to_string()))
    };
    let (_, dec) = observed(at)?;
    if dec.abs() > 85. {
        return Err(DeviceError::Rejected(
            "Follow target needs declination within ±85°".into(),
        ));
    }
    let (east, north) = rates(observed(first)?, observed(last)?, last - first, dec);
    bounded(east, north, scale, settings.seconds)?;
    Ok(GuideMotion {
        table: table.id().into(),
        body: table.body().name.clone(),
        at_ms: at,
        until_ms: table.end(),
        east_arcsec_hour: east,
        north_arcsec_hour: north,
        camera_px_hour: None,
    })
}

// Use the runtime's search radius and an extra pixel on each side.
// Keep the search box inside the sensor until the next rate refresh
// and frame. The runtime still has the final word on every frame.
fn room(lock: Point, rate: Point, size: (usize, usize), radius: i32, exposure: f64) -> bool {
    let margin = f64::from(radius) + 1.;
    let fits = |point: Point| {
        point.x >= margin
            && point.x + margin < size.0 as f64
            && point.y >= margin
            && point.y + margin < size.1 as f64
    };
    let seconds = REFRESH.as_secs_f64() + exposure;
    fits(lock)
        && fits(Point::new(
            lock.x + rate.x * seconds,
            lock.y + rate.y * seconds,
        ))
}

fn check_time(now: u64, expected: u64, start: u64, end: u64) -> Result<(), String> {
    if expected.abs_diff(now) > MAX_CLOCK_ERROR {
        return Err("Check the clock before following the target".into());
    }
    if !(start..end).contains(&now) {
        return Err("Refresh target positions".into());
    }
    Ok(())
}

pub(super) struct Follow {
    table: Arc<Ephemeris>,
    origin: (Instant, u64),
    refreshed: Option<Instant>,
}

impl Follow {
    pub(super) fn new(table: Arc<Ephemeris>) -> Self {
        Self {
            table,
            origin: (Instant::now(), now_ms()),
            refreshed: None,
        }
    }

    fn due(&self, now: u64, activate: bool) -> Result<bool, String> {
        let expected = self
            .origin
            .1
            .saturating_add(self.origin.0.elapsed().as_millis() as u64);
        check_time(now, expected, self.table.start(), self.table.end())?;
        Ok(activate || self.refreshed.is_some_and(|t| t.elapsed() >= REFRESH))
    }
}

impl Work {
    pub(super) fn update_motion(&mut self, activate: bool) -> Result<(), String> {
        let Some(follow) = self.motion.as_ref() else {
            return Ok(());
        };
        let now = now_ms();
        if !follow.due(now, activate)? {
            return Ok(());
        }
        let cal = &self
            .stored
            .as_ref()
            .ok_or("Calibrate before following the target")?
            .saved
            .calibration;
        if !cal.has_dec() || [cal.ra_parity, cal.dec_parity].contains(&GuideParity::Unknown) {
            return Err("Recalibrate to measure both guide directions".into());
        }
        let settings = &self.guiding.request.settings;
        let mut report =
            guide_motion(&follow.table, settings, now).map_err(|why| why.to_string())?;
        let mount = mount_state(
            self.rig
                .get(&self.guiding.mount.0)
                .ok_or("Connect the mount")?,
        )
        .map_err(|why| why.to_string())?;
        if !mount.tracking
            || mount.slewing
            || mount.parked
            || mount.fault.is_some()
            || mount.position_state == PositionState::Unknown
            || mount.dec_degrees.abs() > 85.
        {
            return Err("Check tracking and mount position".into());
        }
        // Recover the unprojected rate at the guide mount's reported
        // declination, exactly the pointing the runtime projects against.
        let rate = LockShift {
            rate: Point::new(
                report.east_arcsec_hour / mount.dec_degrees.to_radians().cos(),
                report.north_arcsec_hour,
            ),
            units: ShiftUnits::Arcsec,
            mount_coords: true,
        };
        let handle = self
            .shared
            .lock()
            .as_ref()
            .and_then(|live| live.guider.clone())
            .ok_or("Guide session ended")?;
        let call = |cmd| {
            handle
                .call(cmd)
                .map_err(|why| format!("Check guide lock · {why:?}"))
        };
        call(Command::SetLockShift(rate))?;
        if activate {
            call(Command::EnableLockShift(true))?;
        }
        let Reply::Status(status) = call(Command::Status)? else {
            return Err("Check guide lock".into());
        };
        let projected = status
            .lock_shift_camera_rate
            .ok_or("Check guide calibration")?;
        let scale = settings.scale_arcsec.ok_or("Set the guide scale")?;
        let expected = report.east_arcsec_hour.hypot(report.north_arcsec_hour) / 3600. / scale;
        if !status.lock_shift_enabled
            || status.lock_shift != Some(rate)
            || !projected.length().is_finite()
            || (projected.length() - expected).abs() > 0.05 * expected + 1e-7
        {
            return Err("Check guide scale and target lock".into());
        }
        let lock = status.lock_position.ok_or("Check guide lock")?;
        if !room(
            lock,
            projected,
            self.frame,
            status.search_region,
            settings.seconds,
        ) {
            return Err("Guide star near the edge. Recenter".into());
        }
        let follow = self.motion.as_mut().expect("this session owns the field");
        follow.due(now_ms(), false)?;
        follow.refreshed = Some(Instant::now());
        report.camera_px_hour = Some([projected.x * 3600., projected.y * 3600.]);
        self.guiding.motion = Some(report);
        self.publish();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_arc_has_the_right_sign_across_midnight_and_scales_only_ra() {
        let a = (23.999, 59.997);
        let b = (0.001, 60.003);
        let (east, north) = rates(a, b, 3_600_000, 60.);
        assert!((east - 54.).abs() < 1e-7 && (north - 21.6).abs() < 1e-7);
        let reverse = rates(b, a, 3_600_000, 60.);
        assert!((reverse.0 + east).abs() < 1e-7 && (reverse.1 + north).abs() < 1e-7);
    }

    #[test]
    fn shift_stops_before_the_search_region_crosses_an_edge() {
        let ok = |x, y, dx, dy| room(Point::new(x, y), Point::new(dx, dy), (320, 240), 15, 1.);
        assert!(ok(302., 20., -0.5, 0.));
        assert!(!ok(302., 20., 0.5, 0.));
        assert!(!ok(16., 120., -0.1, 0.));
        assert!(!ok(150., 17., 0., -0.2));
        assert!(!ok(150., 223., 0., 0.2));
        assert!(!ok(150., 224., 0., -0.5));
    }

    #[test]
    fn expiry_or_a_step_in_either_clock_direction_stops_the_shift() {
        assert!(check_time(60_500, 60_000, 0, 80_000).is_ok());
        for (now, then) in [(80_000, 80_000), (57_000, 60_000), (63_000, 60_000)] {
            assert!(check_time(now, then, 0, 80_000).is_err());
        }
    }

    #[test]
    fn bound_speed_and_displacement_per_guide_exposure() {
        assert!(bounded(2160., 2880., 4., 2.).is_ok());
        assert!(bounded(2160., 2880., 4., 2.01).is_err());
        assert!(bounded(-2161., -2880., 4., 0.01).is_err());
        assert!(bounded(f64::NAN, 0., 4., 1.).is_err());
    }
}
