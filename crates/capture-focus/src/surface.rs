//! Per-star focus curves from one recorded sweep.
//!
//! Pixel coordinates refer to the sharpest usable point exposure. A plane
//! is a diagnostic in focuser steps. It never supplies a move or an offset.
use capture_types::StarSummary;
use focus_curve::{Point, Rules, best_focus};
use nalgebra::{DMatrix, DVector};
use serde::Serialize;

pub(crate) struct Exposure {
    pub position: i32,
    pub stars: Vec<StarSummary>,
}

#[derive(Debug, Serialize)]
pub struct Surface {
    pub width: usize,
    pub height: usize,
    pub reference_position: Option<i32>,
    pub point_frames: usize,
    pub registered_frames: usize,
    pub reference_stars: usize,
    /// Number of fitted minima in each image third, row major.
    pub counts: [usize; 9],
    pub stars: Vec<Minimum>,
    pub plane: Option<Plane>,
    pub problem: Option<Problem>,
}

#[derive(Debug, Serialize)]
pub struct Minimum {
    pub x: f64,
    pub y: f64,
    pub samples: usize,
    pub position: f64,
    pub hfr: f64,
    pub r_squared: f64,
    pub used: bool,
}

#[derive(Debug, Serialize)]
pub struct Plane {
    pub centre_position: f64,
    pub right_minus_left_steps: f64,
    pub bottom_minus_top_steps: f64,
    pub rms_steps: f64,
    pub stars: usize,
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Problem {
    TooFewPoints,
    TooFewStars,
    Registration,
    TooFewMinima,
    SparseCoverage,
    UnstableFit,
    RejectedSweep,
}

// Reject ambiguous identifications in crowded fields. The initial match
// looks for a small drift between point frames. Refinement needs the
// same translation for all stars, with each pair unique in both lists.
const DRIFT: f64 = 12.;
const TOLERANCE: f64 = 1.5;
const MIN_POINTS: usize = 7;
const MIN_MINIMA: usize = 9;

fn median(mut values: Vec<f64>) -> f64 {
    values.sort_by(f64::total_cmp);
    (values[values.len() / 2] + values[(values.len() - 1) / 2]) / 2.
}

fn pairs(
    a: &[StarSummary],
    b: &[StarSummary],
    dx: f64,
    dy: f64,
    within: f64,
) -> Vec<(usize, usize)> {
    let mut sources = vec![0; b.len()];
    let mut matches = Vec::new();
    for (i, star) in a.iter().enumerate() {
        let mut candidates = 0;
        let mut target = 0;
        for (j, other) in b.iter().enumerate() {
            let u = other.x - star.x - dx;
            let v = other.y - star.y - dy;
            if u * u + v * v <= within * within {
                sources[j] += 1;
                candidates += 1;
                target = j;
            }
        }
        if candidates == 1 {
            matches.push((i, target));
        }
    }
    matches.retain(|&(_, j)| sources[j] == 1);
    matches
}

fn register(a: &[StarSummary], b: &[StarSummary]) -> Option<Vec<(usize, usize)>> {
    let coarse = pairs(a, b, 0., 0., DRIFT);
    if coarse.len() < 3 {
        return None;
    }
    let dx = median(coarse.iter().map(|&(i, j)| b[j].x - a[i].x).collect());
    let dy = median(coarse.iter().map(|&(i, j)| b[j].y - a[i].y).collect());
    if dx.hypot(dy) > DRIFT {
        return None;
    }
    let near = pairs(a, b, dx, dy, TOLERANCE);
    (near.len() >= 3 && near.len() * 2 >= coarse.len() && near.len() * 4 >= a.len().min(b.len()))
        .then_some(near)
}

fn minimum(star: &StarSummary, mut points: Vec<Point>, side: usize, step: f64) -> Option<Minimum> {
    points.sort_by(|a, b| a.position.total_cmp(&b.position));
    points.dedup_by(|a, b| a.position == b.position);
    if points.len() < MIN_POINTS {
        return None;
    }
    let curve = best_focus(&points, side, &Rules::new(step))?;
    points.retain(|p| !curve.far.contains(p) && !curve.outliers.contains(p));
    let best = curve.fit;
    // A vertex at the end of travel or on a flat section is not enough.
    if !best.position.is_finite()
        || !best.r_squared.is_finite()
        || best.r_squared < 0.9
        || !best.hfr.is_finite()
        || best.hfr <= 0.
        || points.len() < MIN_POINTS
        || points.iter().filter(|p| p.position < best.position).count() < 2
        || points.iter().filter(|p| p.position > best.position).count() < 2
        || points.iter().filter(|p| p.hfr > best.hfr * 1.1).count() < 2
        || !curve.stability.is_some_and(|s| s <= step * 0.5)
    {
        return None;
    }
    Some(Minimum {
        x: star.x,
        y: star.y,
        samples: points.len(),
        position: best.position,
        hfr: best.hfr,
        r_squared: best.r_squared,
        used: false,
    })
}

fn region(star: &Minimum, width: usize, height: usize) -> usize {
    let third = |x: f64, len: usize| ((3. * x / len as f64) as usize).min(2);
    3 * third(star.y, height) + third(star.x, width)
}

fn plane(stars: &mut [Minimum], width: usize, height: usize, step: f64) -> Result<Plane, Problem> {
    if stars.len() < MIN_MINIMA {
        return Err(Problem::TooFewMinima);
    }
    let mut keep: Vec<usize> = (0..stars.len()).collect();
    for _ in 0..4 {
        // Only report slopes for a field spanning both axes. A fit to a
        // handful of stars at the centre can extrapolate almost anything.
        let cells: Vec<_> = keep
            .iter()
            .map(|&i| region(&stars[i], width, height))
            .collect();
        if ![0, 2, 6, 8].iter().all(|c| cells.contains(c)) {
            return Err(Problem::SparseCoverage);
        }
        let mut a = DMatrix::zeros(keep.len(), 3);
        let mut b = DVector::zeros(keep.len());
        for (j, &i) in keep.iter().enumerate() {
            let star = &stars[i];
            a[(j, 0)] = 1.;
            a[(j, 1)] = (star.x + 0.5) / width as f64 - 0.5;
            a[(j, 2)] = (star.y + 0.5) / height as f64 - 0.5;
            b[j] = star.position;
        }
        let svd = a
            .clone()
            .try_svd(true, true, f64::EPSILON * 5., 200)
            .ok_or(Problem::UnstableFit)?;
        if svd.singular_values.min() <= svd.singular_values.max() / 20. {
            return Err(Problem::UnstableFit);
        }
        let fit = svd
            .solve(&b, f64::EPSILON)
            .map_err(|_| Problem::UnstableFit)?;
        let errors = b - a * &fit;
        let centre = median(errors.iter().copied().collect());
        let mad = median(errors.iter().map(|v| (v - centre).abs()).collect());
        let limit = (4.5 * mad).max(0.1 * step);
        let previous = keep.len();
        keep = keep
            .into_iter()
            .zip(errors.iter())
            .filter_map(|(i, value)| ((value - centre).abs() <= limit).then_some(i))
            .collect();
        if keep.len() < MIN_MINIMA || keep.len() * 4 < 3 * stars.len() {
            return Err(Problem::UnstableFit);
        }
        if keep.len() != previous {
            continue;
        }
        let rms_steps = (errors.norm_squared() / keep.len() as f64).sqrt();
        if !rms_steps.is_finite() || rms_steps > step * 0.4 {
            return Err(Problem::UnstableFit);
        }
        for &i in &keep {
            stars[i].used = true
        }
        return Ok(Plane {
            centre_position: fit[0],
            right_minus_left_steps: fit[1],
            bottom_minus_top_steps: fit[2],
            rms_steps,
            stars: keep.len(),
        });
    }
    Err(Problem::UnstableFit)
}

impl Surface {
    pub(crate) fn inspect(
        mut frames: Vec<Exposure>,
        size: (usize, usize),
        side: usize,
        step: i32,
        focused: bool,
    ) -> Self {
        let (width, height) = size;
        for frame in &mut frames {
            frame.stars.retain(|s| {
                !s.saturated
                    && s.hfr > 0.
                    && s.x >= 0.
                    && s.y >= 0.
                    && s.x < width as f64
                    && s.y < height as f64
            });
        }
        let mut surface = Self {
            width,
            height,
            reference_position: None,
            point_frames: frames.len(),
            registered_frames: 0,
            reference_stars: 0,
            counts: [0; 9],
            stars: vec![],
            plane: None,
            problem: None,
        };
        match surface.fit(&frames, side, f64::from(step), focused) {
            Ok(result) => surface.plane = Some(result),
            Err(reason) => surface.problem = Some(reason),
        }
        surface
    }

