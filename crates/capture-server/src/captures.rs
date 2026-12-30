//! Saved frames are addressed only by journal ID. A caller never supplies
//! a filename. The image folder verifies content before decoding it.

use super::{ApiError, ApiResult, AppState, JOURNAL_PAGE_MAX, ok, preview_response};
use axum::extract::{Path, Query, State, rejection::QueryRejection};
use axum::{
    http::header,
    response::{IntoResponse, Response},
};
use capture_device::{Frame, images::Saved};
use capture_types::{DeviceId, FrameSummary, JournalEntry, JournalRecord, SavedCapture};
use serde::Deserialize;

pub(super) mod stack;

#[derive(Deserialize)]
pub(super) struct Page {
    camera: Option<DeviceId>,
    before: Option<u64>,
    limit: Option<usize>,
}

#[derive(serde::Serialize)]
pub(super) struct CaptureRow {
    #[serde(flatten)]
    entry: JournalEntry,
    #[serde(skip_serializing_if = "Option::is_none")]
    uploaded_at_ms: Option<u64>,
}

fn issued(entry: &JournalEntry) -> Option<u64> {
    match &entry.record {
        JournalRecord::FrameSaved { issued, .. } => Some(*issued),
        _ => None,
    }
}

pub(super) async fn list(
    State(s): State<AppState>,
    query: Result<Query<Page>, QueryRejection>,
) -> ApiResult<Vec<CaptureRow>> {
    let Query(page) = query.map_err(|e| ApiError::BadRequest(e.body_text()))?;
    let limit = page.limit.unwrap_or(30).clamp(1, JOURNAL_PAGE_MAX);
    let items = s
        .rig
        .journal()
        .captures(page.camera.as_ref(), page.before, limit)
        .map_err(|e| ApiError::Internal(e.to_string()))?;
    let ids: Vec<_> = items.iter().filter_map(issued).collect();
    let uploaded = s
        .rig
        .journal()
        .upload_times(&ids)
        .map_err(|e| ApiError::Internal(e.to_string()))?;
    Ok(ok(items
        .into_iter()
        .map(|entry| CaptureRow {
            uploaded_at_ms: issued(&entry).and_then(|id| uploaded.get(&id).copied()),
            entry,
        })
        .collect()))
}

struct Capture {
    seq: u64,
    id: u64,
    camera: DeviceId,
    frame: Option<Box<FrameSummary>>,
    saved: Saved,
}

impl Capture {
    fn find(s: &AppState, id: u64) -> Result<Self, ApiError> {
        let entry = s
            .rig
            .journal()
            .capture(id)
            .map_err(|e| ApiError::Internal(e.to_string()))?;
        entry
            .and_then(Self::from_entry)
            .ok_or_else(|| ApiError::NotFound(format!("No capture #{id}")))
    }

    fn from_entry(entry: JournalEntry) -> Option<Self> {
        let JournalEntry {
            seq,
            device: Some(camera),
            record:
                JournalRecord::FrameSaved {
                    issued: id,
                    frame,
                    file,
                    bytes,
                    sha256,
                    ..
                },
            ..
        } = entry
        else {
            return None;
        };
        Some(Self {
            seq,
            id,
            camera,
            frame,
            saved: Saved {
                file,
                bytes,
                sha256,
            },
        })
    }

    async fn load(&self, s: &AppState) -> Result<Frame, ApiError> {
        let images = s
            .rig
            .images()
            .cloned()
            .ok_or_else(|| ApiError::NotFound("No image folder".into()))?;
        let (id, saved) = (self.id, self.saved.clone());
        tokio::task::spawn_blocking(move || images.load(&saved, id))
            .await
            .map_err(|e| ApiError::Internal(e.to_string()))?
            .map_err(ApiError::NotFound)
    }
}

/// Always read from storage. The check must work after a preview has
/// been cached, even when the device has since been removed.
pub(super) async fn check(
    State(s): State<AppState>,
    Path(id): Path<u64>,
) -> Result<Response, ApiError> {
    use capture_types::{CaptureCheck, FileCheck, FileProblem, ImageFormat};
    let Capture {
        camera,
        frame,
        saved,
        ..
    } = Capture::find(&s, id)?;
    let images = s.rig.images().cloned();
    let permit = s.previews.acquire().await;
    let check = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let verified = images
            .ok_or(FileProblem::Unavailable)
            .and_then(|store| store.verify(&saved, id, &camera, frame.as_deref()));
        let result = match verified {
            Ok(frame) => FileCheck::Verified {
                image_type: frame.image_type,
                width: frame.width,
                height: frame.height,
                exposure_seconds: frame.exposure_seconds,
                started_at_ms: frame.started_at_ms,
                plan_capture_id: frame.plan_capture_id,
            },
            Err(reason) => FileCheck::Failed { reason },
        };
        CaptureCheck {
            id,
            camera,
            backend: frame.as_ref().and_then(|summary| summary.backend),
            checked_at_ms: super::report::now_ms(),
            format: ImageFormat::of_capture(&saved.file),
            receipt_bytes: saved.bytes,
            receipt_sha256: saved.sha256,
            result,
        }
    })
    .await
    .map_err(|e| ApiError::Internal(e.to_string()))?;
    Ok(([(header::CACHE_CONTROL, "no-store")], ok(check)).into_response())
}

pub(super) async fn details(
    State(s): State<AppState>,
    Path(id): Path<u64>,
) -> ApiResult<SavedCapture> {
    let saved = Capture::find(&s, id)?;
    // Old journals have the file and its digest but no copy of the header.
    let frame = match saved.frame {
        Some(summary) => *summary,
        None => saved.load(&s).await?.summary,
    };
    let (analysis, solve) = s
        .rig
        .journal()
        .findings(id)
        .map_err(|e| ApiError::Internal(e.to_string()))?;
    let uploaded_at_ms = s
        .rig
        .journal()
        .upload_times(&[id])
        .map_err(|e| ApiError::Internal(e.to_string()))?
        .get(&id)
        .copied();
    Ok(ok(SavedCapture {
        uploaded_at_ms,
        camera: saved.camera,
        frame,
        analysis,
        solve,
    }))
}

pub(super) async fn image(
    State(s): State<AppState>,
    Path(id): Path<u64>,
    query: Result<Query<super::preview::View>, QueryRejection>,
) -> Result<Response, ApiError> {
    let Query(view) = query.map_err(|e| ApiError::BadRequest(e.body_text()))?;
    let saved = Capture::find(&s, id)?;
    let permit = s.previews.acquire().await;
    // Recheck the file for a new overview. Tiles of that capture can
    // share the already verified pixels, even when requested together.
    let mut reviewed = s.reviewed.lock().await;
    let frame = match reviewed.as_ref() {
        Some((key, frame)) if view.is_tile() && *key == id => frame.clone(),
        _ => {
            *reviewed = None;
            let frame = saved.load(&s).await?;
            *reviewed = Some((id, frame.clone()));
            frame
        }
    };
    drop(reviewed);
    preview_response(frame, view, permit).await
}
