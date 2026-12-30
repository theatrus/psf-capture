//! A compact periodic sample complements the synchronous command, run and
//! image records. There is a single writer per live rig. Only the daemon
//! that has joined its device owners may finish its session as clean.

mod api;
mod assess;
mod reconcile;

pub(super) use api::{check, confirm, status};
pub(super) use reconcile::verify;

use crate::AppState;
use capture_safety::RestartHold;
use capture_store::{Journal, StoreError, now_ms};
use capture_types::{
    CommandActor, Connection, DeviceClass, DeviceState, DeviceSummary, EquipmentMark,
    EquipmentReading, ExposureRun, FrameMark, ImageType, JournalRecord, LastReceipt, OutputReading,
    PlanMark, RecoveryPhase, RecoveryReport, RigCheckpoint, RunMark, SafetyKind, Setup,
    ShutterMark, WorkMark,
};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use tokio::{sync::Notify, task::JoinHandle};

const HEARTBEAT: Duration = Duration::from_secs(15);
const CHECK: Duration = Duration::from_secs(1);

fn uptime() -> Option<u64> {
    // No host name, boot identifier, or per-device serial in the API.
    let seconds = sysinfo::System::uptime();
    (seconds > 0).then_some(seconds)
}

// A compact review label is safe for the console and terminal. Retain
// neither control characters nor an unbounded catalog or filter name.
fn label(name: &str) -> String {
    name.chars().filter(|c| !c.is_control()).take(96).collect()
}

/// The target comes from the requested field, never from the
/// coordinates a mount happened to report during a recovery.
fn mark_run(r: ExposureRun) -> RunMark {
    let next = r.next_step();
    let frame = next
        .and_then(|n| r.request.steps.get(n))
        .map(|s| FrameMark {
            image_type: s.image_type,
            filter: s.filter.as_deref().map(label),
            seconds: s.auto_flat.is_none().then_some(s.seconds),
        });
    let target = r.request.center_on.as_ref().map(|on| {
        match on.name.as_deref().filter(|n| !n.trim().is_empty()) {
            Some(name) => label(name),
            None if on.motion.is_some() => "Moving target".into(),
            None => format!("RA {:.4} h · Dec {:+.3}°", on.ra_hours, on.dec_degrees),
        }
    });
    RunMark {
        follow_until_ms: r
            .request
            .guide
            .as_ref()
            .filter(|g| g.follow_target)
            .and(r.request.center_on.as_ref())
            .and_then(|on| on.motion.as_ref())
            .map(|m| m.valid_until_ms),
        camera: r.request.camera.clone(),
        started_at_ms: r.started_at_ms,
        saved: r.taken.iter().map(|&n| u64::from(n)).sum(),
        next_step: next.map(|n| n as u32 + 1),
        total: Some(r.request.frames()),
        target,
        work: Some(WorkMark {
            frame,
            focus: r.focus_next.is_some(),
            action: r.action_next.map(Into::into),
        }),
        tracking: r.requires_tracking,
        stage: r.stage,
    }
}

