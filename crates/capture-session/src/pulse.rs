//! A manual pulse tests the same output that the guider uses. Acquire it
//! under the run/plan locks. Do not steal the guider's turn or operate
//! during an exposure, except a deliberate loop of unsaved previews.
use super::{ExposureRuns, lock, mount_state, rejected};
use capture_device::{Claim, DeviceError};
use capture_types::{
    DeviceClass, DeviceId, ExposureStage, GuideDirection, LONGEST_PULSE_MS, PositionState,
};
use tokio::sync::OwnedSemaphorePermit;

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
            .test_pulse(self.direction, self.milliseconds)
            .await
    }
}

impl ExposureRuns {
    pub fn check_pulse(&self) -> Result<(), DeviceError> {
        if self.pulse.available_permits() == 0 {
            return Err(rejected("Wait for the test pulse"));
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
        if *self.closing.borrow() {
            return Err(rejected("Capture is stopping"));
        }
        if !(1..=LONGEST_PULSE_MS).contains(&milliseconds) {
            return Err(rejected(format!("Use 1 to {LONGEST_PULSE_MS} ms")));
        }
        if runs
            .values()
            .any(|k| !k.run.stage.ended() && !matches!(k.run.stage, ExposureStage::Paused { .. }))
        {
            return Err(rejected("Pause the run first"));
        }
        let state = self.safety.state();
        if state.acting || state.rehearsal.is_some_and(|r| r.active()) {
            return Err(rejected("Wait for safety work to finish"));
        }
        if let Some(why) = self.safety.forbids() {
            return Err(rejected(why));
        }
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
