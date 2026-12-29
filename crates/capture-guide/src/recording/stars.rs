//! Check individual star measurements independently of the controller.

use super::{Image, MAX_FRAMES, Step, VERSION, files, step};
use anyhow::{Context, Result, ensure};
use serde::Serialize;
use std::path::Path;
use tomoshibi::{FindMode, GuideFrame, autofind::AutoFindParams, star::find_near};

#[derive(Serialize)]
pub struct Report {
    phd_version: String,
    requested: usize,
    tolerance_px: f64,
    matched: usize,
    different: usize,
    unavailable: usize,
    frames: Vec<Check>,
}

impl Report {
    pub fn matches(&self) -> bool {
        self.matched == self.requested
    }
}

#[derive(Serialize)]
struct Check {
    index: usize,
    frame: Option<u32>,
    reason: Option<String>,
    measurement: Option<Comparison>,
}

#[derive(Serialize)]
struct Comparison {
    reference: [f64; 2],
    measured: [f64; 2],
    centroid_error_px: f64,
    star_mass_delta: Option<f64>,
    snr_delta: Option<f64>,
    hfd_delta_px: Option<f64>,
    guide_offset_px: [f64; 2],
    /// Only a full image with a known lock position can give these.
    measured_offset_px: Option<[f64; 2]>,
    offset_error_px: Option<f64>,
    saturated: bool,
    phd_error: i32,
}

/// Report every unverified, missing and mismatched measurement. Only
/// compare positions where the protocol supplies a reference.
pub fn replay(folder: &Path, tolerance: f64) -> Result<Report> {
    ensure!(
        tolerance.is_finite() && tolerance >= 0.,
        "Use a non-negative position tolerance"
    );
    let capture = files::open(folder).context("Read the guide recording")?;
    ensure!(
        capture.version == VERSION && (1..=MAX_FRAMES).contains(&capture.requested),
        "Unknown guide recording format"
    );
    let mut report = Report {
        phd_version: capture.phd_version,
        requested: capture.requested,
        tolerance_px: tolerance,
        matched: 0,
        different: 0,
        unavailable: 0,
        frames: Vec::new(),
    };
    for index in 1..=capture.requested {
        let mut item = Check {
            index,
            frame: None,
            reason: None,
            measurement: None,
        };
        let check = (|| {
            let record = files::load(folder, index).context("No readable guide record")?;
            let event = step(&record.event)?;
            item.frame = Some(event.frame);
            let image = record.image.context(
                record
                    .missed
                    .unwrap_or_else(|| "Missing guide image".into()),
            )?;
            ensure!(
                event.frame == image.frame,
                "GuideStep and image numbers differ"
            );
            compare(folder, index, image, event)
        })();
        match check {
            Err(error) => {
                item.reason = Some(error.to_string());
                report.unavailable += 1;
            }
            Ok(measurement) => {
                if measurement.centroid_error_px <= tolerance {
                    report.matched += 1;
                } else {
                    report.different += 1;
                }
                item.measurement = Some(measurement);
            }
        }
        report.frames.push(item);
    }
    Ok(report)
}

fn compare(folder: &Path, index: usize, image: Image, event: Step) -> Result<Comparison> {
    let pixels = files::verify(folder, index, &image)?;
    let [x, y] = pixels.star;
    ensure!(
        x >= 0. && y >= 0. && x < pixels.width as f64 && y < pixels.height as f64,
        "Star outside image"
    );
    let frame = GuideFrame::new(pixels.width, pixels.height, pixels.data)
        .map_err(|_| anyhow::anyhow!("Invalid guide image"))?;
    // Seed only with the nearest pixel. Tomoshibi has to estimate the
    // subpixel centroid and can reject the star or select a different one.
    let limits = AutoFindParams::default();
    let star = find_near(
        &frame,
        limits.search_region,
        x.round(),
        y.round(),
        FindMode::Centroid,
        limits.min_hfd,
        limits.max_hfd,
        0,
    );
    ensure!(
        star.was_found()
            && [star.x, star.y, star.mass, star.snr, star.hfd]
                .into_iter()
                .all(f64::is_finite),
        "Tomoshibi found no usable star"
    );
    let offset = pixels.lock.map(|[a, b]| [star.x - a, star.y - b]);
    Ok(Comparison {
        reference: [x, y],
        measured: [star.x, star.y],
        centroid_error_px: (star.x - x).hypot(star.y - y),
        star_mass_delta: event.star_mass.map(|v| star.mass - v),
        snr_delta: event.snr.map(|v| star.snr - v),
        hfd_delta_px: event.hfd.map(|v| star.hfd - v),
        guide_offset_px: [event.dx, event.dy],
        measured_offset_px: offset,
        offset_error_px: offset.map(|[dx, dy]| (event.dx - dx).hypot(event.dy - dy)),
        saturated: crate::Inspection::saturated(&star),
        phd_error: event.error_code,
    })
}
