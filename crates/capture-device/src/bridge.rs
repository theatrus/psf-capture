//! Preserve the loss of a bridge mount's reference. An ordinary driver
//! read can report RA and Dec without knowing whether the axes lost power.
use super::*;
use crate::frame::now_ms;
use capture_types::{Backend, MountState, MountWatch, PositionCheck, PositionIssue};

const INTERVAL: Duration = Duration::from_secs(1);
const FRESH: Duration = Duration::from_secs(5);

#[derive(Default)]
pub(super) struct Watch(Mutex<Status>);

#[derive(Default)]
struct Status {
    connected: bool,
    check: Option<PositionCheck>,
    sample: Option<(Instant, MountState)>,
}

fn save(shared: &Shared, id: &DeviceId, watch: MountWatch) -> Result<u64, StoreError> {
    shared
        .record(
            Some(id),
            JournalRecord::MountWatch {
                profile: shared.mount_profile().to_owned(),
                watch,
            },
        )
        .map(|entry| entry.at_ms)
}

impl Watch {
    pub(super) fn open(
        shared: &Shared,
        id: &DeviceId,
        info: &DriverInfo,
    ) -> Result<Option<Self>, StoreError> {
        if info.class != DeviceClass::Mount
            || !matches!(
                info.backend,
                Backend::Indi | Backend::Alpaca | Backend::Ascom
            )
        {
            return Ok(None);
        }
        // Commit before publishing the driver. A killed owner cannot
        // release the watch in Drop, nor can a new process clear its hold.
        let prior = shared.journal.mount_watch(id, shared.mount_profile())?;
        let check = match prior {
            Some((at_ms, MountWatch::Check { reason })) => Some(PositionCheck {
                at_ms,
                reason,
                readings: 0,
            }),
            Some((_, MountWatch::Open)) => {
                let reason = PositionIssue::Restarted;
                let at_ms = save(shared, id, MountWatch::Check { reason })?;
                Some(PositionCheck {
                    at_ms,
                    reason,
                    readings: 0,
                })
            }
            _ => {
                save(shared, id, MountWatch::Open)?;
                None
            }
        };
        Ok(Some(Self(Mutex::new(Status {
            check,
            ..Default::default()
        }))))
    }

    fn lock(&self) -> MutexGuard<'_, Status> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl Status {
    fn block(&mut self, board: &Board, reason: PositionIssue) {
        self.sample = None;
        if let Some(check) = &mut self.check {
            check.readings = 0;
            return;
        }
        // A write failure leaves Open in the journal. The next owner
        // still needs confirmation, even if this particular reason is lost.
        let at_ms =
            save(&board.shared, &board.id, MountWatch::Check { reason }).unwrap_or_else(|e| {
                tracing::error!(device = %board.id, error = %e, "record position check");
                now_ms()
            });
        self.check = Some(PositionCheck {
            at_ms,
            reason,
            readings: 0,
        });
    }

    fn observe(&mut self, board: &Board, at: Instant, read: &mut Result<DeviceState, DeviceError>) {
        let Ok(DeviceState::Mount(m)) = read else {
            if self.connected || self.check.is_some() {
                self.block(board, PositionIssue::ConnectionLost);
            }
            return;
        };
        self.connected = true;
        if m.fault.is_some()
            || m.position_state == PositionState::Unknown
            || (m.at_home && m.slewing)
            || (m.parked && (m.tracking || m.slewing))
        {
            self.block(board, PositionIssue::ConflictingReadings);
        } else if let Some(check) = &mut self.check {
            if m.slewing || m.tracking {
                self.sample = None;
                check.readings = 0;
            } else {
                let stalled = self.sample.as_ref().is_none_or(|(then, prior)| {
                    at.duration_since(*then) > FRESH || !consistent(prior, m)
                });
                if stalled {
                    self.sample = Some((at, m.clone()));
                    check.readings = 1;
                } else if let Some((then, _)) = &self.sample
                    && at.duration_since(*then) >= INTERVAL
                {
                    self.sample = Some((at, m.clone()));
                    check.readings = (check.readings + 1).min(3);
                }
            }
        }
        if self.check.is_some() {
            m.position_state = PositionState::Unknown;
        }
    }
}

