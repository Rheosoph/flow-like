//! Save an immutable dispatch before invoking Lambda. Recovery repeats delivery only.
use crate::{error::ApiError, state::AppState};
use flow_like_storage::{
    Path,
    object_store::{ObjectStoreExt, PutMode, PutOptions},
};
use sea_orm::{ConnectionTrait, FromQueryResult, Statement};

#[derive(Clone, Debug, FromQueryResult)]
pub struct DispatchIntent {
    pub id: String,
    #[sea_orm(from_alias = "jobId")]
    pub job_id: String,
    #[sea_orm(from_alias = "functionName")]
    pub function_name: String,
    #[sea_orm(from_alias = "tenantId")]
    pub tenant_id: Option<String>,
    #[sea_orm(from_alias = "payloadPath")]
    pub payload_path: String,
}
fn sql(query: &str, args: Vec<sea_orm::Value>) -> Statement {
    Statement::from_sql_and_values(sea_orm::DatabaseBackend::Postgres, query, args)
}
/// Stages the payload and inserts the dispatch intent directly in `sending` state
/// (already claimed for immediate delivery) when the workflow reservation is still
/// active, eliminating the separate `claim` round trip (2 SQL queries) on the happy path.
/// Returns `(intent, claimed_fresh)`.
pub async fn stage_and_claim(
    state: &AppState,
    id: &str,
    job_id: &str,
    function: &str,
    tenant: Option<&str>,
    payload: &[u8],
) -> Result<(DispatchIntent, bool), ApiError> {
    let path = Path::from(format!(
        "system/dispatch/{}/{}.json",
        blake3::hash(id.as_bytes()).to_hex(),
        blake3::hash(job_id.as_bytes()).to_hex()
    ));
    let bucket = &state.meta_bucket;
    match bucket
        .as_generic()
        .put_opts(
            &path,
            payload.to_vec().into(),
            PutOptions {
                mode: PutMode::Create,
                ..Default::default()
            },
        )
        .await
    {
        Ok(_) | Err(flow_like_storage::object_store::Error::AlreadyExists { .. }) => {}
        Err(error) => return Err(ApiError::internal_error(error.into())),
    }
    let now = chrono::Utc::now().timestamp_millis();
    let next_attempt = now + 60_000;
    // The payload is stored before the row so recovery never claims an intent it cannot read.
    // Inserting directly as `sending` when the QuotaOperation is reserved avoids the immediate
    // SELECT + UPDATE in `claim()`.
    if let Some(row) = state
        .db
        .query_one_raw(sql(
            "INSERT INTO \"CloudDispatchIntent\" (id,\"payerId\",\"jobId\",\"functionName\",\"tenantId\",\"payloadPath\",state,\"nextAttemptAt\",\"expiresAt\",attempts,\"createdAt\") SELECT $1::TEXT,\"payerId\",$2::TEXT,$3::TEXT,$4::TEXT,$5::TEXT,'sending',$7::BIGINT,deadline,1,$6::BIGINT FROM \"QuotaOperation\" WHERE id=$1::TEXT AND kind='workflow' AND status='reserved' AND \"cancelRequested\"=FALSE AND deadline>$6::BIGINT ON CONFLICT (id) DO NOTHING RETURNING id,\"jobId\",\"functionName\",\"tenantId\",\"payloadPath\"",
            vec![
                id.into(),
                job_id.into(),
                function.into(),
                tenant.map(str::to_owned).into(),
                path.to_string().into(),
                now.into(),
                next_attempt.into(),
            ],
        ))
        .await?
    {
        return Ok((DispatchIntent::from_query_result(&row, "")?, true));
    }
    // Fall back to existing intent or non-reserved QuotaOperation check.
    if let Some(row) = state
        .db
        .query_one_raw(sql(
            "SELECT id,\"jobId\",\"functionName\",\"tenantId\",\"payloadPath\" FROM \"CloudDispatchIntent\" WHERE id=$1",
            vec![id.into()],
        ))
        .await?
    {
        let intent = DispatchIntent::from_query_result(&row, "")?;
        if intent.payload_path != path.to_string() {
            let _ = bucket.as_generic().delete(&path).await;
        }
        return Ok((intent, false));
    }
    // Reservation may exist in a non-reserved state (e.g. already cancelled/expired); stage
    // as pending so `deliver_intent` -> `claim()` resolves it cleanly, or clean up if missing.
    if let Some(row) = state
        .db
        .query_one_raw(sql(
            "INSERT INTO \"CloudDispatchIntent\" (id,\"payerId\",\"jobId\",\"functionName\",\"tenantId\",\"payloadPath\",state,\"nextAttemptAt\",\"expiresAt\",attempts,\"createdAt\") SELECT $1::TEXT,\"payerId\",$2::TEXT,$3::TEXT,$4::TEXT,$5::TEXT,'pending',$6::BIGINT,deadline,0,$6::BIGINT FROM \"QuotaOperation\" WHERE id=$1::TEXT AND kind='workflow' ON CONFLICT (id) DO NOTHING RETURNING id,\"jobId\",\"functionName\",\"tenantId\",\"payloadPath\"",
            vec![
                id.into(),
                job_id.into(),
                function.into(),
                tenant.map(str::to_owned).into(),
                path.to_string().into(),
                now.into(),
            ],
        ))
        .await?
    {
        return Ok((DispatchIntent::from_query_result(&row, "")?, false));
    }
    let _ = bucket.as_generic().delete(&path).await;
    Err(ApiError::NOT_FOUND)
}

