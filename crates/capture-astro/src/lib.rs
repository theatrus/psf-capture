//! Where things are: coordinates between what a mount says and the sky's
//! J2000, and targets by their names.
//!
//! Mounts work in J-now: the apparent place, by the equinox of the moment.
//! Files, catalogs and plate solutions are in J2000. The two are 0.4° apart
//! in 2026.
//!
//! Refraction is left out. Some mounts take it into account and some do
//! not, and a plate solve finds what is left either way. Time, horizons and
//! the rest of the astronomy come here as they are needed.

use sofars::astro::{atci13, atic13};

pub mod earth;
pub mod ephemeris;
mod names;
pub mod night;

pub use names::Names;

/// Terrestrial time less UTC, in seconds, since 2017. A later leap second
/// would move the result by a millionth of an arcsecond.
const TT_LESS_UTC: f64 = 69.184;

/// A place on the sky in J2000: right ascension and declination, both in
/// degrees.
pub type Place = (f64, f64);

/// The Julian date in terrestrial time, in the two parts sofars takes.
fn date(at_ms: u64) -> (f64, f64) {
    // that of 1970-01-01 first
    let days = (at_ms as f64 / 1000.0 + TT_LESS_UTC) / 86_400.0;
    (2_440_587.5, days)
}

/// The J2000 place of a mount's coordinates, in hours and degrees.
pub fn j2000(ra_hours: f64, dec_degrees: f64, at_ms: u64) -> Place {
    let (whole, part) = date(at_ms);
    let origins = sofars::pnp::eo06a(whole, part);
    let ra = (ra_hours * 15.0).to_radians() + origins;
    let (ra, dec, _) = atic13(ra, dec_degrees.to_radians(), whole, part);
    (ra.to_degrees().rem_euclid(360.0), dec.to_degrees())
}

/// The coordinates to send a mount to for a J2000 place, in hours and
/// degrees. The other way from [`j2000`].
pub fn apparent((ra, dec): Place, at_ms: u64) -> (f64, f64) {
    let (whole, part) = date(at_ms);
    let (ra, dec) = (ra.to_radians(), dec.to_radians());
    let (ra, dec, origins) = atci13(ra, dec, 0.0, 0.0, 0.0, 0.0, whole, part);
    let hours = (ra - origins).to_degrees() / 15.0;
    // rounding may give 24 itself, which no mount takes
    let hours = hours.rem_euclid(24.0) % 24.0;
    (hours, dec.to_degrees())
}

/// How many sidereal hours pass in one of the clock's.
const SIDEREAL_RATE: f64 = 1.002_737_909;
const HOUR_MS: f64 = 3_600_000.0;

/// How long ago something at right ascension `ra_hours` (J-now) crossed the
/// meridian, in sidereal hours from −12 to 12, where it was 0 h local
/// sidereal time at `zero_ms`.
pub fn hour_angle(ra_hours: f64, zero_ms: u64, at_ms: u64) -> f64 {
    let hours = (at_ms as f64 - zero_ms as f64) / HOUR_MS * SIDEREAL_RATE;
    (hours - ra_hours + 12.0).rem_euclid(24.0) - 12.0
}

/// A moment at which it was 0 h, where it is `hours` local sidereal time at
/// `at_ms`.
pub fn sidereal_zero(hours: f64, at_ms: u64) -> u64 {
    at_ms.saturating_sub((hours / SIDEREAL_RATE * HOUR_MS).round() as u64)
}

/// Greenwich apparent sidereal time in radians. Only Earth rotation uses
/// UT1. Precession and nutation use terrestrial time.
fn greenwich(at_ms: u64, dut1: f64) -> f64 {
    let (whole, part) = date(at_ms);
    let rotation = (at_ms as f64 / 1000.0 + dut1) / 86_400.0;
    sofars::erst::gst06a(whole, rotation, whole, part)
}

/// Apparent local sidereal time in degrees. Longitude is positive east.
/// Fall back to UTC when the bulletin does not cover this instant.
pub fn local_sidereal(longitude: f64, at_ms: u64) -> f64 {
    let dut1 = earth::sample(at_ms).map_or(0., |s| s.dut1_seconds);
    (greenwich(at_ms, dut1).to_degrees() + longitude).rem_euclid(360.)
}

/// Azimuth east of north and geometric altitude in degrees for an
/// apparent equatorial position in hours and degrees.
pub fn horizontal(site: (f64, f64), ra_hours: f64, dec: f64, at_ms: u64) -> (f64, f64) {
    geometric(site, ra_hours, dec, at_ms, earth::sample(at_ms))
}

