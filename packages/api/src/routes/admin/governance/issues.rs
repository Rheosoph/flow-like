use super::model::{Issue, IssueKind, ModelApproval, Severity, params};
use crate::entity::sea_orm_active_enums::{AiActAssessmentStatus, AiRiskCategory};
use chrono::{DateTime, Duration, Utc};
use flow_like::flow::assessment::{
    AcceptanceKind, BoardAssessment, Dimension, FindingCounts, Grade,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub const HIGH_RISK_REVIEW_DAYS: i64 = 90;
pub const LIMITED_RISK_REVIEW_DAYS: i64 = 180;
const UPCOMING_WINDOW_DAYS: i64 = 30;
const NOTE_PREVIEW_CHARS: usize = 160;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AssessmentFacts {
    pub id: String,
    pub status: AiActAssessmentStatus,
    pub risk: AiRiskCategory,
    pub reviewed_at: Option<DateTime<Utc>>,
    pub review_note: Option<String>,
    pub updated_at: DateTime<Utc>,
    pub human_oversight: Option<bool>,
    pub transparency_acknowledged: bool,
    pub transparency_needed: bool,
    pub personal_data: Option<bool>,
    pub submitted_at: Option<DateTime<Utc>>,
    pub responsible_user_id: Option<String>,
    pub responsible_name: Option<String>,
}

impl AssessmentFacts {
    pub fn sent_back(&self) -> bool {
        self.status == AiActAssessmentStatus::Draft
            && self.reviewed_at.is_some()
            && self
                .review_note
                .as_deref()
                .is_some_and(|note| !note.trim().is_empty())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ModelUse {
    pub provider: String,
    pub model_id: String,
    pub approval: ModelApproval,
    pub allowed_data: Option<Vec<String>>,
    pub drift_flagged: bool,
    pub first_seen_at: Option<DateTime<Utc>>,
}

/// Open, accepted and false-positive findings of one rule on one board.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuleTally {
    pub open: u32,
    pub accepted: u32,
    pub false_positives: u32,
}

/// One board's assessment as the register keeps it: grades and counts, not the findings.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BoardFacts {
    pub board_id: String,
    pub name: Option<String>,
    pub grade: Grade,
    pub grades: BTreeMap<Dimension, Grade>,
    pub counts: FindingCounts,
    /// The rule of the most severe open finding.
    pub top_rule: Option<String>,
    pub rules: BTreeMap<String, RuleTally>,
    pub computed_at: DateTime<Utc>,
}

impl BoardFacts {
    pub fn new(
        board_id: String,
        name: Option<String>,
        computed_at: DateTime<Utc>,
        assessment: &BoardAssessment,
    ) -> Self {
        let mut rules: BTreeMap<String, RuleTally> = BTreeMap::new();
        for finding in &assessment.findings {
            let tally = rules.entry(finding.rule.clone()).or_default();
            match finding.accepted {
                None => tally.open += 1,
                Some(AcceptanceKind::AcceptedRisk) => tally.accepted += 1,
                Some(AcceptanceKind::FalsePositive) => tally.false_positives += 1,
            }
        }
        Self {
            board_id,
            name,
            grade: assessment.grade,
            grades: assessment.grades.clone(),
            counts: assessment.counts.clone(),
            top_rule: assessment
                .findings
                .iter()
                .find(|finding| finding.accepted.is_none())
                .map(|finding| finding.rule.clone()),
            rules,
            computed_at,
        }
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct BudgetFacts {
    pub used_micros: i64,
    pub limit_micros: i64,
}

pub struct IssueInput<'a> {
    pub app_id: &'a str,
    pub app_name: &'a str,
    pub ai_act_enabled: bool,
    pub uses_ai: bool,
    pub assessment: Option<&'a AssessmentFacts>,
    pub models: &'a [ModelUse],
    pub boards: &'a [BoardFacts],
    pub budget: Option<BudgetFacts>,
    pub now: DateTime<Utc>,
}

struct Collector<'a> {
    app_id: &'a str,
    app_name: &'a str,
    issues: Vec<Issue>,
}

impl Collector<'_> {
    fn push(
        &mut self,
        kind: IssueKind,
        severity: Severity,
        discriminator: &str,
        since: Option<DateTime<Utc>>,
        due_at: Option<DateTime<Utc>>,
        params: serde_json::Map<String, Value>,
    ) {
        self.issues.push(Issue {
            id: format!("{}:{}:{}", kind.as_str(), self.app_id, discriminator),
            kind,
            severity,
            app_id: self.app_id.to_string(),
            app_name: self.app_name.to_string(),
            since: since.map(|at| at.to_rfc3339()),
            due_at: due_at.map(|at| at.to_rfc3339()),
            params,
        });
    }
}