pub async fn stage(
    state: &AppState,
    id: &str,
    job_id: &str,
    function: &str,
    tenant: Option<&str>,
    payload: &[u8],
) -> Result<DispatchIntent, ApiError> {
    let path = Path::from(format!(
        "system/dispatch/{}/{}.json",
        blake3::hash(id.as_bytes()).to_hex(),
        blake3::hash(job_id.as_bytes()).to_hex()
    ));
    let bucket = &state.meta_bucket;
    match bucket
        .as_generic()
        .put_opts(
            &path,
            payload.to_vec().into(),
            PutOptions {
                mode: PutMode::Create,
                ..Default::default()
            },
        )
        .await
    {
        Ok(_) | Err(flow_like_storage::object_store::Error::AlreadyExists { .. }) => {}
        Err(error) => return Err(ApiError::internal_error(error.into())),
    }
    let now = chrono::Utc::now().timestamp_millis();
    // The payload is stored before the row so recovery never claims an intent it cannot read.
    // No row back means an intent already exists or the workflow reservation does not.
    if let Some(row) = state.db.query_one_raw(sql("INSERT INTO \"CloudDispatchIntent\" (id,\"payerId\",\"jobId\",\"functionName\",\"tenantId\",\"payloadPath\",state,\"nextAttemptAt\",\"expiresAt\",attempts,\"createdAt\") SELECT $1::TEXT,\"payerId\",$2::TEXT,$3::TEXT,$4::TEXT,$5::TEXT,'pending',$6::BIGINT,deadline,0,$6::BIGINT FROM \"QuotaOperation\" WHERE id=$1::TEXT AND kind='workflow' ON CONFLICT (id) DO NOTHING RETURNING id,\"jobId\",\"functionName\",\"tenantId\",\"payloadPath\"",vec![id.into(),job_id.into(),function.into(),tenant.map(str::to_owned).into(),path.to_string().into(),now.into()])).await? {
        return Ok(DispatchIntent::from_query_result(&row, "")?);
    }
    let Some(row) = state
        .db
        .query_one_raw(sql(
            "SELECT id,\"jobId\",\"functionName\",\"tenantId\",\"payloadPath\" FROM \"CloudDispatchIntent\" WHERE id=$1",
            vec![id.into()],
        ))
        .await?
    else {
        let _ = bucket.as_generic().delete(&path).await;
        return Err(ApiError::NOT_FOUND);
    };
    let intent = DispatchIntent::from_query_result(&row, "")?;
    // A repeated stage carries a new job id, so its payload is not the one the intent points at.
    if intent.payload_path != path.to_string() {
        let _ = bucket.as_generic().delete(&path).await;
    }
    Ok(intent)
}
pub async fn claim(state: &AppState, id: &str) -> Result<bool, ApiError> {
    let now = chrono::Utc::now().timestamp_millis();
    let op = state
        .db
        .query_one_raw(sql(
            "SELECT status FROM \"QuotaOperation\" WHERE id=$1 AND \"cancelRequested\"=FALSE AND deadline>$2",
            vec![id.into(),now.into()],
        ))
        .await?;
    if op
        .map(|r| r.try_get::<String>("", "status"))
        .transpose()?
        .as_deref()
        != Some("reserved")
    {
        state
            .db
            .execute_raw(sql(
                "UPDATE \"CloudDispatchIntent\" SET state='resolved' WHERE id=$1",
                vec![id.into()],
            ))
            .await?;
        return Ok(false);
    }
    Ok(state.db.execute_raw(sql("UPDATE \"CloudDispatchIntent\" SET state='sending',attempts=attempts+1,\"nextAttemptAt\"=$2 WHERE id=$1 AND state IN ('pending','sending') AND \"nextAttemptAt\"<=$3 AND \"expiresAt\">$3",vec![id.into(),(now+60_000).into(),now.into()])).await?.rows_affected()==1)
}
pub async fn accepted(state: &AppState, id: &str) -> Result<(), ApiError> {
    state
        .db
        .execute_raw(sql(
            "UPDATE \"CloudDispatchIntent\" SET state='accepted' WHERE id=$1",
            vec![id.into()],
        ))
        .await?;
    Ok(())
}
pub async fn due(state: &AppState) -> Result<Vec<DispatchIntent>, ApiError> {
    let now = chrono::Utc::now().timestamp_millis();
    // Split by state so each branch runs a clean index range scan on (state, nextAttemptAt).
    let rows = state
        .db
        .query_all_raw(sql(
            r#"SELECT id,"jobId","functionName","tenantId","payloadPath" FROM (
                SELECT id,"jobId","functionName","tenantId","payloadPath","nextAttemptAt" FROM (SELECT id,"jobId","functionName","tenantId","payloadPath","nextAttemptAt" FROM "CloudDispatchIntent" WHERE state='pending' AND "nextAttemptAt"<=$1 ORDER BY "nextAttemptAt" LIMIT 25) AS p
                UNION ALL
                SELECT id,"jobId","functionName","tenantId","payloadPath","nextAttemptAt" FROM (SELECT id,"jobId","functionName","tenantId","payloadPath","nextAttemptAt" FROM "CloudDispatchIntent" WHERE state='sending' AND "nextAttemptAt"<=$1 ORDER BY "nextAttemptAt" LIMIT 25) AS s
            ) AS due ORDER BY "nextAttemptAt" LIMIT 25"#,
            vec![now.into()],
        ))
        .await?;
    rows.iter()
        .map(|r| DispatchIntent::from_query_result(r, "").map_err(ApiError::from))
        .collect()
}
pub async fn payload(state: &AppState, intent: &DispatchIntent) -> Result<Vec<u8>, ApiError> {
    let response = state
        .meta_bucket
        .as_generic()
        .get(&Path::from(intent.payload_path.as_str()))
        .await?;
    if response.meta.size > 1_048_576 {
        return Err(ApiError::internal("Staged Lambda event exceeds its limit"));
    }
    Ok(response.bytes().await?.to_vec())
}

