//! An operator can borrow the equipment between plan decisions. Keep the
//! plan's camera loan, weather monitoring and end-of-night deadline alive.

use super::{Director, Now, Shared, rejected, report};
use crate::kept::Running;
use capture_device::{DeviceError, frame::now_ms};
use capture_session::Wanted;
use capture_types::{
    AutofocusRequest, Connection, DeviceId, DeviceState, DirectorState, JournalRecord, PlanRun,
    PlanStage, PlanStep,
};

impl Now {
    fn manual(&self, shared: &Shared) -> Result<bool, DeviceError> {
        let paused = self.runs();
        if paused
            && (!matches!(self.active_plan()?.stage, PlanStage::Paused { .. })
                || !shared.wanted.borrow().paused())
        {
            return Err(rejected("Pause the plan first"));
        }
        Ok(paused)
    }

    fn active_plan(&self) -> Result<&PlanRun, DeviceError> {
        self.run
            .as_ref()
            .filter(|run| {
                !run.stage.ended()
                    && !matches!(run.stage, PlanStage::Stopping {} | PlanStage::Finishing {})
            })
            .ok_or_else(|| rejected("No active plan"))
    }

    /// Do not acknowledge a pause or focus change before it is durable.
    fn edit_plan(
        &mut self,
        change: impl FnOnce(&mut Running),
    ) -> Result<&mut PlanRun, DeviceError> {
        self.active_plan()?;
        let mut kept = self
            .kept
            .running
            .clone()
            .ok_or_else(|| rejected("No active plan"))?;
        change(&mut kept);
        let request = kept.focus_next.clone();
        self.keep(|state| state.running = Some(kept))
            .map_err(|e| DeviceError::Failed(format!("Cannot save the plan change: {e}")))?;
        let run = self.run.as_mut().expect("checked above");
        run.focus_next = request;
        Ok(run)
    }
}

impl Shared {
    pub(crate) fn pause_for(&self, reason: Option<String>) -> Result<(), DeviceError> {
        let mut now = self.lock();
        if matches!(
            now.active_plan()?.stage,
            PlanStage::Pausing {} | PlanStage::Paused { .. }
        ) {
            return Err(rejected("The plan is pausing or paused"));
        }
        let run = now.edit_plan(|kept| {
            kept.paused = true;
            kept.pause_reason = reason;
        })?;
        run.stage = PlanStage::Pausing {};
        self.wanted.send_replace(Wanted::Pause);
        drop(now);
        self.publish();
        Ok(())
    }

    /// Take the request exactly once, only when the selected filter is ready.
    pub(crate) fn take_focus(&self) -> Result<Option<AutofocusRequest>, DeviceError> {
        let mut now = self.lock();
        if *self.wanted.borrow() != Wanted::Frames {
            return Ok(None);
        }
        let Some(request) = now.active_plan()?.focus_next.clone() else {
            return Ok(None);
        };
        now.edit_plan(|kept| kept.focus_next = None)?;
        drop(now);
        self.publish();
        Ok(Some(request))
    }

    fn check_resume(&self, camera: &DeviceId, kept: &Running) -> Result<(), DeviceError> {
        let now = now_ms();
        if kept.tonight.is_some_and(|(night, _)| now >= night.dawn_ms) {
            return Err(rejected("The night is over"));
        }
        if now < kept.since_ms {
            return Err(rejected("Check the system clock"));
        }
        let safety = self.runs.safety();
        if safety.state().acting {
            return Err(rejected("Wait for safety shutdown"));
        }
        if let Some(why) = capture_safety::refuses(&safety.verdict(), kept.attended) {
            return Err(rejected(why.reason));
        }
        let mut path = self.rig.light_path(camera);
        path.push(
            self.rig
                .get(&camera.0)
                .ok_or_else(|| rejected("Connect the camera"))?,
        );
        for device in path {
            let summary = device.summary();
            if summary.connection != Connection::Connected || summary.state.is_none() {
                return Err(rejected(format!("Connect {}", summary.name)));
            }
            let moving = match summary.state {
                Some(DeviceState::Mount(m)) => m.slewing,
                Some(DeviceState::Focuser(f)) => f.moving,
                Some(DeviceState::FilterWheel(w)) => w.moving,
                _ => false,
            };
            if moving || device.busy() || summary.held_by.is_some() {
                return Err(rejected(format!("{} is busy", summary.name)));
            }
        }
        if let Some(request) = &kept.focus_next {
            self.runs.validate_focus(request)?;
        }
        Ok(())
    }
}

impl Director {
    /// Do not give manual guide pulses a chance to move a planned light.
    pub fn pulse_test(
        &self,
        mount: &DeviceId,
        direction: capture_types::GuideDirection,
        milliseconds: u32,
    ) -> Result<capture_session::PulseTest, DeviceError> {
        let now = self.shared.lock();
        now.manual(&self.shared)?;
        self.shared.runs.pulse_test(mount, direction, milliseconds)
    }

