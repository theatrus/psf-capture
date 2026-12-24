//! What the rig keeps of its pairing, in [`FILE`] in the data folder.
//!
//! The credential is in it, as it has to be on a computer nobody signs in
//! to. The file is readable by its owner only.

use capture_types::DirectorSettings;
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::Path;
use uuid::Uuid;

pub(crate) const FILE: &str = "director.json";

/// A text that must not end up in a log or an answer.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub(crate) struct Secret(String);

impl Secret {
    pub(crate) fn reveal(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Secret")
    }
}

/// Whom the rig is paired with, and as what.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Pairing {
    pub(crate) address: String,
    pub(crate) coordinator_instance_id: Uuid,
    pub(crate) catalog_id: Uuid,
    pub(crate) rig_id: Uuid,
    pub(crate) client_id: Uuid,
    pub(crate) token: Secret,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Kept {
    /// The rig's own name for itself, made once. Pairing again under the
    /// same one lets PSF Guard see that it is the same rig.
    pub(crate) profile_id: Option<Uuid>,
    pub(crate) pairing: Option<Pairing>,
    pub(crate) settings: DirectorSettings,
}

impl Kept {
    pub(crate) fn load(folder: &Path) -> std::io::Result<Self> {
        let text = match std::fs::read(folder.join(FILE)) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(e),
        };
        Ok(serde_json::from_slice(&text)?)
    }

    /// Replaces the file in one step.
    pub(crate) fn save(&self, folder: &Path) -> std::io::Result<()> {
        let mut file = tempfile::NamedTempFile::new_in(folder)?;
        file.write_all(&serde_json::to_vec_pretty(self)?)?;
        file.as_file().sync_all()?;
        file.persist(folder.join(FILE))?;
        Ok(())
    }
}