fn reading(state: DeviceState) -> EquipmentReading {
    match state {
        DeviceState::Camera(c) => EquipmentReading::Camera {
            model: c.model,
            width: c.width,
            height: c.height,
            busy: c.busy,
            can_abort: c.can_abort,
            temperature_at_ms: c.temperature_at_ms,
            gain: c.gain.map(|g| g.value),
            offset: c.offset.map(|o| o.value),
            temperature_c: c.temperature_c.filter(|v| v.is_finite()),
            target_c: c.cooler.and_then(|c| c.target_c),
        },
        DeviceState::Mount(m) => EquipmentReading::Mount {
            model: m.model,
            ra_hours: m.ra_hours,
            dec_degrees: m.dec_degrees,
            position_state: m.position_state,
            tracking: m.tracking,
            parked: m.parked,
            slewing: m.slewing,
        },
        DeviceState::Focuser(f) => EquipmentReading::Focuser {
            position: f.position,
            moving: f.moving,
        },
        DeviceState::FilterWheel(w) => EquipmentReading::FilterWheel {
            slot: w.current,
            filter: w.current.and_then(|i| w.slots.get(i as usize).cloned()),
            moving: w.moving,
        },
        DeviceState::Rotator(r) => EquipmentReading::Rotator {
            degrees: r.degrees,
            moving: r.moving,
        },
        DeviceState::CoverCalibrator(panel) => EquipmentReading::CoverCalibrator {
            cover: panel.cover,
            lamp: panel.lamp,
            brightness: panel.brightness,
        },
        DeviceState::Switch(power) => EquipmentReading::Switch {
            channels: power
                .channels
                .into_iter()
                .map(|c| OutputReading {
                    id: c.id,
                    name: c.name,
                    value: c.value.filter(|v| v.is_finite()),
                    enabled: c.enabled,
                })
                .collect(),
        },
    }
}

pub(super) fn mark(device: DeviceSummary, now: u64) -> EquipmentMark {
    EquipmentMark {
        id: device.id,
        class: device.class,
        name: device.name,
        backend: device.backend,
        connected: device.connection == Connection::Connected,
        observed_ms: device.age_ms.map(|age| now.saturating_sub(age)),
        reading: device.state.map(reading),
        operation: device.running.as_ref().map(Into::into),
        owner: device.held_by,
        since_ms: device.running_since_ms,
    }
}

#[derive(Clone)]
pub struct Checkpoints(Arc<Recorder>);

struct Recorder {
    session: String,
    setup: String,
    first_seq: u64,
    started_ms: u64,
    latest: Mutex<Latest>,
    wake: Notify,
    writing: Mutex<()>,
}

#[derive(Default)]
struct Latest {
    point: Option<RigCheckpoint>,
    report: Option<RecoveryReport>,
    request: Option<Review>,
    reviewed: Option<Instant>,
    fault: Option<String>,
}

struct Review {
    actor: CommandActor,
    accept: Option<RecoveryReport>,
}

impl Checkpoints {
    /// Before opening a native mount, refuse to set a controller clock
    /// that conflicts with recent independent evidence of elapsed time.
    pub fn mount_clock_floor(db: &Journal) -> Result<Option<u64>, StoreError> {
        let floor = db.mount_clock_floor()?;
        if let Some(p) = db.last_checkpoint()? {
            let now = now_ms();
            if now.saturating_sub(p.at_ms) <= assess::MAX_GAP_MS
                && p.restart(now, uptime()) == Some(capture_types::RestartKind::ClockMismatch)
            {
                tracing::warn!("clock and computer uptime disagree before mount setup");
                return Ok(None);
            }
        }
        Ok(Some(floor))
    }

    /// Evidence for an existing Regain preference, never a new target.
    /// A clean setup switch can keep a camera on the same serial.
    pub fn cooling_window(
        db: &Journal,
        setup: &Setup,
        camera: &capture_types::DeviceId,
    ) -> Option<capture_types::CoolingEvidence> {
        let p = db.cooling_baseline().ok()??;
        let now = now_ms();
        if p.started_ms == 0
            || p.started_ms > p.at_ms
            || p.at_ms > now
            || now - p.at_ms > assess::MAX_GAP_MS
            || p.restart(now, uptime()) == Some(capture_types::RestartKind::ClockMismatch)
            || (!p.clean && identity(setup) != p.setup)
        {
            return None;
        }
        let old = p.devices.iter().find(|m| {
            &m.id == camera && m.connected && m.backend == capture_types::Backend::Regain
        })?;
        if old
            .observed_ms
            .is_none_or(|at| at > p.at_ms || p.at_ms - at > assess::MAX_GAP_MS)
            || matches!(
                old.operation,
                Some(capture_types::RigAction::Cool | capture_types::RigAction::CoolerOff)
            )
        {
            return None;
        }
        let EquipmentReading::Camera {
            model: Some(model),
            target_c: Some(target),
            ..
        } = old.reading.as_ref()?
        else {
            return None;
        };
        Some(capture_types::CoolingEvidence {
            model: model.clone(),
            target_c: *target,
            from_ms: p.at_ms,
            until_ms: p.at_ms.saturating_add(assess::MAX_GAP_MS),
        })
    }

