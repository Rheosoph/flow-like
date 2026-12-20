#[cfg(feature = "execute")]
use crate::generative::agent::lazy_register_tools::CachedLazyToolDB;
#[cfg(feature = "execute")]
use crate::generative::agent::{Agent, ContextManagementMode};
#[cfg(feature = "execute")]
use crate::generative::embedding::CachedEmbeddingModelObject;
/// # Agent Execution Helpers
/// This module contains reusable logic for executing agents with tools and streaming.
/// Extracted from simple.rs to be shared across multiple agent nodes.
#[cfg(feature = "execute")]
use ahash::AHashSet;
#[cfg(feature = "execute")]
use flow_like::a2ui::authoring::{CHAT_UI_PATTERNS, CHAT_UI_PATTERNS_TOOL, chat_ui_pattern};
#[cfg(feature = "execute")]
use flow_like::flow::execution::LogLevel;
#[cfg(feature = "execute")]
use flow_like::flow::{
    board::Board,
    execution::{internal_node::InternalNodeError, internal_pin::InternalPin},
};
#[cfg(feature = "execute")]
use flow_like::flow::{
    execution::{context::ExecutionContext, internal_node::InternalNode},
    pin::{Pin, PinType, ValueType},
    variable::VariableType,
};
#[cfg(feature = "execute")]
use flow_like::state::FlowNodeRegistryInner;
#[cfg(feature = "execute")]
use flow_like_model_provider::{
    history::{
        Content, ContentType, History, HistoryMessage, MessageContent, Role, Tool,
        normalize_json_schema_strings,
    },
    llm::prompt_cache,
    response::{CallTiming, LLMUsageStats, Response, Usage as ResponseUsage},
    response_chunk::ResponseChunk,
    step_done,
    systemone::{SystemOneModelLogic, SystemOneRequest},
};
#[cfg(feature = "execute")]
use flow_like_types::{
    Value, anyhow, async_trait, json,
    sync::{DashMap, Mutex},
};
#[cfg(feature = "execute")]
use futures::StreamExt;
#[cfg(feature = "execute")]
use rig::OneOrMany;
#[cfg(feature = "execute")]
use rig::completion::{Completion, ToolDefinition};
#[cfg(feature = "execute")]
use rig::message::AssistantContent;
#[cfg(feature = "execute")]
use rig::tools::ThinkTool;
#[cfg(feature = "execute")]
use std::{collections::HashMap, sync::Arc, time::Instant};
#[cfg(feature = "execute")]
use tool_calls::{Step, ToolConcurrency};
#[cfg(feature = "execute")]
use tool_images::{IndexedImage, ToolCallOutcome, ToolResultOrigin};

#[cfg(feature = "execute")]
mod done_check;
#[cfg(feature = "execute")]
mod mcp;
#[cfg(feature = "execute")]
mod model_round;
#[cfg(feature = "execute")]
pub mod tool_calls;
#[cfg(feature = "execute")]
pub mod tool_images;

#[cfg(feature = "execute")]
const DEFAULT_MAX_CONTEXT_TOKENS: u32 = 32000;
#[cfg(feature = "execute")]
const CHARS_PER_TOKEN_ESTIMATE: usize = 4;
/// Vision models bill a model-budget image (≤1.15 MP) at roughly this many tokens.
#[cfg(feature = "execute")]
const IMAGE_TOKEN_ESTIMATE: usize = 1_600;

/// Bound network waits on remote MCP servers so a hung peer can never stall the
/// whole agent run. Values are per awaited call, not per whole registration.
#[cfg(feature = "execute")]
const MCP_CONNECT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);
#[cfg(feature = "execute")]
const MCP_LIST_TOOLS_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);
/// Tool bodies can be legitimately long-running, so this is generous while still
/// guaranteeing eventual progress.
#[cfg(feature = "execute")]
const MCP_CALL_TOOL_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(180);
/// Cap the serialized tool result fed back to the LLM to keep a single tool from
/// blowing up the context window (and the model provider's request size).
#[cfg(feature = "execute")]
const MCP_MAX_RESULT_BYTES: usize = 256 * 1024;
/// Cap tools registered per MCP server so a misbehaving or hostile server cannot
/// flood the tool list via unbounded pagination.
#[cfg(feature = "execute")]
const MCP_MAX_TOOLS_PER_SERVER: usize = 256;

