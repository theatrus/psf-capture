//! A target visit survives filter changes, recentering and manual pause.
//! Keep it separate from the last place the mount was known to point.
use super::*;
use capture_types::RoutineHook::*;

pub(super) struct Boundaries {
    stamp: u64,
    pub(super) started: bool,
    waiting: bool,
    visiting: Option<Visit>,
}

struct Visit {
    id: String,
    ready: bool,
}

impl Boundaries {
    pub(super) fn new(stamp: u64) -> Self {
        Self {
            stamp,
            started: false,
            waiting: false,
            visiting: None,
        }
    }
}

impl Session {
    fn permitted(&self) -> bool {
        self.ops.wanted() == Wanted::Frames
            && !self.ops.overruled()
            && !self.ops.safety().state().acting
            && capture_safety::refuses(&self.ops.safety().verdict(), self.attended).is_none()
    }

    /// A failed checklist needs a person. Retrying it as a transient
    /// exposure failure could repeat work or skip a required check.
    async fn boundary(&mut self, hook: capture_types::RoutineHook) -> Result<bool, Miss> {
        if !self.ops.has_hook(hook) {
            return Ok(true);
        }
        if !self.permitted() || now_ms() >= self.night.dawn_ms {
            return Ok(false);
        }
        let result = self
            .ops
            .hook_until(
                hook,
                self.boundaries.stamp,
                &self.policy_holds(),
                Some(self.night.dawn_ms),
            )
            .await;
        if !self.permitted() || now_ms() >= self.night.dawn_ms {
            return Ok(false);
        }
        if let Err(e) = result {
            self.shared.pause_for(Some(e.to_string()))?;
            return Ok(false);
        }
        Ok(true)
    }

    pub(super) async fn start_routines(&mut self) -> Result<bool, Miss> {
        if !self.boundaries.started && self.permitted() {
            if !self.boundary(SessionStart).await? {
                return Ok(false);
            }
            self.boundaries.started = true;
        }
        Ok(true)
    }

    async fn leave_target(&mut self) -> Result<bool, Miss> {
        // Consume the visit before publishing results. A failed exit
        // check can hold the next target, never replay the last one.
        if self.boundaries.visiting.take().is_some_and(|v| v.ready) {
            return self.boundary(AfterEachTarget).await;
        }
        Ok(true)
    }

    pub(super) async fn begin_wait(&mut self) -> Result<bool, Miss> {
        if !self.boundaries.waiting && self.boundaries.started && self.permitted() {
            if !self.leave_target().await? || !self.boundary(BeforeWait).await? {
                return Ok(false);
            }
            self.boundaries.waiting = true;
        }
        Ok(true)
    }

    /// Re-evaluate the same decision (including a requested skip) after
    /// a list ran. No old decision authorizes a new preparation.
    pub(super) async fn visit(
        &mut self,
        work: &Work,
        goal: &str,
        skip: Option<&str>,
    ) -> Result<bool, Miss> {
        let target = self.wrote(work.goal(goal))?.target.id.clone();
        let mut recheck = false;
        if self.boundaries.waiting {
            if !self.boundary(AfterWait).await? {
                return Ok(false);
            }
            recheck |= self.ops.has_hook(AfterWait);
            self.boundaries.waiting = false;
        }
        if self
            .boundaries
            .visiting
            .as_ref()
            .is_none_or(|v| v.id != target)
        {
            if !self.leave_target().await? || !self.boundary(BeforeNewTarget).await? {
                return Ok(false);
            }
            recheck |= self.ops.has_hook(AfterEachTarget) || self.ops.has_hook(BeforeNewTarget);
            self.boundaries.visiting = Some(Visit {
                id: target,
                ready: false,
            });
        }
        if recheck {
            let (now, dawn) = self.times();
            let next = self.wrote(work.next(now, dawn, skip))?;
            if !matches!(next, Decision::Acquire {goal_id, ..} if goal_id == goal) {
                return Ok(false);
            }
        }
        Ok(self.ops.wanted() == Wanted::Frames)
    }

    pub(super) async fn at_target(&mut self) -> Result<bool, Miss> {
        if self.boundaries.visiting.as_ref().is_some_and(|v| !v.ready) {
            if !self.boundary(AfterNewTarget).await? {
                return Ok(false);
            }
            if let Some(visit) = &mut self.boundaries.visiting {
                visit.ready = true;
            }
        }
        Ok(true)
    }

    pub(super) async fn light_saved(&mut self, work: &Work, target: &str) -> Result<(), Miss> {
        if self.ops.wanted() == Wanted::Frames
            && self.boundary(AfterEachExposure).await?
            && self.ops.has_hook(AfterTargetComplete)
            && self.wrote(work.target_covered(target))?
        {
            self.boundary(AfterTargetComplete).await?;
        }
        Ok(())
    }

    /// Only normal completion gets exit hooks. Parking and the request
    /// to close the roof have priority over all remaining optional work.
    pub(super) async fn finish_routines(&mut self) {
        let visiting = self.boundaries.visiting.as_ref().is_some_and(|v| v.ready);
        for (due, hook) in [
            (visiting, AfterEachTarget),
            (self.boundaries.waiting, AfterWait),
            (true, SessionEnd),
        ] {
            if due
                && self.permitted()
                && let Err(e) = self
                    .ops
                    .hook(hook, self.boundaries.stamp, &self.policy_holds())
                    .await
            {
                tracing::warn!(error = %e, "End of plan routine failed");
                break;
            }
        }
    }
}
