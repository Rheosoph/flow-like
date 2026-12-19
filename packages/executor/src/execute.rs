//! Core execution logic
//!
//! Environment-agnostic flow execution with batched callback reporting

use crate::config::ExecutorConfig;
use crate::error::ExecutorError;
use crate::jwt::{verify_jwt_async, ExecutorClaims, ExecutorPageExecutionClaims};
use crate::resolve::{fetch_bounded, max_remote_payload_bytes};
use crate::types::{
    EventType, ExecutionEvent, ExecutionRequest, ExecutionResult, ExecutionStatus, RunSummary,
};
use crate::widgets::HubAccess;
use flow_like::credentials::StoreType;
use flow_like::flow::compiled::{template_from_bytes, CompiledRunTemplate, TemplateCache};
use flow_like::flow::event::Event;
use flow_like::flow::execution::rejection::{RejectedRun, RejectionStage};
use flow_like::flow::execution::{ExecutionEnvironment, InternalRun, LogLevel, RunPayload};
use flow_like::flow::oauth::OAuthToken;
use flow_like::flow_like_model_provider::egress::ProviderEgress;
use flow_like::flow_like_model_provider::provider::ModelProviderConfiguration;
use flow_like::hub::retry_after;
use flow_like::profile::Profile;
use flow_like::state::{FlowLikeConfig, FlowLikeState, FlowNodeRegistryInner};
use flow_like::utils::http::HTTPClient;
use flow_like_catalog::get_catalog_registry;
use flow_like_storage::Path;
use flow_like_types::channel::{Channel, ChannelTicket};
use flow_like_types::create_id;
use flow_like_types::intercom::BufferedInterComHandler;
use futures_util::FutureExt;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::panic::AssertUnwindSafe;
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, watch};

/// Cached prepared registry - initialized once on first access.
/// Contains the static catalog nodes only; WASM nodes are overlaid per-request.
pub(crate) static PREPARED_REGISTRY: LazyLock<Arc<FlowNodeRegistryInner>> =
    LazyLock::new(|| Arc::new(get_catalog_registry()));

/// Prepare only the trusted static catalog. Call after catalog initialization
/// and before advertising a single-use sandbox as ready. No tenant code loads.
pub fn prepare_runtime() {
    LazyLock::force(&PREPARED_REGISTRY);
}

/// The registry for one request: the shared prepared catalog when the request
/// brings no WASM overlay, a copy-on-write extension otherwise. The full deep
/// clone (every catalog Node) is only paid on the WASM path.
pub(crate) fn request_registry(
    wasm_nodes: Vec<Arc<dyn flow_like::flow::node::NodeLogic>>,
) -> Arc<FlowNodeRegistryInner> {
    if wasm_nodes.is_empty() {
        return PREPARED_REGISTRY.clone();
    }
    let mut registry = PREPARED_REGISTRY.as_ref().clone();
    for logic in wasm_nodes {
        let node = logic.get_node();
        registry.insert(node, logic);
    }
    Arc::new(registry)
}

/// Cache of compiled run templates, keyed by
/// `(app_id, board_id, version, registry fingerprint, wasm bundle, artifact path)`.
///
/// A cached template has already gone through artifact decode (or full
/// compile: fetch, decompress, decode, `node_updates`, `compile_board`) plus
/// registry resolution and default parsing. Runs built from it only allocate
/// per-run state — no per-request Board clone, no graph rebuild.
static TEMPLATE_CACHE: LazyLock<TemplateCache> = LazyLock::new(TemplateCache::default);

fn wasm_registry_signature(request: &ExecutionRequest) -> String {
    flow_like_types::dispatch::wasm_package_set_revision(request.wasm_packages.as_ref())
}

fn template_cache_key(
    request: &ExecutionRequest,
    fingerprint: &[u8; 32],
) -> Result<String, ExecutorError> {
    // Widget edits produce a new artifact path without changing the board version.
    let artifact_identity = blake3::hash(request.artifact.path.as_bytes());
    let salt = format!("{}:{}", wasm_registry_signature(request), artifact_identity);
    Ok(TemplateCache::cache_key(
        &request.app_id,
        &request.board_id,
        &artifact_version_key(request)?,
        fingerprint,
        &salt,
    ))
}

/// Resolve the request's board into a shared run template from the compiled
/// artifact the API presigned into the dispatch payload.
///
/// The API compiled and persisted the `.flcb` before dispatch and handed us a
/// GET for exactly that object, so this runtime never reads a board proto,
/// never compiles and never writes anything back — it has no storage
/// credential that could. The cache is keyed on the board's content identity
/// (pinned version or source ETag), the registry fingerprint and the WASM
/// bundle signature and artifact path, so a hit needs no revalidation.
/// Anything short of a decodable artifact for our own registry fails the run
/// at Resolution.
pub(crate) async fn resolve_run_template(
    state: &Arc<FlowLikeState>,
    request: &ExecutionRequest,
) -> Result<Arc<CompiledRunTemplate>, ExecutorError> {
    let registry = state.node_registry.read().await.node_registry.clone();
    let fingerprint = registry.fingerprint();
    let version_key = artifact_version_key(request)?;
    let cache_key = template_cache_key(request, &fingerprint)?;
    if let Some(template) = TEMPLATE_CACHE.get(&cache_key) {
        template
            .ensure_execution_environment(state.execution_environment)
            .map_err(|e| ExecutorError::BoardLoad(e.to_string()))?;
        tracing::debug!(cache_key = %cache_key, "Template cache hit");
        crate::widgets::register_widget_snapshot(
            state,
            template.widget_snapshot.as_deref(),
            &request.app_id,
            &request.board_id,
            &version_key,
        )
        .await;
        return Ok(template);
    }

    // The URL is a bearer capability: fetch errors name the object path only.
    let bytes = fetch_bounded(&request.artifact.url, max_remote_payload_bytes())
        .await
        .map_err(|e| {
            ExecutorError::BoardLoad(format!(
                "failed to fetch compiled artifact {} for board {}: {e}",
                request.artifact.path, request.board_id
            ))
        })?;
    let template = template_from_fetched(
        &bytes,
        &fingerprint,
        registry.as_ref(),
        request,
        state.execution_environment,
    )?;
    TEMPLATE_CACHE.insert(cache_key, template.clone());
    crate::widgets::register_widget_snapshot(
        state,
        template.widget_snapshot.as_deref(),
        &request.app_id,
        &request.board_id,
        &version_key,
    )
    .await;
    Ok(template)
}

/// The content identity half of the template cache key. Pinned versions are
/// immutable; a floating board is pinned to the source ETag the API compiled
/// from: the explicit ETag of a Page or sink run, otherwise the one the API
/// resolved for an ordinary run and sent with the artifact reference.
fn artifact_version_key(request: &ExecutionRequest) -> Result<String, ExecutorError> {
    match (
        request.board_version,
        request.board_etag.as_deref(),
        request.artifact.source_etag.as_deref(),
    ) {
        (Some((m, n, p)), _, _) => Ok(format!("{m}_{n}_{p}")),
        (None, Some(etag), _) | (None, None, Some(etag)) => Ok(format!("latest@{etag}")),
        (None, None, None) => Err(ExecutorError::BoardLoad(format!(
            "floating Latest run of board {} carries no source etag in its compiled artifact reference",
            request.board_id
        ))),
    }
}

/// Decode fetched artifact bytes into a template for this request. Split from
/// the fetch so it is testable with in-memory bytes.
pub(crate) fn template_from_fetched(
    bytes: &[u8],
    fingerprint: &[u8; 32],
    registry: &FlowNodeRegistryInner,
    request: &ExecutionRequest,
    environment: ExecutionEnvironment,
) -> Result<Arc<CompiledRunTemplate>, ExecutorError> {
    let storage_root = Path::from("apps").join(request.app_id.clone());
    let template =
        template_from_bytes(bytes, fingerprint, registry, &storage_root).map_err(|e| {
            let ours = blake3::Hash::from_bytes(*fingerprint).to_hex();
            ExecutorError::BoardLoad(format!(
            "compiled artifact {} rejected: {e} (API compiled against {}, this executor runs {})",
            request.artifact.path,
            request
                .artifact
                .registry_fingerprint
                .get(..16)
                .unwrap_or(&request.artifact.registry_fingerprint),
            &ours.as_str()[..16]
        ))
        })?;
    if template.board.id != request.board_id {
        return Err(ExecutorError::BoardLoad(format!(
            "compiled artifact {} is for board {}, expected {}",
            request.artifact.path, template.board.id, request.board_id
        )));
    }
    template
        .ensure_execution_environment(environment)
        .map_err(|e| ExecutorError::BoardLoad(e.to_string()))?;
    Ok(template)
}

fn validate_page_request_binding(
    page: &ExecutorPageExecutionClaims,
    board_version: Option<(u32, u32, u32)>,
    board_etag: Option<&str>,
    node_id: &str,
    wasm_packages: Option<
        &std::collections::HashMap<String, flow_like_types::dispatch::WasmPackageRef>,
    >,
) -> Result<(), ExecutorError> {
    let page_etag = page
        .board_etag
        .as_deref()
        .map(str::trim)
        .filter(|etag| !etag.is_empty());
    match (page.board_version, page_etag) {
        (Some(version), None) if board_version == Some(version) && board_etag.is_none() => {}
        (None, Some(etag)) if board_version.is_none() && board_etag == Some(etag) => {}
        _ => {
            return Err(ExecutorError::InvalidRequest(
                "executor JWT Page selector does not match the queued request".to_string(),
            ));
        }
    }

    if let Some(target_node_id) = page.target_node_id.as_deref() {
        if target_node_id != node_id {
            return Err(ExecutorError::InvalidRequest(
                "queued Page node does not match the executor JWT target".to_string(),
            ));
        }
    } else if page.allowed_entry_node_ids.is_empty() {
        // Pinned Page JWTs issued before the allow-list field existed remain
        // compatible. Latest Page execution was not supported by those
        // issuers, so an empty Latest list is always invalid.
        if page.board_version.is_none() {
            return Err(ExecutorError::InvalidRequest(
                "Latest Page executor JWT is missing its entry-node authority".to_string(),
            ));
        }
    } else if !page
        .allowed_entry_node_ids
        .iter()
        .any(|allowed| allowed == node_id)
    {
        return Err(ExecutorError::InvalidRequest(
            "queued Page node is outside the executor JWT entry-node authority".to_string(),
        ));
    }

    if let Some(expected) = page.wasm_authority_revision.as_deref() {
        if expected != flow_like_types::dispatch::wasm_package_set_revision(wasm_packages) {
            return Err(ExecutorError::InvalidRequest(
                "queued Page WASM bundle does not match the executor JWT authority".to_string(),
            ));
        }
    }
    Ok(())
}

pub(crate) fn validate_executor_request_claims(
    claims: &ExecutorClaims,
    request: &ExecutionRequest,
) -> Result<(), ExecutorError> {
    match (&claims.dispatch_hash, &request.dispatch_hash) {
        (Some(signed), Some(actual)) if signed == actual => {}
        _ => {
            return Err(ExecutorError::InvalidRequest(
                "executor JWT does not bind the complete dispatch payload".to_string(),
            ));
        }
    }
    if claims.app_id != request.app_id || claims.board_id != request.board_id {
        return Err(ExecutorError::InvalidRequest(
            "executor JWT claims do not match the queued request".to_string(),
        ));
    }

    // The in-process shadow isolation must be driven by the signed claim, not
    // an unsigned payload byte. Old JWTs without the claim mean a normal run.
    if request.shadow != claims.shadow.unwrap_or(false) {
        return Err(ExecutorError::InvalidRequest(
            "queued shadow flag does not match the executor JWT claims".to_string(),
        ));
    }

    match &claims.page_execution {
        Some(page) => {
            if claims
                .event_id
                .as_deref()
                .is_none_or(|event_id| event_id.trim().is_empty())
            {
                return Err(ExecutorError::InvalidRequest(
                    "Page executor JWT does not identify its source Event".to_string(),
                ));
            }
            validate_page_request_binding(
                page,
                request.board_version,
                request.board_etag.as_deref(),
                &request.node_id,
                request.wasm_packages.as_ref(),
            )
        }
        // Cron and other sink runs also pin Latest to an ETag. The signed
        // dispatch hash above binds their selector and artifact without Page claims.
        None => Ok(()),
    }
}

/// Build the `FlowLikeState` every execution path shares: stores from the
/// request credentials, the logs database builder, the server execution
/// environment and — when the run has a hub — the hub as the source of the
/// app's own widgets and of its pinned packages' widgets, which keeps
/// `Instantiate Widget` off the meta store, and as the model relay for the
/// private Bits of the run's profile. WASM registry overlays are applied by the
/// caller.
///
/// There is deliberately no meta store. Boards arrive as presigned compiled
/// artifacts and widgets come from the hub, so the run credential carries no
/// meta grant — and `with_default_store` would otherwise alias the meta slot
/// to the content bucket, letting any stray meta read land on the wrong data.
/// Leaving it `None` makes such a read fail loudly instead.
/// Puts `state` in the executor's `environment`. A board builds Bits that name their own
/// endpoint and key, so on a server their clients get the reach of HTTP nodes: private
/// networks, never the executor's own network plane.
pub(crate) fn enter_environment(state: &mut FlowLikeState, environment: ExecutionEnvironment) {
    state.execution_environment = environment;
    state.model_egress = if environment == ExecutionEnvironment::Server {
        ProviderEgress::Private
    } else {
        ProviderEgress::Open
    };
}

/// Writing runs commit table appends in groups through the API; shadow runs have read-only storage.
pub(crate) async fn attach_append_committer(
    state: &FlowLikeState,
    request: &ExecutionRequest,
    claims: &crate::jwt::ExecutorClaims,
) {
    if request.shadow {
        return;
    }
    state
        .config
        .write()
        .await
        .register_append_committer(Arc::new(crate::append_commit::ApiAppendCommitter::new(
            &claims.callback_url,
            &request.executor_jwt,
            &claims.run_id,
        )));
}

pub(crate) async fn build_flow_state(
    credentials: &flow_like::credentials::SharedCredentials,
    hub: Option<HubAccess>,
) -> Result<FlowLikeState, ExecutorError> {
    let (content_store, log_store, tmp_store) = tokio::join!(
        credentials.to_store_type(StoreType::Content),
        credentials.to_store_type(StoreType::Logs),
        credentials.to_store_type(StoreType::Tmp),
    );
    let content_store = content_store.map_err(|e| ExecutorError::Storage(e.to_string()))?;
    let log_store = log_store.map_err(|e| ExecutorError::Storage(e.to_string()))?;

    let mut flow_config = FlowLikeConfig::with_default_store(content_store);
    flow_config.stores.app_meta_store = None;
    flow_config.register_log_store(log_store);

    // Request-file offloads and `/tmp` uploads live under tmp/*, which the
    // app-scoped content credential does not necessarily cover.
    match tmp_store {
        Ok(tmp_store) => flow_config.register_temporary_store(tmp_store),
        Err(e) => {
            tracing::error!(error = %e, "Failed to create scratch store - tmp/* paths will be unavailable");
        }
    }

    // Register logs database builder for LanceDB log storage
    match credentials.to_logs_db_builder() {
        Ok(logs_db_builder) => {
            tracing::info!("Successfully created logs database builder");
            flow_config.register_build_logs_database(logs_db_builder);
        }
        Err(e) => {
            tracing::error!(error = %e, "Failed to create logs database builder - logs will not be persisted");
        }
    }

    // Load model provider configuration from environment
    let model_provider_config = ModelProviderConfiguration::default();

    let http_client = match &hub {
        Some(hub) => hub.bit_client(),
        None => HTTPClient::new_without_refetch(),
    };
    let mut state =
        FlowLikeState::new_with_model_config(flow_config, http_client, model_provider_config);
    enter_environment(&mut state, ExecutionEnvironment::server_default());
    if let Some(hub) = hub {
        hub.register_on(&mut state).await;
    }
    Ok(state)
}

/// A claims-validation failure happens before any state exists, so build one
/// from the request credentials just to persist the rejection. When the state
/// itself cannot be built the rejection stays unrecorded and the caller
/// returns the original validation error untouched.
pub(crate) async fn record_claims_rejection(
    request: &ExecutionRequest,
    run_id: &str,
    error: &ExecutorError,
) {
    match build_flow_state(&request.credentials, None).await {
        Ok(state) => {
            record_executor_rejection(
                &Arc::new(state),
                request,
                run_id,
                RejectionStage::Permission,
                error.to_string(),
            )
            .await;
        }
        Err(state_error) => {
            tracing::warn!(
                error = %state_error,
                run_id = %run_id,
                app_id = %request.app_id,
                "Failed to build state to record a rejected execution request"
            );
        }
    }
}

