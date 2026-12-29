//! A manual pulse tests the same output that the guider uses. Acquire it
//! under the run/plan locks. Do not steal the guider's turn or operate
//! during an exposure, except a deliberate loop of unsaved previews.
use super::{ExposureRuns, lock, mount_state, rejected};
use capture_device::{Claim, DeviceError};
use capture_types::{
    DeviceClass, DeviceCommand, DeviceId, ExposureStage, GuideDirection, LONGEST_PULSE_MS,
    PositionState,
};
use tokio::sync::OwnedSemaphorePermit;

/// Lock the mount and cameras together while the plan and local runs
/// are still known to be paused. The owner verifies home before release.
pub struct HomeSearch {
    mount: DeviceId,
    claim: Claim,
    _watch: capture_safety::Enlisted,
    _permit: OwnedSemaphorePermit,
}

impl HomeSearch {
    pub async fn send(self) -> Result<(), DeviceError> {
        self.claim
            .command(&self.mount, capture_types::DeviceCommand::FindHome {})
            .await
    }
}

pub struct PulseTest {
    claim: Claim,
    direction: GuideDirection,
    milliseconds: u32,
    _watch: capture_safety::Enlisted,
    _permit: OwnedSemaphorePermit,
}

impl PulseTest {
    /// Consume the reservation. Never replay an uncertain pulse.
    pub async fn send(self) -> Result<(), DeviceError> {
        self.claim
            .recorded_pulse(self.direction, self.milliseconds)
            .await
    }
}

enum Accessory {
    Panel(Claim, DeviceId, DeviceCommand),
    Power(capture_device::PowerReply),
}

/// An attended accessory change holds the same manual slot as homing.
/// Stop and lamp-off bypass this slot and the panel claim.
pub struct AccessoryWork {
    accessory: Accessory,
    _watch: capture_safety::Enlisted,
    _permit: OwnedSemaphorePermit,
}

impl AccessoryWork {
    pub async fn send(self) -> Result<(), DeviceError> {
        match self.accessory {
            Accessory::Panel(claim, id, command) => claim.command(&id, command).await,
            Accessory::Power(reply) => reply.wait().await,
        }
    }
}

impl ExposureRuns {
    pub fn accessory_work(
        &self,
        id: &DeviceId,
        command: DeviceCommand,
    ) -> Result<AccessoryWork, DeviceError> {
        let class = match command {
            DeviceCommand::Cover { .. } | DeviceCommand::Lamp { brightness: 1.. } => {
                DeviceClass::CoverCalibrator
            }
            DeviceCommand::Power { .. } => DeviceClass::Switch,
            _ => return Err(rejected("Choose a manual action")),
        };
        let runs = lock(&self.runs);
        self.check_manual_test(runs.values().map(|k| &k.run.stage))?;
        self.check_loops()?;
        let handle = self
            .rig
            .get(&id.0)
            .filter(|d| d.info().class == class)
            .ok_or_else(|| rejected("Check the accessory"))?;
        handle.may(&command)?;
        let permit = self
            .pulse
            .clone()
            .try_acquire_owned()
            .map_err(|_| rejected("Wait for equipment"))?;
        let accessory = if class == DeviceClass::Switch {
            Accessory::Power(self.rig.change_power(id, command)?)
        } else {
            Accessory::Panel(
                Claim::take(self.rig.clone(), vec![id.clone()], "Panel")?,
                id.clone(),
                command,
            )
        };
        Ok(AccessoryWork {
            accessory,
            _watch: self.safety.enlist(),
            _permit: permit,
        })
    }

    pub fn find_home(&self, mount: &DeviceId) -> Result<HomeSearch, DeviceError> {
        let runs = lock(&self.runs);
        self.check_manual_test(runs.values().map(|k| &k.run.stage))?;
        self.check_loops()?;
        let handle = self
            .rig
            .get(&mount.0)
            .filter(|m| m.info().class == DeviceClass::Mount)
            .ok_or_else(|| rejected("Connect a mount"))?;
        handle.may(&capture_types::DeviceCommand::FindHome {})?;
        self.check_pulse()?;
        let permit = self
            .pulse
            .clone()
            .try_acquire_owned()
            .map_err(|_| rejected("Wait for equipment"))?;
        let devices = self
            .rig
            .devices()
            .iter()
            .filter(|d| {
                d.id() == mount
                    || d.info().class == DeviceClass::Camera && self.rig.uses(d.id(), mount)
            })
            .map(|d| d.id().clone())
            .collect();
        let claim = Claim::take(self.rig.clone(), devices, capture_device::HOME)?;
        Ok(HomeSearch {
            mount: mount.clone(),
            claim,
            _watch: self.safety.enlist(),
            _permit: permit,
        })
    }

