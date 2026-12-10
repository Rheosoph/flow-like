use std::time::Duration;

use crate::{
    entity::meta,
    error::ApiError,
    media_transform::{MediaImageMode, load_webp},
    state::AppState,
};
use flow_like_storage::{
    Path,
    object_store::{
        Attribute, Error as StoreError, ObjectStore, ObjectStoreExt, PutMode, PutOptions,
    },
};
use sea_orm::{ActiveValue::Set, ColumnTrait, EntityTrait, QueryFilter};
use serde::{Deserialize, Serialize};

use super::MediaItem;

const UPLOAD_LIFETIME: i64 = 3600;

#[derive(Serialize, Deserialize)]
struct PendingArtwork {
    user_id: String,
    meta_id: String,
    prefix: String,
    revision: chrono::DateTime<chrono::FixedOffset>,
    item: MediaItem,
    extension: String,
    expires_at: i64,
}

fn upload_path(upload_id: &str, filename: &str) -> Path {
    Path::from("artwork-uploads").join(upload_id).join(filename)
}

fn check_id(upload_id: &str) -> Result<(), ApiError> {
    if upload_id.is_empty()
        || upload_id.len() > 128
        || !upload_id.bytes().all(|byte| byte.is_ascii_alphanumeric())
    {
        return Err(ApiError::bad_request("Invalid artwork upload ID"));
    }
    Ok(())
}

fn image_extension(extension: &str) -> Result<String, ApiError> {
    let extension = super::sanitize_ext(Some(extension))
        .ok_or_else(|| ApiError::bad_request("Unsupported artwork image extension"))?;
    if !matches!(
        extension.as_str(),
        "webp" | "png" | "jpg" | "jpeg" | "jfif" | "gif" | "bmp"
    ) {
        return Err(ApiError::bad_request(
            "Use a PNG, JPEG, WebP, GIF or BMP artwork image",
        ));
    }
    Ok(extension)
}

/// The signed URL can write only private staging bytes. Metadata and published
/// WebP paths remain unchanged until completion validates and stores the image.
pub(crate) async fn prepare(
    state: &AppState,
    user_id: &str,
    metadata: &meta::Model,
    prefix: &Path,
    item: MediaItem,
    extension: &str,
) -> Result<(String, String), ApiError> {
    let upload_id = flow_like_types::create_id();
    let extension = image_extension(extension)?;
    let pending = PendingArtwork {
        user_id: user_id.to_owned(),
        meta_id: metadata.id.clone(),
        prefix: prefix.to_string(),
        revision: metadata.updated_at,
        item,
        extension: extension.clone(),
        expires_at: chrono::Utc::now().timestamp() + UPLOAD_LIFETIME,
    };
    let store = state.master_credentials().await?.to_store(false).await?;
    store
        .as_generic()
        .put_opts(
            &upload_path(&upload_id, "pending.json"),
            serde_json::to_vec(&pending)?.into(),
            PutOptions {
                mode: PutMode::Create,
                ..Default::default()
            },
        )
        .await?;
    let signed_url = store
        .sign(
            "PUT",
            &upload_path(&upload_id, &format!("source.{extension}")),
            Duration::from_secs(UPLOAD_LIFETIME as u64),
        )
        .await?;
    Ok((signed_url.to_string(), upload_id))
}

fn references(metadata: &meta::Model, item: MediaItem, upload_id: &str) -> bool {
    match item {
        MediaItem::Icon => metadata.icon.as_deref() == Some(upload_id),
        MediaItem::Thumbnail => metadata.thumbnail.as_deref() == Some(upload_id),
        MediaItem::Preview => metadata
            .preview_media
            .as_ref()
            .is_some_and(|items| items.iter().any(|id| id == upload_id)),
    }
}

fn validate_binding(
    pending: &PendingArtwork,
    user_id: &str,
    metadata: &meta::Model,
    prefix: &Path,
    upload_id: &str,
) -> Result<bool, ApiError> {
    if pending.user_id != user_id
        || pending.meta_id != metadata.id
        || pending.prefix != prefix.to_string()
    {
        return Err(ApiError::FORBIDDEN);
    }
    // Retry a lost success response, without re-reading a still writable upload.
    if references(metadata, pending.item, upload_id) {
        return Ok(true);
    }
    if pending.expires_at < chrono::Utc::now().timestamp() {
        return Err(ApiError::bad_request(
            "Artwork upload expired. Select the image again",
        ));
    }
    if pending.revision != metadata.updated_at {
        return Err(ApiError::conflict(
            "Metadata changed while artwork was uploading. Reload and select the image again",
        ));
    }
    Ok(false)
}

