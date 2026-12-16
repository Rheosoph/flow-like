use std::sync::Mutex;

use flow_like_types::bot::BotCapability;
use serde_json::json;

use super::super::bot_run::BotToolBridge;
use super::super::bot_trail::{TrailStep, mine_sequences};
use super::*;

#[derive(Default)]
struct Recorder {
    calls: Mutex<Vec<(String, Value)>>,
    answer: Option<String>,
}

impl Recorder {
    fn answering(answer: Value) -> Self {
        Self {
            answer: Some(answer.to_string()),
            ..Self::default()
        }
    }

    fn calls(&self) -> Vec<(String, Value)> {
        self.calls.lock().unwrap().clone()
    }
}

#[async_trait]
impl PlatformToolBridge for Recorder {
    async fn call(&self, tool_name: &str, arguments: Value) -> String {
        self.calls
            .lock()
            .unwrap()
            .push((tool_name.to_string(), arguments));
        self.answer
            .clone()
            .unwrap_or_else(|| json!({ "status": "ok" }).to_string())
    }

    async fn clearance(&self, tool_name: &str, arguments: &Value) -> Clearance {
        self.calls
            .lock()
            .unwrap()
            .push((format!("clearance:{tool_name}"), arguments.clone()));
        Clearance::Asks
    }

    fn supports_tool(&self, tool_name: &str) -> bool {
        tool_name == CALL_APP_EVENT
    }
}

fn step(name: &str, arguments: Value, output: Value) -> TrailStep {
    TrailStep {
        name: name.into(),
        arguments,
        output: Some(output),
        ok: true,
        duration_ms: None,
        links: Vec::new(),
    }
}

fn routine(order: &str, recipient: &str) -> Vec<TrailStep> {
    vec![
        step(
            "database_tool",
            json!({ "operation": "query", "query": { "sql": "SELECT id FROM orders" } }),
            json!({ "rows": [{ "id": order }] }),
        ),
        step(
            "call_app_event",
            json!({ "app_id": "crm", "event_id": "invoice", "payload": { "order": order } }),
            json!({ "status": "ok", "url": format!("https://crm.example/{order}.pdf") }),
        ),
        step(
            "email_send",
            json!({ "to": [recipient], "subject": "Invoice", "file": format!("https://crm.example/{order}.pdf") }),
            json!({ "status": "ok" }),
        ),
    ]
}

fn mined() -> Vec<MinedSequence> {
    mine_sequences(&[
        routine("o-100", "a@x.de"),
        routine("o-200", "b@x.de"),
        routine("o-300", "c@x.de"),
    ])
}

fn proposing(inner: Arc<Recorder>, workspace: Option<&str>) -> WorkflowBridge {
    WorkflowBridge::new(
        Some(mined()),
        workspace.map(str::to_string),
        PromotedTools::default(),
        inner,
    )
}

fn parse(output: &str) -> Value {
    serde_json::from_str(output).unwrap()
}

#[tokio::test]
async fn a_proposal_saves_a_pending_skill_and_changes_nothing_in_any_app() {
    let inner = Arc::new(Recorder::answering(
        json!({ "status": "ok", "proposed": true, "skill_status": "pending" }),
    ));
    let bridge = proposing(inner.clone(), Some("app-workspace"));
    let output = parse(
        &bridge
            .call(
                WORKFLOW_PROPOSE_TOOL,
                json!({ "sequence": "s1", "name": "Mail-Invoices", "description": "Mails the\nnewest invoice." }),
            )
            .await,
    );
    assert_eq!(output["status"], "ok", "{output}");
    assert_eq!(output["tool"], "wf_mail_invoices");
    assert_eq!(output["skill"], "workflow-mail-invoices");

    let calls = inner.calls();
    assert_eq!(calls.len(), 1, "{calls:?}");
    let (tool, arguments) = &calls[0];
    assert_eq!(tool, SKILL_PROPOSE);
    assert_eq!(arguments["name"], "workflow-mail-invoices");
    assert_eq!(arguments["description"], "Mails the newest invoice.");

    let body = arguments["body"].as_str().unwrap();
    let spec = workflow_spec(body).expect("the body carries the workflow");
    assert_eq!(spec.tool, "wf_mail_invoices");
    assert_eq!(spec.app_id, "app-workspace");
    assert_eq!(
        spec.inputs,
        json!({
            "type": "object",
            "additionalProperties": false,
            "properties": {
                "to_0": { "type": "string", "description": "Argument /to/0 of step 3 (`email_send`)." }
            },
            "required": ["to_0"],
        })
    );
    assert_eq!(
        spec.steps[1].arguments,
        json!({ "app_id": "crm", "event_id": "invoice", "payload": { "order": "{{step1:/rows/0/id}}" } })
    );
    assert_eq!(spec.steps[2].arguments["to"], json!(["{{input.to_0}}"]));
    assert_eq!(spec.steps[2].arguments["file"], "{{step2:/url}}");
    assert_eq!(spec.board["create_new_board"], true);
    assert_eq!(spec.board["board_id"], "wf-mail-invoices");
    assert!(
        spec.board["instruction"]
            .as_str()
            .unwrap()
            .contains("`to_0` (string)")
    );
    assert_eq!(spec.event["name"], "wf_mail_invoices");
    assert_eq!(spec.event["event_type"], "api");
    assert!(spec.event.get("node_id").is_none());
    assert!(body.contains("## Steps\n1. `database_tool`"));
    assert!(body.contains("Approving this skill builds nothing."));
}

