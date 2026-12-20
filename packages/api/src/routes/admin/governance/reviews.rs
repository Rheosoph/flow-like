use super::{
    model::{
        AssessmentState, Issue, IssueKind, ModelApproval, Risk, Severity, params, visibility_str,
    },
    models::{GovModel, load_catalog},
    register::{
        self, ProjectEntry, Register, board_name, display_name, load_users, standalone_submitted,
        utc,
    },
};
use crate::{
    audit,
    entity::{
        ai_act_assessment, app, app_board_score, app_group_member, meta, page, publication_log,
        publication_request,
        sea_orm_active_enums::{AiActAssessmentStatus, AiRiskCategory, PublicationRequestStatus},
    },
    error::ApiError,
    middleware::jwt::AppUser,
    permission::global_permission::GlobalPermission,
    routes::admin::publication::upsert_requests::{PublicationDecision, review_request},
    state::AppState,
};
use axum::{
    Extension, Json,
    extract::{Path, Query, State},
};
use chrono::{DateTime, Utc};
use sea_orm::{
    ActiveModelTrait, ActiveValue::Set, ColumnTrait, EntityTrait, QueryFilter, QueryOrder,
    QuerySelect,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{BTreeMap, HashMap};
use utoipa::{IntoParams, ToSchema};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[schema(as = GovReviewKind)]
#[serde(rename_all = "snake_case")]
pub enum ReviewKind {
    Publication,
    Suite,
    Assessment,
    Model,
}

impl ReviewKind {
    fn as_str(self) -> &'static str {
        match self {
            ReviewKind::Publication => "publication",
            ReviewKind::Suite => "suite",
            ReviewKind::Assessment => "assessment",
            ReviewKind::Model => "model",
        }
    }

    fn parse(value: &str) -> Option<Self> {
        match value {
            "publication" => Some(ReviewKind::Publication),
            "suite" => Some(ReviewKind::Suite),
            "assessment" => Some(ReviewKind::Assessment),
            "model" => Some(ReviewKind::Model),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
#[schema(as = GovRequester)]
pub struct Requester {
    pub id: String,
    pub name: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
#[schema(as = GovReviewItem)]
#[serde(rename_all = "camelCase")]
pub struct ReviewItem {
    pub id: String,
    pub kind: ReviewKind,
    pub subject_id: String,
    pub app_id: Option<String>,
    pub group_id: Option<String>,
    pub title: String,
    pub target_visibility: Option<String>,
    pub status: String,
    pub requested_by: Option<Requester>,
    pub requested_at: String,
    pub risk: Option<Risk>,
    pub assessment_status: Option<AssessmentState>,
    pub app_count: Option<u64>,
    pub used_by: Option<u64>,
}

#[derive(Clone, Debug, Serialize, ToSchema)]
#[schema(as = GovReviewList)]
pub struct ReviewList {
    pub items: Vec<ReviewItem>,
    pub counts: HashMap<String, u64>,
}

#[derive(Clone, Debug, Deserialize, IntoParams)]
pub struct ReviewListQuery {
    /// publication, suite, assessment or model; all kinds when omitted.
    pub kind: Option<String>,
}

fn sort_key(item: &ReviewItem) -> (String, String) {
    (item.requested_at.clone(), item.id.clone())
}

/// Projects using a model and when one of them first used it.
type ModelUsage = (u64, Option<DateTime<Utc>>);

fn model_reviews(register: &Register) -> Vec<ReviewItem> {
    let mut by_key: BTreeMap<(String, String), ModelUsage> = BTreeMap::new();
    for project in &register.projects {
        for model in &project.models {
            if model.approval != ModelApproval::NeedsReview {
                continue;
            }
            let entry = by_key
                .entry((model.provider.clone(), model.model_id.clone()))
                .or_insert((0, None));
            entry.0 += 1;
            if let Some(seen) = model.first_seen_at {
                entry.1 = Some(entry.1.map_or(seen, |at| at.min(seen)));
            }
        }
    }
    by_key
        .into_iter()
        .map(|((provider, model_id), (used_by, seen))| {
            let subject = format!("{provider}/{model_id}");
            ReviewItem {
                id: format!("model:{subject}"),
                kind: ReviewKind::Model,
                subject_id: subject,
                app_id: None,
                group_id: None,
                title: model_id,
                target_visibility: None,
                status: "needs_review".to_string(),
                requested_by: None,
                requested_at: seen.unwrap_or(register.checked_at).to_rfc3339(),
                risk: None,
                assessment_status: None,
                app_count: None,
                used_by: Some(used_by),
            }
        })
        .collect()
}

fn assessment_review(project: &ProjectEntry) -> Option<ReviewItem> {
    if !standalone_submitted(project) {
        return None;
    }
    let assessment = project.assessment.as_ref()?;
    Some(ReviewItem {
        id: format!("assessment:{}", assessment.id),
        kind: ReviewKind::Assessment,
        subject_id: assessment.id.clone(),
        app_id: Some(project.app_id.clone()),
        group_id: None,
        title: project.name.clone(),
        target_visibility: None,
        status: "submitted".to_string(),
        requested_by: assessment.responsible_user_id.clone().map(|id| Requester {
            id,
            name: assessment.responsible_name.clone(),
        }),
        requested_at: assessment
            .submitted_at
            .unwrap_or(assessment.updated_at)
            .to_rfc3339(),
        risk: Some(project.risk),
        assessment_status: project.assessment_state,
        app_count: None,
        used_by: None,
    })
}

async fn first_logs(
    state: &AppState,
    request_ids: Vec<String>,
) -> Result<HashMap<String, publication_log::Model>, ApiError> {
    if request_ids.is_empty() {
        return Ok(HashMap::new());
    }
    let mut first = HashMap::new();
    for log in publication_log::Entity::find()
        .filter(publication_log::Column::RequestId.is_in(request_ids))
        .order_by_desc(publication_log::Column::CreatedAt)
        .all(&state.db)
        .await?
    {
        first.insert(log.request_id.clone(), log);
    }
    Ok(first)
}

async fn group_names(
    state: &AppState,
    group_ids: &[String],
) -> Result<HashMap<String, String>, ApiError> {
    if group_ids.is_empty() {
        return Ok(HashMap::new());
    }
    let mut names = HashMap::new();
    for row in meta::Entity::find()
        .filter(meta::Column::GroupId.is_in(group_ids.iter().cloned()))
        .all(&state.db)
        .await?
    {
        let Some(group_id) = row.group_id else {
            continue;
        };
        if row.lang == "en" || !names.contains_key(&group_id) {
            names.insert(group_id, row.name);
        }
    }
    Ok(names)
}

async fn group_members(
    state: &AppState,
    group_ids: &[String],
) -> Result<HashMap<String, Vec<String>>, ApiError> {
    if group_ids.is_empty() {
        return Ok(HashMap::new());
    }
    let mut members: HashMap<String, Vec<String>> = HashMap::new();
    for row in app_group_member::Entity::find()
        .filter(app_group_member::Column::GroupId.is_in(group_ids.iter().cloned()))
        .order_by_asc(app_group_member::Column::Position)
        .all(&state.db)
        .await?
    {
        members.entry(row.group_id).or_default().push(row.app_id);
    }
    Ok(members)
}

fn request_item(
    request: &publication_request::Model,
    register: &Register,
    log: Option<&publication_log::Model>,
    requester_names: &HashMap<String, String>,
    group_titles: &HashMap<String, String>,
    members: &HashMap<String, Vec<String>>,
) -> ReviewItem {
    let project = request
        .app_id
        .as_deref()
        .and_then(|id| register.projects.iter().find(|p| p.app_id == id));
    let (kind, subject_title) = match (&request.app_id, &request.group_id) {
        (_, Some(group_id)) => (
            ReviewKind::Suite,
            group_titles
                .get(group_id)
                .cloned()
                .unwrap_or_else(|| group_id.clone()),
        ),
        (Some(app_id), None) => (
            ReviewKind::Publication,
            project.map_or_else(|| app_id.clone(), |p| p.name.clone()),
        ),
        (None, None) => (ReviewKind::Publication, request.id.clone()),
    };
    ReviewItem {
        id: format!("{}:{}", kind.as_str(), request.id),
        kind,
        subject_id: request.id.clone(),
        app_id: request.app_id.clone(),
        group_id: request.group_id.clone(),
        title: subject_title,
        target_visibility: Some(visibility_str(&request.target_visibility).to_string()),
        status: super::model::request_status_str(&request.status).to_string(),
        requested_by: log
            .and_then(|log| log.author_id.clone())
            .map(|id| Requester {
                name: requester_names.get(&id).cloned(),
                id,
            }),
        requested_at: utc(request.created_at).to_rfc3339(),
        risk: project.map(|p| p.risk),
        assessment_status: project.and_then(|p| p.assessment_state),
        app_count: request
            .group_id
            .as_ref()
            .map(|g| members.get(g).map_or(0, |m| m.len() as u64)),
        used_by: None,
    }
}

/// Everything waiting for a decision, oldest first.
pub async fn queue(state: &AppState, register: &Register) -> Result<Vec<ReviewItem>, ApiError> {
    let requests = publication_request::Entity::find()
        .filter(publication_request::Column::Status.is_in([
            PublicationRequestStatus::Pending,
            PublicationRequestStatus::OnHold,
        ]))
        .all(&state.db)
        .await?;
    let logs = first_logs(state, requests.iter().map(|r| r.id.clone()).collect()).await?;
    let users = load_users(&state.db, logs.values().filter_map(|l| l.author_id.clone())).await?;
    let requester_names: HashMap<String, String> = users
        .iter()
        .filter_map(|(id, user)| Some((id.clone(), display_name(user)?)))
        .collect();
    let group_ids: Vec<String> = requests.iter().filter_map(|r| r.group_id.clone()).collect();
    let (titles, members) = flow_like_types::tokio::join!(
        group_names(state, &group_ids),
        group_members(state, &group_ids)
    );
    let (titles, members) = (titles?, members?);

    let mut items: Vec<ReviewItem> = requests
        .iter()
        .map(|request| {
            request_item(
                request,
                register,
                logs.get(&request.id),
                &requester_names,
                &titles,
                &members,
            )
        })
        .collect();
    if register.ai_act_enabled {
        items.extend(register.projects.iter().filter_map(assessment_review));
    }
    items.extend(model_reviews(register));
    items.sort_by_key(sort_key);
    Ok(items)
}

#[utoipa::path(
    get,
    path = "/admin/governance/reviews",
    tag = "admin",
    description = "Everything waiting for a governance decision: publication and suite requests, submitted EU AI Act assessments and models nobody has reviewed. Requires ReadPublishing permission.",
    params(ReviewListQuery),
    responses(
        (status = 200, description = "Review queue, oldest first", body = ReviewList),
        (status = 403, description = "Forbidden"),
    ),
    security(("bearer_auth" = []), ("api_key" = []))
)]
#[tracing::instrument(name = "GET /admin/governance/reviews", skip_all)]
pub async fn list_reviews(
    State(state): State<AppState>,
    Extension(user): Extension<AppUser>,
    Query(query): Query<ReviewListQuery>,
) -> Result<Json<ReviewList>, ApiError> {
    user.check_global_permission(&state, GlobalPermission::ReadPublishing)
        .await?;
    let register = register::load(&state).await?;
    let all = queue(&state, &register).await?;
    let mut counts: HashMap<String, u64> = [
        ReviewKind::Publication,
        ReviewKind::Suite,
        ReviewKind::Assessment,
        ReviewKind::Model,
    ]
    .into_iter()
    .map(|kind| (kind.as_str().to_string(), 0))
    .chain([("all".to_string(), all.len() as u64)])
    .collect();
    for item in &all {
        *counts.entry(item.kind.as_str().to_string()).or_default() += 1;
    }
    let filter = query.kind.as_deref().and_then(ReviewKind::parse);
    let items = all
        .into_iter()
        .filter(|item| filter.is_none_or(|kind| item.kind == kind))
        .collect();
    Ok(Json(ReviewList { items, counts }))
}

#[derive(Clone, Debug, Serialize, ToSchema)]
#[schema(as = GovCheckId)]
#[serde(rename_all = "snake_case")]
pub enum CheckId {
    AssessmentReady,
    ModelsApproved,
    DataAllowed,
    NoBlockingIssues,
    BoardChecksOk,
}

#[derive(Clone, Debug, Serialize, ToSchema)]
#[schema(as = GovCheck)]
pub struct Check {
    pub id: CheckId,
    pub passed: bool,
    #[schema(value_type = Object)]
    pub params: serde_json::Map<String, serde_json::Value>,
}

#[derive(Clone, Debug, Serialize, ToSchema)]
#[schema(as = GovChangeKind)]
#[serde(rename_all = "snake_case")]
pub enum ChangeKind {
    Visibility,
    UnreviewedModel,
    RuntimeModel,
    PersonalData,
    SuiteApps,
    AssessmentRisk,
}

#[derive(Clone, Debug, Serialize, ToSchema)]
#[schema(as = GovChange)]
pub struct Change {
    pub kind: ChangeKind,
    /// blocking, action, upcoming or info.
    pub severity: String,
    #[schema(value_type = Object)]
    pub params: serde_json::Map<String, serde_json::Value>,
}

#[derive(Clone, Debug, Serialize, ToSchema)]
#[schema(as = GovThreadEntry)]
#[serde(rename_all = "camelCase")]
pub struct ThreadEntry {
    pub at: String,
    pub author_name: Option<String>,
    pub message: Option<String>,
    pub status: Option<String>,
}

#[derive(Clone, Debug, Serialize, ToSchema)]
#[schema(as = GovBoardRef)]
#[serde(rename_all = "camelCase")]
pub struct BoardRef {
    pub board_id: String,
    pub name: Option<String>,
}

#[derive(Clone, Debug, Serialize, ToSchema)]
#[schema(as = GovPageRef)]
#[serde(rename_all = "camelCase")]
pub struct PageRef {
    pub page_id: String,
    pub name: Option<String>,
    pub board_id: Option<String>,
}

#[derive(Clone, Debug, Serialize, ToSchema)]
#[schema(as = GovSuiteApp)]
#[serde(rename_all = "camelCase")]
pub struct SuiteApp {
    pub app_id: String,
    pub name: String,
    pub risk: Risk,
    pub assessment_status: Option<AssessmentState>,
}

#[derive(Clone, Debug, Serialize, ToSchema)]
#[schema(as = GovAssessmentSummary)]
#[serde(rename_all = "camelCase")]
pub struct AssessmentSummary {
    pub id: String,
    pub status: AssessmentState,
    pub risk: Risk,
    pub conformity_score: Option<i32>,
    pub conformity_band: Option<String>,
    pub submitted_at: Option<String>,
    pub reviewed_at: Option<String>,
    pub review_note: Option<String>,
    pub responsible_name: Option<String>,
    pub updated_at: String,
    pub rationale: Vec<String>,
}

impl AssessmentSummary {
    pub fn from_model(assessment: &ai_act_assessment::Model) -> Self {
        let signals: crate::routes::app::ai_act::signals::Signals = assessment
            .signals
            .clone()
            .and_then(|value| serde_json::from_value(value).ok())
            .unwrap_or_default();
        let rationale =
            crate::routes::app::ai_act::questionnaire::classify(&assessment.answers, &signals)
                .rationale;
        Self {
            id: assessment.id.clone(),
            status: AssessmentState::from(&assessment.status),
            risk: Risk::from_assessment(&assessment.risk_category),
            conformity_score: assessment.conformity_score,
            conformity_band: assessment.conformity_band.clone(),
            submitted_at: assessment.submitted_at.map(|at| utc(at).to_rfc3339()),
            reviewed_at: assessment.reviewed_at.map(|at| utc(at).to_rfc3339()),
            review_note: assessment.review_note.clone(),
            responsible_name: assessment.responsible_name.clone(),
            updated_at: utc(assessment.updated_at).to_rfc3339(),
            rationale,
        }
    }
}

#[derive(Clone, Debug, Serialize, ToSchema)]
#[schema(as = GovReviewDetail)]
#[serde(rename_all = "camelCase")]
pub struct ReviewDetail {
    pub item: ReviewItem,
    pub checks: Vec<Check>,
    pub changes: Vec<Change>,
    pub issues: Vec<Issue>,
    pub boards: Vec<BoardRef>,
    pub pages: Vec<PageRef>,
    pub thread: Vec<ThreadEntry>,
    pub assessment: Option<AssessmentSummary>,
    pub model: Option<GovModel>,
    pub apps: Vec<SuiteApp>,
}

fn has(issues: &[&Issue], kinds: &[IssueKind]) -> usize {
    issues.iter().filter(|i| kinds.contains(&i.kind)).count()
}

/// Automatic checks over one or more projects; the AI Act check only runs with the module on.
fn checks(projects: &[&ProjectEntry], ai_act_enabled: bool) -> Vec<Check> {
    let issues: Vec<&Issue> = projects.iter().flat_map(|p| p.issues.iter()).collect();
    let mut out = Vec::new();
    if ai_act_enabled {
        let not_ready = projects
            .iter()
            .filter(|p| {
                p.uses_ai
                    && !p.assessment.as_ref().is_some_and(|a| {
                        !matches!(
                            a.status,
                            AiActAssessmentStatus::Draft | AiActAssessmentStatus::Blocked
                        )
                    })
            })
            .count();
        out.push(Check {
            id: CheckId::AssessmentReady,
            passed: not_ready == 0,
            params: params([("count", json!(not_ready))]),
        });
    }
    let unapproved = has(
        &issues,
        &[IssueKind::ModelNeedsReview, IssueKind::ModelBlocked],
    );
    out.push(Check {
        id: CheckId::ModelsApproved,
        passed: unapproved == 0,
        params: params([("count", json!(unapproved))]),
    });
    let data = has(&issues, &[IssueKind::ModelDataNotAllowed]);
    out.push(Check {
        id: CheckId::DataAllowed,
        passed: data == 0,
        params: params([("count", json!(data))]),
    });
    let blocking = issues
        .iter()
        .filter(|i| i.severity == Severity::Blocking)
        .count();
    out.push(Check {
        id: CheckId::NoBlockingIssues,
        passed: blocking == 0,
        params: params([("count", json!(blocking))]),
    });
    let (blocking, high) = projects
        .iter()
        .flat_map(|project| project.boards.iter())
        .fold((0u32, 0u32), |(blocking, high), board| {
            (blocking + board.counts.blocking, high + board.counts.high)
        });
    out.push(Check {
        id: CheckId::BoardChecksOk,
        passed: blocking == 0 && high == 0,
        params: params([("blocking", json!(blocking)), ("high", json!(high))]),
    });
    out
}

fn change(
    kind: ChangeKind,
    severity: &str,
    params: serde_json::Map<String, serde_json::Value>,
) -> Change {
    Change {
        kind,
        severity: severity.to_string(),
        params,
    }
}

fn project_changes(project: &ProjectEntry) -> Vec<Change> {
    let mut out = Vec::new();
    for model in &project.models {
        if model.approval == ModelApproval::NeedsReview {
            out.push(change(
                ChangeKind::UnreviewedModel,
                "action",
                params([
                    ("model", json!(model.model_id)),
                    ("provider", json!(model.provider)),
                ]),
            ));
        }
    }
    if project.dynamic_model {
        out.push(change(ChangeKind::RuntimeModel, "action", params([])));
    }
    if project
        .assessment
        .as_ref()
        .is_some_and(|a| a.personal_data == Some(true))
    {
        out.push(change(ChangeKind::PersonalData, "info", params([])));
    }
    if let Some(assessment) = &project.assessment {
        let severity = match assessment.risk {
            AiRiskCategory::Prohibited => "blocking",
            AiRiskCategory::High => "action",
            _ => "info",
        };
        out.push(change(
            ChangeKind::AssessmentRisk,
            severity,
            params([("risk", json!(project.risk))]),
        ));
    }
    out
}

fn visibility_change(from: Option<&str>, to: &str) -> Change {
    let public = matches!(to, "public" | "public_request_access");
    change(
        ChangeKind::Visibility,
        if public { "action" } else { "info" },
        params([("from", json!(from)), ("to", json!(to))]),
    )
}

async fn thread(state: &AppState, request_id: &str) -> Result<Vec<ThreadEntry>, ApiError> {
    let logs = publication_log::Entity::find()
        .filter(publication_log::Column::RequestId.eq(request_id))
        .order_by_asc(publication_log::Column::CreatedAt)
        .all(&state.db)
        .await?;
    let users = load_users(&state.db, logs.iter().filter_map(|l| l.author_id.clone())).await?;
    Ok(logs
        .into_iter()
        .map(|log| ThreadEntry {
            at: utc(log.created_at).to_rfc3339(),
            author_name: log
                .author_id
                .as_ref()
                .and_then(|id| users.get(id))
                .and_then(display_name),
            message: log.message,
            status: log
                .visibility
                .as_ref()
                .map(|v| visibility_str(v).to_string()),
        })
        .collect())
}

async fn content_refs(
    state: &AppState,
    app_id: &str,
) -> Result<(Vec<BoardRef>, Vec<PageRef>), ApiError> {
    let (boards, pages) = flow_like_types::tokio::join!(
        app_board_score::Entity::find()
            .select_only()
            .column(app_board_score::Column::BoardId)
            .column(app_board_score::Column::Summary)
            .filter(app_board_score::Column::AppId.eq(app_id))
            .into_tuple::<(String, Option<serde_json::Value>)>()
            .all(&state.db),
        page::Entity::find()
            .filter(page::Column::AppId.eq(app_id))
            .select_only()
            .column_as(page::Column::Id, "page_id")
            .column_as(page::Column::Name, "name")
            .column_as(page::Column::BoardId, "board_id")
            .into_tuple::<(String, String, Option<String>)>()
            .all(&state.db),
    );
    let mut boards: Vec<BoardRef> = boards?
        .into_iter()
        .map(|(board_id, summary)| BoardRef {
            name: board_name(summary.as_ref()),
            board_id,
        })
        .collect();
    boards.sort_by(|a, b| a.name.cmp(&b.name));
    let pages = pages?
        .into_iter()
        .map(|(page_id, name, board_id)| PageRef {
            page_id,
            name: Some(name),
            board_id,
        })
        .collect();
    Ok((boards, pages))
}

fn parse_id(id: &str) -> Result<(ReviewKind, &str), ApiError> {
    let (kind, subject) = id
        .split_once(':')
        .ok_or_else(|| ApiError::bad_request(format!("Unknown review id {id}")))?;
    let kind = ReviewKind::parse(kind)
        .ok_or_else(|| ApiError::bad_request(format!("Unknown review kind in {id}")))?;
    if subject.is_empty() {
        return Err(ApiError::bad_request(format!(
            "Review id {id} has no subject"
        )));
    }
    Ok((kind, subject))
}

fn find_project<'a>(register: &'a Register, app_id: &str) -> Option<&'a ProjectEntry> {
    register.projects.iter().find(|p| p.app_id == app_id)
}

