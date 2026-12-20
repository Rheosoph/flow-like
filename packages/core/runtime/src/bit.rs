use crate::flow::execution::context::ExecutionContext;
use crate::state::FlowLikeState;
use crate::utils::compression::{compress_to_file_json, from_compressed_json};
use crate::utils::download::download_bit;
use flow_like_model_provider::history::History;
use flow_like_model_provider::llm::lenient_settings::{lenient_agent, split_thinking_params};
use flow_like_model_provider::llm::{
    AgentSettings, CompletionClientDyn, CompletionModelHandle, ModelLogic,
};
use flow_like_model_provider::provider::{
    EmbeddingModelProvider, ImageEmbeddingModelProvider, ModelProvider,
};
use flow_like_storage::Path;
use flow_like_storage::files::store::FlowLikeStore;
use flow_like_storage::files::store::local_store::LocalObjectStore;
use flow_like_storage::object_store::ObjectStoreExt;
use flow_like_types::Value;
use flow_like_types::intercom::InterComCallback;

use rig::agent::AgentBuilder;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::SystemTime;
use url::Url;

const NAME_HINT_WEIGHT: f32 = 0.2; // weight of name similarity for best model preference
const NAME_HINT_SIMILARITY_THRESHOLD: f32 = 0.5; // minimum required similarity score to model name
pub const MLX_PROVIDER_NAME: &str = "MLX";
const INLINE_MLX_ASSET_IDENTITY_DOMAIN: &[u8] = b"flow-like-inline-mlx-asset-v1";
const MLX_RUNTIME_MODEL_IDENTITY_DOMAIN: &[u8] = b"flow-like-mlx-runtime-model-v1";
const USER_SOURCE_ARTIFACT_IDENTITY_DOMAIN: &[u8] = b"flow-like-user-source-artifact-v1";
const USER_SOURCE_PACK_IDENTITY_DOMAIN: &[u8] = b"flow-like-user-source-pack-v1";
const MLX_RUNTIME_MODEL_ID_PREFIX: &str = "mlx-source-";
const USER_SOURCE_ARTIFACT_ID_PREFIX: &str = "user-source-";
const USER_SOURCE_PACK_ID_PREFIX: &str = "user-source-pack-";
const MAX_INLINE_MLX_ASSETS: usize = 512;
const MAX_MLX_ASSET_PATH_BYTES: usize = 1_024;
const MAX_MLX_ASSET_PATH_COMPONENTS: usize = 64;
const MAX_MLX_ASSET_COMPONENT_BYTES: usize = 255;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct InlineHuggingFaceMlxManifest {
    schema: u32,
    repo_id: String,
    revision: String,
    format: String,
    files: Vec<InlineHuggingFaceMlxFile>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct InlineHuggingFaceMlxFile {
    path: String,
    size: u64,
    #[serde(default)]
    role: Option<String>,
    #[serde(default)]
    oid: Option<String>,
    #[serde(default)]
    lfs_oid: Option<String>,
}

struct ResolvedInlineMlxAsset {
    download_link: String,
    file_name: String,
    size: u64,
}

/// MLX Swift is only supported by the application on physical Apple-silicon
/// devices. Keep this check in core so downloads and runtime construction
/// cannot be enabled accidentally by a frontend-only capability flag.
pub const fn can_host_mlx() -> bool {
    cfg!(all(
        target_arch = "aarch64",
        any(
            target_os = "macos",
            all(
                target_os = "ios",
                not(any(target_abi = "sim", target_abi = "macabi"))
            )
        )
    ))
}

fn valid_huggingface_repo_component(component: &str) -> bool {
    let bytes = component.as_bytes();
    if bytes.is_empty() || bytes.len() > 96 {
        return false;
    }
    if !bytes
        .first()
        .is_some_and(|value| value.is_ascii_alphanumeric())
        || !bytes
            .last()
            .is_some_and(|value| value.is_ascii_alphanumeric())
    {
        return false;
    }
    bytes
        .iter()
        .all(|value| value.is_ascii_alphanumeric() || matches!(value, b'.' | b'_' | b'-'))
}

fn validate_huggingface_repo_id(repo_id: &str) -> flow_like_types::Result<()> {
    if repo_id.trim() != repo_id {
        return Err(flow_like_types::anyhow!(
            "Hugging Face repo_id must not contain surrounding whitespace"
        ));
    }
    let mut components = repo_id.split('/');
    let owner = components.next().unwrap_or_default();
    let repository = components.next().unwrap_or_default();
    if components.next().is_some()
        || !valid_huggingface_repo_component(owner)
        || !valid_huggingface_repo_component(repository)
    {
        return Err(flow_like_types::anyhow!(
            "Hugging Face repo_id must have the form owner/repository"
        ));
    }
    Ok(())
}

fn validate_huggingface_revision(revision: &str) -> flow_like_types::Result<()> {
    if !(40..=64).contains(&revision.len())
        || !revision.bytes().all(|value| value.is_ascii_hexdigit())
    {
        return Err(flow_like_types::anyhow!(
            "Hugging Face revision must be a full hexadecimal commit SHA"
        ));
    }
    Ok(())
}

fn huggingface_pinned_download_url(
    repo_id: &str,
    revision: &str,
    file_name: &str,
) -> flow_like_types::Result<String> {
    let mut url = Url::parse("https://huggingface.co").map_err(|error| {
        flow_like_types::anyhow!("Failed to construct Hugging Face download URL: {}", error)
    })?;
    {
        let mut segments = url.path_segments_mut().map_err(|_| {
            flow_like_types::anyhow!("Failed to construct Hugging Face download path")
        })?;
        for component in repo_id.split('/') {
            segments.push(component);
        }
        segments.push("resolve");
        segments.push(revision);
        for component in file_name.split('/') {
            segments.push(component);
        }
    }
    url.set_query(Some("download=true"));
    Ok(url.to_string())
}

const MAX_BIT_SOURCE_LEN: usize = 2048;

/// The digest of a Bit file's bytes, known before any byte is fetched.
#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
pub struct BitContentDigest {
    pub algorithm: BitDigestAlgorithm,
    pub hex: String,
}

#[derive(Serialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum BitDigestAlgorithm {
    Blake3,
    Sha256,
}

fn is_hex_digest(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// The repository and commit a Bit's provider names, when they pin a Hugging Face file.
fn huggingface_origin(bit: &Bit) -> Option<(&str, String)> {
    let provider = bit.parameters.get("provider")?;
    let repo = provider.get("model_id")?.as_str()?;
    let revision = provider.get("version")?.as_str()?;
    validate_huggingface_repo_id(repo).ok()?;
    validate_huggingface_revision(revision).ok()?;
    Some((repo, revision.to_ascii_lowercase()))
}

fn huggingface_source(repo: &str, revision: &str, file_name: &str) -> Option<String> {
    if file_name.chars().any(char::is_control) {
        return None;
    }
    safe_mlx_asset_path(file_name).ok()?;
    huggingface_pinned_download_url(repo, revision, file_name)
        .ok()
        .filter(|source| source.len() <= MAX_BIT_SOURCE_LEN)
}

/// HTTPS without credentials, fragment or a query other than `download=true`, so signed links
/// never travel to a device.
fn is_public_https(url: &Url) -> bool {
    url.scheme() == "https"
        && url.host_str().is_some_and(|host| !host.is_empty())
        && url.username().is_empty()
        && url.password().is_none()
        && url.fragment().is_none()
        && url.query().is_none_or(|query| query == "download=true")
}

/// A link a device may fetch: public HTTPS in canonical form.
fn public_source(link: &str) -> Option<String> {
    let url = Url::parse(link).ok()?;
    (is_public_https(&url) && url.as_str() == link && link.len() <= MAX_BIT_SOURCE_LEN)
        .then(|| link.to_owned())
}

/// The Git LFS sha256 a pack root's Hugging Face manifest records for one of its files.
fn lfs_digest(root: &Bit, file_name: &str) -> Option<BitContentDigest> {
    let oid = root
        .parameters
        .pointer("/huggingface/files")?
        .as_array()?
        .iter()
        .find(|file| file.get("path").and_then(Value::as_str) == Some(file_name))?
        .get("lfs_oid")?
        .as_str()
        .filter(|oid| is_hex_digest(oid))?;
    Some(BitContentDigest {
        algorithm: BitDigestAlgorithm::Sha256,
        hex: oid.to_ascii_lowercase(),
    })
}

/// Where a device fetches a Bit's file, in the order it tries them (plan §3.1): the Bit's own
/// public link, the file at the Hugging Face commit the Bit names, then at the commit its pack
/// `root` names. A Bit without a file has none. `packages/ui/lib/bit/bit-sources.ts` mirrors it
/// against `fixtures/bit-sources.json`.
pub fn bit_sources(bit: &Bit, root: &Bit) -> Vec<String> {
    let Some(file_name) = bit.file_name.as_deref().filter(|name| !name.is_empty()) else {
        return Vec::new();
    };
    let own = bit.download_link.as_deref().and_then(public_source);
    let derived = [bit, root].into_iter().filter_map(|origin| {
        let (repo, revision) = huggingface_origin(origin)?;
        huggingface_source(repo, &revision, file_name)
    });
    let mut sources = Vec::new();
    for source in own.into_iter().chain(derived) {
        if !sources.contains(&source) {
            sources.push(source);
        }
    }
    sources
}

fn update_source_identity_field(hasher: &mut blake3::Hasher, value: &[u8]) {
    hasher.update(&(value.len() as u64).to_le_bytes());
    hasher.update(value);
}

fn inline_mlx_asset_id(asset: &ResolvedInlineMlxAsset) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(INLINE_MLX_ASSET_IDENTITY_DOMAIN);
    update_source_identity_field(&mut hasher, asset.download_link.as_bytes());
    update_source_identity_field(&mut hasher, asset.file_name.as_bytes());
    update_source_identity_field(&mut hasher, &asset.size.to_le_bytes());
    format!("mlx-inline-{}", hasher.finalize().to_hex())
}

fn user_source_artifact_identity(
    bit_type: &BitTypes,
    download_link: Option<&str>,
    file_name: Option<&str>,
    size: Option<u64>,
) -> Option<String> {
    let artifact_kind = match bit_type {
        BitTypes::Llm => b"llm".as_slice(),
        BitTypes::Vlm => b"vlm".as_slice(),
        BitTypes::SystemOne => b"systemone".as_slice(),
        BitTypes::Forecasting => b"forecasting".as_slice(),
        BitTypes::Projection => b"projection".as_slice(),
        _ => return None,
    };
    let download_link = download_link?.trim();
    let file_name = file_name?.trim();
    if download_link.is_empty() || file_name.is_empty() {
        return None;
    }

    let mut hasher = blake3::Hasher::new();
    hasher.update(USER_SOURCE_ARTIFACT_IDENTITY_DOMAIN);
    update_source_identity_field(&mut hasher, artifact_kind);
    update_source_identity_field(&mut hasher, download_link.as_bytes());
    update_source_identity_field(&mut hasher, file_name.as_bytes());
    match size {
        Some(size) => {
            update_source_identity_field(&mut hasher, b"size");
            update_source_identity_field(&mut hasher, &size.to_le_bytes());
        }
        None => update_source_identity_field(&mut hasher, b"unknown-size"),
    }
    Some(format!(
        "{}{}",
        USER_SOURCE_ARTIFACT_ID_PREFIX,
        hasher.finalize().to_hex()
    ))
}

fn is_prefixed_blake3_identity(value: &str, prefix: &str) -> bool {
    value.strip_prefix(prefix).is_some_and(|digest| {
        digest.len() == 64 && digest.bytes().all(|byte| byte.is_ascii_hexdigit())
    })
}

pub(crate) fn safe_mlx_asset_path(file_name: &str) -> flow_like_types::Result<(PathBuf, String)> {
    if file_name.is_empty() {
        return Err(flow_like_types::anyhow!("path is empty"));
    }
    if file_name.len() > MAX_MLX_ASSET_PATH_BYTES {
        return Err(flow_like_types::anyhow!(
            "path exceeds the {} byte limit",
            MAX_MLX_ASSET_PATH_BYTES
        ));
    }
    if file_name.contains('\\') {
        return Err(flow_like_types::anyhow!(
            "backslash path separators are not portable"
        ));
    }
    if file_name.starts_with('/') {
        return Err(flow_like_types::anyhow!("absolute paths are not allowed"));
    }

    let mut path = PathBuf::new();
    let mut key_parts = Vec::new();
    for (index, component) in file_name.split('/').enumerate() {
        if index >= MAX_MLX_ASSET_PATH_COMPONENTS {
            return Err(flow_like_types::anyhow!(
                "path exceeds the {} component limit",
                MAX_MLX_ASSET_PATH_COMPONENTS
            ));
        }
        if component.is_empty() {
            return Err(flow_like_types::anyhow!(
                "empty path components are not allowed"
            ));
        }
        if component.len() > MAX_MLX_ASSET_COMPONENT_BYTES {
            return Err(flow_like_types::anyhow!(
                "path component exceeds the {} byte limit",
                MAX_MLX_ASSET_COMPONENT_BYTES
            ));
        }
        if component == "." || component == ".." {
            return Err(flow_like_types::anyhow!(
                "current or parent traversal is not allowed"
            ));
        }
        if component.contains('\0') {
            return Err(flow_like_types::anyhow!("NUL bytes are not allowed"));
        }
        if component.contains(':') {
            return Err(flow_like_types::anyhow!(
                "colon characters are not portable in file names"
            ));
        }
        path.push(component);
        key_parts.push(component.to_ascii_lowercase());
    }

    Ok((path, key_parts.join("/")))
}

fn inline_mlx_asset_bit_type(file_name: &str) -> BitTypes {
    let base_name = file_name
        .rsplit('/')
        .next()
        .unwrap_or(file_name)
        .to_ascii_lowercase();
    match base_name.as_str() {
        "config.json" => BitTypes::Config,
        "tokenizer.json"
        | "tokenizer.model"
        | "sentencepiece.bpe.model"
        | "spiece.model"
        | "vocab.json"
        | "vocab.txt"
        | "merges.txt" => BitTypes::Tokenizer,
        "tokenizer_config.json" => BitTypes::TokenizerConfig,
        "special_tokens_map.json" => BitTypes::SpecialTokensMap,
        "processor_config.json" | "preprocessor_config.json" => BitTypes::PreprocessorConfig,
        _ => BitTypes::File,
    }
}

