//! The picture of a bot's look. Looks are drawn by clients only, so a client that shows a bot
//! uploads its picture once per look; push notifications show it as the bot's avatar.

use crate::{
    entity::bot,
    error::ApiError,
    middleware::jwt::AppUser,
    notification_images::{
        bot_avatar_signed_url, bot_avatar_url, decode_inline_icon, store_bot_avatar,
    },
    state::AppState,
};
use axum::{
    Extension, Json,
    extract::{Path, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use flow_like_types::{Value, bot_notify::MUTE_KEY};
use sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QuerySelect, sea_query::Expr};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

/// Half the 24-hour signed URL lifetime, so a 304 response never revalidates a URL
/// with less than 12 hours of validity left.
const ETAG_BUCKET_SECS: i64 = 12 * 60 * 60;
const AVATAR_CACHE_CONTROL: &str = "private, max-age=3600";

#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct PutBotAvatarRequest {
    /// The appearance the picture shows, as the bot was read. Refused when the bot looks different now.
    #[schema(value_type = Object)]
    pub appearance: Value,
    /// A PNG, JPEG, GIF or WebP data URL of at most 512 KiB, stored as a PNG of at most 256 px.
    pub image: String,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct BotAvatar {
    /// A link to the picture of the bot's current look, valid for a day; empty until one is uploaded.
    pub url: Option<String>,
}

fn canonical(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut entries: Vec<_> = map.iter().filter(|(_, value)| !value.is_null()).collect();
            entries.sort_by_key(|(left, _)| *left);
            Value::Object(
                entries
                    .into_iter()
                    .map(|(key, value)| (key.clone(), canonical(value)))
                    .collect(),
            )
        }
        Value::Array(items) => Value::Array(items.iter().map(canonical).collect()),
        other => other.clone(),
    }
}

/// Names what a bot looks like: its appearance without the settings kept beside it, whatever
/// order its keys were written in.
pub(crate) fn look_digest(appearance: &Value) -> String {
    let mut look = appearance.clone();
    if let Some(map) = look.as_object_mut() {
        map.remove(MUTE_KEY);
    }
    blake3::hash(canonical(&look).to_string().as_bytes()).to_hex()[..32].to_string()
}

fn avatar_etag(look: &str) -> String {
    let bucket = chrono::Utc::now().timestamp() / ETAG_BUCKET_SECS;
    format!("\"{look}-1-{bucket}\"")
}

fn etag_matches(headers: &HeaderMap, etag: &str) -> bool {
    headers
        .get(header::IF_NONE_MATCH)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|raw| {
            raw.split(',').any(|candidate| {
                let candidate = candidate.trim();
                candidate == "*" || candidate == etag || candidate.strip_prefix("W/") == Some(etag)
            })
        })
}

async fn persist_avatar_look(
    state: &AppState,
    owner_id: &str,
    bot_id: &str,
    look: &str,
) -> Result<(), sea_orm::DbErr> {
    bot::Entity::update_many()
        .col_expr(bot::Column::AvatarLook, Expr::value(look.to_string()))
        .filter(bot::Column::Id.eq(bot_id))
        .filter(bot::Column::OwnerId.eq(owner_id))
        .filter(bot::Column::DeletedAt.is_null())
        .exec(&state.db)
        .await?;
    Ok(())
}

/// The link to the picture of the bot's current look, if a client uploaded one.
pub(crate) async fn current_avatar_url(
    state: &AppState,
    bot: &bot::Model,
) -> flow_like_types::Result<Option<String>> {
    let look = look_digest(&bot.appearance);
    if bot.avatar_look.as_deref() == Some(look.as_str()) {
        return Ok(Some(
            bot_avatar_signed_url(&state.content_bucket, &bot.owner_id, &bot.id, &look).await?,
        ));
    }
    let url = bot_avatar_url(&state.content_bucket, &bot.owner_id, &bot.id, &look).await?;
    if url.is_some()
        && let Err(error) = persist_avatar_look(state, &bot.owner_id, &bot.id, &look).await
    {
        tracing::warn!(%error, bot_id = %bot.id, "Failed to backfill Bot.avatarLook");
    }
    Ok(url)
}

async fn owned_bot_avatar_fields(
    state: &AppState,
    owner_id: &str,
    bot_id: &str,
) -> Result<(String, String, Value, Option<String>), ApiError> {
    bot::Entity::find()
        .select_only()
        .column(bot::Column::Id)
        .column(bot::Column::OwnerId)
        .column(bot::Column::Appearance)
        .column(bot::Column::AvatarLook)
        .filter(bot::Column::Id.eq(bot_id))
        .filter(bot::Column::OwnerId.eq(owner_id))
        .filter(bot::Column::DeletedAt.is_null())
        .into_tuple()
        .one(&state.db)
        .await?
        .ok_or_else(|| ApiError::not_found(format!("Bot '{bot_id}' not found")))
}

