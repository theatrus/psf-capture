//! Workers for analysis and preview rendering live in separate processes, so
//! one that crashes, hangs or takes seconds stays out of the daemon.
//!
//! The daemon starts one for each camera, at its first frame, by running
//! its own program as `psf-capture worker`. Preview requests have their
//! own small pool and send pixels with each request. An exit is recovered
//! on the next request. A worker past its deadline is killed. Its request
//! is not tried automatically, since it may be the cause.
//!
//! They talk over the worker's standard input and output, in requests and
//! replies of JSON, each with its length in front, as four little-endian
//! bytes. The pixels of a frame to measure follow their request, also
//! little-endian. A request to solve is about the frame that was measured
//! last. A preview reply gives a length followed by JPEG or PNG bytes.
//! The worker ends when its input does, so none outlives the daemon.

mod scale;

use self::scale::MeasuredScale;
use crate::header;
use crate::preview::{Render, View};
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
pub(crate) const MAX_PIXELS: usize = 512 * 1024 * 1024 / 2;
// Room for the largest RGB tile with PNG or JPEG overhead.
const MAX_PREVIEW: usize = 24 * 1024 * 1024;
#[cfg(target_endian = "big")]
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
    Preview(Render),
    StackAdd {
        width: usize,
        height: usize,
        bayer: bool,
        expected: u32,
    },
    StackPreview {
        expected: u32,
    },
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Work {
    Analyse,
    Preview,
    Stack,
}

/// Measures and solves frames in a worker process.
pub struct Worker {
    program: PathBuf,
    arguments: Vec<OsString>,
    deadline: Deadline,
    work: Work,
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
            work: Work::Analyse,
            running: None,
            scale: None,
        }
    }

    /// A renderer owns a small pool. Two simultaneous preview requests
    /// should not each start a thread per core on top of analysis.
    pub fn for_preview(program: PathBuf) -> Self {
        Self {
            work: Work::Preview,
            ..Self::new(program, vec!["worker".into()], Deadline::default())
        }
    }

    /// A dedicated live stack. Use a small pool so image registration
    /// can run alongside guiding, focus and the regular preview workers.
    pub fn for_stack(program: PathBuf) -> Self {
        Self {
            work: Work::Stack,
            ..Self::new(program, vec!["worker".into()], Deadline::default())
        }
    }

    /// The worker's process, while it is running.
    pub fn process(&self) -> Option<u32> {
        let mut child = lock(&self.running.as_ref()?.child);
        matches!(child.try_wait(), Ok(None)).then(|| child.id())
    }

    fn start(&self) -> Result<Running> {
        let mut command = Command::new(&self.program);
        if cfg!(windows) || self.work != Work::Analyse {
            let cores = std::thread::available_parallelism().map_or(1, usize::from);
            let threads = std::env::var("RAYON_NUM_THREADS")
                .ok()
                .and_then(|v| v.parse::<usize>().ok())
                .filter(|n| *n > 0)
                .unwrap_or(cores);
            command.env(
                "RAYON_NUM_THREADS",
                worker_threads(self.work, cores, threads).to_string(),
            );
        }
        command
            .args(&self.arguments)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped());
        apart(&mut command);
        let mut child = command.spawn()?;
        let (Some(input), Some(output)) = (child.stdin.take(), child.stdout.take()) else {
            return Err(Error::other("the worker has no pipes"));
        };
        tracing::debug!(process = child.id(), "image worker started");
        Ok(Running {
            child: Arc::new(Mutex::new(child)),
            input,
            output,
        })
    }
}

/// AF, quality checks and pointing wait on measurements. Limit the pool
/// for each camera while leaving CPU for device, guide and stop commands.
fn worker_threads(work: Work, cores: usize, requested: usize) -> usize {
    let cap = match work {
        Work::Analyse => 4,
        Work::Preview | Work::Stack => 2,
    };
    requested.min((cores / 2).clamp(1, cap)).max(1)
}

