use super::{
    duties::Duty,
    model::{Issue, ModelApproval},
    projects::{ProjectRow, rows},
    register::{
        self, EMBEDDING_USAGE, LLM_USAGE, ProjectEntry, Register, Registry, USAGE_WINDOW_DAYS,
        UsageColumns, board_name, display_name, load_assessments, load_observations, load_usage,
        load_users, sum_bigint, usage_base, utc,
    },
    reviews::{self, AssessmentSummary, ReviewItem},
};
use crate::{
    entity::{
        ai_act_assessment, app, app_board_score, app_data_source, app_package,
        embedding_usage_tracking, execution_usage_daily, llm_usage_tracking, membership, meta,
        publication_log, publication_request, role,
        sea_orm_active_enums::{AiActAssessmentStatus, ExecutionStatus, PublicationRequestStatus},
        technical_user,
    },
    error::ApiError,
    middleware::jwt::AppUser,
    permission::global_permission::GlobalPermission,
    routes::app::{ai_act::signals::Signals, board::scoring::FlaggedPattern},
    state::AppState,
    utils::stats_period::StatsPeriod,
};
use axum::{
    Extension, Json,
    extract::{Path, State},
};
use chrono::{DateTime, Duration, FixedOffset, Utc};
use sea_orm::{
    ColumnTrait, DatabaseConnection, EntityTrait, FromQueryResult, QueryFilter, QueryOrder,
    QuerySelect,
    sea_query::{Expr, ExprTrait, SimpleExpr},
};
use serde::Serialize;
use std::collections::{BTreeMap, HashMap, HashSet};
use utoipa::ToSchema;

const MAX_HISTORY: usize = 20;
const MAX_SPEND_ROWS: usize = 20;
const MAX_FLAGGED: usize = 8;

#[derive(Clone, Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProjectModel {
    pub provider: Option<String>,
    pub model_id: String,
    pub approval: ModelApproval,
    pub allowed_data: Option<Vec<String>>,
    pub dynamic_selector: bool,
    pub drift_flagged: bool,
    pub source: Option<String>,
    pub first_seen_at: Option<String>,
    pub last_seen_at: Option<String>,
    pub calls_30d: i64,
    pub spend_30d_micros: i64,
}

#[derive(Clone, Debug, Serialize, ToSchema)]
#[schema(as = GovBoardScores)]
pub struct BoardScores {
    pub security: i32,
    pub privacy: i32,
    pub performance: i32,
    pub governance: i32,
    pub reliability: i32,
    pub cost: i32,
}

#[derive(Clone, Debug, Serialize, ToSchema)]
#[schema(as = GovFlaggedNode)]
pub struct FlaggedNode {
    pub node: String,
    pub category: String,
    pub score: u8,
    pub count: u32,
}

#[derive(Clone, Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProjectBoard {
    pub board_id: String,
    pub name: Option<String>,
    pub stage: Option<String>,
    pub worst_score: i32,
    pub worst_dimension: String,
    pub scores: BoardScores,
    pub node_count: i32,
    pub computed_at: String,
    pub flagged: Vec<FlaggedNode>,
}

#[derive(Clone, Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProjectDataSource {
    pub id: String,
    pub name: String,
    pub driver: String,
    pub last_check_status: Option<String>,
    pub last_checked_at: Option<String>,
}

#[derive(FromQueryResult)]
struct DataSourceRow {
    id: String,
    name: String,
    driver: String,
    last_check_status: Option<String>,
    last_checked_at: Option<DateTime<FixedOffset>>,
}

#[derive(Clone, Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProjectPackage {
    pub package_id: String,
    pub name: Option<String>,
    pub version: String,
    pub auto_update: bool,
    pub stale: bool,
}

#[derive(Clone, Debug, Default, Serialize, ToSchema)]
#[schema(as = GovCapabilities)]
#[serde(rename_all = "camelCase")]
pub struct Capabilities {
    pub chatbot: bool,
    pub genai: bool,
    pub emotion_biometric: bool,
    pub biometric_id: bool,
    pub web_scraping: bool,
    pub external_network: bool,
    pub external_storage_write: bool,
}

