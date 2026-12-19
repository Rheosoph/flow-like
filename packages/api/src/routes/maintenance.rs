//! Service-authenticated maintenance jobs for stateless deployments.
//!
//! The caller can select only an allowlisted job. It never receives database
//! credentials; all privileged work stays behind this API boundary.

use axum::{Json, Router, extract::State, http::HeaderMap, routing::post};
use flow_like_types::{
    cache::CacheCleanupResult,
    maintenance::{
        CapacityRepairResult, DeletionQueueMaintenanceResult, MaintenanceRunRequest,
        MaintenanceRunResponse, RegressionSuitesMaintenanceResult, RunSweepMaintenanceResult,
        StateCleanupMaintenanceResult, TelemetryAlertsMaintenanceResult,
    },
};
use tracing::Instrument;

use crate::{
    cache::{require_cache_store, sweeper::sweep_once as sweep_cache_once},
    channel::sweep_expired as sweep_channels_once,
    error::ApiError,
    execution::{
        run_sweeper::{RunSweeperConfig, sweep_once as sweep_runs_once},
        state::ExecutionStateStore,
    },
    state::AppState,
    telemetry::alerts::{TelemetryAlertConfig, evaluate_once},
};

/// One exported span per maintenance task, so a slow pass names its slow step.
macro_rules! traced {
    ($name:literal, $task:expr) => {
        $task.instrument(tracing::info_span!(target: "flow_like::observability", $name))
    };
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/run", post(run_maintenance_job))
        .nest("/quotas", crate::routes::quota_recovery::routes())
        .route(
            "/hosted-ai/{id}",
            post(crate::routes::chat::hosted_worker::work),
        )
        .route(
            "/compute-attempts/reconcile",
            post(crate::routes::compute_reconciliation::reconcile),
        )
        .route(
            "/compute-attempts/pending",
            axum::routing::get(crate::routes::compute_reconciliation::pending),
        )
}

