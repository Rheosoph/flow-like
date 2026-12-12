use super::{Ctx, Effect, Tool, app_object, native, tool};
use flow_like::flow::copilot::tool_spec::find_data_studio_tool_spec;
use serde_json::{Value, json};

fn by_operation(name: &str) -> Effect {
    find_data_studio_tool_spec(name).map_or(Effect::Write, Effect::ByOperation)
}

async fn overlay(ctx: Ctx, args: Value) -> Result<Value, String> {
    native(&ctx, "graph_overlay_tool", &args).await
}

async fn query(ctx: Ctx, args: Value) -> Result<Value, String> {
    native(&ctx, "graph_query_tool", &args).await
}

async fn elements(ctx: Ctx, args: Value) -> Result<Value, String> {
    native(&ctx, "graph_element_tool", &args).await
}

async fn action(ctx: Ctx, args: Value) -> Result<Value, String> {
    native(&ctx, "ontology_action_tool", &args).await
}

fn scalar_id(description: &str) -> Value {
    json!({"oneOf": [{"type": "string"}, {"type": "number"}, {"type": "boolean"}], "description": description})
}

pub(super) fn tools() -> Vec<Tool> {
    vec![
        tool(
            "ontology",
            by_operation("graph_overlay_tool"),
            "Inspect and manage an app's ontologies (graph overlays), which map node and edge labels onto database tables through id, display and property columns. Call get_schema before querying and validate_overlay on a draft before update_overlay.",
            app_object(
                json!({
                    "operation": {"type": "string", "enum": ["list_overlays", "get_overlay", "get_schema", "validate_overlay", "create_overlay", "update_overlay", "delete_overlay"]},
                    "overlay_id": {"type": "string", "description": "Required to get, update or delete a specific overlay."},
                    "name": {"type": "string", "description": "create_overlay, update_overlay."},
                    "description": {"type": "string", "description": "create_overlay, update_overlay."},
                    "nodes": {"type": "array", "items": {"type": "object"}, "description": "Object types: label, table and id, display and property columns."},
                    "edges": {"type": "array", "items": {"type": "object"}, "description": "Relationships: label, table and source and target columns."},
                    "object_views": {"type": "array", "items": {"type": "object"}},
                    "bindings_enabled": {"type": "boolean"},
                    "default_limit": {"type": "integer"},
                    "expected_updated_at": {"type": "string", "description": "The overlay's current updated_at, sent on update_overlay to detect concurrent changes."},
                    "draft": {"type": "object", "description": "Full overlay to check with validate_overlay."},
                    "user_scoped": {"type": "boolean", "description": "Use the user's private store instead of the app's."},
                }),
                &["operation"],
            ),
            overlay,
        ),
        tool(
            "ontology_query",
            by_operation("graph_query_tool"),
            "Read an app's ontology data with Cypher, read-only SQL, neighbor, subgraph, path, search, analytics and sample queries. Read the schema with ontology get_schema first so labels and columns are correct.",
            app_object(
                json!({
                    "operation": {"type": "string", "enum": ["cypher", "sql", "neighbors", "subgraph", "paths", "analytics", "search_nodes", "sample"]},
                    "overlay_id": {"type": "string"},
                    "query": {"type": "string", "description": "Cypher text, a single SQL SELECT, or search text for search_nodes."},
                    "params": {"type": "object", "description": "Cypher parameters."},
                    "limit": {"type": "integer", "minimum": 1, "maximum": 10000},
                    "label": {"type": "string", "description": "neighbors, sample."},
                    "node_id": scalar_id("neighbors: anchor node id, of the mapped id column's type."),
                    "direction": {"type": "string", "enum": ["in", "out", "both"]},
                    "depth": {"type": "integer", "minimum": 1, "maximum": 5},
                    "seeds": {"type": "array", "items": {"type": "object"}, "description": "subgraph: [{label, id}]."},
                    "from_label": {"type": "string"},
                    "from_id": scalar_id("paths: source id."),
                    "to_label": {"type": "string"},
                    "to_id": scalar_id("paths: target id."),
                    "max_depth": {"type": "integer"},
                    "n": {"type": "integer", "description": "sample size."},
                }),
                &["operation"],
            ),
            query,
        ),
        tool(
            "ontology_elements",
            by_operation("graph_element_tool"),
            "Upsert nodes or edges into the tables behind an ontology. Rows must carry the mapped id column (nodes) or source and target id columns (edges); the label must exist in the overlay schema.",
            app_object(
                json!({
                    "operation": {"type": "string", "enum": ["add_nodes", "add_edges"]},
                    "overlay_id": {"type": "string"},
                    "label": {"type": "string"},
                    "rows": {"type": "array", "items": {"type": "object"}, "maxItems": 1000},
                }),
                &["operation", "label", "rows"],
            ),
            elements,
        ),
        tool(
            "ontology_action",
            by_operation("ontology_action_tool"),
            "List, describe, dry-run and invoke the governed actions of an ontology against specific objects. invoke_action changes data; prerun_action previews it.",
            app_object(
                json!({
                    "operation": {"type": "string", "enum": ["list_actions", "describe_action", "prerun_action", "invoke_action"]},
                    "overlay_id": {"type": "string"},
                    "action_id": {"type": "string", "description": "From list_actions; required except for list_actions."},
                    "object_refs": {"type": "array", "items": {"type": "object", "properties": {"object_type": {"type": "string"}, "id": scalar_id("Object id.")}, "required": ["object_type", "id"]}, "description": "Objects to act on, identity only."},
                    "parameters": {"type": "object", "description": "Action parameters from describe_action."},
                    "idempotency_key": {"type": "string", "description": "invoke_action only."},
                }),
                &["operation"],
            ),
            action,
        ),
    ]
}
