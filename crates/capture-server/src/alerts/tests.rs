use super::*;
use crate::{access::Access, router};
use axum::{
    Json, Router,
    body::Body,
    http::{Request, StatusCode},
    response::{IntoResponse, Response},
    routing::post,
};
use capture_types::{EventKind, SafetyState, SafetyVerdict};
use serde_json::{Value, json};
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::time::{sleep, timeout};
use tower::ServiceExt;

fn unsafe_event() -> EventKind {
    EventKind::Safety {
        safety: Box::new(SafetyState {
            verdict: SafetyVerdict::Unsafe {
                reason: "Sensitive driver error".into(),
            },
            sources: vec![],
            mount_limit: None,
            rehearsal: None,
            blocked: None,
            acting: false,
            step: None,
            trouble: None,
        }),
    }
}

#[test]
fn transitions_use_safe_text_and_ignore_repeated_samples() {
    let mut edges = Edges::default();
    let mut event = unsafe_event();
    let notice = edges.observe(&event).unwrap();
    assert_eq!(notice.title, "Safety hold");
    assert!(edges.observe(&event).is_none());
    if let EventKind::Safety { safety } = &mut event {
        safety.verdict = SafetyVerdict::Unsafe {
            reason: "Another sample".into(),
        };
    }
    assert!(edges.observe(&event).is_none());
    if let EventKind::Safety { safety } = &mut event {
        safety.verdict = SafetyVerdict::Settling { until_ms: 123 };
    }
    assert!(edges.observe(&event).is_none());
    if let EventKind::Safety { safety } = &mut event {
        safety.verdict = SafetyVerdict::Safe {};
    }
    assert_eq!(edges.observe(&event).unwrap().title, "Safety clear");
    assert!(edges.observe(&event).is_none());
    let run = |stage: Value| EventKind::ExposureRun {
        run: serde_json::from_value(json!({
            "started_at_ms":17, "stage":stage, "taken":[0],
            "request":{"camera":"camera","steps":[]}
        }))
        .unwrap(),
    };
    let hold = run(json!({"stage":"paused","reason":"secret path"}));
    let manual = run(json!({"stage":"paused","reason":null}));
    assert!(edges.observe(&manual).is_none());
    assert_eq!(edges.observe(&hold).unwrap().title, "Run paused");
    assert!(edges.observe(&hold).is_none());
    assert_eq!(
        edges
            .observe(&run(json!({"stage":"running"})))
            .unwrap()
            .title,
        "Run resumed"
    );
    assert_eq!(
        edges.observe(&run(json!({"stage":"done"}))).unwrap().title,
        "Run complete"
    );
    assert!(edges.observe(&run(json!({"stage":"done"}))).is_none());
    let camera = |state: Value| {
        EventKind::Device {
        device:serde_json::from_value(json!({
            "id":"main-camera", "name":"Sensitive", "class":"camera", "backend":"simulator",
            "connection":state, "state":null, "running":null,"held_by":null,"age_ms":null,"looks_through":[]
        })).unwrap(),
    }
    };
    let lost = camera(json!({"state":"lost","reason":"Sensitive"}));
    assert_eq!(edges.observe(&lost).unwrap().title, "Device lost");
    assert!(edges.observe(&lost).is_none());
    let connected = camera(json!({"state":"connected"}));
    assert_eq!(
        edges.observe(&connected).unwrap().title,
        "Device reconnected"
    );
    assert!(edges.observe(&connected).is_none());
}

#[test]
fn off_by_default_and_configuration_problems_do_not_leak_secrets() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("alerts.json");
    assert_eq!(
        Delivery::load(&path).worker.lock().status,
        AlertStatus::default()
    );
    for config in [
        json!({"rig":"Test","url":"http://example.org/secret"}),
        json!({"rig":"Test","url":"https://user:secret@example.org"}),
        json!({"rig":"Test","url":"https://example.org/#secret"}),
        json!({"rig":"Test","url":"file:///secret"}),
        json!({"rig":"Test","url":"https://example.org","bearer":"secret\nunsafe"}),
        json!({"rig":"Test","url":"https://example.org","wrong":"secret"}),
    ] {
        std::fs::write(&path, config.to_string()).unwrap();
        let delivery = Delivery::load(&path);
        let status = delivery.worker.lock().status.clone();
        assert!(delivery.endpoint.is_none() && !status.enabled && status.problem.is_some());
        assert!(!format!("{status:?}").contains("secret"));
    }
    std::fs::write(&path, vec![0; 16385]).unwrap();
    assert!(Delivery::load(&path).worker.lock().status.problem.is_some());
}

#[derive(Default, Clone)]
struct Sink {
    statuses: Arc<Mutex<VecDeque<StatusCode>>>,
    hits: Arc<Mutex<Vec<Value>>>,
    leaks: Arc<AtomicUsize>,
}

async fn receive(State(s): State<Sink>, headers: HeaderMap, Json(v): Json<Value>) -> Response {
    assert_eq!(headers["authorization"], "Bearer secret-header");
    assert_eq!(headers["x-capture-event"], v["id"].as_str().unwrap());
    s.hits.lock().unwrap().push(v);
    let status = s
        .statuses
        .lock()
        .unwrap()
        .pop_front()
        .unwrap_or(StatusCode::OK);
    if status == StatusCode::REQUEST_TIMEOUT {
        sleep(Duration::from_secs(20)).await;
    }
    (status, [("location", "/trap")], "secret-response").into_response()
}

struct Fixture {
    sink: Sink,
    rig: Arc<Rig>,
    app: Router,
    worker: Arc<Worker>,
    _tasks: JoinSet<()>,
}

