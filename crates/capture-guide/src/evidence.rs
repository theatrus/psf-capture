//! Bounded, in-memory history with independent disk I/O on a fault.
//! A blocked disk cannot delay guide corrections or queue unlimited images.

use capture_device::{Frame, Rig, frame::now_ms};
use capture_types::DeviceId;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

const MAX_BYTES: usize = 64 * 1024 * 1024;
const BEFORE: usize = 4;
const AFTER: usize = 2;

#[derive(Default)]
struct Ring {
    recent: VecDeque<Frame>,
    received: u64,
    pending: Option<Bundle>,
    last: Option<Instant>,
}

struct Bundle {
    at: u64,
    reason: String,
    frames: Vec<Frame>,
    after: usize,
}

pub(crate) struct History {
    ring: Mutex<Ring>,
    send: mpsc::SyncSender<Bundle>,
}

fn bytes(frames: impl Iterator<Item = usize>) -> usize {
    frames.sum::<usize>() * std::mem::size_of::<u16>()
}

impl History {
    pub fn new(rig: Arc<Rig>, camera: DeviceId) -> Self {
        let (send, rx) = mpsc::sync_channel::<Bundle>(1);
        if rig.images().is_some() {
            let worker = std::thread::Builder::new()
                .name("guide evidence".into())
                .spawn(move || {
                    for bundle in rx {
                        for frame in bundle.frames {
                            if let Err(error) =
                                rig.guide_evidence(&camera, frame, bundle.at, &bundle.reason)
                            {
                                tracing::warn!(%error,"guide evidence unavailable");
                                break;
                            }
                        }
                    }
                });
            if let Err(error) = worker {
                tracing::warn!(%error,"guide evidence worker unavailable");
            }
        }
        Self {
            ring: Mutex::default(),
            send,
        }
    }

    pub fn push(&self, frame: &Frame) {
        let mut ring = self.ring.lock().unwrap_or_else(|p| p.into_inner());
        ring.received += 1;
        ring.recent.push_back(frame.clone());
        while ring.recent.len() > BEFORE
            || bytes(ring.recent.iter().map(|f| f.pixels.len())) > MAX_BYTES
        {
            ring.recent.pop_front();
        }
        let Some(pending) = ring.pending.as_mut() else {
            return;
        };
        if pending
            .frames
            .last()
            .is_some_and(|f| f.summary.sequence == frame.summary.sequence)
        {
            return;
        }
        if bytes(
            pending
                .frames
                .iter()
                .map(|f| f.pixels.len())
                .chain([frame.pixels.len()]),
        ) <= MAX_BYTES
        {
            pending.frames.push(frame.clone());
            pending.after += 1;
            if pending.after < AFTER {
                return;
            }
        }
        self.flush(&mut ring);
    }

    /// Setup takes frame zero. Each successful camera capture after
    /// that is numbered from one by Tomoshibi for the entire session.
    /// A late event must never label a newer frame with the old star.
    pub fn frame(&self, number: u32) -> Option<Frame> {
        let ring = self.ring.lock().unwrap_or_else(|p| p.into_inner());
        let back = ring.received.checked_sub(1 + u64::from(number))?;
        ring.recent
            .iter()
            .rev()
            .nth(usize::try_from(back).ok()?)
            .cloned()
    }

    pub fn loss(&self, reason: &str) {
        let mut ring = self.ring.lock().unwrap_or_else(|p| p.into_inner());
        if ring.pending.is_some()
            || ring.recent.is_empty()
            || ring
                .last
                .is_some_and(|at| at.elapsed() < Duration::from_secs(30))
        {
            return;
        }
        ring.last = Some(Instant::now());
        ring.pending = Some(Bundle {
            at: now_ms(),
            reason: reason.into(),
            frames: ring.recent.iter().cloned().collect(),
            after: 0,
        });
    }

    pub fn finish(&self) {
        self.flush(&mut self.ring.lock().unwrap_or_else(|p| p.into_inner()));
    }

    fn flush(&self, ring: &mut Ring) {
        if let Some(bundle) = ring.pending.take()
            && self.send.try_send(bundle).is_err()
        {
            tracing::warn!("guide evidence queue unavailable");
        }
    }
}
