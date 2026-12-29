//! Real loopback HTTP and WebSockets. Only Guard and the camera are simulated.
use super::*;
use axum::http::{StatusCode, header};
use capture_device::{OwnerConfig, Rig};
use capture_types::DeviceId;
use reqwest::{Client, RequestBuilder, Response};
use serde_json::{Value, json};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering::SeqCst},
    },
    time::Duration,
};
use tokio::{
    net::TcpListener,
    time::{sleep, timeout},
};

const COOKIE: &str = "psf_guard_session_3000";
const API: &str = "api/v1";
const COMMAND: &str = "api/v1/devices/guide/commands";

struct Guard {
    rig: Uuid,
    profile: Uuid,
    token: String,
    paired: AtomicBool,
    signed_in: AtomicBool,
}

async fn login(State(g): State<Arc<Guard>>, h: HeaderMap) -> Json<Value> {
    assert!(!h.contains_key(header::AUTHORIZATION));
    assert!(!h.contains_key("x-psf-director-profile"));
    let session = h[header::COOKIE].to_str().unwrap();
    assert!(!session.contains(';'), "unexpected cookie in {session}");
    let user = session.strip_prefix(&format!("{COOKIE}=")).unwrap();
    Json(json!({"success":true,"data":{
        "authentication_required":user!="anonymous",
        "authenticated":g.signed_in.load(SeqCst) && user!="expired",
        "username":user,
        "role":if user=="reader" {"read_only"} else {"read_write"}
    }}))
}

async fn proof(
    State(g): State<Arc<Guard>>,
    axum::extract::Path(rig): axum::extract::Path<Uuid>,
    h: HeaderMap,
) -> Result<Json<Value>, StatusCode> {
    assert!(!h.contains_key(header::COOKIE));
    if g.paired.load(SeqCst)
        && rig == g.rig
        && h["x-psf-director-profile"] == g.profile.to_string()
        && h[header::AUTHORIZATION] == format!("Bearer {}", g.token)
    {
        Ok(Json(json!({"success":true,"data":{"enabled":false}})))
    } else {
        Err(StatusCode::UNAUTHORIZED)
    }
}

async fn socket() -> (TcpListener, String) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    (listener, url)
}

fn serve(listener: TcpListener, app: Router) -> Task {
    Task(tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    }))
}

struct Live {
    public: String,
    local: String,
    client: Client,
    guard: Arc<Guard>,
    state: AppState,
    _services: [Task; 4],
    _home: tempfile::TempDir,
}

impl Drop for Live {
    fn drop(&mut self) {
        self.state.stopping.send_replace(true);
        self.state.rig.shutdown(Duration::from_secs(1));
    }
}

impl Live {
    async fn new() -> Self {
        let guard = Arc::new(Guard {
            rig: Uuid::new_v4(),
            profile: Uuid::new_v4(),
            token: format!("psfdrc_{}", "a".repeat(64)),
            paired: true.into(),
            signed_in: true.into(),
        });
        let (backend, backend_url) = socket().await;
        let (relay, public) = socket().await;
        let (daemon, local) = socket().await;
        let api = Router::new()
            .route("/api/auth/status", get(login))
            .route("/api/director/v1/rigs/{rig}/uploads", get(proof))
            .with_state(guard.clone());
        let hub = relay::router(&backend_url, &public).unwrap();
        let home = tempfile::tempdir().unwrap();
        let file = json!({
            "profile_id":guard.profile,"pairing":{
                "address":public,"coordinator_instance_id":Uuid::new_v4(),
                "catalog_id":Uuid::new_v4(),"client_id":Uuid::new_v4(),
                "rig_id":guard.rig,"token":guard.token
            },
            "live":[
                {"username":"guest","role":"view"},
                {"username":"reader","role":"operate"},
                {"username":"operator","role":"operate"}
            ]
        });
        std::fs::write(home.path().join("director.json"), file.to_string()).unwrap();
        let images = capture_imaging::ImageFolder::open(home.path(), 0).unwrap();
        let journal = capture_store::Journal::in_memory().unwrap();
        let mut rig = Rig::saving(Arc::new(journal), Arc::new(images));
        rig.add(
            DeviceId::new("guide"),
            Box::new(capture_driver_sim::SimCamera::new(320, 240).in_real_time()),
            OwnerConfig::default(),
        )
        .unwrap();
        assert!(
            rig.get("guide")
                .unwrap()
                .settled(Duration::from_secs(3))
                .await
        );
        let state = AppState::new(Arc::new(rig), "test", Access::loopback())
            .with_director_in(home.path().into());
        assert!(state.director.live_target().is_some());
        let services = [
            serve(backend, api),
            serve(relay, hub),
            serve(daemon, crate::router(state.clone())),
            start(state.clone()),
        ];
        let live = Self {
            public,
            local,
            client: Client::builder()
                .no_proxy()
                .timeout(Duration::from_secs(20))
                .build()
                .unwrap(),
            guard,
            state,
            _services: services,
            _home: home,
        };
        live.connected(true).await;
        live
    }

