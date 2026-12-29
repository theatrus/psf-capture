//! Opt-in cleanup of saved focus frames. A report's journal sequence is
//! the selection key. No request can name a file, folder or wildcard.
//! A preview verifies receipts against run.json and Seiza before a second
//! command may remove exactly the frames reviewed.
use super::*;
use capture_device::images::Saved;
use capture_types::{FocusCleanup, FocusFileChange, FocusFileCommand, FocusFilePage, FocusFiles};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};
use std::time::Instant;

const PAGE: usize = 20;
const PREVIEW_MS: u64 = 5 * 60 * 1000;
const MAX_REPORT: u64 = 32 * 1024 * 1024;

fn reject(reason: impl Into<String>) -> DeviceError {
    DeviceError::Rejected(reason.into())
}
fn storage(e: StoreError) -> DeviceError {
    DeviceError::Storage(format!("Focus index unavailable. {e}"))
}

pub(super) struct Preview {
    id: String,
    began: Instant,
    rows: Vec<Signature>,
}

#[derive(PartialEq)]
struct Signature {
    run: u64,
    revision: u64,
    directory: PathBuf,
    report: [u8; 32],
}

struct Row {
    run: Box<AutofocusRun>,
    summary: FocusFiles,
    change: FocusFileChange,
    revision: u64,
    receipts: Vec<(u64, Saved, Box<FrameSummary>)>,
}

impl Row {
    fn read(rig: &Rig, entry: JournalEntry) -> Result<Self, DeviceError> {
        let id = entry.seq;
        let JournalRecord::AutofocusFinished { run } = entry.record else {
            return Err(reject("Unknown focus run"));
        };
        let folder = run
            .folder
            .clone()
            .ok_or_else(|| reject("No focus folder"))?;
        let camera = run.request.camera.clone();
        let previous = rig.journal().focus_file_change(id).map_err(storage)?;
        let (revision, change) = match previous {
            Some(JournalEntry {
                seq,
                record: JournalRecord::FocusFiles { change },
                ..
            }) if change.camera == camera => (seq, change),
            None => (
                0,
                FocusFileChange {
                    camera: camera.clone(),
                    run: id,
                    protected: false,
                    removed: Vec::new(),
                    removed_bytes: 0,
                    pending: false,
                    problem: None,
                },
            ),
            _ => return Err(reject("Check the focus journal")),
        };
        let entries = rig.journal().focus_receipts(id, &camera).map_err(storage)?;
        let mut receipts = Vec::new();
        let mut blocked = None;
        for record in entries {
            let JournalRecord::FrameSaved {
                issued,
                frame: Some(frame),
                file,
                bytes,
                sha256,
            } = record.record
            else {
                blocked = Some("Missing receipt");
                continue;
            };
            if frame.image_type != ImageType::Focus
                || frame.file.as_ref() != Some(&file)
                || frame.capture_id != Some(issued)
                || file.rsplit_once('/').is_none_or(|(dir, name)| {
                    dir != folder || capture_types::ImageFormat::of_capture(name).is_none()
                })
            {
                blocked = Some("Check frame receipts");
                continue;
            }
            receipts.push((
                issued,
                Saved {
                    file,
                    bytes,
                    sha256,
                },
                frame,
            ));
        }
        let removed: HashSet<_> = change.removed.iter().copied().collect();
        let mut n = 0;
        let mut bytes = 0_u64;
        for (issued, file, _) in &receipts {
            if !removed.contains(issued) {
                n += 1;
                bytes = bytes.saturating_add(file.bytes);
            }
        }
        if !matches!(
            run.stage,
            AutofocusStage::Focused { .. }
                | AutofocusStage::Calibrated {}
                | AutofocusStage::Measured { .. }
        ) || run.not_saved.is_some()
            || !run.request.save
            || receipts.is_empty()
        {
            blocked = Some("Incomplete run");
        }
        if removed.len() + n as usize != receipts.len() || change.pending {
            blocked = Some("Check files");
        }
        if n == 0 && blocked.is_none() {
            blocked = Some("Removed");
        }
        if change.protected {
            blocked = Some("Protected");
        }
        let summary = FocusFiles {
            id,
            camera,
            started_at_ms: run.started_at_ms,
            folder,
            frames: n,
            bytes,
            protected: change.protected,
            removed: change.removed.len() as u32,
            blocked: blocked.map(str::to_string),
            problem: change.problem.clone(),
        };
        Ok(Self {
            run,
            summary,
            change,
            revision,
            receipts,
        })
    }

