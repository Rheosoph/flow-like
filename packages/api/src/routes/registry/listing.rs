//! Package Explore listing visibility, set by the package owner.

use crate::audit::TxnAudit;
use crate::audit::record::package_scope;
use crate::audit_branch_in;
use crate::entity::wasm_package;
use crate::error::ApiError;
use crate::middleware::jwt::AppUser;
use crate::state::AppState;
use axum::extract::{Path, State};
use axum::{Extension, Json};
use sea_orm::{ActiveModelTrait, ActiveValue::Set, EntityTrait};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

#[derive(Debug, Deserialize, ToSchema)]
pub struct UpdatePackageListingRequest {
    /// Whether this package appears in Store Explore and public registry search.
    pub listed: bool,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct PackageListingResponse {
    pub listed: bool,
}

/// PATCH /registry/package/{package_id}/listing
#[utoipa::path(
    patch,
    path = "/registry/package/{package_id}/listing",
    tag = "registry",
    description = "Show or hide a package in Store Explore and public registry search. Only the package owner can change this. Existing apps and forks keep using the package either way.",
    params(("package_id" = String, Path, description = "Package ID")),
    request_body = UpdatePackageListingRequest,
    responses(
        (status = 200, description = "Listing updated", body = PackageListingResponse),
        (status = 403, description = "Only the package owner can update listing visibility"),
        (status = 404, description = "Package not found"),
        (status = 503, description = "WASM registry not configured")
    ),
    security(("bearer_auth" = []))
)]
pub async fn update_listing(
    State(state): State<AppState>,
    Extension(user): Extension<AppUser>,
    Path(package_id): Path<String>,
    Json(body): Json<UpdatePackageListingRequest>,
) -> Result<Json<PackageListingResponse>, ApiError> {
    let sub = user.sub()?;

    state
        .wasm_registry
        .as_ref()
        .ok_or_else(|| ApiError::service_unavailable("WASM registry not configured"))?;

    crate::ensure_wasm_permission!(state, &sub, &package_id, WasmPackagePermission::Owner);

    let package = wasm_package::Entity::find_by_id(&package_id)
        .one(&state.db)
        .await?
        .ok_or_else(|| ApiError::not_found("Package not found"))?;

    let mut active: wasm_package::ActiveModel = package.into();
    active.listed = Set(Some(body.listed));
    active.updated_at = Set(chrono::Utc::now().fixed_offset());
    let audit = TxnAudit::resolve(&state, &user).await;
    state
        .transaction(|txn| {
            let active = active.clone();
            let package_id = package_id.clone();
            let listed = body.listed;
            let audit = audit.clone();
            Box::pin(async move {
                active.update(txn).await?;
                audit_branch_in!(
                    txn,
                    audit,
                    package_scope(&package_id),
                    "registry.listing.update",
                    "WasmPackage",
                    package_id,
                    serde_json::json!({ "listed": listed })
                )?;
                Ok::<(), ApiError>(())
            })
        })
        .await?;

    crate::routes::store::explore::invalidate_live_explore_cache(&state).await;

    Ok(Json(PackageListingResponse {
        listed: body.listed,
    }))
}