    pub fn measure_backlash(
        &self,
        input: capture_types::BacklashRequest,
    ) -> Result<capture_types::AutofocusRun, DeviceError> {
        let runs = lock(&self.runs);
        self.check_manual_test(runs.values().map(|k| &k.run.stage))?;
        self.check_loops()?;
        let permit = self
            .pulse
            .clone()
            .try_acquire_owned()
            .map_err(|_| rejected("Wait for the test pulse"))?;
        self.focus
            .measure_backlash(input, (self.safety.enlist(), permit))
    }

    pub fn check_pulse(&self) -> Result<(), DeviceError> {
        if self.pulse.available_permits() == 0 {
            if self
                .rig
                .devices()
                .iter()
                .any(|d| d.summary().held_by.as_deref() == Some(capture_device::HOME))
            {
                return Err(rejected("Wait for home"));
            }
            if self.rig.devices().iter().any(|d| {
                d.info().class == DeviceClass::CoverCalibrator
                    && d.summary().held_by.as_deref() == Some("Panel")
            }) {
                return Err(rejected("Wait for the panel"));
            }
            if self.routines.manual_active() {
                return Err(rejected("Finish the routine"));
            }
            return Err(rejected(
                if self
                    .focus
                    .latest()
                    .is_some_and(|r| r.backlash.is_some() && !r.stage.ended())
                {
                    "Finish the focus test"
                } else if self
                    .guider
                    .latest()
                    .is_some_and(|g| g.assistant.is_some() && !g.stage.ended())
                {
                    "Finish the guide test"
                } else {
                    "Wait for the test pulse"
                },
            ));
        }
        Ok(())
    }

    /// Reserve the run boundary for the complete drift/backlash check.
    pub fn guide_assistant(
        &self,
        request: capture_types::AssistantRequest,
    ) -> Result<capture_types::Guiding, DeviceError> {
        let runs = lock(&self.runs);
        self.check_manual_test(runs.values().map(|k| &k.run.stage))?;
        self.check_loops()?;
        let permit = self
            .pulse
            .clone()
            .try_acquire_owned()
            .map_err(|_| rejected("Wait for the test pulse"))?;
        self.guider
            .assistant(request, (self.safety.enlist(), permit))
    }

    pub(super) fn check_manual_test<'a>(
        &self,
        mut stages: impl Iterator<Item = &'a ExposureStage>,
    ) -> Result<(), DeviceError> {
        if *self.closing.borrow() {
            return Err(rejected("Capture is stopping"));
        }
        if stages.any(|s| !s.ended() && !matches!(s, ExposureStage::Paused { .. })) {
            return Err(rejected("Pause the run first"));
        }
        let state = self.safety.state();
        if state.acting || state.rehearsal.is_some_and(|r| r.active()) {
            return Err(rejected("Wait for safety work to finish"));
        }
        if let Some(why) = self.safety.forbids() {
            return Err(rejected(why));
        }
        Ok(())
    }

    pub fn pulse_test(
        &self,
        mount: &DeviceId,
        direction: GuideDirection,
        milliseconds: u32,
    ) -> Result<PulseTest, DeviceError> {
        let runs = lock(&self.runs);
        if !(1..=LONGEST_PULSE_MS).contains(&milliseconds) {
            return Err(rejected(format!("Use 1 to {LONGEST_PULSE_MS} ms")));
        }
        self.check_manual_test(runs.values().map(|k| &k.run.stage))?;
        let current = self
            .rig
            .get(&mount.0)
            .and_then(mount_state)
            .ok_or_else(|| rejected("Connect the mount"))?;
        if !current.can_guide {
            return Err(rejected("No pulse guiding"));
        }
        if current.position_state == PositionState::Unknown
            || current.slewing
            || current.parked
            || !current.tracking
        {
            return Err(rejected("Check mount position and tracking"));
        }
        let permit = self
            .pulse
            .clone()
            .try_acquire_owned()
            .map_err(|_| rejected("Wait for the test pulse"))?;
        let cameras = self
            .rig
            .devices()
            .iter()
            .filter(|c| {
                c.info().class == DeviceClass::Camera
                    && self.rig.light_path(c.id()).iter().any(|m| m.id() == mount)
                    && c.summary().held_by.as_deref() != Some("Preview")
            })
            .map(|c| c.id().clone())
            .collect();
        let mut claim = Claim::take(self.rig.clone(), cameras, "Pulse test")?;
        claim.guide(mount.clone())?;
        Ok(PulseTest {
            claim,
            direction,
            milliseconds,
            _watch: self.safety.enlist(),
            _permit: permit,
        })
    }
}
