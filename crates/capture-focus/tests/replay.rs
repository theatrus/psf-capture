//! Replay corpus: saved autofocus reports that must replay to the same
//! result — measurement fit, point rejection and outcome gates alike.
//!
//! The committed `corpus/*.json` files are simulated reports (see
//! `corpus/README.md`): no rig produced them. Their curves, labels and
//! stages are computed here with the production fit and gates, so the
//! numbers are the fit's own, not hand-rounded. Regenerate them with:
//!
//! ```sh
//! UPDATE_CORPUS=1 cargo test -p capture-focus --test replay update_corpus
//! ```
//!
//! Reports from a real rig join the corpus the same way a run folder
//! arrives: drop its `run.json` (and frames, if it may be kept) in and
//! add its name to `expectations` below.

use capture_focus::replay::{Tolerances, replay_path, replay_report};
use capture_focus::{Purpose, Report, ReportFrame};
use capture_types::*;
use focus_curve::{Curve, Point, Rules, best_focus};
use std::path::PathBuf;

const STEP: f64 = 100.0;
const SIDE: usize = 4;

/// One point of a corpus sweep, as the sweep recorded it: the frame's
/// stats and the point it became (already gated: fewer than two stars
/// on the HFR is no HFR).
struct Spec {
    position: i32,
    /// The frame's HFR statistic, when the frame was measured at all.
    frame_hfr: Option<FrameHfr>,
    star_count: u32,
    frame_problem: Option<String>,
    point_hfr: Option<FrameHfr>,
    point_problem: Option<String>,
}

fn usable(position: i32, median: f64, spread: f64, stars: u32) -> Spec {
    let hfr = FrameHfr {
        median,
        spread,
        stars,
    };
    Spec {
        position,
        frame_hfr: Some(hfr),
        star_count: stars,
        frame_problem: None,
        point_hfr: Some(hfr),
        point_problem: None,
    }
}

/// A frame whose one star made no usable HFR: stats recorded, point
/// rejected with the sweep's own words.
fn one_star(position: i32, median: f64, spread: f64) -> Spec {
    Spec {
        position,
        frame_hfr: Some(FrameHfr {
            median,
            spread,
            stars: 1,
        }),
        star_count: 1,
        frame_problem: None,
        point_hfr: None,
        point_problem: Some("There was only one star".into()),
    }
}

fn no_stars(position: i32) -> Spec {
    Spec {
        position,
        frame_hfr: None,
        star_count: 0,
        frame_problem: None,
        point_hfr: None,
        point_problem: Some("There were no stars".into()),
    }
}

/// The symmetric defocus model the simulator uses:
/// HFR = √(min² + (min·Δ/width)²), as `min·√(1+(Δ/width)²)`.
fn hyp(position: i32, best: i32, min: f64, width: f64) -> f64 {
    let d = f64::from(position - best);
    min * (1.0 + (d / width).powi(2)).sqrt()
}

fn asym(position: i32, best: i32, min: f64, left: f64, right: f64) -> f64 {
    let width = if position < best { left } else { right };
    hyp(position, best, min, width)
}

fn fit_of(specs: &[Spec]) -> Option<Curve> {
    let points: Vec<Point> = specs
        .iter()
        .filter_map(|s| {
            s.point_hfr.map(|h| Point {
                position: f64::from(s.position),
                hfr: h.median,
                spread: h.spread,
            })
        })
        .collect();
    (points.len() > 4).then(|| best_focus(&points, SIDE, &Rules::new(STEP)))?
}

fn stats(hfr: Option<FrameHfr>, star_count: u32) -> FrameStats {
    FrameStats {
        mean_adu: 1200.0,
        max_adu: 40_000 + star_count as u16 * 10,
        background_adu: 800.0,
        noise_adu: 25.0,
        star_count,
        saturated_count: 0,
        hfr,
        // The per-star list a real report carries (up to 100) is
        // omitted: replay compares the summary, not the list. See
        // corpus/README.md.
        stars: Vec::new(),
    }
}

