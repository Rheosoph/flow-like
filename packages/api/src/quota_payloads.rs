//! Private execution inputs have a shorter lifetime than the billing ledger.
//! Expiring a prompt or staged request never releases an unknown reservation.

use flow_like_storage::object_store::{ObjectStore, ObjectStoreExt, path::Path};
use flow_like_types::tokio::time::{Duration, Instant, timeout_at};
use futures_util::{StreamExt, TryStreamExt, stream};
use sea_orm::{ConnectionTrait, Statement};

use crate::{error::ApiError, state::AppState};

const MAX_OPERATIONS: usize = 100;
const CLEANUP_CONCURRENCY: usize = 8;
const PASS_BUDGET: Duration = Duration::from_secs(5);
const PREFIX_TIMEOUT: Duration = Duration::from_secs(3);
const MAX_OBJECTS: usize = 250;
const READER_GRACE_MS: i64 = 300_000;
const UNKNOWN_INPUT_RETENTION_MS: i64 = 86_400_000;

#[derive(Clone, Copy)]
pub enum Scope<'a> {
    App(&'a str),
    Payer(&'a str),
}

impl Scope<'_> {
    fn column(&self) -> &'static str {
        match self {
            Self::App(_) => "appId",
            Self::Payer(_) => "payerId",
        }
    }
    fn value(&self) -> &str {
        match self {
            Self::App(id) | Self::Payer(id) => id,
        }
    }
}

/// Mark only a bounded page per deletion pass. Workers observe cancellation while
/// retained quota rows still allow their terminal receipts to be reconciled.
pub async fn request_cancellation(state: &AppState, scope: Scope<'_>) -> Result<bool, ApiError> {
    let sql = format!(
        r#"SELECT id FROM "QuotaOperation" WHERE "{}" = $1 AND status != 'finalized' AND "cancelRequested" = false ORDER BY id LIMIT {MAX_OPERATIONS}"#,
        scope.column()
    );
    let update = format!(
        r#"UPDATE "QuotaOperation" SET "cancelRequested" = true
        WHERE id IN ({sql}) AND status != 'finalized' AND "cancelRequested" = false"#
    );
    let changed = state
        .db
        .execute_raw(Statement::from_sql_and_values(
            state.db.get_database_backend(),
            update,
            [scope.value().into()],
        ))
        .await?;
    Ok(changed.rows_affected() < MAX_OPERATIONS as u64)
}

fn private_prefixes(operation_id: &str, kind: &str, finalized: bool) -> Vec<String> {
    let hash = blake3::hash(operation_id.as_bytes()).to_hex();
    let mut prefixes = Vec::with_capacity(2);
    if kind == "workflow" {
        prefixes.push(format!("system/dispatch/{hash}"));
    } else if !operation_id.is_empty()
        && operation_id.len() <= 128
        && operation_id
            .bytes()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == b'-' || ch == b'_')
    {
        prefixes.push(format!("system/hosted-ai/{operation_id}"));
    }
    if finalized {
        prefixes.push(format!("system/quota/{hash}"));
    }
    prefixes
}

/// Return the number of operations fully cleaned. Each pass has fixed row/object
/// budgets and resumes from retained markers. Unknown operations retain billing
/// evidence and reservations even after their private input has expired.
pub async fn cleanup(state: &AppState, scope: Option<Scope<'_>>) -> Result<u64, ApiError> {
    let store = state.meta_bucket.as_generic();
    cleanup_in(
        &state.db,
        store.as_ref(),
        scope,
        chrono::Utc::now().timestamp_millis(),
    )
    .await
}

