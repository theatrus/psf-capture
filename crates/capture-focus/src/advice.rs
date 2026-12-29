//! Next-sweep suggestions, bounded by the range and exposure just tested.
use super::{Curve, Sweep};
use capture_types::{FocusAdvice, FrameStats};

/// Both wings of every fitted model rise away from its vertex. Find the
/// first crossing with a bounded search, including asymmetric fits.
fn width(limit: f64, hfr: f64, at: impl Fn(f64) -> f64) -> (f64, bool) {
    let wing = |sign: f64| {
        let mut high = limit;
        let mut low = 0.;
        let target = 3. * hfr;
        if at(sign * high) < target {
            return (high, true);
        }
        for _ in 0..36 {
            let mid = (low + high) * 0.5;
            if at(mid * sign) < target {
                low = mid;
            } else {
                high = mid;
            }
        }
        (high, false)
    };
    let (left, l) = wing(-1.);
    let (right, r) = wing(1.);
    ((left + right) * 0.5, l || r)
}

fn exposure(seconds: f64, snr20: Option<f64>) -> (f64, bool) {
    // Photon-limited estimate. Avoid a drastic change on a single run.
    // With fewer than 20 stars, try a longer exposure and flag the cap.
    let scale = snr20
        .filter(|s| *s > 0.)
        .map_or(f64::INFINITY, |s| (10. / s).powi(2));
    let next = (seconds * scale.clamp(0.25, 4.)).min(30.);
    (next, !(0.25..=4.).contains(&scale) || seconds * scale > 30.)
}

impl Sweep {
    /// For a verified AF use the check frame. A monotone backlash leg
    /// has no check, so use its closest measured, retained point.
    pub(super) fn suggest(&mut self, curve: &Curve, first: usize) {
        let (low, high) = self.measured_range();
        let fit = &curve.fit;
        let limit = 0.75 * f64::from(high - low);
        if limit <= 0. || fit.hfr <= 0. || !fit.hfr.is_finite() {
            return;
        }
        let (half, step_limited) = width(limit, fit.hfr, |x| fit.at(fit.position + x));
        let nearest = self.frames[first..]
            .iter()
            .filter(|f| {
                f.purpose == super::Purpose::Check
                    || self.run.points.iter().any(|p| {
                        p.position == f.position && p.hfr.is_some() && p.left_out.is_none()
                    })
            })
            .min_by(|a, b| {
                let distance = |x: i32| (f64::from(x) - fit.position).abs();
                distance(a.position).total_cmp(&distance(b.position))
            });
        let snr20 = nearest
            .and_then(|frame| frame.stats.as_ref())
            .and_then(twentieth);
        let (seconds, exposure_limited) = exposure(self.run.request.seconds, snr20);
        if let Some(drawn) = &mut self.run.curve {
            drawn.advice = Some(FocusAdvice {
                step: (half / 3.5).round().max(1.) as u32,
                step_limited,
                seconds,
                exposure_limited,
                snr20,
                relative_error: fit.position_error.map(|e| e / f64::from(self.step)),
            });
        }
    }
}

fn twentieth(stats: &FrameStats) -> Option<f64> {
    stats
        .stars
        .get(19)
        .map(|s| s.snr)
        .filter(|s| s.is_finite() && *s > 0.)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn step_uses_both_wings_and_stops_at_the_growth_limit() {
        let fitted = |x: f64| (4. + (x / if x < 0. { 1. } else { 2. }).powi(2)).sqrt();
        let (half, capped) = width(100., 2., fitted);
        assert!((half - 1.5 * 32_f64.sqrt()).abs() < 1e-6 && !capped);
        assert_eq!(width(4., 2., fitted), (4., true));
    }

    #[test]
    fn exposure_seeks_ten_and_limits_each_change() {
        assert_eq!(exposure(2., Some(10.)), (2., false));
        assert_eq!(exposure(2., Some(5.)), (8., false));
        assert_eq!(exposure(2., Some(0.1)), (8., true));
        assert_eq!(exposure(20., None), (30., true));
        assert_eq!(exposure(60., Some(10.)), (30., true));
        assert_eq!(exposure(2., Some(200.)), (0.5, true));
    }
}