#[derive(Clone, Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProjectUses {
    pub models: Vec<ProjectModel>,
    pub boards: Vec<ProjectBoard>,
    pub data_sources: Vec<ProjectDataSource>,
    pub packages: Vec<ProjectPackage>,
    pub capabilities: Option<Capabilities>,
    pub personal_data: Option<bool>,
}

#[derive(Clone, Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProjectMember {
    pub user_id: String,
    pub name: Option<String>,
    pub username: Option<String>,
    pub avatar: Option<String>,
    pub role: String,
    pub is_owner: bool,
    pub last_seen_at: Option<String>,
}

#[derive(Clone, Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProjectTechnicalUser {
    pub id: String,
    pub name: String,
    pub role: Option<String>,
    pub valid_until: Option<String>,
    pub created_at: String,
}

#[derive(Clone, Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProjectPeople {
    pub members: Vec<ProjectMember>,
    pub technical_users: Vec<ProjectTechnicalUser>,
}

#[derive(Clone, Debug, Serialize, ToSchema)]
#[schema(as = GovDailySpend)]
pub struct DailySpend {
    pub day: String,
    pub micros: i64,
}

#[derive(Clone, Debug, Default, Serialize, ToSchema)]
#[schema(as = GovSpendRow)]
pub struct SpendRow {
    pub id: String,
    pub name: Option<String>,
    pub calls: i64,
    pub tokens: i64,
    pub micros: i64,
}

#[derive(Clone, Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProjectBudget {
    pub limit_micros: Option<i64>,
    pub used_micros: i64,
    pub period_end: String,
}

#[derive(Clone, Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProjectCost {
    pub ai_spend_30d_micros: i64,
    pub runs_30d: i64,
    pub failed_runs_30d: i64,
    pub daily: Vec<DailySpend>,
    pub by_person: Vec<SpendRow>,
    pub by_model: Vec<SpendRow>,
    pub budget: ProjectBudget,
}

#[derive(Clone, Copy, Debug, Serialize, ToSchema)]
#[schema(as = GovHistoryKind)]
#[serde(rename_all = "snake_case")]
pub enum HistoryKind {
    Publication,
    Assessment,
}

#[derive(Clone, Debug, Serialize, ToSchema)]
#[schema(as = GovHistoryEntry)]
#[serde(rename_all = "camelCase")]
pub struct HistoryEntry {
    pub at: String,
    pub kind: HistoryKind,
    pub action: String,
    pub actor_name: Option<String>,
    pub message: Option<String>,
}

#[derive(Clone, Debug, Serialize, ToSchema)]
pub struct ProjectCompliance {
    pub enabled: bool,
    pub assessment: Option<AssessmentSummary>,
    pub duties: Vec<Duty>,
    pub history: Vec<HistoryEntry>,
}

#[derive(Clone, Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProjectDetail {
    pub project: ProjectRow,
    pub description: Option<String>,
    pub version: Option<String>,
    pub created_at: String,
    pub updated_at: String,
    pub issues: Vec<Issue>,
    pub uses: ProjectUses,
    pub people: ProjectPeople,
    pub cost: ProjectCost,
    pub compliance: ProjectCompliance,
    pub open_reviews: Vec<ReviewItem>,
}

#[derive(FromQueryResult)]
struct SpendGroupRow {
    first: Option<String>,
    second: Option<String>,
    calls: i64,
    tokens: i64,
    micros: i64,
}

#[derive(FromQueryResult)]
struct DayRow {
    day: String,
    micros: i64,
}

#[derive(FromQueryResult)]
struct RunRow {
    status: ExecutionStatus,
    runs: i64,
}

#[derive(FromQueryResult)]
struct TechnicalUserRow {
    id: String,
    name: String,
    role_id: Option<String>,
    valid_until: Option<DateTime<FixedOffset>>,
    created_at: DateTime<FixedOffset>,
}

#[derive(Clone, Copy)]
enum SpendGroup {
    Person,
    Model,
}

