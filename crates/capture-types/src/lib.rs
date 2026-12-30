//! What the PSF Capture daemon, its API and its console share: devices,
//! their state, the commands they take, the journal, the event stream and
//! the daemon's health.
//!
//! No I/O and no clock. The `ts` feature derives the console's TypeScript
//! declarations.

use serde::{Deserialize, Serialize};

mod assistant;
mod backlash;
mod camera;
mod cloud;
mod director;
mod flat;
mod flip;
mod focus_files;
pub use focus_files::*;
mod guide_darks;
mod metrics;
mod mount_limits;
pub use backlash::*;
mod alerts;
mod offsets;
mod panel;
mod polar;
mod power;
mod routine;
mod survey;
pub use routine::*;
mod atmosphere;
mod policy;
mod profiles;
mod recovery;
mod report;
mod reservation;
mod rotation;
mod safety;
mod setup;
mod timing;

pub use alerts::*;
pub use assistant::*;
pub use atmosphere::*;
pub use camera::*;
pub use cloud::*;
pub use director::*;
pub use flat::*;
pub use flip::*;
pub use guide_darks::*;
pub use metrics::*;
pub use mount_limits::*;
pub use offsets::*;
pub use panel::*;
pub use polar::*;
pub use policy::*;
pub use power::*;
pub use profiles::*;
pub use recovery::*;
pub use report::*;
pub use reservation::*;
pub use rotation::*;
pub use safety::*;
pub use setup::*;
pub use survey::*;
pub use timing::*;

/// A device's name within the rig, unique and stable across restarts.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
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
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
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

/// Hardware that needs a network connection beyond this computer.
/// Omitted for local drivers, simulators and loopback servers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum NetworkLink {
    /// The device's own network connection, such as a mount's TCP port.
    Direct,
    /// A remote driver server, such as INDI or Alpaca.
    Bridge,
}

impl NetworkLink {
    /// Only a literal loopback or localhost is known to stay on this host.
    /// Do not consult DNS while taking a device snapshot.
    pub fn for_host(self, host: &str) -> Option<Self> {
        let host = host.trim().trim_end_matches('.').trim_matches(['[', ']']);
        let local = host.eq_ignore_ascii_case("localhost")
            || host
                .parse::<std::net::IpAddr>()
                .is_ok_and(|ip| ip.to_canonical().is_loopback());
        (!local && !host.is_empty()).then_some(self)
    }

    /// Driver addresses use host:port, with brackets around an IPv6 address.
    pub fn for_address(self, address: &str) -> Option<Self> {
        self.for_host(address.rsplit_once(':').map_or(address, |(host, _)| host))
    }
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
    /// A device on an INDI server.
    Indi,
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

/// Evidence for the last Find Home on this mount. An unfinished
/// entry after a restart is never proof that the search succeeded.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct HomeCheck {
    pub issued: u64,
    pub started_at_ms: u64,
    pub finished_at_ms: Option<u64>,
    pub position: Option<PositionState>,
    pub reason: Option<String>,
}

impl HomeCheck {
    pub fn verified(&self) -> bool {
        self.finished_at_ms.is_some()
            && self.reason.is_none()
            && matches!(
                self.position,
                Some(PositionState::Known | PositionState::Assumed)
            )
    }
}

/// Why an assumed mount position needs an operator's attention.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum PositionIssue {
    Restarted,
    ConnectionLost,
    MotionUncertain,
    ConflictingReadings,
}

/// A fresh check belongs to the current connection. The three readings
/// must be collected again after a restart, even on the same mount.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct PositionCheck {
    pub at_ms: u64,
    pub reason: PositionIssue,
    pub readings: u8,
}

/// The journal names a mount connection by the same fingerprint as home.
/// Open without a later release means the owner stopped unexpectedly.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum MountWatch {
    Open,
    Check { reason: PositionIssue },
    Released,
}

/// One device as the console lists it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct DeviceSummary {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub home: Option<HomeCheck>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub position_check: Option<PositionCheck>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub network: Option<NetworkLink>,
    pub id: DeviceId,
    pub class: DeviceClass,
    pub name: String,
    pub backend: Backend,
    pub connection: Connection,
    /// The command the device is running now. Its state is not read
    /// meanwhile. Another command waits for this one to end; an abort ends
    /// it early. `running_since_ms` is the start time in milliseconds since
    /// the Unix epoch.
    pub running: Option<DeviceCommand>,
    /// The operation that has the device to itself, such as Autofocus.
    /// Every other command is refused until it ends. An abort ends it.
    pub held_by: Option<String>,
    /// An operator is waiting for or using this device for manual work.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub reservation: Option<DeviceReservation>,
    /// The last state read, if any read has answered.
    pub state: Option<DeviceState>,
    /// How long ago `state` was read, in milliseconds. A state that stops
    /// refreshing is stale, and a safety check counts it as unsafe.
    pub age_ms: Option<u64>,
    /// For a camera, the devices it looks through: its mount, its focuser
    /// and its filter wheel, as far as it has them.
    pub looks_through: Vec<DeviceId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub running_since_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(tag = "class", rename_all = "snake_case")]
#[expect(
    clippy::large_enum_variant,
    reason = "a rig has a handful of these, and a box would be in every match"
)]
pub enum DeviceState {
    Mount(MountState),
    Camera(CameraState),
    Focuser(FocuserState),
    FilterWheel(FilterWheelState),
    Rotator(RotatorState),
    CoverCalibrator(PanelState),
    Switch(PowerState),
}

/// The way a focuser moves: outward is toward higher positions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum FocusDirection {
    Inward,
    Outward,
}

impl FocusDirection {
    /// The direction from `from` to `to`, if they differ.
    pub fn between(from: i32, to: i32) -> Option<Self> {
        match to.cmp(&from) {
            std::cmp::Ordering::Greater => Some(Self::Outward),
            std::cmp::Ordering::Less => Some(Self::Inward),
            std::cmp::Ordering::Equal => None,
        }
    }

