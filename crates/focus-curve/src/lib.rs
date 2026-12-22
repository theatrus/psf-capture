// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.
//
// Ported from the Hocus Focus plugin for N.I.N.A.,
// Copyright © 2021 - 2026 George Hilios.

//! Focus curves: how star size changes with focuser position.
//!
//! [`best_focus`] fits measured points as Hocus Focus does and gives the
//! position of best focus with how sure it is. [`Walk`] decides where an
//! autofocus sweep goes next. There is no device, clock or I/O here, so a
//! saved run can be replayed anywhere.
//!
//! The fits are least squares on four shapes of hyperbola ([`Model`]). They
//! give Hocus Focus's own answers: `tests/hocus-focus.json` holds what its
//! code returned for 25 curves, one from a real report.

mod choose;
mod fit;
mod model;
mod solve;
mod trend;
mod walk;

pub use choose::{Choice, Rules, choose, leave_one_out};
pub use fit::{Fit, fit, regularize};
pub use model::Model;
pub use trend::{Trends, trends};
pub use walk::{GiveUp, Next, Walk, WalkConfig};

/// One measured position.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Point {
    pub position: f64,
    /// The stars' half-flux radius there, in pixels.
    pub hfr: f64,
    /// How much it differs between stars, as one standard deviation. Zero
    /// if unknown.
    pub spread: f64,
}

/// What a finished sweep says.
#[derive(Debug, Clone, PartialEq)]
pub struct Curve {
    pub fit: Fit,
    /// Points left out because every model called them outliers.
    pub outliers: Vec<Point>,
    /// Points too far from best focus to count.
    pub far: Vec<Point>,
    /// How far the answer moves when a point is left out: the standard
    /// deviation, in steps. None with fewer than 5 points.
    pub stability: Option<f64>,
}

/// Finds best focus from a sweep taken every `rules.step` steps.
///
/// Only points within `side` steps of the sweep, and half of one more, on
/// each side of best focus are used in the end, so a sweep that began far
/// away does not pull the curve. None if nothing fits.
pub fn best_focus(points: &[Point], side: usize, rules: &Rules) -> Option<Curve> {
    let mut points: Vec<Point> = points.iter().copied().filter(|p| p.hfr > 0.0).collect();
    points.sort_by(|a, b| a.position.total_cmp(&b.position));
    let mut near = points.clone();
    let reach = (side as f64 + 0.5) * rules.step;
    for _ in 0..=side {
        // the tilted shape stands in until it is settled which points count
        let (rough, _) = choose::fit_without_outliers(Model::Tilted, &regularize(&near), rules)?;
        // picked from all of them again, since the first fit is the worst
        let inside = |p: &&Point| (p.position - rough.position).abs() < reach;
        let picked: Vec<Point> = points.iter().filter(inside).copied().collect();
        if picked == near || picked.len() < 3 {
            break;
        }
        near = picked;
    }
    let far = points
        .iter()
        .filter(|p| !near.contains(p))
        .copied()
        .collect();
    let points = regularize(&near);
    let Choice { fit, outliers } = choose(&points, rules)?;
    let stability = leave_one_out(fit.model, &points, rules.step);
    Some(Curve {
        fit,
        outliers,
        far,
        stability,
    })
}
