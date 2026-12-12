use super::{
    AppTarget, Ctx, Effect, Tool, app_object, err, limit, optional_string, required, tool,
};
use crate::state::TauriFlowLikeState;
use async_trait::async_trait;
use flow_like::{
    app::App,
    flow::copilot::{CatalogProvider, NodeMetadata, node_to_metadata, score_catalog_metadata},
};
use serde_json::{Value, json};
use std::collections::HashSet;

const DEFAULT_SEARCH_LIMIT: usize = 20;
const MAX_SEARCH_LIMIT: usize = 60;
const MAX_DECLARATION_NODES: usize = 20;
const RESOLUTION_LINE_PREFIX: &str = "// flowpilot.declaration-resolution/v1 ";

struct AppCatalog {
    metadata: Vec<NodeMetadata>,
    note: Option<&'static str>,
}

#[async_trait]
impl CatalogProvider for AppCatalog {
    async fn search(&self, query: &str) -> Vec<NodeMetadata> {
        self.metadata
            .iter()
            .filter(|meta| score_catalog_metadata(meta, query) > 0)
            .cloned()
            .collect()
    }

    async fn search_by_pin_type(&self, _pin_type: &str, _is_input: bool) -> Vec<NodeMetadata> {
        Vec::new()
    }

    async fn filter_by_category(&self, _category_prefix: &str) -> Vec<NodeMetadata> {
        Vec::new()
    }

    async fn get_node_metadata(&self, node_type: &str) -> Option<NodeMetadata> {
        self.metadata
            .iter()
            .find(|meta| meta.name == node_type)
            .cloned()
    }

    async fn get_all_nodes(&self) -> Vec<String> {
        self.metadata.iter().map(|meta| meta.name.clone()).collect()
    }

    async fn get_all_metadata(&self) -> Vec<NodeMetadata> {
        self.metadata.clone()
    }
}

async fn app_catalog(target: &AppTarget) -> Result<AppCatalog, String> {
    let state = TauriFlowLikeState::construct(&target.app())
        .await
        .map_err(err)?;
    let nodes = state
        .node_registry
        .read()
        .await
        .get_nodes()
        .map_err(|error| format!("Could not read the node registry: {error}"))?;
    let (allowed, note) = match App::load(target.app_id.clone(), state.clone()).await {
        Ok(app) => (
            Some(app.packages.keys().cloned().collect::<HashSet<_>>()),
            None,
        ),
        Err(_) => (
            None,
            Some(
                "The app record is not available on this device, so only built-in nodes are listed; nodes from the app's installed packages are missing.",
            ),
        ),
    };
    let metadata = nodes
        .iter()
        .filter(|node| match (&node.wasm, &allowed) {
            (None, _) => true,
            (Some(wasm), Some(allowed)) => allowed.contains(&wasm.package_id),
            (Some(_), None) => false,
        })
        .map(node_to_metadata)
        .collect();
    Ok(AppCatalog { metadata, note })
}

fn spelling(meta: &NodeMetadata) -> String {
    let namespace = meta.namespace.as_deref().unwrap_or_default();
    let alias = meta.alias.as_deref().unwrap_or(&meta.name);
    if namespace.is_empty() {
        alias.to_owned()
    } else {
        format!("{}::{alias}", namespace.replace('.', "::"))
    }
}

fn has_exec_pins(meta: &NodeMetadata) -> bool {
    meta.inputs
        .iter()
        .chain(meta.outputs.iter())
        .any(|pin| pin.data_type == "Execution")
}

fn first_line(text: &str) -> String {
    let line = text.lines().next().unwrap_or_default().trim();
    match line.char_indices().nth(200) {
        Some((end, _)) => format!("{}...", &line[..end]),
        None => line.to_owned(),
    }
}

