//! Scheduled runs of one tenant sharing an executor invocation. Every run still goes through
//! the same admission, staging and intent as a single dispatch; only the final invoke is shared.

use super::{DispatchError, DispatchRequest, DispatchResponse, Dispatcher, ExecutionBackend};

pub struct BatchDispatch {
    pub run_id: String,
    pub result: Result<DispatchResponse, DispatchError>,
}

impl BatchDispatch {
    fn of(run_id: &str, result: Result<DispatchResponse, DispatchError>) -> Self {
        Self {
            run_id: run_id.to_string(),
            result,
        }
    }
}

impl Dispatcher {
    /// Validation, package resolution and admission of one asynchronous run.
    pub(super) async fn admit(
        &self,
        backend: &ExecutionBackend,
        request: &mut DispatchRequest,
    ) -> Result<(), DispatchError> {
        super::validate_runtime_variable_transport(backend, request)?;
        if *backend == ExecutionBackend::LambdaInvoke
            && self.config.lambda_async_function_name.is_some()
            && let Some(platform) = self.config.lambda_async_platform.as_ref()
        {
            let resolver = self.async_wasm_package_resolver.get().ok_or_else(|| {
                DispatchError::Configuration(
                    "native asynchronous Lambda requires its WASM platform resolver".into(),
                )
            })?;
            request.wasm_packages = resolver(request.app_id.clone(), platform.clone()).await;
        }
        let mode = if *backend == ExecutionBackend::Http {
            "realtime"
        } else {
            "async"
        };
        self.prepare(request, backend, mode, None)
            .await
            .map_err(|failure| failure.error)
    }

    /// Dispatches `requests` to the asynchronous backend, sharing one executor invocation among
    /// runs of the same tenant and instance size where the backend supports it. Every other
    /// backend dispatches them one by one. Results come back in no particular order.
    pub async fn dispatch_async_batch(&self, requests: Vec<DispatchRequest>) -> Vec<BatchDispatch> {
        #[cfg(feature = "lambda")]
        {
            if requests.len() > 1
                && self.config.async_backend == ExecutionBackend::LambdaInvoke
                && self.config.lambda_async_function_name.is_some()
                && let Some(state) = self.quota_state.get().and_then(std::sync::Weak::upgrade)
            {
                return self.dispatch_lambda_batch(&state, requests).await;
            }
        }
        let mut results = Vec::with_capacity(requests.len());
        for request in requests {
            let run_id = request.run_id.clone();
            results.push(BatchDispatch::of(
                &run_id,
                self.dispatch_async(request).await,
            ));
        }
        results
    }
}

#[cfg(feature = "lambda")]
mod lambda {
    use super::*;
    use crate::execution::dispatch_intent::{self, DispatchIntent};
    use crate::execution::fire_batch::{Staged, plan_batches};
    use crate::state::AppState;
    use flow_like_types::dispatch::{DISPATCH_BATCH_VERSION, LAMBDA_ASYNC_INLINE_PAYLOAD_BYTES};
    use futures::StreamExt;

    const STAGING_CONCURRENCY: usize = 8;
    const INVOKE_CONCURRENCY: usize = 4;
    const ENVELOPE_BUDGET_BYTES: usize = 3 * LAMBDA_ASYNC_INLINE_PAYLOAD_BYTES;

    struct PendingRun {
        run_id: String,
        intent: DispatchIntent,
        payload: Vec<u8>,
    }

    enum Stage {
        Delivered(DispatchResponse),
        Pending(Box<Staged<PendingRun>>),
    }

    impl Dispatcher {
        pub(super) async fn dispatch_lambda_batch(
            &self,
            state: &AppState,
            requests: Vec<DispatchRequest>,
        ) -> Vec<BatchDispatch> {
            let staged: Vec<(String, Result<Stage, DispatchError>)> =
                futures::stream::iter(requests)
                    .map(|request| async move {
                        let run_id = request.run_id.clone();
                        let stage = self.stage_lambda_run(state, request).await;
                        if let Err(error) = &stage {
                            self.release_undelivered(&run_id, error).await;
                        }
                        (run_id, stage)
                    })
                    .buffer_unordered(STAGING_CONCURRENCY)
                    .collect()
                    .await;

            let mut results = Vec::with_capacity(staged.len());
            let mut pending = Vec::new();
            for (run_id, stage) in staged {
                match stage {
                    Ok(Stage::Delivered(response)) => {
                        results.push(BatchDispatch::of(&run_id, Ok(response)))
                    }
                    Ok(Stage::Pending(run)) => pending.push(*run),
                    Err(error) => results.push(BatchDispatch::of(&run_id, Err(error))),
                }
            }

            let delivered: Vec<Vec<BatchDispatch>> = futures::stream::iter(plan_batches(pending))
                .map(|batch| self.deliver_batch(state, batch))
                .buffered(INVOKE_CONCURRENCY)
                .collect()
                .await;
            results.extend(delivered.into_iter().flatten());
            results
        }

