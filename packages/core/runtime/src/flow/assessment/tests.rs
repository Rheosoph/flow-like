use std::collections::HashMap;

use flow_like_storage::object_store::path::Path;
use flow_like_types::json::json;

use super::*;
use crate::flow::{
    board::{Board, Layer, LayerType},
    node::{FnRefs, Node, NodeEffect},
    pin::{PinType, ValueType},
    variable::{Variable, VariableType},
};

use NodeEffect::{NetworkEgress as NE, SendsMessage as SM};

struct Fixture {
    board: Board,
    catalog: HashMap<String, Node>,
}

impl Fixture {
    fn new() -> Self {
        let mut fixture = Self {
            board: Board::new_detached(Some("board".to_string()), Path::from("unused")),
            catalog: HashMap::new(),
        };
        fixture.define("event_chat", "Events/Chat", None, true);
        fixture.define("read_table", "Data/Database/Search", None, true);
        fixture.define("agent", "AI/Agents", None, true);
        fixture.define("http_post", "Web/API", Some(&[NE]), true);
        fixture.define("send_mail", "Email", Some(&[SM]), true);
        fixture.define("insert_row", "Data/Database/Insert", None, true);
        fixture.define("mask", "Processing/Privacy", None, true);
        fixture.define("approve", "Events/Chat/Interaction", None, true);
        fixture.define("tools", "AI/Agents/Builder", None, false);
        fixture.define("function_entry", "Control", Some(&[]), true);
        fixture.define("for_each", "Control", None, true);
        fixture.define("mystery", "Somewhere/Unmapped", None, true);
        fixture.define("variable_get", "Variable", None, false);
        fixture
    }

    fn define(&mut self, name: &str, category: &str, effects: Option<&[NodeEffect]>, impure: bool) {
        let mut node = Node::new(name, name, name, category);
        if let Some(effects) = effects {
            node.set_effects(effects);
        }
        if impure {
            node.add_input_pin("exec_in", "In", "", VariableType::Execution);
            node.add_output_pin("exec_out", "Out", "", VariableType::Execution);
        }
        node.add_input_pin("in", "In", "", VariableType::String);
        node.add_output_pin("out", "Out", "", VariableType::String);
        self.catalog.insert(name.to_string(), node);
    }

    fn place(&mut self, name: &str) -> String {
        let definition = self.catalog.get(name).expect("defined").clone();
        let mut node = Node::new(name, name, name, &definition.category);
        node.effects = definition.effects.clone();
        for pin in definition.pins.values() {
            match pin.pin_type {
                PinType::Input => {
                    node.add_input_pin(&pin.name, &pin.friendly_name, "", pin.data_type.clone());
                }
                PinType::Output => {
                    node.add_output_pin(&pin.name, &pin.friendly_name, "", pin.data_type.clone());
                }
            }
        }
        let id = node.id.clone();
        self.board.nodes.insert(id.clone(), node);
        id
    }

    fn pin_id(&self, node: &str, name: &str, pin_type: PinType) -> String {
        self.board.nodes[node]
            .pins
            .values()
            .find(|pin| pin.name == name && pin.pin_type == pin_type)
            .expect("pin")
            .id
            .clone()
    }

    fn connect(&mut self, from: &str, out_pin: &str, to: &str, in_pin: &str) {
        let out_id = self.pin_id(from, out_pin, PinType::Output);
        let in_id = self.pin_id(to, in_pin, PinType::Input);
        self.board
            .nodes
            .get_mut(from)
            .unwrap()
            .pins
            .get_mut(&out_id)
            .unwrap()
            .connected_to
            .insert(in_id.clone());
        self.board
            .nodes
            .get_mut(to)
            .unwrap()
            .pins
            .get_mut(&in_id)
            .unwrap()
            .depends_on
            .insert(out_id);
    }

    fn data(&mut self, from: &str, to: &str) {
        self.connect(from, "out", to, "in");
    }

