//! Scheduled fires delivered in bulk (`POST /sink/trigger/batch`).
//!
//! A queue consumer posts the fires it read together. Each fire runs every check and writes
//! every record a single `/sink/trigger/async` fire does; only the executor invocation is
//! shared among the runs of one tenant.

use super::trigger::{
    FIRE_BATCH, ServiceTriggerRequest, SharedFireBatch, authenticate_service, drain_batch,
    fire_authenticated, settle_parked,
};
use crate::{
    error::ApiError,
    execution::{DispatchError, fire_batch::is_stale, rejection},
    state::AppState,
};
use axum::{Json, extract::State, http::HeaderMap, http::StatusCode};
use futures::StreamExt;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use utoipa::ToSchema;

const MAX_FIRES_PER_BATCH: usize = 200;
const FIRE_CONCURRENCY: usize = 8;

#[derive(Debug, Deserialize, ToSchema)]
pub struct BatchFire {
    /// The event the schedule fires.
    pub event_id: String,
    /// The sink type; the token must allow it.
    #[serde(default = "default_sink_type")]
    pub sink_type: String,
    /// When the scheduler meant to fire, RFC 3339. Fires older than 30 minutes are dropped.
    #[serde(default)]
    pub scheduled_time: Option<String>,
    /// Identity of this occurrence; a repeat replays the first answer instead of running again.
    #[serde(default)]
    pub idempotency_key: Option<String>,
}

