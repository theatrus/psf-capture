//! The owner thread of each device, its handle, and the rig that holds
//! them.
//!
//! The owner writes each command's intent to the journal before it sends
//! the command, and its outcome after. Every change it reads goes on the
//! rig's event bus.
//!
//! A frame that is to be saved is on the disk, and in the journal, before
//! its exposure is done.

use crate::bus::EventBus;
use crate::images::{Exposure, Images};
use crate::{DeviceError, Driver, DriverInfo, Frame, Interrupt};
use capture_store::{Journal, StoreError};
use capture_types::{
    Connection, DeviceClass, DeviceCommand, DeviceId, DeviceState, DeviceSummary, EventKind,
    FrameSummary, Health, JournalEntry, JournalRecord, Outcome,
};
use std::collections::HashMap;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use tokio::sync::{oneshot, watch};

/// How an owner paces its device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OwnerConfig {
    /// How often the state is read when no command is running.
    pub poll_interval: Duration,
    /// How long a command may take before the handle gives up on it.
    pub command_deadline: Duration,
}

impl Default for OwnerConfig {
    fn default() -> Self {
        Self {
            poll_interval: Duration::from_millis(500),
            command_deadline: Duration::from_secs(10),
        }
    }
}

/// What the owner last read.
#[derive(Debug, Clone)]
pub struct Snapshot {
    pub connection: Connection,
    /// The command running now.
    pub running: Option<DeviceCommand>,
    pub state: Option<DeviceState>,
    pub read_at: Option<Instant>,
    /// An earlier motion command's outcome is uncertain; motion is refused
    /// until a state read answers.
    pub motion_blocked: bool,
}

/// What the owners and the rig share: the journal and the bus.
struct Shared {
    journal: Arc<Journal>,
    bus: EventBus,
    images: Option<Arc<dyn Images>>,
    views: Mutex<Views>,
}

/// What a camera's owner may read of the other devices.
#[derive(Default)]
struct Views {
    devices: HashMap<DeviceId, (DriverInfo, watch::Receiver<Snapshot>)>,
    light_paths: HashMap<DeviceId, Vec<DeviceId>>,
}

impl Shared {
    fn record(
        &self,
        device: Option<&DeviceId>,
        record: JournalRecord,
    ) -> Result<JournalEntry, StoreError> {
        let entry = self.journal.append(device, record)?;
        self.bus.publish(EventKind::Journal {
            entry: entry.clone(),
        });
        Ok(entry)
    }

    fn views(&self) -> MutexGuard<'_, Views> {
        self.views.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// The devices in a camera's light path, as they stand.
    fn light_path(&self, camera: &DeviceId) -> Vec<DeviceSummary> {
        let views = self.views();
        let path = views.light_paths.get(camera).into_iter().flatten();
        path.filter_map(|id| {
            let (info, snapshot) = views.devices.get(id)?;
            Some(summarize(id, info, &snapshot.borrow()))
        })
        .collect()
    }
}

enum Message {
    Run {
        command: DeviceCommand,
        reply: oneshot::Sender<Result<(), DeviceError>>,
    },
    Stop,
}

/// The daemon's way to one device.
pub struct DeviceHandle {
    id: DeviceId,
    info: DriverInfo,
    config: OwnerConfig,
    messages: mpsc::Sender<Message>,
    snapshot: watch::Receiver<Snapshot>,
    frame: watch::Receiver<Option<Frame>>,
    interrupt: Interrupt,
}

impl DeviceHandle {
    pub fn id(&self) -> &DeviceId {
        &self.id
    }

    pub fn info(&self) -> &DriverInfo {
        &self.info
    }

    pub fn snapshot(&self) -> Snapshot {
        self.snapshot.borrow().clone()
    }

    /// A camera's newest frame. Older ones are not kept. Once a state
    /// names a frame, this returns that frame or a newer one.
    pub fn frame(&self) -> Option<Frame> {
        self.frame.borrow().clone()
    }

    /// Waits, at most `within`, for the owner's first state read to answer
    /// or fail. Returns whether it did.
    pub async fn settled(&self, within: Duration) -> bool {
        let mut changes = self.snapshot.clone();
        let first = changes.wait_for(|s| s.connection != Connection::Connecting);
        matches!(tokio::time::timeout(within, first).await, Ok(Ok(_)))
    }

    pub fn summary(&self) -> DeviceSummary {
        summarize(&self.id, &self.info, &self.snapshot())
    }

