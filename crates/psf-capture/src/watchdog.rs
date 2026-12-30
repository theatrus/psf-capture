//! The rig's watchdog: a small process that stops the mount when the daemon
//! is gone, and closes the roof if it may.
//!
//! Without the daemon nothing ends a slew that goes wrong, and a mount that
//! tracks goes on into its pier. So the daemon starts `psf-capture
//! watchdog` beside itself while its rig has a real mount, and tells it
//! every [`BEAT`] that it lives and which mount it has. When the daemon
//! dies, the pipe between them ends. When it hangs, nothing comes through
//! the pipe for [`PATIENCE`], and the watchdog ends it, since it holds the
//! mount's port. Then the watchdog stops a slew at once, and the tracking
//! if no daemon has come back within the mount's own time.
//!
//! If the rig has a roof that may be closed, the mount is parked then
//! instead, and the roof closed over it. That does not wait if the daemon
//! died while it was closing the roof itself.
//!
//! `daemon.lock` gives one process the folder. It says nothing about
//! equipment. The watchdog holds `armed.lock` from its first heartbeat
//! through its first stop or emergency closure. Startup and watchdog
//! commands exclude each other via `watchdog.lock`. Only a checked-in
//! replacement holds the supervision lock for this particular mount.

use crate::equipment;
use anyhow::{Context, Result, bail};
mod mount;
use capture_safety::{Emergency, Roof, RoofPace, Safety};
use capture_store::Journal;
use capture_types::MountConnection;
use capture_types::{DeviceId, JournalRecord, MountMotion, MountSetup, RoofState, SafetySource};
use mount::Recovery;
use serde::{Deserialize, Serialize};
use std::fs::{File, TryLockError};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::oneshot;

/// How often the daemon says that it lives.
const BEAT: Duration = Duration::from_secs(2);
/// How long it may be silent before it counts as hung.
const PATIENCE: Duration = Duration::from_secs(30);
/// The silence is counted in steps of this. A computer that slept through
/// any number of them has missed one.
const TICK: Duration = Duration::from_secs(1);
/// How long a watchdog that has died is not started again.
const RESTART: Duration = Duration::from_secs(30);
/// How long a mount that does not answer is tried beyond the time it may
/// track.
const TRIES: Duration = Duration::from_secs(3600);
/// How often it is tried, at first and at last.
const FIRST_WAIT: Duration = Duration::from_secs(1);
const LAST_WAIT: Duration = Duration::from_secs(30);
/// How long a daemon that starts waits for the watchdog to let go of the
/// mount.
const LET_GO: Duration = Duration::from_secs(90);
/// A log larger than this starts anew.
const LOG_BYTES: u64 = 1_000_000;

#[derive(clap::Args)]
pub struct WatchdogArgs {
    #[arg(long)]
    data_dir: PathBuf,
    /// The process to watch.
    #[arg(long)]
    daemon: u32,
    #[arg(long)]
    regain_workers: Option<PathBuf>,
    #[arg(long)]
    mount_state: Option<PathBuf>,
}

/// What the daemon says each time.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Word {
    /// It lives, and this is what someone has to see to if it dies.
    Alive(Option<Box<Charge>>),
    /// It stops in good order, and nobody has to do anything.
    Bye,
}

/// A real mount, and what is above it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Charge {
    mount: MountSetup,
    journal: String,
    /// Every roof, if one of them may be closed.
    roofs: Vec<SafetySource>,
    /// The daemon is closing it right now.
    at_once: bool,
}

fn lock_file(folder: &Path, name: &str) -> Result<File> {
    let path = folder.join(name);
    let mut options = File::options();
    let file = options
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(&path);
    file.with_context(|| format!("Could not open {}", path.display()))
}

/// Tries to lock it for so long. False if someone else keeps it.
fn lock_within(file: &File, limit: Duration) -> Result<bool> {
    let started = Instant::now();
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(true),
            Err(TryLockError::WouldBlock) if started.elapsed() >= limit => return Ok(false),
            Err(TryLockError::WouldBlock) => std::thread::sleep(Duration::from_millis(100)),
            Err(TryLockError::Error(e)) => return Err(e).context("Could not lock a file"),
        }
    }
}

