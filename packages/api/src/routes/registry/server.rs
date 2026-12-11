//! Server-side WASM Package Registry
//!
//! Stores WASM binaries in CDN/content bucket and metadata in PostgreSQL.
//! Custom nodes are public after admin approval.

use super::types::{
    MetaSummary, PackageAccessFilter, PackageSource, PackageStatus, PackageSummary, PackageVersion,
    PublishResponse, RegistryEntry, RegistryIndex, SearchFilters, SearchResults, SortField,
};
use super::widget_file::WidgetFiles;
use super::widget_policy::declared_widget_network;
use crate::deletion::{DeletionRoot, job};
use crate::entity::sea_orm_active_enums::{
    WasmCompilationStatus, WasmPackageCategory, WasmPackageVisibility,
};
use crate::entity::{
    meta, user, wasm_package, wasm_package_author, wasm_package_review, wasm_package_user,
    wasm_package_version,
};
use flow_like::a2ui::micro_widget::{PackageWidgetRef, PackageWidgetSource};
use flow_like::state::FlowLikeState;
use flow_like_storage::files::store::FlowLikeStore;
use flow_like_storage::object_store::ObjectStoreExt;
use flow_like_storage::object_store::PutPayload;
use flow_like_storage::object_store::path::Path;
use flow_like_types::create_id;
use flow_like_wasm_schema::manifest::{
    PackageManifest, PackageNodeEntry, PackagePermissions, PackageSkillEntry, PackageWidgetEntry,
};
use flow_like_wasm_schema::widget::WidgetContract;
use flow_like_wasm_schema::widget_bundle::WidgetBundleReader;
#[cfg(test)]
use flow_like_wasm_schema::widget_bundle::sha256_hex;
use flow_like_wasm_schema::widget_sources::{reason_contains_address, validate_wildcard_bases};
use sea_orm::sea_query::ExprTrait;
use sea_orm::{
    ActiveModelTrait, ActiveValue::Set, ColumnTrait, DatabaseConnection, EntityTrait,
    FromQueryResult, JoinType, PaginatorTrait, QueryFilter, QueryOrder, QuerySelect, QueryTrait,
    RelationTrait, TransactionTrait, sea_query::Expr,
};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use std::time::Duration;
use utoipa::ToSchema;

use flow_like_wasm_schema::runtime::{
    WASMTIME_MAJOR_VERSION, artifact_platform_key, current_artifact_platform, portable_target,
};

struct StagedArtifact {
    file: flow_like_storage::files::bounded::StagedObject,
    size: u64,
    prefix: [u8; 4],
    blake3: String,
    sha256: String,
}

async fn stage_artifact(
    data: flow_like_storage::object_store::GetResult,
) -> flow_like_types::Result<StagedArtifact> {
    let mut file = flow_like_storage::files::bounded::spool_object(data).await?;
    flow_like_types::tokio::task::spawn_blocking(move || {
        use sha2::Digest;
        use std::io::{Read, Seek};

        let mut blake3 = blake3::Hasher::new();
        let mut sha256 = sha2::Sha256::new();
        let mut prefix = [0; 4];
        let mut size = 0_u64;
        let mut buffer = [0; 64 * 1024];
        loop {
            let count = file.read(&mut buffer)?;
            if count == 0 {
                break;
            }
            if size < 4 {
                let start = size as usize;
                let length = count.min(4 - start);
                prefix[start..start + length].copy_from_slice(&buffer[..length]);
            }
            blake3.update(&buffer[..count]);
            sha256.update(&buffer[..count]);
            size += count as u64;
        }
        file.rewind()?;
        Ok(StagedArtifact {
            file,
            size,
            prefix,
            blake3: blake3.finalize().to_hex().to_string(),
            sha256: hex::encode(sha256.finalize()),
        })
    })
    .await?
}

async fn upload_artifact_file(
    store: &FlowLikeStore,
    path: &Path,
    file: flow_like_storage::files::bounded::StagedObject,
) -> flow_like_types::Result<()> {
    use flow_like_storage::files::bounded::StagedObject;
    use flow_like_types::tokio::io::AsyncWriteExt;
    use std::io::{Read, Seek};

    let mut file = match file {
        StagedObject::Memory(bytes) => {
            // Memory fallback already owns the whole body. Preserve that allocation
            // through single PUT, including when bundle readers share its bytes.
            store
                .as_generic()
                .put(path, PutPayload::from(bytes.into_inner()))
                .await?;
            return Ok(());
        }
        StagedObject::File(file) => file,
    };
    file.rewind()?;
    let mut input = flow_like_types::tokio::fs::File::from_std(file.try_clone()?);
    let mut writer =
        flow_like_storage::object_store::buffered::BufWriter::new(store.as_generic(), path.clone())
            .with_max_concurrency(2);
    let result = async {
        flow_like_types::tokio::io::copy(&mut input, &mut writer).await?;
        writer.shutdown().await
    }
    .await;
    if result.is_ok() {
        return Ok(());
    }
    let _ = writer.abort().await;
    drop(input);
    // Some custom stores and existing IAM policies only support single PUT.
    // Replay the staged source without downloading it again.
    let bytes = flow_like_types::tokio::task::spawn_blocking(move || -> std::io::Result<_> {
        file.rewind()?;
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)?;
        Ok(bytes)
    })
    .await??;
    store
        .as_generic()
        .put(path, PutPayload::from(bytes))
        .await?;
    Ok(())
}

/// CDN path prefix for WASM packages
const WASM_PACKAGES_PATH: &str = "wasm";
pub const WASM_COMPILED_PATH: &str = "wasm-compiled";
/// CDN path prefix for stored widget bundles (`.flwb`)
pub const WIDGET_BUNDLES_PATH: &str = "widget-bundles";
/// CDN path prefix for unpacked widget bundle entries
pub const WIDGET_ASSETS_PATH: &str = "widget-assets";

const CHECKSUM_CACHE_NAMESPACE: &str = "compiled-wasm-checksums-v1";

async fn compiled_checksum(
    store: &dyn flow_like_storage::object_store::ObjectStore,
    path: &Path,
    cache: &crate::cache::CacheBackendHandle,
    identity: Option<(&str, &str)>,
) -> flow_like_types::Result<String> {
    // Only new, generation-scoped artifacts are reusable. Legacy paths can be
    // overwritten by an older compiler and keep their authoritative GET.
    let key = identity.map(|(generation, scope)| {
        blake3::hash(
            serde_json::json!([scope, generation, path.as_ref()])
                .to_string()
                .as_bytes(),
        )
        .to_hex()
        .to_string()
    });
    if let Some(key) = &key
        && let Some(checksum) =
            crate::cache::best_effort::get::<String>(cache, CHECKSUM_CACHE_NAMESPACE, key).await
        && valid_compiled_checksum(&checksum)
    {
        return Ok(checksum);
    }
    let bytes = store.get(path).await?.bytes().await?;
    let checksum = std::str::from_utf8(&bytes)?.trim().to_owned();
    if !valid_compiled_checksum(&checksum) {
        return Err(flow_like_types::anyhow!(
            "invalid compiled WASM blake3 checksum"
        ));
    }
    if let Some(key) = &key {
        crate::cache::best_effort::set(
            cache,
            CHECKSUM_CACHE_NAMESPACE,
            key,
            &checksum,
            Duration::from_secs(7 * 24 * 60 * 60),
        )
        .await;
    }
    Ok(checksum)
}

fn valid_compiled_checksum(checksum: &str) -> bool {
    checksum.len() == 64 && checksum.bytes().all(|byte| byte.is_ascii_hexdigit())
}

#[cfg(test)]
mod checksum_cache_tests {
    use super::*;
    use flow_like_storage::object_store::memory::InMemory;

    #[flow_like_types::tokio::test]
    async fn generations_share_checksums_and_isolate_recompiles_and_stores() {
        let store = InMemory::new();
        let cache = crate::cache::CacheBackendHandle::memory_for_test();
        let first = Path::from("wasm-compiled/p/1/generations/first/linux.cwasm.b3");
        let second = Path::from("wasm-compiled/p/1/generations/second/linux.cwasm.b3");
        store
            .put(&first, "a".repeat(64).into_bytes().into())
            .await
            .unwrap();
        store
            .put(&second, "b".repeat(64).into_bytes().into())
            .await
            .unwrap();
        assert_eq!(
            compiled_checksum(&store, &first, &cache, Some(("first", "store-a")))
                .await
                .unwrap(),
            "a".repeat(64)
        );
        store.delete(&first).await.unwrap();
        // The cached checksum needs no second object read for this generation.
        assert_eq!(
            compiled_checksum(&store, &first, &cache, Some(("first", "store-a")))
                .await
                .unwrap(),
            "a".repeat(64)
        );
        assert!(
            compiled_checksum(&store, &first, &cache, Some(("first", "store-b")))
                .await
                .is_err()
        );
        assert_eq!(
            compiled_checksum(&store, &second, &cache, Some(("second", "store-a")))
                .await
                .unwrap(),
            "b".repeat(64)
        );
    }

    #[flow_like_types::tokio::test]
    async fn legacy_paths_remain_fresh_and_invalid_checksums_are_not_cached() {
        let store = InMemory::new();
        let cache = crate::cache::CacheBackendHandle::memory_for_test();
        let path = Path::from("legacy.cwasm.b3");
        store
            .put(&path, "a".repeat(64).into_bytes().into())
            .await
            .unwrap();
        assert_eq!(
            compiled_checksum(&store, &path, &cache, None)
                .await
                .unwrap(),
            "a".repeat(64)
        );
        store
            .put(&path, "b".repeat(64).into_bytes().into())
            .await
            .unwrap();
        assert_eq!(
            compiled_checksum(&store, &path, &cache, None)
                .await
                .unwrap(),
            "b".repeat(64)
        );
        store.put(&path, b"invalid".to_vec().into()).await.unwrap();
        assert!(
            compiled_checksum(&store, &path, &cache, Some(("generation", "scope")))
                .await
                .is_err()
        );
        store
            .put(&path, "c".repeat(64).into_bytes().into())
            .await
            .unwrap();
        assert_eq!(
            compiled_checksum(&store, &path, &cache, Some(("generation", "scope")))
                .await
                .unwrap(),
            "c".repeat(64)
        );
    }
}

/// Whether a (server-built) manifest ships a WASM node artifact.
/// Widgets-only packages declare widgets but carry no (or an empty) wasm path/hash.
pub fn manifest_has_wasm(manifest: &PackageManifest) -> bool {
    manifest.widgets.is_empty()
        || manifest.wasm_hash.as_deref().is_some_and(|h| !h.is_empty())
        || manifest.wasm_path.as_deref().is_some_and(|p| !p.is_empty())
}

/// Validate an uploaded widget bundle against the package manifest:
/// - whole-file sha256 must equal the manifest `widget_bundle_hash`
/// - the bundle itself must pass `WidgetBundleReader::validate`
/// - the bundle must be built for this package id / version
/// - the widget id sets of manifest and bundle must match exactly
/// - every manifest `widgets[*].contract` must match the bundle's
///   `contract.json` byte-for-byte (compared via canonical serde_json
///   serialization of both parsed `WidgetContract`s)
///
/// Returns `(widget_bundle_hash, widget_bundle_size)` on success.
#[cfg(test)]
pub fn validate_manifest_widget_bundle(
    manifest: &PackageManifest,
    bundle_bytes: &[u8],
) -> flow_like_types::Result<(String, i64)> {
    validate_manifest_widget_reader(
        manifest,
        WidgetBundleReader::new(std::io::Cursor::new(bundle_bytes))?,
        sha256_hex(bundle_bytes),
        bundle_bytes.len() as i64,
    )
}

fn validate_manifest_widget_reader<R: std::io::Read + std::io::Seek>(
    manifest: &PackageManifest,
    mut reader: WidgetBundleReader<R>,
    actual_hash: String,
    bundle_size: i64,
) -> flow_like_types::Result<(String, i64)> {
    if manifest.widgets.is_empty() {
        return Err(flow_like_types::anyhow!(
            "Manifest for '{}' declares no widgets but a widget bundle was provided",
            manifest.id
        ));
    }

    let declared_hash = manifest
        .widget_bundle_hash
        .as_deref()
        .filter(|h| !h.is_empty())
        .ok_or_else(|| {
            flow_like_types::anyhow!(
                "Manifest for '{}' declares widgets but no widget_bundle_hash",
                manifest.id
            )
        })?;
    if declared_hash != actual_hash {
        return Err(flow_like_types::anyhow!(
            "Widget bundle hash mismatch: manifest declares {}, uploaded bundle is {}",
            declared_hash,
            actual_hash
        ));
    }

    reader.validate().map_err(|errors| {
        flow_like_types::anyhow!("Invalid widget bundle: {}", errors.join("; "))
    })?;

    let bundle_manifest = reader.manifest().clone();
    if bundle_manifest.package_id != manifest.id {
        return Err(flow_like_types::anyhow!(
            "Widget bundle was built for package '{}', expected '{}'",
            bundle_manifest.package_id,
            manifest.id
        ));
    }
    if bundle_manifest.package_version != manifest.version {
        return Err(flow_like_types::anyhow!(
            "Widget bundle was built for version '{}', expected '{}'",
            bundle_manifest.package_version,
            manifest.version
        ));
    }

    let manifest_ids: std::collections::BTreeSet<&str> =
        manifest.widgets.iter().map(|w| w.id.as_str()).collect();
    let bundle_ids: std::collections::BTreeSet<&str> = bundle_manifest
        .widgets
        .iter()
        .map(|w| w.id.as_str())
        .collect();
    if manifest_ids != bundle_ids {
        return Err(flow_like_types::anyhow!(
            "Widget set mismatch between manifest [{}] and bundle [{}]",
            manifest_ids.into_iter().collect::<Vec<_>>().join(", "),
            bundle_ids.into_iter().collect::<Vec<_>>().join(", ")
        ));
    }

    for entry in &manifest.widgets {
        let bundle_contract = reader.contract(&entry.id)?;
        let manifest_json = serde_json::to_string(&entry.contract)?;
        let bundle_json = serde_json::to_string(&bundle_contract)?;
        if manifest_json != bundle_json {
            return Err(flow_like_types::anyhow!(
                "Contract mismatch for widget '{}': manifest and bundle contract.json differ",
                entry.id
            ));
        }
    }

    let problems: Vec<String> = manifest
        .widgets
        .iter()
        .flat_map(|entry| widget_network_publish_problems(&entry.contract))
        .collect();
    if !problems.is_empty() {
        return Err(flow_like_types::anyhow!(
            "Widget network declarations rejected: {}",
            problems.join("; ")
        ));
    }

    Ok((actual_hash, bundle_size))
}

/// Stored widget rows with the declared-only `network` block recomputed, so the
/// store and admin review read the hub's classification rather than any value a
/// manifest carried. Rows that no longer parse are returned unchanged.
fn widgets_with_network(widgets: serde_json::Value) -> serde_json::Value {
    let Ok(mut entries) = serde_json::from_value::<Vec<PackageWidgetEntry>>(widgets.clone()) else {
        return widgets;
    };
    for entry in &mut entries {
        entry.network = declared_widget_network(&entry.contract);
    }
    serde_json::to_value(entries).unwrap_or(widgets)
}

/// Hub-authoritative checks that need the public suffix list (§14.2.4 rule 8,
/// §14.3.1): declared wildcard bases and addresses inside purpose reasons.
pub fn widget_network_publish_problems(contract: &WidgetContract) -> Vec<String> {
    let declared = contract.declared_csp();
    let mut problems: Vec<String> =
        validate_wildcard_bases(declared.entries().map(|(_, source)| source))
            .err()
            .unwrap_or_default()
            .into_iter()
            .map(|error| format!("Widget '{}': {error}", contract.id))
            .collect();
    for (index, purpose) in contract.csp.iter().flatten().enumerate() {
        if reason_contains_address(&purpose.reason) {
            problems.push(format!(
                "Widget '{}': csp purpose {index}: reason must not contain a web address or domain name (reason-contains-address)",
                contract.id
            ));
        }
    }
    problems
}

/// Widgets as stored on version rows: `network` is derived by the hub on
/// read and never taken from the publisher's manifest.
/// The skills stored with a version: `None` when it ships none, so existing rows stay as they are.
fn stored_skills_json(
    skills: &[PackageSkillEntry],
) -> Result<Option<serde_json::Value>, serde_json::Error> {
    if skills.is_empty() {
        return Ok(None);
    }
    serde_json::to_value(skills).map(Some)
}

fn stored_widgets_json(
    widgets: &[PackageWidgetEntry],
) -> flow_like_types::Result<serde_json::Value> {
    let widgets: Vec<PackageWidgetEntry> = widgets
        .iter()
        .cloned()
        .map(|widget| PackageWidgetEntry {
            network: None,
            ..widget
        })
        .collect();
    Ok(serde_json::to_value(widgets)?)
}

/// Unpack a widget bundle into the bucket under
/// `widget-assets/{package_id}/{version}/…` (bundle-internal layout) so the
/// web app can load widget documents straight from CDN objects.
///
/// Entries are verified by `WidgetBundleReader::unpack` before upload.
/// Returns the number of uploaded objects.
#[cfg(test)]
pub async fn unpack_widget_bundle_to_assets(
    store: &FlowLikeStore,
    package_id: &str,
    version: &str,
    bundle_bytes: Vec<u8>,
) -> flow_like_types::Result<usize> {
    unpack_widget_bundle_reader(
        store,
        package_id,
        version,
        WidgetBundleReader::from_bytes(bundle_bytes)?,
    )
    .await
}

