//! Execution progress endpoints for executors and users
//!
//! Two main flows:
//! 1. **Executor → API**: Report progress/events (executor JWT)
//! 2. **User → API**: Long poll for status/events (user JWT)
//!
//! Events expire after their retention period. Cursor-based consumers replay them independently.

use crate::{
    compute_attempts::AttemptReport,
    entity::{execution_usage_tracking, sea_orm_active_enums::ExecutionStatus},
    error::ApiError,
    execution::{
        ExecutionClaims, PageActionSealingContext,
        run_summary::{RunSummary, apply_run_summary},
        state::{
            CreateEventInput, EventQuery, EventReplay, ExecutionEventRecord, ExecutionRunRecord,
            ExecutionStateStore, MirroredRun, ReplayCursor, RunLeaseClaim, RunMode as StateRunMode,
            RunStatus as StateRunStatus, StateStoreError, UpdateRunInput, mirror_run_update_in,
        },
        subject::account_user_id,
        verify_execution_jwt, verify_user_jwt,
    },
    middleware::jwt::AppUser,
    routes::app::prerun_shared::load_exact_prerun_manifest,
    state::AppState,
};
use axum::{
    Extension, Json,
    extract::{Query, State},
    http::HeaderMap,
};
use flow_like_types::{anyhow, create_id, tokio};
use sea_orm::{
    ActiveModelTrait, ActiveValue::Set, ColumnTrait, ConnectionTrait, DbErr, EntityTrait,
    QueryFilter, QuerySelect,
};
use serde::{Deserialize, Serialize};
use std::{collections::HashSet, sync::Arc};
use utoipa::{IntoParams, ToSchema};

// ============================================================================
// Executor endpoints (require executor JWT)
// ============================================================================

/// Request body for progress updates from executors
#[derive(Clone, Debug, Deserialize, ToSchema)]
pub struct ProgressUpdateRequest {
    /// Progress percentage (0-100)
    pub progress: Option<i32>,
    /// Current step description
    pub current_step: Option<String>,
    /// Final status (only set when execution completes)
    pub status: Option<ProgressStatus>,
    /// Output payload length (bytes) - we don't store the actual output
    pub output_len: Option<i64>,
    /// Error message (only set on failure)
    pub error: Option<String>,
    /// Broker job bound to this run (strict queue mode only).
    pub job_id: Option<String>,
    /// Unique token for one delivery attempt (strict queue mode only).
    pub lease_token: Option<String>,
    /// Requested ownership duration for claim/renewal in milliseconds.
    pub lease_duration_ms: Option<i64>,
    /// Evidence of the executor's own attempt: its start on a lease claim, its
    /// end on the terminal update. Saves a separate quota callback.
    #[schema(value_type = Option<Object>)]
    pub compute: Option<AttemptReport>,
    /// The run's last events, stored ahead of the status that ends it. Saves
    /// a separate events callback.
    pub events: Option<Vec<ExecutionEventInput>>,
    /// Settles the run's runtime quota once its terminal status is stored.
    /// Saves a separate quota callback.
    pub quota_finish: Option<QuotaFinish>,
    /// Run summary sent with the terminal update; older executors omit it.
    #[serde(flatten)]
    pub summary: RunSummary,
}

/// The runtime the worker holding the run's quota measured.
#[derive(Clone, Debug, Deserialize, ToSchema)]
pub struct QuotaFinish {
    pub attempt_id: String,
    pub runtime_ms: u64,
    pub status: String,
}

/// Request body for pushing streaming events from executors
#[derive(Clone, Debug, Deserialize, ToSchema)]
pub struct PushEventsRequest {
    /// Batch of events to push
    pub events: Vec<ExecutionEventInput>,
    /// Broker job and current delivery token authenticate strict queue event
    /// writes against the active Cosmos lease.
    pub job_id: Option<String>,
    pub lease_token: Option<String>,
}

/// Single event input from executor
#[derive(Clone, Debug, Deserialize, ToSchema)]
pub struct ExecutionEventInput {
    /// Stable executor-generated identity and sequence. New executors send
    /// both in every mode; older non-queue executors may omit both.
    pub id: Option<String>,
    pub sequence: Option<i32>,
    /// Event type (log, progress, output, error, chunk, etc.)
    pub event_type: String,
    /// Event payload
    pub payload: serde_json::Value,
}

/// Status values that can be reported
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum ProgressStatus {
    Running,
    Completed,
    Failed,
    Cancelled,
}

/// Response from progress update
#[derive(Clone, Debug, Default, Serialize, ToSchema)]
pub struct ProgressUpdateResponse {
    pub accepted: bool,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lease_acquired: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lease_expires_at: Option<i64>,
    /// This API takes the run's last events, its quota settlement and its
    /// compute evidence on the terminal update. Set on an acquired lease claim
    /// and on the answer to every update that is not a claim.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub terminal_bundle: Option<bool>,
    /// Whether the request's `quota_finish` settled the runtime quota.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub quota_settled: Option<bool>,
    /// Whether the request's `compute` evidence was recorded.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub compute_recorded: Option<bool>,
}

/// Response from pushing events
#[derive(Clone, Debug, Serialize, ToSchema)]
pub struct PushEventsResponse {
    pub accepted: i32,
    pub next_sequence: i32,
}