    fn exec(&mut self, from: &str, to: &str) {
        self.connect(from, "exec_out", to, "exec_in");
    }

    fn set_model(&mut self, node: &str, provider: &str, model_id: &str) {
        let pin = self.board.nodes.get_mut(node).unwrap().add_input_pin(
            "model",
            "Model",
            "",
            VariableType::Struct,
        );
        pin.set_default_value(Some(json!({
            "provider": { "provider_name": provider, "model_id": model_id }
        })));
    }

    fn facts(&self) -> FlowFacts {
        extract_flow_facts(&self.board, &self.catalog)
    }
}

fn ctx() -> AssessmentContext {
    AssessmentContext {
        tables: [("customers".to_string(), DataClass::Personal)].into(),
        now: 1_000,
        ..Default::default()
    }
}

fn rules(assessment: &BoardAssessment) -> Vec<&str> {
    assessment
        .findings
        .iter()
        .filter(|finding| finding.accepted.is_none())
        .map(|finding| finding.rule.as_str())
        .collect()
}

/// Chat in → read stored data → agent. Returns (fixture, agent id).
fn chat_agent(provider: &str) -> (Fixture, String) {
    let mut fixture = Fixture::new();
    let event = fixture.place("event_chat");
    fixture.board.nodes.get_mut(&event).unwrap().start = Some(true);
    let read = fixture.place("read_table");
    let agent = fixture.place("agent");
    fixture.set_model(&agent, provider, "model-x");
    fixture.exec(&event, &read);
    fixture.exec(&read, &agent);
    fixture.data(&event, &read);
    fixture.data(&read, &agent);
    (fixture, agent)
}

#[test]
fn ai_on_a_local_model_is_not_a_finding() {
    let (fixture, _) = chat_agent("Ollama");
    let mut context = ctx();
    context.personal_data = true;
    let assessment = assess(&fixture.facts(), &context);
    assert!(rules(&assessment).is_empty(), "{:?}", rules(&assessment));
    assert_eq!(assessment.grade, Grade::A);
    assert!(assessment.profile.uses_ai);
    assert!(!assessment.profile.external_models);
}

#[test]
fn an_approved_model_allowed_personal_data_is_clean() {
    let (fixture, _) = chat_agent("OpenAI");
    let mut context = ctx();
    context.personal_data = true;
    context.registry_available = true;
    context.models.insert(
        model_key("OpenAI", "model-x"),
        ModelFacts {
            approval: ModelApproval::Approved,
            allowed_data: Some(vec![
                DataClass::Public,
                DataClass::Internal,
                DataClass::Personal,
            ]),
            provider_hosted: true,
        },
    );
    let assessment = assess(&fixture.facts(), &context);
    assert!(rules(&assessment).is_empty(), "{:?}", rules(&assessment));
    assert_eq!(assessment.grade, Grade::A);
}

#[test]
fn personal_data_to_an_unregistered_external_model_is_high() {
    let (fixture, _) = chat_agent("OpenAI");
    let mut context = ctx();
    context.personal_data = true;
    context.registry_available = true;
    let assessment = assess(&fixture.facts(), &context);
    let found = rules(&assessment);
    assert!(found.contains(&rules::PERSONAL_DATA_TO_UNREVIEWED_MODEL));
    assert!(found.contains(&rules::MODEL_NEEDS_REVIEW));
    assert_eq!(assessment.grades[&Dimension::Privacy], Grade::D);
}

