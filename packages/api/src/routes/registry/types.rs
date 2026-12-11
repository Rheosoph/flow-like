//! Registry data-transfer types owned by the API crate.
//!
//! These are the canonical wire types for the server-side registry API.
//! The wasm crate keeps its own (structurally identical) copies for the
//! `RegistryClient` used by the desktop app; JSON compatibility is all
//! that matters at the HTTP boundary.

use flow_like_storage::Path as FlowPath;
use flow_like_storage::files::store::FlowLikeStore;
use flow_like_wasm_schema::manifest::{PackageManifest, PackageNodeEntry};
use serde::{Deserialize, Serialize};
use std::time::Duration;
use utoipa::ToSchema;

use crate::entity::meta;
use crate::permission::wasm_package_permission::WasmPackagePermission;

/// Resolved metadata summary for a single language
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct MetaSummary {
    pub lang: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thumbnail: Option<String>,
}

impl MetaSummary {
    pub fn from_model(m: &meta::Model) -> Self {
        Self {
            lang: m.lang.clone(),
            name: m.name.clone(),
            description: m.description.clone(),
            icon: m.icon.clone(),
            thumbnail: m.thumbnail.clone(),
        }
    }

    pub fn pick_best<'a>(metas: &'a [meta::Model], language: &str) -> Option<&'a meta::Model> {
        metas
            .iter()
            .find(|m| m.lang == language)
            .or_else(|| metas.iter().find(|m| m.lang == "en"))
            .or_else(|| metas.first())
    }

    pub async fn presign_media(&mut self, package_id: &str, store: &FlowLikeStore) {
        let prefix = FlowPath::from("media").join("packages").join(package_id);
        if let Some(icon) = &self.icon
            && !icon.starts_with("http://")
            && !icon.starts_with("https://")
        {
            let path = prefix.clone().join(format!("{icon}.webp"));
            if let Ok(url) = store
                .sign_cached("GET", &path, Duration::from_secs(86400))
                .await
            {
                self.icon = Some(url.to_string());
            }
        }
        if let Some(thumb) = &self.thumbnail
            && !thumb.starts_with("http://")
            && !thumb.starts_with("https://")
        {
            let path = prefix.join(format!("{thumb}.webp"));
            if let Ok(url) = store
                .sign_cached("GET", &path, Duration::from_secs(86400))
                .await
            {
                self.thumbnail = Some(url.to_string());
            }
        }
    }
}

/// Registry entry status
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum PackageStatus {
    #[default]
    Active,
    Deprecated,
    Disabled,
    PendingReview,
    Rejected,
}

/// Source type for a package
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum PackageSource {
    Local {
        path: std::path::PathBuf,
    },
    Remote {
        registry_url: String,
        download_url: String,
    },
    Embedded {
        data: Vec<u8>,
    },
}

/// Registry entry for a single package version
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PackageVersion {
    pub version: String,
    /// Object path of the WASM artifact. Server-internal, never serialized.
    #[serde(skip)]
    pub wasm_path: String,
    pub wasm_hash: String,
    pub wasm_size: u64,
    #[serde(default)]
    pub status: PackageStatus,
    #[serde(default)]
    pub download_url: Option<String>,
    pub published_at: chrono::DateTime<chrono::Utc>,
    #[serde(default)]
    pub min_flow_like_version: Option<String>,
    #[serde(default)]
    pub release_notes: Option<String>,
    #[serde(default)]
    pub yanked: bool,
    /// Widget bundle (`.flwb`) sha256 hash, when this version ships widgets
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub widget_bundle_hash: Option<String>,
    /// Widget bundle size in bytes, when this version ships widgets
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub widget_bundle_size: Option<u64>,
}

fn default_listed() -> bool {
    true
}

/// Full registry entry for a package
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RegistryEntry {
    pub id: String,
    pub manifest: PackageManifest,
    #[serde(default)]
    pub nodes: Vec<PackageNodeEntry>,
    pub versions: Vec<PackageVersion>,
    #[serde(default)]
    pub status: PackageStatus,
    #[serde(default)]
    pub download_count: u64,
    pub created_at: chrono::DateTime<chrono::Utc>,
    pub updated_at: chrono::DateTime<chrono::Utc>,
    pub source: PackageSource,
    #[serde(default)]
    pub verified: bool,
    #[serde(default = "default_listed")]
    pub listed: bool,
    #[serde(default)]
    pub price: i64,
    #[serde(default)]
    pub visibility: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub avg_rating: Option<f64>,
    #[serde(default)]
    pub rating_count: i64,
    #[serde(default)]
    pub rating_sum: i64,
    /// The caller's permission bits on this package (None if unauthenticated)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current_user_permission: Option<i32>,
    /// The version the `app_id` project pins, when the caller read the entry
    /// as a member of that project. The manifest then describes this version.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pinned_version: Option<String>,
}

