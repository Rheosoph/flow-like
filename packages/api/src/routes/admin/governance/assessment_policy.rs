use super::{issues::RuleTally, register};
use crate::{
    audit::TxnAudit,
    audit_in,
    error::ApiError,
    middleware::jwt::AppUser,
    permission::global_permission::GlobalPermission,
    routes::app::board::assessment::{
        POLICY_ID, StoredPolicy, invalidate_policy, load_policy, write_policy,
    },
    state::AppState,
};
use axum::{Extension, Json, extract::State};
use chrono::{DateTime, Utc};
use flow_like::flow::assessment::{AssessmentPolicy, Dimension, RULES, Severity};
use serde::Serialize;
use serde_json::json;
use std::collections::BTreeMap;
use utoipa::ToSchema;

#[derive(Clone, Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct GovAssessmentRule {
    pub id: String,
    pub dimension: Dimension,
    pub default_severity: Severity,
    /// Open findings of this rule across all projects.
    pub open: u32,
    pub accepted: u32,
    pub false_positives: u32,
}

#[derive(Clone, Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct GovAssessmentPolicy {
    pub policy: AssessmentPolicy,
    pub rules: Vec<GovAssessmentRule>,
    /// `None` while the built-in defaults apply.
    pub updated_at: Option<DateTime<Utc>>,
    pub updated_by: Option<String>,
}

fn rules<'a>(
    tallies: impl IntoIterator<Item = &'a BTreeMap<String, RuleTally>>,
) -> Vec<GovAssessmentRule> {
    let mut totals: BTreeMap<&str, RuleTally> = BTreeMap::new();
    for board in tallies {
        for (rule, tally) in board {
            let total = totals.entry(rule.as_str()).or_default();
            total.open += tally.open;
            total.accepted += tally.accepted;
            total.false_positives += tally.false_positives;
        }
    }
    RULES
        .iter()
        .map(|rule| {
            let tally = totals.get(rule.id).copied().unwrap_or_default();
            GovAssessmentRule {
                id: rule.id.to_string(),
                dimension: rule.dimension,
                default_severity: rule.severity,
                open: tally.open,
                accepted: tally.accepted,
                false_positives: tally.false_positives,
            }
        })
        .collect()
}

async fn respond(state: &AppState, stored: StoredPolicy) -> Result<GovAssessmentPolicy, ApiError> {
    let register = register::load(state).await?;
    Ok(GovAssessmentPolicy {
        policy: stored.policy,
        rules: rules(
            register
                .projects
                .iter()
                .flat_map(|project| project.boards.iter())
                .map(|board| &board.rules),
        ),
        updated_at: stored.updated_at,
        updated_by: stored.updated_by,
    })
}

#[utoipa::path(
    get,
    path = "/admin/governance/assessment-policy",
    tag = "admin",
    description = "The platform's flow checks: which rules run, their severity and the run thresholds, with how many findings each rule has across all projects. Requires ReadPublishing permission.",
    responses(
        (status = 200, description = "The assessment policy and its rules", body = GovAssessmentPolicy),
        (status = 403, description = "Forbidden"),
    ),
    security(("bearer_auth" = []), ("api_key" = []))
)]
#[tracing::instrument(name = "GET /admin/governance/assessment-policy", skip_all)]
pub async fn get_assessment_policy(
    State(state): State<AppState>,
    Extension(user): Extension<AppUser>,
) -> Result<Json<GovAssessmentPolicy>, ApiError> {
    user.check_global_permission(&state, GlobalPermission::ReadPublishing)
        .await?;
    let stored = load_policy(&state).await?;
    Ok(Json(respond(&state, stored).await?))
}

#[utoipa::path(
    put,
    path = "/admin/governance/assessment-policy",
    tag = "admin",
    description = "Turn flow checks on or off, change their severity or the run thresholds for every project. Requires WritePublishing permission.",
    request_body = AssessmentPolicy,
    responses(
        (status = 200, description = "The saved policy and its rules", body = GovAssessmentPolicy),
        (status = 400, description = "Unknown rule or invalid threshold"),
        (status = 403, description = "Forbidden"),
    ),
    security(("bearer_auth" = []), ("api_key" = []))
)]
#[tracing::instrument(name = "PUT /admin/governance/assessment-policy", skip_all)]
pub async fn save_assessment_policy(
    State(state): State<AppState>,
    Extension(user): Extension<AppUser>,
    Json(policy): Json<AssessmentPolicy>,
) -> Result<Json<GovAssessmentPolicy>, ApiError> {
    user.check_global_permission(&state, GlobalPermission::WritePublishing)
        .await?;
    let updated_by = user.sub()?;
    let details = json!({ "outcome": "save", "policy": policy });
    let audit = TxnAudit::resolve(&state, &user).await;
    let stored = state
        .transaction(|txn| {
            let policy = policy.clone();
            let updated_by = updated_by.clone();
            let details = details.clone();
            let audit = audit.clone();
            Box::pin(async move {
                let stored = write_policy(txn, &policy, &updated_by).await?;
                audit_in!(
                    txn,
                    audit,
                    "admin.governance.decision",
                    "assessment_policy",
                    POLICY_ID,
                    details
                )?;
                Ok::<_, ApiError>(stored)
            })
        })
        .await?;
    invalidate_policy(&state);
    register::invalidate(&state).await;
    Ok(Json(respond(&state, stored).await?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rules_list_every_rule_with_tallies_summed_across_boards() {
        let rule = RULES[0].id.to_string();
        let board = |open, accepted, false_positives| {
            BTreeMap::from([
                (
                    rule.clone(),
                    RuleTally {
                        open,
                        accepted,
                        false_positives,
                    },
                ),
                (
                    "retired_rule".to_string(),
                    RuleTally {
                        open: 9,
                        ..RuleTally::default()
                    },
                ),
            ])
        };
        let boards = [board(2, 1, 0), board(1, 0, 3)];
        let listed = rules(&boards);
        assert_eq!(listed.len(), RULES.len());
        let first = &listed[0];
        assert_eq!(first.id, rule);
        assert_eq!(
            (first.open, first.accepted, first.false_positives),
            (3, 1, 3)
        );
        assert!(listed[1..].iter().all(|rule| rule.open == 0));
        assert!(listed.iter().all(|rule| rule.id != "retired_rule"));
    }
}