#[tracing::instrument(
    name = "POST /maintenance/run",
    skip(state, headers),
    fields(job = request.job().as_str(), idempotency_key)
)]
async fn run_maintenance_job(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(request): Json<MaintenanceRunRequest>,
) -> Result<Json<MaintenanceRunResponse>, ApiError> {
    authorize(&headers, state.maintenance_token.as_deref())?;

    let idempotency_key = headers
        .get("idempotency-key")
        .and_then(|value| value.to_str().ok())
        .unwrap_or("<none>");
    tracing::Span::current().record("idempotency_key", idempotency_key);

    match request {
        MaintenanceRunRequest::Payments => {
            let result = crate::payments::worker::run_once(&state, 10).await?;
            Ok(Json(MaintenanceRunResponse::Payments(result)))
        }
        MaintenanceRunRequest::TelemetryAlerts => {
            let config = TelemetryAlertConfig::from_env();
            let result = evaluate_once(&state, &config).await.map_err(|error| {
                tracing::error!(error = %error, "Scheduled telemetry alert evaluation failed");
                ApiError::internal_error(flow_like_types::anyhow!(
                    "Telemetry alert evaluation failed: {}",
                    error
                ))
            })?;

            tracing::info!(
                evaluated = result.evaluated,
                triggered = result.triggered,
                resolved = result.resolved,
                "Maintenance telemetry alert evaluation completed"
            );

            Ok(Json(MaintenanceRunResponse::TelemetryAlerts(
                TelemetryAlertsMaintenanceResult {
                    evaluated: result.evaluated,
                    triggered: result.triggered,
                    resolved: result.resolved,
                },
            )))
        }
        MaintenanceRunRequest::CacheCleanup => {
            if let Err(error) = crate::teams::sweep(&state).await {
                tracing::error!(%error, "Teams state cleanup failed");
            }
            // Channel rows are expiring coordination state with no native TTL either; they ride
            // the same scheduled job so serverless deployments need no second trigger.
            match sweep_channels_once(&state.db, state.db_dialect).await {
                Ok(deleted) => {
                    tracing::info!(deleted, "Maintenance channel sweep completed")
                }
                Err(error) => {
                    tracing::error!(error = %error, "Scheduled channel sweep failed")
                }
            }

            // Needs no cache backend, so it runs before the cache store is required.
            if let Err(error) = crate::locked_storage::sweep_abandoned_uploads(&state).await {
                tracing::error!(%error, "Scheduled abandoned locked upload sweep failed");
            }
            if let Err(error) = crate::locked_storage::sweep_expired_versions(&state).await {
                tracing::error!(%error, "Scheduled locked retention deletion sweep failed");
            }
            if let Err(error) = crate::routes::inbox::files::sweep(&state).await {
                tracing::error!(%error, "Scheduled conversation file sweep failed");
            }

            let store = require_cache_store(&state.cache).await?;

            if let Err(error) = crate::upload_lifecycle::cleanup_expired(&state).await {
                tracing::error!(%error, "Scheduled temporary upload cleanup failed");
            }

            let deleted = sweep_cache_once(store.as_ref()).await.map_err(|error| {
                tracing::error!(error = %error, "Scheduled cache cleanup failed");
                ApiError::internal_error(flow_like_types::anyhow!(
                    "Cache cleanup failed: {}",
                    error
                ))
            })?;

            tracing::info!(
                deleted,
                backend = store.backend_name(),
                "Maintenance cache cleanup completed"
            );

            Ok(Json(MaintenanceRunResponse::CacheCleanup(
                CacheCleanupResult {
                    deleted: deleted.max(0) as u64,
                },
            )))
        }
        MaintenanceRunRequest::RunSweep => Ok(Json(MaintenanceRunResponse::RunSweep(
            run_sweep(&state).await?,
        ))),
        MaintenanceRunRequest::StateCleanup => {
            if state.platform_config.standalone.enabled {
                match crate::devices::archives::sweep_expired(&state).await {
                    Ok(deleted) => {
                        tracing::info!(deleted, "Expired encrypted device history removed")
                    }
                    Err(error) => {
                        tracing::error!(%error, "Device history retention cleanup failed")
                    }
                }
                match crate::devices::archives::offload_inline(&state).await {
                    Ok(0) => {}
                    Ok(moved) => {
                        tracing::info!(moved, "Inline device history moved to content storage")
                    }
                    Err(error) => tracing::warn!(%error, "Inline device history offload failed"),
                }
            }
            // Storage-accounting tombstones are SQL rows rather than execution
            // state, but they expire on a daily horizon and no deployment
            // should need a second trigger for them, the way the channel sweep
            // rides the cache job. They are swept before the state store is
            // resolved so a store that cannot be built cannot skip them.
            let deleted_tombstones = sweep_accounting_tombstones(&state).await;
            if let Err(error) = crate::routes::inbox::summary::backfill(&state.db).await {
                tracing::warn!(%error, "Inbox summary backfill failed");
            }

            let store = crate::routes::execution::progress::get_state_store(&state).await?;

            let mut deleted_runs = store.delete_expired_runs().await.map_err(|error| {
                tracing::error!(error = %error, "Scheduled state-store run cleanup failed");
                ApiError::internal_error(flow_like_types::anyhow!(
                    "Expired execution run cleanup failed: {}",
                    error
                ))
            })?;
            // Canonical ExecutionRun rows live in SQL even when DynamoDB/Redis handles
            // live execution state, where `store.delete_expired_runs()` is a no-op.
            if store.backend_name() != "postgres" {
                let sql_store = crate::execution::state::PostgresStateStore::with_dialect(
                    std::sync::Arc::new(state.db.clone()),
                    state.db_dialect,
                )
                .with_content_store(state.content_bucket.clone());
                match sql_store.delete_expired_runs().await {
                    Ok(sql_deleted) => deleted_runs += sql_deleted,
                    Err(error) => {
                        tracing::error!(error = %error, "Canonical SQL expired run cleanup failed");
                    }
                }
            }
            let deleted_events = store.delete_expired_events().await.map_err(|error| {
                tracing::error!(error = %error, "Scheduled state-store event cleanup failed");
                ApiError::internal_error(flow_like_types::anyhow!(
                    "Expired execution event cleanup failed: {}",
                    error
                ))
            })?;

            // Bounded SQL retention pruning for append-only execution/quota/telemetry tables.
            #[cfg(feature = "lambda")]
            match crate::execution::dispatch_intent::prune_expired(&state.db, state.db_dialect)
                .await
            {
                Ok(0) => {}
                Ok(n) => tracing::info!(deleted = n, "Pruned expired CloudDispatchIntent rows"),
                Err(error) => tracing::warn!(%error, "CloudDispatchIntent retention prune failed"),
            }
            match crate::compute_attempts::prune_expired(&state.db, state.db_dialect).await {
                Ok(0) => {}
                Ok(n) => tracing::info!(deleted = n, "Pruned expired ComputeAttempt rows"),
                Err(error) => tracing::warn!(%error, "ComputeAttempt retention prune failed"),
            }
            match crate::quota::prune_finalized(&state.db, state.db_dialect).await {
                Ok(0) => {}
                Ok(n) => tracing::info!(deleted = n, "Pruned finalized QuotaOperation rows"),
                Err(error) => tracing::warn!(%error, "QuotaOperation retention prune failed"),
            }
            if !crate::telemetry::rollup::rollup_disabled() {
                let rollup_cfg = crate::telemetry::rollup::TelemetryRollupConfig::from_env();
                match crate::telemetry::rollup::rollup_once_with(
                    &state.db,
                    state.db_dialect,
                    &rollup_cfg,
                )
                .await
                {
                    Ok(res) if res.is_empty() => {}
                    Ok(res) => tracing::info!(days = res.days, "Telemetry rollup pass completed"),
                    Err(error) => tracing::warn!(%error, "Scheduled telemetry rollup failed"),
                }
            }
            let sweeper_disabled = std::env::var("FLOW_LIKE_TELEMETRY_SWEEPER_DISABLED")
                .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
                .unwrap_or(false);
            if !sweeper_disabled {
                let sweep_cfg = crate::telemetry::sweeper::TelemetrySweeperConfig::from_env();
                match crate::telemetry::sweeper::sweep_once(&state.db, state.db_dialect, &sweep_cfg)
                    .await
                {
                    Ok(res) if res.is_empty() => {}
                    Ok(res) => tracing::info!(
                        deleted = res.total(),
                        "Scheduled telemetry retention sweep completed"
                    ),
                    Err(error) => tracing::warn!(%error, "Scheduled telemetry sweep failed"),
                }
            }

            // Staged event payloads are written to the content store before the
            // row that references them, so a write that fails — or a
            // multi-chunk insert that only partly applies — leaves an object no
            // row will ever name. Age is the only property such an object still
            // carries, and this is the only pass that looks at it. It rides the
            // state-cleanup schedule rather than a second trigger, the way the
            // channel sweep rides the cache job, and a failure here must not
            // discard the row cleanup that already succeeded.
            let min_age_secs = crate::execution::state::staged_payload_min_age_secs();
            match store.sweep_staged_payloads(min_age_secs).await {
                Ok(sweep) => tracing::info!(
                    scanned = sweep.scanned,
                    deleted = sweep.deleted,
                    stopped_early = sweep.stopped_early,
                    min_age_secs,
                    backend = store.backend_name(),
                    "Maintenance staged-payload sweep completed"
                ),
                Err(error) => {
                    tracing::error!(error = %error, "Scheduled staged-payload sweep failed")
                }
            }

            tracing::info!(
                deleted_runs,
                deleted_events,
                deleted_tombstones,
                backend = store.backend_name(),
                "Maintenance execution-state cleanup completed"
            );

            Ok(Json(MaintenanceRunResponse::StateCleanup(
                StateCleanupMaintenanceResult {
                    deleted_runs,
                    deleted_events,
                    deleted_tombstones,
                },
            )))
        }
        MaintenanceRunRequest::RegressionSuites => {
            let outcome = crate::execution::regression::maintenance_tick(&state)
                .await
                .map_err(|error| {
                    tracing::error!(error = %error, "Scheduled regression-suite maintenance failed");
                    error
                })?;

            tracing::info!(
                dispatched = outcome.dispatched,
                swept = outcome.swept,
                executed = outcome.executed,
                "Maintenance regression-suite pass completed"
            );

            Ok(Json(MaintenanceRunResponse::RegressionSuites(
                RegressionSuitesMaintenanceResult {
                    dispatched: outcome.dispatched,
                    swept: outcome.swept,
                    executed: outcome.executed,
                },
            )))
        }
        MaintenanceRunRequest::DeletionQueue => {
            let budget = crate::deletion::PassBudget::from_env();
            let report = crate::deletion::run_queue(&state, budget)
                .await
                .map_err(|error| {
                    tracing::error!(error = %error, "Scheduled deletion queue pass failed");
                    error
                })?;

            tracing::info!(
                claimed = report.claimed,
                completed = report.completed,
                suspended = report.suspended,
                failed = report.failed,
                max_chunks = budget.max_chunks,
                "Maintenance deletion queue pass completed"
            );

            Ok(Json(MaintenanceRunResponse::DeletionQueue(
                DeletionQueueMaintenanceResult {
                    claimed: report.claimed,
                    completed: report.completed,
                    suspended: report.suspended,
                    failed: report.failed,
                },
            )))
        }
        MaintenanceRunRequest::TableMaintenance => {
            let result = traced!(
                "maintenance.table_maintenance",
                crate::table_maintenance::run_pass(&state)
            )
            .await
            .map_err(|error| {
                tracing::error!(error = %error, "Scheduled table maintenance pass failed");
                error
            })?;

            tracing::info!(
                evaluated = result.evaluated,
                compacted = result.compacted,
                reindexed = result.reindexed,
                failed = result.failed,
                deferred = result.deferred,
                "Maintenance table pass completed"
            );

            Ok(Json(MaintenanceRunResponse::TableMaintenance(result)))
        }
        MaintenanceRunRequest::CapacityRepair => {
            let repair = traced!(
                "maintenance.capacity_repair",
                crate::capacity::repair_storage_totals(&state, CAPACITY_REPAIR_BUDGET)
            )
            .await
            .map_err(|error| {
                tracing::error!(error = %error, "Payer storage repair failed");
                error
            })?;

            tracing::info!(
                checked = repair.checked,
                repaired = repair.repaired,
                complete = repair.complete,
                "Maintenance payer storage repair completed"
            );

            Ok(Json(MaintenanceRunResponse::CapacityRepair(
                CapacityRepairResult {
                    checked: repair.checked,
                    repaired: repair.repaired,
                    complete: repair.complete,
                },
            )))
        }
    }
}

