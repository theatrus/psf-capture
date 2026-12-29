//! A loopback companion to Guard. A reverse proxy on Guard's public
//! origin routes /capture/ here and keeps the rest on Guard.
use super::wire;
use crate::ApiError;
use anyhow::ensure;
use axum::{
    Router,
    extract::{Path, State, WebSocketUpgrade},
    http::{HeaderMap, Method, header},
    response::{IntoResponse, Response},
    routing::{any, get},
};
use std::{
    collections::HashMap,
    net::SocketAddr,
    sync::{Arc, Mutex},
};
use uuid::Uuid;

mod browser;
mod channel;
mod guard;
use channel::Peer;
use guard::Guard;

struct Hub {
    guard: Guard,
    peers: Mutex<HashMap<Uuid, Arc<Peer>>>,
}

pub(super) fn router(backend: &str, public: &str) -> anyhow::Result<Router> {
    let hub = Arc::new(Hub {
        guard: Guard::new(backend, public)?,
        peers: Mutex::default(),
    });
    Ok(Router::new()
        .route("/capture/connect/{rig}", get(connect))
        .route("/capture/rigs/{rig}/", any(browser::forward))
        .route("/capture/rigs/{rig}/{*path}", any(browser::forward))
        .with_state(hub))
}

/// Run on the Guard computer. Only the reverse proxy needs to reach this listener.
pub async fn serve(listen: SocketAddr, backend: &str, public: &str) -> anyhow::Result<()> {
    ensure!(listen.ip().is_loopback(), "Bind the Live relay to loopback");
    let relay = router(backend, public)?;
    let listener = tokio::net::TcpListener::bind(listen).await?;
    tracing::info!(address=%listener.local_addr()?,"PSF Guard Live relay");
    axum::serve(listener, relay).await?;
    Ok(())
}

async fn connect(
    State(hub): State<Arc<Hub>>,
    Path(rig): Path<Uuid>,
    headers: HeaderMap,
    upgrade: WebSocketUpgrade,
) -> Result<Response, ApiError> {
    hub.guard.own_site(&headers, &Method::GET)?;
    if headers
        .get(header::SEC_WEBSOCKET_PROTOCOL)
        .is_none_or(|x| x != wire::PROTOCOL)
    {
        return Err(ApiError::BadRequest("Check the Live relay version".into()));
    }
    let proof = hub.guard.pairing(rig, &headers).await?;
    Ok(upgrade
        .protocols([wire::PROTOCOL])
        .max_message_size(wire::BLOCK + 8)
        .max_frame_size(wire::BLOCK + 8)
        .on_upgrade(move |socket| channel::run(hub, proof, socket))
        .into_response())
}
