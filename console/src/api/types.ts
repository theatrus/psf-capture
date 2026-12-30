// Generated from crates/capture-types. Do not edit; see
// crates/capture-types/tests/typescript.rs.

/**
 * A device's name within the rig, unique and stable across restarts.
 */
export type DeviceId = string;

export type DeviceClass = "camera" | "mount" | "focuser" | "filter_wheel" | "rotator" | "dome" | "safety_monitor" | "weather" | "switch" | "cover_calibrator";

/**
 * Which route reaches the device.
 */
export type Backend = "regain" | "ascom" | "alpaca" | "indi" | "simulator";

/**
 * Hardware that needs a network connection beyond this computer.
 * Omitted for local drivers, simulators and loopback servers.
 */
export type NetworkLink = "direct" | "bridge";

export type RigReport = { version: string, earth?: EarthReport, os: string, arch: string, at_ms: number, uptime_seconds: number, site_configured: boolean, safety: string, guard: string, uploads_waiting: number, devices: Array<DeviceReport>, sources: Array<SourceReport>, runs: Array<RunReport>, findings: Array<Finding>, };

export type EarthReport = { at_ms: number, quality: EarthQuality, sample: EarthSample | null, first_ms: number | null, last_ms: number | null, measured_ms: number | null, sha256: string | null, };

/**
 * No site coordinates or local paths. Dates are UTC, times Unix ms.
 */
export type EarthQuality = "measured" | "predicted" | "outside" | "missing" | "invalid";

export type EarthSample = { dut1_seconds: number, x_arcsec: number, y_arcsec: number, };

/**
 * Operator-supplied observing conditions. Never passed to a driver.
 */
export type Atmosphere = { pressure_hpa: number, temperature_c: number, humidity_percent: number, wavelength_nm: number, };

/**
 * An altitude check or a field at the configured site. Moving objects
 * carry the same local position receipt as a centering request.
 */
export type SightLine = { "source": "altitude", degrees: number, } | { "source": "target", on: CenterOn, };

export type RefractionRequest = { conditions: Atmosphere, field: SightLine, };

export type RefractionReport = { at_ms: number, geometric_degrees: number, observed_degrees: number, lift_arcsec: number, low: boolean, azimuth_degrees: number | null, orientation: EarthQuality | null, conditions: Atmosphere, };

export type DeviceReport = { id: DeviceId, class: DeviceClass, backend: Backend, network: NetworkLink | null, connection: string, age_ms: number | null, command: string | null, claimed: boolean, motion_blocked: boolean, frame: number | null, };

export type SourceReport = {
/**
 * One-based index in Safety, including disabled sources.
 */
source: number, kind: SafetyKind, enabled: boolean, network: NetworkLink | null, phase: SafetyPhase, permits: boolean, overridden: boolean, drill: boolean, };

export type RunReport = { plan: boolean, camera: DeviceId | null, stage: string, taken: number, total: number | null, focus_next: boolean, action_next: PlanAction | null, };

export type Finding = { severity: Severity, subject: string, action: string, };

export type Severity = "warning" | "blocked";

/**
 * Whether the daemon can talk to the device.
 */
export type Connection = { "state": "connecting" } | { "state": "connected" } | { "state": "faulted", reason: string, } | { "state": "lost", reason: string, };

/**
 * One device as the console lists it.
 */
export type DeviceSummary = { home?: HomeCheck, position_check?: PositionCheck, network?: NetworkLink, id: DeviceId, class: DeviceClass, name: string, backend: Backend, connection: Connection,
/**
 * The command the device is running now. Its state is not read
 * meanwhile. Another command waits for this one to end; an abort ends
 * it early. `running_since_ms` is the start time in milliseconds since
 * the Unix epoch.
 */
running: DeviceCommand | null,
/**
 * The operation that has the device to itself, such as Autofocus.
 * Every other command is refused until it ends. An abort ends it.
 */
held_by: string | null,
/**
 * An operator is waiting for or using this device for manual work.
 */
reservation?: DeviceReservation,
/**
 * The last state read, if any read has answered.
 */
state: DeviceState | null,
/**
 * How long ago `state` was read, in milliseconds. A state that stops
 * refreshing is stale, and a safety check counts it as unsafe.
 */
age_ms: number | null,
/**
 * For a camera, the devices it looks through: its mount, its focuser
 * and its filter wheel, as far as it has them.
 */
looks_through: Array<DeviceId>, running_since_ms?: number, };

export type ReserveDevice = { device: DeviceId,
/**
 * Includes the time spent waiting for the previous operation to finish.
 */
seconds: number, reason?: string, };

export type ReleaseDevice = { device: DeviceId,
/**
 * A delayed release cannot end a later reservation.
 */
id: string, };

export type DeviceReservation = { id: string, actor: CommandActor, since_ms: number, until_ms: number,
/**
 * Previously admitted work may finish. Wait for ready before intervening.
 */
ready: boolean, reason?: string, };

export type TimedStep = "slew_settle" | "center" | "filter_change" | "focus_move" | "focus_speed" | "rotate" | "readout" | "save" | "capture_overhead" | "dither" | "autofocus";

export type StepTime = { step: TimedStep,
/**
 * Milliseconds, except FocusSpeed which uses steps per second.
 */
value: number, };

export type Measurements = {
/**
 * First DeviceAdded entry for this equipment load.
 */
setup: number, readings: Array<StepTime>, };

export type TimingSample = { seq: number, issued: number | null, at_ms: number, value: number, };

export type StepSummary = { device: DeviceId, step: TimedStep, count: number, median: number,
/**
 * Median absolute deviation. A single observation has no spread estimate.
 */
mad: number | null, p90: number, samples: Array<TimingSample>, };

/**
 * Observed 90th percentiles with at least five independent timings.
 * Only populated fields are suitable for review as preparation estimates.
 */
export type ObservedTimes = { camera: DeviceId, filter_ms: number | null, center_ms: number | null, capture_overhead_ms: number | null, dither_ms: number | null, };

export type TimingReport = { current: number, setup: number, earlier: number | null, through_ms: number | null, truncated: boolean, times: Array<StepSummary>, step_times: Array<ObservedTimes>, };

export type DeviceState = { "class": "mount" } & MountState | { "class": "camera" } & CameraState | { "class": "focuser" } & FocuserState | { "class": "filter_wheel" } & FilterWheelState | { "class": "rotator" } & RotatorState | { "class": "cover_calibrator" } & PanelState | { "class": "switch" } & PowerState;

/**
 * The way a focuser moves: outward is toward higher positions.
 */
export type FocusDirection = "inward" | "outward";

export type FocuserState = {
/**
 * True when hardware or driver temperature compensation is active.
 * An absent value means Capture cannot tell.
 */
temperature_compensation?: boolean,
/**
 * Some focusers must finish a move before they accept another command.
 */
can_abort?: boolean, position: number, max_position: number, moving: boolean, temperature_c: number | null,
/**
 * The direction of the last move's final leg. None until a move has
 * finished since the daemon connected, or after a move failed: the
 * slack in the drive is then on an unknown side.
 */
last_direction: FocusDirection | null,
/**
 * The direction moves end in, so the slack is always on one side.
 * None if the rig has not chosen one.
 */
approach: FocusDirection | null,
/**
 * How many steps past its target a move the other way goes, before it
 * ends in the approach direction. 0 if the rig takes up no backlash.
 */
overshoot: number,
/**
 * The last move could not take up backlash, because the overshoot
 * would have passed the end of travel.
 */
uncompensated: boolean, };

export type FilterWheelState = {
/**
 * The filter names, by slot from 0.
 */
slots: Array<string>,
/**
 * The slot in the light path; None while moving or unknown.
 */
current: number | null, moving: boolean, };

/**
 * Evidence for the last Find Home on this mount. An unfinished
 * entry after a restart is never proof that the search succeeded.
 */
export type HomeCheck = { issued: number, started_at_ms: number, finished_at_ms: number | null, position: PositionState | null, reason: string | null, };

/**
 * The journal names a mount connection by the same fingerprint as home.
 * Open without a later release means the owner stopped unexpectedly.
 */
export type MountWatch = { "status": "open" } | { "status": "check", reason: PositionIssue, } | { "status": "released" };

/**
 * Why an assumed mount position needs an operator's attention.
 */
export type PositionIssue = "restarted" | "connection_lost" | "motion_uncertain" | "conflicting_readings";

/**
 * A fresh check belongs to the current connection. The three readings
 * must be collected again after a restart, even on the same mount.
 */
export type PositionCheck = { at_ms: number, reason: PositionIssue, readings: number, };

/**
 * What a mount does to find its home.
 */
export type Homing = "none" | "go_to" | "search";

/**
 * The controls a driver can perform. A missing set means the native
 * driver contract from earlier versions of the API.
 */
export type MountControls = { slew: boolean, track_before_slew: boolean, track: boolean, park: boolean, unpark: boolean, abort: boolean, };

/**
 * How far a mount's reported position can be trusted. regain's mount
 * worker keeps it; see regain's `docs/mounts.md`.
 */
export type PositionState = "known" | "assumed" | "unknown";

export type PierSide = "east" | "west";

export type MountState = { controls?: MountControls,
/**
 * What the mount says it is, with its firmware.
 */
model: string | null, ra_hours: number, dec_degrees: number, position_state: PositionState, pier_side: PierSide | null, tracking: boolean, slewing: boolean, parked: boolean, at_home: boolean, homing: Homing,
/**
 * Whether it can be told that it stands at home.
 */
can_set_home: boolean,
/**
 * Whether it takes guide pulses.
 */
can_guide: boolean,
/**
 * How fast a guide pulse moves it, as a fraction of the sidereal rate,
 * if it says.
 */
guide_rate: number | null,
/**
 * A moment at which its local sidereal time was 0 h, in milliseconds
 * since the Unix epoch. From it follows when it has a target on the
 * meridian. None if nobody knows where the mount stands.
 */
sidereal_zero_ms: number | null,
/**
 * A fault the mount latched, after which motion is refused until it is
 * connected again; or why the last home search failed, for a while.
 */
fault: string | null, };

/**
 * Require a recent sensor reading within tolerance before exposing.
 */
export type RunCooling = { target_c: number, tolerance_c: number, within_seconds: number, settle_seconds: number, };

export type WarmUp = {
/**
 * Raise the cooler setpoint toward this temperature before turning it off.
 */
to_c: number, seconds: number, };

export type CameraModes = {
/**
 * The first entry is the default.
 */
bins: Array<number>, readout_modes: Array<number>,
/**
 * None for full-frame-only cameras.
 */
region: RegionLimits | null, };

export type Region = { x: number, y: number, width: number, height: number, };

export type RegionLimits = {
/**
 * Minimum sensor area and origin alignment, in unbinned pixels.
 */
min_width: number, min_height: number, x_alignment: number, y_alignment: number,
/**
 * Size increments, in binned pixels.
 */
width_step: number, height_step: number, };

/**
 * Per-exposure overrides. A missing field uses the camera's usual value.
 */
export type ExposureSettings = { gain?: number, offset?: number, bin?: number, readout_mode?: number,
/**
 * In binned pixels, from the top left. Omit for the largest aligned frame.
 */
region?: Region, };

export type CameraState = {
/**
 * The driver reports an exposure or readout already in progress. While
 * a local command owns the camera, its running command takes precedence.
 */
busy?: boolean,
/**
 * Some shutters cannot interrupt a light. Older drivers can abort.
 */
can_abort?: boolean, modes: CameraModes,
/**
 * Time the sensor itself was read, independent of owner polls.
 */
temperature_at_ms?: number,
/**
 * What the camera says it is, with its serial.
 */
model: string | null, width: number, height: number,
/**
 * None if the camera has no such setting.
 */
gain: CameraSetting | null, offset: CameraSetting | null,
/**
 * The sensor's temperature. It is read every few seconds, but not
 * during an exposure.
 */
temperature_c: number | null,
/**
 * None if the camera has no cooler.
 */
cooler: Cooler | null,
/**
 * The newest frame, if one has been taken.
 */
last_frame: FrameSummary | null,
/**
 * The last frame whose measuring has ended. While its sequence is not
 * `last_frame`'s, the newest frame is still being measured. When
 * frames come faster than they can be measured, some are not.
 */
last_analysis: FrameAnalysis | null,
/**
 * How the last solve ended, in the same way. Only lights are solved.
 */
last_solve: FrameSolve | null, };

/**
 * A camera's gain or offset, in the maker's own units.
 */
export type CameraSetting = { value: number, min: number, max: number, };

export type Cooler = {
/**
 * What it cools to. None while it is off.
 */
target_c: number | null,
/**
 * How hard it works, of 100.
 */
power_percent: number | null,
/**
 * The targets it takes.
 */
min_c: number, max_c: number, };

/**
 * A frame a camera took.
 */
