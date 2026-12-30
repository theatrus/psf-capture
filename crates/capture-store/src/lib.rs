//! The journal: what the rig did, in order, written before it acts.
//!
//! A SQLite database in WAL mode, one row per [`JournalEntry`]. The
//! sequence number is SQLite's row ID, so it keeps rising across restarts.
//! Every write is committed before [`Journal::append`] returns; a device
//! command is sent only after its intent is written.
//!
//! Phase 0 keeps every entry. Bounding the event history, and the tables
//! for operations, captures and autofocus runs, come with the features
//! that write them.

mod checkpoint;
mod retention;
mod service;
mod uploads;
pub use checkpoint::CheckpointFile;

use capture_types::{DeviceId, FrameAnalysis, FrameSolve, JournalEntry, JournalRecord};
use rusqlite::{Connection, OptionalExtension, Params, params};
use std::path::Path;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

/// The schema this code writes, kept in SQLite's `user_version`.
const SCHEMA_VERSION: i64 = 1;

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error(
        "The journal does not match the installed rig. Check the data disk and service settings."
    )]
    WrongJournal,
    #[error("The checkpoint belongs to a different or closed rig session")]
    StaleSession,
    #[error("This rig checkpoint requires a newer Capture version")]
    NewerCheckpoint,
    #[error("This exposure has no pending write")]
    NoWrite,
    #[error("journal database: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("journal entry {seq} does not read back: {source}")]
    Decode { seq: u64, source: serde_json::Error },
    #[error(
        "the journal was written by a newer PSF Capture (schema {0}, this one writes {SCHEMA_VERSION})"
    )]
    NewerSchema(i64),
}

/// A reserved write. `prepared` is set only once the complete bytes and
/// checksum have been flushed. Only a final frame_saved is a receipt.
pub struct PendingFrame {
    pub issued: u64,
    pub camera: DeviceId,
    pub temporary: String,
    pub prepared: Option<JournalRecord>,
}

pub struct Journal {
    db: Mutex<Connection>,
}

impl Journal {
    /// Opens the journal at `path`, creating it if needed.
    pub fn open(path: &Path) -> Result<Self, StoreError> {
        Self::persistent(Connection::open(path)?)
    }

    fn persistent(db: Connection) -> Result<Self, StoreError> {
        db.pragma_update(None, "journal_mode", "WAL")?;
        db.pragma_update(None, "synchronous", "FULL")?;
        Self::init(db)
    }

