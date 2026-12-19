//! Account quotas use retained counters and operation identities. External work
//! starts only after reservation commits; uncertain outcomes retain capacity.

use crate::{
    compute_attempts::AttemptReport,
    db::{DbDialect, RetryPolicy, coordination::coordinate, retry_transaction},
    entity::{execution_run, execution_run_caller_app, user},
    error::{ApiError, QuotaLimitDetails},
    state::AppState,
};
use chrono::{DateTime, Datelike, Months, TimeZone, Utc};
use flow_like::hub::UserTier;
use flow_like_storage::object_store::ObjectStoreExt;
use sea_orm::{
    ConnectionTrait, DatabaseConnection, DatabaseTransaction, EntityTrait, FromQueryResult,
    Statement,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tracing::Instrument;

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", default)]
pub struct QuotaAmounts {
    pub runtime_ms: i64,
    pub ai_cost_micros: i64,
    pub ai_calls: i64,
    pub cloud_starts: i64,
}

impl QuotaAmounts {
    fn values(self) -> [i64; 4] {
        [
            self.runtime_ms,
            self.ai_cost_micros,
            self.ai_calls,
            self.cloud_starts,
        ]
    }

    fn from_values(v: [i64; 4]) -> Self {
        Self {
            runtime_ms: v[0],
            ai_cost_micros: v[1],
            ai_calls: v[2],
            cloud_starts: v[3],
        }
    }

    pub(crate) fn checked_add(self, other: Self) -> Result<Self, ApiError> {
        let a = self.values();
        let b = other.values();
        let mut result = [0; 4];
        for i in 0..4 {
            result[i] = a[i]
                .checked_add(b[i])
                .ok_or_else(|| ApiError::internal("quota counter overflow"))?;
            if result[i] < 0 {
                return Err(ApiError::internal("quota counter underflow"));
            }
        }
        Ok(Self::from_values(result))
    }

    fn delta(self, previous: Self) -> Self {
        let a = self.values();
        let b = previous.values();
        Self::from_values(std::array::from_fn(|i| a[i] - b[i]))
    }

    fn bounded(self, maximum: Self) -> Self {
        let a = self.values();
        let b = maximum.values();
        Self::from_values(std::array::from_fn(|i| a[i].clamp(0, b[i])))
    }

    fn remaining(self, spent: Self) -> Self {
        let a = self.values();
        let b = spent.values();
        Self::from_values(std::array::from_fn(|i| (a[i] - b[i]).max(0)))
    }
}

/// What a settlement above the operation's admitted ceiling charges.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Overrun {
    /// Platform deadline overruns are recorded internally, never silently charged
    /// beyond the capacity authorized before execution.
    Capped,
    /// A hosted AI request without an output limit reserves only an estimate, so its
    /// cost is charged in full. Instance billing grants keep their consented ceiling.
    ChargeAiCost,
}

impl Overrun {
    fn charged(
        self,
        actual: QuotaAmounts,
        ceiling: QuotaAmounts,
        execution_mode: &str,
    ) -> QuotaAmounts {
        let capped = actual.bounded(ceiling);
        match self {
            Self::ChargeAiCost if execution_mode != "instance_hosted_ai" => QuotaAmounts {
                ai_cost_micros: actual.ai_cost_micros,
                ..capped
            },
            _ => capped,
        }
    }
}

const RESOURCES: [&str; 4] = [
    "cloud_runtime_ms",
    "hosted_ai_cost_micros",
    "hosted_ai_calls",
    "cloud_starts",
];
const UNITS: [&str; 4] = ["milliseconds", "eur_micros", "operations", "starts"];

#[derive(Clone, Debug)]
pub struct QuotaRequest {
    pub operation_id: String,
    pub payer_id: String,
    pub actor_id: Option<String>,
    pub app_id: Option<String>,
    pub bot_id: Option<String>,
    pub conversation_id: Option<String>,
    pub model_id: Option<String>,
    pub provider: Option<String>,
    pub kind: String,
    pub funding_class: String,
    pub execution_mode: String,
    pub amounts: QuotaAmounts,
    pub deadline: DateTime<Utc>,
}

#[derive(Clone, Debug, FromQueryResult)]
struct PeriodRow {
    id: String,
    #[sea_orm(from_alias = "periodStart")]
    period_start: i64,
    #[sea_orm(from_alias = "periodEnd")]
    period_end: i64,
    used: String,
    reserved: String,
    #[sea_orm(from_alias = "trackingStartedAt")]
    tracking_started_at: i64,
}

#[derive(Clone, Debug, FromQueryResult)]
struct OperationRow {
    #[allow(dead_code)]
    id: String,
    #[sea_orm(from_alias = "actorId")]
    actor_id: Option<String>,
    #[sea_orm(from_alias = "payerId")]
    payer_id: String,
    #[sea_orm(from_alias = "periodId")]
    period_id: String,
    #[sea_orm(from_alias = "appId")]
    app_id: Option<String>,
    #[sea_orm(from_alias = "botId")]
    bot_id: Option<String>,
    #[sea_orm(from_alias = "conversationId")]
    conversation_id: Option<String>,
    #[sea_orm(from_alias = "modelId")]
    model_id: Option<String>,
    provider: Option<String>,
    #[sea_orm(from_alias = "fundingClass")]
    funding_class: String,
    #[sea_orm(from_alias = "executionMode")]
    execution_mode: String,
    kind: String,
    status: String,
    ceiling: String,
    used: String,
    reserved: String,
    #[sea_orm(from_alias = "ownerId")]
    owner_id: Option<String>,
    deadline: i64,
    #[sea_orm(from_alias = "createdAt")]
    created_at: i64,
}

fn sql(statement: &str, values: Vec<sea_orm::Value>) -> Statement {
    Statement::from_sql_and_values(sea_orm::DatabaseBackend::Postgres, statement, values)
}

fn decode(value: &str) -> Result<QuotaAmounts, ApiError> {
    serde_json::from_str(value)
        .map_err(|e| ApiError::internal(format!("invalid quota counter: {e}")))
}

fn encode(value: QuotaAmounts) -> String {
    serde_json::to_string(&value).expect("integer quota serialization")
}

fn stamp(value: i64) -> String {
    DateTime::from_timestamp_millis(value)
        .unwrap_or(DateTime::<Utc>::UNIX_EPOCH)
        .to_rfc3339()
}

pub async fn resolve_payer(
    state: &AppState,
    actor_id: Option<&str>,
    app_id: Option<&str>,
) -> Result<String, ApiError> {
    if let Some(app_id) = app_id.filter(|id| !id.is_empty()) {
        return crate::capacity::payer_for_app(&state.db, app_id)
            .await?
            .ok_or_else(|| ApiError::forbidden("The app has no billing owner"));
    }
    actor_id
        .filter(|id| !id.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| ApiError::forbidden("A billing owner is required"))
}

pub async fn payer_plan(state: &AppState, payer_id: &str) -> Result<(String, UserTier), ApiError> {
    let payer = user::Entity::find_by_id(payer_id)
        .one(&state.db)
        .await?
        .ok_or(ApiError::NOT_FOUND)?;
    let plan = serde_json::to_value(&payer.tier)?
        .as_str()
        .ok_or_else(|| ApiError::internal("invalid account tier"))?
        .to_uppercase();
    let tier = state
        .platform_config
        .tiers
        .get(&plan)
        .cloned()
        .ok_or_else(|| ApiError::internal(format!("missing entitlement for {plan}")))?;
    Ok((plan, tier))
}

/// Month boundaries retain the original anniversary, including after February.
pub fn monthly_period(
    now: DateTime<Utc>,
    anchor: Option<DateTime<Utc>>,
) -> (DateTime<Utc>, DateTime<Utc>) {
    let Some(anchor) = anchor.filter(|anchor| *anchor <= now) else {
        let start = Utc
            .with_ymd_and_hms(now.year(), now.month(), 1, 0, 0, 0)
            .unwrap();
        return (start, start.checked_add_months(Months::new(1)).unwrap());
    };
    let mut months = ((now.year() - anchor.year()) * 12 + now.month() as i32
        - anchor.month() as i32)
        .max(0) as u32;
    let anniversary = |months| anchor.checked_add_months(Months::new(months)).unwrap();
    if anniversary(months) > now {
        months = months.saturating_sub(1);
    }
    (anniversary(months), anniversary(months + 1))
}

fn limits(tier: &UserTier) -> QuotaAmounts {
    QuotaAmounts {
        runtime_ms: tier.max_runtime_ms,
        ai_cost_micros: tier.max_ai_cost_micros,
        ai_calls: tier.max_llm_calls.map(i64::from).unwrap_or(-1),
        cloud_starts: i64::from(tier.max_remote_executions),
    }
}

async fn period<C: ConnectionTrait>(db: &C, id: &str) -> Result<PeriodRow, ApiError> {
    let row = db
        .query_one_raw(sql(
            "SELECT * FROM \"QuotaPeriod\" WHERE id = $1",
            vec![id.into()],
        ))
        .await?
        .ok_or_else(|| ApiError::internal("quota period missing"))?;
    Ok(PeriodRow::from_query_result(&row, "")?)
}

async fn operation<C: ConnectionTrait>(db: &C, id: &str) -> Result<Option<OperationRow>, ApiError> {
    db.query_one_raw(sql(
        "SELECT * FROM \"QuotaOperation\" WHERE id = $1",
        vec![id.into()],
    ))
    .await?
    .map(|r| OperationRow::from_query_result(&r, "").map_err(ApiError::from))
    .transpose()
}

pub async fn operation_payer(state: &AppState, id: &str) -> Result<String, ApiError> {
    let row = state
        .db
        .query_one_raw(sql(
            r#"SELECT "payerId" FROM "QuotaOperation" WHERE id = $1"#,
            vec![id.into()],
        ))
        .await?
        .ok_or(ApiError::NOT_FOUND)?;
    Ok(row.try_get("", "payerId")?)
}

/// The funding class of a running assistant operation that `actor_id` started, `None` for any
/// other operation: a device may settle only what the hub reserved for its owner's turn.
pub(crate) async fn running_assistant_funding(
    state: &AppState,
    operation_id: &str,
    actor_id: &str,
) -> Result<Option<String>, ApiError> {
    Ok(operation(&state.db, operation_id)
        .await?
        .filter(|row| {
            row.kind == "assistant"
                && row.status == "running"
                && row.actor_id.as_deref() == Some(actor_id)
        })
        .map(|row| row.funding_class))
}

/// When an assistant operation that `actor_id` started ends (unix milliseconds) and whether it
/// still runs; `None` for any other operation.
pub(crate) async fn assistant_window<C: ConnectionTrait>(
    db: &C,
    operation_id: &str,
    actor_id: &str,
) -> Result<Option<(i64, bool)>, ApiError> {
    Ok(operation(db, operation_id)
        .await?
        .filter(|row| row.kind == "assistant" && row.actor_id.as_deref() == Some(actor_id))
        .map(|row| (row.deadline, row.status == "running")))
}

async fn find_active_period<C: ConnectionTrait>(
    db: &C,
    payer: &str,
    now: DateTime<Utc>,
) -> Result<Option<PeriodRow>, ApiError> {
    db.query_one_raw(sql(
        "SELECT * FROM \"QuotaPeriod\" WHERE \"payerId\" = $1 AND \"periodEnd\" > $2 AND \"periodStart\" <= $2 ORDER BY \"periodEnd\" DESC LIMIT 1",
        vec![payer.into(), now.timestamp_millis().into()],
    )).await?.map(|row| PeriodRow::from_query_result(&row, "").map_err(ApiError::from)).transpose()
}

