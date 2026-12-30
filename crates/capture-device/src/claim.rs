//! Holding devices for one operation.
//!
//! Autofocus moves the focuser and exposes many times, and a command from
//! anyone else in between would spoil the curve. So an operation holds the
//! devices it works with: until it lets them go, every other command to
//! them is refused, except an abort.
//!
//! Guiding holds its camera so, but shares its mount: nobody else may send
//! guide pulses, and whatever else moves the mount goes ahead and ends the
//! guiding.
//!
//! An abort to any of them ends the whole operation, not only the command
//! that is running, since whoever sent it wants the equipment still. A
//! cancel ends it too, but leaves the operation to put things back.

use crate::DeviceError;
use crate::owner::{DeviceHandle, FocusMove, Rig};
use capture_types::{DeviceCommand, DeviceId};
use std::sync::Arc;
use tokio::sync::watch;

/// How an operation is to end early.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Ending {
    /// Not at all, so far.
    None,
    /// Put things back, then end.
    Cancelled,
    /// End at once and move nothing more.
    Stopped,
}

/// Ends an operation from outside.
#[derive(Debug, Clone)]
pub struct EndClaim(Arc<watch::Sender<Ending>>);

impl EndClaim {
    fn new() -> Self {
        Self(Arc::new(watch::channel(Ending::None).0))
    }

    pub fn cancel(&self) {
        self.raise(Ending::Cancelled);
    }

    pub(crate) fn stop(&self) {
        self.raise(Ending::Stopped);
    }

    fn raise(&self, to: Ending) {
        self.0.send_if_modified(|now| {
            let more = to > *now;
            *now = to.max(*now);
            more
        });
    }

    fn now(&self) -> Ending {
        *self.0.borrow()
    }

    /// Waits until the operation is to end, `at_least` this way.
    async fn reached(&self, at_least: Ending) {
        let mut changes = self.0.subscribe();
        // the sender is this very value, so it outlives the wait
        let _ = changes.wait_for(|now| *now >= at_least).await;
    }
}

/// Who holds a device, as its handle knows it.
#[derive(Debug, Clone)]
pub(crate) struct Hold {
    pub by: String,
    pub end: EndClaim,
}

/// A motion can outlast the command. A cancellation racing its reply may
/// already have sent an abort and observed the mount stationary.
#[derive(Debug)]
pub struct MotionFailure {
    pub error: DeviceError,
    pub stopped: bool,
}

impl From<DeviceError> for MotionFailure {
    fn from(error: DeviceError) -> Self {
        Self {
            error,
            stopped: false,
        }
    }
}

/// Devices held for one operation. Dropping it lets them go.
pub struct Claim {
    rig: Arc<Rig>,
    devices: Vec<DeviceId>,
    /// The mount it guides.
    guided: Option<DeviceId>,
    by: String,
    end: EndClaim,
    folder: Option<String>,
}

impl Claim {
    /// Holds `devices` for the operation named `by`, or none of them if one
    /// is held already, busy or not in the rig.
    pub fn take(rig: Arc<Rig>, devices: Vec<DeviceId>, by: &str) -> Result<Self, DeviceError> {
        let mut claim = Self {
            rig,
            devices: Vec::new(),
            guided: None,
            by: by.into(),
            end: EndClaim::new(),
            folder: None,
        };
        for id in devices {
            let hold = claim.hold();
            claim.device(&id)?.hold(hold)?;
            // an early return lets go of the ones so far
            claim.devices.push(id);
        }
        Ok(claim)
    }

    fn hold(&self) -> Hold {
        Hold {
            by: self.by.clone(),
            end: self.end.clone(),
        }
    }

    /// Takes a mount's guide pulses too. Whatever else moves the mount
    /// cancels the operation.
    pub fn guide(&mut self, mount: DeviceId) -> Result<(), DeviceError> {
        debug_assert!(self.guided.is_none(), "one mount at a time");
        self.device(&mount)?.hold_pulses(self.hold())?;
        self.guided = Some(mount);
        Ok(())
    }

    fn device(&self, id: &DeviceId) -> Result<&DeviceHandle, DeviceError> {
        self.rig
            .get(&id.0)
            .ok_or_else(|| DeviceError::Rejected(format!("The rig has no device {id}")))
    }

    /// Has the frames the operation saves go in `folder`, from
    /// [`crate::Images::new_folder`].
    pub fn save_in(&mut self, folder: String) {
        self.folder = Some(folder);
    }

    /// What ends the operation from outside.
    pub fn end(&self) -> EndClaim {
        self.end.clone()
    }

    pub fn ending(&self) -> Ending {
        self.end.now()
    }

    /// Runs a command on a held device. A cancel or an abort ends it.
    pub async fn command(&self, id: &DeviceId, command: DeviceCommand) -> Result<(), DeviceError> {
        self.run(id, command, Ending::Cancelled, FocusMove::Normal)
            .await
    }

    /// Start a slew, distinguishing a confirmed cancellation during
    /// dispatch from a movement that the caller still needs to stop.
    pub async fn slew(
        &self,
        id: &DeviceId,
        ra_hours: f64,
        dec_degrees: f64,
    ) -> Result<(), MotionFailure> {
        self.dispatch(
            id,
            DeviceCommand::Slew {
                ra_hours,
                dec_degrees,
            },
            Ending::Cancelled,
            FocusMove::Normal,
        )
        .await
    }

    /// Recheck telemetry and safety before correcting a verified focus.
    pub async fn thermal_move(
        &self,
        id: &DeviceId,
        position: i32,
        before: capture_types::FocuserState,
    ) -> Result<(), DeviceError> {
        if !self.devices.contains(id) {
            return Err(DeviceError::Rejected("Claim the focuser first".into()));
        }
        self.run(
            id,
            DeviceCommand::MoveFocuser { position },
            Ending::Cancelled,
            FocusMove::Thermal(before),
        )
        .await
    }

