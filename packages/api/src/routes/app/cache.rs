//! Key/value cache endpoints for running flows.
//!
//! These are runtime callbacks: the caller is normally an executor JWT minted for a run,
//! so authorization goes through [`AppUser::execution_app_permission`] rather than the
//! `ensure_permission!` macro, which rejects executor, API-key and app-connection
//! principals outright.

use axum::{
    Extension, Json, Router,
    extract::{DefaultBodyLimit, Path, Query, State},
    routing::{delete, get},
};
use flow_like_types::cache::CacheScope;
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use utoipa::ToSchema;

use crate::{
    cache::{
        CacheKey, CacheLimits, CacheStore, CacheStoreError, SetCacheEntry, is_platform_app_id,
        require_cache_store,
    },
    error::ApiError,
    middleware::jwt::{AppPermissionResponse, AppUser, ExecutorUse, shadow_side_effect_refused},
    permission::role_permission::RolePermissions,
    state::AppState,
};

/// Synthetic sub used when a run has no resolvable human initiator. Partitioning a
/// user-scoped cache by it would silently merge unrelated callers into one bucket.
const ANONYMOUS_SUB: &str = "local";

const CHANGE_THE_APP_CACHE: &str = "change the app cache";
const CACHE_WRITE: ExecutorUse = ExecutorUse::Write(CHANGE_THE_APP_CACHE);

/// The cache endpoints of one app, nested at `/apps/{app_id}/cache` and at
/// `/execution/apps/{app_id}/cache`, the only form an execution gateway forwards.
pub fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/",
            get(read_cache_entry)
                .put(write_cache_entry)
                .delete(delete_cache_entry)
                // Cache values may exceed axum's 2 MB default body limit. The wire form
                // can be larger than the stored compact form (escaped strings), so give
                // it 2x headroom on top of the configured value ceiling.
                .layer(DefaultBodyLimit::max(
                    CacheLimits::from_env()
                        .max_value_bytes
                        .saturating_mul(2)
                        .saturating_add(64 * 1024),
                )),
        )
        .route("/exists", get(cache_entry_exists))
        .route("/namespace", delete(delete_cache_namespace))
}

/// What a replay's PUT may do: an `ifAbsent` PUT that finds a live value only
/// reads it; every other PUT would write.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ShadowPut {
    ReadThrough,
    Refuse,
}

fn shadow_put(if_absent: bool) -> ShadowPut {
    if if_absent {
        ShadowPut::ReadThrough
    } else {
        ShadowPut::Refuse
    }
}

/// The authority a PUT asks for. A PUT granted `Read` only reads through and
/// never stores a value.
fn put_access(shadow: bool, if_absent: bool) -> ExecutorUse {
    if shadow && shadow_put(if_absent) == ShadowPut::ReadThrough {
        ExecutorUse::Read
    } else {
        CACHE_WRITE
    }
}

#[derive(Debug, Deserialize)]
pub struct CacheEntryQuery {
    pub key: String,
    #[serde(default)]
    pub scope: Option<String>,
    /// Optional grouping for bulk invalidation; entries written with a namespace can
    /// only be read back with the same one.
    #[serde(default)]
    pub namespace: Option<String>,
}

#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ReadCacheResponse {
    /// Whether a live (non-expired) entry existed.
    pub found: bool,
    pub key: String,
    /// `app` or `user`.
    #[schema(value_type = String)]
    pub scope: CacheScope,
    /// The stored value, or `null` on a miss.
    pub value: Option<serde_json::Value>,
    /// Unix timestamp in milliseconds; `null` when the entry never expires.
    pub expires_at: Option<i64>,
}

