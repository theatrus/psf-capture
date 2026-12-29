//! Keep the relay on the Guard origin. Only the exact bundled console
//! may run scripts on that origin. Rig API responses carry no cookies,
//! browser credentials, redirects or executable content types.
use super::{
    Hub,
    channel::{Exchange, Piece},
    guard::Login,
    wire::*,
};
use crate::{ApiError, console};
use axum::{
    body::{Body, Bytes, to_bytes},
    extract::{Request, State},
    http::{StatusCode, Uri, header},
    response::{IntoResponse, Response},
};
use capture_device::DeviceError;
use std::{io, sync::Arc, time::Duration};
use tokio::time::{self, Instant, timeout};
use uuid::Uuid;

struct Stream {
    hub: Arc<Hub>,
    login: Login,
    exchange: Exchange,
    check_at: Instant,
}

fn lost() -> ApiError {
    ApiError::Device(DeviceError::Lost("Live connection lost".into()))
}

impl Stream {
    // A browser can lose its session or change role while SSE is open.
    async fn next(&mut self) -> Result<Piece, ApiError> {
        loop {
            tokio::select! {
                biased;
                _ = time::sleep_until(self.check_at) => {
                    if !self.hub.guard.valid(&self.login).await {
                        return Err(ApiError::SignedOut("Refresh Guard sign-in".into()));
                    }
                    self.check_at = Instant::now() + HEARTBEAT;
                }
                part = self.exchange.next() => return part.ok_or_else(lost),
            }
        }
    }

    async fn chunk(mut self) -> io::Result<Option<(Bytes, Self)>> {
        match self.next().await {
            Ok(Piece::End) => Ok(None),
            Ok(Piece::Data(bytes)) => Ok(Some((bytes, self))),
            _ => Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "Live stream closed",
            )),
        }
    }

    async fn asset(mut self, uri: &Uri) -> Result<Response, ApiError> {
        let mismatch = || {
            ApiError::Device(DeviceError::Failed(
                "Update the rig and relay to the same console build".into(),
            ))
        };
        let (kind, expected) = console::resource(uri).ok_or_else(mismatch)?;
        let mut left = expected;
        loop {
            match self.next().await? {
                Piece::Data(chunk) => {
                    left = left.strip_prefix(chunk.as_ref()).ok_or_else(mismatch)?
                }
                Piece::End if left.is_empty() => break,
                _ => return Err(mismatch()),
            }
        }
        Ok(([(header::CONTENT_TYPE, kind)], expected).into_response())
    }
}

fn response_type(mime: &str) -> Option<&'static str> {
    match mime.split(';').next()? {
        "application/json" => Some("application/json"),
        "application/octet-stream" => Some("application/octet-stream"),
        "text/plain" => Some("text/plain; charset=utf-8"),
        "text/event-stream" => Some("text/event-stream"),
        "image/jpeg" => Some("image/jpeg"),
        "image/png" => Some("image/png"),
        _ => None,
    }
}

fn invalid() -> ApiError {
    ApiError::BadRequest("Invalid Live request".into())
}

fn split(uri: &Uri) -> Option<(Uuid, String)> {
    let relative = uri
        .path_and_query()?
        .as_str()
        .strip_prefix("/capture/rigs/")?;
    let (id, target) = relative.split_once('/')?;
    let rig = Uuid::parse_str(id).ok()?;
    (rig.to_string() == id).then(|| (rig, format!("/{target}")))
}

pub(super) async fn forward(State(hub): State<Arc<Hub>>, request: Request) -> Response {
    // An expired Guard tab may not reach the JavaScript console at all.
    let landing = request.method() == axum::http::Method::GET
        && split(request.uri()).is_some_and(|(_, target)| {
            matches!(target.split('?').next(), Some("/" | "/index.html"))
        })
        && request
            .headers()
            .get(header::ACCEPT)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.contains("text/html"));
    let mut response = match relay(hub, request).await {
        Ok(v) => v,
        Err(e) if landing => landing_error(e),
        Err(e) => e.into_response(),
    };
    let h = response.headers_mut();
    h.insert(header::CACHE_CONTROL, "private, no-store".parse().unwrap());
    h.insert(header::X_CONTENT_TYPE_OPTIONS, "nosniff".parse().unwrap());
    h.insert(header::REFERRER_POLICY, "no-referrer".parse().unwrap());
    h.insert("x-accel-buffering", "no".parse().unwrap());
    h.insert(
        "cross-origin-resource-policy",
        "same-origin".parse().unwrap(),
    );
    h.insert(header::CONTENT_SECURITY_POLICY,
        "default-src 'none'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' blob: data:; connect-src 'self'; font-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'".parse().unwrap());
    response
}

