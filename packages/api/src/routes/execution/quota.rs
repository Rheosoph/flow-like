use crate::{
    compute_attempts::AttemptReport,
    error::ApiError,
    execution::{ExecutionClaims, verify_execution_jwt},
    state::AppState,
};
use axum::{Json, extract::State, http::HeaderMap};
use flow_like_types::utils::constant_time_eq;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use utoipa::ToSchema;

#[derive(Deserialize)]
pub struct QuotaCallback {
    phase: String,
    attempt_id: String,
    runtime_ms: Option<u64>,
    status: Option<String>,
    compute: Option<AttemptReport>,
}

pub async fn report(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<QuotaCallback>,
) -> Result<Json<Value>, ApiError> {
    let token = headers
        .get("authorization")
        .and_then(|h| h.to_str().ok())
        .and_then(|h| h.strip_prefix("Bearer "))
        .ok_or(ApiError::UNAUTHORIZED)?;
    let claims = verify_execution_jwt(token).map_err(|_| ApiError::UNAUTHORIZED)?;
    let limit = signed_runtime_allowance(&claims)?;
    validate_attempt_id(&body.attempt_id)?;
    let accepted = match body.phase.as_str() {
        "attempt" => {
            let report = body
                .compute
                .ok_or_else(|| ApiError::bad_request("Compute attempt evidence is required"))?;
            record_compute_attempt(&state, &claims, report).await?;
            true
        }
        "start" => {
            crate::quota::claim_cloud(&state, &claims.run_id, &body.attempt_id, limit).await?
        }
        "poll" => {
            crate::quota::cloud_should_continue(&state, &claims.run_id, &body.attempt_id).await?
        }
        "finish" => {
            let duration = body
                .runtime_ms
                .ok_or_else(|| ApiError::bad_request("Measured runtime is required"))?;
            finish_runtime(
                &state,
                &claims,
                &body.attempt_id,
                duration,
                body.status.as_deref().unwrap_or("unknown"),
            )
            .await?;
            true
        }
        "reject" => {
            crate::quota::release_unstarted(
                &state,
                &claims.run_id,
                "executor rejected before workflow execution",
            )
            .await?;
            true
        }
        _ => return Err(ApiError::bad_request("Unknown quota callback phase")),
    };
    Ok(Json(json!({"accepted":accepted})))
}

#[derive(Deserialize, ToSchema)]
pub struct SupervisedFinish {
    /// Runtime the execution manager measured for the run, in milliseconds.
    runtime_ms: u64,
    /// Terminal status the execution manager observed, such as `completed` or `failed`.
    status: String,
}

#[derive(Serialize, ToSchema)]
pub struct SupervisedFinishResponse {
    /// Whether this report settled the run; `false` when an earlier settlement stands
    /// or the run never claimed its quota.
    accepted: bool,
}

/// POST /execution/quota/supervised
///
/// Settles a finished run's runtime quota from the execution manager that
/// supervised it, when the run could not settle it itself. Requires the run's
/// executor JWT and the execution manager token.
#[utoipa::path(
    post,
    path = "/execution/quota/supervised",
    tag = "execution",
    request_body = SupervisedFinish,
    responses(
        (status = 200, description = "The run's runtime is settled", body = SupervisedFinishResponse),
        (status = 400, description = "Invalid status"),
        (status = 401, description = "Missing or invalid execution manager or executor credentials"),
        (status = 404, description = "The run has no quota reservation")
    ),
    security(("executor_jwt" = []))
)]
pub async fn supervised(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<SupervisedFinish>,
) -> Result<Json<SupervisedFinishResponse>, ApiError> {
    if !from_execution_manager(&headers) {
        return Err(ApiError::UNAUTHORIZED);
    }
    let token = headers
        .get("authorization")
        .and_then(|h| h.to_str().ok())
        .and_then(|h| h.strip_prefix("Bearer "))
        .ok_or(ApiError::UNAUTHORIZED)?;
    let claims = verify_execution_jwt(token).map_err(|_| ApiError::UNAUTHORIZED)?;
    signed_runtime_allowance(&claims)?;
    if body.status.is_empty()
        || body.status.len() > 32
        || !body
            .status
            .bytes()
            .all(|b| b.is_ascii_alphabetic() || b == b'_')
    {
        return Err(ApiError::bad_request("Invalid supervised run status"));
    }
    let accepted =
        crate::quota::finish_supervised(&state, &claims.run_id, body.runtime_ms, &body.status)
            .await?;
    Ok(Json(SupervisedFinishResponse { accepted }))
}

