//! The owner keeps a home search through independent stationary reads.
//! A dropped caller never frees the mount or loses a failed search.
use super::*;
#[cfg(test)]
#[path = "home_tests.rs"]
mod tests;
use capture_types::{HomeCheck, Homing, MountState};
use std::sync::atomic::AtomicBool;

pub const HOME: &str = "Find home";

impl Rig {
    /// Use only the driver selection and its endpoint, independent of
    /// camera, optics, site, timeouts or the saved setup's display name.
    pub fn mount_fingerprint(profile: &[u8]) -> String {
        use sha2::{Digest, Sha256};
        use std::fmt::Write;
        let mut fingerprint = String::with_capacity(64);
        for byte in Sha256::digest(profile) {
            write!(fingerprint, "{byte:02x}").expect("writing a String");
        }
        fingerprint
    }

    pub fn set_mount_profile(&mut self, profile: &[u8]) {
        let _ = self
            .shared
            .mount_profile
            .set(Self::mount_fingerprint(profile));
    }
}

impl Shared {
    pub(super) fn mount_profile(&self) -> &str {
        self.mount_profile
            .get()
            .map(String::as_str)
            .unwrap_or_default()
    }
}

impl DeviceHandle {
    /// Both the local and managed run paths call this before new work.
    pub fn home_ready(&self) -> Result<(), DeviceError> {
        self.home_clearance(false)
    }

    /// A stationary mount may need a blind, unsaved solve to inspect its position.
    pub fn home_clearance(&self, inspect: bool) -> Result<(), DeviceError> {
        let s = self.snapshot.borrow();
        if self.homing.active.load(Ordering::Acquire)
            || s.held_by.as_deref() == Some(HOME)
            || matches!(s.running, Some(DeviceCommand::FindHome {}))
        {
            return Err(DeviceError::Rejected("Wait for home".into()));
        }
        if self.board.position_check().is_some() {
            return Err(DeviceError::Rejected("Verify mount position".into()));
        }
        if let Some(check) = &s.home {
            if inspect
                && s.connection == Connection::Connected
                && s.running.is_none()
                && s.read_at
                    .is_some_and(|at| at.elapsed() <= Duration::from_secs(15))
                && matches!(&s.state, Some(DeviceState::Mount(m)) if !m.slewing)
            {
                return Ok(());
            }
            if !check.verified() {
                return Err(DeviceError::Rejected(
                    "Home unverified. Check the mount".into(),
                ));
            }
            if s.connection != Connection::Connected
                || s.motion_blocked
                || s.read_at
                    .is_none_or(|at| at.elapsed() > Duration::from_secs(15))
                || !matches!(&s.state, Some(DeviceState::Mount(m)) if m.position_state != PositionState::Unknown)
            {
                return Err(DeviceError::Rejected("Verify mount position".into()));
            }
        }
        Ok(())
    }
}

pub(super) const LIMIT: Duration = Duration::from_secs(300);
const SAMPLE: Duration = Duration::from_millis(250);

#[derive(Default)]
pub(super) struct Gate {
    posting: Mutex<()>,
    active: Arc<AtomicBool>,
}

pub(super) struct Lease(Arc<AtomicBool>);

impl Drop for Lease {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

impl Gate {
    pub(super) fn serialize(&self) -> MutexGuard<'_, ()> {
        self.posting.lock().unwrap_or_else(|p| p.into_inner())
    }

    pub(super) fn enter(
        &self,
        device: &DeviceHandle,
        command: &DeviceCommand,
    ) -> Result<Option<Lease>, DeviceError> {
        if device.info.class != DeviceClass::Mount || matches!(command, DeviceCommand::Abort {}) {
            return Ok(None);
        }
        if self.active.load(Ordering::Acquire) {
            return Err(DeviceError::Rejected(
                "Wait for home or stop the mount".into(),
            ));
        }
        allowed(device.snapshot.borrow().home.as_ref(), command)?;
        if matches!(command, DeviceCommand::FindHome {}) {
            if device.busy() {
                return Err(DeviceError::Rejected("Wait for the mount".into()));
            }
            self.active.store(true, Ordering::Release);
            return Ok(Some(Lease(self.active.clone())));
        }
        Ok(None)
    }
}

pub(super) fn allowed(
    home: Option<&HomeCheck>,
    command: &DeviceCommand,
) -> Result<(), DeviceError> {
    use DeviceCommand::*;
    if home.is_some_and(|h| !h.verified())
        && !matches!(
            command,
            Abort {} | Tracking { enabled: false } | FindHome {} | SetHome {} | ConfirmPosition {}
        )
    {
        return Err(DeviceError::Rejected(
            "Home unverified. Check the mount".into(),
        ));
    }
    Ok(())
}

fn expired() -> DeviceError {
    DeviceError::Uncertain("Home timed out. Check the mount".into())
}

fn check_stop(stop: &Interrupt) -> Result<(), DeviceError> {
    if stop.expired() {
        Err(expired())
    } else if stop.is_raised() {
        Err(DeviceError::Aborted("Home stopped. Verify position".into()))
    } else {
        Ok(())
    }
}

