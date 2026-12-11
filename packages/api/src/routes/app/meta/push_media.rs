use flow_like_storage::object_store::ObjectStoreExt;
use std::{sync::Arc, time::Duration};

use crate::{
    entity::meta,
    error::ApiError,
    middleware::jwt::AppUser,
    routes::app::meta::{MediaItem, MediaQuery, MetaMode, MetaQuery, artwork, media_item_name},
    state::AppState,
};
use axum::{
    Extension, Json,
    extract::{Path, Query, State},
};
use flow_like_types::{anyhow, create_id};
use sea_orm::{ActiveModelTrait, ActiveValue::Set};
use utoipa::ToSchema;

#[derive(Debug, serde::Serialize, ToSchema)]
pub struct PushMediaResponse {
    pub signed_url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub upload_id: Option<String>,
}

#[utoipa::path(
    put,
    path = "/apps/{app_id}/meta/media",
    tag = "meta",
    description = "Get a signed upload URL for metadata media.",
    params(
        ("app_id" = String, Path, description = "Application ID"),
        ("language" = Option<String>, Query, description = "Language code (default en)"),
        ("template_id" = Option<String>, Query, description = "Template ID"),
        ("course_id" = Option<String>, Query, description = "Course ID"),
        ("widget_id" = Option<String>, Query, description = "Widget ID"),
        ("group_id" = Option<String>, Query, description = "Suite (app group) ID"),
        ("item" = String, Query, description = "Media item: icon, thumbnail, preview"),
        ("extension" = String, Query, description = "File extension (e.g. png, webp)"),
        ("completion" = Option<bool>, Query, description = "Stage artwork until POST /media/{upload_id}/complete succeeds")
    ),
    responses(
        (status = 200, description = "Signed upload URL", body = PushMediaResponse),
        (status = 401, description = "Unauthorized"),
        (status = 403, description = "Forbidden"),
        (status = 404, description = "Not found")
    ),
    security(
        ("bearer_auth" = []),
        ("api_key" = []),
        ("pat" = [])
    )
)]
#[tracing::instrument(name = "PUT /apps/{app_id}/meta/media", skip(state, user, query))]
pub async fn push_media(
    State(state): State<AppState>,
    Extension(user): Extension<AppUser>,
    Path(app_id): Path<String>,
    Query(query): Query<MediaQuery>,
) -> Result<Json<PushMediaResponse>, ApiError> {
    let mode = MetaMode::from_media_query(&query, &app_id);
    mode.ensure_write_permission(&user, &app_id, &state).await?;
    let language = query.language.clone().unwrap_or_else(|| "en".to_string());
    let media_prefix = mode.media_prefix(&app_id);
    if query.completion {
        let metadata = mode
            .find_existing_meta(&language, &state.db)
            .await?
            .ok_or(ApiError::NOT_FOUND)?;
        let (signed_url, upload_id) = artwork::prepare(
            &state,
            &user.sub()?,
            &metadata,
            &media_prefix,
            query.item,
            &query.extension,
        )
        .await?;
        return Ok(Json(PushMediaResponse {
            signed_url,
            upload_id: Some(upload_id),
        }));
    }
    let item_id = create_id();
    let item_name = media_item_name(&item_id, &query.extension)?;
    let mode = Arc::new(mode);
    let query = Arc::new(query);

    // The row points at the new media id once this commits; the old file is
    // removed and the upload URL signed only afterwards, so no S3 round trip
    // ever runs inside the transaction.
    let replaced = state
        .transaction(|txn| {
            let mode = mode.clone();
            let query = query.clone();
            let language = language.clone();
            let item_id = item_id.clone();
            Box::pin(async move {
                let existing_meta = mode
                    .find_existing_meta(&language, txn)
                    .await?
                    .ok_or(ApiError::NOT_FOUND)?;

                let mut model: meta::ActiveModel = existing_meta.clone().into();
                model.updated_at = Set(chrono::Utc::now().fixed_offset());

                let replaced = match &query.item {
                    MediaItem::Icon => {
                        model.icon = Set(Some(item_id));
                        existing_meta.icon
                    }
                    MediaItem::Thumbnail => {
                        model.thumbnail = Set(Some(item_id));
                        existing_meta.thumbnail
                    }
                    MediaItem::Preview => {
                        let mut existing_preview = existing_meta.preview_media.unwrap_or_default();
                        existing_preview.push(item_id);
                        model.preview_media = Set(Some(existing_preview));
                        None
                    }
                };

                model.update(txn).await?;
                Ok::<_, ApiError>(replaced)
            })
        })
        .await?;

    let master_store = state.master_credentials().await?;
    let master_store = master_store.to_store(false).await?;

    if let Some(replaced) = replaced {
        let path = media_prefix.clone().join(format!("{}.webp", replaced));
        if let Err(err) = master_store.as_generic().delete(&path).await {
            tracing::error!("Failed to delete replaced media at {}: {:?}", path, err);
        }
    }

    let path = media_prefix.join(item_name.clone());
    let signed_url = master_store
        .sign("PUT", &path, Duration::from_secs(60 * 60 * 24))
        .await
        .map_err(|e| {
            let id = create_id();
            tracing::error!(
                "[{}] Failed to sign URL for media item '{}' - {:?}",
                id,
                item_name,
                e
            );
            ApiError::internal_error(anyhow!("Failed to create signed URL, reference ID: {}", id))
        })?;

    Ok(Json(PushMediaResponse {
        signed_url: signed_url.to_string(),
        upload_id: None,
    }))
}

#[utoipa::path(
    post,
    path = "/apps/{app_id}/meta/media/{upload_id}/complete",
    tag = "meta",
    description = "Validate and publish staged artwork, then update its metadata. Uses the same language and target query as preparation.",
    params(
        ("app_id" = String, Path), ("upload_id" = String, Path),
        ("language" = Option<String>, Query, description = "Language used during preparation (default en)"),
        ("template_id" = Option<String>, Query), ("course_id" = Option<String>, Query),
        ("widget_id" = Option<String>, Query), ("group_id" = Option<String>, Query)
    ),
    responses(
        (status = 200, description = "Artwork published"),
        (status = 400, description = "Invalid or expired image upload"),
        (status = 403, description = "Upload owner or target permission mismatch"),
        (status = 409, description = "Upload incomplete or metadata changed")
    ),
    security(("bearer_auth" = []), ("api_key" = []), ("pat" = []))
)]
pub async fn complete_media(
    State(state): State<AppState>,
    Extension(user): Extension<AppUser>,
    Path((app_id, upload_id)): Path<(String, String)>,
    Query(query): Query<MetaQuery>,
) -> Result<Json<()>, ApiError> {
    let mode = MetaMode::new(&query, &app_id);
    mode.ensure_write_permission(&user, &app_id, &state).await?;
    let language = query.language.as_deref().unwrap_or("en");
    let metadata = mode
        .find_existing_meta(language, &state.db)
        .await?
        .ok_or(ApiError::NOT_FOUND)?;
    artwork::complete(
        &state,
        &user.sub()?,
        &metadata,
        &mode.media_prefix(&app_id),
        &upload_id,
    )
    .await?;
    Ok(Json(()))
}
