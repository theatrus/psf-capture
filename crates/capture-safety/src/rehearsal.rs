//! The light hold must survive a daemon restart and apply to manual
//! commands, sequences and managed runs alike.
use super::*;
use capture_types::{FlipReport, FlipStage};

pub(super) fn last(rig: &Rig) -> Option<Box<FlipReport>> {
    let entry = match rig.journal().last_of("flip_rehearsal") {
        Ok(entry) => entry?,
        Err(e) => {
            tracing::error!(error=%e, "cannot read the last flip check");
            return None;
        }
    };
    let JournalRecord::FlipRehearsal { mut report } = entry.record else {
        return None;
    };
    if report.active() {
        report.stage = FlipStage::Stopped;
        report.reason = Some("Daemon stopped during the flip. Check the mount".into());
        report.finished_at_ms = Some(now_ms());
    }
    Some(report)
}

impl Safety {
    /// Store the result before releasing the hold. A missing completion
    /// record after a crash deliberately reopens the hold.
    pub fn report_flip(&self, report: &FlipReport) -> Result<(), DeviceError> {
        let result = self.shared.rig.record(JournalRecord::FlipRehearsal {
            report: Box::new(report.clone()),
        });
        if result.is_ok() || report.held() {
            self.shared.lock().rehearsal = Some(Box::new(report.clone()));
            self.shared.look();
        }
        result
            .map(|_| ())
            .map_err(|e| DeviceError::Storage(format!("Save flip report: {e}")))
    }
}