/// Only deployments that run an execution manager configure its token.
fn from_execution_manager(headers: &HeaderMap) -> bool {
    let Ok(expected) = std::env::var("EXECUTION_MANAGER_TOKEN") else {
        return false;
    };
    let mut values = headers.get_all("x-execution-manager-token").iter();
    match (values.next(), values.next()) {
        (Some(value), None) => {
            expected.len() >= 32 && constant_time_eq(value.as_bytes(), expected.as_bytes())
        }
        _ => false,
    }
}

fn signed_runtime_allowance(claims: &ExecutionClaims) -> Result<u64, ApiError> {
    claims
        .runtime_limit_ms
        .ok_or_else(|| ApiError::forbidden("This execution has no signed runtime allowance"))
}

fn validate_attempt_id(attempt_id: &str) -> Result<(), ApiError> {
    if attempt_id.is_empty() || attempt_id.len() > 128 {
        return Err(ApiError::bad_request("Invalid worker attempt identity"));
    }
    Ok(())
}

fn normalize_executor_compute_attempt(
    claims: &ExecutionClaims,
    mut report: AttemptReport,
) -> Result<AttemptReport, ApiError> {
    signed_runtime_allowance(claims)?;
    report.operation_id = Some(claims.run_id.clone());
    report.role = "executor".into();
    report.cost_class = "workflow_compute".into();
    report.evidence = "measured_estimate".into();
    report.billed_duration_ms = None;
    report.cost_micro_usd = None;
    report.rate_version = crate::compute_attempts::RATE_VERSION.into();
    Ok(report)
}

/// Records the executor's evidence of its own physical attempt. The server
/// fixes the operation, payer and pricing; the executor reports only what it measured.
pub(super) async fn record_compute_attempt(
    state: &AppState,
    claims: &ExecutionClaims,
    report: AttemptReport,
) -> Result<(), ApiError> {
    let mut report = normalize_executor_compute_attempt(claims, report)?;
    report.payer_id = Some(crate::quota::operation_payer(state, &claims.run_id).await?);
    crate::compute_attempts::record(&state.db, state.db_dialect, report).await?;
    Ok(())
}

/// Settles the runtime the worker that claimed the run's quota measured.
pub(super) async fn finish_runtime(
    state: &AppState,
    claims: &ExecutionClaims,
    attempt_id: &str,
    runtime_ms: u64,
    status: &str,
) -> Result<(), ApiError> {
    finish_runtime_with_compute(state, claims, attempt_id, runtime_ms, status, None)
        .await
        .map(|_| ())
}

/// Settles runtime quota and records a bundled executor compute attempt inside
/// a single database transaction. Whether the attempt was recorded is the result,
/// as for [`crate::quota::finish_cloud_with_compute`].
pub(super) async fn finish_runtime_with_compute(
    state: &AppState,
    claims: &ExecutionClaims,
    attempt_id: &str,
    runtime_ms: u64,
    status: &str,
    compute: Option<AttemptReport>,
) -> Result<Option<bool>, ApiError> {
    signed_runtime_allowance(claims)?;
    validate_attempt_id(attempt_id)?;
    let compute = compute
        .map(|report| normalize_executor_compute_attempt(claims, report))
        .transpose()?;
    crate::quota::finish_cloud_with_compute(
        state,
        &claims.run_id,
        attempt_id,
        runtime_ms,
        status,
        compute,
    )
    .await
}
