//! Local, reviewed removal of old Guard copies. A successful upload
//! alone never deletes anything. A lost confirmation dies with the process.
use super::{
    ApiError, ApiResult, AppState, HeaderMap, Json, JsonRejection, State, at_rest, ok,
    require_console,
};
use capture_device::{
    DeviceError,
    images::{Images, Saved},
    operator,
};
use capture_types::{
    CommandActor, CopyAction, FileProblem, ImageType, JournalEntry, JournalRecord, Role,
    UploadDestination,
};
use serde::{Deserialize, Serialize};
use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use uuid::Uuid;
mod file;
use file::{Folder, Stamp};

const PAGE: usize = 12;
const DAY: u64 = 86_400_000;
const TTL: Duration = Duration::from_secs(120);
type Result<T> = std::result::Result<T, ApiError>;

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Command {
    Policy { days: u16 },
    Review { after: u64 },
    Remove { review: String, issued: Vec<u64> },
    Recheck { ticket: String },
}

#[derive(Serialize, Default)]
pub(super) struct Status {
    keep_days: Option<u16>,
    interrupted: Option<Interrupted>,
    review: Option<String>,
    entries: Vec<Item>,
    next: Option<u64>,
    removed: u32,
    bytes: u64,
    outcome: Option<CopyAction>,
}

#[derive(Serialize)]
struct Interrupted {
    issued: u64,
    ticket: String,
    at_ms: u64,
}

#[derive(Serialize)]
struct Item {
    issued: u64,
    file: String,
    bytes: u64,
    uploaded_at_ms: u64,
    problem: Option<&'static str>,
}

#[derive(PartialEq, Eq)]
struct Policy {
    target: UploadDestination,
    folder: Folder,
    revision: u64,
    days: Option<u16>,
}

struct Choice {
    entry: JournalEntry,
    stamp: Stamp,
}
struct Review {
    token: String,
    created: Instant,
    actor: CommandActor,
    policy: Policy,
    after: u64,
    choices: Vec<Choice>,
}

#[derive(Default, Clone)]
pub(super) struct Reviews(Arc<Mutex<Option<Review>>>);

fn reject(why: &str) -> ApiError {
    ApiError::Device(DeviceError::Rejected(why.into()))
}
fn fault(why: capture_store::StoreError) -> ApiError {
    ApiError::Internal(why.to_string())
}
fn images(s: &AppState) -> Result<&dyn Images> {
    s.rig
        .images()
        .map(|i| i.as_ref())
        .ok_or_else(|| reject("Check image folder"))
}

impl Policy {
    fn read(s: &AppState) -> Result<Self> {
        let target = s
            .director
            .upload_destination()
            .ok_or_else(|| reject("Pair Guard first"))?;
        let folder = Folder::open(images(s)?).map_err(reject)?;
        let mut policy = Self {
            target,
            folder,
            revision: 0,
            days: None,
        };
        if let Some(JournalEntry {
            seq,
            record:
                JournalRecord::UploadRetention {
                    destination,
                    folder,
                    keep_days,
                    ..
                },
            ..
        }) = s.rig.journal().last_of("upload_retention").map_err(fault)?
            && *destination == policy.target
            && folder == policy.folder.id
        {
            policy.revision = seq;
            policy.days = keep_days.filter(|n| allowed(*n));
        }
        Ok(policy)
    }
    fn candidates(&self, s: &AppState, after: u64) -> Result<Vec<JournalEntry>> {
        let days = self.days.ok_or_else(|| reject("Choose an age first"))?;
        let cutoff = super::report::now_ms().saturating_sub(u64::from(days) * DAY);
        let mut protected = vec![];
        if let Some(book) = s.checkpoints.as_ref() {
            let report = book.snapshot();
            if report.fault.is_some() {
                return Err(reject("Check journal"));
            }
            protected.extend(report.receipts.iter().map(|r| r.issued));
        }
        let db = s.rig.journal();
        for d in s
            .rig
            .summaries()
            .iter()
            .filter(|d| d.class == capture_types::DeviceClass::Camera)
        {
            if let Some(JournalEntry {
                record: JournalRecord::FrameSaved { issued, .. },
                ..
            }) = db.captures(Some(&d.id), None, 1).map_err(fault)?.pop()
            {
                protected.push(issued);
            }
        }
        db.uploaded_copies(&self.target, &protected, cutoff, after, PAGE + 1)
            .map_err(fault)
    }
}

