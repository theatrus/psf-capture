//! One replaceable rig sample plus the unreviewed origin of a restart.
//! Rotation is a single FULL synchronous SQLite transaction. A delayed
//! sample from a former owner cannot overwrite a new or closed session.

use super::{Journal, StoreError};
use capture_types::{
    InterruptedTask, JournalEntry, JournalRecord, RecoveryDecision, RecoveryEvent, RecoveryPhase,
    RecoveryPoint, RecoveryTask, RigAction, RigCheckpoint, Unfinished,
};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

const VERSION: u16 = 1;
const MAX_UNFINISHED: usize = 64;

fn encode(point: &RigCheckpoint) -> Result<String, StoreError> {
    if point.version != VERSION {
        return Err(StoreError::NewerCheckpoint);
    }
    serde_json::to_string(point).map_err(|source| StoreError::Decode {
        seq: point.through,
        source,
    })
}

/// A pre-checkpoint journal can still identify a session and unresolved
/// commands. It cannot attest which equipment occupied a device ID.
fn legacy(db: &Connection, before: u64) -> Result<Option<RigCheckpoint>, StoreError> {
    let first: Option<(u64, u64)> = db.query_row(
        "SELECT seq, at_ms FROM journal WHERE kind = 'started' AND seq < ?1 ORDER BY seq DESC LIMIT 1",
        [before as i64], |row| Ok((row.get::<_, i64>(0)? as u64, row.get::<_, i64>(1)? as u64)),
    ).optional()?;
    let Some((first_seq, started_ms)) = first else {
        return Ok(None);
    };
    let (through, at_ms): (u64, u64) = db.query_row(
        "SELECT seq, at_ms FROM journal WHERE seq < ?1 ORDER BY seq DESC LIMIT 1",
        [before as i64],
        |row| Ok((row.get::<_, i64>(0)? as u64, row.get::<_, i64>(1)? as u64)),
    )?;
    let clean: bool = db.query_row(
        "SELECT EXISTS (SELECT 1 FROM journal WHERE kind = 'stopping' AND seq BETWEEN ?1 AND ?2)",
        params![first_seq as i64, through as i64],
        |row| row.get(0),
    )?;
    Ok(Some(RigCheckpoint {
        version: 0,
        uptime_seconds: None,
        session: format!("journal-{first_seq}"),
        setup: String::new(),
        first_seq,
        started_ms,
        through,
        at_ms,
        clean,
        devices: vec![],
        shutters: vec![],
        runs: vec![],
        plan: None,
    }))
}

/// Receipts can arrive after the last heartbeat or during image recovery.
/// Only an intent belongs to the old interval. Its completion can be newer.
fn unfinished(db: &Connection, first: u64, before: u64) -> Result<Vec<Unfinished>, StoreError> {
    // The unary + removes SQLite's INTEGER affinity from i.seq. Otherwise the
    // planner scans every outcome and receipt per intent instead of using
    // the two JSON expression indexes.
    let mut query = db.prepare(
        "SELECT i.seq, i.at_ms, i.device, i.record FROM journal i
         LEFT JOIN journal f ON f.kind='command_finished'
              AND json_extract(f.record,'$.issued')=+i.seq AND f.device=i.device
         WHERE i.kind='command_issued' AND i.seq >= ?1 AND i.seq < ?2
           AND (f.seq IS NULL OR json_extract(f.record,'$.outcome.result') IN ('uncertain','lost')
                OR (json_extract(f.record,'$.outcome.result')='done'
                    AND json_extract(i.record,'$.command.command')='expose'
                    AND json_extract(i.record,'$.command.save')=1))
           AND NOT EXISTS (SELECT 1 FROM journal s WHERE s.kind='frame_saved'
               AND json_extract(s.record,'$.issued')=+i.seq AND s.device=i.device)
         UNION ALL
         SELECT o.seq, o.at_ms, o.device, o.record FROM journal o
         WHERE o.kind='roof_opening' AND o.seq >= ?1 AND o.seq < ?2
           AND NOT EXISTS (SELECT 1 FROM journal c WHERE c.kind='roof_checked'
               AND c.seq>o.seq AND json_extract(c.record,'$.roof')=json_extract(o.record,'$.roof'))
         UNION ALL
         SELECT d.seq, d.at_ms, d.device, d.record FROM journal d
         WHERE d.kind='dome_follow' AND d.seq>=?1 AND d.seq<?2
           AND json_extract(d.record,'$.phase')!='off'
           AND NOT EXISTS (SELECT 1 FROM journal x WHERE x.kind='dome_follow' AND x.seq>d.seq
               AND json_extract(x.record,'$.dome')=json_extract(d.record,'$.dome'))
         ORDER BY 1 DESC LIMIT ?3",
    )?;
    let mut rows = query.query(params![
        first as i64,
        before as i64,
        MAX_UNFINISHED as i64 + 1
    ])?;
    let mut actions = Vec::new();
    while let Some(row) = rows.next()? {
        let issued = row.get::<_, i64>(0)? as u64;
        let body: String = row.get(3)?;
        let record = serde_json::from_str(&body).map_err(|source| StoreError::Decode {
            seq: issued,
            source,
        })?;
        let (device, action) = match record {
            JournalRecord::CommandIssued { command, .. } => {
                (row.get(2)?, RigAction::from(&command))
            }
            JournalRecord::RoofOpening { roof, .. } => (roof, RigAction::OpenRoof),
            JournalRecord::DomeFollow { dome, .. } => (dome, RigAction::DomeFollow),
            _ => continue,
        };
        actions.push(Unfinished {
            issued,
            at_ms: row.get::<_, i64>(1)? as u64,
            device,
            action,
        });
    }
    Ok(actions)
}

