//! A PSF Guard that plans one target, for tests. It takes one pairing code,
//! and holds each call to what the real one asks for.

use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};
use uuid::Uuid;

pub struct Guard {
    pub address: String,
    pub code: String,
    pub said: Arc<Mutex<Said>>,
}

/// What it was told, and what it is to answer.
pub struct Said {
    instance: Uuid,
    catalog: Uuid,
    rig: Uuid,
    token: String,
    code: Option<String>,
    profile: Option<String>,
    pub reports: Vec<Value>,
    pub statuses: Vec<Value>,
    /// Whether another client's equipment is what it plans for.
    pub anothers: bool,
    /// How often the plan was sent whole.
    pub sent: u32,
    pub revision: u32,
    /// Why there is no plan.
    pub nothing: Option<String>,
    /// Answers nothing sensible.
    pub down: bool,
}

type Shared = State<Arc<Mutex<Said>>>;

fn lock(said: &Mutex<Said>) -> MutexGuard<'_, Said> {
    said.lock().unwrap_or_else(|p| p.into_inner())
}

fn ok(data: Value) -> Response {
    Json(json!({ "success": true, "data": data, "error": null, "status": null })).into_response()
}

fn no(status: StatusCode, why: &str) -> Response {
    let body = json!({ "success": false, "data": null, "error": why, "status": null });
    (status, Json(body)).into_response()
}

pub fn now_ms() -> u64 {
    capture_device::frame::now_ms()
}

impl Guard {
    pub async fn start() -> Self {
        let code = format!("psfdpt_{}", "5e".repeat(32));
        let said = Arc::new(Mutex::new(Said {
            instance: Uuid::new_v4(),
            catalog: Uuid::new_v4(),
            rig: Uuid::new_v4(),
            token: format!("psfdrc_{}", "7c".repeat(32)),
            code: Some(code.clone()),
            profile: None,
            reports: Vec::new(),
            statuses: Vec::new(),
            anothers: false,
            sent: 0,
            revision: 1,
            nothing: None,
            down: false,
        }));
        let rig = Router::new()
            .route("/equipment-reports", post(report))
            .route("/status", post(status))
            .route("/program", get(program));
        let api = Router::new()
            .route("/pair", post(pair))
            .nest("/rigs/{rig}", rig)
            .with_state(said.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let app = Router::new().nest("/api/director/v1", api);
        tokio::spawn(async move { axum::serve(listener, app).await });
        Self {
            address,
            code,
            said,
        }
    }

    pub fn said(&self) -> MutexGuard<'_, Said> {
        lock(&self.said)
    }
}

impl Said {
    /// Refuses whoever is not the paired rig.
    fn check(&self, headers: &HeaderMap, rig: &str, names: &Value) -> Result<(), Response> {
        let header = |name: &str| headers.get(name).and_then(|v| v.to_str().ok());
        let bearer = format!("Bearer {}", self.token);
        if header("authorization") != Some(bearer.as_str())
            || header("x-psf-director-profile") != self.profile.as_deref()
            || rig != self.rig.to_string()
        {
            return Err(no(StatusCode::UNAUTHORIZED, "Invalid Director client"));
        }
        if self.down {
            return Err(no(StatusCode::SERVICE_UNAVAILABLE, "Director is busy."));
        }
        let same = names["coordinator_instance_id"] == json!(self.instance)
            && names["catalog_id"] == json!(self.catalog);
        match same {
            true => Ok(()),
            false => Err(no(StatusCode::FORBIDDEN, "Identities do not match")),
        }
    }
}

async fn pair(State(said): Shared, headers: HeaderMap, Json(asked): Json<Value>) -> Response {
    let mut said = lock(&said);
    assert!(!headers.contains_key("authorization"));
    assert_eq!(asked["protocol_version"], 1);
    if said.code.is_none() || asked["pairing_token"].as_str() != said.code.as_deref() {
        return no(StatusCode::UNAUTHORIZED, "Invalid Director client");
    }
    said.code = None;
    let profile = asked["profile_id"].as_str().unwrap().to_owned();
    said.profile = Some(profile.clone());
    ok(json!({
        "protocol_version": 1,
        "coordinator_instance_id": said.instance,
        "catalog_id": said.catalog,
        "rig_id": said.rig,
        "profile_id": profile,
        "client_id": Uuid::new_v4(),
        "token": said.token,
        "scopes": ["program:read"],
    }))
}

