//! Shared helpers for prerun analysis (board + event endpoints).
//!
//! Everything a prerun endpoint returns that depends only on
//! `(app_id, board_id, version)` — runtime variables, OAuth requirements,
//! WASM package metadata, element demand — is a pure function of the board
//! and lives in the compiled [`PrerunManifest`]. This module serves that
//! manifest without loading the board: memory first, then the persisted
//! artifact next to the compiled board, and only on a miss the board itself.
//!
//! The payload carries a stable `signature` hash so callers can detect drift
//! when revalidating and react (rerun / cancel / prompt) on divergence.

use crate::{
    cache::{CacheBackendHandle, best_effort},
    error::ApiError,
    execution::compiled_artifacts::draft_object_trusted_until,
    state::{AppState, CachedPageContractFacts, TrustedUntil},
};
use flow_like::flow::{
    board::{Board, ExecutionMode, format},
    compiled::{
        PrerunManifest, decode_manifest, draft_manifest_path, draft_page_manifest_path,
        draft_source_path, encode_manifest, legacy_manifest_path, manifest_path,
        prerun::{
            PageContractFacts, decode_page_contract_facts, draft_page_contract_facts_path,
            encode_page_contract_facts, version_page_contract_facts_path,
        },
        version_page_manifest_path,
    },
    node::NodePermission,
};
use flow_like_storage::object_store::ObjectStoreExt;
use flow_like_storage::{
    Path,
    object_store::{Error as StoreError, GetOptions, ObjectStore, PutPayload},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    sync::Arc,
    time::{Duration, SystemTime},
};
use tracing::Instrument;
use utoipa::ToSchema;

/// A runtime-configured variable that needs a value before execution.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct RuntimeVariable {
    pub id: String,
    pub name: String,
    pub description: Option<String>,
    pub data_type: String,
    pub value_type: String,
    pub secret: bool,
    pub schema: Option<String>,
}

/// OAuth provider requirement collected from the board's nodes.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct OAuthRequirement {
    pub provider_id: String,
    pub scopes: Vec<String>,
}

/// Board-derived prerun data — everything that depends only on
/// `(app_id, board_id, version)` and is safe to share across users.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct PrerunPayload {
    pub runtime_variables: Vec<RuntimeVariable>,
    pub oauth_requirements: Vec<OAuthRequirement>,
    pub requires_local_execution: bool,
    #[schema(value_type = String)]
    pub execution_mode: ExecutionMode,
    pub has_wasm_nodes: bool,
    pub wasm_package_ids: Vec<String>,
    pub wasm_package_permissions: HashMap<String, Vec<NodePermission>>,
    /// Stable hash over the board-derived fields. Frontend uses this
    /// to detect drift when revalidating in the background.
    pub signature: String,
}

impl From<&PrerunManifest> for PrerunPayload {
    fn from(manifest: &PrerunManifest) -> Self {
        Self {
            runtime_variables: manifest
                .runtime_variables
                .iter()
                .map(|v| RuntimeVariable {
                    id: v.id.clone(),
                    name: v.name.clone(),
                    description: v.description.clone(),
                    data_type: v.data_type.clone(),
                    value_type: v.value_type.clone(),
                    secret: v.secret,
                    schema: v.schema.clone(),
                })
                .collect(),
            oauth_requirements: manifest
                .oauth_requirements
                .iter()
                .map(|r| OAuthRequirement {
                    provider_id: r.provider_id.clone(),
                    scopes: r.scopes.clone(),
                })
                .collect(),
            requires_local_execution: manifest.requires_local_execution,
            execution_mode: manifest.execution_mode(),
            has_wasm_nodes: manifest.has_wasm_nodes,
            wasm_package_ids: manifest.wasm_package_ids.clone(),
            wasm_package_permissions: manifest.wasm_permissions(),
            signature: manifest.signature.clone(),
        }
    }
}

pub fn parse_version(version_str: &str) -> Option<(u32, u32, u32)> {
    let parts: Vec<&str> = version_str.split('_').collect();
    if parts.len() == 3 {
        let major = parts[0].parse().ok()?;
        let minor = parts[1].parse().ok()?;
        let patch = parts[2].parse().ok()?;
        Some((major, minor, patch))
    } else {
        None
    }
}

/// `prerun_manifest_cache` key of an immutable board version.
pub fn version_manifest_cache_key(
    app_id: &str,
    board_id: &str,
    version: (u32, u32, u32),
) -> String {
    let version = format!("{}_{}_{}", version.0, version.1, version.2);
    manifest_cache_key("version", app_id, board_id, &[&version])
}

pub fn version_page_manifest_cache_key(
    app_id: &str,
    board_id: &str,
    version: (u32, u32, u32),
    page_id: &str,
    page_revision: &str,
) -> String {
    let version = format!("{}_{}_{}", version.0, version.1, version.2);
    manifest_cache_key(
        "version-page",
        app_id,
        board_id,
        &[&version, page_id, page_revision],
    )
}

fn draft_manifest_cache_key(app_id: &str, board_id: &str, e_tag: &str) -> String {
    manifest_cache_key("draft", app_id, board_id, &[e_tag])
}

fn draft_page_manifest_cache_key(
    app_id: &str,
    board_id: &str,
    e_tag: &str,
    page_id: &str,
    page_revision: &str,
) -> String {
    manifest_cache_key(
        "draft-page",
        app_id,
        board_id,
        &[e_tag, page_id, page_revision],
    )
}

/// The readable `{app_id}:{board_id}:` prefix lets board deletion drop every
/// entry of that board; the length-prefixed digest keeps lookups unambiguous.
fn manifest_cache_key(kind: &str, app_id: &str, board_id: &str, parts: &[&str]) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"flow-like/prerun-process-cache/v1");
    for part in [kind, app_id, board_id].iter().chain(parts) {
        hasher.update(&(part.len() as u64).to_le_bytes());
        hasher.update(part.as_bytes());
    }
    format!("{app_id}:{board_id}:{kind}:{}", hasher.finalize().to_hex())
}

fn hash_canonical_json(hasher: &mut blake3::Hasher, value: &serde_json::Value) {
    match value {
        serde_json::Value::Null => {
            hasher.update(&[0]);
        }
        serde_json::Value::Bool(value) => {
            hasher.update(&[1, u8::from(*value)]);
        }
        serde_json::Value::Number(value) => {
            hasher.update(&[2]);
            let value = value.to_string();
            hasher.update(&(value.len() as u64).to_le_bytes());
            hasher.update(value.as_bytes());
        }
        serde_json::Value::String(value) => {
            hasher.update(&[3]);
            hasher.update(&(value.len() as u64).to_le_bytes());
            hasher.update(value.as_bytes());
        }
        serde_json::Value::Array(values) => {
            hasher.update(&[4]);
            hasher.update(&(values.len() as u64).to_le_bytes());
            for value in values {
                hash_canonical_json(hasher, value);
            }
        }
        serde_json::Value::Object(values) => {
            hasher.update(&[5]);
            let mut keys = values.keys().collect::<Vec<_>>();
            keys.sort_unstable();
            hasher.update(&(keys.len() as u64).to_le_bytes());
            for key in keys {
                hasher.update(&(key.len() as u64).to_le_bytes());
                hasher.update(key.as_bytes());
                hash_canonical_json(hasher, &values[key]);
            }
        }
    };
}

pub(crate) fn page_payload_revision(
    page: &flow_like::a2ui::Page,
) -> flow_like_types::Result<String> {
    let value = serde_json::to_value(page)?;
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"flow-like/page-prerun-cache");
    hash_canonical_json(&mut hasher, &value);
    Ok(hasher.finalize().to_hex().to_string())
}

fn page_manifest_matches_board_authority(
    candidate: &PrerunManifest,
    authority: &PrerunManifest,
    page_id: &str,
) -> bool {
    candidate.page_events.len() == 1
        && candidate.page_events[0].page_id == page_id
        && candidate.runtime_variables == authority.runtime_variables
        && candidate.oauth_requirements == authority.oauth_requirements
        && candidate.requires_local_execution == authority.requires_local_execution
        && candidate.execution_mode == authority.execution_mode
        && candidate.has_wasm_nodes == authority.has_wasm_nodes
        && candidate.wasm_package_ids == authority.wasm_package_ids
        && candidate.wasm_package_permissions == authority.wasm_package_permissions
        && candidate.element_selectors == authority.element_selectors
        && candidate.element_reads_dynamic == authority.element_reads_dynamic
        && candidate.entry_node_ids == authority.entry_node_ids
}

/// Resolve a draft manifest from a Board value already bound to a storage
/// ETag. Page execution uses this form so its manifest, action map, and later
/// dispatch all refer to the same conditional read.
pub fn draft_prerun_manifest_for_cached_board(
    state: &AppState,
    app_id: &str,
    board_id: &str,
    cached: &crate::state::CachedBoard,
) -> Arc<PrerunManifest> {
    let cache_key = (!cached.e_tag.is_empty())
        .then(|| draft_manifest_cache_key(app_id, board_id, &cached.e_tag));
    if let Some(cache_key) = cache_key.as_deref()
        && let Some(hit) = state.prerun_manifest_cache.get(cache_key)
    {
        return hit;
    }

    let manifest = cached.prerun_manifest();
    if let Some(cache_key) = cache_key {
        state
            .prerun_manifest_cache
            .insert(cache_key, manifest.clone());
    }
    manifest
}

/// Read one ETag-keyed Board manifest through a caller-owned process cache.
/// The object store remains authoritative so a new Lambda instance can reuse
/// work completed by an earlier invocation.
async fn load_etag_prerun_manifest(
    cache: &moka::sync::Cache<String, Arc<PrerunManifest>>,
    meta_store: &dyn ObjectStore,
    app_id: &str,
    board_id: &str,
    e_tag: &str,
) -> Result<Option<(Arc<PrerunManifest>, SystemTime)>, ApiError> {
    let e_tag = e_tag.trim();
    if e_tag.is_empty() {
        return Ok(None);
    }
    let cache_key = draft_manifest_cache_key(app_id, board_id, e_tag);
    let path = draft_manifest_path(app_id, board_id, e_tag);
    if let Some(hit) = cache.get(&cache_key) {
        if hit.page_events.is_empty() {
            let written = ensure_cached_manifest_shared(meta_store, &path, &hit).await?;
            return Ok(Some((hit, written)));
        }
        cache.invalidate(&cache_key);
    }

    let Some((stored, written)) = read_persisted_manifest(meta_store, &path).await else {
        return Ok(None);
    };
    if !stored.page_events.is_empty() {
        tracing::debug!(path = %path, "Board-only prerun authority contains Page bindings");
        return Ok(None);
    }
    let stored = Arc::new(stored);
    cache.insert(cache_key, stored.clone());
    Ok(Some((stored, written)))
}

/// The draft authority this instance already knows to be shared for the exact
/// board revision `e_tag` names, without asking storage again.
fn trusted_draft_authority(
    state: &AppState,
    app_id: &str,
    board_id: &str,
    e_tag: &str,
) -> Option<Arc<PrerunManifest>> {
    state
        .cached_draft_board(app_id, board_id)
        .filter(|cached| cached.e_tag == e_tag && cached.draft_authority.holds())?;
    state
        .prerun_manifest_cache
        .get(&draft_manifest_cache_key(app_id, board_id, e_tag))
        .filter(|hit| hit.page_events.is_empty())
}

