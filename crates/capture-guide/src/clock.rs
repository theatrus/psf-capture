//! The guider's clock.

use std::sync::mpsc::{Receiver, RecvTimeoutError};

use tomoshibi_runtime::clock::{Clock, SystemClock};
use tomoshibi_runtime::command::Request;

/// The computer's clocks, with local time in the guide log. PHD2 writes that,
/// and the programs that show its logs expect it.
#[derive(Clone, Copy, Default)]
pub(crate) struct LocalClock(SystemClock);

impl Clock for LocalClock {
    fn now_ms(&self) -> u64 {
        self.0.now_ms()
    }

    fn unix_time(&self) -> f64 {
        self.0.unix_time()
    }

    fn timestamp(&self) -> String {
        chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string()
    }

    fn wait_for(&self, ms: u64, messages: &Receiver<Request>) -> Result<Request, RecvTimeoutError> {
        self.0.wait_for(ms, messages)
    }
}