/// POST /execution/progress
///
/// Report execution progress. Requires executor JWT in Authorization header.
#[utoipa::path(
    post,
    path = "/execution/progress",
    tag = "execution",
    request_body = ProgressUpdateRequest,
    responses(
        (status = 200, description = "Progress update accepted", body = ProgressUpdateResponse),
        (status = 400, description = "Invalid request or JWT"),
        (status = 404, description = "Run not found")
    ),
    security(
        ("executor_jwt" = [])
    )
)]
#[tracing::instrument(name = "POST /execution/progress", skip(state, headers, body))]
pub async fn report_progress(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(mut body): Json<ProgressUpdateRequest>,
) -> Result<Json<ProgressUpdateResponse>, ApiError> {
    let token = extract_bearer_token(&headers)?;

    let claims = verify_execution_jwt(token).map_err(|e| {
        tracing::warn!(error = %e, "Invalid execution JWT");
        ApiError::bad_request(format!("Invalid execution JWT: {}", e))
    })?;

    let store = get_state_store(&state).await?;

    let lease_identity = queue_lease_identity(body.job_id.as_deref(), body.lease_token.as_deref())?;

    // Running is the atomic claim/renew operation for strict queue workers.
    // The selected store's conditional write is the serialization point; a
    // competing delivery receives Busy until expiry.
    if matches!(&body.status, Some(ProgressStatus::Running))
        && let Some((job_id, lease_token)) = lease_identity
    {
        let lease_duration_ms = body.lease_duration_ms.ok_or_else(|| {
            ApiError::bad_request("lease_duration_ms is required for a queue lease claim")
        })?;
        if !(30_000..=300_000).contains(&lease_duration_ms) {
            return Err(ApiError::bad_request(
                "lease_duration_ms must be between 30000 and 300000",
            ));
        }
        // The attempt ran whether or not it wins the lease, so its evidence is
        // recorded either way.
        let (claim, compute_recorded) = tokio::join!(
            store.claim_run_lease(
                &claims.run_id,
                &claims.app_id,
                job_id,
                lease_token,
                lease_duration_ms,
            ),
            record_bundled_compute(&state, &claims, body.compute.take()),
        );
        let claim = claim.map_err(map_lease_error)?;
        return Ok(Json(match claim {
            RunLeaseClaim::Acquired { run, expires_at } => {
                mirror_run_update_to_sql(&state, store.as_ref(), &run, None).await?;
                notify_realtime_run(&state, &claims, run.status.is_terminal()).await;
                ProgressUpdateResponse {
                    accepted: true,
                    status: format!("{:?}", run.status),
                    lease_acquired: Some(true),
                    lease_expires_at: Some(expires_at),
                    terminal_bundle: Some(true),
                    compute_recorded,
                    ..Default::default()
                }
            }
            RunLeaseClaim::Busy { run, expires_at } => ProgressUpdateResponse {
                accepted: false,
                status: format!("{:?}", run.status),
                lease_acquired: Some(false),
                lease_expires_at: Some(expires_at),
                compute_recorded,
                ..Default::default()
            },
            RunLeaseClaim::Terminal { run } => {
                mirror_run_update_to_sql(&state, store.as_ref(), &run, None).await?;
                ProgressUpdateResponse {
                    accepted: false,
                    status: format!("{:?}", run.status),
                    lease_acquired: Some(false),
                    compute_recorded,
                    ..Default::default()
                }
            }
        }));
    }
    if lease_identity.is_some() && body.lease_duration_ms.is_some() {
        return Err(ApiError::bad_request(
            "lease_duration_ms is only valid for a running lease claim",
        ));
    }

    let run = store
        .get_run_for_app(&claims.run_id, &claims.app_id)
        .await
        .map_err(|e| ApiError::internal_error(anyhow!("Failed to get run: {}", e)))?
        .ok_or(ApiError::NOT_FOUND)?;

    // Lease-backed queue workers must never downgrade an ownership-protected
    // callback to the legacy best-effort path.
    if lease_identity.is_none()
        && backend_requires_queue_lease(store.backend_name())
        && run.mode == StateRunMode::Queue
    {
        return Err(ApiError::bad_request(
            "queue progress requires job_id and lease_token for this state backend",
        ));
    }

    // Don't accept updates for terminal states. A retry whose first attempt
    // stored the status still settles what it carries; each part is idempotent.
    if run.status.is_terminal() {
        mirror_run_update_to_sql(&state, store.as_ref(), &run, None).await?;
        let bundle = settle_terminal_bundle(
            &state,
            &claims,
            body.quota_finish.take(),
            body.compute.take(),
        );
        let (bundle, ()) = tokio::join!(
            bundle,
            persist_run_summary(&state, &claims.run_id, &claims.app_id, &body.summary),
        );
        crate::push_trigger::run_ended(&state, &claims).await;
        return Ok(Json(ProgressUpdateResponse {
            accepted: false,
            status: format!("{:?}", run.status),
            lease_acquired: lease_identity.map(|_| false),
            ..bundle
        }));
    }

    let now = chrono::Utc::now().timestamp_millis();
    let mut update = UpdateRunInput::default();

    if let Some(progress) = body.progress {
        update.progress = Some(progress.clamp(0, 100));
    }

    if let Some(step) = body.current_step {
        update.current_step = Some(step);
    }

    if let Some(status) = body.status {
        let new_status = match status {
            ProgressStatus::Running => {
                if run.started_at.is_none() {
                    update.started_at = Some(now);
                }
                StateRunStatus::Running
            }
            ProgressStatus::Completed => {
                update.completed_at = Some(now);
                update.progress = Some(100);
                if let Some(len) = body.output_len {
                    update.output_payload_len = Some(len);
                }
                StateRunStatus::Completed
            }
            ProgressStatus::Failed => {
                update.completed_at = Some(now);
                if let Some(error) = body.error.clone() {
                    update.error_message = Some(error);
                }
                StateRunStatus::Failed
            }
            ProgressStatus::Cancelled => {
                update.completed_at = Some(now);
                StateRunStatus::Cancelled
            }
        };
        update.status = Some(new_status.clone());
        tracing::info!(run_id = %claims.run_id, status = ?new_status, "Run status updated");
    }

    if lease_identity.is_some()
        && !update
            .status
            .as_ref()
            .is_some_and(StateRunStatus::is_terminal)
    {
        return Err(ApiError::bad_request(
            "lease-protected progress must claim running or persist a terminal status",
        ));
    }

    // Stored before the status that ends the run, so a reader that stops at
    // the terminal status has every event. The status update wakes readers.
    if let Some(events) = body.events.as_mut() {
        let stored = store_executor_events(
            &state,
            store.as_ref(),
            &claims,
            lease_identity,
            events,
            false,
        )
        .await;
        // Under a lease the events bind like the status. Without one, a refused
        // batch was always dropped while the status still landed; a transient
        // failure fails the update so the executor retries both.
        if let Err(error) = stored {
            if lease_identity.is_some() || error.status().is_server_error() {
                return Err(error);
            }
            tracing::error!(run_id = %claims.run_id, error = %error, dropped = events.len(), "Dropped refused events carried on a terminal update");
        }
    }

    let updated = if let Some((job_id, lease_token)) = lease_identity {
        store
            .update_run_with_lease(&claims.run_id, &claims.app_id, job_id, lease_token, update)
            .await
            .map_err(map_lease_error)?
    } else {
        store
            .update_run(&claims.run_id, update)
            .await
            .map_err(|e| ApiError::internal_error(anyhow!("Failed to update run: {}", e)))?
    };

    let usage = run_usage(&claims, &updated);
    let mirrored = mirror_run_update_to_sql_with_usage(
        &state,
        store.as_ref(),
        &updated,
        Some(&body.summary),
        usage.as_ref(),
    )
    .await?;
    notify_realtime_run(&state, &claims, updated.status.is_terminal()).await;

    let persist_summary = async {
        if !mirrored.summary_merged {
            persist_run_summary(&state, &claims.run_id, &claims.app_id, &body.summary).await;
        }
    };
    let track_usage = async {
        let Some(usage) = usage.as_ref().filter(|_| !mirrored.usage_tracked) else {
            return;
        };
        if let Err(e) = track_execution_usage(&state.db, usage).await {
            tracing::warn!(error=%e, "Failed to track execution usage");
        }
    };
    let bundle = settle_terminal_bundle(
        &state,
        &claims,
        body.quota_finish.take(),
        body.compute.take(),
    );
    let ((), (), bundle) = tokio::join!(persist_summary, track_usage, bundle);
    if updated.status.is_terminal() {
        crate::push_trigger::run_ended(&state, &claims).await;
        if claims.event_id.is_some()
            && let Err(error) = crate::execution::tier_state::on_terminal(
                &state,
                &claims.run_id,
                &claims.app_id,
                &claims.sub,
                &body.summary,
                updated.status == StateRunStatus::Completed,
                body.error.as_deref(),
            )
            .await
        {
            tracing::warn!(run_id = %claims.run_id, %error, "Failed to learn the instance size from the run");
        }
    }

    Ok(Json(ProgressUpdateResponse {
        accepted: true,
        status: format!("{:?}", updated.status),
        lease_acquired: lease_identity.map(|_| true),
        ..bundle
    }))
}

/// Records the compute evidence an executor carried on a progress update.
/// `None` when it carried none; a failure leaves the executor to report it on
/// its own callback.
async fn record_bundled_compute(
    state: &AppState,
    claims: &ExecutionClaims,
    report: Option<AttemptReport>,
) -> Option<bool> {
    let report = report?;
    let recorded = super::quota::record_compute_attempt(state, claims, report).await;
    if let Err(error) = &recorded {
        tracing::warn!(run_id = %claims.run_id, error = %error, "Failed to record bundled compute evidence");
    }
    Some(recorded.is_ok())
}

/// Settles what an executor carried on its terminal update in place of
/// separate quota callbacks. Quota finish and compute evidence commit in one
/// transaction, and evidence it refuses leaves the quota settled. Each part the
/// response does not confirm, the executor sends on its own.
async fn settle_terminal_bundle(
    state: &AppState,
    claims: &ExecutionClaims,
    quota_finish: Option<QuotaFinish>,
    compute: Option<AttemptReport>,
) -> ProgressUpdateResponse {
    let (quota_settled, compute_recorded) = match quota_finish {
        Some(finish) => match super::quota::finish_runtime_with_compute(
            state,
            claims,
            &finish.attempt_id,
            finish.runtime_ms,
            &finish.status,
            compute.clone(),
        )
        .await
        {
            Ok(compute_recorded) => (Some(true), compute_recorded),
            Err(error) => {
                // The attempt ran whether or not its quota settles.
                tracing::warn!(run_id = %claims.run_id, error = %error, "Failed to settle bundled runtime quota");
                (
                    Some(false),
                    record_bundled_compute(state, claims, compute).await,
                )
            }
        },
        None => (None, record_bundled_compute(state, claims, compute).await),
    };
    ProgressUpdateResponse {
        terminal_bundle: Some(true),
        quota_settled,
        compute_recorded,
        ..Default::default()
    }
}

/// The one account `can_read_run` lets replay this run: the run's user. Every
/// dispatch stores the account its signed subject names as that user, whether a
/// person, an API key's creator or the user a sink or replay runs as. A visitor's
/// pseudonym or a run placeholder names no account and wakes nobody.
fn realtime_recipient(claims: &ExecutionClaims) -> Option<&str> {
    account_user_id(&claims.sub)
}

/// The account to wake for a run's update. Clients follow only runs they started
/// themselves, through an invoke receipt; nobody started an unattended run (a
/// schedule, webhook, bot service or inbound call), so a wakeup would only make
/// every open client of its user poll for nothing.
fn realtime_wake_recipient(claims: &ExecutionClaims) -> Option<&str> {
    if claims.unattended {
        return None;
    }
    realtime_recipient(claims)
}

async fn notify_realtime_run(state: &AppState, claims: &ExecutionClaims, terminal: bool) {
    // Only persisted executor callbacks enter this path. HTTP/SSE output keeps
    // its existing delivery path and does not publish a second copy.
    let Some(user_id) = realtime_wake_recipient(claims) else {
        return;
    };
    if terminal {
        state.channels.publish_realtime_invalidation(user_id).await;
    } else {
        state
            .channels
            .publish_realtime_run_invalidation(user_id)
            .await;
    }
}

/// Best-effort: a quota finish may already have closed the row, and a failed
/// summary write must never block terminal accounting.
async fn persist_run_summary(state: &AppState, run_id: &str, app_id: &str, summary: &RunSummary) {
    if let Err(error) = apply_run_summary(&state.db, run_id, app_id, summary).await {
        tracing::warn!(run_id = %run_id, error = %error, "Failed to persist run summary");
    }
}

/// Returns `true` when `summary` was merged directly into the mirrored SQL UPDATE.
async fn mirror_run_update_to_sql(
    state: &AppState,
    store: &dyn ExecutionStateStore,
    run: &ExecutionRunRecord,
    summary: Option<&RunSummary>,
) -> Result<bool, ApiError> {
    mirror_run_update_to_sql_with_usage(state, store, run, summary, None)
        .await
        .map(|mirrored| mirrored.summary_merged)
}

