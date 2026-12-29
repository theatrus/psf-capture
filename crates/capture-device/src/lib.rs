//! Devices: the driver trait, the six results of a device call, and the
//! owner that is the only code to command each device.
//!
//! A driver is synchronous: regain's drivers, COM drivers and Alpaca calls
//! all block. Each device gets an owner thread ([`owner`]) that polls its
//! state, runs its commands one at a time, and publishes what it read. The
//! daemon's async code talks to a device only through its
//! [`DeviceHandle`], and every call has a deadline. An operation that
//! needs devices to itself holds them with a [`Claim`].
//!
//! A driver that hangs inside a call holds its owner thread, and the handle
//! reports the call as uncertain (motion) or failed (anything else) when
//! the deadline passes. Killing and restarting the device is the
//! supervisor's job, which needs the driver in a process of its own; see
//! the design record's *Processes*.

pub mod analysis;
pub mod bus;
pub mod claim;
mod flat;
pub use flat::FlatGate;
pub mod focuser;
pub mod frame;
pub mod images;
pub mod interrupt;
pub mod operator;
pub mod owner;
pub mod panel;
#[cfg(test)]
mod power_tests;
pub mod telescope;

pub use analysis::{Analyst, Analysts, InProcess};
pub use bus::{EventBus, Subscription};
pub use claim::{Claim, EndClaim, Ending};
pub use focuser::{BacklashConfig, Compensated};
pub use frame::{Frame, Metadata, Sensor, Shot};
mod guide_window;
pub use images::Images;
pub use interrupt::Interrupt;
pub use owner::{DeviceHandle, Guard, HOME, OwnerConfig, PowerReply, Rig, SetupChange};

use capture_types::{Backend, DeviceClass, DeviceCommand, DeviceState};

/// Why a device call did not succeed. Success is `Ok`, the device
/// confirmed it ("Done").
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DeviceError {
    /// A saved light requires focus intervention. Do not retry the sweep.
    #[error("{0}")]
    FocusHold(String),
    /// Pause the run. Never retry an exposure before its write is resolved.
    #[error("{0}")]
    Storage(String),
    /// The device refused; nothing changed. Fix the request.
    #[error("{0}")]
    Rejected(String),
    /// The device reported an error. A retry within budget may succeed.
    #[error("{0}")]
    Failed(String),
    /// An abort ended the command, or refused it before it started, and the
    /// device has stopped. Someone wanted this; never retry it.
    #[error("{0}")]
    Aborted(String),
    /// The device or its process is gone. Wait for a reconnect.
    #[error("{0}")]
    Lost(String),
    /// The command was sent and its result is unknown. Read the device's
    /// state back; never resend blindly.
    #[error("{0}")]
    Uncertain(String),
}

impl DeviceError {
    /// The kind, as the API names it.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::FocusHold(_) => "focus_hold",
            Self::Storage(_) => "storage",
            Self::Rejected(_) => "rejected",
            Self::Failed(_) => "failed",
            Self::Aborted(_) => "aborted",
            Self::Lost(_) => "lost",
            Self::Uncertain(_) => "uncertain",
        }
    }
}

/// What a driver says about itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DriverInfo {
    pub class: DeviceClass,
    pub name: String,
    pub backend: Backend,
}

/// A connected device. Only its owner thread calls it.
pub trait Driver: Send {
    fn info(&self) -> DriverInfo;
    /// Called between commands at the owner's poll interval, for drivers
    /// that run motion themselves.
    fn poll(&mut self) {}
    fn state(&mut self) -> Result<DeviceState, DeviceError>;
    /// Runs one command. A command for another class of device is
    /// [`DeviceError::Rejected`].
    ///
    /// A command that waits, as an exposure or a move does, watches
    /// `interrupt`. Once it is raised, the driver stops the device and
    /// returns [`DeviceError::Aborted`]. A device that cannot stop partway
    /// finishes instead, and returns how that went.
    fn command(
        &mut self,
        command: &DeviceCommand,
        interrupt: &Interrupt,
    ) -> Result<(), DeviceError>;
    /// A calibration leg without Capture's normal approach correction.
    /// The underlying driver must enforce its usual limits and stop handling.
    fn survey_move(&mut self, position: i32, interrupt: &Interrupt) -> Result<(), DeviceError> {
        self.command(&DeviceCommand::MoveFocuser { position }, interrupt)
    }
    /// The newest frame, from a camera that has taken one. The owner saves
    /// it and has it measured; the driver need not.
    fn frame(&self) -> Option<Frame> {
        None
    }
    /// Called once when the daemon stops: leave the device safe (a mount
    /// stops slewing).
    fn close(&mut self) {}
}

/// The rejection a driver gives a command meant for another class.
pub fn not_for(class: DeviceClass, command: &DeviceCommand) -> DeviceError {
    DeviceError::Rejected(format!("A {class:?} device does not take {command:?}"))
}