async fn start(responses: &[StatusCode], retry: bool) -> Fixture {
    let sink = Sink::default();
    sink.statuses.lock().unwrap().extend(responses);
    let mock = Router::new()
        .route("/secret-path", post(receive))
        .route(
            "/trap",
            axum::routing::any(|State(s): State<Sink>| async move {
                s.leaks.fetch_add(1, Ordering::SeqCst);
                "trap"
            }),
        )
        .with_state(sink.clone());
    let socket = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = socket.local_addr().unwrap();
    let temp = tempfile::tempdir().unwrap();
    let config = json!({"url":format!("http://{address}/secret-path"),"rig":"Pier","retry":retry,"bearer":"secret-header"});
    std::fs::write(temp.path().join("alerts.json"), config.to_string()).unwrap();
    let rig = Arc::new(Rig::in_memory().unwrap());
    let state = AppState::new(rig.clone(), "test", Access::loopback()).with_alerts_in(temp.path());
    rig.bus().publish(unsafe_event());
    let mut tasks = state.alerts.start(&rig);
    tasks.spawn(async move { axum::serve(socket, mock).await.unwrap() });
    let worker = state.alerts.worker.clone();
    Fixture {
        sink,
        rig,
        app: router(state),
        worker,
        _tasks: tasks,
    }
}

impl Fixture {
    async fn request(&self, post: bool, console: bool) -> (StatusCode, Value) {
        let mut builder = if post {
            Request::post("/api/v1/alerts/test")
        } else {
            Request::get("/api/v1/alerts")
        };
        if console {
            builder = builder.header("sec-fetch-site", "same-origin");
        }
        let response = self
            .app
            .clone()
            .oneshot(builder.body(Body::empty()).unwrap())
            .await
            .unwrap();
        let code = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), 16384)
            .await
            .unwrap();
        assert!(!String::from_utf8_lossy(&bytes).contains("secret"));
        (code, serde_json::from_slice(&bytes).unwrap())
    }

    async fn until(&self, count: u64) -> AlertStatus {
        timeout(Duration::from_secs(10), async {
            loop {
                let s = self.worker.lock().status.clone();
                if s.sent + s.failed >= count {
                    return s;
                }
                sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap()
    }
}

#[tokio::test]
async fn console_only_test_and_no_replay_redirects_or_raw_replies() {
    let f = start(
        &[StatusCode::TEMPORARY_REDIRECT, StatusCode::ACCEPTED],
        true,
    )
    .await;
    assert_eq!(f.request(true, false).await.0, StatusCode::FORBIDDEN);
    assert_eq!(f.request(true, true).await.0, StatusCode::OK);
    assert_eq!(f.request(true, true).await.0, StatusCode::TOO_MANY_REQUESTS);
    let status = f.until(1).await;
    assert_eq!(status.problem.as_deref(), Some("HTTP 307"));
    assert_eq!(status.test_ok, Some(false));
    assert_eq!(f.sink.leaks.load(Ordering::SeqCst), 0);
    for _ in 0..3 {
        f.rig.bus().publish(unsafe_event());
    }
    let status = f.until(2).await;
    assert!(status.problem.is_none());
    assert_eq!(status.test_ok, None);
    let response = f.request(false, true).await;
    assert_eq!(response.1["data"]["sent"], 1);
    assert_eq!(response.1["data"]["failed"], 1);
    let hits = f.sink.hits.lock().unwrap();
    assert_eq!(hits.len(), 2);
    assert_eq!(hits[0]["level"], "test");
    assert_eq!(hits[1]["level"], "fault");
    assert_eq!(hits[1]["rig"], "Pier");
    assert_eq!(hits[1]["title"], "Safety hold");
    assert!(!hits[1].to_string().contains("Sensitive"));
}

#[tokio::test]
async fn retry_is_opt_in_and_keeps_the_same_id() {
    for retry in [false, true] {
        let f = start(&[StatusCode::BAD_GATEWAY], retry).await;
        f.rig.bus().publish(unsafe_event());
        let result = f.until(1).await;
        let hits = f.sink.hits.lock().unwrap();
        if retry {
            assert_eq!(hits.len(), 2);
            assert_eq!(hits[0], hits[1]);
            assert_eq!(result.sent, 1);
        } else {
            assert_eq!(hits.len(), 1);
            assert_eq!(result.failed, 1);
        }
    }
}

#[tokio::test]
async fn slow_receiver_never_blocks_the_rig_or_grows_the_queue_unbounded() {
    let f = start(&[StatusCode::REQUEST_TIMEOUT], false).await;
    f.rig.bus().publish(unsafe_event());
    timeout(Duration::from_secs(2), async {
        while f.sink.hits.lock().unwrap().is_empty() {
            sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    let message = notice(Level::Hold, "Check rig", "Review", "run");
    for _ in 0..CAPACITY + 4 {
        f.worker.enqueue(message).unwrap();
    }
    assert_eq!(f.worker.lock().status.dropped, 4);
    assert_eq!(f.request(true, true).await.0, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(
        f.request(false, true).await.1["data"]["pending"],
        CAPACITY + 1
    );
    for i in &mut f.worker.lock().items {
        i.created -= FRESH;
    }
    let result = f.until(1).await;
    assert_eq!(result.failed, 1);
    assert_eq!(result.problem.as_deref(), Some("Alert timed out"));
    assert_eq!(result.dropped, 4 + CAPACITY as u64);
    assert_eq!(f.sink.hits.lock().unwrap().len(), 1);
}