/// Builds a report the way a finished run leaves one: points fitted,
/// labels from that fit, curve drawn over the used points, frames in
/// the order taken (start, points, check).
fn build(
    index: usize,
    start_position: i32,
    specs: Vec<Spec>,
    start: (i32, Option<FrameHfr>, u32),
    check: Option<(i32, Option<FrameHfr>, u32)>,
    stage: impl Fn(&Option<Curve>) -> AutofocusStage,
) -> Report {
    let curve = fit_of(&specs);
    let labels: Vec<Option<LeftOut>> = specs
        .iter()
        .map(|s| {
            let point = s.point_hfr.map(|h| Point {
                position: f64::from(s.position),
                hfr: h.median,
                spread: h.spread,
            });
            let left = |out: &[Point]| point.is_some_and(|p| out.contains(&p));
            match &curve {
                Some(c) if left(&c.outliers) => Some(LeftOut::Outlier),
                Some(c) if left(&c.far) => Some(LeftOut::Far),
                _ => None,
            }
        })
        .collect();
    let points: Vec<FocusPoint> = specs
        .iter()
        .zip(&labels)
        .map(|(s, left_out)| FocusPoint {
            position: s.position,
            hfr: s.point_hfr,
            problem: s.point_problem.clone(),
            left_out: *left_out,
        })
        .collect();
    let drawn = curve.as_ref().map(|c| {
        let used: Vec<i32> = specs
            .iter()
            .zip(&labels)
            .filter(|(s, l)| l.is_none() && s.point_hfr.is_some())
            .map(|(s, _)| s.position)
            .collect();
        let (low, high) = (
            f64::from(*used.iter().min().unwrap_or(&start_position)),
            f64::from(*used.iter().max().unwrap_or(&start_position)),
        );
        let line = (0..=60)
            .map(|i| {
                let position = low + (high - low) * f64::from(i) / 60.0;
                (position, c.fit.at(position))
            })
            .collect();
        FocusCurve {
            position: c.fit.position,
            hfr: c.fit.hfr,
            position_error: c.fit.position_error,
            r_squared: c.fit.r_squared,
            stability: c.stability,
            line,
        }
    });

    let frame = |sequence: u64,
                 purpose: Purpose,
                 position: i32,
                 hfr: Option<FrameHfr>,
                 star_count: u32,
                 problem: Option<String>|
     -> ReportFrame {
        let measured = problem.is_none();
        ReportFrame {
            sequence,
            file: None,
            purpose,
            position,
            temperature_c: Some(12.0),
            stats: measured.then(|| stats(hfr, star_count)),
            problem,
        }
    };
    let mut frames = Vec::new();
    let mut seq = 1u64;
    frames.push(frame(seq, Purpose::Start, start.0, start.1, start.2, None));
    seq += 1;
    for s in &specs {
        frames.push(frame(
            seq,
            Purpose::Point,
            s.position,
            s.frame_hfr,
            s.star_count,
            s.frame_problem.clone(),
        ));
        seq += 1;
    }
    if let Some((pos, hfr, count)) = check {
        frames.push(frame(seq, Purpose::Check, pos, hfr, count, None));
    }

    let start_hfr = start.1.filter(|h| h.stars >= 2).map(|h| h.median);
    Report {
        version: 1,
        software: "PSF Capture corpus (simulated)".into(),
        run: AutofocusRun {
            offset: None,
            guide_error: None,
            request: AutofocusRequest {
                camera: DeviceId::new("camera"),
                seconds: 5.0,
                step: 100,
                side: 4,
                save: false,
            },
            focuser: DeviceId::new("focuser"),
            started_at_ms: 1_766_963_695_000 + index as u64 * 60_000,
            stage: stage(&curve),
            start_position,
            start_hfr,
            temperature_c: Some(12.0),
            filter: Some("L".into()),
            points,
            curve: drawn,
            folder: None,
            not_saved: None,
            reason: None,
        },
        max_position: 10_000,
        approach: Some(FocusDirection::Outward),
        overshoot: 100,
        frames,
        skipped: Vec::new(),
    }
}

fn focused_stage(check_hfr: f64) -> impl Fn(&Option<Curve>) -> AutofocusStage {
    move |curve| {
        let curve = curve.as_ref().expect("corpus focused case must fit");
        AutofocusStage::Focused {
            position: curve.fit.position.round() as i32,
            hfr: check_hfr,
        }
    }
}

fn spread_at(position: i32, best: i32) -> f64 {
    0.08 + 0.00035 * f64::from((position - best).abs())
}