#[cfg(feature = "execute")]
fn flatten_reasoning(reasoning: &rig::message::Reasoning) -> String {
    reasoning
        .content
        .iter()
        .map(|content| match content {
            rig::message::ReasoningContent::Text { text, .. } => text.clone(),
            rig::message::ReasoningContent::Encrypted(data) => data.clone(),
            rig::message::ReasoningContent::Redacted { data } => data.clone(),
            rig::message::ReasoningContent::Summary(text) => text.clone(),
            _ => String::new(),
        })
        .filter(|text| !text.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

/// Estimate token count for a message using character-based heuristic.
/// Most LLMs average ~4 characters per token for English text.
#[cfg(feature = "execute")]
fn estimate_message_tokens(msg: &rig::message::Message) -> usize {
    let char_count: usize = match msg {
        rig::message::Message::System { content } => content.len(),
        rig::message::Message::User { content } => content
            .iter()
            .map(|c| match c {
                rig::message::UserContent::Text(t) => t.text.len(),
                rig::message::UserContent::ToolResult(tr) => tr
                    .content
                    .iter()
                    .map(|trc| match trc {
                        rig::message::ToolResultContent::Text(t) => t.text.len(),
                        rig::message::ToolResultContent::Image(_) => {
                            IMAGE_TOKEN_ESTIMATE * CHARS_PER_TOKEN_ESTIMATE
                        }
                    })
                    .sum(),
                rig::message::UserContent::Image(_) => {
                    IMAGE_TOKEN_ESTIMATE * CHARS_PER_TOKEN_ESTIMATE
                }
                _ => 100,
            })
            .sum(),
        rig::message::Message::Assistant { content, .. } => content
            .iter()
            .map(|c| match c {
                AssistantContent::Text(t) => t.text.len(),
                AssistantContent::ToolCall(tc) => {
                    tc.function.name.len() + tc.function.arguments.to_string().len()
                }
                AssistantContent::Reasoning(reasoning) => flatten_reasoning(reasoning).len(),
                _ => 50,
            })
            .sum(),
    };
    (char_count / CHARS_PER_TOKEN_ESTIMATE).max(1) + 4 // +4 for message overhead
}

/// Share of the token budget a truncated history keeps. Cutting well below the budget leaves
/// room for several rounds before the next cut, so the cached prompt prefix holds between cuts
/// instead of sliding every round.
#[cfg(feature = "execute")]
const TRUNCATE_KEEP_PERCENT: usize = 75;

/// Truncate message history to fit within the token budget. Once over the budget it drops the
/// oldest messages down to [`TRUNCATE_KEEP_PERCENT`] of it, keeping tool call/result pairs intact.
/// Returns (truncated_history, evicted_messages) where evicted_messages are the removed messages.
#[cfg(feature = "execute")]
fn truncate_history_to_budget(
    history: Vec<rig::message::Message>,
    max_tokens: u32,
) -> (Vec<rig::message::Message>, Vec<rig::message::Message>) {
    if history.is_empty() {
        return (history, vec![]);
    }

    let total_tokens: usize = history.iter().map(estimate_message_tokens).sum();

    if total_tokens <= max_tokens as usize {
        return (history, vec![]);
    }

    let mut result = Vec::new();
    let mut current_tokens: usize = 0;
    let target_tokens = max_tokens as usize * TRUNCATE_KEEP_PERCENT / 100;

    // Track tool call IDs to keep pairs together
    let mut required_tool_ids: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut kept_indices: std::collections::HashSet<usize> = std::collections::HashSet::new();

    // First pass: from end, collect messages until budget
    for (idx, msg) in history.iter().enumerate().rev() {
        let msg_tokens = estimate_message_tokens(msg);

        // Check for tool results - we need the corresponding tool call
        if let rig::message::Message::User { content } = msg {
            for c in content.iter() {
                if let rig::message::UserContent::ToolResult(tr) = c {
                    required_tool_ids.insert(tr.id.clone());
                }
            }
        }

        if current_tokens + msg_tokens <= target_tokens || result.is_empty() {
            result.push(msg.clone());
            kept_indices.insert(idx);
            current_tokens += msg_tokens;

            // Track tool calls so we don't orphan results
            if let rig::message::Message::Assistant { content, .. } = msg {
                for c in content.iter() {
                    if let AssistantContent::ToolCall(tc) = c {
                        required_tool_ids.remove(&tc.id);
                    }
                }
            }
        } else if !required_tool_ids.is_empty() {
            // Include anyway if we have orphaned tool results
            if let rig::message::Message::Assistant { content, .. } = msg {
                let has_required = content.iter().any(|c| {
                    if let AssistantContent::ToolCall(tc) = c {
                        required_tool_ids.contains(&tc.id)
                    } else {
                        false
                    }
                });
                if has_required {
                    result.push(msg.clone());
                    kept_indices.insert(idx);
                    current_tokens += msg_tokens;
                    for c in content.iter() {
                        if let AssistantContent::ToolCall(tc) = c {
                            required_tool_ids.remove(&tc.id);
                        }
                    }
                    continue;
                }
            }
            break;
        } else {
            break;
        }
    }

    result.reverse();

    let evicted: Vec<rig::message::Message> = history
        .iter()
        .enumerate()
        .filter(|(idx, _)| !kept_indices.contains(idx))
        .map(|(_, msg)| msg.clone())
        .collect();
    (result, evicted)
}

/// Summarize old messages using LLM to compress context while preserving key information.
/// Returns (updated_history, evicted_messages, optional_usage).
#[cfg(feature = "execute")]
async fn summarize_history_to_budget(
    context: &mut ExecutionContext,
    agent: &Agent,
    history: Vec<rig::message::Message>,
    max_tokens: u32,
) -> flow_like_types::Result<(
    Vec<rig::message::Message>,
    Vec<rig::message::Message>,
    Option<ResponseUsage>,
)> {
    if history.is_empty() {
        return Ok((history, vec![], None));
    }

    let total_tokens: usize = history.iter().map(estimate_message_tokens).sum();

    if total_tokens <= max_tokens as usize {
        return Ok((history, vec![], None));
    }

    // Find the split point: keep recent messages, summarize older ones
    // We want to keep ~60% budget for recent, ~40% for summary
    let recent_budget = (max_tokens as usize * 60) / 100;
    let mut recent_tokens: usize = 0;
    let mut split_idx = history.len();

    for (idx, msg) in history.iter().enumerate().rev() {
        let msg_tokens = estimate_message_tokens(msg);
        if recent_tokens + msg_tokens > recent_budget {
            split_idx = idx + 1;
            break;
        }
        recent_tokens += msg_tokens;
    }

    // If split would leave nothing to summarize, fall back to truncation
    if split_idx <= 1 {
        let (h, evicted) = truncate_history_to_budget(history, max_tokens);
        return Ok((h, evicted, None));
    }

    let (old_messages, recent_messages) = history.split_at(split_idx);

    if old_messages.is_empty() {
        return Ok((recent_messages.to_vec(), vec![], None));
    }

    // Convert old messages to text for summarization
    let mut conversation_text = String::new();
    for msg in old_messages {
        match msg {
            rig::message::Message::System { content } => {
                conversation_text.push_str("System: ");
                conversation_text.push_str(content);
                conversation_text.push('\n');
            }
            rig::message::Message::User { content } => {
                conversation_text.push_str("User: ");
                for c in content.iter() {
                    match c {
                        rig::message::UserContent::Text(t) => {
                            conversation_text.push_str(&t.text);
                        }
                        rig::message::UserContent::ToolResult(tr) => {
                            conversation_text.push_str(&format!("[Tool Result {}]", tr.id));
                        }
                        _ => {}
                    }
                }
                conversation_text.push('\n');
            }
            rig::message::Message::Assistant { content, .. } => {
                conversation_text.push_str("Assistant: ");
                for c in content.iter() {
                    match c {
                        AssistantContent::Text(t) => {
                            conversation_text.push_str(&t.text);
                        }
                        AssistantContent::ToolCall(tc) => {
                            conversation_text
                                .push_str(&format!("[Called tool: {}]", tc.function.name));
                        }
                        _ => {}
                    }
                }
                conversation_text.push('\n');
            }
        }
    }

    let evicted_messages = old_messages.to_vec();

    // Use the agent's model to generate a summary
    let summary_prompt = format!(
        "Summarize the following conversation history concisely, preserving key facts, decisions, and context that would be important for continuing the conversation. Focus on: user goals, important information shared, actions taken, and outcomes.\n\n---\n{}\n---\n\nProvide a concise summary:",
        conversation_text
    );

    let summary = match agent.model.agent(context, &None).await {
        Ok(agent_builder) => {
            let summary_agent = agent_builder
                .preamble(
                    "You are a conversation summarizer. Be concise but preserve key information.",
                )
                .build();

            match summary_agent
                .completion(summary_prompt, Vec::<rig::completion::Message>::new())
                .await
            {
                Ok(request) => match request.send().await {
                    Ok(response) => {
                        let usage = ResponseUsage::from_rig(response.usage);
                        let mut text = String::new();
                        for content in response.choice {
                            if let AssistantContent::Text(t) = content {
                                text.push_str(&t.text);
                            }
                        }
                        if text.is_empty() {
                            context.log_message(
                                "Summary response was empty, falling back to truncation",
                                LogLevel::Warn,
                            );
                            let (h, evicted) = truncate_history_to_budget(history, max_tokens);
                            return Ok((h, evicted, Some(usage)));
                        }
                        (text, Some(usage))
                    }
                    Err(e) => {
                        context.log_message(
                            &format!("Failed to get summary response: {}", e),
                            LogLevel::Warn,
                        );
                        let (h, evicted) = truncate_history_to_budget(history, max_tokens);
                        return Ok((h, evicted, None));
                    }
                },
                Err(e) => {
                    context.log_message(
                        &format!("Failed to create summary completion: {}", e),
                        LogLevel::Warn,
                    );
                    let (h, evicted) = truncate_history_to_budget(history, max_tokens);
                    return Ok((h, evicted, None));
                }
            }
        }
        Err(e) => {
            context.log_message(
                &format!("Failed to create summary agent: {}", e),
                LogLevel::Warn,
            );
            let (h, evicted) = truncate_history_to_budget(history, max_tokens);
            return Ok((h, evicted, None));
        }
    };

    let (summary_text, summary_usage) = summary;

    // Create a summary message to prepend
    let summary_msg = rig::message::Message::User {
        content: OneOrMany::one(rig::message::UserContent::Text(rig::message::Text {
            text: format!("[Previous conversation summary: {}]", summary_text),
            additional_params: None,
        })),
    };

    // Combine: summary + recent messages
    let mut result = vec![summary_msg];
    result.extend(recent_messages.iter().cloned());

    Ok((result, evicted_messages, summary_usage))
}

/// Manage context budget using the appropriate strategy (truncate or summarize).
/// Returns (managed_history, evicted_messages, optional_usage).
#[cfg(feature = "execute")]
async fn manage_context_budget(
    context: &mut ExecutionContext,
    agent: &Agent,
    history: Vec<rig::message::Message>,
    max_tokens: u32,
) -> flow_like_types::Result<(
    Vec<rig::message::Message>,
    Vec<rig::message::Message>,
    Option<ResponseUsage>,
)> {
    match agent.context_management_mode {
        ContextManagementMode::Summarize => {
            summarize_history_to_budget(context, agent, history, max_tokens).await
        }
        ContextManagementMode::Truncate => {
            let (h, evicted) = truncate_history_to_budget(history, max_tokens);
            Ok((h, evicted, None))
        }
    }
}

#[cfg(feature = "execute")]
fn prune_tool_images_in_flight(
    context: &mut ExecutionContext,
    history: &mut [rig::message::Message],
) {
    let pruned = tool_images::prune_tool_images(
        history,
        tool_images::TOOL_IMAGE_KEEP_RECENT,
        tool_images::TOOL_IMAGE_PRUNE_SLACK,
    );
    if pruned > 0 {
        context.log_message(
            &format!(
                "Replaced {} older tool image(s) with text stubs to bound the context",
                pruned
            ),
            LogLevel::Debug,
        );
    }
}

#[cfg(feature = "execute")]
fn sanitize_tool_description(value: &str) -> String {
    value
        .replace(['"', '`'], "'")
        .chars()
        .map(|ch| {
            if ch.is_control() && ch != '\n' && ch != '\t' {
                ' '
            } else {
                ch
            }
        })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .trim()
        .to_string()
}

#[cfg(feature = "execute")]
fn sanitize_tool_identifier(value: &str) -> String {
    let mut sanitized = String::with_capacity(value.len());
    let mut previous_was_separator = false;

    for ch in value.chars() {
        let normalized = if ch.is_ascii_alphanumeric() {
            Some(ch.to_ascii_lowercase())
        } else if matches!(ch, ' ' | '-' | '_' | '.' | '/' | ':' | '\\') {
            Some('_')
        } else {
            None
        };

        match normalized {
            Some('_') => {
                if !previous_was_separator && !sanitized.is_empty() {
                    sanitized.push('_');
                }
                previous_was_separator = true;
            }
            Some(letter) => {
                sanitized.push(letter);
                previous_was_separator = false;
            }
            None => {
                previous_was_separator = true;
            }
        }
    }

    let sanitized = sanitized.trim_matches('_').to_string();
    if sanitized.is_empty() {
        "value".to_string()
    } else if sanitized
        .chars()
        .next()
        .is_some_and(|ch| ch.is_ascii_digit())
    {
        format!("arg_{}", sanitized)
    } else {
        sanitized
    }
}

#[cfg(feature = "execute")]
fn assign_sanitized_argument_names(names: Vec<(u16, String)>) -> HashMap<String, String> {
    let mut sorted_names = names;
    sorted_names.sort_by(|left, right| left.0.cmp(&right.0).then(left.1.cmp(&right.1)));

    let mut counters: HashMap<String, usize> = HashMap::new();
    let mut sanitized_names = HashMap::new();

    for (_index, original_name) in sorted_names {
        let base_name = sanitize_tool_identifier(&original_name);
        let entry = counters.entry(base_name.clone()).or_insert(0);
        *entry += 1;

        let sanitized_name = if *entry == 1 {
            base_name
        } else {
            format!("{}_{}", base_name, entry)
        };

        sanitized_names
            .entry(original_name)
            .or_insert(sanitized_name);
    }

    sanitized_names
}

#[cfg(feature = "execute")]
fn optional_pin_default(pin: &Pin, refs: &HashMap<String, String>) -> Option<Value> {
    if !pin.is_optional() {
        return None;
    }
    Some(pin.effective_default(refs)).filter(|value| !value.is_null())
}

/// The definition the model sees for `tool`. Schema properties live in hash maps and serde_json
/// keeps insertion order, so they are sorted by name: the same tool then serializes to the same
/// bytes on every run, which keeps the provider's prompt cache valid.
#[cfg(feature = "execute")]
fn tool_definition(tool: &Tool) -> ToolDefinition {
    let mut parameters =
        json::to_value(&tool.function.parameters).unwrap_or_else(|_| json::json!({}));
    sort_schema_properties(&mut parameters);
    ToolDefinition {
        name: tool.function.name.clone(),
        description: tool.function.description.clone().unwrap_or_default(),
        parameters,
    }
}

#[cfg(feature = "execute")]
fn sort_schema_properties(schema: &mut Value) {
    match schema {
        Value::Object(map) => {
            if let Some(Value::Object(properties)) = map.get_mut("properties") {
                properties.sort_keys();
            }
            map.values_mut().for_each(sort_schema_properties);
        }
        Value::Array(items) => items.iter_mut().for_each(sort_schema_properties),
        _ => {}
    }
}

/// Generate OpenAI function call schema from a referenced function node.
/// Returns a Tool definition with function name, description, and parameter schema.
#[cfg(feature = "execute")]
pub async fn generate_tool_from_function(
    referenced_node: &Arc<InternalNode>,
    refs: &HashMap<String, String>,
) -> flow_like_types::Result<Tool> {
    use flow_like_model_provider::history::{
        HistoryFunction, HistoryFunctionParameters, HistoryJSONSchemaDefine, HistoryJSONSchemaType,
        ToolType,
    };
    use std::collections::HashMap;

    const EMPTY_STRING_REF_HASH: &str = "16248035215404677707";

    fn resolve_ref(value: &str, refs: &HashMap<String, String>) -> String {
        let trimmed = value.trim();
        if trimmed == EMPTY_STRING_REF_HASH {
            return String::new();
        }
        refs.get(trimmed)
            .cloned()
            .unwrap_or_else(|| trimmed.to_string())
    }

    fn nested_schema_from_string(
        schema_str: &str,
        refs: &HashMap<String, String>,
        description: &str,
    ) -> Option<HistoryJSONSchemaDefine> {
        let resolved_schema = resolve_ref(schema_str, refs);

        let Ok(mut schema_value) = flow_like_types::json::from_str::<Value>(&resolved_schema)
        else {
            return None;
        };

        normalize_json_schema_strings(&mut schema_value);

        // Collect $defs for resolving $ref pointers (Pydantic pattern)
        let defs = schema_value
            .get("$defs")
            .and_then(|d| d.as_object())
            .cloned()
            .unwrap_or_default();

        fn resolve_schema_value<'a>(
            schema: &'a Value,
            defs: &'a flow_like_types::json::Map<String, Value>,
        ) -> Option<&'a Value> {
            if let Some(ref_path) = schema.get("$ref").and_then(|r| r.as_str()) {
                let def_name = ref_path.strip_prefix("#/$defs/")?;
                defs.get(def_name)
            } else {
                Some(schema)
            }
        }

        fn parse_property(
            prop_schema: &Value,
            defs: &flow_like_types::json::Map<String, Value>,
        ) -> HistoryJSONSchemaDefine {
            let resolved = resolve_schema_value(prop_schema, defs).unwrap_or(prop_schema);
            if resolved.get("x-flow-like-type").and_then(Value::as_str) == Some("geometry")
                || resolved.get("$id").and_then(Value::as_str) == Some("flow:geometry")
            {
                let kind = resolved
                    .get("x-geometry")
                    .and_then(Value::as_str)
                    .and_then(|kind| kind.parse().ok());
                return flow_like_types::json::from_value(
                    flow_like_types::geometry::geometry_tool_schema(kind),
                )
                .expect("the shared Geometry tool projection uses supported schema fields");
            }

            let prop_type = match resolved.get("type").and_then(|t| t.as_str()) {
                Some("string") => HistoryJSONSchemaType::String,
                Some("number") | Some("integer") => HistoryJSONSchemaType::Number,
                Some("boolean") => HistoryJSONSchemaType::Boolean,
                Some("array") => HistoryJSONSchemaType::Array,
                _ => HistoryJSONSchemaType::Object,
            };

            let prop_desc = resolved
                .get("description")
                .and_then(|d| d.as_str())
                .map(sanitize_tool_description);

            let prop_enum = resolved.get("enum").and_then(|e| {
                e.as_array().map(|arr| {
                    arr.iter()
                        .filter_map(|v| v.as_str().map(sanitize_tool_description))
                        .collect()
                })
            });

            // Parse items for array types
            let items = if matches!(prop_type, HistoryJSONSchemaType::Array) {
                resolved
                    .get("items")
                    .map(|items_schema| Box::new(parse_property(items_schema, defs)))
            } else {
                None
            };

            // Recurse into nested object properties
            let (nested_props, nested_required) =
                if matches!(prop_type, HistoryJSONSchemaType::Object) {
                    let props = resolved
                        .get("properties")
                        .and_then(|p| p.as_object())
                        .map(|obj| {
                            obj.iter()
                                .map(|(k, v)| {
                                    (
                                        sanitize_tool_identifier(k),
                                        Box::new(parse_property(v, defs)),
                                    )
                                })
                                .collect::<HashMap<String, Box<HistoryJSONSchemaDefine>>>()
                        });
                    let req = resolved
                        .get("required")
                        .and_then(|r| r.as_array())
                        .map(|arr| {
                            arr.iter()
                                .filter_map(|v| v.as_str().map(sanitize_tool_identifier))
                                .collect()
                        });
                    (props, req)
                } else {
                    (None, None)
                };

            HistoryJSONSchemaDefine {
                schema_type: Some(prop_type),
                description: prop_desc,
                default: None,
                enum_values: prop_enum,
                properties: nested_props,
                required: nested_required,
                items,
            }
        }

        let props = schema_value.get("properties").and_then(|p| p.as_object())?;

        let mut nested_props: HashMap<String, Box<HistoryJSONSchemaDefine>> = HashMap::new();
        for (prop_name, prop_schema) in props {
            let sanitized_prop_name = sanitize_tool_identifier(prop_name);
            nested_props.insert(
                sanitized_prop_name,
                Box::new(parse_property(prop_schema, &defs)),
            );
        }

        Some(HistoryJSONSchemaDefine {
            schema_type: Some(HistoryJSONSchemaType::Object),
            description: if description.is_empty() {
                None
            } else {
                Some(sanitize_tool_description(description))
            },
            default: None,
            enum_values: None,
            properties: Some(nested_props),
            required: schema_value
                .get("required")
                .and_then(|r| r.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|v| v.as_str().map(sanitize_tool_identifier))
                        .collect()
                }),
            items: None,
        })
    }

    fn wrap_value_type(
        base_def: HistoryJSONSchemaDefine,
        value_type: &ValueType,
        description: &str,
    ) -> HistoryJSONSchemaDefine {
        match value_type {
            ValueType::Array | ValueType::HashSet => HistoryJSONSchemaDefine {
                schema_type: Some(HistoryJSONSchemaType::Array),
                description: if description.is_empty() {
                    None
                } else {
                    Some(description.to_string())
                },
                default: None,
                enum_values: None,
                properties: None,
                required: None,
                items: Some(Box::new(base_def)),
            },
            ValueType::HashMap => HistoryJSONSchemaDefine {
                schema_type: Some(HistoryJSONSchemaType::Object),
                description: if description.is_empty() {
                    None
                } else {
                    Some(description.to_string())
                },
                default: None,
                enum_values: None,
                properties: None,
                required: None,
                items: None,
            },
            ValueType::Normal => base_def,
        }
    }

    /// Convert a Pin to HistoryJSONSchemaDefine, handling ValueType (Array/HashSet/HashMap),
    /// pin schemas for Struct/Generic, enum values from pin options, and the default of optional pins.
    fn pin_to_schema_define(pin: &Pin, refs: &HashMap<String, String>) -> HistoryJSONSchemaDefine {
        let mut define = pin_type_schema_define(pin, refs);
        define.default = optional_pin_default(pin, refs);
        define
    }

    fn pin_type_schema_define(
        pin: &Pin,
        refs: &HashMap<String, String>,
    ) -> HistoryJSONSchemaDefine {
        let pin_description = sanitize_tool_description(&resolve_ref(&pin.description, refs));

        // Map base VariableType to schema type
        let (base_type, base_properties) = match pin.data_type {
            VariableType::String | VariableType::PathBuf | VariableType::Date => {
                (HistoryJSONSchemaType::String, None)
            }
            VariableType::Integer | VariableType::Float | VariableType::Byte => {
                (HistoryJSONSchemaType::Number, None)
            }
            VariableType::Boolean => (HistoryJSONSchemaType::Boolean, None),
            VariableType::Geometry => {
                let schema = pin
                    .schema
                    .as_deref()
                    .map(|schema| flow_like::flow::pin::resolve_schema(schema, refs))
                    .transpose()
                    .and_then(flow_like::flow::variable::geometry_kind_from_schema);
                // Invalid declarations are rejected when the board is loaded or compiled.
                // Retain a descriptive object projection for metadata inspection.
                let projection = schema.map(flow_like_types::geometry::geometry_tool_schema)
                    .unwrap_or_else(|error| flow_like_types::json::json!({"type":"object","description":error.to_string()}));
                let definition: HistoryJSONSchemaDefine =
                    flow_like_types::json::from_value(projection)
                        .expect("the shared Geometry tool projection uses supported schema fields");
                return wrap_value_type(definition, &pin.value_type, &pin_description);
            }
            VariableType::Struct | VariableType::Generic => {
                if let Some(schema_str) = &pin.schema
                    && let Some(schema_define) =
                        nested_schema_from_string(schema_str, refs, &pin_description)
                {
                    return wrap_value_type(schema_define, &pin.value_type, &pin_description);
                }
                (HistoryJSONSchemaType::Object, None)
            }
            VariableType::Execution => (HistoryJSONSchemaType::Null, None),
        };

        // Get enum values from pin options
        let enum_values = pin
            .options
            .as_ref()
            .and_then(|opts| opts.valid_values.as_ref())
            .map(|values| {
                values
                    .iter()
                    .map(|value| sanitize_tool_description(value))
                    .collect()
            });

        // Build base definition
        let base_def = HistoryJSONSchemaDefine {
            schema_type: Some(base_type.clone()),
            description: if pin_description.is_empty() {
                None
            } else {
                Some(pin_description.clone())
            },
            default: None,
            enum_values,
            properties: base_properties,
            required: None,
            items: None,
        };

        wrap_value_type(base_def, &pin.value_type, &pin_description)
    }

    let node = referenced_node.node.lock().await;
    let function_name = sanitize_tool_identifier(&node.friendly_name);
    let description = sanitize_tool_description(&resolve_ref(&node.description, refs));
    let argument_names = assign_sanitized_argument_names(
        node.pins
            .values()
            .filter(|pin| {
                pin.data_type != VariableType::Execution && pin.pin_type == PinType::Output
            })
            .map(|pin| (pin.index, pin.name.clone()))
            .collect(),
    );

    // Collect all non-execution output pins to build parameter schema
    let mut properties: HashMap<String, Box<HistoryJSONSchemaDefine>> = HashMap::new();
    let mut required: Vec<(u16, String)> = Vec::new();
    let mut has_data_pins = false;
    let mut payload_pin: Option<&Pin> = None;

    for pin in node.pins.values() {
        // Skip execution pins and input pins
        if pin.data_type == VariableType::Execution || pin.pin_type != PinType::Output {
            continue;
        }

        // Track the payload pin separately
        if pin.name == "payload" {
            payload_pin = Some(pin);
            continue;
        }

        has_data_pins = true;
        let argument_name = argument_names
            .get(&pin.name)
            .cloned()
            .unwrap_or_else(|| sanitize_tool_identifier(&pin.name));
        if !pin.is_optional() {
            required.push((pin.index, argument_name.clone()));
        }
        properties.insert(argument_name, Box::new(pin_to_schema_define(pin, refs)));
    }

    // If no data pins exist AND the event has a payload pin defined, add it to the schema
    if !has_data_pins && let Some(payload) = payload_pin {
        let payload_name = argument_names
            .get(&payload.name)
            .cloned()
            .unwrap_or_else(|| sanitize_tool_identifier(&payload.name));
        if !payload.is_optional() {
            required.push((payload.index, payload_name.clone()));
        }
        properties.insert(payload_name, Box::new(pin_to_schema_define(payload, refs)));
    }

    required.sort();
    let required: Vec<String> = required.into_iter().map(|(_, name)| name).collect();

    let parameters = HistoryFunctionParameters {
        schema_type: HistoryJSONSchemaType::Object,
        properties: if properties.is_empty() {
            None
        } else {
            Some(properties)
        },
        required: if required.is_empty() {
            None
        } else {
            Some(required)
        },
    };

    let function = HistoryFunction {
        name: function_name,
        description: if description.is_empty() {
            None
        } else {
            Some(description)
        },
        parameters,
    };

    Ok(Tool {
        tool_type: ToolType::Function,
        function,
    })
}

/// Execute a tool call by invoking the referenced function node with the provided arguments.
/// Returns the result as a JSON Value.
#[cfg(feature = "execute")]
pub async fn execute_tool_call(
    context: &mut ExecutionContext,
    referenced_node: &Arc<InternalNode>,
    tool_name: &str,
    arguments: &Value,
) -> flow_like_types::Result<Value> {
    let prepared = prepare_tool_call(context, referenced_node, tool_name, arguments).await?;
    let finished = prepared.run().await;
    finish_tool_call(context, finished, tool_name)
}

/// A function tool call with its own sub-context. Running it needs no other context, so the calls
/// of one round can run side by side.
#[cfg(feature = "execute")]
struct PreparedToolCall {
    sub_context: Box<ExecutionContext>,
    entry_values: Vec<(Arc<InternalPin>, Value)>,
}

#[cfg(feature = "execute")]
struct FinishedToolCall {
    sub_context: Box<ExecutionContext>,
    run: Result<(), InternalNodeError>,
    result: Option<Value>,
}

