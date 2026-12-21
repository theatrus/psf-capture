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
export type Backend = "regain" | "ascom" | "alpaca" | "simulator";

/**
 * Whether the daemon can talk to the device.
 */
export type Connection = { "state": "connecting" } | { "state": "connected" } | { "state": "faulted", reason: string, } | { "state": "lost", reason: string, };

/**
 * One device as the console lists it.
 */
export type DeviceSummary = { id: DeviceId, class: DeviceClass, name: string, backend: Backend, connection: Connection, 
/**
 * The command the device is running now. Its state is not read
 * meanwhile. Another command waits for this one to end; an abort ends
 * it early.
 */
running: DeviceCommand | null, 
/**
 * The last state read, if any read has answered.
 */
state: DeviceState | null, 
/**
 * How long ago `state` was read, in milliseconds. A state that stops
 * refreshing is stale, and a safety check counts it as unsafe.
 */
age_ms: number | null, };

export type DeviceState = { "class": "mount" } & MountState | { "class": "camera" } & CameraState | { "class": "focuser" } & FocuserState | { "class": "filter_wheel" } & FilterWheelState;

/**
 * The way a focuser moves: outward is toward higher positions.
 */
export type FocusDirection = "inward" | "outward";

export type FocuserState = { position: number, max_position: number, moving: boolean, temperature_c: number | null, 
/**
 * The direction of the last move's final leg. None until a move has
 * finished since the daemon connected, or after a move failed: the
 * slack in the drive is then on an unknown side.
 */
last_direction: FocusDirection | null, 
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
 * How far a mount's reported position can be trusted. regain's mount
 * worker keeps it; see regain's `docs/mounts.md`.
 */
export type PositionState = "known" | "assumed" | "unknown";

export type PierSide = "east" | "west";

export type MountState = { ra_hours: number, dec_degrees: number, position_state: PositionState, pier_side: PierSide | null, tracking: boolean, slewing: boolean, parked: boolean, at_home: boolean, 
/**
 * A fault the mount latched; motion is refused until it reconnects.
 */
fault: string | null, };

export type CameraState = { width: number, height: number, 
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
 * A frame a camera took.
 */
export type FrameSummary = { 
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
 * How measuring a frame ended.
 */
export type FrameAnalysis = { "result": "done", sequence: number, stats: FrameStats, } | { "result": "failed", sequence: number, reason: string, };

/**
 * What was measured on a frame.
 */
export type FrameStats = { mean_adu: number, max_adu: number, 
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
 * The brightest stars, brightest first, at most a hundred.
 */
stars: Array<StarSummary>, };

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
 * How far from here the camera's mount said it pointed. None if it
 * has no mount, or the mount's position was unknown.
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
export type ImageType = "light" | "dark" | "flat" | "bias";

/**
 * A command for one device. The daemon runs it through the device's
 * owner, the only code that talks to the device.
 */
export type DeviceCommand = { "command": "slew", ra_hours: number, dec_degrees: number, } | { "command": "abort", } | { "command": "tracking", enabled: boolean, } | { "command": "park", } | { "command": "unpark", } | { "command": "expose", seconds: number, 
/**
 * What the frame is of. A light, if not given.
 */
image_type: ImageType, 
/**
 * Save the frame as a FITS file. The exposure is not done until
 * the file is on the disk. Yes, if not given.
 */
save: boolean, } | { "command": "move_focuser", position: number, } | { "command": "select_filter", slot: number, };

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

export type JournalRecord = { "kind": "started", version: string, } | { "kind": "stopping", } | { "kind": "device_added", class: DeviceClass, name: string, backend: Backend, } | { "kind": "command_issued", command: DeviceCommand, } | { "kind": "command_finished", issued: number, outcome: Outcome, } | { "kind": "frame_saved", issued: number, 
/**
 * The file, inside the image folder.
 */
file: string, bytes: number, 
/**
 * The file's SHA-256, in hex.
 */
sha256: string, } | { "kind": "connection_changed", connection: Connection, };

/**
 * What the event stream carries. Each event has the rig's version, which
 * rises by one with every event; a client that reconnects names the last
 * version it saw and gets what it missed, or a fresh snapshot.
 */
export type RigEvent = { version: number, } & ({ "type": "snapshot", devices: Array<DeviceSummary>, } | { "type": "device", device: DeviceSummary, } | { "type": "journal", entry: JournalEntry, });

export type EventKind = { "type": "snapshot", devices: Array<DeviceSummary>, } | { "type": "device", device: DeviceSummary, } | { "type": "journal", entry: JournalEntry, };

/**
 * The daemon's health.
 */
export type Health = { version: string, uptime_seconds: number, devices: number, };

/**
 * What an account may do. Each role may do what the ones before it may.
 */
export type Role = "view" | "operate" | "configure";

/**
 * Who a client is to the daemon.
 */
export type Session = { 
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