async fn active_period(
    txn: &DatabaseTransaction,
    payer: &str,
    now: DateTime<Utc>,
    anchor: Option<DateTime<Utc>>,
) -> Result<PeriodRow, ApiError> {
    if let Some(row) = find_active_period(txn, payer, now).await? {
        return Ok(row);
    }
    let (mut start, end) = monthly_period(now, anchor);
    // A new paid anchor must not reopen time that was already counted on Free.
    if let Some(row) = txn.query_one_raw(sql("SELECT \"periodEnd\" FROM \"QuotaPeriod\" WHERE \"payerId\" = $1 ORDER BY \"periodEnd\" DESC LIMIT 1", vec![payer.into()])).await? {
        let previous: i64 = row.try_get("", "periodEnd")?;
        if previous > start.timestamp_millis() && previous <= now.timestamp_millis() {
            start = DateTime::from_timestamp_millis(previous).ok_or_else(|| ApiError::internal("invalid quota boundary"))?;
        }
    }
    let id = format!("{payer}:{}", start.timestamp_millis());
    let zero = encode(QuotaAmounts::default());
    txn.execute_raw(sql("INSERT INTO \"QuotaPeriod\" (id, \"payerId\", \"periodStart\", \"periodEnd\", used, reserved, \"updatedAt\",\"trackingStartedAt\") VALUES ($1,$2,$3,$4,$5,$5,$6,$6)", vec![id.clone().into(), payer.into(), start.timestamp_millis().into(), end.timestamp_millis().into(), zero.into(), now.timestamp_millis().into()])).await?;
    period(txn, &id).await
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ReserveMode {
    /// The caller resolved the payer; the fence only verifies it.
    Fixed,
    /// The payer is resolved under the ownership fence and `payer_id` is ignored.
    ResolvePayer,
    /// Also bounds `runtime_ms` by the allowance read under the account lock.
    CloudRuntime,
    /// The placement's explicit sponsorship supplies the payer, independently of app ownership.
    Instance,
}

/// A run row that commits with its cloud admission: no reservation exists
/// without its run, and a rejected admission leaves no run behind.
#[derive(Clone, Debug)]
pub struct RunRecord {
    pub run: execution_run::ActiveModel,
    pub caller_apps: Vec<execution_run_caller_app::ActiveModel>,
}

impl RunRecord {
    async fn insert(&self, txn: &DatabaseTransaction) -> Result<(), ApiError> {
        execution_run::Entity::insert(self.run.clone())
            .exec_without_returning(txn)
            .await?;
        if !self.caller_apps.is_empty() {
            execution_run_caller_app::Entity::insert_many(self.caller_apps.clone())
                .exec_without_returning(txn)
                .await?;
        }
        Ok(())
    }
}

/// Rows written in the reservation transaction of a new operation.
#[derive(Clone, Default)]
struct AdmissionRecords {
    run: Option<RunRecord>,
    attempt: Option<crate::compute_attempts::AttemptReport>,
}

struct Admission {
    payer_id: String,
    amounts: QuotaAmounts,
    created_at: i64,
    /// This transaction created the operation and wrote its records.
    fresh: bool,
}

pub async fn reserve(state: &AppState, request: QuotaRequest) -> Result<(), ApiError> {
    reserve_as(state, request, ReserveMode::Fixed, None)
        .await
        .map(|_| ())
}

/// Resolves the billing owner like `resolve_payer`, inside the reservation
/// transaction, and returns it. `request.payer_id` is ignored.
pub async fn reserve_for_owner(
    state: &AppState,
    request: QuotaRequest,
) -> Result<String, ApiError> {
    Ok(reserve_as(state, request, ReserveMode::ResolvePayer, None)
        .await?
        .payer_id)
}

pub(crate) async fn reserve_instance(
    state: &AppState,
    request: QuotaRequest,
    usage: &crate::instances::VerifiedInstanceUsage,
    required_model_tier: &str,
) -> Result<String, ApiError> {
    reserve_instance_with_db(
        &state.db,
        state.db_dialect,
        &state.platform_config.tiers,
        request,
        usage,
        required_model_tier,
    )
    .await
}

pub(crate) async fn reserve_instance_with_db(
    db: &DatabaseConnection,
    dialect: DbDialect,
    tiers: &flow_like::hub::UserTiers,
    mut request: QuotaRequest,
    usage: &crate::instances::VerifiedInstanceUsage,
    required_model_tier: &str,
) -> Result<String, ApiError> {
    if request.actor_id.as_deref() != Some(usage.delegated_user_id.as_str())
        || request.app_id != usage.app_id
        || request.bot_id.is_some()
        || request.conversation_id.is_some()
        || request.model_id.as_deref() != Some(usage.model_id.as_str())
        || !matches!(
            request.kind.as_str(),
            "llm" | "embedding" | "image_generation" | "audio_transcription" | "audio_speech"
        )
        || request.funding_class != "hosted"
        || request.execution_mode != "instance_hosted_ai"
        || request.amounts.ai_calls != 1
        || request.amounts.runtime_ms != 0
        || request.amounts.cloud_starts != 0
    {
        return Err(ApiError::forbidden(
            "Instance usage attribution does not match its grant",
        ));
    }
    request.payer_id = usage.payer_id.clone();
    Ok(reserve_as_with_db(
        db,
        dialect,
        tiers,
        request,
        ReserveMode::Instance,
        Some((usage.clone(), required_model_tier.to_owned())),
        AdmissionRecords::default(),
    )
    .await?
    .payer_id)
}

async fn reserve_as(
    state: &AppState,
    request: QuotaRequest,
    mode: ReserveMode,
    instance: Option<(crate::instances::VerifiedInstanceUsage, String)>,
) -> Result<Admission, ApiError> {
    reserve_as_with_db(
        &state.db,
        state.db_dialect,
        &state.platform_config.tiers,
        request,
        mode,
        instance,
        AdmissionRecords::default(),
    )
    .await
}

async fn reserve_as_with_db(
    db: &DatabaseConnection,
    dialect: DbDialect,
    tiers: &flow_like::hub::UserTiers,
    request: QuotaRequest,
    mode: ReserveMode,
    instance: Option<(crate::instances::VerifiedInstanceUsage, String)>,
    records: AdmissionRecords,
) -> Result<Admission, ApiError> {
    if request.amounts.values().iter().any(|v| *v < 0)
        || request.operation_id.is_empty()
        || (request.conversation_id.is_some() && request.bot_id.is_none())
    {
        return Err(ApiError::bad_request("Invalid quota reservation"));
    }
    if request.funding_class != "hosted"
        && (request.amounts.ai_calls != 0 || request.amounts.ai_cost_micros != 0)
    {
        return Err(ApiError::internal(
            "customer-funded operations cannot consume hosted AI",
        ));
    }
    let tiers = tiers.clone();
    let enforce = enforcing();
    retry_transaction(db, dialect, None, &RetryPolicy::idempotent(), move |txn| {
        let mut request = request.clone(); let tiers = tiers.clone(); let instance = instance.clone(); let records = records.clone();
        Box::pin(async move {
            if mode == ReserveMode::Instance {
                if instance.is_none() { return Err(ApiError::internal("Instance grant authorization is missing")); }
            } else if let Some(app_id)=request.app_id.clone() {
                flow_like_db::coordination::app_capacity(txn,&app_id).await?;
                let owner=crate::capacity::payer_for_app(txn,&app_id).await?;
                if mode==ReserveMode::Fixed {
                    if owner.as_deref()!=Some(request.payer_id.as_str()) {
                        return Err(ApiError::conflict("App billing ownership changed. Retry the operation."));
                    }
                } else {
                    request.payer_id=owner.ok_or_else(||ApiError::forbidden("The app has no billing owner"))?;
                }
            } else if mode!=ReserveMode::Fixed {
                request.payer_id=request.actor_id.clone().filter(|id|!id.is_empty()).ok_or_else(||ApiError::forbidden("A billing owner is required"))?;
            }
            coordinate(txn, "account-quota", &[&request.payer_id]).await?;
            if let Some((usage, required_model_tier)) = &instance {
                crate::instances::reserve_budget(txn, usage, &request.operation_id, request.amounts.ai_cost_micros, required_model_tier, &tiers).await?;
            }
            if let Some(existing) = operation(txn, &request.operation_id).await? {
                if mode == ReserveMode::CloudRuntime {
                    return cloud_readmission(existing, &request);
                }
                let ceiling = decode(&existing.ceiling)?;
                // A cloud ceiling is derived below, so a repeated admission keeps the committed one.
                let expected = if mode==ReserveMode::CloudRuntime { QuotaAmounts { runtime_ms: ceiling.runtime_ms, ..request.amounts } } else { request.amounts };
                if existing.payer_id != request.payer_id || existing.app_id != request.app_id || existing.bot_id != request.bot_id || existing.conversation_id != request.conversation_id || existing.kind != request.kind || existing.actor_id != request.actor_id || existing.model_id != request.model_id || existing.provider != request.provider || existing.funding_class != request.funding_class || existing.execution_mode != request.execution_mode || ceiling != expected {
                    return Err(ApiError::conflict("Operation identity already has a different reservation"));
                }
                require_live_instance_proof(instance.as_ref())?;
                return Ok(Admission { payer_id: request.payer_id, amounts: ceiling, created_at: existing.created_at, fresh: false });
            }
            // Billing webhooks use this account lock too. Read the entitlement
            // after acquiring it so a concurrent downgrade cannot admit old caps.
            let payer = txn.query_one_raw(sql("SELECT tier::text AS tier,status::text AS status,\"billingPeriodAnchor\" FROM \"User\" WHERE id=$1", vec![request.payer_id.clone().into()])).await?.ok_or(ApiError::NOT_FOUND)?;
            if payer.try_get::<String>("", "status")? != "ACTIVE" {
                return Err(ApiError::forbidden("Billing account is not active"));
            }
            let plan=payer.try_get::<String>("", "tier")?.to_uppercase();
            let tier=tiers.get(&plan).cloned().ok_or_else(||ApiError::internal(format!("missing entitlement for {plan}")))?;
            let anchor=payer.try_get::<Option<DateTime<chrono::FixedOffset>>>("", "billingPeriodAnchor")?.map(|d|d.with_timezone(&Utc));
            let now = Utc::now();
            if request.deadline <= now { return Err(ApiError::bad_request("Reservation deadline has expired")); }
            let period = active_period(txn, &request.payer_id, now, anchor).await?;
            let used = decode(&period.used)?;
            let reserved = decode(&period.reserved)?;
            if mode==ReserveMode::CloudRuntime {
                request.amounts.runtime_ms = if !enforce || tier.max_runtime_ms < 0 { 900_000 } else { tier.max_runtime_ms.saturating_sub(used.runtime_ms.saturating_add(reserved.runtime_ms)).clamp(1, 900_000) };
            }
            let next = used.checked_add(reserved)?.checked_add(request.amounts)?;
            for (i, limit) in limits(&tier).values().into_iter().enumerate() {
                if enforce && limit >= 0 && next.values()[i] > limit {
                    return Err(ApiError::quota_exceeded(QuotaLimitDetails {
                        resource: RESOURCES[i].into(), scope: "account".into(), payer_id: request.payer_id.clone(), plan,
                        required_model_tier: None,
                        used: used.values()[i], reserved: reserved.values()[i], requested: request.amounts.values()[i], limit,
                        unit: UNITS[i].into(), period_end: Some(stamp(period.period_end)),
                        actions: vec!["view_usage".into(), "upgrade".into(), if i == 1 || i == 2 { "use_own_model" } else { "run_locally" }.into()],
                    }));
                }
            }
            if request.amounts.cloud_starts > 0 {
                let active = reserve_cloud_slot(txn, &request.payer_id).await?;
                if enforce && tier.max_concurrent_executions >= 0 && active >= i64::from(tier.max_concurrent_executions) {
                    return Err(ApiError::quota_exceeded(QuotaLimitDetails {
                        resource: "concurrent_cloud_executions".into(), scope: "account".into(), payer_id: request.payer_id.clone(), plan,
                        required_model_tier: None,
                        used: active, reserved: 0, requested: 1, limit: tier.max_concurrent_executions.into(), unit: "executions".into(), period_end: None,
                        actions: vec!["wait".into(), "view_usage".into(), "upgrade".into(), "run_locally".into()],
                    }));
                }
            }
            crate::scoped_usage::reserve(txn, &mut request, mode == ReserveMode::CloudRuntime).await?;
            let admitted = Admission { payer_id: request.payer_id.clone(), amounts: request.amounts, created_at: now.timestamp_millis(), fresh: true };

            let amounts = encode(request.amounts);
            let entitlement_version=blake3::hash(&serde_json::to_vec(&tier)?).to_hex().to_string();
            txn.execute_raw(sql("INSERT INTO \"QuotaOperation\" (id,\"payerId\",\"periodId\",\"actorId\",\"appId\",\"modelId\",provider,kind,\"fundingClass\",\"executionMode\",status,ceiling,used,reserved,deadline,\"createdAt\",\"updatedAt\",generation,plan,\"entitlementVersion\",\"botId\",\"conversationId\") VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,'reserved',$11,$12,$11,$13,$14,$14,0,$15,$16,$17,$18)", vec![
                request.operation_id.into(), request.payer_id.into(), period.id.clone().into(), request.actor_id.into(), request.app_id.into(), request.model_id.into(), request.provider.into(), request.kind.into(), request.funding_class.into(), request.execution_mode.into(), amounts.into(), encode(QuotaAmounts::default()).into(), request.deadline.timestamp_millis().into(), now.timestamp_millis().into(),
                plan.into(),entitlement_version.into(), request.bot_id.into(), request.conversation_id.into(),
            ])).await?;
            txn.execute_raw(sql("UPDATE \"QuotaPeriod\" SET reserved=$2,\"updatedAt\"=$3 WHERE id=$1", vec![period.id.into(), encode(reserved.checked_add(request.amounts)?).into(), now.timestamp_millis().into()])).await?;
            if let Some(run) = &records.run {
                run.insert(txn).await?;
            }
            if let Some(attempt) = records.attempt {
                crate::compute_attempts::record_in(txn, AttemptReport { payer_id: Some(admitted.payer_id.clone()), ..attempt }).await?;
            }
            require_live_instance_proof(instance.as_ref())?;
            Ok(admitted)
        })
    }).await
}

fn require_live_instance_proof(
    instance: Option<&(crate::instances::VerifiedInstanceUsage, String)>,
) -> Result<(), ApiError> {
    if instance.is_some_and(|(usage, _)| usage.proof_expires_at <= Utc::now().timestamp()) {
        return Err(ApiError::unauthorized(
            "Instance request proof expired before admission",
        ));
    }
    Ok(())
}

// The returned count is the occupancy before this reservation. A rejected
// admission rolls back the increment with the rest of its transaction.
pub(crate) async fn reserve_cloud_slot(
    txn: &DatabaseTransaction,
    payer: &str,
) -> Result<i64, ApiError> {
    let row = txn
        .query_one_raw(sql(
            r#"INSERT INTO "QuotaAccount" ("payerId",active) VALUES ($1,1)
           ON CONFLICT ("payerId") DO UPDATE SET active="QuotaAccount".active+1 RETURNING active"#,
            vec![payer.into()],
        ))
        .await?
        .ok_or_else(|| ApiError::internal("quota account missing"))?;
    Ok(row.try_get::<i64>("", "active")? - 1)
}

pub async fn mark_started(state: &AppState, operation_id: &str) -> Result<bool, ApiError> {
    Ok(mark_started_payer(state, operation_id).await?.is_some())
}

/// Marks a reserved operation as running and returns its `payerId` when this
/// caller claimed it, avoiding a second lookup in the worker.
pub async fn mark_started_payer(
    state: &AppState,
    operation_id: &str,
) -> Result<Option<String>, ApiError> {
    let Some(op) = operation(&state.db, operation_id).await? else {
        return Ok(None);
    };
    if op.execution_mode == "instance_hosted_ai" {
        let started = mark_instance_started(state, operation_id, op.payer_id.clone()).await?;
        return Ok(started.then_some(op.payer_id));
    }
    let result = state.db.execute_raw(sql("UPDATE \"QuotaOperation\" SET status='running',\"ownerId\"=$1,generation=generation+1,\"updatedAt\"=$2 WHERE id=$1 AND status='reserved' AND deadline>$2 AND \"cancelRequested\"=FALSE", vec![operation_id.into(), Utc::now().timestamp_millis().into()])).await?;
    if result.rows_affected() == 0 {
        let cancelled = state
            .db
            .query_one_raw(sql(
                "SELECT id FROM \"QuotaOperation\" WHERE id=$1 AND status='reserved' AND \"cancelRequested\"=TRUE",
                vec![operation_id.into()],
            ))
            .await?
            .is_some();
        if cancelled {
            release_unstarted(state, operation_id, "Cancelled before work started").await?;
        }
        return Ok(None);
    }
    Ok(Some(op.payer_id))
}

async fn mark_instance_started(
    state: &AppState,
    operation_id: &str,
    payer_id: String,
) -> Result<bool, ApiError> {
    mark_instance_started_with_db(
        &state.db,
        state.db_dialect,
        &state.platform_config.tiers,
        operation_id,
        payer_id,
    )
    .await
}

pub(crate) async fn mark_instance_started_with_db(
    db: &DatabaseConnection,
    dialect: DbDialect,
    tiers: &flow_like::hub::UserTiers,
    operation_id: &str,
    payer_id: String,
) -> Result<bool, ApiError> {
    let operation_id_owned = operation_id.to_owned();
    let tiers = tiers.clone();
    let result = retry_transaction(
        db,
        dialect,
        None,
        &RetryPolicy::idempotent(),
        move |txn| {
            let id = operation_id_owned.clone();
            let payer = payer_id.clone();
            let tiers = tiers.clone();
            Box::pin(async move {
                coordinate(txn, "account-quota", &[&payer]).await?;
                let current = operation(txn, &id).await?.ok_or(ApiError::NOT_FOUND)?;
                if current.payer_id != payer || current.execution_mode != "instance_hosted_ai" {
                    return Err(ApiError::forbidden("Instance start does not match its reservation"));
                }
                if current.status != "reserved" {
                    return Ok(false);
                }
                let result = txn.execute_raw(sql(
                    "UPDATE \"QuotaOperation\" SET status='running',\"ownerId\"=$1,generation=generation+1,\"updatedAt\"=$2 WHERE id=$1 AND status='reserved' AND deadline>$2 AND \"cancelRequested\"=FALSE",
                    vec![id.clone().into(), Utc::now().timestamp_millis().into()],
                )).await?;
                if result.rows_affected() != 1 {
                    return Ok(false);
                }
                crate::instances::authorize_start(txn, &id, &tiers).await?;
                if current.deadline <= Utc::now().timestamp_millis() {
                    return Err(ApiError::conflict("Instance work expired before dispatch"));
                }
                Ok(true)
            })
        },
    ).await;
    // No provider work has started. A failed authority check or expired/cancelled
    // reservation may release its capacity; a competing running worker is fenced.
    if !matches!(result, Ok(true)) {
        release_unstarted_with_db(
            db,
            dialect,
            operation_id,
            "Instance work did not pass its start authorization",
        )
        .await?;
    }
    result
}

/// A repeated admission of the same run keeps its committed reservation.
fn cloud_readmission(
    existing: OperationRow,
    request: &QuotaRequest,
) -> Result<Admission, ApiError> {
    if existing.app_id != request.app_id
        || existing.bot_id != request.bot_id
        || existing.conversation_id != request.conversation_id
        || existing.kind != request.kind
        || existing.actor_id != request.actor_id
        || existing.execution_mode != request.execution_mode
    {
        return Err(ApiError::forbidden(
            "Execution reservation does not match this app",
        ));
    }
    if existing.status != "reserved" {
        return Err(ApiError::conflict(
            "This cloud run was already started or completed",
        ));
    }
    Ok(Admission {
        amounts: decode(&existing.ceiling)?,
        payer_id: existing.payer_id,
        created_at: existing.created_at,
        fresh: false,
    })
}

pub struct CloudAdmission {
    pub runtime_ms: u64,
    pub created_at: i64,
}

const WORKFLOW_ATTEMPT_ROLE: &str = "workflow_api";
const WORKFLOW_ATTEMPT_COST_CLASS: &str = "workflow_compute";

/// Reserves a cloud run in one transaction together with its `run` row and the
/// API's compute attempt. A run id seen before returns its committed admission.
pub async fn reserve_cloud(
    state: &AppState,
    request: &crate::execution::DispatchRequest,
    mode: &str,
    run: Option<RunRecord>,
) -> Result<CloudAdmission, ApiError> {
    reserve_cloud_with_db(
        &state.db,
        state.db_dialect,
        &state.platform_config.tiers,
        request,
        mode,
        run,
    )
    .await
}

pub(crate) async fn reserve_cloud_with_db(
    db: &DatabaseConnection,
    dialect: DbDialect,
    tiers: &flow_like::hub::UserTiers,
    request: &crate::execution::DispatchRequest,
    mode: &str,
    run: Option<RunRecord>,
) -> Result<CloudAdmission, ApiError> {
    let claim = crate::compute_attempts::AttemptClaim::current().await;
    let attempt = |payer_id: &str, claim: &crate::compute_attempts::AttemptClaim| {
        claim.report(
            &request.run_id,
            payer_id,
            WORKFLOW_ATTEMPT_ROLE,
            WORKFLOW_ATTEMPT_COST_CLASS,
        )
    };
    let records = AdmissionRecords {
        run,
        attempt: claim.as_ref().map(|claim| attempt("", claim)),
    };
    let admission = reserve_as_with_db(
        db,
        dialect,
        tiers,
        cloud_quota_request(request, mode)?,
        ReserveMode::CloudRuntime,
        None,
        records,
    )
    .instrument(tracing::info_span!(
        target: "flow_like::observability",
        "quota.reserve_cloud",
        run_id = %request.run_id,
        execution_mode = mode
    ))
    .await?;
    if let Some(claim) = claim.filter(|_| admission.fresh) {
        let report = attempt(&admission.payer_id, &claim);
        claim.confirm(report);
    }
    Ok(CloudAdmission {
        runtime_ms: admission.amounts.runtime_ms as u64,
        created_at: admission.created_at,
    })
}

fn cloud_quota_request(
    request: &crate::execution::DispatchRequest,
    mode: &str,
) -> Result<QuotaRequest, ApiError> {
    let claims = crate::execution::verify_execution_jwt(&request.jwt).map_err(|_| {
        ApiError::forbidden("A verified executor identity is required for cloud admission")
    })?;
    if claims.token_type != crate::execution::TokenType::Executor
        || claims.run_id != request.run_id
        || claims.app_id != request.app_id
    {
        return Err(ApiError::forbidden(
            "Executor identity does not match the requested run",
        ));
    }
    Ok(QuotaRequest {
        operation_id: request.run_id.clone(),
        payer_id: String::new(),
        actor_id: Some(request.user_id.clone()),
        app_id: Some(request.app_id.clone()),
        bot_id: claims.bot_id,
        conversation_id: claims.conv_id,
        model_id: None,
        provider: None,
        kind: "workflow".into(),
        funding_class: "cloud".into(),
        execution_mode: mode.into(),
        amounts: QuotaAmounts {
            cloud_starts: 1,
            ..Default::default()
        },
        deadline: Utc::now() + cloud_start_window(mode),
    })
}

/// How long a cloud run may take to claim its reservation. A realtime run is
/// handed to its executor while the dispatch waits, so a reservation still
/// unclaimed after minutes was never delivered; a queued run may wait a day.
fn cloud_start_window(mode: &str) -> chrono::Duration {
    if mode == "realtime" {
        chrono::Duration::minutes(10)
    } else {
        chrono::Duration::hours(24)
    }
}

pub fn enforcing() -> bool {
    std::env::var("FLOW_LIKE_QUOTA_MODE").as_deref() != Ok("shadow")
}

pub fn receipt_path(operation_id: &str) -> flow_like_storage::Path {
    flow_like_storage::Path::from(format!(
        "system/quota/{}/terminal.json",
        blake3::hash(operation_id.as_bytes()).to_hex()
    ))
}

/// A receipt URL lives until 24 hours after its operation was admitted.
pub fn receipt_ttl(created_at: i64, now: i64) -> Result<std::time::Duration, ApiError> {
    let seconds = created_at.saturating_add(86_400_000).saturating_sub(now) / 1000;
    if seconds <= 0 {
        return Err(ApiError::conflict("Cloud dispatch admission has expired"));
    }
    Ok(std::time::Duration::from_secs(seconds as u64))
}

pub(crate) async fn runtime_receipt_candidates(
    db: &DatabaseConnection,
    now: i64,
) -> Result<Vec<String>, ApiError> {
    db.query_all_raw(sql("SELECT id FROM \"QuotaOperation\" WHERE status IN ('running','unknown') AND kind='workflow' AND \"nextReceiptCheckAt\"<=$1 ORDER BY \"nextReceiptCheckAt\",id LIMIT 50", vec![now.into()])).await?.into_iter().map(|row|row.try_get("","id").map_err(ApiError::from)).collect()
}

/// Claims each operation for one receipt check in a single statement. A receipt
/// upload URL expires 24 hours after admission (`receipt_ttl`); after that a
/// missing receipt can no longer appear, so the check repeats daily, not every
/// ten minutes.
pub(crate) async fn claim_runtime_receipt_checks(
    db: &DatabaseConnection,
    ids: &[String],
    now: i64,
) -> Result<Vec<String>, ApiError> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let mut values: Vec<sea_orm::Value> = vec![now.into()];
    values.extend(ids.iter().map(|id| id.clone().into()));
    db.query_all_raw(sql(
        &format!(
            r#"UPDATE "QuotaOperation" SET "nextReceiptCheckAt"=$1+CASE WHEN "createdAt">$1-86400000 THEN 600000 ELSE 86400000 END WHERE id IN ({}) AND status IN ('running','unknown') AND "nextReceiptCheckAt"<=$1 RETURNING id"#,
            crate::rolling_usage::placeholders(2, ids.len())
        ),
        values,
    ))
    .await?
    .into_iter()
    .map(|row| row.try_get("", "id").map_err(ApiError::from))
    .collect()
}

