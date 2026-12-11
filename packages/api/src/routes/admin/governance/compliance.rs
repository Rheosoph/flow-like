use super::{
    duties::Duty,
    model::{AssessmentState, Risk},
    overview::{has_open_duties, is_high_risk},
    register::{self, ProjectEntry, sign_icons},
};
use crate::{
    error::ApiError, middleware::jwt::AppUser, permission::global_permission::GlobalPermission,
    state::AppState,
};
use axum::{Extension, Json, extract::State};
use serde::Serialize;
use utoipa::ToSchema;

#[derive(Clone, Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AiActKpis {
    pub ai_projects: usize,
    pub high_risk: usize,
    pub high_risk_open: usize,
    pub not_assessed: usize,
}

#[derive(Clone, Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AiActSystem {
    pub app_id: String,
    pub name: String,
    pub icon: Option<String>,
    pub risk: Risk,
    pub assessment_status: Option<AssessmentState>,
    pub conformity_score: Option<i32>,
    pub duties: Vec<Duty>,
    pub updated_at: Option<String>,
}

#[derive(Clone, Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AiActOverview {
    pub enabled: bool,
    pub kpis: AiActKpis,
    pub systems: Vec<AiActSystem>,
}

fn is_ai_system(entry: &ProjectEntry) -> bool {
    entry.uses_ai || entry.assessment.is_some()
}

#[utoipa::path(
    get,
    path = "/admin/governance/ai-act",
    tag = "admin",
    description = "The EU AI Act register: every project that uses AI, its risk class, assessment status and the duties that follow from it. Requires ReadPublishing permission.",
    responses(
        (status = 200, description = "AI systems with their duties, riskiest first", body = AiActOverview),
        (status = 403, description = "Forbidden"),
    ),
    security(("bearer_auth" = []), ("api_key" = []))
)]
#[tracing::instrument(name = "GET /admin/governance/ai-act", skip_all)]
pub async fn get_ai_act(
    State(state): State<AppState>,
    Extension(user): Extension<AppUser>,
) -> Result<Json<AiActOverview>, ApiError> {
    user.check_global_permission(&state, GlobalPermission::ReadPublishing)
        .await?;
    let register = register::load(&state).await?;
    let entries: Vec<&ProjectEntry> = register
        .projects
        .iter()
        .filter(|p| is_ai_system(p))
        .collect();
    let high_risk: Vec<&&ProjectEntry> = entries.iter().filter(|p| is_high_risk(p)).collect();
    let kpis = AiActKpis {
        ai_projects: entries.len(),
        high_risk: high_risk.len(),
        high_risk_open: high_risk.iter().filter(|p| has_open_duties(p)).count(),
        not_assessed: entries
            .iter()
            .filter(|p| p.risk == Risk::NotAssessed)
            .count(),
    };
    let mut icons = sign_icons(
        &state,
        entries
            .iter()
            .filter_map(|e| e.icon.as_deref().map(|icon| (e.app_id.as_str(), icon))),
    )
    .await;
    let systems = entries
        .iter()
        .map(|entry| AiActSystem {
            app_id: entry.app_id.clone(),
            name: entry.name.clone(),
            icon: icons.remove(&entry.app_id),
            risk: entry.risk,
            assessment_status: entry.assessment_state,
            conformity_score: entry.conformity_score,
            duties: entry.duties.clone(),
            updated_at: entry.assessment.as_ref().map(|a| a.updated_at.to_rfc3339()),
        })
        .collect();
    Ok(Json(AiActOverview {
        enabled: register.ai_act_enabled,
        kpis,
        systems,
    }))
}
