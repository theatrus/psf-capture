// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.
//
// Ported from the Hocus Focus plugin for N.I.N.A.,
// Copyright © 2021 - 2026 George Hilios.

//! Bounded least squares, for at most five parameters.
//!
//! Levenberg-Marquardt, in place of the ALGLIB solver Hocus Focus calls. A
//! step that would leave the bounds is cut to them, and a parameter that
//! rests on a bound and wants to go further sits out the next step.

use crate::model::{MOST, Params, Shape, Start};

type Matrix = [[f64; MOST]; MOST];

const ROUNDS: usize = 500;

/// The parameters that bring the weighted residuals lowest, near the start.
pub(crate) fn solve(
    shape: &Shape,
    start: &Start,
    xs: &[f64],
    ys: &[f64],
    weights: &[f64],
) -> Option<Params> {
    let n = shape.model.parameters();
    let cost = |p: &Params| -> f64 {
        let each = xs.iter().zip(ys).zip(weights);
        each.map(|((&x, &y), &w)| (w * (shape.value(p, x) - y)).powi(2))
            .sum()
    };
    let mut p = start.guess;
    let mut best = cost(&p);
    let mut damping = 1e-3;
    for _ in 0..ROUNDS {
        let (normal, slope) = normal(shape, &p, xs, ys, weights);
        // what may move, and what a bound holds
        let free: Vec<usize> = (0..n)
            .filter(|&i| {
                let held = (p[i] <= start.lower[i] && slope[i] > 0.0)
                    || (p[i] >= start.upper[i] && slope[i] < 0.0);
                !held
            })
            .collect();
        let mut improved = false;
        while damping < 1e16 {
            let mut left = [[0.0; MOST]; MOST];
            let mut right = [0.0; MOST];
            for (r, &i) in free.iter().enumerate() {
                for (c, &j) in free.iter().enumerate() {
                    left[r][c] = normal[i][j];
                }
                left[r][r] += damping * normal[i][i].max(1e-12);
                right[r] = -slope[i];
            }
            let Some(inverse) = invert(&left, free.len()) else {
                damping *= 10.0;
                continue;
            };
            let mut next = p;
            for (r, &i) in free.iter().enumerate() {
                let step: f64 = (0..free.len()).map(|c| inverse[r][c] * right[c]).sum();
                next[i] = (p[i] + step).clamp(start.lower[i], start.upper[i]);
            }
            let there = cost(&next);
            if there < best {
                let moved = (0..n).map(|i| (next[i] - p[i]).abs() / p[i].abs().max(1e-3));
                let moved = moved.fold(0.0, f64::max);
                let gained = (best - there) / best.max(f64::MIN_POSITIVE);
                (p, best) = (next, there);
                damping = (damping / 10.0).max(1e-12);
                improved = moved > 1e-12 || gained > 1e-14;
                break;
            }
            damping *= 10.0;
        }
        if !improved {
            break;
        }
    }
    (best.is_finite() && p.iter().all(|v| v.is_finite())).then_some(p)
}

/// The weighted `JᵀJ` and `Jᵀr` at `p`.
pub(crate) fn normal(
    shape: &Shape,
    p: &Params,
    xs: &[f64],
    ys: &[f64],
    weights: &[f64],
) -> (Matrix, Params) {
    let mut matrix = [[0.0; MOST]; MOST];
    let mut vector = [0.0; MOST];
    for ((&x, &y), &w) in xs.iter().zip(ys).zip(weights) {
        let g = shape.gradient(p, x);
        let residual = shape.value(p, x) - y;
        for i in 0..MOST {
            vector[i] += w * w * g[i] * residual;
            for j in 0..MOST {
                matrix[i][j] += w * w * g[i] * g[j];
            }
        }
    }
    (matrix, vector)
}

/// The inverse of the first `n` rows and columns, by Gauss-Jordan. The rows
/// are scaled first, since a position counts in thousands and a lean in
/// tenths.
pub(crate) fn invert(matrix: &Matrix, n: usize) -> Option<Matrix> {
    let scale: Vec<f64> = (0..n).map(|i| matrix[i][i].abs().sqrt()).collect();
    if scale.iter().any(|s| !(s.is_finite() && *s > 0.0)) {
        return None;
    }
    let mut a = [[0.0; MOST]; MOST];
    let mut inverse = [[0.0; MOST]; MOST];
    for i in 0..n {
        inverse[i][i] = 1.0;
        for j in 0..n {
            a[i][j] = matrix[i][j] / scale[i] / scale[j];
        }
    }
    for column in 0..n {
        let pivot =
            (column..n).max_by(|&i, &j| a[i][column].abs().total_cmp(&a[j][column].abs()))?;
        if a[pivot][column].abs() < 1e-14 {
            return None;
        }
        a.swap(column, pivot);
        inverse.swap(column, pivot);
        let by = a[column][column];
        for j in 0..n {
            a[column][j] /= by;
            inverse[column][j] /= by;
        }
        for i in (0..n).filter(|&i| i != column) {
            let by = a[i][column];
            for j in 0..n {
                a[i][j] -= by * a[column][j];
                inverse[i][j] -= by * inverse[column][j];
            }
        }
    }
    for i in 0..n {
        for j in 0..n {
            inverse[i][j] /= scale[i] * scale[j];
        }
    }
    Some(inverse)
}
