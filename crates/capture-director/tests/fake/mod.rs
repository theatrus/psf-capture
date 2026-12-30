//! A PSF Guard that plans a few targets, for tests. It takes one pairing
//! code, and holds each call to what the real one asks for.

// each test takes what it needs
#![allow(dead_code)]

use axum::extract::{DefaultBodyLimit, Multipart, Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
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
    pub readout: (u32, i16),
    pub cameras: std::collections::BTreeMap<&'static str, Value>,
    /// Why there is no plan.
    pub nothing: Option<String>,
    /// Answers nothing sensible.
    pub down: bool,
    pub defer: bool,
    /// Drop the reply after accepting a replacement or retiring the old grant.
    pub lose_handoff: Option<&'static str>,
    pub skew_ms: i64,
    pub moon: Option<&'static str>,
    pub goals: Vec<Goal>,
    /// Test programs may bind several goals to one object.
    pub shared_targets: bool,
    pub windows: std::collections::BTreeMap<&'static str, (u64, u64)>,
    /// Where the rig is, in degrees.
    pub latitude: f64,
    pub longitude: f64,
    /// Whether the rig may have work.
    pub allows: bool,
    /// The work the rig has: its id, and what it was given.
    pub work: Option<(String, Value)>,
    /// The ledger that work was started with.
    pub ledger: Option<String>,
    /// How each piece of work came back: `released` or `reconciled`.
    pub back: Vec<&'static str>,
    pub retired: Vec<(String, &'static str)>,
    /// Every event, and every operation, of every ledger.
    pub events: Vec<Value>,
    pub operations: Vec<Value>,
    /// Whether it takes frames.
    pub takes: bool,
    /// The names and the contents of those it has.
    pub images: Vec<(String, Vec<u8>)>,
    pub posts: Vec<String>,
    pub uploads_started: usize,
    pub lose_reply: bool,
    /// The answer to a frame, if it is not to be taken.
    pub refuses: Option<StatusCode>,
}

/// So many frames of a target, whose recipe takes `seconds` through the
/// filter in that place of the report.
#[derive(Clone)]
pub struct Goal {
    pub id: &'static str,
    pub target: &'static str,
    /// In degrees.
    pub place: (f64, f64),
    pub angle: Option<u32>,
    pub priority: u32,
    pub seconds: f64,
    pub filter: usize,
    pub requested: u32,
    pub accepted: u32,
    pub pending: u32,
}

/// Two goals on two targets.
fn goals() -> Vec<Goal> {
    let second = Goal {
        id: "second",
        target: "M45",
        place: (56.667, 24.0),
        angle: Some(90),
        priority: 10,
        seconds: 120.0,
        filter: 1,
        requested: 10,
        accepted: 2,
        pending: 1,
    };
    let first = Goal {
        id: "first",
        target: "M42",
        place: (83.75, -5.389),
        angle: None,
        priority: 90,
        ..second.clone()
    };
    vec![second, first]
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
            readout: (1, 0),
            cameras: Default::default(),
            nothing: None,
            down: false,
            defer: false,
            lose_handoff: None,
            skew_ms: 0,
            moon: None,
            goals: goals(),
            shared_targets: false,
            windows: Default::default(),
            latitude: 40.0,
            longitude: -3.0,
            allows: true,
            work: None,
            ledger: None,
            back: Vec::new(),
            retired: Vec::new(),
            events: Vec::new(),
            operations: Vec::new(),
            takes: true,
            images: Vec::new(),
            posts: Vec::new(),
            uploads_started: 0,
            lose_reply: false,
            refuses: None,
        }));
        let rig = Router::new()
            .route("/equipment-reports", post(report))
            .route("/status", post(status))
            .route("/program", get(program))
            .route("/workloads/request", post(request))
            .route("/allocation/start", post(start))
            .route("/workloads/release", post(release))
            .route("/workloads/{id}/reconcile", post(reconcile))
            .route("/checkin", post(checkin))
            .route("/operations", post(operations))
            .route("/uploads", get(uploads))
            .route("/images", post(image))
            .layer(DefaultBodyLimit::max(64 * 1024 * 1024));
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
    fn known(&self, headers: &HeaderMap, rig: &str) -> Result<(), Response> {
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
        Ok(())
    }

    fn check(&self, headers: &HeaderMap, rig: &str, names: &Value) -> Result<(), Response> {
        self.known(headers, rig)?;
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
    ok(
        json!({ "accepted": true, "program_changed": false, "received_at_ms":now_ms().saturating_add_signed(said.skew_ms) }),
    )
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
    let Some(report) = said.reports.last().filter(|_| !said.anothers).cloned() else {
        let why = "This rig has not reported its equipment yet";
        return no(StatusCode::UNPROCESSABLE_ENTITY, why);
    };
    let tag = format!("\"{}\"", said.revision);
    if headers.get("if-none-match").and_then(|v| v.to_str().ok()) == Some(&tag) {
        return StatusCode::NOT_MODIFIED.into_response();
    }
    let answer = said.issued(&report["configuration"], "assignment");
    said.sent += 1;
    ([("etag", tag)], ok(answer)).into_response()
}

