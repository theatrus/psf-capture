//! Open-loop dithers. Tomoshibi picks a position, in milliseconds of
//! guide pulse time. Command the difference from the previous position
//! so a long sequence does not accumulate an unbounded random walk.

use super::{ExposureRuns, Miss, Operations, Wanted, mount_state, rejected};
use capture_device::{Claim, DeviceError, Ending, frame::now_ms};
use capture_types::{
    DeviceClass, DeviceId, GuideDirection, JournalRecord, LONGEST_PULSE_MS, MountDither,
    MountState, PositionState,
};
use std::time::{Duration, Instant};
use tomoshibi::dither::{DitherSettings, Ditherer};

const MAX_RADIUS: u32 = LONGEST_PULSE_MS / 2;
const GLANCE: Duration = Duration::from_millis(50);

pub(crate) struct Pattern {
    positions: Ditherer,
    east: i32,
    north: i32,
}

impl Default for Pattern {
    fn default() -> Self {
        Self {
            positions: Ditherer::new(DitherSettings::default(), now_ms()),
            east: 0,
            north: 0,
        }
    }
}

impl Pattern {
    pub(crate) fn centered(&mut self) {
        self.east = 0;
        self.north = 0;
    }

    fn pick(&mut self, settings: MountDither) -> (i32, i32) {
        let radius = settings.radius_ms as i32;
        for _ in 0..8 {
            let point = self.positions.next(f64::from(radius), settings.ra_only);
            let east = point.x.round() as i32 - self.east;
            let north = point.y.round() as i32 - self.north;
            if east.abs().max(north.abs()) >= (radius / 3).max(1) {
                return (east, north);
            }
        }
        // A tiny radius can round consecutive draws to the same position.
        (if self.east > 0 { -radius } else { radius }, 0)
    }
}

fn available(mount: MountState) -> Result<(), DeviceError> {
    if !mount.can_guide {
        return Err(rejected("Mount needs pulse guiding"));
    }
    if mount.parked
        || mount.slewing
        || !mount.tracking
        || mount.position_state == PositionState::Unknown
    {
        return Err(rejected(
            "Check mount position and tracking before dithering",
        ));
    }
    Ok(())
}

impl ExposureRuns {
    /// The longest possible move is from one edge to the opposite edge.
    pub fn validate_mount_dither(settings: MountDither, guides: bool) -> Result<(), DeviceError> {
        if guides {
            return Err(rejected("Choose guided or mount dithering"));
        }
        if settings.every == 0 {
            return Err(rejected("Dither after at least one light"));
        }
        if !(1..=MAX_RADIUS).contains(&settings.radius_ms) {
            return Err(rejected(format!(
                "Set a dither radius of 1 to {MAX_RADIUS} ms"
            )));
        }
        if !(0.1..=60.).contains(&settings.settle_seconds) {
            return Err(rejected("Set a settling time of 0.1 to 60 s"));
        }
        Ok(())
    }

    pub fn check_mount_dither(
        &self,
        camera: &DeviceId,
        settings: MountDither,
        guides: bool,
        will_center: bool,
    ) -> Result<(), DeviceError> {
        Self::validate_mount_dither(settings, guides)?;
        let mount = self
            .rig
            .behind(camera, DeviceClass::Mount)
            .ok_or_else(|| rejected("Choose a camera on a mount"))?;
        let state = mount_state(mount).ok_or_else(|| rejected("Connect the mount"))?;
        if !state.can_guide {
            return Err(rejected("Mount needs pulse guiding"));
        }
        if self
            .guider
            .latest()
            .is_some_and(|g| !g.stage.ended() && g.mount == *mount.id())
        {
            return Err(rejected("Stop guiding before mount dithers"));
        }
        if !will_center {
            available(state)?;
        }
        Ok(())
    }
}

fn manual(reason: DeviceError) -> Miss {
    // A failed pulse may already have moved the mount. Never replay it
    // on an automatic retry.
    Miss::Pause(format!("Check mount dither. {reason}"))
}

