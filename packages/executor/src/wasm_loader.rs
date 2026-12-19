//! WASM package loader for server-side execution
//!
//! Downloads pre-compiled `.cwasm` artifacts via presigned URLs provided
//! by the API, verifies blake3 checksums, and registers them into the
//! node registry so boards referencing WASM nodes can execute.

use crate::error::ExecutorError;
use crate::types::WasmPackageRef;
use flow_like::flow::board::Board;
use flow_like::flow::node::NodeLogic;
use flow_like_types::dispatch::{cached_cwasm_name, PACKAGE_CACHE_ENV};
use flow_like_wasm::limits::{fuel_for_timeout, WasmLimits};
#[cfg(test)]
use flow_like_wasm::limits::{DEFAULT_FUEL_LIMIT, FUEL_PER_SECOND};
use flow_like_wasm::{
    LoadedWasm, PackagePermissions, WasmConfig, WasmEngine, WasmModule, WasmNodeLogic,
    WasmSecurityConfig,
};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock};
use std::time::Duration;
use tokio::io::AsyncWriteExt;
use tokio::sync::OnceCell;

pub(crate) struct WasmLoadReport {
    pub nodes: Vec<Arc<dyn NodeLogic>>,
    /// Packages that did not load, with the reason.
    pub failed_packages: BTreeMap<String, String>,
}

static WASM_ENGINE: OnceCell<Arc<WasmEngine>> = OnceCell::const_new();
const WASM_DOWNLOAD_CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// A download fails once no bytes arrive for this long. There is no total limit: a large
/// package takes as long as its size needs.
const WASM_DOWNLOAD_READ_TIMEOUT: Duration = Duration::from_secs(60);
/// The longest load error a run's message carries for one package.
const FAILURE_DETAIL_CHARS: usize = 400;
/// Wasmtime's context when a file's mount refuses executable mappings.
const NOEXEC_MAPPING_ERROR: &str = "unable to make memory executable";

static WASM_HTTP_CLIENT: LazyLock<reqwest::Client> = LazyLock::new(|| {
    reqwest::Client::builder()
        .connect_timeout(WASM_DOWNLOAD_CONNECT_TIMEOUT)
        .read_timeout(WASM_DOWNLOAD_READ_TIMEOUT)
        .build()
        .unwrap_or_default()
});
/// Nodes registered by one WASM package, keyed by the package cache key.
type WasmPackageNodeCache = moka::sync::Cache<String, Arc<Vec<Arc<dyn NodeLogic>>>>;

static WASM_PACKAGE_CACHE: LazyLock<WasmPackageNodeCache> = LazyLock::new(|| {
    moka::sync::Cache::builder()
        .max_capacity(256)
        .time_to_live(Duration::from_secs(30 * 60))
        .time_to_idle(Duration::from_secs(10 * 60))
        .build()
});

async fn wasm_engine() -> Result<Arc<WasmEngine>, ExecutorError> {
    WASM_ENGINE
        .get_or_try_init(|| async {
            let engine = Arc::new(WasmEngine::new(WasmConfig::default()).map_err(|e| {
                ExecutorError::Execution(format!("Failed to create WASM engine: {}", e))
            })?);
            engine.start_epoch_ticker();
            Ok::<Arc<WasmEngine>, ExecutorError>(engine)
        })
        .await
        .cloned()
}

fn package_cache_key(app_id: &str, package_id: &str, pkg_ref: &WasmPackageRef) -> String {
    // Definitions and compiled code contain no board or run state. Keep the
    // app boundary, but reuse them across boards and rotating presigned URLs.
    serde_json::json!([
        app_id,
        package_id,
        pkg_ref.version,
        pkg_ref.wasm_hash,
        pkg_ref.cwasm_checksum,
        pkg_ref.permissions,
        flow_like_wasm::aot_cache::WASM_ARTIFACT_VERSION,
    ])
    .to_string()
}

/// The package-wide security settings the manifest sets: memory and time limits and the host
/// allowlist. A ref without permissions comes from an API that does not send them and gets the
/// default limits; permissions that cannot be read refuse the package rather than widen it.
fn package_security(
    package_id: &str,
    pkg_ref: &WasmPackageRef,
) -> Result<WasmSecurityConfig, ExecutorError> {
    let Some(permissions) = &pkg_ref.permissions else {
        return Ok(WasmSecurityConfig::default());
    };
    let permissions: PackagePermissions =
        serde_json::from_value(permissions.clone()).map_err(|e| {
            ExecutorError::Execution(format!(
                "Unreadable permissions for {} v{}: {}",
                package_id, pkg_ref.version, e
            ))
        })?;
    let mut security: WasmSecurityConfig = permissions.to_security_config();
    security.limits.memory_limit =
        capped_memory(package_id, security.limits.memory_limit, memory_ceiling());
    cap_time_and_fuel(
        package_id,
        &mut security.limits,
        timeout_ceiling(),
        fuel_ceiling(),
    );
    Ok(security)
}

