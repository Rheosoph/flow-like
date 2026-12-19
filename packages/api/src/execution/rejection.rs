//! Durable record for triggers that never produced an execution.
//!
//! Every invoke, sink trigger and inbound call funnels into one
//! `execution_run` insert. Anything that fails before that insert — a payload
//! that does not match the event contract, a cron whose PAT expired, a REST
//! path with no registration — used to exist only as a `tracing::warn!` and an
//! HTTP status the caller may never look at.
//!
//! [`record`] gives those attempts the same two homes a real run has:
//! an `ExecutionRun` row (so they show up in `GET /apps/{id}/board/{id}/runs`)
//! and, in the logs bucket, a LanceDB per-run table holding one `Fatal` log
//! message with the reason (so `GET /apps/{id}/board/{id}/logs` explains what
//! happened) next to the refused payload's sidecar. It is
//! best-effort by construction: a failure to record a rejection must never
//! change the response the caller already earned.

use super::subject::account_user_id;
use super::{format_run_version, normalize_run_version_label};
use crate::credentials::CredentialsAccess;
use crate::entity::execution_run;
use crate::entity::sea_orm_active_enums::{RunMode, RunStatus, RunVariant};
use crate::state::AppState;
use flow_like::credentials::StoreType;
use flow_like::flow::execution::LogLevel;
use flow_like::flow::execution::log::LogMessage;
use flow_like::flow::execution::rejection::{RejectedRun, append_run_logs, record_rejection};
use flow_like::flow::execution::run_index::runs_base_path;

pub use flow_like::flow::execution::rejection::RejectionStage;
use flow_like_types::create_id;
use sea_orm::ActiveValue::Set;
use sea_orm::sea_query::ExprTrait;
use sea_orm::{
    ActiveModelTrait, ColumnTrait, EntityTrait, Iterable, QueryFilter, QueryOrder, QuerySelect,
};
use serde_json::{Value, json};

/// `LogLevel::Fatal` — a rejected trigger never reached a node, so it is worse
/// than a run that failed inside one.
const FATAL_LOG_LEVEL: i32 = 4;

/// Placeholder actor for rejections that never resolved one.
const SYSTEM_CREDENTIAL_SUBJECT: &str = "system";

/// An orphaned cron schedule can fire every minute forever, and a broken
/// webhook client retries just as hard. Collapse identical rejections of the
/// same event onto one run for this long instead of minting a Lance table per
/// attempt.
const DEDUP_WINDOW_MINUTES: i64 = 15;

/// Identical rejections collapse, but a public REST endpoint can be hit with
/// endlessly *different* bad paths, and each distinct reason would otherwise be
/// a new row and a new Lance table. Past this many rejections of one event
/// inside the window, stop recording and let the log line carry it.
const MAX_REJECTIONS_PER_EVENT: u64 = 20;

/// Rows read per suppression check. Rejections recorded under a caller-supplied
/// run id skip the cap above, so nothing else bounds the window.
const SUPPRESSION_SCAN_LIMIT: u64 = 100;

/// Everything known about a trigger at the moment it was refused.
#[derive(Debug, Clone)]
pub struct RejectedRunContext {
    pub run_id: String,
    pub app_id: String,
    pub board_id: Option<String>,
    pub event_id: Option<String>,
    pub node_id: Option<String>,
    /// Board version, as stored on the run row.
    pub version: Option<String>,
    pub event_version: Option<String>,
    pub mode: RunMode,
    pub stage: RejectionStage,
    pub reason: String,
    pub payload: Option<Value>,
    pub user_id: Option<String>,
    pub technical_user_id: Option<String>,
    /// Subject the log-store credentials are scoped to. Defaults to `user_id`;
    /// sink triggers pass their `sink:{id}` executor subject here.
    pub credential_subject: Option<String>,
    /// True once a caller supplied the run id, which means the rejection has to
    /// land on that exact run rather than being collapsed onto an earlier one.
    reuses_run_id: bool,
}

impl RejectedRunContext {
    pub fn new(
        app_id: impl Into<String>,
        stage: RejectionStage,
        reason: impl Into<String>,
    ) -> Self {
        RejectedRunContext {
            run_id: create_id(),
            app_id: app_id.into(),
            board_id: None,
            event_id: None,
            node_id: None,
            version: None,
            event_version: None,
            mode: RunMode::Http,
            stage,
            reason: reason.into(),
            payload: None,
            user_id: None,
            technical_user_id: None,
            credential_subject: None,
            reuses_run_id: false,
        }
    }