#[utoipa::path(
    get,
    path = "/bots/{bot_id}/avatar",
    tag = "Bots",
    description = "The picture of your bot's current look that push notifications show as its avatar.",
    params(("bot_id" = String, Path, description = "One of your bots")),
    responses(
        (status = 200, description = "The picture, or none when no picture of the current look was uploaded", body = BotAvatar),
        (status = 304, description = "The avatar has not changed since the caller's ETag"),
        (status = 404, description = "Not your bot")
    ),
    security(("bearer_auth" = []))
)]
#[tracing::instrument(name = "GET /bots/{bot_id}/avatar", skip_all)]
pub async fn get_bot_avatar(
    State(state): State<AppState>,
    Extension(user): Extension<AppUser>,
    Path(bot_id): Path<String>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let sub = user.sub()?;
    let (id, owner_id, appearance, avatar_look) =
        owned_bot_avatar_fields(&state, &sub, &bot_id).await?;
    let look = look_digest(&appearance);
    let etag = avatar_etag(&look);

    let url = if avatar_look.as_deref() == Some(look.as_str()) {
        if etag_matches(&headers, &etag) {
            let mut response = StatusCode::NOT_MODIFIED.into_response();
            let res_headers = response.headers_mut();
            if let Ok(value) = HeaderValue::from_str(&etag) {
                res_headers.insert(header::ETAG, value);
            }
            res_headers.insert(
                header::CACHE_CONTROL,
                HeaderValue::from_static(AVATAR_CACHE_CONTROL),
            );
            res_headers.insert(header::VARY, HeaderValue::from_static("Authorization"));
            return Ok(response);
        }
        Some(
            bot_avatar_signed_url(&state.content_bucket, &owner_id, &id, &look)
                .await
                .map_err(ApiError::internal_error)?,
        )
    } else {
        let url = bot_avatar_url(&state.content_bucket, &owner_id, &id, &look)
            .await
            .map_err(ApiError::internal_error)?;
        if url.is_some()
            && let Err(error) = persist_avatar_look(&state, &owner_id, &id, &look).await
        {
            tracing::warn!(%error, bot_id = %id, "Failed to backfill Bot.avatarLook");
        }
        url
    };

    let has_url = url.is_some();
    let mut response = Json(BotAvatar { url }).into_response();
    let res_headers = response.headers_mut();
    res_headers.insert(header::VARY, HeaderValue::from_static("Authorization"));
    if has_url {
        if let Ok(value) = HeaderValue::from_str(&etag) {
            res_headers.insert(header::ETAG, value);
        }
        res_headers.insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static(AVATAR_CACHE_CONTROL),
        );
    } else {
        res_headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    }
    Ok(response)
}

#[utoipa::path(
    put,
    path = "/bots/{bot_id}/avatar",
    tag = "Bots",
    description = "Upload the picture of your bot's current look, which push notifications show as its avatar. Pictures of its earlier looks are deleted.",
    params(("bot_id" = String, Path, description = "One of your bots")),
    request_body = PutBotAvatarRequest,
    responses(
        (status = 200, description = "The stored picture", body = BotAvatar),
        (status = 400, description = "The image is not a PNG, JPEG, GIF or WebP data URL of at most 512 KiB"),
        (status = 404, description = "Not your bot"),
        (status = 409, description = "The bot's look changed since it was read")
    ),
    security(("bearer_auth" = []))
)]
#[tracing::instrument(name = "PUT /bots/{bot_id}/avatar", skip_all)]
pub async fn put_bot_avatar(
    State(state): State<AppState>,
    Extension(user): Extension<AppUser>,
    Path(bot_id): Path<String>,
    Json(request): Json<PutBotAvatarRequest>,
) -> Result<Json<BotAvatar>, ApiError> {
    let sub = user.sub()?;
    let (id, owner_id, appearance, _) = owned_bot_avatar_fields(&state, &sub, &bot_id).await?;
    let look = look_digest(&appearance);
    if look_digest(&request.appearance) != look {
        return Err(ApiError::conflict(format!(
            "Bot '{bot_id}' looks different now; draw its current look and upload that"
        )));
    }
    let png = decode_avatar(&bot_id, request.image).await?;
    let url = save_avatar(&state, &owner_id, &id, &look, png)
        .await
        .map_err(ApiError::internal_error)?;
    Ok(Json(BotAvatar { url }))
}

async fn decode_avatar(bot_id: &str, image: String) -> Result<Vec<u8>, ApiError> {
    flow_like_types::tokio::task::spawn_blocking(move || decode_inline_icon(&image))
        .await
        .map_err(|error| ApiError::internal_error(error.into()))?
        .map_err(|error| {
            ApiError::bad_request(format!(
                "The picture of bot '{bot_id}' is unusable: {error}"
            ))
        })
}

async fn save_avatar(
    state: &AppState,
    owner_id: &str,
    bot_id: &str,
    look: &str,
    png: Vec<u8>,
) -> flow_like_types::Result<Option<String>> {
    store_bot_avatar(&state.content_bucket, owner_id, bot_id, look, png).await?;
    if let Err(error) = persist_avatar_look(state, owner_id, bot_id, look).await {
        tracing::warn!(%error, %bot_id, "Failed to persist Bot.avatarLook after upload");
    }
    let url = bot_avatar_signed_url(&state.content_bucket, owner_id, bot_id, look).await?;
    Ok(Some(url))
}

#[cfg(test)]
mod tests {
    use super::*;
    use flow_like_types::json::json;

    #[test]
    fn a_look_ignores_key_order_nulls_and_the_mute_switch() {
        let look = look_digest(&json!({
            "kind": "pip",
            "colors": { "body": "a", "ink": "b" },
            "skills": ["web"],
            "variant": "gold",
        }));
        assert_eq!(
            look,
            look_digest(&json!({
                "mute_notifications": true,
                "variant": "gold",
                "colors": { "ink": "b", "body": "a" },
                "halo": null,
                "skills": ["web"],
                "kind": "pip",
            }))
        );
        assert_eq!(
            look,
            look_digest(&json!({
                "colors": { "body": "a", "ink": "b" },
                "kind": "pip",
                "mute_notifications": false,
                "skills": ["web"],
                "variant": "gold",
            }))
        );
        assert_ne!(look, look_digest(&json!({ "kind": "pip" })));
        assert_ne!(
            look,
            look_digest(&json!({
                "kind": "pip",
                "colors": { "body": "b", "ink": "a" },
                "skills": ["web"],
                "variant": "gold",
            }))
        );
    }
}