fn consistent(a: &MountState, b: &MountState) -> bool {
    let hours = (a.ra_hours - b.ra_hours).abs();
    a.model == b.model
        && a.pier_side == b.pier_side
        && a.at_home == b.at_home
        && a.parked == b.parked
        && a.position_state == b.position_state
        && (a.dec_degrees - b.dec_degrees).abs() <= 0.05
        && hours.min(24. - hours) * 15. <= 0.05
}

impl Board {
    pub(super) fn position_check(&self) -> Option<PositionCheck> {
        self.bridge.as_ref().and_then(|watch| watch.lock().check)
    }

    pub(super) fn uncertain_motion(&self) {
        if let Some(watch) = &self.bridge {
            watch.lock().block(self, PositionIssue::MotionUncertain);
        }
    }

    pub(super) fn position_allowed(&self, command: &DeviceCommand) -> Result<(), DeviceError> {
        if self.position_check().is_some()
            && !matches!(
                command,
                DeviceCommand::Abort {}
                    | DeviceCommand::Tracking { enabled: false }
                    | DeviceCommand::ConfirmPosition {}
            )
        {
            return Err(DeviceError::Rejected("Verify mount position".into()));
        }
        Ok(())
    }

    pub(super) fn observe_position(&self, read: &mut Result<DeviceState, DeviceError>) {
        if let Some(watch) = &self.bridge {
            watch.lock().observe(self, Instant::now(), read);
        }
    }

    pub(super) fn release_position(&self) {
        let Some(watch) = &self.bridge else { return };
        let snapshot = self.snapshot.borrow().clone();
        let mut state = watch.lock();
        if state.check.is_some() {
            return;
        }
        if !state.connected {
            state.block(self, PositionIssue::ConnectionLost);
            return;
        }
        if snapshot.connection != Connection::Connected
            || snapshot.motion_blocked
            || snapshot.read_at.is_none_or(|at| at.elapsed() > FRESH)
            || !matches!(snapshot.state, Some(DeviceState::Mount(m)) if !m.slewing && !m.tracking)
        {
            state.block(self, PositionIssue::MotionUncertain);
            return;
        }
        if let Err(e) = save(&self.shared, &self.id, MountWatch::Released) {
            tracing::error!(device = %self.id, error = %e, "release mount watch");
        }
    }
}

impl Owner {
    /// The operator verifies the physical reference. Do not call Sync,
    /// SetHome, FindHome or any other method that could move the axes.
    pub(super) fn confirm_bridge(&mut self) -> Result<(), DeviceError> {
        let verify =
            || DeviceError::Rejected("Stop tracking and check three mount readings".into());
        let pending = self
            .board
            .position_check()
            .filter(|p| p.readings == 3)
            .ok_or_else(verify)?;
        self.interrupt.check()?;
        self.driver.poll();
        self.refresh_state(true);
        self.interrupt.check()?;
        let board = self.board.clone();
        let mut state = board.bridge.as_ref().expect("bridge watch").lock();
        if state.check != Some(pending)
            || state
                .sample
                .as_ref()
                .is_none_or(|(then, _)| then.elapsed() > FRESH)
        {
            return Err(verify());
        }
        // A failed GoToHome may also have left an independent home latch.
        if self.home.as_ref().is_some_and(|home| !home.verified()) {
            self.record_home(None)?;
        }
        save(&self.shared, &self.id, MountWatch::Open)
            .map_err(|e| DeviceError::Storage(format!("Save position check: {e}")))?;
        state.check = None;
        state.sample = None;
        Ok(())
    }
}

#[cfg(test)]
#[path = "bridge_tests.rs"]
mod tests;
