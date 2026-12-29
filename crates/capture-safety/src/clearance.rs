//! Site and mechanical clearance for all command sources, independent
//! of plan scheduling. The driver's own interlocks remain authoritative.
use super::*;
use capture_astro::ephemeris::Ephemeris;
use capture_astro::{horizontal_at_angle, hour_angle, local_sidereal, sidereal_zero};
use capture_device::DeviceHandle;
use capture_types::{
    Connection, DeviceId, DeviceState, Homing, ImageType, MountLimits, MountState, PierSide,
    PositionState,
};

pub(super) struct Clearance {
    site: (f64, f64),
    limits: MountLimits,
}

/// Parts of a requested flip as seen at the current equipment boundary.
/// Only the first part of the wait may be spent tracking on the old side.
pub struct FlipWindow {
    pub from: PierSide,
    pub wait_seconds: f64,
    pub tracking_seconds: f64,
    pub after_seconds: f64,
}

impl Safety {
    /// Check the target against the local sky profile during the wait and
    /// the estimated preparation plus next exposure. Actual mount positions
    /// and exposures are still checked separately at dispatch.
    pub fn flip_clearance(
        &self,
        mount: &MountState,
        target: capture_astro::Place,
        table: Option<&Ephemeris>,
        now: u64,
        window: FlipWindow,
    ) -> Result<(), String> {
        let FlipWindow {
            from,
            wait_seconds,
            tracking_seconds,
            after_seconds,
        } = window;
        if !(0.0..=86400.).contains(&wait_seconds)
            || !(0.0..=wait_seconds).contains(&tracking_seconds)
            || !(0.0..=86400.).contains(&after_seconds)
        {
            return Err("Check flip duration".into());
        }
        let next = now.saturating_add((wait_seconds * 1000.).ceil() as u64);
        if let Some(table) = table {
            table
                .position(next.saturating_add((after_seconds * 1000.).ceil() as u64))
                .map_err(|e| e.to_string())?;
        }
        let Some(limits) = self.shared.clearance.get() else {
            return Ok(());
        };
        limits.trusted(mount)?;
        let before = capture_astro::apparent(target, now);
        if tracking_seconds > 0. {
            limits
                .path_for(mount, before, table, Some(from), now, tracking_seconds)
                .map_err(|why| format!("Before flip · {why}"))?;
        }
        if tracking_seconds < wait_seconds {
            // The telescope stands still while the sky moves. The target
            // must clear the horizon, but is not being tracked on the pier.
            let stopped = Clearance {
                site: limits.site,
                limits: MountLimits {
                    pier: None,
                    ..limits.limits.clone()
                },
            };
            stopped
                .path_for(mount, before, table, None, now, wait_seconds)
                .map_err(|why| format!("Flip wait · {why}"))?;
        }
        let to = match from {
            PierSide::East => PierSide::West,
            PierSide::West => PierSide::East,
        };
        limits
            .path_for(
                mount,
                capture_astro::apparent(target, next),
                table,
                Some(to),
                next,
                after_seconds,
            )
            .map_err(|why| format!("After flip · {why}"))
    }

    /// The regular shutter interlock checks the actual mount path. For a
    /// moving target, check its path as well, on the same physical side.
    pub fn moving_clearance(
        &self,
        mount: &MountState,
        table: &Ephemeris,
        now: u64,
        seconds: f64,
    ) -> Result<(), String> {
        let Some(limits) = self.shared.clearance.get() else {
            return Ok(());
        };
        limits.trusted(mount)?;
        if limits.limits.pier.is_some() && mount.pier_side.is_none() {
            return Err("Pier side unknown. Check mount limits".into());
        }
        limits.path_for(
            mount,
            (mount.ra_hours, mount.dec_degrees),
            Some(table),
            mount.pier_side,
            now,
            seconds,
        )
    }

    /// A cloud retry is unattended even if a person started the run.
    /// A manual override, a stale reading or a closed roof is never an
    /// invitation to unpark. Sites without an enclosure still need a monitor.
    pub fn cloud_clearance(
        &self,
        site: (f64, f64),
        target: (f64, f64),
        now: u64,
    ) -> Result<(), String> {
        self.unattended_clearance()?;
        let (ra, dec) = capture_astro::apparent(target, now);
        let (az, alt) = capture_astro::horizontal(site, ra, dec, now);
        let floor = self
            .shared
            .clearance
            .get()
            .map_or(20., |c| c.limits.floor(az).max(20.));
        if !alt.is_finite() || alt <= floor {
            return Err(format!("Target below {floor:.1}°"));
        }
        Ok(())
    }

    /// Require affirmative observations before automatic motion, even if a
    /// person temporarily overrode a source for manual work.
    pub fn unattended_clearance(&self) -> Result<(), String> {
        Self::motion_clearance(self.state(), false)
    }

