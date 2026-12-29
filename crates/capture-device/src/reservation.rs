//! A manual reservation outlives individual commands, but never the rig.
//! Serialize admission with the handoff so an exposure cannot slip in
//! between checking the last command and making a reservation visible.

use super::{DeviceHandle, Interrupt, Output, Rig, Sent, Shared};
use crate::{DeviceError, frame::now_ms, operator};
use capture_types::{
    CommandSource, DeviceClass, DeviceCommand, DeviceId, DeviceReservation, DeviceState,
    JournalRecord, ReleaseDevice, ReserveDevice,
};
use std::sync::{Arc, MutexGuard};
use std::time::{Duration, Instant};
use uuid::Uuid;

fn refused(message: impl Into<String>) -> DeviceError {
    DeviceError::Rejected(message.into())
}

#[derive(Default)]
pub(super) enum Admission {
    #[default]
    Open,
    Setup,
    Roof,
    Power(Interrupt, Instant),
}

/// The owner retains this through readback, even if the client leaves.
pub(super) struct PowerChange(Arc<Shared>);

impl Drop for PowerChange {
    fn drop(&mut self) {
        *self.0.admission() = Admission::Open;
    }
}

impl Shared {
    fn admission(&self) -> MutexGuard<'_, Admission> {
        self.admissions.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(super) fn power_interrupt(&self, base: &Interrupt) -> Result<Interrupt, DeviceError> {
        match &*self.admission() {
            Admission::Power(stop, deadline) => Ok(base.including(stop).until(*deadline)),
            _ => Err(refused("Confirm the power change again")),
        }
    }

    fn open_gate(&self) -> Result<MutexGuard<'_, Admission>, DeviceError> {
        let gate = self.admission();
        match *gate {
            Admission::Roof => Err(refused("Wait for the roof")),
            Admission::Setup => Err(refused("Wait for the rig to reconnect")),
            Admission::Power(..) => Err(refused("Wait for the power change")),
            Admission::Open => Ok(gate),
        }
    }
}

/// Keeps regular commands out while the shutter is opening. Stop and
/// protective actions use independent paths.
pub struct RoofMotion(Arc<Shared>);

impl Drop for RoofMotion {
    fn drop(&mut self) {
        *self.0.admission() = Admission::Open;
    }
}

/// Close admission before checking idle state and equipment. Never hold
/// a mutex over driver discovery. A failed edit immediately reopens it.
pub struct SetupChange<'a> {
    shared: &'a Shared,
    replaced: bool,
}

impl SetupChange<'_> {
    /// Keep the old rig closed while the daemon brings up the replacement.
    pub fn replaced(mut self) {
        self.replaced = true;
    }
}

impl Drop for SetupChange<'_> {
    fn drop(&mut self) {
        if !self.replaced {
            *self.shared.admission() = Admission::Open;
        }
    }
}

impl DeviceHandle {
    /// A claim already in progress keeps the devices it acquired until
    /// it finishes restoring them. Only new work goes through this gate.
    pub(super) fn access(&self, path: bool) -> Result<MutexGuard<'_, Admission>, DeviceError> {
        let shared = &self.board.shared;
        let gate = shared.open_gate()?;
        let check = |id: &DeviceId, r: Option<&DeviceReservation>| {
            if let Some(r) = r {
                if r.actor != operator::current() {
                    return Err(refused(format!("{id} is reserved")));
                }
                if !r.ready {
                    return Err(refused(format!("Wait for {id} to be ready")));
                }
            }
            Ok(())
        };
        check(&self.id, self.snapshot.borrow().reservation.as_ref())?;
        if path {
            let views = shared.views();
            for id in views.light_paths.get(&self.id).into_iter().flatten() {
                if let Some((_, snapshot)) = views.devices.get(id) {
                    check(id, snapshot.borrow().reservation.as_ref())?;
                }
            }
        }
        Ok(gate)
    }

    /// Protective actions can preempt manual access. They still obey the
    /// safety guard, stop counters and the device's operation lock.
    pub async fn protect(
        &self,
        command: DeviceCommand,
        stops: Option<u64>,
    ) -> Result<(), DeviceError> {
        if !matches!(
            command,
            DeviceCommand::Park {}
                | DeviceCommand::Tracking { enabled: false }
                | DeviceCommand::Cool { .. }
                | DeviceCommand::CoolerOff {}
        ) {
            return Err(refused("Not a protective action"));
        }
        let sent = {
            let held = self.held();
            self.admit(&held, &command, stops)?;
            self.send(command, Output::default())?
        };
        self.answer(sent).await.map(drop)
    }

    fn working(&self) -> bool {
        let held = self.held();
        if held.whole.is_some() || held.pulses.is_some() || self.busy() {
            return true;
        }
        match &self.snapshot.borrow().state {
            Some(DeviceState::Mount(state)) => state.slewing,
            Some(DeviceState::Focuser(state)) => state.moving,
            Some(DeviceState::FilterWheel(state)) => state.moving,
            Some(DeviceState::Rotator(state)) => state.moving,
            Some(DeviceState::CoverCalibrator(state)) => {
                state.cover == capture_types::CoverPosition::Moving
                    || state.lamp == capture_types::LampState::Changing
            }
            _ => false,
        }
    }

    fn publish_reservation(&self, reservation: Option<DeviceReservation>) {
        let _board = self.board.lock();
        self.board
            .snapshot
            .send_modify(|s| s.reservation = reservation);
        self.board.send();
    }

    fn reservation(&self, id: &str) -> Option<DeviceReservation> {
        self.snapshot
            .borrow()
            .reservation
            .as_ref()
            .filter(|r| r.id == id)
            .cloned()
    }
}