#[utoipa::path(
    get,
    path = "/admin/governance/reviews/{review_id}",
    tag = "admin",
    description = "One review with its automatic checks, what changes on approval, the conversation and what to look at. Requires ReadPublishing permission.",
    params(("review_id" = String, Path, description = "Review id: publication:<id>, suite:<id>, assessment:<id> or model:<provider>/<model>")),
    responses(
        (status = 200, description = "Review detail", body = ReviewDetail),
        (status = 400, description = "Malformed review id"),
        (status = 403, description = "Forbidden"),
        (status = 404, description = "Review not found"),
    ),
    security(("bearer_auth" = []), ("api_key" = []))
)]
#[tracing::instrument(name = "GET /admin/governance/reviews/{review_id}", skip_all)]
pub async fn get_review(
    State(state): State<AppState>,
    Extension(user): Extension<AppUser>,
    Path(review_id): Path<String>,
) -> Result<Json<ReviewDetail>, ApiError> {
    user.check_global_permission(&state, GlobalPermission::ReadPublishing)
        .await?;
    let (kind, subject) = parse_id(&review_id)?;
    let register = register::load(&state).await?;
    let detail = match kind {
        ReviewKind::Publication | ReviewKind::Suite => {
            request_detail(&state, &register, subject).await?
        }
        ReviewKind::Assessment => assessment_detail(&state, &register, subject).await?,
        ReviewKind::Model => model_detail(&state, &register, subject).await?,
    };
    Ok(Json(detail))
}