async fn spend_groups<E: EntityTrait>(
    db: &DatabaseConnection,
    columns: UsageColumns<E::Column>,
    tokens: SimpleExpr,
    group: SpendGroup,
    since: DateTime<Utc>,
    app_id: &str,
) -> Result<Vec<SpendGroupRow>, sea_orm::DbErr> {
    let (first, second) = match group {
        SpendGroup::Person => (columns.user, columns.technical_user),
        SpendGroup::Model => (columns.provider, columns.model),
    };
    let query = usage_base::<E>(columns, since, Some(app_id))
        .column_as(first, "first")
        .column_as(second, "second")
        .column_as(Expr::col(columns.id).count(), "calls")
        .column_as(sum_bigint(tokens), "tokens")
        .column_as(sum_bigint(Expr::col(columns.price)), "micros")
        .group_by(first)
        .group_by(second);
    query.into_model::<SpendGroupRow>().all(db).await
}

async fn daily<E: EntityTrait>(
    db: &DatabaseConnection,
    columns: UsageColumns<E::Column>,
    since: DateTime<Utc>,
    app_id: &str,
) -> Result<Vec<DayRow>, sea_orm::DbErr> {
    let bucket = StatsPeriod::Day.bucket_expr(db.get_database_backend(), "createdAt");
    let query = usage_base::<E>(columns, since, Some(app_id))
        .column_as(bucket.clone(), "day")
        .column_as(sum_bigint(Expr::col(columns.price)), "micros")
        .group_by(bucket);
    query.into_model::<DayRow>().all(db).await
}

fn merge_spend(
    rows: impl IntoIterator<Item = SpendGroupRow>,
    key: impl Fn(&SpendGroupRow) -> Option<String>,
) -> BTreeMap<String, SpendRow> {
    let mut merged: BTreeMap<String, SpendRow> = BTreeMap::new();
    for row in rows {
        let Some(id) = key(&row) else { continue };
        let entry = merged.entry(id.clone()).or_insert_with(|| SpendRow {
            id,
            ..Default::default()
        });
        entry.calls += row.calls;
        entry.tokens += row.tokens;
        entry.micros += row.micros;
    }
    merged
}

fn top(rows: impl IntoIterator<Item = SpendRow>) -> Vec<SpendRow> {
    let mut rows: Vec<SpendRow> = rows.into_iter().collect();
    rows.sort_by(|a, b| b.micros.cmp(&a.micros).then(b.calls.cmp(&a.calls)));
    rows.truncate(MAX_SPEND_ROWS);
    rows
}

fn preferred_meta(rows: Vec<meta::Model>) -> Option<meta::Model> {
    let mut rows = rows;
    let english = rows.iter().position(|m| m.lang == "en");
    match english {
        Some(index) => Some(rows.swap_remove(index)),
        None => rows.into_iter().next(),
    }
}

fn board(row: app_board_score::Model) -> ProjectBoard {
    let scores = BoardScores {
        security: row.security,
        privacy: row.privacy,
        performance: row.performance,
        governance: row.governance,
        reliability: row.reliability,
        cost: row.cost,
    };
    let worst_dimension = [
        ("security", scores.security),
        ("privacy", scores.privacy),
        ("performance", scores.performance),
        ("governance", scores.governance),
        ("reliability", scores.reliability),
        ("cost", scores.cost),
    ]
    .into_iter()
    .min_by_key(|(_, score)| *score)
    .map_or("security", |(name, _)| name)
    .to_string();
    let mut flagged: Vec<FlaggedNode> = row
        .flagged_patterns
        .clone()
        .and_then(|value| serde_json::from_value::<Vec<FlaggedPattern>>(value).ok())
        .unwrap_or_default()
        .into_iter()
        .map(|p| FlaggedNode {
            node: if p.friendly_name.is_empty() {
                p.node
            } else {
                p.friendly_name
            },
            category: p.category,
            score: p.score,
            count: p.count,
        })
        .collect();
    flagged.sort_by(|a, b| a.score.cmp(&b.score).then(b.count.cmp(&a.count)));
    flagged.truncate(MAX_FLAGGED);
    ProjectBoard {
        name: board_name(row.summary.as_ref()),
        stage: row
            .summary
            .as_ref()
            .and_then(|s| s.get("stage"))
            .and_then(serde_json::Value::as_str)
            .map(str::to_string),
        board_id: row.board_id,
        worst_score: row.worst_score,
        worst_dimension,
        scores,
        node_count: row.node_count,
        computed_at: utc(row.computed_at).to_rfc3339(),
        flagged,
    }
}

