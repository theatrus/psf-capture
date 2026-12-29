//! Replay recorded autofocus sweeps against their reference results.
//!
//! A case is a saved run: a `run.json` [`Report`] plus, when the frames
//! were kept, the FITS files beside it. Replaying re-measures the frames,
//! refits the curve from the points and compares the outcome — best
//! position, HFR and rejection — with the recorded reference. Nothing
//! moves a focuser.
//!
//! Two layers, mirroring how a run was made (the sweep's fit in the
//! crate root, and the acceptance gates in `find`):
//!
//! - **Measurement.** When frame files are present they are measured
//!   again (with the defocused-star settings autofocus frames get, and
//!   the Bayer pattern from the FITS header) and compared with the
//!   recorded `FrameStats`. The `FOCPOS` header must name the position
//!   the report claims for the frame.
//! - **Fit and rejection.** The recorded points are refit with the same
//!   rule the sweep used (`best_focus`, `Rules::new(step)`, more than
//!   four usable points), point by point: which points were left out
//!   and why, the curve's position/HFR/R², and whether the outcome the
//!   gates produce (focused, or failed for a stated fit reason) is the
//!   recorded stage. Frames supply the points when they line up with
//!   `run.points`; filter-offset runs keep only the last sweep in
//!   `run.points`, so only that sweep's frames (from its `start` frame
//!   on) are lined up against them.
//!
//! Without frame files (`frames_dir` is `None`, or a corpus JSON with
//! `file: null` frames) only the recorded measurements are replayed:
//! the fit, the rejection and the gates. That is the reproducible
//! subset kept in `tests/corpus` — see its README for the cases, the
//! tolerances and how to add a real run's folder.

use crate::report::{FILE, Purpose, Report, ReportFrame, VERSION};
use crate::{FEWEST_STARS, LEAST_R_SQUARED, WORSE};
use capture_device::frame;
use capture_types::{AutofocusStage, FrameHfr, FrameStats, LeftOut, OffsetWork};
use focus_curve::{Curve, Point, Rules, best_focus};
use seiza_fits::{FitsImage, Pixels};
use std::fmt::Write as _;
use std::path::Path;

/// Default tolerance for a recomputed best-focus position, in focuser
/// steps. The fit is deterministic for one binary; this allows only
/// JSON round-trip noise. Loosen it (the CLI takes
/// `--position-tolerance`) when comparing across solver versions.
pub const POSITION_TOLERANCE_STEPS: f64 = 0.01;
/// Default tolerance for a recomputed HFR value, in pixels.
pub const HFR_TOLERANCE_PX: f64 = 0.01;
/// Default tolerance for a recomputed curve R².
pub const R_SQUARED_TOLERANCE: f64 = 0.0001;

/// How much a replayed value may differ from the recorded one.
#[derive(Debug, Clone, Copy)]
pub struct Tolerances {
    pub position_steps: f64,
    pub hfr_px: f64,
    pub r_squared: f64,
}

impl Default for Tolerances {
    fn default() -> Self {
        Self {
            position_steps: POSITION_TOLERANCE_STEPS,
            hfr_px: HFR_TOLERANCE_PX,
            r_squared: R_SQUARED_TOLERANCE,
        }
    }
}

/// The outcome of replaying one case. `passed` means no mismatch was
/// found between the replay and the recorded reference.
#[derive(Debug, Clone)]
pub struct ReplayOutcome {
    pub case: String,
    pub report_software: String,
    pub reference: Reference,
    pub measurement: MeasurementReplay,
    pub fit: FitReplay,
    pub mismatches: Vec<String>,
}

impl ReplayOutcome {
    pub fn passed(&self) -> bool {
        self.mismatches.is_empty()
    }
}

/// The reference (recorded) result, from the run report.
#[derive(Debug, Clone)]
pub struct Reference {
    pub stage: AutofocusStage,
    /// Every point the run recorded, usable or not.
    pub points: usize,
    pub curve_position: Option<f64>,
    pub curve_hfr: Option<f64>,
    pub curve_r_squared: Option<f64>,
}

/// What re-measuring the frame files found. In fit-only replay nothing
/// is re-measured (`fit_only` is set) and the recorded measurements
/// are used as they stand.
#[derive(Debug, Clone)]
pub struct MeasurementReplay {
    /// Frames the report lists.
    pub frames: usize,
    /// Frames whose file was present and measured again.
    pub remeasured: usize,
    /// Frames with no file to measure: not saved, or missing.
    pub without_file: usize,
    pub fit_only: bool,
}

