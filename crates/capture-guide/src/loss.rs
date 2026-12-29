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

/// Keep just the three latest real losses, even across reacquisitions.
#[derive(Default)]
pub(super) struct History(std::collections::VecDeque<(u64, u64, Option<u64>)>);

impl History {
    pub(super) fn start(&mut self, session: u64, at: u64) {
        self.0.push_front((session, at, None));
        self.0.truncate(3);
    }

    pub(super) fn end(&mut self, session: u64, at: u64) {
        if let Some((id, _, end)) = self.0.front_mut()
            && *id == session
        {
            end.get_or_insert(at);
        }
    }

    fn obscured(&self, since: u64, at: u64, active: Option<u64>) -> bool {
        let mut recent = 0;
        for &(id, start, end) in &self.0 {
            if start < since || start > at {
                continue;
            }
            if start >= at.saturating_sub(300_000) {
                recent += 1;
            }
            let until = end.or_else(|| (active == Some(id)).then_some(at));
            if until.is_some_and(|t| t.saturating_sub(start) >= 30_000) {
                return true;
            }
        }
        recent >= 3
    }
}

impl Guider {
    /// Excludes acquisition, dithers, settling and off-axis focus holds.
    pub fn obscured_since(&self, since: u64) -> bool {
        let active = self
            .latest()
            .filter(|g| matches!(g.stage, GuideStage::StarLost {}))
            .map(|g| g.started_at_ms);
        self.shared
            .losses
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .obscured(since, now_ms(), active)
    }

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
                    GuideStage::Ended {} | GuideStage::Held { .. } => return Loss::Stopped,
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

#[cfg(test)]
mod tests {
    use super::History;

    #[test]
    fn cloud_loss_counts_distinct_occurrences_and_full_durations() {
        let mut h = History::default();
        h.start(1, 1000);
        assert!(!h.obscured(0, 30_999, Some(1)));
        assert!(!h.obscured(0, 31_000, Some(2)));
        assert!(h.obscured(0, 31_000, Some(1)));
        h.end(1, 1100);
        h.start(2, 50_000);
        h.end(2, 50_200);
        assert!(!h.obscured(0, 300_000, None));
        h.start(2, 300_000);
        assert!(h.obscured(0, 301_000, None));
        assert!(!h.obscured(0, 301_001, None));
        assert!(!h.obscured(301_000, 401_001, Some(2)));
    }
}
