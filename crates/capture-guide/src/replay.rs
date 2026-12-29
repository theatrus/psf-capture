//! Offline PHD2 guide logs. Keep measurement quality distinct from the
//! question of whether the controller reproduced a recorded correction.

mod trial;

use serde::Serialize;
use std::io::Read;
use std::path::Path;
use tomoshibi::guide_log::{
    self, AlgorithmSettings, Axis, Entry, GuideLog, GuideSession, MountKind, ReplayError,
    ReplayPoint, StepKind,
};
pub use trial::{Comparison, compare};

/// The precision used in Tomoshibi's own recorded-log checks.
pub const TOLERANCE: f64 = 0.0015;
const MAX_BYTES: u64 = 64 * 1024 * 1024;
const SHOW: usize = 20;

#[derive(Serialize)]
pub struct Report {
    file: String,
    tolerance_px: f64,
    calibrations: usize,
    sessions: Vec<Block>,
}

#[derive(Serialize)]
struct Block {
    started: Option<String>,
    ended: Option<String>,
    elapsed_seconds: f64,
    exposure_ms: Option<f64>,
    scale_arcsec_px: Option<f64>,
    samples: usize,
    excluded: Excluded,
    rms_px: Option<Rms>,
    rms_arcsec: Option<Rms>,
    ra: Corrections,
    dec: Corrections,
}

#[derive(Default, Serialize)]
struct Excluded {
    dropped: usize,
    settling: usize,
    paused: usize,
    adaptive_optics: usize,
    error: usize,
    unparsed: usize,
}

#[derive(Clone, Copy, Serialize)]
struct Rms {
    ra: f64,
    dec: f64,
    total: f64,
}

impl Rms {
    fn scaled(self, scale: f64) -> Self {
        Self {
            ra: self.ra * scale,
            dec: self.dec * scale,
            total: self.total * scale,
        }
    }
}

#[derive(Default, Serialize)]
struct Corrections {
    algorithm: Option<String>,
    unavailable: Option<String>,
    checked: usize,
    direct: usize,
    deduced: usize,
    differences: usize,
    largest_error_px: Option<f64>,
    examples: Vec<Difference>,
}

#[derive(Serialize)]
struct Difference {
    frame: u32,
    input_px: f64,
    logged_px: f64,
    replayed_px: f64,
}

impl Corrections {
    fn matches(&self) -> bool {
        self.unavailable.is_none() && self.checked > 0 && self.differences == 0
    }
}

impl Report {
    /// A strict check needs two verifiable axes in every complete session.
    pub fn matches(&self) -> bool {
        !self.sessions.is_empty()
            && self.sessions.iter().all(|s| {
                s.ended.is_some()
                    && s.samples > 0
                    && s.excluded.unparsed == 0
                    && s.ra.matches()
                    && s.dec.matches()
            })
    }
}

fn read_log(path: &Path) -> Result<String, String> {
    let mut text = String::new();
    std::fs::File::open(path)
        .and_then(|f| f.take(MAX_BYTES + 1).read_to_string(&mut text))
        .map_err(|e| format!("Cannot read {}: {e}", path.display()))?;
    if text.len() as u64 > MAX_BYTES {
        return Err("Choose a guide log up to 64 MiB".into());
    }
    Ok(text)
}

/// Read a log as written by PHD2 or by Capture. Never open a device.
pub fn replay(path: &Path, tolerance: f64) -> Result<Report, String> {
    let text = read_log(path)?;
    let file = path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    analyse(file, text.trim_start_matches('\u{feff}'), tolerance)
}

fn analyse(file: String, text: &str, tolerance: f64) -> Result<Report, String> {
    if !tolerance.is_finite() || tolerance < 0. {
        return Err("Use a finite, non-negative replay tolerance".into());
    }
    // Some exported PHD2 CSVs start with the column names. They can
    // provide pixel errors, but no settings, scale or actual start time.
    let rows =
        text.trim_start().starts_with("Frame,Time,mount,") && !text.contains("Guiding Begins at ");
    let log = if rows {
        GuideLog::parse(&format!("Guiding Begins at unknown\n{text}"))
    } else {
        GuideLog::parse(text)
    };
    if !log
        .sessions
        .iter()
        .any(|s| s.entries.iter().any(|e| !matches!(e, Entry::Info(_))))
    {
        return Err(format!("No guide frames in {file}"));
    }
    let sessions = log
        .sessions
        .iter()
        .map(|s| block(s, rows, tolerance))
        .collect::<Result<_, _>>()
        .map_err(|e| format!("{file}: {e}"))?;
    Ok(Report {
        file,
        tolerance_px: tolerance,
        calibrations: log.calibrations.len(),
        sessions,
    })
}