/// Inside the 300 s Job deadline with room to answer.
const CAPACITY_REPAIR_BUDGET: std::time::Duration = std::time::Duration::from_secs(240);

async fn run_sweep(state: &AppState) -> Result<RunSweepMaintenanceResult, ApiError> {
    recover_capacity_and_payloads(state).await;
    traced!(
        "maintenance.quota_recovery",
        crate::quota::recover_stale(state)
    )
    .await?;
    traced!(
        "maintenance.dispatch_recovery",
        state.dispatcher.recover_dispatches(state)
    )
    .await?;
    traced!(
        "maintenance.hosted_usage_receipts",
        crate::routes::chat::hosted_worker::recover_usage_receipts(state)
    )
    .await?;
    traced!(
        "maintenance.hosted_provider_usage",
        crate::usage_accounting::reconcile_hosted_invocations(state, 15)
    )
    .await?;
    traced!(
        "maintenance.hosted_queued",
        crate::routes::chat::hosted_worker::recover_queued(state)
    )
    .await?;
    if let Err(error) = traced!("maintenance.bot_turns", crate::bot_host::recover(state)).await {
        tracing::warn!(error = %error, "Bot turn recovery incomplete");
    }
    traced!(
        "maintenance.rolling_usage",
        crate::rolling_usage::maintain(state)
    )
    .await?;
    let config = RunSweeperConfig::from_env();
    let swept = traced!(
        "maintenance.run_sweeper",
        sweep_runs_once(
            &crate::audit::ExecutionAuditContext::from(state),
            config.grace,
            config.batch_size,
        )
    )
    .await
    .map_err(|error| {
        tracing::error!(error = %error, "Scheduled run sweep failed");
        ApiError::internal_error(flow_like_types::anyhow!("Run sweep failed: {}", error))
    })?;

    tracing::info!(
        swept,
        grace_secs = config.grace.as_secs(),
        batch_size = config.batch_size,
        batch_full = swept >= config.batch_size,
        "Maintenance run sweep completed"
    );

    if let Err(error) = traced!(
        "maintenance.device_certificates",
        crate::devices::certificates::sweep(state)
    )
    .await
    {
        tracing::warn!(error = %error, "Device certificate reminder pass incomplete");
    }
    match traced!(
        "maintenance.device_schedule_notices",
        crate::instances::schedule_notices::notify_unconfirmed(state)
    )
    .await
    {
        Ok(0) => {}
        Ok(told) => tracing::info!(told, "People told about devices that stopped confirming"),
        Err(error) => {
            tracing::warn!(error = %error, "Silent device notice pass incomplete")
        }
    }
    match traced!(
        "maintenance.dormant_schedules",
        crate::app_activity::sweep(state)
    )
    .await
    {
        Ok(pass) if pass == crate::app_activity::DormancyPass::default() => {}
        Ok(pass) => tracing::info!(?pass, "Dormant schedule pass completed"),
        Err(error) => tracing::warn!(error = %error, "Dormant schedule pass incomplete"),
    }
    match traced!(
        "maintenance.schedule_retarget",
        crate::routes::sink::retarget::sweep(state)
    )
    .await
    {
        Ok(pass) if pass == crate::routes::sink::retarget::RetargetPass::default() => {}
        Ok(pass) => tracing::info!(?pass, "Schedule retarget pass completed"),
        Err(error) => tracing::warn!(error = %error, "Schedule retarget pass incomplete"),
    }
    traced!(
        "maintenance.execution_usage_rollup",
        crate::execution_usage_rollup::run_pass(state)
    )
    .await;
    // Last: it walks every project with a lapsed pin, and nothing
    // above may wait for that.
    if let Err(error) = traced!(
        "maintenance.package_licences",
        crate::package_license::sweep(state)
    )
    .await
    {
        tracing::warn!(error = %error, "Package licence sweep failed");
    }

    Ok(RunSweepMaintenanceResult {
        swept,
        grace_secs: config.grace.as_secs(),
        batch_size: config.batch_size,
    })
}

