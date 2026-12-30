use crate::access::Access;
use crate::accounts::{self, Account, Accounts};
use crate::{AppState, router};
use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use base64::Engine;
use capture_device::{OwnerConfig, Rig};
use capture_types::{DeviceId, Role};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt;

fn rig() -> Arc<Rig> {
    let mut rig = Rig::in_memory().unwrap();
    let camera = capture_driver_sim::SimCamera::new(320, 240).in_real_time();
    rig.add(
        DeviceId::new("guide"),
        Box::new(camera),
        OwnerConfig::default(),
    )
    .unwrap();
    Arc::new(rig)
}

struct Agent {
    app: Router,
    rig: Arc<Rig>,
    token: Option<String>,
}

fn agent() -> Agent {
    let rig = rig();
    let state = AppState::new(rig.clone(), "test", Access::loopback());
    Agent {
        app: router(state),
        rig,
        token: None,
    }
}

impl Agent {
    async fn send(&self, method: &str, params: Value) -> (StatusCode, Value) {
        let mut request = Request::post("/api/mcp")
            .header("host", "localhost")
            .header("content-type", "application/json")
            .header("accept", "application/json, text/event-stream");
        if let Some(token) = &self.token {
            request = request.header("authorization", format!("Bearer {token}"));
        }
        let body = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
        let request = request.body(Body::from(body.to_string())).unwrap();
        let response = self.app.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        (status, serde_json::from_slice(&bytes).unwrap_or_default())
    }

    async fn tools(&self) -> Vec<Value> {
        let (status, answer) = self.send("tools/list", json!({})).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        answer["result"]["tools"].as_array().unwrap().clone()
    }

    async fn content(&self, tool: &str, arguments: Value) -> Result<Vec<Value>, String> {
        let params = json!({"name": tool, "arguments": arguments});
        let (_, answer) = self.send("tools/call", params).await;
        if let Some(error) = answer["error"]["message"].as_str() {
            return Err(error.into());
        }
        let result = &answer["result"];
        let content = result["content"].as_array().expect("it answers").clone();
        match result["isError"] == true {
            true => Err(content[0]["text"].as_str().unwrap().into()),
            false => Ok(content),
        }
    }

    async fn call(&self, tool: &str, arguments: Value) -> Result<Value, String> {
        let content = self.content(tool, arguments).await?;
        Ok(serde_json::from_str(content[0]["text"].as_str().unwrap()).unwrap())
    }

    /// Takes a frame, and does not save it.
    async fn expose(&self, seconds: f64, wait: f64) -> Value {
        let command = json!({"command": "expose", "seconds": seconds, "save": false});
        let arguments = json!({"device": "guide", "command": command, "seconds": wait});
        self.call("command_device", arguments).await.unwrap()
    }
}