    /// Runs a command through the owner, within the deadline. An abort
    /// ends the command that is running and refuses those still waiting;
    /// see [`crate::interrupt`].
    pub async fn command(&self, command: DeviceCommand) -> Result<(), DeviceError> {
        let moves = command.moves();
        // an exposure's own length comes on top of the device's deadline
        let deadline = self.config.command_deadline + command.duration();
        let (reply, answer) = oneshot::channel();
        if matches!(command, DeviceCommand::Abort {}) {
            self.interrupt.raise();
        }
        self.messages
            .send(Message::Run { command, reply })
            .map_err(|_| DeviceError::Lost("The device's owner has stopped".into()))?;
        match tokio::time::timeout(deadline, answer).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => Err(DeviceError::Lost(
                "The device's owner stopped during the command".into(),
            )),
            Err(_) => {
                let waited = deadline.as_secs_f64();
                if moves {
                    Err(DeviceError::Uncertain(format!(
                        "No answer within {waited:.1} s; the device may be moving"
                    )))
                } else {
                    Err(DeviceError::Failed(format!(
                        "No answer within {waited:.1} s"
                    )))
                }
            }
        }
    }
}

fn summarize(id: &DeviceId, info: &DriverInfo, s: &Snapshot) -> DeviceSummary {
    DeviceSummary {
        id: id.clone(),
        class: info.class,
        name: info.name.clone(),
        backend: info.backend,
        connection: s.connection.clone(),
        running: s.running.clone(),
        state: s.state.clone(),
        age_ms: s
            .read_at
            .map(|t| u64::try_from(t.elapsed().as_millis()).unwrap_or(u64::MAX)),
    }
}

/// The journal's form of a command's result.
pub fn outcome(result: &Result<(), DeviceError>) -> Outcome {
    match result {
        Ok(()) => Outcome::Done,
        Err(DeviceError::Rejected(reason)) => Outcome::Rejected {
            reason: reason.clone(),
        },
        Err(DeviceError::Failed(reason)) => Outcome::Failed {
            reason: reason.clone(),
        },
        Err(DeviceError::Aborted(reason)) => Outcome::Aborted {
            reason: reason.clone(),
        },
        Err(DeviceError::Lost(reason)) => Outcome::Lost {
            reason: reason.clone(),
        },
        Err(DeviceError::Uncertain(reason)) => Outcome::Uncertain {
            reason: reason.clone(),
        },
    }
}

struct Owner {
    id: DeviceId,
    info: DriverInfo,
    driver: Box<dyn Driver>,
    publish: watch::Sender<Snapshot>,
    frame: watch::Sender<Option<Frame>>,
    interrupt: Interrupt,
    shared: Arc<Shared>,
    blocked: bool,
    /// What was measured on the newest frame, and its file.
    newest: Option<FrameSummary>,
}

fn spawn(
    id: DeviceId,
    driver: Box<dyn Driver>,
    config: OwnerConfig,
    shared: Arc<Shared>,
) -> std::io::Result<(DeviceHandle, JoinHandle<()>)> {
    let info = driver.info();
    let (messages, inbox) = mpsc::channel();
    let (publish, snapshot) = watch::channel(Snapshot {
        connection: Connection::Connecting,
        running: None,
        state: None,
        read_at: None,
        motion_blocked: false,
    });
    let (frame_sender, frame) = watch::channel(None);
    let interrupt = Interrupt::default();
    let owner = Owner {
        id: id.clone(),
        info: info.clone(),
        driver,
        publish,
        frame: frame_sender,
        interrupt: interrupt.clone(),
        shared,
        blocked: false,
        newest: None,
    };
    let thread = std::thread::Builder::new()
        .name(format!("device {id}"))
        .spawn(move || owner.run(inbox, config.poll_interval))?;
    Ok((
        DeviceHandle {
            id,
            info,
            config,
            messages,
            snapshot,
            frame,
            interrupt,
        },
        thread,
    ))
}

impl Owner {
    fn run(mut self, inbox: mpsc::Receiver<Message>, poll_interval: Duration) {
        self.refresh();
        let mut next_poll = Instant::now() + poll_interval;
        loop {
            let wait = next_poll.saturating_duration_since(Instant::now());
            match inbox.recv_timeout(wait) {
                Ok(Message::Run { command, reply }) => {
                    if matches!(command, DeviceCommand::Abort {}) {
                        self.interrupt.lower();
                    }
                    let result = self.execute(command);
                    // read back first, so the caller sees the state the
                    // command left
                    self.refresh();
                    let _ = reply.send(result);
                    next_poll = Instant::now() + poll_interval;
                }
                Ok(Message::Stop) | Err(RecvTimeoutError::Disconnected) => break,
                Err(RecvTimeoutError::Timeout) => {
                    self.driver.poll();
                    self.refresh();
                    next_poll = Instant::now() + poll_interval;
                }
            }
        }
        self.driver.close();
    }