fn landing_error(error: ApiError) -> Response {
    // Only fixed text on the Guard origin. Never insert rig or URL data.
    let title = match error {
        ApiError::SignedOut(_) => "Sign in to PSF Guard",
        ApiError::Forbidden(_) => "Ask the rig owner for Live access",
        ApiError::Device(DeviceError::Failed(_)) => "Update the rig and Live relay",
        ApiError::TooMany(_) => "Rig busy",
        _ => "Live unavailable",
    };
    let status = error.into_response().status();
    let page = format!(
        r#"<!doctype html><html lang="en"><meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>{title}</title><style>
body{{font:1rem system-ui;background:#191a17;color:#eeeade;margin:12vh auto;width:min(90%,32rem)}}
h1{{font-size:1.4rem}}a{{color:#f1bd70;display:inline-block;padding:.75rem 1rem .75rem 0}}
</style><main><p>PSF Capture</p><h1>{title}</h1>
<a href="../../../">Open Guard</a><a href="./">Retry</a></main></html>"#
    );
    (status, axum::response::Html(page)).into_response()
}

async fn relay(hub: Arc<Hub>, request: Request) -> Result<Response, ApiError> {
    let (parts, body) = request.into_parts();
    let (rig, target) = split(&parts.uri).ok_or_else(invalid)?;
    let headers = &parts.headers;
    hub.guard.own_site(headers, &parts.method)?;
    let login = hub.guard.login(headers).await?;
    let peer = hub
        .peers
        .lock()
        .unwrap()
        .get(&rig)
        .cloned()
        .ok_or_else(|| ApiError::Device(DeviceError::Lost("Rig offline".into())))?;
    let after = headers
        .get("last-event-id")
        .map(|v| v.to_str().map(str::to_owned))
        .transpose()
        .map_err(|_| invalid())?;
    let body = timeout(WRITE_LIMIT, to_bytes(body, MAX_BODY))
        .await
        .map_err(|_| invalid())?
        .map_err(|_| invalid())?;
    if !body.is_empty()
        && !headers
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.split(';').next())
            .is_some_and(|s| s.trim().eq_ignore_ascii_case("application/json"))
    {
        return Err(invalid());
    }
    let job = Job {
        id: 0,
        user: login.user.clone(),
        method: parts.method.to_string(),
        target,
        after,
        body: String::from_utf8(body.to_vec()).map_err(|_| invalid())?,
    };
    let (method, uri) = job.validate().ok_or_else(invalid)?;
    let exchange = peer.open(job)?;
    let mut stream = Stream {
        hub,
        login,
        exchange,
        check_at: Instant::now() + HEARTBEAT,
    };
    let wait = if method.is_safe() {
        Duration::from_secs(90)
    } else {
        Duration::from_secs(3900)
    };
    let reply = timeout(wait, stream.next()).await;
    let (status, mime) = match reply {
        Ok(Ok(Piece::Start(status, mime))) => {
            (StatusCode::from_u16(status).map_err(|_| invalid())?, mime)
        }
        _ if !method.is_safe() => {
            return Err(ApiError::Device(DeviceError::Uncertain(
                "Check the rig before repeating this action".into(),
            )));
        }
        Ok(Err(e)) => return Err(e),
        _ => return Err(lost()),
    };
    if !uri.path().starts_with("/api/v1/") {
        if status != StatusCode::OK {
            return Err(ApiError::Forbidden(
                "Ask the rig owner for Live access".into(),
            ));
        }
        return timeout(WRITE_LIMIT, stream.asset(&uri))
            .await
            .map_err(|_| lost())?;
    }
    let content = response_type(&mime).ok_or_else(invalid)?;
    if !status.is_success() && !status.is_client_error() && !status.is_server_error() {
        return Err(invalid());
    }
    let body = Body::from_stream(futures_util::stream::try_unfold(stream, Stream::chunk));
    Ok((status, [(header::CONTENT_TYPE, content)], body).into_response())
}