/// Result of refitting the points.
#[derive(Debug, Clone)]
pub struct FitReplay {
    /// Points with a usable HFR (enough stars for the sweep's gate).
    pub usable_points: usize,
    /// Usable points the curve used.
    pub used_points: usize,
    pub outliers: usize,
    pub far: usize,
    pub curve: Option<CurveSummary>,
    /// Per recorded point, why the replayed curve leaves it out.
    /// Points line up with `run.points` by index.
    pub left_out: Vec<Option<LeftOut>>,
    /// Whether the replayed fit's gates give the recorded stage.
    /// `None` when the stage is not a fit outcome (cancelled, stopped,
    /// or an operational failure): nothing is judged.
    pub stage_matches: Option<bool>,
}

/// A compact curve summary, for comparison and reporting.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CurveSummary {
    pub position: f64,
    pub hfr: f64,
    pub r_squared: f64,
    pub stability: Option<f64>,
    pub position_error: Option<f64>,
}

impl From<&Curve> for CurveSummary {
    fn from(c: &Curve) -> Self {
        Self {
            position: c.fit.position,
            hfr: c.fit.hfr,
            r_squared: c.fit.r_squared,
            stability: c.stability,
            position_error: c.fit.position_error,
        }
    }
}

/// Loads the report in a case directory (one containing `run.json`).
pub fn load_report(case_dir: &Path) -> Result<Report, String> {
    load_report_file(&case_dir.join(FILE))
}

/// Loads a report from a JSON file.
pub fn load_report_file(path: &Path) -> Result<Report, String> {
    let bytes =
        std::fs::read(path).map_err(|e| format!("could not read {}: {e}", path.display()))?;
    let report: Report = serde_json::from_slice(&bytes)
        .map_err(|e| format!("could not parse {}: {e}", path.display()))?;
    if report.version != VERSION {
        return Err(format!(
            "{}: report version {} is not understood (this replay reads version {VERSION})",
            path.display(),
            report.version
        ));
    }
    Ok(report)
}

/// Replays one run folder: `run.json` plus the FITS files beside it.
/// A listed frame file that is missing is a mismatch; a frame recorded
/// with `file: null` (the run went on without saving) is not.
pub fn replay_case(case_dir: &Path, tolerances: Tolerances) -> Result<ReplayOutcome, String> {
    let report = load_report(case_dir)?;
    replay_report(&report, Some(case_dir), case_name(case_dir), tolerances)
}

/// Replays every case a path names, in path order:
///
/// - a report JSON file: that case, fit-only (no files are looked for);
/// - a folder with `run.json`: that case, with its frames;
/// - a folder of subfolders with `run.json`: each, with its frames;
/// - a folder of report JSON files (the corpus): each, fit-only.
///
/// With `fit_only`, run folders are replayed from their recorded
/// measurements and their frame files are not read.
pub fn replay_path(
    path: &Path,
    tolerances: Tolerances,
    fit_only: bool,
) -> Result<Vec<ReplayOutcome>, String> {
    if path.is_file() {
        let report = load_report_file(path)?;
        let case = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("case")
            .to_owned();
        return Ok(vec![replay_report(&report, None, case, tolerances)?]);
    }
    if path.join(FILE).is_file() {
        if fit_only {
            let report = load_report(path)?;
            return Ok(vec![replay_report(
                &report,
                None,
                case_name(path),
                tolerances,
            )?]);
        }
        return Ok(vec![replay_case(path, tolerances)?]);
    }
    let mut dirs = Vec::new();
    let mut files = Vec::new();
    let entries =
        std::fs::read_dir(path).map_err(|e| format!("could not read {}: {e}", path.display()))?;
    for entry in entries {
        let entry =
            entry.map_err(|e| format!("could not read an entry of {}: {e}", path.display()))?;
        let p = entry.path();
        if p.is_dir() && p.join(FILE).is_file() {
            dirs.push(p);
        } else if p.extension().is_some_and(|x| x == "json") {
            files.push(p);
        }
    }
    dirs.sort();
    files.sort();
    // One unreadable case must not hide the rest of the folder: it
    // becomes a failed outcome of its own.
    let mut outcomes = Vec::new();
    for dir in dirs {
        match replay_path(&dir, tolerances, fit_only) {
            Ok(mut got) => outcomes.append(&mut got),
            Err(e) => outcomes.push(error_outcome(case_name(&dir), e)),
        }
    }
    for file in files {
        match replay_path(&file, tolerances, fit_only) {
            Ok(mut got) => outcomes.append(&mut got),
            Err(e) => outcomes.push(error_outcome(
                file.file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("case")
                    .to_owned(),
                e,
            )),
        }
    }
    if outcomes.is_empty() {
        return Err(format!(
            "no replay cases in {} (expected run.json, subfolders with run.json, or report JSON files)",
            path.display()
        ));
    }
    Ok(outcomes)
}

