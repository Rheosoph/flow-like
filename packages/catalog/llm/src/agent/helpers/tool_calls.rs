//! The tool calls of one model round: their arguments checked, and which of them may run side by
//! side.

use flow_like::flow::{
    assessment::{EffectCatalog, EffectSource, resolve_effects},
    board::{Board, LayerType},
    node::{Node, NodeEffect},
};
use flow_like_types::{Value, json};
use std::collections::{HashMap, HashSet};

/// How many calls of one round run at the same time.
pub const MAX_PARALLEL_TOOL_CALLS: usize = 4;
const PREVIEW_CHARS: usize = 200;
const UNKNOWN_TOOL_NAMES_LISTED: usize = 50;

/// Effects a function may have and still run next to other calls: none of them changes anything
/// outside the run.
const READ_ONLY_EFFECTS: [NodeEffect; 5] = [
    NodeEffect::ReadsData,
    NodeEffect::ModelCall,
    NodeEffect::UntrustedInput,
    NodeEffect::UsesCredentials,
    NodeEffect::MasksPersonalData,
];

/// How a tool call may overlap with the other calls of its round.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolConcurrency {
    /// Changes nothing outside the run: runs next to every call that is not exclusive.
    ReadOnly,
    /// Runs after the earlier calls of the same lane, next to other lanes and read-only calls.
    Lane(String),
    /// Runs alone, after every earlier call of the round and before every later one.
    Exclusive,
}

/// One step of a round: a call that runs alone, or lanes that run side by side, each lane in
/// call order.
#[derive(Debug, PartialEq, Eq)]
pub enum Step {
    Alone(usize),
    Together(Vec<Vec<usize>>),
}

pub fn schedule(calls: &[ToolConcurrency]) -> Vec<Step> {
    let mut steps = Vec::new();
    let mut lanes: Vec<Vec<usize>> = Vec::new();
    let mut lane_of: HashMap<&str, usize> = HashMap::new();
    for (index, concurrency) in calls.iter().enumerate() {
        match concurrency {
            ToolConcurrency::Exclusive => {
                if !lanes.is_empty() {
                    steps.push(Step::Together(std::mem::take(&mut lanes)));
                    lane_of.clear();
                }
                steps.push(Step::Alone(index));
            }
            ToolConcurrency::ReadOnly => lanes.push(vec![index]),
            ToolConcurrency::Lane(key) => match lane_of.get(key.as_str()) {
                Some(&lane) => lanes[lane].push(index),
                None => {
                    lane_of.insert(key, lanes.len());
                    lanes.push(vec![index]);
                }
            },
        }
    }
    if !lanes.is_empty() {
        steps.push(Step::Together(lanes));
    }
    steps
}

/// The call's arguments as a JSON object. `null` and empty text stand for no arguments.
pub fn object_arguments(arguments: &Value) -> Result<Value, String> {
    match arguments {
        Value::Object(_) => Ok(arguments.clone()),
        Value::Null => Ok(json::json!({})),
        Value::String(text) => parse_object_arguments(text),
        other => Err(not_an_object(other)),
    }
}

/// Streamed argument text as a JSON object. Text that does not parse comes back as an error
/// that quotes its start, for the model to correct.
pub fn parse_object_arguments(raw: &str) -> Result<Value, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "null" {
        return Ok(json::json!({}));
    }
    match json::from_str::<Value>(trimmed) {
        Ok(value @ Value::Object(_)) => Ok(value),
        Ok(other) => Err(not_an_object(&other)),
        Err(error) => Err(format!(
            "its arguments are not valid JSON ({error}): {}",
            preview(trimmed)
        )),
    }
}

fn not_an_object(value: &Value) -> String {
    format!(
        "its arguments must be a JSON object, got {}",
        preview(&value.to_string())
    )
}

fn preview(text: &str) -> String {
    let mut preview: String = text.chars().take(PREVIEW_CHARS).collect();
    if preview.len() < text.len() {
        preview.push('…');
    }
    preview
}

/// The tool result for a call that was not run because of its arguments.
pub fn rejected_arguments(name: &str, reason: &str) -> Value {
    json::json!({
        "error": format!(
            "Tool '{name}' was not run: {reason}. Call it again with a JSON object that matches its parameters."
        )
    })
}