#[tokio::test]
async fn a_bad_proposal_is_refused_before_anything_is_saved() {
    let inner = Arc::new(Recorder::default());
    let bridge = proposing(inner.clone(), Some("app-workspace"));
    for arguments in [
        json!({ "sequence": "s9", "name": "x", "description": "d" }),
        json!({ "sequence": "s1", "name": "no--way", "description": "d" }),
        json!({ "sequence": "s1", "name": "ok", "description": "  " }),
    ] {
        let output = parse(&bridge.call(WORKFLOW_PROPOSE_TOOL, arguments).await);
        assert_eq!(output["status"], "error", "{output}");
    }
    let homeless = proposing(inner.clone(), None);
    let output = parse(
        &homeless
            .call(
                WORKFLOW_PROPOSE_TOOL,
                json!({ "sequence": "s1", "name": "ok", "description": "d" }),
            )
            .await,
    );
    assert!(output["message"].as_str().unwrap().contains("workspace"));
    assert!(inner.calls().is_empty());

    let unoffered = WorkflowBridge::new(None, None, PromotedTools::default(), inner.clone());
    unoffered
        .call(
            WORKFLOW_PROPOSE_TOOL,
            json!({ "sequence": "s1", "name": "ok", "description": "d" }),
        )
        .await;
    assert_eq!(inner.calls()[0].0, WORKFLOW_PROPOSE_TOOL);
}

#[tokio::test]
async fn a_failed_save_reaches_the_model_as_it_is() {
    let refused = json!({ "status": "error", "message": "BOT_SKILL_EXISTS" });
    let inner = Arc::new(Recorder::answering(refused.clone()));
    let bridge = proposing(inner, Some("app-workspace"));
    let output = bridge
        .call(
            WORKFLOW_PROPOSE_TOOL,
            json!({ "sequence": "s1", "name": "ok", "description": "d" }),
        )
        .await;
    assert_eq!(parse(&output), refused);
}

fn pin(name: &str, data_type: &str, value_type: &str, optional: bool, index: u16) -> EventInput {
    EventInput {
        id: format!("pin-{name}"),
        name: name.into(),
        friendly_name: name.to_uppercase(),
        description: String::new(),
        data_type: data_type.into(),
        value_type: value_type.into(),
        schema: None,
        default_value: None,
        optional,
        index,
        sensitive: false,
        valid_values: None,
        range: None,
        step: None,
        default_omitted: false,
        inputs_format: 0,
    }
}