fn resolve_inline_huggingface_mlx_manifest(
    value: Value,
) -> flow_like_types::Result<Vec<ResolvedInlineMlxAsset>> {
    let manifest: InlineHuggingFaceMlxManifest =
        flow_like_types::json::from_value(value).map_err(|error| {
            flow_like_types::anyhow!("Invalid Hugging Face MLX manifest: {}", error)
        })?;
    if manifest.schema != 1 {
        return Err(flow_like_types::anyhow!(
            "Unsupported Hugging Face MLX manifest schema {}; expected 1",
            manifest.schema
        ));
    }
    if manifest.format != "mlx" {
        return Err(flow_like_types::anyhow!(
            "Hugging Face manifest format must be \"mlx\""
        ));
    }
    validate_huggingface_repo_id(&manifest.repo_id)?;
    validate_huggingface_revision(&manifest.revision)?;
    if manifest.files.is_empty() {
        return Err(flow_like_types::anyhow!(
            "Hugging Face MLX manifest must contain at least one file"
        ));
    }
    if manifest.files.len() > MAX_INLINE_MLX_ASSETS {
        return Err(flow_like_types::anyhow!(
            "Hugging Face MLX manifest contains {} files; the limit is {}",
            manifest.files.len(),
            MAX_INLINE_MLX_ASSETS
        ));
    }

    manifest
        .files
        .into_iter()
        .map(|file| {
            if file.path.trim() != file.path {
                return Err(flow_like_types::anyhow!(
                    "Hugging Face MLX file paths must not contain surrounding whitespace"
                ));
            }
            safe_mlx_asset_path(&file.path)?;
            if file.size == 0 {
                return Err(flow_like_types::anyhow!(
                    "Hugging Face MLX file {} has a zero size",
                    file.path
                ));
            }

            // These optional source-integrity hints are deliberately retained in
            // the public manifest but are not used as local content hashes. Hub
            // OID formats may evolve independently of the pinned commit URL.
            let _source_hints = (file.role, file.oid, file.lfs_oid);
            let download_link = huggingface_pinned_download_url(
                &manifest.repo_id,
                &manifest.revision.to_ascii_lowercase(),
                &file.path,
            )?;
            Ok(ResolvedInlineMlxAsset {
                download_link,
                file_name: file.path,
                size: file.size,
            })
        })
        .collect()
}

fn validate_inline_mlx_assets(
    assets: &[ResolvedInlineMlxAsset],
    kind: &BitTypes,
) -> flow_like_types::Result<()> {
    if assets.is_empty() {
        return Err(flow_like_types::anyhow!(
            "MLX models require a Hugging Face file manifest"
        ));
    }

    let mut paths = HashMap::<String, String>::new();
    let mut total_size = 0u64;
    for asset in assets {
        let parsed_url = Url::parse(&asset.download_link).map_err(|_| {
            flow_like_types::anyhow!("MLX asset {} has an invalid download URL", asset.file_name)
        })?;
        if !matches!(parsed_url.scheme(), "http" | "https")
            || parsed_url.host_str().is_none()
            || !parsed_url.username().is_empty()
            || parsed_url.password().is_some()
        {
            return Err(flow_like_types::anyhow!(
                "MLX asset {} must use an absolute HTTP(S) URL without credentials",
                asset.file_name
            ));
        }
        if asset.size == 0 {
            return Err(flow_like_types::anyhow!(
                "MLX asset {} has a zero size",
                asset.file_name
            ));
        }
        total_size = total_size.checked_add(asset.size).ok_or_else(|| {
            flow_like_types::anyhow!("MLX asset manifest total size overflowed u64")
        })?;

        let (_, portable_key) = safe_mlx_asset_path(&asset.file_name)?;
        if let Some(existing) = paths.insert(portable_key, asset.file_name.clone()) {
            return Err(flow_like_types::anyhow!(
                "Duplicate MLX asset paths {:?} and {:?}",
                existing,
                asset.file_name
            ));
        }
    }

    for (portable_key, original_path) in &paths {
        let components = portable_key.split('/').collect::<Vec<_>>();
        for depth in 1..components.len() {
            let parent = components[..depth].join("/");
            if let Some(parent_path) = paths.get(&parent) {
                return Err(flow_like_types::anyhow!(
                    "MLX asset paths {:?} and {:?} conflict because one is a file parent of the other",
                    parent_path,
                    original_path
                ));
            }
        }
    }

    let has_exact_root_file = |file_name: &str| {
        paths
            .get(file_name)
            .is_some_and(|original| original == file_name)
    };
    if !has_exact_root_file("config.json") {
        return Err(flow_like_types::anyhow!(
            "MLX model is missing required config.json"
        ));
    }
    if !paths.keys().any(|path| path.ends_with(".safetensors")) {
        return Err(flow_like_types::anyhow!(
            "MLX model must contain at least one .safetensors weight file"
        ));
    }
    if !has_exact_root_file("tokenizer.json") {
        return Err(flow_like_types::anyhow!(
            "MLX model is missing required tokenizer.json"
        ));
    }
    if !has_exact_root_file("tokenizer_config.json") {
        return Err(flow_like_types::anyhow!(
            "MLX model is missing required tokenizer_config.json"
        ));
    }
    if *kind == BitTypes::Vlm
        && !has_exact_root_file("processor_config.json")
        && !has_exact_root_file("preprocessor_config.json")
    {
        return Err(flow_like_types::anyhow!(
            "MLX VLM is missing processor_config.json or preprocessor_config.json"
        ));
    }

    Ok(())
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct Metadata {
    pub name: String,
    pub description: String,
    pub long_description: Option<String>,
    pub release_notes: Option<String>,
    pub tags: Vec<String>,
    pub use_case: Option<String>,
    pub icon: Option<String>,
    pub thumbnail: Option<String>,
    pub preview_media: Vec<String>,
    pub age_rating: Option<i32>,
    pub website: Option<String>,
    pub support_url: Option<String>,
    pub docs_url: Option<String>,
    pub organization_specific_values: Option<Vec<u8>>,
    #[cfg_attr(feature = "openapi", schema(value_type = String))]
    pub created_at: SystemTime,
    #[cfg_attr(feature = "openapi", schema(value_type = String))]
    pub updated_at: SystemTime,
}

impl Default for Metadata {
    fn default() -> Self {
        Self {
            name: "Unknown".to_string(),
            description: "No description".to_string(),
            long_description: None,
            release_notes: None,
            tags: vec![],
            use_case: None,
            icon: None,
            thumbnail: None,
            preview_media: vec![],
            age_rating: None,
            website: None,
            support_url: None,
            docs_url: None,
            organization_specific_values: None,
            created_at: SystemTime::now(),
            updated_at: SystemTime::now(),
        }
    }
}

const MEDIA_URL_TTL: std::time::Duration = std::time::Duration::from_secs(60 * 60 * 24);

/// Signs one `.webp` media asset stored under `prefix`, leaving values that are
/// already absolute URLs untouched.
///
/// Uses the cached signer so repeated calls return a byte-identical URL: the
/// media referenced here ends up in `<img src>` attributes, and a URL that
/// changes on every request defeats the browser cache and makes otherwise
/// unchanged metadata compare unequal on the client.
async fn presign_media_asset(name: &str, prefix: &Path, store: &FlowLikeStore) -> Option<String> {
    if name.starts_with("http://") || name.starts_with("https://") {
        return None;
    }

    let path = prefix.clone().join(format!("{name}.webp"));
    store
        .sign_cached("GET", &path, MEDIA_URL_TTL)
        .await
        .ok()
        .map(|url| url.to_string())
}

impl Metadata {
    pub async fn presign(&mut self, prefix: Path, store: &FlowLikeStore) {
        if let Some(icon) = &self.icon
            && let Some(url) = presign_media_asset(icon, &prefix, store).await
        {
            self.icon = Some(url);
        }

        if let Some(thumbnail) = &self.thumbnail
            && let Some(url) = presign_media_asset(thumbnail, &prefix, store).await
        {
            self.thumbnail = Some(url);
        }

        for media in &mut self.preview_media {
            if let Some(url) = presign_media_asset(media, &prefix, store).await {
                *media = url;
            }
        }
    }
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Default)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub enum BitTypes {
    Llm,
    Vlm,
    SystemOne,
    Tts,
    Stt,
    Forecasting,
    Embedding,
    ImageEmbedding,
    File,
    Media,
    ImageGeneration,
    VideoGeneration,
    Template,
    Tokenizer,
    TokenizerConfig,
    SpecialTokensMap,
    Config,
    Course,
    PreprocessorConfig,
    Projection,
    Project,
    Board,
    #[default]
    Other,
    ObjectDetection,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, Default)]
pub struct BitModelPreference {
    pub multimodal: Option<bool>,
    pub cost_weight: Option<f32>,
    pub speed_weight: Option<f32>,
    pub reasoning_weight: Option<f32>,
    pub creativity_weight: Option<f32>,
    pub factuality_weight: Option<f32>,
    pub function_calling_weight: Option<f32>,
    pub safety_weight: Option<f32>,
    pub openness_weight: Option<f32>,
    pub multilinguality_weight: Option<f32>,
    pub coding_weight: Option<f32>,
    pub model_hint: Option<String>,
}

fn enforce_bound(weight: &mut Option<f32>) {
    if let Some(w) = weight {
        *w = w.clamp(0.0, 1.0);
    }
}

impl BitModelPreference {
    /// A chat selection can supply the model while the node only constrains image support.
    pub fn uses_default_ranking(&self) -> bool {
        [
            self.cost_weight,
            self.speed_weight,
            self.reasoning_weight,
            self.creativity_weight,
            self.factuality_weight,
            self.function_calling_weight,
            self.safety_weight,
            self.openness_weight,
            self.multilinguality_weight,
            self.coding_weight,
        ]
        .iter()
        .all(Option::is_none)
            && self
                .model_hint
                .as_deref()
                .is_none_or(|hint| hint.trim().is_empty())
    }

    fn normalize_weight(weight: &mut Option<f32>) {
        if let Some(w) = weight {
            if *w <= 0.0 {
                *weight = None;
            } else if *w > 1.0 {
                *weight = Some(1.0);
            }
        }
    }

    pub fn enforce_bounds(&mut self) {
        enforce_bound(&mut self.cost_weight);
        enforce_bound(&mut self.speed_weight);
        enforce_bound(&mut self.reasoning_weight);
        enforce_bound(&mut self.creativity_weight);
        enforce_bound(&mut self.factuality_weight);
        enforce_bound(&mut self.function_calling_weight);
        enforce_bound(&mut self.safety_weight);
        enforce_bound(&mut self.openness_weight);
        enforce_bound(&mut self.multilinguality_weight);
        enforce_bound(&mut self.coding_weight);
    }

    pub fn parse(&self) -> Self {
        let mut cloned = self.clone();
        cloned.inner_parse();
        cloned
    }

    fn inner_parse(&mut self) {
        Self::normalize_weight(&mut self.cost_weight);
        Self::normalize_weight(&mut self.speed_weight);
        Self::normalize_weight(&mut self.reasoning_weight);
        Self::normalize_weight(&mut self.creativity_weight);
        Self::normalize_weight(&mut self.factuality_weight);
        Self::normalize_weight(&mut self.function_calling_weight);
        Self::normalize_weight(&mut self.safety_weight);
        Self::normalize_weight(&mut self.openness_weight);
        Self::normalize_weight(&mut self.multilinguality_weight);
        Self::normalize_weight(&mut self.coding_weight);

        if let Some(model_hint) = &self.model_hint
            && model_hint.is_empty()
        {
            self.model_hint = None;
        }
    }
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, Default)]
pub struct BitModelClassification {
    cost: f32,
    speed: f32,
    reasoning: f32,
    creativity: f32,
    factuality: f32,
    function_calling: f32,
    safety: f32,
    openness: f32,
    multilinguality: f32,
    coding: f32,
}

impl BitModelClassification {
    fn name_similarity(&self, hint: &str, bit: &Bit) -> flow_like_types::Result<f32> {
        let mut similarity: f32 = 0.0;

        if bit.meta.is_empty() {
            return Err(flow_like_types::anyhow!("No meta data found"));
        }

        for meta in bit.meta.values() {
            let local_similarity = strsim::jaro_winkler(&meta.name, hint) as f32;
            tracing::trace!(
                name = %meta.name,
                hint,
                similarity = local_similarity,
                "bit name similarity"
            );
            if local_similarity > similarity {
                similarity = local_similarity;
            }
        }

        let provider = bit.try_to_provider();
        match provider {
            Some(provider) => {
                if let Some(model_id) = provider.model_id {
                    let local_similarity = strsim::jaro_winkler(&model_id, hint) as f32;
                    tracing::trace!(
                        %model_id,
                        hint,
                        similarity = local_similarity,
                        "bit name similarity (provider)"
                    );
                    if local_similarity > similarity {
                        similarity = local_similarity;
                    }
                }
            }
            None => return Ok(similarity),
        }
        Ok(similarity)
    }

    /// Calculates the score of the model in a range from 0 to 1 based on the provided preference
    pub fn score(&self, preference: &BitModelPreference, bit: &Bit) -> f32 {
        // If preference is multimodal but model doesn't support it return a score of 0
        if let Some(multimodal) = preference.multimodal
            && multimodal
            && !bit.is_multimodal()
        {
            return 0.0;
        }

        // Map weights to model fields dynamically
        let field_weight_pairs = vec![
            (preference.cost_weight, self.cost),
            (preference.speed_weight, self.speed),
            (preference.reasoning_weight, self.reasoning),
            (preference.creativity_weight, self.creativity),
            (preference.factuality_weight, self.factuality),
            (preference.function_calling_weight, self.function_calling),
            (preference.safety_weight, self.safety),
            (preference.openness_weight, self.openness),
            (preference.multilinguality_weight, self.multilinguality),
            (preference.coding_weight, self.coding),
        ];

        // Total accumulated preferences weights set by user
        let preferences_acc: f32 = field_weight_pairs.iter().filter_map(|(w, _)| *w).sum();

        // Model matching preferences accross all traits/characteristics
        let mut preference_match_score = 0.0;
        for (preference_weight, model_trait) in field_weight_pairs {
            if let Some(preference_weight) = preference_weight {
                preference_match_score += preference_weight * model_trait;
            }
        }

        // Model matching naming hint given by user (if any and if similarity is greater than threshold else 0.0)
        let name_match_score = preference
            .model_hint
            .as_ref()
            .and_then(|hint| self.name_similarity(hint, bit).ok())
            .filter(|&score| score > NAME_HINT_SIMILARITY_THRESHOLD)
            .unwrap_or(0.0);

        // Log results
        tracing::trace!(
            preferences_acc,
            name_hint_weight = NAME_HINT_WEIGHT,
            preference_match_score,
            name_match_score,
            "bit scoring"
        );

        // total score = match preferences + weighted match name
        let total_score = preference_match_score + (name_match_score * NAME_HINT_WEIGHT);
        // total weight = accumulated preference weights + static name weight
        let total_weight = preferences_acc + NAME_HINT_WEIGHT;

        // account for numerical stability
        if total_weight > 0.001 {
            total_score / total_weight
        } else {
            0.0
        }
    }
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, Default)]
#[serde(default)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct Bit {
    pub id: String,
    #[serde(rename = "type")]
    pub bit_type: BitTypes,
    pub meta: std::collections::HashMap<String, Metadata>,
    pub authors: Vec<String>,
    pub repository: Option<String>,
    pub download_link: Option<String>,
    pub file_name: Option<String>,
    pub hash: String,
    pub size: Option<u64>,
    pub hub: String,
    pub parameters: Value,
    pub version: Option<String>,
    pub license: Option<String>,
    pub dependencies: Vec<String>,
    pub dependency_tree_hash: String,
    pub created: String,
    pub updated: String,
    pub model_slug: Option<String>,
    pub model_evaluation: Option<LlmModelEvaluation>,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct LlmModelEvaluation {
    pub slug: String,
    pub name: String,
    pub release_date: Option<String>,
    pub creator_name: String,
    pub creator_slug: String,
    pub evaluations: Option<Value>,
    pub pricing: Option<Value>,
    pub median_output_tokens_per_second: Option<f64>,
    pub median_time_to_first_token_seconds: Option<f64>,
    pub median_time_to_first_answer_token: Option<f64>,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug)]