/// Cap the timeout and recompute the fuel from the capped timeout, so fuel never exceeds what
/// the capped timeout implies; an optional hard fuel cap applies on top.
fn cap_time_and_fuel(
    package_id: &str,
    limits: &mut WasmLimits,
    timeout_ceiling: Duration,
    fuel_ceiling: Option<u64>,
) {
    let timeout = capped_timeout(package_id, limits.timeout, timeout_ceiling);
    if timeout != limits.timeout {
        limits.timeout = timeout;
        limits.fuel_limit = fuel_for_timeout(timeout).min(limits.fuel_limit);
    }
    if let Some(max_fuel) = fuel_ceiling {
        limits.fuel_limit = limits.fuel_limit.min(max_fuel);
    }
}

/// The longest tier (`maximum`, 30 min) fits the ECS/Azure/GCP run deadline of about an hour. The
/// run deadline bounds every run anyway. Lambda deployments (900 s hard stop) lower the ceiling
/// to their invocation budget with `set_deployment_timeout_ceiling`, or the operator sets
/// `EXECUTOR_WASM_MAX_TIMEOUT_SECS=870`.
const DEFAULT_TIMEOUT_CEILING_SECS: u64 = 1800;

/// Ceiling a deployment imposes on itself (0 = none), for example the Lambda invocation budget.
static DEPLOYMENT_TIMEOUT_CEILING_SECS: AtomicU64 = AtomicU64::new(0);

/// Lower the per-call timeout ceiling to what this deployment can actually run. The lowest of
/// this, `EXECUTOR_WASM_MAX_TIMEOUT_SECS` and the default applies.
pub fn set_deployment_timeout_ceiling(ceiling: Duration) {
    DEPLOYMENT_TIMEOUT_CEILING_SECS.store(ceiling.as_secs(), Ordering::Relaxed);
}

/// Read a positive integer from the environment; a set but unusable value is logged and ignored
/// instead of silently changing a limit.
fn positive_env(name: &str) -> Option<u64> {
    let value = std::env::var(name).ok()?;
    match value.trim().parse::<u64>() {
        Ok(parsed) if parsed > 0 => Some(parsed),
        _ => {
            tracing::warn!(variable = name, value = %value, "Ignoring invalid executor limit; expected a positive integer");
            None
        }
    }
}

/// The longest per-call timeout, and so the most fuel, a package may get on this executor,
/// `EXECUTOR_WASM_MAX_TIMEOUT_SECS`. An invalid value falls back to the default ceiling.
fn timeout_ceiling() -> Duration {
    let secs =
        positive_env("EXECUTOR_WASM_MAX_TIMEOUT_SECS").unwrap_or(DEFAULT_TIMEOUT_CEILING_SECS);
    let deployment = DEPLOYMENT_TIMEOUT_CEILING_SECS.load(Ordering::Relaxed);
    Duration::from_secs(if deployment > 0 {
        secs.min(deployment)
    } else {
        secs
    })
}

/// Optional hard cap on the fuel of one call, `EXECUTOR_WASM_MAX_FUEL`. An invalid value is
/// logged and ignored; the timeout ceiling still bounds fuel.
fn fuel_ceiling() -> Option<u64> {
    positive_env("EXECUTOR_WASM_MAX_FUEL")
}

fn capped_timeout(package_id: &str, requested: Duration, ceiling: Duration) -> Duration {
    if requested > ceiling {
        tracing::warn!(
            package_id = %package_id,
            requested_secs = requested.as_secs(),
            ceiling_secs = ceiling.as_secs(),
            "Package asks for a longer timeout than this executor allows; capping it"
        );
    }
    requested.min(ceiling)
}

const DEFAULT_MEMORY_CEILING_MB: usize = 1024;

/// The most memory one package instance may get on this executor, `EXECUTOR_WASM_MAX_MEMORY_MB`.
fn memory_ceiling() -> usize {
    std::env::var("EXECUTOR_WASM_MAX_MEMORY_MB")
        .ok()
        .and_then(|value| value.trim().parse::<usize>().ok())
        .filter(|mb| *mb > 0)
        .unwrap_or(DEFAULT_MEMORY_CEILING_MB)
        .saturating_mul(1024 * 1024)
}

fn capped_memory(package_id: &str, requested: usize, ceiling: usize) -> usize {
    if requested > ceiling {
        tracing::warn!(
            package_id = %package_id,
            requested_bytes = requested,
            ceiling_bytes = ceiling,
            "Package asks for more memory than this executor allows; capping it"
        );
    }
    requested.min(ceiling)
}