struct SqlMirror {
    summary_merged: bool,
    /// The usage row was written, or attempted and logged, in the mirror's transaction.
    usage_tracked: bool,
}

/// Mirrors `run` into canonical SQL when the state store lives elsewhere. A terminal run's
/// `usage` row commits in the same transaction, in a savepoint so a refused row never undoes
/// the mirror; when the mirror changed nothing the caller tracks usage on its own.
async fn mirror_run_update_to_sql_with_usage(
    state: &AppState,
    store: &dyn ExecutionStateStore,
    run: &ExecutionRunRecord,
    summary: Option<&RunSummary>,
    usage: Option<&RunUsage>,
) -> Result<SqlMirror, ApiError> {
    let audit_context = run
        .status
        .is_terminal()
        .then(|| crate::audit::ExecutionAuditContext::from(state))
        .filter(|context| context.enabled);
    let mut persisted_row = None;
    let mut mirror = SqlMirror {
        summary_merged: false,
        usage_tracked: false,
    };
    if store.backend_name() != "postgres" {
        let read_back = audit_context.is_some();
        let (mirrored, usage_tracked) = state
            .transaction(|txn| {
                let (run, summary, usage) = (run.clone(), summary.cloned(), usage.cloned());
                Box::pin(async move {
                    let mirrored = mirror_run_update_in(txn, &run, summary.as_ref(), read_back)
                        .await
                        .map_err(|error| {
                            ApiError::internal_error(anyhow!(
                                "Failed to mirror run '{}' into canonical SQL: {error}",
                                run.id
                            ))
                        })?;
                    let usage_tracked = match (&mirrored, usage) {
                        (MirroredRun::Applied(_), Some(usage)) => {
                            track_execution_usage_in(txn, usage).await?;
                            true
                        }
                        _ => false,
                    };
                    Ok::<_, ApiError>((mirrored, usage_tracked))
                })
            })
            .await?;
        mirror.usage_tracked = usage_tracked;
        if let MirroredRun::Applied(row) = mirrored {
            mirror.summary_merged = true;
            persisted_row = row;
        }
    }
    let Some(audit_context) = audit_context else {
        return Ok(mirror);
    };
    let persisted = match persisted_row {
        Some(row) => row,
        None => crate::execution::run_summary::without_nodes(
            crate::entity::execution_run::Entity::find_by_id(&run.id),
        )
        .filter(crate::entity::execution_run::Column::AppId.eq(&run.app_id))
        .one(&state.db)
        .await?
        .ok_or(ApiError::NOT_FOUND)?,
    };
    crate::audit::record_execution_result(
        &audit_context,
        &persisted,
        &run.id,
        crate::entity::sea_orm_active_enums::AuditActorType::Executor,
    )
    .await?;
    Ok(mirror)
}

/// POST /execution/events
///
/// Push streaming events from executor. Requires executor JWT.
#[utoipa::path(
    post,
    path = "/execution/events",
    tag = "execution",
    request_body = PushEventsRequest,
    responses(
        (status = 200, description = "Events pushed successfully", body = PushEventsResponse),
        (status = 400, description = "Invalid request or JWT")
    ),
    security(
        ("executor_jwt" = [])
    )
)]
#[tracing::instrument(name = "POST /execution/events", skip(state, headers, body))]
pub async fn push_events(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(mut body): Json<PushEventsRequest>,
) -> Result<Json<PushEventsResponse>, ApiError> {
    let token = extract_bearer_token(&headers)?;

    let claims = verify_execution_jwt(token)
        .map_err(|e| ApiError::bad_request(format!("Invalid execution JWT: {}", e)))?;

    let store = get_state_store(&state).await?;
    let lease_identity = queue_lease_identity(body.job_id.as_deref(), body.lease_token.as_deref())?;
    let response = store_executor_events(
        &state,
        store.as_ref(),
        &claims,
        lease_identity,
        &mut body.events,
        true,
    )
    .await?;
    Ok(Json(response))
}

/// Stores one batch of executor events under the run's lease, when it has one.
/// `notify` wakes the run's reader; a caller about to report a status that
/// wakes it anyway passes false.
async fn store_executor_events(
    state: &AppState,
    store: &dyn ExecutionStateStore,
    claims: &ExecutionClaims,
    lease_identity: Option<(&str, &str)>,
    events: &mut [ExecutionEventInput],
    notify: bool,
) -> Result<PushEventsResponse, ApiError> {
    if events.len() > 1_000 {
        return Err(ApiError::bad_request(
            "an execution event callback may contain at most 1000 events",
        ));
    }
    if let Some((job_id, lease_token)) = lease_identity {
        store
            .validate_run_lease(&claims.run_id, &claims.app_id, job_id, lease_token)
            .await
            .map_err(map_lease_error)?;
    } else if backend_requires_queue_lease(store.backend_name()) {
        let run = store
            .get_run_for_app(&claims.run_id, &claims.app_id)
            .await
            .map_err(|e| ApiError::internal_error(anyhow!("Failed to get run: {}", e)))?
            .ok_or(ApiError::NOT_FOUND)?;
        if run.mode == StateRunMode::Queue {
            return Err(ApiError::bad_request(
                "queue events require job_id and lease_token for this state backend",
            ));
        }
    }

    // Executors are allowed to produce A2UI, but they do not hold the API's
    // Page-action signing key. Resolve the board identity from the signed
    // executor claims and replace every executable route before any payload
    // crosses the persistence boundary.
    if let Some(context) = page_action_sealing_context(state, claims).await? {
        seal_page_event_payloads(&context, events);
    }

    let expires_at = chrono::Utc::now().timestamp_millis() + 24 * 60 * 60 * 1000; // 24 hours
    let identity_mode = event_identity_mode(events, lease_identity.is_some())?;
    let (inputs, next_seq) = match identity_mode {
        EventIdentityMode::Stable => stable_event_inputs(&claims.run_id, events, expires_at)?,
        EventIdentityMode::Legacy => {
            // Old executors omitted identity. Keep their allocation contract,
            // while new executors avoid this cross-instance read/max/write race.
            let max_seq = store.get_max_sequence(&claims.run_id).await.map_err(|e| {
                ApiError::internal_error(anyhow!("Failed to get max sequence: {}", e))
            })?;
            let mut next = max_seq.saturating_add(1);
            let inputs = events
                .iter()
                .map(|event| {
                    let input = CreateEventInput {
                        id: create_id(),
                        run_id: claims.run_id.clone(),
                        sequence: next,
                        event_type: event.event_type.clone(),
                        payload: event.payload.clone(),
                        expires_at,
                    };
                    next = next.saturating_add(1);
                    input
                })
                .collect();
            (inputs, next)
        }
    };

    let accepted = store
        .push_events(inputs)
        .await
        .map_err(|e| ApiError::internal_error(anyhow!("Failed to push events: {}", e)))?;

    if accepted > 0 && notify {
        notify_realtime_run(state, claims, false).await;
    }
    crate::teams::runtime::output(state, claims, events).await?;

    Ok(PushEventsResponse {
        accepted,
        next_sequence: next_seq,
    })
}

// ============================================================================
// User endpoints (require user JWT or app access)
// ============================================================================

