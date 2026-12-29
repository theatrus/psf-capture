//! A local run follows with short corrections, never by changing the
//! telescope's tracking rates. Limit checks include the whole light.
use super::*;
use capture_astro::{Place, ephemeris::Ephemeris, separation_arcsec};
use capture_device::frame::MovingTarget;
use ops::Miss;

struct Field {
    table: Arc<Ephemeris>,
    center: Place,
    tolerance: f64,
    safety: Safety,
    end: u64,
}

impl std::fmt::Debug for Field {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("Field")
            .field(&self.table.body().name)
            .field(&self.end)
            .finish()
    }
}

impl MovingTarget for Field {
    fn check(
        &self,
        mount: Option<&capture_types::MountState>,
        start: u64,
        seconds: f64,
    ) -> Result<(), String> {
        let mount = mount.ok_or("Connect the mount")?;
        if !mount.tracking
            || mount.slewing
            || mount.parked
            || mount.position_state == capture_types::PositionState::Unknown
        {
            return Err("Check tracking and mount position".into());
        }
        let end = start.saturating_add((seconds * 1000.).ceil() as u64);
        if end > self.end {
            return Err("Exposure would cross the run limit".into());
        }
        let current = self.table.position(start).map_err(|e| e.to_string())?;
        if separation_arcsec(current, self.center) > self.tolerance {
            return Err("Moving target left the field. Recenter".into());
        }
        self.table.position(end).map_err(|e| e.to_string())?;
        self.safety
            .moving_clearance(mount, &self.table, start, seconds)
    }

    fn at(&self, at: u64) -> Option<Place> {
        self.table.position(at).ok()
    }
}

impl Worker {
    pub(super) fn refreshed(&self, on: Option<&CenterOn>) -> Result<Option<CenterOn>, Miss> {
        on.map(|on| self.ops.pointing.position_at(on, now_ms()))
            .transpose()
            .map_err(|e| Miss::Pause(e.to_string()))
    }

    pub(super) fn left_field(&self, on: &CenterOn) -> bool {
        on.motion.is_some()
            && self.ops.solved_at.is_some_and(|center| {
                separation_arcsec(center, (on.ra_hours * 15., on.dec_degrees)) > on.tolerance_arcsec
            })
    }

    pub(super) fn moving_field(
        &self,
        on: Option<&CenterOn>,
    ) -> Result<Option<Arc<dyn MovingTarget>>, Miss> {
        let Some(on) = on else { return Ok(None) };
        let Some(table) = self.ops.pointing.ephemeris(on)? else {
            return Ok(None);
        };
        let center = self
            .ops
            .solved_at
            .ok_or_else(|| Miss::Pause("Recenter the moving target".into()))?;
        let end = self
            .cutoff
            .deadline
            .as_ref()
            .map_or(table.end(), |d| d.at_ms.min(table.end()));
        Ok(Some(Arc::new(Field {
            table,
            center,
            tolerance: on.tolerance_arcsec,
            safety: self.ops.safety.clone(),
            end,
        })))
    }
}
