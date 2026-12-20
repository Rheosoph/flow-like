//! Unified job dispatcher supporting multiple execution backends.
//!
//! ## Configuration
//!
//! Two environment variables control dispatch behavior:
//!
//! - **`EXECUTION_BACKEND`**: Used for `/invoke` (streaming/sync) endpoints
//! - **`ASYNC_EXECUTION_BACKEND`**: Used for `/invoke/async` endpoints
//!
//! A third variable, **`LAMBDA_TENANT_ISOLATION`**, is read only by the Lambda
//! backends and is documented under "Isolation & Security Model" below.
//!
//! Both support the same backend options, allowing different backends for
//! realtime streaming vs background batch processing. Accepted values are
//! `lambda_invoke`, `lambda_stream`, `kubernetes_job`, `sqs`, `azure_queue`,
//! `pubsub`, `sqs_event_bridge`, `kafka` and `redis`; anything else — including
//! an unset variable — selects `http`. `from_env_var` lists the aliases each
//! value accepts.
//!
//! ## Supported Backends
//!
//! - **HTTP**: Direct HTTP call to executor endpoint. Works with ALL platforms:
//!   - Kubernetes executor pool
//!   - Docker Compose runtime
//!   - AWS Lambda (via Function URLs)
//!   - Azure Functions
//!   - GCP Cloud Functions
//! - **LambdaInvoke**: AWS Lambda SDK invocation (async batch optimization, fire-and-forget)
//! - **LambdaStream**: AWS Lambda SDK streaming invocation (returns streaming response)
//! - **KubernetesJob**: Native K8s Job creation for isolated executions
//! - **Sqs**: AWS SQS queue for batch processing with Lambda consumer
//! - **AzureQueue**: Azure Queue Storage queue with managed-identity workers
//! - **PubSub**: Google Cloud Pub/Sub topic with workload-identity subscribers
//! - **SqsEventBridge**: SQS → EventBridge Pipe → ECS RunTask (payload staged to storage)
//! - **Kafka**: Apache Kafka queue for high-throughput batch processing
//! - **Redis**: Redis queue for Docker Compose / Kubernetes async dispatch
//!
//! ## Isolation & Security Model
//!
//! ### Lambda (HTTP / LambdaInvoke / LambdaStream)
//!
//! Every execution runs inside a Firecracker microVM, so a run is isolated from
//! the host and from the runs executing beside it. It is **not** isolated from
//! the runs that came before it: by default a warm execution environment is
//! reused across invocations of the same function no matter which subject
//! triggered them, and it carries process memory and a `/tmp` scratch directory
//! across that reuse.
//!
//! `LAMBDA_TENANT_ISOLATION=sub` closes that gap on the `LambdaInvoke` and
//! `LambdaStream` backends. Each invocation carries a tenant id derived from the
//! subject, and AWS binds an execution environment to one tenant for its
//! lifetime rather than reusing it for another. Three constraints come with it:
//! the executor function must have been created with
//! `TenancyConfig.TenantIsolationMode=PER_TENANT` (a create-only property, so it
//! cannot be added to a running function), the `Http` backend cannot participate
//! because Lambda Function URLs do not support tenant isolation, and warm
//! capacity stops being shared — AWS caps tenant-bound environments at 2,500 per
//! 1,000 configured concurrency and bills each environment creation.
//!
//! **Best for**: Multi-tenant workloads. Set the flag when runs from different
//! subjects must not share an execution environment.
//!
//! ### Kubernetes Warm Pool (HTTP → K8s Deployment)
//!
//! A pool of long-running executor pods handles requests:
//! - **Process-level isolation**: Each request runs in the same pod but can use
//!   separate processes or containers within the pod
//! - **Shared resources**: Pods may handle multiple requests over their lifetime
//! - **Faster response**: No cold start - pods are already running
//! - **Cost efficient**: Fewer pod creations, better resource utilization
//!
//! **Security consideration**: Requests from different users may run on the same
//! pod. Ensure the executor cleans up state between requests. Suitable when:
//! - Tenants are trusted (same organization)
//! - Execution code is sandboxed (e.g., WASM, containers within pods)
//! - Performance is prioritized over strict isolation
//!
//! **Best for**: Internal/trusted workloads, low-latency requirements.
//!
//! ### Kubernetes Isolated Job (KubernetesJob)
//!
//! Each execution creates a dedicated Kubernetes Job:
//! - **Pod-level isolation**: Fresh pod for every execution
//! - **Resource guarantees**: Dedicated CPU/memory per job
//! - **Clean environment**: No state leakage between executions
//! - **Network policies**: Can apply per-job network restrictions
//! - **Slower startup**: Pod scheduling + image pull overhead
//!
//! **Best for**: Untrusted code execution, strict compliance requirements,
//! resource-intensive workloads needing guaranteed resources.
//!
//! ### Docker Compose (HTTP)
//!
//! For local development and small deployments:
//! - **Container-level isolation**: Each executor is a separate container
//! - **Shared host resources**: Containers share the Docker host
//! - **Simpler setup**: No orchestration complexity
//!
//! **Best for**: Development, testing, small-scale deployments.
//!
//! ## Choosing a Backend
//!
//! | Requirement | Recommended Backend |
//! |-------------|---------------------|
//! | Multi-tenant SaaS | Lambda with `LAMBDA_TENANT_ISOLATION=sub` |
//! | Low latency | HTTP → Warm Pool (K8s/Lambda) |
//! | Untrusted code | KubernetesJob or Lambda |
//! | Batch processing | SQS, Pub/Sub, Kafka, or Redis (decoupled, retry built-in) |
//! | Long-running batch | SqsEventBridge (ECS with no timeout limits) |
//! | High-throughput batch | Kafka (millions/sec, partitioned) |
//! | Streaming response | HTTP or LambdaStream |
//! | Cost optimization | HTTP → Warm Pool |
//! | Compliance/audit | KubernetesJob (per-job logging) |
//!
//! ## Typical Configuration
//!
//! ```bash
//! # Streaming uses HTTP for realtime SSE response
//! EXECUTION_BACKEND=http
//!
//! # Async uses Redis queue for background processing
//! ASYNC_EXECUTION_BACKEND=redis
//! ```

use tracing::Instrument;

use crate::quota::RunRecord;
#[cfg_attr(
    not(any(
        feature = "lambda",
        feature = "sqs",
        feature = "storage-queue",
        feature = "pubsub"
    )),
    allow(
        unused_imports,
        reason = "staging paths of the queue and Lambda backends"
    )
)]
use flow_like_storage::Path as StorePath;
use flow_like_storage::files::store::FlowLikeStore;
use flow_like_types::channel::ChannelGrant;
use flow_like_types::create_id;
#[cfg(any(feature = "lambda", test))]
use flow_like_types::dispatch::lambda_tenant_id;
use flow_like_types::dispatch::{CompiledArtifactRef, ETAG_BOUND_LATEST_VERSION_SENTINEL};
#[cfg(feature = "lambda")]
use flow_like_types::dispatch::{
    DIRECT_LAMBDA_INVOKE_API_ID, LAMBDA_ASYNC_INLINE_PAYLOAD_BYTES, LAMBDA_ASYNC_MAX_PAYLOAD_BYTES,
};

use super::compiled_artifacts::{EnsuredArtifact, LocalOnlyBoard};

mod batching;
mod tiering;
mod tool_job;
pub use tool_job::ToolTarget;

use crate::channel::ChannelIssuer;
use serde::{Deserialize, Serialize};
use std::pin::Pin;
use std::sync::Arc;

/// A streaming byte chunk result
pub type StreamChunk = Result<bytes::Bytes, DispatchError>;

/// A boxed stream of byte chunks
pub type ByteStream = Pin<Box<dyn futures::Stream<Item = StreamChunk> + Send>>;

/// Execution backend type
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum ExecutionBackend {
    /// HTTP endpoint - works with ALL platforms:
    /// K8s pool, Docker Compose, Lambda Function URLs, Azure Functions, GCP Cloud Functions
    #[default]
    Http,
    /// AWS Lambda SDK invocation (async batch optimization, fire-and-forget)
    LambdaInvoke,
    /// AWS Lambda SDK streaming invocation (returns streaming response from private Lambdas)
    LambdaStream,
    /// Kubernetes Job (isolated, one job per execution)
    KubernetesJob,
    /// AWS SQS queue for batch processing (Lambda consumer with callback)
    Sqs,
    /// Azure Queue Storage queue for batch processing (managed identity only)
    AzureQueue,
    /// Google Cloud Pub/Sub topic for batch processing (metadata-server
    /// workload identity only; no service account key is ever accepted)
    PubSub,
    /// Apache Kafka for high-throughput batch processing
    Kafka,
    /// Redis queue for Docker Compose / Kubernetes async dispatch
    Redis,
    /// SQS → EventBridge Pipe → ECS RunTask for long-running executions.
    /// Stages full payload to object storage (avoids 8 KB ECS env var limit)
    /// and sends only a presigned URL reference via SQS.
    SqsEventBridge,
}

impl ExecutionBackend {
    pub fn from_env() -> Self {
        Self::from_env_var("EXECUTION_BACKEND")
    }

    pub fn async_from_env() -> Self {
        Self::from_env_var("ASYNC_EXECUTION_BACKEND")
    }

    fn from_env_var(var_name: &str) -> Self {
        match std::env::var(var_name)
            .unwrap_or_default()
            .to_lowercase()
            .as_str()
        {
            "lambda_invoke" | "lambda_sdk" => Self::LambdaInvoke,
            "lambda_stream" | "lambda_streaming" => Self::LambdaStream,
            "kubernetes_job" | "k8s_job" | "isolated" => Self::KubernetesJob,
            "sqs" | "aws_sqs" => Self::Sqs,
            "azure_queue" | "azure_storage_queue" | "queue_storage" => Self::AzureQueue,
            // `pub_sub` is the snake_case form this enum serializes to, so a
            // value round-tripped through a stored config resolves back to the
            // same backend it was written from.
            "pubsub" | "pub_sub" | "gcp_pubsub" => Self::PubSub,
            "kafka" => Self::Kafka,
            "redis" | "redis_queue" => Self::Redis,
            "sqs_event_bridge" | "sqs_ecs" | "ecs" => Self::SqsEventBridge,
            _ => Self::Http,
        }
    }

    pub fn is_lambda(&self) -> bool {
        matches!(self, Self::LambdaInvoke | Self::LambdaStream)
    }

    pub fn is_queue(&self) -> bool {
        matches!(
            self,
            Self::Sqs
                | Self::AzureQueue
                | Self::PubSub
                | Self::SqsEventBridge
                | Self::Kafka
                | Self::Redis
        )
    }
}

/// Dispatch configuration
#[derive(Clone, Debug)]
pub struct DispatchConfig {
    /// Which backend to use for sync/streaming execution (/invoke)
    pub backend: ExecutionBackend,
    /// Which backend to use for async execution (/invoke/async)
    pub async_backend: ExecutionBackend,
    /// HTTP executor URL (for Http backend)
    pub executor_url: Option<String>,
    /// AWS Lambda function name/ARN (for Lambda backends)
    pub lambda_function_name: Option<String>,
    /// Dedicated native asynchronous Lambda. When absent, LambdaInvoke keeps
    /// the legacy API Gateway envelope sent to lambda_function_name.
    pub lambda_async_function_name: Option<String>,
    /// OS/architecture for the dedicated asynchronous executor (e.g. linux-aarch64).
    /// The API build supplies the artifact version; explicit artifact keys also work.
    pub lambda_async_platform: Option<String>,
    /// AWS region for Lambda
    pub lambda_region: Option<String>,
    /// Kubernetes namespace (for KubernetesJob backend)
    pub k8s_namespace: String,
    /// SQS queue URL (for Sqs backend)
    pub sqs_queue_url: Option<String>,
    /// Storage account hosting the work queues (for AzureQueue backend)
    pub queue_account_name: Option<String>,
    /// Azure Queue Storage execution queue name
    pub queue_name: Option<String>,
    /// Google Cloud project that owns the Pub/Sub topics (for PubSub backend)
    pub pubsub_project: Option<String>,
    /// Pub/Sub execution topic, either a bare topic ID or the fully qualified
    /// `projects/<project>/topics/<topic>` resource name the deployment emits
    pub pubsub_topic: Option<String>,
    /// SQS queue URL for EventBridge Pipe → ECS dispatch
    pub sqs_event_bridge_queue_url: Option<String>,
    /// Kafka bootstrap servers (comma-separated)
    pub kafka_brokers: Option<String>,
    /// Kafka topic name
    pub kafka_topic: Option<String>,
    /// Redis URL (for Redis queue backend)
    pub redis_url: Option<String>,
    /// Redis queue name
    pub redis_queue_name: String,
}

impl Default for DispatchConfig {
    fn default() -> Self {
        Self::from_env()
    }
}

impl DispatchConfig {
    pub fn from_env() -> Self {
        Self {
            backend: ExecutionBackend::from_env(),
            async_backend: ExecutionBackend::async_from_env(),
            executor_url: std::env::var("EXECUTOR_URL").ok(),
            lambda_function_name: std::env::var("LAMBDA_EXECUTOR_FUNCTION").ok(),
            lambda_async_function_name: std::env::var("LAMBDA_ASYNC_EXECUTOR_FUNCTION")
                .ok()
                .map(|value| value.trim().to_owned())
                .filter(|value| !value.is_empty()),
            lambda_async_platform: std::env::var("LAMBDA_ASYNC_EXECUTOR_PLATFORM")
                .ok()
                .map(|value| value.trim().to_owned())
                .filter(|value| !value.is_empty()),
            lambda_region: std::env::var("AWS_REGION")
                .or_else(|_| std::env::var("AWS_DEFAULT_REGION"))
                .ok(),
            k8s_namespace: std::env::var("K8S_NAMESPACE").unwrap_or_else(|_| "default".into()),
            sqs_queue_url: std::env::var("SQS_EXECUTION_QUEUE_URL").ok(),
            queue_account_name: std::env::var("AZURE_QUEUE_STORAGE_ACCOUNT_NAME").ok(),
            queue_name: std::env::var("AZURE_QUEUE_EXECUTION").ok(),
            // `GCP_PUBSUB_PROJECT` takes precedence so a deployment can keep its
            // messaging plane in a project separate from the one the workload
            // itself runs in; the standard deployment sets both to the same
            // value. Whichever wins is checked against the topic resource name
            // before publishing, so a half-migrated pair cannot silently send
            // jobs into the wrong project's topic.
            pubsub_project: std::env::var("GCP_PUBSUB_PROJECT")
                .or_else(|_| std::env::var("GCP_PROJECT_ID"))
                .ok(),
            pubsub_topic: std::env::var("PUBSUB_EXECUTION_TOPIC").ok(),
            sqs_event_bridge_queue_url: std::env::var("SQS_EVENT_BRIDGE_EXECUTION_QUEUE_URL").ok(),
            kafka_brokers: std::env::var("KAFKA_BROKERS").ok(),
            kafka_topic: std::env::var("KAFKA_EXECUTION_TOPIC").ok(),
            redis_url: std::env::var("REDIS_URL").ok(),
            redis_queue_name: std::env::var("REDIS_EXECUTION_QUEUE")
                .unwrap_or_else(|_| "exec:jobs:v3".into()),
        }
    }
}

/// Who set the run going. The dispatcher reads this to decide whether the run's channel is worth
/// cloud credentials: an interactive trigger has a client on the other end that can answer a
/// node's request, an unattended one does not, and minting for it would buy nothing while costing
/// every dispatch a round-trip (two `sts:AssumeRole` on AWS). Unattended runs still get a channel
/// — the HTTP grant, which is free to mint — so a node that asks still gets a real ticket and a
/// bounded wait rather than an error.
///
/// Defaults to [`DispatchTrigger::User`]: a new entry point that forgets to classify itself
/// should cost too much, not silently lose replies.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DispatchTrigger {
    /// A person is waiting on the run: a page, a quick event, a board run from the editor.
    #[default]
    User,
    /// Machine-originated with no client attached: a schedule, a webhook, a bot service, an
    /// inbound REST/MCP call, a setup workflow.
    System,
}

impl DispatchTrigger {
    /// Whether a client exists that could answer a request this run opens.
    fn is_attended(self) -> bool {
        matches!(self, Self::User)
    }
}

/// Request to dispatch an execution
/// The API is responsible for resolving events to board_id + board_version before dispatch.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DispatchRequest {
    pub run_id: String,
    pub app_id: String,
    pub board_id: String,
    /// Board version as tuple (major, minor, patch) - resolved by API
    pub board_version: Option<(u32, u32, u32)>,
    /// Exact source object ETag when `board_version` is Latest (`None`).
    pub board_etag: Option<String>,
    /// Node ID to start execution from
    pub node_id: String,
    /// Event data (serialized Event struct) if executing via event trigger
    pub event_json: Option<String>,
    pub payload: Option<serde_json::Value>,
    pub user_id: String,
    pub credentials_json: String,
    pub jwt: String,
    pub callback_url: String,
    /// OAuth tokens keyed by provider name
    pub oauth_tokens: Option<std::collections::HashMap<String, serde_json::Value>>,
    /// Whether to stream node state updates
    #[serde(default)]
    pub stream_state: bool,
    /// Execution mode reported inside the flow runtime.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution_mode: Option<flow_like::flow::execution::ExecutionMode>,
    /// Runtime-configured variables to override board variables
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime_variables:
        Option<std::collections::HashMap<String, flow_like::flow::variable::Variable>>,
    /// User execution context for permission checks during execution
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_context: Option<flow_like::flow::execution::UserExecutionContext>,
    /// User profile data for execution context (bits, settings, etc.)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<serde_json::Value>,
    /// User whose private Bits in `profile` the run may call through the API:
    /// the person the run acts as. A subject an app connection passed through
    /// owns them only when it names the person who started the chain.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_bit_owner: Option<String>,
    /// Pre-resolved WASM packages with presigned download URLs for executor
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wasm_packages:
        Option<std::collections::HashMap<String, flow_like_types::dispatch::WasmPackageRef>>,
    /// Channel credentials for this run. Left `None` by callers; the dispatcher mints the grant
    /// on every entry point (see [`Dispatcher::mint_channel`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel: Option<ChannelGrant>,
    /// Who triggered the run. Decides how much the run's channel is worth minting.
    #[serde(default)]
    pub trigger: DispatchTrigger,
    /// Shadow/replay isolation: the run must not write app storage. Must match
    /// the `shadow` claim signed into the executor JWT — the executor rejects
    /// the request otherwise.
    #[serde(default)]
    pub shadow: bool,
    /// The compiled board the executor will fetch. Left `None` by callers; the
    /// dispatcher fills it after assuring and presigning the artifact.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifact: Option<CompiledArtifactRef>,
}

/// Response from dispatch
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DispatchResponse {
    pub job_id: String,
    pub status: String,
    pub backend: String,
}

/// Dispatch errors
#[derive(Debug, thiserror::Error)]
pub enum DispatchError {
    #[error("{0}")]
    Quota(crate::error::ApiError),
    #[error("Configuration error: {0}")]
    Configuration(String),
    #[error("Network error: {0}")]
    Network(String),
    #[error("Tool executor returned HTTP {status}: {message}")]
    ToolHttp { status: u16, message: String },
    #[error("The tool executor did not finish before its deadline")]
    ToolTimeout,
    #[error("Lambda error: {0}")]
    Lambda(String),
    /// The invoke API or the executor answered 4xx before streaming (throttled,
    /// too large, invalid or unauthorized request, function missing or pending),
    /// so the run never started and its admission can be released.
    #[error("Rejected before the run started: {0}")]
    Rejected(String),
    /// The execution manager had no free capacity within its admission wait
    /// and did not start the run.
    #[error("No execution capacity: {0}")]
    Busy(String),
    /// The execution platform reported that the worker died (memory or time
    /// limit, crash). No `completed` event will follow, so the run is over.
    #[error("Executor failed: {0}")]
    ExecutorFailed(String),
    #[error("Kubernetes error: {0}")]
    Kubernetes(String),
    #[error("SQS error: {0}")]
    Sqs(String),
    #[error("Azure Queue Storage error: {0}")]
    AzureQueue(String),
    #[error("Pub/Sub error: {0}")]
    PubSub(String),
    #[error("Kafka error: {0}")]
    Kafka(String),
    #[error("Redis error: {0}")]
    Redis(String),
    #[error("Serialization error: {0}")]
    Serialization(String),
    #[error("Compiled artifact error: {0}")]
    Artifact(String),
    #[error("{0}")]
    LocalOnly(String),
}

/// Error code of a run the server refuses because the flow runs only on the user's own device.
pub const LOCAL_EXECUTION_REQUIRED: &str = "LOCAL_EXECUTION_REQUIRED";
pub const EXECUTION_CAPACITY_EXHAUSTED: &str = "EXECUTION_CAPACITY_EXHAUSTED";

fn event_name_of(request: &DispatchRequest) -> Option<String> {
    let event: serde_json::Value = serde_json::from_str(request.event_json.as_deref()?).ok()?;
    event
        .get("name")?
        .as_str()
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
}

impl From<DispatchError> for crate::error::ApiError {
    fn from(error: DispatchError) -> Self {
        match error {
            DispatchError::Quota(error) => error,
            DispatchError::LocalOnly(message) => {
                tracing::warn!("Local-only flow refused at dispatch: {message}");
                Self::coded(
                    axum::http::StatusCode::UNPROCESSABLE_ENTITY,
                    LOCAL_EXECUTION_REQUIRED,
                    message,
                )
            }
            DispatchError::Busy(message) => {
                tracing::warn!("Execution capacity exhausted at dispatch: {message}");
                Self::coded(
                    axum::http::StatusCode::SERVICE_UNAVAILABLE,
                    EXECUTION_CAPACITY_EXHAUSTED,
                    "All execution capacity is in use. The run did not start; try again in a few seconds.",
                )
            }
            error => Self::internal(error.to_string()),
        }
    }
}

/// A failed dispatch, and whether the run's admission (with any run record
/// passed along) had committed before it failed.
#[derive(Debug)]
pub struct RunDispatchError {
    pub error: DispatchError,
    pub admitted: bool,
}

impl RunDispatchError {
    fn before_admission(error: DispatchError) -> Self {
        Self {
            error,
            admitted: false,
        }
    }

    fn after_admission(error: DispatchError) -> Self {
        Self {
            error,
            admitted: true,
        }
    }
}

#[cfg(feature = "lambda")]
struct LambdaPlan {
    function_name: String,
    tenant_id: Option<String>,
    payload: Vec<u8>,
    tier: Option<String>,
}

/// What minting a run's channel needs, taken before the request is borrowed
/// for its admission. Absent when the caller supplied its own grant.
struct ChannelRequest {
    run_id: String,
    user_id: String,
    app_id: String,
    attended: bool,
    ttl: i64,
}

impl ChannelRequest {
    fn pending(request: &DispatchRequest) -> Option<Self> {
        request.channel.is_none().then(|| Self {
            run_id: request.run_id.clone(),
            user_id: request.user_id.clone(),
            app_id: request.app_id.clone(),
            attended: request.trigger.is_attended(),
            ttl: channel_ttl_from_jwt(&request.jwt),
        })
    }
}

/// Signs the receipt URL for the admitted operation's remaining lifetime and
/// binds the allowance into the executor token.
async fn bind_runtime_allowance(
    state: &crate::state::AppState,
    request: &mut DispatchRequest,
    admission: &crate::quota::CloudAdmission,
) -> Result<(), DispatchError> {
    let receipt_url = match state.meta_bucket.as_ref() {
        FlowLikeStore::AWS(_) | FlowLikeStore::Azure(_) | FlowLikeStore::Google(_) => {
            let ttl = crate::quota::receipt_ttl(
                admission.created_at,
                chrono::Utc::now().timestamp_millis(),
            )
            .map_err(DispatchError::Quota)?;
            let url = state
                .meta_bucket
                .sign("PUT", &crate::quota::receipt_path(&request.run_id), ttl)
                .await
                .map_err(|e| {
                    DispatchError::Configuration(format!(
                        "Cannot prepare durable runtime accounting: {e}"
                    ))
                })?;
            Some(url.to_string())
        }
        _ => None,
    };
    request.jwt = super::jwt::bind_runtime_limit(&request.jwt, admission.runtime_ms, receipt_url)
        .map_err(|error| DispatchError::Configuration(error.to_string()))?;
    Ok(())
}

/// Signs the owner of the run's private Bits into the executor token, only
/// when the dispatched profile carries a Bit the API relays for that owner.
fn bind_relayed_bits_owner(request: &mut DispatchRequest) -> Result<(), DispatchError> {
    let Some(owner) = request.custom_bit_owner.as_deref() else {
        return Ok(());
    };
    if !request.profile.as_ref().is_some_and(carries_relayable_bit) {
        return Ok(());
    }
    request.jwt = super::jwt::bind_custom_bits_owner(&request.jwt, owner).map_err(|error| {
        DispatchError::Configuration(format!("cannot bind the private model owner: {error}"))
    })?;
    Ok(())
}

fn carries_relayable_bit(profile: &serde_json::Value) -> bool {
    profile
        .get("custom_bits")
        .and_then(serde_json::Value::as_array)
        .is_some_and(|bits| {
            bits.iter().any(|bit| {
                bit.pointer("/parameters/provider/provider_name")
                    .and_then(serde_json::Value::as_str)
                    .is_some_and(crate::routes::user::bits::relayable_provider)
            })
        })
}

fn validate_runtime_variable_transport(
    backend: &ExecutionBackend,
    request: &DispatchRequest,
) -> Result<(), DispatchError> {
    if request
        .runtime_variables
        .as_ref()
        .is_none_or(|variables| variables.is_empty())
    {
        return Ok(());
    }

    // Runtime inputs may only travel directly to the executor. Lambda Event
    // invocation also queues its body, and isolated Jobs use persisted specs.
    match backend {
        ExecutionBackend::Http | ExecutionBackend::LambdaStream => Ok(()),
        ExecutionBackend::LambdaInvoke
        | ExecutionBackend::KubernetesJob
        | ExecutionBackend::Sqs
        | ExecutionBackend::AzureQueue
        | ExecutionBackend::PubSub
        | ExecutionBackend::SqsEventBridge
        | ExecutionBackend::Kafka
        | ExecutionBackend::Redis => Err(DispatchError::Configuration(format!(
            "Runtime-configured variables require direct HTTP or Lambda streaming execution; queued or staged dispatch ({backend:?}) cannot receive their values"
        ))),
    }
}

