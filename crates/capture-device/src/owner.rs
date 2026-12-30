//! The owner thread of each device, its handle, and the rig that holds
//! them.
//!
//! The owner writes each command's intent to the journal before it sends
//! the command, and its outcome after. Every change it reads goes on the
//! rig's event bus. Guide pulses and guide frames are left out of the
//! journal; see [`DeviceCommand::routine`].
//!
//! A frame that is to be saved is on the disk, and in the journal, before
//! its exposure is done. It is measured afterwards, at the camera's desk
//! (see [`crate::analysis`]), while the owner goes on.

#[path = "bridge.rs"]
mod bridge;
#[path = "home.rs"]
mod home;
#[path = "panel_gate.rs"]
mod panel_gate;
pub use home::HOME;
#[path = "reservation.rs"]
mod reservation;
pub use reservation::{PowerReply, RoofMotion, SetupChange};
#[path = "storage.rs"]
mod storage;
#[path = "timing.rs"]
mod timing;
use crate::Metadata;
use crate::analysis::{Analysts, Desk, Finding, InProcess, Job};
use crate::bus::EventBus;
use crate::claim::Hold;
use crate::guide_window::{Window, Windows};
use crate::images::{Exposure, Images};
use crate::{DeviceError, Driver, DriverInfo, Frame, Interrupt};
use capture_store::{Journal, StoreError};
use capture_types::{
    CameraState, Connection, DeviceClass, DeviceCommand, DeviceId, DeviceState, DeviceSummary,
    EventKind, FrameAnalysis, FrameSolve, FrameSummary, Health, JournalEntry, JournalRecord,
    LONGEST_PULSE_MS, Outcome, PlateSolution, PositionState,
};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use tokio::sync::{broadcast, oneshot, watch};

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

fn urgent(class: DeviceClass, command: &DeviceCommand) -> bool {
    matches!(command, DeviceCommand::Abort {})
        || (class == DeviceClass::CoverCalibrator
            && matches!(command, DeviceCommand::Lamp { brightness: 0 }))
}

/// What the owner last read.
#[derive(Debug, Clone)]
pub struct Snapshot {
    network: Option<capture_types::NetworkLink>,
    pub connection: Connection,
    /// The command running now.
    pub running: Option<DeviceCommand>,
    pub running_since_ms: Option<u64>,
    pub home: Option<capture_types::HomeCheck>,
    pub position_check: Option<capture_types::PositionCheck>,
    pub state: Option<DeviceState>,
    pub read_at: Option<Instant>,
    /// An earlier motion command's outcome is uncertain; motion is refused
    /// until a state read answers.
    pub motion_blocked: bool,
    /// The operation that has the device to itself.
    pub held_by: Option<String>,
    pub reservation: Option<capture_types::DeviceReservation>,
}

/// How many results of a camera's measurements a slow reader may be behind.
const RESULTS: usize = 64;

/// What the owners and the rig share: the journal and the bus.
struct Shared {
    site: OnceLock<(f64, f64)>,
    optics: OnceLock<(DeviceId, capture_types::Optics)>,
    journal: Arc<Journal>,
    bus: EventBus,
    images: Option<Arc<dyn Images>>,
    views: Mutex<Views>,
    /// Serialize new reservations with direct dispatch and new claims. Never
    /// wait here for an operation to finish. Stop and safety bypass this lock.
    admissions: Mutex<reservation::Admission>,
    setup_seq: OnceLock<u64>,
    mount_profile: OnceLock<String>,
    guard: OnceLock<Arc<dyn Guard>>,
    panel: OnceLock<panel_gate::Gate>,
}

/// Says whether a device may do something, for the rig's safety. It is asked
/// for every command, whoever sends it.
pub trait Guard: Send + Sync {
    /// Additional clearance for automatic temperature corrections.
    fn may_adjust_focus(&self) -> Result<(), String> {
        Ok(())
    }

    /// Why not, if not.
    fn may(&self, id: &DeviceId, class: DeviceClass, command: &DeviceCommand)
    -> Result<(), String>;
}

/// What a camera's owner may read of the other devices.
#[derive(Default)]
struct Views {
    devices: HashMap<DeviceId, (DriverInfo, watch::Receiver<Snapshot>)>,
    light_paths: HashMap<DeviceId, Vec<DeviceId>>,
    mount_moves: HashMap<DeviceId, u64>,
    guides: Windows,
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

    fn looks_through(&self, camera: &DeviceId) -> Vec<DeviceId> {
        let views = self.views();
        views.light_paths.get(camera).cloned().unwrap_or_default()
    }

    /// The devices in a camera's light path, as they stand.
    fn motion(&self, camera: &DeviceId) -> u64 {
        let views = self.views();
        views
            .light_paths
            .get(camera)
            .into_iter()
            .flatten()
            .filter_map(|id| views.mount_moves.get(id))
            .sum()
    }

    fn light_path(&self, camera: &DeviceId) -> Vec<DeviceSummary> {
        let views = self.views();
        let path = views.light_paths.get(camera).into_iter().flatten();
        path.filter_map(|id| {
            let (info, snapshot) = views.devices.get(id)?;
            Some(summarize(id, info, &snapshot.borrow(), Vec::new()))
        })
        .collect()
    }
}

#[derive(Default)]
pub(crate) enum FocusMove {
    #[default]
    Normal,
    Survey,
    Thermal(capture_types::FocuserState),
}

#[derive(Default)]
struct Output {
    /// The caller deadline and the portion available to the camera itself.
    exposure: Option<(Instant, Duration)>,
    home_by: Option<Instant>,
    panel: Option<panel_gate::Access>,
    power: Option<reservation::PowerChange>,
    panel_brightness: Option<u32>,
    actor: Option<Box<capture_types::CommandActor>>,
    /// Record manual pulses and mount dithers, skipping routine guide corrections.
    recorded_pulse: bool,
    focus: Option<Box<FocusMove>>,
    folder: Option<String>,
    metadata: Option<Box<Metadata>>,
    guiding: Option<Arc<Window>>,
}

/// From admission through state publication. The device may still be
/// checking storage before its driver reports any motion or exposure.
struct Pending {
    count: watch::Sender<usize>,
    home: Option<home::Lease>,
}

impl Drop for Pending {
    fn drop(&mut self) {
        drop(self.home.take());
        self.count.send_modify(|n| *n -= 1);
    }
}

enum Message {
    Run {
        command: DeviceCommand,
        output: Box<Output>,
        pending: Option<Pending>,
        reply: oneshot::Sender<Result<Option<FrameSummary>, DeviceError>>,
    },
    Stop,
}

/// Who has what of a device.
#[derive(Default)]
struct Holds {
    /// An operation that has it to itself.
    whole: Option<Hold>,
    /// Whoever guides it, if it is a mount. Anything else may still use it,
    /// which ends the guiding if it moves the mount.
    pulses: Option<Hold>,
}

/// The daemon's way to one device.
pub struct DeviceHandle {
    id: DeviceId,
    info: DriverInfo,
    config: OwnerConfig,
    messages: mpsc::Sender<Message>,
    pending: watch::Sender<usize>,
    homing: home::Gate,
    snapshot: watch::Receiver<Snapshot>,
    frame: watch::Receiver<Option<Frame>>,
    interrupt: Interrupt,
    board: Arc<Board>,
    /// Kept locked while a command is sent, so none slips in as an
    /// operation takes hold.
    held: Mutex<Holds>,
    /// How many aborts anyone has sent. Counted under the lock above.
    stops: watch::Sender<u64>,
    /// How many of them were for the rig's safety.
    halts: AtomicU64,
}

impl DeviceHandle {
    pub fn id(&self) -> &DeviceId {
        &self.id
    }

    pub fn info(&self) -> &DriverInfo {
        &self.info
    }

    pub fn snapshot(&self) -> Snapshot {
        let mut snap = self.snapshot.borrow().clone();
        // A caller's deadline can run out while the owner is still in
        // the driver. Surface that hold even before the next poll.
        if let Some(check) = self.board.position_check() {
            snap.motion_blocked = true;
            snap.position_check = Some(check);
            if let Some(DeviceState::Mount(m)) = &mut snap.state {
                m.position_state = PositionState::Unknown;
            }
        }
        snap
    }

    /// Reads the snapshot from elsewhere, for a simulated device that
    /// depends on this one.
    pub fn view(&self) -> impl Fn() -> Snapshot + Send + use<> {
        let snapshot = self.snapshot.clone();
        move || snapshot.borrow().clone()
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
        self.inspect().0
    }

    /// State and the motion interlock from the same reading, without I/O.
    pub fn inspect(&self) -> (DeviceSummary, bool) {
        let path = self.board.shared.looks_through(&self.id);
        let snapshot = self.snapshot();
        (
            summarize(&self.id, &self.info, &snapshot, path),
            snapshot.motion_blocked,
        )
    }

    /// How measuring each frame ends, from now on. A frame that made way
    /// for a newer one has no result; see [`crate::analysis`].
    pub fn analyses(&self) -> broadcast::Receiver<FrameAnalysis> {
        self.board.analyses.subscribe()
    }