/// Load WASM packages from presigned URLs and return node logic instances.
///
/// For each package, downloads the pre-compiled `.cwasm` artifact and its blake3
/// checksum via presigned URLs, verifies integrity, deserializes, and extracts
/// node definitions.
pub(crate) async fn load_wasm_packages(
    app_id: &str,
    board_id: &str,
    _board_version: Option<(u32, u32, u32)>,
    wasm_packages: &HashMap<String, WasmPackageRef>,
) -> Result<WasmLoadReport, ExecutorError> {
    if wasm_packages.is_empty() {
        return Ok(WasmLoadReport {
            nodes: Vec::new(),
            failed_packages: BTreeMap::new(),
        });
    }

    let engine = wasm_engine().await?;
    let http = &*WASM_HTTP_CLIENT;
    let mut all_nodes: Vec<Arc<dyn NodeLogic>> = Vec::new();
    let mut failed_packages = BTreeMap::new();

    let loads = wasm_packages.iter().map(|(package_id, pkg_ref)| {
        let engine = &engine;
        async move {
            let cache_key = package_cache_key(app_id, package_id, pkg_ref);
            if let Some(cached_nodes) = WASM_PACKAGE_CACHE.get(&cache_key) {
                tracing::debug!(
                    app_id = %app_id,
                    board_id = %board_id,
                    package_id = %package_id,
                    version = %pkg_ref.version,
                    node_count = cached_nodes.len(),
                    "WASM package cache hit"
                );
                return (package_id, Ok(cached_nodes));
            }

            match load_single_package(engine, http, package_id, pkg_ref).await {
                Ok(nodes) => {
                    tracing::info!(
                        package_id = %package_id,
                        version = %pkg_ref.version,
                        node_count = nodes.len(),
                        "Loaded WASM package"
                    );
                    let nodes = Arc::new(nodes);
                    WASM_PACKAGE_CACHE.insert(cache_key, nodes.clone());
                    (package_id, Ok(nodes))
                }
                Err(e) => {
                    tracing::error!(
                        package_id = %package_id,
                        version = %pkg_ref.version,
                        error = %e,
                        "Failed to load WASM package"
                    );
                    (package_id, Err(e.to_string()))
                }
            }
        }
    });

    for (package_id, nodes) in futures_util::future::join_all(loads).await {
        match nodes {
            Ok(nodes) => all_nodes.extend(nodes.iter().cloned()),
            Err(error) => {
                failed_packages.insert(package_id.clone(), error);
            }
        }
    }

    Ok(WasmLoadReport {
        nodes: all_nodes,
        failed_packages,
    })
}

/// `package: reason` for each package that did not load, for the run's error message.
pub(crate) fn describe_failed_packages(failed: &BTreeMap<String, String>) -> String {
    failed
        .iter()
        .map(|(package_id, error)| {
            let detail: String = error.chars().take(FAILURE_DETAIL_CHARS).collect();
            format!("{package_id}: {detail}")
        })
        .collect::<Vec<_>>()
        .join("; ")
}

pub(crate) fn unavailable_board_wasm_packages(
    board: &Board,
    wasm_packages: Option<&HashMap<String, WasmPackageRef>>,
    failed_packages: &BTreeMap<String, String>,
) -> Vec<String> {
    let available = match wasm_packages {
        Some(packages) if !packages.is_empty() => packages,
        _ => {
            let mut required = BTreeSet::new();
            collect_required_packages(board, &mut required);
            return required.into_iter().collect();
        }
    };

    let mut missing = BTreeSet::new();
    let mut required = BTreeSet::new();
    collect_required_packages(board, &mut required);
    for package_id in required {
        if !available.contains_key(&package_id) || failed_packages.contains_key(&package_id) {
            missing.insert(package_id);
        }
    }

    missing.into_iter().collect()
}

fn collect_required_packages(board: &Board, package_ids: &mut BTreeSet<String>) {
    for node in board.nodes.values() {
        if let Some(wasm) = &node.wasm {
            package_ids.insert(wasm.package_id.clone());
        }
    }

    for layer in board.layers.values() {
        for node in layer.nodes.values() {
            if let Some(wasm) = &node.wasm {
                package_ids.insert(wasm.package_id.clone());
            }
        }
    }
}

async fn load_single_package(
    engine: &Arc<WasmEngine>,
    http: &reqwest::Client,
    package_id: &str,
    pkg_ref: &WasmPackageRef,
) -> Result<Vec<Arc<dyn NodeLogic>>, ExecutorError> {
    let nodes = load_package_nodes(engine, http, package_id, pkg_ref).await?;
    Ok(nodes
        .into_iter()
        .map(|logic| Arc::new(logic) as Arc<dyn NodeLogic>)
        .collect())
}

/// The nodes of a bot skill's package, loaded like a board run loads them.
#[cfg(feature = "bot-tools")]
pub(crate) async fn load_skill_nodes(
    package_id: &str,
    pkg_ref: &WasmPackageRef,
) -> Result<Vec<WasmNodeLogic>, ExecutorError> {
    let engine = wasm_engine().await?;
    load_package_nodes(&engine, &WASM_HTTP_CLIENT, package_id, pkg_ref).await
}