export type FrameSummary = {
/**
 * Connection used at save time, including after the camera is removed.
 */
backend?: Backend, flat?: FlatReading,
/**
 * Lamp readback during this flat, in device units. None for an external source.
 */
panel_brightness?: number,
/**
 * What the driver actually delivered, including gain and offset where known.
 */
settings?: ExposureSettings,
/**
 * Original command to retry while the camera still holds a failed local save.
 */
retry_save?: number,
/**
 * The saved exposure's journal command ID, unique across restarts.
 */
capture_id?: number,
/**
 * PSF Guard's receipt for a managed light. Independent of the journal ID.
 */
plan_capture_id?: string,
/**
 * Start and goal of the managed run. Unique exposure IDs still name its files.
 */
plan_series?: [number, string],
/**
 * Start of the local run and the one-based frame number across rounds.
 */
run_frame?: [number, number],
/**
 * RMS over the settled guide samples during this exposure, in arcseconds.
 */
guide_rms_arcsec?: number, bayer?: string, object?: string, filter?: string,
/**
 * The mount moved during this exposure. Guide pulses are excluded.
 */
mount_moved: boolean,
/**
 * Sustained guiding loss during a saved light.
 */
guide_lost: boolean,
/**
 * Counts frames from this camera since the daemon started.
 */
sequence: number,
/**
 * The frame's own size, which a driver may cut from the sensor's.
 * Star positions count its pixels from the top left.
 */
width: number, height: number, exposure_seconds: number,
/**
 * When the exposure started, in milliseconds since the Unix epoch.
 */
started_at_ms: number, image_type: ImageType,
/**
 * The file it was saved to, inside the image folder. None if it was
 * not to be saved, or could not be.
 */
file: string | null, };

/**
 * One saved frame and its own measurements, keyed by the exposure's
 * journal ID across daemon restarts.
 */
export type SavedCapture = { camera: DeviceId, frame: FrameSummary, analysis: FrameAnalysis | null, solve: FrameSolve | null,
/**
 * Original successful, size- and digest-matched Guard acknowledgement.
 */
uploaded_at_ms?: number, };

/**
 * No credentials or network addresses travel with the acknowledgement.
 */
export type UploadDestination = { coordinator: string, catalog: string, rig: string, profile: string, };

/**
 * A removal is attempted only after the intent has been committed.
 * The daemon never repeats the filesystem operation on startup.
 */
export type CopyAction = "removing" | "removed" | "kept" | "missing";

/**
 * A fresh disk check, independent of the live or saved preview.
 */
export type CaptureCheck = { id: number, camera: DeviceId,
/**
 * Only the backend on the original receipt. Older runs have none.
 */
backend: Backend | null, checked_at_ms: number, format: ImageFormat | null, receipt_bytes: number, receipt_sha256: string, result: FileCheck, };

/**
 * A transient, registered preview of saved lights through one filter.
 * Counts here are independent of acquisition progress and grading.
 */
export type StackPreview = {
/**
 * Latest saved exposure considered, including a possible rejection.
 */
id: number, camera: DeviceId, first_id: number, accepted: number, skipped: number, latest_accepted: boolean, exposure_seconds: number, filter: string | null,
/**
 * A stretched monochrome overview in base64.
 */
jpeg: string, };

export type FileCheck = { "status": "verified", image_type: ImageType, width: number, height: number, exposure_seconds: number, started_at_ms: number, plan_capture_id: string | null, } | { "status": "failed", reason: FileProblem, };

export type FileProblem = "missing" | "changed" | "unavailable" | "invalid" | "mismatch";

/**
 * How measuring a frame ended.
 */
export type FrameAnalysis = { "result": "done", sequence: number, stats: FrameStats, } | { "result": "failed", sequence: number, reason: string, };

/**
 * What was measured on a frame.
 */
export type FrameStats = {
/**
 * Older measurements used Standard.
 */
star_profile: StarProfile, mean_adu: number, max_adu: number,
/**
 * The sky's level and the noise of one pixel, away from the stars.
 */
background_adu: number, noise_adu: number,
/**
 * How many stars were found, by Seiza's port of Hocus Focus 4.
 */
star_count: number,
/**
 * How many of them are saturated.
 */
saturated_count: number,
/**
 * How large the stars are. None without a star.
 */
hfr: FrameHfr | null,
/**
 * Nine HFR regions from all usable detections. Absent on old journals.
 */
field?: FieldStats,
/**
 * The brightest stars, brightest first, at most a hundred.
 */
stars: Array<StarSummary>, };

/**
 * HFR across a single frame. This records differences in the image,
 * not the direction or magnitude of a mechanical adjustment.
 */
export type FieldStats = {
/**
 * Three rows of three regions, starting at the upper left.
 */
cells: Array<FieldCell>,
/**
 * Minimum stars per contributing cell for either comparison.
 */
minimum_stars: number,
/**
 * Worst minus best corner, relative to median cell HFR.
 */
spread_percent: number | null,
/**
 * Mean corner HFR relative to the centre, minus one, in percent.
 */
curvature_percent: number | null, };

export type FieldCell = { stars: number,
/**
 * Median HFR in native pixels. Empty regions have no radius.
 */
hfr: number | null, };

/**
 * The size of a frame's stars, as their half-flux radius in the frame's
 * own pixels. Saturated stars are left out while 3 others remain.
 */
export type FrameHfr = { median: number,
/**
 * How much it differs between stars: 1.483 × the median absolute
 * deviation, which is one standard deviation if they are normal.
 */
spread: number,
/**
 * How many stars it comes from.
 */
stars: number, };

/**
 * How solving a frame ended.
 */
export type FrameSolve = { "result": "solved", sequence: number, solution: PlateSolution, } | { "result": "failed", sequence: number, reason: string, };

/**
 * Where a frame points, from its stars.
 */
export type PlateSolution = {
/**
 * The frame's centre, in J2000, unlike a mount's coordinates.
 */
ra_hours: number, dec_degrees: number,
/**
 * Arcseconds for each pixel.
 */
scale_arcsec: number,
/**
 * Which way is up in the frame, from north through east, 0 to 360.
 */
rotation_degrees: number,
/**
 * The sky appears as in a mirror.
 */
mirrored: boolean, matched_stars: number, rms_arcsec: number,
/**
 * How far from here the camera's mount said it pointed, even if it had
 * lost its position. None if it has no mount, or the mount moved.
 */
mount_offset_arcsec: number | null, };

export type StarSummary = { x: number, y: number,
/**
 * The half-flux radius, in pixels.
 */
hfr: number, snr: number, saturated: boolean, };

/**
 * What a frame is of.
 */
export type ImageType = "light" | "focus" | "dark" | "flat" | "bias" | "guide";

/**
 * Which way a guide pulse moves the mount.
 */
export type GuideDirection = "north" | "south" | "east" | "west";

/**
 * A command for one device. The daemon runs it through the device's
 * owner, the only code that talks to the device.
 */
export type DeviceCommand = { "command": "power", id: number, name: string, enabled: boolean, revision: string, } | { "command": "cover", open: boolean, } | { "command": "lamp", brightness: number, } | { "command": "rotate", degrees: number, } | { "command": "slew", ra_hours: number, dec_degrees: number, } | { "command": "abort", } | { "command": "tracking", enabled: boolean, } | { "command": "park", } | { "command": "unpark", } | { "command": "find_home", } | { "command": "set_home", } | { "command": "confirm_position", } | { "command": "pulse_guide", direction: GuideDirection, milliseconds: number, } | { "command": "retry_save", issued: number, } | { "command": "expose", settings?: ExposureSettings, seconds: number,
/**
 * What the frame is of. A light, if not given.
 */
image_type: ImageType,
/**
 * Save the frame in the configured format. The exposure is not done until
 * the file is on the disk. Yes, if not given.
 */
save: boolean,
/**
 * What is in the picture, for the file's header.
 */
object?: string, } | { "command": "set_camera", gain: number | null, offset: number | null, } | { "command": "cool", target_c: number, } | { "command": "cooler_off", } | { "command": "move_focuser", position: number, } | { "command": "select_filter", slot: number, };

/**
 * How a device command ended: the six results.
 */
export type Outcome = { "result": "done" } | { "result": "rejected", reason: string, } | { "result": "failed", reason: string, } | { "result": "aborted", reason: string, } | { "result": "lost", reason: string, } | { "result": "uncertain", reason: string, };

/**
 * One entry of the journal, the record a restart reads.
 */
export type JournalEntry = {
/**
 * Counts entries in this journal, from 1, across restarts.
 */
seq: number,
/**
 * When it was written, in milliseconds since the Unix epoch.
 */
at_ms: number, device: DeviceId | null, record: JournalRecord, };

/**
 * How an action reached the rig. The origin is assigned by the daemon.
 */
export type CommandSource = "automatic" | "console" | "api" | "mcp" | "live";

export type CommandActor = { source: CommandSource, account: string | null,
/**
 * The token's display label, never its value, digest or ID.
 */
token_label: string | null, };

export type JournalRecord = { "kind": "recovery", decision: RecoveryDecision, } | { "kind": "device_reserved", reservation: DeviceReservation, } | { "kind": "device_ready", id: string, } | { "kind": "device_released", id: string, actor: CommandActor, expired: boolean, } | { "kind": "policy_paused", run: PolicyRun, hold: PolicyHold, } | { "kind": "policy_resumed", run: PolicyRun, policy: RunPolicy, expired: boolean, actor: CommandActor, } | { "kind": "cloud_changed", camera: DeviceId, run_started_at_ms: number, night: number, remaining_ms: number, hold: CloudHold | null, } | { "kind": "flat_trial", camera: DeviceId, filter: string | null, seconds: number, reading: FlatReading, } | { "kind": "mount_limit", reason: string, } | { "kind": "started", version: string, } | { "kind": "stopping", } | { "kind": "setup_changed", } | { "kind": "safety_changed", } | { "kind": "source_safe", source: string, } | { "kind": "source_unsafe", source: string, reason: string, response: SafetyResponse, } | { "kind": "safety_acted", action: SafetyAction,
/**
 * What did not work of it.
 */
problem: string | null, cause: SafetyCause,
/**
 * How long it took.
 */
seconds: number | null, } | { "kind": "safety_drilled", source: string, } | { "kind": "dome_follow", dome: string,
/**
 * Match the configured controller without disclosing its address.
 */
controller: string, phase: DomePhase, actor: CommandActor, problem: string | null, } | { "kind": "roof_opening", roof: string, actor: CommandActor, } | { "kind": "roof_checked", roof: string, problem: string | null, seconds: number, } | { "kind": "roof_closing", roof: string, } | { "kind": "safety_overridden", source: string, until_ms: number, } | { "kind": "safety_override_ended", source: string, } | { "kind": "director_paired", address: string, } | { "kind": "director_unpaired", } | { "kind": "nightly", detail: string, next_start_ms: number | null, } | { "kind": "plan_started", } | { "kind": "plan_paused", reason: string | null, } | { "kind": "plan_resumed", } | { "kind": "plan_action", action: PlanAction, detail: string, } | { "kind": "plan_ended", reason: string, taken: number, } | { "kind": "plan_frame", capture_id: string, goal_id: string, target: string, file: string, } | { "kind": "frame_uploaded", issued: number, capture_id: string, file: string, bytes: number, sha256: string, destination: UploadDestination, } | { "kind": "upload_retention", destination: UploadDestination, folder: string, keep_days: number | null, actor: CommandActor, } | { "kind": "local_copy", issued: number, folder: string, ticket: string, action: CopyAction, actor: CommandActor, } | { "kind": "upload_refused", file: string, reason: string, } | { "kind": "watchdog_stopped",
/**
 * What it was to end.
 */
motion: MountMotion,
/**
 * Why it could not. It goes on trying for an hour.
 */
problem: string | null, } | { "kind": "watchdog_closed",
/**
 * Why it could not. It goes on trying for an hour.
 */
problem: string | null, } | { "kind": "device_added", class: DeviceClass, name: string, backend: Backend, } | { "kind": "command_issued", command: DeviceCommand,
/**
 * Older journal entries have no attribution.
 */
actor?: CommandActor, } | { "kind": "manual_action", actor: CommandActor, method: string, route: string, } | { "kind": "command_finished", issued: number, outcome: Outcome, measurements?: Measurements, } | { "kind": "step_measured", measurements: Measurements, } | { "kind": "frame_saved", issued: number, frame?: FrameSummary,
/**
 * The file, inside the image folder.
 */
file: string, bytes: number,
/**
 * The file's SHA-256, in hex.
 */
sha256: string, } | { "kind": "guide_evidence", lost_at_ms: number, reason: string, } | { "kind": "frame_interrupted", issued: number, temporary: string, reason: string, } | { "kind": "connection_changed", connection: Connection, } | { "kind": "mount_watch", profile: string, watch: MountWatch, } | { "kind": "home_checked", profile: string, check: HomeCheck | null, } | { "kind": "position_state_changed", position_state: PositionState, } | { "kind": "autofocus_started", backlash?: BacklashReport, request: AutofocusRequest, focuser: DeviceId, position: number,
/**
 * Why it starts by itself. None if someone asked for it.
 */
reason: AutofocusReason | null, } | { "kind": "autofocus_finished", run: AutofocusRun, } | { "kind": "focus_files", change: FocusFileChange, } | { "kind": "focus_adjusted", camera: DeviceId, position: number, steps: number, temperature_c: number, initial: boolean, } | { "kind": "autofocus_triggers_set", triggers: Array<AutofocusTriggers>, } | { "kind": "autofocus_skipped", camera: DeviceId, reason: AutofocusReason, problem: string, } | { "kind": "polar_alignment", polar: PolarAlignment, } | { "kind": "pointing_survey", survey: PointingSurvey, } | { "kind": "centering_started", request: CenteringRequest, mount: DeviceId, } | { "kind": "centering_finished", centering: Centering, } | { "kind": "guiding_started", request: GuideRequest, mount: DeviceId, } | { "kind": "guiding_calibrated", camera: DeviceId, calibration: GuideCalibration, } | { "kind": "guiding_dithered", camera: DeviceId,
/**
 * How far, in the guide camera's pixels.
 */
pixels: number,
/**
 * How long it took to settle. None if it did not in the time it
 * had.
 */
settled_seconds: number | null, } | { "kind": "filter_offsets_set", profiles: Array<FilterOffsets>, } | { "kind": "focus_shifted", camera: DeviceId, filter: string, position: number, steps: number, } | { "kind": "camera_turned", by: number | null, } | { "kind": "flip_rehearsal", report: FlipReport, } | { "kind": "meridian_flipped", camera: DeviceId, mount: DeviceId,
/**
 * The side it is on now.
 */
pier_side: PierSide, } | { "kind": "guiding_finished", guiding: Guiding, } | { "kind": "mount_dithered", camera: DeviceId, mount: DeviceId,
/**
 * The actual pulse lengths, positive east and north.
 */
east_ms: number, north_ms: number, settle_ms: number, } | { "kind": "routines_changed", book: RoutineBook, actor: CommandActor, } | { "kind": "routine_progress", run: RoutineRun, } | { "kind": "automation", hold: AutomationHold | null, } | { "kind": "exposure_run", run: ExposureRun, } | { "kind": "pointing_drift", issued: number, off_arcsec: number, tolerance_arcsec: number, } | { "kind": "sequence_changed", name: string, request: ExposureRequest | null, };