/// A process cache may avoid decoding a draft authority under lifecycle-managed
/// `tmp/`, but it cannot be its only copy: another instance verifies callbacks
/// against the persisted signature. A lifecycle deletion is repaired from the
/// cached exact bytes before the caller may use that authority. Other storage
/// errors fail closed. Returns when the shared copy was written.
async fn ensure_cached_manifest_shared(
    meta_store: &dyn ObjectStore,
    path: &Path,
    manifest: &PrerunManifest,
) -> Result<SystemTime, ApiError> {
    match meta_store
        .head(path)
        .instrument(tracing::info_span!(
            target: "flow_like::observability",
            "prerun.authority.head"
        ))
        .await
    {
        Ok(meta) => Ok(meta.last_modified.into()),
        Err(StoreError::NotFound { .. }) => {
            let written = SystemTime::now();
            persist_prerun_manifest_required(meta_store, path, manifest).await?;
            Ok(written)
        }
        Err(error) => Err(ApiError::internal_error(flow_like_types::anyhow!(
            "Failed to verify shared prerun authority at {path}: {error}"
        ))),
    }
}

/// Load or persist the board-only prerun authority for an exact draft ETag.
/// A cold API instance reads the content-addressed artifact before deriving it
/// from the Board, so an unchanged ETag does not rebuild the manifest. Once the
/// shared copy is known to outlive the request, warm calls touch no storage.
pub async fn ensure_draft_prerun_manifest(
    state: &AppState,
    app_id: &str,
    board_id: &str,
    cached: &crate::state::CachedBoard,
) -> Result<Arc<PrerunManifest>, ApiError> {
    ensure_cached_board_draft_manifest(
        &state.prerun_manifest_cache,
        state.meta_bucket.as_generic().as_ref(),
        app_id,
        board_id,
        cached,
    )
    .await
}

async fn ensure_cached_board_draft_manifest(
    cache: &moka::sync::Cache<String, Arc<PrerunManifest>>,
    meta_store: &dyn ObjectStore,
    app_id: &str,
    board_id: &str,
    cached: &crate::state::CachedBoard,
) -> Result<Arc<PrerunManifest>, ApiError> {
    let e_tag = cached.e_tag.trim();
    if e_tag.is_empty() {
        return Err(ApiError::internal_error(flow_like_types::anyhow!(
            "Latest board '{board_id}' has no storage ETag"
        )));
    }
    let cache_key = draft_manifest_cache_key(app_id, board_id, e_tag);
    let path = draft_manifest_path(app_id, board_id, e_tag);
    if let Some(hit) = cache
        .get(&cache_key)
        .filter(|hit| hit.page_events.is_empty())
    {
        if !cached.draft_authority.holds() {
            let written = ensure_cached_manifest_shared(meta_store, &path, &hit).await?;
            cached
                .draft_authority
                .extend(draft_object_trusted_until(written));
        }
        return Ok(hit);
    }
    if let Some((stored, written)) =
        load_etag_prerun_manifest(cache, meta_store, app_id, board_id, e_tag).await?
    {
        // GET already returned the object's age. Preserve its retention deadline
        // instead of starting a new window when this instance reads it.
        cached
            .draft_authority
            .extend(draft_object_trusted_until(written));
        return Ok(stored);
    }

    let manifest = cached.prerun_manifest();
    let written = SystemTime::now();
    persist_prerun_manifest_required(meta_store, &path, &manifest).await?;
    cached
        .draft_authority
        .extend(draft_object_trusted_until(written));
    cache.insert(cache_key, manifest.clone());
    Ok(manifest)
}

/// Load or persist one pinned Page's immutable execution map.
///
/// The board-only entry authority stays at `manifest_path`; Page-dependent
/// signatures use a separate key so one Page publication cannot invalidate an
/// already queued callback or race another Page on a stateless API instance.
/// Only this loader reads the persisted copy, and it can always rebuild it from
/// the Board and Page in hand, so a process cache hit touches no storage.
#[tracing::instrument(
    target = "flow_like::observability",
    name = "page.manifest.version",
    skip_all
)]
pub async fn ensure_versioned_page_prerun_manifest(
    state: &AppState,
    app_id: &str,
    board_id: &str,
    version: (u32, u32, u32),
    source: PageManifestSource<'_>,
    requested_page: &flow_like::a2ui::Page,
    board_authority: Arc<PrerunManifest>,
) -> Result<Arc<PrerunManifest>, ApiError> {
    let page_revision = page_payload_revision(requested_page).map_err(ApiError::internal_error)?;
    let cache_key = version_page_manifest_cache_key(
        app_id,
        board_id,
        version,
        &requested_page.id,
        &page_revision,
    );
    let storage_root = Path::from("apps").join(app_id.to_string());
    let path = version_page_manifest_path(
        &storage_root,
        board_id,
        version,
        &requested_page.id,
        &page_revision,
    );
    load_or_build_page_manifest(
        &state.prerun_manifest_cache,
        state.meta_bucket.as_generic().as_ref(),
        cache_key,
        &path,
        source,
        requested_page,
        &board_authority,
    )
    .await
}

/// What a missing Page manifest is rebuilt from: the hydrated board, or the
/// facts persisted for it beside the board-only authority.
#[derive(Clone, Copy)]
pub enum PageManifestSource<'a> {
    Board(&'a Board),
    Facts(&'a PageContractFacts),
}

impl PageManifestSource<'_> {
    fn board_id(&self) -> &str {
        match self {
            Self::Board(board) => &board.id,
            Self::Facts(facts) => &facts.board_id,
        }
    }

    fn build(
        &self,
        board_authority: &PrerunManifest,
        page: &flow_like::a2ui::Page,
    ) -> flow_like_types::Result<PrerunManifest> {
        match self {
            Self::Board(board) => PrerunManifest::from_board_and_page(board, page),
            Self::Facts(facts) => facts.page_manifest(board_authority, page),
        }
    }
}

/// Process cache, then the persisted copy, then a rebuild from `source` and
/// the Page in hand. Every source must agree with the board-only authority.
async fn load_or_build_page_manifest(
    cache: &moka::sync::Cache<String, Arc<PrerunManifest>>,
    meta_store: &dyn ObjectStore,
    cache_key: String,
    path: &Path,
    source: PageManifestSource<'_>,
    page: &flow_like::a2ui::Page,
    board_authority: &PrerunManifest,
) -> Result<Arc<PrerunManifest>, ApiError> {
    if let Some(hit) = cache.get(&cache_key) {
        if page_manifest_matches_board_authority(&hit, board_authority, &page.id) {
            return Ok(hit);
        }
        cache.invalidate(&cache_key);
    }
    if let Some((stored, _)) =
        read_persisted_manifest(meta_store, path)
            .await
            .filter(|(stored, _)| {
                page_manifest_matches_board_authority(stored, board_authority, &page.id)
            })
    {
        let stored = Arc::new(stored);
        cache.insert(cache_key, stored.clone());
        return Ok(stored);
    }

    let manifest = Arc::new(source.build(board_authority, page).map_err(|error| {
        tracing::warn!(
            board_id = %source.board_id(),
            page_id = %page.id,
            path = %path,
            error = %error,
            "Page execution contract is invalid"
        );
        ApiError::bad_request("The Page execution contract is invalid")
    })?);
    persist_prerun_manifest_required(meta_store, path, &manifest).await?;
    cache.insert(cache_key, manifest.clone());
    Ok(manifest)
}

fn board_changed_while_starting_error() -> ApiError {
    ApiError::bad_request("The Board changed while starting this run; reload the Page")
}

/// A failed `if_match` read of the exact Board source means someone saved the
/// board between contract resolution and snapshot capture — a client-actionable
/// staleness, not a storage failure.
fn exact_board_source_read_error(source_path: &Path, e_tag: &str, error: StoreError) -> ApiError {
    match error {
        StoreError::Precondition { .. } => board_changed_while_starting_error(),
        error => ApiError::internal_error(flow_like_types::anyhow!(
            "Failed to read exact Board source {source_path} at ETag {e_tag}: {error}"
        )),
    }
}

/// Persist the exact compressed Board source selected by a draft ETag. Exact
/// Page runs can then rebuild a missing registry-specific artifact without
/// reading a newer floating Board or applying hydration twice.
pub async fn ensure_draft_board_snapshot(
    state: &AppState,
    app_id: &str,
    board_id: &str,
    cached: &crate::state::CachedBoard,
) -> Result<(), ApiError> {
    ensure_draft_board_snapshot_for(
        state,
        app_id,
        board_id,
        &cached.e_tag,
        &cached.draft_snapshot,
    )
    .await
}

/// [`ensure_draft_board_snapshot`] for an ETag read without loading its board.
/// `trust` records how long the snapshot is known to exist.
pub(crate) async fn ensure_draft_board_snapshot_for(
    state: &AppState,
    app_id: &str,
    board_id: &str,
    e_tag: &str,
    trust: &TrustedUntil,
) -> Result<(), ApiError> {
    let e_tag = e_tag.trim();
    if e_tag.is_empty() {
        return Err(ApiError::internal_error(flow_like_types::anyhow!(
            "Latest board '{board_id}' has no storage ETag"
        )));
    }
    if trust.holds() {
        return Ok(());
    }
    let path = draft_source_path(app_id, board_id, e_tag);
    let meta_store = state.meta_bucket.as_generic();
    let written = match stored_snapshot_written(meta_store.as_ref(), &path).await? {
        Some(written) => written,
        None => {
            copy_exact_board_source(meta_store.as_ref(), app_id, board_id, e_tag, &path).await?
        }
    };
    trust.extend(draft_object_trusted_until(written));
    Ok(())
}

/// When the exact snapshot at `path` was written, or `None` when it is absent.
async fn stored_snapshot_written(
    meta_store: &dyn ObjectStore,
    path: &Path,
) -> Result<Option<SystemTime>, ApiError> {
    match meta_store
        .head(path)
        .instrument(tracing::info_span!(
            target: "flow_like::observability",
            "page.snapshot.head"
        ))
        .await
    {
        Ok(meta) => Ok(Some(meta.last_modified.into())),
        Err(StoreError::NotFound { .. }) => Ok(None),
        Err(error) => Err(ApiError::internal_error(flow_like_types::anyhow!(
            "Failed to inspect exact Board snapshot at {path}: {error}"
        ))),
    }
}

/// Copy the floating `.board` to `path` only while it still carries `e_tag`.
/// Returns when the copy was written.
async fn copy_exact_board_source(
    meta_store: &dyn ObjectStore,
    app_id: &str,
    board_id: &str,
    e_tag: &str,
    path: &Path,
) -> Result<SystemTime, ApiError> {
    let storage_root = Path::from("apps").join(app_id.to_string());
    let source_path = Board::proto_path(&storage_root, board_id, None);
    let source = meta_store
        .get_opts(
            &source_path,
            GetOptions {
                if_match: Some(e_tag.to_string()),
                ..Default::default()
            },
        )
        .await
        .map_err(|error| exact_board_source_read_error(&source_path, e_tag, error))?;
    if source.meta.e_tag.as_deref() != Some(e_tag) {
        // A store that does not honor `if_match` reports the same race here.
        return Err(board_changed_while_starting_error());
    }
    let bytes = source.bytes().await.map_err(|error| {
        ApiError::internal_error(flow_like_types::anyhow!(
            "Failed to read exact Board source bytes from {source_path}: {error}"
        ))
    })?;
    let written = SystemTime::now();
    meta_store
        .put(path, PutPayload::from(bytes))
        .await
        .map_err(|error| {
            ApiError::internal_error(flow_like_types::anyhow!(
                "Failed to persist exact Board snapshot at {path}: {error}"
            ))
        })?;
    tracing::debug!(path = %path, "Exact Board snapshot persisted");
    Ok(written)
}

