//! Only Capture's per-night LIGHT paths participate. Reject links, hard
//! links, junctions and volume changes. The browser never supplies a path.
use capture_device::images::Images;
use capture_types::ImageFormat;
use sha2::{Digest, Sha256};
use std::{
    fs::{File, Metadata},
    path::{Path, PathBuf},
    time::SystemTime,
};

type Result<T> = std::result::Result<T, &'static str>;

#[derive(PartialEq, Eq, Debug, Clone)]
pub(super) struct Folder {
    path: PathBuf,
    pub id: String,
}

#[derive(PartialEq, Eq, Debug, Clone)]
pub(super) struct Stamp {
    pub parent: String,
    path: PathBuf,
    volume: u64,
    index: u64,
    modified: SystemTime,
    bytes: u64,
}

#[cfg(unix)]
fn identity(path: &Path) -> Result<(u64, u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    let meta = path.symlink_metadata().map_err(|_| "Check image drive")?;
    Ok((meta.dev(), meta.ino(), meta.nlink()))
}

#[cfg(windows)]
fn identity(path: &Path) -> Result<(u64, u64, u64)> {
    use std::os::windows::fs::OpenOptionsExt;
    // BACKUP_SEMANTICS opens directories. OPEN_REPARSE_POINT prevents
    // following a substituted link while checking the filesystem identity.
    let file = File::options()
        .read(true)
        .custom_flags(0x0200_0000 | 0x0020_0000)
        .open(path)
        .map_err(|_| "Check image drive")?;
    let meta = winapi_util::file::information(&file).map_err(|_| "Check file ID")?;
    Ok((
        meta.volume_serial_number(),
        meta.file_index(),
        meta.number_of_links(),
    ))
}

fn plain(meta: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return false;
        }
    }
    !meta.file_type().is_symlink()
}

fn directory(path: &Path) -> Result<String> {
    let meta = path.symlink_metadata().map_err(|_| "Check image folder")?;
    if !plain(&meta) || !meta.is_dir() || path.canonicalize().ok().as_deref() != Some(path) {
        return Err("Folder missing or linked");
    }
    let (volume, index, _) = identity(path)?;
    if index == 0 {
        return Err("Check folder ID");
    }
    let mut hash = Sha256::new();
    hash.update(volume.to_le_bytes());
    hash.update(index.to_le_bytes());
    hash.update(path.as_os_str().as_encoded_bytes());
    Ok(hash
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect())
}

impl Folder {
    pub fn open(images: &dyn Images) -> Result<Self> {
        let configured = images.path("").ok_or("No image folder")?;
        // A trailing slash can make symlink_metadata follow the link.
        let configured: PathBuf = configured.components().collect();
        let meta = configured
            .symlink_metadata()
            .map_err(|_| "Check image folder")?;
        if !plain(&meta) {
            return Err("Linked image folder");
        }
        let path = configured
            .canonicalize()
            .map_err(|_| "Check image folder")?;
        let id = directory(&path)?;
        Ok(Self { path, id })
    }

    pub fn locate(&self, relative: &str) -> Result<(String, Option<Stamp>)> {
        let mut parts = relative.split('/');
        let (Some(night), Some("LIGHT"), Some(name), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            return Err("Unexpected image path");
        };
        if night.len() != 10
            || !night.bytes().enumerate().all(|(n, b)| match n {
                4 | 7 => b == b'-',
                _ => b.is_ascii_digit(),
            })
            || name.contains([':', '\\'])
            || ImageFormat::of_capture(name) != Some(ImageFormat::Fits)
            || !matches!(
                Path::new(name).components().next(),
                Some(std::path::Component::Normal(_))
            )
        {
            return Err("Unexpected image path");
        }
        if directory(&self.path)? != self.id {
            return Err("Folder changed");
        }
        let night = self.path.join(night);
        directory(&night)?;
        let dir = night.join("LIGHT");
        let parent = directory(&dir)?;
        let path = dir.join(name);
        let meta = match path.symlink_metadata() {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok((parent, None)),
            Err(_) => return Err("Check image file"),
            Ok(m) => m,
        };
        if !plain(&meta) || !meta.is_file() || path.canonicalize().ok().as_ref() != Some(&path) {
            return Err("File missing or linked");
        }
        let (volume, index, links) = identity(&path)?;
        if links != 1 || index == 0 {
            return Err("File linked or unknown");
        }
        let stamp = Stamp {
            path,
            parent: parent.clone(),
            volume,
            index,
            bytes: meta.len(),
            modified: meta.modified().map_err(|_| "Check file date")?,
        };
        Ok((parent, Some(stamp)))
    }

    pub fn stamp(&self, relative: &str) -> Result<Stamp> {
        self.locate(relative)?.1.ok_or("File missing")
    }

    pub fn remove(&self, relative: &str, expected: &Stamp) -> Result<()> {
        if &self.stamp(relative)? != expected {
            return Err("File changed");
        }
        std::fs::remove_file(&expected.path).map_err(|_| "Could not remove file")?;
        #[cfg(unix)]
        File::open(expected.path.parent().ok_or("Check image folder")?)
            .and_then(|f| f.sync_all())
            .map_err(|_| "Check removal")?;
        Ok(())
    }
}
