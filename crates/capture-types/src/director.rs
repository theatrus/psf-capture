//! PSF Guard as the rig's Director: whether the rig is paired with it, and
//! what it plans for the rig.

use crate::{AutofocusRequest, DeviceId, MeridianFlip, RunGuiding};
use serde::{Deserialize, Serialize};

/// The rig's tie to PSF Guard, and the plan that came by it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct DirectorState {
    /// Starts only at dusk, after fresh Guard, safety and equipment checks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub nightly: Option<Nightly>,
    /// None if the rig is not paired.
    pub link: Option<DirectorLink>,
    pub settings: DirectorSettings,
    /// The camera the plan is for: the one in the settings, or else the
    /// one that looks through the most equipment. None if the rig has none.
    pub camera: Option<DeviceId>,
    /// The newest plan. It is kept when PSF Guard cannot be reached.
    pub plan: Option<DirectorPlan>,
    /// Why PSF Guard has no plan for the rig, in its own words.
    pub no_plan: Option<String>,
    /// The plan being carried out, or the last one that was.
    pub run: Option<PlanRun>,
    /// The plan's frames on their way to PSF Guard.
    pub uploads: FrameUploads,
}

/// A recurring schedule for one pairing. A hold applies to future starts.
/// The current run has its own Pause and Stop.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct Nightly {
    pub id: String,
    pub suspended: bool,
    pub next_start_ms: Option<u64>,
    pub dawn_ms: Option<u64>,
    pub last_start_ms: Option<u64>,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum NightlyAction {
    Enable,
    Suspend,
    Resume,
    Cancel,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct NightlyCommand {
    pub action: NightlyAction,
    /// Required for changes to an existing schedule.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub id: Option<String>,
}

/// The rig carrying out its plan, for one night.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct PlanRun {
    /// Temporary limits on supporting work. Never restored after a restart.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(feature = "ts", ts(as = "Option<Vec<crate::PolicyHold>>", optional))]
    pub policy_holds: Vec<crate::PolicyHold>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub cloud: Option<Box<crate::CloudHold>>,
    /// In milliseconds since the Unix epoch.
    pub started_at_ms: u64,
    pub stage: PlanStage,
    /// The frames taken since then.
    pub taken: u32,
    /// The frame it is about to take, or takes.
    pub frame: Option<PlanFrame>,
    /// Why the planner takes that frame and not one through another filter,
    /// when moonlight decides it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub choice: Option<String>,
    /// Run only once, on the filter of the next managed light.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub focus_next: Option<AutofocusRequest>,
    /// The last selected target remains available during manual work.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub target: Option<PlanTarget>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub action_next: Option<PlanChange>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct PlanTarget {
    pub id: String,
    pub name: String,
}

/// One intervention at a managed exposure boundary.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum PlanAction {
    Recenter,
    Dither,
    Flip,
    SkipTarget,
}

impl From<crate::RunAction> for PlanAction {
    fn from(action: crate::RunAction) -> Self {
        match action {
            crate::RunAction::Recenter => Self::Recenter,
            crate::RunAction::Dither => Self::Dither,
            crate::RunAction::Flip => Self::Flip,
        }
    }
}

/// Flip and Skip target apply to the displayed target only.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub struct PlanChange {
    pub action: PlanAction,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub target_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct PlanFrame {
    pub goal_id: String,
    pub target: String,
    pub filter: String,
    pub seconds: f64,
    /// The active assignment can differ from a newly refreshed plan.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub settings: Option<crate::ExposureSettings>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub angle_degrees: Option<f64>,
}

/// How far a plan's run is.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(tag = "stage", rename_all = "snake_case")]
pub enum PlanStage {
    Cooling {
        until_ms: u64,
    },
    /// It does something for its next frame.
    Working {
        step: PlanStep,
    },
    /// There is nothing to take for now, and the mount rests.
    Waiting {
        reason: String,
        /// When it goes on, if that is known.
        until_ms: Option<u64>,
    },
    /// Something failed. It is tried again then.
    Retrying {
        reason: String,
        at_ms: u64,
    },
    /// The mount has to change sides before the next frame.
    AwaitingFlip {
        at_ms: u64,
    },
    /// Finish the light or operation already under way.
    Pausing {},
    /// Manual equipment work is available. Safety and dawn still apply.
    Paused {
        reason: Option<String>,
    },
    /// Someone wants it to stop. The frame under way is taken first.
    Stopping {},
    /// The night is over: the mount parks, and PSF Guard is told.
    Finishing {},
    /// It ended before the night did.
    Stopped {
        reason: String,
    },
    /// The night is over.
    Done {
        reason: String,
    },
}

impl PlanStage {
    pub fn ended(&self) -> bool {
        matches!(self, Self::Stopped { .. } | Self::Done { .. })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum PlanStep {
    /// It gets its work from PSF Guard.
    Asking,
    Unparking,
    Centering,
    Guiding,
    Dithering,
    /// The filter, the focus and the camera's settings.
    Preparing,
    Exposing,
}

/// Limit the local upload queue without altering a running plan.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub struct UploadLimit {
    /// Binary kilobytes per second. Zero clears the limit.
    pub kib_per_second: u32,
}

/// The plan's frames on their way to PSF Guard, counted since the daemon
/// started, but for those that wait.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct FrameUploads {
    /// Absent for unlimited delivery.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub limit_kib_s: Option<u32>,
    pub waiting: u32,
    pub sent: u32,
    /// Those PSF Guard did not want. They stay on the rig.
    pub refused: u32,
    /// Why they wait. None if they do not, or are being sent.
    pub problem: Option<String>,
}

