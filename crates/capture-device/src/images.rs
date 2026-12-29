//! Saving frames: what the owner needs from whatever writes the files.
//! An [`Exposure`] also goes to whatever measures and solves them.
//!
//! The owner saves a camera's frame before it reports the exposure done, so
//! "done" means the frame is on the disk. `capture-imaging` writes the
//! files; this crate only says when, and what else was going on.

use crate::Frame;
use capture_types::{DeviceId, DeviceSummary, ImageType};
use std::path::PathBuf;

/// Where frames are saved.
pub trait Images: Send + Sync {
    /// Whether an exposure can be saved, asked before it starts. `Err`
    /// says why not.
    fn ready(&self) -> Result<(), String>;
    /// Writes one frame. When it returns, the file is whole and on the
    /// disk under its own name.
    fn save(&self, exposure: &Exposure) -> Result<Saved, String>;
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

    /// Where a saved file is. None if it is not in a folder of this
    /// computer.
    fn path(&self, file: &str) -> Option<PathBuf> {
        let _ = file;
        None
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