/// A shared probe cannot be confused with another watchdog checking
/// the same endpoint. Only the supervising daemon takes an exclusive lock.
fn supervision(folder: &Path, mount: &MountSetup) -> Result<File> {
    let key = capture_device::Rig::mount_fingerprint(&equipment::mount_profile(mount)?);
    lock_file(folder, &format!("supervised-{key}.lock"))
}

fn daemon_is_back(folder: &Path, mount: &MountSetup) -> Result<bool> {
    match supervision(folder, mount)?.try_lock_shared() {
        Ok(()) => Ok(false),
        Err(TryLockError::WouldBlock) => Ok(true),
        Err(TryLockError::Error(e)) => Err(e).context("Could not check mount supervision"),
    }
}

/// The daemon's claim on its data folder, which ends with its process.
pub struct Claim(#[expect(dead_code, reason = "it is held, not read")] File);

pub fn claim(folder: &Path) -> Result<Claim> {
    let daemon = lock_file(folder, "daemon.lock")?;
    if !lock_within(&daemon, Duration::from_secs(2))? {
        bail!(
            "Another psf-capture uses {}. Stop it first, or give this one its own --data-dir",
            folder.display()
        );
    }
    Ok(Claim(daemon))
}

/// Keep this until a real mount has a confirmed replacement watchdog, or
/// until we know this setup has no mount. A timeout grants no authority.
pub fn handoff(folder: &Path) -> Result<File> {
    handoff_within(folder, LET_GO)
}

/// Exclude the daemon and all watches, including a watch waiting for
/// permission to end tracking, for the duration of a service update.
pub fn offline(folder: &Path) -> Result<(Claim, File, File)> {
    let claim = claim(folder)?;
    let watches = lock_file(folder, "watching.lock")?;
    if !lock_within(&watches, Duration::ZERO)? {
        bail!("A watchdog is still protecting the rig");
    }
    let control = handoff_within(folder, Duration::ZERO)?;
    Ok((claim, watches, control))
}

fn handoff_within(folder: &Path, limit: Duration) -> Result<File> {
    let start = Instant::now();
    let armed = lock_file(folder, "armed.lock")?;
    let watchdog = lock_file(folder, "watchdog.lock")?;
    if !lock_within(&armed, limit)?
        || !lock_within(&watchdog, limit.saturating_sub(start.elapsed()))?
    {
        bail!(
            "The previous watchdog still has the mount. Check the mount and roof before restarting"
        );
    }
    Ok(watchdog)
}

/// One task per built rig. Dropping the sender on an error is a lost
/// daemon. Only an explicit finish after driver shutdown can disarm it.
pub struct Guard {
    stop: oneshot::Sender<()>,
    task: tokio::task::JoinHandle<Result<bool>>,
}

impl Guard {
    /// True when the watchdog must finish a closure after shutdown.
    pub async fn finish(self) -> Result<bool> {
        let _ = self.stop.send(());
        self.task.await?
    }
}

/// The daemon's end: keeps a watchdog and tells it that the daemon lives.
pub struct Keeper {
    folder: PathBuf,
    workers: Option<PathBuf>,
    mount_state: Option<PathBuf>,
    watchdog: Option<(Child, ChildStdin)>,
    started: Option<Instant>,
}

impl Keeper {
    pub fn new(folder: &Path, workers: Option<PathBuf>, mount_state: Option<PathBuf>) -> Self {
        Self {
            folder: folder.to_owned(),
            workers,
            mount_state,
            watchdog: None,
            started: None,
        }
    }

    /// Do not signal a handoff until the independent process has accepted
    /// this mount and its current emergency instructions.
    pub async fn arm(
        mut self,
        mount: MountSetup,
        safety: Safety,
        journal: String,
    ) -> Result<Guard> {
        let charge = move || {
            let Emergency { roofs, at_once } = safety.emergency();
            Box::new(Charge {
                mount: mount.clone(),
                journal: journal.clone(),
                roofs,
                at_once,
            })
        };
        let first = charge();
        let ready = supervision(&self.folder, &first.mount)?;
        self.send(&Word::Alive(Some(first))).await?;
        if !lock_within(&ready, TICK)? {
            bail!("Another daemon is watching this mount");
        }
        let (stop, mut stopped) = oneshot::channel();
        let task = tokio::spawn(async move {
            let _ready = ready;
            let mut beat = tokio::time::interval(BEAT);
            beat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                tokio::select! {
                    _ = beat.tick() => {}
                    stopped = &mut stopped => {
                        stopped.context("The daemon stopped before releasing its devices")?;
                        break;
                    }
                }
                if let Err(e) = self.send(&Word::Alive(Some(charge()))).await {
                    tracing::error!("The mount watchdog failed: {e:#}");
                }
            }
            let last = charge();
            if last.at_once {
                tracing::warn!("the roof is still being closed, which is left to the watchdog");
                self.send(&Word::Alive(Some(last))).await?;
                // Drop the supervision lock and close the pipe. A new
                // startup waits on armed.lock while the child closes up.
                return Ok(true);
            }
            self.send(&Word::Bye).await?;
            if let Some((mut child, _)) = self.watchdog.take() {
                let status = tokio::time::timeout(PATIENCE, child.wait())
                    .await
                    .context("The mount watchdog did not exit")??;
                if !status.success() {
                    bail!("The mount watchdog exited with {status}");
                }
            }
            Ok(false)
        });
        Ok(Guard { stop, task })
    }

    async fn send(&mut self, word: &Word) -> Result<()> {
        if self.watchdog.is_none() {
            if self.started.is_some_and(|at| at.elapsed() < RESTART) {
                bail!("Waiting to restart the mount watchdog");
            }
            self.started = Some(Instant::now());
            self.watchdog = Some(self.start()?);
        }
        let (child, input) = self.watchdog.as_mut().context("Missing watchdog")?;
        let mut line = serde_json::to_string(word)?;
        line.push('\n');
        let sent = async {
            input.write_all(line.as_bytes()).await?;
            if let Some(mut output) = child.stdout.take()
                && output.read_u8().await? != READY
            {
                bail!("Unexpected watchdog response");
            }
            Ok(())
        };
        let result = tokio::time::timeout(PATIENCE / 2, sent)
            .await
            .unwrap_or_else(|_| Err(anyhow::anyhow!("The mount watchdog did not answer")));
        if result.is_err() {
            self.watchdog = None;
        }
        result.context("Could not arm the mount watchdog")
    }

    fn start(&self) -> Result<(Child, ChildStdin)> {
        let program = std::env::current_exe()?;
        let mut command = Command::new(program);
        command
            .arg("watchdog")
            .args(["--daemon", &std::process::id().to_string()])
            .arg("--data-dir")
            .arg(&self.folder);
        for (flag, path) in [
            ("--regain-workers", &self.workers),
            ("--mount-state", &self.mount_state),
        ] {
            if let Some(path) = path {
                command.arg(flag).arg(path);
            }
        }
        command.stdin(Stdio::piped());
        command.stdout(Stdio::piped()).stderr(Stdio::null());
        // what ends the daemon, such as Ctrl+C or its window closing, must
        // not end this one too
        #[cfg(windows)]
        {
            const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            command.creation_flags(CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW);
        }
        #[cfg(unix)]
        command.process_group(0);
        let mut child = command
            .spawn()
            .context("The mount's watchdog did not start")?;
        let input = child.stdin.take().context("The watchdog has no input")?;
        tracing::info!(process = child.id(), "the mount's watchdog is started");
        Ok((child, input))
    }
}