    async fn connected(&self, online: bool) {
        let mut status = self.state.live.current.subscribe();
        assert!(
            timeout(
                Duration::from_secs(12),
                status.wait_for(|state| matches!(state, Connection::Online(_)) == online)
            )
            .await
            .is_ok(),
            "Live online did not become {online}"
        );
    }

    fn url(&self, path: &str) -> String {
        format!("{}/capture/rigs/{}/{path}", self.public, self.guard.rig)
    }

    fn request(&self, method: &str, user: &str, path: &str) -> RequestBuilder {
        self.client
            .request(method.parse().unwrap(), self.url(path))
            .header(
                header::COOKIE,
                format!("local=secret; {COOKIE}={user}; another=hidden"),
            )
            .header(header::ORIGIN, &self.public)
    }

    async fn get(&self, user: &str, path: &str) -> Response {
        self.request("GET", user, path).send().await.unwrap()
    }

    async fn local(&self, path: &str) -> Value {
        data(
            self.client
                .get(format!("{}/{API}/{path}", self.local))
                .send()
                .await
                .unwrap(),
        )
        .await
    }
}

async fn data(reply: Response) -> Value {
    let code = reply.status();
    let body = reply.json::<Value>().await.unwrap();
    assert_eq!(code, StatusCode::OK, "{body}");
    body["data"].clone()
}

async fn ended(mut stream: Response) {
    timeout(Duration::from_secs(9), async {
        while let Ok(Some(_)) = stream.chunk().await {}
    })
    .await
    .expect("a revoked user kept the stream");
}

