//! Persisted evidence for a restart. No field is an instruction to drive
//! hardware. Commands and actual file receipts remain in the journal.
use crate::{
    Backend, CoverPosition, DeviceClass, DeviceId, ExposureStage, LampState, PlanStage,
    PositionState, RoofState,
};
use serde::{Deserialize, Serialize};

/// Only readings that matter when identifying or checking a device.
/// No credentials, power revisions, lease owners or cached pixels.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(tag = "class", rename_all = "snake_case")]
pub enum EquipmentReading {
    Camera {
        model: Option<String>,
        #[serde(default)]
        width: u32,
        #[serde(default)]
        height: u32,
        #[serde(default)]
        busy: Option<bool>,
        #[serde(default)]
        can_abort: Option<bool>,
        #[serde(default)]
        temperature_at_ms: Option<u64>,
        gain: Option<i32>,
        offset: Option<i32>,
        temperature_c: Option<f64>,
        target_c: Option<i32>,
    },
    Mount {
        model: Option<String>,
        ra_hours: f64,
        dec_degrees: f64,
        position_state: PositionState,
        tracking: bool,
        parked: bool,
        slewing: bool,
    },
    Focuser {
        position: i32,
        moving: bool,
    },
    FilterWheel {
        slot: Option<u32>,
        filter: Option<String>,
        moving: bool,
    },
    Rotator {
        degrees: f64,
        moving: bool,
    },
    CoverCalibrator {
        cover: CoverPosition,
        lamp: LampState,
        brightness: Option<u32>,
    },
    Switch {
        channels: Vec<OutputReading>,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct OutputReading {
    pub id: u16,
    pub name: String,
    pub value: Option<f64>,
    pub enabled: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct EquipmentMark {
    pub id: DeviceId,
    pub name: String,
    pub class: DeviceClass,
    pub backend: Backend,
    pub connected: bool,
    pub observed_ms: Option<u64>,
    pub reading: Option<EquipmentReading>,
    pub operation: Option<RigAction>,
    pub owner: Option<String>,
    pub since_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct ShutterMark {
    pub name: String,
    pub observed_ms: Option<u64>,
    pub state: Option<RoofState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub dome: Option<crate::DomeStatus>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct FrameMark {
    pub image_type: crate::ImageType,
    pub filter: Option<String>,
    pub seconds: Option<f64>,
}

/// Pending work at the recorded boundary. Focus and actions are queued
/// independently and may not apply to a calibration frame.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct WorkMark {
    pub frame: Option<FrameMark>,
    pub focus: bool,
    pub action: Option<crate::PlanAction>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct RunMark {
    /// The saved intent survives a restart. A guide lock or shift does
    /// not. Re-derive it from the verified table before another light.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub follow_until_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub target: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub total: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub work: Option<WorkMark>,
    pub camera: DeviceId,
    pub started_at_ms: u64,
    pub stage: ExposureStage,
    pub saved: u64,
    pub next_step: Option<u32>,
    pub tracking: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct PlanMark {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub work: Option<WorkMark>,
    pub started_at_ms: u64,
    pub stage: PlanStage,
    pub target: Option<String>,
    pub saved: u64,
}

/// One coherent, bounded sample. The journal may be ahead of this sample.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct RigCheckpoint {
    /// Whole seconds from the OS. Old journals and unsupported hosts omit it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub uptime_seconds: Option<u64>,
    pub version: u16,
    pub session: String,
    pub setup: String,
    pub first_seq: u64,
    pub started_ms: u64,
    pub through: u64,
    pub at_ms: u64,
    pub clean: bool,
    pub devices: Vec<EquipmentMark>,
    pub shutters: Vec<ShutterMark>,
    pub runs: Vec<RunMark>,
    pub plan: Option<PlanMark>,
}

/// How the OS clock and the sample times fit together. This says nothing
/// about power to a camera or whether a mount still has a reference.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum RestartKind {
    SameBoot,
    LikelyReboot,
    ClockMismatch,
}

impl RigCheckpoint {
    /// A reboot must fall *after* the saved sample. A change in estimated
    /// boot time alone can be a clock correction on the same computer.
    pub fn restart(&self, at_ms: u64, uptime_seconds: Option<u64>) -> Option<RestartKind> {
        let before = self.uptime_seconds?.checked_mul(1000)?;
        let after = uptime_seconds?.checked_mul(1000)?;
        if before == 0 || after == 0 || self.at_ms == 0 {
            return None;
        }
        let Some(gap) = at_ms.checked_sub(self.at_ms) else {
            return Some(RestartKind::ClockMismatch);
        };
        // OS samples are rounded down to seconds. Allow for both reads
        // and small scheduling delays, never a missing minute.
        const TOLERANCE_MS: u64 = 3_000;
        Some(
            if after >= before && (after - before).abs_diff(gap) <= TOLERANCE_MS {
                RestartKind::SameBoot
            } else if after <= gap.saturating_add(TOLERANCE_MS) {
                RestartKind::LikelyReboot
            } else {
                RestartKind::ClockMismatch
            },
        )
    }

    pub fn compared_with(&self, now: &Self) -> Option<RestartKind> {
        self.restart(now.at_ms, now.uptime_seconds)
    }
}

/// A description only. Arguments and permissions never survive as commands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum RigAction {
    Power,
    Cover,
    Lamp,
    Rotate,
    Slew,
    Abort,
    Tracking,
    Park,
    Unpark,
    FindHome,
    SetHome,
    ConfirmPosition,
    PulseGuide,
    RetrySave,
    Expose,
    SetCamera,
    Cool,
    CoolerOff,
    MoveFocuser,
    SelectFilter,
    OpenRoof,
    DomeFollow,
}

impl From<&crate::DeviceCommand> for RigAction {
    fn from(cmd: &crate::DeviceCommand) -> Self {
        use crate::DeviceCommand as C;
        match cmd {
            C::Power { .. } => Self::Power,
            C::Cover { .. } => Self::Cover,
            C::Lamp { .. } => Self::Lamp,
            C::Rotate { .. } => Self::Rotate,
            C::Slew { .. } => Self::Slew,
            C::Abort { .. } => Self::Abort,
            C::Tracking { .. } => Self::Tracking,
            C::Park { .. } => Self::Park,
            C::Unpark { .. } => Self::Unpark,
            C::FindHome { .. } => Self::FindHome,
            C::SetHome { .. } => Self::SetHome,
            C::ConfirmPosition { .. } => Self::ConfirmPosition,
            C::PulseGuide { .. } => Self::PulseGuide,
            C::RetrySave { .. } => Self::RetrySave,
            C::Expose { .. } => Self::Expose,
            C::SetCamera { .. } => Self::SetCamera,
            C::Cool { .. } => Self::Cool,
            C::CoolerOff { .. } => Self::CoolerOff,
            C::MoveFocuser { .. } => Self::MoveFocuser,
            C::SelectFilter { .. } => Self::SelectFilter,
        }
    }
}

/// An issued operation without conclusive completion evidence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct Unfinished {
    pub issued: u64,
    pub at_ms: u64,
    pub device: String,
    pub action: RigAction,
}

/// A task can be between successful commands when the process stops.
/// Its last recorded step is evidence, never an instruction to repeat it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RecoveryTask {
    Autofocus { start_position: i32 },
    Centering {},
    Guiding {},
    Polar { stage: crate::PolarStage },
    Survey { stage: crate::SurveyStage },
    Flip { stage: crate::FlipStage },
}

/// Start and latest step use journal time, independent of the heartbeat.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct InterruptedTask {
    pub seq: u64,
    pub at_ms: u64,
    pub started_at_ms: u64,
    pub camera: DeviceId,
    pub device: DeviceId,
    pub task: RecoveryTask,
}