/// Keep startup diagnostics and recovered receipts from aging the last
/// activity of the stopped daemon forward.
fn missed_starts(
    db: &Connection,
    after: u64,
    before: u64,
) -> Result<(u32, Option<RecoveryEvent>), StoreError> {
    let data = db
        .query_row(
            "SELECT COUNT(*) OVER (), seq, at_ms, MAX(at_ms) OVER ()
         FROM journal WHERE kind IN ('started','setup_changed') AND seq>?1 AND seq<?2
         ORDER BY seq DESC LIMIT 1",
            params![after as i64, before as i64],
            |r| {
                Ok((
                    r.get(0)?,
                    Some(RecoveryEvent {
                        seq: r.get::<_, i64>(1)? as u64,
                        at_ms: r.get::<_, i64>(2)? as u64,
                        latest_ms: r.get::<_, i64>(3)? as u64,
                    }),
                ))
            },
        )
        .optional()?;
    Ok(data.unwrap_or_default())
}

fn session_end(db: &Connection, first: u64, before: u64) -> Result<i64, StoreError> {
    Ok(db.query_row(
        "SELECT COALESCE(MIN(seq), ?2) FROM journal WHERE kind IN ('started','setup_changed') AND seq>?1 AND seq<?2",
        params![first as i64, before as i64],
        |r| r.get(0),
    )?)
}

fn last_write(
    db: &Connection,
    sample: &RigCheckpoint,
    before: u64,
) -> Result<Option<RecoveryEvent>, StoreError> {
    if sample.first_seq == 0 || sample.through >= before.saturating_sub(1) {
        return Ok(None);
    }
    let end = session_end(db, sample.first_seq, before)?;
    // The last write need not have the highest timestamp after clock
    // corrections. Keep the clock check independent from display order.
    Ok(db
        .query_row(
            "SELECT seq, at_ms, (SELECT MAX(at_ms) FROM journal WHERE seq>?1 AND seq<?2)
         FROM journal WHERE seq>?1 AND seq<?2 ORDER BY seq DESC LIMIT 1",
            params![sample.through as i64, end],
            |r| {
                Ok(RecoveryEvent {
                    seq: r.get::<_, i64>(0)? as u64,
                    at_ms: r.get::<_, i64>(1)? as u64,
                    latest_ms: r.get::<_, i64>(2)? as u64,
                })
            },
        )
        .optional()?)
}

/// The control services allow a single task of each kind. Use the indexed
/// tail of each stream in the original session. A startup that reports a
/// failed task or is itself interrupted cannot change its last known step.
fn tasks(db: &Connection, first: u64, before: u64) -> Result<Vec<InterruptedTask>, StoreError> {
    if first == 0 {
        return Ok(Vec::new());
    }
    let end = session_end(db, first, before)?;
    let mut last = db.prepare(
        "SELECT i.seq, i.at_ms, i.record FROM journal i
         WHERE i.seq = (SELECT MAX(seq) FROM journal WHERE kind=?1 AND seq>=?3 AND seq<?4)
         AND NOT EXISTS (SELECT 1 FROM journal f WHERE f.kind=?2 AND f.seq>i.seq AND f.seq<?4)",
    )?;
    let mut open = Vec::new();
    for (kind, finished) in [
        ("autofocus_started", Some("autofocus_finished")),
        ("guiding_started", Some("guiding_finished")),
        ("centering_started", Some("centering_finished")),
        ("polar_alignment", None),
        ("pointing_survey", None),
        ("flip_rehearsal", None),
    ] {
        let mut rows = last.query(params![kind, finished, first as i64, end])?;
        let Some(row) = rows.next()? else { continue };
        let seq = row.get::<_, i64>(0)? as u64;
        let at_ms = row.get::<_, i64>(1)? as u64;
        let text: String = row.get(2)?;
        let record =
            serde_json::from_str(&text).map_err(|source| StoreError::Decode { seq, source })?;
        let (camera, device, task, started_at_ms) = match record {
            JournalRecord::AutofocusStarted {
                request,
                focuser,
                position,
                ..
            } => (
                request.camera,
                focuser,
                RecoveryTask::Autofocus {
                    start_position: position,
                },
                at_ms,
            ),
            JournalRecord::GuidingStarted { request, mount } => (
                request.settings.camera,
                mount,
                RecoveryTask::Guiding {},
                at_ms,
            ),
            JournalRecord::CenteringStarted { request, mount } => {
                (request.camera, mount, RecoveryTask::Centering {}, at_ms)
            }
            JournalRecord::PolarAlignment { polar } if !polar.stage.ended() => (
                polar.request.camera,
                polar.mount,
                RecoveryTask::Polar { stage: polar.stage },
                polar.started_at_ms,
            ),
            JournalRecord::PointingSurvey { survey } if survey.stage.active() => (
                survey.request.camera,
                survey.mount,
                RecoveryTask::Survey {
                    stage: survey.stage,
                },
                survey.started_at_ms.unwrap_or(at_ms),
            ),
            JournalRecord::FlipRehearsal { report } if report.active() => (
                report.request.camera,
                report.mount,
                RecoveryTask::Flip {
                    stage: report.stage,
                },
                report.started_at_ms,
            ),
            _ => continue,
        };
        open.push(InterruptedTask {
            seq,
            at_ms,
            camera,
            device,
            task,
            started_at_ms,
        });
    }
    open.sort_by_key(|item| std::cmp::Reverse(item.seq));
    Ok(open)
}

