//! A separately invoked API Lambda owns hosted inference. The HTTP caller reads
//! retained response chunks. Dropping that reader stops a streaming chat job's provider
//! request; usage is settled either way.

use super::relay::{self, HostedProvider, UsageRequestContext};
use crate::{
    error::ApiError,
    state::AppState,
    usage_accounting::{
        STATUS_UNKNOWN_USAGE, UsageInvocationSettlement, settle_hosted_usage_invocation,
    },
};
use axum::{
    Extension, Json,
    body::Body,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use chrono::{DateTime, Utc};
use flow_like::flow_like_model_provider::provider::ModelApiSurface;
use flow_like_storage::Path as StorePath;
use flow_like_storage::files::store::FlowLikeStore;
use flow_like_storage::object_store::ObjectStoreExt;
use flow_like_types::Bytes;
use futures_util::StreamExt;
use sea_orm::{ConnectionTrait, DatabaseBackend, Statement};
use serde::{Deserialize, Serialize};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

const MAX_RESPONSE_BYTES: usize = 16 * 1024 * 1024;
/// Evidence for an invocation lands within minutes; until then recovery retries quickly.
const FRESH_RECOVERY_WINDOW_SECS: i64 = 3_600;
/// Older rows that still hold `pending`/`unknown_usage` rarely change on replay
/// (`unknown_usage` keeps its applied receipt), so they are revisited this rarely.
const STALE_RECOVERY_INTERVAL_SECS: i64 = 6 * 3_600;
/// Written by a reader that left before its job finished.
const ABANDONED_MARKER: &str = "abandoned";
/// How often a streaming chat job checks whether its reader left.
const ABANDON_POLL_INTERVAL: Duration = Duration::from_secs(2);

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct HostedAiJob {
    pub operation_id: String,
    pub request: HostedWork,
    pub deadline: DateTime<Utc>,
    #[serde(default)]
    pub pace: JobPace,
    #[serde(default)]
    pub created_at: Option<DateTime<Utc>>,
}

/// How eagerly a job's result is flushed by the worker and polled by the HTTP reader.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum JobPace {
    #[default]
    Standard,
    Fast,
}

impl JobPace {
    /// A fast job's first data after a quiet interval goes out at once instead of at the next
    /// tick, so a spoken reply's first words do not wait for the batching. A steady stream
    /// still writes at most once per interval.
    fn flushes_on_arrival(self, since_flush: Duration) -> bool {
        self == Self::Fast && since_flush >= self.flush_interval()
    }

    fn flush_interval(self) -> Duration {
        match self {
            Self::Fast => Duration::from_millis(250),
            Self::Standard => Duration::from_millis(750),
        }
    }
}

/// Wait between polls, given the time since the reader last saw progress (a new head or chunk).
fn poll_delay(pace: JobPace, since_progress: Duration) -> Duration {
    let millis = match pace {
        JobPace::Fast => match since_progress.as_millis() {
            0..3_000 => 100,
            3_000..15_000 => 200,
            _ => 400,
        },
        JobPace::Standard => match since_progress.as_millis() {
            0..2_000 => 200,
            2_000..10_000 => 500,
            _ => 1_000,
        },
    };
    Duration::from_millis(millis)
}

impl HostedAiJob {
    /// Audio jobs are `Fast`; use `with_pace` for other latency-sensitive jobs.
    pub(crate) fn new(operation_id: String, request: HostedWork, deadline: DateTime<Utc>) -> Self {
        let pace = if matches!(request, HostedWork::Audio(_)) {
            JobPace::Fast
        } else {
            JobPace::Standard
        };
        Self {
            operation_id,
            request,
            deadline,
            pace,
            created_at: Some(Utc::now()),
        }
    }

    pub(crate) fn with_pace(mut self, pace: JobPace) -> Self {
        self.pace = pace;
        self
    }
}

struct ReadLatency {
    id: String,
    pace: JobPace,
    started: Instant,
    first_head_ms: Option<u64>,
    first_chunk_ms: Option<u64>,
    head_gets: u64,
    idle_head_gets: u64,
    chunk_gets: u64,
    response_bytes: u64,
    completed: bool,
}

impl Drop for ReadLatency {
    fn drop(&mut self) {
        tracing::info!(
            target: "hosted_job_latency",
            operation_id = %self.id,
            pace = ?self.pace,
            first_head_ms = self.first_head_ms.unwrap_or_default(),
            head_received = self.first_head_ms.is_some(),
            first_chunk_ms = ?self.first_chunk_ms,
            total_ms = self.started.elapsed().as_millis() as u64,
            head_gets = self.head_gets,
            idle_head_gets = self.idle_head_gets,
            chunk_gets = self.chunk_gets,
            response_bytes = self.response_bytes,
            completed = self.completed,
            "Hosted AI response read"
        );
    }
}

/// Marks the job abandoned when its reader leaves before the job finished, so a streaming
/// chat job stops its provider request and settles on what it streamed.
struct AbandonOnDrop {
    bucket: Arc<FlowLikeStore>,
    id: String,
    finished: bool,
}

impl Drop for AbandonOnDrop {
    fn drop(&mut self) {
        if self.finished {
            return;
        }
        let Ok(runtime) = flow_like_types::tokio::runtime::Handle::try_current() else {
            return;
        };
        let bucket = self.bucket.clone();
        let id = std::mem::take(&mut self.id);
        runtime.spawn(async move {
            if let Err(error) = mark_abandoned(&bucket, &id).await {
                tracing::warn!(operation_id = %id, %error, "Could not mark an abandoned hosted AI job");
            }
        });
    }
}

async fn mark_abandoned(bucket: &FlowLikeStore, id: &str) -> Result<(), ApiError> {
    bucket
        .put(&job_path(id, ABANDONED_MARKER)?, Bytes::new())
        .await?;
    Ok(())
}

async fn abandoned(bucket: &FlowLikeStore, id: &str) -> bool {
    match job_path(id, ABANDONED_MARKER) {
        Ok(path) => bucket.as_generic().head(&path).await.is_ok(),
        Err(_) => false,
    }
}

/// A Lambda never sees its caller's connection close, so a caller that stops reading a streamed
/// reply says so here; the worker then stops the provider request within a poll.
#[utoipa::path(
    post,
    path = "/chat/operations/{operation_id}/abandon",
    tag = "chat",
    params(("operation_id" = String, Path, description = "The operation named by the `x-flow-like-operation-id` header of a streamed model reply")),
    description = "Stop a streamed model reply you no longer read. The model stops generating, and usage is settled on what it streamed.",
    responses(
        (status = 204, description = "The reply is stopping, or had already ended"),
        (status = 404, description = "No streamed model reply of yours has this operation")
    )
)]
pub(crate) async fn abandon(
    State(state): State<AppState>,
    Extension(user): Extension<crate::middleware::jwt::AppUser>,
    headers: HeaderMap,
    Path(operation_id): Path<String>,
) -> Result<StatusCode, ApiError> {
    let caller = relay::resolve_usage_context(&state, &user, &headers).await?;
    abandon_job(&state.meta_bucket, &operation_id, &caller).await
}

