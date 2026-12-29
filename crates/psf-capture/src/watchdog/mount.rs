//! One recovery path for native workers and bridged mounts. A park is
//! confirmed from fresh samples before a roof can be told to close.
use anyhow::{Result, bail};
use capture_device::{DeviceError, Driver, Interrupt};
use capture_types::{DeviceCommand, DeviceState, MountState, PositionState};
use std::time::{Duration, Instant};

const HALT: Duration = Duration::from_secs(10);
const PARKS: Duration = Duration::from_secs(300);
const TICK: Duration = Duration::from_millis(200);
const CONFIRMS: u32 = 3;
// One full second between the first and last stationary sample.
const STOP_CONFIRMS: u32 = 6;

pub(super) struct WasMoving {
    pub slewing: bool,
    pub tracking: bool,
    pub still_tracking: bool,
}
pub(super) struct Recovery(pub Box<dyn Driver>);
impl Drop for Recovery {
    fn drop(&mut self) {
        // On timeout or handoff the driver stops any remaining slew.
        self.0.close();
    }
}

impl Recovery {
    fn read(&mut self) -> Result<MountState> {
        match self.0.state()? {
            DeviceState::Mount(state) => Ok(state),
            _ => bail!("Expected a mount"),
        }
    }
    fn initial(&mut self) -> Result<MountState> {
        // Modern ASCOM connections can complete asynchronously. Retry
        // status only, and only before sending any motion.
        let until = Instant::now() + HALT;
        loop {
            match self.read() {
                Err(e)
                    if matches!(e.downcast_ref::<DeviceError>(), Some(DeviceError::Lost(_)))
                        && Instant::now() < until =>
                {
                    std::thread::sleep(TICK);
                }
                result => return result,
            }
        }
    }
    fn send(&mut self, cmd: DeviceCommand) -> Result<()> {
        Ok(self.0.command(&cmd, &Interrupt::default())?)
    }
    fn halt(&mut self, now: MountState) -> Result<MountState> {
        if !now.slewing {
            return Ok(now);
        }
        self.send(DeviceCommand::Abort {})?;
        let until = Instant::now() + HALT;
        loop {
            let state = self.read()?;
            if !state.slewing {
                return Ok(state);
            }
            if Instant::now() >= until {
                bail!("Mount still slewing");
            }
            std::thread::sleep(TICK);
        }
    }
    pub fn stop(&mut self, tracking: bool) -> Result<WasMoving> {
        let was = self.initial()?;
        let mut now = self.halt(was.clone())?;
        // Some mounts resume tracking on the first tick *after* an abort.
        // Wait for sustained readback. Only send a stop when tracking is
        // actually observed, including if it resumes during the checks.
        let mut confirmed = 0;
        let mut sent = false;
        let required = if tracking { STOP_CONFIRMS } else { CONFIRMS };
        let until = Instant::now() + HALT;
        loop {
            if tracking && now.tracking && !sent {
                self.send(DeviceCommand::Tracking { enabled: false })?;
                sent = true;
            }
            confirmed = if !now.slewing && !(tracking && now.tracking) {
                confirmed + 1
            } else {
                0
            };
            if confirmed >= required {
                return Ok(WasMoving {
                    slewing: was.slewing,
                    tracking: was.tracking || sent,
                    still_tracking: now.tracking,
                });
            }
            if Instant::now() >= until {
                bail!("The mount was told to stop, and still moves");
            }
            std::thread::sleep(TICK);
            now = self.read()?;
        }
    }
    pub fn park(
        &mut self,
        may_move: bool,
        mut give_way: impl FnMut() -> Result<bool>,
    ) -> Result<bool> {
        let began = Instant::now();
        let first = self.initial()?;
        let now = self.halt(first)?;
        if !now.parked {
            if !may_move {
                bail!("Cannot park until the roof is open");
            }
            if now.position_state == PositionState::Unknown || now.fault.is_some() {
                bail!("Check mount position before parking");
            }
            if give_way()? {
                return Ok(false);
            }
            self.send(DeviceCommand::Park {})?;
        }
        let mut confirmed = 0;
        loop {
            let now = self.read()?;
            if let Some(fault) = now.fault {
                bail!("{fault}");
            }
            if now.parked && now.position_state == PositionState::Unknown {
                bail!("Parked mount position unknown");
            }
            confirmed = if now.parked && !now.slewing && !now.tracking {
                confirmed + 1
            } else {
                0
            };
            if give_way()? {
                return Ok(false);
            }
            if confirmed >= CONFIRMS {
                return Ok(true);
            }
            if began.elapsed() > PARKS {
                bail!("Mount failed to park within five minutes");
            }
            std::thread::sleep(TICK);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use capture_device::DriverInfo;
    use capture_types::{Backend, DeviceClass, Homing};
    use std::sync::{Arc, Mutex};
    type Log = Arc<Mutex<Vec<DeviceCommand>>>;

    struct Scope {
        log: Log,
        state: MountState,
        ticks: u8,
    }
    impl Driver for Scope {
        fn info(&self) -> DriverInfo {
            DriverInfo {
                class: DeviceClass::Mount,
                backend: Backend::Indi,
                name: "Test".into(),
            }
        }
        fn state(&mut self) -> Result<DeviceState, DeviceError> {
            // A stop can complete one or two polls before tracking resumes.
            self.ticks = self.ticks.saturating_sub(1);
            if self.ticks == 1 {
                self.state.tracking = true;
            }
            Ok(DeviceState::Mount(self.state.clone()))
        }
        fn command(&mut self, cmd: &DeviceCommand, _: &Interrupt) -> Result<(), DeviceError> {
            self.log.lock().unwrap().push(cmd.clone());
            match cmd {
                DeviceCommand::Abort {} => {
                    self.state.slewing = false;
                    self.state.tracking = false;
                    self.ticks = 4;
                }
                DeviceCommand::Tracking { enabled: false } => self.state.tracking = false,
                DeviceCommand::Park {} => {
                    self.state.parked = true;
                    self.ticks = 0;
                    self.state.tracking = false;
                }
                _ => panic!("unexpected motion {cmd:?}"),
            }
            Ok(())
        }
    }

    fn mount(slewing: bool) -> (Recovery, Log) {
        let log = Log::default();
        let state = MountState {
            model: None,
            controls: None,
            ra_hours: 5.,
            dec_degrees: 45.,
            tracking: false,
            slewing,
            parked: false,
            at_home: false,
            homing: Homing::None,
            can_set_home: false,
            can_guide: false,
            guide_rate: None,
            sidereal_zero_ms: None,
            position_state: PositionState::Assumed,
            fault: None,
            pier_side: None,
        };
        (
            Recovery(Box::new(Scope {
                log: log.clone(),
                state,
                ticks: 0,
            })),
            log,
        )
    }
    #[test]
    fn recovery_catches_tracking_that_restarts_after_two_idle_samples() {
        let (mut mount, log) = mount(true);
        let was = mount.stop(true).unwrap();
        assert!(was.slewing && !was.still_tracking);
        assert!(matches!(
            &log.lock().unwrap()[..],
            [
                DeviceCommand::Abort {},
                DeviceCommand::Tracking { enabled: false }
            ]
        ));
    }
    #[test]
    fn recovery_never_parks_below_a_closed_roof_or_after_handoff() {
        let (mut mount, log) = mount(false);
        assert!(mount.park(false, || Ok(false)).is_err());
        assert!(!mount.park(true, || Ok(true)).unwrap());
        assert!(log.lock().unwrap().is_empty());
        let mut checks = 0;
        assert!(
            mount
                .park(true, || {
                    checks += 1;
                    Ok(false)
                })
                .unwrap()
        );
        assert!(checks >= CONFIRMS);
        assert!(matches!(&log.lock().unwrap()[..], [DeviceCommand::Park {}]));
    }
}
