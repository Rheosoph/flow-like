//! Instance sizes on every dispatch backend: the launch target of a run's tier, and the retry of a
//! run that ran out of memory on the next tier.

use flow_like_storage::{Path, object_store::ObjectStoreExt};

use super::{DispatchRequest, Dispatcher, create_id, request_from_payload};
#[cfg(feature = "redis")]
use crate::execution::tier::tiered_name;
use crate::execution::tier::{ResolvedTarget, fixed_instance};

const HOST_ENV: &str = "EXECUTION_HOST_KIND";
const DEFAULT_TIER_ENV: &str = "EXECUTION_DEFAULT_TIER";
const DEFAULT_MEMORY_ENV: &str = "EXECUTION_DEFAULT_MEMORY_MB";
const MAX_STASHED_BYTES: u64 = 8 * 1024 * 1024;

/// Where an HTTP-dispatched executor runs: `EXECUTION_HOST_KIND`, else what the API's own
/// environment shows (the executor reports its real host in the run summary).
pub(super) fn http_host_kind() -> Option<String> {
    std::env::var(HOST_ENV)
        .ok()
        .map(|kind| kind.trim().to_string())
        .filter(|kind| !kind.is_empty())
        .or_else(|| {
            if std::env::var_os("KUBERNETES_SERVICE_HOST").is_some() {
                Some("kubernetes".into())
            } else if std::path::Path::new("/.dockerenv").exists() {
                Some("docker".into())
            } else {
                None
            }
        })
}

fn stash_path(run_id: &str) -> Path {
    Path::from(format!(
        "tmp/execution/retry-{}.json",
        blake3::hash(run_id.as_bytes()).to_hex()
    ))
}

impl Dispatcher {
    /// The launch target for the run's selected tier, else `default`, and the tier it serves.
    /// Records the instance the run starts on. Without a tier map every run keeps `default` and
    /// is recorded with the fixed executor's size when the deployment states one.
    pub(super) async fn tier_target(
        &self,
        request: &DispatchRequest,
        default: &str,
        host: Option<&str>,
    ) -> ResolvedTarget {
        let unchanged = || ResolvedTarget {
            target: default.to_string(),
            tier: None,
        };
        let Some(state) = self.quota_state.get().and_then(std::sync::Weak::upgrade) else {
            return unchanged();
        };
        let table = crate::execution::tier_state::table(&state);
        if self.tier_targets.is_empty() {
            let env_tier = std::env::var(DEFAULT_TIER_ENV).ok();
            let env_memory = std::env::var(DEFAULT_MEMORY_ENV)
                .ok()
                .and_then(|value| value.trim().parse::<u32>().ok());
            let (tier, memory) = fixed_instance(&table, env_tier.as_deref(), env_memory);
            if tier.is_some() || memory.is_some() {
                crate::execution::tier_state::stamp_run(
                    &state,
                    &request.run_id,
                    tier.as_deref(),
                    memory,
                    host,
                )
                .await;
            }
            return unchanged();
        }
        let override_tier = self.tier_overrides.remove(&request.run_id);
        let selection = match crate::execution::tier_state::select_for_dispatch(
            &state,
            &request.app_id,
            &request.board_id,
            request.board_version,
            &request.user_id,
            request.event_json.as_deref(),
            override_tier.as_deref(),
        )
        .await
        {
            Ok(selection) => selection,
            Err(error) => {
                tracing::warn!(run_id = %request.run_id, %error, "Tier selection failed; using the default executor");
                return unchanged();
            }
        };
        let resolved = self.tier_targets.resolve(&table, &selection, default);
        let memory = resolved
            .tier
            .as_deref()
            .and_then(|tier| table.memory_mb(tier));
        tracing::info!(
            run_id = %request.run_id,
            tier = resolved.tier.as_deref().unwrap_or("default"),
            wanted = %selection.tier,
            source = ?selection.source,
            capped = selection.capped,
            "Selected the executor instance size"
        );
        crate::execution::tier_state::stamp_run(
            &state,
            &request.run_id,
            resolved.tier.as_deref(),
            memory,
            host,
        )
        .await;
        resolved
    }

