//! Saved frames are addressed only by journal ID. A caller never supplies
//! a filename. The image folder verifies content before decoding it.

use super::{ApiError, ApiResult, AppState, JOURNAL_PAGE_MAX, ok, preview_response};
use axum::extract::{Path, Query, State, rejection::QueryRejection};
use axum::response::Response;
use capture_device::{Frame, images::Saved};
use capture_types::{DeviceId, FrameSummary, JournalEntry, JournalRecord, SavedCapture};
use serde::Deserialize;

#[derive(Deserialize)]
pub(super) struct Page {
    camera: Option<DeviceId>,
    before: Option<u64>,
    limit: Option<usize>,
}

pub(super) async fn list(
    State(s): State<AppState>,
    query: Result<Query<Page>, QueryRejection>,
) -> ApiResult<Vec<JournalEntry>> {
    let Query(page) = query.map_err(|e| ApiError::BadRequest(e.body_text()))?;
    let limit = page.limit.unwrap_or(30).clamp(1, JOURNAL_PAGE_MAX);
    let items = s
        .rig
        .journal()
        .captures(page.camera.as_ref(), page.before, limit)
        .map_err(|e| ApiError::Internal(e.to_string()))?;
    Ok(ok(items))
}

struct Capture {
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
        let Some(JournalEntry {
            device: Some(camera),
            record:
                JournalRecord::FrameSaved {
                    frame,
                    file,
                    bytes,
                    sha256,
                    ..
                },
            ..
        }) = entry
        else {
            return Err(ApiError::NotFound(format!("No capture #{id}")));
        };
        Ok(Self {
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
    Ok(ok(SavedCapture {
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
    let permit = super::preview_permit(&s).await?;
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
