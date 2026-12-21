//! The rig's event bus: every change, numbered, for the console's stream.
//!
//! Each event gets the next version. The bus keeps the newest events in a
//! ring, so a client that reconnects with the last version it saw is sent
//! what it missed; one that fell further behind starts again from a
//! snapshot. The bus may drop events for a slow client; the journal never
//! drops an entry.

use capture_types::{EventKind, RigEvent};
use std::collections::VecDeque;
use std::sync::Mutex;
use tokio::sync::broadcast;

/// How many events the ring keeps for reconnecting clients.
pub const RING: usize = 1024;

pub struct EventBus {
    /// Tells this run of the daemon from others, so a client holding a
    /// version from before a restart starts again from a snapshot.
    run: u64,
    inner: Mutex<Inner>,
    sender: broadcast::Sender<RigEvent>,
}

struct Inner {
    version: u64,
    ring: VecDeque<RigEvent>,
}

/// A client's place on the bus.
pub struct Subscription {
    /// The version the client is at once it has applied `replay`, or the
    /// snapshot it must fetch when `replay` is None.
    pub version: u64,
    /// The events after the version the client named, when the ring still
    /// holds all of them. None: send a snapshot.
    pub replay: Option<Vec<RigEvent>>,
    /// Every event after `version`.
    pub receiver: broadcast::Receiver<RigEvent>,
}

impl Default for EventBus {
    fn default() -> Self {
        Self::new()
    }
}

impl EventBus {
    pub fn new() -> Self {
        let (sender, _) = broadcast::channel(RING);
        let run = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos() as u64);
        Self {
            run,
            inner: Mutex::new(Inner {
                version: 0,
                ring: VecDeque::with_capacity(RING),
            }),
            sender,
        }
    }

    /// Publishes an event and returns its version.
    pub fn publish(&self, kind: EventKind) -> u64 {
        let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        inner.version += 1;
        let event = RigEvent {
            version: inner.version,
            kind,
        };
        if inner.ring.len() == RING {
            inner.ring.pop_front();
        }
        inner.ring.push_back(event.clone());
        // sent under the lock, so receivers see versions in order and a new
        // subscriber neither misses nor repeats one
        let _ = self.sender.send(event);
        inner.version
    }

    /// This run's mark; see [`EventBus::event_id`].
    pub fn run(&self) -> u64 {
        self.run
    }

    /// An event's ID on the stream: the run and the version, as
    /// `run-version`.
    pub fn event_id(&self, version: u64) -> String {
        format!("{:x}-{version}", self.run)
    }

    /// The version in an event ID, if the ID is from this run.
    pub fn version_in(&self, id: &str) -> Option<u64> {
        let (run, version) = id.trim().split_once('-')?;
        (u64::from_str_radix(run, 16).ok()? == self.run)
            .then(|| version.parse().ok())
            .flatten()
    }

    /// The newest event's version.
    pub fn version(&self) -> u64 {
        self.inner.lock().unwrap_or_else(|p| p.into_inner()).version
    }

    /// Joins the bus. `after` is the last version the client saw, if it is
    /// reconnecting.
    pub fn subscribe(&self, after: Option<u64>) -> Subscription {
        let inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let receiver = self.sender.subscribe();
        let replay = after.and_then(|after| {
            if after > inner.version {
                // a version from another run of the daemon
                return None;
            }
            let oldest = inner.ring.front().map_or(inner.version + 1, |e| e.version);
            (after + 1 >= oldest).then(|| {
                inner
                    .ring
                    .iter()
                    .filter(|e| e.version > after)
                    .cloned()
                    .collect()
            })
        });
        Subscription {
            version: inner.version,
            replay,
            receiver,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use capture_types::{JournalEntry, JournalRecord};

    fn event(n: u64) -> EventKind {
        EventKind::Journal {
            entry: JournalEntry {
                seq: n,
                at_ms: 0,
                device: None,
                record: JournalRecord::Stopping {},
            },
        }
    }

    #[tokio::test]
    async fn versions_rise_and_subscribers_see_them_in_order() {
        let bus = EventBus::new();
        assert_eq!(bus.publish(event(1)), 1);
        let mut sub = bus.subscribe(None);
        assert_eq!(sub.version, 1);
        assert!(sub.replay.is_none(), "a new client starts from a snapshot");
        bus.publish(event(2));
        bus.publish(event(3));
        assert_eq!(sub.receiver.recv().await.unwrap().version, 2);
        assert_eq!(sub.receiver.recv().await.unwrap().version, 3);
        assert_eq!(bus.version(), 3);
    }

    #[test]
    fn a_reconnecting_client_gets_what_it_missed_while_the_ring_holds_it() {
        let bus = EventBus::new();
        for n in 1..=5 {
            bus.publish(event(n));
        }
        let sub = bus.subscribe(Some(3));
        let versions: Vec<_> = sub.replay.unwrap().iter().map(|e| e.version).collect();
        assert_eq!(versions, [4, 5]);
        assert_eq!(bus.subscribe(Some(5)).replay.unwrap(), vec![]);
        assert_eq!(bus.subscribe(Some(0)).replay.unwrap().len(), 5);
        assert!(
            bus.subscribe(Some(99)).replay.is_none(),
            "a version from another run"
        );

        for n in 6..=(RING as u64 + 10) {
            bus.publish(event(n));
        }
        assert!(
            bus.subscribe(Some(3)).replay.is_none(),
            "fell out of the ring"
        );
        let edge = bus.version() - RING as u64;
        assert_eq!(bus.subscribe(Some(edge)).replay.unwrap().len(), RING);
    }

    #[test]
    fn event_ids_carry_the_run() {
        let bus = EventBus::new();
        let id = bus.event_id(17);
        assert_eq!(bus.version_in(&id), Some(17));
        assert_eq!(bus.version_in(&format!("{:x}-17", bus.run() + 1)), None);
        assert_eq!(bus.version_in("17"), None);
        assert_eq!(bus.version_in("garbage-x"), None);
    }
}