    /// Journals the intent, runs the command, journals the outcome.
    fn execute(&mut self, command: DeviceCommand) -> Result<(), DeviceError> {
        let issued = match self.shared.record(
            Some(&self.id),
            JournalRecord::CommandIssued {
                command: command.clone(),
            },
        ) {
            Ok(entry) => entry.seq,
            Err(e) => {
                tracing::error!(device = %self.id, error = %e, "journal");
                return Err(DeviceError::Failed(format!(
                    "The journal could not record the command, so it was not sent: {e}"
                )));
            }
        };
        let result = if self.blocked && command.moves() {
            Err(DeviceError::Rejected(
                "An earlier motion command's outcome is uncertain; motion waits until the \
                 device's state has been read back"
                    .into(),
            ))
        } else {
            // an abort always goes through, even with another behind it
            let go = match command {
                DeviceCommand::Abort {} => Ok(()),
                _ => self.interrupt.check(),
            };
            go.and_then(|()| {
                let save = match &command {
                    // a camera alone can expose, and any other driver says so
                    DeviceCommand::Expose { save, .. }
                        if self.info.class == DeviceClass::Camera =>
                    {
                        *save
                    }
                    _ => {
                        self.announce(&command);
                        return self.driver.command(&command, &self.interrupt);
                    }
                };
                let images = self.shared.images.clone().filter(|_| save);
                match &images {
                    Some(images) => images.ready().map_err(DeviceError::Rejected)?,
                    None if save => {
                        return Err(DeviceError::Rejected(
                            "This rig has no folder to save images in".into(),
                        ));
                    }
                    None => {}
                }
                let before = self.shared.light_path(&self.id);
                self.announce(&command);
                self.driver.command(&command, &self.interrupt)?;
                self.keep(images.as_deref(), issued, &before)
            })
        };
        if command.moves() && matches!(result, Err(DeviceError::Uncertain(_))) {
            self.blocked = true;
        }
        if let Err(e) = &result {
            tracing::warn!(device = %self.id, ?command, error = %e, kind = e.kind(), "device command");
        }
        if let Err(e) = self.shared.record(
            Some(&self.id),
            JournalRecord::CommandFinished {
                issued,
                outcome: outcome(&result),
            },
        ) {
            tracing::error!(device = %self.id, error = %e, "journal");
        }
        result
    }

    /// Saves the frame just taken, if it is to be saved, and then measures
    /// it. A frame that could not be saved can still be seen.
    fn keep(
        &mut self,
        images: Option<&dyn Images>,
        issued: u64,
        before: &[DeviceSummary],
    ) -> Result<(), DeviceError> {
        let frame = self
            .driver
            .frame()
            .ok_or_else(|| DeviceError::Failed("The camera gave no frame".into()))?;
        let saved = images.map(|images| self.save(images, &frame, issued, before));
        let mut summary = frame.measure();
        let result = match saved {
            Some(Ok(file)) => {
                summary.file = Some(file);
                Ok(())
            }
            Some(Err(e)) => Err(e),
            None => Ok(()),
        };
        self.newest = Some(summary);
        result
    }

    /// Saves a frame, journals its file, and returns the file's name.
    fn save(
        &self,
        images: &dyn Images,
        frame: &Frame,
        issued: u64,
        before: &[DeviceSummary],
    ) -> Result<String, DeviceError> {
        let saved = images
            .save(&Exposure {
                camera: &self.id,
                frame,
                before,
                after: &self.shared.light_path(&self.id),
            })
            .map_err(|e| {
                DeviceError::Failed(format!("The frame was taken, but could not be saved: {e}"))
            })?;
        if let Err(e) = self.shared.record(
            Some(&self.id),
            JournalRecord::FrameSaved {
                issued,
                file: saved.file.clone(),
                bytes: saved.bytes,
                sha256: saved.sha256,
            },
        ) {
            tracing::error!(device = %self.id, error = %e, "journal");
        }
        Ok(saved.file)
    }

    /// Fills in what was measured on a frame, and its file.
    fn fill(&self, summary: &mut FrameSummary) {
        if let Some(newest) = &self.newest
            && newest.sequence == summary.sequence
        {
            *summary = newest.clone();
        }
    }

