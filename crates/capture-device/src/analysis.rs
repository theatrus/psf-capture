//! Measuring frames without holding up the camera.
//!
//! Each camera has a desk: a thread of its own, with an [`Analyst`] at it,
//! where the owner leaves a frame once it is saved. The owner goes on to
//! the next exposure at once. One frame waits at a desk; a newer one takes
//! its place, so a run of short exposures is measured as often as the
//! analyst can keep up and never piles up in memory.
//!
//! The daemon's analyst is a process of its own (`capture-imaging`).
//! [`InProcess`] is for tests, and for rigs that need no more.

use crate::Frame;
use capture_types::{FrameAnalysis, FrameStats};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};

/// Whatever measures frames.
pub trait Analyst: Send {
    /// Measures one frame. It may take seconds, but not forever: an
    /// analyst has a deadline of its own. `Err` says why it could not.
    fn analyse(&mut self, frame: &Frame) -> Result<FrameStats, String>;
}

/// Makes the analyst for each camera.
pub type Analysts = Arc<dyn Fn() -> Box<dyn Analyst> + Send + Sync>;

/// Measures on the desk's own thread.
#[derive(Debug, Clone, Copy, Default)]
pub struct InProcess;

impl Analyst for InProcess {
    fn analyse(&mut self, frame: &Frame) -> Result<FrameStats, String> {
        crate::frame::measure(frame.width, frame.height, frame.pixels.to_vec())
    }
}

/// Where an owner leaves frames to be measured. Dropping it ends its
/// thread, after the frame in hand.
pub(crate) struct Desk(Arc<Slot>);

#[derive(Default)]
struct Slot {
    waiting: Mutex<Waiting>,
    changed: Condvar,
}

#[derive(Default)]
struct Waiting {
    frame: Option<Frame>,
    closed: bool,
}

impl Slot {
    fn lock(&self) -> MutexGuard<'_, Waiting> {
        self.waiting.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// The next frame, once there is one. None when the desk has closed.
    fn next(&self) -> Option<Frame> {
        let mut waiting = self
            .changed
            .wait_while(self.lock(), |w| w.frame.is_none() && !w.closed)
            .unwrap_or_else(|p| p.into_inner());
        match waiting.closed {
            true => None,
            false => waiting.frame.take(),
        }
    }
}

impl Desk {
    /// Opens a desk whose results go to `done`.
    pub(crate) fn open(
        name: String,
        mut analyst: Box<dyn Analyst>,
        done: impl Fn(FrameAnalysis) + Send + 'static,
    ) -> std::io::Result<Self> {
        let slot = Arc::new(Slot::default());
        let own = slot.clone();
        std::thread::Builder::new().name(name).spawn(move || {
            while let Some(frame) = own.next() {
                let sequence = frame.summary.sequence;
                done(match analyst.analyse(&frame) {
                    Ok(stats) => FrameAnalysis::Done { sequence, stats },
                    Err(reason) => FrameAnalysis::Failed { sequence, reason },
                });
            }
        })?;
        Ok(Self(slot))
    }

    /// Leaves a frame to be measured, in place of any still waiting.
    pub(crate) fn put(&self, frame: Frame) {
        self.0.lock().frame = Some(frame);
        self.0.changed.notify_one();
    }
}

impl Drop for Desk {
    fn drop(&mut self) {
        self.0.lock().closed = true;
        self.0.changed.notify_one();
    }
}