/// A run the API already created but the executor never started leaves the run
/// row carrying a reason and no logs at all, so opening it in the UI explains
/// nothing. Write the same per-run log table a real run would have produced
/// and hand back its summary for whatever terminal report follows.
pub(crate) async fn record_executor_rejection(
    state: &Arc<FlowLikeState>,
    request: &ExecutionRequest,
    run_id: &str,
    stage: RejectionStage,
    reason: String,
) -> Option<RunSummary> {
    let mut rejection = RejectedRun::new(
        request.app_id.clone(),
        request.board_id.clone(),
        stage,
        reason,
    )
    .with_run_id(run_id)
    .with_node(request.node_id.clone())
    .with_board_version(request.board_version)
    .with_payload(request.payload.as_ref());

    if let Some(event) = request
        .event_json
        .as_ref()
        .and_then(|json| serde_json::from_str::<Event>(json).ok())
    {
        rejection = rejection.with_event_definition(&event);
    }

    match state.record_rejected_run(&rejection).await {
        Ok(meta) => Some(RunSummary::from(&meta)),
        Err(error) => {
            tracing::warn!(
                error = %error,
                run_id = %run_id,
                app_id = %request.app_id,
                "Failed to record a run that never started"
            );
            None
        }
    }
}

/// The non-terminal update that stamps a refused run's row with its rejection
/// stage and summary; the caller still reports the failure itself.
fn rejection_progress_update(stage: RejectionStage, summary: RunSummary) -> ProgressUpdateRequest {
    ProgressUpdateRequest {
        progress: None,
        current_step: Some(stage.operation_id()),
        status: None,
        output_len: None,
        error: None,
        job_id: None,
        lease_token: None,
        lease_duration_ms: None,
        summary,
        ..Default::default()
    }
}

/// The lease-protected terminal update that fails a queued run the executor
/// refused, in the shape the API gives a run it refuses itself: the rejection
/// stage as the current step and the reason as the error, beside the
/// rejection's summary.
fn rejection_failure_update(
    lease: &QueueLeaseContext,
    stage: RejectionStage,
    reason: &ExecutorError,
    summary: RunSummary,
) -> ProgressUpdateRequest {
    ProgressUpdateRequest {
        progress: None,
        current_step: Some(stage.operation_id()),
        status: Some("failed".to_string()),
        output_len: None,
        error: Some(reason.to_string()),
        job_id: Some(lease.job_id.clone()),
        lease_token: Some(lease.token.clone()),
        lease_duration_ms: None,
        summary,
        ..Default::default()
    }
}

/// A refused run whose log line could not be written still ends Fatal; its
/// log count stays unknown.
fn unlogged_rejection_summary() -> RunSummary {
    RunSummary {
        log_level: Some(LogLevel::Fatal.to_u8()),
        ..RunSummary::default()
    }
}

/// Fails a queued run this delivery owns but refused before starting it.
///
/// Nothing else closes such a run in time: a redelivery inside the lease
/// window is acknowledged as a duplicate, and an invocation that is never
/// redelivered leaves the row open until the run sweeper's grace period ends.
/// A later delivery finds the run terminal and settles without executing.
async fn fail_refused_queue_run(
    claims: &ExecutorClaims,
    executor_jwt: &str,
    config: &ExecutorConfig,
    lease: &QueueLeaseContext,
    stage: RejectionStage,
    error: &ExecutorError,
    summary: RunSummary,
) {
    let url = format!(
        "{}/api/v1/execution/progress",
        claims.callback_url.trim_end_matches('/')
    );
    let update = rejection_failure_update(lease, stage, error, summary);
    if let Err(failure) = fail_leased_run(&url, executor_jwt, lease, &update, config).await {
        tracing::warn!(
            error = %failure,
            run_id = %claims.run_id,
            "Failed to close a queued run that never started; its queue or the run sweeper settles it"
        );
    }
}

/// Records a run the executor refused and settles its row. Outside strict
/// queue mode the row is marked as rejected so listings keep the rejection
/// markers, and the dispatcher reports the failure. A strict queue delivery
/// holds the run lease, so it fails the run itself.
async fn report_executor_rejection(
    state: &Arc<FlowLikeState>,
    request: &ExecutionRequest,
    claims: &ExecutorClaims,
    config: &ExecutorConfig,
    queue_lease: Option<&QueueLeaseContext>,
    stage: RejectionStage,
    error: &ExecutorError,
) {
    let summary =
        record_executor_rejection(state, request, &claims.run_id, stage, error.to_string()).await;
    if let Some(lease) = queue_lease {
        fail_refused_queue_run(
            claims,
            &request.executor_jwt,
            config,
            lease,
            stage,
            error,
            summary.unwrap_or_else(unlogged_rejection_summary),
        )
        .await;
        return;
    }
    let summary = summary.unwrap_or_default();
    let url = format!(
        "{}/api/v1/execution/progress",
        claims.callback_url.trim_end_matches('/')
    );
    if let Err(error) = send_progress(
        &url,
        &request.executor_jwt,
        &rejection_progress_update(stage, summary),
        config,
        &callback_client(),
    )
    .await
    {
        tracing::warn!(error = %error, run_id = %claims.run_id, "Failed to mark a run that never started as rejected");
    }
}

/// API-compatible event input format
#[derive(Debug, Clone, Serialize, Deserialize)]
struct ApiEventInput {
    id: Option<String>,
    sequence: Option<i32>,
    event_type: String,
    payload: serde_json::Value,
}

/// API-compatible events push request
#[derive(Debug, Clone, Serialize)]
struct PushEventsRequest {
    events: Vec<ApiEventInput>,
    #[serde(skip_serializing_if = "Option::is_none")]
    job_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    lease_token: Option<String>,
}

/// API-compatible progress update request
#[derive(Debug, Clone, Default, Serialize)]
struct ProgressUpdateRequest {
    #[serde(skip_serializing_if = "Option::is_none")]
    progress: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    current_step: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    status: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    output_len: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    job_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    lease_token: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    lease_duration_ms: Option<i64>,
    /// Compute evidence the API records in place of a separate quota callback.
    #[serde(skip_serializing_if = "Option::is_none")]
    compute: Option<serde_json::Value>,
    /// The run's last events, stored ahead of its terminal status.
    #[serde(skip_serializing_if = "Option::is_none")]
    events: Option<Vec<ApiEventInput>>,
    /// The runtime quota settlement, applied after the terminal status.
    #[serde(skip_serializing_if = "Option::is_none")]
    quota_finish: Option<serde_json::Value>,
    #[serde(flatten)]
    summary: RunSummary,
}

/// API acknowledgement returned only after the execution state store has
/// accepted the progress update (or confirmed that the run is already
/// terminal). Queue consumers use this as their settlement barrier.
#[derive(Clone, Debug, Default, Deserialize)]
struct ProgressUpdateResponse {
    accepted: bool,
    status: String,
    #[serde(default)]
    lease_acquired: Option<bool>,
    #[serde(default)]
    lease_expires_at: Option<i64>,
    /// The API takes events, quota settlement and compute evidence on the
    /// terminal update. Older APIs never set it.
    #[serde(default)]
    terminal_bundle: Option<bool>,
    #[serde(default)]
    quota_settled: Option<bool>,
    #[serde(default)]
    compute_recorded: Option<bool>,
}

#[derive(Clone, Debug)]
struct QueueLeaseContext {
    job_id: String,
    token: String,
    /// When the last acknowledged claim or renewal was sent.
    renewed_at: Arc<std::sync::Mutex<tokio::time::Instant>>,
}

impl QueueLeaseContext {
    fn new(job_id: String, token: String) -> Self {
        Self {
            job_id,
            token,
            renewed_at: Arc::new(std::sync::Mutex::new(tokio::time::Instant::now())),
        }
    }

    fn renewed(&self, sent_at: tokio::time::Instant) {
        if let Ok(mut renewed_at) = self.renewed_at.lock() {
            *renewed_at = sent_at;
        }
    }

    /// A lease past half its duration is renewed before the terminal write,
    /// so a slow final callback cannot outlive it.
    fn needs_renewal(&self, lease_duration_ms: i64) -> bool {
        let half = Duration::from_millis(lease_duration_ms.max(0) as u64 / 2);
        self.renewed_at
            .lock()
            .map_or(true, |renewed_at| renewed_at.elapsed() >= half)
    }
}

#[derive(Clone, Debug, PartialEq)]
enum StartAcknowledgement {
    Execute,
    Busy { expires_at: i64 },
    AlreadyTerminal(ExecutionStatus),
}

/// Build a callback HTTP client with an explicit User-Agent. The header is
/// load-bearing: the AWS edge runs the WAF Common Rule Set in block mode and
/// its `NoUserAgent_HEADER` rule rejects UA-less requests before they reach
/// the API.
fn callback_client() -> reqwest::Client {
    static CLIENT: std::sync::LazyLock<reqwest::Client> = std::sync::LazyLock::new(|| {
        reqwest::Client::builder()
            .user_agent(concat!("flow-like-executor/", env!("CARGO_PKG_VERSION")))
            .connect_timeout(Duration::from_secs(5))
            .build()
            // Only TLS/resolver initialization can fail here, which is exactly
            // where `reqwest::Client::new()` panics too.
            .expect("failed to build callback HTTP client")
    });
    CLIENT.clone()
}

/// Execute a flow with batched callback reporting
pub async fn execute(
    request: ExecutionRequest,
    config: ExecutorConfig,
) -> Result<ExecutionResult, ExecutorError> {
    let mut callback_task = CallbackTask::default();
    let quota_token = request.executor_jwt.clone();
    let mut compute_start = match verify_jwt_async(&quota_token).await {
        // A strict delivery's lease claim carries its start evidence.
        Ok(_) if config.terminal_status_ack_required() => crate::quota::ComputeStart::default(),
        Ok(claims) => crate::quota::start_compute(&claims, &quota_token).await,
        Err(_) => crate::quota::ComputeStart::default(),
    };
    let result = AssertUnwindSafe(execute_inner(
        request,
        config,
        &mut callback_task,
        &mut compute_start,
    ))
    .catch_unwind()
    .await;
    callback_task.abort_and_join().await;
    let result = compute_start.complete(result).await;
    if result.is_err() {
        if let Ok(claims) = verify_jwt_async(&quota_token).await {
            crate::quota::reject(&claims, &quota_token).await;
        }
    }
    if let Ok(claims) = verify_jwt_async(&quota_token).await {
        crate::quota::record_compute(
            &claims,
            &quota_token,
            if result.is_ok() {
                "completed"
            } else {
                "failed"
            },
        )
        .await;
    }
    result
}

#[derive(Default)]
struct CallbackTask {
    handle: Option<tokio::task::JoinHandle<Result<Vec<ExecutionEvent>, ExecutorError>>>,
}

impl CallbackTask {
    async fn abort_and_join(&mut self) {
        if let Some(handle) = self.handle.as_mut() {
            handle.abort();
            let _ = handle.await;
        }
        self.handle = None;
    }
}

impl Drop for CallbackTask {
    fn drop(&mut self) {
        if let Some(handle) = &self.handle {
            handle.abort();
        }
    }
}

pub(crate) fn check_execution_deadline(config: &ExecutorConfig) -> Result<(), ExecutorError> {
    if config
        .execution_deadline()
        .is_some_and(|deadline| deadline <= tokio::time::Instant::now())
        || config
            .cancellation()
            .is_some_and(|token| token.is_cancelled())
    {
        return Err(ExecutorError::Timeout);
    }
    Ok(())
}

pub(crate) fn parse_event(event_json: Option<&str>) -> Result<Option<Event>, ExecutorError> {
    event_json
        .map(|json| {
            serde_json::from_str(json).map_err(|error| {
                ExecutorError::InvalidRequest(format!("Invalid event_json: {error}"))
            })
        })
        .transpose()
}

async fn load_request_wasm(
    request: &ExecutionRequest,
) -> Result<
    (
        Vec<Arc<dyn flow_like::flow::node::NodeLogic>>,
        BTreeMap<String, String>,
    ),
    ExecutorError,
> {
    let Some(wasm_packages) = request.wasm_packages.as_ref().filter(|p| !p.is_empty()) else {
        return Ok((Vec::new(), BTreeMap::new()));
    };
    let report = crate::wasm_loader::load_wasm_packages(
        &request.app_id,
        &request.board_id,
        request.board_version,
        wasm_packages,
    )
    .await?;
    tracing::info!(
        count = report.nodes.len(),
        "Loaded WASM nodes for execution"
    );
    Ok((report.nodes, report.failed_packages))
}

