//! Off-axis guiding sees the same focus sweep as the main camera.
//! Keep the same guider, lock point, calibration and owner throughout.

use super::*;
use std::time::Duration;

fn stopped() -> DeviceError {
    DeviceError::Aborted("Guiding stopped during autofocus".into())
}

/// Bound to one live session. Never starts a new guiding job, including
/// if a person stopped the old one and is already guiding again.
pub struct FocusHold {
    shared: Arc<Shared>,
    identity: Arc<()>,
    handle: Handle,
    end: EndClaim,
    settings: GuideSettings,
    before: u64,
    released: bool,
}

impl Guider {
    pub async fn hold_for_focus(&self, main: &DeviceId) -> Result<Option<FocusHold>, DeviceError> {
        let Some(mount) = self.rig.behind(main, DeviceClass::Mount) else {
            return Ok(None);
        };
        let mut hold = {
            let live = self.shared.lock();
            let Some(live) = live.as_ref() else {
                return Ok(None);
            };
            let now = self.shared.now.borrow();
            let Some(guiding) = now.guiding.as_ref() else {
                return Ok(None);
            };
            let settings = &guiding.request.settings;
            if !settings.off_axis || &guiding.mount != mount.id() {
                return Ok(None);
            }
            if live.asked {
                return Err(stopped());
            }
            if !matches!(guiding.stage, GuideStage::Guiding {}) {
                return rejected("Wait for guiding to settle before autofocus");
            }
            FocusHold {
                shared: self.shared.clone(),
                identity: live.identity.clone(),
                handle: live.guider.clone().ok_or_else(stopped)?,
                end: live.end.clone(),
                settings: settings.clone(),
                before: now.settles,
                released: false,
            }
        };
        hold.pause().await?;
        Ok(Some(hold))
    }
}

impl FocusHold {
    fn active(&self) -> bool {
        self.shared
            .lock()
            .as_ref()
            .is_some_and(|l| !l.asked && Arc::ptr_eq(&self.identity, &l.identity))
    }

    async fn call(&self, command: Command) -> Result<(), DeviceError> {
        if !self.active() {
            return Err(stopped());
        }
        let handle = self.handle.clone();
        // Calls are answered between guide frames. Never block the async
        // runtime or leave a timed-out command free to restart a guider.
        let task = tokio::task::spawn_blocking(move || handle.call(command));
        tokio::time::timeout(Duration::from_secs_f64(self.settings.seconds + 10.), task)
            .await
            .map_err(|_| DeviceError::Failed("Guide camera timeout".into()))?
            .map_err(|_| stopped())?
            .map_err(|e| DeviceError::Failed(format!("Guide command failed. {e}")))?;
        if !self.active() {
            return Err(stopped());
        }
        Ok(())
    }

    async fn pause(&mut self) -> Result<(), DeviceError> {
        self.call(Command::SetPaused {
            paused: true,
            full: true,
        })
        .await?;
        let mut changes = self.shared.now.subscribe();
        let paused = tokio::time::timeout(
            Duration::from_secs(5),
            changes.wait_for(|now| {
                now.guiding
                    .as_ref()
                    .is_none_or(|g| g.stage.ended() || matches!(g.stage, GuideStage::Focusing {}))
            }),
        )
        .await
        .map_err(|_| DeviceError::Failed("Guide pause timeout".into()))?
        .map_err(|_| stopped())?
        .guiding
        .as_ref()
        .is_some_and(|g| matches!(g.stage, GuideStage::Focusing {}));
        if !paused || !self.active() {
            return Err(stopped());
        }
        Ok(())
    }

    pub async fn resume(mut self) -> Result<(), DeviceError> {
        self.call(Command::SetPaused {
            paused: false,
            full: true,
        })
        .await?;
        self.call(Command::Guide {
            settle: settle(&self.settings),
            recalibrate: false,
            roi: None,
        })
        .await?;
        let mut changes = self.shared.now.subscribe();
        let wait = Duration::from_secs_f64(
            f64::from(self.settings.settle_within_seconds) + self.settings.seconds * 2. + 5.,
        );
        let settled = tokio::time::timeout(
            wait,
            changes.wait_for(|now| {
                now.guiding.as_ref().is_none_or(|g| {
                    g.stage.ended()
                        || (now.settles > self.before
                            && (!now.settled || matches!(g.stage, GuideStage::Guiding {})))
                })
            }),
        )
        .await
        .map_err(|_| DeviceError::Failed("Guide star lost after autofocus".into()))?
        .map_err(|_| stopped())?
        .clone();
        if !self.active() || settled.guiding.as_ref().is_none_or(|g| g.stage.ended()) {
            return Err(stopped());
        }
        if !settled.settled {
            return Err(DeviceError::Failed(
                "Guiding did not settle after autofocus".into(),
            ));
        }
        self.released = true;
        Ok(())
    }
}

impl Drop for FocusHold {
    fn drop(&mut self) {
        // A failed or cancelled task must never leave the guider locked
        // in a hidden pause. This token belongs only to the old claim.
        if !self.released {
            self.end.cancel();
        }
    }
}
