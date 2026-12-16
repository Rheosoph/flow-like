//! Facts about every project, gathered in a fixed number of batched queries and turned into
//! issues. The overview, project list, reviews and rules all read this one snapshot.

use super::{
    duties::{Duty, duties, needs_transparency, obligation_ids},
    issues::{AssessmentFacts, BoardFacts, BudgetFacts, IssueInput, ModelUse, compute},
    model::{AssessmentState, Issue, ModelApproval, Risk, model_key, visibility_str},
};
use crate::{
    entity::{
        ai_act_assessment, ai_act_model_observation, ai_act_model_registry, app, app_board_score,
        embedding_usage_tracking, governance_finding_acceptance, llm_usage_tracking, membership,
        meta, publication_request,
        sea_orm_active_enums::{AiActAssessmentStatus, PublicationRequestStatus},
        user,
    },
    error::ApiError,
    routes::app::{
        ai_act::questionnaire::{answer_yes, keys},
        board::assessment::{
            AppContext, Assessor, load_acceptances, load_policy, load_run_stats, stored_facts,
        },
    },
    scoped_usage::{BudgetPolicy, MonthlyUsageLimits, effective_limits},
    state::AppState,
};
use chrono::{DateTime, Duration, Utc};
use flow_like::flow::assessment::RunStats;
use sea_orm::{
    ColumnTrait, Condition, ConnectionTrait, DatabaseConnection, EntityTrait, FromQueryResult,
    QueryFilter, QueryOrder, QuerySelect, Statement,
    sea_query::{Alias, Expr, ExprTrait, Func, SimpleExpr},
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};