impl Operations {
    fn still_tracking(&self, claim: &Claim) -> Result<bool, Miss> {
        self.check()?;
        if matches!(self.wanted(), Wanted::End | Wanted::Interrupt) {
            return Ok(false);
        }
        if claim.ending() != Ending::None {
            return Err(Miss::Pause("Mount dither interrupted".into()));
        }
        if let Some(why) = self.safety().forbids() {
            return Err(Miss::Pause(why));
        }
        let state = self
            .mount_state()
            .ok_or_else(|| Miss::Pause("Check mount connection".into()))?;
        available(state).map_err(manual)?;
        Ok(true)
    }

    /// Hold every camera that shares this mount through the last settle
    /// check. A manual exposure or guider already using it keeps its turn.
    pub async fn mount_dither(&mut self, settings: MountDither) -> Result<bool, Miss> {
        use GuideDirection::*;
        ExposureRuns::validate_mount_dither(settings, false).map_err(manual)?;
        if self.wanted() != Wanted::Frames {
            return Ok(false);
        }
        let mount = self
            .mount()
            .ok_or_else(|| Miss::Pause("Connect the mount".into()))?
            .id()
            .clone();
        let cameras = self
            .rig
            .devices()
            .iter()
            .filter(|d| {
                d.info().class == DeviceClass::Camera
                    && self.rig.light_path(d.id()).iter().any(|m| m.id() == &mount)
            })
            .map(|d| d.id().clone())
            .collect();
        let mut claim = Claim::take(self.rig.clone(), cameras, "Mount dither").map_err(manual)?;
        claim.guide(mount.clone()).map_err(manual)?;
        let started = Instant::now();
        let (east, north) = self.pattern.pick(settings);
        let (mut east_ms, mut north_ms) = (0, 0);
        for (amount, positive, negative, moved) in [
            (east, East, West, &mut east_ms),
            (north, North, South, &mut north_ms),
        ] {
            // Pause waits out the settle time for a pulse already sent,
            // without starting another axis. End and Interrupt stop sooner.
            if self.wanted() == Wanted::Pause {
                break;
            }
            if amount == 0 {
                continue;
            }
            if !self.still_tracking(&claim)? {
                return Ok(false);
            }
            let direction = if amount > 0 { positive } else { negative };
            claim
                .recorded_pulse(direction, amount.unsigned_abs())
                .await
                .map_err(manual)?;
            *moved = amount;
        }
        if (east_ms, north_ms) == (0, 0) {
            return Ok(false);
        }
        self.pattern.east += east_ms;
        self.pattern.north += north_ms;
        let began = Instant::now();
        let settle = Duration::from_secs_f64(settings.settle_seconds);
        loop {
            if !self.still_tracking(&claim)? {
                return Ok(false);
            }
            let left = settle.saturating_sub(began.elapsed());
            if left.is_zero() {
                break;
            }
            tokio::time::sleep(left.min(GLANCE)).await;
        }
        self.rig.measured(
            &self.camera,
            capture_types::TimedStep::Dither,
            started.elapsed(),
        );
        self.rig
            .record(JournalRecord::MountDithered {
                camera: self.camera.clone(),
                mount,
                east_ms,
                north_ms,
                settle_ms: began.elapsed().as_millis() as u64,
            })
            .map_err(|e| Miss::Pause(format!("Cannot record the mount dither: {e}")))?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offsets_stay_bounded_even_on_a_long_run() {
        for radius_ms in [1, 275, MAX_RADIUS] {
            for ra_only in [true, false] {
                let mut pattern = Pattern::default();
                let settings = MountDither {
                    radius_ms,
                    ra_only,
                    every: 1,
                    settle_seconds: 2.,
                };
                for _ in 0..10_000 {
                    let (x, y) = pattern.pick(settings);
                    assert!(x != 0 || y != 0);
                    assert!(x.unsigned_abs().max(y.unsigned_abs()) <= LONGEST_PULSE_MS);
                    pattern.east += x;
                    pattern.north += y;
                    assert!(
                        pattern
                            .east
                            .unsigned_abs()
                            .max(pattern.north.unsigned_abs())
                            <= radius_ms
                    );
                    assert!(!ra_only || pattern.north == 0);
                }
            }
        }
    }
}