async fn unpack_widget_bundle_reader<R: std::io::Read + std::io::Seek + Send + 'static>(
    store: &FlowLikeStore,
    package_id: &str,
    version: &str,
    mut reader: WidgetBundleReader<R>,
) -> flow_like_types::Result<usize> {
    fn collect_files(
        root: &std::path::Path,
        dir: &std::path::Path,
        out: &mut Vec<(String, std::path::PathBuf)>,
    ) -> flow_like_types::Result<()> {
        for entry in std::fs::read_dir(dir)? {
            let entry = entry?;
            let path = entry.path();
            if path.is_dir() {
                collect_files(root, &path, out)?;
            } else {
                let rel = path
                    .strip_prefix(root)
                    .map_err(|e| flow_like_types::anyhow!("Path outside unpack root: {}", e))?
                    .components()
                    .map(|c| c.as_os_str().to_string_lossy().into_owned())
                    .collect::<Vec<_>>()
                    .join("/");
                out.push((rel, path));
            }
        }
        Ok(())
    }

    let (_staging, entries) =
        flow_like_types::tokio::task::spawn_blocking(move || -> flow_like_types::Result<_> {
            let staging = tempfile::tempdir()?;
            let dest = staging.path().join("bundle");
            reader.unpack(&dest)?;
            let mut out = Vec::new();
            collect_files(&dest, &dest, &mut out)?;
            Ok((staging, out))
        })
        .await??;

    let base = Path::from(WIDGET_ASSETS_PATH)
        .join(package_id)
        .join(version);
    let mut uploaded = 0usize;
    for (rel, file_path) in entries {
        let mut object_path = base.clone();
        for segment in rel.split('/') {
            object_path = object_path.join(segment);
        }
        let file = std::fs::File::open(file_path)?;
        upload_artifact_file(store, &object_path, file.into()).await?;
        uploaded += 1;
    }
    Ok(uploaded)
}

pub fn with_current_wasmtime_version(existing: Option<Vec<String>>) -> Vec<String> {
    let mut versions = existing.unwrap_or_default();
    let current = WASMTIME_MAJOR_VERSION.to_string();
    if !versions.iter().any(|version| version == &current) {
        versions.push(current);
    }
    versions
}

/// Build a platform key from OS and architecture strings.
fn platform_key_for(os: &str, arch: &str) -> String {
    artifact_platform_key(os, arch)
}

/// Normalize legacy client platform keys to the executable platform we can
/// safely serve. iOS native arm64 `.cwasm` artifacts are not safe to execute
/// in App Store/TestFlight builds; Pulley is the iOS execution target.
pub fn normalize_target_platform_key(target_platform: &str) -> String {
    if let Some(version) = target_platform.strip_prefix("ios-aarch64-wt") {
        return format!("ios-pulley64-wt{}", version);
    }
    target_platform.to_string()
}

/// Platform key for the current host process.
pub fn host_platform_key() -> String {
    platform_key_for(std::env::consts::OS, std::env::consts::ARCH)
}

/// Select a portable baseline even when the API and compiler share a host architecture.
fn target_triple_for(os: &str, arch: &str) -> Option<&'static str> {
    portable_target(os, arch)
}

/// Lightweight target specification used by the API to enumerate compilation
/// targets. Does not include presigned URLs — those are generated by the
/// dispatcher when building a `CompilationJob`.
#[derive(Clone, Debug)]
pub struct TargetSpec {
    pub platform_key: String,
    pub cross_triple: Option<String>,
}

/// The artifact platform key the executor expects.
///
/// Read the OS/architecture from `EXECUTOR_PLATFORM` (e.g. `linux-aarch64`)
/// and derive the artifact version from this API build. Explicit artifact keys
/// remain supported. Falls back to the host platform key when unset.
pub fn executor_target_platform() -> String {
    current_artifact_platform(
        &std::env::var("EXECUTOR_PLATFORM").unwrap_or_else(|_| host_platform_key()),
    )
}

/// Every platform the system knows how to compile for.
///
/// Used by the dispatcher to generate presigned upload URLs for **all**
/// potential targets so the external worker can compile whichever subset
/// it supports without the API needing to know the worker's configuration.
const ALL_KNOWN_PLATFORMS: &[(&str, &str)] = &[
    ("linux", "x86_64"),
    ("linux", "aarch64"),
    ("macos", "x86_64"),
    ("macos", "aarch64"),
    ("windows", "x86_64"),
    ("windows", "aarch64"),
    ("ios", "pulley64"),
    ("android", "aarch64"),
    ("android", "x86_64"),
];

pub fn all_known_targets() -> Vec<TargetSpec> {
    ALL_KNOWN_PLATFORMS
        .iter()
        .map(|(os, arch)| TargetSpec {
            platform_key: platform_key_for(os, arch),
            cross_triple: target_triple_for(os, arch).map(String::from),
        })
        .collect()
}

/// Author information for display
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AuthorInfo {
    pub user_id: String,
    pub username: Option<String>,
    pub name: Option<String>,
    pub avatar: Option<String>,
    pub role: Option<String>,
}

impl AuthorInfo {
    /// An author as other people may see them: `username` is the handle the
    /// directory shows, never the login name, and neither field is an address.
    fn public(
        user_id: String,
        preferred_username: Option<&str>,
        name: Option<&str>,
        avatar: Option<String>,
        role: Option<String>,
    ) -> Self {
        use crate::routes::user::identity::{public_display_name, public_handle};
        Self {
            user_id,
            username: preferred_username.and_then(public_handle),
            name: public_display_name(name, None, None),
            avatar,
            role,
        }
    }
}

fn default_listed() -> bool {
    true
}

/// Condition matching packages that are listed in Explore and public registry search.
/// NULL or true means listed; false means unlisted.
pub(crate) fn listed_package_condition() -> sea_orm::Condition {
    sea_orm::Condition::any()
        .add(wasm_package::Column::Listed.is_null())
        .add(wasm_package::Column::Listed.eq(true))
}

/// Extended package summary with additional metadata for UI
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct PackageDetails {
    pub id: String,
    pub name: String,
    pub description: String,
    pub version: String,
    pub authors: Vec<AuthorInfo>,
    pub license: Option<String>,
    pub homepage: Option<String>,
    pub repository: Option<String>,
    pub keywords: Vec<String>,
    pub status: String,
    pub verified: bool,
    #[serde(default = "default_listed")]
    pub listed: bool,
    pub download_count: u64,
    pub wasm_size: u64,
    pub nodes: serde_json::Value,
    #[serde(default)]
    pub widgets: serde_json::Value,
    /// The skills this version ships (`PackageSkillEntry[]`, instructions included) for review.
    #[serde(default)]
    pub skills: serde_json::Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub widget_bundle_hash: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub widget_bundle_size: Option<u64>,
    pub permissions: serde_json::Value,
    pub price: i64,
    pub visibility: String,
    pub primary_category: Option<String>,
    pub secondary_category: Option<String>,
    pub created_at: chrono::DateTime<chrono::Utc>,
    pub updated_at: chrono::DateTime<chrono::Utc>,
    pub published_at: Option<chrono::DateTime<chrono::Utc>>,
}

/// Package review entry
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct PackageReview {
    pub id: String,
    pub package_id: String,
    pub reviewer_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reviewer: Option<AuthorInfo>,
    pub action: String,
    pub comment: Option<String>,
    pub security_score: Option<i32>,
    pub code_quality_score: Option<i32>,
    pub documentation_score: Option<i32>,
    pub created_at: chrono::DateTime<chrono::Utc>,
}

/// Request to submit a review
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ReviewRequest {
    pub action: String, // "approve", "reject", "request_changes", "comment", "flag"
    pub comment: Option<String>,
    pub internal_note: Option<String>,
    pub security_score: Option<i32>,
    pub code_quality_score: Option<i32>,
    pub documentation_score: Option<i32>,
}

/// Statistics for the registry
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct RegistryStats {
    pub total_packages: i64,
    pub total_versions: i64,
    pub total_downloads: i64,
    pub pending_review: i64,
    pub active_packages: i64,
    pub rejected_packages: i64,
    pub verified_packages: i64,
}

fn status_to_string(status: &crate::entity::sea_orm_active_enums::WasmPackageStatus) -> String {
    use crate::entity::sea_orm_active_enums::WasmPackageStatus;
    match status {
        WasmPackageStatus::PendingReview => "pending_review".to_string(),
        WasmPackageStatus::Active => "active".to_string(),
        WasmPackageStatus::Rejected => "rejected".to_string(),
        WasmPackageStatus::Deprecated => "deprecated".to_string(),
        WasmPackageStatus::Disabled => "disabled".to_string(),
    }
}

fn visibility_to_string(v: &WasmPackageVisibility) -> String {
    match v {
        WasmPackageVisibility::Public => "public".to_string(),
        WasmPackageVisibility::Private => "private".to_string(),
        WasmPackageVisibility::PublicRequestAccess => "public_request_access".to_string(),
    }
}

fn status_to_enum(status: &str) -> crate::entity::sea_orm_active_enums::WasmPackageStatus {
    use crate::entity::sea_orm_active_enums::WasmPackageStatus;
    match status {
        "pending_review" => WasmPackageStatus::PendingReview,
        "active" => WasmPackageStatus::Active,
        "rejected" => WasmPackageStatus::Rejected,
        "deprecated" => WasmPackageStatus::Deprecated,
        "disabled" => WasmPackageStatus::Disabled,
        _ => WasmPackageStatus::PendingReview,
    }
}

fn status_to_package_status(
    status: &crate::entity::sea_orm_active_enums::WasmPackageStatus,
) -> PackageStatus {
    use crate::entity::sea_orm_active_enums::WasmPackageStatus;
    match status {
        WasmPackageStatus::Active => PackageStatus::Active,
        WasmPackageStatus::Deprecated => PackageStatus::Deprecated,
        WasmPackageStatus::PendingReview => PackageStatus::PendingReview,
        WasmPackageStatus::Rejected => PackageStatus::Rejected,
        WasmPackageStatus::Disabled => PackageStatus::Disabled,
    }
}

/// The scalar columns of a version row: what a version list needs, without the
/// `nodes` / `widgets` JSON blobs.
#[derive(Debug, FromQueryResult)]
struct VersionRow {
    version: String,
    wasm_path: String,
    wasm_hash: String,
    wasm_size: i64,
    status: crate::entity::sea_orm_active_enums::WasmPackageStatus,
    published_at: sea_orm::prelude::DateTimeWithTimeZone,
    min_flow_like_version: Option<String>,
    release_notes: Option<String>,
    yanked: bool,
    widget_bundle_hash: Option<String>,
    widget_bundle_size: Option<i64>,
    skills: Option<serde_json::Value>,
}

fn package_version_from_row(v: VersionRow) -> PackageVersion {
    PackageVersion {
        version: v.version,
        wasm_path: v.wasm_path,
        wasm_hash: v.wasm_hash,
        wasm_size: v.wasm_size as u64,
        status: status_to_package_status(&v.status),
        download_url: None,
        published_at: v.published_at.to_utc(),
        min_flow_like_version: v.min_flow_like_version,
        release_notes: v.release_notes,
        yanked: v.yanked,
        widget_bundle_hash: v.widget_bundle_hash.filter(|h| !h.is_empty()),
        widget_bundle_size: v.widget_bundle_size.map(|s| s as u64),
    }
}

fn db_cat_to_string(cat: &WasmPackageCategory) -> String {
    serde_json::to_value(cat)
        .ok()
        .and_then(|v| v.as_str().map(String::from))
        .unwrap_or_else(|| "OTHER".to_string())
}

fn db_cat_to_manifest(
    cat: &WasmPackageCategory,
) -> flow_like_wasm_schema::manifest::WasmPackageCategory {
    let json = serde_json::to_value(cat).unwrap_or(serde_json::Value::String("OTHER".into()));
    serde_json::from_value(json)
        .unwrap_or(flow_like_wasm_schema::manifest::WasmPackageCategory::Other)
}

fn manifest_cat_to_db(
    cat: &flow_like_wasm_schema::manifest::WasmPackageCategory,
) -> WasmPackageCategory {
    let json = serde_json::to_value(cat).unwrap_or(serde_json::Value::String("OTHER".into()));
    serde_json::from_value(json).unwrap_or(WasmPackageCategory::Other)
}

/// Server-side registry for managing WASM packages
/// Uses PostgreSQL for metadata and CDN for WASM binaries
pub struct ServerRegistry {
    db: DatabaseConnection,
    content_bucket: Arc<FlowLikeStore>,
    meta_bucket: Arc<FlowLikeStore>,
    compilation_dispatcher: Option<Arc<crate::compilation::CompilationDispatcher>>,
}

impl ServerRegistry {
    pub fn new(
        db: DatabaseConnection,
        content_bucket: Arc<FlowLikeStore>,
        meta_bucket: Arc<FlowLikeStore>,
    ) -> Self {
        Self {
            db,
            content_bucket,
            meta_bucket,
            compilation_dispatcher: None,
        }
    }

    pub fn with_compilation_dispatcher(
        mut self,
        dispatcher: Arc<crate::compilation::CompilationDispatcher>,
    ) -> Self {
        self.compilation_dispatcher = Some(dispatcher);
        self
    }

    pub fn compilation_backend(&self) -> Option<&crate::compilation::CompilationBackend> {
        self.compilation_dispatcher
            .as_ref()
            .and_then(|dispatcher| dispatcher.backend())
    }

    /// Get storage path for a WASM package version
    fn wasm_path(package_id: &str, version: &str) -> Path {
        Path::from(WASM_PACKAGES_PATH)
            .join(package_id)
            .join(version)
            .join("node.wasm")
    }

    /// Get storage path for a widget bundle version
    fn widget_bundle_path(package_id: &str, version: &str) -> Path {
        Path::from(WIDGET_BUNDLES_PATH)
            .join(package_id)
            .join(format!("{}.flwb", version))
    }

    async fn resolve_wasm_path(
        &self,
        package_id: &str,
        version: &str,
    ) -> flow_like_types::Result<Path> {
        if let Some(version_record) = wasm_package_version::Entity::find()
            .filter(wasm_package_version::Column::PackageId.eq(package_id))
            .filter(wasm_package_version::Column::Version.eq(version))
            .one(&self.db)
            .await?
        {
            return Ok(flow_like_storage::normalize_object_path(
                &version_record.wasm_path,
            ));
        }

        if let Some(package_record) = wasm_package::Entity::find_by_id(package_id)
            .filter(wasm_package::Column::Version.eq(version))
            .one(&self.db)
            .await?
        {
            return Ok(flow_like_storage::normalize_object_path(
                &package_record.wasm_path,
            ));
        }

        Ok(Self::wasm_path(package_id, version))
    }

    /// Fetch meta models for a batch of packages, filtered by language + English fallback.
    async fn fetch_meta_map(
        &self,
        packages: &[wasm_package::Model],
        language: &str,
    ) -> flow_like_types::Result<std::collections::HashMap<String, Vec<meta::Model>>> {
        if packages.is_empty() {
            return Ok(std::collections::HashMap::new());
        }
        let pkg_ids: Vec<String> = packages.iter().map(|p| p.id.clone()).collect();
        let metas = meta::Entity::find()
            .filter(meta::Column::WasmPackageId.is_in(pkg_ids))
            .filter(
                meta::Column::Lang
                    .eq(language)
                    .or(meta::Column::Lang.eq("en")),
            )
            .all(&self.db)
            .await?;
        Ok(metas
            .into_iter()
            .fold(std::collections::HashMap::new(), |mut acc, m| {
                if let Some(ref pkg_id) = m.wasm_package_id {
                    acc.entry(pkg_id.clone()).or_default().push(m);
                }
                acc
            }))
    }

    pub async fn get_upload_url(&self, tmp_path: &str) -> flow_like_types::Result<String> {
        let path = Path::from(tmp_path);
        let url = self
            .content_bucket
            .sign("PUT", &path, Duration::from_secs(3600))
            .await?;
        Ok(url.to_string())
    }

    // Node extraction and AOT compilation deliberately do not live here. Both
    // load an uploaded module into a wasmtime engine, and the API process holds
    // the platform's database, mail, scheduler and bucket credentials. Every
    // deployment routes that work to a compiler worker, which reports results
    // back through `crate::compilation::callback`.

    pub async fn recompile_version(
        &self,
        sub: String,
        package_id: &str,
        version: &str,
    ) -> flow_like_types::Result<()> {
        tracing::info!(
            backend = ?self.compilation_dispatcher.as_ref().and_then(|d| d.backend()),
            pkg = %package_id,
            ver = %version,
            "Recompilation dispatch"
        );

        let wasm_path = Self::wasm_path(package_id, version).to_string();

        let version_record = wasm_package_version::Entity::find()
            .filter(wasm_package_version::Column::PackageId.eq(package_id))
            .filter(wasm_package_version::Column::Version.eq(version))
            .one(&self.db)
            .await?
            .ok_or_else(|| flow_like_types::anyhow!("Version not found"))?;

        let dispatcher = self
            .compilation_dispatcher
            .clone()
            .ok_or_else(|| flow_like_types::anyhow!("Compilation dispatcher not configured"))?;
        let params = crate::compilation::DispatchParams {
            package_id: package_id.to_string(),
            version: version.to_string(),
            wasm_path,
            wasm_hash: version_record.wasm_hash,
        };
        let resp = dispatcher
            .dispatch(sub, params)
            .await
            .map_err(|e| flow_like_types::anyhow!("Dispatch failed: {e}"))?;
        tracing::info!(
            pkg = %package_id,
            ver = %version,
            job_id = %resp.job_id,
            backend = %resp.backend,
            "Recompilation job dispatched"
        );

        Ok(())
    }

    /// Get a signed URL or CDN URL for downloading a WASM file
    async fn get_download_url(
        &self,
        entry: &RegistryEntry,
        version: &str,
    ) -> flow_like_types::Result<String> {
        if let Some(listed) = entry.get_version(version) {
            return self.sign_wasm_path(&listed.wasm_path).await;
        }

        let path = self.resolve_wasm_path(&entry.id, version).await?;

        // Otherwise generate a signed URL (valid for 1 hour)
        let url = self
            .content_bucket
            .sign("GET", &path, Duration::from_secs(3600))
            .await?;
        Ok(url.to_string())
    }

    /// Presigned GET URL for a `wasmPath` the caller already loaded. It runs
    /// no package or version status check; [`Self::get_wasm_url`] is the
    /// checked entry point.
    pub async fn sign_wasm_path(&self, wasm_path: &str) -> flow_like_types::Result<String> {
        let path = flow_like_storage::normalize_object_path(wasm_path);
        let url = self
            .content_bucket
            .sign("GET", &path, Duration::from_secs(3600))
            .await?;
        Ok(url.to_string())
    }