fn sweep<F: Fn(i32) -> (f64, u32)>(positions: &[i32], value: F) -> Vec<Spec> {
    positions
        .iter()
        .map(|&p| {
            let (median, stars) = value(p);
            usable(p, median, spread_at(p, 5000), stars)
        })
        .collect()
}

const GRID: [i32; 9] = [4600, 4700, 4800, 4900, 5000, 5100, 5200, 5300, 5400];

fn corpus_cases() -> Vec<(&'static str, Report)> {
    let mut cases = Vec::new();

    // In focus inside the sweep, defocused 2.8× at the ends.
    {
        let specs = sweep(&GRID, |p| {
            (
                hyp(p, 5000, 2.0, 150.0),
                120 - (p - 5000).unsigned_abs() / 10,
            )
        });
        let start = (
            4700,
            Some(FrameHfr {
                median: hyp(4700, 5000, 2.0, 150.0),
                spread: spread_at(4700, 5000),
                stars: 62,
            }),
            62,
        );
        let check = (
            5000,
            Some(FrameHfr {
                median: 2.0,
                spread: spread_at(5000, 5000),
                stars: 124,
            }),
            124,
        );
        cases.push((
            "focused",
            build(0, 4700, specs, start, Some(check), focused_stage(2.0)),
        ));
    }

    // A leaning curve: the two arms defocus at different rates.
    {
        let positions: Vec<i32> = (4600..=5800).step_by(100).collect();
        let specs = sweep(&positions, |p| {
            (
                asym(p, 5200, 1.8, 120.0, 230.0),
                110 - (p - 5200).unsigned_abs() / 20,
            )
        });
        let fit = fit_of(&specs).expect("tilted case must fit");
        let at = fit.fit.position.round() as i32;
        let check_median = asym(at, 5200, 1.8, 120.0, 230.0);
        let start = (
            4800,
            Some(FrameHfr {
                median: asym(4800, 5200, 1.8, 120.0, 230.0),
                spread: spread_at(4800, 5200),
                stars: 80,
            }),
            80,
        );
        let check = (
            at,
            Some(FrameHfr {
                median: check_median,
                spread: spread_at(at, 5200),
                stars: 95,
            }),
            95,
        );
        cases.push((
            "tilted-focused",
            build(
                1,
                4800,
                specs,
                start,
                Some(check),
                focused_stage(check_median),
            ),
        ));
    }

    // The sweep began far away: points past the side window are
    // left out as far, and the curve still focuses.
    {
        let positions: Vec<i32> = (3700..=5400).step_by(100).collect();
        let specs = sweep(&positions, |p| (hyp(p, 5000, 2.0, 150.0).min(9.0), 60));
        let start = (
            4600,
            Some(FrameHfr {
                median: hyp(4600, 5000, 2.0, 150.0),
                spread: spread_at(4600, 5000),
                stars: 55,
            }),
            55,
        );
        let check = (
            5000,
            Some(FrameHfr {
                median: 2.0,
                spread: spread_at(5000, 5000),
                stars: 110,
            }),
            110,
        );
        cases.push((
            "far-points",
            build(2, 4600, specs, start, Some(check), focused_stage(2.0)),
        ));
    }

    // A sparse field: few stars per frame, one one-star point and
    // one starless point among seven usable ones.
    {
        let mut specs = sweep(&GRID, |p| (hyp(p, 5000, 2.0, 150.0), 3 + (p % 7) as u32));
        for s in &mut specs {
            if let Some(point_hfr) = &mut s.point_hfr {
                point_hfr.spread = 0.45;
                if let Some(frame_hfr) = &mut s.frame_hfr {
                    frame_hfr.spread = 0.45;
                }
            }
        }
        specs[2] = one_star(4800, hyp(4800, 5000, 2.0, 150.0), 0.0);
        specs[6] = no_stars(5200);
        let start = (
            4700,
            Some(FrameHfr {
                median: hyp(4700, 5000, 2.0, 150.0),
                spread: 0.45,
                stars: 4,
            }),
            4,
        );
        let check = (
            5000,
            Some(FrameHfr {
                median: 2.0,
                spread: 0.45,
                stars: 6,
            }),
            6,
        );
        cases.push((
            "sparse-focused",
            build(3, 4700, specs, start, Some(check), focused_stage(2.0)),
        ));
    }

    // One bad point (cloud on that frame: few stars, wide spread, so
    // it weighs little): Huber weighting leaves its label alone —
    // production never marks outliers — and the curve still focuses.
    {
        let mut specs = sweep(&GRID, |p| (hyp(p, 5000, 2.0, 150.0), 80));
        let spoil = |hfr: &mut FrameHfr| {
            hfr.median *= 2.3;
            hfr.spread = 1.2;
            hfr.stars = 6;
        };
        spoil(specs[5].point_hfr.as_mut().unwrap());
        spoil(specs[5].frame_hfr.as_mut().unwrap());
        specs[5].star_count = 6;
        let start = (
            4700,
            Some(FrameHfr {
                median: hyp(4700, 5000, 2.0, 150.0),
                spread: spread_at(4700, 5000),
                stars: 62,
            }),
            62,
        );
        let check = (
            5000,
            Some(FrameHfr {
                median: 2.0,
                spread: spread_at(5000, 5000),
                stars: 124,
            }),
            124,
        );
        cases.push((
            "bad-point",
            build(4, 4700, specs, start, Some(check), focused_stage(2.0)),
        ));
    }

    // Points too uneven for any curve: a curve was fitted (the sweep
    // stores it) but R² fails the gate, so the run failed uneven.
    {
        let noise = [1.45, 0.65, 1.50, 0.60, 1.40, 0.70, 1.45, 0.65, 1.30];
        let specs: Vec<Spec> = GRID
            .iter()
            .zip(noise)
            .map(|(&p, n)| usable(p, hyp(p, 5000, 2.0, 150.0) * n, 0.15, 50))
            .collect();
        let start = (
            4700,
            Some(FrameHfr {
                median: hyp(4700, 5000, 2.0, 150.0) * noise[1],
                spread: 0.15,
                stars: 50,
            }),
            50,
        );
        cases.push((
            "poor-curve",
            build(5, 4700, specs, start, None, |curve| {
                let curve = curve.as_ref().expect("poor case must still fit");
                assert!(
                    curve.fit.r_squared < 0.7,
                    "poor-curve noise no longer fails the gate: r2={}",
                    curve.fit.r_squared
                );
                AutofocusStage::Failed {
                    reason: format!(
                        "The points are too uneven for a curve: it explains {:.0}% of how they differ",
                        100.0 * curve.fit.r_squared.max(0.0)
                    ),
                    position: Some(4700),
                }
            }),
        ));
    }

    // A flat sweep never turns: the walk gives up (no minimum) and
    // no curve exists. An operational failure, like the starless one.
    {
        let specs = sweep(&GRID, |_| (3.0, 40));
        let start = (
            4700,
            Some(FrameHfr {
                median: 3.0,
                spread: 0.1,
                stars: 40,
            }),
            40,
        );
        cases.push((
            "flat-failed",
            build(6, 4700, specs, start, None, |curve| {
                assert!(curve.is_none(), "flat case unexpectedly fitted: {curve:?}");
                AutofocusStage::Failed {
                    reason: "The stars got no smaller either way. The step may be too small, \
                             or focus is far from here"
                        .into(),
                    position: Some(4700),
                }
            }),
        ));
    }

    // No stars anywhere: the walk gives up. An operational failure,
    // which the fit does not judge.
    {
        let specs: Vec<Spec> = [4700, 4800, 4900, 5000]
            .iter()
            .map(|&p| no_stars(p))
            .collect();
        let start = (4700, None, 0);
        cases.push((
            "no-stars-failed",
            build(7, 4700, specs, start, None, |_| AutofocusStage::Failed {
                reason: "Too few stars were found. A longer exposure may show more".into(),
                position: Some(4700),
            }),
        ));
    }

    cases
}

