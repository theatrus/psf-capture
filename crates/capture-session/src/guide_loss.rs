//! Follow a single guide session while a light is on the sensor. A
//! policy abort is scoped to that light. A device abort still wins.

use super::*;
use capture_device::{Interrupt, Metadata};
use capture_guide::Loss;
use capture_types::{FrameSummary, GuideLoss, RunGuiding};
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Default)]
pub(super) struct Protection {
    active: Option<(u64, GuideLoss)>,
    pending: Option<Loss>,
    owned: bool,
    attempts: u32,
}

impl Operations {
    /// Initial guiding, or recovery before selecting the next light.
    pub async fn guide(&mut self, guide: &RunGuiding) -> Result<bool, Miss> {
        self.guide_field(guide, None).await
    }

    pub(crate) async fn guide_field(
        &mut self,
        guide: &RunGuiding,
        on: Option<&CenterOn>,
    ) -> Result<bool, Miss> {
        let field = if guide.follow_target {
            let on = on.ok_or_else(|| Miss::Pause("Choose a moving target".into()))?;
            self.pointing
                .position_at(on, now_ms())
                .map_err(|e| Miss::Pause(e.to_string()))?;
            Some(
                self.pointing
                    .ephemeris(on)?
                    .ok_or_else(|| Miss::Pause("Refresh target positions".into()))?,
            )
        } else {
            None
        };
        let policy = guide.loss.unwrap_or_default();
        let ready = match self.protection.pending {
            Some(Loss::Aborted) => return Err(stopped()),
            Some(Loss::Stopped) => {
                if let Some(g) = self.own_guiding()
                    && let GuideStage::Held { reason } = g.stage
                {
                    return Err(Miss::Pause(reason));
                }
                return Err(Miss::Pause("Someone stopped the guiding".into()));
            }
            Some(_) => {
                self.recover_star(&guide.settings, policy.retries, field.as_ref())
                    .await?
            }
            None => self.guide_once(&guide.settings, field.as_ref()).await?,
        };
        if ready {
            let current = self
                .guider
                .latest()
                .filter(|g| matches!(g.stage, GuideStage::Guiding {}))
                .ok_or_else(|| Miss::Pause("Check guiding".into()))?;
            if current.motion.is_some() || field.is_some() {
                let active = current
                    .motion
                    .as_ref()
                    .filter(|m| m.camera_px_hour.is_some());
                if Some(current.started_at_ms) != self.guided
                    || !self.guider.last_settled()
                    || field.is_none()
                    || active.map(|m| m.table.as_str()) != field.as_ref().map(|t| t.id())
                {
                    return Err(Miss::Pause("Check moving target guiding".into()));
                }
            }
            // A manual session can have a looser policy. Never replace
            // another operator's guide session or silently use its bad calibration.
            if guide.settings.poor_calibration.unwrap_or_default()
                != capture_types::CalibrationPolicy::Warn
                && let Some(problem) = current
                    .calibration
                    .as_ref()
                    .and_then(|c| c.problem.as_deref())
            {
                return Err(Miss::Pause(format!("Recalibrate guider · {problem}")));
            }
            self.protection.owned = self.guided == Some(current.started_at_ms);
            self.protection.active = Some((current.started_at_ms, policy));
            self.protection.pending = None;
        }
        Ok(ready)
    }