#[cfg(test)]
pub(crate) async fn schedule_runtime_receipt_retry(
    db: &DatabaseConnection,
    id: &str,
    now: i64,
) -> Result<bool, ApiError> {
    Ok(!claim_runtime_receipt_checks(db, &[id.to_owned()], now)
        .await?
        .is_empty())
}

async fn read_runtime_receipt(state: &AppState, id: &str) -> Result<Option<Value>, ApiError> {
    let read = async {
        let result = match state.meta_bucket.as_generic().get(&receipt_path(id)).await {
            Ok(value) => value,
            Err(flow_like_storage::object_store::Error::NotFound { .. }) => return Ok(None),
            Err(error) => return Err(ApiError::from(error)),
        };
        if result.meta.size > 16_384 {
            return Err(ApiError::internal("Runtime receipt exceeds its size limit"));
        }
        Ok(Some(serde_json::from_slice(&result.bytes().await?)?))
    };
    flow_like_types::tokio::time::timeout(std::time::Duration::from_secs(2), read)
        .await
        .map_err(|_| ApiError::internal("Runtime receipt read timed out after 2 s"))?
}

/// Replay retained worker measurements when its SQL callback was unavailable.
pub async fn reconcile_runtime_receipts(state: &AppState) -> Result<u64, ApiError> {
    use futures::StreamExt;
    let started = std::time::Instant::now();
    let now = Utc::now().timestamp_millis();
    let ids = runtime_receipt_candidates(&state.db, now).await?;
    // Advance before reading, including missing or invalid receipts, so an
    // unresolved older run cannot starve newer terminal measurements.
    let claimed = claim_runtime_receipt_checks(&state.db, &ids, now).await?;
    let reads = futures::stream::iter(claimed)
        .map(|id| async move {
            let read = read_runtime_receipt(state, &id).await;
            (id, read)
        })
        .buffer_unordered(8)
        .collect::<Vec<_>>()
        .await;
    let mut reconciled = 0;
    for (id, read) in reads {
        if started.elapsed() > std::time::Duration::from_secs(20) {
            break;
        }
        let value = match read {
            Ok(Some(value)) => value,
            Ok(None) => continue,
            Err(error) => {
                tracing::warn!(operation_id=%id,%error,"Cannot read runtime receipt; retry scheduled");
                continue;
            }
        };
        if let (Some(attempt), Some(runtime)) =
            (value["attempt_id"].as_str(), value["runtime_ms"].as_u64())
        {
            match finish_cloud(
                state,
                &id,
                attempt,
                runtime,
                value["status"].as_str().unwrap_or("unknown"),
            )
            .await
            {
                Ok(()) => reconciled += 1,
                Err(error) => {
                    tracing::warn!(operation_id=%id,?error,"Cannot reconcile runtime receipt; retry scheduled")
                }
            }
        } else {
            tracing::warn!(operation_id=%id,"Invalid runtime receipt; retry scheduled");
        }
    }
    Ok(reconciled)
}

