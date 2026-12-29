//! Both kinds of run use one rule editor. A deadline wakes the UI even if
//! the camera sits idle. A superseded timer can only release its own ID.

use super::{Director, rejected, report};
use capture_device::DeviceError;
use capture_session::policy::Edit;
use capture_types::{DeviceId, PausePolicy, PlanStage, PolicyHold, ReleasePolicy, RunPolicy};
use std::sync::Arc;
use std::time::Duration;

// Repeated edits on a camera must not leave twelve hours of timers behind.
pub(super) struct Timer {
    camera: DeviceId,
    plan: bool,
    policy: RunPolicy,
    id: String,
    task: tokio::task::AbortHandle,
}

impl Director {
    fn edit_policy(&self, edit: Edit) -> Result<Vec<PolicyHold>, DeviceError> {
        let s = &self.shared;
        let scope = edit.run();
        if !scope.plan {
            return s.runs.local_policy(&edit);
        }
        let mut now = s.lock();
        let settings = &now.kept.settings;
        if report::camera(&s.rig, settings).as_ref() != Some(&scope.camera) {
            return Err(rejected("Check the plan camera"));
        }
        let dither = settings.mount_dither.is_some()
            || settings.guide.as_ref().is_some_and(|g| g.dither.is_some());
        let run = now
            .run
            .as_mut()
            .filter(|r| {
                !r.stage.ended()
                    && r.started_at_ms == scope.started_at_ms
                    && !(matches!(edit, Edit::Pause(_))
                        && matches!(r.stage, PlanStage::Stopping {} | PlanStage::Finishing {}))
            })
            .ok_or_else(|| rejected("Plan changed. Check the run"))?;
        s.runs
            .edit_policy(&mut run.policy_holds, &edit, dither, true)?;
        let holds = run.policy_holds.clone();
        drop(now);
        s.publish();
        Ok(holds)
    }

    pub fn pause_policy(&self, request: PausePolicy) -> Result<Vec<PolicyHold>, DeviceError> {
        let mut timers = self
            .shared
            .policy_timers
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let run = request.run.clone();
        let policy = request.policy;
        let plan = run.plan;
        let camera = run.camera.clone();
        let duration = Duration::from_secs(u64::from(request.seconds));
        let holds = self.edit_policy(Edit::Pause(request))?;
        let id = holds.last().expect("new pause").id.clone();
        timers.retain(|t| {
            if t.camera == camera && t.plan == plan && t.policy == policy {
                t.task.abort();
                return false;
            }
            !t.task.is_finished()
        });
        let weak = Arc::downgrade(&self.shared);
        let mut closing = self.shared.closing.subscribe();
        let until = tokio::time::Instant::now() + duration;
        let expiry = ReleasePolicy {
            run,
            id: id.clone(),
        };
        let task = tokio::spawn(async move {
            tokio::select! {
                _=closing.wait_for(|closed|*closed)=>{},
                _=tokio::time::sleep_until(until)=>{
                    if let Some(shared)=weak.upgrade(){
                        let _ = Director{shared}.edit_policy(Edit::Expire(expiry));
                    }
                }
            }
        })
        .abort_handle();
        timers.push(Timer {
            camera,
            plan,
            policy,
            id,
            task,
        });
        Ok(holds)
    }

    pub fn release_policy(&self, request: ReleasePolicy) -> Result<Vec<PolicyHold>, DeviceError> {
        let mut timers = self
            .shared
            .policy_timers
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let id = request.id.clone();
        let holds = self.edit_policy(Edit::Resume(request))?;
        if let Some(i) = timers.iter().position(|t| t.id == id) {
            timers.swap_remove(i).task.abort();
        }
        Ok(holds)
    }
}
