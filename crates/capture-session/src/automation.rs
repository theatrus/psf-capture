//! Rig-wide hold. Changes take the same lock as Start, Step and Resume.
//! The Director serializes its own decisions with these changes.

use super::{ExposureRuns, Wanted, lock, publish, rejected};
use capture_device::{DeviceError, Rig, frame::now_ms};
use capture_types::{AutomationHold, EventKind, ExposureStage, JournalRecord};

pub(super) fn restore(rig: &Rig) -> Option<AutomationHold> {
    match rig.journal().last_of("automation") {
        Ok(Some(entry)) => match entry.record {
            JournalRecord::Automation { hold } => hold,
            _ => unreachable!("journal selects by record kind"),
        },
        Ok(None) => None,
        Err(e) => {
            tracing::error!(error=%e, "holding automation because its state is unknown");
            Some(AutomationHold {
                since_ms: now_ms(),
                interrupt: false,
            })
        }
    }
}

impl ExposureRuns {
    /// Take the same lock as Start and Resume. Mark only runs whose camera
    /// or guide path actually depends on this device.
    pub fn reserve_device(
        &self,
        request: capture_types::ReserveDevice,
    ) -> Result<capture_types::DeviceReservation, DeviceError> {
        let mut runs = lock(&self.runs);
        let device = request.device.clone();
        let hold = self.rig.reserve_device(request)?;
        for kept in runs.values_mut() {
            let run = &kept.run;
            if run.stage.ended()
                || matches!(run.stage, ExposureStage::Paused { .. })
                || *kept.wanted.borrow() != Wanted::Frames
            {
                continue;
            }
            if self.uses_device(&run.request.camera, run.request.guide.as_ref(), &device) {
                kept.wanted.send_replace(Wanted::Pause);
                kept.run.stage = ExposureStage::Pausing {};
                publish(&self.rig, &kept.run);
            }
        }
        Ok(hold)
    }

    pub fn uses_device(
        &self,
        camera: &capture_types::DeviceId,
        guide: Option<&capture_types::RunGuiding>,
        device: &capture_types::DeviceId,
    ) -> bool {
        self.rig.uses(camera, device)
            || guide.is_some_and(|g| self.rig.uses(&g.settings.camera, device))
    }

    pub fn check_available(
        &self,
        camera: &capture_types::DeviceId,
        guide: Option<&capture_types::RunGuiding>,
    ) -> Result<(), DeviceError> {
        self.rig.available_path(camera)?;
        if let Some(g) = guide {
            self.rig.available_path(&g.settings.camera)?;
        }
        Ok(())
    }

    pub fn automation_hold(&self) -> Option<AutomationHold> {
        *self.automation.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn check_automation(&self) -> Result<(), DeviceError> {
        self.safety.check_restart()?;
        if self.automation_hold().is_some() {
            return Err(rejected("Release the equipment hold first"));
        }
        Ok(())
    }

    /// Called under the Director lock. Even on a journal failure the hold
    /// takes effect in memory and the caller reports the persistence error.
    pub fn hold_automation(&self, interrupt: bool) -> Result<AutomationHold, DeviceError> {
        let mut runs = lock(&self.runs);
        let mut gate = self.automation.lock().unwrap_or_else(|e| e.into_inner());
        let mut held = gate.unwrap_or(AutomationHold {
            since_ms: now_ms(),
            interrupt,
        });
        held.interrupt |= interrupt;
        *gate = Some(held);
        let written = self.rig.record(JournalRecord::Automation { hold: *gate });
        self.rig
            .bus()
            .publish(EventKind::Automation { hold: *gate });
        drop(gate);
        for kept in runs.values_mut() {
            if kept.run.stage.ended() || matches!(kept.run.stage, ExposureStage::Paused { .. }) {
                continue;
            }
            if *kept.wanted.borrow() != Wanted::End {
                kept.run.stage = ExposureStage::Pausing {};
                kept.wanted.send_replace(if held.interrupt {
                    Wanted::Interrupt
                } else {
                    Wanted::Pause
                });
                publish(&self.rig, &kept.run);
            }
        }
        written
            .map(|_| held)
            .map_err(|e| DeviceError::Storage(format!("Hold active. Could not save it: {e}")))
    }

    /// Release opens the gate. No past decision starts equipment here.
    /// Each subsequent Resume checks the rig again and reconciles receipts.
    pub fn release_automation(&self, since_ms: u64) -> Result<(), DeviceError> {
        let runs = lock(&self.runs);
        let mut gate = self.automation.lock().unwrap_or_else(|e| e.into_inner());
        if gate.map(|hold| hold.since_ms) != Some(since_ms) {
            return Err(rejected("Check the current equipment hold"));
        }
        if runs
            .values()
            .any(|k| !k.run.stage.ended() && !matches!(k.run.stage, ExposureStage::Paused { .. }))
        {
            return Err(rejected("Wait for all runs to pause"));
        }
        self.rig
            .record(JournalRecord::Automation { hold: None })
            .map_err(|e| {
                DeviceError::Storage(format!("Hold active. Could not save release: {e}"))
            })?;
        *gate = None;
        self.rig.bus().publish(EventKind::Automation { hold: None });
        Ok(())
    }
}
