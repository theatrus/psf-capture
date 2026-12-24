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
use std::time::Duration;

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
    pub safe: bool,
    /// As Alpaca counts: 0 is open, and then closed, opening, closing, error.
    pub shutter: i32,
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
            shutter: 0,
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
            SafetyKind::Monitor => ("Weather", 0),
            SafetyKind::Roof => ("Roof", 2),
        };
        SafetySource {
            name: name.into(),
            kind,
            address: self.address.clone(),
            device,
            enabled: true,
            connect: false,
            response,
            clears: false,
            timing: Some(quick()),
        }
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
            ("shutterstatus", _) => sky.shutter.to_string(),
            _ => return StatusCode::NOT_FOUND.into_response(),
        };
        (sky.mood, value)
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