    /// Reuse an id the caller already minted, so the rejection lands on the
    /// same run the caller was told about.
    pub fn with_run_id(mut self, run_id: impl Into<String>) -> Self {
        self.run_id = run_id.into();
        self.reuses_run_id = true;
        self
    }

    pub fn with_board(mut self, board_id: impl Into<String>, version: Option<String>) -> Self {
        let board_id = board_id.into();
        self.board_id = (!board_id.is_empty()).then_some(board_id);
        // Event rows carry the dotted board version; the run row's label is
        // canonically `v{major}-{minor}-{patch}`.
        self.version = version.as_deref().map(normalize_run_version_label);
        self
    }

    pub fn with_event(mut self, event_id: impl Into<String>, node_id: Option<String>) -> Self {
        self.event_id = Some(event_id.into());
        self.node_id = node_id;
        self
    }

    pub fn with_event_version(mut self, event_version: Option<String>) -> Self {
        self.event_version = event_version;
        self
    }

    /// Take board, start node, and both versions from the event definition the
    /// caller was trying to trigger.
    pub fn with_event_definition(mut self, event: &flow_like::flow::event::Event) -> Self {
        let (major, minor, patch) = event.event_version;
        self.board_id = (!event.board_id.is_empty()).then(|| event.board_id.clone());
        self.node_id = Some(event.node_id.clone());
        self.event_id = Some(event.id.clone());
        self.event_version = Some(format!("{}.{}.{}", major, minor, patch));
        self.version = event.board_version.map(format_run_version);
        self
    }

    pub fn with_mode(mut self, mode: RunMode) -> Self {
        self.mode = mode;
        self
    }

    pub fn with_actor(
        mut self,
        user_id: Option<String>,
        technical_user_id: Option<String>,
    ) -> Self {
        self.user_id = user_id;
        self.technical_user_id = technical_user_id;
        self
    }

    pub fn with_credential_subject(mut self, subject: impl Into<String>) -> Self {
        self.credential_subject = Some(subject.into());
        self
    }

    pub fn with_payload(mut self, payload: Option<Value>) -> Self {
        self.payload = payload;
        self
    }

    fn payload_len(&self) -> i64 {
        self.payload
            .as_ref()
            .and_then(|value| serde_json::to_string(value).ok())
            .map(|serialized| serialized.len() as i64)
            .unwrap_or(0)
    }
}

/// Persist a refused trigger. Returns the run id it was recorded under so the
/// caller can hand it back to the client; errors are logged, never propagated.
pub async fn record(state: &AppState, context: RejectedRunContext) -> String {
    let run_id = context.run_id.clone();
    if let Err(error) = crate::payments::node::cancel_run(state, &run_id, "RUN_REJECTED").await {
        tracing::warn!(%run_id,%error,"Payment cancellation after execution rejection deferred");
    }

    match suppression(state, &context).await {
        Ok(Suppression::Fold(existing)) => {
            let existing_id = existing.id.clone();
            record_rejection_audit(state, &context, &existing_id, Some(*existing)).await;
            tracing::debug!(
                run_id = %existing_id,
                app_id = %context.app_id,
                stage = context.stage.as_str(),
                "Trigger rejected again for the same reason; folding into the existing run"
            );
            return existing_id;
        }
        Ok(Suppression::Throttled(latest)) => {
            tracing::warn!(
                app_id = %context.app_id,
                event_id = context.event_id.as_deref().unwrap_or(""),
                stage = context.stage.as_str(),
                reason = %context.reason,
                cap = MAX_REJECTIONS_PER_EVENT,
                window_minutes = DEDUP_WINDOW_MINUTES,
                "Event has hit its rejection cap for the window; not recording another run"
            );
            return latest;
        }
        Ok(Suppression::Record) => {}
        Err(error) => tracing::warn!(
            error = %error,
            app_id = %context.app_id,
            "Could not check for a repeated rejection; recording a new run"
        ),
    }

    match record_run_row(state, &context).await {
        Ok(persisted) => record_rejection_audit(state, &context, &run_id, persisted).await,
        Err(error) => tracing::error!(
            error = %error,
            run_id = %run_id,
            app_id = %context.app_id,
            stage = context.stage.as_str(),
            "Failed to persist rejected run"
        ),
    }

    if let Err(error) = record_run_logs(state, &context).await {
        tracing::warn!(
            error = %error,
            run_id = %run_id,
            app_id = %context.app_id,
            "Failed to persist the reason for a rejected run"
        );
    }

    tracing::warn!(
        run_id = %run_id,
        app_id = %context.app_id,
        board_id = context.board_id.as_deref().unwrap_or(""),
        event_id = context.event_id.as_deref().unwrap_or(""),
        stage = context.stage.as_str(),
        reason = %context.reason,
        "Trigger rejected before execution"
    );

    run_id
}

