//! Physical Lambda attempts are tracked independently of customer runtime quotas.
//! Measured list-price estimates, AWS REPORT durations and invoice allocations
//! remain distinguishable, and a later estimate cannot overwrite billed evidence.
use crate::{
    db::{DbDialect, RetryPolicy, coordination::coordinate, retry_transaction},
    error::ApiError,
};
use chrono::{DateTime, Utc};
use flow_like_types::tokio::sync::{Mutex, OwnedMutexGuard};
use sea_orm::{ConnectionTrait, DatabaseConnection, DatabaseTransaction, Statement};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::Arc;

flow_like_types::tokio::task_local! { pub static CURRENT_ATTEMPT: Arc<AttemptContext>; }
pub const RATE_VERSION: &str = "aws-lambda-reference-2026-09";

pub struct AttemptContext {
    pub report: AttemptReport,
    pub dialect: DbDialect,
    pub admitted: Arc<Mutex<Option<AttemptReport>>>,
}

impl AttemptContext {
    pub fn new(report: AttemptReport, dialect: DbDialect) -> Self {
        Self {
            report,
            dialect,
            admitted: Arc::new(Mutex::new(None)),
        }
    }
}

/// The current request's attempt, held until its association commits. A
/// request associates its attempt with one operation only.
pub(crate) struct AttemptClaim {
    template: AttemptReport,
    dialect: DbDialect,
    admitted: OwnedMutexGuard<Option<AttemptReport>>,
}

impl AttemptClaim {
    pub(crate) async fn current() -> Option<Self> {
        let context = CURRENT_ATTEMPT.try_with(Clone::clone).ok()?;
        let admitted = context.admitted.clone().lock_owned().await;
        admitted.is_none().then(|| Self {
            template: context.report.clone(),
            dialect: context.dialect,
            admitted,
        })
    }

    pub(crate) fn report(
        &self,
        operation_id: &str,
        payer_id: &str,
        role: &str,
        cost_class: &str,
    ) -> AttemptReport {
        AttemptReport {
            operation_id: Some(operation_id.into()),
            payer_id: Some(payer_id.into()),
            role: role.into(),
            cost_class: cost_class.into(),
            ..self.template.clone()
        }
    }