/// Read persisted state with the run's executor capability. Trusted queue
/// consumers use this before acknowledgement, independently of sandbox stdout.
pub async fn executor_result(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<serde_json::Value>, ApiError> {
    let token = extract_bearer_token(&headers)?;
    let claims =
        verify_execution_jwt(token).map_err(|_| ApiError::bad_request("Invalid executor JWT"))?;
    let store = get_state_store(&state).await?;
    let run = store
        .get_run_for_app(&claims.run_id, &claims.app_id)
        .await
        .map_err(|error| {
            ApiError::internal_error(anyhow!("Failed to read execution result: {error}"))
        })?
        .ok_or(ApiError::NOT_FOUND)?;
    Ok(Json(serde_json::json!({
        "run_id": run.id,
        "status": run.status,
        "terminal": run.status.is_terminal(),
    })))
}

/// Query params for long polling
#[derive(Clone, Debug, Deserialize, IntoParams, ToSchema)]
pub struct PollParams {
    /// Last event sequence received (for pagination)
    pub after_sequence: Option<i32>,
    /// Timeout in seconds for long polling (max 30)
    pub timeout: Option<u64>,
}

/// Response with run status and events
#[derive(Clone, Debug, Serialize, ToSchema)]
pub struct PollResponse {
    pub run_id: String,
    /// A finished run reports its final status, error and completion time only
    /// on the page that ends its events. Until then it reads as running.
    pub status: String,
    pub progress: i32,
    pub current_step: Option<String>,
    pub error: Option<String>,
    pub events: Vec<ExecutionEventOutput>,
    pub started_at: Option<String>,
    pub completed_at: Option<String>,
    /// More events follow this page: poll again with the last returned sequence.
    pub has_more: bool,
}

impl PollResponse {
    /// A poller that stops at a final status has then received every event.
    fn new(run: ExecutionRunRecord, page: EventReplay) -> Self {
        let (status, error, completed_at) = if run.status.is_terminal() && page.has_more {
            (StateRunStatus::Running, None, None)
        } else {
            (run.status, run.error_message, run.completed_at)
        };
        Self {
            run_id: run.id,
            status: format!("{status:?}"),
            progress: run.progress,
            current_step: run.current_step,
            error,
            events: page.events.into_iter().map(Into::into).collect(),
            started_at: run.started_at.and_then(rfc3339),
            completed_at: completed_at.and_then(rfc3339),
            has_more: page.has_more,
        }
    }
}

/// Event output for users
#[derive(Clone, Debug, Serialize, ToSchema)]
pub struct ExecutionEventOutput {
    pub sequence: i32,
    pub event_type: String,
    pub payload: serde_json::Value,
    pub created_at: String,
}

impl From<ExecutionEventRecord> for ExecutionEventOutput {
    fn from(event: ExecutionEventRecord) -> Self {
        Self {
            sequence: event.sequence,
            event_type: event.event_type,
            payload: event.payload,
            created_at: rfc3339(event.created_at).unwrap_or_default(),
        }
    }
}

fn rfc3339(unix_ms: i64) -> Option<String> {
    chrono::DateTime::from_timestamp_millis(unix_ms).map(|time| time.to_rfc3339())
}

/// The most events one poll returns.
const POLL_EVENT_LIMIT: usize = 100;

fn poll_after_sequence(after_sequence: Option<i32>) -> i32 {
    // Redis and DynamoDB turn this exclusive cursor into an inclusive lower
    // bound by adding one. Keep the public cursor inside that safe range and
    // treat older negative sentinels like the documented initial value.
    after_sequence.unwrap_or(-1).clamp(-1, i32::MAX - 1)
}

fn cursor_manages_delivery(after_sequence: Option<i32>) -> bool {
    after_sequence.is_some()
}

/// The page after the caller's cursor. The caller acknowledges every event it
/// receives, so the page runs on without gaps. Callers without a cursor get the
/// events not yet delivered instead, and those are marked delivered.
async fn poll_page(
    store: &dyn ExecutionStateStore,
    run: &ExecutionRunRecord,
    after_sequence: Option<i32>,
) -> Result<EventReplay, StateStoreError> {
    if cursor_manages_delivery(after_sequence) {
        let cursor = ReplayCursor {
            after_sequence: poll_after_sequence(after_sequence),
            limit: POLL_EVENT_LIMIT,
            terminal: run.status.is_terminal(),
        };
        return store.replay_events(&run.id, cursor).await;
    }
    let mut events = store
        .get_events(EventQuery {
            run_id: run.id.clone(),
            after_sequence: Some(poll_after_sequence(None)),
            only_undelivered: true,
            limit: Some(POLL_EVENT_LIMIT as i32 + 1),
        })
        .await?;
    let has_more = events.len() > POLL_EVENT_LIMIT;
    events.truncate(POLL_EVENT_LIMIT);
    // Marking one delivered retires it for good, which is only safe because
    // `get_events` fails the poll rather than handing back an event whose staged
    // payload it could not read for a transient reason. Only a payload the store
    // reports as gone comes through, marked, and it would not come back on a
    // retry either.
    if !events.is_empty() {
        let event_ids: Vec<String> = events.iter().map(|event| event.id.clone()).collect();
        let _ = store.mark_events_delivered(&run.id, &event_ids).await;
    }
    Ok(EventReplay { events, has_more })
}

/// A finished run whose remaining events cannot be read yet waits like a running
/// one, so pollers waiting for its final status do not spin.
fn page_answers_poll(run: &ExecutionRunRecord, page: &EventReplay) -> bool {
    !page.events.is_empty() || (run.status.is_terminal() && !page.has_more)
}

/// The run and its next page, read once per long-poll round.
async fn read_poll(
    store: &dyn ExecutionStateStore,
    claims: &ExecutionClaims,
    caller: &AppUser,
    after_sequence: Option<i32>,
) -> Result<(ExecutionRunRecord, EventReplay), ApiError> {
    let run = store
        .get_run_for_app(&claims.run_id, &claims.app_id)
        .await
        .map_err(|e| ApiError::internal_error(anyhow!("Failed to get run: {}", e)))?
        .ok_or(ApiError::NOT_FOUND)?;
    ensure_poll_token_holder(&run, claims, caller)?;
    let page = poll_page(store, &run, after_sequence)
        .await
        .map_err(|e| ApiError::internal_error(anyhow!("Failed to get events: {}", e)))?;
    Ok((run, page))
}

/// Receipts of isolated invokes carry a poll token for `/realtime/poll`, which
/// also requires the account that started the run. Here that token would stand
/// alone, so it needs the same account; tokens of async invokes stand alone.
fn ensure_poll_token_holder(
    run: &ExecutionRunRecord,
    claims: &ExecutionClaims,
    caller: &AppUser,
) -> Result<(), ApiError> {
    if run.mode != StateRunMode::KubernetesIsolated {
        return Ok(());
    }
    match caller.sub() {
        Ok(sub) if sub == claims.sub => Ok(()),
        _ => Err(ApiError::forbidden(
            "Replay this run through /realtime/poll with the account that started it",
        )),
    }
}

/// GET /execution/poll
///
/// Long poll for run status and events. Requires user JWT in Authorization header.
/// The JWT is returned from invoke endpoints (poll_token).
#[utoipa::path(
    get,
    path = "/execution/poll",
    tag = "execution",
    params(PollParams),
    responses(
        (status = 200, description = "Run status and the next page of events. Events continue without gaps from after_sequence. A finished run reports its final status only on the page with has_more false; until then it reads as running.", body = PollResponse),
        (status = 400, description = "Invalid request or JWT"),
        (status = 403, description = "The token comes from an isolated invoke; replay that run through /realtime/poll with the account that started it"),
        (status = 404, description = "Run not found")
    ),
    security(
        ("user_jwt" = [])
    )
)]
#[tracing::instrument(name = "GET /execution/poll", skip_all)]
pub async fn poll_status(
    State(state): State<AppState>,
    Extension(caller): Extension<AppUser>,
    headers: HeaderMap,
    Query(params): Query<PollParams>,
) -> Result<Json<PollResponse>, ApiError> {
    let token = extract_bearer_token(&headers)?;

    let claims = verify_user_jwt(token)
        .map_err(|e| ApiError::bad_request(format!("Invalid user JWT: {}", e)))?;

    let store = get_state_store(&state).await?;

    let timeout = params.timeout.unwrap_or(10).min(30);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(timeout);

    loop {
        let (run, page) =
            read_poll(store.as_ref(), &claims, &caller, params.after_sequence).await?;
        if page_answers_poll(&run, &page) || std::time::Instant::now() >= deadline {
            return Ok(Json(PollResponse::new(run, page)));
        }

        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    }
}

/// GET /execution/run/{run_id}
///
/// Get run status (requires app access via normal auth).
#[utoipa::path(
    get,
    path = "/execution/run/{run_id}",
    tag = "execution",
    params(
        ("run_id" = String, Path, description = "Run ID")
    ),
    responses(
        (status = 200, description = "Run status details", body = RunStatusResponse),
        (status = 401, description = "Unauthorized"),
        (status = 403, description = "Forbidden"),
        (status = 404, description = "Run not found")
    ),
    security(
        ("bearer_auth" = [])
    )
)]
#[tracing::instrument(name = "GET /execution/run/{run_id}", skip(state, user))]
pub async fn get_run_status(
    State(state): State<AppState>,
    axum::extract::Path(run_id): axum::extract::Path<String>,
    axum::Extension(user): axum::Extension<crate::middleware::jwt::AppUser>,
) -> Result<Json<RunStatusResponse>, ApiError> {
    let store = get_state_store(&state).await?;

    let run = store
        .get_run(&run_id)
        .await
        .map_err(|e| ApiError::internal_error(anyhow!("Failed to get run: {}", e)))?
        .ok_or(ApiError::NOT_FOUND)?;

    crate::ensure_permission!(
        user,
        &run.app_id,
        &state,
        crate::permission::role_permission::RolePermissions::ReadBoards
    );

    Ok(Json(RunStatusResponse {
        run_id: run.id,
        board_id: run.board_id,
        event_id: run.event_id,
        status: format!("{:?}", run.status),
        mode: format!("{:?}", run.mode),
        progress: run.progress,
        current_step: run.current_step,
        error: run.error_message,
        input_payload_len: run.input_payload_len,
        output_payload_len: run.output_payload_len,
        started_at: run.started_at.and_then(rfc3339),
        completed_at: run.completed_at.and_then(rfc3339),
        created_at: rfc3339(run.created_at).unwrap_or_default(),
    }))
}

/// Response with run status details
#[derive(Clone, Debug, Serialize, ToSchema)]
pub struct RunStatusResponse {
    pub run_id: String,
    pub board_id: String,
    pub event_id: Option<String>,
    pub status: String,
    pub mode: String,
    pub progress: i32,
    pub current_step: Option<String>,
    pub error: Option<String>,
    pub input_payload_len: i64,
    pub output_payload_len: i64,
    pub started_at: Option<String>,
    pub completed_at: Option<String>,
    pub created_at: String,
}

// ============================================================================
// Tracking
// ============================================================================