    fn fit(
        &mut self,
        frames: &[Exposure],
        side: usize,
        step: f64,
        focused: bool,
    ) -> Result<Plane, Problem> {
        if frames.len() < MIN_POINTS {
            return Err(Problem::TooFewPoints);
        }
        let peak = frames
            .iter()
            .map(|f| f.stars.len())
            .max()
            .unwrap_or_default();
        let (anchor, reference) = frames
            .iter()
            .enumerate()
            .filter(|(_, f)| f.stars.len() >= 3 && 2 * f.stars.len() >= peak)
            .map(|(i, f)| (i, f, median(f.stars.iter().map(|s| s.hfr).collect())))
            .min_by(|a, b| a.2.total_cmp(&b.2))
            .map(|(i, f, _)| (i, f))
            .ok_or(Problem::TooFewStars)?;
        self.reference_position = Some(reference.position);
        self.reference_stars = reference.stars.len();
        let mut tracks = vec![Vec::new(); reference.stars.len()];
        for (index, frame) in frames.iter().enumerate() {
            let pairs = if index == anchor {
                // Exclude close blends on the anchor itself as well.
                pairs(&reference.stars, &reference.stars, 0., 0., TOLERANCE)
            } else if let Some(matches) = register(&reference.stars, &frame.stars) {
                matches
            } else {
                continue;
            };
            self.registered_frames += 1;
            for (i, j) in pairs {
                tracks[i].push(Point {
                    position: f64::from(frame.position),
                    hfr: frame.stars[j].hfr,
                    spread: 0.,
                });
            }
        }
        if self.registered_frames < MIN_POINTS {
            return Err(Problem::Registration);
        }
        self.stars = reference
            .stars
            .iter()
            .zip(tracks)
            .filter_map(|(s, points)| minimum(s, points, side, step))
            .collect();
        for star in &self.stars {
            self.counts[region(star, self.width, self.height)] += 1;
        }
        if !focused {
            return Err(Problem::RejectedSweep);
        }
        plane(&mut self.stars, self.width, self.height, step)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const SIZE: (usize, usize) = (600, 450);

    fn sweep(right: f64, bottom: f64) -> Vec<Exposure> {
        (-4..=4)
            .map(|p| {
                let position = 5000 + 100 * p;
                let mut stars: Vec<_> = (0..20)
                    .map(|i| {
                        let x = 60. + 120. * (i % 5) as f64;
                        let y = 60. + 110. * (i / 5) as f64;
                        let best = 5000.
                            + right * ((x + 0.5) / 600. - 0.5)
                            + bottom * ((y + 0.5) / 450. - 0.5);
                        let d = (position as f64 - best) / 180.;
                        StarSummary {
                            x: x + 1.2 * p as f64,
                            y: y - 0.8 * p as f64,
                            hfr: 1.8 * d.hypot(1.),
                            snr: 20.,
                            saturated: false,
                        }
                    })
                    .collect();
                // Star ranking changes even when the field stays the same.
                stars.rotate_left((p + 4) as usize);
                Exposure { position, stars }
            })
            .collect()
    }

    #[test]
    fn recover_edge_differences_after_translation_and_reordering() {
        for (right, bottom) in [(0., 0.), (96., -75.)] {
            let result = Surface::inspect(sweep(right, bottom), SIZE, 4, 100, true);
            assert_eq!(result.problem, None, "{result:?}");
            assert_eq!(result.registered_frames, 9);
            let plane = result.plane.unwrap();
            assert_eq!(plane.stars, 20);
            assert!((plane.centre_position - 5000.).abs() < 1., "{plane:?}");
            assert!(
                (plane.right_minus_left_steps - right).abs() < 1.,
                "{plane:?}"
            );
            assert!(
                (plane.bottom_minus_top_steps - bottom).abs() < 1.,
                "{plane:?}"
            );
        }
    }

    #[test]
    fn withhold_plane_on_missing_coverage_and_insufficient_points() {
        let mut frames = sweep(20., 0.);
        for frame in &mut frames {
            frame.stars.retain(|s| s.y < 300. || s.x < 400.);
        }
        let result = Surface::inspect(frames, SIZE, 4, 100, true);
        assert_eq!(result.problem, Some(Problem::SparseCoverage));
        assert_eq!(result.counts[8], 0);
        assert!(result.plane.is_none() && !result.stars.iter().any(|s| s.used));
        let mut frames = sweep(0., 0.);
        frames.truncate(6);
        assert_eq!(
            Surface::inspect(frames, SIZE, 4, 100, true).problem,
            Some(Problem::TooFewPoints)
        );
        let mut frames = sweep(0., 0.);
        for frame in frames.iter_mut().take(4) {
            for s in &mut frame.stars {
                s.x += 50.;
            }
        }
        assert_eq!(
            Surface::inspect(frames, SIZE, 4, 100, true).problem,
            Some(Problem::Registration)
        );
        let rejected = Surface::inspect(sweep(0., 0.), SIZE, 4, 100, false);
        assert_eq!(rejected.problem, Some(Problem::RejectedSweep));
        assert!(rejected.plane.is_none());
    }

    #[test]
    fn exclude_clipped_blended_and_flat_tracks() {
        let mut frames = sweep(0., 0.);
        for frame in &mut frames {
            for star in &mut frame.stars {
                if star.x < 100. && star.y < 100. {
                    star.saturated = true;
                }
                if star.x > 500. && star.y > 350. {
                    star.hfr = 3.0;
                }
            }
            let mut duplicate = frame
                .stars
                .iter()
                .find(|s| s.x > 500. && s.y < 100.)
                .unwrap()
                .clone();
            duplicate.x += 0.2;
            frame.stars.push(duplicate);
        }
        let result = Surface::inspect(frames, SIZE, 4, 100, true);
        assert_eq!(result.stars.len(), 17);
        assert!(
            result
                .stars
                .iter()
                .all(|s| s.y > 100. || (s.x > 100. && s.x < 500.))
        );
    }

    #[test]
    fn downweight_a_bad_vertex_and_refuse_a_scattered_field() {
        let mut stars: Vec<_> = sweep(0., 0.)
            .remove(4)
            .stars
            .into_iter()
            .map(|s| Minimum {
                x: s.x,
                y: s.y,
                samples: 9,
                position: 5000.,
                hfr: 2.,
                r_squared: 1.,
                used: false,
            })
            .collect();
        stars[6].position += 200.;
        let fit = plane(&mut stars, 600, 450, 100.).unwrap();
        assert_eq!(fit.stars, 19);
        assert!(!stars[6].used);
        assert!(fit.right_minus_left_steps.abs() < 1e-6);
        for (i, s) in stars.iter_mut().enumerate() {
            s.used = false;
            s.position = if i % 2 == 0 { 5100. } else { 4900. };
        }
        assert_eq!(
            plane(&mut stars, 600, 450, 100.).unwrap_err(),
            Problem::UnstableFit
        );
    }
}