pub struct LLMParameters {
    pub context_length: u32,
    pub provider: ModelProvider,
    pub model_classification: BitModelClassification,
    /// The most sensitive data this model may process; `None` means untagged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data_classification: Option<flow_like_types::data_classification::DataClassification>,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug)]
pub struct VLMParameters {
    pub context_length: u32,
    pub provider: ModelProvider,
    pub model_classification: BitModelClassification,
    /// The most sensitive data this model may process; `None` means untagged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data_classification: Option<flow_like_types::data_classification::DataClassification>,
}

/// A model that answers typed questions about a state through the SystemOne API.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug)]
pub struct SystemOneParameters {
    pub context_length: u32,
    pub provider: ModelProvider,
}

/// Native architecture used to read a forecasting checkpoint.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ForecastingModelType {
    Timestral,
    Chronos2,
    Toto2,
    #[serde(rename = "timesfm2_5")]
    Timesfm25,
    TinyTimeMixer,
}

/// A required checkpoint file supplied by a dependency Bit.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
pub struct ForecastingAssetRef {
    pub bit: String,
    pub relative_path: String,
}

pub const FORECASTING_LOCAL_PROVIDER: &str = "local:forecast";

fn default_forecasting_provider() -> ModelProvider {
    ModelProvider {
        api_surface: None,
        provider_name: FORECASTING_LOCAL_PROVIDER.to_string(),
        model_id: None,
        version: None,
        params: None,
    }
}

/// Checkpoint architecture and files for a forecasting model Bit.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
pub struct ForecastingModelParameters {
    pub model_type: ForecastingModelType,
    #[serde(default = "default_forecasting_provider")]
    pub provider: ModelProvider,
    #[serde(default)]
    pub assets: Vec<ForecastingAssetRef>,
}

impl ForecastingAssetRef {
    pub fn matches_reference(&self, bit: &Bit, default_hub: &str) -> flow_like_types::Result<bool> {
        let (hub, id) = self.reference_parts(default_hub)?;
        Ok(bit.id == id && forecasting_hub_origin(&bit.hub)? == forecasting_hub_origin(hub)?)
    }

    pub fn reference_parts<'a>(
        &'a self,
        default_hub: &'a str,
    ) -> flow_like_types::Result<(&'a str, &'a str)> {
        let (hub, id) = self
            .bit
            .rsplit_once(':')
            .unwrap_or((default_hub, &self.bit));
        if id.is_empty()
            || id.len() > 128
            || !id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
            || matches!(id, "." | "..")
        {
            flow_like_types::bail!("Invalid forecasting asset Bit reference: {}", self.bit);
        }
        forecasting_hub_origin(hub)?;
        Ok((hub, id))
    }
}

fn forecasting_hub_origin(hub: &str) -> flow_like_types::Result<String> {
    let url = Url::parse(&if hub.starts_with("https://") {
        hub.to_string()
    } else {
        format!("https://{hub}")
    })?;
    if hub.trim() != hub
        || url.scheme() != "https"
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || !matches!(url.path(), "" | "/")
    {
        flow_like_types::bail!("Forecasting asset hubs must be HTTPS origins");
    }
    Ok(url.origin().ascii_serialization())
}

impl ForecastingModelParameters {
    pub fn validate(&self) -> flow_like_types::Result<()> {
        if self.provider.provider_name != FORECASTING_LOCAL_PROVIDER
            || self.provider.api_surface.is_some()
            || self
                .provider
                .params
                .as_ref()
                .is_some_and(|params| !params.is_empty())
        {
            flow_like_types::bail!(
                "Forecasting Bits require the local:forecast provider without API settings or credentials"
            );
        }
        if self.assets.is_empty() || self.assets.len() > 512 {
            flow_like_types::bail!("Forecasting Bits require between 1 and 512 checkpoint assets");
        }
        let mut destinations = HashSet::new();
        for asset in &self.assets {
            asset.reference_parts("api.flow-like.com")?;
            let name = &asset.relative_path;
            if name.is_empty()
                || name.len() > 255
                || !name
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
                || !(name == "config.json"
                    || name == "LICENSE"
                    || name == "NOTICE"
                    || name == "model.safetensors.index.json"
                    || name.ends_with(".safetensors"))
            {
                flow_like_types::bail!(
                    "Forecasting assets must name config.json, LICENSE, NOTICE, a SafeTensors index, or a SafeTensors file without directories"
                );
            }
            if !destinations.insert(name.as_str()) {
                flow_like_types::bail!("Duplicate forecasting asset destination: {name}");
            }
        }
        if !destinations.contains("config.json") {
            flow_like_types::bail!("Forecasting Bits require a config.json asset");
        }
        Ok(())
    }
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq, Default)]
pub enum TtsModelType {
    #[default]
    Kokoro,
    OmniVoice,
    Qwen3Tts,
    VibeVoice,
    VibeVoiceRealtime,
    Voxtral,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq, Default)]
pub enum TtsRuntimePreference {
    #[default]
    Auto,
    Cpu,
    Metal,
    Cuda,
    Accelerate,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq, Default)]
pub enum TtsDTypePreference {
    #[default]
    Auto,
    F32,
    F16,
    BF16,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
pub struct TtsAssetRef {
    pub bit: String,
    pub relative_path: String,
    #[serde(default = "default_true")]
    pub required: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct TtsModelParameters {
    pub model_type: TtsModelType,
    pub provider: ModelProvider,
    pub default_language: Option<String>,
    pub languages: Vec<String>,
    pub default_voice: Option<String>,
    pub voices: Vec<String>,
    pub runtime: Option<TtsRuntimePreference>,
    pub dtype: Option<TtsDTypePreference>,
    pub assets: Vec<TtsAssetRef>,
}

impl Default for TtsModelParameters {
    fn default() -> Self {
        Self {
            model_type: TtsModelType::default(),
            provider: ModelProvider {
                api_surface: None,
                provider_name: "local:any-tts".to_string(),
                model_id: None,
                version: None,
                params: None,
            },
            default_language: None,
            languages: Vec::new(),
            default_voice: None,
            voices: Vec::new(),
            runtime: Some(TtsRuntimePreference::Auto),
            dtype: Some(TtsDTypePreference::Auto),
            assets: Vec::new(),
        }
    }
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq, Default)]
pub enum SttModelType {
    WhisperTiny,
    WhisperTinyEn,
    WhisperBase,
    WhisperBaseEn,
    WhisperSmall,
    WhisperSmallEn,
    WhisperMedium,
    WhisperMediumEn,
    WhisperLargeV3,
    #[default]
    WhisperLargeV3Turbo,
    DistilWhisperMediumEn,
    DistilWhisperLargeV2,
    DistilWhisperLargeV3,
    OlmoAsrTinyEn,
    OlmoAsrBaseEn,
    OlmoAsrSmallEn,
    OlmoAsrMediumEn,
    OlmoAsrLargeEn,
    OlmoAsrLargeEnV2,
    Qwen3Asr17B,
    MoonshineBaseEn,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq, Default)]
pub enum SttRuntimePreference {
    #[default]
    Auto,
    Cpu,
    Metal,
    Cuda,
    Accelerate,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq, Default)]
pub enum SttDTypePreference {
    #[default]
    Auto,
    F32,
    F16,
    BF16,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
pub struct SttAssetRef {
    pub bit: String,
    pub relative_path: String,
    #[serde(default = "default_true")]
    pub required: bool,
}

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct SttModelParameters {
    pub model_type: SttModelType,
    pub provider: ModelProvider,
    pub default_language: Option<String>,
    pub languages: Vec<String>,
    pub runtime: Option<SttRuntimePreference>,
    pub dtype: Option<SttDTypePreference>,
    pub assets: Vec<SttAssetRef>,
}

impl Default for SttModelParameters {
    fn default() -> Self {
        Self {
            model_type: SttModelType::default(),
            provider: ModelProvider {
                api_surface: None,
                provider_name: STT_LOCAL_PROVIDER.to_string(),
                model_id: None,
                version: None,
                params: None,
            },
            default_language: None,
            languages: Vec::new(),
            runtime: Some(SttRuntimePreference::Auto),
            dtype: Some(SttDTypePreference::Auto),
            assets: Vec::new(),
        }
    }
}

/// Provider name marking an `Stt` bit as a local any-speech-to-text model
/// (as opposed to a hosted/API speech-to-text provider bit).
pub const STT_LOCAL_PROVIDER: &str = "local:any-speech-to-text";

#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug)]
pub struct BitPack {
    pub bits: Vec<Bit>,
}

/// Artifacts that are not in the store with their declared size.
///
/// A download that returns without leaving the file behind is a failed
/// download; the store is the only authority on that.
async fn missing_artifacts(
    bits: &[Bit],
    state: &Arc<FlowLikeState>,
) -> flow_like_types::Result<Vec<String>> {
    let bits_store = FlowLikeState::bit_store(state).await?.as_generic();
    let mut missing = Vec::new();

    for bit in bits.iter() {
        let Some(file_name) = bit.file_name.clone() else {
            continue;
        };

        let bit_path = Path::from(bit.hash.clone()).join(file_name);
        let installed = bits_store
            .head(&bit_path)
            .await
            .is_ok_and(|meta| meta.size == bit.size.unwrap_or(0));

        if !installed {
            missing.push(bit.id.clone());
        }
    }

    Ok(missing)
}

async fn collect_dependencies(
    bit: &Bit,
    state: Arc<FlowLikeState>,
) -> flow_like_types::Result<Vec<Bit>> {
    let http_client = state.http_client.clone();
    let hub = crate::hub::Hub::new(&bit.hub, http_client.clone()).await?;
    let bit_id = bit.id.clone();
    let bits = hub.get_bit_dependencies(&bit_id).await?;
    Ok(bits)
}

impl BitPack {
    fn is_virtual_bit(bit: &Bit) -> bool {
        bit.download_link.is_none()
    }

    pub async fn get_installed(
        &self,
        state: Arc<FlowLikeState>,
    ) -> flow_like_types::Result<Vec<Bit>> {
        let bits_store = FlowLikeState::bit_store(&state).await?.as_generic();

        let mut installed_bits = vec![];
        for bit in self.bits.iter() {
            if Self::is_virtual_bit(bit) {
                installed_bits.push(bit.clone());
                continue;
            }

            let file_name = match bit.file_name.clone() {
                Some(file_name) => Some(file_name),
                None => continue,
            };
            let file_name = file_name.unwrap();
            let bit_path = Path::from(bit.hash.clone()).join(file_name);
            let meta = match bits_store.head(&bit_path).await {
                Ok(meta) => meta,
                Err(_) => continue,
            };

            let size = meta.size as u64;
            if size != bit.size.unwrap_or(0) {
                continue;
            }
            installed_bits.push(bit.clone());
        }
        Ok(installed_bits)
    }

    pub async fn download(
        &self,
        state: Arc<FlowLikeState>,
        callback: InterComCallback,
    ) -> flow_like_types::Result<Vec<Bit>> {
        if self.bits.iter().any(Bit::is_mlx_model) && !can_host_mlx() {
            return Err(flow_like_types::anyhow!(
                "MLX models can only be downloaded on supported Apple-silicon macOS or iOS devices"
            ));
        }

        let mut deduplicated_bits = vec![];
        let mut deduplication_helper = HashSet::new();
        self.bits.iter().for_each(|bit| {
            // If there is no download link we treat it as a virtual / proxied bit.
            // These should count as a successful "download" operation from a UX perspective
            // so we simply don't schedule a download but DO include it in the returned list.
            if Self::is_virtual_bit(bit) {
                tracing::debug!(
                    bit_id = %bit.id,
                    "Skipping network download for bit: no download link (proxied or empty model)"
                );
                // Do not attempt any download but keep it in the final success vector
                return;
            }

            if bit.size.is_none() || bit.file_name.is_none() {
                tracing::warn!(bit_id = %bit.id, "Skipping bit: missing size or file_name");
                return;
            }

            if bit.size.unwrap_or(0) == 0 {
                tracing::warn!(bit_id = %bit.id, "Skipping bit: size is zero, cannot download");
                return;
            }

            let artifact_key = (
                bit.hash.clone(),
                bit.file_name
                    .clone()
                    .expect("file_name was checked immediately above"),
            );
            if !deduplication_helper.insert(artifact_key) {
                tracing::debug!(
                    bit_id = %bit.id,
                    "Skipping bit: duplicate hash/file_name artifact already queued"
                );
                return;
            }

            deduplicated_bits.push(bit.clone());
        });

        // If there is nothing to actually download we still return success with the original bits
        // so the frontend can proceed (useful for empty / proxied models)
        if deduplicated_bits.is_empty() {
            tracing::debug!(
                "No concrete bits to download; returning success (all bits were proxied or lacked downloadable artifacts)"
            );
            let filtered: Vec<Bit> = self
                .bits
                .iter()
                .filter(|b| Self::is_virtual_bit(b))
                .cloned()
                .collect();
            return Ok(filtered);
        }

        tracing::debug!(
            count = deduplicated_bits.len(),
            bits = %deduplicated_bits
                .iter()
                .map(|bit| bit.id.clone())
                .collect::<Vec<_>>()
                .join(", "),
            "Downloading bits"
        );

        let download_futures: Vec<_> = deduplicated_bits
            .iter()
            .map(|bit| download_bit(bit, state.clone(), 3, &callback))
            .collect();

        let results = futures::future::join_all(download_futures).await;

        // Reporting a failed download as a success is what makes a blocked
        // network look like a finished install, so every artifact has to answer
        // for itself before the pack counts as downloaded.
        let failures = deduplicated_bits
            .iter()
            .zip(results)
            .filter_map(|(bit, result)| result.err().map(|err| format!("{}: {}", bit.id, err)))
            .collect::<Vec<_>>();

        if !failures.is_empty() {
            return Err(flow_like_types::anyhow!(
                "{} of {} artifacts failed to download ({})",
                failures.len(),
                deduplicated_bits.len(),
                failures.join("; ")
            ));
        }

        let missing = missing_artifacts(&deduplicated_bits, &state).await?;
        if !missing.is_empty() {
            return Err(flow_like_types::anyhow!(
                "Downloads reported success but {} artifacts are missing from the store ({})",
                missing.len(),
                missing.join(", ")
            ));
        }

        // Combine successfully queued bits (deduplicated_bits) with any virtual bits (those without download links)
        let mut result = self
            .bits
            .iter()
            .filter(|b| Self::is_virtual_bit(b))
            .cloned()
            .collect::<Vec<_>>();
        result.extend(deduplicated_bits);
        Ok(result)
    }

