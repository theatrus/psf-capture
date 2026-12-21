//! The analysis worker: a process that measures frames, so one that
//! crashes, hangs or takes seconds stays out of the daemon.
//!
//! The daemon starts one for each camera, at its first frame, by running
//! its own program as `psf-capture worker`. A worker that dies is replaced
//! at the next frame, and so is one that misses its deadline, which is
//! killed. The frame it had is not tried again, since it may be why.
//!
//! They talk over the worker's standard input and output. A request is a
//! JSON header, and then the pixels, little-endian. A reply is JSON. Each
//! JSON text has its length in front, as four little-endian bytes. The
//! worker ends when its input does, so none outlives the daemon.

use capture_device::{Analyst, Frame, frame};
use capture_types::FrameStats;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::ffi::OsString;
use std::io::{Error, ErrorKind, Read, Result, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

/// The longest header or reply, in bytes.
const MAX_JSON: usize = 1 << 20;
/// The largest frame, in pixels, as regain's largest.
const MAX_PIXELS: usize = 512 * 1024 * 1024 / 2;
const CHUNK: usize = 1 << 20;

/// How long a worker may take over a frame, start-up included.
#[derive(Debug, Clone, Copy)]
pub struct Deadline {
    pub base: Duration,
    /// On top, for each million pixels.
    pub per_megapixel: Duration,
}

impl Default for Deadline {
    /// Many times what a frame took on a development computer, since the
    /// rig's may be slow and busy. It is there to end a hang.
    fn default() -> Self {
        Self {
            base: Duration::from_secs(10),
            per_megapixel: Duration::from_secs(1),
        }
    }
}

#[derive(Serialize, Deserialize)]
struct Header {
    width: usize,
    height: usize,
}

/// Measures frames in a worker process.
pub struct Worker {
    program: PathBuf,
    arguments: Vec<OsString>,
    deadline: Deadline,
    running: Option<Running>,
}

struct Running {
    child: Arc<Mutex<Child>>,
    input: ChildStdin,
    output: ChildStdout,
}

impl Worker {
    /// A worker that runs `program` with `arguments`. It starts at the
    /// first frame.
    pub fn new(program: PathBuf, arguments: Vec<OsString>, deadline: Deadline) -> Self {
        Self {
            program,
            arguments,
            deadline,
            running: None,
        }
    }

    /// The worker's process, while it is running.
    pub fn process(&self) -> Option<u32> {
        let mut child = lock(&self.running.as_ref()?.child);
        matches!(child.try_wait(), Ok(None)).then(|| child.id())
    }

    fn start(&self) -> Result<Running> {
        let mut command = Command::new(&self.program);
        command
            .args(&self.arguments)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped());
        apart(&mut command);
        let mut child = command.spawn()?;
        let (Some(input), Some(output)) = (child.stdin.take(), child.stdout.take()) else {
            return Err(Error::other("the worker has no pipes"));
        };
        tracing::debug!(process = child.id(), "analysis worker started");
        Ok(Running {
            child: Arc::new(Mutex::new(child)),
            input,
            output,
        })
    }
}

/// Keeps a Ctrl-C meant for the daemon from the worker, which the daemon
/// ends itself, and on Windows lets capture go first.
fn apart(command: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const BELOW_NORMAL_PRIORITY_CLASS: u32 = 0x0000_4000;
        command.creation_flags(CREATE_NO_WINDOW | BELOW_NORMAL_PRIORITY_CLASS);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
}

fn lock(child: &Mutex<Child>) -> std::sync::MutexGuard<'_, Child> {
    child.lock().unwrap_or_else(|p| p.into_inner())
}

impl Running {
    fn ask(&mut self, frame: &Frame) -> Result<std::result::Result<FrameStats, String>> {
        let header = Header {
            width: frame.width,
            height: frame.height,
        };
        write_json(&mut self.input, &header)?;
        let mut bytes = Vec::with_capacity(CHUNK);
        for pixels in frame.pixels.chunks(CHUNK / 2) {
            bytes.clear();
            bytes.extend(pixels.iter().flat_map(|p| p.to_le_bytes()));
            self.input.write_all(&bytes)?;
        }
        self.input.flush()?;
        read_json(&mut self.output)?.ok_or_else(|| ErrorKind::UnexpectedEof.into())
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        let mut child = lock(&self.child);
        let _ = child.kill();
        let _ = child.wait();
    }
}