        async fn stage_lambda_run(
            &self,
            state: &AppState,
            mut request: DispatchRequest,
        ) -> Result<Stage, DispatchError> {
            self.admit(&ExecutionBackend::LambdaInvoke, &mut request)
                .await?;
            let job_id = super::super::create_id();
            let plan = self.lambda_delivery_plan(&job_id, &request).await?;
            let tenant = plan.tenant_id.clone().ok_or_else(|| {
                DispatchError::Configuration(
                    "batched execution requires LAMBDA_TENANT_ISOLATION=sub".into(),
                )
            })?;
            let (intent, claimed_fresh) = match dispatch_intent::stage_and_claim(
                state,
                &request.run_id,
                &job_id,
                &plan.function_name,
                plan.tenant_id.as_deref(),
                &plan.payload,
            )
            .await
            {
                Ok(staged) => staged,
                Err(error) => {
                    crate::quota::release_failed_dispatch(
                        state,
                        &request.run_id,
                        "Cannot persist cloud dispatch",
                    )
                    .await
                    .map_err(DispatchError::Quota)?;
                    return Err(DispatchError::Quota(error));
                }
            };
            if !claimed_fresh {
                let response = match self.deliver_intent(state, &intent, None, false).await {
                    Ok(()) => accepted_response(&intent),
                    Err(error) => left_to_recovery(&intent, &request.run_id, &error),
                };
                return Ok(Stage::Delivered(response));
            }
            let table = crate::execution::tier_state::table(state);
            let memory_mb = plan.tier.as_deref().and_then(|tier| table.memory_mb(tier));
            let peak_mb =
                crate::execution::tier_state::learned_peak_mb(state, request.event_json.as_deref())
                    .await;
            Ok(Stage::Pending(Box::new(Staged {
                tenant,
                target: plan.function_name,
                memory_mb,
                peak_mb,
                item: PendingRun {
                    run_id: request.run_id,
                    intent,
                    payload: plan.payload,
                },
            })))
        }

        async fn deliver_batch(
            &self,
            state: &AppState,
            batch: Vec<PendingRun>,
        ) -> Vec<BatchDispatch> {
            let mut results = Vec::with_capacity(batch.len());
            let mut chunk: Vec<PendingRun> = Vec::new();
            let mut chunk_bytes = 0;
            for run in batch {
                if !chunk.is_empty() && chunk_bytes + run.payload.len() > ENVELOPE_BUDGET_BYTES {
                    results.extend(self.invoke_chunk(state, std::mem::take(&mut chunk)).await);
                    chunk_bytes = 0;
                }
                chunk_bytes += run.payload.len();
                chunk.push(run);
            }
            if !chunk.is_empty() {
                results.extend(self.invoke_chunk(state, chunk).await);
            }
            results
        }

        async fn invoke_chunk(
            &self,
            state: &AppState,
            chunk: Vec<PendingRun>,
        ) -> Vec<BatchDispatch> {
            if let [single] = chunk.as_slice() {
                let response = match self
                    .deliver_intent(state, &single.intent, Some(single.payload.as_slice()), true)
                    .await
                {
                    Ok(()) => accepted_response(&single.intent),
                    Err(error) => left_to_recovery(&single.intent, &single.run_id, &error),
                };
                return vec![BatchDispatch::of(&single.run_id, Ok(response))];
            }
            let outcome = self.invoke_envelope(state, &chunk).await;
            chunk
                .iter()
                .map(|run| {
                    let response = match &outcome {
                        Ok(()) => accepted_response(&run.intent),
                        Err(message) => left_to_recovery(&run.intent, &run.run_id, message),
                    };
                    BatchDispatch::of(&run.run_id, Ok(response))
                })
                .collect()
        }

        async fn invoke_envelope(
            &self,
            state: &AppState,
            chunk: &[PendingRun],
        ) -> Result<(), String> {
            let first = &chunk[0].intent;
            let mut runs = Vec::with_capacity(chunk.len());
            for run in chunk {
                runs.push(
                    serde_json::from_slice::<serde_json::Value>(&run.payload)
                        .map_err(|error| format!("staged dispatch is not JSON: {error}"))?,
                );
            }
            let body = serde_json::to_vec(&serde_json::json!({
                "batch_version": DISPATCH_BATCH_VERSION,
                "runs": runs,
            }))
            .map_err(|error| error.to_string())?;
            let client = self
                .lambda_client
                .as_ref()
                .ok_or("Lambda client not initialized")?;
            let mut invoke = client
                .invoke()
                .function_name(&first.function_name)
                .invocation_type(aws_sdk_lambda::types::InvocationType::Event)
                .payload(aws_sdk_lambda::primitives::Blob::new(body));
            if let Some(tenant) = &first.tenant_id {
                invoke = invoke.tenant_id(tenant);
            }
            let response = invoke.send().await.map_err(|error| {
                super::super::lambda_dispatch_error(error, first.tenant_id.is_some()).to_string()
            })?;
            if response.status_code() != 202 {
                return Err(format!(
                    "Unexpected asynchronous invocation status {}",
                    response.status_code()
                ));
            }
            for run in chunk {
                dispatch_intent::accepted(state, &run.intent.id)
                    .await
                    .map_err(|error| error.to_string())?;
            }
            Ok(())
        }
    }

    /// A staged run whose invoke failed: the dispatch recovery delivers its intent, so the fire
    /// counts as dispatched and is not fired again (that would run it twice).
    fn left_to_recovery(
        intent: &DispatchIntent,
        run_id: &str,
        error: &dyn std::fmt::Display,
    ) -> DispatchResponse {
        tracing::warn!(%run_id, %error, "Batched invoke failed; dispatch recovery delivers the staged run");
        DispatchResponse {
            job_id: intent.job_id.clone(),
            status: "staged".into(),
            backend: "lambda_invoke".into(),
        }
    }

    fn accepted_response(intent: &DispatchIntent) -> DispatchResponse {
        DispatchResponse {
            job_id: intent.job_id.clone(),
            status: "invoked".into(),
            backend: "lambda_invoke".into(),
        }
    }
}