    pub fn size(&self) -> u64 {
        let mut size = 0;
        let mut bits_considered = HashSet::new();
        for bit in self.bits.iter() {
            let artifact_key = (bit.hash.clone(), bit.file_name.clone());
            if !bits_considered.insert(artifact_key) {
                continue;
            }
            if let Some(bit_size) = bit.size {
                size += bit_size;
            }
        }
        size
    }

    pub async fn is_installed(&self, state: Arc<FlowLikeState>) -> flow_like_types::Result<bool> {
        let bits_store = FlowLikeState::bit_store(&state).await?.as_generic();
        let mut installed = true;
        for bit in self.bits.iter() {
            if Self::is_virtual_bit(bit) {
                continue;
            }

            let file_name = match bit.file_name.clone() {
                Some(file_name) => file_name,
                None => {
                    installed = false;
                    break;
                }
            };
            let bit_path = Path::from(bit.hash.clone()).join(file_name);
            let metadata = match bits_store.head(&bit_path).await {
                Ok(metadata) => metadata,
                Err(_) => {
                    installed = false;
                    break;
                }
            };
            if metadata.size as u64 != bit.size.unwrap_or(0) {
                installed = false;
                break;
            }
        }
        Ok(installed)
    }
}

impl Bit {
    /// Returns the deterministic cache identity for a user-referenced local
    /// artifact. The source URL is part of the identity, so changing a pinned
    /// Hugging Face revision cannot reuse an older same-name, same-size file.
    pub fn user_source_artifact_identity(&self) -> Option<String> {
        user_source_artifact_identity(
            &self.bit_type,
            self.download_link.as_deref(),
            self.file_name.as_deref(),
            self.size,
        )
    }

    /// The digest of the Bit file's bytes known before any byte is fetched: the hub's blake3 of
    /// a mirrored file (its `hash`), else the Git LFS sha256 the pack `root`'s Hugging Face
    /// manifest records for it. `None` leaves the digest to the deployer, which hashes the file.
    pub fn content_digest(&self, root: &Bit) -> Option<BitContentDigest> {
        let file_name = self.file_name.as_deref().filter(|name| !name.is_empty())?;
        if is_hex_digest(&self.hash) && self.hash != self.id {
            return Some(BitContentDigest {
                algorithm: BitDigestAlgorithm::Blake3,
                hex: self.hash.to_ascii_lowercase(),
            });
        }
        lfs_digest(root, file_name)
    }

    /// Source-derived identities deliberately are not content checksums. Verify
    /// that an identity matches this Bit's current source fields before using
    /// the trust-on-first-use download contract.
    pub fn has_matching_user_source_artifact_identity(&self) -> bool {
        self.user_source_artifact_identity()
            .is_some_and(|identity| identity == self.hash)
    }

    /// Refresh cache identities for a user-owned local model root.
    ///
    /// Legacy roots use `hash == id`; newer UI saves may carry an older
    /// source-derived hash while being edited. Both are safe to replace. A
    /// caller-supplied content hash is retained and continues to be verified.
    pub fn normalize_user_local_artifact_identity(&mut self) {
        let forecasting = self
            .try_to_forecasting()
            .filter(|parameters| parameters.provider.provider_name == FORECASTING_LOCAL_PROVIDER);
        if forecasting.is_none()
            && (!matches!(
                self.bit_type,
                BitTypes::Llm | BitTypes::Vlm | BitTypes::SystemOne
            ) || self
                .try_to_provider()
                .is_none_or(|provider| !provider.provider_name.eq_ignore_ascii_case("local")))
        {
            return;
        }

        let Some(source_identity) = self.user_source_artifact_identity() else {
            return;
        };
        if self.hash.is_empty()
            || self.hash == self.id
            || self.hash.starts_with(USER_SOURCE_ARTIFACT_ID_PREFIX)
        {
            self.hash = source_identity.clone();
        }

        let mut hasher = blake3::Hasher::new();
        hasher.update(USER_SOURCE_PACK_IDENTITY_DOMAIN);
        update_source_identity_field(&mut hasher, self.id.as_bytes());
        update_source_identity_field(&mut hasher, source_identity.as_bytes());
        update_source_identity_field(&mut hasher, self.hash.as_bytes());
        if let Some(parameters) = forecasting {
            update_source_identity_field(&mut hasher, b"forecasting");
            update_source_identity_field(&mut hasher, self.hub.as_bytes());
            update_source_identity_field(
                &mut hasher,
                format!("{:?}", parameters.model_type).as_bytes(),
            );
            let mut assets: Vec<_> = parameters.assets.iter().collect();
            assets.sort_by(|left, right| left.relative_path.cmp(&right.relative_path));
            for asset in assets {
                update_source_identity_field(&mut hasher, asset.bit.as_bytes());
                update_source_identity_field(&mut hasher, asset.relative_path.as_bytes());
            }
        } else if let Some(projection) = self.projection_bit() {
            update_source_identity_field(&mut hasher, b"projection");
            update_source_identity_field(&mut hasher, projection.hash.as_bytes());
        } else {
            update_source_identity_field(&mut hasher, b"no-projection");
        }
        self.dependency_tree_hash = format!(
            "{}{}",
            USER_SOURCE_PACK_ID_PREFIX,
            hasher.finalize().to_hex()
        );
    }

    /// Normalize an edited local user Bit while distinguishing an intentional
    /// new checksum from a checksum merely carried over by an edit form.
    pub fn normalize_edited_user_local_artifact_identity(&mut self, previous: Option<&Bit>) {
        if let Some(previous) = previous {
            let source_changed =
                previous.user_source_artifact_identity() != self.user_source_artifact_identity();
            if source_changed && self.hash == previous.hash {
                self.hash.clear();
            }
        }
        self.normalize_user_local_artifact_identity();
    }

    /// Local user models include their source-pack identity in the runtime
    /// cache key. Curated and remote models retain the historical stable id.
    pub fn runtime_model_cache_key(&self) -> String {
        if is_prefixed_blake3_identity(&self.dependency_tree_hash, USER_SOURCE_PACK_ID_PREFIX) {
            return format!("{}@{}", self.id, self.dependency_tree_hash);
        }
        self.id.clone()
    }

    /// Returns the deterministic runtime cache key for an MLX model.
    ///
    /// Dependency-free user models derive their identity from the validated
    /// inline Hugging Face artifact manifest. Curated models use the immutable
    /// root and dependency-tree identities emitted by the registry. Display
    /// metadata and manifest file order deliberately do not affect this key.
    pub fn mlx_runtime_model_cache_key(&self) -> flow_like_types::Result<String> {
        if !self.is_mlx_model() {
            return Err(flow_like_types::anyhow!(
                "MLX runtime cache keys require an MLX LLM or VLM bit"
            ));
        }

        let mut hasher = blake3::Hasher::new();
        hasher.update(MLX_RUNTIME_MODEL_IDENTITY_DOMAIN);
        update_source_identity_field(
            &mut hasher,
            match self.bit_type {
                BitTypes::Llm => b"llm",
                BitTypes::Vlm => b"vlm",
                _ => unreachable!("is_mlx_model only accepts LLM and VLM bits"),
            },
        );

        let has_inline_manifest =
            self.dependencies.is_empty() && self.parameters.get("huggingface").is_some();
        if has_inline_manifest {
            update_source_identity_field(&mut hasher, b"inline-huggingface");
            let mut assets = self.inline_mlx_asset_bits()?;
            assets.sort_by(|left, right| {
                left.file_name
                    .cmp(&right.file_name)
                    .then_with(|| left.hash.cmp(&right.hash))
            });
            for asset in assets {
                let file_name = asset.file_name.as_deref().ok_or_else(|| {
                    flow_like_types::anyhow!("Inline MLX asset is missing its file name")
                })?;
                let download_link = asset.download_link.as_deref().ok_or_else(|| {
                    flow_like_types::anyhow!(
                        "Inline MLX asset {file_name} is missing its source URL"
                    )
                })?;
                let size = asset.size.ok_or_else(|| {
                    flow_like_types::anyhow!("Inline MLX asset {file_name} is missing its size")
                })?;
                update_source_identity_field(&mut hasher, file_name.as_bytes());
                update_source_identity_field(&mut hasher, download_link.as_bytes());
                update_source_identity_field(&mut hasher, asset.hash.as_bytes());
                update_source_identity_field(&mut hasher, &size.to_le_bytes());
            }
        } else {
            update_source_identity_field(&mut hasher, b"registry-dependency-tree");
            update_source_identity_field(&mut hasher, self.hub.as_bytes());
            update_source_identity_field(&mut hasher, self.hash.as_bytes());
            update_source_identity_field(&mut hasher, self.dependency_tree_hash.as_bytes());

            let mut dependencies = self
                .dependencies
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>();
            dependencies.sort_unstable();
            for dependency in dependencies {
                update_source_identity_field(&mut hasher, dependency.as_bytes());
            }
        }

        Ok(format!(
            "{}@{}{}",
            self.id,
            MLX_RUNTIME_MODEL_ID_PREFIX,
            hasher.finalize().to_hex()
        ))
    }

    pub fn is_mlx_model(&self) -> bool {
        matches!(self.bit_type, BitTypes::Llm | BitTypes::Vlm)
            && self.try_to_provider().is_some_and(|provider| {
                provider
                    .provider_name
                    .eq_ignore_ascii_case(MLX_PROVIDER_NAME)
            })
    }

    /// Materialize a user-owned MLX source manifest as ordinary downloadable
    /// artifact Bits. Curated/store MLX roots use registry dependencies instead;
    /// this helper is for dependency-free roots whose immutable Hugging Face
    /// manifest is embedded at `parameters.huggingface`.
    ///
    /// Artifact IDs are derived from the pinned URL, exact repository-relative
    /// path, and expected size. Editing any of those fields therefore selects a
    /// fresh local cache target while identical artifacts remain deduplicable.
    pub fn inline_mlx_asset_bits(&self) -> flow_like_types::Result<Vec<Bit>> {
        if !self.is_mlx_model() {
            return Ok(vec![]);
        }
        let Some(manifest) = self.parameters.get("huggingface").cloned() else {
            return Ok(vec![]);
        };
        let assets = resolve_inline_huggingface_mlx_manifest(manifest)?;
        validate_inline_mlx_assets(&assets, &self.bit_type)?;

        Ok(assets
            .into_iter()
            .map(|asset| {
                let id = inline_mlx_asset_id(&asset);
                Bit {
                    id: id.clone(),
                    bit_type: inline_mlx_asset_bit_type(&asset.file_name),
                    authors: self.authors.clone(),
                    repository: self.repository.clone(),
                    download_link: Some(asset.download_link),
                    file_name: Some(asset.file_name),
                    hash: id.clone(),
                    size: Some(asset.size),
                    hub: self.hub.clone(),
                    version: self.version.clone(),
                    license: self.license.clone(),
                    dependency_tree_hash: id,
                    created: self.created.clone(),
                    updated: self.updated.clone(),
                    ..Bit::default()
                }
            })
            .collect())
    }

    /// Resolve recipe sources to content-verified leaf Bits before a model is published to a hub.
    pub fn inline_embedding_asset_bits(&self) -> flow_like_types::Result<Vec<Bit>> {
        if !matches!(
            self.bit_type,
            BitTypes::Embedding | BitTypes::ImageEmbedding
        ) {
            return Ok(vec![]);
        }
        let recipe = match self.parameters.get("embedding") {
            None | Some(Value::Null) => return Ok(vec![]),
            Some(recipe) => recipe.clone(),
        };
        let recipe: flow_like_model_provider::embedding::interface::EmbeddingSpec =
            flow_like_types::json::from_value(recipe)?;
        recipe.validate()?;
        recipe
            .artifacts
            .into_values()
            .filter_map(|artifact| {
                artifact
                    .source
                    .map(|source| (artifact.bit, artifact.path, source))
            })
            .map(|(id, path, source)| {
                if id == self.id {
                    flow_like_types::bail!("Inline embedding artifact cannot use its root Bit ID");
                }
                let file_name = std::path::Path::new(&path)
                    .file_name()
                    .and_then(|name| name.to_str())
                    .ok_or_else(|| {
                        flow_like_types::anyhow!(
                            "Embedding artifact must have a portable file name"
                        )
                    })?;
                if file_name.contains('\0') {
                    flow_like_types::bail!("Embedding artifact file name contains a NUL byte");
                }
                Ok(Bit {
                    id,
                    bit_type: inline_mlx_asset_bit_type(file_name),
                    authors: self.authors.clone(),
                    repository: self.repository.clone(),
                    download_link: Some(source.url),
                    file_name: Some(file_name.to_string()),
                    hash: source.hash.clone(),
                    size: Some(source.size),
                    hub: self.hub.clone(),
                    version: self.version.clone(),
                    license: self.license.clone(),
                    dependency_tree_hash: source.hash,
                    created: self.created.clone(),
                    updated: self.updated.clone(),
                    ..Bit::default()
                })
            })
            .collect()
    }

    pub fn try_to_llm(&self) -> Option<LLMParameters> {
        if self.bit_type == BitTypes::Llm {
            let parameters =
                flow_like_types::json::from_value::<LLMParameters>(self.parameters.clone());
            if parameters.is_err() {
                return None;
            }
            return Some(parameters.unwrap());
        }
        None
    }

    pub fn try_to_vlm(&self) -> Option<VLMParameters> {
        if self.bit_type == BitTypes::Vlm {
            let parameters =
                flow_like_types::json::from_value::<VLMParameters>(self.parameters.clone());
            if parameters.is_err() {
                return None;
            }
            return Some(parameters.unwrap());
        }
        None
    }

    pub fn try_to_tts(&self) -> Option<TtsModelParameters> {
        if self.bit_type == BitTypes::Tts {
            let parameters =
                flow_like_types::json::from_value::<TtsModelParameters>(self.parameters.clone());
            if parameters.is_err() {
                return None;
            }
            return Some(parameters.unwrap());
        }
        None
    }

    pub fn try_to_systemone(&self) -> Option<SystemOneParameters> {
        (self.bit_type == BitTypes::SystemOne)
            .then(|| flow_like_types::json::from_value(self.parameters.clone()).ok())
            .flatten()
    }

