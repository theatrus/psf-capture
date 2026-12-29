//! Focuser backlash: every move ends from one side.
//!
//! A focuser's drive has slack. Where the optics stop depends on which way
//! the last move went, so a focus position means something only if every
//! move ends in the same direction. PSF Capture takes one approach
//! direction and one overshoot amount for each focuser. A move that would
//! end the other way first passes the target by the overshoot, then comes
//! back; see the design record's *Autofocus*, step 5.
//!
//! Only a claimed backlash survey bypasses the normal approach. The
//! wrapper also keeps the last direction, which no focuser
//! reports: unknown after connecting, and after a move that failed.

use crate::{DeviceError, Driver, DriverInfo, Interrupt};
use capture_types::{DeviceCommand, DeviceState, FocusDirection};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BacklashConfig {
    /// The direction every move ends in.
    pub approach: FocusDirection,
    /// Steps to go past the target before approaching it. At least the
    /// drive's backlash. Zero turns compensation off, for a focuser that
    /// compensates in its own firmware.
    pub overshoot: u32,
}

/// The positions to move through, in order; the last is the target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MovePlan {
    pub legs: Vec<i32>,
    /// False when the overshoot would pass the end of travel, so the move
    /// goes straight to the target and the slack may be on either side.
    pub compensated: bool,
}

/// Plans a move from `current` to `target` within `0..=max`.
pub fn plan(
    current: i32,
    target: i32,
    last: Option<FocusDirection>,
    config: BacklashConfig,
    max: i32,
) -> MovePlan {
    let direct = |legs| MovePlan {
        legs,
        compensated: true,
    };
    if config.overshoot == 0 {
        return direct(if target == current {
            vec![]
        } else {
            vec![target]
        });
    }
    let overshoot = i32::try_from(config.overshoot).unwrap_or(i32::MAX);
    let settled = last == Some(config.approach);
    match FocusDirection::between(current, target) {
        // already there, with the slack taken up
        None if settled => return direct(vec![]),
        // moving the right way: the move takes up the slack if the slack
        // was already on this side or the move is longer than the overshoot
        Some(d) if d == config.approach && (settled || (target - current).abs() >= overshoot) => {
            return direct(vec![target]);
        }
        _ => {}
    }
    let before = target.saturating_sub(overshoot.saturating_mul(config.approach.sign()));
    if (0..=max).contains(&before) {
        MovePlan {
            legs: vec![before, target],
            compensated: true,
        }
    } else {
        MovePlan {
            legs: if target == current {
                vec![]
            } else {
                vec![target]
            },
            compensated: false,
        }
    }
}

/// A focuser driver with backlash compensation and the last direction.
pub struct Compensated {
    inner: Box<dyn Driver>,
    config: BacklashConfig,
    last: Option<FocusDirection>,
    uncompensated: bool,
}

impl Compensated {
    pub fn new(inner: Box<dyn Driver>, config: BacklashConfig) -> Self {
        Self {
            inner,
            config,
            last: None,
            uncompensated: false,
        }
    }

    fn move_to(
        &mut self,
        target: i32,
        interrupt: &Interrupt,
        overshoot: u32,
    ) -> Result<(), DeviceError> {
        let DeviceState::Focuser(state) = self.inner.state()? else {
            return Err(DeviceError::Failed(
                "The device did not report a focuser's state".into(),
            ));
        };
        if !(0..=state.max_position).contains(&target) {
            return Err(DeviceError::Rejected(format!(
                "Position {target} is outside the focuser's travel, 0 to {}",
                state.max_position
            )));
        }
        let plan = plan(
            state.position,
            target,
            self.last,
            BacklashConfig {
                overshoot,
                ..self.config
            },
            state.max_position,
        );
        let mut at = state.position;
        for leg in plan.legs {
            let command = DeviceCommand::MoveFocuser { position: leg };
            let moved = interrupt
                .check()
                .and_then(|()| self.inner.command(&command, interrupt));
            if let Err(e) = moved {
                self.last = None;
                return Err(e);
            }
            if let Some(d) = FocusDirection::between(at, leg) {
                self.last = Some(d);
            }
            at = leg;
        }
        self.uncompensated = !plan.compensated;
        Ok(())
    }
}

