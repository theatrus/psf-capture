//! Fixed names keep event data out of file paths. Only a new file in
//! the operator-selected PHD2 directory can qualify as a full frame.

use super::{Image, Pixels, Record, Recording};
use anyhow::{Context, Result, bail, ensure};
use seiza_fits::{
    FitsImage, HeaderValue, ImagePart, ImageSamples, Pixels as Samples, WriteHeaderCard, sync_file,
    write_images_to,
};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use tempfile::NamedTempFile;

const MAX_SIZE: u64 = 70 * 1024 * 1024;
const MAX_PIXELS: usize = 32 * 1024 * 1024;

pub(super) fn directory(path: &Path) -> Result<PathBuf> {
    ensure!(path.is_dir(), "Choose the local PHD2 image folder");
    Ok(std::path::absolute(path)?)
}

pub(super) fn space(dir: &Path) -> Result<()> {
    ensure!(
        fs4::available_space(dir)? >= 2_000_000_000 + 2 * MAX_SIZE,
        "Free space for guide recording"
    );
    Ok(())
}

fn read(path: &Path, limit: u64) -> Result<Vec<u8>> {
    let info = path.symlink_metadata()?;
    ensure!(
        info.is_file() && info.len() <= limit,
        "Unexpected file type or size"
    );
    let mut data = Vec::new();
    std::fs::File::open(path)?
        .take(limit + 1)
        .read_to_end(&mut data)?;
    ensure!(data.len() as u64 == info.len(), "Recording file changed");
    Ok(data)
}

fn publish(path: PathBuf, data: &impl serde::Serialize) -> Result<()> {
    let mut staged = NamedTempFile::new_in(path.parent().context("Missing directory")?)?;
    serde_json::to_writer_pretty(&mut staged, data)?;
    staged.write_all(b"\n")?;
    sync_file(staged.as_file())?;
    staged.persist_noclobber(path)?;
    Ok(())
}

pub(super) fn start(dir: &Path, recording: &Recording) -> Result<()> {
    publish(dir.join("recording.json"), recording)
}
pub(super) fn open(dir: &Path) -> Result<Recording> {
    Ok(serde_json::from_slice(&read(
        &dir.join("recording.json"),
        65536,
    )?)?)
}
fn event(dir: &Path, index: usize) -> PathBuf {
    dir.join(format!("step-{index:04}.json"))
}
fn image(dir: &Path, index: usize) -> PathBuf {
    dir.join(format!("frame-{index:04}.fits"))
}

pub(super) fn commit(dir: &Path, record: &Record) -> Result<()> {
    publish(event(dir, record.index), record)
}

pub(super) fn load(dir: &Path, index: usize) -> Result<Record> {
    let record: Record = serde_json::from_slice(&read(&event(dir, index), 256 * 1024)?)?;
    ensure!(
        record.index == index && record.image.is_some() != record.missed.is_some(),
        "Invalid recording step {index}"
    );
    Ok(record)
}