/// Callback that guarantees the compiled artifact for (app, board,
/// version|etag, WASM package set) exists before a run is handed to the
/// executor, and reports which object it is so the dispatcher can presign it.
/// Installed once at router construction; see `execution::compiled_artifacts`.
pub type ArtifactEnsurer = Arc<
    dyn Fn(
            String,
            String,
            Option<(u32, u32, u32)>,
            Option<String>,
            Option<std::collections::HashMap<String, flow_like_types::dispatch::WasmPackageRef>>,
        ) -> futures::future::BoxFuture<'static, flow_like_types::Result<EnsuredArtifact>>
        + Send
        + Sync,
>;

/// How long the presigned artifact URL stays valid: long enough to outlive the
/// queue a payload may sit in, exactly like the claim-check URL for the payload
/// itself. LambdaInvoke also queues work, so it gets the same delivery window
/// as SQS. Synchronous transports get an hour.
fn artifact_url_ttl(backend: &ExecutionBackend) -> std::time::Duration {
    match backend {
        #[cfg(feature = "storage-queue")]
        ExecutionBackend::AzureQueue => crate::storage_queue::CLAIM_CHECK_URL_TTL,
        #[cfg(feature = "pubsub")]
        ExecutionBackend::PubSub => pubsub::CLAIM_CHECK_URL_TTL,
        ExecutionBackend::Sqs
        | ExecutionBackend::SqsEventBridge
        | ExecutionBackend::LambdaInvoke => std::time::Duration::from_secs(86_400),
        _ => std::time::Duration::from_secs(3_600),
    }
}

pub type WasmPackageResolver = Arc<
    dyn Fn(
            String,
            String,
        ) -> futures::future::BoxFuture<
            'static,
            Option<std::collections::HashMap<String, flow_like_types::dispatch::WasmPackageRef>>,
        > + Send
        + Sync,
>;

/// A run whose channel, artifact and admission are settled but whose executor is
/// not invoked yet. It owns everything the invocation needs.
pub struct PreparedStreamingRun {
    dispatcher: Arc<Dispatcher>,
    request: DispatchRequest,
}

impl PreparedStreamingRun {
    /// Invokes the executor and waits for its stream prelude. A failure releases
    /// the admission exactly as [`Dispatcher::dispatch_streaming_with_run`] does.
    pub async fn invoke(self) -> Result<(DispatchResponse, ByteStream), RunDispatchError> {
        let Self {
            dispatcher,
            request,
        } = self;
        let backend = dispatcher.config.backend.clone();
        let result = match backend {
            #[cfg(feature = "lambda")]
            ExecutionBackend::LambdaStream => {
                dispatcher
                    .dispatch_lambda_stream(&create_id(), &request)
                    .await
            }
            _ => Err(DispatchError::Configuration(format!(
                "Streaming dispatch not supported for {backend:?} backend. Use LambdaStream backend."
            ))),
        };
        if let Err(error) = &result {
            dispatcher.release_undelivered(&request.run_id, error).await;
        }
        result.map_err(RunDispatchError::after_admission)
    }
}

/// The execution manager's explicit refusal: no capacity, and the run never started.
fn not_admitted(response: &reqwest::Response) -> bool {
    matches!(response.status().as_u16(), 429 | 503)
        && response
            .headers()
            .get("x-execution-admitted")
            .is_some_and(|value| value == "false")
}

/// A manager that is shutting down refuses connections, or answers a
/// non-admitted 503, until the Service stops routing to it: a few seconds.
const UNDELIVERED_RETRY_DELAYS: [std::time::Duration; 4] = [
    std::time::Duration::from_millis(250),
    std::time::Duration::from_millis(500),
    std::time::Duration::from_secs(1),
    std::time::Duration::from_secs(2),
];

/// No executor received the run, so sending it again cannot start it twice.
fn undelivered(result: &Result<reqwest::Response, reqwest::Error>) -> bool {
    match result {
        Ok(response) => {
            response.status() == reqwest::StatusCode::SERVICE_UNAVAILABLE && not_admitted(response)
        }
        Err(error) => error.is_connect(),
    }
}

fn executor_http_client() -> reqwest::Client {
    reqwest::Client::builder()
        .connect_timeout(std::time::Duration::from_secs(10))
        .build()
        .unwrap_or_else(|error| {
            tracing::warn!(%error, "Failed to build the dispatch HTTP client with a connect timeout");
            reqwest::Client::new()
        })
}

/// Unified job dispatcher
#[derive(Clone)]
pub struct Dispatcher {
    config: Arc<DispatchConfig>,
    /// Reuse executor connections across invocations and dispatcher clones.
    http_client: reqwest::Client,
    /// Meta store for temporary staged payloads (`system/dispatch/*`, `tmp/sqs/*`, `tmp/execution/*`).
    staging_bucket: Option<Arc<FlowLikeStore>>,
    /// Meta store holding compiled `.flcb` artifacts written by `compiled_artifacts`.
    artifact_bucket: Option<Arc<FlowLikeStore>>,
    artifact_ensurer: std::sync::OnceLock<ArtifactEnsurer>,
    async_wasm_package_resolver: std::sync::OnceLock<WasmPackageResolver>,
    channels: Option<Arc<ChannelIssuer>>,
    quota_state: std::sync::OnceLock<std::sync::Weak<crate::state::State>>,
    /// Launch target per execution tier (`EXECUTION_TIER_TARGETS`); empty keeps every run on one target.
    tier_targets: super::tier::TierTargets,
    /// Tier a retry must use, by run id, set just before its dispatch.
    tier_overrides: moka::sync::Cache<String, String>,
    #[cfg(feature = "lambda")]
    lambda_client: Option<aws_sdk_lambda::Client>,
    #[cfg(feature = "sqs")]
    sqs_client: Option<aws_sdk_sqs::Client>,
    #[cfg(feature = "redis")]
    redis_client: Option<redis::Client>,
    #[cfg(feature = "redis")]
    redis_connection: Arc<tokio::sync::OnceCell<redis::aio::ConnectionManager>>,
}