fn corpus_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/corpus")
}

/// Regenerates the committed corpus from the cases above. Without
/// `UPDATE_CORPUS=1` this does nothing (the committed files are what
/// CI replays).
#[test]
fn update_corpus() {
    if std::env::var("UPDATE_CORPUS").ok().as_deref() != Some("1") {
        return;
    }
    for (name, report) in corpus_cases() {
        let path = corpus_dir().join(format!("{name}.json"));
        let text = serde_json::to_string_pretty(&report).unwrap();
        std::fs::write(&path, format!("{text}\n")).unwrap();
    }
}

fn load(name: &str) -> Report {
    let path = corpus_dir().join(format!("{name}.json"));
    let bytes = std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    serde_json::from_slice(&bytes).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

#[test]
fn corpus_replays_to_its_reference() {
    // The committed files are exactly the generated cases: adding a
    // case means regenerating, and removing one means deleting it.
    let mut files: Vec<String> = std::fs::read_dir(corpus_dir())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| n.ends_with(".json"))
        .collect();
    files.sort();
    let mut names: Vec<String> = corpus_cases()
        .iter()
        .map(|(n, _)| format!("{n}.json"))
        .collect();
    names.sort();
    assert_eq!(files, names, "run with UPDATE_CORPUS=1 to regenerate");

    for (name, generated) in corpus_cases() {
        let report = load(name);
        assert_eq!(
            report, generated,
            "{name}: the committed file is not what the generator makes; regenerate with UPDATE_CORPUS=1"
        );
        let outcome = replay_report(&report, None, name.into(), Tolerances::default()).unwrap();
        assert!(
            outcome.passed(),
            "{name}: replay differed from the recorded reference:\n{}",
            outcome.mismatches.join("\n")
        );
        // Replay is deterministic.
        let again = replay_report(&report, None, name.into(), Tolerances::default()).unwrap();
        assert_eq!(
            outcome.fit.curve, again.fit.curve,
            "{name}: not deterministic"
        );
        assert_eq!(
            outcome.fit.left_out, again.fit.left_out,
            "{name}: labels differ"
        );

        let curve = outcome.fit.curve;
        match name {
            "focused" => {
                assert!(matches!(
                    outcome.reference.stage,
                    AutofocusStage::Focused { .. }
                ));
                let c = curve.expect("focused curve");
                assert!((c.position - 5000.0).abs() < 1.0, "{c:?}");
                assert!((c.hfr - 2.0).abs() < 0.05, "{c:?}");
                assert!(c.r_squared > 0.99, "{c:?}");
                assert!(outcome.fit.left_out.iter().all(Option::is_none));
                assert_eq!(outcome.fit.stage_matches, Some(true));
            }
            "tilted-focused" => {
                let c = curve.expect("tilted curve");
                assert!((c.position - 5200.0).abs() < 100.0, "{c:?}");
                assert!(c.r_squared > 0.95, "{c:?}");
            }
            "far-points" => {
                let c = curve.expect("far curve");
                assert!((c.position - 5000.0).abs() < 25.0, "{c:?}");
                assert!(outcome.fit.far >= 5, "far={}", outcome.fit.far);
                let at_best = report
                    .run
                    .points
                    .iter()
                    .find(|p| p.position == 5000)
                    .map(|p| p.left_out);
                assert_eq!(at_best, Some(None));
            }
            "sparse-focused" => {
                assert_eq!(outcome.fit.usable_points, 7);
                assert_eq!(
                    report
                        .run
                        .points
                        .iter()
                        .filter(|p| p.problem.is_some())
                        .count(),
                    2
                );
                assert!(curve.is_some());
            }
            "bad-point" => {
                let c = curve.expect("bad-point curve");
                assert!((c.position - 5000.0).abs() < 50.0, "{c:?}");
                // Production labels no outliers: the bad point counts less
                // (Huber) but is not left out.
                assert!(outcome.fit.left_out.iter().all(Option::is_none));
            }
            "poor-curve" => {
                assert!(
                    matches!(&outcome.reference.stage, AutofocusStage::Failed { reason, .. } if reason.starts_with("The points are too uneven"))
                );
                let c = curve.expect("poor curve is recorded");
                assert!(c.r_squared < 0.7, "{c:?}");
                assert_eq!(outcome.fit.stage_matches, Some(true));
            }
            "flat-failed" => {
                assert!(curve.is_none());
                // The walk gave up: operational, the fit does not judge it.
                assert_eq!(outcome.fit.stage_matches, None);
            }
            "no-stars-failed" => {
                assert!(curve.is_none());
                // Operational: the fit does not judge a starless walk.
                assert_eq!(outcome.fit.stage_matches, None);
            }
            other => panic!("no expectations for {other}"),
        }
    }
}