    /// Attended temperature correction can run without a weather monitor.
    /// Any configured monitor must still give affirmative, current clearance.
    pub(super) fn motion_clearance(state: SafetyState, attended: bool) -> Result<(), String> {
        if state.acting || refuses(&state.verdict, attended).is_some() {
            return Err("Wait for safety".into());
        }
        if let Some(reason) = state.blocked {
            return Err(reason);
        }
        for source in &state.sources {
            if source.kind == SafetyKind::Roof
                && (!source.enabled || source.reading.and_then(|r| r.roof) != Some(RoofState::Open))
            {
                return Err(format!("Check {} is open", source.name));
            }
            if source.enabled
                && (source.phase != capture_types::SafetyPhase::Safe
                    || source.drill
                    || !source.permits
                    || source.overridden_until_ms.is_some()
                    || !source.reading.is_some_and(|reading| reading.safe))
            {
                return Err(format!("Check {}", source.name));
            }
        }
        if let Some(why) = state.trouble {
            return Err(why);
        }
        if state
            .rehearsal
            .as_ref()
            .is_some_and(|r| r.active() || r.held())
        {
            return Err("Check the flip in Mount".into());
        }
        Ok(())
    }

    pub fn set_clearance(&self, limits: MountLimits, site: (f64, f64)) -> Result<(), String> {
        limits.check()?;
        if !(-90.0..=90.).contains(&site.0) || !(-180.0..=180.).contains(&site.1) {
            return Err("Check the mount's site".into());
        }
        self.shared
            .clearance
            .set(Clearance { site, limits })
            .map_err(|_| "Mount limits already set".to_owned())
    }
}

fn connected(mount: &DeviceHandle) -> Result<MountState, String> {
    let now = mount.snapshot();
    if now.connection != Connection::Connected
        || now
            .read_at
            .is_none_or(|t| t.elapsed() > Duration::from_secs(15))
    {
        return Err("Mount position unavailable. Check the connection".into());
    }
    match now.state {
        Some(DeviceState::Mount(m)) => Ok(m),
        _ => Err("Missing mount position".into()),
    }
}

impl Clearance {
    pub(super) fn check(
        &self,
        rig: &Rig,
        id: &DeviceId,
        class: DeviceClass,
        command: &DeviceCommand,
    ) -> Result<(), String> {
        use DeviceCommand::*;
        let mount = match (class, command) {
            (
                DeviceClass::Mount,
                Slew { .. }
                | Tracking { enabled: true }
                | FindHome {}
                | Unpark {}
                | PulseGuide { .. },
            ) => rig.get(&id.0),
            (
                DeviceClass::Camera,
                Expose {
                    image_type: ImageType::Light | ImageType::Guide | ImageType::Focus,
                    ..
                },
            ) => rig.behind(id, DeviceClass::Mount),
            // Parking, stopping, position confirmation and covered frames
            // must remain available even outside an observing limit.
            _ => return Ok(()),
        };
        let Some(mount) = mount else { return Ok(()) };
        let m = connected(mount)?;
        self.allowed(&m, command, now_ms())
    }

    fn trusted(&self, m: &MountState) -> Result<(), String> {
        match m.position_state {
            PositionState::Unknown => Err("Unknown mount position. Verify home".into()),
            PositionState::Assumed if !self.limits.allow_assumed => {
                Err("Assumed mount position. Verify home or review Setup".into())
            }
            _ => Ok(()),
        }
    }

    fn allowed(&self, m: &MountState, command: &DeviceCommand, now: u64) -> Result<(), String> {
        if matches!(command, DeviceCommand::FindHome {}) {
            if !self.limits.home_clear {
                return Err("Check home clearance in Setup".into());
            }
            return match m.homing {
                Homing::None => Err("Mount has no home procedure".into()),
                Homing::Search => Ok(()),
                Homing::GoTo => self.trusted(m),
            };
        }
        self.trusted(m)?;
        if self.limits.pier.is_some() && m.pier_side.is_none() {
            return Err("Pier side unknown. Check mount limits".into());
        }
        match command {
            DeviceCommand::Slew {
                ra_hours,
                dec_degrees,
            } => self.path(m, (*ra_hours, *dec_degrees), None, now, 0.),
            DeviceCommand::Expose { seconds, .. } => {
                if m.parked || m.slewing {
                    return Err("Wait for the mount to be unparked and still".into());
                }
                self.path(m, (m.ra_hours, m.dec_degrees), m.pier_side, now, *seconds)
            }
            DeviceCommand::PulseGuide { milliseconds, .. } => self.path(
                m,
                (m.ra_hours, m.dec_degrees),
                m.pier_side,
                now,
                f64::from(*milliseconds) / 1000.,
            ),
            _ => self.path(m, (m.ra_hours, m.dec_degrees), m.pier_side, now, 1.),
        }
    }

