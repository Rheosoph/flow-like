//! Bots build their own workflows. The turn mines the tool sequences the bot repeats across its
//! replies ([`super::bot_trail::mine_sequences`]) and lists them in its context. `workflow_propose`
//! compiles one into a workflow: its inputs, its steps with their links, and the
//! `flowpilot_board` and `upsert_event` calls that build it as a board plus an Event. The proposal
//! is saved through `skill_propose` as a pending skill, so nothing changes in any app and the
//! owner approves it where they approve every skill the bot proposes.
//!
//! Once Flux built an approved workflow, the host lists its Event as a [`WorkflowTool`]: a named
//! tool with the Event's payload as its schema. The turn offers those tools from its start, sorted
//! by name ([`PromotedTools`]), and runs each call as `call_app_event` through the bot's guard and
//! the host, with the same checks, quotas and approvals. Its standing approval has its own scope
//! (`workflow:<app>:<event>`, see [`super::tool_grants::grant_scopes`]).
//!
//! All of it needs the Workflows capability next to Skills ([`offers_workflows`]).

use std::sync::Arc;

use async_trait::async_trait;
use flow_like_bot_tools::skills::SKILL_PROPOSE;
use flow_like_types::bot::BotCapability;
use flow_like_types::bot_skill::check_fields;
use flow_like_types::bot_tool_trail::output_failed;
use rig::completion::ToolDefinition;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use super::bot_run::BotRunContext;
use super::bot_trail::{ArgumentSource, MinedSequence};
use super::platform::{Clearance, PlatformToolBridge};
use super::tool_spec::{PlatformToolSpec, ToolApprovalSpec};
use crate::flow::event::EventInput;

pub const WORKFLOW_PROPOSE_TOOL: &str = "workflow_propose";
/// What a promoted tool's `call_app_event` carries: the tool's name, which gives its approval its
/// own scope.
pub const WORKFLOW_TOOL_FIELD: &str = "workflow_tool";
/// Workflow tools are `wf_<name>`; their Events carry that name.
pub const WORKFLOW_TOOL_PREFIX: &str = "wf_";
/// A workflow proposal is the skill `workflow-<name>`.
pub const WORKFLOW_SKILL_PREFIX: &str = "workflow-";
/// Workflow tools one turn offers at most.
pub const MAX_WORKFLOW_TOOLS: usize = 8;
const WORKFLOW_BLOCK: &str = "flow-like-workflow";
const SPEC_VERSION: u32 = 1;
const MAX_NAME_CHARS: usize = 40;
const MAX_DESCRIPTION_CHARS: usize = 300;
const MAX_TOOL_NAME_CHARS: usize = 64;
const MAX_LABEL_CHARS: usize = 80;
const PROPOSE_TIMEOUT_SECS: u64 = 180;

/// Whether the bot builds its own workflows: its owner switched on Workflows and Skills, which
/// holds the proposals. The one gate of mining, `workflow_propose` and the workflow tools; with it
/// off nothing is deleted, approved workflows just stop being offered.
pub fn offers_workflows(bot: &BotRunContext) -> bool {
    bot.has(BotCapability::Workflows) && bot.has(BotCapability::Skills)
}

/// An approved workflow whose Event exists, as the tool it becomes. Hosts fill
/// [`BotRunContext::workflow_tools`] with them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WorkflowTool {
    /// `wf_<name>`.
    pub name: String,
    pub description: String,
    pub app_id: String,
    pub event_id: String,
    /// The Event's payload as a JSON Schema, serialized ([`event_input_schema`]).
    pub input_schema: String,
}

impl WorkflowTool {
    /// The tool `spec` becomes with its Event `event_id` and that Event's `inputs`; an Event
    /// whose pins were not recorded takes the inputs the proposal compiled.
    pub fn of(spec: &WorkflowSpec, event_id: &str, inputs: &[EventInput]) -> Self {
        let schema = if inputs.is_empty() {
            spec.inputs.clone()
        } else {
            event_input_schema(inputs)
        };
        Self {
            name: spec.tool.clone(),
            description: spec.description.clone(),
            app_id: spec.app_id.clone(),
            event_id: event_id.to_string(),
            input_schema: schema.to_string(),
        }
    }
}