fn preview(note: &str) -> String {
    let trimmed = note.trim();
    if trimmed.chars().count() <= NOTE_PREVIEW_CHARS {
        return trimmed.to_string();
    }
    let mut cut: String = trimmed.chars().take(NOTE_PREVIEW_CHARS).collect();
    cut.push('…');
    cut
}

/// Every open problem of one project, computed from facts the platform already has.
pub fn compute(input: &IssueInput<'_>) -> Vec<Issue> {
    let mut out = Collector {
        app_id: input.app_id,
        app_name: input.app_name,
        issues: Vec::new(),
    };
    if input.ai_act_enabled {
        assessment_issues(&mut out, input);
    }
    model_issues(&mut out, input);
    board_issues(&mut out, input);
    budget_issues(&mut out, input);
    sort(&mut out.issues);
    out.issues
}

pub fn sort(issues: &mut [Issue]) {
    issues.sort_by(|a, b| {
        a.severity
            .cmp(&b.severity)
            .then_with(|| a.due_at.cmp(&b.due_at))
            .then_with(|| a.since.cmp(&b.since))
            .then_with(|| a.id.cmp(&b.id))
    });
}

fn assessment_issues(out: &mut Collector<'_>, input: &IssueInput<'_>) {
    let Some(assessment) = input.assessment else {
        if input.uses_ai {
            out.push(
                IssueKind::AssessmentMissing,
                Severity::Action,
                "",
                None,
                None,
                params([]),
            );
        }
        return;
    };
    let since = Some(assessment.updated_at);
    if assessment.risk == AiRiskCategory::Prohibited
        || assessment.status == AiActAssessmentStatus::Blocked
    {
        out.push(
            IssueKind::ProhibitedPractice,
            Severity::Blocking,
            &assessment.id,
            since,
            None,
            params([]),
        );
        return;
    }
    if assessment.sent_back() {
        out.push(
            IssueKind::AssessmentSentBack,
            Severity::Action,
            &assessment.id,
            assessment.reviewed_at,
            None,
            params([(
                "note",
                json!(preview(
                    assessment.review_note.as_deref().unwrap_or_default()
                )),
            )]),
        );
    }
    let high = assessment.risk == AiRiskCategory::High;
    if high && assessment.status != AiActAssessmentStatus::Approved && !assessment.sent_back() {
        out.push(
            IssueKind::HighRiskNotApproved,
            Severity::Action,
            &assessment.id,
            since,
            None,
            params([]),
        );
    }
    if high && assessment.human_oversight != Some(true) {
        out.push(
            IssueKind::OversightMissing,
            Severity::Action,
            &assessment.id,
            since,
            None,
            params([]),
        );
    }
    if assessment.transparency_needed && !assessment.transparency_acknowledged {
        out.push(
            IssueKind::TransparencyOpen,
            Severity::Action,
            &assessment.id,
            since,
            None,
            params([]),
        );
    }
    rereview(out, assessment, input.now);
}