/// The tool for each route in the API's own list.
fn tool_for(route: &str) -> &'static str {
    match route {
        "GET /session" | "GET /health" | "GET /activity" | "GET /devices" | "GET /report" => {
            "get_rig"
        }
        "GET /devices/{id}" => "get_device",
        "GET /captures" => "list_captures",
        "GET /captures/{id}/check" => "check_capture",
        "GET /captures/{id}/stack" => "get_stack",
        "GET /captures/{id}" | "GET /captures/{id}/preview" => "get_capture",
        "POST /devices/{id}/commands" => "command_device",
        "GET /devices/{id}/frames/{run}-{sequence}" => "get_frame",
        "GET /autofocus"
        | "GET /autofocus/offsets"
        | "GET /autofocus/triggers"
        | "GET /centering"
        | "GET /polar"
        | "GET /survey"
        | "GET /guiding"
        | "GET /exposures" => "get_activity",
        "POST /autofocus" => "start_autofocus",
        "POST /autofocus/backlash" => "measure_backlash",
        "GET /autofocus/files" => "list_focus_files",
        "POST /autofocus/files" => "manage_focus_files",
        "POST /autofocus/offsets" => "set_filter_offsets",
        "POST /autofocus/cancel" => "cancel_autofocus",
        "PUT /autofocus/triggers" => "set_autofocus_triggers",
        "GET /targets" => "search_targets",
        "POST /polar" => "polar_alignment",
        "GET /survey/model" => "check_model",
        "POST /survey/check" => "preview_survey",
        "POST /survey" => "pointing_survey",
        "POST /refraction" => "estimate_refraction",
        "POST /flip" => "rehearse_flip",
        "POST /centering/verify" => "verify_angle",
        "POST /centering" => "start_centering",
        "POST /centering/cancel" => "cancel_centering",
        "GET /guiding/darks" => "guide_darks",
        "GET /guiding/darks/{id}/preview" => "get_guide_dark",
        "POST /guiding/darks" => "edit_guide_darks",
        "GET /guiding/star/{camera}" => "inspect_guide_star",
        "POST /guiding" => "start_guiding",
        "POST /guiding/assistant" => "guide_assistant",
        "POST /guiding/dither" => "dither_guiding",
        "POST /guiding/stop" => "stop_guiding",
        "GET /automation" => "automation_hold",
        "POST /automation/reservations" => "reserve_device",
        "POST /automation/reservations/release" => "release_device",
        "POST /automation/policies" => "pause_policy",
        "POST /automation/policies/release" => "release_policy",
        "POST /automation/hold" => "hold_automation",
        "POST /automation/release" => "release_automation",
        "GET /routines" => "get_routines",
        "PUT /routines" => "save_routines",
        "POST /routines/check" => "check_routines",
        "POST /routines/start" => "run_routine",
        "POST /routines/cancel" => "cancel_routine",
        "POST /routines/ack" => "acknowledge_routine",
        "GET /sequences" => "list_sequences",
        "PUT /sequences" => "save_sequence",
        "DELETE /sequences/{name}" => "delete_sequence",
        "GET /loops" => "camera_loops",
        "POST /loops" => "start_camera_loop",
        "DELETE /loops/{camera}" => "end_camera_loop",
        "POST /exposures" => "start_exposure_run",
        "POST /exposures/check" => "check_exposure_run",
        "POST /exposures/{camera}/action" => "queue_run_action",
        "DELETE /exposures/{camera}/action" => "remove_run_action",
        "POST /exposures/{camera}/focus" => "queue_autofocus",
        "DELETE /exposures/{camera}/focus" => "remove_queued_autofocus",
        "POST /exposures/{camera}/pause" => "pause_exposure_run",
        "POST /exposures/{camera}/resume" => "resume_exposure_run",
        "POST /exposures/{camera}/step" => "step_exposure_run",
        "POST /exposures/{camera}/end" => "end_exposure_run",
        "GET /director" => "get_plan",
        "POST /director/pair" => "pair_psf_guard",
        "POST /director/unpair" => "unpair_psf_guard",
        "PUT /director/settings" => "set_plan_settings",
        "PUT /director/upload-limit" => "set_upload_limit",
        "POST /director/refresh" => "refresh_plan",
        "POST /director/start" => "start_plan",
        "POST /director/nightly" => "schedule_nights",
        "POST /director/pause" => "pause_plan",
        "POST /director/resume" => "resume_plan",
        "POST /director/action" => "queue_plan_action",
        "DELETE /director/action" => "remove_plan_action",
        "POST /director/focus" => "queue_plan_focus",
        "DELETE /director/focus" => "remove_plan_focus",
        "POST /director/stop" => "stop_plan",
        "GET /safety" => "get_safety",
        "POST /safety/close" => "close_roof",
        "POST /safety/shutdown" => "shut_down",
        "POST /safety/drill" => "drill_safety",
        "GET /safety/settings" => "get_safety_settings",
        "PUT /safety/settings" => "set_safety_settings",
        "POST /safety/test" => "test_safety_source",
        "GET /setup" => "get_setup",
        "GET /setup/profiles" => "list_setups",
        "PUT /setup/profiles" => "edit_setup",
        "POST /setup/switch" => "switch_setup",
        "PUT /setup" => "change_setup",
        "POST /setup/search" => "find_equipment",
        "POST /setup/dialog" => "driver_dialog",
        "POST /setup/discover" => "discover_drivers",
        "POST /stop" => "stop_all",
        "GET /journal" => "get_journal",
        "GET /recovery" => "get_recovery",
        "GET /alerts" => "get_alerts",
        "GET /timings" => "get_timings",
        "GET /log" => "get_log",
        "GET /events" => "get_events",
        other => panic!("no tool does {other}; add one, or say here why not"),
    }
}

