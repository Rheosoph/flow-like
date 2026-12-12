use super::{Effect, Tool, object, string, tool};
use flow_like::{a2ui::copilot as a2ui, copilot::prompts};
use serde_json::{Value, json};

const LANGUAGE_REFERENCE: &str =
    include_str!("../../../../../docs/src/content/docs/studio/flowscript.md");

const TOPICS: &[(&str, &str)] = &[
    (
        "language",
        "Syntax reference: file layout, events, calls, namespaces, types.",
    ),
    ("examples", "Complete example boards."),
    ("domain_examples", "Domain-specific example boards."),
    (
        "events",
        "Event entry points: chat, page, REST, schedules, inputs.",
    ),
    ("execution", "Exec flow, branching, loops, errors."),
    (
        "organization",
        "Layers, functions, comments, board organization.",
    ),
    ("functions", "Functions and caching."),
    ("data", "Database/table workflows."),
    ("dynamic_pins", "Nodes whose pins depend on configuration."),
    ("paths", "FlowPath file accessors."),
    ("numbers", "Number types and conversions."),
    (
        "a2ui_state",
        "Page state, bindings and actions from boards.",
    ),
];

fn topic_text(topic: &str) -> Option<String> {
    Some(match topic {
        "language" => LANGUAGE_REFERENCE.to_owned(),
        "examples" => prompts::FLOWSCRIPT_FEW_SHOT_EXAMPLES.to_owned(),
        "domain_examples" => prompts::FLOWSCRIPT_DOMAIN_EXAMPLES.to_owned(),
        "events" => prompts::EVENT_ENTRY_GUIDANCE.to_owned(),
        "execution" => prompts::EXECUTION_FLOW_GUIDANCE.to_owned(),
        "organization" => prompts::BOARD_ORGANIZATION_GUIDANCE.to_owned(),
        "functions" => prompts::FUNCTION_CACHE_GUIDANCE.to_owned(),
        "data" => prompts::DATABASE_WORKFLOW_GUIDANCE.to_owned(),
        "dynamic_pins" => prompts::DYNAMIC_PIN_GUIDANCE.to_owned(),
        "paths" => prompts::FLOW_PATH_ACCESSOR_GUIDANCE.to_owned(),
        "numbers" => prompts::NUMBERS_CONVERSIONS_GUIDANCE.to_owned(),
        "a2ui_state" => format!(
            "{}\n\n{}",
            prompts::A2UI_STATE_GUIDANCE,
            prompts::DASHBOARD_A2UI_GUIDANCE
        ),
        _ => return None,
    })
}

async fn flowscript_guide(args: Value) -> Result<Value, String> {
    let topic = string(&args, "topic", "topic").unwrap_or("language");
    topic_text(topic).map(Value::String).ok_or_else(|| {
        format!(
            "Unknown topic '{topic}'. Topics: {}.",
            TOPICS
                .iter()
                .map(|(name, _)| *name)
                .collect::<Vec<_>>()
                .join(", ")
        )
    })
}

async fn a2ui_guide(args: Value) -> Result<Value, String> {
    Ok(Value::String(
        match string(&args, "component", "component") {
            Some(component) => a2ui::get_component_schema(component),
            None => format!(
                "{}\n\n{}",
                a2ui::COMPONENT_CATALOG,
                prompts::UI_DESIGN_GUIDANCE
            ),
        },
    ))
}

pub(super) fn tools() -> Vec<Tool> {
    let topics = TOPICS
        .iter()
        .map(|(name, summary)| format!("{name}: {summary}"))
        .collect::<Vec<_>>()
        .join(" | ");
    let topic_names = TOPICS.iter().map(|(name, _)| *name).collect::<Vec<_>>();
    vec![
        tool(
            "flowscript_guide",
            Effect::Read,
            "FlowScript reference. Read topic 'language' once before writing FlowScript, then the topic you need. Node names come from search_nodes.",
            object(
                json!({
                    "topic": {"type": "string", "enum": topic_names, "description": topics},
                }),
                &[],
            ),
            |_, args| flowscript_guide(args),
        )
        .large(),
        tool(
            "a2ui_guide",
            Effect::Read,
            "A2UI page component reference. Without 'component' returns the catalog of all components and design guidance; with it, the full schema of that component type.",
            object(
                json!({
                    "component": {"type": "string", "description": "Component type, e.g. column, text, button, table."},
                }),
                &[],
            ),
            |_, args| a2ui_guide(args),
        )
        .large(),
    ]
}