/**
 * A request to find best focus.
 */
export type AutofocusRequest = { camera: DeviceId,
/**
 * How long each exposure is.
 */
seconds: number,
/**
 * How many focuser steps lie between points.
 */
step: number,
/**
 * How many points to measure on each side of best focus. 4, if not
 * given.
 */
side: number,
/**
 * Whether to save the frames, with the run's report. They are, if not
 * given.
 */
save: boolean, };

export type FocusFileCommand = { "action": "protect", run: number, protected: boolean, } | { "action": "preview", runs: Array<number>, } | { "action": "remove", preview: string, };

export type FocusFileChange = { camera: DeviceId,
/**
 * Sequence of the terminal autofocus report.
 */
run: number, protected: boolean,
/**
 * Cumulative capture IDs retired for this run.
 */
removed: Array<number>, removed_bytes: number,
/**
 * A crash between intent and confirmation always blocks another deletion.
 */
pending: boolean, problem: string | null, };

export type FocusFiles = { id: number, camera: DeviceId, started_at_ms: number, folder: string, frames: number, bytes: number, protected: boolean, removed: number, blocked: string | null, problem: string | null, };

export type FocusFilePage = { runs: Array<FocusFiles>, before: number | null, };

export type FocusCleanup = { preview: string | null, expires_at_ms: number | null, runs: Array<FocusFiles>,
/**
 * Frames in the preview, or files actually removed on confirmation.
 */
frames: number, bytes: number, };

/**
 * A verified focus measurement. The hash covers equipment and optics,
 * with filter identity and focuser travel checked separately.
 */
export type FocusReference = { profile: string, at_ms: number, position: number, temperature_c: number, filter: string | null, slot: number | null, max_position: number, };

/**
 * Optional automatic adjustments in absolute motor steps.
 */
export type TemperatureFocus = { steps_per_c: number, max_steps: number, use_reference: boolean,
/**
 * Operator checked that the device is not compensating. Required
 * when this driver cannot report the setting.
 */
driver_off: boolean,
/**
 * Set by Capture on save.
 */
profile?: string, };

/**
 * When autofocus starts by itself for one camera. Each trigger is looked
 * at before a light that is to be saved, and at no other time, so nothing
 * moves while nobody takes lights. All of them count from the camera's
 * last run, also if that failed or was cancelled. One that was stopped,
 * or that could not put the focuser back, does not count: the next light
 * starts another.
 */
export type AutofocusTriggers = { thermal?: TemperatureFocus,
/**
 * The run they start, and the camera they are for.
 */
request: AutofocusRequest,
/**
 * When the light goes through another filter than the last run did.
 */
filter: boolean,
/**
 * When the focuser's temperature has changed by this many degrees
 * Celsius, either way.
 */
degrees: number | null,
/**
 * When the last run ended this many minutes ago.
 */
minutes: number | null,
/**
 * When the stars of the last three lights are larger than those of
 * the first three after the run, by this many percent. Lights are
 * compared with ones of the same filter and exposure.
 */
hfr_percent: number | null,
/**
 * Absolute half-flux radius in native pixels. A failed check holds
 * the next saved light until the operator restores focus.
 */
hfr_limit_px?: number, };

/**
 * Why autofocus ran before a light.
 */
export type AutofocusReason = { "reason": "requested", } | { "reason": "no_run", } | { "reason": "filter", from: string | null, to: string, } | { "reason": "temperature", from: number, to: number, } | { "reason": "time", minutes: number, } | { "reason": "hfr", from: number, to: number, } | { "reason": "hfr_limit", measured_px: number | null, limit_px: number, };

/**
 * An autofocus run, as far as it has come. Once it has ended, this is its
 * report.
 */
export type AutofocusRun = { reference?: FocusReference,
/**
 * Absolute limit in effect during this sweep, in native pixels.
 */
hfr_limit_px?: number, backlash?: BacklashReport, offset?: OffsetWork,
/**
 * A guide failure always holds the next light, even on a routine sweep.
 */
guide_error?: string, request: AutofocusRequest, focuser: DeviceId,
/**
 * In milliseconds since the Unix epoch. No two runs share it.
 */
started_at_ms: number, stage: AutofocusStage,
/**
 * Where the focuser was, and the size of the stars there, if any
 * were seen.
 */
start_position: number, start_hfr: number | null,
/**
 * The focuser's temperature and the filter, as the run began.
 */
temperature_c: number | null, filter: string | null,
/**
 * In the order they were measured.
 */
points: Array<FocusPoint>,
/**
 * The curve through the points so far.
 */
curve: FocusCurve | null,
/**
 * Where the frames and the report are, inside the image folder. None
 * if they are not saved.
 */
folder: string | null,
/**
 * Why something that was to be saved was not: the last such problem.
 * The run goes on without it.
 */
not_saved: string | null,
/**
 * Why it started by itself. None if someone asked for it.
 */
reason: AutofocusReason | null, };

export type AutofocusStage = { "stage": "calibrated", } | { "stage": "measured", steps: number, scatter: number, } | { "stage": "switching", filter: string, } | { "stage": "starting", } | { "stage": "measuring", position: number, } | { "stage": "checking", position: number, } | { "stage": "returning", reason: string, } | { "stage": "settling_guide", } | { "stage": "focused", position: number, hfr: number, } | { "stage": "failed", reason: string, position: number | null, } | { "stage": "cancelled", position: number | null, } | { "stage": "stopped", position: number | null, };

/**
 * One position an autofocus run measured.
 */
export type FocusPoint = {
/**
 * As the focuser reported it.
 */
position: number,
/**
 * None if there were too few stars to tell, or none were measured.
 */
hfr: FrameHfr | null,
/**
 * Why there is no `hfr`.
 */
problem: string | null,
/**
 * Why the curve does not use the point.
 */
left_out: LeftOut | null, };

export type LeftOut = "outlier" | "far";

/**
 * Star size against focuser position, fitted to a run's points.
 */
export type FocusCurve = { advice?: FocusAdvice,
/**
 * Best focus, where the curve is lowest, and its half-flux radius.
 */
position: number, hfr: number,
/**
 * One standard deviation of `position`, in steps. None if the points
 * do not say.
 */
position_error: number | null,
/**
 * How much of the points' variation the curve explains, 1 at best.
 */
r_squared: number,
/**
 * How far best focus moves when one point is left out: the standard
 * deviation, in steps. None with fewer than 5 points.
 */
stability: number | null,
/**
 * The curve itself, as (position, half-flux radius) along the points.
 */
line: Array<[number, number]>, };

/**
 * A single repeatable change to try on the next sweep. Never applied
 * automatically. The signal is from Seiza's flux-ranked star summaries.
 */
export type FocusAdvice = { step: number, step_limited: boolean, seconds: number, exposure_limited: boolean,
/**
 * The 20th brightest star in the frame nearest best focus.
 */
snr20: number | null,
/**
 * Vertex standard deviation divided by the sampled step. Lower is better.
 */
relative_error: number | null, };

export type BacklashRequest = { request: AutofocusRequest,
/**
 * Two or three complete outward/inward pairs.
 */
pairs: number,
/**
 * Operator's check of compensation in the driver or focuser.
 * Unknown suppresses a software overshoot recommendation.
 */
firmware: boolean | null, };

export type BacklashReport = { pairs: number, firmware: boolean | null, approach: FocusDirection | null, overshoot: number,
/**
 * Unmeasured steps before the first point after a reversal.
 */
preload: number,
/**
 * Only true after the start position has been read back.
 */
restored: boolean,
/**
 * The live points and curve are on the enclosing run.
 */
direction: FocusDirection | null, sweeps: Array<FocusSweep>, estimate: BacklashEstimate | null, warning: string | null, };

export type FocusSweep = { direction: FocusDirection, points: Array<FocusPoint>, curve: FocusCurve | null, temperature_c: number | null, };

export type BacklashEstimate = {
/**
 * Mean outward minus inward vertex, in motor steps.
 */
steps: number,
/**
 * Uncertainty of one pair, including repeatability and fit error.
 */
uncertainty: number, approach: FocusDirection, overshoot: number | null, advice: FocusAdvice, };

/**
 * An observation from a specific, site-bound table of moving positions.
 * The server verifies the sample, then looks up the time of each use.
 */
export type Motion = {
/**
 * SHA-256 of the exact response in the local ephemerides folder.
 */
table: string, source: string, sampled_at_ms: number, valid_from_ms: number, valid_until_ms: number, };

/**
 * Something in the sky, found by its name.
 */
export type Target = {
/**
 * Present for a moving body. Keep the coordinates and name with it.
 */
motion?: Motion,
/**
 * The name that matched, as the catalog writes it.
 */
name: string,
/**
 * Another name it goes by.
 */
also: string | null,
/**
 * What it is, for people.
 */
kind: string,
/**
 * In J2000.
 */
ra_hours: number, dec_degrees: number, magnitude: number | null,
/**
 * How far across it is, the long way.
 */
size_arcmin: number | null, };

/**
 * Where a camera is to point, and how to get there.
 */
export type CenterOn = {
/**
 * Present for a moving body. Keep the coordinates and name with it.
 */
motion?: Motion,
/**
 * Desired sky position angle from a plate solution.
 */
angle?: SkyAngle,
/**
 * What is there, for people.
 */
name: string | null,
/**
 * In J2000, as catalogs give it, unlike a mount's coordinates.
 */
ra_hours: number, dec_degrees: number,
/**
 * The exposure of the frames to solve. They are not saved.
 */
seconds: number,
/**
 * The filter to take them through, by its name. None leaves whichever
 * is there.
 */
filter: string | null,
/**
 * How far off the frame's centre may end up. An arcminute, if not
 * given.
 */
tolerance_arcsec: number, };

export type PolarRequest = { camera: DeviceId,
/**
 * Seconds per unsaved solve frame.
 */
seconds: number,
/**
 * Right ascension in degrees per step, positive east, negative west.
 */
step_degrees: number, };

export type PolarCommand = { "action": "start", request: PolarRequest, } | { "action": "finish", started_at_ms: number, } | { "action": "stop", started_at_ms: number, };

export type PolarStage = { "stage": "solving", point: number, } | { "stage": "slewing", point: number, } | { "stage": "adjusting", } | { "stage": "done", } | { "stage": "stopped", } | { "stage": "failed", reason: string, };