async fn search_nodes(ctx: Ctx, args: Value) -> Result<Value, String> {
    let target = AppTarget::resolve(&ctx, &args).await?;
    let query = required(&args, "query", "query")?;
    let category = optional_string(&args, "category").map(|value| value.to_lowercase());
    let max = limit(
        &args,
        "limit",
        "limit",
        DEFAULT_SEARCH_LIMIT,
        MAX_SEARCH_LIMIT,
    );
    let catalog = app_catalog(&target).await?;

    let mut scored = catalog
        .metadata
        .iter()
        .filter(|meta| {
            category.as_deref().is_none_or(|wanted| {
                meta.category
                    .as_deref()
                    .is_some_and(|category| category.to_lowercase().contains(wanted))
                    || meta
                        .namespace
                        .as_deref()
                        .is_some_and(|namespace| namespace.to_lowercase().contains(wanted))
            })
        })
        .map(|meta| (score_catalog_metadata(meta, &query), meta))
        .filter(|(score, _)| *score > 0)
        .collect::<Vec<_>>();
    scored.sort_by(|(left_score, left), (right_score, right)| {
        right_score
            .cmp(left_score)
            .then_with(|| left.name.cmp(&right.name))
    });
    let total = scored.len();
    let nodes = scored
        .into_iter()
        .take(max)
        .map(|(_, meta)| {
            json!({
                "call": spelling(meta),
                "name": meta.friendly_name,
                "category": meta.category,
                "description": first_line(&meta.description),
                "pure": !has_exec_pins(meta),
            })
        })
        .collect::<Vec<_>>();
    let mut result = json!({
        "app_id": target.app_id,
        "query": query,
        "total_matches": total,
        "nodes": nodes,
        "next": "Pass the `call` values to get_node_declarations for exact pins before writing FlowScript.",
    });
    if let Some(note) = catalog.note {
        result["note"] = json!(note);
    }
    Ok(result)
}

async fn get_node_declarations(ctx: Ctx, args: Value) -> Result<Value, String> {
    let target = AppTarget::resolve(&ctx, &args).await?;
    let names = args
        .get("nodes")
        .and_then(Value::as_array)
        .map(|entries| {
            entries
                .iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|name| !name.is_empty())
                .map(str::to_owned)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    if names.is_empty() {
        return Err(
            "get_node_declarations needs a non-empty `nodes` array of names from search_nodes."
                .into(),
        );
    }
    if names.len() > MAX_DECLARATION_NODES {
        return Err(format!(
            "Too many nodes ({}). Ask for at most {MAX_DECLARATION_NODES} per call.",
            names.len()
        ));
    }
    let catalog = app_catalog(&target).await?;
    let rendered = catalog.get_declarations_batch(&names).await;
    let declarations = names
        .iter()
        .zip(rendered)
        .map(|(name, text)| {
            let text = text
                .lines()
                .filter(|line| !line.starts_with(RESOLUTION_LINE_PREFIX))
                .collect::<Vec<_>>()
                .join("\n");
            json!({"node": name, "declaration": text})
        })
        .collect::<Vec<_>>();
    let mut result = json!({"app_id": target.app_id, "declarations": declarations});
    if let Some(note) = catalog.note {
        result["note"] = json!(note);
    }
    Ok(result)
}

pub(super) fn tools() -> Vec<Tool> {
    vec![
        tool(
            "search_nodes",
            Effect::Read,
            "Search the nodes an app can use. Each match has the FlowScript call spelling (`namespace::name`), friendly name, category, a one-line description and whether it is pure (no execution pins).",
            app_object(
                json!({
                    "query": {"type": "string", "description": "What the node does or its name, e.g. \"parse json\" or \"open database\"."},
                    "category": {"type": "string", "description": "Optional category or namespace filter, e.g. \"data\"."},
                    "limit": {"type": "integer", "description": "Maximum matches, default 20, max 60."}
                }),
                &["query"],
            ),
            search_nodes,
        ),
        tool(
            "get_node_declarations",
            Effect::Read,
            "Get the exact FlowScript declarations (parameters with types and defaults, outputs, options, schemas, pure or impure) for nodes returned by search_nodes. Use them to write correct calls.",
            app_object(
                json!({"nodes": {"type": "array", "items": {"type": "string"}, "description": "Call spellings from search_nodes, at most 20."}}),
                &["nodes"],
            ),
            get_node_declarations,
        )
        .large(),
    ]
}