    fn find(rig: &Rig, id: u64) -> Result<Self, DeviceError> {
        let before = id
            .checked_add(1)
            .ok_or_else(|| reject("Unknown focus run"))?;
        let entry = rig
            .journal()
            .focus_reports(Some(before), 1)
            .map_err(storage)?
            .pop()
            .filter(|e| e.seq == id)
            .ok_or_else(|| reject("Unknown focus run"))?;
        Self::read(rig, entry)
    }

    fn publish(&self, rig: &Rig) -> Result<(), DeviceError> {
        rig.record(JournalRecord::FocusFiles {
            change: self.change.clone(),
        })
        .map_err(storage)?;
        Ok(())
    }

    fn verify(&self, images: &dyn Images) -> Result<Signature, DeviceError> {
        if let Some(reason) = &self.summary.blocked {
            return Err(reject(format!("Focus #{} · {reason}", self.summary.id)));
        }
        let directory = focus_folder(images, &self.summary.folder)?;
        let path = regular(&directory, report::FILE)?;
        if path.metadata().map_err(|_| reject("Missing report"))?.len() > MAX_REPORT {
            return Err(reject("Unexpected report size"));
        }
        let bytes = std::fs::read(path).map_err(|_| reject("Cannot read focus report"))?;
        let report: Report =
            serde_json::from_slice(&bytes).map_err(|_| reject("Invalid focus report"))?;
        if report.version != report::VERSION
            || report.run != *self.run
            || report.frames.len() != self.receipts.len()
        {
            return Err(reject("Focus report changed"));
        }
        let mut names = HashSet::new();
        for (item, (issued, file, frame)) in report.frames.iter().zip(&self.receipts) {
            let name = item
                .file
                .as_deref()
                .ok_or_else(|| reject("Incomplete focus frame"))?;
            if file.file != format!("{}/{name}", self.summary.folder)
                || item.sequence != frame.sequence
                || !names.insert(name)
                || item
                    .receipt
                    .as_ref()
                    .is_some_and(|r| r.bytes != file.bytes || r.sha256 != file.sha256)
                || item.frame.as_ref().is_some_and(|f| {
                    f.capture_id != Some(*issued)
                        || f.file.as_deref() != Some(name)
                        || f.image_type != ImageType::Focus
                        || f.started_at_ms != frame.started_at_ms
                })
            {
                return Err(reject("Frame receipt mismatch"));
            }
            if !self.change.removed.contains(issued) {
                verify_frame(images, &directory, *issued, file)?;
            }
        }
        Ok(Signature {
            run: self.summary.id,
            revision: self.revision,
            directory,
            report: Sha256::digest(bytes).into(),
        })
    }
}

fn plain(path: &Path) -> bool {
    path.symlink_metadata().is_ok_and(|m| {
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            if m.file_attributes() & 0x400 != 0 {
                return false;
            }
        }
        !m.file_type().is_symlink()
    })
}