async fn load_package_nodes(
    engine: &Arc<WasmEngine>,
    http: &reqwest::Client,
    package_id: &str,
    pkg_ref: &WasmPackageRef,
) -> Result<Vec<WasmNodeLogic>, ExecutorError> {
    let loaded = load_compiled(engine, http, package_id, pkg_ref).await?;
    let manifest_security = package_security(package_id, pkg_ref)?;
    let init_security = manifest_security.for_metadata();

    let mut instance = loaded
        .instantiate(engine, init_security.clone())
        .await
        .map_err(|e| {
            ExecutorError::Execution(format!(
                "Failed to instantiate {} v{}: {}",
                package_id, pkg_ref.version, e
            ))
        })?;

    let definitions = instance.call_get_nodes().await.map_err(|e| {
        ExecutorError::Execution(format!(
            "Failed to get node definitions from {} v{}: {}",
            package_id, pkg_ref.version, e
        ))
    })?;

    let nodes: Vec<WasmNodeLogic> = definitions
        .into_iter()
        .map(|def| {
            let node_security = WasmSecurityConfig::from_node_permissions(&def.permissions)
                .with_package_settings(&manifest_security);

            WasmNodeLogic::from_loaded_with_target(
                loaded.clone(),
                engine.clone(),
                node_security,
                def,
            )
            .with_package_id(package_id.to_string())
        })
        .collect();

    Ok(nodes)
}

/// The package's compiled code: the slot supervisor's verified copy if this run has one,
/// otherwise a download. Wasmtime maps the artifact from its file, so its code pages stay
/// file-backed instead of counting as the run's own memory.
async fn load_compiled(
    engine: &Arc<WasmEngine>,
    http: &reqwest::Client,
    package_id: &str,
    pkg_ref: &WasmPackageRef,
) -> Result<LoadedWasm, ExecutorError> {
    if let Some(path) = cached_artifact(pkg_ref) {
        match load_artifact(engine, package_id, pkg_ref, Source::Path(path)).await {
            Ok(loaded) => return Ok(loaded),
            Err(error) => tracing::warn!(
                package_id = %package_id,
                version = %pkg_ref.version,
                error = %error,
                "Cached package artifact did not load; downloading it"
            ),
        }
    }
    let Artifact { source, _temp } = download_artifact(http, package_id, pkg_ref).await?;
    match load_artifact(engine, package_id, pkg_ref, source).await {
        Ok(loaded) => Ok(loaded),
        Err(deserialize_error) => {
            tracing::warn!(
                package_id = %package_id,
                version = %pkg_ref.version,
                error = %deserialize_error,
                "Failed to deserialize cwasm, falling back to raw wasm loading"
            );
            drop(_temp);
            let wasm_bytes = Fetch::raw(package_id, pkg_ref).to_memory(http).await?;
            compile_raw_wasm(engine, package_id, pkg_ref, &wasm_bytes)
                .await
                .map_err(|compile_error| {
                    ExecutorError::Execution(format!(
                        "{deserialize_error}; compiling its raw wasm instead failed too: {compile_error}"
                    ))
                })
        }
    }
}

/// The slot supervisor's verified copy of the artifact, read-only to this run.
fn cached_artifact(pkg_ref: &WasmPackageRef) -> Option<PathBuf> {
    cached_artifact_in(Path::new(&std::env::var_os(PACKAGE_CACHE_ENV)?), pkg_ref)
}

fn cached_artifact_in(directory: &Path, pkg_ref: &WasmPackageRef) -> Option<PathBuf> {
    let path = directory.join(cached_cwasm_name(&pkg_ref.cwasm_checksum)?);
    path.is_file().then_some(path)
}

enum Source {
    Path(PathBuf),
    Bytes(Vec<u8>),
}

/// A verified download: a temp file, deleted on drop (a mapping keeps its pages), or the bytes
/// when no temp file could take it.
struct Artifact {
    source: Source,
    _temp: Option<tempfile::TempPath>,
}

async fn download_artifact(
    http: &reqwest::Client,
    package_id: &str,
    pkg_ref: &WasmPackageRef,
) -> Result<Artifact, ExecutorError> {
    let fetch = Fetch::compiled(package_id, pkg_ref);
    match fetch.to_temp_file(http).await {
        Ok(temp) => Ok(Artifact {
            source: Source::Path(temp.to_path_buf()),
            _temp: Some(temp),
        }),
        Err(DownloadError::Spool(error)) => {
            tracing::warn!(
                package_id = %package_id,
                version = %pkg_ref.version,
                error = %error,
                "No temp file could take the package artifact; downloading it into memory"
            );
            Ok(Artifact {
                source: Source::Bytes(fetch.to_memory(http).await?),
                _temp: None,
            })
        }
        Err(DownloadError::Failed(error)) => Err(error),
    }
}

