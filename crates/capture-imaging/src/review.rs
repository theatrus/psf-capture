//! Read only complete, journaled FITS or XISF files in this image folder.

use super::{Saved, receipt_sha256};
use capture_device::{Frame, Sensor, Shot};
use capture_types::{DeviceId, FileProblem, FrameSummary, ImageFormat, ImageType};
use seiza_fits::{FitsImage, Pixels};
use std::path::{Component, Path};

pub(super) fn load(root: &Path, saved: &Saved, issued: u64) -> Result<Frame, String> {
    let format = ImageFormat::of_capture(&saved.file).ok_or("Invalid capture file")?;
    read(root, saved, issued, format)
}

/// Verify both names under the configured image folder. Never replace
/// another frame, even after an interrupted rename.
pub(super) fn recover(
    root: &Path,
    temporary: &str,
    saved: &Saved,
    issued: u64,
) -> Result<(), String> {
    let part = Path::new(temporary);
    let final_path = Path::new(&saved.file);
    let format = ImageFormat::of_capture(&saved.file).ok_or("Invalid staged capture path")?;
    if part.parent() != final_path.parent()
        || !part
            .file_name()
            .and_then(|v| v.to_str())
            .is_some_and(|n| n.starts_with(".saving-") && n.ends_with(".part"))
        || !final_path
            .components()
            .all(|p| matches!(p, Component::Normal(_)))
    {
        return Err("Invalid staged capture path".into());
    }
    let final_name = root.join(final_path);
    if !final_name.try_exists().map_err(|e| e.to_string())? {
        read(
            root,
            &Saved {
                file: temporary.into(),
                ..saved.clone()
            },
            issued,
            format,
        )?;
        let source = root.join(part);
        if source
            .symlink_metadata()
            .map_err(|e| e.to_string())?
            .file_type()
            .is_symlink()
        {
            return Err("Invalid staged file".into());
        }
        // A hard link publishes the original bytes without clobbering a
        // concurrent writer. Some shares do not support links.
        if std::fs::hard_link(&source, &final_name).is_err() {
            let folder = final_name.parent().ok_or("Missing parent folder")?;
            let mut copy = tempfile::NamedTempFile::new_in(folder).map_err(|e| e.to_string())?;
            let mut original = std::fs::File::open(&source).map_err(|e| e.to_string())?;
            std::io::copy(&mut original, &mut copy).map_err(|e| e.to_string())?;
            seiza_fits::sync_file(copy.as_file()).map_err(|e| e.to_string())?;
            copy.persist_noclobber(&final_name)
                .map_err(|e| e.to_string())?;
        }
        if let Some(folder) = final_name.parent() {
            super::sync_folder(folder);
        }
    }
    load(root, saved, issued)?;
    Ok(())
}

fn read(root: &Path, saved: &Saved, issued: u64, format: ImageFormat) -> Result<Frame, String> {
    let fits = checked(root, saved, format).map_err(|issue| match issue {
        FileProblem::Missing => "Capture file missing",
        FileProblem::Unavailable => "Capture file unavailable",
        FileProblem::Changed => "Capture file changed",
        _ => "Invalid capture file",
    })?;
    frame(fits, saved, issued)
}