fn rereview(out: &mut Collector<'_>, assessment: &AssessmentFacts, now: DateTime<Utc>) {
    if assessment.status != AiActAssessmentStatus::Approved {
        return;
    }
    let cycle = match assessment.risk {
        AiRiskCategory::High => HIGH_RISK_REVIEW_DAYS,
        AiRiskCategory::Limited => LIMITED_RISK_REVIEW_DAYS,
        _ => return,
    };
    let Some(reviewed_at) = assessment.reviewed_at else {
        return;
    };
    let due = reviewed_at + Duration::days(cycle);
    let severity = if due <= now {
        Severity::Action
    } else if due <= now + Duration::days(UPCOMING_WINDOW_DAYS) {
        Severity::Upcoming
    } else {
        return;
    };
    out.push(
        IssueKind::RereviewDue,
        severity,
        &assessment.id,
        Some(reviewed_at),
        Some(due),
        params([("cycleDays", json!(cycle))]),
    );
}

fn model_issues(out: &mut Collector<'_>, input: &IssueInput<'_>) {
    let personal = input
        .assessment
        .and_then(|assessment| assessment.personal_data)
        .unwrap_or(false);
    for model in input.models {
        let key = format!("{}/{}", model.provider, model.model_id);
        let model_params = || {
            params([
                ("model", json!(model.model_id)),
                ("provider", json!(model.provider)),
            ])
        };
        match model.approval {
            ModelApproval::Blocked => {
                out.push(
                    IssueKind::ModelBlocked,
                    Severity::Blocking,
                    &key,
                    model.first_seen_at,
                    None,
                    model_params(),
                );
                continue;
            }
            ModelApproval::NeedsReview => out.push(
                IssueKind::ModelNeedsReview,
                Severity::Action,
                &key,
                model.first_seen_at,
                None,
                model_params(),
            ),
            ModelApproval::Approved | ModelApproval::Restricted => {
                let allows_personal = model
                    .allowed_data
                    .as_ref()
                    .is_none_or(|classes| classes.iter().any(|class| class == "personal"));
                if personal && !allows_personal {
                    out.push(
                        IssueKind::ModelDataNotAllowed,
                        Severity::Blocking,
                        &key,
                        model.first_seen_at,
                        None,
                        model_params(),
                    );
                }
            }
        }
        if model.drift_flagged {
            out.push(
                IssueKind::ModelChanged,
                Severity::Action,
                &key,
                model.first_seen_at,
                None,
                model_params(),
            );
        }
    }
}

type OpenFindings = fn(&FindingCounts) -> u32;

/// One issue per project for its board findings: blocking findings stop publishing, otherwise
/// high findings need action. It names the board with the most of them; `count` is the number
/// of open findings at that severity across the project.
fn board_issues(out: &mut Collector<'_>, input: &IssueInput<'_>) {
    let levels: [(Severity, OpenFindings); 2] = [
        (Severity::Blocking, |counts| counts.blocking),
        (Severity::Action, |counts| counts.high),
    ];
    for (severity, open) in levels {
        let count: u32 = input.boards.iter().map(|board| open(&board.counts)).sum();
        let Some(worst) = input
            .boards
            .iter()
            .filter(|board| open(&board.counts) > 0)
            .max_by(|a, b| {
                open(&a.counts)
                    .cmp(&open(&b.counts))
                    .then(b.board_id.cmp(&a.board_id))
            })
        else {
            continue;
        };
        out.push(
            IssueKind::BoardFindings,
            severity,
            &worst.board_id,
            Some(worst.computed_at),
            None,
            params([
                (
                    "board",
                    json!(worst.name.clone().unwrap_or_else(|| worst.board_id.clone())),
                ),
                ("boardId", json!(worst.board_id)),
                ("rule", json!(worst.top_rule)),
                ("count", json!(count)),
            ]),
        );
        return;
    }
}