async fn execute_inner(
    request: ExecutionRequest,
    config: ExecutorConfig,
    callback_task: &mut CallbackTask,
    compute_start: &mut crate::quota::ComputeStart,
) -> Result<ExecutionResult, ExecutorError> {
    check_execution_deadline(&config)?;
    let start = Instant::now();

    // Verify JWT and extract claims
    let claims = verify_jwt_async(&request.executor_jwt).await?;
    if let Err(error) = validate_executor_request_claims(&claims, &request) {
        record_claims_rejection(&request, &claims.run_id, &error).await;
        return Err(error);
    }

    let event = match parse_event(request.event_json.as_deref()) {
        Ok(event) => event,
        Err(error) => {
            report_unstarted_failure(&claims, &request, &config, &error).await;
            return Err(error);
        }
    };
    let teams_callbacks = event
        .as_ref()
        .is_some_and(|event| event.event_type == "teams");

    // Strict queue mode first acquires one conditional Cosmos lease. A live
    // owner serializes deliveries; an expired owner can be taken over; and a
    // terminal run is an idempotent broker redelivery that must not execute.
    // The claim also carries the attempt's start evidence, and its answer says
    // whether the terminal update may carry the run's last callbacks too.
    // Without a claim, the token the API signed says so.
    let mut terminal_bundle =
        !config.terminal_status_ack_required() && claims.terminal_bundle && !teams_callbacks;
    let queue_lease = if config.terminal_status_ack_required() {
        if request.job_id.is_empty() {
            return Err(ExecutorError::InvalidRequest(
                "strict queue execution requires a broker job ID".to_string(),
            ));
        }
        let lease = QueueLeaseContext::new(request.job_id.clone(), create_id());
        let progress_url = format!(
            "{}/api/v1/execution/progress",
            claims.callback_url.trim_end_matches('/')
        );
        let client = callback_client();
        {
            check_execution_deadline(&config)?;
            let start_compute = crate::quota::BundledCompute::current(&claims, "started");
            let start_update = ProgressUpdateRequest {
                compute: start_compute
                    .as_ref()
                    .map(crate::quota::BundledCompute::report),
                ..lease_progress_update(&lease, config.strict_lease_duration_ms())
            };
            let sent_at = tokio::time::Instant::now();
            let acknowledgement = send_progress(
                &progress_url,
                &request.executor_jwt,
                &start_update,
                &config,
                &client,
            )
            .await?;
            if let Some(start_compute) = &start_compute {
                if !start_compute.confirm(acknowledgement.compute_recorded) {
                    *compute_start =
                        crate::quota::start_compute(&claims, &request.executor_jwt).await;
                }
            }

            let claimed = interpret_start_acknowledgement(&acknowledgement)?;
            if claimed == StartAcknowledgement::Execute {
                lease.renewed(sent_at);
                terminal_bundle = acknowledgement.terminal_bundle == Some(true) && !teams_callbacks;
            }
            match claimed {
                StartAcknowledgement::Execute => (),
                StartAcknowledgement::Busy { expires_at } => {
                    tracing::info!(
                        run_id = %claims.run_id,
                        expires_at,
                        "another delivery owns this run; acknowledging the duplicate"
                    );
                    return Ok(ExecutionResult {
                        run_id: claims.run_id,
                        status: crate::types::ExecutionStatus::Running,
                        output: None,
                        error: None,
                        duration_ms: 0,
                    });
                }
                StartAcknowledgement::AlreadyTerminal(status) => {
                    tracing::info!(
                        run_id = %claims.run_id,
                        acknowledged_status = %acknowledgement.status,
                        "execution delivery was already terminal; skipping duplicate workflow execution"
                    );
                    return Ok(ExecutionResult {
                        run_id: claims.run_id,
                        status,
                        output: None,
                        error: None,
                        duration_ms: start.elapsed().as_millis() as u64,
                    });
                }
            }
        }
        Some(lease)
    } else {
        None
    };

    check_execution_deadline(&config)?;
    // State construction and WASM downloads do not depend on each other.
    let (state, wasm_report) = tokio::join!(
        build_flow_state(
            &request.credentials,
            Some(HubAccess::for_run(
                &claims,
                &request.executor_jwt,
                request.profile.as_ref(),
            )),
        ),
        load_request_wasm(&request),
    );
    let state = match state {
        Ok(state) => state,
        Err(error) => {
            report_unstarted_failure(&claims, &request, &config, &error).await;
            if let Some(lease) = queue_lease.as_ref() {
                fail_refused_queue_run(
                    &claims,
                    &request.executor_jwt,
                    &config,
                    lease,
                    RejectionStage::Setup,
                    &error,
                    unlogged_rejection_summary(),
                )
                .await;
            }
            return Err(error);
        }
    };
    let execution_environment = state.execution_environment;
    let state = Arc::new(state);
    attach_append_committer(&state, &request, &claims).await;
    let (wasm_nodes, failed_wasm_packages) = match wasm_report {
        Ok(loaded) => loaded,
        Err(error) => {
            report_executor_rejection(
                &state,
                &request,
                &claims,
                &config,
                queue_lease.as_ref(),
                RejectionStage::Setup,
                &error,
            )
            .await;
            return Err(error);
        }
    };
    state.node_registry.write().await.node_registry = request_registry(wasm_nodes);

    // Set up event channel for API callback batching
    let (event_tx, event_rx) = mpsc::unbounded_channel::<ExecutionEvent>();
    let sequence = Arc::new(AtomicI32::new(0));

    // Start callback batcher for sending events to API
    let executor_jwt = request.executor_jwt.clone();
    let (callback_failure_tx, mut callback_failure_rx) = watch::channel::<Option<String>>(None);
    let callback_claims = claims.clone();
    let callback_jwt = executor_jwt.clone();
    let callback_config = config.clone();
    let callback_lease = queue_lease.clone();
    let run_channel = RunChannel::default();
    let callback_channel = run_channel.clone();
    callback_task.handle = Some(tokio::spawn(async move {
        let result = run_callback_batcher(
            event_rx,
            callback_claims,
            callback_jwt,
            callback_config,
            callback_lease,
            teams_callbacks,
            callback_channel,
            terminal_bundle,
        )
        .await;
        if let Err(error) = &result {
            let _ = callback_failure_tx.send(Some(error.to_string()));
        }
        result
    }));

    check_execution_deadline(&config)?;
    let board_id = &request.board_id;
    // Template build resolves every node against the registry, so a board
    // whose WASM packages failed to download errors here first — keep the
    // actionable package list in that error.
    let template = match resolve_run_template(&state, &request)
        .await
        .map_err(|e| match e {
            ExecutorError::BoardLoad(msg) if !failed_wasm_packages.is_empty() => {
                ExecutorError::BoardLoad(format!(
                    "{} (WASM packages failed to load: {})",
                    msg,
                    crate::wasm_loader::describe_failed_packages(&failed_wasm_packages)
                ))
            }
            other => other,
        }) {
        Ok(template) => template,
        Err(error) => {
            report_executor_rejection(
                &state,
                &request,
                &claims,
                &config,
                queue_lease.as_ref(),
                RejectionStage::Resolution,
                &error,
            )
            .await;
            return Err(error);
        }
    };
    let unavailable_wasm_packages = crate::wasm_loader::unavailable_board_wasm_packages(
        template.board.as_ref(),
        request.wasm_packages.as_ref(),
        &failed_wasm_packages,
    );
    if !unavailable_wasm_packages.is_empty() {
        let error = ExecutorError::Execution(format!(
            "Missing WASM package artifacts for board {}: {}",
            board_id,
            unavailable_wasm_packages.join(", ")
        ));
        report_executor_rejection(
            &state,
            &request,
            &claims,
            &config,
            queue_lease.as_ref(),
            RejectionStage::Setup,
            &error,
        )
        .await;
        return Err(error);
    }

    check_execution_deadline(&config)?;
    // Send start event to API
    send_event(
        &event_tx,
        &sequence,
        &claims.run_id,
        EventType::Log,
        serde_json::json!({ "message": "Execution started" }),
    );

    // Convert OAuth tokens from input format to core format
    let oauth_tokens: HashMap<String, OAuthToken> = request
        .oauth_tokens
        .as_ref()
        .map(|tokens| {
            tokens
                .iter()
                .map(|(k, v)| {
                    let token = OAuthToken {
                        access_token: v.access_token.clone(),
                        refresh_token: v.refresh_token.clone(),
                        expires_at: v.expires_at.map(|e| e as u64),
                        token_type: v.token_type.clone(),
                        hub_origin: None,
                        hub_subject: None,
                    };
                    (k.clone(), token)
                })
                .collect()
        })
        .unwrap_or_default();

    // Create run payload with the node_id to execute
    let mut profile: Profile = request
        .profile
        .as_ref()
        .and_then(|p| serde_json::from_value(p.clone()).ok())
        .unwrap_or_default();

    // Always use the API's callback URL as hub for remote interactions
    profile.hub = claims.callback_url.clone();

    let run_payload = RunPayload {
        id: request.node_id.clone(),
        payload: request.payload.clone(),
        runtime_variables: request.runtime_variables.clone(),
        filter_secrets: Some(true),
    };

    // Create BufferedInterComHandler - this is REQUIRED for meaningful execution output
    // It batches InterCom events and forwards them to the API callback
    let event_tx_clone = event_tx.clone();
    let sequence_clone = sequence.clone();
    let run_id_clone = claims.run_id.clone();
    let intercom_handler = BufferedInterComHandler::new(
        Arc::new(move |events| {
            let tx = event_tx_clone.clone();
            let seq = sequence_clone.clone();
            let run_id = run_id_clone.clone();
            Box::pin(async move {
                for intercom_event in events {
                    let seq_num = seq.fetch_add(1, Ordering::SeqCst);
                    let exec_event = ExecutionEvent {
                        id: execution_event_id(&run_id, seq_num),
                        run_id: run_id.clone(),
                        sequence: seq_num,
                        event_type: string_to_event_type(&intercom_event.event_type),
                        payload: intercom_event.payload,
                        created_at: chrono::Utc::now(),
                    };
                    let _ = tx.send(exec_event);
                }
                Ok(())
            })
        }),
        Some(50),
        Some(100),
        Some(true),
    );
    let callback = intercom_handler.into_callback();

    tracing::info!(
        stream_state = request.stream_state,
        app_id = %request.app_id,
        board_id = %request.board_id,
        node_id = %request.node_id,
        run_id = %claims.run_id,
        "Creating InternalRun with predetermined run_id"
    );

    let context_token = Some(request.executor_jwt.clone());

    let channel = match crate::channel::build_run_channel(
        request.channel.as_ref(),
        &claims.run_id,
        &claims.callback_url,
        context_token.as_deref(),
    )
    .await
    {
        Ok(channel) => {
            let _ = run_channel.set(channel.clone());
            channel
        }
        Err(error) => {
            let error = ExecutorError::RunInit(error.to_string());
            report_executor_rejection(
                &state,
                &request,
                &claims,
                &config,
                queue_lease.as_ref(),
                RejectionStage::Setup,
                &error,
            )
            .await;
            return Err(error);
        }
    };

    if let Err(error) = check_execution_deadline(&config) {
        channel.close().await;
        return Err(error);
    }
    let log_retention = request.log_retention(event.as_ref());
    let run = InternalRun::from_template(
        &request.app_id,
        template.clone(),
        event,
        &state,
        &profile,
        &run_payload,
        request.stream_state,
        callback,
        Some(request.credentials.clone()),
        context_token,
        oauth_tokens,
        Some(claims.run_id.clone()),
        Some(channel.clone()),
    )
    .await
    .map_err(|e| ExecutorError::RunInit(e.to_string()));

    let mut run = match run {
        Ok(run) => run,
        Err(error) => {
            channel.close().await;
            report_executor_rejection(
                &state,
                &request,
                &claims,
                &config,
                queue_lease.as_ref(),
                RejectionStage::Setup,
                &error,
            )
            .await;
            return Err(error);
        }
    };

    if !request.shadow {
        run.set_executor_api_auth(flow_like::flow::execution::ExecutorApiAuth::new(
            executor_jwt.clone(),
            claims.callback_url.clone(),
        ))
        .await;
    }

    run.set_execution_environment(execution_environment);
    if let Some(mode) = request.execution_mode {
        run.set_execution_mode(mode);
    }

    run.set_shadow(request.shadow).await;
    run.set_log_retention(log_retention).await;
    run.set_execution_sub(claims.sub.clone()).await;

    // Set user context if provided
    if let Some(user_context) = request.user_context.clone() {
        run.set_user_context(user_context);
    }

    compute_start.wait().await;
    if let Err(error) = check_execution_deadline(&config) {
        channel.close().await;
        return Err(error);
    }
    let cancellation = Some(config.cancellation().unwrap_or_default());
    let run_memory = cancellation
        .as_ref()
        .map(|token| crate::watchdog::watch_run(&claims.run_id, token));
    if let Some(token) = &cancellation {
        run.set_cancellation_token(token.clone());
        run.set_cancellation_log(
            "Execution cancelled or its deadline was reached",
            LogLevel::Error,
        );
    }

    // Execute with timeout while continuously renewing the independent Cosmos
    // ownership lease. Losing that lease cancels the run before another
    // delivery is allowed to take over.
    let mut quota_lease = match crate::quota::begin(&claims, &executor_jwt).await {
        Ok(lease) => lease,
        Err(error) => {
            channel.close().await;
            report_executor_rejection(
                &state,
                &request,
                &claims,
                &config,
                queue_lease.as_ref(),
                RejectionStage::Setup,
                &error,
            )
            .await;
            return Err(error);
        }
    };
    if let (Some(lease), Some(token)) = (&mut quota_lease, &cancellation) {
        lease.watch_cancellation(token.clone());
    }
    let runtime_timeout = quota_lease
        .as_ref()
        .map(|lease| lease.limit.min(config.execution_timeout()))
        .unwrap_or_else(|| config.execution_timeout());
    let workflow_started = Instant::now();
    let mut execution_future = Box::pin(async {
        if let Some(token) = &cancellation {
            let deadline = config
                .execution_deadline()
                .unwrap_or_else(|| tokio::time::Instant::now() + runtime_timeout)
                .min(tokio::time::Instant::now() + runtime_timeout);
            let mut execution = Box::pin(run.execute_deferred(state.clone()));
            tokio::select! {
                (meta, pending) = &mut execution => (Ok(meta), Some(pending)),
                _ = tokio::time::sleep_until(deadline) => {
                    token.cancel();
                    // Let the run join its flush task and close resources before
                    // the runtime decides whether its cleanup grace is exhausted.
                    let (meta, pending) = execution.await;
                    (Err(meta), Some(pending))
                }
            }
        } else {
            match tokio::time::timeout(runtime_timeout, run.execute_deferred(state.clone())).await {
                Ok((meta, pending)) => (Ok(meta), Some(pending)),
                Err(_) => (Err(None), None),
            }
        }
    });
    let mut lease_failure = None;
    let execution_result = if let Some(lease) = queue_lease.as_ref() {
        let mut renewal = Box::pin(maintain_queue_lease(
            &claims.callback_url,
            &executor_jwt,
            lease,
            &config,
        ));
        tokio::select! {
            result = &mut execution_future => Some(result),
            error = &mut renewal => {
                lease_failure = Some(error);
                None
            }
            changed = callback_failure_rx.changed() => {
                let detail = match changed {
                    Ok(()) => callback_failure_rx
                        .borrow()
                        .clone()
                        .unwrap_or_else(|| "strict callback task stopped unexpectedly".to_string()),
                    Err(_) => "strict callback task stopped unexpectedly".to_string(),
                };
                lease_failure = Some(ExecutorError::Callback(detail));
                None
            }
        }
    } else if teams_callbacks {
        tokio::select! {
            result = &mut execution_future => Some(result),
            changed = callback_failure_rx.changed() => {
                let detail = match changed {
                    Ok(()) => callback_failure_rx.borrow().clone()
                        .unwrap_or_else(|| "Teams callback task stopped unexpectedly".to_string()),
                    Err(_) => "Teams callback task stopped unexpectedly".to_string(),
                };
                lease_failure = Some(ExecutorError::Callback(detail));
                None
            }
        }
    } else {
        Some(execution_future.as_mut().await)
    };

    if lease_failure.is_some() {
        if let Some(token) = &cancellation {
            token.cancel();
        }
    }
    if let Some(error) = lease_failure {
        let pending_logs = if cancellation.is_some() {
            execution_future.as_mut().await.1
        } else {
            None
        };
        drop(execution_future);
        let lease_elapsed_ms = quota_lease.as_ref().map_or(0, |lease| lease.elapsed_ms());
        tokio::join!(
            persist_run_logs(pending_logs),
            settle_quota_lease(quota_lease.as_ref(), lease_elapsed_ms, "lease_lost"),
        );
        channel.close().await;
        callback_task.abort_and_join().await;
        drop(run);
        drop(intercom_handler);
        drop(event_tx);
        if teams_callbacks && queue_lease.is_none() {
            report_teams_callback_failure(&claims, &executor_jwt, &config, &error).await;
        }
        return Err(error);
    }
    let (execution_result, pending_logs) =
        execution_result.expect("execution result exists without lease failure");
    drop(execution_future);
    let workflow_duration_ms = workflow_started
        .elapsed()
        .as_nanos()
        .div_ceil(1_000_000)
        .min(u64::MAX as u128) as u64;
    let quota_status = if execution_result.is_err() {
        "timeout".to_owned()
    } else {
        format!(
            "{:?}",
            ExecutionStatus::from_final_run_status(&run.get_status().await)
        )
        .to_lowercase()
    };
    channel.close().await;

    // Flush any remaining buffered intercom events
    if let Err(e) = intercom_handler.flush().await {
        tracing::warn!(error = %e, "Failed to flush intercom handler");
    }

    let duration_ms = workflow_duration_ms;

    let (status, output, error, summary) = match &execution_result {
        Ok(log_meta) => {
            let summary = match log_meta {
                Some(meta) => RunSummary::from(meta),
                None => {
                    tracing::warn!(
                        "No log metadata returned from execution - logs may not have been flushed"
                    );
                    RunSummary::default()
                }
            };

            let status = ExecutionStatus::from_final_run_status(&run.get_status().await);
            let (event_type, message, error) = match &status {
                ExecutionStatus::Completed => (EventType::Log, "Execution completed", None),
                ExecutionStatus::Cancelled => (
                    EventType::Error,
                    "Execution cancelled",
                    Some("Execution cancelled".to_string()),
                ),
                ExecutionStatus::Failed | ExecutionStatus::Running => (
                    EventType::Error,
                    "Execution failed",
                    Some(
                        log_meta
                            .as_ref()
                            .and_then(|meta| meta.error_message.clone())
                            .unwrap_or_else(|| "Execution failed".to_string()),
                    ),
                ),
            };
            send_event(
                &event_tx,
                &sequence,
                &claims.run_id,
                event_type,
                serde_json::json!({ "message": message }),
            );
            (status, None, error, summary)
        }
        Err(log_meta) => {
            send_event(
                &event_tx,
                &sequence,
                &claims.run_id,
                EventType::Error,
                serde_json::json!({ "message": "Execution timeout" }),
            );
            (
                ExecutionStatus::Failed,
                None,
                Some("Execution timeout".to_string()),
                RunSummary {
                    log_level: Some(LogLevel::Fatal.to_u8()),
                    ..log_meta.as_ref().map(RunSummary::from).unwrap_or_default()
                },
            )
        }
    };
    let memory = run_memory
        .as_ref()
        .map(crate::watchdog::RunMemory::report)
        .unwrap_or_default();
    drop(run_memory);
    let (status, error, summary) = if memory.exhausted {
        (
            ExecutionStatus::Failed,
            Some(crate::watchdog::exhausted_message(memory)),
            RunSummary {
                log_level: Some(LogLevel::Fatal.to_u8()),
                ..summary
            },
        )
    } else {
        (status, error, summary)
    };
    let summary = summary.with_instance(memory);

    // The batcher only exits when every clone of event_tx is dropped.
    // run owns the InterComCallback chain and intercom_handler owns the
    // BatchedCallback Arc — both transitively hold event_tx_clone, so
    // they must be released before awaiting the batcher.
    drop(run);
    drop(intercom_handler);
    drop(event_tx);

    let delivery = async {
        let callback_result = callback_task
            .handle
            .as_mut()
            .expect("callback task exists")
            .await;
        callback_task.handle = None;
        let held_events = match callback_result {
            Ok(Err(error)) if teams_callbacks && queue_lease.is_none() => {
                report_teams_callback_failure(&claims, &executor_jwt, &config, &error).await;
                return Err(error);
            }
            Ok(result) if queue_lease.is_some() => result?,
            Ok(result) => result.unwrap_or_default(),
            Err(error) if queue_lease.is_some() || teams_callbacks => {
                let error = ExecutorError::Callback(format!("callback task failed: {error}"));
                if queue_lease.is_none() {
                    report_teams_callback_failure(&claims, &executor_jwt, &config, &error).await;
                }
                return Err(error);
            }
            Err(error) => {
                tracing::warn!(error = %error, "Callback task stopped unexpectedly");
                Vec::new()
            }
        };
        Ok::<_, ExecutorError>(held_events)
    };
    // The receipt is stored before the terminal update carries the settlement.
    let bundled_quota_finish = async {
        let quota = quota_lease.as_ref().filter(|_| terminal_bundle)?;
        match quota
            .bundled_finish(workflow_duration_ms, &quota_status)
            .await
        {
            Ok(finish) => Some(finish),
            Err(error) => {
                tracing::warn!(error = %error, "Runtime receipt could not be prepared; the quota settles on its own");
                None
            }
        }
    };
    // A consumer reads the run's logs once it sees the terminal status and has no
    // later signal to wait for, so they are written while the last events go out
    // and before that status is reported.
    let (delivered, (), quota_finish) = tokio::join!(
        delivery,
        persist_run_logs(pending_logs),
        bundled_quota_finish
    );
    let mut quota_settled = false;

    let terminal = async {
        let held_events = delivered?;

        // A slow final event upload may consume most of the lease window. Renew
        // a lease past half its duration before the terminal conditional write
        // so a slow callback cannot turn a successful workflow into an
        // expired-owner race.
        if let Some(lease) = queue_lease
            .as_ref()
            .filter(|lease| lease.needs_renewal(config.strict_lease_duration_ms()))
        {
            let sent_at = tokio::time::Instant::now();
            let renewal = send_progress(
                &format!(
                    "{}/api/v1/execution/progress",
                    claims.callback_url.trim_end_matches('/')
                ),
                &executor_jwt,
                &lease_progress_update(lease, config.strict_lease_duration_ms()),
                &config,
                &callback_client(),
            )
            .await?;
            if !matches!(
                interpret_start_acknowledgement(&renewal)?,
                StartAcknowledgement::Execute
            ) {
                return Err(ExecutorError::Callback(
                    "execution lease was not renewed before terminal acknowledgement".to_string(),
                ));
            }
            lease.renewed(sent_at);
        }

        // The terminal update carries the last events, the quota settlement and
        // the attempt's end evidence when the API takes them.
        let finish_compute = terminal_bundle
            .then(|| crate::quota::BundledCompute::current(&claims, "completed"))
            .flatten();
        let progress_update = ProgressUpdateRequest {
            progress: Some(100),
            current_step: None,
            status: Some(format!("{:?}", status).to_lowercase()),
            output_len: None,
            error: error.clone(),
            job_id: queue_lease.as_ref().map(|lease| lease.job_id.clone()),
            lease_token: queue_lease.as_ref().map(|lease| lease.token.clone()),
            lease_duration_ms: None,
            compute: finish_compute
                .as_ref()
                .map(crate::quota::BundledCompute::report),
            events: (!held_events.is_empty())
                .then(|| held_events.iter().map(api_event_input).collect()),
            quota_finish: quota_finish.clone(),
            summary,
        };

        let progress_url = format!(
            "{}/api/v1/execution/progress",
            claims.callback_url.trim_end_matches('/')
        );
        let http_client = callback_client();
        let progress_result = send_progress(
            &progress_url,
            &executor_jwt,
            &progress_update,
            &config,
            &http_client,
        )
        .await;

        let acknowledgement = if config.terminal_status_ack_required() {
            let acknowledgement = progress_result?;
            ensure_terminal_acknowledgement(&acknowledgement, &status)?;
            if !acknowledgement.accepted {
                tracing::info!(
                    run_id = %claims.run_id,
                    acknowledged_status = %acknowledgement.status,
                    "terminal status was already persisted by an earlier delivery"
                );
            }
            Some(acknowledgement)
        } else {
            progress_result
                .inspect_err(
                    |error| tracing::warn!(error = %error, "Failed to send final progress update"),
                )
                .ok()
        };
        if let Some(acknowledgement) = &acknowledgement {
            quota_settled = quota_finish.is_some() && acknowledgement.quota_settled == Some(true);
            if let Some(finish_compute) = &finish_compute {
                finish_compute.confirm(acknowledgement.compute_recorded);
            }
        }
        let bundle_taken = acknowledgement
            .as_ref()
            .is_some_and(|acknowledgement| acknowledgement.terminal_bundle == Some(true));
        if !held_events.is_empty() && !bundle_taken {
            // The update did not land, or an older API took the status but not
            // the events it carried.
            store_late_events(
                &claims,
                &executor_jwt,
                &config,
                queue_lease.as_ref(),
                &held_events,
            )
            .await;
        }
        Ok::<(), ExecutorError>(())
    }
    .await;

    if !quota_settled {
        settle_quota_lease(quota_lease.as_ref(), workflow_duration_ms, &quota_status).await;
    }
    terminal?;

    Ok(ExecutionResult {
        run_id: claims.run_id,
        status,
        output,
        error,
        duration_ms,
    })
}

