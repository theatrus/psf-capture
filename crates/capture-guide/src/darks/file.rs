//! A small, replaceable catalogue and immutable 16-bit Seiza FITS masters.
//! No paths from the index are used to open or remove files.
use super::Entry;
use capture_types::GuideDark;
use seiza_fits::{
    FitsImage, HeaderValue, ImagePart, ImageSamples, Pixels, WriteHeaderCard, sync_file,
    write_images_to,
};
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use tempfile::NamedTempFile;
use tomoshibi::{GuideFrame, darks::DarkFrame};

const INDEX: &str = "library.json";
const INDEX_LIMIT: u64 = 1024 * 1024;
pub(crate) const MAX_PIXELS: usize = 32 * 1024 * 1024;

pub fn digest(data: &[u8]) -> String {
    Sha256::digest(data)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}
fn file(dir: &Path, id: u64) -> PathBuf {
    dir.join(format!("dark-{id}.fits"))
}
fn io(error: impl std::fmt::Display) -> String {
    format!("Guide library: {error}")
}

pub fn open(dir: &Path) -> Result<Vec<Entry>, String> {
    let path = dir.join(INDEX);
    if !path.try_exists().map_err(io)? {
        return Ok(Vec::new());
    }
    let mut data = Vec::new();
    std::fs::File::open(&path)
        .map_err(io)?
        .take(INDEX_LIMIT + 1)
        .read_to_end(&mut data)
        .map_err(io)?;
    if data.len() as u64 > INDEX_LIMIT {
        return Err("Guide library index too large".into());
    }
    let mut entries: Vec<Entry> = serde_json::from_slice(&data).map_err(io)?;
    let mut ids = std::collections::BTreeSet::new();
    for entry in &mut entries {
        let id = entry.dark.id;
        if !ids.insert(id) {
            return Err("Duplicate guide dark ID".into());
        }
        entry.dark.problem = check(dir, entry).err();
    }
    Ok(entries)
}

pub fn index(dir: &Path, entries: &[Entry]) -> Result<(), String> {
    let data = serde_json::to_vec_pretty(entries).map_err(io)?;
    if data.len() as u64 > INDEX_LIMIT {
        return Err("Guide library full. Remove an old dark".into());
    }
    let mut pending = NamedTempFile::new_in(dir).map_err(io)?;
    pending.write_all(&data).map_err(io)?;
    sync_file(pending.as_file()).map_err(io)?;
    pending.persist(dir.join(INDEX)).map_err(io)?;
    Ok(())
}

pub fn save(dir: &Path, entry: &mut Entry, master: &DarkFrame) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(io)?;
    let d = &entry.dark;
    let card = WriteHeaderCard::new;
    let mut headers = vec![
        card("IMAGETYP", HeaderValue::String("MASTER DARK".into())),
        card(
            "EXPTIME",
            HeaderValue::Float(f64::from(d.exposure_ms) / 1000.),
        ),
        card("NCOMBINE", HeaderValue::Integer(i64::from(d.frames))),
        card("PGDARKID", HeaderValue::Integer(d.id as i64)),
        card("PGDARKKY", HeaderValue::String(entry.key.clone())),
        card("PGHOT", HeaderValue::Integer(i64::from(d.hot))),
        card("PGCOLD", HeaderValue::Integer(i64::from(d.cold))),
    ];
    if let Some(temp) = d.temperature_c {
        headers.push(card("CCD-TEMP", HeaderValue::Float(temp)));
    }
    if let Some(gain) = d.gain {
        headers.push(card("GAIN", HeaderValue::Integer(gain)));
    }
    if let Some(offset) = d.offset {
        headers.push(card("OFFSET", HeaderValue::Integer(offset)));
    }
    if let Some(readout) = d.settings {
        if let Some(bin) = readout.bin {
            for key in ["XBINNING", "YBINNING"] {
                headers.push(card(key, HeaderValue::Integer(i64::from(bin))));
            }
        }
        if let Some(mode) = readout.readout_mode {
            headers.push(card("READMODE", HeaderValue::Integer(i64::from(mode))));
        }
    }
    let part = ImagePart {
        name: None,
        width: master.width(),
        height: master.height(),
        headers: &headers,
        samples: ImageSamples::U16 {
            samples: master.frame().data(),
            planes: 1,
        },
    };
    let mut tmp = NamedTempFile::new_in(dir).map_err(io)?;
    write_images_to(tmp.as_file_mut(), &[part]).map_err(io)?;
    sync_file(tmp.as_file()).map_err(io)?;
    let data = std::fs::read(tmp.path()).map_err(io)?;
    entry.bytes = data.len() as u64;
    entry.digest = digest(&data);
    verify(&data, entry)?;
    tmp.persist_noclobber(file(dir, d.id)).map_err(io)?;
    Ok(())
}

fn check(dir: &Path, entry: &Entry) -> Result<(), String> {
    let GuideDark { width, height, .. } = entry.dark;
    let count = u64::from(width) * u64::from(height);
    if count == 0
        || count > MAX_PIXELS as u64
        || entry.bytes > count * 2 + 65536
        || entry.bytes < count * 2
    {
        return Err("Invalid guide dark size".into());
    }
    let info =
        std::fs::symlink_metadata(file(dir, entry.dark.id)).map_err(|_| "Guide dark missing")?;
    if !info.is_file() || info.len() != entry.bytes {
        return Err("Guide dark changed".into());
    }
    Ok(())
}

fn verify(data: &[u8], entry: &Entry) -> Result<DarkFrame, String> {
    let d = &entry.dark;
    if digest(data) != entry.digest {
        return Err("Guide dark changed".into());
    }
    let fits = FitsImage::from_bytes(data).map_err(|_| "Invalid guide dark FITS")?;
    if fits.width != d.width as usize
        || fits.height != d.height as usize
        || fits.header_str("IMAGETYP").map(str::trim_end) != Some("MASTER DARK")
        || fits.header_str("PGDARKKY").map(str::trim_end) != Some(entry.key.as_str())
        || fits.header_f64("PGDARKID") != Some(d.id as f64)
        || fits.header_f64("NCOMBINE") != Some(f64::from(d.frames))
        || fits
            .header_f64("EXPTIME")
            .map(|s| (s * 1000.).round() as u32)
            != Some(d.exposure_ms)
    {
        return Err("Guide dark header mismatch".into());
    }
    let Pixels::U16(data) = fits.pixels else {
        return Err("Expected a 16-bit guide dark".into());
    };
    let frame = GuideFrame::new(fits.width, fits.height, data).map_err(io)?;
    Ok(DarkFrame::new(frame, d.exposure_ms, d.frames))
}

pub fn load(dir: &Path, entry: &Entry) -> Result<DarkFrame, String> {
    check(dir, entry)?;
    let mut data = Vec::with_capacity(entry.bytes as usize);
    std::fs::File::open(file(dir, entry.dark.id))
        .map_err(io)?
        .take(entry.bytes + 1)
        .read_to_end(&mut data)
        .map_err(io)?;
    verify(&data, entry)
}

/// Discard affects only a file we wrote. An unrelated replacement is
/// left alone even if the operator removes the missing entry.
pub fn discard(dir: &Path, entry: &Entry) {
    if check(dir, entry).is_err() {
        return;
    }
    let file = file(dir, entry.dark.id);
    let mut data = Vec::new();
    if let Ok(input) = std::fs::File::open(&file)
        && input.take(entry.bytes + 1).read_to_end(&mut data).is_ok()
        && digest(&data) == entry.digest
        && let Err(error) = std::fs::remove_file(file)
    {
        tracing::warn!(%error,"could not remove discarded guide dark");
    }
}