fn geometric(
    site: (f64, f64),
    ra_hours: f64,
    dec: f64,
    at_ms: u64,
    sample: Option<capture_types::EarthSample>,
) -> (f64, f64) {
    let Some(s) = sample else {
        let angle = greenwich(at_ms, 0.).to_degrees() + site.1 - ra_hours * 15.;
        return horizontal_at_angle(site.0, angle / 15., dec);
    };
    let (whole, part) = date(at_ms);
    let mut view = sofars::astro::IauAstrom::default();
    // The pair GAST / equinox RA has the same hour angle as ERA / CIRS RA.
    sofars::astro::apio(
        sofars::pnp::sp00(whole, part),
        greenwich(at_ms, s.dut1_seconds),
        site.1.to_radians(),
        site.0.to_radians(),
        0.,
        (s.x_arcsec / 3600.).to_radians(),
        (s.y_arcsec / 3600.).to_radians(),
        0.,
        0.,
        &mut view,
    );
    // Rotate the given ray. Do not apply observer aberration or
    // atmospheric bending to a mechanical horizon or clearance check.
    view.diurab = 0.;
    let (az, zd, ..) = sofars::astro::atioq((ra_hours * 15.).to_radians(), dec.to_radians(), &view);
    (az.to_degrees().rem_euclid(360.), 90. - zd.to_degrees())
}

/// Horizontal position for a mount's own apparent hour angle, in hours.
pub fn horizontal_at_angle(latitude: f64, hour_angle: f64, dec: f64) -> (f64, f64) {
    let [az, alt] = sofars::coords::hd2ae(
        (hour_angle * 15.).to_radians(),
        dec.to_radians(),
        latitude.to_radians(),
    );
    (az.to_degrees(), alt.to_degrees())
}

/// The next time the target sinks below the floor. If already low, end
/// now. A circumpolar target may clear it through lower culmination.
pub fn sets_below(site: (f64, f64), target: Place, floor: f64, now: u64) -> Option<u64> {
    let altitude = |at| {
        let (ra, dec) = apparent(target, at);
        horizontal(site, ra, dec, at).1
    };
    if altitude(now) < floor {
        return Some(now);
    }
    let (ra, _) = apparent(target, now);
    let ha = local_sidereal(site.1, now) - ra * 15.;
    let until_low = (180. - ha).rem_euclid(360.) / 15. * HOUR_MS / SIDEREAL_RATE;
    let mut low = now + until_low.round() as u64;
    if altitude(low) >= floor {
        return None;
    }
    let mut high = now;
    while low - high > 100 {
        let mid = high + (low - high) / 2;
        if altitude(mid) < floor {
            low = mid;
        } else {
            high = mid;
        }
    }
    Some(high)
}

type Vector = [f64; 3];

fn vector((ra, dec): Place) -> Vector {
    let ((sin_ra, cos_ra), (sin_dec, cos_dec)) =
        (ra.to_radians().sin_cos(), dec.to_radians().sin_cos());
    [cos_dec * cos_ra, cos_dec * sin_ra, sin_dec]
}

fn place([x, y, z]: Vector) -> Place {
    let ra = y.atan2(x).to_degrees().rem_euclid(360.0);
    (ra, z.atan2(x.hypot(y)).to_degrees())
}