/// Replays a loaded report. With `frames_dir`, the files named by the
/// report are read from it and measured again; without, the recorded
/// measurements are replayed as they stand.
pub fn replay_report(
    report: &Report,
    frames_dir: Option<&Path>,
    case: String,
    tolerances: Tolerances,
) -> Result<ReplayOutcome, String> {
    let mut mismatches = Vec::new();
    let remeasured = Remeasured::collect(report, frames_dir, &mut mismatches);
    let strict = match &report.run.stage {
        AutofocusStage::Focused { .. } => true,
        AutofocusStage::Failed { reason, .. } => is_fit_failure(reason),
        _ => false,
    };
    let points = replay_points(report, &remeasured, strict, &mut mismatches);
    let mut fit = refit(report, &points);
    compare_stage(
        report,
        &points,
        &remeasured,
        &mut fit,
        &tolerances,
        &mut mismatches,
    );
    Ok(ReplayOutcome {
        case,
        report_software: report.software.clone(),
        reference: Reference {
            stage: report.run.stage.clone(),
            points: report.run.points.len(),
            curve_position: report.run.curve.as_ref().map(|c| c.position),
            curve_hfr: report.run.curve.as_ref().map(|c| c.hfr),
            curve_r_squared: report.run.curve.as_ref().map(|c| c.r_squared),
        },
        measurement: remeasured.summary(report, frames_dir.is_none()),
        fit,
        mismatches,
    })
}

/// A case that could not be loaded or replayed, as a failed outcome.
fn error_outcome(case: String, error: String) -> ReplayOutcome {
    ReplayOutcome {
        case,
        report_software: String::new(),
        reference: Reference {
            stage: AutofocusStage::Starting {},
            points: 0,
            curve_position: None,
            curve_hfr: None,
            curve_r_squared: None,
        },
        measurement: MeasurementReplay {
            frames: 0,
            remeasured: 0,
            without_file: 0,
            fit_only: true,
        },
        fit: FitReplay {
            usable_points: 0,
            used_points: 0,
            outliers: 0,
            far: 0,
            curve: None,
            left_out: Vec::new(),
            stage_matches: None,
        },
        mismatches: vec![format!("could not replay: {error}")],
    }
}

fn case_name(path: &Path) -> String {
    path.file_name()
        .and_then(|n| n.to_str())
        .filter(|n| !n.is_empty())
        .unwrap_or("case")
        .to_owned()
}

/// One point as replayed. `hfr` is already gated the way the sweep
/// gates it: fewer than the fewest stars is no HFR at all.
#[derive(Debug, Clone)]
struct ReplayPoint {
    position: i32,
    hfr: Option<FrameHfr>,
}

impl ReplayPoint {
    fn as_point(&self) -> Option<Point> {
        self.hfr.map(|hfr| Point {
            position: f64::from(self.position),
            hfr: hfr.median,
            spread: hfr.spread,
        })
    }
}

/// The gated HFR a frame's recorded stats give, as the sweep saw it.
fn gated(stats: Option<&FrameStats>) -> Option<FrameHfr> {
    stats
        .and_then(|s| s.hfr)
        .filter(|h| h.stars >= FEWEST_STARS)
}

/// What the frame files gave back, parallel to `report.frames`.
/// Keyed by index, not sequence: a camera that reset its numbering
/// mid-run must not alias two frames onto one measurement.
#[derive(Default)]
struct Remeasured {
    /// Stats re-measured from the files, by frame index.
    stats: Vec<Option<FrameStats>>,
    remeasured: usize,
    without_file: usize,
}

impl Remeasured {
    fn collect(report: &Report, frames_dir: Option<&Path>, mismatches: &mut Vec<String>) -> Self {
        let mut out = Self {
            stats: vec![None; report.frames.len()],
            ..Self::default()
        };
        let Some(dir) = frames_dir else {
            return out;
        };
        for (i, frame) in report.frames.iter().enumerate() {
            let Some(file) = &frame.file else {
                out.without_file += 1;
                continue;
            };
            let path = dir.join(file);
            if !path.is_file() {
                out.without_file += 1;
                mismatches.push(format!(
                    "frame {i} (seq {}): file {} is missing",
                    frame.sequence,
                    path.display()
                ));
                continue;
            }
            match measure_fits(&path) {
                Ok((stats, focpos)) => {
                    out.remeasured += 1;
                    if let Some(found) = focpos
                        && found != frame.position
                    {
                        mismatches.push(format!(
                            "frame {i} (seq {}): FOCPOS is {found} but the report says {}",
                            frame.sequence, frame.position
                        ));
                    }
                    compare_stats(mismatches, i, frame, &stats);
                    out.stats[i] = Some(stats);
                }
                Err(problem) => mismatches.push(format!(
                    "frame {i} (seq {}): {} could not be measured again: {problem}",
                    frame.sequence,
                    path.display()
                )),
            }
        }
        out
    }