#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ExistsCacheResponse {
    /// Whether a live (non-expired) entry exists.
    pub found: bool,
    pub key: String,
    /// `app` or `user`.
    #[schema(value_type = String)]
    pub scope: CacheScope,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct WriteCacheRequest {
    pub key: String,
    pub value: serde_json::Value,
    /// `app` (shared, default) or `user` (private to the caller).
    #[serde(default)]
    #[schema(value_type = String)]
    pub scope: CacheScope,
    /// Optional grouping so related entries can be invalidated in one call. Omit for
    /// unnamespaced entries, which are not bulk deletable.
    #[serde(default)]
    pub namespace: Option<String>,
    /// Seconds until the entry expires. Omit to use the deployment default; pass `0` to
    /// keep the entry until it is explicitly deleted.
    #[serde(default)]
    pub ttl_seconds: Option<u64>,
    /// When true, keep any value that is already there and return it instead of
    /// overwriting. The check and the write happen as one atomic operation, so exactly
    /// one of several concurrent callers sees `stored: true`.
    #[serde(default)]
    pub if_absent: bool,
}

#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct WriteCacheResponse {
    pub key: String,
    /// `app` or `user`.
    #[schema(value_type = String)]
    pub scope: CacheScope,
    /// Whether this request is the one that wrote. Always true unless `ifAbsent` was set
    /// and a live entry already existed.
    pub stored: bool,
    /// The value now held under the key: the one supplied when `stored` is true, or the
    /// pre-existing one when it is false.
    pub value: serde_json::Value,
    /// Unix timestamp in milliseconds; `null` when the entry never expires.
    pub expires_at: Option<i64>,
}

#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DeleteCacheResponse {
    /// Whether an entry was actually removed.
    pub deleted: bool,
    pub key: String,
    /// `app` or `user`.
    #[schema(value_type = String)]
    pub scope: CacheScope,
}

/// Read a cached value.
#[utoipa::path(
    get,
    path = "/apps/{app_id}/cache",
    tag = "app",
    description = "Read a value the app previously stored in its cache. Returns found=false when the key is missing or its lifetime has elapsed.",
    params(
        ("app_id" = String, Path, description = "Application ID"),
        ("key" = String, Query, description = "Cache key to read"),
        ("scope" = Option<String>, Query, description = "'app' (shared, default) or 'user' (private to the caller)"),
        ("namespace" = Option<String>, Query, description = "Namespace the entry was written with, if any")
    ),
    responses(
        (status = 200, description = "Cache lookup result", body = ReadCacheResponse),
        (status = 400, description = "Invalid key or scope"),
        (status = 401, description = "Unauthorized"),
        (status = 403, description = "Forbidden: execution permission required, or user scope without an identifiable user"),
        (status = 503, description = "Cache backend is not configured")
    ),
    security(("bearer_auth" = []), ("api_key" = []), ("executor_jwt" = []))
)]
#[tracing::instrument(name = "GET /apps/{app_id}/cache", skip(state, user))]
pub async fn read_cache_entry(
    State(state): State<AppState>,
    Extension(user): Extension<AppUser>,
    Path(app_id): Path<String>,
    Query(query): Query<CacheEntryQuery>,
) -> Result<Json<ReadCacheResponse>, ApiError> {
    let permission = authorize(&user, &app_id, &state, ExecutorUse::Read).await?;
    let limits = CacheLimits::from_env();
    let store = cache_store(&state).await?;

    let scope = parse_scope(query.scope.as_deref())?;
    let key = limits.validate_key(&query.key).map_err(to_api_error)?;
    let namespace = validate_namespace(&limits, query.namespace.as_deref())?;
    let cache_key = build_key(&app_id, scope, &namespace, &key, permission.sub.as_deref())?;

    let entry = store.get(&cache_key).await.map_err(to_api_error)?;

    Ok(Json(match entry {
        Some(entry) => ReadCacheResponse {
            found: true,
            key,
            scope,
            value: Some(entry.value),
            expires_at: entry.expires_at,
        },
        None => ReadCacheResponse {
            found: false,
            key,
            scope,
            value: None,
            expires_at: None,
        },
    }))
}