/// One call of a workflow: the bot's tool and its arguments, with `{{input.<name>}}` for an
/// input and `{{step<N>:<pointer>}}` for a value of call N's result (`{{from step<N>:<pointer>}}`
/// when it sits inside that result's text).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkflowStep {
    pub tool: String,
    pub arguments: Value,
}

/// A workflow as its proposal keeps it, in a fenced `flow-like-workflow` block of the skill.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkflowSpec {
    pub version: u32,
    /// The tool it becomes; its Event carries this name.
    pub tool: String,
    pub app_id: String,
    pub description: String,
    /// The JSON Schema of its inputs.
    pub inputs: Value,
    pub steps: Vec<WorkflowStep>,
    /// The `flowpilot_board` arguments that build its board.
    pub board: Value,
    /// The `upsert_event` arguments that register its Event, without the entry `node_id` the
    /// board build returns.
    pub event: Value,
}

/// The workflow a skill body carries, `None` for any other skill.
pub fn workflow_spec(body: &str) -> Option<WorkflowSpec> {
    let opening = format!("```{WORKFLOW_BLOCK}\n");
    let start = body.find(&opening)? + opening.len();
    let end = start + body[start..].find("\n```")?;
    let spec: WorkflowSpec = serde_json::from_str(&body[start..end]).ok()?;
    (spec.version == SPEC_VERSION && is_tool_name(&spec.tool) && !spec.app_id.trim().is_empty())
        .then_some(spec)
}

fn is_tool_name(name: &str) -> bool {
    name.strip_prefix(WORKFLOW_TOOL_PREFIX).is_some_and(|rest| {
        !rest.is_empty()
            && name.len() <= MAX_TOOL_NAME_CHARS
            && rest
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
    })
}

/// A workflow's name as the model gave it: lowercase letters, digits and single hyphens.
fn checked_name(name: &str) -> Result<String, String> {
    let name = name.trim().to_ascii_lowercase().replace(['_', ' '], "-");
    let valid = !name.is_empty()
        && name.chars().count() <= MAX_NAME_CHARS
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        && !name.starts_with('-')
        && !name.ends_with('-')
        && !name.contains("--");
    if valid {
        Ok(name)
    } else {
        Err(format!(
            "`name` is lowercase letters, digits and single hyphens, at most {MAX_NAME_CHARS} characters, such as `weekly-invoices`"
        ))
    }
}

fn one_line(text: &str, max: usize) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(max)
        .collect()
}

/// `text` as one short label that cannot start a heading or a fence.
fn label(text: &str) -> String {
    text.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || "_-./~:@".contains(c) {
                c
            } else {
                '_'
            }
        })
        .take(MAX_LABEL_CHARS)
        .collect()
}

fn input_name(pointer: &str) -> String {
    let flat: String = pointer
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .collect();
    let name = flat
        .split('_')
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("_");
    if name.is_empty() {
        "value".to_string()
    } else {
        name.chars().take(MAX_NAME_CHARS).collect()
    }
}

fn json_type(value: Option<&Value>) -> &'static str {
    match value {
        Some(Value::Number(number)) if number.is_i64() || number.is_u64() => "integer",
        Some(Value::Number(_)) => "number",
        Some(Value::Bool(_)) => "boolean",
        _ => "string",
    }
}

fn step_reference(step: usize, output: &str, exact: bool) -> String {
    if exact {
        format!("{{{{step{}:{output}}}}}", step + 1)
    } else {
        format!("{{{{from step{}:{output}}}}}", step + 1)
    }
}