fn newer(raw: &str, key: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(raw)
        .ok()
        .and_then(|v| v.pointer(key)?.as_u64())
        .is_some_and(|version| version > u64::from(VERSION))
}

type Stored = (String, String, Option<String>);

fn pending(db: &Connection, sample: &RigCheckpoint) -> Result<Option<RecoveryPoint>, StoreError> {
    let raw: Option<Stored> = db
        .query_row(
            "SELECT session, current, pending FROM rig_checkpoint WHERE id=1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()?;
    let mut incident = None;
    let mut damaged = false;
    let mut skipped = 0u32;
    let mut interrupted_start = None;
    if let Some((session, current, prior)) = raw {
        if newer(&current, "/version")
            || prior
                .as_deref()
                .is_some_and(|p| newer(p, "/previous/version"))
        {
            return Err(StoreError::NewerCheckpoint);
        }
        let current_point = serde_json::from_str::<RigCheckpoint>(&current)
            .ok()
            .filter(|p| {
                p.session == session
                    && p.version == VERSION
                    && p.first_seq != 0
                    && p.first_seq <= p.through
            });
        if let Some(point) = &current_point
            && (point.first_seq >= sample.first_seq || session == sample.session)
        {
            return Err(StoreError::StaleSession);
        }
        let current_point = current_point.filter(|p| p.through <= sample.through);
        // A boot can stop between 'started' and installing its first
        // sample. Keep the previous evidence but count those attempts too.
        if let Some(p) = &current_point {
            (skipped, interrupted_start) = missed_starts(db, p.through, sample.first_seq)?;
        }
        let old = prior
            .as_ref()
            .and_then(|p| serde_json::from_str::<RecoveryPoint>(p).ok())
            .filter(|p| {
                let prev = &p.previous;
                (prev.first_seq != 0 || (prev.version == 0 && p.incomplete))
                    && prev.first_seq <= prev.through
                    && prev.through <= sample.through
                    && prev.session != sample.session
            });
        damaged = current_point.is_none() || (prior.is_some() && old.is_none());
        if damaged {
            db.execute(
                "INSERT INTO damaged_checkpoints (found_ms, current, pending)
                        VALUES (?1, ?2, ?3)",
                params![sample.at_ms as i64, current, prior],
            )?;
        }
        incident = old.or_else(|| {
            current_point.map(|previous| RecoveryPoint {
                previous,
                restarts: 0,
                interrupted: Vec::new(),
                tasks: Vec::new(),
                last_write: None,
                interrupted_start: None,
                incomplete: false,
            })
        });
    }
    if incident.is_none()
        && let Some(previous) = legacy(db, sample.first_seq)?
    {
        incident = Some(RecoveryPoint {
            previous,
            restarts: 0,
            interrupted: Vec::new(),
            tasks: Vec::new(),
            last_write: None,
            interrupted_start: None,
            incomplete: true,
        });
    }
    if damaged && incident.is_none() {
        let mut previous = sample.clone();
        previous.version = 0;
        previous.session = "unknown".into();
        previous.setup.clear();
        previous.first_seq = 0;
        previous.started_ms = 0;
        previous.through = 0;
        previous.at_ms = 0;
        previous.devices.clear();
        previous.shutters.clear();
        previous.runs.clear();
        previous.plan = None;
        incident = Some(RecoveryPoint {
            previous,
            restarts: 0,
            interrupted: Vec::new(),
            tasks: Vec::new(),
            last_write: None,
            interrupted_start: None,
            incomplete: true,
        });
    }
    let Some(mut point) = incident else {
        return Ok(None);
    };
    // A legacy 'stopping' row is not evidence that a damaged checkpoint
    // was idle. Preserve the incident even after an otherwise clean stop.
    if damaged {
        point.previous.clean = false;
    }
    point.restarts = point.restarts.saturating_add(skipped).saturating_add(1);
    if let Some(mut latest) = interrupted_start {
        if let Some(prior) = &point.interrupted_start {
            latest.latest_ms = latest.latest_ms.max(prior.latest_ms);
        }
        point.interrupted_start = Some(latest);
    }
    let mut missed = unfinished(db, point.previous.first_seq, sample.first_seq)?;
    point.incomplete |= damaged || missed.len() > MAX_UNFINISHED;
    missed.truncate(MAX_UNFINISHED);
    point.interrupted = missed;
    if point.last_write.is_none() {
        point.last_write = last_write(db, &point.previous, sample.first_seq)?;
    }
    if point.tasks.is_empty() {
        point.tasks = tasks(db, point.previous.first_seq, sample.first_seq)?;
    }
    Ok(Some(point))
}

/// A read-only view for a technician, even when the daemon is down.
/// The heartbeat is evidence at its timestamp. The journal can be newer.
pub struct CheckpointFile {
    pub interrupted_copy: Option<capture_types::CopyMark>,
    pub current: RigCheckpoint,
    pub pending: Option<RecoveryPoint>,
    /// Startup or setup transitions after the last installed sample.
    pub starts_without_sample: u32,
    pub last_start: Option<RecoveryEvent>,
    pub through: u64,
    pub unfinished: Vec<Unfinished>,
    pub tasks: Vec<InterruptedTask>,
    pub last_write: Option<RecoveryEvent>,
    pub truncated: bool,
}

impl Journal {
    /// Do not create, migrate or rotate the journal. All queries use the
    /// same read transaction, including the search for late receipts.
    pub fn inspect_checkpoint(
        path: &std::path::Path,
    ) -> Result<Option<CheckpointFile>, StoreError> {
        let mut db = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        let tx = db.transaction()?;
        let through = tx.query_row("SELECT COALESCE(max(seq),0) FROM journal", [], |r| {
            r.get::<_, i64>(0)
        })? as u64;
        let before = through.saturating_add(1);
        let table:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='rig_checkpoint')",[],|r|r.get(0))?;
        let raw: Option<Stored> = if table {
            tx.query_row(
                "SELECT session,current,pending FROM rig_checkpoint WHERE id=1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?
        } else {
            None
        };
        let (current, pending) = if let Some((session, raw, prior)) = raw {
            if newer(&raw, "/version")
                || prior
                    .as_deref()
                    .is_some_and(|r| newer(r, "/previous/version"))
            {
                return Err(StoreError::NewerCheckpoint);
            }
            let sample: RigCheckpoint =
                serde_json::from_str(&raw).map_err(|source| StoreError::Decode {
                    seq: through,
                    source,
                })?;
            if sample.session != session
                || sample.first_seq > sample.through
                || sample.through > through
            {
                return Err(StoreError::StaleSession);
            }
            let pending = prior
                .map(|s| serde_json::from_str::<RecoveryPoint>(&s))
                .transpose()
                .map_err(|source| StoreError::Decode {
                    seq: through,
                    source,
                })?;
            (sample, pending)
        } else if let Some(p) = legacy(&tx, before)? {
            (p, None)
        } else {
            return Ok(None);
        };
        let first = pending
            .as_ref()
            .map_or(current.first_seq, |p| p.previous.first_seq);
        let mut unfinished = unfinished(&tx, first, before)?;
        let tasks = match pending.as_ref().map(|p| &p.tasks) {
            Some(items) if !items.is_empty() => items.clone(),
            _ => tasks(&tx, first, before)?,
        };
        let last_write = match &pending {
            Some(point) if point.last_write.is_some() => point.last_write.clone(),
            Some(point) => last_write(&tx, &point.previous, before)?,
            None => last_write(&tx, &current, before)?,
        };
        let after = if current.version == 0 && !current.clean {
            // A first boot can fail before a checkpoint has ever existed.
            tx.query_row(
                "SELECT COALESCE(MAX(seq),0) FROM journal WHERE kind='stopping'",
                [],
                |r| r.get::<_, i64>(0),
            )?
        } else {
            current.through as i64
        };
        let (starts_without_sample, last_start) = missed_starts(&tx, after as u64, before)?;
        let truncated = unfinished.len() > MAX_UNFINISHED;
        unfinished.truncate(MAX_UNFINISHED);
        Ok(Some(CheckpointFile {
            interrupted_copy: Self::interrupted_copy_on(&tx)?,
            starts_without_sample,
            last_start,
            current,
            pending,
            through,
            unfinished,
            tasks,
            last_write,
            truncated,
        }))
    }

    /// Read the last session and reserve a new one in the same commit.
    /// `first_seq` is the startup or setup boundary before device commands.
    pub fn begin_checkpoint(
        &self,
        start: &RigCheckpoint,
    ) -> Result<Option<RecoveryPoint>, StoreError> {
        if start.clean
            || start.session.is_empty()
            || start.first_seq == 0
            || start.first_seq > start.through
        {
            return Err(StoreError::StaleSession);
        }
        let mut db = self.db.lock().unwrap_or_else(|p| p.into_inner());
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let incident = pending(&tx, start)?;
        let previous = incident
            .as_ref()
            .map(serde_json::to_string)
            .transpose()
            .map_err(|source| StoreError::Decode {
                seq: start.through,
                source,
            })?;
        tx.execute(
            "INSERT INTO rig_checkpoint (id, session, current, pending)
                    VALUES (1, ?1, ?2, ?3) ON CONFLICT(id) DO UPDATE SET
                    session=excluded.session, current=excluded.current, pending=excluded.pending",
            params![start.session, encode(start)?, previous],
        )?;
        tx.commit()?;
        Ok(incident)
    }

    /// Replace a heartbeat from this session. Acknowledging a restart and
    /// recording the checked equipment always succeed or fail together.
    pub fn save_checkpoint(&self, point: &RigCheckpoint, resolved: bool) -> Result<(), StoreError> {
        let db = self.db.lock().unwrap_or_else(|p| p.into_inner());
        Self::replace(&db, point, resolved)
    }

    /// No journal entry may report a verified restart if retaining the
    /// equipment baseline failed (or vice versa).
    pub fn decide_recovery(
        &self,
        point: &RigCheckpoint,
        decision: RecoveryDecision,
    ) -> Result<JournalEntry, StoreError> {
        let mut db = self.db.lock().unwrap_or_else(|p| p.into_inner());
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if decision.session != point.session
            || point.clean
            || !tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM rig_checkpoint WHERE id=1 AND pending IS NOT NULL)",
                [],
                |r| r.get::<_, bool>(0),
            )?
        {
            return Err(StoreError::StaleSession);
        }
        let resolved = decision.phase == RecoveryPhase::Verified;
        let entry = Self::append_to(
            &tx,
            None,
            JournalRecord::Recovery {
                decision: Box::new(decision),
            },
        )?;
        Self::replace(&tx, point, resolved)?;
        tx.commit()?;
        Ok(entry)
    }

    fn replace(db: &Connection, point: &RigCheckpoint, resolved: bool) -> Result<(), StoreError> {
        let data = encode(point)?;
        let changed = db.execute(
            "UPDATE rig_checkpoint SET current=?1,
                    pending=CASE WHEN ?2 THEN NULL ELSE pending END
                 WHERE id=1 AND session=?3 AND json_extract(current,'$.clean')=0
                   AND json_extract(current,'$.first_seq')=?4
                   AND json_extract(current,'$.through')<=?5",
            params![
                data,
                resolved,
                point.session,
                point.first_seq as i64,
                point.through as i64
            ],
        )?;
        if changed != 1 {
            return Err(StoreError::StaleSession);
        }
        Ok(())
    }

    /// Read before constructing owners. Do not restore active cooling during
    /// another interrupted review, or across a newer power/cooler instruction.
    pub fn cooling_baseline(&self) -> Result<Option<RigCheckpoint>, StoreError> {
        let db = self.db.lock().unwrap_or_else(|p| p.into_inner());
        let data: Option<String> = db
            .query_row(
                "SELECT current FROM rig_checkpoint r WHERE id=1 AND pending IS NULL
             AND session=json_extract(current,'$.session') AND json_extract(current,'$.version')=?1
             AND json_extract(current,'$.first_seq') BETWEEN 1 AND json_extract(current,'$.through')
             AND json_extract(current,'$.through') <= (SELECT max(seq) FROM journal)
             AND NOT EXISTS (SELECT 1 FROM journal WHERE kind IN ('started','setup_changed')
                AND seq>json_extract(r.current,'$.through') LIMIT 1 OFFSET 1)
             AND NOT EXISTS (SELECT 1 FROM journal WHERE seq>json_extract(r.current,'$.through')
                AND at_ms>?2)
             AND NOT EXISTS (SELECT 1 FROM journal WHERE kind='command_issued'
                AND seq>json_extract(r.current,'$.through')
                AND json_extract(record,'$.command.command') IN ('cool','cooler_off','power'))",
                params![VERSION, super::now_ms() as i64],
                |r| r.get(0),
            )
            .optional()?;
        data.map(|data| {
            serde_json::from_str(&data).map_err(|source| StoreError::Decode { seq: 0, source })
        })
        .transpose()
    }

    /// Earliest plausible host time before a newly opened mount can be
    /// given the clock. The previous checkpoint can be newer than any
    /// journal entry. Include late writes and any unresolved earlier boot.
    pub fn mount_clock_floor(&self) -> Result<u64, StoreError> {
        let db = self.db.lock().unwrap_or_else(|p| p.into_inner());
        let ceiling: i64 = db.query_row(
            "WITH sample AS (
                 SELECT current, pending FROM rig_checkpoint WHERE id = 1
             )
             SELECT max(
                 coalesce((SELECT json_extract(current, '$.at_ms') FROM sample), 0),
                 coalesce((SELECT json_extract(pending, '$.previous.at_ms') FROM sample), 0),
                 coalesce((SELECT json_extract(pending, '$.last_write.latest_ms') FROM sample), 0),
                 coalesce((SELECT json_extract(pending, '$.last_write.at_ms') FROM sample), 0),
                 coalesce((SELECT json_extract(pending, '$.interrupted_start.latest_ms') FROM sample), 0),
                 coalesce((SELECT max(at_ms) FROM journal WHERE seq >= coalesce(
                     (SELECT json_extract(current, '$.through') FROM sample), 0)), 0)
             )",
            [],
            |row| row.get(0),
        )?;
        Ok(ceiling as u64)
    }

    /// For local diagnostics. Read the current heartbeat without opening
    /// a new session or acknowledging an interrupted operation.
    pub fn last_checkpoint(&self) -> Result<Option<RigCheckpoint>, StoreError> {
        let db = self.db.lock().unwrap_or_else(|p| p.into_inner());
        let data: Option<String> = db
            .query_row("SELECT current FROM rig_checkpoint WHERE id=1", [], |r| {
                r.get(0)
            })
            .optional()?;
        data.map(|data| {
            serde_json::from_str(&data).map_err(|source| StoreError::Decode { seq: 0, source })
        })
        .transpose()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use capture_types::{CommandActor, DeviceCommand, DeviceId, Outcome};

    fn start(db: &Journal) -> RigCheckpoint {
        let row = db
            .append(
                None,
                JournalRecord::Started {
                    version: "test".into(),
                },
            )
            .unwrap();
        RigCheckpoint {
            version: 1,
            uptime_seconds: None,
            session: row.seq.to_string(),
            setup: "west".into(),
            first_seq: row.seq,
            started_ms: row.at_ms,
            through: row.seq,
            at_ms: row.at_ms,
            clean: false,
            devices: vec![],
            shutters: vec![],
            runs: vec![],
            plan: None,
        }
    }

    #[test]
    fn a_mount_cannot_take_a_clock_earlier_than_a_sample_or_late_event() {
        let db = Journal::in_memory().unwrap();
        assert_eq!(db.mount_clock_floor().unwrap(), 0);
        let mut sample = start(&db);
        let later = sample.at_ms + 60_000;
        sample.at_ms = later;
        db.begin_checkpoint(&sample).unwrap();
        assert_eq!(db.mount_clock_floor().unwrap(), later);
        let issued = issue(&db, &DeviceId::new("camera"));
        db.db
            .lock()
            .unwrap()
            .execute(
                "UPDATE journal SET at_ms=?1 WHERE seq=?2",
                [(later + 10) as i64, issued as i64],
            )
            .unwrap();
        let another = start(&db);
        assert_eq!(db.mount_clock_floor().unwrap(), later + 10);
        db.begin_checkpoint(&another).unwrap();
        assert_eq!(db.mount_clock_floor().unwrap(), later + 10);
    }

    fn issue(db: &Journal, camera: &DeviceId) -> u64 {
        db.append(
            Some(camera),
            JournalRecord::CommandIssued {
                command: DeviceCommand::look(1.),
                actor: None,
            },
        )
        .unwrap()
        .seq
    }

    #[test]
    fn between_commands_the_last_open_task_stays_with_the_original_session() {
        use capture_types::{
            AutofocusRequest, GuideRequest, GuideSettings, PolarAlignment, PolarRequest, PolarStage,
        };
        let db = Journal::in_memory().unwrap();
        let mut one = start(&db);
        db.begin_checkpoint(&one).unwrap();
        let focus = db
            .append(
                None,
                JournalRecord::AutofocusStarted {
                    backlash: None,
                    reason: None,
                    focuser: DeviceId::new("focus"),
                    position: 7341,
                    request: AutofocusRequest {
                        camera: DeviceId::new("main"),
                        seconds: 1.,
                        step: 60,
                        side: 4,
                        save: false,
                    },
                },
            )
            .unwrap();
        let guide = db
            .append(
                None,
                JournalRecord::GuidingStarted {
                    request: GuideRequest {
                        settings: GuideSettings::new(DeviceId::new("guide"), 1.),
                        recalibrate: false,
                    },
                    mount: DeviceId::new("mount"),
                },
            )
            .unwrap();
        let polar = |stage| {
            db.append(
                None,
                JournalRecord::PolarAlignment {
                    polar: Box::new(PolarAlignment {
                        request: PolarRequest {
                            camera: DeviceId::new("main"),
                            seconds: 2.,
                            step_degrees: 5.,
                        },
                        mount: DeviceId::new("mount"),
                        started_at_ms: guide.at_ms,
                        measured_at_ms: None,
                        stage,
                        solves: 0,
                        before: None,
                        current: None,
                    }),
                },
            )
            .unwrap()
        };
        polar(PolarStage::Slewing { point: 2 });
        let latest = polar(PolarStage::Solving { point: 2 });
        // An idle device and a clean shutdown cannot close an open task.
        one.clean = true;
        db.save_checkpoint(&one, false).unwrap();
        let two = start(&db);
        // Startup reports the abandoned task before it loads the checkpoint.
        polar(PolarStage::Failed {
            reason: "Daemon stopped".into(),
        });
        let incident = db.begin_checkpoint(&two).unwrap().unwrap();
        assert!(incident.interrupted.is_empty());
        let items = incident.tasks;
        assert_eq!(
            items.iter().map(|t| t.seq).collect::<Vec<_>>(),
            [latest.seq, guide.seq, focus.seq]
        );
        assert_eq!(items[0].started_at_ms, guide.at_ms);
        assert_eq!(items[0].at_ms, latest.at_ms);
        assert_eq!(items[1].camera.0, "guide");
        assert_eq!(
            items[2].task,
            RecoveryTask::Autofocus {
                start_position: 7341
            }
        );
        let three = start(&db);
        let again = db.begin_checkpoint(&three).unwrap().unwrap();
        assert_eq!(again.tasks, items);
        db.save_checkpoint(&three, true).unwrap();
        let four = start(&db);
        assert!(
            db.begin_checkpoint(&four)
                .unwrap()
                .unwrap()
                .tasks
                .is_empty()
        );
    }

    #[test]
    fn a_finished_task_and_a_closed_polar_report_do_not_reopen_review() {
        use capture_types::{
            Centering, CenteringRequest, CenteringStage, PolarAlignment, PolarRequest, PolarStage,
        };
        let db = Journal::in_memory().unwrap();
        let one = start(&db);
        db.begin_checkpoint(&one).unwrap();
        let request: CenteringRequest = serde_json::from_str(
            r#"{"camera":"main","on":{"ra_hours":1,"dec_degrees":3,"seconds":1}}"#,
        )
        .unwrap();
        let mount = DeviceId::new("mount");
        let at = db
            .append(
                None,
                JournalRecord::CenteringStarted {
                    request: request.clone(),
                    mount: mount.clone(),
                },
            )
            .unwrap();
        let open = tasks(&db.db.lock().unwrap(), one.first_seq, at.seq + 1).unwrap();
        assert_eq!(open[0].task, RecoveryTask::Centering {});
        db.append(
            None,
            JournalRecord::CenteringFinished {
                centering: Box::new(Centering {
                    request,
                    mount: mount.clone(),
                    started_at_ms: at.at_ms,
                    looks: vec![],
                    stage: CenteringStage::Failed {
                        reason: "No solution".into(),
                    },
                }),
            },
        )
        .unwrap();
        db.append(
            None,
            JournalRecord::PolarAlignment {
                polar: Box::new(PolarAlignment {
                    request: PolarRequest {
                        camera: DeviceId::new("main"),
                        seconds: 2.,
                        step_degrees: 5.,
                    },
                    mount,
                    started_at_ms: at.at_ms,
                    measured_at_ms: None,
                    stage: PolarStage::Stopped {},
                    solves: 0,
                    before: None,
                    current: None,
                }),
            },
        )
        .unwrap();
        let two = start(&db);
        assert!(db.begin_checkpoint(&two).unwrap().unwrap().tasks.is_empty());
    }

    #[test]
    fn a_second_crash_keeps_the_original_evidence_and_rejects_delayed_writers() {
        let db = Journal::in_memory().unwrap();
        let mut one = start(&db);
        assert_eq!(db.begin_checkpoint(&one).unwrap(), None);
        let camera = DeviceId::new("main");
        let first = issue(&db, &camera);
        one.through = first;
        db.save_checkpoint(&one, false).unwrap();
        let two = start(&db);
        let before = db.begin_checkpoint(&two).unwrap().unwrap();
        assert_eq!(before.previous, one);
        assert_eq!(before.interrupted[0].issued, first);
        assert_eq!(before.restarts, 1);
        assert!(matches!(
            db.save_checkpoint(&one, true),
            Err(StoreError::StaleSession)
        ));
        let second = issue(&db, &DeviceId::new("guide"));
        let mut three = start(&db);
        let again = db.begin_checkpoint(&three).unwrap().unwrap();
        assert_eq!(again.previous, one);
        assert_eq!(again.restarts, 2);
        assert_eq!(
            again
                .interrupted
                .iter()
                .map(|i| i.issued)
                .collect::<Vec<_>>(),
            [second, first]
        );
        db.save_checkpoint(&three, true).unwrap();
        three.clean = true;
        db.save_checkpoint(&three, false).unwrap();
        three.clean = false;
        assert!(matches!(
            db.save_checkpoint(&three, false),
            Err(StoreError::StaleSession)
        ));
        let four = start(&db);
        let clean = db.begin_checkpoint(&four).unwrap().unwrap();
        assert!(clean.previous.clean);
        assert!(clean.interrupted.is_empty());
        assert_eq!(clean.restarts, 1);
        assert_eq!(db.last_checkpoint().unwrap(), Some(four));
    }

    #[test]
    fn an_unresolved_restart_or_later_cooler_instruction_invalidates_cooling() {
        let db = Journal::in_memory().unwrap();
        let one = start(&db);
        db.begin_checkpoint(&one).unwrap();
        assert_eq!(db.cooling_baseline().unwrap(), Some(one));
        let two = start(&db);
        db.begin_checkpoint(&two).unwrap();
        assert!(db.cooling_baseline().unwrap().is_none());
        db.save_checkpoint(&two, true).unwrap();
        assert_eq!(db.cooling_baseline().unwrap(), Some(two));
        db.append(
            Some(&DeviceId::new("main")),
            JournalRecord::CommandIssued {
                command: DeviceCommand::CoolerOff {},
                actor: None,
            },
        )
        .unwrap();
        assert!(db.cooling_baseline().unwrap().is_none());
    }

    #[test]
    fn the_last_write_is_separate_from_clock_order_and_recovery_traffic() {
        let db = Journal::in_memory().unwrap();
        let one = start(&db);
        db.begin_checkpoint(&one).unwrap();
        let camera = DeviceId::new("camera");
        let intent = issue(&db, &camera);
        let future = one.at_ms + 300_000;
        db.db
            .lock()
            .unwrap()
            .execute(
                "UPDATE journal SET at_ms=?1 WHERE seq=?2",
                params![future as i64, intent as i64],
            )
            .unwrap();
        let later = issue(&db, &camera);
        let two = start(&db);
        assert!(db.cooling_baseline().unwrap().is_none());
        let _new_intent = issue(&db, &camera);
        let origin = db.begin_checkpoint(&two).unwrap().unwrap();
        let last = origin.last_write.unwrap();
        assert_eq!(last.seq, later);
        assert_eq!(last.latest_ms, future);
        assert!(last.at_ms < future);
        let next = db.begin_checkpoint(&start(&db)).unwrap().unwrap();
        assert_eq!(next.last_write, Some(last));
    }

    #[test]
    fn a_crash_during_driver_startup_counts_even_before_the_first_heartbeat() {
        let db = Journal::in_memory().unwrap();
        let one = start(&db);
        db.begin_checkpoint(&one).unwrap();
        let lost = start(&db);
        assert_eq!(db.cooling_baseline().unwrap(), Some(one.clone()));
        let new = start(&db);
        assert_eq!(db.cooling_baseline().unwrap(), None);
        let origin = db.begin_checkpoint(&new).unwrap().unwrap();
        assert_eq!(origin.previous, one);
        assert_eq!(origin.restarts, 2);
        assert_eq!(
            origin.interrupted_start.as_ref().unwrap().seq,
            lost.first_seq
        );
        let next = db.begin_checkpoint(&start(&db)).unwrap().unwrap();
        assert_eq!(next.restarts, 3);
        assert_eq!(next.interrupted_start, origin.interrupted_start);
    }

    #[test]
    fn a_failed_commit_cannot_claim_to_have_verified_equipment() {
        let db = Journal::in_memory().unwrap();
        let original = start(&db);
        db.begin_checkpoint(&original).unwrap();
        let next = start(&db);
        db.begin_checkpoint(&next).unwrap();
        let decision = RecoveryDecision {
            session: next.session.clone(),
            previous_at_ms: original.at_ms,
            phase: RecoveryPhase::Verified,
            notes: vec![],
            actor: None,
            accepted: false,
        };
        db.db
            .lock()
            .unwrap()
            .execute_batch(
                "CREATE TEMP TRIGGER fail_update BEFORE UPDATE ON rig_checkpoint
             BEGIN SELECT RAISE(ABORT,'write failed'); END;",
            )
            .unwrap();
        assert!(db.decide_recovery(&next, decision.clone()).is_err());
        assert!(db.last_of("recovery").unwrap().is_none());
        db.db
            .lock()
            .unwrap()
            .execute_batch("DROP TRIGGER fail_update")
            .unwrap();
        let entry = db.decide_recovery(&next, decision.clone()).unwrap();
        assert_eq!(db.last_of("recovery").unwrap(), Some(entry));
        assert!(db.decide_recovery(&next, decision).is_err());
        assert_eq!(
            db.begin_checkpoint(&start(&db)).unwrap().unwrap().previous,
            next
        );
    }

    #[test]
    fn classify_unfinished_commands_after_receipts_are_recovered() {
        let db = Journal::in_memory().unwrap();
        db.begin_checkpoint(&start(&db)).unwrap();
        let camera = DeviceId::new("camera");
        let saved = issue(&db, &camera);
        let missing = issue(&db, &camera);
        for outcome in [
            Outcome::Done,
            Outcome::Aborted {
                reason: "operator".into(),
            },
            Outcome::Uncertain {
                reason: "lost reply".into(),
            },
        ] {
            let issued = issue(&db, &camera);
            db.append(
                Some(&camera),
                JournalRecord::CommandFinished {
                    issued,
                    outcome,
                    measurements: None,
                },
            )
            .unwrap();
        }
        let roof = db
            .append(
                None,
                JournalRecord::RoofOpening {
                    roof: "Roof".into(),
                    actor: CommandActor::default(),
                },
            )
            .unwrap()
            .seq;
        let mut next = start(&db);
        // Simulate a prepared image recovered after the old daemon died.
        next.through = db
            .append(
                Some(&camera),
                JournalRecord::FrameSaved {
                    issued: saved,
                    frame: None,
                    file: "one.fits".into(),
                    bytes: 64,
                    sha256: "1234".into(),
                },
            )
            .unwrap()
            .seq;
        let point = db.begin_checkpoint(&next).unwrap().unwrap();
        assert_eq!(point.interrupted.len(), 3);
        assert_eq!(point.interrupted[0].action, RigAction::OpenRoof);
        assert_eq!(point.interrupted[0].issued, roof);
        assert_eq!(point.interrupted[1].action, RigAction::Expose);
        assert_eq!(point.interrupted[2].issued, missing);
        assert!(!point.interrupted.iter().any(|i| i.issued == saved));
    }

    #[test]
    fn only_the_unfinished_dome_session_survives_a_crash() {
        let db = Journal::in_memory().unwrap();
        let one = start(&db);
        db.begin_checkpoint(&one).unwrap();
        use capture_types::DomePhase::*;
        for phase in [Starting, Following, Stopping, Off, Starting, Following] {
            db.append(
                None,
                JournalRecord::DomeFollow {
                    dome: "North".into(),
                    controller: "dome-key".into(),
                    phase,
                    actor: CommandActor::default(),
                    problem: None,
                },
            )
            .unwrap();
        }
        let origin = db.begin_checkpoint(&start(&db)).unwrap().unwrap();
        assert_eq!(origin.interrupted.len(), 1);
        assert_eq!(origin.interrupted[0].action, RigAction::DomeFollow);
        db.append(
            None,
            JournalRecord::DomeFollow {
                dome: "North".into(),
                controller: "dome-key".into(),
                phase: Off,
                actor: CommandActor::default(),
                problem: None,
            },
        )
        .unwrap();
        let next = db.begin_checkpoint(&start(&db)).unwrap().unwrap();
        assert!(next.interrupted.is_empty());
    }

    #[test]
    fn an_acknowledged_save_without_a_receipt_is_still_unfinished() {
        let db = Journal::in_memory().unwrap();
        db.begin_checkpoint(&start(&db)).unwrap();
        let camera = DeviceId::new("main");
        let mut command = DeviceCommand::look(2.);
        if let DeviceCommand::Expose { save, .. } = &mut command {
            *save = true;
        }
        let issued = db
            .append(
                Some(&camera),
                JournalRecord::CommandIssued {
                    command,
                    actor: None,
                },
            )
            .unwrap()
            .seq;
        db.append(
            Some(&camera),
            JournalRecord::CommandFinished {
                issued,
                outcome: Outcome::Done,
                measurements: None,
            },
        )
        .unwrap();
        let point = db.begin_checkpoint(&start(&db)).unwrap().unwrap();
        assert_eq!(point.interrupted.len(), 1);
        assert_eq!(point.interrupted[0].issued, issued);
    }

    #[test]
    fn remember_legacy_commands_and_do_not_guess_an_equipment_identity() {
        let db = Journal::in_memory().unwrap();
        let old = start(&db);
        let issued = issue(&db, &DeviceId::new("main"));
        let point = db.begin_checkpoint(&start(&db)).unwrap().unwrap();
        assert_eq!(point.previous.first_seq, old.first_seq);
        assert_eq!(point.previous.setup, "");
        assert_eq!(point.interrupted[0].issued, issued);
        assert!(!point.previous.clean);
        assert!(point.incomplete);
    }

    #[test]
    fn quarantine_a_broken_sample_and_keep_future_versions_untouched() {
        let db = Journal::in_memory().unwrap();
        db.begin_checkpoint(&start(&db)).unwrap();
        db.db
            .lock()
            .unwrap()
            .execute("UPDATE rig_checkpoint SET current='broken'", [])
            .unwrap();
        db.append(None, JournalRecord::Stopping {}).unwrap();
        let second = start(&db);
        let incident = db.begin_checkpoint(&second).unwrap().unwrap();
        assert!(incident.incomplete);
        assert!(!incident.previous.clean, "a damaged sample requires review");
        let count: i64 = db
            .db
            .lock()
            .unwrap()
            .query_row("SELECT count(*) FROM damaged_checkpoints", [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, 1);
        db.db
            .lock()
            .unwrap()
            .execute(
                "UPDATE rig_checkpoint SET current=json_set(current,'$.version',109)",
                [],
            )
            .unwrap();
        let three = start(&db);
        assert!(matches!(
            db.begin_checkpoint(&three),
            Err(StoreError::NewerCheckpoint)
        ));
        assert_eq!(db.last_checkpoint().unwrap().unwrap().version, 109);
    }
}