enum DownloadError {
    /// The temp file could not be written, so the download may still fit in memory.
    Spool(std::io::Error),
    Failed(ExecutorError),
}

/// One artifact of a package: where to fetch it and the blake3 checksum it must match.
struct Fetch<'a> {
    kind: &'static str,
    package_id: &'a str,
    version: &'a str,
    url: &'a str,
    checksum: &'a str,
}

impl<'a> Fetch<'a> {
    fn compiled(package_id: &'a str, pkg_ref: &'a WasmPackageRef) -> Self {
        Self {
            kind: "cwasm",
            package_id,
            version: &pkg_ref.version,
            url: &pkg_ref.cwasm_url,
            checksum: &pkg_ref.cwasm_checksum,
        }
    }

    fn raw(package_id: &'a str, pkg_ref: &'a WasmPackageRef) -> Self {
        Self {
            kind: "raw wasm",
            package_id,
            version: &pkg_ref.version,
            url: &pkg_ref.wasm_url,
            checksum: &pkg_ref.wasm_hash,
        }
    }

    async fn open(&self, http: &reqwest::Client) -> Result<reqwest::Response, ExecutorError> {
        let response = http.get(self.url).send().await.map_err(|e| {
            ExecutorError::Storage(format!(
                "Failed to download {} for {}: {}",
                self.kind,
                self.package_id,
                e.without_url()
            ))
        })?;
        if !response.status().is_success() {
            return Err(ExecutorError::Storage(format!(
                "{} download failed for {} v{}: HTTP {}",
                self.kind,
                self.package_id,
                self.version,
                response.status()
            )));
        }
        Ok(response)
    }

    async fn next_chunk(
        &self,
        response: &mut reqwest::Response,
    ) -> Result<Option<flow_like_types::Bytes>, ExecutorError> {
        response.chunk().await.map_err(|e| {
            ExecutorError::Storage(format!(
                "Failed to read {} bytes for {}: {}",
                self.kind,
                self.package_id,
                e.without_url()
            ))
        })
    }

    fn verify(&self, hasher: blake3::Hasher) -> Result<(), ExecutorError> {
        let actual = hasher.finalize().to_hex();
        if actual.as_str() != self.checksum {
            return Err(ExecutorError::Execution(format!(
                "Checksum mismatch for {} of {} v{}: expected {}, got {}",
                self.kind, self.package_id, self.version, self.checksum, actual
            )));
        }
        Ok(())
    }

    async fn to_memory(&self, http: &reqwest::Client) -> Result<Vec<u8>, ExecutorError> {
        let mut response = self.open(http).await?;
        let mut bytes = Vec::with_capacity(
            response
                .content_length()
                .and_then(|length| usize::try_from(length).ok())
                .unwrap_or(0),
        );
        let mut hasher = blake3::Hasher::new();
        while let Some(chunk) = self.next_chunk(&mut response).await? {
            hasher.update(&chunk);
            bytes.extend_from_slice(&chunk);
        }
        self.verify(hasher)?;
        Ok(bytes)
    }

    /// Streams into a temp file and hashes on the way, so the download is never held in memory.
    async fn to_temp_file(
        &self,
        http: &reqwest::Client,
    ) -> Result<tempfile::TempPath, DownloadError> {
        let mut response = self.open(http).await.map_err(DownloadError::Failed)?;
        let (file, path) = tempfile::Builder::new()
            .prefix("flow-like-package-")
            .suffix(".cwasm")
            .tempfile()
            .map_err(DownloadError::Spool)?
            .into_parts();
        let mut file = tokio::fs::File::from_std(file);
        let mut hasher = blake3::Hasher::new();
        while let Some(chunk) = self
            .next_chunk(&mut response)
            .await
            .map_err(DownloadError::Failed)?
        {
            hasher.update(&chunk);
            file.write_all(&chunk).await.map_err(DownloadError::Spool)?;
        }
        file.flush().await.map_err(DownloadError::Spool)?;
        self.verify(hasher).map_err(DownloadError::Failed)?;
        Ok(path)
    }
}

enum Compiled {
    Module(wasmtime::Module),
    Component(wasmtime::component::Component),
}