async fn publish(
    store: &dyn ObjectStore,
    pending: &PendingArtwork,
    prefix: &Path,
    upload_id: &str,
) -> Result<(), ApiError> {
    let published = prefix.clone().join(format!("{upload_id}.webp"));
    match store.head(&published).await {
        Ok(_) => return Ok(()),
        Err(StoreError::NotFound { .. }) => {}
        Err(error) => return Err(error.into()),
    }
    let extension = image_extension(&pending.extension)?;
    let source = upload_path(upload_id, &format!("source.{extension}"));
    let bytes = load_webp(store, &source, MediaImageMode::Normalize).await?;
    let Some(bytes) = bytes else {
        // Another completion may publish and remove staging while this request
        // waits for the image converter. The immutable result wins that race.
        return match store.head(&published).await {
            Ok(_) => Ok(()),
            Err(StoreError::NotFound { .. }) => {
                Err(ApiError::conflict("Artwork upload has not finished"))
            }
            Err(error) => Err(error.into()),
        };
    };
    let options = PutOptions {
        mode: PutMode::Create,
        attributes: [(Attribute::ContentType, "image/webp".to_owned())]
            .into_iter()
            .collect(),
        ..Default::default()
    };
    match store.put_opts(&published, bytes.into(), options).await {
        Ok(_) | Err(StoreError::AlreadyExists { .. }) => Ok(()),
        Err(error) => Err(error.into()),
    }
}

async fn commit<C: sea_orm::ConnectionTrait>(
    db: &C,
    metadata: &meta::Model,
    pending: &PendingArtwork,
    upload_id: &str,
) -> Result<sea_orm::UpdateResult, ApiError> {
    let mut changes = meta::ActiveModel {
        updated_at: Set(chrono::Utc::now()
            .fixed_offset()
            .max(metadata.updated_at + chrono::Duration::milliseconds(1))),
        ..Default::default()
    };
    match pending.item {
        MediaItem::Icon => changes.icon = Set(Some(upload_id.to_owned())),
        MediaItem::Thumbnail => changes.thumbnail = Set(Some(upload_id.to_owned())),
        MediaItem::Preview => {
            let mut previews = metadata.preview_media.clone().unwrap_or_default();
            previews.push(upload_id.to_owned());
            changes.preview_media = Set(Some(previews));
        }
    }
    let result = meta::Entity::update_many()
        .set(changes)
        .filter(meta::Column::Id.eq(&metadata.id))
        .filter(meta::Column::UpdatedAt.eq(pending.revision))
        .exec(db)
        .await?;
    Ok(result)
}