impl Dispatcher {
    pub async fn new(
        config: DispatchConfig,
        staging_bucket: Option<Arc<FlowLikeStore>>,
        artifact_bucket: Option<Arc<FlowLikeStore>>,
    ) -> Self {
        // Determine if any AWS SDK clients are needed
        #[allow(unused_variables)]
        let needs_aws = {
            #[cfg_attr(
                not(any(feature = "lambda", feature = "sqs")),
                allow(unused_mut, reason = "set by the Lambda and SQS backends")
            )]
            let mut needed = false;
            #[cfg(feature = "lambda")]
            {
                needed = needed || config.backend.is_lambda() || config.async_backend.is_lambda();
            }
            #[cfg(feature = "sqs")]
            {
                needed = needed
                    || config.backend == ExecutionBackend::Sqs
                    || config.async_backend == ExecutionBackend::Sqs
                    || config.backend == ExecutionBackend::SqsEventBridge
                    || config.async_backend == ExecutionBackend::SqsEventBridge;
            }
            needed
        };

        // Load AWS config once if any AWS client is needed
        #[cfg(any(feature = "lambda", feature = "sqs"))]
        let aws_config = if needs_aws {
            Some(aws_config::load_defaults(aws_config::BehaviorVersion::latest()).await)
        } else {
            None
        };

        #[cfg(feature = "lambda")]
        let lambda_client = if config.backend.is_lambda() || config.async_backend.is_lambda() {
            aws_config
                .as_ref()
                .map(|cfg| aws_sdk_lambda::Client::new(cfg))
        } else {
            None
        };

        #[cfg(feature = "sqs")]
        let sqs_client = if config.backend == ExecutionBackend::Sqs
            || config.async_backend == ExecutionBackend::Sqs
            || config.backend == ExecutionBackend::SqsEventBridge
            || config.async_backend == ExecutionBackend::SqsEventBridge
        {
            aws_config.as_ref().map(|cfg| aws_sdk_sqs::Client::new(cfg))
        } else {
            None
        };

        #[cfg(feature = "redis")]
        let redis_client = if config.backend == ExecutionBackend::Redis
            || config.async_backend == ExecutionBackend::Redis
        {
            config
                .redis_url
                .as_ref()
                .and_then(|url| redis::Client::open(url.as_str()).ok())
        } else {
            None
        };

        Self {
            config: Arc::new(config),
            http_client: executor_http_client(),
            staging_bucket,
            artifact_bucket,
            artifact_ensurer: std::sync::OnceLock::new(),
            async_wasm_package_resolver: std::sync::OnceLock::new(),
            channels: None,
            quota_state: std::sync::OnceLock::new(),
            tier_targets: super::tier::TierTargets::from_env(),
            tier_overrides: moka::sync::Cache::builder()
                .max_capacity(1_000)
                .time_to_live(std::time::Duration::from_secs(300))
                .build(),
            #[cfg(feature = "lambda")]
            lambda_client,
            #[cfg(feature = "sqs")]
            sqs_client,
            #[cfg(feature = "redis")]
            redis_client,
            #[cfg(feature = "redis")]
            redis_connection: Arc::new(tokio::sync::OnceCell::new()),
        }
    }

    pub fn from_config(config: DispatchConfig) -> Self {
        Self {
            config: Arc::new(config),
            http_client: executor_http_client(),
            staging_bucket: None,
            artifact_bucket: None,
            artifact_ensurer: std::sync::OnceLock::new(),
            async_wasm_package_resolver: std::sync::OnceLock::new(),
            channels: None,
            quota_state: std::sync::OnceLock::new(),
            tier_targets: super::tier::TierTargets::from_env(),
            tier_overrides: moka::sync::Cache::builder()
                .max_capacity(1_000)
                .time_to_live(std::time::Duration::from_secs(300))
                .build(),
            #[cfg(feature = "lambda")]
            lambda_client: None,
            #[cfg(feature = "sqs")]
            sqs_client: None,
            #[cfg(feature = "redis")]
            redis_client: None,
            #[cfg(feature = "redis")]
            redis_connection: Arc::new(tokio::sync::OnceCell::new()),
        }
    }

    /// Get the configured sync/streaming backend type
    pub fn backend(&self) -> ExecutionBackend {
        self.config.backend.clone()
    }

    pub fn set_quota_state(&self, state: &crate::state::AppState) {
        let _ = self.quota_state.set(Arc::downgrade(state));
    }

    /// Reserves the run (with `run` in the same transaction) and binds its
    /// runtime allowance into the executor token.
    async fn admit_runtime(
        &self,
        request: &mut DispatchRequest,
        mode: &str,
        run: Option<RunRecord>,
    ) -> Result<(), RunDispatchError> {
        let Some(state) = self.quota_state.get().and_then(std::sync::Weak::upgrade) else {
            return match run {
                Some(_) => Err(RunDispatchError::before_admission(
                    DispatchError::Configuration(
                        "recording a run with its admission requires the API state".into(),
                    ),
                )),
                None => Ok(()),
            };
        };
        let admission = crate::quota::reserve_cloud(&state, request, mode, run)
            .await
            .map_err(|error| RunDispatchError::before_admission(DispatchError::Quota(error)))?;
        if let Err(error) = bind_runtime_allowance(&state, request, &admission).await {
            if let Err(release) = crate::quota::release_failed_dispatch(
                &state,
                &request.run_id,
                "Cannot bind runtime allowance",
            )
            .await
            {
                tracing::warn!(run_id = %request.run_id, %release, "Unstarted reservation requires scheduled recovery");
            }
            return Err(RunDispatchError::after_admission(error));
        }
        Ok(())
    }

    /// Releases the run's admission when `error` proves no worker received it.
    async fn release_undelivered(&self, run_id: &str, error: &DispatchError) {
        let reason = match error {
            DispatchError::Configuration(_)
            | DispatchError::Serialization(_)
            | DispatchError::Artifact(_) => "Dispatch configuration rejected work before delivery",
            DispatchError::Rejected(_) | DispatchError::Busy(_) => {
                "The execution platform refused the run before it started"
            }
            _ => return,
        };
        if let Some(state) = self.quota_state.get().and_then(std::sync::Weak::upgrade)
            && let Err(error) = crate::quota::release_failed_dispatch(&state, run_id, reason).await
        {
            tracing::warn!(%run_id,%error,"Unstarted reservation requires scheduled recovery");
        }
    }

    /// Install the pre-dispatch artifact ensurer. Set once at router
    /// construction; later calls are ignored.
    pub fn set_artifact_ensurer(&self, ensurer: ArtifactEnsurer) {
        let _ = self.artifact_ensurer.set(ensurer);
    }

    pub fn set_async_wasm_package_resolver(&self, resolver: WasmPackageResolver) {
        let _ = self.async_wasm_package_resolver.set(resolver);
    }

    /// Presign the assured artifact for the executor. SigV4 signing is local
    /// computation, so this adds no round trip after `ensure_artifact`.
    async fn sign_artifact(
        &self,
        ensured: &EnsuredArtifact,
        backend: &ExecutionBackend,
    ) -> Result<CompiledArtifactRef, DispatchError> {
        let runtime_state = self.quota_state.get().and_then(std::sync::Weak::upgrade);
        let artifacts = runtime_state
            .as_ref()
            .map(|state| &state.meta_bucket)
            .or(self.artifact_bucket.as_ref())
            .ok_or_else(|| {
                DispatchError::Configuration(
                    "an artifact store is required to sign compiled artifacts for the executor"
                        .into(),
                )
            })?;
        let url = artifacts
            .sign("GET", &ensured.path, artifact_url_ttl(backend))
            .await
            .map_err(|e| {
                DispatchError::Artifact(format!(
                    "failed to sign compiled artifact {}: {e}",
                    ensured.path
                ))
            })?;
        Ok(CompiledArtifactRef {
            url: url.to_string(),
            path: ensured.path.to_string(),
            source_etag: ensured.source_etag.clone(),
            registry_fingerprint: blake3::Hash::from_bytes(ensured.registry_fingerprint)
                .to_hex()
                .to_string(),
        })
    }

    /// The issuer that mints every dispatched run's channel grant.
    pub fn with_channel_issuer(mut self, issuer: Arc<ChannelIssuer>) -> Self {
        self.channels = Some(issuer);
        self
    }

    /// Mint the run's channel grant when the caller did not supply one — the single funnel every
    /// dispatch entry point passes through. Every run gets a channel, so which nodes a board runs
    /// is never a dispatch-time guess; what the trigger decides is only whether that channel is
    /// worth cloud credentials. An attended run gets the deployment's transport (the executor
    /// builds it into a lazy channel, so one that never asks its client anything never connects);
    /// an unattended one gets the HTTP grant, which mints locally and costs the API nothing. A
    /// failed cloud grant degrades to HTTP rather than blocking the dispatch.
    async fn mint_channel(&self, pending: Option<ChannelRequest>) -> Option<ChannelGrant> {
        let pending = pending?;
        let issuer = self.channels.as_ref()?;
        let app_id = Some(pending.app_id.as_str());
        let grant = if pending.attended {
            match issuer
                .grant(&pending.run_id, &pending.user_id, app_id, pending.ttl)
                .instrument(tracing::info_span!(
                    target: "flow_like::observability",
                    "dispatch.channel_grant",
                    transport = issuer.transport()
                ))
                .await
            {
                Ok(grant) => Ok(grant),
                Err(error) => {
                    tracing::error!(
                        run_id = %pending.run_id,
                        transport = issuer.transport(),
                        %error,
                        "cloud channel grant failed; falling back to the http transport"
                    );
                    issuer.http_grant(&pending.run_id, &pending.user_id, app_id, pending.ttl)
                }
            }
        } else {
            issuer.http_grant(&pending.run_id, &pending.user_id, app_id, pending.ttl)
        };
        grant
            .inspect_err(|error| {
                tracing::error!(
                    run_id = %pending.run_id,
                    %error,
                    "channel grant failed; the run cannot receive client replies"
                )
            })
            .ok()
    }

    #[cfg(test)]
    async fn attach_channel(&self, request: &mut DispatchRequest) {
        if let Some(grant) = self.mint_channel(ChannelRequest::pending(request)).await {
            request.channel = Some(grant);
        }
    }

    /// Mints the channel while the artifact is assured and the run admitted:
    /// neither side depends on the other, and each costs round trips.
    async fn prepare(
        &self,
        request: &mut DispatchRequest,
        backend: &ExecutionBackend,
        mode: &str,
        run: Option<RunRecord>,
    ) -> Result<(), RunDispatchError> {
        bind_relayed_bits_owner(request).map_err(RunDispatchError::before_admission)?;
        let pending = ChannelRequest::pending(request);
        let (channel, admitted) = futures::join!(
            self.mint_channel(pending),
            self.assure_and_admit(request, backend, mode, run)
        );
        if let Some(grant) = channel {
            request.channel = Some(grant);
        }
        admitted
    }

    async fn assure_and_admit(
        &self,
        request: &mut DispatchRequest,
        backend: &ExecutionBackend,
        mode: &str,
        run: Option<RunRecord>,
    ) -> Result<(), RunDispatchError> {
        let ensured = self
            .ensure_artifact(request)
            .instrument(tracing::info_span!(
                target: "flow_like::observability",
                "dispatch.ensure_artifact"
            ))
            .await
            .map_err(RunDispatchError::before_admission)?;
        request.artifact = Some(
            self.sign_artifact(&ensured, backend)
                .await
                .map_err(RunDispatchError::before_admission)?,
        );
        self.admit_runtime(request, mode, run).await
    }

    /// Guarantee the compiled artifact exists before handing the run to the
    /// executor, and say which object it is. Every run fails closed here: the
    /// executor has no board source other than this artifact.
    async fn ensure_artifact(
        &self,
        request: &DispatchRequest,
    ) -> Result<EnsuredArtifact, DispatchError> {
        if request.board_version == Some(ETAG_BOUND_LATEST_VERSION_SENTINEL) {
            return Err(DispatchError::Artifact(
                "the requested board version is reserved for ETag-bound Latest dispatch"
                    .to_string(),
            ));
        }
        if request.board_etag.is_some() && request.board_version.is_some() {
            return Err(DispatchError::Artifact(
                "an ETag-bound Latest run cannot also select a board version".to_string(),
            ));
        }
        if request
            .board_etag
            .as_deref()
            .is_some_and(|etag| etag.trim().is_empty())
        {
            return Err(DispatchError::Artifact(
                "an ETag-bound Latest run requires a non-empty ETag".to_string(),
            ));
        }
        let Some(ensurer) = self.artifact_ensurer.get() else {
            return Err(DispatchError::Artifact(
                "the dispatcher has no compiled-artifact assurer; no run can be dispatched"
                    .to_string(),
            ));
        };
        ensurer(
            request.app_id.clone(),
            request.board_id.clone(),
            request.board_version,
            request.board_etag.clone(),
            request.wasm_packages.clone(),
        )
        .await
        .map_err(|error| match error.downcast::<LocalOnlyBoard>() {
            Ok(local_only) => {
                DispatchError::LocalOnly(local_only.message(event_name_of(request).as_deref()))
            }
            Err(error) => DispatchError::Artifact(error.to_string()),
        })
    }

    /// Dispatch an execution request to the configured sync/streaming backend (EXECUTION_BACKEND)
    pub async fn dispatch(
        &self,
        request: DispatchRequest,
    ) -> Result<DispatchResponse, DispatchError> {
        self.dispatch_to_backend(self.config.backend.clone(), request)
            .await
    }

    /// Dispatch an execution request to the configured async backend (ASYNC_EXECUTION_BACKEND)
    pub async fn dispatch_async(
        &self,
        request: DispatchRequest,
    ) -> Result<DispatchResponse, DispatchError> {
        self.dispatch_to_backend(self.config.async_backend.clone(), request)
            .await
    }

    /// Dispatch an execution request to a specific backend (override default)
    pub async fn dispatch_with_backend(
        &self,
        backend: ExecutionBackend,
        request: DispatchRequest,
    ) -> Result<DispatchResponse, DispatchError> {
        self.dispatch_to_backend(backend, request).await
    }

    /// Whether `dispatch_async` will resolve platform-specific WASM packages itself,
    /// allowing callers to skip a duplicate upfront resolution.
    pub fn will_resolve_async_wasm_packages(&self) -> bool {
        self.config.async_backend == ExecutionBackend::LambdaInvoke
            && self.config.lambda_async_function_name.is_some()
            && self.config.lambda_async_platform.is_some()
    }

    async fn dispatch_to_backend(
        &self,
        backend: ExecutionBackend,
        mut request: DispatchRequest,
    ) -> Result<DispatchResponse, DispatchError> {
        self.admit(&backend, &mut request).await?;
        let job_id = create_id();

        let result = match backend {
            ExecutionBackend::Http => self.dispatch_http(&job_id, &request).await,
            ExecutionBackend::LambdaInvoke => self.dispatch_lambda_invoke(&job_id, &request).await,
            ExecutionBackend::LambdaStream => Err(DispatchError::Configuration(
                "LambdaStream requires dispatch_streaming() method".into(),
            )),
            ExecutionBackend::KubernetesJob => self.dispatch_k8s_job(&job_id, &request).await,
            ExecutionBackend::Sqs => self.dispatch_sqs(&job_id, &request).await,
            ExecutionBackend::AzureQueue => self.dispatch_azure_queue(&job_id, &request).await,
            ExecutionBackend::PubSub => self.dispatch_pubsub(&job_id, &request).await,
            ExecutionBackend::SqsEventBridge => {
                self.dispatch_sqs_event_bridge(&job_id, &request).await
            }
            ExecutionBackend::Kafka => self.dispatch_kafka(&job_id, &request).await,
            ExecutionBackend::Redis => self.dispatch_redis(&job_id, &request).await,
        };
        if let Err(error) = &result {
            self.release_undelivered(&request.run_id, error).await;
        }
        result
    }

    /// Dispatch an execution request and return a streaming response
    /// Only supported for LambdaStream backend
    pub async fn dispatch_streaming(
        &self,
        request: DispatchRequest,
    ) -> Result<(DispatchResponse, ByteStream), DispatchError> {
        self.dispatch_streaming_with_run(request, None)
            .await
            .map_err(|failure| failure.error)
    }

    /// [`Self::dispatch_streaming`] that commits `run` with the run's admission.
    #[cfg(feature = "lambda")]
    pub async fn dispatch_streaming_with_run(
        &self,
        mut request: DispatchRequest,
        run: Option<RunRecord>,
    ) -> Result<(DispatchResponse, ByteStream), RunDispatchError> {
        validate_runtime_variable_transport(&self.config.backend, &request)
            .map_err(RunDispatchError::before_admission)?;
        let backend = self.config.backend.clone();
        self.prepare(&mut request, &backend, "realtime", run)
            .await?;
        let job_id = create_id();

        let result = match backend {
            ExecutionBackend::LambdaStream => self.dispatch_lambda_stream(&job_id, &request).await,
            _ => Err(DispatchError::Configuration(format!(
                "Streaming dispatch not supported for {backend:?} backend. Use LambdaStream backend."
            ))),
        };
        if let Err(error) = &result {
            self.release_undelivered(&request.run_id, error).await;
        }
        result.map_err(RunDispatchError::after_admission)
    }

    #[cfg(not(feature = "lambda"))]
    pub async fn dispatch_streaming_with_run(
        &self,
        request: DispatchRequest,
        _run: Option<RunRecord>,
    ) -> Result<(DispatchResponse, ByteStream), RunDispatchError> {
        validate_runtime_variable_transport(&self.config.backend, &request)
            .map_err(RunDispatchError::before_admission)?;
        Err(RunDispatchError::before_admission(
            DispatchError::Configuration("Streaming dispatch requires the 'lambda' feature".into()),
        ))
    }

    /// The part of [`Self::dispatch_streaming_with_run`] that decides the run: channel,
    /// artifact and admission. The executor is invoked later by
    /// [`PreparedStreamingRun::invoke`], so a caller can answer its client in between.
    #[cfg(feature = "lambda")]
    pub async fn prepare_streaming_with_run(
        self: &Arc<Self>,
        mut request: DispatchRequest,
        run: Option<RunRecord>,
    ) -> Result<PreparedStreamingRun, RunDispatchError> {
        validate_runtime_variable_transport(&self.config.backend, &request)
            .map_err(RunDispatchError::before_admission)?;
        let backend = self.config.backend.clone();
        self.prepare(&mut request, &backend, "realtime", run)
            .await?;
        Ok(PreparedStreamingRun {
            dispatcher: Arc::clone(self),
            request,
        })
    }

    #[cfg(not(feature = "lambda"))]
    pub async fn prepare_streaming_with_run(
        self: &Arc<Self>,
        request: DispatchRequest,
        _run: Option<RunRecord>,
    ) -> Result<PreparedStreamingRun, RunDispatchError> {
        validate_runtime_variable_transport(&self.config.backend, &request)
            .map_err(RunDispatchError::before_admission)?;
        Err(RunDispatchError::before_admission(
            DispatchError::Configuration("Streaming dispatch requires the 'lambda' feature".into()),
        ))
    }

    /// Dispatch via HTTP POST to executor endpoint
    async fn dispatch_http(
        &self,
        job_id: &str,
        request: &DispatchRequest,
    ) -> Result<DispatchResponse, DispatchError> {
        let url =
            self.config.executor_url.as_ref().ok_or_else(|| {
                DispatchError::Configuration("EXECUTOR_URL not configured".into())
            })?;

        let url = &self
            .tier_target(request, url, tiering::http_host_kind().as_deref())
            .await
            .target;
        let body = build_executor_payload(job_id, request)?;
        self.stash_for_retry(request, &body).await;

        let response = self.send_to_executor(url, "/execute", &body).await?;

        if !response.status().is_success() {
            let status = response.status();
            let busy = not_admitted(&response);
            let text = response.text().await.unwrap_or_default();
            let message = format!("HTTP {}: {}", status, text);
            return Err(if busy {
                DispatchError::Busy(message)
            } else {
                DispatchError::Network(message)
            });
        }

        Ok(DispatchResponse {
            job_id: job_id.to_string(),
            status: "dispatched".into(),
            backend: "http".into(),
        })
    }

    /// Dispatch via HTTP POST to executor SSE endpoint and return streaming response
    pub async fn dispatch_http_sse(
        &self,
        request: DispatchRequest,
    ) -> Result<(DispatchResponse, reqwest::Response), DispatchError> {
        self.dispatch_http_sse_with_run(request, None)
            .await
            .map_err(|failure| failure.error)
    }

    /// [`Self::dispatch_http_sse`] that commits `run` with the run's admission.
    pub async fn dispatch_http_sse_with_run(
        &self,
        mut request: DispatchRequest,
        run: Option<RunRecord>,
    ) -> Result<(DispatchResponse, reqwest::Response), RunDispatchError> {
        validate_runtime_variable_transport(&ExecutionBackend::Http, &request)
            .map_err(RunDispatchError::before_admission)?;
        let url = self.config.executor_url.as_ref().ok_or_else(|| {
            RunDispatchError::before_admission(DispatchError::Configuration(
                "EXECUTOR_URL not configured".into(),
            ))
        })?;
        tracing::info!(url = %url, "Dispatching HTTP SSE");
        self.prepare(&mut request, &ExecutionBackend::Http, "realtime", run)
            .await?;
        let result = self.send_http_sse(url, &request).await;
        if let Err(error) = &result {
            self.release_undelivered(&request.run_id, error).await;
        }
        result.map_err(RunDispatchError::after_admission)
    }

    /// Posts one dispatch, again on a fresh connection while no executor received it.
    async fn send_to_executor(
        &self,
        url: &str,
        path: &str,
        body: &serde_json::Value,
    ) -> Result<reqwest::Response, DispatchError> {
        let mut delays = UNDELIVERED_RETRY_DELAYS.iter();
        loop {
            let result =
                attach_executor_iam_auth(self.http_client.post(format!("{url}{path}")), url)
                    .await?
                    .json(body)
                    .send()
                    .await;
            match delays.next() {
                Some(delay) if undelivered(&result) => {
                    tracing::warn!(path, "No executor received the dispatch; sending it again");
                    flow_like_types::tokio::time::sleep(*delay).await;
                }
                _ => return result.map_err(|error| DispatchError::Network(error.to_string())),
            }
        }
    }

    async fn send_http_sse(
        &self,
        url: &str,
        request: &DispatchRequest,
    ) -> Result<(DispatchResponse, reqwest::Response), DispatchError> {
        let job_id = create_id();
        let url = &self
            .tier_target(request, url, tiering::http_host_kind().as_deref())
            .await
            .target;
        let body = build_executor_payload(&job_id, request)?;
        self.stash_for_retry(request, &body).await;

        tracing::debug!(job_id = %job_id, "Dispatch payload built");

        let response = self.send_to_executor(url, "/execute/sse", &body).await?;

        let status = response.status();
        tracing::info!(job_id = %job_id, status = %status, "Executor responded");

        if !status.is_success() {
            let busy = not_admitted(&response);
            let text = response.text().await.unwrap_or_default();
            let message = format!("HTTP {}: {}", status, text);
            return Err(if busy {
                DispatchError::Busy(message)
            } else if status.is_client_error() {
                DispatchError::Rejected(message)
            } else {
                DispatchError::Network(message)
            });
        }

        let dispatch_response = DispatchResponse {
            job_id,
            status: "streaming".into(),
            backend: "http_sse".into(),
        };

        Ok((dispatch_response, response))
    }

    /// The tenant id this invocation must carry, or `None` when the deployment
    /// has not opted in.
    ///
    /// Resolved from `LAMBDA_TENANT_ISOLATION` rather than from `DispatchConfig`:
    /// `DispatchConfig::from_env` is infallible by construction, so a flag
    /// parsed there could only swallow a bad value or panic, and swallowing is
    /// the one outcome this gate must not have.
    #[cfg(feature = "lambda")]
    fn lambda_tenant_id_for(
        &self,
        request: &DispatchRequest,
    ) -> Result<Option<String>, DispatchError> {
        let enabled = *LAMBDA_TENANT_ISOLATION
            .as_ref()
            .map_err(|error| DispatchError::Configuration(error.clone()))?;
        if !enabled {
            return Ok(None);
        }

        let tenant_id = lambda_tenant_id(&request.user_id);
        // The subject never reaches AWS, so this line is the only place the
        // mapping exists — without it a tenant id in CloudWatch cannot be
        // traced back to the run that produced it.
        tracing::debug!(
            run_id = %request.run_id,
            user_id = %request.user_id,
            tenant_id = %tenant_id,
            "Lambda tenant isolation active"
        );
        Ok(Some(tenant_id))
    }

    /// Start up to `count` executor environments for `user_id` before a page open's runs reach
    /// them. A fresh environment is still building its node registry after init, and its first
    /// run waits for the rest; a warm-up absorbs that wait. Only the streaming Lambda backend
    /// starts environments per request. Best effort: a failed warm-up only costs the start it
    /// would have hidden.
    pub async fn warm_executors(&self, user_id: &str, count: usize) {
        #[cfg(feature = "lambda")]
        {
            if self.config.backend == ExecutionBackend::LambdaStream
                && count > 0
                && let Err(error) = self.warm_lambda_executors(user_id, count).await
            {
                tracing::debug!(error = %error, "Executor warm-up skipped");
            }
        }
        #[cfg(not(feature = "lambda"))]
        let _ = (user_id, count);
    }

    #[cfg(feature = "lambda")]
    async fn warm_lambda_executors(
        &self,
        user_id: &str,
        count: usize,
    ) -> Result<(), DispatchError> {
        let function_name = self.config.lambda_function_name.as_ref().ok_or_else(|| {
            DispatchError::Configuration("LAMBDA_EXECUTOR_FUNCTION not configured".into())
        })?;
        let client = self
            .lambda_client
            .as_ref()
            .ok_or_else(|| DispatchError::Configuration("Lambda client not initialized".into()))?;
        let tenant_id = self.lambda_tenant_id_for_user(user_id)?;
        let payload = serde_json::to_vec(&wrap_as_apigw_v2_event("/warm", serde_json::json!({})))
            .map_err(|e| DispatchError::Serialization(e.to_string()))?;
        let invokes = (0..count).map(|_| {
            let mut invoke = client
                .invoke()
                .function_name(function_name)
                .invocation_type(aws_sdk_lambda::types::InvocationType::Event)
                .payload(aws_sdk_lambda::primitives::Blob::new(payload.clone()));
            if let Some(tenant_id) = tenant_id.as_deref() {
                invoke = invoke.tenant_id(tenant_id);
            }
            invoke.send()
        });
        let results = futures::future::join_all(invokes)
            .instrument(tracing::info_span!(
                target: "flow_like::observability",
                "aws.lambda.warm",
                cloud.service = "lambda",
                warm.count = count
            ))
            .await;
        for result in results {
            if let Err(error) = result {
                tracing::debug!(
                    error = %lambda_dispatch_error(error, tenant_id.is_some()),
                    "Executor warm-up invoke failed"
                );
            }
        }
        Ok(())
    }

    #[cfg(feature = "lambda")]
    fn lambda_tenant_id_for_user(&self, user_id: &str) -> Result<Option<String>, DispatchError> {
        let enabled = *LAMBDA_TENANT_ISOLATION
            .as_ref()
            .map_err(|error| DispatchError::Configuration(error.clone()))?;
        Ok(enabled.then(|| lambda_tenant_id(user_id)))
    }

    /// The function, tenant and event bytes one run is delivered with.
    #[cfg(feature = "lambda")]
    async fn lambda_delivery_plan(
        &self,
        job_id: &str,
        request: &DispatchRequest,
    ) -> Result<LambdaPlan, DispatchError> {
        let native = self.config.lambda_async_function_name.is_some();
        let function_name = self
            .config
            .lambda_async_function_name
            .as_ref()
            .or(self.config.lambda_function_name.as_ref())
            .ok_or_else(|| {
                DispatchError::Configuration(
                    "LAMBDA_ASYNC_EXECUTOR_FUNCTION or LAMBDA_EXECUTOR_FUNCTION must be configured"
                        .into(),
                )
            })?;
        let mut tier = None;
        let function_name = if native {
            let host = match self.config.lambda_async_platform.as_deref() {
                Some(platform) if platform.contains("aarch64") || platform.contains("arm") => {
                    "aws-lambda-arm64"
                }
                _ => "aws-lambda",
            };
            let resolved = self.tier_target(request, function_name, Some(host)).await;
            tier = resolved.tier;
            resolved.target
        } else {
            function_name.clone()
        };

        let tenant_id = self.lambda_tenant_id_for(request)?;
        if native && tenant_id.is_none() {
            return Err(DispatchError::Configuration(
                "the native asynchronous executor requires LAMBDA_TENANT_ISOLATION=sub".into(),
            ));
        }

        let body = build_executor_payload(job_id, request)?;
        let payload = if native {
            self.stage_native_lambda_payload(job_id, body).await?
        } else {
            // Preserve the existing lambda_http executor's wire format.
            serde_json::to_vec(&wrap_as_apigw_v2_event("/execute", body))
                .map_err(|e| DispatchError::Serialization(e.to_string()))?
        };
        if payload.len() > LAMBDA_ASYNC_MAX_PAYLOAD_BYTES {
            return Err(DispatchError::Configuration(
                "asynchronous Lambda event exceeds 1 MiB; configure the native asynchronous executor to stage large payloads".into(),
            ));
        }

        Ok(LambdaPlan {
            function_name,
            tenant_id,
            payload,
            tier,
        })
    }

    /// Dispatch through Lambda's native asynchronous delivery queue.
    #[cfg(feature = "lambda")]
    async fn dispatch_lambda_invoke(
        &self,
        job_id: &str,
        request: &DispatchRequest,
    ) -> Result<DispatchResponse, DispatchError> {
        let LambdaPlan {
            function_name,
            tenant_id,
            payload,
            tier: _,
        } = self.lambda_delivery_plan(job_id, request).await?;
        let function_name = &function_name;
        let client = self
            .lambda_client
            .as_ref()
            .ok_or_else(|| DispatchError::Configuration("Lambda client not initialized".into()))?;

        if let Some(state) = self.quota_state.get().and_then(std::sync::Weak::upgrade) {
            let (intent, claimed_fresh) = match super::dispatch_intent::stage_and_claim(
                &state,
                &request.run_id,
                job_id,
                function_name,
                tenant_id.as_deref(),
                &payload,
            )
            .await
            {
                Ok(staged) => staged,
                Err(error) => {
                    crate::quota::release_failed_dispatch(
                        &state,
                        &request.run_id,
                        "Cannot persist cloud dispatch",
                    )
                    .await
                    .map_err(DispatchError::Quota)?;
                    return Err(DispatchError::Quota(error));
                }
            };
            let inline = claimed_fresh.then_some(payload.as_slice());
            self.deliver_intent(&state, &intent, inline, claimed_fresh)
                .await?;
            return Ok(DispatchResponse {
                job_id: intent.job_id,
                status: "invoked".into(),
                backend: "lambda_invoke".into(),
            });
        }

        let mut invoke = client
            .invoke()
            .function_name(function_name)
            .invocation_type(aws_sdk_lambda::types::InvocationType::Event)
            .payload(aws_sdk_lambda::primitives::Blob::new(payload));
        if let Some(tenant_id) = tenant_id.as_deref() {
            invoke = invoke.tenant_id(tenant_id);
        }

        let response = invoke
            .send()
            .instrument(tracing::info_span!(
                target: "flow_like::observability",
                "aws.lambda.invoke_async",
                cloud.service = "lambda",
                rpc.service = "Lambda",
                rpc.method = "Invoke"
            ))
            .await
            .map_err(|e| lambda_dispatch_error(e, tenant_id.is_some()))?;
        if response.status_code() != 202 {
            return Err(DispatchError::Lambda(format!(
                "asynchronous Lambda invocation returned unexpected status {}",
                response.status_code()
            )));
        }

        Ok(DispatchResponse {
            job_id: job_id.to_string(),
            status: "invoked".into(),
            backend: "lambda_invoke".into(),
        })
    }

    #[cfg(feature = "lambda")]
    async fn deliver_intent(
        &self,
        state: &crate::state::AppState,
        intent: &super::dispatch_intent::DispatchIntent,
        inline_payload: Option<&[u8]>,
        already_claimed: bool,
    ) -> Result<(), DispatchError> {
        if !already_claimed
            && !super::dispatch_intent::claim(state, &intent.id)
                .await
                .map_err(DispatchError::Quota)?
        {
            return Ok(());
        }
        let payload = match inline_payload {
            Some(bytes) => bytes.to_vec(),
            None => super::dispatch_intent::payload(state, intent)
                .await
                .map_err(DispatchError::Quota)?,
        };
        let client = self
            .lambda_client
            .as_ref()
            .ok_or_else(|| DispatchError::Configuration("Lambda client not initialized".into()))?;
        let mut invoke = client
            .invoke()
            .function_name(&intent.function_name)
            .invocation_type(aws_sdk_lambda::types::InvocationType::Event)
            .payload(aws_sdk_lambda::primitives::Blob::new(payload));
        if let Some(tenant) = &intent.tenant_id {
            invoke = invoke.tenant_id(tenant);
        }
        let result = invoke
            .send()
            .await
            .map_err(|e| lambda_dispatch_error(e, intent.tenant_id.is_some()))?;
        if result.status_code() != 202 {
            return Err(DispatchError::Lambda(format!(
                "Unexpected asynchronous invocation status {}",
                result.status_code()
            )));
        }
        super::dispatch_intent::accepted(state, &intent.id)
            .await
            .map_err(DispatchError::Quota)?;
        Ok(())
    }

    pub async fn recover_dispatches(
        &self,
        state: &crate::state::AppState,
    ) -> Result<u64, crate::error::ApiError> {
        #[cfg(feature = "lambda")]
        {
            let started = std::time::Instant::now();
            let mut delivered = 0;
            for intent in super::dispatch_intent::due(state).await? {
                if started.elapsed() > std::time::Duration::from_secs(20) {
                    break;
                }
                match self.deliver_intent(state, &intent, None, false).await {
                    Ok(()) => delivered += 1,
                    Err(error) => {
                        tracing::warn!(operation_id=%intent.id,%error,"Cloud dispatch remains pending for recovery")
                    }
                }
            }
            Ok(delivered)
        }
        #[cfg(not(feature = "lambda"))]
        {
            let _ = state;
            Ok(0)
        }
    }

    #[cfg(feature = "lambda")]
    async fn stage_native_lambda_payload(
        &self,
        job_id: &str,
        body: serde_json::Value,
    ) -> Result<Vec<u8>, DispatchError> {
        let payload =
            serde_json::to_vec(&body).map_err(|e| DispatchError::Serialization(e.to_string()))?;
        if payload.len() <= LAMBDA_ASYNC_INLINE_PAYLOAD_BYTES {
            return Ok(payload);
        }
        // Matches the executor's default bounded remote-payload reader.
        if payload.len() > 64 * 1024 * 1024 {
            return Err(DispatchError::Configuration(
                "native asynchronous execution payload exceeds 64 MiB".into(),
            ));
        }
        let runtime_state = self.quota_state.get().and_then(std::sync::Weak::upgrade);
        let staging = runtime_state
            .as_ref()
            .map(|state| &state.meta_bucket)
            .or(self.staging_bucket.as_ref())
            .ok_or_else(|| {
                DispatchError::Configuration(
                    "a staging store is required for large asynchronous Lambda payloads".into(),
                )
            })?;
        let run_id = body
            .get("run_id")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| {
                DispatchError::Configuration("Dispatch payload has no run identity".into())
            })?;
        let path = StorePath::from(format!(
            "system/dispatch/{}/{}-body.json",
            blake3::hash(run_id.as_bytes()).to_hex(),
            blake3::hash(job_id.as_bytes()).to_hex()
        ));
        let claim_check = crate::backend_jwt::ClaimCheckSigner::new(&payload)
            .map_err(|e| DispatchError::Serialization(e.to_string()))?;
        staging
            .put(&path, payload)
            .await
            .map_err(|e| DispatchError::Lambda(format!("failed to stage Lambda payload: {e}")))?;
        let remote_url = staging
            .sign(
                "GET",
                &path,
                artifact_url_ttl(&ExecutionBackend::LambdaInvoke),
            )
            .await
            .map_err(|e| DispatchError::Lambda(format!("failed to sign Lambda payload: {e}")))?;
        serde_json::to_vec(&flow_like_types::dispatch::DispatchPayloadRef::Remote {
            remote_url: claim_check
                .sign_url(remote_url.as_ref())
                .map_err(|e| DispatchError::Serialization(e.to_string()))?,
        })
        .map_err(|e| DispatchError::Serialization(e.to_string()))
    }

    /// Dispatch via AWS Lambda SDK streaming invocation
    #[cfg(feature = "lambda")]
    async fn dispatch_lambda_stream(
        &self,
        job_id: &str,
        request: &DispatchRequest,
    ) -> Result<(DispatchResponse, ByteStream), DispatchError> {
        let function_name = self.config.lambda_function_name.as_ref().ok_or_else(|| {
            DispatchError::Configuration("LAMBDA_EXECUTOR_FUNCTION not configured".into())
        })?;

        let client = self
            .lambda_client
            .as_ref()
            .ok_or_else(|| DispatchError::Configuration("Lambda client not initialized".into()))?;

        let body = build_executor_payload(job_id, request)?;
        // Wrap in API Gateway v2 event format for lambda_http compatibility
        let apigw_event = wrap_as_apigw_v2_event("/execute/sse", body);
        let payload = serde_json::to_vec(&apigw_event)
            .map_err(|e| DispatchError::Serialization(e.to_string()))?;

        let tenant_id = self.lambda_tenant_id_for(request)?;

        let mut invoke = client
            .invoke_with_response_stream()
            .function_name(function_name)
            .payload(aws_sdk_lambda::primitives::Blob::new(payload));
        if let Some(tenant_id) = tenant_id.as_deref() {
            invoke = invoke.tenant_id(tenant_id);
        }

        let response = invoke
            .send()
            .instrument(tracing::info_span!(
                target: "flow_like::observability",
                "aws.lambda.invoke_stream",
                cloud.service = "lambda",
                rpc.service = "Lambda",
                rpc.method = "InvokeWithResponseStream"
            ))
            .await
            .map_err(|error| {
                let refused = error
                    .raw_response()
                    .is_some_and(|response| response.status().is_client_error());
                match lambda_dispatch_error(error, tenant_id.is_some()) {
                    DispatchError::Lambda(message) if refused => DispatchError::Rejected(message),
                    other => other,
                }
            })?;

        let stream = futures::stream::unfold(Some(response.event_stream), |receiver| async move {
            let mut receiver = receiver?;
            let (chunk, more) = lambda_stream_chunk(receiver.recv().await)?;
            Some((chunk, more.then_some(receiver)))
        });
        let stream = confirm_lambda_stream_prelude(Box::pin(stream)).await?;

        let response = DispatchResponse {
            job_id: job_id.to_string(),
            status: "streaming".into(),
            backend: "lambda_stream".into(),
        };

        Ok((response, stream))
    }

    #[cfg(not(feature = "lambda"))]
    async fn dispatch_lambda_invoke(
        &self,
        _job_id: &str,
        _request: &DispatchRequest,
    ) -> Result<DispatchResponse, DispatchError> {
        Err(DispatchError::Configuration(
            "Lambda SDK invoke requires the 'lambda' feature. Use HTTP backend with Lambda Function URLs instead.".into(),
        ))
    }

    /// Dispatch via Kubernetes Job creation
    #[cfg(feature = "kubernetes")]
    async fn dispatch_k8s_job(
        &self,
        job_id: &str,
        request: &DispatchRequest,
    ) -> Result<DispatchResponse, DispatchError> {
        use crate::kubernetes::{
            ExecutionContext, JobDispatcher, JobMode, KubernetesConfig, SubmitJobRequest,
        };

        let k8s_config = KubernetesConfig::from_env();
        let dispatcher = JobDispatcher::new(k8s_config);

        let k8s_request = SubmitJobRequest {
            run_id: request.run_id.clone(),
            app_id: request.app_id.clone(),
            board_id: request.board_id.clone(),
            event_id: None,
            version: request
                .board_version
                .map(|(major, minor, patch)| format!("{major}.{minor}.{patch}")),
            payload: request.payload.clone(),
            mode: JobMode::Isolated,
            user_id: request.user_id.clone(),
            execution_context: ExecutionContext {
                credentials_json: request.credentials_json.clone(),
                jwt: request.jwt.clone(),
                callback_url: request.callback_url.clone(),
                channel: request.channel.clone(),
            },
        };

        dispatcher
            .submit(k8s_request)
            .await
            .map_err(|e| DispatchError::Kubernetes(e.to_string()))?;

        Ok(DispatchResponse {
            job_id: job_id.to_string(),
            status: "created".into(),
            backend: "kubernetes_job".into(),
        })
    }

    #[cfg(not(feature = "kubernetes"))]
    async fn dispatch_k8s_job(
        &self,
        _job_id: &str,
        _request: &DispatchRequest,
    ) -> Result<DispatchResponse, DispatchError> {
        Err(DispatchError::Configuration(
            "Kubernetes Job dispatch requires the 'kubernetes' feature".into(),
        ))
    }

    /// Dispatch via AWS SQS queue for batch processing
    #[cfg(feature = "sqs")]
    async fn dispatch_sqs(
        &self,
        job_id: &str,
        request: &DispatchRequest,
    ) -> Result<DispatchResponse, DispatchError> {
        let queue_url = self.config.sqs_queue_url.as_ref().ok_or_else(|| {
            DispatchError::Configuration("SQS_EXECUTION_QUEUE_URL not configured".into())
        })?;

        let client = self
            .sqs_client
            .as_ref()
            .ok_or_else(|| DispatchError::Configuration("SQS client not initialized".into()))?;

        let body = build_executor_payload(job_id, request)?;
        let message_body = serde_json::to_string(&body)
            .map_err(|e| DispatchError::Serialization(e.to_string()))?;

        let mut req = client
            .send_message()
            .queue_url(queue_url)
            .message_body(&message_body)
            .message_group_id(&request.app_id);

        if queue_url.ends_with(".fifo") {
            req = req.message_deduplication_id(job_id);
        }

        req.send()
            .await
            .map_err(|e| DispatchError::Sqs(e.to_string()))?;

        Ok(DispatchResponse {
            job_id: job_id.to_string(),
            status: "queued".into(),
            backend: "sqs".into(),
        })
    }

    /// Dispatch via Azure Queue Storage using only the API's user-assigned
    /// managed identity. Queue Storage mints its own message ID and offers no
    /// duplicate detection, so the job ID travels inside the message envelope.
    ///
    /// Payloads at or above `CLAIM_CHECK_THRESHOLD_BYTES` are staged to Blob
    /// Storage and sent as a compact `DispatchPayloadRef::Remote` reference;
    /// smaller payloads keep the direct single-hop inline path.
    #[cfg(feature = "storage-queue")]
    async fn dispatch_azure_queue(
        &self,
        job_id: &str,
        request: &DispatchRequest,
    ) -> Result<DispatchResponse, DispatchError> {
        use crate::storage_queue::WORKLOAD_EXECUTION;

        let account_name = self.config.queue_account_name.as_deref().ok_or_else(|| {
            DispatchError::Configuration("AZURE_QUEUE_STORAGE_ACCOUNT_NAME not configured".into())
        })?;
        let queue_name = self.config.queue_name.as_deref().ok_or_else(|| {
            DispatchError::Configuration("AZURE_QUEUE_EXECUTION not configured".into())
        })?;
        let queue_name = self
            .tier_target(request, queue_name, Some("azure"))
            .await
            .target;
        let queue_name = queue_name.as_str();

        let body = build_executor_payload(job_id, request)?;
        self.stash_for_retry(request, &body).await;
        let payload_bytes =
            serde_json::to_vec(&body).map_err(|e| DispatchError::Serialization(e.to_string()))?;

        if crate::storage_queue::requires_claim_check(
            payload_bytes.len(),
            job_id,
            &request.app_id,
            WORKLOAD_EXECUTION,
        ) {
            let staging = self.staging_bucket.as_ref().ok_or_else(|| {
                DispatchError::Configuration(
                    "Staging bucket not configured for AzureQueue backend".into(),
                )
            })?;

            let staging_path = StorePath::from(format!("tmp/execution/{}.json", job_id));
            let claim_check = crate::backend_jwt::ClaimCheckSigner::new(&payload_bytes)
                .map_err(|e| DispatchError::Serialization(e.to_string()))?;
            staging
                .put(&staging_path, payload_bytes)
                .await
                .map_err(|e| {
                    DispatchError::AzureQueue(format!("Failed to stage payload: {}", e))
                })?;

            // Deliberately outlives the queue's message TTL — see
            // `CLAIM_CHECK_URL_TTL` for the margin it carries.
            let presigned_url = staging
                .sign(
                    "GET",
                    &staging_path,
                    crate::storage_queue::CLAIM_CHECK_URL_TTL,
                )
                .await
                .map_err(|e| {
                    DispatchError::AzureQueue(format!("Failed to sign staging URL: {}", e))
                })?;

            let reference = flow_like_types::dispatch::DispatchPayloadRef::Remote {
                remote_url: claim_check
                    .sign_url(presigned_url.as_ref())
                    .map_err(|e| DispatchError::Serialization(e.to_string()))?,
            };
            crate::storage_queue::send_json(
                account_name,
                queue_name,
                job_id,
                &request.app_id,
                WORKLOAD_EXECUTION,
                &reference,
            )
            .await
            .map_err(DispatchError::AzureQueue)?;

            tracing::info!(
                job_id = %job_id,
                staging_path = %staging_path,
                "Dispatched execution via Azure Queue Storage (staged to Blob Storage)"
            );
        } else {
            crate::storage_queue::send_json(
                account_name,
                queue_name,
                job_id,
                &request.app_id,
                WORKLOAD_EXECUTION,
                &body,
            )
            .await
            .map_err(DispatchError::AzureQueue)?;
        }

        Ok(DispatchResponse {
            job_id: job_id.to_string(),
            status: "queued".into(),
            backend: "azure_queue".into(),
        })
    }

    #[cfg(not(feature = "storage-queue"))]
    async fn dispatch_azure_queue(
        &self,
        _job_id: &str,
        _request: &DispatchRequest,
    ) -> Result<DispatchResponse, DispatchError> {
        Err(DispatchError::Configuration(
            "Azure Queue Storage dispatch requires the 'storage-queue' feature".into(),
        ))
    }

    /// Dispatch via Google Cloud Pub/Sub using only the metadata-server identity
    /// bound to the running revision. Pub/Sub mints its own `messageId` and
    /// offers no publisher-side deduplication, so the job ID travels inside the
    /// message envelope, exactly as it does on Queue Storage.
    ///
    /// Payloads at or above `CLAIM_CHECK_THRESHOLD_BYTES` are staged to Cloud
    /// Storage and sent as a compact `DispatchPayloadRef::Remote` reference;
    /// smaller payloads keep the direct single-hop inline path.
    #[cfg(feature = "pubsub")]
    async fn dispatch_pubsub(
        &self,
        job_id: &str,
        request: &DispatchRequest,
    ) -> Result<DispatchResponse, DispatchError> {
        use self::pubsub::WORKLOAD_EXECUTION;

        let project_id = self.config.pubsub_project.as_deref().ok_or_else(|| {
            DispatchError::Configuration(
                "GCP_PROJECT_ID (or GCP_PUBSUB_PROJECT) not configured".into(),
            )
        })?;
        let topic = self.config.pubsub_topic.as_deref().ok_or_else(|| {
            DispatchError::Configuration("PUBSUB_EXECUTION_TOPIC not configured".into())
        })?;
        let topic = self.tier_target(request, topic, Some("gcp")).await.target;
        let topic = topic.as_str();

        let body = build_executor_payload(job_id, request)?;
        self.stash_for_retry(request, &body).await;
        let payload_bytes =
            serde_json::to_vec(&body).map_err(|e| DispatchError::Serialization(e.to_string()))?;

        if pubsub::requires_claim_check(
            payload_bytes.len(),
            job_id,
            &request.app_id,
            WORKLOAD_EXECUTION,
        ) {
            let staging = self.staging_bucket.as_ref().ok_or_else(|| {
                DispatchError::Configuration(
                    "Staging bucket not configured for PubSub backend".into(),
                )
            })?;

            let staging_path = StorePath::from(format!("tmp/execution/{}.json", job_id));
            let claim_check = crate::backend_jwt::ClaimCheckSigner::new(&payload_bytes)
                .map_err(|e| DispatchError::Serialization(e.to_string()))?;
            staging
                .put(&staging_path, payload_bytes)
                .await
                .map_err(|e| DispatchError::PubSub(format!("Failed to stage payload: {}", e)))?;

            // Sized to cover the subscription's retention window — see
            // `CLAIM_CHECK_URL_TTL` for the seven-day ceiling GCS puts on that
            // and the retention invariant the deployment has to hold up.
            let presigned_url = staging
                .sign("GET", &staging_path, pubsub::CLAIM_CHECK_URL_TTL)
                .await
                .map_err(|e| DispatchError::PubSub(format!("Failed to sign staging URL: {}", e)))?;

            let reference = flow_like_types::dispatch::DispatchPayloadRef::Remote {
                remote_url: claim_check
                    .sign_url(presigned_url.as_ref())
                    .map_err(|e| DispatchError::Serialization(e.to_string()))?,
            };
            pubsub::send_json(
                project_id,
                topic,
                job_id,
                &request.app_id,
                WORKLOAD_EXECUTION,
                &reference,
            )
            .await
            .map_err(DispatchError::PubSub)?;

            tracing::info!(
                job_id = %job_id,
                staging_path = %staging_path,
                "Dispatched execution via Pub/Sub (staged to Cloud Storage)"
            );
        } else {
            pubsub::send_json(
                project_id,
                topic,
                job_id,
                &request.app_id,
                WORKLOAD_EXECUTION,
                &body,
            )
            .await
            .map_err(DispatchError::PubSub)?;
        }

        Ok(DispatchResponse {
            job_id: job_id.to_string(),
            status: "queued".into(),
            backend: "pubsub".into(),
        })
    }

    #[cfg(not(feature = "pubsub"))]
    async fn dispatch_pubsub(
        &self,
        _job_id: &str,
        _request: &DispatchRequest,
    ) -> Result<DispatchResponse, DispatchError> {
        Err(DispatchError::Configuration(
            "Pub/Sub dispatch requires the 'pubsub' feature".into(),
        ))
    }

    #[cfg(not(feature = "sqs"))]
    async fn dispatch_sqs(
        &self,
        _job_id: &str,
        _request: &DispatchRequest,
    ) -> Result<DispatchResponse, DispatchError> {
        Err(DispatchError::Configuration(
            "SQS dispatch requires the 'sqs' feature".into(),
        ))
    }

    /// Dispatch via SQS → EventBridge Pipe → ECS RunTask.
    ///
    /// Stages the full payload to object storage as JSON, signs a GET URL,
    /// and sends only a compact `DispatchPayloadRef::Remote` reference via SQS.
    /// This avoids ECS container-override env var size limits (~8 KB).
    #[cfg(feature = "sqs")]
    async fn dispatch_sqs_event_bridge(
        &self,
        job_id: &str,
        request: &DispatchRequest,
    ) -> Result<DispatchResponse, DispatchError> {
        let queue_url = self
            .config
            .sqs_event_bridge_queue_url
            .as_ref()
            .ok_or_else(|| {
                DispatchError::Configuration(
                    "SQS_EVENT_BRIDGE_EXECUTION_QUEUE_URL not configured".into(),
                )
            })?;

        let staging = self.staging_bucket.as_ref().ok_or_else(|| {
            DispatchError::Configuration(
                "Staging bucket not configured for SqsEventBridge backend".into(),
            )
        })?;

        let client = self
            .sqs_client
            .as_ref()
            .ok_or_else(|| DispatchError::Configuration("SQS client not initialized".into()))?;

        let body = build_executor_payload(job_id, request)?;
        let payload_bytes =
            serde_json::to_vec(&body).map_err(|e| DispatchError::Serialization(e.to_string()))?;

        let staging_path = StorePath::from(format!("tmp/sqs/{}.json", job_id));
        let claim_check = crate::backend_jwt::ClaimCheckSigner::new(&payload_bytes)
            .map_err(|e| DispatchError::Serialization(e.to_string()))?;
        staging
            .put(&staging_path, payload_bytes)
            .await
            .map_err(|e| DispatchError::Sqs(format!("Failed to stage payload: {}", e)))?;

        let presigned_url = staging
            .sign("GET", &staging_path, std::time::Duration::from_secs(86400))
            .await
            .map_err(|e| DispatchError::Sqs(format!("Failed to sign staging URL: {}", e)))?;

        let reference = flow_like_types::dispatch::DispatchPayloadRef::Remote {
            remote_url: claim_check
                .sign_url(presigned_url.as_ref())
                .map_err(|e| DispatchError::Serialization(e.to_string()))?,
        };
        let message_body = serde_json::to_string(&reference)
            .map_err(|e| DispatchError::Serialization(e.to_string()))?;

        let mut req = client
            .send_message()
            .queue_url(queue_url)
            .message_body(&message_body)
            .message_group_id(&request.app_id);

        if queue_url.ends_with(".fifo") {
            req = req.message_deduplication_id(job_id);
        }

        req.send()
            .await
            .map_err(|e| DispatchError::Sqs(e.to_string()))?;

        tracing::info!(
            job_id = %job_id,
            staging_path = %staging_path,
            "Dispatched execution via SQS → EventBridge → ECS"
        );

        Ok(DispatchResponse {
            job_id: job_id.to_string(),
            status: "queued".into(),
            backend: "sqs_event_bridge".into(),
        })
    }

    #[cfg(not(feature = "sqs"))]
    async fn dispatch_sqs_event_bridge(
        &self,
        _job_id: &str,
        _request: &DispatchRequest,
    ) -> Result<DispatchResponse, DispatchError> {
        Err(DispatchError::Configuration(
            "SQS EventBridge dispatch requires the 'sqs' feature".into(),
        ))
    }

    /// Dispatch via Apache Kafka for high-throughput batch processing
    async fn dispatch_kafka(
        &self,
        job_id: &str,
        request: &DispatchRequest,
    ) -> Result<DispatchResponse, DispatchError> {
        let brokers =
            self.config.kafka_brokers.as_ref().ok_or_else(|| {
                DispatchError::Configuration("KAFKA_BROKERS not configured".into())
            })?;
        let topic = self.config.kafka_topic.as_ref().ok_or_else(|| {
            DispatchError::Configuration("KAFKA_EXECUTION_TOPIC not configured".into())
        })?;

        let body = build_executor_payload(job_id, request)?;
        let message_body = serde_json::to_string(&body)
            .map_err(|e| DispatchError::Serialization(e.to_string()))?;

        // Use HTTP to post to a Kafka REST proxy (e.g., Confluent REST Proxy)
        // This avoids adding heavy Kafka client dependencies
        let client = reqwest::Client::new();
        let proxy_url = format!("{}/topics/{}", brokers, topic);

        let kafka_message = serde_json::json!({
            "records": [{
                "key": request.app_id,
                "value": message_body
            }]
        });

        let response = client
            .post(&proxy_url)
            .header("Content-Type", "application/vnd.kafka.json.v2+json")
            .json(&kafka_message)
            .send()
            .await
            .map_err(|e| DispatchError::Kafka(e.to_string()))?;

        if !response.status().is_success() {
            let status = response.status();
            let text = response.text().await.unwrap_or_default();
            return Err(DispatchError::Kafka(format!("HTTP {}: {}", status, text)));
        }

        Ok(DispatchResponse {
            job_id: job_id.to_string(),
            status: "queued".into(),
            backend: "kafka".into(),
        })
    }

    /// Dispatch via Redis queue for Docker Compose / Kubernetes async dispatch
    #[cfg(feature = "redis")]
    async fn dispatch_redis(
        &self,
        job_id: &str,
        request: &DispatchRequest,
    ) -> Result<DispatchResponse, DispatchError> {
        let client = self.redis_client.as_ref().ok_or_else(|| {
            DispatchError::Configuration("Redis client not initialized. Set REDIS_URL.".into())
        })?;

        let mut conn = self
            .redis_connection
            .get_or_try_init(|| async {
                client
                    .get_connection_manager_with_config(
                        redis::aio::ConnectionManagerConfig::new()
                            .set_connection_timeout(std::time::Duration::from_secs(5))
                            .set_response_timeout(std::time::Duration::from_secs(10)),
                    )
                    .await
            })
            .await
            .map_err(|e: redis::RedisError| DispatchError::Redis(e.to_string()))?
            .clone();

        let body = build_executor_payload(job_id, request)?;
        self.stash_for_retry(request, &body).await;
        let message_body = serde_json::to_string(&body)
            .map_err(|e| DispatchError::Serialization(e.to_string()))?;

        if message_body.len() > 8 * 1024 * 1024 {
            return Err(DispatchError::Configuration(
                "dispatch exceeds 8 MiB".into(),
            ));
        }
        let queue_name = &self
            .tier_queue(
                request,
                &self.config.redis_queue_name,
                tiering::http_host_kind().as_deref(),
            )
            .await;
        let maximum = std::env::var("EXECUTION_QUEUE_MAX_DEPTH")
            .unwrap_or_else(|_| "10000".into())
            .parse::<usize>()
            .ok()
            .filter(|value| *value > 0)
            .ok_or_else(|| {
                DispatchError::Configuration("EXECUTION_QUEUE_MAX_DEPTH must be positive".into())
            })?;
        let accepted: i32 = redis::Script::new(super::queue::ENQUEUE_SCRIPT)
            .key(queue_name)
            .key(format!("{queue_name}:pending"))
            .key(format!("{queue_name}:dead"))
            .key(format!("{queue_name}:notify"))
            .key(format!("{queue_name}:published"))
            .arg(&message_body)
            .arg(maximum)
            .invoke_async(&mut conn)
            .await
            .map_err(|error| DispatchError::Redis(error.to_string()))?;
        if accepted != 1 {
            return Err(DispatchError::Redis(
                "execution queue admission limit reached".into(),
            ));
        }

        Ok(DispatchResponse {
            job_id: job_id.to_string(),
            status: "queued".into(),
            backend: "redis".into(),
        })
    }

    #[cfg(not(feature = "redis"))]
    async fn dispatch_redis(
        &self,
        _job_id: &str,
        _request: &DispatchRequest,
    ) -> Result<DispatchResponse, DispatchError> {
        Err(DispatchError::Configuration(
            "Redis dispatch requires the 'redis' feature".into(),
        ))
    }
}

