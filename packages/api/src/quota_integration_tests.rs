//! Run with FLOW_LIKE_QUOTA_TEST_DATABASE_URL pointing to a disposable PostgreSQL database.
//! Each run uses its own schema so repeated and concurrent checks remain independent.
use crate::db::DbDialect;
use crate::quota::{QuotaAmounts, flag_stale, recover_unstarted_releases, settle_with_db};
use flow_like_types::tokio;
use futures::future::join_all;
use sea_orm::{
    ConnectOptions, ConnectionTrait, Database, DatabaseBackend, DatabaseConnection, Statement,
    TransactionTrait,
};
use serde_json::json;
use std::sync::Arc;

async fn execute(db: &DatabaseConnection, sql: &str) {
    db.execute_raw(Statement::from_string(DatabaseBackend::Postgres, sql))
        .await
        .unwrap();
}

pub(crate) async fn fixture() -> DatabaseConnection {
    let url = std::env::var("FLOW_LIKE_QUOTA_TEST_DATABASE_URL")
        .expect("Use a disposable quota test database");
    let setup = Database::connect(&url).await.unwrap();
    let schema = format!("quota_ui_{}", flow_like_types::create_id());
    execute(&setup, &format!("CREATE SCHEMA {schema}")).await;
    setup.close().await.unwrap();
    let mut options = ConnectOptions::new(url);
    options.set_schema_search_path(schema);
    let db = Database::connect(options).await.unwrap();
    execute(&db, "CREATE TABLE \"MutationLock\" (id BIGINT PRIMARY KEY, \"updatedAt\" TIMESTAMPTZ NOT NULL DEFAULT now())").await;
    for statement in
        include_str!("../prisma/migrations/20260913120001_account_quotas/migration.sql")
            .split(';')
            .filter(|s| !s.trim().is_empty())
    {
        execute(&db, statement).await;
    }
    execute(&db, "CREATE TABLE \"AccountCapacity\" (\"payerId\" TEXT PRIMARY KEY,\"storageBytes\" BIGINT NOT NULL DEFAULT 0,\"reservedStorageBytes\" BIGINT NOT NULL DEFAULT 0,\"projectCount\" BIGINT NOT NULL DEFAULT 0,initialized BOOLEAN NOT NULL DEFAULT true,\"baselineAppId\" TEXT NOT NULL DEFAULT '',\"updatedAt\" TIMESTAMPTZ NOT NULL DEFAULT now())").await;
    execute(&db, "CREATE TABLE \"Notification\" (id TEXT PRIMARY KEY,\"userId\" TEXT NOT NULL,title TEXT NOT NULL,description TEXT,link TEXT,type TEXT,read BOOLEAN,\"createdAt\" TIMESTAMPTZ)").await;
    for statement in
        include_str!("../prisma/migrations/20260913120004_quota_warnings/migration.sql")
            .split(';')
            .filter(|s| !s.trim().is_empty())
    {
        execute(&db, statement).await;
    }
    for statement in
        include_str!("../prisma/migrations/20260913120005_compute_attempts/migration.sql")
            .split(';')
            .filter(|s| !s.trim().is_empty())
    {
        execute(&db, statement).await;
    }
    for statement in
        include_str!("../prisma/migrations/20261105220000_scoped_usage_budgets/migration.sql")
            .split(';')
            .filter(|s| !s.trim().is_empty() && !s.contains("UsageInvocation"))
    {
        execute(&db, statement).await;
    }
    execute(&db, r#"CREATE TABLE "UsageLimitAuditLog" (id TEXT PRIMARY KEY,"appId" TEXT,"userId" TEXT,"actorUserId" TEXT,action TEXT NOT NULL,before JSONB,after JSONB,"createdAt" TIMESTAMPTZ NOT NULL)"#).await;
    db
}

async fn seed(db: &DatabaseConnection, id: &str, status: &str) {
    let zero = serde_json::to_string(&QuotaAmounts::default()).unwrap();
    let reserve = serde_json::to_string(&QuotaAmounts {
        runtime_ms: 1000,
        ai_cost_micros: 500,
        ai_calls: 10,
        cloud_starts: 1,
    })
    .unwrap();
    let now = chrono::Utc::now().timestamp_millis();
    for (sql, values) in [
        (
            "INSERT INTO \"QuotaPeriod\" (id,\"payerId\",\"periodStart\",\"periodEnd\",used,reserved,\"updatedAt\") VALUES ($1,$1,$2,$3,$4,$5,$2)",
            vec![
                id.into(),
                now.into(),
                (now + 86400000).into(),
                zero.clone().into(),
                reserve.clone().into(),
            ],
        ),
        (
            "INSERT INTO \"QuotaAccount\" (\"payerId\",active) VALUES ($1,1)",
            vec![id.into()],
        ),
        (
            "INSERT INTO \"QuotaOperation\" (id,\"payerId\",\"periodId\",\"actorId\",kind,\"fundingClass\",\"executionMode\",status,ceiling,used,reserved,deadline,\"createdAt\",\"updatedAt\") VALUES ($1,$1,$1,'actor','workflow','hosted','realtime',$2,$3,$4,$3,$5,$6,$6)",
            vec![
                id.into(),
                status.into(),
                reserve.into(),
                zero.into(),
                (now - 1000).into(),
                now.into(),
            ],
        ),
    ] {
        db.execute_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            sql,
            values,
        ))
        .await
        .unwrap();
    }
    if status == "running" {
        db.execute_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "UPDATE \"QuotaOperation\" SET \"ownerId\"='worker' WHERE id=$1",
            [id.into()],
        ))
        .await
        .unwrap();
    }
}

async fn counters(db: &DatabaseConnection, id: &str) -> (QuotaAmounts, QuotaAmounts, i64) {
    let row = db.query_one_raw(Statement::from_sql_and_values(DatabaseBackend::Postgres,
        "SELECT p.used,p.reserved,a.active FROM \"QuotaPeriod\" p JOIN \"QuotaAccount\" a ON a.\"payerId\"=p.\"payerId\" WHERE p.id=$1", [id.into()])).await.unwrap().unwrap();
    (
        serde_json::from_str(&row.try_get::<String>("", "used").unwrap()).unwrap(),
        serde_json::from_str(&row.try_get::<String>("", "reserved").unwrap()).unwrap(),
        row.try_get("", "active").unwrap(),
    )
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL database"]
async fn claimed_runs_without_receipts_settle_from_their_ended_run_record() {
    let db = fixture().await;
    execute(&db, r#"CREATE TYPE "RunStatus" AS ENUM ('PENDING','RUNNING','COMPLETED','FAILED','CANCELLED','TIMEOUT')"#).await;
    execute(&db, r#"CREATE TABLE "ExecutionRun" (id TEXT PRIMARY KEY,status "RunStatus" NOT NULL,"startedAt" TIMESTAMPTZ,"completedAt" TIMESTAMPTZ)"#).await;
    let now = chrono::Utc::now().timestamp_millis();
    for (id, deadline, run) in [
        (
            "ended",
            now - 3_600_000,
            Some(
                "'COMPLETED',now()-interval '1400 milliseconds',now()-interval '1000 milliseconds'",
            ),
        ),
        ("open", now - 3_600_000, Some("'RUNNING',now(),NULL")),
        ("recent", now - 60_000, Some("'FAILED',now(),now()")),
        ("unrecorded", now - 3_600_000, None),
    ] {
        seed(&db, id, "running").await;
        db.execute_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            r#"UPDATE "QuotaOperation" SET status='unknown',deadline=$2 WHERE id=$1"#,
            [id.into(), deadline.into()],
        ))
        .await
        .unwrap();
        if let Some(run) = run {
            execute(
                &db,
                &format!(r#"INSERT INTO "ExecutionRun" VALUES ('{id}',{run})"#),
            )
            .await;
        }
    }
    assert_eq!(
        crate::quota::settle_from_run_records(&db, DbDialect::Postgres, 100)
            .await
            .unwrap(),
        1
    );
    let row = db
        .query_one_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            r#"SELECT status,used FROM "QuotaOperation" WHERE id=$1"#,
            ["ended".into()],
        ))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.try_get::<String>("", "status").unwrap(), "finalized");
    let used: QuotaAmounts =
        serde_json::from_str(&row.try_get::<String>("", "used").unwrap()).unwrap();
    assert_eq!((used.runtime_ms, used.cloud_starts), (400, 1));
    let (_, reserved, active) = counters(&db, "ended").await;
    assert_eq!((reserved, active), (QuotaAmounts::default(), 0));
    for id in ["open", "recent", "unrecorded"] {
        let row = db
            .query_one_raw(Statement::from_sql_and_values(
                DatabaseBackend::Postgres,
                r#"SELECT status FROM "QuotaOperation" WHERE id=$1"#,
                [id.into()],
            ))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            row.try_get::<String>("", "status").unwrap(),
            "unknown",
            "{id}"
        );
    }
    assert_eq!(
        crate::quota::settle_from_run_records(&db, DbDialect::Postgres, 100)
            .await
            .unwrap(),
        0
    );
    db.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL database"]
