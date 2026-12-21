//! How an abort reaches a command that is still running.
//!
//! An owner runs one command at a time, so an abort that only joined the
//! queue would wait for the move or exposure it is meant to end. The
//! handle raises the device's interrupt before it queues the abort. The
//! running command sees that, ends early and leaves the device stopped;
//! commands queued ahead of the abort are refused; then the abort itself
//! runs and lowers the interrupt. A command sent after the abort is behind
//! it in the queue, so it runs as usual.

use crate::DeviceError;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::watch;

/// How often a sleeping command looks for an abort.
const LOOK: Duration = Duration::from_millis(5);

/// Raised while an abort waits for the device. A driver looks at it
/// wherever a command waits.
#[derive(Debug, Clone)]
pub struct Interrupt(Arc<watch::Sender<usize>>);

impl Default for Interrupt {
    fn default() -> Self {
        Self(Arc::new(watch::Sender::new(0)))
    }
}

impl Interrupt {
    /// Counts one more abort on its way. The handle does this; a driver
    /// never should, outside its tests.
    pub fn raise(&self) {
        self.0.send_modify(|aborts| *aborts += 1);
    }

    /// Counts one abort as arrived.
    pub(crate) fn lower(&self) {
        self.0
            .send_modify(|aborts| *aborts = aborts.saturating_sub(1));
    }

    pub fn is_raised(&self) -> bool {
        *self.0.borrow() > 0
    }

    /// Fails once raised, for use before starting something new.
    pub fn check(&self) -> Result<(), DeviceError> {
        if self.is_raised() {
            return Err(DeviceError::Aborted(
                "Aborted before it was sent to the device".into(),
            ));
        }
        Ok(())
    }

    /// Completes once raised.
    pub async fn raised(&self) {
        // the sender is `self`, so the wait cannot fail
        let _ = self.0.subscribe().wait_for(|aborts| *aborts > 0).await;
    }

    /// Sleeps for `length`, or until raised. Returns whether it slept for
    /// all of it.
    pub fn sleep(&self, length: Duration) -> bool {
        let end = Instant::now() + length;
        loop {
            if self.is_raised() {
                return false;
            }
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return true;
            }
            std::thread::sleep(left.min(LOOK));
        }
    }
}