async fn abandon_job(
    bucket: &FlowLikeStore,
    operation_id: &str,
    caller: &UsageRequestContext,
) -> Result<StatusCode, ApiError> {
    let Some(job) = read_stored_json::<HostedAiJob>(bucket, operation_id, "request.json").await?
    else {
        return Ok(StatusCode::NO_CONTENT);
    };
    let HostedWork::Chat {
        stream: true,
        context,
        ..
    } = &job.request
    else {
        return Err(ApiError::NOT_FOUND);
    };
    let same_caller = context.user_id == caller.user_id
        && context.bot_id == caller.bot_id
        && context.technical_user_id == caller.technical_user_id;
    if job.operation_id != operation_id || !same_caller {
        return Err(ApiError::NOT_FOUND);
    }
    mark_abandoned(bucket, operation_id).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[allow(
    clippy::large_enum_variant,
    reason = "one per queued job, serialized right away"
)]
pub(crate) enum HostedWork {
    Chat {
        // Old API-key jobs remain readable, but cannot gain IAM access without
        // a catalog ID that can be authorized again at execution time.
        #[serde(default)]
        bit_id: Option<String>,
        body: serde_json::Value,
        responses_api: bool,
        #[serde(default)]
        systemone_api: bool,
        stream: bool,
        provider: HostedProvider,
        model_id: String,
        context: UsageRequestContext,
    },
    Embedding(crate::routes::embeddings::embed::HostedEmbeddingJob),
    Image(crate::routes::images::HostedImageJob),
    Audio(crate::routes::audio::HostedAudioJob),
    GlobalAssistant {
        payload: serde_json::Value,
        sub: String,
        token: String,
        usage: crate::routes::ai::global_chat::AssistantUsage,
    },
    Copilot {
        payload: serde_json::Value,
        sub: String,
        token: String,
        usage: crate::routes::ai::global_chat::AssistantUsage,
        board_format: u32,
    },
    /// A run's call to its owner's private model. The worker decrypts the key when it runs.
    CustomBit(crate::routes::execution::models::RelayCall),
    /// A server bot's turn: an enqueue-only entry. The invocation claims the turn on the ledger,
    /// which drops duplicate invocations, and answers it in the conversation instead of a stream.
    BotTurn {
        turn_id: String,
    },
}

fn initial_request_started(work: &HostedWork) -> bool {
    !matches!(
        work,
        HostedWork::Chat { .. } | HostedWork::Image(_) | HostedWork::Audio(_)
    )
}

fn response_limit(work: &HostedWork) -> usize {
    if matches!(work, HostedWork::Audio(_)) {
        flow_like::flow_like_model_provider::audio::MAX_AUDIO_BYTES
    } else {
        MAX_RESPONSE_BYTES
    }
}

fn remaining_request_ms(job: &HostedAiJob) -> Result<u64, ApiError> {
    let remaining = (job.deadline - Utc::now()).num_milliseconds();
    if remaining <= 0 {
        return Err(ApiError::service_unavailable(
            "Hosted AI dispatch deadline expired",
        ));
    }
    Ok(remaining as u64)
}

pub(crate) fn apply_worker_tariff(rate: &mut crate::usage_accounting::HostedRateSnapshot) {
    if enabled() {
        rate.api_micro_usd_per_million_ms = rate
            .api_micro_usd_per_million_ms
            .saturating_mul(2)
            .saturating_add(24_000);
        rate.serving_request_micro_usd = rate.serving_request_micro_usd.saturating_add(32);
        rate.version.push_str("+durable-stream-v1");
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct StreamHead {
    chunks: u64,
    status: u16,
    content_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    retry_after: Option<String>,
    done: bool,
    error: Option<String>,
}

fn job_path(id: &str, suffix: &str) -> Result<StorePath, ApiError> {
    if id.is_empty()
        || id.len() > 128
        || !id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
    {
        return Err(ApiError::bad_request("Invalid hosted AI operation ID"));
    }
    Ok(StorePath::from(format!("system/hosted-ai/{id}/{suffix}")))
}

async fn write_json(
    state: &AppState,
    id: &str,
    suffix: &str,
    value: &impl Serialize,
) -> Result<(), ApiError> {
    let bytes = serde_json::to_vec(value)?;
    state
        .meta_bucket
        .put(&job_path(id, suffix)?, Bytes::from(bytes))
        .await?;
    Ok(())
}

async fn read_json<T: for<'de> Deserialize<'de>>(
    state: &AppState,
    id: &str,
    suffix: &str,
) -> Result<Option<T>, ApiError> {
    read_stored_json(&state.meta_bucket, id, suffix).await
}

async fn read_stored_json<T: for<'de> Deserialize<'de>>(
    bucket: &FlowLikeStore,
    id: &str,
    suffix: &str,
) -> Result<Option<T>, ApiError> {
    let response = match bucket.as_generic().get(&job_path(id, suffix)?).await {
        Ok(response) => response,
        Err(flow_like_storage::object_store::Error::NotFound { .. }) => return Ok(None),
        Err(error) => return Err(ApiError::internal_error(error.into())),
    };
    let bytes = response.bytes().await?;
    Ok(Some(serde_json::from_slice(&bytes)?))
}

pub(crate) fn enabled() -> bool {
    cfg!(feature = "lambda")
        && (std::env::var_os("AWS_LAMBDA_FUNCTION_NAME").is_some()
            || std::env::var_os("FLOWLIKE_HOSTED_AI_WORKER_FUNCTION").is_some())
}

pub(crate) async fn store_usage_receipt(
    state: &AppState,
    id: &str,
    settlement: &UsageInvocationSettlement,
) -> Result<(), ApiError> {
    let name = if matches!(
        settlement.status,
        crate::usage_accounting::STATUS_COMPLETED | crate::usage_accounting::STATUS_FAILED
    ) {
        "terminal-usage.json"
    } else {
        "pending-usage.json"
    };
    let hash = blake3::hash(id.as_bytes()).to_hex();
    let mut receipt = serde_json::to_value(settlement)?;
    // Error bodies can contain echoed user input. Billing recovery needs the
    // status and usage fields; keep provider error text out of retained evidence.
    receipt["error"] = serde_json::Value::Null;
    state
        .meta_bucket
        .put(
            &StorePath::from(format!("system/quota/{hash}/hosted-{name}")),
            Bytes::from(serde_json::to_vec(&receipt)?),
        )
        .await?;
    Ok(())
}

async fn read_usage_receipt(
    state: &AppState,
    id: &str,
    terminal: bool,
) -> Result<Option<serde_json::Value>, ApiError> {
    let hash = blake3::hash(id.as_bytes()).to_hex();
    let name = if terminal { "terminal" } else { "pending" };
    let path = StorePath::from(format!("system/quota/{hash}/hosted-{name}-usage.json"));
    match state.meta_bucket.as_generic().get(&path).await {
        Ok(response) => Ok(Some(serde_json::from_slice(&response.bytes().await?)?)),
        Err(flow_like_storage::object_store::Error::NotFound { .. }) => Ok(None),
        Err(error) => Err(ApiError::internal_error(error.into())),
    }
}

fn decode_usage_receipt(value: serde_json::Value) -> Result<UsageInvocationSettlement, ApiError> {
    use crate::usage_accounting::{STATUS_COMPLETED, STATUS_FAILED};
    let status = match value.get("status").and_then(serde_json::Value::as_str) {
        Some(STATUS_COMPLETED) => STATUS_COMPLETED,
        Some(STATUS_FAILED) => STATUS_FAILED,
        Some(STATUS_UNKNOWN_USAGE) => STATUS_UNKNOWN_USAGE,
        _ => return Err(ApiError::internal("Invalid hosted usage receipt status")),
    };
    let number = |key: &str| {
        value
            .get(key)
            .and_then(serde_json::Value::as_i64)
            .filter(|n| *n >= 0)
            .ok_or_else(|| ApiError::internal("Invalid hosted usage receipt amount"))
    };
    Ok(UsageInvocationSettlement {
        status,
        input_tokens: number("input_tokens")?,
        output_tokens: number("output_tokens")?,
        embedding_tokens: number("embedding_tokens")?,
        cost_micro_dollars: number("cost_micro_dollars")?,
        latency_ms: value.get("latency_ms").and_then(serde_json::Value::as_f64),
        provider_request_id: value
            .get("provider_request_id")
            .and_then(serde_json::Value::as_str)
            .map(ToOwned::to_owned),
        raw_usage: value.get("raw_usage").filter(|v| !v.is_null()).cloned(),
        error: value
            .get("error")
            .and_then(serde_json::Value::as_str)
            .map(ToOwned::to_owned),
    })
}

/// Replay only accounting evidence. No provider call belongs in this recovery path.
pub(crate) async fn recover_usage_receipts(state: &AppState) -> Result<u64, ApiError> {
    let started = Instant::now();
    let now = Utc::now();
    let rows = state.db.query_all_raw(Statement::from_sql_and_values(DatabaseBackend::Postgres,
        "SELECT i.id,i.\"createdAt\",i.\"rawUsage\",q.status AS quota_status,q.\"ownerId\" FROM \"UsageInvocation\" i LEFT JOIN \"QuotaOperation\" q ON q.id=i.id WHERE i.status IN ('pending','unknown_usage') AND i.\"updatedAt\"<$1 AND (i.\"createdAt\">$2 OR i.\"updatedAt\"<$3) ORDER BY i.\"updatedAt\" LIMIT 25",
        [
            (now - chrono::Duration::seconds(30)).fixed_offset().into(),
            (now - chrono::Duration::seconds(FRESH_RECOVERY_WINDOW_SECS)).fixed_offset().into(),
            (now - chrono::Duration::seconds(STALE_RECOVERY_INTERVAL_SECS)).fixed_offset().into(),
        ])).await?;
    let mut recovered = 0;
    for row in rows {
        if started.elapsed() >= Duration::from_secs(20) {
            break;
        }
        let id: String = row.try_get("", "id")?;
        // Rotate before external IO, including corrupt or missing evidence.
        state.db.execute_raw(Statement::from_sql_and_values(DatabaseBackend::Postgres,
            "UPDATE \"UsageInvocation\" SET \"updatedAt\"=$2 WHERE id=$1 AND status IN ('pending','unknown_usage')",
            [id.clone().into(),Utc::now().fixed_offset().into()])).await?;
        let orphan_expired = row.try_get::<Option<String>>("", "quota_status")?.is_none()
            && row.try_get::<chrono::DateTime<chrono::FixedOffset>>("", "createdAt")?
                < (Utc::now() - chrono::Duration::minutes(15)).fixed_offset()
            && row
                .try_get::<Option<serde_json::Value>>("", "rawUsage")?
                .as_ref()
                .and_then(|usage| usage.get("accounting"))
                .and_then(|rate| {
                    serde_json::from_value::<crate::usage_accounting::HostedRateSnapshot>(
                        rate.clone(),
                    )
                    .ok()
                })
                .is_some_and(|rate| rate.validate().is_ok());
        let unstarted = orphan_expired
            || (row
                .try_get::<Option<String>>("", "quota_status")?
                .as_deref()
                == Some("finalized")
                && row.try_get::<Option<String>>("", "ownerId")?.is_none());
        let outcome = flow_like_types::tokio::time::timeout(Duration::from_secs(3), async {
            if unstarted {
                crate::usage_accounting::release_unstarted_hosted(&state.db, state.db_dialect, &id)
                    .await?;
                return Ok::<_, ApiError>(true);
            }
            let receipt = match read_usage_receipt(state, &id, true).await? {
                Some(receipt) => Some(receipt),
                None => read_usage_receipt(state, &id, false).await?,
            };
            if let Some(receipt) = receipt {
                crate::usage_accounting::apply_hosted_usage_settlement(
                    state,
                    &id,
                    decode_usage_receipt(receipt)?,
                )
                .await?;
                return Ok(true);
            }
            Ok(false)
        })
        .await;
        match outcome {
            Ok(Ok(true)) => recovered += 1,
            Ok(Ok(false)) => {}
            Ok(Err(error)) => {
                tracing::warn!(operation_id=%id,%error,"Hosted usage evidence could not be replayed")
            }
            Err(_) => tracing::warn!(operation_id=%id,"Hosted usage recovery timed out"),
        }
    }
    Ok(recovered)
}

/// Recovery repeats delivery only. Started provider requests are never dispatched again.
pub(crate) async fn recover_queued(state: &AppState) -> Result<u64, ApiError> {
    if !enabled() {
        return Ok(0);
    }
    let started = Instant::now();
    let now = Utc::now().timestamp_millis();
    let rows=state.db.query_all_raw(Statement::from_sql_and_values(DatabaseBackend::Postgres,
        "SELECT id FROM \"QuotaOperation\" WHERE status='reserved' AND kind IN ('llm','embedding','image_generation','audio_transcription','audio_speech','assistant') AND \"updatedAt\"<$1 AND deadline>$2 ORDER BY \"updatedAt\" LIMIT 20",
        [(now-30_000).into(),now.into()])).await?;
    let mut dispatched = 0;
    for row in rows {
        if started.elapsed() >= Duration::from_secs(20) {
            break;
        }
        let id: String = row.try_get("", "id")?;
        state
            .db
            .execute_raw(Statement::from_sql_and_values(
                DatabaseBackend::Postgres,
                "UPDATE \"QuotaOperation\" SET \"updatedAt\"=$2 WHERE id=$1 AND status='reserved'",
                [id.clone().into(), Utc::now().timestamp_millis().into()],
            ))
            .await?;
        let outcome = flow_like_types::tokio::time::timeout(Duration::from_secs(5), async {
            let Some(job) = read_json::<HostedAiJob>(state, &id, "request.json").await? else {
                return Ok::<_, ApiError>(false);
            };
            if job.operation_id != id {
                return Err(ApiError::internal("Hosted dispatch identity mismatch"));
            }
            invoke(state, &id).await?;
            Ok(true)
        })
        .await;
        match outcome {
            Ok(Ok(true)) => dispatched += 1,
            Ok(Ok(false)) => {}
            Ok(Err(error)) => {
                tracing::warn!(operation_id=%id,%error,"Hosted dispatch remains pending")
            }
            Err(_) => tracing::warn!(operation_id=%id,"Hosted dispatch recovery timed out"),
        }
    }
    Ok(dispatched)
}

#[cfg(feature = "lambda")]
fn worker_event(id: &str, token: &str) -> serde_json::Value {
    let path = format!("/api/v1/maintenance/hosted-ai/{id}");
    serde_json::json!({
        "version":"2.0", "routeKey":"$default", "rawPath":path, "rawQueryString":"",
        "headers":{"authorization":format!("Bearer {token}"),"content-type":"application/json"},
        "requestContext":{"accountId":"internal","apiId":"flow-like-internal","domainName":"lambda.internal",
            "domainPrefix":"internal","http":{"method":"POST","path":path,"protocol":"HTTP/1.1","sourceIp":"127.0.0.1","userAgent":"flow-like-hosted-ai-worker"},
            "requestId":id,"routeKey":"$default","stage":"$default","timeEpoch":Utc::now().timestamp_millis()},
        "body":"{}", "isBase64Encoded":false
    })
}

#[cfg(feature = "lambda")]
static LAMBDA_CLIENT: flow_like_types::tokio::sync::OnceCell<aws_sdk_lambda::Client> =
    flow_like_types::tokio::sync::OnceCell::const_new();

#[cfg(feature = "lambda")]
async fn invoke(state: &AppState, id: &str) -> Result<(), ApiError> {
    let token = state.maintenance_token.as_deref().ok_or_else(|| {
        ApiError::service_unavailable("Hosted AI worker authentication is not configured")
    })?;
    let function = std::env::var("FLOWLIKE_HOSTED_AI_WORKER_FUNCTION")
        .or_else(|_| std::env::var("AWS_LAMBDA_FUNCTION_NAME"))
        .map_err(|_| {
            ApiError::service_unavailable("Hosted AI worker function is not configured")
        })?;
    let event = worker_event(id, token);
    let client = LAMBDA_CLIENT
        .get_or_init(|| async {
            let config = aws_config::load_defaults(aws_config::BehaviorVersion::latest()).await;
            aws_sdk_lambda::Client::new(&config)
        })
        .await;
    let response = client
        .invoke()
        .function_name(function)
        .invocation_type(aws_sdk_lambda::types::InvocationType::Event)
        .payload(aws_sdk_lambda::primitives::Blob::new(serde_json::to_vec(
            &event,
        )?))
        .send()
        .await
        .map_err(|error| ApiError::internal(format!("Hosted AI dispatch failed: {error}")))?;
    if response.status_code() != 202 {
        return Err(ApiError::internal(
            "Hosted AI worker did not accept the operation",
        ));
    }
    Ok(())
}

#[cfg(not(feature = "lambda"))]
async fn invoke(_state: &AppState, _id: &str) -> Result<(), ApiError> {
    Err(ApiError::internal(
        "Hosted AI Lambda dispatch is unavailable",
    ))
}

/// Asks the hosted worker to drive a queued server bot turn and returns without waiting. The
/// job carries only the turn's id, and a request already stored for it is kept: the worker's
/// claim on the ledger decides which invocation runs it.
pub(crate) async fn enqueue_bot_turn(state: &AppState, turn_id: &str) -> Result<(), ApiError> {
    let job = HostedAiJob::new(
        turn_id.to_string(),
        HostedWork::BotTurn {
            turn_id: turn_id.to_string(),
        },
        Utc::now() + chrono::Duration::minutes(15),
    );
    let data = Bytes::from(serde_json::to_vec(&job)?);
    let stored = state
        .meta_bucket
        .as_generic()
        .put_opts(
            &job_path(turn_id, "request.json")?,
            data.into(),
            flow_like_storage::object_store::PutOptions {
                mode: flow_like_storage::object_store::PutMode::Create,
                ..Default::default()
            },
        )
        .await;
    match stored {
        Ok(_) | Err(flow_like_storage::object_store::Error::AlreadyExists { .. }) => {}
        Err(error) => return Err(error.into()),
    }
    invoke(state, turn_id).await
}

pub(crate) async fn dispatch(state: AppState, job: HostedAiJob) -> Result<Response, ApiError> {
    // Unique server-created operation IDs plus create-only storage prevent an
    // accepted worker from observing a changed prompt or billing identity.
    let data = Bytes::from(serde_json::to_vec(&job)?);
    state
        .meta_bucket
        .as_generic()
        .put_opts(
            &job_path(&job.operation_id, "request.json")?,
            data.into(),
            flow_like_storage::object_store::PutOptions {
                mode: flow_like_storage::object_store::PutMode::Create,
                ..Default::default()
            },
        )
        .await?;
    invoke(&state, &job.operation_id).await?;
    read_response(
        state.meta_bucket.clone(),
        job.operation_id,
        job.deadline,
        job.pace,
    )
    .await
}

async fn read_response(
    bucket: Arc<FlowLikeStore>,
    id: String,
    deadline: DateTime<Utc>,
    pace: JobPace,
) -> Result<Response, ApiError> {
    let reader_deadline = deadline + chrono::Duration::seconds(30);
    let waited = Instant::now();
    let abandon = AbandonOnDrop {
        bucket: bucket.clone(),
        id: id.clone(),
        finished: false,
    };
    let mut latency = ReadLatency {
        id: id.clone(),
        pace,
        started: waited,
        first_head_ms: None,
        first_chunk_ms: None,
        head_gets: 0,
        idle_head_gets: 0,
        chunk_gets: 0,
        response_bytes: 0,
        completed: false,
    };
    let head = loop {
        latency.head_gets += 1;
        if let Some(head) = read_stored_json::<StreamHead>(&bucket, &id, "head.json").await? {
            latency.first_head_ms = Some(waited.elapsed().as_millis() as u64);
            tracing::debug!(
                operation_id = %id,
                first_head_ms = waited.elapsed().as_millis() as u64,
                "Hosted AI first head.json read"
            );
            break head;
        }
        latency.idle_head_gets += 1;
        if Utc::now() >= reader_deadline {
            return Err(ApiError::service_unavailable(
                "Hosted AI is still being reconciled. Check your usage before retrying.",
            ));
        }
        flow_like_types::tokio::time::sleep(poll_delay(pace, waited.elapsed())).await;
    };
    let mut last_progress = Instant::now();
    let status = StatusCode::from_u16(head.status).unwrap_or(StatusCode::BAD_GATEWAY);
    let content_type = head.content_type.clone();
    let retry_after = head.retry_after.clone();
    let operation_header = id.clone();
    let stream = async_stream::stream! {
        // Keep the drop guards with the body through completion or cancellation.
        let mut latency = latency;
        let mut abandon = abandon;
        let mut next = 0;
        let mut head = head;
        loop {
            while next < head.chunks {
                latency.chunk_gets += 1;
                let chunk = async {
                    let path = job_path(&id, &format!("chunks/{next:08}"))?;
                    Ok::<_, ApiError>(bucket.as_generic().get(&path).await?.bytes().await?)
                }.await;
                match chunk {
                    Ok(chunk) => {
                        latency.response_bytes += chunk.len() as u64;
                        last_progress = Instant::now();
                        if latency.first_chunk_ms.is_none() {
                            latency.first_chunk_ms = Some(latency.started.elapsed().as_millis() as u64);
                        }
                        yield Ok::<Bytes, std::io::Error>(chunk)
                    }
                    Err(error) => { yield Err(std::io::Error::other(error.to_string())); return; }
                }
                next += 1;
            }
            if head.done {
                abandon.finished = true;
                latency.completed = head.error.is_none();
                if let Some(error) = &head.error { yield Err(std::io::Error::other(error.clone())); }
                break;
            }
            if Utc::now() >= reader_deadline {
                yield Err(std::io::Error::other("Hosted AI worker deadline exceeded; usage remains reserved"));
                break;
            }
            flow_like_types::tokio::time::sleep(poll_delay(pace, last_progress.elapsed())).await;
            latency.head_gets += 1;
            match read_stored_json::<StreamHead>(&bucket, &id, "head.json").await {
                Ok(Some(updated)) => {
                    if updated.chunks != head.chunks || updated.done != head.done {
                        last_progress = Instant::now();
                    } else {
                        latency.idle_head_gets += 1;
                    }
                    head = updated;
                }
                Ok(None) => { latency.idle_head_gets += 1; },
                Err(error) => { yield Err(std::io::Error::other(error.to_string())); break; }
            }
        }
    };
    let mut response = Response::builder()
        .status(status)
        .header("content-type", content_type)
        .header(
            flow_like::flow_like_model_provider::authorization::HOSTED_OPERATION_HEADER,
            operation_header,
        );
    if let Some(retry_after) = retry_after {
        response = response.header("retry-after", retry_after);
    }
    response
        .body(Body::from_stream(stream))
        .map_err(|error| ApiError::internal(error.to_string()))
}

async fn flush(
    state: &AppState,
    id: &str,
    head: &mut StreamHead,
    buffer: &mut Vec<u8>,
) -> Result<(), ApiError> {
    if buffer.is_empty() {
        return Ok(());
    }
    state
        .meta_bucket
        .put(
            &job_path(id, &format!("chunks/{:08}", head.chunks))?,
            Bytes::from(std::mem::take(buffer)),
        )
        .await?;
    head.chunks += 1;
    write_json(state, id, "head.json", head).await
}

async fn retain_failure(
    bucket: &FlowLikeStore,
    id: &str,
    error: ApiError,
    provider_request_started: bool,
) -> Result<(), ApiError> {
    let head = match read_stored_json::<StreamHead>(bucket, id, "head.json").await? {
        Some(mut head) => {
            // The reader may already have received these headers and chunks.
            head.done = true;
            head.error = Some(if provider_request_started {
                "Hosted AI response was interrupted; usage is being reconciled".into()
            } else {
                "Hosted AI request could not be started".into()
            });
            head
        }
        None => {
            // Before headers are published, return the same public error as the direct route.
            let response = error.into_response();
            let head = StreamHead {
                chunks: 1,
                status: response.status().as_u16(),
                content_type: "application/json".into(),
                retry_after: response
                    .headers()
                    .get("retry-after")
                    .and_then(|value| value.to_str().ok())
                    .map(ToOwned::to_owned),
                done: true,
                error: None,
            };
            let body = axum::body::to_bytes(response.into_body(), MAX_RESPONSE_BYTES)
                .await
                .map_err(|_| ApiError::internal("Unable to retain hosted AI error response"))?;
            let mut body: serde_json::Value = serde_json::from_slice(&body)?;
            // ErrorReport extensions stay in this process. Retained replies use the operation ID.
            if let Some(error) = body
                .get_mut("error")
                .and_then(serde_json::Value::as_object_mut)
            {
                error.remove("id");
            }
            let body = Bytes::from(serde_json::to_vec(&body)?);
            bucket.put(&job_path(id, "chunks/00000000")?, body).await?;
            head
        }
    };
    bucket
        .put(
            &job_path(id, "head.json")?,
            Bytes::from(serde_json::to_vec(&head)?),
        )
        .await?;
    Ok(())
}

pub(crate) async fn work(
    State(state): State<AppState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<serde_json::Value>, ApiError> {
    crate::routes::maintenance::authorize(&headers, state.maintenance_token.as_deref())?;
    let job = read_json::<HostedAiJob>(&state, &id, "request.json")
        .await?
        .ok_or(ApiError::NOT_FOUND)?;
    if job.operation_id != id {
        return Err(ApiError::bad_request("Hosted AI operation mismatch"));
    }
    if let HostedWork::BotTurn { turn_id } = &job.request {
        crate::bot_host::run_hosted(&state, turn_id).await;
        let _ = state
            .meta_bucket
            .as_generic()
            .delete(&job_path(&id, "request.json")?)
            .await;
        return Ok(Json(serde_json::json!({"status":"finished"})));
    }
    let Some(payer) = crate::quota::mark_started_payer(&state, &id).await? else {
        return Ok(Json(serde_json::json!({"status":"already_claimed"})));
    };
    let (role, cost_class) = match &job.request {
        HostedWork::GlobalAssistant { usage, .. } | HostedWork::Copilot { usage, .. }
            if usage.funding_class != "hosted" =>
        {
            ("assistant", "cloud_orchestration")
        }
        HostedWork::CustomBit(_) => ("assistant", "cloud_orchestration"),
        _ => ("ai_relay", "ai_serving"),
    };
    crate::compute_attempts::associate_current(&state.db, &id, &payer, role, cost_class).await?;
    let started = Instant::now();
    let dispatch_ms = job
        .created_at
        .map(|created| (Utc::now() - created).num_milliseconds());
    // Model preparation can fail while resolving credentials, before any
    // inference request. Finalize those failures without retaining provider spend.
    let mut provider_request_started = initial_request_started(&job.request);
    let outcome = execute(&state, &job, &mut provider_request_started).await;
    tracing::info!(
        target: "hosted_job_latency",
        operation_id = %id,
        pace = ?job.pace,
        dispatch_ms = ?dispatch_ms,
        execute_ms = started.elapsed().as_millis() as u64,
        ok = outcome.is_ok(),
        "Hosted AI job executed"
    );
    if let Err(error) = outcome {
        // After dispatch, a failed worker may have incurred provider spend.
        if let HostedWork::GlobalAssistant { usage, .. } | HostedWork::Copilot { usage, .. } =
            &job.request
        {
            let _ = crate::routes::ai::global_chat::settle_assistant_usage(
                &state,
                usage,
                started.elapsed().as_millis().min(i64::MAX as u128) as i64,
                false,
            )
            .await;
        } else if let HostedWork::CustomBit(_) = &job.request {
            crate::routes::execution::models::settle_operation(
                &state,
                &id,
                false,
                started.elapsed(),
            )
            .await;
        } else {
            let _ = settle_hosted_usage_invocation(
                &state,
                Some(&id),
                UsageInvocationSettlement {
                    status: if provider_request_started {
                        STATUS_UNKNOWN_USAGE
                    } else {
                        crate::usage_accounting::STATUS_FAILED
                    },
                    error: Some(error.to_string()),
                    latency_ms: Some(started.elapsed().as_secs_f64() * 1000.0),
                    ..Default::default()
                },
            )
            .await;
        }
        retain_failure(&state.meta_bucket, &id, error, provider_request_started).await?;
        let _ = state
            .meta_bucket
            .as_generic()
            .delete(&job_path(&id, "request.json")?)
            .await;
    }
    Ok(Json(serde_json::json!({"status":"finished"})))
}

async fn execute(
    state: &AppState,
    job: &HostedAiJob,
    provider_request_started: &mut bool,
) -> Result<(), ApiError> {
    let remaining = remaining_request_ms(job)?;
    let abandon = matches!(job.request, HostedWork::Chat { stream: true, .. })
        .then(|| Arc::new(flow_like_types::tokio::sync::Notify::new()));
    let response = match &job.request {
        HostedWork::Chat {
            bit_id,
            body,
            responses_api,
            systemone_api,
            stream,
            provider,
            model_id,
            context,
        } => {
            if *systemone_api && (*responses_api || *stream) {
                return Err(ApiError::bad_request(
                    "System One jobs cannot stream or use Responses",
                ));
            }
            let surface = if *systemone_api {
                ModelApiSurface::SystemOne
            } else if *responses_api {
                ModelApiSurface::Responses
            } else {
                ModelApiSurface::ChatCompletions
            };
            let connection = super::hosted_connection::resolve(state, provider, surface).await?;
            let request = connection
                .request(
                    state,
                    bit_id.as_deref(),
                    model_id,
                    surface,
                    body,
                    Duration::from_millis(remaining),
                )
                .await?;
            let url = connection.url;
            *provider_request_started = true;
            if *stream {
                relay::handle_streaming(
                    request,
                    state.clone(),
                    context.user_id.clone(),
                    model_id.clone(),
                    context.clone(),
                    provider.label().into(),
                    url,
                    Some(job.operation_id.clone()),
                    relay::estimate_prompt_tokens(body),
                    abandon.clone(),
                )
                .await?
            } else {
                relay::handle_non_streaming(
                    request,
                    model_id,
                    state,
                    &context.user_id,
                    context,
                    provider.label(),
                    &url,
                    Some(&job.operation_id),
                    (*systemone_api).then_some(body),
                )
                .await?
            }
        }
        HostedWork::Embedding(embedding) => {
            use axum::response::IntoResponse;
            crate::routes::embeddings::embed::execute_hosted_embedding(
                state,
                embedding.clone(),
                job.operation_id.clone(),
                remaining,
            )
            .await?
            .into_response()
        }
        HostedWork::Image(image) => {
            use axum::response::IntoResponse;
            crate::routes::images::execute_hosted_image(
                state,
                image.clone(),
                job.operation_id.clone(),
                remaining,
                provider_request_started,
            )
            .await?
            .into_response()
        }
        HostedWork::Audio(audio) => {
            crate::routes::audio::execute_hosted_audio(
                state,
                audio.clone(),
                job.operation_id.clone(),
                remaining,
                provider_request_started,
            )
            .await?
        }
        HostedWork::GlobalAssistant {
            payload,
            sub,
            token,
            usage,
        } => {
            crate::routes::ai::global_chat::run_global_chat(
                state.clone(),
                sub.clone(),
                token.clone(),
                payload.clone(),
                Some(usage.clone()),
            )
            .await?
        }
        HostedWork::Copilot {
            payload,
            sub,
            token,
            usage,
            board_format,
        } => {
            let user =
                crate::middleware::jwt::AppUser::OpenID(crate::middleware::jwt::OpenIDUser {
                    sub: sub.clone(),
                    access_token: token.clone(),
                });
            flow_like::flow::board::format::with_supported_version(
                *board_format,
                crate::routes::ai::copilot::run_copilot(
                    state.clone(),
                    user,
                    payload.clone(),
                    Some(usage.clone()),
                ),
            )
            .await?
        }
        HostedWork::CustomBit(call) => {
            crate::routes::execution::models::run_queued(
                state,
                call.clone(),
                job.deadline,
                &job.operation_id,
            )
            .await
        }
        HostedWork::BotTurn { .. } => {
            return Err(ApiError::internal(
                "Bot turns are driven by the bot turn worker, not streamed",
            ));
        }
    };
    let mut head = StreamHead {
        status: response.status().as_u16(),
        content_type: response
            .headers()
            .get("content-type")
            .and_then(|value| value.to_str().ok())
            .unwrap_or("application/json")
            .into(),
        retry_after: response
            .headers()
            .get("retry-after")
            .and_then(|value| value.to_str().ok())
            .map(ToOwned::to_owned),
        ..Default::default()
    };
    write_json(state, &job.operation_id, "head.json", &head).await?;
    let mut upstream = response.into_body().into_data_stream();
    let mut buffer = Vec::new();
    let mut total = 0usize;
    let mut flush_tick = flow_like_types::tokio::time::interval(job.pace.flush_interval());
    flush_tick.set_missed_tick_behavior(flow_like_types::tokio::time::MissedTickBehavior::Delay);
    flush_tick.tick().await;
    let mut abandon_tick = flow_like_types::tokio::time::interval_at(
        flow_like_types::tokio::time::Instant::now() + ABANDON_POLL_INTERVAL,
        ABANDON_POLL_INTERVAL,
    );
    abandon_tick.set_missed_tick_behavior(flow_like_types::tokio::time::MissedTickBehavior::Delay);
    let mut watching = abandon.as_deref();
    let mut last_flush = Instant::now();
    loop {
        flow_like_types::tokio::select! {
            _ = abandon_tick.tick(), if watching.is_some() => {
                if abandoned(&state.meta_bucket, &job.operation_id).await
                    && let Some(signal) = watching.take()
                {
                    tracing::info!(operation_id = %job.operation_id, "Hosted AI reader left; stopping the provider request");
                    signal.notify_one();
                }
            },
            chunk = upstream.next() => {
                let Some(chunk) = chunk else { break; };
                let chunk = chunk.map_err(|error| ApiError::internal(error.to_string()))?;
                total = total.saturating_add(chunk.len());
                if total > response_limit(&job.request) {
                    return Err(ApiError::bad_request("Hosted AI response exceeded the size limit"));
                }
                buffer.extend_from_slice(&chunk);
                if head.chunks == 0 || job.pace.flushes_on_arrival(last_flush.elapsed()) {
                    flush(state, &job.operation_id, &mut head, &mut buffer).await?;
                    last_flush = Instant::now();
                }
            },
            _ = flush_tick.tick(), if !buffer.is_empty() => {
                flush(state, &job.operation_id, &mut head, &mut buffer).await?;
                last_flush = Instant::now();
            },
        }
    }
    flush(state, &job.operation_id, &mut head, &mut buffer).await?;
    head.done = true;
    write_json(state, &job.operation_id, "head.json", &head).await?;
    // Maintenance removes expired chunks. Remove the prompt immediately after
    // settlement so conversation text is not retained for the chunk lifetime.
    state
        .meta_bucket
        .as_generic()
        .delete(&job_path(&job.operation_id, "request.json")?)
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audio_jobs_round_trip_and_keep_audio_response_capacity() {
        for payload in [
            serde_json::json!({"Speech": {"bit_id":"tts", "text":"hello"}}),
            serde_json::json!({"Transcription": {"bit_id":"stt", "audio_base64":"UklGRg==", "mime":"audio/wav"}}),
        ] {
            let audio = serde_json::from_value(serde_json::json!({
                "payload": payload,
                "provider": {"provider_name":"hosted:openrouter", "model_id":"openai/audio"},
            }))
            .unwrap();
            let job = HostedAiJob::new(
                "expired-audio".into(),
                HostedWork::Audio(audio),
                Utc::now() - chrono::Duration::seconds(1),
            );
            assert_eq!(job.pace, JobPace::Fast);
            let restored: HostedAiJob =
                serde_json::from_slice(&serde_json::to_vec(&job).unwrap()).unwrap();
            assert_eq!(restored.pace, JobPace::Fast);
            assert!(restored.created_at.is_some());
            assert!(!initial_request_started(&restored.request));
            assert!(remaining_request_ms(&restored).is_err());
            assert_eq!(
                response_limit(&restored.request),
                flow_like::flow_like_model_provider::audio::MAX_AUDIO_BYTES
            );
            assert!(response_limit(&restored.request) > MAX_RESPONSE_BYTES);
        }
    }

    #[test]
    fn expired_image_jobs_have_no_provider_spend_to_retain() {
        let bit = flow_like::bit::Bit {
            id: "catalog-image".into(),
            bit_type: flow_like::bit::BitTypes::ImageGeneration,
            parameters: serde_json::json!({"provider":{"provider_name":"hosted:openrouter", "model_id":"google/image"},
                "pricing":{"request_micro_usd":100_000}}),
            ..Default::default()
        };
        let image: crate::routes::images::HostedImageJob =
            serde_json::from_value(serde_json::json!({
                "payload":{"model":bit.id,"prompt":"a tree"},
                "provider":bit.parameters["provider"],
                "rate":crate::bit_pricing::hosted_image_rate(&bit, None).unwrap(),
            }))
            .unwrap();
        let job = HostedAiJob::new(
            "expired-image".into(),
            HostedWork::Image(image),
            Utc::now() - chrono::Duration::seconds(1),
        );
        assert_eq!(job.pace, JobPace::Standard);
        assert!(!initial_request_started(&job.request));
        assert!(remaining_request_ms(&job).is_err());
    }

    #[test]
    fn stored_jobs_without_pace_or_created_at_stay_standard() {
        let stored = serde_json::json!({
            "operation_id": "old-job",
            "request": {"BotTurn": {"turn_id": "turn-1"}},
            "deadline": "2026-01-01T00:00:00Z",
        });
        let job: HostedAiJob = serde_json::from_value(stored).unwrap();
        assert_eq!(job.pace, JobPace::Standard);
        assert!(job.created_at.is_none());
        let live = job.with_pace(JobPace::Fast);
        let restored: HostedAiJob =
            serde_json::from_value(serde_json::to_value(live).unwrap()).unwrap();
        assert_eq!(restored.pace, JobPace::Fast);
    }

    #[test]
    fn poll_delay_tightens_with_pace_and_backs_off_without_progress() {
        let after = |pace, ms| poll_delay(pace, Duration::from_millis(ms)).as_millis();
        assert_eq!(after(JobPace::Fast, 0), 100);
        assert_eq!(after(JobPace::Fast, 2_999), 100);
        assert_eq!(after(JobPace::Fast, 3_000), 200);
        assert_eq!(after(JobPace::Fast, 14_999), 200);
        assert_eq!(after(JobPace::Fast, 15_000), 400);
        assert_eq!(after(JobPace::Standard, 0), 200);
        assert_eq!(after(JobPace::Standard, 1_999), 200);
        assert_eq!(after(JobPace::Standard, 2_000), 500);
        assert_eq!(after(JobPace::Standard, 9_999), 500);
        assert_eq!(after(JobPace::Standard, 10_000), 1_000);
        assert_eq!(after(JobPace::Standard, 60_000), 1_000);
        assert_eq!(JobPace::Fast.flush_interval(), Duration::from_millis(250));
        assert!(!JobPace::Fast.flushes_on_arrival(Duration::from_millis(249)));
        assert!(JobPace::Fast.flushes_on_arrival(Duration::from_millis(250)));
        assert!(!JobPace::Standard.flushes_on_arrival(Duration::from_secs(60)));
        assert_eq!(
            JobPace::Standard.flush_interval(),
            Duration::from_millis(750)
        );
    }

    #[tokio::test]
    async fn failures_before_response_headers_keep_public_status_and_json() {
        for provider_request_started in [false, true] {
            for error in [
                ApiError::bad_request("This image model does not support the requested format"),
                ApiError::UNAUTHORIZED,
                ApiError::too_many_requests("The image provider is busy"),
                ApiError::service_unavailable("private-provider-token"),
            ] {
                let status = error.status();
                let code = error.public_code().to_string();
                let message = error.public_message().map(ToOwned::to_owned);
                let bucket = Arc::new(FlowLikeStore::Memory(Arc::new(
                    flow_like_storage::object_store::memory::InMemory::new(),
                )));
                let id = "failed-image";
                retain_failure(&bucket, id, error, provider_request_started)
                    .await
                    .unwrap();
                let response = read_response(
                    bucket,
                    id.into(),
                    Utc::now() + chrono::Duration::seconds(5),
                    JobPace::Standard,
                )
                .await
                .unwrap();
                assert_eq!(response.status(), status);
                assert_eq!(response.headers()["content-type"], "application/json");
                let body = axum::body::to_bytes(response.into_body(), MAX_RESPONSE_BYTES)
                    .await
                    .expect("a rejected image request returns a complete response");
                let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
                if !code.is_empty() {
                    assert_eq!(body["error"]["code"], code);
                }
                if let Some(message) = message {
                    assert_eq!(body["error"]["message"], message);
                }
                assert!(body["error"].get("id").is_none());
                assert!(!body.to_string().contains("private-provider-token"));
            }
        }
    }

    #[tokio::test]
    async fn hosted_latency_reports_the_consumed_body_when_the_stream_ends() {
        use tracing_subscriber::prelude::*;
        #[derive(Clone, Default)]
        struct Capture(Arc<std::sync::Mutex<Vec<String>>>);
        impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for Capture {
            fn on_event(
                &self,
                event: &tracing::Event<'_>,
                _: tracing_subscriber::layer::Context<'_, S>,
            ) {
                if event.metadata().target() != "hosted_job_latency" {
                    return;
                }
                let mut fields = self.0.lock().unwrap();
                event.record(
                    &mut |field: &tracing::field::Field, value: &dyn std::fmt::Debug| {
                        fields.push(format!("{}={value:?}", field.name()));
                    },
                );
            }
        }
        let capture = Capture::default();
        let _guard =
            tracing::subscriber::set_default(tracing_subscriber::registry().with(capture.clone()));
        tracing::callsite::rebuild_interest_cache();
        let bucket = Arc::new(FlowLikeStore::Memory(Arc::new(
            flow_like_storage::object_store::memory::InMemory::new(),
        )));
        let id = "stream-metrics";
        let head = StreamHead {
            status: 200,
            chunks: 1,
            content_type: "text/plain".into(),
            retry_after: None,
            done: true,
            error: None,
        };
        bucket
            .put(
                &job_path(id, "head.json").unwrap(),
                Bytes::from(serde_json::to_vec(&head).unwrap()),
            )
            .await
            .unwrap();
        bucket
            .put(
                &job_path(id, "chunks/00000000").unwrap(),
                Bytes::from_static(b"hello"),
            )
            .await
            .unwrap();
        let response = read_response(
            bucket,
            id.into(),
            Utc::now() + chrono::Duration::seconds(5),
            JobPace::Standard,
        )
        .await
        .unwrap();
        assert!(capture.0.lock().unwrap().is_empty());
        let bytes = axum::body::to_bytes(response.into_body(), MAX_RESPONSE_BYTES)
            .await
            .unwrap();
        assert_eq!(&bytes[..], b"hello");
        let fields = capture.0.lock().unwrap();
        for field in [
            "head_gets=1",
            "chunk_gets=1",
            "response_bytes=5",
            "completed=true",
        ] {
            assert!(fields.iter().any(|item| item == field), "{fields:?}");
        }
    }

    #[tokio::test]
    async fn only_the_caller_of_a_streamed_reply_can_abandon_it() {
        let bucket = Arc::new(FlowLikeStore::Memory(Arc::new(
            flow_like_storage::object_store::memory::InMemory::new(),
        )));
        let owner = UsageRequestContext {
            user_id: "user-1".into(),
            bot_id: Some("bot-1".into()),
            ..Default::default()
        };
        let chat = |stream| HostedWork::Chat {
            bit_id: Some("bit".into()),
            body: serde_json::json!({}),
            responses_api: false,
            systemone_api: false,
            stream,
            provider: HostedProvider::OpenRouter,
            model_id: "model".into(),
            context: owner.clone(),
        };
        for (id, work) in [("streamed", chat(true)), ("whole", chat(false))] {
            let job = HostedAiJob::new(id.into(), work, Utc::now() + chrono::Duration::minutes(5));
            bucket
                .put(
                    &job_path(id, "request.json").unwrap(),
                    Bytes::from(serde_json::to_vec(&job).unwrap()),
                )
                .await
                .unwrap();
        }
        let same_user_without_the_bot = UsageRequestContext {
            user_id: "user-1".into(),
            ..Default::default()
        };
        let other_user = UsageRequestContext {
            user_id: "user-2".into(),
            bot_id: Some("bot-1".into()),
            ..Default::default()
        };
        for caller in [&same_user_without_the_bot, &other_user] {
            assert!(abandon_job(&bucket, "streamed", caller).await.is_err());
        }
        assert!(abandon_job(&bucket, "whole", &owner).await.is_err());
        assert!(abandon_job(&bucket, "../streamed", &owner).await.is_err());
        assert!(!abandoned(&bucket, "streamed").await);

        assert_eq!(
            abandon_job(&bucket, "streamed", &owner).await.unwrap(),
            StatusCode::NO_CONTENT
        );
        assert!(abandoned(&bucket, "streamed").await);
        assert_eq!(
            abandon_job(&bucket, "already-finished", &owner)
                .await
                .unwrap(),
            StatusCode::NO_CONTENT
        );
        assert!(!abandoned(&bucket, "already-finished").await);
    }

    #[tokio::test]
    async fn only_a_reader_that_leaves_before_the_job_finishes_marks_it_abandoned() {
        let bucket = Arc::new(FlowLikeStore::Memory(Arc::new(
            flow_like_storage::object_store::memory::InMemory::new(),
        )));
        for (id, done) in [("left-early", false), ("read-to-end", true)] {
            let head = StreamHead {
                status: 200,
                chunks: 1,
                content_type: "text/event-stream".into(),
                retry_after: None,
                done,
                error: None,
            };
            bucket
                .put(
                    &job_path(id, "head.json").unwrap(),
                    Bytes::from(serde_json::to_vec(&head).unwrap()),
                )
                .await
                .unwrap();
            bucket
                .put(
                    &job_path(id, "chunks/00000000").unwrap(),
                    Bytes::from_static(b"data: partial\n\n"),
                )
                .await
                .unwrap();
            let response = read_response(
                bucket.clone(),
                id.into(),
                Utc::now() + chrono::Duration::seconds(5),
                JobPace::Fast,
            )
            .await
            .unwrap();
            let mut body = response.into_body().into_data_stream();
            body.next().await.unwrap().unwrap();
            if done {
                assert!(body.next().await.is_none());
            }
            drop(body);
        }
        let marked = flow_like_types::tokio::time::timeout(Duration::from_secs(5), async {
            while !abandoned(&bucket, "left-early").await {
                flow_like_types::tokio::task::yield_now().await;
            }
        })
        .await;
        assert!(marked.is_ok(), "the early reader marks its job");
        assert!(!abandoned(&bucket, "read-to-end").await);
    }

    #[tokio::test]
    async fn failures_after_response_headers_preserve_the_existing_stream() {
        let bucket = Arc::new(FlowLikeStore::Memory(Arc::new(
            flow_like_storage::object_store::memory::InMemory::new(),
        )));
        let id = "interrupted-chat";
        let chunk = Bytes::from_static(b"data: partial\n\n");
        let head = StreamHead {
            status: 200,
            chunks: 1,
            content_type: "text/event-stream".into(),
            retry_after: Some("30".into()),
            done: false,
            error: None,
        };
        bucket
            .put(
                &job_path(id, "head.json").unwrap(),
                Bytes::from(serde_json::to_vec(&head).unwrap()),
            )
            .await
            .unwrap();
        bucket
            .put(&job_path(id, "chunks/00000000").unwrap(), chunk.clone())
            .await
            .unwrap();
        retain_failure(
            &bucket,
            id,
            ApiError::bad_gateway("private-provider-token"),
            true,
        )
        .await
        .unwrap();
        let response = read_response(
            bucket,
            id.into(),
            Utc::now() + chrono::Duration::seconds(5),
            JobPace::Standard,
        )
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()["content-type"], "text/event-stream");
        assert_eq!(response.headers()["retry-after"], "30");
        let mut body = response.into_body().into_data_stream();
        assert_eq!(body.next().await.unwrap().unwrap(), chunk);
        let error = body.next().await.unwrap().unwrap_err().to_string();
        assert!(error.contains("interrupted"), "{error}");
        assert!(!error.contains("private-provider-token"), "{error}");
    }

    #[tokio::test]
    async fn retained_rejections_reach_the_caller_without_an_interrupted_stream() {
        for (status, body, retry_after) in [
            (
                404,
                r#"{"error":{"code":404,"message":"No endpoints available","metadata":{"reason":"free-model-training-violation-by-account"}}}"#,
                None,
            ),
            (
                429,
                r#"{"error":{"code":429,"message":"Rate limit exceeded"}}"#,
                Some("30"),
            ),
        ] {
            let bucket = Arc::new(FlowLikeStore::Memory(Arc::new(
                flow_like_storage::object_store::memory::InMemory::new(),
            )));
            let id = "rejected-request";
            let head = StreamHead {
                chunks: 1,
                status,
                content_type: "application/json".into(),
                retry_after: retry_after.map(ToOwned::to_owned),
                done: true,
                error: None,
            };
            bucket
                .put(
                    &job_path(id, "head.json").unwrap(),
                    Bytes::from(serde_json::to_vec(&head).unwrap()),
                )
                .await
                .unwrap();
            bucket
                .put(
                    &job_path(id, "chunks/00000000").unwrap(),
                    Bytes::from_static(body.as_bytes()),
                )
                .await
                .unwrap();
            let response = read_response(
                bucket,
                id.into(),
                Utc::now() + chrono::Duration::seconds(5),
                JobPace::Standard,
            )
            .await
            .unwrap();
            assert_eq!(response.status().as_u16(), status);
            assert_eq!(response.headers()["content-type"], "application/json");
            assert_eq!(response.headers()["x-flow-like-operation-id"], id);
            assert_eq!(
                response
                    .headers()
                    .get("retry-after")
                    .map(|value| value.to_str().unwrap()),
                retry_after
            );
            assert_eq!(
                axum::body::to_bytes(response.into_body(), usize::MAX)
                    .await
                    .unwrap(),
                body
            );
        }
    }

    #[test]
    fn retained_response_heads_without_retry_after_remain_readable() {
        let legacy: StreamHead = serde_json::from_value(serde_json::json!({
            "chunks": 1,
            "status": 404,
            "content_type": "application/json",
            "done": true,
            "error": null,
        }))
        .unwrap();
        assert_eq!(legacy.status, 404);
        assert!(legacy.retry_after.is_none());
        assert!(legacy.error.is_none());
    }

    #[test]
    fn legacy_chat_jobs_do_not_acquire_a_catalog_identity() {
        let mut value = serde_json::json!({"Chat": {
            "body": {"model": "upstream-model"},
            "responses_api": false,
            "stream": true,
            "provider": "Bedrock",
            "model_id": "upstream-model",
            "context": {"user_id": "user"}
        }});
        let legacy: HostedWork = serde_json::from_value(value.clone()).unwrap();
        assert!(matches!(legacy, HostedWork::Chat { bit_id: None, .. }));

        value["Chat"]["bit_id"] = serde_json::json!("official-bit");
        let current: HostedWork = serde_json::from_value(value).unwrap();
        let restored: HostedWork =
            serde_json::from_value(serde_json::to_value(current).unwrap()).unwrap();
        assert!(
            matches!(restored, HostedWork::Chat { bit_id: Some(id), .. } if id == "official-bit")
        );
    }

    #[test]
    fn systemone_worker_jobs_preserve_the_native_surface() {
        let value = serde_json::json!({"Chat": {
            "bit_id":"official-decision", "body":{"model":"jev","state":"text","questions":{}},
            "responses_api":false,"systemone_api":true,"stream":false,"provider":"Cloudflare",
            "model_id":"typesafe/jev","context":{"user_id":"user"}
        }});
        let job: HostedWork = serde_json::from_value(value.clone()).unwrap();
        assert!(matches!(
            job,
            HostedWork::Chat {
                systemone_api: true,
                responses_api: false,
                stream: false,
                ..
            }
        ));
        assert_eq!(
            serde_json::to_value(job).unwrap()["Chat"]["systemone_api"],
            true
        );
    }

    #[cfg(feature = "lambda")]
    #[test]
    fn async_worker_event_is_a_valid_authenticated_lambda_http_request() {
        let event: aws_lambda_events::event::apigw::ApiGatewayV2httpRequest =
            serde_json::from_value(worker_event("operation_1", "test-worker-secret")).unwrap();
        assert_eq!(
            event.raw_path.as_deref(),
            Some("/api/v1/maintenance/hosted-ai/operation_1")
        );
        assert_eq!(event.request_context.http.method, axum::http::Method::POST);
        assert_eq!(
            event.headers.get("authorization").unwrap(),
            "Bearer test-worker-secret"
        );
        assert_eq!(event.body.as_deref(), Some("{}"));
    }
    #[test]
    fn worker_paths_cannot_escape_private_prefix() {
        assert!(job_path("../customer", "request.json").is_err());
        assert!(job_path("", "request.json").is_err());
        assert_eq!(
            job_path("invocation_1", "request.json").unwrap().as_ref(),
            "system/hosted-ai/invocation_1/request.json"
        );
    }

    #[test]
    fn usage_receipts_preserve_provider_evidence_for_replay() {
        let receipt = UsageInvocationSettlement {
            status: crate::usage_accounting::STATUS_COMPLETED,
            input_tokens: 20,
            output_tokens: 5,
            cost_micro_dollars: 123,
            latency_ms: Some(1500.0),
            provider_request_id: Some("provider-request".into()),
            raw_usage: Some(serde_json::json!({"cost": 0.000123})),
            ..Default::default()
        };
        let restored = decode_usage_receipt(serde_json::to_value(receipt).unwrap()).unwrap();
        assert_eq!(restored.cost_micro_dollars, 123);
        assert_eq!(restored.latency_ms, Some(1500.0));
        assert_eq!(
            restored.provider_request_id.as_deref(),
            Some("provider-request")
        );
        assert!(decode_usage_receipt(serde_json::json!({"status":"fake"})).is_err());
    }

    #[test]
    fn queued_private_model_calls_hold_ids_and_the_hop_only() {
        let call = crate::routes::execution::models::RelayCall {
            owner: "owner-1".into(),
            run_id: "run-1".into(),
            bit_id: "owner-gpt".into(),
            systemone: false,
            body: serde_json::json!({
                "model": "owner-gpt",
                "stream": true,
                "messages": [{"role": "user", "content": "Summarize the ticket"}],
            }),
            stream: true,
            context: UsageRequestContext {
                app_id: Some("app-1".into()),
                user_id: "frontend:event-1:run-run-1".into(),
                technical_user_id: None,
                ..Default::default()
            },
            person: None,
        };
        let job = serde_json::to_value(HostedWork::CustomBit(call)).unwrap();
        let mut fields: Vec<&str> = job["CustomBit"]
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        fields.sort_unstable();
        assert_eq!(
            fields.join(" "),
            "bit_id body context owner run_id stream systemone"
        );
        let serialized = job.to_string();
        for secret in [
            "api_key",
            "access_token",
            "service_account",
            "headers",
            "endpoint",
            "secrets",
        ] {
            assert!(!serialized.contains(secret), "the job carries {secret}");
        }
        let restored: HostedWork = serde_json::from_value(job.clone()).unwrap();
        assert_eq!(serde_json::to_value(restored).unwrap(), job);
    }
}
