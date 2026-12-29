//! A blocked network share must not hold a camera's command loop open.
//! Only the writer resolves its journal slot, even after a timeout.

use super::*;
use crate::images::Saved;
use capture_types::ImageType;

fn problem(error: impl std::fmt::Display) -> DeviceError {
    DeviceError::Storage(error.to_string())
}

impl Rig {
    /// Store an exceptional guide frame from memory, off the guide loop.
    /// Its receipt is available to History but never belongs to a light.
    pub fn guide_evidence(
        &self,
        camera: &DeviceId,
        frame: crate::Frame,
        lost_at_ms: u64,
        reason: &str,
    ) -> Result<(), DeviceError> {
        if frame.summary.image_type != capture_types::ImageType::Guide {
            return Err(problem("Expected a guide frame"));
        }
        self.storage_clear(camera)?;
        let images = self.images().ok_or_else(|| problem("No image folder"))?;
        images.ready().map_err(problem)?;
        let issued = self
            .shared
            .record(
                Some(camera),
                JournalRecord::GuideEvidence {
                    lost_at_ms,
                    reason: reason.into(),
                },
            )
            .map_err(problem)?
            .seq;
        self.journal()
            .begin_frame(camera, issued)
            .map_err(problem)?;
        let job = Job {
            camera: camera.clone(),
            frame,
            before: vec![],
            after: vec![],
            folder: None,
            object: Some("Guide loss".into()),
        };
        self.shared
            .write_image(images.as_ref(), job, issued)
            .map(drop)
    }

    /// An earlier writer still owns this frame. In particular, resume
    /// must not pick the next step until the receipt can be read.
    pub fn storage_clear(&self, camera: &DeviceId) -> Result<(), DeviceError> {
        self.shared.storage_clear(camera)
    }
}

impl Shared {
    fn storage_clear(&self, camera: &DeviceId) -> Result<(), DeviceError> {
        if self.journal.writing(camera).map_err(problem)? {
            return Err(problem(
                "Save pending. Check the image folder before resuming",
            ));
        }
        Ok(())
    }

    fn write_image(
        &self,
        images: &dyn Images,
        mut job: Job,
        issued: u64,
    ) -> Result<FrameSummary, DeviceError> {
        job.frame.summary.backend = self
            .views()
            .devices
            .get(&job.camera)
            .map(|(info, _)| info.backend);
        let receipt = |saved: &Saved| {
            let mut frame = job.frame.summary.clone();
            frame.capture_id = Some(issued);
            frame.file = Some(saved.file.clone());
            JournalRecord::FrameSaved {
                issued,
                frame: Some(Box::new(frame)),
                file: saved.file.clone(),
                bytes: saved.bytes,
                sha256: saved.sha256.clone(),
            }
        };
        let mut temporary = String::new();
        let mut prepared = false;
        let saved = images.save_tracked(
            &Exposure {
                camera: &job.camera,
                frame: &job.frame,
                before: &job.before,
                after: &job.after,
                folder: job.folder.as_deref(),
                object: job.object.as_deref(),
            },
            &mut |path, saved| {
                let record = saved.map(receipt);
                self.journal
                    .stage_frame(issued, path, record.as_ref())
                    .map_err(|e| e.to_string())?;
                temporary = path.into();
                prepared = saved.is_some();
                Ok(())
            },
        );
        let saved = match saved {
            Ok(saved) => saved,
            Err(reason) => {
                if !prepared {
                    let ready = images.ready();
                    self.record(
                        Some(&job.camera),
                        JournalRecord::FrameInterrupted {
                            issued,
                            temporary,
                            reason: reason.clone(),
                        },
                    )
                    .map_err(problem)?;
                    ready.map_err(problem)?;
                    return Err(DeviceError::Failed(format!("Save failed. {reason}")));
                }
                return Err(problem(format!("Save failed. {reason}")));
            }
        };
        self.record(Some(&job.camera), receipt(&saved))
            .map_err(|e| problem(format!("File written. Journal pending. {e}")))?;
        job.frame.summary.capture_id = Some(issued);
        job.frame.summary.file = Some(saved.file);
        Ok(job.frame.summary)
    }
}

impl Owner {
    pub(super) fn storage_ready(&self, images: Arc<dyn Images>) -> Result<(), DeviceError> {
        self.shared.storage_clear(&self.id)?;
        let timeout = images.write_deadline();
        let (tx, rx) = mpsc::channel();
        std::thread::Builder::new()
            .name("check disk".into())
            .spawn(move || {
                let _ = tx.send(images.ready());
            })
            .map_err(problem)?;
        rx.recv_timeout(timeout)
            .map_err(|_| problem("Image folder did not respond"))?
            .map_err(problem)
    }