    /// Publishes that a command is running. An abort is over at once.
    fn announce(&self, command: &DeviceCommand) {
        if matches!(command, DeviceCommand::Abort {}) {
            return;
        }
        self.publish
            .send_modify(|s| s.running = Some(command.clone()));
        let now = self.publish.borrow().clone();
        self.shared.bus.publish(EventKind::Device {
            device: summarize(&self.id, &self.info, &now),
        });
    }

    /// Reads the state, publishes it, and journals a connection change.
    fn refresh(&mut self) {
        let mut read = self.driver.state();
        if let Ok(DeviceState::Camera(camera)) = &mut read
            && let Some(frame) = &mut camera.last_frame
        {
            self.fill(frame);
        }
        // kept before the state that names it is published
        if let Some(mut frame) = self.driver.frame() {
            self.fill(&mut frame.summary);
            self.frame.send_if_modified(|kept| {
                let newer = kept
                    .as_ref()
                    .is_none_or(|k| k.summary.sequence != frame.summary.sequence);
                if newer {
                    *kept = Some(frame);
                }
                newer
            });
        }
        let before = self.publish.borrow().clone();
        let mut after = before.clone();
        match read {
            Ok(state) => {
                self.blocked = false;
                after.connection = match &state {
                    DeviceState::Mount(m) => match &m.fault {
                        Some(reason) => Connection::Faulted {
                            reason: reason.clone(),
                        },
                        None => Connection::Connected,
                    },
                    _ => Connection::Connected,
                };
                after.state = Some(state);
                after.read_at = Some(Instant::now());
            }
            Err(DeviceError::Lost(reason)) => after.connection = Connection::Lost { reason },
            Err(e) => {
                after.connection = Connection::Faulted {
                    reason: e.to_string(),
                }
            }
        }
        after.motion_blocked = self.blocked;
        after.running = None;
        let changed = after.connection != before.connection
            || after.state != before.state
            || after.running != before.running
            || after.motion_blocked != before.motion_blocked;
        // journaled before anyone can read the new snapshot
        if after.connection != before.connection
            && let Err(e) = self.shared.record(
                Some(&self.id),
                JournalRecord::ConnectionChanged {
                    connection: after.connection.clone(),
                },
            )
        {
            tracing::error!(device = %self.id, error = %e, "journal");
        }
        self.publish.send_replace(after.clone());
        if changed {
            self.shared.bus.publish(EventKind::Device {
                device: summarize(&self.id, &self.info, &after),
            });
        }
    }
}

/// Every device of the rig, with its journal and event bus.
pub struct Rig {
    devices: Vec<DeviceHandle>,
    threads: Mutex<Vec<JoinHandle<()>>>,
    started: Instant,
    shared: Arc<Shared>,
}

impl Rig {
    /// A rig that saves no frames.
    pub fn new(journal: Arc<Journal>) -> Self {
        Self::build(journal, None)
    }

    /// A rig that saves frames to `images`.
    pub fn saving(journal: Arc<Journal>, images: Arc<dyn Images>) -> Self {
        Self::build(journal, Some(images))
    }

    fn build(journal: Arc<Journal>, images: Option<Arc<dyn Images>>) -> Self {
        Self {
            devices: Vec::new(),
            threads: Mutex::new(Vec::new()),
            started: Instant::now(),
            shared: Arc::new(Shared {
                journal,
                bus: EventBus::new(),
                images,
                views: Mutex::default(),
            }),
        }
    }

    /// A rig whose journal lives only as long as the process, for tests
    /// and dry runs.
    pub fn in_memory() -> Result<Self, StoreError> {
        Ok(Self::new(Arc::new(Journal::in_memory()?)))
    }

