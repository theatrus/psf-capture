//! Site-specific, time-bounded positions from JPL Horizons observer tables.
//! Only the CLI fetches a table. Looking up a target, starting a saved run
//! and every correction use the same immutable local response.
use crate::{Place, apparent, place, separation_arcsec, vector};
use anyhow::{Context, Result, bail, ensure};
use capture_types::{CenterOn, Motion, Target};
use serde::Deserialize;
use sha2::{Digest, Sha256};

mod cache;
mod horizons;
pub use cache::{Ephemerides, install};
pub use horizons::{Body, MAX_BYTES, MAX_HOURS};

#[derive(Clone, Copy, Debug)]
struct Sample {
    at: u64,
    icrf: Place,
    apparent: Place,
}

/// One validated observer table. Places are topocentric and airless.
#[derive(Debug)]
pub struct Ephemeris {
    id: String,
    source: String,
    body: Body,
    lat: f64,
    lon: f64,
    height_km: f64,
    samples: Vec<Sample>,
}

fn interpolate(a: Place, b: Place, fraction: f64) -> Place {
    let (a, b) = (vector(a), vector(b));
    let (ra, dec) = place([0, 1, 2].map(|i| a[i] + (b[i] - a[i]) * fraction));
    (ra % 360., dec)
}

impl Ephemeris {
    pub fn body(&self) -> &Body {
        &self.body
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn start(&self) -> u64 {
        self.samples[0].at
    }

    pub fn end(&self) -> u64 {
        self.samples[self.samples.len() - 1].at
    }

    pub fn elevation_m(&self) -> f64 {
        self.height_km * 1000.
    }

    /// Horizons prints east longitude on [0, 360) and rounds the site.
    pub fn for_site(&self, (lat, lon): (f64, f64)) -> bool {
        (self.lat - lat).abs() < 1e-4
            && ((self.lon - lon + 180.).rem_euclid(360.) - 180.).abs() < 1e-4
    }

    /// Interpolate along the short arc, even across 0 h or near a pole.
    fn samples(&self, at: u64) -> Result<(Sample, Sample, f64)> {
        ensure!(
            (self.start()..=self.end()).contains(&at),
            "Refresh positions for {}",
            self.body.name
        );
        let dt = at - self.start();
        let i = ((dt / 60_000) as usize).min(self.samples.len() - 2);
        let (a, b) = (self.samples[i], self.samples[i + 1]);
        let f = (at - a.at) as f64 / 60_000.;
        Ok((a, b, f))
    }

    /// Apparent position for planning in hours and degrees. Use the
    /// tabulated column to keep per-second clearance checks inexpensive.
    pub fn observed(&self, at: u64) -> Result<(f64, f64)> {
        let (a, b, f) = self.samples(at)?;
        let (ra, dec) = interpolate(a.apparent, b.apparent, f);
        Ok((ra / 15., dec))
    }

    /// First loss of altitude anywhere in the remaining coverage. A
    /// moving target need not be lowest at a fixed star's culmination.
    pub fn sets_below(&self, site: (f64, f64), floor: f64, now: u64) -> Result<Option<u64>> {
        let low = |at| -> Result<bool> {
            let (ra, dec) = self.observed(at)?;
            Ok(crate::horizontal(site, ra, dec, at).1 < floor)
        };
        if low(now)? {
            return Ok(Some(now));
        }
        let mut good = now;
        while good < self.end() {
            let mut next = (good + 60_000).min(self.end());
            if low(next)? {
                while next - good > 100 {
                    let mid = good + (next - good) / 2;
                    if low(mid)? { next = mid } else { good = mid }
                }
                return Ok(Some(good));
            }
            good = next;
        }
        Ok(None)
    }

    /// Check both frames at the time being used. Never extrapolate.
    pub fn position(&self, at: u64) -> Result<Place> {
        let (a, b, f) = self.samples(at)?;
        let icrf = interpolate(a.icrf, b.icrf, f);
        let expected = interpolate(a.apparent, b.apparent, f);
        // SOFA here omits diurnal aberration. A discrepancy beyond a
        // second of arc signals incompatible frames or a damaged sample.
        let (hours, dec) = apparent(icrf, at);
        ensure!(
            separation_arcsec((hours * 15., dec), expected) <= 1.,
            "Cannot verify apparent coordinates for {}",
            self.body.name
        );
        Ok(icrf)
    }

    fn motion(&self, at: u64) -> Motion {
        Motion {
            table: self.id.clone(),
            source: self.source.clone(),
            valid_from_ms: self.start(),
            valid_until_ms: self.end(),
            sampled_at_ms: at,
        }
    }

    pub fn target(&self, at: u64) -> Result<Target> {
        let (ra, dec) = self.position(at)?;
        Ok(Target {
            name: self.body.name.clone(),
            kind: self.body.kind.into(),
            also: self.body.designation.clone(),
            magnitude: None,
            size_arcmin: None,
            ra_hours: ra / 15.,
            dec_degrees: dec,
            motion: Some(self.motion(at)),
        })
    }

    /// A saved selection may be old. Verify the original sample and its
    /// identity before substituting the position for this operation.
    pub fn resolve(&self, on: &CenterOn, site: (f64, f64), at: u64) -> Result<CenterOn> {
        ensure!(self.for_site(site), "Choose a table for this site");
        let receipt = on.motion.as_ref().context("Choose a moving target")?;
        ensure!(
            on.name.as_deref() == Some(self.body.name.as_str())
                && receipt == &self.motion(receipt.sampled_at_ms)
                && (0.0..24.).contains(&on.ra_hours)
                && (-90.0..=90.).contains(&on.dec_degrees)
                && separation_arcsec(
                    (on.ra_hours * 15., on.dec_degrees),
                    self.position(receipt.sampled_at_ms)?
                ) < 0.001,
            "Moving target changed. Choose it again"
        );
        let (ra, dec) = self.position(at)?;
        Ok(CenterOn {
            ra_hours: ra / 15.,
            dec_degrees: dec,
            motion: Some(self.motion(at)),
            ..on.clone()
        })
    }
}

#[cfg(test)]
mod tests;