    /// Waits for a light to be solved. A light that made way for a newer
    /// frame never is.
    pub async fn solved(&self, sequence: u64) -> Result<PlateSolution, String> {
        let mut changes = self.snapshot.clone();
        let mut found = None;
        let done = changes.wait_for(|now| {
            let solve = match &now.state {
                Some(DeviceState::Camera(camera)) => camera.last_solve.as_ref(),
                _ => None,
            };
            found = match solve {
                Some(FrameSolve::Solved {
                    sequence: s,
                    solution,
                }) if *s == sequence => Some(Ok(solution.clone())),
                Some(FrameSolve::Failed {
                    sequence: s,
                    reason,
                }) if *s == sequence => Some(Err(reason.clone())),
                _ => None,
            };
            found.is_some()
        });
        let ended = done.await.is_err();
        match found {
            Some(found) if !ended => found,
            _ => Err("The camera's owner has stopped".into()),
        }
    }

    fn held(&self) -> MutexGuard<'_, Holds> {
        self.held.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Fails if an operation has the device, or it runs a command.
    fn spare(&self, held: &Holds) -> Result<(), DeviceError> {
        let name = &self.info.name;
        if let Some(Hold { by, .. }) = &held.whole {
            return Err(DeviceError::Rejected(format!("{by} is using {name}")));
        }
        if self.busy() {
            return Err(DeviceError::Rejected(format!("{name} is busy")));
        }
        Ok(())
    }

    /// Lets an operation have the device to itself. Ends guiding it.
    pub(crate) fn hold(&self, hold: Hold) -> Result<(), DeviceError> {
        let _access = self.access(true)?;
        let mut held = self.held();
        self.spare(&held)?;
        if let Some(guiding) = &held.pulses {
            guiding.end.cancel();
        }
        self.board.held(Some(hold.by.clone()));
        held.whole = Some(hold);
        Ok(())
    }

    /// Lets an operation, and nothing else, send the mount guide pulses.
    pub(crate) fn hold_pulses(&self, hold: Hold) -> Result<(), DeviceError> {
        let _access = self.access(true)?;
        let mut held = self.held();
        self.spare(&held)?;
        if let Some(Hold { by, .. }) = &held.pulses {
            return Err(DeviceError::Rejected(format!(
                "{by} is using {} already",
                self.info.name
            )));
        }
        held.pulses = Some(hold);
        Ok(())
    }

    pub(crate) fn release(&self) {
        let mut held = self.held();
        self.board.held(None);
        held.whole = None;
    }

    pub(crate) fn release_pulses(&self) {
        self.held().pulses = None;
    }

    /// Runs a command through the owner, within the deadline. An abort
    /// ends the command that is running and refuses those still waiting;
    /// see [`crate::interrupt`]. While an operation holds the device,
    /// every other command is refused, and an abort ends the operation.
    /// Guiding a mount refuses only guide pulses, and whatever may move the
    /// mount ends it.
    pub async fn command(&self, command: DeviceCommand) -> Result<(), DeviceError> {
        self.command_if(command, None).await.map(drop)
    }

    /// How many times someone has aborted the device, for
    /// [`DeviceHandle::command_unless_stopped`].
    pub fn stops(&self) -> u64 {
        *self.stops.borrow()
    }

    /// How many times a person has aborted the device.
    pub fn stops_by_people(&self) -> u64 {
        // both change under it
        let _held = self.held();
        self.stops() - self.halts.load(Ordering::SeqCst)
    }

    /// Aborts the device for the rig's safety. It does all that an abort
    /// does, but is not taken for a person's.
    pub async fn halt(&self) -> Result<(), DeviceError> {
        let sent = {
            let held = self.held();
            self.halts.fetch_add(1, Ordering::SeqCst);
            self.admit(&held, &DeviceCommand::Abort {}, None)?;
            self.send(DeviceCommand::Abort {}, Output::default())?
        };
        self.answer(sent).await.map(drop)
    }

    /// Waits until someone aborts the device, since
    /// [`DeviceHandle::stops`] was `stops`.
    pub async fn stopped(&self, stops: u64) {
        let mut changes = self.stops.subscribe();
        // the sender is `self`, so the wait cannot fail
        let _ = changes.wait_for(|now| *now != stops).await;
    }

    /// Waits until no operation has the device to itself and it runs no
    /// command, as far as [`DeviceHandle::idle`] waits.
    pub async fn free(&self) {
        self.free_except(None).await;
    }

    /// Wait for idle. Allow a specified read-only hold on a device in
    /// the light path. This never permits sending commands under that hold.
    pub async fn free_except(&self, allowed: Option<&str>) {
        let mut changes = self.snapshot.clone();
        // the owner's end leaves nothing to wait for
        let _ = changes
            .wait_for(|s| s.held_by.is_none() || s.held_by.as_deref() == allowed)
            .await;
        self.idle().await;
    }

    /// Runs a command that had to wait for something first, unless someone
    /// has aborted the device meanwhile, since [`DeviceHandle::stops`] was
    /// `stops`. An abort refuses the commands waiting in the queue; this
    /// has it refuse one that was still on its way there.
    pub async fn command_unless_stopped(
        &self,
        command: DeviceCommand,
        stops: u64,
    ) -> Result<(), DeviceError> {
        self.command_if(command, Some(stops)).await.map(drop)
    }

    /// Return the exact frame produced by this command, even if the
    /// camera has already started another one when the caller wakes up.
    pub async fn command_with_frame(
        &self,
        command: DeviceCommand,
        stops: u64,
    ) -> Result<Option<FrameSummary>, DeviceError> {
        self.command_if(command, Some(stops)).await
    }

    /// Solves of saved frames on this camera, keyed by journal ID.
    pub fn saved_solves(&self) -> broadcast::Receiver<(u64, FrameSolve)> {
        self.board.solves.subscribe()
    }

    pub fn busy(&self) -> bool {
        *self.pending.borrow() != 0 || self.snapshot.borrow().running.is_some()
    }

    /// Waits until the device runs no command, or until the one it runs
    /// has had its time.
    pub async fn idle(&self) {
        let mut pending = self.pending.subscribe();
        let most = self
            .snapshot
            .borrow()
            .running
            .as_ref()
            .map_or(self.config.command_deadline, |command| {
                self.deadline(command)
            });
        let _ = tokio::time::timeout(most, pending.wait_for(|count| *count == 0)).await;
    }

    async fn command_if(
        &self,
        command: DeviceCommand,
        stops: Option<u64>,
    ) -> Result<Option<FrameSummary>, DeviceError> {
        self.command_with_metadata(command, stops, None).await
    }

    pub async fn command_with_metadata(
        &self,
        command: DeviceCommand,
        stops: Option<u64>,
        metadata: Option<Metadata>,
    ) -> Result<Option<FrameSummary>, DeviceError> {
        let sent = {
            let _access = match &command {
                cmd if urgent(self.info.class, cmd) => None,
                other => Some(self.access(matches!(other, DeviceCommand::Expose { .. }))?),
            };
            let held = self.held();
            self.admit(&held, &command, stops)?;
            self.send(
                command,
                Output {
                    metadata: metadata.map(Box::new),
                    ..Default::default()
                },
            )?
        };
        self.answer(sent).await
    }

    /// Whether a command may be sent, whoever has the device. An abort, or
    /// one that moves a guided mount, ends what is under way.
    fn admit(
        &self,
        held: &Holds,
        command: &DeviceCommand,
        stops: Option<u64>,
    ) -> Result<(), DeviceError> {
        if urgent(self.info.class, command) {
            // An emergency command advances the counter. It must neither
            // cancel itself nor wait behind another operator's stop.
            self.stops.send_modify(|stops| *stops += 1);
        } else if stops.is_some_and(|stops| stops != self.stops()) {
            return Err(DeviceError::Aborted(format!(
                "{} was stopped before the command was sent to it",
                self.info.name
            )));
        }
        if let Some(hold) = &held.whole {
            if !urgent(self.info.class, command) {
                return Err(DeviceError::Rejected(format!(
                    "{} is using {}. Wait for it, or stop it first",
                    hold.by, self.info.name
                )));
            }
            hold.end.stop();
        }
        // before the guiding is ended for nothing
        self.may(command)?;
        if let Some(guiding) = &held.pulses {
            match command {
                DeviceCommand::PulseGuide { .. } => {
                    return Err(DeviceError::Rejected(format!(
                        "{} is using {}. Stop it first",
                        guiding.by, self.info.name
                    )));
                }
                DeviceCommand::Abort {} => guiding.end.stop(),
                // neither moves it
                DeviceCommand::ConfirmPosition {} | DeviceCommand::Tracking { enabled: true } => {}
                _ => guiding.end.cancel(),
            }
        }
        Ok(())
    }

    /// Check a proposed command without reserving a device or moving it.
    pub fn may(&self, command: &DeviceCommand) -> Result<(), DeviceError> {
        self.board.position_allowed(command)?;
        self.board
            .shared
            .panel_check(&self.id, self.info.class, command, None)?;
        match self.board.shared.guard.get() {
            Some(guard) => {
                let may = guard.may(&self.id, self.info.class, command);
                may.map_err(DeviceError::Rejected)
            }
            None => Ok(()),
        }
    }

    /// Repeated on the owner thread immediately before a temperature move.
    pub fn may_adjust_focus(&self) -> Result<(), DeviceError> {
        if let Some(guard) = self.board.shared.guard.get() {
            guard.may_adjust_focus().map_err(DeviceError::Rejected)?;
        }
        Ok(())
    }