fn allowed(days: u16) -> bool {
    matches!(days, 7 | 30 | 90 | 365)
}

fn info(s: &AppState) -> Result<Status> {
    let pending = s.rig.journal().pending_copy().map_err(fault)?;
    let interrupted = pending.and_then(|e| match e.record {
        JournalRecord::LocalCopy { issued, ticket, .. } => Some(Interrupted {
            issued,
            ticket,
            at_ms: e.at_ms,
        }),
        _ => None,
    });
    let keep_days = if s.director.upload_destination().is_some() {
        Policy::read(s)?.days
    } else {
        None
    };
    Ok(Status {
        keep_days,
        interrupted,
        ..Status::default()
    })
}

fn idle(s: &AppState) -> Result<()> {
    if *s.stopping.borrow() {
        return Err(reject("Rig stopping"));
    }
    s.safety.check_restart().map_err(ApiError::Device)?;
    at_rest(s, false)?;
    if !s.rig.journal().pending_frames().map_err(fault)?.is_empty() {
        return Err(reject("Finish saving first"));
    }
    if s.director.state().uploads.waiting > 0 {
        return Err(reject("Finish uploads first"));
    }
    Ok(())
}

fn check(
    s: &AppState,
    folder: &Folder,
    entry: &JournalEntry,
) -> std::result::Result<Stamp, &'static str> {
    let (
        Some(device),
        JournalRecord::FrameUploaded {
            issued,
            capture_id,
            file,
            bytes,
            sha256,
            ..
        },
    ) = (&entry.device, &entry.record)
    else {
        return Err("Check upload");
    };
    let Some(JournalEntry {
        device: Some(camera),
        record:
            JournalRecord::FrameSaved {
                issued: original,
                frame: Some(frame),
                file: path,
                bytes: size,
                sha256: hash,
            },
        ..
    }) = s
        .rig
        .journal()
        .capture(*issued)
        .map_err(|_| "Check journal")?
    else {
        return Err("Check original");
    };
    if camera != *device
        || original != *issued
        || file != &path
        || *bytes != size
        || sha256 != &hash
        || frame.image_type != ImageType::Light
        || frame.capture_id != Some(*issued)
        || frame.plan_capture_id.as_ref() != Some(capture_id)
        || frame.run_frame.is_some()
        || frame.file.as_ref() != Some(file)
    {
        return Err("Check original");
    }
    let stamp = folder.stamp(file)?;
    let saved = Saved {
        file: path,
        bytes: size,
        sha256: hash,
    };
    let images = s.rig.images().ok_or("Check image folder")?;
    let actual = images
        .verify(&saved, *issued, &camera, Some(&frame))
        .map_err(|why| match why {
            FileProblem::Missing => "File missing",
            FileProblem::Changed => "File changed",
            FileProblem::Mismatch => "Metadata changed",
            FileProblem::Invalid => "Invalid FITS",
            FileProblem::Unavailable => "Check image drive",
        })?;
    if actual.plan_capture_id.as_ref() != Some(capture_id)
        || actual.image_type != ImageType::Light
        || actual.capture_id != Some(*issued)
        || folder.stamp(file)? != stamp
    {
        return Err("Check original");
    }
    Ok(stamp)
}

