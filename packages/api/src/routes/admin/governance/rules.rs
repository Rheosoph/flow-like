use super::{model::IssueKind, register};
use crate::{
    error::ApiError, middleware::jwt::AppUser, permission::global_permission::GlobalPermission,
    state::AppState,
};
use axum::{Extension, Json, extract::State};
use serde::Serialize;
use utoipa::ToSchema;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, ToSchema)]
#[schema(as = GovEnforcement)]
#[serde(rename_all = "snake_case")]
pub enum Enforcement {
    Warns,
    StopsPublishing,
}

struct BuiltIn {
    id: &'static str,
    enforcement: Enforcement,
    kinds: &'static [IssueKind],
}

const RULES: [BuiltIn; 10] = [
    BuiltIn {
        id: "no_prohibited",
        enforcement: Enforcement::StopsPublishing,
        kinds: &[IssueKind::ProhibitedPractice],
    },
    BuiltIn {
        id: "blocked_models",
        enforcement: Enforcement::StopsPublishing,
        kinds: &[IssueKind::ModelBlocked],
    },
    BuiltIn {
        id: "personal_data_models",
        enforcement: Enforcement::StopsPublishing,
        kinds: &[IssueKind::ModelDataNotAllowed],
    },
    BuiltIn {
        id: "reviewed_models",
        enforcement: Enforcement::Warns,
        kinds: &[IssueKind::ModelNeedsReview, IssueKind::ModelChanged],
    },
    BuiltIn {
        id: "ai_assessment",
        enforcement: Enforcement::Warns,
        kinds: &[IssueKind::AssessmentMissing, IssueKind::AssessmentSentBack],
    },
    BuiltIn {
        id: "high_risk_review",
        enforcement: Enforcement::Warns,
        kinds: &[IssueKind::HighRiskNotApproved, IssueKind::OversightMissing],
    },
    BuiltIn {
        id: "ai_notice",
        enforcement: Enforcement::Warns,
        kinds: &[IssueKind::TransparencyOpen],
    },
    BuiltIn {
        id: "rereview",
        enforcement: Enforcement::Warns,
        kinds: &[IssueKind::RereviewDue],
    },
    BuiltIn {
        id: "board_checks",
        enforcement: Enforcement::StopsPublishing,
        kinds: &[IssueKind::BoardFindings],
    },
    BuiltIn {
        id: "budget",
        enforcement: Enforcement::Warns,
        kinds: &[IssueKind::OverBudget, IssueKind::NearBudget],
    },
];

#[derive(Clone, Debug, Serialize, ToSchema)]
#[schema(as = GovRuleProject)]
#[serde(rename_all = "camelCase")]
pub struct RuleProject {
    pub app_id: String,
    pub name: String,
}

#[derive(Clone, Debug, Serialize, ToSchema)]
#[schema(as = GovRule)]
#[serde(rename_all = "camelCase")]
pub struct Rule {
    pub id: String,
    pub enforcement: Enforcement,
    pub issue_kinds: Vec<IssueKind>,
    pub open_issues: usize,
    pub projects: Vec<RuleProject>,
}

#[derive(Clone, Debug, Serialize, ToSchema)]
#[schema(as = GovRuleList)]
pub struct RuleList {
    pub items: Vec<Rule>,
}

#[utoipa::path(
    get,
    path = "/admin/governance/rules",
    tag = "admin",
    description = "The built-in governance rules, whether each one only warns or stops publishing, and the projects that break it now. Requires ReadPublishing permission.",
    responses(
        (status = 200, description = "Rules with the projects that break them", body = RuleList),
        (status = 403, description = "Forbidden"),
    ),
    security(("bearer_auth" = []), ("api_key" = []))
)]
#[tracing::instrument(name = "GET /admin/governance/rules", skip_all)]
pub async fn list_rules(
    State(state): State<AppState>,
    Extension(user): Extension<AppUser>,
) -> Result<Json<RuleList>, ApiError> {
    user.check_global_permission(&state, GlobalPermission::ReadPublishing)
        .await?;
    let register = register::load(&state).await?;
    let items = RULES
        .iter()
        .map(|rule| {
            let mut open_issues = 0;
            let mut projects = Vec::new();
            for project in &register.projects {
                let hits = project
                    .issues
                    .iter()
                    .filter(|issue| rule.kinds.contains(&issue.kind))
                    .count();
                if hits > 0 {
                    open_issues += hits;
                    projects.push(RuleProject {
                        app_id: project.app_id.clone(),
                        name: project.name.clone(),
                    });
                }
            }
            Rule {
                id: rule.id.to_string(),
                enforcement: rule.enforcement,
                issue_kinds: rule.kinds.to_vec(),
                open_issues,
                projects,
            }
        })
        .collect();
    Ok(Json(RuleList { items }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_issue_kind_belongs_to_one_rule() {
        let kinds = [
            IssueKind::ProhibitedPractice,
            IssueKind::HighRiskNotApproved,
            IssueKind::ModelBlocked,
            IssueKind::ModelDataNotAllowed,
            IssueKind::AssessmentMissing,
            IssueKind::AssessmentSentBack,
            IssueKind::ModelNeedsReview,
            IssueKind::ModelChanged,
            IssueKind::OversightMissing,
            IssueKind::TransparencyOpen,
            IssueKind::BoardFindings,
            IssueKind::OverBudget,
            IssueKind::NearBudget,
            IssueKind::RereviewDue,
        ];
        for kind in kinds {
            let owners = RULES.iter().filter(|r| r.kinds.contains(&kind)).count();
            assert_eq!(owners, 1, "{} belongs to {owners} rules", kind.as_str());
        }
    }

    #[test]
    fn only_kinds_that_can_block_stop_publishing() {
        let blocking = [
            IssueKind::ProhibitedPractice,
            IssueKind::ModelBlocked,
            IssueKind::ModelDataNotAllowed,
            IssueKind::BoardFindings,
        ];
        for rule in &RULES {
            let stops = rule.enforcement == Enforcement::StopsPublishing;
            assert_eq!(
                stops,
                rule.kinds.iter().all(|k| blocking.contains(k)),
                "{}",
                rule.id
            );
        }
    }
}