async fn missing_runtime_receipts_do_not_starve_later_operations() {
    let db = fixture().await;
    for i in 0..60 {
        seed(&db, &format!("receipt-{i:02}"), "unknown").await;
    }
    let now = chrono::Utc::now().timestamp_millis();
    let first = crate::quota::runtime_receipt_candidates(&db, now)
        .await
        .unwrap();
    assert_eq!(first.len(), 50);
    for id in &first {
        let claims =
            join_all((0..4).map(|_| crate::quota::schedule_runtime_receipt_retry(&db, id, now)))
                .await;
        assert_eq!(
            claims
                .into_iter()
                .map(Result::unwrap)
                .filter(|claimed| *claimed)
                .count(),
            1
        );
    }
    let second = crate::quota::runtime_receipt_candidates(&db, now)
        .await
        .unwrap();
    assert_eq!(second.len(), 10);
    assert!(second.iter().all(|id| !first.contains(id)));
    assert_eq!(
        crate::quota::runtime_receipt_candidates(&db, now + 600_000)
            .await
            .unwrap()
            .len(),
        50
    );
    db.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL database"]
async fn finalization_reopens_cleanup_for_retained_receipts() {
    let db = fixture().await;
    seed(&db, "retained-receipt", "unknown").await;
    execute(
        &db,
        r#"UPDATE "QuotaOperation" SET "payloadsDeletedAt"=1 WHERE id='retained-receipt'"#,
    )
    .await;
    settle_with_db(
        &db,
        DbDialect::Postgres,
        "retained-receipt",
        "terminal",
        QuotaAmounts::default(),
        true,
        json!({}),
    )
    .await
    .unwrap();
    let row = db
        .query_one_raw(Statement::from_string(
            DatabaseBackend::Postgres,
            r#"SELECT status,"payloadsDeletedAt" FROM "QuotaOperation" WHERE id='retained-receipt'"#,
        ))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.try_get::<String>("", "status").unwrap(), "finalized");
    assert_eq!(
        row.try_get::<Option<i64>>("", "payloadsDeletedAt").unwrap(),
        None
    );
    db.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL database"]
async fn durable_quota_settlement_and_recovery() {
    let db = fixture().await;
    seed(&db, "duplicate", "running").await;
    let actual = QuotaAmounts {
        runtime_ms: 333,
        ai_cost_micros: 50,
        ai_calls: 1,
        cloud_starts: 1,
    };
    let results = join_all((0..16).map(|_| {
        settle_with_db(
            &db,
            DbDialect::Postgres,
            "duplicate",
            "terminal",
            actual,
            true,
            json!({}),
        )
    }))
    .await;
    assert!(
        results.iter().all(Result::is_ok),
        "all duplicate callbacks should be idempotent: {results:?}"
    );
    assert_eq!(
        counters(&db, "duplicate").await,
        (actual, QuotaAmounts::default(), 0)
    );
    assert!(
        settle_with_db(
            &db,
            DbDialect::Postgres,
            "duplicate",
            "late-terminal",
            QuotaAmounts::default(),
            true,
            json!({})
        )
        .await
        .is_err()
    );
    settle_with_db(
        &db,
        DbDialect::Postgres,
        "duplicate",
        "late-partial",
        QuotaAmounts::default(),
        false,
        json!({}),
    )
    .await
    .unwrap();
    assert_eq!(counters(&db, "duplicate").await.0, actual);
    let event_count = db
        .query_one_raw(Statement::from_string(
            DatabaseBackend::Postgres,
            "SELECT COUNT(*) AS n FROM \"QuotaEvent\" WHERE \"operationId\"='duplicate'",
        ))
        .await
        .unwrap()
        .unwrap()
        .try_get::<i64>("", "n")
        .unwrap();
    assert_eq!(event_count, 1, "one ledger effect per revision");
    let correction = QuotaAmounts {
        runtime_ms: 100,
        ..actual
    };
    settle_with_db(
        &db,
        DbDialect::Postgres,
        "duplicate",
        "reviewed-adjustment",
        correction,
        true,
        json!({"adjustment":true,"reason":"operator correction"}),
    )
    .await
    .unwrap();
    assert_eq!(counters(&db, "duplicate").await.0, correction);

    seed(&db, "pending", "running").await;
    let partial = QuotaAmounts {
        runtime_ms: 500,
        ..Default::default()
    };
    settle_with_db(
        &db,
        DbDialect::Postgres,
        "pending",
        "partial",
        partial,
        false,
        json!({}),
    )
    .await
    .unwrap();
    let (_, held, active) = counters(&db, "pending").await;
    assert_eq!(held.runtime_ms, 500);
    assert_eq!(held.ai_cost_micros, 500);
    assert_eq!(active, 1);
    assert!(
        settle_with_db(
            &db,
            DbDialect::Postgres,
            "pending",
            "stale-partial",
            QuotaAmounts::default(),
            false,
            json!({})
        )
        .await
        .is_err()
    );
    assert_eq!(counters(&db, "pending").await.0, partial);

    seed(&db, "crashed-release", "releasing").await;
    assert_eq!(
        recover_unstarted_releases(&db, DbDialect::Postgres, 100)
            .await
            .unwrap(),
        1
    );
    assert_eq!(
        counters(&db, "crashed-release").await,
        (QuotaAmounts::default(), QuotaAmounts::default(), 0)
    );
    assert_eq!(
        recover_unstarted_releases(&db, DbDialect::Postgres, 100)
            .await
            .unwrap(),
        0
    );

    seed(&db, "timed-out", "running").await;
    assert_eq!(flag_stale(&db, 100).await.unwrap(), 1);
    let (used, held, active) = counters(&db, "timed-out").await;
    assert_eq!(used, QuotaAmounts::default());
    assert_eq!(held.runtime_ms, 1000);
    assert_eq!(active, 1);
    seed(&db, "never-started", "unknown").await;
    assert_eq!(
        recover_unstarted_releases(&db, DbDialect::Postgres, 100)
            .await
            .unwrap(),
        1
    );
    assert_eq!(
        counters(&db, "never-started").await,
        (QuotaAmounts::default(), QuotaAmounts::default(), 0)
    );
    assert_eq!(
        counters(&db, "timed-out").await.1.runtime_ms,
        1000,
        "a claimed timed-out run retains unknown cost"
    );

    settle_with_db(&db, DbDialect::Postgres, "timed-out", "audited", QuotaAmounts {runtime_ms:400,cloud_starts:1,..Default::default()}, true,
        json!({"adjustment":true,"administrative":true,"reason":"AWS report reconciled","actor":"operator"})).await.unwrap();
    assert!(
        settle_with_db(
            &db,
            DbDialect::Postgres,
            "timed-out",
            "late-worker",
            QuotaAmounts {
                runtime_ms: 500,
                cloud_starts: 1,
                ..Default::default()
            },
            true,
            json!({"workerOwnerId":"worker"})
        )
        .await
        .is_err()
    );
    assert_eq!(counters(&db, "timed-out").await.0.runtime_ms, 400);
    seed(&db, "unstarted-assistant", "unknown").await;
    execute(
        &db,
        r#"UPDATE "QuotaOperation" SET kind='assistant' WHERE id='unstarted-assistant'"#,
    )
    .await;
    seed(&db, "claimed-assistant", "unknown").await;
    execute(&db, r#"UPDATE "QuotaOperation" SET kind='assistant', "ownerId"='worker' WHERE id='claimed-assistant'"#).await;
    assert_eq!(
        recover_unstarted_releases(&db, DbDialect::Postgres, 100)
            .await
            .unwrap(),
        1
    );
    assert_eq!(counters(&db, "unstarted-assistant").await.1.runtime_ms, 0);
    assert_eq!(counters(&db, "claimed-assistant").await.1.runtime_ms, 1000);
    warning_regressions(&db).await;
    compute_regressions(&db).await;
}

async fn compute_regressions(db: &DatabaseConnection) {
    use crate::compute_attempts::{AttemptReport, RATE_VERSION, record};
    let report = AttemptReport {
        function_name: "test-api".into(),
        request_id: "request-123".into(),
        operation_id: Some("timed-out".into()),
        payer_id: Some("timed-out".into()),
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
        started_at: chrono::Utc::now(),
        revision: "measured".into(),
    };
    let results = join_all((0..8).map(|_| record(db, DbDialect::Postgres, report.clone()))).await;
    assert!(results.iter().all(Result::is_ok));
    let id = results.into_iter().next().unwrap().unwrap();
    let mut billed = report.clone();
    billed.billed_duration_ms = Some(1_100);
    billed.evidence = "aws_report_estimate".into();
    billed.revision = "report".into();
    record(db, DbDialect::Postgres, billed.clone())
        .await
        .unwrap();
    let mut late = report.clone();
    late.measured_duration_ms = Some(900);
    late.revision = "late-measured".into();
    record(db, DbDialect::Postgres, late).await.unwrap();
    let row = db.query_one_raw(Statement::from_sql_and_values(DatabaseBackend::Postgres,"SELECT \"evidenceRank\",\"billedDurationMs\",\"costMicroUsd\" FROM \"ComputeAttempt\" WHERE id=$1",[id.clone().into()])).await.unwrap().unwrap();
    assert_eq!(row.try_get::<i32>("", "evidenceRank").unwrap(), 1);
    assert_eq!(row.try_get::<i64>("", "billedDurationMs").unwrap(), 1_100);
    assert_eq!(row.try_get::<i64>("", "costMicroUsd").unwrap(), 37);
    billed.cost_micro_usd = Some(22);
    billed.evidence = "invoice_reconciled".into();
    billed.revision = "invoice".into();
    record(db, DbDialect::Postgres, billed.clone())
        .await
        .unwrap();
    billed.cost_micro_usd = Some(99);
    assert!(
        record(db, DbDialect::Postgres, billed).await.is_err(),
        "a revision cannot be rewritten"
    );
    assert_eq!(
        counters(db, "timed-out").await.0.runtime_ms,
        400,
        "physical attempts never debit the customer runtime twice"
    );
    let row = db
        .query_one_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            "SELECT \"evidenceRank\",\"costMicroUsd\" FROM \"ComputeAttempt\" WHERE id=$1",
            [id.into()],
        ))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.try_get::<i32>("", "evidenceRank").unwrap(), 2);
    assert_eq!(row.try_get::<i64>("", "costMicroUsd").unwrap(), 22);
}