export type PolarAdjustment = {
/**
 * Positive raises the pole. Negative lowers it.
 */
raise_arcmin: number,
/**
 * Direction to move the visible end of the axis, positive east.
 */
east_arcmin: number,
/**
 * Great circle distance to the true pole.
 */
error_arcmin: number, };

export type PolarAlignment = { request: PolarRequest, mount: DeviceId, started_at_ms: number, measured_at_ms: number | null, stage: PolarStage, solves: number, before: PolarAdjustment | null, current: PolarAdjustment | null, };

export type SurveyRequest = { camera: DeviceId,
/**
 * Seconds per unsaved frame.
 */
seconds: number, };

export type SurveyCommand = { "action": "start", id: string, } | { "action": "stop", id: string, };

export type SurveyStage = { "stage": "preview", } | { "stage": "slewing", point: number, } | { "stage": "solving", point: number, } | { "stage": "done", } | { "stage": "stopped", } | { "stage": "failed", reason: string, };

/**
 * Last durable survey stage before an unplanned process exit.
 */
export type SurveyInterruption = { at_ms: number, stage: SurveyStage, };

/**
 * The instruments in use at the start of this survey. No driver addresses.
 */
export type SurveyEquipment = { camera_name: string, camera_backend: Backend, camera_model: string | null, mount_name: string, mount_backend: Backend, mount_model: string | null, };

/**
 * Clearance sampled along the nominal route immediately before dispatch.
 */
export type SurveyPath = { checked_ms: number, from_ra_hours: number, from_dec_degrees: number, samples: number, lowest_deg: number, highest_deg: number, };

/**
 * A reported position is distinct from a requested target and raw encoders.
 */
export type SurveyReference = { started_ms: number, exposure_seconds: number, observed_ms: number, mount_ra_hours: number, mount_dec_degrees: number, position: PositionState, pier_side: PierSide | null,
/**
 * Local sidereal time at the exposure midpoint on the survey clock.
 */
sidereal_hours: number,
/**
 * Apparent coordinates of the plate solution at that same instant.
 */
apparent_ra_hours: number, apparent_dec_degrees: number, };

/**
 * Independent prediction for one field, trained on the other fields.
 */
export type SurveyPrediction = { field: number, error_arcsec: number, residual_arcsec: number, outlier: boolean, };

export type SurveyCandidate = { predictions: Array<SurveyPrediction>, raw_rms_arcsec: number, test_rms_arcsec: number, fit: SurveyFit,
/**
 * IH, ID, CH, NP, MA and ME in arcseconds. Diagnostic only.
 */
terms_arcsec: [number, number, number, number, number, number], ha_span_hours: number, dec_span_degrees: number, threshold_arcsec: number, };

/**
 * No mount write is implied by a successful check.
 */
export type SurveyReview = { used: Array<number>, excluded: Array<number>, issues: Array<string>, candidate: SurveyCandidate | null, };

export type SurveySample = { reference?: SurveyReference, sequence: number, midpoint_ms: number, hour_angle: number, solution: PlateSolution,
/**
 * Signed tangent-plane offsets from the commanded apparent position.
 */
west_arcsec: number, north_arcsec: number, separation_arcsec: number, };

export type SurveyPoint = { path?: SurveyPath,
/**
 * The exact apparent coordinates approved for this slew.
 */
ra_hours: number, dec_degrees: number, azimuth: number, altitude: number,
/**
 * Excluded before the survey started.
 */
blocked: string | null,
/**
 * The frame was unusable. Never included in the statistics.
 */
problem: string | null, sample: SurveySample | null, };

/**
 * Single-side, first-order equatorial pointing terms. Errors are formal
 * one-sigma uncertainties, not bounds on unmodelled mechanical effects.
 */
export type SurveyFit = { cone_arcsec: number, cone_sigma_arcsec: number, polar_arcsec: number, polar_sigma_arcsec: number, residual_rms_arcsec: number, };

export type SurveyStats = { used: number, median_arcsec: number, rms_arcsec: number, worst_arcsec: number, mean_west_arcsec: number, mean_north_arcsec: number, fit: SurveyFit | null, };

export type PointingSurvey = { interrupted?: SurveyInterruption, equipment?: SurveyEquipment, review?: SurveyReview, id: string, request: SurveyRequest, mount: DeviceId, pier_side: PierSide | null, previewed_at_ms: number, expires_at_ms: number, started_at_ms: number | null, ended_at_ms: number | null, stage: SurveyStage, points: Array<SurveyPoint>, stats: SurveyStats | null, };

/**
 * A request to have a camera's mount centre a target in its frames.
 */
export type CenteringRequest = { camera: DeviceId, on: CenterOn, };

/**
 * A centring, as far as it has come. Once it has ended, this is its
 * report.
 */
export type Centering = { request: CenteringRequest, mount: DeviceId,
/**
 * In milliseconds since the Unix epoch. No two share it.
 */
started_at_ms: number, stage: CenteringStage,
/**
 * The frames taken so far, in order.
 */
looks: Array<CenteringLook>, };

/**
 * One frame that was taken to see where the camera points.
 */
export type CenteringLook = { seconds: number, result: CenteringResult, };

export type CenteringResult = { "result": "solved", off_arcsec: number, solution: PlateSolution, } | { "result": "unsolved", reason: string, };

export type CenteringStage = { "stage": "rotating", measured: number, by: number, manual: boolean, } | { "stage": "slewing", } | { "stage": "looking", } | { "stage": "centered", off_arcsec: number, } | { "stage": "failed", reason: string, } | { "stage": "cancelled", } | { "stage": "stopped", };

export type AssistantRequest = {
/**
 * Guide camera and exposure. Requires a good, matching calibration.
 */
settings: GuideSettings,
/**
 * Sample for 15 to 1800 seconds. Recommendations require 120 s.
 */
duration_seconds: number,
/**
 * Opt in to an additional north/south pulse test after sampling.
 */
backlash: boolean, };

export type GuideAssistant = { duration_seconds: number, backlash: boolean, elapsed_seconds: number, samples: number, drift: GuideDrift | null, pulses: number, pulse_ms: number, direction: GuideDirection | null, result: DecBacklash | null, recommendation: GuideAdvice | null, complete: boolean, };

/**
 * Drift in guide camera pixels per minute, fast motion in pixels RMS.
 */
export type GuideDrift = { ra_per_min: number, dec_per_min: number, ra_rms: number, dec_rms: number, polar_error_arcmin: number | null, snr: number, };

/**
 * Measurements can be inconclusive. Never offer a correction on those.
 */
export type DecBacklash = { pixels: number, milliseconds: number, sigma_ms: number, problem: string | null,
/**
 * Measured positions in pixels on the Dec axis, in order of travel.
 */
north: Array<number>, south: Array<number>, };

/**
 * Recommendations only. Capture never changes the profile automatically.
 */
export type GuideAdvice = { min_seconds: number, max_seconds: number, ra_min_move: number, dec_min_move: number, backlash_ms: number | null, };

/**
 * What to do with a suspect calibration before starting the next light.
 */
export type CalibrationPolicy = "warn" | "recalibrate" | "hold";

/**
 * Predictive periodic error correction for right ascension.
 */
export type PecSettings = {
/**
 * Leave blank to learn the worm period from guide measurements.
 */
worm_seconds?: number, };

/**
 * How a camera guides its mount. What is not here is as PHD2 has it.
 */
export type GuideSettings = {
/**
 * Use the usual hysteresis algorithm unless Predictive PEC was requested.
 */
predictive_pec?: PecSettings,
/**
 * Defaults to Warn for old runs and clients.
 */
poor_calibration?: CalibrationPolicy,
/**
 * The guide camera shares the main focuser through an off-axis guider.
 */
off_axis: boolean,
/**
 * The guide camera. The mount is the one it looks through.
 */
camera: DeviceId,
/**
 * How long each of its exposures is.
 */
seconds: number,
/**
 * Arcseconds for each of its pixels. The calibration's steps and the
 * smallest correction follow from it. None takes PHD2's defaults.
 */
scale_arcsec: number | null,
/**
 * It has settled once the star was this close, in pixels, 1.5 if not
 * given,
 */
settle_pixels: number,
/**
 * for this long, 10 seconds if not given.
 */
settle_seconds: number,
/**
 * How long it has for that. A minute, if not given. It guides on if it
 * has not settled by then.
 */
settle_within_seconds: number, };

export type RoutineHook = "session_start" | "session_end" | "before_wait" | "after_wait" | "before_new_target" | "after_new_target" | "after_each_exposure" | "after_each_target" | "after_target_complete" | "unsafe" | "safe";

export type RoutineStep = { "op": "snapshot", } | { "op": "note", text: string, } | { "op": "check_device", device: DeviceId, } | { "op": "check_tracking", } | { "op": "wait", seconds: number, } | { "op": "cool", policy: RunCooling, } | { "op": "autofocus", request: AutofocusRequest, } | { "op": "dither", pixels: number, };

export type Routine = { name: string, camera: DeviceId,
/**
 * Empty means manual only. A named list can be run by hand too.
 */
hooks: Array<RoutineHook>, steps: Array<RoutineStep>, };

export type RoutineBook = {
/**
 * The revision being edited. Save increments it.
 */
revision: number, routines: Array<Routine>, };

export type InvokeRoutine = { revision: number, name: string, };

export type CancelRoutine = {
/**
 * Unique to an invocation. An old button cannot stop a newer run.
 */
id: string, };

export type RoutineStage = { "stage": "running", } | { "stage": "cancelling", } | { "stage": "complete", } | { "stage": "cancelled", } | { "stage": "failed", reason: string, } | { "stage": "interrupted", reason: string, };

export type RoutineResult = { elapsed_ms: number, result: string, };

export type RoutineRun = { id: string, name: string, camera: DeviceId, revision: number, hook: RoutineHook | null, session_ms: number | null, actor: CommandActor, acknowledged_by: CommandActor | null, started_at_ms: number, stage: RoutineStage, elapsed_ms: number,
/**
 * Preserves the exact recipe even after an edit.
 */
steps: Array<RoutineStep>,
/**
 * Successful steps, in order. The next index is the current step.
 */
results: Array<RoutineResult>, };

export type RoutineDuties = { camera: DeviceId, autofocus: string, dither: string, cooling: string, flip: string, shutdown: string, };

export type RoutineState = { book: RoutineBook, duties: Array<RoutineDuties>, active: Array<RoutineRun>, interrupted: Array<RoutineRun>, recent: Array<RoutineRun>, };

/**
 * Only optional work can be suspended.
 */
export type RunPolicy = "autofocus" | "filter" | "temperature" | "elapsed" | "hfr" | "dither" | "drift";

export type PolicyRun = { camera: DeviceId, plan: boolean, started_at_ms: number, };

export type PausePolicy = { run: PolicyRun, policy: RunPolicy,
/**
 * 1 to 43200 seconds. Ends earlier if the run or daemon stops.
 */
seconds: number, reason?: string, };

export type ReleasePolicy = { run: PolicyRun,
/**
 * Identify the precise pause, including when a rule was paused again.
 */
id: string, };

export type PolicyHold = { id: string, policy: RunPolicy, since_ms: number, until_ms: number, actor: CommandActor, reason?: string, };

/**
 * A rig-wide pause for manual work. Release leaves each run paused.
 */
export type AutomationHold = { since_ms: number,
/**
 * Interrupt scheduled exposures that have not yet finished.
 */
interrupt: boolean, };

/**
 * Whether automatic work is held for manual operations.
 */
export type AutomationState = { hold: AutomationHold | null, };

/**
 * A request to guide.
 */
export type GuideRequest = { settings: GuideSettings,
/**
 * Calibrate again, even if the last calibration still holds.
 */
recalibrate: boolean, };

/**
 * Signed sky rates and the most recent camera projection from Tomoshibi.
 */
export type GuideMotion = { table: string, body: string, at_ms: number, until_ms: number,
/**
 * dRA/dt times cos(Dec), positive towards the east.
 */
east_arcsec_hour: number, north_arcsec_hour: number,
/**
 * Guide lock speed in sensor pixels per hour. Absent until active.
 */
camera_px_hour: [number, number] | null, };

export type GuideDarkMode = "off" | "dark" | "defects";

export type GuideDarkAction = { "action": "build", camera: DeviceId, seconds: number, frames: number, covered: boolean, } | { "action": "cancel", id: number, } | { "action": "select", id: number, mode: GuideDarkMode, } | { "action": "discard", id: number, };

/**
 * One stack of covered frames, with settings as read from the camera.
 */
export type GuideDark = {
/**
 * Unique across builds, in Unix milliseconds.
 */
id: number, camera: DeviceId, model: string, exposure_ms: number, frames: number, width: number, height: number, settings: ExposureSettings | null, gain: number | null, offset: number | null, temperature_c: number | null, median: number, hot: number, cold: number, mode: GuideDarkMode, problem: string | null, };