    /// Runs a command for the operation that holds the device. A frame it
    /// saves goes in `folder`, if there is one.
    pub(crate) async fn run(
        &self,
        command: DeviceCommand,
        folder: Option<String>,
    ) -> Result<(), DeviceError> {
        self.run_held(command, folder, FocusMove::Normal).await
    }

    pub(crate) async fn run_held(
        &self,
        command: DeviceCommand,
        folder: Option<String>,
        focus: FocusMove,
    ) -> Result<(), DeviceError> {
        let sent = self.send(
            command,
            Output {
                focus: match focus {
                    FocusMove::Normal => None,
                    other => Some(Box::new(other)),
                },
                folder,
                ..Default::default()
            },
        )?;
        self.answer(sent).await.map(drop)
    }

    pub(crate) async fn recorded_pulse(&self, command: DeviceCommand) -> Result<(), DeviceError> {
        let sent = self.send(
            command,
            Output {
                recorded_pulse: true,
                ..Default::default()
            },
        )?;
        self.answer(sent).await.map(drop)
    }

    fn deadline(&self, command: &DeviceCommand) -> Duration {
        let mut deadline = self.config.command_deadline + command.duration();
        if matches!(
            self.info.class,
            DeviceClass::Rotator | DeviceClass::CoverCalibrator
        ) && urgent(self.info.class, command)
        {
            return deadline.min(Duration::from_secs(8));
        }
        if matches!(command, DeviceCommand::FindHome {}) {
            deadline += home::LIMIT;
        }
        if matches!(
            command,
            DeviceCommand::Expose { save: true, .. } | DeviceCommand::RetrySave { .. }
        ) && let Some(images) = &self.board.shared.images
        {
            deadline += images.write_deadline() * 2;
        }
        deadline
    }

    fn send(&self, command: DeviceCommand, mut output: Output) -> Result<Sent, DeviceError> {
        if !command.routine() || output.recorded_pulse {
            output.actor = Some(Box::new(crate::operator::current()));
        }
        if matches!(command, DeviceCommand::Power { .. }) && output.power.is_none() {
            return Err(DeviceError::Rejected("Use Power in the rig console".into()));
        }
        self.may(&command)?;
        let moves = command.moves()
            || output.recorded_pulse
            || (self.board.bridge.is_some()
                && matches!(
                    command,
                    DeviceCommand::PulseGuide { .. }
                        | DeviceCommand::Tracking { .. }
                        | DeviceCommand::Abort {}
                ));
        // an exposure's own length comes on top of the device's deadline
        let deadline = self.deadline(&command);
        if matches!(command, DeviceCommand::Expose { .. }) {
            let end = Instant::now()
                .checked_add(deadline)
                .ok_or_else(|| DeviceError::Rejected("Exposure duration out of range".into()))?;
            output.exposure = Some((end, self.config.command_deadline + command.duration()));
        }
        // Guard even sends that bypass ordinary admission (guide pulses,
        // operations). Keep the lease in the queued message if HTTP drops.
        let _posting = self.homing.serialize();
        let home = self.homing.enter(self, &command)?;
        if home.is_some() {
            output
                .home_by
                .get_or_insert_with(|| Instant::now() + home::LIMIT);
        }
        output.panel = self
            .board
            .shared
            .access_panel(&self.id, self.info.class, &command)?;
        let (reply, answer) = oneshot::channel();
        if urgent(self.info.class, &command) {
            self.interrupt.raise();
        }
        let pending = (!command.routine() || output.recorded_pulse).then(|| {
            self.pending.send_modify(|n| *n += 1);
            Pending {
                count: self.pending.clone(),
                home,
            }
        });
        self.messages
            .send(Message::Run {
                pending,
                command,
                output: Box::new(output),
                reply,
            })
            .map_err(|_| DeviceError::Lost("The device's owner has stopped".into()))?;
        Ok(Sent {
            answer,
            deadline,
            moves,
        })
    }