    /// Copy only the indicator fields from the same checkpoint. Avoid
    /// cloning the full review and all its control readings on every poll.
    pub(super) fn activity(&self) -> capture_types::Activity {
        let latest = self.lock();
        let report = latest.report.as_ref();
        capture_types::Activity {
            recovery: report.map(|r| r.phase),
            checkpoint_at_ms: latest.point.as_ref().map(|p| p.at_ms),
            interrupted_at_ms: report
                .and_then(|r| r.origin.as_ref())
                .map(|p| p.previous.at_ms),
            storage_fault: latest.fault.is_some(),
            check_copy: report.is_some_and(|r| r.interrupted_copy.is_some()),
            ..Default::default()
        }
    }

    pub(super) fn snapshot(&self) -> Box<RecoveryReport> {
        let mut report = api::report(self);
        report.review = None;
        Box::new(report)
    }

    pub(super) fn update_copy(&self, app: &AppState, pending: Option<capture_types::CopyMark>) {
        let mut state = self.lock();
        let Some(report) = &mut state.report else {
            return;
        };
        if report.interrupted_copy == pending {
            return;
        }
        report.interrupted_copy = pending;
        drop(state);
        self.publish(app);
    }

    fn publish(&self, app: &AppState) {
        app.rig.bus().publish(capture_types::EventKind::Recovery {
            report: self.snapshot(),
        });
    }

    fn lock(&self) -> MutexGuard<'_, Latest> {
        self.0.latest.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn sample(&self, app: &AppState) -> Result<RigCheckpoint, StoreError> {
        // Read the lower bound first. A later commit can be ahead of
        // this snapshot, but the cursor can never skip it.
        let through = app.rig.journal().last_seq()?.unwrap_or_default();
        let up = uptime();
        let now = now_ms();
        let devices = app
            .rig
            .summaries()
            .into_iter()
            .map(|d| mark(d, now))
            .collect();
        let runs = app
            .exposures
            .latest()
            .into_iter()
            .filter(|r| !r.stage.ended())
            .map(mark_run)
            .collect();
        let plan = app
            .director
            .state()
            .run
            .filter(|p| !p.stage.ended())
            .map(|p| PlanMark {
                started_at_ms: p.started_at_ms,
                saved: u64::from(p.taken),
                target: p
                    .frame
                    .as_ref()
                    .map(|f| label(&f.target))
                    .or_else(|| p.target.as_ref().map(|t| label(&t.name))),
                work: Some(WorkMark {
                    focus: p.focus_next.is_some(),
                    action: p.action_next.map(|c| c.action),
                    frame: p.frame.map(|f| FrameMark {
                        image_type: ImageType::Light,
                        filter: Some(label(&f.filter)),
                        seconds: Some(f.seconds),
                    }),
                }),
                stage: p.stage,
            });
        let shutters = app
            .safety
            .state()
            .sources
            .into_iter()
            .filter(|s| s.enabled && s.kind == SafetyKind::Roof)
            .map(|s| ShutterMark {
                name: s.name,
                observed_ms: s.answered_at_ms,
                state: s.reading.and_then(|r| r.roof),
                dome: s.dome,
            })
            .collect();
        Ok(RigCheckpoint {
            version: 1,
            uptime_seconds: up,
            session: self.0.session.clone(),
            setup: self.0.setup.clone(),
            first_seq: self.0.first_seq,
            started_ms: self.0.started_ms,
            through,
            at_ms: now,
            clean: false,
            devices,
            shutters,
            runs,
            plan,
        })
    }

