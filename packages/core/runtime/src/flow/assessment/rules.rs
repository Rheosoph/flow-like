use std::collections::{BTreeMap, BTreeSet};

use super::model::{
    AssessmentContext, AssessmentProfile, BoardAssessment, DataClass, Dimension, Finding,
    FindingCounts, FindingSource, FlowFacts, Grade, ModelApproval, ModelFacts, ModelRef,
    NodeRefFact, Severity, SinkFact, Source, Taint,
};
use crate::flow::node::NodeEffect;

pub const DATA_TO_UNAPPROVED_MODEL: &str = "data_to_unapproved_model";
pub const BLOCKED_MODEL: &str = "blocked_model";
pub const PERSONAL_DATA_TO_UNREVIEWED_MODEL: &str = "personal_data_to_unreviewed_model";
pub const PERSONAL_DATA_EGRESS: &str = "personal_data_egress";
pub const PROMPT_INJECTION_EXFILTRATION: &str = "prompt_injection_exfiltration";
pub const UNTRUSTED_CODE_EXECUTION: &str = "untrusted_code_execution";
pub const CREDENTIAL_EXPOSURE: &str = "credential_exposure";
pub const UNTRUSTED_SYSTEM_CONTROL: &str = "untrusted_system_control";
pub const OVERSIGHT_MISSING: &str = "oversight_missing";
pub const LOGGING_REDUCED: &str = "logging_reduced";
pub const MODEL_NEEDS_REVIEW: &str = "model_needs_review";
pub const DYNAMIC_MODEL: &str = "dynamic_model";
pub const UNKNOWN_EFFECTS: &str = "unknown_effects";
pub const HIGH_FAILURE_RATE: &str = "high_failure_rate";
pub const SLOW_INTERACTIVE_RUNS: &str = "slow_interactive_runs";
pub const MODEL_CALL_IN_LOOP: &str = "model_call_in_loop";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RuleDef {
    pub id: &'static str,
    pub dimension: Dimension,
    /// The default; some rules lower it when a control is present, and policy can override it.
    pub severity: Severity,
}

const fn rule(id: &'static str, dimension: Dimension, severity: Severity) -> RuleDef {
    RuleDef {
        id,
        dimension,
        severity,
    }
}

pub const RULES: [RuleDef; 16] = [
    rule(
        DATA_TO_UNAPPROVED_MODEL,
        Dimension::Privacy,
        Severity::Blocking,
    ),
    rule(BLOCKED_MODEL, Dimension::Governance, Severity::Blocking),
    rule(
        PERSONAL_DATA_TO_UNREVIEWED_MODEL,
        Dimension::Privacy,
        Severity::High,
    ),
    rule(PERSONAL_DATA_EGRESS, Dimension::Privacy, Severity::High),
    rule(
        PROMPT_INJECTION_EXFILTRATION,
        Dimension::Security,
        Severity::High,
    ),
    rule(
        UNTRUSTED_CODE_EXECUTION,
        Dimension::Security,
        Severity::High,
    ),
    rule(CREDENTIAL_EXPOSURE, Dimension::Security, Severity::High),
    rule(
        UNTRUSTED_SYSTEM_CONTROL,
        Dimension::Security,
        Severity::Medium,
    ),
    rule(OVERSIGHT_MISSING, Dimension::Governance, Severity::High),
    rule(LOGGING_REDUCED, Dimension::Governance, Severity::Medium),
    rule(MODEL_NEEDS_REVIEW, Dimension::Governance, Severity::Medium),
    rule(DYNAMIC_MODEL, Dimension::Governance, Severity::Low),
    rule(UNKNOWN_EFFECTS, Dimension::Governance, Severity::Low),
    rule(HIGH_FAILURE_RATE, Dimension::Reliability, Severity::High),
    rule(
        SLOW_INTERACTIVE_RUNS,
        Dimension::Performance,
        Severity::Medium,
    ),
    rule(MODEL_CALL_IN_LOOP, Dimension::Cost, Severity::Medium),
];

