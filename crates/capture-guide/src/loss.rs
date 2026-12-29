//! A temporary blip can clear before the exposure policy takes effect.
//! An operator stop is never interpreted as permission to start again.

use super::*;
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Loss {
    Star,
    Camera,
    Aborted,
    Stopped,
}

impl Guider {
    /// Observe this session alone. Changes of guide frame do not reset
    /// the grace period. A good step clears it.
    pub async fn lost(&self, session: u64, grace: Duration) -> Loss {
        let mut changes = self.shared.now.subscribe();
        loop {
            let wait = {
                let state = changes.borrow_and_update();
                let Some(g) = state
                    .guiding
                    .as_ref()
                    .filter(|g| g.started_at_ms == session)
                else {
                    return Loss::Stopped;
                };
                match g.stage {
                    GuideStage::StarLost {} => {
                        let elapsed = Duration::from_millis(
                            now_ms().saturating_sub(g.lost_since_ms.unwrap_or_default()),
                        );
                        if elapsed >= grace {
                            return Loss::Star;
                        }
                        Some(grace.saturating_sub(elapsed))
                    }
                    GuideStage::Failed { .. } => return Loss::Camera,
                    GuideStage::Stopped {} => return Loss::Aborted,
                    GuideStage::Ended {} => return Loss::Stopped,
                    _ => None,
                }
            };
            if let Some(wait) = wait {
                tokio::select! {
                    _=changes.changed()=>{},
                    ()=tokio::time::sleep(wait)=>{}
                }
            } else if changes.changed().await.is_err() {
                return Loss::Stopped;
            }
        }
    }

    /// Keep a guiding session somebody else owns. A successful
    /// re-acquisition must produce a fresh, successful settle report.
    pub async fn resettle(&self, session: u64) -> Result<(), DeviceError> {
        let (handle, settings, settles) = {
            let live = self.shared.lock();
            let live = live.as_ref().filter(|l| !l.asked).ok_or_else(stopped)?;
            let now = self.shared.now.borrow();
            let g = now
                .guiding
                .as_ref()
                .filter(|g| g.started_at_ms == session && !g.stage.ended())
                .ok_or_else(stopped)?;
            (
                live.guider.clone().ok_or_else(stopped)?,
                g.request.settings.clone(),
                now.settles,
            )
        };
        let mut changes = self.shared.now.subscribe();
        let command = Command::Guide {
            settle: settle(&settings),
            recalibrate: false,
            roi: None,
        };
        let job = tokio::task::spawn_blocking(move || handle.call(command));
        job.await
            .map_err(|_| stopped())?
            .map_err(|e| DeviceError::Failed(e.to_string()))?;
        let now = changes
            .wait_for(|now| {
                now.guiding.as_ref().is_none_or(|g| {
                    g.started_at_ms != session || g.stage.ended() || now.settles > settles
                })
            })
            .await
            .map_err(|_| stopped())?;
        if !now.guiding.as_ref().is_some_and(|g| {
            g.started_at_ms == session && matches!(g.stage, GuideStage::Guiding {})
        }) || !now.settled
        {
            return Err(DeviceError::Failed("Guide star did not settle".into()));
        }
        Ok(())
    }

    pub fn last_settled(&self) -> bool {
        self.shared.now.borrow().settled
    }
}

fn stopped() -> DeviceError {
    DeviceError::Aborted("Guiding stopped".into())
}