async fn cleanup_in<C: ConnectionTrait>(
    db: &C,
    store: &dyn ObjectStore,
    scope: Option<Scope<'_>>,
    now: i64,
) -> Result<u64, ApiError> {
    let filter = scope
        .as_ref()
        .map(|scope| format!(r#" AND "{}" = $3"#, scope.column()))
        .unwrap_or_default();
    // One index range per status side: `status != 'finalized'` inside an OR made the
    // planner walk every operation (7.7 DPU per pass on DSQL against 0.6 split).
    let due = |status: &str, deadline: &str| {
        format!(
            r#"SELECT id,status,kind,deadline FROM (SELECT id,status,kind,deadline FROM "QuotaOperation" WHERE status {status} AND "payloadsDeletedAt" IS NULL AND deadline < {deadline}{filter} ORDER BY deadline LIMIT {MAX_OPERATIONS}) AS d"#
        )
    };
    let sql = format!(
        r#"SELECT id,status,kind,deadline FROM ({} UNION ALL {} UNION ALL {}) AS due ORDER BY deadline LIMIT {MAX_OPERATIONS}"#,
        due(
            "= 'finalized'",
            r#"$1 AND (kind != 'workflow' OR "createdAt" < $2)"#
        ),
        due("< 'finalized'", "$2"),
        due("> 'finalized'", "$2"),
    );
    let mut values = vec![
        (now - READER_GRACE_MS).into(),
        (now - UNKNOWN_INPUT_RETENTION_MS).into(),
    ];
    if let Some(scope) = scope {
        values.push(scope.value().into());
    }
    let rows = db
        .query_all_raw(Statement::from_sql_and_values(
            db.get_database_backend(),
            sql,
            values,
        ))
        .await?;
    let oldest = rows
        .first()
        .map(|row| row.try_get::<i64>("", "deadline"))
        .transpose()?;
    let operations = rows
        .into_iter()
        .map(|row| {
            Ok((
                row.try_get::<String>("", "id")?,
                row.try_get::<String>("", "kind")?,
                row.try_get::<String>("", "status")? == "finalized",
            ))
        })
        .collect::<Result<Vec<_>, sea_orm::DbErr>>()?;
    let selected = operations.len();
    let until = Instant::now() + PASS_BUDGET;
    let pending = stream::iter(operations)
        .map(|(id, kind, finalized)| async move {
            let done = clean_operation(store, &id, &kind, finalized, until).await?;
            Ok::<_, ApiError>(done.then_some((id, finalized)))
        })
        .buffer_unordered(CLEANUP_CONCURRENCY);
    futures_util::pin_mut!(pending);

    // Keep progress on other operations if a prefix fails or the pass times out.
    let mut settled = Vec::new();
    let mut unsettled = Vec::new();
    let mut failure = None;
    while let Ok(Some(result)) = timeout_at(until, pending.next()).await {
        match result {
            Ok(Some((id, true))) => settled.push(id),
            Ok(Some((id, false))) => unsettled.push(id),
            Ok(None) => {}
            Err(error) => failure = Some(error),
        }
    }
    let completed = mark_cleaned(db, settled, true, now).await?
        + mark_cleaned(db, unsettled, false, now).await?;
    if scope.is_none()
        && let Some(oldest) = oldest
    {
        tracing::info!(target: "quota_cleanup", selected, completed,
            oldest_deadline_age_seconds = now.saturating_sub(oldest) / 1000,
            "Quota payload cleanup");
    }
    if let Some(error) = failure {
        return Err(error);
    }
    Ok(completed)
}

async fn mark_cleaned<C: ConnectionTrait>(
    db: &C,
    ids: Vec<String>,
    finalized: bool,
    now: i64,
) -> Result<u64, sea_orm::DbErr> {
    if ids.is_empty() {
        return Ok(0);
    }
    // A concurrent settlement resets the marker. An input-only pass must never
    // overwrite that reset and strand the newly eligible receipt.
    let comparison = if finalized { "=" } else { "!=" };
    let slots = crate::rolling_usage::placeholders(2, ids.len());
    let sql = format!(
        r#"UPDATE "QuotaOperation" SET "payloadsDeletedAt" = $1
        WHERE id IN ({slots}) AND "payloadsDeletedAt" IS NULL AND status {comparison} 'finalized'"#
    );
    let mut values = vec![sea_orm::Value::from(now)];
    values.extend(ids.into_iter().map(sea_orm::Value::from));
    Ok(db
        .execute_raw(Statement::from_sql_and_values(
            db.get_database_backend(),
            sql,
            values,
        ))
        .await?
        .rows_affected())
}

async fn clean_operation(
    store: &dyn ObjectStore,
    id: &str,
    kind: &str,
    finalized: bool,
    until: Instant,
) -> Result<bool, ApiError> {
    // Workflow receipts have one known key. Hosted operations can have several
    // usage records, and dispatch inputs have per-attempt keys.
    let workflow_receipt = finalized && kind == "workflow";
    for prefix in private_prefixes(id, kind, finalized && !workflow_receipt) {
        let deadline = until.min(Instant::now() + PREFIX_TIMEOUT);
        match timeout_at(deadline, cleanup_prefix(store, &prefix)).await {
            Ok(Err(error)) => return Err(error),
            Ok(Ok(true)) => {}
            _ => return Ok(false),
        }
    }
    if workflow_receipt {
        let path = crate::quota::receipt_path(id);
        match timeout_at(
            until.min(Instant::now() + PREFIX_TIMEOUT),
            store.delete(&path),
        )
        .await
        {
            Ok(Ok(()) | Err(flow_like_storage::object_store::Error::NotFound { .. })) => {}
            Ok(Err(error)) => return Err(error.into()),
            Err(_) => return Ok(false),
        }
    }
    Ok(true)
}

async fn cleanup_prefix(store: &dyn ObjectStore, prefix: &str) -> Result<bool, ApiError> {
    let boundary = format!("{prefix}/");
    let entries = store
        .list(Some(&Path::from(prefix)))
        .try_filter(move |entry| {
            futures_util::future::ready(entry.location.as_ref().starts_with(&boundary))
        })
        .take(MAX_OBJECTS + 1)
        .try_collect::<Vec<_>>()
        .await?;
    let done = entries.len() <= MAX_OBJECTS;
    store
        .delete_stream(
            stream::iter(
                entries
                    .into_iter()
                    .take(MAX_OBJECTS)
                    .map(|entry| Ok(entry.location)),
            )
            .boxed(),
        )
        .try_for_each(|_| async { Ok(()) })
        .await?;
    Ok(done)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn passes_are_bounded_and_resume_with_the_oldest_remaining_operation() {
        let db = sea_orm::Database::connect("sqlite::memory:").await.unwrap();
        db.execute_unprepared(r#"CREATE TABLE "QuotaOperation" (
            id TEXT PRIMARY KEY, status TEXT, kind TEXT, "createdAt" BIGINT, deadline BIGINT, "payloadsDeletedAt" BIGINT, "payerId" TEXT);
            WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<101)
            INSERT INTO "QuotaOperation" SELECT 'op'||i, 'finalized','workflow',0,i,NULL,'owner' FROM n;
            INSERT INTO "QuotaOperation" VALUES ('recent','finalized','workflow',172800000,1,NULL,'owner'),
                ('other','finalized','hosted_ai',0,1,NULL,'other');"#).await.unwrap();
        let store = flow_like_storage::object_store::memory::InMemory::new();
        let last = crate::quota::receipt_path("op101");
        store.put(&last, vec![1u8].into()).await.unwrap();
        let scope = Some(Scope::Payer("owner"));
        let now = 172_800_000;
        assert_eq!(cleanup_in(&db, &store, scope, now).await.unwrap(), 100);
        assert!(store.head(&last).await.is_ok());
        assert_eq!(cleanup_in(&db, &store, scope, now).await.unwrap(), 1);
        assert!(store.head(&last).await.is_err());
        assert_eq!(cleanup_in(&db, &store, scope, now).await.unwrap(), 0);
        assert_eq!(cleanup_in(&db, &store, None, now).await.unwrap(), 1);
    }

    #[tokio::test]
    async fn input_only_cleanup_cannot_mark_a_concurrently_finalized_receipt() {
        let db = sea_orm::Database::connect("sqlite::memory:").await.unwrap();
        db.execute_unprepared(r#"CREATE TABLE "QuotaOperation" (id TEXT PRIMARY KEY, status TEXT, "payloadsDeletedAt" BIGINT);
            INSERT INTO "QuotaOperation" VALUES ('unknown','unknown',NULL), ('settled','finalized',NULL), ('done','finalized',1)"#).await.unwrap();
        assert_eq!(
            mark_cleaned(&db, vec!["unknown".into(), "settled".into()], false, 10)
                .await
                .unwrap(),
            1
        );
        assert_eq!(
            mark_cleaned(&db, vec!["done".into(), "settled".into()], true, 11)
                .await
                .unwrap(),
            1
        );
        assert_eq!(
            mark_cleaned(&db, vec!["settled".into()], true, 12)
                .await
                .unwrap(),
            0
        );
    }

    #[tokio::test]
    async fn workflow_receipt_deletion_is_idempotent_and_requires_settlement() {
        let store = flow_like_storage::object_store::memory::InMemory::new();
        let receipt = crate::quota::receipt_path("operation");
        store.put(&receipt, vec![1u8].into()).await.unwrap();
        let until = Instant::now() + PASS_BUDGET;
        assert!(
            clean_operation(&store, "operation", "workflow", false, until)
                .await
                .unwrap()
        );
        assert!(store.head(&receipt).await.is_ok());
        for _ in 0..2 {
            assert!(
                clean_operation(&store, "operation", "workflow", true, until)
                    .await
                    .unwrap()
            );
            assert!(store.head(&receipt).await.is_err());
        }
    }

    #[tokio::test]
    async fn private_cleanup_is_bounded_and_does_not_cross_an_operation_boundary() {
        use flow_like_storage::object_store::{ObjectStoreExt, memory::InMemory};
        let store = InMemory::new();
        for i in 0..=MAX_OBJECTS {
            store
                .put(
                    &Path::from(format!("system/hosted-ai/op/{i:08}")),
                    vec![0u8].into(),
                )
                .await
                .unwrap();
        }
        let sibling = Path::from("system/hosted-ai/op-other/request.json");
        store.put(&sibling, vec![1u8].into()).await.unwrap();
        assert!(!cleanup_prefix(&store, "system/hosted-ai/op").await.unwrap());
        assert_eq!(
            store
                .list(Some(&Path::from("system/hosted-ai/op")))
                .try_collect::<Vec<_>>()
                .await
                .unwrap()
                .len(),
            1
        );
        assert!(cleanup_prefix(&store, "system/hosted-ai/op").await.unwrap());
        assert!(store.head(&sibling).await.is_ok());
    }

    #[test]
    fn only_finalized_operations_lose_their_billing_receipt() {
        let workflow_finalized = private_prefixes("operation_1", "workflow", true);
        assert!(
            workflow_finalized
                .iter()
                .any(|p| p.starts_with("system/quota/"))
        );
        assert!(
            workflow_finalized
                .iter()
                .any(|p| p.starts_with("system/dispatch/"))
        );
        assert!(
            !workflow_finalized
                .iter()
                .any(|p| p.starts_with("system/hosted-ai/"))
        );

        let hosted_active = private_prefixes("operation_1", "hosted_ai", false);
        assert!(!hosted_active.iter().any(|p| p.starts_with("system/quota/")));
        assert!(
            !hosted_active
                .iter()
                .any(|p| p.starts_with("system/dispatch/"))
        );
        assert!(
            hosted_active
                .iter()
                .any(|p| p.starts_with("system/hosted-ai/"))
        );

        assert!(
            !private_prefixes("../other", "hosted_ai", false)
                .iter()
                .any(|p| p.starts_with("system/hosted-ai/"))
        );
    }
}
