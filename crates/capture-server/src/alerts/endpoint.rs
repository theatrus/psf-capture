//! A local file is the only way to choose a destination. Never include
//! the parsed URL, HTTP errors, or receiver bodies in logs or status.
use reqwest::{
    Client, Url,
    header::{AUTHORIZATION, HeaderValue},
};
use serde::Deserialize;
use std::{
    io::{ErrorKind, Read},
    path::Path,
    time::Duration,
};

pub(super) const TIMEOUT: Duration = Duration::from_secs(5);
const LIMIT: u64 = 16 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Settings {
    url: String,
    rig: String,
    #[serde(default)]
    bearer: Option<String>,
    /// Opt in only if the receiver deduplicates by event ID.
    #[serde(default)]
    retry: bool,
}

pub(super) struct Endpoint {
    client: Client,
    url: Url,
    bearer: Option<HeaderValue>,
    pub(super) rig: String,
    pub(super) retry: bool,
}

pub(super) struct Failure {
    pub(super) reason: String,
    pub(super) transient: bool,
}

impl Endpoint {
    pub(super) fn load(path: &Path) -> Result<Option<Self>, &'static str> {
        match path.metadata() {
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            Ok(meta) if meta.is_file() && meta.len() <= LIMIT => (),
            _ => return Err("Check alerts.json"),
        }
        let mut data = Vec::new();
        std::fs::File::open(path)
            .and_then(|f| f.take(LIMIT + 1).read_to_end(&mut data))
            .map_err(|_| "Cannot read alerts.json")?;
        if data.len() as u64 > LIMIT {
            return Err("Check alerts.json size");
        }
        let settings: Settings =
            serde_json::from_slice(data.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(&data))
                .map_err(|_| "Check alerts.json fields")?;
        Self::open(settings).map(Some)
    }

    fn open(settings: Settings) -> Result<Self, &'static str> {
        let Settings {
            url,
            rig,
            bearer,
            retry,
        } = settings;
        if rig.trim().is_empty() || rig.len() > 80 || rig.chars().any(char::is_control) {
            return Err("Check alert rig name");
        }
        let url = Url::parse(&url).map_err(|_| "Check alert URL")?;
        let local = matches!(url.host_str(), Some("127.0.0.1" | "[::1]"));
        if !url.username().is_empty()
            || url.password().is_some()
            || url.fragment().is_some()
            || url.host().is_none()
            || !(url.scheme() == "https" || local && url.scheme() == "http")
        {
            return Err("Use HTTPS or local HTTP");
        }
        let bearer = bearer
            .map(|secret| {
                if secret.is_empty()
                    || secret.len() > 4096
                    || !secret.as_bytes().iter().all(u8::is_ascii_graphic)
                {
                    return Err("Check alert token");
                }
                let mut h = HeaderValue::from_str(&format!("Bearer {secret}"))
                    .map_err(|_| "Check alert token")?;
                h.set_sensitive(true);
                Ok(h)
            })
            .transpose()?;
        let client = Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .connect_timeout(Duration::from_secs(2))
            .timeout(TIMEOUT)
            .user_agent("PSF-Capture")
            .build()
            .map_err(|_| "Cannot start alerts")?;
        Ok(Self {
            client,
            url,
            bearer,
            rig,
            retry,
        })
    }

    pub(super) async fn post(&self, payload: &super::Payload<'_>) -> Result<(), Failure> {
        let mut req = self
            .client
            .post(self.url.clone())
            .json(payload)
            .header("X-Capture-Event", &payload.id);
        if let Some(auth) = &self.bearer {
            req = req.header(AUTHORIZATION, auth.clone());
        }
        let response = req.send().await.map_err(|e| {
            let why = if e.is_timeout() {
                "Alert timed out"
            } else if e.is_connect() {
                "Cannot connect"
            } else {
                "No confirmation"
            };
            Failure {
                reason: why.into(),
                transient: true,
            }
        })?;
        let status = response.status();
        if status.is_success() {
            return Ok(());
        }
        // A receiver with a requested backoff shouldn't be retried early.
        Err(Failure {
            reason: format!("HTTP {}", status.as_u16()),
            transient: status.is_server_error() && !response.headers().contains_key("retry-after"),
        })
    }
}