/// A person signs in and out, and pairs a phone. A program has its token.
const FOR_PEOPLE: [&str; 19] = [
    // Local copy review and removal require a configure session at the rig.
    "GET /storage",
    "POST /storage",
    // Weather and physical clearance need an operator on site.
    "POST /safety/follow/check",
    "POST /safety/follow",
    "POST /safety/follow/end",
    "POST /safety/follow/clear",
    "POST /safety/open/check",
    "POST /safety/open",
    // Only someone at the console sends a test to the external receiver.
    "POST /recovery/check",
    "POST /recovery/confirm",
    "POST /alerts/test",
    // Remote access belongs to the local configurator.
    "GET /live",
    "PUT /live",
    "GET /session/devices",
    "DELETE /session/devices/{id}",
    "POST /session",
    "POST /session/pairing",
    "DELETE /session",
    // it takes someone who can look at the sky
    "POST /safety/override",
];

#[tokio::test]
async fn every_route_has_a_tool_and_every_tool_a_route() {
    let agent = agent();
    let tools = agent.tools().await;
    let mut names: Vec<_> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    for tool in &tools {
        assert!(
            tool["description"].as_str().unwrap().len() > 20,
            "{tool} says too little"
        );
        assert_eq!(tool["inputSchema"]["type"], "object", "{tool}");
        assert!(tool["annotations"].is_object(), "{tool}");
    }
    let mut used = vec!["wait"];
    let listed = include_str!("../lib.rs").lines();
    let routes = listed.filter_map(|l| l.strip_prefix("//! | `")?.split('`').next());
    for route in routes.filter(|r| r.contains("/api/v1")) {
        let route = route.replace("/api/v1", "");
        let route = route.split('?').next().unwrap();
        if !FOR_PEOPLE.contains(&route) {
            used.push(tool_for(route));
        }
    }
    assert!(used.len() > 20, "{used:?}");
    used.sort_unstable();
    used.dedup();
    names.sort_unstable();
    assert_eq!(names, used);
    // the schemas come with what the fields mean, and which must be there
    let run = tools.iter().find(|t| t["name"] == "start_exposure_run");
    let schema = run.unwrap()["inputSchema"].to_string();
    for part in [
        "track_until_minutes",
        "How far the mount may track",
        "center_on",
        "steps",
    ] {
        assert!(schema.contains(part), "{part}: {schema}");
    }
    agent.rig.shutdown(Duration::from_secs(1));
}