fn string_to_event_type(s: &str) -> EventType {
    match s {
        "log" => EventType::Log,
        "progress" => EventType::Progress,
        "output" => EventType::Output,
        "error" => EventType::Error,
        "chunk" => EventType::Chunk,
        "node_start" => EventType::NodeStart,
        "node_end" => EventType::NodeEnd,
        other => EventType::Custom(other.to_string()),
    }
}

fn send_event(
    tx: &mpsc::UnboundedSender<ExecutionEvent>,
    sequence: &Arc<AtomicI32>,
    run_id: &str,
    event_type: EventType,
    payload: serde_json::Value,
) {
    let seq = sequence.fetch_add(1, Ordering::SeqCst);
    let event = ExecutionEvent {
        id: execution_event_id(run_id, seq),
        run_id: run_id.to_string(),
        sequence: seq,
        event_type,
        payload,
        created_at: chrono::Utc::now(),
    };
    let _ = tx.send(event);
}

fn execution_event_id(run_id: &str, sequence: i32) -> String {
    let digest = blake3::hash(format!("{run_id}:{sequence}").as_bytes());
    format!("evt-{}", digest.to_hex())
}

fn assign_callback_identity(event: &mut ExecutionEvent, sequence: i32) {
    event.sequence = sequence;
    event.id = execution_event_id(&event.run_id, sequence);
}

fn api_event_input(event: &ExecutionEvent) -> ApiEventInput {
    ApiEventInput {
        id: Some(event.id.clone()),
        sequence: Some(event.sequence),
        event_type: event_type_to_string(&event.event_type),
        payload: event.payload.clone(),
    }
}

fn is_teams_output(event: &ExecutionEvent) -> bool {
    matches!(&event.event_type, EventType::Custom(kind) if kind == "interaction_request" || kind == "chat_out")
}

/// An outbound Teams event is delivered inside `/api/v1/execution/events`
/// before the API acknowledges it; that route has the API's 120 s data deadline.
const TEAMS_DELIVERY_TIMEOUT: Duration = Duration::from_secs(130);
const TEAMS_RETRY_DELAY_CAP: Duration = Duration::from_secs(30);

type RunChannel = Arc<std::sync::OnceLock<Arc<dyn Channel>>>;

fn within_run_deadline(
    config: &ExecutorConfig,
    wanted: Duration,
) -> Result<Duration, ExecutorError> {
    match config.execution_deadline() {
        Some(deadline) => {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                return Err(ExecutorError::Timeout);
            }
            Ok(wanted.min(remaining))
        }
        None => Ok(wanted),
    }
}

fn event_callback_timeout(
    config: &ExecutorConfig,
    teams_callbacks: bool,
    events: &[ExecutionEvent],
) -> Result<Duration, ExecutorError> {
    if !teams_callbacks {
        return Ok(config.callback_timeout());
    }
    let timeout = if events.iter().any(is_teams_output) {
        config.callback_timeout().max(TEAMS_DELIVERY_TIMEOUT)
    } else {
        config.callback_timeout()
    };
    within_run_deadline(config, timeout)
}

/// Validation, rendering, size and Teams refusals: repeating the batch cannot
/// change them. Conflicts (a delivery still in flight), throttling and server
/// errors are transient.
fn is_deterministic_refusal(status: reqwest::StatusCode) -> bool {
    status.is_client_error()
        && !matches!(
            status,
            reqwest::StatusCode::REQUEST_TIMEOUT
                | reqwest::StatusCode::CONFLICT
                | reqwest::StatusCode::TOO_MANY_REQUESTS
        )
}

fn teams_retry_delay(attempt: u32, retry_after: Option<Duration>) -> Duration {
    retry_after
        .unwrap_or_else(|| Duration::from_secs(2 << attempt.min(4)))
        .min(TEAMS_RETRY_DELAY_CAP)
}

/// Tickets of the interaction requests in `batch`, so their waiters can be
/// released when the API refuses to deliver them.
fn interaction_tickets(channel: &dyn Channel, batch: &[ExecutionEvent]) -> Vec<ChannelTicket> {
    batch
        .iter()
        .filter(|event| {
            matches!(&event.event_type, EventType::Custom(kind) if kind == "interaction_request")
        })
        .filter_map(|event| {
            let request_id = event.payload.get("id")?.as_str()?;
            let expires_at = event.payload.get("expires_at")?.as_i64()?;
            Some(ChannelTicket {
                request_id: request_id.to_string(),
                expires_at,
                handle: channel.handle().for_request(request_id, expires_at),
            })
        })
        .collect()
}

async fn report_teams_callback_failure(
    claims: &ExecutorClaims,
    executor_jwt: &str,
    config: &ExecutorConfig,
    error: &ExecutorError,
) {
    let update = ProgressUpdateRequest {
        progress: None,
        current_step: None,
        status: Some("failed".into()),
        output_len: None,
        error: Some(error.to_string()),
        job_id: None,
        lease_token: None,
        lease_duration_ms: None,
        summary: RunSummary::default(),
        ..Default::default()
    };
    if let Err(report_error) = send_progress(
        &format!(
            "{}/api/v1/execution/progress",
            claims.callback_url.trim_end_matches('/')
        ),
        executor_jwt,
        &update,
        config,
        &callback_client(),
    )
    .await
    {
        tracing::error!(error = %report_error, run_id = %claims.run_id, "Could not report Teams delivery failure");
    }
}

/// The run's outcome is already decided, so a failed log write is only logged.
async fn persist_run_logs(pending_logs: Option<flow_like::flow::execution::PendingRunLogs>) {
    let Some(pending) = pending_logs else {
        return;
    };
    if let Err(error) = pending.persist().await {
        tracing::error!(error = %error, "Failed to persist the final run logs");
    }
}

/// The run's outcome is already decided, so a failed settlement is only logged.
async fn settle_quota_lease(
    quota_lease: Option<&crate::quota::RuntimeLease>,
    duration_ms: u64,
    status: &str,
) {
    let Some(lease) = quota_lease else {
        return;
    };
    if let Err(error) = lease.finish(duration_ms, status).await {
        tracing::error!(error = %error, status, "Failed to settle the runtime quota");
    }
}

/// Sends events the terminal update carried when the API did not take them.
/// The run's outcome is already decided, so a failure is only logged.
async fn store_late_events(
    claims: &ExecutorClaims,
    executor_jwt: &str,
    config: &ExecutorConfig,
    queue_lease: Option<&QueueLeaseContext>,
    events: &[ExecutionEvent],
) {
    let url = format!(
        "{}/api/v1/execution/events",
        claims.callback_url.trim_end_matches('/')
    );
    if let Err(failure) = send_events_to_api(
        &url,
        executor_jwt,
        events,
        config,
        &callback_client(),
        queue_lease,
        false,
    )
    .await
    {
        tracing::error!(error = %failure.error, unsent = events.len(), "The run's last events were not delivered");
    }
}

/// Marks a run that failed before any state existed to record it as failed;
/// strict queue deliveries report through the broker instead.
async fn report_unstarted_failure(
    claims: &ExecutorClaims,
    request: &ExecutionRequest,
    config: &ExecutorConfig,
    error: &ExecutorError,
) {
    if !config.terminal_status_ack_required() {
        report_teams_callback_failure(claims, &request.executor_jwt, config, error).await;
    }
}

struct EventsCallbackFailure {
    error: ExecutorError,
    /// The API refused the batch for a reason a repeat cannot change.
    rejected: bool,
}

impl From<ExecutorError> for EventsCallbackFailure {
    fn from(error: ExecutorError) -> Self {
        Self {
            error,
            rejected: false,
        }
    }
}

struct EventsCallback<'a> {
    url: String,
    jwt: &'a str,
    config: &'a ExecutorConfig,
    client: reqwest::Client,
    queue_lease: Option<&'a QueueLeaseContext>,
    teams_callbacks: bool,
    channel: &'a RunChannel,
    chunk_size: usize,
}

/// Events kept for retry while the callback is down; beyond this the oldest go.
const MAX_RETAINED_EVENTS: usize = 10_000;

impl EventsCallback<'_> {
    /// Sends the queue oldest-first in chunks. In non-strict mode a failed chunk
    /// and everything after it stays queued for the next flush, so assigned
    /// sequence numbers never become a permanent gap.
    async fn flush(
        &self,
        batch: &mut Vec<ExecutionEvent>,
        failure_log: &str,
    ) -> Result<(), ExecutorError> {
        while !batch.is_empty() {
            let end = batch.len().min(self.chunk_size);
            let sent = send_events_to_api(
                &self.url,
                self.jwt,
                &batch[..end],
                self.config,
                &self.client,
                self.queue_lease,
                self.teams_callbacks,
            )
            .await;
            match sent {
                Ok(()) => {
                    batch.drain(..end);
                }
                Err(failure) => {
                    let handled = self.recover(failure, &batch[..end], failure_log).await;
                    match handled {
                        Ok(true) => {
                            batch.drain(..end);
                        }
                        Ok(false) => {
                            trim_retained(batch);
                            return Ok(());
                        }
                        Err(error) => {
                            batch.clear();
                            return Err(error);
                        }
                    }
                }
            }
        }
        Ok(())
    }

    /// A refused Teams interaction ends without a response instead of failing
    /// the run; any other failure is fatal in strict modes. Otherwise a refused
    /// batch is dropped (`Ok(true)`), since repeating it would block every later
    /// event behind it, and a transient failure leaves the events queued (`Ok(false)`).
    async fn recover(
        &self,
        failure: EventsCallbackFailure,
        batch: &[ExecutionEvent],
        failure_log: &str,
    ) -> Result<bool, ExecutorError> {
        if failure.rejected && self.teams_callbacks {
            if let Some(channel) = self.channel.get() {
                let tickets = interaction_tickets(channel.as_ref(), batch);
                if !tickets.is_empty() {
                    for ticket in &tickets {
                        channel.abandon(ticket).await;
                    }
                    tracing::error!(
                        error = %failure.error,
                        interactions = tickets.len(),
                        "Teams interaction delivery was refused; the interaction ends without a response"
                    );
                    return Ok(true);
                }
            }
        }
        if self.queue_lease.is_some() || self.teams_callbacks {
            return Err(failure.error);
        }
        if failure.rejected {
            tracing::error!(error = %failure.error, dropped = batch.len(), "{}", failure_log);
            return Ok(true);
        }
        tracing::warn!(error = %failure.error, queued = batch.len(), "{}", failure_log);
        Ok(false)
    }
}

fn trim_retained(batch: &mut Vec<ExecutionEvent>) {
    if batch.len() > MAX_RETAINED_EVENTS {
        let dropped = batch.len() - MAX_RETAINED_EVENTS;
        batch.drain(..dropped);
        tracing::error!(
            dropped,
            "Events callback backlog full; dropped the oldest events"
        );
    }
}

/// Spaces flushes at least `interval` apart while sending the first event after
/// an idle period immediately.
struct FlushPacer {
    interval: Duration,
    last_flush: Option<tokio::time::Instant>,
}

impl FlushPacer {
    fn new(interval: Duration) -> Self {
        Self {
            interval,
            last_flush: None,
        }
    }

    fn next_flush_at(&self) -> tokio::time::Instant {
        self.last_flush
            .map_or_else(tokio::time::Instant::now, |at| at + self.interval)
    }

    fn record_flush(&mut self) {
        self.last_flush = Some(tokio::time::Instant::now());
    }
}

/// Sends the run's events until its sender closes. With `hold_final`, the last
/// chunk is handed back for the terminal update to carry instead of being sent.
#[allow(clippy::too_many_arguments)]
async fn run_callback_batcher(
    mut event_rx: mpsc::UnboundedReceiver<ExecutionEvent>,
    claims: ExecutorClaims,
    executor_jwt: String,
    config: ExecutorConfig,
    queue_lease: Option<QueueLeaseContext>,
    teams_callbacks: bool,
    run_channel: RunChannel,
    hold_final: bool,
) -> Result<Vec<ExecutionEvent>, ExecutorError> {
    let callback = EventsCallback {
        url: format!(
            "{}/api/v1/execution/events",
            claims.callback_url.trim_end_matches('/')
        ),
        jwt: &executor_jwt,
        config: &config,
        client: callback_client(),
        queue_lease: queue_lease.as_ref(),
        teams_callbacks,
        channel: &run_channel,
        chunk_size: config.max_batch_size.clamp(1, 1_000),
    };
    let mut batch = Vec::new();
    // Multiple producers can reserve an AtomicI32 value and reach the channel
    // in the opposite order. Assign the durable identity at this single
    // consumer for every runtime, guaranteeing contiguous ordered callbacks
    // and avoiding the API's legacy read/max/write allocation path.
    let mut callback_next_sequence = 0_i32;
    let send_threshold = config.max_batch_size.clamp(1, 1_000);
    let mut pacer = FlushPacer::new(config.batch_interval());
    // While a failed backlog waits, only the paced timer retries it, so the size
    // threshold cannot turn every new event into another retry round.
    let mut backlogged = false;

    loop {
        let flush_at = pacer.next_flush_at();
        tokio::select! {
            // Queued events join the batch before the timer may flush it, so a
            // burst that arrives together is delivered together.
            biased;
            event = event_rx.recv() => {
                match event {
                    Some(mut e) => {
                        assign_callback_identity(&mut e, callback_next_sequence);
                        callback_next_sequence = callback_next_sequence.checked_add(1).ok_or_else(|| {
                            ExecutorError::Callback(
                                "execution event sequence exceeded i32 capacity".to_string(),
                            )
                        })?;
                        let outbound = teams_callbacks && is_teams_output(&e);
                        batch.push(e);
                        // Send each Teams card or reply immediately and alone among
                        // outbound events, keeping the API's delivery work bounded.
                        // A steady stream keeps this branch ready, so a due retry of a
                        // backlog is taken here instead of waiting for the timer.
                        let retry_due = tokio::time::Instant::now() >= flush_at;
                        if (batch.len() >= send_threshold && (!backlogged || retry_due)) || outbound {
                            callback.flush(&mut batch, "Failed to send events batch").await?;
                            backlogged = !batch.is_empty();
                            pacer.record_flush();
                        }
                    }
                    None => {
                        if hold_final {
                            let held = batch.split_off(batch.len().saturating_sub(callback.chunk_size));
                            callback.flush(&mut batch, "Failed to send final events batch").await?;
                            if batch.is_empty() {
                                return Ok(held);
                            }
                            batch.extend(held);
                        }
                        callback.flush(&mut batch, "Failed to send final events batch").await?;
                        if !batch.is_empty() {
                            tracing::error!(unsent = batch.len(), "Events callback still failing at run end; events were not delivered");
                        }
                        return Ok(Vec::new());
                    }
                }
            }
            _ = tokio::time::sleep_until(flush_at), if !batch.is_empty() => {
                callback.flush(&mut batch, "Failed to send events batch").await?;
                backlogged = !batch.is_empty();
                pacer.record_flush();
            }
        }
    }
}