    pub fn try_to_forecasting(&self) -> Option<ForecastingModelParameters> {
        (self.bit_type == BitTypes::Forecasting)
            .then(|| flow_like_types::json::from_value(self.parameters.clone()).ok())
            .flatten()
    }

    pub fn try_to_stt_provider(&self) -> Option<ModelProvider> {
        if self.bit_type == BitTypes::Stt {
            let parameters =
                flow_like_types::json::from_value::<LLMParameters>(self.parameters.clone()).ok()?;
            if parameters.provider.provider_name.starts_with("local:") {
                return None;
            }
            return Some(parameters.provider);
        }
        None
    }

    /// Parses an `Stt` bit as a local any-speech-to-text model. Returns `None`
    /// for hosted/API speech-to-text provider bits (use [`Self::try_to_stt_provider`]).
    pub fn try_to_stt(&self) -> Option<SttModelParameters> {
        if self.bit_type != BitTypes::Stt {
            return None;
        }
        let parameters =
            flow_like_types::json::from_value::<SttModelParameters>(self.parameters.clone())
                .ok()?;
        if parameters.provider.provider_name == STT_LOCAL_PROVIDER {
            Some(parameters)
        } else {
            None
        }
    }

    pub fn score(&self, preference: &BitModelPreference) -> flow_like_types::Result<f32> {
        if let Some(parameters) = self.try_to_llm() {
            return Ok(parameters.model_classification.score(preference, self));
        }

        if let Some(parameters) = self.try_to_vlm() {
            return Ok(parameters.model_classification.score(preference, self));
        }

        Err(flow_like_types::anyhow!("Not a Model"))
    }

    pub fn try_to_embedding(&self) -> Option<EmbeddingModelProvider> {
        if self.bit_type == BitTypes::Embedding {
            let parameters = flow_like_types::json::from_value::<EmbeddingModelProvider>(
                self.parameters.clone(),
            );
            if parameters.is_err() {
                return None;
            }
            return Some(parameters.unwrap());
        }
        None
    }

    pub fn try_to_image_embedding(&self) -> Option<ImageEmbeddingModelProvider> {
        if self.bit_type == BitTypes::ImageEmbedding {
            let parameters = flow_like_types::json::from_value::<ImageEmbeddingModelProvider>(
                self.parameters.clone(),
            );
            if parameters.is_err() {
                return None;
            }
            return Some(parameters.unwrap());
        }
        None
    }

    pub fn try_to_provider(&self) -> Option<ModelProvider> {
        if let Some(parameters) = self.try_to_systemone() {
            return Some(parameters.provider);
        }

        if let Some(parameters) = self.try_to_llm() {
            return Some(parameters.provider);
        }

        if let Some(parameters) = self.try_to_vlm() {
            return Some(parameters.provider);
        }

        if let Some(provider) = self.try_to_stt_provider() {
            return Some(provider);
        }

        None
    }

    /// Provider for a runtime that serves exactly this Bit. A missing `model_id` is bound to the
    /// Bit id so request and usage labels name the Bit instead of a caller-side fallback.
    pub fn try_to_served_provider(&self) -> Option<ModelProvider> {
        let mut provider = self.try_to_provider()?;
        if provider.model_id.as_deref().is_none_or(str::is_empty) {
            provider.model_id = Some(self.id.clone());
        }
        Some(provider)
    }

    pub fn try_to_embedding_provider(&self) -> Option<ModelProvider> {
        if let Some(parameters) = self.try_to_embedding() {
            return Some(parameters.provider);
        }

        if let Some(parameters) = self.try_to_image_embedding() {
            return Some(parameters.provider);
        }

        None
    }

    pub(crate) fn model_provider(&self) -> Option<ModelProvider> {
        self.try_to_provider()
            .or_else(|| self.try_to_embedding_provider())
            .or_else(|| {
                self.try_to_forecasting()
                    .map(|parameters| parameters.provider)
            })
    }

    /// Whether a device's model host serves this Bit through the `device` provider.
    pub fn is_device_model(&self) -> bool {
        self.model_provider().is_some_and(|provider| {
            crate::models::device::is_device_provider(&provider.provider_name)
        })
    }

    /// The device and hosted model a `device` Bit names; `None` for every other provider.
    pub fn device_model_target(
        &self,
    ) -> Option<flow_like_types::Result<crate::models::device::DeviceModelTarget>> {
        crate::models::device::DeviceModelTarget::from_bit(self)
    }

    pub fn try_to_context_length(&self) -> Option<u32> {
        if let Some(parameters) = self.try_to_systemone() {
            return Some(parameters.context_length);
        }

        if let Some(parameters) = self.try_to_llm() {
            return Some(parameters.context_length);
        }

        if let Some(parameters) = self.try_to_vlm() {
            return Some(parameters.context_length);
        }

        None
    }

    pub async fn dependencies(
        &self,
        state: Arc<FlowLikeState>,
    ) -> flow_like_types::Result<BitPack> {
        let bits_store = FlowLikeState::bit_store(&state).await?.as_generic();

        let cache_key = if self.dependency_tree_hash.is_empty() {
            &self.id
        } else {
            &self.dependency_tree_hash
        };
        let cache_dir = Path::from("deps-cache").join(format!("bit-deps-{}.bin", cache_key));

        let metadata = bits_store.head(&cache_dir).await;

        if metadata.is_ok() {
            let file = from_compressed_json::<BitPack>(bits_store.clone(), cache_dir.clone()).await;
            if let Ok(file) = file {
                return Ok(file);
            }
        }

        let dependencies = collect_dependencies(self, state.clone()).await?;

        tracing::debug!(bit_id = %self.id, "Dependencies found");

        let bit_pack = BitPack { bits: dependencies };
        let res = compress_to_file_json(bits_store, cache_dir, &bit_pack).await;
        if res.is_err() {
            tracing::warn!(
                bit_id = %self.id,
                error = %res.err().unwrap(),
                "Failed to compress dependencies"
            );
        }

        Ok(bit_pack)
    }

    fn forecasting_pack_cache_path(
        &self,
        parameters: &ForecastingModelParameters,
    ) -> flow_like_types::Result<Path> {
        let identity = flow_like_types::json::to_vec(&(
            &self.id,
            &self.hub,
            &self.hash,
            &self.file_name,
            &self.dependency_tree_hash,
            parameters,
        ))?;
        Ok(Path::from("deps-cache").join(format!(
            "forecasting-{}.bin",
            blake3::hash(&identity).to_hex()
        )))
    }

    fn validated_forecasting_pack(
        &self,
        parameters: &ForecastingModelParameters,
        pack: BitPack,
    ) -> flow_like_types::Result<BitPack> {
        let root_origin = forecasting_hub_origin(&self.hub)?;
        let mut bits = vec![self.clone()];
        let mut seen = HashSet::new();
        for asset in &parameters.assets {
            let (hub, id) = asset.reference_parts(&self.hub)?;
            let origin = forecasting_hub_origin(hub)?;
            if id == self.id && origin == root_origin {
                continue;
            }
            if !seen.insert((origin.clone(), id.to_string())) {
                continue;
            }
            let mut matches = pack.bits.iter().filter(|bit| {
                bit.id == id && forecasting_hub_origin(&bit.hub).is_ok_and(|value| value == origin)
            });
            let mut bit = matches.next().cloned().ok_or_else(|| {
                flow_like_types::anyhow!(
                    "Forecasting asset {hub}:{id} was not returned by its declared hub"
                )
            })?;
            if matches.next().is_some() {
                flow_like_types::bail!("Forecasting asset {hub}:{id} resolved ambiguously");
            }
            // Equivalent HTTPS origin spellings use the reference's spelling so
            // downstream asset lookup can compare the declared reference exactly.
            bit.hub = hub.to_string();
            bits.push(bit);
        }
        Ok(BitPack { bits })
    }

    pub async fn pack(&self, state: Arc<FlowLikeState>) -> flow_like_types::Result<BitPack> {
        if self.bit_type == BitTypes::Forecasting {
            let parameters = self
                .try_to_forecasting()
                .ok_or_else(|| flow_like_types::anyhow!("Invalid forecasting model parameters"))?;
            parameters.validate()?;
            let store = FlowLikeState::bit_store(&state).await?.as_generic();
            let cache_path = self.forecasting_pack_cache_path(&parameters)?;
            let legacy_key = if self.dependency_tree_hash.is_empty() {
                &self.id
            } else {
                &self.dependency_tree_hash
            };
            // Standalone deployments seed the shared dependency cache from
            // their pinned package metadata before any hub can be reached.
            let legacy_path = (!legacy_key.is_empty()
                && legacy_key.bytes().all(|byte| {
                    byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.')
                }))
            .then(|| Path::from("deps-cache").join(format!("bit-deps-{legacy_key}.bin")));
            for candidate in std::iter::once(cache_path.clone()).chain(legacy_path) {
                if let Ok(cached) =
                    from_compressed_json::<BitPack>(store.clone(), candidate.clone()).await
                    && let Ok(cached) = self.validated_forecasting_pack(&parameters, cached)
                {
                    if candidate != cache_path
                        && let Err(error) =
                            compress_to_file_json(store.clone(), cache_path.clone(), &cached).await
                    {
                        tracing::warn!(bit_id = %self.id, %error, "Could not cache forecasting assets");
                    }
                    return Ok(cached);
                }
            }
            let root_origin = forecasting_hub_origin(&self.hub)?;
            let mut bits = vec![self.clone()];
            let mut seen = HashSet::new();
            for asset in &parameters.assets {
                let (hub, id) = asset.reference_parts(&self.hub)?;
                let origin = forecasting_hub_origin(hub)?;
                if id == self.id && origin == root_origin {
                    continue;
                }
                if !seen.insert((origin, id.to_string())) {
                    continue;
                }
                let source = crate::hub::Hub::new(hub, state.http_client.clone()).await?;
                let bit = source.get_bit(id).await?;
                if bit.id != id {
                    flow_like_types::bail!(
                        "Forecasting asset {hub}:{id} resolved to a different Bit"
                    );
                }
                bits.push(bit);
            }
            let pack = self.validated_forecasting_pack(&parameters, BitPack { bits })?;
            if let Err(error) = compress_to_file_json(store, cache_path, &pack).await {
                tracing::warn!(bit_id = %self.id, %error, "Could not cache forecasting assets");
            }
            return Ok(pack);
        }
        let inline_embedding_assets = self.inline_embedding_asset_bits()?;
        let inline_ids = inline_embedding_assets
            .iter()
            .map(|bit| bit.id.as_str())
            .collect::<HashSet<_>>();
        // A bit that declares no dependencies has none to fetch — and user-owned
        // bits have no hub entry to ask, so the round trip would only 404.
        let mut dependencies = if self
            .dependencies
            .iter()
            .all(|id| inline_ids.contains(id.as_str()))
        {
            BitPack { bits: vec![] }
        } else {
            self.dependencies(state).await?
        };
        if self.dependencies.is_empty() && self.is_mlx_model() {
            dependencies.bits.extend(self.inline_mlx_asset_bits()?);
        }
        for asset in inline_embedding_assets {
            if dependencies
                .bits
                .iter()
                .any(|dependency| dependency.id == asset.id)
            {
                flow_like_types::bail!(
                    "Inline embedding artifact {} conflicts with a hub dependency",
                    asset.id
                );
            }
            dependencies.bits.push(asset);
        }
        dependencies.bits.push(self.clone());
        if let Some(projection) = self.projection_bit() {
            dependencies.bits.push(projection);
        }
        Ok(dependencies)
    }

    /// The multimodal projector a user-configured local model carries inline.
    ///
    /// Curated vision models ship their `mmproj` file as a `Projection` bit in
    /// their dependency tree. User bits have no dependency tree of their own, so
    /// they describe the projector under `provider.params.projection`, and it is
    /// materialised here — downloaded, cached and handed to `--mmproj` through
    /// exactly the same paths as a curated one.
    pub fn projection_bit(&self) -> Option<Bit> {
        let projection = self
            .try_to_provider()?
            .params?
            .get("projection")
            .cloned()
            .filter(|value| !value.is_null())?;

        let download_link = projection
            .get("download_link")
            .and_then(|value| value.as_str())
            .map(str::trim)
            .filter(|link| !link.is_empty())?
            .to_string();
        let file_name = projection
            .get("file_name")
            .and_then(|value| value.as_str())
            .map(str::trim)
            .filter(|name| !name.is_empty())?
            .to_string();
        let size = projection.get("size").and_then(|value| value.as_u64());

        let id = user_source_artifact_identity(
            &BitTypes::Projection,
            Some(&download_link),
            Some(&file_name),
            size,
        )?;
        Some(Bit {
            // `hash == id` marks an artifact whose checksum is not known upfront.
            // The id itself is source-derived so an edited pinned URL selects a
            // fresh cache directory even when file name and size are unchanged.
            hash: id.clone(),
            dependency_tree_hash: id.clone(),
            id,
            bit_type: BitTypes::Projection,
            download_link: Some(download_link),
            file_name: Some(file_name),
            size,
            hub: self.hub.clone(),
            version: self.version.clone(),
            license: self.license.clone(),
            created: self.created.clone(),
            updated: self.updated.clone(),
            ..Bit::default()
        })
    }

    pub async fn is_installed(&self, state: Arc<FlowLikeState>) -> flow_like_types::Result<bool> {
        let pack = self.pack(state.clone()).await?;
        pack.is_installed(state).await
    }

    pub fn is_multimodal(&self) -> bool {
        self.bit_type == BitTypes::Vlm
            || self.bit_type == BitTypes::ImageEmbedding
            || (self.bit_type == BitTypes::Embedding
                && self
                    .parameters
                    .get("embedding")
                    .and_then(|spec| spec.get("artifacts"))
                    .and_then(|artifacts| artifacts.as_object())
                    .is_some_and(|artifacts| {
                        artifacts.contains_key("vision_encoder")
                            || artifacts.contains_key("audio_encoder")
                    }))
    }

    /// Whether this chat model can answer with images. An `output_modalities` list in the
    /// parameters' `capabilities` (as catalog Bits carry it) or at their top level decides;
    /// without one, a model id with `image` as a word does, as in `gemini-2.5-flash-image` or
    /// `openai/gpt-5-image`.
    pub fn draws_images(&self) -> bool {
        if !matches!(self.bit_type, BitTypes::Llm | BitTypes::Vlm) {
            return false;
        }
        if let Some(modalities) = self
            .parameters
            .pointer("/capabilities/output_modalities")
            .or_else(|| self.parameters.get("output_modalities"))
            .and_then(|modalities| modalities.as_array())
        {
            return modalities
                .iter()
                .any(|modality| modality.as_str() == Some("image"));
        }
        self.try_to_provider()
            .and_then(|provider| {
                provider.model_id.or_else(|| {
                    provider
                        .params?
                        .get("model_id")?
                        .as_str()
                        .map(str::to_string)
                })
            })
            .is_some_and(|model_id| {
                model_id
                    .to_ascii_lowercase()
                    .split(|character: char| !character.is_ascii_alphanumeric())
                    .any(|word| word == "image")
            })
    }