async fn warning_regressions(db: &DatabaseConnection) {
    use crate::{quota::ResourceUsage, quota_warnings::record_warnings};
    seed(db, "warnings", "running").await;
    execute(db,r#"UPDATE "QuotaPeriod" SET used='{"runtimeMs":75,"aiCostMicros":0,"aiCalls":0,"cloudStarts":0}' WHERE id='warnings'"#).await;
    execute(
        db,
        r#"INSERT INTO "AccountCapacity" ("payerId","storageBytes") VALUES ('warnings',75)"#,
    )
    .await;
    let resources = ["cloud_runtime_ms", "storage_bytes"].map(|resource| ResourceUsage {
        resource: resource.into(),
        used: 75,
        reserved: 0,
        limit: 100,
        remaining: Some(25),
        unit: "units".into(),
        threshold: 75,
    });
    let responses = join_all((0..16).map(|_| {
        record_warnings(
            db,
            DbDialect::Postgres,
            "warnings",
            "FREE",
            "warnings",
            "2026-10-01",
            &resources,
        )
    }))
    .await;
    assert!(
        responses.iter().all(Result::is_ok),
        "concurrent warning writes failed: {responses:?}"
    );
    assert_eq!(
        responses
            .into_iter()
            .map(|result| result.unwrap().len())
            .sum::<usize>(),
        2,
        "one monthly and one occupancy warning across concurrent clients"
    );
    // Unchanged warnings must remain readable while admission holds both fences.
    let held = db.begin().await.unwrap();
    crate::db::coordination::coordinate(&held, "account-quota", &["warnings"])
        .await
        .unwrap();
    held.execute_raw(Statement::from_string(
        DatabaseBackend::Postgres,
        r#"UPDATE "AccountCapacity" SET "updatedAt"=now() WHERE "payerId"='warnings'"#,
    ))
    .await
    .unwrap();
    let unchanged = tokio::time::timeout(
        std::time::Duration::from_secs(1),
        record_warnings(
            db,
            DbDialect::Postgres,
            "warnings",
            "FREE",
            "warnings",
            "2026-10-01",
            &resources,
        ),
    )
    .await;
    held.rollback().await.unwrap();
    assert!(
        unchanged
            .expect("unchanged warning reads waited for a write fence")
            .unwrap()
            .is_empty()
    );
    execute(
        db,
        r#"UPDATE "AccountCapacity" SET "storageBytes"=20 WHERE "payerId"='warnings'"#,
    )
    .await;
    assert!(
        record_warnings(
            db,
            DbDialect::Postgres,
            "warnings",
            "FREE",
            "warnings",
            "2026-10-01",
            &resources
        )
        .await
        .unwrap()
        .is_empty()
    );
    execute(
        db,
        r#"UPDATE "AccountCapacity" SET "storageBytes"=90 WHERE "payerId"='warnings'"#,
    )
    .await;
    let notices = record_warnings(
        db,
        DbDialect::Postgres,
        "warnings",
        "FREE",
        "warnings",
        "2026-10-01",
        &resources,
    )
    .await
    .unwrap();
    assert_eq!(notices.len(), 1);
    assert_eq!(notices[0].resource, "storage_bytes");
    assert_eq!(notices[0].episode, 1);
    assert_eq!(notices[0].threshold, 90);
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL database"]
async fn concurrent_slots_keep_the_limit_and_rollback_rejections() {
    use crate::db::{RetryPolicy, coordination::coordinate, retry_transaction};
    let db = fixture().await;
    let policy = RetryPolicy::idempotent();
    let results = join_all((0..16).map(|_| {
        retry_transaction(&db, DbDialect::Postgres, None, &policy, |txn| {
            Box::pin(async move {
                coordinate(txn, "account-quota", &["slots"]).await?;
                let previous = crate::quota::reserve_cloud_slot(txn, "slots").await?;
                if previous >= 4 {
                    return Err(crate::error::ApiError::forbidden("No slots remaining"));
                }
                Ok::<_, crate::error::ApiError>(previous)
            })
        })
    }))
    .await;
    let mut admitted = results
        .into_iter()
        .filter_map(Result::ok)
        .collect::<Vec<_>>();
    admitted.sort_unstable();
    assert_eq!(admitted, vec![0, 1, 2, 3]);
    let row = db
        .query_one_raw(Statement::from_string(
            DatabaseBackend::Postgres,
            r#"SELECT active FROM "QuotaAccount" WHERE "payerId"='slots'"#,
        ))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.try_get::<i64>("", "active").unwrap(), 4);
    // A failed first reservation must also roll back creation of its account row.
    let txn = db.begin().await.unwrap();
    assert_eq!(
        crate::quota::reserve_cloud_slot(&txn, "rejected-first")
            .await
            .unwrap(),
        0
    );
    txn.rollback().await.unwrap();
    assert!(
        db.query_one_raw(Statement::from_string(
            DatabaseBackend::Postgres,
            r#"SELECT active FROM "QuotaAccount" WHERE "payerId"='rejected-first'"#
        ))
        .await
        .unwrap()
        .is_none()
    );
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL database"]
async fn worker_claims_keep_one_owner_and_honor_cancellation() {
    use crate::quota::claim_cloud_with_db;
    let db = fixture().await;
    seed(&db, "expired-claim", "reserved").await;
    assert!(
        !claim_cloud_with_db(&db, "expired-claim", "worker", 1000)
            .await
            .unwrap()
    );
    for id in ["claim", "cancelled-claim", "wrong-limit"] {
        seed(&db, id, "reserved").await;
        db.execute_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            r#"UPDATE "QuotaOperation" SET deadline=$2 WHERE id=$1"#,
            [
                id.into(),
                (chrono::Utc::now().timestamp_millis() + 60_000).into(),
            ],
        ))
        .await
        .unwrap();
    }
    let attempts = (0..16).map(|i| format!("worker-{i}")).collect::<Vec<_>>();
    let results = join_all(
        attempts
            .iter()
            .map(|attempt| claim_cloud_with_db(&db, "claim", attempt, 1000)),
    )
    .await;
    assert!(results.iter().all(Result::is_ok));
    assert_eq!(
        results
            .iter()
            .filter(|result| matches!(result, Ok(true)))
            .count(),
        1
    );
    let winner = results
        .iter()
        .position(|result| matches!(result, Ok(true)))
        .unwrap();
    assert!(
        claim_cloud_with_db(&db, "claim", &attempts[winner], 1000)
            .await
            .unwrap()
    );
    execute(
        &db,
        r#"UPDATE "QuotaOperation" SET "cancelRequested"=true WHERE id='cancelled-claim'"#,
    )
    .await;
    assert!(
        !claim_cloud_with_db(&db, "cancelled-claim", "worker", 1000)
            .await
            .unwrap()
    );
    assert!(
        claim_cloud_with_db(&db, "wrong-limit", "worker", 2000)
            .await
            .is_err()
    );
    let row = db
        .query_one_raw(Statement::from_string(
            DatabaseBackend::Postgres,
            r#"SELECT status,"ownerId" FROM "QuotaOperation" WHERE id='wrong-limit'"#,
        ))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.try_get::<String>("", "status").unwrap(), "reserved");
    assert_eq!(row.try_get::<Option<String>>("", "ownerId").unwrap(), None);
}

fn overview_tiers() -> flow_like::hub::UserTiers {
    serde_json::from_value(json!({"FREE": {
        "max_non_visible_projects": 10, "max_remote_executions": 100,
        "max_runtime_ms": 10000, "max_concurrent_executions": 10,
        "max_ai_cost_micros": 10000, "execution_tier": "micro",
        "max_total_size": 10000, "max_llm_cost": 1,
        "max_llm_calls": 100, "llm_tiers": ["FREE"]
    }}))
    .unwrap()
}

