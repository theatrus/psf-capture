//! The console's TypeScript declarations, generated from these types.
//!
//! The file is committed, so the console builds without Rust. This test
//! fails when it no longer matches the types; to write it anew, run
//! `UPDATE_TYPES=1 cargo test -p capture-types --features ts`.
#![cfg(feature = "ts")]

use capture_types::*;
use std::path::Path;
use ts_rs::{Config, TS};

fn declaration<T: TS>(config: &Config) -> String {
    format!(
        "{}export {}\n",
        T::docs().unwrap_or_default(),
        T::decl(config)
    )
}

macro_rules! declarations {
    ($($t:ty),* $(,)?) => {{
        // a browser reads JSON numbers, so 64-bit integers are numbers there
        let config = Config::new().with_large_int("number");
        [$(declaration::<$t>(&config)),*].join("\n")
    }};
}

#[test]
fn the_consoles_declarations_match_the_types() {
    let text = format!(
        "// Generated from crates/capture-types. Do not edit; see\n\
         // crates/capture-types/tests/typescript.rs.\n\n{}",
        declarations![
            DeviceId,
            DeviceClass,
            Backend,
            NetworkLink,
            RigReport,
            DeviceReport,
            SourceReport,
            RunReport,
            Finding,
            Severity,
            Connection,
            DeviceSummary,
            DeviceState,
            FocusDirection,
            FocuserState,
            FilterWheelState,
            Homing,
            MountControls,
            PositionState,
            PierSide,
            MountState,
            RunCooling,
            WarmUp,
            CameraModes,
            Region,
            RegionLimits,
            ExposureSettings,
            CameraState,
            CameraSetting,
            Cooler,
            FrameSummary,
            SavedCapture,
            FrameAnalysis,
            FrameStats,
            FrameHfr,
            FrameSolve,
            PlateSolution,
            StarSummary,
            ImageType,
            GuideDirection,
            DeviceCommand,
            Outcome,
            JournalEntry,
            CommandSource,
            CommandActor,
            JournalRecord,
            AutofocusRequest,
            AutofocusTriggers,
            AutofocusReason,
            AutofocusRun,
            AutofocusStage,
            FocusPoint,
            LeftOut,
            FocusCurve,
            Target,
            CenterOn,
            PolarRequest,
            PolarCommand,
            PolarStage,
            PolarAdjustment,
            PolarAlignment,
            CenteringRequest,
            Centering,
            CenteringLook,
            CenteringResult,
            CenteringStage,
            AssistantRequest,
            GuideAssistant,
            GuideDrift,
            DecBacklash,
            GuideAdvice,
            CalibrationPolicy,
            PecSettings,
            GuideSettings,
            AutomationHold,
            AutomationState,
            GuideRequest,
            GuideDarkMode,
            GuideDarkAction,
            GuideDark,
            GuideDarkJob,
            GuideDarks,
            GuideCorrection,
            Guiding,
            GuideStage,
            GuideCalibration,
            StarSource,
            GuideStar,
            GuideView,
            GuideStep,
            GuideRms,
            Dither,
            MountDither,
            RunGuiding,
            GuideLoss,
            MeridianFlip,
            FlipReport,
            FlipStage,
            FlipRequest,
            FlipCommand,
            LoopRequest,
            LoopStage,
            CameraLoop,
            ExposureRequest,
            RunUse,
            RunClaim,
            RunCheck,
            SavedSequence,
            ExposureStep,
            AutoFlat,
            FlatSource,
            CloudField,
            CloudHold,
            FlatReading,
            RunLimits,
            RunDeadline,
            RunAction,
            ExposureRun,
            ExposureStage,
            RigEvent,
            EventKind,
            Health,
            Role,
            Session,
            SignedInDevice,
            SignIn,
            PairingCode,
            Setup,
            HorizonPoint,
            PierLimits,
            MountLimits,
            RotatorTravel,
            SkyAngle,
            FilterOffsets,
            OffsetCommand,
            OffsetWork,
            OffsetEstimate,
            OffsetSample,
            VerifyAngle,
            RotatorSetup,
            RotatorState,
            AlpacaAddress,
            MountSetup,
            MountMake,
            MountMotion,
            MountConnection,
            AscomAddress,
            DriverDialog,
            DriverChoice,
            Discovery,
            FoundDriver,
            CameraSetup,
            Optics,
            FocuserSetup,
            FilterWheelSetup,
            SetupState,
            FoundEquipment,
            FoundCamera,
            FoundPort,
            DirectorState,
            PlanRun,
            PlanFrame,
            PlanStage,
            PlanStep,
            FrameUploads,
            DirectorLink,
            LiveGrant,
            LiveAccess,
            LiveStatus,
            EquipmentReport,
            DirectorSettings,
            DirectorPlan,
            SafetyKind,
            SafetyMetric,
            SafetyLimit,
            SafetySample,
            SafetyResponse,
            SafetyTiming,
            SafetySource,
            SafetySettings,
            RoofState,
            SafetyReading,
            SafetyPhase,
            SafetySourceState,
            SafetyVerdict,
            SafetyState,
            SafetyAction,
            SafetyCause,
            SafetyStep,
            SafetyDrill,
            SafetyOverride,
            SafetyTest,
            PlanStart,
            PlannedGoal,
            DirectorPairing,
        ]
    );
    // ts-rs inserts a space before each field's doc comment.
    let text = text
        .lines()
        .map(str::trim_end)
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../console/src/api/types.ts");
    if std::env::var_os("UPDATE_TYPES").is_some() {
        std::fs::write(&path, &text).unwrap();
    }
    let committed = std::fs::read_to_string(&path).unwrap_or_default();
    assert!(
        committed == text,
        "console/src/api/types.ts is out of date; run \
         `UPDATE_TYPES=1 cargo test -p capture-types --features ts`"
    );
}
