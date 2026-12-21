//! regain's native mount drivers.
//!
//! Every mount is wrapped in regain's position guard, as regain's own
//! worker wraps it, so a mount whose count was lost (a crash, a power cut
//! away from home, a sync far from where it points) refuses motion until
//! its position is re-established.
//!
//! This first adapter runs the driver in the daemon's process, on the
//! device's owner thread. regain's mount drivers are plain Rust over a
//! serial or TCP link, with no vendor SDK, but the design still puts every
//! driver in a worker process that can be killed when it hangs. The
//! adapter for `regain-device VENDOR mount serve` workers comes next, and
//! takes the same place.

use anyhow::Result;
use capture_device::{DeviceError, Driver, DriverInfo, Interrupt, not_for};
use capture_types::{
    Backend, DeviceClass, DeviceCommand, DeviceState, MountState, PierSide, PositionState,
};
use regain_mount::guard::Guarded;
use regain_mount::{Equatorial, Mount};
use std::path::PathBuf;

/// A regain mount driver behind regain's position guard.
pub struct RegainMount {
    name: String,
    mount: Guarded,
}

impl RegainMount {
    /// Wraps a connected driver. `state` is the guard's state file, which
    /// keeps the position state between runs; without one, the position is
    /// assumed at every start.
    pub fn new(
        name: impl Into<String>,
        mount: Box<dyn Mount>,
        state: Option<PathBuf>,
    ) -> Result<Self> {
        Ok(Self {
            name: name.into(),
            mount: Guarded::open(mount, state)?,
        })
    }

    /// regain's simulated iOptron CEM40, answering at the wire level.
    pub fn simulated_ioptron(state: Option<PathBuf>) -> Result<Self> {
        let driver = regain_ioptron::IoptronMount::new(regain_ioptron::simulation::new())?;
        Self::new("Simulated mount", Box::new(driver), state)
    }

    /// Sorts a failed regain call into the five results. regain latches a
    /// fault when an exchange fails; a refusal without a fault changed
    /// nothing.
    fn classify(&mut self, error: anyhow::Error, moves: bool) -> DeviceError {
        let message = format!("{error:#}");
        match self.mount.status() {
            Ok(s) if s.fault.is_none() => DeviceError::Rejected(message),
            Ok(_) if moves => DeviceError::Uncertain(message),
            Ok(_) => DeviceError::Failed(message),
            Err(_) if moves => DeviceError::Uncertain(message),
            Err(read) => DeviceError::Lost(format!("{message}; then {read:#}")),
        }
    }
}

impl Driver for RegainMount {
    fn info(&self) -> DriverInfo {
        DriverInfo {
            class: DeviceClass::Mount,
            name: format!(
                "{} ({}, firmware {})",
                self.name,
                self.mount.identity().model,
                self.mount.identity().firmware
            ),
            backend: Backend::Regain,
        }
    }

    fn poll(&mut self) {
        self.mount.poll();
    }

    fn state(&mut self) -> Result<DeviceState, DeviceError> {
        let s = self
            .mount
            .status()
            .map_err(|e| DeviceError::Lost(format!("{e:#}")))?;
        Ok(DeviceState::Mount(MountState {
            ra_hours: s.position.ra_hours,
            dec_degrees: s.position.dec_degrees,
            position_state: match s.position_state {
                regain_mount::PositionState::Known => PositionState::Known,
                regain_mount::PositionState::Assumed => PositionState::Assumed,
                regain_mount::PositionState::Unknown => PositionState::Unknown,
            },
            pier_side: s.pier_side.map(|p| match p {
                regain_mount::PierSide::East => PierSide::East,
                regain_mount::PierSide::West => PierSide::West,
            }),
            tracking: s.tracking,
            slewing: s.slewing,
            parked: s.parked,
            at_home: s.at_home,
            fault: s.fault,
        }))
    }

    fn command(&mut self, command: &DeviceCommand, _: &Interrupt) -> Result<(), DeviceError> {
        let result = match *command {
            DeviceCommand::Slew {
                ra_hours,
                dec_degrees,
            } => match Equatorial::new(ra_hours, dec_degrees) {
                Ok(target) => self.mount.slew(target),
                Err(e) => return Err(DeviceError::Rejected(format!("{e:#}"))),
            },
            DeviceCommand::Abort {} => self.mount.abort(),
            DeviceCommand::Tracking { enabled } => self.mount.set_tracking(enabled),
            DeviceCommand::Park {} => self.mount.park(),
            DeviceCommand::Unpark {} => self.mount.unpark(),
            DeviceCommand::Expose { .. }
            | DeviceCommand::MoveFocuser { .. }
            | DeviceCommand::SelectFilter { .. } => {
                return Err(not_for(DeviceClass::Mount, command));
            }
        };
        result.map_err(|e| self.classify(e, command.moves()))
    }

    fn close(&mut self) {
        if self.mount.status().is_ok_and(|s| s.slewing) {
            let _ = self.mount.abort();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use capture_device::{OwnerConfig, Rig};
    use capture_types::{Connection, DeviceId};
    use std::time::Duration;

    fn mount_state(rig: &Rig) -> MountState {
        match rig.get("mount").unwrap().summary().state {
            Some(DeviceState::Mount(m)) => m,
            other => panic!("{other:?}"),
        }
    }

    #[tokio::test]
    async fn the_simulated_ioptron_slews_parks_and_refuses() {
        let mut rig = Rig::in_memory().unwrap();
        rig.add(
            DeviceId::new("mount"),
            Box::new(RegainMount::simulated_ioptron(None).unwrap()),
            OwnerConfig {
                poll_interval: Duration::from_millis(50),
                command_deadline: Duration::from_secs(5),
            },
        )
        .unwrap();
        let m = rig.get("mount").unwrap();
        assert!(m.settled(Duration::from_secs(5)).await);
        assert!(m.info().name.contains("CEM40"), "{}", m.info().name);
        let start = mount_state(&rig);
        assert!(start.at_home);
        assert_eq!(start.position_state, PositionState::Assumed);
        assert_eq!(m.summary().connection, Connection::Connected);

        // the simulator's site is 40°N; LST 6h puts RA 6h on the meridian
        m.command(DeviceCommand::Slew {
            ra_hours: 6.0,
            dec_degrees: 60.0,
        })
        .await
        .unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while mount_state(&rig).slewing || mount_state(&rig).at_home {
            assert!(std::time::Instant::now() < deadline, "the slew never ended");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let there = mount_state(&rig);
        assert!((there.dec_degrees - 60.0).abs() < 0.1, "{there:?}");
        assert!(there.tracking);

        assert!(matches!(
            m.command(DeviceCommand::Slew {
                ra_hours: 25.0,
                dec_degrees: 0.0
            })
            .await,
            Err(DeviceError::Rejected(_))
        ));
        assert!(matches!(
            m.command(DeviceCommand::Expose { seconds: 1.0 }).await,
            Err(DeviceError::Rejected(_))
        ));
        m.command(DeviceCommand::Park {}).await.unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while !mount_state(&rig).parked {
            assert!(std::time::Instant::now() < deadline, "never parked");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(rig.shutdown(Duration::from_secs(2)).is_empty());
    }
}
