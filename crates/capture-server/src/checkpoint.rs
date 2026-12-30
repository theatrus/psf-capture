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
    EquipmentReading, JournalRecord, LastReceipt, OutputReading, PlanMark, RecoveryPhase,
    RecoveryReport, RigCheckpoint, RunMark, SafetyKind, Setup, ShutterMark,
};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use tokio::{sync::Notify, task::JoinHandle};

const HEARTBEAT: Duration = Duration::from_secs(15);
const CHECK: Duration = Duration::from_secs(1);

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
    fn lock(&self) -> MutexGuard<'_, Latest> {
        self.0.latest.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn sample(&self, app: &AppState) -> Result<RigCheckpoint, StoreError> {
        // Read the lower bound first. A later commit can be ahead of
        // this snapshot, but the cursor can never skip it.
        let through = app.rig.journal().last_seq()?.unwrap_or_default();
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
            .map(|r| RunMark {
                camera: r.request.camera.clone(),
                started_at_ms: r.started_at_ms,
                saved: r.taken.iter().map(|&n| u64::from(n)).sum(),
                next_step: r.next_step().map(|n| n as u32 + 1),
                tracking: r.requires_tracking,
                stage: r.stage,
            })
            .collect();
        let plan = app
            .director
            .state()
            .run
            .filter(|p| !p.stage.ended())
            .map(|p| PlanMark {
                started_at_ms: p.started_at_ms,
                saved: u64::from(p.taken),
                target: p.target.map(|t| t.name),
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
            })
            .collect();
        Ok(RigCheckpoint {
            version: 1,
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
        latest.fault = None;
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
        point.through = journal.last_seq()?.unwrap_or(point.through);
        point.at_ms = now_ms();
        point.clean = true;
        journal.save_checkpoint(&point, false)
    }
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
        let identity = serde_json::to_string(setup).expect("setup serializes");
        let book = Checkpoints(Arc::new(Recorder {
            session: uuid::Uuid::new_v4().to_string(),
            setup: crate::access::sha256(&identity),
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
            session: first.session.clone(),
            started_ms: first.started_ms,
            checkpoint_at_ms: Some(first.at_ms),
            fault: None,
            origin,
            receipts,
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

/// Bound disk traffic during rapid capture. Every journaled operation
/// has its own synchronous commit and does not wait on this sampler.
pub(super) fn watch(app: &AppState) -> Option<JoinHandle<()>> {
    let book = app.checkpoints.clone()?;
    let app = app.clone();
    Some(tokio::spawn(async move {
        let mut ending = app.stopping.subscribe();
        let mut last = Instant::now();
        loop {
            let finish = tokio::select! {
                _ = ending.wait_for(|stopping| *stopping) => true,
                () = tokio::time::sleep(CHECK) => false,
            };
            let rig = app.clone();
            let current = book.clone();
            let due = finish || last.elapsed() >= HEARTBEAT;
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
                    last = Instant::now();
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
                }
                latest.fault = Some(why);
            }
            if finish {
                return;
            }
        }
    }))
}

#[cfg(test)]
mod tests;