fn default_sink_type() -> String {
    "cron".to_string()
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct BatchTriggerRequest {
    pub fires: Vec<BatchFire>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct BatchFireResult {
    /// Position of the fire in the request.
    pub index: usize,
    pub success: bool,
    pub run_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Why no run started although nothing failed: `runs_on_device`, `inactive`, `refused`,
    /// `stale`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub skipped: Option<String>,
    /// The consumer should deliver this fire again.
    pub retry: bool,
    /// The event no longer has a sink, so its schedule is an orphan.
    pub missing_sink: bool,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct BatchTriggerResponse {
    pub results: Vec<BatchFireResult>,
}

impl BatchFireResult {
    fn done(index: usize) -> Self {
        Self {
            index,
            success: true,
            run_id: None,
            error: None,
            skipped: None,
            retry: false,
            missing_sink: false,
        }
    }

    fn skipped(index: usize, reason: &str) -> Self {
        Self {
            skipped: Some(reason.to_string()),
            ..Self::done(index)
        }
    }

    fn rejected(index: usize, error: &ApiError) -> Self {
        let status = error.status();
        let retry = status.is_server_error()
            || matches!(
                status,
                StatusCode::REQUEST_TIMEOUT | StatusCode::TOO_MANY_REQUESTS
            );
        Self {
            success: false,
            error: Some(
                error
                    .public_message()
                    .unwrap_or(error.public_code())
                    .to_string(),
            ),
            retry,
            missing_sink: status == StatusCode::NOT_FOUND && error.public_code() == "NOT_FOUND",
            ..Self::done(index)
        }
    }

    fn from_response(index: usize, response: super::trigger::ServiceTriggerResponse) -> Self {
        Self {
            index,
            success: response.success,
            run_id: response.run_id,
            retry: !response.success,
            error: response.error,
            skipped: response.skipped,
            missing_sink: false,
        }
    }
}

/// Fires several scheduled events at once, sharing executor invocations among the runs of one
/// tenant. Each fire answers like `/sink/trigger/async`: skipped, refused, over quota or run.
#[utoipa::path(
    post,
    path = "/sink/trigger/batch",
    tag = "sink",
    request_body = BatchTriggerRequest,
    responses(
        (status = 200, description = "One result per fire, in request order. `retry` marks the fires the caller should deliver again.", body = BatchTriggerResponse),
        (status = 400, description = "The batch is empty or too large"),
        (status = 401, description = "Unauthorized"),
        (status = 403, description = "Token not authorized for a sink type")
    ),
    security(
        ("bearer_auth" = [])
    )
)]
#[tracing::instrument(name = "POST /sink/trigger/batch", skip_all)]
pub async fn trigger_batch(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(request): Json<BatchTriggerRequest>,
) -> Result<Json<BatchTriggerResponse>, ApiError> {
    let (token, claims) = authenticate_service(&state, &headers).await?;
    if request.fires.is_empty() || request.fires.len() > MAX_FIRES_PER_BATCH {
        return Err(ApiError::bad_request(format!(
            "A batch carries 1 to {MAX_FIRES_PER_BATCH} fires"
        )));
    }

    let batch: SharedFireBatch = Default::default();
    let now = chrono::Utc::now();
    let event_ids: Vec<String> = request
        .fires
        .iter()
        .map(|fire| fire.event_id.clone())
        .collect();

    let mut results: Vec<BatchFireResult> =
        futures::stream::iter(request.fires.into_iter().enumerate())
            .map(|(index, fire)| {
                let (state, token, claims, batch) = (&state, &token, &claims, batch.clone());
                async move {
                    if is_stale(fire.scheduled_time.as_deref(), now) {
                        tracing::warn!(
                            event_id = %fire.event_id,
                            scheduled_time = ?fire.scheduled_time,
                            "Dropping a scheduled fire that is too old to run"
                        );
                        return BatchFireResult::skipped(index, "stale");
                    }
                    let trigger = ServiceTriggerRequest {
                        event_id: fire.event_id,
                        sink_type: fire.sink_type,
                        payload: None,
                    };
                    let fired = FIRE_BATCH
                        .scope(
                            batch,
                            fire_authenticated(
                                state,
                                token,
                                claims,
                                fire.idempotency_key.as_deref(),
                                trigger,
                            ),
                        )
                        .await;
                    match fired {
                        Ok(response) => BatchFireResult::from_response(index, response),
                        Err(error) => BatchFireResult::rejected(index, &error),
                    }
                }
            })
            .buffer_unordered(FIRE_CONCURRENCY)
            .collect()
            .await;

    let by_run: HashMap<String, usize> = results
        .iter()
        .filter_map(|result| Some((result.run_id.clone()?, result.index)))
        .collect();
    let deferred = drain_batch(&batch);
    tracing::info!(
        fires = results.len(),
        deferred = deferred.len(),
        "Dispatching a batch of scheduled runs"
    );
    for outcome in state.dispatcher.dispatch_async_batch(deferred).await {
        let Some(&index) = by_run.get(&outcome.run_id) else {
            continue;
        };
        let dispatched = outcome.result.is_ok();
        settle_parked(&state, &batch, &outcome.run_id, dispatched).await;
        if let Err(error) = outcome.result
            && let Some(result) = results.iter_mut().find(|result| result.index == index)
        {
            record_failed_dispatch(&state, &event_ids[index], &outcome.run_id, &error, result)
                .await;
        }
    }

    results.sort_by_key(|result| result.index);
    Ok(Json(BatchTriggerResponse { results }))
}

async fn record_failed_dispatch(
    state: &AppState,
    event_id: &str,
    run_id: &str,
    error: &DispatchError,
    result: &mut BatchFireResult,
) {
    if let Err(record) =
        crate::audit::record_execution_dispatch_failure(state, run_id, "sink").await
    {
        tracing::warn!(%run_id, %record, "Could not record the failed dispatch");
    }
    let message = format!("Dispatch failed: {error}");
    tracing::error!(%run_id, %event_id, %error, "Batched dispatch failed");
    let _ = super::trigger::record_trigger_rejection(
        state,
        event_id,
        rejection::RejectionStage::Dispatch,
        &message,
        None,
        Some(run_id.to_string()),
        None,
    )
    .await;
    result.success = false;
    result.error = Some(message);
    result.retry = !matches!(error, DispatchError::Quota(_) | DispatchError::LocalOnly(_));
}