/// The final journal commit beyond the last sample can be newer than
/// the device readings. Sequence, not wall time, orders commits.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct RecoveryEvent {
    pub seq: u64,
    pub at_ms: u64,
    /// Highest clock reading among events beyond the sample.
    pub latest_ms: u64,
}

/// The last unresolved checkpoint survives another process loss.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct RecoveryPoint {
    pub previous: RigCheckpoint,
    pub restarts: u32,
    /// A missing or unreadable sample cannot establish equipment identity.
    pub incomplete: bool,
    pub interrupted: Vec<Unfinished>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(feature = "ts", ts(as = "Option<Vec<InterruptedTask>>", optional))]
    pub tasks: Vec<InterruptedTask>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub last_write: Option<RecoveryEvent>,
    /// Latest startup or setup switch that ended before a first sample.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub interrupted_start: Option<RecoveryEvent>,
}

/// Blocked requires a correction. Review requires acceptance of fresh
/// readings. Neither permits a plan, a saved frame or a scheduled start.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum RecoveryPhase {
    Ready,
    Checking,
    Blocked,
    Review,
    Verified,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct EquipmentCheck {
    pub current: EquipmentMark,
    pub blocked: bool,
    pub notes: Vec<String>,
}

/// A protective command sent once. Verification always uses later polls.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct ProtectiveAction {
    pub device: DeviceId,
    pub action: RigAction,
    pub at_ms: u64,
    pub problem: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct LastReceipt {
    pub camera: DeviceId,
    pub issued: u64,
    pub at_ms: u64,
}

/// Only the decision and human-readable reasons are journalled. A review
/// token cannot be recovered from the log or reused after a restart.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct RecoveryDecision {
    pub session: String,
    pub previous_at_ms: u64,
    pub phase: RecoveryPhase,
    pub notes: Vec<String>,
    pub actor: Option<crate::CommandActor>,
    pub accepted: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct RecoveryReport {
    /// Comparison at startup, kept separate from later rechecks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub restart: Option<RestartKind>,
    pub session: String,
    pub started_ms: u64,
    pub checkpoint_at_ms: Option<u64>,
    pub fault: Option<String>,
    pub origin: Option<RecoveryPoint>,
    /// Unfinished runs as rebuilt at startup, including receipts committed
    /// after the last sample. Keep this separate from the original evidence.
    #[serde(default)]
    pub runs: Vec<RunMark>,
    /// The plan as reopened from its own durable record. A sampled frame
    /// can describe a past exposure without predicting what Guard picks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub plan: Option<PlanMark>,
    pub receipts: Vec<LastReceipt>,
    /// An acknowledged copy with a durable removal intent but no result.
    /// Only an operator can determine what happened. No deletion is replayed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub interrupted_copy: Option<CopyMark>,
    pub phase: RecoveryPhase,
    pub checked_at_ms: Option<u64>,
    pub notes: Vec<String>,
    pub devices: Vec<EquipmentCheck>,
    pub shutters: Vec<ShutterMark>,
    pub actions: Vec<ProtectiveAction>,
    pub review: Option<String>,
    pub accepted: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct CopyMark {
    pub issued: u64,
    pub at_ms: u64,
}

/// Bind a retained Regain setting to the exact device identity from the
/// previous session. This stays in memory and is never a camera command.
#[derive(Debug, Clone)]
pub struct CoolingEvidence {
    pub model: String,
    pub target_c: i32,
    pub from_ms: u64,
    pub until_ms: u64,
}
