//! PSF Capture's HTTP API, under `/api/v1`.
//!
//! Every response comes in PSF Guard's envelope:
//! `{"success": bool, "data": ..., "error": "...", "code": "..."}`. A
//! device call that did not succeed names its kind in `code` (`rejected`,
//! `failed`, `lost` or `uncertain`), with an HTTP status for each.
//!
//! | Route | |
//! |---|---|
//! | `GET /api/v1/health` | Version, uptime and device count |
//! | `GET /api/v1/devices` | Every device with its last state |
//! | `GET /api/v1/devices/{id}` | One device |
//! | `POST /api/v1/devices/{id}/commands` | Run a command; returns the device after it |
//!
//! There are no accounts yet, so the daemon serves loopback only; see the
//! `psf-capture` executable.

use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use capture_device::{DeviceError, Rig};
use capture_types::{DeviceCommand, DeviceSummary, Health};
use serde::Serialize;
use std::future::Future;
use std::sync::Arc;

#[derive(Clone)]
pub struct AppState {
    pub rig: Arc<Rig>,
    pub version: &'static str,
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
    Device(DeviceError),
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let (status, code, message) = match self {
            Self::NotFound(m) => (StatusCode::NOT_FOUND, "not_found", m),
            Self::BadRequest(m) => (StatusCode::BAD_REQUEST, "bad_request", m),
            Self::Device(e) => {
                let status = match e {
                    DeviceError::Rejected(_) => StatusCode::CONFLICT,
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
        .fallback(|| async { ApiError::NotFound("No such route".into()) });
    Router::new().nest("/api/v1", api).with_state(state)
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

/// Serves the API until `shutdown` completes.
pub async fn serve(
    listener: tokio::net::TcpListener,
    state: AppState,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> std::io::Result<()> {
    axum::serve(listener, router(state))
        .with_graceful_shutdown(shutdown)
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
        let mut rig = Rig::new();
        rig.add(
            DeviceId::new("guide"),
            Box::new(capture_driver_sim::SimCamera::new(320, 240)),
            OwnerConfig::default(),
        )
        .unwrap();
        let rig = Arc::new(rig);
        let state = AppState {
            rig: rig.clone(),
            version: "test",
        };
        (router(state), rig)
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
}
