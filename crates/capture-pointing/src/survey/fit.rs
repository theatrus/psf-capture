//! Diagnostic fit of the six equatorial terms. See docs/pointing-survey.md.
use capture_astro::{apparent, separation_arcsec};
use capture_types::{PlateSolution, SurveyFit, SurveyPoint, SurveySample, SurveyStats};
use nalgebra::{DMatrix, DVector};

pub(super) fn sample(
    at: (f64, f64),
    sequence: u64,
    midpoint_ms: u64,
    hour_angle: f64,
    solution: PlateSolution,
) -> SurveySample {
    let (ra, dec) = apparent((solution.ra_hours * 15., solution.dec_degrees), midpoint_ms);
    let separation_arcsec = separation_arcsec((at.0 * 15., at.1), (ra * 15., dec));
    // Resolve the great-circle distance along the bearing at the target.
    // Sines and cosines carry the bearing across 0h without an RA jump.
    let (sin_h, cos_h) = ((at.0 - ra) * 15.).to_radians().sin_cos();
    let (sin_d, cos_d) = at.1.to_radians().sin_cos();
    let (sin_s, cos_s) = dec.to_radians().sin_cos();
    let west = cos_s * sin_h;
    let north = sin_s * cos_d - cos_s * sin_d * cos_h;
    let scale = separation_arcsec / west.hypot(north).max(f64::EPSILON);
    SurveySample {
        reference: None,
        sequence,
        midpoint_ms,
        hour_angle,
        solution,
        west_arcsec: west * scale,
        north_arcsec: north * scale,
        separation_arcsec,
    }
}

pub(super) fn stats(points: &[SurveyPoint]) -> Option<SurveyStats> {
    let rows: Vec<_> = points
        .iter()
        .filter_map(|p| {
            let s = p.sample.as_ref()?;
            Some((p.dec_degrees, s))
        })
        .collect();
    let n = rows.len();
    if n == 0 {
        return None;
    }
    let mut errors: Vec<_> = rows.iter().map(|(_, s)| s.separation_arcsec).collect();
    errors.sort_by(f64::total_cmp);
    let mean = |value: fn(&SurveySample) -> f64| {
        rows.iter().map(|(_, s)| value(s)).sum::<f64>() / n as f64
    };
    Some(SurveyStats {
        used: n as u8,
        median_arcsec: (errors[(n - 1) / 2] + errors[n / 2]) * 0.5,
        rms_arcsec: mean(|s| s.separation_arcsec.powi(2)).sqrt(),
        worst_arcsec: errors[n - 1],
        mean_west_arcsec: mean(|s| s.west_arcsec),
        mean_north_arcsec: mean(|s| s.north_arcsec),
        fit: solve(&rows).map(|s| s.0),
    })
}

// Columns IH, ID, CH, NP, MA, ME in the tangent plane. Project
// the hour angle equation by cos dec to obtain the west component.
fn design(dec: f64, ha: f64) -> [[f64; 6]; 2] {
    let (sh, ch) = (ha * 15.).to_radians().sin_cos();
    let (sd, cd) = dec.to_radians().sin_cos();
    [
        [cd, 0., 1., sd, -ch * sd, sh * sd],
        [0., 1., 0., 0., sh, ch],
    ]
}

pub(super) fn residual(terms: [f64; 6], dec: f64, s: &SurveySample) -> f64 {
    let [west, north] = design(dec, s.hour_angle)
        .map(|row| row.into_iter().zip(terms).map(|(a, b)| a * b).sum::<f64>());
    (s.west_arcsec - west).hypot(s.north_arcsec - north)
}

