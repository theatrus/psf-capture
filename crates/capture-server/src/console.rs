//! The console, built into the binary by this crate's build script from
//! `console/dist`.

use crate::ApiError;
use axum::http::{Uri, header};
use axum::response::{IntoResponse, Response};

// (path, content type, bytes)
static ASSETS: &[(&str, &str, &[u8])] = include!(concat!(env!("OUT_DIR"), "/console.rs"));

/// What a daemon built without the console shows instead.
const NOT_BUILT: &str = "<!doctype html><html lang=\"en\"><meta charset=\"utf-8\">\
<title>PSF Capture</title><h1>PSF Capture</h1>\
<p>This daemon was built without its console. Run <code>npm ci</code> and \
<code>npm run build</code> in <code>console/</code>, then build the daemon again. \
The API is at <code>/api/v1</code>.</p></html>";

pub(crate) fn resource(uri: &Uri) -> Option<(&'static str, &'static [u8])> {
    let path = match uri.path().trim_start_matches('/') {
        "" => "index.html",
        path => path,
    };
    Some(match ASSETS.iter().find(|(name, ..)| *name == path) {
        Some(&(_, content_type, bytes)) => (content_type, bytes),
        None if path == "index.html" => ("text/html; charset=utf-8", NOT_BUILT.as_bytes()),
        None => return None,
    })
}

pub async fn asset(uri: Uri) -> Response {
    let Some((content_type, bytes)) = resource(&uri) else {
        return ApiError::NotFound(format!("No page {:?}", uri.path())).into_response();
    };
    let path = uri.path().trim_start_matches('/');
    // Vite names each file under assets/ by its content; the page itself
    // keeps its name, so a browser must ask for it again.
    let cache = if path.starts_with("assets/") {
        "public, max-age=31536000, immutable"
    } else {
        "no-cache"
    };
    (
        [
            (header::CONTENT_TYPE, content_type),
            (header::CACHE_CONTROL, cache),
        ],
        bytes,
    )
        .into_response()
}