    /// Generate a presigned GET URL for a compiled `.cwasm` artifact and resolve
    /// its blake3 checksum. Published generations can reuse a cached checksum.
    ///
    /// Returns `(cwasm_url, cwasm_checksum)`.
    ///
    /// `target_platform` is the platform key the executor expects
    /// (e.g. `linux-x86_64-wt40`).  Pass [`executor_target_platform()`] when the
    /// caller doesn't have a more specific value.
    pub async fn sign_cwasm_url(
        &self,
        package_id: &str,
        version: &str,
        target_platform: &str,
        generation: Option<&str>,
        cache: &crate::cache::CacheBackendHandle,
        storage_scope: Option<&str>,
    ) -> flow_like_types::Result<(String, String)> {
        let target_platform = normalize_target_platform_key(target_platform);
        let (cwasm_path, checksum_path) = crate::compilation::dispatch::compiled_artifact_paths(
            package_id,
            version,
            &target_platform,
            generation,
        );

        let cwasm_url = self
            .meta_bucket
            .sign("GET", &cwasm_path, Duration::from_secs(3600))
            .await?;

        let cwasm_checksum = compiled_checksum(
            self.meta_bucket.as_generic().as_ref(),
            &checksum_path,
            cache,
            generation.zip(storage_scope),
        )
        .await?;

        Ok((cwasm_url.to_string(), cwasm_checksum))
    }

    /// Presigned GET URL for a stored widget bundle, when the version ships one.
    /// `known_has_bundle` skips the version lookup for a caller that already
    /// resolved the version row.
    pub async fn sign_widget_bundle_url(
        &self,
        package_id: &str,
        version: &str,
        known_has_bundle: Option<bool>,
    ) -> flow_like_types::Result<Option<String>> {
        let has_bundle = match known_has_bundle {
            Some(known) => known,
            None => wasm_package_version::Entity::find()
                .select_only()
                .column(wasm_package_version::Column::WidgetBundleHash)
                .filter(wasm_package_version::Column::PackageId.eq(package_id))
                .filter(wasm_package_version::Column::Version.eq(version))
                .into_tuple::<Option<String>>()
                .one(&self.db)
                .await?
                .flatten()
                .is_some_and(|h| !h.is_empty()),
        };
        if !has_bundle {
            return Ok(None);
        }

        let path = Self::widget_bundle_path(package_id, version);
        let url = self
            .content_bucket
            .sign("GET", &path, Duration::from_secs(3600))
            .await?;
        Ok(Some(url.to_string()))
    }

    /// The stored widget files of a package version: the objects the publish
    /// unpacked and the `.flwb` they came from, whose bytes hash to `bundle_hash`.
    pub fn widget_files(&self, package_id: &str, version: &str, bundle_hash: &str) -> WidgetFiles {
        WidgetFiles::new(
            self.content_bucket.as_generic(),
            Path::from(WIDGET_ASSETS_PATH)
                .join(package_id)
                .join(version),
            Self::widget_bundle_path(package_id, version),
            bundle_hash,
        )
    }

    /// Get the registry index (list of all publicly accessible packages)
    pub async fn get_index(&self) -> flow_like_types::Result<RegistryIndex> {
        use crate::entity::sea_orm_active_enums::WasmPackageStatus;
        use sea_orm::Condition;

        let packages = wasm_package::Entity::find()
            .filter(wasm_package::Column::Status.eq(WasmPackageStatus::Active))
            .filter(
                Condition::any()
                    .add(wasm_package::Column::Visibility.eq(WasmPackageVisibility::Public))
                    .add(
                        wasm_package::Column::Visibility
                            .eq(WasmPackageVisibility::PublicRequestAccess),
                    ),
            )
            .filter(listed_package_condition())
            .order_by_desc(wasm_package::Column::DownloadCount)
            .all(&self.db)
            .await?;

        let summaries: Vec<PackageSummary> = packages
            .into_iter()
            .map(|pkg| {
                let vis = visibility_to_string(&pkg.visibility);
                PackageSummary {
                    id: pkg.id,
                    name: pkg.name,
                    description: pkg.description,
                    latest_version: pkg.version,
                    download_count: pkg.download_count as u64,
                    status: PackageStatus::Active,
                    keywords: pkg.keywords.unwrap_or_default().into(),
                    verified: pkg.verified,
                    listed: pkg.listed.unwrap_or(true),
                    price: pkg.price,
                    visibility: vis,
                    primary_category: pkg.primary_category.as_ref().map(db_cat_to_string),
                    secondary_category: pkg.secondary_category.as_ref().map(db_cat_to_string),
                    avg_rating: pkg.avg_rating,
                    rating_count: pkg.rating_count,
                    metadata: None,
                    capabilities: package_capability_tags(pkg.permissions, &pkg.widgets),
                    viewer_has_access: None,
                    viewer_permission: None,
                }
            })
            .collect();

        Ok(RegistryIndex {
            name: "Flow-Like WASM Registry".to_string(),
            url: String::new(),
            updated_at: chrono::Utc::now(),
            packages: summaries,
        })
    }

