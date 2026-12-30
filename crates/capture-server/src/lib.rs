//! PSF Capture's HTTP API, under `/api/v1`.
//!
//! Every response comes in PSF Guard's envelope:
//! `{"success": bool, "data": ..., "error": "...", "code": "..."}`. A
//! device call that did not succeed names its kind in `code` (`rejected`,
//! `failed`, `aborted`, `lost` or `uncertain`), with an HTTP status for each.
//!
//! | Route | |
//! |---|---|
//! | `GET /api/v1/session` | Who you are to the daemon |
//! | `POST /api/v1/session` | Sign in, with a password or a pairing code |
//! | `POST /api/v1/session/pairing` | Make a code that signs another device in |
//! | `DELETE /api/v1/session` | Sign out |
//! | `GET /api/v1/session/devices` | List this account's signed-in browsers |
//! | `DELETE /api/v1/session/devices/{id}` | End one other browser session |
//! | `GET /api/v1/health` | Version, uptime and device count |
//! | `GET /api/v1/activity` | Run counts, safety and restart status for local indicators |
//! | `GET /api/v1/timings?setup=` | Measured operation times, samples and planning estimates |
//! | `GET /api/v1/report` | Read-only rig checks without addresses, paths or raw driver messages |
//! | `GET /api/v1/devices` | Every device with its last state |
//! | `GET /api/v1/devices/{id}` | One device |
//! | `POST /api/v1/devices/{id}/commands` | Run a command; returns the device after it. A light may have to wait for autofocus first |
//! | `GET /api/v1/devices/{id}/frames/{run}-{sequence}` | A camera's newest frame, as a stretched JPEG |
//! | `GET /api/v1/autofocus` | The autofocus run under way, or the last one |
//! | `POST /api/v1/autofocus` | Start a run; the event stream carries its progress |
//! | `POST /api/v1/autofocus/backlash` | Measure paired focuser sweeps and restore the starting position |
//! | `POST /api/v1/autofocus/cancel` | End the run and put the focuser back |
//! | `GET /api/v1/autofocus/files` | List focus folders, recorded sizes and protection. Page with before |
//! | `POST /api/v1/autofocus/files` | Protect, preview or remove verified focus frames. Configure only |
//! | `GET /api/v1/autofocus/offsets` | Filter references, paired samples and estimates |
//! | `POST /api/v1/autofocus/offsets` | Measure, enable, disable or clear filter offsets |
//! | `GET /api/v1/autofocus/triggers` | When runs start by themselves, for each camera that has any |
//! | `PUT /api/v1/autofocus/triggers` | Set that for one camera |
//! | `POST /api/v1/refraction` | Estimate optical refraction for an altitude or a target. No movement. |
//! | `GET /api/v1/targets?name=` | What a name may mean, the likeliest first |
//! | `GET /api/v1/survey` | Current or last pointing survey |
//! | `GET /api/v1/survey/model` | Refit a completed survey without changing it |
//! | `POST /api/v1/survey/check` | Preview the grid without moving |
//! | `POST /api/v1/survey` | Start or stop the reviewed survey |
//! | `GET /api/v1/polar` | Current or last polar alignment |
//! | `POST /api/v1/polar` | Start, finish or stop an attended alignment |
//! | `GET /api/v1/centering` | The centring under way, or the last one |
//! | `POST /api/v1/centering` | Centre a target; the event stream carries its progress |
//! | `POST /api/v1/flip` | Preview, start, stop or acknowledge an attended flip. Safety carries progress. |
//! | `POST /api/v1/centering/verify` | Verify a hand rotation with another plate solve |
//! | `POST /api/v1/centering/cancel` | End it and stop the mount |
//! | `POST /api/v1/guiding/assistant` | Measure guide drift and optional Dec backlash |
//! | `GET /api/v1/guiding/darks` | Guide masters, settings and build progress |
//! | `GET /api/v1/guiding/darks/{id}/preview` | Verified master or native crop |
//! | `POST /api/v1/guiding/darks` | Build, cancel, select or discard a guide dark |
//! | `GET /api/v1/guiding/star/{camera}` | One guide frame with its star and pixel profile |
//! | `GET /api/v1/guiding` | The guiding under way, or the last one, with its newest steps |
//! | `POST /api/v1/guiding` | Guide; the event stream carries its progress |
//! | `POST /api/v1/guiding/dither` | Move the star's place at random, by up to so many `pixels` |
//! | `POST /api/v1/guiding/stop` | End it |
//! | `GET /api/v1/automation` | The current equipment hold, if any |
//! | `POST /api/v1/automation/reservations` | Reserve a device and pause runs that need it |
//! | `POST /api/v1/automation/reservations/release` | Release that device, leaving the runs paused |
//! | `POST /api/v1/automation/policies` | Pause one automatic rule for this run |
//! | `POST /api/v1/automation/policies/release` | Resume one paused rule by ID |
//! | `POST /api/v1/automation/hold` | Hold all runs and the plan. Set interrupt to stop scheduled exposures |
//! | `POST /api/v1/automation/release` | Release the hold identified by since_ms. Each run stays paused |
//! | `GET /api/v1/routines` | Named routines, duty owners, active and recent results |
//! | `PUT /api/v1/routines` | Check and replace the routine list using its current revision |
//! | `POST /api/v1/routines/check` | Check an edit without saving it |
//! | `POST /api/v1/routines/start` | Run a saved routine once |
//! | `POST /api/v1/routines/cancel` | Cancel the specified invocation |
//! | `POST /api/v1/routines/ack` | Acknowledge an interrupted routine after inspecting the equipment |
//! | `GET /api/v1/sequences` | List saved sequences |
//! | `PUT /api/v1/sequences` | Save or replace a named sequence |
//! | `DELETE /api/v1/sequences/{name}` | Delete a saved sequence |
//! | `GET /api/v1/loops` | Each camera's last preview loop |
//! | `POST /api/v1/loops` | Repeat unsaved test exposures |
//! | `DELETE /api/v1/loops/{camera}` | End a loop after its current frame |
//! | `GET /api/v1/exposures` | Each camera's exposure run: the one under way, or the last one |
//! | `POST /api/v1/exposures` | Start a run; the event stream carries its progress |
//! | `POST /api/v1/exposures/check` | Preview a run without issuing commands (View) |
//! | `POST /api/v1/exposures/{camera}/action` | Queue a recenter, dither or flip before the next light |
//! | `DELETE /api/v1/exposures/{camera}/action` | Remove the queued action |
//! | `POST /api/v1/exposures/{camera}/focus` | Queue one autofocus sweep before the next light |
//! | `DELETE /api/v1/exposures/{camera}/focus` | Remove a queued sweep |
//! | `POST /api/v1/exposures/{camera}/pause` | Pause it after the frame under way |
//! | `POST /api/v1/exposures/{camera}/resume` | Go on with it |
//! | `POST /api/v1/exposures/{camera}/step` | Take one frame from pause |
//! | `POST /api/v1/exposures/{camera}/end` | End it after the frame under way |
//! | `GET /api/v1/recovery` | Checkpoints, last receipts and restart checks |
//! | `POST /api/v1/recovery/check` | Read equipment again from the rig console |
//! | `POST /api/v1/recovery/confirm` | Accept unchanged, verified readings from the rig console |
//! | `GET /api/v1/alerts` | Delivery health without credentials or network addresses |
//! | `POST /api/v1/alerts/test` | Queue one test alert from a configure session on the console |
//! | `GET /api/v1/setup` | Which equipment the rig has; needs the configure role |
//! | `PUT /api/v1/setup` | Change it. The daemon then connects the new rig, which ends this one's event stream |
//! | `GET /api/v1/setup/profiles` | List named setups for comparison. Configure role only |
//! | `PUT /api/v1/setup/profiles` | Create, update or remove a named setup without reconnecting |
//! | `POST /api/v1/setup/switch` | Recheck a comparison and connect the saved setup when idle |
//! | `POST /api/v1/setup/search` | Look for equipment that could be in it |
//! | `POST /api/v1/setup/discover` | Find available drivers for Setup. Configure role only |
//! | `GET /api/v1/live` | Live connection and grants. Configure role only |
//! | `PUT /api/v1/live` | Replace Live grants for this pairing. Local configure session only |
//! | `POST /api/v1/setup/dialog` | Open the installed driver's setup dialog on the rig. Configure role only |
//! | `GET /api/v1/director` | Whether the rig is paired with PSF Guard, and what that plans |
//! | `POST /api/v1/director/pair` | Pair it, with a code from PSF Guard; needs the configure role |
//! | `POST /api/v1/director/unpair` | Forget that; needs the configure role |
//! | `PUT /api/v1/director/upload-limit` | Limit the active queue in KiB/s, zero for unlimited. Configure only |
//! | `PUT /api/v1/director/settings` | Set what plans need to know of the rig; needs the configure role |
//! | `POST /api/v1/director/refresh` | Ask PSF Guard for the plan now |
//! | `POST /api/v1/director/nightly` | Enable, suspend, resume or cancel future dusk starts. Enabling and resuming require Configure |
//! | `POST /api/v1/director/start` | Carry the plan out, for one night. Unless a safety source watches the rig, `attended` has to say that someone stays with it |
//! | `POST /api/v1/director/pause` | Pause after the active frame |
//! | `POST /api/v1/director/resume` | Check the rig and resume the plan |
//! | `POST /api/v1/director/action` | Queue a dither, recenter, timed flip or target skip |
//! | `DELETE /api/v1/director/action` | Withdraw the pending plan action |
//! | `POST /api/v1/director/focus` | Queue autofocus before the next managed light |
//! | `DELETE /api/v1/director/focus` | Remove the queued plan focus |
//! | `POST /api/v1/director/stop` | Stop that after the frame under way |
//! | `GET /api/v1/safety` | What watches the weather and the roof, and what it says |
//! | `POST /api/v1/safety/override` | Temporarily answer for one source. Interactive rig console only |
//! | `POST /api/v1/safety/follow/check` | Review weather, mount and open shutter. Configure session on the rig console |
//! | `POST /api/v1/safety/follow` | Start integrated following once. Configure session on the rig console |
//! | `POST /api/v1/safety/follow/end` | End our own dome following. Configure session on the rig console |
//! | `POST /api/v1/safety/follow/clear` | Acknowledge a confirmed idle dome. Configure session on the rig console |
//! | `POST /api/v1/safety/open/check` | Check weather, shutter and clearance for one roof. Configure session on the rig console |
//! | `POST /api/v1/safety/open` | Confirm an attended opening once. Configure session on the rig console |
//! | `POST /api/v1/safety/close` | Stop everything, park the mount and close the roof. Returns at once |
//! | `POST /api/v1/safety/shutdown` | End the plan and every run, do the same, and end the cooling |
//! | `POST /api/v1/safety/drill` | Have a source count as unsafe until the rig has done what it asks for, which is real |
//! | `GET /api/v1/safety/settings` | The sources, with their addresses; needs the configure role |
//! | `PUT /api/v1/safety/settings` | Change them; needs the configure role |
//! | `POST /api/v1/safety/test` | Ask a source once, which counts for nothing; needs the configure role |
//! | `POST /api/v1/stop` | Abort what every mount, focuser and camera is doing, and stop a roof that is being closed |
//! | `GET /api/v1/storage` | Local Guard retention and interrupted cleanup |
//! | `POST /api/v1/storage` | Set the age, review, remove confirmed copies or recheck a prior attempt at the rig |
//! | `GET /api/v1/captures?camera=&before=&limit=` | Saved frames, newest first |
//! | `GET /api/v1/captures/{id}` | A saved frame and its measurements by exposure command ID |
//! | `GET /api/v1/captures/{id}/stack` | Register matching saved lights through this exposure |
//! | `GET /api/v1/captures/{id}/check` | Check the file against its receipt and metadata |
//! | `GET /api/v1/captures/{id}/preview` | Verified preview of that file |
//! | `GET /api/v1/journal?before=&limit=` | Journal entries, newest first |
//! | `GET /api/v1/log?after=&level=&limit=` | The daemon's newest log lines, oldest first; needs the operate role |
//! | `GET /api/v1/events` | The event stream (Server-Sent Events) |
//! | `POST /api/mcp` | All of it as tools for an agent (MCP) |
//! | `GET /` | The console |
//!
//! The event stream sends a snapshot of the rig, then each change.
//! Each event's ID is the rig's version; a client that reconnects with
//! `Last-Event-ID` is sent what it missed, or a fresh snapshot if it fell
//! too far behind. A quiet stream sends a named `heartbeat` every five
//! seconds without changing the last event ID.
//!
//! The same IDs name frames. `run` is the part of an event's ID before the
//! dash, and `sequence` comes from the camera's `last_frame`. A frame never
//! changes, so browsers may keep it.
//!
//! A command that a browser sends for another site's page is refused, so a
//! page open elsewhere cannot move the rig.
//!
//! Reading needs the view role, what is marked so the configure role, and
//! everything else the operate role; see [`access`]. A request without a
//! session gets 401 `signed_out`, and one whose role falls short gets 403
//! `forbidden`.

use access::Access;
use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, Query, Request, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{any_service, get, post, put};
use axum::{Json, Router};
use capture_astro::Names;
use capture_device::{DeviceError, Rig};
use capture_director::Director;
use capture_focus::Autofocus;
use capture_guide::Guider;
use capture_pointing::Pointing;
use capture_safety::Safety;
use capture_session::ExposureRuns;
use capture_types::{
    AutofocusRequest, AutofocusRun, AutofocusTriggers, Centering, CenteringRequest, DeviceClass,
    DeviceCommand, DeviceId, DeviceSummary, DirectorPairing, DirectorSettings, DirectorState,
    EventKind, ExposureRequest, ExposureRun, ExposureStage, FoundEquipment, GuideRequest, Guiding,
    Health, JournalEntry, PlanStart, RigEvent, Role, RunAction, SafetyDrill, SafetyOverride,
    SafetySettings, SafetySource, SafetyState, SafetyTest, SavedSequence, Setup, SetupState,
    SignIn, Target,
};
use futures_util::stream::{self, Stream, StreamExt};
use log::{Log, LogLine};
use serde::{Deserialize, Serialize};
use std::convert::Infallible;
use std::future::Future;
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::watch;
use tokio_stream::wrappers::BroadcastStream;
use tokio_stream::wrappers::errors::BroadcastStreamRecvError;

pub mod access;
pub mod accounts;
mod activity;
mod alerts;
mod checkpoint;
pub use checkpoint::Checkpoints;
mod captures;
mod console;
pub mod live;
pub mod log;
mod mcp;
mod preview;
mod profiles;
mod report;
mod storage;

/// The most journal entries one request returns.
pub const JOURNAL_PAGE_MAX: usize = 1000;

/// The longest target name to look for, in bytes.
const LONGEST_NAME: usize = 100;

/// How long guiding has to end when the daemon stops.
const GUIDING_END: std::time::Duration = std::time::Duration::from_secs(5);

/// How often an open event stream checks that its session still holds.
const SESSION_LOOK: std::time::Duration =
    std::time::Duration::from_millis(if cfg!(test) { 50 } else { 5000 });

/// Which equipment the rig has, as the daemon keeps it.
pub trait Equipment: Send + Sync {
    fn state(&self) -> SetupState;

    /// Keeps `setup`, and has the daemon end this rig and connect that one
    /// once the request is answered. Fails if it cannot be changed or kept.
    fn change(&self, setup: Setup) -> Result<SetupState, String>;

    fn profiles(&self) -> Result<capture_types::SetupProfiles, String> {
        Err("Named setups unavailable".into())
    }
    fn edit_profile(
        &self,
        _edit: capture_types::ProfileEdit,
    ) -> Result<capture_types::SetupProfiles, String> {
        Err("Named setups unavailable".into())
    }
    fn switch_profile(&self, _choice: capture_types::ProfileSwitch) -> Result<SetupState, String> {
        Err("Named setups unavailable".into())
    }

    /// Looks for equipment, for as long as that takes. The rig's cameras,
    /// focuser and wheel are let go meanwhile.
    fn search(&self) -> Result<FoundEquipment, String>;
    /// Show a disconnected driver's setup window in the rig's interactive session.
    fn dialog(&self, _request: capture_types::DriverDialog) -> Result<(), String> {
        Err("Driver dialogs require Windows".into())
    }
    /// Discover device drivers without connecting to any device.
    fn discover(
        &self,
        request: capture_types::Discovery,
    ) -> Result<Vec<capture_types::FoundDriver>, String>;
}

#[derive(Clone)]
pub struct AppState {
    pub rig: Arc<Rig>,
    pub version: &'static str,
    alerts: alerts::Delivery,
    checkpoints: Option<Checkpoints>,
    previews: preview::Pool,
    stacks: captures::stack::Cache,
    retention: storage::Reviews,
    reviewed: Arc<tokio::sync::Mutex<Option<(u64, capture_device::Frame)>>>,
    focus: Arc<Autofocus>,
    pointing: Arc<Pointing>,
    guider: Arc<Guider>,
    exposures: Arc<ExposureRuns>,
    director: Director,
    live: live::Link,
    safety: Safety,
    names: Arc<Names>,
    access: Arc<Access>,
    equipment: Option<Arc<dyn Equipment>>,
    log: Log,
    /// Turns true when the daemon stops, which ends every event stream so
    /// the server can finish.
    stopping: Arc<watch::Sender<bool>>,
}

impl AppState {
    pub fn new(rig: Arc<Rig>, version: &'static str, access: impl Into<Arc<Access>>) -> Self {
        let focus = Arc::new(Autofocus::new(rig.clone()));
        let pointing = Arc::new(Pointing::new(rig.clone()));
        let guider = Arc::new(Guider::new(rig.clone()));
        let safety = Safety::new(rig.clone());
        let exposures = ExposureRuns::new(
            rig.clone(),
            focus.clone(),
            pointing.clone(),
            guider.clone(),
            safety.clone(),
        );
        let exposures = Arc::new(exposures);
        Self {
            director: Director::new(rig.clone(), exposures.clone()),
            live: live::Link::default(),
            exposures,
            safety,
            focus,
            pointing,
            guider,
            names: Arc::new(Names::new(None)),
            rig,
            version,
            access: access.into(),
            equipment: None,
            alerts: alerts::Delivery::default(),
            checkpoints: None,
            previews: preview::Pool::new(None),
            stacks: captures::stack::Cache::default(),
            retention: storage::Reviews::default(),
            reviewed: Arc::default(),
            log: Log::default(),
            stopping: Arc::new(watch::channel(false).0),
        }
    }

    /// Configure optional rig alerts. The destination is read locally only.
    pub fn with_alerts_in(mut self, folder: &std::path::Path) -> Self {
        self.alerts = alerts::Delivery::load(&folder.join("alerts.json"));
        self
    }

