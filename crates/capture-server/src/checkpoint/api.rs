use super::{AppState, Checkpoints, RecoveryPhase, RecoveryReport, RestartHold, Review};
use crate::{ApiError, ApiResult, ok, require_console};
use axum::{
    Json,
    extract::{State, rejection::JsonRejection},
    http::HeaderMap,
};
use capture_types::Role;
use serde::Deserialize;
use std::time::Duration;

const REVIEW_LIMIT: Duration = Duration::from_secs(120);

fn checkpoints(state: &AppState) -> Result<&Checkpoints, ApiError> {
    state
        .checkpoints
        .as_ref()
        .ok_or_else(|| ApiError::NotFound("No checkpoint".into()))
}

pub(in crate::checkpoint) fn report(book: &Checkpoints) -> RecoveryReport {
    let latest = book.lock();
    let mut report = latest.report.clone().expect("initialized");
    report.fault = latest.fault.as_ref().map(|_| "Check storage".into());
    report.checkpoint_at_ms = latest.point.as_ref().map(|p| p.at_ms);
    if latest.reviewed.is_none_or(|at| at.elapsed() > REVIEW_LIMIT) {
        report.review = None;
    }
    report
}

pub(crate) async fn status(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> ApiResult<RecoveryReport> {
    let mut current = report(checkpoints(&state)?);
    if require_console(&headers).is_err() || state.access.check(&headers, Role::Configure).is_err()
    {
        current.review = None;
    }
    Ok(ok(current))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Request {
    session: String,
    review: Option<String>,
}

fn request(
    state: &AppState,
    headers: &HeaderMap,
    body: Result<Json<Request>, JsonRejection>,
    accept: bool,
) -> ApiResult<RecoveryReport> {
    state.access.check(headers, Role::Configure)?;
    require_console(headers)?;
    let Json(request) = body.map_err(|e| ApiError::BadRequest(e.body_text()))?;
    let book = checkpoints(state)?;
    let mut latest = book.lock();
    let fresh = latest
        .reviewed
        .is_some_and(|at| at.elapsed() <= REVIEW_LIMIT);
    let last = latest.report.as_mut().expect("initialized");
    if request.session != last.session
        || !matches!(last.phase, RecoveryPhase::Review | RecoveryPhase::Blocked)
    {
        return Err(ApiError::BadRequest("Refresh Run".into()));
    }
    if accept
        && (last.phase != RecoveryPhase::Review
            || !fresh
            || request.review.is_none()
            || last.review != request.review)
    {
        return Err(ApiError::BadRequest("Check equipment again".into()));
    }
    let work = Review {
        actor: capture_device::operator::current(),
        accept: accept.then(|| last.clone()),
    };
    state.safety.set_restart(Some(RestartHold::Checking));
    last.phase = RecoveryPhase::Checking;
    last.review = None;
    latest.reviewed = None;
    latest.request = Some(work);
    drop(latest);
    book.publish(state);
    book.0.wake.notify_one();
    Ok(ok(report(book)))
}

pub(crate) async fn check(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Result<Json<Request>, JsonRejection>,
) -> ApiResult<RecoveryReport> {
    request(&state, &headers, body, false)
}
pub(crate) async fn confirm(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Result<Json<Request>, JsonRejection>,
) -> ApiResult<RecoveryReport> {
    request(&state, &headers, body, true)
}
