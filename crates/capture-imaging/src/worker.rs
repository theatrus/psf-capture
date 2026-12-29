//! The analysis worker: a process that measures frames and solves them, so
//! one that crashes, hangs or takes seconds stays out of the daemon.
//!
//! The daemon starts one for each camera, at its first frame, by running
//! its own program as `psf-capture worker`. A worker that dies is replaced
//! at the next frame, and so is one that misses its deadline, which is
//! killed. The frame it had is not tried again, since it may be why.
//!
//! They talk over the worker's standard input and output, in requests and
//! replies of JSON, each with its length in front, as four little-endian
//! bytes. The pixels of a frame to measure follow their request, also
//! little-endian. A request to solve is about the frame that was measured
//! last. The worker ends when its input does, so none outlives the daemon.

mod scale;

use self::scale::MeasuredScale;
use crate::header;
use crate::solver::{Hint, Solver};
use capture_astro::separation_arcsec;
use capture_device::images::Exposure;
use capture_device::{Analyst, Frame, frame};
use capture_types::{FrameStats, ImageType, PlateSolution};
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

/// How long a worker may take to measure a frame, start-up included. A
/// solve has this on top of its own limit.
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
enum Request {
    /// The frame's pixels follow.
    Measure {
        width: usize,
        height: usize,
        bayer: Option<String>,
        /// Look for stars far out of focus too.
        defocused: bool,
        #[serde(default)]
        star_profile: capture_types::StarProfile,
    },
    /// Solves the frame measured last.
    Solve(Hint),
}

/// Measures and solves frames in a worker process.
pub struct Worker {
    program: PathBuf,
    arguments: Vec<OsString>,
    deadline: Deadline,
    running: Option<Running>,
    scale: Option<MeasuredScale>,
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
            scale: None,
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
    /// Sends a request, with the pixels that belong to it, and reads the
    /// reply.
    fn ask<T: DeserializeOwned>(&mut self, request: &Request, pixels: &[u16]) -> Result<T> {
        write_json(&mut self.input, request)?;
        let mut bytes = Vec::with_capacity(CHUNK);
        for pixels in pixels.chunks(CHUNK / 2) {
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

impl Worker {
    fn within(&self, frame: &Frame) -> Duration {
        let megapixels = frame.pixels.len() as f64 / 1e6;
        self.deadline.base + self.deadline.per_megapixel.mul_f64(megapixels)
    }

    /// Has a running worker answer one request, and keeps the worker if it
    /// did.
    fn ask<T: DeserializeOwned>(
        &mut self,
        mut running: Running,
        request: &Request,
        pixels: &[u16],
        within: Duration,
    ) -> std::result::Result<T, String> {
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
        let answer = running.ask(request, pixels);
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

impl Analyst for Worker {
    fn analyse(&mut self, frame: &Frame) -> std::result::Result<FrameStats, String> {
        // one that died since the last frame is not this frame's fault
        let alive = self.process().is_some();
        let running = match self.running.take().filter(|_| alive) {
            Some(running) => running,
            None => self
                .start()
                .map_err(|e| format!("The analysis worker could not start: {e}"))?,
        };
        let request = Request::Measure {
            width: frame.width,
            height: frame.height,
            bayer: frame.sensor.bayer.map(Into::into),
            defocused: frame.summary.image_type == ImageType::Focus,
            star_profile: frame.metadata.optics.star_profile.unwrap_or_default(),
        };
        let within = self.within(frame);
        self.ask(running, &request, &frame.pixels, within)
    }

    fn solve(&mut self, exposure: &Exposure) -> std::result::Result<PlateSolution, String> {
        let frame = exposure.frame;
        let mount = header::pointing(exposure).map(|(center, _)| center);
        let hint = Hint {
            center: mount,
            scale_arcsec: self
                .scale
                .as_ref()
                .and_then(|scale| scale.for_frame(exposure.camera, frame))
                .or_else(|| frame.nominal_scale_arcsec()),
            bayer: frame.sensor.bayer.map(Into::into),
        };
        // it holds the frame, which another would not
        let running = self
            .running
            .take()
            .ok_or("The analysis worker ended before the solve")?;
        let within = self.within(frame) + hint.limit();
        let mut solution: PlateSolution = self.ask(running, &Request::Solve(hint), &[], within)?;
        self.scale = MeasuredScale::new(exposure.camera, frame, solution.scale_arcsec);
        let center = (solution.ra_hours * 15.0, solution.dec_degrees);
        // a lost position guides no solve, but how far off it is tells
        // whether it was lost after all
        solution.mount_offset_arcsec =
            header::reported(exposure).map(|at| separation_arcsec(at, center));
        Ok(solution)
    }
}

/// The worker's side: answers each request on `input` until it ends.
/// `catalogs` is where Seiza's catalogs are, if not in the usual places.
pub fn serve(
    mut input: impl Read,
    mut output: impl Write,
    catalogs: Option<PathBuf>,
) -> Result<()> {
    let mut solver = Solver::new(catalogs);
    let mut last = None;
    while let Some(request) = read_json(&mut input)? {
        match request {
            Request::Measure {
                width,
                height,
                bayer,
                defocused,
                star_profile,
            } => {
                // the last frame goes first: the next may be as large
                drop(last.take());
                let pixels = width
                    .checked_mul(height)
                    .filter(|&n| n > 0 && n <= MAX_PIXELS)
                    .ok_or_else(|| Error::new(ErrorKind::InvalidData, "not a frame's size"))?;
                let pixels = read_pixels(&mut input, pixels)?;
                write_json(
                    &mut output,
                    &frame::measure_with_profile(
                        width,
                        height,
                        &pixels,
                        bayer.as_deref(),
                        defocused,
                        star_profile,
                    ),
                )?;
                last = Some((width, height, pixels));
            }
            Request::Solve(hint) => {
                let answer = match last.take() {
                    Some((width, height, pixels)) => solver.solve(width, height, pixels, &hint),
                    None => Err("There is no frame to solve".into()),
                };
                write_json(&mut output, &answer)?;
            }
        }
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
            let header = Request::Measure {
                width: 64,
                height: 48,
                bayer: None,
                defocused: false,
                star_profile: Default::default(),
            };
            write_json(&mut request, &header).unwrap();
            request.extend(pixels.iter().flat_map(|p| p.to_le_bytes()));
        }
        let mut reply = Vec::new();
        serve(request.as_slice(), &mut reply, None).unwrap();
        let mut reply = reply.as_slice();
        type Answer = std::result::Result<FrameStats, String>;
        for _ in 0..2 {
            let answer: Answer = read_json(&mut reply).unwrap().unwrap();
            assert_eq!(answer, frame::measure(64, 48, &pixels, None, false));
        }
        assert!(read_json::<Answer>(&mut reply).unwrap().is_none());

        // a request cut short, or not a request
        assert!(serve(&request[..request.len() - 1], Vec::new(), None).is_err());
        assert!(serve(&[1, 0][..], Vec::new(), None).is_err());
        assert!(serve(&[255; 64][..], Vec::new(), None).is_err());
        let mut absurd = Vec::new();
        let header = Request::Measure {
            width: usize::MAX,
            height: 2,
            bayer: None,
            defocused: false,
            star_profile: Default::default(),
        };
        write_json(&mut absurd, &header).unwrap();
        assert!(serve(absurd.as_slice(), Vec::new(), None).is_err());
    }
}