fn project_models(
    entry: &ProjectEntry,
    observations: &[crate::entity::ai_act_model_observation::Model],
    usage: &[register::UsageRow],
    registry: &Registry,
) -> Vec<ProjectModel> {
    let mut by_key: BTreeMap<(String, String), ProjectModel> = entry
        .models
        .iter()
        .map(|m| {
            (
                (m.provider.clone(), m.model_id.clone()),
                ProjectModel {
                    provider: Some(m.provider.clone()),
                    model_id: m.model_id.clone(),
                    approval: m.approval,
                    allowed_data: m.allowed_data.clone(),
                    dynamic_selector: false,
                    drift_flagged: m.drift_flagged,
                    source: None,
                    first_seen_at: m.first_seen_at.map(|at| at.to_rfc3339()),
                    last_seen_at: None,
                    calls_30d: 0,
                    spend_30d_micros: 0,
                },
            )
        })
        .collect();
    let mut dynamic: Vec<ProjectModel> = Vec::new();
    for observation in observations {
        let source = serde_json::to_value(&observation.source)
            .ok()
            .and_then(|v| v.as_str().map(str::to_string));
        let last_seen = utc(observation.last_seen_at).to_rfc3339();
        if observation.dynamic_selector {
            dynamic.push(ProjectModel {
                provider: observation.provider.clone(),
                model_id: observation.model_id.clone(),
                approval: ModelApproval::NeedsReview,
                allowed_data: None,
                dynamic_selector: true,
                drift_flagged: observation.drift_flagged,
                source,
                first_seen_at: Some(utc(observation.first_seen_at).to_rfc3339()),
                last_seen_at: Some(last_seen),
                calls_30d: 0,
                spend_30d_micros: 0,
            });
            continue;
        }
        let key = registry.canonical(observation.provider.as_deref(), &observation.model_id);
        if let Some(model) = by_key.get_mut(&key) {
            if model.source.is_none() {
                model.source = source;
            }
            if model
                .last_seen_at
                .as_deref()
                .is_none_or(|at| at < last_seen.as_str())
            {
                model.last_seen_at = Some(last_seen);
            }
        }
    }
    for row in usage {
        let key = registry.canonical(row.provider.as_deref(), &row.model_id);
        if let Some(model) = by_key.get_mut(&key) {
            model.calls_30d += row.calls;
            model.spend_30d_micros += row.price;
        }
    }
    let mut models: Vec<ProjectModel> = by_key.into_values().collect();
    models.sort_by(|a, b| {
        b.spend_30d_micros
            .cmp(&a.spend_30d_micros)
            .then(a.model_id.cmp(&b.model_id))
    });
    models.extend(dynamic);
    models
}

fn capabilities(assessment: Option<&ai_act_assessment::Model>) -> Option<Capabilities> {
    let signals: Signals = serde_json::from_value(assessment?.signals.clone()?).ok()?;
    let c = signals.capabilities;
    Some(Capabilities {
        chatbot: c.has_chatbot,
        genai: c.has_genai,
        emotion_biometric: c.has_emotion_biometric,
        biometric_id: c.has_biometric_id,
        web_scraping: c.has_web_scraping,
        external_network: c.external_network,
        external_storage_write: c.external_storage_write,
    })
}