    /// +1 outward, -1 inward.
    pub fn sign(self) -> i32 {
        match self {
            Self::Outward => 1,
            Self::Inward => -1,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct FocuserState {
    /// True when hardware or driver temperature compensation is active.
    /// An absent value means Capture cannot tell.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub temperature_compensation: Option<bool>,
    /// Some focusers must finish a move before they accept another command.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub can_abort: Option<bool>,
    pub position: i32,
    pub max_position: i32,
    pub moving: bool,
    pub temperature_c: Option<f64>,
    /// The direction of the last move's final leg. None until a move has
    /// finished since the daemon connected, or after a move failed: the
    /// slack in the drive is then on an unknown side.
    pub last_direction: Option<FocusDirection>,
    /// The direction moves end in, so the slack is always on one side.
    /// None if the rig has not chosen one.
    pub approach: Option<FocusDirection>,
    /// How many steps past its target a move the other way goes, before it
    /// ends in the approach direction. 0 if the rig takes up no backlash.
    pub overshoot: u32,
    /// The last move could not take up backlash, because the overshoot
    /// would have passed the end of travel.
    pub uncompensated: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct FilterWheelState {
    /// The filter names, by slot from 0.
    pub slots: Vec<String>,
    /// The slot in the light path; None while moving or unknown.
    pub current: Option<u32>,
    pub moving: bool,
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
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub enum PierSide {
    East,
    West,
}

/// What a mount does to find its home.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum Homing {
    /// It cannot.
    None,
    /// It goes to where it believes home is, so it cannot while its
    /// position is unknown.
    GoTo,
    /// It searches with home sensors, from wherever it stands. Its position
    /// is known afterwards.
    Search,
}

/// The controls a driver can perform. A missing set means the native
/// driver contract from earlier versions of the API.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct MountControls {
    pub slew: bool,
    pub track_before_slew: bool,
    pub track: bool,
    pub park: bool,
    pub unpark: bool,
    pub abort: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct MountState {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub controls: Option<MountControls>,
    /// What the mount says it is, with its firmware.
    #[serde(default)]
    pub model: Option<String>,
    pub ra_hours: f64,
    pub dec_degrees: f64,
    pub position_state: PositionState,
    pub pier_side: Option<PierSide>,
    pub tracking: bool,
    pub slewing: bool,
    pub parked: bool,
    pub at_home: bool,
    pub homing: Homing,
    /// Whether it can be told that it stands at home.
    pub can_set_home: bool,
    /// Whether it takes guide pulses.
    pub can_guide: bool,
    /// How fast a guide pulse moves it, as a fraction of the sidereal rate,
    /// if it says.
    pub guide_rate: Option<f64>,
    /// A moment at which its local sidereal time was 0 h, in milliseconds
    /// since the Unix epoch. From it follows when it has a target on the
    /// meridian. None if nobody knows where the mount stands.
    #[serde(default)]
    pub sidereal_zero_ms: Option<u64>,
    /// A fault the mount latched, after which motion is refused until it is
    /// connected again; or why the last home search failed, for a while.
    pub fault: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct CameraState {
    /// The driver reports an exposure or readout already in progress. While
    /// a local command owns the camera, its running command takes precedence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub busy: Option<bool>,
    /// Some shutters cannot interrupt a light. Older drivers can abort.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub can_abort: Option<bool>,
    #[serde(default)]
    pub modes: CameraModes,
    /// Time the sensor itself was read, independent of owner polls.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub temperature_at_ms: Option<u64>,
    /// What the camera says it is, with its serial.
    #[serde(default)]
    pub model: Option<String>,
    pub width: u32,
    pub height: u32,
    /// None if the camera has no such setting.
    #[serde(default)]
    pub gain: Option<CameraSetting>,
    #[serde(default)]
    pub offset: Option<CameraSetting>,
    /// The sensor's temperature. It is read every few seconds, but not
    /// during an exposure.
    #[serde(default)]
    pub temperature_c: Option<f64>,
    /// None if the camera has no cooler.
    #[serde(default)]
    pub cooler: Option<Cooler>,
    /// The newest frame, if one has been taken.
    pub last_frame: Option<FrameSummary>,
    /// The last frame whose measuring has ended. While its sequence is not
    /// `last_frame`'s, the newest frame is still being measured. When
    /// frames come faster than they can be measured, some are not.
    pub last_analysis: Option<FrameAnalysis>,
    /// How the last solve ended, in the same way. Only lights are solved.
    pub last_solve: Option<FrameSolve>,
}

/// A camera's gain or offset, in the maker's own units.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct CameraSetting {
    pub value: i32,
    pub min: i32,
    pub max: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct Cooler {
    /// What it cools to. None while it is off.
    pub target_c: Option<i32>,
    /// How hard it works, of 100.
    pub power_percent: Option<i32>,
    /// The targets it takes.
    pub min_c: i32,
    pub max_c: i32,
}

/// How solving a frame ended.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(tag = "result", rename_all = "snake_case")]
pub enum FrameSolve {
    Solved {
        sequence: u64,
        solution: PlateSolution,
    },
    Failed {
        sequence: u64,
        reason: String,
    },
}

/// Where a frame points, from its stars.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct PlateSolution {
    /// The frame's centre, in J2000, unlike a mount's coordinates.
    pub ra_hours: f64,
    pub dec_degrees: f64,
    /// Arcseconds for each pixel.
    pub scale_arcsec: f64,
    /// Which way is up in the frame, from north through east, 0 to 360.
    pub rotation_degrees: f64,
    /// The sky appears as in a mirror.
    pub mirrored: bool,
    pub matched_stars: u32,
    pub rms_arcsec: f64,
    /// How far from here the camera's mount said it pointed, even if it had
    /// lost its position. None if it has no mount, or the mount moved.
    pub mount_offset_arcsec: Option<f64>,
}

/// How measuring a frame ended.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(tag = "result", rename_all = "snake_case")]
pub enum FrameAnalysis {
    Done { sequence: u64, stats: FrameStats },
    Failed { sequence: u64, reason: String },
}

/// What was measured on a frame.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct FrameStats {
    /// Older measurements used Standard.
    #[serde(default)]
    pub star_profile: StarProfile,
    pub mean_adu: f64,
    pub max_adu: u16,
    /// The sky's level and the noise of one pixel, away from the stars.
    pub background_adu: f64,
    pub noise_adu: f64,
    /// How many stars were found, by Seiza's port of Hocus Focus 4.
    pub star_count: u32,
    /// How many of them are saturated.
    pub saturated_count: u32,
    /// How large the stars are. None without a star.
    pub hfr: Option<FrameHfr>,
    /// Nine HFR regions from all usable detections. Absent on old journals.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub field: Option<Box<FieldStats>>,
    /// The brightest stars, brightest first, at most a hundred.
    pub stars: Vec<StarSummary>,
}

/// HFR across a single frame. This records differences in the image,
/// not the direction or magnitude of a mechanical adjustment.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct FieldStats {
    /// Three rows of three regions, starting at the upper left.
    pub cells: Vec<FieldCell>,
    /// Minimum stars per contributing cell for either comparison.
    pub minimum_stars: u32,
    /// Worst minus best corner, relative to median cell HFR.
    pub spread_percent: Option<f64>,
    /// Mean corner HFR relative to the centre, minus one, in percent.
    pub curvature_percent: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct FieldCell {
    pub stars: u32,
    /// Median HFR in native pixels. Empty regions have no radius.
    pub hfr: Option<f64>,
}

/// The size of a frame's stars, as their half-flux radius in the frame's
/// own pixels. Saturated stars are left out while 3 others remain.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct FrameHfr {
    pub median: f64,
    /// How much it differs between stars: 1.483 × the median absolute
    /// deviation, which is one standard deviation if they are normal.
    pub spread: f64,
    /// How many stars it comes from.
    pub stars: u32,
}

/// One saved frame and its own measurements, keyed by the exposure's
/// journal ID across daemon restarts.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct SavedCapture {
    pub camera: DeviceId,
    pub frame: FrameSummary,
    pub analysis: Option<FrameAnalysis>,
    pub solve: Option<FrameSolve>,
    /// Original successful, size- and digest-matched Guard acknowledgement.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub uploaded_at_ms: Option<u64>,
}

/// No credentials or network addresses travel with the acknowledgement.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct UploadDestination {
    pub coordinator: String,
    pub catalog: String,
    pub rig: String,
    pub profile: String,
}

/// A removal is attempted only after the intent has been committed.
/// The daemon never repeats the filesystem operation on startup.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum CopyAction {
    Removing,
    Removed,
    Kept,
    Missing,
}

/// A frame a camera took.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct FrameSummary {
    /// Connection used at save time, including after the camera is removed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub backend: Option<Backend>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub flat: Option<FlatReading>,
    /// Lamp readback during this flat, in device units. None for an external source.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub panel_brightness: Option<u32>,
    /// What the driver actually delivered, including gain and offset where known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub settings: Option<ExposureSettings>,
    /// Original command to retry while the camera still holds a failed local save.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub retry_save: Option<u64>,
    /// The saved exposure's journal command ID, unique across restarts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub capture_id: Option<u64>,
    /// PSF Guard's receipt for a managed light. Independent of the journal ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub plan_capture_id: Option<String>,
    /// Start and goal of the managed run. Unique exposure IDs still name its files.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub plan_series: Option<(u64, String)>,
    /// Start of the local run and the one-based frame number across rounds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub run_frame: Option<(u64, u64)>,
    /// RMS over the settled guide samples during this exposure, in arcseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub guide_rms_arcsec: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub bayer: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub object: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub filter: Option<String>,
    /// The mount moved during this exposure. Guide pulses are excluded.
    #[serde(default)]
    pub mount_moved: bool,
    /// Sustained guiding loss during a saved light.
    #[serde(default)]
    pub guide_lost: bool,
    /// Counts frames from this camera since the daemon started.
    pub sequence: u64,
    /// The frame's own size, which a driver may cut from the sensor's.
    /// Star positions count its pixels from the top left.
    pub width: u32,
    pub height: u32,
    pub exposure_seconds: f64,
    /// When the exposure started, in milliseconds since the Unix epoch.
    pub started_at_ms: u64,
    pub image_type: ImageType,
    /// The file it was saved to, inside the image folder. None if it was
    /// not to be saved, or could not be.
    pub file: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct StarSummary {
    pub x: f64,
    pub y: f64,
    /// The half-flux radius, in pixels.
    pub hfr: f64,
    pub snr: f64,
    pub saturated: bool,
}

/// A command for one device. The daemon runs it through the device's
/// owner, the only code that talks to the device.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(tag = "command", rename_all = "snake_case", deny_unknown_fields)]
pub enum DeviceCommand {
    /// Change one explicitly approved output from the rig console.
    Power {
        id: u16,
        name: String,
        enabled: bool,
        revision: String,
    },
    /// Move the optical cover after checking its clearance.
    Cover {
        open: bool,
    },
    /// Calibrator brightness in driver units. Zero switches it off.
    Lamp {
        brightness: u32,
    },
    /// Rotator: move to a mechanical angle.
    Rotate {
        degrees: f64,
    },
    /// Mount: slew to J-now coordinates.
    Slew {
        ra_hours: f64,
        dec_degrees: f64,
    },
    /// Mount: stop slewing and manual motion. Focuser: halt. Camera: end
    /// the exposure and discard it. It overtakes the command that is
    /// running and refuses the ones waiting.
    Abort {},
    /// Mount: start or stop tracking.
    Tracking {
        enabled: bool,
    },
    Park {},
    Unpark {},
    /// Mount: go home, as its state's `homing` says. A search makes an
    /// unknown position known.
    FindHome {},
    /// Mount: take where it stands as home, for a mount put there by hand.
    /// Its position is assumed afterwards.
    SetHome {},
    /// Mount: the position it reports is right after all, as a solved frame
    /// or its own hand controller showed. An unknown one becomes assumed.
    ConfirmPosition {},
    /// Mount: move slightly, at the guide rate, for so long. At most
    /// [`LONGEST_PULSE_MS`]. It is done when the pulse is over.
    PulseGuide {
        direction: GuideDirection,
        milliseconds: u32,
    },
    /// Save the latest failed local exposure again, without opening the shutter.
    RetrySave {
        issued: u64,
    },
    /// Camera: take one frame.
    Expose {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        settings: Option<ExposureSettings>,
        seconds: f64,
        /// What the frame is of. A light, if not given.
        #[serde(default)]
        image_type: ImageType,
        /// Save the frame in the configured format. The exposure is not done until
        /// the file is on the disk. Yes, if not given.
        #[serde(default = "yes")]
        save: bool,
        /// What is in the picture, for the file's header.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        object: Option<String>,
    },
    /// Camera: set its gain, its offset or both, in the maker's own units.
    /// What is not given stays. Its state has the limits.
    SetCamera {
        #[serde(default)]
        gain: Option<i32>,
        #[serde(default)]
        offset: Option<i32>,
    },
    /// Camera: cool the sensor to this. It is done once the cooler is on,
    /// long before the sensor is that cold; the state has its temperature.
    Cool {
        target_c: i32,
    },
    /// Camera: turn the cooler off.
    CoolerOff {},
    /// Focuser: move to an absolute position, ending in the rig's approach
    /// direction.
    MoveFocuser {
        position: i32,
    },
    /// Filter wheel: put a slot in the light path.
    SelectFilter {
        slot: u32,
    },
}