/// Acknowledged only after the first complete heartbeat.
const READY: u8 = 1;

/// How the watch over a daemon ended, with what it had.
#[derive(Debug, PartialEq)]
enum Ending {
    Stopped,
    Died(Option<Box<Charge>>),
    Hung(Option<Box<Charge>>),
}

/// Listens until the daemon is gone.
fn listen(words: &Receiver<Word>, tick: Duration, patience: u32) -> Ending {
    let (mut charge, mut silent) = (None, 0);
    loop {
        match words.recv_timeout(tick) {
            Ok(Word::Alive(now)) => (charge, silent) = (now, 0),
            Ok(Word::Bye) => return Ending::Stopped,
            Err(RecvTimeoutError::Disconnected) => return Ending::Died(charge),
            Err(RecvTimeoutError::Timeout) => silent += 1,
        }
        if silent >= patience {
            return Ending::Hung(charge);
        }
    }
}

fn end(process: u32) -> Result<()> {
    let process = process.to_string();
    let mut command = if cfg!(windows) {
        let mut command = std::process::Command::new("taskkill");
        command.args(["/F", "/PID", &process]);
        command
    } else {
        let mut command = std::process::Command::new("kill");
        command.args(["-9", &process]);
        command
    };
    let done = command.stdin(Stdio::null()).output()?;
    if !done.status.success() {
        bail!("{}", String::from_utf8_lossy(&done.stderr).trim());
    }
    Ok(())
}