#[cfg(feature = "execute")]
impl PreparedToolCall {
    async fn run(mut self) -> FinishedToolCall {
        // The entry pins are shared, so they are written right before the run, not when the call
        // is prepared: calls of one function share a lane and run one after another.
        for (pin, value) in self.entry_values {
            pin.set_value(value).await;
        }
        let run = InternalNode::trigger(&mut self.sub_context, &mut None, true).await;
        let result = self.sub_context.result.clone();
        self.sub_context.end_trace();
        FinishedToolCall {
            sub_context: self.sub_context,
            run,
            result,
        }
    }
}

/// Folds a finished call into `context` and returns its result. Calls of one round are finished
/// in call order.
#[cfg(feature = "execute")]
fn finish_tool_call(
    context: &mut ExecutionContext,
    mut finished: FinishedToolCall,
    tool_name: &str,
) -> flow_like_types::Result<Value> {
    context.push_sub_context(&mut finished.sub_context);
    match finished.run {
        Ok(_) => Ok(finished
            .result
            .unwrap_or_else(|| json::json!("Tool executed successfully"))),
        Err(error) => {
            context.log_message(
                &format!("Tool {} execution FAILED: {:?}", tool_name, error),
                LogLevel::Error,
            );
            Err(anyhow!("Tool execution failed: {:?}", error))
        }
    }
}

#[cfg(feature = "execute")]
async fn prepare_tool_call(
    context: &mut ExecutionContext,
    referenced_node: &Arc<InternalNode>,
    tool_name: &str,
    arguments: &Value,
) -> flow_like_types::Result<PreparedToolCall> {
    context.log_message(
        &format!("Executing referenced function for tool {}", tool_name),
        LogLevel::Debug,
    );

    // Set the arguments as pin values on the referenced node
    let args_obj = arguments
        .as_object()
        .ok_or_else(|| anyhow!("Tool call arguments for '{}' are not an object", tool_name))?;

    let argument_names = assign_sanitized_argument_names(
        referenced_node
            .pins
            .iter()
            .filter(|pin| {
                pin.pin_type == PinType::Output && pin.data_type != VariableType::Execution
            })
            .map(|pin| (pin.index, pin.name.to_string()))
            .collect(),
    );

    let board = context.get_board().await?;
    let layer_id = {
        let node_guard = referenced_node.node.lock().await;
        node_guard.layer.clone()
    };
    // Tools in the active function share its locals across calls, with separate arguments.
    let mut sub_context = context
        .create_reference_context(referenced_node, &board)
        .await;
    sub_context.delegated = true;

    // Inject values into the override map for layer input pins so that
    // evaluate_pin_value finds them when tracing the dependency chain
    // through relay (layer) pins.
    if let Some(layer) = layer_id.as_ref().and_then(|id| board.layers.get(id)) {
        for (pin_id, pin) in &layer.pins {
            if pin.pin_type != PinType::Input || pin.data_type == VariableType::Execution {
                continue;
            }

            let sanitized_name = argument_names
                .get(&pin.name)
                .cloned()
                .unwrap_or_else(|| sanitize_tool_identifier(&pin.name));

            if let Some(value) = args_obj
                .get(&sanitized_name)
                .or_else(|| args_obj.get(&pin.name))
            {
                sub_context.override_pin_value(pin_id, value.clone());
            }
        }
    }

    // Also set values on the referenced function's OUTPUT pins (shared storage
    // + override map) so that both override-aware and non-override code paths
    // resolve correctly regardless of old/new layer format.
    let mut entry_values = Vec::new();
    for pin in referenced_node.pins.iter() {
        if pin.pin_type == PinType::Input || pin.data_type == VariableType::Execution {
            continue;
        }

        let sanitized_name = argument_names
            .get(pin.name.as_ref())
            .cloned()
            .unwrap_or_else(|| sanitize_tool_identifier(&pin.name));

        if let Some(value) = args_obj
            .get(&sanitized_name)
            .or_else(|| args_obj.get(pin.name.as_ref()))
        {
            sub_context.override_pin_value(&pin.id, value.clone());
            entry_values.push((pin.clone(), value.clone()));
        }
    }

    Ok(PreparedToolCall {
        sub_context: Box::new(sub_context),
        entry_values,
    })
}

/// Agent execution result containing the final response and updated history
#[cfg(feature = "execute")]
pub struct AgentExecutionResult {
    pub response: Response,
    pub history: History,
    pub stats: LLMUsageStats,
}

/// Trait for handling stream emissions during agent execution
#[cfg(feature = "execute")]
#[async_trait]
pub trait StreamHandler: Send + Sync {
    async fn emit_chunk(
        &self,
        context: &mut ExecutionContext,
        chunk: &ResponseChunk,
    ) -> flow_like_types::Result<()>;

    async fn finalize(&self, context: &mut ExecutionContext) -> flow_like_types::Result<()>;
}

/// Execute an agent with the given history and tool name mappings.
/// This is a non-streaming wrapper around execute_agent_streaming.
#[cfg(feature = "execute")]
pub async fn execute_agent(
    context: &mut ExecutionContext,
    agent: &Agent,
    history: History,
    tool_name_to_node: HashMap<String, Arc<InternalNode>>,
) -> flow_like_types::Result<AgentExecutionResult> {
    // Create a no-op stream state that doesn't emit chunks
    let stream_state = NoOpStreamState {};

    // Call the streaming version with the no-op handler
    execute_agent_streaming(context, agent, history, tool_name_to_node, &stream_state).await
}

/// No-op stream handler for non-streaming agent execution
#[cfg(feature = "execute")]
struct NoOpStreamState {}

#[cfg(feature = "execute")]
#[async_trait]
impl StreamHandler for NoOpStreamState {
    async fn emit_chunk(
        &self,
        _context: &mut ExecutionContext,
        _chunk: &ResponseChunk,
    ) -> flow_like_types::Result<()> {
        // Do nothing - this is for non-streaming mode
        Ok(())
    }

    async fn finalize(&self, _context: &mut ExecutionContext) -> flow_like_types::Result<()> {
        // Do nothing - this is for non-streaming mode
        Ok(())
    }
}

/// Stream handler for emitting chunks during agent execution
#[cfg(feature = "execute")]
pub struct AgentStreamState {
    parent_node_id: String,
    chunk_pin_available: bool,
    on_stream_exists: bool,
    connected_nodes: Option<Arc<DashMap<String, Arc<Mutex<ExecutionContext>>>>>,
}

#[cfg(feature = "execute")]
impl AgentStreamState {
    pub async fn new(context: &mut ExecutionContext) -> flow_like_types::Result<Self> {
        let parent_node_id = context.node.node.lock().await.id.clone();
        let chunk_pin_available = context.get_pin_by_name("chunk").await.is_ok();

        let mut on_stream_exists = false;
        let mut connected_nodes = None;

        if let Ok(on_stream_pin) = context.get_pin_by_name("on_stream").await {
            on_stream_exists = true;
            context.activate_exec_pin_ref(&on_stream_pin).await?;
            let connected = on_stream_pin.get_connected_nodes();
            if !connected.is_empty() {
                let map = Arc::new(DashMap::new());
                for node in connected {
                    let sub_context = context.create_sub_context(&node).await;
                    map.insert(
                        node.node.lock().await.id.clone(),
                        Arc::new(Mutex::new(sub_context)),
                    );
                }
                connected_nodes = Some(map);
            }
        }

        Ok(Self {
            parent_node_id,
            chunk_pin_available,
            on_stream_exists,
            connected_nodes,
        })
    }
}

#[cfg(feature = "execute")]
#[async_trait]
impl StreamHandler for AgentStreamState {
    async fn emit_chunk(
        &self,
        context: &mut ExecutionContext,
        chunk: &ResponseChunk,
    ) -> flow_like_types::Result<()> {
        if !self.chunk_pin_available && self.connected_nodes.is_none() {
            return Ok(());
        }

        if self.chunk_pin_available {
            context
                .set_pin_value("chunk", json::json!(chunk.clone()))
                .await?;
        }

        if let Some(nodes) = &self.connected_nodes {
            let mut recursion_guard = AHashSet::new();
            recursion_guard.insert(self.parent_node_id.clone());

            for entry in nodes.iter() {
                let (id, sub_context) = entry.pair();
                let mut sub_context = sub_context.lock().await;
                let mut guard = Some(recursion_guard.clone());
                let run = InternalNode::trigger(&mut sub_context, &mut guard, true).await;
                sub_context.end_trace();
                if let Err(err) = run {
                    context.log_message(
                        &format!("Stream-connected node {} failed: {:?}", id, err),
                        LogLevel::Error,
                    );
                }
            }
        }

        Ok(())
    }

    async fn finalize(&self, context: &mut ExecutionContext) -> flow_like_types::Result<()> {
        if self.on_stream_exists {
            context.deactivate_exec_pin("on_stream").await?;
        }

        if let Some(nodes) = &self.connected_nodes {
            for entry in nodes.iter() {
                let (_, sub_context) = entry.pair();
                let mut sub_context = sub_context.lock().await;
                sub_context.end_trace();
                context.push_sub_context(&mut sub_context);
            }
        }

        Ok(())
    }
}

#[cfg(feature = "execute")]
fn ui_patterns_tool_definition() -> ToolDefinition {
    let names: Vec<&str> = CHAT_UI_PATTERNS.iter().map(|(name, _)| *name).collect();
    ToolDefinition {
        name: CHAT_UI_PATTERNS_TOOL.to_string(),
        description: "Returns the layout recipe and an example for one kind of `a2ui` reply. \
                      Load it before the first fence of that kind in a conversation."
            .to_string(),
        parameters: json::json!({
            "type": "object",
            "additionalProperties": false,
            "properties": {
                "pattern": { "type": "string", "enum": names, "description": "The kind of reply to build." }
            },
            "required": ["pattern"]
        }),
    }
}

#[cfg(feature = "execute")]
fn ui_patterns_result(arguments: &Value) -> Value {
    let pattern = arguments
        .get("pattern")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default();
    match chat_ui_pattern(pattern) {
        Some(recipe) => json::json!(recipe),
        None => {
            let names: Vec<&str> = CHAT_UI_PATTERNS.iter().map(|(name, _)| *name).collect();
            json::json!({
                "error": format!(
                    "Unknown {CHAT_UI_PATTERNS_TOOL} pattern '{pattern}'. Valid patterns: {}",
                    names.join(", ")
                )
            })
        }
    }
}

/// Execute an agent with streaming support.
/// Emits chunks through the provided stream state as the agent generates responses.
#[cfg(feature = "execute")]
pub async fn execute_agent_streaming(
    context: &mut ExecutionContext,
    agent: &Agent,
    history: History,
    tool_name_to_node: HashMap<String, Arc<InternalNode>>,
    stream_state: &dyn StreamHandler,
) -> flow_like_types::Result<AgentExecutionResult> {
    let system_prompt = agent
        .get_system_prompt()
        .unwrap_or_else(|| "You are a helpful assistant with access to tools.".to_string());
    // The whole system prompt is fixed for the run, so Anthropic caches it as the stable head.
    prompt_cache::with_stable_system_prefix(
        system_prompt.clone(),
        run_agent(
            context,
            agent,
            history,
            tool_name_to_node,
            stream_state,
            &system_prompt,
        ),
    )
    .await
}

/// Model and tool time of one agent run, for the run log.
#[cfg(feature = "execute")]
#[derive(Default)]
struct RunClock {
    rounds: u32,
    model_ms: u64,
    first_token_ms: u64,
    tool_ms: u64,
    dispatch_ms: u64,
    early_calls: u32,
    prompt_tokens: u64,
    cached_tokens: u64,
    round_acted: bool,
    done_checks: u32,
    done_check_ms: u64,
    done_probability: Option<f64>,
    verified_early: bool,
}

#[cfg(feature = "execute")]
impl RunClock {
    fn model_call(&mut self, timing: &CallTiming, usage: &ResponseUsage) {
        self.rounds += 1;
        self.model_ms += timing.duration_ms;
        self.first_token_ms += timing.ttft_ms.unwrap_or(timing.duration_ms);
        self.prompt_tokens += u64::from(usage.prompt_tokens);
        self.cached_tokens += usage
            .prompt_tokens_details
            .as_ref()
            .and_then(|details| details.cached_tokens)
            .map_or(0, u64::from);
    }

    fn log(&self, context: &mut ExecutionContext, total_ms: u64) {
        let cached_percent = (self.cached_tokens * 100)
            .checked_div(self.prompt_tokens)
            .unwrap_or(0);
        context.log_message(
            &format!(
                "Agent latency: {} ms over {} round(s); model {} ms (waiting for first tokens {} ms), tools {} ms, calls waiting after the model named them {} ms, {} call(s) started while the model was answering; {} prompt tokens, {} read from cache ({}%)",
                total_ms,
                self.rounds,
                self.model_ms,
                self.first_token_ms,
                self.tool_ms,
                self.dispatch_ms,
                self.early_calls,
                self.prompt_tokens,
                self.cached_tokens,
                cached_percent
            ),
            LogLevel::Info,
        );
        if self.done_checks > 0 {
            let probability = self
                .done_probability
                .map_or_else(|| "none".to_string(), |p| format!("{p:.2}"));
            context.log_message(
                &format!(
                    "Early done check: asked {} time(s), {} ms held, last probability {}, {}",
                    self.done_checks,
                    self.done_check_ms,
                    probability,
                    if self.verified_early {
                        "ended the run as verified complete"
                    } else {
                        "never ended the run"
                    }
                ),
                LogLevel::Info,
            );
        }
    }
}

/// Function tools by the name the model sees. `aliases` holds the names the agent node
/// registered (node type and friendly name), which the model may still use.
#[cfg(feature = "execute")]
struct FunctionTools {
    by_name: HashMap<String, Arc<InternalNode>>,
    node_ids: std::collections::HashSet<String>,
    aliases: HashMap<String, Arc<InternalNode>>,
    concurrency: HashMap<String, ToolConcurrency>,
}

#[cfg(feature = "execute")]
impl FunctionTools {
    fn new(aliases: HashMap<String, Arc<InternalNode>>) -> Self {
        Self {
            by_name: HashMap::new(),
            node_ids: std::collections::HashSet::new(),
            aliases,
            concurrency: HashMap::new(),
        }
    }

    fn get(&self, name: &str) -> Option<&Arc<InternalNode>> {
        self.by_name.get(name).or_else(|| self.aliases.get(name))
    }

    /// Definitions of the registered functions, sorted by tool name and node id so the tool list
    /// is the same on every run.
    async fn definitions(
        &mut self,
        refs: &HashMap<String, String>,
    ) -> flow_like_types::Result<Vec<ToolDefinition>> {
        let mut generated = Vec::new();
        let nodes: Vec<Arc<InternalNode>> = self.aliases.values().cloned().collect();
        for node in nodes {
            let id = node.node.lock().await.id.clone();
            if self.node_ids.contains(&id) {
                continue;
            }
            let tool = generate_tool_from_function(&node, refs).await?;
            self.node_ids.insert(id.clone());
            generated.push((id, tool, node));
        }
        generated.sort_by(|(left_id, left, _), (right_id, right, _)| {
            left.function
                .name
                .cmp(&right.function.name)
                .then_with(|| left_id.cmp(right_id))
        });
        Ok(generated
            .into_iter()
            .filter_map(|(_, tool, node)| self.add(&tool, node))
            .collect())
    }

    /// Adds a function the lazy tool search found. `None` when its node or name is taken.
    async fn discover(
        &mut self,
        node: Arc<InternalNode>,
        refs: &HashMap<String, String>,
    ) -> Option<flow_like_types::Result<ToolDefinition>> {
        let id = node.node.lock().await.id.clone();
        if self.node_ids.contains(&id) {
            return None;
        }
        let tool = match generate_tool_from_function(&node, refs).await {
            Ok(tool) => tool,
            Err(error) => return Some(Err(error)),
        };
        self.node_ids.insert(id);
        self.add(&tool, node).map(Ok)
    }

    fn add(&mut self, tool: &Tool, node: Arc<InternalNode>) -> Option<ToolDefinition> {
        let name = tool.function.name.clone();
        if self.by_name.contains_key(&name) {
            return None;
        }
        self.by_name.insert(name, node);
        Some(tool_definition(tool))
    }

    async fn concurrency(
        &mut self,
        node: &Arc<InternalNode>,
        board: &Board,
        catalog: &FlowNodeRegistryInner,
    ) -> ToolConcurrency {
        let (id, layer) = {
            let guard = node.node.lock().await;
            (guard.id.clone(), guard.layer.clone())
        };
        self.concurrency
            .entry(id)
            .or_insert_with_key(|id| {
                tool_calls::function_concurrency(board, id, layer.as_deref(), catalog)
            })
            .clone()
    }
}

