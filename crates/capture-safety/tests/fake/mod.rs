//! A stand-in for an Alpaca server with a safety monitor and a dome. Other
//! crates' tests use it too.
#![allow(dead_code)]

use axum::Router;
use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use capture_types::{SafetyKind, SafetyResponse, SafetySettings, SafetySource, SafetyTiming};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// How the server does what it is asked.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Mood {
    Well,
    /// It answers with this status.
    Status(u16),
    /// It takes this long.
    Slow(Duration),
    /// It answers this and nothing else.
    Says(&'static str),
    /// It sends whoever asks elsewhere.
    Elsewhere,
}

#[derive(Debug)]
pub struct Sky {
    pub wind: f64,
    pub humidity: f64,
    pub age: f64,
    pub safe: bool,
    /// As Alpaca counts: 0 is open, and then closed, opening, closing, error.
    pub shutter: i32,
    /// How long it takes to close. None if it does not listen.
    pub closes: Option<Duration>,
    pub opens: Option<Duration>,
    pub opening: Option<Instant>,
    pub open_reply: Mood,
    pub slewing: bool,
    pub can_follow: bool,
    pub slaved: bool,
    pub ignores_follow: bool,
    pub changes: Vec<bool>,
    pub follow_reply: Mood,
    pub follow_read: Mood,
    /// Since when it is closing.
    pub closing: Option<Instant>,
    pub connected: bool,
    /// Whether it lets itself be connected.
    pub connects: bool,
    pub mood: Mood,
    /// What it was asked: the method and the end of the path.
    pub asked: Vec<String>,
}

pub struct Server {
    pub address: String,
    sky: Arc<Mutex<Sky>>,
}