/// The tool result for a call to a tool the agent does not have.
pub fn unknown_tool(name: &str, available: &[String]) -> Value {
    let mut names: Vec<&str> = available.iter().map(String::as_str).collect();
    names.sort_unstable();
    names.dedup();
    let listed = names
        .iter()
        .take(UNKNOWN_TOOL_NAMES_LISTED)
        .copied()
        .collect::<Vec<_>>()
        .join(", ");
    let more = names.len().saturating_sub(UNKNOWN_TOOL_NAMES_LISTED);
    let suffix = if more > 0 {
        format!(" and {more} more")
    } else {
        String::new()
    };
    json::json!({
        "error": format!("There is no tool named '{name}'. Available tools: {listed}{suffix}.")
    })
}

/// How calls of a function tool may overlap. A function runs next to other calls only when every
/// node in it has known effects that change nothing outside the run, it sets no variable and it
/// calls no other function. Calls of the same function share a lane, because a call writes its
/// arguments to the entry node's pins.
pub fn function_concurrency(
    board: &Board,
    entry_id: &str,
    entry_layer: Option<&str>,
    catalog: &dyn EffectCatalog,
) -> ToolConcurrency {
    let Some(function) = function_layer(board, entry_layer) else {
        return ToolConcurrency::Exclusive;
    };
    let layers: HashSet<&str> = board
        .layers
        .keys()
        .map(String::as_str)
        .filter(|layer| inside(board, layer, function))
        .collect();
    let mut nodes = board
        .nodes
        .values()
        .filter(|node| node.layer.as_deref().is_some_and(|id| layers.contains(id)))
        .chain(
            layers
                .iter()
                .filter_map(|id| board.layers.get(*id))
                .flat_map(|layer| layer.nodes.values()),
        );
    if nodes.all(|node| changes_nothing_outside(node, catalog)) {
        ToolConcurrency::Lane(entry_id.to_string())
    } else {
        ToolConcurrency::Exclusive
    }
}

fn function_layer<'a>(board: &'a Board, layer: Option<&'a str>) -> Option<&'a str> {
    let mut seen = HashSet::new();
    let mut current = layer;
    while let Some(id) = current {
        if !seen.insert(id) {
            return None;
        }
        let layer = board.layers.get(id)?;
        if matches!(layer.r#type, LayerType::Function) {
            return Some(layer.id.as_str());
        }
        current = layer.parent_id.as_deref();
    }
    None
}

fn inside(board: &Board, layer: &str, function: &str) -> bool {
    let mut seen = HashSet::new();
    let mut current = Some(layer);
    while let Some(id) = current {
        if id == function {
            return true;
        }
        if !seen.insert(id) {
            return false;
        }
        current = board
            .layers
            .get(id)
            .and_then(|layer| layer.parent_id.as_deref());
    }
    false
}

