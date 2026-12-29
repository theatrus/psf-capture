//! Exclude panel changes from physical exposures and mount motion from
//! admission through the owner's state refresh, even if the caller leaves.
use super::*;
use capture_types::{CoverPosition, FlatSource, PanelState};
use tokio::sync::{OwnedRwLockReadGuard, OwnedRwLockWriteGuard, RwLock};

pub(super) struct Gate {
    id: DeviceId,
    path: Arc<RwLock<()>>,
    // Park can proceed during an unresponsive lamp change. A physical
    // cover move still excludes *all* mount motion.
    movement: Arc<RwLock<()>>,
    changed: AtomicU64,
}

pub(super) enum Access {
    Read {
        _held: OwnedRwLockReadGuard<()>,
    },
    Write {
        _held: OwnedRwLockWriteGuard<()>,
        _cover: Option<OwnedRwLockWriteGuard<()>>,
    },
}

impl Gate {
    pub(super) fn new(id: DeviceId) -> Self {
        Self {
            id,
            path: Default::default(),
            movement: Default::default(),
            changed: AtomicU64::new(0),
        }
    }
}

impl DeviceHandle {
    /// Managed plans can only take lights. Check the path before unpark.
    pub fn sky_path(&self) -> Result<(), DeviceError> {
        self.board
            .shared
            .panel_check(&self.id, self.info.class, &DeviceCommand::look(1.), None)
            .map(drop)
    }

    /// Most recent verified panel reading on this camera's optical path.
    pub fn panel_state(&self) -> Result<PanelState, DeviceError> {
        let shared = &self.board.shared;
        let gate = shared
            .panel
            .get()
            .filter(|gate| shared.looks_through(&self.id).contains(&gate.id))
            .ok_or_else(|| reject("Connect a flat panel"))?;
        shared.panel_readback(gate)
    }

    /// Check a planned exposure independently of a later target slew.
    pub fn panel_ready(&self, step: &capture_types::ExposureStep) -> Result<(), DeviceError> {
        if let Some(level) = step.auto_flat.and_then(|f| f.brightness) {
            return self
                .panel_state()?
                .can_light(level)
                .map_err(DeviceError::Rejected);
        }
        let cmd = DeviceCommand::Expose {
            seconds: step.seconds,
            settings: step.settings,
            image_type: step.image_type,
            save: true,
            object: None,
        };
        self.board
            .shared
            .panel_check(
                &self.id,
                self.info.class,
                &cmd,
                step.auto_flat.map(|f| f.source),
            )
            .map(drop)
    }
}

fn fresh(s: &Snapshot) -> bool {
    s.connection == Connection::Connected
        && s.running.is_none()
        && !s.motion_blocked
        && s.read_at
            .is_some_and(|t| t.elapsed() <= Duration::from_secs(5))
}

fn reject(reason: &str) -> DeviceError {
    DeviceError::Rejected(reason.into())
}

impl Shared {
    pub(super) fn access_panel(
        &self,
        id: &DeviceId,
        class: DeviceClass,
        cmd: &DeviceCommand,
    ) -> Result<Option<Access>, DeviceError> {
        let Some(gate) = self.panel.get() else {
            return Ok(None);
        };
        if gate.id == *id {
            if matches!(
                cmd,
                DeviceCommand::Abort {} | DeviceCommand::Lamp { brightness: 0 }
            ) {
                gate.changed.fetch_add(1, Ordering::SeqCst);
            } else if matches!(
                cmd,
                DeviceCommand::Cover { .. } | DeviceCommand::Lamp { .. }
            ) {
                let held = gate
                    .path
                    .clone()
                    .try_write_owned()
                    .map_err(|_| reject("Wait for the exposure or move"))?;
                let cover = if matches!(cmd, DeviceCommand::Cover { .. }) {
                    Some(
                        gate.movement
                            .clone()
                            .try_write_owned()
                            .map_err(|_| reject("Wait for park"))?,
                    )
                } else {
                    None
                };
                return Ok(Some(Access::Write {
                    _held: held,
                    _cover: cover,
                }));
            }
        } else if (class == DeviceClass::Camera
            && matches!(cmd, DeviceCommand::Expose { .. })
            && self.looks_through(id).contains(&gate.id))
            || (class == DeviceClass::Mount
                && (cmd.moves() || matches!(cmd, DeviceCommand::PulseGuide { .. })))
        {
            let lock = if class == DeviceClass::Mount && matches!(cmd, DeviceCommand::Park {}) {
                &gate.movement
            } else {
                &gate.path
            };
            let held = lock
                .clone()
                .try_read_owned()
                .map_err(|_| reject("Wait for the panel"))?;
            return Ok(Some(Access::Read { _held: held }));
        }
        Ok(None)
    }

    fn panel_readback(&self, gate: &Gate) -> Result<PanelState, DeviceError> {
        self.views()
            .devices
            .get(&gate.id)
            .and_then(|(_, snapshot)| {
                let s = snapshot.borrow();
                if fresh(&s)
                    && let Some(DeviceState::CoverCalibrator(at)) = &s.state
                {
                    Some(*at)
                } else {
                    None
                }
            })
            .ok_or_else(|| reject("Check the panel connection"))
    }

    pub(super) fn panel_check(
        &self,
        id: &DeviceId,
        class: DeviceClass,
        cmd: &DeviceCommand,
        source: Option<FlatSource>,
    ) -> Result<Option<(u64, PanelState)>, DeviceError> {
        let Some(gate) = self.panel.get() else {
            return Ok(None);
        };
        if gate.id == *id && matches!(cmd, DeviceCommand::Cover { .. }) {
            // Cover movement is attended. A connected mount must be at rest.
            for (info, snapshot) in self.views().devices.values() {
                if info.class == DeviceClass::Mount {
                    let s = snapshot.borrow();
                    if !fresh(&s)
                        || !matches!(&s.state,Some(DeviceState::Mount(at))
                        if at.parked && !at.tracking && !at.slewing && at.position_state!=PositionState::Unknown)
                    {
                        return Err(reject("Park the mount before moving the cover"));
                    }
                }
            }
        }
        let expose = class == DeviceClass::Camera
            && matches!(cmd, DeviceCommand::Expose { .. })
            && self.looks_through(id).contains(&gate.id);
        let mount = class == DeviceClass::Mount
            && matches!(
                cmd,
                DeviceCommand::Slew { .. }
                    | DeviceCommand::Tracking { enabled: true }
                    | DeviceCommand::Unpark {}
                    | DeviceCommand::FindHome {}
            );
        if !expose && !mount {
            return Ok(None);
        }
        let state = self.panel_readback(gate)?;
        if mount
            && (!state.dark()
                || !matches!(
                    state.cover,
                    CoverPosition::Open | CoverPosition::Closed | CoverPosition::Absent
                ))
        {
            return Err(reject("Stop the panel and turn off the lamp"));
        }
        if let DeviceCommand::Expose { image_type, .. } = cmd {
            state
                .permits(*image_type, source)
                .map_err(DeviceError::Rejected)?;
        }
        Ok(Some((gate.changed.load(Ordering::SeqCst), state)))
    }
}