fn checked(root: &Path, saved: &Saved, format: ImageFormat) -> Result<FitsImage, FileProblem> {
    use FileProblem::*;
    use std::io::Read;
    let file = Path::new(&saved.file);
    if !file
        .components()
        .all(|part| matches!(part, Component::Normal(_)))
    {
        return Err(Invalid);
    }
    let root = root.canonicalize().map_err(|_| Unavailable)?;
    let error = |e: std::io::Error| {
        if e.kind() == std::io::ErrorKind::NotFound {
            Missing
        } else {
            Unavailable
        }
    };
    let path = root.join(file).canonicalize().map_err(error)?;
    if !path.starts_with(&root) || !path.is_file() {
        return Err(Unavailable);
    }
    let file = std::fs::File::open(path).map_err(error)?;
    if file.metadata().map_err(error)?.len() != saved.bytes {
        return Err(Changed);
    }
    // Bound a concurrent replacement or growing file by the receipt.
    let mut bytes = Vec::new();
    file.take(saved.bytes.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(error)?;
    if bytes.len() as u64 != saved.bytes || receipt_sha256(&bytes) != saved.sha256 {
        return Err(Changed);
    }
    super::decode(&bytes, format).map_err(|_| Invalid)
}

pub(super) fn verify(
    root: &Path,
    saved: &Saved,
    issued: u64,
    camera: &DeviceId,
    expected: Option<&FrameSummary>,
) -> Result<Frame, FileProblem> {
    let format = ImageFormat::of_capture(&saved.file).ok_or(FileProblem::Invalid)?;
    let fits = checked(root, saved, format)?;
    if fits
        .header_str("CAMERAID")
        .is_some_and(|s| s.trim_end() != super::header::text(&camera.0).trim_end())
    {
        return Err(FileProblem::Mismatch);
    }
    let image = frame(fits, saved, issued).map_err(|_| FileProblem::Invalid)?;
    let actual = &image.summary;
    if let Some(want) = expected
        && (want.width != actual.width
            || want.height != actual.height
            || want.image_type != actual.image_type
            || (want.exposure_seconds - actual.exposure_seconds).abs() > 1e-6
            || want.started_at_ms != actual.started_at_ms
            || want.plan_capture_id != actual.plan_capture_id
            || want.panel_brightness.is_some() && want.panel_brightness != actual.panel_brightness
            || want.capture_id.is_some_and(|id| id != issued)
            || want.file.as_ref().is_some_and(|file| file != &saved.file))
    {
        return Err(FileProblem::Mismatch);
    }
    Ok(image)
}

fn frame(fits: FitsImage, saved: &Saved, issued: u64) -> Result<Frame, String> {
    let text = |key| fits.header_str(key).map(str::trim_end);
    let image_type = match text("IMAGETYP") {
        Some("LIGHT") => ImageType::Light,
        Some("DARK") => ImageType::Dark,
        Some("FLAT") => ImageType::Flat,
        Some("BIAS") => ImageType::Bias,
        Some("FOCUS") => ImageType::Focus,
        Some("GUIDE") => ImageType::Guide,
        _ => return Err("Unknown capture type".into()),
    };
    let bayer = ["RGGB", "BGGR", "GBRG", "GRBG"]
        .into_iter()
        .find(|p| text("BAYERPAT") == Some(*p));
    let bin = (fits.header_f64("XBINNING").unwrap_or(1.) as u32).max(1);
    let origin = |key| (fits.header_f64(key).unwrap_or(0.) as u32) / bin;
    let sensor = Sensor {
        readout: fits
            .header_f64("READMODE")
            .map(|mode| capture_types::Readout {
                bin,
                readout_mode: mode as i16,
                region: capture_types::Region {
                    x: origin("XORGSUBF"),
                    y: origin("YORGSUBF"),
                    width: fits.width as u32,
                    height: fits.height as u32,
                },
            }),
        model: text("INSTRUME").unwrap_or_default().into(),
        gain: fits.header_f64("GAIN").map(|n| n as i64),
        offset: fits.header_f64("OFFSET").map(|n| n as i64),
        pixel_um: fits.header_f64("XPIXSZ").map(|um| um / f64::from(bin)),
        bayer,
        temperature_c: fits.header_f64("CCD-TEMP"),
        target_c: fits.header_f64("SET-TEMP"),
    };
    let started_at_ms = text("DATE-OBS")
        .and_then(|s| chrono::NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M:%S%.f").ok())
        .map(|date| date.and_utc().timestamp_millis() as u64)
        .ok_or("Missing capture time")?;
    let shot = Shot {
        sequence: issued,
        seconds: fits.header_f64("EXPTIME").ok_or("Missing exposure time")?,
        started_at_ms,
        image_type,
        sensor,
    };
    let plan = text("PGCAPID").map(str::to_owned);
    let rms = fits.header_f64("PGGRMS");
    let moved = text("MOUNTMOV").is_some();
    let object = text("OBJECT").map(str::to_owned);
    let filter = text("FILTER").map(str::to_owned);
    let star_profile = text("PSFSTAR")
        .map(|name| capture_types::StarProfile::from_name(name).ok_or("Unknown star profile"))
        .transpose()?;
    let guide_lost = text("GUIDELOS").is_some();
    let panel_brightness = fits
        .header_f64("FLATLVL")
        .map(|level| {
            if image_type == ImageType::Flat
                && (0.0..=f64::from(u32::MAX)).contains(&level)
                && level.fract() == 0.
            {
                Ok(level as u32)
            } else {
                Err("Invalid panel brightness")
            }
        })
        .transpose()?;
    let flat = if image_type == ImageType::Flat
        && let Some(source) = text("FLATSRC")
    {
        let adu = |key| {
            fits.header_f64(key)
                .filter(|v| (0.0..=65535.).contains(v) && v.fract() == 0.)
                .map(|v| v as u16)
                .ok_or("Invalid flat signal")
        };
        Some(capture_types::FlatReading {
            source: match source {
                "Panel" => capture_types::FlatSource::Panel,
                "Twilight" => capture_types::FlatSource::Twilight,
                _ => return Err("Unknown flat source".into()),
            },
            target_adu: adu("FLATTGT")?,
            median_adu: adu("FLATMED")?,
            clipped_percent: fits
                .header_f64("FLATCLIP")
                .filter(|v| (0.0..=100.).contains(v))
                .ok_or("Invalid flat clipping")?,
            // Only accepted automatic flats reach the image folder.
            accepted: true,
            rotation: fits.header_f64("ROTMECH"),
        })
    } else {
        None
    };
    let Pixels::U16(pixels) = fits.pixels else {
        return Err("Expected a 16-bit capture".into());
    };
    let mut frame = Frame::new(fits.width, fits.height, pixels, shot).map_err(|e| e.to_string())?;
    frame.metadata.optics.star_profile = star_profile;
    frame.summary.file = Some(saved.file.clone());
    frame.summary.capture_id = Some(issued);
    frame.summary.plan_capture_id = plan;
    frame.summary.guide_rms_arcsec = rms;
    frame.summary.mount_moved = moved;
    frame.summary.guide_lost = guide_lost;
    frame.summary.panel_brightness = panel_brightness;
    frame.summary.flat = flat;
    frame.summary.object = object;
    frame.summary.filter = filter;
    Ok(frame)
}