impl RegistryEntry {
    pub fn latest_version(&self) -> Option<&PackageVersion> {
        self.versions.iter().find(|v| !v.yanked)
    }

    pub fn get_version(&self, version: &str) -> Option<&PackageVersion> {
        self.versions.iter().find(|v| v.version == version)
    }
}

/// Registry index — lightweight listing of available packages
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RegistryIndex {
    pub name: String,
    pub url: String,
    pub updated_at: chrono::DateTime<chrono::Utc>,
    pub packages: Vec<PackageSummary>,
}

/// Lightweight package summary for index
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct PackageSummary {
    pub id: String,
    pub name: String,
    pub description: String,
    pub latest_version: String,
    pub download_count: u64,
    pub status: PackageStatus,
    pub keywords: Vec<String>,
    pub verified: bool,
    #[serde(default = "default_listed")]
    pub listed: bool,
    #[serde(default)]
    pub price: i64,
    #[serde(default)]
    pub visibility: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub primary_category: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub secondary_category: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub avg_rating: Option<f64>,
    #[serde(default)]
    pub rating_count: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub metadata: Option<MetaSummary>,
    /// Capability tags derived from the permissions the package's compiled
    /// nodes declare (plus widget network declarations), most sensitive first
    /// (`net.http`, `oauth`, `models`, `storage.node`, …). Empty when no node
    /// declares a permission — always serialized, so clients can tell
    /// "declares nothing" apart from "server predates this".
    #[serde(default)]
    pub capabilities: Vec<String>,
    /// Whether the signed-in caller may install the package: free public
    /// packages, or any access row. Absent for anonymous callers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub viewer_has_access: Option<bool>,
    /// The signed-in caller's `WasmPackagePermission` bits on the package
    /// (Owner 1, Maintainer 2, User 4, Buyer 8). Absent without an access
    /// row and for anonymous callers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub viewer_permission: Option<i64>,
}

/// Search filters for registry queries
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct SearchFilters {
    #[serde(default)]
    pub query: Option<String>,
    #[serde(default)]
    pub category: Option<String>,
    #[serde(default)]
    pub keywords: Vec<String>,
    #[serde(default)]
    pub author: Option<String>,
    #[serde(default)]
    pub verified_only: bool,
    #[serde(default)]
    pub include_deprecated: bool,
    #[serde(default)]
    pub include_disabled: bool,
    #[serde(default)]
    pub offset: usize,
    #[serde(default = "default_limit")]
    pub limit: usize,
    #[serde(default)]
    pub sort_by: SortField,
    #[serde(default)]
    pub sort_desc: bool,
    #[serde(default)]
    pub language: Option<String>,
}

impl Default for SearchFilters {
    fn default() -> Self {
        Self {
            query: None,
            category: None,
            keywords: Vec::new(),
            author: None,
            verified_only: false,
            include_deprecated: false,
            include_disabled: false,
            offset: 0,
            limit: default_limit(),
            sort_by: SortField::default(),
            sort_desc: false,
            language: None,
        }
    }
}

fn default_limit() -> usize {
    50
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum SortField {
    #[default]
    Relevance,
    Name,
    Downloads,
    UpdatedAt,
    CreatedAt,
}

/// Which of the caller's own packages a search returns, by permission bits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PackageAccessFilter {
    /// Owner or Maintainer
    Maintainer,
    /// User or Buyer
    Library,
}

impl PackageAccessFilter {
    pub fn admits(self, permission: i64) -> bool {
        let wanted = match self {
            Self::Maintainer => WasmPackagePermission::Owner | WasmPackagePermission::Maintainer,
            Self::Library => WasmPackagePermission::User | WasmPackagePermission::Buyer,
        };
        WasmPackagePermission::from_bits_truncate(permission).intersects(wanted)
    }
}