    async fn recover_star(
        &mut self,
        settings: &GuideSettings,
        retries: u32,
        field: Option<&Arc<capture_astro::ephemeris::Ephemeris>>,
    ) -> Result<bool, Miss> {
        let Some((session, _)) = self.protection.active else {
            return Err(Miss::Pause("Check guiding".into()));
        };
        let mut why = String::from("Guide star lost");
        let timeout = Duration::from_secs_f64(
            15. + settings.seconds * 60. + f64::from(settings.settle_within_seconds),
        );
        while self.protection.attempts < retries {
            self.check()?;
            if self.wanted() != Wanted::Frames {
                return Ok(false);
            }
            let latest = self.guider.latest();
            if let Some(g) = &latest
                && (Some(g.started_at_ms) == self.guided || session == g.started_at_ms)
                && matches!(g.stage, GuideStage::Ended {} | GuideStage::Stopped {})
            {
                return Err(Miss::Pause("Someone stopped the guiding".into()));
            }
            self.protection.attempts += 1;
            // An operator's own guider can recover its lock. Do not
            // replace it or take ownership of it.
            if self.guided.is_none() && latest.as_ref().is_some_and(|g| !g.stage.ended()) {
                let result = tokio::time::timeout(timeout, self.guider.resettle(session)).await;
                match result {
                    Ok(Ok(())) => return Ok(true),
                    Ok(Err(e)) => return Err(Miss::Pause(e.to_string())),
                    Err(_) => return Err(Miss::Pause("Guide recovery timed out".into())),
                }
            }
            // Recentring after a slew may have released our old session.
            if !self.protection.owned
                && self.guided.is_none()
                && latest.as_ref().is_some_and(|g| g.started_at_ms == session)
            {
                return Err(Miss::Pause("Restart the guide camera".into()));
            }
            self.stop_guiding().await;
            if self.wanted() != Wanted::Frames {
                return Ok(false);
            }
            let result = tokio::time::timeout(timeout, self.guide_once(settings, field)).await;
            match result {
                Ok(Ok(true)) if self.guider.last_settled() => return Ok(true),
                Ok(Ok(false)) => return Ok(false),
                Ok(Err(Miss::Pause(reason))) => return Err(Miss::Pause(reason)),
                Ok(Err(Miss::Failed(e))) => why = e.to_string(),
                _ => why = "Guiding did not settle".into(),
            }
        }
        Err(Miss::Pause(format!(
            "{why}. Check guiding after {} retries",
            self.protection.attempts
        )))
    }

    /// None means the camera confirmed an intentional policy abort.
    /// Any successful receipt wins over a loss near shutter close.
    pub async fn expose(
        &mut self,
        seconds: f64,
        image_type: ImageType,
        object: Option<String>,
        metadata: Option<Metadata>,
        settings: Option<capture_types::ExposureSettings>,
        holds: &[capture_types::PolicyHold],
    ) -> Result<Option<FrameSummary>, DeviceError> {
        let mut wanted = self.wanted.clone();
        if *wanted.borrow() != Wanted::Frames {
            return Ok(None);
        }
        let command = DeviceCommand::Expose {
            settings,
            seconds,
            image_type,
            save: !metadata
                .as_ref()
                .and_then(|m| m.flat.as_ref())
                .is_some_and(|gate| gate.probe),
            object,
        };
        let active = self
            .protection
            .active
            .filter(|_| image_type == ImageType::Light);
        let cancel = Interrupt::default();
        let affected = Arc::new(AtomicBool::new(false));
        let mut metadata = metadata.unwrap_or_default();
        if image_type == ImageType::Light
            && metadata.target.is_some()
            && let Some(lock) = &self.rotation
        {
            if self.turned() {
                return Err(DeviceError::Rejected(
                    "Rotator moved. Recenter first".into(),
                ));
            }
            metadata.sky_angles = Some((lock.required.degrees, lock.measured));
        }
        metadata.cancel_light = Some(cancel.clone());
        if active.is_some() {
            metadata.guide_lost = Some(affected.clone());
        }
        let taken =
            self.focus
                .command_for_run(&self.camera, command, self.stops, Some(metadata), holds);
        tokio::pin!(taken);
        let loss = async {
            if let Some((session, policy)) = active {
                let grace = Duration::from_secs_f64(policy.after_seconds);
                (self.guider.lost(session, grace).await, policy.interrupt)
            } else {
                std::future::pending().await
            }
        };
        tokio::pin!(loss);
        let mut monitoring = active.is_some();
        // Keep listening for a hold after a non-interrupting guide loss.
        // A completed frame wins over a concurrent request to interrupt.
        let result = loop {
            tokio::select! {
                biased;
                frame = &mut taken => break frame,
                () = async { let _ = wanted.wait_for(|w| *w == Wanted::Interrupt).await; } => {
                    cancel.raise();
                    break taken.await;
                }
                (loss, stop) = &mut loss, if monitoring => {
                    monitoring = false;
                    self.protection.pending = Some(loss);
                    affected.store(true, Ordering::Release);
                    if stop {cancel.raise();}
                }
            }
        };
        match result {
            Ok(Some(frame)) => {
                if active.is_some() && self.protection.pending.is_none() {
                    self.protection.attempts = 0;
                }
                Ok(Some(frame))
            }
            Ok(None) => Err(DeviceError::Failed("The camera returned no frame".into())),
            Err(DeviceError::Aborted(_))
                if cancel.is_raised() && self.camera().stops() == self.stops =>
            {
                Ok(None)
            }
            Err(error) => Err(error),
        }
    }
}