#[test]
fn data_above_the_allowed_class_blocks() {
    let (mut fixture, agent) = chat_agent("OpenAI");
    let open = fixture.place("read_table");
    let table_pin = fixture.board.nodes.get_mut(&open).unwrap().add_input_pin(
        "name",
        "Name",
        "",
        VariableType::String,
    );
    table_pin.set_default_value(Some(json!("customers")));
    fixture.board.nodes.get_mut(&open).unwrap().name = "open_local_db".to_string();
    fixture.catalog.insert(
        "open_local_db".to_string(),
        fixture.catalog["read_table"].clone(),
    );
    fixture.data(&open, &agent);
    let mut context = ctx();
    context.models.insert(
        model_key("OpenAI", "model-x"),
        ModelFacts {
            approval: ModelApproval::Restricted,
            allowed_data: Some(vec![DataClass::Public, DataClass::Internal]),
            provider_hosted: true,
        },
    );
    let assessment = assess(&fixture.facts(), &context);
    let finding = assessment
        .findings
        .iter()
        .find(|finding| finding.rule == rules::DATA_TO_UNAPPROVED_MODEL)
        .expect("blocking finding");
    assert_eq!(finding.severity, Severity::Blocking);
    assert_eq!(finding.params["class"], "personal");
    assert!(finding.sources.iter().any(|source| source.node_id == open
        && source.source
            == Source::Table {
                name: "customers".into()
            }));
    assert_eq!(assessment.grade, Grade::F);
}

#[test]
fn masking_before_the_model_clears_personal_data() {
    let mut fixture = Fixture::new();
    let read = fixture.place("read_table");
    let mask = fixture.place("mask");
    let agent = fixture.place("agent");
    fixture.set_model(&agent, "OpenAI", "model-x");
    fixture.data(&read, &mask);
    fixture.data(&mask, &agent);
    let mut context = ctx();
    context.personal_data = true;
    let assessment = assess(&fixture.facts(), &context);
    assert!(
        !rules(&assessment).contains(&rules::PERSONAL_DATA_TO_UNREVIEWED_MODEL),
        "{:?}",
        rules(&assessment)
    );
}

#[test]
fn agent_tools_that_send_out_complete_the_lethal_trifecta() {
    let (mut fixture, agent) = chat_agent("Ollama");
    let tools = fixture.place("tools");
    let entry = fixture.place("function_entry");
    let post = fixture.place("http_post");
    fixture.exec(&entry, &post);
    fixture.data(&entry, &post);
    fixture.board.nodes.get_mut(&tools).unwrap().fn_refs = Some(FnRefs {
        fn_refs: vec![entry.clone()],
        can_reference_fns: true,
        can_be_referenced_by_fns: false,
    });
    fixture.data(&tools, &agent);

    let facts = fixture.facts();
    let agent_sink = facts
        .sinks
        .iter()
        .find(|sink| sink.node_id == agent)
        .unwrap();
    assert!(agent_sink.tool_effects.contains(&NE));
    let post_sink = facts
        .sinks
        .iter()
        .find(|sink| sink.node_id == post)
        .unwrap();
    assert!(
        post_sink
            .taints
            .iter()
            .any(|taint| taint.source == Source::ModelOutput && taint.origin == agent),
        "tool input carries the model's output"
    );

    let mut context = ctx();
    context.high_risk = true;
    let assessment = assess(&facts, &context);
    let found = rules(&assessment);
    assert!(
        found.contains(&rules::PROMPT_INJECTION_EXFILTRATION),
        "{found:?}"
    );
    assert!(found.contains(&rules::OVERSIGHT_MISSING), "{found:?}");
}

#[test]
fn tool_providers_lend_their_effects_to_the_agent() {
    let (mut fixture, agent) = chat_agent("Ollama");
    fixture.define(
        "register_mail_tools",
        "AI/Agents/Builder",
        Some(&[NodeEffect::ExternalTools, NodeEffect::ReadsData, SM]),
        false,
    );
    let provider = fixture.place("register_mail_tools");
    fixture.data(&provider, &agent);

    let facts = fixture.facts();
    assert!(facts.sinks.iter().all(|sink| sink.node_id != provider));
    let agent_sink = facts
        .sinks
        .iter()
        .find(|sink| sink.node_id == agent)
        .unwrap();
    assert!(agent_sink.tool_effects.contains(&SM));
    let assessment = assess(&facts, &ctx());
    let found = rules(&assessment);
    assert!(
        found.contains(&rules::PROMPT_INJECTION_EXFILTRATION),
        "{found:?}"
    );
}

