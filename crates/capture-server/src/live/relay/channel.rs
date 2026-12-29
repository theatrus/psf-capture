//! Multiplex HTTP requests without letting a slow frame or unconsumed
//! event stream stall other requests. Each exchange owns a small window.
use super::{Hub, guard::Pairing, wire::*};
use crate::ApiError;
use axum::{
    body::Bytes,
    extract::ws::{Message, WebSocket},
};
use capture_device::DeviceError;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};
use tokio::{
    sync::{mpsc, watch},
    time::{self, Instant, timeout},
};

pub(super) enum Piece {
    Start(u16, String),
    Data(Bytes),
    End,
}

pub(super) struct Exchange {
    id: u64,
    peer: Arc<Peer>,
    pieces: mpsc::Receiver<Piece>,
}

impl Exchange {
    pub async fn next(&mut self) -> Option<Piece> {
        let part = self.pieces.recv().await?;
        if matches!(part, Piece::Data(_)) && !self.peer.credit(self.id) {
            return None;
        }
        Some(part)
    }
}

impl Drop for Exchange {
    fn drop(&mut self) {
        self.peer.cancel(self.id);
    }
}

#[derive(Default)]
struct Pending {
    last: u64,
    slots: HashMap<u64, mpsc::Sender<Piece>>,
    closed: bool,
}

pub(super) struct Peer {
    queue: mpsc::Sender<ToRig>,
    pending: Mutex<Pending>,
    stop: watch::Sender<bool>,
}

fn unavailable() -> ApiError {
    ApiError::Device(DeviceError::Lost("Rig offline".into()))
}

impl Peer {
    pub fn open(self: &Arc<Self>, mut job: Job) -> Result<Exchange, ApiError> {
        let mut pending = self.pending.lock().unwrap();
        if pending.closed {
            return Err(unavailable());
        }
        // Leave room for interventions even with several pending previews.
        let limit = if job.method == "GET" {
            ACTIVE - 2
        } else {
            ACTIVE
        };
        if pending.slots.len() >= limit {
            return Err(ApiError::TooMany(
                "Rig busy. Close an unused console".into(),
            ));
        }
        // Serialize ID allocation and enqueueing so old IDs on this link
        // are never accepted twice, even for concurrent requests.
        pending.last = pending.last.checked_add(1).ok_or_else(unavailable)?;
        let id = pending.last;
        job.id = id;
        let (tx, rx) = mpsc::channel(WINDOW + 2);
        self.queue
            .try_send(ToRig::Open(job))
            .map_err(|_| unavailable())?;
        pending.slots.insert(id, tx);
        Ok(Exchange {
            id,
            peer: self.clone(),
            pieces: rx,
        })
    }

    fn credit(&self, id: u64) -> bool {
        let pending = self.pending.lock().unwrap();
        !pending.slots.contains_key(&id) || self.queue.try_send(ToRig::Credit { id }).is_ok()
    }

    fn cancel(&self, id: u64) {
        if self.pending.lock().unwrap().slots.remove(&id).is_some() {
            let _ = self.queue.try_send(ToRig::Cancel { id });
        }
    }

    fn close(&self) {
        let mut pending = self.pending.lock().unwrap();
        pending.closed = true;
        pending.slots.clear();
        self.stop.send_replace(true);
    }

    fn deliver(&self, id: u64, part: Option<Piece>) {
        let mut pending = self.pending.lock().unwrap();
        let Some(slot) = pending.slots.get(&id) else {
            return;
        };
        let end = matches!(part, None | Some(Piece::End));
        if let Some(part) = part
            && slot.try_send(part).is_err()
        {
            let _ = self.queue.try_send(ToRig::Cancel { id });
            pending.slots.remove(&id);
        } else if end {
            pending.slots.remove(&id);
        }
    }

    fn receive(&self, message: Message) -> Option<()> {
        match message {
            Message::Text(line) => match serde_json::from_str::<ToRelay>(&line).ok()? {
                ToRelay::Start { id, status, mime } => {
                    self.deliver(id, Some(Piece::Start(status, mime)))
                }
                ToRelay::End { id } => self.deliver(id, Some(Piece::End)),
                ToRelay::Failed { id } => self.deliver(id, None),
            },
            Message::Binary(bytes) => {
                let (id, data) = unpack(bytes)?;
                self.deliver(id, Some(Piece::Data(data)));
            }
            Message::Ping(_) | Message::Pong(_) => {}
            Message::Close(_) => return None,
        }
        Some(())
    }
}