    pub(super) fn save(
        &mut self,
        images: Arc<dyn Images>,
        job: &mut Job,
        issued: u64,
    ) -> Result<(), DeviceError> {
        self.shared
            .journal
            .begin_frame(&self.id, issued)
            .map_err(problem)?;
        let timeout = images.write_deadline();
        let (tx, rx) = mpsc::channel();
        let shared = self.shared.clone();
        let write = job.clone();
        if let Err(error) = std::thread::Builder::new()
            .name(format!("save {}", self.id))
            .spawn(move || {
                let result = shared.write_image(images.as_ref(), write, issued);
                if let Err(e) = &result {
                    tracing::error!(issued,error=%e,"image write");
                }
                let _ = tx.send(result);
            })
        {
            self.shared
                .record(
                    Some(&self.id),
                    JournalRecord::FrameInterrupted {
                        issued,
                        temporary: String::new(),
                        reason: error.to_string(),
                    },
                )
                .map_err(problem)?;
            return Err(problem(error));
        }
        match rx.recv_timeout(timeout) {
            Ok(result) => {
                job.frame.summary = result?;
                Ok(())
            }
            Err(_) => {
                self.late = Some(rx);
                Err(problem(format!(
                    "Save #{issued} timed out. Check the image folder"
                )))
            }
        }
    }

    pub(super) fn retain_failed_save(&mut self, issued: u64, job: &Job) {
        if job.folder.is_some()
            || job.frame.metadata.plan_capture_id.is_some()
            || job.frame.metadata.calibration_id.is_some()
            || matches!(
                job.frame.summary.image_type,
                ImageType::Guide | ImageType::Focus
            )
        {
            return;
        }
        self.retry = Some((issued, job.clone()));
        self.offer_retry();
    }

    fn offer_retry(&mut self) {
        let Some((issued, _)) = self.retry.as_ref() else {
            return;
        };
        if let Some(frame) = &mut self.saved {
            // No second writer while a timed-out or already staged file
            // is awaiting a receipt. Only expose a local command ID.
            frame.retry_save = (self.late.is_none()
                && self.shared.storage_clear(&self.id).is_ok()
                && matches!(self.shared.journal.capture(*issued), Ok(None)))
            .then_some(*issued);
        }
    }

    pub(super) fn retry_save(&mut self, issued: u64) -> Result<(), DeviceError> {
        let stale = || DeviceError::Rejected("No matching failed save".into());
        let (_, mut job) = self
            .retry
            .as_ref()
            .filter(|(id, _)| *id == issued)
            .cloned()
            .ok_or_else(stale)?;
        if self.saved.as_ref().and_then(|frame| frame.retry_save) != Some(issued)
            || !self.driver.frame().is_some_and(|frame| {
                frame.summary.sequence == job.frame.summary.sequence
                    && frame.summary.started_at_ms == job.frame.summary.started_at_ms
            })
        {
            return Err(stale());
        }
        let images = self.shared.images.clone().ok_or_else(stale)?;
        self.storage_ready(images.clone())?;
        let journal = &self.shared.journal;
        if journal.capture(issued).map_err(problem)?.is_some() {
            return Err(stale());
        }
        if let Some(position) = job.frame.summary.run_frame
            && journal
                .run_receipt(&self.id, position)
                .map_err(problem)?
                .is_some()
        {
            return Err(stale());
        }
        self.interrupt.check()?;
        if let Err(e) = self.save(images, &mut job, issued) {
            self.offer_retry();
            return Err(e);
        }
        self.retry = None;
        self.saved = Some(job.frame.summary.clone());
        self.unmeasured = Some(job);
        Ok(())
    }

    pub(super) fn check_late_save(&mut self) {
        let Some(rx) = self.late.take() else { return };
        match rx.try_recv() {
            Ok(Ok(frame))
                if self.saved.as_ref().is_some_and(|s| {
                    s.sequence == frame.sequence && s.started_at_ms == frame.started_at_ms
                }) =>
            {
                if let Some((_, mut job)) = self.retry.take() {
                    job.frame.summary = frame.clone();
                    self.unmeasured = Some(job);
                }
                self.saved = Some(frame)
            }
            Ok(Err(_)) => self.offer_retry(),
            Err(mpsc::TryRecvError::Empty) => self.late = Some(rx),
            _ => {}
        }
    }
}