pub async fn claim_cloud(
    state: &AppState,
    run_id: &str,
    attempt_id: &str,
    limit_ms: u64,
) -> Result<bool, ApiError> {
    claim_cloud_with_db(&state.db, run_id, attempt_id, limit_ms).await
}

pub(crate) async fn claim_cloud_with_db(
    db: &DatabaseConnection,
    run_id: &str,
    attempt_id: &str,
    limit_ms: u64,
) -> Result<bool, ApiError> {
    let now = Utc::now().timestamp_millis();
    let deadline = now.saturating_add(limit_ms as i64).saturating_add(120_000);
    // Single-round-trip fast path: QuotaAmounts always serializes `runtimeMs` first,
    // so the LIKE prefix guarantees an exact match without a pre-read SELECT.
    let ceiling_prefix = format!(r#"{{"runtimeMs":{limit_ms},%"#);
    let claimed = db
        .query_one_raw(sql(
            r#"UPDATE "QuotaOperation" SET status='running',"ownerId"=$2,generation=generation+1,deadline=$3,"updatedAt"=$4 WHERE id=$1 AND kind='workflow' AND status='reserved' AND deadline>$4 AND "cancelRequested"=FALSE AND ceiling LIKE $5 RETURNING id"#,
            vec![
                run_id.into(),
                attempt_id.into(),
                deadline.into(),
                now.into(),
                ceiling_prefix.into(),
            ],
        ))
        .await?;
    if claimed.is_some() {
        return Ok(true);
    }
    let Some(row) = db
        .query_one_raw(sql(
            r#"SELECT kind, ceiling, status, "ownerId" FROM "QuotaOperation" WHERE id=$1"#,
            vec![run_id.into()],
        ))
        .await?
    else {
        return Err(ApiError::forbidden("Execution has no quota reservation"));
    };
    let kind: String = row.try_get("", "kind")?;
    let ceiling: String = row.try_get("", "ceiling")?;
    if kind != "workflow" || decode(&ceiling)?.runtime_ms != limit_ms as i64 {
        return Err(ApiError::forbidden(
            "Execution quota does not match its signed limit",
        ));
    }
    let status: String = row.try_get("", "status")?;
    if status == "reserved" {
        // Fallback when stored ceiling JSON uses non-canonical field order or spacing.
        let retry = db
            .query_one_raw(sql(
                r#"UPDATE "QuotaOperation" SET status='running',"ownerId"=$2,generation=generation+1,deadline=$3,"updatedAt"=$4 WHERE id=$1 AND kind='workflow' AND status='reserved' AND deadline>$4 AND "cancelRequested"=FALSE RETURNING id"#,
                vec![run_id.into(), attempt_id.into(), deadline.into(), now.into()],
            ))
            .await?;
        if retry.is_some() {
            return Ok(true);
        }
        let refreshed = db
            .query_one_raw(sql(
                r#"SELECT status, "ownerId" FROM "QuotaOperation" WHERE id=$1"#,
                vec![run_id.into()],
            ))
            .await?
            .ok_or(ApiError::NOT_FOUND)?;
        return Ok(refreshed.try_get::<String>("", "status")? == "running"
            && refreshed
                .try_get::<Option<String>>("", "ownerId")?
                .as_deref()
                == Some(attempt_id));
    }
    Ok(status == "running"
        && row.try_get::<Option<String>>("", "ownerId")?.as_deref() == Some(attempt_id))
}

pub async fn finish_cloud(
    state: &AppState,
    run_id: &str,
    attempt_id: &str,
    runtime_ms: u64,
    status: &str,
) -> Result<(), ApiError> {
    finish_cloud_with_compute(state, run_id, attempt_id, runtime_ms, status, None)
        .await
        .map(|_| ())
}

/// Settles a cloud workflow run and optionally records its bundled compute attempt
/// inside the same transaction, avoiding a second `QuotaOperation` lookup and DSQL commit.
/// Refused evidence does not hold back the settlement: the result is `Some(false)` then,
/// `Some(true)` when it was recorded and `None` without evidence.
pub async fn finish_cloud_with_compute(
    state: &AppState,
    run_id: &str,
    attempt_id: &str,
    runtime_ms: u64,
    status: &str,
    mut compute_attempt: Option<AttemptReport>,
) -> Result<Option<bool>, ApiError> {
    let row = state
        .db
        .query_one_raw(sql(
            "SELECT \"ownerId\",\"executionMode\",\"payerId\" FROM \"QuotaOperation\" WHERE id=$1",
            vec![run_id.into()],
        ))
        .await?
        .ok_or(ApiError::NOT_FOUND)?;
    if row.try_get::<Option<String>>("", "ownerId")?.as_deref() != Some(attempt_id) {
        return Err(ApiError::forbidden(
            "Execution quota belongs to another worker",
        ));
    }
    let payer_id: String = row.try_get("", "payerId")?;
    if let Some(report) = compute_attempt.as_mut() {
        report.payer_id = Some(payer_id.clone());
    }
    let terminal = Terminal {
        run_id,
        owner_id: attempt_id,
        payer_id,
        runtime_ms,
        status,
        measured_by: "worker",
    };
    if row.try_get::<String>("", "executionMode")? == "realtime" {
        complete_realtime_run(state, &terminal).await?;
    }
    settle_terminal_with_compute(&state.db, state.db_dialect, terminal, compute_attempt).await
}

/// Settles a claimed run from the runtime its execution manager measured, for
/// when the worker's own settlement did not arrive. All terminal settlements
/// share one revision, so whichever lands first stands. An unclaimed
/// reservation is left alone: a queued run may still be redelivered.
pub async fn finish_supervised(
    state: &AppState,
    run_id: &str,
    runtime_ms: u64,
    status: &str,
) -> Result<bool, ApiError> {
    let row = state
        .db
        .query_one_raw(sql(
            "SELECT status,kind,\"ownerId\",\"executionMode\",\"payerId\" FROM \"QuotaOperation\" WHERE id=$1",
            vec![run_id.into()],
        ))
        .await?
        .ok_or(ApiError::NOT_FOUND)?;
    if row.try_get::<String>("", "kind")? != "workflow" {
        return Err(ApiError::forbidden(
            "Only workflow runs have a supervised runtime",
        ));
    }
    let owner: Option<String> = row.try_get("", "ownerId")?;
    let (Some(owner), "running" | "unknown") =
        (owner, row.try_get::<String>("", "status")?.as_str())
    else {
        return Ok(false);
    };
    let terminal = Terminal {
        run_id,
        owner_id: &owner,
        payer_id: row.try_get("", "payerId")?,
        runtime_ms,
        status,
        measured_by: "manager",
    };
    if row.try_get::<String>("", "executionMode")? == "realtime" {
        complete_realtime_run(state, &terminal).await?;
    }
    settle_terminal(&state.db, state.db_dialect, terminal).await?;
    Ok(true)
}

struct Terminal<'a> {
    run_id: &'a str,
    owner_id: &'a str,
    payer_id: String,
    runtime_ms: u64,
    status: &'a str,
    measured_by: &'static str,
}

