//! Verify the original selection before using a fresh position. Neither
//! a saved request nor a correction can substitute an arbitrary place.
use super::*;
use capture_astro::ephemeris::{Ephemerides, Ephemeris};
use capture_types::{CenterOn, Target};
use std::path::PathBuf;

impl Pointing {
    /// Read the local cache at startup, before a saved sequence can run.
    pub fn load_ephemerides(&self, folder: PathBuf) {
        let tables = self.tables.get_or_init(|| Ephemerides::new(folder));
        if let Err(error) = tables.refresh(now_ms()) {
            tracing::warn!(%error,"Cannot read moving targets");
        }
    }

    /// Like the Seiza name catalog this touches disk. Only call from a
    /// blocking thread. It never contacts Horizons.
    pub fn search_moving(&self, name: &str) -> Result<Vec<Target>, String> {
        let (Some(tables), Some(site)) = (self.tables.get(), self.rig.site()) else {
            return Ok(Vec::new());
        };
        tables
            .search(name, site, now_ms())
            .map_err(|e| e.to_string())
    }

    /// The immutable table for this selection. Missing is an error for
    /// moving objects even if the request contains plausible coordinates.
    pub fn ephemeris(&self, on: &CenterOn) -> Result<Option<Arc<Ephemeris>>, DeviceError> {
        let Some(receipt) = on.motion.as_ref() else {
            return Ok(None);
        };
        let table = self
            .tables
            .get()
            .and_then(|tables| tables.get(&receipt.table))
            .ok_or_else(|| {
                DeviceError::Rejected("Refresh positions and choose the target again".into())
            })?;
        Ok(Some(table))
    }

    pub fn position_at(&self, on: &CenterOn, at: u64) -> Result<CenterOn, DeviceError> {
        resolve(&self.rig, self.ephemeris(on)?.as_deref(), on, at)
    }
}

fn resolve(
    rig: &Rig,
    table: Option<&Ephemeris>,
    on: &CenterOn,
    at: u64,
) -> Result<CenterOn, DeviceError> {
    let Some(table) = table else {
        if on.motion.is_some() {
            return rejected("Missing positions");
        }
        return Ok(on.clone());
    };
    let site = rig
        .site()
        .ok_or_else(|| DeviceError::Rejected("Set the observing site".into()))?;
    let fresh = table
        .resolve(on, site, at)
        .map_err(|e| DeviceError::Rejected(e.to_string()))?;
    let (ra, dec) = apparent((fresh.ra_hours * 15., fresh.dec_degrees), at);
    if capture_astro::horizontal(site, ra, dec, at).1 < 0. {
        return rejected("Target below the horizon");
    }
    Ok(fresh)
}

impl Work {
    /// Refresh the published target as well as the one used by the loop.
    pub(super) fn refresh_target(&mut self) -> Result<Place, DeviceError> {
        let on = &mut self.centering.request.on;
        if let Some(table) = self.table.as_deref() {
            *on = resolve(&self.rig, Some(table), on, now_ms())?;
        }
        Ok((on.ra_hours * 15., on.dec_degrees))
    }

    pub(super) fn check_look(&self, seconds: f64) -> Result<(), DeviceError> {
        if let Some(table) = self.table.as_deref() {
            let end = now_ms() + (seconds * 1000.).ceil() as u64;
            resolve(&self.rig, Some(table), &self.centering.request.on, end)?;
        }
        Ok(())
    }
}
