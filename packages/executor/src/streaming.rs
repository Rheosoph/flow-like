//! Streaming execution support
//!
//! Provides streaming execution that yields events as they occur,
//! suitable for Lambda streaming responses or SSE endpoints.

use crate::config::ExecutorConfig;
use crate::error::ExecutorError;
use crate::execute::validate_executor_request_claims;
use crate::jwt::verify_jwt_async;
use crate::types::{ExecutionRequest, ExecutionStatus, RunSummary};
use flow_like::flow::execution::rejection::RejectionStage;
use flow_like::flow::execution::{InternalRun, LogLevel, PendingRunLogs, RunPayload};
use flow_like::flow::oauth::OAuthToken;
use flow_like::profile::Profile;
use flow_like_types::intercom::{BufferedInterComHandler, InterComEvent};
use futures_util::{FutureExt, Stream};
use std::collections::{BTreeMap, HashMap};
use std::panic::AssertUnwindSafe;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, OwnedSemaphorePermit};

/// All events are sent as InterComEvent for consistent frontend handling
pub type StreamEvent = InterComEvent;

async fn execute_until_deadline<T>(
    execution: impl std::future::Future<Output = T>,
    cancellation: &flow_like_types::tokio_util::sync::CancellationToken,
    deadline: tokio::time::Instant,
) -> Result<T, T> {
    let mut execution = Box::pin(execution);
    tokio::select! {
        result = &mut execution => Ok(result),
        _ = tokio::time::sleep_until(deadline) => {
            cancellation.cancel();
            // Join engine cleanup before publishing terminal usage. Dropping
            // the execution future alone can leave spawned node work running.
            Err(execution.await)
        }
    }
}

/// Delivering the tail only blocks while the client is connected but lags
/// behind; a disconnected client fails the send immediately.
const STREAM_TAIL_TIMEOUT: Duration = Duration::from_secs(30);

async fn flush_stream_tail(intercom_handler: &BufferedInterComHandler) {
    match tokio::time::timeout(STREAM_TAIL_TIMEOUT, intercom_handler.flush()).await {
        Ok(Ok(())) => {}
        Ok(Err(error)) => {
            tracing::warn!(%error, "Failed to flush the run's final stream events");
        }
        Err(_) => tracing::warn!(
            timeout_secs = STREAM_TAIL_TIMEOUT.as_secs(),
            "Dropped the run's final stream events: the client did not drain them in time"
        ),
    }
}

pub fn event_to_ndjson(event: &StreamEvent) -> String {
    serde_json::to_string(event).unwrap_or_default() + "\n"
}

pub fn event_to_sse(event: &StreamEvent) -> String {
    let data = serde_json::to_string(event).unwrap_or_default();
    format!("data: {}\n\n", data)
}

pub fn run_initiated_event(run_id: &str) -> StreamEvent {
    InterComEvent::with_type("run_initiated", serde_json::json!({ "run_id": run_id }))
}

/// The terminal stream event. `log_level` is always present (0 when unknown);
/// the other summary fields appear only when the run reported them.
pub fn completed_event(
    run_id: &str,
    status: ExecutionStatus,
    duration_ms: u64,
    summary: &RunSummary,
) -> StreamEvent {
    let mut payload = serde_json::Map::new();
    if let Ok(serde_json::Value::Object(fields)) = serde_json::to_value(summary) {
        payload.extend(fields);
    }
    payload.insert("run_id".into(), serde_json::json!(run_id));
    payload.insert("status".into(), serde_json::json!(status));
    payload.insert("duration_ms".into(), serde_json::json!(duration_ms));
    payload.insert(
        "log_level".into(),
        serde_json::json!(summary.log_level.unwrap_or(0)),
    );
    InterComEvent::with_type("completed", serde_json::Value::Object(payload))
}

pub fn error_event(message: &str) -> StreamEvent {
    InterComEvent::with_type("error", serde_json::json!({ "message": message }))
}

fn completed_event_with_error(
    run_id: &str,
    status: ExecutionStatus,
    duration_ms: u64,
    summary: &RunSummary,
    error_message: Option<&str>,
) -> StreamEvent {
    let mut event = completed_event(run_id, status, duration_ms, summary);
    if let Some(error_message) = error_message {
        // The API persists this diagnostic before filtering the page response.
        event.payload["error_message"] = serde_json::json!(error_message);
    }
    event
}