pub(super) async fn run(hub: Arc<Hub>, proof: Pairing, mut socket: WebSocket) {
    let (queue, mut jobs) = mpsc::channel(ACTIVE * (WINDOW + 2));
    let (stop, mut stopped) = watch::channel(false);
    let peer = Arc::new(Peer {
        queue,
        pending: Mutex::default(),
        stop,
    });
    if let Some(old) = hub.peers.lock().unwrap().insert(proof.rig, peer.clone()) {
        old.close();
    }
    // Revalidate the paired client even while the channel is idle.
    let revoked = async {
        loop {
            time::sleep(HEARTBEAT).await;
            if hub.guard.confirm(&proof).await.is_err() {
                return;
            }
        }
    };
    tokio::pin!(revoked);
    let mut tick = time::interval(HEARTBEAT);
    tick.set_missed_tick_behavior(time::MissedTickBehavior::Skip);
    let mut heard = Instant::now();
    loop {
        let message = tokio::select! {
            _ = stopped.changed() => break,
            _ = &mut revoked => break,
            incoming = socket.recv() => {
                let Some(Ok(reply)) = incoming else { break };
                if peer.receive(reply).is_none() { break }
                heard = Instant::now();
                continue;
            }
            Some(job) = jobs.recv() => {
                let Ok(line) = serde_json::to_string(&job) else { break };
                if line.len() > MAX_TEXT { break }
                Message::Text(line.into())
            }
            _ = tick.tick() => {
                if heard.elapsed() > HEARTBEAT * 4 { break }
                Message::Ping(Bytes::new())
            }
        };
        if !matches!(timeout(WRITE_LIMIT, socket.send(message)).await, Ok(Ok(()))) {
            break;
        }
    }
    peer.close();
    let mut peers = hub.peers.lock().unwrap();
    if peers
        .get(&proof.rig)
        .is_some_and(|current| Arc::ptr_eq(current, &peer))
    {
        peers.remove(&proof.rig);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn job(method: &str, path: &str) -> Job {
        Job {
            id: 0,
            user: User {
                name: "oper".into(),
                write: true,
            },
            method: method.into(),
            target: format!("/api/v1/{path}"),
            after: None,
            body: String::new(),
        }
    }

    #[tokio::test]
    async fn slow_frames_leave_room_for_pause_and_stop() {
        let (queue, mut jobs) = mpsc::channel(2 * ACTIVE);
        let peer = Arc::new(Peer {
            queue,
            pending: Mutex::default(),
            stop: watch::Sender::new(false),
        });
        let preview = || peer.open(job("GET", "captures/1/preview"));
        let photos: Vec<_> = (0..ACTIVE - 2).map(|_| preview().unwrap()).collect();
        for photo in &photos {
            assert!(matches!(jobs.recv().await,Some(ToRig::Open(job)) if job.id==photo.id));
            peer.deliver(photo.id, Some(Piece::Start(200, "image/jpeg".into())));
            for _ in 0..WINDOW {
                peer.receive(Message::Binary(packet(photo.id, &vec![42; BLOCK])))
                    .unwrap();
            }
        }
        assert!(matches!(preview(), Err(ApiError::TooMany(_))));
        // No more credit was given to the unread photos.
        assert!(jobs.try_recv().is_err());
        let mut pause = peer.open(job("POST", "exposures/guide/pause")).unwrap();
        let stop = peer.open(job("POST", "stop")).unwrap();
        assert!(matches!(jobs.recv().await,Some(ToRig::Open(job)) if job.id==pause.id));
        assert!(matches!(jobs.recv().await,Some(ToRig::Open(job)) if job.id==stop.id));
        peer.deliver(pause.id, Some(Piece::Start(200, "application/json".into())));
        peer.deliver(pause.id, Some(Piece::End));
        assert!(matches!(pause.next().await, Some(Piece::Start(200, _))));
        assert!(matches!(pause.next().await, Some(Piece::End)));
        drop(photos);
        for _ in 0..ACTIVE - 2 {
            assert!(matches!(jobs.recv().await, Some(ToRig::Cancel { .. })));
        }
        assert!(preview().is_ok());
        peer.close();
        assert!(preview().is_err());
    }
}
