//! Alert delivery is separate from safety and from serving browsers.
//! At shutdown drop outstanding requests instead of holding up the rig.
mod endpoint;
mod events;
#[cfg(test)]
mod tests;

use super::{ApiError, ApiResult, AppState, ok, require_console};
use axum::{extract::State, http::HeaderMap};
use capture_device::{Rig, frame::now_ms};
use capture_types::{AlertStatus, RigEvent, Role};
use endpoint::Endpoint;
use events::{Edges, Level, Notice, notice};
use serde::Serialize;
use std::{
    collections::VecDeque,
    path::Path,
    sync::{Arc, Mutex, MutexGuard},
    time::Duration,
};
use tokio::{
    sync::{
        Notify,
        broadcast::{Receiver, error::RecvError},
    },
    task::JoinSet,
    time::Instant,
};

const CAPACITY: usize = 16;
const FRESH: Duration = Duration::from_secs(60);
const COOLDOWN: Duration = Duration::from_secs(30);

#[derive(Serialize)]
struct Payload<'a> {
    id: String,
    at_ms: u64,
    rig: &'a str,
    #[serde(flatten)]
    notice: Notice,
}

struct Item {
    created: Instant,
    at_ms: u64,
    notice: Notice,
}

#[derive(Default)]
struct Queue {
    status: AlertStatus,
    items: VecDeque<Item>,
    tested: Option<Instant>,
}

#[derive(Default)]
struct Worker {
    queue: Mutex<Queue>,
    ready: Notify,
}

#[derive(Clone, Default)]
pub(super) struct Delivery {
    endpoint: Option<Arc<Endpoint>>,
    worker: Arc<Worker>,
}

impl Delivery {
    pub(super) fn load(path: &Path) -> Self {
        let mut delivery = Self::default();
        match Endpoint::load(path) {
            Ok(endpoint) => delivery.endpoint = endpoint.map(Arc::new),
            Err(why) => {
                tracing::warn!("{why}");
                delivery.worker.lock().status.problem = Some(why.into());
            }
        }
        delivery
    }

    /// Subscribe before the nightly scheduler starts. Never replay old
    /// journal entries or compete with a device's command queue.
    pub(super) fn start(&self, rig: &Rig) -> JoinSet<()> {
        let mut tasks = JoinSet::new();
        if let Some(endpoint) = &self.endpoint {
            let receiver = rig.bus().subscribe(None).receiver;
            self.worker.lock().status.enabled = true;
            // A quick failure can precede subscription while the rig is built.
            let mut edges = Edges::default();
            for device in rig.summaries() {
                if let Some(message) = edges.observe(&capture_types::EventKind::Device {
                    device: Box::new(device),
                }) {
                    let _ = self.worker.enqueue(message);
                }
            }
            tasks.spawn(self.worker.clone().watch(receiver, edges));
            tasks.spawn(self.worker.clone().forward(endpoint.clone()));
        }
        tasks
    }
}

impl Worker {
    fn lock(&self) -> MutexGuard<'_, Queue> {
        self.queue.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn enqueue(&self, message: Notice) -> Result<(), ApiError> {
        let mut q = self.lock();
        if !q.status.enabled {
            return Err(ApiError::BadRequest("Set up rig alerts first".into()));
        }
        let test = message.level == Level::Test;
        if test && (q.status.testing || q.tested.is_some_and(|t| t.elapsed() < COOLDOWN)) {
            return Err(ApiError::TooMany("Wait before testing again".into()));
        }
        // Keep the latest state. A test never displaces a real alert.
        if q.items.len() >= CAPACITY {
            if test {
                return Err(ApiError::TooMany("Alert queue full".into()));
            }
            let index = q
                .items
                .iter()
                .position(|i| i.notice.level != Level::Test)
                .unwrap_or(0);
            q.items.remove(index);
            q.status.pending -= 1;
            q.status.dropped += 1;
        }
        let item = Item {
            created: Instant::now(),
            at_ms: now_ms(),
            notice: message,
        };
        if test {
            q.tested = Some(item.created);
            q.status.test_after_ms = Some(item.at_ms + COOLDOWN.as_millis() as u64);
            q.status.testing = true;
            q.status.test_ok = None;
        }
        q.items.push_back(item);
        q.status.pending += 1;
        self.ready.notify_one();
        Ok(())
    }

    async fn watch(self: Arc<Self>, mut receiver: Receiver<RigEvent>, mut edges: Edges) {
        loop {
            match receiver.recv().await {
                Ok(event) => {
                    if let Some(message) = edges.observe(&event.kind) {
                        let _ = self.enqueue(message);
                    }
                }
                Err(RecvError::Lagged(_)) => {
                    self.lock().status.dropped += 1;
                    let _ = self.enqueue(notice(
                        Level::Fault,
                        "Missed events",
                        "Check journal",
                        "journal",
                    ));
                }
                Err(RecvError::Closed) => return,
            }
        }
    }

    async fn forward(self: Arc<Self>, endpoint: Arc<Endpoint>) {
        loop {
            let item = self.lock().items.pop_front();
            let Some(item) = item else {
                self.ready.notified().await;
                continue;
            };
            let test = item.notice.level == Level::Test;
            if item.created.elapsed() >= FRESH {
                let status = &mut self.lock().status;
                status.pending -= 1;
                status.dropped += 1;
                if test {
                    status.test_ok = Some(false);
                    status.testing = false;
                }
                continue;
            }
            let payload = Payload {
                rig: &endpoint.rig,
                at_ms: item.at_ms,
                id: uuid::Uuid::new_v4().to_string(),
                notice: item.notice,
            };
            self.lock().status.last_attempt_ms = Some(now_ms());
            let mut result = endpoint.post(&payload).await;
            let wait = Duration::from_secs(2);
            if endpoint.retry
                && !test
                && result.as_ref().is_err_and(|e| e.transient)
                && item.created.elapsed() + wait < FRESH
            {
                tokio::time::sleep(wait).await;
                if item.created.elapsed() < FRESH {
                    self.lock().status.last_attempt_ms = Some(now_ms());
                    result = endpoint.post(&payload).await;
                }
            }
            let status = &mut self.lock().status;
            status.pending -= 1;
            if test {
                status.testing = false;
                status.test_ok = Some(result.is_ok());
            } else {
                status.test_ok = None;
            }
            match result {
                Ok(()) => {
                    status.sent += 1;
                    status.last_sent_ms = Some(now_ms());
                    status.problem = None;
                }
                Err(e) => {
                    status.failed += 1;
                    status.problem = Some(e.reason);
                }
            }
        }
    }
}

pub(super) async fn status(State(state): State<AppState>) -> ApiResult<AlertStatus> {
    let queue = state.alerts.worker.lock();
    let mut status = queue.status.clone();
    if queue.tested.is_some_and(|t| t.elapsed() >= COOLDOWN) {
        status.test_after_ms = None;
    }
    Ok(ok(status))
}

pub(super) async fn test(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> ApiResult<AlertStatus> {
    state.access.check(&headers, Role::Configure)?;
    require_console(&headers)?;
    state.alerts.worker.enqueue(notice(
        Level::Test,
        "Test alert",
        "Check delivery",
        "journal",
    ))?;
    status(State(state)).await
}
