// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.
//
// Ported from the Hocus Focus plugin for N.I.N.A.,
// Copyright © 2021 - 2026 George Hilios.

//! The four hyperbolas.
//!
//! Each has a vertex near `x0`, a floor `y0 + a`, and arms whose steepness
//! is `a / b`. The three uneven ones let the arms differ, as they do with
//! tilt or spherical aberration.

/// The most parameters a model has.
pub(crate) const MOST: usize = 5;
pub(crate) type Params = [f64; MOST];

/// How far a tilted hyperbola may lean, relative to its arms. Below 1 it
/// always has one lowest point.
const MAX_LEAN: f64 = 0.9;
/// The widest a tilted hyperbola's bottom may be, in sampled spans. A wider
/// one is a line across the data, and its lowest point runs away.
const MAX_WIDTH_SPANS: f64 = 2.0;
/// The bounds that keep `a`, `b` and `c` positive.
const LEAST: f64 = 0.001;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Model {
    /// `{x0, y0, a, b}`: both arms alike.
    Symmetric,
    /// `{x0, y0, a, b, c}`: one hyperbola each side, joined by a straight
    /// ramp one step wide.
    UnevenBlend,
    /// `{x0, y0, a, b, σ}`: one hyperbola that leans.
    Tilted,
    /// `{x0, y0, a, b, c}`: one hyperbola each side, joined smoothly.
    SmoothBlend,
}

impl Model {
    pub const ALL: [Self; 4] = [
        Self::Symmetric,
        Self::UnevenBlend,
        Self::Tilted,
        Self::SmoothBlend,
    ];

    pub(crate) fn parameters(self) -> usize {
        match self {
            Self::Symmetric => 4,
            _ => 5,
        }
    }
}

/// Where a fit starts, and the bounds it keeps to.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Start {
    pub guess: Params,
    pub lower: Params,
    pub upper: Params,
}

/// A model made ready for one set of points.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Shape {
    pub model: Model,
    /// How wide the two sides' blend is, in focuser steps.
    blend: f64,
    /// The sampled range.
    lowest: f64,
    highest: f64,
}

impl Shape {
    /// `xs` ascends and has at least one position. `step` is the sweep's.
    pub fn new(model: Model, xs: &[f64], step: f64) -> Self {
        let (lowest, highest) = (xs[0], xs[xs.len() - 1]);
        let blend = match model {
            Model::SmoothBlend => {
                let mut gaps: Vec<f64> = xs.windows(2).map(|w| w[1] - w[0]).collect();
                gaps.retain(|&gap| gap > 0.0);
                gaps.sort_by(f64::total_cmp);
                let gap = gaps.get(gaps.len() / 2).copied();
                (0.25 * gap.unwrap_or((highest - lowest).max(1.0))).max(1e-6)
            }
            _ => step,
        };
        Self {
            model,
            blend,
            lowest,
            highest,
        }
    }

    /// Reads a start from the lowest and the highest point. None if they
    /// give no hyperbola.
    pub fn start(&self, xs: &[f64], ys: &[f64]) -> Option<Start> {
        // the last of equals, as Hocus Focus takes
        let pick = |better: fn(f64, f64) -> bool| {
            (1..ys.len()).fold(0, |best, i| if better(ys[i], ys[best]) { i } else { best })
        };
        let low = pick(|y, best| y <= best);
        let high = pick(|y, best| y >= best);
        let (bottom, top) = (ys[low], ys[high]);
        let reach = (xs[high] - xs[low]).abs();
        let width = reach * bottom / (top * top - bottom * bottom).sqrt();
        if !(reach > 0.0 && bottom > 0.0 && width > 0.0) || !width.is_finite() {
            return None;
        }
        let mut start = Start {
            guess: [xs[low], 0.0, bottom, width, width],
            lower: [self.lowest, -bottom, LEAST, LEAST, LEAST],
            upper: [
                self.highest,
                bottom,
                bottom * 2.0,
                f64::INFINITY,
                f64::INFINITY,
            ],
        };
        if self.model == Model::Tilted {
            let widest = MAX_WIDTH_SPANS * (self.highest - self.lowest);
            if widest <= LEAST {
                return None;
            }
            start.guess[3] = width.clamp(LEAST, widest);
            start.upper[3] = widest;
            start.guess[4] = 0.0;
            start.lower[4] = -MAX_LEAN;
            start.upper[4] = MAX_LEAN;
        }
        Some(start)
    }

    /// How much of the left side counts at `u` from the vertex, and how
    /// fast that changes.
    fn left(&self, u: f64) -> (f64, f64) {
        if self.model == Model::UnevenBlend {
            let ramp = -u / self.blend;
            let inside = ramp > 0.0 && ramp < 1.0;
            let slope = if inside { -1.0 / self.blend } else { 0.0 };
            return (ramp.clamp(0.0, 1.0), slope);
        }
        let z = u / self.blend;
        let t = match z {
            z if z > 40.0 => 0.0,
            z if z < -40.0 => 1.0,
            z => 1.0 / (1.0 + z.exp()),
        };
        (t, -t * (1.0 - t) / self.blend)
    }