    pub fn guide_assistant(
        &self,
        request: capture_types::AssistantRequest,
    ) -> Result<capture_types::Guiding, DeviceError> {
        let now = self.shared.lock();
        now.manual(&self.shared)?;
        self.shared.runs.guide_assistant(request)
    }

    pub fn build_darks(
        &self,
        camera: DeviceId,
        seconds: f64,
        frames: u32,
        covered: bool,
    ) -> Result<capture_types::GuideDarks, DeviceError> {
        let now = self.shared.lock();
        self.shared
            .runs
            .build_darks(camera, seconds, frames, covered, now.manual(&self.shared)?)
    }

    /// Permit unsaved previews while a plan has released its devices.
    /// Keep the pause check and camera reservation atomic with Resume.
    pub fn start_loop(
        &self,
        request: capture_types::LoopRequest,
    ) -> Result<capture_types::CameraLoop, DeviceError> {
        let shared = &self.shared;
        let now = shared.lock();
        shared.runs.start_loop(request, now.manual(shared)?)
    }

    /// Serialize Hold with plan start/resume. Both the plan and every
    /// local run must stop scheduling work, even if one store is offline.
    pub fn hold_automation(
        &self,
        interrupt: bool,
    ) -> Result<capture_types::AutomationHold, DeviceError> {
        let shared = &self.shared;
        let mut now = shared.lock();
        let held = shared.runs.hold_automation(interrupt);
        let mut saved = Ok(());
        if now
            .active_plan()
            .is_ok_and(|run| !matches!(run.stage, PlanStage::Paused { .. }))
        {
            let interrupt = shared.runs.automation_hold().is_some_and(|h| h.interrupt);
            shared.wanted.send_replace(if interrupt {
                Wanted::Interrupt
            } else {
                Wanted::Pause
            });
            saved = now
                .edit_plan(|kept| {
                    kept.paused = true;
                    kept.pause_reason = Some("Equipment hold".into());
                })
                .map(|run| run.stage = PlanStage::Pausing {});
        }
        drop(now);
        shared.publish();
        saved?;
        held
    }

    /// Require a fresh Resume for each plan and run, including after restart.
    pub fn release_automation(&self, since_ms: u64) -> Result<(), DeviceError> {
        let now = self.shared.lock();
        if now.runs()
            && !now
                .run
                .as_ref()
                .is_some_and(|run| matches!(run.stage, PlanStage::Paused { .. }))
        {
            return Err(rejected("Wait for the plan to pause"));
        }
        self.shared.runs.release_automation(since_ms)
    }

    /// Finish the current frame, then release all active equipment commands.
    pub fn pause(&self) -> Result<DirectorState, DeviceError> {
        self.shared.pause_for(None)?;
        Ok(self.state())
    }

    /// Re-enter the planner with fresh equipment and safety checks.
    pub fn resume(&self) -> Result<DirectorState, DeviceError> {
        let shared = &self.shared;
        let settings = shared.settings();
        let camera =
            report::camera(&shared.rig, &settings).ok_or_else(|| rejected("Connect the camera"))?;
        shared.ready(&camera, &settings)?;
        let mut now = shared.lock();
        shared.runs.check_automation()?;
        if !matches!(now.active_plan()?.stage, PlanStage::Paused { .. }) {
            return Err(rejected("Wait for the plan to pause"));
        }
        let kept = now
            .kept
            .running
            .as_ref()
            .ok_or_else(|| rejected("No active plan"))?;
        shared.runs.check_loops()?;
        shared.check_resume(&camera, kept)?;
        let run = now.edit_plan(|kept| {
            kept.paused = false;
            kept.pause_reason = None;
        })?;
        run.stage = PlanStage::Working {
            step: PlanStep::Asking,
        };
        shared.wanted.send_replace(Wanted::Frames);
        drop(now);
        shared.record(JournalRecord::PlanResumed {});
        shared.publish();
        Ok(shared.state())
    }

    /// Ask for one focus run before the plan's next light.
    pub fn queue_focus(&self, request: AutofocusRequest) -> Result<DirectorState, DeviceError> {
        let shared = &self.shared;
        shared.runs.validate_focus(&request)?;
        let mut now = shared.lock();
        if report::camera(&shared.rig, &now.kept.settings).as_ref() != Some(&request.camera) {
            return Err(rejected("Choose the plan camera"));
        }
        if now.active_plan()?.focus_next.is_some() {
            return Err(rejected("Autofocus is already queued"));
        }
        now.edit_plan(|kept| kept.focus_next = Some(request))?;
        drop(now);
        shared.publish();
        Ok(shared.state())
    }

    pub fn remove_focus(&self) -> Result<DirectorState, DeviceError> {
        let mut now = self.shared.lock();
        if now.active_plan()?.focus_next.is_none() {
            return Err(rejected("No autofocus queued"));
        }
        now.edit_plan(|kept| kept.focus_next = None)?;
        drop(now);
        self.shared.publish();
        Ok(self.state())
    }
}
