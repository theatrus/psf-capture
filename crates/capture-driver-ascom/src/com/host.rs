//! Framing and process lifetime. A worker owns both blocking pipe ends,
//! never the child handle. Even a driver stuck in the COM call, or a host
//! that never reads stdin again, cannot hold the device owner indefinitely.
use super::{Bundle, Result};
use capture_device::{DeviceError, Interrupt};
use serde::Deserialize;
use serde_json::Value;
use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

fn lost(why: impl std::fmt::Display) -> DeviceError {
    DeviceError::Lost(format!("ASCOM host: {why}"))
}

#[derive(Deserialize)]
struct Header {
    ok: bool,
    value: Option<Value>,
    bytes: Option<usize>,
    kind: Option<String>,
    error: Option<String>,
}

enum Reply {
    Json(Value),
    Pixels(Arc<[u16]>),
}

struct Call {
    line: Vec<u8>,
    pixels: Option<usize>,
    reply: mpsc::SyncSender<Result<Reply>>,
}

fn read_reply(input: &mut impl BufRead, pixels: Option<usize>) -> Result<Reply> {
    let mut line = Vec::new();
    input
        .take(1024 * 1024)
        .read_until(b'\n', &mut line)
        .map_err(lost)?;
    if line.last() != Some(&b'\n') {
        return Err(lost("incomplete reply"));
    }
    let h: Header = serde_json::from_slice(&line).map_err(lost)?;
    if !h.ok {
        let why = h.error.unwrap_or_else(|| "ASCOM driver error".into());
        return Err(match h.kind.as_deref() {
            Some("unsupported") => DeviceError::Rejected(why),
            Some("failed") => DeviceError::Failed(why),
            _ => lost(why),
        });
    }
    match (pixels, h.bytes) {
        (None, None) => Ok(Reply::Json(h.value.unwrap_or_default())),
        (Some(n), Some(size)) if n > 0 && n <= 256 * 1024 * 1024 && size == n * 2 => {
            let mut frame: Arc<[u16]> = std::iter::repeat_n(0, n).collect();
            let mut strip = vec![0; 128 * 1024];
            for chunk in Arc::get_mut(&mut frame)
                .unwrap()
                .chunks_mut(strip.len() / 2)
            {
                let bytes = &mut strip[..chunk.len() * 2];
                input.read_exact(bytes).map_err(lost)?;
                for (pixel, pair) in chunk.iter_mut().zip(bytes.as_chunks::<2>().0) {
                    *pixel = u16::from_le_bytes(*pair);
                }
            }
            Ok(Reply::Pixels(frame))
        }
        _ => Err(lost("unexpected frame size")),
    }
}

fn exchange(call: &Call, output: &mut impl Write, input: &mut impl BufRead) -> Result<Reply> {
    output
        .write_all(&call.line)
        .and_then(|()| output.flush())
        .map_err(lost)?;
    read_reply(input, call.pixels)
}

pub(super) struct Host {
    child: Child,
    requests: mpsc::SyncSender<Call>,
    _dir: tempfile::TempDir,
}