pub fn rule_def(id: &str) -> Option<&'static RuleDef> {
    RULES.iter().find(|rule| rule.id == id)
}

const LOCAL_PROVIDERS: &[&str] = &[
    "ollama",
    "local",
    "lmstudio",
    "lm studio",
    "llamacpp",
    "llama_cpp",
    "llama.cpp",
    "mistralrs",
    "onnx",
    "candle",
    "apple",
];
const CONSEQUENTIAL: [NodeEffect; 5] = [
    NodeEffect::NetworkEgress,
    NodeEffect::SendsMessage,
    NodeEffect::WritesData,
    NodeEffect::ExecutesCode,
    NodeEffect::ControlsSystem,
];
const MAX_FINDING_SOURCES: usize = 8;
const LOG_LEVEL_INFO: u8 = 1;

fn is_local_provider(provider: &str) -> bool {
    LOCAL_PROVIDERS.contains(&provider.trim().to_ascii_lowercase().as_str())
}

pub fn model_key(provider: &str, model_id: &str) -> (String, String) {
    (
        provider.trim().to_ascii_lowercase(),
        model_id.trim().to_string(),
    )
}

pub fn fingerprint(rule: &str, board_id: &str, node_id: &str, discriminator: &str) -> String {
    let input = format!("{rule}\u{1f}{board_id}\u{1f}{node_id}\u{1f}{discriminator}");
    blake3::hash(input.as_bytes()).to_hex()[..32].to_string()
}

fn has(sink: &SinkFact, effect: NodeEffect) -> bool {
    sink.effects.contains(&effect)
}

fn class_of(taint: &Taint, ctx: &AssessmentContext) -> Option<DataClass> {
    let stored = if ctx.personal_data {
        DataClass::Personal
    } else {
        DataClass::Internal
    };
    let class = match &taint.source {
        Source::Table { name } => ctx.tables.get(name).copied().unwrap_or(stored),
        Source::StoredData | Source::Inbound => stored,
        Source::Untrusted => DataClass::Public,
        Source::Secret { .. } | Source::ModelOutput => return None,
    };
    Some(if taint.masked && class.is_personal() {
        DataClass::Internal
    } else {
        class
    })
}

fn sources<'a>(taints: impl IntoIterator<Item = &'a Taint>) -> Vec<FindingSource> {
    let mut seen = BTreeSet::new();
    taints
        .into_iter()
        .filter(|taint| seen.insert((taint.origin.clone(), taint.source.clone())))
        .take(MAX_FINDING_SOURCES)
        .map(|taint| FindingSource {
            node_id: taint.origin.clone(),
            source: taint.source.clone(),
        })
        .collect()
}

fn node_ref(sink: &SinkFact) -> NodeRefFact {
    NodeRefFact {
        node_id: sink.node_id.clone(),
        node_name: sink.node_name.clone(),
        friendly_name: sink.friendly_name.clone(),
    }
}

fn params<const N: usize>(pairs: [(&str, String); N]) -> BTreeMap<String, String> {
    pairs
        .into_iter()
        .map(|(key, value)| (key.to_string(), value))
        .collect()
}

fn model_label(provider: &str, model_id: &str) -> String {
    format!("{provider}/{model_id}")
}

struct Collector<'a> {
    facts: &'a FlowFacts,
    ctx: &'a AssessmentContext,
    findings: Vec<Finding>,
}

struct Draft {
    rule: &'static str,
    severity: Option<Severity>,
    node: Option<NodeRefFact>,
    discriminator: String,
    sources: Vec<FindingSource>,
    params: BTreeMap<String, String>,
}

impl Draft {
    fn new(rule: &'static str, node: Option<NodeRefFact>) -> Self {
        Self {
            rule,
            severity: None,
            node,
            discriminator: String::new(),
            sources: Vec::new(),
            params: BTreeMap::new(),
        }
    }

