//! From where a mount says it points to the coordinates files use.
//!
//! This is for a header, not for pointing. It moves to `capture-astro`
//! with the rest of the astronomy when that crate starts.

use sofars::astro::atic13;

/// Terrestrial time less UTC, in seconds, since 2017. A later leap second
/// would move the result by a millionth of an arcsecond.
const TT_LESS_UTC: f64 = 69.184;

/// Mounts work in J-now: the apparent place, by the equinox of the moment.
/// Files give J2000. The two are 0.4° apart in 2026. Takes hours and
/// degrees, and returns degrees and degrees.
pub fn j2000(ra_hours: f64, dec_degrees: f64, at_ms: u64) -> (f64, f64) {
    let days = (at_ms as f64 / 1000.0 + TT_LESS_UTC) / 86_400.0;
    // the Julian date of 1970-01-01, in the two parts sofars takes
    let (whole, part) = (2_440_587.5, days);
    let origins = sofars::pnp::eo06a(whole, part);
    let ra = (ra_hours * 15.0).to_radians() + origins;
    let (ra, dec, _) = atic13(ra, dec_degrees.to_radians(), whole, part);
    (ra.to_degrees().rem_euclid(360.0), dec.to_degrees())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Meeus, *Astronomical Algorithms*, examples 21.b and 23.a: θ Persei
    /// on 2028 November 13.19. Its J2000 place is given with its proper
    /// motion to that date already added.
    #[test]
    fn a_published_apparent_place_goes_back_to_j2000() {
        let at_ms = 1_857_702_816_000; // 2028-11-13T04:33:36Z
        let ra_hours = 2.0 + 46.0 / 60.0 + 14.390 / 3600.0;
        let dec = 49.0 + 21.0 / 60.0 + 7.45 / 3600.0;
        let (ra, dec) = j2000(ra_hours, dec, at_ms);
        let arcsecond = 1.0 / 3600.0;
        assert!((ra - 41.054_063).abs() < arcsecond, "{ra}");
        assert!((dec - 49.227_750).abs() < arcsecond, "{dec}");
    }
}