/// The watchdog's own log, beside the journal.
pub fn log_file(args: &WatchdogArgs) -> Result<File> {
    let path = args.data_dir.join("watchdog.log");
    let anew = std::fs::metadata(&path).is_ok_and(|now| now.len() > LOG_BYTES);
    if anew {
        std::fs::remove_file(&path)?;
    }
    Ok(File::options().create(true).append(true).open(path)?)
}

/// `psf-capture watchdog`: watches the daemon at the other end of standard
/// input.
pub fn run(args: &WatchdogArgs) -> Result<()> {
    let watching = lock_file(&args.data_dir, "watching.lock")?;
    watching
        .try_lock_shared()
        .context("An offline update has the rig")?;
    // Take this before acknowledging the first heartbeat. A replacement
    // cannot win a race with the pipe closing on an emergency stop.
    let armed = lock_file(&args.data_dir, "armed.lock")?;
    if !lock_within(&armed, TICK)? {
        bail!("Another watchdog is already armed");
    }
    let (say, words) = channel();
    std::thread::spawn(move || {
        let mut first = true;
        for line in BufReader::new(std::io::stdin()).lines() {
            let word = line.ok().and_then(|l| serde_json::from_str(&l).ok());
            let Some(word) = word else { break };
            let ready = first && matches!(word, Word::Alive(Some(_)));
            if say.send(word).is_err() {
                break;
            }
            if ready {
                first = false;
                let mut out = std::io::stdout().lock();
                if out.write_all(&[READY]).and_then(|()| out.flush()).is_err() {
                    break;
                }
            }
        }
    });
    let ticks = u32::try_from(PATIENCE.as_secs() / TICK.as_secs()).unwrap_or(u32::MAX);
    let charge = match listen(&words, TICK, ticks) {
        Ending::Stopped => return Ok(()),
        Ending::Died(charge) => {
            tracing::warn!("the daemon is gone");
            charge
        }
        Ending::Hung(charge) => {
            tracing::warn!("the daemon hangs, and is ended");
            if let Err(e) = end(args.daemon) {
                tracing::error!("the daemon could not be ended: {e:#}");
            }
            charge
        }
    };
    let Some(charge) = charge else { return Ok(()) };
    let Charge {
        mount,
        journal,
        roofs,
        at_once,
    } = *charge;
    let after = match at_once {
        true => Duration::ZERO,
        false => Duration::from_secs(u64::from(mount.stop_after_minutes) * 60),
    };
    let watch = Watch {
        args,
        gone: Instant::now(),
        journal,
        mount,
        roofs,
        runtime: tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?,
    };
    let done = watch.see_to_it(after, armed);
    if let Err(e) = &done {
        tracing::error!("{e:#}");
    }
    done
}

/// The watchdog owns the endpoint, but a new driver cannot vouch for
/// the previous owner's interrupted home search or lost axis reference.
/// Read only the original rig and never create a replacement database.
fn park_clearance(folder: &Path, expected: &str, mount: &MountSetup) -> Result<()> {
    let journal = Journal::open_service(&folder.join(crate::JOURNAL), expected)
        .context("Check rig journal before parking")?;
    let profile = capture_device::Rig::mount_fingerprint(&equipment::mount_profile(mount)?);
    let id = DeviceId::new("mount");
    if journal
        .home_check(&id, &profile)?
        .is_some_and(|check| !check.verified())
    {
        bail!("Verify mount home before parking");
    }
    if matches!(mount.connection, MountConnection::Driver { .. })
        && !matches!(
            journal.mount_watch(&id, &profile)?,
            Some((_, capture_types::MountWatch::Released))
        )
    {
        bail!("Verify bridge mount position before parking");
    }
    Ok(())
}

/// A mount whose daemon is gone.
struct Watch<'a> {
    args: &'a WatchdogArgs,
    gone: Instant,
    journal: String,
    mount: MountSetup,
    roofs: Vec<SafetySource>,
    /// For asking the roofs.
    runtime: tokio::runtime::Runtime,
}

