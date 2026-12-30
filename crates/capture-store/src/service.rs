//! Stable identity for the data folder selected at service installation.
//! A missing drive must not silently turn a restarted service into a new rig.
use super::{Journal, StoreError};
use rusqlite::{Connection, OpenFlags, OptionalExtension};
use std::path::Path;

fn checked(db: &Connection, expected: &str) -> Result<(), StoreError> {
    let version: i64 = db.pragma_query_value(None, "user_version", |r| r.get(0))?;
    if version > super::SCHEMA_VERSION {
        return Err(StoreError::NewerSchema(version));
    }
    let tables: bool = db.query_row(
        "SELECT count(*)=2 FROM sqlite_master WHERE type='table' AND name IN ('journal','startup_rig')",
        [], |r| r.get(0),
    )?;
    if !tables || expected.len() != 32 || !expected.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(StoreError::WrongJournal);
    }
    let id = db
        .query_row("SELECT identity FROM startup_rig WHERE id=1", [], |r| {
            r.get::<_, String>(0)
        })
        .optional()?;
    if id.as_deref() != Some(expected) {
        return Err(StoreError::WrongJournal);
    }
    Ok(())
}

impl Journal {
    /// Bind a startup job or independent watchdog to this database.
    /// Reinstalls and subsequent watches keep this public identifier.
    pub fn service_identity(&self) -> Result<String, StoreError> {
        let db = self.db.lock().unwrap_or_else(|p| p.into_inner());
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS startup_rig (
                id INTEGER PRIMARY KEY CHECK(id=1), identity TEXT NOT NULL
             );
             INSERT OR IGNORE INTO startup_rig(id, identity) VALUES (1, lower(hex(randomblob(16))));"
        )?;
        let id: String = db.query_row("SELECT identity FROM startup_rig WHERE id=1", [], |r| {
            r.get(0)
        })?;
        checked(&db, &id)?;
        Ok(id)
    }

    /// Verify the installed job without changing or creating any tables.
    pub fn check_service(path: &Path, expected: &str) -> Result<(), StoreError> {
        let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        checked(&db, expected)
    }

    /// Repeat the check on the actual write connection before migrations.
    /// Deliberately omit SQLITE_OPEN_CREATE even after a successful preflight.
    pub fn open_service(path: &Path, expected: &str) -> Result<Self, StoreError> {
        let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
        checked(&db, expected)?;
        Self::persistent(db)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn installation_is_stable_and_unrelated_journals_are_refused() {
        let a = Journal::in_memory().unwrap();
        let b = Journal::in_memory().unwrap();
        let id = a.service_identity().unwrap();
        assert_eq!(a.service_identity().unwrap(), id);
        assert!(checked(&b.db.lock().unwrap(), &id).is_err());
        assert_ne!(id, b.service_identity().unwrap());
        assert!(checked(&b.db.lock().unwrap(), &id).is_err());
        assert!(checked(&a.db.lock().unwrap(), &id).is_ok());
        assert!(checked(&a.db.lock().unwrap(), "").is_err());
        assert!(a.last_seq().unwrap().is_none());
    }
}
