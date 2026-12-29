//! The image folder. Seiza writes each frame and its headers as FITS or XISF.
//!
//! A file is written under a temporary name in its own folder, flushed to
//! the disk, and only then given its name. So a file with a frame's name
//! is whole, whatever happened to the daemon or the power, and no file is
//! ever replaced.
//!
//! [`worker`] measures and solves frames in a process of its own. Separate
//! workers render [`preview`] overviews and native tiles on demand.

mod header;
pub mod preview;
mod review;
pub mod sky;
pub mod solver;
pub mod stack;
pub mod worker;

use capture_device::images::{Exposure, Images, Saved, Stage};
use capture_types::{DeviceId, ImageFormat, ImageType};
use chrono::{Local, NaiveDateTime, TimeDelta};
use seiza_fits::{ImagePart, ImageSamples, long_path, sync_file, write_images_to};
use sha2::{Digest, Sha256};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};

/// How much of the disk is kept free, in bytes, unless told otherwise.
pub const DEFAULT_FLOOR: u64 = 2 * GB;
pub const GB: u64 = 1_000_000_000;

/// How many files may want the same name before something is wrong.
const SAME_NAME: u32 = 1000;

#[derive(Debug, thiserror::Error)]
pub enum SaveError {
    #[error("{path}: {error}")]
    Io {
        path: PathBuf,
        error: std::io::Error,
    },
    #[error("The journal could not prepare the file: {0}")]
    Journal(String),
    #[error("the file could not be written: {0}")]
    Fits(#[from] seiza_fits::FitsError),
    #[error("XISF write failed. {0}")]
    Xisf(#[from] seiza_xisf::XisfError),
}

fn at(path: &Path) -> impl FnOnce(std::io::Error) -> SaveError {
    let path = path.to_owned();
    move |error| SaveError::Io { path, error }
}

/// Decode a single camera image from bytes already read and checked by
/// the caller. Seiza keeps integer camera samples in their original ADUs.
/// Using the memory reader excludes references to other files.
pub fn decode(bytes: &[u8], format: ImageFormat) -> Result<seiza_fits::FitsImage, String> {
    match format {
        ImageFormat::Fits => seiza_fits::FitsImage::from_bytes(bytes).map_err(|e| e.to_string()),
        ImageFormat::Xisf => seiza_xisf::read_image_from_bytes(bytes, 0)
            .map(|r| r.image)
            .map_err(|e| e.to_string()),
    }
}

/// A folder that frames are saved in.
#[derive(Clone)]
pub struct ImageFolder {
    folder: PathBuf,
    format: ImageFormat,
    floor: u64,
}

impl ImageFolder {
    /// Opens `folder`, and makes it if there is none. No exposure starts
    /// while its disk has less than `floor` bytes free.
    pub fn open(folder: impl Into<PathBuf>, floor: u64) -> Result<Self, SaveError> {
        let folder = std::path::absolute(folder.into()).map_err(at(Path::new("")))?;
        std::fs::create_dir_all(&folder).map_err(at(&folder))?;
        Ok(Self {
            folder,
            floor,
            format: ImageFormat::Fits,
        })
    }

    /// A new rig gets its own immutable preference. History and recovery
    /// still use the format recorded for each individual frame.
    pub fn with_format(mut self, format: ImageFormat) -> Self {
        self.format = format;
        self
    }

    pub fn folder(&self) -> &Path {
        &self.folder
    }

    fn write(&self, exposure: &Exposure, stage: &mut Stage<'_>) -> Result<Saved, SaveError> {
        let started = header::started(exposure).with_timezone(&Local);
        let started = started.naive_local();
        let folder = match exposure.folder {
            Some(folder) => folder.to_owned(),
            None => night_folder(exposure.frame.summary.image_type, started),
        };
        let stem = name(exposure, started);
        let frame = exposure.frame;
        let headers = header::cards(exposure);
        let image = ImagePart {
            name: None,
            width: frame.width,
            height: frame.height,
            samples: ImageSamples::U16 {
                samples: &frame.pixels,
                planes: 1,
            },
            headers: &headers,
        };
        let format = if frame.metadata.plan_capture_id.is_some()
            || frame.metadata.calibration_id.is_some()
        {
            ImageFormat::Fits
        } else {
            self.format
        };
        self.place(&folder, &stem, format.extension(), stage, |out| {
            match format {
                ImageFormat::Fits => write_images_to(out, &[image])?,
                ImageFormat::Xisf => {
                    seiza_xisf::write_images_to(out, &[image], &Default::default())?
                }
            }
            Ok(())
        })
    }

    /// Has `write` fill a file, and names it once it is whole and on the
    /// disk.
    fn place(
        &self,
        inside: &str,
        stem: &str,
        extension: &str,
        stage: &mut Stage<'_>,
        write: impl FnOnce(&mut dyn Write) -> Result<(), SaveError>,
    ) -> Result<Saved, SaveError> {
        let folder = self.folder.join(inside);
        std::fs::create_dir_all(&folder).map_err(at(&folder))?;
        // the longest name it may be given, as Windows limits a path
        let longest = folder.join(format!("{stem}_{SAME_NAME}.{extension}"));
        let longest = long_path(&longest);
        let folder = longest.parent().unwrap_or(&folder);
        let mut file = tempfile::Builder::new()
            .prefix(".saving-")
            .suffix(".part")
            .tempfile_in(folder)
            .map_err(at(folder))?;
        let temp = file
            .path()
            .file_name()
            .expect("temporary name")
            .to_string_lossy();
        let temporary = format!("{inside}/{temp}");
        stage(&temporary, None).map_err(SaveError::Journal)?;
        let (bytes, sha256) = {
            let mut out = Hashed::new(BufWriter::with_capacity(1 << 20, file.as_file_mut()));
            write(&mut out)?;
            out.flush().map_err(at(folder))?;
            (out.bytes, hex(&out.sha256.finalize()))
        };
        sync_file(file.as_file()).map_err(at(folder))?;

        for copy in 1..=SAME_NAME {
            let name = match copy {
                1 => format!("{stem}.{extension}"),
                _ => format!("{stem}_{copy}.{extension}"),
            };
            let path = folder.join(&name);
            if path.try_exists().map_err(at(&path))? {
                continue;
            }
            let saved = Saved {
                file: format!("{inside}/{name}"),
                bytes,
                sha256: sha256.clone(),
            };
            // A power failure after this point leaves a verified part or a
            // complete final file. Preserve both if publication is uncertain.
            sync_folder(folder);
            stage(&temporary, Some(&saved)).map_err(SaveError::Journal)?;
            match file.persist_noclobber(&path) {
                Ok(_) => {
                    sync_folder(folder);
                    return Ok(saved);
                }
                Err(e) if path.exists() => file = e.file,
                Err(e) => {
                    let _ = e.file.keep();
                    return Err(at(&path)(e.error));
                }
            }
        }
        let taken = std::io::Error::from(std::io::ErrorKind::AlreadyExists);
        Err(at(&folder.join(format!("{stem}.{extension}")))(taken))
    }

    fn make_folder(
        &self,
        camera: &DeviceId,
        image_type: ImageType,
        started: NaiveDateTime,
    ) -> Result<String, SaveError> {
        let parent = night_folder(image_type, started);
        let path = self.folder.join(&parent);
        std::fs::create_dir_all(&path).map_err(at(&path))?;
        let stem = format!("{}_{}", stamp(started), plain(&camera.0));
        for copy in 1..=SAME_NAME {
            let name = match copy {
                1 => stem.clone(),
                _ => format!("{stem}_{copy}"),
            };
            let new = path.join(&name);
            match std::fs::create_dir(&new) {
                Ok(()) => return Ok(format!("{parent}/{name}")),
                Err(_) if new.exists() => {}
                Err(e) => return Err(at(&new)(e)),
            }
        }
        let taken = std::io::Error::from(std::io::ErrorKind::AlreadyExists);
        Err(at(&path.join(stem))(taken))
    }
}

impl Images for ImageFolder {
    fn available_bytes(&self) -> Result<u64, String> {
        fs4::available_space(&self.folder).map_err(|e| format!("Cannot read image drive: {e}"))
    }

    fn ready(&self) -> Result<(), String> {
        std::fs::create_dir_all(&self.folder)
            .map_err(|e| format!("No image can be saved in {}: {e}", self.folder.display()))?;
        let free = match fs4::available_space(&self.folder) {
            Ok(free) => free,
            Err(e) => {
                // some network shares do not say
                tracing::warn!(error = %e, "could not read the free space for images");
                return Ok(());
            }
        };
        if free < self.floor {
            return Err(format!(
                "Only {:.1} GB is free for images in {}, and {:.1} GB is kept free",
                free as f64 / GB as f64,
                self.folder.display(),
                self.floor as f64 / GB as f64,
            ));
        }
        Ok(())
    }

    fn save(&self, exposure: &Exposure) -> Result<Saved, String> {
        self.write(exposure, &mut |_, _| Ok(()))
            .map_err(|e| e.to_string())
    }

    fn save_tracked(&self, exposure: &Exposure, stage: &mut Stage<'_>) -> Result<Saved, String> {
        self.write(exposure, stage).map_err(|e| e.to_string())
    }

    fn recover(&self, temporary: &str, saved: &Saved, issued: u64) -> Result<(), String> {
        review::recover(&self.folder, temporary, saved, issued)
    }

    fn load(&self, saved: &Saved, issued: u64) -> Result<capture_device::Frame, String> {
        review::load(&self.folder, saved, issued)
    }

    fn load_verified(
        &self,
        saved: &Saved,
        issued: u64,
        camera: &DeviceId,
        expected: Option<&capture_types::FrameSummary>,
    ) -> Result<capture_device::Frame, capture_types::FileProblem> {
        review::verify(&self.folder, saved, issued, camera, expected)
    }

    fn path(&self, file: &str) -> Option<PathBuf> {
        Some(self.folder.join(file))
    }

    fn new_folder(
        &self,
        camera: &DeviceId,
        image_type: ImageType,
        started_at_ms: u64,
    ) -> Result<String, String> {
        let started = header::time(started_at_ms).with_timezone(&Local);
        self.make_folder(camera, image_type, started.naive_local())
            .map_err(|e| e.to_string())
    }

    fn save_beside(&self, folder: &str, name: &str, bytes: &[u8]) -> Result<Saved, String> {
        let (stem, extension) = name.rsplit_once('.').unwrap_or((name, "txt"));
        self.place(folder, stem, extension, &mut |_, _| Ok(()), |out| {
            out.write_all(bytes).map_err(at(Path::new(name)))
        })
        .map_err(|e| e.to_string())
    }
}

/// The folder for frames that start at `local`. A night is one folder: its
/// date is that of the evening, until noon.
fn night_folder(image_type: ImageType, local: NaiveDateTime) -> String {
    let night = (local - TimeDelta::hours(12)).format("%Y-%m-%d");
    format!("{night}/{}", header::image_type(image_type))
}

fn stamp(local: NaiveDateTime) -> String {
    local.format("%Y-%m-%d_%H-%M-%S").to_string()
}

/// The name for a frame, which started at `local`.
fn name(exposure: &Exposure, local: NaiveDateTime) -> String {
    let summary = &exposure.frame.summary;
    let mut parts = vec![
        stamp(local),
        plain(&exposure.camera.0),
        header::image_type(summary.image_type).to_owned(),
    ];
    if matches!(
        summary.image_type,
        ImageType::Light | ImageType::Focus | ImageType::Flat
    ) && let Some((filter, _)) = header::filter(exposure)
    {
        parts.push(plain(filter));
    }
    parts.push(format!("{}s", summary.exposure_seconds));
    parts.push(format!("{:04}", summary.sequence));
    parts.join("_")
}

/// A name with only what every file system takes.
fn plain(name: &str) -> String {
    name.chars()
        .map(|c| match c {
            c if c.is_alphanumeric() || matches!(c, '-' | '+' | '.') => c,
            _ => '-',
        })
        .take(40)
        .collect()
}

/// Makes the file's name last through a power cut, where the system lets a
/// folder be flushed. Windows does not, and its file systems journal names.
fn sync_folder(folder: &Path) {
    #[cfg(unix)]
    if let Err(e) = std::fs::File::open(folder).and_then(|f| f.sync_all()) {
        tracing::warn!(folder = %folder.display(), error = %e, "could not flush the folder");
    }
    #[cfg(not(unix))]
    let _ = folder;
}

/// Lowercase digest as stored on the saved frame receipt.
pub fn receipt_sha256(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Counts and hashes what it passes on, so the file is not read again.
struct Hashed<W> {
    inner: W,
    bytes: u64,
    sha256: Sha256,
}

impl<W: Write> Hashed<W> {
    fn new(inner: W) -> Self {
        Self {
            inner,
            bytes: 0,
            sha256: Sha256::new(),
        }
    }
}

impl<W: Write> Write for Hashed<W> {
    fn write(&mut self, buffer: &[u8]) -> std::io::Result<usize> {
        let written = self.inner.write(buffer)?;
        self.sha256.update(&buffer[..written]);
        self.bytes += written as u64;
        Ok(written)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

#[cfg(test)]
mod tests;