    fn write(&self, app: &AppState) -> Result<(), StoreError> {
        let _writer = self.0.writing.lock().unwrap_or_else(|e| e.into_inner());
        let point = self.sample(app)?;
        app.rig.journal().save_checkpoint(&point, false)?;
        let mut latest = self.lock();
        latest.point = Some(point);
        if latest.fault.take().is_some() {
            drop(latest);
            self.publish(app);
        }
        Ok(())
    }

    /// Called after all device owners and the last checkpoint writer exit.
    pub fn closed(&self, journal: &Journal) -> Result<(), StoreError> {
        let latest = self.lock();
        if latest.fault.is_some() {
            // Do not refresh the timestamp of an old, failed sample.
            return Err(StoreError::StaleSession);
        }
        let mut point = latest.point.clone().ok_or(StoreError::StaleSession)?;
        // A clean exit certifies that the devices were released. It
        // cannot refresh the readings or advance their journal cursor.
        // Retain shutdown events as independent, later evidence.
        point.clean = true;
        journal.save_checkpoint(&point, false)
    }
}

fn identity(setup: &Setup) -> String {
    crate::access::sha256(&serde_json::to_string(setup).expect("setup serializes"))
}

impl AppState {
    /// Call once for each configured rig, after image reconciliation and
    /// before serving commands, resuming a plan or starting a schedule.
    pub fn begin_checkpoint(
        &mut self,
        setup: &Setup,
        first_seq: u64,
        started_ms: u64,
    ) -> Result<Checkpoints, StoreError> {
        let book = Checkpoints(Arc::new(Recorder {
            session: uuid::Uuid::new_v4().to_string(),
            setup: identity(setup),
            first_seq,
            started_ms,
            latest: Mutex::default(),
            wake: Notify::new(),
            writing: Mutex::default(),
        }));
        let first = book.sample(self)?;
        let db = self.rig.journal();
        let origin = db.begin_checkpoint(&first)?;
        let mut phase = RecoveryPhase::Ready;
        let mut receipts = vec![];
        if let Some(incident) = &origin {
            if assess::needs_check(incident, &first) {
                phase = RecoveryPhase::Checking;
                self.safety.set_restart(Some(RestartHold::Checking));
            } else {
                db.save_checkpoint(&first, true)?;
            }
            let cameras = first
                .devices
                .iter()
                .chain(&incident.previous.devices)
                .filter(|m| m.class == DeviceClass::Camera)
                .map(|m| &m.id)
                .collect::<std::collections::BTreeSet<_>>();
            for camera in cameras {
                if let Some(last) = db.captures(Some(camera), None, 1)?.pop()
                    && let JournalRecord::FrameSaved { issued, .. } = last.record
                {
                    receipts.push(LastReceipt {
                        camera: camera.clone(),
                        issued,
                        at_ms: last.at_ms,
                    });
                }
            }
        }
        let report = RecoveryReport {
            restart: origin
                .as_ref()
                .and_then(|o| o.previous.compared_with(&first)),
            session: first.session.clone(),
            started_ms: first.started_ms,
            checkpoint_at_ms: Some(first.at_ms),
            fault: None,
            origin,
            runs: first.runs.clone(),
            plan: first.plan.clone(),
            receipts,
            interrupted_copy: db.interrupted_copy()?,
            phase,
            checked_at_ms: None,
            notes: vec![],
            devices: vec![],
            shutters: vec![],
            actions: vec![],
            review: None,
            accepted: false,
        };
        *book.lock() = Latest {
            point: Some(first),
            report: Some(report),
            ..Default::default()
        };
        self.checkpoints = Some(book.clone());
        Ok(book)
    }
}