/// Build the payload sent to the executor
fn build_executor_payload(
    job_id: &str,
    request: &DispatchRequest,
) -> Result<serde_json::Value, DispatchError> {
    let mut payload = executor_payload(job_id, request);
    let hash = flow_like_types::dispatch::dispatch_payload_hash(&payload)
        .map_err(|error| DispatchError::Serialization(error.to_string()))?;
    payload.executor_jwt = super::jwt::bind_dispatch(&request.jwt, hash)
        .map_err(|error| DispatchError::Configuration(format!("cannot sign dispatch: {error}")))?;
    serde_json::to_value(payload).map_err(|error| DispatchError::Serialization(error.to_string()))
}

fn executor_payload(
    job_id: &str,
    request: &DispatchRequest,
) -> flow_like_types::dispatch::DispatchPayload {
    let credentials: serde_json::Value = serde_json::from_str(&request.credentials_json)
        .unwrap_or_else(|_| serde_json::Value::String(request.credentials_json.clone()));

    let oauth_tokens = request.oauth_tokens.as_ref().map(|tokens| {
        tokens
            .iter()
            .filter_map(|(k, v)| {
                serde_json::from_value::<flow_like_types::OAuthTokenInput>(v.clone())
                    .ok()
                    .map(|t| (k.clone(), t))
            })
            .collect()
    });

    let board_version = request
        .board_etag
        .as_ref()
        .map(|_| flow_like_types::dispatch::ETAG_BOUND_LATEST_VERSION_SENTINEL)
        .or(request.board_version);
    flow_like_types::dispatch::DispatchPayload {
        job_id: job_id.to_string(),
        run_id: request.run_id.clone(),
        app_id: request.app_id.clone(),
        board_id: request.board_id.clone(),
        board_version,
        board_etag: request.board_etag.clone(),
        node_id: request.node_id.clone(),
        event_json: request.event_json.clone(),
        payload: request.payload.clone(),
        user_id: request.user_id.clone(),
        credentials,
        executor_jwt: request.jwt.clone(),
        callback_url: request.callback_url.clone(),
        oauth_tokens,
        stream_state: request.stream_state,
        execution_mode: request.execution_mode.map(|mode| mode.as_str().to_string()),
        runtime_variables: request
            .runtime_variables
            .as_ref()
            .and_then(|v| serde_json::to_value(v).ok()),
        user_context: request
            .user_context
            .as_ref()
            .and_then(|v| serde_json::to_value(v).ok()),
        profile: request.profile.clone(),
        wasm_packages: request.wasm_packages.clone(),
        channel: request.channel.clone(),
        shadow: request.shadow,
        automatic_run: is_automatic_run(request),
        artifact: request.artifact.clone(),
    }
}

/// A machine started this event run: a sink, push trigger or hosted call. Editor board runs have
/// no event, replays are shadow runs and attended event calls carry `DispatchTrigger::User`; all
/// of those keep full logs.
pub(crate) fn is_automatic_run(request: &DispatchRequest) -> bool {
    request.event_json.is_some() && !request.shadow && !request.trigger.is_attended()
}

/// How long a run stays answerable. Every wait a node opens is capped by this, so it is also the
/// longest a run nobody is watching can park an executor waiting for a reply that will never
/// come — an hour covers a human answering a form on a page and stays far below the nine-hour
/// channel ceiling. Deployments whose forms wait longer raise `CHANNEL_TTL_SECONDS`.
const DEFAULT_CHANNEL_TTL_SECS: i64 = 60 * 60;
const CHANNEL_TTL_VAR: &str = "CHANNEL_TTL_SECONDS";

/// The channel's lifetime: the configured ceiling, never outliving the executor JWT that
/// authenticates its pushes. An unreadable or already-expired token leaves the ceiling standing —
/// the grant is bounded either way.
fn channel_ttl(configured: Option<&str>, jwt_ttl: Option<i64>) -> i64 {
    let configured = configured
        .and_then(|value| value.trim().parse::<i64>().ok())
        .filter(|secs| *secs > 0)
        .unwrap_or(DEFAULT_CHANNEL_TTL_SECS);
    jwt_ttl
        .filter(|ttl| *ttl > 0)
        .map_or(configured, |ttl| ttl.min(configured))
}

fn channel_ttl_from_jwt(jwt: &str) -> i64 {
    let jwt_ttl = crate::execution::verify_execution_jwt(jwt)
        .ok()
        .map(|claims| claims.exp - chrono::Utc::now().timestamp());
    channel_ttl(std::env::var(CHANNEL_TTL_VAR).ok().as_deref(), jwt_ttl)
}

/// Environment switch for the credential a synchronous executor request must
/// carry in front of the application payload. The only recognized value today
/// is `gcp_id_token`; anything else — including unset — means the executor is
/// reached without a transport-layer credential of its own.
const EXECUTOR_AUTH_VAR: &str = "EXECUTOR_AUTH";
const EXECUTOR_AUTH_GCP_ID_TOKEN: &str = "gcp_id_token";

/// Whether `EXECUTOR_AUTH` demands a Google ID token on every synchronous
/// executor request. Whitespace and case are tolerated so a value that passed
/// through Terraform templating or a shell export cannot silently disable the
/// IAM credential and turn every dispatch into a front-door 403.
fn executor_auth_requires_gcp_id_token(executor_auth: Option<&str>) -> bool {
    executor_auth
        .map(str::trim)
        .is_some_and(|value| value.eq_ignore_ascii_case(EXECUTOR_AUTH_GCP_ID_TOKEN))
}

/// Attach the credential Cloud Run's IAM front door demands before a
/// synchronous executor request is sent.
///
/// On GCP the executor service admits only this API's service account as
/// `roles/run.invoker`, and Cloud Run authenticates the caller from a
/// Google-signed ID token whose audience is the service URL — a control that
/// is independent of ingress restrictions and of the backend JWT inside the
/// payload. That JWT stays untouched: it authenticates the job to the executor
/// application, this header authenticates the request to Cloud Run's IAM
/// layer.
///
/// A metadata-server failure is an error, never a silent skip: a dispatch
/// without the header would only travel on to a guaranteed 403 at the
/// executor's front door, reported as an opaque network failure instead of the
/// missing credential.
fn attach_execution_manager_auth(
    builder: reqwest::RequestBuilder,
) -> Result<reqwest::RequestBuilder, DispatchError> {
    match std::env::var("EXECUTION_MANAGER_TOKEN") {
        Ok(token) if !token.is_empty() => {
            if token.len() < 32 {
                return Err(DispatchError::Configuration(
                    "EXECUTION_MANAGER_TOKEN must contain at least 32 bytes".into(),
                ));
            }
            let mut value = reqwest::header::HeaderValue::from_str(&token).map_err(|_| {
                DispatchError::Configuration("invalid execution manager token".into())
            })?;
            value.set_sensitive(true);
            Ok(builder.header("X-Execution-Manager-Token", value))
        }
        _ => Ok(builder),
    }
}

#[cfg(feature = "pubsub")]
async fn attach_executor_iam_auth(
    builder: reqwest::RequestBuilder,
    executor_url: &str,
) -> Result<reqwest::RequestBuilder, DispatchError> {
    let builder = attach_execution_manager_auth(builder)?;
    if !executor_auth_requires_gcp_id_token(std::env::var(EXECUTOR_AUTH_VAR).ok().as_deref()) {
        return Ok(builder);
    }

    let audience = gcp_id_token::audience_from_executor_url(executor_url)
        .map_err(DispatchError::Configuration)?;
    let token = gcp_id_token::fetch_id_token(&audience)
        .await
        .map_err(DispatchError::Network)?;
    Ok(builder.bearer_auth(token))
}

/// Without the GCP dispatch surface compiled in there is no metadata-server
/// client to mint the token, so a deployment demanding one is refused outright
/// rather than dispatched into a certain 403.
#[cfg(not(feature = "pubsub"))]
async fn attach_executor_iam_auth(
    builder: reqwest::RequestBuilder,
    _executor_url: &str,
) -> Result<reqwest::RequestBuilder, DispatchError> {
    let builder = attach_execution_manager_auth(builder)?;
    if executor_auth_requires_gcp_id_token(std::env::var(EXECUTOR_AUTH_VAR).ok().as_deref()) {
        return Err(DispatchError::Configuration(
            "EXECUTOR_AUTH=gcp_id_token requires the 'pubsub' feature".into(),
        ));
    }
    Ok(builder)
}

/// Environment switch that binds each executor invocation to a tenant-specific
/// Lambda execution environment. Unset means no tenant id is sent at all, which
/// is the only shape a function created without `TenancyConfig` accepts.
#[cfg(any(feature = "lambda", test))]
const LAMBDA_TENANT_ISOLATION_VAR: &str = "LAMBDA_TENANT_ISOLATION";

/// Whether `LAMBDA_TENANT_ISOLATION` asks for per-subject execution
/// environments.
///
/// An unrecognized value is refused rather than read as `false`. The backend
/// parser above can afford to fall back to `http` on a typo because the wrong
/// transport announces itself immediately; this flag cannot, because failing
/// open costs exactly the isolation the operator believes they configured and
/// nothing in a successful invocation reports its absence.
#[cfg(any(feature = "lambda", test))]
fn lambda_tenant_isolation_enabled(raw: Option<&str>) -> Result<bool, String> {
    let Some(value) = raw.map(str::trim) else {
        return Ok(false);
    };

    match value.to_ascii_lowercase().as_str() {
        "" | "off" | "false" | "0" | "none" | "disabled" => Ok(false),
        "sub" | "user" | "user_id" | "true" | "1" | "on" | "enabled" => Ok(true),
        other => Err(format!(
            "{LAMBDA_TENANT_ISOLATION_VAR}={other:?} is not a recognized value; use `sub` to \
             give every subject its own execution environment, or `off` to disable"
        )),
    }
}

/// The parsed flag, resolved once.
///
/// The environment cannot change under a running process, and `std::env::var`
/// takes a process-wide lock and allocates on every read, so the parse is
/// memoized rather than repeated per dispatch. A rejected value is cached as
/// the error string and re-reported on every attempt, which keeps a
/// misconfigured deployment failing consistently instead of only on the first
/// invocation.
#[cfg(feature = "lambda")]
static LAMBDA_TENANT_ISOLATION: std::sync::LazyLock<Result<bool, String>> =
    std::sync::LazyLock::new(|| {
        lambda_tenant_isolation_enabled(std::env::var(LAMBDA_TENANT_ISOLATION_VAR).ok().as_deref())
    });

/// Render an AWS SDK failure with its full source chain.
///
/// `SdkError`'s own `Display` prints the bare string `"service error"` — the
/// modelled exception, the status and the message all hang off `source()`.
/// A tenancy mismatch arrives as `InvalidParameterValueException`, so without
/// the chain an operator whose executor function predates `TenancyConfig` reads
/// `Lambda error: service error` and has nothing to act on. AWS reports the
/// mismatch identically in both directions and does not publish the message
/// text, so the tenancy hint is appended from local state rather than parsed
/// out of the response.
#[cfg(feature = "lambda")]
fn lambda_dispatch_error<E: std::error::Error>(error: E, tenant_isolated: bool) -> DispatchError {
    let rendered = aws_sdk_lambda::error::DisplayErrorContext(error).to_string();
    if !tenant_isolated {
        return DispatchError::Lambda(rendered);
    }

    DispatchError::Lambda(format!(
        "{rendered} — {LAMBDA_TENANT_ISOLATION_VAR} is enabled, so the executor function must \
         have been created with TenancyConfig.TenantIsolationMode=PER_TENANT; that property is \
         create-only and cannot be added to an existing function"
    ))
}

/// One event of a streaming invocation as the next chunk; `None` ends the
/// stream. The flag says whether the receiver may be polled again.
#[cfg(feature = "lambda")]
fn lambda_stream_chunk<E: std::fmt::Display>(
    event: Result<Option<aws_sdk_lambda::types::InvokeWithResponseStreamResponseEvent>, E>,
) -> Option<(StreamChunk, bool)> {
    use aws_sdk_lambda::types::InvokeWithResponseStreamResponseEvent as Event;

    match event {
        Ok(Some(Event::PayloadChunk(chunk))) => Some((
            Ok(chunk
                .payload
                .map(|payload| bytes::Bytes::from(payload.into_inner()))
                .unwrap_or_default()),
            true,
        )),
        Ok(Some(Event::InvokeComplete(complete))) => {
            lambda_invoke_complete_error(&complete).map(|error| (Err(error), false))
        }
        Ok(Some(_)) => Some((Ok(bytes::Bytes::new()), true)),
        Ok(None) => None,
        Err(error) => Some((Err(DispatchError::Lambda(error.to_string())), false)),
    }
}

/// A streaming invocation ends with `InvokeComplete`; when it carries an
/// `error_code` the executor died mid-run (e.g. `Runtime.OutOfMemory`) and
/// never sent its `completed` event. `error_details` stays out: the message
/// reaches page viewers, and the details are in the executor's CloudWatch log.
#[cfg(feature = "lambda")]
fn lambda_invoke_complete_error(
    complete: &aws_sdk_lambda::types::InvokeWithResponseStreamCompleteEvent,
) -> Option<DispatchError> {
    let code = complete.error_code()?;
    let cause = match code {
        "Runtime.OutOfMemory" => "the run exceeded the executor's memory limit",
        "Sandbox.Timedout" => "the run exceeded the executor's time limit",
        _ => "the executor stopped before the run completed",
    };
    Some(DispatchError::ExecutorFailed(format!("{cause} ({code})")))
}

/// The eight NUL bytes `lambda_http` writes between the metadata prelude and
/// the body of an `application/vnd.awslambda.http-integration-response`
/// streaming response.
#[cfg(any(feature = "lambda", test))]
pub(crate) const LAMBDA_PRELUDE_SEPARATOR: [u8; 8] = [0; 8];

/// A real prelude is a small JSON object (status, headers, cookies). Anything
/// still unterminated past this many bytes is body data, not a prelude.
#[cfg(any(feature = "lambda", test))]
const LAMBDA_PRELUDE_MAX_BYTES: usize = 64 * 1024;

/// How much of a rejected response's body is quoted in the dispatch error.
#[cfg(any(feature = "lambda", test))]
const LAMBDA_PRELUDE_ERROR_BODY_CAP: usize = 4 * 1024;

#[cfg(any(feature = "lambda", test))]
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum LambdaPreludeScan {
    /// More bytes are needed to decide.
    Incomplete,
    /// The bytes are not the http-integration-response format.
    Absent,
    /// A complete metadata prelude; the body starts at `body_offset`.
    Complete { status: u16, body_offset: usize },
}