/// A realtime run has no queue lease that completes it, so its settlement does.
/// A run that already ended keeps its status.
async fn complete_realtime_run(state: &AppState, terminal: &Terminal<'_>) -> Result<(), ApiError> {
    crate::execution::update_run_on_completion_with_runtime(
        &crate::audit::ExecutionAuditContext::from(state),
        terminal.run_id,
        crate::execution::completed_run_status(Some(terminal.status)),
        if terminal.status == "completed" { 0 } else { 4 },
        Some(terminal.runtime_ms),
        &crate::execution::run_summary::RunSummary::default(),
        None,
    )
    .await?;
    Ok(())
}

async fn settle_terminal(
    db: &DatabaseConnection,
    dialect: DbDialect,
    terminal: Terminal<'_>,
) -> Result<(), ApiError> {
    settle_terminal_with_compute(db, dialect, terminal, None)
        .await
        .map(|_| ())
}

async fn settle_terminal_with_compute(
    db: &DatabaseConnection,
    dialect: DbDialect,
    terminal: Terminal<'_>,
    compute_attempt: Option<AttemptReport>,
) -> Result<Option<bool>, ApiError> {
    settle_for_payer_with_compute(
        db,
        dialect,
        terminal.run_id,
        terminal.payer_id,
        "workflow-terminal",
        QuotaAmounts {
            runtime_ms: i64::try_from(terminal.runtime_ms).unwrap_or(i64::MAX),
            cloud_starts: 1,
            ..Default::default()
        },
        true,
        json!({"status":terminal.status,"measuredRuntimeMs":terminal.runtime_ms,"workerOwnerId":terminal.owner_id,"measuredBy":terminal.measured_by}),
        Overrun::Capped,
        compute_attempt,
    )
    .await
}

/// Time a claimed run's receipt gets after its deadline before the run's own
/// record settles it.
const RUN_RECORD_GRACE_MS: i64 = 15 * 60 * 1000;
/// Maximum age past deadline to inspect `unknown` workflows against `ExecutionRun`.
/// Older rows whose run never completed stay at their ceiling without being re-scanned forever.
const RUN_RECORD_MAX_AGE_MS: i64 = 7 * 24 * 60 * 60 * 1000;

/// Settles claimed runs that went `unknown` without a receipt from the start
/// and end their run record holds. Runs whose record never ended keep their
/// full ceiling: nothing shows how long they ran.
pub async fn settle_from_run_records(
    db: &DatabaseConnection,
    dialect: DbDialect,
    limit: u64,
) -> Result<u64, ApiError> {
    let cutoff = Utc::now()
        .timestamp_millis()
        .saturating_sub(RUN_RECORD_GRACE_MS);
    let earliest = cutoff.saturating_sub(RUN_RECORD_MAX_AGE_MS);
    let rows = db.query_all_raw(sql(r#"SELECT q.id,q."ownerId",q."payerId",r.status::text AS "runStatus",r."startedAt",r."completedAt" FROM "QuotaOperation" q JOIN "ExecutionRun" r ON r.id=q.id WHERE q.status='unknown' AND q.kind='workflow' AND q."ownerId" IS NOT NULL AND q.deadline>=$2 AND q.deadline<$1 AND r."completedAt" IS NOT NULL ORDER BY q.deadline LIMIT $3"#,
        vec![cutoff.into(), earliest.into(), (limit.clamp(1, 500) as i64).into()])).await?;
    let mut settled = 0;
    for row in rows {
        let id: String = row.try_get("", "id")?;
        let owner: String = row.try_get("", "ownerId")?;
        let status = row.try_get::<String>("", "runStatus")?.to_ascii_lowercase();
        let completed: DateTime<chrono::FixedOffset> = row.try_get("", "completedAt")?;
        let started: Option<DateTime<chrono::FixedOffset>> = row.try_get("", "startedAt")?;
        let runtime_ms = started
            .map(|started| (completed - started).num_milliseconds().max(0) as u64)
            .unwrap_or_default();
        let terminal = Terminal {
            run_id: &id,
            owner_id: &owner,
            payer_id: row.try_get("", "payerId")?,
            runtime_ms,
            status: &status,
            measured_by: "run_record",
        };
        match settle_terminal(db, dialect, terminal).await {
            Ok(()) => settled += 1,
            Err(error) => {
                tracing::warn!(operation_id=%id,?error,"Cannot settle a run from its record; retry scheduled")
            }
        }
    }
    Ok(settled)
}

/// A stop request does not imply that the worker has stopped or that its cost is zero.
pub async fn request_cloud_cancellation(state: &AppState, run_id: &str) -> Result<bool, ApiError> {
    crate::payments::node::cancel_run(state, run_id, "RUN_CANCELED").await?;
    let result = state.db.execute_raw(sql("UPDATE \"QuotaOperation\" SET \"cancelRequested\"=TRUE,\"updatedAt\"=$2 WHERE id=$1 AND kind='workflow' AND status IN ('reserved','running','unknown')", vec![run_id.into(),Utc::now().timestamp_millis().into()])).await?;
    Ok(result.rows_affected() > 0)
}

pub async fn cloud_should_continue(
    state: &AppState,
    run_id: &str,
    attempt_id: &str,
) -> Result<bool, ApiError> {
    let row = state.db.query_one_raw(sql("SELECT status,\"ownerId\",\"cancelRequested\",deadline FROM \"QuotaOperation\" WHERE id=$1 AND kind='workflow'",vec![run_id.into()])).await?.ok_or(ApiError::NOT_FOUND)?;
    Ok(
        row.try_get::<Option<String>>("", "ownerId")?.as_deref() == Some(attempt_id)
            && matches!(
                row.try_get::<String>("", "status")?.as_str(),
                "running" | "unknown"
            )
            && !row.try_get::<bool>("", "cancelRequested")?
            && row.try_get::<i64>("", "deadline")? > Utc::now().timestamp_millis(),
    )
}

pub async fn settle(
    state: &AppState,
    operation_id: &str,
    revision: &str,
    actual: QuotaAmounts,
    finalized: bool,
    detail: Value,
) -> Result<(), ApiError> {
    settle_with_db(
        &state.db,
        state.db_dialect,
        operation_id,
        revision,
        actual,
        finalized,
        detail,
    )
    .await
}

/// [`settle`] for a hosted AI request, whose provider cost is charged in full even
/// above the reservation.
pub async fn settle_hosted_ai(
    state: &AppState,
    operation_id: &str,
    revision: &str,
    actual: QuotaAmounts,
    finalized: bool,
    detail: Value,
) -> Result<(), ApiError> {
    settle_operation(
        &state.db,
        state.db_dialect,
        operation_id,
        revision,
        actual,
        finalized,
        detail,
        Overrun::ChargeAiCost,
    )
    .await
}