/// Each bounded pass continues after an unrelated storage recovery failure.
async fn recover_capacity_and_payloads(state: &AppState) {
    if let Err(error) = traced!(
        "maintenance.quota_payloads",
        crate::quota_payloads::cleanup(state, None)
    )
    .await
    {
        tracing::error!(%error, "Private quota payload retention failed; billing records retained");
    }
    if let Err(error) = traced!(
        "maintenance.capacity_baselines",
        crate::capacity::prepare_pending(state)
    )
    .await
    {
        tracing::error!(%error, "Capacity baseline preparation failed; partial allowances remain unavailable");
    }
    if let Err(error) = traced!(
        "maintenance.upload_grants",
        crate::capacity::sweep_upload_grants(state)
    )
    .await
    {
        tracing::error!(%error, "Storage upload reservation reconciliation failed; reservations retained");
    }
}

/// Prune storage-accounting tombstones past their retention window. A failure
/// is logged rather than returned: it must not discard the execution-state
/// cleanup the same job still has to do.
async fn sweep_accounting_tombstones(state: &AppState) -> u64 {
    recover_capacity_and_payloads(state).await;
    let Some(retention_days) = crate::storage_accounting::tombstone_retention_days() else {
        return 0;
    };

    match crate::storage_accounting::sweep_tombstones(&state.db, state.db_dialect, retention_days)
        .await
    {
        Ok(deleted) => {
            tracing::info!(
                deleted,
                retention_days,
                "Maintenance storage-accounting tombstone sweep completed"
            );
            deleted
        }
        Err(error) => {
            tracing::error!(error = %error, "Scheduled storage-accounting tombstone sweep failed");
            0
        }
    }
}