async fn request_detail(
    state: &AppState,
    register: &Register,
    request_id: &str,
) -> Result<ReviewDetail, ApiError> {
    let request = publication_request::Entity::find_by_id(request_id)
        .one(&state.db)
        .await?
        .ok_or(ApiError::NOT_FOUND)?;
    let logs = first_logs(state, vec![request.id.clone()]).await?;
    let users = load_users(&state.db, logs.values().filter_map(|l| l.author_id.clone())).await?;
    let names: HashMap<String, String> = users
        .iter()
        .filter_map(|(id, u)| Some((id.clone(), display_name(u)?)))
        .collect();
    let group_ids: Vec<String> = request.group_id.clone().into_iter().collect();
    let titles = group_names(state, &group_ids).await?;
    let members = group_members(state, &group_ids).await?;
    let item = request_item(
        &request,
        register,
        logs.get(&request.id),
        &names,
        &titles,
        &members,
    );
    let target = visibility_str(&request.target_visibility);
    let thread = thread(state, &request.id).await?;

    if let Some(group_id) = &request.group_id {
        let group = crate::entity::app_group::Entity::find_by_id(group_id)
            .one(&state.db)
            .await?;
        let projects: Vec<&ProjectEntry> = members
            .get(group_id)
            .into_iter()
            .flatten()
            .filter_map(|app_id| find_project(register, app_id))
            .collect();
        let mut changes = vec![visibility_change(
            group.as_ref().map(|g| visibility_str(&g.visibility)),
            target,
        )];
        changes.push(change(
            ChangeKind::SuiteApps,
            "info",
            params([("count", json!(projects.len()))]),
        ));
        return Ok(ReviewDetail {
            item,
            checks: checks(&projects, register.ai_act_enabled),
            changes,
            issues: projects.iter().flat_map(|p| p.issues.clone()).collect(),
            boards: Vec::new(),
            pages: Vec::new(),
            thread,
            assessment: None,
            model: None,
            apps: projects
                .iter()
                .map(|p| SuiteApp {
                    app_id: p.app_id.clone(),
                    name: p.name.clone(),
                    risk: p.risk,
                    assessment_status: p.assessment_state,
                })
                .collect(),
        });
    }

    let app_id = request.app_id.clone().ok_or(ApiError::NOT_FOUND)?;
    let project = find_project(register, &app_id);
    let current = app::Entity::find_by_id(&app_id)
        .one(&state.db)
        .await?
        .map(|a| visibility_str(&a.visibility));
    let mut changes = vec![visibility_change(current, target)];
    if let Some(project) = project {
        changes.extend(project_changes(project));
    }
    let (boards, pages) = content_refs(state, &app_id).await?;
    let assessment = assessment_for(state, &request, &app_id).await?;
    Ok(ReviewDetail {
        item,
        checks: checks(
            &project.into_iter().collect::<Vec<_>>(),
            register.ai_act_enabled,
        ),
        changes,
        issues: project.map(|p| p.issues.clone()).unwrap_or_default(),
        boards,
        pages,
        thread,
        assessment: assessment.as_ref().map(AssessmentSummary::from_model),
        model: None,
        apps: Vec::new(),
    })
}