#[cfg(any(feature = "lambda", test))]
pub(crate) fn scan_lambda_http_prelude(buffer: &[u8]) -> LambdaPreludeScan {
    let Some(first) = buffer.first() else {
        return LambdaPreludeScan::Incomplete;
    };
    if *first != b'{' {
        return LambdaPreludeScan::Absent;
    }
    let Some(position) = buffer
        .windows(LAMBDA_PRELUDE_SEPARATOR.len())
        .position(|window| window == LAMBDA_PRELUDE_SEPARATOR)
    else {
        return if buffer.len() > LAMBDA_PRELUDE_MAX_BYTES {
            LambdaPreludeScan::Absent
        } else {
            LambdaPreludeScan::Incomplete
        };
    };
    let status = serde_json::from_slice::<serde_json::Value>(&buffer[..position])
        .ok()
        .and_then(|prelude| prelude.get("statusCode")?.as_u64())
        .and_then(|status| u16::try_from(status).ok());
    match status {
        Some(status) => LambdaPreludeScan::Complete {
            status,
            body_offset: position + LAMBDA_PRELUDE_SEPARATOR.len(),
        },
        None => LambdaPreludeScan::Absent,
    }
}

/// Read the `lambda_http` streaming metadata prelude off the head of a raw
/// `InvokeWithResponseStream` payload before handing the stream to a proxy.
///
/// The executor's router answers a pre-stream rejection (invalid claims,
/// unknown route) as a non-2xx prelude on an otherwise successful invocation,
/// which no transport error surfaces. Turn that into a [`DispatchError`] so
/// callers mark the run failed — the same contract the HTTP transport has for
/// a non-2xx response. A 2xx prelude is stripped and the body streams through
/// unchanged; bytes that are not that format pass through untouched.
#[cfg(any(feature = "lambda", test))]
async fn confirm_lambda_stream_prelude(
    mut stream: ByteStream,
) -> Result<ByteStream, DispatchError> {
    use futures::StreamExt;

    let mut buffered: Vec<u8> = Vec::new();
    loop {
        match scan_lambda_http_prelude(&buffered) {
            LambdaPreludeScan::Complete {
                status,
                body_offset,
            } => {
                let remainder = bytes::Bytes::copy_from_slice(&buffered[body_offset..]);
                if (200..300).contains(&status) {
                    let head =
                        futures::stream::iter((!remainder.is_empty()).then_some(Ok(remainder)));
                    return Ok(Box::pin(head.chain(stream)));
                }
                let mut body = remainder.to_vec();
                while body.len() < LAMBDA_PRELUDE_ERROR_BODY_CAP {
                    match stream.next().await {
                        Some(Ok(bytes)) => body.extend_from_slice(&bytes),
                        _ => break,
                    }
                }
                body.truncate(LAMBDA_PRELUDE_ERROR_BODY_CAP);
                let body = String::from_utf8_lossy(&body);
                let message = format!(
                    "executor rejected the run before streaming: HTTP {status}: {}",
                    body.trim()
                );
                return Err(if (400..500).contains(&status) {
                    DispatchError::Rejected(message)
                } else {
                    DispatchError::Lambda(message)
                });
            }
            LambdaPreludeScan::Absent => {
                let head = bytes::Bytes::from(buffered);
                let head = futures::stream::iter((!head.is_empty()).then_some(Ok(head)));
                return Ok(Box::pin(head.chain(stream)));
            }
            LambdaPreludeScan::Incomplete => match stream.next().await {
                Some(Ok(bytes)) => buffered.extend_from_slice(&bytes),
                Some(Err(error)) => return Err(error),
                None => {
                    // The stream ended before a complete prelude, so these
                    // bytes are not the integration-response format. The
                    // source is exhausted and must not be polled again.
                    let head = bytes::Bytes::from(buffered);
                    let head = futures::stream::iter((!head.is_empty()).then_some(Ok(head)));
                    return Ok(Box::pin(head));
                }
            },
        }
    }
}

/// Wrap executor payload in API Gateway v2 HTTP event format.
/// This is required when invoking Lambda functions that use `lambda_http`
/// (which expects API Gateway / Function URL event structure) via direct
/// Lambda SDK invocation rather than HTTP.
#[cfg(feature = "lambda")]
fn wrap_as_apigw_v2_event(path: &str, body: serde_json::Value) -> serde_json::Value {
    use hyper::http::{HeaderMap, header::CONTENT_TYPE};

    let mut headers = HeaderMap::new();
    headers.insert(CONTENT_TYPE, "application/json".parse().unwrap());
    apigw_v2_event(
        path,
        &serde_json::to_vec(&body).unwrap_or_default(),
        headers,
    )
}

/// A `POST` of `body` to `path` with `headers`, as the API Gateway v2 event `lambda_http`
/// turns back into an HTTP request.
#[cfg(feature = "lambda")]
pub(crate) fn apigw_v2_event(
    path: &str,
    body: &[u8],
    headers: hyper::http::HeaderMap,
) -> serde_json::Value {
    use aws_lambda_events::apigw::{
        ApiGatewayV2httpRequest, ApiGatewayV2httpRequestContext,
        ApiGatewayV2httpRequestContextHttpDescription,
    };
    use hyper::http::Method;

    let body_base64 = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, body);

    let now = chrono::Utc::now();

    // Build the HTTP description for request context
    let mut http_desc = ApiGatewayV2httpRequestContextHttpDescription::default();
    http_desc.method = Method::POST;
    http_desc.path = Some(path.to_string());
    http_desc.protocol = Some("HTTP/1.1".to_string());
    http_desc.source_ip = Some("127.0.0.1".to_string());
    http_desc.user_agent = Some("flow-like-api/1.0".to_string());

    // Build the request context
    let mut request_context = ApiGatewayV2httpRequestContext::default();
    request_context.account_id = Some("anonymous".to_string());
    request_context.apiid = Some(DIRECT_LAMBDA_INVOKE_API_ID.to_string());
    request_context.domain_name = Some("lambda.internal".to_string());
    request_context.domain_prefix = Some(DIRECT_LAMBDA_INVOKE_API_ID.to_string());
    request_context.http = http_desc;
    request_context.request_id = Some(flow_like_types::create_id());
    request_context.route_key = Some("$default".to_string());
    request_context.stage = Some("$default".to_string());
    request_context.time = Some(now.format("%d/%b/%Y:%H:%M:%S %z").to_string());
    request_context.time_epoch = now.timestamp_millis();

    // Build the full request
    let mut request = ApiGatewayV2httpRequest::default();
    request.version = Some("2.0".to_string());
    request.route_key = Some("$default".to_string());
    request.raw_path = Some(path.to_string());
    request.raw_query_string = Some(String::new());
    request.headers = headers;
    request.request_context = request_context;
    request.body = Some(body_base64);
    request.is_base64_encoded = true;

    serde_json::to_value(&request).expect("Failed to serialize API Gateway event")
}

/// Passwordless Google Cloud Pub/Sub publishing for queue-backed workloads.
///
/// This module intentionally supports only the workload identity the metadata
/// server hands out. Service account key JSON, `gcloud` cached tokens, emulator
/// hosts and API endpoint overrides are all refused on the production API path:
/// the only thing that authenticates a publish is an OAuth2 token minted for
/// the service account bound to the running revision, and IAM on the topic —
/// `roles/pubsub.publisher`, granted on the execution topic alone — is what
/// bounds what that token can do, not the OAuth scope it carries.
///
/// Pub/Sub's only Rust client is a generated SDK this crate does not otherwise
/// link, so the single `projects.topics.publish` call is issued directly
/// against the documented REST contract, in the same style as the `Put Message`
/// call in `crate::storage_queue`.
#[cfg(feature = "pubsub")]
pub(crate) mod pubsub {
    use base64::{Engine, engine::general_purpose::STANDARD as BASE64_STANDARD};
    use serde::{Deserialize, Serialize};
    use std::sync::OnceLock;
    use std::time::Duration;

    /// Publish endpoint. Deliberately a constant with no environment override:
    /// a deployment behind VPC Service Controls reaches Pub/Sub by resolving
    /// this hostname to the `restricted.googleapis.com` VIP through a private
    /// DNS zone, so the redirection already happens below this code. An
    /// override could therefore only ever serve to point a live service-account
    /// token at a host Google does not operate.
    const PUBSUB_ENDPOINT: &str = "https://pubsub.googleapis.com";

    /// Hard ceiling on the pre-base64 message body. Pub/Sub caps a publish
    /// request at 10 MB and the REST transport carries `data` base64-encoded
    /// inside a JSON document, which expands 3:4, so 7_500_000 bytes is the
    /// largest body that can still be published over this API. Exceeding it is
    /// a caller bug: anything at or above [`CLAIM_CHECK_THRESHOLD_BYTES`] must
    /// already have been staged to Cloud Storage and replaced by a claim-check
    /// reference.
    const MAX_MESSAGE_DATA_BYTES: usize = 10_000_000 * 3 / 4;
    /// Envelopes at or above this size are written to Cloud Storage and
    /// replaced by a claim-check reference instead of being inlined.
    ///
    /// Unlike the Azure threshold this is *not* derived from the wire limit —
    /// 7.5 MB is two orders of magnitude above any real payload. It is derived
    /// from retention fan-out: a published message is held by the subscription
    /// for its whole retention window, copied to the dead-letter topic once the
    /// delivery attempts are exhausted, and copied a third time by the sink
    /// that gives the dead-letter topic an evidence window longer than Pub/Sub
    /// can hold on its own. An inlined body is therefore stored several times
    /// over, for days, in places with no lifecycle rule of their own. 256 KiB
    /// sits roughly an order of magnitude above the measured 8-40 KiB execution
    /// envelope, so every ordinary dispatch keeps the single-hop inline path
    /// and only genuine outliers pay for the staging round trip.
    pub(crate) const CLAIM_CHECK_THRESHOLD_BYTES: usize = 256 * 1024;
    /// Lifetime of the signed URL a claim-check message points at.
    ///
    /// Seven days is the **maximum** a GCS V4 signature accepts, not a chosen
    /// margin, and it is the one place this path is tighter than the queue it
    /// mirrors: on Queue Storage the signature outlives the message TTL by six
    /// hours, here it can at best equal the broker's own ceiling. The
    /// deployment must therefore keep the execution subscription's
    /// `message_retention_duration` below seven days. If it does not, a message
    /// first delivered at the very end of its retention window points at an
    /// expired URL — which fails closed, because the fetch is refused and the
    /// worker dead-letters the job rather than executing a truncated payload.
    pub(crate) const CLAIM_CHECK_URL_TTL: Duration = Duration::from_secs(7 * 86_400);

    /// Envelope version understood by the queue worker. Pub/Sub mints its own
    /// `messageId` and its attributes are an unauthenticated side channel, so
    /// the job identity the worker checks the resolved payload against has to
    /// travel inside the body.
    const ENVELOPE_VERSION: u8 = 1;

    pub(crate) const WORKLOAD_EXECUTION: &str = "execution";
    pub(crate) const WORKLOAD_COMPILATION: &str = "compilation";
    /// Fed by Cloud Storage notifications in the deployment; the API never
    /// publishes into these topics today, but the worker accepts the names and
    /// a future re-enqueue path must not be rejected here.
    pub(crate) const WORKLOAD_FILE_TRACKING: &str = "file-tracking";
    pub(crate) const WORKLOAD_MEDIA_TRANSFORMATION: &str = "media-transformation";
    const SUPPORTED_WORKLOADS: [&str; 4] = [
        WORKLOAD_EXECUTION,
        WORKLOAD_COMPILATION,
        WORKLOAD_FILE_TRACKING,
        WORKLOAD_MEDIA_TRANSFORMATION,
    ];

    /// Metadata-server endpoint that mints an OAuth2 token for the service
    /// account bound to the running Cloud Run revision, GCE instance or GKE pod.
    const METADATA_TOKEN_PATH: &str = "/computeMetadata/v1/instance/service-accounts/default/token";
    const DEFAULT_METADATA_HOST: &str = "metadata.google.internal";
    const DEFAULT_METADATA_IP: &str = "169.254.169.254";
    const METADATA_FLAVOR_HEADER: &str = "Metadata-Flavor";
    const METADATA_FLAVOR_VALUE: &str = "Google";
    /// Narrow on purpose. Cloud Run hands out a `cloud-platform` token by
    /// default, which would open Secret Manager, GCS and Cloud SQL to anything
    /// that got hold of a copy; this token's only consumer is the Pub/Sub
    /// publish, so the publish scope alone is all it ever needs.
    const PUBSUB_SCOPE: &str = "https://www.googleapis.com/auth/pubsub";
    /// The narrowing request, and the fallback that keeps dispatch alive if the
    /// platform refuses it. `?scopes=` alone is silently ignored — the metadata
    /// server honours it only alongside `enforce_scopes=true` — and requesting
    /// non-default scopes is in turn reported not to work under GKE Workload
    /// Identity, so a rejected narrow request retries unnarrowed against the same
    /// authority instead of costing the dispatch.
    const NARROWED_TOKEN_QUERY: &[(&str, &str)] =
        &[("scopes", PUBSUB_SCOPE), ("enforce_scopes", "true")];
    const UNNARROWED_TOKEN_QUERY: &[(&str, &str)] = &[];
    /// A cached token is only reused while this much life remains. A publish
    /// that starts just before expiry and is rejected mid-flight leaves the
    /// worst of both states behind: the payload has already been staged to
    /// Cloud Storage but no message references it, so the object is an orphan
    /// and the run never starts. Five minutes is far more than a publish needs
    /// and costs nothing.
    const METADATA_TOKEN_MIN_LIFETIME_SECONDS: i64 = 5 * 60;
    /// Ceiling on cache residency. Metadata tokens live ~1h and the metadata
    /// server refreshes its own copy near the end of that window; re-asking
    /// every ten minutes keeps this process close to a full-lifetime token
    /// without turning every dispatch into a metadata round trip.
    const METADATA_TOKEN_CACHE_TTL_SECONDS: u64 = 10 * 60;
    pub(super) const METADATA_CONNECT_TIMEOUT_SECONDS: u64 = 3;
    pub(super) const METADATA_REQUEST_TIMEOUT_SECONDS: u64 = 10;

    const MAX_ERROR_BODY_BYTES: usize = 2_048;
    /// Settings that would move this publish off the metadata identity or off
    /// Google's own endpoint.
    ///
    /// `PUBSUB_EMULATOR_HOST` cannot redirect this module — the endpoint above
    /// is a constant — but its presence means something else in the same
    /// environment is pointed at an emulator. The API would then publish to the
    /// real topic while a worker read from a local one, and every dispatched
    /// job would silently disappear. Refusing the dispatch is the only way that
    /// misconfiguration ever surfaces. The rest are keys and pre-minted tokens:
    /// accepting them would let an operator quietly downgrade a keyless
    /// deployment to a long-lived credential without the deployment noticing.
    const FORBIDDEN_CREDENTIAL_SETTINGS: &[&str] = &[
        "PUBSUB_EMULATOR_HOST",
        "CLOUDSDK_API_ENDPOINT_OVERRIDES_PUBSUB",
        "GOOGLE_APPLICATION_CREDENTIALS",
        "GOOGLE_APPLICATION_CREDENTIALS_JSON",
        "GOOGLE_CREDENTIALS",
        "CLOUDSDK_AUTH_ACCESS_TOKEN",
        "GOOGLE_OAUTH_ACCESS_TOKEN",
    ];

    static PUBSUB_HTTP_CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    static METADATA_TOKENS: OnceLock<moka::sync::Cache<String, CachedMetadataToken>> =
        OnceLock::new();

    #[derive(Clone)]
    struct CachedMetadataToken {
        token: String,
        expires_at: chrono::DateTime<chrono::Utc>,
    }

    /// Body of every message this API publishes to a work topic.
    ///
    /// `payload` is byte-for-byte what the broker body used to be: the untagged
    /// inline job object or the `{"remote_url": "..."}` claim-check reference. The
    /// shape is identical to the Queue Storage envelope on purpose — one worker
    /// parser serves both clouds.
    #[derive(Serialize)]
    struct MessageEnvelope<'a, T: Serialize> {
        v: u8,
        job_id: &'a str,
        correlation_id: &'a str,
        workload: &'a str,
        payload: &'a T,
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct PublishResponse {
        #[serde(default)]
        message_ids: Vec<String>,
    }

    /// Byte cost of wrapping a payload in [`MessageEnvelope`], excluding the
    /// payload itself. `serde_json` emits the payload verbatim inside the
    /// envelope, so adding this to the serialized payload length is exact.
    fn envelope_overhead_bytes(job_id: &str, correlation_id: &str, workload: &str) -> usize {
        serde_json::to_vec(&MessageEnvelope {
            v: ENVELOPE_VERSION,
            job_id,
            correlation_id,
            workload,
            payload: &(),
        })
        .map(|bytes| bytes.len().saturating_sub("null".len()))
        .unwrap_or(0)
    }

    /// Whether a payload of `payload_bytes` must be staged to Cloud Storage
    /// instead of being inlined. The threshold applies to the enveloped
    /// message, not to the bare payload, because the envelope is what the
    /// broker retains.
    pub(crate) fn requires_claim_check(
        payload_bytes: usize,
        job_id: &str,
        correlation_id: &str,
        workload: &str,
    ) -> bool {
        payload_bytes.saturating_add(envelope_overhead_bytes(job_id, correlation_id, workload))
            >= CLAIM_CHECK_THRESHOLD_BYTES
    }

    pub(crate) async fn send_json<T: Serialize>(
        project_id: &str,
        topic: &str,
        job_id: &str,
        correlation_id: &str,
        workload: &str,
        payload: &T,
    ) -> Result<(), String> {
        reject_secret_credentials()?;
        let topic_resource = resolve_topic_resource(project_id, topic)?;
        validate_workload(workload)?;
        validate_identifier("job ID", job_id)?;
        validate_identifier("correlation ID", correlation_id)?;

        let body = serde_json::to_vec(&MessageEnvelope {
            v: ENVELOPE_VERSION,
            job_id,
            correlation_id,
            workload,
            payload,
        })
        .map_err(|error| format!("failed to serialize Pub/Sub message: {error}"))?;
        if body.len() > MAX_MESSAGE_DATA_BYTES {
            return Err(format!(
                "Pub/Sub message is {} bytes, above the {MAX_MESSAGE_DATA_BYTES} byte ceiling; bodies of {CLAIM_CHECK_THRESHOLD_BYTES} bytes or more should have been staged to Cloud Storage and sent as a claim-check reference",
                body.len()
            ));
        }

        let request_body = serde_json::json!({
            "messages": [{
                // `data` is proto3 `bytes` and the proto3 JSON mapping encodes
                // bytes as base64. This is the wire format rather than a
                // defensive choice, and it is why the size budget above is
                // computed against a 3:4 expansion of the request limit.
                "data": BASE64_STANDARD.encode(&body),
                // Attributes mirror the envelope's routing fields so a
                // subscription filter can route without decoding the body.
                // Filters are fixed when the subscription is created and can
                // only read attributes, so a message published without them
                // could never be matched by a filter added later. The body
                // stays authoritative: attributes are an unauthenticated side
                // channel capped at 1 KiB per value and are not part of the
                // versioned contract the worker validates.
                "attributes": {
                    "v": ENVELOPE_VERSION.to_string(),
                    "job_id": job_id,
                    "correlation_id": correlation_id,
                    "workload": workload
                }
                // No `orderingKey`. The SQS arm sets a message group per app
                // because FIFO queues demand one; the work topics are created
                // with message ordering disabled precisely so executions fan
                // out across workers. A key on an unordered topic buys nothing
                // today and would queue every execution of one app behind its
                // predecessor the moment ordering were switched on.
            }]
        });

        let token = fetch_metadata_token().await?;

        let response = pubsub_http_client()?
            .post(format!("{PUBSUB_ENDPOINT}/v1/{topic_resource}:publish"))
            .bearer_auth(&token)
            .json(&request_body)
            .send()
            .await
            .map_err(|error| format!("failed to publish Pub/Sub message: {error}"))?;

        let status = response.status();
        if !status.is_success() {
            let body = response.bytes().await.unwrap_or_default();
            let body = String::from_utf8_lossy(&body[..body.len().min(MAX_ERROR_BODY_BYTES)]);
            return Err(format!(
                "Pub/Sub rejected the publish to {topic_resource} with HTTP {status}: {body}"
            ));
        }

        // A success status carrying no message ID means the broker accepted the
        // request but persisted nothing. Reporting that as queued would hand
        // the caller a job ID no subscriber will ever see, and the run would
        // sit in `Running` until it aged out instead of failing at dispatch.
        let published: PublishResponse = response
            .json()
            .await
            .map_err(|error| format!("invalid Pub/Sub publish response: {error}"))?;
        if published.message_ids.is_empty() {
            return Err(format!(
                "Pub/Sub accepted the publish to {topic_resource} without returning a message ID"
            ));
        }

        Ok(())
    }