    pub fn value(&self, p: &Params, x: f64) -> f64 {
        let &[x0, y0, a, b, last] = p;
        let u = x - x0;
        match self.model {
            Model::Symmetric => y0 + a / b * u.hypot(b),
            Model::Tilted => y0 + a / b * (u.hypot(b) + last * u),
            Model::UnevenBlend | Model::SmoothBlend => {
                let (t, _) = self.left(u);
                y0 + t * a / b * u.hypot(b) + (1.0 - t) * a / last * u.hypot(last)
            }
        }
    }

    /// How the value at `x` changes with each parameter.
    pub fn gradient(&self, p: &Params, x: f64) -> Params {
        let &[x0, _, a, b, last] = p;
        let u = x - x0;
        let r = u.hypot(b);
        match self.model {
            Model::Symmetric => [-a * u / (b * r), 1.0, r / b, -a * u * u / (b * b * r), 0.0],
            Model::Tilted => [
                -a / b * (u / r + last),
                1.0,
                (r + last * u) / b,
                -a / (b * b) * (u * u / r + last * u),
                a / b * u,
            ],
            Model::UnevenBlend | Model::SmoothBlend => {
                let c = last;
                let rc = u.hypot(c);
                let (t, slope) = self.left(u);
                let s = 1.0 - t;
                let across =
                    t * a / b * u / r + s * a / c * u / rc + slope * (a / b * r - a / c * rc);
                [
                    -across,
                    1.0,
                    t * r / b + s * rc / c,
                    -t * a * u * u / (b * b * r),
                    -s * a * u * u / (c * c * rc),
                ]
            }
        }
    }

    /// Where the curve is lowest.
    pub fn vertex(&self, p: &Params) -> f64 {
        match self.model {
            // both of the uneven blend's sides are lowest at x0
            Model::Symmetric | Model::UnevenBlend => p[0],
            Model::Tilted => p[0] - p[4] * p[3] / (1.0 - p[4] * p[4]).sqrt(),
            Model::SmoothBlend => self.search(p),
        }
    }

    /// How the vertex moves with each parameter.
    pub fn vertex_gradient(&self, p: &Params) -> Params {
        match self.model {
            Model::Symmetric | Model::UnevenBlend => [1.0, 0.0, 0.0, 0.0, 0.0],
            Model::Tilted => {
                let d = (1.0 - p[4] * p[4]).sqrt();
                [1.0, 0.0, 0.0, -p[4] / d, -p[3] / (d * d * d)]
            }
            Model::SmoothBlend => std::array::from_fn(|i| {
                let h = (1e-3 * p[i].abs()).max(1e-4);
                let at = |v: f64| {
                    let mut moved = *p;
                    moved[i] = v;
                    self.search(&moved)
                };
                (at(p[i] + h) - at(p[i] - h)) / (2.0 * h)
            }),
        }
    }

    /// A golden-section search of the sampled range, for a vertex without a
    /// formula.
    fn search(&self, p: &Params) -> f64 {
        const RATIO: f64 = 0.618_033_988_749_894_9;
        let (mut from, mut to) = (self.lowest, self.highest);
        let mut c = to - RATIO * (to - from);
        let mut d = from + RATIO * (to - from);
        let (mut fc, mut fd) = (self.value(p, c), self.value(p, d));
        for _ in 0..100 {
            if to - from <= 1e-7 * to.abs().max(1.0) {
                break;
            }
            if fc < fd {
                (to, d, fd) = (d, c, fc);
                c = to - RATIO * (to - from);
                fc = self.value(p, c);
            } else {
                (from, c, fc) = (c, d, fd);
                d = from + RATIO * (to - from);
                fd = self.value(p, d);
            }
        }
        0.5 * (from + to)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gradients_match_the_values() {
        let xs: Vec<f64> = (0..9).map(|i| 1000.0 + 50.0 * f64::from(i)).collect();
        for model in Model::ALL {
            let shape = Shape::new(model, &xs, 50.0);
            let last = if model == Model::Tilted { 0.3 } else { 90.0 };
            let p = [1190.0, -0.4, 2.5, 70.0, last];
            for x in [1003.0, 1150.0, 1171.0, 1230.0, 1391.0] {
                let g = shape.gradient(&p, x);
                for i in 0..model.parameters() {
                    let h = 1e-5 * p[i].abs().max(1.0);
                    let at = |v: f64| {
                        let mut q = p;
                        q[i] = v;
                        shape.value(&q, x)
                    };
                    let slope = (at(p[i] + h) - at(p[i] - h)) / (2.0 * h);
                    assert!(
                        (g[i] - slope).abs() < 1e-5,
                        "{model:?} {i} at {x}: {g:?} {slope}"
                    );
                }
            }
        }
    }

    #[test]
    fn the_vertex_is_the_lowest_point() {
        let xs: Vec<f64> = (0..9).map(|i| 1000.0 + 50.0 * f64::from(i)).collect();
        for model in Model::ALL {
            let shape = Shape::new(model, &xs, 50.0);
            let last = if model == Model::Tilted { -0.5 } else { 120.0 };
            let p = [1190.0, -0.4, 2.5, 70.0, last];
            let vertex = shape.vertex(&p);
            let lowest = shape.value(&p, vertex);
            for off in [-60.0, -5.0, -0.5, 0.5, 5.0, 60.0] {
                assert!(shape.value(&p, vertex + off) > lowest, "{model:?} {off}");
            }
        }
    }
}