/// What it told the journal last, so that it does not say the same twice.
#[derive(Default)]
struct Told {
    stop: Option<(MountMotion, bool)>,
    close: Option<Option<String>>,
}

/// What came of one try at the mount.
enum Try {
    /// A daemon is back, and sees to it.
    Back,
    /// It does what it should.
    Fine,
    Failed(String),
}

impl Watch<'_> {
    fn see_to_it(&self, after: Duration, armed: File) -> Result<()> {
        // A dying parent can hold its lock after the pipe closes. While
        // armed, the lock can only be its own. Never retire on that signal.
        while self.daemon_is_back()? {
            std::thread::sleep(Duration::from_millis(100));
        }
        let mut armed = Some(armed);
        let gone = self.gone;
        // until it may track no longer, only a slew has to end
        let mut motion = MountMotion::Slew;
        let mut wait = FIRST_WAIT;
        let mut told = Told::default();
        loop {
            if motion == MountMotion::Slew && gone.elapsed() >= after {
                motion = MountMotion::Tracking;
            }
            let tried = match motion {
                MountMotion::Tracking if !self.roofs.is_empty() => self.close_up(&mut told)?,
                _ => self.stop(motion, &mut told)?,
            };
            // Keep exclusive priority through the first stop, and through
            // any retries to complete an immediate emergency closure.
            if motion == MountMotion::Slew || self.roofs.is_empty() {
                armed.take();
            }
            match tried {
                Try::Back => {
                    tracing::info!("a daemon is back");
                    return Ok(());
                }
                Try::Fine if motion == MountMotion::Tracking => {
                    let roof = !self.roofs.is_empty();
                    tracing::info!(roof, "the mount stands still");
                    return Ok(());
                }
                // even if it does not track: one whose slew was cut short
                // may be about to, so it is looked at once more
                Try::Fine => {
                    tracing::info!(minutes = after.as_secs() / 60, "the mount may track for");
                    if !self.nobody_until(gone + after)? {
                        tracing::info!("a daemon is back");
                        return Ok(());
                    }
                    (motion, wait) = (MountMotion::Tracking, FIRST_WAIT);
                }
                Try::Failed(problem) => {
                    if gone.elapsed() >= after + TRIES {
                        bail!("It did not work, and is not tried again: {problem}");
                    }
                    std::thread::sleep(wait);
                    wait = (wait * 2).min(LAST_WAIT);
                }
            }
        }
    }

    /// Waits, and tells whether no daemon has come back until then.
    fn nobody_until(&self, end: Instant) -> Result<bool> {
        while Instant::now() < end {
            if self.daemon_is_back()? {
                return Ok(false);
            }
            std::thread::sleep(TICK.min(end.saturating_duration_since(Instant::now())));
        }
        Ok(true)
    }

    fn daemon_is_back(&self) -> Result<bool> {
        daemon_is_back(&self.args.data_dir, &self.mount)
    }

    /// Takes the mount. None but the holder of what this returns may use it.
    fn hold(&self) -> Result<File> {
        let held = lock_file(&self.args.data_dir, "watchdog.lock")?;
        while !lock_within(&held, LET_GO)? {
            tracing::warn!("still waiting for exclusive control of the mount");
        }
        Ok(held)
    }

    /// Parks the mount and closes the roofs that may be closed, or at least
    /// ends all motion.
    fn close_up(&self, told: &mut Told) -> Result<Try> {
        let closed = {
            let _held = self.hold()?;
            if self.daemon_is_back()? {
                return Ok(Try::Back);
            }
            self.park_and_close()
        };
        let problem = match closed {
            Ok(true) => None,
            Ok(false) => return Ok(Try::Back),
            Err(e) => Some(format!("{e:#}")),
        };
        match &problem {
            Some(problem) => tracing::warn!("{problem}"),
            None => tracing::info!("the roof is closed"),
        }
        if told.close.as_ref() != Some(&problem) {
            told.close = Some(problem.clone());
            let problem = problem.clone();
            self.write(JournalRecord::WatchdogClosed { problem });
        }
        let Some(problem) = problem else {
            return Ok(Try::Fine);
        };
        // so that it does not track into its pier meanwhile
        match self.stop(MountMotion::Tracking, told)? {
            Try::Back => Ok(Try::Back),
            _ => Ok(Try::Failed(problem)),
        }
    }

    /// False if a daemon came back before the roof was told to close.
    fn park_and_close(&self) -> Result<bool> {
        let state = |source: &SafetySource| {
            let mut roof = Roof::new(source.clone(), RoofPace::default());
            let state = self.runtime.block_on(roof.state());
            state.map_err(|e| anyhow::anyhow!("{}: {e}", source.name))
        };
        let close = |source: &SafetySource| {
            let name = &source.name;
            if state(source)? == RoofState::Closed {
                return Ok(());
            }
            tracing::info!("{name} is told to close");
            let roof = name.clone();
            self.write(JournalRecord::RoofClosing { roof });
            let mut roof = Roof::new(source.clone(), RoofPace::default());
            // a daemon that comes back meanwhile sees that it is closing
            let closed = self.runtime.block_on(roof.close(std::future::pending()));
            closed.map_err(|e| anyhow::anyhow!("{name} is not closed. {e}"))
        };
        // these need not wait for the mount
        let free: Vec<_> = {
            let free = self.roofs.iter().filter(|r| r.closes && r.clears);
            free.map(close).collect()
        };
        let mut under = Vec::new();
        for roof in self.roofs.iter().filter(|r| !r.clears) {
            under.push((roof, state(roof)?));
        }
        let mut closable = under.iter().filter(|(r, _)| r.closes).peekable();
        let shut = closable.peek().is_some() && closable.all(|(_, now)| *now == RoofState::Closed);
        if shut {
            // over a mount that has to stand where it is
            self.connect_mount()?.stop(true)?;
        } else {
            // one that is parked already is no trouble under a roof that is
            // half closed, but it must not move there
            // A park already reported by the driver also needs this
            // evidence before a roof that needs clearance may close.
            park_clearance(&self.args.data_dir, &self.journal, &self.mount)?;
            let moves = under.iter().all(|(_, now)| *now == RoofState::Open);
            if !self
                .connect_mount()?
                .park(moves, || self.daemon_is_back())?
            {
                return Ok(false);
            }
            tracing::info!("the mount is parked");
            // each of them is told, whatever the others do
            let closable = under.iter().filter(|(r, _)| r.closes);
            let closed: Vec<_> = closable.map(|(roof, _)| close(roof)).collect();
            closed.into_iter().collect::<Result<()>>()?;
        }
        free.into_iter().collect::<Result<()>>()?;
        Ok(true)
    }

    fn connect_mount(&self) -> Result<Recovery> {
        if let MountConnection::Driver { driver } = &self.mount.connection {
            return Ok(Recovery(equipment::bridge_mount(driver, &self.mount)?));
        }
        let workers = equipment::workers(self.args.regain_workers.as_deref(), false)?;
        let selection = equipment::mount_selection(
            &self.mount,
            Some(&self.args.data_dir),
            self.args.mount_state.clone(),
        )?;
        Ok(Recovery(Box::new(capture_driver_regain::recovery_mount(
            &workers, &selection,
        )?)))
    }

    /// Ends a slew, or all motion, unless a daemon is back. What it did, or
    /// why it could not, goes into the journal, but not the same twice.
    fn stop(&self, motion: MountMotion, told: &mut Told) -> Result<Try> {
        let _held = self.hold()?;
        if self.daemon_is_back()? {
            return Ok(Try::Back);
        }
        let result = self
            .connect_mount()
            .and_then(|mut m| m.stop(motion == MountMotion::Tracking));
        let (tried, problem) = match result {
            Ok(was) => {
                let stopped = match motion {
                    MountMotion::Slew => was.slewing,
                    MountMotion::Tracking => was.slewing || was.tracking,
                };
                tracing::info!(
                    ?motion,
                    stopped,
                    tracks = was.still_tracking,
                    "the mount answered"
                );
                if !stopped {
                    return Ok(Try::Fine);
                }
                (Try::Fine, None)
            }
            Err(e) => {
                let problem = format!("{e:#}");
                tracing::warn!(?motion, "{problem}");
                (Try::Failed(problem.clone()), Some(problem))
            }
        };
        let news = Some((motion, problem.is_some()));
        if told.stop != news {
            told.stop = news;
            self.write(JournalRecord::WatchdogStopped { motion, problem });
        }
        Ok(tried)
    }

    fn write(&self, record: JournalRecord) {
        // The original disk can disappear while this process outlives
        // the daemon. Still protect the mount, but never invent a journal.
        let journal =
            Journal::open_service(&self.args.data_dir.join(crate::JOURNAL), &self.journal);
        let written = journal.and_then(|j| j.append(Some(&DeviceId::new("mount")), record));
        if let Err(e) = written {
            tracing::error!(error = %e, "the journal");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use capture_types::MountMake;

    fn mount() -> Option<Box<Charge>> {
        let mount = MountSetup {
            make: MountMake::Ioptron,
            connection: MountConnection::Network {
                address: "127.0.0.1:9".into(),
            },
            latitude: 40.0,
            longitude: -75.0,
            stop_after_minutes: 5,
        };
        Some(Box::new(Charge {
            mount,
            journal: "a".repeat(32),
            roofs: Vec::new(),
            at_once: false,
        }))
    }

    #[test]
    fn a_daemon_that_stops_is_told_from_one_that_dies_or_hangs() {
        let tick = Duration::from_millis(20);
        let hear = |words: Vec<Word>, then_silent: bool| {
            let (say, heard) = channel();
            words.into_iter().for_each(|word| say.send(word).unwrap());
            let say = then_silent.then_some(say);
            let ending = listen(&heard, tick, 3);
            drop(say);
            ending
        };
        let alive = Word::Alive(mount());
        assert_eq!(hear(vec![alive.clone(), Word::Bye], true), Ending::Stopped);
        assert_eq!(hear(vec![alive.clone()], false), Ending::Died(mount()));
        assert_eq!(hear(vec![alive.clone()], true), Ending::Hung(mount()));
        // the mount left the rig
        let gone = Word::Alive(None);
        assert_eq!(hear(vec![alive, gone], false), Ending::Died(None));

        // one that speaks now and then is patiently heard
        let (say, heard) = channel();
        let speaker = std::thread::spawn(move || {
            for _ in 0..12 {
                say.send(Word::Alive(None)).unwrap();
                std::thread::sleep(tick);
            }
            say.send(Word::Bye).unwrap();
        });
        assert_eq!(listen(&heard, tick * 5, 3), Ending::Stopped);
        speaker.join().unwrap();
    }

    #[test]
    fn what_the_daemon_says_survives_the_pipe() {
        for word in [Word::Alive(mount()), Word::Alive(None), Word::Bye] {
            let line = serde_json::to_string(&word).unwrap();
            assert!(!line.contains('\n'));
            assert_eq!(serde_json::from_str::<Word>(&line).unwrap(), word);
        }
    }

    #[test]
    fn parking_needs_the_right_journal_and_an_uninterrupted_mount_reference() {
        use capture_types::{DriverChoice, HomeCheck, MountWatch, PositionIssue, PositionState};
        let data = tempfile::tempdir().unwrap();
        let folder = data.path();
        let db = folder.join(crate::JOURNAL);
        let mut mount = mount().unwrap().mount;
        let id = DeviceId::new("mount");
        let other = "f".repeat(32);
        assert!(park_clearance(folder, &other, &mount).is_err());
        assert!(!db.exists());
        let journal = Journal::open(&db).unwrap();
        let identity = journal.service_identity().unwrap();
        let clear = |m: &MountSetup| park_clearance(folder, &identity, m);
        assert!(park_clearance(folder, &other, &mount).is_err());
        clear(&mount).unwrap();
        let profile = |m: &MountSetup| {
            capture_device::Rig::mount_fingerprint(&equipment::mount_profile(m).unwrap())
        };
        let home = |check| {
            journal
                .append(
                    Some(&id),
                    JournalRecord::HomeChecked {
                        profile: profile(&mount),
                        check: Some(check),
                    },
                )
                .unwrap();
        };
        let mut search = HomeCheck {
            issued: 2,
            started_at_ms: 1,
            finished_at_ms: None,
            position: None,
            reason: None,
        };
        home(search.clone());
        assert!(clear(&mount).is_err());
        search.finished_at_ms = Some(3);
        search.reason = Some("Interrupted".into());
        home(search.clone());
        assert!(clear(&mount).is_err());
        search.reason = None;
        search.position = Some(PositionState::Known);
        home(search);
        clear(&mount).unwrap();
        mount.make = MountMake::Other;
        mount.connection = MountConnection::Driver {
            driver: DriverChoice::Indi {
                address: "127.0.0.1:9".into(),
                device: "Bench".into(),
            },
        };
        assert!(clear(&mount).is_err());
        let watch = |watch| {
            journal
                .append(
                    Some(&id),
                    JournalRecord::MountWatch {
                        profile: profile(&mount),
                        watch,
                    },
                )
                .unwrap();
        };
        watch(MountWatch::Open);
        assert!(clear(&mount).is_err());
        watch(MountWatch::Released);
        clear(&mount).unwrap();
        let mut second = mount.clone();
        second.connection = MountConnection::Driver {
            driver: DriverChoice::Indi {
                address: "127.0.0.1:8".into(),
                device: "Bench".into(),
            },
        };
        assert!(clear(&second).is_err());
        watch(MountWatch::Check {
            reason: PositionIssue::MotionUncertain,
        });
        assert!(clear(&mount).is_err());
    }

    #[test]
    fn only_a_supervised_matching_mount_releases_its_watchdog() {
        let data = tempfile::tempdir().unwrap();
        let folder = data.path();
        let mount = mount().unwrap().mount;
        let is_back = || daemon_is_back(folder, &mount).unwrap();
        let starting = claim(folder).unwrap();
        let handoff = handoff(folder).unwrap();
        assert!(!is_back(), "startup does not release the watchdog");
        drop((starting, handoff));
        assert!(!is_back(), "lost a second daemon during startup");
        let _simulator = claim(folder).unwrap();
        assert!(!is_back());
        let mut other = mount.clone();
        other.connection = MountConnection::Network {
            address: "127.0.0.1:8".into(),
        };
        let active = supervision(folder, &other).unwrap();
        active.lock().unwrap();
        assert!(!is_back());
        let mut replacement = mount.clone();
        replacement.stop_after_minutes += 1;
        let checked = supervision(folder, &replacement).unwrap();
        checked.lock().unwrap();
        assert!(is_back());
        drop(checked);
        assert!(!is_back());
    }

    #[test]
    fn no_takeover_after_a_timeout_or_during_emergency_closure() {
        let data = tempfile::tempdir().unwrap();
        let folder = data.path();
        for lock in ["armed.lock", "watchdog.lock"] {
            let busy = lock_file(folder, lock).unwrap();
            busy.lock().unwrap();
            let _claim = claim(folder).unwrap();
            let problem = handoff_within(folder, Duration::ZERO).unwrap_err();
            assert!(problem.to_string().contains("still has the mount"));
            drop(busy);
            let guard = handoff_within(folder, Duration::ZERO).unwrap();
            let checking = lock_file(folder, "watchdog.lock").unwrap();
            assert!(!lock_within(&checking, Duration::ZERO).unwrap());
            drop(guard);
            assert!(lock_within(&checking, Duration::ZERO).unwrap());
        }
    }

    #[test]
    fn maintenance_waits_even_for_a_watch_in_its_tracking_interval() {
        let data = tempfile::tempdir().unwrap();
        let watch = lock_file(data.path(), "watching.lock").unwrap();
        watch.lock_shared().unwrap();
        assert!(offline(data.path()).is_err());
        drop(watch);
        let _updating = offline(data.path()).unwrap();
        let watch = lock_file(data.path(), "watching.lock").unwrap();
        assert!(matches!(
            watch.try_lock_shared(),
            Err(TryLockError::WouldBlock)
        ));
    }

    #[test]
    fn one_daemon_has_a_data_folder() {
        let folder = tempfile::tempdir().unwrap();
        let first = claim(folder.path()).unwrap();
        let Err(second) = claim(folder.path()) else {
            panic!("two daemons in one folder")
        };
        assert!(second.to_string().contains("Another psf-capture"));
        drop(first);
        // and one that starts waits for the watchdog
        let watchdog = lock_file(folder.path(), "watchdog.lock").unwrap();
        watchdog.lock().unwrap();
        let busy = Duration::from_millis(300);
        let started = Instant::now();
        std::thread::spawn(move || {
            std::thread::sleep(busy);
            drop(watchdog);
        });
        handoff(folder.path()).unwrap();
        assert!(started.elapsed() >= busy);
    }
}
