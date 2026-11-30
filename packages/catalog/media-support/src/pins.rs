use flow_like::flow::{
    execution::context::ExecutionContext,
    node::{Node, NodeScores},
    pin::PinOptions,
    variable::VariableType,
};
use flow_like_types::json::json;

/// Scores for nodes that only build an options value and call nothing.
pub fn option_node_scores() -> NodeScores {
    NodeScores::new()
        .set_privacy(10)
        .set_security(10)
        .set_performance(9)
        .set_governance(9)
        .set_reliability(10)
        .set_cost(10)
        .build()
}

pub fn add_select_pin(
    node: &mut Node,
    name: &str,
    label: &str,
    description: &str,
    values: &[&str],
    default: &str,
) {
    node.add_input_pin(name, label, description, VariableType::String)
        .set_options(
            PinOptions::new()
                .set_valid_values(values.iter().map(|value| (*value).to_string()).collect())
                .build(),
        )
        .set_default_value(Some(json!(default)));
}

pub fn add_negative_prompt_pin(node: &mut Node) {
    node.add_input_pin(
        "negative_prompt",
        "Negative Prompt",
        "Text describing what to avoid",
        VariableType::String,
    )
    .set_default_value(Some(json!("")));
}

/// Trimmed text, or `None` when it is blank or `auto`.
pub fn optional_clean(value: String) -> Option<String> {
    let value = value.trim().to_string();
    if value.is_empty() || value.eq_ignore_ascii_case("auto") {
        None
    } else {
        Some(value)
    }
}

pub async fn eval_string_pin(context: &mut ExecutionContext, name: &str, default: &str) -> String {
    context
        .evaluate_pin(name)
        .await
        .unwrap_or_else(|_| default.to_string())
}

pub async fn eval_optional_text_pin(context: &mut ExecutionContext, name: &str) -> Option<String> {
    context
        .evaluate_pin(name)
        .await
        .ok()
        .and_then(optional_clean)
}

pub async fn eval_positive_u32_pin(context: &mut ExecutionContext, name: &str) -> Option<u32> {
    let value: i64 = context.evaluate_pin(name).await.unwrap_or(0);
    if value > 0 { Some(value as u32) } else { None }
}
