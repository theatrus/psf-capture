//! The daemon as an MCP server, at `/api/mcp`: everything the API can do,
//! as tools for an agent such as Claude Code.
//!
//! Each tool sends its request through the API's own router as the caller
//! (see [`api`]), so the accounts and roles of [`crate::access`] hold, and
//! an agent is refused what a person would be.
//!
//! What takes long goes on by itself, as it does for the console. `wait`
//! and `get_events` listen to the rig's events, the same that the event
//! stream sends, for as long as one call may take.
//!
//! The transport is streamable HTTP without sessions: nothing is kept
//! between two calls, so a daemon that restarts at night breaks no agent's
//! connection.

use crate::{AppState, snapshot};
use api::Caller;
use axum::Router;
use axum::http::Method;
use base64::Engine;
use capture_types::{
    AutofocusRequest, AutofocusTriggers, CenteringRequest, DeviceCommand, DeviceId,
    DirectorPairing, DirectorSettings, EventKind, ExposureRequest, ExposureStage, GuideRequest,
    GuideStage, PlanStart, RigEvent, RunAction, SafetyDrill, SafetySettings, SafetySource,
    SavedSequence, Setup,
};
use image::imageops::FilterType;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{CallToolResult, ContentBlock, Implementation, ServerCapabilities, ServerConfig};
use rmcp::service::RequestContext;
use rmcp::transport::streamable_http_server::session::local::LocalSessionManager;
use rmcp::transport::streamable_http_server::{StreamableHttpServerConfig, StreamableHttpService};
use rmcp::{ErrorData, RoleServer, ServerHandler, tool, tool_handler, tool_router};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::io::Cursor;
use std::time::Duration;
use tokio::sync::broadcast::error::{RecvError, TryRecvError};

mod api;
#[cfg(test)]
mod tests;

/// The longest a call waits, in seconds. Some clients give up after a
/// minute, so the usual is less.
const LONGEST_WAIT: f64 = 600.0;
const USUAL_WAIT: f64 = 50.0;
/// How many events or log lines a call returns unless told otherwise.
const LINES: usize = 100;
/// How many stars and guide steps a tool passes on. The API has them all.
const LISTED: usize = 20;
/// The longest side of a picture.
const PICTURE: u32 = 1024;

const INSTRUCTIONS: &str = "\
PSF Capture runs a telescope rig: mount, cameras, focuser, filter wheel and guiding. This is real \
equipment unless a device's backend says simulator, so read before you act. Start with get_rig.

- Coordinates sent to center_on and start_centering are J2000. A mount's own state and its slew \
command are of the date (J-now). RA is in hours, declination in degrees.
- To point at a target, use start_centering rather than a slew: it checks the pointing with a \
solved frame. search_targets finds coordinates by name.
- Autofocus, centring, guiding and exposure runs return at once and go on by themselves. Use wait \
for their end, then read the result. get_events shows everything in between.
- A command that takes longer than its call goes on as well. Its outcome is in get_journal.
- stop_all aborts every mount, focuser and camera at once. It pauses exposure runs and does not \
park the mount.
- A mount whose position_state is unknown refuses to move until it has found its home.
- The daemon connects a device whose connection is lost by itself, as soon as it answers.
- command_device sets a camera's defaults. Use step settings for per-frame gain, offset, bin, \
readout_mode and region in binned pixels. Use cooling on a run or plan to wait for a stable sensor.
- change_setup says which equipment the rig has. It ends every connection for some seconds, so \
do not use it to repair one. It is the user's to decide.
- PSF Guard plans what the rig takes. get_plan shows its plan, once the rig is paired with it. \
Change the plan in PSF Guard, not here. start_plan carries it out for one night, and the \
camera takes no other exposure runs meanwhile.
- get_safety shows what watches the weather and the roof. While that is not safe, plans wait, \
exposure runs with lights pause, and the daemon stops or parks the mount by itself. Do not work \
around it. A roof that is not known to be open keeps the mount from moving. Only a person can \
override a source, in the console.
- close_roof parks the mount and closes the roof, if the rig has one that may be closed. shut_down \
ends the night. Both go on by themselves; follow `step` and `trouble` in get_safety. Nothing here \
opens a roof.
- An error starts with its kind. After uncertain or lost the command may have run: look at the \
device before you send it again.
- To find out what went wrong, read get_journal, then get_log.";

#[derive(Clone)]
pub(crate) struct Mcp {
    state: AppState,
    api: Router,
}

type Answer = Result<CallToolResult, ErrorData>;