impl Said {
    /// The plan for the equipment that was reported.
    fn issued(&self, configuration: &Value, id: &str) -> Value {
        let links = self.goals.iter().map(|goal| {
            json!({ "goal_id": goal.id, "project_id": Uuid::new_v4(), "project_name": "Winter" })
        });
        json!({
            "coordinator_instance_id": self.instance,
            "catalog_id": self.catalog,
            "rig_id": self.rig,
            "revision": self.revision.to_string(),
            "issued_at_ms": now_ms(),
            "program": self.plan(configuration, id),
            "links": links.collect::<Vec<_>>(),
            "rig": {
                "profile_revision": 1,
                "site": {
                    "latitude_degrees": self.latitude, "longitude_degrees": self.longitude,
                    "elevation_meters": 600.0,
                },
                "horizon": { "mode": "fixed_minimum" },
                "limits": {
                    "minimum_altitude_degrees": 20.0,
                    "maximum_altitude_degrees": 90.0,
                    "meridian_exclusion": { "before_ms": 0, "after_ms": 0 },
                },
                "rotation": null,
            },
            "omitted": ["Winter: template 'Ha' has no filter"],
        })
    }

    pub(super) fn plan(&self, configuration: &Value, id: &str) -> Value {
        let now = self
            .windows
            .values()
            .map(|w| w.0)
            .min()
            .unwrap_or_else(now_ms)
            .min(now_ms());
        let end = now + 86_400_000;
        let window = |goal: &Goal| {
            let (start, stop) = self.windows.get(goal.id).copied().unwrap_or((now, end));
            json!({"start_ms":start,"end_ms":stop})
        };
        let mas = |degrees: f64| (degrees * 3_600_000.0).round() as i64;
        let wanted = self.goals.iter().filter(|g| {
            // the real one leaves out what is done as well
            g.accepted + g.pending < g.requested
        });
        let wanted: Vec<_> = wanted.collect();
        let each = |of: &dyn Fn(&Goal) -> Value| wanted.iter().map(|g| of(g)).collect::<Vec<_>>();
        // A program binds each filter goal to its shared target.
        let owner = |g: &Goal| {
            if !self.shared_targets {
                return g.id;
            }
            // A refreshed assignment omits completed goals. The field
            // they belong to keeps its identity across filter changes.
            self.goals
                .iter()
                .find(|other| {
                    other.target == g.target && other.place == g.place && other.angle == g.angle
                })
                .unwrap()
                .id
        };
        let mut included = std::collections::BTreeSet::new();
        let targets = wanted
            .iter()
            .filter(|g| included.insert(owner(g)))
            .map(|g| {
                json!({
                    "id": format!("target-{}", owner(g)), "name": g.target,
                    "icrs_ra_mas": mas(g.place.0), "icrs_dec_mas": mas(g.place.1),
                    "position_angle_mas": g.angle.map(|a| a * 3_600_000),
                })
            })
            .collect::<Vec<_>>();
        let filter = |place: usize| {
            let named = configuration["filters"][place]["id"].as_str();
            named.unwrap_or("filter-only").to_owned()
        };
        let mut program = json!({
            "schema_version": 1,
            "assignment": {
                "id": id, "revision": self.revision, "rig_id": configuration["rig_id"],
                "configuration_id": configuration["id"], "valid_from_ms": now,
                "expires_at_ms": end,
                "goals": each(&|g| json!({
                    "id": g.id, "priority": g.priority, "requested": g.requested,
                    "accepted": g.accepted, "pending": g.pending, "attempts_remaining": 200,
                    "exposure_ms": (g.seconds * 1000.0) as u64, "overhead_ms": 0,
                    "eligible_windows": [window(g)], "transits": null,
                })),
            },
            "configuration": configuration,
            "targets": targets,
            "recipes": each(&|g| json!({
                "id": format!("recipe-{}", g.id), "exposure_ms": (g.seconds * 1000.0) as u64,
                "filter_id": filter(g.filter), "binning": { "x": self.readout.0, "y": self.readout.0 }, "gain": null,
                "offset": null, "readout_mode": self.readout.1, "dither_override": null,
                "moon": (self.moon == Some(g.id)).then(||json!({
                    "enabled":true, "separation_degrees":180.0, "width_days":14.0,
                    "relax_degrees_per_degree":0.0, "relax_min_altitude_degrees":-90.0,
                    "relax_max_altitude_degrees":-89.0,"moon_down":true
                })),
            })),
            "bindings": each(&|g| json!({
                "goal_id": g.id, "target_id": format!("target-{}", owner(g)),
                "recipe_id": format!("recipe-{}", g.id),
            })),
        });
        for (goal, recipe) in wanted
            .iter()
            .zip(program["recipes"].as_array_mut().unwrap())
        {
            if let Some(patch) = self.cameras.get(goal.id) {
                recipe
                    .as_object_mut()
                    .unwrap()
                    .extend(patch.as_object().unwrap().clone());
            }
        }
        program
    }