export type GuideDarkJob = { id: number, camera: DeviceId, exposure_ms: number, total: number, done: number, active: boolean, stopping: boolean, problem: string | null, };

export type GuideDarks = { items: Array<GuideDark>, job: GuideDarkJob | null, problem: string | null, };

/**
 * What was used on the most recent frame, or why the guider used raw pixels.
 */
export type GuideCorrection = { id: number, mode: GuideDarkMode, problem: string | null, };

/**
 * Guiding, as it stands.
 */
export type Guiding = { motion?: GuideMotion,
/**
 * A commissioning run measures drift instead of issuing corrections.
 */
assistant?: GuideAssistant,
/**
 * A single new measurement was requested because of this problem.
 */
retry_reason?: string, correction?: GuideCorrection, lost_since_ms?: number, request: GuideRequest, mount: DeviceId,
/**
 * In milliseconds since the Unix epoch. No two share it.
 */
started_at_ms: number, stage: GuideStage,
/**
 * The calibration in use, once there is one.
 */
calibration: GuideCalibration | null,
/**
 * How well it guided over `steps`.
 */
rms: GuideRms | null,
/**
 * The last thing that went wrong without ending it.
 */
warning: string | null,
/**
 * The newest corrections, at most [`GUIDE_STEPS`], the oldest first.
 */
steps: Array<GuideStep>, };

export type GuideStage = { "stage": "starting", } | { "stage": "calibrating", direction: GuideDirection, step: number, } | { "stage": "settling", } | { "stage": "guiding", } | { "stage": "focusing", } | { "stage": "star_lost", } | { "stage": "measuring", } | { "stage": "backlash", } | { "stage": "held", reason: string, } | { "stage": "ended", } | { "stage": "stopped", } | { "stage": "failed", reason: string, };

/**
 * How a mount's guide pulses move the star on the guide camera.
 */
export type GuideCalibration = {
/**
 * Pulses used to measure each axis. Old journal records lack these counts.
 */
ra_steps?: number, dec_steps?: number,
/**
 * Deviation from perpendicular in degrees.
 */
axis_error?: number,
/**
 * Side of the pier at measurement, before any transform for a flip.
 */
pier_side?: PierSide,
/**
 * When it was made, in milliseconds since the Unix epoch. One from an
 * earlier night is used again while it holds.
 */
made_at_ms: number,
/**
 * Which way an east and a north pulse move the star across the frame,
 * in degrees from right towards the last row.
 */
ra_degrees: number, dec_degrees: number,
/**
 * How fast a pulse moves the star, in pixels a second. Right ascension
 * slows down towards the pole. None if declination does not guide.
 */
ra_rate: number, dec_rate: number | null,
/**
 * The declination it was made at, in degrees.
 */
declination: number | null,
/**
 * Why it may be poor.
 */
problem: string | null, };

/**
 * The star chosen while looping is provisional. Only a guiding step
 * provides the guider's actual lock on that frame.
 */
export type StarSource = "candidate" | "calibrating" | "locked" | "lost" | "waiting" | "paused" | "last";

/**
 * Centroid coordinates and HFD refer to delivered frame pixels. The
 * brightness profile crosses the centroid along the nearest sensor row.
 */
export type GuideStar = { x: number, y: number, snr: number, hfd: number, mass: number, peak: number, saturated: boolean,
/**
 * A stretched PNG cutout in base64.
 */
crop: string,
/**
 * Origin of the crop and profile in raw pixels.
 */
left: number, top: number, profile: Array<number>, };

/**
 * A coherent view even when the next exposure completes during delivery.
 */
export type GuideView = { camera: DeviceId, frame: FrameSummary,
/**
 * A stretched JPEG overview in base64.
 */
image: string, source: StarSource, star: GuideStar | null, };

/**
 * One guide frame, and what was done about it.
 */
export type GuideStep = {
/**
 * The effective worm period, once supplied or estimated. Never the auto seed.
 */
pec_period_seconds?: number,
/**
 * Counts the guide frames.
 */
frame: number, at_ms: number,
/**
 * How far the star was from its place along each axis, in pixels. East
 * and north are positive: the way such a pulse moves it.
 */
ra: number, dec: number,
/**
 * The pulses sent, in milliseconds. East and north are positive, so
 * they have the other sign than what they correct.
 */
ra_pulse_ms: number, dec_pulse_ms: number, snr: number,
/**
 * The star's half-flux diameter, in pixels.
 */
hfd: number,
/**
 * It was not settled, so the step does not count in the RMS.
 */
settling: boolean, };

/**
 * The root mean square of how far the star was from its place, in pixels.
 */
export type GuideRms = { ra: number, dec: number, total: number,
/**
 * Over how many steps.
 */
steps: number, };

/**
 * Moving the guide star a little between frames.
 */
export type Dither = {
/**
 * After every so many lights.
 */
every: number,
/**
 * At most this far along each axis, in the guide camera's pixels.
 */
pixels: number, };

/**
 * Timed mount offsets for a camera without a guider. Offsets are relative
 * to one origin per pointing. The longest move is twice the radius.
 */
export type MountDither = {
/**
 * Saved lights per dither.
 */
every: number,
/**
 * Maximum signed offset on either axis in guide pulse milliseconds.
 */
radius_ms: number,
/**
 * Open-loop wait after the last pulse.
 */
settle_seconds: number,
/**
 * Leave Dec alone, for mounts with significant backlash.
 */
ra_only: boolean, };

/**
 * How an exposure run guides.
 */
export type RunGuiding = { settings: GuideSettings,
/**
 * Follow the run's verified Horizons field by shifting the guide
 * star lock. Only available for a local run with a guide scale.
 */
follow_target?: boolean,
/**
 * The run's response to a sustained loss during a light.
 */
loss?: GuideLoss,
/**
 * None never dithers.
 */
dither: Dither | null, };

/**
 * How long a star may be absent and how often to try to recover
 * before pausing for the operator. The default keeps the exposure.
 */
export type GuideLoss = { after_seconds: number, interrupt: boolean, retries: number, };

/**
 * How a run takes its target past the meridian, where a German equatorial
 * mount has to change to the other side of its pier. All of it is in
 * minutes by which the target is past the meridian; before it is negative.
 */
export type MeridianFlip = {
/**
 * When to flip. 5, if not given. A mount sent to a target nearer the
 * meridian may stay on the side it is on.
 */
at_minutes: number,
/**
 * How far the mount may track without a flip. No light is begun that
 * would last longer, and tracking stops there until the flip. The same
 * as `at_minutes`, if not given.
 */
track_until_minutes: number | null,
/**
 * Use the camera's saved AF sweep after a side change.
 */
refocus?: boolean,
/**
 * Park after a failed attempt, if the mount's position is known.
 */
park_on_failure?: boolean, };

export type FlipReport = { request: FlipRequest, mount: DeviceId, from: PierSide, to: PierSide | null, stage: FlipStage, started_at_ms: number, centered_at_ms: number | null, settled_at_ms: number | null, focused_at_ms: number | null, finished_at_ms: number | null, off_arcsec: number | null, reason: string | null, acknowledged: boolean, };

export type FlipStage = "preview" | "centering" | "guiding" | "focusing" | "passed" | "failed" | "stopped";

export type FlipRequest = { camera: DeviceId, on: CenterOn, flip: MeridianFlip,
/**
 * Restore the active guider or request guiding with this camera.
 */
guide: GuideSettings | null, };

export type FlipCommand = { "action": "preview", request: FlipRequest, } | { "action": "start", request: FlipRequest, expected_side: PierSide, } | { "action": "stop", started_at_ms: number, } | { "action": "acknowledge", started_at_ms: number, };

/**
 * Repeated unsaved test frames on an idle or paused camera.
 */
export type LoopRequest = { camera: DeviceId, seconds: number, image_type: ImageType, };

export type LoopStage = { "stage": "running", } | { "stage": "finishing", } | { "stage": "stopped", } | { "stage": "failed", reason: string, };

/**
 * A live preview session. It is never restored on daemon restart.
 */
export type CameraLoop = { request: LoopRequest, started_at_ms: number, frames: number, stage: LoopStage, };

/**
 * A list of frames for the daemon to take by itself.
 */
export type ExposureRequest = {
/**
 * Mutually exclusive with a guide camera.
 */
mount_dither?: MountDither,
/**
 * Pause and park on sustained loss of stars, guiding or plate solutions.
 */
cloud_guard?: boolean, camera: DeviceId, cooling?: RunCooling,
/**
 * Taken in this order.
 */
steps: Array<ExposureStep>,
/**
 * How often to go through the steps. Once, if not given.
 */
rounds: number,
/**
 * Centred before the first light, whenever the run is resumed, and
 * when the mount was sent elsewhere between two frames. None leaves
 * the mount where it is.
 */
center_on: CenterOn | null,
/**
 * Guides from before the first light until the run pauses or ends.
 * None leaves guiding as it is.
 */
guide: RunGuiding | null,
/**
 * Flips the mount once the target has crossed the meridian. Needs
 * `center_on`. None lets the mount track on, as far as it does.
 */
flip: MeridianFlip | null, limits?: RunLimits, };

/**
 * How a run uses each device. Claims are taken by individual operations.
 */
export type RunUse = "expose" | "path" | "filter" | "center" | "flip" | "guide" | "dither" | "pulse" | "focus" | "flat";

export type RunClaim = { device: DeviceId, class: DeviceClass, uses: Array<RunUse>, connected: boolean, busy: boolean, held_by?: string, };

/**
 * A read-only check of a proposed run at one instant. Starting repeats
 * the checks. Time estimates exclude setup, trials, retries and readout.
 */
export type RunCheck = { checked_at_ms: number, request: ExposureRequest, frames: number, min_seconds: number, max_seconds: number, claims: Array<RunClaim>, blockers: Array<string>, warnings: Array<string>, deadline?: RunDeadline,
/**
 * Omitted for work that needs no sky.
 */
safety?: SafetyVerdict, };

/**
 * Reusable exposure settings. A sequence never includes progress or
 * pending actions. Names are unique across the rig.
 */
export type SavedSequence = { name: string, request: ExposureRequest, };

/**
 * Frames of one kind in a run. All of them are saved.
 */
export type ExposureStep = { auto_flat?: AutoFlat, settings?: ExposureSettings,
/**
 * The filter, by its name. None leaves whichever is there.
 */
filter: string | null, seconds: number,
/**
 * A light, if not given.
 */
image_type: ImageType,
/**
 * How many frames in each round.
 */
count: number, };

export type AutoFlat = { source: FlatSource,
/**
 * Request a verified device level for this step. Omit for manual illumination.
 */
brightness?: number, target_adu: number, tolerance_percent: number, min_seconds: number, max_seconds: number,
/**
 * Optional absolute mechanical angle, in degrees.
 */
rotation?: number, };

export type FlatSource = "panel" | "twilight";

/**
 * Keep the actual light's framing and readout. A probe in another band
 * or at a different gain is not evidence that this field has cleared.
 */
export type CloudField = { on: CenterOn, filter: string | null, seconds: number, settings: ExposureSettings | null, width: number, height: number, };

export type CloudHold = { field: CloudField, reason: string, blocked: string | null, reference: number | null, retry_at_ms: number,
/**
 * Absolute end of the remaining nightly allowance, including retries.
 */
expires_at_ms: number,
/**
 * None while parked. Trials are never counted as science frames.
 */
trial: number | null, };

export type FlatReading = { source: FlatSource, target_adu: number, median_adu: number, clipped_percent: number, accepted: boolean, rotation: number | null, };

/**
 * A frame must fit before all selected limits.
 */
export type RunLimits = {
/**
 * An absolute time in Unix milliseconds.
 */
stop_at_ms: number | null,
/**
 * Target altitude above the horizon, in degrees.
 */
min_altitude_degrees: number | null,
/**
 * Stop at nautical dawn, with the Sun 12 degrees below the horizon.
 */
dawn: boolean, };

/**
 * Earliest cutoff for the original night, also used after a restart.
 */
export type RunDeadline = { at_ms: number, reason: string, };

/**
 * One operation to insert before a light. A flip waits for its
 * configured time and a dither uses the run's guide scale.
 */
export type RunAction = "recenter" | "dither" | "flip";

/**
 * An exposure run, as far as it has come. A queued `focus_next` runs
 * once before the next light, after selecting its filter.
 */
export type ExposureRun = {
/**
 * Once tracking was required, losing the daemon cannot relax it.
 */
requires_tracking?: boolean,
/**
 * Temporary limits on supporting work. Never restored after a restart.
 */
policy_holds?: Array<PolicyHold>,
/**
 * Return to manual control after the next saved frame.
 */
single?: boolean,
/**
 * Saved lights since settling the last dither, across pauses.
 */
lights_since_dither?: number, cloud?: CloudHold, request: ExposureRequest,
/**
 * In milliseconds since the Unix epoch.
 */
started_at_ms: number,
/**
 * How many frames of each step are on the disk, over all rounds.
 */
taken: Array<number>, stage: ExposureStage, focus_next?: AutofocusRequest, action_next?: RunAction, deadline?: RunDeadline, };

