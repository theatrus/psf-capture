// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.
//
// Ported from the Hocus Focus plugin for N.I.N.A.,
// Copyright © 2021 - 2026 George Hilios.

//! Fitting one model to measured points.

use crate::Point;
use crate::model::{Model, Params, Shape};
use crate::solve;

/// The smallest HFR taken for a star's, in pixels.
const LEAST_HFR: f64 = 0.1;
/// The smallest spread a point may claim, as a share of the sweep's median.
/// Without it, a frame of two like stars once outweighed all the others.
const LEAST_SPREAD: f64 = 0.2;
/// Past how many deviations a point starts to count for less.
const HUBER: f64 = 1.5;
const HUBER_ROUNDS: usize = 10;

/// A fitted curve.
#[derive(Debug, Clone, PartialEq)]
pub struct Fit {
    pub model: Model,
    /// Best focus, where the curve is lowest, and its HFR there.
    pub position: f64,
    pub hfr: f64,
    /// How much of the points' variation the curve explains, 1 at best.
    pub r_squared: f64,
    /// The weighted squares left over. The weights come from how much the
    /// stars differ, which says too much, so values far below 1 are usual
    /// and only compare runs with each other.
    pub chi_squared: f64,
    pub reduced_chi_squared: f64,
    /// One standard deviation of `position`, in steps. None if the points
    /// are too few to tell, or do not pin it down.
    pub position_error: Option<f64>,
    shape: Shape,
    params: Params,
}

impl Fit {
    /// The curve's HFR at a position.
    pub fn at(&self, position: f64) -> f64 {
        self.shape.value(&self.params, position)
    }
}

/// Gives each point a spread that is fit to weigh it by: an unknown one
/// becomes the sweep's median, and a tiny one is raised.
pub fn regularize(points: &[Point]) -> Vec<Point> {
    let known = |p: &Point| p.spread.is_finite() && p.spread > 0.0;
    let mut spreads: Vec<f64> = points
        .iter()
        .filter(|p| known(p))
        .map(|p| p.spread)
        .collect();
    let median = median(&mut spreads);
    let fixed = |p: &Point| Point {
        spread: match median {
            None => 1.0,
            Some(m) if known(p) => p.spread.max(LEAST_SPREAD * m),
            Some(m) => m,
        },
        ..*p
    };
    points.iter().map(fixed).collect()
}

/// Fits `model` to `points`, which must be in order of position, from a
/// sweep every `step` steps. None if they give no curve.
pub fn fit(model: Model, points: &[Point], step: f64) -> Option<Fit> {
    let used = || points.iter().filter(|p| p.hfr >= LEAST_HFR);
    let xs: Vec<f64> = used().map(|p| p.position).collect();
    let ys: Vec<f64> = used().map(|p| p.hfr).collect();
    let weights: Vec<f64> = used().map(|p| 1.0 / p.spread.abs().max(1e-6)).collect();
    if xs.is_empty() {
        return None;
    }
    let shape = Shape::new(model, &xs, step);
    let mut start = shape.start(&xs, &ys)?;

    // points far off the curve count for less, then it is fitted again
    let mut robust = weights.clone();
    let mut params = None;
    let mut before = f64::INFINITY;
    for _ in 0..HUBER_ROUNDS {
        let Some(found) = solve::solve(&shape, &start, &xs, &ys, &robust) else {
            break;
        };
        params = Some(found);
        start.guess = found;
        let off = |(&x, &y): (&f64, &f64)| shape.value(&found, x) - y;
        let residuals: Vec<f64> = xs.iter().zip(&ys).map(off).collect();
        let (middle, deviation) = median_deviation(&residuals);
        if deviation.is_nan() || deviation <= 0.0 {
            break;
        }
        for ((robust, &weight), &residual) in robust.iter_mut().zip(&weights).zip(&residuals) {
            let away = (residual - middle).abs();
            *robust = weight * (HUBER * deviation / away).min(1.0);
        }
        let total: f64 = residuals.iter().map(|r| r.abs()).sum();
        if (before - total).abs() <= 1e-6 * total.max(1.0) {
            break;
        }
        before = total;
    }
    let params = params?;

    let position = shape.vertex(&params);
    let squares = |w: f64, d: f64| w * d * d;
    let weighted = ys.iter().zip(&weights).map(|(y, w)| y * w);
    let mean = weighted.sum::<f64>() / weights.iter().sum::<f64>();
    let (mut chi_squared, mut left, mut all) = (0.0, 0.0, 0.0);
    for ((&x, &y), &w) in xs.iter().zip(&ys).zip(&weights) {
        let residual = shape.value(&params, x) - y;
        chi_squared += squares(w * w, residual);
        left += squares(w, residual);
        all += squares(w, y - mean);
    }
    let spare = xs.len().saturating_sub(model.parameters()).max(1);
    Some(Fit {
        model,
        position,
        hfr: shape.value(&params, position),
        r_squared: if all > 0.0 { 1.0 - left / all } else { 0.0 },
        chi_squared,
        reduced_chi_squared: chi_squared / spare as f64,
        position_error: position_error(&shape, &params, &xs, &ys, &weights, chi_squared),
        shape,
        params,
    })
}

/// The vertex's standard error, from the fit's covariance.
fn position_error(
    shape: &Shape,
    params: &Params,
    xs: &[f64],
    ys: &[f64],
    weights: &[f64],
    chi_squared: f64,
) -> Option<f64> {
    let n = shape.model.parameters();
    let spare = xs.len().checked_sub(n).filter(|&spare| spare > 0)?;
    let (normal, _) = solve::normal(shape, params, xs, ys, weights);
    let covariance = solve::invert(&normal, n)?;
    let g = shape.vertex_gradient(params);
    let mut variance = 0.0;
    for i in 0..n {
        for j in 0..n {
            variance += g[i] * covariance[i][j] * g[j];
        }
    }
    let error = (variance * chi_squared / spare as f64).sqrt();
    // one wider than the sweep does not place focus at all
    let span = xs[xs.len() - 1] - xs[0];
    (error > 0.0 && (span <= 0.0 || error <= span)).then_some(error)
}

pub(crate) fn median(values: &mut [f64]) -> Option<f64> {
    values.sort_by(f64::total_cmp);
    let middle = values.len() / 2;
    let upper = *values.get(middle)?;
    Some(match values.len() % 2 {
        1 => upper,
        _ => (values[middle - 1] + upper) / 2.0,
    })
}

/// The median, and 1.483 × the median absolute deviation from it.
pub(crate) fn median_deviation(values: &[f64]) -> (f64, f64) {
    let middle = median(&mut values.to_vec()).unwrap_or(f64::NAN);
    let mut away: Vec<f64> = values.iter().map(|v| (v - middle).abs()).collect();
    (middle, 1.483 * median(&mut away).unwrap_or(f64::NAN))
}