/// Match the existing rejection cap: a folded attempt shares its audit entry
/// with the persisted rejected run, and retries can repair an earlier failure.
/// `persisted` is the row as the caller just wrote it; without one (a reused
/// run id that was already terminal) the row is read back.
async fn record_rejection_audit(
    state: &AppState,
    context: &RejectedRunContext,
    run_id: &str,
    persisted: Option<execution_run::Model>,
) {
    if !crate::audit::records_executions(&state.platform_config.audit) {
        return;
    }
    let result: flow_like_types::Result<()> = async {
        let run = match persisted {
            Some(run) => run,
            None => {
                let Some(run) = crate::execution::run_summary::without_nodes(
                    execution_run::Entity::find_by_id(run_id)
                        .filter(execution_run::Column::AppId.eq(&context.app_id)),
                )
                .one(&state.db)
                .await?
                else {
                    return Ok(());
                };
                run
            }
        };
        if run.status != RunStatus::Failed
            || run.current_step.as_deref() != Some(context.stage.operation_id().as_str())
        {
            return Ok(());
        }
        let kind = if run.event_id.is_some() {
            "event"
        } else {
            "board"
        };
        crate::audit::record::write(
            &state.db,
            crate::audit::AuditRecordInput {
                actor_id: "execution-admission".to_owned(),
                actor_type: crate::entity::sea_orm_active_enums::AuditActorType::System,
                actor_ip: crate::audit::request::actor_ip(),
                action: format!("execution.{kind}.reject"),
                resource_type: "ExecutionRun".to_owned(),
                resource_id: run.id,
                scope: Some(run.app_id),
                details: Some(serde_json::json!({
                    "board_id": run.board_id,
                    "event_id": run.event_id,
                    "stage": context.stage.as_str(),
                    "user_id": run.user_id,
                    "technical_user_id": run.technical_user_id,
                    "input_payload_len": run.input_payload_len,
                })),
            },
            crate::audit::WriteMode::Once,
        )
        .await?;
        Ok(())
    }
    .await;
    if let Err(error) = result {
        crate::audit::request::record_failure();
        tracing::error!(run_id, %error, "AUDIT FAILURE (execution rejection)");
    }
}

enum Suppression {
    /// Nothing comparable recently; write the run.
    Record,
    /// The same rejection is already on record; reuse that run.
    Fold(Box<execution_run::Model>),
    /// This event has produced too many distinct rejections to keep recording;
    /// carries the newest one so the caller still names a run that exists.
    Throttled(String),
}