async fn assessment_for(
    state: &AppState,
    request: &publication_request::Model,
    app_id: &str,
) -> Result<Option<ai_act_assessment::Model>, ApiError> {
    if let Some(id) = &request.ai_act_assessment_id {
        return Ok(ai_act_assessment::Entity::find_by_id(id)
            .one(&state.db)
            .await?);
    }
    Ok(register::load_assessments(&state.db, Some(app_id))
        .await?
        .remove(app_id))
}

async fn assessment_detail(
    state: &AppState,
    register: &Register,
    assessment_id: &str,
) -> Result<ReviewDetail, ApiError> {
    let assessment = ai_act_assessment::Entity::find_by_id(assessment_id)
        .one(&state.db)
        .await?
        .ok_or(ApiError::NOT_FOUND)?;
    let project = find_project(register, &assessment.app_id);
    let item = project
        .and_then(assessment_review)
        .unwrap_or_else(|| ReviewItem {
            id: format!("assessment:{}", assessment.id),
            kind: ReviewKind::Assessment,
            subject_id: assessment.id.clone(),
            app_id: Some(assessment.app_id.clone()),
            group_id: None,
            title: project.map_or_else(|| assessment.app_id.clone(), |p| p.name.clone()),
            target_visibility: None,
            status: format!("{:?}", assessment.status).to_lowercase(),
            requested_by: None,
            requested_at: utc(assessment.updated_at).to_rfc3339(),
            risk: Some(Risk::from_assessment(&assessment.risk_category)),
            assessment_status: Some(AssessmentState::from(&assessment.status)),
            app_count: None,
            used_by: None,
        });
    let (boards, pages) = content_refs(state, &assessment.app_id).await?;
    let thread = assessment
        .review_note
        .as_ref()
        .map(|note| ThreadEntry {
            at: assessment
                .reviewed_at
                .unwrap_or(assessment.updated_at)
                .with_timezone(&Utc)
                .to_rfc3339(),
            author_name: None,
            message: Some(note.clone()),
            status: None,
        })
        .into_iter()
        .collect();
    Ok(ReviewDetail {
        item,
        checks: checks(&project.into_iter().collect::<Vec<_>>(), true),
        changes: project.map(project_changes).unwrap_or_default(),
        issues: project.map(|p| p.issues.clone()).unwrap_or_default(),
        boards,
        pages,
        thread,
        assessment: Some(AssessmentSummary::from_model(&assessment)),
        model: None,
        apps: Vec::new(),
    })
}