fn corrections(
    algorithm: &Option<AlgorithmSettings>,
    replay: &Result<Vec<ReplayPoint>, ReplayError>,
    tolerance: f64,
) -> Result<Corrections, String> {
    let mut out = Corrections {
        algorithm: algorithm.as_ref().map(|a| match a {
            AlgorithmSettings::None => "None".into(),
            AlgorithmSettings::Hysteresis { .. } => "Hysteresis".into(),
            AlgorithmSettings::ResistSwitch { .. } => "Resist Switch".into(),
            AlgorithmSettings::Lowpass { .. } => "Lowpass".into(),
            AlgorithmSettings::Lowpass2 { .. } => "Lowpass2".into(),
            AlgorithmSettings::ZFilter { .. } => "ZFilter".into(),
            AlgorithmSettings::Unsupported { name } => name.clone(),
        }),
        ..Default::default()
    };
    let points = match replay {
        Ok(points) => points,
        Err(e) => {
            out.unavailable = Some(match e {
                ReplayError::NoAlgorithm => "Missing guide settings".into(),
                ReplayError::Unsupported(_) => "Unsupported guide settings".into(),
            });
            return Ok(out);
        }
    };
    for point in points {
        match point.kind {
            StepKind::DirectMove => {
                out.direct += 1;
                continue;
            }
            StepKind::DeducedMove => {
                out.deduced += 1;
                continue;
            }
            StepKind::Algorithm => {}
        }
        let delta = point.difference().abs();
        if !delta.is_finite() {
            return Err(format!("Invalid correction at frame {}", point.frame));
        }
        out.checked += 1;
        out.largest_error_px = Some(out.largest_error_px.unwrap_or(0.).max(delta));
        if delta > tolerance {
            out.differences += 1;
            if out.examples.len() < SHOW {
                out.examples.push(Difference {
                    frame: point.frame,
                    input_px: point.raw,
                    logged_px: point.logged,
                    replayed_px: point.replayed,
                });
            }
        }
    }
    Ok(out)
}