/// Check whether a cached value exists.
#[utoipa::path(
    get,
    path = "/apps/{app_id}/cache/exists",
    tag = "app",
    description = "Check whether the app has a live value under a key, without downloading the value itself.",
    params(
        ("app_id" = String, Path, description = "Application ID"),
        ("key" = String, Query, description = "Cache key to check"),
        ("scope" = Option<String>, Query, description = "'app' (shared, default) or 'user' (private to the caller)"),
        ("namespace" = Option<String>, Query, description = "Namespace the entry was written with, if any")
    ),
    responses(
        (status = 200, description = "Existence check result", body = ExistsCacheResponse),
        (status = 400, description = "Invalid key or scope"),
        (status = 401, description = "Unauthorized"),
        (status = 403, description = "Forbidden: execution permission required, or user scope without an identifiable user"),
        (status = 503, description = "Cache backend is not configured")
    ),
    security(("bearer_auth" = []), ("api_key" = []), ("executor_jwt" = []))
)]
#[tracing::instrument(name = "GET /apps/{app_id}/cache/exists", skip(state, user))]
pub async fn cache_entry_exists(
    State(state): State<AppState>,
    Extension(user): Extension<AppUser>,
    Path(app_id): Path<String>,
    Query(query): Query<CacheEntryQuery>,
) -> Result<Json<ExistsCacheResponse>, ApiError> {
    let permission = authorize(&user, &app_id, &state, ExecutorUse::Read).await?;
    let limits = CacheLimits::from_env();
    let store = cache_store(&state).await?;

    let scope = parse_scope(query.scope.as_deref())?;
    let key = limits.validate_key(&query.key).map_err(to_api_error)?;
    let namespace = validate_namespace(&limits, query.namespace.as_deref())?;
    let cache_key = build_key(&app_id, scope, &namespace, &key, permission.sub.as_deref())?;

    let found = store.exists(&cache_key).await.map_err(to_api_error)?;

    Ok(Json(ExistsCacheResponse { found, key, scope }))
}

/// Write a cached value.
#[utoipa::path(
    put,
    path = "/apps/{app_id}/cache",
    tag = "app",
    description = "Store a value in the app's cache, optionally with a lifetime after which it disappears on its own. Set ifAbsent to keep an existing value and get it back instead of overwriting it.",
    params(("app_id" = String, Path, description = "Application ID")),
    request_body = WriteCacheRequest,
    responses(
        (status = 200, description = "Value stored, or the existing value when ifAbsent prevented the write", body = WriteCacheResponse),
        (status = 400, description = "Key, value or lifetime exceeds the configured limits"),
        (status = 401, description = "Unauthorized"),
        (status = 403, description = "Forbidden: execution permission required, user scope without an identifiable user, or the run is a regression replay"),
        (status = 409, description = "The key was written and removed repeatedly during the operation"),
        (status = 503, description = "Cache backend is not configured")
    ),
    security(("bearer_auth" = []), ("api_key" = []), ("executor_jwt" = []))
)]
#[tracing::instrument(name = "PUT /apps/{app_id}/cache", skip(state, user, body))]
pub async fn write_cache_entry(
    State(state): State<AppState>,
    Extension(user): Extension<AppUser>,
    Path(app_id): Path<String>,
    Json(body): Json<WriteCacheRequest>,
) -> Result<Json<WriteCacheResponse>, ApiError> {
    let access = put_access(user.is_shadow_execution(), body.if_absent);
    let permission = authorize(&user, &app_id, &state, access).await?;
    let limits = CacheLimits::from_env();
    let store = cache_store(&state).await?;

    let key = limits.validate_key(&body.key).map_err(to_api_error)?;
    let namespace = validate_namespace(&limits, body.namespace.as_deref())?;
    limits.validate_value(&body.value).map_err(to_api_error)?;
    let expires_at = limits
        .resolve_expiry(body.ttl_seconds, chrono::Utc::now().timestamp_millis())
        .map_err(to_api_error)?;

    let entry = SetCacheEntry {
        key: build_key(
            &app_id,
            body.scope,
            &namespace,
            &key,
            permission.sub.as_deref(),
        )?,
        value: body.value,
        expires_at,
    };

    let (winner, stored) = if access == ExecutorUse::Read {
        let existing = store.get(&entry.key).await.map_err(to_api_error)?;
        (
            existing.ok_or_else(|| shadow_side_effect_refused(CHANGE_THE_APP_CACHE))?,
            false,
        )
    } else if body.if_absent {
        store.get_or_set(entry).await.map_err(to_api_error)?
    } else {
        (store.set(entry).await.map_err(to_api_error)?, true)
    };

    Ok(Json(WriteCacheResponse {
        key,
        scope: body.scope,
        stored,
        value: winner.value,
        expires_at: winner.expires_at,
    }))
}