fn budget_issues(out: &mut Collector<'_>, input: &IssueInput<'_>) {
    let Some(budget) = input.budget else {
        return;
    };
    if budget.limit_micros <= 0 {
        return;
    }
    let percent = budget.used_micros.saturating_mul(100) / budget.limit_micros;
    let (kind, severity) = if percent >= 100 {
        (IssueKind::OverBudget, Severity::Action)
    } else if percent >= 80 {
        (IssueKind::NearBudget, Severity::Upcoming)
    } else {
        return;
    };
    out.push(
        kind,
        severity,
        "",
        None,
        None,
        params([
            ("percent", json!(percent)),
            ("usedMicros", json!(budget.used_micros)),
            ("limitMicros", json!(budget.limit_micros)),
        ]),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn now() -> DateTime<Utc> {
        DateTime::parse_from_rfc3339("2026-12-06T12:00:00Z")
            .unwrap()
            .with_timezone(&Utc)
    }

    fn assessment(risk: AiRiskCategory, status: AiActAssessmentStatus) -> AssessmentFacts {
        AssessmentFacts {
            id: "as1".into(),
            status,
            risk,
            reviewed_at: None,
            review_note: None,
            updated_at: now(),
            human_oversight: Some(true),
            transparency_acknowledged: true,
            transparency_needed: false,
            personal_data: Some(false),
            submitted_at: None,
            responsible_user_id: None,
            responsible_name: None,
        }
    }

    fn input<'a>(
        assessment: Option<&'a AssessmentFacts>,
        models: &'a [ModelUse],
        boards: &'a [BoardFacts],
        budget: Option<BudgetFacts>,
    ) -> IssueInput<'a> {
        IssueInput {
            app_id: "app",
            app_name: "App",
            ai_act_enabled: true,
            uses_ai: true,
            assessment,
            models,
            boards,
            budget,
            now: now(),
        }
    }

    fn kinds(issues: &[Issue]) -> Vec<IssueKind> {
        issues.iter().map(|issue| issue.kind).collect()
    }

    fn model(approval: ModelApproval, allowed: Option<&[&str]>) -> ModelUse {
        ModelUse {
            provider: "openai".into(),
            model_id: "gpt-4o".into(),
            approval,
            allowed_data: allowed.map(|classes| classes.iter().map(|c| c.to_string()).collect()),
            drift_flagged: false,
            first_seen_at: None,
        }
    }

    #[test]
    fn ai_project_without_assessment_needs_one() {
        let issues = compute(&input(None, &[], &[], None));
        assert_eq!(kinds(&issues), vec![IssueKind::AssessmentMissing]);
    }

    #[test]
    fn assessment_issues_wait_for_the_ai_act_flag() {
        let mut flagged_off = input(None, &[], &[], None);
        flagged_off.ai_act_enabled = false;
        assert!(compute(&flagged_off).is_empty());
    }

    #[test]
    fn prohibited_practice_blocks_and_hides_the_rest() {
        let mut facts = assessment(AiRiskCategory::Prohibited, AiActAssessmentStatus::Blocked);
        facts.human_oversight = None;
        let issues = compute(&input(Some(&facts), &[], &[], None));
        assert_eq!(kinds(&issues), vec![IssueKind::ProhibitedPractice]);
        assert_eq!(issues[0].severity, Severity::Blocking);
    }

    #[test]
    fn high_risk_needs_approval_and_oversight() {
        let mut facts = assessment(AiRiskCategory::High, AiActAssessmentStatus::Submitted);
        facts.human_oversight = Some(false);
        let issues = compute(&input(Some(&facts), &[], &[], None));
        assert_eq!(
            kinds(&issues),
            vec![IssueKind::HighRiskNotApproved, IssueKind::OversightMissing]
        );
    }

    #[test]
    fn sent_back_assessment_replaces_the_not_approved_issue() {
        let mut facts = assessment(AiRiskCategory::High, AiActAssessmentStatus::Draft);
        facts.reviewed_at = Some(now());
        facts.review_note = Some("Add an approval step".into());
        let issues = compute(&input(Some(&facts), &[], &[], None));
        assert_eq!(kinds(&issues), vec![IssueKind::AssessmentSentBack]);
        assert_eq!(issues[0].params["note"], json!("Add an approval step"));
    }

    #[test]
    fn rereview_is_upcoming_then_due() {
        let mut facts = assessment(AiRiskCategory::High, AiActAssessmentStatus::Approved);
        facts.reviewed_at = Some(now() - Duration::days(80));
        let upcoming = compute(&input(Some(&facts), &[], &[], None));
        assert_eq!(kinds(&upcoming), vec![IssueKind::RereviewDue]);
        assert_eq!(upcoming[0].severity, Severity::Upcoming);

        facts.reviewed_at = Some(now() - Duration::days(91));
        let due = compute(&input(Some(&facts), &[], &[], None));
        assert_eq!(due[0].severity, Severity::Action);

        facts.reviewed_at = Some(now() - Duration::days(10));
        assert!(compute(&input(Some(&facts), &[], &[], None)).is_empty());
    }

    #[test]
    fn minimal_risk_has_no_review_cycle() {
        let mut facts = assessment(AiRiskCategory::Minimal, AiActAssessmentStatus::Approved);
        facts.reviewed_at = Some(now() - Duration::days(400));
        assert!(compute(&input(Some(&facts), &[], &[], None)).is_empty());
    }

    #[test]
    fn transparency_needs_acknowledgement() {
        let mut facts = assessment(AiRiskCategory::Limited, AiActAssessmentStatus::Approved);
        facts.transparency_needed = true;
        facts.transparency_acknowledged = false;
        let issues = compute(&input(Some(&facts), &[], &[], None));
        assert_eq!(kinds(&issues), vec![IssueKind::TransparencyOpen]);
    }

    #[test]
    fn blocked_model_is_blocking_and_unreviewed_model_needs_action() {
        let models = [
            model(ModelApproval::Blocked, None),
            ModelUse {
                model_id: "mistral-small".into(),
                ..model(ModelApproval::NeedsReview, None)
            },
        ];
        let facts = assessment(AiRiskCategory::Minimal, AiActAssessmentStatus::Approved);
        let issues = compute(&input(Some(&facts), &models, &[], None));
        assert_eq!(
            kinds(&issues),
            vec![IssueKind::ModelBlocked, IssueKind::ModelNeedsReview]
        );
    }

    #[test]
    fn personal_data_needs_a_model_allowed_to_see_it() {
        let mut facts = assessment(AiRiskCategory::Minimal, AiActAssessmentStatus::Approved);
        facts.personal_data = Some(true);
        let restricted = [model(
            ModelApproval::Restricted,
            Some(&["public", "internal"]),
        )];
        let issues = compute(&input(Some(&facts), &restricted, &[], None));
        assert_eq!(kinds(&issues), vec![IssueKind::ModelDataNotAllowed]);

        let unlimited = [model(ModelApproval::Approved, None)];
        assert!(compute(&input(Some(&facts), &unlimited, &[], None)).is_empty());

        let allowed = [model(ModelApproval::Restricted, Some(&["personal"]))];
        assert!(compute(&input(Some(&facts), &allowed, &[], None)).is_empty());
    }

    fn board(id: &str, blocking: u32, high: u32, medium: u32) -> BoardFacts {
        let finding = |rule: &str, severity| flow_like::flow::assessment::Finding {
            rule: rule.into(),
            dimension: Dimension::Privacy,
            severity,
            fingerprint: format!("{id}-{rule}"),
            node: None,
            sources: Vec::new(),
            params: BTreeMap::new(),
            accepted: None,
        };
        use flow_like::flow::assessment::Severity as Level;
        let mut findings = Vec::new();
        findings
            .extend((0..blocking).map(|_| finding("data_to_unapproved_model", Level::Blocking)));
        findings.extend((0..high).map(|_| finding("personal_data_egress", Level::High)));
        findings.extend((0..medium).map(|_| finding("model_call_in_loop", Level::Medium)));
        findings.push(flow_like::flow::assessment::Finding {
            accepted: Some(AcceptanceKind::FalsePositive),
            ..finding("dynamic_model", Level::Low)
        });
        let assessment = BoardAssessment {
            grade: Grade::A,
            grades: BTreeMap::new(),
            findings,
            counts: FindingCounts {
                blocking,
                high,
                medium,
                low: 0,
                accepted: 1,
            },
            profile: Default::default(),
            known_nodes: 1,
            node_count: 1,
        };
        BoardFacts::new(id.into(), Some(format!("Board {id}")), now(), &assessment)
    }

    #[test]
    fn blocking_board_findings_stop_publishing_and_name_the_worst_board() {
        let boards = [
            board("a", 1, 2, 0),
            board("b", 2, 0, 0),
            board("c", 0, 0, 4),
        ];
        let facts = assessment(AiRiskCategory::Minimal, AiActAssessmentStatus::Approved);
        let issues = compute(&input(Some(&facts), &[], &boards, None));
        assert_eq!(kinds(&issues), vec![IssueKind::BoardFindings]);
        assert_eq!(issues[0].severity, Severity::Blocking);
        assert_eq!(issues[0].params["boardId"], json!("b"));
        assert_eq!(issues[0].params["rule"], json!("data_to_unapproved_model"));
        assert_eq!(issues[0].params["count"], json!(3));
    }

    #[test]
    fn high_board_findings_need_action_and_medium_ones_raise_nothing() {
        let facts = assessment(AiRiskCategory::Minimal, AiActAssessmentStatus::Approved);
        let boards = [board("a", 0, 1, 0), board("b", 0, 1, 3)];
        let issues = compute(&input(Some(&facts), &[], &boards, None));
        assert_eq!(kinds(&issues), vec![IssueKind::BoardFindings]);
        assert_eq!(issues[0].severity, Severity::Action);
        assert_eq!(issues[0].params["boardId"], json!("a"));
        assert_eq!(issues[0].params["rule"], json!("personal_data_egress"));
        assert_eq!(issues[0].params["count"], json!(2));

        let quiet = [board("a", 0, 0, 5)];
        assert!(compute(&input(Some(&facts), &[], &quiet, None)).is_empty());
    }

    #[test]
    fn board_facts_tally_open_and_accepted_findings_per_rule() {
        let facts = board("a", 1, 2, 0);
        assert_eq!(facts.top_rule.as_deref(), Some("data_to_unapproved_model"));
        assert_eq!(
            facts.rules["personal_data_egress"],
            RuleTally {
                open: 2,
                accepted: 0,
                false_positives: 0
            }
        );
        assert_eq!(
            facts.rules["dynamic_model"],
            RuleTally {
                open: 0,
                accepted: 0,
                false_positives: 1
            }
        );
    }

    #[test]
    fn budget_warns_at_80_and_flags_over_100_percent() {
        let facts = assessment(AiRiskCategory::Minimal, AiActAssessmentStatus::Approved);
        let near = compute(&input(
            Some(&facts),
            &[],
            &[],
            Some(BudgetFacts {
                used_micros: 85,
                limit_micros: 100,
            }),
        ));
        assert_eq!(kinds(&near), vec![IssueKind::NearBudget]);
        let over = compute(&input(
            Some(&facts),
            &[],
            &[],
            Some(BudgetFacts {
                used_micros: 112,
                limit_micros: 100,
            }),
        ));
        assert_eq!(kinds(&over), vec![IssueKind::OverBudget]);
        assert_eq!(over[0].params["percent"], json!(112));
        let unlimited = compute(&input(
            Some(&facts),
            &[],
            &[],
            Some(BudgetFacts {
                used_micros: 112,
                limit_micros: 0,
            }),
        ));
        assert!(unlimited.is_empty());
    }

    #[test]
    fn blocking_issues_sort_first() {
        let models = [
            ModelUse {
                drift_flagged: true,
                ..model(ModelApproval::Approved, None)
            },
            ModelUse {
                model_id: "deepseek".into(),
                ..model(ModelApproval::Blocked, None)
            },
        ];
        let facts = assessment(AiRiskCategory::Minimal, AiActAssessmentStatus::Approved);
        let issues = compute(&input(Some(&facts), &models, &[], None));
        assert_eq!(issues[0].kind, IssueKind::ModelBlocked);
        assert_eq!(issues[1].kind, IssueKind::ModelChanged);
    }
}
