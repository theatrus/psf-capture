//! When it is dark enough at the rig.

use psf_guard_director_core::night::{NightDate, NightSky};
pub use psf_guard_director_core::visibility::Site;
use serde::{Deserialize, Serialize};

const DAY_MS: u64 = 86_400_000;
/// How finely the Sun is looked at.
const STEP_MS: u64 = 120_000;

/// Geometric altitude of the Sun's centre at the configured site.
/// An observing cutoff only. It cannot detect daylight or shield optics.
pub fn sun_altitude(site: (f64, f64), at_ms: u64) -> Option<f64> {
    if !(-90.0..=90.).contains(&site.0) || !(-180.0..=180.).contains(&site.1) {
        return None;
    }
    let sun = psf_guard_director_core::ephemeris::sun_position(at_ms)?;
    let (ra, dec) = crate::apparent((sun.ra_degrees, sun.dec_degrees), at_ms);
    let altitude = crate::horizontal(site, ra, dec, at_ms).1;
    altitude.is_finite().then_some(altitude)
}

#[test]
fn geometric_sun_crosses_the_equator_near_the_equinox() {
    // 2024-03-20 00:00 and 12:00 UTC, equator and prime meridian.
    let midnight = 1710892800000;
    assert!(sun_altitude((0., 0.), midnight).unwrap() < -87.);
    assert!(sun_altitude((0., 0.), midnight + 43_200_000).unwrap() > 87.);
    assert!(sun_altitude((0., 180.), midnight).unwrap() > 87.);
    assert!(sun_altitude((91., 0.), midnight).is_none());
}

/// From dusk to dawn, in milliseconds since the Unix epoch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Night {
    pub dusk_ms: u64,
    pub dawn_ms: u64,
}

/// The night under way, or the next one. The Sun is `sun_below` degrees
/// under the horizon from its dusk to its dawn.
pub fn night(site: Site, now_ms: u64, sun_below: f64) -> Result<Night, String> {
    let odd = |e: &dyn std::fmt::Debug| format!("The night cannot be worked out: {e:?}");
    let longitude = site.longitude_degrees;
    let date = NightDate::at(now_ms, longitude).ok_or_else(|| odd(&"no such date"))?;
    let noon = date.span(longitude).start_ms;
    for noon in [noon, noon + DAY_MS] {
        let sky = NightSky::new(site, noon, STEP_MS).map_err(|e| odd(&e))?;
        if let Some((dusk_ms, dawn_ms)) = sky.darkness(-sun_below)
            && dawn_ms > now_ms
        {
            return Ok(Night { dusk_ms, dawn_ms });
        }
    }
    Err(format!(
        "The Sun does not get {sun_below}° below the horizon here tonight"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(latitude: f64, longitude: f64) -> Site {
        Site {
            latitude_degrees: latitude,
            longitude_degrees: longitude,
            elevation_meters: 0.0,
        }
    }

    // 2026-12-21, midnight UTC
    const MIDNIGHT: u64 = 1_797_811_200_000;
    const HOUR: u64 = 3_600_000;

    #[test]
    fn it_is_the_night_under_way_or_the_next() {
        let greenwich = at(51.5, 0.0);
        let now = night(greenwich, MIDNIGHT, 12.0).unwrap();
        assert!(now.dusk_ms < MIDNIGHT && MIDNIGHT < now.dawn_ms);
        // a long winter night, less its twilight
        let hours = (now.dawn_ms - now.dusk_ms) / HOUR;
        assert!((12..15).contains(&hours), "{hours}");
        let morning = night(greenwich, MIDNIGHT + 9 * HOUR, 12.0).unwrap();
        assert!(morning.dusk_ms > MIDNIGHT + 9 * HOUR);
        let afternoon = night(greenwich, MIDNIGHT + 14 * HOUR, 12.0).unwrap();
        assert_eq!(morning, afternoon);
        // it is noon there
        let far = night(at(-41.0, 180.0), MIDNIGHT, 12.0).unwrap();
        assert!(far.dusk_ms > MIDNIGHT);
        // darker is shorter
        let dark = night(greenwich, MIDNIGHT, 18.0).unwrap();
        assert!(dark.dusk_ms > now.dusk_ms && dark.dawn_ms < now.dawn_ms);
    }

    #[test]
    fn there_is_none_where_the_sun_stays_up() {
        assert!(night(at(-80.0, 0.0), MIDNIGHT, 12.0).is_err());
    }
}