/// Delete a cached value.
#[utoipa::path(
    delete,
    path = "/apps/{app_id}/cache",
    tag = "app",
    description = "Remove a value from the app's cache.",
    params(
        ("app_id" = String, Path, description = "Application ID"),
        ("key" = String, Query, description = "Cache key to remove"),
        ("scope" = Option<String>, Query, description = "'app' (shared, default) or 'user' (private to the caller)"),
        ("namespace" = Option<String>, Query, description = "Namespace the entry was written with, if any")
    ),
    responses(
        (status = 200, description = "Deletion result", body = DeleteCacheResponse),
        (status = 400, description = "Invalid key or scope"),
        (status = 401, description = "Unauthorized"),
        (status = 403, description = "Forbidden: execution permission required, user scope without an identifiable user, or the run is a regression replay"),
        (status = 503, description = "Cache backend is not configured")
    ),
    security(("bearer_auth" = []), ("api_key" = []), ("executor_jwt" = []))
)]
#[tracing::instrument(name = "DELETE /apps/{app_id}/cache", skip(state, user))]
pub async fn delete_cache_entry(
    State(state): State<AppState>,
    Extension(user): Extension<AppUser>,
    Path(app_id): Path<String>,
    Query(query): Query<CacheEntryQuery>,
) -> Result<Json<DeleteCacheResponse>, ApiError> {
    let permission = authorize(&user, &app_id, &state, CACHE_WRITE).await?;
    let limits = CacheLimits::from_env();
    let store = cache_store(&state).await?;

    let scope = parse_scope(query.scope.as_deref())?;
    let key = limits.validate_key(&query.key).map_err(to_api_error)?;
    let namespace = validate_namespace(&limits, query.namespace.as_deref())?;
    let cache_key = build_key(&app_id, scope, &namespace, &key, permission.sub.as_deref())?;

    let deleted = store.delete(&cache_key).await.map_err(to_api_error)?;

    Ok(Json(DeleteCacheResponse {
        deleted,
        key,
        scope,
    }))
}

#[derive(Debug, Deserialize)]
pub struct CacheNamespaceQuery {
    pub namespace: String,
    #[serde(default)]
    pub scope: Option<String>,
}

#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DeleteNamespaceResponse {
    /// How many entries were removed.
    pub deleted: i64,
    pub namespace: String,
    /// `app` or `user`.
    #[schema(value_type = String)]
    pub scope: CacheScope,
}

/// Invalidate a whole cache namespace.
#[utoipa::path(
    delete,
    path = "/apps/{app_id}/cache/namespace",
    tag = "app",
    description = "Remove every cached value in a namespace, including entries with no lifetime. Use this to invalidate related entries in one call instead of deleting keys one by one.",
    params(
        ("app_id" = String, Path, description = "Application ID"),
        ("namespace" = String, Query, description = "Namespace to clear; every entry written with this namespace is removed"),
        ("scope" = Option<String>, Query, description = "'app' (shared, default) or 'user' (private to the caller)")
    ),
    responses(
        (status = 200, description = "Invalidation result", body = DeleteNamespaceResponse),
        (status = 400, description = "Invalid or empty namespace"),
        (status = 401, description = "Unauthorized"),
        (status = 403, description = "Forbidden: execution permission required, user scope without an identifiable user, or the run is a regression replay"),
        (status = 503, description = "Cache backend is not configured")
    ),
    security(("bearer_auth" = []), ("api_key" = []), ("executor_jwt" = []))
)]
#[tracing::instrument(name = "DELETE /apps/{app_id}/cache/namespace", skip(state, user))]
pub async fn delete_cache_namespace(
    State(state): State<AppState>,
    Extension(user): Extension<AppUser>,
    Path(app_id): Path<String>,
    Query(query): Query<CacheNamespaceQuery>,
) -> Result<Json<DeleteNamespaceResponse>, ApiError> {
    let permission = authorize(&user, &app_id, &state, CACHE_WRITE).await?;
    let limits = CacheLimits::from_env();
    let store = cache_store(&state).await?;

    let scope = parse_scope(query.scope.as_deref())?;
    // Namespaces obey the same shape rules as keys (non-empty, bounded), so reuse the
    // key validation. Requiring a namespace keeps this endpoint from doubling as an
    // accidental "wipe the whole scope".
    let namespace = limits.validate_key(&query.namespace).map_err(|error| {
        ApiError::bad_request(format!("A valid namespace is required: {error}"))
    })?;

    // The key itself is irrelevant here; build_key is reused only for its scope and
    // user-identity resolution (and its refusal to serve an anonymous user scope).
    let identity = build_key(&app_id, scope, &namespace, "-", permission.sub.as_deref())?;

    let deleted = store
        .delete_namespace(
            &identity.app_id,
            identity.scope,
            &identity.user_id,
            &identity.namespace,
        )
        .await
        .map_err(to_api_error)?;

    Ok(Json(DeleteNamespaceResponse {
        deleted,
        namespace,
        scope,
    }))
}