fn review(
    s: &AppState,
    actor: CommandActor,
    after: u64,
    slot: &mut Option<Review>,
) -> Result<Status> {
    let mut status = info(s)?;
    if status.interrupted.is_some() {
        return Err(reject("Check removal first"));
    }
    idle(s)?;
    let policy = Policy::read(s)?;
    let mut rows = policy.candidates(s, after)?;
    if rows.len() > PAGE {
        rows.truncate(PAGE);
        status.next = rows.last().map(|r| r.seq);
    }
    let mut choices = vec![];
    for entry in rows {
        idle(s)?;
        let JournalRecord::FrameUploaded {
            issued,
            file,
            bytes,
            ..
        } = &entry.record
        else {
            continue;
        };
        let result = check(s, &policy.folder, &entry);
        status.entries.push(Item {
            issued: *issued,
            file: file.clone(),
            bytes: *bytes,
            uploaded_at_ms: entry.at_ms,
            problem: result.as_ref().err().copied(),
        });
        if let Ok(stamp) = result {
            choices.push(Choice { entry, stamp });
        }
    }
    if !choices.is_empty() {
        let token = Uuid::new_v4().to_string();
        status.review = Some(token.clone());
        *slot = Some(Review {
            token,
            created: Instant::now(),
            actor,
            policy,
            after,
            choices,
        });
    }
    Ok(status)
}

fn note(
    s: &AppState,
    actor: &CommandActor,
    issued: u64,
    ticket: &str,
    parent: &str,
    action: CopyAction,
) -> Result<()> {
    s.rig
        .record(JournalRecord::LocalCopy {
            issued,
            ticket: ticket.to_owned(),
            folder: parent.to_owned(),
            action,
            actor: actor.clone(),
        })
        .map_err(fault)?;
    Ok(())
}

fn remove(
    s: &AppState,
    review: Review,
    actor: CommandActor,
    token: String,
    requested: Vec<u64>,
) -> Result<Status> {
    let stale = || reject("Review again");
    if actor != review.actor
        || token != review.token
        || review.created.elapsed() > TTL
        || requested.is_empty()
        || requested.len() > PAGE
    {
        return Err(stale());
    }
    let chosen: Vec<_> = review
        .choices
        .iter()
        .filter(|c| {
            matches!(c.entry.record,
        JournalRecord::FrameUploaded{issued,..} if requested.contains(&issued))
        })
        .collect();
    if chosen.len() != requested.len() {
        return Err(stale());
    }
    let policy = &review.policy;
    idle(s)?;
    if *policy != Policy::read(s)? || s.rig.journal().pending_copy().map_err(fault)?.is_some() {
        return Err(stale());
    }
    let fresh = policy.candidates(s, review.after)?;
    if !chosen.iter().all(|c| fresh.contains(&c.entry)) {
        return Err(stale());
    }

    let mut status = Status {
        keep_days: policy.days,
        ..Status::default()
    };
    for item in chosen {
        let JournalRecord::FrameUploaded {
            issued,
            bytes,
            file,
            ..
        } = &item.entry.record
        else {
            return Err(stale());
        };
        idle(s)?;
        let stamp = check(s, &policy.folder, &item.entry).map_err(reject)?;
        if stamp != item.stamp {
            return Err(stale());
        }

        // Only the short final check and unlink block new device work.
        // A durable intent must precede the unlink. On any ambiguity the
        // operator rechecks the exact copy, without retrying the unlink.
        let _gate = s.rig.begin_setup().map_err(ApiError::Device)?;
        idle(s)?;
        if *policy != Policy::read(s)?
            || review.created.elapsed() > TTL
            || !policy.candidates(s, review.after)?.contains(&item.entry)
        {
            return Err(stale());
        }
        let ticket = Uuid::new_v4().to_string();
        note(
            s,
            &actor,
            *issued,
            &ticket,
            &stamp.parent,
            CopyAction::Removing,
        )?;
        s.director
            .while_uploads_idle(&policy.target, || policy.folder.remove(file, &stamp))
            .map_err(ApiError::Device)?
            .map_err(reject)?;
        note(
            s,
            &actor,
            *issued,
            &ticket,
            &stamp.parent,
            CopyAction::Removed,
        )?;
        status.removed += 1;
        status.bytes = status.bytes.saturating_add(*bytes);
    }
    Ok(status)
}