/// [`ensure_draft_board_snapshot`] for the writer of `cached`, which holds the exact bytes it
/// stored under `cached.e_tag`.
async fn persist_written_board_snapshot(
    state: &AppState,
    app_id: &str,
    board_id: &str,
    cached: &crate::state::CachedBoard,
    source: &flow_like_types::Bytes,
) -> Result<(), ApiError> {
    if cached.draft_snapshot.holds() {
        return Ok(());
    }
    let written = write_board_snapshot(
        state.meta_bucket.as_generic().as_ref(),
        app_id,
        board_id,
        &cached.e_tag,
        source,
    )
    .await?;
    cached
        .draft_snapshot
        .extend(draft_object_trusted_until(written));
    Ok(())
}

/// Store `source`, the exact object a writer saved under `e_tag`, as that ETag's snapshot.
/// Returns when it was written.
async fn write_board_snapshot(
    meta_store: &dyn ObjectStore,
    app_id: &str,
    board_id: &str,
    e_tag: &str,
    source: &flow_like_types::Bytes,
) -> Result<SystemTime, ApiError> {
    let e_tag = e_tag.trim();
    if e_tag.is_empty() {
        return Err(ApiError::internal_error(flow_like_types::anyhow!(
            "Latest board '{board_id}' has no storage ETag"
        )));
    }
    let path = draft_source_path(app_id, board_id, e_tag);
    let written = SystemTime::now();
    meta_store
        .put(&path, PutPayload::from(source.clone()))
        .await
        .map_err(|error| {
            ApiError::internal_error(flow_like_types::anyhow!(
                "Failed to persist exact Board snapshot at {path}: {error}"
            ))
        })?;
    Ok(written)
}

/// Load the prerun authority selected by a signed immutable version or draft
/// ETag. An ETag miss never falls back to the current draft.
pub async fn load_exact_prerun_manifest(
    state: &AppState,
    app_id: &str,
    board_id: &str,
    version: Option<(u32, u32, u32)>,
    e_tag: Option<&str>,
) -> Result<Arc<PrerunManifest>, ApiError> {
    match (
        version,
        e_tag.map(str::trim).filter(|value| !value.is_empty()),
    ) {
        (Some(version), None) => load_prerun_manifest(state, app_id, board_id, Some(version)).await,
        (None, Some(e_tag)) => {
            if let Some(hit) = trusted_draft_authority(state, app_id, board_id, e_tag) {
                return Ok(hit);
            }
            let meta_store = state.meta_bucket.as_generic();
            if let Some((hit, _)) = load_etag_prerun_manifest(
                &state.prerun_manifest_cache,
                meta_store.as_ref(),
                app_id,
                board_id,
                e_tag,
            )
            .await?
            {
                return Ok(hit);
            }
            // Lifecycle rules on the drafts prefix may sweep the ETag-keyed
            // manifest while the exact Board snapshot for that ETag survives.
            // `PrerunManifest::from_board` is deterministic, so rebuilding
            // from the snapshot reproduces the signed authority.
            if let Some(rebuilt) = rebuild_etag_manifest_from_snapshot(
                &state.prerun_manifest_cache,
                &meta_store,
                app_id,
                board_id,
                e_tag,
                |proto| async move {
                    let app_state = state
                        .master_state(state)
                        .await
                        .map_err(ApiError::internal_error)?;
                    let storage_root = Path::from("apps").join(app_id.to_string());
                    Board::from_loaded_proto(proto, storage_root, app_state)
                        .await
                        .map_err(ApiError::internal_error)
                },
            )
            .await?
            {
                return Ok(rebuilt);
            }
            Err(ApiError::bad_request(
                "The exact Page execution authority is unavailable; reload the Page",
            ))
        }
        _ => Err(ApiError::bad_request(
            "The Page execution board selector is invalid",
        )),
    }
}

/// Rebuild the board-only prerun authority for an exact draft ETag from the
/// snapshot `ensure_draft_board_snapshot` persisted for that same ETag.
/// `Ok(None)` when the snapshot is also gone — the caller keeps failing closed.
async fn rebuild_etag_manifest_from_snapshot<F, Fut>(
    cache: &moka::sync::Cache<String, Arc<PrerunManifest>>,
    meta_store: &Arc<dyn ObjectStore>,
    app_id: &str,
    board_id: &str,
    e_tag: &str,
    hydrate: F,
) -> Result<Option<Arc<PrerunManifest>>, ApiError>
where
    F: FnOnce(flow_like_types::proto::Board) -> Fut,
    Fut: std::future::Future<Output = Result<Board, ApiError>>,
{
    let snapshot_path = draft_source_path(app_id, board_id, e_tag);
    let proto: flow_like_types::proto::Board = match flow_like::utils::compression::from_compressed(
        meta_store.clone(),
        snapshot_path.clone(),
    )
    .await
    {
        Ok(proto) => proto,
        Err(error) => {
            if matches!(
                error.downcast_ref::<StoreError>(),
                Some(StoreError::NotFound { .. })
            ) {
                return Ok(None);
            }
            return Err(ApiError::internal_error(flow_like_types::anyhow!(
                "Failed to read exact Board snapshot at {snapshot_path}: {error}"
            )));
        }
    };

    let board = hydrate(proto).await?;
    if board.id != board_id {
        return Err(ApiError::internal_error(flow_like_types::anyhow!(
            "Exact Board snapshot at {snapshot_path} contains board {}",
            board.id
        )));
    }

    let manifest = Arc::new(PrerunManifest::from_board(&board));
    let path = draft_manifest_path(app_id, board_id, e_tag);
    persist_prerun_manifest_required(meta_store.as_ref(), &path, &manifest).await?;
    cache.insert(
        draft_manifest_cache_key(app_id, board_id, e_tag),
        manifest.clone(),
    );
    tracing::info!(
        path = %path,
        "Rebuilt swept ETag prerun authority from its exact Board snapshot"
    );
    Ok(Some(manifest))
}

/// Resolve the Page-aware prerun artifact for an ETag-bound draft. The key
/// includes both the Board ETag and a canonical Page payload revision because
/// those two objects are persisted in sequence rather than atomically. Like the
/// pinned map, it is rebuilt from the values in hand whenever the shared copy
/// is gone, so a process cache hit touches no storage.
#[tracing::instrument(
    target = "flow_like::observability",
    name = "page.manifest.draft",
    skip_all
)]
pub async fn draft_page_prerun_manifest_for_cached_board(
    state: &AppState,
    app_id: &str,
    board_id: &str,
    cached: &crate::state::CachedBoard,
    board_authority: &PrerunManifest,
    page: &flow_like::a2ui::Page,
) -> Result<Arc<PrerunManifest>, ApiError> {
    draft_page_prerun_manifest(
        state,
        app_id,
        board_id,
        &cached.e_tag,
        PageManifestSource::Board(&cached.board),
        board_authority,
        page,
    )
    .await
}

/// [`draft_page_prerun_manifest_for_cached_board`] for any source of the board
/// that `e_tag` names.
pub async fn draft_page_prerun_manifest(
    state: &AppState,
    app_id: &str,
    board_id: &str,
    e_tag: &str,
    source: PageManifestSource<'_>,
    board_authority: &PrerunManifest,
    page: &flow_like::a2ui::Page,
) -> Result<Arc<PrerunManifest>, ApiError> {
    let e_tag = e_tag.trim();
    if e_tag.is_empty() {
        return Err(ApiError::internal_error(flow_like_types::anyhow!(
            "Latest board '{board_id}' has no storage ETag"
        )));
    }
    let page_revision = page_payload_revision(page).map_err(ApiError::internal_error)?;
    let cache_key =
        draft_page_manifest_cache_key(app_id, board_id, e_tag, &page.id, &page_revision);
    let path = draft_page_manifest_path(app_id, board_id, e_tag, &page.id, &page_revision);
    load_or_build_page_manifest(
        &state.prerun_manifest_cache,
        state.meta_bucket.as_generic().as_ref(),
        cache_key,
        &path,
        source,
        page,
        board_authority,
    )
    .await
}

/// The board-only authority of a draft ETag from the process cache or storage,
/// never from the board. `trust` records how long the shared copy is known to
/// exist, so warm calls touch no storage.
pub(crate) async fn trusted_draft_prerun_manifest(
    state: &AppState,
    app_id: &str,
    board_id: &str,
    e_tag: &str,
    trust: &TrustedUntil,
) -> Result<Option<Arc<PrerunManifest>>, ApiError> {
    if trust.holds()
        && let Some(hit) = state
            .prerun_manifest_cache
            .get(&draft_manifest_cache_key(app_id, board_id, e_tag))
            .filter(|hit| hit.page_events.is_empty())
    {
        return Ok(Some(hit));
    }
    let Some((manifest, written)) = load_etag_prerun_manifest(
        &state.prerun_manifest_cache,
        state.meta_bucket.as_generic().as_ref(),
        app_id,
        board_id,
        e_tag,
    )
    .await?
    else {
        return Ok(None);
    };
    trust.extend(draft_object_trusted_until(written));
    Ok(Some(manifest))
}

/// The current-format authority of an immutable version from the process cache
/// or storage, never from the board.
pub(crate) async fn stored_version_prerun_manifest(
    state: &AppState,
    app_id: &str,
    board_id: &str,
    version: (u32, u32, u32),
) -> Result<Option<Arc<PrerunManifest>>, ApiError> {
    load_cached_version_manifest(
        &state.prerun_manifest_cache,
        state.meta_bucket.as_generic().as_ref(),
        app_id,
        board_id,
        version,
    )
    .await
}

/// The exact board revision a set of [`PageContractFacts`] describes.
#[derive(Clone, Copy)]
pub(crate) enum BoardRevision<'a> {
    Draft { e_tag: &'a str },
    Version((u32, u32, u32)),
}

impl BoardRevision<'_> {
    fn facts_cache_key(&self, app_id: &str, board_id: &str) -> String {
        match self {
            Self::Draft { e_tag } => manifest_cache_key("draft-facts", app_id, board_id, &[*e_tag]),
            Self::Version(version) => {
                let version = format!("{}_{}_{}", version.0, version.1, version.2);
                manifest_cache_key("version-facts", app_id, board_id, &[&version])
            }
        }
    }

    fn facts_path(&self, app_id: &str, board_id: &str) -> Path {
        match self {
            Self::Draft { e_tag } => draft_page_contract_facts_path(app_id, board_id, e_tag),
            Self::Version(version) => version_page_contract_facts_path(
                &Path::from("apps").join(app_id.to_string()),
                board_id,
                *version,
            ),
        }
    }
}

/// The facts an earlier board load persisted for `revision`, or `None` when
/// none can be used and the caller has to load the board.
pub(crate) async fn page_contract_facts(
    state: &AppState,
    app_id: &str,
    board_id: &str,
    revision: BoardRevision<'_>,
) -> Option<Arc<CachedPageContractFacts>> {
    let cache_key = revision.facts_cache_key(app_id, board_id);
    if let Some(hit) = state.page_contract_facts.get(&cache_key) {
        return Some(hit);
    }
    let path = revision.facts_path(app_id, board_id);
    let facts = read_page_contract_facts(state.meta_bucket.as_generic().as_ref(), &path)
        .instrument(tracing::info_span!(
            target: "flow_like::observability",
            "page.facts.read"
        ))
        .await?;
    let entry = Arc::new(CachedPageContractFacts::new(facts));
    state.page_contract_facts.insert(cache_key, entry.clone());
    Some(entry)
}