#[test]
fn an_agent_that_operates_a_browser_has_a_way_out() {
    let (mut fixture, _) = chat_agent("Ollama");
    fixture.define(
        "computer_agent",
        "Automation/LLM",
        Some(&[
            NodeEffect::ModelCall,
            NodeEffect::ControlsSystem,
            NodeEffect::UntrustedInput,
        ]),
        true,
    );
    let read = fixture
        .board
        .nodes
        .values()
        .find(|node| node.name == "read_table")
        .unwrap()
        .id
        .clone();
    let operator = fixture.place("computer_agent");
    fixture.set_model(&operator, "Ollama", "model-x");
    fixture.exec(&read, &operator);
    fixture.data(&read, &operator);

    let assessment = assess(&fixture.facts(), &ctx());
    let finding = assessment
        .findings
        .iter()
        .find(|finding| {
            finding.rule == rules::PROMPT_INJECTION_EXFILTRATION
                && finding
                    .node
                    .as_ref()
                    .is_some_and(|node| node.node_id == operator)
        })
        .expect("browser agent finding");
    assert_eq!(finding.params["via"], "tools");
}

#[test]
fn an_agent_without_a_way_out_is_not_an_injection_risk() {
    let (fixture, _) = chat_agent("Ollama");
    let assessment = assess(&fixture.facts(), &ctx());
    assert!(!rules(&assessment).contains(&rules::PROMPT_INJECTION_EXFILTRATION));
}

#[test]
fn approval_before_egress_lowers_the_finding() {
    let build = |approved: bool| {
        let mut fixture = Fixture::new();
        let event = fixture.place("event_chat");
        fixture.board.nodes.get_mut(&event).unwrap().start = Some(true);
        let read = fixture.place("read_table");
        let post = fixture.place("http_post");
        fixture.exec(&event, &read);
        if approved {
            let approve = fixture.place("approve");
            fixture.exec(&read, &approve);
            fixture.exec(&approve, &post);
        } else {
            fixture.exec(&read, &post);
        }
        fixture.data(&read, &post);
        let mut context = ctx();
        context.personal_data = true;
        assess(&fixture.facts(), &context)
    };
    let severity = |assessment: &BoardAssessment| {
        assessment
            .findings
            .iter()
            .find(|finding| finding.rule == rules::PERSONAL_DATA_EGRESS)
            .map(|finding| finding.severity)
    };
    assert_eq!(severity(&build(false)), Some(Severity::High));
    assert_eq!(severity(&build(true)), Some(Severity::Medium));
}

#[test]
fn replying_to_the_sender_is_not_personal_egress() {
    let mut fixture = Fixture::new();
    let event = fixture.place("event_chat");
    fixture.board.nodes.get_mut(&event).unwrap().start = Some(true);
    let mail = fixture.place("send_mail");
    fixture.exec(&event, &mail);
    fixture.data(&event, &mail);
    let mut context = ctx();
    context.personal_data = true;
    assert!(!rules(&assess(&fixture.facts(), &context)).contains(&rules::PERSONAL_DATA_EGRESS));
}

#[test]
fn high_risk_needs_a_person_before_model_driven_writes() {
    let build = |approved: bool| {
        let (mut fixture, agent) = chat_agent("Ollama");
        let insert = fixture.place("insert_row");
        if approved {
            let approve = fixture.place("approve");
            fixture.exec(&agent, &approve);
            fixture.exec(&approve, &insert);
        } else {
            fixture.exec(&agent, &insert);
        }
        fixture.data(&agent, &insert);
        let mut context = ctx();
        context.high_risk = true;
        rules(&assess(&fixture.facts(), &context))
            .into_iter()
            .map(str::to_string)
            .collect::<Vec<_>>()
    };
    assert!(build(false).contains(&rules::OVERSIGHT_MISSING.to_string()));
    assert!(!build(true).contains(&rules::OVERSIGHT_MISSING.to_string()));
}