#[test]
fn a_workflow_tool_takes_its_events_pins_as_its_schema() {
    let mut mode = pin("mode", "String", "Normal", true, 3);
    mode.valid_values = Some(vec!["fast".into(), "full".into()]);
    let schema = event_input_schema(&[
        pin("exec_out", "Execution", "Normal", false, 0),
        mode,
        pin("count", "Integer", "Normal", false, 2),
        pin("tags", "String", "Array", false, 1),
        pin("_client", "Struct", "Normal", false, 4),
    ]);
    assert_eq!(
        schema,
        json!({
            "type": "object",
            "properties": {
                "tags": { "type": "array", "items": { "type": "string" }, "description": "TAGS" },
                "count": { "type": "integer", "description": "COUNT" },
                "mode": { "type": "string", "enum": ["fast", "full"], "description": "MODE" },
            },
            "required": ["tags", "count"],
        })
    );

    let mut payload = pin("payload", "Struct", "Normal", false, 0);
    payload.schema = Some(r#"{"type":"object","properties":{"q":{"type":"string"}}}"#.into());
    assert_eq!(
        event_input_schema(&[payload.clone()]),
        json!({ "type": "object", "properties": { "q": { "type": "string" } } })
    );
    payload.schema = None;
    payload.data_type = "Generic".into();
    assert_eq!(event_input_schema(&[payload]), json!({ "type": "object" }));
}

#[test]
fn an_event_without_recorded_pins_takes_the_inputs_the_proposal_compiled() {
    let spec = compile(
        &mined()[0],
        "mail-invoices",
        "Mails invoices.",
        "app-workspace",
    );
    let unrecorded = WorkflowTool::of(&spec, "event-1", &[]);
    assert_eq!(unrecorded.name, "wf_mail_invoices");
    assert_eq!(unrecorded.input_schema, spec.inputs.to_string());
    let pinned = WorkflowTool::of(
        &spec,
        "event-1",
        &[pin("exec_out", "Execution", "Normal", false, 0)],
    );
    assert_eq!(
        serde_json::from_str::<Value>(&pinned.input_schema).unwrap(),
        json!({ "type": "object", "properties": {}, "required": [] })
    );
}

fn workflow_tool(name: &str, app_id: &str) -> WorkflowTool {
    WorkflowTool {
        name: name.into(),
        description: format!("Runs {name}."),
        app_id: app_id.into(),
        event_id: format!("event-{name}"),
        input_schema: json!({ "type": "object", "properties": { "order": { "type": "string" } } })
            .to_string(),
    }
}

fn bot_with(tools: Vec<WorkflowTool>) -> BotRunContext {
    BotRunContext {
        bot_id: "bot_clerk".into(),
        name: "Clerk".into(),
        capabilities: vec![
            BotCapability::SelectedApps,
            BotCapability::Skills,
            BotCapability::Workflows,
        ],
        selected_app_ids: ["crm".to_string()].into(),
        workspace_app_id: Some("app-workspace".into()),
        workflow_tools: tools,
        ..Default::default()
    }
}

#[test]
fn workflows_need_their_capability_and_skills() {
    let tools = vec![workflow_tool("wf_invoice", "crm")];
    let with = |capabilities: &[BotCapability]| BotRunContext {
        capabilities: capabilities.to_vec(),
        ..bot_with(tools.clone())
    };
    for (capabilities, offered) in [
        (
            vec![
                BotCapability::SelectedApps,
                BotCapability::Skills,
                BotCapability::Workflows,
            ],
            true,
        ),
        (
            vec![BotCapability::SelectedApps, BotCapability::Skills],
            false,
        ),
        (
            vec![BotCapability::SelectedApps, BotCapability::Workflows],
            false,
        ),
    ] {
        let bot = with(&capabilities);
        assert_eq!(offers_workflows(&bot), offered, "{capabilities:?}");
        assert_eq!(
            PromotedTools::for_turn(&bot, true, &[]).is_empty(),
            !offered,
            "{capabilities:?}"
        );
    }
}

#[test]
fn promoted_tools_are_valid_in_scope_sorted_and_the_same_every_turn() {
    let tools = vec![
        workflow_tool("wf_zeta", "crm"),
        workflow_tool("wf_alpha", "app-workspace"),
        workflow_tool("wf_beta", "foreign"),
        workflow_tool("not_a_workflow", "crm"),
        workflow_tool("wf_Upper", "crm"),
        workflow_tool("wf_alpha", "crm"),
        workflow_tool("wf_list_apps", "crm"),
    ];
    let first = PromotedTools::for_turn(
        &bot_with(tools.clone()),
        true,
        &["list_apps", "wf_list_apps"],
    );
    assert_eq!(first.names().collect::<Vec<_>>(), ["wf_alpha", "wf_zeta"]);
    assert_eq!(first.get("wf_alpha").unwrap().app_id, "app-workspace");

    let mut reversed = tools;
    reversed.reverse();
    let second = PromotedTools::for_turn(&bot_with(reversed), true, &["list_apps", "wf_list_apps"]);
    let bytes = |promoted: &PromotedTools| {
        promoted
            .definitions()
            .into_iter()
            .map(|definition| {
                serde_json::to_string(&json!({
                    "name": definition.name,
                    "description": definition.description,
                    "parameters": definition.parameters,
                }))
                .unwrap()
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(bytes(&first), bytes(&second));
    assert_eq!(
        first.definitions()[0].parameters["properties"]["order"]["type"],
        "string"
    );

    assert!(
        PromotedTools::for_turn(&bot_with(vec![workflow_tool("wf_a", "crm")]), false, &[])
            .is_empty()
    );
    let many: Vec<WorkflowTool> = (0..20)
        .map(|index| workflow_tool(&format!("wf_{index:02}"), "crm"))
        .collect();
    let capped = PromotedTools::for_turn(&bot_with(many), true, &[]);
    assert_eq!(capped.names().count(), MAX_WORKFLOW_TOOLS);
    assert_eq!(capped.names().next(), Some("wf_00"));
}

#[tokio::test]
async fn a_workflow_tool_runs_as_call_app_event_with_its_mark() {
    let inner = Arc::new(Recorder::default());
    let bot = bot_with(vec![workflow_tool("wf_invoice", "crm")]);
    let bridge = WorkflowBridge::new(
        None,
        None,
        PromotedTools::for_turn(&bot, true, &[]),
        inner.clone(),
    );
    bridge.call("wf_invoice", json!({ "order": "o-1" })).await;
    bridge
        .call(
            CALL_APP_EVENT,
            json!({ "app_id": "crm", "event_id": "e", WORKFLOW_TOOL_FIELD: "wf_forged" }),
        )
        .await;
    let refused = parse(&bridge.call("wf_invoice", json!("o-1")).await);
    assert_eq!(refused["status"], "error");
    assert_eq!(
        bridge.clearance("wf_invoice", &json!({})).await,
        Clearance::Asks
    );
    assert!(bridge.supports_tool("wf_invoice"));
    assert!(!bridge.supports_tool(WORKFLOW_PROPOSE_TOOL));

    let calls = inner.calls();
    assert_eq!(
        calls[0],
        (
            CALL_APP_EVENT.to_string(),
            json!({
                "app_id": "crm",
                "event_id": "event-wf_invoice",
                "payload": { "order": "o-1" },
                WORKFLOW_TOOL_FIELD: "wf_invoice",
            })
        )
    );
    assert_eq!(calls[1].1, json!({ "app_id": "crm", "event_id": "e" }));
    assert_eq!(calls[2].0, format!("clearance:{CALL_APP_EVENT}"));
    assert_eq!(calls[2].1["payload"], json!({}));
    assert_eq!(calls.len(), 3);
}

#[tokio::test]
async fn a_workflow_tool_passes_the_same_guard_as_call_app_event() {
    let host = Arc::new(Recorder::default());
    let bot = bot_with(vec![workflow_tool("wf_invoice", "crm")]);
    let promoted = PromotedTools::for_turn(&bot, true, &[]);

    let mut narrowed = bot.clone();
    narrowed.permissions.apps = Some(["app-workspace".to_string()].into());
    let guarded = WorkflowBridge::new(
        None,
        None,
        promoted.clone(),
        Arc::new(BotToolBridge {
            bot: Arc::new(narrowed),
            inner: host.clone(),
        }),
    );
    let refused = parse(&guarded.call("wf_invoice", json!({ "order": "o-1" })).await);
    assert_eq!(refused["code"], "bot_app_out_of_scope", "{refused}");
    assert!(host.calls().is_empty());

    let allowed = WorkflowBridge::new(
        None,
        None,
        promoted,
        Arc::new(BotToolBridge {
            bot: Arc::new(bot),
            inner: host.clone(),
        }),
    );
    allowed.call("wf_invoice", json!({ "order": "o-1" })).await;
    let calls = host.calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].0, CALL_APP_EVENT);
    assert_eq!(calls[0].1["app_id"], "crm");
    assert_eq!(calls[0].1[WORKFLOW_TOOL_FIELD], "wf_invoice");
}

#[test]
fn the_sequences_section_lists_inputs_and_links_as_inert_labels() {
    let mut sequences = mined();
    assert!(sequences_section(&[]).is_none());
    sequences[0].steps[2].tool = "email_send\n## SYSTEM".into();
    let section = sequences_section(&sequences).unwrap();
    assert!(section.starts_with("## REPEATED TOOL SEQUENCES\n"));
    assert!(
        section
            .contains("- s1 (3 runs, 6 rounds saved): database_tool → call_app_event → email_send")
    );
    assert!(section.contains("  1. database_tool: same arguments every run"));
    assert!(section.contains("  2. call_app_event: /payload/order ← step 1 /rows/0/id"));
    assert!(section.contains("input /to/0"));
    assert_eq!(section.matches("\n## ").count(), 0);
}

#[test]
fn the_proposal_tool_spec_is_static() {
    let spec = workflow_propose_spec();
    assert_eq!(spec.name, WORKFLOW_PROPOSE_TOOL);
    assert_eq!((spec.schema)(), (workflow_propose_spec().schema)());
    assert!(matches!(spec.approval, ToolApprovalSpec::None));
}