/// How a tool call of the round is served.
#[cfg(feature = "execute")]
enum Dispatch {
    Ready(Value),
    Function(Arc<InternalNode>, ToolConcurrency),
    Mcp(mcp::McpRoute),
    LazySearch,
    Memory,
}

#[cfg(feature = "execute")]
impl Dispatch {
    fn acts(&self) -> bool {
        match self {
            Dispatch::Function(_, concurrency) => *concurrency != ToolConcurrency::ReadOnly,
            Dispatch::Mcp(route) => !route.read_only,
            Dispatch::Ready(_) | Dispatch::LazySearch | Dispatch::Memory => false,
        }
    }

    fn concurrency(&self) -> ToolConcurrency {
        match self {
            Dispatch::Ready(_) => ToolConcurrency::ReadOnly,
            Dispatch::Function(_, concurrency) => concurrency.clone(),
            Dispatch::Mcp(route) if route.read_only => ToolConcurrency::ReadOnly,
            Dispatch::Mcp(_) | Dispatch::LazySearch | Dispatch::Memory => {
                ToolConcurrency::Exclusive
            }
        }
    }
}

/// A tool call ready to run without the execution context.
#[cfg(feature = "execute")]
enum Job {
    Ready(Value),
    Function(PreparedToolCall),
    Mcp(mcp::McpRoute, Value),
}

#[cfg(feature = "execute")]
enum Finished {
    Ready(Value),
    Function(FinishedToolCall),
    Mcp(mcp::McpRoute, mcp::McpCallResult),
}

#[cfg(feature = "execute")]
impl Job {
    async fn run(self) -> Finished {
        match self {
            Job::Ready(value) => Finished::Ready(value),
            Job::Function(prepared) => Finished::Function(prepared.run().await),
            Job::Mcp(route, arguments) => {
                let result = mcp::call(&route, &arguments).await;
                Finished::Mcp(route, result)
            }
        }
    }
}

/// The job for a call that needs no execution context while it runs. A function whose
/// sub-context cannot be built comes back as its error result.
#[cfg(feature = "execute")]
async fn prepare_job(
    context: &mut ExecutionContext,
    dispatch: &Dispatch,
    call: &PlannedCall,
) -> Result<Job, Value> {
    match dispatch {
        Dispatch::Ready(value) => Ok(Job::Ready(value.clone())),
        Dispatch::Function(node, _) => {
            prepare_tool_call(context, node, &call.name, &call.arguments)
                .await
                .map(Job::Function)
                .map_err(|error| json::json!(format!("Error: {:?}", error)))
        }
        Dispatch::Mcp(route) => Ok(Job::Mcp(route.clone(), call.arguments.clone())),
        Dispatch::LazySearch | Dispatch::Memory => Err(json::json!({
            "error": format!("Tool '{}' needs the run's context and cannot run as a job", call.name)
        })),
    }
}

/// Runs one lane's calls in order. Returns each call's index, result and start time.
#[cfg(feature = "execute")]
async fn run_lane(jobs: Vec<(usize, Job)>) -> Vec<(usize, Finished, Instant)> {
    let mut finished = Vec::with_capacity(jobs.len());
    for (index, job) in jobs {
        let started = Instant::now();
        finished.push((index, job.run().await, started));
    }
    finished
}

#[cfg(feature = "execute")]
type LaneRun = futures::future::BoxFuture<'static, Vec<(usize, Finished, Instant)>>;

/// The early calls in `wanted` (internal call id to the call's place in the round), as finished
/// MCP calls of the round.
#[cfg(feature = "execute")]
fn early_results(
    early: mcp::EarlyCalls,
    wanted: HashMap<String, usize>,
    dispatches: &[Dispatch],
) -> impl Future<Output = Vec<(usize, Finished, Instant)>> + Send + 'static {
    let routes: HashMap<usize, mcp::McpRoute> = wanted
        .values()
        .filter_map(|index| match &dispatches[*index] {
            Dispatch::Mcp(route) => Some((*index, route.clone())),
            _ => None,
        })
        .collect();
    async move {
        early
            .results(wanted)
            .await
            .into_iter()
            .filter_map(|(index, result, started)| {
                let route = routes.get(&index)?.clone();
                Some((index, Finished::Mcp(route, result), started))
            })
            .collect()
    }
}

/// What the agent can call in one run.
#[cfg(feature = "execute")]
struct RunTools {
    definitions: Vec<ToolDefinition>,
    functions: FunctionTools,
    mcp: mcp::McpServers,
    board: Arc<Board>,
    catalog: Arc<FlowNodeRegistryInner>,
    deliver_images: bool,
    next_image_index: usize,
}

#[cfg(feature = "execute")]
impl RunTools {
    /// Read-only MCP tools a call may start for while the model still answers. A name a function
    /// tool answers is left out, because the function is what the call runs.
    fn early_routes(&self) -> HashMap<String, mcp::McpRoute> {
        self.mcp
            .routes
            .iter()
            .filter(|(name, route)| route.read_only && self.functions.get(name).is_none())
            .map(|(name, route)| (name.clone(), route.clone()))
            .collect()
    }

    /// Runs the round's calls by their schedule and returns their outputs in call order. The
    /// leading calls `early` started with the arguments the round settled on are not run again;
    /// an early result never stands for a call ordered after one that may change something.
    async fn run_round(
        &mut self,
        context: &mut ExecutionContext,
        agent: &Agent,
        planned: &[PlannedCall],
        early: mcp::EarlyCalls,
        clock: &mut RunClock,
    ) -> Vec<(Value, Vec<IndexedImage>)> {
        let mut dispatches = Vec::with_capacity(planned.len());
        for call in planned {
            dispatches.push(self.dispatch(context, agent, call).await);
        }
        clock.round_acted = dispatches.iter().any(Dispatch::acts);
        let concurrency: Vec<ToolConcurrency> =
            dispatches.iter().map(Dispatch::concurrency).collect();
        let mut outputs: Vec<Option<(Value, Vec<IndexedImage>)>> =
            (0..planned.len()).map(|_| None).collect();
        let early_indices: HashMap<usize, String> = planned
            .iter()
            .enumerate()
            .take_while(|(index, call)| {
                matches!(dispatches[*index], Dispatch::Mcp(_))
                    && early.covers(&call.internal_call_id, &call.name, &call.arguments)
            })
            .map(|(index, call)| (index, call.internal_call_id.clone()))
            .collect();
        clock.early_calls += early_indices.len() as u32;
        let mut early = (!early_indices.is_empty()).then_some(early);
        for step in tool_calls::schedule(&concurrency) {
            let lanes = match step {
                Step::Alone(index)
                    if matches!(dispatches[index], Dispatch::LazySearch | Dispatch::Memory) =>
                {
                    clock.dispatch_ms += elapsed_ms(planned[index].known_at, Instant::now());
                    let output = self
                        .run_with_context(context, agent, &dispatches[index], &planned[index])
                        .await;
                    outputs[index] = Some((output, Vec::new()));
                    continue;
                }
                Step::Alone(index) => vec![vec![index]],
                Step::Together(lanes) => lanes,
            };

            let mut runs: Vec<LaneRun> = Vec::with_capacity(lanes.len() + 1);
            let mut from_early: HashMap<String, usize> = HashMap::new();
            for lane in lanes {
                let mut lane_jobs = Vec::with_capacity(lane.len());
                for index in lane {
                    if early.is_some()
                        && let Some(internal_call_id) = early_indices.get(&index)
                    {
                        from_early.insert(internal_call_id.clone(), index);
                        continue;
                    }
                    match prepare_job(context, &dispatches[index], &planned[index]).await {
                        Ok(job) => lane_jobs.push((index, job)),
                        Err(output) => outputs[index] = Some((output, Vec::new())),
                    }
                }
                if !lane_jobs.is_empty() {
                    runs.push(Box::pin(run_lane(lane_jobs)));
                }
            }
            let mut limit = tool_calls::MAX_PARALLEL_TOOL_CALLS;
            if !from_early.is_empty()
                && let Some(early) = early.take()
            {
                runs.push(Box::pin(early_results(early, from_early, &dispatches)));
                limit += 1;
            }
            let mut finished: Vec<(usize, Finished, Instant)> = futures::stream::iter(runs)
                .buffer_unordered(limit)
                .collect::<Vec<_>>()
                .await
                .into_iter()
                .flatten()
                .collect();
            finished.sort_by_key(|(index, _, _)| *index);
            for (index, result, started) in finished {
                clock.dispatch_ms += elapsed_ms(planned[index].known_at, started);
                outputs[index] = Some(self.output(context, &planned[index].name, result).await);
            }
        }
        outputs
            .into_iter()
            .zip(planned)
            .map(|(output, call)| {
                output.unwrap_or_else(|| {
                    (
                        json::json!({ "error": format!("Tool '{}' did not run", call.name) }),
                        Vec::new(),
                    )
                })
            })
            .collect()
    }

    async fn dispatch(
        &mut self,
        context: &mut ExecutionContext,
        agent: &Agent,
        call: &PlannedCall,
    ) -> Dispatch {
        if let Some(reason) = &call.argument_error {
            context.log_message(
                &format!("Tool '{}' was not run: {}", call.name, reason),
                LogLevel::Warn,
            );
            return Dispatch::Ready(tool_calls::rejected_arguments(&call.name, reason));
        }
        if let Some(node) = self.functions.get(&call.name).cloned() {
            let concurrency = self
                .functions
                .concurrency(&node, &self.board, &self.catalog)
                .await;
            return Dispatch::Function(node, concurrency);
        }
        if let Some(route) = self.mcp.routes.get(&call.name) {
            context.log_message(
                &format!(
                    "Calling MCP tool '{}' with arguments {}",
                    call.name, call.arguments
                ),
                LogLevel::Debug,
            );
            return Dispatch::Mcp(route.clone());
        }
        if call.name == "think" && agent.thinking_enabled {
            let thought = call
                .arguments
                .get("thought")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            context.log_message(
                &format!("Think tool called with thought: {}", thought),
                LogLevel::Debug,
            );
            return Dispatch::Ready(json::json!(format!("<think>{}</think>", thought)));
        }
        if call.name == "_lazy_search_tools" && !agent.lazy_function_refs.is_empty() {
            return Dispatch::LazySearch;
        }
        if call.name == CHAT_UI_PATTERNS_TOOL && agent.generative_ui {
            return Dispatch::Ready(ui_patterns_result(&call.arguments));
        }
        if call.name.starts_with("_memory_") && agent.memory.is_some() {
            return Dispatch::Memory;
        }
        context.log_message(
            &format!(
                "Tool '{}' not found in referenced functions or MCP servers",
                call.name
            ),
            LogLevel::Warn,
        );
        let mut available: Vec<String> = self
            .definitions
            .iter()
            .map(|tool| tool.name.clone())
            .collect();
        available.extend(self.mcp.routes.keys().cloned());
        if agent.thinking_enabled {
            available.push("think".to_string());
        }
        Dispatch::Ready(tool_calls::unknown_tool(&call.name, &available))
    }

    /// Lazy tool search and memory tools, which work on the run's context and tool list.
    async fn run_with_context(
        &mut self,
        context: &mut ExecutionContext,
        agent: &Agent,
        dispatch: &Dispatch,
        call: &PlannedCall,
    ) -> Value {
        if !matches!(dispatch, Dispatch::LazySearch) {
            return handle_memory_tool_call(context, agent, &call.name, &call.arguments)
                .await
                .unwrap_or_else(|e| json::json!({ "error": format!("{}", e) }));
        }
        let query = call
            .arguments
            .get("query")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let limit = call
            .arguments
            .get("limit")
            .and_then(|v| v.as_u64())
            .unwrap_or(5)
            .min(20) as usize;
        handle_lazy_tool_search(
            context,
            agent,
            &query,
            limit,
            &mut self.definitions,
            &mut self.functions,
            &self.board.refs,
        )
        .await
        .unwrap_or_else(|e| json::json!({ "error": format!("Lazy tool search failed: {}", e) }))
    }

    /// The tool result the model receives for a finished call.
    async fn output(
        &mut self,
        context: &mut ExecutionContext,
        name: &str,
        finished: Finished,
    ) -> (Value, Vec<IndexedImage>) {
        match finished {
            Finished::Ready(value) => (value, Vec::new()),
            Finished::Function(finished) => match finish_tool_call(context, finished, name) {
                Ok(value) => {
                    tool_images::extract_tool_images(
                        context,
                        value,
                        ToolResultOrigin::FlowFunction,
                        self.deliver_images,
                        &mut self.next_image_index,
                    )
                    .await
                }
                Err(error) => (json::json!(format!("Error: {:?}", error)), Vec::new()),
            },
            Finished::Mcp(route, result) => {
                mcp::output(
                    context,
                    name,
                    &route,
                    result,
                    self.deliver_images,
                    &mut self.next_image_index,
                )
                .await
            }
        }
    }
}

/// One tool call of a round, with arguments checked.
#[cfg(feature = "execute")]
struct PlannedCall {
    id: String,
    call_id: Option<String>,
    name: String,
    arguments: Value,
    argument_error: Option<String>,
    known_at: Instant,
    internal_call_id: String,
}

/// The tool calls in `contents`, in order. Arguments that are not a JSON object are replaced by
/// `{}` in the assistant message, so the next request stays valid, and the call is answered
/// with an error instead of being run.
#[cfg(feature = "execute")]
fn plan_tool_calls(
    contents: &mut [AssistantContent],
    round_calls: &[model_round::RoundCall],
) -> Vec<PlannedCall> {
    let mut round_calls = round_calls.iter();
    contents
        .iter_mut()
        .filter_map(|content| match content {
            AssistantContent::ToolCall(call) => Some(call),
            _ => None,
        })
        .map(|call| {
            let (arguments, argument_error) =
                match tool_calls::object_arguments(&call.function.arguments) {
                    Ok(arguments) => (arguments, None),
                    Err(reason) => (json::json!({}), Some(reason)),
                };
            call.function.arguments = arguments.clone();
            let round_call = round_calls.next();
            PlannedCall {
                id: call.id.clone(),
                call_id: call.call_id.clone(),
                name: call.function.name.clone(),
                arguments,
                argument_error,
                known_at: round_call.map_or_else(Instant::now, |round_call| round_call.known_at),
                internal_call_id: round_call
                    .map(|round_call| round_call.internal_call_id.clone())
                    .unwrap_or_default(),
            }
        })
        .collect()
}