#[test]
fn unknown_nodes_are_findings_not_silence() {
    let mut fixture = Fixture::new();
    fixture.place("mystery");
    fixture.place("mystery");
    let assessment = assess(&fixture.facts(), &ctx());
    let finding = assessment
        .findings
        .iter()
        .find(|finding| finding.rule == rules::UNKNOWN_EFFECTS)
        .expect("unknown finding");
    assert_eq!(finding.params["count"], "2");
    assert_eq!(assessment.known_nodes, 0);
}

#[test]
fn accepted_findings_leave_the_grade() {
    let (fixture, _) = chat_agent("OpenAI");
    let facts = fixture.facts();
    let mut context = ctx();
    context.personal_data = true;
    let first = assess(&facts, &context);
    let finding = first
        .findings
        .iter()
        .find(|finding| finding.rule == rules::PERSONAL_DATA_TO_UNREVIEWED_MODEL)
        .unwrap();
    context.acceptances.push(Acceptance {
        fingerprint: finding.fingerprint.clone(),
        kind: AcceptanceKind::AcceptedRisk,
        expires_at: Some(2_000),
    });
    let accepted = assess(&facts, &context);
    assert_eq!(accepted.grades[&Dimension::Privacy], Grade::A);
    assert_eq!(accepted.counts.accepted, 1);

    context.now = 3_000;
    let expired = assess(&facts, &context);
    assert_eq!(expired.grades[&Dimension::Privacy], Grade::D);
}

#[test]
fn policy_can_switch_a_rule_off_or_change_its_severity() {
    let (fixture, _) = chat_agent("OpenAI");
    let facts = fixture.facts();
    let mut context = ctx();
    context.personal_data = true;
    context.policy.rules.insert(
        rules::PERSONAL_DATA_TO_UNREVIEWED_MODEL.to_string(),
        RuleOverride {
            enabled: true,
            severity: Some(Severity::Low),
        },
    );
    assert_eq!(
        assess(&facts, &context).grades[&Dimension::Privacy],
        Grade::B
    );
    context.policy.rules.insert(
        rules::PERSONAL_DATA_TO_UNREVIEWED_MODEL.to_string(),
        RuleOverride {
            enabled: false,
            severity: None,
        },
    );
    assert_eq!(
        assess(&facts, &context).grades[&Dimension::Privacy],
        Grade::A
    );
}

#[test]
fn run_history_drives_reliability_and_performance() {
    let (fixture, _) = chat_agent("Ollama");
    let mut context = ctx();
    context.runs = Some(RunStats {
        runs: 100,
        failures: 25,
        p95_ms: Some(90_000),
    });
    let assessment = assess(&fixture.facts(), &context);
    assert_eq!(assessment.grades[&Dimension::Reliability], Grade::D);
    assert_eq!(assessment.grades[&Dimension::Performance], Grade::C);

    context.runs = Some(RunStats {
        runs: 5,
        failures: 5,
        p95_ms: Some(90_000),
    });
    let few = assess(&fixture.facts(), &context);
    assert_eq!(few.grades[&Dimension::Reliability], Grade::A);
}

#[test]
fn a_model_call_inside_a_loop_costs() {
    let mut fixture = Fixture::new();
    let each = fixture.place("for_each");
    fixture.board.nodes.get_mut(&each).unwrap().name = "control_for_each".to_string();
    let agent = fixture.place("agent");
    fixture.set_model(&agent, "Ollama", "m");
    fixture.exec(&each, &agent);
    let assessment = assess(&fixture.facts(), &ctx());
    assert!(rules(&assessment).contains(&rules::MODEL_CALL_IN_LOOP));
}