/// The MCP server, whose tools send their requests to `api`: the router
/// under `/api/v1`.
pub(crate) fn service(
    state: AppState,
    api: Router,
) -> StreamableHttpService<Mcp, LocalSessionManager> {
    // `access` looks at the Host already, and knows when a proxy's is right
    let config = StreamableHttpServerConfig::default()
        .with_legacy_session_mode(false)
        .with_json_response(true)
        .disable_allowed_hosts();
    let mcp = Mcp { state, api };
    StreamableHttpService::new(
        move || Ok(mcp.clone()),
        LocalSessionManager::default().into(),
        config,
    )
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct DeviceArgs {
    /// The device's `id` in get_rig.
    device: DeviceId,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct CameraArgs {
    /// The run's camera: its `id` in get_rig.
    camera: DeviceId,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SequenceName {
    name: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ActionArgs {
    camera: DeviceId,
    action: RunAction,
}

/// What the rig does, and what it was last told.
#[derive(Clone, Copy, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum Activity {
    /// The autofocus run under way, or the last one, with its points and
    /// fitted curve.
    Autofocus,
    /// When autofocus starts by itself, for each camera that has any.
    AutofocusTriggers,
    /// Filter reference, measurements and active policy per camera.
    FilterOffsets,
    /// The centring under way, or the last one, with each frame it took.
    Centering,
    Polar,
    /// The current or last pointing survey with per-frame errors.
    Survey,
    /// The guiding under way, or the last one, with its newest steps.
    Guiding,
    /// Each camera's exposure run: the one under way, or the last one.
    ExposureRuns,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ActivityArgs {
    activity: Activity,
}

/// A part of a picture, as fractions of its width and height from the top
/// left.
#[derive(Clone, Copy, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Crop {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct FrameArgs {
    /// The camera's `id` in get_rig.
    camera: DeviceId,
    /// Shows only this part, such as `{"x":0.4,"y":0.4,"width":0.2,"height":0.2}`
    /// for the middle.
    crop: Option<Crop>,
    /// Show color on a Bayer camera. Defaults to monochrome.
    color: Option<bool>,
    /// The picture's longest side, 64 to 2048 pixels. 1024, if not given.
    max_size: Option<u32>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SavedArgs {
    /// The saved exposure command ID from list_captures.
    id: u64,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct CaptureArgs {
    /// The saved exposure command ID from list_captures.
    id: u64,
    crop: Option<Crop>,
    color: Option<bool>,
    max_size: Option<u32>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct MasterArgs {
    /// Master ID from guide_darks.
    id: u64,
    /// Fractional rectangle inside the master dark.
    crop: Option<Crop>,
    max_size: Option<u32>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct CaptureList {
    camera: Option<DeviceId>,
    /// Journal sequence number of the oldest save on the preceding page.
    before: Option<u64>,
    limit: Option<usize>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct TargetArgs {
    /// Such as `M 42`, `NGC 7000` or `Horsehead`.
    name: String,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct JournalArgs {
    /// Only entries older than this `seq`, to read on.
    before: Option<u64>,
    /// How many entries, up to 1000. 50, if not given.
    limit: Option<usize>,
    /// Only records of these kinds, such as `["exposure_run","guiding_finished"]`.
    /// The newest 1000 entries before `before` are looked through.
    #[serde(default)]
    kinds: Vec<String>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum LogLevel {
    Error,
    Warn,
    Info,
    Debug,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct LogArgs {
    /// Only lines newer than this `seq`.
    after: Option<u64>,
    /// Only lines at least this serious. `info`, if not given.
    level: Option<LogLevel>,
    /// How many lines, the newest ones. 100, if not given.
    limit: Option<usize>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct FocusFileArgs {
    command: capture_types::FocusFileCommand,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct FocusFilePageArgs {
    before: Option<u64>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct OffsetArgs {
    command: capture_types::OffsetCommand,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct GuideDarkArgs {
    command: capture_types::GuideDarkAction,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct DiscoveryArgs {
    request: capture_types::Discovery,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ModelArgs {
    /// Completed survey ID.
    id: String,
    /// One-based field numbers to omit from this fit only.
    #[serde(default)]
    exclude: Vec<u8>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct SurveyArgs {
    command: capture_types::SurveyCommand,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct PolarArgs {
    command: capture_types::PolarCommand,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct FlipArgs {
    command: capture_types::FlipCommand,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct CommandArgs {
    /// The device's `id` in get_rig.
    device: DeviceId,
    command: DeviceCommand,
    /// How long to wait for its end, in seconds, up to 600. 50, if not
    /// given. The command goes on after that.
    seconds: Option<f64>,
}

#[derive(Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct DitherArgs {
    /// How far the guide star's place moves along each axis at most, in
    /// pixels of the guide camera.
    pixels: f64,
}

/// What to wait for.
#[derive(Clone, Deserialize, JsonSchema)]
#[serde(tag = "what", rename_all = "snake_case", deny_unknown_fields)]
enum Until {
    /// The autofocus run has ended.
    AutofocusEnded {},
    /// The centring has ended.
    CenteringEnded {},
    /// Guiding is steady, or has ended.
    GuidingSettled {},
    /// Guiding has ended.
    GuidingEnded {},
    /// A camera's exposure run is done, has ended or has paused.
    RunStopped { camera: DeviceId },
    /// The run has taken more than so many frames in all, or has stopped.
    RunTook { camera: DeviceId, more_than: u32 },
    /// The plan is no longer being carried out.
    PlanEnded {},
    /// A device runs no command.
    DeviceIdle { device: DeviceId },
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct WaitArgs {
    until: Until,
    /// How long at most, up to 600. 50, if not given. Call again to go on
    /// waiting.
    seconds: Option<f64>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct EventArgs {
    /// `next` from the last call. Without it, the events from now on.
    after: Option<String>,
    /// Only events of these types: `device`, `journal`, `autofocus`,
    /// `autofocus_triggers`, `centering`, `exposure_run`, `guiding`,
    /// `guide_step`, `director` and `safety`. A `snapshot` comes in any case.
    #[serde(default)]
    kinds: Vec<String>,
    /// How long to wait for the first event, up to 600. 50, if not given.
    seconds: Option<f64>,
    /// How many events at most. 100, if not given.
    limit: Option<usize>,
}

fn failure(why: impl Into<String>) -> CallToolResult {
    CallToolResult::error(vec![ContentBlock::text(why)])
}

fn success(value: &Value) -> CallToolResult {
    CallToolResult::success(vec![ContentBlock::text(value.to_string())])
}

fn either(result: Result<Value, String>) -> Answer {
    Ok(result.map_or_else(failure, |value| success(&value)))
}

fn seconds(wanted: Option<f64>) -> Duration {
    let seconds = wanted.filter(|s| !s.is_nan()).unwrap_or(USUAL_WAIT);
    Duration::from_secs_f64(seconds.clamp(0.0, LONGEST_WAIT))
}

fn json_of(value: &impl Serialize) -> Value {
    serde_json::to_value(value).expect("the API's types are JSON")
}

/// Cuts the lists that fill an answer with hundreds of lines, and says how
/// many there were.
fn shorten(value: &mut Value) {
    match value {
        Value::Object(fields) => {
            // the brightest stars come first, and the newest steps last
            for (name, newest) in [("stars", false), ("steps", true)] {
                let Some(Value::Array(list)) = fields.get_mut(name) else {
                    continue;
                };
                let count = list.len();
                if count > LISTED && list[0].is_object() {
                    match newest {
                        true => drop(list.drain(..count - LISTED)),
                        false => list.truncate(LISTED),
                    }
                    fields.insert(format!("{name}_in_all"), count.into());
                }
            }
            fields.values_mut().for_each(shorten);
        }
        Value::Array(list) => list.iter_mut().for_each(shorten),
        _ => {}
    }
}

#[tool_router]
impl Mcp {
    async fn call(
        &self,
        context: &RequestContext<RoleServer>,
        method: Method,
        path: String,
        body: Option<Value>,
    ) -> Result<Value, String> {
        let mut answer =
            api::call(self.api.clone(), Caller::of(context), method, path, body).await?;
        shorten(&mut answer);
        Ok(answer)
    }

    async fn get(&self, context: &RequestContext<RoleServer>, path: &str) -> Answer {
        either(self.call(context, Method::GET, path.into(), None).await)
    }

    async fn post(
        &self,
        context: &RequestContext<RoleServer>,
        path: &str,
        body: Option<Value>,
    ) -> Answer {
        either(self.call(context, Method::POST, path.into(), body).await)
    }

    async fn run(
        &self,
        context: &RequestContext<RoleServer>,
        camera: &DeviceId,
        what: &str,
    ) -> Answer {
        let path = format!("/exposures/{}/{what}", api::encode(&camera.0));
        self.post(context, &path, None).await
    }

    /// The whole rig at once: the daemon's version and uptime, who you are
    /// to it and what you may do, every device with its state, and the
    /// autofocus, centring, guiding and exposure runs under way or last.
    /// Start here.
    #[tool(annotations(read_only_hint = true))]
    async fn get_rig(&self, context: RequestContext<RoleServer>) -> Answer {
        let caller = Caller::of(&context);
        let mut rig = serde_json::Map::new();
        for (name, path) in [
            ("daemon", "/health"),
            ("activity", "/activity"),
            ("report", "/report"),
            ("you", "/session"),
            ("devices", "/devices"),
            ("exposure_runs", "/exposures"),
            ("guiding", "/guiding"),
            ("centering", "/centering"),
            ("polar", "/polar"),
            ("survey", "/survey"),
            ("autofocus", "/autofocus"),
            ("autofocus_triggers", "/autofocus/triggers"),
            ("filter_offsets", "/autofocus/offsets"),
            ("psf_guard", "/director"),
            ("safety", "/safety"),
        ] {
            let api = self.api.clone();
            match api::call(api, caller.clone(), Method::GET, path.into(), None).await {
                Ok(value) => rig.insert(name.into(), value),
                Err(e) => return Ok(failure(e)),
            };
        }
        let mut rig = Value::Object(rig);
        shorten(&mut rig);
        Ok(success(&rig))
    }

    /// One device: its connection, what it runs, who holds it, and its
    /// state. A camera's has its newest frame with the stars, HFR and
    /// plate solution measured in it.
    #[tool(annotations(read_only_hint = true))]
    async fn get_device(
        &self,
        Parameters(args): Parameters<DeviceArgs>,
        context: RequestContext<RoleServer>,
    ) -> Answer {
        let path = format!("/devices/{}", api::encode(&args.device.0));
        self.get(&context, &path).await
    }

    /// What one of the rig's activities does, or how the last one went.
    #[tool(annotations(read_only_hint = true))]
    async fn get_activity(
        &self,
        Parameters(args): Parameters<ActivityArgs>,
        context: RequestContext<RoleServer>,
    ) -> Answer {
        let path = match args.activity {
            Activity::Autofocus => "/autofocus",
            Activity::AutofocusTriggers => "/autofocus/triggers",
            Activity::FilterOffsets => "/autofocus/offsets",
            Activity::Centering => "/centering",
            Activity::Polar => "/polar",
            Activity::Survey => "/survey",
            Activity::Guiding => "/guiding",
            Activity::ExposureRuns => "/exposures",
        };
        self.get(&context, path).await
    }

    /// List saved captures. Use record.issued as the ID for get_capture.
    #[tool(annotations(read_only_hint = true))]
    async fn list_captures(
        &self,
        Parameters(args): Parameters<CaptureList>,
        context: RequestContext<RoleServer>,
    ) -> Answer {
        let mut path = format!("/captures?limit={}", args.limit.unwrap_or(30));
        if let Some(camera) = args.camera {
            path.push_str(&format!("&camera={}", api::encode(&camera.0)));
        }
        if let Some(before) = args.before {
            path.push_str(&format!("&before={before}"));
        }
        self.get(&context, &path).await
    }

    /// Read a saved capture from disk and check its bytes and header against the journal.
    #[tool(annotations(read_only_hint = true))]
    async fn check_capture(
        &self,
        Parameters(args): Parameters<SavedArgs>,
        context: RequestContext<RoleServer>,
    ) -> Answer {
        self.get(&context, &format!("/captures/{}/check", args.id))
            .await
    }

    /// Stack matching lights from a run through the saved ID, with acceptance counts.
    #[tool(annotations(read_only_hint = true))]
    async fn get_stack(
        &self,
        Parameters(args): Parameters<SavedArgs>,
        context: RequestContext<RoleServer>,
    ) -> Answer {
        let path = format!("/captures/{}/stack", args.id);
        let mut view = match self.call(&context, Method::GET, path, None).await {
            Ok(data) => data,
            Err(e) => return Ok(failure(e)),
        };
        let Some(Value::String(image)) = view.as_object_mut().and_then(|v| v.remove("jpeg")) else {
            return Ok(failure("Stack unavailable"));
        };
        Ok(CallToolResult::success(vec![
            ContentBlock::text(view.to_string()),
            ContentBlock::image(image, "image/jpeg"),
        ]))
    }

    /// Show a stored capture, with its metadata and available measurements.
    #[tool(annotations(read_only_hint = true))]
    async fn get_capture(
        &self,
        Parameters(args): Parameters<CaptureArgs>,
        context: RequestContext<RoleServer>,
    ) -> Answer {
        let path = format!("/captures/{}", args.id);
        let frame = match self.call(&context, Method::GET, path.clone(), None).await {
            Ok(data) => data,
            Err(e) => return Ok(failure(e)),
        };
        self.show_frame(
            &context,
            &format!("{path}/preview"),
            &frame,
            args.crop,
            args.max_size,
            args.color.unwrap_or_default(),
        )
        .await
    }

    /// Looks at a camera's newest frame, stretched as N.I.N.A. does. Crop
    /// it to see the stars' shapes: `max_size` then goes to the part. It
    /// uses native pixels for crops up to 2048 pixels per side. Larger
    /// regions use the binned overview.
    #[tool(annotations(read_only_hint = true))]
    async fn get_frame(
        &self,
        Parameters(args): Parameters<FrameArgs>,
        context: RequestContext<RoleServer>,
    ) -> Answer {
        let camera = api::encode(&args.camera.0);
        let device = match self
            .call(&context, Method::GET, format!("/devices/{camera}"), None)
            .await
        {
            Ok(device) => device,
            Err(e) => return Ok(failure(e)),
        };
        let frame = &device["state"]["last_frame"];
        let Some(sequence) = frame["sequence"].as_u64() else {
            return Ok(failure(format!("{} has no frame yet", args.camera)));
        };
        let name = self.state.rig.bus().event_id(sequence);
        let path = format!("/devices/{camera}/frames/{name}");
        self.show_frame(
            &context,
            &path,
            frame,
            args.crop,
            args.max_size,
            args.color.unwrap_or_default(),
        )
        .await
    }

    async fn show_frame(
        &self,
        context: &RequestContext<RoleServer>,
        path: &str,
        frame: &Value,
        crop: Option<Crop>,
        max_size: Option<u32>,
        color: bool,
    ) -> Answer {
        let details = frame.get("frame").unwrap_or(frame);
        let mut path = format!("{path}?color={color}");
        let mut crop = crop;
        if let Some(part) = crop {
            if !part.inside() {
                return Ok(failure("A crop must lie within the frame"));
            }
            if let (Some(w), Some(h)) = (details["width"].as_u64(), details["height"].as_u64()) {
                let (x, y, width, height) = part.pixels(w as u32, h as u32);
                if width.max(height) <= super::preview::MAX_SIDE as u32 {
                    path.push_str(&format!("&x={x}&y={y}&width={width}&height={height}"));
                    crop = None;
                }
            }
        }
        let jpeg = match api::bytes(self.api.clone(), Caller::of(context), &path).await {
            Ok(jpeg) => jpeg,
            Err(e) => return Ok(failure(e)),
        };
        let size = max_size.unwrap_or(PICTURE).clamp(64, 2048);
        let picture = tokio::task::spawn_blocking(move || picture(&jpeg, crop, size)).await;
        Ok(match picture {
            Ok(Ok(jpeg)) => {
                let data = base64::engine::general_purpose::STANDARD.encode(jpeg);
                CallToolResult::success(vec![
                    ContentBlock::text(frame.to_string()),
                    ContentBlock::image(data, "image/jpeg"),
                ])
            }
            Ok(Err(e)) => failure(e),
            Err(e) => failure(e.to_string()),
        })
    }

    /// Search Seiza and local JPL tables by name. Keep motion, name and
    /// J2000 coordinates together when centering or scheduling a moving body.
    #[tool(annotations(read_only_hint = true))]
    async fn search_targets(
        &self,
        Parameters(args): Parameters<TargetArgs>,
        context: RequestContext<RoleServer>,
    ) -> Answer {
        let path = format!("/targets?name={}", api::encode(&args.name));
        self.get(&context, &path).await
    }

    /// Inspect the previous session, saved frames, interruptions and recovery checks.
    #[tool(annotations(read_only_hint = true))]
    async fn get_recovery(&self, context: RequestContext<RoleServer>) -> Answer {
        self.get(&context, "/recovery").await
    }

    /// Check rig alert delivery health and counters. Excludes receiver details.
    #[tool(annotations(read_only_hint = true))]
    async fn get_alerts(&self, context: RequestContext<RoleServer>) -> Answer {
        self.get(&context, "/alerts").await
    }

    /// Measured setup timings and their source journal IDs. Read only.
    #[tool(annotations(read_only_hint = true))]
    async fn get_timings(
        &self,
        Parameters(args): Parameters<crate::TimingQuery>,
        context: RequestContext<RoleServer>,
    ) -> Answer {
        let path = args
            .setup
            .map_or_else(|| "/timings".to_owned(), |s| format!("/timings?setup={s}"));
        self.get(&context, &path).await
    }

    /// Inspect routine steps, limits, duty owners and results.
    #[tool(annotations(read_only_hint = true))]
    async fn get_routines(&self, context: RequestContext<RoleServer>) -> Answer {
        self.get(&context, "/routines").await
    }

    /// Check and replace the named lists at the specified revision. Configure access required.
    #[tool(annotations(destructive_hint = true))]
    async fn save_routines(
        &self,
        Parameters(request): Parameters<capture_types::RoutineBook>,
        context: RequestContext<RoleServer>,
    ) -> Answer {
        either(
            self.call(
                &context,
                Method::PUT,
                "/routines".into(),
                Some(json_of(&request)),
            )
            .await,
        )
    }

    /// Validate a routine list and preview duty owners without running or saving.
    #[tool(annotations(read_only_hint = true))]
    async fn check_routines(
        &self,
        Parameters(request): Parameters<capture_types::RoutineBook>,
        context: RequestContext<RoleServer>,
    ) -> Answer {
        self.post(&context, "/routines/check", Some(json_of(&request)))
            .await
    }

    /// Run one exact saved routine by name and revision. May move equipment. Pause first.
    #[tool(annotations(destructive_hint = true))]
    async fn run_routine(
        &self,
        Parameters(request): Parameters<capture_types::InvokeRoutine>,
        context: RequestContext<RoleServer>,
    ) -> Answer {
        self.post(&context, "/routines/start", Some(json_of(&request)))
            .await
    }

    /// End only the specified invocation. A focus sweep will return to its starting position.
    #[tool(annotations(destructive_hint = true))]
    async fn cancel_routine(
        &self,
        Parameters(request): Parameters<capture_types::CancelRoutine>,
        context: RequestContext<RoleServer>,
    ) -> Answer {
        self.post(&context, "/routines/cancel", Some(json_of(&request)))
            .await
    }

    /// Clear an interruption by ID only after checking equipment. Does not restart the routine.
    #[tool(annotations(destructive_hint = true))]
    async fn acknowledge_routine(
        &self,
        Parameters(request): Parameters<capture_types::CancelRoutine>,
        context: RequestContext<RoleServer>,
    ) -> Answer {
        self.post(&context, "/routines/ack", Some(json_of(&request)))
            .await
    }

    /// The journal, newest first: every command with its outcome, each
    /// saved file, and how every operation went. It outlives a restart.
    #[tool(annotations(read_only_hint = true))]
    async fn get_journal(
        &self,
        Parameters(args): Parameters<JournalArgs>,
        context: RequestContext<RoleServer>,
    ) -> Answer {
        let wanted = args.limit.unwrap_or(50).clamp(1, crate::JOURNAL_PAGE_MAX);
        let read = match args.kinds.is_empty() {
            true => wanted,
            false => crate::JOURNAL_PAGE_MAX,
        };
        let before = args.before.map(|seq| format!("&before={seq}"));
        let path = format!("/journal?limit={read}{}", before.unwrap_or_default());
        let mut entries = match self.call(&context, Method::GET, path, None).await {
            Ok(entries) => entries,
            Err(e) => return Ok(failure(e)),
        };
        if let Value::Array(entries) = &mut entries
            && !args.kinds.is_empty()
        {
            entries.retain(|entry| {
                let kind = entry["record"]["kind"].as_str();
                kind.is_some_and(|kind| args.kinds.iter().any(|k| k == kind))
            });
            entries.truncate(wanted);
        }
        Ok(success(&entries))
    }

    /// The daemon's own log since it started, oldest first: what a
    /// terminal on the rig's computer would show. It says more than the
    /// journal when something fails. Needs the operate role.
    #[tool(annotations(read_only_hint = true))]
    async fn get_log(
        &self,
        Parameters(args): Parameters<LogArgs>,
        context: RequestContext<RoleServer>,
    ) -> Answer {
        let level = match args.level.unwrap_or(LogLevel::Info) {
            LogLevel::Error => "error",
            LogLevel::Warn => "warn",
            LogLevel::Info => "info",
            LogLevel::Debug => "debug",
        };
        let (after, limit) = (args.after.unwrap_or(0), args.limit.unwrap_or(LINES));
        let path = format!("/log?after={after}&level={level}&limit={limit}");
        self.get(&context, &path).await
    }

    /// Waits until an operation or a command has come to its end, and
    /// returns how it stands then: `reached` is false when the time was up
    /// first.
    #[tool(annotations(read_only_hint = true))]
    async fn wait(
        &self,
        Parameters(args): Parameters<WaitArgs>,
        context: RequestContext<RoleServer>,
    ) -> Answer {
        let mut events = self.state.rig.bus().subscribe(None).receiver;
        let mut stopping = self.state.stopping.subscribe();
        let look = || self.standing(&args.until);
        let reached = async {
            loop {
                match look() {
                    Ok(true) => return Ok(true),
                    Ok(false) => {}
                    Err(e) => return Err(e),
                }
                if let Err(RecvError::Closed) = events.recv().await {
                    return Ok(false);
                }
            }
        };
        let reached = tokio::select! {
            reached = tokio::time::timeout(seconds(args.seconds), reached) => reached,
            _ = stopping.wait_for(|stop| *stop) => return Ok(failure("The daemon is stopping")),
        };
        let reached = match reached.unwrap_or(Ok(false)) {
            Ok(reached) => reached,
            Err(e) => return Ok(failure(e)),
        };
        let path = match &args.until {
            Until::AutofocusEnded {} => "/autofocus".into(),
            Until::CenteringEnded {} => "/centering".into(),
            Until::GuidingSettled {} | Until::GuidingEnded {} => "/guiding".into(),
            Until::RunStopped { .. } | Until::RunTook { .. } => "/exposures".into(),
            Until::PlanEnded {} => "/director".into(),
            Until::DeviceIdle { device } => format!("/devices/{}", api::encode(&device.0)),
        };
        // read as the caller, so that nobody sees more here than elsewhere
        let mut now = match self.call(&context, Method::GET, path, None).await {
            Ok(now) => now,
            Err(e) => return Ok(failure(e)),
        };
        if let (Until::RunStopped { camera } | Until::RunTook { camera, .. }, Value::Array(runs)) =
            (&args.until, &mut now)
        {
            runs.retain(|run| run["request"]["camera"] == camera.0);
            now = runs.pop().unwrap_or_default();
        }
        Ok(success(&json!({ "reached": reached, "now": now })))
    }

    /// Whether what `until` waits for has come. Fails if it never can.
    fn standing(&self, until: &Until) -> Result<bool, String> {
        let s = &self.state;
        Ok(match until {
            Until::AutofocusEnded {} => {
                let run = s.focus.latest().ok_or("Autofocus has not run yet")?;
                run.stage.ended()
            }
            Until::CenteringEnded {} => {
                let centering = s.pointing.latest().ok_or("Nothing was centred yet")?;
                centering.stage.ended()
            }
            Until::GuidingSettled {} | Until::GuidingEnded {} => {
                let stage = s.guider.latest().ok_or("Nothing has guided yet")?.stage;
                let steady = matches!(until, Until::GuidingSettled {});
                stage.ended() || (steady && stage == GuideStage::Guiding {})
            }
            Until::RunStopped { camera } | Until::RunTook { camera, .. } => {
                let runs = s.exposures.latest();
                let run = runs.iter().find(|run| run.request.camera == *camera);
                let run = run.ok_or_else(|| format!("{camera} has had no run"))?;
                let took = match until {
                    Until::RunTook { more_than, .. } => run.taken.iter().sum::<u32>() > *more_than,
                    _ => false,
                };
                took || run.stage.ended() || matches!(run.stage, ExposureStage::Paused { .. })
            }
            Until::PlanEnded {} => {
                let run = s.director.state().run;
                run.ok_or("No plan has been carried out yet")?.stage.ended()
            }
            Until::DeviceIdle { device } => {
                let handle = s.rig.get(&device.0);
                let handle = handle.ok_or_else(|| format!("The rig has no {device}"))?;
                handle.summary().running.is_none()
            }
        })
    }

    /// What happens on the rig, event by event, in the order it happens.
    /// Waits for the first one, then returns what there is. Pass `next` as
    /// `after` to miss nothing between two calls. Too long a break is
    /// answered with a `snapshot` of the rig instead.
    #[tool(annotations(read_only_hint = true))]
    async fn get_events(
        &self,
        Parameters(args): Parameters<EventArgs>,
        context: RequestContext<RoleServer>,
    ) -> Answer {
        // who may not read the rig may not read its events
        if let Err(e) = self
            .call(&context, Method::GET, "/health".into(), None)
            .await
        {
            return Ok(failure(e));
        }
        let bus = self.state.rig.bus();
        let after = args.after.as_deref();
        let subscription = bus.subscribe(after.and_then(|id| bus.version_in(id)));
        let mut last = subscription.version;
        let limit = args.limit.unwrap_or(LINES).clamp(1, 1000);
        let mut found = Vec::new();
        let keep = |event: &RigEvent, found: &mut Vec<Value>| {
            let mut event = json_of(event);
            let kind = event["type"].as_str().unwrap_or_default();
            if args.kinds.is_empty() || kind == "snapshot" || args.kinds.iter().any(|k| k == kind) {
                shorten(&mut event);
                found.push(event);
            }
        };
        if after.is_some() {
            // none if it is from another run of the daemon, or too long ago
            let missed = subscription.replay;
            for event in missed.unwrap_or_else(|| vec![snapshot(&self.state, last)]) {
                if found.len() == limit {
                    break;
                }
                last = event.version;
                keep(&event, &mut found);
            }
        }
        let mut live = subscription.receiver;
        let mut stopping = self.state.stopping.subscribe();
        let deadline = tokio::time::Instant::now() + seconds(args.seconds);
        while found.len() < limit {
            let event = match live.try_recv() {
                Ok(event) => event,
                Err(TryRecvError::Lagged(_)) => snapshot(&self.state, bus.version()),
                Err(TryRecvError::Closed) => break,
                Err(TryRecvError::Empty) if !found.is_empty() => break,
                Err(TryRecvError::Empty) => tokio::select! {
                    event = live.recv() => match event {
                        Ok(event) => event,
                        Err(RecvError::Lagged(_)) => snapshot(&self.state, bus.version()),
                        Err(RecvError::Closed) => break,
                    },
                    () = tokio::time::sleep_until(deadline) => break,
                    _ = stopping.wait_for(|stop| *stop) => break,
                },
            };
            // a snapshot may be ahead of what is still to come
            if event.version > last || matches!(event.kind, EventKind::Snapshot { .. }) {
                last = event.version;
                keep(&event, &mut found);
            }
        }
        Ok(success(
            &json!({ "events": found, "next": bus.event_id(last) }),
        ))
    }

    /// Sends one command to a device: slew, pulse, track, park or home a
    /// mount, move a focuser, choose a filter, expose, retry a failed save
    /// with the last frame's retry_save ID as issued, or abort. Returns
    /// the device after it. Prefer the start_ tools for what they do.
    #[tool(annotations(destructive_hint = true))]
    async fn command_device(
        &self,
        Parameters(args): Parameters<CommandArgs>,
        context: RequestContext<RoleServer>,
    ) -> Answer {
        let path = format!("/devices/{}/commands", api::encode(&args.device.0));
        let (api, caller) = (self.api.clone(), Caller::of(&context));
        let body = Some(json_of(&args.command));
        // the API lets it go on even when nobody waits for the answer
        let sent = api::call(api, caller, Method::POST, path, body);
        let Ok(answer) = tokio::time::timeout(seconds(args.seconds), sent).await else {
            return Ok(success(&json!({
                "still_running": true,
                "note": "Use wait with device_idle, then get_journal for its outcome",
            })));
        };
        either(answer.map(|mut device| {
            shorten(&mut device);
            device
        }))
    }

    /// Focuses a camera: moves the focuser through a curve of frames and
    /// to its lowest point. If the run fails it puts the focuser back.
    #[tool(annotations(destructive_hint = false))]
    async fn start_autofocus(
        &self,
        Parameters(request): Parameters<AutofocusRequest>,
        context: RequestContext<RoleServer>,
    ) -> Answer {
        let body = Some(json_of(&request));
        self.post(&context, "/autofocus", body).await
    }

    /// Measure focuser backlash near best focus. Pause first. Sends 2–3 pairs
    /// of outward and inward sweeps. Omit firmware if compensation is unknown.
    /// Returns to the starting position. Never applies the suggestion.
    #[tool(annotations(destructive_hint = true))]
    async fn measure_backlash(
        &self,
        Parameters(request): Parameters<capture_types::BacklashRequest>,
        context: RequestContext<RoleServer>,
    ) -> Answer {
        self.post(&context, "/autofocus/backlash", Some(json_of(&request)))
            .await
    }

    /// Measure 2–5 pairs of autofocus sweeps (reference and filter slots
    /// count from zero), enable, disable or clear offsets. Pause first.
    /// Measure moves the wheel and focuser. Use cancel_autofocus to return.
    #[tool(annotations(destructive_hint = true))]
    async fn set_filter_offsets(
        &self,
        Parameters(args): Parameters<OffsetArgs>,
        context: RequestContext<RoleServer>,
    ) -> Answer {
        self.post(&context, "/autofocus/offsets", Some(json_of(&args.command)))
            .await
    }

    /// List focus runs, recorded FITS sizes and protection. Use the page's
    /// before cursor for older runs. IDs are journal sequences.
    #[tool(annotations(read_only_hint = true))]
    async fn list_focus_files(
        &self,
        Parameters(args): Parameters<FocusFilePageArgs>,
        context: RequestContext<RoleServer>,
    ) -> Answer {
        let path = args.before.map_or_else(
            || "/autofocus/files".to_string(),
            |b| format!("/autofocus/files?before={b}"),
        );
        self.get(&context, &path).await
    }

    /// Configure only. Protect a focus run, or preview removal for up to 20
    /// run IDs. Show the preview and obtain explicit confirmation before
    /// using its one-use token to permanently remove those focus frames.
    #[tool(annotations(destructive_hint = true))]
    async fn manage_focus_files(
        &self,
        Parameters(args): Parameters<FocusFileArgs>,
        context: RequestContext<RoleServer>,
    ) -> Answer {
        self.post(&context, "/autofocus/files", Some(json_of(&args.command)))
            .await
    }

    /// Ends the autofocus run and puts the focuser back.
    #[tool(annotations(destructive_hint = false))]
    async fn cancel_autofocus(&self, context: RequestContext<RoleServer>) -> Answer {
        self.post(&context, "/autofocus/cancel", None).await
    }

    /// Sets when autofocus starts by itself before a camera's lights. This
    /// replaces what was set for that camera; leave every trigger out to
    /// turn it off.
    #[tool(annotations(destructive_hint = true, idempotent_hint = true))]
    async fn set_autofocus_triggers(
        &self,
        Parameters(triggers): Parameters<AutofocusTriggers>,
        context: RequestContext<RoleServer>,
    ) -> Answer {
        let (path, body) = ("/autofocus/triggers".into(), Some(json_of(&triggers)));
        either(self.call(&context, Method::PUT, path, body).await)
    }

    /// Slews to a target and corrects the mount until solved frames show
    /// it in the middle. The mount moves at once.
    #[tool(annotations(destructive_hint = true))]
    async fn start_centering(
        &self,
        Parameters(request): Parameters<CenteringRequest>,
        context: RequestContext<RoleServer>,
    ) -> Answer {
        let body = Some(json_of(&request));
        self.post(&context, "/centering", body).await
    }

    /// Test each field against a fit to the others. No writes to the survey or mount.
    #[tool(annotations(read_only_hint = true))]
    async fn check_model(
        &self,
        Parameters(args): Parameters<ModelArgs>,
        context: RequestContext<RoleServer>,
    ) -> Answer {
        let fields = args
            .exclude
            .iter()
            .map(u8::to_string)
            .collect::<Vec<_>>()
            .join(",");
        let path = format!(
            "/survey/model?id={}&exclude={fields}",
            api::encode(&args.id)
        );
        self.get(&context, &path).await
    }

    /// Estimate optical refraction from operator-supplied station pressure
    /// and conditions at an altitude or J2000 target. No hardware changes.
    #[tool(annotations(read_only_hint = true))]
    async fn estimate_refraction(
        &self,
        Parameters(request): Parameters<capture_types::RefractionRequest>,
        context: RequestContext<RoleServer>,
    ) -> Answer {
        self.post(&context, "/refraction", Some(json_of(&request)))
            .await
    }

    /// Check the pointing grid without moving. Replaces the pending preview.
    #[tool(annotations(destructive_hint = false))]
    async fn preview_survey(
        &self,
        Parameters(request): Parameters<capture_types::SurveyRequest>,
        context: RequestContext<RoleServer>,
    ) -> Answer {
        self.post(&context, "/survey/check", Some(json_of(&request)))
            .await
    }

    /// Start the attended pointing survey only after reviewing the preview.
    /// Stop interrupts motion or exposure. No sync or automatic return.
    #[tool(annotations(destructive_hint = true))]
    async fn pointing_survey(
        &self,
        Parameters(args): Parameters<SurveyArgs>,
        context: RequestContext<RoleServer>,
    ) -> Answer {
        self.post(&context, "/survey", Some(json_of(&args.command)))
            .await
    }

    /// Start an attended alignment with two right ascension slews.
    /// Finish saves the last correction. Stop interrupts an active move.
    #[tool(annotations(destructive_hint = true))]
    async fn polar_alignment(
        &self,
        Parameters(args): Parameters<PolarArgs>,
        context: RequestContext<RoleServer>,
    ) -> Answer {
        self.post(&context, "/polar", Some(json_of(&args.command)))
            .await
    }

    /// Rehearse a flip under supervision. Preview first. Start moves the
    /// mount now. Stop interrupts it. Use Safety for the report and
    /// acknowledge only after checking the equipment.
    #[tool(annotations(destructive_hint = true))]
    async fn rehearse_flip(
        &self,
        Parameters(args): Parameters<FlipArgs>,
        context: RequestContext<RoleServer>,
    ) -> Answer {
        self.post(&context, "/flip", Some(json_of(&args.command)))
            .await
    }

    /// After the operator has turned the camera by hand, repeat the
    /// plate solve for this centring and frame count.
    #[tool(annotations(destructive_hint = true))]
    async fn verify_angle(
        &self,
        Parameters(args): Parameters<capture_types::VerifyAngle>,
        context: RequestContext<RoleServer>,
    ) -> Answer {
        self.post(&context, "/centering/verify", Some(json_of(&args)))
            .await
    }

    /// Ends the centring and stops the mount.
    #[tool(annotations(destructive_hint = false))]
    async fn cancel_centering(&self, context: RequestContext<RoleServer>) -> Answer {
        self.post(&context, "/centering/cancel", None).await
    }

    /// Guides the mount with a guide camera. Calibrates first if there is
    /// no calibration that fits, which takes a few minutes.
    #[tool(annotations(destructive_hint = false))]
    async fn start_guiding(
        &self,
        Parameters(request): Parameters<GuideRequest>,
        context: RequestContext<RoleServer>,
    ) -> Answer {
        let body = Some(json_of(&request));
        self.post(&context, "/guiding", body).await
    }

    /// Moves the guide star's place at random, and the mount with it. Wait
    /// for guiding_settled after it.
    #[tool(annotations(destructive_hint = false))]
    async fn dither_guiding(
        &self,
        Parameters(args): Parameters<DitherArgs>,
        context: RequestContext<RoleServer>,
    ) -> Answer {
        let body = Some(json_of(&args));
        self.post(&context, "/guiding/dither", body).await
    }

    /// Ends the guiding. An exposure run that is guided pauses.
    #[tool(annotations(destructive_hint = false))]
    async fn stop_guiding(&self, context: RequestContext<RoleServer>) -> Answer {
        self.post(&context, "/guiding/stop", None).await
    }

    /// Measure drift with guide output off. Requires a matching calibration.
    /// Enable backlash only when the operator requests Dec motion.
    /// Use guiding_ended to wait for the report, or stop_guiding to cancel.
    #[tool(annotations(destructive_hint = true))]
    async fn guide_assistant(
        &self,
        Parameters(request): Parameters<capture_types::AssistantRequest>,
        context: RequestContext<RoleServer>,
    ) -> Answer {
        self.post(&context, "/guiding/assistant", Some(json_of(&request)))
            .await
    }

    /// Inspect guide master darks and the current stack.
    #[tool(annotations(read_only_hint = true))]
    async fn guide_darks(&self, context: RequestContext<RoleServer>) -> Answer {
        self.get(&context, "/guiding/darks").await
    }

    /// Show one verified master dark and its sensor settings.
    #[tool(annotations(read_only_hint = true))]
    async fn get_guide_dark(
        &self,
        Parameters(args): Parameters<MasterArgs>,
        context: RequestContext<RoleServer>,
    ) -> Answer {
        let library = match self
            .call(&context, Method::GET, "/guiding/darks".into(), None)
            .await
        {
            Ok(data) => data,
            Err(e) => return Ok(failure(e)),
        };
        let Some(dark) = library["items"]
            .as_array()
            .and_then(|items| items.iter().find(|d| d["id"].as_u64() == Some(args.id)))
        else {
            return Ok(failure("Unknown guide dark"));
        };
        self.show_frame(
            &context,
            &format!("/guiding/darks/{}/preview", args.id),
            dark,
            args.crop,
            args.max_size,
            false,
        )
        .await
    }

    /// Manage guide darks. Build only after the operator covers the camera. Enable a reviewed dark or defect map for the next guide session.
    #[tool(annotations(destructive_hint = true))]
    async fn edit_guide_darks(
        &self,
        Parameters(args): Parameters<GuideDarkArgs>,
        context: RequestContext<RoleServer>,
    ) -> Answer {
        self.post(&context, "/guiding/darks", Some(json_of(&args.command)))
            .await
    }

    /// See the guide frame, the measurement and a native-pixel star crop.
    /// Only "locked" is a guiding measurement. Loop previews offer a candidate.
    #[tool(annotations(read_only_hint = true))]
    async fn inspect_guide_star(
        &self,
        Parameters(args): Parameters<CameraArgs>,
        context: RequestContext<RoleServer>,
    ) -> Answer {
        let path = format!("/guiding/star/{}", api::encode(&args.camera.0));
        let mut view = match self.call(&context, Method::GET, path, None).await {
            Ok(data) => data,
            Err(e) => return Ok(failure(e)),
        };
        let Some(Value::String(image)) = view.as_object_mut().and_then(|v| v.remove("image"))
        else {
            return Ok(failure("Guide image unavailable"));
        };
        let crop = view["star"].as_object_mut().and_then(|s| s.remove("crop"));
        let mut parts = vec![
            ContentBlock::text(view.to_string()),
            ContentBlock::image(image, "image/jpeg"),
        ];
        if let Some(Value::String(data)) = crop {
            parts.push(ContentBlock::image(data, "image/png"));
        }
        Ok(CallToolResult::success(parts))
    }

    /// Read current and last camera preview loops.
    #[tool(annotations(read_only_hint = true))]
    async fn camera_loops(&self, context: RequestContext<RoleServer>) -> Answer {
        self.get(&context, "/loops").await
    }

    /// Repeat unsaved previews on an idle or paused camera. Use end_camera_loop to finish.
    #[tool(annotations(destructive_hint = false))]
    async fn start_camera_loop(
        &self,
        Parameters(request): Parameters<capture_types::LoopRequest>,
        context: RequestContext<RoleServer>,
    ) -> Answer {
        self.post(&context, "/loops", Some(json_of(&request))).await
    }

    /// End a camera preview loop after the current exposure.
    #[tool(annotations(destructive_hint = false))]
    async fn end_camera_loop(
        &self,
        Parameters(args): Parameters<CameraArgs>,
        context: RequestContext<RoleServer>,
    ) -> Answer {
        let path = format!("/loops/{}", api::encode(&args.camera.0));
        either(self.call(&context, Method::DELETE, path, None).await)
    }

    /// Read the equipment hold and its since_ms. Null when released.
    #[tool(annotations(read_only_hint = true))]
    async fn automation_hold(&self, context: RequestContext<RoleServer>) -> Answer {
        self.get(&context, "/automation").await
    }

    /// Pause local runs and the plan. Wait for all to pause before manual work.
    #[tool(annotations(destructive_hint = true))]
    async fn hold_automation(
        &self,
        Parameters(how): Parameters<super::HoldAutomation>,
        context: RequestContext<RoleServer>,
    ) -> Answer {
        self.post(&context, "/automation/hold", Some(json_of(&how)))
            .await
    }

    /// Reserve a device for manual work. Wait for reservation.ready on the device.
    /// Runs using that camera or optical path pause after the current exposure.
    #[tool(annotations(destructive_hint = true))]
    async fn reserve_device(
        &self,
        Parameters(request): Parameters<capture_types::ReserveDevice>,
        context: RequestContext<RoleServer>,
    ) -> Answer {
        self.post(
            &context,
            "/automation/reservations",
            Some(json_of(&request)),
        )
        .await
    }

    /// End your device reservation by ID. Resume paused runs separately.
    #[tool(annotations(destructive_hint = true))]
    async fn release_device(
        &self,
        Parameters(request): Parameters<capture_types::ReleaseDevice>,
        context: RequestContext<RoleServer>,
    ) -> Answer {
        self.post(
            &context,
            "/automation/reservations/release",
            Some(json_of(&request)),
        )
        .await
    }

    /// Pause one automatic focus, dither or drift rule for this run for up to 12 hours.
    /// Safety, required operations and manual interventions remain active.
    #[tool(annotations(destructive_hint = true))]
    async fn pause_policy(
        &self,
        Parameters(request): Parameters<capture_types::PausePolicy>,
        context: RequestContext<RoleServer>,
    ) -> Answer {
        self.post(&context, "/automation/policies", Some(json_of(&request)))
            .await
    }

    /// Release one policy pause by its run and pause ID.
    #[tool(annotations(destructive_hint = true))]
    async fn release_policy(
        &self,
        Parameters(request): Parameters<capture_types::ReleasePolicy>,
        context: RequestContext<RoleServer>,
    ) -> Answer {
        self.post(
            &context,
            "/automation/policies/release",
            Some(json_of(&request)),
        )
        .await
    }

    /// Release the current equipment hold. Resume each run separately.
    #[tool(annotations(destructive_hint = true))]
    async fn release_automation(
        &self,
        Parameters(current): Parameters<super::ReleaseAutomation>,
        context: RequestContext<RoleServer>,
    ) -> Answer {
        self.post(&context, "/automation/release", Some(json_of(&current)))
            .await
    }

    /// Read the rig's named sequences. To start one, pass its request
    /// to start_exposure_run after checking its equipment.
    #[tool(annotations(read_only_hint = true))]
    async fn list_sequences(&self, context: RequestContext<RoleServer>) -> Answer {
        self.get(&context, "/sequences").await
    }

    /// Save or replace a named sequence. Leaves current runs alone.
    #[tool(annotations(destructive_hint = true, idempotent_hint = true))]
    async fn save_sequence(
        &self,
        Parameters(saved): Parameters<SavedSequence>,
        context: RequestContext<RoleServer>,
    ) -> Answer {
        either(
            self.call(
                &context,
                Method::PUT,
                "/sequences".into(),
                Some(json_of(&saved)),
            )
            .await,
        )
    }

    /// Delete a named sequence. Leaves current runs alone.
    #[tool(annotations(destructive_hint = true))]
    async fn delete_sequence(
        &self,
        Parameters(saved): Parameters<SequenceName>,
        context: RequestContext<RoleServer>,
    ) -> Answer {
        let path = format!("/sequences/{}", api::encode(&saved.name));
        either(self.call(&context, Method::DELETE, path, None).await)
    }

    /// Check a proposed run and list equipment, exposure times and
    /// blockers without starting it or reserving equipment.
    #[tool(annotations(read_only_hint = true))]
    async fn check_exposure_run(
        &self,
        Parameters(request): Parameters<ExposureRequest>,
        context: RequestContext<RoleServer>,
    ) -> Answer {
        self.post(&context, "/exposures/check", Some(json_of(&request)))
            .await
    }

    /// Takes a list of frames by itself: centred on a target, guided,
    /// dithered and flipped at the meridian if asked to. Each camera can
    /// have one run at a time.
    #[tool(annotations(destructive_hint = false))]
    async fn start_exposure_run(
        &self,
        Parameters(request): Parameters<ExposureRequest>,
        context: RequestContext<RoleServer>,
    ) -> Answer {
        let body = Some(json_of(&request));
        self.post(&context, "/exposures", body).await
    }

    /// Queue one recenter, dither or flip before the next light. A queued
    /// flip waits for the configured time even if a light would still fit.
    #[tool(annotations(destructive_hint = true))]
    async fn queue_run_action(
        &self,
        Parameters(args): Parameters<ActionArgs>,
        context: RequestContext<RoleServer>,
    ) -> Answer {
        let path = format!("/exposures/{}/action", api::encode(&args.camera.0));
        self.post(&context, &path, Some(json_of(&args.action)))
            .await
    }

    /// Withdraw a queued operation before it starts.
    #[tool(annotations(destructive_hint = false))]
    async fn remove_run_action(
        &self,
        Parameters(args): Parameters<CameraArgs>,
        context: RequestContext<RoleServer>,
    ) -> Answer {
        let path = format!("/exposures/{}/action", api::encode(&args.camera.0));
        either(self.call(&context, Method::DELETE, path, None).await)
    }

    /// Focus once before the next light of an exposure run, after selecting
    /// its filter. A paused run waits for resume.
    #[tool(annotations(destructive_hint = false))]
    async fn queue_autofocus(
        &self,
        Parameters(request): Parameters<AutofocusRequest>,
        context: RequestContext<RoleServer>,
    ) -> Answer {
        let path = format!("/exposures/{}/focus", api::encode(&request.camera.0));
        self.post(&context, &path, Some(json_of(&request))).await
    }

    /// Remove a queued autofocus sweep before it starts. Use cancel_autofocus
    /// for a sweep already under way.
    #[tool(annotations(destructive_hint = false))]
    async fn remove_queued_autofocus(
        &self,
        Parameters(args): Parameters<CameraArgs>,
        context: RequestContext<RoleServer>,
    ) -> Answer {
        let path = format!("/exposures/{}/focus", api::encode(&args.camera.0));
        either(self.call(&context, Method::DELETE, path, None).await)
    }

    /// Pauses a run after the frame under way.
    #[tool(annotations(destructive_hint = false))]
    async fn pause_exposure_run(
        &self,
        Parameters(args): Parameters<CameraArgs>,
        context: RequestContext<RoleServer>,
    ) -> Answer {
        self.run(&context, &args.camera, "pause").await
    }

    /// Goes on with a paused run, or tries a failed frame again now.
    #[tool(annotations(destructive_hint = false))]
    async fn resume_exposure_run(
        &self,
        Parameters(args): Parameters<CameraArgs>,
        context: RequestContext<RoleServer>,
    ) -> Answer {
        self.run(&context, &args.camera, "resume").await
    }

    /// From pause, run queued work and save one sequence frame.
    /// Returns to pause unless the run ends.
    #[tool(annotations(destructive_hint = false))]
    async fn step_exposure_run(
        &self,
        Parameters(args): Parameters<CameraArgs>,
        context: RequestContext<RoleServer>,
    ) -> Answer {
        self.run(&context, &args.camera, "step").await
    }

    /// Ends a run for good, after the frame under way.
    #[tool(annotations(destructive_hint = true))]
    async fn end_exposure_run(
        &self,
        Parameters(args): Parameters<CameraArgs>,
        context: RequestContext<RoleServer>,
    ) -> Answer {
        self.run(&context, &args.camera, "end").await
    }

    /// Stops mounts, focusers, rotators, panels and exposures. The
    /// frames under way are lost, and exposure runs pause.
    #[tool(annotations(destructive_hint = true, idempotent_hint = true))]
    async fn stop_all(&self, context: RequestContext<RoleServer>) -> Answer {
        self.post(&context, "/stop", None).await
    }

    /// Whether the rig is paired with a PSF Guard, and the plan it has from
    /// there: each target's frames, how many are accepted, what was left out
    /// and why, or why there is no plan. `run` is the plan being carried
    /// out, and `uploads` its frames on their way to PSF Guard.
    #[tool(annotations(read_only_hint = true))]
    async fn get_plan(&self, context: RequestContext<RoleServer>) -> Answer {
        self.get(&context, "/director").await
    }

    /// Asks PSF Guard for the plan now. The rig does so by itself every
    /// minute.
    #[tool(annotations(destructive_hint = false, idempotent_hint = true))]
    async fn refresh_plan(&self, context: RequestContext<RoleServer>) -> Answer {
        self.post(&context, "/director/refresh", None).await
    }

    /// Change future starts at dusk on a monitored rig. Enable and resume may
    /// cause unattended motion and require Configure. For suspend, resume and
    /// cancel, pass the current nightly id from get_plan. Does not stop a run.
    #[tool(annotations(destructive_hint = true, idempotent_hint = false))]
    async fn schedule_nights(
        &self,
        Parameters(command): Parameters<capture_types::NightlyCommand>,
        context: RequestContext<RoleServer>,
    ) -> Answer {
        self.post(&context, "/director/nightly", Some(json_of(&command)))
            .await
    }

    /// Carries PSF Guard's plan out for the night under way, or for the next
    /// one: centres, guides, dithers and exposes as the plan asks, tells PSF
    /// Guard of each frame and sends it. Returns at once. `run` in get_plan
    /// says what it does. The mount moves and, at dawn, parks. It waits while
    /// get_safety is not safe. If nothing watches the weather and the roof,
    /// someone has to: ask the user whether they stay with the rig tonight,
    /// and set `attended` only if they said so.
    #[tool(annotations(destructive_hint = true))]
    async fn start_plan(
        &self,
        Parameters(how): Parameters<PlanStart>,
        context: RequestContext<RoleServer>,
    ) -> Answer {
        let body = Some(json_of(&how));
        self.post(&context, "/director/start", body).await
    }

    /// What watches the weather and the roof, what each source says, and
    /// whether it is safe. `blocked` says why the mount may not move.
    #[tool(annotations(read_only_hint = true))]
    async fn get_safety(&self, context: RequestContext<RoleServer>) -> Answer {
        self.get(&context, "/safety").await
    }

    /// Stops everything, parks the mount, and closes every roof that may be
    /// closed. Returns at once; get_safety says how far it is, and what does
    /// not work. A plan waits then until someone opens the roof, which no
    /// tool can. stop_all stops it.
    #[tool(annotations(destructive_hint = true, idempotent_hint = true))]
    async fn close_roof(&self, context: RequestContext<RoleServer>) -> Answer {
        self.post(&context, "/safety/close", None).await
    }

    /// Ends the night: ends the plan and every exposure run, parks the
    /// mount, closes the roof if it may be closed, and ends the cameras'
    /// cooling. Returns at once, as close_roof does.
    #[tool(annotations(destructive_hint = true, idempotent_hint = true))]
    async fn shut_down(&self, context: RequestContext<RoleServer>) -> Answer {
        self.post(&context, "/safety/shutdown", None).await
    }

    /// Has a safety source count as unsafe until the rig has done all that
    /// it asks for, to see that it works. That is real: the work under way
    /// is lost, the mount parks and the roof closes. Ask the user first.
    #[tool(annotations(destructive_hint = true))]
    async fn drill_safety(
        &self,
        Parameters(wanted): Parameters<SafetyDrill>,
        context: RequestContext<RoleServer>,
    ) -> Answer {
        let body = Some(json_of(&wanted));
        self.post(&context, "/safety/drill", body).await
    }

    /// The safety sources as they are set up. Needs the configure role.
    #[tool(annotations(read_only_hint = true))]
    async fn get_safety_settings(&self, context: RequestContext<RoleServer>) -> Answer {
        self.get(&context, "/safety/settings").await
    }

    /// Changes what watches the rig. These are all the settings, not a
    /// change to them: start from the ones in get_safety_settings, or a
    /// source you leave out is gone. Ask the user first, since this is what
    /// protects the equipment. Try a new source with test_safety_source
    /// before. Needs the configure role.
    #[tool(annotations(destructive_hint = true, idempotent_hint = true))]
    async fn set_safety_settings(
        &self,
        Parameters(settings): Parameters<SafetySettings>,
        context: RequestContext<RoleServer>,
    ) -> Answer {
        let path = "/safety/settings".into();
        let body = Some(json_of(&settings));
        either(self.call(&context, Method::PUT, path, body).await)
    }

    /// Asks a safety source once, whether or not it is set up. What it says
    /// counts for nothing. Needs the configure role.
    #[tool(annotations(destructive_hint = false, idempotent_hint = true))]
    async fn test_safety_source(
        &self,
        Parameters(source): Parameters<SafetySource>,
        context: RequestContext<RoleServer>,
    ) -> Answer {
        let body = Some(json_of(&source));
        self.post(&context, "/safety/test", body).await
    }

    /// Finish the active light and hold the plan for manual equipment work.
    /// Wait for paused before intervening. Safety and dawn stay active.
    #[tool(annotations(destructive_hint = false))]
    async fn pause_plan(&self, context: RequestContext<RoleServer>) -> Answer {
        self.post(&context, "/director/pause", None).await
    }

    /// Recheck equipment, safety, remaining night and plan before continuing.
    #[tool(annotations(destructive_hint = true))]
    async fn resume_plan(&self, context: RequestContext<RoleServer>) -> Answer {
        self.post(&context, "/director/resume", None).await
    }

    /// Queue a plan action. For flip or skip_target pass the target_id
    /// returned as run.target.id. A skip affects only the next decision.
    #[tool(annotations(destructive_hint = true))]
    async fn queue_plan_action(
        &self,
        Parameters(change): Parameters<capture_types::PlanChange>,
        context: RequestContext<RoleServer>,
    ) -> Answer {
        self.post(&context, "/director/action", Some(json_of(&change)))
            .await
    }

    /// Withdraw a plan action before it starts.
    #[tool(annotations(destructive_hint = false))]
    async fn remove_plan_action(&self, context: RequestContext<RoleServer>) -> Answer {
        either(
            self.call(&context, Method::DELETE, "/director/action".into(), None)
                .await,
        )
    }

    /// Focus once before the next managed light, on its filter.
    #[tool(annotations(destructive_hint = false))]
    async fn queue_plan_focus(
        &self,
        Parameters(request): Parameters<AutofocusRequest>,
        context: RequestContext<RoleServer>,
    ) -> Answer {
        self.post(&context, "/director/focus", Some(json_of(&request)))
            .await
    }

    /// Withdraw a pending plan autofocus.
    #[tool(annotations(destructive_hint = false))]
    async fn remove_plan_focus(&self, context: RequestContext<RoleServer>) -> Answer {
        either(
            self.call(&context, Method::DELETE, "/director/focus".into(), None)
                .await,
        )
    }

    /// Stops carrying the plan out, once the frame under way is done. The
    /// mount stays where it is, and may go on tracking. stop_all is the one
    /// for an emergency.
    #[tool(annotations(destructive_hint = false))]
    async fn stop_plan(&self, context: RequestContext<RoleServer>) -> Answer {
        self.post(&context, "/director/stop", None).await
    }

    /// Pairs the rig with a PSF Guard, whose plans it then gets. The user
    /// makes the code there, in the rig's setup under Plugins. It works
    /// once, for an hour. Takes the place of another pairing. Needs the
    /// configure role.
    #[tool(annotations(destructive_hint = true))]
    async fn pair_psf_guard(
        &self,
        Parameters(pairing): Parameters<DirectorPairing>,
        context: RequestContext<RoleServer>,
    ) -> Answer {
        let body = Some(json_of(&pairing));
        self.post(&context, "/director/pair", body).await
    }

    /// Has the rig forget its PSF Guard. It takes a new code to pair it
    /// again. Needs the configure role.
    #[tool(annotations(destructive_hint = true))]
    async fn unpair_psf_guard(&self, context: RequestContext<RoleServer>) -> Answer {
        self.post(&context, "/director/unpair", None).await
    }

    /// Limit Guard uploads in KiB/s, including the current file. Set zero
    /// for unlimited. Saves the setting on the rig. Requires configure access.
    #[tool(annotations(destructive_hint = false, idempotent_hint = true))]
    async fn set_upload_limit(
        &self,
        Parameters(limit): Parameters<capture_types::UploadLimit>,
        context: RequestContext<RoleServer>,
    ) -> Answer {
        either(
            self.call(
                &context,
                Method::PUT,
                "/director/upload-limit".into(),
                Some(json_of(&limit)),
            )
            .await,
        )
    }

    /// Sets what plans need to know of the rig. These are all the settings,
    /// not a change to them: start from the ones in get_plan. Needs the
    /// configure role.
    #[tool(annotations(destructive_hint = false, idempotent_hint = true))]
    async fn set_plan_settings(
        &self,
        Parameters(settings): Parameters<DirectorSettings>,
        context: RequestContext<RoleServer>,
    ) -> Answer {
        let path = "/director/settings".into();
        let body = Some(json_of(&settings));
        either(self.call(&context, Method::PUT, path, body).await)
    }

    /// Which equipment the rig is set up with, whether that can be changed
    /// here, and what is wrong with it. Needs the configure role.
    #[tool(annotations(read_only_hint = true))]
    async fn get_setup(&self, context: RequestContext<RoleServer>) -> Answer {
        self.get(&context, "/setup").await
    }

    /// Local named equipment and optical setups. Compare with get_setup before switching.
    #[tool(annotations(read_only_hint = true))]
    async fn list_setups(&self, context: RequestContext<RoleServer>) -> Answer {
        self.get(&context, "/setup/profiles").await
    }

    /// Create, update or remove a named setup without affecting the connected devices.
    #[tool(annotations(destructive_hint = true, idempotent_hint = false))]
    async fn edit_setup(
        &self,
        Parameters(edit): Parameters<capture_types::ProfileEdit>,
        context: RequestContext<RoleServer>,
    ) -> Answer {
        either(
            self.call(
                &context,
                Method::PUT,
                "/setup/profiles".into(),
                Some(json_of(&edit)),
            )
            .await,
        )
    }

    /// Connect a saved setup after comparing its settings with get_setup. Requires idle equipment.
    #[tool(annotations(destructive_hint = true, idempotent_hint = false))]
    async fn switch_setup(
        &self,
        Parameters(choice): Parameters<capture_types::ProfileSwitch>,
        context: RequestContext<RoleServer>,
    ) -> Answer {
        either(
            self.call(
                &context,
                Method::POST,
                "/setup/switch".into(),
                Some(json_of(&choice)),
            )
            .await,
        )
    }

    /// Changes which equipment the rig has. This is the whole setup, not a
    /// change to it: start from the one in get_setup, or what you leave out
    /// is gone. Refused while a device is in use. The daemon answers, lets
    /// go of every device and connects the new ones, so the next calls may
    /// fail for some seconds. Cooled cameras warm a little.
    #[tool(annotations(destructive_hint = true, idempotent_hint = true))]
    async fn change_setup(
        &self,
        Parameters(setup): Parameters<Setup>,
        context: RequestContext<RoleServer>,
    ) -> Answer {
        let body = Some(json_of(&setup));
        either(
            self.call(&context, Method::PUT, "/setup".into(), body)
                .await,
        )
    }

    /// Open a disconnected ASCOM driver's configuration dialog on the rig's
    /// Windows desktop. Someone at the rig must dismiss the dialog.
    #[tool(annotations(destructive_hint = true, idempotent_hint = false))]
    async fn driver_dialog(
        &self,
        Parameters(args): Parameters<capture_types::DriverDialog>,
        context: RequestContext<RoleServer>,
    ) -> Answer {
        self.post(&context, "/setup/dialog", Some(json_of(&args)))
            .await
    }

    /// Lists installed ASCOM drivers or INDI and Alpaca drivers on a server.
    /// An empty Alpaca address broadcasts on the local subnet.
    #[tool(annotations(destructive_hint = false))]
    async fn discover_drivers(
        &self,
        Parameters(args): Parameters<DiscoveryArgs>,
        context: RequestContext<RoleServer>,
    ) -> Answer {
        self.post(&context, "/setup/discover", Some(json_of(&args.request)))
            .await
    }

    /// Looks for cameras, focusers, filter wheels and serial ports on the
    /// daemon's computer, to put in the setup. Takes up to a minute, for
    /// which the rig's own cameras, focuser and wheel are let go. Refused
    /// while one is in use.
    #[tool(annotations(destructive_hint = false))]
    async fn find_equipment(&self, context: RequestContext<RoleServer>) -> Answer {
        self.post(&context, "/setup/search", None).await
    }
}

#[tool_handler]
impl ServerHandler for Mcp {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("psf-capture", self.state.version))
            .with_instructions(INSTRUCTIONS)
    }
}

impl Crop {
    fn inside(self) -> bool {
        let inside = |from: f64, long: f64| {
            (0.0..1.0).contains(&from) && long > 0.0 && from + long <= 1.0 + 1e-9
        };
        inside(self.x, self.width) && inside(self.y, self.height)
    }

    fn pixels(self, width: u32, height: u32) -> (u32, u32, u32, u32) {
        let (w, h) = (f64::from(width), f64::from(height));
        let (x, y) = ((self.x * w) as u32, (self.y * h) as u32);
        (
            x,
            y,
            ((self.width * w) as u32).max(1).min(width - x),
            ((self.height * h) as u32).max(1).min(height - y),
        )
    }
}

/// Resize an overview or native region for the client.
fn picture(jpeg: &[u8], crop: Option<Crop>, size: u32) -> Result<Vec<u8>, String> {
    let mut picture = image::load_from_memory(jpeg).map_err(|e| e.to_string())?;
    if let Some(part) = crop {
        if !part.inside() {
            return Err("A crop must lie within the frame".into());
        }
        let (x, y, width, height) = part.pixels(picture.width(), picture.height());
        picture = picture.crop_imm(x, y, width, height);
    }
    if picture.width().max(picture.height()) > size {
        picture = picture.resize(size, size, FilterType::Triangle);
    }
    let mut out = Cursor::new(Vec::new());
    picture
        .write_to(&mut out, image::ImageFormat::Jpeg)
        .map_err(|e| e.to_string())?;
    Ok(out.into_inner())
}