    /// Adds a device and starts its owner.
    pub fn add(
        &mut self,
        id: DeviceId,
        driver: Box<dyn Driver>,
        config: OwnerConfig,
    ) -> std::io::Result<()> {
        if self.get(&id.0).is_some() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::AlreadyExists,
                format!("Device {id} is already in the rig"),
            ));
        }
        let info = driver.info();
        self.shared
            .record(
                Some(&id),
                JournalRecord::DeviceAdded {
                    class: info.class,
                    name: info.name.clone(),
                    backend: info.backend,
                },
            )
            .map_err(std::io::Error::other)?;
        let (handle, thread) = spawn(id, driver, config, self.shared.clone())?;
        self.shared.views().devices.insert(
            handle.id.clone(),
            (handle.info.clone(), handle.snapshot.clone()),
        );
        self.devices.push(handle);
        self.threads
            .get_mut()
            .unwrap_or_else(|p| p.into_inner())
            .push(thread);
        Ok(())
    }

    /// Names the devices a camera looks through: its mount, its focuser and
    /// its filter wheel. They go in its frames' headers. A guide camera has
    /// a mount, but not the main camera's filter.
    pub fn set_light_path(&mut self, camera: DeviceId, devices: Vec<DeviceId>) {
        self.shared.views().light_paths.insert(camera, devices);
    }

    pub fn devices(&self) -> &[DeviceHandle] {
        &self.devices
    }

    pub fn get(&self, id: &str) -> Option<&DeviceHandle> {
        self.devices.iter().find(|d| d.id.0 == id)
    }

    pub fn summaries(&self) -> Vec<DeviceSummary> {
        self.devices.iter().map(DeviceHandle::summary).collect()
    }

    pub fn health(&self, version: &str) -> Health {
        Health {
            version: version.into(),
            uptime_seconds: self.started.elapsed().as_secs(),
            devices: self.devices.len(),
        }
    }

    pub fn bus(&self) -> &EventBus {
        &self.shared.bus
    }

    pub fn journal(&self) -> &Journal {
        &self.shared.journal
    }

    /// Writes a rig-wide entry, such as the daemon starting, and publishes
    /// it.
    pub fn record(&self, record: JournalRecord) -> Result<JournalEntry, StoreError> {
        self.shared.record(None, record)
    }

    /// Stops every owner, which aborts its running command and leaves its
    /// device safe, and waits up to `wait` for them. Returns the devices
    /// whose owner did not stop.
    pub fn shutdown(&self, wait: Duration) -> Vec<DeviceId> {
        for d in &self.devices {
            // never lowered: nothing more starts
            d.interrupt.raise();
            let _ = d.messages.send(Message::Stop);
        }
        let threads = std::mem::take(&mut *self.threads.lock().unwrap_or_else(|p| p.into_inner()));
        let deadline = Instant::now() + wait;
        while Instant::now() < deadline && threads.iter().any(|t| !t.is_finished()) {
            std::thread::sleep(Duration::from_millis(10));
        }
        let mut stuck = Vec::new();
        for (d, t) in self.devices.iter().zip(threads) {
            if t.is_finished() {
                let _ = t.join();
            } else {
                stuck.push(d.id.clone());
            }
        }
        stuck
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::images::Saved;
    use crate::{Sensor, Shot};
    use capture_types::{Backend, CameraState, ImageType, MountState, PositionState};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    #[derive(Default)]
    struct Shared {
        slews: AtomicUsize,
        hang: AtomicBool,
        uncertain: AtomicBool,
        fail_reads: AtomicBool,
        closed: AtomicBool,
        /// A slew lasts until it is interrupted.
        endless: AtomicBool,
    }

    struct Fake(Arc<Shared>);

    impl Driver for Fake {
        fn info(&self) -> DriverInfo {
            DriverInfo {
                class: DeviceClass::Mount,
                name: "fake".into(),
                backend: Backend::Simulator,
            }
        }
        fn state(&mut self) -> Result<DeviceState, DeviceError> {
            if self.0.fail_reads.load(Ordering::SeqCst) {
                return Err(DeviceError::Lost("unplugged".into()));
            }
            Ok(DeviceState::Mount(MountState {
                ra_hours: self.0.slews.load(Ordering::SeqCst) as f64,
                dec_degrees: 0.0,
                position_state: PositionState::Assumed,
                pier_side: None,
                tracking: false,
                slewing: false,
                parked: false,
                at_home: false,
                fault: None,
            }))
        }
        fn command(
            &mut self,
            command: &DeviceCommand,
            interrupt: &Interrupt,
        ) -> Result<(), DeviceError> {
            if self.0.hang.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(300));
            }
            match command {
                DeviceCommand::Slew { .. } if self.0.endless.load(Ordering::SeqCst) => {
                    assert!(!interrupt.sleep(Duration::from_secs(20)), "never aborted");
                    Err(DeviceError::Aborted("stopped partway".into()))
                }
                DeviceCommand::Slew { .. } => {
                    if self.0.uncertain.swap(false, Ordering::SeqCst) {
                        return Err(DeviceError::Uncertain("no reply".into()));
                    }
                    self.0.slews.fetch_add(1, Ordering::SeqCst);
                    Ok(())
                }
                DeviceCommand::Abort {} => Ok(()),
                other => Err(crate::not_for(DeviceClass::Mount, other)),
            }
        }
        fn close(&mut self) {
            self.0.closed.store(true, Ordering::SeqCst);
        }
    }

    fn rig(shared: &Arc<Shared>, config: OwnerConfig) -> Rig {
        let mut rig = Rig::in_memory().unwrap();
        rig.add(DeviceId::new("m"), Box::new(Fake(shared.clone())), config)
            .unwrap();
        rig
    }

    fn slew() -> DeviceCommand {
        DeviceCommand::Slew {
            ra_hours: 1.0,
            dec_degrees: 2.0,
        }
    }

    fn fast() -> OwnerConfig {
        OwnerConfig {
            poll_interval: Duration::from_secs(3600),
            command_deadline: Duration::from_millis(100),
        }
    }

    #[tokio::test]
    async fn commands_run_and_the_state_follows() {
        let shared = Arc::new(Shared::default());
        let rig = rig(&shared, fast());
        let m = rig.get("m").unwrap();
        m.command(slew()).await.unwrap();
        let summary = m.summary();
        assert_eq!(summary.connection, Connection::Connected);
        let Some(DeviceState::Mount(state)) = summary.state else {
            panic!("no state")
        };
        assert_eq!(state.ra_hours, 1.0, "the state is read after a command");
        assert!(summary.age_ms.is_some());
        assert!(matches!(
            m.command(DeviceCommand::look(1.0)).await,
            Err(DeviceError::Rejected(_))
        ));
        assert!(rig.get("x").is_none());
        assert!(rig.shutdown(Duration::from_secs(1)).is_empty());
        assert!(shared.closed.load(Ordering::SeqCst), "close leaves it safe");
    }

    #[tokio::test]
    async fn the_journal_has_each_intent_before_its_outcome() {
        let shared = Arc::new(Shared::default());
        let rig = rig(&shared, fast());
        let m = rig.get("m").unwrap();
        assert!(m.settled(Duration::from_secs(1)).await);
        let mut sub = rig.bus().subscribe(None);
        m.command(slew()).await.unwrap();
        let _ = m.command(DeviceCommand::look(1.0)).await;
        rig.shutdown(Duration::from_secs(1));

        let mut entries = rig.journal().recent(None, 100).unwrap();
        entries.reverse();
        let kinds: Vec<_> = entries
            .iter()
            .map(|e| match &e.record {
                JournalRecord::DeviceAdded { .. } => "added".to_string(),
                JournalRecord::ConnectionChanged { connection } => format!("{connection:?}"),
                JournalRecord::CommandIssued { .. } => "issued".to_string(),
                JournalRecord::CommandFinished { issued, outcome } => {
                    format!("finished {issued} {outcome:?}")
                }
                other => format!("{other:?}"),
            })
            .collect();
        assert_eq!(kinds[..3], ["added", "Connected", "issued"]);
        assert_eq!(kinds[3], "finished 3 Done");
        assert_eq!(kinds[4], "issued");
        assert!(kinds[5].starts_with("finished 5 Rejected"), "{kinds:?}");
        assert!(entries.iter().all(|e| e.device == Some(DeviceId::new("m"))));

        // the bus carried the journal entries and the changed state
        let mut seen = Vec::new();
        while let Ok(event) = sub.receiver.try_recv() {
            seen.push(event);
        }
        assert!(seen.windows(2).all(|w| w[1].version == w[0].version + 1));
        assert!(seen.iter().any(|e| matches!(
            &e.kind,
            EventKind::Device { device } if matches!(
                &device.state,
                Some(DeviceState::Mount(s)) if s.ra_hours == 1.0
            )
        )));
        let journaled = seen
            .iter()
            .filter(|e| matches!(e.kind, EventKind::Journal { .. }))
            .count();
        assert_eq!(journaled, 4, "two commands, issued and finished");
    }

    #[tokio::test]
    async fn a_hung_motion_command_is_uncertain_and_others_fail() {
        let shared = Arc::new(Shared::default());
        shared.hang.store(true, Ordering::SeqCst);
        let rig = rig(&shared, fast());
        let m = rig.get("m").unwrap();
        assert!(matches!(
            m.command(slew()).await,
            Err(DeviceError::Uncertain(_))
        ));
        assert!(matches!(
            m.command(DeviceCommand::Abort {}).await,
            Err(DeviceError::Failed(_))
        ));
        rig.shutdown(Duration::from_secs(2));
    }

    #[tokio::test]
    async fn an_uncertain_motion_blocks_motion_until_a_read_answers() {
        let shared = Arc::new(Shared::default());
        shared.uncertain.store(true, Ordering::SeqCst);
        shared.fail_reads.store(true, Ordering::SeqCst);
        let rig = rig(&shared, fast());
        let m = rig.get("m").unwrap();
        assert!(matches!(
            m.command(slew()).await,
            Err(DeviceError::Uncertain(_))
        ));
        assert!(m.snapshot().motion_blocked);
        assert!(matches!(m.summary().connection, Connection::Lost { .. }));
        assert!(
            matches!(m.command(slew()).await, Err(DeviceError::Rejected(_))),
            "no motion while the outcome is unknown"
        );
        m.command(DeviceCommand::Abort {})
            .await
            .expect("stopping is always allowed");
        shared.fail_reads.store(false, Ordering::SeqCst);
        m.command(DeviceCommand::Abort {}).await.unwrap();
        assert!(!m.snapshot().motion_blocked, "a read answered");
        m.command(slew()).await.unwrap();
        rig.shutdown(Duration::from_secs(1));
    }

    /// Waits for the owner to say it is running something.
    async fn running(m: &DeviceHandle) -> Option<DeviceCommand> {
        let mut changes = m.snapshot.clone();
        let wait = changes.wait_for(|s| s.running.is_some());
        let started = tokio::time::timeout(Duration::from_secs(5), wait).await;
        started.unwrap().unwrap().running.clone()
    }

    #[tokio::test]
    async fn an_abort_ends_the_running_command_and_refuses_the_waiting_ones() {
        let shared = Arc::new(Shared::default());
        shared.endless.store(true, Ordering::SeqCst);
        let config = OwnerConfig {
            command_deadline: Duration::from_secs(10),
            ..fast()
        };
        let rig = rig(&shared, config);
        let m = rig.get("m").unwrap();
        let started = Instant::now();
        let aborted = |r: Result<(), DeviceError>| match r {
            Err(DeviceError::Aborted(reason)) => reason,
            other => panic!("{other:?}"),
        };
        // polled in order: the second slew and a pair of aborts queue up
        // behind the first slew, and the last command behind the aborts
        let (first, second, one, two, after) = tokio::join!(
            m.command(slew()),
            async {
                assert_eq!(running(m).await, Some(slew()));
                assert_eq!(m.summary().running, Some(slew()));
                m.command(slew()).await
            },
            async {
                running(m).await;
                tokio::time::sleep(Duration::from_millis(20)).await;
                m.command(DeviceCommand::Abort {}).await
            },
            async {
                running(m).await;
                tokio::time::sleep(Duration::from_millis(20)).await;
                m.command(DeviceCommand::Abort {}).await
            },
            async {
                running(m).await;
                tokio::time::sleep(Duration::from_millis(200)).await;
                shared.endless.store(false, Ordering::SeqCst);
                m.command(slew()).await
            },
        );
        assert_eq!(aborted(first), "stopped partway");
        assert!(aborted(second).contains("before it was sent"));
        one.unwrap();
        two.unwrap();
        after.expect("a command after the aborts runs");
        assert_eq!(shared.slews.load(Ordering::SeqCst), 1);
        assert_eq!(m.snapshot().running, None);
        assert!(started.elapsed() < Duration::from_secs(5));
        rig.shutdown(Duration::from_secs(1));
    }

    #[tokio::test]
    async fn shutting_down_ends_the_running_command() {
        let shared = Arc::new(Shared::default());
        shared.endless.store(true, Ordering::SeqCst);
        let rig = rig(&shared, OwnerConfig::default());
        let m = rig.get("m").unwrap();
        let (slewed, stuck) = tokio::join!(m.command(slew()), async {
            running(m).await;
            rig.shutdown(Duration::from_secs(5))
        });
        assert!(matches!(slewed, Err(DeviceError::Aborted(_))), "{slewed:?}");
        assert!(stuck.is_empty(), "{stuck:?}");
        assert!(shared.closed.load(Ordering::SeqCst), "close leaves it safe");
    }

    #[test]
    fn device_ids_are_unique() {
        let shared = Arc::new(Shared::default());
        let mut rig = rig(&shared, fast());
        assert!(
            rig.add(DeviceId::new("m"), Box::new(Fake(shared.clone())), fast())
                .is_err()
        );
        assert_eq!(rig.health("1").devices, 1);
        rig.shutdown(Duration::from_secs(1));
    }

    /// A camera that takes a frame at once.
    struct FakeCamera(Option<Frame>);

    impl Driver for FakeCamera {
        fn info(&self) -> DriverInfo {
            DriverInfo {
                class: DeviceClass::Camera,
                name: "fake".into(),
                backend: Backend::Simulator,
            }
        }
        fn state(&mut self) -> Result<DeviceState, DeviceError> {
            Ok(DeviceState::Camera(CameraState {
                width: 32,
                height: 32,
                last_frame: self.0.as_ref().map(|f| f.summary.clone()),
            }))
        }
        fn frame(&self) -> Option<Frame> {
            self.0.clone()
        }
        fn command(&mut self, _: &DeviceCommand, _: &Interrupt) -> Result<(), DeviceError> {
            let shot = Shot {
                sequence: self.0.as_ref().map_or(1, |f| f.summary.sequence + 1),
                seconds: 1.0,
                image_type: ImageType::Light,
                started_at_ms: 0,
                sensor: Sensor::default(),
            };
            self.0 = Some(Frame::new(32, 32, vec![100; 1024], shot)?);
            Ok(())
        }
    }

    /// An image folder that is full, or fails, when told to.
    #[derive(Default)]
    struct FakeImages {
        full: AtomicBool,
        fails: AtomicBool,
        saw: Mutex<Vec<(usize, usize)>>,
    }

    impl Images for FakeImages {
        fn ready(&self) -> Result<(), String> {
            match self.full.load(Ordering::SeqCst) {
                true => Err("The disk is full".into()),
                false => Ok(()),
            }
        }
        fn save(&self, exposure: &Exposure) -> Result<Saved, String> {
            // measuring can take seconds, or fail
            assert!(exposure.frame.summary.max_adu == 0, "measured first");
            let saw = (exposure.before.len(), exposure.after.len());
            self.saw.lock().unwrap().push(saw);
            match self.fails.load(Ordering::SeqCst) {
                true => Err("The disk went away".into()),
                false => Ok(Saved {
                    file: format!("{}.fits", exposure.frame.summary.sequence),
                    bytes: 5760,
                    sha256: "ab".into(),
                }),
            }
        }
    }

    #[tokio::test]
    async fn an_exposure_is_done_once_its_frame_is_saved() {
        let images = Arc::new(FakeImages::default());
        let journal = Arc::new(Journal::in_memory().unwrap());
        let mut rig = Rig::saving(journal, images.clone());
        let id = DeviceId::new;
        rig.add(id("m"), Box::new(Fake(Arc::default())), fast())
            .unwrap();
        rig.add(id("c"), Box::new(FakeCamera(None)), fast())
            .unwrap();
        rig.set_light_path(id("c"), vec![id("m"), id("gone")]);
        let camera = rig.get("c").unwrap();
        let save = DeviceCommand::Expose {
            seconds: 1.0,
            image_type: ImageType::Light,
            save: true,
        };
        let newest = || {
            let Some(DeviceState::Camera(state)) = camera.summary().state else {
                panic!("no state")
            };
            let frame = state.last_frame.expect("a frame");
            assert_eq!(camera.frame().unwrap().summary, frame);
            assert_eq!(frame.max_adu, 100, "measured");
            (frame.sequence, frame.file)
        };

        camera.command(save.clone()).await.unwrap();
        assert_eq!(newest(), (1, Some("1.fits".into())));
        let records = rig.journal().recent(None, 3).unwrap();
        let [finished, saved, issued] = &records[..] else {
            panic!("{records:?}")
        };
        assert!(matches!(
            &finished.record,
            JournalRecord::CommandFinished { outcome: Outcome::Done, issued: seq } if *seq == issued.seq
        ));
        assert!(matches!(
            &saved.record,
            JournalRecord::FrameSaved { file, issued: seq, .. } if file == "1.fits" && *seq == issued.seq
        ));

        camera.command(DeviceCommand::look(1.0)).await.unwrap();
        assert_eq!(newest(), (2, None), "only looked at");

        // the frame is still there to see, but the exposure failed
        images.fails.store(true, Ordering::SeqCst);
        let failed = camera.command(save.clone()).await;
        assert!(
            matches!(&failed, Err(DeviceError::Failed(e)) if e.contains("went away")),
            "{failed:?}"
        );
        assert_eq!(newest(), (3, None));
        assert_eq!(*images.saw.lock().unwrap(), [(1, 1), (1, 1)], "the mount");

        // no exposure is spent on a frame that could not be kept
        images.full.store(true, Ordering::SeqCst);
        let refused = camera.command(save.clone()).await;
        assert!(matches!(refused, Err(DeviceError::Rejected(_))));
        assert_eq!(newest().0, 3);
        rig.shutdown(Duration::from_secs(1));

        let mut rig = Rig::in_memory().unwrap();
        rig.add(id("c"), Box::new(FakeCamera(None)), fast())
            .unwrap();
        let refused = rig.get("c").unwrap().command(save).await;
        assert!(matches!(refused, Err(DeviceError::Rejected(_))));
        rig.shutdown(Duration::from_secs(1));
    }
}
