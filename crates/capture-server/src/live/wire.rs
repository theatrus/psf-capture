//! Only requests with a relative resource, authenticated name, role
//! ceiling, JSON payload and optional event cursor cross this boundary.
//! Media and SSE use small binary messages prefixed by the request ID.
use axum::body::Bytes;
use axum::http::{Method, Uri};
use serde::{Deserialize, Serialize};
use std::time::Duration;

pub const PROTOCOL: &str = "psf-capture.live.v1";
pub const MAX_BODY: usize = 512 * 1024;
pub const MAX_TEXT: usize = 2 * MAX_BODY + 32768;
pub const BLOCK: usize = 64 * 1024;
pub const ACTIVE: usize = 24;
pub const WINDOW: usize = 8;
pub const HEARTBEAT: Duration = Duration::from_secs(5);
pub const WRITE_LIMIT: Duration = Duration::from_secs(10);

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq, Hash)]
#[serde(deny_unknown_fields)]
pub struct User {
    pub name: String,
    pub write: bool,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Job {
    pub id: u64,
    pub user: User,
    pub method: String,
    pub target: String,
    pub after: Option<String>,
    pub body: String,
}

impl Job {
    pub fn validate(&self) -> Option<(Method, Uri)> {
        if self.user.name.is_empty()
            || self.user.name.len() > 128
            || self.user.name.chars().any(char::is_control)
            || self.body.len() > MAX_BODY
            // A JSON body may only contain these three literal controls.
            // This also bounds the escaped envelope to twice MAX_BODY.
            || self.body.bytes().any(|b| b < 32 && !matches!(b, b'\r' | b'\n' | b'\t'))
            || self.target.len() > 8192
            || self
                .after
                .as_ref()
                .is_some_and(|v| v.len() > 256 || v.chars().any(char::is_control))
            || !self.target.starts_with('/')
            || self.target.contains(['\\', '#'])
        {
            return None;
        }
        let uri: Uri = self.target.parse().ok()?;
        let path = uri.path();
        if uri.scheme().is_some()
            || uri.authority().is_some()
            || path.starts_with("//")
            || path.split('/').any(|s| s == "." || s == "..")
        {
            return None;
        }
        let method = self.method.parse::<Method>().ok()?;
        if !matches!(
            method,
            Method::GET | Method::POST | Method::PUT | Method::DELETE
        ) {
            return None;
        }
        if method == Method::GET && !self.body.is_empty() {
            return None;
        }
        let asset =
            matches!(path, "/" | "/index.html" | "/icon.svg") || path.starts_with("/assets/");
        if !(path.starts_with("/api/v1/") || (asset && method == Method::GET)) {
            return None;
        }
        Some((method, uri))
    }
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum ToRig {
    Open(Job),
    Cancel { id: u64 },
    Credit { id: u64 },
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum ToRelay {
    Start { id: u64, status: u16, mime: String },
    End { id: u64 },
    Failed { id: u64 },
}

pub fn packet(id: u64, data: &[u8]) -> Bytes {
    let mut buf = Vec::with_capacity(8 + data.len());
    buf.extend_from_slice(&id.to_be_bytes());
    buf.extend_from_slice(data);
    buf.into()
}

pub fn unpack(bytes: Bytes) -> Option<(u64, Bytes)> {
    if !(9..=BLOCK + 8).contains(&bytes.len()) {
        return None;
    }
    let id = u64::from_be_bytes(bytes[..8].try_into().ok()?);
    Some((id, bytes.slice(8..)))
}