/// Decide whether this rejection earns its own run. An identical one inside the
/// window folds into the run already on record (its `updated_at` is bumped, so
/// the run still shows the failure is ongoing); once an event has recorded
/// `MAX_REJECTIONS_PER_EVENT` of them, further ones are dropped.
async fn suppression(
    state: &AppState,
    context: &RejectedRunContext,
) -> flow_like_types::Result<Suppression> {
    if context.reuses_run_id {
        return Ok(Suppression::Record);
    }
    let Some(event_id) = context.event_id.as_deref() else {
        return Ok(Suppression::Record);
    };

    let now = chrono::Utc::now().fixed_offset();
    let since = now - chrono::Duration::minutes(DEDUP_WINDOW_MINUTES);
    // Naming every variant matches the same rows while letting the
    // (eventId, runVariant, createdAt) index bound the scan to the window.
    let recent: Vec<(String, Option<String>)> = execution_run::Entity::find()
        .select_only()
        .columns([
            execution_run::Column::Id,
            execution_run::Column::ErrorMessage,
        ])
        .filter(execution_run::Column::AppId.eq(&context.app_id))
        .filter(execution_run::Column::EventId.eq(event_id))
        .filter(execution_run::Column::RunVariant.is_in(RunVariant::iter()))
        .filter(execution_run::Column::CurrentStep.eq(context.stage.operation_id()))
        .filter(execution_run::Column::CreatedAt.gte(since))
        .order_by_desc(execution_run::Column::CreatedAt)
        .limit(SUPPRESSION_SCAN_LIMIT)
        .into_tuple()
        .all(&state.db)
        .await?;

    let existing = recent
        .iter()
        .find(|(_, reason)| reason.as_deref() == Some(context.reason.as_str()));
    if let Some((existing_id, _)) = existing {
        let bump = execution_run::ActiveModel {
            id: Set(existing_id.clone()),
            updated_at: Set(now),
            ..Default::default()
        };
        return Ok(Suppression::Fold(Box::new(bump.update(&state.db).await?)));
    }

    if recent.len() as u64 >= MAX_REJECTIONS_PER_EVENT {
        let latest = recent
            .into_iter()
            .next()
            .map(|(latest_id, _)| latest_id)
            .unwrap_or_else(|| context.run_id.clone());
        return Ok(Suppression::Throttled(latest));
    }

    Ok(Suppression::Record)
}

/// The caller's run id while no run went out under it: its row is absent or still Pending. A
/// durable transport passes its run id on every retry, and a refusal of a retry must not fail
/// a run that already started or finished, so the rejection then gets a run of its own. A
/// failed lookup leaves the run alone too.
pub(crate) async fn undispatched_run(state: &AppState, run_id: Option<&str>) -> Option<String> {
    let run_id = run_id?;
    let status = execution_run::Entity::find_by_id(run_id)
        .select_only()
        .column(execution_run::Column::Status)
        .into_tuple::<RunStatus>()
        .one(&state.db)
        .await;
    match status {
        Ok(status) if undispatched(status.as_ref()) => Some(run_id.to_owned()),
        Ok(_) => None,
        Err(error) => {
            tracing::warn!(
                %run_id,
                %error,
                "Cannot read the status of a refused run; recording the refusal on a run of its own"
            );
            None
        }
    }
}

fn undispatched(status: Option<&RunStatus>) -> bool {
    matches!(status, None | Some(RunStatus::Pending))
}

/// The list entry. A row may already exist when the trigger was refused *after*
/// the run was created (a dispatch that never left the API); finalize it in
/// place rather than losing the reason to a duplicate-key error. Only a run that
/// is still Pending is finalized: one an executor already started keeps its state.
async fn record_run_row(
    state: &AppState,
    context: &RejectedRunContext,
) -> flow_like_types::Result<Option<execution_run::Model>> {
    let now = chrono::Utc::now().fixed_offset();
    // Only a caller-supplied id can already be on record.
    let exists = context.reuses_run_id
        && execution_run::Entity::find_by_id(&context.run_id)
            .select_only()
            .column(execution_run::Column::Id)
            .filter(execution_run::Column::AppId.eq(&context.app_id))
            .into_tuple::<String>()
            .one(&state.db)
            .await?
            .is_some();

    if exists {
        let update = execution_run::ActiveModel {
            id: Set(context.run_id.clone()),
            status: Set(RunStatus::Failed),
            log_level: Set(FATAL_LOG_LEVEL),
            error_message: Set(Some(context.reason.clone())),
            current_step: Set(Some(context.stage.operation_id())),
            completed_at: Set(Some(now)),
            updated_at: Set(now),
            event_version: Set(context.event_version.clone()),
            nodes: Set(Some(json!([]))),
            logs_count: Set(Some(1)),
            logs_not_kept: Set(None),
            execution_tier: Set(None),
            host_kind: Set(None),
            memory_peak_mb: Set(None),
            memory_limit_mb: Set(None),
            memory_exhausted: Set(None),
            retry_of_run_id: Set(None),
            retried_as_run_id: Set(None),
            tier_change: Set(None),
            ..Default::default()
        };
        let finalized = execution_run::Entity::update_many()
            .set(update)
            .filter(execution_run::Column::Id.eq(&context.run_id))
            .filter(execution_run::Column::AppId.eq(&context.app_id))
            .filter(execution_run::Column::Status.eq(RunStatus::Pending))
            .exec_with_returning(&state.db)
            .await?;
        return Ok(finalized.into_iter().next());
    }

    Ok(Some(rejected_run(context, now).insert(&state.db).await?))
}