async fn read_page_contract_facts(
    meta_store: &dyn ObjectStore,
    path: &Path,
) -> Option<PageContractFacts> {
    let bytes = match meta_store.get(path).await {
        Ok(result) => result.bytes().await,
        Err(StoreError::NotFound { .. }) => return None,
        Err(error) => Err(error),
    };
    let decoded = bytes
        .map_err(flow_like_types::Error::from)
        .and_then(|bytes| decode_page_contract_facts(&bytes));
    match decoded {
        Ok(facts) => Some(facts),
        Err(error) => {
            tracing::debug!(path = %path, error = %error, "Page contract facts unusable, loading the board");
            None
        }
    }
}

/// Persist the facts of a hydrated board so other instances resolve its Page
/// contracts without loading it. Best effort: a failure only costs the next
/// cold instance a board load. Facts are written only when this instance
/// derives the same authority that storage holds, so both paths sign alike.
pub(crate) async fn remember_page_contract_facts(
    state: &AppState,
    app_id: &str,
    board_id: &str,
    revision: BoardRevision<'_>,
    cached: &crate::state::CachedBoard,
    board_authority: &PrerunManifest,
) {
    let cache_key = revision.facts_cache_key(app_id, board_id);
    if state.page_contract_facts.contains_key(&cache_key)
        || cached.prerun_manifest().signature != board_authority.signature
    {
        return;
    }
    let content_hash = match cached.content_hash() {
        Ok(content_hash) => content_hash,
        Err(error) => {
            tracing::debug!(board_id, error = %error, "Page contract facts not derived");
            return;
        }
    };
    let facts = PageContractFacts::from_board(&cached.board, board_authority, content_hash);
    let path = revision.facts_path(app_id, board_id);
    let bytes = match encode_page_contract_facts(&facts) {
        Ok(bytes) => bytes,
        Err(error) => {
            tracing::warn!(path = %path, error = %error, "Page contract facts encode failed");
            return;
        }
    };
    if let Err(error) = state
        .meta_bucket
        .as_generic()
        .put(&path, PutPayload::from(bytes))
        .await
    {
        tracing::warn!(path = %path, error = %error, "Page contract facts persist failed");
        return;
    }
    let entry = CachedPageContractFacts::new(facts);
    entry.draft_snapshot.extend_from(&cached.draft_snapshot);
    entry.draft_authority.extend_from(&cached.draft_authority);
    state.page_contract_facts.insert(cache_key, Arc::new(entry));
}

/// Persist what Page requests of a freshly written draft read, while the writer still holds the
/// board it saved: the exact source snapshot, the board's prerun authority and its page contract
/// facts. Without them the first bootstrap and prerun after every save each hydrate the whole
/// board on whichever cold instance they reach. Best effort: a failure only costs the next request
/// that hydration, so the write never fails for it.
///
/// `source` is the exact object the writer stored under `cached.e_tag`, so the snapshot is one
/// PUT of those bytes rather than a read of the floating board, which a later save may already
/// have replaced.
pub(crate) async fn prewarm_draft_revision(
    state: &AppState,
    app_id: &str,
    board_id: &str,
    cached: &crate::state::CachedBoard,
    source: &flow_like_types::Bytes,
) {
    if cached.board.page_ids.is_empty() {
        return;
    }
    let prewarm = async {
        let (snapshot, authority) = flow_like_types::tokio::join!(
            persist_written_board_snapshot(state, app_id, board_id, cached, source),
            ensure_draft_prerun_manifest(state, app_id, board_id, cached),
        );
        if let Err(error) = snapshot {
            tracing::warn!(app_id, board_id, error = ?error, "Draft snapshot prewarm failed");
        }
        match authority {
            Ok(authority) => {
                remember_page_contract_facts(
                    state,
                    app_id,
                    board_id,
                    BoardRevision::Draft {
                        e_tag: cached.e_tag.trim(),
                    },
                    cached,
                    &authority,
                )
                .await;
            }
            Err(error) => {
                tracing::warn!(app_id, board_id, error = ?error, "Draft prerun authority prewarm failed");
            }
        }
    };
    prewarm
        .instrument(tracing::info_span!(
            target: "flow_like::observability",
            "board.revision.prewarm"
        ))
        .await;
}

#[cfg(test)]
mod draft_manifest_cache_tests {
    use super::{
        BoardRevision, PageManifestSource, PersistedVersionManifest, draft_manifest_cache_key,
        draft_manifest_path, draft_page_manifest_cache_key, draft_page_manifest_path,
        draft_source_path, ensure_cached_board_draft_manifest, ensure_cached_manifest_shared,
        exact_board_source_read_error, hash_canonical_json, legacy_manifest_path,
        load_cached_version_manifest, load_etag_prerun_manifest, load_or_build_page_manifest,
        manifest_path, page_manifest_matches_board_authority, page_payload_revision,
        persist_prerun_manifest, read_page_contract_facts, read_persisted_manifest,
        read_version_manifest, rebuild_etag_manifest_from_snapshot, version_manifest_cache_key,
        version_page_manifest_cache_key, version_page_manifest_path,
    };
    use flow_like::a2ui::Page;
    use flow_like::flow::{board::Board, compiled::PrerunManifest};
    use flow_like_storage::{
        Path,
        object_store::{Error as StoreError, ObjectStore, ObjectStoreExt, memory::InMemory},
    };
    use flow_like_types::{FromProto, ToProto};
    use std::sync::Arc;

    fn digest(value: serde_json::Value) -> String {
        let mut hasher = blake3::Hasher::new();
        hash_canonical_json(&mut hasher, &value);
        hasher.finalize().to_hex().to_string()
    }

    #[derive(Debug, Default)]
    struct ManifestStore {
        inner: InMemory,
        written: Option<chrono::DateTime<chrono::Utc>>,
        gets: std::sync::atomic::AtomicUsize,
        heads: std::sync::atomic::AtomicUsize,
        fail_get: std::sync::atomic::AtomicBool,
        fail_body: std::sync::atomic::AtomicBool,
        fail_head: std::sync::atomic::AtomicBool,
        fail_put: std::sync::atomic::AtomicBool,
    }

