//! Retention is scoped to the exact Guard destination. A missing receipt
//! or an interrupted cleanup is never permission to touch a file.
use super::{Journal, JournalEntry, StoreError};
use capture_types::UploadDestination;
use rusqlite::params;

impl Journal {
    pub fn confirmed_upload(&self, issued: u64) -> Result<Option<JournalEntry>, StoreError> {
        if issued > i64::MAX as u64 {
            return Ok(None);
        }
        Ok(self
            .read(
                "SELECT seq, at_ms, device, record FROM journal WHERE kind='frame_uploaded'
              AND json_extract(record,'$.issued')=?1",
                [issued as i64],
            )?
            .pop())
    }
    /// The head of the review queue is the oldest matching upload.
    /// Preserve the latest uploaded frame on each camera, plus all IDs
    /// the current recovery report and History still depend on.
    pub fn uploaded_copies(
        &self,
        destination: &UploadDestination,
        protected: &[u64],
        before_ms: u64,
        after: u64,
        limit: usize,
    ) -> Result<Vec<JournalEntry>, StoreError> {
        let ids = serde_json::to_string(protected).expect("capture IDs serialize");
        self.read(
            "SELECT seq, at_ms, device, record FROM journal AS u
           WHERE u.kind='frame_uploaded' AND u.seq > ?1 AND u.at_ms <= ?2
             AND json_extract(u.record,'$.destination.coordinator')=?3
             AND json_extract(u.record,'$.destination.catalog')=?4
             AND json_extract(u.record,'$.destination.rig')=?5
             AND json_extract(u.record,'$.destination.profile')=?6
             AND json_extract(u.record,'$.issued') NOT IN (SELECT value FROM json_each(?7))
             AND EXISTS (SELECT 1 FROM journal AS fresh
                WHERE fresh.kind='frame_uploaded' AND fresh.device=u.device AND fresh.seq > u.seq)
             AND NOT EXISTS (SELECT 1 FROM journal AS c WHERE c.kind='local_copy'
                AND json_extract(c.record,'$.issued')=json_extract(u.record,'$.issued')
                AND json_extract(c.record,'$.action') IN ('removed','missing'))
           ORDER BY u.seq LIMIT ?8",
            params![
                after.min(i64::MAX as u64) as i64,
                before_ms.min(i64::MAX as u64) as i64,
                destination.coordinator,
                destination.catalog,
                destination.rig,
                destination.profile,
                ids,
                limit.min(100) as i64
            ],
        )
    }

    /// No second removal can start before the first outcome is recorded.
    /// Also check by ticket so a late journal recovery cannot hide an intent.
    pub fn pending_copy(&self) -> Result<Option<JournalEntry>, StoreError> {
        let db = self.db.lock().unwrap_or_else(|p| p.into_inner());
        Self::pending_copy_on(&db)
    }

    pub fn interrupted_copy(&self) -> Result<Option<capture_types::CopyMark>, StoreError> {
        let db = self.db.lock().unwrap_or_else(|p| p.into_inner());
        Self::interrupted_copy_on(&db)
    }

    pub(super) fn interrupted_copy_on(
        db: &rusqlite::Connection,
    ) -> Result<Option<capture_types::CopyMark>, StoreError> {
        Ok(
            Self::pending_copy_on(db)?.and_then(|entry| match entry.record {
                capture_types::JournalRecord::LocalCopy { issued, .. } => {
                    Some(capture_types::CopyMark {
                        issued,
                        at_ms: entry.at_ms,
                    })
                }
                _ => None,
            }),
        )
    }

    fn pending_copy_on(db: &rusqlite::Connection) -> Result<Option<JournalEntry>, StoreError> {
        Ok(Self::read_on(
            db,
            "SELECT seq,at_ms,device,record FROM journal AS intent
             WHERE intent.kind='local_copy' AND json_extract(intent.record,'$.action')='removing'
             AND NOT EXISTS (SELECT 1 FROM journal AS outcome
                WHERE outcome.kind='local_copy' AND outcome.seq>intent.seq
                  AND json_extract(outcome.record,'$.issued')=json_extract(intent.record,'$.issued')
                  AND json_extract(outcome.record,'$.ticket')=json_extract(intent.record,'$.ticket')
                  AND json_extract(outcome.record,'$.action') IN ('kept','removed','missing'))
             ORDER BY intent.seq DESC LIMIT 1",
            [],
        )?
        .pop())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use capture_types::{CommandActor, CopyAction, DeviceId, JournalRecord};

    #[test]
    fn age_pairing_and_recovery_protect_local_copies_and_receipts_survive_removal() {
        let db = Journal::in_memory().unwrap();
        let destination = UploadDestination {
            coordinator: "g".into(),
            catalog: "c".into(),
            profile: "p".into(),
            rig: "r".into(),
        };
        let mut receipts = Vec::new();
        for (issued, camera) in [(1, "a"), (2, "b"), (3, "a"), (4, "a")] {
            let camera = DeviceId::new(camera);
            let file = format!("2026-12-01/LIGHT/{issued}.fits");
            db.append(
                Some(&camera),
                JournalRecord::FrameSaved {
                    issued,
                    frame: None,
                    file: file.clone(),
                    sha256: "b".repeat(64),
                    bytes: 14400,
                },
            )
            .unwrap();
            receipts.push(
                db.append(
                    Some(&camera),
                    JournalRecord::FrameUploaded {
                        issued,
                        capture_id: issued.to_string(),
                        file,
                        sha256: "b".repeat(64),
                        bytes: 14400,
                        destination: Box::new(destination.clone()),
                    },
                )
                .unwrap(),
            );
        }
        let all = || {
            db.uploaded_copies(&destination, &[], u64::MAX, 0, 20)
                .unwrap()
        };
        assert_eq!(all(), vec![receipts[0].clone(), receipts[2].clone()]);
        assert_eq!(
            db.uploaded_copies(&destination, &[3], u64::MAX, 0, 20)
                .unwrap(),
            vec![receipts[0].clone()]
        );
        assert!(
            db.uploaded_copies(&destination, &[], 0, 0, 20)
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            db.uploaded_copies(&destination, &[], u64::MAX, receipts[0].seq, 1)
                .unwrap(),
            vec![receipts[2].clone()]
        );
        assert!(
            db.uploaded_copies(
                &UploadDestination {
                    profile: "other".into(),
                    ..destination.clone()
                },
                &[],
                u64::MAX,
                0,
                20
            )
            .unwrap()
            .is_empty()
        );

        let change = |action, ticket: &str| {
            db.append(
                None,
                JournalRecord::LocalCopy {
                    issued: 1,
                    action,
                    ticket: ticket.into(),
                    folder: "here".into(),
                    actor: CommandActor::default(),
                },
            )
            .unwrap()
        };
        let pending = change(CopyAction::Removing, "one");
        change(CopyAction::Kept, "other");
        assert_eq!(db.pending_copy().unwrap(), Some(pending));
        change(CopyAction::Kept, "one");
        assert!(db.pending_copy().unwrap().is_none());
        assert_eq!(db.captures(None, None, 10).unwrap().len(), 4);
        change(CopyAction::Removing, "two");
        change(CopyAction::Removed, "two");
        assert!(db.pending_copy().unwrap().is_none());
        assert_eq!(db.captures(None, None, 10).unwrap().len(), 3);
        assert!(db.capture(1).unwrap().is_some());
        assert_eq!(db.upload_times(&[1]).unwrap().len(), 1);
        assert_eq!(all(), vec![receipts[2].clone()]);
    }
}