/// The usage row of one finished run, keyed by the run id in `version`.
#[derive(Clone)]
struct RunUsage {
    board_id: String,
    node_id: String,
    version: String,
    microseconds: i64,
    status: ExecutionStatus,
    user_id: Option<String>,
    technical_user_id: Option<String>,
    app_id: String,
}

fn run_usage(claims: &ExecutionClaims, run: &ExecutionRunRecord) -> Option<RunUsage> {
    if !run.status.is_terminal() {
        return None;
    }
    let microseconds = match (run.started_at, run.completed_at) {
        (Some(start), Some(end)) => (end - start) * 1000,
        _ => 0,
    };
    let status = match run.status {
        StateRunStatus::Completed => ExecutionStatus::Info,
        StateRunStatus::Failed => ExecutionStatus::Error,
        StateRunStatus::Cancelled => ExecutionStatus::Warn,
        _ => ExecutionStatus::Info,
    };
    Some(RunUsage {
        board_id: claims.board_id.clone(),
        node_id: claims.event_id.clone().unwrap_or_default(),
        version: claims.run_id.clone(),
        microseconds,
        status,
        user_id: account_user_id(&claims.sub).map(ToOwned::to_owned),
        technical_user_id: claims.technical_user_id.clone(),
        app_id: claims.app_id.clone(),
    })
}

/// [`track_execution_usage`] in a savepoint of `txn`: a refused row is logged and undone
/// alone, and only a conflict fails the transaction.
async fn track_execution_usage_in(
    txn: &sea_orm::DatabaseTransaction,
    usage: RunUsage,
) -> Result<(), DbErr> {
    let tracked = crate::db::savepoint::<_, _, DbErr>(txn, |sp| {
        Box::pin(async move { track_execution_usage(sp, &usage).await })
    })
    .await?;
    if let Err(e) = tracked {
        tracing::warn!(error=%e, "Failed to track execution usage");
    }
    Ok(())
}

async fn track_execution_usage<C: ConnectionTrait>(db: &C, usage: &RunUsage) -> Result<(), DbErr> {
    let existing: Option<String> = execution_usage_tracking::Entity::find()
        .select_only()
        .column(execution_usage_tracking::Column::Id)
        .filter(execution_usage_tracking::Column::Version.eq(&usage.version))
        .into_tuple()
        .one(db)
        .await?;
    if existing.is_some() {
        return Ok(());
    }

    let now = chrono::Utc::now().fixed_offset();
    let instance = std::env::var("INSTANCE_ID").ok();
    let record = execution_usage_tracking::ActiveModel {
        id: Set(create_id()),
        instance: Set(instance),
        board_id: Set(usage.board_id.clone()),
        node_id: Set(usage.node_id.clone()),
        version: Set(usage.version.clone()),
        microseconds: Set(usage.microseconds),
        status: Set(usage.status.clone()),
        user_id: Set(usage.user_id.clone()),
        technical_user_id: Set(usage.technical_user_id.clone()),
        app_id: Set(Some(usage.app_id.clone())),
        created_at: Set(now),
        updated_at: Set(now),
    };
    record.insert(db).await?;
    Ok(())
}

// ============================================================================
// Helpers
// ============================================================================

async fn page_action_sealing_context(
    state: &AppState,
    claims: &ExecutionClaims,
) -> Result<Option<PageActionSealingContext>, ApiError> {
    let Some(page) = claims.page_execution.as_ref() else {
        return Ok(None);
    };

    let event_id = claims
        .event_id
        .as_deref()
        .filter(|event_id| !event_id.trim().is_empty())
        .ok_or_else(|| {
            ApiError::bad_request("A Page execution token must identify its source Event")
        })?;
    if claims.app_id.trim().is_empty()
        || claims.board_id.trim().is_empty()
        || claims.run_id.trim().is_empty()
        || page.page_id.trim().is_empty()
        || page.manifest_revision.trim().is_empty()
    {
        return Err(ApiError::bad_request(
            "The Page execution token has an incomplete sealing context",
        ));
    }

    let board_etag = page
        .board_etag
        .as_deref()
        .map(str::trim)
        .filter(|etag| !etag.is_empty());
    if !matches!(
        (page.board_version, board_etag),
        (Some(_), None) | (None, Some(_))
    ) {
        return Err(ApiError::bad_request(
            "The Page execution token has an invalid board selector",
        ));
    }

    let authority_revision = page
        .entry_authority_revision
        .as_deref()
        .map(str::trim)
        .filter(|revision| !revision.is_empty());
    let allowed_entry_nodes = if let Some(authority_revision) = authority_revision {
        let manifest = load_exact_prerun_manifest(
            state,
            &claims.app_id,
            &claims.board_id,
            page.board_version,
            board_etag,
        )
        .await?;
        if manifest.signature != authority_revision
            || manifest.entry_node_ids.is_empty()
            || manifest
                .entry_node_ids
                .iter()
                .any(|node_id| node_id.trim().is_empty())
        {
            return Err(ApiError::bad_request(
                "The Page execution token has stale or invalid entry-node authority",
            ));
        }
        let allowed = manifest
            .entry_node_ids
            .iter()
            .cloned()
            .collect::<HashSet<_>>();
        if page
            .target_node_id
            .as_deref()
            .is_none_or(|target| !allowed.contains(target))
        {
            return Err(ApiError::bad_request(
                "The Page execution token target is outside its entry-node authority",
            ));
        }
        allowed
    } else if page.allowed_entry_node_ids.is_empty() && page.board_version.is_some() {
        // Compatibility for pinned Page executor JWTs minted before the
        // signed allow-list field existed. Pinned boards are immutable, so
        // reloading the selected version reproduces the original authority.
        let cached = state
            .master_board_shared(&claims.app_id, &claims.board_id, state, page.board_version)
            .await
            .map_err(|error| {
                tracing::error!(
                    error = %error,
                    app_id = %claims.app_id,
                    board_id = %claims.board_id,
                    version = ?page.board_version,
                    "Failed to load the pinned board for Page action sealing"
                );
                ApiError::internal_error(anyhow!(
                    "Failed to validate the Page execution board context"
                ))
            })?;
        let board = cached.board.as_ref();
        if board.id != claims.board_id
            || page
                .board_version
                .is_some_and(|expected| board.version != expected)
        {
            return Err(ApiError::bad_request(
                "The Page execution board context is invalid",
            ));
        }
        board
            .nodes
            .values()
            .chain(board.layers.values().flat_map(|layer| layer.nodes.values()))
            .filter(|node| node.start == Some(true))
            .map(|node| node.id.clone())
            .collect::<HashSet<_>>()
    } else if page.allowed_entry_node_ids.is_empty() {
        return Err(ApiError::bad_request(
            "The Latest Page execution token is missing its entry-node authority",
        ));
    } else {
        if page
            .allowed_entry_node_ids
            .iter()
            .any(|node_id| node_id.trim().is_empty())
        {
            return Err(ApiError::bad_request(
                "The Page execution token has an invalid entry-node authority",
            ));
        }
        let allowed = page
            .allowed_entry_node_ids
            .iter()
            .cloned()
            .collect::<HashSet<_>>();
        if page
            .target_node_id
            .as_deref()
            .is_some_and(|target| !allowed.contains(target))
        {
            return Err(ApiError::bad_request(
                "The Page execution token target is outside its entry-node authority",
            ));
        }
        allowed
    };

    Ok(Some(PageActionSealingContext {
        sub: claims.sub.clone(),
        technical_user_id: claims.technical_user_id.clone(),
        source_app_id: claims.app_id.clone(),
        source_event_id: event_id.to_string(),
        source_page_id: page.page_id.clone(),
        source_manifest_revision: page.manifest_revision.clone(),
        target_app_id: claims.app_id.clone(),
        target_board_id: claims.board_id.clone(),
        target_board_version: page.board_version,
        target_board_etag: page.board_etag.clone(),
        wasm_authority_revision: page.wasm_authority_revision.clone(),
        origin_run_id: claims.run_id.clone(),
        allowed_entry_nodes,
    }))
}

fn seal_page_event_payloads(
    context: &PageActionSealingContext,
    events: &mut [ExecutionEventInput],
) {
    for (batch_index, event) in events.iter_mut().enumerate() {
        let message_id = page_event_message_id(event, batch_index);
        let report = context.seal_payload(&event.event_type, &message_id, &mut event.payload);
        if report.sealed > 0 || report.rejected > 0 {
            tracing::debug!(
                message_id,
                sealed = report.sealed,
                rejected = report.rejected,
                "Sealed dynamic Page actions in an executor event"
            );
        }
    }
}

fn page_event_message_id(event: &ExecutionEventInput, batch_index: usize) -> String {
    event
        .id
        .as_deref()
        .filter(|id| !id.trim().is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| {
            event
                .sequence
                .map(|sequence| format!("sequence:{sequence}"))
        })
        .unwrap_or_else(|| format!("batch-index:{batch_index}"))
}

pub(super) fn extract_bearer_token(headers: &HeaderMap) -> Result<&str, ApiError> {
    crate::middleware::jwt::viewer_authorization(headers)
        .ok_or_else(|| ApiError::bad_request("Missing Authorization header".to_string()))?
        .strip_prefix("Bearer ")
        .ok_or_else(|| ApiError::bad_request("Invalid Authorization header format".to_string()))
}

