use std::sync::Arc;

use sea_orm::{ActiveValue::Set, ColumnTrait, DatabaseConnection, EntityTrait, QueryFilter};

use crate::{
    db::DbDialect,
    entity::{
        execution_run,
        sea_orm_active_enums::{AuditActorType, RunStatus},
    },
    state::AppState,
};

use super::record::{self, AuditRecordInput, WriteMode};

/// Retain the audit policy when a response stream outlives its request handler.
#[derive(Clone)]
pub struct ExecutionAuditContext {
    pub db: Arc<DatabaseConnection>,
    pub dialect: DbDialect,
    pub enabled: bool,
    /// Lets run bookkeeping reach the run's log store, e.g. to leave the reason a run's
    /// executor died as its last log entry. `None` in tests that only need the database.
    pub state: Option<AppState>,
}

impl std::fmt::Debug for ExecutionAuditContext {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ExecutionAuditContext")
            .field("dialect", &self.dialect)
            .field("enabled", &self.enabled)
            .finish_non_exhaustive()
    }
}

impl From<&AppState> for ExecutionAuditContext {
    fn from(state: &AppState) -> Self {
        Self {
            db: Arc::new(state.db.clone()),
            dialect: state.db_dialect,
            enabled: super::records_executions(&state.platform_config.audit),
            state: Some(state.clone()),
        }
    }
}

fn execution_entry(
    run: &execution_run::Model,
    actor_id: &str,
    actor_type: AuditActorType,
    terminal: bool,
) -> Option<AuditRecordInput> {
    let outcome = if terminal {
        match run.status {
            RunStatus::Completed => "complete",
            RunStatus::Failed => "fail",
            RunStatus::Cancelled => "cancel",
            RunStatus::Timeout => "timeout",
            RunStatus::Pending | RunStatus::Running => return None,
        }
    } else {
        "start"
    };
    let kind = if run.event_id.is_some() {
        "event"
    } else {
        "board"
    };
    Some(AuditRecordInput {
        actor_id: actor_id.to_owned(),
        actor_type,
        actor_ip: super::request::actor_ip(),
        action: format!("execution.{kind}.{outcome}"),
        resource_type: "ExecutionRun".to_owned(),
        resource_id: run.id.clone(),
        scope: Some(run.app_id.clone()),
        details: Some(serde_json::json!({
            "board_id": run.board_id,
            "event_id": run.event_id,
            "node_id": run.node_id,
            "version": run.version,
            "mode": format!("{:?}", run.mode),
            "status": format!("{:?}", run.status),
            "input_payload_len": run.input_payload_len,
            "output_payload_len": run.output_payload_len,
            "user_id": run.user_id,
            "technical_user_id": run.technical_user_id,
            "started_at": run.started_at,
            "completed_at": run.completed_at,
            "run_variant": format!("{:?}", run.run_variant),
            "parent_run_id": run.parent_run_id,
        })),
    })
}

/// Record the persisted outcome. Retried callbacks repair a missing entry and
/// share one entry with SSE completion of the same run.
pub async fn record_execution_result(
    context: &ExecutionAuditContext,
    run: &execution_run::Model,
    actor_id: &str,
    actor_type: AuditActorType,
) -> flow_like_types::Result<()> {
    if context.enabled
        && let Some(input) = execution_entry(run, actor_id, actor_type, true)
    {
        record::write(context.db.as_ref(), input, WriteMode::Once)
            .await
            .map_err(|error| {
                super::request::record_failure();
                tracing::error!(run_id = %run.id, %error, "AUDIT FAILURE (execution outcome)");
                error
            })?;
    }
    Ok(())
}

/// Record runs created by inbound, sink, setup and regression dispatchers.
pub async fn record_execution_dispatch(
    state: &AppState,
    run_id: &str,
    source: &str,
) -> flow_like_types::Result<()> {
    let context = ExecutionAuditContext::from(state);
    if !context.enabled {
        return Ok(());
    }
    let run =
        crate::execution::run_summary::without_nodes(execution_run::Entity::find_by_id(run_id))
            .one(&state.db)
            .await?
            .ok_or_else(|| {
                flow_like_types::anyhow!("Execution run missing before audit: {run_id}")
            })?;
    record_execution_dispatch_for(state, &run, source).await
}

/// Same as [`record_execution_dispatch`] for callers that hold the inserted row.
pub async fn record_execution_dispatch_for(
    state: &AppState,
    run: &execution_run::Model,
    source: &str,
) -> flow_like_types::Result<()> {
    let context = ExecutionAuditContext::from(state);
    if !context.enabled {
        return Ok(());
    }
    if let Some(input) = execution_entry(run, source, AuditActorType::System, false) {
        record::write(&state.db, input, WriteMode::Once)
            .await
            .map_err(|error| {
                super::request::record_failure();
                tracing::error!(run_id = %run.id, %error, "AUDIT FAILURE (execution dispatch)");
                error
            })?;
    }
    Ok(())
}

pub async fn record_execution_outcome(
    state: &AppState,
    run_id: &str,
    source: &str,
) -> flow_like_types::Result<()> {
    let context = ExecutionAuditContext::from(state);
    if !context.enabled {
        return Ok(());
    }
    let run =
        crate::execution::run_summary::without_nodes(execution_run::Entity::find_by_id(run_id))
            .one(&state.db)
            .await?
            .ok_or_else(|| {
                flow_like_types::anyhow!("Execution run missing before audit: {run_id}")
            })?;
    record_execution_result(&context, &run, source, AuditActorType::System).await
}

