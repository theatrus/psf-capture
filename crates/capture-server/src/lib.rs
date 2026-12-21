//! PSF Capture's HTTP API, under `/api/v1`.
//!
//! Every response comes in PSF Guard's envelope:
//! `{"success": bool, "data": ..., "error": "...", "code": "..."}`. A
//! device call that did not succeed names its kind in `code` (`rejected`,
//! `failed`, `aborted`, `lost` or `uncertain`), with an HTTP status for each.
//!
//! | Route | |
//! |---|---|
//! | `GET /api/v1/health` | Version, uptime and device count |
//! | `GET /api/v1/devices` | Every device with its last state |
//! | `GET /api/v1/devices/{id}` | One device |
//! | `POST /api/v1/devices/{id}/commands` | Run a command; returns the device after it |
//! | `GET /api/v1/devices/{id}/frames/{run}-{sequence}` | A camera's newest frame, as a stretched JPEG |
//! | `POST /api/v1/stop` | Abort what every mount, focuser and camera is doing |
//! | `GET /api/v1/journal?before=&limit=` | Journal entries, newest first |
//! | `GET /api/v1/events` | The event stream (Server-Sent Events) |
//! | `GET /` | The console |
//!
//! The event stream sends a snapshot of every device, then each change.
//! Each event's ID is the rig's version; a client that reconnects with
//! `Last-Event-ID` is sent what it missed, or a fresh snapshot if it fell
//! too far behind.
//!
//! The same IDs name frames. `run` is the part of an event's ID before the
//! dash, and `sequence` comes from the camera's `last_frame`. A frame never
//! changes, so browsers may keep it.
//!
//! A command that a browser sends for another site's page is refused, so a
//! page open elsewhere cannot move the rig.
//!
//! There are no accounts yet, so the daemon serves loopback only; see the
//! `psf-capture` executable.

use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, Query, Request, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use capture_device::{DeviceError, Rig};
use capture_types::{
    DeviceClass, DeviceCommand, DeviceId, DeviceSummary, EventKind, Health, JournalEntry, RigEvent,
};
use futures_util::stream::{self, Stream, StreamExt};
use serde::{Deserialize, Serialize};
use std::convert::Infallible;
use std::future::Future;
use std::sync::Arc;
use tokio::sync::watch;
use tokio_stream::wrappers::BroadcastStream;
use tokio_stream::wrappers::errors::BroadcastStreamRecvError;

mod console;
mod preview;

/// The most journal entries one request returns.
pub const JOURNAL_PAGE_MAX: usize = 1000;

#[derive(Clone)]
pub struct AppState {
    pub rig: Arc<Rig>,
    pub version: &'static str,
    /// Turns true when the daemon stops, which ends every event stream so
    /// the server can finish.
    stopping: Arc<watch::Sender<bool>>,
}

