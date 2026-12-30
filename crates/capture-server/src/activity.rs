//! A bounded summary for status indicators. Reads only in-memory state.
//! It is never consulted by the motion, exposure or restart gates.
use crate::{ApiResponse, AppState, ok};
use axum::extract::State;
use capture_types::{Activity, ExposureStage, PlanStage, SafetyVerdict};

pub(super) async fn status(State(s): State<AppState>) -> ApiResponse<Activity> {
    let mut activity = s
        .checkpoints
        .as_ref()
        .map(|c| c.activity())
        .unwrap_or_default();
    let safety = s.safety.state();
    activity.safety_hold = safety.acting
        || safety.blocked.is_some()
        || safety.trouble.is_some()
        || matches!(
            safety.verdict,
            SafetyVerdict::Unsafe { .. } | SafetyVerdict::Settling { .. }
        );
    activity.equipment_busy = s
        .rig
        .summaries()
        .iter()
        .any(|d| d.running.is_some() || d.held_by.is_some());
    for run in s.exposures.latest() {
        local(&mut activity, run.stage);
    }
    if let Some(run) = s.director.state().run {
        managed(&mut activity, run.stage);
    }
    ok(activity)
}

fn local(summary: &mut Activity, stage: ExposureStage) {
    use ExposureStage::*;
    match stage {
        Done {} | Ended {} | Limited { .. } => {}
        Running {} | Dithering {} | FindingFlat { .. } => summary.active += 1,
        AwaitingFlip { .. } | Cooling { .. } | Retrying { .. } => summary.waiting += 1,
        Pausing {} => summary.pausing += 1,
        Paused { .. } => summary.paused += 1,
        Ending {} => summary.finishing += 1,
    }
}

fn managed(summary: &mut Activity, stage: PlanStage) {
    use PlanStage::*;
    match stage {
        Done { .. } | Stopped { .. } => {}
        Working { .. } => summary.active += 1,
        AwaitingFlip { .. } | Cooling { .. } | Waiting { .. } | Retrying { .. } => {
            summary.waiting += 1
        }
        Pausing {} => summary.pausing += 1,
        Paused { .. } => summary.paused += 1,
        Finishing {} | Stopping {} => summary.finishing += 1,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distinguishes_a_pause_request_from_a_pause_and_ignores_old_runs() {
        let mut summary = Activity::default();
        local(
            &mut summary,
            ExposureStage::Paused {
                reason: Some("private".into()),
            },
        );
        local(&mut summary, ExposureStage::Running {});
        local(&mut summary, ExposureStage::Done {});
        local(
            &mut summary,
            ExposureStage::Limited {
                reason: "private".into(),
            },
        );
        managed(&mut summary, PlanStage::Pausing {});
        managed(&mut summary, PlanStage::AwaitingFlip { at_ms: 10 });
        managed(&mut summary, PlanStage::Stopping {});
        managed(
            &mut summary,
            PlanStage::Stopped {
                reason: "private".into(),
            },
        );
        assert_eq!(
            summary,
            Activity {
                active: 1,
                waiting: 1,
                pausing: 1,
                paused: 1,
                finishing: 1,
                ..Default::default()
            }
        );
        assert!(!serde_json::to_string(&summary).unwrap().contains("private"));
    }
}
