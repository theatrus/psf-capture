//! Typed, finite work attached to a capture boundary. The same schema
//! is shared by the console, the daemon, the journal and MCP.
use crate::{AutofocusRequest, CommandActor, DeviceId, RunCooling};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Copy, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum RoutineHook {
    SessionStart,
    SessionEnd,
    BeforeWait,
    AfterWait,
    BeforeNewTarget,
    AfterNewTarget,
    AfterEachExposure,
    AfterEachTarget,
    AfterTargetComplete,
    Unsafe,
    Safe,
}

impl RoutineHook {
    pub fn local(self) -> bool {
        matches!(
            self,
            Self::SessionStart | Self::SessionEnd | Self::AfterEachExposure
        )
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum RoutineStep {
    Snapshot {},
    Note { text: String },
    CheckDevice { device: DeviceId },
    CheckTracking {},
    Wait { seconds: u32 },
    Cool { policy: RunCooling },
    Autofocus { request: AutofocusRequest },
    Dither { pixels: f64 },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct Routine {
    pub name: String,
    pub camera: DeviceId,
    /// Empty means manual only. A named list can be run by hand too.
    pub hooks: Vec<RoutineHook>,
    pub steps: Vec<RoutineStep>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Default)]
#[serde(deny_unknown_fields)]
pub struct RoutineBook {
    /// The revision being edited. Save increments it.
    pub revision: u64,
    pub routines: Vec<Routine>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct InvokeRoutine {
    pub revision: u64,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct CancelRoutine {
    /// Unique to an invocation. An old button cannot stop a newer run.
    pub id: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(tag = "stage", rename_all = "snake_case")]
pub enum RoutineStage {
    Running {},
    Cancelling {},
    Complete {},
    Cancelled {},
    Failed { reason: String },
    Interrupted { reason: String },
}

impl RoutineStage {
    pub fn active(&self) -> bool {
        matches!(self, Self::Running {} | Self::Cancelling {})
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct RoutineResult {
    pub elapsed_ms: u64,
    pub result: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct RoutineRun {
    pub id: String,
    pub name: String,
    pub camera: DeviceId,
    pub revision: u64,
    pub hook: Option<RoutineHook>,
    pub session_ms: Option<u64>,
    pub actor: CommandActor,
    #[serde(default)]
    pub acknowledged_by: Option<CommandActor>,
    pub started_at_ms: u64,
    pub stage: RoutineStage,
    pub elapsed_ms: u64,
    /// Preserves the exact recipe even after an edit.
    pub steps: Vec<RoutineStep>,
    /// Successful steps, in order. The next index is the current step.
    pub results: Vec<RoutineResult>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct RoutineDuties {
    pub camera: DeviceId,
    pub autofocus: String,
    pub dither: String,
    pub cooling: String,
    pub flip: String,
    pub shutdown: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct RoutineState {
    pub book: RoutineBook,
    pub duties: Vec<RoutineDuties>,
    pub active: Vec<RoutineRun>,
    pub interrupted: Vec<RoutineRun>,
    pub recent: Vec<RoutineRun>,
}
