//! Attended meridian rehearsal, including the exact recovery to verify.
use super::{CenterOn, DeviceId, GuideSettings, MeridianFlip, PierSide};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub struct FlipRequest {
    pub camera: DeviceId,
    pub on: CenterOn,
    pub flip: MeridianFlip,
    /// Restore the active guider or request guiding with this camera.
    #[serde(default)]
    pub guide: Option<GuideSettings>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum FlipCommand {
    Preview {
        request: FlipRequest,
    },
    Start {
        request: FlipRequest,
        expected_side: PierSide,
    },
    Stop {
        started_at_ms: u64,
    },
    Acknowledge {
        started_at_ms: u64,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum FlipStage {
    Preview,
    Centering,
    Guiding,
    Focusing,
    Passed,
    Failed,
    Stopped,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct FlipReport {
    pub request: FlipRequest,
    pub mount: DeviceId,
    pub from: PierSide,
    pub to: Option<PierSide>,
    pub stage: FlipStage,
    pub started_at_ms: u64,
    pub centered_at_ms: Option<u64>,
    pub settled_at_ms: Option<u64>,
    pub focused_at_ms: Option<u64>,
    pub finished_at_ms: Option<u64>,
    pub off_arcsec: Option<f64>,
    pub reason: Option<String>,
    pub acknowledged: bool,
}

impl FlipReport {
    pub fn active(&self) -> bool {
        matches!(
            self.stage,
            FlipStage::Centering | FlipStage::Guiding | FlipStage::Focusing
        )
    }
    pub fn held(&self) -> bool {
        !self.acknowledged && matches!(self.stage, FlipStage::Failed | FlipStage::Stopped)
    }
}
