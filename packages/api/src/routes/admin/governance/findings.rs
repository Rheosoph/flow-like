use super::register::{self, board_name, display_name, load_users, utc};
use crate::{
    audit::TxnAudit,
    audit_in,
    entity::{app, app_board_score, governance_finding_acceptance},
    error::ApiError,
    middleware::jwt::AppUser,
    permission::global_permission::GlobalPermission,
    routes::app::board::assessment::{
        StoredFacts, acceptance_kind_str, acceptance_reason, assess_boards, current_facts,
        load_acceptances, parse_acceptance_kind,
    },
    state::AppState,
};
use axum::{
    Extension, Json,
    extract::{Path, State},
    http::StatusCode,
};
use chrono::{DateTime, Utc};
use flow_like::flow::assessment::{AcceptanceKind, BoardAssessment, Finding, rule_def};
use sea_orm::{
    ActiveModelTrait, ActiveValue::Set, ColumnTrait, DatabaseConnection, EntityTrait, QueryFilter,
    QuerySelect,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::HashMap;
use utoipa::ToSchema;

const DECISION: &str = "admin.governance.decision";
const RESOURCE_TYPE: &str = "finding";

#[derive(Clone, Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct GovFindingAcceptance {
    pub id: String,
    pub board_id: String,
    pub fingerprint: String,
    pub rule: String,
    pub kind: AcceptanceKind,
    pub reason: String,
    pub accepted_by: String,
    pub accepted_by_name: Option<String>,
    pub created_at: DateTime<Utc>,
    pub expires_at: Option<DateTime<Utc>>,
}

#[derive(Clone, Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct GovFindingsBoard {
    pub board_id: String,
    pub name: Option<String>,
    pub assessment: BoardAssessment,
}

#[derive(Clone, Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct GovProjectFindings {
    /// Worst grade first.
    pub boards: Vec<GovFindingsBoard>,
    /// Acceptances that were not revoked, expired ones included.
    pub acceptances: Vec<GovFindingAcceptance>,
}

#[derive(Clone, Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct GovFindingAcceptanceBody {
    pub board_id: String,
    pub fingerprint: String,
    pub rule: String,
    pub kind: AcceptanceKind,
    pub reason: String,
    /// Open-ended when omitted.
    #[serde(default)]
    pub expires_at: Option<DateTime<Utc>>,
}

fn acceptance_dto(
    row: governance_finding_acceptance::Model,
    names: &HashMap<String, String>,
) -> Option<GovFindingAcceptance> {
    Some(GovFindingAcceptance {
        kind: parse_acceptance_kind(&row.kind)?,
        accepted_by_name: names.get(&row.accepted_by).cloned(),
        id: row.id,
        board_id: row.board_id,
        fingerprint: row.fingerprint,
        rule: row.rule,
        reason: row.reason,
        accepted_by: row.accepted_by,
        created_at: utc(row.created_at),
        expires_at: row.expires_at.map(utc),
    })
}

async fn acceptance_dtos(
    db: &DatabaseConnection,
    rows: Vec<governance_finding_acceptance::Model>,
) -> Result<Vec<GovFindingAcceptance>, ApiError> {
    let users = load_users(db, rows.iter().map(|row| row.accepted_by.clone())).await?;
    let names: HashMap<String, String> = users
        .iter()
        .filter_map(|(id, user)| Some((id.clone(), display_name(user)?)))
        .collect();
    Ok(rows
        .into_iter()
        .filter_map(|row| acceptance_dto(row, &names))
        .collect())
}

async fn ensure_app(db: &DatabaseConnection, app_id: &str) -> Result<(), ApiError> {
    app::Entity::find_by_id(app_id)
        .select_only()
        .column(app::Column::Id)
        .into_tuple::<String>()
        .one(db)
        .await?
        .map(|_| ())
        .ok_or_else(|| ApiError::not_found(format!("Project {app_id} not found")))
}

struct BoardRow {
    name: Option<String>,
    facts: StoredFacts,
}

async fn board_rows(
    db: &DatabaseConnection,
    app_id: &str,
    board_id: Option<&str>,
) -> Result<Vec<BoardRow>, ApiError> {
    let mut query = app_board_score::Entity::find()
        .select_only()
        .column(app_board_score::Column::BoardId)
        .column(app_board_score::Column::Summary)
        .column(app_board_score::Column::Facts)
        .column(app_board_score::Column::FactsVersion)
        .filter(app_board_score::Column::AppId.eq(app_id));
    if let Some(board_id) = board_id {
        query = query.filter(app_board_score::Column::BoardId.eq(board_id));
    }
    Ok(query
        .into_tuple::<(
            String,
            Option<serde_json::Value>,
            Option<serde_json::Value>,
            Option<i32>,
        )>()
        .all(db)
        .await?
        .into_iter()
        .map(|(board_id, summary, facts, facts_version)| BoardRow {
            name: board_name(summary.as_ref()),
            facts: StoredFacts {
                board_id,
                facts,
                facts_version,
            },
        })
        .collect())
}

