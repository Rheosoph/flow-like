//! Reading and stripping the routing of `workflow_event` actions and bindings.
//!
//! The API, the standalone host and the desktop seal page actions the same way:
//! a sealed action carries a capability instead of the flow, event, node, app
//! and board ids it would otherwise route by, so the client cannot redirect it.

use serde_json::{Map, Value};

const WORKFLOW_BINDING_KEYS: [&str; 3] = ["workflow", "workflowEvent", "workflow_event"];

const ROUTING_KEYS: [&str; 12] = [
    "flowId",
    "flow_id",
    "eventId",
    "event_id",
    "nodeId",
    "node_id",
    "appId",
    "app_id",
    "boardId",
    "board_id",
    "boardVersion",
    "board_version",
];

pub fn is_workflow_action(map: &Map<String, Value>) -> bool {
    map.get("name").and_then(Value::as_str) == Some("workflow_event")
}

pub fn workflow_binding(map: &Map<String, Value>) -> Option<&Map<String, Value>> {
    WORKFLOW_BINDING_KEYS
        .iter()
        .find_map(|key| map.get(*key).and_then(Value::as_object))
}

/// A plain string, or the `literalString` of a bound value.
pub fn bound_string(value: Option<&Value>) -> Option<String> {
    match value? {
        Value::String(value) => Some(value.clone()),
        Value::Object(value) => value
            .get("literalString")
            .or_else(|| value.get("literal_string"))
            .and_then(Value::as_str)
            .map(ToOwned::to_owned),
        _ => None,
    }
}

pub fn strip_binding_routing(binding: &mut Map<String, Value>) {
    for binding_key in WORKFLOW_BINDING_KEYS {
        let Some(workflow) = binding.get_mut(binding_key).and_then(Value::as_object_mut) else {
            continue;
        };
        for route_key in ROUTING_KEYS {
            workflow.remove(route_key);
        }
    }
}

pub fn strip_action_routing(action: &mut Map<String, Value>) {
    let Some(context) = action.get_mut("context").and_then(Value::as_object_mut) else {
        return;
    };
    for key in ROUTING_KEYS {
        context.remove(key);
    }
}