fn block(session: &GuideSession, rows: bool, tolerance: f64) -> Result<Block, String> {
    for row in &session.entries {
        let (frame, time) = match row {
            Entry::Info(_) => continue,
            Entry::Drop(d) => (d.frame, d.time),
            Entry::Step(s) => {
                if ![s.ra_raw, s.dec_raw, s.ra_guide, s.dec_guide]
                    .into_iter()
                    .all(f64::is_finite)
                {
                    return Err(format!("Invalid measurement at frame {}", s.frame));
                }
                (s.frame, s.time)
            }
        };
        if !time.is_finite() || time < 0. {
            return Err(format!("Invalid time at frame {frame}"));
        }
    }
    let settings = &session.settings;
    let scale = settings.pixel_scale.filter(|v| v.is_finite() && *v > 0.);
    let ra = guide_log::replay(session, Axis::Ra);
    let dec = guide_log::replay(session, Axis::Dec);
    let mut replayed = ra.as_ref().or(dec.as_ref()).ok().into_iter().flatten();
    let mut excluded = Excluded {
        unparsed: session.skipped_rows,
        ..Default::default()
    };
    let mut samples = 0;
    let (mut x, mut y) = (0_f64, 0_f64);
    let mut elapsed = 0_f64;

    // Older Capture logs record completion of the initial settle but
    // have no start marker. Do not count the approach as steady guiding.
    let transition = session.entries.iter().find_map(|e| match e {
        Entry::Info(s)
            if s.starts_with("DITHER by ") || s.starts_with("SETTLING STATE CHANGE, ") =>
        {
            Some(s)
        }
        _ => None,
    });
    let mut settling =
        transition.is_some_and(|s| s.starts_with("SETTLING STATE CHANGE, SettleDone"));
    let mut paused = false;
    let mut dropped = None;
    for entry in &session.entries {
        let s = match entry {
            Entry::Info(info) => {
                if info.starts_with("DITHER by ") {
                    settling = true;
                } else if let Some(state) = info.strip_prefix("SETTLING STATE CHANGE, ") {
                    settling = !(state == "Settling complete" || state == "SettleDone");
                } else if info == "Server received PAUSE" {
                    paused = true;
                } else if info == "Server received RESUME" {
                    paused = false;
                }
                continue;
            }
            Entry::Drop(d) => {
                elapsed = elapsed.max(d.time);
                dropped = Some(d.frame);
                excluded.dropped += 1;
                continue;
            }
            Entry::Step(s) => s,
        };
        elapsed = elapsed.max(s.time);
        if s.mount != MountKind::Mount {
            excluded.adaptive_optics += 1;
            continue;
        }
        let kind = replayed.next().map(|p| p.kind);
        if dropped == Some(s.frame) || kind == Some(StepKind::DeducedMove) {
            // A pulse after a lost star has no second measurement.
            continue;
        }
        if s.error_code != 0 {
            excluded.error += 1;
        } else if paused {
            excluded.paused += 1;
        } else if settling || kind == Some(StepKind::DirectMove) {
            excluded.settling += 1;
        } else {
            x = x.hypot(s.ra_raw);
            y = y.hypot(s.dec_raw);
            samples += 1;
        }
    }
    let rms_px = (samples > 0).then(|| {
        let n = (samples as f64).sqrt();
        Rms {
            ra: x / n,
            dec: y / n,
            total: (x / n).hypot(y / n),
        }
    });
    let rms_arcsec = rms_px.zip(scale).map(|(rms, scale)| rms.scaled(scale));
    if !elapsed.is_finite()
        || [rms_px, rms_arcsec]
            .into_iter()
            .flatten()
            .any(|r| !r.total.is_finite())
    {
        return Err("Invalid guide measurements".into());
    }
    Ok(Block {
        started: (!rows).then(|| session.started.clone()),
        ended: session.ended.clone(),
        elapsed_seconds: elapsed,
        exposure_ms: settings.exposure_ms.filter(|v| v.is_finite() && *v > 0.),
        scale_arcsec_px: scale,
        samples,
        excluded,
        rms_px,
        rms_arcsec,
        ra: corrections(&settings.x_algorithm, &ra, tolerance)?,
        dec: corrections(&settings.y_algorithm, &dec, tolerance)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tomoshibi::log_writer::GUIDE_COLUMNS;

    fn sample(frame: u32, kind: &str, ra: f64, dec: f64) -> String {
        format!("{frame},{frame}.0,\"{kind}\",0,0,{ra},{dec},{ra},{dec},0,,0,,,,1500,21.0,0\n")
    }

    fn log(body: &str) -> String {
        format!(
            "Guiding Begins at 2026-06-01 20:30:10\nPixel scale = 2.50 arc-sec/px\nX guide algorithm = None\nY guide algorithm = None\n{GUIDE_COLUMNS}\n{body}Guiding Ends at 2026-06-01 20:30:20\n"
        )
    }

    #[test]
    fn guide_blocks_keep_scale_drops_settling_and_steering_separate() {
        let mut body = sample(1, "Mount", 3., 4.);
        body += "INFO: SETTLING STATE CHANGE, Settling started\n";
        body += &sample(2, "Mount", 30., 40.);
        body += "INFO: SETTLING STATE CHANGE, Settling complete\n";
        body += &sample(3, "AO", 100., 100.);
        body += "INFO: Server received PAUSE\n";
        body += &sample(4, "Mount", 0., 0.);
        body += "INFO: Server received RESUME\n";
        body += &sample(5, "DROP", 0., 0.);
        body += &sample(5, "Mount", 0., 0.);
        body += &sample(6, "Mount", -3., 4.);
        let other = log(&sample(1, "Mount", 0., 1.)).replace("2.50 arc-sec/px", "unspecified");
        let report = analyse("two".into(), &(log(&body) + &other), TOLERANCE).unwrap();
        assert!(report.matches());
        assert_eq!(report.sessions.len(), 2);
        let s = &report.sessions[0];
        assert_eq!(s.samples, 2);
        assert_eq!(s.elapsed_seconds, 6.);
        assert_eq!(s.excluded.dropped, 1);
        assert_eq!(s.excluded.adaptive_optics, 1);
        assert_eq!(s.excluded.paused, 1);
        assert_eq!(s.excluded.settling, 1);
        assert_eq!(s.ra.checked, 4);
        assert_eq!(s.dec.deduced, 1);
        assert!((s.rms_px.unwrap().total - 5.).abs() < 1e-9);
        assert!((s.rms_arcsec.unwrap().total - 12.5).abs() < 1e-9);
        let s = &report.sessions[1];
        assert_eq!(s.samples, 1);
        assert_eq!(s.rms_px.unwrap().total, 1.);
        assert!(s.rms_arcsec.is_none());
    }

    #[test]
    fn one_wrong_correction_is_reported_and_tolerance_uses_pixels() {
        let text = log(&sample(22, "Mount", 1., 2.).replace(",1,2,1,2,", ",1,2,1.002,2,"));
        let report = analyse("bad".into(), &text, TOLERANCE).unwrap();
        assert!(!report.matches());
        let axis = &report.sessions[0].ra;
        assert_eq!(axis.differences, 1);
        assert_eq!(axis.examples[0].frame, 22);
        assert_eq!(axis.examples[0].replayed_px, 1.);
        assert!(analyse("ok".into(), &text, 0.003).unwrap().matches());
    }

    #[test]
    fn incomplete_logs_and_unverifiable_axes_cannot_pass_strict_checks() {
        let body = sample(1, "Mount", 1., 2.);
        let rows = format!("{GUIDE_COLUMNS}\n{body}");
        let report = analyse("rows".into(), &rows, TOLERANCE).unwrap();
        assert!(!report.matches());
        let s = &report.sessions[0];
        assert!(s.started.is_none() && s.ended.is_none() && s.rms_arcsec.is_none());
        assert!(s.ra.unavailable.is_some());
        let unsupported =
            log(&body).replace("X guide algorithm = None", "X guide algorithm = Other");
        let report = analyse("no".into(), &unsupported, TOLERANCE).unwrap();
        assert!(!report.matches());
        assert_eq!(report.sessions[0].ra.algorithm.as_deref(), Some("Other"));
        assert!(report.sessions[0].dec.matches());
        let incomplete = log(&body).replace("Guiding Ends", "Cut");
        assert!(
            !analyse("cut".into(), &incomplete, TOLERANCE)
                .unwrap()
                .matches()
        );
        let broken = log(&(body + "3,5,bad\n"));
        let report = analyse("broken".into(), &broken, TOLERANCE).unwrap();
        assert!(!report.matches());
        assert_eq!(report.sessions[0].excluded.unparsed, 1);
        assert!(analyse("bad".into(), &broken, f64::NAN).is_err());
        assert!(analyse("bad".into(), "not a log", TOLERANCE).is_err());
        let invalid = log(&sample(1, "Mount", f64::NAN, 1.));
        assert!(analyse("bad".into(), &invalid, TOLERANCE).is_err());
    }

    #[test]
    fn the_initial_settle_and_a_dither_do_not_count_as_tracking_error() {
        let mut body = sample(1, "Mount", 30., 30.);
        body += "INFO: SETTLING STATE CHANGE, SettleDone\n";
        body += &sample(2, "Mount", 1., 0.);
        body += "INFO: DITHER by 2.0, 2.0, new lock pos = 100, 100\n";
        body += &sample(3, "Mount", 20., 20.);
        body += "INFO: SETTLING STATE CHANGE, SettleDone\n";
        let result = analyse("capture".into(), &log(&body), TOLERANCE).unwrap();
        let s = &result.sessions[0];
        assert_eq!(s.samples, 1);
        assert_eq!(s.excluded.settling, 2);
        assert_eq!(s.rms_px.unwrap().total, 1.);
        assert_eq!(s.ra.direct, 1);
    }
}