fn queue_lease_identity<'a>(
    job_id: Option<&'a str>,
    lease_token: Option<&'a str>,
) -> Result<Option<(&'a str, &'a str)>, ApiError> {
    match (job_id, lease_token) {
        (None, None) => Ok(None),
        (Some(job_id), Some(lease_token)) => {
            validate_lease_component("job_id", job_id)?;
            validate_lease_component("lease_token", lease_token)?;
            Ok(Some((job_id, lease_token)))
        }
        _ => Err(ApiError::bad_request(
            "job_id and lease_token must be supplied together",
        )),
    }
}

fn validate_lease_component(name: &str, value: &str) -> Result<(), ApiError> {
    let valid = (16..=128).contains(&value.len())
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b':'));
    if valid {
        Ok(())
    } else {
        Err(ApiError::bad_request(format!(
            "{name} is not a valid queue ownership identifier"
        )))
    }
}

fn execution_event_id(run_id: &str, sequence: i32) -> String {
    let digest = blake3::hash(format!("{run_id}:{sequence}").as_bytes());
    format!("evt-{}", digest.to_hex())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EventIdentityMode {
    Stable,
    Legacy,
}

fn event_identity_mode(
    events: &[ExecutionEventInput],
    stable_required: bool,
) -> Result<EventIdentityMode, ApiError> {
    let mut saw_stable = false;
    let mut saw_legacy = false;
    for event in events {
        match (&event.id, event.sequence) {
            (Some(_), Some(_)) => saw_stable = true,
            (None, None) => saw_legacy = true,
            _ => {
                return Err(ApiError::bad_request(
                    "execution event id and sequence must be supplied together",
                ));
            }
        }
    }

    if saw_stable && saw_legacy {
        return Err(ApiError::bad_request(
            "an execution event batch cannot mix stable and legacy identities",
        ));
    }
    if stable_required && saw_legacy {
        return Err(ApiError::bad_request(
            "strict queue events require stable ids and sequences",
        ));
    }

    if saw_stable || stable_required {
        Ok(EventIdentityMode::Stable)
    } else {
        Ok(EventIdentityMode::Legacy)
    }
}

fn stable_event_inputs(
    run_id: &str,
    events: &[ExecutionEventInput],
    expires_at: i64,
) -> Result<(Vec<CreateEventInput>, i32), ApiError> {
    let mut previous_sequence = None;
    let mut inputs = Vec::with_capacity(events.len());
    for event in events {
        let id = event
            .id
            .as_deref()
            .ok_or_else(|| ApiError::bad_request("execution events require a stable id"))?;
        validate_lease_component("event id", id)?;
        let sequence = event
            .sequence
            .ok_or_else(|| ApiError::bad_request("execution events require a stable sequence"))?;
        if sequence < 0 || previous_sequence.is_some_and(|previous| sequence <= previous) {
            return Err(ApiError::bad_request(
                "execution event sequences must be non-negative and strictly increasing",
            ));
        }
        if id != execution_event_id(run_id, sequence) {
            return Err(ApiError::bad_request(
                "execution event id does not match its run and sequence",
            ));
        }
        previous_sequence = Some(sequence);
        inputs.push(CreateEventInput {
            id: id.to_string(),
            run_id: run_id.to_string(),
            sequence,
            event_type: event.event_type.clone(),
            payload: event.payload.clone(),
            expires_at,
        });
    }

    let next = previous_sequence.map_or(0, |sequence| sequence.saturating_add(1));
    Ok((inputs, next))
}

fn map_lease_error(error: StateStoreError) -> ApiError {
    match error {
        StateStoreError::NotFound => ApiError::NOT_FOUND,
        StateStoreError::LeaseConflict(message) => ApiError::conflict(message),
        other => ApiError::internal_error(anyhow!("Execution lease operation failed: {other}")),
    }
}

fn backend_requires_queue_lease(backend: &str) -> bool {
    matches!(backend, "cosmos" | "dynamodb" | "firestore" | "redis")
}

/// The execution state store shared by this process, built on first use
pub(crate) async fn get_state_store(
    state: &AppState,
) -> Result<Arc<dyn ExecutionStateStore>, ApiError> {
    state
        .execution_state_store
        .get_or_try_init(|| async {
            let mut config = crate::execution::state::StateStoreConfig::default()
                .with_db(Arc::new(state.db.clone()));

            // Pass AWS config and content store for DynamoDB backend
            #[cfg(feature = "aws")]
            {
                config = config.with_aws_config(state.aws_client.clone());
            }

            config = config.with_content_store(state.content_bucket.clone());

            #[cfg(feature = "s3")]
            {
                config = config.with_meta_store(state.meta_bucket.clone());
            }

            let store = crate::execution::state::create_state_store(config).await?;
            tracing::info!(
                backend = store.backend_name(),
                "Initialized execution state store"
            );
            Ok::<_, StateStoreError>(store)
        })
        .await
        .cloned()
        .map_err(|e| ApiError::internal_error(anyhow!("Failed to create state store: {}", e)))
}

#[cfg(test)]
mod page_action_delivery_tests {
    use super::*;

    fn callback_event(run_id: &str, sequence: Option<i32>) -> ExecutionEventInput {
        ExecutionEventInput {
            id: sequence.map(|sequence| execution_event_id(run_id, sequence)),
            sequence,
            event_type: "chunk".into(),
            payload: serde_json::json!({"value": sequence}),
        }
    }

    #[test]
    fn stateless_lambda_nonlease_callbacks_accept_canonical_identity() {
        let events = vec![
            callback_event("run-1", Some(0)),
            callback_event("run-1", Some(1)),
        ];
        assert_eq!(
            event_identity_mode(&events, false).expect("stable callback should be accepted"),
            EventIdentityMode::Stable
        );
        let (stored, next) =
            stable_event_inputs("run-1", &events, 1_900_000_000_000).expect("valid identity");
        assert_eq!(stored.len(), 2);
        assert_eq!(stored[0].id, execution_event_id("run-1", 0));
        assert_eq!(stored[1].sequence, 1);
        assert_eq!(next, 2);
    }

    #[test]
    fn stateless_lambda_cloud_queue_backends_require_lease_proof() {
        for backend in ["cosmos", "dynamodb", "firestore", "redis"] {
            assert!(backend_requires_queue_lease(backend));
        }
        for backend in ["postgres", "object_storage"] {
            assert!(!backend_requires_queue_lease(backend));
        }
    }

    #[test]
    fn legacy_callbacks_remain_compatible_but_cannot_mix_identity_modes() {
        let legacy = vec![callback_event("run-1", None)];
        assert_eq!(
            event_identity_mode(&legacy, false).expect("old executor should remain compatible"),
            EventIdentityMode::Legacy
        );
        assert!(event_identity_mode(&legacy, true).is_err());

        let mixed = vec![
            callback_event("run-1", Some(0)),
            callback_event("run-1", None),
        ];
        assert!(event_identity_mode(&mixed, false).is_err());
        let partial = vec![ExecutionEventInput {
            id: Some(execution_event_id("run-1", 0)),
            sequence: None,
            event_type: "chunk".into(),
            payload: serde_json::Value::Null,
        }];
        assert!(event_identity_mode(&partial, false).is_err());
    }

    #[test]
    fn canonical_identity_rejects_wrong_run_and_nonmonotonic_sequences() {
        let wrong_run = vec![callback_event("other-run", Some(0))];
        assert!(stable_event_inputs("run-1", &wrong_run, 1_900_000_000_000).is_err());

        let duplicate = vec![
            callback_event("run-1", Some(0)),
            callback_event("run-1", Some(0)),
        ];
        assert!(stable_event_inputs("run-1", &duplicate, 1_900_000_000_000).is_err());
        let negative = vec![callback_event("run-1", Some(-1))];
        assert!(stable_event_inputs("run-1", &negative, 1_900_000_000_000).is_err());
    }

    #[test]
    fn stateless_lambda_first_poll_starts_before_executor_sequence_zero() {
        assert_eq!(poll_after_sequence(None), -1);
        assert_eq!(poll_after_sequence(Some(0)), 0);
        assert_eq!(poll_after_sequence(Some(41)), 41);
        assert_eq!(poll_after_sequence(Some(i32::MIN)), -1);
        assert_eq!(poll_after_sequence(Some(i32::MAX)), i32::MAX - 1);
        assert!(!cursor_manages_delivery(None));
        assert!(cursor_manages_delivery(Some(-1)));
        assert!(cursor_manages_delivery(Some(41)));
    }

    fn unpinned_context() -> PageActionSealingContext {
        PageActionSealingContext {
            sub: "user-1".into(),
            technical_user_id: None,
            source_app_id: "app-1".into(),
            source_event_id: "event-1".into(),
            source_page_id: "page-1".into(),
            source_manifest_revision: "revision-1".into(),
            target_app_id: "app-1".into(),
            target_board_id: "board-1".into(),
            target_board_version: None,
            target_board_etag: None,
            wasm_authority_revision: None,
            origin_run_id: "run-1".into(),
            allowed_entry_nodes: HashSet::from(["entry-1".into()]),
        }
    }

    #[test]
    fn page_event_message_identity_prefers_id_then_sequence_then_batch_index() {
        let with_id = ExecutionEventInput {
            id: Some("executor-event-1".into()),
            sequence: Some(41),
            event_type: "chunk".into(),
            payload: serde_json::Value::Null,
        };
        let with_sequence = ExecutionEventInput {
            id: None,
            sequence: Some(42),
            event_type: "chunk".into(),
            payload: serde_json::Value::Null,
        };
        let without_identity = ExecutionEventInput {
            id: None,
            sequence: None,
            event_type: "chunk".into(),
            payload: serde_json::Value::Null,
        };

        assert_eq!(page_event_message_id(&with_id, 3), "executor-event-1");
        assert_eq!(page_event_message_id(&with_sequence, 3), "sequence:42");
        assert_eq!(page_event_message_id(&without_identity, 3), "batch-index:3");
    }

    #[test]
    fn unpinned_page_strips_routes_without_changing_event_order_or_identity() {
        let mut events = vec![
            ExecutionEventInput {
                id: Some("event-a".into()),
                sequence: Some(7),
                event_type: "a2ui".into(),
                payload: serde_json::json!({
                    "type": "surfaceUpdate",
                    "ordinal": 1,
                    "components": [{"id": "first", "component": {
                        "actions": [{
                            "name": "workflow_event",
                            "context": {"nodeId": "entry-1", "payload": "kept"}
                        }]
                    }}]
                }),
            },
            ExecutionEventInput {
                id: Some("event-b".into()),
                sequence: Some(8),
                event_type: "a2ui".into(),
                payload: serde_json::json!({
                    "type": "surfaceUpdate",
                    "ordinal": 2,
                    "components": [{"id": "second", "component": {
                        "actions": [{
                            "name": "workflow_event",
                            "context": {"nodeId": "entry-1"}
                        }]
                    }}]
                }),
            },
        ];

        seal_page_event_payloads(&unpinned_context(), &mut events);

        assert_eq!(events[0].id.as_deref(), Some("event-a"));
        assert_eq!(events[0].sequence, Some(7));
        assert_eq!(events[0].event_type, "a2ui");
        assert_eq!(events[0].payload["ordinal"], 1);
        assert!(
            events[0].payload["components"][0]["component"]["actions"][0]["context"]
                .get("nodeId")
                .is_none()
        );
        assert!(
            events[0].payload["components"][0]["component"]["actions"][0]
                .get("pageAction")
                .is_none()
        );
        assert_eq!(
            events[0].payload["components"][0]["component"]["actions"][0]["context"]["payload"],
            "kept"
        );

        assert_eq!(events[1].id.as_deref(), Some("event-b"));
        assert_eq!(events[1].sequence, Some(8));
        assert_eq!(events[1].event_type, "a2ui");
        assert_eq!(events[1].payload["ordinal"], 2);
        assert!(
            events[1].payload["components"][0]["component"]["actions"][0]["context"]
                .get("nodeId")
                .is_none()
        );
        assert!(
            events[1].payload["components"][0]["component"]["actions"][0]
                .get("pageAction")
                .is_none()
        );
    }
}

#[cfg(test)]
mod realtime_delivery_tests {
    use super::*;
    use crate::{execution::state::RunVariant, middleware::jwt::OpenIDUser};

    fn claims(changes: serde_json::Value) -> ExecutionClaims {
        let mut claims = serde_json::json!({
            "sub": "user-a", "run_id": "run-a", "app_id": "app-a", "board_id": "board-a",
            "callback_url": "", "typ": "user", "iss": "test", "aud": "test",
            "iat": 1, "nbf": 1, "exp": 4_102_444_800_i64, "jti": "test-token"
        });
        for (field, value) in changes.as_object().unwrap() {
            claims[field] = value.clone();
        }
        serde_json::from_value(claims).unwrap()
    }

    fn run(mode: StateRunMode) -> ExecutionRunRecord {
        ExecutionRunRecord {
            id: "run-a".into(),
            board_id: "board-a".into(),
            version: None,
            event_id: None,
            status: StateRunStatus::Running,
            mode,
            run_variant: RunVariant::Primary,
            variant_name: None,
            shadow_of_run_id: None,
            regression_run_id: None,
            input_payload_len: 0,
            output_payload_len: 0,
            error_message: None,
            progress: 0,
            current_step: None,
            started_at: None,
            completed_at: None,
            expires_at: None,
            user_id: Some("user-a".into()),
            technical_user_id: None,
            app_id: "app-a".into(),
            created_at: 0,
            updated_at: 0,
        }
    }

    fn account(sub: &str) -> AppUser {
        AppUser::OpenID(OpenIDUser {
            sub: sub.into(),
            access_token: "token".into(),
        })
    }

    /// Each dispatch's executor claims next to the user it stores on the run, the
    /// one account `can_read_run` lets subscribe.
    #[test]
    fn wakeups_reach_exactly_the_runs_user() {
        for (dispatch, run_user) in [
            (serde_json::json!({}), Some("user-a")),
            (
                serde_json::json!({"technical_user_id": "api-key"}),
                Some("user-a"),
            ),
            (serde_json::json!({"unattended": true}), Some("user-a")),
            (serde_json::json!({"shadow": true}), Some("user-a")),
            (
                serde_json::json!({"sub": "frontend:event-1:anonymous-session-1"}),
                None,
            ),
            (
                serde_json::json!({"sub": "sink:sink-1", "unattended": true}),
                None,
            ),
            (
                serde_json::json!({"sub": "inbound:event-1", "unattended": true}),
                None,
            ),
            (
                serde_json::json!({"sub": "regression:suite-1", "shadow": true}),
                None,
            ),
        ] {
            assert_eq!(
                realtime_recipient(&claims(dispatch.clone())),
                run_user,
                "{dispatch}"
            );
        }
    }

    /// A cron fire's updates must not make the owner's open clients poll: no client
    /// follows a run it did not start.
    #[test]
    fn unattended_runs_wake_nobody_while_attended_runs_wake_their_user() {
        for (dispatch, woken) in [
            (serde_json::json!({}), Some("user-a")),
            (
                serde_json::json!({"technical_user_id": "api-key"}),
                Some("user-a"),
            ),
            (serde_json::json!({"unattended": true}), None),
            (
                serde_json::json!({"sub": "sink:sink-1", "unattended": true}),
                None,
            ),
        ] {
            assert_eq!(
                realtime_wake_recipient(&claims(dispatch.clone())),
                woken,
                "{dispatch}"
            );
        }
    }

    fn event(sequence: i32) -> ExecutionEventRecord {
        ExecutionEventRecord {
            id: format!("event-{sequence}"),
            run_id: "run-a".into(),
            sequence,
            event_type: "chunk".into(),
            payload: serde_json::json!(sequence),
            delivered: false,
            expires_at: 4_102_444_800_000,
            created_at: 1_000,
        }
    }

    fn page(sequences: std::ops::Range<i32>, has_more: bool) -> EventReplay {
        EventReplay {
            events: sequences.map(event).collect(),
            has_more,
        }
    }

    fn finished(status: StateRunStatus) -> ExecutionRunRecord {
        ExecutionRunRecord {
            status,
            error_message: Some("broken".into()),
            completed_at: Some(2_000),
            progress: 100,
            ..run(StateRunMode::Http)
        }
    }

    /// `replay_events` answers with its canned page; `get_events` holds what is undelivered.
    #[derive(Debug, Default)]
    struct Store {
        replay: EventReplay,
        undelivered: Vec<ExecutionEventRecord>,
        cursors: std::sync::Mutex<Vec<ReplayCursor>>,
        queries: std::sync::Mutex<Vec<EventQuery>>,
        delivered: std::sync::Mutex<Vec<String>>,
    }

    #[async_trait::async_trait]
    impl ExecutionStateStore for Store {
        fn backend_name(&self) -> &'static str {
            "test"
        }

        async fn create_run(
            &self,
            _input: crate::execution::state::CreateRunInput,
        ) -> Result<ExecutionRunRecord, StateStoreError> {
            unimplemented!()
        }

        async fn get_run(
            &self,
            _run_id: &str,
        ) -> Result<Option<ExecutionRunRecord>, StateStoreError> {
            unimplemented!()
        }

        async fn get_run_for_app(
            &self,
            _run_id: &str,
            _app_id: &str,
        ) -> Result<Option<ExecutionRunRecord>, StateStoreError> {
            unimplemented!()
        }

        async fn update_run(
            &self,
            _run_id: &str,
            _input: UpdateRunInput,
        ) -> Result<ExecutionRunRecord, StateStoreError> {
            unimplemented!()
        }

        async fn list_runs_for_app(
            &self,
            _app_id: &str,
            _limit: i32,
            _cursor: Option<&str>,
        ) -> Result<Vec<ExecutionRunRecord>, StateStoreError> {
            unimplemented!()
        }

        async fn delete_expired_runs(&self) -> Result<i64, StateStoreError> {
            unimplemented!()
        }

        async fn push_events(
            &self,
            _events: Vec<CreateEventInput>,
        ) -> Result<i32, StateStoreError> {
            unimplemented!()
        }

        async fn get_events(
            &self,
            query: EventQuery,
        ) -> Result<Vec<ExecutionEventRecord>, StateStoreError> {
            let limit = query.limit.map_or(usize::MAX, |limit| limit as usize);
            self.queries.lock().unwrap().push(query);
            Ok(self.undelivered.iter().take(limit).cloned().collect())
        }

        async fn replay_events(
            &self,
            _run_id: &str,
            cursor: ReplayCursor,
        ) -> Result<EventReplay, StateStoreError> {
            self.cursors.lock().unwrap().push(cursor);
            Ok(self.replay.clone())
        }

        async fn get_max_sequence(&self, _run_id: &str) -> Result<i32, StateStoreError> {
            unimplemented!()
        }

        async fn mark_events_delivered(
            &self,
            _run_id: &str,
            event_ids: &[String],
        ) -> Result<(), StateStoreError> {
            self.delivered.lock().unwrap().extend_from_slice(event_ids);
            Ok(())
        }

        async fn delete_expired_events(&self) -> Result<i64, StateStoreError> {
            unimplemented!()
        }
    }

    #[tokio::test]
    async fn cursor_polls_page_through_the_contiguous_replay() {
        let store = Store {
            replay: page(5..7, true),
            undelivered: vec![event(9)],
            ..Default::default()
        };
        let running = run(StateRunMode::Http);
        let replayed = poll_page(&store, &running, Some(4)).await.unwrap();
        let replayed: Vec<i32> = replayed.events.iter().map(|event| event.sequence).collect();
        assert_eq!(replayed, [5, 6]);
        poll_page(&store, &finished(StateRunStatus::Completed), Some(i32::MIN))
            .await
            .unwrap();

        let cursors = store.cursors.lock().unwrap();
        assert_eq!(
            cursors
                .iter()
                .map(|cursor| (cursor.after_sequence, cursor.limit, cursor.terminal))
                .collect::<Vec<_>>(),
            [(4, POLL_EVENT_LIMIT, false), (-1, POLL_EVENT_LIMIT, true)]
        );
        assert!(store.queries.lock().unwrap().is_empty());
        assert!(store.delivered.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn polls_without_a_cursor_take_and_mark_one_page_of_undelivered_events() {
        let store = Store {
            undelivered: (0..POLL_EVENT_LIMIT as i32 + 5).map(event).collect(),
            ..Default::default()
        };
        let legacy = poll_page(&store, &run(StateRunMode::Http), None)
            .await
            .unwrap();
        assert_eq!(legacy.events.len(), POLL_EVENT_LIMIT);
        assert!(legacy.has_more);
        assert_eq!(
            *store.delivered.lock().unwrap(),
            (0..POLL_EVENT_LIMIT as i32)
                .map(|sequence| format!("event-{sequence}"))
                .collect::<Vec<_>>()
        );
        let queries = store.queries.lock().unwrap();
        assert_eq!(queries[0].after_sequence, Some(-1));
        assert_eq!(queries[0].limit, Some(POLL_EVENT_LIMIT as i32 + 1));
        assert!(queries[0].only_undelivered);
        assert!(store.cursors.lock().unwrap().is_empty());
    }

    #[test]
    fn a_finished_run_reads_as_running_until_its_last_page() {
        for status in [StateRunStatus::Completed, StateRunStatus::Failed] {
            let pending = PollResponse::new(finished(status.clone()), page(0..100, true));
            assert_eq!(pending.status, "Running");
            assert_eq!((pending.error, pending.completed_at), (None, None));
            assert!(pending.has_more);
            assert_eq!(pending.events.len(), 100);

            let last = PollResponse::new(finished(status.clone()), page(100..102, false));
            assert_eq!(last.status, format!("{status:?}"));
            assert_eq!(last.error.as_deref(), Some("broken"));
            assert!(last.completed_at.is_some());
            assert!(!last.has_more);
        }
        let running = PollResponse::new(run(StateRunMode::Http), page(0..1, true));
        assert_eq!(running.status, "Running");
        assert!(running.has_more);
    }

    #[test]
    fn a_poll_answers_with_events_or_a_finished_runs_last_page() {
        let running = run(StateRunMode::Http);
        let done = finished(StateRunStatus::Completed);
        assert!(page_answers_poll(&running, &page(0..1, false)));
        assert!(page_answers_poll(&done, &page(0..0, false)));
        assert!(page_answers_poll(&done, &page(0..1, true)));
        assert!(!page_answers_poll(&running, &page(0..0, false)));
        assert!(!page_answers_poll(&running, &page(0..0, true)));
        assert!(
            !page_answers_poll(&done, &page(0..0, true)),
            "events of a finished run that cannot be read yet are waited for"
        );
    }

    #[test]
    fn isolated_receipt_tokens_need_the_account_that_started_the_run() {
        let token = claims(serde_json::json!({}));
        let isolated = run(StateRunMode::KubernetesIsolated);
        assert!(ensure_poll_token_holder(&isolated, &token, &account("user-a")).is_ok());
        for caller in [AppUser::Unauthorized, account("user-b")] {
            assert_eq!(
                ensure_poll_token_holder(&isolated, &token, &caller)
                    .unwrap_err()
                    .status(),
                403
            );
        }
        for mode in [StateRunMode::Queue, StateRunMode::Local, StateRunMode::Http] {
            assert!(ensure_poll_token_holder(&run(mode), &token, &AppUser::Unauthorized).is_ok());
        }
    }
}

#[cfg(test)]
mod usage_tracking_tests {
    #[test]
    fn execution_usage_names_only_account_users() {
        let source = include_str!("progress.rs");
        let tracked = source
            .split_once("fn run_usage(")
            .expect("terminal runs track their usage")
            .1;
        let tracked = tracked.split_once("\n}\n").expect("the function ends").0;
        assert!(tracked.contains("user_id: account_user_id(&claims.sub)"));
        assert!(!source.contains(concat!("execution_claim", "_user_id")));
    }
}

#[cfg(test)]
mod terminal_bundle_tests {
    use super::*;

    /// The body a current executor sends with a terminal status, its compute
    /// evidence in the exact shape `executor::quota` reports it.
    fn bundled_terminal_update() -> serde_json::Value {
        serde_json::json!({
            "progress": 100,
            "status": "completed",
            "job_id": "job-0000000000000001",
            "lease_token": "lease-000000000000001",
            "compute": {
                "functionName": "executor-async", "requestId": "request-1", "memoryMb": 4096,
                "architecture": "arm64", "region": "eu-west-1",
                "startedAt": "2026-12-07T00:00:00Z", "measuredDurationMs": 812,
                "status": "completed", "revision": "executor-finished", "operationId": null,
                "payerId": null, "role": "executor", "costClass": "workflow_compute",
                "billedDurationMs": null, "costMicroUsd": null, "evidence": "measured_estimate",
                "rateVersion": "aws-lambda-reference-2026-09"
            },
            "events": [{
                "id": execution_event_id("run-1", 3), "sequence": 3,
                "event_type": "log", "payload": {"message": "Execution completed"}
            }],
            "quota_finish": {
                "phase": "finish", "attempt_id": "attempt-1", "runtime_ms": 640,
                "status": "completed"
            },
            "log_level": 1,
            "logs": 0
        })
    }

    #[test]
    fn a_terminal_update_takes_its_bundle_beside_the_flat_summary() {
        let body: ProgressUpdateRequest =
            serde_json::from_value(bundled_terminal_update()).unwrap();
        let compute = body.compute.expect("compute evidence");
        assert_eq!(compute.status, "completed");
        assert_eq!(compute.measured_duration_ms, Some(812));
        let events = body.events.expect("events");
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].sequence, Some(3));
        let finish = body.quota_finish.expect("quota settlement");
        assert_eq!(finish.attempt_id, "attempt-1");
        assert_eq!(finish.runtime_ms, 640);
        assert_eq!(body.summary.log_level, Some(1));
        assert_eq!(body.summary.logs, Some(0));
    }

    #[test]
    fn an_older_executor_update_carries_no_bundle() {
        let body: ProgressUpdateRequest = serde_json::from_value(serde_json::json!({
            "status": "running",
            "job_id": "job-0000000000000001",
            "lease_token": "lease-000000000000001",
            "lease_duration_ms": 300000
        }))
        .unwrap();
        assert!(body.compute.is_none());
        assert!(body.events.is_none());
        assert!(body.quota_finish.is_none());
    }

    #[test]
    fn answers_name_the_bundle_only_where_it_applies() {
        let busy = ProgressUpdateResponse {
            accepted: false,
            status: "Running".into(),
            lease_acquired: Some(false),
            lease_expires_at: Some(1),
            ..Default::default()
        };
        assert_eq!(
            serde_json::to_value(&busy).unwrap(),
            serde_json::json!({
                "accepted": false, "status": "Running", "lease_acquired": false,
                "lease_expires_at": 1
            })
        );
        let acquired = ProgressUpdateResponse {
            accepted: true,
            status: "Running".into(),
            lease_acquired: Some(true),
            lease_expires_at: Some(1),
            terminal_bundle: Some(true),
            compute_recorded: Some(true),
            ..Default::default()
        };
        let value = serde_json::to_value(&acquired).unwrap();
        assert_eq!(value["terminal_bundle"], true);
        assert_eq!(value["compute_recorded"], true);
        assert!(value.get("quota_settled").is_none());
    }
}