fn assessment_history(
    versions: &[ai_act_assessment::Model],
    names: &HashMap<String, String>,
) -> Vec<(DateTime<Utc>, HistoryEntry)> {
    let mut entries = Vec::new();
    for version in versions {
        if let Some(at) = version.submitted_at {
            entries.push((
                utc(at),
                HistoryEntry {
                    at: utc(at).to_rfc3339(),
                    kind: HistoryKind::Assessment,
                    action: "submitted".to_string(),
                    actor_name: version.responsible_name.clone(),
                    message: None,
                },
            ));
        }
        let Some(at) = version.reviewed_at else {
            continue;
        };
        let action = match version.status {
            AiActAssessmentStatus::Approved => "approved",
            AiActAssessmentStatus::Rejected => "rejected",
            AiActAssessmentStatus::Blocked => "blocked",
            AiActAssessmentStatus::Draft if version.review_note.is_some() => "sent_back",
            _ => continue,
        };
        entries.push((
            utc(at),
            HistoryEntry {
                at: utc(at).to_rfc3339(),
                kind: HistoryKind::Assessment,
                action: action.to_string(),
                actor_name: version
                    .reviewed_by_id
                    .as_ref()
                    .and_then(|id| names.get(id).cloned()),
                message: version.review_note.clone(),
            },
        ));
    }
    entries
}

fn publication_history(
    requests: &[publication_request::Model],
    logs: &[publication_log::Model],
    names: &HashMap<String, String>,
) -> Vec<(DateTime<Utc>, HistoryEntry)> {
    let mut by_request: HashMap<&str, Vec<&publication_log::Model>> = HashMap::new();
    for log in logs {
        by_request
            .entry(log.request_id.as_str())
            .or_default()
            .push(log);
    }
    let name = |id: Option<&String>| id.and_then(|id| names.get(id).cloned());
    let mut entries = Vec::new();
    for request in requests {
        let request_logs = by_request.remove(request.id.as_str()).unwrap_or_default();
        let first = request_logs.first();
        let created = utc(request.created_at);
        entries.push((
            created,
            HistoryEntry {
                at: created.to_rfc3339(),
                kind: HistoryKind::Publication,
                action: "requested".to_string(),
                actor_name: name(first.and_then(|l| l.author_id.as_ref())),
                message: first.and_then(|l| l.message.clone()),
            },
        ));
        let action = match request.status {
            PublicationRequestStatus::Accepted => "approved",
            PublicationRequestStatus::Rejected => "rejected",
            PublicationRequestStatus::OnHold => "on_hold",
            PublicationRequestStatus::Pending => continue,
        };
        let decided = utc(request.updated_at);
        let reply = request_logs
            .iter()
            .skip(1)
            .rev()
            .find(|l| l.author_id.is_some() && l.author_id == request.approver_id);
        entries.push((
            decided,
            HistoryEntry {
                at: decided.to_rfc3339(),
                kind: HistoryKind::Publication,
                action: action.to_string(),
                actor_name: name(request.approver_id.as_ref()),
                message: reply.and_then(|l| l.message.clone()),
            },
        ));
    }
    entries
}

async fn find_entry(state: &AppState, app_id: &str) -> Result<(Register, usize), ApiError> {
    let register = register::load(state).await?;
    if let Some(index) = register.projects.iter().position(|p| p.app_id == app_id) {
        return Ok((register, index));
    }
    register::invalidate(state).await;
    let register = register::load(state).await?;
    let index = register
        .projects
        .iter()
        .position(|p| p.app_id == app_id)
        .ok_or_else(|| ApiError::not_found(format!("Project {app_id} not found")))?;
    Ok((register, index))
}

