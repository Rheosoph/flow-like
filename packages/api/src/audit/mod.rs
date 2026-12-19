//! Audit trail.
//!
//! A request writes one record with a single insert: no read, no lock, no sequence.
//! The audit worker later verifies each pending record's MAC, groups each chain's records
//! into a seal that links to the chain's previous seal, and commits every seal of a run
//! to an epoch signed with the audit key. Monthly archives go to the audit bucket.
//! Design: todo/874-audit-retention.md.

pub use flow_like_audit::crypto;
mod execution;
pub use flow_like_audit::export;
pub use flow_like_audit::keys;
pub use flow_like_audit::kms;
pub use flow_like_audit::level;
pub use flow_like_audit::merkle;
pub use flow_like_audit::record;
pub mod request;
pub use flow_like_audit::signer;
pub(crate) mod storage_access;
#[cfg(test)]
mod txn_tests;
pub use flow_like_audit::verify;
pub use flow_like_audit::wire;
pub use flow_like_audit::worker;

pub use execution::{
    ExecutionAuditContext, record_execution_dispatch, record_execution_dispatch_failure,
    record_execution_dispatch_for, record_execution_outcome, record_execution_result,
};
pub use level::{AuditLevel, RetentionClass, records, records_executions, required_level};
pub use record::{AuditRecordInput, PLATFORM_CHAIN, WriteMode, chain_for, chain_scope};

use flow_like_types::Value;

use crate::entity::sea_orm_active_enums::{AuditActorType, RunMode, RunStatus};
use crate::middleware::jwt::AppUser;
use crate::state::AppState;

#[derive(Clone, Debug)]
pub struct ExecutionAudit {
    pub run_id: String,
    pub app_id: String,
    pub board_id: String,
    pub event_id: Option<String>,
    pub node_id: Option<String>,
    pub version: Option<String>,
    pub board_etag: Option<String>,
    pub mode: RunMode,
    pub status: RunStatus,
    pub input_payload_len: i64,
    pub technical_user_id: Option<String>,
}

pub fn actor_type_from_user(user: &AppUser) -> AuditActorType {
    match user {
        AppUser::OpenID(_) => AuditActorType::User,
        AppUser::PAT(_) => AuditActorType::User,
        AppUser::APIKey(_) => AuditActorType::ApiKey,
        AppUser::Executor(_) => AuditActorType::Executor,
        AppUser::ConnectedApp(_) => AuditActorType::System,
        AppUser::Bot(_) => AuditActorType::TechnicalUser,
        AppUser::Unauthorized => AuditActorType::System,
    }
}

/// Record with the level gate and the request's failure accounting, for paths that
/// have no `AppUser`: webhooks and background jobs.
pub async fn record_entry(state: &AppState, input: AuditRecordInput) {
    write_gated(state, input, WriteMode::Append).await;
}

/// Like [`record_entry`], once per (chain, action, resource).
pub async fn record_entry_once(state: &AppState, input: AuditRecordInput) {
    write_gated(state, input, WriteMode::Once).await;
}

async fn write_gated(state: &AppState, input: AuditRecordInput, mode: WriteMode) {
    if !records(&state.platform_config.audit, &input.action) {
        return;
    }
    let action = input.action.clone();
    if let Err(error) = record::write(&state.db, input, mode).await {
        request::record_failure();
        tracing::error!(%error, action, "AUDIT FAILURE");
    }
}

/// What the `audit!` and `audit_branch!` macros call.
#[allow(clippy::too_many_arguments)]
pub async fn record_for_user(
    state: &AppState,
    user: &AppUser,
    scope: Option<String>,
    action: String,
    resource_type: String,
    resource_id: String,
    details: Option<Value>,
) {
    let actor_id = match user.audit_id().await {
        Ok(actor_id) => actor_id,
        Err(error) => {
            request::record_failure();
            tracing::error!(%error, action, "AUDIT FAILURE: actor could not be identified");
            return;
        }
    };
    record_entry(
        state,
        AuditRecordInput {
            actor_id,
            actor_type: actor_type_from_user(user),
            actor_ip: request::actor_ip(),
            action,
            resource_type,
            resource_id,
            scope,
            details,
        },
    )
    .await;
}

/// The audit context of one request, resolved before a transaction so its body can record
/// with [`audit_in!`](crate::audit_in) or [`audit_branch_in!`](crate::audit_branch_in) and
/// rerun without lookups. Cheap to clone into each attempt.
#[derive(Clone)]
pub struct TxnAudit(std::sync::Arc<TxnAuditInner>);

