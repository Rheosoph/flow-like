use crate::{error::ApiError, middleware::jwt::AppUser, state::AppState};
use axum::{
    Extension,
    extract::{Path, State},
    http::StatusCode,
};

#[utoipa::path(
    post,
    path = "/apps/{app_id}/activity",
    tag = "apps",
    description = "Tell the platform you opened this app, so its scheduled events keep running. Apps nobody opens for 30 days have their schedules paused.",
    params(("app_id" = String, Path, description = "Application ID")),
    responses(
        (status = 204, description = "Activity recorded"),
        (status = 401, description = "Sign in to record activity"),
        (status = 403, description = "The caller has no access to the app")
    ),
    security(("bearer_auth" = []), ("api_key" = []), ("pat" = []))
)]
#[tracing::instrument(name = "POST /apps/{app_id}/activity", skip(state, user))]
pub async fn record_activity(
    State(state): State<AppState>,
    Extension(user): Extension<AppUser>,
    Path(app_id): Path<String>,
) -> Result<StatusCode, ApiError> {
    user.app_permission(&app_id, &state).await?;
    crate::app_activity::touch_for_person(&state, &user, &app_id);
    Ok(StatusCode::NO_CONTENT)
}