pub(crate) fn authorize(headers: &HeaderMap, expected_token: Option<&str>) -> Result<(), ApiError> {
    let expected_token = expected_token.ok_or_else(|| {
        ApiError::service_unavailable("MAINTENANCE_TOKEN is not configured on the API")
    })?;
    let provided_token = bearer_token(headers)
        .ok_or_else(|| ApiError::unauthorized("Invalid maintenance credentials"))?;

    if !constant_time_eq(provided_token.as_bytes(), expected_token.as_bytes()) {
        return Err(ApiError::unauthorized("Invalid maintenance credentials"));
    }

    Ok(())
}

fn bearer_token(headers: &HeaderMap) -> Option<&str> {
    let authorization = crate::middleware::jwt::viewer_authorization(headers)?;
    let (scheme, token) = authorization.split_once(' ')?;
    let token = token.trim();

    if !scheme.eq_ignore_ascii_case("bearer") || token.is_empty() {
        return None;
    }

    Some(token)
}

/// Constant-time byte comparison. Unequal lengths cannot represent the same
/// credential and are rejected before comparing contents.
fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }

    let mut difference = 0u8;
    for (left, right) in a.iter().zip(b.iter()) {
        difference |= left ^ right;
    }
    difference == 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{http::header, response::IntoResponse};

    const TOKEN: &str = "0123456789abcdef0123456789abcdef";

    fn headers(authorization: Option<&str>) -> HeaderMap {
        let mut headers = HeaderMap::new();
        if let Some(value) = authorization {
            headers.insert(header::AUTHORIZATION, value.parse().unwrap());
        }
        headers
    }

    #[test]
    fn bearer_auth_accepts_the_configured_token() {
        let headers = headers(Some(&format!("Bearer {TOKEN}")));
        assert!(authorize(&headers, Some(TOKEN)).is_ok());
    }

    #[test]
    fn bearer_scheme_is_case_insensitive() {
        let headers = headers(Some(&format!("bEaReR {TOKEN}")));
        assert!(authorize(&headers, Some(TOKEN)).is_ok());
    }

    #[test]
    fn missing_and_wrong_tokens_are_unauthorized() {
        let missing = authorize(&HeaderMap::new(), Some(TOKEN))
            .unwrap_err()
            .into_response();
        let wrong = authorize(
            &headers(Some("Bearer fedcba9876543210fedcba9876543210")),
            Some(TOKEN),
        )
        .unwrap_err()
        .into_response();

        assert_eq!(missing.status(), axum::http::StatusCode::UNAUTHORIZED);
        assert_eq!(wrong.status(), axum::http::StatusCode::UNAUTHORIZED);
    }

    #[test]
    fn missing_server_token_fails_closed() {
        let response = authorize(&headers(Some(&format!("Bearer {TOKEN}"))), None)
            .unwrap_err()
            .into_response();

        assert_eq!(
            response.status(),
            axum::http::StatusCode::SERVICE_UNAVAILABLE
        );
    }

    #[test]
    fn constant_time_comparison_handles_equal_content_and_length_mismatches() {
        assert!(constant_time_eq(TOKEN.as_bytes(), TOKEN.as_bytes()));
        assert!(!constant_time_eq(TOKEN.as_bytes(), b"0123456789abcdef"));
        assert!(!constant_time_eq(
            TOKEN.as_bytes(),
            b"fedcba9876543210fedcba9876543210"
        ));
    }
}