    async fn answer(&self, sent: Sent) -> Result<Option<FrameSummary>, DeviceError> {
        let Sent {
            answer,
            deadline,
            moves,
        } = sent;
        match tokio::time::timeout(deadline, answer).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => Err(DeviceError::Lost(
                "The device's owner stopped during the command".into(),
            )),
            Err(_) => {
                let waited = deadline.as_secs_f64();
                if moves {
                    self.board.uncertain_motion();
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

/// A command that is on its way.
struct Sent {
    answer: oneshot::Receiver<Result<Option<FrameSummary>, DeviceError>>,
    deadline: Duration,
    moves: bool,
}

fn summarize(
    id: &DeviceId,
    info: &DriverInfo,
    s: &Snapshot,
    looks_through: Vec<DeviceId>,
) -> DeviceSummary {
    DeviceSummary {
        network: s.network,
        id: id.clone(),
        class: info.class,
        name: info.name.clone(),
        backend: info.backend,
        connection: s.connection.clone(),
        running: s.running.clone(),
        running_since_ms: s.running_since_ms,
        home: s.home.clone(),
        position_check: s.position_check,
        held_by: s.held_by.clone(),
        reservation: s.reservation.clone(),
        state: s.state.clone(),
        age_ms: s
            .read_at
            .map(|t| u64::try_from(t.elapsed().as_millis()).unwrap_or(u64::MAX)),
        looks_through,
    }
}

/// The journal's form of a command's result.
pub fn outcome(result: &Result<(), DeviceError>) -> Outcome {
    match result {
        Ok(()) => Outcome::Done,
        Err(DeviceError::Rejected(reason) | DeviceError::FocusHold(reason)) => Outcome::Rejected {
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
        Err(DeviceError::Uncertain(reason) | DeviceError::Storage(reason)) => Outcome::Uncertain {
            reason: reason.clone(),
        },
    }
}

/// Where a device's snapshot is published, by its owner and, for a camera,
/// by its desk. The lock is held from reading a snapshot to sending its
/// event, so neither of them puts back what the other has replaced.
struct Board {
    bridge: Option<bridge::Watch>,
    id: DeviceId,
    info: DriverInfo,
    snapshot: watch::Sender<Snapshot>,
    shared: Arc<Shared>,
    findings: Mutex<Findings>,
    analyses: broadcast::Sender<FrameAnalysis>,
    solves: broadcast::Sender<(u64, FrameSolve)>,
}

/// The last of each thing a camera's desk found.
#[derive(Default)]
struct Findings {
    analysis: Option<FrameAnalysis>,
    solve: Option<FrameSolve>,
}

impl Findings {
    fn fill(&self, camera: &mut CameraState) {
        camera.last_analysis = self.analysis.clone();
        camera.last_solve = self.solve.clone();
    }
}

impl Board {
    fn lock(&self) -> MutexGuard<'_, Findings> {
        self.findings.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Sends the snapshot as an event.
    fn send(&self) {
        let now = self.snapshot.borrow().clone();
        let path = self.shared.looks_through(&self.id);
        self.shared.bus.publish(EventKind::Device {
            device: Box::new(summarize(&self.id, &self.info, &now, path)),
        });
    }

    /// Publishes which operation has the device to itself.
    fn held(&self, by: Option<String>) {
        let _lock = self.lock();
        self.snapshot.send_modify(|s| s.held_by = by);
        self.send();
    }

    /// Publishes what the desk found, whatever the owner is doing.
    fn found(&self, issued: Option<u64>, finding: Finding) {
        if let Some(issued) = issued {
            let result = match &finding {
                Finding::Analysis(a) => self.shared.journal.save_findings(issued, Some(a), None),
                Finding::Solve(s) => self.shared.journal.save_findings(issued, None, Some(s)),
            };
            if let Err(error) = result {
                tracing::error!(%error, issued, "saving frame measurements");
            }
        }
        let mut findings = self.lock();
        match finding {
            Finding::Analysis(analysis) => {
                if let FrameAnalysis::Failed { sequence, reason } = &analysis {
                    tracing::warn!(device = %self.id, sequence, reason, "frame not measured");
                }
                // nobody may be waiting for it
                let _ = self.analyses.send(analysis.clone());
                findings.analysis = Some(analysis);
            }
            Finding::Solve(solve) => {
                if let FrameSolve::Failed { sequence, reason } = &solve {
                    tracing::info!(device = %self.id, sequence, reason, "frame not solved");
                }
                if let Some(issued) = issued {
                    let _ = self.solves.send((issued, solve.clone()));
                }
                findings.solve = Some(solve);
            }
        }
        self.snapshot.send_modify(|s| {
            if let Some(DeviceState::Camera(camera)) = &mut s.state {
                findings.fill(camera);
            }
        });
        self.send();
    }
}

struct Owner {
    id: DeviceId,
    info: DriverInfo,
    driver: Box<dyn Driver>,
    board: Arc<Board>,
    frame: watch::Sender<Option<Frame>>,
    interrupt: Interrupt,
    shared: Arc<Shared>,
    blocked: bool,
    home: Option<capture_types::HomeCheck>,
    /// Enriched summary kept alongside the driver's newest frame.
    saved: Option<FrameSummary>,
    /// Unchanged exposure and light path. Pixels are shared with the camera.
    retry: Option<(u64, Job)>,
    late: Option<mpsc::Receiver<Result<FrameSummary, DeviceError>>>,
    /// A camera's desk, where its frames are measured.
    desk: Option<Desk>,
    /// A frame to leave there once it has been published.
    unmeasured: Option<Job>,
}

fn spawn(
    id: DeviceId,
    network: Option<capture_types::NetworkLink>,
    driver: Box<dyn Driver>,
    config: OwnerConfig,
    shared: Arc<Shared>,
    analysts: &Analysts,
) -> std::io::Result<(DeviceHandle, JoinHandle<()>)> {
    let info = driver.info();
    let (messages, inbox) = mpsc::channel();
    let home = if info.class == DeviceClass::Mount {
        shared
            .journal
            .home_check(&id, shared.mount_profile())
            .map_err(std::io::Error::other)?
    } else {
        None
    };
    let bridge = bridge::Watch::open(&shared, &id, &info).map_err(std::io::Error::other)?;
    let (publish, snapshot) = watch::channel(Snapshot {
        position_check: None,
        home: home.clone(),
        network,
        connection: Connection::Connecting,
        running: None,
        running_since_ms: None,
        state: None,
        read_at: None,
        motion_blocked: false,
        held_by: None,
        reservation: None,
    });
    let board = Arc::new(Board {
        bridge,
        id: id.clone(),
        info: info.clone(),
        snapshot: publish,
        shared: shared.clone(),
        findings: Mutex::default(),
        analyses: broadcast::channel(RESULTS).0,
        solves: broadcast::channel(RESULTS).0,
    });
    let desk = match info.class {
        DeviceClass::Camera => {
            let board = board.clone();
            Some(Desk::open(
                format!("analysis {id}"),
                analysts(),
                move |issued, f| {
                    board.found(issued, f);
                },
            )?)
        }
        _ => None,
    };
    let (frame_sender, frame) = watch::channel(None);
    let interrupt = Interrupt::default();
    let owner = Owner {
        id: id.clone(),
        info: info.clone(),
        driver,
        board: board.clone(),
        frame: frame_sender,
        interrupt: interrupt.clone(),
        shared,
        blocked: false,
        home,
        saved: None,
        retry: None,
        late: None,
        desk,
        unmeasured: None,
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
            pending: watch::Sender::new(0),
            homing: home::Gate::default(),
            snapshot,
            frame,
            interrupt,
            board,
            held: Mutex::default(),
            stops: watch::Sender::new(0),
            halts: AtomicU64::new(0),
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
                Ok(Message::Run {
                    pending,
                    command,
                    mut output,
                    reply,
                }) => {
                    if urgent(self.info.class, &command) {
                        self.interrupt.lower();
                    }
                    // This is the last serialized boundary before the
                    // shutter. An older run task may have already sent
                    // the same position when it was cancelled.
                    if let Some(position) = output.metadata.as_ref().and_then(|m| m.run_frame) {
                        match self.shared.journal.run_receipt(&self.id, position) {
                            Ok(Some(frame)) => {
                                drop(pending);
                                let _ = reply.send(Ok(Some(frame)));
                                continue;
                            }
                            Err(e) => {
                                drop(pending);
                                let _ = reply.send(Err(DeviceError::Storage(e.to_string())));
                                continue;
                            }
                            Ok(None) => {}
                        }
                    }
                    let path = (output.panel.take(), output.power.take());
                    let result = self.execute(command, *output).map(|()| {
                        self.unmeasured
                            .as_ref()
                            .map(|job| job.frame.summary.clone())
                    });
                    // read back first, so the caller sees the state the
                    // command left
                    self.refresh();
                    drop(path);
                    drop(pending);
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
        self.board.release_position();
    }

    /// Journals the intent, runs the command, journals the outcome.
    fn execute(&mut self, command: DeviceCommand, mut output: Output) -> Result<(), DeviceError> {
        // A queue wait can be longer than the time to a limit. Commands
        // must still be allowed immediately before the driver runs them.
        let survey = matches!(output.focus.as_deref(), Some(FocusMove::Survey));
        let sky_flat = output
            .metadata
            .as_ref()
            .and_then(|m| m.flat.as_ref())
            .is_some_and(|gate| gate.config.source == capture_types::FlatSource::Twilight);
        let allowed = || match self.shared.guard.get() {
            Some(guard) if sky_flat => {
                if let DeviceCommand::Expose { seconds, .. } = command {
                    guard
                        .may(&self.id, self.info.class, &DeviceCommand::look(seconds))
                        .map_err(DeviceError::Rejected)?;
                }
                guard
                    .may(&self.id, self.info.class, &command)
                    .map_err(DeviceError::Rejected)
            }
            Some(guard) => guard
                .may(&self.id, self.info.class, &command)
                .map_err(DeviceError::Rejected),
            None => Ok(()),
        };
        if self.info.class == DeviceClass::Mount {
            self.board.position_allowed(&command)?;
            home::allowed(self.home.as_ref(), &command)?;
        }
        if command.routine() && !output.recorded_pulse {
            let result = self
                .interrupt
                .check()
                .and_then(|()| allowed())
                .and_then(|()| {
                    self.shared
                        .panel_check(&self.id, self.info.class, &command, None)
                        .map(drop)
                });
            let result = result.and_then(|()| self.guide(&command));
            if matches!(
                result,
                Err(DeviceError::Uncertain(_) | DeviceError::Lost(_))
            ) {
                self.board.uncertain_motion();
            }
            // An abort is how guiding ends.
            if let Err(e) = &result
                && !matches!(e, DeviceError::Aborted(_))
            {
                tracing::warn!(device = %self.id, ?command, error = %e, "guiding");
            }
            return result;
        }
        let issued = match self.shared.record(
            Some(&self.id),
            JournalRecord::CommandIssued {
                command: command.clone(),
                actor: output.actor.as_deref().cloned(),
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
        let mut began = Instant::now();
        let mut driver = None;
        let result = if self.blocked && command.moves() {
            Err(DeviceError::Rejected(
                "An earlier motion command's outcome is uncertain; motion waits until the \
                 device's state has been read back"
                    .into(),
            ))
        } else {
            // an abort always goes through, even with another behind it
            let go = match command {
                _ if urgent(self.info.class, &command) => Ok(()),
                _ => self.interrupt.check(),
            };
            go.and_then(|()| allowed()).and_then(|()| {
                let source = output
                    .metadata
                    .as_ref()
                    .and_then(|m| m.flat.as_ref())
                    .map(|g| g.config.source);
                self.shared
                    .panel_check(&self.id, self.info.class, &command, source)?;
                if let Some(FocusMove::Thermal(before)) = output.focus.as_deref() {
                    // The driver may have started compensating or an operator
                    // may have moved the motor since the last polled sample.
                    let unchanged = matches!(self.driver.state()?, DeviceState::Focuser(now)
                        if !now.moving && now.position == before.position
                            && now.max_position == before.max_position
                            && now.temperature_compensation != Some(true)
                            && now.temperature_compensation == before.temperature_compensation
                            && now.temperature_c.zip(before.temperature_c)
                            .is_some_and(|(a,b)| (a-b).abs() <= 0.05));
                    if !unchanged {
                        return Err(DeviceError::Rejected("Focuser changed".into()));
                    }
                    if let Some(guard) = self.shared.guard.get() {
                        guard.may_adjust_focus().map_err(DeviceError::Rejected)?;
                    }
                    self.interrupt.check()?;
                }
                if output.recorded_pulse {
                    return self.guide(&command);
                }
                if matches!(command, DeviceCommand::Rotate { .. })
                    && self.info.class == DeviceClass::Rotator
                {
                    // Invalidate before dispatch, including a move with no reply.
                    self.shared
                        .record(Some(&self.id), JournalRecord::CameraTurned { by: None })
                        .map_err(|e| DeviceError::Storage(format!("Save rotation: {e}")))?;
                }
                if let DeviceCommand::RetrySave { issued: original } = command {
                    self.announce(&command);
                    return self.retry_save(original);
                }
                let save = match &command {
                    // a camera alone can expose, and any other driver says so
                    DeviceCommand::Expose { save, .. }
                        if self.info.class == DeviceClass::Camera =>
                    {
                        *save
                    }
                    _ => {
                        self.announce(&command);
                        began = Instant::now();
                        if matches!(command, DeviceCommand::ConfirmPosition {})
                            && self.board.bridge.is_some()
                        {
                            return self.confirm_bridge();
                        }
                        if let Some(by) = output.home_by {
                            return self.find_home(issued, by);
                        }
                        if self.info.class == DeviceClass::Mount
                            && matches!(
                                command,
                                DeviceCommand::SetHome {} | DeviceCommand::ConfirmPosition {}
                            )
                            && self.home.is_some()
                        {
                            return self.verify_position(&command);
                        }
                        if survey && let DeviceCommand::MoveFocuser { position } = &command {
                            return self.driver.survey_move(*position, &self.interrupt);
                        }
                        if matches!(command, DeviceCommand::Power { .. }) {
                            let stop = self.shared.power_interrupt(&self.interrupt)?;
                            stop.check()?;
                            return self.driver.command(&command, &stop);
                        }
                        return self.driver.command(&command, &self.interrupt);
                    }
                };
                let images = self.shared.images.clone().filter(|_| save);
                match &images {
                    Some(images) => self.storage_ready(images.clone())?,
                    None if save => {
                        return Err(DeviceError::Rejected(
                            "This rig has no folder to save images in".into(),
                        ));
                    }
                    None => {}
                }
                let motion = self.shared.motion(&self.id);
                let before = self.shared.light_path(&self.id);
                if let Some(target) = output.metadata.as_ref().and_then(|m| m.moving.as_ref())
                    && let DeviceCommand::Expose { seconds, .. } = &command
                {
                    let mount = before
                        .iter()
                        .find_map(|device| match device.state.as_ref()? {
                            DeviceState::Mount(m) => Some(m),
                            _ => None,
                        });
                    target
                        .check(mount, crate::frame::now_ms(), *seconds)
                        .map_err(DeviceError::Rejected)?;
                }
                if matches!(
                    command,
                    DeviceCommand::Expose {
                        save: true,
                        image_type: capture_types::ImageType::Light,
                        ..
                    }
                ) && let Some(mount) = before
                    .iter()
                    .find(|device| device.class == DeviceClass::Mount)
                {
                    output.guiding = Some(self.shared.views().guides.open(mount.id.clone()));
                }
                let interrupt = output
                    .metadata
                    .as_ref()
                    .and_then(|m| m.cancel_light.as_ref())
                    .map_or_else(
                        || self.interrupt.clone(),
                        |cancel| self.interrupt.including(cancel),
                    );
                // A queue delay or a slow disk must not let a camera
                // outlive its caller. Keep file publication on its own clock.
                let (by, budget) = output.exposure.expect("exposure has a deadline");
                let end = Instant::now().checked_add(budget).unwrap_or(by).min(by);
                let interrupt = interrupt.until(end);
                interrupt.check()?;
                let panel = self
                    .shared
                    .panel_check(&self.id, self.info.class, &command, source)?;
                if matches!(
                    command,
                    DeviceCommand::Expose {
                        image_type: capture_types::ImageType::Flat,
                        ..
                    }
                ) {
                    output.panel_brightness = panel.and_then(|(_, state)| state.brightness);
                    if let Some(level) = output
                        .metadata
                        .as_ref()
                        .and_then(|m| m.flat.as_ref())
                        .and_then(|g| g.config.brightness)
                        && output.panel_brightness != Some(level)
                    {
                        return Err(DeviceError::Rejected("Check panel brightness".into()));
                    }
                }
                self.announce(&command);
                began = Instant::now();
                let outcome = self.driver.command(&command, &interrupt);
                driver = Some(began.elapsed());
                if interrupt.expired() {
                    return Err(DeviceError::Failed("Exposure timed out".into()));
                }
                outcome?;
                if panel
                    != self
                        .shared
                        .panel_check(&self.id, self.info.class, &command, source)?
                {
                    return Err(DeviceError::Failed("Panel changed during exposure".into()));
                }
                let object = match &command {
                    DeviceCommand::Expose { object, .. } => object.clone(),
                    _ => None,
                };
                self.keep(images, issued, before, output, object, motion)
            })
        };
        if matches!(
            result,
            Err(DeviceError::Uncertain(_) | DeviceError::Lost(_))
        ) {
            self.board.uncertain_motion();
        }
        if (command.moves() || matches!(command, DeviceCommand::PulseGuide { .. }))
            && matches!(result, Err(DeviceError::Uncertain(_)))
        {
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
                measurements: result
                    .as_ref()
                    .ok()
                    .and_then(|_| self.measurements(&command, began, driver, survey)),
            },
        ) {
            tracing::error!(device = %self.id, error = %e, "journal");
        }
        result
    }

    /// Runs one of guiding's commands: a pulse, or a frame that is neither
    /// saved nor measured.
    fn guide(&mut self, command: &DeviceCommand) -> Result<(), DeviceError> {
        let refused = match command {
            DeviceCommand::PulseGuide { milliseconds, .. } => self.no_pulse(*milliseconds),
            DeviceCommand::Expose { save: true, .. } => Some("Guide frames are not saved".into()),
            _ => None,
        };
        if let Some(why) = refused {
            return Err(DeviceError::Rejected(why));
        }
        self.announce(command);
        self.driver.command(command, &self.interrupt)
    }

    /// Why a pulse may not be sent, from the state last read.
    fn no_pulse(&self, milliseconds: u32) -> Option<String> {
        if !(1..=LONGEST_PULSE_MS).contains(&milliseconds) {
            return Some(format!("A guide pulse takes 1 to {LONGEST_PULSE_MS} ms"));
        }
        let now = self.board.snapshot.borrow();
        // other devices refuse it themselves
        let Some(DeviceState::Mount(mount)) = &now.state else {
            return None;
        };
        let why = if self.blocked || now.connection != Connection::Connected {
            "The mount has not been heard from since something went wrong"
        } else if mount.slewing {
            "The mount is slewing"
        } else if mount.parked {
            "The mount is parked"
        } else if !mount.tracking {
            "The mount does not track"
        } else if mount.position_state == PositionState::Unknown {
            "The mount does not know where it points"
        } else {
            return None;
        };
        Some(why.into())
    }

    /// Saves the frame just taken, if it is to be saved, and puts it by to
    /// be measured. A frame that could not be saved can still be seen.
    fn keep(
        &mut self,
        images: Option<Arc<dyn Images>>,
        issued: u64,
        before: Vec<DeviceSummary>,
        output: Output,
        object: Option<String>,
        motion: u64,
    ) -> Result<(), DeviceError> {
        let frame = self
            .driver
            .frame()
            .ok_or_else(|| DeviceError::Failed("The camera gave no frame".into()))?;
        let mut job = Job {
            camera: self.id.clone(),
            after: self.shared.light_path(&self.id),
            before,
            frame,
            folder: output.folder,
            object,
        };
        self.retry = None;
        job.frame.summary.panel_brightness = output.panel_brightness;
        let gate = output.metadata.as_ref().and_then(|m| m.flat.clone());
        if let Some(metadata) = output.metadata {
            job.frame.summary.run_frame = metadata.run_frame;
            job.frame.summary.guide_lost = metadata
                .guide_lost
                .is_some_and(|flag| flag.load(Ordering::Acquire));
            job.frame.metadata.target = match metadata.moving {
                Some(target) => {
                    let midpoint =
                        job.frame.summary.started_at_ms.saturating_add(
                            (job.frame.summary.exposure_seconds * 500.).round() as u64,
                        );
                    let position = target.at(midpoint);
                    if position.is_none() {
                        tracing::warn!(issued, "Camera timestamp outside target coverage");
                    }
                    position
                }
                None => metadata.target,
            };
            job.frame.metadata.sky_angles = metadata.sky_angles;
            job.frame.metadata.plan_capture_id = metadata.plan_capture_id;
            job.frame.summary.plan_series = metadata.plan_series;
            job.frame.metadata.site = metadata.site.or(job.frame.metadata.site);
        }
        if let Some((camera, optics)) = self.shared.optics.get()
            && *camera == self.id
        {
            job.frame.metadata.optics.clone_from(optics);
        }
        job.frame.metadata.site = self.shared.site.get().copied().or(job.frame.metadata.site);
        job.frame
            .summary
            .plan_capture_id
            .clone_from(&job.frame.metadata.plan_capture_id);
        job.frame.summary.guide_rms_arcsec = output
            .guiding
            .and_then(|window| window.rms(&job.frame.summary));
        job.frame.summary.object.clone_from(&job.object);
        let filter = |path: &[DeviceSummary]| {
            path.iter().find_map(|device| {
                if device.connection == Connection::Connected
                    && device.running.is_none()
                    && let Some(DeviceState::FilterWheel(wheel)) = &device.state
                    && !wheel.moving
                {
                    return wheel.slots.get(wheel.current? as usize).cloned();
                }
                None
            })
        };
        let before = filter(&job.before);
        if before == filter(&job.after) {
            job.frame.summary.filter = before;
        }
        let moving = |d: &DeviceSummary| {
            d.class == DeviceClass::Mount
                && (d.running.as_ref().is_some_and(DeviceCommand::moves)
                    || matches!(&d.state, Some(DeviceState::Mount(m)) if m.slewing))
        };
        job.frame.summary.mount_moved = motion != self.shared.motion(&self.id)
            || job.before.iter().chain(&job.after).any(moving);
        let save = match gate {
            Some(gate) => gate.inspect(&mut job.frame, &job.before, &job.after)?,
            None => true,
        };
        let saved = images
            .filter(|_| save)
            .map(|images| self.save(images, &mut job, issued))
            .transpose();
        self.saved = Some(job.frame.summary.clone());
        if saved.is_err() {
            self.retain_failed_save(issued, &job);
        }
        self.unmeasured = Some(job);
        saved.map(drop)
    }

    fn enrich(&self, frame: &mut FrameSummary) {
        if let Some(kept) = &self.saved
            && kept.sequence == frame.sequence
            && kept.started_at_ms == frame.started_at_ms
        {
            frame.clone_from(kept);
        }
    }

    /// Publishes that a command is running. An abort is over at once, and a
    /// guide pulse would only make whoever watches the mount flicker.
    fn announce(&self, command: &DeviceCommand) {
        if matches!(
            command,
            DeviceCommand::Abort {} | DeviceCommand::PulseGuide { .. }
        ) {
            return;
        }
        if self.info.class == DeviceClass::Mount
            && (command.moves() || matches!(command, DeviceCommand::Tracking { .. }))
        {
            *self
                .shared
                .views()
                .mount_moves
                .entry(self.id.clone())
                .or_default() += 1;
        }
        let _lock = self.board.lock();
        self.board.snapshot.send_modify(|s| {
            s.running = Some(command.clone());
            s.running_since_ms = Some(crate::frame::now_ms());
        });
        self.board.send();
    }

    /// Reads the state, publishes it, and journals a connection change.
    fn refresh(&mut self) {
        self.refresh_state(false);
    }

    fn refresh_state(&mut self, finding_home: bool) {
        self.check_late_save();
        let mut read = self.driver.state();
        if !finding_home
            && self.board.bridge.is_some()
            && self.board.position_check().is_none()
            && self.home.as_ref().is_some_and(|h| !h.verified())
        {
            self.board.uncertain_motion();
        }
        self.board.observe_position(&mut read);
        let board = self.board.clone();
        let findings = board.lock();
        if let Ok(DeviceState::Camera(camera)) = &mut read {
            findings.fill(camera);
            if let Some(frame) = &mut camera.last_frame {
                self.enrich(frame);
            }
        }
        // kept before the state that names it is published
        if let Some(mut frame) = self.driver.frame() {
            self.enrich(&mut frame.summary);
            self.frame.send_if_modified(|kept| {
                let newer = kept.as_ref().is_none_or(|k| k.summary != frame.summary);
                if newer {
                    *kept = Some(frame);
                }
                newer
            });
        }
        let before = board.snapshot.borrow().clone();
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
        after.home.clone_from(&self.home);
        after.position_check = board.position_check();
        after.motion_blocked = self.blocked
            || after.position_check.is_some()
            || self.home.as_ref().is_some_and(|h| !h.verified());
        if !finding_home {
            after.running = None;
            after.running_since_ms = None;
        }
        let changed = after.position_check != before.position_check
            || after.home != before.home
            || after.connection != before.connection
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
        if let Some(position_state) = trust_changed(before.state.as_ref(), after.state.as_ref())
            && let Err(e) = self.shared.record(
                Some(&self.id),
                JournalRecord::PositionStateChanged { position_state },
            )
        {
            tracing::error!(device = %self.id, error = %e, "journal");
        }
        board.snapshot.send_replace(after);
        if changed {
            board.send();
        }
        drop(findings);
        // after the state that names it, so no analysis comes before its
        // frame
        if let (Some(job), Some(desk)) = (self.unmeasured.take(), &self.desk) {
            desk.put(job);
        }
    }
}

/// Every device of the rig, with its journal and event bus.
pub struct Rig {
    devices: Vec<DeviceHandle>,
    camera_profiles: HashMap<DeviceId, Vec<u8>>,
    focus_profile: Option<Vec<u8>>,
    threads: Mutex<Vec<JoinHandle<()>>>,
    started: Instant,
    shared: Arc<Shared>,
    analysts: Analysts,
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
            camera_profiles: HashMap::new(),
            focus_profile: None,
            threads: Mutex::new(Vec::new()),
            started: Instant::now(),
            analysts: Arc::new(|| Box::new(InProcess)),
            shared: Arc::new(Shared {
                site: OnceLock::new(),
                optics: OnceLock::new(),
                journal,
                bus: EventBus::new(),
                images,
                views: Mutex::default(),
                admissions: Mutex::default(),
                setup_seq: OnceLock::new(),
                mount_profile: OnceLock::new(),
                guard: OnceLock::new(),
                panel: OnceLock::new(),
            }),
        }
    }

    /// Set once at setup. A new setup builds a new rig.
    pub fn set_site(&self, latitude: f64, longitude: f64) {
        if (-90.0..=90.0).contains(&latitude) && (-180.0..=180.0).contains(&longitude) {
            let _ = self.shared.site.set((latitude, longitude));
        }
    }

    /// The local selection (serial number, driver endpoint, etc.). Never
    /// include this in the API, journal, FITS headers or calibration index.
    pub fn set_camera_profile(&mut self, id: DeviceId, profile: Vec<u8>) {
        self.camera_profiles.insert(id, profile);
    }

    /// Identify this setup, including its optical layout and motor settings.
    pub fn set_focus_profile(&mut self, profile: Vec<u8>) {
        self.focus_profile = Some(profile);
    }

    pub fn focus_profile(&self) -> Option<&[u8]> {
        self.focus_profile.as_deref()
    }

    pub fn camera_profile(&self, id: &DeviceId) -> Option<&[u8]> {
        self.camera_profiles.get(id).map(Vec::as_slice)
    }

    /// The main telescope never supplies metadata to the guide camera.
    pub fn set_optics(&self, camera: DeviceId, optics: capture_types::Optics) {
        let _ = self.shared.optics.set((camera, optics));
    }

    /// The same preset used on the camera's analysis desk.
    pub fn star_profile(&self, camera: &DeviceId) -> capture_types::StarProfile {
        self.shared
            .optics
            .get()
            .filter(|(configured, _)| configured == camera)
            .and_then(|(_, optics)| optics.star_profile)
            .unwrap_or_default()
    }

    /// Geographic latitude and east longitude in degrees.
    pub fn site(&self) -> Option<(f64, f64)> {
        self.shared.site.get().copied()
    }

    /// Correlate settled guide samples with all lights on this mount.
    pub fn guide_sample(
        &self,
        mount: &DeviceId,
        step: &capture_types::GuideStep,
        scale: Option<f64>,
    ) {
        self.shared.views().guides.step(mount, step, scale);
    }

    /// Has `guard` asked about every command from now on. There is one for
    /// as long as the rig lasts, so a second one is not taken.
    pub fn set_guard(&self, guard: Arc<dyn Guard>) {
        if self.shared.guard.set(guard).is_err() {
            tracing::error!("the rig has a guard already");
        }
    }

    /// A rig whose journal lives only as long as the process, for tests
    /// and dry runs.
    pub fn in_memory() -> Result<Self, StoreError> {
        Ok(Self::new(Arc::new(Journal::in_memory()?)))
    }

    /// Has the frames of cameras added from now on measured by `analysts`,
    /// not in this process.
    pub fn set_analysts(&mut self, analysts: Analysts) {
        self.analysts = analysts;
    }

    /// Adds a device and starts its owner.
    pub fn add(
        &mut self,
        id: DeviceId,
        driver: Box<dyn Driver>,
        config: OwnerConfig,
    ) -> std::io::Result<()> {
        self.add_linked(id, driver, config, None)
    }

    /// Remember the network dependency alongside the device state. The
    /// connection address stays in the local setup.
    pub fn add_linked(
        &mut self,
        id: DeviceId,
        driver: Box<dyn Driver>,
        config: OwnerConfig,
        network: Option<capture_types::NetworkLink>,
    ) -> std::io::Result<()> {
        if self.get(&id.0).is_some() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::AlreadyExists,
                format!("Device {id} is already in the rig"),
            ));
        }
        let info = driver.info();
        if info.class == DeviceClass::CoverCalibrator && self.shared.panel.get().is_some() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::AlreadyExists,
                "One panel per rig",
            ));
        }
        let added = self
            .shared
            .record(
                Some(&id),
                JournalRecord::DeviceAdded {
                    class: info.class,
                    name: info.name.clone(),
                    backend: info.backend,
                },
            )
            .map_err(std::io::Error::other)?;
        self.shared.setup_seq.get_or_init(|| added.seq);
        let (handle, thread) = spawn(
            id,
            network,
            driver,
            config,
            self.shared.clone(),
            &self.analysts,
        )?;
        if info.class == DeviceClass::CoverCalibrator {
            self.shared
                .panel
                .get_or_init(|| panel_gate::Gate::new(handle.id.clone()));
        }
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