struct TxnAuditInner {
    config: flow_like::hub::AuditConfig,
    actor: Option<(String, AuditActorType)>,
    actor_ip: Option<String>,
}

impl TxnAudit {
    pub async fn resolve(state: &AppState, user: &AppUser) -> Self {
        let config = state.platform_config.audit.clone();
        let actor = if config.enabled {
            match user.audit_id().await {
                Ok(actor_id) => Some((actor_id, actor_type_from_user(user))),
                Err(error) => {
                    tracing::warn!(%error, "audit actor could not be identified");
                    None
                }
            }
        } else {
            None
        };
        Self(std::sync::Arc::new(TxnAuditInner {
            config,
            actor,
            actor_ip: request::actor_ip(),
        }))
    }

    pub fn records(&self, action: &str) -> bool {
        records(&self.0.config, action)
    }
}

/// Record a change inside `txn`, in a savepoint: the record commits exactly when the
/// change does, and a failed insert is logged as an audit failure without undoing the
/// change. A conflict is returned so the caller's transaction retries.
pub async fn record_in(
    txn: &sea_orm::DatabaseTransaction,
    audit: &TxnAudit,
    scope: Option<String>,
    action: String,
    resource_type: String,
    resource_id: String,
    details: Option<Value>,
) -> Result<(), sea_orm::DbErr> {
    if !audit.records(&action) {
        return Ok(());
    }
    let Some((actor_id, actor_type)) = audit.0.actor.clone() else {
        request::record_failure();
        tracing::error!(action, "AUDIT FAILURE: actor could not be identified");
        return Ok(());
    };
    let input = AuditRecordInput {
        actor_id,
        actor_type,
        actor_ip: audit.0.actor_ip.clone(),
        action: action.clone(),
        resource_type,
        resource_id,
        scope,
        details,
    };
    let written = crate::db::savepoint::<_, _, sea_orm::DbErr>(txn, |sp| {
        Box::pin(record::write_in_transaction(sp, input, WriteMode::Append))
    })
    .await?;
    if let Err(error) = written {
        request::record_failure();
        tracing::error!(%error, action, "AUDIT FAILURE");
    }
    Ok(())
}

pub async fn record_execution_start(state: &AppState, user: &AppUser, execution: ExecutionAudit) {
    if !records_executions(&state.platform_config.audit) {
        return;
    }
    let actor_id = match user.audit_id().await {
        Ok(actor_id) => actor_id,
        Err(error) => {
            request::record_failure();
            tracing::error!(%error, "AUDIT FAILURE: actor could not be identified");
            return;
        }
    };
    let is_event = execution.event_id.is_some();
    let input = AuditRecordInput {
        actor_id,
        actor_type: actor_type_from_user(user),
        actor_ip: request::actor_ip(),
        action: if is_event {
            "execution.event.start"
        } else {
            "execution.board.start"
        }
        .to_owned(),
        resource_type: "ExecutionRun".to_owned(),
        resource_id: execution.run_id.clone(),
        scope: Some(execution.app_id.clone()),
        details: Some(serde_json::json!({
            "board_id": execution.board_id,
            "event_id": execution.event_id,
            "node_id": execution.node_id,
            "version": execution.version,
            "board_etag": execution.board_etag,
            "mode": format!("{:?}", execution.mode),
            "status": format!("{:?}", execution.status),
            "input_payload_len": execution.input_payload_len,
            "technical_user_id": execution.technical_user_id,
        })),
    };
    if let Err(error) = record::write(&state.db, input, WriteMode::Once).await {
        request::record_failure();
        tracing::error!(run_id = %execution.run_id, %error, "AUDIT FAILURE (execution start)");
    }
}

/// Record a change on the platform chain.
///
/// `audit!(state, user, action, resource_type, resource_id)`, or with a
/// `serde_json::Value` of ids and short codes: `audit!(state, user, action,
/// resource_type, resource_id, details)`. The UI renders the sentence from the action
/// and resource, so there is no summary. Respects `audit.enabled` and `audit.level`.
#[macro_export]
macro_rules! audit {
    ($state:expr, $user:expr, $action:expr, $resource_type:expr, $resource_id:expr) => {{
        if $crate::audit::records(&$state.platform_config.audit, &$action) {
            $crate::audit::record_for_user(
                &$state,
                &$user,
                None,
                $action.to_string(),
                $resource_type.to_string(),
                $resource_id.to_string(),
                None,
            )
            .await;
        }
    }};
    ($state:expr, $user:expr, $action:expr, $resource_type:expr, $resource_id:expr, $details:expr) => {{
        if $crate::audit::records(&$state.platform_config.audit, &$action) {
            let details: $crate::audit::DetailsValue = $details;
            $crate::audit::record_for_user(
                &$state,
                &$user,
                None,
                $action.to_string(),
                $resource_type.to_string(),
                $resource_id.to_string(),
                Some(details),
            )
            .await;
        }
    }};
}

