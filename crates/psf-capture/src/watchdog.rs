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
//! The daemon holds `daemon.lock` in the data folder for as long as it
//! lives, so that anyone can tell. The watchdog holds `watchdog.lock` while
//! it has the mount, and a daemon that starts waits for that.

use crate::equipment::{self, RigSetup};
use anyhow::{Context, Result, bail};
mod mount;
use capture_safety::{Emergency, Roof, RoofPace, Safety};
use capture_store::Journal;
use capture_types::MountConnection;
use capture_types::{DeviceId, JournalRecord, MountMotion, MountSetup, RoofState, SafetySource};
use mount::Recovery;
use serde::{Deserialize, Serialize};
use std::fs::{File, TryLockError};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::AsyncWriteExt;
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::Notify;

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
    /// Every roof, if one of them may be closed.
    roofs: Vec<SafetySource>,
    /// The daemon is closing it right now.
    at_once: bool,
}

/// The safety of the rig that the daemon has now, which is another one after
/// each change of its equipment.
pub type SafetyNow = Arc<Mutex<Option<Safety>>>;

fn lock_file(folder: &Path, name: &str) -> Result<File> {
    let path = folder.join(name);
    let mut options = File::options();
    let file = options.create(true).truncate(false).write(true).open(&path);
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

/// The heartbeat pipe can close before the dying process releases its lock.
/// Give it one tick from the loss of contact. A free lock answers at once,
/// and later checks during parking and roof closure never wait again.
fn daemon_is_back(folder: &Path, gone: Instant) -> Result<bool> {
    let daemon = lock_file(folder, "daemon.lock")?;
    let grace = TICK.saturating_sub(gone.elapsed());
    Ok(!lock_within(&daemon, grace)?)
}

/// The daemon's claim on its data folder, which ends with its process.
pub struct Claim(#[expect(dead_code, reason = "it is held, not read")] File);

/// Claims the folder for this daemon, once a watchdog has let go of the
/// mount.
pub fn claim(folder: &Path) -> Result<Claim> {
    let daemon = lock_file(folder, "daemon.lock")?;
    // a watchdog tries this lock for a moment, to see whether anyone has it
    if !lock_within(&daemon, Duration::from_secs(2))? {
        bail!(
            "Another psf-capture uses {}. Stop it first, or give this one its own --data-dir",
            folder.display()
        );
    }
    let watchdog = lock_file(folder, "watchdog.lock")?;
    if !lock_within(&watchdog, Duration::ZERO)? {
        tracing::info!("the last daemon's watchdog still sees to the mount, or closes the roof");
        if !lock_within(&watchdog, LET_GO)? {
            tracing::warn!("the watchdog does not let go of the mount");
        }
    }
    Ok(Claim(daemon))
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

    /// Keeps watch until `stop`. It is a task beside the rest of the
    /// daemon's, so that its word shows that those run too.
    pub async fn keep(mut self, equipment: Arc<RigSetup>, safety: SafetyNow, stop: Arc<Notify>) {
        let mut beat = tokio::time::interval(BEAT);
        beat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let charge = || {
            let mount = equipment.real_mount()?;
            let safety = safety.lock().unwrap_or_else(|p| p.into_inner());
            let Emergency { roofs, at_once } = safety.as_ref().map(Safety::emergency)?;
            Some(Box::new(Charge {
                mount,
                roofs,
                at_once,
            }))
        };
        loop {
            tokio::select! {
                _ = beat.tick() => {}
                () = stop.notified() => break,
            }
            let charge = charge();
            if self.watchdog.is_none() && charge.is_none() {
                continue;
            }
            self.say(&Word::Alive(charge)).await;
        }
        if let Some(charge) = charge().filter(|c| c.at_once) {
            // the roof is half closed, and the watchdog goes on with that
            tracing::warn!("the roof is still being closed, which is left to the watchdog");
            self.say(&Word::Alive(Some(charge))).await;
            // the pipe ends with this process, once it has let go of the
            // folder, or the watchdog would take it for a new daemon
            std::mem::forget(self.watchdog.take());
        } else if self.watchdog.is_some() {
            self.say(&Word::Bye).await;
        }
    }

    async fn say(&mut self, word: &Word) {
        if self.watchdog.is_none() {
            if self.started.is_some_and(|at| at.elapsed() < RESTART) {
                return;
            }
            self.started = Some(Instant::now());
            match self.start() {
                Ok(watchdog) => self.watchdog = Some(watchdog),
                Err(e) => {
                    tracing::error!("Nothing stops the mount if the daemon dies: {e:#}");
                    return;
                }
            }
        }
        let Some((_, input)) = &mut self.watchdog else {
            return;
        };
        let mut line = serde_json::to_string(word).unwrap_or_default();
        line.push('\n');
        if let Err(e) = input.write_all(line.as_bytes()).await {
            tracing::warn!(error = %e, "the mount's watchdog has ended, so another is started");
            self.watchdog = None;
        }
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
        command.stdout(Stdio::null()).stderr(Stdio::null());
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
    let (say, words) = channel();
    std::thread::spawn(move || {
        for line in BufReader::new(std::io::stdin()).lines() {
            let word = line.ok().and_then(|l| serde_json::from_str(&l).ok());
            let Some(word) = word else { break };
            if say.send(word).is_err() {
                break;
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
        mount,
        roofs,
        runtime: tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?,
    };
    let done = watch.see_to_it(after);
    if let Err(e) = &done {
        tracing::error!("{e:#}");
    }
    done
}

/// A mount whose daemon is gone.
struct Watch<'a> {
    args: &'a WatchdogArgs,
    gone: Instant,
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
    fn see_to_it(&self, after: Duration) -> Result<()> {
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
        daemon_is_back(&self.args.data_dir, self.gone)
    }

    /// Takes the mount. None but the holder of what this returns may use it.
    fn hold(&self) -> Result<File> {
        let held = lock_file(&self.args.data_dir, "watchdog.lock")?;
        if !lock_within(&held, LET_GO)? {
            bail!("Another watchdog has the mount");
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
        let journal = Journal::open(&self.args.data_dir.join(crate::JOURNAL));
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
    fn a_dying_daemon_can_hold_the_lock_after_its_pipe_closes() {
        let folder = tempfile::tempdir().unwrap();
        let old = claim(folder.path()).unwrap();
        let exiting = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(150));
            drop(old);
        });
        assert!(!daemon_is_back(folder.path(), Instant::now()).unwrap());
        exiting.join().unwrap();

        let _replacement = claim(folder.path()).unwrap();
        assert!(daemon_is_back(folder.path(), Instant::now()).unwrap());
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
        claim(folder.path()).unwrap();
        assert!(started.elapsed() >= busy);
    }
}