/// These boards of one app with their names and assessments, worst grade first.
async fn assess_rows(
    state: &AppState,
    app_id: &str,
    rows: Vec<BoardRow>,
) -> Result<Vec<GovFindingsBoard>, ApiError> {
    let mut names: HashMap<String, Option<String>> = HashMap::with_capacity(rows.len());
    let stored = rows
        .into_iter()
        .map(|row| {
            names.insert(row.facts.board_id.clone(), row.name);
            row.facts
        })
        .collect();
    let facts = current_facts(state, app_id, stored).await;
    let mut boards: Vec<GovFindingsBoard> = assess_boards(state, app_id, &facts)
        .await?
        .into_iter()
        .map(|(board_id, assessment)| GovFindingsBoard {
            name: names.remove(&board_id).flatten(),
            board_id,
            assessment,
        })
        .collect();
    boards.sort_by(|a, b| {
        b.assessment
            .grade
            .cmp(&a.assessment.grade)
            .then_with(|| a.name.cmp(&b.name))
            .then_with(|| a.board_id.cmp(&b.board_id))
    });
    Ok(boards)
}

/// The open finding an acceptance is about: same rule and fingerprint, not accepted yet.
fn finding_to_accept<'a>(
    assessment: &'a BoardAssessment,
    body: &GovFindingAcceptanceBody,
) -> Result<&'a Finding, ApiError> {
    let finding = assessment
        .findings
        .iter()
        .find(|finding| finding.rule == body.rule && finding.fingerprint == body.fingerprint)
        .ok_or_else(|| {
            ApiError::not_found(format!(
                "The flow {} has no current '{}' finding {}",
                body.board_id, body.rule, body.fingerprint
            ))
        })?;
    if finding.accepted.is_some() {
        return Err(ApiError::conflict(format!(
            "The '{}' finding {} on the flow {} is already accepted",
            body.rule, body.fingerprint, body.board_id
        )));
    }
    Ok(finding)
}

fn validate_body(body: &GovFindingAcceptanceBody, now: DateTime<Utc>) -> Result<String, ApiError> {
    if rule_def(&body.rule).is_none() {
        return Err(ApiError::bad_request(format!(
            "Unknown board check rule '{}'",
            body.rule
        )));
    }
    if body.board_id.trim().is_empty() || body.fingerprint.trim().is_empty() {
        return Err(ApiError::bad_request(
            "boardId and fingerprint are required to accept a finding",
        ));
    }
    if let Some(expires_at) = body.expires_at
        && expires_at <= now
    {
        return Err(ApiError::bad_request(format!(
            "The acceptance would expire in the past ({})",
            expires_at.to_rfc3339()
        )));
    }
    acceptance_reason(&body.reason)
}

#[utoipa::path(
    get,
    path = "/admin/governance/projects/{app_id}/findings",
    tag = "admin",
    description = "Every flow of the project with its current grade and findings, and the findings reviewers accepted. Requires ReadPublishing permission.",
    params(("app_id" = String, Path, description = "Project (app) id")),
    responses(
        (status = 200, description = "The project's flows with their findings", body = GovProjectFindings),
        (status = 403, description = "Forbidden"),
        (status = 404, description = "Project not found"),
    ),
    security(("bearer_auth" = []), ("api_key" = []))
)]
#[tracing::instrument(name = "GET /admin/governance/projects/{app_id}/findings", skip_all)]
pub async fn get_project_findings(
    State(state): State<AppState>,
    Extension(user): Extension<AppUser>,
    Path(app_id): Path<String>,
) -> Result<Json<GovProjectFindings>, ApiError> {
    user.check_global_permission(&state, GlobalPermission::ReadPublishing)
        .await?;
    ensure_app(&state.db, &app_id).await?;
    let (rows, acceptances) = flow_like_types::tokio::join!(
        board_rows(&state.db, &app_id, None),
        load_acceptances(&state.db, Some(&app_id)),
    );
    let boards = assess_rows(&state, &app_id, rows?).await?;
    Ok(Json(GovProjectFindings {
        boards,
        acceptances: acceptance_dtos(&state.db, acceptances?).await?,
    }))
}