pub async fn settle_with_db(
    db: &DatabaseConnection,
    dialect: DbDialect,
    operation_id: &str,
    revision: &str,
    actual: QuotaAmounts,
    finalized: bool,
    detail: Value,
) -> Result<(), ApiError> {
    settle_operation(
        db,
        dialect,
        operation_id,
        revision,
        actual,
        finalized,
        detail,
        Overrun::Capped,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn settle_operation(
    db: &DatabaseConnection,
    dialect: DbDialect,
    operation_id: &str,
    revision: &str,
    actual: QuotaAmounts,
    finalized: bool,
    detail: Value,
    overrun: Overrun,
) -> Result<(), ApiError> {
    if actual.values().iter().any(|v| *v < 0) {
        return Err(ApiError::bad_request("Usage cannot be negative"));
    }
    let Some(initial) = operation(db, operation_id).await? else {
        return Ok(());
    };
    settle_for_payer(
        db,
        dialect,
        operation_id,
        initial.payer_id,
        revision,
        actual,
        finalized,
        detail,
        overrun,
    )
    .await
}

/// `payer_id` is the operation's own payer, which never changes after admission,
/// and `actual` is non-negative.
#[allow(clippy::too_many_arguments)]
async fn settle_for_payer(
    db: &DatabaseConnection,
    dialect: DbDialect,
    operation_id: &str,
    payer_id: String,
    revision: &str,
    actual: QuotaAmounts,
    finalized: bool,
    detail: Value,
    overrun: Overrun,
) -> Result<(), ApiError> {
    settle_for_payer_with_compute(
        db,
        dialect,
        operation_id,
        payer_id,
        revision,
        actual,
        finalized,
        detail,
        overrun,
        None,
    )
    .await
    .map(|_| ())
}

/// The quota commits whether or not `compute_attempt` is accepted; the result says
/// which, as [`crate::compute_attempts::record_in_savepoint`] does.
#[allow(clippy::too_many_arguments)]
async fn settle_for_payer_with_compute(
    db: &DatabaseConnection,
    dialect: DbDialect,
    operation_id: &str,
    payer_id: String,
    revision: &str,
    actual: QuotaAmounts,
    finalized: bool,
    detail: Value,
    overrun: Overrun,
    compute_attempt: Option<AttemptReport>,
) -> Result<Option<bool>, ApiError> {
    let operation_id = operation_id.to_owned();
    let event_id = format!("{operation_id}:{revision}");
    retry_transaction(db, dialect, None, &RetryPolicy::idempotent(), move |txn| {
        let operation_id = operation_id.clone(); let event_id = event_id.clone(); let payer = payer_id.clone(); let detail = detail.clone(); let compute_attempt = compute_attempt.clone();
        Box::pin(async move {
            coordinate(txn, "account-quota", &[&payer]).await?;
            if txn.query_one_raw(sql("SELECT id FROM \"QuotaEvent\" WHERE id=$1", vec![event_id.clone().into()])).await?.is_some() {
                return crate::compute_attempts::record_in_savepoint(txn, compute_attempt).await;
            }
            let op = operation(txn, &operation_id).await?.ok_or_else(|| ApiError::internal("quota operation missing"))?;
            if let Some(owner) = detail.get("workerOwnerId").and_then(Value::as_str)
                && op.owner_id.as_deref() != Some(owner) { return Err(ApiError::forbidden("A reconciled operation rejects stale worker settlement")); }
            if op.status == "finalized" && !finalized {
                return crate::compute_attempts::record_in_savepoint(txn, compute_attempt).await;
            }
            let period = period(txn, &op.period_id).await?;
            let used_before = decode(&op.used)?;
            let reserved_before = decode(&op.reserved)?;
            let ceiling = decode(&op.ceiling)?;
            let used = overrun.charged(actual, ceiling, &op.execution_mode);
            // Ordinary reports are cumulative. Only an explicit internal adjustment
            // may reduce a prior debit; a delayed callback must never issue a refund.
            if detail.get("adjustment").and_then(Value::as_bool) != Some(true)
                && used.values().iter().zip(used_before.values()).any(|(new, old)| *new < old)
            {
                return Err(ApiError::conflict("Cumulative usage cannot decrease without an explicit adjustment"));
            }
            let is_final = finalized || op.status == "finalized";
            let reserved = if is_final { QuotaAmounts::default() } else { ceiling.remaining(used) };
            if op.execution_mode == "instance_hosted_ai" {
                crate::instances::settle_budget(txn, &operation_id, used.ai_cost_micros, is_final).await?;
            }
            let delta = used.delta(used_before);
            let period_used = decode(&period.used)?.checked_add(delta)?;
            let reserved_delta = reserved.delta(reserved_before);
            let period_reserved = decode(&period.reserved)?.checked_add(reserved_delta)?;
            crate::scoped_usage::settle(txn, &operation_id, delta, reserved_delta).await?;
            let now = Utc::now().timestamp_millis();
            txn.execute_raw(sql("UPDATE \"QuotaPeriod\" SET used=$2,reserved=$3,\"updatedAt\"=$4 WHERE id=$1", vec![period.id.into(), encode(period_used).into(), encode(period_reserved).into(), now.into()])).await?;
            // Finalization makes retained receipts eligible for cleanup after private inputs expired.
            txn.execute_raw(sql("UPDATE \"QuotaOperation\" SET used=$2,reserved=$3,\"payloadsDeletedAt\"=CASE WHEN $4='finalized' AND status!='finalized' THEN NULL ELSE \"payloadsDeletedAt\" END,status=$4,\"updatedAt\"=$5 WHERE id=$1", vec![operation_id.clone().into(), encode(used).into(), encode(reserved).into(), if is_final { "finalized" } else { "unknown" }.into(), now.into()])).await?;
            if detail.get("administrative").and_then(Value::as_bool)==Some(true) {
                txn.execute_raw(sql("UPDATE \"QuotaOperation\" SET \"ownerId\"=$2,generation=generation+1 WHERE id=$1",vec![operation_id.clone().into(),format!("adjusted:{event_id}").into()])).await?;
            }
            if is_final && op.status != "finalized" && ceiling.cloud_starts > 0 {
                txn.execute_raw(sql("UPDATE \"QuotaAccount\" SET active=active-1 WHERE \"payerId\"=$1 AND active>0", vec![payer.clone().into()])).await?;
            }
            txn.execute_raw(sql("INSERT INTO \"QuotaEvent\" (id,\"operationId\",\"payerId\",actual,detail,\"createdAt\") VALUES ($1,$2,$3,$4,$5,$6)", vec![event_id.into(), operation_id.into(), payer.clone().into(), encode(actual).into(), detail.to_string().into(), now.into()])).await?;
            let day = stamp(op.created_at)[..10].to_owned();
            let dimensions = json!([payer,day,op.app_id,op.model_id,op.provider,op.funding_class,op.execution_mode]);
            let rollup_id = blake3::hash(dimensions.to_string().as_bytes()).to_hex().to_string();
            let old = txn.query_one_raw(sql("SELECT used FROM \"QuotaDailyUsage\" WHERE id=$1", vec![rollup_id.clone().into()])).await?;
            let new = match old { Some(row) => decode(&row.try_get::<String>("", "used")?)?.checked_add(delta)?, None => QuotaAmounts::default().checked_add(delta)? };
            txn.execute_raw(sql("INSERT INTO \"QuotaDailyUsage\" (id,\"payerId\",day,\"appId\",\"modelId\",provider,\"fundingClass\",\"executionMode\",used,\"updatedAt\") VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10) ON CONFLICT (id) DO UPDATE SET used=EXCLUDED.used,\"updatedAt\"=EXCLUDED.\"updatedAt\"", vec![rollup_id.into(), payer.into(), day.into(), op.app_id.into(), op.model_id.into(), op.provider.into(), op.funding_class.into(), op.execution_mode.into(), encode(new).into(), now.into()])).await?;
            crate::compute_attempts::record_in_savepoint(txn, compute_attempt).await
        })
    }).await
}

pub async fn release_unstarted(
    state: &AppState,
    operation_id: &str,
    reason: &str,
) -> Result<(), ApiError> {
    release_unstarted_with_db(&state.db, state.db_dialect, operation_id, reason).await
}

/// A published delivery intent may already be accepted by Lambda. Preserve it.
pub async fn release_failed_dispatch(
    state: &AppState,
    operation_id: &str,
    reason: &str,
) -> Result<(), ApiError> {
    if state
        .db
        .query_one_raw(sql(
            "SELECT id FROM \"CloudDispatchIntent\" WHERE id=$1",
            vec![operation_id.into()],
        ))
        .await?
        .is_none()
    {
        release_unstarted(state, operation_id, reason).await?;
    }
    Ok(())
}

pub async fn release_unstarted_with_db(
    db: &DatabaseConnection,
    dialect: DbDialect,
    operation_id: &str,
    reason: &str,
) -> Result<(), ApiError> {
    // The durable releasing state fences workers and lets a later retry complete
    // settlement if the process stops between these transactions.
    let changed = db.execute_raw(sql("UPDATE \"QuotaOperation\" SET status='releasing' WHERE id=$1 AND (status IN ('reserved','releasing') OR (status='unknown' AND \"ownerId\" IS NULL AND deadline<$2))", vec![operation_id.into(),Utc::now().timestamp_millis().into()])).await?;
    if changed.rows_affected() == 1 {
        settle_with_db(
            db,
            dialect,
            operation_id,
            "unstarted",
            QuotaAmounts::default(),
            true,
            json!({"reason":reason,"notStarted":true}),
        )
        .await?;
        if let Some(row) = db
            .query_one_raw(sql(
                "SELECT kind FROM \"QuotaOperation\" WHERE id=$1",
                vec![operation_id.into()],
            ))
            .await?
            && matches!(
                row.try_get::<String>("", "kind")?.as_str(),
                "llm" | "embedding" | "image_generation" | "audio_transcription" | "audio_speech"
            )
        {
            crate::usage_accounting::release_unstarted_hosted(db, dialect, operation_id).await?;
        }
    }
    Ok(())
}

pub async fn recover_unstarted_releases(
    db: &DatabaseConnection,
    dialect: DbDialect,
    limit: u64,
) -> Result<u64, ApiError> {
    let lim = limit.clamp(1, 500) as i64;
    // Split per status so each branch uses QuotaOperation_status_deadline_idx
    // instead of an OR scan across all statuses.
    let rows = db.query_all_raw(sql(
        r#"SELECT id FROM (
            SELECT id, deadline FROM (SELECT id, deadline FROM "QuotaOperation" WHERE status='releasing' ORDER BY deadline LIMIT $1) AS rel
            UNION ALL
            SELECT id, deadline FROM (SELECT id, deadline FROM "QuotaOperation" WHERE status='unknown' AND "ownerId" IS NULL AND deadline<$2 ORDER BY deadline LIMIT $1) AS unk
        ) AS due ORDER BY deadline LIMIT $1"#,
        vec![lim.into(), Utc::now().timestamp_millis().into()],
    )).await?;
    let mut recovered = 0;
    for row in rows {
        let id: String = row.try_get("", "id")?;
        release_unstarted_with_db(db, dialect, &id, "recovered interrupted release").await?;
        recovered += 1;
    }
    Ok(recovered)
}

const DEFAULT_QUOTA_OP_RETENTION_DAYS: i64 = 90;
const QUOTA_PRUNE_CHUNK: i64 = 200;
const QUOTA_PRUNE_MAX_CHUNKS: usize = 20;

fn quota_operation_retention_days() -> Option<i64> {
    match std::env::var("QUOTA_OPERATION_RETENTION_DAYS")
        .ok()
        .and_then(|v| v.trim().parse::<i64>().ok())
    {
        Some(0) => None,
        Some(days) if days > 0 => Some(days),
        _ => Some(DEFAULT_QUOTA_OP_RETENTION_DAYS),
    }
}

/// Removes finalized `QuotaOperation` rows (whose private S3 payloads are already deleted)
/// along with their `QuotaEvent` and `UsageBudgetReservation` rows once older than
/// `QUOTA_OPERATION_RETENTION_DAYS` (default 90; 0 disables). Aggregated rollups
/// (`QuotaPeriod`, `QuotaDailyUsage`, `UsageBudgetPeriod`) are never deleted here.
pub async fn prune_finalized(db: &DatabaseConnection, dialect: DbDialect) -> Result<u64, ApiError> {
    let Some(days) = quota_operation_retention_days() else {
        return Ok(0);
    };
    let cutoff = Utc::now()
        .timestamp_millis()
        .saturating_sub(days.saturating_mul(86_400_000));
    let mut deleted = 0u64;
    for _ in 0..QUOTA_PRUNE_MAX_CHUNKS {
        let rows = db
            .query_all_raw(sql(
                r#"SELECT id FROM "QuotaOperation" WHERE status='finalized' AND "payloadsDeletedAt" IS NOT NULL AND "updatedAt"<$1 ORDER BY "updatedAt" ASC LIMIT $2"#,
                vec![cutoff.into(), QUOTA_PRUNE_CHUNK.into()],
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
                let event_values: Vec<sea_orm::Value> =
                    ids.iter().cloned().map(Into::into).collect();
                txn.execute_raw(sql(
                    &format!(
                        r#"DELETE FROM "QuotaEvent" WHERE "operationId" IN ({placeholders})"#
                    ),
                    event_values,
                ))
                .await?;
                let res_values: Vec<sea_orm::Value> =
                    ids.iter().cloned().map(Into::into).collect();
                txn.execute_raw(sql(
                    &format!(
                        r#"DELETE FROM "UsageBudgetReservation" WHERE "operationId" IN ({placeholders})"#
                    ),
                    res_values,
                ))
                .await?;
                let op_values: Vec<sea_orm::Value> = ids.into_iter().map(Into::into).collect();
                let res = txn
                    .execute_raw(sql(
                        &format!(r#"DELETE FROM "QuotaOperation" WHERE id IN ({placeholders})"#),
                        op_values,
                    ))
                    .await?;
                Ok::<_, sea_orm::DbErr>(res.rows_affected())
            })
        })
        .await?;
        deleted += removed;
        if (count as i64) < QUOTA_PRUNE_CHUNK {
            break;
        }
    }
    Ok(deleted)
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ResourceUsage {
    pub resource: String,
    pub used: i64,
    pub reserved: i64,
    pub limit: i64,
    pub remaining: Option<i64>,
    pub unit: String,
    pub threshold: u8,
}

fn resource_usage(
    resource: &str,
    used: i64,
    reserved: i64,
    limit: i64,
    unit: &str,
) -> ResourceUsage {
    let threshold = if limit < 0 {
        0
    } else if used >= limit {
        100
    } else if i128::from(used) * 100 >= i128::from(limit) * 90 {
        90
    } else if i128::from(used) * 100 >= i128::from(limit) * 75 {
        75
    } else {
        0
    };
    ResourceUsage {
        resource: resource.into(),
        used,
        reserved,
        limit,
        remaining: (limit >= 0).then(|| limit.saturating_sub(used).saturating_sub(reserved).max(0)),
        unit: unit.into(),
        threshold,
    }
}

pub async fn summary(
    state: &AppState,
    payer_id: &str,
    days: i64,
    include_history: bool,
) -> Result<Value, ApiError> {
    let summary = summary_with_db(
        &state.db,
        state.db_dialect,
        &state.platform_config.tiers,
        payer_id,
        days,
        include_history,
    )
    .await?;
    if summary["warnings"]
        .as_array()
        .is_some_and(|warnings| !warnings.is_empty())
    {
        state.channels.publish_realtime_invalidation(payer_id).await;
    }
    Ok(summary)
}

pub(crate) async fn summary_with_db(
    db: &DatabaseConnection,
    dialect: DbDialect,
    tiers: &flow_like::hub::UserTiers,
    payer_id: &str,
    days: i64,
    include_history: bool,
) -> Result<Value, ApiError> {
    let account = db.query_one_raw(sql(
        "SELECT u.tier::text AS plan,u.\"billingPeriodAnchor\",COALESCE(a.active,0) AS active FROM \"User\" u LEFT JOIN \"QuotaAccount\" a ON a.\"payerId\"=u.id WHERE u.id=$1",
        vec![payer_id.into()],
    )).await?.ok_or(ApiError::NOT_FOUND)?;
    let plan = account.try_get::<String>("", "plan")?.to_uppercase();
    let tier = tiers
        .get(&plan)
        .ok_or_else(|| ApiError::internal(format!("missing entitlement for {plan}")))?;
    let active = account.try_get::<i64>("", "active")?;
    // Existing periods are immutable in their boundaries. Only first use or a
    // renewal needs the account fence; ordinary dashboard reads do not write.
    let row = match find_active_period(db, payer_id, Utc::now()).await? {
        Some(row) => row,
        None => {
            let anchor = account
                .try_get::<Option<DateTime<chrono::FixedOffset>>>("", "billingPeriodAnchor")?
                .map(|date| date.with_timezone(&Utc));
            let id = payer_id.to_owned();
            retry_transaction(db, dialect, None, &RetryPolicy::idempotent(), move |txn| {
                let id = id.clone();
                Box::pin(async move {
                    coordinate(txn, "account-quota", &[&id]).await?;
                    active_period(txn, &id, Utc::now(), anchor).await
                })
            })
            .await?
        }
    };
    let used = decode(&row.used)?.values();
    let reserved = decode(&row.reserved)?.values();
    let caps = limits(tier).values();
    let mut resources: Vec<_> = (0..4)
        .map(|i| resource_usage(RESOURCES[i], used[i], reserved[i], caps[i], UNITS[i]))
        .collect();
    let capacity = crate::capacity::usage_with_db(db, dialect, payer_id).await?;
    resources.push(resource_usage(
        "storage_bytes",
        capacity.storage_bytes,
        capacity.reserved_storage_bytes,
        tier.max_total_size,
        "bytes",
    ));
    resources.push(resource_usage(
        "projects",
        capacity.project_count,
        0,
        tier.max_non_visible_projects.into(),
        "projects",
    ));
    resources.push(resource_usage(
        "concurrent_cloud_executions",
        active,
        0,
        tier.max_concurrent_executions.into(),
        "executions",
    ));
    let warnings = crate::quota_warnings::record_warnings(
        db,
        dialect,
        payer_id,
        &plan,
        &row.id,
        &stamp(row.period_end),
        &resources,
    )
    .await?;
    let since = (Utc::now() - chrono::Duration::days(days.clamp(1, 90)))
        .format("%Y-%m-%d")
        .to_string();
    let rows = if include_history {
        db.query_all_raw(sql("SELECT day,\"appId\",\"modelId\",provider,\"fundingClass\",\"executionMode\",used FROM \"QuotaDailyUsage\" WHERE \"payerId\"=$1 AND day>=$2 ORDER BY day DESC,id DESC LIMIT 1001", vec![payer_id.into(), since.into()])).await?
    } else {
        Vec::new()
    };
    let truncated = rows.len() > 1000;
    let mut usage = Vec::new();
    for r in rows.into_iter().take(1000) {
        let amounts = decode(&r.try_get::<String>("", "used")?)?;
        usage.push(json!({"day":r.try_get::<String>("","day")?,"appId":r.try_get::<Option<String>>("","appId")?,"modelId":r.try_get::<Option<String>>("","modelId")?,"provider":r.try_get::<Option<String>>("","provider")?,"fundingClass":r.try_get::<String>("","fundingClass")?,"executionMode":r.try_get::<String>("","executionMode")?,"runtimeMs":amounts.runtime_ms,"aiCostMicros":amounts.ai_cost_micros,"aiCalls":amounts.ai_calls,"cloudStarts":amounts.cloud_starts}));
    }
    Ok(
        json!({"plan":plan,"payerId":payer_id,"periodStart":stamp(row.period_start),"periodEnd":stamp(row.period_end),"trackingSince":stamp(row.tracking_started_at),"resources":resources,"warnings":warnings,"usage":usage,"usageTruncated":truncated,"updatedAt":Utc::now().to_rfc3339()}),
    )
}

pub async fn operations(
    state: &AppState,
    payer_id: &str,
    cursor: Option<String>,
    limit: u64,
) -> Result<Value, ApiError> {
    let limit = limit.clamp(1, 100);
    let rows = state.db.query_all_raw(sql(r#"SELECT id,"appId","modelId",provider,kind,"fundingClass","executionMode",status,used,reserved,"createdAt" FROM "QuotaOperation" WHERE "payerId"=$1 AND ($2::text IS NULL OR id<$2) ORDER BY id DESC LIMIT $3"#, vec![payer_id.into(), cursor.into(), (limit as i64 + 1).into()])).await?;
    let has_more = rows.len() > limit as usize;
    let mut items = Vec::new();
    for r in rows.into_iter().take(limit as usize) {
        let id: String = r.try_get("", "id")?;
        let app_id: Option<String> = r.try_get("", "appId")?;
        let model_id: Option<String> = r.try_get("", "modelId")?;
        let provider: Option<String> = r.try_get("", "provider")?;
        let kind: String = r.try_get("", "kind")?;
        let funding_class: String = r.try_get("", "fundingClass")?;
        let execution_mode: String = r.try_get("", "executionMode")?;
        let status: String = r.try_get("", "status")?;
        let used: String = r.try_get("", "used")?;
        let reserved: String = r.try_get("", "reserved")?;
        let created_at: i64 = r.try_get("", "createdAt")?;
        items.push(json!({"id":id,"appId":app_id,"modelId":model_id,"provider":provider,"kind":kind,"fundingClass":funding_class,"executionMode":execution_mode,"status":status,"used":decode(&used)?,"reserved":decode(&reserved)?,"createdAt":stamp(created_at)}));
    }
    let next = if has_more {
        items.last().and_then(|v| v.get("id")).cloned()
    } else {
        None
    };
    Ok(json!({"items":items,"nextCursor":next}))
}

/// Expiry is evidence that work needs reconciliation, never evidence of no cost.
pub async fn flag_stale(db: &DatabaseConnection, limit: u64) -> Result<u64, ApiError> {
    let now = Utc::now().timestamp_millis();
    let lim = limit.clamp(1, 500) as i64;
    let rows = db.query_all_raw(sql(
        r#"SELECT id FROM (
            SELECT id, deadline FROM (SELECT id, deadline FROM "QuotaOperation" WHERE status='reserved' AND deadline<$1 ORDER BY deadline LIMIT $2) AS r
            UNION ALL
            SELECT id, deadline FROM (SELECT id, deadline FROM "QuotaOperation" WHERE status='running' AND deadline<$1 ORDER BY deadline LIMIT $2) AS u
        ) AS due ORDER BY deadline LIMIT $2"#,
        vec![now.into(), lim.into()],
    )).await?;
    if rows.is_empty() {
        return Ok(0);
    }
    let mut values: Vec<sea_orm::Value> = vec![now.into()];
    for row in &rows {
        values.push(row.try_get::<String>("", "id")?.into());
    }
    Ok(db.execute_raw(sql(&format!("UPDATE \"QuotaOperation\" SET status='unknown',\"updatedAt\"=$1 WHERE id IN ({}) AND status IN ('reserved','running') AND deadline<$1", crate::rolling_usage::placeholders(2, rows.len())), values)).await?.rows_affected())
}

const RECOVERY_INTERVAL: std::time::Duration = std::time::Duration::from_secs(60);
const RECOVERY_DISABLED_ENV: &str = "QUOTA_RECOVERY_DISABLED";

/// Returns capacity held by work that can no longer report: flags expired
/// operations, releases those no worker claimed, and replays retained worker
/// receipts. Account periods and app, bot and group budgets stay held until
/// this runs.
pub async fn recover_stale(state: &AppState) -> Result<(), ApiError> {
    flag_stale(&state.db, 100)
        .instrument(tracing::info_span!(target: "flow_like::observability", "quota.flag_stale"))
        .await?;
    recover_unstarted_releases(&state.db, state.db_dialect, 100)
        .instrument(tracing::info_span!(
            target: "flow_like::observability",
            "quota.unstarted_releases"
        ))
        .await?;
    reconcile_runtime_receipts(state)
        .instrument(tracing::info_span!(
            target: "flow_like::observability",
            "quota.runtime_receipts"
        ))
        .await?;
    settle_from_run_records(&state.db, state.db_dialect, 100)
        .instrument(tracing::info_span!(
            target: "flow_like::observability",
            "quota.run_records"
        ))
        .await?;
    Ok(())
}

/// Runs [`recover_stale`] in a long-running API process. Serverless and
/// scheduled deployments run it through `POST /maintenance/run` instead.
pub fn spawn_recovery(state: AppState) -> Option<flow_like_types::tokio::task::JoinHandle<()>> {
    use flow_like_types::tokio;
    if std::env::var(RECOVERY_DISABLED_ENV)
        .map(|value| value == "1" || value.eq_ignore_ascii_case("true"))
        .unwrap_or(false)
    {
        tracing::info!("Quota recovery disabled via {RECOVERY_DISABLED_ENV}");
        return None;
    }
    Some(tokio::spawn(async move {
        let mut ticker = tokio::time::interval(RECOVERY_INTERVAL);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        ticker.tick().await;
        loop {
            ticker.tick().await;
            if let Err(error) = recover_stale(&state).await {
                tracing::error!(%error, "Quota recovery pass failed; retrying next interval");
            }
        }
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_hosted_ai_cost_is_charged_above_the_ceiling() {
        let ceiling = QuotaAmounts {
            runtime_ms: 1_000,
            ai_cost_micros: 400,
            ai_calls: 1,
            cloud_starts: 0,
        };
        let actual = QuotaAmounts {
            runtime_ms: 5_000,
            ai_cost_micros: 1_700,
            ai_calls: 2,
            cloud_starts: 1,
        };
        assert_eq!(
            Overrun::ChargeAiCost.charged(actual, ceiling, "hosted_ai"),
            QuotaAmounts {
                ai_cost_micros: 1_700,
                ..ceiling
            }
        );
        assert_eq!(
            ceiling.remaining(Overrun::ChargeAiCost.charged(actual, ceiling, "hosted_ai")),
            QuotaAmounts::default()
        );
        for (overrun, mode) in [
            (Overrun::ChargeAiCost, "instance_hosted_ai"),
            (Overrun::Capped, "hosted_ai"),
        ] {
            assert_eq!(overrun.charged(actual, ceiling, mode), ceiling, "{mode}");
        }
    }

    #[test]
    fn cloud_budgets_require_verified_matching_bot_attribution() {
        crate::backend_jwt::init_for_tests();
        let jwt = crate::execution::sign_execution_jwt(crate::execution::ExecutionJwtParams {
            user_id: "owner".into(),
            technical_user_id: None,
            run_id: "run".into(),
            app_id: "app".into(),
            board_id: "board".into(),
            event_id: None,
            app_chain: None,
            correlation: None,
            callback_url: "https://api.test".into(),
            token_type: crate::execution::TokenType::Executor,
            ttl_seconds: Some(3600),
            shadow: None,
        })
        .unwrap();
        let jwt = crate::execution::bind_bot_identity(&jwt, "bot", Some("group")).unwrap();
        let mut request: crate::execution::DispatchRequest = serde_json::from_value(json!({
            "run_id":"run", "app_id":"app", "board_id":"board", "node_id":"node",
            "user_id":"owner", "credentials_json":"{}", "jwt":jwt, "callback_url":"https://api.test"
        }))
        .unwrap();
        let quota = cloud_quota_request(&request, "cloud").unwrap();
        assert_eq!(quota.bot_id.as_deref(), Some("bot"));
        assert_eq!(quota.conversation_id.as_deref(), Some("group"));
        request.app_id = "another-app".into();
        assert!(cloud_quota_request(&request, "cloud").is_err());
        request.app_id = "app".into();
        request.jwt.clear();
        assert!(cloud_quota_request(&request, "cloud").is_err());
    }

    #[test]
    fn anniversaries_keep_original_day_after_short_months() {
        let anchor = Utc.with_ymd_and_hms(2024, 1, 31, 12, 30, 0).unwrap();
        assert_eq!(
            monthly_period(
                Utc.with_ymd_and_hms(2024, 2, 29, 13, 0, 0).unwrap(),
                Some(anchor)
            ),
            (
                Utc.with_ymd_and_hms(2024, 2, 29, 12, 30, 0).unwrap(),
                Utc.with_ymd_and_hms(2024, 3, 31, 12, 30, 0).unwrap()
            )
        );
        assert_eq!(
            monthly_period(
                Utc.with_ymd_and_hms(2025, 2, 28, 12, 29, 0).unwrap(),
                Some(anchor)
            )
            .0,
            Utc.with_ymd_and_hms(2025, 1, 31, 12, 30, 0).unwrap()
        );
    }

    #[test]
    fn receipt_urls_expire_one_day_after_admission() {
        let admitted = 1_800_000_000_000;
        assert_eq!(
            receipt_ttl(admitted, admitted).unwrap(),
            std::time::Duration::from_secs(86_400)
        );
        assert_eq!(
            receipt_ttl(admitted, admitted + 3_600_000).unwrap(),
            std::time::Duration::from_secs(82_800)
        );
        assert!(receipt_ttl(admitted, admitted + 86_400_000).is_err());
        assert!(receipt_ttl(admitted, admitted + 86_399_500).is_err());
    }

    #[test]
    fn reservations_do_not_generate_false_consumed_warnings() {
        assert_eq!(resource_usage("runtime", 20, 80, 100, "ms").threshold, 0);
        assert_eq!(resource_usage("runtime", 75, 20, 100, "ms").threshold, 75);
        assert_eq!(resource_usage("runtime", 90, 10, 100, "ms").threshold, 90);
        assert_eq!(resource_usage("runtime", 100, 0, 100, "ms").threshold, 100);
        assert_eq!(resource_usage("runtime", 100, 0, -1, "ms").threshold, 0);
    }

    async fn seed_running_run(db: &DatabaseConnection, id: &str) {
        let zero = encode(QuotaAmounts::default());
        let ceiling = encode(QuotaAmounts {
            runtime_ms: 1_000,
            cloud_starts: 1,
            ..Default::default()
        });
        let now = Utc::now().timestamp_millis();
        for (statement, values) in [
            (
                "INSERT INTO \"QuotaPeriod\" (id,\"payerId\",\"periodStart\",\"periodEnd\",used,reserved,\"updatedAt\") VALUES ($1,$1,$2,$3,$4,$5,$2)",
                vec![
                    id.into(),
                    now.into(),
                    (now + 86_400_000).into(),
                    zero.clone().into(),
                    ceiling.clone().into(),
                ],
            ),
            (
                "INSERT INTO \"QuotaAccount\" (\"payerId\",active) VALUES ($1,1)",
                vec![id.into()],
            ),
            (
                "INSERT INTO \"QuotaOperation\" (id,\"payerId\",\"periodId\",\"actorId\",kind,\"fundingClass\",\"executionMode\",status,\"ownerId\",ceiling,used,reserved,deadline,\"createdAt\",\"updatedAt\") VALUES ($1,$1,$1,'actor','workflow','hosted','cloud','running','worker',$2,$3,$2,$4,$5,$5)",
                vec![
                    id.into(),
                    ceiling.into(),
                    zero.into(),
                    (now + 60_000).into(),
                    now.into(),
                ],
            ),
        ] {
            db.execute_raw(sql(statement, values)).await.unwrap();
        }
    }

    fn finished_attempt(run_id: &str, request_id: &str) -> AttemptReport {
        AttemptReport {
            function_name: "executor".into(),
            request_id: request_id.into(),
            operation_id: Some(run_id.into()),
            payer_id: Some(run_id.into()),
            role: "executor".into(),
            cost_class: "workflow_compute".into(),
            memory_mb: 2048,
            architecture: "arm64".into(),
            region: "eu-west-1".into(),
            measured_duration_ms: Some(812),
            billed_duration_ms: None,
            cost_micro_usd: None,
            evidence: "measured_estimate".into(),
            rate_version: crate::compute_attempts::RATE_VERSION.into(),
            status: "completed".into(),
            started_at: Utc::now(),
            revision: "executor-finished".into(),
        }
    }

    async fn settle_run(
        db: &DatabaseConnection,
        run_id: &str,
        owner_id: &str,
        attempt: AttemptReport,
    ) -> Result<Option<bool>, ApiError> {
        settle_terminal_with_compute(
            db,
            DbDialect::Postgres,
            Terminal {
                run_id,
                owner_id,
                payer_id: run_id.into(),
                runtime_ms: 400,
                status: "completed",
                measured_by: "worker",
            },
            Some(attempt),
        )
        .await
    }

    async fn count(db: &DatabaseConnection, query: &str, id: &str) -> i64 {
        db.query_one_raw(sql(query, vec![id.into()]))
            .await
            .unwrap()
            .unwrap()
            .try_get("", "n")
            .unwrap()
    }

    async fn settled(db: &DatabaseConnection, run_id: &str) -> bool {
        count(
            db,
            "SELECT COUNT(*) AS n FROM \"QuotaOperation\" WHERE id=$1 AND status='finalized'",
            run_id,
        )
        .await
            == 1
            && count(
                db,
                "SELECT COUNT(*) AS n FROM \"QuotaEvent\" WHERE \"operationId\"=$1",
                run_id,
            )
            .await
                == 1
    }

    async fn evidence(db: &DatabaseConnection, request_id: &str) -> i64 {
        let attempt = crate::compute_attempts::attempt_id("executor", request_id);
        count(
            db,
            "SELECT COUNT(*) AS n FROM \"ComputeAttemptRevision\" WHERE \"attemptId\"=$1",
            &attempt,
        )
        .await
            + count(
                db,
                "SELECT COUNT(*) AS n FROM \"ComputeAttempt\" WHERE id=$1",
                &attempt,
            )
            .await
    }

    #[flow_like_types::tokio::test]
    #[ignore = "requires FLOW_LIKE_QUOTA_TEST_DATABASE_URL pointing to a disposable PostgreSQL database"]
    async fn refused_compute_evidence_still_settles_the_quota() {
        let db = crate::quota_integration_tests::fixture().await;
        db.execute_unprepared(r#"ALTER TABLE "ComputeAttempt" ADD CONSTRAINT refuse_rejected CHECK ("requestId" <> 'rejected')"#)
            .await
            .unwrap();

        seed_running_run(&db, "accepted-run").await;
        let accepted = finished_attempt("accepted-run", "accepted");
        assert_eq!(
            settle_run(&db, "accepted-run", "worker", accepted.clone())
                .await
                .unwrap(),
            Some(true)
        );
        assert!(settled(&db, "accepted-run").await);
        assert_eq!(evidence(&db, "accepted").await, 2);
        assert_eq!(
            settle_run(&db, "accepted-run", "worker", accepted)
                .await
                .unwrap(),
            Some(true),
            "a retried settlement confirms the evidence it already holds"
        );

        // The revision row lands, the attempt row is refused: the savepoint undoes both.
        seed_running_run(&db, "refused-run").await;
        assert_eq!(
            settle_run(
                &db,
                "refused-run",
                "worker",
                finished_attempt("refused-run", "rejected")
            )
            .await
            .unwrap(),
            Some(false)
        );
        assert!(settled(&db, "refused-run").await);
        assert_eq!(evidence(&db, "rejected").await, 0);

        // A settlement the quota refuses commits nothing, its evidence included.
        seed_running_run(&db, "stale-run").await;
        assert!(
            settle_run(
                &db,
                "stale-run",
                "another-worker",
                finished_attempt("stale-run", "stale")
            )
            .await
            .is_err()
        );
        assert!(!settled(&db, "stale-run").await);
        assert_eq!(evidence(&db, "stale").await, 0);
        db.close().await.unwrap();
    }

    #[test]
    fn settlement_revisions_preserve_unresolved_capacity_and_bound_overruns() {
        let ceiling = QuotaAmounts {
            runtime_ms: 1000,
            ai_cost_micros: 100,
            ..Default::default()
        };
        let first = QuotaAmounts {
            runtime_ms: 400,
            ai_cost_micros: 50,
            ..Default::default()
        };
        assert_eq!(ceiling.remaining(first).ai_cost_micros, 50);
        let final_usage = QuotaAmounts {
            runtime_ms: 1300,
            ai_cost_micros: 80,
            ..Default::default()
        }
        .bounded(ceiling);
        assert_eq!(final_usage.runtime_ms, 1000);
        assert_eq!(
            first.checked_add(final_usage.delta(first)).unwrap(),
            final_usage
        );
        assert!(
            QuotaAmounts::default()
                .checked_add(QuotaAmounts {
                    runtime_ms: -1,
                    ..Default::default()
                })
                .is_err()
        );
    }
}