/// The row of a rejected trigger. `started_at` stays NULL: the run never started, and
/// that is the difference between this and a run that failed while executing. A
/// placeholder or pseudonymous actor names no `User`.
fn rejected_run(
    context: &RejectedRunContext,
    now: sea_orm::prelude::DateTimeWithTimeZone,
) -> execution_run::ActiveModel {
    execution_run::ActiveModel {
        id: Set(context.run_id.clone()),
        board_id: Set(context.board_id.clone().unwrap_or_default()),
        version: Set(context.version.clone()),
        event_id: Set(context.event_id.clone()),
        node_id: Set(context.node_id.clone()),
        status: Set(RunStatus::Failed),
        mode: Set(context.mode.clone()),
        run_variant: Set(RunVariant::Primary),
        variant_name: Set(None),
        shadow_of_run_id: Set(None),
        regression_run_id: Set(None),
        log_level: Set(FATAL_LOG_LEVEL),
        input_payload_len: Set(context.payload_len()),
        input_payload_key: Set(None),
        output_payload_len: Set(0),
        error_message: Set(Some(context.reason.clone())),
        progress: Set(0),
        current_step: Set(Some(context.stage.operation_id())),
        started_at: Set(None),
        completed_at: Set(Some(now)),
        expires_at: Set(Some(now + chrono::Duration::hours(24))),
        user_id: Set(context
            .user_id
            .as_deref()
            .and_then(account_user_id)
            .map(ToOwned::to_owned)),
        technical_user_id: Set(context.technical_user_id.clone()),
        caller_app_chain: Set(None),
        trace_id: Set(Some(context.run_id.clone())),
        parent_run_id: Set(None),
        correlation_keys: Set(None),
        app_id: Set(context.app_id.clone()),
        created_at: Set(now),
        updated_at: Set(now),
        event_version: Set(context.event_version.clone()),
        nodes: Set(Some(json!([]))),
        logs_count: Set(Some(1)),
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
}

/// The detail view. Without a board there is no log database to write into —
/// the run row alone still carries the reason in `error_message`.
async fn record_run_logs(
    state: &AppState,
    context: &RejectedRunContext,
) -> flow_like_types::Result<()> {
    let Some(board_id) = context.board_id.as_deref() else {
        return Ok(());
    };

    // `ServerExecute` scopes the log store by app, not by subject, so a trigger
    // that died before any actor was resolved (an orphaned cron firing at a
    // deleted sink) can still write its reason.
    let subject = context
        .credential_subject
        .as_deref()
        .or(context.user_id.as_deref())
        .unwrap_or(SYSTEM_CREDENTIAL_SUBJECT);

    let credentials = state
        .scoped_credentials(subject, &context.app_id, CredentialsAccess::ServerExecute)
        .await
        .map_err(|e| flow_like_types::anyhow!("failed to scope log credentials: {e}"))?;
    let shared = credentials.into_shared_credentials();
    let logs_db_builder = shared.to_logs_db_builder()?;
    let log_store = shared.to_store_type(StoreType::Logs).await?;

    let rejection = RejectedRun::new(
        context.app_id.clone(),
        board_id,
        context.stage,
        context.reason.clone(),
    )
    .with_run_id(context.run_id.clone())
    .with_event(
        context.event_id.clone().unwrap_or_default(),
        context.event_version.clone(),
    )
    .with_node(context.node_id.clone().unwrap_or_default())
    .with_version_label(context.version.clone())
    .with_payload(context.payload.as_ref());

    record_rejection(
        logs_db_builder.as_ref(),
        &rejection,
        None,
        Some(&log_store),
        None,
    )
    .await?;

    Ok(())
}

/// Operation id of the entry `record_failure_log` leaves.
const EXECUTOR_FAILED_OPERATION: &str = "executor:failed";

/// Leave why a run ended without its executor reporting (a crash, a sweeper timeout) as the
/// run's last log entry. Such a run usually never flushed, so its Logs panel would be empty.
pub(crate) async fn record_failure_log(
    state: &AppState,
    run: &execution_run::Model,
    reason: &str,
) -> flow_like_types::Result<()> {
    if run.board_id.is_empty() {
        return Ok(());
    }
    let subject = run.user_id.as_deref().unwrap_or(SYSTEM_CREDENTIAL_SUBJECT);
    let credentials = state
        .scoped_credentials(subject, &run.app_id, CredentialsAccess::ServerExecute)
        .await
        .map_err(|e| flow_like_types::anyhow!("failed to scope log credentials: {e}"))?;
    let logs_db_builder = credentials.into_shared_credentials().to_logs_db_builder()?;
    let db = logs_db_builder(runs_base_path(&run.app_id, &run.board_id))
        .execute()
        .await?;
    let message = LogMessage::new(
        reason,
        LogLevel::Fatal,
        Some(EXECUTOR_FAILED_OPERATION.to_string()),
    );
    append_run_logs(&db, None, &run.id, vec![message]).await?;

    execution_run::Entity::update_many()
        .col_expr(
            execution_run::Column::LogsCount,
            sea_orm::sea_query::Expr::col(execution_run::Column::LogsCount)
                .if_null(0)
                .add(1),
        )
        .filter(execution_run::Column::Id.eq(&run.id))
        .filter(execution_run::Column::AppId.eq(&run.app_id))
        .exec(&state.db)
        .await?;
    Ok(())
}

/// Recover app/board/event context from the event row. Used where the trigger
/// died before the event was ever loaded — an orphaned cron schedule firing at
/// a deleted sink, a sink-type mismatch — because the row is then the only
/// place left that knows which board the caller meant.
pub async fn context_for_event(
    state: &AppState,
    event_id: &str,
    stage: RejectionStage,
    reason: impl Into<String>,
) -> Option<RejectedRunContext> {
    let event = crate::entity::event::Entity::find_by_id(event_id)
        .one(&state.db)
        .await
        .ok()
        .flatten()?;

    Some(
        RejectedRunContext::new(event.app_id, stage, reason)
            .with_board(
                event.board_id.unwrap_or_default(),
                event.board_version.clone(),
            )
            .with_event(event.id, event.node_id)
            .with_event_version(Some(event.event_version)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejected_runs_name_only_account_users() {
        let now = chrono::DateTime::from_timestamp(1_800_000_000, 0)
            .unwrap()
            .fixed_offset();
        let recorded_actor = |user_id: Option<&str>| {
            let context = RejectedRunContext::new("app-1", RejectionStage::Payload, "refused")
                .with_actor(user_id.map(str::to_owned), Some("key-1".into()));
            let run = rejected_run(&context, now);
            assert_eq!(run.technical_user_id.unwrap(), Some("key-1".to_owned()));
            run.user_id.unwrap()
        };
        assert_eq!(recorded_actor(Some("user-1")), Some("user-1".to_owned()));
        for pseudo in [
            "frontend:event-1:anonymous-session-1",
            "frontend:event-1:run-run-1",
            "sink:sink-1",
            "local",
            "",
        ] {
            assert_eq!(recorded_actor(Some(pseudo)), None, "{pseudo}");
        }
        assert_eq!(recorded_actor(None), None);
    }

    /// A refused retry lands on the transport's run only while no run went out under it.
    #[test]
    fn only_a_run_that_never_went_out_takes_a_rejection() {
        assert!(undispatched(None));
        assert!(undispatched(Some(&RunStatus::Pending)));
        for status in [
            RunStatus::Running,
            RunStatus::Completed,
            RunStatus::Failed,
            RunStatus::Cancelled,
            RunStatus::Timeout,
        ] {
            assert!(!undispatched(Some(&status)), "{status:?}");
        }
    }

    /// The in-place finalize matches a Pending row only, so a run an executor started
    /// between the status read and the update keeps its state.
    #[test]
    fn a_rejection_never_finalizes_a_started_run() {
        let source = include_str!("rejection.rs");
        let finalize = &source[source
            .find("\nasync fn record_run_row(")
            .expect("record_run_row")..];
        let finalize = &finalize[..finalize.find("\n}\n").expect("its end")];
        assert!(finalize.contains(".filter(execution_run::Column::Status.eq(RunStatus::Pending))"));
        assert!(!finalize.contains("RunStatus::Running"));
    }
}