/// The power command was queued while the run was still known to be
/// paused. The caller can await its readback outside the run locks.
pub struct PowerReply {
    rig: Arc<Rig>,
    id: DeviceId,
    sent: Sent,
}

impl PowerReply {
    pub async fn wait(self) -> Result<(), DeviceError> {
        let device = self
            .rig
            .get(&self.id.0)
            .ok_or_else(|| refused("Switch disconnected"))?;
        device.answer(self.sent).await.map(drop)
    }
}

impl Rig {
    /// Cancel preflight without sending an on/off command. A write already
    /// on the wire still needs to be read back.
    pub fn cancel_power_change(&self) {
        if let Admission::Power(stop, _) = &*self.shared.admission() {
            stop.raise();
        }
    }

    /// Require an idle rig without taking its devices away from their
    /// owners. In particular, never end guiding to obtain a power change.
    /// Stop, lamp-off and protective actions can still go through.
    pub fn change_power(
        self: &Arc<Self>,
        id: &DeviceId,
        command: DeviceCommand,
    ) -> Result<PowerReply, DeviceError> {
        if operator::current().source != CommandSource::Console
            || !matches!(command, DeviceCommand::Power { .. })
        {
            return Err(refused("Use Power in the rig console"));
        }
        let device = self
            .get(&id.0)
            .filter(|d| d.info.class == DeviceClass::Switch)
            .ok_or_else(|| refused("Connect a power switch"))?;
        {
            let mut admission = self.shared.open_gate()?;
            for d in self.devices() {
                if d.working() {
                    return Err(refused(format!("Wait for {}", d.info.name)));
                }
                if let Some(r) = &d.snapshot.borrow().reservation
                    && (r.actor != operator::current() || !r.ready)
                {
                    return Err(refused(format!("{} is reserved", d.info.name)));
                }
            }
            *admission = Admission::Power(
                Interrupt::default(),
                Instant::now() + Duration::from_secs(10),
            );
        }
        let sent = device.send(
            command,
            Output {
                power: Some(PowerChange(self.shared.clone())),
                ..Output::default()
            },
        )?;
        Ok(PowerReply {
            rig: self.clone(),
            id: id.clone(),
            sent,
        })
    }

    /// Refuse motion while any device is in use, even by the same operator.
    pub fn begin_roof_motion(&self) -> Result<RoofMotion, DeviceError> {
        if operator::current().source != CommandSource::Console {
            return Err(refused("Use the rig console"));
        }
        let mut gate = self.shared.open_gate()?;
        for device in self.devices() {
            if device.working() || device.snapshot.borrow().reservation.is_some() {
                return Err(refused(format!("Release {} first", device.info.name)));
            }
        }
        *gate = Admission::Roof;
        Ok(RoofMotion(self.shared.clone()))
    }