    impl std::fmt::Display for ManifestStore {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            write!(f, "manifest-test-store")
        }
    }

    fn manifest_store_error() -> StoreError {
        StoreError::Generic {
            store: "manifest-test-store",
            source: "injected storage failure".into(),
        }
    }

    #[async_trait::async_trait]
    impl ObjectStore for ManifestStore {
        async fn put_opts(
            &self,
            path: &Path,
            payload: flow_like_storage::object_store::PutPayload,
            opts: flow_like_storage::object_store::PutOptions,
        ) -> flow_like_storage::object_store::Result<flow_like_storage::object_store::PutResult>
        {
            if self.fail_put.load(std::sync::atomic::Ordering::SeqCst) {
                return Err(manifest_store_error());
            }
            self.inner.put_opts(path, payload, opts).await
        }

        async fn put_multipart_opts(
            &self,
            path: &Path,
            opts: flow_like_storage::object_store::PutMultipartOptions,
        ) -> flow_like_storage::object_store::Result<
            Box<dyn flow_like_storage::object_store::MultipartUpload>,
        > {
            self.inner.put_multipart_opts(path, opts).await
        }

        async fn get_opts(
            &self,
            path: &Path,
            opts: flow_like_storage::object_store::GetOptions,
        ) -> flow_like_storage::object_store::Result<flow_like_storage::object_store::GetResult>
        {
            use std::sync::atomic::Ordering;

            let head = opts.head;
            if head {
                self.heads.fetch_add(1, Ordering::SeqCst);
                if self.fail_head.load(Ordering::SeqCst) {
                    return Err(manifest_store_error());
                }
            } else {
                self.gets.fetch_add(1, Ordering::SeqCst);
                if self.fail_get.load(Ordering::SeqCst) {
                    return Err(manifest_store_error());
                }
            }
            let mut result = self.inner.get_opts(path, opts).await?;
            if let Some(written) = self.written {
                result.meta.last_modified = written;
            }
            if !head && self.fail_body.load(Ordering::SeqCst) {
                result.payload = flow_like_storage::object_store::GetResultPayload::Stream(
                    Box::pin(futures::stream::once(async { Err(manifest_store_error()) })),
                );
            }
            Ok(result)
        }

        fn delete_stream(
            &self,
            paths: futures::stream::BoxStream<
                'static,
                flow_like_storage::object_store::Result<Path>,
            >,
        ) -> futures::stream::BoxStream<'static, flow_like_storage::object_store::Result<Path>>
        {
            self.inner.delete_stream(paths)
        }

        fn list(
            &self,
            prefix: Option<&Path>,
        ) -> futures::stream::BoxStream<
            'static,
            flow_like_storage::object_store::Result<flow_like_storage::object_store::ObjectMeta>,
        > {
            self.inner.list(prefix)
        }

        async fn list_with_delimiter(
            &self,
            prefix: Option<&Path>,
        ) -> flow_like_storage::object_store::Result<flow_like_storage::object_store::ListResult>
        {
            self.inner.list_with_delimiter(prefix).await
        }

        async fn copy_opts(
            &self,
            from: &Path,
            to: &Path,
            opts: flow_like_storage::object_store::CopyOptions,
        ) -> flow_like_storage::object_store::Result<()> {
            self.inner.copy_opts(from, to, opts).await
        }
    }

    #[tokio::test]
    async fn draft_manifest_get_seeds_trust_without_another_storage_call() {
        use std::sync::atomic::Ordering;

        let written = chrono::Utc::now() - chrono::Duration::hours(1);
        let store = ManifestStore {
            written: Some(written),
            ..Default::default()
        };
        let board = Board::new_detached(Some("board-1".into()), Path::from("apps/app-1"));
        let mut persisted_board = board.clone();
        persisted_board.execution_mode = flow_like::flow::board::ExecutionMode::Local;
        let persisted = PrerunManifest::from_board(&persisted_board);
        let cached = crate::state::CachedBoard::new("etag-1".into(), board);
        let path = draft_manifest_path("app-1", "board-1", "etag-1");
        assert!(persist_prerun_manifest(&store, &path, &persisted).await);
        let cache = moka::sync::Cache::builder().max_capacity(4).build();

        for _ in 0..2 {
            let loaded =
                ensure_cached_board_draft_manifest(&cache, &store, "app-1", "board-1", &cached)
                    .await
                    .unwrap();
            assert_eq!(loaded.as_ref(), &persisted);
            assert!(cached.draft_authority.holds());
        }
        assert_eq!(store.gets.load(Ordering::SeqCst), 1);
        assert_eq!(store.heads.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn draft_manifest_get_keeps_expired_retention_untrusted() {
        use std::sync::atomic::Ordering;

        let written = chrono::Utc::now() - chrono::Duration::days(2);
        let store = ManifestStore {
            written: Some(written),
            ..Default::default()
        };
        let board = Board::new_detached(Some("board-1".into()), Path::from("apps/app-1"));
        let persisted = PrerunManifest::from_board(&board);
        let cached = crate::state::CachedBoard::new("etag-1".into(), board);
        let path = draft_manifest_path("app-1", "board-1", "etag-1");
        assert!(persist_prerun_manifest(&store, &path, &persisted).await);
        let cache = moka::sync::Cache::builder().max_capacity(4).build();

        for expected_heads in 0..2 {
            let loaded =
                ensure_cached_board_draft_manifest(&cache, &store, "app-1", "board-1", &cached)
                    .await
                    .unwrap();
            assert_eq!(loaded.as_ref(), &persisted);
            assert!(!cached.draft_authority.holds());
            assert_eq!(store.heads.load(Ordering::SeqCst), expected_heads);
        }

        store.fail_head.store(true, Ordering::SeqCst);
        assert!(
            ensure_cached_board_draft_manifest(&cache, &store, "app-1", "board-1", &cached)
                .await
                .is_err()
        );
        assert!(!cached.draft_authority.holds());
        assert_eq!(store.heads.load(Ordering::SeqCst), 2);

        // Only a successful new write may establish a new retention window.
        store.fail_head.store(false, Ordering::SeqCst);
        store.inner.delete(&path).await.unwrap();
        let repaired =
            ensure_cached_board_draft_manifest(&cache, &store, "app-1", "board-1", &cached)
                .await
                .unwrap();
        assert_eq!(repaired.as_ref(), &persisted);
        assert!(cached.draft_authority.holds());
        assert_eq!(store.gets.load(Ordering::SeqCst), 1);
        assert_eq!(store.heads.load(Ordering::SeqCst), 3);
    }

    #[tokio::test]
    async fn draft_manifest_failed_reads_do_not_establish_trust() {
        use std::sync::atomic::Ordering;

        for failure in ["missing", "get", "body", "invalid", "format", "page"] {
            let store = ManifestStore::default();
            let board = Board::new_detached(Some("board-1".into()), Path::from("apps/app-1"));
            let manifest = if failure == "page" {
                PrerunManifest::from_board_and_page(&board, &Page::new("page-1", "Page", "/"))
                    .unwrap()
            } else {
                PrerunManifest::from_board(&board)
            };
            let cached = crate::state::CachedBoard::new("etag-1".into(), board);
            let path = draft_manifest_path("app-1", "board-1", "etag-1");
            let mut bytes = super::encode_manifest(&manifest).unwrap();
            if failure == "invalid" {
                bytes = b"unreadable manifest".to_vec();
            } else if failure == "format" {
                bytes[4..6].copy_from_slice(&u16::MAX.to_le_bytes());
            }
            if failure != "missing" {
                store.inner.put(&path, bytes.into()).await.unwrap();
            }
            store.fail_get.store(failure == "get", Ordering::SeqCst);
            store.fail_body.store(failure == "body", Ordering::SeqCst);
            store.fail_put.store(true, Ordering::SeqCst);
            let cache = moka::sync::Cache::builder().max_capacity(4).build();

            assert!(
                ensure_cached_board_draft_manifest(&cache, &store, "app-1", "board-1", &cached)
                    .await
                    .is_err(),
                "{failure} must not use metadata from an unvalidated read"
            );
            assert!(!cached.draft_authority.holds(), "{failure}");
            assert!(
                cache
                    .get(&draft_manifest_cache_key("app-1", "board-1", "etag-1"))
                    .is_none()
            );

            store.fail_put.store(false, Ordering::SeqCst);
            let repaired =
                ensure_cached_board_draft_manifest(&cache, &store, "app-1", "board-1", &cached)
                    .await
                    .unwrap();
            assert_eq!(repaired.as_ref(), cached.prerun_manifest().as_ref());
            assert!(cached.draft_authority.holds(), "{failure}");
        }
    }

    #[tokio::test]
    async fn shared_preflight_checks_source_existence_format_and_authority_lifecycle() {
        use super::{
            BOARD_PREFLIGHT_NAMESPACE, BOARD_PREFLIGHT_TTL, BoardPreflightMetadata,
            board_preflight_key, load_cached_board_prerun_manifest,
        };
        use crate::cache::{CacheBackendHandle, best_effort};
        use axum::response::IntoResponse;
        use flow_like::flow::board::format;

        for version in [None, Some((1, 2, 3))] {
            let store = InMemory::new();
            let cache = CacheBackendHandle::memory_for_test();
            let root = Path::from("apps").join("app");
            let source = Board::proto_path(&root, "board", version);
            // A cache hit must use HEAD only. These bytes cannot decode as a Board.
            let written = store.put(&source, "source revision".into()).await.unwrap();
            let e_tag = written.e_tag.unwrap();
            let key =
                board_preflight_key("store-a", &[0; 32], "app", "board", version, &e_tag).unwrap();
            best_effort::set(
                &cache,
                BOARD_PREFLIGHT_NAMESPACE,
                &key,
                &BoardPreflightMetadata { required_format: 2 },
                BOARD_PREFLIGHT_TTL,
            )
            .await;

            let board = Board::new_detached(Some("board".into()), root.clone());
            let manifest = PrerunManifest::from_board(&board);
            let path = match version {
                Some(version) => manifest_path(&root, "board", version),
                None => draft_manifest_path("app", "board", &e_tag),
            };
            assert!(persist_prerun_manifest(&store, &path, &manifest).await);
            let fresh_handle =
                CacheBackendHandle::from_store_for_test(cache.store().await.unwrap());
            let local = moka::sync::Cache::builder().max_capacity(4).build();

            let incompatible = format::with_supported_version(
                1,
                load_cached_board_prerun_manifest(
                    &fresh_handle,
                    &local,
                    &store,
                    "store-a",
                    &[0; 32],
                    "app",
                    "board",
                    version,
                ),
            )
            .await
            .unwrap_err();
            assert_eq!(
                incompatible.into_response().status(),
                axum::http::StatusCode::UPGRADE_REQUIRED
            );

            let hit = format::with_supported_version(
                2,
                load_cached_board_prerun_manifest(
                    &fresh_handle,
                    &local,
                    &store,
                    "store-a",
                    &[0; 32],
                    "app",
                    "board",
                    version,
                ),
            )
            .await
            .unwrap()
            .unwrap();
            assert_eq!(hit.as_ref(), &manifest);

            // A draft authority under lifecycle-managed tmp/ is repaired before
            // warm authority is returned. A version's authority is only removed
            // with its board, so a warm hit never touches (or resurrects) it.
            store.delete(&path).await.unwrap();
            assert!(
                load_cached_board_prerun_manifest(
                    &fresh_handle,
                    &local,
                    &store,
                    "store-a",
                    &[0; 32],
                    "app",
                    "board",
                    version,
                )
                .await
                .unwrap()
                .is_some()
            );
            assert_eq!(store.head(&path).await.is_ok(), version.is_none());

            store.delete(&source).await.unwrap();
            let missing = load_cached_board_prerun_manifest(
                &fresh_handle,
                &local,
                &store,
                "store-a",
                &[0; 32],
                "app",
                "board",
                version,
            )
            .await
            .unwrap_err();
            assert_eq!(
                missing.into_response().status(),
                axum::http::StatusCode::NOT_FOUND
            );
        }
    }

    #[tokio::test]
    async fn shared_preflight_revalidates_changed_sources_and_registry() {
        use super::{
            BOARD_PREFLIGHT_NAMESPACE, BOARD_PREFLIGHT_TTL, BoardPreflightMetadata,
            board_preflight_key, load_cached_board_prerun_manifest,
        };
        use crate::cache::{CacheBackendHandle, best_effort};

        let store = InMemory::new();
        let cache = CacheBackendHandle::memory_for_test();
        let root = Path::from("apps").join("app");
        let source = Board::proto_path(&root, "board", None);
        let e_tag = store
            .put(&source, "first".into())
            .await
            .unwrap()
            .e_tag
            .unwrap();
        let key = board_preflight_key("store-a", &[0; 32], "app", "board", None, &e_tag).unwrap();
        best_effort::set(
            &cache,
            BOARD_PREFLIGHT_NAMESPACE,
            &key,
            &BoardPreflightMetadata { required_format: 1 },
            BOARD_PREFLIGHT_TTL,
        )
        .await;
        let local = moka::sync::Cache::builder().max_capacity(4).build();
        let board = Board::new_detached(Some("board".into()), root);
        let manifest = PrerunManifest::from_board(&board);
        let path = draft_manifest_path("app", "board", &e_tag);
        assert!(persist_prerun_manifest(&store, &path, &manifest).await);
        assert!(
            load_cached_board_prerun_manifest(
                &cache, &local, &store, "store-a", &[1; 32], "app", "board", None,
            )
            .await
            .unwrap()
            .is_none()
        );

        store.put(&source, "changed".into()).await.unwrap();
        assert!(
            load_cached_board_prerun_manifest(
                &cache, &local, &store, "store-a", &[0; 32], "app", "board", None,
            )
            .await
            .unwrap()
            .is_none()
        );

        assert_ne!(
            key,
            board_preflight_key("store-a", &[0; 32], "app", "board", Some((1, 2, 3)), &e_tag)
                .unwrap(),
        );
        assert!(board_preflight_key("store-a", &[0; 32], "app", "board", None, "").is_none());
    }

    #[test]
    fn page_cache_revision_is_independent_of_json_object_order() {
        assert_eq!(
            digest(serde_json::json!({"a": 1, "b": {"x": true, "y": false}})),
            digest(serde_json::json!({"b": {"y": false, "x": true}, "a": 1}))
        );
        assert_ne!(
            digest(serde_json::json!({"actions": ["a", "b"]})),
            digest(serde_json::json!({"actions": ["b", "a"]}))
        );
    }

    #[test]
    fn version_and_draft_cache_selectors_have_disjoint_namespaces() {
        assert_ne!(
            version_manifest_cache_key("app-1", "board-1", (1, 2, 3)),
            draft_manifest_cache_key("app-1", "board-1", "1_2_3")
        );
        assert_ne!(
            draft_manifest_cache_key("app:one", "board", "etag"),
            draft_manifest_cache_key("app", "one:board", "etag")
        );
    }

    #[test]
    fn page_manifest_read_requires_the_exact_board_authority_and_page() {
        let board = Board::new_detached(Some("board-1".into()), Path::from("apps").join("app-1"));
        let authority = PrerunManifest::from_board(&board);
        let page = Page::new("page-1", "Page", "/");
        let candidate = PrerunManifest::from_board_and_page(&board, &page).unwrap();
        assert!(page_manifest_matches_board_authority(
            &candidate, &authority, "page-1"
        ));
        assert!(!page_manifest_matches_board_authority(
            &candidate, &authority, "page-2"
        ));

        let mut different_board = board.clone();
        different_board.execution_mode = flow_like::flow::board::ExecutionMode::Local;
        let different_authority = PrerunManifest::from_board(&different_board);
        assert!(!page_manifest_matches_board_authority(
            &candidate,
            &different_authority,
            "page-1"
        ));
    }

    #[test]
    fn page_payload_revision_changes_with_execution_content() {
        let page = Page::new("page-1", "Page", "/");
        let before = page_payload_revision(&page).unwrap();
        let mut changed = page.clone();
        changed.on_load_event_id = Some("entry-1".into());

        assert_ne!(before, page_payload_revision(&changed).unwrap());
        assert_eq!(before, page_payload_revision(&page).unwrap());
    }

    #[tokio::test]
    async fn fresh_lambda_cache_reads_etag_manifest_from_shared_storage() {
        let store: Arc<dyn ObjectStore> = Arc::new(InMemory::new());
        let mut persisted_board =
            Board::new_detached(Some("board-1".into()), Path::from("apps").join("app-1"));
        persisted_board.execution_mode = flow_like::flow::board::ExecutionMode::Local;
        let persisted = PrerunManifest::from_board(&persisted_board);
        let path = draft_manifest_path("app-1", "board-1", "etag-1");
        assert!(persist_prerun_manifest(store.as_ref(), &path, &persisted).await);

        // This cache represents a different cold Lambda from the writer.
        let fresh_cache = moka::sync::Cache::builder().max_capacity(4).build();
        let (loaded, _) =
            load_etag_prerun_manifest(&fresh_cache, store.as_ref(), "app-1", "board-1", "etag-1")
                .await
                .unwrap()
                .expect("the persisted ETag artifact should satisfy a cold loader");

        let rebuilt = PrerunManifest::from_board(&Board::new_detached(
            Some("board-1".into()),
            Path::from("apps").join("app-1"),
        ));
        assert_eq!(loaded.as_ref(), &persisted);
        assert_ne!(loaded.signature, rebuilt.signature);
        assert!(
            fresh_cache
                .get(&draft_manifest_cache_key("app-1", "board-1", "etag-1"))
                .is_some()
        );

        store.delete(&path).await.unwrap();
        let (warm, _) =
            load_etag_prerun_manifest(&fresh_cache, store.as_ref(), "app-1", "board-1", "etag-1")
                .await
                .unwrap()
                .expect("a warm cache hit should restore its missing shared artifact");
        assert_eq!(warm.as_ref(), &persisted);

        let next_cold_cache = moka::sync::Cache::builder().max_capacity(4).build();
        let (next_cold, _) = load_etag_prerun_manifest(
            &next_cold_cache,
            store.as_ref(),
            "app-1",
            "board-1",
            "etag-1",
        )
        .await
        .unwrap()
        .expect("the next cold Lambda should see the restored shared artifact");
        assert_eq!(next_cold.as_ref(), &persisted);
    }

    #[tokio::test]
    async fn swept_etag_manifest_is_rebuilt_from_the_exact_board_snapshot() {
        let store: Arc<dyn ObjectStore> = Arc::new(InMemory::new());
        let mut board =
            Board::new_detached(Some("board-1".into()), Path::from("apps").join("app-1"));
        board.execution_mode = flow_like::flow::board::ExecutionMode::Local;
        let authority = PrerunManifest::from_board(&board);
        flow_like::utils::compression::compress_to_file(
            store.clone(),
            draft_source_path("app-1", "board-1", "etag-1"),
            &board.to_proto(),
        )
        .await
        .unwrap();

        let cache = moka::sync::Cache::builder().max_capacity(4).build();
        let rebuilt = rebuild_etag_manifest_from_snapshot(
            &cache,
            &store,
            "app-1",
            "board-1",
            "etag-1",
            |proto| async move { Ok::<_, crate::error::ApiError>(Board::from_proto(proto)) },
        )
        .await
        .unwrap()
        .expect("the surviving snapshot should rebuild the swept manifest");

        // Determinism keeps the rebuilt authority equal to the signed one.
        assert_eq!(rebuilt.as_ref(), &authority);
        assert_eq!(rebuilt.signature, authority.signature);
        assert!(
            cache
                .get(&draft_manifest_cache_key("app-1", "board-1", "etag-1"))
                .is_some()
        );

        // The rebuild is persisted, so the next cold loader reads it directly.
        let fresh_cache = moka::sync::Cache::builder().max_capacity(4).build();
        let (reloaded, _) =
            load_etag_prerun_manifest(&fresh_cache, store.as_ref(), "app-1", "board-1", "etag-1")
                .await
                .unwrap()
                .expect("the rebuilt artifact should satisfy a cold loader");
        assert_eq!(reloaded.as_ref(), &authority);

        // A missing snapshot keeps the caller failing closed.
        let missing = rebuild_etag_manifest_from_snapshot(
            &cache,
            &store,
            "app-1",
            "board-1",
            "etag-2",
            |proto| async move { Ok::<_, crate::error::ApiError>(Board::from_proto(proto)) },
        )
        .await
        .unwrap();
        assert!(missing.is_none());
    }

    #[test]
    fn exact_board_source_if_match_race_maps_to_a_client_actionable_status() {
        let path = Path::from("apps").join("app-1").join("board-1.board");

        let stale = exact_board_source_read_error(
            &path,
            "etag-1",
            StoreError::Precondition {
                path: path.to_string(),
                source: "the board was saved concurrently".into(),
            },
        );
        assert_eq!(stale.status(), axum::http::StatusCode::BAD_REQUEST);

        let broken = exact_board_source_read_error(
            &path,
            "etag-1",
            StoreError::Generic {
                store: "test",
                source: "boom".into(),
            },
        );
        assert_eq!(
            broken.status(),
            axum::http::StatusCode::INTERNAL_SERVER_ERROR
        );
    }

    /// The writer's own bytes are the snapshot of its ETag, even once a later save replaced the
    /// floating board, which a read-back copy can no longer reach.
    #[tokio::test]
    async fn a_writer_snapshots_the_bytes_it_saved_after_the_board_moved_on() {
        use flow_like_storage::object_store::PutPayload;

        let store = InMemory::new();
        let source_path = Board::proto_path(&Path::from("apps").join("app-1"), "board-1", None);
        let saved = store
            .put(&source_path, PutPayload::from_static(b"first save"))
            .await
            .unwrap();
        let e_tag = saved.e_tag.unwrap();
        store
            .put(&source_path, PutPayload::from_static(b"second save"))
            .await
            .unwrap();
        let snapshot_path = draft_source_path("app-1", "board-1", &e_tag);

        assert!(
            super::copy_exact_board_source(&store, "app-1", "board-1", &e_tag, &snapshot_path)
                .await
                .is_err()
        );
        super::write_board_snapshot(
            &store,
            "app-1",
            "board-1",
            &e_tag,
            &flow_like_types::Bytes::from_static(b"first save"),
        )
        .await
        .unwrap();

        let snapshot = store.get(&snapshot_path).await.unwrap().bytes().await;
        assert_eq!(snapshot.unwrap().as_ref(), b"first save");
        assert!(
            super::write_board_snapshot(&store, "app-1", "board-1", " ", &Default::default())
                .await
                .is_err(),
            "a write without an ETag has no snapshot path"
        );
    }

    #[tokio::test]
    async fn board_authority_loader_rejects_a_page_aware_artifact() {
        let store: Arc<dyn ObjectStore> = Arc::new(InMemory::new());
        let board = Board::new_detached(Some("board-1".into()), Path::from("apps").join("app-1"));
        let manifest =
            PrerunManifest::from_board_and_page(&board, &Page::new("page-1", "Page", "/")).unwrap();
        let path = draft_manifest_path("app-1", "board-1", "etag-1");
        assert!(persist_prerun_manifest(store.as_ref(), &path, &manifest).await);

        let fresh_cache = moka::sync::Cache::builder().max_capacity(4).build();
        assert!(
            load_etag_prerun_manifest(&fresh_cache, store.as_ref(), "app-1", "board-1", "etag-1")
                .await
                .unwrap()
                .is_none()
        );
    }

    #[tokio::test]
    async fn cached_draft_authority_is_republished_after_shared_deletion() {
        let store: Arc<dyn ObjectStore> = Arc::new(InMemory::new());
        let board = Board::new_detached(Some("board-1".into()), Path::from("apps").join("app-1"));
        let cached = PrerunManifest::from_board(&board);
        let path = draft_manifest_path("app-1", "board-1", "etag-1");
        assert!(persist_prerun_manifest(store.as_ref(), &path, &cached).await);
        let written = store.head(&path).await.unwrap().last_modified;
        assert_eq!(
            ensure_cached_manifest_shared(store.as_ref(), &path, &cached)
                .await
                .unwrap(),
            std::time::SystemTime::from(written),
            "an existing copy reports when lifecycle cleanup started counting"
        );
        store.delete(&path).await.unwrap();

        let before_repair = std::time::SystemTime::now();
        assert!(
            ensure_cached_manifest_shared(store.as_ref(), &path, &cached)
                .await
                .unwrap()
                >= before_repair
        );
        assert_eq!(
            read_persisted_manifest(store.as_ref(), &path)
                .await
                .map(|(manifest, _)| manifest),
            Some(cached)
        );
    }

    #[tokio::test]
    async fn page_manifest_hits_touch_no_storage_and_cold_loaders_rebuild_the_copy() {
        use crate::routes::app::artifact_cache::test_support::TestStore;
        use std::sync::atomic::Ordering;

        let store = TestStore::default();
        let storage_root = Path::from("apps").join("app-1");
        let board = Board::new_detached(Some("board-1".into()), storage_root.clone());
        let authority = PrerunManifest::from_board(&board);
        let page = Page::new("page-1", "Page", "/");
        let revision = page_payload_revision(&page).unwrap();
        let path =
            version_page_manifest_path(&storage_root, "board-1", (1, 2, 3), &page.id, &revision);
        let key =
            version_page_manifest_cache_key("app-1", "board-1", (1, 2, 3), &page.id, &revision);
        let warm = moka::sync::Cache::builder().max_capacity(4).build();
        let cold = moka::sync::Cache::builder().max_capacity(4).build();

        let built = load_or_build_page_manifest(
            &warm,
            &store,
            key.clone(),
            &path,
            PageManifestSource::Board(&board),
            &page,
            &authority,
        )
        .await
        .unwrap();
        store.delete(&path).await.unwrap();
        let reads = store.reads.load(Ordering::SeqCst);
        let hit = load_or_build_page_manifest(
            &warm,
            &store,
            key.clone(),
            &path,
            PageManifestSource::Board(&board),
            &page,
            &authority,
        )
        .await
        .unwrap();
        assert_eq!(hit, built);
        assert_eq!(store.reads.load(Ordering::SeqCst), reads);
        assert!(
            store.head(&path).await.is_err(),
            "a warm hit must not probe or repair storage"
        );

        let rebuilt = load_or_build_page_manifest(
            &cold,
            &store,
            key,
            &path,
            PageManifestSource::Board(&board),
            &page,
            &authority,
        )
        .await
        .unwrap();
        assert_eq!(rebuilt, built);
        assert!(store.head(&path).await.is_ok());
    }

    fn board_with_page_entry() -> (Board, Page) {
        let mut board =
            Board::new_detached(Some("board-1".into()), Path::from("apps").join("app-1"));
        let mut entry = flow_like::flow::node::Node::new("events_simple", "load", "", "Events");
        entry.id = "load".into();
        entry.set_start(true);
        board.nodes.insert(entry.id.clone(), entry);
        board.page_ids.push("page-1".into());
        let mut page = Page::new("page-1", "Page", "/");
        page.board_id = Some("board-1".into());
        page.on_load_event_id = Some("load".into());
        (board, page)
    }

    #[tokio::test]
    async fn page_manifests_rebuilt_from_facts_match_board_rebuilds() {
        use crate::routes::app::artifact_cache::test_support::TestStore;

        let (board, page) = board_with_page_entry();
        let authority = PrerunManifest::from_board(&board);
        let facts = flow_like::flow::compiled::prerun::PageContractFacts::from_board(
            &board,
            &authority,
            board.content_hash(),
        );
        let revision = page_payload_revision(&page).unwrap();
        let store = TestStore::default();
        let board_path = draft_page_manifest_path("app-1", "board-1", "\"a\"", &page.id, &revision);
        let facts_path = draft_page_manifest_path("app-1", "board-1", "\"b\"", &page.id, &revision);
        let cache = moka::sync::Cache::builder().max_capacity(4).build();

        let from_board = load_or_build_page_manifest(
            &cache,
            &store,
            "board".into(),
            &board_path,
            PageManifestSource::Board(&board),
            &page,
            &authority,
        )
        .await
        .unwrap();
        let from_facts = load_or_build_page_manifest(
            &cache,
            &store,
            "facts".into(),
            &facts_path,
            PageManifestSource::Facts(&facts),
            &page,
            &authority,
        )
        .await
        .unwrap();
        assert_eq!(from_facts, from_board);
        assert_eq!(
            read_persisted_manifest(&store, &facts_path)
                .await
                .map(|(manifest, _)| manifest)
                .as_ref(),
            Some(from_board.as_ref())
        );
    }

    #[tokio::test]
    async fn page_contract_facts_round_trip_through_storage() {
        use flow_like::flow::compiled::prerun::{PageContractFacts, encode_page_contract_facts};

        let (board, _) = board_with_page_entry();
        let authority = PrerunManifest::from_board(&board);
        let facts = PageContractFacts::from_board(&board, &authority, board.content_hash());
        let store = InMemory::new();
        let draft = BoardRevision::Draft { e_tag: "\"etag\"" };
        let version = BoardRevision::Version((1, 2, 3));
        let draft_path = draft.facts_path("app-1", "board-1");
        let version_path = version.facts_path("app-1", "board-1");
        assert_ne!(draft_path, version_path);
        assert_ne!(
            draft.facts_cache_key("app-1", "board-1"),
            version.facts_cache_key("app-1", "board-1")
        );
        assert!(
            draft
                .facts_cache_key("app-1", "board-1")
                .starts_with("app-1:board-1:"),
            "board deletion drops facts by this prefix"
        );

        assert!(
            read_page_contract_facts(&store, &draft_path)
                .await
                .is_none()
        );
        store
            .put(
                &draft_path,
                encode_page_contract_facts(&facts).unwrap().into(),
            )
            .await
            .unwrap();
        assert_eq!(
            read_page_contract_facts(&store, &draft_path).await,
            Some(facts)
        );
        store
            .put(&version_path, b"{\"format\":1}".to_vec().into())
            .await
            .unwrap();
        assert!(
            read_page_contract_facts(&store, &version_path)
                .await
                .is_none()
        );
    }

    #[tokio::test]
    async fn version_authority_hits_touch_no_storage() {
        use crate::routes::app::artifact_cache::test_support::TestStore;
        use std::sync::atomic::Ordering;

        let store = TestStore::default();
        let storage_root = Path::from("apps").join("app-1");
        let authority = PrerunManifest::from_board(&Board::new_detached(
            Some("board-1".into()),
            storage_root.clone(),
        ));
        let path = manifest_path(&storage_root, "board-1", (1, 2, 3));
        assert!(persist_prerun_manifest(&store, &path, &authority).await);
        let cache = moka::sync::Cache::builder().max_capacity(4).build();
        let loaded = load_cached_version_manifest(&cache, &store, "app-1", "board-1", (1, 2, 3))
            .await
            .unwrap()
            .expect("the persisted authority satisfies a cold loader");
        assert_eq!(loaded.as_ref(), &authority);

        store.delete(&path).await.unwrap();
        let reads = store.reads.load(Ordering::SeqCst);
        let warm = load_cached_version_manifest(&cache, &store, "app-1", "board-1", (1, 2, 3))
            .await
            .unwrap()
            .expect("a warm hit serves the immutable authority from memory");
        assert_eq!(warm.signature, authority.signature);
        assert_eq!(store.reads.load(Ordering::SeqCst), reads);
        assert!(store.head(&path).await.is_err());
    }

    #[test]
    fn board_deletion_prefix_selects_every_manifest_of_that_board_only() {
        let prefix = "app-1:board-1:";
        for key in [
            version_manifest_cache_key("app-1", "board-1", (1, 2, 3)),
            version_page_manifest_cache_key("app-1", "board-1", (1, 2, 3), "page-1", "rev"),
            draft_manifest_cache_key("app-1", "board-1", "etag-1"),
            draft_page_manifest_cache_key("app-1", "board-1", "etag-1", "page-1", "rev"),
        ] {
            assert!(key.starts_with(prefix), "{key}");
        }
        assert!(!version_manifest_cache_key("app-1", "board-10", (1, 2, 3)).starts_with(prefix));
        assert!(!draft_manifest_cache_key("app-10", "board-1", "etag-1").starts_with(prefix));
    }

    #[tokio::test]
    async fn pinned_pages_publish_to_disjoint_keys_without_changing_callback_authority() {
        let store: Arc<dyn ObjectStore> = Arc::new(InMemory::new());
        let storage_root = Path::from("apps").join("app-1");
        let mut board = Board::new_detached(Some("board-1".into()), storage_root.clone());
        board.page_ids = vec!["page-1".into(), "page-2".into()];
        let authority = PrerunManifest::from_board(&board);
        let authority_path = manifest_path(&storage_root, "board-1", (1, 2, 3));
        assert!(persist_prerun_manifest(store.as_ref(), &authority_path, &authority).await);
        let minted_callback_revision = authority.signature.clone();

        let page_1 = Page::new("page-1", "First", "/first");
        let page_2 = Page::new("page-2", "Second", "/second");
        let revision_1 = page_payload_revision(&page_1).unwrap();
        let revision_2 = page_payload_revision(&page_2).unwrap();
        let path_1 = version_page_manifest_path(
            &storage_root,
            "board-1",
            (1, 2, 3),
            &page_1.id,
            &revision_1,
        );
        let path_2 = version_page_manifest_path(
            &storage_root,
            "board-1",
            (1, 2, 3),
            &page_2.id,
            &revision_2,
        );
        assert_ne!(path_1, path_2);
        assert_ne!(
            version_page_manifest_cache_key("app-1", "board-1", (1, 2, 3), &page_1.id, &revision_1,),
            version_page_manifest_cache_key("app-1", "board-1", (1, 2, 3), &page_2.id, &revision_2,)
        );

        let manifest_1 = PrerunManifest::from_board_and_page(&board, &page_1).unwrap();
        let manifest_2 = PrerunManifest::from_board_and_page(&board, &page_2).unwrap();
        let (write_1, write_2) = tokio::join!(
            persist_prerun_manifest(store.as_ref(), &path_1, &manifest_1),
            persist_prerun_manifest(store.as_ref(), &path_2, &manifest_2),
        );
        assert!(write_1 && write_2);
        assert_eq!(
            read_persisted_manifest(store.as_ref(), &path_1)
                .await
                .map(|(manifest, _)| manifest),
            Some(manifest_1)
        );
        assert_eq!(
            read_persisted_manifest(store.as_ref(), &path_2)
                .await
                .map(|(manifest, _)| manifest),
            Some(manifest_2)
        );

        let (callback_authority, _) = read_persisted_manifest(store.as_ref(), &authority_path)
            .await
            .expect("board authority should remain readable after both Page writes");
        assert!(callback_authority.page_events.is_empty());
        assert_eq!(callback_authority.signature, minted_callback_revision);
    }

    #[tokio::test]
    async fn format_scoped_version_manifest_isolated_from_legacy_writers() {
        let store: Arc<dyn ObjectStore> = Arc::new(InMemory::new());
        let storage_root = Path::from("apps").join("app-1");
        let current_path = manifest_path(&storage_root, "board-1", (1, 2, 3));
        let legacy_path = legacy_manifest_path(&storage_root, "board-1", (1, 2, 3));
        assert_ne!(current_path, legacy_path);

        let current = PrerunManifest::from_board(&Board::new_detached(
            Some("board-1".into()),
            storage_root.clone(),
        ));
        assert!(persist_prerun_manifest(store.as_ref(), &current_path, &current).await);

        let mut legacy_board = Board::new_detached(Some("board-1".into()), storage_root);
        legacy_board.execution_mode = flow_like::flow::board::ExecutionMode::Local;
        let legacy = PrerunManifest::from_board(&legacy_board);
        assert!(persist_prerun_manifest(store.as_ref(), &legacy_path, &legacy).await);

        match read_version_manifest(store.as_ref(), &current_path, &legacy_path)
            .await
            .expect("current authority should be readable")
        {
            PersistedVersionManifest::Current(loaded) => assert_eq!(loaded, current),
            PersistedVersionManifest::Legacy => panic!("legacy writer shadowed current authority"),
        }
    }

    #[tokio::test]
    async fn version_manifest_reader_reports_legacy_fallback_on_current_miss() {
        let store: Arc<dyn ObjectStore> = Arc::new(InMemory::new());
        let storage_root = Path::from("apps").join("app-1");
        let current_path = manifest_path(&storage_root, "board-1", (1, 2, 3));
        let legacy_path = legacy_manifest_path(&storage_root, "board-1", (1, 2, 3));
        let legacy =
            PrerunManifest::from_board(&Board::new_detached(Some("board-1".into()), storage_root));
        assert!(persist_prerun_manifest(store.as_ref(), &legacy_path, &legacy).await);

        assert!(matches!(
            read_version_manifest(store.as_ref(), &current_path, &legacy_path).await,
            Some(PersistedVersionManifest::Legacy)
        ));
        assert!(
            read_persisted_manifest(store.as_ref(), &current_path)
                .await
                .is_none()
        );
    }

    #[tokio::test]
    async fn version_board_authority_rejects_page_dependent_bytes() {
        let store: Arc<dyn ObjectStore> = Arc::new(InMemory::new());
        let storage_root = Path::from("apps").join("app-1");
        let board = Board::new_detached(Some("board-1".into()), storage_root.clone());
        let page_manifest =
            PrerunManifest::from_board_and_page(&board, &Page::new("page-1", "Page", "/")).unwrap();
        let current_path = manifest_path(&storage_root, "board-1", (1, 2, 3));
        let legacy_path = legacy_manifest_path(&storage_root, "board-1", (1, 2, 3));
        assert!(persist_prerun_manifest(store.as_ref(), &current_path, &page_manifest).await);

        assert!(
            read_version_manifest(store.as_ref(), &current_path, &legacy_path)
                .await
                .is_none()
        );
    }
}

const BOARD_PREFLIGHT_NAMESPACE: &str = "board-preflight-v1";
const BOARD_PREFLIGHT_TTL: Duration = Duration::from_secs(60 * 60);

#[derive(Serialize, Deserialize)]
struct BoardPreflightMetadata {
    required_format: u32,
}

fn board_preflight_key(
    storage_scope: &str,
    registry_fingerprint: &[u8; 32],
    app_id: &str,
    board_id: &str,
    version: Option<(u32, u32, u32)>,
    e_tag: &str,
) -> Option<String> {
    if e_tag.trim().is_empty() {
        return None;
    }
    let identity = serde_json::json!([
        storage_scope,
        registry_fingerprint,
        format::CURRENT_BOARD_FORMAT_VERSION,
        app_id,
        board_id,
        version,
        e_tag,
    ]);
    Some(
        blake3::hash(identity.to_string().as_bytes())
            .to_hex()
            .to_string(),
    )
}

/// A source HEAD is required even when both metadata and manifest are cached.
/// Deleting a board therefore revokes preflight access to its old artifacts.
#[allow(clippy::too_many_arguments)]
async fn load_cached_board_prerun_manifest(
    cache: &CacheBackendHandle,
    manifest_cache: &moka::sync::Cache<String, Arc<PrerunManifest>>,
    meta_store: &dyn ObjectStore,
    storage_scope: &str,
    registry_fingerprint: &[u8; 32],
    app_id: &str,
    board_id: &str,
    version: Option<(u32, u32, u32)>,
) -> Result<Option<Arc<PrerunManifest>>, ApiError> {
    let storage_root = Path::from("apps").join(app_id.to_string());
    let source_path = Board::proto_path(&storage_root, board_id, version);
    let head = meta_store
        .head(&source_path)
        .await
        .map_err(|error| match error {
            StoreError::NotFound { .. } => {
                ApiError::not_found(format!("Board {board_id} not found"))
            }
            other => ApiError::from(other),
        })?;
    let e_tag = head.e_tag.as_deref().unwrap_or_default();
    let Some(key) = board_preflight_key(
        storage_scope,
        registry_fingerprint,
        app_id,
        board_id,
        version,
        e_tag,
    ) else {
        return Ok(None);
    };
    let Some(metadata) =
        best_effort::get::<BoardPreflightMetadata>(cache, BOARD_PREFLIGHT_NAMESPACE, &key).await
    else {
        return Ok(None);
    };
    if metadata.required_format < format::LEGACY_BOARD_FORMAT_VERSION {
        return Ok(None);
    }
    format::ensure_supported(metadata.required_format)?;

    match version {
        Some(version) => {
            load_cached_version_manifest(manifest_cache, meta_store, app_id, board_id, version)
                .await
        }
        None => Ok(
            load_etag_prerun_manifest(manifest_cache, meta_store, app_id, board_id, e_tag)
                .await?
                .map(|(manifest, _)| manifest),
        ),
    }
}

/// Board preflight retains source existence and negotiated format checks while
/// reusing the compact manifest across Lambda instances. Metadata is disposable;
/// every cache miss follows the normal board validation and hydration path.
pub async fn load_board_prerun_manifest(
    state: &AppState,
    app_id: &str,
    board_id: &str,
    version: Option<(u32, u32, u32)>,
) -> Result<Arc<PrerunManifest>, ApiError> {
    let meta_store = state.meta_bucket.as_generic();
    let registry_fingerprint = state.registry.fingerprint();
    let storage_scope = state.storage_identity.meta.cache_scope();
    if let Some(storage_scope) = storage_scope.as_deref()
        && let Some(manifest) = load_cached_board_prerun_manifest(
            &state.cache,
            &state.prerun_manifest_cache,
            meta_store.as_ref(),
            storage_scope,
            &registry_fingerprint,
            app_id,
            board_id,
            version,
        )
        .await?
    {
        return Ok(manifest);
    }

    let cached = state
        .master_board_shared(app_id, board_id, state, version)
        .await?;
    let manifest = match version {
        Some(version) => {
            match load_cached_version_manifest(
                &state.prerun_manifest_cache,
                meta_store.as_ref(),
                app_id,
                board_id,
                version,
            )
            .await?
            {
                Some(manifest) => manifest,
                None => {
                    let manifest = cached.prerun_manifest();
                    let storage_root = Path::from("apps").join(app_id.to_string());
                    let path = manifest_path(&storage_root, board_id, version);
                    persist_prerun_manifest_required(meta_store.as_ref(), &path, &manifest).await?;
                    state.prerun_manifest_cache.insert(
                        version_manifest_cache_key(app_id, board_id, version),
                        manifest.clone(),
                    );
                    manifest
                }
            }
        }
        None if cached.e_tag.trim().is_empty() => {
            draft_prerun_manifest_for_cached_board(state, app_id, board_id, &cached)
        }
        None => ensure_draft_prerun_manifest(state, app_id, board_id, &cached).await?,
    };

    // A writer may race the source HEAD. Use the revision actually loaded and
    // validated, so the newer Board cannot populate an older revision's key.
    if let Some(storage_scope) = storage_scope.as_deref()
        && let Some(key) = board_preflight_key(
            storage_scope,
            &registry_fingerprint,
            app_id,
            board_id,
            version,
            &cached.e_tag,
        )
    {
        best_effort::set(
            &state.cache,
            BOARD_PREFLIGHT_NAMESPACE,
            &key,
            &BoardPreflightMetadata {
                required_format: cached.board.required_format_version(),
            },
            BOARD_PREFLIGHT_TTL,
        )
        .await;
    }
    Ok(manifest)
}

/// A version's authority sits beside its immutable snapshot, outside lifecycle
/// cleanup, and is only removed with the board itself, so a process cache hit
/// touches no storage.
async fn load_cached_version_manifest(
    cache: &moka::sync::Cache<String, Arc<PrerunManifest>>,
    meta_store: &dyn ObjectStore,
    app_id: &str,
    board_id: &str,
    version: (u32, u32, u32),
) -> Result<Option<Arc<PrerunManifest>>, ApiError> {
    let storage_root = Path::from("apps").join(app_id.to_string());
    let cache_key = version_manifest_cache_key(app_id, board_id, version);
    let path = manifest_path(&storage_root, board_id, version);
    if let Some(hit) = cache.get(&cache_key) {
        if hit.page_events.is_empty() {
            return Ok(Some(hit));
        }
        cache.invalidate(&cache_key);
    }
    let legacy_path = legacy_manifest_path(&storage_root, board_id, version);
    let Some(PersistedVersionManifest::Current(manifest)) =
        read_version_manifest(meta_store, &path, &legacy_path).await
    else {
        return Ok(None);
    };
    let manifest = Arc::new(manifest);
    cache.insert(cache_key, manifest.clone());
    Ok(Some(manifest))
}

/// Resolve the prerun manifest of `(app, board, version|draft)`.
///
/// Versions are immutable, so their manifest is memoised in process and
/// persisted beside the compiled artifact; the board is only loaded when
/// neither exists. Drafts are persisted once per `.board` ETag, so a cold
/// Lambda reads the shared artifact and only a new ETag rebuilds it. The
/// process cache remains an optional warm-path optimization.
pub async fn load_prerun_manifest(
    state: &AppState,
    app_id: &str,
    board_id: &str,
    version: Option<(u32, u32, u32)>,
) -> Result<Arc<PrerunManifest>, ApiError> {
    let Some(version) = version else {
        return load_draft_prerun_manifest(state, app_id, board_id).await;
    };
    let storage_root = Path::from("apps").join(app_id.to_string());
    let meta_store = state.meta_bucket.as_generic();
    if let Some(manifest) = load_cached_version_manifest(
        &state.prerun_manifest_cache,
        meta_store.as_ref(),
        app_id,
        board_id,
        version,
    )
    .await?
    {
        return Ok(manifest);
    }
    // Legacy artifacts lack complete entry-node authority. Re-derive the
    // current format and retain legacy objects during rolling deployments.
    let cached = state
        .master_board_shared(app_id, board_id, state, Some(version))
        .await?;
    let manifest = cached.prerun_manifest();
    let path = manifest_path(&storage_root, board_id, version);
    persist_prerun_manifest_required(meta_store.as_ref(), &path, &manifest).await?;
    state.prerun_manifest_cache.insert(
        version_manifest_cache_key(app_id, board_id, version),
        manifest.clone(),
    );
    Ok(manifest)
}

/// The floating draft's authority for whatever ETag storage names right now.
async fn load_draft_prerun_manifest(
    state: &AppState,
    app_id: &str,
    board_id: &str,
) -> Result<Arc<PrerunManifest>, ApiError> {
    let meta_store = state.meta_bucket.as_generic();
    let storage_root = Path::from("apps").join(app_id.to_string());
    let proto_path = Board::proto_path(&storage_root, board_id, None);
    let head = meta_store
        .head(&proto_path)
        .instrument(tracing::info_span!(
            target: "flow_like::observability",
            "prerun.source.head"
        ))
        .await
        .map_err(|e| match e {
            StoreError::NotFound { .. } => {
                ApiError::not_found(format!("Board {board_id} not found"))
            }
            other => ApiError::from(other),
        })?;
    if let Some(e_tag) = head.e_tag.as_deref() {
        if let Some(hit) = trusted_draft_authority(state, app_id, board_id, e_tag) {
            return Ok(hit);
        }
        if let Some((hit, _)) = load_etag_prerun_manifest(
            &state.prerun_manifest_cache,
            meta_store.as_ref(),
            app_id,
            board_id,
            e_tag,
        )
        .await?
        {
            return Ok(hit);
        }
    }

    let cached = state
        .master_board_shared(app_id, board_id, state, None)
        .await?;
    // Keyed by the ETag of the board that produced the manifest. A write
    // racing the HEAD above therefore cannot file a newer manifest under
    // the older ETag.
    if cached.e_tag.trim().is_empty() {
        return Ok(draft_prerun_manifest_for_cached_board(
            state, app_id, board_id, &cached,
        ));
    }
    ensure_draft_prerun_manifest(state, app_id, board_id, &cached).await
}

#[allow(
    clippy::large_enum_variant,
    reason = "one per manifest read, never stored"
)]
enum PersistedVersionManifest {
    Current(PrerunManifest),
    Legacy,
}

