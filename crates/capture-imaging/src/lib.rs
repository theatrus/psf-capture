//! The image folder: each frame as a FITS file, with its header.
//!
//! A file is written under a temporary name in its own folder, flushed to
//! the disk, and only then given its name. So a file with a frame's name
//! is whole, whatever happened to the daemon or the power, and no file is
//! ever replaced.
//!
//! [`worker`] measures and solves frames in a process of its own. Previews
//! and the upload queue will join them here.

mod coordinates;
mod header;
pub mod sky;
pub mod solver;
pub mod worker;

use capture_device::images::{Exposure, Images, Saved};
use capture_types::ImageType;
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
    #[error("the file could not be written: {0}")]
    Fits(#[from] seiza_fits::FitsError),
}

fn at(path: &Path) -> impl FnOnce(std::io::Error) -> SaveError {
    let path = path.to_owned();
    move |error| SaveError::Io { path, error }
}

/// A folder that frames are saved in.
pub struct ImageFolder {
    folder: PathBuf,
    floor: u64,
}

impl ImageFolder {
    /// Opens `folder`, and makes it if there is none. No exposure starts
    /// while its disk has less than `floor` bytes free.
    pub fn open(folder: impl Into<PathBuf>, floor: u64) -> Result<Self, SaveError> {
        let folder = std::path::absolute(folder.into()).map_err(at(Path::new("")))?;
        std::fs::create_dir_all(&folder).map_err(at(&folder))?;
        Ok(Self { folder, floor })
    }

    pub fn folder(&self) -> &Path {
        &self.folder
    }

    fn write(&self, exposure: &Exposure) -> Result<Saved, SaveError> {
        let started = header::started(exposure).with_timezone(&Local);
        let (folders, stem) = name(exposure, started.naive_local());
        let folder = folders.iter().fold(self.folder.clone(), |f, n| f.join(n));
        std::fs::create_dir_all(&folder).map_err(at(&folder))?;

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
        // the longest name it may be given, as Windows limits a path
        let longest = folder.join(format!("{stem}_{SAME_NAME}.fits"));
        let longest = long_path(&longest);
        let folder = longest.parent().unwrap_or(&folder);
        let mut file = tempfile::Builder::new()
            .prefix(".saving-")
            .suffix(".part")
            .tempfile_in(folder)
            .map_err(at(folder))?;
        let (bytes, sha256) = {
            let mut out = Hashed::new(BufWriter::with_capacity(1 << 20, file.as_file_mut()));
            write_images_to(&mut out, &[image])?;
            out.flush().map_err(at(folder))?;
            (out.bytes, hex(&out.sha256.finalize()))
        };
        sync_file(file.as_file()).map_err(at(folder))?;

        for copy in 1..=SAME_NAME {
            let name = match copy {
                1 => format!("{stem}.fits"),
                _ => format!("{stem}_{copy}.fits"),
            };
            let path = folder.join(&name);
            match file.persist_noclobber(&path) {
                Ok(_) => {
                    sync_folder(folder);
                    let file = [folders.join("/"), name].join("/");
                    return Ok(Saved {
                        file,
                        bytes,
                        sha256,
                    });
                }
                Err(e) if path.exists() => file = e.file,
                Err(e) => return Err(at(&path)(e.error)),
            }
        }
        let taken = std::io::Error::from(std::io::ErrorKind::AlreadyExists);
        Err(at(&folder.join(format!("{stem}.fits")))(taken))
    }
}

impl Images for ImageFolder {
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
        self.write(exposure).map_err(|e| e.to_string())
    }
}

/// The folders and the name for a frame, which started at `local`. A night
/// is one folder: its date is that of the evening, until noon.
fn name(exposure: &Exposure, local: NaiveDateTime) -> ([String; 2], String) {
    let summary = &exposure.frame.summary;
    let night = (local - TimeDelta::hours(12)).format("%Y-%m-%d");
    let kind = header::image_type(summary.image_type);
    let mut parts = vec![
        local.format("%Y-%m-%d_%H-%M-%S").to_string(),
        plain(&exposure.camera.0),
        kind.to_owned(),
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
    ([night.to_string(), kind.to_owned()], parts.join("_"))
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