/// Anyone allowed to execute in the app may use its cache — the cache is runtime state,
/// so it follows execution rights rather than the file or config permissions.
async fn authorize(
    user: &AppUser,
    app_id: &str,
    state: &AppState,
    access: ExecutorUse,
) -> Result<AppPermissionResponse, ApiError> {
    // The platform partition has no App row, so no permission could ever be granted on
    // it; refusing the id outright keeps that true even if permission lookups change.
    if is_platform_app_id(app_id) {
        return Err(ApiError::FORBIDDEN);
    }

    let permission = user.execution_app_permission(app_id, state, access).await?;

    if !permission.has_permission(RolePermissions::ExecuteBoards)
        && !permission.has_permission(RolePermissions::ExecuteEvents)
    {
        return Err(ApiError::FORBIDDEN);
    }

    Ok(permission)
}

async fn cache_store(state: &AppState) -> Result<Arc<dyn CacheStore>, ApiError> {
    require_cache_store(&state.cache).await
}

fn parse_scope(raw: Option<&str>) -> Result<CacheScope, ApiError> {
    match raw {
        None => Ok(CacheScope::App),
        Some(value) if value.trim().is_empty() => Ok(CacheScope::App),
        Some(value) => CacheScope::parse(value).ok_or_else(|| {
            ApiError::bad_request(format!(
                "Unknown cache scope '{value}'; expected app or user"
            ))
        }),
    }
}

/// An omitted or blank namespace normalizes to the empty string (unnamespaced); a
/// present one obeys the same shape limits as a key. The error is re-attributed so an
/// oversized namespace does not read as a complaint about the (valid) key.
fn validate_namespace(limits: &CacheLimits, raw: Option<&str>) -> Result<String, ApiError> {
    match raw.map(str::trim) {
        None | Some("") => Ok(String::new()),
        Some(namespace) => limits
            .validate_key(namespace)
            .map_err(|error| ApiError::bad_request(format!("Invalid namespace: {error}"))),
    }
}

fn build_key(
    app_id: &str,
    scope: CacheScope,
    namespace: &str,
    key: &str,
    sub: Option<&str>,
) -> Result<CacheKey, ApiError> {
    if !scope.is_user() {
        return Ok(CacheKey::app(app_id, namespace, key));
    }

    // API keys and app connections have no user of their own; the user they pass
    // through is attribution only. A run without a resolvable initiator would share
    // one bucket with every other such run. All of them must fail loudly rather than
    // read someone else's data.
    let user_id = sub.unwrap_or_default().trim();

    if user_id.is_empty() || user_id == ANONYMOUS_SUB {
        return Err(ApiError::forbidden(
            "User-scoped cache requires an identifiable user; use the app scope instead",
        ));
    }

    Ok(CacheKey::user(app_id, user_id, namespace, key))
}