/// Call only after rechecking the route's write permission and loading its meta row.
pub(crate) async fn complete(
    state: &AppState,
    user_id: &str,
    metadata: &meta::Model,
    prefix: &Path,
    upload_id: &str,
) -> Result<(), ApiError> {
    check_id(upload_id)?;
    let store = state.master_credentials().await?.to_store(false).await?;
    let store = store.as_generic();
    let pending = match store.get(&upload_path(upload_id, "pending.json")).await {
        Ok(pending) => pending,
        Err(StoreError::NotFound { .. }) => {
            return Err(ApiError::bad_request("Artwork upload not found"));
        }
        Err(error) => return Err(error.into()),
    };
    let pending: PendingArtwork = serde_json::from_slice(&pending.bytes().await?)?;
    if validate_binding(&pending, user_id, metadata, prefix, upload_id)? {
        return Ok(());
    }
    publish(store.as_ref(), &pending, prefix, upload_id).await?;

    let result = commit(&state.db, metadata, &pending, upload_id).await?;
    if result.rows_affected != 1 {
        let current = meta::Entity::find_by_id(&metadata.id)
            .one(&state.db)
            .await?;
        if !current
            .as_ref()
            .is_some_and(|current| references(current, pending.item, upload_id))
        {
            return Err(ApiError::conflict(
                "Metadata changed while artwork was uploading. Reload and select the image again",
            ));
        }
    }
    // Old artwork can be shared by other translations or templates. Retain it;
    // explicit media deletion owns removing published files.
    let source = upload_path(upload_id, &format!("source.{}", pending.extension));
    if let Err(error) = store.delete(&source).await {
        tracing::warn!("Could not remove completed artwork staging object: {error:?}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use flow_like_storage::object_store::memory::InMemory;
    use sea_orm::{ActiveModelTrait, ConnectOptions, ConnectionTrait, Database};

    fn metadata() -> meta::Model {
        let mut metadata = meta::Model::from(flow_like::bit::Metadata::default());
        metadata.id = "meta1".into();
        metadata.lang = "en".into();
        metadata.icon = Some("original".into());
        metadata.updated_at = chrono::DateTime::parse_from_rfc3339("2026-01-01T12:00:00Z").unwrap();
        metadata
    }

    fn pending(metadata: &meta::Model) -> PendingArtwork {
        PendingArtwork {
            user_id: "owner".into(),
            meta_id: metadata.id.clone(),
            prefix: "media/apps/app1".into(),
            revision: metadata.updated_at,
            item: MediaItem::Icon,
            extension: "png".into(),
            expires_at: chrono::Utc::now().timestamp() + 3600,
        }
    }

    #[test]
    fn binding_checks_owner_target_expiry_and_stale_metadata_before_accepting_completion() {
        let mut metadata = metadata();
        let mut pending = pending(&metadata);
        let prefix = Path::from("media/apps/app1");
        assert!(!validate_binding(&pending, "owner", &metadata, &prefix, "upload1").unwrap());
        for (actor, target) in [
            ("other", prefix.clone()),
            ("owner", Path::from("media/packages/app1")),
        ] {
            assert!(validate_binding(&pending, actor, &metadata, &target, "upload1").is_err());
        }
        metadata.id = "foreignmeta".into();
        assert!(validate_binding(&pending, "owner", &metadata, &prefix, "upload1").is_err());
        metadata.id = "meta1".into();
        pending.expires_at = 0;
        assert!(validate_binding(&pending, "owner", &metadata, &prefix, "upload1").is_err());
        pending.expires_at = chrono::Utc::now().timestamp() + 3600;
        metadata.updated_at += chrono::Duration::milliseconds(1);
        assert!(validate_binding(&pending, "owner", &metadata, &prefix, "upload1").is_err());
        metadata.icon = Some("upload1".into());
        assert!(validate_binding(&pending, "owner", &metadata, &prefix, "upload1").unwrap());
        assert!(validate_binding(&pending, "other", &metadata, &prefix, "upload1").is_err());
    }

    #[test]
    fn only_images_and_safe_upload_identifiers_are_accepted() {
        for ext in ["PNG", " .JPEG ", "webp", "gif", "bmp", "jfif"] {
            assert!(image_extension(ext).is_ok(), "{ext}");
        }
        for ext in [
            "svg",
            "mp4",
            "pdf",
            "avif",
            "heic",
            "tif",
            "tiff",
            "ico",
            "../../png",
            "png%2f",
        ] {
            assert!(image_extension(ext).is_err(), "{ext}");
        }
        for id in ["", "../id", "id.webp", "a/b", "a%2fb"] {
            assert!(check_id(id).is_err());
        }
        assert!(check_id("upload123").is_ok());
    }

    #[tokio::test]
    async fn renamed_unsupported_images_cannot_replace_existing_artwork() {
        // The extension is allowed, but the bytes advertise decoder formats whose
        // metadata allocation limits cannot be applied before construction.
        let mut tiff = b"II\x2a\0\x08\0\0\0\x01\0\x53\x01\x03\0".to_vec();
        tiff.extend_from_slice(&u32::MAX.to_le_bytes());
        tiff.extend_from_slice(&22_u32.to_le_bytes());
        let mut ico = vec![0, 0, 1, 0, 1, 0, 1, 1, 0, 0, 1, 0, 32, 0];
        ico.extend_from_slice(&u32::MAX.to_le_bytes());
        ico.extend_from_slice(&22_u32.to_le_bytes());

        for bytes in [tiff, ico] {
            let store = InMemory::new();
            let pending = pending(&metadata());
            let prefix = Path::from(pending.prefix.as_str());
            let previous = prefix.clone().join("original.webp");
            let source = upload_path("upload1", "source.png");
            let canonical = prefix.clone().join("upload1.webp");
            let previous_bytes = bytes::Bytes::from_static(b"previous canonical image");
            store
                .put(&previous, previous_bytes.clone().into())
                .await
                .unwrap();
            store.put(&source, bytes.clone().into()).await.unwrap();

            let error = publish(&store, &pending, &prefix, "upload1")
                .await
                .unwrap_err();
            assert_eq!(error.status(), axum::http::StatusCode::BAD_REQUEST);
            assert_eq!(
                error.public_message(),
                Some(
                    "Use PNG, JPEG, WebP, GIF or BMP. Other image formats cannot be converted by this upload path."
                ),
            );
            assert!(matches!(
                store.head(&canonical).await,
                Err(StoreError::NotFound { .. })
            ));
            assert_eq!(
                store.get(&previous).await.unwrap().bytes().await.unwrap(),
                previous_bytes,
            );
            assert_eq!(
                store
                    .get(&source)
                    .await
                    .unwrap()
                    .bytes()
                    .await
                    .unwrap()
                    .as_ref(),
                bytes.as_slice(),
            );
        }
    }

    #[tokio::test]
    async fn publish_requires_a_real_image_and_keeps_canonical_bytes_immutable() {
        let store = InMemory::new();
        let pending = pending(&metadata());
        let prefix = Path::from(pending.prefix.as_str());
        let source = upload_path("upload1", "source.png");
        let canonical = prefix.clone().join("upload1.webp");
        assert!(publish(&store, &pending, &prefix, "upload1").await.is_err());
        store
            .put(&source, bytes::Bytes::from_static(b"not an image").into())
            .await
            .unwrap();
        assert!(publish(&store, &pending, &prefix, "upload1").await.is_err());
        assert!(matches!(
            store.head(&canonical).await,
            Err(StoreError::NotFound { .. })
        ));
        let mut png = std::io::Cursor::new(Vec::new());
        image::DynamicImage::new_rgba8(8, 8)
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        store.put(&source, png.into_inner().into()).await.unwrap();
        publish(&store, &pending, &prefix, "upload1").await.unwrap();
        let published = store.get(&canonical).await.unwrap().bytes().await.unwrap();
        assert_eq!(
            image::guess_format(&published).unwrap(),
            image::ImageFormat::WebP
        );
        // A still-valid signed URL cannot replace validated artwork after completion.
        store
            .put(
                &source,
                bytes::Bytes::from_static(b"changed after upload").into(),
            )
            .await
            .unwrap();
        publish(&store, &pending, &prefix, "upload1").await.unwrap();
        assert_eq!(
            store.get(&canonical).await.unwrap().bytes().await.unwrap(),
            published
        );
    }

    #[tokio::test]
    async fn competing_completions_cannot_replace_the_winner_or_duplicate_previews() {
        let mut options = ConnectOptions::new("sqlite::memory:");
        options.max_connections(1);
        let db = Database::connect(options).await.unwrap();
        db.execute_unprepared("ATTACH DATABASE ':memory:' AS public")
            .await
            .unwrap();
        let migration =
            include_str!("../../../../prisma/migrations-dsql/20260904112415_initial/migration.sql");
        let start = migration.find("CREATE TABLE \"Meta\" (").unwrap();
        let end = start + migration[start..].find("\n);").unwrap() + 3;
        let ddl =
            migration[start..end].replace("CREATE TABLE \"Meta\"", "CREATE TABLE public.\"Meta\"");
        db.execute_unprepared(&ddl).await.unwrap();
        let original = metadata();
        let active: meta::ActiveModel = original.clone().into();
        let original = active.insert(&db).await.unwrap();
        let mut pending = pending(&original);
        assert_eq!(
            commit(&db, &original, &pending, "first")
                .await
                .unwrap()
                .rows_affected,
            1
        );
        assert_eq!(
            commit(&db, &original, &pending, "late")
                .await
                .unwrap()
                .rows_affected,
            0
        );
        let winner = meta::Entity::find_by_id(&original.id)
            .one(&db)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(winner.icon.as_deref(), Some("first"));
        pending.revision = winner.updated_at;
        pending.item = MediaItem::Preview;
        assert_eq!(
            commit(&db, &winner, &pending, "preview1")
                .await
                .unwrap()
                .rows_affected,
            1
        );
        assert_eq!(
            commit(&db, &winner, &pending, "preview1")
                .await
                .unwrap()
                .rows_affected,
            0
        );
        let final_meta = meta::Entity::find_by_id(&original.id)
            .one(&db)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(final_meta.preview_media.unwrap().as_slice(), ["preview1"]);
    }
}
