//! Whose turn it is with a camera: an exposure run's, or that of someone who
//! borrowed it.

use capture_types::DeviceId;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard};
use tokio::sync::watch;

#[derive(Default)]
struct Camera {
    /// Counts the turns, so that whoever had an earlier one sees it end.
    turns: watch::Sender<u64>,
    lent: bool,
}

type Cameras = BTreeMap<DeviceId, Camera>;

#[derive(Clone, Default)]
pub(crate) struct Turns(Arc<Mutex<Cameras>>);

/// One turn with a camera.
pub(crate) struct Turn(watch::Receiver<u64>);

impl Turn {
    /// Returns once another turn has begun.
    pub(crate) async fn over(&mut self) {
        if self.0.changed().await.is_err() {
            // no turn follows
            std::future::pending::<()>().await;
        }
    }
}

/// Keeps the camera lent until it is dropped.
pub(crate) struct Loan {
    turns: Turns,
    camera: DeviceId,
}

impl Drop for Loan {
    fn drop(&mut self) {
        if let Some(camera) = self.turns.lock().get_mut(&self.camera) {
            camera.lent = false;
        }
    }
}

impl Turns {
    fn lock(&self) -> MutexGuard<'_, Cameras> {
        self.0.lock().unwrap_or_else(|p| p.into_inner())
    }

    pub(crate) fn lent(&self, camera: &DeviceId) -> bool {
        self.lock().get(camera).is_some_and(|c| c.lent)
    }

    /// Begins a turn, which ends the one before.
    pub(crate) fn next(&self, camera: &DeviceId) -> Turn {
        let mut cameras = self.lock();
        let turns = &cameras.entry(camera.clone()).or_default().turns;
        turns.send_modify(|n| *n += 1);
        Turn(turns.subscribe())
    }

    /// Lends a camera. None if it is lent already.
    pub(crate) fn lend(&self, camera: &DeviceId) -> Option<Loan> {
        let mut cameras = self.lock();
        let lent = &mut cameras.entry(camera.clone()).or_default().lent;
        (!std::mem::replace(lent, true)).then(|| Loan {
            turns: self.clone(),
            camera: camera.clone(),
        })
    }
}