async fn load_artifact(
    engine: &Arc<WasmEngine>,
    package_id: &str,
    pkg_ref: &WasmPackageRef,
    source: Source,
) -> Result<LoadedWasm, ExecutorError> {
    let wasmtime_engine = engine.engine().clone();
    let compiled = tokio::task::spawn_blocking(move || deserialize(&wasmtime_engine, source))
        .await
        .map_err(|e| ExecutorError::Execution(format!("cwasm load of {package_id} failed: {e}")))?
        .map_err(|e| {
            ExecutorError::Execution(format!(
                "Failed to deserialize cwasm for {} v{}: {e:#}",
                package_id, pkg_ref.version
            ))
        })?;
    let build_error = |kind: &str, error: flow_like_wasm::WasmError| {
        ExecutorError::Execution(format!(
            "Failed to build {kind} for {} v{}: {error}",
            package_id, pkg_ref.version
        ))
    };
    let hash = pkg_ref.wasm_hash.clone();
    Ok(match compiled {
        Compiled::Module(module) => LoadedWasm::Module(Arc::new(
            WasmModule::from_precompiled(module, hash).map_err(|e| build_error("WasmModule", e))?,
        )),
        Compiled::Component(component) => LoadedWasm::Component(Arc::new(
            flow_like_wasm::component::WasmComponent::from_precompiled(component, None, hash)
                .map_err(|e| build_error("WasmComponent", e))?,
        )),
    })
}

/// Maps a file so its code pages stay file-backed. Only where the file's mount refuses
/// executable mappings, as a slot run's `/tmp` does, are its bytes read and copied.
fn deserialize(engine: &wasmtime::Engine, source: Source) -> wasmtime::Result<Compiled> {
    let path = match source {
        Source::Bytes(bytes) => return deserialize_bytes(engine, &bytes),
        Source::Path(path) => path,
    };
    let kind = artifact_kind(wasmtime::Engine::detect_precompiled_file(&path)?)?;
    // SAFETY: the file matches the registry's blake3 checksum, checked by this executor while
    // downloading or by the slot supervisor before it entered the read-only cache, and nothing
    // writes to it while it is mapped.
    let mapped = unsafe {
        match kind {
            wasmtime::Precompiled::Module => {
                wasmtime::Module::deserialize_file(engine, &path).map(Compiled::Module)
            }
            wasmtime::Precompiled::Component => {
                wasmtime::component::Component::deserialize_file(engine, &path)
                    .map(Compiled::Component)
            }
        }
    };
    match mapped {
        Err(error) if format!("{error:#}").contains(NOEXEC_MAPPING_ERROR) => {
            deserialize_bytes(engine, &std::fs::read(&path)?)
        }
        other => other,
    }
}

fn deserialize_bytes(engine: &wasmtime::Engine, bytes: &[u8]) -> wasmtime::Result<Compiled> {
    // SAFETY: the bytes match the registry's blake3 checksum.
    unsafe {
        match artifact_kind(wasmtime::Engine::detect_precompiled(bytes))? {
            wasmtime::Precompiled::Module => {
                wasmtime::Module::deserialize(engine, bytes).map(Compiled::Module)
            }
            wasmtime::Precompiled::Component => {
                wasmtime::component::Component::deserialize(engine, bytes).map(Compiled::Component)
            }
        }
    }
}

fn artifact_kind(
    detected: Option<wasmtime::Precompiled>,
) -> wasmtime::Result<wasmtime::Precompiled> {
    detected.ok_or_else(|| wasmtime::format_err!("not a precompiled Wasmtime module or component"))
}