/// The longest guide pulse, in milliseconds.
pub const LONGEST_PULSE_MS: u32 = 3_000;

/// Which way a guide pulse moves the mount.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum GuideDirection {
    North,
    South,
    East,
    West,
}

fn yes() -> bool {
    true
}

/// What a frame is of.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum ImageType {
    /// The sky.
    #[default]
    Light,
    /// The sky, to focus on. Its stars may be far out of focus, and are
    /// looked for as such. It is not solved.
    Focus,
    /// No light, for as long as the lights.
    Dark,
    /// An evenly lit field.
    Flat,
    /// No light, for as short as the camera goes.
    Bias,
    /// The sky, to guide on. It is neither saved nor measured, except by
    /// the guider.
    Guide,
}

impl DeviceCommand {
    /// A light that is not saved, to look at.
    pub fn look(seconds: f64) -> Self {
        Self::Expose {
            settings: None,
            seconds,
            image_type: ImageType::Light,
            save: false,
            object: None,
        }
    }

    /// Commands that move equipment. If one's outcome is uncertain, the
    /// device takes no further motion until its state has been read back.
    pub fn moves(&self) -> bool {
        matches!(
            self,
            Self::Slew { .. }
                | Self::Power { .. }
                | Self::Cover { .. }
                | Self::Lamp { brightness: 1.. }
                | Self::Rotate { .. }
                | Self::Tracking { enabled: true }
                | Self::Park {}
                | Self::Unpark {}
                | Self::FindHome {}
                | Self::SetHome {}
                | Self::MoveFocuser { .. }
                | Self::SelectFilter { .. }
        )
    }

    /// Commands that guiding sends every few seconds. They are left out of
    /// the journal, where they would bury everything else; guiding has
    /// entries of its own.
    pub fn routine(&self) -> bool {
        matches!(
            self,
            Self::PulseGuide { .. }
                | Self::Expose {
                    image_type: ImageType::Guide,
                    ..
                }
        )
    }

    /// How long the command takes by its nature: an exposure's length, or a
    /// guide pulse's.
    /// A device's deadline for the command is this plus its usual
    /// allowance. An exposure time that is not a finite positive number
    /// counts as none; the driver rejects it.
    pub fn duration(&self) -> std::time::Duration {
        match *self {
            Self::Expose { seconds, .. } => {
                std::time::Duration::try_from_secs_f64(seconds).unwrap_or_default()
            }
            Self::PulseGuide { milliseconds, .. } => {
                std::time::Duration::from_millis(milliseconds.into())
            }
            _ => std::time::Duration::ZERO,
        }
    }
}

/// How a device command ended: the six results.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(tag = "result", rename_all = "snake_case")]
pub enum Outcome {
    Done,
    Rejected { reason: String },
    Failed { reason: String },
    Aborted { reason: String },
    Lost { reason: String },
    Uncertain { reason: String },
}

/// One entry of the journal, the record a restart reads.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct JournalEntry {
    /// Counts entries in this journal, from 1, across restarts.
    pub seq: u64,
    /// When it was written, in milliseconds since the Unix epoch.
    pub at_ms: u64,
    pub device: Option<DeviceId>,
    pub record: JournalRecord,
}

/// How an action reached the rig. The origin is assigned by the daemon.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum CommandSource {
    #[default]
    Automatic,
    Console,
    Api,
    Mcp,
    Live,
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct CommandActor {
    pub source: CommandSource,
    pub account: Option<String>,
    /// The token's display label, never its value, digest or ID.
    pub token_label: Option<String>,
}

/// What a watchdog ends of a mount's motion.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum MountMotion {
    /// Only a slew. It may go on tracking.
    Slew,
    /// All of it.
    Tracking,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum JournalRecord {
    Recovery {
        decision: Box<RecoveryDecision>,
    },
    DeviceReserved {
        reservation: DeviceReservation,
    },
    DeviceReady {
        id: String,
    },
    DeviceReleased {
        id: String,
        actor: CommandActor,
        expired: bool,
    },
    PolicyPaused {
        run: PolicyRun,
        hold: PolicyHold,
    },
    PolicyResumed {
        run: PolicyRun,
        policy: RunPolicy,
        expired: bool,
        actor: CommandActor,
    },
    /// A quality hold was entered, retried or released. Kept per camera.
    CloudChanged {
        camera: DeviceId,
        run_started_at_ms: u64,
        night: u64,
        remaining_ms: u64,
        hold: Option<Box<CloudHold>>,
    },
    /// An unsaved exposure for tuning a panel or twilight flat.
    FlatTrial {
        camera: DeviceId,
        filter: Option<String>,
        seconds: f64,
        reading: FlatReading,
    },
    /// A local travel constraint stopped continued tracking.
    MountLimit {
        reason: String,
    },
    /// The daemon started.
    Started {
        version: String,
    },
    /// The daemon is stopping, cleanly.
    Stopping {},
    /// Someone changed which equipment the rig has. The devices are added
    /// again after this.
    SetupChanged {},
    /// Someone changed what watches the weather and the roof.
    SafetyChanged {},
    /// A source says that it is safe, or safe again.
    SourceSafe {
        source: String,
    },
    /// A source is unsafe, or can no longer be believed.
    SourceUnsafe {
        source: String,
        reason: String,
        response: SafetyResponse,
    },
    /// The daemon saw to the equipment for its safety: stopped it, parked
    /// the mount, closed the roof.
    SafetyActed {
        action: SafetyAction,
        /// What did not work of it.
        problem: Option<String>,
        #[serde(default)]
        cause: SafetyCause,
        /// How long it took.
        #[serde(default)]
        seconds: Option<f64>,
    },
    /// Someone has a source count as unsafe, to see what the rig does.
    SafetyDrilled {
        source: String,
    },
    /// A change to controller-managed dome following.
    DomeFollow {
        dome: String,
        /// Match the configured controller without disclosing its address.
        controller: String,
        phase: DomePhase,
        actor: CommandActor,
        problem: Option<String>,
    },
    /// An attended opening was confirmed. No credential is journalled.
    RoofOpening {
        roof: String,
        actor: CommandActor,
    },
    /// Only direct confirmation of an open shutter counts as success.
    RoofChecked {
        roof: String,
        problem: Option<String>,
        seconds: f64,
    },
    /// A roof is about to be told to close. Written before it is.
    RoofClosing {
        roof: String,
    },
    /// Someone answers for a source until then, in milliseconds since the
    /// Unix epoch, whatever it says.
    SafetyOverridden {
        source: String,
        until_ms: u64,
    },
    /// Nobody does any more.
    SafetyOverrideEnded {
        source: String,
    },
    /// Someone paired the rig with a PSF Guard, whose plans it now gets.
    DirectorPaired {
        address: String,
    },
    /// Someone ended that.
    DirectorUnpaired {},
    /// Change to future nightly starts, or the result of a scheduled check.
    Nightly {
        detail: String,
        next_start_ms: Option<u64>,
    },
    /// The rig began to carry out PSF Guard's plan.
    PlanStarted {},
    /// The operator has the equipment between planned lights.
    PlanPaused {
        reason: Option<String>,
    },
    /// The plan goes on after a pause or a daemon restart.
    PlanResumed {},
    PlanAction {
        action: PlanAction,
        detail: String,
    },
    /// It ended, after so many frames.
    PlanEnded {
        reason: String,
        taken: u32,
    },
    /// A frame of the plan is on the disk. PSF Guard knows it by its id.
    PlanFrame {
        capture_id: String,
        goal_id: String,
        target: String,
        file: String,
    },
    /// The remote service confirmed the exact bytes of this plan light.
    FrameUploaded {
        issued: u64,
        capture_id: String,
        file: String,
        bytes: u64,
        sha256: String,
        destination: Box<UploadDestination>,
    },
    /// Age applies only to the confirmed local copies on this volume.
    UploadRetention {
        destination: Box<UploadDestination>,
        folder: String,
        keep_days: Option<u16>,
        actor: CommandActor,
    },
    /// A local copy's original save and Guard receipt are never changed.
    LocalCopy {
        issued: u64,
        folder: String,
        ticket: String,
        action: CopyAction,
        actor: CommandActor,
    },
    /// PSF Guard did not want a frame. It stays where it is.
    UploadRefused {
        file: String,
        reason: String,
    },
    /// The daemon was gone, so its watchdog stopped the mount.
    WatchdogStopped {
        /// What it was to end.
        motion: MountMotion,
        /// Why it could not. It goes on trying for an hour.
        problem: Option<String>,
    },
    /// The daemon was gone, so its watchdog parked the mount and closed the
    /// roof.
    WatchdogClosed {
        /// Why it could not. It goes on trying for an hour.
        problem: Option<String>,
    },
    /// A device joined the rig.
    DeviceAdded {
        class: DeviceClass,
        name: String,
        backend: Backend,
    },
    /// A command is about to go to the device. Written before it is sent;
    /// if the write fails, the command is not sent.
    CommandIssued {
        command: DeviceCommand,
        /// Older journal entries have no attribution.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        actor: Option<CommandActor>,
    },
    /// A high-level operation accepted by the daemon. The route is an
    /// internal template, never a URL supplied by the caller.
    ManualAction {
        actor: CommandActor,
        method: String,
        route: String,
    },
    /// How the command written at `issued` ended.
    CommandFinished {
        issued: u64,
        outcome: Outcome,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        measurements: Option<Measurements>,
    },
    /// Completed operations spanning multiple commands or polls.
    StepMeasured {
        measurements: Measurements,
    },
    /// A frame is on the disk, in full. The exposure was written at
    /// `issued`.
    FrameSaved {
        issued: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        frame: Option<Box<FrameSummary>>,
        /// The file, inside the image folder.
        file: String,
        bytes: u64,
        /// The file's SHA-256, in hex.
        sha256: String,
    },
    /// A diagnostic guide frame is about to be saved. Only this command's
    /// final FrameSaved record is eligible for History.
    GuideEvidence {
        lost_at_ms: u64,
        reason: String,
    },
    /// The temporary file had no verified receipt. It must not be counted.
    FrameInterrupted {
        issued: u64,
        temporary: String,
        reason: String,
    },
    /// The device's connection changed.
    ConnectionChanged {
        connection: Connection,
    },
    /// Begin or end supervision of a bridge, or fence an assumed position.
    MountWatch {
        profile: String,
        watch: MountWatch,
    },
    /// None clears a previous search when an operator sets or confirms position.
    HomeChecked {
        profile: String,
        check: Option<HomeCheck>,
    },
    /// How far a mount's position can be trusted changed, or it was lost
    /// as the daemon connected.
    PositionStateChanged {
        position_state: PositionState,
    },
    /// An autofocus run is about to start, with its focuser at `position`.
    /// If the daemon stops during the run, that is where it was.
    AutofocusStarted {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        backlash: Option<Box<BacklashReport>>,
        request: AutofocusRequest,
        focuser: DeviceId,
        position: i32,
        /// Why it starts by itself. None if someone asked for it.
        #[serde(default)]
        reason: Option<AutofocusReason>,
    },
    /// A run ended. This is its report.
    AutofocusFinished {
        run: Box<AutofocusRun>,
    },
    /// Protection or a confirmed cleanup of one archived focus run.
    FocusFiles {
        change: FocusFileChange,
    },
    /// A temperature move reached its target, before a sweep or between lights.
    FocusAdjusted {
        camera: DeviceId,
        position: i32,
        steps: i32,
        temperature_c: f64,
        initial: bool,
    },
    /// Someone changed when autofocus starts by itself. These are the
    /// settings of every camera that has any.
    AutofocusTriggersSet {
        triggers: Vec<AutofocusTriggers>,
    },
    /// A run was due before a light, but could not start. The light was
    /// taken without it.
    AutofocusSkipped {
        camera: DeviceId,
        reason: AutofocusReason,
        problem: String,
    },
    /// First, fitted and terminal states of a polar alignment.
    PolarAlignment {
        polar: Box<PolarAlignment>,
    },
    PointingSurvey {
        survey: Box<PointingSurvey>,
    },
    /// A centring is about to start.
    CenteringStarted {
        request: CenteringRequest,
        mount: DeviceId,
    },
    /// A centring ended. This is its report.
    CenteringFinished {
        centering: Box<Centering>,
    },
    /// Guiding is about to start.
    GuidingStarted {
        request: GuideRequest,
        mount: DeviceId,
    },
    /// Guiding measured how the mount's pulses move the star.
    GuidingCalibrated {
        camera: DeviceId,
        calibration: GuideCalibration,
    },
    /// The guide star was moved a little, so that the next frames fall on
    /// other pixels.
    GuidingDithered {
        camera: DeviceId,
        /// How far, in the guide camera's pixels.
        pixels: f64,
        /// How long it took to settle. None if it did not in the time it
        /// had.
        settled_seconds: Option<f64>,
    },
    FilterOffsetsSet {
        profiles: Vec<FilterOffsets>,
    },
    FocusShifted {
        camera: DeviceId,
        filter: String,
        position: i32,
        steps: i32,
    },
    /// The camera angle may have changed. Older guide calibrations no longer apply.
    CameraTurned {
        by: Option<f64>,
    },
    /// Outcome or progress of an attended flip.
    FlipRehearsal {
        report: Box<FlipReport>,
    },
    /// A run had its mount change sides of the pier, and its target is
    /// centred again.
    MeridianFlipped {
        camera: DeviceId,
        mount: DeviceId,
        /// The side it is on now.
        pier_side: PierSide,
    },
    /// Guiding ended. This is how it stood, without its steps.
    GuidingFinished {
        guiding: Box<Guiding>,
    },
    /// A mount dither and its settle interval completed without guiding.
    MountDithered {
        camera: DeviceId,
        mount: DeviceId,
        /// The actual pulse lengths, positive east and north.
        east_ms: i32,
        north_ms: i32,
        settle_ms: u64,
    },
    /// Validated routines for this rig, with a monotone edit revision.
    RoutinesChanged {
        book: Box<RoutineBook>,
        actor: CommandActor,
    },
    /// Durable before starting a step and after it finishes.
    RoutineProgress {
        run: Box<RoutineRun>,
    },
    /// Automation was held or released.
    Automation {
        hold: Option<AutomationHold>,
    },
    /// An exposure run as it stands: when it starts, after each frame, and
    /// when it pauses, goes on or ends.
    ExposureRun {
        run: Box<ExposureRun>,
    },
    /// A solved light missed its intended target. The next light waits
    /// for centering. The original file stays on disk.
    PointingDrift {
        issued: u64,
        off_arcsec: f64,
        tolerance_arcsec: f64,
    },
    /// A named sequence was saved or removed.
    SequenceChanged {
        name: String,
        request: Option<Box<ExposureRequest>>,
    },
}

