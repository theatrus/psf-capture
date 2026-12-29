//! Temporary pauses belong to an identified run. Rules are read again
//! before planning work and before the exposure's final focus check.

use super::{ExposureRuns, rejected};
use capture_device::{DeviceError, frame::now_ms, operator};
use capture_types::{
    ExposureStage, JournalRecord, PausePolicy, PolicyHold, PolicyRun, ReleasePolicy, RunPolicy,
};
use uuid::Uuid;

pub enum Edit {
    Pause(PausePolicy),
    Resume(ReleasePolicy),
    Expire(ReleasePolicy),
}

impl Edit {
    pub fn run(&self) -> &PolicyRun {
        match self {
            Self::Pause(q) => &q.run,
            Self::Resume(q) | Self::Expire(q) => &q.run,
        }
    }
}

impl ExposureRuns {
    pub fn local_policy(&self, edit: &Edit) -> Result<Vec<PolicyHold>, DeviceError> {
        let scope = edit.run();
        let changed = self.change(&scope.camera, |kept| {
            let run = &mut kept.run;
            if scope.plan
                || run.started_at_ms != scope.started_at_ms
                || matches!(run.stage, ExposureStage::Ending {})
            {
                return Err(rejected("Run changed. Check the camera"));
            }
            let request = &run.request;
            let dither = super::has_dither(request);
            let drift = request.center_on.is_some();
            if !request
                .steps
                .iter()
                .any(|s| s.image_type == capture_types::ImageType::Light)
            {
                return Err(rejected("No lights in this run"));
            }
            self.edit_policy(&mut run.policy_holds, edit, dither, drift)?;
            Ok(false)
        })?;
        Ok(changed.policy_holds)
    }

    /// The caller holds the matching run lock. Only deliberate additions
    /// depend on a working journal. Re-enabling a rule always takes effect.
    pub fn edit_policy(
        &self,
        holds: &mut Vec<PolicyHold>,
        edit: &Edit,
        dither: bool,
        drift: bool,
    ) -> Result<(), DeviceError> {
        let scope = edit.run();
        match edit {
            Edit::Pause(q) => {
                if !(1..=43_200).contains(&q.seconds) {
                    return Err(rejected("Use 1 s to 12 h"));
                }
                let reason = q.reason.as_deref().map(str::trim).filter(|s| !s.is_empty());
                if reason
                    .is_some_and(|s| s.chars().count() > 120 || s.chars().any(char::is_control))
                {
                    return Err(rejected("Use up to 120 characters on one line"));
                }
                let triggers = self
                    .focus
                    .triggers()
                    .into_iter()
                    .find(|t| t.request.camera == scope.camera);
                let available = match q.policy {
                    RunPolicy::Dither => dither,
                    RunPolicy::Drift => drift,
                    RunPolicy::Autofocus => triggers.is_some_and(|t| t.any()),
                    RunPolicy::Temperature => triggers.is_some_and(|t| t.degrees.is_some()),
                    RunPolicy::Elapsed => triggers.is_some_and(|t| t.minutes.is_some()),
                    RunPolicy::Filter => triggers.is_some_and(|t| t.filter),
                    RunPolicy::Hfr => triggers.is_some_and(|t| t.hfr_percent.is_some()),
                };
                if !available {
                    return Err(rejected("This rule is off"));
                }
                let since_ms = now_ms();
                if q.policy.paused(holds, since_ms) {
                    return Err(rejected("Rule already paused"));
                }
                let hold = PolicyHold {
                    id: Uuid::new_v4().to_string(),
                    policy: q.policy,
                    actor: operator::current(),
                    since_ms,
                    until_ms: since_ms + u64::from(q.seconds) * 1000,
                    reason: reason.map(str::to_owned),
                };
                self.rig
                    .record(JournalRecord::PolicyPaused {
                        run: scope.clone(),
                        hold: hold.clone(),
                    })
                    .map_err(|e| DeviceError::Storage(e.to_string()))?;
                holds.retain(|h| h.policy != q.policy);
                holds.push(hold);
            }
            Edit::Resume(q) | Edit::Expire(q) => {
                let index = holds
                    .iter()
                    .position(|h| h.id == q.id)
                    .ok_or_else(|| rejected("Policy pause ended"))?;
                let hold = holds.remove(index);
                let record = JournalRecord::PolicyResumed {
                    run: scope.clone(),
                    policy: hold.policy,
                    expired: matches!(edit, Edit::Expire(_)),
                    actor: operator::current(),
                };
                if let Err(e) = self.rig.record(record) {
                    tracing::error!(error=%e,"recording policy resume");
                }
            }
        }
        Ok(())
    }
}