#[test]
fn secrets_sent_to_a_model_are_credential_exposure() {
    let mut fixture = Fixture::new();
    let mut variable = Variable::new("api_key", VariableType::String, ValueType::Normal);
    variable.secret = true;
    let variable_id = variable.id.clone();
    fixture
        .board
        .variables
        .insert(variable_id.clone(), variable);
    let get = fixture.place("variable_get");
    let pin = fixture.board.nodes.get_mut(&get).unwrap().add_input_pin(
        "var_ref",
        "Var",
        "",
        VariableType::String,
    );
    pin.set_default_value(Some(json!(variable_id)));
    let agent = fixture.place("agent");
    fixture.set_model(&agent, "Ollama", "m");
    fixture.data(&get, &agent);
    let assessment = assess(&fixture.facts(), &ctx());
    assert!(rules(&assessment).contains(&rules::CREDENTIAL_EXPOSURE));
}

#[test]
fn fingerprints_survive_unrelated_edits() {
    let (mut fixture, _) = chat_agent("OpenAI");
    let mut context = ctx();
    context.personal_data = true;
    let before: Vec<String> = assess(&fixture.facts(), &context)
        .findings
        .into_iter()
        .map(|finding| finding.fingerprint)
        .collect();
    fixture.place("mask");
    let after: Vec<String> = assess(&fixture.facts(), &context)
        .findings
        .into_iter()
        .map(|finding| finding.fingerprint)
        .collect();
    assert_eq!(before, after);
}

#[test]
fn facts_round_trip_through_json() {
    let (fixture, _) = chat_agent("OpenAI");
    let facts = fixture.facts();
    let json = flow_like_types::json::to_string(&facts).unwrap();
    let back: FlowFacts = flow_like_types::json::from_str(&json).unwrap();
    assert_eq!(facts, back);
}

impl Fixture {
    fn entry(&self, node: &str) -> EntryEffects {
        entry_effects(&self.board, &self.catalog, node).expect("entry on the board")
    }

    fn define_call(&mut self, name: &str, pin: &str) {
        self.define(name, "Control/Call", Some(&[]), true);
        self.catalog
            .get_mut(name)
            .unwrap()
            .add_input_pin(pin, pin, "", VariableType::String);
    }

    fn set_literal(&mut self, node: &str, pin: &str, value: &str) {
        self.board
            .nodes
            .get_mut(node)
            .unwrap()
            .pins
            .values_mut()
            .find(|candidate| candidate.name == pin)
            .expect("pin")
            .set_default_value(Some(json!(value)));
    }
}

#[test]
fn a_run_that_reads_and_asks_a_model_only_reads() {
    let (fixture, _) = chat_agent("OpenAI");
    let event = fixture
        .board
        .nodes
        .values()
        .find(|node| node.name == "event_chat")
        .unwrap()
        .id
        .clone();
    let found = fixture.entry(&event);
    assert!(found.reads_only(), "{found:?}");
    assert!(found.effects.contains(&NodeEffect::ModelCall));
}

#[test]
fn only_what_the_entry_reaches_counts() {
    let mut fixture = Fixture::new();
    let lookup = fixture.place("event_chat");
    let read = fixture.place("read_table");
    fixture.exec(&lookup, &read);
    let update = fixture.place("event_chat");
    let insert = fixture.place("insert_row");
    fixture.exec(&update, &insert);

    assert!(fixture.entry(&lookup).reads_only());
    let writes = fixture.entry(&update);
    assert!(!writes.reads_only());
    assert!(writes.effects.contains(&NodeEffect::WritesData));
    assert!(entry_effects(&fixture.board, &fixture.catalog, "not-on-the-board").is_none());
}

#[test]
fn a_value_the_path_reads_counts_without_its_successors() {
    let mut fixture = Fixture::new();
    let other = fixture.place("event_chat");
    let read = fixture.place("read_table");
    let send = fixture.place("send_mail");
    fixture.exec(&other, &read);
    fixture.exec(&read, &send);
    let entry = fixture.place("event_chat");
    let agent = fixture.place("agent");
    fixture.exec(&entry, &agent);
    fixture.data(&read, &agent);

    let found = fixture.entry(&entry);
    assert!(found.reads_only(), "{found:?}");
    assert!(found.effects.contains(&NodeEffect::ReadsData));
}

