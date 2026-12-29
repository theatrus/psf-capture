use super::*;
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};
use tempfile::NamedTempFile;

/// Publish a complete response under its digest. Older runs remain
/// pinned to the original file, even after a new lookup of the same name.
pub fn install(folder: &Path, bytes: &[u8]) -> Result<Ephemeris> {
    let ephemeris = Ephemeris::parse(bytes)?;
    fs::create_dir_all(folder)?;
    let path = folder.join(format!("{}-{}.json", ephemeris.end(), ephemeris.id()));
    let mut temp = NamedTempFile::new_in(folder)?;
    temp.write_all(bytes)?;
    temp.as_file().sync_all()?;
    if let Err(error) = temp.persist_noclobber(&path)
        && (error.error.kind() != std::io::ErrorKind::AlreadyExists || read(&path)? != bytes)
    {
        return Err(error.into());
    }
    Ok(ephemeris)
}

fn read(path: &Path) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    File::open(path)?
        .take((MAX_BYTES + 1) as u64)
        .read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// Refresh only at startup and on name searches, off the async workers.
/// The pointing path never waits for a disk or network operation.
pub struct Ephemerides {
    folder: PathBuf,
    refresh: Mutex<()>,
    tables: RwLock<BTreeMap<String, Arc<Ephemeris>>>,
}

impl Ephemerides {
    pub fn new(folder: PathBuf) -> Self {
        Self {
            folder,
            refresh: Mutex::new(()),
            tables: RwLock::default(),
        }
    }

    pub fn refresh(&self, now: u64) -> Result<()> {
        let _exclusive = self.refresh.lock().unwrap_or_else(|p| p.into_inner());
        let mut tables = BTreeMap::new();
        let entries = match fs::read_dir(&self.folder) {
            Ok(entries) => Some(entries),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(e.into()),
        };
        for entry in entries.into_iter().flatten() {
            let entry = entry?;
            let filename = entry.file_name();
            let Some((end, id)) = filename
                .to_str()
                .and_then(|s| s.strip_suffix(".json"))
                .and_then(|s| s.split_once('-'))
            else {
                continue;
            };
            let Ok(end) = end.parse::<u64>() else {
                continue;
            };
            if end < now
                || id.len() != 64
                || !id.bytes().all(|b| b.is_ascii_hexdigit())
                || !entry.file_type()?.is_file()
            {
                continue;
            }
            let table = if let Some(saved) = self.get(id) {
                saved
            } else {
                // A malformed or partially copied table never masks a
                // different target or prevents the daemon from starting.
                let Ok(parsed) = read(&entry.path()).and_then(|bytes| Ephemeris::parse(&bytes))
                else {
                    continue;
                };
                if parsed.id() != id {
                    continue;
                }
                Arc::new(parsed)
            };
            if table.end() == end {
                tables.insert(id.into(), table);
            }
        }
        *self.tables.write().unwrap_or_else(|p| p.into_inner()) = tables;
        Ok(())
    }

    pub fn get(&self, id: &str) -> Option<Arc<Ephemeris>> {
        self.tables
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .get(id)
            .cloned()
    }

    /// Prefer the latest coverage for each matching object. Saved
    /// references to another time range never switch tables here.
    pub fn search(&self, name: &str, site: (f64, f64), now: u64) -> Result<Vec<Target>> {
        self.refresh(now)?;
        let mut found: Vec<_> = self
            .tables
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .values()
            .filter(|t| {
                t.for_site(site) && t.body().matches(name) && t.start() <= now && now <= t.end()
            })
            .cloned()
            .collect();
        found.sort_by_key(|t| {
            (
                !t.body().name.eq_ignore_ascii_case(name.trim()),
                t.body().name.clone(),
                t.body().designation.clone(),
                std::cmp::Reverse(t.end()),
            )
        });
        found.dedup_by(|a, b| {
            a.body().name == b.body().name && a.body().designation == b.body().designation
        });
        found.into_iter().take(10).map(|t| t.target(now)).collect()
    }
}