/// A pairing with one PSF Guard. The credential is not in it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct DirectorLink {
    pub address: String,
    /// Whether what goes there, the rig's credential included, is not
    /// encrypted on a network.
    pub in_the_open: bool,
    /// When it last answered, in milliseconds since the Unix epoch.
    pub reached_at_ms: Option<u64>,
    /// What went wrong the last time. None if nothing did.
    pub problem: Option<String>,
    /// What it has been told of the rig's equipment.
    pub report: EquipmentReport,
}

/// Whether PSF Guard plans for the equipment the rig has.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(tag = "standing", rename_all = "snake_case")]
pub enum EquipmentReport {
    /// It has not been told yet, and why not.
    Waiting { reason: String },
    /// It plans for this equipment.
    Taken {},
    /// Another program runs the rig for PSF Guard, so someone has to accept
    /// the report there first.
    Offered {},
}

/// What the rig needs to know to run plans, which no plan says.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(default, deny_unknown_fields)]
pub struct DirectorSettings {
    /// Use timed mount offsets on a rig without a guide camera.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub mount_dither: Option<crate::MountDither>,
    /// Pause and park on sustained loss of stars, guiding or plate solutions.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
    pub cloud_guard: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub cooling: Option<crate::RunCooling>,
    /// The camera plans are for. None takes the one that looks through the
    /// most equipment.
    pub camera: Option<DeviceId>,
    /// The name of the filter in front of a camera without a filter wheel.
    /// None says there is no filter.
    pub filter: Option<String>,
    /// The gain for exposures whose plan leaves it to the camera.
    pub gain: Option<i32>,
    /// The offset for exposures whose plan leaves it to the camera.
    pub offset: Option<i32>,
    /// How frames are guided, and how often PSF Guard is to plan a dither.
    /// Leave this out when using a mount dither.
    pub guide: Option<RunGuiding>,
    /// How the mount changes sides at the meridian. None never flips it.
    pub flip: Option<MeridianFlip>,
    /// The exposure of the frames to centre targets with, in seconds.
    pub center_seconds: f64,
    /// Frames are taken while the Sun is at least this many degrees below
    /// the horizon.
    pub sun_below_degrees: f64,
    /// Whether the mount parks once the night is over.
    pub park: bool,
    /// Whether a plan goes on by itself when the daemon is back after a
    /// crash or a restart, for as long as its night lasts.
    pub resume: bool,
    /// Whether the frames are sent to PSF Guard.
    pub upload: bool,
}

impl Default for DirectorSettings {
    fn default() -> Self {
        Self {
            cloud_guard: false,
            mount_dither: None,
            camera: None,
            filter: None,
            gain: None,
            offset: None,
            cooling: None,
            guide: None,
            flip: None,
            center_seconds: 5.0,
            // as PSF Guard counts a night
            sun_below_degrees: 12.0,
            park: true,
            resume: true,
            upload: true,
        }
    }
}

/// What PSF Guard wants of the rig, for the day from when it was made.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct DirectorPlan {
    /// Another one whenever anything in the plan changed.
    pub revision: String,
    /// In milliseconds since the Unix epoch.
    pub issued_at_ms: u64,
    pub expires_at_ms: u64,
    /// The most wanted first.
    pub goals: Vec<PlannedGoal>,
    /// What PSF Guard left out, and why, in its own words.
    pub left_out: Vec<String>,
}

/// So many frames of one kind of one target.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct PlannedGoal {
    pub id: String,
    pub project: String,
    pub target: String,
    /// In J2000. Where a comet is in the middle of the plan.
    pub ra_hours: f64,
    pub dec_degrees: f64,
    /// Whether it moves among the stars.
    pub moves: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub angle_degrees: Option<f64>,
    pub filter: String,
    pub seconds: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub bin: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub readout_mode: Option<i16>,
    pub gain: Option<i32>,
    pub offset: Option<i32>,
    /// How many frames are wanted, how many of those PSF Guard has accepted,
    /// and how many it has yet to judge.
    pub wanted: u32,
    pub accepted: u32,
    pub pending: u32,
    /// Why this rig cannot take them. None if it can.
    pub problem: Option<String>,
}

/// Pairs the rig with a PSF Guard.
#[derive(Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub struct DirectorPairing {
    /// Where it answers, such as http://192.168.1.30:3000.
    pub address: String,
    /// The code it gives for this rig, good for an hour and one use.
    pub code: String,
}

impl std::fmt::Debug for DirectorPairing {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DirectorPairing")
            .field("address", &self.address)
            .finish_non_exhaustive()
    }
}

/// A PSF Guard login allowed to use this rig. Only view and operate are
/// valid. Access can never exceed the user's current Guard role.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub struct LiveGrant {
    pub username: String,
    pub role: crate::Role,
}

/// Scoped to one pairing. Only a local configurator may see or edit it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub struct LiveAccess {
    pub client_id: String,
    pub users: Vec<LiveGrant>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct LiveStatus {
    pub access: Option<LiveAccess>,
    pub url: Option<String>,
    pub connected: bool,
    pub problem: Option<String>,
}
