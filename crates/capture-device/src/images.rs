//! Saving frames: what the owner needs from whatever writes the files.
//! An [`Exposure`] also goes to whatever measures and solves them.
//!
//! The owner saves a camera's frame before it reports the exposure done, so
//! "done" means the frame is on the disk. `capture-imaging` writes the
//! files; this crate only says when, and what else was going on.

use crate::Frame;
use capture_types::{DeviceId, DeviceSummary};

/// Where frames are saved.
pub trait Images: Send + Sync {
    /// Whether an exposure can be saved, asked before it starts. `Err`
    /// says why not.
    fn ready(&self) -> Result<(), String>;
    /// Writes one frame. When it returns, the file is whole and on the
    /// disk under its own name.
    fn save(&self, exposure: &Exposure) -> Result<Saved, String>;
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