#[utoipa::path(
    get,
    path = "/admin/governance/projects/{app_id}",
    tag = "admin",
    description = "One project in full: its open issues, the models, boards, data sources and packages it uses, its people, its AI cost and its EU AI Act record. Requires ReadPublishing permission.",
    params(("app_id" = String, Path, description = "Project id")),
    responses(
        (status = 200, description = "The project", body = ProjectDetail),
        (status = 403, description = "Forbidden"),
        (status = 404, description = "No project with this id"),
    ),
    security(("bearer_auth" = []), ("api_key" = []))
)]
#[tracing::instrument(name = "GET /admin/governance/projects/{app_id}", skip_all, fields(app_id = %app_id))]
pub async fn get_project(
    State(state): State<AppState>,
    Extension(user): Extension<AppUser>,
    Path(app_id): Path<String>,
) -> Result<Json<ProjectDetail>, ApiError> {
    user.check_global_permission(&state, GlobalPermission::ReadPublishing)
        .await?;
    let (register, index) = find_entry(&state, &app_id).await?;
    let entry = &register.projects[index];
    let db = &state.db;
    let now = Utc::now();
    let since = now - Duration::days(USAGE_WINDOW_DAYS);
    let id = app_id.as_str();

    let llm_tokens: SimpleExpr = Expr::col(llm_usage_tracking::Column::TokenIn)
        .add(Expr::col(llm_usage_tracking::Column::TokenOut));
    let embedding_tokens: SimpleExpr = Expr::col(embedding_usage_tracking::Column::TokenCount);
    let (
        app_row,
        metas,
        observations,
        usage,
        registry,
        boards,
        data_sources,
        packages,
        members,
        roles,
        technical_users,
        llm_people,
        embedding_people,
        llm_models,
        embedding_models,
        llm_daily,
        embedding_daily,
        runs,
        versions,
        requests,
    ) = flow_like_types::tokio::join!(
        app::Entity::find_by_id(id).one(db),
        meta::Entity::find()
            .filter(meta::Column::AppId.eq(id))
            .all(db),
        load_observations(db, Some(id)),
        load_usage(db, Some(id), now),
        Registry::load(db),
        app_board_score::Entity::find()
            .filter(app_board_score::Column::AppId.eq(id))
            .order_by_asc(app_board_score::Column::WorstScore)
            .all(db),
        app_data_source::Entity::find()
            .select_only()
            .column_as(app_data_source::Column::Id, "id")
            .column_as(app_data_source::Column::Name, "name")
            .column_as(app_data_source::Column::Driver, "driver")
            .column_as(
                app_data_source::Column::LastCheckStatus,
                "last_check_status"
            )
            .column_as(app_data_source::Column::LastCheckedAt, "last_checked_at")
            .filter(app_data_source::Column::AppId.eq(id))
            .order_by_asc(app_data_source::Column::Name)
            .into_model::<DataSourceRow>()
            .all(db),
        app_package::Entity::find()
            .filter(app_package::Column::AppId.eq(id))
            .all(db),
        membership::Entity::find()
            .filter(membership::Column::AppId.eq(id))
            .all(db),
        role::Entity::find()
            .filter(role::Column::AppId.eq(id))
            .all(db),
        technical_user::Entity::find()
            .select_only()
            .column_as(technical_user::Column::Id, "id")
            .column_as(technical_user::Column::Name, "name")
            .column_as(technical_user::Column::RoleId, "role_id")
            .column_as(technical_user::Column::ValidUntil, "valid_until")
            .column_as(technical_user::Column::CreatedAt, "created_at")
            .filter(technical_user::Column::AppId.eq(id))
            .order_by_asc(technical_user::Column::Name)
            .into_model::<TechnicalUserRow>()
            .all(db),
        spend_groups::<llm_usage_tracking::Entity>(
            db,
            LLM_USAGE,
            llm_tokens.clone(),
            SpendGroup::Person,
            since,
            id
        ),
        spend_groups::<embedding_usage_tracking::Entity>(
            db,
            EMBEDDING_USAGE,
            embedding_tokens.clone(),
            SpendGroup::Person,
            since,
            id
        ),
        spend_groups::<llm_usage_tracking::Entity>(
            db,
            LLM_USAGE,
            llm_tokens,
            SpendGroup::Model,
            since,
            id
        ),
        spend_groups::<embedding_usage_tracking::Entity>(
            db,
            EMBEDDING_USAGE,
            embedding_tokens,
            SpendGroup::Model,
            since,
            id
        ),
        daily::<llm_usage_tracking::Entity>(db, LLM_USAGE, since, id),
        daily::<embedding_usage_tracking::Entity>(db, EMBEDDING_USAGE, since, id),
        execution_usage_daily::Entity::find()
            .select_only()
            .column_as(execution_usage_daily::Column::Status, "status")
            .column_as(
                sum_bigint(Expr::col(execution_usage_daily::Column::Executions)),
                "runs"
            )
            .filter(execution_usage_daily::Column::AppId.eq(id))
            .filter(execution_usage_daily::Column::Day.gte(since.date_naive()))
            .group_by(execution_usage_daily::Column::Status)
            .into_model::<RunRow>()
            .all(db),
        ai_act_assessment::Entity::find()
            .filter(ai_act_assessment::Column::AppId.eq(id))
            .order_by_asc(ai_act_assessment::Column::Version)
            .all(db),
        publication_request::Entity::find()
            .filter(publication_request::Column::AppId.eq(id))
            .all(db),
    );
    let app_row = app_row?.ok_or_else(|| ApiError::not_found(format!("Project {id} not found")))?;
    let (observations, usage, registry, boards) = (observations?, usage?, registry?, boards?);
    let (data_sources, packages, members, roles) = (data_sources?, packages?, members?, roles?);
    let technical_users = technical_users?;
    let (versions, requests) = (versions?, requests?);

    let package_ids: Vec<String> = packages.iter().map(|p| p.package_id.clone()).collect();
    let request_ids: Vec<String> = requests.iter().map(|r| r.id.clone()).collect();
    let (package_metas, logs, latest) = flow_like_types::tokio::join!(
        meta::Entity::find()
            .filter(meta::Column::WasmPackageId.is_in(package_ids))
            .all(db),
        publication_log::Entity::find()
            .filter(publication_log::Column::RequestId.is_in(request_ids))
            .order_by_asc(publication_log::Column::CreatedAt)
            .all(db),
        load_assessments(db, Some(id)),
    );
    let (package_metas, logs) = (package_metas?, logs?);
    let latest = latest?.remove(id);

    let person_rows = merge_spend(llm_people?.into_iter().chain(embedding_people?), |row| {
        row.first.clone().or_else(|| row.second.clone())
    });
    let model_rows = merge_spend(llm_models?.into_iter().chain(embedding_models?), |row| {
        let key = registry.canonical(row.first.as_deref(), row.second.as_deref()?);
        Some(format!("{}/{}", key.0, key.1))
    });
    let mut daily_totals: BTreeMap<String, i64> = BTreeMap::new();
    for row in llm_daily?.into_iter().chain(embedding_daily?) {
        *daily_totals.entry(row.day).or_insert(0) += row.micros;
    }
    let (mut runs_30d, mut failed_runs_30d) = (0, 0);
    for row in runs? {
        runs_30d += row.runs;
        if matches!(row.status, ExecutionStatus::Error | ExecutionStatus::Fatal) {
            failed_runs_30d += row.runs;
        }
    }

    let user_ids: HashSet<String> = members
        .iter()
        .map(|m| m.user_id.clone())
        .chain(person_rows.keys().cloned())
        .chain(logs.iter().filter_map(|l| l.author_id.clone()))
        .chain(requests.iter().filter_map(|r| r.approver_id.clone()))
        .chain(versions.iter().filter_map(|v| v.reviewed_by_id.clone()))
        .collect();
    let users = load_users(db, user_ids).await?;
    let mut names: HashMap<String, String> = users
        .iter()
        .filter_map(|(id, u)| Some((id.clone(), display_name(u)?)))
        .collect();
    let role_names: HashMap<&str, &str> = roles
        .iter()
        .map(|r| (r.id.as_str(), r.name.as_str()))
        .collect();
    for technical in &technical_users {
        names
            .entry(technical.id.clone())
            .or_insert_with(|| technical.name.clone());
    }

    let mut people: Vec<ProjectMember> = members
        .iter()
        .map(|m| {
            let user = users.get(&m.user_id);
            ProjectMember {
                user_id: m.user_id.clone(),
                name: user.and_then(display_name),
                username: user.and_then(|u| u.username.clone()),
                avatar: user.and_then(|u| u.avatar.clone()),
                role: role_names
                    .get(m.role_id.as_str())
                    .map_or_else(|| m.role_id.clone(), |n| n.to_string()),
                is_owner: app_row.owner_role_id.as_deref() == Some(m.role_id.as_str()),
                last_seen_at: user
                    .and_then(|u| u.last_seen_at)
                    .map(|at| utc(at).to_rfc3339()),
            }
        })
        .collect();
    people.sort_by(|a, b| {
        b.is_owner
            .cmp(&a.is_owner)
            .then_with(|| a.name.cmp(&b.name))
    });

    let package_names: HashMap<String, String> = {
        let mut grouped: HashMap<String, Vec<meta::Model>> = HashMap::new();
        for m in package_metas {
            if let Some(package_id) = m.wasm_package_id.clone() {
                grouped.entry(package_id).or_default().push(m);
            }
        }
        grouped
            .into_iter()
            .filter_map(|(id, rows)| Some((id, preferred_meta(rows)?.name)))
            .collect()
    };

    let mut history: Vec<(DateTime<Utc>, HistoryEntry)> =
        publication_history(&requests, &logs, &names);
    history.extend(assessment_history(&versions, &names));
    history.sort_by_key(|entry| std::cmp::Reverse(entry.0));
    history.truncate(MAX_HISTORY);

    let open_reviews: Vec<ReviewItem> = reviews::queue(&state, &register)
        .await?
        .into_iter()
        .filter(|r| r.app_id.as_deref() == Some(id))
        .collect();
    let project = rows(&state, &[entry])
        .await
        .into_iter()
        .next()
        .unwrap_or_else(|| ProjectRow::from_entry(entry, None));
    let (_, period_end) = crate::quota::monthly_period(now, None);

    Ok(Json(ProjectDetail {
        description: preferred_meta(metas?).and_then(|m| m.description),
        version: entry.version.clone(),
        created_at: utc(app_row.created_at).to_rfc3339(),
        updated_at: entry.updated_at.to_rfc3339(),
        issues: entry.issues.clone(),
        uses: ProjectUses {
            models: project_models(entry, &observations, &usage, &registry),
            boards: boards.into_iter().map(board).collect(),
            data_sources: data_sources
                .into_iter()
                .map(|row| ProjectDataSource {
                    id: row.id,
                    name: row.name,
                    driver: row.driver,
                    last_check_status: row.last_check_status,
                    last_checked_at: row.last_checked_at.map(|at| utc(at).to_rfc3339()),
                })
                .collect(),
            packages: packages
                .into_iter()
                .map(|p| ProjectPackage {
                    name: package_names.get(&p.package_id).cloned(),
                    package_id: p.package_id,
                    version: p.version,
                    auto_update: p.auto_update,
                    stale: p.stale,
                })
                .collect(),
            capabilities: capabilities(latest.as_ref()),
            personal_data: entry.assessment.as_ref().and_then(|a| a.personal_data),
        },
        people: ProjectPeople {
            members: people,
            technical_users: technical_users
                .into_iter()
                .map(|t| ProjectTechnicalUser {
                    role: t
                        .role_id
                        .as_deref()
                        .and_then(|r| role_names.get(r).map(|n| n.to_string())),
                    id: t.id,
                    name: t.name,
                    valid_until: t.valid_until.map(|at| utc(at).to_rfc3339()),
                    created_at: utc(t.created_at).to_rfc3339(),
                })
                .collect(),
        },
        cost: ProjectCost {
            ai_spend_30d_micros: entry.spend_30d_micros,
            runs_30d,
            failed_runs_30d,
            daily: daily_totals
                .into_iter()
                .map(|(day, micros)| DailySpend { day, micros })
                .collect(),
            by_person: top(person_rows.into_values().map(|mut row| {
                row.name = names.get(&row.id).cloned();
                row
            })),
            by_model: top(model_rows.into_values().map(|mut row| {
                row.name = row.id.split_once('/').map(|(_, model)| model.to_string());
                row
            })),
            budget: ProjectBudget {
                limit_micros: entry.budget_micros,
                used_micros: entry.month_spend_micros,
                period_end: period_end.to_rfc3339(),
            },
        },
        compliance: ProjectCompliance {
            enabled: register.ai_act_enabled,
            assessment: latest.as_ref().map(AssessmentSummary::from_model),
            duties: entry.duties.clone(),
            history: history.into_iter().map(|(_, e)| e).collect(),
        },
        open_reviews,
        project,
    }))
}
