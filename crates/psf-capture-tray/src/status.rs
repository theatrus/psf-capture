//! Read one compact, authenticated-as-usual status. The desktop helper
//! has no session, driver, local storage access or write endpoint.
use capture_types::{Activity, RecoveryPhase};
use chrono::{DateTime, Local, Utc};
use reqwest::{StatusCode, blocking::Client, redirect::Policy};
use serde::Deserialize;
use std::{io::Read, time::Duration};

pub const POLL: Duration = Duration::from_secs(5);
const MAX_RESPONSE: u64 = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reading {
    Connecting,
    Offline,
    SignIn,
    Unavailable,
    Online(Activity),
}

#[derive(Deserialize)]
struct Reply {
    success: bool,
    data: Activity,
}

pub fn base(port: u16) -> String {
    format!("http://127.0.0.1:{port}")
}

pub struct Probe {
    client: Client,
    url: String,
}

impl Probe {
    pub fn new(port: u16) -> anyhow::Result<Self> {
        let client = Client::builder()
            .no_proxy()
            .redirect(Policy::none())
            .timeout(Duration::from_secs(2))
            .build()?;
        Ok(Self {
            client,
            url: format!("{}/api/v1/activity", base(port)),
        })
    }

    pub fn poll(&self) -> Reading {
        let Ok(reply) = self.client.get(&self.url).send() else {
            return Reading::Offline;
        };
        match reply.status() {
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => return Reading::SignIn,
            StatusCode::OK => (),
            _ => return Reading::Unavailable,
        }
        let mut bytes = Vec::new();
        if reply
            .take(MAX_RESPONSE + 1)
            .read_to_end(&mut bytes)
            .is_err()
            || bytes.len() as u64 > MAX_RESPONSE
        {
            return Reading::Unavailable;
        }
        match serde_json::from_slice::<Reply>(&bytes) {
            Ok(reply) if reply.success => Reading::Online(reply.data),
            _ => Reading::Unavailable,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Signal {
    Unknown,
    Idle,
    Working,
    Held,
    Warning,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Display {
    pub title: &'static str,
    pub signal: Signal,
    pub runs: String,
    pub time: String,
}

fn title(a: Activity) -> (&'static str, Signal) {
    use RecoveryPhase::*;
    use Signal::*;
    match a.recovery {
        _ if a.storage_fault => ("Check storage", Warning),
        Some(Blocked) => ("Restart blocked", Warning),
        Some(Review) => ("Review restart", Warning),
        Some(Checking) => ("Checking restart", Held),
        _ if a.safety_hold => ("Safety hold", Warning),
        _ if a.check_copy => ("Check copy", Warning),
        _ if a.pausing > 0 => ("Pausing", Held),
        _ if a.paused > 0 && (a.active > 0 || a.waiting > 0 || a.finishing > 0) => {
            ("Partly paused", Held)
        }
        _ if a.paused > 0 => ("Paused", Held),
        _ if a.active > 0 => ("Running", Working),
        _ if a.finishing > 0 => ("Finishing", Working),
        _ if a.waiting > 0 => ("Waiting", Held),
        _ if a.equipment_busy => ("Equipment busy", Working),
        _ => ("No run", Idle),
    }
}

fn stamp(label: &str, ms: Option<u64>) -> String {
    ms.and_then(|at| i64::try_from(at).ok())
        .and_then(DateTime::<Utc>::from_timestamp_millis)
        .map(|at| {
            format!(
                "{label} · {}",
                at.with_timezone(&Local).format("%b %d %H:%M:%S")
            )
        })
        .unwrap_or_else(|| "No checkpoint".into())
}

pub fn display(reading: Reading, last: &mut Option<u64>) -> Display {
    if let Reading::Online(a) = reading {
        *last = a.checkpoint_at_ms;
        let (title, signal) = title(a);
        let time = match a.recovery {
            Some(RecoveryPhase::Checking | RecoveryPhase::Blocked | RecoveryPhase::Review)
                if a.interrupted_at_ms.is_some() =>
            {
                stamp("Before restart", a.interrupted_at_ms)
            }
            _ => stamp("Checkpoint", *last),
        };
        let parts = [
            (a.active, "running"),
            (a.pausing, "pausing"),
            (a.paused, "paused"),
            (a.waiting, "waiting"),
            (a.finishing, "finishing"),
        ]
        .into_iter()
        .filter(|(n, _)| *n > 0)
        .map(|(n, what)| format!("{n} {what}"))
        .collect::<Vec<_>>();
        let runs = if parts.is_empty() {
            if a.equipment_busy {
                "Equipment busy"
            } else {
                "No active runs"
            }
            .into()
        } else {
            parts.join(" · ")
        };
        return Display {
            title,
            signal,
            runs,
            time,
        };
    }
    let title = match reading {
        Reading::Connecting => "Connecting",
        Reading::Offline => "Offline",
        Reading::SignIn => {
            // A change in access clears all previously visible data.
            *last = None;
            "Sign in"
        }
        _ => "Status unavailable",
    };
    Display {
        title,
        signal: Signal::Unknown,
        runs: "Open Run for details".into(),
        time: stamp("Last checkpoint", *last),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{BufRead, BufReader, Write},
        net::TcpListener,
        thread,
    };

    #[test]
    fn stale_readings_never_claim_a_run_is_still_active() {
        let mut last = None;
        let mut a = Activity {
            active: 1,
            checkpoint_at_ms: Some(1_800_000_000_000),
            ..Activity::default()
        };
        let mut show = |r| display(r, &mut last);
        let resumed = show(Reading::Online(a));
        assert_eq!(resumed.title, "Running");
        let offline = show(Reading::Offline);
        assert_eq!(offline.title, "Offline");
        assert!(!offline.runs.contains("running"));
        assert_eq!(
            offline.time,
            format!("Last checkpoint{}", &resumed.time["Checkpoint".len()..])
        );
        a.recovery = Some(RecoveryPhase::Review);
        a.interrupted_at_ms = a.checkpoint_at_ms;
        a.checkpoint_at_ms = Some(1_800_100_000_000);
        a.safety_hold = true;
        let restart = show(Reading::Online(a));
        assert_eq!(restart.title, "Review restart");
        assert_eq!(restart.signal, Signal::Warning);
        assert!(restart.time.starts_with("Before restart"));
        assert_eq!(
            restart.time.split_once('·').unwrap().1,
            resumed.time.split_once('·').unwrap().1
        );
        assert_eq!(show(Reading::SignIn).time, "No checkpoint");
        assert_eq!(show(Reading::Offline).time, "No checkpoint");
    }

    #[test]
    fn pause_is_distinct_from_pending_and_partial() {
        let mut a = Activity {
            pausing: 1,
            ..Activity::default()
        };
        assert_eq!(title(a).0, "Pausing");
        a.pausing = 0;
        a.paused = 1;
        assert_eq!(title(a).0, "Paused");
        a.active = 1;
        assert_eq!(title(a).0, "Partly paused");
        assert_eq!(
            display(Reading::Online(a), &mut None).runs,
            "1 running · 1 paused"
        );
        a.safety_hold = true;
        assert_eq!(title(a).0, "Safety hold");
        a.recovery = Some(RecoveryPhase::Blocked);
        assert_eq!(title(a).0, "Restart blocked");
        a.storage_fault = true;
        assert_eq!(title(a).0, "Check storage");
    }

    #[test]
    fn polls_once_without_credentials_redirects_or_mutation() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let a = Activity {
            active: 1,
            ..Activity::default()
        };
        let valid = serde_json::json!({"success":true,"data":a}).to_string();
        let server = thread::spawn(move || {
            for (code, body) in [
                (200, valid.clone()),
                (401, valid.clone()),
                (403, valid.clone()),
                (302, valid.clone()),
                (200, "{}".into()),
                (200, format!("{valid}{}", " ".repeat(5000))),
            ] {
                let (mut tcp, _) = listener.accept().unwrap();
                let mut lines = BufReader::new(&tcp).lines().map(Result::unwrap);
                assert_eq!(lines.next().unwrap(), "GET /api/v1/activity HTTP/1.1");
                for line in lines.take_while(|line| !line.is_empty()) {
                    let name = line.split(':').next().unwrap().to_lowercase();
                    assert!(!matches!(
                        name.as_str(),
                        "authorization" | "cookie" | "proxy-authorization"
                    ));
                }
                write!(tcp, "HTTP/1.1 {code} Test\r\nConnection: close\r\nContent-Length: {}\r\nLocation: http://127.0.0.1:{port}/other\r\n\r\n{body}", body.len()).unwrap();
            }
        });
        let probe = Probe::new(port).unwrap();
        assert_eq!(probe.poll(), Reading::Online(a));
        assert_eq!(probe.poll(), Reading::SignIn);
        assert_eq!(probe.poll(), Reading::SignIn);
        for _ in 0..3 {
            assert_eq!(probe.poll(), Reading::Unavailable);
        }
        server.join().unwrap();
    }
}
