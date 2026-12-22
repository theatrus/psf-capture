// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.
//
// Ported from the Hocus Focus plugin for N.I.N.A.,
// Copyright © 2021 - 2026 George Hilios.

//! Choosing between the models, and what counts as an outlier.
//!
//! A point goes only if every model that fits calls it an outlier, so a
//! curve that leans is not mistaken for one with a bad point. An uneven
//! model must then beat the symmetric one by more than its extra parameter
//! would by chance. Of those left, the one surest of its vertex wins.

use crate::fit::{Fit, fit, median_deviation};
use crate::{Model, Point};
use std::cmp::Ordering;

/// How sure a lean must be before it is believed.
const LEAN_CONFIDENCE: f64 = 0.95;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rules {
    /// The sweep's step.
    pub step: f64,
    /// The most outliers to leave out. Hocus Focus's default is none: a
    /// stray point already counts for less in every fit.
    pub max_outliers: usize,
    /// How sure an outlier must be.
    pub confidence: f64,
}

impl Rules {
    pub fn new(step: f64) -> Self {
        Self {
            step,
            max_outliers: 0,
            confidence: 0.95,
        }
    }
}

/// The chosen fit, and the points it leaves out.
#[derive(Debug, Clone, PartialEq)]
pub struct Choice {
    pub fit: Fit,
    pub outliers: Vec<Point>,
}

/// Fits every model and picks one. `points` must be in order of position,
/// with [`regularize`](crate::regularize)d spreads.
pub fn choose(points: &[Point], rules: &Rules) -> Option<Choice> {
    let proposals: Vec<Vec<Point>> = Model::ALL
        .iter()
        .filter_map(|&model| Some(fit_without_outliers(model, points, rules)?.1))
        .collect();
    let outliers: Vec<Point> = match proposals.split_first() {
        Some((first, others)) if !others.is_empty() => {
            let agreed = |p: &&Point| others.iter().all(|other| other.contains(p));
            first.iter().filter(agreed).copied().collect()
        }
        _ => Vec::new(),
    };
    let kept: Vec<Point> = points
        .iter()
        .filter(|p| !outliers.contains(p))
        .copied()
        .collect();

    let fits: Vec<Fit> = Model::ALL
        .iter()
        .filter_map(|&model| fit(model, &kept, rules.step))
        .collect();
    let (first, last) = (points.first()?.position, points.last()?.position);
    let inside = |f: &&Fit| (first..=last).contains(&f.position);
    let mut candidates: Vec<&Fit> = fits.iter().filter(inside).collect();
    if let Some(&even) = candidates.iter().find(|f| f.model == Model::Symmetric) {
        let better: Vec<&Fit> = candidates
            .iter()
            .filter(|f| f.model != Model::Symmetric)
            .filter(|f| lean_is_real(even.chi_squared, f.chi_squared, kept.len()))
            .copied()
            .collect();
        candidates = if better.is_empty() {
            vec![even]
        } else {
            better
        };
    }
    let sure = |f: &Fit| f.position_error;
    let steady = |f: &Fit| leave_one_out(f.model, &kept, rules.step);
    let best = if candidates.is_empty() {
        // no vertex inside the sweep; its caller sees that it is outside
        fits.iter().find(|f| f.model == Model::Tilted)
    } else if candidates.iter().any(|f| sure(f).is_some()) {
        lowest(&candidates, sure)
    } else {
        lowest(&candidates, steady)
    };
    Some(Choice {
        fit: best?.clone(),
        outliers,
    })
}

/// The fit with the lowest `score`, then the better match.
fn lowest<'a>(fits: &[&'a Fit], score: impl Fn(&Fit) -> Option<f64>) -> Option<&'a Fit> {
    let scored = fits.iter().map(|&f| (score(f).unwrap_or(f64::INFINITY), f));
    let by = |(a, f): &(f64, &Fit), (b, g): &(f64, &Fit)| -> Ordering {
        a.total_cmp(b)
            .then(f.reduced_chi_squared.total_cmp(&g.reduced_chi_squared))
            .then(g.r_squared.total_cmp(&f.r_squared))
    };
    scored.min_by(by).map(|(_, f)| f)
}

/// Whether an uneven fit beats the symmetric one by more than chance: a
/// nested F-test on one more parameter.
fn lean_is_real(even: f64, uneven: f64, points: usize) -> bool {
    let Some(spare) = points.checked_sub(5).filter(|&spare| spare > 0) else {
        return false;
    };
    if !(uneven > 0.0 && even > uneven) {
        return false;
    }
    let f = (even - uneven) / (uneven / spare as f64);
    // an F with one degree over is the square of a t
    let x = student_x(LEAN_CONFIDENCE, spare);
    f > spare as f64 * x / (1.0 - x)
}