impl AppState {
    pub fn new(rig: Arc<Rig>, version: &'static str) -> Self {
        Self {
            rig,
            version,
            stopping: Arc::new(watch::channel(false).0),
        }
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
    Internal(String),
    Device(DeviceError),
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let (status, code, message) = match self {
            Self::NotFound(m) => (StatusCode::NOT_FOUND, "not_found", m),
            Self::BadRequest(m) => (StatusCode::BAD_REQUEST, "bad_request", m),
            Self::Forbidden(m) => (StatusCode::FORBIDDEN, "forbidden", m),
            Self::Internal(m) => (StatusCode::INTERNAL_SERVER_ERROR, "internal", m),
            Self::Device(e) => {
                let status = match e {
                    DeviceError::Rejected(_) | DeviceError::Aborted(_) => StatusCode::CONFLICT,
                    DeviceError::Failed(_) => StatusCode::BAD_GATEWAY,
                    DeviceError::Lost(_) => StatusCode::SERVICE_UNAVAILABLE,
                    DeviceError::Uncertain(_) => StatusCode::GATEWAY_TIMEOUT,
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

pub fn router(state: AppState) -> Router {
    let api = Router::new()
        .route("/health", get(health))
        .route("/devices", get(devices))
        .route("/devices/{id}", get(device))
        .route("/devices/{id}/commands", post(command))
        .route("/devices/{id}/frames/{frame}", get(frame))
        .route("/stop", post(stop))
        .route("/journal", get(journal))
        .route("/events", get(events))
        .fallback(|| async { ApiError::NotFound("No such route".into()) });
    Router::new()
        .nest("/api/v1", api)
        .fallback(get(console::asset))
        .layer(middleware::from_fn(own_site_only))
        .with_state(state)
}

/// Refuses a command that a browser says comes from another site's page.
/// Loopback is no protection there: the browser is on this computer. A
/// page cannot forge the header, and a client that is not a browser does
/// not send it.
async fn own_site_only(request: Request, next: Next) -> Response {
    let from = request.headers().get("sec-fetch-site");
    if !request.method().is_safe() && from.is_some_and(|v| v != "same-origin" && v != "none") {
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

fn snapshot(rig: &Rig, version: u64) -> RigEvent {
    RigEvent {
        version,
        kind: EventKind::Snapshot {
            devices: rig.summaries(),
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
    let first = match sub.replay {
        Some(missed) => missed,
        None => vec![snapshot(&s.rig, sub.version)],
    };
    let rig = s.rig.clone();
    let ids = s.rig.clone();
    let live = BroadcastStream::new(sub.receiver).map(move |item| match item {
        Ok(event) => event,
        // too slow: start the client again from the state as it stands
        Err(BroadcastStreamRecvError::Lagged(_)) => snapshot(&rig, rig.bus().version()),
    });
    let mut stopping = s.stopping.subscribe();
    let stop = async move {
        let _ = stopping.wait_for(|stop| *stop).await;
    };
    let stream = stream::iter(first)
        .chain(live)
        .take_until(stop)
        .map(move |event| Ok(to_sse(&ids, &event)));
    Sse::new(stream).keep_alive(KeepAlive::default())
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
    body: Result<Json<DeviceCommand>, JsonRejection>,
) -> ApiResult<DeviceSummary> {
    let device = find(&s, &id)?;
    let Json(command) = body.map_err(|e| ApiError::BadRequest(e.body_text()))?;
    tracing::info!(device = %id, ?command, "command");
    device.command(command).await.map_err(ApiError::Device)?;
    Ok(ok(device.summary()))
}

/// A preview of a camera's newest frame. The run in the name keeps a
/// browser from showing a frame it kept from before a restart.
async fn frame(
    State(s): State<AppState>,
    Path((id, name)): Path<(String, String)>,
) -> Result<Response, ApiError> {
    let device = find(&s, &id)?;
    let frame = device
        .frame()
        .filter(|f| s.rig.bus().version_in(&name) == Some(f.summary.sequence))
        .ok_or_else(|| {
            ApiError::NotFound(format!("{id} no longer has frame {name}, or never did"))
        })?;
    let jpeg = tokio::task::spawn_blocking(move || preview::jpeg(&frame))
        .await
        .map_err(|e| ApiError::Internal(e.to_string()))?
        .map_err(|e| ApiError::Internal(format!("The preview could not be made: {e}")))?;
    Ok((
        [
            (header::CONTENT_TYPE, "image/jpeg"),
            (
                header::CACHE_CONTROL,
                "private, max-age=31536000, immutable",
            ),
        ],
        jpeg,
    )
        .into_response())
}

/// Stops every mount and focuser and ends every exposure, all at once.
/// Succeeds only if every one of those devices confirmed it; the error
/// names the ones that did not. A filter wheel is left to reach its slot,
/// since it cannot stop between two.
async fn stop(State(s): State<AppState>) -> ApiResult<Vec<DeviceId>> {
    tracing::info!("stop");
    let stoppable = s.rig.devices().iter().filter(|d| {
        matches!(
            d.info().class,
            DeviceClass::Mount | DeviceClass::Focuser | DeviceClass::Camera
        )
    });
    let results = futures_util::future::join_all(
        stoppable.map(async |d| (d, d.command(DeviceCommand::Abort {}).await)),
    )
    .await;
    let failures: Vec<String> = results
        .iter()
        .filter_map(|(d, result)| {
            let error = result.as_ref().err()?;
            Some(format!("{} may not have stopped: {error}", d.info().name))
        })
        .collect();
    if !failures.is_empty() {
        return Err(ApiError::Device(DeviceError::Uncertain(
            failures.join(". "),
        )));
    }
    Ok(ok(results.iter().map(|(d, _)| d.id().clone()).collect()))
}

/// Serves the API until `shutdown` completes.
pub async fn serve(
    listener: tokio::net::TcpListener,
    state: AppState,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> std::io::Result<()> {
    let stopping = state.stopping.clone();
    axum::serve(listener, router(state))
        .with_graceful_shutdown(async move {
            shutdown.await;
            // end the event streams, or the server would wait on them
            stopping.send_replace(true);
        })
        .await
}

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
        (router(AppState::new(rig.clone(), "test")), rig)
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
            Some(json!({"command": "expose", "seconds": 1.0})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{v}");
        let frame = &v["data"]["state"]["last_frame"];
        assert_eq!(frame["sequence"], 1);
        assert!(!frame["stars"].as_array().unwrap().is_empty());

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
            Some(json!({"command": "expose", "seconds": 1.0})),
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
            Some(json!({"command": "expose", "seconds": 1.0})),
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

        // an ID from another run gets a snapshot
        let other_run = format!("{:x}-{snapshot_version}", rig.bus().run() + 1);
        let fresh = read_events(open_stream(&app, Some(&other_run)).await, 1).await;
        assert_eq!(fresh[0].1["type"], "snapshot");
        rig.shutdown(std::time::Duration::from_secs(1));
    }

    #[tokio::test]
    async fn stopping_ends_the_event_streams() {
        let (_, rig) = app();
        let state = AppState::new(rig.clone(), "test");
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        let server = tokio::spawn(serve(listener, state, async {
            let _ = stopped.await;
        }));
        // hold a stream open, as a console would
        let mut socket = tokio::net::TcpStream::connect(address).await.unwrap();
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        socket
            .write_all(b"GET /api/v1/events HTTP/1.1\r\nHost: x\r\n\r\n")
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
    async fn a_camera_serves_its_newest_frame_only() {
        let (app, rig) = app();
        let uri = |name: String| format!("/api/v1/devices/guide/frames/{name}");
        let commands = "/api/v1/devices/guide/commands";
        let expose = json!({"command": "expose", "seconds": 1.0});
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

        // the same sequence from another run of the daemon is another frame
        let (status, v) = call(&app, "GET", &uri("abc-1".into()), None).await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert_eq!(v["code"], "not_found");

        call(&app, "POST", commands, Some(expose)).await;
        assert_eq!(get(&app, &first).await.status(), StatusCode::NOT_FOUND);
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
            let rig = Arc::new(rig);
            let app = router(AppState::new(rig.clone(), "test"));
            let (status, v) = call(&app, "POST", "/api/v1/stop", None).await;
            if lost {
                assert_eq!(status, StatusCode::GATEWAY_TIMEOUT, "{v}");
                assert_eq!(v["code"], "uncertain");
                assert_eq!(v["error"], "Test focuser may not have stopped: unplugged");
            } else {
                assert_eq!(status, StatusCode::OK, "{v}");
                assert_eq!(v["data"], json!(["camera", "first", "second"]));
            }
            // the journal holds a stop for each, whatever the other did
            let stops = rig.journal().recent(None, 100).unwrap();
            let stops = stops.iter().filter(|e| {
                matches!(
                    &e.record,
                    capture_types::JournalRecord::CommandIssued {
                        command: DeviceCommand::Abort {}
                    }
                )
            });
            assert_eq!(stops.count(), 3);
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
        let app = router(AppState::new(rig.clone(), "test"));
        let expose = json!({"command": "expose", "seconds": 60.0});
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