    fn severity(mut self, severity: Severity) -> Self {
        self.severity = Some(severity);
        self
    }

    fn discriminator(mut self, discriminator: impl Into<String>) -> Self {
        self.discriminator = discriminator.into();
        self
    }

    fn sources(mut self, sources: Vec<FindingSource>) -> Self {
        self.sources = sources;
        self
    }

    fn params(mut self, params: BTreeMap<String, String>) -> Self {
        self.params = params;
        self
    }
}

impl Collector<'_> {
    fn push(&mut self, draft: Draft) {
        let Some(def) = rule_def(draft.rule) else {
            return;
        };
        let overrides = self.ctx.policy.rules.get(def.id);
        if overrides.is_some_and(|rule| !rule.enabled) {
            return;
        }
        let severity = overrides
            .and_then(|rule| rule.severity)
            .or(draft.severity)
            .unwrap_or(def.severity);
        let node_id = draft
            .node
            .as_ref()
            .map(|node| node.node_id.as_str())
            .unwrap_or_default();
        let fingerprint = fingerprint(def.id, &self.facts.board_id, node_id, &draft.discriminator);
        if self
            .findings
            .iter()
            .any(|finding| finding.fingerprint == fingerprint)
        {
            return;
        }
        let accepted = self
            .ctx
            .acceptances
            .iter()
            .find(|acceptance| {
                acceptance.fingerprint == fingerprint
                    && acceptance
                        .expires_at
                        .is_none_or(|expires_at| expires_at > self.ctx.now)
            })
            .map(|acceptance| acceptance.kind);
        self.findings.push(Finding {
            rule: def.id.to_string(),
            dimension: def.dimension,
            severity,
            fingerprint,
            node: draft.node,
            sources: draft.sources,
            params: draft.params,
            accepted,
        });
    }

    fn model_facts(&self, provider: &str, model_id: &str) -> Option<&ModelFacts> {
        self.ctx.models.get(&model_key(provider, model_id))
    }

    fn personal<'t>(&self, taints: impl IntoIterator<Item = &'t Taint>) -> Vec<&'t Taint> {
        taints
            .into_iter()
            .filter(|taint| class_of(taint, self.ctx).is_some_and(DataClass::is_personal))
            .collect()
    }

    fn model_rules(&mut self, sink: &SinkFact) {
        let seen: Vec<&Taint> = sink.taints.iter().chain(&sink.tool_taints).collect();
        let personal = self.personal(seen.iter().copied());
        for model in &sink.models {
            match model {
                ModelRef::Static { provider, model_id } => {
                    self.static_model_rules(sink, provider, model_id, &seen, &personal)
                }
                ModelRef::Dynamic => {
                    self.push(Draft::new(DYNAMIC_MODEL, Some(node_ref(sink))));
                    if !personal.is_empty() {
                        self.push(
                            Draft::new(PERSONAL_DATA_TO_UNREVIEWED_MODEL, Some(node_ref(sink)))
                                .discriminator("dynamic")
                                .sources(sources(personal.iter().copied()))
                                .params(params([("model", "dynamic".to_string())])),
                        );
                    }
                }
            }
        }
        self.injection_rule(sink, &seen);
        let secrets: Vec<&Taint> = sink
            .taints
            .iter()
            .filter(|taint| matches!(taint.source, Source::Secret { .. }))
            .collect();
        if !secrets.is_empty() {
            self.push(
                Draft::new(CREDENTIAL_EXPOSURE, Some(node_ref(sink)))
                    .discriminator("model")
                    .sources(sources(secrets)),
            );
        }
        if sink.in_loop {
            self.push(Draft::new(MODEL_CALL_IN_LOOP, Some(node_ref(sink))));
        }
    }

    fn static_model_rules(
        &mut self,
        sink: &SinkFact,
        provider: &str,
        model_id: &str,
        seen: &[&Taint],
        personal: &[&Taint],
    ) {
        let label = model_label(provider, model_id);
        let registered = self.model_facts(provider, model_id).cloned();
        let external = registered
            .as_ref()
            .map(|facts| facts.provider_hosted)
            .unwrap_or_else(|| !is_local_provider(provider));
        let Some(facts) = registered else {
            if external && !personal.is_empty() {
                self.push(
                    Draft::new(PERSONAL_DATA_TO_UNREVIEWED_MODEL, Some(node_ref(sink)))
                        .discriminator(label.clone())
                        .sources(sources(personal.iter().copied()))
                        .params(params([("model", label.clone())])),
                );
            }
            if external && self.ctx.registry_available {
                self.push(
                    Draft::new(MODEL_NEEDS_REVIEW, Some(node_ref(sink)))
                        .discriminator(label.clone())
                        .params(params([("model", label)])),
                );
            }
            return;
        };
        if facts.approval == ModelApproval::Blocked {
            self.push(
                Draft::new(BLOCKED_MODEL, Some(node_ref(sink)))
                    .discriminator(label.clone())
                    .params(params([("model", label)])),
            );
            return;
        }
        if let Some(allowed) = &facts.allowed_data {
            let ceiling = allowed.iter().max().copied();
            let over: Vec<(&Taint, DataClass)> = seen
                .iter()
                .filter_map(|taint| class_of(taint, self.ctx).map(|class| (*taint, class)))
                .filter(|(_, class)| ceiling.is_none_or(|ceiling| *class > ceiling))
                .collect();
            if let Some(worst) = over.iter().map(|(_, class)| *class).max() {
                self.push(
                    Draft::new(DATA_TO_UNAPPROVED_MODEL, Some(node_ref(sink)))
                        .discriminator(label.clone())
                        .sources(sources(
                            over.iter()
                                .filter(|(_, class)| *class == worst)
                                .map(|(taint, _)| *taint),
                        ))
                        .params(params([
                            ("model", label.clone()),
                            ("class", worst.as_str().to_string()),
                        ])),
                );
            }
        }
        if facts.approval == ModelApproval::NeedsReview && self.ctx.registry_available {
            self.push(
                Draft::new(MODEL_NEEDS_REVIEW, Some(node_ref(sink)))
                    .discriminator(label.clone())
                    .params(params([("model", label)])),
            );
        }
    }

    /// Untrusted content, private data and a way out together let injected instructions leak data.
    fn injection_rule(&mut self, sink: &SinkFact, seen: &[&Taint]) {
        let tools = |effect: NodeEffect| sink.tool_effects.contains(&effect) || has(sink, effect);
        let untrusted: Vec<&Taint> = seen
            .iter()
            .copied()
            .filter(|taint| taint.source.is_untrusted())
            .collect();
        let private: Vec<&Taint> = seen
            .iter()
            .copied()
            .filter(|taint| taint.source.is_private())
            .collect();
        let has_untrusted = !untrusted.is_empty()
            || tools(NodeEffect::UntrustedInput)
            || tools(NodeEffect::ExternalTools);
        let has_private = !private.is_empty() || tools(NodeEffect::ReadsData);
        let leaks_through_tools = tools(NodeEffect::NetworkEgress)
            || tools(NodeEffect::SendsMessage)
            || tools(NodeEffect::ExternalTools)
            || tools(NodeEffect::ControlsSystem);
        let leaks_through_output = self.facts.sinks.iter().any(|other| {
            other.node_id != sink.node_id
                && !other.gated
                && (has(other, NodeEffect::NetworkEgress) || has(other, NodeEffect::SendsMessage))
                && other.taints.iter().any(|taint| {
                    taint.source == Source::ModelOutput && taint.origin == sink.node_id
                })
        });
        if has_untrusted && has_private && (leaks_through_tools || leaks_through_output) {
            let way_out = if leaks_through_tools {
                "tools"
            } else {
                "output"
            };
            self.push(
                Draft::new(PROMPT_INJECTION_EXFILTRATION, Some(node_ref(sink)))
                    .sources(sources(untrusted.into_iter().chain(private)))
                    .params(params([("via", way_out.to_string())])),
            );
        }
    }

    fn action_rules(&mut self, sink: &SinkFact) {
        let steerable: Vec<&Taint> = sink
            .taints
            .iter()
            .filter(|taint| taint.source.is_steerable())
            .collect();
        let egress = has(sink, NodeEffect::NetworkEgress);
        let message = has(sink, NodeEffect::SendsMessage);
        if egress || message {
            let personal: Vec<&Taint> = self
                .personal(&sink.taints)
                .into_iter()
                .filter(|taint| taint.source != Source::Inbound || egress)
                .collect();
            if !personal.is_empty() {
                let severity = if sink.gated {
                    Severity::Medium
                } else {
                    Severity::High
                };
                self.push(
                    Draft::new(PERSONAL_DATA_EGRESS, Some(node_ref(sink)))
                        .severity(severity)
                        .sources(sources(personal)),
                );
            }
        }
        if message {
            let secrets: Vec<&Taint> = sink
                .taints
                .iter()
                .filter(|taint| matches!(taint.source, Source::Secret { .. }))
                .collect();
            if !secrets.is_empty() {
                self.push(
                    Draft::new(CREDENTIAL_EXPOSURE, Some(node_ref(sink)))
                        .discriminator("message")
                        .sources(sources(secrets)),
                );
            }
        }
        if has(sink, NodeEffect::ExecutesCode) && !steerable.is_empty() {
            self.push(
                Draft::new(UNTRUSTED_CODE_EXECUTION, Some(node_ref(sink)))
                    .sources(sources(steerable.iter().copied())),
            );
        }
        if has(sink, NodeEffect::ControlsSystem) && !sink.gated && !steerable.is_empty() {
            self.push(
                Draft::new(UNTRUSTED_SYSTEM_CONTROL, Some(node_ref(sink)))
                    .sources(sources(steerable.iter().copied())),
            );
        }
        let model_output: Vec<&Taint> = sink
            .taints
            .iter()
            .filter(|taint| taint.source == Source::ModelOutput)
            .collect();
        if self.ctx.high_risk && !sink.gated && !model_output.is_empty() {
            self.push(
                Draft::new(OVERSIGHT_MISSING, Some(node_ref(sink))).sources(sources(model_output)),
            );
        }
    }

    fn board_rules(&mut self, uses_ai: bool) {
        if self.ctx.high_risk && uses_ai && self.facts.log_level > LOG_LEVEL_INFO {
            self.push(Draft::new(LOGGING_REDUCED, None));
        }
        let mut unknown: BTreeMap<&str, (&NodeRefFact, u32)> = BTreeMap::new();
        for node in &self.facts.unknown_nodes {
            unknown
                .entry(node.node_name.as_str())
                .and_modify(|(_, count)| *count += 1)
                .or_insert((node, 1));
        }
        for (name, (node, count)) in unknown {
            self.push(
                Draft::new(UNKNOWN_EFFECTS, Some(node.clone()))
                    .discriminator(name)
                    .params(params([("count", count.to_string())])),
            );
        }
        let Some(runs) = self.ctx.runs else {
            return;
        };
        let policy = &self.ctx.policy;
        if runs.runs < policy.min_runs.max(1) {
            return;
        }
        let rate = runs.failures as f64 / runs.runs as f64;
        let failure_severity = if rate >= policy.failure_rate_high {
            Some(Severity::High)
        } else if rate >= policy.failure_rate_medium {
            Some(Severity::Medium)
        } else {
            None
        };
        if let Some(severity) = failure_severity {
            self.push(
                Draft::new(HIGH_FAILURE_RATE, None)
                    .severity(severity)
                    .params(params([
                        ("rate", format!("{:.1}", rate * 100.0)),
                        ("runs", runs.runs.to_string()),
                        ("failures", runs.failures.to_string()),
                    ])),
            );
        }
        if self.facts.interactive
            && let Some(p95) = runs.p95_ms
            && p95 > policy.interactive_p95_ms
        {
            self.push(
                Draft::new(SLOW_INTERACTIVE_RUNS, None)
                    .params(params([("p95Ms", p95.to_string())])),
            );
        }
    }
}

