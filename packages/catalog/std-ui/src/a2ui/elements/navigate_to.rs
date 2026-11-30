use flow_like::flow::{
    execution::context::ExecutionContext,
    node::{Node, NodeLogic},
    variable::VariableType,
};
use flow_like_types::{Value, async_trait};

/// Flattens a query-params struct into string pairs. Numbers and booleans keep their JSON text,
/// nulls are dropped, and anything other than an object yields no pairs.
pub(super) fn query_pairs(params: &Value) -> Vec<(String, String)> {
    let Some(object) = params.as_object() else {
        return Vec::new();
    };
    object
        .iter()
        .filter(|(_, value)| !value.is_null())
        .map(|(key, value)| {
            let text = match value {
                Value::String(text) => text.clone(),
                other => other.to_string(),
            };
            (key.clone(), text)
        })
        .collect()
}

/// Navigates to a different page/route in the application.
#[crate::register_node]
#[derive(Default)]
pub struct NavigateTo;

impl NavigateTo {
    pub fn new() -> Self {
        Self
    }
}

#[async_trait]
impl NodeLogic for NavigateTo {
    fn get_node(&self) -> Node {
        let mut node = Node::new(
            "a2ui_navigate_to",
            "Navigate To",
            "Navigates to a page route",
            "UI/Navigation",
        );
        node.set_flowscript_name("ui", "navigateTo");
        node.add_icon("/flow/icons/a2ui.svg");

        node.add_input_pin("exec_in", "▶", "Execution input", VariableType::Execution);

        node.add_input_pin(
            "route",
            "Route",
            "The route to navigate to (e.g., /dashboard, /users/123)",
            VariableType::String,
        );

        node.add_input_pin(
            "query_params",
            "Query Params",
            "Optional query parameters as key-value pairs (e.g., {\"tab\": \"settings\", \"id\": \"123\"})",
            VariableType::Struct,
        )
        .set_default_value(Some(flow_like_types::json::json!({})))
        .set_open_schema();

        node.add_input_pin(
            "replace",
            "Replace",
            "If true, replaces the current history entry instead of adding a new one",
            VariableType::Boolean,
        )
        .set_default_value(Some(flow_like_types::json::json!(false)));

        node.add_output_pin("exec_out", "▶", "Execution output", VariableType::Execution);

        node.set_long_running(true);

        node
    }

    async fn run(&self, context: &mut ExecutionContext) -> flow_like_types::Result<()> {
        context.deactivate_exec_pin("exec_out").await?;

        let route: String = context.evaluate_pin("route").await?;
        let query_params: Value = context
            .evaluate_pin("query_params")
            .await
            .unwrap_or(Value::Null);
        let replace: bool = context.evaluate_pin("replace").await.unwrap_or(false);

        let params = query_pairs(&query_params);
        let final_route = if params.is_empty() {
            route
        } else {
            let query_string: String = params
                .iter()
                .map(|(k, v)| format!("{}={}", urlencoding::encode(k), urlencoding::encode(v)))
                .collect::<Vec<_>>()
                .join("&");

            if route.contains('?') {
                format!("{}&{}", route, query_string)
            } else {
                format!("{}?{}", route, query_string)
            }
        };

        context.navigate_to(&final_route, replace).await?;
        context.activate_exec_pin("exec_out").await?;

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flow_like_types::{
        Value,
        json::{from_slice, json},
    };

    fn pin_default(node: &Node, name: &str) -> Option<Value> {
        node.get_pin_by_name(name)
            .and_then(|pin| pin.default_value.as_deref())
            .map(|bytes| from_slice(bytes).expect("pin default must be valid JSON"))
    }

    #[test]
    fn navigation_metadata_requires_only_route_payload() {
        let node = NavigateTo::new().get_node();

        assert!(
            node.get_pin_by_name("route")
                .expect("route input")
                .default_value
                .is_none(),
            "route must remain required at runtime"
        );
        assert_eq!(pin_default(&node, "query_params"), Some(json!({})));
        assert_eq!(pin_default(&node, "replace"), Some(json!(false)));
    }

    #[test]
    fn query_pairs_keep_non_string_values() {
        let mut pairs = query_pairs(&json!({"page": 3, "open": true, "tab": "a", "skip": null}));
        pairs.sort();
        assert_eq!(
            pairs,
            vec![
                ("open".to_string(), "true".to_string()),
                ("page".to_string(), "3".to_string()),
                ("tab".to_string(), "a".to_string()),
            ]
        );
        assert!(query_pairs(&json!("not an object")).is_empty());
    }
}