async fn compile_raw_wasm(
    engine: &Arc<WasmEngine>,
    package_id: &str,
    pkg_ref: &WasmPackageRef,
    wasm_bytes: &[u8],
) -> Result<LoadedWasm, ExecutorError> {
    engine.load_auto(wasm_bytes).await.map_err(|e| {
        ExecutorError::Execution(format!(
            "Failed to compile raw wasm for {} v{}: {}",
            package_id, pkg_ref.version, e
        ))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn package() -> WasmPackageRef {
        WasmPackageRef {
            version: "1.0.0".into(),
            wasm_hash: "source-hash".into(),
            wasm_url: "https://example.test/source?token=one".into(),
            cwasm_url: "https://example.test/compiled?token=one".into(),
            cwasm_checksum: "compiled-hash".into(),
            permissions: None,
        }
    }

    const EMPTY_MODULE: &[u8] = b"\0asm\x01\0\0\0";
    const EMPTY_COMPONENT: &[u8] = b"\0asm\x0d\0\x01\0";

    #[test]
    fn artifacts_load_from_a_file_or_bytes_as_modules_or_components() {
        let engine = wasmtime::Engine::default();
        let directory = tempfile::tempdir().unwrap();
        for (name, compiled) in [
            ("module", engine.precompile_module(EMPTY_MODULE).unwrap()),
            (
                "component",
                engine.precompile_component(EMPTY_COMPONENT).unwrap(),
            ),
        ] {
            let path = directory.path().join(name);
            std::fs::write(&path, &compiled).unwrap();
            for source in [Source::Path(path), Source::Bytes(compiled.clone())] {
                let loaded = deserialize(&engine, source).unwrap();
                assert_eq!(
                    matches!(loaded, Compiled::Component(_)),
                    name == "component"
                );
            }
        }
        let junk = directory.path().join("junk");
        std::fs::write(&junk, b"not an artifact").unwrap();
        assert!(deserialize(&engine, Source::Path(junk)).is_err());
    }

    #[test]
    fn only_a_verified_cache_entry_named_by_its_checksum_is_used() {
        let directory = tempfile::tempdir().unwrap();
        let mut pkg = package();
        pkg.cwasm_checksum = blake3::hash(b"artifact").to_hex().to_string();
        assert_eq!(cached_artifact_in(directory.path(), &pkg), None);
        let path = directory
            .path()
            .join(format!("{}.cwasm", pkg.cwasm_checksum));
        std::fs::write(&path, b"artifact").unwrap();
        assert_eq!(cached_artifact_in(directory.path(), &pkg), Some(path));
        pkg.cwasm_checksum = "../escape".into();
        assert_eq!(cached_artifact_in(directory.path(), &pkg), None);
    }

    #[tokio::test]
    async fn downloads_stream_into_a_temp_file_and_must_match_the_checksum() {
        let body = vec![7_u8; 300_000];
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let served = body.clone();
        tokio::spawn(async move {
            let app = axum::Router::new().route(
                "/artifact",
                axum::routing::get(move || {
                    let served = served.clone();
                    async move { served }
                }),
            );
            axum::serve(listener, app).await.unwrap();
        });
        let http = reqwest::Client::builder().no_proxy().build().unwrap();
        let mut pkg = package();
        pkg.cwasm_url = format!("http://{address}/artifact");
        pkg.cwasm_checksum = blake3::hash(&body).to_hex().to_string();
        let Ok(path) = Fetch::compiled("p", &pkg).to_temp_file(&http).await else {
            panic!("download failed");
        };
        assert_eq!(std::fs::read(&path).unwrap(), body);
        assert_eq!(
            Fetch::compiled("p", &pkg).to_memory(&http).await.unwrap(),
            body
        );
        pkg.cwasm_checksum = "0".repeat(64);
        assert!(matches!(
            Fetch::compiled("p", &pkg).to_temp_file(&http).await,
            Err(DownloadError::Failed(ExecutorError::Execution(_)))
        ));
        pkg.cwasm_url = format!("http://{address}/missing");
        assert!(matches!(
            Fetch::compiled("p", &pkg).to_temp_file(&http).await,
            Err(DownloadError::Failed(ExecutorError::Storage(_)))
        ));
    }

    #[test]
    fn a_run_message_names_each_failed_package_with_a_bounded_reason() {
        let failed = BTreeMap::from([
            ("a".to_string(), "x".repeat(1000)),
            ("b".to_string(), "HTTP 403".to_string()),
        ]);
        assert_eq!(
            describe_failed_packages(&failed),
            format!("a: {}; b: HTTP 403", "x".repeat(FAILURE_DETAIL_CHARS))
        );
    }

    #[test]
    fn package_identity_reuses_rotating_urls_but_isolates_apps_and_recompiled_artifacts() {
        let first = package();
        let key = package_cache_key("app-one", "package", &first);
        let mut refreshed = first.clone();
        refreshed.wasm_url.push_str("-new");
        refreshed.cwasm_url.push_str("-new");
        assert_eq!(key, package_cache_key("app-one", "package", &refreshed));
        assert_ne!(key, package_cache_key("app-two", "package", &first));
        assert_ne!(key, package_cache_key("app-one", "other-package", &first));
        refreshed.cwasm_checksum = "portable-rebuild".into();
        assert_ne!(key, package_cache_key("app-one", "package", &refreshed));
        refreshed = first.clone();
        refreshed.wasm_hash = "new-source".into();
        assert_ne!(key, package_cache_key("app-one", "package", &refreshed));
    }

    #[test]
    fn changed_permissions_never_reuse_nodes_built_with_the_old_limits() {
        let first = package();
        let mut stricter = first.clone();
        stricter.permissions = Some(serde_json::json!({"memory": "minimal"}));
        assert_ne!(
            package_cache_key("app", "package", &first),
            package_cache_key("app", "package", &stricter)
        );
    }

    fn with_permissions(permissions: serde_json::Value) -> WasmPackageRef {
        WasmPackageRef {
            permissions: Some(permissions),
            ..package()
        }
    }

    #[test]
    fn the_manifest_sets_the_memory_and_time_limits_and_the_allowed_hosts() {
        let security = package_security(
            "package",
            &with_permissions(serde_json::json!({
                "memory": "heavy",
                "timeout": "extended",
                "network": {"http_enabled": true, "allowed_hosts": ["api.example.com"]},
            })),
        )
        .unwrap();

        assert_eq!(security.limits.memory_limit, 128 * 1024 * 1024);
        assert_eq!(security.limits.timeout, Duration::from_secs(60));
        assert_eq!(
            security.allowed_hosts.as_deref(),
            Some(&["api.example.com".to_string()][..])
        );
    }

    #[test]
    fn node_security_takes_limits_and_hosts_from_the_manifest_and_capabilities_from_the_node() {
        use flow_like::flow::node::NodePermission;
        use flow_like_wasm::WasmCapabilities;

        let manifest = package_security(
            "package",
            &with_permissions(serde_json::json!({
                "memory": "light",
                "timeout": "quick",
                "network": {"allowed_hosts": ["api.example.com"]},
            })),
        )
        .unwrap();
        let node = WasmSecurityConfig::from_node_permissions(&[NodePermission::NetworkHttp])
            .with_package_settings(&manifest);

        assert_eq!(node.limits.memory_limit, 32 * 1024 * 1024);
        assert_eq!(node.limits.timeout, Duration::from_secs(5));
        assert_eq!(
            node.allowed_hosts.as_deref(),
            Some(&["api.example.com".to_string()][..])
        );
        assert!(node.capabilities.contains(WasmCapabilities::HTTP_ALL));
        assert_eq!(
            manifest.for_metadata().allowed_hosts.as_deref(),
            Some(&[][..])
        );
        assert_eq!(
            manifest.for_metadata().limits.memory_limit,
            32 * 1024 * 1024
        );
    }

    #[test]
    fn a_package_without_permissions_keeps_the_default_limits() {
        let security = package_security("package", &package()).unwrap();
        let default = WasmSecurityConfig::default();

        assert_eq!(security.limits.memory_limit, default.limits.memory_limit);
        assert_eq!(security.limits.timeout, default.limits.timeout);
        assert!(security.allowed_hosts.is_none());
    }

    #[test]
    fn a_memory_tier_above_the_executor_ceiling_is_capped() {
        assert_eq!(capped_memory("p", 4096 << 20, 1024 << 20), 1024 << 20);
        assert_eq!(capped_memory("p", 128 << 20, 1024 << 20), 128 << 20);
        let security = package_security(
            "package",
            &with_permissions(serde_json::json!({"memory": "maximum"})),
        )
        .unwrap();
        assert_eq!(
            security.limits.memory_limit,
            DEFAULT_MEMORY_CEILING_MB << 20
        );
    }

    #[test]
    fn a_timeout_above_the_executor_ceiling_is_capped_and_lowers_fuel() {
        let ceiling = Duration::from_secs(60);
        assert_eq!(
            capped_timeout("p", Duration::from_secs(600), ceiling),
            ceiling
        );
        assert_eq!(
            capped_timeout("p", Duration::from_secs(30), ceiling),
            Duration::from_secs(30)
        );
        let long = package_security(
            "package",
            &with_permissions(serde_json::json!({"timeout": "long_running"})),
        )
        .unwrap();
        assert_eq!(long.limits.timeout, Duration::from_secs(300));
        assert_eq!(long.limits.fuel_limit, 300 * FUEL_PER_SECOND);
        let mut limits = long.limits.clone();
        cap_time_and_fuel("p", &mut limits, ceiling, None);
        assert_eq!(limits.timeout, ceiling);
        assert_eq!(limits.fuel_limit, 60 * FUEL_PER_SECOND);
        cap_time_and_fuel("p", &mut limits, ceiling, Some(5));
        assert_eq!(limits.fuel_limit, 5);
        // A ceiling below the quick tier never raises fuel above what the package had.
        let mut quick = WasmSecurityConfig::default().limits;
        cap_time_and_fuel("p", &mut quick, Duration::from_secs(1), None);
        assert_eq!(quick.fuel_limit, DEFAULT_FUEL_LIMIT);
    }

    #[test]
    fn the_deployment_ceiling_lowers_the_timeout_ceiling() {
        set_deployment_timeout_ceiling(Duration::from_secs(865));
        assert!(timeout_ceiling() <= Duration::from_secs(865));
        set_deployment_timeout_ceiling(Duration::ZERO);
        assert!(timeout_ceiling() >= Duration::from_secs(1));
    }

    #[test]
    fn a_package_without_permissions_keeps_the_default_fuel() {
        let security = package_security("package", &package()).unwrap();
        assert_eq!(security.limits.fuel_limit, DEFAULT_FUEL_LIMIT);
        let quick = package_security(
            "package",
            &with_permissions(serde_json::json!({"timeout": "quick"})),
        )
        .unwrap();
        assert_eq!(quick.limits.fuel_limit, DEFAULT_FUEL_LIMIT);
    }

    #[test]
    fn unreadable_permissions_refuse_the_package() {
        for permissions in [
            serde_json::json!({"memory": "gigantic"}),
            serde_json::json!("heavy"),
            serde_json::json!({"network": {"allowed_hosts": "api.example.com"}}),
        ] {
            assert!(
                package_security("package", &with_permissions(permissions)).is_err(),
                "permissions that cannot be read must not become the defaults"
            );
        }
    }
}
