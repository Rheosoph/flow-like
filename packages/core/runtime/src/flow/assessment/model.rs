use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

use crate::flow::node::NodeEffect;

/// Bump when extraction changes what a stored [`FlowFacts`] means; older rows are re-extracted.
pub const FACTS_VERSION: u32 = 1;

#[derive(
    Serialize, Deserialize, JsonSchema, Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord,
)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum Dimension {
    Security,
    Privacy,
    Governance,
    Reliability,
    Performance,
    Cost,
}

impl Dimension {
    pub const ALL: [Dimension; 6] = [
        Dimension::Security,
        Dimension::Privacy,
        Dimension::Governance,
        Dimension::Reliability,
        Dimension::Performance,
        Dimension::Cost,
    ];
}

/// Ordered weakest first, so `max` is the most severe.
#[derive(
    Serialize, Deserialize, JsonSchema, Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord,
)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Low,
    Medium,
    High,
    Blocking,
}

/// A dimension's grade is set by its worst open finding: none A, low B, medium C, high D,
/// blocking F.
#[derive(
    Serialize, Deserialize, JsonSchema, Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord,
)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub enum Grade {
    A,
    B,
    C,
    D,
    F,
}

impl Grade {
    pub fn of(worst: Option<Severity>) -> Self {
        match worst {
            None => Grade::A,
            Some(Severity::Low) => Grade::B,
            Some(Severity::Medium) => Grade::C,
            Some(Severity::High) => Grade::D,
            Some(Severity::Blocking) => Grade::F,
        }
    }
}

/// The data classes governance approves models for, weakest first.
#[derive(
    Serialize, Deserialize, JsonSchema, Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord,
)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum DataClass {
    Public,
    Internal,
    Personal,
    /// Special categories: health, beliefs, biometrics.
    Sensitive,
}

impl DataClass {
    pub fn as_str(self) -> &'static str {
        match self {
            DataClass::Public => "public",
            DataClass::Internal => "internal",
            DataClass::Personal => "personal",
            DataClass::Sensitive => "sensitive",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "public" => Some(DataClass::Public),
            "internal" => Some(DataClass::Internal),
            "personal" => Some(DataClass::Personal),
            "sensitive" => Some(DataClass::Sensitive),
            _ => None,
        }
    }

    pub fn is_personal(self) -> bool {
        self >= DataClass::Personal
    }
}

/// Where a value on the board came from.
#[derive(
    Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord,
)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Source {
    /// A table opened by name; its class comes from the table's column labels.
    Table { name: String },
    /// Stored data whose table is not known without running the board.
    StoredData,
    /// What a person sent in: a chat message, a mail, an HTTP request.
    Inbound,
    /// Content from outside the organization: web pages, third-party responses, files.
    Untrusted,
    /// The value of a secret variable.
    Secret { variable: String },
    /// Text an AI model produced.
    ModelOutput,
}

impl Source {
    pub fn is_untrusted(&self) -> bool {
        matches!(self, Source::Inbound | Source::Untrusted)
    }

    /// Content an attacker could have steered: untrusted input or model text derived from it.
    pub fn is_steerable(&self) -> bool {
        self.is_untrusted() || matches!(self, Source::ModelOutput)
    }

    pub fn is_private(&self) -> bool {
        matches!(
            self,
            Source::Table { .. } | Source::StoredData | Source::Secret { .. }
        )
    }
}

#[derive(
    Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord,
)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct Taint {
    pub source: Source,
    /// The node that introduced the value.
    pub origin: String,
    /// A personal-data mask ran between the origin and here.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub masked: bool,
}

#[derive(
    Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord,
)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ModelRef {
    Static {
        provider: String,
        model_id: String,
    },
    /// Chosen at run time, or not visible without running the board.
    Dynamic,
}

/// A node that does something consequential with the data reaching it.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct SinkFact {
    pub node_id: String,
    pub node_name: String,
    pub friendly_name: String,
    /// Every effect of the node; it is a sink because at least one of them acts outside the flow.
    pub effects: Vec<NodeEffect>,
    pub taints: BTreeSet<Taint>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub models: Vec<ModelRef>,
    /// Every exec path from an entry passes a human approval first.
    #[serde(default)]
    pub gated: bool,
    #[serde(default)]
    pub in_loop: bool,
    /// What the agent's tools can do, for model calls that receive an agent.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_effects: Vec<NodeEffect>,
    /// What the agent's tools read or fetch.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub tool_taints: BTreeSet<Taint>,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct NodeRefFact {
    pub node_id: String,
    pub node_name: String,
    pub friendly_name: String,
}

