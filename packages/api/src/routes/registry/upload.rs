//! Presigned upload URL endpoint for WASM binaries

use crate::entity::{wasm_package, wasm_package_version};
use crate::error::ApiError;
use crate::middleware::jwt::AppUser;
use crate::state::AppState;
use axum::extract::State;
use axum::{Extension, Json};
use flow_like_wasm_schema::widget_frame::is_valid_package_id;
use sea_orm::{ColumnTrait, EntityTrait, QueryFilter};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

#[derive(Debug, Deserialize, ToSchema)]
pub struct UploadUrlRequest {
    pub id: String,
    pub version: String,
    /// Also request an upload slot for the widget bundle (`.flwb`)
    #[serde(default)]
    pub widget_bundle: bool,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct UploadUrlResponse {
    pub upload_url: String,
    pub expires_in_secs: u64,
    /// Presigned PUT URL for the widget bundle (present when requested)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub widget_bundle_upload_url: Option<String>,
}

pub(crate) fn is_valid_upload_version(version: &str) -> bool {
    !version.is_empty()
        && version.len() <= 128
        && !version.contains("..")
        && !version.contains('/')
        && !version.contains('\\')
        && !version
            .bytes()
            .any(|b| b.is_ascii_control() || b.is_ascii_whitespace())
}

/// POST /registry/upload-url
/// Get presigned PUT URLs for uploading package artifacts (WASM binary and,
/// when requested, the widget bundle) to temporary storage.
#[utoipa::path(
    post,
    path = "/registry/upload-url",
    tag = "registry",
    request_body = UploadUrlRequest,
    responses(
        (status = 200, description = "Presigned upload URLs for the package artifacts", body = UploadUrlResponse),
        (status = 400, description = "Invalid request"),
        (status = 401, description = "Authentication required"),
        (status = 403, description = "Not authorized to publish to this package"),
        (status = 409, description = "This version already exists, or the package id differs from an existing one only in letter case"),
        (status = 503, description = "WASM registry not configured")
    ),
    security(("bearer_auth" = []))
)]
pub async fn get_upload_url(
    State(state): State<AppState>,
    Extension(user): Extension<AppUser>,
    Json(request): Json<UploadUrlRequest>,
) -> Result<Json<UploadUrlResponse>, ApiError> {
    let sub = user
        .sub()
        .map_err(|_| ApiError::unauthorized("Authentication required"))?;

    if sub.is_empty() {
        return Err(ApiError::unauthorized("Authentication required"));
    }

    if request.id.is_empty() || request.version.is_empty() {
        return Err(ApiError::bad_request("id and version are required"));
    }

    if !is_valid_package_id(&request.id) {
        return Err(ApiError::bad_request(
            "Invalid package id: use only letters, digits, '.', '_' and '-'",
        ));
    }

    if !is_valid_upload_version(&request.version) {
        return Err(ApiError::bad_request("Invalid package version"));
    }

    let registry = state
        .wasm_registry
        .as_ref()
        .ok_or_else(|| ApiError::service_unavailable("WASM registry not configured"))?;

    if wasm_package::Entity::find_by_id(&request.id)
        .one(&state.db)
        .await
        .map_err(|e| ApiError::internal(format!("DB error: {}", e)))?
        .is_some()
    {
        crate::ensure_wasm_permission!(
            state,
            &sub,
            &request.id,
            crate::permission::wasm_package_permission::WasmPackagePermission::Maintainer
        );
    } else if let Some(taken) = super::check_id::look_alike_id(&state.db, &request.id).await? {
        return Err(ApiError::conflict(format!(
            "Package id '{}' differs from the existing '{}' only in letter case or a trailing dot. Choose another id.",
            request.id, taken
        )));
    }

    let existing_version = wasm_package_version::Entity::find()
        .filter(wasm_package_version::Column::PackageId.eq(&request.id))
        .filter(wasm_package_version::Column::Version.eq(&request.version))
        .one(&state.db)
        .await
        .map_err(|e| ApiError::internal(format!("DB error: {}", e)))?;

    if existing_version.is_some() {
        return Err(ApiError::conflict(format!(
            "Version {} already exists for package '{}'. Please bump the version and try again.",
            request.version, request.id
        )));
    }

    let tmp_path = format!("tmp/wasm/{}/{}/{}.wasm", sub, request.id, request.version);

    let upload_url = registry
        .get_upload_url(&tmp_path)
        .await
        .map_err(|e| ApiError::internal(format!("Failed to generate upload URL: {}", e)))?;

    let widget_bundle_upload_url = if request.widget_bundle {
        let bundle_tmp_path = format!(
            "tmp/widget-bundles/{}/{}/{}.flwb",
            sub, request.id, request.version
        );
        Some(
            registry
                .get_upload_url(&bundle_tmp_path)
                .await
                .map_err(|e| {
                    ApiError::internal(format!(
                        "Failed to generate widget bundle upload URL: {}",
                        e
                    ))
                })?,
        )
    } else {
        None
    };

    Ok(Json(UploadUrlResponse {
        upload_url,
        expires_in_secs: 3600,
        widget_bundle_upload_url,
    }))
}

#[cfg(test)]
mod tests {
    use super::is_valid_upload_version;

    #[test]
    fn valid_upload_versions_are_accepted() {
        for version in [
            "0.1.0",
            "1.2.3",
            "1.0.0-alpha.1",
            "2.0.0+build.42",
            "v1.0.0-rc_1",
        ] {
            assert!(is_valid_upload_version(version), "{version:?}");
        }
    }

    #[test]
    fn unsafe_or_malformed_upload_versions_are_rejected() {
        let too_long = "1".repeat(129);
        for version in [
            "",
            "..",
            "1..0",
            "1.0/2",
            "1.0\\2",
            "1.0 0",
            "1.0\t0",
            "1.0\n0",
            "1.0\x000",
            too_long.as_str(),
        ] {
            assert!(!is_valid_upload_version(version), "{version:?}");
        }
    }
}