#[tokio::test(flavor = "multi_thread")]
async fn captured_lights_and_their_measurements_survive_a_restart() {
    use capture_types::{DeviceCommand, ImageType};
    let temp = tempfile::tempdir().unwrap();
    let open = || {
        let journal = capture_store::Journal::open(&temp.path().join("journal.sqlite")).unwrap();
        let images = capture_imaging::ImageFolder::open(temp.path().join("images"), 0).unwrap();
        Rig::saving(Arc::new(journal), Arc::new(images))
    };
    let (issued, file) = {
        let mut rig = open();
        rig.add(
            DeviceId::new("main"),
            Box::new(capture_driver_sim::SimCamera::new(320, 240)),
            OwnerConfig::default(),
        )
        .unwrap();
        let camera = rig.get("main").unwrap();
        let frame = camera
            .command_with_frame(
                DeviceCommand::Expose {
                    settings: None,
                    seconds: 1.0,
                    image_type: ImageType::Light,
                    save: true,
                    object: Some("M 42".into()),
                },
                camera.stops(),
            )
            .await
            .unwrap()
            .unwrap();
        let _ = tokio::time::timeout(Duration::from_secs(10), camera.solved(frame.sequence))
            .await
            .unwrap();
        rig.shutdown(Duration::from_secs(5));
        (frame.capture_id.unwrap(), frame.file.unwrap())
    };
    // Even removing the camera from the rig leaves its frames readable.
    let rig = Arc::new(open());
    let state = AppState::new(rig.clone(), "test", Access::loopback());
    let agent = Agent {
        app: router(state),
        rig,
        token: None,
    };
    let list = agent
        .call("list_captures", json!({"camera":"main"}))
        .await
        .unwrap();
    assert_eq!(list[0]["record"]["issued"], issued);
    let empty = agent
        .call("list_captures", json!({"camera":"other"}))
        .await
        .unwrap();
    assert_eq!(empty, json!([]));
    let picture = agent
        .content("get_capture", json!({"id":issued}))
        .await
        .unwrap();
    let detail: Value = serde_json::from_str(picture[0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(detail["frame"]["object"], "M 42");
    assert_eq!(detail["analysis"]["result"], "done");
    assert_eq!(picture[1]["type"], "image");
    assert!(agent.content("get_capture", json!({"id":0})).await.is_err());
    let checked = agent
        .call("check_capture", json!({"id":issued}))
        .await
        .unwrap();
    assert_eq!(checked["result"]["status"], "verified", "{checked}");
    assert_eq!(checked["backend"], "simulator");
    assert!(!checked.to_string().contains("M 42"));
    assert!(!checked.to_string().contains(&file));
    std::fs::remove_file(temp.path().join("images").join(file)).unwrap();
    let missing = agent
        .call("check_capture", json!({"id":issued}))
        .await
        .unwrap();
    assert_eq!(missing["result"]["reason"], "missing");
    assert!(
        agent
            .content("get_capture", json!({"id":issued}))
            .await
            .unwrap_err()
            .contains("missing")
    );
    agent.rig.shutdown(Duration::from_secs(1));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_agent_takes_a_frame_and_looks_at_it() {
    let agent = agent();
    let (_, hello) = agent
        .send(
            "initialize",
            json!({"protocolVersion": "2025-06-18", "capabilities": {},
                   "clientInfo": {"name": "test", "version": "1"}}),
        )
        .await;
    assert_eq!(hello["result"]["serverInfo"]["name"], "psf-capture");
    let rules = hello["result"]["instructions"].as_str().unwrap();
    assert!(rules.contains("real equipment"), "{rules}");

    let rig = agent.call("get_rig", json!({})).await.unwrap();
    assert_eq!(rig["devices"][0]["id"], "guide");
    assert_eq!(rig["you"]["role"], "configure");
    assert_eq!(rig["daemon"]["version"], "test");
    assert_eq!(rig["activity"]["active"], 0);
    let held = agent.call("hold_automation", json!({})).await.unwrap();
    assert_eq!(held["hold"]["interrupt"], false);
    assert_eq!(
        agent.call("automation_hold", json!({})).await.unwrap(),
        held
    );
    assert!(
        agent
            .call("release_automation", json!({"since_ms": 0}))
            .await
            .is_err()
    );
    let released = agent
        .call(
            "release_automation",
            json!({"since_ms": held["hold"]["since_ms"]}),
        )
        .await
        .unwrap();
    assert_eq!(released, json!({"hold": null}));
    let none = agent.content("get_frame", json!({"camera": "guide"})).await;
    assert!(none.unwrap_err().contains("no frame yet"));

    let after = agent.expose(0.1, 10.0).await;
    assert_eq!(after["state"]["last_frame"]["sequence"], 1);
    let crop = json!({"x": 0.5, "y": 0.0, "width": 0.5, "height": 0.5});
    let look = json!({"camera": "guide", "crop": crop, "max_size": 80});
    let content = agent.content("get_frame", look).await.unwrap();
    assert_eq!(content[1]["mimeType"], "image/jpeg");
    let jpeg = base64::engine::general_purpose::STANDARD
        .decode(content[1]["data"].as_str().unwrap())
        .unwrap();
    let picture = image::load_from_memory(&jpeg).unwrap();
    assert_eq!((picture.width(), picture.height()), (80, 60));
    let guided = agent
        .content("inspect_guide_star", json!({"camera":"guide"}))
        .await
        .unwrap();
    let details: Value = serde_json::from_str(guided[0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(details["frame"]["sequence"], 1);
    assert_eq!(details["source"], "candidate");
    assert_eq!(guided[1]["mimeType"], "image/jpeg");
    if !details["star"].is_null() {
        assert_eq!(guided[2]["mimeType"], "image/png");
        assert!(details["star"].get("crop").is_none());
    }
    let outside = json!({"x": 0.9, "y": 0.0, "width": 0.5, "height": 0.5});
    let look = json!({"camera": "guide", "crop": outside});
    assert!(agent.content("get_frame", look).await.is_err());

    // what the API refuses comes back with its kind
    let park = json!({"device": "guide", "command": {"command": "park"}});
    let refused = agent.call("command_device", park).await.unwrap_err();
    assert!(refused.starts_with("rejected: "), "{refused}");
    let nowhere = agent.call("get_device", json!({"device": "a/../b"})).await;
    assert!(nowhere.unwrap_err().starts_with("not_found: "));
    let wrong = agent.call("get_device", json!({"camera": "guide"})).await;
    assert!(wrong.is_err());

    let kinds = json!({"kinds": ["command_issued"], "limit": 2});
    let journal = agent.call("get_journal", kinds).await.unwrap();
    // one that was refused is there as well
    let issued = |at: usize| &journal[at]["record"]["command"]["command"];
    assert_eq!((issued(0), issued(1)), (&json!("park"), &json!("expose")));
    agent.rig.shutdown(Duration::from_secs(1));
}

#[tokio::test(flavor = "multi_thread")]
async fn it_waits_and_follows_the_events() {
    let agent = agent();
    // or its first look is among the events
    let camera = agent.rig.get("guide").unwrap();
    assert!(camera.settled(Duration::from_secs(10)).await);
    let now = json!({"seconds": 0});
    let from = agent.call("get_events", now).await.unwrap();
    assert_eq!(from["events"], json!([]));

    // a command that takes longer than its call goes on
    let left = agent.expose(1.0, 0.1).await;
    assert_eq!(left["still_running"], true);
    let idle = |seconds: f64| {
        json!({"until": {"what": "device_idle", "device": "guide"},
               "seconds": seconds})
    };
    let soon = agent.call("wait", idle(0.1)).await.unwrap();
    assert_eq!(soon["reached"], false);
    assert!(!soon["now"]["running"].is_null(), "{soon}");
    let then = agent.call("wait", idle(20.0)).await.unwrap();
    assert_eq!(then["reached"], true);
    assert_eq!(then["now"]["state"]["last_frame"]["sequence"], 1);

    // everything since the first call, in two parts
    let kinds = ["journal"];
    let part = json!({"after": from["next"], "kinds": kinds, "limit": 1});
    let first = agent.call("get_events", part).await.unwrap();
    let rest = json!({"after": first["next"], "kinds": kinds, "limit": 1});
    let second = agent.call("get_events", rest).await.unwrap();
    let kind = |events: &Value| events["events"][0]["entry"]["record"]["kind"].clone();
    assert_eq!(kind(&first), "command_issued");
    assert_eq!(kind(&second), "command_finished");
    // from before a restart
    let lost = json!({"after": "1-5", "seconds": 0});
    let fresh = agent.call("get_events", lost).await.unwrap();
    assert_eq!(fresh["events"][0]["type"], "snapshot");

    let never = json!({"until": {"what": "run_stopped", "camera": "guide"}});
    let why = agent.call("wait", never).await.unwrap_err();
    assert!(why.contains("has had no run"), "{why}");
    agent.rig.shutdown(Duration::from_secs(1));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_agent_may_do_what_its_token_may() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join(accounts::FILE);
    let mut accounts = Accounts::default();
    let ada = Account::new("ada", Role::Operate, "a dark clear night").unwrap();
    accounts.add(ada).unwrap();
    let mut make = |role| accounts.add_token("ada", "agent", role, None).unwrap().1;
    let (full, less) = (make(None), make(Some(Role::View)));
    accounts.save(&path).unwrap();
    let access = Access::new(folder.path(), "0.0.0.0:7340".parse().unwrap()).unwrap();
    let rig = rig();
    let app = router(AppState::new(rig.clone(), "test", access));
    let with = |token: Option<&str>| Agent {
        app: app.clone(),
        rig: rig.clone(),
        token: token.map(Into::into),
    };
    for token in [None, Some("psfc_0")] {
        let (status, answer) = with(token).send("tools/list", json!({})).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{answer}");
    }
    let expose = json!({"device": "guide", "command":
        {"command": "expose", "seconds": 0.1, "save": false}});
    let watcher = with(Some(&less));
    let rig_now = watcher.call("get_rig", json!({})).await.unwrap();
    assert_eq!(rig_now["you"]["role"], "view");
    let refused = watcher.call("command_device", expose.clone()).await;
    assert!(refused.unwrap_err().starts_with("forbidden: "));
    let refused = watcher.call("get_log", json!({})).await;
    assert!(refused.unwrap_err().starts_with("forbidden: "));
    let operator = with(Some(&full));
    operator.call("command_device", expose).await.unwrap();
    operator.call("get_log", json!({})).await.unwrap();
    let entry = rig.journal().last_of("command_issued").unwrap().unwrap();
    let record = serde_json::to_value(entry.record).unwrap();
    assert_eq!(
        record["actor"],
        json!({"source":"mcp","account":"ada","token_label":"agent"})
    );
    let text = record.to_string();
    assert!(!text.contains(&full) && !text.contains(&crate::access::sha256(&full)));
    rig.shutdown(Duration::from_secs(1));
}
