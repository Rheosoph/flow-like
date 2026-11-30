use super::navigate_to::query_pairs;
use flow_like::flow::{
    execution::context::ExecutionContext,
    node::{Node, NodeLogic, NodeScores},
    variable::VariableType,
};
use flow_like_types::{Value, anyhow, async_trait, json::json};

const RESERVED_QUERY_KEYS: [&str; 2] = ["id", "route"];

/// Opens a page of another app, e.g. the `/detail` page of a documentation app.
#[crate::register_node]
#[derive(Default)]
pub struct NavigateToApp;

impl NavigateToApp {
    pub fn new() -> Self {
        Self
    }
}

#[async_trait]
impl NodeLogic for NavigateToApp {
    fn get_node(&self) -> Node {
        let mut node = Node::new(
            "a2ui_navigate_to_app",
            "Navigate To App",
            "Opens a page in another app, with optional query parameters",
            "UI/Navigation",
        );
        node.set_flowscript_name("ui", "navigateToApp");
        node.add_icon("/flow/icons/a2ui.svg");
        node.set_scores(
            NodeScores::new()
                .set_privacy(9)
                .set_security(9)
                .set_performance(10)
                .set_governance(8)
                .set_reliability(8)
                .set_cost(10)
                .build(),
        );

        node.add_input_pin("exec_in", "▶", "Execution input", VariableType::Execution);

        node.add_input_pin(
            "app_id",
            "App",
            "The app to open. Viewers without access to it see its no-access screen.",
            VariableType::String,
        );

        node.add_input_pin(
            "route",
            "Route",
            "The page route inside the target app (e.g., /detail)",
            VariableType::String,
        )
        .set_default_value(Some(json!("/")));

        node.add_input_pin(
            "query_params",
            "Query Params",
            "Optional query parameters for the target page (e.g., {\"page\": 3}). 'id' and 'route' are reserved.",
            VariableType::Struct,
        )
        .set_default_value(Some(json!({})))
        .set_open_schema();

        node.add_input_pin(
            "replace",
            "Replace",
            "If true, replaces the current history entry instead of adding a new one",
            VariableType::Boolean,
        )
        .set_default_value(Some(json!(false)));

        node.add_output_pin("exec_out", "▶", "Execution output", VariableType::Execution);

        node.set_long_running(true);

        node
    }

    async fn run(&self, context: &mut ExecutionContext) -> flow_like_types::Result<()> {
        context.deactivate_exec_pin("exec_out").await?;

        let app_id: String = context.evaluate_pin("app_id").await?;
        let route: String = context.evaluate_pin("route").await.unwrap_or_default();
        let query_params: Value = context
            .evaluate_pin("query_params")
            .await
            .unwrap_or(Value::Null);
        let replace: bool = context.evaluate_pin("replace").await.unwrap_or(false);

        let link = app_page_link(&app_id, &route, &query_pairs(&query_params))?;
        context.navigate_to(&link, replace).await?;
        context.activate_exec_pin("exec_out").await?;

        Ok(())
    }
}

/// Builds the `/use?id=<app>&route=<route>&…` link the page host opens as-is.
/// Pairs from `query` override the same keys written into `route` after a `?`.
fn app_page_link(
    app_id: &str,
    route: &str,
    query: &[(String, String)],
) -> flow_like_types::Result<String> {
    let app_id = app_id.trim();
    if app_id.is_empty() {
        return Err(anyhow!(
            "Navigate To App has no target app: pick an app in the 'App' pin"
        ));
    }

    let (path, route_query) = route.trim().split_once('?').unwrap_or((route.trim(), ""));
    let path = match path {
        "" => "/".to_string(),
        p if p.starts_with('/') => p.to_string(),
        p => format!("/{p}"),
    };

    let mut pairs: Vec<(String, String)> = Vec::new();
    for (key, value) in parse_query(route_query)
        .into_iter()
        .chain(query.iter().cloned())
    {
        if RESERVED_QUERY_KEYS.contains(&key.as_str()) {
            return Err(anyhow!(
                "Navigate To App: query parameter '{key}' is reserved for the target app link (app '{app_id}', route '{path}'); rename it"
            ));
        }
        match pairs.iter_mut().find(|(existing, _)| *existing == key) {
            Some(pair) => pair.1 = value,
            None => pairs.push((key, value)),
        }
    }

    let mut link = format!(
        "/use?id={}&route={}",
        urlencoding::encode(app_id),
        urlencoding::encode(&path)
    );
    for (key, value) in &pairs {
        link.push('&');
        link.push_str(&urlencoding::encode(key));
        link.push('=');
        link.push_str(&urlencoding::encode(value));
    }
    Ok(link)
}

fn parse_query(query: &str) -> Vec<(String, String)> {
    let decode = |part: &str| {
        let spaced = part.replace('+', " ");
        urlencoding::decode(&spaced)
            .map(|decoded| decoded.into_owned())
            .unwrap_or(spaced)
    };
    query
        .split('&')
        .filter(|part| !part.is_empty())
        .map(|part| {
            let (key, value) = part.split_once('=').unwrap_or((part, ""));
            (decode(key), decode(value))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pairs(items: &[(&str, &str)]) -> Vec<(String, String)> {
        items
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    #[test]
    fn builds_use_link_with_route_and_query() {
        let link = app_page_link("docs-app", "/detail", &pairs(&[("page", "3")])).unwrap();
        assert_eq!(link, "/use?id=docs-app&route=%2Fdetail&page=3");
    }

    #[test]
    fn normalizes_empty_and_relative_routes() {
        assert_eq!(app_page_link("a", "", &[]).unwrap(), "/use?id=a&route=%2F");
        assert_eq!(
            app_page_link("a", "detail", &[]).unwrap(),
            "/use?id=a&route=%2Fdetail"
        );
    }

    #[test]
    fn query_pin_overrides_route_query() {
        let link = app_page_link(
            "a",
            "/detail?page=1&q=hello+world",
            &pairs(&[("page", "3")]),
        )
        .unwrap();
        assert_eq!(link, "/use?id=a&route=%2Fdetail&page=3&q=hello%20world");
    }

    #[test]
    fn rejects_missing_app_and_reserved_keys() {
        assert!(app_page_link("  ", "/detail", &[]).is_err());
        assert!(app_page_link("a", "/detail", &pairs(&[("id", "x")])).is_err());
        assert!(app_page_link("a", "/detail?route=/x", &[]).is_err());
    }

    #[test]
    fn app_pin_is_required_and_route_defaults_to_root() {
        let node = NavigateToApp::new().get_node();
        assert!(
            node.get_pin_by_name("app_id")
                .expect("app_id input")
                .default_value
                .is_none()
        );
        let route_default = node
            .get_pin_by_name("route")
            .and_then(|pin| pin.default_value.as_deref())
            .map(|bytes| flow_like_types::json::from_slice::<Value>(bytes).unwrap());
        assert_eq!(route_default, Some(json!("/")));
    }
}