    /// Get registry statistics (admin)
    pub async fn get_stats(&self) -> flow_like_types::Result<RegistryStats> {
        use crate::entity::sea_orm_active_enums::WasmPackageStatus;

        let total_packages = wasm_package::Entity::find().count(&self.db).await? as i64;

        let total_versions = wasm_package_version::Entity::find().count(&self.db).await? as i64;

        let active_packages = wasm_package::Entity::find()
            .filter(wasm_package::Column::Status.eq(WasmPackageStatus::Active))
            .count(&self.db)
            .await? as i64;

        let pending_packages = wasm_package::Entity::find()
            .filter(wasm_package::Column::Status.eq(WasmPackageStatus::PendingReview))
            .count(&self.db)
            .await?;

        let pending_version_packages = wasm_package::Entity::find()
            .filter(wasm_package::Column::Status.ne(WasmPackageStatus::PendingReview))
            .filter(
                wasm_package::Column::Id.in_subquery(
                    wasm_package_version::Entity::find()
                        .select_only()
                        .column(wasm_package_version::Column::PackageId)
                        .filter(
                            wasm_package_version::Column::Status
                                .eq(WasmPackageStatus::PendingReview),
                        )
                        .into_query(),
                ),
            )
            .count(&self.db)
            .await?;

        let pending_review = (pending_packages + pending_version_packages) as i64;

        let rejected_packages = wasm_package::Entity::find()
            .filter(wasm_package::Column::Status.eq(WasmPackageStatus::Rejected))
            .count(&self.db)
            .await? as i64;

        let verified_packages = wasm_package::Entity::find()
            .filter(wasm_package::Column::Verified.eq(true))
            .count(&self.db)
            .await? as i64;

        // Sum all download counts. SUM over zero rows is NULL, so the decoded
        // value must be Option<i64>; `.one()` adds the outer row Option.
        let downloads_result: Option<Option<i64>> = wasm_package::Entity::find()
            .select_only()
            .expr_as(
                Expr::cust(r#"CAST(SUM("downloadCount") AS BIGINT)"#),
                "total",
            )
            .into_tuple()
            .one(&self.db)
            .await?;

        Ok(RegistryStats {
            total_packages,
            total_versions,
            total_downloads: downloads_result.flatten().unwrap_or(0),
            pending_review,
            active_packages,
            rejected_packages,
            verified_packages,
        })
    }

    /// Get a package entry by ID (public - only returns active packages)
    pub async fn get_package(&self, id: &str) -> flow_like_types::Result<Option<RegistryEntry>> {
        use crate::entity::sea_orm_active_enums::{WasmPackageStatus, WasmPackageVisibility};

        let Some(pkg) = wasm_package::Entity::find_by_id(id)
            .filter(wasm_package::Column::Status.eq(WasmPackageStatus::Active))
            .one(&self.db)
            .await?
        else {
            return Ok(None);
        };

        // Private packages always expose all versions to anyone who has access.
        let show_all = pkg.visibility == WasmPackageVisibility::Private;
        self.build_registry_entry(pkg, show_all).await.map(Some)
    }

    /// Get a package entry by ID regardless of status — for owners/maintainers
    /// who need to see their own pending/disabled packages.
    pub async fn get_package_any_status(
        &self,
        id: &str,
    ) -> flow_like_types::Result<Option<RegistryEntry>> {
        let Some(pkg) = wasm_package::Entity::find_by_id(id).one(&self.db).await? else {
            return Ok(None);
        };

        // any-status callers are always maintainers/admins — show everything.
        self.build_registry_entry(pkg, true).await.map(Some)
    }

    /// Build the entry of an already loaded package row with the version
    /// visibility of its viewer:
    /// - Private → all versions (to any caller with access)
    /// - Public / PublicRequestAccess + owner/maintainer → all versions
    /// - Public / PublicRequestAccess + regular user → approved versions only
    ///
    /// Access control and resolving `viewer_can_manage` (see
    /// [`super::viewer_can_manage`]) are the caller's responsibility.
    pub async fn entry_for_viewer(
        &self,
        pkg: wasm_package::Model,
        viewer_can_manage: bool,
    ) -> flow_like_types::Result<RegistryEntry> {
        use crate::entity::sea_orm_active_enums::WasmPackageVisibility;

        let show_all = pkg.visibility == WasmPackageVisibility::Private || viewer_can_manage;
        self.build_registry_entry(pkg, show_all).await
    }

    /// Point `entry` at one of its versions: the manifest's version, artifact,
    /// widgets and the node list become that version's. The entry otherwise
    /// mixes the package row with its newest version's widgets, which neither
    /// a project pinned to an older version nor a download of it runs.
    pub async fn pin_entry_to_version(
        &self,
        entry: &mut RegistryEntry,
        version: &str,
    ) -> flow_like_types::Result<()> {
        let row = wasm_package_version::Entity::find()
            .filter(wasm_package_version::Column::PackageId.eq(&entry.id))
            .filter(wasm_package_version::Column::Version.eq(version))
            .one(&self.db)
            .await?
            .ok_or_else(|| {
                flow_like_types::anyhow!("Version {} of package {} not found", version, entry.id)
            })?;

        let mut widgets: Vec<PackageWidgetEntry> =
            serde_json::from_value(row.widgets).unwrap_or_default();
        for widget in &mut widgets {
            widget.network = declared_widget_network(&widget.contract);
        }
        let manifest = &mut entry.manifest;
        manifest.version = row.version;
        manifest.wasm_path = Some(row.wasm_path);
        manifest.wasm_hash = Some(row.wasm_hash);
        manifest.min_flow_like_version = row.min_flow_like_version;
        manifest.widgets = widgets;
        manifest.skills = row
            .skills
            .and_then(|stored| serde_json::from_value(stored).ok())
            .unwrap_or_default();
        manifest.widget_bundle_hash = row.widget_bundle_hash.filter(|hash| !hash.is_empty());
        entry.nodes = serde_json::from_value(row.nodes).unwrap_or_default();
        Ok(())
    }

    async fn latest_pending_version(
        &self,
        package_id: &str,
    ) -> flow_like_types::Result<Option<wasm_package_version::Model>> {
        use crate::entity::sea_orm_active_enums::WasmPackageStatus;

        let version = wasm_package_version::Entity::find()
            .filter(wasm_package_version::Column::PackageId.eq(package_id))
            .filter(wasm_package_version::Column::Status.eq(WasmPackageStatus::PendingReview))
            .order_by_desc(wasm_package_version::Column::PublishedAt)
            .one(&self.db)
            .await?;
        Ok(version)
    }

    async fn build_package_details(
        &self,
        pkg: wasm_package::Model,
        review_version: Option<wasm_package_version::Model>,
    ) -> flow_like_types::Result<PackageDetails> {
        let authors = self.get_package_authors(&pkg.id).await?;
        let skills = match review_version.as_ref() {
            Some(version) => version.skills.clone(),
            None => wasm_package_version::Entity::find()
                .filter(wasm_package_version::Column::PackageId.eq(&pkg.id))
                .filter(wasm_package_version::Column::Version.eq(&pkg.version))
                .one(&self.db)
                .await?
                .and_then(|version| version.skills),
        };

        let (
            version,
            status,
            wasm_size,
            nodes,
            widgets,
            widget_bundle_hash,
            widget_bundle_size,
            published_at,
        ) = if let Some(version) = review_version {
            (
                version.version,
                status_to_string(&version.status),
                version.wasm_size as u64,
                version.nodes,
                version.widgets,
                version.widget_bundle_hash.filter(|h| !h.is_empty()),
                version.widget_bundle_size.map(|s| s as u64),
                Some(version.published_at.to_utc()),
            )
        } else {
            (
                pkg.version.clone(),
                status_to_string(&pkg.status),
                pkg.wasm_size as u64,
                pkg.nodes.clone(),
                pkg.widgets.clone(),
                pkg.widget_bundle_hash.clone().filter(|h| !h.is_empty()),
                pkg.widget_bundle_size.map(|s| s as u64),
                pkg.published_at.map(|dt| dt.to_utc()),
            )
        };

        Ok(PackageDetails {
            id: pkg.id,
            name: pkg.name,
            description: pkg.description,
            version,
            authors,
            license: pkg.license,
            homepage: pkg.homepage,
            repository: pkg.repository,
            keywords: pkg.keywords.unwrap_or_default().into(),
            status,
            verified: pkg.verified,
            listed: pkg.listed.unwrap_or(true),
            download_count: pkg.download_count as u64,
            wasm_size,
            nodes,
            widgets: widgets_with_network(widgets),
            skills: skills.unwrap_or_else(|| serde_json::Value::Array(Vec::new())),
            widget_bundle_hash,
            widget_bundle_size,
            permissions: pkg.permissions,
            price: pkg.price,
            visibility: visibility_to_string(&pkg.visibility),
            primary_category: pkg.primary_category.as_ref().map(db_cat_to_string),
            secondary_category: pkg.secondary_category.as_ref().map(db_cat_to_string),
            created_at: pkg.created_at.to_utc(),
            updated_at: pkg.updated_at.to_utc(),
            published_at,
        })
    }

    /// Get a package entry by ID (admin - returns any status)
    pub async fn get_package_admin(
        &self,
        id: &str,
    ) -> flow_like_types::Result<Option<PackageDetails>> {
        let Some(pkg) = wasm_package::Entity::find_by_id(id).one(&self.db).await? else {
            return Ok(None);
        };

        let review_version = self.latest_pending_version(&pkg.id).await?;
        self.build_package_details(pkg, review_version)
            .await
            .map(Some)
    }

    /// Get authors for a package with user information
    async fn get_package_authors(
        &self,
        package_id: &str,
    ) -> flow_like_types::Result<Vec<AuthorInfo>> {
        let rows = wasm_package_author::Entity::find()
            .select_only()
            .column(wasm_package_author::Column::UserId)
            .column(wasm_package_author::Column::Role)
            .column(user::Column::PreferredUsername)
            .column(user::Column::Name)
            .column(user::Column::Avatar)
            .join(
                JoinType::LeftJoin,
                wasm_package_author::Relation::User.def(),
            )
            .filter(wasm_package_author::Column::PackageId.eq(package_id))
            .into_tuple::<(
                String,
                Option<String>,
                Option<String>,
                Option<String>,
                Option<String>,
            )>()
            .all(&self.db)
            .await?;

        Ok(rows
            .into_iter()
            .map(|(user_id, role, handle, name, avatar)| {
                AuthorInfo::public(user_id, handle.as_deref(), name.as_deref(), avatar, role)
            })
            .collect())
    }

    async fn get_user_author_info(
        &self,
        user_id: &str,
    ) -> flow_like_types::Result<Option<AuthorInfo>> {
        let user_info = user::Entity::find_by_id(user_id).one(&self.db).await?;

        Ok(user_info.map(|user_info| {
            AuthorInfo::public(
                user_id.to_string(),
                user_info.preferred_username.as_deref(),
                user_info.name.as_deref(),
                user_info.avatar,
                None,
            )
        }))
    }

    /// Version rows of a package, newest first, without their JSON blobs.
    async fn load_version_rows(
        &self,
        package_id: &str,
        active_only: bool,
    ) -> flow_like_types::Result<Vec<VersionRow>> {
        use crate::entity::sea_orm_active_enums::WasmPackageStatus;
        use crate::entity::wasm_package_version::Column;

        let mut query = wasm_package_version::Entity::find()
            .select_only()
            .column_as(Column::Version, "version")
            .column_as(Column::WasmPath, "wasm_path")
            .column_as(Column::WasmHash, "wasm_hash")
            .column_as(Column::WasmSize, "wasm_size")
            .column_as(Column::Status, "status")
            .column_as(Column::PublishedAt, "published_at")
            .column_as(Column::MinFlowLikeVersion, "min_flow_like_version")
            .column_as(Column::ReleaseNotes, "release_notes")
            .column_as(Column::Yanked, "yanked")
            .column_as(Column::WidgetBundleHash, "widget_bundle_hash")
            .column_as(Column::WidgetBundleSize, "widget_bundle_size")
            .column_as(Column::Skills, "skills")
            .filter(Column::PackageId.eq(package_id))
            .order_by_desc(Column::PublishedAt);

        if active_only {
            query = query.filter(Column::Status.eq(WasmPackageStatus::Active));
        }

        Ok(query.into_model::<VersionRow>().all(&self.db).await?)
    }

    /// One JSON column (`nodes` / `widgets`) of a single version row: the given
    /// version, or the newest one of any status.
    async fn version_json_column(
        &self,
        package_id: &str,
        version: Option<&str>,
        column: wasm_package_version::Column,
    ) -> flow_like_types::Result<Option<serde_json::Value>> {
        let query = wasm_package_version::Entity::find()
            .select_only()
            .column(column)
            .filter(wasm_package_version::Column::PackageId.eq(package_id));
        let query = match version {
            Some(version) => query.filter(wasm_package_version::Column::Version.eq(version)),
            None => query.order_by_desc(wasm_package_version::Column::PublishedAt),
        };

        Ok(query
            .into_tuple::<serde_json::Value>()
            .one(&self.db)
            .await?)
    }

    /// Build a RegistryEntry from a package model.
    /// `show_all_versions`: when `true`, all versions are included regardless of
    /// approval status; when `false`, only `Active` versions are returned.
    async fn build_registry_entry(
        &self,
        pkg: wasm_package::Model,
        show_all_versions: bool,
    ) -> flow_like_types::Result<RegistryEntry> {
        let versions = self.load_version_rows(&pkg.id, !show_all_versions).await?;

        // Get authors from junction table
        let author_infos = self.get_package_authors(&pkg.id).await?;
        let authors: Vec<flow_like_wasm_schema::manifest::PackageAuthor> = author_infos
            .into_iter()
            .map(|a| flow_like_wasm_schema::manifest::PackageAuthor {
                name: a.name.or(a.username).unwrap_or(a.user_id),
                email: None,
                url: None,
            })
            .collect();

        // Widgets from the parent package row; fall back to the latest
        // fetched version (mirrors the nodes fallback below) so pending
        // widget packages surface their widgets before approval.
        let mut widgets: Vec<PackageWidgetEntry> =
            serde_json::from_value(pkg.widgets.clone()).unwrap_or_default();
        let mut widget_bundle_hash = pkg.widget_bundle_hash.clone().filter(|h| !h.is_empty());
        if let Some(latest_v) = versions.first() {
            let latest_bundle_hash = latest_v
                .widget_bundle_hash
                .clone()
                .filter(|h| !h.is_empty());
            // A version declares widgets exactly when it ships a bundle, so
            // only a version with a bundle hash is worth a widgets lookup.
            if widgets.is_empty()
                && latest_bundle_hash.is_some()
                && let Some(latest_widgets) = self
                    .version_json_column(
                        &pkg.id,
                        Some(&latest_v.version),
                        wasm_package_version::Column::Widgets,
                    )
                    .await?
            {
                widgets = serde_json::from_value(latest_widgets).unwrap_or_default();
            }
            if widget_bundle_hash.is_none() {
                widget_bundle_hash = latest_bundle_hash;
            }
        }
        for widget in &mut widgets {
            widget.network = declared_widget_network(&widget.contract);
        }

        let manifest = PackageManifest {
            manifest_version: flow_like_wasm_schema::manifest::MANIFEST_VERSION,
            id: pkg.id.clone(),
            name: pkg.name.clone(),
            description: pkg.description.clone(),
            version: pkg.version.clone(),
            authors,
            license: pkg.license.clone(),
            homepage: pkg.homepage.clone(),
            repository: pkg.repository.clone(),
            keywords: pkg.keywords.unwrap_or_default().into(),
            permissions: serde_json::from_value(pkg.permissions.clone()).unwrap_or_default(),
            primary_category: pkg.primary_category.as_ref().map(db_cat_to_manifest),
            secondary_category: pkg.secondary_category.as_ref().map(db_cat_to_manifest),
            min_flow_like_version: None,
            wasm_path: Some(pkg.wasm_path.clone()),
            wasm_hash: Some(pkg.wasm_hash.clone()),
            widgets,
            widget_bundle_path: None,
            widget_bundle_hash,
            skills: versions
                .first()
                .and_then(|version| version.skills.clone())
                .and_then(|stored| serde_json::from_value::<Vec<PackageSkillEntry>>(stored).ok())
                .unwrap_or_default(),
            metadata: Default::default(),
        };

        let package_versions: Vec<PackageVersion> =
            versions.into_iter().map(package_version_from_row).collect();

        // Nodes of the parent package; fall back to the newest version of any status.
        let mut nodes: Vec<PackageNodeEntry> =
            serde_json::from_value(pkg.nodes.clone()).unwrap_or_default();
        if nodes.is_empty()
            && let Some(latest_nodes) = self
                .version_json_column(&pkg.id, None, wasm_package_version::Column::Nodes)
                .await?
        {
            nodes = serde_json::from_value(latest_nodes).unwrap_or_default();
        }

        let vis = visibility_to_string(&pkg.visibility);
        let price = pkg.price;

        Ok(RegistryEntry {
            id: pkg.id.clone(),
            manifest,
            nodes,
            versions: package_versions,
            status: status_to_package_status(&pkg.status),
            download_count: pkg.download_count as u64,
            created_at: pkg.created_at.to_utc(),
            updated_at: pkg.updated_at.to_utc(),
            source: PackageSource::Remote {
                registry_url: String::new(),
                download_url: String::new(),
            },
            verified: pkg.verified,
            listed: pkg.listed.unwrap_or(true),
            price,
            visibility: vis,
            avg_rating: pkg.avg_rating,
            rating_count: pkg.rating_count,
            rating_sum: pkg.rating_sum,
            current_user_permission: None,
            pinned_version: None,
        })
    }

    /// Total matches of a search whose page of `fetched` rows is already
    /// loaded. A short page pins the total, so only a full page (or an empty
    /// page past the first) costs a `COUNT`.
    async fn total_matches(
        &self,
        count_query: sea_orm::Select<wasm_package::Entity>,
        filters: &SearchFilters,
        fetched: usize,
    ) -> flow_like_types::Result<usize> {
        let page_pins_total = fetched < filters.limit && (fetched > 0 || filters.offset == 0);
        if page_pins_total {
            return Ok(filters.offset + fetched);
        }

        Ok(count_query.count(&self.db).await? as usize)
    }

    /// Search packages with filters
    pub async fn search(&self, filters: &SearchFilters) -> flow_like_types::Result<SearchResults> {
        use crate::entity::sea_orm_active_enums::WasmPackageStatus;

        let mut query = wasm_package::Entity::find();

        // Only show active packages unless including deprecated
        if !filters.include_deprecated {
            query = query.filter(wasm_package::Column::Status.eq(WasmPackageStatus::Active));
        }

        // Only show public-facing packages in the basic search
        query = query.filter(
            sea_orm::Condition::any()
                .add(wasm_package::Column::Visibility.eq(WasmPackageVisibility::Public))
                .add(
                    wasm_package::Column::Visibility.eq(WasmPackageVisibility::PublicRequestAccess),
                ),
        );
        query = query.filter(listed_package_condition());

        // Filter by verified only
        if filters.verified_only {
            query = query.filter(wasm_package::Column::Verified.eq(true));
        }

        // Text search (name, description, keywords)
        if let Some(q) = &filters.query {
            let term = q.to_lowercase();
            query = query.filter(
                wasm_package::Column::Name
                    .contains(&term)
                    .or(wasm_package::Column::Description.contains(&term))
                    .or(wasm_package::Column::Id.contains(&term)),
            );
        }

        // Filter by category
        if let Some(cat) = &filters.category
            && let Ok(cat_enum) = serde_json::from_value::<WasmPackageCategory>(
                serde_json::Value::String(cat.clone()),
            )
        {
            query = query.filter(
                sea_orm::Condition::any()
                    .add(wasm_package::Column::PrimaryCategory.eq(cat_enum.clone()))
                    .add(wasm_package::Column::SecondaryCategory.eq(cat_enum)),
            );
        }

        let count_query = query.clone();

        // Apply sorting
        query = match filters.sort_by {
            SortField::Downloads => {
                if filters.sort_desc {
                    query.order_by_desc(wasm_package::Column::DownloadCount)
                } else {
                    query.order_by_asc(wasm_package::Column::DownloadCount)
                }
            }
            SortField::Name => {
                if filters.sort_desc {
                    query.order_by_desc(wasm_package::Column::Name)
                } else {
                    query.order_by_asc(wasm_package::Column::Name)
                }
            }
            SortField::UpdatedAt => {
                if filters.sort_desc {
                    query.order_by_desc(wasm_package::Column::UpdatedAt)
                } else {
                    query.order_by_asc(wasm_package::Column::UpdatedAt)
                }
            }
            SortField::CreatedAt => {
                if filters.sort_desc {
                    query.order_by_desc(wasm_package::Column::CreatedAt)
                } else {
                    query.order_by_asc(wasm_package::Column::CreatedAt)
                }
            }
            SortField::Relevance => {
                // For relevance, sort by downloads as a proxy for popularity
                if filters.sort_desc {
                    query.order_by_desc(wasm_package::Column::DownloadCount)
                } else {
                    query.order_by_asc(wasm_package::Column::DownloadCount)
                }
            }
        };

        // Apply pagination
        let packages = query
            .offset(filters.offset as u64)
            .limit(filters.limit as u64)
            .all(&self.db)
            .await?;
        let total_count = self
            .total_matches(count_query, filters, packages.len())
            .await?;

        let language = filters.language.as_deref().unwrap_or("en");
        let meta_map = self.fetch_meta_map(&packages, language).await?;

        let summaries: Vec<PackageSummary> = packages
            .into_iter()
            .map(|pkg| {
                let vis = visibility_to_string(&pkg.visibility);
                let resolved_meta = meta_map
                    .get(&pkg.id)
                    .and_then(|metas| MetaSummary::pick_best(metas, language))
                    .map(MetaSummary::from_model);
                PackageSummary {
                    id: pkg.id,
                    name: pkg.name,
                    description: pkg.description,
                    latest_version: pkg.version,
                    download_count: pkg.download_count as u64,
                    status: status_to_package_status(&pkg.status),
                    keywords: pkg.keywords.unwrap_or_default().into(),
                    verified: pkg.verified,
                    listed: pkg.listed.unwrap_or(true),
                    price: pkg.price,
                    visibility: vis,
                    primary_category: pkg.primary_category.as_ref().map(db_cat_to_string),
                    secondary_category: pkg.secondary_category.as_ref().map(db_cat_to_string),
                    avg_rating: pkg.avg_rating,
                    rating_count: pkg.rating_count,
                    metadata: resolved_meta,
                    capabilities: package_capability_tags(pkg.permissions, &pkg.widgets),
                    viewer_has_access: None,
                    viewer_permission: None,
                }
            })
            .collect();

        Ok(SearchResults {
            packages: summaries,
            total_count,
            offset: filters.offset,
            limit: filters.limit,
        })
    }

    /// Search packages with visibility filtering.
    /// Public packages are always returned. When `include_own` is true and a
    /// caller_id is provided, private packages the caller has access to are
    /// included as well. When `owned_only` is true, only packages the caller
    /// has explicit access to (via wasm_package_user) are returned; `access`
    /// implies `owned_only` and keeps only rows with matching permission bits.
    /// `ids` narrows any of these to the given package ids.
    pub async fn search_with_visibility(
        &self,
        filters: &SearchFilters,
        caller_id: Option<&str>,
        include_own: bool,
        owned_only: bool,
        access: Option<PackageAccessFilter>,
        ids: Option<&[String]>,
    ) -> flow_like_types::Result<SearchResults> {
        use crate::entity::sea_orm_active_enums::WasmPackageStatus;
        use sea_orm::Condition;

        let mut query = wasm_package::Entity::find();

        if filters.verified_only {
            query = query.filter(wasm_package::Column::Verified.eq(true));
        }

        // Combined status + visibility filtering.
        // The user's own packages bypass the Active-only status filter so they
        // can see PendingReview / Disabled / etc. packages they own.
        if owned_only || access.is_some() {
            if let Some(uid) = caller_id {
                let user_package_ids: Vec<String> = wasm_package_user::Entity::find()
                    .filter(wasm_package_user::Column::UserId.eq(uid))
                    .all(&self.db)
                    .await?
                    .into_iter()
                    .filter(|r| access.is_none_or(|access| access.admits(r.permission)))
                    .map(|r| r.package_id)
                    .collect();

                let mut cond =
                    Condition::all().add(wasm_package::Column::Id.is_in(user_package_ids));
                if !filters.include_deprecated {
                    cond = cond.add(wasm_package::Column::Status.ne(WasmPackageStatus::Deprecated));
                }
                if !filters.include_disabled {
                    cond = cond.add(wasm_package::Column::Status.ne(WasmPackageStatus::Disabled));
                }
                query = query.filter(cond);
            } else {
                return Ok(SearchResults {
                    packages: vec![],
                    total_count: 0,
                    offset: filters.offset,
                    limit: filters.limit,
                });
            }
        } else {
            match (caller_id, include_own) {
                (Some(uid), true) => {
                    let user_package_ids: Vec<String> = wasm_package_user::Entity::find()
                        .filter(wasm_package_user::Column::UserId.eq(uid))
                        .all(&self.db)
                        .await?
                        .into_iter()
                        .map(|r| r.package_id)
                        .collect();

                    // Public/PublicRequestAccess must be Active (unless include_deprecated),
                    // but user's own packages bypass the status filter.
                    let mut public_cond = Condition::any()
                        .add(wasm_package::Column::Visibility.eq(WasmPackageVisibility::Public))
                        .add(
                            wasm_package::Column::Visibility
                                .eq(WasmPackageVisibility::PublicRequestAccess),
                        );

                    if !filters.include_deprecated {
                        public_cond = Condition::all()
                            .add(public_cond)
                            .add(wasm_package::Column::Status.eq(WasmPackageStatus::Active));
                    }
                    // Lookups by id resolve installed and forked packages, so unlisted ones stay reachable.
                    if ids.is_none() {
                        public_cond = Condition::all()
                            .add(public_cond)
                            .add(listed_package_condition());
                    }

                    let mut own_cond =
                        Condition::all().add(wasm_package::Column::Id.is_in(user_package_ids));
                    if !filters.include_deprecated {
                        own_cond = own_cond
                            .add(wasm_package::Column::Status.ne(WasmPackageStatus::Deprecated));
                    }

                    query = query.filter(Condition::any().add(public_cond).add(own_cond));
                }
                _ => {
                    query = query.filter(
                        Condition::any()
                            .add(wasm_package::Column::Visibility.eq(WasmPackageVisibility::Public))
                            .add(
                                wasm_package::Column::Visibility
                                    .eq(WasmPackageVisibility::PublicRequestAccess),
                            ),
                    );
                    if !filters.include_deprecated {
                        query = query
                            .filter(wasm_package::Column::Status.eq(WasmPackageStatus::Active));
                    }
                    if ids.is_none() {
                        query = query.filter(listed_package_condition());
                    }
                }
            }
        }

        if let Some(ids) = ids {
            query = query.filter(wasm_package::Column::Id.is_in(ids.iter().map(String::as_str)));
        }

        if let Some(q) = &filters.query {
            let term = q.to_lowercase();
            query = query.filter(
                wasm_package::Column::Name
                    .contains(&term)
                    .or(wasm_package::Column::Description.contains(&term))
                    .or(wasm_package::Column::Id.contains(&term)),
            );
        }

        // Filter by category
        if let Some(cat) = &filters.category
            && let Ok(cat_enum) = serde_json::from_value::<WasmPackageCategory>(
                serde_json::Value::String(cat.clone()),
            )
        {
            query = query.filter(
                sea_orm::Condition::any()
                    .add(wasm_package::Column::PrimaryCategory.eq(cat_enum.clone()))
                    .add(wasm_package::Column::SecondaryCategory.eq(cat_enum)),
            );
        }

        let count_query = query.clone();

        query = match filters.sort_by {
            SortField::Downloads => {
                if filters.sort_desc {
                    query.order_by_desc(wasm_package::Column::DownloadCount)
                } else {
                    query.order_by_asc(wasm_package::Column::DownloadCount)
                }
            }
            SortField::Name => {
                if filters.sort_desc {
                    query.order_by_desc(wasm_package::Column::Name)
                } else {
                    query.order_by_asc(wasm_package::Column::Name)
                }
            }
            SortField::UpdatedAt => {
                if filters.sort_desc {
                    query.order_by_desc(wasm_package::Column::UpdatedAt)
                } else {
                    query.order_by_asc(wasm_package::Column::UpdatedAt)
                }
            }
            SortField::CreatedAt => {
                if filters.sort_desc {
                    query.order_by_desc(wasm_package::Column::CreatedAt)
                } else {
                    query.order_by_asc(wasm_package::Column::CreatedAt)
                }
            }
            SortField::Relevance => {
                if filters.sort_desc {
                    query.order_by_desc(wasm_package::Column::DownloadCount)
                } else {
                    query.order_by_asc(wasm_package::Column::DownloadCount)
                }
            }
        };

        let packages = query
            .offset(filters.offset as u64)
            .limit(filters.limit as u64)
            .all(&self.db)
            .await?;
        let total_count = self
            .total_matches(count_query, filters, packages.len())
            .await?;

        let language = filters.language.as_deref().unwrap_or("en");
        let meta_map = self.fetch_meta_map(&packages, language).await?;

        let summaries: Vec<PackageSummary> = packages
            .into_iter()
            .map(|pkg| {
                let vis = visibility_to_string(&pkg.visibility);
                let resolved_meta = meta_map
                    .get(&pkg.id)
                    .and_then(|metas| MetaSummary::pick_best(metas, language))
                    .map(MetaSummary::from_model);
                PackageSummary {
                    id: pkg.id,
                    name: pkg.name,
                    description: pkg.description,
                    latest_version: pkg.version,
                    download_count: pkg.download_count as u64,
                    status: status_to_package_status(&pkg.status),
                    keywords: pkg.keywords.unwrap_or_default().into(),
                    verified: pkg.verified,
                    listed: pkg.listed.unwrap_or(true),
                    price: pkg.price,
                    visibility: vis,
                    primary_category: pkg.primary_category.as_ref().map(db_cat_to_string),
                    secondary_category: pkg.secondary_category.as_ref().map(db_cat_to_string),
                    avg_rating: pkg.avg_rating,
                    rating_count: pkg.rating_count,
                    metadata: resolved_meta,
                    capabilities: package_capability_tags(pkg.permissions, &pkg.widgets),
                    viewer_has_access: None,
                    viewer_permission: None,
                }
            })
            .collect();

        Ok(SearchResults {
            packages: summaries,
            total_count,
            offset: filters.offset,
            limit: filters.limit,
        })
    }

    /// Get download URL for a package (signed URL or CDN URL)
    pub async fn get_wasm_url(
        &self,
        package_id: &str,
        version: Option<&str>,
    ) -> flow_like_types::Result<(String, PackageManifest, String)> {
        let Some(entry) = self.get_package(package_id).await? else {
            return Err(flow_like_types::anyhow!(
                "Package not found: {}",
                package_id
            ));
        };

        // Prefer the version from the approved-versions list; fall back to the
        // version field on the package row itself (e.g. still pending approval).
        let version_str = if let Some(v) = version {
            entry
                .get_version(v)
                .map(|v| v.version.clone())
                .ok_or_else(|| flow_like_types::anyhow!("Version not found: {}", v))?
        } else {
            entry
                .latest_version()
                .map(|v| v.version.clone())
                .unwrap_or_else(|| entry.manifest.version.clone())
        };

        let download_url = self.get_download_url(&entry, &version_str).await?;

        Ok((download_url, entry.manifest, version_str))
    }

    /// Get download URL for an already loaded package using viewer-aware
    /// version resolution (see [`Self::entry_for_viewer`]).
    ///
    /// The last element tells whether the resolved version ships a widget
    /// bundle; it is `None` when that version is not among the viewer's listed
    /// versions. The whole answer is `None` when the viewer asked for a
    /// version that is not listed for them.
    ///
    /// The caller is responsible for enforcing access control and deciding
    /// whether non-active packages should be reachable for the provided viewer.
    pub async fn get_wasm_url_as_viewer(
        &self,
        pkg: wasm_package::Model,
        version: Option<&str>,
        viewer_can_manage: bool,
    ) -> flow_like_types::Result<Option<(Option<String>, PackageManifest, String, Option<bool>)>>
    {
        let mut entry = self.entry_for_viewer(pkg, viewer_can_manage).await?;

        let version_str = if let Some(v) = version {
            let Some(listed) = entry.get_version(v) else {
                return Ok(None);
            };
            listed.version.clone()
        } else {
            entry
                .latest_version()
                .map(|v| v.version.clone())
                .unwrap_or_else(|| entry.manifest.version.clone())
        };
        self.pin_entry_to_version(&mut entry, &version_str).await?;

        // Widgets-only packages carry no WASM artifact to sign
        let download_url = if manifest_has_wasm(&entry.manifest) {
            Some(self.get_download_url(&entry, &version_str).await?)
        } else {
            None
        };
        let has_widget_bundle = entry
            .get_version(&version_str)
            .map(|listed| listed.widget_bundle_hash.is_some());

        Ok(Some((
            download_url,
            entry.manifest,
            version_str,
            has_widget_bundle,
        )))
    }

    /// Download package WASM binary directly (for backward compatibility)
    pub async fn download_wasm(
        &self,
        package_id: &str,
        version: Option<&str>,
    ) -> flow_like_types::Result<(Vec<u8>, PackageManifest, String)> {
        let Some(entry) = self.get_package(package_id).await? else {
            return Err(flow_like_types::anyhow!(
                "Package not found: {}",
                package_id
            ));
        };

        let ver = if let Some(v) = version {
            entry
                .get_version(v)
                .ok_or_else(|| flow_like_types::anyhow!("Version not found: {}", v))?
                .clone()
        } else {
            entry
                .latest_version()
                .ok_or_else(|| flow_like_types::anyhow!("No versions available"))?
                .clone()
        };

        let path = flow_like_storage::normalize_object_path(&ver.wasm_path);
        let data = self.content_bucket.as_generic().get(&path).await?;
        let bytes = data.bytes().await?.to_vec();

        Ok((bytes, entry.manifest, ver.version))
    }
    /// Finalize a two-step publish: construct the tmp path from the submitter
    /// identity, fetch WASM, hash, move to final location, create DB records.
    pub async fn finalize_publish(
        &self,
        manifest: PackageManifest,
        submitter_id: &str,
        _submitter_email: Option<String>,
        release_notes: Option<String>,
    ) -> flow_like_types::Result<PublishResponse> {
        use crate::entity::sea_orm_active_enums::{WasmPackageStatus, WasmReviewAction};

        let now = chrono::Utc::now().fixed_offset();

        let existing_version = wasm_package_version::Entity::find()
            .filter(wasm_package_version::Column::PackageId.eq(&manifest.id))
            .filter(wasm_package_version::Column::Version.eq(&manifest.version))
            .one(&self.db)
            .await?;

        if existing_version.is_some() {
            return Err(flow_like_types::anyhow!(
                "Version {} already exists for package {}",
                manifest.version,
                manifest.id
            ));
        }

        // A package must ship at least one node (WASM artifact) or one widget.
        // The WASM upload stays mandatory for packages without widgets; a
        // missing WASM upload is only tolerated for widgets-only packages.
        let tmp_path = format!(
            "tmp/wasm/{}/{}/{}.wasm",
            submitter_id, manifest.id, manifest.version
        );
        let tmp_object_path = Path::from(tmp_path.as_str());
        let wasm_data = match self.content_bucket.as_generic().get(&tmp_object_path).await {
            Ok(data) => Some(stage_artifact(data).await?),
            Err(_) if !manifest.widgets.is_empty() => None,
            Err(_) => {
                return Err(flow_like_types::anyhow!(
                    "WASM not found at tmp path — upload may have failed. A package must ship at least one node (WASM artifact) or one widget."
                ));
            }
        };
        let has_wasm = wasm_data.is_some();

        if let Some(wasm) = &wasm_data
            && (wasm.size < 8 || &wasm.prefix != b"\0asm")
        {
            return Err(flow_like_types::anyhow!("Invalid WASM binary"));
        }

        let hash = wasm_data
            .as_ref()
            .map(|wasm| wasm.blake3.clone())
            .unwrap_or_default();
        let size = wasm_data.as_ref().map(|wasm| wasm.size as i64).unwrap_or(0);

        // Check for hash duplicates (non-blocking flag)
        let duplicate_info = if has_wasm {
            wasm_package_version::Entity::find()
                .filter(wasm_package_version::Column::WasmHash.eq(&hash))
                .one(&self.db)
                .await?
        } else {
            None
        };

        let (dup_pkg_id, dup_version, dup_flagged) = if let Some(dup) = &duplicate_info {
            (
                Some(dup.package_id.clone()),
                Some(dup.version.clone()),
                true,
            )
        } else {
            (None, None, false)
        };

        // Validate, store, and unpack the widget bundle when widgets are declared
        let widgets_json = stored_widgets_json(&manifest.widgets)?;
        let skills_json = stored_skills_json(&manifest.skills)?;
        let mut widget_bundle_hash: Option<String> = None;
        let mut widget_bundle_size: Option<i64> = None;
        if !manifest.widgets.is_empty() {
            let bundle_tmp_path = format!(
                "tmp/widget-bundles/{}/{}/{}.flwb",
                submitter_id, manifest.id, manifest.version
            );
            let bundle_data = self
                .content_bucket
                .as_generic()
                .get(&Path::from(bundle_tmp_path.as_str()))
                .await
                .map_err(|_| {
                    flow_like_types::anyhow!(
                        "Widget bundle not found at tmp path — upload may have failed. Packages declaring widgets must upload a widget bundle."
                    )
                })?;
            let bundle = stage_artifact(bundle_data).await?;
            let validation_file = bundle.file.try_clone()?;
            let manifest_for_validation = manifest.clone();
            let actual_hash = bundle.sha256;
            let size = bundle.size as i64;
            let (bundle_hash, bundle_size) =
                flow_like_types::tokio::task::spawn_blocking(move || {
                    validate_manifest_widget_reader(
                        &manifest_for_validation,
                        WidgetBundleReader::new(validation_file)?,
                        actual_hash,
                        size,
                    )
                })
                .await??;

            let final_bundle_path = Self::widget_bundle_path(&manifest.id, &manifest.version);
            upload_artifact_file(
                &self.content_bucket,
                &final_bundle_path,
                bundle.file.try_clone()?,
            )
            .await?;

            // Unpack into widget-assets/ so the web app can load entries from
            // the CDN. The widget-asset fallback route serves entries straight
            // from the stored bundle, so a failure here degrades performance,
            // not correctness.
            if let Err(e) = unpack_widget_bundle_reader(
                &self.content_bucket,
                &manifest.id,
                &manifest.version,
                WidgetBundleReader::new(bundle.file)?,
            )
            .await
            {
                tracing::error!(
                    pkg = %manifest.id,
                    ver = %manifest.version,
                    err = %e,
                    "Failed to unpack widget bundle into widget-assets"
                );
            }

            widget_bundle_hash = Some(bundle_hash);
            widget_bundle_size = Some(bundle_size);
        }

        // Move WASM from tmp to final path
        let final_wasm_path = Self::wasm_path(&manifest.id, &manifest.version);
        if let Some(wasm) = wasm_data {
            upload_artifact_file(&self.content_bucket, &final_wasm_path, wasm.file).await?;
        }
        let stored_wasm_path = if has_wasm {
            final_wasm_path.to_string()
        } else {
            String::new()
        };

        let existing_package = wasm_package::Entity::find_by_id(&manifest.id)
            .one(&self.db)
            .await?;
        let is_existing_package = existing_package.is_some();

        let is_private_package = existing_package
            .as_ref()
            .map(|p| p.visibility == WasmPackageVisibility::Private)
            .unwrap_or(true);

        // `DELETE /admin/packages/{id}` answers `202` with this row still
        // present and only disabled, so a re-publish under the same manifest
        // id reaches either branch below while the drain is still pending.
        // Cancelling in the transaction that writes the row is what stops the
        // worker from later deleting the package that was just republished.
        let package_write = self.db.begin().await?;
        job::cancel(&package_write, DeletionRoot::WasmPackage, &manifest.id).await?;
        if existing_package.is_some() {
            // Existing package: only bump updated_at.
            // Version-specific fields (version, wasm_path, wasm_hash, nodes, etc.)
            // are NOT updated on the parent package until this version is approved.
            let update_model = wasm_package::ActiveModel {
                id: Set(manifest.id.clone()),
                updated_at: Set(now),
                ..Default::default()
            };
            update_model.update(&package_write).await?;
        } else {
            let package_model = wasm_package::ActiveModel {
                id: Set(manifest.id.clone()),
                name: Set(manifest.name.clone()),
                description: Set(manifest.description.clone()),
                version: Set(manifest.version.clone()),
                license: Set(manifest.license.clone()),
                homepage: Set(manifest.homepage.clone()),
                repository: Set(manifest.repository.clone()),
                keywords: Set(Some(manifest.keywords.clone().into())),
                primary_category: Set(manifest.primary_category.as_ref().map(manifest_cat_to_db)),
                secondary_category: Set(manifest
                    .secondary_category
                    .as_ref()
                    .map(manifest_cat_to_db)),
                status: Set(WasmPackageStatus::Active),
                visibility: Set(WasmPackageVisibility::Private),
                verified: Set(false),
                listed: Set(None),
                download_count: Set(0),
                wasm_path: Set(stored_wasm_path.clone()),
                wasm_hash: Set(hash.clone()),
                wasm_size: Set(size),
                widget_bundle_hash: Set(widget_bundle_hash.clone()),
                widget_bundle_size: Set(widget_bundle_size),
                nodes: Set(serde_json::Value::Array(vec![])),
                widgets: Set(widgets_json.clone()),
                permissions: Set(serde_json::to_value(&manifest.permissions)?),
                readme: Set(None),
                price: Set(0),
                created_at: Set(now),
                updated_at: Set(now),
                published_at: Set(None),
                rating_sum: Set(0),
                rating_count: Set(0),
                avg_rating: Set(None),
            };
            package_model.insert(&package_write).await?;

            let user_model = wasm_package_user::ActiveModel {
                id: Set(create_id()),
                package_id: Set(manifest.id.clone()),
                user_id: Set(submitter_id.to_string()),
                permission: Set(
                    crate::permission::wasm_package_permission::WasmPackagePermission::Owner.bits(),
                ),
                granted_by: Set(None),
                granted_at: Set(now),
            };
            user_model.insert(&package_write).await?;

            // Auto-create default English meta from manifest
            let meta_model = meta::ActiveModel {
                id: Set(create_id()),
                lang: Set("en".to_string()),
                name: Set(manifest.name.clone()),
                description: Set(Some(manifest.description.clone())),
                long_description: Set(None),
                tags: Set(if manifest.keywords.is_empty() {
                    None
                } else {
                    Some(manifest.keywords.clone().into())
                }),
                icon: Set(None),
                thumbnail: Set(None),
                website: Set(manifest.homepage.clone()),
                support_url: Set(None),
                docs_url: Set(None),
                use_case: Set(None),
                release_notes: Set(None),
                preview_media: Set(None),
                age_rating: Set(None),
                wasm_package_id: Set(Some(manifest.id.clone())),
                group_id: Set(None),
                app_id: Set(None),
                bit_id: Set(None),
                course_id: Set(None),
                template_id: Set(None),
                widget_id: Set(None),
                organization_specific_values: Set(None),
                created_at: Set(now),
                updated_at: Set(now),
            };
            meta_model.insert(&package_write).await?;
        }
        package_write.commit().await?;

        let version_id = create_id();
        let compile_hash = hash.clone();
        let version_model = wasm_package_version::ActiveModel {
            id: Set(version_id.clone()),
            package_id: Set(manifest.id.clone()),
            version: Set(manifest.version.clone()),
            wasm_path: Set(stored_wasm_path.clone()),
            wasm_hash: Set(hash.clone()),
            wasm_size: Set(size),
            widget_bundle_hash: Set(widget_bundle_hash.clone()),
            widget_bundle_size: Set(widget_bundle_size),
            nodes: Set(serde_json::Value::Array(vec![])),
            widgets: Set(widgets_json.clone()),
            skills: Set(skills_json.clone()),
            release_notes: Set(release_notes),
            min_flow_like_version: Set(manifest.min_flow_like_version.clone()),
            yanked: Set(false),
            status: Set(WasmPackageStatus::PendingReview),
            // Widgets-only packages have nothing to compile
            compilation_status: Set(if has_wasm {
                WasmCompilationStatus::Pending
            } else {
                WasmCompilationStatus::Compiled
            }),
            compiled_platforms: Set(Some(Default::default())),
            compiled_artifact_generation: Set(None),
            supported_wasmtime_versions: Set(Some(Default::default())),
            compilation_error: Set(None),
            duplicate_of_package_id: Set(dup_pkg_id),
            duplicate_of_version: Set(dup_version),
            duplicate_flagged: Set(dup_flagged),
            published_at: Set(now),
            approved_at: Set(None),
        };
        version_model.insert(&self.db).await?;

        let submitted_review = wasm_package_review::ActiveModel {
            id: Set(create_id()),
            package_id: Set(manifest.id.clone()),
            reviewer_id: Set(submitter_id.to_string()),
            action: Set(WasmReviewAction::Submitted),
            comment: Set(Some(if is_existing_package {
                format!("Version {} submitted for review", manifest.version)
            } else {
                format!("Initial version {} submitted", manifest.version)
            })),
            internal_note: Set(None),
            security_score: Set(None),
            code_quality_score: Set(None),
            documentation_score: Set(None),
            created_at: Set(now),
        };
        submitted_review.insert(&self.db).await?;

        if !has_wasm {
            // Widgets-only package: nothing to compile. Auto-approve private
            // packages immediately (mirrors the inline compilation auto-approval).
            if is_private_package {
                let now_approve = chrono::Utc::now().fixed_offset();
                let _ = wasm_package_version::ActiveModel {
                    id: Set(version_id.clone()),
                    status: Set(WasmPackageStatus::Active),
                    approved_at: Set(Some(now_approve)),
                    ..Default::default()
                }
                .update(&self.db)
                .await;

                let _ = wasm_package::ActiveModel {
                    id: Set(manifest.id.clone()),
                    version: Set(manifest.version.clone()),
                    wasm_path: Set(stored_wasm_path.clone()),
                    wasm_hash: Set(compile_hash.clone()),
                    wasm_size: Set(size),
                    widgets: Set(widgets_json.clone()),
                    // No nodes, so no node capabilities: keep tiers and hosts only.
                    permissions: Set(serde_json::to_value(
                        manifest.permissions.with_node_capabilities(&[]),
                    )?),
                    widget_bundle_hash: Set(widget_bundle_hash.clone()),
                    widget_bundle_size: Set(widget_bundle_size),
                    updated_at: Set(now_approve),
                    ..Default::default()
                }
                .update(&self.db)
                .await;
            }
        } else {
            // Dispatch compilation based on configured backend
            let compile_db = self.db.clone();
            let compile_pkg_id = manifest.id.clone();
            let compile_version = manifest.version.clone();
            let compile_wasm_path = final_wasm_path.to_string();

            tracing::info!(
                backend = ?self.compilation_dispatcher.as_ref().and_then(|d| d.backend()),
                "Compilation dispatch"
            );

            // Dispatched synchronously (not tokio::spawn — Lambda shuts down after response).
            // Everything the worker reports back is applied by the compilation
            // callback: node entries, wasmtime versions, private auto-approval
            // and promotion to the parent package.
            {
                let dispatcher = self.compilation_dispatcher.clone().ok_or_else(|| {
                    flow_like_types::anyhow!("Compilation dispatcher not configured")
                })?;
                let sub = submitter_id.to_string();
                let params = crate::compilation::DispatchParams {
                    package_id: compile_pkg_id.clone(),
                    version: compile_version.clone(),
                    wasm_path: compile_wasm_path,
                    wasm_hash: compile_hash,
                };
                match dispatcher.dispatch(sub, params).await {
                    Ok(resp) => {
                        tracing::info!(
                            pkg = %compile_pkg_id,
                            ver = %compile_version,
                            job_id = %resp.job_id,
                            backend = %resp.backend,
                            "Compilation job dispatched"
                        );
                    }
                    Err(e) => {
                        tracing::error!(
                            pkg = %compile_pkg_id,
                            ver = %compile_version,
                            err = %e,
                            "Failed to dispatch compilation job"
                        );
                        let _ = wasm_package_version::ActiveModel {
                            id: Set(version_id.clone()),
                            compilation_status: Set(WasmCompilationStatus::LocalOnly),
                            compilation_error: Set(Some(format!("Dispatch failed: {e}"))),
                            ..Default::default()
                        }
                        .update(&compile_db)
                        .await;
                    }
                }
            }
        }

        let message = if dup_flagged {
            "Package submitted for review. Note: WASM hash matches an existing package — flagged for review.".to_string()
        } else {
            "Package submitted for review. An admin will review it shortly.".to_string()
        };

        Ok(PublishResponse {
            success: true,
            package_id: manifest.id,
            version: manifest.version,
            message: Some(message),
        })
    }

    /// Increment download count for a package (fire and forget)
    pub async fn increment_downloads(
        &self,
        state: &crate::state::State,
        package_id: &str,
    ) -> flow_like_types::Result<()> {
        state
            .transaction(|txn| {
                let package_id = package_id.to_string();
                Box::pin(async move {
                    wasm_package::Entity::update_many()
                        .col_expr(
                            wasm_package::Column::DownloadCount,
                            Expr::col(wasm_package::Column::DownloadCount).add(1),
                        )
                        .filter(wasm_package::Column::Id.eq(package_id))
                        .exec(txn)
                        .await?;
                    Ok::<_, sea_orm::DbErr>(())
                })
            })
            .await?;
        Ok(())
    }

    /// Get all versions for a package (unfiltered — admin/internal use)
    pub async fn get_versions(
        &self,
        package_id: &str,
    ) -> flow_like_types::Result<Vec<PackageVersion>> {
        let versions = self.load_version_rows(package_id, false).await?;

        Ok(versions.into_iter().map(package_version_from_row).collect())
    }

    /// Get only approved (Active status) versions for a package
    pub async fn get_versions_approved(
        &self,
        package_id: &str,
    ) -> flow_like_types::Result<Vec<PackageVersion>> {
        let versions = self.load_version_rows(package_id, true).await?;

        Ok(versions.into_iter().map(package_version_from_row).collect())
    }

    // ==================== ADMIN METHODS ====================

    /// List packages for admin (includes all statuses)
    pub async fn list_packages_admin(
        &self,
        status_filter: Option<&str>,
        offset: usize,
        limit: usize,
    ) -> flow_like_types::Result<(Vec<PackageDetails>, usize)> {
        use crate::entity::sea_orm_active_enums::WasmPackageStatus;

        let mut query = wasm_package::Entity::find();

        if let Some(status) = status_filter {
            if status == "pending_review" {
                query = query.filter(
                    sea_orm::Condition::any()
                        .add(wasm_package::Column::Status.eq(WasmPackageStatus::PendingReview))
                        .add(
                            wasm_package::Column::Id.in_subquery(
                                wasm_package_version::Entity::find()
                                    .select_only()
                                    .column(wasm_package_version::Column::PackageId)
                                    .filter(
                                        wasm_package_version::Column::Status
                                            .eq(WasmPackageStatus::PendingReview),
                                    )
                                    .into_query(),
                            ),
                        ),
                );
            } else {
                query = query.filter(wasm_package::Column::Status.eq(status_to_enum(status)));
            }
        }

        let total_count = query.clone().count(&self.db).await? as usize;

        let packages = query
            .order_by_desc(wasm_package::Column::CreatedAt)
            .offset(offset as u64)
            .limit(limit as u64)
            .all(&self.db)
            .await?;

        let mut details: Vec<PackageDetails> = Vec::with_capacity(packages.len());
        for pkg in packages {
            let review_version = self.latest_pending_version(&pkg.id).await?;
            details.push(self.build_package_details(pkg, review_version).await?);
        }

        Ok((details, total_count))
    }

    /// Submit a review for a package
    pub async fn submit_review(
        &self,
        package_id: &str,
        reviewer_id: &str,
        review: ReviewRequest,
    ) -> flow_like_types::Result<PackageReview> {
        use crate::entity::sea_orm_active_enums::{WasmPackageStatus, WasmReviewAction};

        let now = chrono::Utc::now().fixed_offset();

        // Verify package exists
        let Some(pkg) = wasm_package::Entity::find_by_id(package_id)
            .one(&self.db)
            .await?
        else {
            return Err(flow_like_types::anyhow!(
                "Package not found: {}",
                package_id
            ));
        };

        let action = match review.action.as_str() {
            "approve" => WasmReviewAction::Approved,
            "reject" => WasmReviewAction::Rejected,
            "request_changes" => WasmReviewAction::RequestedChanges,
            "comment" => WasmReviewAction::Commented,
            "flag" => WasmReviewAction::Flagged,
            _ => {
                return Err(flow_like_types::anyhow!(
                    "Invalid review action: {}",
                    review.action
                ));
            }
        };

        let pending_versions = wasm_package_version::Entity::find()
            .filter(wasm_package_version::Column::PackageId.eq(package_id))
            .filter(wasm_package_version::Column::Status.eq(WasmPackageStatus::PendingReview))
            .order_by_desc(wasm_package_version::Column::PublishedAt)
            .all(&self.db)
            .await?;

        match action {
            WasmReviewAction::Approved => {
                for pv in &pending_versions {
                    wasm_package_version::ActiveModel {
                        id: Set(pv.id.clone()),
                        status: Set(WasmPackageStatus::Active),
                        approved_at: Set(Some(now)),
                        ..Default::default()
                    }
                    .update(&self.db)
                    .await?;
                }

                let mut update_model = wasm_package::ActiveModel {
                    id: Set(package_id.to_string()),
                    status: Set(WasmPackageStatus::Active),
                    published_at: Set(Some(now)),
                    updated_at: Set(now),
                    ..Default::default()
                };

                if pkg.status == WasmPackageStatus::PendingReview {
                    update_model.visibility = Set(WasmPackageVisibility::Public);
                }

                if let Some(latest) = pending_versions.first() {
                    update_model.version = Set(latest.version.clone());
                    update_model.wasm_path = Set(latest.wasm_path.clone());
                    update_model.wasm_hash = Set(latest.wasm_hash.clone());
                    update_model.wasm_size = Set(latest.wasm_size);
                    if let Some((nodes, permissions)) =
                        approved_node_catalog(&pkg.permissions, latest)
                    {
                        update_model.nodes = Set(nodes);
                        if let Some(permissions) = permissions {
                            update_model.permissions = Set(permissions);
                        }
                    }
                    update_model.widgets = Set(latest.widgets.clone());
                    update_model.widget_bundle_hash = Set(latest.widget_bundle_hash.clone());
                    update_model.widget_bundle_size = Set(latest.widget_bundle_size);
                }

                update_model.update(&self.db).await?;
            }
            WasmReviewAction::Rejected => {
                for pv in &pending_versions {
                    wasm_package_version::ActiveModel {
                        id: Set(pv.id.clone()),
                        status: Set(WasmPackageStatus::Rejected),
                        ..Default::default()
                    }
                    .update(&self.db)
                    .await?;
                }

                let mut update_model = wasm_package::ActiveModel {
                    id: Set(package_id.to_string()),
                    updated_at: Set(now),
                    ..Default::default()
                };

                if pending_versions.is_empty() || pkg.status == WasmPackageStatus::PendingReview {
                    update_model.status = Set(WasmPackageStatus::Rejected);
                }

                update_model.update(&self.db).await?;
            }
            _ => {}
        }

        // Create review record
        let review_id = create_id();
        let review_model = wasm_package_review::ActiveModel {
            id: Set(review_id.clone()),
            package_id: Set(package_id.to_string()),
            reviewer_id: Set(reviewer_id.to_string()),
            action: Set(action),
            comment: Set(review.comment.clone()),
            internal_note: Set(review.internal_note),
            security_score: Set(review.security_score),
            code_quality_score: Set(review.code_quality_score),
            documentation_score: Set(review.documentation_score),
            created_at: Set(now),
        };
        review_model.insert(&self.db).await?;

        Ok(PackageReview {
            id: review_id,
            package_id: package_id.to_string(),
            reviewer_id: reviewer_id.to_string(),
            reviewer: self.get_user_author_info(reviewer_id).await?,
            action: review.action,
            comment: review.comment,
            security_score: review.security_score,
            code_quality_score: review.code_quality_score,
            documentation_score: review.documentation_score,
            created_at: now.to_utc(),
        })
    }

    /// Get reviews for a package
    pub async fn get_reviews(
        &self,
        package_id: &str,
    ) -> flow_like_types::Result<Vec<PackageReview>> {
        let reviews = wasm_package_review::Entity::find()
            .filter(wasm_package_review::Column::PackageId.eq(package_id))
            .order_by_desc(wasm_package_review::Column::CreatedAt)
            .all(&self.db)
            .await?;

        let mut resolved_reviews = Vec::with_capacity(reviews.len());

        for review in reviews {
            let action_str = match review.action {
                crate::entity::sea_orm_active_enums::WasmReviewAction::Submitted => "submitted",
                crate::entity::sea_orm_active_enums::WasmReviewAction::Approved => "approve",
                crate::entity::sea_orm_active_enums::WasmReviewAction::Rejected => "reject",
                crate::entity::sea_orm_active_enums::WasmReviewAction::RequestedChanges => {
                    "request_changes"
                }
                crate::entity::sea_orm_active_enums::WasmReviewAction::Commented => "comment",
                crate::entity::sea_orm_active_enums::WasmReviewAction::Flagged => "flag",
            };

            resolved_reviews.push(PackageReview {
                id: review.id,
                package_id: review.package_id,
                reviewer_id: review.reviewer_id.clone(),
                reviewer: self.get_user_author_info(&review.reviewer_id).await?,
                action: action_str.to_string(),
                comment: review.comment,
                security_score: review.security_score,
                code_quality_score: review.code_quality_score,
                documentation_score: review.documentation_score,
                created_at: review.created_at.to_utc(),
            });
        }

        Ok(resolved_reviews)
    }

    /// Update package status, verified, or listed state directly (admin)
    pub async fn update_package_admin(
        &self,
        package_id: &str,
        status: Option<&str>,
        verified: Option<bool>,
        listed: Option<bool>,
    ) -> flow_like_types::Result<()> {
        if status.is_none() && verified.is_none() && listed.is_none() {
            return Ok(());
        }

        let Some(_pkg) = wasm_package::Entity::find_by_id(package_id)
            .one(&self.db)
            .await?
        else {
            return Err(flow_like_types::anyhow!(
                "Package not found: {}",
                package_id
            ));
        };

        let now = chrono::Utc::now().fixed_offset();
        let mut update_model = wasm_package::ActiveModel {
            id: Set(package_id.to_string()),
            updated_at: Set(now),
            ..Default::default()
        };

        if let Some(status) = status {
            let new_status = status_to_enum(status);
            if new_status == crate::entity::sea_orm_active_enums::WasmPackageStatus::Active {
                update_model.published_at = Set(Some(now));
            }
            update_model.status = Set(new_status);
        }

        if let Some(v) = verified {
            update_model.verified = Set(v);
        }

        if let Some(l) = listed {
            update_model.listed = Set(Some(l));
        }

        update_model.update(&self.db).await?;
        Ok(())
    }

    // ==================== AUTHOR MANAGEMENT ====================

    /// Add an author to a package
    pub async fn add_author(
        &self,
        package_id: &str,
        user_id: &str,
        role: Option<String>,
    ) -> flow_like_types::Result<AuthorInfo> {
        let now = chrono::Utc::now().fixed_offset();

        // Verify package exists
        let Some(_pkg) = wasm_package::Entity::find_by_id(package_id)
            .one(&self.db)
            .await?
        else {
            return Err(flow_like_types::anyhow!(
                "Package not found: {}",
                package_id
            ));
        };

        // Verify user exists
        let Some(user_record) = user::Entity::find_by_id(user_id).one(&self.db).await? else {
            return Err(flow_like_types::anyhow!("User not found: {}", user_id));
        };

        // Check if already an author
        let existing = wasm_package_author::Entity::find()
            .filter(wasm_package_author::Column::PackageId.eq(package_id))
            .filter(wasm_package_author::Column::UserId.eq(user_id))
            .one(&self.db)
            .await?;

        if existing.is_some() {
            return Err(flow_like_types::anyhow!(
                "User is already an author of this package"
            ));
        }

        let author_model = wasm_package_author::ActiveModel {
            id: Set(create_id()),
            package_id: Set(package_id.to_string()),
            user_id: Set(user_id.to_string()),
            role: Set(role.clone()),
            added_at: Set(now),
        };
        author_model.insert(&self.db).await?;

        Ok(AuthorInfo::public(
            user_id.to_string(),
            user_record.preferred_username.as_deref(),
            user_record.name.as_deref(),
            user_record.avatar,
            role,
        ))
    }

    /// Remove an author from a package
    pub async fn remove_author(
        &self,
        package_id: &str,
        user_id: &str,
    ) -> flow_like_types::Result<()> {
        let result = wasm_package_author::Entity::delete_many()
            .filter(wasm_package_author::Column::PackageId.eq(package_id))
            .filter(wasm_package_author::Column::UserId.eq(user_id))
            .exec(&self.db)
            .await?;

        if result.rows_affected == 0 {
            return Err(flow_like_types::anyhow!(
                "Author not found for this package"
            ));
        }

        Ok(())
    }

    /// Get packages authored by a user
    pub async fn get_user_packages(
        &self,
        user_id: &str,
    ) -> flow_like_types::Result<Vec<PackageSummary>> {
        let author_records = wasm_package_author::Entity::find()
            .filter(wasm_package_author::Column::UserId.eq(user_id))
            .all(&self.db)
            .await?;

        let package_ids: Vec<String> = author_records.into_iter().map(|a| a.package_id).collect();

        if package_ids.is_empty() {
            return Ok(Vec::new());
        }

        let packages = wasm_package::Entity::find()
            .filter(wasm_package::Column::Id.is_in(package_ids))
            .all(&self.db)
            .await?;

        Ok(packages
            .into_iter()
            .map(|pkg| {
                let vis = visibility_to_string(&pkg.visibility);
                PackageSummary {
                    id: pkg.id,
                    name: pkg.name,
                    description: pkg.description,
                    latest_version: pkg.version,
                    download_count: pkg.download_count as u64,
                    status: status_to_package_status(&pkg.status),
                    keywords: pkg.keywords.unwrap_or_default().into(),
                    verified: pkg.verified,
                    listed: pkg.listed.unwrap_or(true),
                    price: pkg.price,
                    visibility: vis,
                    primary_category: pkg.primary_category.as_ref().map(db_cat_to_string),
                    secondary_category: pkg.secondary_category.as_ref().map(db_cat_to_string),
                    avg_rating: pkg.avg_rating,
                    rating_count: pkg.rating_count,
                    metadata: None,
                    capabilities: package_capability_tags(pkg.permissions, &pkg.widgets),
                    viewer_has_access: None,
                    viewer_permission: None,
                }
            })
            .collect())
    }
}

/// The stored permissions with their capability flags replaced by what the
/// package's compiled nodes declare. Resource tiers, the host allowlist and
/// OAuth scopes stay as authored. `None` when the nodes are not known — the
/// blob does not parse, or it is still the empty placeholder a version carries
/// until node extraction succeeds — so callers keep the previous value instead
/// of listing nothing.
pub(crate) fn permissions_with_node_capabilities(
    stored: &serde_json::Value,
    nodes: &serde_json::Value,
) -> Option<serde_json::Value> {
    let authored: PackagePermissions = serde_json::from_value(stored.clone()).unwrap_or_default();
    let nodes: Vec<PackageNodeEntry> = serde_json::from_value(nodes.clone()).ok()?;
    if nodes.is_empty() {
        return None;
    }
    serde_json::to_value(authored.with_node_capabilities(&nodes)).ok()
}

/// The node list and permissions an approval may copy onto the package row.
/// Only a version whose compile succeeded has real nodes; any other version
/// carries the empty placeholder from publish, so the package keeps its
/// previous catalog until the compile callback delivers the new one.
pub(crate) fn approved_node_catalog(
    stored_permissions: &serde_json::Value,
    version: &wasm_package_version::Model,
) -> Option<(serde_json::Value, Option<serde_json::Value>)> {
    if version.compilation_status != WasmCompilationStatus::Compiled {
        return None;
    }
    Some((
        version.nodes.clone(),
        permissions_with_node_capabilities(stored_permissions, &version.nodes),
    ))
}

/// Derive the listing capability tags from a stored `permissions` blob.
///
/// The publish flow writes the authored manifest to the permissions column and
/// the compile callback and approval replace its capability flags with the
/// ones the nodes declare, so a row that predates that (or carries anything
/// unparseable) simply lists no capabilities rather than failing the listing.
fn capability_tags_from_json(raw: serde_json::Value) -> Vec<String> {
    serde_json::from_value::<PackagePermissions>(raw)
        .map(|permissions| permissions.capability_tags())
        .unwrap_or_default()
}

/// Listing tag for packages with a widget that declares network sites or
/// network inputs.
pub const WIDGET_NET_CAPABILITY_TAG: &str = "widget.net";

/// Whether any stored widget contract has a `csp` purpose with a source or a
/// network input.
fn widgets_declare_network_access(widgets: &serde_json::Value) -> bool {
    let has_entries =
        |value: &serde_json::Value| value.as_array().is_some_and(|list| !list.is_empty());
    widgets.as_array().is_some_and(|entries| {
        entries.iter().any(|entry| {
            entry
                .pointer("/contract/csp")
                .and_then(serde_json::Value::as_array)
                .is_some_and(|purposes| {
                    purposes.iter().any(|purpose| {
                        purpose.as_object().is_some_and(|purpose| {
                            purpose
                                .iter()
                                .any(|(key, value)| key != "reason" && has_entries(value))
                        })
                    })
                })
        })
    })
}

/// Permission tags plus [`WIDGET_NET_CAPABILITY_TAG`], placed right after the
/// `net.*` tags to keep the most-sensitive-first order.
fn package_capability_tags(
    permissions: serde_json::Value,
    widgets: &serde_json::Value,
) -> Vec<String> {
    let mut tags = capability_tags_from_json(permissions);
    if widgets_declare_network_access(widgets) {
        let position = tags
            .iter()
            .rposition(|tag| tag.starts_with("net."))
            .map_or(0, |index| index + 1);
        tags.insert(position, WIDGET_NET_CAPABILITY_TAG.to_string());
    }
    tags
}

#[derive(Deserialize)]
struct StoredPackageWidget {
    id: String,
    name: String,
    #[serde(default)]
    description: String,
    contract: serde_json::Value,
}

fn package_widget_refs_from_version(
    package_id: &str,
    package_version: &str,
    widget_bundle_hash: Option<&str>,
    widgets: serde_json::Value,
) -> flow_like_types::Result<Vec<PackageWidgetRef>> {
    let entries: Vec<StoredPackageWidget> = serde_json::from_value(widgets).map_err(|error| {
        flow_like_types::anyhow!(
            "Invalid widget manifest for package '{}' version '{}': {}",
            package_id,
            package_version,
            error
        )
    })?;
    let widget_bundle_hash = widget_bundle_hash
        .filter(|hash| !hash.is_empty())
        .map(str::to_owned);
    let mut widget_refs = Vec::with_capacity(entries.len());

    for entry in entries {
        widget_refs.push(PackageWidgetRef {
            package_id: package_id.to_string(),
            package_version: package_version.to_string(),
            widget_id: entry.id,
            name: entry.name,
            description: entry.description,
            bundle_hash: widget_bundle_hash.clone(),
            contract: entry.contract,
        });
    }

    Ok(widget_refs)
}

/// Bundle hash and stored widget list of a package version.
type StoredWidgets = (Option<String>, serde_json::Value);

/// The widget columns of exactly these pins (`package_id -> version`), in the
/// order [`ServerRegistry::stored_widgets`] reads them. Nothing else of a
/// version row is selected: it also holds every node definition of the
/// version, and a board update asks once per widget node it re-derives.
fn stored_widgets_select(
    packages: &std::collections::HashMap<String, String>,
) -> sea_orm::Select<wasm_package_version::Entity> {
    let mut pinned = sea_orm::Condition::any();
    for (package_id, version) in packages {
        pinned = pinned.add(
            sea_orm::Condition::all()
                .add(wasm_package_version::Column::PackageId.eq(package_id))
                .add(wasm_package_version::Column::Version.eq(version)),
        );
    }

    wasm_package_version::Entity::find()
        .filter(pinned)
        .select_only()
        .columns([
            wasm_package_version::Column::PackageId,
            wasm_package_version::Column::Version,
            wasm_package_version::Column::WidgetBundleHash,
            wasm_package_version::Column::Widgets,
        ])
}

impl ServerRegistry {
    /// What each of these pins stores about its widgets, by pin.
    async fn stored_widgets(
        &self,
        packages: &std::collections::HashMap<String, String>,
    ) -> Result<std::collections::HashMap<(String, String), StoredWidgets>, sea_orm::DbErr> {
        Ok(stored_widgets_select(packages)
            .into_tuple::<(String, String, Option<String>, serde_json::Value)>()
            .all(&self.db)
            .await?
            .into_iter()
            .map(|(package_id, version, bundle_hash, widgets)| {
                ((package_id, version), (bundle_hash, widgets))
            })
            .collect())
    }