    fn summary(&self, report: &Report, fit_only: bool) -> MeasurementReplay {
        MeasurementReplay {
            frames: report.frames.len(),
            remeasured: self.remeasured,
            without_file: if fit_only { 0 } else { self.without_file },
            fit_only,
        }
    }

    /// The stats to replay a frame from: re-measured when the file was
    /// read, else the recorded ones.
    fn stats_of<'a>(&'a self, index: usize, frame: &'a ReportFrame) -> Option<&'a FrameStats> {
        self.stats
            .get(index)
            .and_then(Option::as_ref)
            .or(frame.stats.as_ref())
    }
}

/// Measures one FITS file as autofocus measured it live: defocused-star
/// settings, Bayer pattern from the header. Also returns the header's
/// `FOCPOS`, when it has one.
fn measure_fits(path: &Path) -> Result<(FrameStats, Option<i32>), String> {
    let image = FitsImage::open(path).map_err(|e| e.to_string())?;
    if let Some(kind) = image.header_str("IMAGETYP").map(str::trim_end)
        && kind != "FOCUS"
    {
        return Err(format!("not a focus frame (IMAGETYP={kind})"));
    }
    let focpos = image.header_f64("FOCPOS").map(|v| v.round() as i32);
    let bayer = ["RGGB", "BGGR", "GBRG", "GRBG"]
        .into_iter()
        .find(|p| image.header_str("BAYERPAT").map(str::trim_end) == Some(*p));
    let Pixels::U16(pixels) = &image.pixels else {
        return Err("not a 16-bit image".into());
    };
    let stats = frame::measure(image.width, image.height, pixels, bayer, true)?;
    Ok((stats, focpos))
}

fn compare_stats(
    mismatches: &mut Vec<String>,
    index: usize,
    frame: &ReportFrame,
    actual: &FrameStats,
) {
    let Some(expected) = &frame.stats else {
        mismatches.push(format!(
            "frame {index} (seq {}): the report has no measurements for this frame but re-measuring found {} stars",
            frame.sequence, actual.star_count
        ));
        return;
    };
    if expected.star_count != actual.star_count {
        mismatches.push(format!(
            "frame {index} (seq {}): star_count reference={} actual={}",
            frame.sequence, expected.star_count, actual.star_count
        ));
    }
    if expected.saturated_count != actual.saturated_count {
        mismatches.push(format!(
            "frame {index} (seq {}): saturated_count reference={} actual={}",
            frame.sequence, expected.saturated_count, actual.saturated_count
        ));
    }
    match (expected.hfr, actual.hfr) {
        (None, None) => {}
        (Some(e), Some(a)) => {
            // The same detector on the same bytes is exact. A small
            // slack keeps a detector revision from failing every frame
            // on float dust; the counts above already catch real drift.
            if (e.median - a.median).abs() > 0.0001 {
                mismatches.push(format!(
                    "frame {index} (seq {}): hfr median reference={:.6} actual={:.6}",
                    frame.sequence, e.median, a.median
                ));
            }
            if (e.spread - a.spread).abs() > 0.0001 {
                mismatches.push(format!(
                    "frame {index} (seq {}): hfr spread reference={:.6} actual={:.6}",
                    frame.sequence, e.spread, a.spread
                ));
            }
            if e.stars != a.stars {
                mismatches.push(format!(
                    "frame {index} (seq {}): hfr stars reference={} actual={}",
                    frame.sequence, e.stars, a.stars
                ));
            }
        }
        (e, a) => mismatches.push(format!(
            "frame {index} (seq {}): hfr presence differs reference={:?} actual={:?}",
            frame.sequence,
            e.map(|h| h.median),
            a.map(|h| h.median)
        )),
    }
}

/// The frames of the sweep `run.points` came from: from the last
/// `start` frame on, with the index of its first frame.
/// Filter-offset runs append every sweep's frames but keep only the
/// last sweep's points.
fn segment(report: &Report) -> (usize, &[ReportFrame]) {
    let last_start = report
        .frames
        .iter()
        .rposition(|f| f.purpose == Purpose::Start);
    match last_start {
        Some(at) => (at, &report.frames[at..]),
        None => (0, &report.frames),
    }
}

/// Failure reasons that are outcomes of the fit gates, as `find`
/// words them. Anything else failed for operational reasons.
const FIT_REASONS: [&str; 5] = [
    "No curve fits the points",
    "The points are too uneven",
    "The curve puts best focus at",
    "The stars were larger at the best focus found",
    "Best focus could not be checked",
];

