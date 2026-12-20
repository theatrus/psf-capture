//! What the PSF Capture daemon, its API and its console share: devices,
//! their state, the commands they take and the daemon's health.
//!
//! No I/O and no clock. The `ts` feature derives the console's TypeScript
//! declarations.

use serde::{Deserialize, Serialize};

/// A device's name within the rig, unique and stable across restarts.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct DeviceId(pub String);

impl DeviceId {
    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }
}

impl std::fmt::Display for DeviceId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum DeviceClass {
    Camera,
    Mount,
    Focuser,
    FilterWheel,
    Rotator,
    Dome,
    SafetyMonitor,
    Weather,
    Switch,
    CoverCalibrator,
}

/// Which route reaches the device.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum Backend {
    /// A native regain driver.
    Regain,
    /// An ASCOM COM driver, on Windows.
    Ascom,
    /// An Alpaca device, on this computer or another.
    Alpaca,
    /// A simulator built into the daemon.
    Simulator,
}

/// Whether the daemon can talk to the device.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Connection {
    Connecting,
    /// The last read answered.
    Connected,
    /// The device answered with a fault; it may need a reconnect.
    Faulted {
        reason: String,
    },
    /// The device or its process is gone.
    Lost {
        reason: String,
    },
}

/// One device as the console lists it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct DeviceSummary {
    pub id: DeviceId,
    pub class: DeviceClass,
    pub name: String,
    pub backend: Backend,
    pub connection: Connection,
    /// The last state read, if any read has answered.
    pub state: Option<DeviceState>,
    /// How long ago `state` was read, in milliseconds. A state that stops
    /// refreshing is stale, and a safety check counts it as unsafe.
    pub age_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(tag = "class", rename_all = "snake_case")]
pub enum DeviceState {
    Mount(MountState),
    Camera(CameraState),
}

/// How far a mount's reported position can be trusted. regain's mount
/// worker keeps it; see regain's `docs/mounts.md`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum PositionState {
    /// Absolute encoders, or a home-sensor search since power-on.
    Known,
    /// Counted from where the mount was at power-on, taken to be home.
    Assumed,
    /// The count was lost away from home. Motion is refused until the
    /// position is re-established.
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum PierSide {
    East,
    West,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct MountState {
    pub ra_hours: f64,
    pub dec_degrees: f64,
    pub position_state: PositionState,
    pub pier_side: Option<PierSide>,
    pub tracking: bool,
    pub slewing: bool,
    pub parked: bool,
    pub at_home: bool,
    /// A fault the mount latched; motion is refused until it reconnects.
    pub fault: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct CameraState {
    pub width: u32,
    pub height: u32,
    pub exposing: bool,
    /// The newest frame, if one has been taken.
    pub last_frame: Option<FrameSummary>,
}

/// What the daemon measured on a frame.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct FrameSummary {
    /// Counts frames from this camera since the daemon started.
    pub sequence: u64,
    pub exposure_seconds: f64,
    pub mean_adu: f64,
    pub max_adu: u16,
    /// Stars found by the guider's star finder (tomoshibi's port of
    /// PHD2's), brightest first, at most a dozen.
    pub stars: Vec<StarSummary>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct StarSummary {
    pub x: f64,
    pub y: f64,
    pub hfd: f64,
    pub snr: f64,
}

/// A command for one device. The daemon runs it through the device's
/// owner, the only code that talks to the device.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(tag = "command", rename_all = "snake_case", deny_unknown_fields)]
pub enum DeviceCommand {
    /// Mount: slew to J-now coordinates.
    Slew {
        ra_hours: f64,
        dec_degrees: f64,
    },
    /// Mount: stop slewing and manual motion.
    Abort {},
    /// Mount: start or stop tracking.
    Tracking {
        enabled: bool,
    },
    Park {},
    Unpark {},
    /// Camera: take one frame.
    Expose {
        seconds: f64,
    },
}

impl DeviceCommand {
    /// Commands that move equipment. If one's outcome is uncertain, the
    /// device takes no further motion until its state has been read back.
    pub fn moves(&self) -> bool {
        matches!(
            self,
            Self::Slew { .. } | Self::Tracking { enabled: true } | Self::Park {} | Self::Unpark {}
        )
    }
}

/// The daemon's health.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct Health {
    pub version: String,
    pub uptime_seconds: u64,
    pub devices: usize,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_device_reads_as_the_console_expects() {
        let summary = DeviceSummary {
            id: DeviceId::new("mount"),
            class: DeviceClass::Mount,
            name: "Simulated iOptron".into(),
            backend: Backend::Regain,
            connection: Connection::Faulted {
                reason: "no reply".into(),
            },
            state: Some(DeviceState::Mount(MountState {
                ra_hours: 5.5,
                dec_degrees: -5.0,
                position_state: PositionState::Assumed,
                pier_side: Some(PierSide::West),
                tracking: true,
                slewing: false,
                parked: false,
                at_home: false,
                fault: None,
            })),
            age_ms: Some(120),
        };
        let v = serde_json::to_value(&summary).unwrap();
        assert_eq!(v["id"], "mount");
        assert_eq!(v["backend"], "regain");
        assert_eq!(
            v["connection"],
            json!({"state": "faulted", "reason": "no reply"})
        );
        assert_eq!(v["state"]["class"], "mount");
        assert_eq!(v["state"]["position_state"], "assumed");
        assert_eq!(v["state"]["pier_side"], "west");
        let back: DeviceSummary = serde_json::from_value(v).unwrap();
        assert_eq!(back, summary);
    }

    #[test]
    fn commands_are_tagged_and_strict() {
        let c: DeviceCommand =
            serde_json::from_value(json!({"command": "slew", "ra_hours": 1.0, "dec_degrees": 2.0}))
                .unwrap();
        assert_eq!(
            c,
            DeviceCommand::Slew {
                ra_hours: 1.0,
                dec_degrees: 2.0
            }
        );
        assert!(c.moves());
        assert!(!DeviceCommand::Abort {}.moves());
        assert!(!DeviceCommand::Tracking { enabled: false }.moves());
        assert!(
            serde_json::from_value::<DeviceCommand>(json!({"command": "abort", "speed": 3}))
                .is_err()
        );
        assert!(serde_json::from_value::<DeviceCommand>(json!({"command": "explode"})).is_err());
    }
}