fn board_instruction(
    spec_tool: &str,
    description: &str,
    inputs: &Map<String, Value>,
    steps: &[WorkflowStep],
) -> String {
    let entry = if inputs.is_empty() {
        "an events_simple entry node without payload pins".to_string()
    } else {
        format!(
            "an events_generic entry node with exactly these typed payload pins: {}",
            inputs
                .iter()
                .map(|(name, schema)| format!(
                    "`{name}` ({})",
                    schema
                        .get("type")
                        .and_then(Value::as_str)
                        .unwrap_or("string")
                ))
                .collect::<Vec<_>>()
                .join(", ")
        )
    };
    let calls = steps
        .iter()
        .enumerate()
        .map(|(index, step)| {
            format!(
                "{}. what the bot tool `{}` does with {}",
                index + 1,
                step.tool,
                step.arguments
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    format!(
        "Build the workflow `{spec_tool}`: {description}\nEntry: {entry}. Then, in this order, with the catalog nodes that do what each bot tool did:\n{calls}\nReturn the last step's result. `{{{{input.<name>}}}}` is the payload pin of that name; `{{{{stepN:<pointer>}}}}` is the value at that JSON pointer in step N's result; `{{{{from stepN:<pointer>}}}}` is taken out of the text at that place. Every other value is a constant."
    )
}

/// Compiles `sequence` into the workflow `name` in the app `app_id`.
pub fn compile(
    sequence: &MinedSequence,
    name: &str,
    description: &str,
    app_id: &str,
) -> WorkflowSpec {
    let tool = format!("{WORKFLOW_TOOL_PREFIX}{}", name.replace('-', "_"));
    let mut inputs = Map::new();
    let steps: Vec<WorkflowStep> = sequence
        .steps
        .iter()
        .enumerate()
        .map(|(position, step)| {
            let mut arguments = step.arguments.clone();
            for (pointer, source) in &step.sources {
                let placeholder = match source {
                    ArgumentSource::Constant => continue,
                    ArgumentSource::Linked { step, output, exact } => {
                        step_reference(*step, output, *exact)
                    }
                    ArgumentSource::Input => {
                        let base = input_name(pointer);
                        let mut input = base.clone();
                        let mut suffix = 1;
                        while inputs.contains_key(&input) {
                            suffix += 1;
                            input = format!("{base}_{suffix}");
                        }
                        inputs.insert(
                            input.clone(),
                            json!({
                                "type": json_type(step.arguments.pointer(pointer)),
                                "description": format!("Argument {pointer} of step {} (`{}`).", position + 1, step.tool),
                            }),
                        );
                        format!("{{{{input.{input}}}}}")
                    }
                };
                if let Some(slot) = arguments.pointer_mut(pointer) {
                    *slot = Value::String(placeholder);
                }
            }
            WorkflowStep {
                tool: step.tool.clone(),
                arguments,
            }
        })
        .collect();
    let board_id = format!("wf-{name}");
    let instruction = board_instruction(&tool, description, &inputs, &steps);
    let event_type = if inputs.is_empty() {
        "quick_action"
    } else {
        "api"
    };
    let required: Vec<&String> = inputs.keys().collect();
    let schema = json!({
        "type": "object",
        "additionalProperties": false,
        "properties": inputs,
        "required": required,
    });
    WorkflowSpec {
        version: SPEC_VERSION,
        board: json!({
            "mode": "edit",
            "app_id": app_id,
            "board_id": board_id,
            "board_name": format!("Workflow {name}"),
            "create_new_board": true,
            "idempotency_key": format!("{WORKFLOW_SKILL_PREFIX}{name}"),
            "instruction": instruction,
        }),
        event: json!({
            "app_id": app_id,
            "board_id": board_id,
            "name": tool,
            "event_type": event_type,
            "description": description,
        }),
        tool,
        app_id: app_id.to_string(),
        description: description.to_string(),
        inputs: schema,
        steps,
    }
}

/// The skill body of a proposal: the steps the bot runs by hand until the tool exists, the
/// inputs, how Flux builds it, and the spec block.
fn skill_body(spec: &WorkflowSpec, runs: usize) -> String {
    let steps = spec
        .steps
        .iter()
        .enumerate()
        .map(|(index, step)| format!("{}. `{}` with `{}`", index + 1, step.tool, step.arguments))
        .collect::<Vec<_>>()
        .join("\n");
    let inputs = spec
        .inputs
        .get("properties")
        .and_then(Value::as_object)
        .filter(|properties| !properties.is_empty())
        .map(|properties| {
            properties
                .iter()
                .map(|(name, schema)| {
                    format!(
                        "- `{name}` ({}): {}",
                        schema
                            .get("type")
                            .and_then(Value::as_str)
                            .unwrap_or("string"),
                        schema
                            .get("description")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                    )
                })
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_else(|| "None: every run is the same.".to_string());
    let block = serde_json::to_string_pretty(spec).unwrap_or_default();
    format!(
        "{}\n\nA routine you ran {runs} times in your conversation with your owner. When `{tool}` is one of your tools, call it instead of these steps; until then, run them yourself.\n\n## Steps\n{steps}\n\n## Inputs\n{inputs}\n\n## Build\nApproving this skill builds nothing. Flux builds the workflow in the app `{app}`: `flowpilot_board` with `board` below, then, in a later round, `upsert_event` with `event` and the entry node id from `flowpilot_board.event_nodes`. After that the bot has the tool `{tool}`.\n\n```{WORKFLOW_BLOCK}\n{block}\n```\n",
        spec.description,
        tool = spec.tool,
        app = spec.app_id,
    )
}

pub fn workflow_propose_spec() -> PlatformToolSpec {
    PlatformToolSpec {
        name: WORKFLOW_PROPOSE_TOOL,
        description: "Propose turning a tool sequence you keep repeating (one listed under REPEATED TOOL SEQUENCES) into a workflow: a tool you then call once instead of the whole sequence. It is saved as a pending skill and creates nothing in any app; your owner approves it in your settings and has Flux build it, and after that it is one of your tools. Tell your owner when you propose one.",
        schema: workflow_propose_schema,
        approval: ToolApprovalSpec::None,
        timeout_secs: PROPOSE_TIMEOUT_SECS,
    }
}

fn workflow_propose_schema() -> Value {
    json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["sequence", "name", "description"],
        "properties": {
            "sequence": { "type": "string", "description": "The sequence's id from REPEATED TOOL SEQUENCES, such as `s1`." },
            "name": { "type": "string", "maxLength": MAX_NAME_CHARS, "description": "Lowercase letters, digits and single hyphens, such as `weekly-invoices`. The tool becomes `wf_weekly_invoices`." },
            "description": { "type": "string", "maxLength": MAX_DESCRIPTION_CHARS, "description": "One sentence for your owner: what the workflow does and when you call it." }
        }
    })
}

/// The section a turn shows of its mined sequences; `None` without any.
pub fn sequences_section(sequences: &[MinedSequence]) -> Option<String> {
    if sequences.is_empty() {
        return None;
    }
    let listed = sequences
        .iter()
        .map(|sequence| {
            let steps = sequence
                .steps
                .iter()
                .enumerate()
                .map(|(index, step)| {
                    let sources: Vec<String> = step
                        .sources
                        .iter()
                        .filter_map(|(pointer, source)| match source {
                            ArgumentSource::Constant => None,
                            ArgumentSource::Input => Some(format!("input {}", label(pointer))),
                            ArgumentSource::Linked { step, output, .. } => Some(format!(
                                "{} ← step {} {}",
                                label(pointer),
                                step + 1,
                                label(output)
                            )),
                        })
                        .collect();
                    let sources = if sources.is_empty() {
                        "same arguments every run".to_string()
                    } else {
                        sources.join("; ")
                    };
                    format!("  {}. {}: {sources}", index + 1, label(&step.tool))
                })
                .collect::<Vec<_>>()
                .join("\n");
            format!(
                "- {} ({} runs, {} rounds saved): {}\n{steps}",
                sequence.id,
                sequence.occurrences.len(),
                sequence.rounds_saved(),
                sequence
                    .tools
                    .iter()
                    .map(|tool| label(tool))
                    .collect::<Vec<_>>()
                    .join(" → ")
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    Some(format!(
        "## REPEATED TOOL SEQUENCES\nYour replies in this conversation ran these tool sequences again and again. \"input\" is an argument that changed between runs; \"← step N\" one taken from an earlier call's result. When one is a routine your owner will want again, `{WORKFLOW_PROPOSE_TOOL}` with its id saves it as a workflow for them to approve; once built it is one tool call instead of the sequence. Propose a routine once, and tell your owner.\n{listed}"
    ))
}

/// The JSON Schema of an Event's payload from its input pins: one property per data pin, or the
/// schema of a lone `payload` pin.
pub fn event_input_schema(inputs: &[EventInput]) -> Value {
    let mut pins: Vec<&EventInput> = inputs
        .iter()
        .filter(|pin| pin.data_type != "Execution" && !pin.name.starts_with('_'))
        .collect();
    pins.sort_by(|left, right| {
        left.index
            .cmp(&right.index)
            .then(left.name.cmp(&right.name))
    });
    if let [pin] = pins.as_slice()
        && pin.name == "payload"
    {
        let schema = pin_schema(pin);
        return if schema.get("type").and_then(Value::as_str) == Some("object") {
            schema
        } else {
            json!({ "type": "object" })
        };
    }
    let mut properties = Map::new();
    let mut required = Vec::new();
    for pin in pins {
        let mut schema = pin_schema(pin);
        let description = [pin.description.trim(), pin.friendly_name.trim()]
            .into_iter()
            .find(|text| !text.is_empty())
            .map(|text| one_line(text, MAX_DESCRIPTION_CHARS));
        if let (Some(object), Some(description)) = (schema.as_object_mut(), description) {
            object
                .entry("description")
                .or_insert(Value::String(description));
        }
        if !pin.optional {
            required.push(Value::String(pin.name.clone()));
        }
        properties.insert(pin.name.clone(), schema);
    }
    json!({ "type": "object", "properties": properties, "required": required })
}

fn pin_schema(pin: &EventInput) -> Value {
    let declared = pin
        .schema
        .as_deref()
        .and_then(|schema| serde_json::from_str::<Value>(schema).ok())
        .filter(Value::is_object);
    let mut item = declared.unwrap_or_else(|| match pin.data_type.as_str() {
        "String" | "PathBuf" => json!({ "type": "string" }),
        "Date" => json!({ "type": "string", "format": "date-time" }),
        "Integer" => json!({ "type": "integer" }),
        "Float" => json!({ "type": "number" }),
        "Boolean" => json!({ "type": "boolean" }),
        "Byte" => json!({ "type": "integer", "minimum": 0, "maximum": 255 }),
        "Struct" => json!({ "type": "object" }),
        _ => json!({}),
    });
    if let (Some(values), Some(object)) = (&pin.valid_values, item.as_object_mut()) {
        object.insert("enum".to_string(), json!(values));
    }
    match pin.value_type.as_str() {
        "Array" => json!({ "type": "array", "items": item }),
        "HashSet" => json!({ "type": "array", "uniqueItems": true, "items": item }),
        "HashMap" => json!({ "type": "object", "additionalProperties": item }),
        _ => item,
    }
}

/// The workflow tools one turn offers: valid names no other tool of the turn has, in apps the
/// bot may use, sorted by name, at most [`MAX_WORKFLOW_TOOLS`]. Fixed for the whole turn.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PromotedTools(Vec<WorkflowTool>);

impl PromotedTools {
    /// `runs_events` says the turn offers `call_app_event`; `taken` are its other tools' names.
    pub fn for_turn(bot: &BotRunContext, runs_events: bool, taken: &[&str]) -> Self {
        if !runs_events || !offers_workflows(bot) {
            return Self::default();
        }
        let mut tools: Vec<WorkflowTool> = bot
            .workflow_tools
            .iter()
            .filter(|tool| {
                is_tool_name(&tool.name)
                    && !taken.contains(&tool.name.as_str())
                    && !tool.event_id.trim().is_empty()
                    && bot.allows_app(&tool.app_id)
            })
            .cloned()
            .collect();
        tools.sort_by(|left, right| {
            (&left.name, &left.app_id, &left.event_id).cmp(&(
                &right.name,
                &right.app_id,
                &right.event_id,
            ))
        });
        tools.dedup_by(|later, earlier| later.name == earlier.name);
        tools.truncate(MAX_WORKFLOW_TOOLS);
        Self(tools)
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.0.iter().map(|tool| tool.name.as_str())
    }

    fn get(&self, name: &str) -> Option<&WorkflowTool> {
        self.0.iter().find(|tool| tool.name == name)
    }

    /// The tool definitions, in the same order every turn with the same tools.
    pub fn definitions(&self) -> Vec<ToolDefinition> {
        self.0
            .iter()
            .map(|tool| {
                let parameters = serde_json::from_str::<Value>(&tool.input_schema)
                    .ok()
                    .filter(|schema| {
                        schema.get("type").and_then(Value::as_str) == Some("object")
                    })
                    .unwrap_or_else(|| json!({ "type": "object" }));
                ToolDefinition {
                    name: tool.name.clone(),
                    description: format!(
                        "{} Your owner approved this workflow; it runs their app Event `{}` as one call, with its arguments as the Event's payload, and asks your owner like any app Event.",
                        one_line(&tool.description, MAX_DESCRIPTION_CHARS),
                        label(&tool.event_id),
                    ),
                    parameters,
                }
            })
            .collect()
    }
}

/// The `call_app_event` a workflow tool's call runs as.
fn event_call(tool: &WorkflowTool, arguments: Value) -> Result<Value, String> {
    let payload = match arguments {
        Value::Null => Value::Object(Map::new()),
        object @ Value::Object(_) => object,
        _ => {
            return Err(refusal(
                &tool.name,
                "Pass the workflow's inputs as an object of named arguments".into(),
            ));
        }
    };
    let mut call = Map::new();
    call.insert("app_id".into(), Value::String(tool.app_id.clone()));
    call.insert("event_id".into(), Value::String(tool.event_id.clone()));
    call.insert("payload".into(), payload);
    call.insert(WORKFLOW_TOOL_FIELD.into(), Value::String(tool.name.clone()));
    Ok(Value::Object(call))
}

fn refusal(tool: &str, message: String) -> String {
    json!({
        "status": "error",
        "tool": tool,
        "retryable": true,
        "message": message,
    })
    .to_string()
}

const CALL_APP_EVENT: &str = "call_app_event";

/// Answers `workflow_propose` in core and runs workflow tools as `call_app_event` through
/// `inner`, which is the bot's guard: every other call goes there unchanged, a direct
/// `call_app_event` without the workflow mark.
pub struct WorkflowBridge {
    /// The sequences `workflow_propose` takes; `None` when the turn does not offer it.
    sequences: Option<Vec<MinedSequence>>,
    workspace: Option<String>,
    tools: PromotedTools,
    inner: Arc<dyn PlatformToolBridge>,
}

impl WorkflowBridge {
    pub fn new(
        sequences: Option<Vec<MinedSequence>>,
        workspace: Option<String>,
        tools: PromotedTools,
        inner: Arc<dyn PlatformToolBridge>,
    ) -> Self {
        Self {
            sequences,
            workspace,
            tools,
            inner,
        }
    }

    fn proposes(&self, tool_name: &str) -> bool {
        tool_name == WORKFLOW_PROPOSE_TOOL && self.sequences.is_some()
    }

    /// The `call_app_event` a workflow tool's call runs as, or the refusal that is its result;
    /// `None` for every other tool.
    fn routed(&self, tool_name: &str, arguments: &Value) -> Option<Result<Value, String>> {
        self.tools
            .get(tool_name)
            .map(|tool| event_call(tool, arguments.clone()))
    }

    async fn propose(&self, arguments: &Value) -> String {
        let refuse = |message: String| refusal(WORKFLOW_PROPOSE_TOOL, message);
        let text = |key: &str| {
            arguments
                .get(key)
                .and_then(Value::as_str)
                .unwrap_or_default()
        };
        let sequences = self.sequences.as_deref().unwrap_or_default();
        let Some(sequence) = sequences
            .iter()
            .find(|sequence| sequence.id == text("sequence").trim())
        else {
            return refuse(if sequences.is_empty() {
                "No repeated tool sequence is listed in this turn; nothing was proposed.".into()
            } else {
                format!(
                    "Pass `sequence`, one of {}; nothing was proposed.",
                    sequences
                        .iter()
                        .map(|sequence| sequence.id.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            });
        };
        let Some(app_id) = self.workspace.as_deref() else {
            return refuse("A workflow is built in your workspace, and you have none yet; nothing was proposed.".into());
        };
        let name = match checked_name(text("name")) {
            Ok(name) => name,
            Err(message) => return refuse(message),
        };
        let description = one_line(text("description"), MAX_DESCRIPTION_CHARS);
        if description.is_empty() {
            return refuse("Pass `description`: one sentence on what the workflow does.".into());
        }
        let spec = compile(sequence, &name, &description, app_id);
        let skill = format!("{WORKFLOW_SKILL_PREFIX}{name}");
        let body = skill_body(&spec, sequence.occurrences.len());
        if let Err(message) = check_fields(&skill, &description, &body) {
            return refuse(format!("{message}; nothing was proposed."));
        }
        let saved = self
            .inner
            .call(
                SKILL_PROPOSE,
                json!({ "name": skill, "description": description, "body": body }),
            )
            .await;
        if output_failed(&saved) {
            return saved;
        }
        json!({
            "status": "ok",
            "proposed": true,
            "sequence": sequence.id,
            "skill": skill,
            "tool": spec.tool,
            "inputs": spec.inputs,
            "saved": serde_json::from_str::<Value>(&saved).unwrap_or(Value::String(saved)),
            "note": format!("Saved as the pending skill '{skill}'; nothing was built. Your owner approves it in your settings and has Flux build it; then `{}` is one of your tools. Until then, run the steps yourself.", spec.tool),
        })
        .to_string()
    }
}

/// A direct `call_app_event` never carries the mark only a workflow tool's call sets.
fn without_workflow_mark(tool_name: &str, mut arguments: Value) -> Value {
    if tool_name == CALL_APP_EVENT
        && let Some(object) = arguments.as_object_mut()
    {
        object.remove(WORKFLOW_TOOL_FIELD);
    }
    arguments
}

#[async_trait]
impl PlatformToolBridge for WorkflowBridge {
    async fn call(&self, tool_name: &str, arguments: Value) -> String {
        if self.proposes(tool_name) {
            return self.propose(&arguments).await;
        }
        match self.routed(tool_name, &arguments) {
            Some(Ok(call)) => self.inner.call(CALL_APP_EVENT, call).await,
            Some(Err(refusal)) => refusal,
            None => {
                self.inner
                    .call(tool_name, without_workflow_mark(tool_name, arguments))
                    .await
            }
        }
    }

    async fn clearance(&self, tool_name: &str, arguments: &Value) -> Clearance {
        if self.proposes(tool_name) {
            return Clearance::Clear;
        }
        match self.routed(tool_name, arguments) {
            Some(Ok(call)) => self.inner.clearance(CALL_APP_EVENT, &call).await,
            Some(Err(refusal)) => Clearance::Refused(refusal),
            None => {
                self.inner
                    .clearance(
                        tool_name,
                        &without_workflow_mark(tool_name, arguments.clone()),
                    )
                    .await
            }
        }
    }

    fn supports_tool(&self, tool_name: &str) -> bool {
        if self.proposes(tool_name) {
            return true;
        }
        match self.tools.get(tool_name) {
            Some(_) => self.inner.supports_tool(CALL_APP_EVENT),
            None => self.inner.supports_tool(tool_name),
        }
    }

    async fn drain_steering(&self) -> Vec<String> {
        self.inner.drain_steering().await
    }

    fn watches_room(&self) -> bool {
        self.inner.watches_room()
    }

    async fn drain_room_updates(&self) -> Vec<String> {
        self.inner.drain_room_updates().await
    }

    async fn is_cancelled(&self) -> bool {
        self.inner.is_cancelled().await
    }

    fn cancel_poll_interval(&self) -> std::time::Duration {
        self.inner.cancel_poll_interval()
    }

    async fn bot_secret(&self, name: &str) -> Option<String> {
        self.inner.bot_secret(name).await
    }

    async fn prewarm(&self, tool_name: &str) {
        if self.proposes(tool_name) {
            return;
        }
        match self.tools.get(tool_name) {
            Some(_) => self.inner.prewarm(CALL_APP_EVENT).await,
            None => self.inner.prewarm(tool_name).await,
        }
    }

    async fn prewarm_call(&self, tool_name: &str, arguments: &Value) {
        if self.proposes(tool_name) {
            return;
        }
        match self.routed(tool_name, arguments) {
            Some(Ok(call)) => self.inner.prewarm_call(CALL_APP_EVENT, &call).await,
            Some(Err(_)) => {}
            None => self.inner.prewarm_call(tool_name, arguments).await,
        }
    }

    async fn side_by_side_reads(&self, tool_name: &str, arguments: &Value) -> usize {
        if self.proposes(tool_name) {
            return 1;
        }
        match self.routed(tool_name, arguments) {
            Some(Ok(call)) => self.inner.side_by_side_reads(CALL_APP_EVENT, &call).await,
            Some(Err(_)) => 1,
            None => self.inner.side_by_side_reads(tool_name, arguments).await,
        }
    }

    async fn drain_surface_events(&self) -> Vec<String> {
        self.inner.drain_surface_events().await
    }
}

#[cfg(test)]
#[path = "bot_workflows_tests.rs"]
mod tests;