#[test]
fn the_corpus_folder_replays_through_replay_path() {
    let outcomes = replay_path(&corpus_dir(), Tolerances::default(), false).unwrap();
    assert_eq!(outcomes.len(), corpus_cases().len());
    for outcome in &outcomes {
        assert!(outcome.passed(), "{outcome:?}");
        assert!(
            outcome.measurement.fit_only,
            "corpus reports carry no files"
        );
    }
}

#[test]
fn a_changed_curve_position_is_a_mismatch() {
    let mut report = load("focused");
    report.run.curve.as_mut().unwrap().position += 100.0;
    let outcome = replay_report(&report, None, "focused".into(), Tolerances::default()).unwrap();
    assert!(!outcome.passed());
    assert!(
        outcome
            .mismatches
            .iter()
            .any(|m| m.contains("curve position")),
        "{:?}",
        outcome.mismatches
    );
    // ...and the looser tolerance the CLI offers absorbs it.
    let loose = replay_report(
        &report,
        None,
        "focused".into(),
        Tolerances {
            position_steps: 200.0,
            ..Tolerances::default()
        },
    )
    .unwrap();
    assert!(
        loose
            .mismatches
            .iter()
            .all(|m| !m.contains("curve position")),
        "{:?}",
        loose.mismatches
    );
}