async fn model_detail(
    state: &AppState,
    register: &Register,
    subject: &str,
) -> Result<ReviewDetail, ApiError> {
    let (provider, model_id) = subject.split_once('/').ok_or_else(|| {
        ApiError::bad_request(format!("Model review {subject} needs provider/model"))
    })?;
    let catalog = load_catalog(state, register).await?;
    let model = catalog
        .into_iter()
        .find(|m| m.provider == provider && m.model_id == model_id)
        .ok_or(ApiError::NOT_FOUND)?;
    let item = model_reviews(register)
        .into_iter()
        .find(|item| item.subject_id == subject)
        .unwrap_or_else(|| ReviewItem {
            id: format!("model:{subject}"),
            kind: ReviewKind::Model,
            subject_id: subject.to_string(),
            app_id: None,
            group_id: None,
            title: model.model_id.clone(),
            target_visibility: None,
            status: model.approval.as_str().to_string(),
            requested_by: None,
            requested_at: register.checked_at.to_rfc3339(),
            risk: None,
            assessment_status: None,
            app_count: None,
            used_by: Some(model.projects.len() as u64),
        });
    let issues = register
        .projects
        .iter()
        .flat_map(|p| p.issues.iter())
        .filter(|i| {
            i.params.get("model").and_then(serde_json::Value::as_str) == Some(model_id)
                && i.params.get("provider").and_then(serde_json::Value::as_str) == Some(provider)
        })
        .cloned()
        .collect();
    Ok(ReviewDetail {
        item,
        checks: Vec::new(),
        changes: Vec::new(),
        issues,
        boards: Vec::new(),
        pages: Vec::new(),
        thread: Vec::new(),
        assessment: None,
        model: Some(model),
        apps: Vec::new(),
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, ToSchema)]
#[schema(as = GovOutcome)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Approve,
    SendBack,
    Reject,
    Hold,
}