fn digest(data: &[u8]) -> String {
    Sha256::digest(data)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

pub(super) fn save(dir: &Path, index: usize, frame: u32, pixels: Pixels) -> Result<Image> {
    let card = WriteHeaderCard::new;
    let mut headers = vec![
        card("IMAGETYP", HeaderValue::String("GUIDE".to_string())),
        card("PSFSTEP", HeaderValue::Integer(index as i64)),
        card("PHDFRAME", HeaderValue::Integer(frame.into())),
        card("PHDSTARX", HeaderValue::Float(pixels.star[0])),
        card("PHDSTARY", HeaderValue::Float(pixels.star[1])),
    ];
    if let Some([x, y]) = pixels.lock {
        headers.push(card("PHDLOCKX", HeaderValue::Float(x)));
        headers.push(card("PHDLOCKY", HeaderValue::Float(y)));
    }
    let mut staged = NamedTempFile::new_in(dir)?;
    write_images_to(
        staged.as_file_mut(),
        &[ImagePart {
            name: None,
            width: pixels.width,
            height: pixels.height,
            headers: &headers,
            samples: ImageSamples::U16 {
                samples: &pixels.data,
                planes: 1,
            },
        }],
    )?;
    sync_file(staged.as_file())?;
    let sha256 = digest(&read(staged.path(), MAX_SIZE)?);
    staged.persist_noclobber(image(dir, index))?;
    Ok(Image {
        frame,
        width: pixels.width,
        height: pixels.height,
        star: pixels.star,
        lock: pixels.lock,
        sha256,
    })
}

fn sensor(fits: FitsImage) -> Result<(usize, usize, Vec<u16>)> {
    let Samples::U16(data) = fits.pixels else {
        bail!("Expected unsigned 16-bit FITS")
    };
    ensure!(
        fits.planes == 1
            && !data.is_empty()
            && data.len() <= MAX_PIXELS
            && fits.width.checked_mul(fits.height) == Some(data.len()),
        "Invalid guide frame size"
    );
    Ok((fits.width, fits.height, data))
}

fn lock(fits: &FitsImage) -> Option<[f64; 2]> {
    Some([fits.header_f64("PHDLOCKX")?, fits.header_f64("PHDLOCKY")?])
}

pub(super) fn verify(dir: &Path, index: usize, expected: &Image) -> Result<Pixels> {
    let bytes = read(&image(dir, index), MAX_SIZE)?;
    ensure!(
        expected.sha256 == digest(&bytes),
        "Guide frame {index} changed"
    );
    let fits = FitsImage::from_bytes(&bytes)?;
    let star = [
        fits.header_f64("PHDSTARX").context("Missing star X")?,
        fits.header_f64("PHDSTARY").context("Missing star Y")?,
    ];
    let lock = lock(&fits);
    let same = |a: [f64; 2], b: [f64; 2]| a.into_iter().zip(b).all(|(x, y)| (x - y).abs() < 1e-6);
    ensure!(
        fits.width == expected.width
            && fits.height == expected.height
            && fits.header_f64("PSFSTEP") == Some(index as f64)
            && fits.header_f64("PHDFRAME") == Some(expected.frame.into())
            && same(star, expected.star)
            && match (lock, expected.lock) {
                (Some(a), Some(b)) => same(a, b),
                (None, None) => true,
                _ => false,
            },
        "Guide frame {index} does not match its reference"
    );
    let (width, height, data) = sensor(fits)?;
    Ok(Pixels {
        width,
        height,
        data,
        star,
        lock,
    })
}

/// PHD2 uses a temporary name. Windows may shorten its prefix.
pub(super) fn existing(dir: &Path) -> Result<HashSet<String>> {
    let mut names = HashSet::new();
    for entry in std::fs::read_dir(dir)? {
        let name = entry?.file_name().to_string_lossy().to_lowercase();
        if name.starts_with("sav") {
            names.insert(name);
        }
    }
    Ok(names)
}

pub(super) fn full(
    dir: &Path,
    before: &HashSet<String>,
    supplied: &Path,
    crop: Pixels,
) -> Result<Pixels> {
    let name = supplied
        .file_name()
        .and_then(|n| n.to_str())
        .context("Missing PHD2 file name")?;
    let lower = name.to_lowercase();
    let temporary =
        lower.starts_with("save_image_") || (lower.starts_with("sav") && lower.ends_with(".tmp"));
    ensure!(
        temporary
            && name
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
            && supplied.parent() == Some(dir)
            && !before.contains(&lower),
        "Expected a new PHD2 file in the selected folder"
    );
    // Never remove a path received from the event server.
    let bytes = read(&dir.join(name), MAX_SIZE)?;
    let fits = FitsImage::from_bytes(&bytes)?;
    let lock = lock(&fits);
    let (width, height, data) = sensor(fits)?;
    let [x, y] = locate(&data, width, height, &crop)?;
    let star = [crop.star[0] + x as f64, crop.star[1] + y as f64];
    Ok(Pixels {
        width,
        height,
        data,
        star,
        lock,
    })
}

/// A save can race the next exposure. A matched stamp must occur exactly
/// once, including all background pixels, before its centroid is trusted.
fn locate(data: &[u16], width: usize, height: usize, crop: &Pixels) -> Result<[usize; 2]> {
    ensure!(
        width >= crop.width && height >= crop.height,
        "Crop larger than guide frame"
    );
    let (anchor, peak) = crop
        .data
        .iter()
        .enumerate()
        .max_by_key(|(_, p)| *p)
        .context("Empty star crop")?;
    let mut found = None;
    let mut candidates = 0;
    for (i, _) in data.iter().enumerate().filter(|(_, p)| *p == peak) {
        let Some(x) = (i % width).checked_sub(anchor % crop.width) else {
            continue;
        };
        let Some(y) = (i / width).checked_sub(anchor / crop.width) else {
            continue;
        };
        if x + crop.width > width || y + crop.height > height {
            continue;
        }
        candidates += 1;
        ensure!(candidates <= 65536, "Too many candidate star positions");
        if crop
            .data
            .chunks_exact(crop.width)
            .enumerate()
            .all(|(j, row)| {
                let at = (j + y) * width + x;
                row == &data[at..at + crop.width]
            })
        {
            ensure!(found.is_none(), "Ambiguous star crop");
            found = Some([x, y]);
        }
    }
    found.context("The saved FITS does not contain this guide step")
}
