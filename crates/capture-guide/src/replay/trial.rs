//! Paired comparisons on the same field. The schedule supplies the rig,
//! target and margin. The log identifies the guider.
use super::{Excluded, GuideLog, Rms, TOLERANCE, block, read_log};
use crate::digest;
use chrono::NaiveDateTime;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, io::Read, path::Path};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Schedule {
    rig: String,
    target: String,
    margin_arcsec: f64,
    min_samples: usize,
    blocks: Vec<Source>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Source {
    log: String,
    session: usize,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
enum Guider {
    Capture,
    Phd2,
}

#[derive(Serialize)]
struct Measurement {
    source: Source,
    sha256: String,
    guider: Guider,
    started: String,
    ended: Option<String>,
    elapsed_seconds: f64,
    samples: usize,
    excluded: Excluded,
    rms_arcsec: Option<Rms>,
    issues: Vec<&'static str>,
}

#[derive(Serialize)]
struct Pair {
    capture_block: usize,
    phd2_block: usize,
    delta_arcsec: Option<f64>,
}

#[derive(Serialize)]
pub struct Comparison {
    rig: String,
    target: String,
    margin_arcsec: f64,
    min_samples: usize,
    exposure_ms: f64,
    scale_arcsec_px: f64,
    blocks: Vec<Measurement>,
    pairs: Vec<Pair>,
    mean_delta_arcsec: Option<f64>,
    within_margin: Option<bool>,
}

impl Comparison {
    pub fn within_margin(&self) -> bool {
        self.within_margin == Some(true)
    }
}

/// Read an operator's preselected blocks offline. Session numbers start at
/// one, and each file is opened once even when its blocks are interleaved.
pub fn compare(path: &Path) -> Result<Comparison, String> {
    const MAX_BYTES: u64 = 256 * 1024;
    let mut text = String::new();
    std::fs::File::open(path)
        .and_then(|f| f.take(MAX_BYTES + 1).read_to_string(&mut text))
        .map_err(|e| format!("Cannot read schedule: {e}"))?;
    if text.len() as u64 > MAX_BYTES {
        return Err("Choose a schedule up to 256 KiB".into());
    }
    let schedule: Schedule = serde_json::from_str(text.trim_start_matches('\u{feff}'))
        .map_err(|e| format!("Invalid guide schedule: {e}"))?;
    let folder = path.parent().ok_or("Choose a schedule file")?;
    run(schedule, folder)
}

fn time(value: &str) -> Result<NaiveDateTime, String> {
    NaiveDateTime::parse_from_str(value, "%Y-%m-%d %H:%M:%S")
        .map_err(|_| format!("Invalid local guide time: {value}"))
}

fn run(schedule: Schedule, folder: &Path) -> Result<Comparison, String> {
    let Schedule {
        rig,
        target,
        margin_arcsec,
        min_samples,
        blocks: sources,
    } = schedule;
    if rig.trim().is_empty() || target.trim().is_empty() {
        return Err("Name one rig and target".into());
    }
    if min_samples == 0 || !margin_arcsec.is_finite() || margin_arcsec < 0. {
        return Err("Set a positive sample count and a non-negative RMS margin".into());
    }
    if !(4..=128).contains(&sources.len()) || !sources.len().is_multiple_of(2) {
        return Err("Choose 2 to 64 complete pairs of guide blocks".into());
    }
    let mut files = BTreeMap::<&str, Vec<usize>>::new();
    for (i, source) in sources.iter().enumerate() {
        if source.session == 0
            || source.log.is_empty()
            || source.log.contains(['/', '\\', ':'])
            || matches!(source.log.as_str(), "." | "..")
        {
            return Err(format!(
                "Block {} needs a local filename and a session starting at 1",
                i + 1
            ));
        }
        files.entry(&source.log).or_default().push(i);
    }
    let mut ordered = BTreeMap::new();
    let mut settings = None;
    for (name, positions) in files {
        let path = folder.join(name);
        if !path.symlink_metadata().is_ok_and(|m| m.is_file()) {
            return Err(format!(
                "Choose a regular guide log beside the schedule: {name}"
            ));
        }
        let text = read_log(&path)?;
        let hash = digest(text.as_bytes());
        let log = GuideLog::parse(text.trim_start_matches('\u{feff}'));
        let version = log.version_line.as_deref().unwrap_or_default();
        let guider = if version.starts_with("psf-capture ") {
            Guider::Capture
        } else if version.starts_with("PHD2 version ") {
            Guider::Phd2
        } else {
            return Err(format!("Unknown guider in {name}"));
        };
        for i in positions {
            let source = &sources[i];
            let session = log
                .sessions
                .get(source.session - 1)
                .ok_or_else(|| format!("No session {} in {name}", source.session))?;
            let result = block(session, false, TOLERANCE)
                .map_err(|why| format!("Block {}: {why}", i + 1))?;
            let (Some(exposure), Some(scale)) = (result.exposure_ms, result.scale_arcsec_px) else {
                return Err(format!(
                    "Block {} needs a fixed exposure and a measured scale",
                    i + 1
                ));
            };
            let fixed_ms = session.header.iter().any(|line| {
                line.strip_prefix("Exposure = ")
                    .and_then(|v| v.split_whitespace().nth(1))
                    .is_some_and(|unit| unit.trim_end_matches(',') == "ms")
            });
            if !fixed_ms {
                return Err(format!("Block {} needs a fixed exposure in ms", i + 1));
            }
            if *settings.get_or_insert((exposure, scale)) != (exposure, scale) {
                return Err(format!(
                    "Block {} uses a different scale or exposure",
                    i + 1
                ));
            }
            let mut issues = Vec::new();
            if result.samples < min_samples {
                issues.push("Too few samples");
            }
            if result.excluded.unparsed > 0 {
                issues.push("Unreadable rows");
            }
            if result.excluded.adaptive_optics > 0 {
                issues.push("Adaptive optics");
            }
            let start = time(&session.started)?;
            let end = session.ended.as_deref().map(time).transpose()?;
            if let Some(end) = end {
                let seconds = (end - start).num_seconds();
                if seconds <= 0 || result.elapsed_seconds > seconds as f64 + 1. {
                    return Err(format!("Check block {} start and end times", i + 1));
                }
            } else {
                issues.push("Missing end");
            }
            ordered.insert(
                i,
                (
                    start,
                    end,
                    Measurement {
                        source: source.clone(),
                        sha256: hash.clone(),
                        guider,
                        started: session.started.clone(),
                        ended: session.ended.clone(),
                        elapsed_seconds: result.elapsed_seconds,
                        samples: result.samples,
                        excluded: result.excluded,
                        rms_arcsec: result.rms_arcsec,
                        issues,
                    },
                ),
            );
        }
    }

    let mut last: Option<(NaiveDateTime, Option<NaiveDateTime>, f64, Guider)> = None;
    let mut blocks = Vec::with_capacity(ordered.len());
    for (i, (start, end, measurement)) in ordered {
        if let Some((previous, previous_end, elapsed, guider)) = last {
            if start <= previous
                || previous_end.is_some_and(|t| start < t)
                || elapsed > (start - previous).num_seconds() as f64 + 1.
            {
                return Err(format!(
                    "Block {} overlaps or repeats an earlier session",
                    i + 1
                ));
            }
            if guider == measurement.guider {
                return Err(format!("Alternate guiders at block {}", i + 1));
            }
        }
        last = Some((start, end, measurement.elapsed_seconds, measurement.guider));
        blocks.push(measurement);
    }
    let mut mean = Some(0.);
    let (sections, _) = blocks.as_chunks::<2>();
    let mut pairs = Vec::with_capacity(sections.len());
    for (i, pair) in sections.iter().enumerate() {
        let (a, b) = if pair[0].guider == Guider::Capture {
            (0, 1)
        } else {
            (1, 0)
        };
        let delta = if pair.iter().all(|m| m.issues.is_empty()) {
            pair[a]
                .rms_arcsec
                .zip(pair[b].rms_arcsec)
                .map(|(capture, phd2)| capture.total - phd2.total)
        } else {
            None
        };
        pairs.push(Pair {
            capture_block: 2 * i + a + 1,
            phd2_block: 2 * i + b + 1,
            delta_arcsec: delta,
        });
        mean = mean
            .zip(delta)
            .map(|(avg, d)| avg + d / sections.len() as f64);
    }
    if mean.is_some_and(|m| !m.is_finite()) {
        return Err("Invalid RMS difference".into());
    }
    let (exposure_ms, scale_arcsec_px) = settings.ok_or("No guide blocks")?;
    Ok(Comparison {
        rig,
        target,
        margin_arcsec,
        min_samples,
        exposure_ms,
        scale_arcsec_px,
        blocks,
        pairs,
        mean_delta_arcsec: mean,
        within_margin: mean.map(|v| v <= margin_arcsec),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tomoshibi::log_writer::GUIDE_COLUMNS;

    fn section(at: u8, signal: f64) -> String {
        let end = at + 4;
        format!(
            "Guiding Begins at 2026-08-01 20:00:{at:02}\nPixel scale = 2.50 arc-sec/px\nExposure = 1000 ms\nX guide algorithm = None\nY guide algorithm = None\n{GUIDE_COLUMNS}\n1,1.0,\"Mount\",0,0,{signal},0,0,0,0,,0,,,,1500,21.0,0\n2,2.0,\"Mount\",0,0,{signal},0,0,0,0,,0,,,,1500,21.0,0\nGuiding Ends at 2026-08-01 20:00:{end:02}\n"
        )
    }

    fn plan() -> Schedule {
        Schedule {
            rig: "East".into(),
            target: "M 42".into(),
            margin_arcsec: 0.26,
            min_samples: 2,
            blocks: [1, 2]
                .into_iter()
                .flat_map(|session| {
                    ["ref.txt", "capture.txt"].map(|log| Source {
                        log: log.into(),
                        session,
                    })
                })
                .collect(),
        }
    }

    fn fixture() -> tempfile::TempDir {
        let folder = tempfile::tempdir().unwrap();
        let header = ", Log version 2.5. Log enabled at 2026-08-01 19:55:00\n";
        fs::write(
            folder.path().join("ref.txt"),
            format!(
                "PHD2 version 2.6.13{header}{}{}",
                section(0, 0.2),
                section(20, 0.4)
            ),
        )
        .unwrap();
        fs::write(
            folder.path().join("capture.txt"),
            format!(
                "psf-capture 0.1.0 with tomoshibi{header}{}{}",
                section(10, 0.4),
                section(30, 0.4)
            ),
        )
        .unwrap();
        folder
    }

    #[test]
    fn pairs_use_writer_and_time_in_the_original_logs() {
        let f = fixture();
        let report = run(plan(), f.path()).unwrap();
        assert!(report.within_margin());
        assert_eq!(report.pairs[0].phd2_block, 1);
        // RMS uses hypot, which can round differently across platforms.
        assert!((report.pairs[0].delta_arcsec.unwrap() - 0.5).abs() < 1e-12);
        assert!(report.pairs[1].delta_arcsec.unwrap().abs() < 1e-12);
        assert!((report.mean_delta_arcsec.unwrap() - 0.25).abs() < 1e-12);
        let mut p = plan();
        p.margin_arcsec = 0.24;
        assert_eq!(run(p, f.path()).unwrap().within_margin, Some(false));

        let mut p = plan();
        p.blocks.swap(1, 2);
        assert!(run(p, f.path()).is_err());
        let mut p = plan();
        p.blocks[2].session = 1;
        assert!(run(p, f.path()).is_err());
        let mut p = plan();
        p.blocks[2].session = 3;
        assert!(run(p, f.path()).is_err());
    }

    #[test]
    fn never_drop_partial_or_mismatched_blocks_from_an_average() {
        let f = fixture();
        let mut p = plan();
        p.min_samples = 3;
        let report = run(p, f.path()).unwrap();
        assert_eq!(report.within_margin, None);
        assert_eq!(report.mean_delta_arcsec, None);
        assert_eq!(report.blocks[1].samples, 2);
        assert_eq!(report.blocks[1].issues, ["Too few samples"]);
        let path = f.path().join("capture.txt");
        let text = fs::read_to_string(&path).unwrap();
        for (a, b) in [
            ("2.50", "2.51"),
            ("1000 ms", "500 ms"),
            ("1000 ms", "1000 s"),
            ("2.50", "unspecified"),
            ("psf-capture", "Other"),
            ("20:00:10", "20:00:03"),
        ] {
            fs::write(&path, text.replacen(a, b, 1)).unwrap();
            assert!(run(plan(), f.path()).is_err(), "{a} to {b}");
        }
        fs::write(
            &path,
            text.split("Guiding Ends at 2026-08-01 20:00:34")
                .next()
                .unwrap(),
        )
        .unwrap();
        let report = run(plan(), f.path()).unwrap();
        assert_eq!(report.within_margin, None);
        assert!(report.blocks[3].issues.contains(&"Missing end"));
        assert!(report.pairs[0].delta_arcsec.is_some());
        assert_eq!(report.pairs[1].delta_arcsec, None);
    }
}