impl Outcome {
    fn as_str(self) -> &'static str {
        match self {
            Outcome::Approve => "approve",
            Outcome::SendBack => "send_back",
            Outcome::Reject => "reject",
            Outcome::Hold => "hold",
        }
    }
}

#[derive(Clone, Debug, Deserialize, ToSchema)]
#[schema(as = GovDecisionBody)]
pub struct DecisionBody {
    pub outcome: Outcome,
    /// model_choice, personal_data, human_oversight, ai_notice, documents, store_listing.
    #[serde(default)]
    pub reasons: Vec<String>,
    pub message: Option<String>,
}

#[derive(Clone, Debug, Serialize, ToSchema)]
#[schema(as = GovDecisionResponse)]
pub struct DecisionResponse {
    pub id: String,
    pub status: String,
}

const REASONS: [(&str, &str); 6] = [
    ("model_choice", "model choice"),
    ("personal_data", "personal data"),
    ("human_oversight", "human oversight"),
    ("ai_notice", "AI notice"),
    ("documents", "documents"),
    ("store_listing", "store listing"),
];

/// The note the owner sees: the reasons as a lead line, then the reviewer's words.
fn compose_message(reasons: &[String], message: Option<&str>) -> Result<Option<String>, ApiError> {
    let mut labels = Vec::new();
    for reason in reasons {
        let label = REASONS
            .iter()
            .find(|(id, _)| id == reason)
            .map(|(_, label)| *label)
            .ok_or_else(|| ApiError::bad_request(format!("Unknown reason {reason}")))?;
        labels.push(label);
    }
    let message = message.map(str::trim).filter(|m| !m.is_empty());
    Ok(match (labels.is_empty(), message) {
        (true, None) => None,
        (true, Some(message)) => Some(message.to_string()),
        (false, None) => Some(format!("Needs changes: {}.", labels.join(", "))),
        (false, Some(message)) => Some(format!(
            "Needs changes: {}.\n\n{message}",
            labels.join(", ")
        )),
    })
}