    /// A journal that lives only as long as the process, for tests and
    /// dry runs.
    pub fn in_memory() -> Result<Self, StoreError> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(db: Connection) -> Result<Self, StoreError> {
        let version: i64 = db.pragma_query_value(None, "user_version", |r| r.get(0))?;
        if version > SCHEMA_VERSION {
            return Err(StoreError::NewerSchema(version));
        }
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS journal (
                 seq INTEGER PRIMARY KEY AUTOINCREMENT,
                 at_ms INTEGER NOT NULL,
                 device TEXT,
                 kind TEXT NOT NULL,
                 record TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS rig_checkpoint (
                 id INTEGER PRIMARY KEY CHECK (id = 1),
                 session TEXT NOT NULL,
                 current TEXT NOT NULL,
                 pending TEXT
             );
             CREATE TABLE IF NOT EXISTS damaged_checkpoints (
                 id INTEGER PRIMARY KEY,
                 found_ms INTEGER NOT NULL,
                 current TEXT NOT NULL,
                 pending TEXT
             );
             CREATE INDEX IF NOT EXISTS command_outcome ON journal(json_extract(record, '$.issued'))
                 WHERE kind = 'command_finished';
             CREATE INDEX IF NOT EXISTS latest_run_camera ON journal(
                 json_extract(record, '$.run.request.camera'), seq)
                 WHERE kind = 'exposure_run';
             CREATE INDEX IF NOT EXISTS journal_device ON journal (device, seq);
             CREATE INDEX IF NOT EXISTS journal_kind ON journal (kind, seq);
             CREATE INDEX IF NOT EXISTS focus_files ON journal (json_extract(record,'$.change.run'),seq)
                 WHERE kind = 'focus_files';
             CREATE INDEX IF NOT EXISTS routine_id ON journal (json_extract(record,'$.run.id'),seq)
                 WHERE kind = 'routine_progress';
             CREATE INDEX IF NOT EXISTS session_routine ON journal
                 (json_extract(record,'$.run.session_ms'),json_extract(record,'$.run.camera'),json_extract(record,'$.run.hook'),seq)
                 WHERE kind = 'routine_progress';
             CREATE INDEX IF NOT EXISTS measured_setup ON journal
                 (json_extract(record,'$.measurements.setup'), seq)
                 WHERE kind IN ('command_finished','step_measured')
                    AND json_extract(record,'$.measurements.setup') IS NOT NULL;
             CREATE INDEX IF NOT EXISTS saved_id ON journal (json_extract(record,'$.issued'))
                 WHERE kind = 'frame_saved';
             CREATE INDEX IF NOT EXISTS saved_run ON journal (device, json_extract(record,'$.frame.run_frame[0]'))
                 WHERE kind = 'frame_saved';
             CREATE TABLE IF NOT EXISTS frame_writes (
                 issued INTEGER PRIMARY KEY,
                 camera TEXT UNIQUE NOT NULL,
                 temporary TEXT NOT NULL DEFAULT '',
                 prepared TEXT
             );
             CREATE TRIGGER IF NOT EXISTS finish_write AFTER INSERT ON journal
                 WHEN NEW.kind IN ('frame_saved', 'frame_interrupted')
                 BEGIN
                    DELETE FROM frame_writes WHERE issued = json_extract(NEW.record,'$.issued')
                        AND camera = NEW.device;
                 END;
             CREATE INDEX IF NOT EXISTS capture_file ON journal(json_extract(record,'$.file'))
                 WHERE kind='frame_saved';
             CREATE INDEX IF NOT EXISTS plan_file ON journal(json_extract(record,'$.file'))
                 WHERE kind='plan_frame';
             CREATE UNIQUE INDEX IF NOT EXISTS frame_upload ON journal(json_extract(record,'$.issued'))
                 WHERE kind='frame_uploaded';
             CREATE INDEX IF NOT EXISTS copy_change ON journal(json_extract(record,'$.issued'),seq)
                 WHERE kind='local_copy';
             CREATE INDEX IF NOT EXISTS upload_by_device ON journal(device,seq)
                 WHERE kind='frame_uploaded';
             CREATE TABLE IF NOT EXISTS frame_findings (
                 issued INTEGER PRIMARY KEY,
                 analysis TEXT,
                 solve TEXT
             );",
        )?;
        db.pragma_update(None, "user_version", SCHEMA_VERSION)?;
        Ok(Self { db: Mutex::new(db) })
    }

    /// Writes one entry and returns it with its sequence number.
    pub fn append(
        &self,
        device: Option<&DeviceId>,
        record: JournalRecord,
    ) -> Result<JournalEntry, StoreError> {
        let db = self.db.lock().unwrap_or_else(|p| p.into_inner());
        Self::append_to(&db, device, record)
    }

    fn append_to(
        db: &Connection,
        device: Option<&DeviceId>,
        record: JournalRecord,
    ) -> Result<JournalEntry, StoreError> {
        let at_ms = now_ms();
        let body = serde_json::to_string(&record).expect("journal records serialize");
        let kind = kind_of(&body);
        db.execute(
            "INSERT INTO journal (at_ms, device, kind, record) VALUES (?1, ?2, ?3, ?4)",
            params![at_ms as i64, device.map(|d| d.0.as_str()), kind, body],
        )?;
        let seq = db.last_insert_rowid() as u64;
        Ok(JournalEntry {
            seq,
            at_ms,
            device: device.cloned(),
            record,
        })
    }

    /// Entries before `before` (or the newest), newest first, at most
    /// `limit`.
    pub fn recent(
        &self,
        before: Option<u64>,
        limit: usize,
    ) -> Result<Vec<JournalEntry>, StoreError> {
        let before = before.map_or(i64::MAX, |b| b as i64);
        self.read(
            "SELECT seq, at_ms, device, record FROM journal WHERE seq < ?1 ORDER BY seq DESC LIMIT ?2",
            params![before, limit as i64],
        )
    }

