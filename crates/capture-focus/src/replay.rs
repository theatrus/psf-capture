//! Offline, read-only replay. This module takes paths and tolerances, never
//! a Rig or a device handle. Compare the pixels, not the saved detections.
use super::{
    AutofocusStage, FocusPoint, LEAST_R_SQUARED, LeftOut, MOST_POINTS, Purpose, Report, WORSE,
    fit_points, report, surface, usable,
};
use capture_types::{FrameHfr, OffsetWork};
use seiza_fits::Pixels;
use serde::{Deserialize, Serialize};
use std::io::Read;
use std::path::{Component, Path};

/// A compact format for sweeps from other applications. Each position
/// needs an individual measured frame, including failed measurements.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Reference {
    version: u32,
    source: String,
    #[serde(default)]
    star_profile: capture_types::StarProfile,
    seconds: f64,
    step: i32,
    side: usize,
    expected: Outcome,
    frames: Vec<Sample>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
#[serde(tag = "result", rename_all = "snake_case", deny_unknown_fields)]
pub enum Outcome {
    Focused { position: f64, hfr: f64 },
    Rejected { reason: Option<Rejection> },
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Rejection {
    TooFewPoints,
    NoFit,
    Uneven,
    Outside,
    MissingStars,
    Worse,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Sample {
    file: String,
    /// The original receipt when one is available.
    receipt: Option<report::Receipt>,
    #[serde(skip)]
    size: Option<(usize, usize)>,
    purpose: Purpose,
    position: i32,
    temperature_c: Option<f64>,
    /// Null expects too few usable stars.
    #[serde(deserialize_with = "Option::deserialize")]
    hfr: Option<f64>,
    /// A reference from another fitter can omit outlier classifications.
    left_out: Option<LeftOut>,
    #[serde(skip)]
    check_selection: bool,
}

#[derive(Debug, Serialize)]
pub struct Comparison {
    pub sweeps: Vec<SweepResult>,
}

impl Comparison {
    pub fn matches(&self) -> bool {
        !self.sweeps.is_empty() && self.sweeps.iter().all(|s| s.differences.is_empty())
    }
}

#[derive(Debug, Serialize)]
pub struct SweepResult {
    pub source: String,
    pub star_profile: capture_types::StarProfile,
    pub seconds: f64,
    pub expected: Outcome,
    pub measured: Outcome,
    pub differences: Vec<String>,
    pub receipts_verified: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub surface: Option<surface::Surface>,
    pub frames: Vec<Measurement>,
}

#[derive(Debug, Serialize)]
pub struct Measurement {
    file: String,
    pub receipt_verified: bool,
    position: i32,
    purpose: Purpose,
    temperature_c: Option<f64>,
    reference_hfr: Option<f64>,
    hfr: Option<FrameHfr>,
    left_out: Option<LeftOut>,
    /// Best focus after adding this point, before check frames.
    fit_position: Option<f64>,
}

impl Reference {
    fn from_report(saved: Report) -> Result<Vec<Self>, String> {
        if saved.version != report::VERSION {
            return Err(format!("Unsupported run version {}", saved.version));
        }
        let star_profile = saved
            .measurement
            .as_ref()
            .map(|m| m.star_profile)
            .unwrap_or_default();
        if saved
            .frames
            .iter()
            .filter_map(|f| f.stats.as_ref())
            .any(|stats| stats.star_profile != star_profile)
        {
            return Err("Star profile differs within the report".into());
        }
        for item in &saved.frames {
            if let Some(summary) = &item.frame
                && (summary.sequence != item.sequence
                    || summary
                        .file
                        .as_ref()
                        .is_some_and(|name| Some(name) != item.file.as_ref())
                    || summary.image_type != capture_types::ImageType::Focus)
            {
                return Err(format!("Frame {} differs from its report", item.sequence));
            }
        }
        if saved.run.backlash.is_some() {
            return Self::from_backlash(saved, star_profile);
        }
        let run = saved.run;
        let mut sweeps: Vec<Self> = Vec::new();
        for frame in saved.frames {
            if frame.purpose == Purpose::Start {
                sweeps.push(Self {
                    version: 1,
                    source: saved.software.clone(),
                    star_profile,
                    seconds: run.request.seconds,
                    step: i32::try_from(run.request.step).map_err(|_| "Invalid step")?,
                    side: run.request.side as usize,
                    expected: Outcome::Rejected { reason: None },
                    frames: Vec::new(),
                });
            }
            let sweep = sweeps.last_mut().ok_or("Missing initial exposure")?;
            let file = frame
                .file
                .ok_or_else(|| format!("Frame {} was never saved", frame.sequence))?;
            let stats = frame
                .stats
                .ok_or_else(|| format!("No reference measurements for {file}"))?;
            let hfr = usable(stats.hfr).ok().map(|h| h.median);
            if frame.purpose == Purpose::Check
                && let Some(hfr) = hfr
            {
                sweep.expected = Outcome::Focused {
                    position: f64::from(frame.position),
                    hfr,
                };
            }
            sweep.frames.push(Sample {
                file,
                receipt: frame.receipt,
                size: frame.frame.map(|f| (f.width as usize, f.height as usize)),
                purpose: frame.purpose,
                position: frame.position,
                temperature_c: frame.temperature_c,
                hfr,
                left_out: None,
                check_selection: false,
            });
        }
        let last = sweeps.last_mut().ok_or("Empty recording")?;
        let mut points = run.points.iter();
        for frame in last
            .frames
            .iter_mut()
            .filter(|f| f.purpose == Purpose::Point)
        {
            let point = points.next().ok_or("Missing reference point")?;
            if point.position != frame.position {
                return Err(format!(
                    "Position disagrees with reference for {}",
                    frame.file
                ));
            }
            frame.left_out = point.left_out;
            frame.check_selection = true;
        }
        if points.next().is_some() {
            return Err("Missing point exposure".into());
        }
        match run.stage {
            AutofocusStage::Focused { position, hfr } => {
                // The final motor position can include a filter shift.
                let position = match run.offset {
                    Some(OffsetWork::Apply {
                        reference_position: Some(p),
                        ..
                    }) => p,
                    _ => position,
                };
                last.expected = Outcome::Focused {
                    position: f64::from(position),
                    hfr,
                };
            }
            AutofocusStage::Failed { .. } => last.expected = Outcome::Rejected { reason: None },
            AutofocusStage::Measured { .. } => (),
            _ => return Err("Interrupted or unfinished focus run".into()),
        }
        Ok(sweeps)
    }

    // Calibration has no separate Start or Check exposure. Its saved
    // direction changes delimit independent fits at repeated positions.
    fn from_backlash(
        saved: Report,
        star_profile: capture_types::StarProfile,
    ) -> Result<Vec<Self>, String> {
        let run = saved.run;
        let b = run.backlash.ok_or("Missing backlash report")?;
        if !matches!(run.stage, AutofocusStage::Calibrated {})
            || !(2..=3).contains(&b.pairs)
            || b.sweeps.len() != b.pairs as usize * 2
        {
            return Err("Incomplete backlash survey".into());
        }
        let mut frames = saved.frames.into_iter();
        let mut sweeps = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for (i, leg) in b.sweeps.into_iter().enumerate() {
            let direction = if i % 2 == 0 { 1 } else { -1 };
            if !(3..=10).contains(&run.request.side)
                || leg.points.len() != 2 * run.request.side as usize + 1
                || leg.direction.sign() != direction
            {
                return Err("Invalid backlash sweep".into());
            }
            let c = leg.curve.ok_or("Missing reference curve")?;
            let mut sweep = Self {
                version: 1,
                star_profile,
                source: format!(
                    "{} · pair {} · {:?}",
                    saved.software,
                    i / 2 + 1,
                    leg.direction
                ),
                seconds: run.request.seconds,
                step: i32::try_from(run.request.step).map_err(|_| "Invalid step")?,
                side: run.request.side as usize,
                expected: Outcome::Focused {
                    position: c.position,
                    hfr: c.hfr,
                },
                frames: Vec::new(),
            };
            for (index, point) in leg.points.into_iter().enumerate() {
                let frame = frames.next().ok_or("Missing survey exposure")?;
                let file = frame.file.ok_or("Survey frame was never saved")?;
                let expected = i64::from(run.start_position)
                    + (index as i64 - sweep.side as i64)
                        * i64::from(direction)
                        * i64::from(sweep.step);
                if frame.purpose != Purpose::Point
                    || frame.position != point.position
                    || i64::from(point.position) != expected
                    || !seen.insert(file.clone())
                {
                    return Err(format!("Wrong survey frame at {expected}"));
                }
                sweep.frames.push(Sample {
                    file,
                    receipt: frame.receipt,
                    size: frame.frame.map(|f| (f.width as usize, f.height as usize)),
                    purpose: Purpose::Point,
                    position: point.position,
                    temperature_c: frame.temperature_c,
                    hfr: point.hfr.map(|h| h.median),
                    left_out: point.left_out,
                    check_selection: true,
                });
            }
            sweeps.push(sweep);
        }
        if frames.next().is_some() {
            return Err("Extra survey exposure".into());
        }
        Ok(sweeps)
    }

    fn check(&self) -> Result<(), String> {
        if self.version != 1
            || self.source.trim().is_empty()
            || !(3..=10).contains(&self.side)
            || self.step < 1
            || self.seconds <= 0.0
            || self.frames.len() > MOST_POINTS + 4
            || !self.frames.iter().any(|f| f.purpose == Purpose::Point)
        {
            return Err("Invalid focus sweep or unsupported reference version".into());
        }
        if let Outcome::Focused { position, hfr } = self.expected
            && (position < 0. || hfr <= 0.)
        {
            return Err("Invalid reference minimum".into());
        }
        for (i, f) in self.frames.iter().enumerate() {
            if f.position < 0
                || f.hfr.is_some_and(|v| v <= 0.)
                || (f.purpose == Purpose::Start && i != 0)
                || self.frames[..i].iter().any(|p| p.file == f.file)
            {
                return Err(format!("Invalid reference frame {}", f.file));
            }
        }
        Ok(())
    }
}

fn read(path: &Path, limit: u64) -> Result<Vec<u8>, String> {
    let file = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let meta = file.metadata().map_err(|e| e.to_string())?;
    if !meta.is_file() || meta.len() > limit {
        return Err(format!("Invalid file or size for {}", path.display()));
    }
    let mut data = Vec::with_capacity(meta.len() as usize);
    file.take(limit + 1)
        .read_to_end(&mut data)
        .map_err(|e| e.to_string())?;
    if data.len() as u64 > limit {
        return Err("File exceeds limit".into());
    }
    Ok(data)
}

#[derive(Default)]
struct SweepImages {
    size: Option<(usize, usize)>,
    point_setup: Option<Setup>,
}

#[derive(PartialEq)]
struct Setup {
    camera: Option<String>,
    filter: Option<String>,
    bayer: Option<String>,
    readout: [Option<f64>; 4],
}

fn measure(
    folder: &Path,
    frame: &Sample,
    seconds: f64,
    star_profile: capture_types::StarProfile,
    images: &mut SweepImages,
) -> Result<capture_types::FrameStats, String> {
    let mut parts = Path::new(&frame.file).components();
    if !matches!(parts.next(), Some(Component::Normal(_)))
        || parts.next().is_some()
        || frame.file.contains(['/', '\\', ':'])
    {
        return Err("Use a FITS or XISF file beside the report".into());
    }
    let path = folder.join(&frame.file);
    if !path
        .symlink_metadata()
        .map_err(|e| e.to_string())?
        .is_file()
    {
        return Err("Expected a regular file".into());
    }
    let format = if path
        .extension()
        .is_some_and(|s| s.eq_ignore_ascii_case("xisf"))
    {
        capture_types::ImageFormat::Xisf
    } else {
        capture_types::ImageFormat::Fits
    };
    let limit = 512 * 1024 * 1024;
    if let Some(receipt) = &frame.receipt
        && (receipt.bytes == 0
            || receipt.bytes > limit
            || receipt.sha256.len() != 64
            || !receipt.sha256.bytes().all(|byte| byte.is_ascii_hexdigit()))
    {
        return Err("Invalid frame receipt".into());
    }
    let bytes = read(&path, limit)?;
    if let Some(receipt) = &frame.receipt
        && (bytes.len() as u64 != receipt.bytes
            || !capture_imaging::receipt_sha256(&bytes).eq_ignore_ascii_case(&receipt.sha256))
    {
        return Err("Frame differs from receipt".into());
    }
    let image = capture_imaging::decode(&bytes, format)?;
    drop(bytes);
    let dimensions = (image.width, image.height);
    if frame.size.is_some_and(|expected| expected != dimensions)
        || *images.size.get_or_insert(dimensions) != dimensions
    {
        return Err("Frame dimensions differ".into());
    }
    if frame.purpose == Purpose::Point {
        let text = |key| image.header_str(key).map(|s| s.trim_end().to_owned());
        let setup = Setup {
            camera: text("CAMERAID"),
            filter: text("FILTER"),
            bayer: text("BAYERPAT"),
            readout: ["XBINNING", "YBINNING", "XORGSUBF", "YORGSUBF"]
                .map(|key| image.header_f64(key)),
        };
        if images
            .point_setup
            .as_ref()
            .is_some_and(|previous| previous != &setup)
        {
            return Err("Camera, filter or readout changed in one sweep".into());
        }
        images.point_setup = Some(setup);
    }
    if let Some(profile) = image.header_str("PSFSTAR")
        && profile.trim() != star_profile.as_str()
    {
        return Err(format!(
            "Expected star profile {}, found {profile}",
            star_profile.as_str()
        ));
    }
    let exposure = image.header_f64("EXPTIME").ok_or("Missing EXPTIME")?;
    if !exposure.is_finite() || (exposure - seconds).abs() > seconds * 1e-5 + 1e-8 {
        return Err(format!("Expected {seconds} s, found {exposure} s"));
    }
    if let Some(position) = image.header_f64("FOCPOS")
        && position != f64::from(frame.position)
    {
        return Err(format!(
            "Expected position {}, found {position}",
            frame.position
        ));
    }
    let bayer = image.header_str("BAYERPAT").map(str::trim);
    let Pixels::U16(ref pixels) = image.pixels else {
        return Err("Expected 16-bit FITS or XISF".into());
    };
    capture_device::frame::measure_with_profile(
        image.width,
        image.height,
        pixels,
        bayer,
        true,
        star_profile,
    )
}

fn outcome(
    points: &[FocusPoint],
    curve: Option<&focus_curve::Curve>,
    start: Option<f64>,
    check: Option<Option<f64>>,
) -> Outcome {
    let reject = |why| Outcome::Rejected { reason: Some(why) };
    let Some(curve) = curve else {
        return reject(if points.iter().filter(|p| p.hfr.is_some()).count() < 5 {
            Rejection::TooFewPoints
        } else {
            Rejection::NoFit
        });
    };
    let fit = &curve.fit;
    if fit.r_squared < LEAST_R_SQUARED {
        return reject(Rejection::Uneven);
    }
    let position = fit.position.round();
    let mut used = points
        .iter()
        .filter(|p| p.hfr.is_some())
        .map(|p| f64::from(p.position));
    if !used.clone().any(|x| x <= position) || !used.any(|x| x >= position) {
        return reject(Rejection::Outside);
    }
    let Some(hfr) = check.unwrap_or(Some(fit.hfr)) else {
        return reject(Rejection::MissingStars);
    };
    if start.is_some_and(|v| hfr > WORSE * v) {
        return reject(Rejection::Worse);
    }
    Outcome::Focused {
        position: fit.position,
        hfr,
    }
}

fn compare(
    sweep: Reference,
    folder: &Path,
    steps: f64,
    tolerance: f64,
    field: bool,
) -> Result<SweepResult, String> {
    sweep.check()?;
    let mut differences = Vec::new();
    let mut frames = Vec::new();
    let mut points = Vec::new();
    let mut start = None;
    let mut check = None;
    let mut curve = None;
    let mut images = SweepImages::default();
    let mut exposures = Vec::new();
    for frame in &sweep.frames {
        let stats = measure(
            folder,
            frame,
            sweep.seconds,
            sweep.star_profile,
            &mut images,
        )
        .map_err(|e| format!("{}: {e}", frame.file))?;
        if field && frame.purpose == Purpose::Point {
            exposures.push(surface::Exposure {
                position: frame.position,
                stars: stats.stars,
            });
        }
        let measured = usable(stats.hfr).ok();
        let value = measured.map(|h| h.median);
        let same = match (frame.hfr, value) {
            (Some(a), Some(b)) => (a - b).abs() <= tolerance,
            (None, None) => true,
            _ => false,
        };
        if !same {
            differences.push(format!("{}: HFR differs", frame.file));
        }
        let mut fit_position = None;
        match frame.purpose {
            Purpose::Start => start = value,
            Purpose::Check => check = Some(value),
            Purpose::Point => {
                check = None;
                points.push(FocusPoint {
                    position: frame.position,
                    hfr: measured,
                    problem: None,
                    left_out: None,
                });
                curve = fit_points(&mut points, sweep.side, sweep.step);
                fit_position = curve.as_ref().map(|c| c.fit.position);
            }
        }
        frames.push(Measurement {
            file: frame.file.clone(),
            receipt_verified: frame.receipt.is_some(),
            position: frame.position,
            purpose: frame.purpose,
            temperature_c: frame.temperature_c,
            reference_hfr: frame.hfr,
            hfr: measured,
            left_out: None,
            fit_position,
        });
    }
    let measured = outcome(&points, curve.as_ref(), start, check);
    for ((m, r), p) in frames
        .iter_mut()
        .zip(&sweep.frames)
        .filter(|(_, f)| f.purpose == Purpose::Point)
        .zip(points)
    {
        m.left_out = p.left_out;
        if (r.check_selection || r.left_out.is_some()) && m.left_out != r.left_out {
            differences.push(format!("{}: selection differs", r.file));
        }
    }
    match (sweep.expected, measured) {
        (
            Outcome::Focused {
                position: a,
                hfr: x,
            },
            Outcome::Focused {
                position: b,
                hfr: y,
            },
        ) => {
            if (a - b).abs() > steps {
                differences.push(format!("Best position differs by {:.3} steps", b - a));
            }
            if (x - y).abs() > tolerance {
                differences.push(format!("Best HFR differs by {:.3} px", y - x));
            }
        }
        (Outcome::Rejected { reason: a }, Outcome::Rejected { reason: b })
            if a.is_none() || a == b => {}
        _ => differences.push("Focus outcome differs".into()),
    }
    let surface = if field {
        Some(surface::Surface::inspect(
            exposures,
            images.size.ok_or("No frame size")?,
            sweep.side,
            sweep.step,
            matches!(measured, Outcome::Focused { .. }),
        ))
    } else {
        None
    };
    Ok(SweepResult {
        surface,
        source: sweep.source,
        star_profile: sweep.star_profile,
        seconds: sweep.seconds,
        expected: sweep.expected,
        measured,
        differences,
        receipts_verified: frames.iter().filter(|f| f.receipt_verified).count(),
        frames,
    })
}

/// Accept a run folder, run.json or an external reference manifest. Files
/// are decoded one at a time. Missing inputs are errors, never rejections.
pub fn replay(path: &Path, steps: f64, hfr: f64) -> Result<Comparison, String> {
    run(path, steps, hfr, false)
}

/// Remeasure the same sweep and report independently fitted star minima.
pub fn replay_with_field(path: &Path, steps: f64, hfr: f64) -> Result<Comparison, String> {
    run(path, steps, hfr, true)
}

fn run(path: &Path, steps: f64, hfr: f64, field: bool) -> Result<Comparison, String> {
    if !steps.is_finite() || !hfr.is_finite() || steps < 0.0 || hfr < 0.0 {
        return Err("Use finite, non-negative tolerances".into());
    }
    let path = if path.is_dir() {
        path.join(report::FILE)
    } else {
        path.to_owned()
    };
    let folder = path.parent().ok_or("Missing report directory")?;
    let contents = read(&path, 32 * 1024 * 1024)?;
    let json: serde_json::Value = serde_json::from_slice(&contents).map_err(|e| e.to_string())?;
    let references = if json.get("run").is_some() {
        Reference::from_report(serde_json::from_value(json).map_err(|e| e.to_string())?)?
    } else {
        vec![serde_json::from_value(json).map_err(|e| e.to_string())?]
    };
    let sweeps = references
        .into_iter()
        .map(|r| compare(r, folder, steps, hfr, field))
        .collect::<Result<_, _>>()?;
    Ok(Comparison { sweeps })
}

// The real Hocus Focus report in the curve crate is a position/HFR
// reference only. It has no source frames. Do not claim detector parity.
#[test]
fn compare_the_recorded_hocus_focus_fit() {
    let bank: Vec<serde_json::Value> =
        serde_json::from_str(include_str!("../../focus-curve/tests/hocus-focus.json")).unwrap();
    let report = bank.iter().find(|v| v["name"] == "report").unwrap();
    let mut points: Vec<_> = report["points"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| FocusPoint {
            position: p[0].as_i64().unwrap() as i32,
            hfr: Some(FrameHfr {
                median: p[1].as_f64().unwrap(),
                spread: p[2].as_f64().unwrap(),
                stars: 0, // unknown, only the measured HFR and spread enter the fit
            }),
            problem: None,
            left_out: None,
        })
        .collect();
    let fit = fit_points(&mut points, 4, report["step"].as_i64().unwrap() as i32);
    let Outcome::Focused { position, hfr } = outcome(&points, fit.as_ref(), None, None) else {
        panic!("reference rejected")
    };
    assert!(
        (position - report["best"]["x"].as_f64().unwrap()).abs() < 0.01,
        "{position}"
    );
    assert!(
        (hfr - report["best"]["y"].as_f64().unwrap()).abs() < 0.001,
        "{hfr}"
    );
}