    fn pubsub_http_client() -> Result<&'static reqwest::Client, String> {
        if let Some(client) = PUBSUB_HTTP_CLIENT.get() {
            return Ok(client);
        }
        // `no_proxy` is load-bearing, not tidiness: this request carries a live
        // token for the workload's service account, and an ambient HTTPS_PROXY
        // would route it through a third party — one trusted enough to
        // terminate TLS would read the token outright. GCP deployments reach
        // the Google APIs over Private Google Access, never an egress proxy, so
        // no legitimate configuration is closed off here.
        let client = reqwest::Client::builder()
            .https_only(true)
            .no_proxy()
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(30))
            .pool_idle_timeout(Duration::from_secs(90))
            .user_agent(concat!("flow-like/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|error| format!("failed to construct Pub/Sub client: {error}"))?;
        let _ = PUBSUB_HTTP_CLIENT.set(client);
        PUBSUB_HTTP_CLIENT
            .get()
            .ok_or_else(|| "failed to initialize Pub/Sub client".to_string())
    }

    /// Metadata authorities to try, in order: hostname first, link-local IP
    /// second.
    ///
    /// Mirrors object_store's `InstanceCredentialProvider` — including the
    /// `GCE_METADATA_*` overrides — so the token this module publishes with and
    /// the token object_store signs staging URLs with come from the same
    /// server. A deployment that redirected one and not the other would quietly
    /// run on two different identities, and the claim-check URL would be signed
    /// by a principal the topic grant knows nothing about. The IP fallback
    /// exists because metadata access must survive a pod with no working DNS;
    /// the hostname is unresolvable long before the address is unreachable.
    pub(super) fn metadata_authorities() -> [String; 2] {
        let non_empty = |value: String| {
            let value = value.trim().to_string();
            (!value.is_empty()).then_some(value)
        };

        let host = std::env::var("GCE_METADATA_HOST")
            .or_else(|_| std::env::var("GCE_METADATA_ROOT"))
            .ok()
            .and_then(non_empty)
            .unwrap_or_else(|| DEFAULT_METADATA_HOST.to_string());
        let ip = std::env::var("GCE_METADATA_IP")
            .ok()
            .and_then(non_empty)
            .unwrap_or_else(|| DEFAULT_METADATA_IP.to_string());

        [host, ip]
    }

    /// Fetch an OAuth2 access token for the workload's own service account from
    /// the GCE/Cloud Run metadata server.
    ///
    /// The token is requested narrowed to the Pub/Sub scope, falling back to the
    /// platform default when the metadata server refuses to downscope — see
    /// `NARROWED_TOKEN_QUERY`. Narrowing is a second line of defence only: the
    /// restriction that always holds is IAM, where the API's service account
    /// holds `roles/pubsub.publisher` on the work topics and nothing else, which
    /// the broker enforces server-side on every publish.
    ///
    /// This duplicates the token source in `credentials::gcp_credentials`
    /// deliberately. `pubsub` is a transport feature and must compile without
    /// `gcp`, which is the scoped-credential surface; sharing the helper would
    /// couple a deployment that only publishes jobs to the RS256 assertion
    /// signing and STS downscoping it never performs. The two caches are
    /// independent, so a process running both pays at most one extra metadata
    /// round trip every ten minutes.
    async fn fetch_metadata_token() -> Result<String, String> {
        let [host, ip] = metadata_authorities();

        let cache = METADATA_TOKENS.get_or_init(|| {
            moka::sync::Cache::builder()
                .max_capacity(4)
                .time_to_live(Duration::from_secs(METADATA_TOKEN_CACHE_TTL_SECONDS))
                .build()
        });

        // The moka TTL is a ceiling, not the truth — the metadata server decides
        // the real lifetime. Re-checking the advertised expiry keeps a
        // nearly-dead token out of a publish. A freshly fetched short token is
        // still used: the metadata server refreshes on its own schedule and
        // rejecting one here would turn a narrow window into a hard outage.
        if let Some(cached) = cache.get(&host)
            && cached.expires_at - chrono::Utc::now()
                > chrono::Duration::seconds(METADATA_TOKEN_MIN_LIFETIME_SECONDS)
        {
            return Ok(cached.token);
        }

        // `no_proxy` again, for the same reason as the publish client, plus one
        // more: the metadata server is link-local and unroutable, so there is
        // never a legitimate proxy for it. HTTPS is likewise absent by design —
        // the endpoint is plain HTTP on an address only the hypervisor can
        // answer for, which is why `https_only` is not set here as it is above.
        //
        // Redirects are refused because the only correct responder for this
        // request is the link-local address itself: a 3xx pointing elsewhere is
        // either a misconfiguration or an attempt to hand this process a token
        // from a server it does not trust.
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(METADATA_CONNECT_TIMEOUT_SECONDS))
            .timeout(Duration::from_secs(METADATA_REQUEST_TIMEOUT_SECONDS))
            .build()
            .map_err(|error| format!("failed to construct GCP metadata client: {error}"))?;

        #[derive(Deserialize)]
        struct MetadataTokenResponse {
            access_token: String,
            expires_in: i64,
        }

        let mut last_error: Option<String> = None;
        for authority in [host.as_str(), ip.as_str()] {
            for query in [NARROWED_TOKEN_QUERY, UNNARROWED_TOKEN_QUERY] {
                let narrowed = !query.is_empty();

                // `Metadata-Flavor: Google` is the SSRF guard, not a formality:
                // the metadata server rejects any request that omits it, so a
                // confused proxy or a redirect-following client cannot be steered
                // into reading the token on an attacker's behalf. The response
                // echo is only logged, not required — see the check below.
                let response = client
                    .get(format!("http://{}{}", authority, METADATA_TOKEN_PATH))
                    .header(METADATA_FLAVOR_HEADER, METADATA_FLAVOR_VALUE)
                    .query(query)
                    .send()
                    .await;

                let response = match response {
                    Ok(response) => response,
                    Err(error) => {
                        last_error = Some(format!(
                            "GCP metadata token request to {authority} failed: {error}"
                        ));
                        // The authority did not answer at all, so the fallback
                        // query would fail identically. Try the next authority.
                        break;
                    }
                };

                let status = response.status();
                let flavor_echoed = response
                    .headers()
                    .get(METADATA_FLAVOR_HEADER)
                    .and_then(|value| value.to_str().ok())
                    .is_some_and(|value| value.eq_ignore_ascii_case(METADATA_FLAVOR_VALUE));

                if !status.is_success() {
                    let body = response.text().await.unwrap_or_default();
                    last_error = Some(format!(
                        "GCP metadata server at {authority} returned HTTP {status}: {body}"
                    ));
                    if narrowed {
                        tracing::warn!(
                            authority,
                            %status,
                            "GCP metadata server rejected the scope-narrowed token request; retrying without scope enforcement"
                        );
                        continue;
                    }
                    break;
                }

                // Warned about, never enforced — see the matching note in
                // `credentials::gcp_credentials`. Google documents this header as
                // a request requirement only; `google-auth` checks it in `ping()`
                // and not on token fetches, object_store never checks it, and GKE
                // has been reported serving token responses without it.
                if !flavor_echoed {
                    tracing::warn!(
                        authority,
                        "GCP metadata token response omitted {METADATA_FLAVOR_HEADER}: {METADATA_FLAVOR_VALUE}"
                    );
                }

                // A malformed body falls through to the next authority rather
                // than aborting: the hostname answering with junk is exactly the
                // broken-DNS case the link-local address exists to survive.
                let token: MetadataTokenResponse = match response.json().await {
                    Ok(token) => token,
                    Err(error) => {
                        last_error = Some(format!(
                            "invalid GCP metadata token response from {authority}: {error}"
                        ));
                        break;
                    }
                };

                // The metadata token response carries no `scope` field, so a
                // platform that ignores the narrowing rather than rejecting it is
                // indistinguishable from one that honoured it. This warning marks
                // the case we can actually detect: the request we sent was wide.
                if !narrowed {
                    tracing::warn!(
                        authority,
                        "publishing with an unnarrowed GCP metadata token; it carries the runtime service account's full scope"
                    );
                }

                // Clamped because `chrono::Duration::seconds` panics on an absurd
                // input and this runs inside a request handler. Clamping low
                // degrades to "never serve from cache", which is correct rather
                // than merely safe.
                let lifetime = chrono::Duration::seconds(token.expires_in.clamp(0, 24 * 60 * 60));
                cache.insert(
                    host.clone(),
                    CachedMetadataToken {
                        token: token.access_token.clone(),
                        expires_at: chrono::Utc::now() + lifetime,
                    },
                );

                return Ok(token.access_token);
            }
        }

        Err(last_error.unwrap_or_else(|| {
            format!(
                "no GCP credentials available for Pub/Sub: the metadata server was unreachable at \
                 {host} and {ip}. Bind a runtime service account with roles/pubsub.publisher to \
                 the Cloud Run revision."
            )
        }))
    }

    fn reject_secret_credentials() -> Result<(), String> {
        for variable in FORBIDDEN_CREDENTIAL_SETTINGS {
            if std::env::var(variable)
                .ok()
                .is_some_and(|value| !value.trim().is_empty())
            {
                return Err(format!(
                    "{variable} is forbidden for Pub/Sub; use the runtime service account bound to the workload"
                ));
            }
        }
        Ok(())
    }

    /// Resolve the configured topic into the `projects/<p>/topics/<t>` resource
    /// name the publish URL is built from.
    ///
    /// The deployment emits the fully qualified form, but a bare topic ID is
    /// accepted so a hand-assembled environment does not have to repeat the
    /// project. When the topic is qualified the project is compared rather than
    /// ignored: a topic name left behind by another project would otherwise
    /// publish jobs the local workers never subscribe to, and the run would sit
    /// in `Running` until it aged out instead of failing at dispatch.
    fn resolve_topic_resource(project_id: &str, topic: &str) -> Result<String, String> {
        let project_id = project_id.trim();
        let topic = topic.trim();

        if let Some(rest) = topic.strip_prefix("projects/") {
            let (topic_project, topic_id) = rest.split_once("/topics/").ok_or_else(|| {
                format!(
                    "Pub/Sub topic '{topic}' is not a projects/<project>/topics/<topic> resource name"
                )
            })?;
            validate_project_id(topic_project)?;
            validate_topic_id(topic_id)?;
            if !project_id.is_empty() && project_id != topic_project {
                return Err(format!(
                    "Pub/Sub topic names project '{topic_project}' but the workload is configured for project '{project_id}'"
                ));
            }
            return Ok(format!("projects/{topic_project}/topics/{topic_id}"));
        }

        validate_project_id(project_id)?;
        validate_topic_id(topic)?;
        Ok(format!("projects/{project_id}/topics/{topic}"))
    }

    fn validate_project_id(value: &str) -> Result<(), String> {
        let bytes = value.as_bytes();
        let valid = (6..=30).contains(&value.len())
            && bytes.first().is_some_and(u8::is_ascii_lowercase)
            && bytes
                .last()
                .is_some_and(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
            && bytes
                .iter()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || *byte == b'-');
        if !valid {
            return Err(format!(
                "GCP project ID '{value}' is invalid; expected 6-30 characters of [a-z0-9-] starting with a letter"
            ));
        }
        Ok(())
    }

    fn validate_topic_id(value: &str) -> Result<(), String> {
        // Pub/Sub also accepts `%` and `+` in a topic ID, and both change
        // meaning inside a URL path segment — `%` opens an escape sequence, so
        // the resource actually published to would differ from the one
        // configured. The deployment never generates either, so they are
        // rejected here instead of being percent-encoded on the way out.
        let valid = (3..=255).contains(&value.len())
            && value
                .as_bytes()
                .first()
                .is_some_and(u8::is_ascii_alphabetic)
            && value.bytes().all(|byte| {
                byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~')
            })
            // `goog` is a reserved prefix Pub/Sub refuses to create, so a topic
            // carrying it cannot be one this deployment owns.
            && !value.to_ascii_lowercase().starts_with("goog");
        if !valid {
            return Err(format!("Pub/Sub topic ID '{value}' is invalid"));
        }
        Ok(())
    }

    fn validate_workload(value: &str) -> Result<(), String> {
        if !SUPPORTED_WORKLOADS.contains(&value) {
            return Err(format!("unsupported Pub/Sub workload '{value}'"));
        }
        Ok(())
    }

    fn validate_identifier(kind: &str, value: &str) -> Result<(), String> {
        if value.is_empty() || value.len() > 128 || value.chars().any(char::is_control) {
            return Err(format!("Pub/Sub message {kind} is invalid"));
        }
        Ok(())
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn bare_topic_ids_resolve_against_the_configured_project() {
            assert_eq!(
                resolve_topic_resource("flow-like-dev", "flow-like-execution").unwrap(),
                "projects/flow-like-dev/topics/flow-like-execution"
            );
        }

        #[test]
        fn qualified_topic_names_are_accepted_unchanged() {
            assert_eq!(
                resolve_topic_resource(
                    "flow-like-dev",
                    "projects/flow-like-dev/topics/flow-like-execution"
                )
                .unwrap(),
                "projects/flow-like-dev/topics/flow-like-execution"
            );
        }

        #[test]
        fn a_topic_from_another_project_is_refused_before_publishing() {
            assert!(
                resolve_topic_resource(
                    "flow-like-dev",
                    "projects/flow-like-prod/topics/flow-like-execution"
                )
                .is_err()
            );
        }

        #[test]
        fn topic_names_are_restricted_to_deployment_generated_names() {
            assert!(validate_topic_id("flow-like-execution").is_ok());
            assert!(validate_topic_id("execution_v2.retry~1").is_ok());
            // Legal Pub/Sub names that are ambiguous inside a URL path.
            assert!(validate_topic_id("exec%2Fution").is_err());
            assert!(validate_topic_id("exec+ution").is_err());
            // Reserved prefix, path separator, leading digit, too short.
            assert!(validate_topic_id("goog-execution").is_err());
            assert!(validate_topic_id("execution/jobs").is_err());
            assert!(validate_topic_id("1execution").is_err());
            assert!(validate_topic_id("ex").is_err());
        }

        #[test]
        fn project_ids_follow_the_documented_google_shape() {
            assert!(validate_project_id("flow-like-dev").is_ok());
            assert!(validate_project_id("Flow-Like-Dev").is_err());
            assert!(validate_project_id("flowlike-").is_err());
            assert!(validate_project_id("1flowlike").is_err());
            assert!(validate_project_id("flow").is_err());
            assert!(validate_project_id("a".repeat(31).as_str()).is_err());
        }

        #[test]
        fn workloads_are_restricted_to_the_deployed_worker_set() {
            assert!(validate_workload(WORKLOAD_EXECUTION).is_ok());
            assert!(validate_workload(WORKLOAD_COMPILATION).is_ok());
            assert!(validate_workload(WORKLOAD_FILE_TRACKING).is_ok());
            assert!(validate_workload(WORKLOAD_MEDIA_TRANSFORMATION).is_ok());
            assert!(validate_workload("file-tracker").is_err());
            assert!(validate_workload("").is_err());
        }

        #[test]
        fn envelope_overhead_matches_the_serialized_envelope() {
            let payload = serde_json::json!({ "remote_url": "https://example.invalid/object" });
            let payload_bytes = serde_json::to_vec(&payload).expect("payload serializes");
            let envelope = serde_json::to_vec(&MessageEnvelope {
                v: ENVELOPE_VERSION,
                job_id: "job-1",
                correlation_id: "app-1",
                workload: WORKLOAD_EXECUTION,
                payload: &payload,
            })
            .expect("envelope serializes");

            assert_eq!(
                envelope.len(),
                payload_bytes.len() + envelope_overhead_bytes("job-1", "app-1", WORKLOAD_EXECUTION)
            );
        }

        #[test]
        fn claim_check_triggers_far_below_the_hard_wire_limit() {
            let overhead = envelope_overhead_bytes("job-1", "app-1", WORKLOAD_EXECUTION);
            assert!(!requires_claim_check(
                CLAIM_CHECK_THRESHOLD_BYTES - overhead - 1,
                "job-1",
                "app-1",
                WORKLOAD_EXECUTION
            ));
            assert!(requires_claim_check(
                CLAIM_CHECK_THRESHOLD_BYTES - overhead,
                "job-1",
                "app-1",
                WORKLOAD_EXECUTION
            ));
            // Every inlined message still leaves room under the publish limit.
            const { assert!(CLAIM_CHECK_THRESHOLD_BYTES < MAX_MESSAGE_DATA_BYTES) };
            assert_eq!(MAX_MESSAGE_DATA_BYTES, 10_000_000 * 3 / 4);
        }

        #[test]
        fn claim_check_url_stays_within_the_gcs_signing_ceiling() {
            // GCS refuses to mint a V4 signature valid for more than seven days,
            // so a longer TTL would fail at signing time rather than at fetch.
            assert!(CLAIM_CHECK_URL_TTL.as_secs() <= 7 * 86_400);
        }
    }
}

/// Google ID tokens for the executor's IAM front door on synchronous dispatch.
///
/// The executor Cloud Run service admits only the API's service account as
/// `roles/run.invoker`, so Cloud Run's front-end rejects any request that does
/// not carry a Google-signed ID token whose `aud` is the service URL. Like the
/// `pubsub` publisher above, the only identity this module will present is the
/// one the metadata server hands out for the running revision — there is no
/// key file path and no endpoint override — which is also why it rides the
/// same `pubsub` feature: that flag is the metadata-server dispatch surface of
/// this file, not the Pub/Sub wire protocol.
#[cfg(feature = "pubsub")]
pub(crate) mod gcp_id_token {
    use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as BASE64_URL_SAFE};
    use std::sync::OnceLock;
    use std::time::Duration;

    use super::pubsub;

    /// Metadata-server endpoint that mints an ID token for the service account
    /// bound to the running revision, signed by Google for the audience passed
    /// in the query string. `format=full` is requested so the token carries
    /// the claims Cloud Run's front-end validates.
    const METADATA_IDENTITY_PATH: &str =
        "/computeMetadata/v1/instance/service-accounts/default/identity";

    /// A cached token is only reused while this much life remains, for the
    /// same reason the Pub/Sub token keeps a margin: a request authenticated
    /// just before expiry can still be rejected mid-flight, and here that
    /// surfaces as a spurious 401 on a dispatch that was authorized moments
    /// earlier.
    const ID_TOKEN_MIN_LIFETIME_SECONDS: i64 = 5 * 60;
    /// Ceiling on cache residency. Google ID tokens live one hour; 45 minutes
    /// keeps a token for most of that life while the min-lifetime check above,
    /// driven by the `exp` the token actually advertises, remains the real
    /// expiry authority.
    const ID_TOKEN_CACHE_TTL_SECONDS: u64 = 45 * 60;

    static ID_TOKENS: OnceLock<moka::sync::Cache<String, CachedIdToken>> = OnceLock::new();

    #[derive(Clone)]
    struct CachedIdToken {
        token: String,
        expires_at: chrono::DateTime<chrono::Utc>,
    }

    /// Derive the token audience from the configured executor URL.
    ///
    /// Cloud Run validates `aud` against the service URL, which is always a
    /// bare origin, so `EXECUTOR_URL` is used exactly as configured when it
    /// carries no path — minus a lone trailing slash, which URL parsing would
    /// report as a path the operator never meant — and is reduced to
    /// `scheme://host[:port]` when it does (the deployment appends `/execute`
    /// paths at request time, but a hand-assembled environment may have baked
    /// one in).
    pub(crate) fn audience_from_executor_url(executor_url: &str) -> Result<String, String> {
        let trimmed = executor_url.trim();
        let parsed = reqwest::Url::parse(trimmed)
            .map_err(|error| format!("EXECUTOR_URL '{trimmed}' is not a valid URL: {error}"))?;
        if !matches!(parsed.scheme(), "http" | "https") {
            return Err(format!(
                "EXECUTOR_URL '{trimmed}' must be an http(s) URL to derive an ID-token audience"
            ));
        }
        let host = parsed
            .host_str()
            .ok_or_else(|| format!("EXECUTOR_URL '{trimmed}' carries no host"))?;

        if matches!(parsed.path(), "" | "/")
            && parsed.query().is_none()
            && parsed.fragment().is_none()
        {
            return Ok(trimmed.trim_end_matches('/').to_string());
        }

        // `Url::port()` is `None` for a scheme-default port, so the origin
        // only names a port the operator wrote explicitly — exactly what a
        // non-Cloud-Run executor behind IAM-style auth would have configured
        // as its audience.
        let mut audience = format!("{}://{}", parsed.scheme(), host);
        if let Some(port) = parsed.port() {
            audience.push_str(&format!(":{port}"));
        }
        Ok(audience)
    }

    /// Fetch a Google-signed ID token for `audience` from the metadata server,
    /// serving from cache while the token's own `exp` leaves enough life.
    ///
    /// An unreachable metadata server is an error the caller must surface, not
    /// a reason to dispatch without the header: the executor's front door
    /// would refuse the request anyway, and the 403 it returns names neither
    /// the missing token nor the reason it could not be minted.
    pub(crate) async fn fetch_id_token(audience: &str) -> Result<String, String> {
        let [host, ip] = pubsub::metadata_authorities();

        let cache = ID_TOKENS.get_or_init(|| {
            moka::sync::Cache::builder()
                .max_capacity(4)
                .time_to_live(Duration::from_secs(ID_TOKEN_CACHE_TTL_SECONDS))
                .build()
        });

        if let Some(cached) = cache.get(audience)
            && cached.expires_at - chrono::Utc::now()
                > chrono::Duration::seconds(ID_TOKEN_MIN_LIFETIME_SECONDS)
        {
            return Ok(cached.token);
        }

        // `no_proxy` and plain HTTP for the same reasons the Pub/Sub token
        // fetch gives: the metadata server is link-local, unroutable and
        // answered only by the hypervisor.
        let client = reqwest::Client::builder()
            .no_proxy()
            .connect_timeout(Duration::from_secs(
                pubsub::METADATA_CONNECT_TIMEOUT_SECONDS,
            ))
            .timeout(Duration::from_secs(
                pubsub::METADATA_REQUEST_TIMEOUT_SECONDS,
            ))
            .build()
            .map_err(|error| format!("failed to construct GCP metadata client: {error}"))?;

        let mut last_error: Option<String> = None;
        for authority in [host.as_str(), ip.as_str()] {
            let response = client
                .get(format!("http://{authority}{METADATA_IDENTITY_PATH}"))
                .query(&[("audience", audience), ("format", "full")])
                .header("Metadata-Flavor", "Google")
                .send()
                .await;

            let response = match response {
                Ok(response) => response,
                Err(error) => {
                    last_error = Some(format!(
                        "GCP metadata identity request to {authority} failed: {error}"
                    ));
                    continue;
                }
            };

            let status = response.status();
            if !status.is_success() {
                let body = response.text().await.unwrap_or_default();
                last_error = Some(format!(
                    "GCP metadata server at {authority} returned HTTP {status}: {body}"
                ));
                continue;
            }

            // The identity endpoint returns the JWT as a bare text body.
            let token = response
                .text()
                .await
                .map_err(|error| {
                    format!("invalid GCP metadata identity response from {authority}: {error}")
                })?
                .trim()
                .to_string();
            if token.is_empty() {
                last_error = Some(format!(
                    "GCP metadata server at {authority} returned an empty ID token"
                ));
                continue;
            }

            // An unparseable `exp` degrades to "never serve from cache" — the
            // token is still presented once, because Cloud Run is the party
            // that verifies it, and refusing here would turn a decoding quirk
            // into a dispatch outage.
            let expires_at = decode_jwt_exp(&token).unwrap_or_else(chrono::Utc::now);
            cache.insert(
                audience.to_string(),
                CachedIdToken {
                    token: token.clone(),
                    expires_at,
                },
            );

            return Ok(token);
        }

        Err(last_error.unwrap_or_else(|| {
            format!(
                "no Google ID token available for the executor: the metadata server was \
                 unreachable at {host} and {ip}. EXECUTOR_AUTH=gcp_id_token only works where a \
                 runtime service account with roles/run.invoker on the executor service is bound \
                 to the workload."
            )
        }))
    }

    /// Expiry claim of the minted token. Only `exp` is read and the signature
    /// is deliberately not verified — this process is the token's client, not
    /// its audience; Cloud Run performs the real validation.
    fn decode_jwt_exp(jwt: &str) -> Option<chrono::DateTime<chrono::Utc>> {
        let payload = jwt.split('.').nth(1)?;
        let bytes = BASE64_URL_SAFE.decode(payload).ok()?;
        let claims: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
        chrono::DateTime::from_timestamp(claims.get("exp")?.as_i64()?, 0)
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn a_bare_service_url_is_used_exactly() {
            assert_eq!(
                audience_from_executor_url("https://executor-abc123-uc.a.run.app").unwrap(),
                "https://executor-abc123-uc.a.run.app"
            );
        }

        #[test]
        fn a_lone_trailing_slash_is_not_a_path() {
            assert_eq!(
                audience_from_executor_url("https://executor-abc123-uc.a.run.app/").unwrap(),
                "https://executor-abc123-uc.a.run.app"
            );
        }

        #[test]
        fn a_path_is_reduced_to_the_origin() {
            assert_eq!(
                audience_from_executor_url("https://executor-abc123-uc.a.run.app/execute").unwrap(),
                "https://executor-abc123-uc.a.run.app"
            );
        }

        #[test]
        fn a_query_is_reduced_to_the_origin() {
            assert_eq!(
                audience_from_executor_url("https://executor-abc123-uc.a.run.app?region=eu")
                    .unwrap(),
                "https://executor-abc123-uc.a.run.app"
            );
        }

        #[test]
        fn an_explicit_non_default_port_survives_the_reduction() {
            assert_eq!(
                audience_from_executor_url("http://executor.internal:8080/execute").unwrap(),
                "http://executor.internal:8080"
            );
        }

        #[test]
        fn a_scheme_default_port_is_dropped_by_the_reduction() {
            assert_eq!(
                audience_from_executor_url("https://executor-abc123-uc.a.run.app:443/execute")
                    .unwrap(),
                "https://executor-abc123-uc.a.run.app"
            );
        }

        #[test]
        fn non_http_and_hostless_urls_are_refused() {
            assert!(audience_from_executor_url("ftp://executor").is_err());
            assert!(audience_from_executor_url("unix:///var/run/executor.sock").is_err());
            assert!(audience_from_executor_url("not a url").is_err());
            assert!(audience_from_executor_url("").is_err());
        }
    }
}

/// The requested profile, else the first one linked to the app, else the first.
fn dispatch_profile<'a>(
    profiles: &'a [crate::entity::profile::Model],
    profile_id: Option<&str>,
    app_id: &str,
) -> Option<&'a crate::entity::profile::Model> {
    let linked = |profile: &&crate::entity::profile::Model| {
        profile
            .apps
            .as_ref()
            .and_then(|apps| apps.as_array())
            .is_some_and(|apps| {
                apps.iter()
                    .any(|app| app.get("app_id").and_then(|id| id.as_str()) == Some(app_id))
            })
    };
    profile_id
        .and_then(|id| profiles.iter().find(|profile| profile.id == id))
        .or_else(|| profiles.iter().find(linked))
        .or_else(|| profiles.first())
}

/// Fetch a profile for a user from the database and convert it
/// to a JSON value matching the core `Profile` struct format for the executor.
///
/// Resolution order:
/// 1. If `profile_id` is provided, fetch that specific profile (must belong to user)
/// 2. Otherwise find the first profile whose `apps` list contains the given `app_id`
/// 3. Fallback to the first profile for the user
///
/// `custom_bits` holds only the user's own private Bits, as dispatch views
/// that never carry a credential or an endpoint.
pub async fn fetch_profile_for_dispatch(
    state: &crate::state::AppState,
    user_id: &str,
    profile_id: Option<&str>,
    app_id: &str,
) -> Option<serde_json::Value> {
    profile_for_dispatch(
        &state.db,
        &state.platform_config.domain,
        user_id,
        profile_id,
        app_id,
    )
    .await
}

/// The profile a sink's run carries. With a run-as user it is that user's
/// current profile, picked by the id the sink stored, so the profile and its
/// private Bits belong to the person the run acts as. Without one, the stored
/// snapshot runs without private Bits.
pub async fn sink_dispatch_profile(
    state: &crate::state::AppState,
    sink: &crate::entity::event_sink::Model,
    run_as: Option<&str>,
) -> Option<serde_json::Value> {
    stored_profile_for_dispatch(
        &state.db,
        &state.platform_config.domain,
        sink.profile_json.as_ref(),
        &sink.app_id,
        run_as,
    )
    .await
}

/// The profile a run started by `caller` as `sub` carries, and the owner of
/// its private Bits. A person an app connection passed through lends theirs, as
/// when invoking directly. Any other passed-through subject is attribution only:
/// its private Bits stay behind and no owner is bound.
pub async fn caller_dispatch_profile(
    state: &crate::state::AppState,
    caller: &crate::middleware::jwt::AppUser,
    sub: &str,
    profile_id: Option<&str>,
    app_id: &str,
) -> (Option<serde_json::Value>, Option<String>) {
    let mut profile = fetch_profile_for_dispatch(state, sub, profile_id, app_id).await;
    let owner = lends_private_bits(caller).then(|| sub.to_owned());
    if owner.is_none()
        && let Some(profile) = profile.as_mut()
    {
        strip_custom_bits(profile);
    }
    (profile, owner)
}

/// Whether the subject a caller runs as is a person's own account (an API key's
/// creator for a key, the person who started the chain for an app connection),
/// and so may lend the run its private Bits.
fn lends_private_bits(caller: &crate::middleware::jwt::AppUser) -> bool {
    use crate::middleware::jwt::AppUser;
    match caller {
        AppUser::OpenID(_) | AppUser::PAT(_) | AppUser::APIKey(_) => true,
        AppUser::ConnectedApp(app) => app.person().is_some(),
        AppUser::Executor(_) | AppUser::Bot(_) | AppUser::Unauthorized => false,
    }
}

/// Drops every private Bit from a profile JSON.
pub fn strip_custom_bits(profile: &mut serde_json::Value) {
    if let Some(profile) = profile.as_object_mut() {
        profile.insert("custom_bits".to_owned(), serde_json::json!([]));
    }
}

async fn stored_profile_for_dispatch(
    db: &sea_orm::DatabaseConnection,
    hub: &str,
    stored: Option<&serde_json::Value>,
    app_id: &str,
    run_as: Option<&str>,
) -> Option<serde_json::Value> {
    let Some(run_as) = run_as else {
        let mut snapshot = stored?.clone();
        strip_custom_bits(&mut snapshot);
        return Some(snapshot);
    };
    let stored_id = stored
        .and_then(|profile| profile.get("id"))
        .and_then(serde_json::Value::as_str);
    profile_for_dispatch(db, hub, run_as, stored_id, app_id).await
}