const DEFAULT_INTENT_RETENTION_DAYS: i64 = 14;
const PRUNE_CHUNK: i64 = 250;
const PRUNE_MAX_CHUNKS: usize = 20;

fn intent_retention_days() -> Option<i64> {
    match std::env::var("CLOUD_DISPATCH_INTENT_RETENTION_DAYS")
        .ok()
        .and_then(|v| v.trim().parse::<i64>().ok())
    {
        Some(0) => None,
        Some(days) if days > 0 => Some(days),
        _ => Some(DEFAULT_INTENT_RETENTION_DAYS),
    }
}

/// Removes completed (`accepted` / `resolved`) dispatch intents whose expiration
/// passed more than `CLOUD_DISPATCH_INTENT_RETENTION_DAYS` ago (default 14; 0 disables).
pub async fn prune_expired(
    db: &sea_orm::DatabaseConnection,
    dialect: crate::db::DbDialect,
) -> Result<u64, ApiError> {
    let Some(days) = intent_retention_days() else {
        return Ok(0);
    };
    let cutoff = chrono::Utc::now()
        .timestamp_millis()
        .saturating_sub(days.saturating_mul(86_400_000));
    let mut deleted = 0u64;
    let mut chunks = 0usize;
    for state_val in ["accepted", "resolved"] {
        while chunks < PRUNE_MAX_CHUNKS {
            let rows = db
                .query_all_raw(sql(
                    r#"SELECT id FROM "CloudDispatchIntent" WHERE state=$1 AND "expiresAt"<$2 ORDER BY "expiresAt" ASC LIMIT $3"#,
                    vec![state_val.into(), cutoff.into(), PRUNE_CHUNK.into()],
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
            let removed = crate::db::retry_transaction(
                db,
                dialect,
                None,
                &crate::db::RetryPolicy::idempotent(),
                move |txn| {
                    let ids = ids.clone();
                    Box::pin(async move {
                        let placeholders = crate::rolling_usage::placeholders(1, ids.len());
                        let values: Vec<sea_orm::Value> =
                            ids.into_iter().map(Into::into).collect();
                        let res = txn
                            .execute_raw(sql(
                                &format!(
                                    r#"DELETE FROM "CloudDispatchIntent" WHERE id IN ({placeholders})"#
                                ),
                                values,
                            ))
                            .await?;
                        Ok::<_, sea_orm::DbErr>(res.rows_affected())
                    })
                },
            )
            .await?;
            deleted += removed;
            chunks += 1;
            if (count as i64) < PRUNE_CHUNK {
                break;
            }
        }
    }
    Ok(deleted)
}

/// The staged dispatch of a run, if one exists.
pub async fn find(state: &AppState, id: &str) -> Result<Option<DispatchIntent>, ApiError> {
    let row = state
        .db
        .query_one_raw(sql(
            r#"SELECT id,"jobId","functionName","tenantId","payloadPath" FROM "CloudDispatchIntent" WHERE id=$1"#,
            vec![id.into()],
        ))
        .await?;
    row.map(|row| DispatchIntent::from_query_result(&row, "").map_err(ApiError::from))
        .transpose()
}