fn segment_prefix(category: &str, prefix: &str) -> bool {
    category
        .strip_prefix(prefix)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

fn changes_nothing_outside(node: &Node, catalog: &dyn EffectCatalog) -> bool {
    if node.wasm.is_some()
        || node
            .fn_refs
            .as_ref()
            .is_some_and(|refs| refs.can_reference_fns)
    {
        return false;
    }
    let resolved = resolve_effects(node, catalog);
    match resolved.source {
        EffectSource::Pure => return true,
        EffectSource::Unknown => return false,
        _ => {}
    }
    let category = catalog
        .catalog_node(&node.name)
        .map_or(node.category.as_str(), |definition| {
            definition.category.as_str()
        });
    !segment_prefix(category, "Variable")
        && !segment_prefix(category, "Control/Call")
        && resolved
            .effects
            .iter()
            .all(|effect| READ_ONLY_EFFECTS.contains(effect))
}

#[cfg(test)]
mod tests {
    use super::*;
    use flow_like::flow::{board::Layer, node::FnRefs, variable::VariableType};
    use std::collections::BTreeMap;

    #[test]
    fn exclusive_calls_split_the_round_and_lanes_keep_their_order() {
        use ToolConcurrency::*;
        let calls = [
            ReadOnly,
            Lane("a".into()),
            ReadOnly,
            Lane("a".into()),
            Lane("b".into()),
            Exclusive,
            ReadOnly,
            Exclusive,
            Exclusive,
        ];
        assert_eq!(
            schedule(&calls),
            vec![
                Step::Together(vec![vec![0], vec![1, 3], vec![2], vec![4]]),
                Step::Alone(5),
                Step::Together(vec![vec![6]]),
                Step::Alone(7),
                Step::Alone(8),
            ]
        );
        assert!(schedule(&[]).is_empty());
    }

    #[test]
    fn arguments_must_be_a_json_object() {
        assert_eq!(
            object_arguments(&json::json!({"a": 1})),
            Ok(json::json!({"a": 1}))
        );
        assert_eq!(object_arguments(&Value::Null), Ok(json::json!({})));
        assert_eq!(
            object_arguments(&json::json!("{\"a\": 1}")),
            Ok(json::json!({"a": 1}))
        );
        assert_eq!(parse_object_arguments("  "), Ok(json::json!({})));

        let broken = parse_object_arguments("{\"query\": \"rust").unwrap_err();
        assert!(broken.contains("not valid JSON"), "{broken}");
        assert!(broken.contains("{\"query\": \"rust"), "{broken}");
        assert!(object_arguments(&json::json!([1, 2])).is_err());
        assert!(
            parse_object_arguments("42")
                .unwrap_err()
                .contains("JSON object")
        );

        let rejected = rejected_arguments("search", &broken);
        assert!(
            rejected["error"]
                .as_str()
                .unwrap()
                .starts_with("Tool 'search' was not run")
        );
    }

    #[test]
    fn unknown_tools_list_what_is_available() {
        let result = unknown_tool(
            "serach",
            &["search".into(), "fetch".into(), "search".into()],
        );
        assert_eq!(
            result["error"],
            "There is no tool named 'serach'. Available tools: fetch, search."
        );
    }

    struct Catalog(BTreeMap<String, Node>);

    impl EffectCatalog for Catalog {
        fn catalog_node(&self, name: &str) -> Option<&Node> {
            self.0.get(name)
        }
    }

    fn impure(name: &str, category: &str, effects: Option<Vec<NodeEffect>>) -> Node {
        let mut node = Node::new(name, name, "", category);
        node.add_input_pin("exec_in", "In", "", VariableType::Execution);
        node.effects = effects;
        node
    }

    fn catalog() -> Catalog {
        Catalog(
            [
                impure("entry", "Events/Generic", None),
                impure("read_table", "Data/Database", None),
                impure("insert_row", "Data/Database/Insert", None),
                impure("variable_set", "Variable", None),
                impure("control_call_function", "Control/Call", None),
            ]
            .into_iter()
            .map(|node| (node.name.clone(), node))
            .collect(),
        )
    }

    fn board_with(names: &[&str]) -> Board {
        let mut board = Board::new_detached(Some("tools".into()), Default::default());
        let function = Layer::new("fn".into(), "Lookup".into(), LayerType::Function);
        let mut nested = Layer::new("nested".into(), "Nested".into(), LayerType::Collapsed);
        nested.parent_id = Some("fn".into());
        board.layers.insert(function.id.clone(), function);
        board.layers.insert(nested.id.clone(), nested);
        for (index, name) in names.iter().enumerate() {
            let mut node = impure(name, "Unlisted", None);
            node.id = format!("{name}-{index}");
            node.layer = Some(if index == 0 { "fn" } else { "nested" }.into());
            board.nodes.insert(node.id.clone(), node);
        }
        board
    }

    #[test]
    fn functions_that_only_read_get_their_own_lane() {
        let catalog = catalog();
        let reading = board_with(&["entry", "read_table"]);
        assert_eq!(
            function_concurrency(&reading, "entry-0", Some("fn"), &catalog),
            ToolConcurrency::Lane("entry-0".into())
        );
        assert_eq!(
            function_concurrency(&reading, "entry-0", Some("nested"), &catalog),
            ToolConcurrency::Lane("entry-0".into())
        );
        assert_eq!(
            function_concurrency(&reading, "entry-0", None, &catalog),
            ToolConcurrency::Exclusive
        );

        for blocker in [
            "insert_row",
            "variable_set",
            "control_call_function",
            "not_in_catalog",
        ] {
            let board = board_with(&["entry", "read_table", blocker]);
            assert_eq!(
                function_concurrency(&board, "entry-0", Some("fn"), &catalog),
                ToolConcurrency::Exclusive,
                "{blocker}"
            );
        }

        let mut agent = board_with(&["entry", "read_table"]);
        let node = agent.nodes.get_mut("read_table-1").unwrap();
        node.fn_refs = Some(FnRefs {
            fn_refs: vec!["other".into()],
            can_reference_fns: true,
            can_be_referenced_by_fns: false,
        });
        assert_eq!(
            function_concurrency(&agent, "entry-0", Some("fn"), &catalog),
            ToolConcurrency::Exclusive
        );
    }
}