/// A request to find best focus.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub struct AutofocusRequest {
    pub camera: DeviceId,
    /// How long each exposure is.
    pub seconds: f64,
    /// How many focuser steps lie between points.
    pub step: u32,
    /// How many points to measure on each side of best focus. 4, if not
    /// given.
    #[serde(default = "four")]
    pub side: u32,
    /// Whether to save the frames, with the run's report. They are, if not
    /// given.
    #[serde(default = "yes")]
    pub save: bool,
}

fn four() -> u32 {
    4
}

/// A verified focus measurement. The hash covers equipment and optics,
/// with filter identity and focuser travel checked separately.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct FocusReference {
    pub profile: String,
    pub at_ms: u64,
    pub position: i32,
    pub temperature_c: f64,
    pub filter: Option<String>,
    pub slot: Option<u32>,
    pub max_position: i32,
}

/// Optional automatic adjustments in absolute motor steps.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct TemperatureFocus {
    pub steps_per_c: f64,
    pub max_steps: u32,
    #[serde(default)]
    pub use_reference: bool,
    /// Operator checked that the device is not compensating. Required
    /// when this driver cannot report the setting.
    #[serde(default)]
    pub driver_off: bool,
    /// Set by Capture on save.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub profile: Option<String>,
}

/// When autofocus starts by itself for one camera. Each trigger is looked
/// at before a light that is to be saved, and at no other time, so nothing
/// moves while nobody takes lights. All of them count from the camera's
/// last run, also if that failed or was cancelled. One that was stopped,
/// or that could not put the focuser back, does not count: the next light
/// starts another.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub struct AutofocusTriggers {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub thermal: Option<TemperatureFocus>,
    /// The run they start, and the camera they are for.
    pub request: AutofocusRequest,
    /// When the light goes through another filter than the last run did.
    #[serde(default)]
    pub filter: bool,
    /// When the focuser's temperature has changed by this many degrees
    /// Celsius, either way.
    #[serde(default)]
    pub degrees: Option<f64>,
    /// When the last run ended this many minutes ago.
    #[serde(default)]
    pub minutes: Option<u32>,
    /// When the stars of the last three lights are larger than those of
    /// the first three after the run, by this many percent. Lights are
    /// compared with ones of the same filter and exposure.
    #[serde(default)]
    pub hfr_percent: Option<f64>,
    /// Absolute half-flux radius in native pixels. A failed check holds
    /// the next saved light until the operator restores focus.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub hfr_limit_px: Option<f64>,
}

impl AutofocusTriggers {
    /// Whether any of them is on.
    pub fn any(&self) -> bool {
        self.filter
            || self.degrees.is_some()
            || self.minutes.is_some()
            || self.hfr_percent.is_some()
            || self.hfr_limit_px.is_some()
            || self.thermal.is_some()
    }
}

/// Why autofocus ran before a light.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(tag = "reason", rename_all = "snake_case")]
pub enum AutofocusReason {
    /// An operator queued one sweep before the next light in a run.
    Requested {},
    /// The camera has no earlier run, or its last one did not finish and
    /// may have left it out of focus.
    NoRun {},
    /// The filter changed. `from` is None if the last run's is not known.
    Filter { from: Option<String>, to: String },
    /// The focuser's temperature changed, in degrees Celsius.
    Temperature { from: f64, to: f64 },
    /// So many minutes went by.
    Time { minutes: u32 },
    /// The stars' half-flux radius grew, in pixels.
    Hfr { from: f64, to: f64 },
    /// One check before a saved light, including the initial verification.
    HfrLimit {
        measured_px: Option<f64>,
        limit_px: f64,
    },
}

/// An autofocus run, as far as it has come. Once it has ended, this is its
/// report.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct AutofocusRun {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub reference: Option<FocusReference>,
    /// Absolute limit in effect during this sweep, in native pixels.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub hfr_limit_px: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub backlash: Option<Box<BacklashReport>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub offset: Option<OffsetWork>,
    /// A guide failure always holds the next light, even on a routine sweep.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub guide_error: Option<String>,
    pub request: AutofocusRequest,
    pub focuser: DeviceId,
    /// In milliseconds since the Unix epoch. No two runs share it.
    pub started_at_ms: u64,
    pub stage: AutofocusStage,
    /// Where the focuser was, and the size of the stars there, if any
    /// were seen.
    pub start_position: i32,
    pub start_hfr: Option<f64>,
    /// The focuser's temperature and the filter, as the run began.
    pub temperature_c: Option<f64>,
    pub filter: Option<String>,
    /// In the order they were measured.
    pub points: Vec<FocusPoint>,
    /// The curve through the points so far.
    pub curve: Option<FocusCurve>,
    /// Where the frames and the report are, inside the image folder. None
    /// if they are not saved.
    #[serde(default)]
    pub folder: Option<String>,
    /// Why something that was to be saved was not: the last such problem.
    /// The run goes on without it.
    #[serde(default)]
    pub not_saved: Option<String>,
    /// Why it started by itself. None if someone asked for it.
    #[serde(default)]
    pub reason: Option<AutofocusReason>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(tag = "stage", rename_all = "snake_case")]