    /// Read local Horizons tables at startup and on subsequent searches.
    pub fn with_ephemerides(self, folder: PathBuf) -> Self {
        self.pointing.load_ephemerides(folder);
        self
    }

    /// Render previews in separate processes started on first use.
    pub fn with_preview_workers(mut self, program: PathBuf) -> Self {
        self.stacks = captures::stack::Cache::new(program.clone());
        self.previews = preview::Pool::new(Some(program));
        self
    }

    /// Finds targets in the object catalog in `folder`, rather than in the
    /// one installed.
    pub fn with_catalogs(mut self, folder: Option<PathBuf>) -> Self {
        self.names = Arc::new(Names::new(folder));
        self
    }

    /// Lets those who may configure the rig see and change its equipment.
    pub fn with_equipment(mut self, equipment: Arc<dyn Equipment>) -> Self {
        self.equipment = Some(equipment);
        self
    }

    /// Stop a managed run if its observing limits change outside the console.
    pub fn with_setup_watch(self, file: Option<PathBuf>, setup: &capture_types::Setup) -> Self {
        self.director.watch_setup(file, setup);
        self
    }

    /// Serves the lines that the daemon's subscriber writes to `log`.
    pub fn with_log(mut self, log: Log) -> Self {
        self.log = log;
        self
    }

    /// Says where the rig stands, in degrees, north and east positive.
    pub fn with_site(self, latitude: f64, longitude: f64) -> Self {
        self.rig.set_site(latitude, longitude);
        self.director.stands_at(latitude, longitude);
        self
    }

    /// Keeps the pairing with PSF Guard, and the plan's work, in `folder`.
    pub fn with_director_in(self, folder: PathBuf) -> Self {
        self.director.keep_in(folder);
        self
    }

    /// Keeps what watches the weather and the roof in `folder`.
    pub fn with_safety_in(self, folder: PathBuf) -> Self {
        self.safety.keep_in(folder);
        self
    }

    /// What watches the rig, for whoever has to act if the daemon dies.
    pub fn safety(&self) -> &Safety {
        &self.safety
    }

    /// Keeps guiding's calibrations and logs in `folder`.
    pub fn with_guiding_in(self, folder: PathBuf) -> Self {
        self.guider.keep_in(folder);
        self
    }
}

/// PSF Guard's response envelope.
#[derive(Debug, Serialize)]
pub struct ApiResponse<T> {
    pub success: bool,
    pub data: Option<T>,
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<&'static str>,
}

impl<T: Serialize> IntoResponse for ApiResponse<T> {
    fn into_response(self) -> Response {
        Json(self).into_response()
    }
}

fn ok<T>(data: T) -> ApiResponse<T> {
    ApiResponse {
        success: true,
        data: Some(data),
        error: None,
        code: None,
    }
}

#[derive(Debug)]
pub enum ApiError {
    NotFound(String),
    BadRequest(String),
    Forbidden(String),
    /// No session, or one that has ended.
    SignedOut(String),
    WrongPassword(String),
    WrongCode(String),
    TooMany(String),
    Internal(String),
    Device(DeviceError),
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let (status, code, message) = match self {
            Self::NotFound(m) => (StatusCode::NOT_FOUND, "not_found", m),
            Self::BadRequest(m) => (StatusCode::BAD_REQUEST, "bad_request", m),
            Self::Forbidden(m) => (StatusCode::FORBIDDEN, "forbidden", m),
            Self::SignedOut(m) => (StatusCode::UNAUTHORIZED, "signed_out", m),
            Self::WrongPassword(m) => (StatusCode::UNAUTHORIZED, "wrong_password", m),
            Self::WrongCode(m) => (StatusCode::UNAUTHORIZED, "wrong_code", m),
            Self::TooMany(m) => (StatusCode::TOO_MANY_REQUESTS, "too_many", m),
            Self::Internal(m) => (StatusCode::INTERNAL_SERVER_ERROR, "internal", m),
            Self::Device(e) => {
                let status = match e {
                    DeviceError::Rejected(_)
                    | DeviceError::FocusHold(_)
                    | DeviceError::Aborted(_) => StatusCode::CONFLICT,
                    DeviceError::Failed(_) => StatusCode::BAD_GATEWAY,
                    DeviceError::Lost(_) => StatusCode::SERVICE_UNAVAILABLE,
                    DeviceError::Uncertain(_) => StatusCode::GATEWAY_TIMEOUT,
                    DeviceError::Storage(_) => StatusCode::INSUFFICIENT_STORAGE,
                };
                (status, e.kind(), e.to_string())
            }
        };
        let body = ApiResponse::<()> {
            success: false,
            data: None,
            error: Some(message),
            code: Some(code),
        };
        (status, Json(body)).into_response()
    }
}

type ApiResult<T> = Result<ApiResponse<T>, ApiError>;

fn rig_api(state: &AppState) -> Router<AppState> {
    Router::new()
        .route("/health", get(health))
        .route("/activity", get(activity::status))
        .route("/recovery", get(checkpoint::status))
        .route("/recovery/check", post(checkpoint::check))
        .route("/recovery/confirm", post(checkpoint::confirm))
        .route("/alerts", get(alerts::status))
        .route("/alerts/test", post(alerts::test))
        .route("/report", get(report::inspect))
        .route("/timings", get(timings))
        .route("/storage", get(storage::status).post(storage::edit))
        .route("/captures", get(captures::list))
        .route("/captures/{id}", get(captures::details))
        .route("/captures/{id}/check", get(captures::check))
        .route("/captures/{id}/stack", get(captures::stack::show))
        .route("/captures/{id}/preview", get(captures::image))
        .route("/devices", get(devices))
        .route("/devices/{id}", get(device))
        .route("/devices/{id}/commands", post(command))
        .route("/devices/{id}/frames/{frame}", get(frame))
        .route("/autofocus", get(autofocus).post(start_autofocus))
        .route("/autofocus/backlash", post(measure_backlash))
        .route(
            "/autofocus/files",
            get(focus_files).post(manage_focus_files),
        )
        .route(
            "/autofocus/offsets",
            get(filter_offsets).post(change_offsets),
        )
        .route("/autofocus/cancel", post(cancel_autofocus))
        .route("/autofocus/triggers", get(triggers).put(set_triggers))
        .route("/targets", get(targets))
        .route("/refraction", post(estimate_refraction))
        .route("/polar", get(polar).post(change_polar))
        .route("/survey/check", post(check_survey))
        .route("/survey/model", get(survey_model))
        .route("/survey", get(survey).post(change_survey))
        .route("/centering", get(centering).post(start_centering))
        .route("/centering/cancel", post(cancel_centering))
        .route("/centering/verify", post(verify_angle))
        .route("/flip", post(rehearse_flip))
        .route("/guiding", get(guiding).post(start_guiding))
        .route("/guiding/star/{camera}", get(guide_star))
        .route("/guiding/assistant", post(guide_assistant))
        .route("/guiding/darks", get(guide_darks).post(edit_guide_darks))
        .route("/guiding/darks/{id}/preview", get(guide_dark_preview))
        .route("/guiding/dither", post(dither))
        .route("/guiding/stop", post(stop_guiding))
        .route("/automation", get(automation))
        .route("/automation/reservations", post(reserve_device))
        .route("/automation/reservations/release", post(release_device))
        .route("/automation/policies", post(pause_policy))
        .route("/automation/policies/release", post(release_policy))
        .route("/automation/hold", post(hold_automation))
        .route("/automation/release", post(release_automation))
        .route("/routines", get(routines).put(save_routines))
        .route("/routines/check", post(check_routines))
        .route("/routines/start", post(start_routine))
        .route("/routines/cancel", post(cancel_routine))
        .route("/routines/ack", post(acknowledge_routine))
        .route("/sequences", get(sequences).put(save_sequence))
        .route("/sequences/{name}", axum::routing::delete(delete_sequence))
        .route("/loops", get(camera_loops).post(start_loop))
        .route("/loops/{camera}", axum::routing::delete(end_loop))
        .route("/exposures", get(exposures).post(start_exposures))
        .route("/exposures/check", post(check_exposures))
        .route(
            "/exposures/{camera}/action",
            post(queue_action).delete(remove_action),
        )
        .route(
            "/exposures/{camera}/focus",
            post(queue_focus).delete(remove_focus),
        )
        .route("/exposures/{camera}/pause", post(pause_exposures))
        .route("/exposures/{camera}/resume", post(resume_exposures))
        .route("/exposures/{camera}/step", post(step_exposures))
        .route("/exposures/{camera}/end", post(end_exposures))
        .route("/director", get(director))
        .route("/director/pair", post(pair_director))
        .route("/director/unpair", post(unpair_director))
        .route("/director/settings", put(set_director))
        .route("/director/upload-limit", put(limit_uploads))
        .route("/director/refresh", post(refresh_director))
        .route("/director/nightly", post(change_nights))
        .route("/director/start", post(start_plan))
        .route("/director/pause", post(pause_plan))
        .route("/director/resume", post(resume_plan))
        .route(
            "/director/focus",
            post(queue_plan_focus).delete(remove_plan_focus),
        )
        .route(
            "/director/action",
            post(queue_plan_action).delete(remove_plan_action),
        )
        .route("/director/stop", post(stop_plan))
        .route("/safety", get(safety))
        .route("/safety/override", post(answer_for_source))
        .route("/safety/follow/check", post(check_dome))
        .route("/safety/follow", post(start_follow))
        .route("/safety/follow/end", post(end_follow))
        .route("/safety/follow/clear", post(clear_follow))
        .route("/safety/open/check", post(check_roof))
        .route("/safety/open", post(open_roof))
        .route("/safety/close", post(close_roof))
        .route("/safety/shutdown", post(shut_down))
        .route("/safety/drill", post(drill))
        .route(
            "/safety/settings",
            get(safety_settings).put(set_safety_settings),
        )
        .route("/safety/test", post(test_source))
        .route("/live", get(live::status).put(live::update))
        .route("/setup", get(setup).put(change_setup))
        .route("/setup/profiles", get(profiles::list).put(profiles::edit))
        .route("/setup/switch", post(profiles::activate))
        .route("/setup/search", post(search_equipment))
        .route("/setup/dialog", post(driver_dialog))
        .route("/setup/discover", post(discover_equipment))
        .route("/stop", post(stop))
        .route("/journal", get(journal))
        .route("/log", get(log_lines))
        .route("/events", get(events))
        .fallback(|| async { ApiError::NotFound("No such route".into()) })
        .layer(middleware::from_fn_with_state(state.clone(), allowed_only))
}

pub fn router(state: AppState) -> Router {
    let api = rig_api(&state)
        // outside the check above, or nobody could sign in
        .route("/session", get(session).post(sign_in).delete(sign_out))
        .route("/session/pairing", post(pairing))
        // Every signed-in person manages only their own browsers. API
        // tokens cannot list or revoke them, regardless of their role.
        .route("/session/devices", get(signed_in_devices))
        .route("/session/devices/{id}", axum::routing::delete(end_session));
    let tools = mcp::service(state.clone(), api.clone().with_state(state.clone()));
    // each call is a POST, and its tool asks for the role it needs
    let tools = any_service(tools).layer(middleware::from_fn_with_state(state.clone(), known_only));
    Router::new()
        .nest("/api/v1", api)
        .route("/api/mcp", tools)
        .fallback(get(console::asset))
        .layer(middleware::from_fn(own_site_only))
        .with_state(state)
}

/// Only the in-process MCP router can attach this extension.
#[derive(Clone, Copy)]
struct FromMcp;

/// Lets a request through if its sender's role allows it. A route added
/// later is covered without asking.
async fn allowed_only(State(s): State<AppState>, request: Request, next: Next) -> Response {
    // The preview takes a structured request too large for a query string.
    // Match the exact registered route, never a user-provided path prefix.
    let route = request
        .extensions()
        .get::<axum::extract::MatchedPath>()
        .map(|path| {
            path.as_str()
                .strip_prefix("/api/v1")
                .unwrap_or(path.as_str())
                .to_string()
        });
    let read_only = request.method().is_safe()
        || (request.method() == axum::http::Method::POST
            && route.as_deref() == Some("/exposures/check"));
    let needs = if read_only { Role::View } else { Role::Operate };
    let mcp = request.extensions().get::<FromMcp>().is_some();
    let actor = match s.access.actor(request.headers(), needs, mcp) {
        Ok(actor) => actor,
        Err(e) => return e.into_response(),
    };
    if read_only {
        // Some read-only views include a one-use operator control for
        // this origin. Keep token, MCP, Live and console readers distinct.
        return capture_device::operator::run(actor, next.run(request)).await;
    }
    let method = request.method().to_string();
    let answer = capture_device::operator::run(actor.clone(), next.run(request)).await;
    // Direct hardware commands already have a durable issued record. For
    // higher-level starts and controls, record only accepted actions.
    if answer.status().is_success()
        && let Some(route) = route
        && route != "/devices/{id}/commands"
        && let Err(e) = s.rig.record(capture_types::JournalRecord::ManualAction {
            actor,
            method,
            route,
        })
    {
        tracing::error!(error=%e,"recording the operator's action");
    }
    answer
}

async fn known_only(State(s): State<AppState>, request: Request, next: Next) -> Response {
    match s.access.check(request.headers(), Role::View) {
        Ok(()) => next.run(request).await,
        Err(e) => e.into_response(),
    }
}

async fn signed_in_devices(
    State(s): State<AppState>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let devices = s.access.browsers(&headers, None)?;
    Ok(([(header::CACHE_CONTROL, "no-store")], ok(devices)).into_response())
}

async fn end_session(
    State(s): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    let devices = s.access.browsers(&headers, Some(&id))?;
    Ok(([(header::CACHE_CONTROL, "no-store")], ok(devices)).into_response())
}

async fn session(State(s): State<AppState>, headers: HeaderMap) -> Result<Response, ApiError> {
    let session = s.access.session(&headers)?;
    Ok(([(header::CACHE_CONTROL, "no-store")], ok(session)).into_response())
}

async fn sign_in(
    State(s): State<AppState>,
    headers: HeaderMap,
    body: Result<Json<SignIn>, JsonRejection>,
) -> Result<Response, ApiError> {
    let Json(sent) = body.map_err(|e| ApiError::BadRequest(e.body_text()))?;
    let access = s.access.clone();
    let (session, cookie) = tokio::task::spawn_blocking(move || match sent {
        SignIn::Password { name, password } => access.sign_in(&name, &password, &headers),
        SignIn::Code { code } => access.pair(&code, &headers),
    })
    .await
    .map_err(|e| ApiError::Internal(e.to_string()))??;
    Ok(([(header::SET_COOKIE, cookie)], ok(session)).into_response())
}

/// Open to any role: the device it signs in may do no more than this one.
async fn pairing(State(s): State<AppState>, headers: HeaderMap) -> Result<Response, ApiError> {
    let code = s.access.pairing(&headers)?;
    Ok(([(header::CACHE_CONTROL, "no-store")], ok(code)).into_response())
}

async fn sign_out(State(s): State<AppState>, headers: HeaderMap) -> Response {
    let cookie = s.access.sign_out(&headers);
    ([(header::SET_COOKIE, cookie)], ok(())).into_response()
}

/// Refuses a command that a browser sends for another site's page. Neither
/// loopback nor a session is protection there: the browser is on this
/// computer, and holds the cookie.
async fn own_site_only(request: Request, next: Next) -> Response {
    if !request.method().is_safe() && access::from_another_site(request.headers()) {
        return ApiError::Forbidden("Another site's page may not command the rig".into())
            .into_response();
    }
    next.run(request).await
}