impl Owner {
    pub(super) fn record_home(&mut self, check: Option<HomeCheck>) -> Result<(), DeviceError> {
        self.shared
            .record(
                Some(&self.id),
                JournalRecord::HomeChecked {
                    profile: self.shared.mount_profile().to_owned(),
                    check: check.clone(),
                },
            )
            .map_err(|e| DeviceError::Storage(format!("Save home check: {e}")))?;
        self.home = check;
        Ok(())
    }

    fn read_mount(&mut self) -> Result<MountState, DeviceError> {
        self.driver.poll();
        self.refresh_state(true);
        let snap = self.board.snapshot.borrow();
        match (&snap.connection, &snap.state) {
            (Connection::Connected, Some(DeviceState::Mount(m))) => Ok(m.clone()),
            (Connection::Faulted { reason } | Connection::Lost { reason }, _) => {
                Err(DeviceError::Uncertain(format!("Verify home. {reason}")))
            }
            _ => Err(DeviceError::Uncertain("Missing home readback".into())),
        }
    }

    pub(super) fn verify_position(&mut self, command: &DeviceCommand) -> Result<(), DeviceError> {
        let before = self.read_mount()?;
        if before.slewing {
            return Err(DeviceError::Rejected("Wait for the mount".into()));
        }
        self.interrupt.check()?;
        self.driver.command(command, &self.interrupt)?;
        let m = self.read_mount()?;
        if m.slewing || m.position_state == PositionState::Unknown {
            return Err(DeviceError::Uncertain("Verify mount position".into()));
        }
        self.interrupt.check()?;
        self.record_home(None)
    }

    pub(super) fn find_home(&mut self, issued: u64, by: Instant) -> Result<(), DeviceError> {
        let stop = self.interrupt.clone().until(by);
        check_stop(&stop)?;
        self.driver.poll();
        let DeviceState::Mount(before) = self.driver.state()? else {
            return Err(DeviceError::Rejected("Connect a mount".into()));
        };
        match before.homing {
            Homing::None => return Err(DeviceError::Rejected("No home control".into())),
            Homing::GoTo if before.position_state == PositionState::Unknown => {
                return Err(DeviceError::Rejected("Verify mount position first".into()));
            }
            _ if before.slewing => return Err(DeviceError::Rejected("Wait for the mount".into())),
            _ => {}
        }
        if let Some(guard) = self.shared.guard.get() {
            guard
                .may(&self.id, self.info.class, &DeviceCommand::FindHome {})
                .map_err(DeviceError::Rejected)?;
        }
        let previous = self.home.clone();
        let mut check = HomeCheck {
            issued,
            started_at_ms: crate::frame::now_ms(),
            finished_at_ms: None,
            position: None,
            reason: None,
        };
        check_stop(&stop)?;
        self.record_home(Some(check.clone()))?;
        let began = Instant::now();
        let result = self.search(before.homing, &stop);
        check.finished_at_ms = Some(crate::frame::now_ms());
        match &result {
            Ok(position) => check.position = Some(*position),
            Err(DeviceError::Rejected(_)) => {
                // A driver's explicit refusal started no motion.
                self.record_home(previous)?;
                return result.map(drop);
            }
            Err(error) => {
                let mut reason = error.to_string();
                // An operator's abort is already queued. For a lost
                // reply or timeout make one immediate best-effort stop.
                // Preserve a fresh stationary fault. A second abort can
                // clear the driver's explanation of a failed search.
                let stopped = {
                    let now = self.board.snapshot.borrow();
                    matches!(&now.state, Some(DeviceState::Mount(m))
                        if m.fault.is_some() && !m.tracking && !m.slewing)
                        && now.read_at.is_some_and(|at| at >= began)
                };
                if !stopped
                    && !self.interrupt.is_raised()
                    && let Err(e) = self
                        .driver
                        .command(&DeviceCommand::Abort {}, &Interrupt::default())
                {
                    reason.push_str(&format!(". Check Stop. {e}"));
                }
                check.reason = Some(reason);
            }
        }
        self.record_home(Some(check))?;
        result.map(drop)
    }

    fn search(&mut self, homing: Homing, stop: &Interrupt) -> Result<PositionState, DeviceError> {
        check_stop(stop)?;
        self.driver.command(&DeviceCommand::FindHome {}, stop)?;
        let mut first = None;
        loop {
            check_stop(stop)?;
            let m = self.read_mount()?;
            check_stop(stop)?;
            let trusted = m.position_state == PositionState::Known
                || (homing == Homing::GoTo && m.position_state == PositionState::Assumed);
            if !m.slewing
                && !m.tracking
                && m.at_home
                && m.homing == homing
                && trusted
                && crate::telescope::valid(m.ra_hours, m.dec_degrees)
            {
                if first == Some(m.position_state) {
                    return Ok(m.position_state);
                }
                first = Some(m.position_state);
            } else {
                first = None;
            }
            stop.sleep(SAMPLE);
        }
    }
}