#[cfg(feature = "execute")]
async fn run_agent(
    context: &mut ExecutionContext,
    agent: &Agent,
    history: History,
    tool_name_to_node: HashMap<String, Arc<InternalNode>>,
    stream_state: &dyn StreamHandler,
    system_prompt: &str,
) -> flow_like_types::Result<AgentExecutionResult> {
    let model_display_name = agent
        .model_display_name
        .clone()
        .or_else(|| agent.model.meta.get("en").map(|meta| meta.name.clone()))
        .unwrap_or_else(|| agent.model.id.clone());

    let agent_builder = agent
        .model
        .agent(context, &Some(history.clone()))
        .await?
        .preamble(system_prompt);
    let mcp_servers = mcp::connect_servers(context, agent).await;

    let mut tool_iter = mcp_servers.toolsets.iter().cloned();
    let rig_agent = if let Some((tools, peer)) = tool_iter.next() {
        let mut simple_builder = agent_builder.rmcp_tools(tools, peer);
        for (tools, peer) in tool_iter {
            simple_builder = simple_builder.rmcp_tools(tools, peer);
        }
        // Add ThinkTool if thinking is enabled for the agent
        if agent.thinking_enabled {
            simple_builder = simple_builder.tool(ThinkTool);
        }
        simple_builder.build()
    } else {
        // No MCP tools, check if we need to add ThinkTool
        if agent.thinking_enabled {
            agent_builder.tool(ThinkTool).build()
        } else {
            agent_builder.build()
        }
    };

    let board = context.get_board().await?;
    let catalog = context
        .app_state
        .node_registry
        .read()
        .await
        .node_registry
        .clone();
    let mut tool_definitions: Vec<ToolDefinition> =
        agent.tools.iter().map(tool_definition).collect();
    let mut functions = FunctionTools::new(tool_name_to_node);
    tool_definitions.extend(functions.definitions(&board.refs).await?);

    let mut seen_tool_names = std::collections::HashSet::new();
    tool_definitions.retain(|tool| seen_tool_names.insert(tool.name.clone()));

    // Expose the lazy-search meta-tool when the agent has indexed tool pools
    if !agent.lazy_function_refs.is_empty() {
        tool_definitions.push(ToolDefinition {
            name: "_lazy_search_tools".to_string(),
            description:
                "Search for available tools by describing what you need to do. \
                 Call this whenever you need a capability that you don't see in your current tool list. \
                 The matching tools will be added to your available tools for subsequent calls."
                    .to_string(),
            parameters: json::json!({
                "type": "object",
                "properties": {
                    "query": {
                        "type": "string",
                        "description": "Description of what you need to do or what kind of tool you are looking for"
                    },
                    "limit": {
                        "type": "integer",
                        "description": "Maximum number of tools to return (default: 5)"
                    }
                },
                "required": ["query"]
            }),
        });
    }

    if agent.generative_ui {
        tool_definitions.push(ui_patterns_tool_definition());
    }

    // Expose built-in memory tools when the agent has a memory config
    if agent.memory.is_some() {
        tool_definitions.push(ToolDefinition {
            name: "_memory_search".to_string(),
            description:
                "Search persistent memory for relevant context. Call this at the start of conversations \
                 and whenever you need to recall previously stored information."
                    .to_string(),
            parameters: json::json!({
                "type": "object",
                "properties": {
                    "query": {
                        "type": "string",
                        "description": "Search query text for vector similarity and/or full-text search"
                    },
                    "role_filter": {
                        "type": "string",
                        "enum": ["user", "assistant", "observation", "summary", "context"],
                        "description": "Optional: only return memories with this role"
                    }
                },
                "required": ["query"]
            }),
        });
        tool_definitions.push(ToolDefinition {
            name: "_memory_store".to_string(),
            description:
                "Store an observation in persistent memory. Use this to remember important facts, \
                 user preferences, decisions, and context worth preserving across conversations. \
                 If the user explicitly asks you to remember something, call this tool immediately."
                    .to_string(),
            parameters: json::json!({
                "type": "object",
                "properties": {
                    "content": {
                        "type": "string",
                        "description": "Text content to store as a memory observation"
                    },
                    "role": {
                        "type": "string",
                        "enum": ["user", "assistant", "observation"],
                        "description": "Role label for the memory entry (default: observation)"
                    }
                },
                "required": ["content"]
            }),
        });
        tool_definitions.push(ToolDefinition {
            name: "_memory_compress".to_string(),
            description:
                "Compress accumulated non-summary memory observations into a concise summary. \
                 This is normally automatic; call it only when explicitly asked to compact memory \
                 or after storing many related observations."
                    .to_string(),
            parameters: json::json!({
                "type": "object",
                "properties": {}
            }),
        });
    }

    // Normalize tool schema strings to remove escaped quotes that cause
    // OpenAI strict mode validation failures (e.g. \" in descriptions/enum values)
    for tool_def in &mut tool_definitions {
        normalize_json_schema_strings(&mut tool_def.parameters);
    }
    let mut tools = RunTools {
        definitions: tool_definitions,
        functions,
        mcp: mcp_servers,
        board,
        catalog,
        deliver_images: agent.model.is_multimodal(),
        next_image_index: 1,
    };

    let (prompt, history_msgs) = history
        .extract_prompt_and_history()
        .map_err(|e| anyhow!("Failed to convert history: {e}"))?;

    {
        let prompt_role = match &prompt {
            rig::message::Message::System { .. } => "System",
            rig::message::Message::User { .. } => "User",
            rig::message::Message::Assistant { .. } => "Assistant",
        };
        let mut history_summary = format!(
            "Input history: {} messages, prompt role: {}",
            history_msgs.len(),
            prompt_role
        );
        for (i, msg) in history_msgs.iter().enumerate() {
            match msg {
                rig::message::Message::System { .. } => {
                    history_summary.push_str(&format!("\n  history[{}]: System", i));
                }
                rig::message::Message::User { content } => {
                    let tool_ids: Vec<String> = content
                        .iter()
                        .filter_map(|c| {
                            if let rig::message::UserContent::ToolResult(tr) = c {
                                Some(tr.id.clone())
                            } else {
                                None
                            }
                        })
                        .collect();
                    if tool_ids.is_empty() {
                        history_summary.push_str(&format!("\n  history[{}]: User(text)", i));
                    } else {
                        history_summary.push_str(&format!(
                            "\n  history[{}]: User(ToolResult ids={:?})",
                            i, tool_ids
                        ));
                    }
                }
                rig::message::Message::Assistant { content, .. } => {
                    let tool_call_ids: Vec<String> = content
                        .iter()
                        .filter_map(|c| {
                            if let rig::message::AssistantContent::ToolCall(tc) = c {
                                Some(format!("{}:{}", tc.function.name, tc.id))
                            } else {
                                None
                            }
                        })
                        .collect();
                    if tool_call_ids.is_empty() {
                        history_summary.push_str(&format!("\n  history[{}]: Assistant(text)", i));
                    } else {
                        history_summary.push_str(&format!(
                            "\n  history[{}]: Assistant(tool_calls={:?})",
                            i, tool_call_ids
                        ));
                    }
                }
            }
        }
        context.log_message(&history_summary, LogLevel::Debug);
    }

    // Filter out tool-related messages to start fresh
    // We need to ensure tool results always follow their corresponding tool calls
    // The safest approach is to remove all tool-related messages from input history
    let mut current_history: Vec<rig::message::Message> = Vec::new();
    let mut pending_tool_call_ids: std::collections::HashSet<String> =
        std::collections::HashSet::new();

    for msg in history_msgs {
        match &msg {
            rig::message::Message::System { .. } => {
                current_history.push(msg);
            }
            rig::message::Message::User { content } => {
                let tool_result_ids: Vec<String> = content
                    .iter()
                    .filter_map(|c| {
                        if let rig::message::UserContent::ToolResult(tr) = c {
                            Some(tr.id.clone())
                        } else {
                            None
                        }
                    })
                    .collect();

                if tool_result_ids.is_empty() {
                    current_history.push(msg);
                } else {
                    let any_matched = tool_result_ids
                        .iter()
                        .any(|id| pending_tool_call_ids.contains(id));
                    if any_matched {
                        for id in &tool_result_ids {
                            pending_tool_call_ids.remove(id);
                        }
                        current_history.push(msg);
                    } else {
                        context.log_message(
                            &format!(
                                "Dropped orphaned tool result (ids={:?}, pending={:?})",
                                tool_result_ids, pending_tool_call_ids
                            ),
                            LogLevel::Debug,
                        );
                    }
                }
            }
            rig::message::Message::Assistant { content, .. } => {
                for c in content.iter() {
                    if let rig::message::AssistantContent::ToolCall(tc) = c {
                        pending_tool_call_ids.insert(tc.id.clone());
                    }
                }
                current_history.push(msg);
            }
        }
    }

    // Remove any trailing assistant messages with tool calls that don't have results
    // (iterate backwards and remove until we find a non-tool-call message)
    let pre_trim_len = current_history.len();
    while let Some(last) = current_history.last() {
        if let rig::message::Message::Assistant { content, .. } = last {
            let has_tool_calls = content
                .iter()
                .any(|c| matches!(c, rig::message::AssistantContent::ToolCall(_)));
            if has_tool_calls {
                current_history.pop();
                continue;
            }
        }
        break;
    }
    if current_history.len() != pre_trim_len {
        context.log_message(
            &format!(
                "Trimmed {} trailing orphaned tool-call messages",
                pre_trim_len - current_history.len()
            ),
            LogLevel::Debug,
        );
    }
    prune_tool_images_in_flight(context, &mut current_history);
    context.log_message(
        &format!(
            "Filtered history: {} messages sent to LLM",
            current_history.len()
        ),
        LogLevel::Debug,
    );

    // Apply initial context management if infinite context mode is enabled
    let max_context_tokens = agent
        .max_context_tokens
        .unwrap_or(DEFAULT_MAX_CONTEXT_TOKENS);

    let mut full_history = history.clone();
    let mut iteration = 0;
    let agent_start = Instant::now();
    let mut clock = RunClock::default();
    let mut accumulated_stats = LLMUsageStats {
        usage: ResponseUsage::default(),
        model: Some(model_display_name.clone()),
        duration_ms: None,
        iterations: None,
        calls: vec![],
        ..Default::default()
    };

    if agent.infinite_context {
        current_history = apply_context_budget(
            context,
            agent,
            current_history,
            max_context_tokens,
            &mut accumulated_stats,
            "from initial history",
        )
        .await?;
    }

    // Follow rig's pattern: prompt is always the last message in current_history,
    // and everything before it is the chat history. This ensures that after tool
    // results are appended, the tool result becomes the new "prompt" and the
    // original user message stays in history rather than being re-appended at the end.
    let task = done_check::task_text(&prompt);
    let mut judge: Option<Option<Arc<dyn SystemOneModelLogic>>> = None;
    let mut pending_check: Option<SystemOneRequest> = None;
    let mut last_text: Option<String> = None;
    let early_done = done_check::threshold(agent.early_done_threshold);
    current_history.push(prompt);

    loop {
        if iteration >= agent.max_iterations {
            clock.log(context, agent_start.elapsed().as_millis() as u64);
            return Err(anyhow!(
                "Max recursion limit ({}) reached",
                agent.max_iterations
            ));
        }

        // Split: last message = prompt, everything before = history
        let current_prompt = current_history
            .last()
            .cloned()
            .expect("current_history should always have at least one message");
        let history_slice = current_history[..current_history.len() - 1].to_vec();

        {
            let mut iter_summary = format!(
                "=== Iteration {} === current_history: {} messages (history: {}, prompt: 1)",
                iteration,
                current_history.len(),
                history_slice.len()
            );
            for (i, msg) in current_history.iter().enumerate() {
                match msg {
                    rig::message::Message::System { .. } => {
                        iter_summary.push_str(&format!("\n  current[{}]: System", i));
                    }
                    rig::message::Message::User { content } => {
                        let ids: Vec<_> = content
                            .iter()
                            .filter_map(|c| {
                                if let rig::message::UserContent::ToolResult(tr) = c {
                                    Some(tr.id.clone())
                                } else {
                                    None
                                }
                            })
                            .collect();
                        if ids.is_empty() {
                            iter_summary.push_str(&format!("\n  current[{}]: User", i));
                        } else {
                            iter_summary.push_str(&format!(
                                "\n  current[{}]: ToolResult(ids={:?})",
                                i, ids
                            ));
                        }
                    }
                    rig::message::Message::Assistant { content, .. } => {
                        let tc: Vec<_> = content
                            .iter()
                            .filter_map(|c| {
                                if let rig::message::AssistantContent::ToolCall(tc) = c {
                                    Some(format!("{}:{}", tc.function.name, tc.id))
                                } else {
                                    None
                                }
                            })
                            .collect();
                        if tc.is_empty() {
                            iter_summary.push_str(&format!("\n  current[{}]: Assistant(text)", i));
                        } else {
                            iter_summary.push_str(&format!(
                                "\n  current[{}]: Assistant(calls={:?})",
                                i, tc
                            ));
                        }
                    }
                }
            }
            context.log_message(&iter_summary, LogLevel::Debug);
        }

        let mut request = rig_agent
            .completion(current_prompt, history_slice)
            .await
            .map_err(|e| anyhow!("Agent completion failed: {}", e))?;

        if !tools.definitions.is_empty() {
            request = request.tools(tools.definitions.clone());
        }

        let sent_at = Instant::now();
        let mut early = mcp::EarlyCalls::default();
        let held_check = pending_check.take();
        let early_routes = if held_check.is_some() {
            HashMap::new()
        } else {
            tools.early_routes()
        };
        let round = async {
            let stream = request
                .stream()
                .await
                .map_err(|e| anyhow!("Failed to start completion stream: {}", e))?;
            model_round::stream_round(
                context,
                stream_state,
                stream,
                &model_display_name,
                sent_at,
                &mut early,
                &early_routes,
            )
            .await
        };
        let streamed = match (held_check, judge.clone().flatten(), early_done) {
            (Some(check), Some(judge_model), Some(threshold)) => {
                let held_at = Instant::now();
                let held = step_done::hold(
                    round,
                    async { step_done::ask(judge_model.as_ref(), &check).await },
                    threshold,
                    done_check::round_acts,
                )
                .await;
                clock.done_checks += 1;
                clock.done_check_ms += elapsed_ms(held_at, Instant::now());
                match held {
                    step_done::Held::Verified(probability) => {
                        clock.done_probability = Some(probability);
                        clock.verified_early = true;
                        context.log_message(
                            &format!(
                                "Early done check: probability {probability:.2} reached the threshold {threshold:.2}; the held round was dropped before it acted"
                            ),
                            LogLevel::Info,
                        );
                        let text = done_check::verified_text(last_text);
                        full_history.push_message(assistant_text(text.clone()));
                        return Ok(finish_run(
                            context,
                            Response::from_text(text, &model_display_name),
                            full_history,
                            accumulated_stats,
                            &mut clock,
                            agent_start,
                            iteration,
                        ));
                    }
                    step_done::Held::Released(streamed, probability) => {
                        clock.done_probability = probability;
                        streamed?
                    }
                }
            }
            _ => round.await?,
        };
        let model_round::StreamedRound {
            mut contents,
            calls: round_calls,
            usage,
            mut response,
            timing,
        } = streamed;
        let usage = usage.map(ResponseUsage::from_rig).unwrap_or_default();
        clock.model_call(&timing, &usage);
        accumulated_stats.record_timed_call(&usage, &model_display_name, "answer", timing);
        response.usage = usage;
        let response_obj = response;
        if let Some(text) = response_obj
            .content()
            .filter(|text| !text.trim().is_empty())
        {
            last_text = Some(text);
        }

        // Ensure all tool call IDs are unique.
        // Some providers return the function name as the ID or reuse the same ID
        // for multiple calls, which breaks tool_call ↔ tool_result pairing.
        let mut used_ids: std::collections::HashSet<String> = std::collections::HashSet::new();
        let mut id_counter = 0u32;
        for content in contents.iter_mut() {
            if let AssistantContent::ToolCall(tc) = content {
                if !used_ids.insert(tc.id.clone()) || tc.id == tc.function.name {
                    let new_id = format!("call_{}_{}", iteration, id_counter);
                    context.log_message(
                        &format!(
                            "Rewrote non-unique tool_call id '{}' → '{}' for {}",
                            tc.id, new_id, tc.function.name
                        ),
                        LogLevel::Warn,
                    );
                    tc.id = new_id.clone();
                    tc.call_id = Some(new_id.clone());
                    used_ids.insert(new_id);
                }
                id_counter += 1;
            }
        }

        let planned = plan_tool_calls(&mut contents, &round_calls);
        let response_contents = contents;

        let assistant_msg = rig::message::Message::Assistant {
            id: None,
            content: OneOrMany::many(response_contents.clone()).unwrap_or_else(|_| {
                OneOrMany::one(AssistantContent::Text(rig::message::Text {
                    text: String::new(),
                    additional_params: None,
                }))
            }),
        };

        let tool_calls_found = !planned.is_empty();
        let tools_started = Instant::now();
        let outputs = tools
            .run_round(context, agent, &planned, early, &mut clock)
            .await;
        if tool_calls_found {
            clock.tool_ms += elapsed_ms(tools_started, Instant::now());
        }
        let tool_results: Vec<ToolCallOutcome> = planned
            .into_iter()
            .zip(outputs)
            .map(|(call, (tool_output, tool_images))| {
                ToolCallOutcome::new(
                    call.id,
                    call.call_id,
                    call.name,
                    call.arguments,
                    &tool_output,
                    tool_images,
                )
            })
            .collect();

        {
            let mut tools_summary = format!(
                "Iteration {}: {} tool call(s)",
                iteration,
                tool_results.len()
            );
            for outcome in &tool_results {
                let args_preview = {
                    let s = json::to_string(&outcome.arguments).unwrap_or_default();
                    s.chars().take(300).collect::<String>()
                };
                let result_preview = outcome.text.chars().take(200).collect::<String>();
                tools_summary.push_str(&format!(
                    "\n  tool {}(id={}) args={} images={} → '{}'",
                    outcome.name,
                    outcome.id,
                    args_preview,
                    outcome.images.len(),
                    result_preview
                ));
            }
            context.log_message(&tools_summary, LogLevel::Debug);
        }

        if !tool_calls_found {
            context.log_message(
                &format!("No tool calls at iteration {} — finishing", iteration),
                LogLevel::Debug,
            );
            let final_response = response_obj.content().unwrap_or_default();
            full_history.push_message(assistant_text(final_response));
            return Ok(finish_run(
                context,
                response_obj,
                full_history,
                accumulated_stats,
                &mut clock,
                agent_start,
                iteration,
            ));
        }

        let assistant_clone = assistant_msg.clone();
        current_history.push(assistant_clone.clone());

        let assistant_history_msg: HistoryMessage = assistant_clone.into();
        full_history.push_message(assistant_history_msg);

        for outcome in &tool_results {
            full_history.push_message(HistoryMessage {
                role: Role::Tool,
                content: MessageContent::Contents(vec![Content::Text {
                    content_type: ContentType::Text,
                    text: outcome.text.clone(),
                }]),
                name: Some(outcome.name.clone()),
                tool_call_id: Some(outcome.id.clone()),
                tool_calls: None,
                annotations: None,
            });
        }

        // All tool results go into one User message (Gemini requires them to directly follow
        // the tool calls); tool images follow in a separate User message.
        for message in tool_images::tool_turn_messages(&tool_results) {
            if tool_images::is_tool_image_message(&message) {
                full_history.push_message(HistoryMessage::from(message.clone()));
            }
            current_history.push(message);
        }
        prune_tool_images_in_flight(context, &mut current_history);

        if clock.round_acted && early_done.is_some() {
            if judge.is_none() {
                judge = Some(done_check::resolve_judge(context).await);
            }
            if judge.as_ref().is_some_and(Option::is_some) {
                pending_check = done_check::request(&task, &tool_results);
            }
        }

        if agent.infinite_context {
            current_history = apply_context_budget(
                context,
                agent,
                current_history,
                max_context_tokens,
                &mut accumulated_stats,
                &format!("at iteration {}", iteration),
            )
            .await?;
        }

        iteration += 1;
    }
}