    /// Call after the transaction that wrote `report` committed.
    pub(crate) fn confirm(mut self, report: AttemptReport) {
        *self.admitted = Some(report);
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AttemptReport {
    pub function_name: String,
    pub request_id: String,
    pub operation_id: Option<String>,
    pub payer_id: Option<String>,
    pub role: String,
    pub cost_class: String,
    pub memory_mb: i32,
    pub architecture: String,
    pub region: String,
    pub measured_duration_ms: Option<i64>,
    pub billed_duration_ms: Option<i64>,
    pub cost_micro_usd: Option<i64>,
    pub evidence: String,
    pub rate_version: String,
    pub status: String,
    pub started_at: DateTime<Utc>,
    pub revision: String,
}
fn sql(query: &str, values: Vec<sea_orm::Value>) -> Statement {
    Statement::from_sql_and_values(sea_orm::DatabaseBackend::Postgres, query, values)
}
pub fn attempt_id(function: &str, request: &str) -> String {
    blake3::hash(format!("{function}\0{request}").as_bytes())
        .to_hex()
        .to_string()
}

pub fn estimate_cost_micro_usd(
    duration_ms: i64,
    memory_mb: i32,
    architecture: &str,
) -> Result<i64, ApiError> {
    if duration_ms < 0 || !(128..=10240).contains(&memory_mb) {
        return Err(ApiError::bad_request("Invalid Lambda resource usage"));
    }
    let nano_per_gb_second = match architecture {
        "arm64" | "aarch64" => 13_334_i128,
        "x86_64" => 16_667_i128,
        _ => return Err(ApiError::bad_request("Unknown Lambda architecture")),
    };
    let duration_nanos =
        i128::from(duration_ms) * i128::from(memory_mb) * nano_per_gb_second / 1_024_000;
    i64::try_from((duration_nanos + 200 + 999) / 1000)
        .map_err(|_| ApiError::bad_request("Compute cost overflow"))
}

#[derive(Clone)]
struct PreparedAttempt {
    id: String,
    rank: i32,
    cost: Option<i64>,
    payload: String,
    report: AttemptReport,
}

fn prepare(report: AttemptReport) -> Result<PreparedAttempt, ApiError> {
    let rank = match report.evidence.as_str() {
        "measured_estimate" => 0,
        "aws_report_estimate" => 1,
        "invoice_reconciled" => 2,
        _ => return Err(ApiError::bad_request("Unknown compute evidence")),
    };
    if report.function_name.is_empty()
        || report.request_id.is_empty()
        || report.revision.is_empty()
        || report.request_id.len() > 256
        || report.function_name.len() > 2048
        || report.revision.len() > 256
    {
        return Err(ApiError::bad_request("Invalid compute attempt identity"));
    }
    if !matches!(
        report.cost_class.as_str(),
        "workflow_compute" | "ai_serving" | "cloud_orchestration" | "overhead"
    ) {
        return Err(ApiError::bad_request("Invalid compute allocation"));
    }
    if report.measured_duration_ms.is_some_and(|v| v < 0)
        || report.billed_duration_ms.is_some_and(|v| v < 0)
        || report.cost_micro_usd.is_some_and(|v| v < 0)
    {
        return Err(ApiError::bad_request("Compute usage cannot be negative"));
    }
    estimate_cost_micro_usd(0, report.memory_mb, &report.architecture)?;
    if !matches!(
        report.status.as_str(),
        "started"
            | "completed"
            | "server_error"
            | "response_error"
            | "failed"
            | "cancelled"
            | "timeout"
            | "unknown"
    ) {
        return Err(ApiError::bad_request("Invalid compute attempt status"));
    }
    if rank == 1 && report.billed_duration_ms.is_none() {
        return Err(ApiError::bad_request(
            "AWS REPORT evidence requires billed duration",
        ));
    }
    if rank == 2 && report.cost_micro_usd.is_none() {
        return Err(ApiError::bad_request(
            "Invoice evidence requires allocated cost",
        ));
    }
    let cost = if rank == 2 {
        report.cost_micro_usd
    } else {
        report
            .billed_duration_ms
            .or(report.measured_duration_ms)
            .map(|duration| {
                estimate_cost_micro_usd(duration, report.memory_mb, &report.architecture)
            })
            .transpose()?
    };
    Ok(PreparedAttempt {
        id: attempt_id(&report.function_name, &report.request_id),
        rank,
        cost,
        payload: serde_json::to_string(&report)?,
        report,
    })
}

async fn write(txn: &DatabaseTransaction, attempt: PreparedAttempt) -> Result<(), ApiError> {
    coordinate(txn, "compute-attempt", &[&attempt.id]).await?;
    write_locked(txn, attempt).await
}

async fn write_locked(txn: &DatabaseTransaction, attempt: PreparedAttempt) -> Result<(), ApiError> {
    let PreparedAttempt {
        id,
        rank,
        cost,
        payload,
        report,
    } = attempt;
    let revision_id = format!("{id}:{}", report.revision);
    // New evidence needs no read-before-insert. The revision and attempt commit
    // together; a duplicate checks its immutable payload before returning.
    let inserted=txn.execute_raw(sql("INSERT INTO \"ComputeAttemptRevision\" (id,\"attemptId\",evidence,payload) VALUES ($1,$2,$3,$4) ON CONFLICT (id) DO NOTHING",vec![revision_id.clone().into(),id.clone().into(),report.evidence.clone().into(),payload.clone().into()])).await?;
    if inserted.rows_affected() == 0 {
        let old = txn
            .query_one_raw(sql(
                "SELECT payload FROM \"ComputeAttemptRevision\" WHERE id=$1",
                vec![revision_id.into()],
            ))
            .await?
            .ok_or_else(|| {
                ApiError::conflict("Compute revision disappeared before verification")
            })?;
        if old.try_get::<String>("", "payload")? != payload {
            return Err(ApiError::conflict(
                "Compute revision already has different evidence",
            ));
        }
        return Ok(());
    }
    txn.execute_raw(sql("INSERT INTO \"ComputeAttempt\" (id,\"functionName\",\"requestId\",\"operationId\",\"payerId\",role,\"costClass\",\"memoryMb\",architecture,region,\"measuredDurationMs\",\"billedDurationMs\",\"costMicroUsd\",\"evidenceRank\",evidence,\"rateVersion\",status,\"startedAt\",\"updatedAt\") VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17,$18,now()) ON CONFLICT (id) DO UPDATE SET \"operationId\"=COALESCE(\"ComputeAttempt\".\"operationId\",EXCLUDED.\"operationId\"),\"payerId\"=COALESCE(\"ComputeAttempt\".\"payerId\",EXCLUDED.\"payerId\"),\"measuredDurationMs\"=COALESCE(EXCLUDED.\"measuredDurationMs\",\"ComputeAttempt\".\"measuredDurationMs\"),\"billedDurationMs\"=COALESCE(EXCLUDED.\"billedDurationMs\",\"ComputeAttempt\".\"billedDurationMs\"),\"costMicroUsd\"=EXCLUDED.\"costMicroUsd\",\"evidenceRank\"=EXCLUDED.\"evidenceRank\",evidence=EXCLUDED.evidence,\"rateVersion\"=EXCLUDED.\"rateVersion\",status=EXCLUDED.status,\"updatedAt\"=now() WHERE \"ComputeAttempt\".\"evidenceRank\"<=EXCLUDED.\"evidenceRank\"",vec![id.into(),report.function_name.into(),report.request_id.into(),report.operation_id.into(),report.payer_id.into(),report.role.into(),report.cost_class.into(),report.memory_mb.into(),report.architecture.into(),report.region.into(),report.measured_duration_ms.into(),report.billed_duration_ms.into(),cost.into(),rank.into(),report.evidence.into(),report.rate_version.into(),report.status.into(),report.started_at.fixed_offset().into()])).await?;
    Ok(())
}

/// Only trusted server callbacks and maintenance reconciliation call this routine.
/// No inferred amount is inserted into the public quota counters.
pub async fn record(
    db: &DatabaseConnection,
    dialect: DbDialect,
    report: AttemptReport,
) -> Result<String, ApiError> {
    let attempt = prepare(report)?;
    let id = attempt.id.clone();
    retry_transaction(db, dialect, None, &RetryPolicy::idempotent(), move |txn| {
        Box::pin(write(txn, attempt.clone()))
    })
    .await?;
    Ok(id)
}

/// Maximum attempts committed per transaction during batch reconciliation.
const RECONCILE_TXN_CHUNK: usize = 25;

/// Records a batch of compute attempts in chunked transactions instead of opening
/// one transaction per attempt.
pub async fn record_batch(
    db: &DatabaseConnection,
    dialect: DbDialect,
    reports: Vec<AttemptReport>,
) -> Result<Vec<String>, ApiError> {
    if reports.is_empty() {
        return Ok(Vec::new());
    }
    let prepared: Vec<PreparedAttempt> = reports
        .into_iter()
        .map(prepare)
        .collect::<Result<Vec<_>, _>>()?;
    let ids: Vec<String> = prepared.iter().map(|attempt| attempt.id.clone()).collect();
    for chunk in prepared.chunks(RECONCILE_TXN_CHUNK) {
        let batch = chunk.to_vec();
        retry_transaction(db, dialect, None, &RetryPolicy::idempotent(), move |txn| {
            let batch = batch.clone();
            Box::pin(async move {
                // One lock per attempt, the key `write` takes, in sorted order so two batches
                // that share attempts cannot wait on each other.
                let mut lock_keys: Vec<&str> =
                    batch.iter().map(|attempt| attempt.id.as_str()).collect();
                lock_keys.sort_unstable();
                lock_keys.dedup();
                for key in lock_keys {
                    coordinate(txn, "compute-attempt", &[key]).await?;
                }
                for attempt in batch {
                    write_locked(txn, attempt).await?;
                }
                Ok::<(), ApiError>(())
            })
        })
        .await?;
    }
    Ok(ids)
}

/// Invoice evidence arrives after its month closes, so an attempt must outlive the month it
/// ran in plus the invoice's settling time.
const DEFAULT_COMPUTE_ATTEMPT_RETENTION_DAYS: i64 = 90;
const PRUNE_CHUNK: i64 = 200;
const PRUNE_MAX_CHUNKS: usize = 25;

fn compute_attempt_retention_days() -> Option<i64> {
    match std::env::var("COMPUTE_ATTEMPT_RETENTION_DAYS")
        .ok()
        .and_then(|v| v.trim().parse::<i64>().ok())
    {
        Some(0) => None,
        Some(days) if days > 0 => Some(days),
        _ => Some(DEFAULT_COMPUTE_ATTEMPT_RETENTION_DAYS),
    }
}

/// Removes `ComputeAttempt` and `ComputeAttemptRevision` rows older than
/// `COMPUTE_ATTEMPT_RETENTION_DAYS` (default 90; 0 disables) in bounded chunks.
pub async fn prune_expired(db: &DatabaseConnection, dialect: DbDialect) -> Result<u64, ApiError> {
    let Some(days) = compute_attempt_retention_days() else {
        return Ok(0);
    };
    let cutoff = (chrono::Utc::now() - chrono::Duration::days(days)).fixed_offset();
    let mut deleted = 0u64;
    for _ in 0..PRUNE_MAX_CHUNKS {
        let rows = db
            .query_all_raw(sql(
                r#"SELECT id FROM "ComputeAttempt" WHERE "startedAt" < $1 ORDER BY "startedAt" ASC, id ASC LIMIT $2"#,
                vec![cutoff.into(), PRUNE_CHUNK.into()],
            ))
            .await?;
        if rows.is_empty() {
            break;
        }
        let ids: Vec<String> = rows
            .into_iter()
            .map(|r| r.try_get("", "id"))
            .collect::<Result<_, _>>()?;
        let count = ids.len();
        let removed = retry_transaction(db, dialect, None, &RetryPolicy::idempotent(), move |txn| {
            let ids = ids.clone();
            Box::pin(async move {
                let placeholders = crate::rolling_usage::placeholders(1, ids.len());
                let rev_values: Vec<sea_orm::Value> =
                    ids.iter().cloned().map(Into::into).collect();
                txn.execute_raw(sql(
                    &format!(
                        r#"DELETE FROM "ComputeAttemptRevision" WHERE "attemptId" IN ({placeholders})"#
                    ),
                    rev_values,
                ))
                .await?;
                let attempt_values: Vec<sea_orm::Value> =
                    ids.into_iter().map(Into::into).collect();
                let res = txn
                    .execute_raw(sql(
                        &format!(r#"DELETE FROM "ComputeAttempt" WHERE id IN ({placeholders})"#),
                        attempt_values,
                    ))
                    .await?;
                Ok::<_, sea_orm::DbErr>(res.rows_affected())
            })
        })
        .await?;
        deleted += removed;
        if (count as i64) < PRUNE_CHUNK {
            break;
        }
    }
    Ok(deleted)
}

/// Writes `report` inside the caller's transaction, so it commits or rolls back
/// with the operation it belongs to.
pub(crate) async fn record_in(
    txn: &DatabaseTransaction,
    report: AttemptReport,
) -> Result<(), ApiError> {
    write(txn, prepare(report)?).await
}

/// [`record_in`] for evidence that rides along with another write: in a savepoint of `txn`,
/// so a refused report is undone alone and the caller's write still commits. `Some(false)`
/// when the report was refused, `None` without one. `Err` is a conflict that reruns `txn`.
pub(crate) async fn record_in_savepoint(
    txn: &DatabaseTransaction,
    report: Option<AttemptReport>,
) -> Result<Option<bool>, ApiError> {
    let Some(report) = report else {
        return Ok(None);
    };
    let operation_id = report.operation_id.clone();
    match crate::db::savepoint(txn, |sp| Box::pin(record_in(sp, report))).await? {
        Ok(()) => Ok(Some(true)),
        Err(error) => {
            tracing::warn!(operation_id = ?operation_id, error = %error, "Failed to record bundled compute evidence");
            Ok(Some(false))
        }
    }
}

/// Routes call this after resolving the operation and payer on the server.
pub async fn associate_current(
    db: &DatabaseConnection,
    operation_id: &str,
    payer_id: &str,
    role: &str,
    cost_class: &str,
) -> Result<(), ApiError> {
    let Some(claim) = AttemptClaim::current().await else {
        return Ok(());
    };
    let report = claim.report(operation_id, payer_id, role, cost_class);
    record(db, claim.dialect, report.clone()).await?;
    claim.confirm(report);
    Ok(())
}

pub async fn pending(
    db: &DatabaseConnection,
    cursor: Option<String>,
    limit: u64,
) -> Result<Value, ApiError> {
    let limit = limit.clamp(1, 100);
    let rows=db.query_all_raw(sql("SELECT id,\"functionName\",\"requestId\",\"operationId\",\"payerId\",role,\"costClass\",\"memoryMb\",architecture,region,\"measuredDurationMs\",status,\"startedAt\" FROM \"ComputeAttempt\" WHERE \"evidenceRank\"=0 AND ($1::text IS NULL OR id>$1) ORDER BY id LIMIT $2",vec![cursor.into(),(limit as i64 + 1).into()])).await?;
    let has_more = rows.len() > limit as usize;
    let mut items = Vec::new();
    for row in rows.into_iter().take(limit as usize) {
        items.push(serde_json::json!({
            "id":row.try_get::<String>("","id")?,
            "functionName":row.try_get::<String>("","functionName")?,
            "requestId":row.try_get::<String>("","requestId")?,
            "operationId":row.try_get::<Option<String>>("","operationId")?,
            "payerId":row.try_get::<Option<String>>("","payerId")?,
            "role":row.try_get::<String>("","role")?,
            "costClass":row.try_get::<String>("","costClass")?,
            "memoryMb":row.try_get::<i32>("","memoryMb")?,
            "architecture":row.try_get::<String>("","architecture")?,
            "region":row.try_get::<String>("","region")?,
            "measuredDurationMs":row.try_get::<Option<i64>>("","measuredDurationMs")?,
            "status":row.try_get::<String>("","status")?,
            "startedAt":row.try_get::<chrono::DateTime<chrono::FixedOffset>>("","startedAt")?
        }));
    }
    let next_cursor = has_more
        .then(|| {
            items
                .last()
                .and_then(|item| item["id"].as_str())
                .map(str::to_owned)
        })
        .flatten();
    Ok(serde_json::json!({"items":items,"nextCursor":next_cursor}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::future::join_all;
    use sea_orm::{ConnectOptions, Database};

    async fn execute(db: &DatabaseConnection, query: &str) {
        db.execute_raw(sql(query, vec![])).await.unwrap();
    }

    #[flow_like_types::tokio::test]
    #[ignore = "requires FLOW_LIKE_COMPUTE_TEST_DATABASE_URL pointing to an empty disposable PostgreSQL database"]
    async fn revisions_are_atomic_idempotent_and_preserve_billed_evidence() {
        let url = std::env::var("FLOW_LIKE_COMPUTE_TEST_DATABASE_URL").unwrap();
        let mut options = ConnectOptions::new(url);
        options.max_connections(8).min_connections(1);
        let db = Database::connect(options).await.unwrap();
        execute(&db, r#"CREATE TABLE "MutationLock" (id BIGINT PRIMARY KEY, owner TEXT, "expiresAt" TIMESTAMPTZ(3), "updatedAt" TIMESTAMPTZ(3) NOT NULL DEFAULT now())"#).await;
        for query in
            include_str!("../prisma/migrations/20260913120005_compute_attempts/migration.sql")
                .split(';')
                .filter(|query| !query.trim().is_empty())
        {
            execute(&db, query).await;
        }
        let report = AttemptReport {
            function_name: "compute-regression".into(),
            request_id: "request".into(),
            operation_id: Some("operation".into()),
            payer_id: Some("payer".into()),
            role: "workflow_api".into(),
            cost_class: "workflow_compute".into(),
            memory_mb: 2048,
            architecture: "x86_64".into(),
            region: "eu-central-1".into(),
            measured_duration_ms: Some(1_000),
            billed_duration_ms: None,
            cost_micro_usd: None,
            evidence: "measured_estimate".into(),
            rate_version: RATE_VERSION.into(),
            status: "completed".into(),
            started_at: Utc::now(),
            revision: "measured".into(),
        };
        let id = attempt_id(&report.function_name, &report.request_id);
        let results =
            join_all((0..8).map(|_| record(&db, DbDialect::Postgres, report.clone()))).await;
        assert!(
            results
                .iter()
                .all(|result| result.as_ref().is_ok_and(|stored| stored == &id)),
            "{results:?}"
        );
        let count = db
            .query_one_raw(sql(
                r#"SELECT COUNT(*) AS count FROM "ComputeAttemptRevision""#,
                vec![],
            ))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(count.try_get::<i64>("", "count").unwrap(), 1);

        let mut billed = report.clone();
        billed.billed_duration_ms = Some(1_100);
        billed.evidence = "aws_report_estimate".into();
        billed.revision = "billed".into();
        record(&db, DbDialect::Postgres, billed.clone())
            .await
            .unwrap();
        let mut invoice = billed;
        invoice.evidence = "invoice_reconciled".into();
        invoice.cost_micro_usd = Some(22);
        invoice.revision = "invoice".into();
        record(&db, DbDialect::Postgres, invoice.clone())
            .await
            .unwrap();
        let results = join_all((0..8).map(|number| {
            let mut late = report.clone();
            late.revision = format!("late-{number}");
            late.measured_duration_ms = Some(500);
            record(&db, DbDialect::Postgres, late)
        }))
        .await;
        assert!(results.iter().all(Result::is_ok), "{results:?}");
        invoice.cost_micro_usd = Some(999);
        assert!(record(&db, DbDialect::Postgres, invoice).await.is_err());
        let row = db.query_one_raw(sql(r#"SELECT "evidenceRank", "costMicroUsd", "billedDurationMs" FROM "ComputeAttempt" WHERE id=$1"#, vec![id.into()])).await.unwrap().unwrap();
        assert_eq!(row.try_get::<i32>("", "evidenceRank").unwrap(), 2);
        assert_eq!(row.try_get::<i64>("", "costMicroUsd").unwrap(), 22);
        assert_eq!(row.try_get::<i64>("", "billedDurationMs").unwrap(), 1_100);

        // An attempt-row failure must roll back the revision inserted before it.
        execute(&db, r#"ALTER TABLE "ComputeAttempt" ADD CONSTRAINT test_attempt_failure CHECK ("requestId" <> 'rejected')"#).await;
        let mut rejected = report;
        rejected.request_id = "rejected".into();
        let rejected_id = attempt_id(&rejected.function_name, &rejected.request_id);
        assert!(record(&db, DbDialect::Postgres, rejected).await.is_err());
        assert!(
            db.query_one_raw(sql(
                r#"SELECT id FROM "ComputeAttemptRevision" WHERE "attemptId"=$1"#,
                vec![rejected_id.into()]
            ))
            .await
            .unwrap()
            .is_none()
        );
        db.close().await.unwrap();
    }

    fn measured(request_id: &str) -> AttemptReport {
        AttemptReport {
            function_name: "executor".into(),
            request_id: request_id.into(),
            operation_id: Some("run".into()),
            payer_id: Some("payer".into()),
            role: "executor".into(),
            cost_class: "workflow_compute".into(),
            memory_mb: 2048,
            architecture: "arm64".into(),
            region: "eu-west-1".into(),
            measured_duration_ms: Some(812),
            billed_duration_ms: None,
            cost_micro_usd: None,
            evidence: "measured_estimate".into(),
            rate_version: RATE_VERSION.into(),
            status: "completed".into(),
            started_at: Utc::now(),
            revision: "executor-finished".into(),
        }
    }

    #[flow_like_types::tokio::test]
    async fn refused_evidence_is_undone_alone_and_the_transaction_commits() {
        use sea_orm::TransactionTrait;
        let mut options = ConnectOptions::new("sqlite::memory:");
        options.max_connections(1);
        let db = Database::connect(options).await.unwrap();
        db.execute_unprepared("CREATE TABLE settled (id TEXT PRIMARY KEY)")
            .await
            .unwrap();
        let mut invalid = measured("invalid");
        invalid.evidence = "guess".into();
        let txn = db.begin().await.unwrap();
        txn.execute_unprepared("INSERT INTO settled VALUES ('quota')")
            .await
            .unwrap();
        assert_eq!(record_in_savepoint(&txn, None).await.unwrap(), None);
        assert_eq!(
            record_in_savepoint(&txn, Some(invalid)).await.unwrap(),
            Some(false)
        );
        // No evidence tables here: the write itself fails inside its savepoint.
        assert_eq!(
            record_in_savepoint(&txn, Some(measured("request")))
                .await
                .unwrap(),
            Some(false)
        );
        txn.execute_unprepared("INSERT INTO settled VALUES ('after')")
            .await
            .expect("the transaction is still usable");
        txn.commit().await.unwrap();
        let settled = db
            .query_one_raw(Statement::from_string(
                sea_orm::DatabaseBackend::Sqlite,
                "SELECT COUNT(*) AS n FROM settled",
            ))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(settled.try_get::<i64>("", "n").unwrap(), 2);
    }

    #[test]
    fn lambda_legs_have_separate_reference_estimates() {
        assert_eq!(estimate_cost_micro_usd(1000, 2048, "x86_64").unwrap(), 34);
        assert_eq!(estimate_cost_micro_usd(1000, 1280, "arm64").unwrap(), 17);
        assert!(estimate_cost_micro_usd(-1, 1280, "arm64").is_err());
        assert_ne!(
            attempt_id("api", "request"),
            attempt_id("executor", "request")
        );
    }
}