    pub fn begin_setup(&self) -> Result<SetupChange<'_>, DeviceError> {
        *self.shared.open_gate()? = Admission::Setup;
        Ok(SetupChange {
            shared: &self.shared,
            replaced: false,
        })
    }

    /// The view used by automation also applies to the operator who
    /// reserved the device. Starting a run is not a manual command.
    pub fn available_path(&self, camera: &DeviceId) -> Result<(), DeviceError> {
        let _gate = self.shared.open_gate()?;
        for device in self
            .get(&camera.0)
            .into_iter()
            .chain(self.light_path(camera))
        {
            if device.info.class == DeviceClass::Mount {
                device.home_ready()?;
            }
            if device.snapshot.borrow().reservation.is_some() {
                return Err(refused(format!("Release {} first", device.info.name)));
            }
        }
        Ok(())
    }

    pub fn uses(&self, camera: &DeviceId, device: &DeviceId) -> bool {
        camera == device || self.shared.looks_through(camera).contains(device)
    }

    // A reservation on a focuser, for example, also has to let the last
    // light through that focuser finish. New claims are already fenced.
    fn ready_for_manual(&self, device: &DeviceId) -> bool {
        !self
            .devices()
            .iter()
            .any(|d| self.uses(d.id(), device) && d.working())
    }

    pub fn reserve_device(
        self: &Arc<Self>,
        request: ReserveDevice,
    ) -> Result<DeviceReservation, DeviceError> {
        let actor = operator::current();
        if actor.source == CommandSource::Automatic {
            return Err(refused("Reserve a device as an operator"));
        }
        if !(1..=43_200).contains(&request.seconds) {
            return Err(refused("Use 1 s to 12 h"));
        }
        let reason = request
            .reason
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        if reason.is_some_and(|s| s.chars().count() > 120 || s.chars().any(char::is_control)) {
            return Err(refused("Use up to 120 characters on one line"));
        }
        let id = request.device;
        let device = self
            .get(&id.0)
            .ok_or_else(|| refused(format!("No device {id}")))?;
        let _gate = self.shared.open_gate()?;
        if device.snapshot.borrow().reservation.is_some() {
            return Err(refused(format!("{id} is already reserved")));
        }
        let since_ms = now_ms();
        let duration = Duration::from_secs(u64::from(request.seconds));
        let until = tokio::time::Instant::now() + duration;
        let reservation = DeviceReservation {
            id: Uuid::new_v4().to_string(),
            since_ms,
            until_ms: since_ms + u64::from(request.seconds) * 1000,
            ready: self.ready_for_manual(&id),
            actor,
            reason: reason.map(str::to_owned),
        };
        self.shared
            .record(
                Some(&id),
                JournalRecord::DeviceReserved {
                    reservation: reservation.clone(),
                },
            )
            .map_err(|e| DeviceError::Storage(e.to_string()))?;
        device.publish_reservation(Some(reservation.clone()));
        let mut state = device.snapshot.clone();
        let weak = Arc::downgrade(self);
        let key = ReleaseDevice {
            device: id,
            id: reservation.id.clone(),
        };
        let mut waiting = !reservation.ready;
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = state.wait_for(|s| s.reservation.as_ref().is_none_or(|r| r.id != key.id)) => break,
                    _ = tokio::time::sleep_until(until) => {
                        if let Some(rig) = weak.upgrade() {
                            let _ = rig.end_reservation(&key, true);
                        }
                        break;
                    }
                    _ = tokio::time::sleep(Duration::from_millis(100)), if waiting => {
                        let Some(rig) = weak.upgrade() else { break };
                        let _gate = rig.shared.admission();
                        let Some(device) = rig.get(&key.device.0) else { break };
                        let Some(mut r) = device.reservation(&key.id) else { break };
                        if rig.ready_for_manual(&key.device) {
                            r.ready = true;
                            if let Err(e) = rig.shared.record(Some(&key.device), JournalRecord::DeviceReady { id: r.id.clone() }) {
                                tracing::warn!(error=%e, "recording device handoff");
                            }
                            device.publish_reservation(Some(r));
                            waiting = false;
                        }
                    }
                }
            }
        });
        Ok(reservation)
    }

    pub fn release_device(&self, request: &ReleaseDevice) -> Result<(), DeviceError> {
        self.end_reservation(request, false)
    }

    fn end_reservation(&self, request: &ReleaseDevice, expired: bool) -> Result<(), DeviceError> {
        let _gate = self.shared.admission();
        let device = self
            .get(&request.device.0)
            .ok_or_else(|| refused("Check the device"))?;
        let r = device
            .reservation(&request.id)
            .ok_or_else(|| refused("Check the reservation"))?;
        let actor = operator::current();
        if !expired && actor != r.actor {
            return Err(refused("Only the owner can release this device"));
        }
        if let Err(e) = self.shared.record(
            Some(&request.device),
            JournalRecord::DeviceReleased {
                id: request.id.clone(),
                actor,
                expired,
            },
        ) {
            tracing::warn!(error=%e, "recording device release");
        }
        device.publish_reservation(None);
        Ok(())
    }
}