    /// How many frames of a goal arrived in good order.
    pub fn saved(&self, goal: &str) -> usize {
        let of = |e: &&Value| e["attempt"]["goal_id"] == goal;
        let saved = |e: &&Value| e["attempt"]["evidence"]["state"] == "saved";
        self.events.iter().filter(of).filter(saved).count()
    }

    /// Changes the plan.
    pub fn plan_anew(&mut self, change: impl FnOnce(&mut Vec<Goal>)) {
        change(&mut self.goals);
        self.revision += 1;
    }

    /// Whether it is the work the rig has, and that was started with it.
    fn working(&self, id: &Value, ledger: &Value) -> bool {
        let id = id.as_str();
        id.is_some()
            && id == self.work.as_ref().map(|(id, _)| id.as_str())
            && self.ledger.as_deref() == ledger.as_str()
    }

    fn end(&mut self, how: &'static str) -> Response {
        self.retired
            .push((self.work.as_ref().unwrap().0.clone(), how));
        self.back.push(how);
        (self.work, self.ledger) = (None, None);
        ok(json!({ "retired": true }))
    }

    /// Takes a page of events, which has to go on where the last one ended.
    fn take(&mut self, body: &Value, most: usize, prepares: bool) -> Response {
        let ledger = &body["ledger_id"];
        let page = body["events"].as_array().unwrap().clone();
        if page.is_empty() || page.len() > most || self.ledger.as_deref() != ledger.as_str() {
            return no(StatusCode::BAD_REQUEST, "Events do not fit");
        }
        let all = match prepares {
            true => &mut self.operations,
            false => &mut self.events,
        };
        for event in page {
            assert_eq!(event["ledger_id"], *ledger);
            let had = all.iter().filter(|e| e["ledger_id"] == *ledger).count() as u64;
            let sequence = event["sequence"].as_u64().unwrap();
            if sequence > had + 1 {
                return no(StatusCode::CONFLICT, "Events are missing");
            }
            if sequence == had + 1 {
                all.push(event);
            }
        }
        let had = all.iter().filter(|e| e["ledger_id"] == *ledger).count();
        ok(json!({ "acknowledged_through": had, "highest_seen": had, "conflicts": [] }))
    }
}

async fn request(
    State(said): Shared,
    Path(rig): Path<String>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    let mut said = lock(&said);
    if let Err(refused) = said.check(&headers, &rig, &body) {
        return refused;
    }
    assert_eq!(body["execution_mode"], "native_imaging_v1");
    let id = body["request_id"].as_str().unwrap().to_owned();
    let configuration = said.reports.last().unwrap()["configuration"].clone();
    if let Some((held, given)) = &said.work
        && *held == id
    {
        return ok(given.clone());
    }
    if !said.allows || said.work.is_some() || body["configuration_id"] != configuration["id"] {
        let why = "This record changed since it was loaded. Reload, then try again.";
        return no(StatusCode::CONFLICT, why);
    }
    if let Some(why) = &said.nothing {
        return no(StatusCode::UNPROCESSABLE_ENTITY, why);
    }
    let given = json!({
        "request_id": id, "state": "issued", "retry_after_seconds": null,
        "workload": {
            "allocation": {
                "schema_version": 1, "allocation_id": id,
                "snapshot": said.issued(&configuration, &format!("allocation-{id}")),
            },
            "released": false, "ledger_id": null, "terminal_sequence": null,
        },
    });
    said.work = Some((id, given.clone()));
    if said.lose_handoff == Some("grant") && !said.back.is_empty() {
        said.down = true;
        return no(StatusCode::SERVICE_UNAVAILABLE, "Grant reply lost");
    }
    ok(given)
}

