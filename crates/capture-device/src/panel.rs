//! Shared cover and flat lamp sequencing. No transport retries a move.
//! Return only after a readback, including when a move is interrupted.
use crate::{DeviceError, Driver, DriverInfo, Interrupt};
use capture_types::{CoverPosition, DeviceCommand, DeviceState, LampState, PanelState};
use std::time::{Duration, Instant};

#[cfg(test)]
#[path = "panel_tests.rs"]
mod tests;

type Result<T> = std::result::Result<T, DeviceError>;
const POLL: Duration = Duration::from_millis(150);
const LIMIT: Duration = Duration::from_secs(90);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Cover(bool),
    Halt,
    Lamp(u32),
}

pub trait Control: Send {
    fn info(&self) -> DriverInfo;
    fn read(&mut self) -> Result<PanelState>;
    fn apply(&mut self, action: Action) -> Result<()>;
    fn close(&mut self) {}
}

pub struct Panel<T> {
    link: T,
    last: Option<PanelState>,
    lit: bool,
}

impl<T: Control> Panel<T> {
    pub fn new(link: T) -> Self {
        Self {
            link,
            last: None,
            lit: false,
        }
    }

    fn read(&mut self) -> Result<PanelState> {
        let state = self.link.read()?;
        if state.lamp == LampState::Absent && state.cover == CoverPosition::Absent {
            return Err(DeviceError::Failed("No cover or lamp".into()));
        }
        self.last = Some(state);
        Ok(state)
    }

    fn wait(&mut self, action: Action, interrupt: &Interrupt) -> Result<()> {
        let started = Instant::now();
        loop {
            interrupt.check()?;
            let state = self.read()?;
            let ready = match action {
                Action::Cover(open) => {
                    if !state.dark() {
                        return Err(DeviceError::Failed("Check the lamp".into()));
                    }
                    state.cover
                        == if open {
                            CoverPosition::Open
                        } else {
                            CoverPosition::Closed
                        }
                }
                Action::Halt => !matches!(
                    state.cover,
                    CoverPosition::Moving | CoverPosition::Error | CoverPosition::Unknown
                ),
                Action::Lamp(0) => state.dark(),
                Action::Lamp(n) => {
                    if !matches!(state.cover, CoverPosition::Closed | CoverPosition::Absent) {
                        return Err(DeviceError::Failed("Check the cover".into()));
                    }
                    state.lit() && state.brightness == Some(n)
                }
            };
            if ready {
                return Ok(());
            }
            if matches!(state.lamp, LampState::Error)
                || state.cover == CoverPosition::Error
                || started.elapsed() >= LIMIT
            {
                return Err(DeviceError::Failed("Panel did not confirm".into()));
            }
            if !interrupt.sleep(POLL) {
                return Err(DeviceError::Aborted("Panel stopped".into()));
            }
        }
    }

    // On loss of an acknowledgement the only further commands are
    // to halt and extinguish. Never repeat an open, close or lamp-on.
    fn stop(&mut self, moving: bool) -> Result<()> {
        let current = self
            .read()
            .ok()
            .or(self.last)
            .ok_or_else(|| DeviceError::Uncertain("Check the cover and lamp".into()))?;
        let halt = moving
            || matches!(
                current.cover,
                CoverPosition::Moving | CoverPosition::Unknown | CoverPosition::Error
            );
        let off = current.lamp != LampState::Absent && (!current.dark() || self.lit);
        let halted = if halt {
            self.link.apply(Action::Halt)
        } else {
            Ok(())
        };
        let dark = if off {
            self.link.apply(Action::Lamp(0))
        } else {
            Ok(())
        };
        let until = Instant::now() + Duration::from_secs(5);
        loop {
            let state = self.read().map_err(uncertain)?;
            if state.dark()
                && !matches!(
                    state.cover,
                    CoverPosition::Moving | CoverPosition::Error | CoverPosition::Unknown
                )
            {
                self.lit = false;
                return Ok(());
            }
            if Instant::now() >= until
                || state.cover == CoverPosition::Unknown
                || halted.is_err()
                || dark.is_err()
            {
                return Err(DeviceError::Uncertain("Check the cover and lamp".into()));
            }
            std::thread::sleep(POLL);
        }
    }
}

fn uncertain(error: DeviceError) -> DeviceError {
    DeviceError::Uncertain(format!("Check the panel. {error}"))
}

impl<T: Control> Driver for Panel<T> {
    fn info(&self) -> DriverInfo {
        self.link.info()
    }

    fn state(&mut self) -> Result<DeviceState> {
        self.read().map(DeviceState::CoverCalibrator)
    }

    fn command(&mut self, command: &DeviceCommand, interrupt: &Interrupt) -> Result<()> {
        let action = match *command {
            DeviceCommand::Abort {} => return self.stop(false),
            DeviceCommand::Cover { open } => Action::Cover(open),
            DeviceCommand::Lamp { brightness } => Action::Lamp(brightness),
            _ => return Err(DeviceError::Rejected("Choose a panel command".into())),
        };
        let state = match self.read() {
            Err(e) if action == Action::Lamp(0) => self.last.ok_or(e)?,
            other => other?,
        };
        match action {
            Action::Cover(_) => {
                if !state.dark() {
                    return Err(DeviceError::Rejected("Turn off the lamp".into()));
                }
                if !matches!(
                    state.cover,
                    CoverPosition::Closed | CoverPosition::Open | CoverPosition::Unknown
                ) {
                    return Err(DeviceError::Rejected("Check the cover".into()));
                }
            }
            Action::Lamp(n) => {
                if state.lamp == LampState::Absent {
                    return Err(DeviceError::Rejected("No lamp".into()));
                }
                if n > 0 {
                    if !matches!(state.cover, CoverPosition::Closed | CoverPosition::Absent) {
                        return Err(DeviceError::Rejected("Close the cover".into()));
                    }
                    if !matches!(state.lamp, LampState::Off | LampState::Ready) {
                        return Err(DeviceError::Rejected("Check the lamp".into()));
                    }
                    if n > state.max_brightness.unwrap_or(0) {
                        return Err(DeviceError::Rejected("Check brightness".into()));
                    }
                }
            }
            Action::Halt => unreachable!(),
        }
        interrupt.check()?;
        if matches!(action, Action::Lamp(1..)) {
            self.lit = true;
        }
        let result = self
            .link
            .apply(action)
            .and_then(|()| self.wait(action, interrupt));
        match result {
            Ok(()) => {
                if action == Action::Lamp(0) {
                    self.lit = false;
                }
                Ok(())
            }
            Err(e) => {
                if action == Action::Lamp(0) {
                    return Err(uncertain(e));
                }
                self.stop(matches!(action, Action::Cover(_)))?;
                Err(e)
            }
        }
    }

    fn close(&mut self) {
        if self.lit {
            let _ = self.stop(false);
        }
        self.link.close();
    }
}