    pub fn to_path(&self, file_system: &Arc<LocalObjectStore>) -> Option<PathBuf> {
        let file_name = self.file_name.clone()?;
        let bit_path = Path::from(self.hash.clone()).join(file_name);
        let path = file_system.path_to_filesystem(&bit_path).ok()?;
        Some(path)
    }

    pub async fn agent<'a>(
        &self,
        context: &mut ExecutionContext,
        history: &Option<History>,
    ) -> flow_like_types::Result<AgentBuilder<CompletionModelHandle<'a>>> {
        let model = self.model_logic(context).await?;
        let settings = model.agent_settings(history)?;
        // The thinking body is sent until the model rejects it; the rest of the body always is.
        let (params, thinking) = match history {
            Some(history) if history.thinking.is_some() => {
                split_thinking_params(&mut history.clone(), |history| {
                    Ok(model.agent_settings(&Some(history.clone()))?.params)
                })?
            }
            _ => (settings.params, None),
        };
        let model_name = model.default_model().await.unwrap_or_default();
        let completion_client = model.provider().await?.into_client();
        let mut agent_builder = lenient_agent(completion_client.as_ref(), &model_name, thinking);

        if let Some(params) = params {
            agent_builder = agent_builder.additional_params(params);
        }
        if let Some(temperature) = settings.temperature {
            agent_builder = agent_builder.temperature(temperature);
        }
        if let Some(max_tokens) = settings.max_tokens {
            agent_builder = agent_builder.max_tokens(max_tokens);
        }

