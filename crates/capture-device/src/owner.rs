//! The owner thread of each device, its handle, and the rig that holds
//! them.

use crate::{DeviceError, Driver, DriverInfo};
use capture_types::{Connection, DeviceCommand, DeviceId, DeviceState, DeviceSummary, Health};
use std::sync::Mutex;
use std::sync::mpsc::{self, RecvTimeoutError};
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
    pub state: Option<DeviceState>,
    pub read_at: Option<Instant>,
    /// An earlier motion command's outcome is uncertain; motion is refused
    /// until a state read answers.
    pub motion_blocked: bool,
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

    /// Changes to the snapshot, for a WebSocket feed.
    pub fn subscribe(&self) -> watch::Receiver<Snapshot> {
        self.snapshot.clone()
    }

    /// Waits, at most `within`, for the owner's first state read to answer
    /// or fail. Returns whether it did.
    pub async fn settled(&self, within: Duration) -> bool {
        let mut changes = self.snapshot.clone();
        let first = changes.wait_for(|s| s.connection != Connection::Connecting);
        matches!(tokio::time::timeout(within, first).await, Ok(Ok(_)))
    }

    pub fn summary(&self) -> DeviceSummary {
        let s = self.snapshot();
        DeviceSummary {
            id: self.id.clone(),
            class: self.info.class,
            name: self.info.name.clone(),
            backend: self.info.backend,
            connection: s.connection,
            state: s.state,
            age_ms: s
                .read_at
                .map(|t| u64::try_from(t.elapsed().as_millis()).unwrap_or(u64::MAX)),
        }
    }

    /// Runs a command through the owner, within the deadline.
    pub async fn command(&self, command: DeviceCommand) -> Result<(), DeviceError> {
        let moves = command.moves();
        let (reply, answer) = oneshot::channel();
        self.messages
            .send(Message::Run { command, reply })
            .map_err(|_| DeviceError::Lost("The device's owner has stopped".into()))?;
        match tokio::time::timeout(self.config.command_deadline, answer).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => Err(DeviceError::Lost(
                "The device's owner stopped during the command".into(),
            )),
            Err(_) => {
                let waited = self.config.command_deadline.as_secs_f64();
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

/// Starts the owner thread for a driver.
pub fn spawn(
    id: DeviceId,
    driver: Box<dyn Driver>,
    config: OwnerConfig,
) -> std::io::Result<(DeviceHandle, JoinHandle<()>)> {
    let info = driver.info();
    let (messages, inbox) = mpsc::channel();
    let (publish, snapshot) = watch::channel(Snapshot {
        connection: Connection::Connecting,
        state: None,
        read_at: None,
        motion_blocked: false,
    });
    let thread = std::thread::Builder::new()
        .name(format!("device {id}"))
        .spawn(move || run(driver, inbox, publish, config.poll_interval))?;
    Ok((
        DeviceHandle {
            id,
            info,
            config,
            messages,
            snapshot,
        },
        thread,
    ))
}

fn run(
    mut driver: Box<dyn Driver>,
    inbox: mpsc::Receiver<Message>,
    publish: watch::Sender<Snapshot>,
    poll_interval: Duration,
) {
    let mut blocked = false;
    refresh(driver.as_mut(), &publish, &mut blocked);
    let mut next_poll = Instant::now() + poll_interval;
    loop {
        let wait = next_poll.saturating_duration_since(Instant::now());
        match inbox.recv_timeout(wait) {
            Ok(Message::Run { command, reply }) => {
                let result = if blocked && command.moves() {
                    Err(DeviceError::Rejected(
                        "An earlier motion command's outcome is uncertain; motion waits until \
                         the device's state has been read back"
                            .into(),
                    ))
                } else {
                    driver.command(&command)
                };
                if command.moves() && matches!(result, Err(DeviceError::Uncertain(_))) {
                    blocked = true;
                }
                if let Err(e) = &result {
                    tracing::warn!(?command, error = %e, kind = e.kind(), "device command");
                }
                let _ = reply.send(result);
                refresh(driver.as_mut(), &publish, &mut blocked);
                next_poll = Instant::now() + poll_interval;
            }
            Ok(Message::Stop) | Err(RecvTimeoutError::Disconnected) => break,
            Err(RecvTimeoutError::Timeout) => {
                driver.poll();
                refresh(driver.as_mut(), &publish, &mut blocked);
                next_poll = Instant::now() + poll_interval;
            }
        }
    }
    driver.close();
}

fn refresh(driver: &mut dyn Driver, publish: &watch::Sender<Snapshot>, blocked: &mut bool) {
    let read = driver.state();
    publish.send_modify(|s| {
        match read {
            Ok(state) => {
                *blocked = false;
                s.connection = match &state {
                    DeviceState::Mount(m) => match &m.fault {
                        Some(reason) => Connection::Faulted {
                            reason: reason.clone(),
                        },
                        None => Connection::Connected,
                    },
                    DeviceState::Camera(_) => Connection::Connected,
                };
                s.state = Some(state);
                s.read_at = Some(Instant::now());
            }
            Err(DeviceError::Lost(reason)) => s.connection = Connection::Lost { reason },
            Err(e) => {
                s.connection = Connection::Faulted {
                    reason: e.to_string(),
                }
            }
        }
        s.motion_blocked = *blocked;
    });
}

/// Every device of the rig.
pub struct Rig {
    devices: Vec<DeviceHandle>,
    threads: Mutex<Vec<JoinHandle<()>>>,
    started: Instant,
}

impl Default for Rig {
    fn default() -> Self {
        Self::new()
    }
}

impl Rig {
    pub fn new() -> Self {
        Self {
            devices: Vec::new(),
            threads: Mutex::new(Vec::new()),
            started: Instant::now(),
        }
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
        let (handle, thread) = spawn(id, driver, config)?;
        self.devices.push(handle);
        self.threads
            .get_mut()
            .unwrap_or_else(|p| p.into_inner())
            .push(thread);
        Ok(())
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

    /// Stops every owner, which leaves its device safe, and waits up to
    /// `wait` for them. Returns the devices whose owner did not stop.
    pub fn shutdown(&self, wait: Duration) -> Vec<DeviceId> {
        for d in &self.devices {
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
    use capture_types::{Backend, DeviceClass, MountState, PositionState};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    #[derive(Default)]
    struct Shared {
        slews: AtomicUsize,
        hang: AtomicBool,
        uncertain: AtomicBool,
        fail_reads: AtomicBool,
        closed: AtomicBool,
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
        fn command(&mut self, command: &DeviceCommand) -> Result<(), DeviceError> {
            if self.0.hang.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(300));
            }
            match command {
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
        let mut rig = Rig::new();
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
            m.command(DeviceCommand::Expose { seconds: 1.0 }).await,
            Err(DeviceError::Rejected(_))
        ));
        assert!(rig.get("x").is_none());
        assert!(rig.shutdown(Duration::from_secs(1)).is_empty());
        assert!(shared.closed.load(Ordering::SeqCst), "close leaves it safe");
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
}