#[cfg(feature = "execute")]
fn assistant_text(text: String) -> HistoryMessage {
    HistoryMessage {
        role: Role::Assistant,
        content: MessageContent::String(text),
        name: None,
        tool_call_id: None,
        tool_calls: None,
        annotations: None,
    }
}

/// Closes a run: its duration, iteration count and latency line, then the result.
#[cfg(feature = "execute")]
fn finish_run(
    context: &mut ExecutionContext,
    response: Response,
    history: History,
    mut stats: LLMUsageStats,
    clock: &mut RunClock,
    started: Instant,
    iteration: u64,
) -> AgentExecutionResult {
    let total_ms = started.elapsed().as_millis() as u64;
    stats.set_duration_ms(total_ms);
    stats.set_iterations(iteration as u32 + 1);
    clock.log(context, total_ms);
    AgentExecutionResult {
        response,
        history,
        stats,
    }
}

/// Keeps the history within the agent's context budget. A summary call is recorded in `stats`;
/// evicted messages go to the agent's memory when it has one.
#[cfg(feature = "execute")]
async fn apply_context_budget(
    context: &mut ExecutionContext,
    agent: &Agent,
    history: Vec<rig::message::Message>,
    max_tokens: u32,
    stats: &mut LLMUsageStats,
    when: &str,
) -> flow_like_types::Result<Vec<rig::message::Message>> {
    let started = Instant::now();
    let (managed, evicted, summarize_usage) =
        manage_context_budget(context, agent, history, max_tokens).await?;
    if let Some(usage) = summarize_usage {
        let model = stats.model.clone().unwrap_or_default();
        stats.record_call(
            &usage,
            &model,
            "context_compaction",
            elapsed_ms(started, Instant::now()),
        );
    }
    if evicted.is_empty() {
        return Ok(managed);
    }
    let mode_name = match agent.context_management_mode {
        ContextManagementMode::Summarize => "summarized",
        ContextManagementMode::Truncate => "truncated",
    };
    context.log_message(
        &format!(
            "Infinite context: {} {} messages {}",
            mode_name,
            evicted.len(),
            when
        ),
        LogLevel::Debug,
    );
    if agent.memory.is_some()
        && let Err(e) = store_evicted_to_memory(context, agent, &evicted).await
    {
        context.log_message(
            &format!(
                "Failed to store evicted messages to memory (non-fatal): {}",
                e
            ),
            LogLevel::Error,
        );
    }
    Ok(managed)
}

#[cfg(feature = "execute")]
fn elapsed_ms(from: Instant, to: Instant) -> u64 {
    to.saturating_duration_since(from).as_millis() as u64
}

/// Perform a hybrid (FTS + vector) search over all lazy tool indexes registered on the
/// agent and inject the matching nodes into `tool_definitions` / `functions` so
/// that the LLM can call them in the next iteration. New tools change the tool list, so the
/// next request misses the provider's prompt cache.
///
/// Returns a human-readable JSON summary of the tools that were found and added.
#[cfg(feature = "execute")]
async fn handle_lazy_tool_search(
    context: &mut ExecutionContext,
    agent: &Agent,
    query: &str,
    limit: usize,
    tool_definitions: &mut Vec<ToolDefinition>,
    functions: &mut FunctionTools,
    board_refs: &HashMap<String, String>,
) -> flow_like_types::Result<Value> {
    use flow_like_storage::databases::vector::VectorStore;

    if query.is_empty() {
        return Ok(
            json::json!({ "added_tools": [], "message": "Empty query – no tools searched." }),
        );
    }

    let mut added_tool_names: Vec<String> = Vec::new();
    let mut already_loaded_count: usize = 0;

    let lazy_model_key = match &agent.lazy_embedding_model {
        Some(m) => m.cache_key.clone(),
        None => {
            context.log_message(
                "Lazy search: no embedding model set on agent",
                LogLevel::Warn,
            );
            return Ok(
                json::json!({ "added_tools": [], "message": "No embedding model configured for lazy tool search." }),
            );
        }
    };

    let text_model_opt: Option<_> = {
        let cache = context.cache.read().await;
        cache.get(&lazy_model_key).and_then(|entry| {
            entry
                .as_any()
                .downcast_ref::<CachedEmbeddingModelObject>()
                .and_then(|obj| obj.text_model.clone())
        })
    };
    let text_model = match text_model_opt {
        Some(m) => m,
        None => {
            context.log_message(
                &format!(
                    "Lazy search: embedding model '{}' not in cache or has no text model",
                    lazy_model_key
                ),
                LogLevel::Warn,
            );
            return Ok(
                json::json!({ "added_tools": [], "message": "Embedding model not available." }),
            );
        }
    };

    let embeddings = match text_model.text_embed_query(&vec![query.to_string()]).await {
        Ok(e) => e,
        Err(err) => {
            context.log_message(
                &format!("Lazy search: embedding failed: {}", err),
                LogLevel::Warn,
            );
            return Ok(
                json::json!({ "added_tools": [], "message": format!("Embedding failed: {}", err) }),
            );
        }
    };
    if embeddings.is_empty() {
        return Ok(
            json::json!({ "added_tools": [], "message": "Embedding returned empty result." }),
        );
    }
    let vector: Vec<f64> = embeddings[0].iter().map(|&v| v as f64).collect();

    for lazy_ref in &agent.lazy_function_refs {
        let db_arc_opt: Option<_> = {
            let cache = context.cache.read().await;
            cache.get(&lazy_ref.db_cache_key).and_then(|entry| {
                entry
                    .as_any()
                    .downcast_ref::<CachedLazyToolDB>()
                    .map(|db| db.db.clone())
            })
        };
        let db_arc = match db_arc_opt {
            Some(db) => db,
            None => {
                context.log_message(
                    &format!(
                        "Lazy search: tool DB '{}' not in cache, skipping",
                        lazy_ref.db_cache_key
                    ),
                    LogLevel::Warn,
                );
                continue;
            }
        };

        let results = {
            let db = db_arc.read().await;
            db.hybrid_search(
                vector.clone(),
                query,
                None,
                Some(vec!["node_id".to_string()]),
                Some(vec!["content".to_string()]),
                limit,
                0,
                true,
            )
            .await
            .unwrap_or_default()
        };

        for result in results {
            let node_id = match result.get("node_id").and_then(|v| v.as_str()) {
                Some(id) => id.to_string(),
                None => continue,
            };

            if let Some(internal_node) = context.nodes.get(&node_id) {
                match functions.discover(internal_node.clone(), board_refs).await {
                    None => already_loaded_count += 1,
                    Some(Ok(mut definition)) => {
                        normalize_json_schema_strings(&mut definition.parameters);
                        added_tool_names.push(definition.name.clone());
                        tool_definitions.push(definition);
                    }
                    Some(Err(error)) => context.log_message(
                        &format!(
                            "Lazy search: could not describe tool node {}: {}",
                            node_id, error
                        ),
                        LogLevel::Warn,
                    ),
                }
            }
        }
    }

    let message = if added_tool_names.is_empty() && already_loaded_count > 0 {
        format!(
            "All {} matching tool(s) for '{}' are already available in your current tool list. Check your existing tools and use them directly.",
            already_loaded_count, query
        )
    } else if added_tool_names.is_empty() {
        format!(
            "No tools found matching '{}'. Try a different query.",
            query
        )
    } else {
        format!(
            "Found {} tool(s) matching '{}'. They are now available: {}. You can call them directly.",
            added_tool_names.len(),
            query,
            added_tool_names.join(", ")
        )
    };

    context.log_message(
        &format!("Lazy tool search '{}': {}", query, message),
        LogLevel::Debug,
    );

    Ok(json::json!({
        "added_tools": added_tool_names,
        "message": message,
    }))
}

#[cfg(feature = "execute")]
async fn handle_memory_tool_call(
    context: &mut ExecutionContext,
    agent: &Agent,
    tool_name: &str,
    arguments: &Value,
) -> flow_like_types::Result<Value> {
    use flow_like_storage::databases::vector::{
        VectorStore, buffered::BufferedVectorStore, lancedb::LanceDBVectorStore,
    };
    use std::time::{SystemTime, UNIX_EPOCH};
    use tokio::sync::RwLockReadGuard;

    type MemoryDB = BufferedVectorStore<LanceDBVectorStore>;

    let memory = agent
        .memory
        .as_ref()
        .ok_or_else(|| anyhow!("Memory not configured on agent"))?;

    let cached_db = memory.database.load(context).await?;

    match tool_name {
        "_memory_search" => {
            let query = arguments
                .get("query")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let role_filter = arguments
                .get("role_filter")
                .and_then(|v| v.as_str())
                .filter(|r| {
                    matches!(
                        *r,
                        "user" | "assistant" | "observation" | "summary" | "context"
                    )
                });
            let filter_expr: Option<String> = role_filter.map(|r| format!("role = '{}'", r));
            let filter_opt: Option<&str> = filter_expr.as_deref();
            let top_k = memory.recall_top_k as usize;

            let db: RwLockReadGuard<'_, MemoryDB> = cached_db.flushed_read().await?;

            let mut results: Vec<Value> = match memory.recall_strategy {
                crate::generative::agent::memory::config::RecallStrategy::RecentFirst => {
                    db.filter(
                        filter_opt.unwrap_or("1=1"),
                        Some(vec![
                            "id".to_string(),
                            "content".to_string(),
                            "role".to_string(),
                            "timestamp".to_string(),
                        ]),
                        top_k,
                        0,
                    )
                    .await?
                }
                crate::generative::agent::memory::config::RecallStrategy::Relevance => {
                    let vector = embed_memory_query(context, memory, &query).await?;
                    db.vector_search(vector, filter_opt, None, top_k, 0).await?
                }
                crate::generative::agent::memory::config::RecallStrategy::Hybrid => {
                    let vector = embed_memory_query(context, memory, &query).await?;
                    db.hybrid_search(
                        vector,
                        &query,
                        filter_opt,
                        None,
                        Some(vec!["content".to_string()]),
                        top_k,
                        0,
                        true,
                    )
                    .await?
                }
            };

            // Client-side sort by timestamp descending for RecentFirst strategy
            if matches!(
                memory.recall_strategy,
                crate::generative::agent::memory::config::RecallStrategy::RecentFirst
            ) {
                results.sort_by(|a, b| {
                    let ts_a = a.get("timestamp").and_then(|v| v.as_i64()).unwrap_or(0);
                    let ts_b = b.get("timestamp").and_then(|v| v.as_i64()).unwrap_or(0);
                    ts_b.cmp(&ts_a)
                });
            }

            context.log_message(
                &format!("_memory_search '{}': {} results", query, results.len()),
                LogLevel::Debug,
            );

            Ok(json::json!({
                "results": results,
                "count": results.len(),
            }))
        }
        "_memory_store" => {
            let content = arguments
                .get("content")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let role = arguments
                .get("role")
                .and_then(|v| v.as_str())
                .unwrap_or("observation")
                .to_string();

            if content.trim().is_empty() {
                return Ok(json::json!({ "stored": false, "reason": "Empty content" }));
            }

            // Dedup: hash lowercase content and check for existing entry
            use std::collections::hash_map::DefaultHasher;
            use std::hash::{Hash, Hasher};
            let mut hasher = DefaultHasher::new();
            content.to_lowercase().hash(&mut hasher);
            let content_hash = format!("{:x}", hasher.finish());

            {
                let db = cached_db.flushed_read().await?;
                let existing = db
                    .filter(
                        &format!("content_hash = '{}'", content_hash),
                        Some(vec!["id".to_string()]),
                        1,
                        0,
                    )
                    .await
                    .unwrap_or_default();
                if !existing.is_empty() {
                    return Ok(json::json!({ "stored": false, "reason": "Duplicate content" }));
                }
            }

            let embeddings = embed_memory_document(context, memory, &content).await?;

            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis() as i64;
            let record = json::json!({
                "id": uuid::Uuid::new_v4().to_string(),
                "content": content,
                "content_hash": content_hash,
                "role": role,
                "vector": embeddings,
                "timestamp": now,
            });

            cached_db.insert_from(context, vec![record]).await?;

            let count = {
                let db = cached_db.flushed_read().await?;
                db.count(Some("role != 'summary'".to_string()))
                    .await
                    .unwrap_or(0)
            };

            context.log_message(
                &format!(
                    "_memory_store: stored '{}' (role={}, total={})",
                    content.chars().take(80).collect::<String>(),
                    role,
                    count
                ),
                LogLevel::Debug,
            );

            let threshold = memory.compress_threshold as usize;
            if memory.auto_compress && count >= threshold {
                context.log_message(
                    &format!(
                        "_memory_store: auto-compress triggered ({} >= {})",
                        count, threshold
                    ),
                    LogLevel::Debug,
                );
                match run_memory_compress(context, agent, memory, &cached_db).await {
                    Ok(result) => {
                        return Ok(json::json!({
                            "stored": true,
                            "observation_count": count,
                            "auto_compressed": result,
                        }));
                    }
                    Err(e) => {
                        context.log_message(
                            &format!("Auto-compress failed (non-fatal): {}", e),
                            LogLevel::Error,
                        );
                    }
                }
            }

            Ok(json::json!({
                "stored": true,
                "observation_count": count,
            }))
        }
        "_memory_compress" => run_memory_compress(context, agent, memory, &cached_db).await,
        _ => Err(anyhow!("Unknown memory tool: {}", tool_name)),
    }
}

/// Store evicted conversation messages into persistent memory so they remain
/// discoverable via `_memory_search` even after being dropped from the context window.
#[cfg(feature = "execute")]
async fn store_evicted_to_memory(
    context: &mut ExecutionContext,
    agent: &Agent,
    evicted: &[rig::message::Message],
) -> flow_like_types::Result<()> {
    use std::time::{SystemTime, UNIX_EPOCH};

    let memory = agent
        .memory
        .as_ref()
        .ok_or_else(|| anyhow!("Memory not configured"))?;

    // Extract text content from evicted messages, grouped into a single document
    let mut text_parts: Vec<String> = Vec::new();
    for msg in evicted {
        match msg {
            rig::message::Message::System { content } => {
                if !content.is_empty() {
                    text_parts.push(format!("[system] {}", content));
                }
            }
            rig::message::Message::User { content } => {
                for c in content.iter() {
                    if let rig::message::UserContent::Text(t) = c
                        && !t.text.is_empty()
                    {
                        text_parts.push(format!("[user] {}", t.text));
                    }
                }
            }
            rig::message::Message::Assistant { content, .. } => {
                for c in content.iter() {
                    if let AssistantContent::Text(t) = c
                        && !t.text.is_empty()
                    {
                        text_parts.push(format!("[assistant] {}", t.text));
                    }
                }
            }
        }
    }

    if text_parts.is_empty() {
        return Ok(());
    }

    // Combine into a single document, truncating to avoid excessively large embeddings
    let combined = text_parts.join("\n");
    let content = if combined.chars().count() > 8000 {
        format!("{}...", combined.chars().take(8000).collect::<String>())
    } else {
        combined
    };

    let embeddings = embed_memory_document(context, memory, &content).await?;

    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};
    let mut hasher = DefaultHasher::new();
    content.to_lowercase().hash(&mut hasher);
    let content_hash = format!("{:x}", hasher.finish());

    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64;

    let record = json::json!({
        "id": uuid::Uuid::new_v4().to_string(),
        "content": content,
        "content_hash": content_hash,
        "role": "context",
        "vector": embeddings,
        "timestamp": now,
    });

    let cached_db = memory.database.load(context).await?;

    cached_db.insert_from(context, vec![record]).await?;
    cached_db.ensure_flushed().await?;

    context.log_message(
        &format!(
            "Stored {} evicted messages ({} chars) to memory",
            evicted.len(),
            content.len()
        ),
        LogLevel::Debug,
    );

    Ok(())
}