/// Record a change on an app's or package's chain.
///
/// `audit_branch!(state, user, scope_id, action, resource_type, resource_id)`, or with
/// details as the last argument. Respects `audit.enabled` and `audit.level`.
#[macro_export]
macro_rules! audit_branch {
    ($state:expr, $user:expr, $scope:expr, $action:expr, $resource_type:expr, $resource_id:expr) => {{
        if $crate::audit::records(&$state.platform_config.audit, &$action) {
            $crate::audit::record_for_user(
                &$state,
                &$user,
                Some($scope.to_string()),
                $action.to_string(),
                $resource_type.to_string(),
                $resource_id.to_string(),
                None,
            )
            .await;
        }
    }};
    ($state:expr, $user:expr, $scope:expr, $action:expr, $resource_type:expr, $resource_id:expr, $details:expr) => {{
        if $crate::audit::records(&$state.platform_config.audit, &$action) {
            let details: $crate::audit::DetailsValue = $details;
            $crate::audit::record_for_user(
                &$state,
                &$user,
                Some($scope.to_string()),
                $action.to_string(),
                $resource_type.to_string(),
                $resource_id.to_string(),
                Some(details),
            )
            .await;
        }
    }};
}

/// [`audit!`](crate::audit) inside a transaction body:
/// `audit_in!(txn, audit, action, resource_type, resource_id)?`, with an optional details
/// value last. `audit` is a [`TxnAudit`] resolved before the transaction. Evaluates to
/// `Result<(), DbErr>`; only a conflict is an error.
#[macro_export]
macro_rules! audit_in {
    ($txn:expr, $audit:expr, $action:expr, $resource_type:expr, $resource_id:expr) => {
        $crate::audit::record_in(
            $txn,
            &$audit,
            None,
            $action.to_string(),
            $resource_type.to_string(),
            $resource_id.to_string(),
            None,
        )
        .await
    };
    ($txn:expr, $audit:expr, $action:expr, $resource_type:expr, $resource_id:expr, $details:expr) => {{
        let action = $action.to_string();
        if $audit.records(&action) {
            let details: $crate::audit::DetailsValue = $details;
            $crate::audit::record_in(
                $txn,
                &$audit,
                None,
                action,
                $resource_type.to_string(),
                $resource_id.to_string(),
                Some(details),
            )
            .await
        } else {
            Ok::<(), sea_orm::DbErr>(())
        }
    }};
}

/// [`audit_branch!`](crate::audit_branch) inside a transaction body:
/// `audit_branch_in!(txn, audit, scope_id, action, resource_type, resource_id)?`, with an
/// optional details value last. See [`audit_in!`](crate::audit_in).
#[macro_export]
macro_rules! audit_branch_in {
    ($txn:expr, $audit:expr, $scope:expr, $action:expr, $resource_type:expr, $resource_id:expr) => {
        $crate::audit::record_in(
            $txn,
            &$audit,
            Some($scope.to_string()),
            $action.to_string(),
            $resource_type.to_string(),
            $resource_id.to_string(),
            None,
        )
        .await
    };
    ($txn:expr, $audit:expr, $scope:expr, $action:expr, $resource_type:expr, $resource_id:expr, $details:expr) => {{
        let action = $action.to_string();
        if $audit.records(&action) {
            let details: $crate::audit::DetailsValue = $details;
            $crate::audit::record_in(
                $txn,
                &$audit,
                Some($scope.to_string()),
                action,
                $resource_type.to_string(),
                $resource_id.to_string(),
                Some(details),
            )
            .await
        } else {
            Ok::<(), sea_orm::DbErr>(())
        }
    }};
}

/// Type of the details argument of the audit macros.
pub type DetailsValue = Value;

impl flow_like_audit::worker::AuditState for crate::state::State {
    fn audit_database(&self) -> &sea_orm::DatabaseConnection {
        &self.db
    }
    fn audit_dialect(&self) -> crate::db::DbDialect {
        self.db_dialect
    }
    fn audit_config(&self) -> &flow_like::hub::AuditConfig {
        &self.platform_config.audit
    }
    fn audit_encryption_key(&self) -> Option<[u8; 32]> {
        Some(self.encryption_key)
    }
}