#[test]
fn a_changed_left_out_label_is_a_mismatch() {
    let mut report = load("far-points");
    let far = report
        .run
        .points
        .iter_mut()
        .find(|p| p.left_out == Some(LeftOut::Far))
        .expect("a far point");
    far.left_out = None;
    let outcome = replay_report(&report, None, "far-points".into(), Tolerances::default()).unwrap();
    assert!(!outcome.passed());
    assert!(
        outcome.mismatches.iter().any(|m| m.contains("left_out")),
        "{:?}",
        outcome.mismatches
    );
}

#[test]
fn a_missing_listed_frame_file_is_a_mismatch() {
    let mut report = load("focused");
    report.frames[1].file = Some("2026-01-01_missing.fits".into());
    let dir = tempfile::tempdir().unwrap();
    let outcome = replay_report(
        &report,
        Some(dir.path()),
        "focused".into(),
        Tolerances::default(),
    )
    .unwrap();
    assert!(!outcome.passed());
    assert!(
        outcome.mismatches.iter().any(|m| m.contains("is missing")),
        "{:?}",
        outcome.mismatches
    );
    // Fit-only replay of the same report does not look for files.
    let fit_only = replay_report(&report, None, "focused".into(), Tolerances::default()).unwrap();
    assert!(fit_only.passed(), "{:?}", fit_only.mismatches);
}

#[test]
fn an_offset_apply_ends_at_the_reference_plus_its_steps() {
    // A filter-offset Apply focuses through the reference filter,
    // then moves base + steps. Its Focused position is that sum,
    // not the curve's vertex.
    let mut report = load("focused");
    report.run.offset = Some(OffsetWork::Apply {
        reference: "L".into(),
        imaging_slot: 1,
        steps: 120,
        reference_position: Some(5000),
    });
    report.run.stage = AutofocusStage::Focused {
        position: 5120,
        hfr: 2.0,
    };
    let outcome = replay_report(&report, None, "focused".into(), Tolerances::default()).unwrap();
    assert!(outcome.passed(), "{:?}", outcome.mismatches);

    // Ending at the vertex instead is not what Apply does.
    report.run.stage = AutofocusStage::Focused {
        position: 5000,
        hfr: 2.0,
    };
    let outcome = replay_report(&report, None, "focused".into(), Tolerances::default()).unwrap();
    assert!(!outcome.passed());
    assert!(
        outcome
            .mismatches
            .iter()
            .any(|m| m.contains("offset apply")),
        "{:?}",
        outcome.mismatches
    );
}

#[test]
fn focused_without_a_usable_check_frame_is_a_mismatch() {
    // Production cannot focus without measuring the check frame.
    let mut report = load("focused");
    report.frames.retain(|f| f.purpose != Purpose::Check);
    let outcome = replay_report(&report, None, "focused".into(), Tolerances::default()).unwrap();
    assert!(!outcome.passed());
    assert!(
        outcome.mismatches.iter().any(|m| m.contains("check frame")),
        "{:?}",
        outcome.mismatches
    );
}