fn is_fit_failure(reason: &str) -> bool {
    FIT_REASONS.iter().any(|p| reason.starts_with(p))
}

/// Builds the points to refit, checking that the segment's point
/// frames and `run.points` tell the same story. Re-measured stats win
/// where a file was read; recorded stats stand in where none was.
///
/// `strict` requires the counts to match. It holds for runs that
/// ended through the fit gates; a cancelled, stopped or otherwise
/// interrupted run can hold exposed-but-uncollected frames (or a
/// cleared sweep) with no points yet, so there only the overlapping
/// prefix — frames are exposed and collected in the same order —
/// is lined up.
fn replay_points(
    report: &Report,
    remeasured: &Remeasured,
    strict: bool,
    mismatches: &mut Vec<String>,
) -> Vec<ReplayPoint> {
    let recorded: Vec<ReplayPoint> = report
        .run
        .points
        .iter()
        .map(|p| ReplayPoint {
            position: p.position,
            hfr: p.hfr.filter(|h| h.stars >= FEWEST_STARS),
        })
        .collect();
    if report.frames.is_empty() {
        return recorded;
    }
    let (base, seg) = segment(report);
    let point_frames: Vec<(usize, &ReportFrame)> = seg
        .iter()
        .enumerate()
        .filter(|(_, f)| f.purpose == Purpose::Point)
        .map(|(i, f)| (base + i, f))
        .collect();
    if point_frames.len() != recorded.len() && strict {
        mismatches.push(format!(
            "the last sweep has {} point frames but the report has {} points",
            point_frames.len(),
            recorded.len()
        ));
        return recorded;
    }
    let mut points = Vec::with_capacity(recorded.len());
    for (k, recorded_point) in recorded.iter().enumerate() {
        let Some(&(index, frame)) = point_frames.get(k) else {
            points.push(recorded_point.clone());
            continue;
        };
        if frame.position != recorded_point.position {
            mismatches.push(format!(
                "point frame seq {} is at {} but the recorded point is at {}",
                frame.sequence, frame.position, recorded_point.position
            ));
        }
        let from_frame = gated(remeasured.stats_of(index, frame));
        if let (Some(a), Some(b)) = (from_frame, recorded_point.hfr) {
            if (a.median - b.median).abs() > 0.0001
                || (a.spread - b.spread).abs() > 0.0001
                || a.stars != b.stars
            {
                mismatches.push(format!(
                    "point at {}: frame hfr median={:.6} spread={:.6} stars={} but the recorded point has median={:.6} spread={:.6} stars={}",
                    frame.position, a.median, a.spread, a.stars, b.median, b.spread, b.stars
                ));
            }
        } else if from_frame.is_some() != recorded_point.hfr.is_some() {
            mismatches.push(format!(
                "point at {}: frame {} a usable HFR but the recorded point has {}",
                frame.position,
                if from_frame.is_some() {
                    "has"
                } else {
                    "has no"
                },
                if recorded_point.hfr.is_some() {
                    "one"
                } else {
                    "none"
                }
            ));
        }
        // Fall back to the recorded point's HFR where the frame gives
        // none (a mismatch above already says so): the refit still
        // follows the recorded points, as the sweep's own fit did.
        points.push(ReplayPoint {
            position: recorded_point.position,
            hfr: from_frame.or(recorded_point.hfr),
        });
    }
    points
}

/// Refits the points as `Sweep::fit` did: more than four usable
/// points, `best_focus` with the sweep's rules, and each point
/// labelled by whether that curve leaves it out.
fn refit(report: &Report, points: &[ReplayPoint]) -> FitReplay {
    let fit_points: Vec<Point> = points.iter().filter_map(ReplayPoint::as_point).collect();
    let side = report.run.request.side as usize;
    let step = f64::from(report.run.request.step);
    let curve = (fit_points.len() > 4)
        .then(|| best_focus(&fit_points, side, &Rules::new(step)))
        .flatten();
    let left_out: Vec<Option<LeftOut>> = points
        .iter()
        .map(|p| {
            let left = |out: &[Point]| p.as_point().is_some_and(|pt| out.contains(&pt));
            match &curve {
                Some(c) if left(&c.outliers) => Some(LeftOut::Outlier),
                Some(c) if left(&c.far) => Some(LeftOut::Far),
                _ => None,
            }
        })
        .collect();
    let used = left_out
        .iter()
        .zip(points)
        .filter(|(label, p)| label.is_none() && p.hfr.is_some())
        .count();
    FitReplay {
        usable_points: fit_points.len(),
        used_points: used,
        outliers: left_out
            .iter()
            .filter(|l| **l == Some(LeftOut::Outlier))
            .count(),
        far: left_out
            .iter()
            .filter(|l| **l == Some(LeftOut::Far))
            .count(),
        curve: curve.as_ref().map(CurveSummary::from),
        left_out,
        stage_matches: None,
    }
}

