//! An operator can borrow the equipment between plan decisions. Keep the
//! plan's camera loan, weather monitoring and end-of-night deadline alive.

use super::{Director, Now, Shared, rejected, report};
use crate::kept::Running;
use capture_device::{DeviceError, frame::now_ms};
use capture_session::Wanted;
use capture_types::{
    AutofocusRequest, Connection, DeviceClass, DeviceId, DeviceState, DirectorState, JournalRecord,
    PlanAction, PlanChange, PlanRun, PlanStage, PlanStep, PlanTarget,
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

    /// Do not acknowledge an intervention before it is durable.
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
        let action = kept.action_next.clone();
        let target = kept.target.clone();
        self.keep(|state| state.running = Some(kept))
            .map_err(|e| DeviceError::Failed(format!("Cannot save the plan change: {e}")))?;
        let run = self.run.as_mut().expect("checked above");
        run.focus_next = request;
        run.action_next = action;
        run.target = target;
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

    pub(crate) fn show_target(&self, id: &str, name: &str) -> Result<(), DeviceError> {
        let mut now = self.lock();
        let target = PlanTarget {
            id: id.into(),
            name: name.into(),
        };
        if now.active_plan()?.target.as_ref() != Some(&target) {
            now.edit_plan(|kept| kept.target = Some(target))?;
        }
        Ok(())
    }

    pub(crate) fn queued(&self) -> Option<PlanChange> {
        self.lock()
            .run
            .as_ref()
            .and_then(|run| run.action_next.clone())
    }

    pub(crate) fn action_note(&self, action: PlanAction, detail: impl Into<String>) {
        self.record(JournalRecord::PlanAction {
            action,
            detail: detail.into(),
        });
    }

    /// Claim and withdraw share the lock with Pause. A new request cannot
    /// be consumed by a late result for a different action.
    pub(crate) fn take_action(
        &self,
        action: PlanAction,
    ) -> Result<Option<PlanChange>, DeviceError> {
        let mut now = self.lock();
        if *self.wanted.borrow() != Wanted::Frames {
            return Ok(None);
        }
        let Some(change) = now
            .active_plan()?
            .action_next
            .as_ref()
            .filter(|q| q.action == action)
            .cloned()
        else {
            return Ok(None);
        };
        now.edit_plan(|kept| kept.action_next = None)?;
        drop(now);
        self.action_note(action, "Started");
        self.publish();
        Ok(Some(change))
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
    /// Reserve an accessory change only while automation is idle or paused.
    pub fn accessory_work(
        &self,
        id: &DeviceId,
        command: capture_types::DeviceCommand,
    ) -> Result<capture_session::AccessoryWork, DeviceError> {
        let now = self.shared.lock();
        now.manual(&self.shared)?;
        self.shared.runs.accessory_work(id, command)
    }

    pub fn find_home(&self, mount: &DeviceId) -> Result<capture_session::HomeSearch, DeviceError> {
        let now = self.shared.lock();
        now.manual(&self.shared)?;
        self.shared.runs.find_home(mount)
    }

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

    pub fn save_routines(
        &self,
        book: capture_types::RoutineBook,
    ) -> Result<capture_types::RoutineState, DeviceError> {
        let now = self.shared.lock();
        if now.runs() {
            return Err(rejected("End the plan before editing routines"));
        }
        self.shared.runs.save_routines(book)
    }

    pub fn run_routine(
        &self,
        request: capture_types::InvokeRoutine,
    ) -> Result<capture_types::RoutineRun, DeviceError> {
        let now = self.shared.lock();
        now.manual(&self.shared)?;
        self.shared.runs.run_routine(request)
    }

    pub fn measure_backlash(
        &self,
        input: capture_types::BacklashRequest,
    ) -> Result<capture_types::AutofocusRun, DeviceError> {
        let now = self.shared.lock();
        now.manual(&self.shared)?;
        self.shared.runs.measure_backlash(input)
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

    /// Reserve one device, leaving independent cameras alone. The daemon
    /// does not resume a paused run when manual access ends.
    pub fn reserve_device(
        &self,
        request: capture_types::ReserveDevice,
    ) -> Result<capture_types::DeviceReservation, DeviceError> {
        let shared = &self.shared;
        let mut now = shared.lock();
        let settings = &now.kept.settings;
        let affected = now.active_plan().is_ok_and(|run| {
            !matches!(run.stage, PlanStage::Paused { .. } | PlanStage::Pausing {})
        }) && report::camera(&shared.rig, settings).is_some_and(|camera| {
            shared
                .runs
                .uses_device(&camera, settings.guide.as_ref(), &request.device)
        });
        let device = request.device.clone();
        let hold = shared.runs.reserve_device(request)?;
        if affected {
            shared.wanted.send_replace(Wanted::Pause);
            let saved = now
                .edit_plan(|kept| {
                    kept.paused = true;
                    kept.pause_reason = Some(format!("{device} reserved"));
                })
                .map(|run| run.stage = PlanStage::Pausing {});
            drop(now);
            shared.publish();
            if let Err(error) = saved {
                let _ = shared.rig.release_device(&capture_types::ReleaseDevice {
                    device,
                    id: hold.id,
                });
                return Err(error);
            }
        }
        Ok(hold)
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

    /// Persist the hold before publishing an operator review. A quick
    /// confirmation cannot race the next turn of a managed plan.
    pub fn pause_recovery(&self) -> Result<(), DeviceError> {
        self.shared
            .pause_for(Some(capture_safety::RestartHold::Review.reason().into()))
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
        shared
            .runs
            .check_available(&camera, settings.guide.as_ref())?;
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

    pub fn queue_action(&self, change: PlanChange) -> Result<DirectorState, DeviceError> {
        let shared = &self.shared;
        let mut now = shared.lock();
        let run = now.active_plan()?;
        if run.action_next.is_some() {
            return Err(rejected("Remove the queued action first"));
        }
        let action = change.action;
        match action {
            PlanAction::SkipTarget | PlanAction::Flip => {
                let target = run
                    .target
                    .as_ref()
                    .ok_or_else(|| rejected("Wait for a target"))?;
                if change.target_id.as_deref() != Some(&target.id) {
                    return Err(rejected("Target changed. Check the plan"));
                }
            }
            _ if change.target_id.is_some() => {
                return Err(rejected("Omit the target for this action"));
            }
            _ => {}
        }
        let settings = &now.kept.settings;
        let camera = report::camera(&shared.rig, settings)
            .ok_or_else(|| rejected("Choose the plan camera"))?;
        match action {
            PlanAction::Dither => {
                if matches!(
                    run.stage,
                    PlanStage::Working {
                        step: PlanStep::Dithering
                    }
                ) {
                    return Err(rejected("Already dithering"));
                }
                if let Some(dither) = settings.mount_dither {
                    shared.runs.check_mount_dither(
                        &camera,
                        dither,
                        settings.guide.is_some(),
                        true,
                    )?;
                } else if let Some(guide) = settings.guide.as_ref() {
                    shared.runs.check_guiding(&camera, guide)?;
                } else {
                    return Err(rejected("Enable guiding or mount dither"));
                }
            }
            PlanAction::Flip => {
                let flip = settings
                    .flip
                    .as_ref()
                    .ok_or_else(|| rejected("Set a flip time first"))?;
                shared.runs.check_flip(&camera, flip)?;
                let state = shared
                    .rig
                    .behind(&camera, DeviceClass::Mount)
                    .and_then(|m| m.summary().state);
                let Some(DeviceState::Mount(mount)) = state else {
                    return Err(rejected("Connect the mount"));
                };
                if mount.slewing
                    || mount.parked
                    || !mount.tracking
                    || mount.pier_side.is_none()
                    || mount.sidereal_zero_ms.is_none()
                {
                    return Err(rejected("Check tracking and pier side"));
                }
            }
            PlanAction::Recenter
                if matches!(
                    run.stage,
                    PlanStage::Working {
                        step: PlanStep::Centering
                    }
                ) =>
            {
                return Err(rejected("Already centring"));
            }
            _ => {}
        }
        now.edit_plan(|kept| kept.action_next = Some(change))?;
        drop(now);
        shared.action_note(action, "Queued");
        shared.publish();
        Ok(shared.state())
    }

    pub fn remove_action(&self) -> Result<DirectorState, DeviceError> {
        let shared = &self.shared;
        let mut now = shared.lock();
        let action = now
            .active_plan()?
            .action_next
            .as_ref()
            .ok_or_else(|| rejected("No action queued"))?
            .action;
        now.edit_plan(|kept| kept.action_next = None)?;
        if action == PlanAction::Flip {
            shared.wanted.send_modify(|_| {});
        }
        drop(now);
        shared.action_note(action, "Removed");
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
