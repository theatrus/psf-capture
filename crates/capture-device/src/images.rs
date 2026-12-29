//! Saving frames: what the owner needs from whatever writes the files.
//! An [`Exposure`] also goes to whatever measures and solves them.
//!
//! The owner saves a camera's frame before it reports the exposure done, so
//! "done" means the frame is on the disk. `capture-imaging` writes the
//! files; this crate only says when, and what else was going on.

use crate::Frame;
use capture_store::Journal;
use capture_types::JournalRecord;
use capture_types::{DeviceId, DeviceSummary, ImageType};
use std::path::PathBuf;
use std::time::Duration;

/// Called when the temporary file opens and again once its bytes are
/// durable, before making the final name visible.
pub type Stage<'a> = dyn FnMut(&str, Option<&Saved>) -> Result<(), String> + 'a;

/// Where frames are saved.
pub trait Images: Send + Sync {
    /// A read-only check on the volume that holds images. The independent
    /// write-time reserve in ready() remains in force.
    fn available_bytes(&self) -> Result<u64, String> {
        Err("Image drive has no free-space reading".into())
    }

    /// Whether an exposure can be saved, asked before it starts. `Err`
    /// says why not.
    fn ready(&self) -> Result<(), String>;
    /// Writes one frame. When it returns, the file is whole and on the
    /// disk under its own name.
    fn save(&self, exposure: &Exposure) -> Result<Saved, String>;
    fn save_tracked(&self, exposure: &Exposure, _stage: &mut Stage<'_>) -> Result<Saved, String> {
        self.save(exposure)
    }
    /// A separate deadline for storage, independent of exposure duration.
    fn write_deadline(&self) -> Duration {
        Duration::from_secs(30)
    }

    /// Finish or verify a prepared write from the previous process.
    fn recover(&self, _temporary: &str, _saved: &Saved, _issued: u64) -> Result<(), String> {
        Err("This image store cannot reconcile an interrupted write".into())
    }

    /// Makes a new folder for the frames of one operation, which `camera`
    /// starts at `started_at_ms`, and returns its name for
    /// [`Exposure::folder`].
    fn new_folder(
        &self,
        camera: &DeviceId,
        image_type: ImageType,
        started_at_ms: u64,
    ) -> Result<String, String>;
    /// Writes a file that goes with the frames in `folder`, as whole as
    /// they are.
    fn save_beside(&self, folder: &str, name: &str, bytes: &[u8]) -> Result<Saved, String>;
    /// Read a journaled capture, verifying the original file identity.
    fn load(&self, _saved: &Saved, _issued: u64) -> Result<Frame, String> {
        Err("The image folder cannot read saved captures".into())
    }

    /// Reread and compare a receipt without returning image paths or
    /// free-form I/O errors to a shareable report.
    fn verify(
        &self,
        saved: &Saved,
        issued: u64,
        camera: &DeviceId,
        expected: Option<&capture_types::FrameSummary>,
    ) -> Result<capture_types::FrameSummary, capture_types::FileProblem> {
        self.load_verified(saved, issued, camera, expected)
            .map(|frame| frame.summary)
    }

    /// Return the same pixels whose receipt and metadata were checked.
    fn load_verified(
        &self,
        _saved: &Saved,
        _issued: u64,
        _camera: &DeviceId,
        _expected: Option<&capture_types::FrameSummary>,
    ) -> Result<Frame, capture_types::FileProblem> {
        Err(capture_types::FileProblem::Unavailable)
    }

    /// Where a saved file is. None if it is not in a folder of this
    /// computer.
    fn path(&self, file: &str) -> Option<PathBuf> {
        let _ = file;
        None
    }
}

/// Called once at daemon startup before reopening runs or plan ledgers.
/// Leave any unresolved receipt in place so the camera cannot start a
/// second exposure. Incomplete parts are evidence only.
pub fn reconcile(journal: &Journal, images: &dyn Images) -> Result<(), String> {
    let pending = journal.pending_frames().map_err(|e| e.to_string())?;
    let mut errors = Vec::new();
    for pending in pending {
        let issued = pending.issued;
        let record = match pending.prepared {
            None => JournalRecord::FrameInterrupted {
                issued,
                temporary: pending.temporary,
                reason: "No complete write before restart".into(),
            },
            Some(record) => {
                let JournalRecord::FrameSaved {
                    issued: id,
                    file,
                    bytes,
                    sha256,
                    ..
                } = &record
                else {
                    return Err("Invalid pending capture receipt".into());
                };
                if *id != issued {
                    return Err("Pending capture ID mismatch".into());
                }
                let saved = Saved {
                    file: file.clone(),
                    bytes: *bytes,
                    sha256: sha256.clone(),
                };
                if let Err(error) = images.recover(&pending.temporary, &saved, issued) {
                    errors.push(format!(
                        "{} save #{issued} needs review ({}): {error}",
                        pending.camera, file
                    ));
                    continue;
                }
                record
            }
        };
        if let Err(e) = journal.append(Some(&pending.camera), record) {
            errors.push(e.to_string());
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join(". "))
    }
}

/// A frame, with the rig around it.
pub struct Exposure<'a> {
    pub camera: &'a DeviceId,
    pub frame: &'a Frame,
    /// The devices in the camera's light path (see
    /// [`crate::Rig::set_light_path`]) as the exposure started.
    pub before: &'a [DeviceSummary],
    /// The same devices, in the same order, once it had ended.
    pub after: &'a [DeviceSummary],
    /// The folder it goes in, from [`Images::new_folder`]. None for the
    /// usual one, by night and image type.
    pub folder: Option<&'a str>,
    /// What is in the picture, if whoever had it taken said so.
    pub object: Option<&'a str>,
}

/// A file that was written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Saved {
    /// Inside the image folder, with `/` between folders.
    pub file: String,
    pub bytes: u64,
    /// In hex.
    pub sha256: String,
}