#[cfg(feature = "execute")]
async fn run_memory_compress(
    context: &mut ExecutionContext,
    agent: &Agent,
    memory: &crate::generative::agent::memory::MemoryConfig,
    cached_db: &flow_like_catalog_core::CachedDB,
) -> flow_like_types::Result<Value> {
    use flow_like_storage::databases::vector::{
        VectorStore, buffered::BufferedVectorStore, lancedb::LanceDBVectorStore,
    };
    use std::time::{SystemTime, UNIX_EPOCH};
    use tokio::sync::RwLockReadGuard;

    type MemoryDB = BufferedVectorStore<LanceDBVectorStore>;

    let count = {
        let db: RwLockReadGuard<'_, MemoryDB> = cached_db.flushed_read().await?;
        db.count(Some("role != 'summary'".to_string()))
            .await
            .unwrap_or(0)
    };

    let threshold = memory.compress_threshold as usize;
    if count < threshold {
        return Ok(json::json!({
            "compressed": false,
            "reason": format!("Only {} observations (threshold: {})", count, threshold),
            "observation_count": count,
        }));
    }

    let observations: Vec<Value> = {
        let db: RwLockReadGuard<'_, MemoryDB> = cached_db.flushed_read().await?;
        db.filter(
            "role != 'summary'",
            Some(vec![
                "id".to_string(),
                "content".to_string(),
                "role".to_string(),
                "timestamp".to_string(),
            ]),
            threshold,
            0,
        )
        .await
        .unwrap_or_default()
    };

    if observations.is_empty() {
        return Ok(json::json!({
            "compressed": false,
            "reason": "No non-summary observations to compress",
        }));
    }

    let mut obs_text = String::new();
    let mut obs_ids: Vec<String> = Vec::new();
    for obs in &observations {
        if let Some(content) = obs.get("content").and_then(|c| c.as_str()) {
            let role = obs
                .get("role")
                .and_then(|r| r.as_str())
                .unwrap_or("observation");
            obs_text.push_str(&format!("[{}] {}\n", role, content));
        }
        if let Some(id) = obs.get("id").and_then(|i| i.as_str()) {
            obs_ids.push(id.to_string());
        }
    }

    let prompt = format!(
        "Compress the following conversation/observation history into a concise summary. \
         Preserve key facts, decisions, user preferences, and context. \
         Drop redundant details. Output only the summary text, nothing else.\n\n{}",
        obs_text
    );

    let history: Option<History> = None;
    let agent_builder = agent.model.agent(context, &history).await?;
    let summary_agent = agent_builder
        .preamble("You are a memory compressor. Be concise but preserve key facts, decisions, user preferences, and context.")
        .build();

    let response = summary_agent
        .completion(prompt, Vec::<rig::completion::Message>::new())
        .await
        .map_err(|e| anyhow!("Failed to create compression request: {}", e))?
        .send()
        .await
        .map_err(|e| anyhow!("Compression LLM call failed: {}", e))?;

    let mut summary = String::new();
    for content in response.choice {
        if let AssistantContent::Text(t) = content {
            summary.push_str(&t.text);
        }
    }
    let summary = summary.trim().to_string();

    if summary.is_empty() {
        return Err(anyhow!("LLM returned empty summary"));
    }

    let summary_embedding = embed_memory_document(context, memory, &summary).await?;

    // Compute content hash for dedup
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};
    let mut hasher = DefaultHasher::new();
    summary.to_lowercase().hash(&mut hasher);
    let summary_hash = format!("{:x}", hasher.finish());

    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64;
    let summary_record = json::json!({
        "id": uuid::Uuid::new_v4().to_string(),
        "content": summary,
        "content_hash": summary_hash,
        "role": "summary",
        "vector": summary_embedding,
        "timestamp": now,
    });

    // Insert summary first, then delete old observations (safer ordering)
    cached_db.insert_from(context, vec![summary_record]).await?;
    let db: RwLockReadGuard<'_, MemoryDB> = cached_db.flushed_read().await?;

    if !obs_ids.is_empty() {
        let ids_filter = obs_ids
            .iter()
            .map(|id| format!("'{}'", id.replace('\'', "''")))
            .collect::<Vec<_>>()
            .join(", ");
        let filter = format!("id IN ({})", ids_filter);
        db.delete(&filter).await?;
    }
    drop(db);

    let compressed_count = observations.len();
    context.log_message(
        &format!(
            "memory_compress: compressed {} observations into summary",
            compressed_count
        ),
        LogLevel::Debug,
    );

    Ok(json::json!({
        "compressed": true,
        "compressed_count": compressed_count,
        "summary": summary,
    }))
}

#[cfg(feature = "execute")]
async fn embed_memory_query(
    context: &mut ExecutionContext,
    memory: &crate::generative::agent::memory::MemoryConfig,
    query: &str,
) -> flow_like_types::Result<Vec<f64>> {
    let cached_model = context
        .get_cache(&memory.embedding_model.cache_key)
        .await
        .ok_or_else(|| anyhow!("Embedding model not found in cache"))?;
    let embedding_obj = cached_model
        .as_any()
        .downcast_ref::<CachedEmbeddingModelObject>()
        .ok_or_else(|| anyhow!("Failed to downcast embedding model"))?;

    let embeddings = if let Some(model) = &embedding_obj.text_model {
        model.text_embed_query(&vec![query.to_string()]).await?
    } else {
        return Err(anyhow!("No text embedding model available"));
    };

    if embeddings.is_empty() {
        return Err(anyhow!("Embedding returned empty vector"));
    }

    Ok(embeddings[0].iter().map(|x| *x as f64).collect())
}

#[cfg(feature = "execute")]
async fn embed_memory_document(
    context: &mut ExecutionContext,
    memory: &crate::generative::agent::memory::MemoryConfig,
    content: &str,
) -> flow_like_types::Result<Vec<f32>> {
    let cached_model = context
        .get_cache(&memory.embedding_model.cache_key)
        .await
        .ok_or_else(|| anyhow!("Embedding model not found in cache"))?;
    let embedding_obj = cached_model
        .as_any()
        .downcast_ref::<CachedEmbeddingModelObject>()
        .ok_or_else(|| anyhow!("Failed to downcast embedding model"))?;

    let embeddings = if let Some(model) = &embedding_obj.text_model {
        model
            .text_embed_document(&vec![content.to_string()])
            .await?
    } else {
        return Err(anyhow!("No text embedding model available"));
    };

    if embeddings.is_empty() {
        return Err(anyhow!("Embedding returned empty vector"));
    }

    Ok(embeddings[0].clone())
}

#[cfg(all(test, feature = "execute"))]
mod tests {
    use super::*;

    #[test]
    fn ui_patterns_tool_lists_every_pattern_and_returns_recipes() {
        let definition = ui_patterns_tool_definition();
        let names: Vec<&str> = CHAT_UI_PATTERNS.iter().map(|(name, _)| *name).collect();
        assert_eq!(definition.name, CHAT_UI_PATTERNS_TOOL);
        assert_eq!(
            definition.parameters["properties"]["pattern"]["enum"],
            json::json!(names)
        );
        for (name, recipe) in CHAT_UI_PATTERNS {
            assert_eq!(
                ui_patterns_result(&json::json!({ "pattern": name })),
                json::json!(recipe)
            );
        }
        let error = ui_patterns_result(&json::json!({ "pattern": "nope" }));
        let message = error["error"].as_str().unwrap();
        assert!(names.iter().all(|name| message.contains(name)));
    }
    use ahash::AHashMap;
    use flow_like::{
        flow::{
            board::{Board, ExecutionStage, Layer, LayerType},
            execution::{InternalRun, RunPayload, internal_pin::InternalPin},
            node::{Node, NodeLogic},
            pin::PinOptions,
            variable::Variable,
        },
        profile::Profile,
        state::{FlowLikeConfig, FlowLikeState},
        utils::http::HTTPClient,
    };
    use flow_like_types::sync::RwLock;

    struct NoopLogic;

    #[async_trait]
    impl NodeLogic for NoopLogic {
        fn get_node(&self) -> Node {
            Node::new("test_noop", "Test Noop", "No-op test node", "Tests")
        }

        async fn run(&self, _context: &mut ExecutionContext) -> flow_like_types::Result<()> {
            Ok(())
        }
    }

    fn internal_node(node: Node) -> Arc<InternalNode> {
        let mut pins = AHashMap::new();
        let mut name_cache: AHashMap<String, Vec<Arc<InternalPin>>> = AHashMap::new();
        for pin in node.pins.values() {
            let internal_pin = Arc::new(InternalPin::new(pin, false));
            name_cache
                .entry(pin.name.clone())
                .or_default()
                .push(internal_pin.clone());
            pins.insert(pin.id.clone(), internal_pin);
        }
        Arc::new(InternalNode::new(
            node,
            pins,
            Arc::new(NoopLogic),
            name_cache,
        ))
    }

    fn optional() -> PinOptions {
        let mut options = PinOptions::new();
        options.set_optional(true);
        options
    }

    #[tokio::test]
    async fn optional_pins_are_not_required_and_expose_their_default() {
        let mut node = Node::new(
            "events_generic",
            "Lookup Order",
            "Looks up an order",
            "Events",
        );
        node.add_output_pin("exec_out", "Out", "", VariableType::Execution);
        node.add_output_pin(
            "order_id",
            "Order Id",
            "Order identifier",
            VariableType::String,
        );
        node.add_output_pin("limit", "Limit", "Maximum rows", VariableType::Integer)
            .set_default_value(Some(json::json!(25)))
            .set_options(optional());
        node.add_output_pin("note", "Note", "", VariableType::String)
            .set_options(optional());
        node.add_output_pin("verbose", "Verbose", "", VariableType::Boolean)
            .set_default_value(Some(json::json!(true)));
        node.add_output_pin("payload", "Payload", "", VariableType::Struct);

        let tool = generate_tool_from_function(&internal_node(node), &HashMap::new())
            .await
            .unwrap();
        let parameters = tool.function.parameters;

        assert_eq!(
            parameters.required,
            Some(vec!["order_id".to_string(), "verbose".to_string()])
        );
        let properties = parameters.properties.unwrap();
        assert!(!properties.contains_key("payload"));
        assert_eq!(properties["limit"].default, Some(json::json!(25)));
        assert_eq!(properties["note"].default, Some(json::json!("")));
        assert_eq!(properties["order_id"].default, None);
        assert_eq!(properties["verbose"].default, None);
    }

    #[tokio::test]
    async fn payload_only_tool_requires_payload_unless_optional() {
        let mut node = Node::new("events_generic", "Ingest", "Ingests a payload", "Events");
        node.add_output_pin("exec_out", "Out", "", VariableType::Execution);
        node.add_output_pin("payload", "Payload", "", VariableType::Struct);
        let tool = generate_tool_from_function(&internal_node(node), &HashMap::new())
            .await
            .unwrap();
        assert_eq!(
            tool.function.parameters.required,
            Some(vec!["payload".to_string()])
        );

        let mut node = Node::new("events_generic", "Ingest", "Ingests a payload", "Events");
        node.add_output_pin("exec_out", "Out", "", VariableType::Execution);
        node.add_output_pin("payload", "Payload", "", VariableType::Struct)
            .set_options(optional());
        let tool = generate_tool_from_function(&internal_node(node), &HashMap::new())
            .await
            .unwrap();
        assert_eq!(tool.function.parameters.required, None);
    }

    struct LocalSummaryTool {
        writes: bool,
    }

    #[async_trait]
    impl NodeLogic for LocalSummaryTool {
        fn get_node(&self) -> Node {
            let name = if self.writes {
                "test_write_summaries"
            } else {
                "test_read_summary"
            };
            let mut node = Node::new(name, name, "", "Tests");
            node.set_start(true);
            node.add_output_pin("argument", "Argument", "", VariableType::Generic);
            node
        }

        async fn run(&self, context: &mut ExecutionContext) -> flow_like_types::Result<()> {
            let argument = context.evaluate_pin_raw("argument").await?;
            if self.writes {
                context.set_variable_value("summaries", argument).await?;
            } else {
                let key = argument.as_str().unwrap();
                let (summaries, _) = context.get_variable_value_ref("summaries").await?;
                let summary = summaries
                    .lock()
                    .await
                    .get(key)
                    .cloned()
                    .unwrap_or(Value::Null);
                context
                    .set_variable_value("summary", summary.clone())
                    .await?;
                context.set_result(summary);
            }
            Ok(())
        }
    }

    #[test]
    fn tool_definitions_list_properties_by_name() {
        use flow_like_model_provider::history::{
            HistoryFunction, HistoryFunctionParameters, HistoryJSONSchemaDefine,
            HistoryJSONSchemaType, ToolType,
        };

        let property = |description: &str| {
            Box::new(HistoryJSONSchemaDefine {
                schema_type: Some(HistoryJSONSchemaType::String),
                description: Some(description.to_string()),
                default: None,
                enum_values: None,
                properties: None,
                required: None,
                items: None,
            })
        };
        let names = ["zeta", "alpha", "mid", "beta", "omega", "gamma", "delta"];
        let tool = |order: &[&str]| {
            let mut nested = HistoryJSONSchemaDefine {
                schema_type: Some(HistoryJSONSchemaType::Object),
                description: None,
                default: None,
                enum_values: None,
                properties: Some(HashMap::new()),
                required: None,
                items: None,
            };
            let mut properties = HashMap::new();
            for name in order {
                nested
                    .properties
                    .as_mut()
                    .unwrap()
                    .insert(name.to_string(), property(name));
                properties.insert(name.to_string(), property(name));
            }
            properties.insert("nested".to_string(), Box::new(nested));
            Tool {
                tool_type: ToolType::Function,
                function: HistoryFunction {
                    name: "lookup".to_string(),
                    description: None,
                    parameters: HistoryFunctionParameters {
                        schema_type: HistoryJSONSchemaType::Object,
                        properties: Some(properties),
                        required: None,
                    },
                },
            }
        };

        let mut reversed = names;
        reversed.reverse();
        let first = json::to_string(&tool_definition(&tool(&names)).parameters).unwrap();
        let second = json::to_string(&tool_definition(&tool(&reversed)).parameters).unwrap();
        assert_eq!(first, second);
        let parameters = tool_definition(&tool(&names)).parameters;
        let keys: Vec<&String> = parameters["properties"]
            .as_object()
            .unwrap()
            .keys()
            .collect();
        let mut sorted = keys.clone();
        sorted.sort();
        assert_eq!(keys, sorted);
        let nested: Vec<&String> = parameters["properties"]["nested"]["properties"]
            .as_object()
            .unwrap()
            .keys()
            .collect();
        let mut sorted = nested.clone();
        sorted.sort();
        assert_eq!(nested, sorted);
    }

    fn text_message(text: &str) -> rig::message::Message {
        rig::message::Message::User {
            content: OneOrMany::one(rig::message::UserContent::text(text)),
        }
    }

    #[test]
    fn truncation_cuts_well_below_the_budget_and_then_holds() {
        let history: Vec<_> = (0..10)
            .map(|index| text_message(&format!("{index}{}", "x".repeat(399))))
            .collect();
        let per_message = estimate_message_tokens(&history[0]);
        let budget = (per_message * 8) as u32;

        let (kept, evicted) = truncate_history_to_budget(history.clone(), budget);
        assert_eq!(kept.len(), 6);
        assert_eq!(evicted.len(), 4);
        assert_eq!(kept[..], history[4..]);

        let mut grown = kept.clone();
        grown.push(text_message(&format!("a{}", "x".repeat(399))));
        let (held, evicted) = truncate_history_to_budget(grown.clone(), budget);
        assert!(evicted.is_empty());
        assert_eq!(held, grown);
    }

