//! Optical refraction for inspection only. Geometric horizons, pointing
//! and driver coordinates do not use these estimates.
use anyhow::{Result, ensure};
use capture_types::{Atmosphere, RefractionReport};

/// Estimate vertical displacement in arcseconds for a geometric altitude.
/// SOFA atioq needs only the incident direction here. Use a zero latitude
/// reference frame with the requested elevation on the equator and no
/// diurnal aberration so only the refraction term changes the ray.
pub fn estimate(
    at_ms: u64,
    geometric_degrees: f64,
    conditions: Atmosphere,
) -> Result<RefractionReport> {
    ensure!(
        (5.0..=90.0).contains(&geometric_degrees),
        "Use altitude 5° to 90°"
    );
    let Atmosphere {
        pressure_hpa,
        temperature_c,
        humidity_percent,
        wavelength_nm,
    } = conditions;
    ensure!(
        pressure_hpa == 0. || (200.0..=1100.0).contains(&pressure_hpa),
        "Use local pressure 200–1100 hPa or 0"
    );
    ensure!(
        (-80.0..=60.0).contains(&temperature_c),
        "Use temperature −80 to 60 °C"
    );
    ensure!(
        (0.0..=100.0).contains(&humidity_percent),
        "Use humidity 0–100%"
    );
    ensure!(
        (300.0..=2500.0).contains(&wavelength_nm),
        "Use wavelength 300–2500 nm"
    );
    let (refa, refb) = sofars::astro::refco(
        pressure_hpa,
        temperature_c,
        humidity_percent / 100.,
        wavelength_nm / 1000.,
    );
    let view = sofars::astro::IauAstrom {
        cphi: 1.,
        sphi: 0.,
        eral: 0.,
        diurab: 0.,
        refa,
        refb,
        ..Default::default()
    };
    let (_, zenith, ..) = sofars::astro::atioq((geometric_degrees - 90.).to_radians(), 0., &view);
    let observed_degrees = if pressure_hpa == 0. {
        geometric_degrees
    } else {
        90. - zenith.to_degrees()
    };
    let lift_arcsec = (observed_degrees - geometric_degrees) * 3600.;
    ensure!(
        lift_arcsec.is_finite() && lift_arcsec >= -1e-8,
        "Check observing conditions"
    );
    Ok(RefractionReport {
        at_ms,
        geometric_degrees,
        observed_degrees,
        lift_arcsec: lift_arcsec.max(0.),
        conditions,
        low: geometric_degrees < 15.,
        azimuth_degrees: None,
        orientation: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    const AIR: Atmosphere = Atmosphere {
        pressure_hpa: 830.,
        temperature_c: 10.,
        humidity_percent: 50.,
        wavelength_nm: 550.,
    };
    #[test]
    fn optical_lift_matches_erfa_from_low_altitude_to_zenith() {
        for (angle, reference) in [
            (5., 455.7236946514479),
            (15., 174.49797906623417),
            (30., 82.20877969880291),
            (60., 27.503569036019826),
            (80., 8.403282554871794),
            (90., 0.),
        ] {
            let estimate = estimate(42, angle, AIR).unwrap();
            assert_eq!(estimate.low, angle < 15.);
            assert!(
                (estimate.lift_arcsec - reference).abs() < 1e-7,
                "{estimate:?}"
            );
            assert_eq!(estimate.geometric_degrees, angle);
        }
    }

    #[test]
    fn zero_pressure_and_bad_conditions() {
        let vacuum = Atmosphere {
            pressure_hpa: 0.,
            ..AIR
        };
        assert_eq!(estimate(42, 31.3, vacuum).unwrap().lift_arcsec, 0.);
        for angle in [f64::NAN, -5., 4.99, 90.1] {
            assert!(estimate(1, angle, AIR).is_err());
        }
        for air in [
            Atmosphere {
                pressure_hpa: -1.,
                ..AIR
            },
            Atmosphere {
                pressure_hpa: 101325.,
                ..AIR
            },
            Atmosphere {
                temperature_c: f64::INFINITY,
                ..AIR
            },
            Atmosphere {
                humidity_percent: 102.,
                ..AIR
            },
            Atmosphere {
                wavelength_nm: 0.55,
                ..AIR
            },
        ] {
            assert!(estimate(1, 40., air).is_err());
        }
    }
}