/// Everything the rules need from one board, without any context. Stored on save.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct FlowFacts {
    pub version: u32,
    pub board_id: String,
    pub node_count: u32,
    pub connection_count: u32,
    /// Union of every node's effects.
    pub effects: Vec<NodeEffect>,
    pub sinks: Vec<SinkFact>,
    /// Nodes whose effects nobody declared.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unknown_nodes: Vec<NodeRefFact>,
    /// Started by a person waiting for the answer: chat, HTTP, a page.
    #[serde(default)]
    pub interactive: bool,
    /// The board's log level (0 debug … 4 fatal).
    pub log_level: u8,
    /// Sources present anywhere on the board, for the profile.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub sources: BTreeSet<Source>,
}

#[derive(
    Serialize, Deserialize, JsonSchema, Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord,
)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum ModelApproval {
    Approved,
    Restricted,
    Blocked,
    NeedsReview,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct ModelFacts {
    pub approval: ModelApproval,
    /// `None` = no data limit.
    pub allowed_data: Option<Vec<DataClass>>,
    /// Runs at the provider rather than on infrastructure the organization runs.
    pub provider_hosted: bool,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct RunStats {
    pub runs: u64,
    pub failures: u64,
    pub p95_ms: Option<u64>,
}

#[derive(
    Serialize, Deserialize, JsonSchema, Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord,
)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum AcceptanceKind {
    /// The risk is real and a reviewer accepted it.
    AcceptedRisk,
    /// The rule was wrong about this board.
    FalsePositive,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct Acceptance {
    pub fingerprint: String,
    pub kind: AcceptanceKind,
    /// Unix seconds; `None` never expires.
    pub expires_at: Option<i64>,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct RuleOverride {
    #[serde(default = "enabled_by_default")]
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub severity: Option<Severity>,
}

fn enabled_by_default() -> bool {
    true
}

/// Platform policy: per-rule switches and the thresholds of the run-based rules.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase", default)]
pub struct AssessmentPolicy {
    pub rules: BTreeMap<String, RuleOverride>,
    /// Run-based rules stay silent below this many runs in the window.
    pub min_runs: u64,
    pub failure_rate_medium: f64,
    pub failure_rate_high: f64,
    pub interactive_p95_ms: u64,
}

impl Default for AssessmentPolicy {
    fn default() -> Self {
        Self {
            rules: BTreeMap::new(),
            min_runs: 20,
            failure_rate_medium: 0.05,
            failure_rate_high: 0.2,
            interactive_p95_ms: 30_000,
        }
    }
}

/// Context the rules read. Everything here can change without the board changing.
#[derive(Debug, Clone, Default)]
pub struct AssessmentContext {
    /// Keyed by `(lowercase provider, model id)`.
    pub models: BTreeMap<(String, String), ModelFacts>,
    /// `false` where no governance registry exists (local desktop apps): registry-only rules
    /// stay silent and unregistered models are not "unreviewed".
    pub registry_available: bool,
    pub tables: BTreeMap<String, DataClass>,
    /// The project's assessment says it processes personal data.
    pub personal_data: bool,
    pub high_risk: bool,
    pub runs: Option<RunStats>,
    pub acceptances: Vec<Acceptance>,
    pub policy: AssessmentPolicy,
    /// Unix seconds.
    pub now: i64,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct FindingSource {
    pub node_id: String,
    pub source: Source,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct Finding {
    pub rule: String,
    pub dimension: Dimension,
    pub severity: Severity,
    /// Stable across edits of the board: rule, board, node and discriminator.
    pub fingerprint: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node: Option<NodeRefFact>,
    /// Where the data that triggered the finding entered the board.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sources: Vec<FindingSource>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub params: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accepted: Option<AcceptanceKind>,
}

/// What the board is, not how well it is built: never graded.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct AssessmentProfile {
    pub uses_ai: bool,
    pub external_models: bool,
    pub personal_data: bool,
    pub untrusted_input: bool,
    /// Model output reaches an action without a person approving it first.
    pub acts_autonomously: bool,
    pub effects: Vec<NodeEffect>,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct FindingCounts {
    pub blocking: u32,
    pub high: u32,
    pub medium: u32,
    pub low: u32,
    pub accepted: u32,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "camelCase")]
pub struct BoardAssessment {
    pub grade: Grade,
    pub grades: BTreeMap<Dimension, Grade>,
    /// Most severe first; accepted findings last.
    pub findings: Vec<Finding>,
    pub counts: FindingCounts,
    pub profile: AssessmentProfile,
    /// Nodes whose effects are known, out of all non-reroute nodes.
    pub known_nodes: u32,
    pub node_count: u32,
}