    #[test]
    fn truncation_keeps_the_newest_message_even_over_budget() {
        let history = vec![text_message("short"), text_message(&"x".repeat(4_000))];
        let (kept, evicted) = truncate_history_to_budget(history.clone(), 10);
        assert_eq!(kept[..], history[1..]);
        assert_eq!(evicted[..], history[..1]);
    }

    async fn test_run(
        state: &Arc<FlowLikeState>,
        board: Board,
        start: &str,
    ) -> (InternalRun, ExecutionContext) {
        let run = InternalRun::new(
            "test-app",
            Arc::new(board),
            None,
            state,
            &Profile::default(),
            &RunPayload {
                id: start.into(),
                payload: None,
                runtime_variables: None,
                filter_secrets: None,
            },
            false,
            None,
            None,
            None,
            HashMap::new(),
        )
        .await
        .unwrap();
        let context = ExecutionContext::new(
            run.nodes.clone(),
            &Arc::downgrade(&run.run),
            state,
            &run.nodes[start],
            &run.variables,
            &run.cache,
            LogLevel::Debug,
            ExecutionStage::Dev,
            run.profile.clone(),
            None,
            Arc::new(RwLock::new(Vec::new())),
            None,
            None,
            run.oauth_tokens.clone(),
            Some(run.channel.clone()),
        )
        .await;
        (run, context)
    }

    /// Answers one request per reply with that reply as an Anthropic message stream, and returns
    /// every request body it received.
    async fn fake_anthropic(
        replies: Vec<Vec<Value>>,
    ) -> (String, tokio::task::JoinHandle<Vec<Value>>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let mut bodies = Vec::new();
            for events in replies {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut request = Vec::new();
                let mut buffer = [0u8; 16 * 1024];
                let (body_start, body_len) = loop {
                    let read = socket.read(&mut buffer).await.unwrap();
                    assert!(read > 0, "client closed before sending its headers");
                    request.extend_from_slice(&buffer[..read]);
                    if let Some(end) = request.windows(4).position(|window| window == b"\r\n\r\n") {
                        let head = String::from_utf8_lossy(&request[..end]).to_ascii_lowercase();
                        let body_len = head
                            .lines()
                            .find_map(|line| line.strip_prefix("content-length:"))
                            .and_then(|value| value.trim().parse::<usize>().ok())
                            .unwrap_or(0);
                        break (end + 4, body_len);
                    }
                };
                while request.len() < body_start + body_len {
                    let read = socket.read(&mut buffer).await.unwrap();
                    assert!(read > 0, "client closed before sending its body");
                    request.extend_from_slice(&buffer[..read]);
                }
                let stream: String = events
                    .iter()
                    .map(|event| format!("data: {event}\n\n"))
                    .collect();
                let response = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n{stream}"
                );
                socket.write_all(response.as_bytes()).await.unwrap();
                socket.shutdown().await.unwrap();
                bodies.push(json::from_slice(&request[body_start..body_start + body_len]).unwrap());
            }
            bodies
        });
        (endpoint, server)
    }

    fn anthropic_reply(blocks: Vec<Value>, stop_reason: &str) -> Vec<Value> {
        let mut events = vec![json::json!({
            "type": "message_start",
            "message": {
                "id": "msg_test", "type": "message", "role": "assistant", "model": "claude-test",
                "content": [], "stop_reason": null,
                "usage": {"input_tokens": 100, "output_tokens": 0},
            },
        })];
        for (index, block) in blocks.into_iter().enumerate() {
            if let Some(text) = block["text"].as_str() {
                events.push(json::json!({
                    "type": "content_block_delta", "index": index,
                    "delta": {"type": "text_delta", "text": text},
                }));
                continue;
            }
            events.push(json::json!({
                "type": "content_block_start", "index": index,
                "content_block": {
                    "type": "tool_use", "id": block["id"], "name": block["name"], "input": {},
                },
            }));
            events.push(json::json!({
                "type": "content_block_delta", "index": index,
                "delta": {"type": "input_json_delta", "partial_json": block["input"].to_string()},
            }));
            events.push(json::json!({"type": "content_block_stop", "index": index}));
        }
        events.push(json::json!({
            "type": "message_delta", "delta": {"stop_reason": stop_reason},
            "usage": {"output_tokens": 5, "cache_read_input_tokens": 80},
        }));
        events.push(json::json!({"type": "message_stop"}));
        events
    }

    fn tool_use(id: &str, name: &str, input: Value) -> Value {
        json::json!({"id": id, "name": name, "input": input})
    }

    fn without_cache_markers(value: &Value) -> Value {
        match value {
            Value::Object(map) => Value::Object(
                map.iter()
                    .filter(|(key, _)| key.as_str() != "cache_control")
                    .map(|(key, value)| (key.clone(), without_cache_markers(value)))
                    .collect(),
            ),
            Value::Array(items) => Value::Array(items.iter().map(without_cache_markers).collect()),
            other => other.clone(),
        }
    }

    fn anthropic_bit(endpoint: &str) -> flow_like::bit::Bit {
        use flow_like::bit::{Bit, BitModelClassification, BitTypes, LLMParameters};
        use flow_like_model_provider::provider::ModelProvider;

        Bit {
            id: "claude-test".to_string(),
            bit_type: BitTypes::Llm,
            parameters: json::to_value(LLMParameters {
                context_length: 200_000,
                model_classification: BitModelClassification::default(),
                data_classification: None,
                provider: ModelProvider {
                    api_surface: None,
                    provider_name: "custom:anthropic".to_string(),
                    model_id: Some("claude-test".to_string()),
                    version: None,
                    params: Some(HashMap::from([
                        ("api_key".to_string(), json::json!("test-key")),
                        ("endpoint".to_string(), json::json!(endpoint)),
                        ("model_id".to_string(), json::json!("claude-test")),
                    ])),
                },
            })
            .unwrap(),
            ..Bit::default()
        }
    }

    /// Every request of a multi-round run starts with the previous one: same system prompt, same
    /// tools, and the earlier messages unchanged, so the provider's prompt cache holds.
    #[tokio::test]
    async fn agent_rounds_only_append_to_the_request() {
        let pattern = CHAT_UI_PATTERNS[0].0;
        let (endpoint, server) = fake_anthropic(vec![
            anthropic_reply(
                vec![
                    json::json!({"text": "Let me plan."}),
                    tool_use("toolu_think", "think", json::json!({"thought": "plan"})),
                    tool_use("toolu_missing", "missing_tool", json::json!({})),
                ],
                "tool_use",
            ),
            anthropic_reply(
                vec![tool_use(
                    "toolu_ui",
                    CHAT_UI_PATTERNS_TOOL,
                    json::json!({"pattern": pattern}),
                )],
                "tool_use",
            ),
            anthropic_reply(vec![json::json!({"text": "done"})], "end_turn"),
        ])
        .await;

        let state = Arc::new(FlowLikeState::new(
            FlowLikeConfig::new(),
            HTTPClient::new_without_refetch(),
        ));
        state
            .node_registry()
            .write()
            .await
            .push_node(Arc::new(NoopLogic));
        let mut agent_node = NoopLogic.get_node();
        agent_node.id = "agent".into();
        agent_node.set_start(true);
        let mut board = Board::new_detached(Some("agent-rounds".into()), Default::default());
        board.nodes.insert(agent_node.id.clone(), agent_node);
        let (_run, mut context) = test_run(&state, board, "agent").await;

        let mut agent = Agent::new(anthropic_bit(&endpoint), 6);
        agent.model_display_name = Some("Claude Test".to_string());
        agent.system_prompt = Some("You are a careful test agent.".to_string());
        agent.thinking_enabled = true;
        agent.generative_ui = true;
        let history = History::new(
            "claude-test".to_string(),
            vec![HistoryMessage {
                role: Role::User,
                content: MessageContent::String("Plan my day.".to_string()),
                name: None,
                tool_call_id: None,
                tool_calls: None,
                annotations: None,
            }],
        );

        let result = execute_agent(&mut context, &agent, history, HashMap::new())
            .await
            .unwrap();
        let bodies = server.await.unwrap();

        assert_eq!(result.response.content().unwrap_or_default(), "done");
        assert_eq!(bodies.len(), 3);
        assert!(bodies[0].get("cache_control").is_some(), "{}", bodies[0]);
        for pair in bodies.windows(2) {
            let (earlier, later) = (
                without_cache_markers(&pair[0]),
                without_cache_markers(&pair[1]),
            );
            for (key, value) in earlier.as_object().unwrap() {
                if key != "messages" {
                    assert_eq!(Some(value), later.get(key), "request field {key} changed");
                }
            }
            let earlier = earlier["messages"].as_array().unwrap();
            let later = later["messages"].as_array().unwrap();
            assert!(later.len() > earlier.len());
            assert_eq!(earlier[..], later[..earlier.len()]);
        }

        let results: Vec<&Value> =
            bodies[1]["messages"].as_array().unwrap().last().unwrap()["content"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|block| block["type"] == "tool_result")
                .collect();
        assert_eq!(results.len(), 2);
        assert_eq!(results[0]["tool_use_id"], "toolu_think");
        assert_eq!(results[1]["tool_use_id"], "toolu_missing");
        let missing = results[1].to_string();
        assert!(
            missing.contains("There is no tool named 'missing_tool'"),
            "{missing}"
        );
        assert!(missing.contains("think"), "{missing}");

        let calls = &result.stats.calls;
        assert_eq!(calls.len(), 3);
        for (index, call) in calls.iter().enumerate() {
            assert_eq!(call.purpose.as_deref(), Some("answer"));
            assert!(
                call.ttft_ms.is_some(),
                "call {index} has no first-token time"
            );
            assert!(call.duration_ms.is_some());
            assert_eq!(call.first_tool_call_ms.is_some(), index < 2);
        }
        assert_eq!(result.stats.iterations, Some(3));
    }

    /// A read-only tool that finishes only once a second call of the round has started too.
    struct WaitForPeer {
        barrier: Arc<tokio::sync::Barrier>,
    }

    #[async_trait]
    impl NodeLogic for WaitForPeer {
        fn get_node(&self) -> Node {
            let mut node = Node::new("test_wait_for_peer", "Wait For Peer", "", "Tests");
            node.set_start(true);
            node.add_output_pin("argument", "Argument", "", VariableType::String);
            node
        }

        async fn run(&self, context: &mut ExecutionContext) -> flow_like_types::Result<()> {
            let argument = context.evaluate_pin_raw("argument").await?;
            tokio::time::timeout(std::time::Duration::from_secs(5), self.barrier.wait())
                .await
                .map_err(|_| anyhow!("no other call ran next to this one"))?;
            context.set_result(argument);
            Ok(())
        }
    }

    #[tokio::test]
    async fn read_only_function_tools_of_one_round_run_side_by_side() {
        let (endpoint, server) = fake_anthropic(vec![
            anthropic_reply(
                vec![
                    tool_use("toolu_a", "peer_a", json::json!({"argument": "first"})),
                    tool_use("toolu_b", "peer_b", json::json!({"argument": "second"})),
                ],
                "tool_use",
            ),
            anthropic_reply(vec![json::json!({"text": "done"})], "end_turn"),
        ])
        .await;

        let state = Arc::new(FlowLikeState::new(
            FlowLikeConfig::new(),
            HTTPClient::new_without_refetch(),
        ));
        let peer = Arc::new(WaitForPeer {
            barrier: Arc::new(tokio::sync::Barrier::new(2)),
        });
        for logic in [
            Arc::new(NoopLogic) as Arc<dyn NodeLogic>,
            peer.clone() as Arc<dyn NodeLogic>,
        ] {
            state.node_registry().write().await.push_node(logic);
        }
        let mut board = Board::new_detached(Some("agent-parallel".into()), Default::default());
        let mut agent_node = NoopLogic.get_node();
        agent_node.id = "agent".into();
        agent_node.set_start(true);
        board.nodes.insert(agent_node.id.clone(), agent_node);
        for (id, friendly_name) in [("peer_a", "Peer A"), ("peer_b", "Peer B")] {
            let mut layer = Layer::new(
                format!("{id}_function"),
                friendly_name.into(),
                LayerType::Function,
            );
            let mut node = peer.get_node();
            node.id = id.into();
            node.friendly_name = friendly_name.into();
            node.layer = Some(layer.id.clone());
            layer.nodes.insert(node.id.clone(), node);
            board.layers.insert(layer.id.clone(), layer);
        }
        let (run, mut context) = test_run(&state, board, "agent").await;
        let tools = HashMap::from([
            ("peer_a".to_string(), run.nodes["peer_a"].clone()),
            ("peer_b".to_string(), run.nodes["peer_b"].clone()),
        ]);

        let agent = Agent::new(anthropic_bit(&endpoint), 4);
        let history = History::new(
            "claude-test".to_string(),
            vec![HistoryMessage {
                role: Role::User,
                content: MessageContent::String("Ask both peers.".to_string()),
                name: None,
                tool_call_id: None,
                tool_calls: None,
                annotations: None,
            }],
        );
        let result = execute_agent(&mut context, &agent, history, tools)
            .await
            .unwrap();
        let bodies = server.await.unwrap();

        assert_eq!(result.response.content().unwrap_or_default(), "done");
        let results: Vec<String> =
            bodies[1]["messages"].as_array().unwrap().last().unwrap()["content"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|block| block["type"] == "tool_result")
                .map(|block| format!("{}:{}", block["tool_use_id"], block["content"]))
                .collect();
        assert_eq!(results.len(), 2, "{results:?}");
        assert!(results[0].starts_with("\"toolu_a\""), "{results:?}");
        assert!(results[0].contains("first"), "{results:?}");
        assert!(results[1].starts_with("\"toolu_b\""), "{results:?}");
        assert!(results[1].contains("second"), "{results:?}");
    }

    #[tokio::test]
    async fn tools_in_one_function_share_locals_across_agent_calls() {
        let state = Arc::new(FlowLikeState::new(
            FlowLikeConfig::new(),
            HTTPClient::new_without_refetch(),
        ));
        let writer: Arc<dyn NodeLogic> = Arc::new(LocalSummaryTool { writes: true });
        let reader: Arc<dyn NodeLogic> = Arc::new(LocalSummaryTool { writes: false });
        for logic in [
            Arc::new(NoopLogic) as Arc<dyn NodeLogic>,
            writer.clone(),
            reader.clone(),
        ] {
            state.node_registry().write().await.push_node(logic);
        }

        let mut layer = Layer::new(
            "function".into(),
            "Summarize files".into(),
            LayerType::Function,
        );
        for (id, name, value_type, default) in [
            (
                "summaries",
                "Summaries",
                ValueType::HashMap,
                json::json!({}),
            ),
            ("summary", "Summary", ValueType::Normal, json::json!("")),
        ] {
            let mut variable = Variable::new(name, VariableType::String, value_type);
            variable.id = id.into();
            variable.set_default_value(default);
            layer.variables.insert(variable.id.clone(), variable);
        }
        let mut agent = NoopLogic.get_node();
        agent.id = "agent".into();
        agent.set_start(true);
        let mut write = writer.get_node();
        write.id = "write".into();
        let mut read = reader.get_node();
        read.id = "read".into();
        for mut node in [agent, write, read] {
            node.layer = Some(layer.id.clone());
            layer.nodes.insert(node.id.clone(), node);
        }
        let mut board = Board::new_detached(Some("agent-local-tools".into()), Default::default());
        board.layers.insert(layer.id.clone(), layer);
        let (run, parent) = test_run(&state, board, "agent").await;
        let mut agent = parent
            .create_function_context(&run.nodes["agent"], &run.board.layers["function"].variables)
            .await;

        execute_tool_call(
            &mut agent,
            &run.nodes["write"],
            "store_summaries",
            &json::json!({ "argument": { "report.txt": "The report summary" } }),
        )
        .await
        .unwrap();
        let result = execute_tool_call(
            &mut agent,
            &run.nodes["read"],
            "find_summary",
            &json::json!({ "argument": "report.txt" }),
        )
        .await
        .unwrap();

        assert_eq!(result, json::json!("The report summary"));
        assert_eq!(
            *agent
                .get_variable("summary")
                .await
                .unwrap()
                .value
                .lock()
                .await,
            result
        );
    }
}