fn recheck(s: &AppState, actor: &CommandActor, requested: &str) -> Result<Status> {
    idle(s)?;
    let db = s.rig.journal();
    let Some(JournalEntry {
        record:
            JournalRecord::LocalCopy {
                issued,
                ticket,
                folder: parent,
                ..
            },
        ..
    }) = db.pending_copy().map_err(fault)?
    else {
        return Err(reject("Refresh storage"));
    };
    if ticket != requested {
        return Err(reject("Refresh storage"));
    }
    let entry = db
        .confirmed_upload(issued)
        .map_err(fault)?
        .ok_or_else(|| reject("Check receipt"))?;
    let JournalRecord::FrameUploaded { file, .. } = &entry.record else {
        return Err(reject("Check receipt"));
    };
    let folder = Folder::open(images(s)?).map_err(reject)?;
    let (now, found) = folder.locate(file).map_err(reject)?;
    if parent != now {
        return Err(reject("Restore image folder"));
    }
    let action = if found.is_some() {
        check(s, &folder, &entry).map_err(reject)?;
        CopyAction::Kept
    } else {
        CopyAction::Missing
    };
    let _gate = s.rig.begin_setup().map_err(ApiError::Device)?;
    idle(s)?;
    if folder.locate(file).map_err(reject)? != (now, found) {
        return Err(reject("Check again"));
    }
    note(s, actor, issued, &ticket, &parent, action)?;
    Ok(Status {
        outcome: Some(action),
        ..info(s)?
    })
}

fn command(s: &AppState, actor: CommandActor, edit: Command) -> Result<Status> {
    let mut slot = s
        .retention
        .0
        .try_lock()
        .map_err(|_| reject("Storage busy"))?;
    let previous = slot.take();
    match edit {
        Command::Policy { days } => {
            if days != 0 && !allowed(days) {
                return Err(ApiError::BadRequest("Choose a listed age".into()));
            }
            let policy = Policy::read(s)?;
            let keep_days = (days != 0).then_some(days);
            s.rig
                .record(JournalRecord::UploadRetention {
                    destination: Box::new(policy.target),
                    folder: policy.folder.id,
                    keep_days,
                    actor,
                })
                .map_err(fault)?;
            info(s)
        }
        Command::Review { after } => review(s, actor, after, &mut slot),
        Command::Remove { review, issued } => remove(
            s,
            previous.ok_or_else(|| reject("Review again"))?,
            actor,
            review,
            issued,
        ),
        Command::Recheck { ticket } => recheck(s, &actor, &ticket),
    }
}

pub(super) async fn status(State(s): State<AppState>, headers: HeaderMap) -> ApiResult<Status> {
    s.access.check(&headers, Role::Configure)?;
    require_console(&headers)?;
    Ok(ok(tokio::task::spawn_blocking(move || info(&s))
        .await
        .map_err(|e| ApiError::Internal(e.to_string()))??))
}

pub(super) async fn edit(
    State(s): State<AppState>,
    headers: HeaderMap,
    body: std::result::Result<Json<Command>, JsonRejection>,
) -> ApiResult<Status> {
    s.access.check(&headers, Role::Configure)?;
    require_console(&headers)?;
    let actor = operator::current();
    let Json(edit) = body.map_err(|e| ApiError::BadRequest(e.body_text()))?;
    let permit = s.previews.acquire().await;
    Ok(ok(tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let update = matches!(edit, Command::Recheck { .. } | Command::Remove { .. });
        let outcome = command(&s, actor, edit);
        if update && let Some(book) = &s.checkpoints {
            book.update_copy(&s, s.rig.journal().interrupted_copy().map_err(fault)?);
        }
        outcome
    })
    .await
    .map_err(|e| ApiError::Internal(e.to_string()))??))
}