export type ExposureStage = { "stage": "finding_flat", attempt: number, seconds: number, previous_adu: number | null, } | { "stage": "cooling", until_ms: number, } | { "stage": "dithering", } | { "stage": "running", } | { "stage": "pausing", } | { "stage": "ending", } | { "stage": "retrying", reason: string, at_ms: number, } | { "stage": "awaiting_flip", at_ms: number, } | { "stage": "paused", reason: string | null, } | { "stage": "limited", reason: string, } | { "stage": "done", } | { "stage": "ended", };

/**
 * What the event stream carries. Each event has the rig's version, which
 * rises by one with every event; a client that reconnects names the last
 * version it saw and gets what it missed, or a fresh snapshot.
 */
export type RigEvent = { version: number, } & ({ "type": "snapshot", devices: Array<DeviceSummary>,
/**
 * The autofocus run under way, or the last one.
 */
autofocus: AutofocusRun | null,
/**
 * When autofocus starts by itself.
 */
triggers: Array<AutofocusTriggers>, offsets: Array<FilterOffsets>,
/**
 * The centring under way, or the last one.
 */
centering: Centering | null, polar: PolarAlignment | null, survey?: PointingSurvey,
/**
 * Each camera's exposure run: the one under way, or the last one.
 */
exposure_runs: Array<ExposureRun>, automation_hold?: AutomationHold,
/**
 * The current startup decision, without an operator token.
 */
recovery?: RecoveryReport,
/**
 * Manual actions, outstanding reviews and work in progress on reconnect.
 */
routines?: RoutineState, camera_loops: Array<CameraLoop>, guide_darks: GuideDarks,
/**
 * The guiding under way, or the last one.
 */
guiding: Guiding | null,
/**
 * What PSF Guard is to the rig, and what it plans.
 */
director: DirectorState,
/**
 * What watches the weather and the roof, and what it says.
 */
safety: SafetyState, sequences: Array<SavedSequence>, site_configured: boolean, } | { "type": "recovery", report: RecoveryReport, } | { "type": "automation", hold: AutomationHold | null, } | { "type": "device", device: DeviceSummary, } | { "type": "journal", entry: JournalEntry, } | { "type": "autofocus", run: AutofocusRun, } | { "type": "autofocus_triggers", triggers: Array<AutofocusTriggers>, } | { "type": "centering", centering: Centering, } | { "type": "polar_alignment", polar: PolarAlignment, } | { "type": "pointing_survey", survey: PointingSurvey, } | { "type": "camera_loop", preview: CameraLoop, } | { "type": "guide_darks", library: GuideDarks, } | { "type": "exposure_run", run: ExposureRun, } | { "type": "sequences", sequences: Array<SavedSequence>, } | { "type": "guiding", guiding: Guiding, } | { "type": "director", director: DirectorState, } | { "type": "safety", safety: SafetyState, } | { "type": "guide_step", step: GuideStep, rms: GuideRms | null, });

export type EventKind = { "type": "snapshot", devices: Array<DeviceSummary>,
/**
 * The autofocus run under way, or the last one.
 */
autofocus: AutofocusRun | null,
/**
 * When autofocus starts by itself.
 */
triggers: Array<AutofocusTriggers>, offsets: Array<FilterOffsets>,
/**
 * The centring under way, or the last one.
 */
centering: Centering | null, polar: PolarAlignment | null, survey?: PointingSurvey,
/**
 * Each camera's exposure run: the one under way, or the last one.
 */
exposure_runs: Array<ExposureRun>, automation_hold?: AutomationHold,
/**
 * The current startup decision, without an operator token.
 */
recovery?: RecoveryReport,
/**
 * Manual actions, outstanding reviews and work in progress on reconnect.
 */
routines?: RoutineState, camera_loops: Array<CameraLoop>, guide_darks: GuideDarks,
/**
 * The guiding under way, or the last one.
 */
guiding: Guiding | null,
/**
 * What PSF Guard is to the rig, and what it plans.
 */
director: DirectorState,
/**
 * What watches the weather and the roof, and what it says.
 */
safety: SafetyState, sequences: Array<SavedSequence>, site_configured: boolean, } | { "type": "recovery", report: RecoveryReport, } | { "type": "automation", hold: AutomationHold | null, } | { "type": "device", device: DeviceSummary, } | { "type": "journal", entry: JournalEntry, } | { "type": "autofocus", run: AutofocusRun, } | { "type": "autofocus_triggers", triggers: Array<AutofocusTriggers>, } | { "type": "centering", centering: Centering, } | { "type": "polar_alignment", polar: PolarAlignment, } | { "type": "pointing_survey", survey: PointingSurvey, } | { "type": "camera_loop", preview: CameraLoop, } | { "type": "guide_darks", library: GuideDarks, } | { "type": "exposure_run", run: ExposureRun, } | { "type": "sequences", sequences: Array<SavedSequence>, } | { "type": "guiding", guiding: Guiding, } | { "type": "director", director: DirectorState, } | { "type": "safety", safety: SafetyState, } | { "type": "guide_step", step: GuideStep, rms: GuideRms | null, };

/**
 * The daemon's health.
 */
export type Health = { version: string, uptime_seconds: number, devices: number, };

/**
 * A compact, read-only status for desktop indicators. Counts include
 * both local camera runs and a running Guard plan. No target, paths,
 * operator, controller details or review tokens leave the rig here.
 */
export type Activity = { active: number, waiting: number, pausing: number, paused: number, finishing: number, equipment_busy: boolean, safety_hold: boolean, recovery: RecoveryPhase | null, checkpoint_at_ms: number | null, interrupted_at_ms: number | null, storage_fault: boolean, check_copy: boolean, };

export type AlertStatus = {
/**
 * A configured and running receiver worker.
 */
enabled: boolean, pending: number, sent: number, failed: number, dropped: number, last_sent_ms: number | null, last_attempt_ms: number | null,
/**
 * Static diagnosis or an HTTP status. Never a response body or URL.
 */
problem: string | null, testing: boolean, test_after_ms: number | null, test_ok: boolean | null, };

/**
 * What an account may do. Each role may do what the ones before it may.
 */
export type Role = "view" | "operate" | "configure";

/**
 * Who a client is to the daemon.
 */
export type Session = {
/**
 * Signed in at PSF Guard. Local sign-in and pairing stay on the rig.
 */
live?: boolean,
/**
 * Whether the daemon has accounts. Without any, it trusts its own
 * computer.
 */
accounts: boolean,
/**
 * The account's name, once signed in.
 */
name: string | null,
/**
 * None until signed in.
 */
role: Role | null, };

/**
 * The signed-in account's own browsers. `id` is independent of the cookie.
 */
export type SignedInDevice = { id: string, client: string, current: boolean, started_at_ms: number, ends_at_ms: number, };

/**
 * A request to sign in, with a password or with a [`PairingCode`].
 */
export type SignIn = { name: string, password: string, } | { code: string, };

/**
 * Signs one other device in to the account that asked for it, once.
 */
export type PairingCode = { code: string,
/**
 * How long it holds.
 */
seconds: number,
/**
 * Where another device reaches the daemon, such as
 * `http://192.168.1.20:7340/`. None if it serves this computer only.
 */
address: string | null, };

/**
 * Lossless on-disk format for local camera frames. Managed captures
 * always use the format expected by Guard.
 */
export type ImageFormat = "fits" | "xisf";

/**
 * The rig's equipment. A part that is not given is not in the rig.
 */
export type Setup = { image_format?: ImageFormat, rotator?: RotatorSetup, panel?: PanelSetup, power?: PowerSetup, clearance?: MountLimits,
/**
 * Simulated equipment of every kind, to try things out. Nothing else
 * may be given with it.
 */
simulate: boolean,
/**
 * Main telescope, independent of which driver supplies the camera.
 */
optics?: Optics, mount: MountSetup | null, main_camera: CameraSetup | null, guide_camera: CameraSetup | null,
/**
 * An absolute focuser.
 */
focuser: FocuserSetup | null,
/**
 * A filter wheel.
 */
filter_wheel: FilterWheelSetup | null, };

export type HorizonPoint = { azimuth: number, altitude: number, };

export type PierLimits = { east_min: number, east_max: number, west_min: number, west_max: number, };

export type MountLimits = { min_altitude: number, max_altitude: number, min_declination: number, max_declination: number,
/**
 * Rising azimuth east of north. Interpolate across 360° too.
 */
horizon: Array<HorizonPoint>,
/**
 * Hour-angle range of each physical pier side, when known.
 */
pier: PierLimits | null,
/**
 * A home path is an opaque controller action. Allow it only
 * when the operator has checked clearance for that path.
 */
home_clear: boolean,
/**
 * Allow the position the mount assumed at start.
 */
allow_assumed: boolean, };

export type RotatorTravel = { min_degrees: number, max_degrees: number,
/**
 * Increasing the mechanical angle decreases the sky angle.
 */
reversed: boolean, };

export type SkyAngle = { degrees: number, tolerance: number, };

export type FilterOffsets = { request: AutofocusRequest, focuser: DeviceId, wheel: DeviceId, slots: Array<string>, reference: number, enabled: boolean, estimates: Array<OffsetEstimate>, };

export type OffsetCommand = { "action": "measure", request: AutofocusRequest, reference: number, slot: number, pairs: number, } | { "action": "enable", camera: DeviceId, enabled: boolean, } | { "action": "clear", camera: DeviceId, };

export type OffsetWork = { "mode": "measure", reference: string, filter: string, pair: number, pairs: number, through: string, } | { "mode": "apply", reference: string, imaging_slot: number, steps: number, reference_position: number | null, };

export type OffsetEstimate = { slot: number, samples: Array<OffsetSample>,
/**
 * Median shift in steps. Positive means outward.
 */
steps: number,
/**
 * Sample standard deviation of the measured shifts in steps.
 */
scatter: number, };

export type OffsetSample = { at_ms: number, reference_position: number, filter_position: number, reference_hfr: number, filter_hfr: number, };

export type VerifyAngle = { started_at_ms: number, looks: number, };

export type RotatorSetup = {
/**
 * Both absent on a simulated rig.
 */
alpaca: AlpacaAddress | null, ascom?: AscomAddress, travel: RotatorTravel, };

export type RotatorState = { degrees: number, moving: boolean, travel: RotatorTravel, };

export type PowerSetup = { driver: PowerDriver, outputs: Array<PowerOutput>, };

export type PowerDriver = { "via": "simulator" } | { "via": "ascom", device: AscomAddress, } | { "via": "alpaca", device: AlpacaAddress, };

export type PowerOutput = { device: string, id: number, name: string, };

export type PowerChannel = { id: number, name: string, writable: boolean, min: number, max: number, step: number, value: number | null,
/**
 * Only two-state channels have an on/off reading.
 */
enabled: boolean | null,
/**
 * A single-use reference to this output's confirmed state. None for
 * unapproved, read-only, variable or unavailable channels.
 */
revision: string | null, };

export type PowerState = { name: string, channels: Array<PowerChannel>, };

export type PanelSetup = { "driver": "simulator" } | { "driver": "ofp2", serial: string, } | { "driver": "alpaca", device: AlpacaAddress, } | { "driver": "ascom", device: AscomAddress, };

export type CoverPosition = "absent" | "closed" | "moving" | "open" | "unknown" | "error";

export type LampState = "absent" | "off" | "changing" | "ready" | "unknown" | "error";

export type PanelState = { cover: CoverPosition, lamp: LampState, brightness: number | null, max_brightness: number | null, };

export type AlpacaAddress = {
/**
 * Host and port, without a path or credentials.
 */
address: string, number: number, };

export type MountSetup = { make: MountMake, connection: MountConnection,
/**
 * Where it stands, in degrees, north positive.
 */
latitude: number,
/**
 * In degrees, east positive.
 */
longitude: number,
/**
 * If the daemon dies and is not back after so many minutes, the mount
 * stops tracking. A slew is stopped at once. 5, if not given.
 */
stop_after_minutes: number, };

/**
 * Whose mount it is, which decides the language it speaks.
 */
export type MountMake = "zwo" | "ioptron" | "skywatcher" | "ten_micron" | "other";

/**
 * What a watchdog ends of a mount's motion.
 */
export type MountMotion = "slew" | "tracking";

/**
 * Where a mount is connected.
 */
export type MountConnection = { "by": "driver", driver: DriverChoice, } | { "by": "serial",
/**
 * Such as COM4 or /dev/ttyUSB0.
 */
port: string,
/**
 * Its rate, if it is not the make's usual one.
 */
baud: number | null, } | { "by": "network",
/**
 * Such as 192.168.1.40:8899.
 */
address: string, } | { "by": "simulated", };