#[utoipa::path(
    post,
    path = "/admin/governance/projects/{app_id}/findings/acceptances",
    tag = "admin",
    description = "Accept a flow finding as a known risk or mark it as a false positive. It then no longer counts against the flow's grade or blocks publishing, until it expires or is revoked. Requires WritePublishing permission.",
    params(("app_id" = String, Path, description = "Project (app) id")),
    request_body = GovFindingAcceptanceBody,
    responses(
        (status = 200, description = "The stored acceptance", body = GovFindingAcceptance),
        (status = 400, description = "Unknown rule, missing reason or an expiry in the past"),
        (status = 403, description = "Forbidden"),
        (status = 404, description = "The flow has no such finding"),
        (status = 409, description = "The finding is already accepted"),
    ),
    security(("bearer_auth" = []), ("api_key" = []))
)]
#[tracing::instrument(
    name = "POST /admin/governance/projects/{app_id}/findings/acceptances",
    skip_all
)]
pub async fn accept_finding(
    State(state): State<AppState>,
    Extension(user): Extension<AppUser>,
    Path(app_id): Path<String>,
    Json(body): Json<GovFindingAcceptanceBody>,
) -> Result<Json<GovFindingAcceptance>, ApiError> {
    user.check_global_permission(&state, GlobalPermission::WritePublishing)
        .await?;
    let accepted_by = user.sub()?;
    let now = Utc::now();
    let reason = validate_body(&body, now)?;
    let rows = board_rows(&state.db, &app_id, Some(&body.board_id)).await?;
    if rows.is_empty() {
        return Err(ApiError::not_found(format!(
            "Flow {} not found in project {app_id}",
            body.board_id
        )));
    }
    let board = assess_rows(&state, &app_id, rows)
        .await?
        .into_iter()
        .next()
        .ok_or_else(|| {
            ApiError::not_found(format!(
                "Flow {} of project {app_id} could not be loaded",
                body.board_id
            ))
        })?;
    finding_to_accept(&board.assessment, &body)?;
    let acceptance = governance_finding_acceptance::ActiveModel {
        id: Set(flow_like_types::create_id()),
        app_id: Set(app_id.clone()),
        board_id: Set(body.board_id.clone()),
        fingerprint: Set(body.fingerprint.clone()),
        rule: Set(body.rule.clone()),
        kind: Set(acceptance_kind_str(body.kind).to_string()),
        reason: Set(reason.clone()),
        accepted_by: Set(accepted_by),
        created_at: Set(now.fixed_offset()),
        expires_at: Set(body.expires_at.map(|at| at.fixed_offset())),
        revoked_at: Set(None),
    };
    let details = json!({
        "outcome": acceptance_kind_str(body.kind),
        "title": board.name,
        "app_id": app_id,
        "board_id": body.board_id,
        "rule": body.rule,
        "fingerprint": body.fingerprint,
        "reason": reason,
        "expires_at": body.expires_at,
    });
    let audit = TxnAudit::resolve(&state, &user).await;
    let stored = state
        .transaction(|txn| {
            let acceptance = acceptance.clone();
            let details = details.clone();
            let audit = audit.clone();
            Box::pin(async move {
                let stored = acceptance.insert(txn).await?;
                audit_in!(txn, audit, DECISION, RESOURCE_TYPE, stored.id, details)?;
                Ok::<_, ApiError>(stored)
            })
        })
        .await?;
    register::invalidate(&state).await;
    acceptance_dtos(&state.db, vec![stored])
        .await?
        .pop()
        .map(Json)
        .ok_or_else(|| ApiError::internal("The stored acceptance has an unreadable kind"))
}

