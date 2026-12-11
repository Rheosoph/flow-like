//! Update package status

use crate::audit;
use crate::error::ApiError;
use crate::middleware::jwt::AppUser;
use crate::permission::global_permission::GlobalPermission;
use crate::state::AppState;
use axum::extract::{Path, State};
use axum::{Extension, Json};
use serde::Deserialize;
use utoipa::ToSchema;

#[derive(Debug, Deserialize, ToSchema)]
pub struct UpdateRequest {
    pub status: Option<String>,
    pub verified: Option<bool>,
    pub listed: Option<bool>,
}

#[utoipa::path(
    patch,
    path = "/admin/packages/{package_id}",
    tag = "admin",
    params(
        ("package_id" = String, Path, description = "Package ID to update")
    ),
    request_body = UpdateRequest,
    responses(
        (status = 200, description = "Package updated successfully"),
        (status = 401, description = "Unauthorized"),
        (status = 403, description = "Forbidden")
    )
)]
pub async fn update_package(
    State(state): State<AppState>,
    Extension(user): Extension<AppUser>,
    Path(package_id): Path<String>,
    Json(request): Json<UpdateRequest>,
) -> Result<Json<()>, ApiError> {
    user.check_global_permission(&state, GlobalPermission::ManagePackages)
        .await?;

    let registry = state
        .wasm_registry
        .as_ref()
        .ok_or_else(|| ApiError::bad_request("WASM registry not configured"))?;

    if request.status.is_some() || request.verified.is_some() || request.listed.is_some() {
        registry
            .update_package_admin(
                &package_id,
                request.status.as_deref(),
                request.verified,
                request.listed,
            )
            .await?;
    }

    if request.listed.is_some() {
        crate::routes::store::explore::invalidate_live_explore_cache(&state).await;
    }

    audit!(
        state,
        user,
        "admin.package.update",
        "WasmPackage",
        package_id
    );
    Ok(Json(()))
}