impl Analyst for Worker {
    fn analyse(&mut self, frame: &Frame) -> std::result::Result<FrameStats, String> {
        // one that died since the last frame is not this frame's fault
        let alive = self.process().is_some();
        let mut running = match self.running.take().filter(|_| alive) {
            Some(running) => running,
            None => self
                .start()
                .map_err(|e| format!("The analysis worker could not start: {e}"))?,
        };
        let megapixels = frame.pixels.len() as f64 / 1e6;
        let within = self.deadline.base + self.deadline.per_megapixel.mul_f64(megapixels);

        // the pipes have no deadline of their own, but they end with the
        // worker
        let (finished, watched) = mpsc::channel::<()>();
        let child = running.child.clone();
        let watch = std::thread::spawn(move || {
            let late = watched.recv_timeout(within) == Err(mpsc::RecvTimeoutError::Timeout);
            if late {
                let _ = lock(&child).kill();
            }
            late
        });
        let answer = running.ask(frame);
        drop(finished);
        let late = watch.join().unwrap_or(false);
        match answer {
            Ok(result) if !late => {
                self.running = Some(running);
                result
            }
            _ if late => Err(format!(
                "The analysis worker did not finish within {:.0} s",
                within.as_secs_f64()
            )),
            Ok(_) => Err("The analysis worker ended".into()),
            Err(e) => Err(format!("The analysis worker ended early: {e}")),
        }
    }
}

/// The worker's side: measures each frame on `input` until it ends.
pub fn serve(mut input: impl Read, mut output: impl Write) -> Result<()> {
    while let Some(Header { width, height }) = read_json(&mut input)? {
        let pixels = width
            .checked_mul(height)
            .filter(|&n| n > 0 && n <= MAX_PIXELS)
            .ok_or_else(|| Error::new(ErrorKind::InvalidData, "not a frame's size"))?;
        let pixels = read_pixels(&mut input, pixels)?;
        write_json(&mut output, &frame::measure(width, height, pixels))?;
        output.flush()?;
    }
    Ok(())
}

fn read_pixels(input: &mut impl Read, count: usize) -> Result<Vec<u16>> {
    let mut pixels = Vec::with_capacity(count);
    let mut bytes = vec![0; CHUNK];
    while pixels.len() < count {
        let part = &mut bytes[..CHUNK.min((count - pixels.len()) * 2)];
        input.read_exact(part)?;
        let (pairs, _) = part.as_chunks::<2>();
        pixels.extend(pairs.iter().map(|&p| u16::from_le_bytes(p)));
    }
    Ok(pixels)
}

fn write_json(output: &mut impl Write, value: &impl Serialize) -> Result<()> {
    let text = serde_json::to_vec(value)?;
    let length = u32::try_from(text.len()).map_err(Error::other)?;
    output.write_all(&length.to_le_bytes())?;
    output.write_all(&text)
}

/// Reads one JSON text. None if the stream ended before it began.
fn read_json<T: DeserializeOwned>(input: &mut impl Read) -> Result<Option<T>> {
    let mut length = Vec::with_capacity(4);
    input.by_ref().take(4).read_to_end(&mut length)?;
    let length = match <[u8; 4]>::try_from(length.as_slice()) {
        Ok(length) => u32::from_le_bytes(length) as usize,
        Err(_) if length.is_empty() => return Ok(None),
        Err(_) => return Err(ErrorKind::UnexpectedEof.into()),
    };
    if length > MAX_JSON {
        return Err(Error::new(ErrorKind::InvalidData, "too long a message"));
    }
    let mut text = vec![0; length];
    input.read_exact(&mut text)?;
    Ok(Some(serde_json::from_slice(&text)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_go_through_the_pipe_and_back() {
        let pixels: Vec<u16> = (0..64 * 48).map(|i| 600 + i % 7).collect();
        let mut request = Vec::new();
        for _ in 0..2 {
            let header = Header {
                width: 64,
                height: 48,
            };
            write_json(&mut request, &header).unwrap();
            request.extend(pixels.iter().flat_map(|p| p.to_le_bytes()));
        }
        let mut reply = Vec::new();
        serve(request.as_slice(), &mut reply).unwrap();
        let mut reply = reply.as_slice();
        type Answer = std::result::Result<FrameStats, String>;
        for _ in 0..2 {
            let answer: Answer = read_json(&mut reply).unwrap().unwrap();
            assert_eq!(answer, frame::measure(64, 48, pixels.clone()));
        }
        assert!(read_json::<Answer>(&mut reply).unwrap().is_none());

        // a request cut short, or not a request
        assert!(serve(&request[..request.len() - 1], Vec::new()).is_err());
        assert!(serve(&[1, 0][..], Vec::new()).is_err());
        assert!(serve(&[255; 64][..], Vec::new()).is_err());
        let mut absurd = Vec::new();
        let header = Header {
            width: usize::MAX,
            height: 2,
        };
        write_json(&mut absurd, &header).unwrap();
        assert!(serve(absurd.as_slice(), Vec::new()).is_err());
    }
}
