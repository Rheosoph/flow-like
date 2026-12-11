use super::{
    duties::DutyStatus,
    model::{Issue, Risk, Severity},
    register::{self, ProjectEntry},
    reviews::{self, ReviewItem, ReviewKind},
};
use crate::{
    error::ApiError, middleware::jwt::AppUser, permission::global_permission::GlobalPermission,
    state::AppState,
};
use axum::{Extension, Json, extract::State};
use serde::Serialize;
use std::collections::HashMap;
use utoipa::ToSchema;

const MAX_ISSUES: usize = 300;
const TOP_REVIEWS: usize = 5;

#[derive(Clone, Debug, Serialize, ToSchema)]
#[schema(as = GovKpis)]
#[serde(rename_all = "camelCase")]
pub struct Kpis {
    pub blocking: usize,
    pub action: usize,
    pub waiting_for_review: usize,
    pub oldest_review_at: Option<String>,
    pub high_risk: usize,
    pub high_risk_open: usize,
    pub ai_spend_30d_micros: i64,
    pub spending_projects: usize,
}

#[derive(Clone, Debug, Serialize, ToSchema)]
#[schema(as = GovBadges)]
pub struct Badges {
    pub models: usize,
    pub reviews: usize,
    pub compliance: usize,
}

#[derive(Clone, Debug, Serialize, ToSchema)]
#[schema(as = GovOverview)]
#[serde(rename_all = "camelCase")]
pub struct Overview {
    pub checked_at: String,
    pub project_count: usize,
    pub ai_act_enabled: bool,
    pub kpis: Kpis,
    pub issues: Vec<Issue>,
    pub reviews: Vec<ReviewItem>,
    pub risk_counts: HashMap<Risk, usize>,
    pub badges: Badges,
}

pub(super) fn is_high_risk(entry: &ProjectEntry) -> bool {
    matches!(entry.risk, Risk::High | Risk::Prohibited)
}

/// A high-risk project with a duty still to do or an open AI Act issue.
pub(super) fn has_open_duties(entry: &ProjectEntry) -> bool {
    entry.duties.iter().any(|d| d.status == DutyStatus::Todo)
        || entry.issues.iter().any(|i| i.kind.is_ai_act())
}

fn count_issues(projects: &[ProjectEntry], severity: Severity) -> usize {
    projects.iter().map(|p| p.count(severity)).sum()
}

#[utoipa::path(
    get,
    path = "/admin/governance/overview",
    tag = "admin",
    description = "What needs attention across all projects: open issues, the review queue, AI spend and the EU AI Act risk mix. Requires ReadPublishing permission.",
    responses(
        (status = 200, description = "The governance overview", body = Overview),
        (status = 403, description = "Forbidden"),
    ),
    security(("bearer_auth" = []), ("api_key" = []))
)]
#[tracing::instrument(name = "GET /admin/governance/overview", skip_all)]
pub async fn get_overview(
    State(state): State<AppState>,
    Extension(user): Extension<AppUser>,
) -> Result<Json<Overview>, ApiError> {
    user.check_global_permission(&state, GlobalPermission::ReadPublishing)
        .await?;
    let register = register::load(&state).await?;
    let queue = reviews::queue(&state, &register).await?;
    let projects = &register.projects;

    let mut issues: Vec<Issue> = projects
        .iter()
        .flat_map(|p| p.issues.iter().cloned())
        .collect();
    super::issues::sort(&mut issues);
    issues.truncate(MAX_ISSUES);

    let mut risk_counts: HashMap<Risk, usize> = [
        Risk::Prohibited,
        Risk::High,
        Risk::Limited,
        Risk::Minimal,
        Risk::NotAssessed,
        Risk::NoAi,
    ]
    .into_iter()
    .map(|risk| (risk, 0))
    .collect();
    for project in projects {
        *risk_counts.entry(project.risk).or_insert(0) += 1;
    }

    let high_risk: Vec<&ProjectEntry> = projects.iter().filter(|p| is_high_risk(p)).collect();
    let kpis = Kpis {
        blocking: count_issues(projects, Severity::Blocking),
        action: count_issues(projects, Severity::Action),
        waiting_for_review: queue.len(),
        oldest_review_at: queue.iter().map(|r| r.requested_at.clone()).min(),
        high_risk: high_risk.len(),
        high_risk_open: high_risk.iter().filter(|p| has_open_duties(p)).count(),
        ai_spend_30d_micros: projects.iter().map(|p| p.spend_30d_micros).sum(),
        spending_projects: projects.iter().filter(|p| p.spend_30d_micros > 0).count(),
    };
    let badges = Badges {
        models: queue.iter().filter(|r| r.kind == ReviewKind::Model).count(),
        reviews: queue.len(),
        compliance: if register.ai_act_enabled {
            projects
                .iter()
                .filter(|p| p.issues.iter().any(|i| i.kind.is_ai_act()))
                .count()
        } else {
            0
        },
    };

    Ok(Json(Overview {
        checked_at: register.checked_at.to_rfc3339(),
        project_count: projects.len(),
        ai_act_enabled: register.ai_act_enabled,
        kpis,
        issues,
        reviews: queue.into_iter().take(TOP_REVIEWS).collect(),
        risk_counts,
        badges,
    }))
}