async fn profile_for_dispatch(
    db: &sea_orm::DatabaseConnection,
    hub: &str,
    user_id: &str,
    profile_id: Option<&str>,
    app_id: &str,
) -> Option<serde_json::Value> {
    use crate::entity::profile;
    use sea_orm::sea_query::ExprTrait;
    use sea_orm::{ColumnTrait, EntityTrait, QueryFilter};

    // One read serves the requested profile and both fallbacks.
    let profiles = profile::Entity::find()
        .filter(
            profile::Column::UserId
                .eq(user_id)
                .and(profile::Column::DeletedAt.is_null()),
        )
        .all(db)
        .instrument(tracing::info_span!(
            target: "flow_like::observability",
            "db.query",
            db.operation = "select",
            db.table = "Profile"
        ))
        .await
        .ok()
        .unwrap_or_default();
    let model = dispatch_profile(&profiles, profile_id, app_id)?.clone();

    let profile_bit_ids = model.bit_ids.clone().unwrap_or_default();
    let custom_bits: Vec<_> = crate::routes::user::bits::profile_custom_bits(
        db,
        hub,
        user_id,
        &profile_bit_ids,
    )
    .await
    .unwrap_or_else(|err| {
        tracing::warn!(user_id = %user_id, "Failed to load custom bits for dispatch: {err:?}");
        vec![]
    })
    .into_iter()
    .map(crate::routes::user::bits::dispatch_view)
    .collect();
    let custom_bits = serde_json::to_value(custom_bits).unwrap_or_else(|_| serde_json::json!([]));

    Some(serde_json::json!({
        "id": model.id,
        "name": model.name,
        "description": model.description,
        "icon": model.icon,
        "thumbnail": model.thumbnail,
        "interests": model.interests.unwrap_or_default(),
        "tags": model.tags.unwrap_or_default(),
        "hub": model.hub,
        "secure": true,
        "hubs": model.hubs.unwrap_or_default(),
        "apps": model.apps,
        "shortcuts": model.shortcuts,
        "theme": model.theme,
        "bits": model.bit_ids.unwrap_or_default(),
        "custom_bits": custom_bits,
        "settings": model.settings.unwrap_or_else(|| serde_json::json!({"connection_mode": "simplebezier"})),
        "updated": model.updated_at.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string(),
        "created": model.created_at.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    // The gate is exercised through the pure function rather than the
    // environment: process-wide env mutation races the rest of the parallel
    // test binary, and `attach_executor_iam_auth` adds nothing beyond the
    // `std::env::var` read this function receives verbatim.
    #[test]
    fn executor_auth_gate_matches_only_gcp_id_token() {
        assert!(executor_auth_requires_gcp_id_token(Some("gcp_id_token")));
        assert!(executor_auth_requires_gcp_id_token(Some("GCP_ID_TOKEN")));
        assert!(executor_auth_requires_gcp_id_token(Some(
            "  gcp_id_token\n"
        )));
        assert!(!executor_auth_requires_gcp_id_token(Some("")));
        assert!(!executor_auth_requires_gcp_id_token(Some("none")));
        assert!(!executor_auth_requires_gcp_id_token(Some("backend_jwt")));
        assert!(!executor_auth_requires_gcp_id_token(Some("gcp_id_tokens")));
        assert!(!executor_auth_requires_gcp_id_token(None));
    }

    // Same reason as above: the env read is handed to the pure function verbatim.
    #[test]
    fn channel_ttl_is_bounded_by_the_ceiling_and_the_executor_token() {
        assert_eq!(channel_ttl(None, None), DEFAULT_CHANNEL_TTL_SECS);

        // A run nobody watches must not be able to park an executor for the
        // executor token's full 24 hours waiting on a reply that never comes.
        assert_eq!(
            channel_ttl(None, Some(24 * 60 * 60)),
            DEFAULT_CHANNEL_TTL_SECS
        );

        // A token about to expire shortens the channel with it: a push it can
        // no longer authenticate cannot reach the waiter.
        assert_eq!(channel_ttl(None, Some(90)), 90);

        // Deployments whose forms wait longer than an hour raise the ceiling.
        assert_eq!(channel_ttl(Some(" 7200 "), Some(24 * 60 * 60)), 7200);
        assert_eq!(channel_ttl(Some("7200"), Some(600)), 600);

        // Junk and non-positive values fall back rather than minting a channel
        // that is dead on arrival.
        for junk in ["", "   ", "abc", "0", "-5"] {
            assert_eq!(
                channel_ttl(Some(junk), None),
                DEFAULT_CHANNEL_TTL_SECS,
                "{junk:?} should fall back to the default"
            );
        }
    }

    fn byte_stream(chunks: Vec<&[u8]>) -> ByteStream {
        Box::pin(futures::stream::iter(
            chunks
                .into_iter()
                .map(|chunk| Ok(bytes::Bytes::copy_from_slice(chunk)))
                .collect::<Vec<StreamChunk>>(),
        ))
    }

    async fn collect(stream: ByteStream) -> Vec<u8> {
        use futures::StreamExt;
        let mut collected = Vec::new();
        let mut stream = stream;
        while let Some(chunk) = stream.next().await {
            collected.extend_from_slice(&chunk.expect("stream chunk"));
        }
        collected
    }

    #[cfg(feature = "lambda")]
    #[test]
    fn lambda_invoke_complete_error_codes_end_the_run() {
        use aws_sdk_lambda::types::InvokeWithResponseStreamCompleteEvent;

        let clean = InvokeWithResponseStreamCompleteEvent::builder().build();
        assert!(lambda_invoke_complete_error(&clean).is_none());

        let oom = InvokeWithResponseStreamCompleteEvent::builder()
            .error_code("Runtime.OutOfMemory")
            .error_details("Runtime exited with error: signal: killed")
            .build();
        let Some(DispatchError::ExecutorFailed(reason)) = lambda_invoke_complete_error(&oom) else {
            panic!("an error code must become an executor failure");
        };
        assert_eq!(
            reason,
            "the run exceeded the executor's memory limit (Runtime.OutOfMemory)"
        );

        let panicked = InvokeWithResponseStreamCompleteEvent::builder()
            .error_code("Unhandled")
            .error_details("panicked at apps/app-1/boards/private-board")
            .build();
        let Some(DispatchError::ExecutorFailed(reason)) = lambda_invoke_complete_error(&panicked)
        else {
            panic!("an unknown error code must still end the run");
        };
        assert_eq!(
            reason,
            "the executor stopped before the run completed (Unhandled)"
        );
    }

    #[cfg(feature = "lambda")]
    #[test]
    fn lambda_stream_stops_after_a_failed_invocation() {
        use aws_sdk_lambda::types::{
            InvokeResponseStreamUpdate, InvokeWithResponseStreamCompleteEvent,
            InvokeWithResponseStreamResponseEvent as Event,
        };

        let chunk = Event::PayloadChunk(
            InvokeResponseStreamUpdate::builder()
                .payload(aws_sdk_lambda::primitives::Blob::new(
                    b"data: {}\n\n".to_vec(),
                ))
                .build(),
        );
        let Some((Ok(bytes), true)) = lambda_stream_chunk::<&str>(Ok(Some(chunk))) else {
            panic!("a payload chunk must stream and keep the receiver");
        };
        assert_eq!(&bytes[..], b"data: {}\n\n");

        let clean = Event::InvokeComplete(InvokeWithResponseStreamCompleteEvent::builder().build());
        assert!(lambda_stream_chunk::<&str>(Ok(Some(clean))).is_none());

        let oom = Event::InvokeComplete(
            InvokeWithResponseStreamCompleteEvent::builder()
                .error_code("Runtime.OutOfMemory")
                .build(),
        );
        assert!(matches!(
            lambda_stream_chunk::<&str>(Ok(Some(oom))),
            Some((Err(DispatchError::ExecutorFailed(_)), false))
        ));
        assert!(matches!(
            lambda_stream_chunk(Err("connection reset")),
            Some((Err(DispatchError::Lambda(_)), false))
        ));
        assert!(lambda_stream_chunk::<&str>(Ok(None)).is_none());
    }

    #[test]
    fn lambda_prelude_scan_recognizes_the_integration_response_format() {
        assert_eq!(scan_lambda_http_prelude(b""), LambdaPreludeScan::Incomplete);
        assert_eq!(
            scan_lambda_http_prelude(b"event: message\ndata: {}\n\n"),
            LambdaPreludeScan::Absent
        );
        assert_eq!(
            scan_lambda_http_prelude(b"{\"statusCode\":200"),
            LambdaPreludeScan::Incomplete
        );

        let mut framed = b"{\"statusCode\":500,\"headers\":{}}".to_vec();
        framed.extend_from_slice(&LAMBDA_PRELUDE_SEPARATOR);
        framed.extend_from_slice(b"boom");
        assert_eq!(
            scan_lambda_http_prelude(&framed),
            LambdaPreludeScan::Complete {
                status: 500,
                body_offset: framed.len() - b"boom".len(),
            }
        );
    }

    #[tokio::test]
    async fn lambda_pre_stream_rejection_becomes_a_dispatch_error() {
        let mut head =
            b"{\"statusCode\":500,\"headers\":{\"content-type\":\"text/plain\"}}".to_vec();
        head.extend_from_slice(&LAMBDA_PRELUDE_SEPARATOR);
        let Err(error) = confirm_lambda_stream_prelude(byte_stream(vec![
            &head,
            b"the executor rejected the claims",
        ]))
        .await
        else {
            panic!("a non-2xx prelude must fail dispatch");
        };

        assert!(
            matches!(error, DispatchError::Lambda(_)),
            "a 5xx may have started the run: {error:?}"
        );
        let rendered = error.to_string();
        assert!(rendered.contains("HTTP 500"), "{rendered}");
        assert!(
            rendered.contains("the executor rejected the claims"),
            "{rendered}"
        );
    }

    #[tokio::test]
    async fn lambda_4xx_prelude_is_a_rejection_that_releases_admission() {
        let mut head = b"{\"statusCode\":429,\"headers\":{}}".to_vec();
        head.extend_from_slice(&LAMBDA_PRELUDE_SEPARATOR);
        let Err(error) = confirm_lambda_stream_prelude(byte_stream(vec![
            &head,
            b"Execution capacity is occupied or draining",
        ]))
        .await
        else {
            panic!("a non-2xx prelude must fail dispatch");
        };

        assert!(matches!(error, DispatchError::Rejected(_)), "{error:?}");
        assert!(error.to_string().contains("HTTP 429"), "{error}");
    }

    #[tokio::test]
    async fn lambda_2xx_prelude_is_stripped_and_the_body_streams_through() {
        let mut head = b"{\"statusCode\":200,\"headers\":{}}".to_vec();
        head.extend_from_slice(&LAMBDA_PRELUDE_SEPARATOR);
        head.extend_from_slice(b"event: message\n");
        let stream = confirm_lambda_stream_prelude(byte_stream(vec![
            &head,
            b"data: {\"event_type\":\"completed\"}\n\n",
        ]))
        .await
        .expect("a 2xx prelude must keep streaming");

        assert_eq!(
            collect(stream).await,
            b"event: message\ndata: {\"event_type\":\"completed\"}\n\n".to_vec()
        );
    }

    #[tokio::test]
    async fn lambda_stream_without_a_prelude_passes_through_unchanged() {
        // The prelude may also arrive split across chunks before the verdict.
        let stream =
            confirm_lambda_stream_prelude(byte_stream(vec![b"event: ", b"message\ndata: {}\n\n"]))
                .await
                .expect("plain SSE bytes must pass through");
        assert_eq!(
            collect(stream).await,
            b"event: message\ndata: {}\n\n".to_vec()
        );

        let split = confirm_lambda_stream_prelude(byte_stream(vec![
            b"{\"statusCode\":20",
            b"0,\"headers\":{}}\0\0\0\0",
            b"\0\0\0\0body",
        ]))
        .await
        .expect("a chunk-split 2xx prelude must keep streaming");
        assert_eq!(collect(split).await, b"body".to_vec());

        let truncated = confirm_lambda_stream_prelude(byte_stream(vec![b"{\"partial\":true}"]))
            .await
            .expect("an unterminated head is not a prelude");
        assert_eq!(collect(truncated).await, b"{\"partial\":true}".to_vec());
    }

    fn dispatch_request(trigger: DispatchTrigger) -> DispatchRequest {
        DispatchRequest {
            run_id: "run-1".into(),
            app_id: "app-1".into(),
            board_id: "board-1".into(),
            board_version: None,
            board_etag: None,
            node_id: "node-1".into(),
            event_json: None,
            payload: None,
            user_id: "user-1".into(),
            credentials_json: "{}".into(),
            jwt: String::new(),
            callback_url: "https://api.test".into(),
            oauth_tokens: None,
            stream_state: false,
            execution_mode: None,
            runtime_variables: None,
            user_context: None,
            profile: None,
            custom_bit_owner: None,
            wasm_packages: None,
            channel: None,
            trigger,
            shadow: false,
            artifact: None,
        }
    }

    fn executor_jwt(request: &DispatchRequest) -> String {
        crate::backend_jwt::init_for_tests();
        super::super::jwt::sign(super::super::jwt::ExecutionJwtParams {
            user_id: request.user_id.clone(),
            technical_user_id: None,
            run_id: request.run_id.clone(),
            app_id: request.app_id.clone(),
            board_id: request.board_id.clone(),
            event_id: None,
            app_chain: None,
            correlation: None,
            callback_url: request.callback_url.clone(),
            token_type: crate::backend_jwt::TokenType::Executor,
            ttl_seconds: Some(3600),
            shadow: None,
        })
        .unwrap()
    }

    fn private_bit(id: &str, provider_name: &str) -> serde_json::Value {
        serde_json::json!({
            "id": id,
            "type": "Llm",
            "parameters": {
                "context_length": 8192,
                "provider": {
                    "provider_name": provider_name,
                    "model_id": "owner/model",
                    "params": {"model_id": "owner/model"},
                },
            },
        })
    }

    #[tokio::test]
    async fn prepare_binds_the_owner_only_for_relayable_bits() {
        let dispatcher = Dispatcher::from_config(DispatchConfig::default());
        let relayable = private_bit("my-gpt", "custom:openai");
        for (owner, custom_bits, bound) in [
            (
                Some("owner-1"),
                Some(vec![relayable.clone()]),
                Some("owner-1"),
            ),
            (
                Some("owner-1"),
                Some(vec![
                    private_bit("my-codex", "custom:codex"),
                    private_bit("my-gguf", "Local"),
                    relayable.clone(),
                ]),
                Some("owner-1"),
            ),
            (
                Some("owner-1"),
                Some(vec![
                    private_bit("my-codex", "custom:codex"),
                    private_bit("my-claude-code", "custom:claude-code"),
                    private_bit("my-gguf", "Local"),
                    private_bit("my-device", "device"),
                ]),
                None,
            ),
            (Some("owner-1"), Some(vec![]), None),
            (Some("owner-1"), None, None),
            (None, Some(vec![relayable.clone()]), None),
        ] {
            let mut request = dispatch_request(DispatchTrigger::User);
            request.jwt = executor_jwt(&request);
            request.custom_bit_owner = owner.map(str::to_owned);
            request.profile =
                custom_bits.map(|bits| serde_json::json!({"id": "profile-1", "custom_bits": bits}));

            let failure = dispatcher
                .prepare(&mut request, &ExecutionBackend::Http, "realtime", None)
                .await
                .expect_err("no compiled-artifact assurer is installed");
            assert!(
                matches!(failure.error, DispatchError::Artifact(_)),
                "{:?}",
                failure.error
            );
            let claims = super::super::jwt::verify(&request.jwt).unwrap();
            assert_eq!(claims.custom_bits_owner.as_deref(), bound, "{owner:?}");
        }

        let mut unsigned = dispatch_request(DispatchTrigger::User);
        unsigned.custom_bit_owner = Some("owner-1".into());
        unsigned.profile = Some(serde_json::json!({"custom_bits": [relayable]}));
        let failure = dispatcher
            .prepare(&mut unsigned, &ExecutionBackend::Http, "realtime", None)
            .await
            .expect_err("an unverifiable token cannot carry an owner");
        assert!(!failure.admitted);
        assert!(
            matches!(failure.error, DispatchError::Configuration(_)),
            "{:?}",
            failure.error
        );
    }

    #[test]
    fn strip_custom_bits_keeps_the_rest_of_the_profile() {
        let mut profile = serde_json::json!({
            "id": "profile-1",
            "bits": ["hub.example:model", "my-gpt"],
            "custom_bits": [private_bit("my-gpt", "custom:openai")],
        });
        strip_custom_bits(&mut profile);
        assert_eq!(
            profile,
            serde_json::json!({
                "id": "profile-1",
                "bits": ["hub.example:model", "my-gpt"],
                "custom_bits": [],
            })
        );

        let mut without_list = serde_json::json!({"id": "profile-1"});
        strip_custom_bits(&mut without_list);
        assert_eq!(without_list["custom_bits"], serde_json::json!([]));
    }

    #[test]
    fn only_the_account_of_a_person_lends_private_bits() {
        use crate::middleware::jwt::{ApiKey, AppUser, ConnectedAppUser, OpenIDUser, PATUser};
        let through_connection = |sub: Option<&str>, technical_user_id: Option<&str>| {
            AppUser::ConnectedApp(ConnectedAppUser {
                bot: None,
                sub: sub.map(str::to_owned),
                origin_app_id: "app-0".into(),
                target_app_id: "app-1".into(),
                app_chain: vec!["app-0".into()],
                technical_user_id: technical_user_id.map(str::to_owned),
                run_id: Some("run-0".into()),
                correlation: None,
            })
        };
        let executor = AppUser::Executor(
            super::super::jwt::verify(&executor_jwt(&dispatch_request(DispatchTrigger::User)))
                .unwrap()
                .into(),
        );
        for (caller, lends) in [
            (
                AppUser::OpenID(OpenIDUser {
                    sub: "user-1".into(),
                    access_token: "token".into(),
                }),
                true,
            ),
            (
                AppUser::PAT(PATUser {
                    pat: "pat".into(),
                    sub: "user-1".into(),
                }),
                true,
            ),
            (
                AppUser::APIKey(ApiKey {
                    key_id: "key-1".into(),
                    api_key: "secret".into(),
                    app_id: "app-1".into(),
                    creator_user_id: Some("user-1".into()),
                }),
                true,
            ),
            (through_connection(Some("user-1"), None), true),
            (through_connection(Some("user-1"), Some("key-0")), false),
            (
                through_connection(Some("frontend:event-0:run-run-0"), None),
                false,
            ),
            (through_connection(Some("sink:sink-0"), None), false),
            (through_connection(Some("run:run-0"), None), false),
            (through_connection(None, None), false),
            (executor, false),
            (AppUser::Unauthorized, false),
        ] {
            assert_eq!(lends_private_bits(&caller), lends, "{caller:?}");
        }
    }

    #[tokio::test]
    async fn http_dispatch_reuses_connections_across_streams_and_dispatcher_clones() {
        use axum::{
            Json, Router,
            extract::{ConnectInfo, State},
            http::StatusCode,
            routing::post,
        };
        use std::net::SocketAddr;

        let peers = Arc::new(tokio::sync::Mutex::new(Vec::new()));
        async fn record_peer(
            State(peers): State<Arc<tokio::sync::Mutex<Vec<SocketAddr>>>>,
            ConnectInfo(peer): ConnectInfo<SocketAddr>,
            Json(_payload): Json<serde_json::Value>,
        ) -> StatusCode {
            peers.lock().await.push(peer);
            StatusCode::NO_CONTENT
        }
        let app = Router::new()
            .route("/execute/sse", post(record_peer))
            .route("/execute", post(record_peer))
            .with_state(peers.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            axum::serve(
                listener,
                app.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .await
            .unwrap();
        });
        let dispatcher = Dispatcher::from_config(DispatchConfig {
            executor_url: Some(url.clone()),
            ..DispatchConfig::default()
        });
        let cloned = dispatcher.clone();
        let mut request = dispatch_request(DispatchTrigger::User);
        request.jwt = executor_jwt(&request);

        for sender in [&dispatcher, &cloned] {
            sender
                .send_http_sse(&url, &request)
                .await
                .unwrap()
                .1
                .bytes()
                .await
                .unwrap();
        }
        dispatcher
            .dispatch_http("job-http", &request)
            .await
            .unwrap();

        let peers = peers.lock().await;
        assert_eq!(peers.len(), 3);
        assert!(peers.iter().all(|peer| peer == &peers[0]));
        server.abort();
    }

    #[tokio::test]
    async fn http_dispatch_resends_only_what_no_executor_received() {
        use axum::{
            Router,
            extract::State,
            http::{HeaderMap, StatusCode},
            routing::post,
        };
        use std::sync::atomic::{AtomicUsize, Ordering};

        async fn respond(State(calls): State<Arc<AtomicUsize>>) -> (StatusCode, HeaderMap) {
            let mut refused = HeaderMap::new();
            refused.insert("x-execution-admitted", "false".parse().unwrap());
            match calls.fetch_add(1, Ordering::SeqCst) {
                0 => (StatusCode::SERVICE_UNAVAILABLE, refused),
                1 => (StatusCode::NO_CONTENT, HeaderMap::new()),
                2 => (StatusCode::SERVICE_UNAVAILABLE, HeaderMap::new()),
                _ => (StatusCode::TOO_MANY_REQUESTS, refused),
            }
        }
        let calls = Arc::new(AtomicUsize::new(0));
        let app = Router::new()
            .route("/execute", post(respond))
            .with_state(calls.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let dispatcher = Dispatcher::from_config(DispatchConfig {
            executor_url: Some(url),
            ..DispatchConfig::default()
        });
        let mut request = dispatch_request(DispatchTrigger::User);
        request.jwt = executor_jwt(&request);

        dispatcher
            .dispatch_http("job-draining", &request)
            .await
            .unwrap();
        assert_eq!(
            calls.load(Ordering::SeqCst),
            2,
            "A draining manager's refusal is resent"
        );
        assert!(matches!(
            dispatcher.dispatch_http("job-unknown", &request).await,
            Err(DispatchError::Network(_))
        ));
        assert!(matches!(
            dispatcher.dispatch_http("job-busy", &request).await,
            Err(DispatchError::Busy(_))
        ));
        assert_eq!(
            calls.load(Ordering::SeqCst),
            4,
            "Neither an unexplained 503 nor exhausted capacity is resent"
        );
        server.abort();
    }

    fn request_with_runtime_variables(secret: bool) -> DispatchRequest {
        use flow_like::flow::{
            pin::ValueType,
            variable::{Variable, VariableType},
        };

        let mut variable = Variable::new("private-input", VariableType::String, ValueType::Normal);
        variable.id = "private-variable".into();
        variable.runtime_configured = true;
        variable.secret = secret;
        variable.default_value = Some(br#""private-value""#.to_vec());
        let mut request = dispatch_request(DispatchTrigger::User);
        request.runtime_variables = Some([(variable.id.clone(), variable)].into());
        request
    }

    fn runtime_variable_backends() -> [(ExecutionBackend, bool); 10] {
        [
            (ExecutionBackend::Http, true),
            (ExecutionBackend::LambdaStream, true),
            (ExecutionBackend::LambdaInvoke, false),
            (ExecutionBackend::KubernetesJob, false),
            (ExecutionBackend::Sqs, false),
            (ExecutionBackend::AzureQueue, false),
            (ExecutionBackend::PubSub, false),
            (ExecutionBackend::SqsEventBridge, false),
            (ExecutionBackend::Kafka, false),
            (ExecutionBackend::Redis, false),
        ]
    }

    #[test]
    fn runtime_variables_require_direct_transport_regardless_of_secret_flag() {
        for (backend, allowed) in runtime_variable_backends() {
            for secret in [false, true] {
                let request = request_with_runtime_variables(secret);
                let result = validate_runtime_variable_transport(&backend, &request);
                assert_eq!(result.is_ok(), allowed, "{backend:?}, secret={secret}");
                if let Err(error) = result {
                    let diagnostic = error.to_string();
                    assert!(diagnostic.contains("direct HTTP or Lambda streaming"));
                    assert!(!diagnostic.contains("private-"));
                }
            }

            let mut request = dispatch_request(DispatchTrigger::User);
            assert!(validate_runtime_variable_transport(&backend, &request).is_ok());
            request.runtime_variables = Some(Default::default());
            assert!(validate_runtime_variable_transport(&backend, &request).is_ok());
        }
    }

    #[tokio::test]
    async fn runtime_variables_are_rejected_before_dispatch_side_effects() {
        for (backend, allowed) in runtime_variable_backends() {
            if allowed {
                continue;
            }
            let dispatcher = Dispatcher::from_config(DispatchConfig {
                backend: backend.clone(),
                async_backend: backend.clone(),
                ..DispatchConfig::default()
            });
            let request = request_with_runtime_variables(false);

            // No artifact ensurer or transport is installed. Every public entry
            // point must reject the values before reaching either dependency.
            for result in [
                dispatcher.dispatch(request.clone()).await,
                dispatcher.dispatch_async(request.clone()).await,
                dispatcher
                    .dispatch_with_backend(backend.clone(), request)
                    .await,
            ] {
                let error = result.expect_err("durable dispatch must reject runtime inputs");
                assert!(matches!(error, DispatchError::Configuration(_)), "{error}");
                assert!(error.to_string().contains("Runtime-configured variables"));
            }
        }
    }

    #[test]
    fn runtime_variables_remain_available_to_direct_executors() {
        for backend in [ExecutionBackend::Http, ExecutionBackend::LambdaStream] {
            let request = request_with_runtime_variables(true);
            validate_runtime_variable_transport(&backend, &request).unwrap();
            assert_eq!(
                executor_payload("job-1", &request).runtime_variables,
                Some(serde_json::to_value(&request.runtime_variables).unwrap())
            );
        }
    }

    #[tokio::test]
    async fn runtime_variables_follow_the_actual_streaming_transport() {
        let dispatcher = Dispatcher::from_config(DispatchConfig {
            backend: ExecutionBackend::Sqs,
            ..DispatchConfig::default()
        });
        let request = request_with_runtime_variables(true);
        // HTTP carries runtime variables, so the run gets past that check and fails on
        // the missing executor URL, before anything is reserved.
        let result = dispatcher.dispatch_http_sse(request.clone()).await;
        assert!(
            matches!(result, Err(DispatchError::Configuration(ref reason))
            if reason.contains("EXECUTOR_URL")),
            "{result:?}"
        );

        let result = dispatcher.dispatch_streaming(request.clone()).await;
        assert!(
            matches!(result, Err(DispatchError::Configuration(ref reason))
            if reason.contains("Runtime-configured variables"))
        );

        let dispatcher = Dispatcher::from_config(DispatchConfig {
            backend: ExecutionBackend::LambdaStream,
            ..DispatchConfig::default()
        });
        let result = dispatcher.dispatch_streaming(request).await;
        #[cfg(feature = "lambda")]
        assert!(matches!(result, Err(DispatchError::Artifact(_))));
        #[cfg(not(feature = "lambda"))]
        assert!(
            matches!(result, Err(DispatchError::Configuration(ref reason))
            if reason.contains("'lambda' feature"))
        );
    }

    #[tokio::test]
    async fn every_dispatched_run_gets_a_channel_whoever_triggered_it() {
        crate::backend_jwt::init_for_tests();
        let dispatcher = Dispatcher::from_config(DispatchConfig::default()).with_channel_issuer(
            Arc::new(crate::channel::ChannelIssuer::http_only("https://api.test")),
        );

        // Whether a board asks its client something is a property of the board,
        // not of what triggered it, so no trigger dispatches without a channel:
        // an unattended run that reaches an interaction node gets a real ticket
        // and a bounded wait rather than "no channel attached to run".
        for trigger in [DispatchTrigger::User, DispatchTrigger::System] {
            let mut request = dispatch_request(trigger);
            dispatcher.attach_channel(&mut request).await;

            let grant = request
                .channel
                .unwrap_or_else(|| panic!("{trigger:?} run must be answerable"));
            assert_eq!(grant.channel_id, "run-1");

            // Bounded: an unanswered wait cannot outlive the channel.
            let now = flow_like_types::channel::now_unix();
            assert!(grant.expires_at > now);
            assert!(grant.expires_at <= now + DEFAULT_CHANNEL_TTL_SECS + 1);
        }

        // A caller that already minted its own grant keeps it.
        let mut request = dispatch_request(DispatchTrigger::User);
        let mine = dispatcher
            .channels
            .as_ref()
            .unwrap()
            .http_grant("run-1", "user-1", None, 42)
            .unwrap();
        request.channel = Some(mine.clone());
        dispatcher.attach_channel(&mut request).await;
        assert_eq!(request.channel.map(|c| c.expires_at), Some(mine.expires_at));
    }

    fn ensured_for_test() -> EnsuredArtifact {
        EnsuredArtifact {
            path: StorePath::from("tmp/apps/app-1/compiled/drafts/board-1/etag-1_fp.flcb"),
            source_etag: Some("etag-1".into()),
            registry_fingerprint: [7; 32],
        }
    }

    #[cfg(feature = "lambda")]
    #[tokio::test]
    async fn native_lambda_uses_the_worker_envelope_without_an_http_wrapper() {
        use flow_like_types::dispatch::DispatchPayloadRef;

        let dispatcher = Dispatcher::from_config(DispatchConfig::default());
        let body = serde_json::to_value(executor_payload(
            "job-native",
            &dispatch_request(DispatchTrigger::User),
        ))
        .unwrap();
        let bytes = dispatcher
            .stage_native_lambda_payload("job-native", body.clone())
            .await
            .unwrap();
        let DispatchPayloadRef::Inline(payload) = serde_json::from_slice(&bytes).unwrap() else {
            panic!("small events must reach the native handler inline");
        };
        assert_eq!(serde_json::to_value(payload).unwrap(), body);
        assert_eq!(
            artifact_url_ttl(&ExecutionBackend::LambdaInvoke),
            std::time::Duration::from_secs(86_400)
        );
    }

    #[cfg(feature = "lambda")]
    #[tokio::test]
    async fn native_lambda_stages_large_events_without_changing_the_signed_body() {
        use flow_like_storage::object_store::{ObjectStoreExt, memory::InMemory};
        use flow_like_types::dispatch::DispatchPayloadRef;

        let store = Arc::new(InMemory::new());
        let mut dispatcher = Dispatcher::from_config(DispatchConfig::default());
        dispatcher.staging_bucket = Some(Arc::new(FlowLikeStore::Memory(store.clone())));
        let mut request = dispatch_request(DispatchTrigger::User);
        crate::backend_jwt::init_for_tests();
        request.jwt = crate::backend_jwt::sign(&serde_json::json!({
            "iss": "flow-like", "aud": "flow-like-executor", "typ": "executor",
            "sub": "user-1", "iat": chrono::Utc::now().timestamp(),
            "exp": chrono::Utc::now().timestamp() + 3600,
        }))
        .unwrap();
        request.payload = Some(serde_json::json!({
            "input": "x".repeat(LAMBDA_ASYNC_INLINE_PAYLOAD_BYTES)
        }));
        let body = serde_json::to_value(executor_payload("job-large", &request)).unwrap();
        let event = dispatcher
            .stage_native_lambda_payload("job-large", body.clone())
            .await
            .unwrap();
        assert!(matches!(
            serde_json::from_slice::<DispatchPayloadRef>(&event).unwrap(),
            DispatchPayloadRef::Remote { .. }
        ));
        assert!(event.len() < LAMBDA_ASYNC_MAX_PAYLOAD_BYTES);
        let staged = store
            .get(&StorePath::from(format!(
                "system/dispatch/{}/{}-body.json",
                blake3::hash(request.run_id.as_bytes()).to_hex(),
                blake3::hash(b"job-large").to_hex()
            )))
            .await
            .unwrap()
            .bytes()
            .await
            .unwrap();
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&staged).unwrap(),
            body
        );

        let missing_store = Dispatcher::from_config(DispatchConfig::default());
        assert!(matches!(
            missing_store
                .stage_native_lambda_payload("job-large", body)
                .await,
            Err(DispatchError::Configuration(_))
        ));
    }

    #[tokio::test]
    async fn the_signed_artifact_travels_in_the_executor_payload() {
        use flow_like_storage::object_store::{ObjectStoreExt, PutPayload, memory::InMemory};

        let ensured = ensured_for_test();
        let staging_store = Arc::new(InMemory::new());
        let artifact_store = Arc::new(InMemory::new());
        artifact_store
            .put(&ensured.path, PutPayload::from_static(b"flcb"))
            .await
            .expect("persisted artifact in meta store");
        let dispatcher = Dispatcher::new(
            DispatchConfig::default(),
            Some(Arc::new(FlowLikeStore::Memory(staging_store))),
            Some(Arc::new(FlowLikeStore::Memory(artifact_store))),
        )
        .await;

        let artifact = dispatcher
            .sign_artifact(&ensured, &ExecutionBackend::Http)
            .await
            .expect("signing reads from the artifact store");
        assert_eq!(artifact.path, ensured.path.to_string());
        assert_eq!(artifact.source_etag.as_deref(), Some("etag-1"));
        assert_eq!(
            artifact.registry_fingerprint,
            blake3::Hash::from_bytes([7; 32]).to_hex().to_string()
        );
        assert!(!artifact.url.is_empty());

        let mut request = dispatch_request(DispatchTrigger::User);
        request.artifact = Some(artifact.clone());
        let payload = serde_json::to_value(executor_payload("job-1", &request)).unwrap();
        assert_eq!(payload["artifact"]["path"], artifact.path);
        assert_eq!(payload["artifact"]["source_etag"], "etag-1");

        let bare = serde_json::to_value(executor_payload(
            "job-1",
            &dispatch_request(DispatchTrigger::User),
        ))
        .unwrap();
        assert!(
            bare.get("artifact").is_none(),
            "an unsigned request serialises without the field, which the executor rejects"
        );
    }

    #[tokio::test]
    async fn sign_artifact_requires_an_explicit_artifact_store() {
        use flow_like_storage::object_store::{ObjectStoreExt, PutPayload, memory::InMemory};

        let ensured = ensured_for_test();
        let staging_store = Arc::new(InMemory::new());
        staging_store
            .put(&ensured.path, PutPayload::from_static(b"wrong-bucket"))
            .await
            .expect("staged artifact");
        let dispatcher = Dispatcher::new(
            DispatchConfig::default(),
            Some(Arc::new(FlowLikeStore::Memory(staging_store))),
            None,
        )
        .await;

        assert!(
            matches!(
                dispatcher
                    .sign_artifact(&ensured, &ExecutionBackend::Http)
                    .await,
                Err(DispatchError::Configuration(_))
            ),
            "compiled artifacts require the configured artifact store"
        );
    }

    fn local_only_ensurer() -> ArtifactEnsurer {
        Arc::new(|_, _, _, _, _| {
            Box::pin(async {
                Err(super::LocalOnlyBoard {
                    board_name: "Scraper".into(),
                    nodes: vec!["Click".into()],
                }
                .into())
            })
        })
    }

    #[tokio::test]
    async fn a_local_only_flow_is_refused_before_a_worker_starts_and_names_the_event() {
        let dispatcher = Dispatcher::from_config(DispatchConfig::default());
        dispatcher.set_artifact_ensurer(local_only_ensurer());
        let mut request = dispatch_request(DispatchTrigger::User);
        request.event_json = Some(r#"{"name":"Fetch prices"}"#.into());

        let Err(DispatchError::LocalOnly(message)) = dispatcher.ensure_artifact(&request).await
        else {
            panic!("a local-only flow must be refused at the dispatcher's shared artifact step");
        };
        assert!(message.contains("Event \"Fetch prices\" (board \"Scraper\")"));
        assert!(message.contains("only on your own device"));

        let refusal = crate::error::ApiError::from(DispatchError::LocalOnly(message));
        assert_eq!(
            refusal.status(),
            axum::http::StatusCode::UNPROCESSABLE_ENTITY
        );
        assert_eq!(refusal.public_code(), super::LOCAL_EXECUTION_REQUIRED);
    }

    #[tokio::test]
    async fn a_local_only_run_without_an_event_names_the_board() {
        let dispatcher = Dispatcher::from_config(DispatchConfig::default());
        dispatcher.set_artifact_ensurer(local_only_ensurer());

        let Err(DispatchError::LocalOnly(message)) = dispatcher
            .ensure_artifact(&dispatch_request(DispatchTrigger::User))
            .await
        else {
            panic!("a board run is refused like an event run");
        };
        assert!(message.starts_with("Board \"Scraper\" runs only on your own device"));
    }

    #[tokio::test]
    async fn a_flow_without_local_only_nodes_passes_the_artifact_step() {
        let dispatcher = Dispatcher::from_config(DispatchConfig::default());
        dispatcher.set_artifact_ensurer(Arc::new(|_, _, _, _, _| {
            Box::pin(async {
                Ok(EnsuredArtifact {
                    path: flow_like_storage::Path::from("artifact"),
                    source_etag: None,
                    registry_fingerprint: [0; 32],
                })
            })
        }));
        dispatcher
            .ensure_artifact(&dispatch_request(DispatchTrigger::User))
            .await
            .expect("a flow the server may run is not refused");
    }

    #[tokio::test]
    async fn artifact_failure_blocks_every_run() {
        let failing_ensurer: ArtifactEnsurer = Arc::new(|_, _, _, _, _| {
            Box::pin(async { Err(flow_like_types::anyhow!("artifact unavailable")) })
        });

        // No assurer installed: nothing can be dispatched, Page run or not.
        let bare_dispatcher = Dispatcher::from_config(DispatchConfig::default());
        let mut exact_without_ensurer = dispatch_request(DispatchTrigger::User);
        exact_without_ensurer.board_etag = Some("etag-1".into());
        assert!(matches!(
            bare_dispatcher
                .ensure_artifact(&exact_without_ensurer)
                .await,
            Err(DispatchError::Artifact(_))
        ));
        assert!(matches!(
            bare_dispatcher
                .ensure_artifact(&dispatch_request(DispatchTrigger::User))
                .await,
            Err(DispatchError::Artifact(_))
        ));

        let exact_dispatcher = Dispatcher::from_config(DispatchConfig::default());
        exact_dispatcher.set_artifact_ensurer(failing_ensurer.clone());
        let mut exact = dispatch_request(DispatchTrigger::User);
        exact.board_etag = Some("etag-1".into());
        assert!(matches!(
            exact_dispatcher.ensure_artifact(&exact).await,
            Err(DispatchError::Artifact(_))
        ));

        // Ordinary runs no longer have an executor-side compile to fall back to.
        let ordinary_dispatcher = Dispatcher::from_config(DispatchConfig::default());
        ordinary_dispatcher.set_artifact_ensurer(failing_ensurer);
        let ordinary = dispatch_request(DispatchTrigger::User);
        assert!(matches!(
            ordinary_dispatcher.ensure_artifact(&ordinary).await,
            Err(DispatchError::Artifact(_))
        ));

        let dispatcher = Dispatcher::from_config(DispatchConfig::default());
        let mut reserved = dispatch_request(DispatchTrigger::User);
        reserved.board_version = Some(ETAG_BOUND_LATEST_VERSION_SENTINEL);
        assert!(matches!(
            dispatcher.ensure_artifact(&reserved).await,
            Err(DispatchError::Artifact(_))
        ));
    }

    // The saving is the point of the trigger split: on a cloud transport an
    // attended run mints credentials for it, an unattended one must not — that
    // is two `sts:AssumeRole` per dispatch on AWS for a client that will never
    // connect. The http_only issuer here cannot show the difference, so this
    // pins the decision itself.
    #[test]
    fn only_attended_triggers_are_worth_cloud_credentials() {
        assert!(DispatchTrigger::User.is_attended());
        assert!(!DispatchTrigger::System.is_attended());
        // An entry point that forgets to classify itself pays too much rather
        // than silently losing its client's replies.
        assert!(DispatchTrigger::default().is_attended());
    }

    #[test]
    fn only_unattended_event_runs_count_as_automatic() {
        let event = Some("{}".to_string());
        let mut sink = dispatch_request(DispatchTrigger::System);
        sink.event_json = event.clone();
        assert!(is_automatic_run(&sink));
        assert!(!executor_payload("job", &dispatch_request(DispatchTrigger::System)).automatic_run);

        let mut attended = dispatch_request(DispatchTrigger::User);
        attended.event_json = event.clone();
        assert!(!is_automatic_run(&attended));

        let mut replay = dispatch_request(DispatchTrigger::System);
        replay.event_json = event;
        replay.shadow = true;
        assert!(!is_automatic_run(&replay));
        assert!(executor_payload("job", &sink).automatic_run);
    }

    #[test]
    fn tenant_isolation_flag_accepts_only_documented_values() {
        for enabling in [
            "sub", "SUB", "  sub\n", "user", "user_id", "true", "1", "on", "enabled",
        ] {
            assert_eq!(
                lambda_tenant_isolation_enabled(Some(enabling)),
                Ok(true),
                "{enabling:?} should enable tenant isolation"
            );
        }

        for disabling in ["", "   ", "off", "OFF", "false", "0", "none", "disabled"] {
            assert_eq!(
                lambda_tenant_isolation_enabled(Some(disabling)),
                Ok(false),
                "{disabling:?} should disable tenant isolation"
            );
        }

        assert_eq!(lambda_tenant_isolation_enabled(None), Ok(false));

        // A typo must not read as "disabled": silently dropping the tenant id
        // would leave the operator believing runs are isolated when they share
        // execution environments.
        for typo in ["subs", "per_tenant", "yes", "sub sub"] {
            assert!(
                lambda_tenant_isolation_enabled(Some(typo)).is_err(),
                "{typo:?} should be refused rather than silently disabling"
            );
        }
    }

    /// Every character AWS accepts in `X-Amz-Tenant-Id`, per the `Invoke`
    /// constraint `[a-zA-Z0-9\._:\/=+\-@ ]+` with a length of 1..=256.
    fn is_aws_tenant_id(value: &str) -> bool {
        !value.is_empty()
            && value.len() <= 256
            && value.chars().all(|c| {
                c.is_ascii_alphanumeric()
                    || matches!(c, '.' | '_' | ':' | '/' | '=' | '+' | '-' | '@' | ' ')
            })
    }

    #[test]
    fn tenant_ids_are_aws_shaped_for_every_subject_shape() {
        let long_subject = "x".repeat(300);
        let subjects = [
            "",
            "local",
            "sink:abc123",
            "inbound:xyz789",
            "5f8d0d55-b1c4-4f3a-9c2e-0a1b2c3d4e5f",
            // Federated subjects carry `|`, which AWS's tenant charset rejects.
            "auth0|123",
            "google-oauth2|1234567890",
            "user@example.com",
            "Ünïcödé-サブジェクト",
            long_subject.as_str(),
        ];

        for subject in subjects {
            let tenant = lambda_tenant_id(subject);
            assert!(
                is_aws_tenant_id(&tenant),
                "{subject:?} produced a tenant id AWS would reject: {tenant:?}"
            );
            assert_eq!(tenant.len(), 33);
            assert_eq!(
                tenant,
                lambda_tenant_id(subject),
                "derivation must be stable across calls"
            );
        }
    }

    #[test]
    fn distinct_subjects_never_share_an_execution_environment() {
        let collision_bait = [
            "auth0|123",
            "auth0:123",
            "auth0_123",
            "auth0123",
            // AWS does not document whether tenant ids are case-folded, so the
            // derivation emits lowercase hex and distinguishes these itself.
            "Alice",
            "alice",
            "",
            "user",
        ];

        let mut seen = std::collections::HashSet::new();
        for subject in collision_bait {
            assert!(
                seen.insert(lambda_tenant_id(subject)),
                "{subject:?} collided with an earlier subject"
            );
        }
    }

    #[test]
    fn tenant_ids_are_domain_separated_from_storage_path_digests() {
        // `storage_path_segment` appends the first 12 hex characters of a bare
        // `blake3::hash(sub)`. Sharing that digest would let a storage prefix
        // confirm a tenant id for the same subject.
        let subject = "auth0|123";
        let bare = blake3::hash(subject.as_bytes()).to_hex();
        let tenant = lambda_tenant_id(subject);
        assert!(
            !tenant[1..].starts_with(&bare[..12]),
            "tenant id must not reuse the storage-path digest"
        );
    }

    mod private_bits {
        use super::super::{profile_for_dispatch, stored_profile_for_dispatch};
        use crate::entity::{profile, sea_orm_active_enums::BitType, user_bit};
        use sea_orm::{
            ActiveValue::Set, ConnectOptions, ConnectionTrait, Database, DatabaseConnection,
            EntityTrait, Schema, sea_query::Table,
        };
        use serde_json::{Value, json};

        const HUB: &str = "hub.example";
        const KEY: [u8; 32] = [7; 32];
        const ENDPOINT: &str = "https://models.internal.example/v1";
        const CREDENTIAL_KEYS: [&str; 5] = [
            "api_key",
            "service_account_json",
            "access_token",
            "headers",
            "endpoint",
        ];

        async fn database() -> DatabaseConnection {
            let mut options = ConnectOptions::new("sqlite::memory:");
            options.max_connections(1);
            let db = Database::connect(options).await.unwrap();
            db.execute_unprepared("ATTACH DATABASE ':memory:' AS public")
                .await
                .unwrap();
            let schema = Schema::new(db.get_database_backend());
            for source in [
                schema.create_table_from_entity(profile::Entity),
                schema.create_table_from_entity(user_bit::Entity),
            ] {
                let mut table = Table::create();
                table.table(source.get_table_name().unwrap().clone());
                for column in source.get_columns() {
                    table.col(column.clone());
                }
                db.execute(&table).await.unwrap();
            }
            db
        }

        async fn add_profile(db: &DatabaseConnection, id: &str, owner: &str, linked: bool) {
            let now = chrono::Utc::now().fixed_offset();
            profile::Entity::insert(profile::ActiveModel {
                id: Set(id.into()),
                user_id: Set(owner.into()),
                name: Set(id.into()),
                hub: Set(HUB.into()),
                apps: Set(linked.then(|| json!([{"app_id": "app-1"}]))),
                bit_ids: Set(Some(
                    vec![
                        format!("{HUB}:catalog-model"),
                        "alice-gpt".to_owned(),
                        "alice-codex".to_owned(),
                        "bob-claude".to_owned(),
                    ]
                    .into(),
                )),
                created_at: Set(now),
                updated_at: Set(now),
                ..Default::default()
            })
            .exec(db)
            .await
            .unwrap();
        }

        async fn add_private_bit(db: &DatabaseConnection, id: &str, owner: &str, provider: &str) {
            let now = chrono::Utc::now().fixed_offset();
            let secrets = json!({
                "api_key": format!("sk-{id}"),
                "service_account_json": format!("{{\"private_key\":\"pk-{id}\"}}"),
                "access_token": format!("at-{id}"),
                "headers": {"x-api-key": format!("hk-{id}")},
            });
            user_bit::Entity::insert(user_bit::ActiveModel {
                id: Set(id.into()),
                user_id: Set(owner.into()),
                r#type: Set(BitType::Llm),
                parameters: Set(Some(json!({
                    "context_length": 8192,
                    "provider": {
                        "provider_name": provider,
                        "model_id": "owner/model",
                        "params": {
                            "model_id": "owner/model",
                            "endpoint": ENDPOINT,
                            "api_key": format!("sk-legacy-{id}"),
                        },
                    },
                }))),
                secrets_encrypted: Set(Some(crate::utils::crypto::encrypt_secret(
                    &secrets.to_string(),
                    &KEY,
                ))),
                created_at: Set(now),
                updated_at: Set(now),
                ..Default::default()
            })
            .exec(db)
            .await
            .unwrap();
        }

        async fn library() -> DatabaseConnection {
            let db = database().await;
            add_profile(&db, "alice-first", "alice", false).await;
            add_profile(&db, "alice-linked", "alice", true).await;
            add_profile(&db, "bob-profile", "bob", true).await;
            add_private_bit(&db, "alice-gpt", "alice", "custom:openai").await;
            add_private_bit(&db, "alice-codex", "alice", "custom:codex").await;
            add_private_bit(&db, "bob-claude", "bob", "custom:anthropic").await;
            db
        }

        async fn ciphertexts(db: &DatabaseConnection) -> Vec<String> {
            user_bit::Entity::find()
                .all(db)
                .await
                .unwrap()
                .into_iter()
                .filter_map(|row| row.secrets_encrypted)
                .collect()
        }

        fn custom_bit_ids(profile: &Value) -> Vec<&str> {
            let mut ids: Vec<&str> = profile["custom_bits"]
                .as_array()
                .unwrap()
                .iter()
                .map(|bit| bit["id"].as_str().unwrap())
                .collect();
            ids.sort_unstable();
            ids
        }

        fn assert_secret_free(profile: &Value, ciphertexts: &[String]) {
            for bit in profile["custom_bits"].as_array().unwrap() {
                let params = bit["parameters"]["provider"]["params"].as_object().unwrap();
                for key in CREDENTIAL_KEYS {
                    assert!(!params.contains_key(key), "{} kept {key}", bit["id"]);
                }
            }
            let serialized = profile.to_string();
            for leaked in ["sk-", "pk-", "at-", "hk-", "models.internal.example"] {
                assert!(!serialized.contains(leaked), "dispatch carried {leaked}");
            }
            for ciphertext in ciphertexts {
                assert!(!serialized.contains(ciphertext.as_str()));
            }
        }

        #[tokio::test]
        async fn dispatched_profiles_carry_only_the_users_own_bits_without_credentials() {
            let db = library().await;
            let ciphertexts = ciphertexts(&db).await;

            let profile = profile_for_dispatch(&db, HUB, "alice", Some("alice-first"), "app-1")
                .await
                .unwrap();
            assert_eq!(profile["id"], "alice-first");
            assert_eq!(custom_bit_ids(&profile), ["alice-codex", "alice-gpt"]);
            assert_eq!(
                profile["custom_bits"][0]["parameters"]["provider"]["params"],
                json!({"model_id": "owner/model"})
            );
            assert_secret_free(&profile, &ciphertexts);

            let linked = profile_for_dispatch(&db, HUB, "alice", None, "app-1")
                .await
                .unwrap();
            assert_eq!(linked["id"], "alice-linked");
            assert_secret_free(&linked, &ciphertexts);
        }

        #[tokio::test]
        async fn sink_profiles_follow_the_run_as_user() {
            let db = library().await;
            let ciphertexts = ciphertexts(&db).await;
            let mut stored = profile_for_dispatch(&db, HUB, "bob", None, "app-1")
                .await
                .unwrap();
            stored["custom_bits"][0]["parameters"]["provider"]["params"]["api_key"] =
                json!("sk-stored");

            let as_alice =
                stored_profile_for_dispatch(&db, HUB, Some(&stored), "app-1", Some("alice"))
                    .await
                    .unwrap();
            assert_eq!(as_alice["id"], "alice-linked");
            assert_eq!(custom_bit_ids(&as_alice), ["alice-codex", "alice-gpt"]);
            assert_secret_free(&as_alice, &ciphertexts);

            let picked = json!({"id": "alice-first", "custom_bits": stored["custom_bits"]});
            let as_alice =
                stored_profile_for_dispatch(&db, HUB, Some(&picked), "app-1", Some("alice"))
                    .await
                    .unwrap();
            assert_eq!(as_alice["id"], "alice-first");
            assert_eq!(custom_bit_ids(&as_alice), ["alice-codex", "alice-gpt"]);
            assert_secret_free(&as_alice, &ciphertexts);

            let as_bob = stored_profile_for_dispatch(&db, HUB, None, "app-1", Some("bob"))
                .await
                .unwrap();
            assert_eq!(as_bob["id"], "bob-profile");
            assert_eq!(custom_bit_ids(&as_bob), ["bob-claude"]);
            assert_secret_free(&as_bob, &ciphertexts);
        }

        #[tokio::test]
        async fn sinks_without_run_as_dispatch_no_private_bits() {
            let db = library().await;
            let mut stored = profile_for_dispatch(&db, HUB, "bob", None, "app-1")
                .await
                .unwrap();
            stored["custom_bits"][0]["parameters"]["provider"]["params"]["api_key"] =
                json!("sk-stored");

            let snapshot = stored_profile_for_dispatch(&db, HUB, Some(&stored), "app-1", None)
                .await
                .unwrap();
            assert_eq!(snapshot["custom_bits"], json!([]));
            assert_eq!(snapshot["id"], stored["id"]);
            assert_eq!(snapshot["bits"], stored["bits"]);
            assert!(!snapshot.to_string().contains("sk-stored"));

            assert!(
                stored_profile_for_dispatch(&db, HUB, None, "app-1", None)
                    .await
                    .is_none()
            );
        }
    }
}

/// A dispatch request rebuilt from a staged executor payload, for a retried run with its own identity.
fn request_from_payload(
    payload: flow_like_types::dispatch::DispatchPayload,
    run_id: String,
    jwt: String,
) -> DispatchRequest {
    let custom_bit_owner = super::jwt::verify(&jwt)
        .ok()
        .and_then(|claims| claims.custom_bits_owner);
    let trigger = if payload.automatic_run {
        DispatchTrigger::System
    } else {
        DispatchTrigger::User
    };
    DispatchRequest {
        run_id,
        app_id: payload.app_id,
        board_id: payload.board_id,
        board_version: payload
            .board_etag
            .is_none()
            .then_some(payload.board_version)
            .flatten(),
        board_etag: payload.board_etag,
        node_id: payload.node_id,
        event_json: payload.event_json,
        payload: payload.payload,
        user_id: payload.user_id,
        credentials_json: match payload.credentials {
            serde_json::Value::String(raw) => raw,
            other => other.to_string(),
        },
        jwt,
        callback_url: payload.callback_url,
        oauth_tokens: payload.oauth_tokens.and_then(|tokens| {
            tokens
                .into_iter()
                .map(|(key, token)| serde_json::to_value(token).ok().map(|value| (key, value)))
                .collect()
        }),
        stream_state: payload.stream_state,
        execution_mode: payload
            .execution_mode
            .as_deref()
            .and_then(flow_like::flow::execution::ExecutionMode::parse),
        runtime_variables: payload
            .runtime_variables
            .and_then(|value| serde_json::from_value(value).ok()),
        user_context: payload
            .user_context
            .and_then(|value| serde_json::from_value(value).ok()),
        profile: payload.profile,
        custom_bit_owner,
        wasm_packages: payload.wasm_packages,
        channel: None,
        trigger,
        shadow: payload.shadow,
        artifact: None,
    }
}