/// How far apart two derived quantities (position error, stability)
/// may be and still agree: an absolute floor plus a share of the
/// recorded value. They grow with the fit's leftovers, which a solver
/// revision may reweight without moving best focus.
fn close_derived(reference: Option<f64>, actual: Option<f64>) -> bool {
    match (reference, actual) {
        (None, None) => true,
        (Some(r), Some(a)) => (r - a).abs() <= 0.01 + 0.02 * r.abs(),
        _ => false,
    }
}

/// The start frame's gated HFR, when the segment has a start frame.
fn start_from_frame(report: &Report, remeasured: &Remeasured) -> Option<Option<f64>> {
    let (base, seg) = segment(report);
    seg.iter()
        .enumerate()
        .find(|(_, f)| f.purpose == Purpose::Start)
        .map(|(i, f)| gated(remeasured.stats_of(base + i, f)).map(|h| h.median))
}

/// The start frame's gated HFR: what the 15% check compares against.
/// Falls back to the recorded `start_hfr` when no frame survives.
fn start_hfr(report: &Report, remeasured: &Remeasured) -> Option<f64> {
    match start_from_frame(report, remeasured) {
        Some(from_frame) => from_frame,
        None => report.run.start_hfr,
    }
}

/// The last check frame's gated HFR, when the segment has a check
/// frame: `Some(None)` when it was taken but gave no usable HFR.
fn check_hfr(report: &Report, remeasured: &Remeasured) -> Option<Option<f64>> {
    let (base, seg) = segment(report);
    seg.iter()
        .enumerate()
        .rev()
        .find(|(_, f)| f.purpose == Purpose::Check)
        .map(|(i, f)| gated(remeasured.stats_of(base + i, f)).map(|h| h.median))
}

/// Compares curve, rejection and stage with the recorded reference,
/// setting `fit.stage_matches` when the stage is a fit outcome.
fn compare_stage(
    report: &Report,
    points: &[ReplayPoint],
    remeasured: &Remeasured,
    fit: &mut FitReplay,
    tolerances: &Tolerances,
    mismatches: &mut Vec<String>,
) {
    compare_curve(report, fit, tolerances, mismatches);
    compare_left_out(report, fit, mismatches);

    // The range the gates used: every usable point, far ones included.
    let measured = points
        .iter()
        .filter(|p| p.hfr.is_some())
        .map(|p| p.position)
        .fold((i32::MAX, i32::MIN), |(l, h), p| (l.min(p), h.max(p)));
    let in_range = fit.curve.is_some_and(|c| {
        let pos = c.position.round() as i32;
        (measured.0..=measured.1).contains(&pos)
    });
    let acceptable = fit.curve.is_some_and(|c| c.r_squared >= LEAST_R_SQUARED) && in_range;

    let start = start_hfr(report, remeasured);
    // Not flattened: "no check frame" and "check frame with no usable
    // HFR" are different recorded outcomes, and the gates treat them
    // differently.
    let check_frame = check_hfr(report, remeasured);
    let check = check_frame.flatten();
    let check_bad = start.is_some_and(|s| check.is_some_and(|c| c > WORSE * s));
    let has_frames = !report.frames.is_empty();

    // The recorded start HFR came from that same start frame.
    if let Some(from_frame) = start_from_frame(report, remeasured) {
        let recorded = report.run.start_hfr;
        let differs = match (from_frame, recorded) {
            (None, None) => false,
            (Some(a), Some(b)) => (a - b).abs() > tolerances.hfr_px,
            _ => true,
        };
        if differs {
            mismatches.push(format!(
                "start HFR: reference={recorded:?} start frame={from_frame:?}"
            ));
        }
    }

    fit.stage_matches = match &report.run.stage {
        AutofocusStage::Focused { position, hfr } => {
            if !acceptable {
                mismatches.push(
                    "the report focused, but the replayed fit does not pass the gates (curve, R², vertex in range)"
                        .into(),
                );
                Some(false)
            } else {
                let mut ok = true;
                let step = f64::from(report.run.request.step);
                let pos = fit.curve.map(|c| c.position).unwrap_or(f64::NAN);
                // The sweep commands the rounded vertex and accepts
                // the focuser within half a step of it. An offset
                // Apply instead ends at the reference sweep's actual
                // position plus the filter's steps (verified exactly).
                match &report.run.offset {
                    Some(OffsetWork::Apply {
                        steps,
                        reference_position: Some(base),
                        ..
                    }) => {
                        if (f64::from(*base) - pos.round()).abs()
                            > step / 2.0 + tolerances.position_steps
                        {
                            ok = false;
                            mismatches.push(format!(
                                "focused position: reference sweep base={base} is more than half a step ({step:.0}) from the commanded {}, replayed curve={pos:.3}",
                                pos.round()
                            ));
                        }
                        if *position != base + steps {
                            ok = false;
                            mismatches.push(format!(
                                "focused position: reference={position} but offset apply ends at base {base} + steps {steps} = {}",
                                base + steps
                            ));
                        }
                    }
                    _ => {
                        if (*position as f64 - pos.round()).abs()
                            > step / 2.0 + tolerances.position_steps
                        {
                            ok = false;
                            mismatches.push(format!(
                                "focused position: reference={position} replayed curve={pos:.3} (the focuser may stop up to half a step, {step:.0}, from the commanded {})",
                                pos.round()
                            ));
                        }
                    }
                }
                match check_frame {
                    Some(Some(c)) if check_bad => {
                        ok = false;
                        mismatches.push(format!(
                            "the report focused, but the check frame's HFR {c:.2} px is more than 15% worse than the start's {start:.2} px",
                            start = start.unwrap_or(f64::NAN)
                        ));
                    }
                    Some(Some(c)) => {
                        if (*hfr - c).abs() > tolerances.hfr_px {
                            ok = false;
                            mismatches.push(format!(
                                "focused HFR: reference={hfr:.6} check frame={c:.6}"
                            ));
                        }
                    }
                    // A focused run took a check frame and measured
                    // it. Reports with no frames at all keep only the
                    // curve judgement.
                    _ if has_frames => {
                        ok = false;
                        mismatches.push(
                            "the report focused, but the last sweep has no usable check frame"
                                .into(),
                        );
                    }
                    _ => {}
                }
                Some(ok)
            }
        }
        AutofocusStage::Failed { reason, .. } => fit_failure_matches(
            reason,
            fit,
            acceptable,
            in_range,
            measured,
            start,
            check_frame,
            has_frames,
            mismatches,
        ),
        // Cancelled, stopped and unfinished stages are not fit
        // outcomes; the curve comparison above still judges the fit.
        _ => None,
    };
}