#[utoipa::path(
    post,
    path = "/admin/governance/reviews/{review_id}/decision",
    tag = "admin",
    description = "Decide a publication, suite or EU AI Act assessment review: approve, send back to the owner, reject, or put on hold. One decision applies to the publication and its assessment. Requires WritePublishing permission.",
    params(("review_id" = String, Path, description = "Review id: publication:<id>, suite:<id> or assessment:<id>")),
    request_body = DecisionBody,
    responses(
        (status = 200, description = "Decision applied", body = DecisionResponse),
        (status = 400, description = "Not allowed, e.g. a blocking issue or a missing reason"),
        (status = 403, description = "Forbidden"),
        (status = 404, description = "Review not found"),
    ),
    security(("bearer_auth" = []), ("api_key" = []))
)]
#[tracing::instrument(name = "POST /admin/governance/reviews/{review_id}/decision", skip_all)]
pub async fn decide(
    State(state): State<AppState>,
    Extension(user): Extension<AppUser>,
    Path(review_id): Path<String>,
    Json(body): Json<DecisionBody>,
) -> Result<Json<DecisionResponse>, ApiError> {
    user.check_global_permission(&state, GlobalPermission::WritePublishing)
        .await?;
    let (kind, subject) = parse_id(&review_id)?;
    let message = compose_message(&body.reasons, body.message.as_deref())?;
    if matches!(body.outcome, Outcome::SendBack | Outcome::Reject) && message.is_none() {
        return Err(ApiError::bad_request(
            "Tell the owner what needs to change: pick a reason or write a note.",
        ));
    }
    let (status, app_id, group_id) = match kind {
        ReviewKind::Publication | ReviewKind::Suite => {
            let decision = match body.outcome {
                Outcome::Approve => PublicationDecision::Approve,
                Outcome::SendBack => PublicationDecision::SendBack,
                Outcome::Reject => PublicationDecision::Reject,
                Outcome::Hold => PublicationDecision::Hold,
            };
            let reviewed = review_request(&state, &user, subject, decision, message).await?;
            (
                reviewed.status.to_lowercase(),
                reviewed.app_id,
                reviewed.group_id,
            )
        }
        ReviewKind::Assessment => {
            let assessment =
                decide_assessment(&state, &user, subject, body.outcome, message).await?;
            (
                format!("{:?}", assessment.status).to_lowercase(),
                Some(assessment.app_id),
                None,
            )
        }
        ReviewKind::Model => {
            return Err(ApiError::bad_request(
                "Models are decided by saving their approval on the Models page.",
            ));
        }
    };
    register::invalidate(&state).await;
    let title = match &app_id {
        Some(id) => register::load_names(&state.db, Some(std::slice::from_ref(id)))
            .await?
            .remove(id)
            .map(|(name, _)| name),
        None => None,
    };
    audit!(
        state,
        user,
        "admin.governance.decision",
        kind.as_str(),
        subject,
        json!({
            "outcome": body.outcome.as_str(),
            "reasons": body.reasons,
            "title": title,
            "status": status,
            "app_id": app_id,
            "group_id": group_id,
        })
    );
    Ok(Json(DecisionResponse {
        id: review_id,
        status,
    }))
}