async fn start(
    State(said): Shared,
    Path(rig): Path<String>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    let mut said = lock(&said);
    if let Err(refused) = said.check(&headers, &rig, &body) {
        return refused;
    }
    let same = said
        .work
        .as_ref()
        .is_some_and(|(id, _)| body["allocation_id"] == *id);
    if !same || said.ledger.is_some() {
        return no(StatusCode::CONFLICT, "It cannot be started");
    }
    said.ledger = Some(body["ledger_id"].as_str().unwrap().to_owned());
    ok(json!({}))
}

async fn release(
    State(said): Shared,
    Path(rig): Path<String>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    let mut said = lock(&said);
    if let Err(refused) = said.check(&headers, &rig, &body) {
        return refused;
    }
    let of = |e: &&Value| e["ledger_id"] == body["ledger_id"];
    let whole = body["terminal_sequence"] == json!(said.events.iter().filter(of).count());
    let quiet = body["parked"] == true && body["operations_quiescent"] == true;
    if !said.working(&body["allocation_id"], &body["ledger_id"]) || !whole || !quiet {
        return no(StatusCode::CONFLICT, "The work is not over");
    }
    said.end("released")
}

async fn reconcile(
    State(said): Shared,
    Path((rig, id)): Path<(String, String)>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    let mut said = lock(&said);
    if let Err(refused) = said.check(&headers, &rig, &body) {
        return refused;
    }
    for what in ["camera_idle", "mount_stopped", "guider_stopped"] {
        assert_eq!(body[what], true, "{what}");
    }
    match said.work.as_ref().is_some_and(|(held, _)| *held == id) {
        true if said.lose_handoff == Some("reconcile") => {
            let _ = said.end("reconciled");
            said.down = true;
            no(StatusCode::SERVICE_UNAVAILABLE, "Reconcile reply lost")
        }
        true => said.end("reconciled"),
        false => no(StatusCode::NOT_FOUND, "The rig has no such work"),
    }
}

async fn checkin(
    State(said): Shared,
    Path(rig): Path<String>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    let mut said = lock(&said);
    if let Err(refused) = said.check(&headers, &rig, &body) {
        return refused;
    }
    if said.defer {
        return no(StatusCode::SERVICE_UNAVAILABLE, "Check-in deferred");
    }
    let before: Vec<_> = said.goals.iter().map(|g| said.saved(g.id)).collect();
    let answer = said.take(&body, 256, false);
    let after: Vec<_> = said.goals.iter().map(|g| said.saved(g.id)).collect();
    for (goal, (before, after)) in before.into_iter().zip(after).enumerate() {
        // what arrives waits to be judged, which makes the plan another one
        let more = u32::try_from(after - before).unwrap();
        said.goals[goal].pending += more;
        said.revision += more;
    }
    answer
}

async fn operations(
    State(said): Shared,
    Path(rig): Path<String>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    let mut said = lock(&said);
    match said.check(&headers, &rig, &body) {
        Err(refused) => refused,
        Ok(()) => said.take(&body, 32, true),
    }
}

async fn uploads(State(said): Shared, Path(rig): Path<String>, headers: HeaderMap) -> Response {
    let said = lock(&said);
    if let Err(refused) = said.known(&headers, &rig) {
        return refused;
    }
    let reason = (!said.takes).then_some("Uploads are off for this database");
    ok(json!({ "enabled": said.takes, "reason": reason, "max_bytes": 64 * 1024 * 1024 }))
}

async fn image(
    State(said): Shared,
    Path(rig): Path<String>,
    headers: HeaderMap,
    mut form: Multipart,
) -> Response {
    if let Err(refused) = lock(&said).known(&headers, &rig) {
        return refused;
    }
    let part = form.next_field().await.unwrap().unwrap();
    assert_eq!(part.name(), Some("image"));
    lock(&said).uploads_started += 1;
    let name = part.file_name().unwrap().to_owned();
    let bytes = part.bytes().await.unwrap().to_vec();
    let sha256: String = Sha256::digest(&bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    assert_eq!(headers["x-content-sha256"], sha256);
    let mut said = lock(&said);
    if let Some(status) = said.refuses {
        return no(status, "It has another frame of that name");
    }
    // Match Guard's receive folder. A restart after publication but before
    // the HTTP acknowledgement may send identical bytes a second time.
    said.posts.push(sha256.clone());
    let length = bytes.len();
    let already_present = if let Some((_, data)) = said.images.iter().find(|(f, _)| *f == name) {
        if data != &bytes {
            return no(StatusCode::CONFLICT, "Different content");
        }
        true
    } else {
        said.images.push((name, bytes));
        false
    };
    if said.lose_reply {
        return no(StatusCode::SERVICE_UNAVAILABLE, "Lost the acknowledgement");
    }
    ok(json!({ "already_present":already_present,"sha256":sha256,"bytes":length }))
}