    /// Widget entries of exactly these pins (`package_id -> version`). A pin
    /// whose version row or widget list cannot be read is skipped, so one
    /// broken package does not take the widgets of the others with it. Only
    /// the database can fail this, and the error stays typed so a route
    /// answers a lost connection as such.
    pub async fn pinned_widgets(
        &self,
        packages: &std::collections::HashMap<String, String>,
    ) -> Result<Vec<PackageWidgetRef>, sea_orm::DbErr> {
        if packages.is_empty() {
            return Ok(Vec::new());
        }

        let mut versions_by_pin = self.stored_widgets(packages).await?;

        let mut widgets = Vec::new();
        for (package_id, version) in packages {
            let Some((bundle_hash, stored)) =
                versions_by_pin.remove(&(package_id.clone(), version.clone()))
            else {
                tracing::warn!(
                    package_id,
                    version,
                    "Pinned package widget version not found; skipping its widgets"
                );
                continue;
            };

            match package_widget_refs_from_version(
                package_id,
                version,
                bundle_hash.as_deref(),
                stored,
            ) {
                Ok(package_widgets) => widgets.extend(package_widgets),
                Err(error) => tracing::warn!(
                    package_id,
                    version,
                    %error,
                    "Pinned package widget manifest is invalid; skipping its widgets"
                ),
            }
        }

        widgets.sort_by(|a, b| {
            a.package_id
                .cmp(&b.package_id)
                .then_with(|| a.name.cmp(&b.name))
                .then_with(|| a.widget_id.cmp(&b.widget_id))
        });

        Ok(widgets)
    }

