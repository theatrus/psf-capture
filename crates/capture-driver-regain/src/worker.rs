//! What the drivers of one worker each share: starting it, hearing why it
//! ended, and trying again when its device is not there.

use crate::{Workers, runtime};
use anyhow::{Context, Result, anyhow};
use capture_device::DeviceError;
use regain_core::accessory::AccessoryWorker;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, BufReader};

/// How long to wait after a failed attempt to connect; twice as long each
/// time, up to the most.
const FIRST_WAIT: Duration = Duration::from_secs(1);
const LONGEST_WAIT: Duration = Duration::from_secs(30);

/// A worker on newline JSON, and the runtime that drives its pipes.
pub(crate) struct Started {
    pub worker: AccessoryWorker,
    pub runtime: tokio::runtime::Runtime,
    pub said: LastWords,
}

/// The last thing a worker wrote to its stderr.
pub(crate) struct LastWords {
    line: Arc<Mutex<String>>,
    reader: tokio::task::JoinHandle<()>,
}

/// Starts `regain-device` with `arguments`.
pub(crate) fn start(workers: &Workers, arguments: &[String]) -> Result<Started> {
    let runtime = runtime()?;
    let mut command = tokio::process::Command::new(workers.executable());
    command
        .args(arguments)
        .kill_on_drop(true)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let device = arguments[..2.min(arguments.len())].join(" ");
    let line = Arc::new(Mutex::new(String::new()));
    let said = line.clone();
    let (worker, reader) = runtime.block_on(async {
        let mut child = command
            .spawn()
            .with_context(|| format!("Could not start {}", workers.executable().display()))?;
        let stderr = child.stderr.take().context("The worker has no stderr")?;
        let reader = tokio::spawn(async move {
            let mut lines = BufReader::new(stderr).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if !line.trim().is_empty() {
                    tracing::debug!("the worker of {device}: {line}");
                    *said.lock().unwrap_or_else(|p| p.into_inner()) = line;
                }
            }
        });
        anyhow::Ok((AccessoryWorker::new(child)?, reader))
    })?;
    Ok(Started {
        worker,
        runtime,
        said: LastWords { line, reader },
    })
}

impl LastWords {
    /// Why a worker that has just ended did, in its own words if it left
    /// any.
    pub fn explain(self, runtime: &tokio::runtime::Runtime, error: anyhow::Error) -> anyhow::Error {
        let _ = runtime
            .block_on(async { tokio::time::timeout(Duration::from_secs(1), self.reader).await });
        let line = self.line.lock().unwrap_or_else(|p| p.into_inner());
        match line.strip_prefix("Error: ").unwrap_or(&line) {
            "" => error,
            words => anyhow!("{words}"),
        }
    }
}

/// When to connect a device that is not there, and why it is not.
pub(crate) struct Retry {
    what: &'static str,
    reason: String,
    next: Instant,
    wait: Duration,
}

impl Retry {
    /// Ready to try for the first time.
    pub fn new(what: &'static str) -> Self {
        Self {
            what,
            reason: "It has not been connected yet".into(),
            next: Instant::now(),
            wait: FIRST_WAIT,
        }
    }

    pub fn due(&self) -> bool {
        Instant::now() >= self.next
    }

    pub fn connected(&mut self) {
        self.wait = FIRST_WAIT;
    }

    /// An attempt failed: the next comes later. It is logged once for each
    /// reason.
    pub fn failed(&mut self, error: &anyhow::Error) -> DeviceError {
        let reason = format!("{error:#}");
        if reason != self.reason {
            tracing::warn!("could not connect {}, trying again: {reason}", self.what);
            self.reason = reason;
        }
        self.next = Instant::now() + self.wait;
        self.wait = (self.wait * 2).min(LONGEST_WAIT);
        self.lost()
    }

    /// The device has gone: the next look tries to connect it.
    pub fn gone(&mut self, reason: String) -> DeviceError {
        tracing::warn!("lost {}: {reason}", self.what);
        self.reason = reason;
        self.next = Instant::now();
        self.lost()
    }

    /// The device was let go, and may be connected again at once.
    pub fn let_go(&mut self, reason: &str) {
        self.reason = reason.into();
        self.next = Instant::now();
    }

    /// Leaves it alone for a while first.
    pub fn after(&mut self, wait: Duration) {
        self.next = Instant::now() + wait;
    }

    pub fn lost(&self) -> DeviceError {
        let reason = self.reason.trim_end_matches('.');
        DeviceError::Lost(format!("{reason}. The daemon keeps trying"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_tries_at_once_then_less_and_less_often() {
        let mut retry = Retry::new("the thing");
        assert!(retry.due());
        for seconds in [1, 2, 4, 8, 16, 30, 30] {
            retry.failed(&anyhow!("Not there."));
            assert!(!retry.due());
            let left = retry.next - Instant::now();
            assert!(left <= Duration::from_secs(seconds), "{left:?}");
            assert!(left > Duration::from_secs(seconds - 1), "{left:?}");
        }
        let lost = "Not there. The daemon keeps trying";
        assert_eq!(retry.lost(), DeviceError::Lost(lost.into()));
        retry.connected();
        retry.gone("Unplugged".into());
        assert!(retry.due());
        retry.failed(&anyhow!("Not there."));
        assert!(retry.next - Instant::now() <= Duration::from_secs(1));
    }
}