#[derive(Debug, Deserialize)]
struct JournalQuery {
    before: Option<u64>,
    limit: Option<usize>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct TimingQuery {
    /// Omit for the current rig. Use earlier from a previous report for history.
    setup: Option<u64>,
}

async fn timings(
    State(s): State<AppState>,
    query: Result<Query<TimingQuery>, axum::extract::rejection::QueryRejection>,
) -> ApiResult<capture_types::TimingReport> {
    let Query(q) = query.map_err(|e| ApiError::BadRequest(e.body_text()))?;
    if q.setup.is_some_and(|n| n > s.rig.setup_seq()) {
        return Err(ApiError::BadRequest("Check the equipment load".into()));
    }
    let report = tokio::task::spawn_blocking(move || s.rig.timings(q.setup))
        .await
        .map_err(|e| ApiError::Internal(e.to_string()))?
        .map_err(|e| ApiError::Internal(e.to_string()))?;
    Ok(ok(report))
}

async fn journal(
    State(s): State<AppState>,
    query: Result<Query<JournalQuery>, axum::extract::rejection::QueryRejection>,
) -> ApiResult<Vec<JournalEntry>> {
    let Query(q) = query.map_err(|e| ApiError::BadRequest(e.body_text()))?;
    let limit = q.limit.unwrap_or(100).clamp(1, JOURNAL_PAGE_MAX);
    let entries = s
        .rig
        .journal()
        .recent(q.before, limit)
        .map_err(|e| ApiError::Internal(e.to_string()))?;
    Ok(ok(entries))
}

#[derive(Debug, Deserialize)]
struct LogQuery {
    #[serde(default)]
    after: u64,
    level: Option<String>,
    limit: Option<usize>,
}

/// The setup, for someone who may change it. It says where the rig stands,
/// so watching is not enough.
fn equipment(s: &AppState, headers: &HeaderMap) -> Result<Arc<dyn Equipment>, ApiError> {
    s.access.check(headers, Role::Configure)?;
    let none = || ApiError::NotFound("This daemon's equipment cannot be set up".into());
    s.equipment.clone().ok_or_else(none)
}

/// Refuses to touch the equipment while something is done with it.
fn at_rest(s: &AppState, paused_is_enough: bool) -> Result<(), ApiError> {
    if !paused_is_enough {
        s.safety.check_dome_idle().map_err(ApiError::Device)?;
    }
    let busy = |what: String| Err(ApiError::Device(DeviceError::Rejected(what)));
    if s.director.state().run.is_some_and(|r| {
        !r.stage.ended()
            && !(paused_is_enough && matches!(r.stage, capture_types::PlanStage::Paused { .. }))
    }) {
        return busy(
            if paused_is_enough {
                "Pause or stop the plan first"
            } else {
                "Stop the plan first"
            }
            .into(),
        );
    }
    if s.exposures
        .routines()
        .is_ok_and(|state| !state.active.is_empty())
    {
        return busy("Finish the routine first".into());
    }
    for run in s.exposures.latest() {
        let paused = paused_is_enough && matches!(run.stage, ExposureStage::Paused { .. });
        if !run.stage.ended() && !paused {
            let camera = run.request.camera;
            let how = if paused_is_enough {
                "Pause or end"
            } else {
                "End"
            };
            return busy(format!("{camera} has an exposure run. {how} it first"));
        }
    }
    for device in s.rig.summaries() {
        if device.reservation.is_some() {
            return busy(format!("Release {} first", device.id));
        }
        if let Some(by) = device.held_by {
            return busy(format!("{} is in use by {by}", device.id));
        }
        if device.running.is_some() {
            return busy(format!("{} is busy", device.id));
        }
    }
    Ok(())
}

async fn setup(State(s): State<AppState>, headers: HeaderMap) -> ApiResult<SetupState> {
    Ok(ok(equipment(&s, &headers)?.state()))
}

async fn change_setup(
    State(s): State<AppState>,
    headers: HeaderMap,
    body: Result<Json<Setup>, JsonRejection>,
) -> ApiResult<SetupState> {
    let equipment = equipment(&s, &headers)?;
    let Json(wanted) = body.map_err(|e| ApiError::BadRequest(e.body_text()))?;
    wanted.check().map_err(ApiError::BadRequest)?;
    profiles::connect(s, equipment, |e| e.change(wanted)).await
}

async fn driver_dialog(
    State(s): State<AppState>,
    headers: HeaderMap,
    body: Result<Json<capture_types::DriverDialog>, JsonRejection>,
) -> ApiResult<bool> {
    let equipment = equipment(&s, &headers)?;
    let Json(request) = body.map_err(|e| ApiError::BadRequest(e.body_text()))?;
    request.device.check().map_err(ApiError::BadRequest)?;
    at_rest(&s, false)?;
    tokio::task::spawn_blocking(move || equipment.dialog(request))
        .await
        .map_err(|e| ApiError::Internal(e.to_string()))?
        .map_err(|e| ApiError::Device(DeviceError::Rejected(e)))?;
    Ok(ok(true))
}

async fn discover_equipment(
    State(s): State<AppState>,
    headers: HeaderMap,
    body: Result<Json<capture_types::Discovery>, JsonRejection>,
) -> ApiResult<Vec<capture_types::FoundDriver>> {
    let equipment = equipment(&s, &headers)?;
    let Json(request) = body.map_err(|e| ApiError::BadRequest(e.body_text()))?;
    at_rest(&s, true)?;
    let found = tokio::task::spawn_blocking(move || equipment.discover(request)).await;
    let found = found.map_err(|e| ApiError::Internal(e.to_string()))?;
    Ok(ok(
        found.map_err(|e| ApiError::Device(DeviceError::Failed(e)))?
    ))
}

async fn search_equipment(
    State(s): State<AppState>,
    headers: HeaderMap,
) -> ApiResult<FoundEquipment> {
    let equipment = equipment(&s, &headers)?;
    at_rest(&s, true)?;
    let found = tokio::task::spawn_blocking(move || equipment.search()).await;
    let found = found.map_err(|e| ApiError::Internal(e.to_string()))?;
    Ok(ok(
        found.map_err(|e| ApiError::Device(DeviceError::Failed(e)))?
    ))
}

/// A line may show what someone typed, such as a name at a failed sign-in,
/// so watching is not enough.
async fn log_lines(
    State(s): State<AppState>,
    headers: HeaderMap,
    query: Result<Query<LogQuery>, axum::extract::rejection::QueryRejection>,
) -> ApiResult<Vec<LogLine>> {
    s.access.check(&headers, Role::Operate)?;
    let Query(q) = query.map_err(|e| ApiError::BadRequest(e.body_text()))?;
    let level = q.level.as_deref().unwrap_or("info").parse();
    let level = level.map_err(|_| ApiError::BadRequest("There is no such level".into()))?;
    let limit = q.limit.unwrap_or(100).clamp(1, JOURNAL_PAGE_MAX);
    Ok(ok(s.log.after(q.after, level, limit)))
}

fn snapshot(s: &AppState, version: u64) -> RigEvent {
    RigEvent {
        version,
        kind: EventKind::Snapshot {
            devices: s.rig.summaries(),
            autofocus: s.focus.latest().map(Box::new),
            triggers: s.focus.triggers(),
            offsets: s.focus.offsets(),
            centering: s.pointing.latest().map(Box::new),
            polar: s.pointing.polar().map(Box::new),
            survey: s.pointing.survey().map(Box::new),
            exposure_runs: s.exposures.latest(),
            automation_hold: s.exposures.automation_hold(),
            recovery: s.checkpoints.as_ref().map(Checkpoints::snapshot),
            routines: s.exposures.routines().ok().map(Box::new),
            camera_loops: s.exposures.camera_loops(),
            guide_darks: Box::new(s.guider.darks()),
            sequences: s.exposures.sequences(),
            site_configured: s.rig.site().is_some(),
            guiding: s.guider.latest().map(Box::new),
            director: Box::new(s.director.state()),
            safety: Box::new(s.safety.state()),
        },
    }
}

fn to_sse(rig: &Rig, event: &RigEvent) -> Event {
    Event::default()
        .id(rig.bus().event_id(event.version))
        .json_data(event)
        .expect("events serialize")
}

async fn events(
    State(s): State<AppState>,
    headers: HeaderMap,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let after = headers
        .get("last-event-id")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| s.rig.bus().version_in(v));
    let sub = s.rig.bus().subscribe(after);
    let replayed = sub.replay.is_some();
    let first = match sub.replay {
        Some(missed) => missed,
        None => vec![snapshot(&s, sub.version)],
    };
    let state = s.clone();
    let ids = s.rig.clone();
    let live = BroadcastStream::new(sub.receiver).map(move |item| match item {
        Ok(event) => event,
        // too slow: start the client again from the state as it stands
        Err(BroadcastStreamRecvError::Lagged(_)) => snapshot(&state, state.rig.bus().version()),
    });
    let mut stopping = s.stopping.subscribe();
    let stop = async move {
        let signed_out = async {
            let mut changes = s.access.changes();
            while s.access.check(&headers, Role::View).is_ok() {
                tokio::select! {
                    _ = changes.changed() => {}
                    () = tokio::time::sleep(SESSION_LOOK) => {}
                }
            }
        };
        tokio::select! {
            _ = stopping.wait_for(|stop| *stop) => {}
            () = signed_out => {}
        }
    };
    // The console can replay missed changes to rebuild the display.
    // Only fresh transitions after this marker may notify an operator.
    let caught_up = replayed.then(|| Event::default().event("current").data("{}"));
    let prior = ids.clone();
    let history = stream::iter(first).map(move |event| to_sse(&prior, &event));
    let stream = history
        .chain(stream::iter(caught_up))
        .chain(live.map(move |event| to_sse(&ids, &event)))
        .take_until(stop)
        .map(Ok);
    // A proxy may keep the browser's stream open after the daemon goes
    // away. Named events, unlike SSE comments, let the console detect that.
    let heartbeat = KeepAlive::default()
        .interval(std::time::Duration::from_secs(5))
        .event(Event::default().event("heartbeat").data("{}"));
    Sse::new(stream).keep_alive(heartbeat)
}

async fn health(State(s): State<AppState>) -> ApiResponse<Health> {
    ok(s.rig.health(s.version))
}

async fn devices(State(s): State<AppState>) -> ApiResponse<Vec<DeviceSummary>> {
    ok(s.rig.summaries())
}

fn find<'a>(s: &'a AppState, id: &str) -> Result<&'a capture_device::DeviceHandle, ApiError> {
    s.rig
        .get(id)
        .ok_or_else(|| ApiError::NotFound(format!("No device {id:?}")))
}

async fn device(State(s): State<AppState>, Path(id): Path<String>) -> ApiResult<DeviceSummary> {
    Ok(ok(find(&s, &id)?.summary()))
}

async fn command(
    State(s): State<AppState>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Result<Json<DeviceCommand>, JsonRejection>,
) -> ApiResult<DeviceSummary> {
    let device = find(&s, &id)?;
    let Json(command) = body.map_err(|e| ApiError::BadRequest(e.body_text()))?;
    tracing::info!(device = %id, ?command, "command");
    // in a task of its own: a client that goes away does not take back a
    // command that is running, so it does not take back one that waits
    if matches!(command, DeviceCommand::Power { .. }) {
        require_console(&headers)?;
    }
    let accessory = if matches!(
        command,
        DeviceCommand::Cover { .. }
            | DeviceCommand::Lamp { brightness: 1.. }
            | DeviceCommand::Power { .. }
    ) {
        Some(
            s.director
                .accessory_work(device.id(), command.clone())
                .map_err(ApiError::Device)?,
        )
    } else {
        None
    };
    let home = if matches!(command, DeviceCommand::FindHome {}) {
        Some(
            s.director
                .find_home(device.id())
                .map_err(ApiError::Device)?,
        )
    } else {
        None
    };
    let pulse = match &command {
        DeviceCommand::PulseGuide {
            direction,
            milliseconds,
        } => Some(
            s.director
                .pulse_test(device.id(), *direction, *milliseconds)
                .map_err(ApiError::Device)?,
        ),
        DeviceCommand::Expose { .. } => {
            s.exposures.check_pulse().map_err(ApiError::Device)?;
            None
        }
        _ => None,
    };
    let (focus, exposures, id) = (s.focus.clone(), s.exposures.clone(), device.id().clone());
    tokio::spawn(capture_device::operator::run(
        capture_device::operator::current(),
        async move {
            if let Some(work) = accessory {
                return work.send().await;
            }
            match (home, pulse) {
                (Some(search), _) => search.send().await,
                (_, Some(pulse)) => pulse.send().await,
                _ => match command {
                    DeviceCommand::RetrySave { issued } => exposures.retry_save(&id, issued).await,
                    _ => focus.command(&id, command).await,
                },
            }
        },
    ))
    .await
    .map_err(|e| ApiError::Internal(e.to_string()))?
    .map_err(ApiError::Device)?;
    Ok(ok(device.summary()))
}

async fn autofocus(State(s): State<AppState>) -> ApiResponse<Option<AutofocusRun>> {
    ok(s.focus.latest())
}

/// Answers once the run has started. Its end comes on the event stream.
async fn start_autofocus(
    State(s): State<AppState>,
    body: Result<Json<AutofocusRequest>, JsonRejection>,
) -> ApiResult<AutofocusRun> {
    let Json(request) = body.map_err(|e| ApiError::BadRequest(e.body_text()))?;
    tracing::info!(?request, "autofocus");
    Ok(ok(s.focus.start(request).map_err(ApiError::Device)?))
}

async fn measure_backlash(
    State(s): State<AppState>,
    body: Result<Json<capture_types::BacklashRequest>, JsonRejection>,
) -> ApiResult<AutofocusRun> {
    let Json(input) = body.map_err(|e| ApiError::BadRequest(e.body_text()))?;
    Ok(ok(s
        .director
        .measure_backlash(input)
        .map_err(ApiError::Device)?))
}

async fn cancel_autofocus(State(s): State<AppState>) -> ApiResult<()> {
    if !s.focus.cancel() {
        return Err(ApiError::Device(DeviceError::Rejected(
            "No autofocus run is under way".into(),
        )));
    }
    Ok(ok(()))
}

async fn focus_files(
    State(s): State<AppState>,
    query: Result<Query<JournalQuery>, axum::extract::rejection::QueryRejection>,
) -> ApiResult<capture_types::FocusFilePage> {
    let Query(q) = query.map_err(|e| ApiError::BadRequest(e.body_text()))?;
    let files = tokio::task::spawn_blocking(move || s.focus.focus_files(q.before))
        .await
        .map_err(|e| ApiError::Internal(e.to_string()))?
        .map_err(ApiError::Device)?;
    Ok(ok(files))
}

async fn manage_focus_files(
    State(s): State<AppState>,
    headers: HeaderMap,
    body: Result<Json<capture_types::FocusFileCommand>, JsonRejection>,
) -> ApiResult<capture_types::FocusCleanup> {
    s.access.check(&headers, Role::Configure)?;
    let Json(action) = body.map_err(|e| ApiError::BadRequest(e.body_text()))?;
    let result = tokio::task::spawn_blocking(move || s.focus.manage_files(action))
        .await
        .map_err(|e| ApiError::Internal(e.to_string()))?
        .map_err(ApiError::Device)?;
    Ok(ok(result))
}

async fn filter_offsets(
    State(s): State<AppState>,
) -> ApiResponse<Vec<capture_types::FilterOffsets>> {
    ok(s.focus.offsets())
}

async fn change_offsets(
    State(s): State<AppState>,
    body: Result<Json<capture_types::OffsetCommand>, JsonRejection>,
) -> ApiResult<Option<AutofocusRun>> {
    use capture_types::{OffsetCommand, PlanStage};
    let Json(command) = body.map_err(|e| ApiError::BadRequest(e.body_text()))?;
    let id = match &command {
        OffsetCommand::Measure { request, .. } => &request.camera,
        OffsetCommand::Enable { camera, .. } | OffsetCommand::Clear { camera } => camera,
    };
    let director = s.director.state();
    if s.exposures.latest().iter().any(|r| {
        &r.request.camera == id
            && !r.stage.ended()
            && !matches!(r.stage, ExposureStage::Paused { .. })
    }) || director.camera.as_ref() == Some(id)
        && director
            .run
            .is_some_and(|r| !r.stage.ended() && !matches!(r.stage, PlanStage::Paused { .. }))
    {
        return Err(ApiError::Device(DeviceError::Rejected(
            "Pause the run first".into(),
        )));
    }
    Ok(ok(s
        .focus
        .offset_command(command)
        .map_err(ApiError::Device)?))
}

async fn triggers(State(s): State<AppState>) -> ApiResponse<Vec<AutofocusTriggers>> {
    ok(s.focus.triggers())
}