impl Host {
    pub fn spawn(bits: u8, bundle: Bundle) -> Result<Self> {
        use std::os::windows::process::CommandExt;
        let exe: &[u8] = match (bundle, bits) {
            (Bundle::Installed, 32) => include_bytes!(concat!(env!("OUT_DIR"), "/ascom-x86.exe")),
            (Bundle::Installed, 64) => include_bytes!(concat!(env!("OUT_DIR"), "/ascom-x64.exe")),
            #[cfg(test)]
            (Bundle::Fixture, 32) => include_bytes!(concat!(env!("OUT_DIR"), "/fixture-x86.exe")),
            #[cfg(test)]
            (Bundle::Fixture, 64) => include_bytes!(concat!(env!("OUT_DIR"), "/fixture-x64.exe")),
            _ => {
                return Err(DeviceError::Rejected(
                    "Choose a 32-bit or 64-bit driver".into(),
                ));
            }
        };
        let dir = tempfile::Builder::new()
            .prefix("psf-ascom-")
            .tempdir()
            .map_err(lost)?;
        let path = dir.path().join(format!("psf-ascom-{bits}.exe"));
        std::fs::File::create_new(&path)
            .and_then(|mut f| f.write_all(exe))
            .map_err(lost)?;
        let mut child = Command::new(&path)
            .current_dir(dir.path())
            .creation_flags(0x0800_0000) // CREATE_NO_WINDOW. Driver dialogs use the desktop.
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(lost)?;
        let mut output = child.stdin.take().unwrap();
        let mut input = BufReader::new(child.stdout.take().unwrap());
        let (requests, rx) = mpsc::sync_channel::<Call>(1);
        let host = Self {
            child,
            requests,
            _dir: dir,
        };
        std::thread::Builder::new()
            .name(format!("ascom-{bits}-pipe"))
            .spawn(move || {
                while let Ok(call) = rx.recv() {
                    let reply = exchange(&call, &mut output, &mut input);
                    let broken = matches!(reply, Err(DeviceError::Lost(_)));
                    if call.reply.send(reply).is_err() || broken {
                        break;
                    }
                }
            })
            .map_err(lost)?;
        Ok(host)
    }

    fn call(
        &mut self,
        request: Value,
        pixels: Option<usize>,
        limit: Duration,
        stop: Option<&Interrupt>,
    ) -> Result<Reply> {
        let end = Instant::now() + limit;
        let mut line = serde_json::to_vec(&request).map_err(lost)?;
        line.push(b'\n');
        let (reply, rx) = mpsc::sync_channel(1);
        self.requests
            .try_send(Call {
                line,
                pixels,
                reply,
            })
            .map_err(|_| lost("closed"))?;
        loop {
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(lost("driver timed out"));
            }
            if stop.is_some_and(Interrupt::is_raised) {
                return Err(DeviceError::Aborted("Image transfer cancelled".into()));
            }
            let wait = if stop.is_some() {
                left.min(Duration::from_millis(40))
            } else {
                left
            };
            match rx.recv_timeout(wait) {
                Ok(result) => return result,
                Err(mpsc::RecvTimeoutError::Timeout) => (),
                Err(_) => return Err(lost("exited")),
            }
        }
    }

    pub fn json(&mut self, request: Value, limit: Duration) -> Result<Value> {
        match self.call(request, None, limit, None)? {
            Reply::Json(value) => Ok(value),
            _ => Err(lost("expected a status reply")),
        }
    }

    pub fn image(&mut self, width: usize, height: usize, stop: &Interrupt) -> Result<Arc<[u16]>> {
        let n = width
            .checked_mul(height)
            .filter(|&n| n > 0 && n <= 256 * 1024 * 1024)
            .ok_or_else(|| DeviceError::Rejected("Check image dimensions".into()))?;
        let request = serde_json::json!({"op":"image","width":width,"height":height});
        match self.call(request, Some(n), Duration::from_secs(90), Some(stop))? {
            Reply::Pixels(frame) => Ok(frame),
            _ => Err(lost("expected camera pixels")),
        }
    }

    #[cfg(test)]
    pub fn marker(&self) -> std::path::PathBuf {
        self._dir.path().join("start")
    }

    pub fn close(&mut self) {
        if self
            .json(serde_json::json!({"op":"close"}), Duration::from_secs(3))
            .is_ok()
        {
            let start = Instant::now();
            while matches!(self.child.try_wait(), Ok(None))
                && start.elapsed() < Duration::from_millis(250)
            {
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        // Kill only our own helper, never an external COM server.
        if !matches!(self.child.try_wait(), Ok(Some(_))) && self.child.kill().is_ok() {
            let _ = self.child.wait();
        }
    }
}