fn focus_folder(images: &dyn Images, folder: &str) -> Result<PathBuf, DeviceError> {
    let mut parts = folder.split('/');
    let (Some(night), Some("FOCUS"), Some(run), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(reject("Unexpected focus folder"));
    };
    if night.len() != 10
        || !night.bytes().enumerate().all(|(i, b)| {
            if i == 4 || i == 7 {
                b == b'-'
            } else {
                b.is_ascii_digit()
            }
        })
        || run.is_empty()
    {
        return Err(reject("Invalid focus folder"));
    }
    let root = images
        .path("")
        .ok_or_else(|| reject("No local image folder"))?
        .canonicalize()
        .map_err(|_| reject("Image folder unavailable"))?;
    let mut dir = root.clone();
    for name in [night, "FOCUS", run] {
        if !single(name) {
            return Err(reject("Invalid folder name"));
        }
        dir.push(name);
        if !plain(&dir) || !dir.is_dir() {
            return Err(reject("Focus folder missing or linked"));
        }
    }
    if dir.canonicalize().ok().as_ref() != Some(&dir) || !dir.starts_with(root) {
        return Err(reject("Focus folder changed"));
    }
    Ok(dir)
}

fn single(name: &str) -> bool {
    !name.contains(['/', '\\', ':'])
        && matches!(
            Path::new(name).components().next(),
            Some(Component::Normal(_))
        )
}

fn regular(dir: &Path, name: &str) -> Result<PathBuf, DeviceError> {
    if !single(name) {
        return Err(reject("Invalid file name"));
    }
    let path = dir.join(name);
    if !plain(&path) || !path.is_file() || path.canonicalize().ok().as_ref() != Some(&path) {
        return Err(reject("File missing or linked"));
    }
    Ok(path)
}

fn verify_frame(
    images: &dyn Images,
    dir: &Path,
    issued: u64,
    file: &Saved,
) -> Result<PathBuf, DeviceError> {
    let (folder, name) = file
        .file
        .rsplit_once('/')
        .ok_or_else(|| reject("Missing focus folder"))?;
    if focus_folder(images, folder)? != dir
        || capture_types::ImageFormat::of_capture(name).is_none()
    {
        return Err(reject("Check focus folder"));
    }
    let path = regular(dir, name)?;
    // The same verified Seiza read as History. Size, SHA-256 and image
    // contents must match the journal for the original exposure.
    let frame = images.load(file, issued).map_err(reject)?;
    if frame.summary.image_type != ImageType::Focus || frame.summary.capture_id != Some(issued) {
        return Err(reject("Unexpected focus image"));
    }
    Ok(path)
}

fn totals(rows: &[Row]) -> (u32, u64) {
    rows.iter().fold((0, 0), |(n, b), r| {
        (n + r.summary.frames, b.saturating_add(r.summary.bytes))
    })
}

impl Autofocus {
    /// Journal size and current policy without scanning the image drive.
    pub fn focus_files(&self, before: Option<u64>) -> Result<FocusFilePage, DeviceError> {
        let mut entries = self
            .rig
            .journal()
            .focus_reports(before, PAGE + 1)
            .map_err(storage)?;
        let more = entries.len() > PAGE;
        entries.truncate(PAGE);
        let before = more.then(|| entries.last().expect("full page").seq);
        let runs = entries
            .into_iter()
            .map(|entry| Row::read(&self.rig, entry).map(|row| row.summary))
            .collect::<Result<_, _>>()?;
        Ok(FocusFilePage { runs, before })
    }