fn event_type_to_string(event_type: &EventType) -> String {
    match event_type {
        EventType::Log => "log".to_string(),
        EventType::Progress => "progress".to_string(),
        EventType::Output => "output".to_string(),
        EventType::Error => "error".to_string(),
        EventType::Chunk => "chunk".to_string(),
        EventType::NodeStart => "node_start".to_string(),
        EventType::NodeEnd => "node_end".to_string(),
        EventType::Custom(s) => s.clone(),
    }
}

const EVENTS_RETRY_BASE_MS: u64 = 200;

/// Exponential backoff from 200 ms, plus up to 50% jitter (`jitter_permille` in 0..=500).
fn events_retry_delay(attempt: u32, jitter_permille: u64) -> Duration {
    let base = EVENTS_RETRY_BASE_MS << attempt.min(6);
    Duration::from_millis(base + base * jitter_permille.min(500) / 1000)
}

fn jitter_permille() -> u64 {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.subsec_nanos());
    u64::from(nanos) % 501
}

async fn send_events_to_api(
    url: &str,
    jwt: &str,
    events: &[ExecutionEvent],
    config: &ExecutorConfig,
    client: &reqwest::Client,
    queue_lease: Option<&QueueLeaseContext>,
    teams_callbacks: bool,
) -> Result<(), EventsCallbackFailure> {
    let api_events: Vec<ApiEventInput> = events.iter().map(api_event_input).collect();

    let request = PushEventsRequest {
        events: api_events,
        job_id: queue_lease.map(|lease| lease.job_id.clone()),
        lease_token: queue_lease.map(|lease| lease.token.clone()),
    };
    let mut last_failure = None;

    for attempt in 0..=config.callback_retries {
        let timeout = event_callback_timeout(config, teams_callbacks, events)?;
        let result = client
            .post(url)
            .header("Authorization", format!("Bearer {}", jwt))
            .header("Content-Type", "application/json")
            .timeout(timeout)
            .json(&request)
            .send()
            .await;

        let mut delay_hint = None;
        match result {
            Ok(response) if response.status().is_success() => return Ok(()),
            Ok(response) => {
                let status = response.status();
                delay_hint = retry_after(response.headers());
                let body = response.text().await.unwrap_or_default();
                tracing::warn!(attempt, status = %status, body = %body, "Events callback failed");
                let failure = format!(
                    "HTTP {status}: {}",
                    body.chars().take(512).collect::<String>()
                );
                if is_deterministic_refusal(status) {
                    let subject = if teams_callbacks {
                        "Teams delivery callback"
                    } else {
                        "Events callback"
                    };
                    return Err(EventsCallbackFailure {
                        error: ExecutorError::Callback(format!(
                            "{subject} was rejected: {failure}"
                        )),
                        rejected: true,
                    });
                }
                last_failure = Some(failure);
            }
            Err(e) => {
                tracing::warn!(attempt, error = %e, "Events callback error");
                last_failure = Some(e.to_string());
            }
        }

        if attempt < config.callback_retries {
            let delay = if teams_callbacks {
                within_run_deadline(config, teams_retry_delay(attempt, delay_hint))?
            } else {
                events_retry_delay(attempt, jitter_permille())
            };
            tokio::time::sleep(delay).await;
        }
    }

    let message = if teams_callbacks {
        format!(
            "Teams delivery callback failed after {} retries: {}",
            config.callback_retries,
            last_failure.unwrap_or_else(|| "No acknowledgement".into())
        )
    } else {
        format!("Failed after {} retries", config.callback_retries)
    };
    Err(ExecutorError::Callback(message).into())
}

async fn send_progress(
    url: &str,
    jwt: &str,
    progress: &ProgressUpdateRequest,
    config: &ExecutorConfig,
    client: &reqwest::Client,
) -> Result<ProgressUpdateResponse, ExecutorError> {
    for attempt in 0..=config.callback_retries {
        let result = client
            .post(url)
            .header("Authorization", format!("Bearer {}", jwt))
            .header("Content-Type", "application/json")
            .timeout(config.callback_timeout())
            .json(progress)
            .send()
            .await;

        match result {
            Ok(response) if response.status().is_success() => {
                match response.json::<ProgressUpdateResponse>().await {
                    Ok(acknowledgement) => return Ok(acknowledgement),
                    Err(error) => {
                        tracing::warn!(attempt, error = %error, "Progress callback returned an invalid acknowledgement");
                    }
                }
            }
            Ok(response) => {
                let status = response.status();
                let body = response.text().await.unwrap_or_default();
                tracing::warn!(attempt, status = %status, body = %body, "Progress callback failed");
            }
            Err(e) => {
                tracing::warn!(attempt, error = %e, "Progress callback error");
            }
        }

        if attempt < config.callback_retries {
            tokio::time::sleep(std::time::Duration::from_millis(100 * (attempt as u64 + 1))).await;
        }
    }

    Err(ExecutorError::Callback(format!(
        "Failed after {} retries",
        config.callback_retries
    )))
}

fn parse_acknowledged_status(status: &str) -> Option<ExecutionStatus> {
    if status.eq_ignore_ascii_case("running") || status.eq_ignore_ascii_case("pending") {
        Some(ExecutionStatus::Running)
    } else if status.eq_ignore_ascii_case("completed") {
        Some(ExecutionStatus::Completed)
    } else if status.eq_ignore_ascii_case("failed") || status.eq_ignore_ascii_case("timeout") {
        Some(ExecutionStatus::Failed)
    } else if status.eq_ignore_ascii_case("cancelled") {
        Some(ExecutionStatus::Cancelled)
    } else {
        None
    }
}

fn lease_progress_update(
    lease: &QueueLeaseContext,
    lease_duration_ms: i64,
) -> ProgressUpdateRequest {
    ProgressUpdateRequest {
        progress: None,
        current_step: None,
        status: Some("running".to_string()),
        output_len: None,
        error: None,
        job_id: Some(lease.job_id.clone()),
        lease_token: Some(lease.token.clone()),
        lease_duration_ms: Some(lease_duration_ms),
        summary: RunSummary::default(),
        ..Default::default()
    }
}

/// Best-effort terminal `Failed` for a queued run whose broker message is
/// being dead-lettered without a successful terminal callback.
///
/// The strict-lease contract only accepts a terminal update from the current
/// delivery owner, so this claims the lease with a fresh token first and then
/// persists `Failed` through the lease-protected path. A run that is already
/// terminal is treated as settled. When another delivery still holds a live
/// lease the run is left to its owner and an error is returned; callers must
/// treat any error as non-fatal.
pub async fn report_queue_failure(
    executor_jwt: &str,
    job_id: &str,
    error: &str,
    config: &ExecutorConfig,
) -> Result<(), ExecutorError> {
    let claims = verify_jwt_async(executor_jwt).await?;
    let progress_url = format!(
        "{}/api/v1/execution/progress",
        claims.callback_url.trim_end_matches('/')
    );
    let lease = QueueLeaseContext::new(job_id.to_string(), create_id());
    let update = ProgressUpdateRequest {
        progress: None,
        current_step: None,
        status: Some("failed".to_string()),
        output_len: None,
        error: Some(error.to_string()),
        job_id: Some(lease.job_id.clone()),
        lease_token: Some(lease.token.clone()),
        lease_duration_ms: None,
        summary: RunSummary::default(),
        ..Default::default()
    };
    fail_leased_run(&progress_url, executor_jwt, &lease, &update, config).await
}

/// Persists `update`, a terminal `Failed`, through the strict lease contract.
///
/// The API accepts a terminal write only from the current, unexpired delivery
/// owner, so this claims or renews `lease` first. A run that is already
/// terminal counts as settled. When another delivery holds a live lease the
/// run is left to that owner and an error is returned.
async fn fail_leased_run(
    progress_url: &str,
    executor_jwt: &str,
    lease: &QueueLeaseContext,
    update: &ProgressUpdateRequest,
    config: &ExecutorConfig,
) -> Result<(), ExecutorError> {
    let client = callback_client();
    let acknowledgement = send_progress(
        progress_url,
        executor_jwt,
        &lease_progress_update(lease, config.strict_lease_duration_ms()),
        config,
        &client,
    )
    .await?;
    match interpret_start_acknowledgement(&acknowledgement)? {
        StartAcknowledgement::Execute => {}
        StartAcknowledgement::AlreadyTerminal(_) => return Ok(()),
        StartAcknowledgement::Busy { .. } => {
            return Err(ExecutorError::Callback(
                "another delivery holds the execution lease; leaving the run to its owner"
                    .to_string(),
            ));
        }
    }

    let acknowledgement =
        send_progress(progress_url, executor_jwt, update, config, &client).await?;
    ensure_terminal_acknowledgement(&acknowledgement, &ExecutionStatus::Failed)
}

async fn maintain_queue_lease(
    callback_url: &str,
    executor_jwt: &str,
    lease: &QueueLeaseContext,
    config: &ExecutorConfig,
) -> ExecutorError {
    let progress_url = format!(
        "{}/api/v1/execution/progress",
        callback_url.trim_end_matches('/')
    );
    let client = callback_client();
    loop {
        tokio::time::sleep(config.strict_lease_renewal()).await;
        let update = lease_progress_update(lease, config.strict_lease_duration_ms());
        let sent_at = tokio::time::Instant::now();
        let acknowledgement =
            match send_progress(&progress_url, executor_jwt, &update, config, &client).await {
                Ok(acknowledgement) => acknowledgement,
                Err(error) => return error,
            };
        match interpret_start_acknowledgement(&acknowledgement) {
            Ok(StartAcknowledgement::Execute) => {
                lease.renewed(sent_at);
                tracing::debug!("renewed strict queue execution lease");
            }
            Ok(StartAcknowledgement::Busy { .. }) => {
                return ExecutorError::Callback(
                    "execution lease ownership was lost during renewal".to_string(),
                );
            }
            Ok(StartAcknowledgement::AlreadyTerminal(_)) => {
                return ExecutorError::Callback(
                    "execution became terminal before the owning delivery completed".to_string(),
                );
            }
            Err(error) => return error,
        }
    }
}

fn interpret_start_acknowledgement(
    acknowledgement: &ProgressUpdateResponse,
) -> Result<StartAcknowledgement, ExecutorError> {
    match parse_acknowledged_status(&acknowledgement.status) {
        Some(ExecutionStatus::Running)
            if acknowledgement.accepted && acknowledgement.lease_acquired == Some(true) =>
        {
            Ok(StartAcknowledgement::Execute)
        }
        Some(ExecutionStatus::Running)
            if !acknowledgement.accepted
                && acknowledgement.lease_acquired == Some(false)
                && acknowledgement.lease_expires_at.is_some() =>
        {
            Ok(StartAcknowledgement::Busy {
                expires_at: acknowledgement.lease_expires_at.unwrap(),
            })
        }
        Some(
            status @ (ExecutionStatus::Completed
            | ExecutionStatus::Failed
            | ExecutionStatus::Cancelled),
        ) => Ok(StartAcknowledgement::AlreadyTerminal(status)),
        _ => Err(ExecutorError::Callback(
            "API did not acknowledge a runnable or terminal execution state".to_string(),
        )),
    }
}

fn ensure_terminal_acknowledgement(
    acknowledgement: &ProgressUpdateResponse,
    expected: &ExecutionStatus,
) -> Result<(), ExecutorError> {
    let acknowledged = parse_acknowledged_status(&acknowledgement.status).ok_or_else(|| {
        ExecutorError::Callback("API returned an unknown execution status".to_string())
    })?;

    if matches!(acknowledged, ExecutionStatus::Running) {
        return Err(ExecutorError::Callback(
            "API did not persist a terminal execution status".to_string(),
        ));
    }

    // If this request performed the update, the persisted status must be the
    // status it submitted. `accepted = false` means an earlier retry already
    // committed a terminal status; any terminal value is then sufficient to
    // make broker settlement safe without replaying side effects.
    if acknowledgement.accepted && &acknowledged != expected {
        return Err(ExecutorError::Callback(
            "API acknowledged a different terminal execution status".to_string(),
        ));
    }

    Ok(())
}

#[cfg(test)]
mod model_egress_tests {
    use super::*;
    use flow_like::bit::{Bit, BitModelClassification, BitTypes, LLMParameters};
    use flow_like::flow_like_model_provider::history::{History, HistoryMessage, Role};
    use flow_like::flow_like_model_provider::provider::{ModelApiSurface, ModelProvider};
    use flow_like::models::llm::ModelFactory;
    use std::net::SocketAddr;
    use std::sync::atomic::AtomicUsize;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// A Bit as a provider node builds it: its own key and endpoint.
    fn board_built_bit(endpoint: &str) -> Bit {
        let params = [
            ("api_key", "board-key"),
            ("endpoint", endpoint),
            ("model_id", "upstream-model"),
        ];
        Bit {
            id: "board-built".to_string(),
            bit_type: BitTypes::Llm,
            parameters: serde_json::to_value(LLMParameters {
                context_length: 8_192,
                model_classification: BitModelClassification::default(),
                data_classification: None,
                provider: ModelProvider {
                    api_surface: Some(ModelApiSurface::ChatCompletions),
                    provider_name: "custom:openai".to_string(),
                    model_id: Some("upstream-model".to_string()),
                    version: None,
                    params: Some(
                        params
                            .into_iter()
                            .map(|(name, value)| (name.to_string(), serde_json::json!(value)))
                            .collect(),
                    ),
                },
            })
            .unwrap(),
            ..Bit::default()
        }
    }

    /// A loopback listener that answers every connection and counts them.
    async fn loopback_endpoint() -> (SocketAddr, Arc<AtomicUsize>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let served = Arc::new(AtomicUsize::new(0));
        let count = served.clone();
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                count.fetch_add(1, Ordering::SeqCst);
                let mut request = [0u8; 8192];
                let _ = socket.read(&mut request).await;
                let _ = socket
                    .write_all(b"HTTP/1.1 400 Bad Request\r\ncontent-length: 0\r\nconnection: close\r\n\r\n")
                    .await;
                let _ = socket.shutdown().await;
            }
        });
        (address, served)
    }

    /// The connections a loopback endpoint sees from one call of a board-built Bit.
    async fn loopback_connections_from(environment: ExecutionEnvironment) -> usize {
        let (address, served) = loopback_endpoint().await;
        let mut state =
            FlowLikeState::new(FlowLikeConfig::new(), HTTPClient::new_without_refetch());
        enter_environment(&mut state, environment);
        let model = ModelFactory::new()
            .build(
                &board_built_bit(&format!("http://{address}/v1")),
                Arc::new(state),
                None,
                None,
            )
            .await
            .expect("the endpoint is checked when a request is sent");
        let history = History::new(
            "upstream-model".to_string(),
            vec![HistoryMessage::from_string(Role::User, "Hello")],
        );
        assert!(
            model.invoke(&history, None).await.is_err(),
            "{environment:?}"
        );
        served.load(Ordering::SeqCst)
    }

    #[tokio::test]
    async fn a_server_executor_keeps_board_built_bits_off_its_own_network_plane() {
        assert_eq!(
            loopback_connections_from(ExecutionEnvironment::Server).await,
            0,
            "a server executor never connects to loopback for a Bit's endpoint"
        );
        assert!(
            loopback_connections_from(ExecutionEnvironment::Local).await > 0,
            "a local executor reaches the endpoint, so the server refusal is the guard's"
        );
    }

    #[test]
    fn only_server_executors_confine_board_built_bits() {
        for (environment, expected) in [
            (ExecutionEnvironment::Server, ProviderEgress::Private),
            (ExecutionEnvironment::Local, ProviderEgress::Open),
            (ExecutionEnvironment::Desktop, ProviderEgress::Open),
        ] {
            let mut state =
                FlowLikeState::new(FlowLikeConfig::new(), HTTPClient::new_without_refetch());
            enter_environment(&mut state, environment);
            assert_eq!(state.execution_environment, environment);
            assert_eq!(state.model_egress, expected, "{environment:?}");
            let allows = |address: &str| state.model_egress.allows_ip(address.parse().unwrap());
            assert!(allows("10.0.0.5"), "{environment:?}");
            assert_eq!(
                allows("169.254.169.254"),
                environment != ExecutionEnvironment::Server,
                "{environment:?}"
            );
        }
    }
}

#[cfg(test)]
mod event_parsing_tests {
    use super::*;

    #[test]
    fn supplied_invalid_event_is_rejected_instead_of_running_without_it() {
        for json in ["{", "{}", "null"] {
            let error = parse_event(Some(json)).expect_err("invalid event must fail");
            assert!(matches!(error, ExecutorError::InvalidRequest(_)));
            assert!(error.to_string().contains("Invalid event_json"));
        }
        assert!(parse_event(None).expect("direct board execution").is_none());
    }