/// Pause can immediately be followed by disconnecting a laptop. Capture
/// the released equipment (including the final lamp state) without waiting
/// for the next tick. The command journal is still the commit boundary.
fn checkpoint_now(record: &JournalRecord) -> bool {
    match record {
        JournalRecord::ExposureRun { run } => {
            use capture_types::ExposureStage;
            run.stage.ended()
                || run.focus_next.is_some()
                || run.action_next.is_some()
                || matches!(run.stage, ExposureStage::Paused { .. })
                || (matches!(run.stage, ExposureStage::Running {})
                    && run.taken.iter().all(|n| *n == 0))
        }
        JournalRecord::Automation { .. }
        | JournalRecord::ConnectionChanged { .. }
        | JournalRecord::AutofocusStarted { .. }
        | JournalRecord::AutofocusFinished { .. }
        | JournalRecord::CenteringStarted { .. }
        | JournalRecord::CenteringFinished { .. }
        | JournalRecord::GuidingStarted { .. }
        | JournalRecord::GuidingFinished { .. }
        | JournalRecord::PolarAlignment { .. }
        | JournalRecord::PointingSurvey { .. }
        | JournalRecord::FlipRehearsal { .. }
        | JournalRecord::DeviceReserved { .. }
        | JournalRecord::DeviceReleased { .. }
        | JournalRecord::PlanStarted { .. }
        | JournalRecord::PlanPaused { .. }
        | JournalRecord::PlanResumed {}
        | JournalRecord::PlanAction { .. }
        | JournalRecord::MountWatch { .. }
        | JournalRecord::HomeChecked { .. }
        | JournalRecord::PlanEnded { .. }
        | JournalRecord::SafetyActed { .. }
        | JournalRecord::DomeFollow { .. }
        | JournalRecord::RoofChecked { .. } => true,
        _ => false,
    }
}

/// Bound disk traffic during rapid capture. Every journaled operation
/// has its own synchronous commit and does not wait on this sampler.
pub(super) fn watch(app: &AppState) -> Option<JoinHandle<()>> {
    let book = app.checkpoints.clone()?;
    let mut events = app.rig.bus().subscribe(None).receiver;
    let app = app.clone();
    Some(tokio::spawn(async move {
        let mut ending = app.stopping.subscribe();
        // Device owners can connect between the boot sample and this
        // subscription. Take a new baseline immediately, even without a
        // further event. The periodic timer still bounds idle writes.
        let mut last: Option<Instant> = None;
        let mut tick = tokio::time::interval(CHECK);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            let (finish, transition) = tokio::select! {
                biased;
                _ = ending.wait_for(|stopping| *stopping) => (true,false),
                _ = tick.tick() => (false,false),
                event=events.recv()=>match event {
                    Ok(e)=>match &e.kind {
                        capture_types::EventKind::Journal{entry} if checkpoint_now(&entry.record)=>(false,true),
                        _=>continue,
                    },
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_))=>(false,true),
                    Err(tokio::sync::broadcast::error::RecvError::Closed)=>(true,false),
                },
            };
            let rig = app.clone();
            let current = book.clone();
            let due = finish || transition || last.is_none_or(|at| at.elapsed() >= HEARTBEAT);
            let saved = tokio::task::spawn_blocking(move || {
                if !due {
                    let seq = rig.rig.journal().last_seq()?;
                    let recent = current.lock();
                    if recent.fault.is_none() && recent.point.as_ref().map(|p| p.through) == seq {
                        return Ok(false);
                    }
                }
                current.write(&rig)?;
                Ok::<_, StoreError>(true)
            })
            .await;
            let result = match saved {
                Ok(Ok(true)) => {
                    last = Some(Instant::now());
                    None
                }
                Ok(Ok(false)) => None,
                Ok(Err(e)) => Some(e.to_string()),
                Err(e) => Some(e.to_string()),
            };
            if let Some(why) = result {
                let mut latest = book.lock();
                if latest.fault.as_ref() != Some(&why) {
                    tracing::error!(why, "rig checkpoint failed");
                    latest.fault = Some(why);
                    drop(latest);
                    book.publish(&app);
                }
            }
            if finish {
                return;
            }
        }
    }))
}

#[cfg(test)]
mod tests;