pub enum AutofocusStage {
    /// Survey finished, original focuser position restored.
    Calibrated {},
    /// A calibration restored the original equipment settings.
    Measured {
        steps: i32,
        scatter: f64,
    },
    Switching {
        filter: String,
    },
    /// Measuring the stars where the focuser is.
    Starting {},
    /// Measuring the curve; now at, or on the way to, `position`.
    Measuring {
        position: i32,
    },
    /// Looking whether the stars are small at the curve's lowest point.
    Checking {
        position: i32,
    },
    /// Going back to where it started.
    Returning {
        reason: String,
    },
    /// Reacquiring the guide star after an off-axis focus sweep.
    SettlingGuide {},
    /// Done: the focuser is at best focus.
    Focused {
        position: i32,
        hfr: f64,
    },
    /// No best focus was found. `position` is where the focuser is now:
    /// back where it started, unless `reason` says otherwise.
    Failed {
        reason: String,
        position: Option<i32>,
    },
    /// Someone cancelled it, so the focuser was sent back.
    Cancelled {
        position: Option<i32>,
    },
    /// Someone stopped the equipment. The focuser was left where it was.
    Stopped {
        position: Option<i32>,
    },
}

impl AutofocusStage {
    pub fn ended(&self) -> bool {
        matches!(
            self,
            Self::Focused { .. }
                | Self::Calibrated { .. }
                | Self::Measured { .. }
                | Self::Failed { .. }
                | Self::Cancelled { .. }
                | Self::Stopped { .. }
        )
    }
}

/// One position an autofocus run measured.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct FocusPoint {
    /// As the focuser reported it.
    pub position: i32,
    /// None if there were too few stars to tell, or none were measured.
    pub hfr: Option<FrameHfr>,
    /// Why there is no `hfr`.
    pub problem: Option<String>,
    /// Why the curve does not use the point.
    pub left_out: Option<LeftOut>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum LeftOut {
    /// It does not fit any curve through the others.
    Outlier,
    /// It is too far from best focus to help.
    Far,
}

/// Star size against focuser position, fitted to a run's points.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct FocusCurve {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub advice: Option<FocusAdvice>,
    /// Best focus, where the curve is lowest, and its half-flux radius.
    pub position: f64,
    pub hfr: f64,
    /// One standard deviation of `position`, in steps. None if the points
    /// do not say.
    pub position_error: Option<f64>,
    /// How much of the points' variation the curve explains, 1 at best.
    pub r_squared: f64,
    /// How far best focus moves when one point is left out: the standard
    /// deviation, in steps. None with fewer than 5 points.
    pub stability: Option<f64>,
    /// The curve itself, as (position, half-flux radius) along the points.
    pub line: Vec<(f64, f64)>,
}

/// An observation from a specific, site-bound table of moving positions.
/// The server verifies the sample, then looks up the time of each use.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct Motion {
    /// SHA-256 of the exact response in the local ephemerides folder.
    pub table: String,
    pub source: String,
    pub sampled_at_ms: u64,
    pub valid_from_ms: u64,
    pub valid_until_ms: u64,
}

/// Something in the sky, found by its name.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct Target {
    /// Present for a moving body. Keep the coordinates and name with it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub motion: Option<Motion>,
    /// The name that matched, as the catalog writes it.
    pub name: String,
    /// Another name it goes by.
    pub also: Option<String>,
    /// What it is, for people.
    pub kind: String,
    /// In J2000.
    pub ra_hours: f64,
    pub dec_degrees: f64,
    pub magnitude: Option<f64>,
    /// How far across it is, the long way.
    pub size_arcmin: Option<f64>,
}

/// Where a camera is to point, and how to get there.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub struct CenterOn {
    /// Present for a moving body. Keep the coordinates and name with it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub motion: Option<Motion>,
    /// Desired sky position angle from a plate solution.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub angle: Option<SkyAngle>,
    /// What is there, for people.
    #[serde(default)]
    pub name: Option<String>,
    /// In J2000, as catalogs give it, unlike a mount's coordinates.
    pub ra_hours: f64,
    pub dec_degrees: f64,
    /// The exposure of the frames to solve. They are not saved.
    pub seconds: f64,
    /// The filter to take them through, by its name. None leaves whichever
    /// is there.
    #[serde(default)]
    pub filter: Option<String>,
    /// How far off the frame's centre may end up. An arcminute, if not
    /// given.
    #[serde(default = "arcminute")]
    pub tolerance_arcsec: f64,
}

fn arcminute() -> f64 {
    60.0
}

/// A request to have a camera's mount centre a target in its frames.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub struct CenteringRequest {
    pub camera: DeviceId,
    pub on: CenterOn,
}

/// A centring, as far as it has come. Once it has ended, this is its
/// report.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct Centering {
    pub request: CenteringRequest,
    pub mount: DeviceId,
    /// In milliseconds since the Unix epoch. No two share it.
    pub started_at_ms: u64,
    pub stage: CenteringStage,
    /// The frames taken so far, in order.
    pub looks: Vec<CenteringLook>,
}

/// One frame that was taken to see where the camera points.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct CenteringLook {
    pub seconds: f64,
    pub result: CenteringResult,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(tag = "result", rename_all = "snake_case")]
pub enum CenteringResult {
    /// How far the frame's centre was from the target.
    Solved {
        off_arcsec: f64,
        solution: PlateSolution,
    },
    Unsolved {
        reason: String,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(tag = "stage", rename_all = "snake_case")]
pub enum CenteringStage {
    /// Measured PA and required change, in degrees.
    Rotating {
        measured: f64,
        by: f64,
        manual: bool,
    },
    /// Slewing, or waiting for the mount to settle.
    Slewing {},
    /// Taking a frame and solving it.
    Looking {},
    /// Done: the target is this far from the frame's centre.
    Centered { off_arcsec: f64 },
    /// It was not centred. The mount was left where it was.
    Failed { reason: String },
    /// Someone cancelled it. The mount stays where it was then.
    Cancelled {},
    /// Someone stopped the equipment.
    Stopped {},
}

impl CenteringStage {
    pub fn ended(&self) -> bool {
        !matches!(
            self,
            Self::Slewing {} | Self::Looking {} | Self::Rotating { .. }
        )
    }
}

/// What to do with a suspect calibration before starting the next light.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum CalibrationPolicy {
    /// Use the result and show the problem. A failed measurement still stops guiding.
    #[default]
    Warn,
    /// Discard the suspect result for this session and measure once. Hold on a second problem.
    Recalibrate,
    /// Require an operator to check the rig before continuing.
    Hold,
}

/// Predictive periodic error correction for right ascension.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub struct PecSettings {
    /// Leave blank to learn the worm period from guide measurements.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub worm_seconds: Option<f64>,
}

/// How a camera guides its mount. What is not here is as PHD2 has it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub struct GuideSettings {
    /// Use the usual hysteresis algorithm unless Predictive PEC was requested.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub predictive_pec: Option<PecSettings>,
    /// Defaults to Warn for old runs and clients.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub poor_calibration: Option<CalibrationPolicy>,
    /// The guide camera shares the main focuser through an off-axis guider.
    #[serde(default)]
    pub off_axis: bool,
    /// The guide camera. The mount is the one it looks through.
    pub camera: DeviceId,
    /// How long each of its exposures is.
    pub seconds: f64,
    /// Arcseconds for each of its pixels. The calibration's steps and the
    /// smallest correction follow from it. None takes PHD2's defaults.
    #[serde(default)]
    pub scale_arcsec: Option<f64>,
    /// It has settled once the star was this close, in pixels, 1.5 if not
    /// given,
    #[serde(default = "settle_pixels")]
    pub settle_pixels: f64,
    /// for this long, 10 seconds if not given.
    #[serde(default = "settle_seconds")]
    pub settle_seconds: u32,
    /// How long it has for that. A minute, if not given. It guides on if it
    /// has not settled by then.
    #[serde(default = "settle_within_seconds")]
    pub settle_within_seconds: u32,
}

fn settle_pixels() -> f64 {
    1.5
}

fn settle_seconds() -> u32 {
    10
}

fn settle_within_seconds() -> u32 {
    60
}

impl GuideSettings {
    /// The usual settings, for a camera and an exposure.
    pub fn new(camera: DeviceId, seconds: f64) -> Self {
        Self {
            camera,
            seconds,
            poor_calibration: None,
            predictive_pec: None,
            off_axis: false,
            scale_arcsec: None,
            settle_pixels: settle_pixels(),
            settle_seconds: settle_seconds(),
            settle_within_seconds: settle_within_seconds(),
        }
    }
}

/// A request to guide.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub struct GuideRequest {
    pub settings: GuideSettings,
    /// Calibrate again, even if the last calibration still holds.
    #[serde(default)]
    pub recalibrate: bool,
}

/// Signed sky rates and the most recent camera projection from Tomoshibi.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct GuideMotion {
    pub table: String,
    pub body: String,
    pub at_ms: u64,
    pub until_ms: u64,
    /// dRA/dt times cos(Dec), positive towards the east.
    pub east_arcsec_hour: f64,
    pub north_arcsec_hour: f64,
    /// Guide lock speed in sensor pixels per hour. Absent until active.
    pub camera_px_hour: Option<[f64; 2]>,
}

