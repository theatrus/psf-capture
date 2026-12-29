//! An owner can be alive and still be showing an old temperature.
//! Use timestamped sensor samples, including after a reconnect.
use super::*;
use capture_types::{CameraState, RunCooling};
use tokio::time::Instant;

impl crate::ExposureRuns {
    pub fn check_cooling(
        &self,
        camera: &DeviceId,
        cooling: Option<RunCooling>,
    ) -> Result<(), DeviceError> {
        let Some(cooling) = cooling else {
            return Ok(());
        };
        let Some(DeviceState::Camera(state)) =
            self.rig.get(&camera.0).and_then(|d| d.snapshot().state)
        else {
            return Err(rejected("Connect the camera to check cooling"));
        };
        cooling.check(&state).map_err(rejected)
    }
}

impl Operations {
    fn sensor(&self) -> Option<CameraState> {
        let now = self.camera().snapshot();
        if now.connection != Connection::Connected {
            return None;
        }
        match now.state {
            Some(DeviceState::Camera(c)) => Some(c),
            _ => None,
        }
    }

    /// A focus sweep or a slew can take longer than the initial cooling.
    pub fn temperature_ready(&self, policy: Option<RunCooling>) -> bool {
        policy.is_none_or(|p| self.sensor().is_some_and(|c| p.ready(&c, now_ms())))
    }

    /// Wait before doing any preparation that depends on time or pointing.
    /// A pause releases the camera immediately. A timer never authorizes
    /// the light on its own.
    pub async fn cool(
        &mut self,
        policy: RunCooling,
        tell: impl Fn(u64) + Send,
    ) -> Result<bool, Miss> {
        self.cool_while(policy, tell, || false).await
    }

    pub(crate) async fn cool_while(
        &mut self,
        policy: RunCooling,
        tell: impl Fn(u64) + Send,
        cancelled: impl Fn() -> bool + Send,
    ) -> Result<bool, Miss> {
        if self.cooled && self.temperature_ready(Some(policy)) {
            return Ok(true);
        }
        self.cooled = false;
        let timeout = Duration::from_secs(u64::from(policy.within_seconds));
        let deadline = Instant::now() + timeout;
        let mut earliest = 0;
        let mut first: Option<u64> = None;
        let mut sent = false;
        let mut reported = false;
        loop {
            self.check()?;
            if self.wanted() != Wanted::Frames || cancelled() {
                return Ok(false);
            }
            let now = now_ms();
            let mut why = "Camera disconnected";
            if let Some(c) = self.sensor() {
                policy.check(&c).map_err(Miss::Pause)?;
                let target = c.cooler.and_then(|c| c.target_c);
                if target != Some(policy.target_c) && !sent {
                    let command = DeviceCommand::Cool {
                        target_c: policy.target_c,
                    };
                    earliest = now;
                    self.camera()
                        .command_unless_stopped(command, self.stops)
                        .await
                        .map_err(|e| Miss::Pause(format!("Check cooler. {e}")))?;
                    sent = true;
                    first = None;
                    why = "Cooler did not start";
                } else if policy.ready(&c, now)
                    && let Some(at) = c.temperature_at_ms
                    && at >= earliest
                {
                    let start = *first.get_or_insert(at);
                    if at.saturating_sub(start) >= u64::from(policy.settle_seconds) * 1000 {
                        self.cooled = true;
                        return Ok(true);
                    }
                    why = "Temperature did not settle";
                } else {
                    first = None;
                    why = if c.temperature_c.is_none()
                        || c.temperature_at_ms
                            .is_none_or(|t| t < earliest || now.abs_diff(t) > 15_000)
                    {
                        "No fresh temperature"
                    } else if target != Some(policy.target_c) {
                        "Check cooler power"
                    } else {
                        "Temperature outside tolerance"
                    };
                }
            } else {
                earliest = now;
                first = None;
                sent = false;
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(Miss::Pause(format!(
                    "{why}. Target {} ± {} °C",
                    policy.target_c, policy.tolerance_c
                )));
            }
            if !reported {
                tell(now_ms().saturating_add(left.as_millis() as u64));
                reported = true;
            }
            self.wait(left.min(Duration::from_millis(200))).await?;
        }
    }
}
