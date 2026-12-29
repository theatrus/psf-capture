//! Read only complete, journaled FITS files in this image folder.

use super::{Digest, Saved, Sha256, hex};
use capture_device::{Frame, Sensor, Shot};
use capture_types::ImageType;
use seiza_fits::{FitsImage, Pixels};
use std::path::{Component, Path};

pub(super) fn load(root: &Path, saved: &Saved, issued: u64) -> Result<Frame, String> {
    let file = Path::new(&saved.file);
    if !file
        .components()
        .all(|part| matches!(part, Component::Normal(_)))
        || !saved.file.ends_with(".fits")
    {
        return Err("Invalid capture file".into());
    }
    let root = root
        .canonicalize()
        .map_err(|_| "Image folder unavailable")?;
    let path = root
        .join(file)
        .canonicalize()
        .map_err(|_| "Capture file missing")?;
    if !path.starts_with(&root) || !path.is_file() {
        return Err("Capture file unavailable".into());
    }
    if path
        .metadata()
        .map_err(|_| "Capture file unavailable")?
        .len()
        != saved.bytes
    {
        return Err("Capture file changed".into());
    }
    let bytes = std::fs::read(path).map_err(|_| "Capture file unavailable")?;
    if hex(&Sha256::digest(&bytes)) != saved.sha256 {
        return Err("Capture file changed".into());
    }
    let fits = FitsImage::from_bytes(&bytes).map_err(|_| "Invalid capture file")?;
    drop(bytes);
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
    let sensor = Sensor {
        model: text("INSTRUME").unwrap_or_default().into(),
        gain: fits.header_f64("GAIN").map(|n| n as i64),
        offset: fits.header_f64("OFFSET").map(|n| n as i64),
        pixel_um: fits.header_f64("XPIXSZ"),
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
    let Pixels::U16(pixels) = fits.pixels else {
        return Err("Expected a 16-bit capture".into());
    };
    let mut frame = Frame::new(fits.width, fits.height, pixels, shot).map_err(|e| e.to_string())?;
    frame.summary.file = Some(saved.file.clone());
    frame.summary.capture_id = Some(issued);
    frame.summary.plan_capture_id = plan;
    frame.summary.guide_rms_arcsec = rms;
    frame.summary.mount_moved = moved;
    frame.summary.object = object;
    frame.summary.filter = filter;
    Ok(frame)
}
