//! One authenticated workflow per native asynchronous Lambda invocation.

use crate::guard::{VerifiedIdentity, invocation_budget, validate_dispatch};
use flow_like_executor::{
    ExecutionRequest, ExecutorConfig,
    jwt::verify_jwt_async,
    quota::{CURRENT_COMPUTE, ComputeContext},
    resolve_payload,
};
use flow_like_types::tokio;
use flow_like_types::tokio_util::sync::CancellationToken;
use flow_like_types_contracts::dispatch::{
    DISPATCH_BATCH_VERSION, DispatchBatch, DispatchEnvelope, DispatchPayloadRef,
};
use lambda_runtime::{Context, Error};
use std::time::{Duration, SystemTime};

const DEFAULT_EXECUTION_TIMEOUT: Duration = Duration::from_secs(1740);

pub async fn execute(envelope: DispatchEnvelope, context: &Context) -> Result<(), Error> {
    // Tenant routing is supplied by AWS, never inferred from unverified input.
    let tenant_id = context
        .tenant_id
        .as_deref()
        .filter(|tenant| !tenant.is_empty())
        .ok_or_else(|| std::io::Error::other("Lambda invocation is missing its tenant identity"))?;
    let config = ExecutorConfig::from_env().with_required_terminal_status_ack();
    let configured_timeout = if std::env::var_os("EXECUTION_TIMEOUT_SECONDS").is_some()
        || std::env::var_os("EXECUTOR_TIMEOUT_SECS").is_some()
    {
        config.execution_timeout()
    } else {
        DEFAULT_EXECUTION_TIMEOUT
    };
    let (execution_budget, cleanup_budget) =
        invocation_budget(context.deadline(), SystemTime::now(), configured_timeout)
            .map_err(std::io::Error::other)?;
    // A single call can never usefully run longer than the invocation; keep its fuel in step.
    flow_like_executor::wasm_loader::set_deployment_timeout_ceiling(execution_budget);
    let started = tokio::time::Instant::now();
    let execution_deadline = started + execution_budget;
    let cleanup_deadline = started + cleanup_budget;
    let cancellation = CancellationToken::new();
    let config = config.with_execution_deadline(execution_deadline, cancellation.clone());
    let compute = ComputeContext::new(
        context.env_config.function_name.clone(),
        context.request_id.clone(),
        context.env_config.memory,
    );
    let mut operation = std::pin::pin!(
        CURRENT_COMPUTE.scope(compute, execute_envelope(envelope, tenant_id, config),)
    );

    tokio::select! {
        biased;
        result = &mut operation => result,
        _ = tokio::time::sleep_until(execution_deadline) => {
            cancellation.cancel();
            match tokio::time::timeout_at(cleanup_deadline, &mut operation).await {
                Ok(result) => result,
                Err(_) => {
                    // A native task that will not stop must never survive into
                    // the next invocation in this tenant's warm environment.
                    tracing::error!("Execution cleanup exceeded the Lambda deadline grace; retiring runtime");
                    std::process::exit(1);
                }
            }
        }
    }
}

async fn execute_envelope(
    envelope: DispatchEnvelope,
    tenant_id: &str,
    config: ExecutorConfig,
) -> Result<(), Error> {
    match envelope {
        DispatchEnvelope::Single(payload) => run_job(payload, tenant_id, config)
            .await
            .map_err(|failure| failure.error),
        DispatchEnvelope::Batch(batch) => execute_batch(batch, tenant_id, config).await,
    }
}

/// Why one run of an invocation did not finish. A rejected run can never succeed by being
/// delivered again; any other failure may.
struct RunFailure {
    rejected: bool,
    error: Error,
}

impl RunFailure {
    fn rejected(reason: impl std::fmt::Display) -> Self {
        Self {
            rejected: true,
            error: std::io::Error::other(reason.to_string()).into(),
        }
    }

    fn retryable(error: impl Into<Error>) -> Self {
        Self {
            rejected: false,
            error: error.into(),
        }
    }
}

/// Runs every run of the batch concurrently, each under its own verified identity and callback
/// token. A run that fails or is rejected never stops the others. A redelivered batch re-claims
/// each run through the terminal acknowledgement, so runs that already finished do not run
/// again; the batch is redelivered only when a run failed in a way a retry can fix.
async fn execute_batch(
    batch: DispatchBatch,
    tenant_id: &str,
    config: ExecutorConfig,
) -> Result<(), Error> {
    if batch.batch_version != DISPATCH_BATCH_VERSION {
        return Err(std::io::Error::other(format!(
            "unsupported dispatch batch version {}",
            batch.batch_version
        ))
        .into());
    }
    let outcomes = futures::future::join_all(
        batch
            .runs
            .into_iter()
            .map(|payload| run_job(payload, tenant_id, config.clone())),
    )
    .await;
    let mut retry = None;
    for outcome in outcomes {
        if let Err(failure) = outcome {
            if failure.rejected {
                tracing::error!(error = %failure.error, "A run of the batch was rejected and did not start");
            } else {
                tracing::error!(error = %failure.error, "A run of the batch failed");
                retry.get_or_insert(failure.error);
            }
        }
    }
    retry.map_or(Ok(()), Err)
}

async fn run_job(
    payload_ref: DispatchPayloadRef,
    tenant_id: &str,
    config: ExecutorConfig,
) -> Result<(), RunFailure> {
    let payload = resolve_payload(payload_ref)
        .await
        .map_err(RunFailure::retryable)?;
    let claims = verify_jwt_async(&payload.executor_jwt)
        .await
        .map_err(RunFailure::rejected)?;
    validate_dispatch(
        &payload,
        VerifiedIdentity {
            subject: &claims.sub,
            run_id: &claims.run_id,
            app_id: &claims.app_id,
            board_id: &claims.board_id,
            callback_url: &claims.callback_url,
            dispatch_hash: claims.dispatch_hash.as_deref(),
        },
        Some(tenant_id),
    )
    .map_err(RunFailure::rejected)?;

    let request = ExecutionRequest::try_from(payload).map_err(RunFailure::rejected)?;
    let result = flow_like_executor::execute(request, config)
        .await
        .map_err(RunFailure::retryable)?;
    tracing::info!(
        run_id = %result.run_id,
        status = ?result.status,
        duration_ms = result.duration_ms,
        "Asynchronous workflow reached acknowledged terminal state"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn batch(version: u32) -> DispatchBatch {
        DispatchBatch {
            batch_version: version,
            runs: Vec::new(),
        }
    }

    #[flow_like_types::tokio::test]
    async fn unknown_batch_versions_are_refused() {
        let config = ExecutorConfig::default();
        assert!(
            execute_batch(batch(DISPATCH_BATCH_VERSION + 1), "tenant", config.clone())
                .await
                .is_err()
        );
        assert!(
            execute_batch(batch(DISPATCH_BATCH_VERSION), "tenant", config)
                .await
                .is_ok()
        );
    }
}