    /// Call on a blocking thread. The archive lock is independent of all
    /// device claims. No camera or safety wait depends on a disk read.
    pub fn manage_files(&self, command: FocusFileCommand) -> Result<FocusCleanup, DeviceError> {
        let mut active = self
            .file_preview
            .try_lock()
            .map_err(|_| reject("Focus files busy"))?;
        let rig = &self.rig;
        let empty = |runs| FocusCleanup {
            preview: None,
            expires_at_ms: None,
            runs,
            frames: 0,
            bytes: 0,
        };
        match command {
            FocusFileCommand::Protect { run, protected } => {
                let mut row = Row::find(rig, run)?;
                if row.change.pending {
                    return Err(reject("Check interrupted cleanup"));
                }
                if row.change.protected != protected {
                    row.change.protected = protected;
                    row.publish(rig)?;
                    *active = None;
                }
                Ok(empty(vec![Row::find(rig, run)?.summary]))
            }
            FocusFileCommand::Preview { runs } => {
                *active = None;
                if runs.is_empty()
                    || runs.len() > PAGE
                    || runs.iter().collect::<HashSet<_>>().len() != runs.len()
                {
                    return Err(reject(format!("Choose 1–{PAGE} different focus runs")));
                }
                let images = rig
                    .images()
                    .ok_or_else(|| reject("Image folder unavailable"))?;
                let rows = runs
                    .into_iter()
                    .map(|id| Row::find(rig, id))
                    .collect::<Result<Vec<_>, _>>()?;
                let signatures = rows
                    .iter()
                    .map(|r| r.verify(images.as_ref()))
                    .collect::<Result<Vec<_>, _>>()?;
                let (frames, bytes) = totals(&rows);
                let id = uuid::Uuid::new_v4().to_string();
                *active = Some(Preview {
                    id: id.clone(),
                    began: Instant::now(),
                    rows: signatures,
                });
                Ok(FocusCleanup {
                    preview: Some(id),
                    expires_at_ms: Some(now_ms() + PREVIEW_MS),
                    runs: rows.into_iter().map(|r| r.summary).collect(),
                    frames,
                    bytes,
                })
            }
            FocusFileCommand::Remove { preview } => {
                if active.as_ref().is_none_or(|p| p.id != preview) {
                    return Err(reject("Preview again"));
                }
                let shown = active.take().expect("matching preview");
                if shown.began.elapsed() >= Duration::from_millis(PREVIEW_MS) {
                    return Err(reject("Preview expired"));
                }
                let images = rig
                    .images()
                    .ok_or_else(|| reject("Image folder unavailable"))?;
                // Re-validate every selected sweep before touching any file.
                let mut rows = Vec::new();
                for old in &shown.rows {
                    let row = Row::find(rig, old.run)?;
                    if row.verify(images.as_ref())? != *old {
                        return Err(reject("Focus files changed. Preview again"));
                    }
                    rows.push(row);
                }
                let mut result = empty(Vec::new());
                for (mut row, expected) in rows.into_iter().zip(&shown.rows) {
                    row.change.pending = true;
                    row.change.problem = None;
                    row.publish(rig)?;
                    for (issued, file, _) in &row.receipts {
                        if row.change.removed.contains(issued) {
                            continue;
                        }
                        let removed = remove_frame(images.as_ref(), expected, *issued, file);
                        if let Err(problem) = removed {
                            row.change.problem = Some(problem.to_string());
                            break;
                        }
                        row.change.removed.push(*issued);
                        row.change.removed_bytes += file.bytes;
                        result.frames += 1;
                        result.bytes += file.bytes;
                    }
                    row.change.pending = false;
                    row.publish(rig)?;
                    result.runs.push(Row::find(rig, expected.run)?.summary);
                    if row.change.problem.is_some() {
                        break;
                    }
                }
                Ok(result)
            }
        }
    }
}

/// Only this function unlinks a file. Never remove the directory, the
/// report or files absent from a saved, verified sweep's receipt list.
fn remove_frame(
    images: &dyn Images,
    expected: &Signature,
    issued: u64,
    file: &Saved,
) -> Result<(), DeviceError> {
    let path = verify_frame(images, &expected.directory, issued, file)?;
    let (folder, name) = file
        .file
        .rsplit_once('/')
        .ok_or_else(|| reject("Missing focus folder"))?;
    let directory = focus_folder(images, folder)?;
    if directory != expected.directory || regular(&directory, name)? != path {
        return Err(reject("Focus path changed"));
    }
    let report = std::fs::read(regular(&directory, report::FILE)?)
        .map_err(|_| reject("Cannot read report"))?;
    if Sha256::digest(report).as_slice() != expected.report {
        return Err(reject("Focus report changed"));
    }
    std::fs::remove_file(path).map_err(|_| reject(format!("Close {name} and retry")))
}