fn profile(facts: &FlowFacts, ctx: &AssessmentContext) -> AssessmentProfile {
    let uses_ai = facts.effects.contains(&NodeEffect::ModelCall);
    let external_models = facts.sinks.iter().any(|sink| {
        sink.models.iter().any(|model| match model {
            ModelRef::Dynamic => true,
            ModelRef::Static { provider, model_id } => ctx
                .models
                .get(&model_key(provider, model_id))
                .map(|facts| facts.provider_hosted)
                .unwrap_or_else(|| !is_local_provider(provider)),
        })
    });
    let personal_data = ctx.personal_data
        || facts.sinks.iter().any(|sink| {
            sink.taints
                .iter()
                .any(|taint| class_of(taint, ctx).is_some_and(DataClass::is_personal))
        });
    let untrusted_input = facts.sources.iter().any(Source::is_untrusted);
    let acts_autonomously = facts.sinks.iter().any(|sink| {
        !sink.gated
            && CONSEQUENTIAL.iter().any(|effect| has(sink, *effect))
            && sink
                .taints
                .iter()
                .any(|taint| taint.source == Source::ModelOutput)
    });
    AssessmentProfile {
        uses_ai,
        external_models: uses_ai && external_models,
        personal_data,
        untrusted_input,
        acts_autonomously,
        effects: facts.effects.clone(),
    }
}