    /// End a lamp step without simulating an operator Stop. Darkness is
    /// required even if another device ended the claim during the exposure.
    pub async fn extinguish(&self, id: &DeviceId) -> Result<(), DeviceError> {
        let device = self.device(id)?;
        if !self.devices.contains(id)
            || device.info().class != capture_types::DeviceClass::CoverCalibrator
        {
            return Err(DeviceError::Rejected("Claim the panel first".into()));
        }
        device
            .run(DeviceCommand::Lamp { brightness: 0 }, None)
            .await
    }

    /// Move along a backlash sweep, omitting only the software overshoot.
    /// There is no corresponding manual device command.
    pub async fn survey_move(&self, id: &DeviceId, position: i32) -> Result<(), DeviceError> {
        if !self.devices.contains(id) {
            return Err(DeviceError::Rejected("Claim the focuser first".into()));
        }
        self.run(
            id,
            DeviceCommand::MoveFocuser { position },
            Ending::Cancelled,
            FocusMove::Survey,
        )
        .await
    }

    /// Runs a command that puts something back. A cancel does not end it,
    /// but an abort does.
    pub async fn restore(&self, id: &DeviceId, command: DeviceCommand) -> Result<(), DeviceError> {
        self.run(id, command, Ending::Stopped, FocusMove::Normal)
            .await
    }

    /// Sends the guided mount a pulse. One under way when the operation
    /// ends is let finish: it is short, and to abort it would abort what
    /// the mount was given to do instead.
    pub async fn pulse(&self, id: &DeviceId, pulse: DeviceCommand) -> Result<(), DeviceError> {
        debug_assert!(self.guided.as_ref() == Some(id), "{id} is not guided");
        if self.ending() > Ending::None {
            return Err(ended());
        }
        self.device(id)?.run(pulse, None).await
    }

    /// An audited test or dither pulse. It obeys the same mount checks as the
    /// guider. The journal records both the operator and the result.
    pub async fn recorded_pulse(
        &self,
        direction: capture_types::GuideDirection,
        milliseconds: u32,
    ) -> Result<(), DeviceError> {
        let Some(mount) = self.guided.as_ref() else {
            return Err(DeviceError::Rejected("Claim the guide output first".into()));
        };
        if self.ending() > Ending::None {
            return Err(ended());
        }
        self.device(mount)?
            .recorded_pulse(DeviceCommand::PulseGuide {
                direction,
                milliseconds,
            })
            .await
    }

    /// Aborts what a held device is doing, however the operation is to end.
    /// For motion that outlasts its command, such as a slew: whoever ends
    /// the operation may have aborted another device of it.
    pub async fn halt(&self, id: &DeviceId) -> Result<(), DeviceError> {
        debug_assert!(self.devices.contains(id), "{id} is not held");
        self.device(id)?.run(DeviceCommand::Abort {}, None).await
    }

    /// Waits for something other than a command, until the operation is to
    /// end.
    pub async fn wait<T>(&self, until: impl Future<Output = T>) -> Result<T, DeviceError> {
        tokio::select! {
            biased;
            () = self.end.reached(Ending::Cancelled) => Err(ended()),
            done = until => Ok(done),
        }
    }

    async fn run(
        &self,
        id: &DeviceId,
        command: DeviceCommand,
        ends_at: Ending,
        focus: FocusMove,
    ) -> Result<(), DeviceError> {
        self.dispatch(id, command, ends_at, focus)
            .await
            .map_err(|e| e.error)
    }

    async fn dispatch(
        &self,
        id: &DeviceId,
        command: DeviceCommand,
        ends_at: Ending,
        focus: FocusMove,
    ) -> Result<(), MotionFailure> {
        debug_assert!(self.devices.contains(id), "{id} is not held");
        if self.ending() >= ends_at {
            return Err(ended().into());
        }
        let device = self.device(id)?;
        let running = device.run_held(command, self.folder.clone(), focus);
        tokio::pin!(running);
        tokio::select! {
            // The first poll queues the command. Never let cancellation
            // enqueue its abort ahead of that command. A completed reply
            // also wins the tie, leaving motion cleanup to the caller.
            biased;
            result = &mut running => result.map_err(Into::into),
            () = self.end.reached(ends_at) => {
                // The abort may have been another device's.
                let before = std::time::Instant::now();
                let (aborted, result) = tokio::join!(
                    device.run(DeviceCommand::Abort {}, None),
                    &mut running,
                );
                if let Err(e @ (DeviceError::Uncertain(_) | DeviceError::Lost(_))) = result {
                    return Err(e.into());
                }
                // The device owner refreshes telemetry before replying.
                // A missed or rejected abort cannot discharge the caller.
                let s = device.snapshot();
                let stopped = aborted.is_ok() && s.connection == capture_types::Connection::Connected &&
                    s.read_at.is_some_and(|at|at >= before) && !s.motion_blocked &&
                    matches!(s.state, Some(capture_types::DeviceState::Mount(m)) if !m.slewing && m.fault.is_none());
                Err(MotionFailure {error:ended(),stopped})
            }
        }
    }
}

fn ended() -> DeviceError {
    DeviceError::Aborted("The operation was ended".into())
}

impl Drop for Claim {
    fn drop(&mut self) {
        for id in &self.devices {
            if let Some(device) = self.rig.get(&id.0) {
                device.release();
            }
        }
        if let Some(mount) = self.guided.as_ref().and_then(|id| self.rig.get(&id.0)) {
            mount.release_pulses();
        }
    }
}
