//! Sends the plan's frames to PSF Guard, the oldest first. They wait on the
//! disk while it cannot be reached.

use crate::Shared;
use crate::client::Trouble;
use crate::kept::{Pairing, Upload};
use capture_types::{EventKind, JournalRecord, UploadDestination};
use reqwest::StatusCode;
use std::sync::Arc;
use std::time::Duration;

/// How long to wait before a frame is tried again,
const SOON: Duration = Duration::from_secs(60);
/// and if a person has to do something at PSF Guard first.
const LATER: Duration = Duration::from_secs(300);

enum Next {
    /// It was sent, or never will be.
    Another,
    /// There is none, or it has to wait.
    Wait(Duration),
}

fn destination(pair: &Pairing, profile: uuid::Uuid) -> UploadDestination {
    UploadDestination {
        coordinator: pair.coordinator_instance_id.to_string(),
        catalog: pair.catalog_id.to_string(),
        rig: pair.rig_id.to_string(),
        profile: profile.to_string(),
    }
}

impl crate::Director {
    /// A link limit belongs to this rig. It does not alter a grant, change
    /// the camera recipe or suspend a scheduled night.
    pub fn limit_uploads(
        &self,
        wanted: capture_types::UploadLimit,
    ) -> Result<capture_types::DirectorState, capture_device::DeviceError> {
        let mut now = self.shared.lock();
        let limit = wanted.kib_per_second;
        now.keep(|k| k.upload_limit_kib_s = limit).map_err(|e| {
            capture_device::DeviceError::Failed(format!("Cannot save upload limit: {e}"))
        })?;
        self.shared.upload_rate.set(limit);
        drop(now);
        self.shared.publish();
        Ok(self.state())
    }

    /// Exact active Guard identity without revealing its URL or credentials.
    pub fn upload_destination(&self) -> Option<UploadDestination> {
        let now = self.shared.lock();
        Some(destination(
            now.kept.pairing.as_ref()?,
            now.kept.profile_id?,
        ))
    }

    /// Fence pairing changes and queue edits across the final filesystem
    /// operation. Never hold the lock while reading or hashing image data.
    pub fn while_uploads_idle<T>(
        &self,
        target: &UploadDestination,
        work: impl FnOnce() -> T,
    ) -> Result<T, capture_device::DeviceError> {
        let now = self.shared.lock();
        let active = now
            .kept
            .pairing
            .as_ref()
            .zip(now.kept.profile_id)
            .map(|(pair, id)| destination(pair, id));
        if active.as_ref() != Some(target) {
            return Err(crate::rejected("Check Guard pairing"));
        }
        if !now.kept.uploads.is_empty() {
            return Err(crate::rejected("Finish uploads first"));
        }
        if now.kept.running.is_some() || now.run.as_ref().is_some_and(|r| !r.stage.ended()) {
            return Err(crate::rejected("Stop the plan first"));
        }
        let value = work();
        drop(now);
        Ok(value)
    }
}

impl Shared {
    /// Sends frames for as long as the daemon runs.
    pub(crate) async fn send_all(self: Arc<Self>) {
        loop {
            if let Next::Wait(wait) = self.send_next().await {
                let _ = tokio::time::timeout(wait, self.sends.notified()).await;
            }
        }
    }

    /// Has the frame wait to be sent, unless none is.
    pub(crate) fn send(&self, upload: Upload) {
        let mut now = self.lock();
        if !now.kept.settings.upload {
            return;
        }
        if let Err(e) = now.keep(|kept| kept.uploads.push(upload)) {
            tracing::error!(error = %e, "a frame will not be sent to PSF Guard");
        }
        drop(now);
        self.sends.notify_one();
    }

    fn waits(&self, problem: Option<String>, wait: Duration) -> Next {
        let mut now = self.lock();
        let changed = now.uploads.problem != problem;
        now.uploads.problem = problem;
        drop(now);
        if changed {
            self.publish();
        }
        Next::Wait(wait)
    }