    #[test]
    fn supplied_event_keeps_its_version() {
        let json = serde_json::json!({
            "id": "event-1",
            "name": "Page load",
            "description": "",
            "board_id": "board-1",
            "node_id": "entry-1",
            "variables": {},
            "config": [],
            "active": true,
            "priority": 0,
            "event_type": "page",
            "event_version": [1, 2, 3],
            "created_at": {"secs_since_epoch": 0, "nanos_since_epoch": 0},
            "updated_at": {"secs_since_epoch": 0, "nanos_since_epoch": 0}
        });
        let event = parse_event(Some(&json.to_string()))
            .expect("valid event")
            .expect("provided event");
        assert_eq!(event.event_version, (1, 2, 3));
        assert_eq!(event.id, "event-1");
    }
}

#[cfg(test)]
mod callback_event_identity_tests {
    use super::*;

    fn event(run_id: &str, provisional_sequence: i32) -> ExecutionEvent {
        ExecutionEvent {
            id: "provisional".into(),
            run_id: run_id.into(),
            sequence: provisional_sequence,
            event_type: EventType::Chunk,
            payload: serde_json::json!({"sequence": provisional_sequence}),
            created_at: chrono::Utc::now(),
        }
    }

    #[test]
    fn callback_consumer_assigns_canonical_identity_without_a_queue_lease() {
        let mut first = event("run-1", 9);
        let mut second = event("run-1", 3);
        assign_callback_identity(&mut first, 0);
        assign_callback_identity(&mut second, 1);

        assert_eq!(first.sequence, 0);
        assert_eq!(first.id, execution_event_id("run-1", 0));
        assert_eq!(second.sequence, 1);
        assert_eq!(second.id, execution_event_id("run-1", 1));
        let api = api_event_input(&second);
        assert_eq!(api.id.as_deref(), Some(second.id.as_str()));
        assert_eq!(api.sequence, Some(1));
    }

    #[tokio::test(start_paused = true)]
    async fn teams_delivery_budget_is_longer_and_never_outlives_the_run() {
        let config = ExecutorConfig::default();
        let mut output = event("run", 0);
        output.event_type = EventType::Custom("interaction_request".into());
        assert_eq!(
            event_callback_timeout(&config, false, &[output.clone()]).unwrap(),
            Duration::from_secs(5)
        );
        assert_eq!(
            event_callback_timeout(&config, true, &[output.clone()]).unwrap(),
            TEAMS_DELIVERY_TIMEOUT
        );
        assert!(TEAMS_DELIVERY_TIMEOUT >= Duration::from_secs(120 + 10));
        assert_eq!(
            event_callback_timeout(&config, true, &[event("run", 1)]).unwrap(),
            Duration::from_secs(5)
        );
        let config = config.with_execution_deadline(
            tokio::time::Instant::now() + Duration::from_secs(12),
            flow_like_types::tokio_util::sync::CancellationToken::new(),
        );
        assert_eq!(
            event_callback_timeout(&config, true, &[output.clone()]).unwrap(),
            Duration::from_secs(12)
        );
        tokio::time::advance(Duration::from_secs(12)).await;
        assert!(matches!(
            event_callback_timeout(&config, true, &[output]),
            Err(ExecutorError::Timeout)
        ));
    }