const PAGE_EXECUTION_FAILURE_MESSAGE: &str = "Page execution failed";

fn fallback_error_message(error: &ExecutorError, is_page_execution: bool) -> String {
    if is_page_execution {
        PAGE_EXECUTION_FAILURE_MESSAGE.to_string()
    } else {
        error.to_string()
    }
}

async fn setup_rejection(
    state: &Arc<flow_like::state::FlowLikeState>,
    request: &ExecutionRequest,
    run_id: &str,
    error: ExecutorError,
) -> StreamFailure {
    let summary = crate::execute::record_executor_rejection(
        state,
        request,
        run_id,
        RejectionStage::Setup,
        error.to_string(),
    )
    .await;
    StreamFailure::rejected(error, RejectionStage::Setup, summary)
}

async fn send_fallback_failure(
    tx: &mpsc::Sender<StreamEvent>,
    run_id: &str,
    duration_ms: u64,
    failure: StreamFailure,
    is_page_execution: bool,
) {
    tracing::error!(
        run_id,
        error = %failure.error,
        is_page_execution,
        "Streaming execution failed before the workflow could report a result"
    );
    let message = fallback_error_message(&failure.error, is_page_execution);
    send_bounded(tx, error_event(&message), run_id).await;
    let summary = RunSummary {
        log_level: Some(LogLevel::Fatal.to_u8()),
        ..failure.summary
    };
    let mut event = completed_event_with_error(
        run_id,
        ExecutionStatus::Failed,
        duration_ms,
        &summary,
        Some(&failure.error.to_string()),
    );
    if let (Some(stage), Some(fields)) = (failure.rejection, event.payload.as_object_mut()) {
        fields.insert(
            "current_step".into(),
            serde_json::json!(stage.operation_id()),
        );
    }
    send_bounded(tx, event, run_id).await;
}

/// An execution that could not publish its normal terminal result. Recorded
/// rejections carry their stage and summary; failures after execution retain
/// any summary the workflow produced.
struct StreamFailure {
    error: ExecutorError,
    rejection: Option<RejectionStage>,
    summary: RunSummary,
}

impl StreamFailure {
    fn rejected(error: ExecutorError, stage: RejectionStage, summary: Option<RunSummary>) -> Self {
        StreamFailure {
            error,
            rejection: Some(stage),
            summary: summary.unwrap_or_default(),
        }
    }
}

impl From<ExecutorError> for StreamFailure {
    fn from(error: ExecutorError) -> Self {
        StreamFailure {
            error,
            rejection: None,
            summary: RunSummary::default(),
        }
    }
}

/// Stream of execution events
pub struct ExecutionStream {
    rx: mpsc::Receiver<StreamEvent>,
}

impl Stream for ExecutionStream {
    type Item = StreamEvent;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        Pin::new(&mut self.rx).poll_recv(cx)
    }
}

/// Execute a flow and stream events back
pub async fn execute_streaming(
    request: ExecutionRequest,
    config: ExecutorConfig,
) -> Result<ExecutionStream, ExecutorError> {
    execute_streaming_with_permit(request, config, None).await
}

/// Admission remains occupied until the execution task exits, including after a
/// client disconnect. Bounded progress buffering prevents slow readers growing
/// the process without limit. Terminal events wait for readers while attached.
pub async fn execute_streaming_with_permit(
    request: ExecutionRequest,
    config: ExecutorConfig,
    permit: Option<OwnedSemaphorePermit>,
) -> Result<ExecutionStream, ExecutorError> {
    let claims = verify_jwt_async(&request.executor_jwt).await?;
    if let Err(error) = validate_executor_request_claims(&claims, &request) {
        crate::execute::record_claims_rejection(&request, &claims.run_id, &error).await;
        return Err(error);
    }

    let (tx, rx) = mpsc::channel::<StreamEvent>(256);

    // Send started event immediately
    let _ = tx.try_send(run_initiated_event(&claims.run_id));

    let compute_context = crate::quota::CURRENT_COMPUTE.try_with(Clone::clone).ok();
    // Preserve the native invocation context across the execution task boundary.
    tokio::spawn(async move {
        let _permit = permit;
        let operation = run_execution(
            request,
            config,
            claims.run_id,
            claims.callback_url,
            claims.sub,
            claims.page_execution.is_some(),
            tx,
        );
        if let Some(context) = compute_context {
            crate::quota::CURRENT_COMPUTE
                .scope(context, operation)
                .await;
        } else {
            operation.await;
        }
    });

    Ok(ExecutionStream { rx })
}