    /// The queue or topic serving the run's tier: `default` with its tier appended, or `default`
    /// itself when no tier map is configured or the run uses the default instance.
    #[cfg(feature = "redis")]
    pub(super) async fn tier_queue(
        &self,
        request: &DispatchRequest,
        default: &str,
        host: Option<&str>,
    ) -> String {
        let resolved = self.tier_target(request, default, host).await;
        if self.tier_targets.is_empty() {
            return default.to_string();
        }
        tiered_name(default, resolved.tier.as_deref())
    }

    /// Keeps the executor payload of a run that can learn from its memory use, so a run that
    /// outgrows its instance can be dispatched again on the next one. Only deployments with a
    /// tier map keep it; it lives under the meta bucket's `tmp/execution/` prefix.
    pub(super) async fn stash_for_retry(
        &self,
        request: &DispatchRequest,
        body: &serde_json::Value,
    ) {
        if self.tier_targets.is_empty() || request.event_json.is_none() {
            return;
        }
        let Some(state) = self.quota_state.get().and_then(std::sync::Weak::upgrade) else {
            return;
        };
        let bytes = match serde_json::to_vec(body) {
            Ok(bytes) => bytes,
            Err(error) => {
                tracing::warn!(run_id = %request.run_id, %error, "Cannot keep the dispatch for a retry");
                return;
            }
        };
        if let Err(error) = state
            .meta_bucket
            .as_generic()
            .put(&stash_path(&request.run_id), bytes.into())
            .await
        {
            tracing::warn!(run_id = %request.run_id, %error, "Cannot keep the dispatch for a retry");
        }
    }

    async fn retry_payload(
        &self,
        state: &crate::state::AppState,
        run_id: &str,
    ) -> Result<Vec<u8>, crate::error::ApiError> {
        #[cfg(feature = "lambda")]
        if let Some(intent) = crate::execution::dispatch_intent::find(state, run_id).await? {
            return crate::execution::dispatch_intent::payload(state, &intent).await;
        }
        let response = state
            .meta_bucket
            .as_generic()
            .get(&stash_path(run_id))
            .await
            .map_err(|_| {
                crate::error::ApiError::internal("the run has no staged dispatch to retry")
            })?;
        if response.meta.size > MAX_STASHED_BYTES {
            return Err(crate::error::ApiError::internal(
                "the run's staged dispatch exceeds its limit",
            ));
        }
        Ok(response.bytes().await?.to_vec())
    }

    /// Dispatches a fresh copy of a run that ran out of memory on `tier`, linked to the original.
    /// Returns the new run's id.
    pub async fn retry_on_tier(
        &self,
        state: &crate::state::AppState,
        original: &crate::entity::execution_run::Model,
        tier: &str,
    ) -> Result<String, crate::error::ApiError> {
        use sea_orm::ActiveModelTrait;
        if self.tier_targets.is_empty() {
            return Err(crate::error::ApiError::internal(
                "no instance sizes are configured for this backend, so the run cannot be retried on a larger one",
            ));
        }
        let bytes = self.retry_payload(state, &original.id).await?;
        let payload: flow_like_types::dispatch::DispatchPayload = serde_json::from_slice(&bytes)
            .map_err(|_| {
                crate::error::ApiError::internal(
                    "the run's dispatch is staged remotely and cannot be retried",
                )
            })?;
        let new_id = create_id();
        let jwt =
            crate::execution::jwt::rebind_run(&payload.executor_jwt, &new_id).map_err(|error| {
                crate::error::ApiError::internal(format!("cannot re-sign the retry: {error}"))
            })?;
        let request = request_from_payload(payload, new_id.clone(), jwt);
        crate::execution::tier_state::retry_row(original, &new_id)
            .insert(&state.db)
            .await?;
        self.tier_overrides.insert(new_id.clone(), tier.to_string());
        if let Err(error) = self.dispatch_async(request).await {
            let _ =
                crate::execution::tier_state::fail_retry(state, &new_id, &error.to_string()).await;
            return Err(crate::error::ApiError::internal(format!(
                "retry dispatch failed: {error}"
            )));
        }
        Ok(new_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stash_paths_are_stable_per_run_and_under_the_expiring_prefix() {
        let first = stash_path("run-1");
        assert_eq!(first, stash_path("run-1"));
        assert_ne!(first, stash_path("run-2"));
        assert!(first.as_ref().starts_with("tmp/execution/retry-"));
    }
}