/// Prefer the format-scoped authority. The legacy object is only a migration
/// signal: callers re-derive current authority from the immutable Board rather
/// than promoting fields that did not exist in the old format.
async fn read_version_manifest(
    meta_store: &dyn ObjectStore,
    current_path: &Path,
    legacy_path: &Path,
) -> Option<PersistedVersionManifest> {
    if let Some((manifest, _)) = read_persisted_manifest(meta_store, current_path).await {
        if manifest.page_events.is_empty() {
            return Some(PersistedVersionManifest::Current(manifest));
        }
        tracing::debug!(
            path = %current_path,
            "Board-only prerun authority contains Page bindings; re-deriving"
        );
    }
    read_persisted_manifest(meta_store, legacy_path)
        .await
        .map(|_| PersistedVersionManifest::Legacy)
}

/// `None` for a missing, unreadable, or stale-format manifest. Callers either
/// recompute from their selected Board or fail closed when only signed exact
/// authority is available.
async fn read_persisted_manifest(
    meta_store: &dyn ObjectStore,
    path: &Path,
) -> Option<(PrerunManifest, SystemTime)> {
    let result = match meta_store.get(path).await {
        Ok(result) => result,
        Err(StoreError::NotFound { .. }) => return None,
        Err(e) => {
            tracing::debug!(path = %path, error = %e, "Prerun manifest read failed");
            return None;
        }
    };
    let written = result.meta.last_modified.into();
    let bytes = match result.bytes().await {
        Ok(bytes) => bytes,
        Err(e) => {
            tracing::debug!(path = %path, error = %e, "Prerun manifest read failed");
            return None;
        }
    };
    match decode_manifest(&bytes) {
        Ok(manifest) => Some((manifest, written)),
        Err(e) => {
            tracing::debug!(path = %path, error = %e, "Prerun manifest rejected, recomputing");
            None
        }
    }
}

