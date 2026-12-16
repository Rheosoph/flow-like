use crate::{entity::app, error::ApiError, middleware::jwt::AppUser, state::AppState};
use axum::{
    Extension, Json,
    extract::{Path, State},
    http::header,
    response::{IntoResponse, Response},
};
use sea_orm::{ConnectionTrait, EntityTrait, QuerySelect};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

#[derive(Debug, Deserialize, Serialize, ToSchema)]
pub struct InterfaceApproval {
    /// A platform admin has approved this app's interface permission requests.
    pub approved: bool,
}

/// Read the platform's decision for the requested app. App authors control the manifest.
pub(crate) async fn load(db: &impl ConnectionTrait, app_id: &str) -> Result<bool, ApiError> {
    let approved = app::Entity::find_by_id(app_id)
        .select_only()
        .column(app::Column::InterfaceApproved)
        .into_tuple::<Option<bool>>()
        .one(db)
        .await?
        .ok_or(ApiError::NOT_FOUND)?;
    Ok(approved.unwrap_or(false))
}

#[utoipa::path(
    get,
    path = "/apps/{app_id}/interface-approval",
    tag = "apps",
    description = "Check whether a platform admin approved this app's interface permission requests. The approval grants no additional access to the app.",
    params(("app_id" = String, Path, description = "Application ID")),
    responses(
        (status = 200, description = "Current interface approval", body = InterfaceApproval),
        (status = 401, description = "Sign in to check the approval"),
        (status = 403, description = "The caller has no access to the app"),
        (status = 404, description = "Application not found")
    ),
    security(("bearer_auth" = []), ("api_key" = []), ("pat" = []))
)]
#[tracing::instrument(name = "GET /apps/{app_id}/interface-approval", skip(state, user))]
pub async fn get_interface_approval(
    State(state): State<AppState>,
    Extension(user): Extension<AppUser>,
    Path(app_id): Path<String>,
) -> Result<Response, ApiError> {
    // Both run-only members and members viewing a page or widget need this decision.
    user.app_permission_fresh(&app_id, &state).await?;
    let approved = load(&state.db, &app_id).await?;
    Ok((
        [(header::CACHE_CONTROL, "private, no-store")],
        Json(InterfaceApproval { approved }),
    )
        .into_response())
}