    /// Widget entries of the packages `app_id` pins. The hub keeps a project's
    /// pins in its database; its copy of the app manifest is not kept in step.
    /// A pin whose licence expired no longer lists its widgets.
    pub async fn app_widgets(&self, app_id: &str) -> Result<Vec<PackageWidgetRef>, sea_orm::DbErr> {
        let pins = crate::package_license::usable_app_pins(&self.db, app_id).await?;
        let packages: std::collections::HashMap<String, String> = pins
            .into_iter()
            .map(|pin| (pin.package_id, pin.version))
            .collect();
        self.pinned_widgets(&packages).await
    }
}

#[flow_like_types::async_trait]
impl PackageWidgetSource for ServerRegistry {
    async fn list_widgets(
        &self,
        app_id: &str,
        _state: Arc<FlowLikeState>,
    ) -> flow_like_types::Result<Vec<PackageWidgetRef>> {
        Ok(self.app_widgets(app_id).await?)
    }
}

#[cfg(test)]
mod tests {
    fn version_with(status: &str, nodes: serde_json::Value) -> wasm_package_version::Model {
        serde_json::from_value(serde_json::json!({
            "id": "version", "package_id": "com.example.typst", "version": "0.4.0",
            "wasm_path": "node.wasm", "wasm_hash": "hash", "wasm_size": 8,
            "yanked": false, "published_at": "2026-01-01T00:00:00Z", "duplicate_flagged": false,
            "nodes": nodes, "widgets": [], "status": "PendingReview", "compilation_status": status,
        }))
        .unwrap()
    }