async fn run_execution(
    request: ExecutionRequest,
    config: ExecutorConfig,
    run_id: String,
    callback_url: String,
    executor_subject: String,
    is_page_execution: bool,
    tx: mpsc::Sender<StreamEvent>,
) {
    let start = Instant::now();
    let mut compute_start = match verify_jwt_async(&request.executor_jwt).await {
        Ok(claims) => crate::quota::start_compute(&claims, &request.executor_jwt).await,
        Err(_) => crate::quota::ComputeStart::default(),
    };
    let result = AssertUnwindSafe(execute_inner(
        &request,
        &config,
        &run_id,
        &callback_url,
        &executor_subject,
        &tx,
        &mut compute_start,
    ))
    .catch_unwind()
    .await;
    let result = compute_start.complete(result).await;

    let duration_ms = start.elapsed().as_millis() as u64;

    // The stream must stay open until the post-completion work is done: a
    // Lambda function is frozen once its response stream ends.
    match result {
        Ok((status, summary, _output, error, post_completion)) => {
            config.record_completion(
                match status {
                    ExecutionStatus::Completed => "completed",
                    ExecutionStatus::Cancelled => "cancelled",
                    _ => "failed",
                },
                start.elapsed().as_secs_f64(),
            );
            send_bounded(
                &tx,
                completed_event_with_error(
                    &run_id,
                    status,
                    duration_ms,
                    &summary,
                    error.as_deref(),
                ),
                &run_id,
            )
            .await;
            post_completion.finish(&run_id).await;
        }
        Err(failure) => {
            config.record_completion("error", start.elapsed().as_secs_f64());
            if let Ok(claims) = verify_jwt_async(&request.executor_jwt).await {
                crate::quota::reject(&claims, &request.executor_jwt).await;
            }
            send_fallback_failure(&tx, &run_id, duration_ms, failure, is_page_execution).await;
        }
    }
    if let Ok(claims) = verify_jwt_async(&request.executor_jwt).await {
        crate::quota::record_compute(&claims, &request.executor_jwt, "completed").await;
    }
}

async fn execute_inner(
    request: &ExecutionRequest,
    config: &ExecutorConfig,
    run_id: &str,
    callback_url: &str,
    executor_subject: &str,
    tx: &mpsc::Sender<StreamEvent>,
    compute_start: &mut crate::quota::ComputeStart,
) -> Result<
    (
        ExecutionStatus,
        RunSummary,
        Option<serde_json::Value>,
        Option<String>,
        PostCompletion,
    ),
    StreamFailure,
