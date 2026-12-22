// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.
//
// Ported from the Hocus Focus plugin for N.I.N.A.,
// Copyright © 2021 - 2026 George Hilios.

//! Which side of best focus the points are on, while a sweep runs.

use crate::Point;

/// How much larger than the smallest HFR one must be to be on an arm of the
/// curve and not its floor, in pixels. As N.I.N.A. has it.
const FLOOR: f64 = 0.1;

/// The smallest point so far, and how many are on the arms to each side.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Trends {
    pub lowest: Point,
    /// At lower positions than `lowest`.
    pub below: usize,
    /// At higher positions.
    pub above: usize,
}

/// None without a point.
pub fn trends(points: &[Point]) -> Option<Trends> {
    let lowest = *points.iter().min_by(|a, b| a.hfr.total_cmp(&b.hfr))?;
    let arm = |side: fn(&f64, &f64) -> bool| {
        let on = |p: &&Point| side(&p.position, &lowest.position) && p.hfr > lowest.hfr + FLOOR;
        points.iter().filter(on).count()
    };
    Some(Trends {
        lowest,
        below: arm(f64::lt),
        above: arm(f64::gt),
    })
}