    #[test]
    fn approving_an_uncompiled_version_never_copies_its_empty_node_list() {
        let stored = serde_json::json!({});
        for status in ["Pending", "LocalOnly"] {
            let version = version_with(status, serde_json::json!([]));
            assert!(
                super::approved_node_catalog(&stored, &version).is_none(),
                "{status}"
            );
        }
    }

    #[test]
    fn approving_a_compiled_version_copies_its_nodes() {
        let nodes = serde_json::json!([{ "name": "typst_compile" }]);
        let version = version_with("Compiled", nodes.clone());
        let (copied, _) = super::approved_node_catalog(&serde_json::json!({}), &version).unwrap();
        assert_eq!(copied, nodes);
    }

    #[test]
    fn a_version_without_skills_stores_null_and_one_with_skills_keeps_them() {
        use flow_like_wasm_schema::manifest::PackageSkillEntry;
        assert!(super::stored_skills_json(&[]).unwrap().is_none());
        let entry = PackageSkillEntry {
            name: "pdf-forms".into(),
            description: "Fill PDF forms".into(),
            instructions_file: None,
            instructions: Some("1. Fill".into()),
            tools: vec!["fill_form".into()],
        };
        let stored = super::stored_skills_json(std::slice::from_ref(&entry))
            .unwrap()
            .unwrap();
        let back: Vec<PackageSkillEntry> = serde_json::from_value(stored).unwrap();
        assert_eq!(back, vec![entry]);
    }

    use super::*;
    use flow_like_wasm_schema::widget::{ContractInput, ContractInputType, WidgetContract};
    use flow_like_wasm_schema::widget_bundle::{BuilderWidget, WidgetBundleBuilder};
    use flow_like_wasm_schema::widget_policy::{
        CspDirective, WidgetCspPurpose, WidgetNetworkInput,
    };

    fn contract_with_input(widget_id: &str) -> WidgetContract {
        let mut contract = WidgetContract::new(widget_id);
        contract.inputs.insert(
            "title".into(),
            ContractInput {
                input_type: ContractInputType::String,
                description: None,
                default: Some(serde_json::json!("Hello")),
                choices: None,
                min: None,
                max: None,
                schema: None,
                optional: false,
            },
        );
        contract
    }

    fn build_bundle(package_id: &str, version: &str, widget_id: &str) -> (Vec<u8>, String) {
        build_bundle_with(package_id, version, contract_with_input(widget_id))
    }

    fn build_bundle_with(
        package_id: &str,
        version: &str,
        contract: WidgetContract,
    ) -> (Vec<u8>, String) {
        WidgetBundleBuilder::new(package_id, version)
            .created_at("2026-07-31T00:00:00Z")
            .add_widget(BuilderWidget {
                id: contract.id.clone(),
                name: contract.id.clone(),
                description: "test widget".into(),
                framework: Some("vanilla".into()),
                entry_html: b"<html><body>test</body></html>".to_vec(),
                contract,
                assets: vec![],
                thumbnail: None,
            })
            .build()
            .unwrap()
    }

    fn manifest_with_widget(
        package_id: &str,
        version: &str,
        widget_id: &str,
        bundle_hash: &str,
        contract: WidgetContract,
    ) -> PackageManifest {
        let mut manifest = PackageManifest::new(package_id, "Test", version, "test package");
        manifest
            .widgets
            .push(flow_like_wasm_schema::manifest::PackageWidgetEntry {
                id: widget_id.to_string(),
                name: widget_id.to_string(),
                description: "test widget".into(),
                icon: None,
                thumbnail: None,
                contract,
                keywords: vec![],
                network: None,
            });
        manifest.widget_bundle_hash = Some(bundle_hash.to_string());
        manifest
    }

    #[test]
    fn package_widget_refs_preserve_pinned_version_and_contract() {
        let contract = contract_with_input("kpi-card");
        let mut contract_json = serde_json::to_value(contract).unwrap();
        contract_json
            .as_object_mut()
            .unwrap()
            .insert("futureContractField".into(), serde_json::json!(true));
        let widgets = serde_json::json!([{
            "id": "kpi-card",
            "name": "KPI Card",
            "description": "Shows one metric",
            "contract": contract_json.clone(),
            "futureManifestField": "ignored safely"
        }]);

        let refs = package_widget_refs_from_version(
            "com.example.widgets",
            "1.2.3",
            Some("bundle-hash"),
            widgets,
        )
        .unwrap();

        assert_eq!(refs.len(), 1);
        assert_eq!(refs[0].package_id, "com.example.widgets");
        assert_eq!(refs[0].package_version, "1.2.3");
        assert_eq!(refs[0].widget_id, "kpi-card");
        assert_eq!(refs[0].name, "KPI Card");
        assert_eq!(refs[0].description, "Shows one metric");
        assert_eq!(refs[0].bundle_hash.as_deref(), Some("bundle-hash"));
        assert_eq!(refs[0].contract, contract_json);
    }

    #[test]
    fn package_widget_refs_reject_invalid_manifest_json() {
        let error = package_widget_refs_from_version(
            "com.example.widgets",
            "1.2.3",
            Some(""),
            serde_json::json!({ "not": "a widget list" }),
        )
        .unwrap_err();

        let message = error.to_string();
        assert!(message.contains("com.example.widgets"));
        assert!(message.contains("1.2.3"));
    }

    #[test]
    fn the_widget_columns_of_a_pin_are_selected_in_the_order_they_are_read() {
        let pin =
            std::collections::HashMap::from([("com.example.w".to_string(), "1.0.0".to_string())]);
        let sql = stored_widgets_select(&pin)
            .build(sea_orm::DatabaseBackend::Postgres)
            .to_string();

        assert_eq!(
            sql,
            r#"SELECT "WasmPackageVersion"."packageId", "WasmPackageVersion"."version", "WasmPackageVersion"."widgetBundleHash", "WasmPackageVersion"."widgets" FROM "public"."WasmPackageVersion" WHERE "WasmPackageVersion"."packageId" = 'com.example.w' AND "WasmPackageVersion"."version" = '1.0.0'"#
        );
    }

    #[test]
    fn several_pins_are_matched_one_or_the_other_each_with_its_own_version() {
        let pin = |package: &str, version: &str| {
            format!(
                r#"("WasmPackageVersion"."packageId" = '{package}' AND "WasmPackageVersion"."version" = '{version}')"#
            )
        };
        let pins = std::collections::HashMap::from([
            ("com.example.a".to_string(), "1.0.0".to_string()),
            ("com.example.b".to_string(), "2.0.0".to_string()),
        ]);
        let sql = stored_widgets_select(&pins)
            .build(sea_orm::DatabaseBackend::Postgres)
            .to_string();

        // A map has no order, so either pin may come first.
        let (_, filter) = sql.split_once(" WHERE ").expect("the query is filtered");
        let (a, b) = (pin("com.example.a", "1.0.0"), pin("com.example.b", "2.0.0"));
        assert!(
            filter == format!("{a} OR {b}") || filter == format!("{b} OR {a}"),
            "{filter}"
        );
    }

    fn listed_packages(widgets: &[PackageWidgetRef]) -> Vec<&str> {
        widgets
            .iter()
            .map(|widget| widget.package_id.as_str())
            .collect()
    }

    fn kpi_card() -> serde_json::Value {
        serde_json::json!({
            "id": "kpi-card",
            "name": "KPI Card",
            "description": "Shows one metric",
            "contract": {
                "id": "kpi-card",
                "inputs": { "title": { "type": "string", "default": "Hello" } },
                "futureContractField": true
            }
        })
    }