fn dot(a: Vector, b: Vector) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: Vector, b: Vector) -> Vector {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

/// The angle between two places, in arcseconds.
pub fn separation_arcsec(a: Place, b: Place) -> f64 {
    let (a, b) = (vector(a), vector(b));
    let c = cross(a, b);
    dot(c, c).sqrt().atan2(dot(a, b)).to_degrees() * 3600.0
}

/// Where to aim next, after aiming at `aim` came out at `seen` and not at
/// `target`. It turns the sky by the way from `seen` to `target`, which
/// works at a pole as well, where differences in right ascension do not.
pub fn corrected(aim: Place, seen: Place, target: Place) -> Place {
    let (aim, seen, target) = (vector(aim), vector(seen), vector(target));
    // Rodrigues' rotation, with the axis as long as the angle's sine
    let axis = cross(seen, target);
    let cosine = dot(seen, target);
    let turned = cross(axis, aim);
    let along = dot(axis, aim) / (1.0 + cosine);
    place([0, 1, 2].map(|i| aim[i] * cosine + turned[i] + axis[i] * along))
}

#[cfg(test)]
mod tests {
    use super::*;

    const ARCSECOND: f64 = 1.0 / 3600.0;
    const AT_MS: u64 = 1_857_702_816_000; // 2028-11-13T04:33:36Z

    /// Meeus, *Astronomical Algorithms*, examples 21.b and 23.a: θ Persei
    /// on 2028 November 13.19. Its J2000 place is given with its proper
    /// motion to that date already added.
    #[test]
    fn a_published_apparent_place_goes_back_to_j2000_and_forth() {
        let apparent_place = (
            2.0 + 46.0 / 60.0 + 14.390 / 3600.0,
            49.0 + 21.0 / 60.0 + 7.45 / 3600.0,
        );
        let mean = (41.054_063, 49.227_750);
        let (ra, dec) = j2000(apparent_place.0, apparent_place.1, AT_MS);
        assert!((ra - mean.0).abs() < ARCSECOND, "{ra}");
        assert!((dec - mean.1).abs() < ARCSECOND, "{dec}");
        let (ra, dec) = apparent(mean, AT_MS);
        assert!((ra - apparent_place.0).abs() * 15.0 < ARCSECOND, "{ra}");
        assert!((dec - apparent_place.1).abs() < ARCSECOND, "{dec}");
    }

    #[test]
    fn there_and_back_is_the_same_place() {
        for place in [(0.0, 0.0), (359.9999, -45.0), (83.8, -5.4), (200.0, 89.99)] {
            let (ra, dec) = apparent(place, AT_MS);
            assert!((0.0..24.0).contains(&ra), "{ra}");
            let off = separation_arcsec(j2000(ra, dec, AT_MS), place);
            assert!(off < 0.001, "{place:?}: {off}");
        }
    }

    #[test]
    fn hour_angles_grow_with_the_sky() {
        let zero = sidereal_zero(6.0, AT_MS);
        let near = |a: f64, b: f64| assert!((a - b).abs() < 1e-5, "{a} is not {b}");
        near(hour_angle(6.0, zero, AT_MS), 0.0);
        near(hour_angle(7.5, zero, AT_MS), -1.5);
        // a sidereal day is 236 s short of the clock's
        near(hour_angle(6.0, zero, AT_MS + 86_164_091), 0.0);
        near(hour_angle(6.0, zero, AT_MS + 3_600_000), 1.002_738);
        near(hour_angle(23.0, zero, AT_MS), 7.0);
        near(hour_angle(18.5, zero, AT_MS), 11.5);
    }

    #[test]
    fn altitude_floors_include_a_transit_and_polar_targets() {
        let site = (0., 0.);
        let ra = local_sidereal(0., AT_MS) / 15.;
        let target = j2000(ra, 0., AT_MS);
        assert!((horizontal(site, ra, 0., AT_MS).1 - 90.).abs() < 0.001);
        let crossing = sets_below(site, target, 30., AT_MS).unwrap();
        assert!(((crossing - AT_MS) as f64 / HOUR_MS - 4. / SIDEREAL_RATE).abs() < 0.001);
        assert_eq!(
            sets_below(site, target, 30., crossing + 1000),
            Some(crossing + 1000)
        );
        let polar = j2000(ra, 80., AT_MS);
        assert_eq!(sets_below((60., -120.), polar, 35., AT_MS), None);
    }

    #[test]
    fn separations_hold_at_any_size() {
        let near = |a: f64, b: f64| (a - b).abs() < 1e-6 * b.max(1.0);
        assert!(near(separation_arcsec((10.0, 0.0), (10.0, 1.0)), 3600.0));
        assert!(near(separation_arcsec((0.0, 0.0), (180.0, 0.0)), 648_000.0));
        assert!(near(separation_arcsec((359.5, 0.0), (0.5, 0.0)), 3600.0));
        // a hundredth of an arcsecond, 60° up, where RA counts half
        let off = separation_arcsec((30.0, 60.0), (30.0 + 0.02 * ARCSECOND, 60.0));
        assert!((off - 0.01).abs() < 1e-6, "{off}");
        assert_eq!(separation_arcsec((30.0, 60.0), (30.0, 60.0)), 0.0);
    }

    /// Whatever turn the mount is out by, the correction takes most of it
    /// away, at the pole as well.
    #[test]
    fn a_correction_lands_on_the_target() {
        for target in [(83.8, -5.4), (359.99, 45.0), (10.0, 89.9), (250.0, -89.9)] {
            // a mount out by 2° in hour angle and half a degree in height
            let mount = |(ra, dec): Place| {
                let turned = vector((ra + 2.0, dec));
                let (sin, cos) = 0.5_f64.to_radians().sin_cos();
                let [x, y, z] = turned;
                place([x, y * cos - z * sin, y * sin + z * cos])
            };
            let mut aim = target;
            for _ in 0..3 {
                aim = corrected(aim, mount(aim), target);
            }
            let off = separation_arcsec(mount(aim), target);
            assert!(off < 1.0, "{target:?}: {off}");
        }
        // nothing to correct
        let same = corrected((83.8, -5.4), (83.8, -5.4), (83.8, -5.4));
        assert!(separation_arcsec(same, (83.8, -5.4)) < 1e-6);
    }
}