pub(super) fn solve(rows: &[(f64, &SurveySample)]) -> Option<(SurveyFit, [f64; 6])> {
    // Minimum two observations per term. Large offsets invalidate the
    // small-angle approximation but still belong in the raw statistics.
    if rows.len() < 6 || rows.iter().any(|(_, s)| s.separation_arcsec > 3600.) {
        return None;
    }
    let mut a = DMatrix::zeros(2 * rows.len(), 6);
    let mut b = DVector::zeros(a.nrows());
    for (i, (dec, sample)) in rows.iter().enumerate() {
        let [west, north] = design(*dec, sample.hour_angle);
        a.row_mut(2 * i).copy_from_slice(&west);
        a.row_mut(2 * i + 1).copy_from_slice(&north);
        b[2 * i] = sample.west_arcsec;
        b[2 * i + 1] = sample.north_arcsec;
    }
    let svd = a.clone().try_svd(true, true, f64::EPSILON * 5., 200)?;
    // A clipped grid can leave the readout, tilt and cone terms
    // indistinguishable. Suppress the fit instead of filling in zeroes.
    let values = &svd.singular_values;
    if values.min() <= values.max() / 200. {
        return None;
    }
    let inverse = svd.pseudo_inverse(f64::EPSILON).ok()?;
    let terms = &inverse * &b;
    let rss = (a * &terms - b).norm_squared();
    let sigma = (rss / (2 * rows.len() - 6) as f64).sqrt();
    let uncertainty = |j| inverse.row(j).norm() * sigma;
    Some((
        SurveyFit {
            cone_arcsec: terms[2].abs(),
            cone_sigma_arcsec: uncertainty(2),
            polar_arcsec: terms[4].hypot(terms[5]),
            polar_sigma_arcsec: uncertainty(4).hypot(uncertainty(5)),
            residual_rms_arcsec: (rss / rows.len() as f64).sqrt(),
        },
        std::array::from_fn(|i| terms[i]),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solve(ra_hours: f64, dec_degrees: f64) -> PlateSolution {
        PlateSolution {
            ra_hours,
            dec_degrees,
            scale_arcsec: 1.,
            rotation_degrees: 0.,
            mirrored: false,
            matched_stars: 30,
            rms_arcsec: 0.1,
            mount_offset_arcsec: None,
        }
    }

    #[test]
    fn measurement_crosses_zero_and_preserves_signed_arcseconds() {
        let time = 1_700_000_000_000;
        let sky = capture_astro::j2000(23.999, 60.001, time);
        let s = sample((0.001, 60.), 1, time, 1., solve(sky.0 / 15., sky.1));
        assert!((s.west_arcsec - 54.).abs() < 0.01, "{s:?}");
        assert!((s.north_arcsec - 3.6).abs() < 0.02);
        assert!((s.west_arcsec.hypot(s.north_arcsec) - s.separation_arcsec).abs() < 1e-6);
    }

    #[test]
    fn recovers_collimation_and_polar_tilt_in_the_presence_of_readout_errors() {
        let mut points = vec![];
        for dec in [-12_f64, 20., 52.] {
            for hour in [-1_f64, -2.5, -4., -5.] {
                let (sh, ch) = (hour * 15.).to_radians().sin_cos();
                let (sd, cd) = dec.to_radians().sin_cos();
                let west = -14. * cd + 51. + (27. - 30. * ch + 40. * sh) * sd;
                let north = -12. + 30. * sh + 40. * ch;
                points.push(SurveyPoint {
                    path: None,
                    ra_hours: 1.,
                    dec_degrees: dec,
                    azimuth: 0.,
                    altitude: 30.,
                    problem: None,
                    blocked: None,
                    sample: Some(SurveySample {
                        reference: None,
                        sequence: 1,
                        midpoint_ms: 0,
                        hour_angle: hour,
                        solution: solve(1., dec),
                        west_arcsec: west,
                        north_arcsec: north,
                        separation_arcsec: west.hypot(north),
                    }),
                });
            }
        }
        assert!(stats(&[]).is_none());
        assert!(stats(&points[..8]).unwrap().fit.is_none());
        points[0].sample = None;
        points[0].problem = Some("No solve".into());
        let result = stats(&points).unwrap();
        assert_eq!(result.used, 11);
        let fit = result.fit.unwrap();
        assert!((fit.cone_arcsec - 51.).abs() < 1e-6, "{fit:?}");
        assert!((fit.polar_arcsec - 50.).abs() < 1e-6);
        assert!(fit.residual_rms_arcsec < 1e-6);
        assert!(fit.polar_sigma_arcsec < 1e-6 && fit.cone_sigma_arcsec < 1e-6);
    }
}