/// Guiding, as it stands.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct Guiding {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub motion: Option<GuideMotion>,
    /// A commissioning run measures drift instead of issuing corrections.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub assistant: Option<Box<GuideAssistant>>,
    /// A single new measurement was requested because of this problem.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub retry_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub correction: Option<GuideCorrection>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub lost_since_ms: Option<u64>,
    pub request: GuideRequest,
    pub mount: DeviceId,
    /// In milliseconds since the Unix epoch. No two share it.
    pub started_at_ms: u64,
    pub stage: GuideStage,
    /// The calibration in use, once there is one.
    pub calibration: Option<GuideCalibration>,
    /// How well it guided over `steps`.
    pub rms: Option<GuideRms>,
    /// The last thing that went wrong without ending it.
    pub warning: Option<String>,
    /// The newest corrections, at most [`GUIDE_STEPS`], the oldest first.
    #[serde(default)]
    pub steps: Vec<GuideStep>,
}

/// How many of its last steps guiding keeps.
pub const GUIDE_STEPS: usize = 120;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(tag = "stage", rename_all = "snake_case")]
pub enum GuideStage {
    /// Looking for a star.
    Starting {},
    /// Moving the mount in small steps, to see which way the star goes.
    Calibrating {
        direction: GuideDirection,
        step: u32,
    },
    /// Guiding, but not settled yet: it has just begun, or was dithered.
    Settling {},
    Guiding {},
    /// An off-axis guider is held for the entire focus sweep.
    Focusing {},
    /// The star is gone. It goes on looking for it.
    StarLost {},
    /// Tracking one star without corrections.
    Measuring {},
    /// Testing Dec travel.
    Backlash {},
    /// A calibration check needs attention before any lights can start.
    Held {
        reason: String,
    },
    /// Someone ended it.
    Ended {},
    /// Someone stopped the equipment.
    Stopped {},
    /// It ended by itself.
    Failed {
        reason: String,
    },
}

impl GuideStage {
    pub fn ended(&self) -> bool {
        matches!(
            self,
            Self::Ended {} | Self::Stopped {} | Self::Held { .. } | Self::Failed { .. }
        )
    }
}

/// The star chosen while looping is provisional. Only a guiding step
/// provides the guider's actual lock on that frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum StarSource {
    Candidate,
    Calibrating,
    Locked,
    Lost,
    Waiting,
    Paused,
    Last,
}

/// Centroid coordinates and HFD refer to delivered frame pixels. The
/// brightness profile crosses the centroid along the nearest sensor row.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct GuideStar {
    pub x: f64,
    pub y: f64,
    pub snr: f64,
    pub hfd: f64,
    pub mass: f64,
    pub peak: u16,
    pub saturated: bool,
    /// A stretched PNG cutout in base64.
    pub crop: String,
    /// Origin of the crop and profile in raw pixels.
    pub left: u32,
    pub top: u32,
    pub profile: Vec<u16>,
}

/// A coherent view even when the next exposure completes during delivery.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct GuideView {
    pub camera: DeviceId,
    pub frame: FrameSummary,
    /// A stretched JPEG overview in base64.
    pub image: String,
    pub source: StarSource,
    pub star: Option<GuideStar>,
}

/// How a mount's guide pulses move the star on the guide camera.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct GuideCalibration {
    /// Pulses used to measure each axis. Old journal records lack these counts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub ra_steps: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub dec_steps: Option<u32>,
    /// Deviation from perpendicular in degrees.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub axis_error: Option<f64>,
    /// Side of the pier at measurement, before any transform for a flip.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub pier_side: Option<PierSide>,
    /// When it was made, in milliseconds since the Unix epoch. One from an
    /// earlier night is used again while it holds.
    pub made_at_ms: u64,
    /// Which way an east and a north pulse move the star across the frame,
    /// in degrees from right towards the last row.
    pub ra_degrees: f64,
    pub dec_degrees: f64,
    /// How fast a pulse moves the star, in pixels a second. Right ascension
    /// slows down towards the pole. None if declination does not guide.
    pub ra_rate: f64,
    pub dec_rate: Option<f64>,
    /// The declination it was made at, in degrees.
    pub declination: Option<f64>,
    /// Why it may be poor.
    pub problem: Option<String>,
}

/// One guide frame, and what was done about it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct GuideStep {
    /// The effective worm period, once supplied or estimated. Never the auto seed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub pec_period_seconds: Option<f64>,
    /// Counts the guide frames.
    pub frame: u32,
    pub at_ms: u64,
    /// How far the star was from its place along each axis, in pixels. East
    /// and north are positive: the way such a pulse moves it.
    pub ra: f64,
    pub dec: f64,
    /// The pulses sent, in milliseconds. East and north are positive, so
    /// they have the other sign than what they correct.
    pub ra_pulse_ms: i32,
    pub dec_pulse_ms: i32,
    pub snr: f64,
    /// The star's half-flux diameter, in pixels.
    pub hfd: f64,
    /// It was not settled, so the step does not count in the RMS.
    pub settling: bool,
}

/// The root mean square of how far the star was from its place, in pixels.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct GuideRms {
    pub ra: f64,
    pub dec: f64,
    pub total: f64,
    /// Over how many steps.
    pub steps: u32,
}

impl GuideRms {
    /// Of the steps that were settled.
    pub fn of(steps: &[GuideStep]) -> Option<Self> {
        let settled: Vec<_> = steps.iter().filter(|s| !s.settling).collect();
        let count = u32::try_from(settled.len()).ok().filter(|&n| n > 0)?;
        let mean = |square: fn(&GuideStep) -> f64| {
            settled.iter().map(|s| square(s)).sum::<f64>() / f64::from(count)
        };
        let (ra, dec) = (mean(|s| s.ra * s.ra), mean(|s| s.dec * s.dec));
        Some(Self {
            ra: ra.sqrt(),
            dec: dec.sqrt(),
            total: (ra + dec).sqrt(),
            steps: count,
        })
    }
}

/// How an exposure run guides.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub struct RunGuiding {
    pub settings: GuideSettings,
    /// Follow the run's verified Horizons field by shifting the guide
    /// star lock. Only available for a local run with a guide scale.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
    pub follow_target: bool,
    /// The run's response to a sustained loss during a light.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub loss: Option<GuideLoss>,
    /// None never dithers.
    #[serde(default)]
    pub dither: Option<Dither>,
}

/// How long a star may be absent and how often to try to recover
/// before pausing for the operator. The default keeps the exposure.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub struct GuideLoss {
    pub after_seconds: f64,
    pub interrupt: bool,
    pub retries: u32,
}

impl Default for GuideLoss {
    fn default() -> Self {
        Self {
            after_seconds: 30.,
            interrupt: false,
            retries: 2,
        }
    }
}

/// Moving the guide star a little between frames.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub struct Dither {
    /// After every so many lights.
    pub every: u32,
    /// At most this far along each axis, in the guide camera's pixels.
    pub pixels: f64,
}

/// Timed mount offsets for a camera without a guider. Offsets are relative
/// to one origin per pointing. The longest move is twice the radius.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub struct MountDither {
    /// Saved lights per dither.
    pub every: u32,
    /// Maximum signed offset on either axis in guide pulse milliseconds.
    pub radius_ms: u32,
    /// Open-loop wait after the last pulse.
    pub settle_seconds: f64,
    /// Leave Dec alone, for mounts with significant backlash.
    #[serde(default)]
    pub ra_only: bool,
}

/// Reusable exposure settings. A sequence never includes progress or
/// pending actions. Names are unique across the rig.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub struct SavedSequence {
    pub name: String,
    pub request: ExposureRequest,
}

/// A frame must fit before all selected limits.
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(default, deny_unknown_fields)]
pub struct RunLimits {
    /// An absolute time in Unix milliseconds.
    pub stop_at_ms: Option<u64>,
    /// Target altitude above the horizon, in degrees.
    pub min_altitude_degrees: Option<f64>,
    /// Stop at nautical dawn, with the Sun 12 degrees below the horizon.
    pub dawn: bool,
}

/// Earliest cutoff for the original night, also used after a restart.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct RunDeadline {
    pub at_ms: u64,
    pub reason: String,
}

/// Repeated unsaved test frames on an idle or paused camera.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub struct LoopRequest {
    pub camera: DeviceId,
    pub seconds: f64,
    #[serde(default)]
    pub image_type: ImageType,
}

/// A live preview session. It is never restored on daemon restart.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct CameraLoop {
    pub request: LoopRequest,
    pub started_at_ms: u64,
    pub frames: u64,
    pub stage: LoopStage,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(tag = "stage", rename_all = "snake_case")]
pub enum LoopStage {
    Running {},
    Finishing {},
    Stopped {},
    Failed { reason: String },
}

impl LoopStage {
    pub fn active(&self) -> bool {
        matches!(self, Self::Running {} | Self::Finishing {})
    }
}

/// How a run uses each device. Claims are taken by individual operations.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum RunUse {
    Expose,
    /// Wait for other operations on the light path to finish.
    Path,
    Filter,
    Center,
    Flip,
    Guide,
    /// Reserve the mount's pulse output and the cameras that share it.
    Dither,
    /// The guider only sends corrections to the mount.
    Pulse,
    Focus,
    Flat,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct RunClaim {
    pub device: DeviceId,
    pub class: DeviceClass,
    pub uses: Vec<RunUse>,
    pub connected: bool,
    pub busy: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub held_by: Option<String>,
}