#[test]
fn tools_an_agent_may_call_count() {
    let mut fixture = Fixture::new();
    let event = fixture.place("event_chat");
    let agent = fixture.place("agent");
    let tools = fixture.place("tools");
    let function = fixture.place("function_entry");
    let send = fixture.place("send_mail");
    fixture.exec(&event, &agent);
    fixture.data(&tools, &agent);
    fixture.exec(&function, &send);
    fixture.board.nodes.get_mut(&tools).unwrap().fn_refs = Some(FnRefs {
        fn_refs: vec![function.clone()],
        can_reference_fns: true,
        can_be_referenced_by_fns: false,
    });

    let found = fixture.entry(&event);
    assert!(!found.reads_only());
    assert!(found.effects.contains(&NodeEffect::SendsMessage));
    assert!(
        fixture
            .entry(&function)
            .effects
            .contains(&NodeEffect::SendsMessage)
    );
}

#[test]
fn unknown_effects_and_hand_offs_are_never_reads() {
    let mut fixture = Fixture::new();
    fixture.define("ask_bot", "Bots", None, true);
    let first = fixture.place("event_chat");
    let mystery = fixture.place("mystery");
    fixture.exec(&first, &mystery);
    let second = fixture.place("event_chat");
    let ask = fixture.place("ask_bot");
    fixture.exec(&second, &ask);

    for (entry, culprit) in [(first, mystery), (second, ask)] {
        let found = fixture.entry(&entry);
        assert!(!found.reads_only());
        assert_eq!(found.unknown.len(), 1);
        assert_eq!(found.unknown[0].node_id, culprit);
    }
}

#[test]
fn a_call_reference_runs_its_target_and_an_unnamed_one_is_unknown() {
    let mut fixture = Fixture::new();
    fixture.define_call("control_call_reference", "fn_ref");
    let event = fixture.place("event_chat");
    let call = fixture.place("control_call_reference");
    fixture.exec(&event, &call);
    assert_eq!(fixture.entry(&event).unknown.len(), 1);

    let function = fixture.place("function_entry");
    let insert = fixture.place("insert_row");
    fixture.exec(&function, &insert);
    fixture.set_literal(&call, "fn_ref", &function);
    let found = fixture.entry(&event);
    assert!(found.unknown.is_empty(), "{found:?}");
    assert!(found.effects.contains(&NodeEffect::WritesData));
}

#[test]
fn a_called_function_layer_counts_every_node_in_it() {
    let mut fixture = Fixture::new();
    fixture.define_call("control_call_function", "function_layer_id");
    let event = fixture.place("event_chat");
    let call = fixture.place("control_call_function");
    fixture.exec(&event, &call);
    fixture.set_literal(&call, "function_layer_id", "function");
    fixture.board.layers.insert(
        "function".into(),
        Layer::new("function".into(), "Lookup".into(), LayerType::Function),
    );
    let mut nested = Layer::new("nested".into(), "Inner".into(), LayerType::Collapsed);
    nested.parent_id = Some("function".into());
    fixture.board.layers.insert("nested".into(), nested);
    let read = fixture.place("read_table");
    fixture.board.nodes.get_mut(&read).unwrap().layer = Some("nested".into());
    assert!(fixture.entry(&event).reads_only());

    let insert = fixture.place("insert_row");
    fixture.board.nodes.get_mut(&insert).unwrap().layer = Some("function".into());
    assert!(
        fixture
            .entry(&event)
            .effects
            .contains(&NodeEffect::WritesData)
    );

    fixture.set_literal(&call, "function_layer_id", "nested");
    assert!(!fixture.entry(&event).unknown.is_empty());
}