impl Driver for Compensated {
    fn info(&self) -> DriverInfo {
        self.inner.info()
    }

    fn poll(&mut self) {
        self.inner.poll();
    }

    fn state(&mut self) -> Result<DeviceState, DeviceError> {
        let mut state = self.inner.state()?;
        if let DeviceState::Focuser(f) = &mut state {
            f.last_direction = self.last;
            f.approach = Some(self.config.approach);
            f.overshoot = self.config.overshoot;
            f.uncompensated = self.uncompensated;
        }
        Ok(state)
    }

    fn command(
        &mut self,
        command: &DeviceCommand,
        interrupt: &Interrupt,
    ) -> Result<(), DeviceError> {
        match *command {
            DeviceCommand::MoveFocuser { position } => {
                self.move_to(position, interrupt, self.config.overshoot)
            }
            _ => self.inner.command(command, interrupt),
        }
    }

    fn survey_move(&mut self, position: i32, interrupt: &Interrupt) -> Result<(), DeviceError> {
        self.move_to(position, interrupt, 0)?;
        // The test may have stopped partway through the slack. Require
        // the normal approach on the next move, including restoration.
        self.last = None;
        self.uncompensated = true;
        Ok(())
    }

    fn close(&mut self) {
        self.inner.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use FocusDirection::{Inward, Outward};

    const OUT_100: BacklashConfig = BacklashConfig {
        approach: Outward,
        overshoot: 100,
    };

    fn legs(current: i32, target: i32, last: Option<FocusDirection>) -> Vec<i32> {
        plan(current, target, last, OUT_100, 10_000).legs
    }

    #[test]
    fn moves_the_approach_way_go_straight_once_the_slack_is_taken_up() {
        assert_eq!(legs(1000, 1500, Some(Outward)), [1500]);
        assert_eq!(legs(1000, 1010, Some(Outward)), [1010]);
        // longer than the overshoot: the move itself takes up the slack
        assert_eq!(legs(1000, 1500, None), [1500]);
        assert_eq!(legs(1000, 1500, Some(Inward)), [1500]);
        // shorter: it may not
        assert_eq!(legs(1000, 1050, Some(Inward)), [950, 1050]);
        assert_eq!(legs(1000, 1050, None), [950, 1050]);
    }

    #[test]
    fn moves_the_other_way_overshoot_and_come_back() {
        assert_eq!(legs(1500, 1000, Some(Outward)), [900, 1000]);
        assert_eq!(legs(1500, 1000, None), [900, 1000]);
        let inward = BacklashConfig {
            approach: Inward,
            overshoot: 100,
        };
        assert_eq!(plan(1000, 1500, None, inward, 10_000).legs, [1600, 1500]);
        assert_eq!(plan(1500, 1000, Some(Inward), inward, 10_000).legs, [1000]);
    }

    #[test]
    fn staying_put_takes_up_unknown_slack() {
        assert_eq!(legs(1000, 1000, Some(Outward)), Vec::<i32>::new());
        assert_eq!(legs(1000, 1000, None), [900, 1000]);
        assert_eq!(legs(1000, 1000, Some(Inward)), [900, 1000]);
    }

    #[test]
    fn near_the_end_of_travel_the_move_is_marked_uncompensated() {
        let p = plan(500, 50, Some(Outward), OUT_100, 10_000);
        assert_eq!(p.legs, [50]);
        assert!(!p.compensated);
        let p = plan(500, 100, Some(Outward), OUT_100, 10_000);
        assert_eq!(p.legs, [0, 100], "exactly at the end still fits");
        assert!(p.compensated);
    }

    #[test]
    fn zero_overshoot_turns_compensation_off() {
        let off = BacklashConfig {
            approach: Outward,
            overshoot: 0,
        };
        let p = plan(1500, 1000, None, off, 10_000);
        assert_eq!(p.legs, [1000]);
        assert!(p.compensated);
        assert!(plan(1000, 1000, None, off, 10_000).legs.is_empty());
    }
}