fn to_api_error(error: CacheStoreError) -> ApiError {
    match error {
        CacheStoreError::InvalidInput(message) => ApiError::bad_request(message),
        CacheStoreError::Configuration(message) => ApiError::service_unavailable(message),
        CacheStoreError::Contention(message) => ApiError::conflict(message),
        other => {
            tracing::error!(error = %other, "Cache backend operation failed");
            ApiError::internal_error(flow_like_types::anyhow!(
                "Cache operation failed: {}",
                other
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_replay_put_only_reads_through_when_it_keeps_an_existing_value() {
        for (if_absent, expected) in [(true, ShadowPut::ReadThrough), (false, ShadowPut::Refuse)] {
            assert_eq!(shadow_put(if_absent), expected, "if_absent = {if_absent}");
        }
        for (shadow, if_absent, expected) in [
            (false, false, CACHE_WRITE),
            (false, true, CACHE_WRITE),
            (true, false, CACHE_WRITE),
            (true, true, ExecutorUse::Read),
        ] {
            assert_eq!(
                put_access(shadow, if_absent),
                expected,
                "shadow = {shadow}, if_absent = {if_absent}"
            );
        }
    }

    #[test]
    fn each_handler_declares_whether_it_changes_the_cache() {
        let source = include_str!("cache.rs");
        let fn_body = |signature: &str| {
            let body = source
                .split_once(signature)
                .unwrap_or_else(|| panic!("{signature} exists"))
                .1;
            body.split_once("\n}\n").map_or(body, |(body, _)| body)
        };
        for (handler, access) in [
            ("read_cache_entry", "ExecutorUse::Read"),
            ("cache_entry_exists", "ExecutorUse::Read"),
            ("write_cache_entry", "access"),
            ("delete_cache_entry", "CACHE_WRITE"),
            ("delete_cache_namespace", "CACHE_WRITE"),
        ] {
            let call = format!("authorize(&user, &app_id, &state, {access})");
            assert!(
                fn_body(&format!("\npub async fn {handler}(")).contains(&call),
                "{handler} authorizes with {access}"
            );
        }
        let write = fn_body("\npub async fn write_cache_entry(");
        assert!(
            write.contains("let access = put_access(user.is_shadow_execution(), body.if_absent);")
        );
        assert!(write.contains("if access == ExecutorUse::Read {"));
        assert!(
            fn_body("\nasync fn authorize(")
                .contains(".execution_app_permission(app_id, state, access)")
        );
    }

    #[test]
    fn a_refused_cache_write_carries_the_replay_marker() {
        let refusal = shadow_side_effect_refused(CHANGE_THE_APP_CACHE);
        assert_eq!(refusal.status(), axum::http::StatusCode::FORBIDDEN);
        assert_eq!(
            refusal.public_code(),
            crate::middleware::jwt::SHADOW_SIDE_EFFECT_REFUSED
        );
        assert_eq!(
            refusal.public_message(),
            Some("Shadow and regression runs cannot change the app cache")
        );
        assert_eq!(CACHE_WRITE, ExecutorUse::Write(CHANGE_THE_APP_CACHE));
    }

    #[test]
    fn user_scope_needs_a_signed_in_subject() {
        for sub in [None, Some(""), Some("  "), Some(ANONYMOUS_SUB)] {
            let refusal = build_key("app-1", CacheScope::User, "ns", "key", sub).unwrap_err();
            assert_eq!(
                refusal.status(),
                axum::http::StatusCode::FORBIDDEN,
                "{sub:?}"
            );
        }
        for sub in [Some("user-1"), Some(" user-1 ")] {
            assert_eq!(
                build_key("app-1", CacheScope::User, "ns", "key", sub).unwrap(),
                CacheKey::user("app-1", "user-1", "ns", "key")
            );
        }
        for sub in [None, Some("user-1")] {
            assert_eq!(
                build_key("app-1", CacheScope::App, "ns", "key", sub).unwrap(),
                CacheKey::app("app-1", "ns", "key")
            );
        }
    }

    #[test]
    fn every_handler_keys_the_user_scope_on_the_callers_own_subject() {
        let source = include_str!("cache.rs");
        let production = source
            .split_once("#[cfg(test)]")
            .map_or(source, |(production, _)| production);
        assert_eq!(production.matches("permission.sub.as_deref()").count(), 5);
        assert_eq!(production.matches("build_key(").count(), 6);
        assert!(!production.contains("effective_user_id"));
    }
}