impl Server {
    pub async fn start() -> Self {
        let sky = Arc::new(Mutex::new(Sky {
            safe: true,
            wind: 2.5,
            humidity: 45.,
            age: 0.,
            shutter: 0,
            closes: Some(Duration::from_millis(300)),
            closing: None,
            opens: Some(Duration::from_millis(200)),
            opening: None,
            open_reply: Mood::Well,
            slewing: false,
            can_follow: true,
            slaved: false,
            ignores_follow: false,
            changes: Vec::new(),
            follow_reply: Mood::Well,
            follow_read: Mood::Well,
            connected: true,
            connects: true,
            mood: Mood::Well,
            asked: Vec::new(),
        }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let app = Router::new().fallback(answer).with_state(sky.clone());
        tokio::spawn(async move { axum::serve(listener, app).await });
        Self { address, sky }
    }

    pub fn sky(&self) -> MutexGuard<'_, Sky> {
        self.sky.lock().unwrap()
    }

    pub fn source(&self, kind: SafetyKind, response: SafetyResponse) -> SafetySource {
        let (name, device) = match kind {
            SafetyKind::Limit => ("Wind", 0),
            SafetyKind::Monitor => ("Weather", 0),
            SafetyKind::Roof => ("Roof", 2),
        };
        SafetySource {
            limit: None,
            name: name.into(),
            kind,
            address: self.address.clone(),
            device,
            enabled: true,
            connect: false,
            response,
            clears: false,
            closes: false,
            opens: false,
            follows: false,
            simulated: false,
            timing: Some(quick()),
        }
    }

    /// A roof that may be closed.
    pub fn roof(&self) -> SafetySource {
        SafetySource {
            closes: true,
            ..self.source(SafetyKind::Roof, SafetyResponse::Stop)
        }
    }

    /// How often it was asked for this.
    pub fn times(&self, what: &str) -> usize {
        self.sky().asked.iter().filter(|a| *a == what).count()
    }

    /// Settings with the one source that watches the weather.
    pub fn weather(&self, response: SafetyResponse) -> SafetySettings {
        settings([self.source(SafetyKind::Monitor, response)])
    }
}

/// A source that takes no more than a test's time. Its safe readings hold
/// for longer than a busy computer may stand still.
pub fn quick() -> SafetyTiming {
    SafetyTiming {
        poll_seconds: 0.1,
        timeout_seconds: 5.0,
        attempts: 1,
        failed_checks: 3,
        unsafe_readings: 1,
        safe_readings: 2,
        max_age_seconds: 20.0,
        hold_seconds: 0.0,
    }
}

/// Settings whose plans go on as soon as it is safe.
pub fn settings(sources: impl IntoIterator<Item = SafetySource>) -> SafetySettings {
    SafetySettings {
        sources: sources.into_iter().collect(),
        warm_up: None,
        resume_minutes: 0.0,
    }
}

/// Waits until the equipment is no longer being stopped or parked.
pub async fn at_rest(safety: &capture_safety::Safety) {
    while safety.state().acting {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

async fn answer(State(sky): State<Arc<Mutex<Sky>>>, request: Request) -> Response {
    let (parts, body) = request.into_parts();
    let body = axum::body::to_bytes(body, 10_000).await.unwrap();
    let body = String::from_utf8(body.to_vec()).unwrap();
    let put = parts.method == Method::PUT;
    let pairs = match put {
        true => body.as_str(),
        false => parts.uri.query().unwrap_or_default(),
    };
    let transaction = pairs
        .split('&')
        .find_map(|p| p.strip_prefix("ClientTransactionID="))
        .unwrap_or("0");
    let end = parts.uri.path().rsplit('/').next().unwrap().to_owned();
    let (mood, value) = {
        let mut sky = sky.lock().unwrap();
        sky.asked.push(format!("{} {end}", parts.method));
        let value = match (end.as_str(), put) {
            ("interfaceversion", _) => "1".to_owned(),
            ("connected", true) => {
                sky.connected |= sky.connects && body.contains("Connected=true");
                "null".to_owned()
            }
            ("connected", false) => sky.connected.to_string(),
            ("issafe", _) => sky.safe.to_string(),
            ("timesincelastupdate", false)
                if parts.uri.path() == "/api/v1/observingconditions/0/timesincelastupdate"
                    && pairs
                        .split('&')
                        .any(|p| matches!(p, "SensorName=WindSpeed" | "SensorName=Humidity")) =>
            {
                sky.age.to_string()
            }
            ("windspeed", false)
                if parts.uri.path() == "/api/v1/observingconditions/0/windspeed" =>
            {
                sky.wind.to_string()
            }
            ("humidity", false) if parts.uri.path() == "/api/v1/observingconditions/0/humidity" => {
                sky.humidity.to_string()
            }
            ("canslave", false) => sky.can_follow.to_string(),
            ("slaved", false) => sky.slaved.to_string(),
            ("slaved", true) if parts.uri.path() == "/api/v1/dome/2/slaved" => {
                let value = match pairs.split('&').find_map(|p| p.strip_prefix("Slaved=")) {
                    Some("true") => true,
                    Some("false") => false,
                    _ => return StatusCode::BAD_REQUEST.into_response(),
                };
                sky.changes.push(value);
                if !sky.ignores_follow {
                    sky.slaved = value;
                }
                "null".to_owned()
            }
            ("slewing", false) => sky.slewing.to_string(),
            ("openshutter", true) if parts.uri.path() == "/api/v1/dome/2/openshutter" => {
                if sky.opens.is_some() {
                    (sky.shutter, sky.opening) = (2, Some(Instant::now()));
                }
                "null".to_owned()
            }
            ("shutterstatus", _) => {
                let span = sky.opens.unwrap_or(Duration::MAX);
                if sky.opening.take_if(|at| at.elapsed() >= span).is_some() {
                    sky.shutter = 0;
                }
                let long = sky.closes.unwrap_or(Duration::MAX);
                if sky.closing.take_if(|at| at.elapsed() >= long).is_some() {
                    sky.shutter = 1;
                }
                sky.shutter.to_string()
            }
            ("cansetshutter", _) => "true".to_owned(),
            ("closeshutter", true) => {
                if sky.closes.is_some() {
                    sky.opening = None;
                    (sky.shutter, sky.closing) = (3, Some(Instant::now()));
                }
                "null".to_owned()
            }
            ("abortslew", true) => {
                // half open, as far as it knows
                if sky.closing.take().is_some() || sky.opening.take().is_some() {
                    sky.shutter = 4;
                }
                "null".to_owned()
            }
            _ => return StatusCode::NOT_FOUND.into_response(),
        };
        let mood = if end == "slaved" && put {
            sky.follow_reply
        } else if end == "slaved" {
            sky.follow_read
        } else if end == "openshutter" {
            sky.open_reply
        } else {
            sky.mood
        };
        (mood, value)
    };
    let kind = [(header::CONTENT_TYPE, "application/json")];
    match mood {
        Mood::Well => {}
        Mood::Slow(long) => tokio::time::sleep(long).await,
        Mood::Status(status) => return StatusCode::from_u16(status).unwrap().into_response(),
        Mood::Says(what) => return (kind, Body::from(what)).into_response(),
        Mood::Elsewhere => {
            let there = [(header::LOCATION, "/api/v1/safetymonitor/0/issafe")];
            return (StatusCode::TEMPORARY_REDIRECT, there).into_response();
        }
    }
    let answer = format!(
        r#"{{"Value":{value},"ClientTransactionID":{transaction},"ServerTransactionID":1,"ErrorNumber":0,"ErrorMessage":""}}"#
    );
    (kind, Body::from(answer)).into_response()
}