/// Grade a board: rules over its stored facts and the current context.
pub fn assess(facts: &FlowFacts, ctx: &AssessmentContext) -> BoardAssessment {
    let profile = profile(facts, ctx);
    let mut collector = Collector {
        facts,
        ctx,
        findings: Vec::new(),
    };
    for sink in &facts.sinks {
        if has(sink, NodeEffect::ModelCall) {
            collector.model_rules(sink);
        }
        if CONSEQUENTIAL.iter().any(|effect| has(sink, *effect)) {
            collector.action_rules(sink);
        }
    }
    collector.board_rules(profile.uses_ai);

    let mut findings = collector.findings;
    findings.sort_by(|a, b| {
        a.accepted
            .is_some()
            .cmp(&b.accepted.is_some())
            .then(b.severity.cmp(&a.severity))
            .then(a.rule.cmp(&b.rule))
            .then(a.fingerprint.cmp(&b.fingerprint))
    });

    let mut counts = FindingCounts::default();
    let mut worst: BTreeMap<Dimension, Severity> = BTreeMap::new();
    for finding in &findings {
        if finding.accepted.is_some() {
            counts.accepted += 1;
            continue;
        }
        match finding.severity {
            Severity::Blocking => counts.blocking += 1,
            Severity::High => counts.high += 1,
            Severity::Medium => counts.medium += 1,
            Severity::Low => counts.low += 1,
        }
        let entry = worst.entry(finding.dimension).or_insert(finding.severity);
        *entry = (*entry).max(finding.severity);
    }
    let grades: BTreeMap<Dimension, Grade> = Dimension::ALL
        .iter()
        .map(|dimension| (*dimension, Grade::of(worst.get(dimension).copied())))
        .collect();
    let grade = grades.values().copied().max().unwrap_or(Grade::A);

    BoardAssessment {
        grade,
        grades,
        findings,
        counts,
        profile,
        known_nodes: facts
            .node_count
            .saturating_sub(facts.unknown_nodes.len() as u32),
        node_count: facts.node_count,
    }
}