    /// Saved frames for one camera or the whole rig. A confirmed cleanup
    /// hides retired frames here and keeps their journal receipts. The page cursor
    /// is the journal sequence of the save, as for the journal itself.
    pub fn captures(
        &self,
        camera: Option<&DeviceId>,
        before: Option<u64>,
        limit: usize,
    ) -> Result<Vec<JournalEntry>, StoreError> {
        self.read(
            "SELECT seq, at_ms, device, record FROM journal WHERE kind = 'frame_saved'
             AND (?1 IS NULL OR device = ?1) AND seq < ?2
             AND json_extract(record,'$.issued') NOT IN (
                SELECT gone.value FROM journal j, json_each(j.record,'$.change.removed') gone
                WHERE j.kind='focus_files' AND gone.type='integer'
             )
             AND NOT EXISTS (SELECT 1 FROM journal AS c WHERE c.kind='local_copy'
                AND json_extract(c.record,'$.issued')=json_extract(journal.record,'$.issued')
                AND json_extract(c.record,'$.action') IN ('removed','missing'))
             ORDER BY seq DESC LIMIT ?3",
            params![
                camera.map(|c| &c.0),
                before.unwrap_or(i64::MAX as u64).min(i64::MAX as u64) as i64,
                limit as i64
            ],
        )
    }

    pub fn capture(&self, issued: u64) -> Result<Option<JournalEntry>, StoreError> {
        if issued > i64::MAX as u64 {
            return Ok(None);
        }
        Ok(self
            .read(
                "SELECT seq, at_ms, device, record FROM journal WHERE kind = 'frame_saved'
             AND json_extract(record,'$.issued') = ?1 LIMIT 1",
                [issued as i64],
            )?
            .pop())
    }

    /// Reserve one writer per camera. A deadline cannot release this slot.
    pub fn begin_frame(&self, camera: &DeviceId, issued: u64) -> Result<(), StoreError> {
        let db = self.db.lock().unwrap_or_else(|p| p.into_inner());
        db.execute(
            "INSERT INTO frame_writes (issued, camera) VALUES (?1, ?2)",
            params![issued as i64, camera.0],
        )?;
        Ok(())
    }

    /// Journal the temporary name before writing and the receipt before publication.
    pub fn stage_frame(
        &self,
        issued: u64,
        temporary: &str,
        receipt: Option<&JournalRecord>,
    ) -> Result<(), StoreError> {
        let db = self.db.lock().unwrap_or_else(|p| p.into_inner());
        let prepared =
            receipt.map(|r| serde_json::to_string(r).expect("journal records serialize"));
        if db.execute(
            "UPDATE frame_writes SET temporary=?1, prepared=?2 WHERE issued=?3",
            params![temporary, prepared, issued as i64],
        )? != 1
        {
            return Err(StoreError::NoWrite);
        }
        Ok(())
    }

    pub fn writing(&self, camera: &DeviceId) -> Result<bool, StoreError> {
        let db = self.db.lock().unwrap_or_else(|p| p.into_inner());
        Ok(db.query_row(
            "SELECT EXISTS(SELECT 1 FROM frame_writes WHERE camera=?1)",
            [&camera.0],
            |r| r.get(0),
        )?)
    }

    pub fn pending_frames(&self) -> Result<Vec<PendingFrame>, StoreError> {
        let db = self.db.lock().unwrap_or_else(|p| p.into_inner());
        let mut stmt = db
            .prepare("SELECT issued,camera,temporary,prepared FROM frame_writes ORDER BY issued")?;
        let mut rows = stmt.query([])?;
        let mut result = Vec::new();
        while let Some(row) = rows.next()? {
            let issued = row.get::<_, i64>(0)? as u64;
            let prepared = row
                .get::<_, Option<String>>(3)?
                .map(|body| {
                    serde_json::from_str(&body).map_err(|source| StoreError::Decode {
                        seq: issued,
                        source,
                    })
                })
                .transpose()?;
            result.push(PendingFrame {
                issued,
                camera: DeviceId(row.get(1)?),
                temporary: row.get(2)?,
                prepared,
            });
        }
        Ok(result)
    }

