//! The downloaded plan stays useful offline only for the rig that started
//! it. Check the values even on files rewritten with their old timestamp.

use crate::{Director, Shared, client::Trouble, kept};

use capture_types::{MeridianFlip, MountLimits, Setup};
use serde::{Deserialize, Serialize};
use std::{path::PathBuf, sync::Arc, time::Duration};

pub(crate) const CHECK_CLOCK: &str = "Clock differs from PSF Guard. Check both clocks and refresh";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Bounds {
    site: Option<(f64, f64)>,
    pub(super) limits: Option<MountLimits>,
    flip: Option<MeridianFlip>,
}

impl Bounds {
    fn on(setup: &Setup) -> Self {
        Self {
            site: setup.mount.as_ref().map(|m| (m.latitude, m.longitude)),
            limits: setup.clearance.clone(),
            flip: None,
        }
    }
}

impl Director {
    /// Register the setup used to build the current rig before beginning the
    /// coordinator. Command-line equipment has no editable file.
    pub fn watch_setup(&self, file: Option<PathBuf>, setup: &Setup) {
        let _ = self.shared.setup_key.set(crate::nightly::setup_key(setup));
        self.shared
            .setup
            .set((file, Bounds::on(setup)))
            .expect("one setup per director");
    }
}

impl Shared {
    /// The coordinator timestamps each status. Allow for travel in both
    /// directions and 30 s of skew. A missing response cannot clear a trip.
    pub(crate) fn compare_clock(
        &self,
        sent: u64,
        server: u64,
        received: u64,
    ) -> Result<(), Trouble> {
        const TOLERANCE: u64 = 30_000;
        let wrong = server.saturating_add(TOLERANCE) < sent
            || server > received.saturating_add(TOLERANCE)
            || received.saturating_add(TOLERANCE) < sent;
        let mut now = self.lock();
        if wrong != now.kept.clock_wrong {
            now.keep(|k| k.clock_wrong = wrong).map_err(|e| {
                // Keep the in-memory guard active even if its write failed.
                now.kept.clock_wrong = true;
                Trouble::Odd(format!("Cannot save clock check. {e}"))
            })?;
        }
        Ok(())
    }

    pub(crate) fn bounds(&self) -> Bounds {
        let mut bounds = self
            .setup
            .get()
            .map(|(_, b)| b.clone())
            .unwrap_or_else(|| Bounds::on(&Setup::default()));
        bounds.flip = self.settings().flip;
        bounds
    }

    /// A change to priorities can wait for the next decision. A changed
    /// observing site or travel limit invalidates even the current pointing.
    fn remote_changed(&self) -> bool {
        let now = self.lock();
        if let (Some(work), Some((new, _))) = (&now.work, &now.issued) {
            let old = &work.issued;
            return new.issued_at_ms > old.issued_at_ms
                && (old.rig.site != new.rig.site
                    || old.rig.horizon != new.rig.horizon
                    || old.rig.limits != new.rig.limits);
        }
        false
    }

    pub(crate) fn local_changed(&self, saved: &Bounds) -> bool {
        if &self.bounds() != saved {
            return true;
        }
        let Some((file, _)) = self.setup.get() else {
            return false;
        };
        if let Some(file) = file {
            let current = std::fs::read(file)
                .ok()
                .and_then(|bytes| serde_json::from_slice::<Setup>(&bytes).ok());
            let Some(current) = current else {
                return true;
            };
            let current = Bounds::on(&current);
            if saved.site != current.site || saved.limits != current.limits {
                return true;
            }
        }
        // The ledger can also be large. Ignore uploads, pairing and work.
        #[derive(Deserialize)]
        struct Profile {
            settings: Flip,
        }
        #[derive(Deserialize)]
        struct Flip {
            flip: Option<MeridianFlip>,
        }
        let Ok(folder) = self.folder() else {
            return true;
        };
        std::fs::read(folder.join(kept::FILE))
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Profile>(&bytes).ok())
            .is_none_or(|p| p.settings.flip != saved.flip)
    }

    pub(crate) async fn invalid(self: &Arc<Self>) -> bool {
        if self.remote_changed() || self.lock().kept.clock_wrong {
            return true;
        }
        let saved = self
            .lock()
            .kept
            .running
            .as_ref()
            .and_then(|run| run.bounds.clone());
        let Some(saved) = saved else {
            return false;
        };
        let shared = self.clone();
        tokio::task::spawn_blocking(move || shared.local_changed(&saved))
            .await
            .unwrap_or(true)
    }

    pub(crate) async fn changed_limits(self: &Arc<Self>) {
        loop {
            if self.invalid().await {
                break;
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    }
}