/// Best-effort write of a version's manifest beside its compiled artifact.
/// Failures only cost a board load on the next cold read.
pub async fn persist_prerun_manifest(
    meta_store: &dyn ObjectStore,
    path: &Path,
    manifest: &PrerunManifest,
) -> bool {
    let bytes = match encode_manifest(manifest) {
        Ok(bytes) => bytes,
        Err(e) => {
            tracing::warn!(path = %path, error = %e, "Prerun manifest encode failed");
            return false;
        }
    };
    match meta_store.put(path, PutPayload::from(bytes)).await {
        Ok(_) => {
            tracing::debug!(path = %path, "Prerun manifest persisted");
            true
        }
        Err(e) => {
            tracing::warn!(path = %path, error = %e, "Prerun manifest persist failed");
            false
        }
    }
}

async fn persist_prerun_manifest_required(
    meta_store: &dyn ObjectStore,
    path: &Path,
    manifest: &PrerunManifest,
) -> Result<(), ApiError> {
    let bytes = encode_manifest(manifest).map_err(|error| {
        ApiError::internal_error(flow_like_types::anyhow!(
            "Failed to encode exact prerun authority at {path}: {error}"
        ))
    })?;
    meta_store
        .put(path, PutPayload::from(bytes))
        .await
        .map_err(|error| {
            ApiError::internal_error(flow_like_types::anyhow!(
                "Failed to persist exact prerun authority at {path}: {error}"
            ))
        })?;
    tracing::debug!(path = %path, "Exact prerun authority persisted");
    Ok(())
}