/// A read-only check of a proposed run at one instant. Starting repeats
/// the checks. Time estimates exclude setup, trials, retries and readout.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct RunCheck {
    pub checked_at_ms: u64,
    pub request: ExposureRequest,
    pub frames: u64,
    pub min_seconds: f64,
    pub max_seconds: f64,
    pub claims: Vec<RunClaim>,
    pub blockers: Vec<String>,
    pub warnings: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub deadline: Option<RunDeadline>,
    /// Omitted for work that needs no sky.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub safety: Option<SafetyVerdict>,
}

/// A list of frames for the daemon to take by itself.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub struct ExposureRequest {
    /// Mutually exclusive with a guide camera.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub mount_dither: Option<MountDither>,
    /// Pause and park on sustained loss of stars, guiding or plate solutions.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
    pub cloud_guard: bool,
    pub camera: DeviceId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub cooling: Option<RunCooling>,
    /// Taken in this order.
    pub steps: Vec<ExposureStep>,
    /// How often to go through the steps. Once, if not given.
    #[serde(default = "one")]
    pub rounds: u32,
    /// Centred before the first light, whenever the run is resumed, and
    /// when the mount was sent elsewhere between two frames. None leaves
    /// the mount where it is.
    #[serde(default)]
    pub center_on: Option<CenterOn>,
    /// Guides from before the first light until the run pauses or ends.
    /// None leaves guiding as it is.
    #[serde(default)]
    pub guide: Option<RunGuiding>,
    /// Flips the mount once the target has crossed the meridian. Needs
    /// `center_on`. None lets the mount track on, as far as it does.
    #[serde(default)]
    pub flip: Option<MeridianFlip>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub limits: Option<RunLimits>,
}

/// How a run takes its target past the meridian, where a German equatorial
/// mount has to change to the other side of its pier. All of it is in
/// minutes by which the target is past the meridian; before it is negative.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub struct MeridianFlip {
    /// When to flip. 5, if not given. A mount sent to a target nearer the
    /// meridian may stay on the side it is on.
    #[serde(default = "five")]
    pub at_minutes: f64,
    /// How far the mount may track without a flip. No light is begun that
    /// would last longer, and tracking stops there until the flip. The same
    /// as `at_minutes`, if not given.
    #[serde(default)]
    pub track_until_minutes: Option<f64>,
    /// Use the camera's saved AF sweep after a side change.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
    pub refocus: bool,
    /// Park after a failed attempt, if the mount's position is known.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
    pub park_on_failure: bool,
}

fn five() -> f64 {
    5.0
}

impl MeridianFlip {
    pub fn track_until(&self) -> f64 {
        self.track_until_minutes.unwrap_or(self.at_minutes)
    }
}

/// Frames of one kind in a run. All of them are saved.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub struct ExposureStep {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub auto_flat: Option<AutoFlat>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub settings: Option<ExposureSettings>,
    /// The filter, by its name. None leaves whichever is there.
    #[serde(default)]
    pub filter: Option<String>,
    pub seconds: f64,
    /// A light, if not given.
    #[serde(default)]
    pub image_type: ImageType,
    /// How many frames in each round.
    pub count: u32,
}

fn one() -> u32 {
    1
}

impl ExposureRequest {
    /// How many frames it has in all.
    pub fn frames(&self) -> u64 {
        let round: u64 = self.steps.iter().map(|s| u64::from(s.count)).sum();
        round.saturating_mul(u64::from(self.rounds))
    }
}

/// One operation to insert before a light. A flip waits for its
/// configured time and a dither uses the run's guide scale.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum RunAction {
    Recenter,
    Dither,
    Flip,
}

/// Whether automatic work is held for manual operations.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct AutomationState {
    pub hold: Option<AutomationHold>,
}

/// A rig-wide pause for manual work. Release leaves each run paused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct AutomationHold {
    pub since_ms: u64,
    /// Interrupt scheduled exposures that have not yet finished.
    pub interrupt: bool,
}

/// An exposure run, as far as it has come. A queued `focus_next` runs
/// once before the next light, after selecting its filter.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct ExposureRun {
    /// Once tracking was required, losing the daemon cannot relax it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
    pub requires_tracking: bool,
    /// Temporary limits on supporting work. Never restored after a restart.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(feature = "ts", ts(as = "Option<Vec<crate::PolicyHold>>", optional))]
    pub policy_holds: Vec<crate::PolicyHold>,
    /// Return to manual control after the next saved frame.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
    pub single: bool,
    /// Saved lights since settling the last dither, across pauses.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub lights_since_dither: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub cloud: Option<Box<crate::CloudHold>>,
    pub request: ExposureRequest,
    /// In milliseconds since the Unix epoch.
    pub started_at_ms: u64,
    /// How many frames of each step are on the disk, over all rounds.
    pub taken: Vec<u32>,
    pub stage: ExposureStage,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub focus_next: Option<AutofocusRequest>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub action_next: Option<RunAction>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub deadline: Option<RunDeadline>,
}

impl ExposureRun {
    /// The step the next frame is of. None once all are taken.
    pub fn next_step(&self) -> Option<usize> {
        let taken: u64 = self.taken.iter().map(|&n| u64::from(n)).sum();
        if taken >= self.request.frames() {
            return None;
        }
        let round = self.request.frames() / u64::from(self.request.rounds);
        let mut left = taken % round;
        self.request.steps.iter().position(|step| {
            let here = left < u64::from(step.count);
            left = left.saturating_sub(u64::from(step.count));
            here
        })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(tag = "stage", rename_all = "snake_case")]
pub enum ExposureStage {
    FindingFlat {
        attempt: u32,
        seconds: f64,
        previous_adu: Option<u16>,
    },
    Cooling {
        until_ms: u64,
    },
    /// Moving the mount or waiting for it to settle.
    Dithering {},
    /// Taking frames, or waiting for whoever is using the equipment.
    Running {},
    /// Someone paused it. The frame under way is finished first.
    Pausing {},
    /// Someone ended it. The frame under way is finished first.
    Ending {},
    /// A frame failed. It is tried again at `at_ms`, in milliseconds since
    /// the Unix epoch.
    Retrying {
        reason: String,
        at_ms: u64,
    },
    /// The next light would last too long before the meridian flip. The
    /// mount is to flip at `at_ms`, in milliseconds since the Unix epoch.
    AwaitingFlip {
        at_ms: u64,
    },
    /// Taking nothing until someone resumes it. `reason` is None if
    /// someone paused it.
    Paused {
        reason: Option<String>,
    },
    /// The next frame would cross the observing limit.
    Limited {
        reason: String,
    },
    /// Every frame is taken.
    Done {},
    /// Someone ended it before that.
    Ended {},
}

impl ExposureStage {
    pub fn ended(&self) -> bool {
        matches!(self, Self::Done {} | Self::Ended {} | Self::Limited { .. })
    }
}

/// What the event stream carries. Each event has the rig's version, which
/// rises by one with every event; a client that reconnects names the last
/// version it saw and gets what it missed, or a fresh snapshot.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct RigEvent {
    pub version: u64,
    #[serde(flatten)]
    pub kind: EventKind,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum EventKind {
    /// The rig as it stands. Sent first, and again whenever the
    /// client fell too far behind to be sent what it missed.
    Snapshot {
        devices: Vec<DeviceSummary>,
        /// The autofocus run under way, or the last one.
        autofocus: Option<Box<AutofocusRun>>,
        /// When autofocus starts by itself.
        triggers: Vec<AutofocusTriggers>,
        #[serde(default)]
        offsets: Vec<FilterOffsets>,
        /// The centring under way, or the last one.
        centering: Option<Box<Centering>>,
        #[serde(default)]
        polar: Option<Box<PolarAlignment>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        survey: Option<Box<PointingSurvey>>,
        /// Each camera's exposure run: the one under way, or the last one.
        exposure_runs: Vec<ExposureRun>,
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(optional))]
        automation_hold: Option<AutomationHold>,
        /// The current startup decision, without an operator token.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        recovery: Option<Box<RecoveryReport>>,
        /// Manual actions, outstanding reviews and work in progress on reconnect.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        routines: Option<Box<RoutineState>>,
        #[serde(default)]
        camera_loops: Vec<CameraLoop>,
        #[serde(default)]
        guide_darks: Box<GuideDarks>,
        /// The guiding under way, or the last one.
        guiding: Option<Box<Guiding>>,
        /// What PSF Guard is to the rig, and what it plans.
        director: Box<DirectorState>,
        /// What watches the weather and the roof, and what it says.
        safety: Box<SafetyState>,
        sequences: Vec<SavedSequence>,
        site_configured: bool,
    },
    /// The startup check changed or the heartbeat failed.
    Recovery {
        report: Box<RecoveryReport>,
    },
    /// The barrier to new automatic work changed.
    Automation {
        hold: Option<AutomationHold>,
    },
    /// One device changed: its connection, its state, or its motion block.
    Device {
        device: Box<DeviceSummary>,
    },
    /// An entry was added to the journal.
    Journal {
        entry: JournalEntry,
    },
    /// An autofocus run came further, or ended.
    Autofocus {
        run: Box<AutofocusRun>,
    },
    /// Someone changed when autofocus starts by itself.
    AutofocusTriggers {
        triggers: Vec<AutofocusTriggers>,
    },
    /// A centring came further, or ended.
    Centering {
        centering: Box<Centering>,
    },
    PolarAlignment {
        polar: Box<PolarAlignment>,
    },
    PointingSurvey {
        survey: Box<PointingSurvey>,
    },
    /// One camera's preview loop changed.
    CameraLoop {
        preview: CameraLoop,
    },
    GuideDarks {
        library: Box<GuideDarks>,
    },
    /// An exposure run came further, paused, went on or ended.
    ExposureRun {
        run: Box<ExposureRun>,
    },
    /// The current library after saving or deleting a sequence.
    Sequences {
        sequences: Vec<SavedSequence>,
    },
    /// Guiding came to another stage, or ended.
    Guiding {
        guiding: Box<Guiding>,
    },
    /// The tie to PSF Guard or its plan changed.
    Director {
        director: Box<DirectorState>,
    },
    /// What watches the weather or the roof said something.
    Safety {
        safety: Box<SafetyState>,
    },
    /// Guiding took another step, to go after the ones it has.
    GuideStep {
        step: GuideStep,
        rms: Option<GuideRms>,
    },
}

