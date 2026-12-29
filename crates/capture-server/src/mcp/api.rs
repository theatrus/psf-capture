//! How the tools reach the API: a request through the router the console
//! uses, with the caller's own credentials. So a role, and every check a
//! handler makes, holds for an agent as it does for a person.

use axum::Router;
use axum::body::{Body, Bytes};
use axum::http::request::Parts;
use axum::http::{HeaderMap, Method, Request, StatusCode, header};
use rmcp::RoleServer;
use rmcp::service::RequestContext;
use serde_json::Value;
use tower::ServiceExt;

/// Far more than any answer has.
const LARGEST: usize = 64 * 1024 * 1024;

/// The headers that say who calls.
#[derive(Clone, Default)]
pub(super) struct Caller(HeaderMap);

impl Caller {
    pub(super) fn of(context: &RequestContext<RoleServer>) -> Self {
        let mut headers = HeaderMap::new();
        if let Some(parts) = context.extensions.get::<Parts>() {
            for name in [header::AUTHORIZATION, header::COOKIE, header::HOST] {
                for value in parts.headers.get_all(&name) {
                    headers.append(&name, value.clone());
                }
            }
        }
        Self(headers)
    }
}

async fn send(
    api: Router,
    caller: Caller,
    method: Method,
    path: &str,
    body: Option<Value>,
) -> Result<(StatusCode, Bytes), String> {
    let mut request = Request::builder()
        .method(method)
        .uri(path)
        .extension(crate::FromMcp);
    if let Some(headers) = request.headers_mut() {
        *headers = caller.0;
        if body.is_some() {
            let json = header::HeaderValue::from_static("application/json");
            headers.insert(header::CONTENT_TYPE, json);
        }
    }
    let body = body.map_or_else(Body::empty, |body| Body::from(body.to_string()));
    let request = request.body(body).map_err(|e| e.to_string())?;
    let response = match api.oneshot(request).await {
        Ok(response) => response,
        Err(never) => match never {},
    };
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), LARGEST).await;
    Ok((status, bytes.map_err(|e| e.to_string())?))
}

/// The `data` of the API's answer, or its error, with the kind in front.
pub(super) async fn call(
    api: Router,
    caller: Caller,
    method: Method,
    path: String,
    body: Option<Value>,
) -> Result<Value, String> {
    let (status, bytes) = send(api, caller, method, &path, body).await?;
    let mut answer: Value = serde_json::from_slice(&bytes)
        .map_err(|_| format!("The API answered {status}, and not in JSON"))?;
    if answer["success"] == true {
        return Ok(answer["data"].take());
    }
    let text = |name: &str| answer[name].as_str().unwrap_or("failed").to_owned();
    Err(format!("{}: {}", text("code"), text("error")))
}

/// An answer that is not JSON, such as a picture.
pub(super) async fn bytes(api: Router, caller: Caller, path: &str) -> Result<Bytes, String> {
    let (status, bytes) = send(api, caller, Method::GET, path, None).await?;
    if status.is_success() {
        return Ok(bytes);
    }
    let answer: Value = serde_json::from_slice(&bytes).unwrap_or_default();
    Err(answer["error"].as_str().unwrap_or("failed").to_owned())
}

/// One segment of a path, or a value in a query.
pub(super) fn encode(value: &str) -> String {
    value.bytes().fold(String::new(), |mut out, byte| {
        match byte {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte.into());
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
        out
    })
}