pub const REGISTER_CACHE_KEY: &str = "admin:governance:register";
pub const USAGE_WINDOW_DAYS: i64 = 30;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Register {
    pub checked_at: DateTime<Utc>,
    pub ai_act_enabled: bool,
    pub projects: Vec<ProjectEntry>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PendingRequest {
    pub id: String,
    pub requested_at: DateTime<Utc>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProjectEntry {
    pub app_id: String,
    pub name: String,
    pub icon: Option<String>,
    pub owner_name: Option<String>,
    pub visibility: String,
    pub version: Option<String>,
    pub updated_at: DateTime<Utc>,
    pub risk: Risk,
    pub assessment: Option<AssessmentFacts>,
    pub assessment_state: Option<AssessmentState>,
    pub conformity_score: Option<i32>,
    pub duties: Vec<Duty>,
    pub models: Vec<ModelUse>,
    pub dynamic_model: bool,
    pub board_count: usize,
    /// Boards whose facts are current, with their assessment against this project's context.
    #[serde(default)]
    pub boards: Vec<BoardFacts>,
    pub people: u64,
    pub calls_30d: i64,
    pub spend_30d_micros: i64,
    pub month_spend_micros: i64,
    pub budget_micros: Option<i64>,
    pub pending_request: Option<PendingRequest>,
    pub last_review_at: Option<DateTime<Utc>>,
    pub uses_ai: bool,
    pub issues: Vec<Issue>,
}

impl ProjectEntry {
    pub fn count(&self, severity: super::model::Severity) -> usize {
        self.issues
            .iter()
            .filter(|i| i.severity == severity)
            .count()
    }
}

const REGISTER_PLATFORM_NAMESPACE: &str = "admin-governance";
const REGISTER_PLATFORM_TTL: std::time::Duration = std::time::Duration::from_secs(300);

/// Cached in L1 response cache and shared across replicas in the platform cache for 5 minutes;
/// governance decisions invalidate both layers.
pub async fn load(state: &AppState) -> Result<Register, ApiError> {
    if let Some(cached) = state.get_cache::<Register>(REGISTER_CACHE_KEY) {
        return Ok(cached);
    }
    if let Ok(cache) = state.cache.platform().await {
        match cache
            .get::<Register>(REGISTER_PLATFORM_NAMESPACE, REGISTER_CACHE_KEY)
            .await
        {
            Ok(Some(cached)) => {
                state.set_cache(REGISTER_CACHE_KEY.to_string(), &cached);
                return Ok(cached);
            }
            Ok(None) => {}
            Err(error) => {
                tracing::warn!(%error, "Governance register platform cache read failed");
            }
        }
    }
    let register = build(state).await?;
    state.set_cache(REGISTER_CACHE_KEY.to_string(), &register);
    if let Ok(cache) = state.cache.platform().await
        && let Err(error) = cache
            .set(
                REGISTER_PLATFORM_NAMESPACE,
                REGISTER_CACHE_KEY,
                &register,
                REGISTER_PLATFORM_TTL,
            )
            .await
    {
        tracing::warn!(%error, "Governance register platform cache write failed");
    }
    Ok(register)
}

pub async fn invalidate(state: &AppState) {
    state.invalidate_cache(REGISTER_CACHE_KEY);
    if let Ok(cache) = state.cache.platform().await
        && let Err(error) = cache
            .delete(REGISTER_PLATFORM_NAMESPACE, REGISTER_CACHE_KEY)
            .await
    {
        tracing::warn!(%error, "Governance register platform cache invalidation failed");
    }
}

pub(super) fn utc(at: DateTime<chrono::FixedOffset>) -> DateTime<Utc> {
    at.with_timezone(&Utc)
}

/// `CAST(COALESCE(SUM(expr), 0) AS BIGINT)`: a 64-bit SUM decodes as NUMERIC otherwise.
pub(super) fn sum_bigint(expr: SimpleExpr) -> SimpleExpr {
    Expr::expr(Func::coalesce([
        Expr::from(Func::sum(expr)),
        Expr::val(0i64),
    ]))
    .cast_as(Alias::new("BIGINT"))
}

#[derive(FromQueryResult)]
struct AppRow {
    id: String,
    visibility: crate::entity::sea_orm_active_enums::Visibility,
    owner_role_id: Option<String>,
    version: Option<String>,
    updated_at: DateTime<chrono::FixedOffset>,
}

#[derive(FromQueryResult)]
struct MetaRow {
    app_id: Option<String>,
    lang: String,
    name: String,
    icon: Option<String>,
}

#[derive(FromQueryResult)]
struct CountRow {
    app_id: String,
    count: i64,
}

#[derive(FromQueryResult)]
struct OwnerRow {
    app_id: String,
    user_id: String,
}

#[derive(FromQueryResult)]
struct BoardRow {
    app_id: String,
    board_id: String,
    summary: Option<serde_json::Value>,
    facts: Option<serde_json::Value>,
    facts_version: Option<i32>,
    computed_at: DateTime<chrono::FixedOffset>,
}

/// Summary rows read per page, so the facts of every board never sit in memory at once.
const BOARD_PAGE: u64 = 200;

/// Every board's stored facts assessed against its project's context, plus the number of summary
/// rows per project. Boards whose facts are missing or outdated are counted but not assessed;
/// saving the board or the recompute endpoint extracts them.
async fn assess_all_boards(
    db: &DatabaseConnection,
    mut assessor: Assessor<'_>,
    mut context: impl FnMut(&str) -> AppContext,
) -> Result<(HashMap<String, Vec<BoardFacts>>, HashMap<String, usize>), ApiError> {
    let mut boards: HashMap<String, Vec<BoardFacts>> = HashMap::new();
    let mut rows_per_app: HashMap<String, usize> = HashMap::new();
    let mut current_app: Option<String> = None;
    let mut after: Option<(String, String)> = None;
    loop {
        let mut query = app_board_score::Entity::find()
            .select_only()
            .column_as(app_board_score::Column::AppId, "app_id")
            .column_as(app_board_score::Column::BoardId, "board_id")
            .column_as(app_board_score::Column::Summary, "summary")
            .column_as(app_board_score::Column::Facts, "facts")
            .column_as(app_board_score::Column::FactsVersion, "facts_version")
            .column_as(app_board_score::Column::ComputedAt, "computed_at")
            .order_by_asc(app_board_score::Column::AppId)
            .order_by_asc(app_board_score::Column::BoardId)
            .limit(BOARD_PAGE);
        if let Some((app_id, board_id)) = after.take() {
            query = query.filter(
                Condition::any()
                    .add(app_board_score::Column::AppId.gt(app_id.clone()))
                    .add(
                        Condition::all()
                            .add(app_board_score::Column::AppId.eq(app_id))
                            .add(app_board_score::Column::BoardId.gt(board_id)),
                    ),
            );
        }
        let page = query.into_model::<BoardRow>().all(db).await?;
        let last_page = (page.len() as u64) < BOARD_PAGE;
        for row in page {
            *rows_per_app.entry(row.app_id.clone()).or_default() += 1;
            if current_app.as_deref() != Some(row.app_id.as_str()) {
                assessor.set_app(context(&row.app_id));
                current_app = Some(row.app_id.clone());
            }
            after = Some((row.app_id.clone(), row.board_id.clone()));
            let Some(facts) = stored_facts(row.facts.as_ref(), row.facts_version) else {
                continue;
            };
            let assessment = assessor.assess(&facts);
            boards.entry(row.app_id).or_default().push(BoardFacts::new(
                row.board_id,
                board_name(row.summary.as_ref()),
                utc(row.computed_at),
                &assessment,
            ));
        }
        if last_page {
            break;
        }
    }
    Ok((boards, rows_per_app))
}

/// Runs per board grouped by app; the register degrades to no run findings when they fail.
async fn load_runs_by_app(
    db: &DatabaseConnection,
    now: DateTime<Utc>,
) -> HashMap<String, HashMap<String, RunStats>> {
    let stats = match load_run_stats(db, None, now).await {
        Ok(stats) => stats,
        Err(error) => {
            tracing::warn!(?error, "Governance register: run statistics unavailable");
            return HashMap::new();
        }
    };
    let mut by_app: HashMap<String, HashMap<String, RunStats>> = HashMap::new();
    for ((app_id, board_id), stats) in stats {
        by_app.entry(app_id).or_default().insert(board_id, stats);
    }
    by_app
}

#[derive(Clone, Debug, FromQueryResult)]
pub struct UsageRow {
    pub app_id: Option<String>,
    pub provider: Option<String>,
    pub model_id: String,
    pub calls: i64,
    pub price: i64,
}

#[derive(FromQueryResult)]
struct RequestRow {
    id: String,
    app_id: Option<String>,
    status: PublicationRequestStatus,
    created_at: DateTime<chrono::FixedOffset>,
    updated_at: DateTime<chrono::FixedOffset>,
}

pub(super) fn board_name(summary: Option<&serde_json::Value>) -> Option<String> {
    summary
        .and_then(|s| s.get("name"))
        .and_then(serde_json::Value::as_str)
        .map(str::to_string)
        .filter(|name| !name.trim().is_empty())
}

pub(super) async fn load_names(
    db: &DatabaseConnection,
    app_ids: Option<&[String]>,
) -> Result<HashMap<String, (String, Option<String>)>, ApiError> {
    let mut query = meta::Entity::find()
        .select_only()
        .column_as(meta::Column::AppId, "app_id")
        .column_as(meta::Column::Lang, "lang")
        .column_as(meta::Column::Name, "name")
        .column_as(meta::Column::Icon, "icon")
        .filter(meta::Column::AppId.is_not_null());
    if let Some(ids) = app_ids {
        query = query.filter(meta::Column::AppId.is_in(ids.iter().cloned()));
    }
    let rows = query.into_model::<MetaRow>().all(db).await?;
    let mut names: HashMap<String, (String, Option<String>, bool)> = HashMap::new();
    for row in rows {
        let Some(app_id) = row.app_id else { continue };
        let english = row.lang == "en";
        match names.get(&app_id) {
            Some((_, _, true)) => {}
            Some(_) if !english => {}
            _ => {
                names.insert(app_id, (row.name, row.icon, english));
            }
        }
    }
    Ok(names
        .into_iter()
        .map(|(id, (name, icon, _))| (id, (name, icon)))
        .collect())
}

/// Signed icon URLs keyed by app id; an icon that fails to sign is left out.
pub(super) async fn sign_icons<'a>(
    state: &AppState,
    icons: impl IntoIterator<Item = (&'a str, &'a str)>,
) -> HashMap<String, String> {
    let Ok(credentials) = state.master_credentials().await else {
        return HashMap::new();
    };
    let Ok(store) = credentials.to_store(false).await else {
        return HashMap::new();
    };
    let tasks = icons.into_iter().map(|(app_id, icon)| {
        let store = &store;
        async move {
            if icon.starts_with("http://") || icon.starts_with("https://") {
                return Some((app_id.to_string(), icon.to_string()));
            }
            let path = flow_like_storage::Path::from("media")
                .join("apps")
                .join(app_id)
                .join(format!("{icon}.webp"));
            store
                .sign_cached("GET", &path, std::time::Duration::from_secs(60 * 60))
                .await
                .ok()
                .map(|url| (app_id.to_string(), url.to_string()))
        }
    });
    futures::future::join_all(tasks)
        .await
        .into_iter()
        .flatten()
        .collect()
}

pub(super) fn display_name(user: &user::Model) -> Option<String> {
    user.name
        .clone()
        .or_else(|| user.preferred_username.clone())
        .or_else(|| user.username.clone())
        .filter(|name| !name.trim().is_empty())
}

pub(super) async fn load_users(
    db: &DatabaseConnection,
    ids: impl IntoIterator<Item = String>,
) -> Result<HashMap<String, user::Model>, ApiError> {
    let ids: HashSet<String> = ids.into_iter().collect();
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    Ok(user::Entity::find()
        .filter(user::Column::Id.is_in(ids))
        .all(db)
        .await?
        .into_iter()
        .map(|u| (u.id.clone(), u))
        .collect())
}

async fn load_owner_names(
    db: &DatabaseConnection,
    apps: &[AppRow],
) -> Result<HashMap<String, String>, ApiError> {
    let roles: Vec<String> = apps
        .iter()
        .filter_map(|a| a.owner_role_id.clone())
        .collect();
    if roles.is_empty() {
        return Ok(HashMap::new());
    }
    let owners = membership::Entity::find()
        .select_only()
        .column_as(membership::Column::AppId, "app_id")
        .column_as(membership::Column::UserId, "user_id")
        .filter(membership::Column::RoleId.is_in(roles))
        .into_model::<OwnerRow>()
        .all(db)
        .await?;
    let users = load_users(db, owners.iter().map(|o| o.user_id.clone())).await?;
    Ok(owners
        .into_iter()
        .filter_map(|o| {
            let name = users.get(&o.user_id).and_then(display_name)?;
            Some((o.app_id, name))
        })
        .collect())
}

async fn load_people(db: &DatabaseConnection) -> Result<HashMap<String, u64>, ApiError> {
    Ok(membership::Entity::find()
        .select_only()
        .column_as(membership::Column::AppId, "app_id")
        .column_as(Expr::col(membership::Column::Id).count(), "count")
        .group_by(membership::Column::AppId)
        .into_model::<CountRow>()
        .all(db)
        .await?
        .into_iter()
        .map(|row| (row.app_id, u64::try_from(row.count).unwrap_or_default()))
        .collect())
}

/// Latest assessment per app.
pub(super) async fn load_assessments(
    db: &DatabaseConnection,
    app_id: Option<&str>,
) -> Result<HashMap<String, ai_act_assessment::Model>, ApiError> {
    let mut query =
        ai_act_assessment::Entity::find().order_by_asc(ai_act_assessment::Column::Version);
    if let Some(id) = app_id {
        query = query.filter(ai_act_assessment::Column::AppId.eq(id));
    }
    Ok(query
        .all(db)
        .await?
        .into_iter()
        .map(|a| (a.app_id.clone(), a))
        .collect())
}

pub(super) async fn load_observations(
    db: &DatabaseConnection,
    app_id: Option<&str>,
) -> Result<Vec<ai_act_model_observation::Model>, ApiError> {
    let mut query = ai_act_model_observation::Entity::find();
    if let Some(id) = app_id {
        query = query.filter(ai_act_model_observation::Column::AppId.eq(id));
    }
    Ok(query.all(db).await?)
}

/// The model registry keyed by normalised provider and model id.
pub struct Registry {
    by_key: HashMap<(String, String), ai_act_model_registry::Model>,
    providers_by_model: HashMap<String, Vec<String>>,
}

impl Registry {
    pub async fn load(db: &DatabaseConnection) -> Result<Self, ApiError> {
        Ok(Self::from_rows(
            ai_act_model_registry::Entity::find().all(db).await?,
        ))
    }

    /// Only the rows of these model ids, under every provider, so [`Registry::find`] resolves
    /// them exactly as the full registry would.
    pub async fn load_models(
        db: &DatabaseConnection,
        model_ids: HashSet<String>,
    ) -> Result<Self, ApiError> {
        if model_ids.is_empty() {
            return Ok(Self::from_rows(Vec::new()));
        }
        Ok(Self::from_rows(
            ai_act_model_registry::Entity::find()
                .filter(ai_act_model_registry::Column::ModelId.is_in(model_ids))
                .all(db)
                .await?,
        ))
    }

    fn from_rows(rows: Vec<ai_act_model_registry::Model>) -> Self {
        let mut by_key = HashMap::new();
        let mut providers_by_model: HashMap<String, Vec<String>> = HashMap::new();
        for row in rows {
            let key = model_key(Some(&row.provider), &row.model_id);
            providers_by_model
                .entry(key.1.clone())
                .or_default()
                .push(key.0.clone());
            by_key.insert(key, row);
        }
        Self {
            by_key,
            providers_by_model,
        }
    }

    /// Exact provider match first; a model id registered under exactly one provider also matches.
    pub fn find(&self, provider: &str, model_id: &str) -> Option<&ai_act_model_registry::Model> {
        let key = model_key(Some(provider), model_id);
        if let Some(row) = self.by_key.get(&key) {
            return Some(row);
        }
        match self.providers_by_model.get(&key.1).map(Vec::as_slice) {
            Some([only]) => self.by_key.get(&(only.clone(), key.1)),
            _ => None,
        }
    }

    /// The registry row's own key when the pair resolves to one, so a model seen without its
    /// provider joins the registered entry.
    pub fn canonical(&self, provider: Option<&str>, model_id: &str) -> (String, String) {
        let key = model_key(provider, model_id);
        self.find(&key.0, &key.1)
            .map_or(key, |row| model_key(Some(&row.provider), &row.model_id))
    }

    pub fn rows(&self) -> impl Iterator<Item = &ai_act_model_registry::Model> {
        self.by_key.values()
    }

    pub fn approval(&self, provider: &str, model_id: &str) -> (ModelApproval, Option<Vec<String>>) {
        match self.find(provider, model_id) {
            Some(row) => (
                ModelApproval::from_registry(row.approval.as_deref(), row.vetted),
                row.allowed_data.clone().map(|list| list.0),
            ),
            None => (ModelApproval::NeedsReview, None),
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct UsageColumns<C> {
    pub app: C,
    pub provider: C,
    pub model: C,
    pub id: C,
    pub price: C,
    pub created_at: C,
    pub user: C,
    pub technical_user: C,
}

pub(super) const LLM_USAGE: UsageColumns<llm_usage_tracking::Column> = UsageColumns {
    app: llm_usage_tracking::Column::AppId,
    provider: llm_usage_tracking::Column::Provider,
    model: llm_usage_tracking::Column::ModelId,
    id: llm_usage_tracking::Column::Id,
    price: llm_usage_tracking::Column::Price,
    created_at: llm_usage_tracking::Column::CreatedAt,
    user: llm_usage_tracking::Column::UserId,
    technical_user: llm_usage_tracking::Column::TechnicalUserId,
};

pub(super) const EMBEDDING_USAGE: UsageColumns<embedding_usage_tracking::Column> = UsageColumns {
    app: embedding_usage_tracking::Column::AppId,
    provider: embedding_usage_tracking::Column::Provider,
    model: embedding_usage_tracking::Column::ModelId,
    id: embedding_usage_tracking::Column::Id,
    price: embedding_usage_tracking::Column::Price,
    created_at: embedding_usage_tracking::Column::CreatedAt,
    user: embedding_usage_tracking::Column::UserId,
    technical_user: embedding_usage_tracking::Column::TechnicalUserId,
};

/// Usage rows since `since`, optionally for one app; callers add measures and groups.
pub(super) fn usage_base<E: EntityTrait>(
    columns: UsageColumns<E::Column>,
    since: DateTime<Utc>,
    app_id: Option<&str>,
) -> sea_orm::Select<E> {
    let mut query = E::find()
        .select_only()
        .filter(columns.created_at.gte(since.fixed_offset()))
        .filter(columns.app.is_not_null());
    if let Some(app_id) = app_id {
        query = query.filter(columns.app.eq(app_id));
    }
    query
}

fn usage_by_model<E: EntityTrait>(
    columns: UsageColumns<E::Column>,
    since: DateTime<Utc>,
    app_id: Option<&str>,
) -> sea_orm::Select<E> {
    usage_base::<E>(columns, since, app_id)
        .column_as(columns.app, "app_id")
        .column_as(columns.provider, "provider")
        .column_as(columns.model, "model_id")
        .column_as(Expr::col(columns.id).count(), "calls")
        .column_as(sum_bigint(Expr::col(columns.price)), "price")
        .group_by(columns.app)
        .group_by(columns.provider)
        .group_by(columns.model)
}

/// AI calls and spend per app and model over the last 30 days (LLM plus embeddings).
pub(super) async fn load_usage(
    db: &DatabaseConnection,
    app_id: Option<&str>,
    now: DateTime<Utc>,
) -> Result<Vec<UsageRow>, ApiError> {
    let since = now - Duration::days(USAGE_WINDOW_DAYS);
    let (llm, embedding) = flow_like_types::tokio::join!(
        usage_by_model::<llm_usage_tracking::Entity>(LLM_USAGE, since, app_id)
            .into_model::<UsageRow>()
            .all(db),
        usage_by_model::<embedding_usage_tracking::Entity>(EMBEDDING_USAGE, since, app_id)
            .into_model::<UsageRow>()
            .all(db),
    );
    let mut rows = llm?;
    rows.extend(embedding?);
    Ok(rows)
}

struct Budgets {
    limits: HashMap<String, i64>,
    used: HashMap<String, i64>,
}

fn parse_limits(text: Option<String>) -> Option<MonthlyUsageLimits> {
    text.and_then(|value| serde_json::from_str(&value).ok())
}

/// Effective monthly AI-cost limit and this month's use for every app with a budget row.
async fn load_budgets(db: &DatabaseConnection, now: DateTime<Utc>) -> Result<Budgets, ApiError> {
    let backend = db.get_database_backend();
    let (start, _) = crate::quota::monthly_period(now, None);
    let policies = db
        .query_all_raw(Statement::from_string(
            backend,
            r#"SELECT scope,"subjectId","ownerLimits","adminLimits" FROM "UsageBudgetPolicy" WHERE scope IN ('app','default_app')"#,
        ))
        .await?;
    let periods = db
        .query_all_raw(Statement::from_sql_and_values(
            backend,
            r#"SELECT "subjectId",used FROM "UsageBudgetPeriod" WHERE scope='app' AND "groupId" IS NULL AND "periodStart"=$1"#,
            [start.timestamp_millis().into()],
        ))
        .await?;

    let mut default = MonthlyUsageLimits::default();
    let mut app_policies: Vec<(String, BudgetPolicy)> = Vec::new();
    for row in policies {
        let scope: String = row.try_get("", "scope")?;
        let subject: String = row.try_get("", "subjectId")?;
        let policy = BudgetPolicy {
            owner_limits: parse_limits(row.try_get("", "ownerLimits")?).unwrap_or_default(),
            admin_limits: parse_limits(row.try_get("", "adminLimits")?),
        };
        if scope == "default_app" {
            default = policy.admin_limits.unwrap_or_default();
        } else {
            app_policies.push((subject, policy));
        }
    }
    let mut limits: HashMap<String, i64> = app_policies
        .into_iter()
        .filter_map(|(subject, policy)| {
            effective_limits(&policy, &default)
                .ai_cost_micros
                .map(|limit| (subject, limit))
        })
        .collect();
    let mut used = HashMap::new();
    for row in periods {
        let subject: String = row.try_get("", "subjectId")?;
        let amounts: crate::quota::QuotaAmounts =
            serde_json::from_str(&row.try_get::<String>("", "used")?).unwrap_or_default();
        used.insert(subject, amounts.ai_cost_micros);
    }
    if let Some(limit) = default.ai_cost_micros {
        for subject in used.keys() {
            limits.entry(subject.clone()).or_insert(limit);
        }
    }
    Ok(Budgets { limits, used })
}

pub(super) fn assessment_facts(assessment: &ai_act_assessment::Model) -> AssessmentFacts {
    let obligations = obligation_ids(assessment.transparency_obligations.as_ref());
    AssessmentFacts {
        id: assessment.id.clone(),
        status: assessment.status.clone(),
        risk: assessment.risk_category.clone(),
        reviewed_at: assessment.reviewed_at.map(utc),
        review_note: assessment.review_note.clone(),
        updated_at: utc(assessment.updated_at),
        human_oversight: answer_yes(&assessment.answers, keys::HUMAN_OVERSIGHT),
        transparency_acknowledged: answer_yes(&assessment.answers, keys::ACK_TRANSPARENCY)
            == Some(true),
        transparency_needed: needs_transparency(&obligations),
        personal_data: answer_yes(&assessment.answers, keys::PERSONAL_DATA),
        submitted_at: assessment.submitted_at.map(utc),
        responsible_user_id: assessment.responsible_user_id.clone(),
        responsible_name: assessment.responsible_name.clone(),
    }
}

pub(super) fn assessment_duties(assessment: &ai_act_assessment::Model) -> Vec<Duty> {
    duties(
        &assessment.risk_category,
        &obligation_ids(assessment.transparency_obligations.as_ref()),
        &assessment.answers,
    )
}

/// The models one app uses: board observations (except run-time selectors) plus anything it
/// called in the last 30 days, each with the registry decision.
pub(super) fn model_uses(
    observations: &[&ai_act_model_observation::Model],
    usage: &[&UsageRow],
    registry: &Registry,
) -> (Vec<ModelUse>, bool) {
    let mut uses: BTreeMap<(String, String), ModelUse> = BTreeMap::new();
    let mut dynamic = false;
    for observation in observations {
        if observation.dynamic_selector {
            dynamic = true;
            continue;
        }
        let key = registry.canonical(observation.provider.as_deref(), &observation.model_id);
        if key.1.is_empty() {
            continue;
        }
        let (approval, allowed_data) = registry.approval(&key.0, &key.1);
        let entry = uses.entry(key.clone()).or_insert_with(|| ModelUse {
            provider: key.0.clone(),
            model_id: key.1.clone(),
            approval,
            allowed_data,
            drift_flagged: false,
            first_seen_at: None,
        });
        entry.drift_flagged |= observation.drift_flagged;
        let seen = utc(observation.first_seen_at);
        entry.first_seen_at = Some(entry.first_seen_at.map_or(seen, |at| Ord::min(at, seen)));
    }
    for row in usage {
        let key = registry.canonical(row.provider.as_deref(), &row.model_id);
        if key.1.is_empty() {
            continue;
        }
        uses.entry(key.clone()).or_insert_with(|| {
            let (approval, allowed_data) = registry.approval(&key.0, &key.1);
            ModelUse {
                provider: key.0.clone(),
                model_id: key.1.clone(),
                approval,
                allowed_data,
                drift_flagged: false,
                first_seen_at: None,
            }
        });
    }
    (uses.into_values().collect(), dynamic)
}

async fn build(state: &AppState) -> Result<Register, ApiError> {
    let db = &state.db;
    let now = Utc::now();
    let ai_act_enabled = state.platform_config.features.ai_act;

    let apps_query = app::Entity::find()
        .select_only()
        .column_as(app::Column::Id, "id")
        .column_as(app::Column::Visibility, "visibility")
        .column_as(app::Column::OwnerRoleId, "owner_role_id")
        .column_as(app::Column::Version, "version")
        .column_as(app::Column::UpdatedAt, "updated_at")
        .into_model::<AppRow>()
        .all(db);
    let requests_query = publication_request::Entity::find()
        .select_only()
        .column_as(publication_request::Column::Id, "id")
        .column_as(publication_request::Column::AppId, "app_id")
        .column_as(publication_request::Column::Status, "status")
        .column_as(publication_request::Column::CreatedAt, "created_at")
        .column_as(publication_request::Column::UpdatedAt, "updated_at")
        .filter(publication_request::Column::AppId.is_not_null())
        .into_model::<RequestRow>()
        .all(db);

    let (
        apps,
        names,
        people,
        assessments,
        observations,
        registry,
        acceptances,
        policy,
        mut runs,
        usage,
        budgets,
        requests,
    ) = flow_like_types::tokio::join!(
        apps_query,
        load_names(db, None),
        load_people(db),
        load_assessments(db, None),
        load_observations(db, None),
        Registry::load(db),
        load_acceptances(db, None),
        load_policy(state),
        load_runs_by_app(db, now),
        load_usage(db, None, now),
        load_budgets(db, now),
        requests_query,
    );
    let apps = apps?;
    let names = names?;
    let people = people?;
    let assessments = assessments?;
    let observations = observations?;
    let registry = registry?;
    let usage = usage?;
    let budgets = budgets?;
    let requests = requests?;
    let mut acceptances_by_app: HashMap<String, Vec<governance_finding_acceptance::Model>> =
        HashMap::new();
    for acceptance in acceptances? {
        acceptances_by_app
            .entry(acceptance.app_id.clone())
            .or_default()
            .push(acceptance);
    }
    let (mut boards_by_app, rows_per_app) = assess_all_boards(
        db,
        Assessor::new(&registry, policy?.policy, now),
        |app_id| {
            AppContext::new(
                assessments.get(app_id),
                acceptances_by_app
                    .get(app_id)
                    .map(Vec::as_slice)
                    .unwrap_or_default(),
                runs.remove(app_id).unwrap_or_default(),
            )
        },
    )
    .await?;
    let owners = load_owner_names(db, &apps).await?;

    let mut observations_by_app: HashMap<&str, Vec<&ai_act_model_observation::Model>> =
        HashMap::new();
    for observation in &observations {
        observations_by_app
            .entry(observation.app_id.as_str())
            .or_default()
            .push(observation);
    }
    let mut usage_by_app: HashMap<&str, Vec<&UsageRow>> = HashMap::new();
    for row in &usage {
        if let Some(app_id) = row.app_id.as_deref() {
            usage_by_app.entry(app_id).or_default().push(row);
        }
    }
    let mut pending: HashMap<&str, PendingRequest> = HashMap::new();
    let mut last_decided: HashMap<&str, DateTime<Utc>> = HashMap::new();
    for request in &requests {
        let Some(app_id) = request.app_id.as_deref() else {
            continue;
        };
        match request.status {
            PublicationRequestStatus::Pending | PublicationRequestStatus::OnHold => {
                let requested_at = utc(request.created_at);
                let older = pending
                    .get(app_id)
                    .is_none_or(|current| requested_at < current.requested_at);
                if older {
                    pending.insert(
                        app_id,
                        PendingRequest {
                            id: request.id.clone(),
                            requested_at,
                        },
                    );
                }
            }
            PublicationRequestStatus::Accepted | PublicationRequestStatus::Rejected => {
                let decided = utc(request.updated_at);
                let latest = last_decided.entry(app_id).or_insert(decided);
                *latest = Ord::max(*latest, decided);
            }
        }
    }

    let mut projects = Vec::with_capacity(apps.len());
    for app in apps {
        let id = app.id.as_str();
        let (name, icon) = names
            .get(id)
            .cloned()
            .unwrap_or_else(|| (app.id.clone(), None));
        let app_usage = usage_by_app.remove(id).unwrap_or_default();
        let app_observations = observations_by_app.remove(id).unwrap_or_default();
        let (models, dynamic_model) = model_uses(&app_observations, &app_usage, &registry);
        let calls_30d: i64 = app_usage.iter().map(|row| row.calls).sum();
        let spend_30d_micros: i64 = app_usage.iter().map(|row| row.price).sum();
        let assessment = assessments.get(id);
        let facts = assessment.map(assessment_facts);
        let uses_ai = assessment.is_some() || !app_observations.is_empty() || calls_30d > 0;
        let risk = match assessment {
            Some(a) => Risk::from_assessment(&a.risk_category),
            None if uses_ai => Risk::NotAssessed,
            None => Risk::NoAi,
        };
        let app_boards = boards_by_app.remove(id).unwrap_or_default();
        let budget_micros = budgets.limits.get(id).copied();
        let month_spend_micros = budgets.used.get(id).copied().unwrap_or_default();
        let issues = compute(&IssueInput {
            app_id: id,
            app_name: &name,
            ai_act_enabled,
            uses_ai,
            assessment: facts.as_ref(),
            models: &models,
            boards: &app_boards,
            budget: budget_micros.map(|limit_micros| BudgetFacts {
                used_micros: month_spend_micros,
                limit_micros,
            }),
            now,
        });
        let reviewed_at = assessment.and_then(|a| a.reviewed_at).map(utc);
        let last_review_at = match (reviewed_at, last_decided.get(id).copied()) {
            (Some(a), Some(b)) => Some(Ord::max(a, b)),
            (a, b) => a.or(b),
        };
        projects.push(ProjectEntry {
            owner_name: owners.get(id).cloned(),
            visibility: visibility_str(&app.visibility).to_string(),
            version: app.version.clone(),
            updated_at: utc(app.updated_at),
            risk,
            assessment_state: assessment.map(|a| AssessmentState::from(&a.status)),
            conformity_score: assessment.and_then(|a| a.conformity_score),
            duties: assessment.map(assessment_duties).unwrap_or_default(),
            assessment: facts,
            dynamic_model,
            board_count: rows_per_app.get(id).copied().unwrap_or_default(),
            boards: app_boards,
            people: people.get(id).copied().unwrap_or_default(),
            calls_30d,
            spend_30d_micros,
            month_spend_micros,
            budget_micros,
            pending_request: pending.remove(id),
            last_review_at,
            uses_ai,
            issues,
            models,
            app_id: app.id,
            name,
            icon,
        });
    }
    projects.sort_by(|a, b| {
        a.risk
            .rank()
            .cmp(&b.risk.rank())
            .then_with(|| b.issues.len().cmp(&a.issues.len()))
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });

    Ok(Register {
        checked_at: now,
        ai_act_enabled,
        projects,
    })
}

/// An assessment the owner submitted that no publication request is carrying for review.
pub(super) fn standalone_submitted(entry: &ProjectEntry) -> bool {
    entry.pending_request.is_none()
        && entry
            .assessment
            .as_ref()
            .is_some_and(|a| a.status == AiActAssessmentStatus::Submitted)
}

fn blocking_reason(issue: &Issue) -> String {
    let model = issue
        .params
        .get("model")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default();
    match issue.kind {
        super::model::IssueKind::ProhibitedPractice => "declares a banned AI practice".to_string(),
        super::model::IssueKind::ModelBlocked => format!("uses the blocked model {model}"),
        super::model::IssueKind::ModelDataNotAllowed => {
            format!("sends personal data to {model}, which may not receive it")
        }
        super::model::IssueKind::BoardFindings => {
            let param = |key: &str| {
                issue
                    .params
                    .get(key)
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default()
                    .to_string()
            };
            format!(
                "has a blocking board check ({}) in the flow {}",
                param("rule").replace('_', " "),
                param("board")
            )
        }
        other => other.as_str().replace('_', " "),
    }
}

/// Refuses publishing approval while a project (or any app of a suite) has a blocking issue.
pub async fn ensure_publishable(
    state: &AppState,
    target: &crate::publication::PublicationTarget,
) -> Result<(), ApiError> {
    use crate::{entity::app_group_member, publication::PublicationTarget};
    let app_ids: Vec<String> = match target {
        PublicationTarget::App(app_id) => vec![app_id.clone()],
        PublicationTarget::Group(group_id) => app_group_member::Entity::find()
            .filter(app_group_member::Column::GroupId.eq(group_id))
            .all(&state.db)
            .await?
            .into_iter()
            .map(|member| member.app_id)
            .collect(),
    };
    let register = load(state).await?;
    let reasons: Vec<String> = register
        .projects
        .iter()
        .filter(|project| app_ids.contains(&project.app_id))
        .flat_map(|project| {
            project
                .issues
                .iter()
                .filter(|issue| issue.severity == super::model::Severity::Blocking)
                .map(move |issue| format!("{} {}", project.name, blocking_reason(issue)))
        })
        .collect();
    if reasons.is_empty() {
        return Ok(());
    }
    Err(ApiError::bad_request(format!(
        "Approval blocked: {}. Fix this first or change the model's approval.",
        reasons.join("; ")
    )))
}
