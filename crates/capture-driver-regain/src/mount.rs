//! regain's native mount drivers.
//!
//! Every mount is wrapped in regain's position guard, as regain's own
//! worker wraps it, so a mount whose count was lost (a crash, a power cut
//! away from home, a sync far from where it points) refuses motion until
//! its position is re-established.
//!
//! A real mount's driver runs in a worker process that can be killed when
//! it hangs; see [`crate::mount_worker`]. Only the simulated mount of the
//! simulated rig, and tests, run theirs in this process.

use crate::memory::Memory;
use anyhow::Result;
use capture_astro::sidereal_zero;
use capture_device::{DeviceError, Driver, DriverInfo, Interrupt, frame::now_ms, not_for};
use capture_types::{
    Backend, DeviceClass, DeviceCommand, DeviceState, GuideDirection, Homing, MountState, PierSide,
    PositionState,
};
use regain_mount::guard::Guarded;
use regain_mount::{Equatorial, Mount};
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// A regain mount driver behind regain's position guard.
pub struct RegainMount {
    name: String,
    backend: Backend,
    /// Guarded, here or at the other end of a worker's pipes.
    mount: Box<dyn Mount>,
    /// A moment at which it was 0 h local sidereal time.
    sidereal_zero_ms: Option<u64>,
    memory: Option<Memory>,
    hold: Option<String>,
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
        let mount = Box::new(Guarded::open(mount, state)?);
        let mut this = Self::over(name, mount);
        this.name = format!("{} ({})", this.name, this.model());
        Ok(this)
    }

    /// Uses a mount that is guarded already.
    pub(crate) fn over(name: impl Into<String>, mount: Box<dyn Mount>) -> Self {
        Self {
            name: name.into(),
            backend: Backend::Regain,
            mount,
            sidereal_zero_ms: None,
            memory: None,
            hold: None,
        }
    }

    pub(crate) fn checked(mut self, memory: Result<Option<Memory>>) -> Self {
        match memory {
            Ok(file) => self.memory = file,
            Err(e) => self.hold = Some(format!("{e:#}")),
        }
        self
    }

    pub(crate) fn stop_only(mut self, reason: String) -> Self {
        self.hold = Some(reason);
        self.sidereal_zero_ms = None;
        self
    }

    pub(crate) fn model(&self) -> String {
        let identity = self.mount.identity();
        format!("{}, firmware {}", identity.model, identity.firmware)
    }

    /// With the local sidereal time, in hours, as it is now. Without it
    /// nobody can say when a target crosses the meridian.
    pub fn with_sidereal_time(mut self, hours: f64) -> Self {
        self.sidereal_zero_ms = Some(sidereal_zero(hours, now_ms()));
        self
    }

    /// regain's simulated iOptron CEM40, answering at the wire level.
    pub fn simulated_ioptron(state: Option<PathBuf>) -> Result<Self> {
        let simulation = regain_ioptron::simulation::new();
        // its sky starts at a set time, whatever the clock says
        let hours = simulation.mount.lst(Instant::now());
        let driver = regain_ioptron::IoptronMount::new(simulation)?;
        let memory = state.as_deref().map(Memory::simulated).transpose()?;
        let mut mount = Self::new("Simulated mount", Box::new(driver), state)?.checked(Ok(memory));
        mount.backend = Backend::Simulator;
        Ok(mount.with_sidereal_time(hours))
    }

    /// Guides, until the pulse is over.
    fn pulse(
        &mut self,
        direction: GuideDirection,
        milliseconds: u32,
        interrupt: &Interrupt,
    ) -> Result<(), DeviceError> {
        let direction = match direction {
            GuideDirection::North => regain_mount::GuideDirection::North,
            GuideDirection::South => regain_mount::GuideDirection::South,
            GuideDirection::East => regain_mount::GuideDirection::East,
            GuideDirection::West => regain_mount::GuideDirection::West,
        };
        let sent = Instant::now();
        if let Err(e) = self.mount.pulse_guide(direction, milliseconds) {
            return Err(self.classify(e, false));
        }
        // most mounts time the pulse themselves, and answer before its end
        let length = Duration::from_millis(milliseconds.into());
        if !interrupt.sleep(length.saturating_sub(sent.elapsed())) {
            return Err(DeviceError::Aborted("The guide pulse was aborted".into()));
        }
        Ok(())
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
            name: self.name.clone(),
            backend: self.backend,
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
        if self.hold.is_none()
            && let Some(file) = &self.memory
            && let Err(error) = file.verify(&s)
        {
            self.hold = Some(format!("{error:#}"));
        }
        let can = self.mount.capabilities();
        Ok(DeviceState::Mount(MountState {
            model: Some(self.model()),
            ra_hours: s.position.ra_hours,
            dec_degrees: s.position.dec_degrees,
            position_state: match s.position_state {
                _ if self.hold.is_some() => PositionState::Unknown,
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
            homing: match (can.home_search, can.home) {
                (true, _) => Homing::Search,
                (_, true) => Homing::GoTo,
                _ => Homing::None,
            },
            controls: None,
            can_set_home: can.set_home,
            can_guide: can.pulse_guide,
            guide_rate: s.guide_rate,
            sidereal_zero_ms: self.sidereal_zero_ms,
            fault: self.hold.clone().or(s.fault),
        }))
    }

    fn command(
        &mut self,
        command: &DeviceCommand,
        interrupt: &Interrupt,
    ) -> Result<(), DeviceError> {
        if let Some(reason) = &self.hold
            && !matches!(
                command,
                DeviceCommand::Abort {} | DeviceCommand::Tracking { enabled: false }
            )
        {
            return Err(DeviceError::Rejected(reason.clone()));
        }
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
            DeviceCommand::FindHome {} if self.mount.capabilities().home_search => {
                self.mount.search_home()
            }
            DeviceCommand::FindHome {} => self.mount.find_home(),
            DeviceCommand::SetHome {} => self.mount.set_home_here(),
            DeviceCommand::ConfirmPosition {} => self.mount.confirm_position(),
            DeviceCommand::PulseGuide {
                direction,
                milliseconds,
            } => return self.pulse(direction, milliseconds, interrupt),
            DeviceCommand::Expose { .. }
            | DeviceCommand::RetrySave { .. }
            | DeviceCommand::SetCamera { .. }
            | DeviceCommand::Cool { .. }
            | DeviceCommand::CoolerOff {}
            | DeviceCommand::MoveFocuser { .. }
            | DeviceCommand::Cover { .. }
            | DeviceCommand::Power { .. }
            | DeviceCommand::Lamp { .. }
            | DeviceCommand::Rotate { .. }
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
    use capture_types::{Connection, DeviceId, JournalRecord};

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

        assert!(there.can_guide && there.guide_rate == Some(0.5));
        // half the sidereal rate for 2 s, 15" away in declination
        let started = Instant::now();
        let north = DeviceCommand::PulseGuide {
            direction: GuideDirection::North,
            milliseconds: 2_000,
        };
        m.command(north).await.unwrap();
        assert!(started.elapsed() >= Duration::from_secs(2));
        let moved = (mount_state(&rig).dec_degrees - there.dec_degrees) * 3600.0;
        assert!((moved - 15.0).abs() < 0.5, "{moved}");

        assert!(matches!(
            m.command(DeviceCommand::Slew {
                ra_hours: 25.0,
                dec_degrees: 0.0
            })
            .await,
            Err(DeviceError::Rejected(_))
        ));
        assert!(matches!(
            m.command(DeviceCommand::look(1.0)).await,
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

    use regain_ioptron::simulation::{self, Shared};
    use std::sync::{Arc, Mutex};

    /// A rig with a mount that outlives it, as a real one does.
    async fn connected(sim: &Shared, state: &std::path::Path) -> Rig {
        let driver = regain_ioptron::IoptronMount::new(sim.clone()).unwrap();
        let mount = RegainMount::new("Mount", Box::new(driver), Some(state.into())).unwrap();
        let mut rig = Rig::in_memory().unwrap();
        let config = OwnerConfig {
            poll_interval: Duration::from_millis(50),
            command_deadline: Duration::from_secs(5),
        };
        rig.add(DeviceId::new("mount"), Box::new(mount), config)
            .unwrap();
        assert!(
            rig.get("mount")
                .unwrap()
                .settled(Duration::from_secs(5))
                .await
        );
        rig
    }

    async fn until(rig: &Rig, what: &str, is: impl Fn(&MountState) -> bool) -> MountState {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let now = mount_state(rig);
            if is(&now) {
                return now;
            }
            assert!(Instant::now() < deadline, "never {what}: {now:?}");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    const AWAY: DeviceCommand = DeviceCommand::Slew {
        ra_hours: 6.0,
        dec_degrees: 60.0,
    };

    /// Slews away from home, then cuts the mount's power.
    async fn lose_power_away(sim: &Shared, state: &std::path::Path) {
        let rig = connected(sim, state).await;
        let mount = rig.get("mount").unwrap();
        mount.command(AWAY).await.unwrap();
        until(&rig, "there", |m| !m.slewing && !m.at_home).await;
        assert!(rig.shutdown(Duration::from_secs(2)).is_empty());
        sim.0.lock().unwrap().mount.power_cycle(Instant::now());
    }

    fn simulated(code: &str) -> (Shared, tempfile::TempDir) {
        let mut sim = simulation::new();
        sim.code = code.into();
        let folder = tempfile::tempdir().unwrap();
        (Shared(Arc::new(Mutex::new(sim))), folder)
    }

    #[tokio::test]
    async fn a_mount_that_lost_its_position_searches_for_home() {
        let (sim, folder) = simulated("0040"); // a CEM40
        let state = folder.path().join("mount.json");
        lose_power_away(&sim, &state).await;

        let rig = connected(&sim, &state).await;
        let lost = mount_state(&rig);
        assert_eq!(lost.position_state, PositionState::Unknown);
        assert_eq!((lost.homing, lost.can_set_home), (Homing::Search, true));
        let mount = rig.get("mount").unwrap();
        let refused = mount.command(AWAY).await;
        assert!(matches!(refused, Err(DeviceError::Rejected(_))));

        // one that is stopped proves nothing
        let stop = async {
            until(&rig, "searching", |m| m.slewing).await;
            assert!(matches!(
                mount.summary().running,
                Some(DeviceCommand::FindHome {})
            ));
            assert!(matches!(
                mount.command(AWAY).await,
                Err(DeviceError::Rejected(_))
            ));
            mount.command(DeviceCommand::Abort {}).await.unwrap();
        };
        let (search, ()) = tokio::join!(mount.command(DeviceCommand::FindHome {}), stop);
        assert!(matches!(search, Err(DeviceError::Aborted(_))), "{search:?}");
        assert!(!mount.summary().home.unwrap().verified());
        let stopped = until(&rig, "still", |m| !m.slewing).await;
        assert_eq!(stopped.position_state, PositionState::Unknown);

        mount.command(DeviceCommand::FindHome {}).await.unwrap();
        assert!(mount.summary().home.unwrap().verified());
        let home = until(&rig, "home", |m| !m.slewing && m.at_home).await;
        assert_eq!(home.position_state, PositionState::Known);
        let changes: Vec<_> = rig
            .journal()
            .recent_of("position_state_changed", 10)
            .unwrap()
            .into_iter()
            .map(|entry| entry.record)
            .collect();
        let change = |position_state| JournalRecord::PositionStateChanged { position_state };
        assert_eq!(
            changes,
            [change(PositionState::Known), change(PositionState::Unknown)],
            "the newest first"
        );
        mount.command(AWAY).await.unwrap();
        assert!(rig.shutdown(Duration::from_secs(2)).is_empty());
    }

    #[tokio::test]
    async fn a_search_that_fails_says_why_and_can_be_tried_again() {
        let (sim, folder) = simulated("0040");
        let state = folder.path().join("mount.json");
        lose_power_away(&sim, &state).await;
        let rig = connected(&sim, &state).await;
        let mount = rig.get("mount").unwrap();
        {
            let mount = &mut sim.0.lock().unwrap().mount;
            mount.position.dec_degrees = 0.0;
            mount.at_home = false;
        }
        until(&rig, "at the equator", |m| m.dec_degrees < 1.0).await;
        let jam = async {
            until(&rig, "under way", |m| m.dec_degrees > 5.0).await;
            sim.0.lock().unwrap().mount.abort(Instant::now());
        };
        let (search, ()) = tokio::join!(mount.command(DeviceCommand::FindHome {}), jam);
        assert!(search.is_err());
        assert!(!mount.summary().home.unwrap().verified());
        let failed = until(&rig, "failed", |m| !m.slewing).await;
        assert_eq!(failed.position_state, PositionState::Unknown);
        let why = failed.fault.expect("a reason");
        assert!(why.starts_with("Home search failed"), "{why}");
        let connection = mount.summary().connection;
        assert_eq!(connection, Connection::Faulted { reason: why });

        mount.command(DeviceCommand::FindHome {}).await.unwrap();
        assert!(mount.summary().home.unwrap().verified());
        let home = until(&rig, "home", |m| !m.slewing && m.at_home).await;
        assert_eq!(home.position_state, PositionState::Known);
        assert_eq!(home.fault, None);
        assert!(rig.shutdown(Duration::from_secs(2)).is_empty());
    }

    #[tokio::test]
    async fn a_mount_without_home_sensors_is_told_where_it_is() {
        let (sim, folder) = simulated("0026"); // a CEM26
        let state = folder.path().join("mount.json");
        for told in [DeviceCommand::SetHome {}, DeviceCommand::ConfirmPosition {}] {
            lose_power_away(&sim, &state).await;
            let rig = connected(&sim, &state).await;
            let lost = mount_state(&rig);
            assert_eq!(lost.position_state, PositionState::Unknown);
            assert_eq!(lost.homing, Homing::GoTo);
            let mount = rig.get("mount").unwrap();
            // it no longer knows where that is
            let refused = mount.command(DeviceCommand::FindHome {}).await;
            assert!(matches!(refused, Err(DeviceError::Rejected(_))));

            mount.command(told).await.unwrap();
            until(&rig, "trusted", |m| {
                m.position_state == PositionState::Assumed
            })
            .await;
            mount.command(AWAY).await.unwrap();
            until(&rig, "there", |m| !m.slewing && !m.at_home).await;
            mount.command(DeviceCommand::FindHome {}).await.unwrap();
            until(&rig, "home", |m| !m.slewing && m.at_home).await;
            assert!(rig.shutdown(Duration::from_secs(2)).is_empty());
        }
    }
}