#[tokio::test]
async fn guard_and_local_grant_both_limit_the_signed_in_browser() {
    let live = Live::new().await;
    let session = "api/v1/session";
    assert_eq!(
        live.client
            .get(live.url(session))
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    for (user, status) in [
        ("anonymous", 401),
        ("expired", 401),
        ("unknown", 403),
        ("Operator", 403),
    ] {
        assert_eq!(live.get(user, session).await.status(), status, "{user}");
        assert_eq!(live.get(user, "").await.status(), status, "{user}");
    }
    for (user, role) in [
        ("guest", "view"),
        ("reader", "view"),
        ("operator", "operate"),
    ] {
        let identity = data(live.get(user, session).await).await;
        assert_eq!(
            identity,
            json!({"accounts":true,"name":user,"role":role,"live":true})
        );
        for path in [
            "api/v1/setup",
            "api/v1/setup/profiles",
            "api/v1/live",
            "api/v1/session/devices",
        ] {
            let code = live.get(user, path).await.status();
            assert!(matches!(code.as_u16(), 403 | 404), "{path} {code}");
        }
        let call = live
            .request("POST", user, COMMAND)
            .json(&json!({"command":"expose","seconds":0.01,"save":false}))
            .send()
            .await
            .unwrap();
        if role == "view" {
            assert_eq!(call.status(), 403);
        } else {
            assert_eq!(data(call).await["state"]["last_frame"]["sequence"], 1);
        }
    }
    for path in [
        "api/v1/session/pairing",
        "api/v1/safety/override",
        "api/v1/session",
        "api/mcp",
    ] {
        let status = live
            .request("POST", "operator", path)
            .json(&json!({}))
            .send()
            .await
            .unwrap()
            .status();
        assert!(status.is_client_error(), "{path}: {status}");
    }
    let journal = live.local("journal?limit=20").await;
    assert!(
        journal.as_array().unwrap().iter().any(|row| {
            let actor = &row["record"]["actor"];
            actor["source"] == "live"
                && actor["account"] == "operator"
                && actor["token_label"].is_null()
        }),
        "{journal}"
    );
    for request in [
        live.client
            .post(live.url(COMMAND))
            .header(header::COOKIE, format!("{COOKIE}=operator")),
        live.request("POST", "operator", COMMAND)
            .header(header::ORIGIN, "https://other.invalid"),
        live.request("GET", "operator", session)
            .header(header::HOST, "other.invalid"),
        live.request("GET", "operator", session)
            .header("sec-fetch-site", "cross-site"),
        live.request("GET", "operator", session)
            .bearer_auth("other"),
    ] {
        let status = request.send().await.unwrap().status();
        assert!(matches!(status.as_u16(), 401 | 403), "{status}");
    }
}

#[tokio::test]
async fn console_frames_and_stream_go_through_the_rig_router() {
    let live = Live::new().await;
    let page = live.get("guest", "").await;
    assert_eq!(page.status(), 200);
    assert!(page.headers().get(header::SET_COOKIE).is_none());
    assert_eq!(page.headers()[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
    assert_eq!(page.headers()[header::CACHE_CONTROL], "private, no-store");
    assert_eq!(
        &page.bytes().await.unwrap()[..],
        crate::console::resource(&"/".parse().unwrap()).unwrap().1
    );
    let mut stream = live.get("reader", "api/v1/events").await;
    assert_eq!(stream.headers()[header::CONTENT_TYPE], "text/event-stream");
    let initial = stream.chunk().await.unwrap().unwrap();
    assert!(String::from_utf8_lossy(&initial).contains("snapshot"));
    let cursor = live
        .state
        .rig
        .bus()
        .event_id(live.state.rig.bus().version());
    let call = live
        .request("POST", "operator", COMMAND)
        .json(&json!({"command":"expose","seconds":0.01,"save":true}))
        .send()
        .await
        .unwrap();
    assert_eq!(data(call).await["state"]["last_frame"]["sequence"], 1);
    let mut replay = live
        .request("GET", "guest", "api/v1/events")
        .header("last-event-id", cursor)
        .send()
        .await
        .unwrap();
    let delta = replay.chunk().await.unwrap().unwrap();
    assert!(!String::from_utf8_lossy(&delta).contains("snapshot"));
    let frame = live.state.rig.bus().event_id(1);
    let path = format!("api/v1/devices/guide/frames/{frame}");
    let preview = live.get("guest", &path).await;
    assert_eq!(preview.headers()[header::CONTENT_TYPE], "image/jpeg");
    let jpeg = preview.bytes().await.unwrap();
    assert_eq!(&jpeg[..2], &[0xff, 0xd8]);
    let local = live
        .client
        .get(format!("{}/{path}", live.local))
        .send()
        .await
        .unwrap();
    assert_eq!(jpeg, local.bytes().await.unwrap());
    live.guard.signed_in.store(false, SeqCst);
    assert_eq!(live.get("operator", "api/v1/health").await.status(), 401);
    ended(stream).await;
    live.connected(true).await;
}

#[tokio::test]
async fn changing_access_is_local_and_interrupts_every_old_stream() {
    let live = Live::new().await;
    let url = format!("{}/{API}/live", live.local);
    let status = live.local("live").await;
    assert_eq!(status["url"], live.url(""));
    assert_eq!(status["connected"], true);
    assert!(!status.to_string().contains(&live.guard.token));
    let mut access = status["access"].clone();
    let update = |v: &Value| {
        live.client
            .put(&url)
            .json(v)
            .header(header::ORIGIN, &live.local)
    };
    let script = live.client.put(&url).json(&access).send().await.unwrap();
    assert_eq!(script.status(), 403);
    let mut changed = access.clone();
    changed["client_id"] = json!(Uuid::new_v4());
    assert!(
        update(&changed)
            .send()
            .await
            .unwrap()
            .status()
            .is_client_error()
    );
    let mut stream = live.get("operator", "api/v1/events").await;
    assert!(stream.chunk().await.unwrap().is_some());
    access["users"] = json!([{"username":"guest","role":"view"}]);
    assert_eq!(
        data(update(&access).send().await.unwrap()).await["access"],
        access
    );
    ended(stream).await;
    live.connected(true).await;
    assert_eq!(live.get("operator", "api/v1/health").await.status(), 403);
    assert_eq!(live.get("guest", "api/v1/health").await.status(), 200);
    access["users"] = json!([]);
    data(update(&access).send().await.unwrap()).await;
    live.connected(false).await;
    assert!(live.state.director.live_target().is_none());
    assert_eq!(live.local("health").await["version"], "test");
}

#[tokio::test]
async fn pairing_loss_cannot_stop_or_repeat_a_saved_run() {
    let live = Live::new().await;
    let run = live
        .request("POST", "operator", "api/v1/exposures")
        .json(&json!({"camera":"guide","steps":[{"seconds":0.25,"count":120}]}))
        .send()
        .await
        .unwrap();
    assert_eq!(data(run).await["stage"]["stage"], "running");
    live.guard.paired.store(false, SeqCst);
    live.connected(false).await;
    assert_eq!(live.get("operator", "api/v1/health").await.status(), 503);
    let saved = || async {
        live.local("captures?limit=150")
            .await
            .as_array()
            .unwrap()
            .len()
    };
    let before = saved().await;
    timeout(Duration::from_secs(8), async {
        while saved().await <= before {
            sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the run stopped with the link");
    let pause = live
        .client
        .post(format!("{}/{API}/exposures/guide/pause", live.local))
        .send()
        .await
        .unwrap();
    assert_eq!(data(pause).await["stage"]["stage"], "pausing");
    timeout(Duration::from_secs(8), async {
        while live.local("exposures").await[0]["stage"]["stage"] != "paused" {
            sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap();
    let count = saved().await;
    live.guard.paired.store(true, SeqCst);
    live.connected(true).await;
    let runs = data(live.get("operator", "api/v1/exposures").await).await;
    assert_eq!(runs[0]["stage"]["stage"], "paused");
    assert_eq!(saved().await, count);
    let end = live
        .request("POST", "operator", "api/v1/exposures/guide/end")
        .send()
        .await
        .unwrap();
    assert_eq!(end.status(), 200);
    let entries = live.local("journal?limit=500").await;
    assert_eq!(
        entries
            .as_array()
            .unwrap()
            .iter()
            .filter(|row| {
                row["record"]["kind"] == "manual_action" && row["record"]["route"] == "/exposures"
            })
            .count(),
        1
    );
}