/// The daemon's health.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct Health {
    pub version: String,
    pub uptime_seconds: u64,
    pub devices: usize,
}

/// A compact, read-only status for desktop indicators. Counts include
/// both local camera runs and a running Guard plan. No target, paths,
/// operator, controller details or review tokens leave the rig here.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct Activity {
    pub active: u32,
    pub waiting: u32,
    pub pausing: u32,
    pub paused: u32,
    pub finishing: u32,
    pub equipment_busy: bool,
    pub safety_hold: bool,
    pub recovery: Option<RecoveryPhase>,
    pub checkpoint_at_ms: Option<u64>,
    pub interrupted_at_ms: Option<u64>,
    pub storage_fault: bool,
    pub check_copy: bool,
}

/// What an account may do. Each role may do what the ones before it may.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum Role {
    /// Watch the rig.
    View,
    /// Command its equipment.
    Operate,
    /// Change its equipment.
    Configure,
}

/// The signed-in account's own browsers. `id` is independent of the cookie.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct SignedInDevice {
    pub id: String,
    pub client: String,
    pub current: bool,
    pub started_at_ms: u64,
    pub ends_at_ms: u64,
}

/// Who a client is to the daemon.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct Session {
    /// Signed in at PSF Guard. Local sign-in and pairing stay on the rig.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub live: Option<bool>,
    /// Whether the daemon has accounts. Without any, it trusts its own
    /// computer.
    pub accounts: bool,
    /// The account's name, once signed in.
    pub name: Option<String>,
    /// None until signed in.
    pub role: Option<Role>,
}

/// A request to sign in, with a password or with a [`PairingCode`].
#[derive(Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(untagged)]
pub enum SignIn {
    Password { name: String, password: String },
    Code { code: String },
}

/// Signs one other device in to the account that asked for it, once.
#[derive(Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct PairingCode {
    pub code: String,
    /// How long it holds.
    pub seconds: u64,
    /// Where another device reaches the daemon, such as
    /// `http://192.168.1.20:7340/`. None if it serves this computer only.
    pub address: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_device_reads_as_the_console_expects() {
        let summary = DeviceSummary {
            network: None,
            id: DeviceId::new("mount"),
            class: DeviceClass::Mount,
            name: "Simulated iOptron".into(),
            backend: Backend::Regain,
            connection: Connection::Faulted {
                reason: "no reply".into(),
            },
            running: None,
            home: None,
            position_check: None,
            running_since_ms: None,
            held_by: None,
            reservation: None,
            state: Some(DeviceState::Mount(MountState {
                model: None,
                ra_hours: 5.5,
                dec_degrees: -5.0,
                position_state: PositionState::Assumed,
                pier_side: Some(PierSide::West),
                tracking: true,
                slewing: false,
                parked: false,
                at_home: false,
                homing: Homing::Search,
                controls: None,
                can_set_home: true,
                can_guide: true,
                guide_rate: Some(0.5),
                sidereal_zero_ms: None,
                fault: None,
            })),
            age_ms: Some(120),
            looks_through: Vec::new(),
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
        let c: DeviceCommand =
            serde_json::from_value(json!({"command": "move_focuser", "position": 1200})).unwrap();
        assert_eq!(c, DeviceCommand::MoveFocuser { position: 1200 });
        assert!(c.moves());
        assert!(DeviceCommand::SelectFilter { slot: 2 }.moves());
        assert!(DeviceCommand::FindHome {}.moves());
        // it changes what every later move is counted from
        assert!(DeviceCommand::SetHome {}.moves());
        assert!(!DeviceCommand::ConfirmPosition {}.moves());
    }

    #[test]
    fn a_run_from_an_older_journal_still_reads() {
        // from before runs saved their frames
        let run: AutofocusRun = serde_json::from_value(json!({
            "request": {"camera": "c", "seconds": 2.0, "step": 100, "side": 4},
            "focuser": "f",
            "started_at_ms": 1,
            "stage": {"stage": "focused", "position": 5, "hfr": 1.9},
            "start_position": 0,
            "start_hfr": null,
            "temperature_c": null,
            "filter": null,
            "points": [],
            "curve": null,
        }))
        .unwrap();
        assert_eq!((run.folder, run.not_saved), (None, None));
        assert!(run.request.save, "as a request that does not say");
        assert_eq!(run.reason, None);
    }

    #[test]
    fn a_run_goes_through_its_steps_round_by_round() {
        let step = |count| ExposureStep {
            auto_flat: None,
            settings: None,
            filter: None,
            seconds: 1.0,
            image_type: ImageType::Light,
            count,
        };
        let mut run = ExposureRun {
            requires_tracking: false,
            policy_holds: vec![],
            single: false,
            lights_since_dither: None,
            cloud: None,
            request: ExposureRequest {
                cloud_guard: false,
                mount_dither: None,
                camera: DeviceId::new("c"),
                steps: vec![step(2), step(1), step(3)],
                rounds: 2,
                center_on: None,
                guide: None,
                flip: None,
                limits: None,
                cooling: None,
            },
            started_at_ms: 0,
            taken: vec![0; 3],
            focus_next: None,
            action_next: None,
            deadline: None,
            stage: ExposureStage::Running {},
        };
        let mut order = Vec::new();
        while let Some(next) = run.next_step() {
            order.push(next);
            run.taken[next] += 1;
        }
        assert_eq!(order, [0, 0, 1, 2, 2, 2, 0, 0, 1, 2, 2, 2]);
        assert_eq!(run.taken, [4, 2, 6]);
        assert_eq!(run.request.frames(), 12);
    }

    #[test]
    fn a_target_says_what_it_leaves_out() {
        let parse = serde_json::from_value::<CenteringRequest>;
        let on = serde_json::json!({"ra_hours": 5.6, "dec_degrees": -5.4, "seconds": 3.0});
        let request = parse(serde_json::json!({"camera": "c", "on": on})).unwrap();
        assert_eq!(request.on.tolerance_arcsec, 60.0);
        assert_eq!((request.on.name, request.on.filter), (None, None));
        let mut misspelt = on.clone();
        misspelt["tolerance"] = 5.into();
        assert!(parse(serde_json::json!({"camera": "c", "on": misspelt})).is_err());
        // a run from before there were targets
        let run = serde_json::json!({"camera": "c", "steps": []});
        let run: ExposureRequest = serde_json::from_value(run).unwrap();
        assert_eq!((run.center_on, run.guide), (None, None));
    }

    #[test]
    fn guiding_says_what_it_leaves_out() {
        let request: GuideRequest = serde_json::from_value(json!({
            "settings": {"camera": "g", "seconds": 2.0}
        }))
        .unwrap();
        let usual = GuideSettings::new(DeviceId::new("g"), 2.0);
        assert_eq!((request.settings, request.recalibrate), (usual, false));
        let pulse: DeviceCommand = serde_json::from_value(
            json!({"command": "pulse_guide", "direction": "west", "milliseconds": 1500}),
        )
        .unwrap();
        assert!(pulse.routine() && !pulse.moves());
        assert_eq!(pulse.duration().as_millis(), 1500);
        assert!(!DeviceCommand::look(1.0).routine());
    }

    #[test]
    fn the_rms_leaves_out_what_had_not_settled() {
        let step = |ra, dec, settling| GuideStep {
            pec_period_seconds: None,
            frame: 1,
            at_ms: 0,
            ra,
            dec,
            ra_pulse_ms: 0,
            dec_pulse_ms: 0,
            snr: 20.0,
            hfd: 3.0,
            settling,
        };
        assert_eq!(GuideRms::of(&[step(9.0, 9.0, true)]), None);
        let steps = [
            step(9.0, 9.0, true),
            step(3.0, -4.0, false),
            step(-3.0, 4.0, false),
        ];
        let rms = GuideRms::of(&steps).unwrap();
        assert_eq!((rms.ra, rms.dec, rms.total, rms.steps), (3.0, 4.0, 5.0, 2));
    }

    #[test]
    fn focus_directions() {
        assert_eq!(
            FocusDirection::between(10, 20),
            Some(FocusDirection::Outward)
        );
        assert_eq!(
            FocusDirection::between(20, 10),
            Some(FocusDirection::Inward)
        );
        assert_eq!(FocusDirection::between(5, 5), None);
        assert_eq!(FocusDirection::Inward.sign(), -1);
    }

    #[test]
    fn events_carry_their_version_and_type() {
        let event = RigEvent {
            version: 42,
            kind: EventKind::Journal {
                entry: JournalEntry {
                    seq: 7,
                    at_ms: 1_000,
                    device: Some(DeviceId::new("focuser")),
                    record: JournalRecord::CommandFinished {
                        measurements: None,
                        issued: 6,
                        outcome: Outcome::Rejected {
                            reason: "past the end".into(),
                        },
                    },
                },
            },
        };
        let v = serde_json::to_value(&event).unwrap();
        assert_eq!(v["version"], 42);
        assert_eq!(v["type"], "journal");
        assert_eq!(v["entry"]["record"]["kind"], "command_finished");
        assert_eq!(v["entry"]["record"]["outcome"]["result"], "rejected");
        let back: RigEvent = serde_json::from_value(v).unwrap();
        assert_eq!(back, event);
    }
}
