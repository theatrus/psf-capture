//! One outbound connection for the paired rig. Work is dispatched locally.
//! No queued operation is retried on disconnect.
use super::{Connection, Viewer, wire::*};
use crate::{ApiError, AppState};
use axum::{
    body::Body,
    http::{Request, header},
    response::{IntoResponse, Response},
};
use capture_director::LiveTarget;
use futures_util::{SinkExt, StreamExt};
use std::{collections::HashMap, sync::Arc, time::Duration};
use tokio::{
    sync::{Semaphore, mpsc, oneshot},
    task::JoinSet,
    time::{self, Instant, timeout},
};
use tokio_tungstenite::{
    connect_async_with_config,
    tungstenite::{self, Message, client::IntoClientRequest, protocol::WebSocketConfig},
};
use tower::ServiceExt;
use uuid::Uuid;

const OFFLINE: &str = "Live relay unavailable. Retrying";

pub(super) async fn maintain(s: AppState) {
    let mut stopping = s.stopping.subscribe();
    let mut changes = s.live.changed.subscribe();
    let mut retry = Duration::from_secs(1);
    while !*stopping.borrow() {
        let Some(target) = s.director.live_target() else {
            s.live.current.send_replace(Connection::Off);
            tokio::select! {
                _ = stopping.changed() => break,
                _ = changes.changed() => continue,
            }
        };
        let client = target.client;
        let started = Instant::now();
        let why = tokio::select! {
            _ = stopping.changed() => break,
            _ = changes.changed() => {
                retry = Duration::from_secs(1);
                continue;
            }
            reason = connected(&s, target) => reason,
        };
        if s.director.live_client() != Some(client) {
            continue;
        }
        s.live
            .current
            .send_replace(Connection::Offline(client, why));
        if started.elapsed() > HEARTBEAT * 2 {
            retry = Duration::from_secs(1);
        }
        tokio::select! {
            _ = stopping.changed() => break,
            _ = changes.changed() => retry = Duration::from_secs(1),
            _ = time::sleep(retry) => retry = (retry * 2).min(Duration::from_secs(30)),
        }
    }
}

async fn connected(s: &AppState, target: LiveTarget) -> &'static str {
    let Ok(mut request) = target.endpoint.into_client_request() else {
        return "Check the paired Guard address";
    };
    request
        .headers_mut()
        .insert(header::AUTHORIZATION, target.authorization);
    request.headers_mut().insert(
        "x-psf-director-profile",
        target.profile.to_string().parse().unwrap(),
    );
    request
        .headers_mut()
        .insert(header::SEC_WEBSOCKET_PROTOCOL, PROTOCOL.parse().unwrap());
    let config = WebSocketConfig::default()
        .max_frame_size(Some(MAX_TEXT))
        .max_message_size(Some(MAX_TEXT));
    let socket = timeout(
        Duration::from_secs(15),
        connect_async_with_config(request, Some(config), true),
    )
    .await;
    let (mut stream, response) = match socket {
        Ok(Ok(connection)) => connection,
        Ok(Err(tungstenite::Error::Http(r))) if matches!(r.status().as_u16(), 401 | 403) => {
            return "Guard rejected the pairing. Check Live access";
        }
        Ok(Err(tungstenite::Error::Http(r))) if r.status() == 404 => {
            return "Install the Live relay on PSF Guard";
        }
        // Do not log HTTP responses or a handshake with credentials.
        _ => return OFFLINE,
    };
    let client = target.client;
    if response
        .headers()
        .get(header::SEC_WEBSOCKET_PROTOCOL)
        .is_none_or(|v| v != PROTOCOL)
        || s.director.live_client() != Some(client)
    {
        return "Check the Live relay version";
    }
    s.live.current.send_replace(Connection::Online(client));
    let (outbound, mut replies) = mpsc::channel::<Message>(ACTIVE);
    let mut dispatch = Dispatch::default();
    let mut tick = time::interval(HEARTBEAT);
    tick.set_missed_tick_behavior(time::MissedTickBehavior::Skip);
    let mut heard = Instant::now();
    loop {
        let send = tokio::select! {
            incoming = stream.next() => {
                let Some(Ok(message)) = incoming else { break };
                heard = Instant::now();
                match dispatch.accept(message, s, client, &outbound) {
                    Ok(Some(reply)) => reply,
                    Ok(None) => continue,
                    Err(()) => break,
                }
            }
            Some(done) = dispatch.tasks.join_next(), if !dispatch.tasks.is_empty() => {
                let Ok(id) = done else { break };
                dispatch.cancels.remove(&id);
                continue;
            }
            Some(message) = replies.recv() => message,
            _ = tick.tick() => {
                if heard.elapsed() > HEARTBEAT * 4 || s.director.live_client() != Some(client) {
                    break;
                }
                Message::Ping(Default::default())
            }
        };
        if !matches!(timeout(WRITE_LIMIT, stream.send(send)).await, Ok(Ok(()))) {
            break;
        }
    }
    OFFLINE
}