async fn decide_assessment(
    state: &AppState,
    user: &AppUser,
    assessment_id: &str,
    outcome: Outcome,
    message: Option<String>,
) -> Result<ai_act_assessment::Model, ApiError> {
    if !state.platform_config.features.ai_act {
        return Err(ApiError::bad_request("The EU AI Act module is turned off"));
    }
    let assessment = ai_act_assessment::Entity::find_by_id(assessment_id)
        .one(&state.db)
        .await?
        .ok_or(ApiError::NOT_FOUND)?;
    if assessment.status == AiActAssessmentStatus::Blocked && outcome == Outcome::Approve {
        return Err(ApiError::bad_request(
            "This assessment declares a banned AI practice and can't be approved.",
        ));
    }
    let next = match outcome {
        Outcome::Approve => Some(AiActAssessmentStatus::Approved),
        Outcome::SendBack => Some(AiActAssessmentStatus::Draft),
        Outcome::Reject => Some(AiActAssessmentStatus::Rejected),
        Outcome::Hold => None,
    };
    let now = Utc::now().fixed_offset();
    let mut active: ai_act_assessment::ActiveModel = assessment.into();
    if let Some(status) = next {
        active.status = Set(status);
        active.reviewed_by_id = Set(user.sub().ok());
        active.reviewed_at = Set(Some(now));
    }
    if message.is_some() {
        active.review_note = Set(message);
    }
    active.updated_at = Set(now);
    Ok(active.update(&state.db).await?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reasons_lead_the_owner_note() {
        let reasons = vec!["model_choice".to_string(), "ai_notice".to_string()];
        assert_eq!(
            compose_message(&reasons, Some("  Pin the model.  ")).unwrap(),
            Some("Needs changes: model choice, AI notice.\n\nPin the model.".to_string())
        );
        assert_eq!(
            compose_message(&reasons, None).unwrap(),
            Some("Needs changes: model choice, AI notice.".to_string())
        );
        assert_eq!(compose_message(&[], Some(" ")).unwrap(), None);
        assert!(compose_message(&["nope".to_string()], None).is_err());
    }

    #[test]
    fn review_ids_name_their_kind() {
        assert!(matches!(
            parse_id("model:openai/gpt-4o"),
            Ok((ReviewKind::Model, "openai/gpt-4o"))
        ));
        assert!(matches!(
            parse_id("publication:abc"),
            Ok((ReviewKind::Publication, "abc"))
        ));
        assert!(parse_id("abc").is_err());
        assert!(parse_id("other:abc").is_err());
        assert!(parse_id("suite:").is_err());
    }
}