async fn report(
    State(said): Shared,
    Path(rig): Path<String>,
    headers: HeaderMap,
    Json(report): Json<Value>,
) -> Response {
    let mut said = lock(&said);
    if let Err(refused) = said.check(&headers, &rig, &report) {
        return refused;
    }
    assert_eq!(report["configuration"]["rig_id"], json!(said.rig));
    assert!(now_ms().abs_diff(report["observed_at_ms"].as_u64().unwrap()) < 60_000);
    let id = report["report_id"].clone();
    said.reports.push(report);
    let taken = (!said.anothers).then_some(said.reports.len());
    ok(json!({ "report_id": id, "accepted_revision": taken, "received_at_ms": now_ms() }))
}

async fn status(
    State(said): Shared,
    Path(rig): Path<String>,
    headers: HeaderMap,
    Json(status): Json<Value>,
) -> Response {
    let mut said = lock(&said);
    if let Err(refused) = said.check(&headers, &rig, &status) {
        return refused;
    }
    assert!(status["session_id"].is_string());
    said.statuses.push(status["status"].clone());
    ok(json!({ "accepted": true, "program_changed": false }))
}

async fn program(
    State(said): Shared,
    Path(rig): Path<String>,
    Query(names): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> Response {
    let mut said = lock(&said);
    if let Err(refused) = said.check(&headers, &rig, &json!(names)) {
        return refused;
    }
    if let Some(why) = &said.nothing {
        return no(StatusCode::UNPROCESSABLE_ENTITY, why);
    }
    let Some(report) = said.reports.last().filter(|_| !said.anothers) else {
        let why = "This rig has not reported its equipment yet";
        return no(StatusCode::UNPROCESSABLE_ENTITY, why);
    };
    let tag = format!("\"{}\"", said.revision);
    if headers.get("if-none-match").and_then(|v| v.to_str().ok()) == Some(&tag) {
        return StatusCode::NOT_MODIFIED.into_response();
    }
    let answer = json!({
        "coordinator_instance_id": said.instance,
        "catalog_id": said.catalog,
        "rig_id": said.rig,
        "revision": said.revision.to_string(),
        "issued_at_ms": now_ms(),
        "program": plan(&report["configuration"]),
        "links": [
            { "goal_id": "first", "project_id": Uuid::new_v4(), "project_name": "Winter" },
            { "goal_id": "second", "project_id": Uuid::new_v4(), "project_name": "Winter" },
        ],
        "rig": {
            "profile_revision": 1,
            "site": { "latitude_degrees": 40.0, "longitude_degrees": -3.0, "elevation_meters": 600.0 },
            "horizon": { "mode": "fixed_minimum" },
            "limits": {
                "minimum_altitude_degrees": 20.0,
                "maximum_altitude_degrees": 90.0,
                "meridian_exclusion": { "before_ms": 0, "after_ms": 0 },
            },
            "rotation": null,
        },
        "omitted": ["Winter: template 'Ha' has no filter"],
    });
    said.sent += 1;
    ([("etag", tag)], ok(answer)).into_response()
}

/// Two goals on two targets, for the equipment that was reported.
fn plan(configuration: &Value) -> Value {
    let now = now_ms();
    let end = now + 86_400_000;
    let goal = |id: &str, priority: u32| {
        json!({
            "id": id, "priority": priority, "requested": 10, "accepted": 2, "pending": 1,
            "attempts_remaining": 7, "exposure_ms": 120_000, "overhead_ms": 0,
            "eligible_windows": [{ "start_ms": now, "end_ms": end }], "transits": null,
        })
    };
    let target = |id: &str, ra: u32, dec: i32, angle: Option<u32>| {
        json!({
            "id": id, "name": id, "icrs_ra_mas": ra, "icrs_dec_mas": dec,
            "position_angle_mas": angle,
        })
    };
    json!({
        "schema_version": 3,
        "assignment": {
            "id": "assignment", "revision": 1, "rig_id": configuration["rig_id"],
            "configuration_id": configuration["id"], "valid_from_ms": now, "expires_at_ms": end,
            "goals": [goal("second", 10), goal("first", 90)],
        },
        "configuration": configuration,
        "targets": [
            target("M42", 301_500_000, -19_400_000, None),
            target("M45", 204_000_000, 86_400_000, Some(324_000_000)),
        ],
        "recipes": [{
            "id": "recipe", "exposure_ms": 120_000,
            "filter_id": configuration["filters"][1]["id"].as_str().unwrap_or("filter-only"),
            "binning": { "x": 1, "y": 1 }, "gain": null, "offset": null, "readout_mode": 0,
            "dither_override": null,
        }],
        "bindings": [
            { "goal_id": "first", "target_id": "M42", "recipe_id": "recipe" },
            { "goal_id": "second", "target_id": "M45", "recipe_id": "recipe" },
        ],
    })
}