#[utoipa::path(
    delete,
    path = "/admin/governance/projects/{app_id}/findings/acceptances/{acceptance_id}",
    tag = "admin",
    description = "Revoke an accepted finding. It counts against the flow's grade again. Requires WritePublishing permission.",
    params(
        ("app_id" = String, Path, description = "Project (app) id"),
        ("acceptance_id" = String, Path, description = "Acceptance id")
    ),
    responses(
        (status = 204, description = "The acceptance is revoked"),
        (status = 403, description = "Forbidden"),
        (status = 404, description = "No active acceptance with this id in the project"),
    ),
    security(("bearer_auth" = []), ("api_key" = []))
)]
#[tracing::instrument(
    name = "DELETE /admin/governance/projects/{app_id}/findings/acceptances/{acceptance_id}",
    skip_all
)]
pub async fn revoke_acceptance(
    State(state): State<AppState>,
    Extension(user): Extension<AppUser>,
    Path((app_id, acceptance_id)): Path<(String, String)>,
) -> Result<StatusCode, ApiError> {
    user.check_global_permission(&state, GlobalPermission::WritePublishing)
        .await?;
    let audit = TxnAudit::resolve(&state, &user).await;
    state
        .transaction(|txn| {
            let acceptance_id = acceptance_id.clone();
            let app_id = app_id.clone();
            let audit = audit.clone();
            Box::pin(async move {
                let revoked = governance_finding_acceptance::Entity::update_many()
                    .filter(governance_finding_acceptance::Column::Id.eq(&acceptance_id))
                    .filter(governance_finding_acceptance::Column::AppId.eq(&app_id))
                    .filter(governance_finding_acceptance::Column::RevokedAt.is_null())
                    .set(governance_finding_acceptance::ActiveModel {
                        revoked_at: Set(Some(Utc::now().fixed_offset())),
                        ..Default::default()
                    })
                    .exec(txn)
                    .await?;
                if revoked.rows_affected == 0 {
                    return Err(ApiError::not_found(format!(
                        "No active acceptance {acceptance_id} in project {app_id}"
                    )));
                }
                audit_in!(
                    txn,
                    audit,
                    DECISION,
                    RESOURCE_TYPE,
                    acceptance_id,
                    json!({ "outcome": "revoke", "app_id": app_id })
                )?;
                Ok::<_, ApiError>(())
            })
        })
        .await?;
    register::invalidate(&state).await;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;
    use flow_like::flow::assessment::{
        AssessmentProfile, Dimension, FindingCounts, Grade, Severity,
    };
    use std::collections::BTreeMap;

    fn body(
        rule: &str,
        reason: &str,
        expires_at: Option<DateTime<Utc>>,
    ) -> GovFindingAcceptanceBody {
        GovFindingAcceptanceBody {
            board_id: "board".into(),
            fingerprint: "fp".into(),
            rule: rule.into(),
            kind: AcceptanceKind::AcceptedRisk,
            reason: reason.into(),
            expires_at,
        }
    }

    fn finding(rule: &str, fingerprint: &str, accepted: Option<AcceptanceKind>) -> Finding {
        Finding {
            rule: rule.into(),
            dimension: Dimension::Security,
            severity: Severity::High,
            fingerprint: fingerprint.into(),
            node: None,
            sources: Vec::new(),
            params: BTreeMap::new(),
            accepted,
        }
    }

    fn assessment(findings: Vec<Finding>) -> BoardAssessment {
        BoardAssessment {
            grade: Grade::D,
            grades: BTreeMap::new(),
            findings,
            counts: FindingCounts::default(),
            profile: AssessmentProfile::default(),
            known_nodes: 0,
            node_count: 0,
        }
    }

    #[test]
    fn acceptance_bodies_need_a_known_rule_a_reason_and_a_future_expiry() {
        let now = Utc::now();
        let rule = flow_like::flow::assessment::RULES[0].id;
        assert_eq!(
            validate_body(&body(rule, "  known risk  ", None), now).unwrap(),
            "known risk"
        );
        assert!(
            validate_body(
                &body(rule, "ok", Some(now + chrono::Duration::days(1))),
                now
            )
            .is_ok()
        );
        for invalid in [
            body("no_such_rule", "ok", None),
            body(rule, "   ", None),
            body(rule, "ok", Some(now - chrono::Duration::seconds(1))),
        ] {
            assert_eq!(
                validate_body(&invalid, now).unwrap_err().status(),
                StatusCode::BAD_REQUEST
            );
        }
    }

    #[test]
    fn only_open_findings_of_the_named_rule_can_be_accepted() {
        let rule = flow_like::flow::assessment::RULES[0].id;
        let other = flow_like::flow::assessment::RULES[1].id;
        let board = assessment(vec![
            finding(rule, "open", None),
            finding(rule, "done", Some(AcceptanceKind::FalsePositive)),
            finding(other, "elsewhere", None),
        ]);
        let mut request = body(rule, "ok", None);
        request.fingerprint = "open".into();
        assert_eq!(
            finding_to_accept(&board, &request).unwrap().fingerprint,
            "open"
        );
        request.fingerprint = "done".into();
        assert_eq!(
            finding_to_accept(&board, &request).unwrap_err().status(),
            StatusCode::CONFLICT
        );
        request.fingerprint = "elsewhere".into();
        assert_eq!(
            finding_to_accept(&board, &request).unwrap_err().status(),
            StatusCode::NOT_FOUND
        );
    }

    #[test]
    fn acceptance_kinds_serialize_as_snake_case() {
        let parsed: GovFindingAcceptanceBody = serde_json::from_value(json!({
            "boardId": "b",
            "fingerprint": "f",
            "rule": "r",
            "kind": "false_positive",
            "reason": "why",
        }))
        .unwrap();
        assert_eq!(parsed.kind, AcceptanceKind::FalsePositive);
        assert_eq!(parsed.expires_at, None);
        assert_eq!(acceptance_kind_str(parsed.kind), "false_positive");
    }
}
