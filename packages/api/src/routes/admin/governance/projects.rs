use super::{
    model::{AssessmentState, Risk, Severity},
    register::{self, ProjectEntry, sign_icons, standalone_submitted},
};
use crate::{
    error::ApiError, middleware::jwt::AppUser, permission::global_permission::GlobalPermission,
    state::AppState,
};
use axum::{
    Extension, Json,
    extract::{Query, State},
};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use utoipa::{IntoParams, ToSchema};

const MAX_PAGE_SIZE: usize = 100;
const MODEL_NAMES: usize = 3;

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProjectRow {
    pub app_id: String,
    pub name: String,
    pub icon: Option<String>,
    pub owner_name: Option<String>,
    pub visibility: String,
    pub risk: Risk,
    pub assessment_status: Option<AssessmentState>,
    pub blocking: usize,
    pub actions: usize,
    pub in_review: bool,
    pub models: Vec<String>,
    pub model_count: usize,
    pub dynamic_model: bool,
    pub people: u64,
    pub spend_30d_micros: i64,
    pub month_spend_micros: i64,
    pub budget_micros: Option<i64>,
    pub last_review_at: Option<String>,
}

impl ProjectRow {
    pub fn from_entry(entry: &ProjectEntry, icon: Option<String>) -> Self {
        Self {
            app_id: entry.app_id.clone(),
            name: entry.name.clone(),
            icon,
            owner_name: entry.owner_name.clone(),
            visibility: entry.visibility.clone(),
            risk: entry.risk,
            assessment_status: entry.assessment_state,
            blocking: entry.count(Severity::Blocking),
            actions: entry.count(Severity::Action),
            in_review: in_review(entry),
            models: entry
                .models
                .iter()
                .take(MODEL_NAMES)
                .map(|m| m.model_id.clone())
                .collect(),
            model_count: entry.models.len(),
            dynamic_model: entry.dynamic_model,
            people: entry.people,
            spend_30d_micros: entry.spend_30d_micros,
            month_spend_micros: entry.month_spend_micros,
            budget_micros: entry.budget_micros,
            last_review_at: entry.last_review_at.map(|at| at.to_rfc3339()),
        }
    }
}

pub(super) fn in_review(entry: &ProjectEntry) -> bool {
    entry.pending_request.is_some() || standalone_submitted(entry)
}

/// Rows with signed icon URLs, in the order given.
pub(super) async fn rows(state: &AppState, entries: &[&ProjectEntry]) -> Vec<ProjectRow> {
    let mut icons = sign_icons(
        state,
        entries
            .iter()
            .filter_map(|e| e.icon.as_deref().map(|icon| (e.app_id.as_str(), icon))),
    )
    .await;
    entries
        .iter()
        .map(|entry| ProjectRow::from_entry(entry, icons.remove(&entry.app_id)))
        .collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ProjectView {
    All,
    NeedsAction,
    HighRisk,
    NotAssessed,
}

impl ProjectView {
    const ALL: [ProjectView; 4] = [
        ProjectView::All,
        ProjectView::NeedsAction,
        ProjectView::HighRisk,
        ProjectView::NotAssessed,
    ];

    fn matches(self, entry: &ProjectEntry) -> bool {
        match self {
            ProjectView::All => true,
            ProjectView::NeedsAction => {
                entry.count(Severity::Blocking) + entry.count(Severity::Action) > 0
                    || in_review(entry)
            }
            ProjectView::HighRisk => matches!(entry.risk, Risk::High | Risk::Prohibited),
            ProjectView::NotAssessed => entry.risk == Risk::NotAssessed,
        }
    }
}

#[derive(Clone, Debug, Deserialize, IntoParams)]
#[serde(rename_all = "camelCase")]
pub struct ProjectListQuery {
    /// all, needs_action, high_risk or not_assessed. Defaults to all.
    pub view: Option<ProjectView>,
    /// Matches the project name, owner or id.
    pub q: Option<String>,
    /// 1-based page. Defaults to 1.
    pub page: Option<usize>,
    /// Rows per page, at most 100. Defaults to 25.
    pub page_size: Option<usize>,
}

#[derive(Clone, Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProjectList {
    pub items: Vec<ProjectRow>,
    pub total: usize,
    pub page: usize,
    pub page_size: usize,
    pub counts: HashMap<ProjectView, usize>,
}

fn matches_query(entry: &ProjectEntry, needle: &str) -> bool {
    entry.name.to_lowercase().contains(needle)
        || entry.app_id.to_lowercase().contains(needle)
        || entry
            .owner_name
            .as_deref()
            .is_some_and(|owner| owner.to_lowercase().contains(needle))
}

#[utoipa::path(
    get,
    path = "/admin/governance/projects",
    tag = "admin",
    description = "Every project with its risk class, open issues, models, people and AI spend, riskiest first. Requires ReadPublishing permission.",
    params(ProjectListQuery),
    responses(
        (status = 200, description = "One page of projects with the count of each view", body = ProjectList),
        (status = 403, description = "Forbidden"),
    ),
    security(("bearer_auth" = []), ("api_key" = []))
)]
#[tracing::instrument(name = "GET /admin/governance/projects", skip_all)]
pub async fn list_projects(
    State(state): State<AppState>,
    Extension(user): Extension<AppUser>,
    Query(query): Query<ProjectListQuery>,
) -> Result<Json<ProjectList>, ApiError> {
    user.check_global_permission(&state, GlobalPermission::ReadPublishing)
        .await?;
    let register = register::load(&state).await?;
    let needle = query
        .q
        .as_deref()
        .map(str::trim)
        .filter(|q| !q.is_empty())
        .map(str::to_lowercase);
    let searched: Vec<&ProjectEntry> = register
        .projects
        .iter()
        .filter(|entry| needle.as_deref().is_none_or(|n| matches_query(entry, n)))
        .collect();
    let counts = ProjectView::ALL
        .into_iter()
        .map(|view| (view, searched.iter().filter(|e| view.matches(e)).count()))
        .collect();
    let view = query.view.unwrap_or(ProjectView::All);
    let shown: Vec<&ProjectEntry> = searched.into_iter().filter(|e| view.matches(e)).collect();
    let page_size = query.page_size.unwrap_or(25).clamp(1, MAX_PAGE_SIZE);
    let page = query.page.unwrap_or(1).max(1);
    let total = shown.len();
    let slice: Vec<&ProjectEntry> = shown
        .into_iter()
        .skip((page - 1) * page_size)
        .take(page_size)
        .collect();
    Ok(Json(ProjectList {
        items: rows(&state, &slice).await,
        total,
        page,
        page_size,
        counts,
    }))
}