    /// The owner checks again when a queued exposure reaches the camera.
    /// A previous worker may have finished since the run task resumed.
    pub fn run_receipt(
        &self,
        camera: &DeviceId,
        (started, position): (u64, u64),
    ) -> Result<Option<capture_types::FrameSummary>, StoreError> {
        let entries = self.read("SELECT seq, at_ms, device, record FROM journal
            WHERE kind='frame_saved' AND device=?1 AND json_extract(record,'$.frame.run_frame[0]')=?2
            AND json_extract(record,'$.frame.run_frame[1]')=?3 LIMIT 1",
            params![camera.0, started as i64, position as i64])?;
        Ok(entries.into_iter().find_map(|entry| match entry.record {
            JournalRecord::FrameSaved { frame, .. } => frame.map(|f| *f),
            _ => None,
        }))
    }

    /// Read only the positions belonging to this run, including a write
    /// committed after a timeout or just before the daemon stopped.
    pub fn saved_positions(
        &self,
        camera: &DeviceId,
        started: u64,
        after: u64,
    ) -> Result<Vec<u64>, StoreError> {
        let db = self.db.lock().unwrap_or_else(|p| p.into_inner());
        let mut stmt = db.prepare(
            "SELECT DISTINCT json_extract(record,'$.frame.run_frame[1]') AS position
            FROM journal WHERE kind='frame_saved' AND device=?1
            AND json_extract(record,'$.frame.run_frame[0]')=?2
            AND json_extract(record,'$.frame.run_frame[1]')>?3 ORDER BY position",
        )?;
        let rows = stmt.query_map(params![camera.0, started as i64, after as i64], |r| {
            Ok(r.get::<_, i64>(0)? as u64)
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// A solver can finish well after another exposure. Keep both results
    /// by command ID without sending star lists through the journal stream.
    pub fn save_findings(
        &self,
        issued: u64,
        analysis: Option<&FrameAnalysis>,
        solve: Option<&FrameSolve>,
    ) -> Result<(), StoreError> {
        let db = self.db.lock().unwrap_or_else(|e| e.into_inner());
        db.execute(
            "INSERT INTO frame_findings (issued, analysis, solve) VALUES (?1, ?2, ?3)
             ON CONFLICT(issued) DO UPDATE SET
             analysis = COALESCE(excluded.analysis, analysis), solve = COALESCE(excluded.solve, solve)",
            params![issued as i64, analysis.map(|a| serde_json::to_string(a).expect("analysis serializes")), solve.map(|s| serde_json::to_string(s).expect("solve serializes"))],
        )?;
        Ok(())
    }

    pub fn findings(
        &self,
        issued: u64,
    ) -> Result<(Option<FrameAnalysis>, Option<FrameSolve>), StoreError> {
        let db = self.db.lock().unwrap_or_else(|e| e.into_inner());
        let row = db
            .query_row(
                "SELECT analysis, solve FROM frame_findings WHERE issued = ?1",
                [issued as i64],
                |r| {
                    Ok((
                        r.get::<_, Option<String>>(0)?,
                        r.get::<_, Option<String>>(1)?,
                    ))
                },
            )
            .optional()?;
        let Some((analysis, solve)) = row else {
            return Ok((None, None));
        };
        let decode = |source| StoreError::Decode {
            seq: issued,
            source,
        };
        Ok((
            analysis
                .as_deref()
                .map(serde_json::from_str)
                .transpose()
                .map_err(decode)?,
            solve
                .as_deref()
                .map(serde_json::from_str)
                .transpose()
                .map_err(decode)?,
        ))
    }

    /// Start and finish belong to a session, not to each Resume.
    pub fn session_routine(
        &self,
        camera: &DeviceId,
        started_at_ms: u64,
        end: bool,
    ) -> Result<Option<JournalEntry>, StoreError> {
        let hook = if end { "session_end" } else { "session_start" };
        Ok(self
            .read(
                "SELECT seq,at_ms,device,record FROM journal WHERE kind='routine_progress'
             AND json_extract(record,'$.run.session_ms')=?1
             AND json_extract(record,'$.run.camera')=?2 AND json_extract(record,'$.run.hook')=?3
             ORDER BY seq DESC LIMIT 1",
                params![started_at_ms as i64, camera.0, hook],
            )?
            .pop())
    }

    /// Return recent results and *all* unacknowledged interruptions.
    /// A busy second camera cannot displace a crashed routine from recovery.
    pub fn latest_routines(&self, limit: usize) -> Result<Vec<JournalEntry>, StoreError> {
        self.read(
            "WITH latest AS (
                SELECT MAX(seq) AS last FROM journal WHERE kind='routine_progress'
                GROUP BY json_extract(record,'$.run.id')
             )
             SELECT seq,at_ms,device,record FROM journal WHERE seq IN (SELECT last FROM latest)
             AND (seq IN (SELECT last FROM latest ORDER BY last DESC LIMIT ?1)
                OR (json_extract(record,'$.run.stage.stage') IN ('running','cancelling','interrupted')
                    AND json_extract(record,'$.run.acknowledged_by') IS NULL))
             ORDER BY seq DESC",
            params![limit as i64],
        )
    }

    /// The last change to each named sequence, including deletions.
    /// No history cutoff. A sequence may predate years of captures.
    pub fn sequence_changes(&self) -> Result<Vec<JournalEntry>, StoreError> {
        self.read(
            "SELECT seq, at_ms, device, record FROM journal WHERE seq IN (
                SELECT MAX(seq) FROM journal WHERE kind = 'sequence_changed'
                GROUP BY json_extract(record, '$.name')
             )",
            [],
        )
    }

    /// Only terminal sweeps with a dedicated folder enter the storage index.
    pub fn focus_reports(
        &self,
        before: Option<u64>,
        limit: usize,
    ) -> Result<Vec<JournalEntry>, StoreError> {
        self.read(
            "SELECT seq,at_ms,device,record FROM journal
             WHERE kind='autofocus_finished' AND seq < ?1 AND json_extract(record,'$.run.folder') IS NOT NULL
             ORDER BY seq DESC LIMIT ?2",
            params![before.unwrap_or(i64::MAX as u64).min(i64::MAX as u64) as i64,limit as i64],
        )
    }

    /// File receipts must belong to this camera and the exact interval in
    /// which the autofocus claim was held. Check folder and type separately.
    pub fn focus_receipts(
        &self,
        report: u64,
        camera: &DeviceId,
    ) -> Result<Vec<JournalEntry>, StoreError> {
        self.read(
            "SELECT seq,at_ms,device,record FROM journal WHERE kind='frame_saved'
             AND device=?2 AND seq<?1 AND seq>(
                 SELECT max(seq) FROM journal WHERE kind='autofocus_started'
                 AND seq<?1 AND json_extract(record,'$.request.camera')=?2
             ) ORDER BY seq",
            params![report as i64, camera.0],
        )
    }

    /// Most recent protection or cleanup state. The report ID is unique
    /// even if two runs share a wall clock time.
    pub fn focus_file_change(&self, report: u64) -> Result<Option<JournalEntry>, StoreError> {
        Ok(self
            .read(
                "SELECT seq,at_ms,device,record FROM journal WHERE kind='focus_files'
             AND json_extract(record,'$.change.run')=?1 ORDER BY seq DESC LIMIT 1",
                [report as i64],
            )?
            .pop())
    }

    /// Last command sent to this device. Use the device index so an old
    /// focus reference can be invalidated even after a busy night.
    pub fn last_command(&self, device: &DeviceId) -> Result<Option<u64>, StoreError> {
        let db = self.db.lock().unwrap_or_else(|p| p.into_inner());
        let last: Option<i64> = db.query_row(
            "SELECT max(seq) FROM journal WHERE device = ?1 AND kind = 'command_issued'",
            params![device.0],
            |row| row.get(0),
        )?;
        Ok(last.map(|v| v as u64))
    }

    /// Only this mount's most recent owner can release a position check.
    pub fn mount_watch(
        &self,
        mount: &DeviceId,
        profile: &str,
    ) -> Result<Option<(u64, capture_types::MountWatch)>, StoreError> {
        let latest = self.read(
            "SELECT seq, at_ms, device, record FROM journal
             WHERE kind = 'mount_watch' AND device = ?1 AND json_extract(record,'$.profile') = ?2 ORDER BY seq DESC LIMIT 1",
            params![mount.0, profile],
        )?.pop();
        Ok(latest.and_then(|entry| match entry.record {
            JournalRecord::MountWatch { watch, .. } => Some((entry.at_ms, watch)),
            _ => None,
        }))
    }

    /// Read the latest recovery for this mount, regardless of newer events.
    pub fn home_check(
        &self,
        mount: &DeviceId,
        profile: &str,
    ) -> Result<Option<capture_types::HomeCheck>, StoreError> {
        let latest = self
            .read(
                "SELECT seq, at_ms, device, record FROM journal
             WHERE kind = 'home_checked' AND device = ?1 AND json_extract(record,'$.profile') = ?2 ORDER BY seq DESC LIMIT 1",
                params![mount.0, profile],
            )?
            .pop();
        Ok(match latest.map(|entry| entry.record) {
            Some(JournalRecord::HomeChecked { check, .. }) => check,
            _ => None,
        })
    }

    /// A busy camera cannot push another camera's active hold out of view.
    pub fn last_cloud(&self, camera: &DeviceId) -> Result<Option<JournalEntry>, StoreError> {
        Ok(self
            .read(
                "SELECT seq, at_ms, device, record FROM journal
             WHERE kind = 'cloud_changed' AND json_extract(record, '$.camera') = ?1
             ORDER BY seq DESC LIMIT 1",
                params![camera.0],
            )?
            .into_iter()
            .next())
    }

    /// Measurements from one equipment load. Query the partial index so
    /// reading an earlier night does not scan or decode all its frames.
    pub fn timings(
        &self,
        setup: u64,
        limit: usize,
    ) -> Result<(Vec<JournalEntry>, Option<u64>), StoreError> {
        let setup = setup.min(i64::MAX as u64) as i64;
        let entries = self.read(
            "SELECT seq, at_ms, device, record FROM journal
             WHERE kind IN ('command_finished','step_measured')
               AND json_extract(record,'$.measurements.setup') = ?1
             ORDER BY seq DESC LIMIT ?2",
            params![setup, limit as i64],
        )?;
        let db = self.db.lock().unwrap_or_else(|p| p.into_inner());
        let earlier = db.query_row(
            "SELECT MAX(json_extract(record,'$.measurements.setup')) FROM journal
             WHERE kind IN ('command_finished','step_measured')
               AND json_extract(record,'$.measurements.setup') < ?1",
            params![setup],
            |r| r.get::<_, Option<i64>>(0),
        )?;
        Ok((entries, earlier.map(|seq| seq as u64)))
    }

    /// One durable run cursor per camera, independent of activity on
    /// other cameras. Run entries use the embedded request's ID.
    pub fn latest_exposure_runs(&self) -> Result<Vec<JournalEntry>, StoreError> {
        self.read(
            "SELECT seq, at_ms, device, record FROM journal
             WHERE seq IN (SELECT MAX(seq) FROM journal WHERE kind = 'exposure_run'
                GROUP BY json_extract(record, '$.run.request.camera')) ORDER BY seq DESC",
            [],
        )
    }

    /// The newest entry of one kind, by the record's tag, such as
    /// `autofocus_finished`.
    pub fn last_of(&self, kind: &str) -> Result<Option<JournalEntry>, StoreError> {
        Ok(self.recent_of(kind, 1)?.into_iter().next())
    }

    /// The newest entries of one kind, newest first, at most `limit`.
    pub fn recent_of(&self, kind: &str, limit: usize) -> Result<Vec<JournalEntry>, StoreError> {
        self.read(
            "SELECT seq, at_ms, device, record FROM journal WHERE kind = ?1 ORDER BY seq DESC LIMIT ?2",
            params![kind, limit as i64],
        )
    }

    fn read(&self, query: &str, with: impl Params) -> Result<Vec<JournalEntry>, StoreError> {
        let db = self.db.lock().unwrap_or_else(|p| p.into_inner());
        Self::read_on(&db, query, with)
    }

    fn read_on(
        db: &Connection,
        query: &str,
        with: impl Params,
    ) -> Result<Vec<JournalEntry>, StoreError> {
        let mut statement = db.prepare_cached(query)?;
        let rows = statement.query_map(with, |r| {
            Ok((
                r.get::<_, i64>(0)? as u64,
                r.get::<_, i64>(1)? as u64,
                r.get::<_, Option<String>>(2)?,
                r.get::<_, String>(3)?,
            ))
        })?;
        let mut entries = Vec::new();
        for row in rows {
            let (seq, at_ms, device, body) = row?;
            let record =
                serde_json::from_str(&body).map_err(|source| StoreError::Decode { seq, source })?;
            entries.push(JournalEntry {
                seq,
                at_ms,
                device: device.map(DeviceId),
                record,
            });
        }
        Ok(entries)
    }

    /// The newest entry's sequence number, if any.
    pub fn last_seq(&self) -> Result<Option<u64>, StoreError> {
        let db = self.db.lock().unwrap_or_else(|p| p.into_inner());
        Ok(db
            .query_row("SELECT MAX(seq) FROM journal", [], |r| {
                r.get::<_, Option<i64>>(0)
            })
            .optional()?
            .flatten()
            .map(|s| s as u64))
    }
}

/// The record's tag, kept in its own column so the journal can be queried
/// by kind without parsing JSON.
fn kind_of(body: &str) -> String {
    serde_json::from_str::<serde_json::Value>(body)
        .ok()
        .and_then(|v| v.get("kind").and_then(|k| k.as_str()).map(str::to_owned))
        .unwrap_or_default()
}

/// UTC milliseconds shared by capture, the planner and the journal.
pub fn now_ms() -> u64 {
    #[cfg(feature = "simulated-time")]
    if let Some((start, at)) = *CLOCK.lock().unwrap_or_else(|p| p.into_inner()) {
        return start + at.elapsed().as_millis() as u64;
    }
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

// A dedicated test executable owns this process-wide wall clock. Leave
// Instant, device interrupts and all I/O timeouts on the real clock.
#[cfg(feature = "simulated-time")]
static CLOCK: std::sync::Mutex<Option<(u64, std::time::Instant)>> = std::sync::Mutex::new(None);

/// Advance the synthetic sky and all UTC deadlines together.
#[cfg(feature = "simulated-time")]
pub fn advance_to(ms: u64) {
    let mut clock = CLOCK.lock().unwrap_or_else(|p| p.into_inner());
    if let Some((start, at)) = *clock {
        assert!(
            ms >= start + at.elapsed().as_millis() as u64,
            "clock went backwards"
        );
    }
    *clock = Some((ms, std::time::Instant::now()));
}

#[cfg(test)]
mod tests {
    use super::*;
    use capture_types::{DeviceCommand, Outcome};

    #[test]
    fn entries_append_in_order_and_read_back_newest_first() {
        let journal = Journal::in_memory().unwrap();
        assert_eq!(journal.last_seq().unwrap(), None);
        assert_eq!(journal.last_of("started").unwrap(), None);
        let focuser = DeviceId::new("focuser");
        let started = journal
            .append(
                None,
                JournalRecord::Started {
                    version: "t".into(),
                },
            )
            .unwrap();
        let issued = journal
            .append(
                Some(&focuser),
                JournalRecord::CommandIssued {
                    command: DeviceCommand::MoveFocuser { position: 10 },
                    actor: None,
                },
            )
            .unwrap();
        let finished = journal
            .append(
                Some(&focuser),
                JournalRecord::CommandFinished {
                    measurements: None,
                    issued: issued.seq,
                    outcome: Outcome::Done,
                },
            )
            .unwrap();
        assert_eq!((started.seq, issued.seq, finished.seq), (1, 2, 3));
        assert!(started.at_ms > 1_700_000_000_000, "a real clock");

        let all = journal.recent(None, 10).unwrap();
        assert_eq!(all, vec![finished.clone(), issued.clone(), started.clone()]);
        assert_eq!(journal.recent(Some(3), 1).unwrap(), vec![issued]);
        assert_eq!(journal.recent_of("started", 5).unwrap(), vec![started]);
        assert_eq!(journal.last_seq().unwrap(), Some(3));
    }

    #[test]
    fn a_reopened_journal_keeps_counting() {
        let dir = std::env::temp_dir().join(format!("capture-store-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("journal.sqlite");
        let _ = std::fs::remove_file(&path);
        {
            let journal = Journal::open(&path).unwrap();
            journal.append(None, JournalRecord::Stopping {}).unwrap();
            journal.append(None, JournalRecord::Stopping {}).unwrap();
        }
        let journal = Journal::open(&path).unwrap();
        let next = journal.append(None, JournalRecord::Stopping {}).unwrap();
        assert_eq!(next.seq, 3);
        drop(journal);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_newer_schema_is_refused() {
        let db = Connection::open_in_memory().unwrap();
        db.pragma_update(None, "user_version", SCHEMA_VERSION + 1)
            .unwrap();
        assert!(matches!(Journal::init(db), Err(StoreError::NewerSchema(_))));
    }
}
