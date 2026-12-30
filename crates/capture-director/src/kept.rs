//! What the rig keeps of its pairing, in [`FILE`] in the data folder.
//!
//! The credential is in it, as it has to be on a computer nobody signs in
//! to. The file is readable by its owner only.

use crate::night::Night;
use capture_types::{AutofocusRequest, DirectorSettings, PlanChange, PlanTarget};
use psf_guard_director_core::visibility::Site;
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
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) live: Vec<capture_types::LiveGrant>,
    pub(crate) settings: DirectorSettings,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) nightly: Option<crate::nightly::Schedule>,
    /// Persist this in the same replacement as the run, including a manual
    /// start before dusk. Stopping or cancelling cannot spend a night twice.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) claimed_until_ms: Option<u64>,
    /// A confirmed discrepancy needs a fresh coordinator reading, even after restart.
    pub(crate) clock_wrong: bool,
    /// The work PSF Guard counts the rig as having.
    pub(crate) work: Option<Held>,
    /// Whose work and frames these are: PSF Guard's catalog, and the rig in
    /// it.
    pub(crate) work_of: Option<(Uuid, Uuid)>,
    /// The run of the plan under way. Still there after a restart if the
    /// daemon did not get to end it.
    pub(crate) running: Option<Running>,
    /// The frames PSF Guard has yet to get, the oldest first.
    pub(crate) uploads: Vec<Upload>,
    pub(crate) upload_limit_kib_s: u32,
}

/// A run of the plan: when it was started, and the frames it took.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Running {
    #[serde(default)]
    pub(crate) bounds: Option<crate::guard::Bounds>,
    pub(crate) since_ms: u64,
    pub(crate) taken: u32,
    /// The night it is for, and where. None if an older version began it.
    #[serde(default)]
    pub(crate) tonight: Option<(Night, Site)>,
    /// How often the daemon came back since the last frame.
    #[serde(default)]
    pub(crate) restarts: u32,
    /// Whether a person said that they stay with the rig. An older version
    /// only ever began it so.
    #[serde(default = "yes")]
    pub(crate) attended: bool,
    #[serde(default)]
    pub(crate) paused: bool,
    #[serde(default)]
    pub(crate) pause_reason: Option<String>,
    #[serde(default)]
    pub(crate) focus_next: Option<AutofocusRequest>,
    #[serde(default)]
    pub(crate) target: Option<PlanTarget>,
    #[serde(default)]
    pub(crate) action_next: Option<PlanChange>,
}

fn yes() -> bool {
    true
}

/// Work the rig asked for, by the id it asked under.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Held {
    pub(crate) id: Uuid,
    /// A parked, terminal workload awaits its final check-in. Never
    /// start an exposure from it, including after a daemon restart.
    #[serde(default)]
    pub(crate) finishing: bool,
    /// The reconcile request can have reached Guard even when its reply
    /// was lost. Only retry the handoff, never execute this allocation.
    #[serde(default)]
    pub(crate) reconciling: bool,
    pub(crate) standing: Standing,
    /// The last event and the last operation that PSF Guard has.
    pub(crate) events: u64,
    pub(crate) operations: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Standing {
    /// Nobody knows whether PSF Guard heard of it.
    Asked,
    /// The rig has it, and PSF Guard may not know that it began.
    Given,
    /// Both know that it began.
    Started,
}

/// A frame on its way to PSF Guard.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Upload {
    /// Inside the image folder.
    pub(crate) file: String,
    pub(crate) sha256: String,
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
