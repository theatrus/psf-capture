//! Measuring and solving frames without holding up the camera.
//!
//! Each camera has a desk: a thread of its own, with an [`Analyst`] at it,
//! where the owner leaves a frame once it is saved. The owner goes on to
//! the next exposure at once. One frame waits at a desk; a newer one takes
//! its place, so a run of short exposures is measured as often as the
//! analyst can keep up and never piles up in memory. A focus frame alone
//! keeps its place, since a focus curve needs every point. Whoever takes
//! those must wait for their results.
//!
//! A light is solved once it is measured, unless another frame already
//! waits: measurements matter more in a quick run, and a solve can take
//! seconds. So the newest light always gets its solve in the end.
//!
//! The daemon's analyst is a process of its own (`capture-imaging`).
//! [`InProcess`] is for tests, and for rigs that need no more.

use crate::Frame;
use crate::images::Exposure;
use capture_types::{
    DeviceId, DeviceSummary, FrameAnalysis, FrameSolve, FrameStats, ImageType, PlateSolution,
};
use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};

/// Whatever measures frames.
pub trait Analyst: Send {
    /// Measures one frame. It may take seconds, but not forever: an
    /// analyst has a deadline of its own. `Err` says why it could not.
    fn analyse(&mut self, frame: &Frame) -> Result<FrameStats, String>;

    /// Finds where a light points, right after `analyse` has had its
    /// frame. It has a deadline too.
    fn solve(&mut self, exposure: &Exposure) -> Result<PlateSolution, String> {
        let _ = exposure;
        Err("Nothing here solves frames".into())
    }
}

/// What a desk found.
pub(crate) enum Finding {
    Analysis(FrameAnalysis),
    Solve(FrameSolve),
}

/// A frame and what was around it, as [`Exposure`] has them.
#[derive(Clone)]
pub(crate) struct Job {
    pub camera: DeviceId,
    pub frame: Frame,
    pub before: Vec<DeviceSummary>,
    pub after: Vec<DeviceSummary>,
    /// Where it is saved, if not in the usual folder.
    pub folder: Option<String>,
    /// What is in the picture.
    pub object: Option<String>,
}

/// Makes the analyst for each camera.
pub type Analysts = Arc<dyn Fn() -> Box<dyn Analyst> + Send + Sync>;

/// Measures on the desk's own thread.
#[derive(Debug, Clone, Copy, Default)]
pub struct InProcess;

impl Analyst for InProcess {
    fn analyse(&mut self, frame: &Frame) -> Result<FrameStats, String> {
        crate::frame::measure_with_profile(
            frame.width,
            frame.height,
            &frame.pixels,
            frame.sensor.bayer,
            frame.summary.image_type == ImageType::Focus,
            frame.metadata.optics.star_profile.unwrap_or_default(),
        )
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
    /// The next first.
    jobs: VecDeque<Job>,
    closed: bool,
}

impl Slot {
    fn lock(&self) -> MutexGuard<'_, Waiting> {
        self.waiting.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// The next frame, once there is one. None when the desk has closed.
    fn next(&self) -> Option<Job> {
        let mut waiting = self
            .changed
            .wait_while(self.lock(), |w| w.jobs.is_empty() && !w.closed)
            .unwrap_or_else(|p| p.into_inner());
        match waiting.closed {
            true => None,
            false => waiting.jobs.pop_front(),
        }
    }

    /// Whether there is something better to do than solve the last frame.
    fn busy(&self) -> bool {
        let waiting = self.lock();
        !waiting.jobs.is_empty() || waiting.closed
    }
}

impl Desk {
    /// Opens a desk whose results go to `done`.
    pub(crate) fn open(
        name: String,
        mut analyst: Box<dyn Analyst>,
        done: impl Fn(Option<u64>, Finding) + Send + 'static,
    ) -> std::io::Result<Self> {
        let slot = Arc::new(Slot::default());
        let own = slot.clone();
        std::thread::Builder::new().name(name).spawn(move || {
            while let Some(job) = own.next() {
                let sequence = job.frame.summary.sequence;
                let (analysis, failed) = match analyst.analyse(&job.frame) {
                    Ok(stats) => (FrameAnalysis::Done { sequence, stats }, None),
                    Err(reason) => {
                        let failed = Some(reason.clone());
                        (FrameAnalysis::Failed { sequence, reason }, failed)
                    }
                };
                let issued = job.frame.summary.capture_id;
                done(issued, Finding::Analysis(analysis));
                if job.frame.summary.image_type != ImageType::Light || own.busy() {
                    continue;
                }
                // a frame that could not be measured is not tried again
                let solved = match failed {
                    Some(reason) => Err(reason),
                    None => analyst.solve(&Exposure {
                        camera: &job.camera,
                        frame: &job.frame,
                        before: &job.before,
                        after: &job.after,
                        folder: job.folder.as_deref(),
                        object: job.object.as_deref(),
                    }),
                };
                done(
                    issued,
                    Finding::Solve(match solved {
                        Ok(solution) => FrameSolve::Solved { sequence, solution },
                        Err(reason) => FrameSolve::Failed { sequence, reason },
                    }),
                );
            }
        })?;
        Ok(Self(slot))
    }

    /// Leaves a frame to be measured, in place of any still waiting but
    /// focus frames.
    pub(crate) fn put(&self, job: Job) {
        let mut waiting = self.0.lock();
        waiting
            .jobs
            .retain(|j| j.frame.summary.image_type == ImageType::Focus);
        waiting.jobs.push_back(job);
        drop(waiting);
        self.0.changed.notify_one();
    }
}

impl Drop for Desk {
    fn drop(&mut self) {
        self.0.lock().closed = true;
        self.0.changed.notify_one();
    }
}