async fn instance_quota_fixture(
    limit_micros: i64,
    replicas: usize,
) -> (
    DatabaseConnection,
    Vec<crate::instances::VerifiedInstanceUsage>,
) {
    use flow_like_device_protocol::{DeviceIdentity, DeviceReceipt, SigningKey};

    let db = fixture().await;
    for migration in [
        include_str!("../prisma/migrations/20260921120000_standalone_devices/migration.sql"),
        include_str!("../prisma/migrations/20260921140000_instance_resources/migration.sql"),
        include_str!("../prisma/migrations/20260922010000_instance_online_resources/migration.sql"),
        include_str!("../prisma/migrations/20260923120000_instance_validation/migration.sql"),
        include_str!("../prisma/migrations/20261001120000_device_console/migration.sql"),
        include_str!("../prisma/migrations/20261002120000_device_schedules/migration.sql"),
    ] {
        for statement in migration.split(';').filter(|s| !s.trim().is_empty()) {
            execute(&db, statement).await;
        }
    }
    execute(
        &db,
        r#"CREATE TYPE "UserStatus" AS ENUM ('ACTIVE','INACTIVE')"#,
    )
    .await;
    execute(
        &db,
        r#"CREATE TYPE "UserTier" AS ENUM ('FREE','ENTERPRISE')"#,
    )
    .await;
    execute(
        &db,
        r#"CREATE TYPE "BitType" AS ENUM ('LLM','VLM','EMBEDDING','FILE','STT','TTS')"#,
    )
    .await;
    execute(&db, r#"CREATE TABLE "User" (id TEXT PRIMARY KEY,status "UserStatus" NOT NULL,tier "UserTier" NOT NULL,"billingPeriodAnchor" TIMESTAMPTZ,"updatedAt" TIMESTAMPTZ NOT NULL DEFAULT now())"#).await;
    execute(
        &db,
        r#"INSERT INTO "User" (id,status,tier) VALUES ('instance-payer','ACTIVE','FREE')"#,
    )
    .await;
    execute(&db, r#"CREATE TABLE "Bit" (id TEXT PRIMARY KEY,type "BitType" NOT NULL,parameters JSONB,"updatedAt" TIMESTAMPTZ NOT NULL DEFAULT now())"#).await;
    execute(
        &db,
        r#"CREATE TABLE "UsageInvocation" (id TEXT PRIMARY KEY,"appId" TEXT)"#,
    )
    .await;
    let parameters = json!({
        "context_length": 32768,
        "model_classification": flow_like::bit::BitModelClassification::default(),
        "provider": {"provider_name":"hosted:openrouter","model_id":"provider/model","params":{"tier":"FREE"}}
    });
    db.execute_raw(Statement::from_sql_and_values(
        DatabaseBackend::Postgres,
        r#"INSERT INTO "Bit" (id,type,parameters) VALUES ('approved-model','LLM',$1)"#,
        [parameters.into()],
    ))
    .await
    .unwrap();
    let now = chrono::Utc::now().timestamp();
    let identity = DeviceIdentity {
        auth_key: SigningKey::generate().public_key(),
        management_key: [9; 32],
        telemetry_key: SigningKey::generate().public_key(),
    };
    identity.validate().unwrap();
    let receipt = DeviceReceipt {
        enrollment_id: "quota-enrollment".into(),
        device_id: "quota-device".into(),
        owner_id: "instance-payer".into(),
        name: "Quota fixture".into(),
        identity: identity.clone(),
        // These persistence tests start after the enrollment verifier. Signed
        // enrollment and instance admission have their own protocol tests.
        manifest_jws: "verified-manifest-fixture".into(),
        binding_jws: "verified-binding-fixture".into(),
        registered_at: now,
        auth_epoch: 1,
    };
    db.execute_raw(Statement::from_sql_and_values(DatabaseBackend::Postgres,
        r#"INSERT INTO "ManagedDevice" (id,"ownerId",name,status,"authEpoch",identity,receipt,"registeredAt") VALUES ('quota-device','instance-payer','Quota fixture','active',1,$1,$2,$3)"#,
        [serde_json::to_string(&identity).unwrap().into(),serde_json::to_string(&receipt).unwrap().into(),now.into()])).await.unwrap();
    db.execute_raw(Statement::from_sql_and_values(DatabaseBackend::Postgres,
        r#"INSERT INTO "PlacementResourceGrant" (id,"deviceId","placementId","deploymentId","projectId","delegatingUserId","approvedByUserId",status,"modelIds","maxInstances","expiresAt","createdAt") VALUES ('quota-grant','quota-device','quota-placement','quota-deployment','offline-project','instance-payer','instance-payer','active','["approved-model"]',100,$1,$2)"#,
        [(now+3600).into(),now.into()])).await.unwrap();
    db.execute_raw(Statement::from_sql_and_values(DatabaseBackend::Postgres,
        r#"INSERT INTO "PlacementBillingGrant" (id,"grantId","payerId","approvedByUserId",status,"limitMicros","expiresAt","createdAt") VALUES ('quota-billing','quota-grant','instance-payer','instance-payer','active',$1,$2,$3)"#,
        [limit_micros.into(),(now+3600).into(),now.into()])).await.unwrap();
    let mut usages = Vec::new();
    for replica in 0..replicas {
        let id = format!("quota-instance-{replica}");
        let key = SigningKey::generate().public_key();
        db.execute_raw(Statement::from_sql_and_values(DatabaseBackend::Postgres,
            r#"INSERT INTO "WorkloadInstance" (id,"deviceId","grantId","billingGrantId","workloadKey","workloadKeyThumbprint","deviceAuthEpoch","grantAuthzVersion","billingAuthzVersion",status,"registeredAt","leaseExpiresAt","registrationJws") VALUES ($1,'quota-device','quota-grant','quota-billing',$2,$3,1,1,1,'active',$4,$5,'verified-registration-fixture')"#,
            [id.clone().into(),serde_json::to_string(&key).unwrap().into(),key.thumbprint().unwrap().into(),now.into(),(now+600).into()])).await.unwrap();
        usages.push(crate::instances::VerifiedInstanceUsage {
            instance_id: id,
            device_id: "quota-device".into(),
            device_auth_epoch: 1,
            key_epoch: 1,
            grant_id: "quota-grant".into(),
            authz_version: 1,
            billing_grant_id: "quota-billing".into(),
            billing_authz_version: 1,
            delegated_user_id: "instance-payer".into(),
            payer_id: "instance-payer".into(),
            project_id: "offline-project".into(),
            placement_id: "quota-placement".into(),
            deployment_id: "quota-deployment".into(),
            app_id: None,
            model_id: "approved-model".into(),
            request_method: "POST".into(),
            request_path: "/instances/chat/completions".into(),
            proof_expires_at: now + 60,
        });
    }
    (db, usages)
}

fn instance_quota_request(id: &str, micros: i64) -> crate::quota::QuotaRequest {
    crate::quota::QuotaRequest {
        operation_id: id.into(),
        payer_id: "caller-supplied-payer-is-ignored".into(),
        actor_id: Some("instance-payer".into()),
        app_id: None,
        bot_id: None,
        conversation_id: None,
        model_id: Some("approved-model".into()),
        provider: Some("hosted:openrouter".into()),
        kind: "llm".into(),
        funding_class: "hosted".into(),
        execution_mode: "instance_hosted_ai".into(),
        amounts: QuotaAmounts {
            ai_cost_micros: micros,
            ai_calls: 1,
            ..Default::default()
        },
        deadline: chrono::Utc::now() + chrono::Duration::minutes(5),
    }
}

async fn reserve_instance_quota(
    db: &DatabaseConnection,
    usage: &crate::instances::VerifiedInstanceUsage,
    id: &str,
    micros: i64,
) -> Result<String, crate::error::ApiError> {
    crate::quota::reserve_instance_with_db(
        db,
        DbDialect::Postgres,
        &overview_tiers(),
        instance_quota_request(id, micros),
        usage,
        "FREE",
    )
    .await
}

async fn instance_budget_totals(db: &DatabaseConnection) -> (i64, i64) {
    let row=db.query_one_raw(Statement::from_string(DatabaseBackend::Postgres,
        r#"SELECT "usedMicros","reservedMicros" FROM "PlacementBillingGrant" WHERE id='quota-billing'"#)).await.unwrap().unwrap();
    (
        row.try_get("", "usedMicros").unwrap(),
        row.try_get("", "reservedMicros").unwrap(),
    )
}

async fn instance_account_totals(db: &DatabaseConnection) -> (QuotaAmounts, QuotaAmounts) {
    let row = db
        .query_one_raw(Statement::from_string(
            DatabaseBackend::Postgres,
            r#"SELECT used,reserved FROM "QuotaPeriod" WHERE "payerId"='instance-payer'"#,
        ))
        .await
        .unwrap();
    row.map(|row| {
        (
            serde_json::from_str(&row.try_get::<String>("", "used").unwrap()).unwrap(),
            serde_json::from_str(&row.try_get::<String>("", "reserved").unwrap()).unwrap(),
        )
    })
    .unwrap_or_default()
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL database"]
async fn instance_audio_quota_charges_the_approved_payer_once() {
    let (db, usages) = instance_quota_fixture(1000, 1).await;
    let mut usage = usages[0].clone();
    let mut used = 0;
    for (kind, bit_type, path, other) in [
        (
            "audio_transcription",
            "STT",
            "/instances/audio/transcriptions",
            "/instances/audio/speech",
        ),
        (
            "audio_speech",
            "TTS",
            "/instances/audio/speech",
            "/instances/audio/transcriptions",
        ),
    ] {
        db.execute_raw(Statement::from_sql_and_values(
            DatabaseBackend::Postgres,
            r#"UPDATE "Bit" SET type=$1::"BitType" WHERE id='approved-model'"#,
            [bit_type.into()],
        ))
        .await
        .unwrap();
        let mut request = instance_quota_request(kind, 400);
        request.kind = kind.into();
        usage.request_path = other.into();
        assert!(
            crate::quota::reserve_instance_with_db(
                &db,
                DbDialect::Postgres,
                &overview_tiers(),
                request.clone(),
                &usage,
                "FREE"
            )
            .await
            .is_err()
        );
        assert_eq!(instance_budget_totals(&db).await, (used, 0));
        usage.request_path = path.into();
        assert_eq!(
            crate::quota::reserve_instance_with_db(
                &db,
                DbDialect::Postgres,
                &overview_tiers(),
                request,
                &usage,
                "FREE"
            )
            .await
            .unwrap(),
            "instance-payer"
        );
        assert_eq!(instance_budget_totals(&db).await, (used, 400));
        assert!(
            crate::quota::mark_instance_started_with_db(
                &db,
                DbDialect::Postgres,
                &overview_tiers(),
                kind,
                "instance-payer".into()
            )
            .await
            .unwrap()
        );
        for _ in 0..2 {
            settle_with_db(
                &db,
                DbDialect::Postgres,
                kind,
                "audio-receipt",
                QuotaAmounts {
                    ai_cost_micros: 150,
                    ai_calls: 1,
                    ..Default::default()
                },
                true,
                json!({"provider":"openrouter"}),
            )
            .await
            .unwrap();
        }
        used += 150;
        assert_eq!(instance_budget_totals(&db).await, (used, 0));
        let (account_used, account_reserved) = instance_account_totals(&db).await;
        assert_eq!(account_used.ai_cost_micros, used);
        assert_eq!(account_reserved, QuotaAmounts::default());
    }
    db.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL database"]
async fn instance_quota_releases_unstarted_and_retains_uncertain_provider_cost() {
    let (db, usages) = instance_quota_fixture(1000, 1).await;
    let usage = &usages[0];
    assert_eq!(
        reserve_instance_quota(&db, usage, "unstarted", 400)
            .await
            .unwrap(),
        "instance-payer"
    );
    assert_eq!(instance_budget_totals(&db).await, (0, 400));
    for _ in 0..2 {
        crate::quota::release_unstarted_with_db(
            &db,
            DbDialect::Postgres,
            "unstarted",
            "fixture cancellation",
        )
        .await
        .unwrap();
    }
    assert_eq!(instance_budget_totals(&db).await, (0, 0));
    assert_eq!(
        instance_account_totals(&db).await,
        (QuotaAmounts::default(), QuotaAmounts::default())
    );

    reserve_instance_quota(&db, usage, "uncertain", 700)
        .await
        .unwrap();
    assert!(
        crate::quota::mark_instance_started_with_db(
            &db,
            DbDialect::Postgres,
            &overview_tiers(),
            "uncertain",
            "instance-payer".into()
        )
        .await
        .unwrap()
    );
    execute(
        &db,
        r#"UPDATE "QuotaOperation" SET deadline=0 WHERE id='uncertain'"#,
    )
    .await;
    assert_eq!(flag_stale(&db, 100).await.unwrap(), 1);
    crate::quota::release_unstarted_with_db(
        &db,
        DbDialect::Postgres,
        "uncertain",
        "expired provider response",
    )
    .await
    .unwrap();
    assert_eq!(
        recover_unstarted_releases(&db, DbDialect::Postgres, 100)
            .await
            .unwrap(),
        0
    );
    assert_eq!(instance_budget_totals(&db).await, (0, 700));
    let partial = QuotaAmounts {
        ai_cost_micros: 200,
        ai_calls: 1,
        ..Default::default()
    };
    for result in join_all((0..8).map(|_| {
        settle_with_db(
            &db,
            DbDialect::Postgres,
            "uncertain",
            "partial",
            partial,
            false,
            json!({}),
        )
    }))
    .await
    {
        result.unwrap();
    }
    assert_eq!(instance_budget_totals(&db).await, (200, 500));
    let (used, reserved) = instance_account_totals(&db).await;
    assert_eq!(used, partial);
    assert_eq!(reserved.ai_cost_micros, 500);
    assert_eq!(reserved.ai_calls, 0);

    // Revocation stops new work; it cannot discard charges already incurred.
    execute(&db,r#"UPDATE "PlacementBillingGrant" SET status='revoked',"authzVersion"=2 WHERE id='quota-billing'"#).await;
    let final_cost = QuotaAmounts {
        ai_cost_micros: 250,
        ai_calls: 1,
        ..Default::default()
    };
    for revision in ["terminal", "terminal", "same-total"] {
        settle_with_db(
            &db,
            DbDialect::Postgres,
            "uncertain",
            revision,
            final_cost,
            true,
            json!({}),
        )
        .await
        .unwrap();
    }
    assert_eq!(instance_budget_totals(&db).await, (250, 0));
    assert_eq!(
        instance_account_totals(&db).await,
        (final_cost, QuotaAmounts::default())
    );
    let corrected = QuotaAmounts {
        ai_cost_micros: 180,
        ..final_cost
    };
    settle_with_db(
        &db,
        DbDialect::Postgres,
        "uncertain",
        "correction",
        corrected,
        true,
        json!({"adjustment":true}),
    )
    .await
    .unwrap();
    assert_eq!(instance_budget_totals(&db).await, (180, 0));
    assert_eq!(
        instance_account_totals(&db).await,
        (corrected, QuotaAmounts::default())
    );
    db.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL database"]
async fn instance_quota_replicas_share_one_placement_budget() {
    let (db, usages) = instance_quota_fixture(1000, 8).await;
    let operations: Vec<_> = (0..usages.len())
        .map(|i| format!("replica-operation-{i}"))
        .collect();
    let results = join_all(
        usages
            .iter()
            .zip(&operations)
            .map(|(usage, id)| reserve_instance_quota(&db, usage, id, 300)),
    )
    .await;
    assert_eq!(results.iter().filter(|result| result.is_ok()).count(), 3);
    assert!(
        results
            .iter()
            .filter_map(|result| result.as_ref().err())
            .all(|error| error.status() == axum::http::StatusCode::TOO_MANY_REQUESTS)
    );
    assert_eq!(instance_budget_totals(&db).await, (0, 900));
    let (used, reserved) = instance_account_totals(&db).await;
    assert_eq!(used, QuotaAmounts::default());
    assert_eq!(reserved.ai_cost_micros, 900);
    assert_eq!(reserved.ai_calls, 3);
    let winner = results.iter().position(|result| result.is_ok()).unwrap();
    for result in join_all(
        (0..8).map(|_| reserve_instance_quota(&db, &usages[winner], &operations[winner], 300)),
    )
    .await
    {
        result.unwrap();
    }
    assert_eq!(instance_budget_totals(&db).await, (0, 900));
    crate::quota::release_unstarted_with_db(
        &db,
        DbDialect::Postgres,
        &operations[winner],
        "free placement capacity",
    )
    .await
    .unwrap();
    reserve_instance_quota(
        &db,
        &usages[(winner + 1) % usages.len()],
        "replacement",
        300,
    )
    .await
    .unwrap();
    assert_eq!(instance_budget_totals(&db).await, (0, 900));
    let row = db
        .query_one_raw(Statement::from_string(
            DatabaseBackend::Postgres,
            r#"SELECT COUNT(*) AS count FROM "InstanceUsageAdmission""#,
        ))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.try_get::<i64>("", "count").unwrap(), 4);
    db.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL database"]
async fn instance_quota_rolls_back_budget_when_account_admission_fails() {
    assert!(
        crate::quota::enforcing(),
        "Run quota enforcement tests without FLOW_LIKE_QUOTA_MODE=shadow"
    );
    let (db, usages) = instance_quota_fixture(20000, 1).await;
    assert!(
        reserve_instance_quota(&db, &usages[0], "account-denied", 11000)
            .await
            .is_err()
    );
    assert_eq!(instance_budget_totals(&db).await, (0, 0));
    assert_eq!(
        instance_account_totals(&db).await,
        (QuotaAmounts::default(), QuotaAmounts::default())
    );
    let row = db
        .query_one_raw(Statement::from_string(
            DatabaseBackend::Postgres,
            r#"SELECT COUNT(*) AS count FROM "InstanceUsageAdmission""#,
        ))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.try_get::<i64>("", "count").unwrap(), 0);
    // Failure has not consumed this operation's identity or its budget.
    reserve_instance_quota(&db, &usages[0], "account-denied", 500)
        .await
        .unwrap();
    assert_eq!(instance_budget_totals(&db).await, (0, 500));
    let mut altered = instance_quota_request("wrong-model", 100);
    altered.model_id = Some("unapproved-model".into());
    assert!(
        crate::quota::reserve_instance_with_db(
            &db,
            DbDialect::Postgres,
            &overview_tiers(),
            altered,
            &usages[0],
            "FREE"
        )
        .await
        .is_err()
    );
    assert_eq!(instance_budget_totals(&db).await, (0, 500));
    db.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL database"]
async fn instance_queued_dispatch_rechecks_revocation_and_live_model_tier() {
    let (db, usages) = instance_quota_fixture(1000, 1).await;
    reserve_instance_quota(&db, &usages[0], "changed-model", 400)
        .await
        .unwrap();
    execute(&db,r#"UPDATE "Bit" SET parameters=jsonb_set(parameters,'{provider,params,tier}','"ENTERPRISE"') WHERE id='approved-model'"#).await;
    assert!(
        crate::quota::mark_instance_started_with_db(
            &db,
            DbDialect::Postgres,
            &overview_tiers(),
            "changed-model",
            "instance-payer".into()
        )
        .await
        .is_err()
    );
    assert_eq!(instance_budget_totals(&db).await, (0, 0));
    execute(&db,r#"UPDATE "Bit" SET parameters=jsonb_set(parameters,'{provider,params,tier}','"FREE"') WHERE id='approved-model'"#).await;
    reserve_instance_quota(&db, &usages[0], "revoked-before-start", 400)
        .await
        .unwrap();
    execute(&db,r#"UPDATE "PlacementResourceGrant" SET status='revoked',"authzVersion"=2 WHERE id='quota-grant'"#).await;
    assert!(
        crate::quota::mark_instance_started_with_db(
            &db,
            DbDialect::Postgres,
            &overview_tiers(),
            "revoked-before-start",
            "instance-payer".into()
        )
        .await
        .is_err()
    );
    assert_eq!(instance_budget_totals(&db).await, (0, 0));
    assert_eq!(
        instance_account_totals(&db).await,
        (QuotaAmounts::default(), QuotaAmounts::default())
    );
    assert!(
        reserve_instance_quota(&db, &usages[0], "after-revoke", 400)
            .await
            .is_err()
    );
    db.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL database"]
async fn instance_dispatch_does_not_outlive_lease_while_waiting_for_model_policy() {
    let (db, usages) = instance_quota_fixture(1000, 1).await;
    reserve_instance_quota(&db, &usages[0], "lease-expired-at-dispatch", 400)
        .await
        .unwrap();
    let expires_at = chrono::Utc::now().timestamp() + 3;
    db.execute_raw(Statement::from_sql_and_values(
        DatabaseBackend::Postgres,
        r#"UPDATE "WorkloadInstance" SET "leaseExpiresAt"=$1"#,
        [expires_at.into()],
    ))
    .await
    .unwrap();
    let held_model = db.begin().await.unwrap();
    held_model
        .execute_raw(Statement::from_string(
            DatabaseBackend::Postgres,
            r#"UPDATE "Bit" SET "updatedAt"="updatedAt" WHERE id='approved-model'"#,
        ))
        .await
        .unwrap();
    let dispatch_db = db.clone();
    let dispatch = tokio::spawn(async move {
        crate::quota::mark_instance_started_with_db(
            &dispatch_db,
            DbDialect::Postgres,
            &overview_tiers(),
            "lease-expired-at-dispatch",
            "instance-payer".into(),
        )
        .await
    });
    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    assert!(
        !dispatch.is_finished(),
        "Dispatch must wait for the model policy row"
    );
    while chrono::Utc::now().timestamp() <= expires_at {
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    held_model.rollback().await.unwrap();
    assert!(dispatch.await.unwrap().is_err());
    assert_eq!(instance_budget_totals(&db).await, (0, 0));
    assert_eq!(
        instance_account_totals(&db).await,
        (QuotaAmounts::default(), QuotaAmounts::default())
    );
    db.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL database"]
async fn initialized_overview_is_read_only_and_skips_history_when_requested() {
    use sea_orm::sqlx::postgres::{PgConnectOptions, PgPoolOptions};
    use std::str::FromStr;
    let db = fixture().await;
    seed(&db, "overview", "running").await;
    execute(
        &db,
        r#"CREATE TABLE "User" (id TEXT PRIMARY KEY,tier TEXT,"billingPeriodAnchor" TIMESTAMPTZ)"#,
    )
    .await;
    execute(&db, r#"INSERT INTO "User" VALUES ('overview','FREE',NULL)"#).await;
    execute(
        &db,
        r#"INSERT INTO "AccountCapacity" ("payerId") VALUES ('overview')"#,
    )
    .await;
    let day = chrono::Utc::now().format("%Y-%m-%d").to_string();
    for payer in ["overview", "other-payer"] {
        db.execute_raw(Statement::from_sql_and_values(DatabaseBackend::Postgres,
            r#"INSERT INTO "QuotaDailyUsage" (id,"payerId",day,"fundingClass","executionMode",used,"updatedAt") VALUES ($1,$1,$2,'cloud','async','{"runtimeMs":1}',0)"#,
            [payer.into(),day.clone().into()])).await.unwrap();
    }
    let schema = db
        .query_one_raw(Statement::from_string(
            DatabaseBackend::Postgres,
            "SELECT current_schema() AS name",
        ))
        .await
        .unwrap()
        .unwrap()
        .try_get::<String>("", "name")
        .unwrap();
    let options =
        PgConnectOptions::from_str(&std::env::var("FLOW_LIKE_QUOTA_TEST_DATABASE_URL").unwrap())
            .unwrap()
            .options([
                ("search_path", schema.as_str()),
                ("default_transaction_read_only", "on"),
            ]);
    let readonly = DatabaseConnection::from(
        PgPoolOptions::new()
            .max_connections(2)
            .connect_with(options)
            .await
            .unwrap(),
    );
    let tiers = overview_tiers();
    let held = db.begin().await.unwrap();
    held.execute_raw(Statement::from_string(
        DatabaseBackend::Postgres,
        r#"LOCK TABLE "QuotaDailyUsage" IN ACCESS EXCLUSIVE MODE"#,
    ))
    .await
    .unwrap();
    let summary = tokio::time::timeout(
        std::time::Duration::from_secs(1),
        crate::quota::summary_with_db(
            &readonly,
            DbDialect::Postgres,
            &tiers,
            "overview",
            30,
            false,
        ),
    )
    .await;
    held.rollback().await.unwrap();
    let summary = summary
        .expect("counter polling queried the locked history table")
        .unwrap();
    assert_eq!(summary["usage"], json!([]));
    assert_eq!(summary["resources"].as_array().unwrap().len(), 7);
    assert_eq!(summary["plan"], "FREE");
    let full =
        crate::quota::summary_with_db(&readonly, DbDialect::Postgres, &tiers, "overview", 30, true)
            .await
            .unwrap();
    assert_eq!(
        full["usage"].as_array().unwrap().len(),
        1,
        "history remains payer scoped"
    );
    assert_eq!(full["usage"][0]["runtimeMs"], 1);
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL database"]
async fn overview_first_use_and_renewal_create_one_period_under_concurrency() {
    let db = fixture().await;
    execute(
        &db,
        r#"CREATE TABLE "User" (id TEXT PRIMARY KEY,tier TEXT,"billingPeriodAnchor" TIMESTAMPTZ)"#,
    )
    .await;
    execute(
        &db,
        r#"INSERT INTO "User" VALUES ('first-use','FREE',NULL),('renewal','FREE',NULL)"#,
    )
    .await;
    execute(
        &db,
        r#"INSERT INTO "AccountCapacity" ("payerId") VALUES ('first-use'),('renewal')"#,
    )
    .await;
    execute(&db, r#"INSERT INTO "QuotaPeriod" (id,"payerId","periodStart","periodEnd",used,reserved,"updatedAt") VALUES ('old-period','renewal',0,1,'{}','{}',0)"#).await;
    let tiers = overview_tiers();
    for payer in ["first-use", "renewal"] {
        let results = join_all((0..16).map(|_| {
            crate::quota::summary_with_db(&db, DbDialect::Postgres, &tiers, payer, 30, false)
        }))
        .await;
        assert!(
            results.iter().all(Result::is_ok),
            "concurrent overview failed: {results:?}"
        );
        let first = &results[0].as_ref().unwrap()["periodStart"];
        assert!(
            results
                .iter()
                .all(|result| &result.as_ref().unwrap()["periodStart"] == first)
        );
        let row = db.query_one_raw(Statement::from_sql_and_values(DatabaseBackend::Postgres,
            r#"SELECT COUNT(*) AS total FROM "QuotaPeriod" WHERE "payerId"=$1 AND "periodEnd">$2"#,
            [payer.into(),chrono::Utc::now().timestamp_millis().into()])).await.unwrap().unwrap();
        assert_eq!(row.try_get::<i64>("", "total").unwrap(), 1);
    }
}

async fn admission_fixture() -> DatabaseConnection {
    use crate::entity::{execution_run, execution_run_caller_app};
    use sea_orm::{Schema, sea_query::Table};
    let db = fixture().await;
    for statement in [
        r#"CREATE TYPE "UserStatus" AS ENUM ('ACTIVE','INACTIVE')"#,
        r#"CREATE TYPE "UserTier" AS ENUM ('FREE','ENTERPRISE')"#,
        r#"CREATE TABLE "User" (id TEXT PRIMARY KEY,status "UserStatus" NOT NULL,tier "UserTier" NOT NULL,"billingPeriodAnchor" TIMESTAMPTZ)"#,
        r#"CREATE TABLE "ProjectCapacity" ("appId" TEXT PRIMARY KEY,"payerId" TEXT NOT NULL)"#,
        r#"CREATE TABLE "App" (id TEXT PRIMARY KEY,"ownerRoleId" TEXT)"#,
        r#"CREATE TABLE "Membership" ("userId" TEXT,"appId" TEXT,"roleId" TEXT)"#,
        r#"INSERT INTO "User" (id,status,tier) VALUES ('payer','ACTIVE','FREE'),('inactive','INACTIVE','FREE')"#,
        r#"INSERT INTO "ProjectCapacity" VALUES ('app-1','payer'),('app-inactive','inactive')"#,
    ] {
        execute(&db, statement).await;
    }
    // The run entities are pinned to `public`; their rows use unique ids per test run.
    let schema = Schema::new(DatabaseBackend::Postgres);
    for source in [
        schema.create_table_from_entity(execution_run::Entity),
        schema.create_table_from_entity(execution_run_caller_app::Entity),
    ] {
        let mut table = Table::create();
        table
            .table(source.get_table_name().unwrap().clone())
            .if_not_exists();
        for column in source.get_columns() {
            table.col(column.clone());
        }
        db.execute(&table).await.unwrap();
    }
    db
}

fn admission_request(run_id: &str, app_id: &str) -> crate::execution::DispatchRequest {
    crate::backend_jwt::init_for_tests();
    let jwt = crate::execution::sign_execution_jwt(crate::execution::ExecutionJwtParams {
        user_id: "actor".into(),
        technical_user_id: None,
        run_id: run_id.into(),
        app_id: app_id.into(),
        board_id: "board-1".into(),
        event_id: None,
        app_chain: None,
        correlation: None,
        callback_url: "https://api.test".into(),
        token_type: crate::execution::TokenType::Executor,
        ttl_seconds: Some(3600),
        shadow: None,
    })
    .unwrap();
    serde_json::from_value(json!({
        "run_id": run_id, "app_id": app_id, "board_id": "board-1", "node_id": "node-1",
        "user_id": "actor", "credentials_json": "{}", "jwt": jwt, "callback_url": "https://api.test",
    }))
    .unwrap()
}

fn run_record(run_id: &str, app_id: &str) -> crate::quota::RunRecord {
    use crate::entity::{
        execution_run,
        sea_orm_active_enums::{RunMode, RunStatus, RunVariant},
    };
    use sea_orm::ActiveValue::Set;
    let now = chrono::Utc::now().fixed_offset();
    let chain = vec!["caller-app".to_string()];
    crate::quota::RunRecord {
        caller_apps: crate::entity::caller_apps::caller_app_rows(run_id, &chain),
        run: execution_run::ActiveModel {
            id: Set(run_id.into()),
            board_id: Set("board-1".into()),
            version: Set(None),
            event_id: Set(Some("event-1".into())),
            node_id: Set(Some("node-1".into())),
            status: Set(RunStatus::Pending),
            mode: Set(RunMode::Http),
            run_variant: Set(RunVariant::Primary),
            variant_name: Set(None),
            shadow_of_run_id: Set(None),
            regression_run_id: Set(None),
            log_level: Set(0),
            input_payload_len: Set(0),
            input_payload_key: Set(None),
            output_payload_len: Set(0),
            error_message: Set(None),
            progress: Set(0),
            current_step: Set(None),
            started_at: Set(None),
            completed_at: Set(None),
            expires_at: Set(None),
            user_id: Set(Some("actor".into())),
            technical_user_id: Set(None),
            caller_app_chain: Set(Some(chain.into())),
            trace_id: Set(None),
            parent_run_id: Set(None),
            correlation_keys: Set(None),
            app_id: Set(app_id.into()),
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
        },
    }
}

fn api_attempt(request_id: &str) -> Arc<crate::compute_attempts::AttemptContext> {
    use crate::compute_attempts::{AttemptContext, AttemptReport, RATE_VERSION};
    Arc::new(AttemptContext::new(
        AttemptReport {
            function_name: "flow-api".into(),
            request_id: request_id.into(),
            operation_id: None,
            payer_id: None,
            role: "api".into(),
            cost_class: "overhead".into(),
            memory_mb: 1024,
            architecture: "arm64".into(),
            region: "eu-west-1".into(),
            measured_duration_ms: None,
            billed_duration_ms: None,
            cost_micro_usd: None,
            evidence: "measured_estimate".into(),
            rate_version: RATE_VERSION.into(),
            status: "started".into(),
            started_at: chrono::Utc::now(),
            revision: "started".into(),
        },
        DbDialect::Postgres,
    ))
}

async fn count(db: &DatabaseConnection, sql: &str, id: &str) -> i64 {
    db.query_one_raw(Statement::from_sql_and_values(
        DatabaseBackend::Postgres,
        sql,
        [id.into()],
    ))
    .await
    .unwrap()
    .unwrap()
    .try_get("", "n")
    .unwrap()
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL database"]
async fn cloud_admission_commits_run_and_attempt_in_one_transaction() {
    use crate::compute_attempts::CURRENT_ATTEMPT;
    let db = admission_fixture().await;
    let tiers = overview_tiers();
    let admit = |run_id: String, app_id: &'static str, attempt| {
        let db = db.clone();
        let tiers = tiers.clone();
        CURRENT_ATTEMPT.scope(attempt, async move {
            crate::quota::reserve_cloud_with_db(
                &db,
                DbDialect::Postgres,
                &tiers,
                &admission_request(&run_id, app_id),
                "realtime",
                Some(run_record(&run_id, app_id)),
            )
            .await
        })
    };
    let runs = r#"SELECT COUNT(*) AS n FROM public."ExecutionRun" WHERE id=$1"#;
    let lineage = r#"SELECT COUNT(*) AS n FROM public."ExecutionRunCallerApp" WHERE "runId"=$1"#;
    let operations = r#"SELECT COUNT(*) AS n FROM "QuotaOperation" WHERE id=$1"#;
    let attempts = r#"SELECT COUNT(*) AS n FROM "ComputeAttempt" WHERE "operationId"=$1 AND "payerId"='payer' AND role='workflow_api'"#;

    let admitted = format!("admitted-{}", flow_like_types::create_id());
    let context = api_attempt(&admitted);
    let admission = admit(admitted.clone(), "app-1", context.clone())
        .await
        .unwrap();
    assert_eq!(admission.runtime_ms, 10_000);
    for sql in [runs, lineage, operations, attempts] {
        assert_eq!(count(&db, sql, &admitted).await, 1, "{sql}");
    }
    let confirmed = context.admitted.lock().await.clone().unwrap();
    assert_eq!(confirmed.operation_id.as_deref(), Some(admitted.as_str()));
    assert_eq!(confirmed.payer_id.as_deref(), Some("payer"));

    // An unknown commit outcome re-runs the admission: it must find the committed
    // reservation instead of inserting the run a second time.
    let again = admit(admitted.clone(), "app-1", api_attempt("repeat"))
        .await
        .unwrap();
    assert_eq!(again.created_at, admission.created_at);
    assert_eq!(count(&db, runs, &admitted).await, 1);

    let rejected = format!("rejected-{}", flow_like_types::create_id());
    let context = api_attempt(&rejected);
    let error = admit(rejected.clone(), "app-inactive", context.clone())
        .await
        .err()
        .unwrap();
    assert_eq!(error.status(), axum::http::StatusCode::FORBIDDEN);
    for sql in [runs, lineage, operations] {
        assert_eq!(count(&db, sql, &rejected).await, 0, "{sql}");
    }
    assert!(context.admitted.lock().await.is_none());
    assert_eq!(
        count(
            &db,
            r#"SELECT COUNT(*) AS n FROM "ComputeAttempt" WHERE "requestId"=$1"#,
            &rejected
        )
        .await,
        0
    );

    execute(
        &db,
        &format!(r#"UPDATE "QuotaOperation" SET status='running' WHERE id='{admitted}'"#),
    )
    .await;
    let started = admit(admitted.clone(), "app-1", api_attempt("late"))
        .await
        .err()
        .unwrap();
    assert_eq!(started.status(), axum::http::StatusCode::CONFLICT);
    db.close().await.unwrap();
}

async fn enterprise_bot_budget(db: &DatabaseConnection, calls: i64) {
    let scope = crate::scoped_usage::BudgetScope::default_bot();
    db.execute_raw(Statement::from_sql_and_values(
        DatabaseBackend::Postgres,
        r#"INSERT INTO "UsageBudgetPolicy" (id,scope,"subjectId","adminLimits","updatedAt") VALUES ($1,'default_bot','',$2,0)"#,
        vec![scope.id().into(), json!({"aiCalls": calls}).to_string().into()],
    )).await.unwrap();
}

fn scoped_request(id: &str, group: &str, calls: i64) -> crate::quota::QuotaRequest {
    crate::quota::QuotaRequest {
        operation_id: id.into(),
        payer_id: "payer".into(),
        actor_id: Some("owner".into()),
        app_id: None,
        bot_id: Some("bot".into()),
        conversation_id: Some(group.into()),
        model_id: Some("model".into()),
        provider: Some("provider".into()),
        kind: "llm".into(),
        funding_class: "hosted".into(),
        execution_mode: "hosted_ai".into(),
        amounts: QuotaAmounts {
            ai_calls: calls,
            ..Default::default()
        },
        deadline: chrono::Utc::now() + chrono::Duration::minutes(5),
    }
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL database"]
async fn concurrent_bot_groups_share_the_enterprise_bot_budget() {
    let db = fixture().await;
    enterprise_bot_budget(&db, 6).await;
    let outcomes = join_all((0..10).map(|index| {
        let db = &db;
        async move {
            let request = scoped_request(&format!("scoped-{index}"), &format!("group-{index}"), 2);
            crate::db::retry_transaction(
                db,
                DbDialect::Postgres,
                None,
                &crate::db::RetryPolicy::idempotent(),
                move |txn| {
                    let mut request = request.clone();
                    Box::pin(
                        async move { crate::scoped_usage::reserve(txn, &mut request, false).await },
                    )
                },
            )
            .await
        }
    }))
    .await;
    assert_eq!(outcomes.iter().filter(|outcome| outcome.is_ok()).count(), 3);
    assert!(
        outcomes
            .iter()
            .filter_map(|outcome| outcome.as_ref().err())
            .all(|error| error.status() == axum::http::StatusCode::PAYMENT_REQUIRED)
    );
    let (used, reserved) =
        crate::scoped_usage::current_usage(&db, &crate::scoped_usage::BudgetScope::bot("bot"))
            .await
            .unwrap();
    assert_eq!(used.ai_calls, 0);
    assert_eq!(reserved.ai_calls, 6);
    let row = db
        .query_one_raw(Statement::from_string(
            DatabaseBackend::Postgres,
            r#"SELECT COUNT(*) AS total FROM "UsageBudgetReservation""#,
        ))
        .await
        .unwrap()
        .unwrap();
    // Each admitted request reserves both the bot and its group. Rejections leave neither row.
    assert_eq!(row.try_get::<i64>("", "total").unwrap(), 6);
    db.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL database"]
async fn bot_budget_settlement_replays_and_release_keep_scope_counters_consistent() {
    let db = fixture().await;
    enterprise_bot_budget(&db, 10).await;
    seed(&db, "scoped-settlement", "running").await;
    let txn = db.begin().await.unwrap();
    let mut request = scoped_request("scoped-settlement", "group", 10);
    request.amounts.runtime_ms = 1000;
    request.amounts.ai_cost_micros = 500;
    request.amounts.cloud_starts = 1;
    crate::scoped_usage::reserve(&txn, &mut request, false)
        .await
        .unwrap();
    txn.commit().await.unwrap();
    let actual = QuotaAmounts {
        ai_calls: 4,
        ..Default::default()
    };
    for _ in 0..2 {
        settle_with_db(
            &db,
            DbDialect::Postgres,
            "scoped-settlement",
            "complete",
            actual,
            true,
            json!({}),
        )
        .await
        .unwrap();
    }
    for scope in [
        crate::scoped_usage::BudgetScope::bot("bot"),
        crate::scoped_usage::BudgetScope::bot_group("bot", "group"),
    ] {
        let (used, reserved) = crate::scoped_usage::current_usage(&db, &scope)
            .await
            .unwrap();
        assert_eq!(used.ai_calls, 4);
        assert_eq!(reserved.ai_calls, 0);
    }
    // A retained link also lets a later administrator correction refund the same month.
    settle_with_db(
        &db,
        DbDialect::Postgres,
        "scoped-settlement",
        "refund",
        QuotaAmounts::default(),
        true,
        json!({"adjustment":true}),
    )
    .await
    .unwrap();
    let (used, reserved) =
        crate::scoped_usage::current_usage(&db, &crate::scoped_usage::BudgetScope::bot("bot"))
            .await
            .unwrap();
    assert_eq!(used.ai_calls, 0);
    assert_eq!(reserved.ai_calls, 0);
    db.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL database"]
async fn bot_runtime_admission_uses_the_smallest_available_scope_budget() {
    let db = fixture().await;
    for (scope, runtime) in [
        (crate::scoped_usage::BudgetScope::default_bot(), 60_000),
        (
            crate::scoped_usage::BudgetScope::bot_group("bot", "group"),
            20_000,
        ),
    ] {
        db.execute_raw(Statement::from_sql_and_values(DatabaseBackend::Postgres,
            r#"INSERT INTO "UsageBudgetPolicy" (id,scope,"subjectId","groupId","adminLimits","updatedAt") VALUES ($1,$2,$3,$4,$5,0)"#,
            vec![scope.id().into(),scope.scope.into(),scope.subject_id.into(),scope.group_id.into(),json!({"runtimeMs":runtime}).to_string().into()])).await.unwrap();
    }
    let mut request = scoped_request("runtime-one", "group", 0);
    request.amounts.runtime_ms = 900_000;
    let txn = db.begin().await.unwrap();
    crate::scoped_usage::reserve(&txn, &mut request, true)
        .await
        .unwrap();
    assert_eq!(request.amounts.runtime_ms, 20_000);
    txn.commit().await.unwrap();
    for scope in [
        crate::scoped_usage::BudgetScope::bot("bot"),
        crate::scoped_usage::BudgetScope::bot_group("bot", "group"),
    ] {
        let (_, reserved) = crate::scoped_usage::current_usage(&db, &scope)
            .await
            .unwrap();
        assert_eq!(reserved.runtime_ms, 20_000);
    }
    let mut another = scoped_request("runtime-two", "group", 0);
    another.amounts.runtime_ms = 900_000;
    let txn = db.begin().await.unwrap();
    let error = crate::scoped_usage::reserve(&txn, &mut another, true)
        .await
        .unwrap_err();
    assert_eq!(error.status(), axum::http::StatusCode::PAYMENT_REQUIRED);
    txn.rollback().await.unwrap();
    let (_, reserved) =
        crate::scoped_usage::current_usage(&db, &crate::scoped_usage::BudgetScope::bot("bot"))
            .await
            .unwrap();
    assert_eq!(reserved.runtime_ms, 20_000);
    db.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires a disposable PostgreSQL database"]
async fn one_recovery_pass_returns_an_expired_unclaimed_runs_app_budget() {
    let db = fixture().await;
    let app = crate::scoped_usage::BudgetScope::app("app");
    for (id, status) in [("unclaimed-run", "reserved"), ("claimed-run", "running")] {
        seed(&db, id, status).await;
        let mut request = crate::quota::QuotaRequest {
            app_id: Some("app".into()),
            bot_id: None,
            conversation_id: None,
            kind: "workflow".into(),
            amounts: QuotaAmounts {
                runtime_ms: 1000,
                ai_cost_micros: 500,
                ai_calls: 10,
                cloud_starts: 1,
            },
            ..scoped_request(id, "", 0)
        };
        let txn = db.begin().await.unwrap();
        crate::scoped_usage::reserve(&txn, &mut request, true)
            .await
            .unwrap();
        txn.commit().await.unwrap();
    }
    assert_eq!(
        crate::scoped_usage::current_usage(&db, &app)
            .await
            .unwrap()
            .1
            .runtime_ms,
        2000
    );
    assert_eq!(flag_stale(&db, 100).await.unwrap(), 2);
    assert_eq!(
        recover_unstarted_releases(&db, DbDialect::Postgres, 100)
            .await
            .unwrap(),
        1
    );
    let (used, reserved) = crate::scoped_usage::current_usage(&db, &app).await.unwrap();
    assert_eq!(used, QuotaAmounts::default());
    assert_eq!(
        reserved.runtime_ms, 1000,
        "a claimed run keeps its unknown cost"
    );
    db.close().await.unwrap();
}