/// A rejected dispatch never receives an executor completion callback.
pub async fn record_execution_dispatch_failure(
    state: &AppState,
    run_id: &str,
    source: &str,
) -> flow_like_types::Result<()> {
    let now = chrono::Utc::now().fixed_offset();
    let failed = execution_run::Entity::update_many()
        .set(execution_run::ActiveModel {
            status: Set(RunStatus::Failed),
            completed_at: Set(Some(now)),
            updated_at: Set(now),
            ..Default::default()
        })
        .filter(execution_run::Column::Id.eq(run_id))
        .filter(execution_run::Column::Status.is_in([RunStatus::Pending, RunStatus::Running]))
        .exec_with_returning(&state.db)
        .await?;
    match failed.first() {
        Some(run) => {
            let context = ExecutionAuditContext::from(state);
            record_execution_result(&context, run, source, AuditActorType::System).await
        }
        // Already terminal: the outcome entry belongs to whatever finished it.
        None => record_execution_outcome(state, run_id, source).await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::sea_orm_active_enums::{RunMode, RunVariant};
    use sea_orm::{ActiveValue::Set, TryIntoModel};

    fn run(status: RunStatus) -> execution_run::Model {
        let now = chrono::Utc::now().fixed_offset();
        execution_run::ActiveModel {
            id: Set("run-1".into()),
            board_id: Set("board-1".into()),
            version: Set(None),
            event_id: Set(None),
            node_id: Set(None),
            status: Set(status),
            mode: Set(RunMode::Http),
            run_variant: Set(RunVariant::Primary),
            variant_name: Set(None),
            shadow_of_run_id: Set(None),
            regression_run_id: Set(None),
            log_level: Set(0),
            input_payload_len: Set(12),
            input_payload_key: Set(Some("private-payload-key".into())),
            output_payload_len: Set(24),
            error_message: Set(Some("secret-bearing error".into())),
            progress: Set(100),
            current_step: Set(None),
            started_at: Set(Some(now)),
            completed_at: Set(Some(now)),
            expires_at: Set(None),
            user_id: Set(Some("initiating-user".into())),
            technical_user_id: Set(None),
            caller_app_chain: Set(None),
            trace_id: Set(None),
            parent_run_id: Set(None),
            correlation_keys: Set(None),
            app_id: Set("app-1".into()),
            created_at: Set(now),
            updated_at: Set(now),
            event_version: Set(None),
            nodes: Set(None),
            logs_count: Set(None),
            logs_not_kept: Set(None),
            execution_tier: Set(None),
            host_kind: Set(None),
            memory_peak_mb: Set(None),
            memory_limit_mb: Set(None),
            memory_exhausted: Set(None),
            retry_of_run_id: Set(None),
            retried_as_run_id: Set(None),
            tier_change: Set(None),
        }
        .try_into_model()
        .unwrap()
    }

    #[test]
    fn result_actions_cover_every_terminal_status_and_exclude_inflight_runs() {
        for (status, action) in [
            (RunStatus::Completed, "complete"),
            (RunStatus::Failed, "fail"),
            (RunStatus::Cancelled, "cancel"),
            (RunStatus::Timeout, "timeout"),
        ] {
            let entry =
                execution_entry(&run(status), "executor", AuditActorType::Executor, true).unwrap();
            assert_eq!(entry.action, format!("execution.board.{action}"));
            assert_eq!(entry.chain_id(), "app-1#activity");
        }
        for status in [RunStatus::Pending, RunStatus::Running] {
            assert!(
                execution_entry(&run(status), "executor", AuditActorType::Executor, true).is_none()
            );
        }
    }

    #[test]
    fn event_result_retains_identity_without_raw_payloads_or_errors() {
        let mut run = run(RunStatus::Failed);
        run.event_id = Some("event-1".into());
        let entry = execution_entry(&run, "executor", AuditActorType::Executor, true).unwrap();
        assert_eq!(entry.action, "execution.event.fail");
        assert_eq!(entry.actor_id, "executor");
        let details = entry.details.unwrap();
        assert_eq!(details["user_id"], "initiating-user");
        assert_eq!(details["input_payload_len"], 12);
        assert!(!details.to_string().contains("private-payload-key"));
        assert!(!details.to_string().contains("secret-bearing error"));
    }

    #[flow_like_types::tokio::test]
    async fn disabled_execution_audit_never_touches_the_database() {
        let context = ExecutionAuditContext {
            db: Arc::new(DatabaseConnection::default()),
            dialect: DbDialect::default(),
            enabled: false,
            state: None,
        };
        record_execution_result(
            &context,
            &run(RunStatus::Completed),
            "executor",
            AuditActorType::Executor,
        )
        .await
        .unwrap();
    }

    #[flow_like_types::tokio::test]
    async fn an_outcome_write_failure_is_returned_and_marks_the_request_incomplete() {
        // A closed lazy pool fails the insert without connecting to a database.
        let mut options = sea_orm::ConnectOptions::new("postgres://localhost/audit_outcome_test");
        options.connect_lazy(true).min_connections(0);
        let db = sea_orm::Database::connect(options).await.unwrap();
        db.close_by_ref().await.unwrap();
        let context = ExecutionAuditContext {
            db: Arc::new(db),
            dialect: DbDialect::default(),
            enabled: true,
            state: None,
        };
        let request = super::super::request::RequestAuditContext::default();
        let failures = request.failures.clone();
        super::super::request::REQUEST_AUDIT
            .scope(request, async {
                assert!(
                    record_execution_result(
                        &context,
                        &run(RunStatus::Completed),
                        "executor",
                        AuditActorType::Executor
                    )
                    .await
                    .is_err()
                );
            })
            .await;
        assert_eq!(failures.load(std::sync::atomic::Ordering::Relaxed), 1);
    }
}