/// Keep Ctrl-C meant for the daemon away from its workers. A below-normal
/// process on Windows can stall a focus sweep while other cores are busy.
fn apart(command: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const NORMAL_PRIORITY_CLASS: u32 = 0x0000_0020;
        command.creation_flags(CREATE_NO_WINDOW | NORMAL_PRIORITY_CLASS);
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
    fn send(&mut self, request: &Request, pixels: &[u16]) -> Result<()> {
        write_json(&mut self.input, request)?;
        #[cfg(target_endian = "little")]
        self.input.write_all(bytemuck::cast_slice(pixels))?;
        #[cfg(target_endian = "big")]
        {
            let mut bytes = Vec::with_capacity(CHUNK);
            for pixels in pixels.chunks(CHUNK / 2) {
                bytes.clear();
                bytes.extend(pixels.iter().flat_map(|p| p.to_le_bytes()));
                self.input.write_all(&bytes)?;
            }
        }
        self.input.flush()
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
    fn ask<T>(
        &mut self,
        mut running: Running,
        request: &Request,
        pixels: &[u16],
        within: Duration,
        read: impl FnOnce(&mut ChildStdout) -> Result<std::result::Result<T, String>>,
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
        let answer = running
            .send(request, pixels)
            .and_then(|_| read(&mut running.output));
        drop(finished);
        let late = watch.join().unwrap_or(false);
        match answer {
            Ok(result) if !late => {
                self.running = Some(running);
                result
            }
            _ if late && self.work == Work::Stack => {
                tracing::warn!(seconds = within.as_secs_f64(), "Stack worker timed out");
                Err("Stack timed out".into())
            }
            _ if late => Err(format!(
                "The image worker did not finish within {:.0} s",
                within.as_secs_f64()
            )),
            Ok(_) => Err("The image worker ended".into()),
            Err(e) => Err(format!("The image worker ended early: {e}")),
        }
    }
}

impl Worker {
    fn acquire(&mut self) -> std::result::Result<Running, String> {
        // one that died since the last frame is not this frame's fault
        let alive = self.process().is_some();
        match self.running.take().filter(|_| alive) {
            Some(running) => Ok(running),
            None => self
                .start()
                .map_err(|e| format!("The image worker could not start: {e}")),
        }
    }

    /// Append to an isolated worker used only for the stack.
    pub fn stack_add(&mut self, frame: &Frame, expected: u32) -> std::result::Result<bool, String> {
        let running = self.acquire()?;
        let request = Request::StackAdd {
            width: frame.width,
            height: frame.height,
            bayer: frame.sensor.bayer.is_some(),
            expected,
        };
        // The first reference includes the cold start of a dedicated
        // child and its thread pool. Bound it separately from later frames.
        let mut within = self.within(frame);
        if self.work == Work::Stack && expected == 0 {
            within += self.deadline.base;
        }
        self.ask(running, &request, &frame.pixels, within, reply)
    }

    pub fn stack_preview(&mut self, expected: u32) -> std::result::Result<Vec<u8>, String> {
        let running = self.acquire()?;
        self.ask(
            running,
            &Request::StackPreview { expected },
            &[],
            self.deadline.base,
            read_preview,
        )
    }

    /// Render without touching the frame an analysis worker has measured.
    pub fn preview(
        &mut self,
        frame: &Frame,
        view: View,
        max_side: usize,
    ) -> std::result::Result<Vec<u8>, String> {
        let render = Render::new(frame, view, max_side);
        let layout = render.layout()?;
        let running = self.acquire()?;
        self.ask(
            running,
            &Request::Preview(render),
            &layout.pixels(frame),
            self.within(frame),
            read_preview,
        )
    }
}

fn reply<T: DeserializeOwned>(output: &mut ChildStdout) -> Result<std::result::Result<T, String>> {
    read_json(output)?.ok_or_else(|| ErrorKind::UnexpectedEof.into())
}

fn write_preview(
    output: &mut impl Write,
    bytes: std::result::Result<Vec<u8>, impl std::fmt::Display>,
) -> Result<()> {
    let length = bytes.as_ref().map(Vec::len).map_err(|e| e.to_string());
    write_json(output, &length)?;
    if let Ok(data) = bytes {
        output.write_all(&data)?;
    }
    Ok(())
}

fn read_preview(output: &mut impl Read) -> Result<std::result::Result<Vec<u8>, String>> {
    let size: std::result::Result<usize, String> =
        read_json(output)?.ok_or(ErrorKind::UnexpectedEof)?;
    let length = match size {
        Err(reason) => return Ok(Err(reason)),
        Ok(n @ 1..=MAX_PREVIEW) => n,
        Ok(_) => return Err(Error::new(ErrorKind::InvalidData, "invalid preview length")),
    };
    let mut bytes = vec![0; length];
    output.read_exact(&mut bytes)?;
    Ok(Ok(bytes))
}

impl Analyst for Worker {
    fn analyse(&mut self, frame: &Frame) -> std::result::Result<FrameStats, String> {
        let running = self.acquire()?;
        let request = Request::Measure {
            width: frame.width,
            height: frame.height,
            bayer: frame.sensor.bayer.map(Into::into),
            defocused: frame.summary.image_type == ImageType::Focus,
            star_profile: frame.metadata.optics.star_profile.unwrap_or_default(),
        };
        let within = self.within(frame);
        self.ask(running, &request, &frame.pixels, within, reply)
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
        let mut solution: PlateSolution =
            self.ask(running, &Request::Solve(hint), &[], within, reply)?;
        self.scale = MeasuredScale::new(exposure.camera, frame, solution.scale_arcsec);
        let center = (solution.ra_hours * 15.0, solution.dec_degrees);
        // a lost position guides no solve, but how far off it is tells
        // whether it was lost after all
        solution.mount_offset_arcsec =
            header::reported(exposure).map(|at| separation_arcsec(at, center));
        Ok(solution)
    }
}

/// Entry point for an image worker. Set the priority before starting
/// any processing threads. The in-process protocol tests use [serve].
pub fn run(catalogs: Option<PathBuf>) -> Result<()> {
    #[cfg(target_os = "linux")]
    if let Err(error) = rustix::process::nice(10) {
        tracing::warn!(%error, "could not lower image worker priority");
    }
    serve(std::io::stdin().lock(), std::io::stdout().lock(), catalogs)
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
    let mut stack = crate::stack::Stack::default();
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
            Request::StackAdd {
                width,
                height,
                bayer,
                expected,
            } => {
                let count = width
                    .checked_mul(height)
                    .filter(|&n| n > 0 && n <= MAX_PIXELS)
                    .ok_or_else(|| Error::new(ErrorKind::InvalidData, "invalid stack pixels"))?;
                let pixels = read_pixels(&mut input, count)?;
                write_json(
                    &mut output,
                    &stack.push(expected, width, height, &pixels, bayer),
                )?;
            }
            Request::StackPreview { expected } => {
                write_preview(&mut output, stack.preview(expected))?;
            }
            Request::Preview(render) => {
                let layout = render
                    .layout()
                    .map_err(|e| Error::new(ErrorKind::InvalidData, e))?;
                let pixels = read_pixels(&mut input, layout.count())?;
                let bytes = layout.encode(&pixels, &render);
                write_preview(&mut output, bytes)?;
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

#[cfg(target_endian = "little")]
fn read_pixels(input: &mut impl Read, count: usize) -> Result<Vec<u16>> {
    let mut pixels = vec![0_u16; count];
    input.read_exact(bytemuck::cast_slice_mut(&mut pixels))?;
    Ok(pixels)
}

#[cfg(target_endian = "big")]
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
    fn image_workers_leave_room_and_respect_a_smaller_thread_budget() {
        for work in [Work::Analyse, Work::Stack, Work::Preview] {
            for cores in [1, 2, 3] {
                assert_eq!(worker_threads(work, cores, 8), 1);
            }
            assert_eq!(worker_threads(work, 32, 1), 1);
            assert_eq!(worker_threads(work, 4, 4), 2);
            assert_eq!(
                worker_threads(work, 32, 32),
                if work == Work::Analyse { 4 } else { 2 }
            );
        }
    }

    #[test]
    fn a_stalled_stack_is_killed_and_discarded() {
        #[cfg(windows)]
        let (sleeper, args) = (
            "powershell.exe",
            vec![
                "-NoLogo",
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "Start-Sleep -Seconds 60",
            ],
        );
        #[cfg(not(windows))]
        let (sleeper, args) = ("sleep", vec!["60"]);
        let mut worker = Worker::for_stack(sleeper.into());
        worker.arguments = args.into_iter().map(OsString::from).collect();
        worker.deadline.base = Duration::from_millis(250);
        let started = std::time::Instant::now();
        assert_eq!(worker.stack_preview(1).unwrap_err(), "Stack timed out");
        assert!(started.elapsed() < Duration::from_secs(20));
        assert!(worker.running.is_none());
    }

    #[test]
    fn truncated_and_oversized_preview_replies_are_rejected() {
        for size in [0, MAX_PREVIEW + 1, usize::MAX, 4] {
            let mut wire = Vec::new();
            write_json(&mut wire, &Ok::<_, String>(size)).unwrap();
            wire.extend([0, 1, 2]);
            assert!(read_preview(&mut wire.as_slice()).is_err());
        }
        let mut wire = Vec::new();
        write_json(&mut wire, &Err::<usize, _>("cannot encode")).unwrap();
        assert_eq!(
            read_preview(&mut wire.as_slice()).unwrap(),
            Err("cannot encode".into())
        );
    }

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