/**
 * A Windows driver registered with ASCOM for the selected device class.
 */
export type AscomAddress = { prog_id: string, bits: number, };

export type DriverDialog = { class: DeviceClass, device: AscomAddress, };

/**
 * None on a part selects its native regain driver.
 */
export type DriverChoice = { "via": "ascom", device: AscomAddress, } | { "via": "alpaca", device: AlpacaAddress, } | { "via": "indi", address: string, device: string, };

export type Discovery = { "via": "ascom", } | { "via": "alpaca", address: string | null, } | { "via": "indi", address: string, };

export type FoundDriver = { class: DeviceClass, name: string, driver: DriverChoice, };

export type CameraSetup = { driver?: DriverChoice,
/**
 * Its name as the search lists it, such as "ZWO ASI2600MM Pro".
 */
model: string,
/**
 * Needed only to tell two cameras of one model apart.
 */
serial: string | null,
/**
 * Speaks to it over USB directly, without the maker's library.
 */
direct_usb: boolean, };

/**
 * Seiza's Hocus Focus 4 telescope class. The operator fixes it for the
 * optical train so a solution or a change of binning never switches it.
 */
export type StarProfile = "widefield" | "standard" | "longfocal";

/**
 * Optics and star measurements for the main camera. Filter names match the wheel exactly.
 */
export type Optics = { star_profile?: StarProfile, telescope: string | null, focal_length_mm: number | null, aperture_mm: number | null, bandpass_nm: { [key in string]: number }, };

export type FocuserSetup = { driver?: DriverChoice,
/**
 * Needed only when more than one is connected.
 */
serial: string | null,
/**
 * The way its moves end, to take up backlash.
 */
approach: FocusDirection,
/**
 * How far past the target, in steps, a move against the approach goes
 * before it comes back. 0 leaves backlash to the focuser itself.
 */
overshoot: number, };

export type FilterWheelSetup = { driver?: DriverChoice,
/**
 * Needed only when more than one is connected.
 */
serial: string | null,
/**
 * The filters' names, by slot.
 */
filters: Array<string>, };

/**
 * The setup as it stands.
 */
export type SetupState = {
/**
 * The daemon can start a local Windows driver host.
 */
ascom?: boolean, setup: Setup,
/**
 * Why it cannot be changed here. None if it can.
 */
fixed: string | null,
/**
 * What is wrong with it, so that the rig has none of it.
 */
problem: string | null, };

export type NamedSetup = { name: string, setup: Setup, };

export type SetupProfiles = { revision: number, profiles: Array<NamedSetup>, };

export type ProfileAction = { "kind": "create", setup: Setup, } | { "kind": "update", setup: Setup, } | { "kind": "remove", };

export type ProfileEdit = { revision: number, name: string, action: ProfileAction, };

/**
 * Both halves of the comparison that the operator approved.
 */
export type ProfileSwitch = { revision: number, name: string, current: Setup, saved: Setup, };

/**
 * What a search found on the computer.
 */
export type FoundEquipment = { cameras: Array<FoundCamera>,
/**
 * The serials of the ZWO EAFs.
 */
focusers: Array<string>,
/**
 * The serials of the ZWO EFWs.
 */
filter_wheels: Array<string>, serial_ports: Array<FoundPort>,
/**
 * What could not be looked for, and why.
 */
problems: Array<string>, };

/**
 * A camera the search found.
 */
export type FoundCamera = { model: string,
/**
 * Found over USB directly, not by the maker's library.
 */
direct_usb: boolean, };

/**
 * A serial port of the computer, with what is known of what is on it.
 */
export type FoundPort = { port: string, what: string, };

/**
 * The rig's tie to PSF Guard, and the plan that came by it.
 */
export type DirectorState = {
/**
 * Starts only at dusk, after fresh Guard, safety and equipment checks.
 */
nightly?: Nightly,
/**
 * None if the rig is not paired.
 */
link: DirectorLink | null, settings: DirectorSettings,
/**
 * The camera the plan is for: the one in the settings, or else the
 * one that looks through the most equipment. None if the rig has none.
 */
camera: DeviceId | null,
/**
 * The newest plan. It is kept when PSF Guard cannot be reached.
 */
plan: DirectorPlan | null,
/**
 * Why PSF Guard has no plan for the rig, in its own words.
 */
no_plan: string | null,
/**
 * The plan being carried out, or the last one that was.
 */
run: PlanRun | null,
/**
 * The plan's frames on their way to PSF Guard.
 */
uploads: FrameUploads, };

/**
 * A recurring schedule for one pairing. A hold applies to future starts.
 * The current run has its own Pause and Stop.
 */
export type Nightly = { id: string, suspended: boolean, next_start_ms: number | null, dawn_ms: number | null, last_start_ms: number | null, reason: string | null, };

export type NightlyCommand = { action: NightlyAction,
/**
 * Required for changes to an existing schedule.
 */
id?: string, };

export type NightlyAction = "enable" | "suspend" | "resume" | "cancel";

/**
 * The rig carrying out its plan, for one night.
 */
export type PlanRun = {
/**
 * Temporary limits on supporting work. Never restored after a restart.
 */
policy_holds?: Array<PolicyHold>, cloud?: CloudHold,
/**
 * In milliseconds since the Unix epoch.
 */
started_at_ms: number, stage: PlanStage,
/**
 * The frames taken since then.
 */
taken: number,
/**
 * The frame it is about to take, or takes.
 */
frame: PlanFrame | null,
/**
 * Run only once, on the filter of the next managed light.
 */
focus_next?: AutofocusRequest,
/**
 * The last selected target remains available during manual work.
 */
target?: PlanTarget, action_next?: PlanChange, };

export type PlanTarget = { id: string, name: string, };

/**
 * One intervention at a managed exposure boundary.
 */
export type PlanAction = "recenter" | "dither" | "flip" | "skip_target";

/**
 * Flip and Skip target apply to the displayed target only.
 */
export type PlanChange = { action: PlanAction, target_id?: string, };

export type PlanFrame = { goal_id: string, target: string, filter: string, seconds: number,
/**
 * The active assignment can differ from a newly refreshed plan.
 */
settings?: ExposureSettings, angle_degrees?: number, };

/**
 * How far a plan's run is.
 */
export type PlanStage = { "stage": "cooling", until_ms: number, } | { "stage": "working", step: PlanStep, } | { "stage": "waiting", reason: string,
/**
 * When it goes on, if that is known.
 */
until_ms: number | null, } | { "stage": "retrying", reason: string, at_ms: number, } | { "stage": "awaiting_flip", at_ms: number, } | { "stage": "pausing", } | { "stage": "paused", reason: string | null, } | { "stage": "stopping", } | { "stage": "finishing", } | { "stage": "stopped", reason: string, } | { "stage": "done", reason: string, };

export type PlanStep = "asking" | "unparking" | "centering" | "guiding" | "dithering" | "preparing" | "exposing";

/**
 * The plan's frames on their way to PSF Guard, counted since the daemon
 * started, but for those that wait.
 */
export type FrameUploads = {
/**
 * Absent for unlimited delivery.
 */
limit_kib_s?: number, waiting: number, sent: number,
/**
 * Those PSF Guard did not want. They stay on the rig.
 */
refused: number,
/**
 * Why they wait. None if they do not, or are being sent.
 */
problem: string | null, };

/**
 * Limit the local upload queue without altering a running plan.
 */
export type UploadLimit = {
/**
 * Binary kilobytes per second. Zero clears the limit.
 */
kib_per_second: number, };

/**
 * A pairing with one PSF Guard. The credential is not in it.
 */
export type DirectorLink = { address: string,
/**
 * Whether what goes there, the rig's credential included, is not
 * encrypted on a network.
 */
in_the_open: boolean,
/**
 * When it last answered, in milliseconds since the Unix epoch.
 */
reached_at_ms: number | null,
/**
 * What went wrong the last time. None if nothing did.
 */
problem: string | null,
/**
 * What it has been told of the rig's equipment.
 */
report: EquipmentReport, };

/**
 * A PSF Guard login allowed to use this rig. Only view and operate are
 * valid. Access can never exceed the user's current Guard role.
 */
export type LiveGrant = { username: string, role: Role, };

/**
 * Scoped to one pairing. Only a local configurator may see or edit it.
 */
export type LiveAccess = { client_id: string, users: Array<LiveGrant>, };

export type LiveStatus = { access: LiveAccess | null, url: string | null, connected: boolean, problem: string | null, };

/**
 * Whether PSF Guard plans for the equipment the rig has.
 */
export type EquipmentReport = { "standing": "waiting", reason: string, } | { "standing": "taken", } | { "standing": "offered", };

/**
 * What the rig needs to know to run plans, which no plan says.
 */
export type DirectorSettings = {
/**
 * Use timed mount offsets on a rig without a guide camera.
 */
mount_dither?: MountDither,
/**
 * Pause and park on sustained loss of stars, guiding or plate solutions.
 */
cloud_guard?: boolean, cooling?: RunCooling,
/**
 * The camera plans are for. None takes the one that looks through the
 * most equipment.
 */
camera: DeviceId | null,
/**
 * The name of the filter in front of a camera without a filter wheel.
 * None says there is no filter.
 */
filter: string | null,
/**
 * The gain for exposures whose plan leaves it to the camera.
 */
gain: number | null,
/**
 * The offset for exposures whose plan leaves it to the camera.
 */
offset: number | null,
/**
 * How frames are guided, and how often PSF Guard is to plan a dither.
 * Leave this out when using a mount dither.
 */
guide: RunGuiding | null,
/**
 * How the mount changes sides at the meridian. None never flips it.
 */
flip: MeridianFlip | null,
/**
 * The exposure of the frames to centre targets with, in seconds.
 */
center_seconds: number,
/**
 * Frames are taken while the Sun is at least this many degrees below
 * the horizon.
 */
sun_below_degrees: number,
/**
 * Whether the mount parks once the night is over.
 */
park: boolean,
/**
 * Whether a plan goes on by itself when the daemon is back after a
 * crash or a restart, for as long as its night lasts.
 */
resume: boolean,
/**
 * Whether the frames are sent to PSF Guard.
 */
upload: boolean, };

/**
 * What PSF Guard wants of the rig, for the day from when it was made.
 */
export type DirectorPlan = {
/**
 * Another one whenever anything in the plan changed.
 */
revision: string,
/**
 * In milliseconds since the Unix epoch.
 */
issued_at_ms: number, expires_at_ms: number,
/**
 * The most wanted first.
 */
goals: Array<PlannedGoal>,
/**
 * What PSF Guard left out, and why, in its own words.
 */
left_out: Array<string>, };

/**
 * What a source of safety is.
 */
export type SafetyKind = "monitor" | "limit" | "roof";

export type SafetyMetric = "wind_speed" | "wind_gust" | "humidity" | "cloud_cover" | "rain_rate" | "low_temperature" | "high_temperature" | "sun_altitude" | "disk_free";

export type SafetyLimit = { metric: SafetyMetric, threshold: number, };

export type SafetySample = { limit: SafetyLimit, value: number,
/**
 * How old the observation was at the start of this request.
 */
age_seconds: number, };

/**
 * What the rig does once a source no longer says it is safe. Each does
 * what the ones before it do, too.
 */
export type SafetyResponse = "hold" | "stop" | "park" | "close";

/**
 * How a source is asked, and what it takes to believe it.
 */
export type SafetyTiming = {
/**
 * From one check to the next, in seconds.
 */
poll_seconds: number,
/**
 * How long one request may take.
 */
timeout_seconds: number,
/**
 * How often a request that fails is sent in one check.
 */
attempts: number,
/**
 * So many failed checks in a row are unsafe.
 */
failed_checks: number,
/**
 * So many unsafe readings in a row are unsafe.
 */
unsafe_readings: number,
/**
 * So many safe readings in a row are safe again.
 */
safe_readings: number,
/**
 * How long a safe reading holds, from when it was asked for.
 */
max_age_seconds: number,
/**
 * How long it has to go on being safe as well.
 */
hold_seconds: number, };

/**
 * One device that says whether it is safe.
 */
export type SafetySource = { limit?: SafetyLimit,
/**
 * What it is called. No two have the same name.
 */
name: string, kind: SafetyKind,
/**
 * Where its Alpaca server answers, such as http://192.168.1.30:11111.
 */
address: string,
/**
 * Its number among the server's devices of this kind, from 0.
 */
device: number,
/**
 * One that is not is not asked, and does not count.
 */
enabled: boolean,
/**
 * Asks the server to connect the device if it is not connected. Leave
 * it off for a device that others look after. It is never disconnected.
 */
connect: boolean, response: SafetyResponse,
/**
 * The telescope fits under the roof wherever it points, so the mount
 * may move whatever the roof does. Only for a roof.
 */
clears: boolean,
/**
 * The daemon may close it: when a source asks for that or a person
 * does, at the end of a plan's night, and when the daemon dies.
 */
closes: boolean,
/**
 * An operator at the rig console may request an attended opening.
 */
opens?: boolean,
/**
 * Permit an attended start of integrated telescope following.
 */
follows?: boolean,
/**
 * It is a simulator, so a simulated mount may say that nothing is in
 * its way. Only for a roof.
 */
simulated: boolean,
/**
 * The usual for its kind, if not given.
 */
timing: SafetyTiming | null, };