/// Judges a `Failed` stage against the replayed fit. Returns the
/// verdict (`Some(true/false)`) when the failure reason is a fit
/// outcome, `None` for operational failures.
#[allow(clippy::too_many_arguments)]
fn fit_failure_matches(
    reason: &str,
    fit: &FitReplay,
    acceptable: bool,
    in_range: bool,
    measured: (i32, i32),
    start: Option<f64>,
    check_frame: Option<Option<f64>>,
    has_frames: bool,
    mismatches: &mut Vec<String>,
) -> Option<bool> {
    let check = check_frame.flatten();
    if reason.starts_with("No curve fits the points") {
        if fit.curve.is_some() {
            mismatches.push("the report failed with no curve, but the replay fits one".into());
            return Some(false);
        }
        Some(true)
    } else if reason.starts_with("The points are too uneven") {
        match fit.curve {
            Some(c) if c.r_squared < LEAST_R_SQUARED => Some(true),
            _ => {
                mismatches.push(format!(
                    "the report failed because the points were too uneven, but the replayed fit reaches R²={:.4} (needs < {LEAST_R_SQUARED})",
                    fit.curve.map(|c| c.r_squared).unwrap_or(f64::NAN)
                ));
                Some(false)
            }
        }
    } else if reason.starts_with("The curve puts best focus at") {
        let ok = fit.curve.is_some_and(|c| c.r_squared >= LEAST_R_SQUARED) && !in_range;
        if !ok {
            mismatches.push(format!(
                "the report failed because best focus lay outside the points {}..={}, but the replay puts it inside or finds no acceptable curve",
                measured.0, measured.1
            ));
        }
        Some(ok)
    } else if reason.starts_with("The stars were larger at the best focus found") {
        let ok = acceptable && start.is_some_and(|s| check.is_some_and(|c| c > WORSE * s));
        if !ok {
            mismatches.push(
                "the report failed because the stars were larger at best focus, but the replayed check frame does not show that"
                    .into(),
            );
        }
        Some(ok)
    } else if reason.starts_with("Best focus could not be checked") {
        // The check frame was taken but gave no usable HFR. With no
        // frames recorded at all there is nothing to judge by.
        if !has_frames {
            return None;
        }
        let ok = acceptable && check_frame == Some(None);
        if !ok {
            mismatches.push(
                "the report failed because best focus could not be checked, but the replayed fit and check frame are usable"
                    .into(),
            );
        }
        Some(ok)
    } else {
        // Operational failures (no stars on the walk, a move that
        // failed, too many points): the fit alone does not judge them.
        None
    }
}

