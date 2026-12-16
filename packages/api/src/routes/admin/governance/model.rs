use crate::entity::sea_orm_active_enums::{
    AiActAssessmentStatus, AiRiskCategory, PublicationRequestStatus, Visibility,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use utoipa::ToSchema;

#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, ToSchema,
)]
#[schema(as = GovSeverity)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Blocking,
    Action,
    Upcoming,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[schema(as = GovIssueKind)]
#[serde(rename_all = "snake_case")]
pub enum IssueKind {
    ProhibitedPractice,
    HighRiskNotApproved,
    ModelBlocked,
    ModelDataNotAllowed,
    AssessmentMissing,
    AssessmentSentBack,
    ModelNeedsReview,
    ModelChanged,
    OversightMissing,
    TransparencyOpen,
    BoardFindings,
    OverBudget,
    NearBudget,
    RereviewDue,
}

impl IssueKind {
    pub fn as_str(self) -> &'static str {
        match self {
            IssueKind::ProhibitedPractice => "prohibited_practice",
            IssueKind::HighRiskNotApproved => "high_risk_not_approved",
            IssueKind::ModelBlocked => "model_blocked",
            IssueKind::ModelDataNotAllowed => "model_data_not_allowed",
            IssueKind::AssessmentMissing => "assessment_missing",
            IssueKind::AssessmentSentBack => "assessment_sent_back",
            IssueKind::ModelNeedsReview => "model_needs_review",
            IssueKind::ModelChanged => "model_changed",
            IssueKind::OversightMissing => "oversight_missing",
            IssueKind::TransparencyOpen => "transparency_open",
            IssueKind::BoardFindings => "board_findings",
            IssueKind::OverBudget => "over_budget",
            IssueKind::NearBudget => "near_budget",
            IssueKind::RereviewDue => "rereview_due",
        }
    }

    /// Issues that come from the EU AI Act assessment rather than models, boards or budgets.
    pub fn is_ai_act(self) -> bool {
        matches!(
            self,
            IssueKind::ProhibitedPractice
                | IssueKind::HighRiskNotApproved
                | IssueKind::AssessmentMissing
                | IssueKind::AssessmentSentBack
                | IssueKind::OversightMissing
                | IssueKind::TransparencyOpen
                | IssueKind::RereviewDue
        )
    }
}

/// One open problem on a project. The client renders the sentence from `kind` and `params`.
#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
#[schema(as = GovIssue)]
#[serde(rename_all = "camelCase")]
pub struct Issue {
    pub id: String,
    pub kind: IssueKind,
    pub severity: Severity,
    pub app_id: String,
    pub app_name: String,
    pub since: Option<String>,
    pub due_at: Option<String>,
    #[schema(value_type = Object)]
    pub params: Map<String, Value>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[schema(as = GovRisk)]
#[serde(rename_all = "snake_case")]
pub enum Risk {
    Prohibited,
    High,
    Limited,
    Minimal,
    NotAssessed,
    NoAi,
}

impl Risk {
    pub fn from_assessment(category: &AiRiskCategory) -> Self {
        match category {
            AiRiskCategory::Prohibited => Risk::Prohibited,
            AiRiskCategory::High => Risk::High,
            AiRiskCategory::Limited => Risk::Limited,
            AiRiskCategory::Minimal => Risk::Minimal,
            AiRiskCategory::Undetermined => Risk::NotAssessed,
        }
    }

    /// Lower ranks sort first: the riskiest projects lead every list.
    pub fn rank(self) -> u8 {
        match self {
            Risk::Prohibited => 0,
            Risk::High => 1,
            Risk::NotAssessed => 2,
            Risk::Limited => 3,
            Risk::Minimal => 4,
            Risk::NoAi => 5,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[schema(as = GovAssessmentState)]
#[serde(rename_all = "snake_case")]
pub enum AssessmentState {
    Draft,
    Submitted,
    Approved,
    Rejected,
    Blocked,
}

impl From<&AiActAssessmentStatus> for AssessmentState {
    fn from(status: &AiActAssessmentStatus) -> Self {
        match status {
            AiActAssessmentStatus::Draft => AssessmentState::Draft,
            AiActAssessmentStatus::Submitted => AssessmentState::Submitted,
            AiActAssessmentStatus::Approved => AssessmentState::Approved,
            AiActAssessmentStatus::Rejected => AssessmentState::Rejected,
            AiActAssessmentStatus::Blocked => AssessmentState::Blocked,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[schema(as = GovModelApproval)]
#[serde(rename_all = "snake_case")]
pub enum ModelApproval {
    Approved,
    Restricted,
    Blocked,
    NeedsReview,
}

impl ModelApproval {
    /// The stored registry decision; a legacy `vetted` row without one reads as approved.
    pub fn from_registry(approval: Option<&str>, vetted: bool) -> Self {
        match approval {
            Some("approved") => ModelApproval::Approved,
            Some("restricted") => ModelApproval::Restricted,
            Some("blocked") => ModelApproval::Blocked,
            _ if vetted => ModelApproval::Approved,
            _ => ModelApproval::NeedsReview,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            ModelApproval::Approved => "approved",
            ModelApproval::Restricted => "restricted",
            ModelApproval::Blocked => "blocked",
            ModelApproval::NeedsReview => "needs_review",
        }
    }
}

pub const DATA_CLASSES: [&str; 4] = ["public", "internal", "personal", "sensitive"];

pub fn visibility_str(visibility: &Visibility) -> &'static str {
    match visibility {
        Visibility::Public => "public",
        Visibility::PublicRequestAccess => "public_request_access",
        Visibility::Private => "private",
        Visibility::Prototype => "prototype",
        Visibility::Offline => "offline",
    }
}

pub fn request_status_str(status: &PublicationRequestStatus) -> &'static str {
    match status {
        PublicationRequestStatus::Pending => "pending",
        PublicationRequestStatus::OnHold => "on_hold",
        PublicationRequestStatus::Accepted => "accepted",
        PublicationRequestStatus::Rejected => "rejected",
    }
}

/// Normalised registry key for a provider/model pair.
pub fn model_key(provider: Option<&str>, model_id: &str) -> (String, String) {
    let provider = provider
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .unwrap_or("unknown");
    (provider.to_string(), model_id.trim().to_string())
}

pub fn params<const N: usize>(entries: [(&str, Value); N]) -> Map<String, Value> {
    entries
        .into_iter()
        .map(|(key, value)| (key.to_string(), value))
        .collect()
}