/**
 * All that watches over the rig.
 */
export type SafetySettings = {
/**
 * Optional gradual warm-up during an operator's normal shutdown.
 */
warm_up?: WarmUp,
/**
 * Every one that is enabled has to be safe.
 */
sources: Array<SafetySource>,
/**
 * A plan goes on once it has been safe again for so many minutes.
 */
resume_minutes: number, };

/**
 * How a roof stands, as it says itself.
 */
export type RoofState = "open" | "closed" | "opening" | "closing" | "error";

/**
 * What a source last said.
 */
export type SafetyReading = { sample?: SafetySample, safe: boolean,
/**
 * Only from a roof. It is safe while it is open.
 */
roof: RoofState | null, };

/**
 * How far a source is believed.
 */
export type SafetyPhase = "unknown" | "confirming" | "safe" | "grace" | "doubtful" | "unsafe" | "stale" | "faulted";

/**
 * How one source stands.
 */
export type SafetySourceState = { network?: NetworkLink, limit?: SafetyLimit, name: string, kind: SafetyKind, response: SafetyResponse, enabled: boolean,
/**
 * The daemon may close this roof.
 */
closes: boolean,
/**
 * An operator at the rig console may request an attended opening.
 */
opens?: boolean,
/**
 * Permit an attended start of integrated telescope following.
 */
follows?: boolean,
/**
 * Independent telemetry for an integrated dome controller.
 */
dome?: DomeStatus,
/**
 * It counts as unsafe for a drill, whatever it says.
 */
drill: boolean, phase: SafetyPhase,
/**
 * Whether it lets the rig take frames, by what it says alone.
 */
permits: boolean, reason: string, reading: SafetyReading | null,
/**
 * When it was last asked with success, and when a safe reading was last
 * asked for, in milliseconds since the Unix epoch.
 */
answered_at_ms: number | null, safe_at_ms: number | null,
/**
 * So many in a row.
 */
failed_checks: number, unsafe_readings: number, safe_readings: number,
/**
 * Someone answers for it until then, whatever it says.
 */
overridden_until_ms: number | null, };

/**
 * What all sources together say.
 */
export type SafetyVerdict = { "is": "unwatched", } | { "is": "safe", } | { "is": "settling", until_ms: number, } | { "is": "unsafe", reason: string, };

/**
 * The rig's safety.
 */
export type SafetyState = {
/**
 * Local clearance at the mount's current position.
 */
mount_limit?: string,
/**
 * An incomplete rehearsal holds lights until the operator checks the rig.
 */
rehearsal?: FlipReport, verdict: SafetyVerdict, sources: Array<SafetySourceState>,
/**
 * Why the mount may not move, for the roof's sake.
 */
blocked: string | null,
/**
 * The rig is being stopped or parked, or a roof is moving.
 */
acting: boolean,
/**
 * How far that is.
 */
step: SafetyStep | null,
/**
 * What did not work of it the last time, until it does.
 */
trouble: string | null, };

/**
 * What the daemon did with the equipment for its safety.
 */
export type SafetyAction = "stopped" | "parked" | "closed";

/**
 * Why the daemon saw to the equipment.
 */
export type SafetyCause = "unsafe" | "asked" | "dawn" | "drill";

/**
 * What is being done with the equipment for its safety.
 */
export type SafetyStep = "warming" | "stopping" | "parking" | "opening" | "closing" | "waiting";

/**
 * Fresh checks for the rig operator. A confirmation expires in seconds.
 */
export type RoofCheck = { roof: string, weather: Array<string>, parked: Array<string>, simulated: boolean, confirmation: string, expires_ms: number, };

/**
 * A description only. Arguments and permissions never survive as commands.
 */
export type RigAction = "power" | "cover" | "lamp" | "rotate" | "slew" | "abort" | "tracking" | "park" | "unpark" | "find_home" | "set_home" | "confirm_position" | "pulse_guide" | "retry_save" | "expose" | "set_camera" | "cool" | "cooler_off" | "move_focuser" | "select_filter" | "open_roof" | "dome_follow";

export type OutputReading = { id: number, name: string, value: number | null, enabled: boolean | null, };

/**
 * Only readings that matter when identifying or checking a device.
 * No credentials, power revisions, lease owners or cached pixels.
 */
export type EquipmentReading = { "class": "camera", model: string | null, width: number, height: number, busy: boolean | null, can_abort: boolean | null, temperature_at_ms: number | null, gain: number | null, offset: number | null, temperature_c: number | null, target_c: number | null, } | { "class": "mount", model: string | null, ra_hours: number, dec_degrees: number, position_state: PositionState, tracking: boolean, parked: boolean, slewing: boolean, } | { "class": "focuser", position: number, moving: boolean, } | { "class": "filter_wheel", slot: number | null, filter: string | null, moving: boolean, } | { "class": "rotator", degrees: number, moving: boolean, } | { "class": "cover_calibrator", cover: CoverPosition, lamp: LampState, brightness: number | null, } | { "class": "switch", channels: Array<OutputReading>, };

export type EquipmentMark = { id: DeviceId, name: string, class: DeviceClass, backend: Backend, connected: boolean, observed_ms: number | null, reading: EquipmentReading | null, operation: RigAction | null, owner: string | null, since_ms: number | null, };

export type ShutterMark = { name: string, observed_ms: number | null, state: RoofState | null, dome?: DomeStatus, };

export type FrameMark = { image_type: ImageType, filter: string | null, seconds: number | null, };

/**
 * Pending work at the recorded boundary. Focus and actions are queued
 * independently and may not apply to a calibration frame.
 */
export type WorkMark = { frame: FrameMark | null, focus: boolean, action: PlanAction | null, };

export type RunMark = {
/**
 * The saved intent survives a restart. A guide lock or shift does
 * not. Re-derive it from the verified table before another light.
 */
follow_until_ms?: number, target?: string, total?: number, work?: WorkMark, camera: DeviceId, started_at_ms: number, stage: ExposureStage, saved: number, next_step: number | null, tracking: boolean, };

export type PlanMark = { work?: WorkMark, started_at_ms: number, stage: PlanStage, target: string | null, saved: number, };

/**
 * One coherent, bounded sample. The journal may be ahead of this sample.
 */
export type RigCheckpoint = {
/**
 * Whole seconds from the OS. Old journals and unsupported hosts omit it.
 */
uptime_seconds?: number, version: number, session: string, setup: string, first_seq: number, started_ms: number, through: number, at_ms: number, clean: boolean, devices: Array<EquipmentMark>, shutters: Array<ShutterMark>, runs: Array<RunMark>, plan: PlanMark | null, };

/**
 * How the OS clock and the sample times fit together. This says nothing
 * about power to a camera or whether a mount still has a reference.
 */
export type RestartKind = "same_boot" | "likely_reboot" | "clock_mismatch";

/**
 * An issued operation without conclusive completion evidence.
 */
export type Unfinished = { issued: number, at_ms: number, device: string, action: RigAction, };

/**
 * A task can be between successful commands when the process stops.
 * Its last recorded step is evidence, never an instruction to repeat it.
 */
export type RecoveryTask = { "kind": "autofocus", start_position: number, } | { "kind": "centering", } | { "kind": "guiding", } | { "kind": "polar", stage: PolarStage, } | { "kind": "survey", stage: SurveyStage, } | { "kind": "flip", stage: FlipStage, };

/**
 * Start and latest step use journal time, independent of the heartbeat.
 */
export type InterruptedTask = { seq: number, at_ms: number, started_at_ms: number, camera: DeviceId, device: DeviceId, task: RecoveryTask, };

/**
 * The final journal commit beyond the last sample can be newer than
 * the device readings. Sequence, not wall time, orders commits.
 */
export type RecoveryEvent = { seq: number, at_ms: number,
/**
 * Highest clock reading among events beyond the sample.
 */
latest_ms: number, };

/**
 * The last unresolved checkpoint survives another process loss.
 */
export type RecoveryPoint = { previous: RigCheckpoint, restarts: number,
/**
 * A missing or unreadable sample cannot establish equipment identity.
 */
incomplete: boolean, interrupted: Array<Unfinished>, tasks?: Array<InterruptedTask>, last_write?: RecoveryEvent,
/**
 * Latest startup or setup switch that ended before a first sample.
 */
interrupted_start?: RecoveryEvent, };

/**
 * Blocked requires a correction. Review requires acceptance of fresh
 * readings. Neither permits a plan, a saved frame or a scheduled start.
 */
export type RecoveryPhase = "ready" | "checking" | "blocked" | "review" | "verified";

export type EquipmentCheck = { current: EquipmentMark, blocked: boolean, notes: Array<string>, };

/**
 * A protective command sent once. Verification always uses later polls.
 */
export type ProtectiveAction = { device: DeviceId, action: RigAction, at_ms: number, problem: string | null, };

export type LastReceipt = { camera: DeviceId, issued: number, at_ms: number, };

export type CopyMark = { issued: number, at_ms: number, };

/**
 * Only the decision and human-readable reasons are journalled. A review
 * token cannot be recovered from the log or reused after a restart.
 */
export type RecoveryDecision = { session: string, previous_at_ms: number, phase: RecoveryPhase, notes: Array<string>, actor: CommandActor | null, accepted: boolean, };

export type RecoveryReport = {
/**
 * Comparison at startup, kept separate from later rechecks.
 */
restart?: RestartKind, session: string, started_ms: number, checkpoint_at_ms: number | null, fault: string | null, origin: RecoveryPoint | null,
/**
 * Unfinished runs as rebuilt at startup, including receipts committed
 * after the last sample. Keep this separate from the original evidence.
 */
runs: Array<RunMark>,
/**
 * The plan as reopened from its own durable record. A sampled frame
 * can describe a past exposure without predicting what Guard picks.
 */
plan?: PlanMark, receipts: Array<LastReceipt>,
/**
 * An acknowledged copy with a durable removal intent but no result.
 * Only an operator can determine what happened. No deletion is replayed.
 */
interrupted_copy?: CopyMark, phase: RecoveryPhase, checked_at_ms: number | null, notes: Array<string>, devices: Array<EquipmentCheck>, shutters: Array<ShutterMark>, actions: Array<ProtectiveAction>, review: string | null, accepted: boolean, };

/**
 * Integrated following belongs to the controller. Capture never
 * computes a dome azimuth from telescope coordinates.
 */
export type DomePhase = "checking" | "unsupported" | "unknown" | "off" | "external" | "starting" | "following" | "stopping" | "interrupted" | "unconfirmed";

export type DomeStatus = { phase: DomePhase, observed_ms: number | null, slaved: boolean | null, moving: boolean | null, problem: string | null, };

export type FollowCheck = { dome: string, mount: string, weather: Array<string>, simulated: boolean, confirmation: string, expires_ms: number, };

/**
 * Has a source count as unsafe until the rig has done what it asks for.
 */
export type SafetyDrill = {
/**
 * The source's name.
 */
source: string, };

/**
 * Answers for a source for a while, or no longer.
 */
export type SafetyOverride = {
/**
 * The source's name.
 */
source: string,
/**
 * From now on, up to 720. 0 ends it.
 */
minutes: number, };

/**
 * What one request to a source came to. It does not count for safety.
 */
export type SafetyTest = { reading: SafetyReading | null,
/**
 * Why there is no reading.
 */
problem: string | null, milliseconds: number, };

/**
 * How a plan is started.
 */
export type PlanStart = {
/**
 * Someone stays with the rig tonight and watches the weather and the
 * roof. Without it, a plan only starts if a safety source does.
 */
attended: boolean, };

/**
 * So many frames of one kind of one target.
 */
export type PlannedGoal = { id: string, project: string, target: string,
/**
 * In J2000. Where a comet is in the middle of the plan.
 */
ra_hours: number, dec_degrees: number,
/**
 * Whether it moves among the stars.
 */
moves: boolean, angle_degrees?: number, filter: string, seconds: number, bin?: number, readout_mode?: number, gain: number | null, offset: number | null,
/**
 * How many frames are wanted, how many of those PSF Guard has accepted,
 * and how many it has yet to judge.
 */
wanted: number, accepted: number, pending: number,
/**
 * Why this rig cannot take them. None if it can.
 */
problem: string | null, };

/**
 * Pairs the rig with a PSF Guard.
 */
export type DirectorPairing = {
/**
 * Where it answers, such as http://192.168.1.30:3000.
 */
address: string,
/**
 * The code it gives for this rig, good for an hour and one use.
 */
code: string, };