fn compare_curve(
    report: &Report,
    fit: &FitReplay,
    tolerances: &Tolerances,
    mismatches: &mut Vec<String>,
) {
    match (&report.run.curve, &fit.curve) {
        (None, None) => {}
        (Some(_), None) => mismatches.push("reference had a curve but replay produced none".into()),
        (None, Some(c)) => mismatches.push(format!(
            "reference had no curve but replay produced one at position={:.3} hfr={:.3}",
            c.position, c.hfr
        )),
        (Some(r), Some(a)) => {
            if (r.position - a.position).abs() > tolerances.position_steps {
                mismatches.push(format!(
                    "curve position: reference={:.6} actual={:.6} (tol {:.6} steps)",
                    r.position, a.position, tolerances.position_steps
                ));
            }
            if (r.hfr - a.hfr).abs() > tolerances.hfr_px {
                mismatches.push(format!(
                    "curve hfr: reference={:.6} actual={:.6} (tol {:.6} px)",
                    r.hfr, a.hfr, tolerances.hfr_px
                ));
            }
            if (r.r_squared - a.r_squared).abs() > tolerances.r_squared {
                mismatches.push(format!(
                    "curve r_squared: reference={:.6} actual={:.6} (tol {:.6})",
                    r.r_squared, a.r_squared, tolerances.r_squared
                ));
            }
            if !close_derived(r.position_error, a.position_error) {
                mismatches.push(format!(
                    "curve position_error: reference={:?} actual={:?}",
                    r.position_error, a.position_error
                ));
            }
            if !close_derived(r.stability, a.stability) {
                mismatches.push(format!(
                    "curve stability: reference={:?} actual={:?}",
                    r.stability, a.stability
                ));
            }
            // The drawn line is derived from the curve and the used
            // points' range; the fields above are the result. It is
            // not compared.
        }
    }
}

fn compare_left_out(report: &Report, fit: &FitReplay, mismatches: &mut Vec<String>) {
    if fit.left_out.len() != report.run.points.len() {
        mismatches.push(format!(
            "replay covered {} points but the report has {}",
            fit.left_out.len(),
            report.run.points.len()
        ));
        return;
    }
    for (i, (recorded, replayed)) in report
        .run
        .points
        .iter()
        .zip(fit.left_out.iter())
        .enumerate()
    {
        if recorded.left_out != *replayed {
            mismatches.push(format!(
                "point {i} (pos {}): left_out reference={:?} actual={:?}",
                recorded.position, recorded.left_out, replayed
            ));
        }
    }
}

/// Formats a human-readable replay report for one case.
pub fn format_outcome(outcome: &ReplayOutcome) -> String {
    let mut out = String::new();
    let status = if outcome.passed() { "PASS" } else { "FAIL" };
    let _ = writeln!(out, "[{status}] {}", outcome.case);
    let _ = writeln!(out, "  software: {}", outcome.report_software);
    let _ = writeln!(out, "  reference: {:?}", outcome.reference.stage);
    if let (Some(pos), Some(hfr)) = (
        outcome.reference.curve_position,
        outcome.reference.curve_hfr,
    ) {
        let _ = writeln!(
            out,
            "  reference curve: position={pos:.3} hfr={hfr:.3} r2={:.4}",
            outcome.reference.curve_r_squared.unwrap_or(f64::NAN)
        );
    }
    if outcome.measurement.fit_only {
        let _ = writeln!(
            out,
            "  measurement: fit-only ({} frames recorded, none re-measured)",
            outcome.measurement.frames
        );
    } else {
        let _ = writeln!(
            out,
            "  measurement: {} of {} frames re-measured, {} without a file",
            outcome.measurement.remeasured,
            outcome.measurement.frames,
            outcome.measurement.without_file
        );
    }
    match &outcome.fit.curve {
        Some(curve) => {
            let _ = writeln!(
                out,
                "  replay curve: position={:.3} hfr={:.3} r2={:.4} outliers={} far={} used={}/{} usable",
                curve.position,
                curve.hfr,
                curve.r_squared,
                outcome.fit.outliers,
                outcome.fit.far,
                outcome.fit.used_points,
                outcome.fit.usable_points,
            );
        }
        None => {
            let _ = writeln!(
                out,
                "  replay curve: none ({} usable points)",
                outcome.fit.usable_points
            );
        }
    }
    if let Some(matches) = outcome.fit.stage_matches {
        let _ = writeln!(
            out,
            "  stage: {}",
            if matches {
                "replayed fit gives the recorded stage"
            } else {
                "replayed fit disagrees with the recorded stage"
            }
        );
    }
    for m in &outcome.mismatches {
        let _ = writeln!(out, "  MISMATCH: {m}");
    }
    out
}