    async fn send_next(&self) -> Next {
        let (first, wanted) = {
            let now = self.lock();
            (now.kept.uploads.first().cloned(), now.kept.settings.upload)
        };
        let Some(first) = first else {
            return self.waits(None, LATER);
        };
        if !wanted {
            return self.waits(Some("Frames are not to be sent".into()), LATER);
        }
        let Ok((client, pairing, profile)) = self.paired() else {
            return self.waits(None, LATER);
        };
        let images = self.rig.images();
        let ready = images.is_some_and(|images| images.ready().is_ok());
        let path = images.and_then(|images| images.path(&first.file));
        let size = path.as_ref().and_then(|path| std::fs::metadata(path).ok());
        let Some((path, size)) = path.zip(size) else {
            return match ready {
                true => self.over(&first, Err("The file is gone".into())),
                false => self.waits(Some("The image folder is not there".into()), SOON),
            };
        };
        let sent = async {
            let takes = client.takes(&pairing, profile).await?;
            if !takes.enabled {
                return Ok(Err(takes.reason.unwrap_or_else(|| {
                    "PSF Guard takes no frames from this rig. Turn that on there".into()
                })));
            }
            if takes.max_bytes.is_some_and(|most| size.len() > most) {
                return Err(Trouble::Refused {
                    status: StatusCode::PAYLOAD_TOO_LARGE,
                    message: "It is larger than PSF Guard takes".into(),
                });
            }
            let name = path.file_name().unwrap_or_default();
            let name = name.to_string_lossy().into_owned();
            let sent = client.upload(
                &pairing,
                profile,
                &path,
                name,
                &first.sha256,
                &self.upload_rate,
            );
            sent.await.map(Ok)
        };
        match sent.await {
            Ok(Ok(verified)) => {
                // An interrupted queue rewrite may send the same file twice.
                // Keep the original confirmation and retry on journal failure.
                if let Some(bytes) = verified {
                    let destination = destination(&pairing, profile);
                    match self.rig.journal().confirm_upload(
                        &first.file,
                        bytes,
                        &first.sha256,
                        destination,
                    ) {
                        Ok(Some(entry)) => {
                            self.rig.bus().publish(EventKind::Journal { entry });
                        }
                        Ok(None) => {}
                        Err(e) => {
                            return self
                                .waits(Some(format!("Cannot record the upload: {e}")), SOON);
                        }
                    }
                }
                self.over(&first, Ok(()))
            }
            Ok(Err(reason)) => self.waits(Some(reason), LATER),
            Err(Trouble::Refused { status, message }) => match status {
                // the same file would be refused again
                StatusCode::BAD_REQUEST
                | StatusCode::CONFLICT
                | StatusCode::GONE
                | StatusCode::PAYLOAD_TOO_LARGE => self.over(&first, Err(message)),
                StatusCode::FORBIDDEN => self.waits(Some(message), LATER),
                _ => self.waits(Some(message), SOON),
            },
            Err(e) => self.waits(Some(e.to_string()), SOON),
        }
    }

    /// Takes a frame off the list.
    fn over(&self, upload: &Upload, sent: Result<(), String>) -> Next {
        let mut now = self.lock();
        let kept = now.keep(|kept| {
            if kept.uploads.first() == Some(upload) {
                kept.uploads.remove(0);
            }
        });
        if let Err(e) = kept {
            drop(now);
            // it is sent again, which does no harm
            return self.waits(
                Some(format!("The list of frames cannot be kept: {e}")),
                SOON,
            );
        }
        now.uploads.problem = None;
        match &sent {
            Ok(()) => now.uploads.sent += 1,
            Err(_) => now.uploads.refused += 1,
        }
        drop(now);
        if let Err(reason) = sent {
            tracing::warn!(file = upload.file, reason, "PSF Guard did not want a frame");
            self.record(JournalRecord::UploadRefused {
                file: upload.file.clone(),
                reason,
            });
        }
        self.publish();
        Next::Another
    }
}
