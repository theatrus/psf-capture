//! PSF Guard Live. The relay authenticates the browser. The local daemon
//! maps that identity to this pairing's grants, then calls its own router.
//! No inbound network listener, forwarded cookie or loopback trust on the rig.
use crate::{Access, ApiError, ApiResult, AppState, ok};
use axum::{
    Json, Router,
    extract::{State, rejection::JsonRejection},
    http::HeaderMap,
    routing::get,
};
use capture_director::Director;
use capture_types::{LiveAccess, LiveStatus, Role, Session};
use tokio::sync::watch;
use uuid::Uuid;

mod client;
mod relay;
#[cfg(test)]
mod tests;
mod wire;
pub use relay::serve;

#[derive(Clone)]
pub(crate) struct Viewer {
    director: Director,
    client: Uuid,
    user: wire::User,
}

impl Viewer {
    pub(crate) fn session(&self) -> Result<Session, ApiError> {
        let role = self
            .director
            .live_role(self.client, &self.user.name, self.user.write)
            .ok_or_else(|| ApiError::Forbidden("Ask the rig owner for Live access".into()))?;
        Ok(Session {
            live: Some(true),
            accounts: true,
            name: Some(self.user.name.clone()),
            role: Some(role),
        })
    }

    fn router(self, mut state: AppState) -> Router {
        state.access = Access::from_live(self).into();
        // No local sign-in, sign-out, pairing, session manager or MCP.
        let api = crate::rig_api(&state).route("/session", get(crate::session));
        Router::new()
            .nest("/api/v1", api)
            .fallback(get(crate::console::asset))
            .with_state(state)
    }
}

#[derive(Clone)]
pub(crate) struct Link {
    current: watch::Sender<Connection>,
    changed: watch::Sender<()>,
}

impl Default for Link {
    fn default() -> Self {
        Self {
            current: watch::Sender::new(Connection::Off),
            changed: watch::Sender::new(()),
        }
    }
}

#[derive(Clone, Copy)]
enum Connection {
    Off,
    Online(Uuid),
    Offline(Uuid, &'static str),
}

pub(super) async fn status(State(s): State<AppState>, headers: HeaderMap) -> ApiResult<LiveStatus> {
    s.access.check(&headers, Role::Configure)?;
    let mut status = s.director.live_settings();
    if let Some(access) = &status.access
        && !access.users.is_empty()
    {
        let paired = |client: Uuid| client.to_string() == access.client_id;
        match *s.live.current.borrow() {
            Connection::Online(client) if paired(client) => status.connected = true,
            Connection::Offline(client, why) if paired(client) => status.problem = Some(why.into()),
            _ => {}
        }
    }
    Ok(ok(status))
}

pub(super) async fn update(
    State(s): State<AppState>,
    headers: HeaderMap,
    body: Result<Json<LiveAccess>, JsonRejection>,
) -> ApiResult<LiveStatus> {
    s.access.check(&headers, Role::Configure)?;
    crate::require_console(&headers)?;
    let Json(wanted) = body.map_err(|e| ApiError::BadRequest(e.body_text()))?;
    s.director.set_live(wanted).map_err(ApiError::Device)?;
    // Drop active streams now. The relay and rig both recheck every
    // request when the browser reconnects.
    s.live.current.send_replace(Connection::Off);
    s.live.changed.send_replace(());
    status(State(s), headers).await
}

pub(crate) struct Task(tokio::task::JoinHandle<()>);
impl Drop for Task {
    fn drop(&mut self) {
        self.0.abort();
    }
}

pub(crate) fn start(s: AppState) -> Task {
    Task(tokio::spawn(client::maintain(s)))
}