#[derive(Default)]
struct Dispatch {
    newest: u64,
    routers: HashMap<User, axum::Router>,
    tasks: JoinSet<u64>,
    cancels: HashMap<u64, (oneshot::Sender<()>, Arc<Semaphore>)>,
}

impl Dispatch {
    /// A protocol error ends the link. An overloaded rig refuses only
    /// the new request, leaving active exposures and other streams alone.
    fn accept(
        &mut self,
        message: Message,
        state: &AppState,
        client: Uuid,
        replies: &mpsc::Sender<Message>,
    ) -> Result<Option<Message>, ()> {
        let command = match message {
            Message::Ping(_) | Message::Pong(_) => return Ok(None),
            Message::Text(line) => serde_json::from_str::<ToRig>(&line).map_err(|_| ())?,
            _ => return Err(()),
        };
        match command {
            ToRig::Cancel { id } => {
                if let Some((cancel, _)) = self.cancels.remove(&id) {
                    let _ = cancel.send(());
                }
            }
            ToRig::Credit { id } => {
                if let Some((_, window)) = self.cancels.get(&id)
                    && window.available_permits() < WINDOW
                {
                    window.add_permits(1);
                }
            }
            ToRig::Open(job) => {
                let id = job.id;
                // One link allocates IDs in send order. No retries.
                if id <= self.newest {
                    return Err(());
                }
                self.newest = id;
                if self.tasks.len() >= ACTIVE {
                    return Ok(Some(control(ToRelay::Failed { id })));
                }
                let (cancel, released) = oneshot::channel();
                let window = Arc::new(Semaphore::new(WINDOW));
                self.cancels.insert(id, (cancel, window.clone()));
                let app = application(state, client, &job, &mut self.routers);
                let tx = replies.clone();
                self.tasks.spawn(async move {
                    tokio::select! {
                        _ = released => {}
                        _ = forward(tx, app, job, window) => {}
                    }
                    id
                });
            }
        }
        Ok(None)
    }
}

fn application(
    s: &AppState,
    client: Uuid,
    job: &Job,
    routers: &mut HashMap<User, axum::Router>,
) -> Result<axum::Router, ApiError> {
    let viewer = Viewer {
        director: s.director.clone(),
        client,
        user: job.user.clone(),
    };
    viewer.session()?;
    Ok(routers
        .entry(job.user.clone())
        .or_insert_with(|| viewer.router(s.clone()))
        .clone())
}

fn control(message: ToRelay) -> Message {
    Message::Text(serde_json::to_string(&message).unwrap().into())
}

async fn route(app: Result<axum::Router, ApiError>, job: Job) -> Response {
    let app = match app {
        Ok(app) => app,
        Err(e) => return e.into_response(),
    };
    let invalid = || ApiError::BadRequest("Invalid Live request".into()).into_response();
    let Some((method, uri)) = job.validate() else {
        return invalid();
    };
    let mut request = Request::builder().method(method).uri(uri);
    if !job.body.is_empty() {
        request = request.header(header::CONTENT_TYPE, "application/json");
    }
    if let Some(after) = job.after {
        request = request.header("last-event-id", after);
    }
    let Ok(request) = request.body(Body::from(job.body)) else {
        return invalid();
    };
    app.oneshot(request).await.unwrap()
}

async fn forward(
    tx: mpsc::Sender<Message>,
    app: Result<axum::Router, ApiError>,
    job: Job,
    window: Arc<Semaphore>,
) {
    let id = job.id;
    let response = route(app, job).await;
    let mime = response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("application/octet-stream")
        .to_owned();
    let start = ToRelay::Start {
        id,
        status: response.status().as_u16(),
        mime,
    };
    if tx.send(control(start)).await.is_err() {
        return;
    }
    let mut stream = response.into_body().into_data_stream();
    while let Some(next) = stream.next().await {
        let Ok(data) = next else {
            let _ = tx.send(control(ToRelay::Failed { id })).await;
            return;
        };
        for block in data.chunks(BLOCK) {
            let Ok(credit) = window.acquire().await else {
                return;
            };
            credit.forget();
            if tx.send(Message::Binary(packet(id, block))).await.is_err() {
                return;
            }
        }
    }
    let _ = tx.send(control(ToRelay::End { id })).await;
}
