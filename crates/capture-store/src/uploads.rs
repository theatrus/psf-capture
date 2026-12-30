//! A matching Guard acknowledgement belongs to one saved managed light.
//! Queue membership and aggregate upload counters can never retire a file.
use super::{DeviceId, Journal, JournalEntry, JournalRecord, StoreError};
use capture_types::{ImageFormat, ImageType, UploadDestination};
use rusqlite::{OptionalExtension, TransactionBehavior, params};
use std::collections::BTreeMap;

impl Journal {
    /// Bind the remote confirmation and the original receipt before dequeuing.
    /// Retried requests preserve the first confirmation time.
    pub fn confirm_upload(
        &self,
        file: &str,
        bytes: u64,
        sha256: &str,
        destination: UploadDestination,
    ) -> Result<Option<JournalEntry>, StoreError> {
        if ImageFormat::of_capture(file) != Some(ImageFormat::Fits)
            || bytes == 0
            || sha256.len() != 64
            || !sha256.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Ok(None);
        }
        let mut db = self.db.lock().unwrap_or_else(|p| p.into_inner());
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let Some((seq, camera, body)) = tx.query_row(
            "SELECT seq,device,record FROM journal
             WHERE kind='frame_saved' AND device IS NOT NULL AND json_extract(record,'$.file')=?1
             AND (SELECT COUNT(*) FROM journal WHERE kind='frame_saved' AND json_extract(record,'$.file')=?1)=1",
            [file],|r|Ok((r.get::<_,i64>(0)? as u64, DeviceId(r.get(1)?),r.get::<_,String>(2)?))
        ).optional()? else {return Ok(None)};
        let saved: JournalRecord =
            serde_json::from_str(&body).map_err(|source| StoreError::Decode { seq, source })?;
        let JournalRecord::FrameSaved {
            issued,
            frame: Some(frame),
            bytes: original,
            sha256: hash,
            ..
        } = saved
        else {
            return Ok(None);
        };
        let Some(capture_id) = frame.plan_capture_id.filter(|id| !id.is_empty()) else {
            return Ok(None);
        };
        if frame.image_type != ImageType::Light
            || frame.capture_id != Some(issued)
            || frame.run_frame.is_some()
            || frame.file.as_deref() != Some(file)
            || hash != sha256
            || original != bytes
            || issued > i64::MAX as u64
        {
            return Ok(None);
        }
        let new: bool = tx.query_row(
            "SELECT EXISTS (SELECT 1 FROM journal WHERE kind='plan_frame'
                   AND json_extract(record,'$.file')=?1 AND json_extract(record,'$.capture_id')=?2)
             AND NOT EXISTS (SELECT 1 FROM journal WHERE kind='frame_uploaded'
                   AND json_extract(record,'$.issued')=?3)",
            params![file, capture_id, issued as i64],
            |r| r.get(0),
        )?;
        if !new {
            return Ok(None);
        }
        let receipt = Self::append_to(
            &tx,
            Some(&camera),
            JournalRecord::FrameUploaded {
                issued,
                capture_id,
                file: file.into(),
                bytes,
                sha256: hash,
                destination: Box::new(destination),
            },
        )?;
        tx.commit()?;
        Ok(Some(receipt))
    }

    /// Page-sized lookup for History. Do not read files to list a page.
    pub fn upload_times(&self, issued: &[u64]) -> Result<BTreeMap<u64, u64>, StoreError> {
        if issued.is_empty() {
            return Ok(BTreeMap::new());
        }
        let ids = serde_json::to_string(issued).expect("capture ids serialize");
        let db = self.db.lock().unwrap_or_else(|p| p.into_inner());
        let mut find = db.prepare_cached(
            "SELECT json_extract(record,'$.issued'), at_ms FROM journal WHERE kind='frame_uploaded'
             AND json_extract(record,'$.issued') IN (SELECT value FROM json_each(?1))",
        )?;
        let rows = find.query_map([ids], |r| {
            Ok((r.get::<_, i64>(0)? as u64, r.get::<_, i64>(1)? as u64))
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use capture_types::FrameSummary;
    use serde_json::json;
    const FILE: &str = "2026-12-30/0001.fits";
    const HASH: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    fn target() -> UploadDestination {
        UploadDestination {
            coordinator: "guard".into(),
            catalog: "main".into(),
            profile: "pier".into(),
            rig: "rig".into(),
        }
    }
    fn saved(db: &Journal, issued: u64, plan: bool) {
        let frame: FrameSummary = serde_json::from_value(json!({
            "capture_id":issued, "plan_capture_id":plan.then_some("sky"),
            "sequence":1,"width":100,"height":75,"exposure_seconds":3.0,
            "started_at_ms":1234,"image_type":"light","file":FILE
        }))
        .unwrap();
        db.append(
            Some(&DeviceId::new("main-camera")),
            JournalRecord::FrameSaved {
                issued,
                frame: Some(Box::new(frame)),
                file: FILE.into(),
                bytes: 24000,
                sha256: HASH.into(),
            },
        )
        .unwrap();
    }
    fn scheduled(db: &Journal) {
        db.append(
            None,
            JournalRecord::PlanFrame {
                capture_id: "sky".into(),
                goal_id: "l".into(),
                target: "M81".into(),
                file: FILE.into(),
            },
        )
        .unwrap();
    }

    #[test]
    fn only_an_exact_unambiguous_receipt_counts_once() {
        let db = Journal::in_memory().unwrap();
        let confirm = || db.confirm_upload(FILE, 24000, HASH, target()).unwrap();
        assert!(confirm().is_none());
        saved(&db, 42, true);
        assert!(confirm().is_none());
        scheduled(&db);
        assert!(
            db.confirm_upload(FILE, 24001, HASH, target())
                .unwrap()
                .is_none()
        );
        assert!(
            db.confirm_upload(FILE, 24000, &"b".repeat(64), target())
                .unwrap()
                .is_none()
        );
        let entry = confirm().unwrap();
        assert_eq!(entry.device, Some(DeviceId::new("main-camera")));
        assert!(confirm().is_none());
        assert_eq!(
            db.recent_of("frame_uploaded", 3).unwrap(),
            vec![entry.clone()]
        );
        assert_eq!(
            db.upload_times(&[42, 100]).unwrap(),
            BTreeMap::from([(42, entry.at_ms)])
        );
        let JournalRecord::FrameUploaded { destination, .. } = entry.record else {
            panic!("no receipt")
        };
        assert_eq!(*destination, target());
    }

    #[test]
    fn manual_or_ambiguous_files_never_become_eligible() {
        let db = Journal::in_memory().unwrap();
        saved(&db, 1, false);
        scheduled(&db);
        assert!(
            db.confirm_upload(FILE, 24000, HASH, target())
                .unwrap()
                .is_none()
        );
        saved(&db, 2, true);
        assert!(
            db.confirm_upload(FILE, 24000, HASH, target())
                .unwrap()
                .is_none()
        );
        assert!(db.upload_times(&[1, 2]).unwrap().is_empty());
    }

    #[test]
    fn failed_confirmation_leaves_no_evidence_until_a_retry_commits() {
        let db = Journal::in_memory().unwrap();
        saved(&db, 42, true);
        scheduled(&db);
        db.db
            .lock()
            .unwrap()
            .execute_batch(
                "CREATE TRIGGER refuse BEFORE INSERT ON journal WHEN NEW.kind='frame_uploaded'
             BEGIN SELECT RAISE(ABORT,'disk full'); END;",
            )
            .unwrap();
        assert!(db.confirm_upload(FILE, 24000, HASH, target()).is_err());
        assert!(db.upload_times(&[42]).unwrap().is_empty());
        db.db
            .lock()
            .unwrap()
            .execute_batch("DROP TRIGGER refuse")
            .unwrap();
        assert!(
            db.confirm_upload(FILE, 24000, HASH, target())
                .unwrap()
                .is_some()
        );
    }
}