    /// The devices a camera looks through.
    pub fn light_path(&self, camera: &DeviceId) -> Vec<&DeviceHandle> {
        let ids = self.shared.looks_through(camera);
        ids.iter().filter_map(|id| self.get(&id.0)).collect()
    }

    /// The device of a class that a camera looks through.
    pub fn behind(&self, camera: &DeviceId, class: DeviceClass) -> Option<&DeviceHandle> {
        let path = self.light_path(camera);
        path.into_iter().find(|d| d.info().class == class)
    }

    /// Where a camera's filter is: its wheel, its slot, and whether that is
    /// in the light path now.
    pub fn filter_slot(
        &self,
        camera: &DeviceId,
        filter: &str,
    ) -> Result<(&DeviceHandle, u32, bool), DeviceError> {
        let rejected = |why: String| DeviceError::Rejected(why);
        let wheel = self
            .behind(camera, DeviceClass::FilterWheel)
            .ok_or_else(|| rejected(format!("{camera} has no filter wheel")))?;
        let Some(DeviceState::FilterWheel(state)) = wheel.snapshot().state else {
            return Err(DeviceError::Lost(
                "The filter wheel has not said which filters it has".into(),
            ));
        };
        let slot = state.slots.iter().position(|name| name == filter);
        let slot = slot.and_then(|slot| u32::try_from(slot).ok());
        let slot =
            slot.ok_or_else(|| rejected(format!("The filter wheel has no filter {filter}")))?;
        Ok((wheel, slot, state.current == Some(slot)))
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

    /// Where frames are saved, if anywhere.
    pub fn images(&self) -> Option<&Arc<dyn Images>> {
        self.shared.images.as_ref()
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

/// A mount's position state, if it is news.
fn trust_changed(
    before: Option<&DeviceState>,
    after: Option<&DeviceState>,
) -> Option<PositionState> {
    let of = |state: Option<&DeviceState>| match state {
        Some(DeviceState::Mount(m)) => Some(m.position_state),
        _ => None,
    };
    let now = of(after)?;
    match of(before) {
        Some(then) => (then != now).then_some(now),
        None => (now == PositionState::Unknown).then_some(now),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::images::Saved;
    use crate::{Claim, Ending};
    use crate::{Sensor, Shot};
    use capture_types::{Backend, FrameStats, ImageType, MountState, PlateSolution, PositionState};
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
        pulses: AtomicUsize,
        still: AtomicBool,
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
                model: None,
                ra_hours: self.0.slews.load(Ordering::SeqCst) as f64,
                dec_degrees: 0.0,
                position_state: PositionState::Assumed,
                pier_side: None,
                tracking: !self.0.still.load(Ordering::SeqCst),
                slewing: false,
                parked: false,
                at_home: false,
                homing: capture_types::Homing::Search,
                controls: None,
                can_set_home: true,
                can_guide: true,
                guide_rate: None,
                sidereal_zero_ms: None,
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
                DeviceCommand::Abort {} | DeviceCommand::ConfirmPosition {} => Ok(()),
                DeviceCommand::PulseGuide { .. } => {
                    self.0.pulses.fetch_add(1, Ordering::SeqCst);
                    Ok(())
                }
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
                JournalRecord::CommandFinished {
                    issued, outcome, ..
                } => {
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
    async fn guiding_shares_the_mount_until_something_moves_it() {
        let shared = Arc::new(Shared::default());
        let rig = Arc::new(rig(&shared, fast()));
        let (m, id) = (rig.get("m").unwrap(), DeviceId::new("m"));
        assert!(m.settled(Duration::from_secs(1)).await);
        let pulse = |milliseconds| DeviceCommand::PulseGuide {
            direction: capture_types::GuideDirection::West,
            milliseconds,
        };
        let journaled = || rig.journal().recent(None, 100).unwrap().len();
        let before = journaled();
        m.command(pulse(100)).await.expect("by hand");
        for no in [0, LONGEST_PULSE_MS + 1] {
            let refused = m.command(pulse(no)).await;
            assert!(matches!(refused, Err(DeviceError::Rejected(_))));
        }
        assert_eq!(journaled(), before, "pulses would bury the rest");

        let guide = || {
            let mut claim = Claim::take(rig.clone(), Vec::new(), "Guiding").unwrap();
            claim.guide(id.clone()).map(|()| claim)
        };
        let guiding = guide().unwrap();
        assert!(guide().is_err(), "one at a time");
        guiding.pulse(&id, pulse(100)).await.unwrap();
        let refused = m.command(pulse(100)).await;
        assert!(matches!(refused, Err(DeviceError::Rejected(_))));
        // neither the mount's state nor a harmless command shows it
        assert_eq!(m.snapshot().held_by, None);
        m.command(DeviceCommand::ConfirmPosition {}).await.unwrap();
        assert_eq!(guiding.ending(), Ending::None);

        m.command(slew()).await.expect("a slew goes first");
        assert_eq!(guiding.ending(), Ending::Cancelled);
        let late = guiding.pulse(&id, pulse(100)).await;
        assert!(matches!(late, Err(DeviceError::Aborted(_))));
        drop(guiding);

        let guiding = guide().unwrap();
        let whole = Claim::take(rig.clone(), vec![id.clone()], "Centring").unwrap();
        assert_eq!(guiding.ending(), Ending::Cancelled);
        drop(guiding);
        assert!(guide().is_err(), "it has the mount to itself");
        drop(whole);

        let guiding = guide().unwrap();
        m.command(DeviceCommand::Abort {}).await.unwrap();
        assert_eq!(guiding.ending(), Ending::Stopped);
        drop(guiding);

        shared.still.store(true, Ordering::SeqCst);
        m.command(DeviceCommand::Abort {}).await.unwrap();
        let refused = m.command(pulse(100)).await;
        assert!(
            matches!(refused, Err(DeviceError::Rejected(_))),
            "not while it stands still"
        );
        assert_eq!(shared.pulses.load(Ordering::SeqCst), 2);
        rig.shutdown(Duration::from_secs(1));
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
    async fn an_abort_refuses_a_command_that_was_still_on_its_way() {
        let shared = Arc::new(Shared::default());
        let rig = rig(&shared, fast());
        let m = rig.get("m").unwrap();
        let stops = m.stops();
        m.command_unless_stopped(slew(), stops).await.unwrap();
        tokio::join!(m.stopped(stops), async {
            m.command(DeviceCommand::Abort {}).await.unwrap();
        });
        assert!(matches!(
            m.command_unless_stopped(slew(), stops).await,
            Err(DeviceError::Aborted(_))
        ));
        assert_eq!(shared.slews.load(Ordering::SeqCst), 1);
        m.command_unless_stopped(slew(), m.stops()).await.unwrap();
        rig.shutdown(Duration::from_secs(1));
    }

    #[tokio::test]
    async fn waiting_for_a_device_ends_with_its_command() {
        let shared = Arc::new(Shared::default());
        shared.endless.store(true, Ordering::SeqCst);
        let config = OwnerConfig {
            command_deadline: Duration::from_secs(10),
            ..fast()
        };
        let rig = rig(&shared, config);
        let m = rig.get("m").unwrap();
        m.idle().await;
        let (slewed, waited, ()) = tokio::join!(
            m.command(slew()),
            async {
                running(m).await;
                let started = Instant::now();
                m.idle().await;
                started.elapsed()
            },
            async {
                running(m).await;
                tokio::time::sleep(Duration::from_millis(100)).await;
                m.command(DeviceCommand::Abort {}).await.unwrap();
            },
        );
        assert!(slewed.is_err());
        assert!(waited >= Duration::from_millis(80), "{waited:?}");
        assert!(waited < Duration::from_secs(5), "{waited:?}");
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

    /// A camera that takes a frame at once, unless it is asked for a minute
    /// or more: that takes until it is interrupted.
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
                ..CameraState::default()
            }))
        }
        fn frame(&self) -> Option<Frame> {
            self.0.clone()
        }
        fn command(
            &mut self,
            command: &DeviceCommand,
            interrupt: &Interrupt,
        ) -> Result<(), DeviceError> {
            if command.duration() >= Duration::from_secs(60)
                || matches!(command,DeviceCommand::Expose{object:Some(name),..} if name=="stalled")
            {
                assert!(!interrupt.sleep(Duration::from_secs(20)), "never aborted");
                return Err(DeviceError::Aborted("stopped".into()));
            }
            if matches!(command, DeviceCommand::Abort {}) {
                return Ok(());
            }
            let shot = Shot {
                sequence: self.0.as_ref().map_or(1, |f| f.summary.sequence + 1),
                seconds: 1.0,
                image_type: match command {
                    DeviceCommand::Expose { image_type, .. } => *image_type,
                    _ => ImageType::Light,
                },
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
        fn new_folder(&self, _: &DeviceId, _: ImageType, _: u64) -> Result<String, String> {
            unreachable!("no operation runs here")
        }
        fn save_beside(&self, _: &str, _: &str, _: &[u8]) -> Result<Saved, String> {
            unreachable!("no operation runs here")
        }
    }

    #[tokio::test]
    async fn a_stalled_exposure_stops_without_cancelling_the_next_frame() {
        let images = Arc::new(FakeImages::default());
        let mut rig = Rig::saving(Arc::new(Journal::in_memory().unwrap()), images.clone());
        rig.add(DeviceId::new("c"), Box::new(FakeCamera(None)), fast())
            .unwrap();
        let camera = rig.get("c").unwrap();
        let light = |name: &str| DeviceCommand::Expose {
            settings: None,
            seconds: 0.02,
            image_type: ImageType::Light,
            save: true,
            object: Some(name.into()),
        };
        let result = tokio::time::timeout(Duration::from_secs(5), camera.command(light("stalled")))
            .await
            .unwrap();
        assert!(matches!(result,Err(DeviceError::Failed(e)) if e.contains("timed out")));
        assert!(camera.summary().running.is_none());
        assert!(camera.frame().is_none());
        assert!(images.saw.lock().unwrap().is_empty());
        assert_eq!(camera.stops(), 0);
        camera.command(light("next")).await.unwrap();
        assert_eq!(images.saw.lock().unwrap().len(), 1);
        rig.shutdown(Duration::from_secs(2));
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
        // the journal is read below, so nothing else may still write to it
        for device in rig.devices() {
            assert!(device.settled(Duration::from_secs(5)).await);
        }
        let save = DeviceCommand::Expose {
            settings: None,
            seconds: 1.0,
            image_type: ImageType::Light,
            save: true,
            object: None,
        };
        let newest = || {
            let Some(DeviceState::Camera(state)) = camera.summary().state else {
                panic!("no state")
            };
            let frame = state.last_frame.expect("a frame");
            assert_eq!(camera.frame().unwrap().summary, frame);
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
            JournalRecord::CommandFinished { outcome: Outcome::Done, issued: seq, .. } if *seq == issued.seq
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
        assert!(matches!(refused, Err(DeviceError::Storage(_))));
        assert_eq!(newest().0, 3);
        rig.shutdown(Duration::from_secs(1));

        let mut rig = Rig::in_memory().unwrap();
        rig.add(id("c"), Box::new(FakeCamera(None)), fast())
            .unwrap();
        let refused = rig.get("c").unwrap().command(save).await;
        assert!(matches!(refused, Err(DeviceError::Rejected(_))));
        rig.shutdown(Duration::from_secs(1));
    }

    /// An analyst that waits to be let go before each frame, and fails when
    /// it is let go with `false`.
    struct SlowAnalyst(mpsc::Receiver<bool>);

    impl crate::Analyst for SlowAnalyst {
        fn analyse(&mut self, frame: &Frame) -> Result<FrameStats, String> {
            match self.0.recv() {
                Ok(true) => Ok(FrameStats {
                    mean_adu: frame.summary.sequence as f64,
                    ..FrameStats::default()
                }),
                _ => Err("no luck".into()),
            }
        }
    }

    #[tokio::test]
    async fn frames_are_measured_while_the_camera_goes_on() {
        let (go, wait) = mpsc::channel();
        let wait = Mutex::new(Some(wait));
        let mut rig = Rig::in_memory().unwrap();
        rig.set_analysts(Arc::new(move || {
            let wait = wait.lock().unwrap().take().expect("one camera");
            Box::new(SlowAnalyst(wait))
        }));
        rig.add(
            DeviceId::new("c"),
            Box::new(FakeCamera(None)),
            OwnerConfig {
                command_deadline: Duration::from_secs(10),
                ..fast()
            },
        )
        .unwrap();
        let camera = rig.get("c").unwrap();
        let analysis = |s: &Snapshot| match &s.state {
            Some(DeviceState::Camera(c)) => c.last_analysis.clone(),
            _ => None,
        };
        let next = async |after: Option<FrameAnalysis>| {
            let mut changes = camera.snapshot.clone();
            let change = changes.wait_for(|s| analysis(s) != after);
            let change = tokio::time::timeout(Duration::from_secs(5), change).await;
            analysis(&change.expect("an analysis").unwrap())
        };
        let sequence = |a: &Option<FrameAnalysis>| match a {
            Some(FrameAnalysis::Done { sequence, stats }) => {
                assert_eq!(stats.mean_adu, *sequence as f64);
                *sequence
            }
            other => panic!("{other:?}"),
        };

        // the camera takes four frames while the first is in hand
        camera.command(DeviceCommand::look(1.0)).await.unwrap();
        while !matches!(camera.frame(), Some(f) if f.summary.sequence == 1) {
            tokio::task::yield_now().await;
        }
        // time for the analyst to pick it up
        tokio::time::sleep(Duration::from_millis(100)).await;
        for _ in 0..3 {
            camera.command(DeviceCommand::look(1.0)).await.unwrap();
        }
        assert_eq!(analysis(&camera.snapshot()), None);

        // and each result is published in the middle of a long exposure
        let mut events = rig.bus().subscribe(None);
        let long = camera.command(DeviceCommand::look(60.0));
        let rest = async {
            let mut running = camera.snapshot.clone();
            running.wait_for(|s| s.running.is_some()).await.unwrap();
            let started = camera.summary().running_since_ms.unwrap();
            go.send(true).unwrap();
            let first = next(None).await;
            assert_eq!(sequence(&first), 1);
            go.send(true).unwrap();
            let last = next(first).await;
            assert_eq!(sequence(&last), 4, "only the newest had waited");
            assert!(camera.snapshot().running.is_some(), "still exposing");
            assert_eq!(camera.summary().running_since_ms, Some(started));
            camera.command(DeviceCommand::Abort {}).await.unwrap();
            last
        };
        let (long, last) = tokio::join!(long, rest);
        assert!(matches!(long, Err(DeviceError::Aborted(_))));
        assert_eq!(analysis(&camera.snapshot()), last, "the owner kept it");
        assert_eq!(camera.summary().running_since_ms, None);
        let mut told = Vec::new();
        while let Ok(event) = events.receiver.try_recv() {
            if let EventKind::Device { device } = &event.kind
                && let Some(DeviceState::Camera(c)) = &device.state
                && let Some(a) = &c.last_analysis
                && told.last() != Some(a)
            {
                told.push(a.clone());
            }
        }
        assert_eq!(told.len(), 2, "each once, and neither taken back");

        camera.command(DeviceCommand::look(1.0)).await.unwrap();
        go.send(false).unwrap();
        assert_eq!(
            next(last).await,
            Some(FrameAnalysis::Failed {
                sequence: 5,
                reason: "no luck".into()
            })
        );
        assert!(rig.shutdown(Duration::from_secs(1)).is_empty());
    }

    /// An analyst that says what it did, and waits to be let go before each
    /// frame. It cannot measure the third.
    struct Telling(mpsc::Receiver<()>, Arc<Mutex<Vec<String>>>);

    impl crate::Analyst for Telling {
        fn analyse(&mut self, frame: &Frame) -> Result<FrameStats, String> {
            let sequence = frame.summary.sequence;
            let _ = self.0.recv();
            self.1.lock().unwrap().push(format!("measured {sequence}"));
            match sequence {
                3 => Err("no luck".into()),
                _ => Ok(FrameStats {
                    mean_adu: 0.0,
                    ..FrameStats::default()
                }),
            }
        }
        fn solve(&mut self, exposure: &Exposure) -> Result<PlateSolution, String> {
            let sequence = exposure.frame.summary.sequence;
            let around = (exposure.before.len(), exposure.after.len());
            assert_eq!(around, (1, 1), "the mount");
            self.1.lock().unwrap().push(format!("solved {sequence}"));
            Ok(PlateSolution {
                ra_hours: 0.0,
                dec_degrees: 0.0,
                scale_arcsec: sequence as f64,
                rotation_degrees: 0.0,
                mirrored: false,
                matched_stars: 20,
                rms_arcsec: 0.5,
                mount_offset_arcsec: None,
            })
        }
    }

    #[tokio::test]
    async fn the_newest_light_is_solved_once_it_is_measured() {
        let (go, wait) = mpsc::channel();
        let done = Arc::new(Mutex::new(Vec::new()));
        let analyst = Mutex::new(Some(Telling(wait, done.clone())));
        let mut rig = Rig::in_memory().unwrap();
        rig.set_analysts(Arc::new(move || {
            Box::new(analyst.lock().unwrap().take().expect("one camera"))
        }));
        rig.add(
            DeviceId::new("m"),
            Box::new(Fake(Arc::default())),
            OwnerConfig::default(),
        )
        .unwrap();
        rig.add(
            DeviceId::new("c"),
            Box::new(FakeCamera(None)),
            OwnerConfig::default(),
        )
        .unwrap();
        rig.set_light_path(DeviceId::new("c"), vec![DeviceId::new("m")]);
        let camera = rig.get("c").unwrap();
        let solved = async |sequence: u64| {
            let mut changes = camera.snapshot.clone();
            let change = changes.wait_for(|s| {
                let Some(DeviceState::Camera(c)) = &s.state else {
                    return false;
                };
                match &c.last_solve {
                    Some(FrameSolve::Solved { sequence: s, .. })
                    | Some(FrameSolve::Failed { sequence: s, .. }) => *s == sequence,
                    None => false,
                }
            });
            let change = tokio::time::timeout(Duration::from_secs(5), change).await;
            let snapshot = change.expect("a solve").unwrap().clone();
            let Some(DeviceState::Camera(c)) = snapshot.state else {
                unreachable!()
            };
            c.last_solve.unwrap()
        };
        let expose = async |image_type| {
            let command = DeviceCommand::Expose {
                settings: None,
                seconds: 1.0,
                image_type,
                save: false,
                object: None,
            };
            camera.command(command).await.unwrap();
        };

        // the second waits before the first is measured
        expose(ImageType::Light).await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        expose(ImageType::Light).await;
        go.send(()).unwrap();
        go.send(()).unwrap();
        assert!(matches!(solved(2).await, FrameSolve::Solved { .. }));

        // one that could not be measured says so, and is not tried
        expose(ImageType::Light).await;
        go.send(()).unwrap();
        let failed = solved(3).await;
        assert!(
            matches!(&failed, FrameSolve::Failed { reason, .. } if reason == "no luck"),
            "{failed:?}"
        );

        // nor is there sky in a dark
        expose(ImageType::Dark).await;
        go.send(()).unwrap();
        expose(ImageType::Light).await;
        go.send(()).unwrap();
        solved(5).await;
        let done = done.lock().unwrap().join(", ");
        let last = done.strip_prefix("measured 1, measured 2, solved 2, measured 3, ");
        assert!(
            // the dark, if it was measured before the light took its place
            matches!(
                last,
                Some("measured 4, measured 5, solved 5" | "measured 5, solved 5")
            ),
            "{done}"
        );
        rig.shutdown(Duration::from_secs(1));
    }
}