/// Search results
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SearchResults {
    pub packages: Vec<PackageSummary>,
    pub total_count: usize,
    pub offset: usize,
    pub limit: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct PublishResponse {
    pub success: bool,
    pub package_id: String,
    pub version: String,
    #[serde(default)]
    pub message: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DownloadRequest {
    pub package_id: String,
    #[serde(default)]
    pub version: Option<String>,
    /// Client platform key (e.g. "ios-pulley64-wt45") to receive precompiled artifacts
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_platform: Option<String>,
    /// Project whose licence covers the download: members may fetch the version
    /// the project pins while the pin has not expired.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DownloadResponse {
    pub package_id: String,
    pub version: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub wasm_base64: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub download_url: Option<String>,
    pub manifest: PackageManifest,
    /// Resolved package metadata (icon, thumbnail, localized name/description)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<MetaSummary>,
    /// Presigned URL for precompiled `.cwasm` artifact (when target_platform was provided)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwasm_download_url: Option<String>,
    /// Blake3 checksum of the `.cwasm` artifact (when target_platform was provided)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwasm_checksum: Option<String>,
    /// Presigned URL for the widget bundle (`.flwb`) when the version ships widgets
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub widget_bundle_download_url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[allow(dead_code)] // canonical registry error wire type; mirrored by packages/wasm/src/registry.rs:406
pub struct RegistryError {
    pub code: String,
    pub message: String,
    #[serde(default)]
    pub details: Option<serde_json::Value>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bits(permission: WasmPackagePermission) -> i64 {
        permission.bits()
    }

    #[test]
    fn maintainer_access_admits_owner_and_maintainer_only() {
        let access = PackageAccessFilter::Maintainer;
        assert!(access.admits(bits(WasmPackagePermission::Owner)));
        assert!(access.admits(bits(WasmPackagePermission::Maintainer)));
        assert!(access.admits(bits(
            WasmPackagePermission::Maintainer | WasmPackagePermission::Buyer
        )));
        assert!(!access.admits(bits(WasmPackagePermission::User)));
        assert!(!access.admits(bits(WasmPackagePermission::Buyer)));
        assert!(!access.admits(0));
    }

    #[test]
    fn library_access_admits_user_and_buyer_only() {
        let access = PackageAccessFilter::Library;
        assert!(access.admits(bits(WasmPackagePermission::User)));
        assert!(access.admits(bits(WasmPackagePermission::Buyer)));
        assert!(access.admits(bits(
            WasmPackagePermission::Owner | WasmPackagePermission::Buyer
        )));
        assert!(!access.admits(bits(WasmPackagePermission::Owner)));
        assert!(!access.admits(bits(WasmPackagePermission::Maintainer)));
        assert!(!access.admits(0));
    }

    #[test]
    fn access_ignores_unknown_bits() {
        assert!(!PackageAccessFilter::Maintainer.admits(1 << 10));
        assert!(!PackageAccessFilter::Library.admits(1 << 10));
    }

    #[test]
    fn access_filter_parses_snake_case() {
        let parsed: PackageAccessFilter = serde_json::from_str("\"maintainer\"").unwrap();
        assert_eq!(parsed, PackageAccessFilter::Maintainer);
        let parsed: PackageAccessFilter = serde_json::from_str("\"library\"").unwrap();
        assert_eq!(parsed, PackageAccessFilter::Library);
        assert!(serde_json::from_str::<PackageAccessFilter>("\"owner\"").is_err());
    }

    #[test]
    fn viewer_permission_is_camel_case_and_omitted_when_absent() {
        let mut summary: PackageSummary = serde_json::from_value(serde_json::json!({
            "id": "pkg",
            "name": "Pkg",
            "description": "",
            "latestVersion": "1.0.0",
            "downloadCount": 0,
            "status": "active",
            "keywords": [],
            "verified": false
        }))
        .unwrap();
        assert_eq!(summary.viewer_permission, None);
        let json = serde_json::to_value(&summary).unwrap();
        assert!(json.get("viewerPermission").is_none());

        summary.viewer_permission = Some(bits(WasmPackagePermission::Maintainer));
        let json = serde_json::to_value(&summary).unwrap();
        assert_eq!(json["viewerPermission"], 2);
    }

    #[test]
    fn summary_listed_defaults_to_true_and_roundtrips_false() {
        let mut summary: PackageSummary = serde_json::from_value(serde_json::json!({
            "id": "pkg",
            "name": "Pkg",
            "description": "",
            "latestVersion": "1.0.0",
            "downloadCount": 0,
            "status": "active",
            "keywords": [],
            "verified": false
        }))
        .unwrap();
        assert!(summary.listed);

        summary.listed = false;
        let json = serde_json::to_value(&summary).unwrap();
        assert_eq!(json["listed"], false);
        let roundtrip: PackageSummary = serde_json::from_value(json).unwrap();
        assert!(!roundtrip.listed);
    }
}