    async fn callback_server(
        status: axum::http::StatusCode,
    ) -> (
        ExecutorClaims,
        Arc<tokio::sync::Mutex<Vec<serde_json::Value>>>,
        tokio::task::JoinHandle<()>,
    ) {
        let received = Arc::new(tokio::sync::Mutex::new(Vec::new()));
        let captured = received.clone();
        let router = axum::Router::new().route(
            "/api/v1/execution/events",
            axum::routing::post(move |axum::Json(body): axum::Json<serde_json::Value>| {
                let captured = captured.clone();
                async move {
                    captured.lock().await.push(body);
                    (status, [(axum::http::header::RETRY_AFTER, "0")])
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let task = tokio::spawn(async move {
            axum::serve(listener, router).await.unwrap();
        });
        let claims = serde_json::from_value(serde_json::json!({
            "sub":"user", "run_id":"run", "app_id":"app", "board_id":"board",
            "callback_url":format!("http://{address}"), "typ":"executor", "iss":"flow-like",
            "aud":"flow-like-executor", "iat":0, "nbf":0, "exp":0, "jti":"test"
        }))
        .unwrap();
        (claims, received, task)
    }

    #[tokio::test]
    async fn teams_callbacks_send_each_outbound_event_in_its_own_batch() {
        let (claims, received, server) = callback_server(axum::http::StatusCode::OK).await;
        let (tx, rx) = mpsc::unbounded_channel();
        for kind in ["log", "interaction_request", "log", "chat_out"] {
            let mut output = event("run", 0);
            output.event_type = string_to_event_type(kind);
            tx.send(output).unwrap();
        }
        drop(tx);
        let mut config = ExecutorConfig::default();
        config.callback_retries = 0;
        run_callback_batcher(
            rx,
            claims,
            "token".into(),
            config,
            None,
            true,
            RunChannel::default(),
            false,
        )
        .await
        .unwrap();
        let batches = received.lock().await;
        let mut outbound_count = 0;
        for batch in batches.iter() {
            let outbound = batch["events"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|event| {
                    matches!(
                        event["event_type"].as_str(),
                        Some("interaction_request" | "chat_out")
                    )
                })
                .count();
            assert!(outbound <= 1);
            outbound_count += outbound;
        }
        assert_eq!(outbound_count, 2);
        server.abort();
    }

    #[tokio::test]
    async fn teams_delivery_errors_are_fatal_without_a_queue_lease() {
        let (claims, _, server) = callback_server(axum::http::StatusCode::BAD_GATEWAY).await;
        for teams_callbacks in [false, true] {
            let (tx, rx) = mpsc::unbounded_channel();
            let mut output = event("run", 0);
            output.event_type = EventType::Custom("interaction_request".into());
            tx.send(output).unwrap();
            drop(tx);
            let mut config = ExecutorConfig::default();
            config.callback_retries = 0;
            let result = run_callback_batcher(
                rx,
                claims.clone(),
                "token".into(),
                config,
                None,
                teams_callbacks,
                RunChannel::default(),
                false,
            )
            .await;
            assert_eq!(result.is_err(), teams_callbacks);
        }
        server.abort();
    }

    #[tokio::test]
    async fn a_refused_batch_is_dropped_after_one_attempt_so_later_events_still_go_out() {
        let (claims, received, server) = callback_server(axum::http::StatusCode::BAD_REQUEST).await;
        let (tx, rx) = mpsc::unbounded_channel();
        for _ in 0..3 {
            tx.send(event("run", 0)).unwrap();
        }
        drop(tx);
        let mut config = ExecutorConfig::default();
        config.callback_retries = 2;
        config.max_batch_size = 1;
        run_callback_batcher(
            rx,
            claims,
            "token".into(),
            config,
            None,
            false,
            RunChannel::default(),
            false,
        )
        .await
        .unwrap();
        let sequences: Vec<i64> = received
            .lock()
            .await
            .iter()
            .map(|batch| batch["events"][0]["sequence"].as_i64().unwrap())
            .collect();
        assert_eq!(sequences, [0, 1, 2]);
        server.abort();
    }

    #[test]
    fn teams_deterministic_refusals_are_not_retried() {
        for status in [400, 401, 403, 404, 413, 422] {
            assert!(is_deterministic_refusal(
                reqwest::StatusCode::from_u16(status).unwrap()
            ));
        }
        for status in [408, 409, 429, 500, 502, 503, 504] {
            assert!(!is_deterministic_refusal(
                reqwest::StatusCode::from_u16(status).unwrap()
            ));
        }
        assert_eq!(teams_retry_delay(0, None), Duration::from_secs(2));
        assert_eq!(teams_retry_delay(2, None), Duration::from_secs(8));
        assert_eq!(teams_retry_delay(9, None), TEAMS_RETRY_DELAY_CAP);
        assert_eq!(
            teams_retry_delay(0, Some(Duration::from_secs(3600))),
            TEAMS_RETRY_DELAY_CAP
        );
    }

    #[tokio::test(start_paused = true)]
    async fn pacer_flushes_the_first_event_after_idle_without_waiting() {
        let interval = Duration::from_millis(250);
        let mut pacer = FlushPacer::new(interval);
        let started = tokio::time::Instant::now();
        tokio::time::sleep_until(pacer.next_flush_at()).await;
        assert_eq!(started.elapsed(), Duration::ZERO);

        pacer.record_flush();
        tokio::time::advance(interval * 4).await;
        let idle_again = tokio::time::Instant::now();
        tokio::time::sleep_until(pacer.next_flush_at()).await;
        assert_eq!(idle_again.elapsed(), Duration::ZERO);
    }

    #[tokio::test(start_paused = true)]
    async fn pacer_coalesces_a_burst_into_flushes_one_interval_apart() {
        let interval = Duration::from_millis(250);
        let mut pacer = FlushPacer::new(interval);
        let mut flushes = Vec::new();
        for _ in 0..4 {
            // Events keep arriving every 10 ms; each flush waits for its slot.
            tokio::time::advance(Duration::from_millis(10)).await;
            tokio::time::sleep_until(pacer.next_flush_at()).await;
            pacer.record_flush();
            flushes.push(tokio::time::Instant::now());
        }
        assert!(flushes
            .windows(2)
            .all(|pair| pair[1].duration_since(pair[0]) >= interval));
    }

    #[test]
    fn events_retry_backoff_is_exponential_with_bounded_jitter() {
        assert_eq!(events_retry_delay(0, 0), Duration::from_millis(200));
        assert_eq!(events_retry_delay(1, 0), Duration::from_millis(400));
        assert_eq!(events_retry_delay(2, 0), Duration::from_millis(800));
        assert_eq!(events_retry_delay(0, 500), Duration::from_millis(300));
        assert_eq!(events_retry_delay(2, 10_000), Duration::from_millis(1200));
    }

    #[test]
    fn retained_backlog_drops_the_oldest_events_beyond_the_cap() {
        let mut batch: Vec<ExecutionEvent> = (0..MAX_RETAINED_EVENTS as i32 + 5)
            .map(|sequence| event("run", sequence))
            .collect();
        trim_retained(&mut batch);
        assert_eq!(batch.len(), MAX_RETAINED_EVENTS);
        assert_eq!(batch[0].sequence, 5);
    }

    async fn run_teams_batch(
        status: axum::http::StatusCode,
        output: ExecutionEvent,
        channel: RunChannel,
    ) -> (Result<(), ExecutorError>, usize) {
        let (claims, received, server) = callback_server(status).await;
        let (tx, rx) = mpsc::unbounded_channel();
        tx.send(output).unwrap();
        drop(tx);
        let mut config = ExecutorConfig::default();
        config.callback_retries = 2;
        let result = run_callback_batcher(
            rx,
            claims,
            "token".into(),
            config,
            None,
            true,
            channel,
            false,
        )
        .await
        .map(drop);
        let attempts = received.lock().await.len();
        server.abort();
        (result, attempts)
    }

    /// Full chunks still go out as they fill; what is left when the run ends
    /// is handed back for the terminal update.
    #[tokio::test]
    async fn a_held_final_chunk_is_handed_back_instead_of_sent() {
        let (claims, received, server) = callback_server(axum::http::StatusCode::OK).await;
        let (tx, rx) = mpsc::unbounded_channel();
        for _ in 0..5 {
            tx.send(event("run", 0)).unwrap();
        }
        drop(tx);
        let mut config = ExecutorConfig::default();
        config.max_batch_size = 2;
        let held = run_callback_batcher(
            rx,
            claims,
            "token".into(),
            config,
            None,
            false,
            RunChannel::default(),
            true,
        )
        .await
        .unwrap();
        let sent: Vec<i64> = received
            .lock()
            .await
            .iter()
            .flat_map(|batch| batch["events"].as_array().unwrap().clone())
            .map(|event| event["sequence"].as_i64().unwrap())
            .collect();
        assert_eq!(sent, [0, 1, 2, 3]);
        assert_eq!(
            held.iter().map(|event| event.sequence).collect::<Vec<_>>(),
            [4]
        );
        server.abort();
    }

    #[tokio::test]
    async fn teams_callbacks_retry_in_flight_deliveries_and_fail_when_they_persist() {
        let mut output = event("run", 0);
        output.event_type = EventType::Custom("chat_out".into());
        let (result, attempts) = run_teams_batch(
            axum::http::StatusCode::CONFLICT,
            output,
            RunChannel::default(),
        )
        .await;
        assert!(result.is_err());
        assert_eq!(attempts, 3);
    }

    #[tokio::test]
    async fn refused_chat_output_fails_the_run_without_retrying() {
        let mut output = event("run", 0);
        output.event_type = EventType::Custom("chat_out".into());
        let (result, attempts) = run_teams_batch(
            axum::http::StatusCode::UNPROCESSABLE_ENTITY,
            output,
            RunChannel::default(),
        )
        .await;
        assert!(result.unwrap_err().to_string().contains("rejected"));
        assert_eq!(attempts, 1);
    }

    #[tokio::test]
    async fn refused_interaction_ends_that_interaction_and_keeps_the_run() {
        let channel = flow_like_types::channel::InProcessChannel::register(
            "teams-refused-interaction",
            Duration::from_secs(60),
        )
        .await;
        let ticket = channel.open(Duration::from_secs(60)).await.unwrap();
        let waiter = {
            let (channel, ticket) = (channel.clone(), ticket.clone());
            tokio::spawn(async move { channel.wait(&ticket, None).await.unwrap() })
        };
        let run_channel = RunChannel::default();
        let _ = run_channel.set(channel.clone());
        let mut output = event("run", 0);
        output.event_type = EventType::Custom("interaction_request".into());
        output.payload =
            serde_json::json!({"id": ticket.request_id, "expires_at": ticket.expires_at});
        let (result, attempts) = run_teams_batch(
            axum::http::StatusCode::UNPROCESSABLE_ENTITY,
            output,
            run_channel,
        )
        .await;
        result.unwrap();
        assert_eq!(attempts, 1);
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(5), waiter)
                .await
                .unwrap()
                .unwrap(),
            flow_like_types::channel::ChannelOutcome::Closed
        );
    }
}

#[cfg(test)]
mod shadow_claim_binding_tests {
    use super::*;

    fn claims(shadow: Option<bool>) -> ExecutorClaims {
        serde_json::from_value(serde_json::json!({
            "sub": "user-1",
            "run_id": "run-1",
            "app_id": "app-1",
            "board_id": "board-1",
            "shadow": shadow,
            "dispatch_hash": "test-envelope",
            "callback_url": "https://api.example",
            "typ": "executor",
            "iss": "flow-like",
            "aud": "flow-like-executor",
            "iat": 0,
            "nbf": 0,
            "exp": 0,
            "jti": "jti-1"
        }))
        .expect("claims deserialize")
    }

    pub(super) fn request(shadow: bool) -> ExecutionRequest {
        let mut request: ExecutionRequest = serde_json::from_value(serde_json::json!({
            "app_id": "app-1",
            "board_id": "board-1",
            "node_id": "node-1",
            "shadow": shadow,
            "credentials": {
                "Aws": {
                    "access_key_id": "AKIAIOSFODNN7EXAMPLE",
                    "secret_access_key": "secret",
                    "session_token": null,
                    "meta_bucket": "meta",
                    "content_bucket": "content",
                    "logs_bucket": "logs",
                    "region": "us-east-1",
                    "expiration": null
                }
            },
            "executor_jwt": "jwt",
            "artifact": {
                "url": "https://meta.example/apps/app-1/compiled/board-1/1_0_0.flcb?sig",
                "path": "apps/app-1/compiled/board-1/1_0_0.flcb",
                "registry_fingerprint": "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
            }
        }))
        .expect("request deserializes");
        request.dispatch_hash = Some("test-envelope".into());
        request
    }

    #[test]
    fn altered_or_unbound_dispatches_are_rejected_before_artifact_loading() {
        let signed = claims(Some(false));
        let mut request = request(false);
        assert!(validate_executor_request_claims(&signed, &request).is_ok());
        request.dispatch_hash = Some("changed-envelope".into());
        assert!(validate_executor_request_claims(&signed, &request).is_err());
        request.dispatch_hash = None;
        assert!(validate_executor_request_claims(&signed, &request).is_err());
        let mut unsigned = signed;
        unsigned.dispatch_hash = None;
        assert!(validate_executor_request_claims(&unsigned, &request).is_err());
    }

    fn latest_cron_payload() -> crate::types::DispatchPayload {
        let mut wire = serde_json::to_value(request(false)).unwrap();
        wire["job_id"] = serde_json::json!("job-1");
        wire["run_id"] = serde_json::json!("run-1");
        wire["user_id"] = serde_json::json!("user-1");
        wire["callback_url"] = serde_json::json!("https://api.example");
        wire["board_version"] =
            serde_json::json!(flow_like_types::dispatch::ETAG_BOUND_LATEST_VERSION_SENTINEL);
        wire["board_etag"] = serde_json::json!("etag-a");
        wire["execution_mode"] = serde_json::json!("scheduled");
        wire["artifact"]["source_etag"] = serde_json::json!("etag-a");
        serde_json::from_value(wire).unwrap()
    }

    fn cron_claims(payload: &crate::types::DispatchPayload) -> ExecutorClaims {
        let mut signed = claims(Some(false));
        signed.event_id = Some("cron-event-1".into());
        signed.dispatch_hash =
            Some(flow_like_types::dispatch::dispatch_payload_hash(payload).unwrap());
        signed
    }

    #[test]
    fn latest_cron_dispatch_does_not_require_page_context() {
        let payload = latest_cron_payload();
        let signed = cron_claims(&payload);
        let request = ExecutionRequest::try_from(payload).unwrap();

        assert!(signed.page_execution.is_none());
        assert_eq!(request.board_version, None);
        assert_eq!(request.board_etag.as_deref(), Some("etag-a"));
        assert_eq!(artifact_version_key(&request).unwrap(), "latest@etag-a");
        validate_executor_request_claims(&signed, &request)
            .expect("a signed Latest Cron dispatch is authorized without Page claims");
    }

    #[test]
    fn latest_cron_dispatch_rejects_tampering_and_missing_signature_binding() {
        let payload = latest_cron_payload();
        let signed = cron_claims(&payload);
        let original = serde_json::to_value(&payload).unwrap();
        for (field, replacement) in [
            ("board_etag", serde_json::json!("etag-b")),
            ("node_id", serde_json::json!("another-entry")),
            ("artifact", {
                let mut artifact = original["artifact"].clone();
                artifact["url"] = serde_json::json!("https://example.invalid/substituted.flcb");
                artifact
            }),
        ] {
            let mut wire = original.clone();
            wire[field] = replacement;
            let changed: crate::types::DispatchPayload = serde_json::from_value(wire).unwrap();
            let request = ExecutionRequest::try_from(changed).unwrap();
            let error = validate_executor_request_claims(&signed, &request).unwrap_err();
            assert!(
                error.to_string().contains("complete dispatch payload"),
                "{field}: {error}"
            );
        }

        let request = ExecutionRequest::try_from(payload).unwrap();
        let mut unsigned = signed;
        unsigned.dispatch_hash = None;
        let error = validate_executor_request_claims(&unsigned, &request).unwrap_err();
        assert!(
            error.to_string().contains("complete dispatch payload"),
            "{error}"
        );
    }

    #[test]
    fn pinned_cron_dispatch_remains_authorized_without_page_context() {
        let mut payload = latest_cron_payload();
        payload.board_version = Some((1, 2, 3));
        payload.board_etag = None;
        payload.artifact.as_mut().unwrap().source_etag = None;
        let signed = cron_claims(&payload);
        let request = ExecutionRequest::try_from(payload).unwrap();

        assert_eq!(artifact_version_key(&request).unwrap(), "1_2_3");
        validate_executor_request_claims(&signed, &request)
            .expect("a pinned Cron dispatch remains authorized without Page claims");
    }

    #[test]
    fn latest_dispatch_with_page_claims_still_enforces_page_authority() {
        let payload = latest_cron_payload();
        let mut signed = cron_claims(&payload);
        signed.page_execution = Some(ExecutorPageExecutionClaims {
            page_id: "page-1".into(),
            manifest_revision: "revision-1".into(),
            board_version: None,
            board_etag: Some("etag-a".into()),
            target_node_id: Some("node-1".into()),
            entry_authority_revision: None,
            wasm_authority_revision: None,
            allowed_entry_node_ids: vec!["node-1".into()],
        });
        let request = ExecutionRequest::try_from(payload).unwrap();
        validate_executor_request_claims(&signed, &request).unwrap();

        let mut changed = signed.clone();
        changed.event_id = None;
        assert!(validate_executor_request_claims(&changed, &request).is_err());

        let mut changed = signed.clone();
        changed.page_execution.as_mut().unwrap().board_etag = Some("etag-b".into());
        assert!(validate_executor_request_claims(&changed, &request).is_err());

        let mut changed = signed;
        changed.page_execution.as_mut().unwrap().target_node_id = Some("another-entry".into());
        assert!(validate_executor_request_claims(&changed, &request).is_err());
    }

    /// Bytes the API would have persisted: a board holding one real catalog
    /// node, compiled and encoded against the prepared registry.
    fn artifact_bytes_for(board_id: &str, fingerprint: &[u8; 32]) -> Vec<u8> {
        use flow_like::flow::board::Board;
        use flow_like::flow::compiled::{compile::compile_board_with_catalog, encode_artifact};

        let registry = PREPARED_REGISTRY.clone();
        let mut node = registry
            .get_nodes()
            .into_iter()
            .find(|node| !node.only_offline)
            .expect("the catalog is not empty");
        node.id = "n1".into();
        let mut board =
            Board::new_detached(Some(board_id.to_string()), Path::from("apps").join("app-1"));
        board.nodes.insert(node.id.clone(), node);
        let compiled = compile_board_with_catalog(&board, registry.as_ref()).expect("compile");
        encode_artifact(&compiled, fingerprint).expect("encode")
    }

    #[test]
    fn fetched_artifact_bytes_become_a_template_for_exactly_the_requested_board() {
        let registry = PREPARED_REGISTRY.clone();
        let fingerprint = registry.fingerprint();
        let request = request(false);

        let template = template_from_fetched(
            &artifact_bytes_for("board-1", &fingerprint),
            &fingerprint,
            registry.as_ref(),
            &request,
            ExecutionEnvironment::Server,
        )
        .expect("an artifact for this board and registry is accepted");
        assert_eq!(template.board.id, "board-1");

        let error = template_from_fetched(
            &artifact_bytes_for("board-9", &fingerprint),
            &fingerprint,
            registry.as_ref(),
            &request,
            ExecutionEnvironment::Server,
        )
        .err()
        .expect("an artifact for another board is refused");
        assert!(error.to_string().contains("board-9"), "{error}");

        let error = template_from_fetched(
            &artifact_bytes_for("board-1", &[9u8; 32]),
            &fingerprint,
            registry.as_ref(),
            &request,
            ExecutionEnvironment::Server,
        )
        .err()
        .expect("an artifact for another registry is refused");
        assert!(error.to_string().contains("this executor runs"), "{error}");
    }

    #[test]
    fn the_cache_key_pins_a_floating_run_to_the_artifacts_source_etag() {
        let mut request = request(false);
        request.artifact.source_etag = Some("etag-a".into());
        assert_eq!(artifact_version_key(&request).unwrap(), "latest@etag-a");

        request.board_etag = Some("etag-page".into());
        assert_eq!(
            artifact_version_key(&request).unwrap(),
            "latest@etag-page",
            "a Page run's authorized ETag wins over the resolved one"
        );

        request.board_etag = None;
        request.board_version = Some((1, 2, 3));
        assert_eq!(artifact_version_key(&request).unwrap(), "1_2_3");

        request.board_version = None;
        request.artifact.source_etag = None;
        assert!(
            artifact_version_key(&request).is_err(),
            "no identity, no key"
        );
    }

    #[test]
    fn widget_artifact_revisions_separate_templates_but_presigned_urls_do_not() {
        let mut request = request(false);
        request.artifact.source_etag = Some("same-board-etag".into());
        let first = template_cache_key(&request, &[0; 32]).unwrap();
        request.artifact.url = "https://store.example/new-signature".into();
        assert_eq!(template_cache_key(&request, &[0; 32]).unwrap(), first);
        request.artifact.path.push_str("-changed-widget-revision");
        assert_ne!(template_cache_key(&request, &[0; 32]).unwrap(), first);

        request.board_version = Some((1, 0, 0));
        let pinned = template_cache_key(&request, &[0; 32]).unwrap();
        request.artifact.path.push_str("-another-widget-revision");
        assert_ne!(template_cache_key(&request, &[0; 32]).unwrap(), pinned);
    }

    /// The in-process isolation is driven by the signed claim, never by the
    /// unsigned payload byte: any disagreement fails closed.
    #[test]
    fn shadow_flag_is_load_bearing_from_the_signed_claims() {
        validate_executor_request_claims(&claims(Some(true)), &request(true))
            .expect("matching shadow flags are accepted");
        validate_executor_request_claims(&claims(None), &request(false))
            .expect("old JWTs without the claim mean a normal run");
        validate_executor_request_claims(&claims(Some(false)), &request(false))
            .expect("an explicit non-shadow claim matches a normal payload");

        assert!(validate_executor_request_claims(&claims(None), &request(true)).is_err());
        assert!(validate_executor_request_claims(&claims(Some(true)), &request(false)).is_err());
        assert!(validate_executor_request_claims(&claims(Some(false)), &request(true)).is_err());
    }
}

#[cfg(test)]
mod offline_node_tests {
    use super::shadow_claim_binding_tests::request;
    use super::*;
    use flow_like::flow::board::Board;
    use flow_like::flow::compiled::{compile::compile_board_with_catalog, encode_artifact};
    use flow_like::flow::execution::context::ExecutionContext;
    use flow_like::flow::node::{Node, NodeLogic};

    struct TestNode {
        only_offline: bool,
    }

    #[flow_like_types::async_trait]
    impl NodeLogic for TestNode {
        fn get_node(&self) -> Node {
            let mut node = Node::new("test_offline", "Test", "", "Test");
            node.set_only_offline(self.only_offline);
            node
        }

        async fn run(&self, _: &mut ExecutionContext) -> flow_like_types::Result<()> {
            panic!("artifact resolution must never execute a node")
        }
    }

    fn artifact(only_offline: bool) -> (FlowNodeRegistryInner, ExecutionRequest, Vec<u8>) {
        let logic: Arc<dyn NodeLogic> = Arc::new(TestNode { only_offline });
        let mut registry = FlowNodeRegistryInner::new(1);
        registry.insert(logic.get_node(), logic);
        let mut request = request(false);
        request.board_id = create_id();
        request.board_version = Some((1, 0, 0));
        let mut board = Board::new_detached(Some(request.board_id.clone()), Path::default());
        let mut node = registry.get_node("test_offline").unwrap();
        node.id = request.node_id.clone();
        // A workflow author can clear the serialized flag. The catalog remains authoritative.
        node.only_offline = false;
        board.nodes.insert(node.id.clone(), node);
        let mut compiled = compile_board_with_catalog(&board, &registry).unwrap();
        for node in &mut compiled.nodes {
            node.only_offline = false;
        }
        let bytes = encode_artifact(&compiled, &registry.fingerprint()).unwrap();
        (registry, request, bytes)
    }

    #[test]
    fn remote_artifact_resolution_rejects_offline_nodes_with_forged_metadata() {
        for only_offline in [false, true] {
            let (registry, request, bytes) = artifact(only_offline);
            let result = template_from_fetched(
                &bytes,
                &registry.fingerprint(),
                &registry,
                &request,
                ExecutionEnvironment::Server,
            );
            if only_offline {
                let error = result.err().expect("offline node must be rejected");
                assert!(matches!(error, ExecutorError::BoardLoad(_)));
                assert!(error.to_string().contains("test_offline"), "{error}");
            } else {
                assert!(result.is_ok(), "ordinary nodes remain executable");
            }
        }
    }

    #[tokio::test]
    async fn cached_local_template_is_rechecked_for_remote_execution() {
        let (registry, request, bytes) = artifact(true);
        let fingerprint = registry.fingerprint();
        let template = template_from_fetched(
            &bytes,
            &fingerprint,
            &registry,
            &request,
            ExecutionEnvironment::Local,
        )
        .expect("a local host can load offline nodes");
        let cache_key = template_cache_key(&request, &fingerprint).unwrap();
        TEMPLATE_CACHE.insert(cache_key, template);
        let registry = Arc::new(registry);
        for environment in [ExecutionEnvironment::Local, ExecutionEnvironment::Server] {
            let mut state =
                FlowLikeState::new(FlowLikeConfig::new(), HTTPClient::new_without_refetch());
            state.execution_environment = environment;
            state.node_registry.write().await.node_registry = registry.clone();
            let result = resolve_run_template(&Arc::new(state), &request).await;
            if environment == ExecutionEnvironment::Server {
                let error = result.err().expect("cached offline node must be rejected");
                assert!(error.to_string().contains("test_offline"), "{error}");
            } else {
                assert!(result.is_ok(), "local cache lookup must succeed");
            }
        }
    }
}

#[cfg(test)]
mod hub_widget_source_tests {
    use super::shadow_claim_binding_tests::request;
    use super::*;

    #[tokio::test]
    async fn fetched_and_cached_templates_install_the_current_widget_revision() {
        use flow_like::a2ui::{micro_widget::load_app_widget, widget::Widget};
        use flow_like::flow::{board::Board, compiled};
        use std::sync::atomic::AtomicUsize;

        async fn run_state() -> Arc<FlowLikeState> {
            let state =
                FlowLikeState::new(FlowLikeConfig::new(), HTTPClient::new_without_refetch());
            state
                .register_app_widget_source(Arc::new(crate::widgets::HubWidgetSource::new(
                    "http://127.0.0.1:9",
                    "jwt".into(),
                )))
                .await;
            Arc::new(state)
        }

        let first_state = run_state().await;
        let registry = first_state.node_registry.read().await.node_registry.clone();
        let fingerprint = registry.fingerprint();
        let board = Board::new_detached(Some("board-1".into()), Path::default());
        let base = compiled::encode_artifact(
            &compiled::compile::compile_board_with_catalog(&board, &registry).unwrap(),
            &fingerprint,
        )
        .unwrap();
        let bundle = |revision: &str| {
            let mut widget = Widget::new("widget", "Widget", "root");
            widget.description = Some(revision.to_string());
            compiled::append_widget_snapshot(
                &base,
                &compiled::ArtifactWidgetSnapshot {
                    format_version: 1,
                    app_id: "app-1".into(),
                    board_id: "board-1".into(),
                    board_identity: "latest@same-board".into(),
                    revision: revision.into(),
                    widgets: vec![compiled::ArtifactWidgetEntry {
                        selector: "Widget".into(),
                        widget_id: "widget".into(),
                        source_etag: revision.into(),
                        widget,
                    }],
                },
            )
            .unwrap()
        };
        let first_bytes = bundle("first");
        let second_bytes = bundle("second");
        let reads = Arc::new(AtomicUsize::new(0));
        let observed = reads.clone();
        let router = axum::Router::new().route(
            "/{revision}",
            axum::routing::get(
                move |axum::extract::Path(revision): axum::extract::Path<String>| {
                    let bytes = if revision == "first" {
                        first_bytes.clone()
                    } else {
                        second_bytes.clone()
                    };
                    observed.fetch_add(1, Ordering::SeqCst);
                    async move { bytes }
                },
            ),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base_url = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let mut request = request(false);
        request.artifact.source_etag = Some("same-board".into());
        request.artifact.path = format!("{}/first.flcb", create_id());
        request.artifact.url = format!("{base_url}/first");
        let first = resolve_run_template(&first_state, &request).await.unwrap();
        assert_eq!(
            load_app_widget("app-1", "Widget", first_state)
                .await
                .unwrap()
                .unwrap()
                .description
                .as_deref(),
            Some("first")
        );

        let cached_state = run_state().await;
        request.artifact.url = "http://127.0.0.1:9/unreachable".into();
        let cached = resolve_run_template(&cached_state, &request).await.unwrap();
        assert!(Arc::ptr_eq(&first, &cached));
        assert_eq!(
            load_app_widget("app-1", "Widget", cached_state)
                .await
                .unwrap()
                .unwrap()
                .description
                .as_deref(),
            Some("first")
        );

        request.artifact.path.push_str("-second");
        request.artifact.url = format!("{base_url}/second");
        let second_state = run_state().await;
        let second = resolve_run_template(&second_state, &request).await.unwrap();
        assert!(!Arc::ptr_eq(&first, &second));
        assert_eq!(
            load_app_widget("app-1", "Widget", second_state)
                .await
                .unwrap()
                .unwrap()
                .description
                .as_deref(),
            Some("second")
        );
        assert_eq!(reads.load(Ordering::SeqCst), 2);
        server.abort();
    }

    #[tokio::test]
    async fn a_run_with_a_hub_gets_a_source_for_both_widget_lists_and_one_without_gets_none() {
        let credentials = request(false).credentials;
        let hub = HubAccess {
            callback_url: "http://127.0.0.1:9".into(),
            jwt: "jwt".into(),
            hosted_frontend: false,
            app_id: "app-1".into(),
            relay_ids: Vec::new(),
        };

        let with_hub = build_flow_state(&credentials, Some(hub))
            .await
            .expect("the state is built without reaching storage");
        assert!(with_hub.app_widget_source().await.is_some());
        assert!(
            with_hub.package_widget_source().await.is_some(),
            "without it Instantiate Widget finds no package widget on an executor"
        );

        let without_hub = build_flow_state(&credentials, None)
            .await
            .expect("the state is built without reaching storage");
        assert!(without_hub.app_widget_source().await.is_none());
        assert!(without_hub.package_widget_source().await.is_none());
    }
}

#[cfg(test)]
mod page_request_binding_tests {
    use super::*;

    fn latest_page() -> ExecutorPageExecutionClaims {
        ExecutorPageExecutionClaims {
            page_id: "page-1".into(),
            manifest_revision: "revision-1".into(),
            board_version: None,
            board_etag: Some("etag-a".into()),
            target_node_id: Some("entry-1".into()),
            entry_authority_revision: Some("authority-1".into()),
            wasm_authority_revision: Some(flow_like_types::dispatch::wasm_package_set_revision(
                None,
            )),
            allowed_entry_node_ids: vec!["entry-1".into(), "entry-2".into()],
        }
    }

    #[test]
    fn latest_page_selector_and_node_are_bound_by_the_executor_jwt() {
        let page = latest_page();
        validate_page_request_binding(&page, None, Some("etag-a"), "entry-1", None)
            .expect("the signed selector and entry are accepted");
        assert!(
            validate_page_request_binding(&page, None, Some("etag-b"), "entry-1", None).is_err()
        );
        assert!(
            validate_page_request_binding(&page, None, Some("etag-a"), "foreign", None).is_err()
        );
        assert!(
            validate_page_request_binding(&page, Some((1, 2, 3)), None, "entry-1", None).is_err()
        );
    }

    #[test]
    fn latest_page_accepts_the_decoded_selector_and_rejects_the_raw_wire_sentinel() {
        use flow_like_types::dispatch::ETAG_BOUND_LATEST_VERSION_SENTINEL;

        let page = latest_page();
        validate_page_request_binding(&page, None, Some("etag-a"), "entry-1", None)
            .expect("the decoded ETag-bound Latest selector is accepted");
        assert!(validate_page_request_binding(
            &page,
            Some(ETAG_BOUND_LATEST_VERSION_SENTINEL),
            Some("etag-a"),
            "entry-1",
            None,
        )
        .is_err());
    }

    #[test]
    fn latest_page_never_accepts_a_missing_signed_allow_list() {
        let mut page = latest_page();
        page.allowed_entry_node_ids.clear();
        page.target_node_id = None;
        page.entry_authority_revision = None;
        assert!(
            validate_page_request_binding(&page, None, Some("etag-a"), "entry-1", None).is_err()
        );
    }

    #[test]
    fn signed_target_cannot_be_swapped_for_another_allowed_entry() {
        let page = latest_page();
        assert!(
            validate_page_request_binding(&page, None, Some("etag-a"), "entry-2", None).is_err()
        );
    }

    #[test]
    fn signed_wasm_authority_rejects_a_substituted_package_set() {
        let page = latest_page();
        let packages = std::collections::HashMap::from([(
            "package-1".to_string(),
            flow_like_types::dispatch::WasmPackageRef {
                version: "1.0.0".into(),
                wasm_hash: "wasm-hash".into(),
                wasm_url: "https://example.invalid/package.wasm".into(),
                cwasm_url: "https://example.invalid/package.cwasm".into(),
                cwasm_checksum: "cwasm-checksum".into(),
                permissions: None,
            },
        )]);
        assert!(validate_page_request_binding(
            &page,
            None,
            Some("etag-a"),
            "entry-1",
            Some(&packages),
        )
        .is_err());
    }
}

#[cfg(test)]
mod callback_acknowledgement_tests {
    use super::*;

    #[test]
    fn terminal_progress_update_carries_the_run_summary_as_flat_keys() {
        let update = ProgressUpdateRequest {
            progress: Some(100),
            current_step: None,
            status: Some("failed".to_string()),
            output_len: None,
            error: Some("Execution failed".to_string()),
            job_id: None,
            lease_token: None,
            lease_duration_ms: None,
            summary: RunSummary {
                log_level: Some(3),
                event_version: Some("1.0.3".to_string()),
                nodes: Some(vec![("n1".to_string(), 1), ("n2".to_string(), 3)]),
                logs: Some(7),
                logs_not_kept: None,
                ..Default::default()
            },
            ..Default::default()
        };

        assert_eq!(
            serde_json::to_value(&update).unwrap(),
            serde_json::json!({
                "progress": 100,
                "status": "failed",
                "error": "Execution failed",
                "log_level": 3,
                "event_version": "1.0.3",
                "nodes": [["n1", 1], ["n2", 3]],
                "logs": 7
            })
        );

        let lease = QueueLeaseContext::new("job-1".into(), "token-1".into());
        let renewal = serde_json::to_value(lease_progress_update(&lease, 1_000)).unwrap();
        for key in [
            "log_level",
            "event_version",
            "nodes",
            "logs",
            "compute",
            "events",
            "quota_finish",
        ] {
            assert!(
                renewal.get(key).is_none(),
                "{key} leaked into a lease renewal"
            );
        }
    }

    #[test]
    fn terminal_update_carries_its_bundle_beside_the_summary() {
        let mut event = ExecutionEvent {
            id: String::new(),
            run_id: "run-1".into(),
            sequence: 0,
            event_type: EventType::Log,
            payload: serde_json::json!({"message": "Execution completed"}),
            created_at: chrono::Utc::now(),
        };
        assign_callback_identity(&mut event, 4);
        let update = ProgressUpdateRequest {
            status: Some("completed".into()),
            compute: Some(serde_json::json!({"status": "completed"})),
            events: Some(vec![api_event_input(&event)]),
            quota_finish: Some(serde_json::json!({"attempt_id": "a", "runtime_ms": 9})),
            summary: RunSummary {
                logs: Some(0),
                ..RunSummary::default()
            },
            ..Default::default()
        };
        let value = serde_json::to_value(&update).unwrap();
        assert_eq!(value["compute"]["status"], "completed");
        assert_eq!(value["events"][0]["sequence"], 4);
        assert_eq!(value["events"][0]["id"], execution_event_id("run-1", 4));
        assert_eq!(value["quota_finish"]["runtime_ms"], 9);
        assert_eq!(value["logs"], 0);
    }

    #[test]
    fn only_a_token_from_a_current_api_offers_the_terminal_bundle() {
        let mut token = serde_json::json!({
            "sub": "user-1", "run_id": "run-1", "app_id": "app-1", "board_id": "board-1",
            "callback_url": "https://api.example", "typ": "executor", "iss": "flow-like",
            "aud": "flow-like-executor", "iat": 0, "nbf": 0, "exp": 0, "jti": "jti-1"
        });
        let older: ExecutorClaims = serde_json::from_value(token.clone()).unwrap();
        assert!(!older.terminal_bundle);
        token["terminal_bundle"] = true.into();
        let current: ExecutorClaims = serde_json::from_value(token).unwrap();
        assert!(current.terminal_bundle);
    }

    #[test]
    fn an_older_api_answer_offers_no_terminal_bundle() {
        let claim: ProgressUpdateResponse = serde_json::from_value(serde_json::json!({
            "accepted": true, "status": "Running", "lease_acquired": true, "lease_expires_at": 1
        }))
        .unwrap();
        assert_eq!(claim.terminal_bundle, None);
        assert_eq!(claim.compute_recorded, None);

        let claim: ProgressUpdateResponse = serde_json::from_value(serde_json::json!({
            "accepted": true, "status": "Running", "lease_acquired": true,
            "lease_expires_at": 1, "terminal_bundle": true, "compute_recorded": true
        }))
        .unwrap();
        assert_eq!(claim.terminal_bundle, Some(true));
        assert_eq!(claim.compute_recorded, Some(true));
    }

    #[tokio::test(start_paused = true)]
    async fn the_lease_is_renewed_before_the_terminal_write_only_past_half_its_duration() {
        let lease = QueueLeaseContext::new("job-1".into(), "token-1".into());
        assert!(!lease.needs_renewal(300_000));
        tokio::time::advance(Duration::from_secs(149)).await;
        assert!(!lease.needs_renewal(300_000));
        tokio::time::advance(Duration::from_secs(1)).await;
        assert!(lease.needs_renewal(300_000));
        lease.renewed(tokio::time::Instant::now());
        assert!(!lease.needs_renewal(300_000));
    }

    #[test]
    fn rejection_update_stamps_the_stage_without_a_terminal_status() {
        let update = rejection_progress_update(
            RejectionStage::Resolution,
            RunSummary {
                log_level: Some(4),
                event_version: None,
                nodes: Some(Vec::new()),
                logs: Some(1),
                logs_not_kept: None,
                ..Default::default()
            },
        );

        assert_eq!(
            serde_json::to_value(&update).unwrap(),
            serde_json::json!({
                "current_step": "rejected:resolution",
                "log_level": 4,
                "nodes": [],
                "logs": 1
            })
        );
    }

    fn rejection_summary() -> RunSummary {
        RunSummary {
            log_level: Some(4),
            event_version: None,
            nodes: Some(Vec::new()),
            logs: Some(1),
            logs_not_kept: None,
            ..Default::default()
        }
    }

    fn queue_lease() -> QueueLeaseContext {
        QueueLeaseContext::new("job-1".into(), "token-1".into())
    }

    #[test]
    fn queued_rejection_fails_the_run_with_its_stage_through_the_lease() {
        let update = rejection_failure_update(
            &queue_lease(),
            RejectionStage::Resolution,
            &ExecutorError::BoardLoad("failed to fetch compiled artifact".into()),
            rejection_summary(),
        );

        assert_eq!(
            serde_json::to_value(&update).unwrap(),
            serde_json::json!({
                "current_step": "rejected:resolution",
                "status": "failed",
                "error": ExecutorError::BoardLoad("failed to fetch compiled artifact".into()).to_string(),
                "job_id": "job-1",
                "lease_token": "token-1",
                "log_level": 4,
                "nodes": [],
                "logs": 1
            })
        );
    }

    /// A progress endpoint that answers a lease claim with `claim` and a
    /// terminal write with `Failed`, recording every body it receives.
    async fn progress_server(
        claim: serde_json::Value,
    ) -> (
        ExecutorClaims,
        Arc<tokio::sync::Mutex<Vec<serde_json::Value>>>,
        tokio::task::JoinHandle<()>,
    ) {
        let received = Arc::new(tokio::sync::Mutex::new(Vec::new()));
        let captured = received.clone();
        let router = axum::Router::new().route(
            "/api/v1/execution/progress",
            axum::routing::post(move |axum::Json(body): axum::Json<serde_json::Value>| {
                let captured = captured.clone();
                let claim = claim.clone();
                async move {
                    let answer = if body["status"] == "running" {
                        claim
                    } else {
                        serde_json::json!({"accepted": true, "status": "Failed"})
                    };
                    captured.lock().await.push(body);
                    axum::Json(answer)
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let task = tokio::spawn(async move {
            axum::serve(listener, router).await.unwrap();
        });
        let claims = serde_json::from_value(serde_json::json!({
            "sub":"user", "run_id":"run", "app_id":"app", "board_id":"board",
            "callback_url":format!("http://{address}/"), "typ":"executor", "iss":"flow-like",
            "aud":"flow-like-executor", "iat":0, "nbf":0, "exp":0, "jti":"test"
        }))
        .unwrap();
        (claims, received, task)
    }

    async fn fail_refused_run_against(claim: serde_json::Value) -> Vec<serde_json::Value> {
        let (claims, received, server) = progress_server(claim).await;
        let mut config = ExecutorConfig::default().with_required_terminal_status_ack();
        config.callback_retries = 0;
        fail_refused_queue_run(
            &claims,
            "jwt",
            &config,
            &queue_lease(),
            RejectionStage::Resolution,
            &ExecutorError::BoardLoad("failed to fetch compiled artifact".into()),
            rejection_summary(),
        )
        .await;
        server.abort();
        let bodies = received.lock().await;
        bodies.clone()
    }

    #[tokio::test]
    async fn a_refused_queued_run_renews_its_lease_and_then_fails() {
        let bodies = fail_refused_run_against(serde_json::json!({
            "accepted": true, "status": "Running", "lease_acquired": true, "lease_expires_at": 1
        }))
        .await;

        assert_eq!(bodies.len(), 2);
        assert_eq!(bodies[0]["status"], "running");
        assert_eq!(bodies[0]["job_id"], "job-1");
        assert_eq!(bodies[0]["lease_token"], "token-1");
        assert_eq!(bodies[0]["lease_duration_ms"], 300_000);
        assert_eq!(bodies[1]["status"], "failed");
        assert_eq!(bodies[1]["current_step"], "rejected:resolution");
        assert_eq!(bodies[1]["lease_token"], "token-1");
        assert_eq!(bodies[1]["log_level"], 4);
        assert!(bodies[1].get("lease_duration_ms").is_none());
    }

    #[tokio::test]
    async fn a_refused_queued_run_is_left_to_a_live_owner_or_a_settled_state() {
        for claim in [
            serde_json::json!({
                "accepted": false, "status": "Running", "lease_acquired": false,
                "lease_expires_at": 42_000
            }),
            serde_json::json!({"accepted": false, "status": "Timeout", "lease_acquired": false}),
        ] {
            let bodies = fail_refused_run_against(claim).await;
            assert_eq!(bodies.len(), 1, "only the lease claim was sent");
            assert_eq!(bodies[0]["status"], "running");
        }
    }

    fn acknowledgement(accepted: bool, status: &str) -> ProgressUpdateResponse {
        ProgressUpdateResponse {
            accepted,
            status: status.to_string(),
            lease_acquired: Some(accepted),
            ..Default::default()
        }
    }

    #[test]
    fn start_acknowledgement_executes_only_for_an_accepted_running_state() {
        assert_eq!(
            interpret_start_acknowledgement(&acknowledgement(true, "Running")).unwrap(),
            StartAcknowledgement::Execute
        );
        assert!(interpret_start_acknowledgement(&acknowledgement(false, "Running")).is_err());
    }

    #[test]
    fn start_acknowledgement_waits_for_a_live_competing_lease() {
        let mut ack = acknowledgement(false, "Running");
        ack.lease_expires_at = Some(42_000);
        assert_eq!(
            interpret_start_acknowledgement(&ack).unwrap(),
            StartAcknowledgement::Busy { expires_at: 42_000 }
        );
    }

    #[test]
    fn start_acknowledgement_skips_a_previously_terminal_delivery() {
        assert_eq!(
            interpret_start_acknowledgement(&acknowledgement(false, "Completed")).unwrap(),
            StartAcknowledgement::AlreadyTerminal(ExecutionStatus::Completed)
        );
        assert_eq!(
            interpret_start_acknowledgement(&acknowledgement(false, "Timeout")).unwrap(),
            StartAcknowledgement::AlreadyTerminal(ExecutionStatus::Failed)
        );
    }

    #[test]
    fn terminal_acknowledgement_requires_persisted_terminal_state() {
        assert!(ensure_terminal_acknowledgement(
            &acknowledgement(true, "Completed"),
            &ExecutionStatus::Completed,
        )
        .is_ok());
        assert!(ensure_terminal_acknowledgement(
            &acknowledgement(true, "Running"),
            &ExecutionStatus::Completed,
        )
        .is_err());
        assert!(ensure_terminal_acknowledgement(
            &acknowledgement(true, "Failed"),
            &ExecutionStatus::Completed,
        )
        .is_err());
        assert!(ensure_terminal_acknowledgement(
            &acknowledgement(false, "Failed"),
            &ExecutionStatus::Completed,
        )
        .is_ok());
    }

    #[tokio::test]
    async fn callback_cleanup_joins_the_task_before_returning() {
        use std::sync::atomic::AtomicBool;

        struct Finished(Arc<AtomicBool>);
        impl Drop for Finished {
            fn drop(&mut self) {
                self.0.store(true, Ordering::SeqCst);
            }
        }

        let finished = Arc::new(AtomicBool::new(false));
        let started = Arc::new(tokio::sync::Notify::new());
        let task_finished = finished.clone();
        let task_started = started.clone();
        let mut task = CallbackTask {
            handle: Some(tokio::spawn(async move {
                let _finished = Finished(task_finished);
                task_started.notify_one();
                std::future::pending::<()>().await;
                Ok(Vec::new())
            })),
        };
        started.notified().await;
        task.abort_and_join().await;
        assert!(finished.load(Ordering::SeqCst));
        assert!(task.handle.is_none());
    }

    #[tokio::test]
    async fn dropping_execution_does_not_detach_its_callback_task() {
        let started = Arc::new(tokio::sync::Notify::new());
        let finished = Arc::new(tokio::sync::Notify::new());
        struct NotifyOnDrop(Arc<tokio::sync::Notify>);
        impl Drop for NotifyOnDrop {
            fn drop(&mut self) {
                self.0.notify_one();
            }
        }
        let task_started = started.clone();
        let task_finished = finished.clone();
        let task = CallbackTask {
            handle: Some(tokio::spawn(async move {
                let _finished = NotifyOnDrop(task_finished);
                task_started.notify_one();
                std::future::pending::<()>().await;
                Ok(Vec::new())
            })),
        };
        started.notified().await;
        drop(task);
        tokio::time::timeout(Duration::from_secs(1), finished.notified())
            .await
            .expect("callback task was aborted with its owner");
    }

    #[test]
    fn cancelled_or_expired_invocations_cannot_start_more_execution_work() {
        use flow_like_types::tokio_util::sync::CancellationToken;

        let token = CancellationToken::new();
        let future = tokio::time::Instant::now() + Duration::from_secs(60);
        let config = ExecutorConfig::default().with_execution_deadline(future, token.clone());
        assert!(check_execution_deadline(&config).is_ok());
        token.cancel();
        assert!(matches!(
            check_execution_deadline(&config),
            Err(ExecutorError::Timeout)
        ));
        let expired = ExecutorConfig::default().with_execution_deadline(
            tokio::time::Instant::now() - Duration::from_secs(1),
            CancellationToken::new(),
        );
        assert!(matches!(
            check_execution_deadline(&expired),
            Err(ExecutorError::Timeout)
        ));
    }
}