async fn set_triggers(
    State(s): State<AppState>,
    body: Result<Json<AutofocusTriggers>, JsonRejection>,
) -> ApiResult<Vec<AutofocusTriggers>> {
    let Json(triggers) = body.map_err(|e| ApiError::BadRequest(e.body_text()))?;
    tracing::info!(?triggers, "autofocus triggers");
    Ok(ok(s
        .exposures
        .set_routine_safe_triggers(triggers)
        .map_err(ApiError::Device)?))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct TargetQuery {
    name: String,
}

async fn targets(
    State(s): State<AppState>,
    query: Result<Query<TargetQuery>, axum::extract::rejection::QueryRejection>,
) -> ApiResult<Vec<Target>> {
    let Query(q) = query.map_err(|e| ApiError::BadRequest(e.body_text()))?;
    if q.name.len() > LONGEST_NAME {
        return Err(ApiError::BadRequest("No target has so long a name".into()));
    }
    let found = tokio::task::spawn_blocking(move || {
        let mut moving = s.pointing.search_moving(&q.name)?;
        match s.names.search(&q.name) {
            Ok(stars) => {
                // An exact catalog match still outranks a partial name.
                for target in stars {
                    if target.name.eq_ignore_ascii_case(q.name.trim()) {
                        moving.insert(0, target);
                    } else {
                        moving.push(target);
                    }
                }
                moving.truncate(10);
                Ok(moving)
            }
            Err(_) if !moving.is_empty() => Ok(moving),
            Err(error) => Err(error),
        }
    })
    .await
    .map_err(|e| ApiError::Internal(e.to_string()))?;
    // most often there is no catalog, which its owner can change
    Ok(ok(found.map_err(ApiError::NotFound)?))
}

async fn survey(State(s): State<AppState>) -> ApiResponse<Option<capture_types::PointingSurvey>> {
    ok(s.pointing.survey())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ModelQuery {
    id: String,
    #[serde(default)]
    exclude: String,
}

async fn survey_model(
    State(s): State<AppState>,
    query: Result<Query<ModelQuery>, axum::extract::rejection::QueryRejection>,
) -> ApiResult<capture_types::SurveyReview> {
    let Query(q) = query.map_err(|e| ApiError::BadRequest(e.body_text()))?;
    let survey = s
        .pointing
        .survey()
        .filter(|r| r.id == q.id && matches!(r.stage, capture_types::SurveyStage::Done {}))
        .ok_or_else(|| ApiError::NotFound("Check the completed survey".into()))?;
    let mut exclude = Vec::new();
    if !q.exclude.is_empty() {
        for token in q.exclude.split(',') {
            let field = token
                .parse::<u8>()
                .map_err(|_| ApiError::BadRequest("Check field numbers".into()))?;
            if !(1..=12).contains(&field)
                || exclude.contains(&field)
                || survey
                    .points
                    .get(usize::from(field) - 1)
                    .is_none_or(|p| p.sample.is_none())
            {
                return Err(ApiError::BadRequest("Select a solved field once".into()));
            }
            exclude.push(field);
        }
    }
    Ok(ok(capture_pointing::check_model(&survey, &exclude)))
}

async fn check_survey(
    State(s): State<AppState>,
    body: Result<Json<capture_types::SurveyRequest>, JsonRejection>,
) -> ApiResult<capture_types::PointingSurvey> {
    let Json(request) = body.map_err(|e| ApiError::BadRequest(e.body_text()))?;
    at_rest(&s, true)?;
    Ok(ok(s
        .pointing
        .preview_survey(request)
        .map_err(ApiError::Device)?))
}

async fn change_survey(
    State(s): State<AppState>,
    body: Result<Json<capture_types::SurveyCommand>, JsonRejection>,
) -> ApiResult<capture_types::PointingSurvey> {
    let Json(command) = body.map_err(|e| ApiError::BadRequest(e.body_text()))?;
    if matches!(command, capture_types::SurveyCommand::Start { .. }) {
        at_rest(&s, true)?;
    }
    Ok(ok(s
        .pointing
        .survey_command(command)
        .map_err(ApiError::Device)?))
}

async fn polar(State(s): State<AppState>) -> ApiResponse<Option<capture_types::PolarAlignment>> {
    ok(s.pointing.polar())
}

async fn change_polar(
    State(s): State<AppState>,
    body: Result<Json<capture_types::PolarCommand>, JsonRejection>,
) -> ApiResult<capture_types::PolarAlignment> {
    use capture_types::{PlanStage, PolarCommand};
    let Json(command) = body.map_err(|e| ApiError::BadRequest(e.body_text()))?;
    if matches!(command, PolarCommand::Start { .. }) {
        if s.exposures
            .latest()
            .iter()
            .any(|r| !r.stage.ended() && !matches!(r.stage, ExposureStage::Paused { .. }))
            || s.director
                .state()
                .run
                .is_some_and(|r| !r.stage.ended() && !matches!(r.stage, PlanStage::Paused { .. }))
        {
            return Err(ApiError::Device(DeviceError::Rejected(
                "Pause the run first".into(),
            )));
        }
        if s.guider.latest().is_some_and(|g| !g.stage.ended()) {
            return Err(ApiError::Device(DeviceError::Rejected(
                "Stop guiding first".into(),
            )));
        }
    }
    Ok(ok(s
        .pointing
        .polar_command(command)
        .map_err(ApiError::Device)?))
}

async fn centering(State(s): State<AppState>) -> ApiResponse<Option<Centering>> {
    ok(s.pointing.latest())
}

/// Answers once the mount is about to slew. The end comes on the event
/// stream.
async fn start_centering(
    State(s): State<AppState>,
    body: Result<Json<CenteringRequest>, JsonRejection>,
) -> ApiResult<Centering> {
    let Json(request) = body.map_err(|e| ApiError::BadRequest(e.body_text()))?;
    tracing::info!(?request, "centring");
    Ok(ok(s.pointing.start(request).map_err(ApiError::Device)?))
}

/// A field check uses the requested sky direction, never a mount
/// position that may already have refraction applied.
async fn estimate_refraction(
    State(s): State<AppState>,
    body: Result<Json<capture_types::RefractionRequest>, JsonRejection>,
) -> ApiResult<capture_types::RefractionReport> {
    use capture_types::SightLine;
    let Json(request) = body.map_err(|e| ApiError::BadRequest(e.body_text()))?;
    let at = capture_device::frame::now_ms();
    let (altitude, azimuth) = match request.field {
        SightLine::Altitude { degrees } => (degrees, None),
        SightLine::Target { on } => {
            let site = s
                .rig
                .site()
                .ok_or_else(|| ApiError::BadRequest("Set the observing site".into()))?;
            let target = s.pointing.position_at(&on, at).map_err(ApiError::Device)?;
            if !(0.0..24.0).contains(&target.ra_hours)
                || !(-90.0..=90.0).contains(&target.dec_degrees)
            {
                return Err(ApiError::BadRequest("Check target coordinates".into()));
            }
            let (ra, dec) =
                capture_astro::apparent((target.ra_hours * 15., target.dec_degrees), at);
            let (az, alt) = capture_astro::horizontal(site, ra, dec, at);
            (alt, Some(az))
        }
    };
    let mut report = capture_astro::refraction::estimate(at, altitude, request.conditions)
        .map_err(|e| ApiError::BadRequest(e.to_string()))?;
    if let Some(az) = azimuth {
        report.azimuth_degrees = Some(az);
        report.orientation = Some(capture_astro::earth::report(at).quality);
    }
    Ok(ok(report))
}

async fn rehearse_flip(
    State(s): State<AppState>,
    body: Result<Json<capture_types::FlipCommand>, JsonRejection>,
) -> ApiResult<capture_types::FlipReport> {
    let Json(command) = body.map_err(|e| ApiError::BadRequest(e.body_text()))?;
    Ok(ok(s
        .exposures
        .rehearsal(command)
        .map_err(ApiError::Device)?))
}

async fn verify_angle(
    State(s): State<AppState>,
    body: Result<Json<capture_types::VerifyAngle>, JsonRejection>,
) -> ApiResult<()> {
    let Json(command) = body.map_err(|e| ApiError::BadRequest(e.body_text()))?;
    s.pointing
        .verify(command.started_at_ms, command.looks)
        .map_err(ApiError::Device)?;
    Ok(ok(()))
}

async fn cancel_centering(State(s): State<AppState>) -> ApiResult<()> {
    if !s.pointing.cancel() {
        return Err(ApiError::Device(DeviceError::Rejected(
            "No centring is under way".into(),
        )));
    }
    Ok(ok(()))
}

async fn guide_assistant(
    State(s): State<AppState>,
    body: Result<Json<capture_types::AssistantRequest>, JsonRejection>,
) -> ApiResult<Guiding> {
    let Json(request) = body.map_err(|e| ApiError::BadRequest(e.body_text()))?;
    Ok(ok(s
        .director
        .guide_assistant(request)
        .map_err(ApiError::Device)?))
}

async fn guide_darks(State(s): State<AppState>) -> ApiResponse<capture_types::GuideDarks> {
    ok(s.guider.darks())
}

async fn guide_dark_preview(
    State(s): State<AppState>,
    Path(id): Path<u64>,
    query: Result<Query<preview::View>, axum::extract::rejection::QueryRejection>,
) -> Result<Response, ApiError> {
    let Query(view) = query.map_err(|e| ApiError::BadRequest(e.body_text()))?;
    let permit = s.previews.acquire().await;
    let (frame, permit) = tokio::task::spawn_blocking(move || (s.guider.dark_frame(id), permit))
        .await
        .map_err(|e| ApiError::Internal(e.to_string()))?;
    let frame = frame
        .map_err(ApiError::Device)?
        .ok_or_else(|| ApiError::NotFound(format!("Unknown guide dark {id}")))?;
    preview_response(frame, view, permit).await
}

async fn edit_guide_darks(
    State(s): State<AppState>,
    body: Result<Json<capture_types::GuideDarkAction>, JsonRejection>,
) -> ApiResult<capture_types::GuideDarks> {
    let Json(action) = body.map_err(|e| ApiError::BadRequest(e.body_text()))?;
    let result = match action {
        capture_types::GuideDarkAction::Build {
            camera,
            seconds,
            frames,
            covered,
        } => s.director.build_darks(camera, seconds, frames, covered),
        change => s.guider.edit_darks(change).await,
    };
    Ok(ok(result.map_err(ApiError::Device)?))
}

async fn guide_star(
    State(s): State<AppState>,
    Path(camera): Path<DeviceId>,
) -> ApiResult<capture_types::GuideView> {
    find(&s, &camera.0)?;
    let permit = s.previews.acquire().await;
    let inspection = s
        .guider
        .inspect(&camera)
        .ok_or_else(|| ApiError::NotFound("Take a light or start Loop".into()))?;
    let view = tokio::task::spawn_blocking(move || {
        let mut renderer = permit;
        preview::guide_view(&mut renderer, camera, inspection)
    })
    .await
    .map_err(|e| ApiError::Internal(e.to_string()))?
    .map_err(|e| ApiError::Internal(format!("Cannot render guide star: {e}")))?;
    Ok(ok(view))
}

async fn guiding(State(s): State<AppState>) -> ApiResponse<Option<Guiding>> {
    ok(s.guider.latest())
}

/// Answers once it is about to look for a star. The rest comes on the event
/// stream.
async fn start_guiding(
    State(s): State<AppState>,
    body: Result<Json<GuideRequest>, JsonRejection>,
) -> ApiResult<Guiding> {
    let Json(request) = body.map_err(|e| ApiError::BadRequest(e.body_text()))?;
    tracing::info!(?request, "guiding");
    Ok(ok(s.guider.start(request).map_err(ApiError::Device)?))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct DitherBody {
    pixels: f64,
}

/// Answers once the star has its new place. The mount follows.
async fn dither(
    State(s): State<AppState>,
    body: Result<Json<DitherBody>, JsonRejection>,
) -> ApiResult<()> {
    let Json(DitherBody { pixels }) = body.map_err(|e| ApiError::BadRequest(e.body_text()))?;
    s.guider.dither(pixels).await.map_err(ApiError::Device)?;
    Ok(ok(()))
}

async fn stop_guiding(State(s): State<AppState>) -> ApiResult<()> {
    if !s.guider.stop() {
        return Err(ApiError::Device(DeviceError::Rejected(
            "Nothing is guiding".into(),
        )));
    }
    Ok(ok(()))
}

async fn director(State(s): State<AppState>) -> ApiResponse<DirectorState> {
    ok(s.director.state())
}

/// A task of its own, since a code is spent once PSF Guard has seen it,
/// even if whoever sent it goes away.
async fn pair_director(
    State(s): State<AppState>,
    headers: HeaderMap,
    body: Result<Json<DirectorPairing>, JsonRejection>,
) -> ApiResult<DirectorState> {
    s.access.check(&headers, Role::Configure)?;
    let Json(wanted) = body.map_err(|e| ApiError::BadRequest(e.body_text()))?;
    let paired = tokio::spawn(async move { s.director.pair(wanted).await }).await;
    let paired = paired.map_err(|e| ApiError::Internal(e.to_string()))?;
    Ok(ok(paired.map_err(ApiError::Device)?))
}

async fn unpair_director(
    State(s): State<AppState>,
    headers: HeaderMap,
) -> ApiResult<DirectorState> {
    s.access.check(&headers, Role::Configure)?;
    Ok(ok(s.director.unpair().await.map_err(ApiError::Device)?))
}

async fn limit_uploads(
    State(s): State<AppState>,
    headers: HeaderMap,
    body: Result<Json<capture_types::UploadLimit>, JsonRejection>,
) -> ApiResult<DirectorState> {
    s.access.check(&headers, Role::Configure)?;
    let Json(limit) = body.map_err(|e| ApiError::BadRequest(e.body_text()))?;
    Ok(ok(s
        .director
        .limit_uploads(limit)
        .map_err(ApiError::Device)?))
}

async fn set_director(
    State(s): State<AppState>,
    headers: HeaderMap,
    body: Result<Json<DirectorSettings>, JsonRejection>,
) -> ApiResult<DirectorState> {
    s.access.check(&headers, Role::Configure)?;
    let Json(settings) = body.map_err(|e| ApiError::BadRequest(e.body_text()))?;
    Ok(ok(s.director.set(settings).map_err(ApiError::Device)?))
}

async fn refresh_director(State(s): State<AppState>) -> ApiResult<DirectorState> {
    Ok(ok(s.director.refresh().await.map_err(ApiError::Device)?))
}

async fn change_nights(
    State(s): State<AppState>,
    headers: HeaderMap,
    body: Result<Json<capture_types::NightlyCommand>, JsonRejection>,
) -> ApiResult<DirectorState> {
    use capture_types::NightlyAction;
    let Json(request) = body.map_err(|e| ApiError::BadRequest(e.body_text()))?;
    if matches!(
        request.action,
        NightlyAction::Enable | NightlyAction::Resume
    ) {
        s.access.check(&headers, Role::Configure)?;
    }
    let result = tokio::task::spawn_blocking(move || s.director.nightly(request))
        .await
        .map_err(|e| ApiError::Internal(e.to_string()))?;
    Ok(ok(result.map_err(ApiError::Device)?))
}

/// Answers once the run has started. Without a body, nobody stays with the
/// rig.
async fn start_plan(
    State(s): State<AppState>,
    body: Result<Option<Json<PlanStart>>, JsonRejection>,
) -> ApiResult<DirectorState> {
    let how = body.map_err(|e| ApiError::BadRequest(e.body_text()))?;
    let how = how.map(|Json(how)| how).unwrap_or_default();
    // the night is worked out first, which takes a moment
    let started = tokio::spawn(async move { s.director.start(how) }).await;
    let started = started.map_err(|e| ApiError::Internal(e.to_string()))?;
    Ok(ok(started.map_err(ApiError::Device)?))
}

async fn pause_plan(State(s): State<AppState>) -> ApiResult<DirectorState> {
    Ok(ok(s.director.pause().map_err(ApiError::Device)?))
}

async fn resume_plan(State(s): State<AppState>) -> ApiResult<DirectorState> {
    Ok(ok(s.director.resume().map_err(ApiError::Device)?))
}

async fn queue_plan_action(
    State(s): State<AppState>,
    body: Result<Json<capture_types::PlanChange>, JsonRejection>,
) -> ApiResult<DirectorState> {
    let Json(change) = body.map_err(|e| ApiError::BadRequest(e.body_text()))?;
    Ok(ok(s
        .director
        .queue_action(change)
        .map_err(ApiError::Device)?))
}

async fn remove_plan_action(State(s): State<AppState>) -> ApiResult<DirectorState> {
    Ok(ok(s.director.remove_action().map_err(ApiError::Device)?))
}

async fn queue_plan_focus(
    State(s): State<AppState>,
    body: Result<Json<AutofocusRequest>, JsonRejection>,
) -> ApiResult<DirectorState> {
    let Json(request) = body.map_err(|e| ApiError::BadRequest(e.body_text()))?;
    Ok(ok(s
        .director
        .queue_focus(request)
        .map_err(ApiError::Device)?))
}

async fn remove_plan_focus(State(s): State<AppState>) -> ApiResult<DirectorState> {
    Ok(ok(s.director.remove_focus().map_err(ApiError::Device)?))
}

async fn stop_plan(State(s): State<AppState>) -> ApiResult<DirectorState> {
    Ok(ok(s.director.stop().map_err(ApiError::Device)?))
}

async fn safety(State(s): State<AppState>) -> ApiResponse<SafetyState> {
    ok(s.safety.state())
}

async fn answer_for_source(
    State(s): State<AppState>,
    headers: HeaderMap,
    body: Result<Json<SafetyOverride>, JsonRejection>,
) -> ApiResult<SafetyState> {
    require_console(&headers)?;
    let Json(wanted) = body.map_err(|e| ApiError::BadRequest(e.body_text()))?;
    Ok(ok(s
        .safety
        .answer_for(&wanted)
        .map_err(ApiError::Device)?))
}

fn require_console(headers: &HeaderMap) -> Result<(), ApiError> {
    let actor = capture_device::operator::current();
    // A signed-in browser has a local session. On a rig without accounts,
    // require the same-origin POST made by its loopback console. The site
    // middleware has already checked the request origin.
    let local_browser = headers
        .get("sec-fetch-site")
        .is_some_and(|v| v == "same-origin")
        || (headers.contains_key(header::ORIGIN) && headers.contains_key(header::HOST));
    if actor.source != capture_types::CommandSource::Console
        || headers.contains_key(header::AUTHORIZATION)
        || (actor.account.is_none() && !local_browser)
    {
        return Err(ApiError::Forbidden(
            "Use the rig console for this action".into(),
        ));
    }
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CheckRoof {
    roof: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ConfirmRoof {
    roof: String,
    confirmation: String,
}

fn attended(s: &AppState, headers: &HeaderMap) -> Result<(), ApiError> {
    require_console(headers)?;
    s.access.check(headers, Role::Configure)?;
    at_rest(s, true)
}

async fn check_roof(
    State(s): State<AppState>,
    headers: HeaderMap,
    body: Result<Json<CheckRoof>, JsonRejection>,
) -> ApiResult<capture_types::RoofCheck> {
    attended(&s, &headers)?;
    let Json(wanted) = body.map_err(|e| ApiError::BadRequest(e.body_text()))?;
    Ok(ok(s
        .safety
        .check_roof(&wanted.roof)
        .map_err(ApiError::Device)?))
}

async fn open_roof(
    State(s): State<AppState>,
    headers: HeaderMap,
    body: Result<Json<ConfirmRoof>, JsonRejection>,
) -> ApiResult<SafetyState> {
    attended(&s, &headers)?;
    let Json(wanted) = body.map_err(|e| ApiError::BadRequest(e.body_text()))?;
    Ok(ok(s
        .safety
        .open_roof(&wanted.roof, &wanted.confirmation)
        .map_err(ApiError::Device)?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DomeName {
    dome: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ConfirmFollow {
    dome: String,
    confirmation: String,
}

async fn check_dome(
    State(s): State<AppState>,
    headers: HeaderMap,
    body: Result<Json<DomeName>, JsonRejection>,
) -> ApiResult<capture_types::FollowCheck> {
    attended(&s, &headers)?;
    let Json(wanted) = body.map_err(|e| ApiError::BadRequest(e.body_text()))?;
    Ok(ok(s
        .safety
        .check_follow(&wanted.dome)
        .map_err(ApiError::Device)?))
}

async fn start_follow(
    State(s): State<AppState>,
    headers: HeaderMap,
    body: Result<Json<ConfirmFollow>, JsonRejection>,
) -> ApiResult<SafetyState> {
    attended(&s, &headers)?;
    let Json(wanted) = body.map_err(|e| ApiError::BadRequest(e.body_text()))?;
    Ok(ok(s
        .safety
        .follow(&wanted.dome, &wanted.confirmation)
        .map_err(ApiError::Device)?))
}

async fn end_follow(
    State(s): State<AppState>,
    headers: HeaderMap,
    body: Result<Json<DomeName>, JsonRejection>,
) -> ApiResult<SafetyState> {
    attended(&s, &headers)?;
    let Json(wanted) = body.map_err(|e| ApiError::BadRequest(e.body_text()))?;
    Ok(ok(s
        .safety
        .end_follow(&wanted.dome)
        .map_err(ApiError::Device)?))
}

async fn clear_follow(
    State(s): State<AppState>,
    headers: HeaderMap,
    body: Result<Json<DomeName>, JsonRejection>,
) -> ApiResult<SafetyState> {
    attended(&s, &headers)?;
    let Json(wanted) = body.map_err(|e| ApiError::BadRequest(e.body_text()))?;
    Ok(ok(s
        .safety
        .clear_follow(&wanted.dome)
        .await
        .map_err(ApiError::Device)?))
}

async fn close_roof(State(s): State<AppState>) -> ApiResult<SafetyState> {
    tracing::info!("close the roof");
    Ok(ok(s.safety.close_roof().map_err(ApiError::Device)?))
}

async fn shut_down(State(s): State<AppState>) -> ApiResult<SafetyState> {
    tracing::info!("shut down");
    let state = s.safety.shut_down().map_err(ApiError::Device)?;
    // whatever is not under way need not end
    s.exposures.finish_manual();
    let suspension = s.director.stop_nights();
    let _ = s.director.stop();
    for run in s.exposures.latest() {
        let _ = s.exposures.end(&run.request.camera);
    }
    suspension.map_err(ApiError::Device)?;
    Ok(ok(state))
}

async fn drill(
    State(s): State<AppState>,
    body: Result<Json<SafetyDrill>, JsonRejection>,
) -> ApiResult<SafetyState> {
    let Json(wanted) = body.map_err(|e| ApiError::BadRequest(e.body_text()))?;
    Ok(ok(s.safety.drill(&wanted).map_err(ApiError::Device)?))
}

async fn safety_settings(
    State(s): State<AppState>,
    headers: HeaderMap,
) -> ApiResult<SafetySettings> {
    s.access.check(&headers, Role::Configure)?;
    Ok(ok(s.safety.settings()))
}

async fn set_safety_settings(
    State(s): State<AppState>,
    headers: HeaderMap,
    body: Result<Json<SafetySettings>, JsonRejection>,
) -> ApiResult<SafetyState> {
    s.access.check(&headers, Role::Configure)?;
    let Json(wanted) = body.map_err(|e| ApiError::BadRequest(e.body_text()))?;
    if wanted.sources.iter().any(|source| source.opens) {
        require_console(&headers)?;
    }
    Ok(ok(s.safety.set(wanted).map_err(ApiError::Device)?))
}

async fn test_source(
    State(s): State<AppState>,
    headers: HeaderMap,
    body: Result<Json<SafetySource>, JsonRejection>,
) -> ApiResult<SafetyTest> {
    s.access.check(&headers, Role::Configure)?;
    let Json(source) = body.map_err(|e| ApiError::BadRequest(e.body_text()))?;
    Ok(ok(s
        .safety
        .test_here(source)
        .await
        .map_err(ApiError::Device)?))
}

#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct HoldAutomation {
    /// Stop the scheduled exposures now. By default they finish first.
    #[serde(default)]
    interrupt: bool,
}

#[derive(Debug, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct ReleaseAutomation {
    /// The current equipment hold's since_ms.
    since_ms: u64,
}

async fn reserve_device(
    State(s): State<AppState>,
    body: Result<Json<capture_types::ReserveDevice>, JsonRejection>,
) -> ApiResult<capture_types::DeviceReservation> {
    let Json(request) = body.map_err(|e| ApiError::BadRequest(e.body_text()))?;
    Ok(ok(s
        .director
        .reserve_device(request)
        .map_err(ApiError::Device)?))
}

async fn release_device(
    State(s): State<AppState>,
    body: Result<Json<capture_types::ReleaseDevice>, JsonRejection>,
) -> ApiResult<()> {
    let Json(request) = body.map_err(|e| ApiError::BadRequest(e.body_text()))?;
    s.rig.release_device(&request).map_err(ApiError::Device)?;
    Ok(ok(()))
}

async fn pause_policy(
    State(s): State<AppState>,
    body: Result<Json<capture_types::PausePolicy>, JsonRejection>,
) -> ApiResult<Vec<capture_types::PolicyHold>> {
    let Json(request) = body.map_err(|e| ApiError::BadRequest(e.body_text()))?;
    Ok(ok(s
        .director
        .pause_policy(request)
        .map_err(ApiError::Device)?))
}

async fn release_policy(
    State(s): State<AppState>,
    body: Result<Json<capture_types::ReleasePolicy>, JsonRejection>,
) -> ApiResult<Vec<capture_types::PolicyHold>> {
    let Json(request) = body.map_err(|e| ApiError::BadRequest(e.body_text()))?;
    Ok(ok(s
        .director
        .release_policy(request)
        .map_err(ApiError::Device)?))
}

async fn automation(State(s): State<AppState>) -> ApiResponse<capture_types::AutomationState> {
    ok(capture_types::AutomationState {
        hold: s.exposures.automation_hold(),
    })
}

async fn hold_automation(
    State(s): State<AppState>,
    body: Result<Json<HoldAutomation>, JsonRejection>,
) -> ApiResult<capture_types::AutomationState> {
    let Json(how) = body.map_err(|e| ApiError::BadRequest(e.body_text()))?;
    let held = s
        .director
        .hold_automation(how.interrupt)
        .map_err(ApiError::Device)?;
    Ok(ok(capture_types::AutomationState { hold: Some(held) }))
}

async fn release_automation(
    State(s): State<AppState>,
    body: Result<Json<ReleaseAutomation>, JsonRejection>,
) -> ApiResult<capture_types::AutomationState> {
    let Json(current) = body.map_err(|e| ApiError::BadRequest(e.body_text()))?;
    s.director
        .release_automation(current.since_ms)
        .map_err(ApiError::Device)?;
    Ok(ok(capture_types::AutomationState { hold: None }))
}

async fn routines(State(s): State<AppState>) -> ApiResult<capture_types::RoutineState> {
    Ok(ok(s.exposures.routines().map_err(ApiError::Device)?))
}

async fn check_routines(
    State(s): State<AppState>,
    body: Result<Json<capture_types::RoutineBook>, JsonRejection>,
) -> ApiResult<capture_types::RoutineState> {
    let Json(book) = body.map_err(|e| ApiError::BadRequest(e.body_text()))?;
    Ok(ok(s
        .exposures
        .check_routines(book)
        .map_err(ApiError::Device)?))
}

async fn save_routines(
    State(s): State<AppState>,
    headers: HeaderMap,
    body: Result<Json<capture_types::RoutineBook>, JsonRejection>,
) -> ApiResult<capture_types::RoutineState> {
    s.access.check(&headers, Role::Configure)?;
    let Json(book) = body.map_err(|e| ApiError::BadRequest(e.body_text()))?;
    Ok(ok(s
        .director
        .save_routines(book)
        .map_err(ApiError::Device)?))
}

async fn start_routine(
    State(s): State<AppState>,
    body: Result<Json<capture_types::InvokeRoutine>, JsonRejection>,
) -> ApiResult<capture_types::RoutineRun> {
    let Json(request) = body.map_err(|e| ApiError::BadRequest(e.body_text()))?;
    Ok(ok(s
        .director
        .run_routine(request)
        .map_err(ApiError::Device)?))
}

async fn cancel_routine(
    State(s): State<AppState>,
    body: Result<Json<capture_types::CancelRoutine>, JsonRejection>,
) -> ApiResult<capture_types::RoutineRun> {
    let Json(request) = body.map_err(|e| ApiError::BadRequest(e.body_text()))?;
    Ok(ok(s
        .exposures
        .cancel_routine(&request.id)
        .map_err(ApiError::Device)?))
}

async fn acknowledge_routine(
    State(s): State<AppState>,
    body: Result<Json<capture_types::CancelRoutine>, JsonRejection>,
) -> ApiResult<capture_types::RoutineRun> {
    let Json(request) = body.map_err(|e| ApiError::BadRequest(e.body_text()))?;
    Ok(ok(s
        .exposures
        .acknowledge_routine(&request.id)
        .map_err(ApiError::Device)?))
}

async fn sequences(State(s): State<AppState>) -> ApiResponse<Vec<SavedSequence>> {
    ok(s.exposures.sequences())
}

async fn save_sequence(
    State(s): State<AppState>,
    body: Result<Json<SavedSequence>, JsonRejection>,
) -> ApiResult<Vec<SavedSequence>> {
    let Json(saved) = body.map_err(|e| ApiError::BadRequest(e.body_text()))?;
    Ok(ok(s
        .exposures
        .set_sequence(saved.name, Some(saved.request))
        .map_err(ApiError::Device)?))
}

async fn delete_sequence(
    State(s): State<AppState>,
    Path(name): Path<String>,
) -> ApiResult<Vec<SavedSequence>> {
    Ok(ok(s
        .exposures
        .set_sequence(name, None)
        .map_err(ApiError::Device)?))
}

async fn camera_loops(State(s): State<AppState>) -> ApiResponse<Vec<capture_types::CameraLoop>> {
    ok(s.exposures.camera_loops())
}

async fn start_loop(
    State(s): State<AppState>,
    body: Result<Json<capture_types::LoopRequest>, JsonRejection>,
) -> ApiResult<capture_types::CameraLoop> {
    let Json(request) = body.map_err(|e| ApiError::BadRequest(e.body_text()))?;
    Ok(ok(s
        .director
        .start_loop(request)
        .map_err(ApiError::Device)?))
}

async fn end_loop(
    State(s): State<AppState>,
    Path(camera): Path<DeviceId>,
) -> ApiResult<capture_types::CameraLoop> {
    Ok(ok(s
        .exposures
        .end_loop(&camera)
        .map_err(ApiError::Device)?))
}

async fn exposures(State(s): State<AppState>) -> ApiResponse<Vec<ExposureRun>> {
    ok(s.exposures.latest())
}

async fn check_exposures(
    State(s): State<AppState>,
    body: Result<Json<ExposureRequest>, JsonRejection>,
) -> ApiResult<capture_types::RunCheck> {
    let Json(request) = body.map_err(|e| ApiError::BadRequest(e.body_text()))?;
    Ok(ok(s.exposures.preview(request)))
}

/// Answers once the run has started.
async fn start_exposures(
    State(s): State<AppState>,
    body: Result<Json<ExposureRequest>, JsonRejection>,
) -> ApiResult<ExposureRun> {
    let Json(request) = body.map_err(|e| ApiError::BadRequest(e.body_text()))?;
    tracing::info!(?request, "exposure run");
    Ok(ok(s.exposures.start(request).map_err(ApiError::Device)?))
}

async fn queue_action(
    State(s): State<AppState>,
    Path(camera): Path<DeviceId>,
    body: Result<Json<RunAction>, JsonRejection>,
) -> ApiResult<ExposureRun> {
    let Json(action) = body.map_err(|e| ApiError::BadRequest(e.body_text()))?;
    Ok(ok(s
        .exposures
        .queue_action(&camera, action)
        .map_err(ApiError::Device)?))
}

async fn remove_action(
    State(s): State<AppState>,
    Path(camera): Path<DeviceId>,
) -> ApiResult<ExposureRun> {
    Ok(ok(s
        .exposures
        .remove_action(&camera)
        .map_err(ApiError::Device)?))
}

async fn queue_focus(
    State(s): State<AppState>,
    Path(camera): Path<DeviceId>,
    body: Result<Json<AutofocusRequest>, JsonRejection>,
) -> ApiResult<ExposureRun> {
    let Json(request) = body.map_err(|e| ApiError::BadRequest(e.body_text()))?;
    if request.camera != camera {
        return Err(ApiError::BadRequest("Choose the run's camera".into()));
    }
    Ok(ok(s
        .exposures
        .queue_focus(request)
        .map_err(ApiError::Device)?))
}

async fn remove_focus(
    State(s): State<AppState>,
    Path(camera): Path<DeviceId>,
) -> ApiResult<ExposureRun> {
    Ok(ok(s
        .exposures
        .remove_focus(&camera)
        .map_err(ApiError::Device)?))
}

async fn pause_exposures(
    State(s): State<AppState>,
    Path(camera): Path<DeviceId>,
) -> ApiResult<ExposureRun> {
    Ok(ok(s.exposures.pause(&camera).map_err(ApiError::Device)?))
}

async fn resume_exposures(
    State(s): State<AppState>,
    Path(camera): Path<DeviceId>,
) -> ApiResult<ExposureRun> {
    Ok(ok(s.exposures.resume(&camera).map_err(ApiError::Device)?))
}

async fn step_exposures(
    State(s): State<AppState>,
    Path(camera): Path<DeviceId>,
) -> ApiResult<ExposureRun> {
    Ok(ok(s.exposures.step(&camera).map_err(ApiError::Device)?))
}

async fn end_exposures(
    State(s): State<AppState>,
    Path(camera): Path<DeviceId>,
) -> ApiResult<ExposureRun> {
    Ok(ok(s.exposures.end(&camera).map_err(ApiError::Device)?))
}

/// A preview of a camera's newest frame. The run in the name keeps a
/// browser from showing a frame it kept from before a restart.
async fn frame(
    State(s): State<AppState>,
    Path((id, name)): Path<(String, String)>,
    query: Result<Query<preview::View>, axum::extract::rejection::QueryRejection>,
) -> Result<Response, ApiError> {
    let Query(view) = query.map_err(|e| ApiError::BadRequest(e.body_text()))?;
    let permit = s.previews.acquire().await;
    let device = find(&s, &id)?;
    let frame = device
        .frame()
        .filter(|f| s.rig.bus().version_in(&name) == Some(f.summary.sequence))
        .ok_or_else(|| {
            ApiError::NotFound(format!("{id} no longer has frame {name}, or never did"))
        })?;
    // Only the live frame URL includes the daemon session. A journal ID
    // can be reused by another data folder at the same address.
    let mut response = preview_response(frame, view, permit).await?;
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("private, max-age=31536000, immutable"),
    );
    Ok(response)
}

async fn preview_response(
    frame: capture_device::Frame,
    view: preview::View,
    mut renderer: tokio::sync::OwnedMutexGuard<preview::Renderer>,
) -> Result<Response, ApiError> {
    view.check(&frame).map_err(ApiError::BadRequest)?;
    let mime = if view.is_tile() {
        "image/png"
    } else {
        "image/jpeg"
    };
    let data =
        tokio::task::spawn_blocking(move || renderer.render(&frame, view, preview::MAX_SIDE))
            .await
            .map_err(|e| ApiError::Internal(e.to_string()))?
            .map_err(|e| ApiError::Internal(format!("The preview could not be made: {e}")))?;
    Ok((
        [
            (header::CONTENT_TYPE, mime),
            (header::CACHE_CONTROL, "no-store"),
        ],
        data,
    )
        .into_response())
}

/// Stops mounts, focusers, rotators, cover motors, lamps and exposures.
/// Succeeds only if every one of those devices confirmed it; the error
/// names the ones that did not. A filter wheel is left to reach its slot,
/// since it cannot stop between two.
async fn stop(State(s): State<AppState>) -> ApiResult<Vec<DeviceId>> {
    tracing::info!("stop");
    s.exposures.finish_manual();
    let suspension = s.director.stop_nights();
    let _ = s.director.stop();
    let roof = s.safety.stop_and_confirm();
    let stoppable = s.rig.devices().iter().filter(|d| {
        matches!(
            d.info().class,
            DeviceClass::Mount
                | DeviceClass::Focuser
                | DeviceClass::Camera
                | DeviceClass::Rotator
                | DeviceClass::CoverCalibrator
        )
    });
    let devices = futures_util::future::join_all(
        stoppable.map(async |d| (d, d.command(DeviceCommand::Abort {}).await)),
    );
    let (roof, results) = tokio::join!(roof, devices);
    let mut failures: Vec<String> = results
        .iter()
        .filter_map(|(d, result)| {
            let error = result.as_ref().err()?;
            Some(format!("{} may not have stopped: {error}", d.info().name))
        })
        .collect();
    if let Err(error) = roof {
        failures.push(error);
    }
    if let Err(error) = suspension {
        failures.push(error.to_string());
    }
    if !failures.is_empty() {
        return Err(ApiError::Device(DeviceError::Uncertain(
            failures.join(". "),
        )));
    }
    Ok(ok(results.iter().map(|(d, _)| d.id().clone()).collect()))
}

/// A listener that outlives the server, so that the next one goes on with
/// it and no caller is turned away between the two.
struct Lasting(Arc<tokio::net::TcpListener>);

impl axum::serve::Listener for Lasting {
    type Io = tokio::net::TcpStream;
    type Addr = std::net::SocketAddr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        loop {
            match self.0.accept().await {
                Ok(caller) => return caller,
                Err(e) => {
                    // one caller that left, or too many open files
                    tracing::debug!(error = %e, "accept");
                    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                }
            }
        }
    }

    fn local_addr(&self) -> std::io::Result<Self::Addr> {
        self.0.local_addr()
    }
}

/// Serves the API until `shutdown` completes.
pub async fn serve(
    listener: Arc<tokio::net::TcpListener>,
    state: AppState,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> std::io::Result<()> {
    let (stopping, focus) = (state.stopping.clone(), state.focus.clone());
    let (exposures, guider) = (state.exposures.clone(), state.guider.clone());
    let guiding = guider.clone();
    let (director, safety) = (state.director.clone(), state.safety.clone());
    // before a plan goes on that has to ask it
    let _alerts = state.alerts.start(&state.rig);
    let checkpoints = checkpoint::watch(&state);
    exposures.watch_safety_hooks();
    safety.begin();
    director.begin();
    let verifier = checkpoint::verify(&state);
    let _live = live::start(state.clone());
    axum::serve(Lasting(listener), router(state))
        .with_graceful_shutdown(async move {
            shutdown.await;
            // end the event streams, or the server would wait on them
            stopping.send_replace(true);
            // and take no light that would wait for a whole run first
            focus.close();
            director.close();
            exposures.close();
            safety.close();
            guiding.stop();
            safety.finish_opening().await;
        })
        .await?;
    if let Some(worker) = verifier {
        worker.await.map_err(std::io::Error::other)?;
    }
    if let Some(sampler) = checkpoints {
        sampler.await.map_err(std::io::Error::other)?;
    }
    // its devices are about to go
    let _ = tokio::time::timeout(GUIDING_END, guider.ended()).await;
    Ok(())
}

#[cfg(test)]
#[path = "../../capture-safety/tests/fake/mod.rs"]
mod fake;

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::Request;
    use capture_device::OwnerConfig;
    use capture_types::DeviceId;
    use http_body_util::BodyExt;
    use serde_json::{Value, json};
    use tower::ServiceExt;

    fn app() -> (Router, Arc<Rig>) {
        let mut rig = Rig::in_memory().unwrap();
        rig.add(
            DeviceId::new("guide"),
            Box::new(capture_driver_sim::SimCamera::new(320, 240)),
            OwnerConfig::default(),
        )
        .unwrap();
        let rig = Arc::new(rig);
        (
            router(AppState::new(rig.clone(), "test", Access::loopback())),
            rig,
        )
    }

    async fn call(
        app: &Router,
        method: &str,
        uri: &str,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let mut request = Request::builder().method(method).uri(uri);
        let body = match body {
            Some(v) => {
                request = request.header("content-type", "application/json");
                Body::from(v.to_string())
            }
            None => Body::empty(),
        };
        let response = app
            .clone()
            .oneshot(request.body(body).unwrap())
            .await
            .unwrap();
        let status = response.status();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        (status, serde_json::from_slice(&bytes).unwrap())
    }

    #[tokio::test]
    async fn routines_reject_scripts_recursion_and_light_frames() {
        let (app, rig) = app();
        let book = |step: Value| json!({"revision":0,"routines":[{"camera":"guide","name":"Check","hooks":[],"steps":[step]}]});
        for step in [
            json!({"op":"script","text":"print(1)"}),
            json!({"op":"routine","name":"Check"}),
            json!({"op":"expose","seconds":1}),
            json!({"op":"note","text":"Hi","command":"expose"}),
        ] {
            let (status, _) = call(&app, "PUT", "/api/v1/routines", Some(book(step))).await;
            assert_eq!(status, StatusCode::BAD_REQUEST);
        }
        let saved = book(json!({"op":"snapshot"}));
        let (status, preview) =
            call(&app, "POST", "/api/v1/routines/check", Some(saved.clone())).await;
        assert_eq!(status, StatusCode::OK, "{preview:?}");
        let (_, before) = call(&app, "GET", "/api/v1/routines", None).await;
        assert_eq!(before["data"]["book"]["routines"], json!([]));
        let (status, after) = call(&app, "PUT", "/api/v1/routines", Some(saved)).await;
        assert_eq!(status, StatusCode::OK, "{after:?}");
        assert_eq!(after["data"]["book"]["revision"], 1);
        let (status, start) = call(
            &app,
            "POST",
            "/api/v1/routines/start",
            Some(json!({"revision":1,"name":"Check"})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{start:?}");
        assert_eq!(start["data"]["stage"]["stage"], "running");
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                let (_, next) = call(&app, "GET", "/api/v1/routines", None).await;
                if next["data"]["recent"][0]["stage"]["stage"] == "complete" {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        rig.shutdown(std::time::Duration::from_secs(1));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn what_watches_the_rig() {
        let (app, rig) = app();
        let (_, v) = call(&app, "GET", "/api/v1/safety", None).await;
        assert_eq!(v["data"]["verdict"], json!({"is": "unwatched"}));
        let server = fake::Server::start().await;
        let weather = json!({
            "name": "Weather", "kind": "monitor", "address": server.address, "response": "hold",
        });
        let test = Some(weather.clone());
        let (status, v) = call(&app, "POST", "/api/v1/safety/test", test).await;
        assert_eq!(
            (status, &v["data"]["reading"]["safe"]),
            (StatusCode::OK, &json!(true))
        );

        let path = "/api/v1/safety/settings";
        let twice = json!({"sources": [weather, weather]});
        let (status, v) = call(&app, "PUT", path, Some(twice)).await;
        assert_eq!(
            (status, &v["code"]),
            (StatusCode::CONFLICT, &json!("rejected"))
        );
        let once = json!({"sources": [weather]});
        let (status, v) = call(&app, "PUT", path, Some(once)).await;
        assert_eq!(status, StatusCode::OK, "{v}");
        assert_eq!(v["data"]["verdict"]["is"], "unsafe");
        let (_, v) = call(&app, "GET", path, None).await;
        assert_eq!(v["data"]["sources"][0]["name"], "Weather");
        let (_, v) = call(&app, "GET", "/api/v1/journal?limit=5", None).await;
        let entries = v["data"].as_array().unwrap();
        assert!(
            entries
                .iter()
                .any(|e| e["record"]["kind"] == "safety_changed")
        );
        assert!(
            entries
                .iter()
                .any(|e| e["record"]["kind"] == "manual_action"
                    && e["record"]["route"] == "/safety/settings"
                    && e["record"]["actor"]["source"] == "console")
        );

        let path = "/api/v1/safety/override";
        let mine = json!({"source": "Weather", "minutes": 5});
        assert_eq!(
            call(&app, "POST", path, Some(mine.clone())).await.0,
            StatusCode::FORBIDDEN
        );
        let request = || {
            Request::builder()
                .method("POST")
                .uri(path)
                .header("content-type", "application/json")
                .header("host", "127.0.0.1:7340")
                .header("origin", "http://127.0.0.1:7340")
        };
        for builder in [
            request().extension(FromMcp),
            request().header("authorization", "Bearer test"),
        ] {
            let result = app
                .clone()
                .oneshot(builder.body(Body::from(mine.to_string())).unwrap())
                .await
                .unwrap();
            assert_eq!(result.status(), StatusCode::FORBIDDEN);
        }
        let response = app
            .clone()
            .oneshot(request().body(Body::from(mine.to_string())).unwrap())
            .await
            .unwrap();
        let v: Value =
            serde_json::from_slice(&response.into_body().collect().await.unwrap().to_bytes())
                .unwrap();
        assert_eq!(v["data"]["verdict"]["is"], "safe", "{v}");
        let other = json!({"source": "Rain", "minutes": 5});
        let response = app
            .clone()
            .oneshot(request().body(Body::from(other.to_string())).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::CONFLICT);

        // there is no roof, and nothing to see of one that only waits
        let (status, _) = call(&app, "POST", "/api/v1/safety/close", None).await;
        assert_eq!(status, StatusCode::CONFLICT);
        let drill = Some(json!({"source": "Weather"}));
        let (status, v) = call(&app, "POST", "/api/v1/safety/drill", drill).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert!(v["error"].as_str().unwrap().contains("only waits"), "{v}");
        let (status, v) = call(&app, "POST", "/api/v1/safety/shutdown", None).await;
        assert_eq!(
            (status, &v["data"]["acting"]),
            (StatusCode::OK, &json!(true))
        );
        rig.shutdown(std::time::Duration::from_secs(1));
    }

    #[tokio::test]
    async fn health_and_devices() {
        let (app, rig) = app();
        let (status, v) = call(&app, "GET", "/api/v1/health", None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(v["success"], true);
        assert_eq!(v["data"]["version"], "test");
        assert_eq!(v["data"]["devices"], 1);
        assert!(v.get("code").is_none());

        let (_, v) = call(&app, "GET", "/api/v1/devices", None).await;
        assert_eq!(v["data"][0]["id"], "guide");
        assert_eq!(v["data"][0]["class"], "camera");
        assert_eq!(v["data"][0]["backend"], "simulator");

        let (status, v) = call(&app, "GET", "/api/v1/devices/nope", None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(v["success"], false);
        assert_eq!(v["code"], "not_found");

        let (status, v) = call(&app, "GET", "/api/v1/nothing", None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(v["code"], "not_found");
        rig.shutdown(std::time::Duration::from_secs(1));
    }

    #[tokio::test]
    async fn commands_run_through_the_owner() {
        let (app, rig) = app();
        let uri = "/api/v1/devices/guide/commands";
        let (status, v) = call(
            &app,
            "POST",
            uri,
            Some(json!({"command": "expose", "seconds": 1.0, "save": false})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{v}");
        let frame = &v["data"]["state"]["last_frame"];
        assert_eq!(frame["sequence"], 1);
        // the measurements follow in their own time
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        let analysis = loop {
            let (_, v) = call(&app, "GET", "/api/v1/devices/guide", None).await;
            let analysis = v["data"]["state"]["last_analysis"].clone();
            if !analysis.is_null() {
                break analysis;
            }
            assert!(std::time::Instant::now() < deadline, "{v}");
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        };
        assert_eq!(analysis["result"], "done");
        assert_eq!(analysis["sequence"], 1);
        assert!(!analysis["stats"]["stars"].as_array().unwrap().is_empty());

        let (status, v) = call(&app, "POST", uri, Some(json!({"command": "park"}))).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(v["code"], "rejected");

        let (status, v) = call(&app, "POST", uri, Some(json!({"command": "explode"}))).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(v["code"], "bad_request");
        assert!(v["error"].as_str().unwrap().contains("explode"), "{v}");

        let (status, _) = call(
            &app,
            "POST",
            "/api/v1/devices/nope/commands",
            Some(json!({"command": "abort"})),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        rig.shutdown(std::time::Duration::from_secs(1));
    }

    #[tokio::test]
    async fn the_journal_lists_commands_newest_first() {
        let (app, rig) = app();
        let uri = "/api/v1/devices/guide/commands";
        call(
            &app,
            "POST",
            uri,
            Some(json!({"command": "expose", "seconds": 1.0, "save": false})),
        )
        .await;
        let (status, v) = call(&app, "GET", "/api/v1/journal?limit=2", None).await;
        assert_eq!(status, StatusCode::OK, "{v}");
        let entries = v["data"].as_array().unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0]["record"]["kind"], "command_finished");
        assert_eq!(entries[0]["record"]["outcome"]["result"], "done");
        assert_eq!(entries[1]["record"]["kind"], "command_issued");
        assert_eq!(entries[1]["device"], "guide");
        let before = entries[1]["seq"].as_u64().unwrap();
        let (_, v) = call(
            &app,
            "GET",
            &format!("/api/v1/journal?before={before}"),
            None,
        )
        .await;
        assert!(
            v["data"]
                .as_array()
                .unwrap()
                .iter()
                .all(|e| e["seq"].as_u64() < Some(before))
        );
        let (status, v) = call(&app, "GET", "/api/v1/journal?limit=many", None).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{v}");
        rig.shutdown(std::time::Duration::from_secs(1));
    }

    /// Reads SSE events from a response until `count` have arrived.
    async fn read_events(body: Body, count: usize) -> Vec<(String, Value)> {
        let mut body = body;
        let mut text = String::new();
        let mut events = Vec::new();
        while events.len() < count {
            let frame = tokio::time::timeout(std::time::Duration::from_secs(5), body.frame())
                .await
                .expect("an event in time")
                .expect("the stream is open")
                .unwrap();
            if let Ok(data) = frame.into_data() {
                text.push_str(std::str::from_utf8(&data).unwrap());
            }
            while let Some(end) = text.find("\n\n") {
                let block: String = text.drain(..end + 2).collect();
                let mut id = None;
                let mut data = None;
                for line in block.lines() {
                    if let Some(v) = line.strip_prefix("id:") {
                        id = Some(v.trim().to_string());
                    } else if let Some(v) = line.strip_prefix("data:") {
                        data = serde_json::from_str(v.trim()).ok();
                    }
                }
                if let (Some(id), Some(data)) = (id, data) {
                    events.push((id, data));
                }
            }
        }
        events
    }

    async fn open_stream(app: &Router, last_event_id: Option<&str>) -> Body {
        let mut request = Request::builder().uri("/api/v1/events");
        if let Some(id) = last_event_id {
            request = request.header("last-event-id", id);
        }
        let response = app
            .clone()
            .oneshot(request.body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()["content-type"], "text/event-stream");
        response.into_body()
    }

    #[tokio::test]
    async fn the_event_stream_starts_with_a_snapshot_and_resumes() {
        let (app, rig) = app();
        assert!(
            rig.get("guide")
                .unwrap()
                .settled(std::time::Duration::from_secs(2))
                .await
        );
        let first = read_events(open_stream(&app, None).await, 1).await;
        let (snapshot_id, snapshot) = &first[0];
        assert_eq!(snapshot["type"], "snapshot");
        assert_eq!(snapshot["devices"][0]["id"], "guide");
        let snapshot_version = snapshot["version"].as_u64().unwrap();
        assert_eq!(rig.bus().version_in(snapshot_id), Some(snapshot_version));

        // a command while the client is away
        let uri = "/api/v1/devices/guide/commands";
        call(
            &app,
            "POST",
            uri,
            Some(json!({"command": "expose", "seconds": 1.0, "save": false})),
        )
        .await;

        // it reconnects and gets what it missed, in order, no snapshot
        let missed = read_events(open_stream(&app, Some(snapshot_id)).await, 3).await;
        let versions: Vec<u64> = missed
            .iter()
            .map(|(_, e)| e["version"].as_u64().unwrap())
            .collect();
        assert_eq!(
            versions,
            [
                snapshot_version + 1,
                snapshot_version + 2,
                snapshot_version + 3
            ]
        );
        assert_eq!(missed[0].1["type"], "journal");
        assert_eq!(missed[0].1["entry"]["record"]["kind"], "command_issued");
        assert!(missed.iter().any(|(_, e)| e["type"] == "device"));

        // Even an empty replay has an explicit boundary, so the console
        // can notify only for subsequent changes.
        let cursor = rig.bus().event_id(rig.bus().version());
        let mut current = open_stream(&app, Some(&cursor)).await;
        let frame = tokio::time::timeout(std::time::Duration::from_secs(5), current.frame())
            .await
            .unwrap()
            .unwrap()
            .unwrap()
            .into_data()
            .unwrap();
        assert!(
            std::str::from_utf8(&frame)
                .unwrap()
                .contains("event: current")
        );

        // an ID from another run gets a snapshot
        let other_run = format!("{:x}-{snapshot_version}", rig.bus().run() + 1);
        let fresh = read_events(open_stream(&app, Some(&other_run)).await, 1).await;
        assert_eq!(fresh[0].1["type"], "snapshot");
        rig.shutdown(std::time::Duration::from_secs(1));
    }

    #[tokio::test]
    async fn stopping_ends_the_event_streams() {
        let (_, rig) = app();
        let state = AppState::new(rig.clone(), "test", Access::loopback());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        let server = tokio::spawn(serve(Arc::new(listener), state, async {
            let _ = stopped.await;
        }));
        // hold a stream open, as a console would
        let mut socket = tokio::net::TcpStream::connect(address).await.unwrap();
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        socket
            .write_all(b"GET /api/v1/events HTTP/1.1\r\nHost: localhost\r\n\r\n")
            .await
            .unwrap();
        let mut buffer = [0u8; 256];
        let n = socket.read(&mut buffer).await.unwrap();
        assert!(
            std::str::from_utf8(&buffer[..n])
                .unwrap()
                .contains("200 OK")
        );
        stop.send(()).unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(5), server)
            .await
            .expect("the server finished with a stream open")
            .unwrap()
            .unwrap();
        rig.shutdown(std::time::Duration::from_secs(1));
    }

    async fn get(app: &Router, uri: &str) -> Response {
        let request = Request::builder().uri(uri).body(Body::empty()).unwrap();
        app.clone().oneshot(request).await.unwrap()
    }

    #[tokio::test]
    async fn guide_profile_is_a_row_of_the_same_frame_as_the_cutout() {
        use base64::{Engine as _, engine::general_purpose::STANDARD};
        let (app, rig) = app();
        let url = "/api/v1/guiding/star/guide";
        assert_eq!(get(&app, url).await.status(), StatusCode::NOT_FOUND);
        let commands = "/api/v1/devices/guide/commands";
        let expose = json!({"command":"expose","seconds":1.0,"save":false});
        assert_eq!(
            call(&app, "POST", commands, Some(expose)).await.0,
            StatusCode::OK
        );
        let (status, reply) = call(&app, "GET", url, None).await;
        assert_eq!(status, StatusCode::OK);
        let view: capture_types::GuideView = serde_json::from_value(reply["data"].clone()).unwrap();
        assert_eq!(view.source, capture_types::StarSource::Candidate);
        let frame = rig.get("guide").unwrap().frame().unwrap();
        assert_eq!(view.frame.sequence, frame.summary.sequence);
        let star = view.star.unwrap();
        assert!(star.snr > 0. && star.hfd > 0. && star.mass > 0.);
        assert_eq!(star.profile.len(), 31);
        let i = (star.y.round() as usize) * frame.width + star.left as usize;
        assert_eq!(&star.profile[..], &frame.pixels[i..i + 31]);
        let crop = image::load_from_memory(&STANDARD.decode(&star.crop).unwrap()).unwrap();
        let field = image::load_from_memory(&STANDARD.decode(&view.image).unwrap()).unwrap();
        assert_eq!((crop.width(), crop.height()), (31, 31));
        assert_eq!((field.width(), field.height()), (320, 240));
        let dark = json!({"command":"expose","seconds":1.0,"image_type":"dark","save":false});
        assert_eq!(
            call(&app, "POST", commands, Some(dark)).await.0,
            StatusCode::OK
        );
        assert_eq!(get(&app, url).await.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn a_camera_serves_its_newest_frame_only() {
        let (app, rig) = app();
        let uri = |name: String| format!("/api/v1/devices/guide/frames/{name}");
        let commands = "/api/v1/devices/guide/commands";
        let expose = json!({"command": "expose", "seconds": 1.0, "save": false});
        let first = uri(rig.bus().event_id(1));
        assert_eq!(get(&app, &first).await.status(), StatusCode::NOT_FOUND);

        call(&app, "POST", commands, Some(expose.clone())).await;
        let response = get(&app, &first).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()["content-type"], "image/jpeg");
        let cache = response.headers()["cache-control"].to_str().unwrap();
        assert!(cache.contains("immutable"), "{cache}");
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        let image = image::load_from_memory(&bytes).unwrap();
        assert_eq!((image.width(), image.height()), (320, 240));

        let tile = format!("{first}?x=301&y=211&width=19&height=29&color=true");
        let response = get(&app, &tile).await;
        assert_eq!(response.headers()["content-type"], "image/png");
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        let image = image::load_from_memory(&bytes).unwrap();
        assert_eq!((image.width(), image.height()), (19, 29));
        for query in [
            "x=1",
            "x=0&y=0&width=0&height=1",
            "x=301&y=211&width=20&height=29",
            "x=18446744073709551615&y=0&width=2&height=1",
            "color=bogus",
        ] {
            assert_eq!(
                get(&app, &format!("{first}?{query}")).await.status(),
                StatusCode::BAD_REQUEST,
                "{query}"
            );
        }

        // the same sequence from another run of the daemon is another frame
        let (status, v) = call(&app, "GET", &uri("abc-1".into()), None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(v["code"], "not_found");

        call(&app, "POST", commands, Some(expose)).await;
        assert_eq!(get(&app, &first).await.status(), StatusCode::NOT_FOUND);
        assert_eq!(get(&app, &tile).await.status(), StatusCode::NOT_FOUND);
        let second = uri(rig.bus().event_id(2));
        assert_eq!(get(&app, &second).await.status(), StatusCode::OK);
        rig.shutdown(std::time::Duration::from_secs(1));
    }

    /// A focuser that takes every command, or says it is gone.
    struct Focuser {
        lost: bool,
    }

    impl capture_device::Driver for Focuser {
        fn info(&self) -> capture_device::DriverInfo {
            capture_device::DriverInfo {
                class: DeviceClass::Focuser,
                name: "Test focuser".into(),
                backend: capture_types::Backend::Simulator,
            }
        }
        fn state(&mut self) -> Result<capture_types::DeviceState, DeviceError> {
            Err(DeviceError::Failed("not under test".into()))
        }
        fn command(
            &mut self,
            _: &DeviceCommand,
            _: &capture_device::Interrupt,
        ) -> Result<(), DeviceError> {
            if self.lost {
                return Err(DeviceError::Lost("unplugged".into()));
            }
            Ok(())
        }
    }

    #[tokio::test]
    async fn stop_reaches_every_device_and_names_one_that_did_not_confirm() {
        for lost in [false, true] {
            let mut rig = Rig::in_memory().unwrap();
            let mut add = |id: &str, driver: Box<dyn capture_device::Driver>| {
                rig.add(DeviceId::new(id), driver, OwnerConfig::default())
                    .unwrap();
            };
            add(
                "camera",
                Box::new(capture_driver_sim::SimCamera::new(320, 240)),
            );
            add("first", Box::new(Focuser { lost }));
            add("second", Box::new(Focuser { lost: false }));
            add(
                "rotator",
                Box::new(capture_driver_sim::SimRotator::new(
                    capture_types::RotatorTravel {
                        min_degrees: 0.,
                        max_degrees: 360.,
                        reversed: false,
                    },
                )),
            );
            let rig = Arc::new(rig);
            let app = router(AppState::new(rig.clone(), "test", Access::loopback()));
            let (status, v) = call(&app, "POST", "/api/v1/stop", None).await;
            if lost {
                assert_eq!(status, StatusCode::GATEWAY_TIMEOUT, "{v}");
                assert_eq!(v["code"], "uncertain");
                assert_eq!(v["error"], "Test focuser may not have stopped: unplugged");
            } else {
                assert_eq!(status, StatusCode::OK, "{v}");
                assert_eq!(v["data"], json!(["camera", "first", "second", "rotator"]));
            }
            // the journal holds a stop for each, whatever the other did
            let stops = rig.journal().recent(None, 100).unwrap();
            let stops = stops.iter().filter(|e| {
                matches!(
                    &e.record,
                    capture_types::JournalRecord::CommandIssued {
                        command: DeviceCommand::Abort {},
                        ..
                    }
                )
            });
            assert_eq!(stops.count(), 4);
            rig.shutdown(std::time::Duration::from_secs(1));
        }
    }

    #[tokio::test]
    async fn stop_ends_a_running_exposure() {
        let mut rig = Rig::in_memory().unwrap();
        rig.add(
            DeviceId::new("guide"),
            Box::new(capture_driver_sim::SimCamera::new(320, 240).in_real_time()),
            OwnerConfig::default(),
        )
        .unwrap();
        let rig = Arc::new(rig);
        let app = router(AppState::new(rig.clone(), "test", Access::loopback()));
        let expose = json!({
            "command": "expose", "seconds": 60.0, "image_type": "light", "save": false
        });
        let started = std::time::Instant::now();
        let ((status, exposed), (_, running), (stopped, _)) = tokio::join!(
            call(
                &app,
                "POST",
                "/api/v1/devices/guide/commands",
                Some(expose.clone())
            ),
            async {
                tokio::time::sleep(std::time::Duration::from_millis(200)).await;
                call(&app, "GET", "/api/v1/devices/guide", None).await
            },
            async {
                tokio::time::sleep(std::time::Duration::from_millis(400)).await;
                call(&app, "POST", "/api/v1/stop", None).await
            }
        );
        assert_eq!(running["data"]["running"], expose);
        assert_eq!(stopped, StatusCode::OK);
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(exposed["code"], "aborted");
        assert!(started.elapsed() < std::time::Duration::from_secs(10));
        rig.shutdown(std::time::Duration::from_secs(1));
    }

    #[tokio::test]
    async fn a_target_is_found_by_its_name() {
        use seiza::objects::{ObjectCatalog, ObjectKind, SkyObject};
        let folder = tempfile::tempdir().unwrap();
        let rig = Arc::new(Rig::in_memory().unwrap());
        let state = AppState::new(rig, "test", Access::loopback());
        let app = router(state.with_catalogs(Some(folder.path().into())));
        let (status, v) = call(&app, "GET", "/api/v1/targets?name=m42", None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert!(v["error"].as_str().unwrap().contains("no object catalog"));

        let m42 = SkyObject {
            kind: ObjectKind::ClusterWithNebula,
            ra: 84.0,
            dec: -5.5,
            mag: Some(4.0),
            major_arcmin: Some(90.0),
            minor_arcmin: None,
            position_angle_deg: None,
            name: "M 42".into(),
            common_name: "Great Orion Nebula".into(),
            metadata: Default::default(),
        };
        let catalog = ObjectCatalog::new(vec![m42]);
        catalog
            .write_to(&folder.path().join("objects.bin"))
            .unwrap();
        let (status, v) = call(&app, "GET", "/api/v1/targets?name=orion%20neb", None).await;
        assert_eq!(status, StatusCode::OK, "{v}");
        let found = json!([{
            "name": "Great Orion Nebula", "also": "M 42", "kind": "Cluster with nebula",
            "ra_hours": 5.6, "dec_degrees": -5.5, "magnitude": 4.0, "size_arcmin": 90.0,
        }]);
        assert_eq!(v["data"], found);
        let long = format!("/api/v1/targets?name={}", "a".repeat(200));
        for uri in ["/api/v1/targets", long.as_str()] {
            let (status, _) = call(&app, "GET", uri, None).await;
            assert_eq!(status, StatusCode::BAD_REQUEST);
        }
    }

    #[tokio::test]
    async fn centring_says_why_it_cannot_start() {
        let (app, rig) = app();
        let uri = "/api/v1/centering";
        let (status, v) = call(&app, "GET", uri, None).await;
        assert_eq!((status, &v["data"]), (StatusCode::OK, &Value::Null));
        let (status, _) = call(&app, "POST", "/api/v1/centering/cancel", None).await;
        assert_eq!(status, StatusCode::CONFLICT, "nothing to cancel");
        let body = json!({"camera": "guide", "on": {"ra_hours": 5.6, "dec_degrees": -5.4}});
        let (status, _) = call(&app, "POST", uri, Some(body.clone())).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "no exposure time");
        let mut complete = body;
        complete["on"]["seconds"] = json!(2);
        let (status, v) = call(&app, "POST", uri, Some(complete)).await;
        assert_eq!(
            (status, &v["code"]),
            (StatusCode::CONFLICT, &json!("rejected"))
        );
        assert_eq!(v["error"], "guide has no mount");
        let first = read_events(open_stream(&app, None).await, 1).await;
        assert_eq!(first[0].1["centering"], Value::Null);
        rig.shutdown(std::time::Duration::from_secs(1));
    }

    #[tokio::test]
    async fn guiding_says_why_it_cannot_start() {
        let (app, rig) = app();
        let uri = "/api/v1/guiding";
        let (status, v) = call(&app, "GET", uri, None).await;
        assert_eq!((status, &v["data"]), (StatusCode::OK, &Value::Null));
        let refused = |(status, v): (StatusCode, Value), why: &str| {
            assert_eq!(status, StatusCode::CONFLICT, "{v}");
            assert_eq!(v["error"], why);
        };
        let stop = call(&app, "POST", "/api/v1/guiding/stop", None).await;
        refused(stop, "Nothing is guiding");
        let pixels = Some(json!({"pixels": 5}));
        let dither = call(&app, "POST", "/api/v1/guiding/dither", pixels).await;
        refused(dither, "Nothing is guiding");
        let settings = json!({"camera": "guide"});
        let (status, _) = call(&app, "POST", uri, Some(json!({"settings": settings}))).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "no exposure time");
        let settings = json!({"camera": "guide", "seconds": 2});
        let start = call(&app, "POST", uri, Some(json!({"settings": settings}))).await;
        refused(start, "guide has no mount");
        let first = read_events(open_stream(&app, None).await, 1).await;
        assert_eq!(first[0].1["guiding"], Value::Null);
        rig.shutdown(std::time::Duration::from_secs(1));
    }

    #[tokio::test]
    async fn an_exposure_run_starts_pauses_goes_on_and_ends() {
        use capture_driver_sim::{FocusLink, SimCamera, SimFocuser};
        let dir = tempfile::tempdir().unwrap();
        let images = capture_imaging::ImageFolder::open(dir.path(), 0).unwrap();
        let journal = capture_store::Journal::in_memory().unwrap();
        let mut rig = Rig::saving(Arc::new(journal), Arc::new(images));
        let camera = SimCamera::new(320, 240).in_real_time();
        let focuser = SimFocuser::new(4_900, 10_000, 0, FocusLink::default());
        rig.add(
            DeviceId::new("focuser"),
            Box::new(focuser),
            OwnerConfig::default(),
        )
        .unwrap();
        let id = DeviceId::new("camera");
        rig.add(id, Box::new(camera), OwnerConfig::default())
            .unwrap();
        rig.set_light_path(DeviceId::new("camera"), vec![DeviceId::new("focuser")]);
        let ready = std::time::Duration::from_secs(2);
        assert!(rig.get("camera").unwrap().settled(ready).await);
        let rig = Arc::new(rig);
        let app = router(AppState::new(rig.clone(), "test", Access::loopback()));
        let uri = "/api/v1/exposures";
        let (status, v) = call(&app, "GET", uri, None).await;
        assert_eq!((status, &v["data"]), (StatusCode::OK, &json!([])));
        let step = json!({"seconds": 0.1, "count": 500});
        for (body, status) in [
            (json!({"steps": [step]}), StatusCode::BAD_REQUEST),
            // a misspelt filter must not pass for none
            (
                json!({"camera": "camera", "steps": [{"seconds": 0.1, "count": 1, "fliter": "Ha"}]}),
                StatusCode::BAD_REQUEST,
            ),
            (
                json!({"camera": "camera", "steps": []}),
                StatusCode::CONFLICT,
            ),
        ] {
            assert_eq!(call(&app, "POST", uri, Some(body)).await.0, status);
        }
        let of = |what: &str| format!("{uri}/camera/{what}");
        let (status, _) = call(&app, "POST", &of("pause"), None).await;
        assert_eq!(status, StatusCode::CONFLICT, "nothing to pause");

        let request = json!({"camera": "camera", "steps": [step]});
        let (status, v) = call(&app, "POST", uri, Some(request)).await;
        assert_eq!(status, StatusCode::OK, "{v}");
        assert_eq!(v["data"]["stage"]["stage"], "running");
        assert_eq!(v["data"]["request"]["rounds"], 1);
        assert_eq!(v["data"]["request"]["steps"][0]["image_type"], "light");
        // a console that opens now is told of it
        let first = read_events(open_stream(&app, None).await, 1).await;
        assert_eq!(
            first[0].1["exposure_runs"][0]["request"],
            v["data"]["request"]
        );

        let until = async |stage: &str| {
            for _ in 0..1_000 {
                let (_, v) = call(&app, "GET", uri, None).await;
                if v["data"][0]["stage"]["stage"] == stage {
                    return;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
            panic!("never {stage}");
        };
        for (what, says, then) in [
            ("pause", "pausing", "paused"),
            ("resume", "running", "running"),
            ("end", "ending", "ended"),
        ] {
            let (status, v) = call(&app, "POST", &of(what), None).await;
            assert_eq!(status, StatusCode::OK, "{v}");
            assert_eq!(v["data"]["stage"]["stage"], says);
            until(then).await;
            if then == "paused" {
                let focus = of("focus");
                let wrong = json!({"camera":"other","seconds":1,"step":100});
                let (status, _) = call(&app, "POST", &focus, Some(wrong)).await;
                assert_eq!(status, StatusCode::BAD_REQUEST);
                let sweep =
                    json!({"camera":"camera","seconds":1.0,"step":100,"side":4,"save":false});
                let (status, v) = call(&app, "POST", &focus, Some(sweep.clone())).await;
                assert_eq!(status, StatusCode::OK, "{v}");
                assert_eq!(v["data"]["focus_next"], sweep);
                let first = read_events(open_stream(&app, None).await, 1).await;
                assert_eq!(first[0].1["exposure_runs"][0]["focus_next"], sweep);
                let (status, v) = call(&app, "DELETE", &focus, None).await;
                assert_eq!(status, StatusCode::OK, "{v}");
                assert!(v["data"].get("focus_next").is_none());
            }
        }
        rig.shutdown(std::time::Duration::from_secs(1));
    }

    #[tokio::test]
    async fn autofocus_starts_shows_its_progress_and_ends() {
        use capture_driver_sim::{Defocus, FocusLink, SimCamera, SimFocuser};
        let link = FocusLink::default();
        let blur = Defocus {
            link: link.clone(),
            best: 5_000,
            sigma_per_step: 0.01,
        };
        let mut rig = Rig::in_memory().unwrap();
        let camera = SimCamera::new(320, 240).with_defocus("camera", blur);
        let id = DeviceId::new;
        rig.add(id("camera"), Box::new(camera), OwnerConfig::default())
            .unwrap();
        let focuser = SimFocuser::new(4_900, 10_000, 0, link);
        rig.add(id("focuser"), Box::new(focuser), OwnerConfig::default())
            .unwrap();
        rig.set_light_path(id("camera"), vec![id("focuser")]);
        for device in rig.devices() {
            assert!(device.settled(std::time::Duration::from_secs(2)).await);
        }
        let rig = Arc::new(rig);
        let app = router(AppState::new(rig.clone(), "test", Access::loopback()));
        let uri = "/api/v1/autofocus";
        let (status, v) = call(&app, "GET", uri, None).await;
        assert_eq!((status, &v["data"]), (StatusCode::OK, &Value::Null));
        let cancel = "/api/v1/autofocus/cancel";
        let (status, _) = call(&app, "POST", cancel, None).await;
        assert_eq!(status, StatusCode::CONFLICT, "nothing to cancel");
        let offsets = "/api/v1/autofocus/offsets";
        let (status, v) = call(&app, "GET", offsets, None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(v["data"], json!([]));
        let (status, v) = call(
            &app,
            "POST",
            offsets,
            Some(json!({"action":"enable","camera":"camera","enabled":true})),
        )
        .await;
        assert_eq!(
            (status, &v["code"]),
            (StatusCode::CONFLICT, &json!("rejected"))
        );
        let nonsense = json!({"camera": "camera", "seconds": 5.0, "step": 0});
        let (status, v) = call(&app, "POST", uri, Some(nonsense)).await;
        assert_eq!(
            (status, &v["code"]),
            (StatusCode::CONFLICT, &json!("rejected"))
        );

        let request = json!({"camera": "camera", "seconds": 5.0, "step": 100});
        let (status, v) = call(&app, "POST", uri, Some(request)).await;
        assert_eq!(status, StatusCode::OK, "{v}");
        assert_eq!(v["data"]["stage"]["stage"], "starting");
        assert_eq!(v["data"]["request"]["side"], 4);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        let run = loop {
            let (_, v) = call(&app, "GET", uri, None).await;
            if v["data"]["stage"]["stage"] == "focused" {
                break v["data"].clone();
            }
            assert!(std::time::Instant::now() < deadline, "{v}");
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        };
        let position = run["stage"]["position"].as_i64().unwrap();
        assert!((position - 5_000).abs() < 25, "{run}");
        // a console that opens now is told of it too
        let first = read_events(open_stream(&app, None).await, 1).await;
        assert_eq!(first[0].1["autofocus"], run);
        assert_eq!(first[0].1["triggers"], json!([]));

        // from now on it starts by itself
        let uri = "/api/v1/autofocus/triggers";
        let request = json!({"camera": "camera", "seconds": 5.0, "step": 100});
        let (status, v) = call(
            &app,
            "PUT",
            uri,
            Some(json!({"request": request, "minutes": 0})),
        )
        .await;
        assert_eq!(
            (status, &v["code"]),
            (StatusCode::CONFLICT, &json!("rejected"))
        );
        let (status, v) = call(
            &app,
            "PUT",
            uri,
            Some(json!({"request": request, "filter": true, "minutes": 60})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{v}");
        let (_, kept) = call(&app, "GET", uri, None).await;
        assert_eq!(kept["data"], v["data"]);
        assert_eq!(kept["data"][0]["minutes"], 60);
        assert_eq!(kept["data"][0]["degrees"], Value::Null);
        let first = read_events(open_stream(&app, None).await, 1).await;
        assert_eq!(first[0].1["triggers"], kept["data"]);
        rig.shutdown(std::time::Duration::from_secs(1));
    }

    #[tokio::test]
    async fn another_sites_page_cannot_command_the_rig() {
        let (app, rig) = app();
        let stop = |site: Option<&'static str>| {
            let mut request = Request::builder().method("POST").uri("/api/v1/stop");
            if let Some(site) = site {
                request = request.header("sec-fetch-site", site);
            }
            app.clone().oneshot(request.body(Body::empty()).unwrap())
        };
        for site in ["cross-site", "same-site"] {
            let response = stop(Some(site)).await.unwrap();
            assert_eq!(response.status(), StatusCode::FORBIDDEN, "{site}");
        }
        for site in [None, Some("same-origin")] {
            assert_eq!(stop(site).await.unwrap().status(), StatusCode::OK);
        }
        rig.shutdown(std::time::Duration::from_secs(1));
    }

    #[derive(Default)]
    struct FakeEquipment(std::sync::Mutex<Setup>);

    impl Equipment for FakeEquipment {
        fn state(&self) -> SetupState {
            SetupState {
                ascom: None,
                setup: self.0.lock().unwrap().clone(),
                fixed: None,
                problem: None,
            }
        }

        fn change(&self, setup: Setup) -> Result<SetupState, String> {
            *self.0.lock().unwrap() = setup;
            Ok(self.state())
        }

        fn discover(
            &self,
            _: capture_types::Discovery,
        ) -> Result<Vec<capture_types::FoundDriver>, String> {
            Ok(vec![])
        }
        fn search(&self) -> Result<FoundEquipment, String> {
            Err("No workers".into())
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_setup_changes_only_while_nothing_is_in_use() {
        let camera = capture_driver_sim::SimCamera::new(320, 240).in_real_time();
        let mut rig = Rig::in_memory().unwrap();
        let guide = DeviceId::new("guide");
        rig.add(guide, Box::new(camera), OwnerConfig::default())
            .unwrap();
        let rig = Arc::new(rig);
        let app = router(AppState::new(rig.clone(), "test", Access::loopback()));
        let uri = "/api/v1/setup";
        let (status, _) = call(&app, "GET", uri, None).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "a daemon without any");
        let state = AppState::new(rig.clone(), "test", Access::loopback())
            .with_equipment(Arc::new(FakeEquipment::default()));
        let app = router(state);
        let (_, v) = call(&app, "GET", uri, None).await;
        assert_eq!(v["data"]["setup"]["simulate"], false);

        let wheel = |filters: Value| Some(json!({"filter_wheel": {"filters": filters}}));
        for (wrong, why) in [
            (wheel(json!(["L", "L"])), "Two filters"),
            (Some(json!({"telescope": 1})), "unknown field"),
        ] {
            let (status, v) = call(&app, "PUT", uri, wrong).await;
            assert_eq!(status, StatusCode::BAD_REQUEST);
            assert!(v["error"].as_str().unwrap().contains(why), "{v}");
        }
        let (status, v) = call(&app, "POST", "/api/v1/setup/search", None).await;
        assert_eq!(
            (status, &v["code"]),
            (StatusCode::BAD_GATEWAY, &json!("failed"))
        );

        let busy = rig.clone();
        let long = tokio::spawn(async move {
            let camera = busy.get("guide").unwrap();
            camera.command(DeviceCommand::look(30.0)).await
        });
        while rig.get("guide").unwrap().summary().running.is_none() {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        for (method, path, body) in [
            ("PUT", "/setup", wheel(json!([]))),
            (
                "POST",
                "/setup/switch",
                Some(json!({"revision":1,"name":"Field","current":{},"saved":{}})),
            ),
            ("POST", "/setup/search", None),
            (
                "POST",
                "/setup/dialog",
                Some(
                    json!({"class":"camera","device":{"prog_id":"ASCOM.Simulator.Camera","bits":64}}),
                ),
            ),
            (
                "POST",
                "/setup/discover",
                Some(json!({"via":"alpaca","address":null})),
            ),
        ] {
            let (status, v) = call(&app, method, &format!("/api/v1{path}"), body).await;
            assert_eq!(status, StatusCode::CONFLICT, "{v}");
            assert_eq!(v["error"], "guide is busy");
        }
        let camera = rig.get("guide").unwrap();
        camera.command(DeviceCommand::Abort {}).await.unwrap();
        assert!(long.await.unwrap().is_err());
        let (status, v) = call(&app, "PUT", uri, wheel(json!(["L", "R"]))).await;
        assert_eq!(status, StatusCode::OK, "{v}");
        let kept = &v["data"]["setup"]["filter_wheel"]["filters"];
        assert_eq!(kept, &json!(["L", "R"]));
        assert!(
            camera.command(DeviceCommand::look(0.1)).await.is_err(),
            "old rig stays closed"
        );
        rig.shutdown(std::time::Duration::from_secs(1));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn it_says_whose_plans_it_has_and_why_it_cannot_pair() {
        let (app, rig) = app();
        let (status, v) = call(&app, "GET", "/api/v1/director", None).await;
        assert_eq!(status, StatusCode::OK, "{v}");
        assert_eq!(v["data"]["link"], Value::Null);
        assert_eq!(v["data"]["plan"], Value::Null);

        let pair = |address: &str, code: &str| Some(json!({"address": address, "code": code}));
        let code = format!("psfdpt_{}", "0".repeat(64));
        for (body, expected) in [
            (pair("http://127.0.0.1:1", "hello"), StatusCode::CONFLICT),
            (pair("ftp://guard", &code), StatusCode::CONFLICT),
            // nothing listens there
            (pair("http://127.0.0.1:1", &code), StatusCode::BAD_GATEWAY),
        ] {
            let (status, v) = call(&app, "POST", "/api/v1/director/pair", body).await;
            assert_eq!(status, expected, "{v}");
            assert!(!v.to_string().contains(&code), "{v}");
        }
        let (status, v) = call(&app, "POST", "/api/v1/director/refresh", None).await;
        assert_eq!(status, StatusCode::CONFLICT, "{v}");
        rig.shutdown(std::time::Duration::from_secs(1));
    }

    #[tokio::test]
    async fn accounts_decide_who_sees_and_who_commands() {
        use accounts::{Account, Accounts};
        let folder = tempfile::tempdir().unwrap();
        let password = "a dark clear night";
        let mut accounts = Accounts::default();
        for (name, role) in [("vic", Role::View), ("ada", Role::Operate)] {
            let account = Account::new(name, role, password).unwrap();
            accounts.add(account).unwrap();
        }
        accounts
            .add(Account::new("tech", Role::Configure, password).unwrap())
            .unwrap();
        let tech = accounts
            .add_token("tech", "maintenance", None, None)
            .unwrap()
            .1;
        let token = accounts.add_token("ada", "robot", None, None).unwrap().1;
        accounts.save(&folder.path().join(accounts::FILE)).unwrap();
        let access = Access::new(folder.path(), "0.0.0.0:7340".parse().unwrap()).unwrap();
        let rig = app().1;
        let app = router(AppState::new(rig.clone(), "test", access));
        let send = async |method: &str, path: &str, cookie: &str, body: Option<Value>| {
            let request = Request::builder()
                .method(method)
                .uri(format!("/api/v1{path}"))
                .header("content-type", "application/json")
                .header("cookie", cookie)
                .body(body.map_or(Body::empty(), |v| Body::from(v.to_string())))
                .unwrap();
            let response = app.clone().oneshot(request).await.unwrap();
            let cookie = response.headers().get("set-cookie").map(|c| {
                let c = c.to_str().unwrap();
                c.split(';').next().unwrap().to_owned()
            });
            (response.status(), cookie, response)
        };

        // signed out: the console's own page, and who you are; no more
        assert_eq!(get(&app, "/").await.status(), StatusCode::OK);
        let (status, v) = call(&app, "GET", "/api/v1/session", None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            v["data"],
            json!({"accounts": true, "name": null, "role": null})
        );
        for (method, path) in [
            ("GET", "/health"),
            ("GET", "/devices"),
            ("GET", "/devices/guide/frames/a-1"),
            ("GET", "/journal"),
            ("GET", "/timings"),
            ("GET", "/events"),
            ("GET", "/no-such-route"),
            ("POST", "/stop"),
            ("GET", "/autofocus"),
            ("POST", "/autofocus"),
            ("PUT", "/autofocus/triggers"),
            ("GET", "/autofocus/files"),
            ("POST", "/autofocus/files"),
            ("GET", "/storage"),
            ("POST", "/storage"),
            ("POST", "/autofocus/offsets"),
            ("GET", "/targets?name=M42"),
            ("POST", "/refraction"),
            ("GET", "/centering"),
            ("POST", "/centering"),
            ("POST", "/centering/cancel"),
            ("GET", "/guiding"),
            ("GET", "/guiding/star/guide"),
            ("POST", "/guiding/assistant"),
            ("GET", "/guiding/darks"),
            ("GET", "/guiding/darks/1/preview"),
            ("POST", "/guiding/darks"),
            ("POST", "/guiding"),
            ("POST", "/guiding/dither"),
            ("POST", "/guiding/stop"),
            ("GET", "/loops"),
            ("POST", "/loops"),
            ("DELETE", "/loops/guide"),
            ("GET", "/exposures"),
            ("POST", "/exposures"),
            ("POST", "/exposures/check"),
            ("POST", "/exposures/guide/focus"),
            ("DELETE", "/exposures/guide/focus"),
            ("POST", "/exposures/guide/pause"),
            ("POST", "/exposures/guide/resume"),
            ("POST", "/exposures/guide/step"),
            ("POST", "/exposures/guide/end"),
            ("POST", "/devices/guide/commands"),
            ("POST", "/session/pairing"),
            ("GET", "/session/devices"),
            ("DELETE", "/session/devices/unknown"),
            ("GET", "/director"),
            ("POST", "/director/pair"),
            ("POST", "/director/unpair"),
            ("PUT", "/director/settings"),
            ("PUT", "/director/upload-limit"),
            ("POST", "/director/refresh"),
            ("POST", "/director/nightly"),
            ("POST", "/director/start"),
            ("GET", "/automation"),
            ("POST", "/automation/reservations"),
            ("POST", "/automation/reservations/release"),
            ("POST", "/automation/policies"),
            ("POST", "/automation/policies/release"),
            ("POST", "/automation/hold"),
            ("POST", "/automation/release"),
            ("POST", "/director/pause"),
            ("POST", "/director/resume"),
            ("POST", "/director/action"),
            ("DELETE", "/director/action"),
            ("POST", "/director/focus"),
            ("DELETE", "/director/focus"),
            ("POST", "/director/stop"),
            ("GET", "/safety"),
            ("POST", "/safety/override"),
            ("POST", "/safety/follow/check"),
            ("POST", "/safety/follow"),
            ("POST", "/safety/follow/end"),
            ("POST", "/safety/follow/clear"),
            ("POST", "/safety/open/check"),
            ("POST", "/safety/open"),
            ("POST", "/safety/close"),
            ("POST", "/safety/shutdown"),
            ("POST", "/safety/drill"),
            ("GET", "/safety/settings"),
            ("PUT", "/safety/settings"),
            ("POST", "/safety/test"),
            ("GET", "/setup"),
            ("PUT", "/setup"),
            ("GET", "/setup/profiles"),
            ("PUT", "/setup/profiles"),
            ("POST", "/setup/switch"),
            ("POST", "/setup/search"),
        ] {
            let (status, v) = call(&app, method, &format!("/api/v1{path}"), None).await;
            assert_eq!(status, StatusCode::UNAUTHORIZED, "{method} {path}");
            assert_eq!(v["code"], "signed_out");
        }

        let override_weather = json!({"source":"Weather","minutes":5});
        let sent = Request::builder()
            .method("POST")
            .uri("/api/v1/safety/override")
            .header("authorization", format!("Bearer {token}"))
            .header("sec-fetch-site", "same-origin")
            .header("content-type", "application/json")
            .body(Body::from(override_weather.to_string()))
            .unwrap();
        assert_eq!(
            app.clone().oneshot(sent).await.unwrap().status(),
            StatusCode::FORBIDDEN
        );
        for method in ["GET", "POST"] {
            let sent = Request::builder()
                .method(method)
                .uri("/api/v1/storage")
                .header("authorization", format!("Bearer {tech}"))
                .header("sec-fetch-site", "same-origin")
                .header("content-type", "application/json")
                .body(Body::from(r#"{"action":"policy","days":7}"#))
                .unwrap();
            assert_eq!(
                app.clone().oneshot(sent).await.unwrap().status(),
                StatusCode::FORBIDDEN
            );
        }
        let (_, local, _) = send(
            "POST",
            "/session",
            "",
            Some(json!({"name":"tech","password":password})),
        )
        .await;
        assert_eq!(
            send("GET", "/storage", &local.unwrap(), None).await.0,
            StatusCode::OK
        );
        let wrong = json!({"name": "ada", "password": "a cloudy night"});
        let (status, cookie, _) = send("POST", "/session", "", Some(wrong)).await;
        assert_eq!((status, cookie), (StatusCode::UNAUTHORIZED, None));

        let expose = json!({"command": "expose", "seconds": 0.01, "save": false});
        for (name, commands) in [("vic", StatusCode::FORBIDDEN), ("ada", StatusCode::OK)] {
            let who = json!({"name": name, "password": password});
            let (status, cookie, _) = send("POST", "/session", "", Some(who)).await;
            assert_eq!(status, StatusCode::OK);
            let cookie = cookie.unwrap();
            assert_eq!(
                send("GET", "/autofocus/files", &cookie, None).await.0,
                StatusCode::OK
            );
            for action in [
                json!({"action":"protect","run":1,"protected":false}),
                json!({"action":"remove","preview":"invalid"}),
            ] {
                assert_eq!(
                    send("POST", "/autofocus/files", &cookie, Some(action))
                        .await
                        .0,
                    StatusCode::FORBIDDEN
                );
            }
            for action in ["enable", "resume"] {
                assert_eq!(
                    send(
                        "POST",
                        "/director/nightly",
                        &cookie,
                        Some(json!({"action":action}))
                    )
                    .await
                    .0,
                    StatusCode::FORBIDDEN
                );
            }
            for (method, path) in [
                ("POST", "/safety/follow/check"),
                ("POST", "/safety/follow"),
                ("POST", "/safety/follow/end"),
                ("POST", "/safety/follow/clear"),
                ("POST", "/safety/open/check"),
                ("POST", "/safety/open"),
                ("GET", "/storage"),
                ("PUT", "/director/upload-limit"),
                ("POST", "/storage"),
                ("GET", "/setup/profiles"),
                ("PUT", "/setup/profiles"),
                ("POST", "/setup/switch"),
            ] {
                assert_eq!(
                    send(method, path, &cookie, Some(json!({}))).await.0,
                    StatusCode::FORBIDDEN,
                    "{name} {path}"
                );
            }
            let plan =
                json!({"camera":"guide","steps":[{"seconds":2.0,"count":3,"image_type":"light"}]});
            let before = rig.journal().recent(None, 20).unwrap();
            let (status, _, reply) =
                send("POST", "/exposures/check", &cookie, Some(plan.clone())).await;
            assert_eq!(status, StatusCode::OK, "{name}");
            let bytes = axum::body::to_bytes(reply.into_body(), 64 * 1024)
                .await
                .unwrap();
            let proposed: Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(proposed["data"]["frames"], 3, "{proposed}");
            assert_eq!(proposed["data"]["min_seconds"], 6.);
            assert_eq!(rig.journal().recent(None, 20).unwrap(), before);
            assert_eq!(send("GET", "/loops", &cookie, None).await.0, StatusCode::OK);
            if name == "vic" {
                assert_eq!(
                    send("DELETE", "/loops/guide", &cookie, None).await.0,
                    StatusCode::FORBIDDEN
                );
                for path in [
                    "/loops",
                    "/guiding/assistant",
                    "/guiding/darks",
                    "/exposures",
                    "/exposures/guide/step",
                    "/exposures/check/step",
                ] {
                    assert_eq!(
                        send("POST", path, &cookie, Some(plan.clone())).await.0,
                        StatusCode::FORBIDDEN,
                        "{path}"
                    );
                }
            }
            // No such weather source on this rig. Only a signed-in operator
            // reaches the safety check that reports the missing source.
            let (status, _, _) = send(
                "POST",
                "/safety/override",
                &cookie,
                Some(override_weather.clone()),
            )
            .await;
            assert_eq!(
                status,
                if name == "ada" {
                    StatusCode::CONFLICT
                } else {
                    StatusCode::FORBIDDEN
                }
            );
            assert_eq!(
                send("GET", "/devices", &cookie, None).await.0,
                StatusCode::OK
            );
            for (path, body) in [
                ("/devices/guide/commands", Some(expose.clone())),
                ("/stop", None),
            ] {
                let (status, ..) = send("POST", path, &cookie, body).await;
                assert_eq!(status, commands, "{name} {path}");
            }
            if name == "ada" {
                let records = rig.journal().recent_of("command_issued", 10).unwrap();
                let records = serde_json::to_value(&records).unwrap();
                assert!(
                    records.as_array().unwrap().iter().any(
                        |entry| entry["record"]["command"]["command"] == "expose"
                            && entry["record"]["actor"]
                                == json!({"source":"console","account":"ada","token_label":null})
                    )
                );
                let action = rig.journal().last_of("manual_action").unwrap().unwrap();
                let action = serde_json::to_value(action.record).unwrap();
                assert_eq!(action["actor"]["account"], "ada");
                assert_eq!(action["route"], "/stop");
            }
            // who runs the rig may not change what it is tied to
            for (method, path) in [
                ("POST", "/director/pair"),
                ("POST", "/director/unpair"),
                ("PUT", "/director/settings"),
                ("PUT", "/director/upload-limit"),
                ("PUT", "/safety/settings"),
                ("POST", "/safety/test"),
            ] {
                let (status, ..) = send(method, path, &cookie, Some(json!({}))).await;
                assert_eq!(status, StatusCode::FORBIDDEN, "{name} {path}");
            }
            for (path, sees) in [
                ("/safety", StatusCode::OK),
                ("/safety/settings", StatusCode::FORBIDDEN),
            ] {
                let (status, ..) = send("GET", path, &cookie, None).await;
                assert_eq!(status, sees, "{name} {path}");
            }
            // whoever signed in can sign another device in the same way
            let (status, _, made) = send("POST", "/session/pairing", &cookie, None).await;
            assert_eq!(status, StatusCode::OK);
            let made = made.into_body().collect().await.unwrap().to_bytes();
            let made: Value = serde_json::from_slice(&made).unwrap();
            let code = json!({"code": made["data"]["code"]});
            let (status, paired, _) = send("POST", "/session", "", Some(code.clone())).await;
            assert_eq!(status, StatusCode::OK);
            let paired = paired.unwrap();
            let (status, ..) = send("POST", "/stop", &paired, None).await;
            assert_eq!(status, commands, "{name}, paired");
            let (status, ..) = send("POST", "/session", "", Some(code)).await;
            assert_eq!(status, StatusCode::UNAUTHORIZED);
            // Each account, including a viewer, can end only its own
            // secondary sign-ins. An open stream must close promptly.
            let (status, _, listed) = send("GET", "/session/devices", &cookie, None).await;
            assert_eq!(status, StatusCode::OK);
            assert_eq!(listed.headers()["cache-control"], "no-store");
            let bytes = listed.into_body().collect().await.unwrap().to_bytes();
            let devices: Value = serde_json::from_slice(&bytes).unwrap();
            let devices = devices["data"].as_array().unwrap();
            assert_eq!(devices.len(), 2);
            let this = &devices[1];
            let other = &devices[0];
            assert_eq!(
                (this["current"].as_bool(), other["current"].as_bool()),
                (Some(true), Some(false))
            );
            let public = String::from_utf8_lossy(&bytes);
            for private in [&cookie, &paired] {
                let secret = private.split_once('=').unwrap().1;
                assert!(!public.contains(secret) && !public.contains(&access::sha256(secret)));
            }
            let (_, _, open) = send("GET", "/events", &paired, None).await;
            let mut open = open.into_body();
            open.frame().await.unwrap().unwrap();
            let path =
                |which: &Value| format!("/session/devices/{}", which["id"].as_str().unwrap());
            assert_eq!(
                send("DELETE", &path(this), &cookie, None).await.0,
                StatusCode::BAD_REQUEST
            );
            assert_eq!(
                send("DELETE", &path(other), &cookie, None).await.0,
                StatusCode::OK
            );
            tokio::time::timeout(std::time::Duration::from_secs(2), open.collect())
                .await
                .expect("a revoked browser's stream stayed open")
                .unwrap();
            assert_eq!(
                send("GET", "/devices", &paired, None).await.0,
                StatusCode::UNAUTHORIZED
            );
            assert_eq!(
                send("DELETE", &path(other), &cookie, None).await.0,
                StatusCode::NOT_FOUND
            );
            assert_eq!(
                send("GET", "/devices", &cookie, None).await.0,
                StatusCode::OK
            );
            // an open event stream ends with its session
            let (_, _, stream) = send("GET", "/events", &cookie, None).await;
            assert_eq!(stream.status(), StatusCode::OK);
            let mut stream = stream.into_body();
            stream.frame().await.unwrap().unwrap();
            send("DELETE", "/session", &cookie, None).await;
            let (status, ..) = send("GET", "/devices", &cookie, None).await;
            assert_eq!(status, StatusCode::UNAUTHORIZED);
            let wait = std::time::Duration::from_secs(5);
            let end = tokio::time::timeout(wait, stream.collect()).await;
            assert!(end.is_ok(), "the stream outlived its session");
        }
        rig.shutdown(std::time::Duration::from_secs(1));
    }

    #[tokio::test]
    async fn the_console_is_served_at_the_root() {
        let (app, rig) = app();
        let response = get(&app, "/").await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers()["content-type"],
            "text/html; charset=utf-8"
        );
        assert_eq!(response.headers()["cache-control"], "no-cache");
        let page = response.into_body().collect().await.unwrap().to_bytes();
        let page = String::from_utf8(page.to_vec()).unwrap();
        assert!(page.contains("PSF Capture"));
        // every file the page names is served, when the console was built in
        for name in page
            .split(['"'])
            .filter_map(|part| part.strip_prefix("./assets/"))
        {
            let response = get(&app, &format!("/assets/{name}")).await;
            assert_eq!(response.status(), StatusCode::OK, "{name}");
            let cache = response.headers()["cache-control"].to_str().unwrap();
            assert!(cache.contains("immutable"), "{cache}");
        }
        let (status, v) = call(&app, "GET", "/nothing.js", None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(v["code"], "not_found");
        rig.shutdown(std::time::Duration::from_secs(1));
    }
}
