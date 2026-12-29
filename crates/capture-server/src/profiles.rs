//! Configure-only setup storage and the guarded, shared path for reconnecting.
use super::{
    ApiError, ApiResult, AppState, DeviceError, Equipment, HeaderMap, Json, JsonRejection, State,
    at_rest, equipment, ok,
};
use capture_types::{ProfileEdit, ProfileSwitch, SetupProfiles, SetupState};
use std::sync::Arc;

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, ApiError> + Send + 'static,
) -> ApiResult<T> {
    Ok(ok(tokio::task::spawn_blocking(work)
        .await
        .map_err(|e| ApiError::Internal(e.to_string()))??))
}
fn reject(why: String) -> ApiError {
    ApiError::Device(DeviceError::Rejected(why))
}

pub(super) async fn list(
    State(s): State<AppState>,
    headers: HeaderMap,
) -> ApiResult<SetupProfiles> {
    let equipment = equipment(&s, &headers)?;
    blocking(move || equipment.profiles().map_err(reject)).await
}

pub(super) async fn edit(
    State(s): State<AppState>,
    headers: HeaderMap,
    body: Result<Json<ProfileEdit>, JsonRejection>,
) -> ApiResult<SetupProfiles> {
    let equipment = equipment(&s, &headers)?;
    let Json(edit) = body.map_err(|e| ApiError::BadRequest(e.body_text()))?;
    blocking(move || equipment.edit_profile(edit).map_err(reject)).await
}

pub(super) async fn activate(
    State(s): State<AppState>,
    headers: HeaderMap,
    body: Result<Json<ProfileSwitch>, JsonRejection>,
) -> ApiResult<SetupState> {
    let equipment = equipment(&s, &headers)?;
    let Json(choice) = body.map_err(|e| ApiError::BadRequest(e.body_text()))?;
    connect(s, equipment, move |e| e.switch_profile(choice)).await
}

pub(super) async fn connect(
    s: AppState,
    equipment: Arc<dyn Equipment>,
    change: impl FnOnce(&dyn Equipment) -> Result<SetupState, String> + Send + 'static,
) -> ApiResult<SetupState> {
    blocking(move || {
        let guard = s.rig.begin_setup().map_err(ApiError::Device)?;
        at_rest(&s, false)?;
        let before = equipment.state();
        let after = change(equipment.as_ref()).map_err(reject)?;
        if before.problem.is_some() || before.setup != after.setup {
            guard.replaced();
        }
        Ok(after)
    })
    .await
}