/// Fits a model, leaving out its own outliers one at a time.
pub(crate) fn fit_without_outliers(
    model: Model,
    points: &[Point],
    rules: &Rules,
) -> Option<(Fit, Vec<Point>)> {
    let mut kept = points.to_vec();
    let mut outliers = Vec::new();
    let mut best = fit(model, &kept, rules.step)?;
    while outliers.len() < rules.max_outliers {
        let Some(at) = outlier(&best, &kept, rules.confidence) else {
            break;
        };
        let mut fewer = kept.clone();
        let gone = fewer.remove(at);
        let Some(refit) = fit(model, &fewer, rules.step) else {
            break;
        };
        (best, kept) = (refit, fewer);
        outliers.push(gone);
    }
    Some((best, outliers))
}

/// The point furthest from the curve, if it is too far to be chance: Grubbs's
/// test, with the median and its deviation.
fn outlier(fit: &Fit, points: &[Point], confidence: f64) -> Option<usize> {
    let n = points.len();
    if n <= 3 {
        return None;
    }
    let off: Vec<f64> = points
        .iter()
        .map(|p| (p.hfr - fit.at(p.position)) / p.spread.abs().max(1e-6))
        .collect();
    let (middle, mut scale) = median_deviation(&off);
    if scale.is_nan() || scale <= 0.0 {
        let mean = off.iter().sum::<f64>() / n as f64;
        let squares: f64 = off.iter().map(|r| (r - mean).powi(2)).sum();
        scale = (squares / (n - 1) as f64).sqrt();
    }
    if scale.is_nan() || scale <= 0.0 {
        return None;
    }
    let far = |i: &usize| (off[*i] - middle).abs() / scale;
    // the first of equals
    let worst = (0..n).rev().max_by(|a, b| far(a).total_cmp(&far(b)))?;
    let x = student_x(1.0 - (1.0 - confidence) / n as f64, n - 2);
    let limit = (n - 1) as f64 / (n as f64).sqrt() * x.sqrt();
    (far(&worst) >= limit).then_some(worst)
}

/// For Student's t with `freedom` degrees, `t² / (t² + freedom)` at the t
/// that `share` of values stay within, either side. Both tests need it in
/// this form.
fn student_x(share: f64, freedom: usize) -> f64 {
    // Abramowitz and Stegun 26.7.3 and 26.7.4, with t = √freedom · tan θ
    let within = |angle: f64| -> f64 {
        let (sin, cos) = angle.sin_cos();
        let odd = freedom % 2 == 1;
        let mut term = if odd { cos } else { 1.0 };
        let mut sum = if freedom == 1 { 0.0 } else { term };
        let mut k = if odd { 3 } else { 2 };
        while k + 2 <= freedom {
            term *= cos * cos * (k - 1) as f64 / k as f64;
            sum += term;
            k += 2;
        }
        match odd {
            true => (angle + sin * sum) / std::f64::consts::FRAC_PI_2,
            false => sin * sum,
        }
    };
    let (mut low, mut high) = (0.0, std::f64::consts::FRAC_PI_2);
    for _ in 0..80 {
        let middle = 0.5 * (low + high);
        if within(middle) < share {
            low = middle;
        } else {
            high = middle;
        }
    }
    (0.5 * (low + high)).sin().powi(2)
}

/// How far best focus moves when each point in turn is left out: the
/// standard deviation, in steps. None with fewer than 5 points.
pub fn leave_one_out(model: Model, points: &[Point], step: f64) -> Option<f64> {
    if points.len() < 5 {
        return None;
    }
    let positions: Vec<f64> = (0..points.len())
        .filter_map(|skip| {
            let mut fewer = points.to_vec();
            fewer.remove(skip);
            Some(fit(model, &fewer, step)?.position).filter(|x| x.is_finite())
        })
        .collect();
    let n = positions.len();
    if n < 2 {
        return None;
    }
    let mean = positions.iter().sum::<f64>() / n as f64;
    let squares: f64 = positions.iter().map(|x| (x - mean).powi(2)).sum();
    Some((squares / (n - 1) as f64).sqrt())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn students_t_is_the_tables() {
        // the t that 95% stay within
        for (freedom, t) in [
            (1, 12.706),
            (2, 4.303),
            (3, 3.182),
            (4, 2.776),
            (5, 2.571),
            (10, 2.228),
            (13, 2.160),
        ] {
            let x = student_x(0.95, freedom);
            let found = (freedom as f64 * x / (1.0 - x)).sqrt();
            assert!((found - t).abs() < 0.001, "{freedom}: {found}, not {t}");
        }
    }
}
