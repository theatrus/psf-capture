//! Convert current state transitions to a fixed vocabulary. Never forward
//! event bodies, target names, account identifiers, paths or error text.
use capture_types::{
    AutofocusStage, Connection, DeviceId, EventKind, ExposureStage, GuideStage, JournalRecord,
    Outcome, PlanStage, RoutineStage, SafetyVerdict,
};
use serde::Serialize;
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Level {
    Fault,
    Hold,
    Clear,
    Done,
    Test,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub(super) struct Notice {
    pub(super) level: Level,
    pub(super) title: &'static str,
    action: &'static str,
    page: &'static str,
}

pub(super) const fn notice(
    level: Level,
    title: &'static str,
    action: &'static str,
    page: &'static str,
) -> Notice {
    Notice {
        level,
        title,
        action,
        page,
    }
}

#[derive(Default)]
pub(super) struct Edges {
    seen: HashMap<Subject, (u64, Option<Notice>)>,
}

#[derive(PartialEq, Eq, Hash)]
enum Subject {
    Local(DeviceId),
    Plan,
    Guide,
    Safety,
    Device(DeviceId),
    Automation,
    Recovery,
}

impl Edges {
    fn edge(
        &mut self,
        subject: Subject,
        start: u64,
        current: Option<Notice>,
        recovered: Option<Notice>,
    ) -> Option<Notice> {
        let (same, old) = match self.seen.insert(subject, (start, current)) {
            Some((when, old)) => (when == start, old),
            None => (false, None),
        };
        if same && old == current {
            return None;
        }
        current.or_else(|| {
            if same && old.is_some_and(|n| matches!(n.level, Level::Fault | Level::Hold)) {
                recovered
            } else {
                None
            }
        })
    }

    pub(super) fn observe(&mut self, event: &EventKind) -> Option<Notice> {
        use Level::{Clear, Done, Fault, Hold};
        match event {
            EventKind::Device { device } => {
                let change = match device.connection {
                    Connection::Lost { .. } => {
                        Some(notice(Fault, "Device lost", "Check devices", "devices"))
                    }
                    Connection::Faulted { .. } => {
                        Some(notice(Fault, "Device fault", "Check devices", "devices"))
                    }
                    Connection::Connecting => return None,
                    Connection::Connected => None,
                };
                self.edge(
                    Subject::Device(device.id.clone()),
                    0,
                    change,
                    Some(notice(
                        Clear,
                        "Device reconnected",
                        "Check devices",
                        "devices",
                    )),
                )
            }
            EventKind::ExposureRun { run } => {
                let change = match &run.stage {
                    ExposureStage::Done {} => {
                        Some(notice(Done, "Run complete", "Review frames", "run"))
                    }
                    ExposureStage::Limited { .. } => {
                        Some(notice(Hold, "Run limit", "Check run", "run"))
                    }
                    _ if run.cloud.is_some() => {
                        Some(notice(Hold, "Cloud hold", "Check sky", "run"))
                    }
                    ExposureStage::Paused { reason: Some(_) } => {
                        Some(notice(Hold, "Run paused", "Review hold", "run"))
                    }
                    ExposureStage::Running {} => None,
                    _ => return None,
                };
                self.edge(
                    Subject::Local(run.request.camera.clone()),
                    run.started_at_ms,
                    change,
                    Some(notice(Clear, "Run resumed", "View run", "run")),
                )
            }
            EventKind::Director { director } => {
                let run = director.run.as_ref()?;
                let change = match &run.stage {
                    PlanStage::Done { .. } => {
                        Some(notice(Done, "Plan complete", "Review frames", "run"))
                    }
                    PlanStage::Stopped { .. } => {
                        Some(notice(Hold, "Plan stopped", "Check plan", "plan"))
                    }
                    _ if run.cloud.is_some() => {
                        Some(notice(Hold, "Cloud hold", "Check sky", "run"))
                    }
                    PlanStage::Paused { reason: Some(_) } => {
                        Some(notice(Hold, "Plan paused", "Review hold", "run"))
                    }
                    PlanStage::Working { .. } => None,
                    _ => return None,
                };
                self.edge(
                    Subject::Plan,
                    run.started_at_ms,
                    change,
                    Some(notice(Clear, "Plan resumed", "View run", "run")),
                )
            }
            EventKind::Guiding { guiding } => {
                let change = match guiding.stage {
                    GuideStage::Failed { .. } => {
                        Some(notice(Fault, "Guiding failed", "Check guiding", "guiding"))
                    }
                    GuideStage::Held { .. } => {
                        Some(notice(Hold, "Guide hold", "Check guiding", "guiding"))
                    }
                    GuideStage::Guiding { .. } => None,
                    _ => return None,
                };
                self.edge(
                    Subject::Guide,
                    guiding.started_at_ms,
                    change,
                    Some(notice(Clear, "Guiding resumed", "View guiding", "guiding")),
                )
            }
            EventKind::Safety { safety } => {
                let change = if safety.trouble.is_some() {
                    notice(Fault, "Safety fault", "Check safety", "safety")
                } else if matches!(safety.verdict, SafetyVerdict::Unsafe { .. }) {
                    notice(Fault, "Safety hold", "Check safety", "safety")
                } else if safety.mount_limit.is_some() {
                    notice(Fault, "Mount limit", "Check mount", "mount")
                } else if safety
                    .sources
                    .iter()
                    .any(|s| s.overridden_until_ms.is_some())
                {
                    notice(Hold, "Safety override", "Check safety", "safety")
                } else if safety.blocked.is_some() {
                    notice(Hold, "Motion blocked", "Check safety", "safety")
                } else if matches!(safety.verdict, SafetyVerdict::Unwatched {}) {
                    // Unwatched is the default at a new rig.
                    if !self.seen.contains_key(&Subject::Safety) {
                        return None;
                    }
                    notice(Hold, "Monitor off", "Check safety", "safety")
                } else if matches!(safety.verdict, SafetyVerdict::Safe {}) && !safety.acting {
                    return self.edge(
                        Subject::Safety,
                        0,
                        None,
                        Some(notice(Clear, "Safety clear", "Review rig", "safety")),
                    );
                } else {
                    return None;
                };
                self.edge(Subject::Safety, 0, Some(change), None)
            }
            EventKind::Recovery { report } => {
                use capture_types::RecoveryPhase;
                let attention = if report.fault.is_some() {
                    Some(notice(Fault, "Checkpoint failed", "Check storage", "run"))
                } else {
                    match report.phase {
                        RecoveryPhase::Checking => return None,
                        RecoveryPhase::Review => {
                            Some(notice(Hold, "Restart review", "Check equipment", "run"))
                        }
                        RecoveryPhase::Blocked => {
                            Some(notice(Fault, "Recovery blocked", "Check equipment", "run"))
                        }
                        _ => None,
                    }
                };
                self.edge(
                    Subject::Recovery,
                    report.started_ms,
                    attention,
                    Some(notice(Clear, "Recovery checked", "Check run", "run")),
                )
            }
            EventKind::Automation { hold } => self.edge(
                Subject::Automation,
                0,
                hold.as_ref()
                    .map(|_| notice(Hold, "Equipment hold", "Review hold", "run")),
                Some(notice(Clear, "Hold released", "Check run", "run")),
            ),
            // Each of these is recorded once for a completed operation.
            EventKind::Journal { entry } => match &entry.record {
                JournalRecord::CommandFinished {
                    outcome: Outcome::Uncertain { .. },
                    ..
                } => Some(notice(Fault, "Reply lost", "Check equipment", "journal")),
                JournalRecord::AutofocusFinished { run }
                    if matches!(run.stage, AutofocusStage::Failed { .. }) =>
                {
                    Some(notice(Fault, "AF failed", "Check focus", "focus"))
                }
                JournalRecord::RoutineProgress { run }
                    if matches!(
                        run.stage,
                        RoutineStage::Failed { .. } | RoutineStage::Interrupted { .. }
                    ) =>
                {
                    Some(notice(Fault, "Routine failed", "Check routine", "plan"))
                }
                JournalRecord::UploadRefused { .. } => {
                    Some(notice(Hold, "Upload refused", "Check plan", "plan"))
                }
                _ => None,
            },
            _ => None,
        }
    }
}