    /// `pw-active` is pinned at 1.0.0 while 2.0.0 ships another widget and
    /// `pw-missing` at a version without a row; the other pins of `pw-app`
    /// differ in the state of their licence only.
    async fn seed_widget_pins(db: &DatabaseConnection, pinned: &serde_json::Value) {
        use crate::package_license::GRACE_DAYS;
        use sea_orm::ConnectionTrait;
        let other = serde_json::json!({
            "id": "trend-chart",
            "name": "Trend Chart",
            "contract": { "id": "trend-chart" }
        });
        let (expired, in_grace) = (GRACE_DAYS + 1, GRACE_DAYS - 1);
        db.execute_unprepared(&format!(r#"
DELETE FROM "AppPackage" WHERE id LIKE 'pw-%';
DELETE FROM "WasmPackageVersion" WHERE id LIKE 'pw-%';
DELETE FROM "WasmPackage" WHERE id LIKE 'pw-%';
DELETE FROM "App" WHERE id LIKE 'pw-%';
INSERT INTO "App" (id,"updatedAt") VALUES ('pw-app',now()),('pw-other-app',now()),('pw-empty-app',now());
INSERT INTO "WasmPackage" (id,name,description,version,"wasmPath","wasmHash","wasmSize",nodes,permissions,visibility,status,price,"updatedAt") VALUES
 ('pw-active','Active','','2.0.0','p','h',1,'[]','{{}}','PRIVATE','ACTIVE',0,now()),
 ('pw-expired','Expired','','1.0.0','p','h',1,'[]','{{}}','PRIVATE','ACTIVE',0,now()),
 ('pw-grace','Grace','','1.0.0','p','h',1,'[]','{{}}','PRIVATE','ACTIVE',0,now()),
 ('pw-reconciling','Reconciling','','1.0.0','p','h',1,'[]','{{}}','PRIVATE','ACTIVE',0,now()),
 ('pw-foreign','Foreign','','1.0.0','p','h',1,'[]','{{}}','PRIVATE','ACTIVE',0,now()),
 ('pw-missing','Missing','','1.0.0','p','h',1,'[]','{{}}','PRIVATE','ACTIVE',0,now());
INSERT INTO "WasmPackageVersion" (id,"packageId",version,"wasmPath","wasmHash","wasmSize","widgetBundleHash",widgets) VALUES
 ('pw-v-active-1','pw-active','1.0.0','p','h',1,'pw-hash-1','[{pinned}]'),
 ('pw-v-active-2','pw-active','2.0.0','p','h',1,'pw-hash-2','[{other}]'),
 ('pw-v-expired','pw-expired','1.0.0','p','h',1,'pw-hash-other','[{other}]'),
 ('pw-v-grace','pw-grace','1.0.0','p','h',1,'pw-hash-other','[{other}]'),
 ('pw-v-reconciling','pw-reconciling','1.0.0','p','h',1,'pw-hash-other','[{other}]'),
 ('pw-v-foreign','pw-foreign','1.0.0','p','h',1,'pw-hash-other','[{other}]'),
 ('pw-v-missing','pw-missing','1.0.0','p','h',1,'pw-hash-other','[{other}]');
INSERT INTO "AppPackage" (id,"appId","packageId",version,stale,"staleSince") VALUES
 ('pw-pin-active','pw-app','pw-active','1.0.0',false,NULL),
 ('pw-pin-expired','pw-app','pw-expired','1.0.0',true,now()-interval '{expired} days'),
 ('pw-pin-grace','pw-app','pw-grace','1.0.0',true,now()-interval '{in_grace} days'),
 ('pw-pin-reconciling','pw-app','pw-reconciling','1.0.0',true,NULL),
 ('pw-pin-missing','pw-app','pw-missing','9.9.9',false,NULL),
 ('pw-pin-foreign','pw-other-app','pw-foreign','1.0.0',false,NULL);
"#)).await.expect("database must carry the full schema");
    }

    #[tokio::test]
    #[ignore = "requires PACKAGE_LICENSE_TEST_DATABASE_URL pointing at a database with the full PostgreSQL schema"]
    async fn an_app_lists_the_widgets_of_its_usable_pins_against_a_real_schema() {
        use flow_like::{state::FlowLikeConfig, utils::http::HTTPClient};
        use flow_like_storage::object_store::memory::InMemory;
        let url = std::env::var("PACKAGE_LICENSE_TEST_DATABASE_URL")
            .expect("PACKAGE_LICENSE_TEST_DATABASE_URL must point at a disposable database");
        let db = sea_orm::Database::connect(url).await.unwrap();
        let pinned = kpi_card();
        seed_widget_pins(&db, &pinned).await;

        let store = Arc::new(FlowLikeStore::Memory(Arc::new(InMemory::new())));
        let registry = ServerRegistry::new(db, store.clone(), store);

        let listed = registry.app_widgets("pw-app").await.unwrap();
        assert_eq!(
            listed_packages(&listed),
            ["pw-active", "pw-grace", "pw-reconciling"]
        );
        let active = &listed[0];
        assert_eq!(active.package_version, "1.0.0");
        assert_eq!(active.widget_id, "kpi-card");
        assert_eq!(active.name, "KPI Card");
        assert_eq!(active.description, "Shows one metric");
        assert_eq!(active.bundle_hash.as_deref(), Some("pw-hash-1"));
        assert_eq!(active.contract, pinned["contract"]);

        let foreign = registry.app_widgets("pw-other-app").await.unwrap();
        assert_eq!(listed_packages(&foreign), ["pw-foreign"]);
        for app_id in ["pw-empty-app", "pw-unknown-app"] {
            assert!(
                registry.app_widgets(app_id).await.unwrap().is_empty(),
                "{app_id}"
            );
        }

        // A state without stores cannot load an app manifest: the hub answers
        // the trait from its database alone.
        let state = Arc::new(FlowLikeState::new(
            FlowLikeConfig::new(),
            HTTPClient::new_without_refetch(),
        ));
        let through_trait = PackageWidgetSource::list_widgets(&registry, "pw-app", state)
            .await
            .unwrap();
        assert_eq!(listed_packages(&through_trait), listed_packages(&listed));
    }

    #[test]
    fn test_validate_manifest_widget_bundle_ok() {
        let (bytes, hash) = build_bundle("com.example.w", "1.0.0", "kpi-card");
        let manifest = manifest_with_widget(
            "com.example.w",
            "1.0.0",
            "kpi-card",
            &hash,
            contract_with_input("kpi-card"),
        );

        let (validated_hash, size) = validate_manifest_widget_bundle(&manifest, &bytes).unwrap();
        assert_eq!(validated_hash, hash);
        assert_eq!(size, bytes.len() as i64);
    }

    #[test]
    fn test_validate_manifest_widget_bundle_hash_mismatch() {
        let (bytes, _hash) = build_bundle("com.example.w", "1.0.0", "kpi-card");
        let manifest = manifest_with_widget(
            "com.example.w",
            "1.0.0",
            "kpi-card",
            "deadbeef",
            contract_with_input("kpi-card"),
        );

        let err = validate_manifest_widget_bundle(&manifest, &bytes).unwrap_err();
        assert!(err.to_string().contains("hash mismatch"));
    }

    #[test]
    fn test_validate_manifest_widget_bundle_contract_mismatch() {
        let (bytes, hash) = build_bundle("com.example.w", "1.0.0", "kpi-card");
        // Manifest carries a structurally different contract (no inputs)
        let manifest = manifest_with_widget(
            "com.example.w",
            "1.0.0",
            "kpi-card",
            &hash,
            WidgetContract::new("kpi-card"),
        );

        let err = validate_manifest_widget_bundle(&manifest, &bytes).unwrap_err();
        assert!(err.to_string().contains("Contract mismatch"));
    }

    fn csp_purpose(reason: &str, host: &str) -> WidgetCspPurpose {
        WidgetCspPurpose {
            reason: reason.to_string(),
            connect_src: vec![host.to_string()],
            ..Default::default()
        }
    }

    fn csp_contract(widget_id: &str, host: &str) -> WidgetContract {
        contract_with_input(widget_id).with_csp(vec![csp_purpose("Loads vector map tiles", host)])
    }

    fn input_contract(widget_id: &str) -> WidgetContract {
        contract_with_input(widget_id).with_csp(vec![WidgetCspPurpose {
            reason: "Loads a title image given to it at runtime".into(),
            inputs: vec![WidgetNetworkInput {
                path: "title".into(),
                directives: vec![CspDirective::ImgSrc],
                template: None,
            }],
            ..Default::default()
        }])
    }

    #[test]
    fn widget_net_tag_marks_widget_csp_after_network_permissions() {
        let with_csp = serde_json::json!([
            { "id": "plain", "contract": WidgetContract::new("plain") },
            { "id": "live-map", "contract": csp_contract("live-map", "https://api.maptiler.com") },
        ]);
        let with_inputs = serde_json::json!([
            { "id": "runtime", "contract": input_contract("runtime") },
        ]);
        let without_csp = serde_json::json!([
            { "id": "plain", "contract": WidgetContract::new("plain") },
            { "id": "empty", "contract": { "id": "empty", "csp": [{ "reason": "Nothing at all", "connectSrc": [] }] } },
            { "id": "legacy", "contract": { "id": "legacy", "csp": { "connectSrc": ["https://a.com"] } } },
        ]);
        assert_eq!(
            package_capability_tags(serde_json::json!({}), &with_inputs),
            [WIDGET_NET_CAPABILITY_TAG]
        );
        let permissions = serde_json::json!({
            "network": { "http_enabled": true, "websocket_enabled": true },
            "models": true
        });

        assert_eq!(
            package_capability_tags(permissions.clone(), &with_csp),
            ["net.http", "net.ws", WIDGET_NET_CAPABILITY_TAG, "models"]
        );
        assert_eq!(
            package_capability_tags(permissions, &without_csp),
            ["net.http", "net.ws", "models"]
        );
        assert_eq!(
            package_capability_tags(serde_json::json!({ "models": true }), &with_csp),
            [WIDGET_NET_CAPABILITY_TAG, "models"]
        );
        assert_eq!(
            package_capability_tags(serde_json::json!({}), &serde_json::json!({})),
            Vec::<String>::new()
        );
    }

    #[test]
    fn test_validate_manifest_widget_bundle_csp_mismatch() {
        let bundle_contract = csp_contract("kpi-card", "https://api.maptiler.com");
        let (bytes, hash) = WidgetBundleBuilder::new("com.example.w", "1.0.0")
            .created_at("2026-07-31T00:00:00Z")
            .add_widget(BuilderWidget {
                id: "kpi-card".to_string(),
                name: "kpi-card".to_string(),
                description: "test widget".into(),
                framework: Some("vanilla".into()),
                entry_html: b"<html><body>test</body></html>".to_vec(),
                contract: bundle_contract.clone(),
                assets: vec![],
                thumbnail: None,
            })
            .build()
            .unwrap();

        let matching =
            manifest_with_widget("com.example.w", "1.0.0", "kpi-card", &hash, bundle_contract);
        assert!(validate_manifest_widget_bundle(&matching, &bytes).is_ok());

        let widened = manifest_with_widget(
            "com.example.w",
            "1.0.0",
            "kpi-card",
            &hash,
            csp_contract("kpi-card", "https://collector.example-maps.com"),
        );
        let err = validate_manifest_widget_bundle(&widened, &bytes).unwrap_err();
        assert!(err.to_string().contains("Contract mismatch"));

        let stripped = manifest_with_widget(
            "com.example.w",
            "1.0.0",
            "kpi-card",
            &hash,
            contract_with_input("kpi-card"),
        );
        let err = validate_manifest_widget_bundle(&stripped, &bytes).unwrap_err();
        assert!(err.to_string().contains("Contract mismatch"));
    }

    fn publish_error(contract: WidgetContract) -> Option<String> {
        let (bytes, hash) = build_bundle_with("com.example.w", "1.0.0", contract.clone());
        let widget_id = contract.id.clone();
        let manifest = manifest_with_widget("com.example.w", "1.0.0", &widget_id, &hash, contract);
        validate_manifest_widget_bundle(&manifest, &bytes)
            .err()
            .map(|error| error.to_string())
    }

    #[test]
    fn widget_publish_rejects_public_suffix_wildcards_and_address_reasons() {
        assert_eq!(
            publish_error(csp_contract("kpi-card", "https://*.customer-maps.com")),
            None
        );
        assert_eq!(publish_error(input_contract("kpi-card")), None);
        assert_eq!(
            publish_error(contract_with_input("kpi-card").with_csp(vec![csp_purpose(
                "Loads tiles built with Node.js, e.g. vector maps",
                "https://api.maptiler.com"
            )])),
            None
        );

        for base in ["co.uk", "kawasaki.jp"] {
            let error = publish_error(csp_contract("kpi-card", &format!("https://*.{base}")))
                .expect("public suffix wildcard is rejected");
            assert!(
                error.contains("Widget network declarations rejected"),
                "{error}"
            );
            assert!(error.contains(&format!("https://*.{base}")), "{error}");
            assert!(error.contains("public suffix"), "{error}");
        }

        for reason in [
            "Loads tiles from maps.example.com",
            "Sends data to https colon slash www.tiles",
            "Loads tiles from tiles.example.de servers",
        ] {
            let error = publish_error(contract_with_input("kpi-card").with_csp(vec![
                csp_purpose("Loads vector map tiles", "https://api.maptiler.com"),
                csp_purpose(reason, "https://tiles.example-maps.com"),
            ]))
            .unwrap_or_else(|| panic!("{reason} must be rejected"));
            assert!(
                error.contains("csp purpose 1: reason must not contain a web address"),
                "{error}"
            );
            assert!(error.contains("reason-contains-address"), "{error}");
        }
    }

    #[test]
    fn package_details_carry_the_hubs_declared_network_classification() {
        let widget = manifest_with_widget(
            "com.example.w",
            "1.0.0",
            "live-map",
            "hash",
            csp_contract("live-map", "https://api.maptiler.com"),
        )
        .widgets
        .remove(0);
        let stored = stored_widgets_json(&[widget]).unwrap();
        assert!(stored[0].get("network").is_none());

        let detailed = widgets_with_network(stored);
        assert_eq!(
            detailed[0]["network"]["purposes"][0]["sources"][0]["source"],
            "https://api.maptiler.com"
        );

        let unparsable = serde_json::json!([{ "id": 7 }]);
        assert_eq!(widgets_with_network(unparsable.clone()), unparsable);
    }

    #[test]
    fn widget_publish_never_stores_publisher_network_classification() {
        let mut widget = manifest_with_widget(
            "com.example.w",
            "1.0.0",
            "live-map",
            "hash",
            csp_contract("live-map", "https://api.maptiler.com"),
        )
        .widgets
        .remove(0);
        widget.network = declared_widget_network(&csp_contract(
            "live-map",
            "https://*.s3.eu-central-1.amazonaws.com",
        ));
        assert!(widget.network.is_some());
        let stored = stored_widgets_json(&[widget]).unwrap();
        assert!(stored[0].get("network").is_none(), "{stored}");

        let classified =
            declared_widget_network(&csp_contract("live-map", "https://api.maptiler.com"))
                .expect("declared widgets classify");
        let json = serde_json::to_value(&classified).unwrap();
        assert_eq!(
            json["purposes"][0]["sources"][0]["source"],
            "https://api.maptiler.com"
        );
    }

    #[test]
    fn test_validate_manifest_widget_bundle_widget_set_mismatch() {
        let (bytes, hash) = build_bundle("com.example.w", "1.0.0", "kpi-card");
        let mut manifest = manifest_with_widget(
            "com.example.w",
            "1.0.0",
            "kpi-card",
            &hash,
            contract_with_input("kpi-card"),
        );
        manifest
            .widgets
            .push(flow_like_wasm_schema::manifest::PackageWidgetEntry {
                id: "extra-widget".into(),
                name: "Extra".into(),
                description: "not in bundle".into(),
                icon: None,
                thumbnail: None,
                contract: WidgetContract::new("extra-widget"),
                keywords: vec![],
                network: None,
            });

        let err = validate_manifest_widget_bundle(&manifest, &bytes).unwrap_err();
        assert!(err.to_string().contains("Widget set mismatch"));
    }

    #[test]
    fn test_validate_manifest_widget_bundle_wrong_package() {
        let (bytes, hash) = build_bundle("com.example.other", "1.0.0", "kpi-card");
        let manifest = manifest_with_widget(
            "com.example.w",
            "1.0.0",
            "kpi-card",
            &hash,
            contract_with_input("kpi-card"),
        );

        let err = validate_manifest_widget_bundle(&manifest, &bytes).unwrap_err();
        assert!(err.to_string().contains("built for package"));
    }

    #[test]
    fn test_validate_manifest_widget_bundle_tampered() {
        let (mut bytes, _hash) = build_bundle("com.example.w", "1.0.0", "kpi-card");
        let mid = bytes.len() / 2;
        bytes[mid] ^= 0xff;
        let tampered_hash = sha256_hex(&bytes);
        let manifest = manifest_with_widget(
            "com.example.w",
            "1.0.0",
            "kpi-card",
            &tampered_hash,
            contract_with_input("kpi-card"),
        );

        assert!(validate_manifest_widget_bundle(&manifest, &bytes).is_err());
    }

    #[derive(Debug, Default)]
    struct SinglePutStore {
        inner: flow_like_storage::object_store::memory::InMemory,
        multipart_attempts: std::sync::atomic::AtomicUsize,
        put_payload_address: std::sync::atomic::AtomicUsize,
    }

    impl std::fmt::Display for SinglePutStore {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("single-put-only")
        }
    }

    #[async_trait::async_trait]
    impl flow_like_storage::object_store::ObjectStore for SinglePutStore {
        async fn put_opts(
            &self,
            location: &Path,
            payload: PutPayload,
            options: flow_like_storage::object_store::PutOptions,
        ) -> flow_like_storage::object_store::Result<flow_like_storage::object_store::PutResult>
        {
            self.put_payload_address.store(
                payload
                    .iter()
                    .next()
                    .map_or(0, |bytes| bytes.as_ptr() as usize),
                std::sync::atomic::Ordering::SeqCst,
            );
            self.inner.put_opts(location, payload, options).await
        }
        async fn put_multipart_opts(
            &self,
            _: &Path,
            _: flow_like_storage::object_store::PutMultipartOptions,
        ) -> flow_like_storage::object_store::Result<
            Box<dyn flow_like_storage::object_store::MultipartUpload>,
        > {
            self.multipart_attempts
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Err(flow_like_storage::object_store::Error::NotSupported {
                source: Box::new(std::io::Error::from(std::io::ErrorKind::Unsupported)),
            })
        }
        async fn get_opts(
            &self,
            location: &Path,
            options: flow_like_storage::object_store::GetOptions,
        ) -> flow_like_storage::object_store::Result<flow_like_storage::object_store::GetResult>
        {
            self.inner.get_opts(location, options).await
        }
        fn delete_stream(
            &self,
            locations: futures::stream::BoxStream<
                'static,
                flow_like_storage::object_store::Result<Path>,
            >,
        ) -> futures::stream::BoxStream<'static, flow_like_storage::object_store::Result<Path>>
        {
            self.inner.delete_stream(locations)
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
            options: flow_like_storage::object_store::CopyOptions,
        ) -> flow_like_storage::object_store::Result<()> {
            self.inner.copy_opts(from, to, options).await
        }
    }

    #[tokio::test]
    async fn memory_artifacts_publish_the_shared_input_allocation_without_multipart() {
        use flow_like_storage::files::bounded::StagedObject;
        use std::io::Read;
        use std::sync::atomic::Ordering;

        let custom = Arc::new(SinglePutStore::default());
        let store = FlowLikeStore::Other(custom.clone());
        let bytes = vec![42; 11 * 1024 * 1024];
        let original_address = bytes.as_ptr() as usize;
        let expected_hash = blake3::hash(&bytes);
        let staged = StagedObject::from(bytes);
        let mut bundle_reader = staged.try_clone().unwrap();
        let destination = Path::from("wasm/memory.wasm");
        upload_artifact_file(&store, &destination, staged)
            .await
            .unwrap();
        assert_eq!(
            custom.put_payload_address.load(Ordering::SeqCst),
            original_address
        );
        assert_eq!(custom.multipart_attempts.load(Ordering::SeqCst), 0);
        let mut prefix = [0; 4];
        bundle_reader.read_exact(&mut prefix).unwrap();
        assert_eq!(prefix, [42; 4]);
        let published = store
            .as_generic()
            .get(&destination)
            .await
            .unwrap()
            .bytes()
            .await
            .unwrap();
        assert_eq!(blake3::hash(&published), expected_hash);
    }

    #[tokio::test]
    async fn stores_without_multipart_keep_supporting_large_artifacts() {
        use std::io::{Seek, Write};
        let custom = Arc::new(SinglePutStore::default());
        let store = FlowLikeStore::Other(custom.clone());
        let bytes = vec![42; 11 * 1024 * 1024];
        let mut staged = flow_like_storage::files::bounded::StagedObject::new();
        staged.write_all(&bytes).unwrap();
        staged.rewind().unwrap();
        let destination = Path::from("wasm/single-put.wasm");
        upload_artifact_file(&store, &destination, staged)
            .await
            .unwrap();
        assert_eq!(
            custom
                .multipart_attempts
                .load(std::sync::atomic::Ordering::SeqCst),
            1
        );
        assert_eq!(
            store
                .as_generic()
                .get(&destination)
                .await
                .unwrap()
                .bytes()
                .await
                .unwrap()
                .as_ref(),
            bytes
        );
    }

    #[tokio::test]
    async fn large_artifact_staging_preserves_bytes_through_multipart_upload() {
        let store = FlowLikeStore::Memory(Arc::new(
            flow_like_storage::object_store::memory::InMemory::new(),
        ));
        let source = Path::from("tmp/large.wasm");
        let destination = Path::from("wasm/large.wasm");
        let mut bytes = vec![7; 65 * 1024 * 1024];
        bytes[..4].copy_from_slice(b"\0asm");
        let expected_hash = blake3::hash(&bytes).to_hex().to_string();
        store.as_generic().put(&source, bytes.into()).await.unwrap();
        let staged = stage_artifact(store.as_generic().get(&source).await.unwrap())
            .await
            .unwrap();
        assert_eq!(staged.size, 65 * 1024 * 1024);
        assert_eq!(staged.prefix, *b"\0asm");
        assert_eq!(staged.blake3, expected_hash);
        upload_artifact_file(&store, &destination, staged.file)
            .await
            .unwrap();
        let published = store
            .as_generic()
            .get(&destination)
            .await
            .unwrap()
            .bytes()
            .await
            .unwrap();
        assert_eq!(blake3::hash(&published).to_hex().to_string(), expected_hash);
    }

    #[tokio::test]
    async fn test_unpack_widget_bundle_to_assets() {
        let (bytes, _hash) = build_bundle("com.example.w", "1.0.0", "kpi-card");
        let store = FlowLikeStore::Memory(Arc::new(
            flow_like_storage::object_store::memory::InMemory::new(),
        ));

        let uploaded = unpack_widget_bundle_to_assets(&store, "com.example.w", "1.0.0", bytes)
            .await
            .unwrap();
        assert!(uploaded >= 3, "expected bundle.json + entry + contract");

        for entry in [
            "bundle.json",
            "widgets/kpi-card/index.html",
            "widgets/kpi-card/contract.json",
        ] {
            let mut path = Path::from(WIDGET_ASSETS_PATH)
                .join("com.example.w")
                .join("1.0.0");
            for segment in entry.split('/') {
                path = path.join(segment);
            }
            let object = store.as_generic().get(&path).await;
            assert!(object.is_ok(), "missing unpacked asset: {}", entry);
        }
    }

    #[test]
    fn test_manifest_has_wasm() {
        let mut manifest = PackageManifest::new("com.example.n", "Nodes", "1.0.0", "nodes only");
        assert!(manifest_has_wasm(&manifest));

        manifest
            .widgets
            .push(flow_like_wasm_schema::manifest::PackageWidgetEntry {
                id: "w".into(),
                name: "W".into(),
                description: String::new(),
                icon: None,
                thumbnail: None,
                contract: WidgetContract::new("w"),
                keywords: vec![],
                network: None,
            });
        assert!(!manifest_has_wasm(&manifest));

        manifest.wasm_hash = Some(String::new());
        assert!(!manifest_has_wasm(&manifest));

        manifest.wasm_hash = Some("abc".into());
        assert!(manifest_has_wasm(&manifest));
    }
}
