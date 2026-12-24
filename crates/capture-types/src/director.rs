//! PSF Guard as the rig's Director: whether the rig is paired with it, and
//! what it plans for the rig.

use crate::DeviceId;
use serde::{Deserialize, Serialize};

/// The rig's tie to PSF Guard, and the plan that came by it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct DirectorState {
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
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(default, deny_unknown_fields)]
pub struct DirectorSettings {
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
    pub filter: String,
    pub seconds: f64,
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