        Ok(agent_builder)
    }

    pub async fn completion_model<'a>(
        &self,
        context: &mut ExecutionContext,
        history: &Option<History>,
    ) -> flow_like_types::Result<(
        String,
        AgentSettings,
        Box<dyn CompletionClientDyn + Send + Sync + 'a>,
    )> {
        let model = self.model_logic(context).await?;
        let settings = model.agent_settings(history)?;
        let model_name = model.default_model().await.unwrap_or_default();
        let completion_client = model.provider().await?.into_client();

        Ok((model_name, settings, completion_client))
    }

    async fn model_logic(
        &self,
        context: &mut ExecutionContext,
    ) -> flow_like_types::Result<Arc<dyn ModelLogic>> {
        context
            .app_state
            .model_factory
            .clone()
            .build(
                self,
                context.app_state.clone(),
                context.token.clone(),
                context.model_usage_context(),
            )
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chat_model_selection_requires_unchanged_ranking_preferences() {
        assert!(BitModelPreference::default().uses_default_ranking());
        assert!(
            BitModelPreference {
                multimodal: Some(true),
                model_hint: Some(String::new()),
                ..Default::default()
            }
            .uses_default_ranking()
        );
        for field in [
            "cost_weight",
            "speed_weight",
            "reasoning_weight",
            "creativity_weight",
            "factuality_weight",
            "function_calling_weight",
            "safety_weight",
            "openness_weight",
            "multilinguality_weight",
            "coding_weight",
        ] {
            let preference: BitModelPreference =
                flow_like_types::json::from_value(flow_like_types::json::json!({ field: 0.5 }))
                    .unwrap();
            assert!(!preference.uses_default_ranking(), "{field}");
        }
        assert!(
            !BitModelPreference {
                model_hint: Some("specific model".into()),
                ..Default::default()
            }
            .uses_default_ranking()
        );
    }
    use crate::state::{FlowLikeConfig, FlowLikeState};
    use flow_like_storage::files::store::FlowLikeStore;
    use flow_like_storage::files::store::local_store::LocalObjectStore;
    use flow_like_types::Value;
    use flow_like_types::tokio;

    fn forecasting_bit() -> Bit {
        Bit {
            id: "forecast-model".into(),
            hub: "api.flow-like.com".into(),
            bit_type: BitTypes::Forecasting,
            parameters: flow_like_types::json::json!({
                "model_type": "chronos2",
                "assets": [{"bit": "model-config", "relative_path": "config.json"}]
            }),
            download_link: Some(format!(
                "https://huggingface.co/amazon/chronos-2/resolve/{}/model.safetensors",
                "a".repeat(40)
            )),
            file_name: Some("model.safetensors".into()),
            size: Some(1000),
            ..Bit::default()
        }
    }

    #[test]
    fn forecasting_parameters_require_an_architecture_and_do_not_become_chat_models() {
        let mut bit = forecasting_bit();
        for model_type in [
            "timestral",
            "chronos2",
            "toto2",
            "timesfm2_5",
            "tiny_time_mixer",
        ] {
            bit.parameters["model_type"] = Value::String(model_type.into());
            let parameters = bit.try_to_forecasting().unwrap();
            parameters.validate().unwrap();
            assert_eq!(
                parameters.provider.provider_name,
                FORECASTING_LOCAL_PROVIDER
            );
            assert!(bit.try_to_provider().is_none());
            assert_eq!(
                bit.model_provider().unwrap().provider_name,
                FORECASTING_LOCAL_PROVIDER
            );
            assert!(bit.try_to_llm().is_none());
        }
        bit.parameters.as_object_mut().unwrap().remove("model_type");
        assert!(bit.try_to_forecasting().is_none());
        bit.parameters["model_type"] = Value::String("chronos_bolt".into());
        assert!(bit.try_to_forecasting().is_none());
    }

    #[test]
    fn forecasting_assets_reject_unsafe_references_and_duplicate_destinations() {
        let mut parameters = forecasting_bit().try_to_forecasting().unwrap();
        let asset = &parameters.assets[0];
        assert_eq!(
            asset.reference_parts("api.flow-like.com").unwrap(),
            ("api.flow-like.com", "model-config")
        );
        let qualified = ForecastingAssetRef {
            bit: "https://models.example.com:model-config".into(),
            relative_path: "config.json".into(),
        };
        assert_eq!(
            qualified.reference_parts("api.flow-like.com").unwrap(),
            ("https://models.example.com", "model-config")
        );
        for reference in [
            "../config",
            "hub:../config",
            "https://user@host:config",
            "https://host/path:config",
            "hub:",
        ] {
            parameters.assets[0].bit = reference.into();
            assert!(parameters.validate().is_err(), "accepted {reference}");
        }
        parameters = forecasting_bit().try_to_forecasting().unwrap();
        for path in [
            "../config.json",
            "config.py",
            "a/config.json",
            "a\\config.json",
        ] {
            parameters.assets[0].relative_path = path.into();
            assert!(parameters.validate().is_err(), "accepted {path}");
        }
        parameters = forecasting_bit().try_to_forecasting().unwrap();
        parameters.assets.push(parameters.assets[0].clone());
        assert!(
            parameters
                .validate()
                .unwrap_err()
                .to_string()
                .contains("Duplicate")
        );
        parameters = forecasting_bit().try_to_forecasting().unwrap();
        parameters.provider.provider_name = "custom:forecast".into();
        assert!(parameters.validate().is_err());
    }

    #[test]
    fn forecasting_user_cache_identity_changes_with_checkpoint_and_asset_sources() {
        let mut original = forecasting_bit();
        original.normalize_user_local_artifact_identity();
        assert!(original.has_matching_user_source_artifact_identity());
        let mut config_change = original.clone();
        config_change.parameters["assets"][0]["bit"] = Value::String("replacement-config".into());
        config_change.normalize_edited_user_local_artifact_identity(Some(&original));
        assert_eq!(original.hash, config_change.hash);
        assert_ne!(
            original.runtime_model_cache_key(),
            config_change.runtime_model_cache_key()
        );
        let mut source_change = original.clone();
        source_change.download_link = source_change
            .download_link
            .map(|source| source.replace(&"a".repeat(40), &"b".repeat(40)));
        source_change.normalize_edited_user_local_artifact_identity(Some(&original));
        assert_ne!(original.hash, source_change.hash);
    }

    #[test]
    fn forecasting_packs_canonicalize_origin_aliases_and_reject_cross_hub_fallbacks() {
        let root = forecasting_bit();
        let parameters = root.try_to_forecasting().unwrap();
        let asset = Bit {
            id: "model-config".into(),
            hub: "https://api.flow-like.com:443/".into(),
            ..Bit::default()
        };
        assert!(
            parameters.assets[0]
                .matches_reference(&asset, &root.hub)
                .unwrap()
        );
        let pack = root
            .validated_forecasting_pack(
                &parameters,
                BitPack {
                    bits: vec![asset.clone()],
                },
            )
            .unwrap();
        assert_eq!(pack.bits[1].hub, root.hub);
        let duplicate = BitPack {
            bits: vec![asset.clone(), asset.clone()],
        };
        assert!(
            root.validated_forecasting_pack(&parameters, duplicate)
                .is_err()
        );
        let mut foreign = asset;
        foreign.hub = "other.example.com".into();
        assert!(
            root.validated_forecasting_pack(
                &parameters,
                BitPack {
                    bits: vec![foreign]
                }
            )
            .is_err()
        );
    }

    #[tokio::test]
    async fn forecasting_packs_reload_from_the_bit_store_without_hub_access() {
        let temporary = tempfile::tempdir().unwrap();
        let store = LocalObjectStore::new(temporary.path().to_path_buf()).unwrap();
        let mut config = FlowLikeConfig::new();
        config.stores.bits_store = Some(FlowLikeStore::Local(store.into()));
        let state = Arc::new(FlowLikeState::new(
            config,
            crate::utils::http::HTTPClient::new_without_refetch(),
        ));
        let mut root = forecasting_bit();
        root.hub = "offline.invalid".into();
        let parameters = root.try_to_forecasting().unwrap();
        let path = root.forecasting_pack_cache_path(&parameters).unwrap();
        let pack = BitPack {
            bits: vec![
                root.clone(),
                Bit {
                    id: "model-config".into(),
                    hub: root.hub.clone(),
                    file_name: Some("config.json".into()),
                    ..Bit::default()
                },
            ],
        };
        compress_to_file_json(
            FlowLikeState::bit_store(&state).await.unwrap().as_generic(),
            path.clone(),
            &pack,
        )
        .await
        .unwrap();
        let cached = tokio::time::timeout(std::time::Duration::from_secs(1), root.pack(state))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(cached.bits.len(), 2);
        assert_eq!(cached.bits[1].id, "model-config");
        root.dependency_tree_hash = "updated-tree".into();
        assert_ne!(path, root.forecasting_pack_cache_path(&parameters).unwrap());
        let mut changed = parameters;
        changed.assets[0].bit = "different-config".into();
        assert_ne!(
            root.forecasting_pack_cache_path(&changed).unwrap(),
            root.forecasting_pack_cache_path(&root.try_to_forecasting().unwrap())
                .unwrap()
        );
    }

    #[tokio::test]
    async fn forecasting_packs_use_pinned_deployment_metadata_offline_and_keep_the_current_root() {
        let temporary = tempfile::tempdir().unwrap();
        let store = LocalObjectStore::new(temporary.path().to_path_buf()).unwrap();
        let mut config = FlowLikeConfig::new();
        config.stores.bits_store = Some(FlowLikeStore::Local(store.into()));
        let state = Arc::new(FlowLikeState::new(
            config,
            crate::utils::http::HTTPClient::new_without_refetch(),
        ));
        let mut root = forecasting_bit();
        root.hub = "offline.invalid".into();
        root.dependency_tree_hash = "standalone-pinned-pack".into();
        let mut stale_root = root.clone();
        stale_root.file_name = Some("stale.safetensors".into());
        let pack = BitPack {
            bits: vec![
                stale_root,
                Bit {
                    id: "model-config".into(),
                    hub: "https://offline.invalid/".into(),
                    file_name: Some("config.json".into()),
                    ..Bit::default()
                },
            ],
        };
        let store = FlowLikeState::bit_store(&state).await.unwrap().as_generic();
        compress_to_file_json(
            store.clone(),
            Path::from("deps-cache/bit-deps-standalone-pinned-pack.bin"),
            &pack,
        )
        .await
        .unwrap();
        let cached = tokio::time::timeout(std::time::Duration::from_secs(1), root.pack(state))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(cached.bits.len(), 2);
        assert_eq!(cached.bits[0].file_name, root.file_name);
        assert_eq!(cached.bits[1].hub, root.hub);
        let parameters = root.try_to_forecasting().unwrap();
        assert!(
            store
                .head(&root.forecasting_pack_cache_path(&parameters).unwrap())
                .await
                .is_ok()
        );
    }

    #[test]
    fn systemone_bit_has_its_own_parameters_and_local_artifact_identity() {
        let mut bit = Bit {
            id: "decision-model".into(),
            bit_type: BitTypes::SystemOne,
            parameters: flow_like_types::json::json!({
                "context_length": 512,
                "provider": {"provider_name": "Local"}
            }),
            download_link: Some("https://huggingface.co/ggml-org/Laya-GGUF/resolve/aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa/model.gguf".into()),
            file_name: Some("model.gguf".into()),
            size: Some(449_000_000),
            ..Bit::default()
        };
        assert!(bit.try_to_systemone().is_some());
        assert!(bit.try_to_llm().is_none());
        assert!(bit.try_to_vlm().is_none());
        assert_eq!(bit.try_to_context_length(), Some(512));
        assert_eq!(
            bit.try_to_served_provider().unwrap().model_id.as_deref(),
            Some("decision-model")
        );
        bit.normalize_user_local_artifact_identity();
        let old_key = bit.runtime_model_cache_key();
        let old = bit.clone();
        bit.download_link = bit
            .download_link
            .map(|url| url.replace(&"a".repeat(40), &"b".repeat(40)));
        bit.normalize_edited_user_local_artifact_identity(Some(&old));
        assert_ne!(old_key, bit.runtime_model_cache_key());
        assert_eq!(
            flow_like_types::json::to_value(&bit).unwrap()["type"],
            "SystemOne"
        );
    }

    fn local_vlm_bit(projection: Value) -> Bit {
        let mut params = std::collections::HashMap::new();
        params.insert("projection".to_string(), projection);
        let parameters = VLMParameters {
            context_length: 8192,
            provider: ModelProvider {
                api_surface: None,
                provider_name: "Local".to_string(),
                model_id: None,
                version: None,
                params: Some(params),
            },
            model_classification: BitModelClassification::default(),
            data_classification: None,
        };

        Bit {
            id: "my-vlm".into(),
            bit_type: BitTypes::Vlm,
            hash: "my-vlm".into(),
            dependency_tree_hash: "my-vlm".into(),
            hub: "https://api.flow-like.com".into(),
            download_link: Some("https://example.com/model.gguf".into()),
            file_name: Some("model.gguf".into()),
            size: Some(4_000),
            parameters: flow_like_types::json::to_value(parameters).unwrap(),
            ..Default::default()
        }
    }

    fn inline_mlx_files(
        weight_path: &str,
        weight_size: u64,
        include_processor: bool,
    ) -> Vec<Value> {
        let mut files = vec![
            flow_like_types::json::json!({
                "path": "config.json",
                "size": 100,
                "role": "config",
            }),
            flow_like_types::json::json!({
                "path": "tokenizer.json",
                "size": 200,
            }),
            flow_like_types::json::json!({
                "path": "tokenizer_config.json",
                "size": 300,
            }),
            flow_like_types::json::json!({
                "path": weight_path,
                "size": weight_size,
                "oid": "0123456789abcdef",
                "lfs_oid": "fedcba9876543210",
            }),
        ];
        if include_processor {
            files.push(flow_like_types::json::json!({
                "path": "processor_config.json",
                "size": 400,
            }));
        }
        files
    }

    fn inline_mlx_bit(
        bit_type: BitTypes,
        repo_id: &str,
        revision: &str,
        weight_path: &str,
        weight_size: u64,
        include_processor: bool,
    ) -> Bit {
        let provider = ModelProvider {
            api_surface: None,
            provider_name: MLX_PROVIDER_NAME.to_string(),
            model_id: Some(repo_id.to_string()),
            version: Some(revision.to_string()),
            params: None,
        };
        let mut parameters = match bit_type {
            BitTypes::Vlm => flow_like_types::json::to_value(VLMParameters {
                context_length: 8192,
                provider,
                model_classification: BitModelClassification::default(),
                data_classification: None,
            })
            .unwrap(),
            _ => flow_like_types::json::to_value(LLMParameters {
                context_length: 8192,
                provider,
                model_classification: BitModelClassification::default(),
                data_classification: None,
            })
            .unwrap(),
        };
        parameters.as_object_mut().unwrap().insert(
            "huggingface".to_string(),
            flow_like_types::json::json!({
                "schema": 1,
                "repo_id": repo_id,
                "revision": revision,
                "format": "mlx",
                "files": inline_mlx_files(weight_path, weight_size, include_processor),
            }),
        );

        Bit {
            id: "my-inline-mlx".into(),
            bit_type,
            hash: "my-inline-mlx".into(),
            dependency_tree_hash: "my-inline-mlx".into(),
            hub: "https://api.flow-like.com".into(),
            repository: Some(format!("https://huggingface.co/{repo_id}")),
            download_link: None,
            file_name: None,
            size: Some(0),
            parameters,
            ..Bit::default()
        }
    }

    fn inline_asset<'a>(assets: &'a [Bit], file_name: &str) -> &'a Bit {
        assets
            .iter()
            .find(|asset| asset.file_name.as_deref() == Some(file_name))
            .expect("inline MLX asset")
    }

    #[test]
    fn inline_mlx_manifest_derives_pinned_typed_artifacts() {
        let revision = "a".repeat(40);
        let bit = inline_mlx_bit(
            BitTypes::Llm,
            "owner/model",
            &revision,
            "weights/model shard.safetensors",
            4_000,
            false,
        );

        let assets = bit.inline_mlx_asset_bits().unwrap();
        assert_eq!(assets.len(), 4);
        assert_eq!(
            inline_asset(&assets, "config.json").bit_type,
            BitTypes::Config
        );
        assert_eq!(
            inline_asset(&assets, "tokenizer.json").bit_type,
            BitTypes::Tokenizer
        );
        assert_eq!(
            inline_asset(&assets, "tokenizer_config.json").bit_type,
            BitTypes::TokenizerConfig
        );
        let weights = inline_asset(&assets, "weights/model shard.safetensors");
        assert_eq!(weights.bit_type, BitTypes::File);
        assert_eq!(
            weights.download_link.as_deref(),
            Some(
                format!(
                    "https://huggingface.co/owner/model/resolve/{revision}/weights/model%20shard.safetensors?download=true"
                )
                .as_str()
            )
        );
        assert!(assets.iter().all(|asset| asset.hash == asset.id));
    }

    #[test]
    fn inline_mlx_artifact_identity_changes_with_source_path_or_size() {
        let revision = "a".repeat(40);
        let base = inline_mlx_bit(
            BitTypes::Llm,
            "owner/model",
            &revision,
            "weights/model.safetensors",
            4_000,
            false,
        )
        .inline_mlx_asset_bits()
        .unwrap();
        let other_repo = inline_mlx_bit(
            BitTypes::Llm,
            "owner/other-model",
            &revision,
            "weights/model.safetensors",
            4_000,
            false,
        )
        .inline_mlx_asset_bits()
        .unwrap();
        let other_path = inline_mlx_bit(
            BitTypes::Llm,
            "owner/model",
            &revision,
            "weights/renamed.safetensors",
            4_000,
            false,
        )
        .inline_mlx_asset_bits()
        .unwrap();
        let other_size = inline_mlx_bit(
            BitTypes::Llm,
            "owner/model",
            &revision,
            "weights/model.safetensors",
            4_001,
            false,
        )
        .inline_mlx_asset_bits()
        .unwrap();

        let base_id = &inline_asset(&base, "weights/model.safetensors").id;
        assert_ne!(
            base_id,
            &inline_asset(&other_repo, "weights/model.safetensors").id
        );
        assert_ne!(
            base_id,
            &inline_asset(&other_path, "weights/renamed.safetensors").id
        );
        assert_ne!(
            base_id,
            &inline_asset(&other_size, "weights/model.safetensors").id
        );
    }

    #[test]
    fn inline_mlx_runtime_cache_key_tracks_the_pinned_manifest_source() {
        let first = inline_mlx_bit(
            BitTypes::Llm,
            "owner/model",
            &"a".repeat(40),
            "weights/model.safetensors",
            4_000,
            false,
        );
        let mut reordered = first.clone();
        reordered.updated = "metadata-only-change".into();
        reordered.parameters["huggingface"]["files"]
            .as_array_mut()
            .expect("Hugging Face files")
            .reverse();
        let edited_revision = inline_mlx_bit(
            BitTypes::Llm,
            "owner/model",
            &"b".repeat(40),
            "weights/model.safetensors",
            4_000,
            false,
        );

        let first_key = first.mlx_runtime_model_cache_key().unwrap();
        assert!(first_key.starts_with("my-inline-mlx@mlx-source-"));
        assert_eq!(
            first_key,
            reordered.mlx_runtime_model_cache_key().unwrap(),
            "manifest order and display metadata do not change the model source"
        );
        assert_ne!(
            first_key,
            edited_revision.mlx_runtime_model_cache_key().unwrap(),
            "a new pinned revision must not reuse the loaded MLX runtime"
        );
    }

    #[test]
    fn curated_mlx_runtime_cache_key_tracks_root_and_dependency_tree_identity() {
        let mut first = inline_mlx_bit(
            BitTypes::Vlm,
            "owner/model",
            &"a".repeat(40),
            "weights/model.safetensors",
            4_000,
            true,
        );
        first
            .parameters
            .as_object_mut()
            .expect("MLX parameters")
            .remove("huggingface");
        first.hash = "curated-root-hash".into();
        first.dependencies = vec!["hub:weights".into(), "hub:tokenizer".into()];
        first.dependency_tree_hash = "curated-tree-a".into();

        let mut reordered = first.clone();
        reordered.dependencies.reverse();
        reordered.updated = "metadata-only-change".into();
        let mut edited_tree = first.clone();
        edited_tree.dependency_tree_hash = "curated-tree-b".into();
        let mut edited_root = first.clone();
        edited_root.hash = "other-curated-root-hash".into();

        let first_key = first.mlx_runtime_model_cache_key().unwrap();
        assert_eq!(
            first_key,
            reordered.mlx_runtime_model_cache_key().unwrap(),
            "dependency order and display metadata do not change the model source"
        );
        assert_ne!(
            first_key,
            edited_tree.mlx_runtime_model_cache_key().unwrap(),
            "a new dependency tree must not reuse the loaded MLX runtime"
        );
        assert_ne!(
            first_key,
            edited_root.mlx_runtime_model_cache_key().unwrap(),
            "a new root source must not reuse the loaded MLX runtime"
        );
    }

    #[test]
    fn inline_mlx_manifest_rejects_unsafe_or_incomplete_layouts() {
        let revision = "a".repeat(40);
        let unsafe_path = inline_mlx_bit(
            BitTypes::Llm,
            "owner/model",
            &revision,
            "../model.safetensors",
            4_000,
            false,
        );
        assert!(unsafe_path.inline_mlx_asset_bits().is_err());

        let missing_processor = inline_mlx_bit(
            BitTypes::Vlm,
            "owner/model",
            &revision,
            "model.safetensors",
            4_000,
            false,
        );
        assert!(missing_processor.inline_mlx_asset_bits().is_err());

        let invalid_revision = inline_mlx_bit(
            BitTypes::Llm,
            "owner/model",
            "main",
            "model.safetensors",
            4_000,
            false,
        );
        assert!(invalid_revision.inline_mlx_asset_bits().is_err());
    }

    #[tokio::test]
    async fn pack_carries_inline_mlx_assets_without_asking_a_hub() {
        let temp_dir = tempfile::tempdir().unwrap();
        let mut config: FlowLikeConfig = FlowLikeConfig::new();
        let store = LocalObjectStore::new(temp_dir.path().to_path_buf()).unwrap();
        config.stores.bits_store = Some(FlowLikeStore::Local(store.into()));
        let http_client = crate::utils::http::HTTPClient::new_without_refetch();
        let state = Arc::new(FlowLikeState::new(config, http_client));
        let bit = inline_mlx_bit(
            BitTypes::Vlm,
            "owner/model",
            &"a".repeat(40),
            "model.safetensors",
            4_000,
            true,
        );

        let pack = bit.pack(state).await.unwrap();
        assert_eq!(pack.bits.len(), 6);
        assert!(pack.bits.iter().any(|candidate| candidate.id == bit.id));
        assert!(
            pack.bits
                .iter()
                .any(|candidate| candidate.file_name.as_deref() == Some("processor_config.json"))
        );
    }

    fn inline_gemma2_bit() -> Bit {
        flow_like_types::json::from_str(include_str!(
            "../../../model-provider/tests/fixtures/gemma2/bit.json"
        ))
        .unwrap()
    }

    #[test]
    fn inline_embedding_sources_become_content_verified_leaf_bits() {
        let bit = inline_gemma2_bit();
        assert!(bit.try_to_embedding().is_some());
        let assets = bit.inline_embedding_asset_bits().unwrap();
        assert_eq!(assets.len(), 10);
        assert_eq!(
            assets.iter().map(|asset| asset.size.unwrap()).sum::<u64>(),
            505_137_077
        );
        for asset in assets {
            assert!(asset.dependencies.is_empty());
            assert_ne!(asset.hash, asset.id);
            assert!(!asset.has_matching_user_source_artifact_identity());
            let digest = asset.content_digest(&bit).unwrap();
            assert_eq!(digest.algorithm, BitDigestAlgorithm::Blake3);
            assert_eq!(digest.hex, asset.hash);
            let name = asset.file_name.as_deref().unwrap();
            assert!(!name.contains(['/', '\\']));
            assert!(
                asset
                    .download_link
                    .as_deref()
                    .unwrap()
                    .contains("/resolve/daa72c51243991dfcaf9f9137d2c573d8f7790c0/")
            );
        }
        let mut invalid = bit.clone();
        invalid.parameters["embedding"]["artifacts"]["backbone"]["bit"] =
            flow_like_types::json::json!(bit.id);
        assert!(invalid.inline_embedding_asset_bits().is_err());
        invalid = bit.clone();
        invalid.parameters["embedding"]["artifacts"]["backbone"]["source"]["hash"] =
            flow_like_types::json::json!("unverified");
        assert!(invalid.inline_embedding_asset_bits().is_err());
        invalid = bit;
        invalid.parameters["embedding"]["artifacts"]["backbone"]["path"] =
            flow_like_types::json::json!("../model.onnx");
        assert!(invalid.inline_embedding_asset_bits().is_err());
    }

    #[tokio::test]
    async fn pack_carries_inline_embedding_assets_without_asking_a_hub() {
        let temp_dir = tempfile::tempdir().unwrap();
        let mut config = FlowLikeConfig::new();
        let store = LocalObjectStore::new(temp_dir.path().to_path_buf()).unwrap();
        config.stores.bits_store = Some(FlowLikeStore::Local(store.into()));
        let state = Arc::new(FlowLikeState::new(
            config,
            crate::utils::http::HTTPClient::new_without_refetch(),
        ));
        let mut bit = inline_gemma2_bit();
        for explicit_dependencies in [false, true] {
            if explicit_dependencies {
                bit.dependencies = bit
                    .inline_embedding_asset_bits()
                    .unwrap()
                    .into_iter()
                    .map(|asset| asset.id)
                    .collect();
            }
            let pack = bit.pack(state.clone()).await.unwrap();
            assert_eq!(pack.bits.len(), 11);
            assert_eq!(
                pack.bits
                    .iter()
                    .filter(|candidate| candidate.id == bit.id)
                    .count(),
                1
            );
            assert!(
                pack.bits
                    .iter()
                    .any(|candidate| candidate.file_name.as_deref() == Some("model_q4.onnx_data"))
            );
        }
    }

    #[test]
    fn legacy_embedding_bits_do_not_gain_inline_dependencies() {
        let fixture: Value = flow_like_types::json::from_str(include_str!(
            "../../../model-provider/tests/fixtures/embedding_parity/manifest.json"
        ))
        .unwrap();
        for entry in fixture["models"].as_array().unwrap() {
            let mut bit: Bit = flow_like_types::json::from_value(entry["bit"].clone()).unwrap();
            assert!(
                bit.inline_embedding_asset_bits().unwrap().is_empty(),
                "{}",
                bit.id
            );
            bit.parameters["embedding"] = Value::Null;
            assert!(
                bit.inline_embedding_asset_bits().unwrap().is_empty(),
                "{} with a null recipe",
                bit.id
            );
        }
    }

    #[test]
    fn projection_bit_materialises_an_inline_projector() {
        let bit = local_vlm_bit(flow_like_types::json::json!({
            "download_link": " https://example.com/mmproj-F16.gguf ",
            "file_name": "mmproj-F16.gguf",
            "size": 700,
        }));

        let projector = bit.projection_bit().expect("projector");
        assert!(projector.id.starts_with(USER_SOURCE_ARTIFACT_ID_PREFIX));
        assert_eq!(projector.bit_type, BitTypes::Projection);
        // hash == id keeps the trust-on-first-use download contract, while the
        // source-derived id prevents stale same-name/same-size reuse.
        assert_eq!(projector.hash, projector.id);
        assert!(projector.has_matching_user_source_artifact_identity());
        assert_eq!(
            projector.download_link.as_deref(),
            Some("https://example.com/mmproj-F16.gguf")
        );
        assert_eq!(projector.file_name.as_deref(), Some("mmproj-F16.gguf"));
        assert_eq!(projector.size, Some(700));
        assert_eq!(projector.hub, bit.hub);
    }

    #[test]
    fn projection_bit_ignores_incomplete_specs() {
        assert!(local_vlm_bit(Value::Null).projection_bit().is_none());
        assert!(
            local_vlm_bit(flow_like_types::json::json!({ "file_name": "mmproj.gguf" }))
                .projection_bit()
                .is_none()
        );
        assert!(
            local_vlm_bit(flow_like_types::json::json!({
                "download_link": "   ",
                "file_name": "mmproj.gguf",
            }))
            .projection_bit()
            .is_none()
        );
    }

    #[tokio::test]
    async fn pack_carries_the_projector_without_asking_a_hub() {
        let temp_dir = tempfile::tempdir().unwrap();
        let mut config: FlowLikeConfig = FlowLikeConfig::new();
        let store = LocalObjectStore::new(temp_dir.path().to_path_buf()).unwrap();
        config.stores.bits_store = Some(FlowLikeStore::Local(store.into()));
        let http_client = crate::utils::http::HTTPClient::new_without_refetch();
        let state = Arc::new(FlowLikeState::new(config, http_client));

        let bit = local_vlm_bit(flow_like_types::json::json!({
            "download_link": "https://example.com/mmproj-F16.gguf",
            "file_name": "mmproj-F16.gguf",
            "size": 700,
        }));

        // No dependency ids, so this must resolve offline — a user bit has no hub entry.
        let pack = bit.pack(state).await.unwrap();
        assert_eq!(pack.bits.len(), 2);
        assert!(pack.bits.iter().any(|b| b.id == "my-vlm"));
        assert!(pack.bits.iter().any(|b| b.bit_type == BitTypes::Projection
            && b.id.starts_with(USER_SOURCE_ARTIFACT_ID_PREFIX)));
    }

    #[test]
    fn user_gguf_source_identity_changes_for_a_new_pinned_url() {
        let revision_a = "a".repeat(40);
        let revision_b = "b".repeat(40);
        let mut first = local_vlm_bit(Value::Null);
        first.download_link = Some(format!(
            "https://huggingface.co/owner/model/resolve/{revision_a}/model.gguf"
        ));
        first.normalize_user_local_artifact_identity();

        let mut second = local_vlm_bit(Value::Null);
        second.download_link = Some(format!(
            "https://huggingface.co/owner/model/resolve/{revision_b}/model.gguf"
        ));
        second.normalize_user_local_artifact_identity();

        assert_eq!(first.id, second.id);
        assert_eq!(first.file_name, second.file_name);
        assert_eq!(first.size, second.size);
        assert_ne!(first.hash, second.hash);
        assert_ne!(first.dependency_tree_hash, second.dependency_tree_hash);
        assert_ne!(
            first.runtime_model_cache_key(),
            second.runtime_model_cache_key()
        );
        assert!(first.has_matching_user_source_artifact_identity());
        assert!(second.has_matching_user_source_artifact_identity());
    }

    #[test]
    fn lowercase_local_provider_normalizes_user_artifact_identity() {
        let mut bit = local_vlm_bit(Value::Null);
        let mut parameters: VLMParameters =
            flow_like_types::json::from_value(bit.parameters.clone())
                .expect("VLM parameters deserialize");
        parameters.provider.provider_name = "local".to_string();
        bit.parameters =
            flow_like_types::json::to_value(parameters).expect("VLM parameters serialize");

        bit.normalize_user_local_artifact_identity();

        assert!(bit.has_matching_user_source_artifact_identity());
        assert!(bit.hash.starts_with(USER_SOURCE_ARTIFACT_ID_PREFIX));
    }

    #[test]
    fn user_projector_source_identity_invalidates_the_pack_and_runtime_cache() {
        let projection = |revision: &str| {
            flow_like_types::json::json!({
                "download_link": format!(
                    "https://huggingface.co/owner/model/resolve/{revision}/mmproj.gguf"
                ),
                "file_name": "mmproj.gguf",
                "size": 700,
            })
        };
        let mut first = local_vlm_bit(projection(&"a".repeat(40)));
        let mut second = local_vlm_bit(projection(&"b".repeat(40)));

        let first_projection = first.projection_bit().expect("first projector");
        let second_projection = second.projection_bit().expect("second projector");
        assert_eq!(first_projection.file_name, second_projection.file_name);
        assert_eq!(first_projection.size, second_projection.size);
        assert_ne!(first_projection.hash, second_projection.hash);

        first.normalize_user_local_artifact_identity();
        second.normalize_user_local_artifact_identity();
        assert_ne!(first.dependency_tree_hash, second.dependency_tree_hash);
        assert_ne!(
            first.runtime_model_cache_key(),
            second.runtime_model_cache_key()
        );
    }

    #[test]
    fn explicit_content_hash_is_preserved_only_for_an_unchanged_source() {
        let verified_hash = "c".repeat(64);
        let mut previous = local_vlm_bit(Value::Null);
        previous.hash = verified_hash.clone();
        previous.download_link = Some(format!(
            "https://huggingface.co/owner/model/resolve/{}/model.gguf",
            "a".repeat(40)
        ));
        previous.normalize_user_local_artifact_identity();

        let mut unchanged = previous.clone();
        unchanged.normalize_edited_user_local_artifact_identity(Some(&previous));
        assert_eq!(unchanged.hash, verified_hash);

        let mut edited = previous.clone();
        edited.download_link = Some(format!(
            "https://huggingface.co/owner/model/resolve/{}/model.gguf",
            "b".repeat(40)
        ));
        edited.normalize_edited_user_local_artifact_identity(Some(&previous));

        assert_ne!(edited.hash, verified_hash);
        assert!(edited.has_matching_user_source_artifact_identity());
        assert_ne!(previous.dependency_tree_hash, edited.dependency_tree_hash);
    }

    #[tokio::test]
    async fn test_download_skips_and_succeeds_without_links() {
        let temp_dir = tempfile::tempdir().unwrap();
        let mut config: FlowLikeConfig = FlowLikeConfig::new();
        let store = LocalObjectStore::new(temp_dir.path().to_path_buf()).unwrap();
        config.stores.bits_store = Some(FlowLikeStore::Local(store.into()));
        let http_client = crate::utils::http::HTTPClient::new_without_refetch();
        let state = FlowLikeState::new(config, http_client);
        let state = Arc::new(state);

        let proxied_bit = Bit {
            id: "proxied".into(),
            bit_type: BitTypes::Other,
            meta: Default::default(),
            authors: vec![],
            repository: None,
            download_link: None,
            file_name: None,
            hash: "hash_proxied".into(),
            size: Some(123),
            hub: "hub".into(),
            parameters: Value::Null,
            version: None,
            license: None,
            dependencies: vec![],
            dependency_tree_hash: "hash_proxied".into(),
            created: chrono::Utc::now().to_rfc3339(),
            updated: chrono::Utc::now().to_rfc3339(),
            ..Default::default()
        };

        let zero_size_bit = Bit {
            id: "zero".into(),
            bit_type: BitTypes::Other,
            meta: Default::default(),
            authors: vec![],
            repository: None,
            download_link: Some("http://example.com/file.bin".into()),
            file_name: Some("file.bin".into()),
            hash: "hash_zero".into(),
            size: Some(0),
            hub: "hub".into(),
            parameters: Value::Null,
            version: None,
            license: None,
            dependencies: vec![],
            dependency_tree_hash: "hash_zero".into(),
            created: chrono::Utc::now().to_rfc3339(),
            updated: chrono::Utc::now().to_rfc3339(),
            ..Default::default()
        };

        let pack = BitPack {
            bits: vec![proxied_bit.clone(), zero_size_bit.clone()],
        };
        let result = pack.download(state, None).await.unwrap();
        assert!(result.iter().any(|b| b.id == proxied_bit.id));
        assert!(!result.iter().any(|b| b.id == zero_size_bit.id));
    }

    #[test]
    fn pack_size_uses_the_full_storage_artifact_key() {
        let first = Bit {
            hash: "shared-content-hash".into(),
            file_name: Some("config.json".into()),
            size: Some(10),
            ..Bit::default()
        };
        let second = Bit {
            id: "second".into(),
            hash: first.hash.clone(),
            file_name: Some("tokenizer.json".into()),
            size: Some(10),
            ..Bit::default()
        };
        let exact_duplicate = Bit {
            id: "duplicate".into(),
            ..first.clone()
        };

        assert_eq!(
            BitPack {
                bits: vec![first, second, exact_duplicate],
            }
            .size(),
            20
        );
    }

    fn llm_bit(id: &str, provider_name: &str, model_id: Option<&str>) -> Bit {
        let parameters = LLMParameters {
            context_length: 4096,
            provider: ModelProvider {
                api_surface: None,
                provider_name: provider_name.to_string(),
                model_id: model_id.map(str::to_string),
                version: Some("v1".to_string()),
                params: None,
            },
            model_classification: BitModelClassification::default(),
            data_classification: None,
        };
        Bit {
            id: id.to_string(),
            bit_type: BitTypes::Llm,
            parameters: flow_like_types::json::to_value(parameters).unwrap(),
            ..Bit::default()
        }
    }

    #[test]
    fn image_models_draw_by_name_unless_their_output_modalities_say_otherwise() {
        for model in [
            "gemini-2.5-flash-image",
            "google/gemini-3-pro-image-preview",
            "openai/gpt-5-image-mini",
        ] {
            assert!(
                llm_bit("b", "openrouter", Some(model)).draws_images(),
                "{model}"
            );
        }
        for model in [
            "gemini-2.5-flash",
            "anthropic/claude-sonnet-4.5",
            "imagery-7b",
        ] {
            assert!(
                !llm_bit("b", "openrouter", Some(model)).draws_images(),
                "{model}"
            );
        }

        let mut declared = llm_bit("b", "openai", Some("gpt-5"));
        declared.parameters["output_modalities"] = flow_like_types::json::json!(["text", "image"]);
        assert!(declared.draws_images());
        let mut text_only = llm_bit("b", "gemini", Some("gemini-2.5-flash-image"));
        text_only.parameters["output_modalities"] = flow_like_types::json::json!(["text"]);
        assert!(!text_only.draws_images());

        let mut catalog = llm_bit("b", "openrouter", Some("google/gemini-3-pro"));
        catalog.parameters["capabilities"] =
            flow_like_types::json::json!({"output_modalities": ["image", "text"]});
        assert!(catalog.draws_images());
        catalog.parameters["capabilities"]["output_modalities"] =
            flow_like_types::json::json!(["text"]);
        catalog.parameters["output_modalities"] = flow_like_types::json::json!(["image"]);
        assert!(!catalog.draws_images());

        let mut generator = llm_bit("b", "openai", Some("gpt-5-image"));
        generator.bit_type = BitTypes::ImageGeneration;
        assert!(!generator.draws_images());
    }

    #[test]
    fn served_provider_binds_a_missing_model_id_to_the_bit_id() {
        let bit = llm_bit("o1bygitpw14myg943sh4vjgz", "Local", None);

        let provider = bit.try_to_served_provider().unwrap();

        assert_eq!(
            provider.model_id.as_deref(),
            Some("o1bygitpw14myg943sh4vjgz")
        );
        assert_eq!(provider.provider_name, "Local");
        assert_eq!(provider.version.as_deref(), Some("v1"));
    }

    #[test]
    fn served_provider_treats_an_empty_model_id_as_missing() {
        let bit = llm_bit("local-gguf", "Local", Some(""));

        let provider = bit.try_to_served_provider().unwrap();

        assert_eq!(provider.model_id.as_deref(), Some("local-gguf"));
    }

    #[test]
    fn served_provider_keeps_an_explicit_model_id() {
        let bit = llm_bit("imported-gguf", "Local", Some("unsloth/Qwen3-4B-GGUF"));

        let provider = bit.try_to_served_provider().unwrap();

        assert_eq!(provider.model_id.as_deref(), Some("unsloth/Qwen3-4B-GGUF"));
    }

    #[test]
    fn served_provider_binds_local_vision_bits() {
        let bit = local_vlm_bit(flow_like_types::json::json!({"file_name": "mmproj.gguf"}));

        let provider = bit.try_to_served_provider().unwrap();

        assert_eq!(provider.model_id.as_deref(), Some("my-vlm"));
        assert!(
            provider
                .params
                .is_some_and(|params| params.contains_key("projection"))
        );
    }

    #[test]
    fn served_provider_is_none_for_bits_without_a_provider() {
        let bit = Bit {
            id: "not-a-model".to_string(),
            bit_type: BitTypes::Other,
            ..Bit::default()
        };

        assert!(bit.try_to_served_provider().is_none());
    }

    #[test]
    fn mlx_provider_is_recognized_only_for_language_model_bits() {
        let parameters = LLMParameters {
            context_length: 4096,
            provider: ModelProvider {
                api_surface: None,
                provider_name: "mlx".to_string(),
                model_id: Some("mlx-community/test".to_string()),
                version: None,
                params: None,
            },
            model_classification: BitModelClassification::default(),
            data_classification: None,
        };
        let mut bit = Bit {
            bit_type: BitTypes::Llm,
            parameters: flow_like_types::json::to_value(parameters).unwrap(),
            ..Bit::default()
        };

        assert!(bit.is_mlx_model());
        bit.bit_type = BitTypes::Other;
        assert!(!bit.is_mlx_model());
    }

    #[cfg(not(all(
        target_arch = "aarch64",
        any(
            target_os = "macos",
            all(target_os = "ios", not(any(target_abi = "sim", target_abi = "macabi")))
        )
    )))]
    #[test]
    fn mlx_capability_is_false_off_supported_apple_devices() {
        assert!(!can_host_mlx());
    }

    #[test]
    fn sources_and_digests_match_the_shared_fixture() {
        let fixture: Value =
            flow_like_types::json::from_str(include_str!("../fixtures/bit-sources.json")).unwrap();
        let cases = fixture["cases"].as_array().unwrap();
        assert!(cases.len() >= 10);
        for case in cases {
            let name = case["name"].as_str().unwrap();
            let bit: Bit = flow_like_types::json::from_value(case["bit"].clone()).unwrap();
            let root: Bit = case
                .get("root")
                .map(|root| flow_like_types::json::from_value(root.clone()).unwrap())
                .unwrap_or_else(|| bit.clone());
            assert_eq!(
                flow_like_types::json::to_value(bit_sources(&bit, &root)).unwrap(),
                case["sources"],
                "{name}"
            );
            assert_eq!(
                flow_like_types::json::to_value(bit.content_digest(&root)).unwrap(),
                case["digest"],
                "{name}"
            );
        }
    }
}