> {
    let claims = verify_jwt_async(&request.executor_jwt).await?;
    let event = crate::execute::parse_event(request.event_json.as_deref())?;
    // Independent of each other: the package downloads need nothing from the state.
    let load_wasm = async {
        match request.wasm_packages.as_ref() {
            Some(wasm_packages) if !wasm_packages.is_empty() => {
                crate::wasm_loader::load_wasm_packages(
                    &request.app_id,
                    &request.board_id,
                    request.board_version,
                    wasm_packages,
                )
                .await
                .map(Some)
            }
            _ => Ok(None),
        }
    };
    let (state, wasm_report) = tokio::try_join!(
        crate::execute::build_flow_state(
            &request.credentials,
            Some(crate::widgets::HubAccess::for_run(
                &claims,
                &request.executor_jwt,
                request.profile.as_ref(),
            )),
        ),
        load_wasm
    )?;
    let execution_environment = state.execution_environment;
    crate::execute::attach_append_committer(&state, request, &claims).await;

    let mut wasm_nodes = Vec::new();
    let mut failed_wasm_packages = BTreeMap::new();
    if let Some(report) = wasm_report {
        tracing::info!(
            count = report.nodes.len(),
            "Loaded WASM nodes for streaming execution"
        );
        failed_wasm_packages = report.failed_packages;
        wasm_nodes = report.nodes;
    }

    state.node_registry.write().await.node_registry = crate::execute::request_registry(wasm_nodes);

    let state = Arc::new(state);

    let board_id = &request.board_id;
    let template = match crate::execute::resolve_run_template(&state, request)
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
            let summary = crate::execute::record_executor_rejection(
                &state,
                request,
                run_id,
                RejectionStage::Resolution,
                error.to_string(),
            )
            .await;
            return Err(StreamFailure::rejected(
                error,
                RejectionStage::Resolution,
                summary,
            ));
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
        let summary = crate::execute::record_executor_rejection(
            &state,
            request,
            run_id,
            RejectionStage::Setup,
            error.to_string(),
        )
        .await;
        return Err(StreamFailure::rejected(
            error,
            RejectionStage::Setup,
            summary,
        ));
    }

    emit_event(
        tx,
        "log",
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

    // Use profile from request if provided, otherwise use default (empty profile)
    let mut profile: Profile = request
        .profile
        .as_ref()
        .and_then(|p| serde_json::from_value(p.clone()).ok())
        .unwrap_or_default();

    // Always use the API's callback URL as hub for remote interactions
    profile.hub = callback_url.to_string();

    let run_payload = RunPayload {
        id: request.node_id.clone(),
        payload: request.payload.clone(),
        runtime_variables: request.runtime_variables.clone(),
        filter_secrets: Some(true),
    };

    // Create BufferedInterComHandler to stream events back to client
    let tx_clone = tx.clone();
    let intercom_handler = BufferedInterComHandler::new(
        Arc::new(move |events| {
            let tx = tx_clone.clone();
            Box::pin(async move {
                tracing::debug!(
                    event_count = events.len(),
                    "Forwarding intercom events batch"
                );
                for intercom_event in events {
                    tracing::debug!(event_type = %intercom_event.event_type, "Forwarding intercom event");
                    let _ = tx.send(intercom_event).await;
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
        run_id = %run_id,
        "Creating InternalRun with predetermined run_id"
    );

    let context_token = Some(request.executor_jwt.clone());

    let channel = match crate::channel::build_run_channel(
        request.channel.as_ref(),
        run_id,
        callback_url,
        context_token.as_deref(),
    )
    .await
    {
        Ok(channel) => channel,
        Err(error) => {
            return Err(setup_rejection(
                &state,
                request,
                run_id,
                ExecutorError::RunInit(error.to_string()),
            )
            .await);
        }
    };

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
        Some(run_id.to_string()),
        Some(channel.clone()),
    )
    .await
    .map_err(|e| ExecutorError::RunInit(e.to_string()));

    let mut run = match run {
        Ok(run) => run,
        Err(error) => {
            channel.close().await;
            return Err(setup_rejection(&state, request, run_id, error).await);
        }
    };

    let payment_claims = verify_jwt_async(&request.executor_jwt).await?;
    if !request.shadow {
        run.set_executor_api_auth(flow_like::flow::execution::ExecutorApiAuth::new(
            request.executor_jwt.clone(),
            payment_claims.callback_url.clone(),
        ))
        .await;
    }
    if payment_claims.payer_sub.as_deref() == Some(payment_claims.sub.as_str()) && !request.shadow {
        run.set_executor_payment_auth(flow_like::flow::execution::ExecutorPaymentAuth::new(
            request.executor_jwt.clone(),
            payment_claims.callback_url,
        ))
        .await;
    }

    run.set_execution_environment(execution_environment);
    if let Some(mode) = request.execution_mode {
        run.set_execution_mode(mode);
    }

    run.set_shadow(request.shadow).await;
    run.set_log_retention(log_retention).await;
    run.set_execution_sub(executor_subject.to_string()).await;

    // Set user context if provided
    if let Some(user_context) = request.user_context.clone() {
        run.set_user_context(user_context);
    }

    let quota_claims = verify_jwt_async(&request.executor_jwt).await?;
    compute_start.wait().await;
    if let Err(error) = crate::execute::check_execution_deadline(config) {
        channel.close().await;
        return Err(error.into());
    }
    let mut quota_lease = match crate::quota::begin(&quota_claims, &request.executor_jwt).await {
        Ok(lease) => lease,
        Err(error) => {
            channel.close().await;
            return Err(error.into());
        }
    };
    let cancellation = config.cancellation().unwrap_or_default();
    let run_memory = crate::watchdog::watch_run(run_id, &cancellation);
    run.set_cancellation_token(cancellation.clone());
    run.set_cancellation_log(
        "Execution cancelled or its deadline was reached",
        LogLevel::Error,
    );
    if let Some(lease) = &mut quota_lease {
        lease.watch_cancellation(cancellation.clone());
    }
    let runtime_timeout = quota_lease
        .as_ref()
        .map(|lease| lease.limit.min(config.execution_timeout()))
        .unwrap_or_else(|| config.execution_timeout());
    let deadline = config
        .execution_deadline()
        .unwrap_or_else(|| tokio::time::Instant::now() + runtime_timeout)
        .min(tokio::time::Instant::now() + runtime_timeout);
    let execution_result =
        execute_until_deadline(run.execute_deferred(state.clone()), &cancellation, deadline).await;
    let lease_duration_ms = quota_lease.as_ref().map(|lease| lease.elapsed_ms());
    // The run's last events (a chat's Push Response and chat_out) are still
    // buffered; deliver them before the terminal event.
    flush_stream_tail(&intercom_handler).await;
    let final_status = ExecutionStatus::from_final_run_status(&run.get_status().await);
    let settlement = quota_lease
        .zip(lease_duration_ms)
        .map(|(lease, duration_ms)| LeaseSettlement {
            lease,
            duration_ms,
            status: if execution_result.is_err() {
                "timeout".to_owned()
            } else {
                format!("{final_status:?}").to_lowercase()
            },
        });
    channel.close().await;

    match execution_result {
        Ok((log_meta, pending_logs)) => {
            let memory = run_memory.report();
            let summary = log_meta
                .as_ref()
                .map(RunSummary::from)
                .unwrap_or_default()
                .with_instance(memory);

            let status = if memory.exhausted {
                ExecutionStatus::Failed
            } else {
                final_status
            };
            let (event_type, message, error) = match &status {
                ExecutionStatus::Completed => ("log", "Execution completed", None),
                ExecutionStatus::Cancelled => (
                    "error",
                    "Execution cancelled",
                    Some("Execution cancelled".to_string()),
                ),
                ExecutionStatus::Failed | ExecutionStatus::Running => (
                    "error",
                    "Execution failed",
                    Some(
                        memory
                            .exhausted
                            .then(|| crate::watchdog::exhausted_message(memory))
                            .or_else(|| {
                                log_meta
                                    .as_ref()
                                    .and_then(|meta| meta.error_message.clone())
                            })
                            .unwrap_or_else(|| "Execution failed".to_string()),
                    ),
                ),
            };
            let payload = serde_json::json!({ "message": message });
            if event_type == "error" {
                send_bounded(tx, InterComEvent::with_type(event_type, payload), run_id).await;
            } else {
                emit_event(tx, event_type, payload);
            }
            Ok((
                status,
                summary,
                None,
                error,
                PostCompletion {
                    pending_logs,
                    settlement,
                },
            ))
        }
        Err((log_meta, pending_logs)) => {
            send_bounded(tx, error_event("Execution timeout"), run_id).await;
            Ok((
                ExecutionStatus::Failed,
                RunSummary {
                    log_level: Some(LogLevel::Fatal.to_u8()),
                    ..log_meta.as_ref().map(RunSummary::from).unwrap_or_default()
                },
                None,
                Some("Execution timeout".to_string()),
                PostCompletion {
                    pending_logs,
                    settlement,
                },
            ))
        }
    }
}

fn emit_event(tx: &mpsc::Sender<StreamEvent>, event_type: &str, payload: serde_json::Value) {
    let _ = tx.try_send(InterComEvent::with_type(event_type, payload));
}

/// Terminal and error events must not be lost to a momentarily full channel.
async fn send_bounded(tx: &mpsc::Sender<StreamEvent>, event: StreamEvent, run_id: &str) {
    let event_type = event.event_type.clone();
    match tokio::time::timeout(STREAM_TAIL_TIMEOUT, tx.send(event)).await {
        Ok(Ok(())) => {}
        Ok(Err(_)) => tracing::warn!(
            run_id,
            %event_type,
            "Stream event not delivered: the client disconnected"
        ),
        Err(_) => tracing::error!(
            run_id,
            %event_type,
            timeout_secs = STREAM_TAIL_TIMEOUT.as_secs(),
            "Stream event not delivered: the client did not drain the stream in time"
        ),
    }
}

struct LeaseSettlement {
    lease: crate::quota::RuntimeLease,
    duration_ms: u64,
    status: String,
}

/// Work that runs after `completed` was sent. It can no longer change the
/// outcome the client saw, so failures are only logged.
struct PostCompletion {
    pending_logs: PendingRunLogs,
    settlement: Option<LeaseSettlement>,
}

impl PostCompletion {
    async fn finish(self, run_id: &str) {
        let PostCompletion {
            pending_logs,
            settlement,
        } = self;
        let persist = async {
            if let Err(error) = pending_logs.persist().await {
                tracing::error!(run_id, %error, "Failed to persist run logs after completion");
            }
        };
        let settle = async {
            if let Some(settlement) = &settlement {
                if let Err(error) = settlement
                    .lease
                    .finish(settlement.duration_ms, &settlement.status)
                    .await
                {
                    tracing::error!(run_id, %error, "Failed to settle the runtime lease after completion");
                }
            }
        };
        tokio::join!(persist, settle);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn runtime_timeout_joins_cancelled_engine_cleanup_before_settlement() {
        use flow_like_types::tokio_util::sync::CancellationToken;
        use std::sync::atomic::{AtomicBool, Ordering};
        let cancellation = CancellationToken::new();
        let cleaned = AtomicBool::new(false);
        let execution = async {
            cancellation.cancelled().await;
            tokio::task::yield_now().await;
            cleaned.store(true, Ordering::SeqCst);
        };
        let result =
            execute_until_deadline(execution, &cancellation, tokio::time::Instant::now()).await;
        assert!(result.is_err());
        assert!(cancellation.is_cancelled());
        assert!(
            cleaned.load(Ordering::SeqCst),
            "terminal quota settlement must wait for cleanup"
        );
    }

    #[tokio::test]
    async fn runtime_timeout_keeps_metadata_returned_by_cancelled_execution() {
        use flow_like::flow::execution::rejection::RejectedRun;

        let cancellation = flow_like_types::tokio_util::sync::CancellationToken::new();
        let execution = async {
            cancellation.cancelled().await;
            let mut meta = RejectedRun::new("app-1", "board-1", RejectionStage::Setup, "timeout")
                .with_event("event-1", Some("1.2.3".to_string()))
                .log_meta();
            meta.nodes = Some(vec![("visited-node".to_string(), 3)]);
            meta.logs = Some(7);
            Some(meta)
        };

        let result =
            execute_until_deadline(execution, &cancellation, tokio::time::Instant::now()).await;
        let meta = result
            .expect_err("deadline elapsed")
            .expect("cleanup metadata");
        let event = completed_event_with_error(
            "run-1",
            ExecutionStatus::Failed,
            42,
            &RunSummary::from(&meta),
            Some("Execution timeout"),
        );

        assert_eq!(event.payload["event_version"], "1.2.3");
        assert_eq!(
            event.payload["nodes"],
            serde_json::json!([["visited-node", 3]])
        );
        assert_eq!(event.payload["logs"], 7);
        assert_eq!(event.payload["error_message"], "Execution timeout");
    }

    #[tokio::test]
    async fn bounded_send_waits_for_a_full_channel_instead_of_dropping_the_event() {
        let (tx, mut rx) = mpsc::channel::<StreamEvent>(1);
        tx.try_send(error_event("first")).unwrap();
        let sender = tokio::spawn({
            let tx = tx.clone();
            async move { send_bounded(&tx, error_event("second"), "run-1").await }
        });
        tokio::task::yield_now().await;
        assert_eq!(rx.recv().await.unwrap().payload["message"], "first");
        sender.await.unwrap();
        assert_eq!(rx.recv().await.unwrap().payload["message"], "second");
    }

    #[tokio::test]
    async fn normal_execution_keeps_its_result_without_cancellation() {
        let cancellation = flow_like_types::tokio_util::sync::CancellationToken::new();
        let result = execute_until_deadline(
            async { 42 },
            &cancellation,
            tokio::time::Instant::now() + std::time::Duration::from_secs(1),
        )
        .await;
        assert_eq!(result, Ok(42));
        assert!(!cancellation.is_cancelled());
    }

    #[test]
    fn page_fallback_error_hides_board_resolution_details() {
        let error = ExecutorError::BoardLoad(
            "Failed to resolve board hidden-board at apps/app-1/boards/hidden-board".to_string(),
        );

        let message = fallback_error_message(&error, true);

        assert_eq!(message, PAGE_EXECUTION_FAILURE_MESSAGE);
        assert!(!message.contains("hidden-board"));
        assert!(!message.contains("apps/app-1"));
    }

    #[test]
    fn direct_board_fallback_error_keeps_existing_diagnostic() {
        let error = ExecutorError::BoardLoad(
            "Failed to resolve board visible-board at apps/app-1/boards/visible-board".to_string(),
        );

        let message = fallback_error_message(&error, false);

        assert!(message.contains("visible-board"));
        assert!(message.contains("apps/app-1"));
    }

    #[tokio::test]
    async fn fallback_failure_always_finishes_the_stream_with_terminal_status() {
        let (tx, mut rx) = mpsc::channel(256);
        let failure = StreamFailure::from(ExecutorError::BoardLoad("resolver failed".to_string()));

        send_fallback_failure(&tx, "run-1", 42, failure, true).await;

        let error_event = rx.try_recv().expect("error event");
        assert_eq!(error_event.event_type, "error");
        assert_eq!(
            error_event
                .payload
                .get("message")
                .and_then(|value| value.as_str()),
            Some(PAGE_EXECUTION_FAILURE_MESSAGE)
        );

        let completed = rx.try_recv().expect("completed event");
        assert_eq!(completed.event_type, "completed");
        assert_eq!(
            completed
                .payload
                .get("status")
                .and_then(|value| value.as_str()),
            Some("failed")
        );
        assert_eq!(
            completed.payload.get("log_level"),
            Some(&serde_json::json!(4))
        );
        assert_eq!(
            completed.payload.get("error_message"),
            Some(&serde_json::json!("Board load error: resolver failed"))
        );
        assert!(completed.payload.get("event_version").is_none());
        assert!(completed.payload.get("nodes").is_none());
        assert!(completed.payload.get("logs").is_none());
        assert!(completed.payload.get("current_step").is_none());
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn completed_event_carries_the_run_summary_as_flat_keys() {
        let summary = RunSummary {
            log_level: Some(3),
            event_version: Some("1.0.3".to_string()),
            nodes: Some(vec![("n1".to_string(), 1), ("n2".to_string(), 3)]),
            logs: Some(7),
            logs_not_kept: None,
            ..Default::default()
        };

        let event = completed_event("run-1", ExecutionStatus::Failed, 42, &summary);

        assert_eq!(event.event_type, "completed");
        assert_eq!(
            event.payload,
            serde_json::json!({
                "run_id": "run-1",
                "status": "failed",
                "duration_ms": 42,
                "log_level": 3,
                "event_version": "1.0.3",
                "nodes": [["n1", 1], ["n2", 3]],
                "logs": 7
            })
        );
    }

    #[test]
    fn completed_event_omits_unknown_summary_fields_but_keeps_log_level() {
        let event = completed_event(
            "run-1",
            ExecutionStatus::Completed,
            5,
            &RunSummary::default(),
        );

        assert_eq!(
            event.payload,
            serde_json::json!({
                "run_id": "run-1",
                "status": "completed",
                "duration_ms": 5,
                "log_level": 0
            })
        );
    }

    #[tokio::test]
    async fn rejected_run_summary_reaches_the_fallback_completed_event() {
        let (tx, mut rx) = mpsc::channel(256);
        let failure = StreamFailure::rejected(
            ExecutorError::BoardLoad("resolver failed".to_string()),
            RejectionStage::Resolution,
            Some(RunSummary {
                log_level: Some(4),
                event_version: Some("2.0.0".to_string()),
                nodes: Some(Vec::new()),
                logs: Some(1),
                logs_not_kept: None,
                ..Default::default()
            }),
        );

        send_fallback_failure(&tx, "run-1", 42, failure, false).await;

        let _error_event = rx.try_recv().expect("error event");
        let completed = rx.try_recv().expect("completed event");
        assert_eq!(
            completed.payload.get("log_level"),
            Some(&serde_json::json!(4))
        );
        assert_eq!(
            completed.payload.get("event_version"),
            Some(&serde_json::json!("2.0.0"))
        );
        assert_eq!(completed.payload.get("nodes"), Some(&serde_json::json!([])));
        assert_eq!(completed.payload.get("logs"), Some(&serde_json::json!(1)));
        assert_eq!(
            completed.payload.get("current_step"),
            Some(&serde_json::json!("rejected:resolution"))
        );
    }
}