    /// Check both endpoints and one-second samples. Hold the current
    /// physical side throughout a light. A fresh goto uses the expected
    /// side, which is checked against actual readback before any exposure.
    fn path(
        &self,
        m: &MountState,
        point: (f64, f64),
        side: Option<PierSide>,
        now: u64,
        seconds: f64,
    ) -> Result<(), String> {
        self.path_for(m, point, None, side, now, seconds)
    }

    fn path_for(
        &self,
        m: &MountState,
        fixed: (f64, f64),
        table: Option<&Ephemeris>,
        side: Option<PierSide>,
        now: u64,
        seconds: f64,
    ) -> Result<(), String> {
        let limits = &self.limits;
        if !(0.0..=86400.).contains(&seconds) {
            return Err("Invalid exposure duration".into());
        }
        let zero = m
            .sidereal_zero_ms
            .unwrap_or_else(|| sidereal_zero(local_sidereal(self.site.1, now) / 15., now));
        let mut i = 0;
        let duration = (seconds * 1000.).ceil() as u64;
        loop {
            let at = now.saturating_add(i);
            let (ra, dec) = match table {
                Some(table) => table.observed(at).map_err(|e| e.to_string())?,
                None => fixed,
            };
            if !(0.0..24.).contains(&ra) || !(-90.0..=90.).contains(&dec) {
                return Err("Missing or invalid mount coordinates".into());
            }
            if !(limits.min_declination..=limits.max_declination).contains(&dec) {
                return Err(format!(
                    "Declination {dec:.2}° outside {} to {}°",
                    limits.min_declination, limits.max_declination
                ));
            }
            let ha = hour_angle(ra, zero, at);
            let (az, alt) = horizontal_at_angle(self.site.0, ha, dec);
            let floor = limits.floor(az);
            let when = || {
                if i == 0 {
                    String::new()
                } else {
                    format!(" in {:.0} s", i as f64 / 1000.)
                }
            };
            if !alt.is_finite() || alt < floor {
                return Err(format!(
                    "Horizon{}. Alt {alt:.2}° below {floor:.2}° at az {az:.1}°",
                    when()
                ));
            }
            if alt > limits.max_altitude {
                return Err(format!(
                    "Altitude{}. {alt:.2}° above {}°",
                    when(),
                    limits.max_altitude
                ));
            }
            if let Some(p) = limits.pier {
                let actual = side.unwrap_or(if ha < 0. {
                    PierSide::West
                } else {
                    PierSide::East
                });
                let (name, low, high) = match actual {
                    PierSide::East => ("East", p.east_min, p.east_max),
                    PierSide::West => ("West", p.west_min, p.west_max),
                };
                if !(low..=high).contains(&ha) {
                    return Err(format!(
                        "{name} pier limit{}. Hour angle {ha:.3} h outside {low} to {high} h",
                        when()
                    ));
                }
            }
            if i == duration {
                return Ok(());
            }
            i = (i + 1000).min(duration);
        }
    }
}

impl Shared {
    /// Tracking changes the hour angle even when nobody sends a command.
    /// Keep this monitor separate from weather and roof supervision.
    pub(super) async fn guard_tracking(self: Arc<Self>) {
        let mut last_stop = None;
        loop {
            tokio::time::sleep(LOOK).await;
            let Some(clearance) = self.clearance.get() else {
                continue;
            };
            let mut reason = None;
            for mount in self
                .rig
                .devices()
                .iter()
                .filter(|d| d.info().class == DeviceClass::Mount)
            {
                let snapshot = mount.snapshot();
                let Some(DeviceState::Mount(m)) = snapshot.state else {
                    continue;
                };
                if m.slewing || m.parked || snapshot.running.as_ref().is_some_and(|c| c.moves()) {
                    continue;
                }
                let command = DeviceCommand::Tracking { enabled: true };
                let Err(why) =
                    connected(mount).and_then(|m| clearance.allowed(&m, &command, now_ms()))
                else {
                    continue;
                };
                reason = Some(why.clone());
                if m.tracking
                    && last_stop.is_none_or(|at: Instant| at.elapsed() >= Duration::from_secs(1))
                {
                    last_stop = Some(Instant::now());
                    self.record(JournalRecord::MountLimit { reason: why });
                    let _ = mount.halt().await;
                    if let Err(e) = mount
                        .protect(DeviceCommand::Tracking { enabled: false }, None)
                        .await
                    {
                        tracing::error!(error=%e,"tracking limit");
                    }
                }
            }
            let changed = {
                let mut now = self.lock();
                let changed = now.mount_limit != reason;
                now.mount_limit = reason;
                changed
            };
            if changed {
                self.look();
            }
        }
    }
}
