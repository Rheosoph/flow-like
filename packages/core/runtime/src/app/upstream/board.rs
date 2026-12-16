//! Three-way merge for boards whose IDs already belong to the fork.

use crate::flow::board::{Board, is_internal_board_ref};
use flow_like_types::proto;
use std::collections::{BTreeMap, HashMap, HashSet};

type Items<T> = BTreeMap<String, T>;
type Merge<T = ()> = Result<T, Vec<String>>;

fn sensitive(pin: &proto::Pin) -> bool {
    pin.options.as_ref().and_then(|o| o.sensitive) == Some(true)
}

fn pin_state(pins: &mut Items<proto::Pin>, local: Option<&Items<proto::Pin>>) {
    for (id, pin) in pins {
        // The runtime stores both directions as sets. Remapping can change their order.
        pin.connected_to.sort_unstable();
        pin.depends_on.sort_unstable();
        if sensitive(pin) {
            pin.default_value = local
                .and_then(|pins| pins.get(id))
                .map(|p| p.default_value.clone())
                .unwrap_or_default();
        }
    }
}

fn node_state(nodes: &mut Items<proto::Node>, local: Option<&Items<proto::Node>>) {
    for (id, node) in nodes {
        let previous = local.and_then(|nodes| nodes.get(id));
        node.hash = None;
        node.error = previous.and_then(|n| n.error.clone());
        pin_state(&mut node.pins, previous.map(|n| &n.pins));
    }
}

fn variable_state(variables: &mut Items<proto::Variable>, local: Option<&Items<proto::Variable>>) {
    for (id, variable) in variables {
        variable.hash = None;
        if variable.secret || variable.runtime_configured {
            variable.default_value = local
                .and_then(|variables| variables.get(id))
                .map(|v| v.default_value.clone())
                .unwrap_or_default();
        }
    }
}

fn comment_state(
    comments: &mut Items<proto::Comment>,
    local: Option<&Items<proto::Comment>>,
    incoming: Option<&Items<proto::Comment>>,
) {
    for (id, comment) in comments {
        comment.hash = None;
        comment.timestamp = local
            .and_then(|comments| comments.get(id))
            .or_else(|| incoming.and_then(|comments| comments.get(id)))
            .and_then(|c| c.timestamp);
    }
}

// Use the same field list to strip local state before comparison and restore it after merging.
fn local_state(board: &mut proto::Board, local: &proto::Board, incoming: Option<&proto::Board>) {
    board.hash = None;
    board.created_at = local.created_at;
    board.updated_at = local.updated_at;
    board.version_major = local.version_major;
    board.version_minor = local.version_minor;
    board.version_patch = local.version_patch;
    board.format_version = local.format_version;
    board.viewport_x = local.viewport_x;
    board.viewport_y = local.viewport_y;
    board.viewport_zoom = local.viewport_zoom;
    board.stage = local.stage;
    board.execution_mode = local.execution_mode;
    board.log_level = local.log_level;
    board.page_ids.clone_from(&local.page_ids);
    board.internal_refs.clone_from(&local.internal_refs);
    board.refs.retain(|key, _| !is_internal_board_ref(key));
    for (key, value) in &local.refs {
        if is_internal_board_ref(key) {
            board.refs.insert(key.clone(), value.clone());
        }
    }
    node_state(&mut board.nodes, Some(&local.nodes));
    variable_state(&mut board.variables, Some(&local.variables));
    comment_state(
        &mut board.comments,
        Some(&local.comments),
        incoming.map(|b| &b.comments),
    );
    for (id, layer) in &mut board.layers {
        let previous = local.layers.get(id);
        layer.hash = None;
        layer.error = previous.and_then(|l| l.error.clone());
        node_state(&mut layer.nodes, previous.map(|l| &l.nodes));
        variable_state(&mut layer.variables, previous.map(|l| &l.variables));
        comment_state(
            &mut layer.comments,
            previous.map(|l| &l.comments),
            incoming.and_then(|b| b.layers.get(id)).map(|l| &l.comments),
        );
        pin_state(&mut layer.pins, previous.map(|l| &l.pins));
    }
}

pub(super) fn comparable(board: &proto::Board) -> proto::Board {
    let mut result = board.clone();
    local_state(&mut result, &proto::Board::default(), None);
    result
}

// Each group is one decision. For example, taking X from one edit and Y from the other
// would put a node somewhere neither editor chose.
macro_rules! fields {
    ($base:ident, $local:ident, $next:ident, $($reason:literal => [$($field:ident),+]),+ $(,)?) => {
        $(
            if ($($base.$field != $next.$field)||+) && ($($local.$field != $next.$field)||+) {
                if $($local.$field != $base.$field)||+ {
                    return Err(vec![$reason.into()]);
                }
                $($local.$field.clone_from(&$next.$field);)+
            }
        )+
    };
}

fn merge_items<T: PartialEq + Clone>(
    base: &Items<T>,
    local: &mut Items<T>,
    next: &Items<T>,
    removal_conflict: Option<&str>,
    merge: fn(&T, &mut T, &T) -> Merge,
) -> Merge {
    for (id, original) in base {
        match (local.get_mut(id), next.get(id)) {
            (Some(current), Some(incoming)) if original != incoming && *current != *incoming => {
                merge(original, current, incoming)?;
            }
            (None, Some(incoming)) if incoming != original => {
                return Err(vec![
                    "The original changed an item deleted in this fork.".into(),
                ]);
            }
            (Some(current), None) => {
                // Other boards, events or pages may still depend on this object.
                if let Some(reason) = removal_conflict {
                    return Err(vec![reason.into()]);
                }
                if *current != *original {
                    return Err(vec![
                        "The original deleted an item edited in this fork.".into(),
                    ]);
                }
                local.remove(id);
            }
            _ => {}
        }
    }
    for (id, incoming) in next {
        if !base.contains_key(id) {
            if let Some(current) = local.get(id) {
                if current != incoming {
                    return Err(vec![
                        "Both projects added different items with the same ID.".into(),
                    ]);
                }
            } else {
                local.insert(id.clone(), incoming.clone());
            }
        }
    }
    Ok(())
}

fn merge_edges(base: &[String], local: &mut Vec<String>, next: &[String]) {
    // Merge individual edges. The final validation rejects competing inputs or execution paths.
    if base != next {
        local.retain(|id| base.binary_search(id).is_err() || next.binary_search(id).is_ok());
        local.extend(
            next.iter()
                .filter(|id| base.binary_search(id).is_err())
                .cloned(),
        );
        local.sort_unstable();
        local.dedup();
    }
}

fn merge_pin(base: &proto::Pin, local: &mut proto::Pin, next: &proto::Pin) -> Merge {
    if sensitive(local) != sensitive(next) && sensitive(base) != sensitive(next) {
        return Err(vec!["The original changed a pin's sensitivity.".into()]);
    }
    if sensitive(local)
        && (local.data_type != next.data_type
            || local.value_type != next.value_type
            || local.schema != next.schema)
    {
        return Err(vec!["A sensitive pin has incompatible types.".into()]);
    }
    fields!(base, local, next,
        "Both projects changed a pin name." => [name, friendly_name],
        "Both projects changed a pin description." => [description],
        "Both projects reordered a pin." => [index],
        "Both projects changed a pin's type or default." => [pin_type, data_type, value_type, schema, options, default_value],
    );
    // A data input and an execution output each have a single choice of peer. Disconnecting
    // that peer on one side and replacing it on the other is a conflict.
    if local.data_type == proto::VariableType::Execution as i32 {
        fields!(base, local, next, "Both projects rewired an execution output." => [connected_to]);
        merge_edges(&base.depends_on, &mut local.depends_on, &next.depends_on);
    } else {
        fields!(base, local, next, "Both projects rewired a data input." => [depends_on]);
        merge_edges(
            &base.connected_to,
            &mut local.connected_to,
            &next.connected_to,
        );
    }
    Ok(())
}

fn merge_node(base: &proto::Node, local: &mut proto::Node, next: &proto::Node) -> Merge {
    if (local.start || local.event_callback)
        && (base.name != next.name
            || base.start != next.start
            || base.event_callback != next.event_callback)
    {
        return Err(vec!["The original changed a possible event target.".into()]);
    }
    fields!(base, local, next,
        "Both projects moved a node." => [coord_x, coord_y, coord_z, layer],
        "Both projects edited a node comment." => [comment],
        "Both projects renamed a node." => [friendly_name],
        "Both projects changed a node description." => [description],
        "Both projects changed a node's appearance." => [icon, pins_collapsed],
        "Both projects changed function references." => [fn_refs],
        "Both projects changed a node definition." => [name, category, effects, start, long_running, docs, event_callback, oauth_providers, required_oauth_scopes, only_offline, version, wasm, namespace, alias, receiver, auto_reroute, code_names],
    );
    merge_items(
        &base.pins,
        &mut local.pins,
        &next.pins,
        PIN_REMOVAL,
        merge_pin,
    )
}

fn merge_variable(
    base: &proto::Variable,
    local: &mut proto::Variable,
    next: &proto::Variable,
) -> Merge {
    let protection = |v: &proto::Variable| (v.secret, v.runtime_configured);
    if protection(next) != protection(base) && protection(next) != protection(local) {
        return Err(vec![
            "The original changed how a variable's value is supplied.".into(),
        ]);
    }
    if (local.secret || local.runtime_configured)
        && (local.data_type != next.data_type
            || local.value_type != next.value_type
            || local.schema != next.schema)
    {
        return Err(vec![
            "A locally configured variable has incompatible types.".into(),
        ]);
    }
    fields!(base, local, next,
        "Both projects renamed a variable." => [name],
        "Both projects changed a variable's category." => [category],
        "Both projects changed a variable's description." => [description],
        "Both projects changed a variable's type or default." => [secret, runtime_configured, data_type, value_type, schema, default_value],
        "Both projects changed a variable's visibility." => [exposed, editable],
    );
    Ok(())
}

fn merge_comment(
    base: &proto::Comment,
    local: &mut proto::Comment,
    next: &proto::Comment,
) -> Merge {
    fields!(base, local, next,
        "Both projects edited a comment." => [author, content, comment_type],
        "Both projects moved a comment." => [coord_x, coord_y, coord_z, layer, node_id],
        "Both projects changed a comment's appearance." => [width, height, color, z_index, is_locked],
    );
    Ok(())
}

const PIN_REMOVAL: Option<&str> = Some("The original removed a pin that may still be in use.");

macro_rules! merge_contents {
    ($base:ident, $local:ident, $next:ident) => {
        merge_items(
            &$base.nodes,
            &mut $local.nodes,
            &$next.nodes,
            Some("The original removed a node that may still be in use."),
            merge_node,
        )?;
        merge_items(
            &$base.variables,
            &mut $local.variables,
            &$next.variables,
            Some("The original removed a variable that may still be in use."),
            merge_variable,
        )?;
        merge_items(
            &$base.comments,
            &mut $local.comments,
            &$next.comments,
            None,
            merge_comment,
        )?;
    };
}

fn merge_layer(base: &proto::Layer, local: &mut proto::Layer, next: &proto::Layer) -> Merge {
    fields!(base, local, next,
        "Both projects moved a layer." => [parent_id, coord_x, coord_y, coord_z],
        "Both projects moved a layer input." => [coord_x_in, coord_y_in, coord_z_in],
        "Both projects moved a layer output." => [coord_x_out, coord_y_out, coord_z_out],
        "Both projects renamed a layer." => [name],
        "Both projects changed a layer's category." => [category],
        "Both projects changed a layer's color." => [color],
        "Both projects edited a layer comment." => [comment],
        "Both projects changed a layer's behavior." => [r#type, cache],
    );
    merge_contents!(base, local, next);
    merge_items(
        &base.pins,
        &mut local.pins,
        &next.pins,
        PIN_REMOVAL,
        merge_pin,
    )
}

pub(super) fn merge_board(
    base: &proto::Board,
    local: &proto::Board,
    upstream: &proto::Board,
) -> Merge<proto::Board> {
    if base.id != local.id || upstream.id != local.id {
        return Err(vec!["The board IDs do not match.".into()]);
    }
    for board in [base, local, upstream] {
        validate(board)?;
    }
    let base = comparable(base);
    let next = comparable(upstream);
    let mut result = comparable(local);
    fields!(base, result, next,
        "Both projects renamed the board." => [name],
        "Both projects edited the board description." => [description],
    );
    merge_contents!(base, result, next);
    merge_items(
        &base.layers,
        &mut result.layers,
        &next.layers,
        Some("The original removed a layer that may still be in use."),
        merge_layer,
    )?;
    // Schemas and descriptions are interned by content. A local addition may still use a
    // key the original pruned. Leave removal of unused keys to the board's normal cleanup.
    for (key, value) in next.refs {
        if result
            .refs
            .insert(key, value.clone())
            .is_some_and(|prior| prior != value)
        {
            return Err(vec![
                "A board reference resolves to different values.".into(),
            ]);
        }
    }
    local_state(&mut result, local, Some(upstream));
    result.format_version = result.format_version.max(upstream.format_version);
    result.format_version = Board::required_proto_format_version(&result);
    validate(&result)?;
    Ok(result)
}

pub(super) fn validate(board: &proto::Board) -> Merge {
    if board.id.is_empty() || Board::validate_proto_types(board).is_err() {
        return Err(vec!["The board ID or document format is invalid.".into()]);
    }

    // Two individually legal parent changes can introduce a cycle in the merged board.
    let mut checked: HashSet<&String> = HashSet::new();
    for (id, layer) in &board.layers {
        if id.is_empty() || id != &layer.id || proto::LayerType::try_from(layer.r#type).is_err() {
            return Err(vec!["The board contains an invalid layer.".into()]);
        }
        let mut path = HashSet::new();
        let mut at = Some(id);
        while let Some(key) = at {
            if checked.contains(key) {
                break;
            }
            if !path.insert(key) {
                return Err(vec!["The layer hierarchy contains a cycle.".into()]);
            }
            let Some(parent) = board.layers.get(key) else {
                return Err(vec!["A parent layer is missing.".into()]);
            };
            at = parent.parent_id.as_ref();
        }
        checked.extend(path);
    }

    let mut nodes = HashMap::new();
    for (id, node) in board
        .nodes
        .iter()
        .chain(board.layers.values().flat_map(|l| &l.nodes))
    {
        if id.is_empty()
            || id != &node.id
            || nodes.insert(id, node).is_some()
            || board.layers.contains_key(id)
            || node
                .layer
                .as_ref()
                .is_some_and(|id| !board.layers.contains_key(id))
        {
            return Err(vec!["A node ID is invalid or its layer is missing.".into()]);
        }
    }
    for node in nodes.values() {
        if let Some(refs) = &node.fn_refs
            && refs.fn_refs.iter().any(|id| !nodes.contains_key(id))
        {
            return Err(vec!["A referenced function is missing.".into()]);
        }
    }
    for (id, comment) in board
        .comments
        .iter()
        .chain(board.layers.values().flat_map(|l| &l.comments))
    {
        if id.is_empty()
            || id != &comment.id
            || comment
                .layer
                .as_ref()
                .is_some_and(|id| !board.layers.contains_key(id))
            || comment
                .node_id
                .as_ref()
                .is_some_and(|id| !nodes.contains_key(id))
        {
            return Err(vec!["A comment ID or its anchor is invalid.".into()]);
        }
    }
    for (id, variable) in board
        .variables
        .iter()
        .chain(board.layers.values().flat_map(|l| &l.variables))
    {
        if id.is_empty()
            || id != &variable.id
            || proto::ValueType::try_from(variable.value_type).is_err()
        {
            return Err(vec!["The board contains an invalid variable.".into()]);
        }
    }

    let mut pins = HashSet::new();
    let mut outputs = HashSet::new();
    let mut inputs = HashSet::new();
    // A layer pin bridges its inner and outer graphs and can be wired on both sides.
    let groups = nodes
        .values()
        .map(|n| (&n.pins, false))
        .chain(board.layers.values().map(|l| (&l.pins, true)));
    for (group, bridge) in groups {
        for (id, pin) in group {
            let execution = pin.data_type == proto::VariableType::Execution as i32;
            if id.is_empty()
                || id != &pin.id
                || !pins.insert(id)
                || proto::PinType::try_from(pin.pin_type).is_err()
                || proto::ValueType::try_from(pin.value_type).is_err()
            {
                return Err(vec![
                    "The board contains an invalid or duplicate pin.".into(),
                ]);
            }
            if !bridge
                && ((pin.pin_type == proto::PinType::Input as i32 && !pin.connected_to.is_empty())
                    || (pin.pin_type == proto::PinType::Output as i32
                        && !pin.depends_on.is_empty()))
            {
                return Err(vec!["A wire runs in the wrong direction.".into()]);
            }
            if (execution && pin.connected_to.len() > 1) || (!execution && pin.depends_on.len() > 1)
            {
                return Err(vec!["A pin would have competing connections.".into()]);
            }
            for target in &pin.connected_to {
                if target == id
                    || (!bridge && group.contains_key(target))
                    || !outputs.insert((id, target, execution))
                {
                    return Err(vec![
                        "A wire is duplicated or loops back to its own node.".into(),
                    ]);
                }
            }
            for source in &pin.depends_on {
                if !inputs.insert((source, id, execution)) {
                    return Err(vec!["A wire is duplicated.".into()]);
                }
            }
        }
    }
    // Both endpoints must describe the same edge, including its execution or data role.
    if outputs != inputs {
        return Err(vec!["A wire has no matching input or output.".into()]);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(id: &str, pin_id: &str, kind: proto::PinType) -> proto::Node {
        let pin = proto::Pin {
            id: pin_id.into(),
            pin_type: kind as i32,
            data_type: proto::VariableType::String as i32,
            ..Default::default()
        };
        proto::Node {
            id: id.into(),
            pins: Items::from([(pin.id.clone(), pin)]),
            ..Default::default()
        }
    }

    fn board() -> proto::Board {
        let input = node("n", "pin", proto::PinType::Input);
        proto::Board {
            id: "board".into(),
            nodes: Items::from([(input.id.clone(), input)]),
            ..Default::default()
        }
    }

    fn pin(board: &mut proto::Board) -> &mut proto::Pin {
        board
            .nodes
            .get_mut("n")
            .unwrap()
            .pins
            .get_mut("pin")
            .unwrap()
    }

    #[test]
    fn merges_a_pin_edit_with_local_layout_and_layer_changes() {
        let mut base = board();
        let var = proto::Variable {
            id: "v".into(),
            ..Default::default()
        };
        let layer = proto::Layer {
            id: "layer".into(),
            variables: Items::from([(var.id.clone(), var)]),
            ..Default::default()
        };
        base.layers.insert(layer.id.clone(), layer);
        let mut local = base.clone();
        local.nodes.get_mut("n").unwrap().coord_x = 15.0;
        local.layers.get_mut("layer").unwrap().name = "Edited".into();
        local.version_patch = 7;
        local.page_ids.push("local".into());
        local.internal_refs.insert("receipt".into(), "local".into());
        let mut upstream = base.clone();
        pin(&mut upstream).default_value = b"new".to_vec();
        upstream
            .layers
            .get_mut("layer")
            .unwrap()
            .variables
            .get_mut("v")
            .unwrap()
            .default_value = b"42".to_vec();
        upstream
            .internal_refs
            .insert("receipt".into(), "other".into());
        let merged = merge_board(&base, &local, &upstream).unwrap();
        assert_eq!(merged.nodes["n"].coord_x, 15.0);
        assert_eq!(merged.nodes["n"].pins["pin"].default_value, b"new");
        assert_eq!(merged.layers["layer"].name, "Edited");
        assert_eq!(merged.layers["layer"].variables["v"].default_value, b"42");
        assert_eq!(merged.version_patch, 7);
        assert_eq!(merged.page_ids, local.page_ids);
        assert_eq!(merged.internal_refs, local.internal_refs);
    }

    #[test]
    fn local_credentials_are_excluded_from_comparison_and_never_replaced() {
        let mut base = board();
        pin(&mut base).options = Some(proto::PinOptions {
            sensitive: Some(true),
            ..Default::default()
        });
        for id in ["secret", "configured"] {
            base.variables.insert(
                id.into(),
                proto::Variable {
                    id: id.into(),
                    secret: id == "secret",
                    runtime_configured: id == "configured",
                    ..Default::default()
                },
            );
        }
        let mut local = base.clone();
        let mut upstream = base.clone();
        for (board, value) in [(&mut local, b"local"), (&mut upstream, b"other")] {
            pin(board).default_value = value.to_vec();
            for var in board.variables.values_mut() {
                var.default_value = value.to_vec();
            }
        }
        local.viewport_x = 30.0;
        local.hash = Some(42);
        local.stage = 3;
        assert_eq!(comparable(&local), comparable(&upstream));
        upstream.description = "Update".into();
        let mut merged = merge_board(&base, &local, &upstream).unwrap();
        assert_eq!(merged.description, "Update");
        assert_eq!(pin(&mut merged).default_value, b"local");
        assert!(
            merged
                .variables
                .values()
                .all(|v| v.default_value == b"local")
        );
        assert_eq!(merged.stage, 3);
        assert_eq!(merged.viewport_x, 30.0);
        upstream.variables.get_mut("secret").unwrap().secret = false;
        assert!(merge_board(&base, &local, &upstream).is_err());
    }

    #[test]
    fn rejects_dangling_wires_and_competing_inputs() {
        let base = board();
        let mut local = base.clone();
        let mut upstream = base.clone();
        for (board, id) in [(&mut local, "a"), (&mut upstream, "b")] {
            let mut source = node(id, id, proto::PinType::Output);
            source
                .pins
                .get_mut(id)
                .unwrap()
                .connected_to
                .push("pin".into());
            board.nodes.insert(id.into(), source);
            assert!(validate(board).is_err());
            pin(board).depends_on.push(id.into());
            validate(board).unwrap();
        }
        assert!(merge_board(&base, &local, &upstream).is_err());
    }

    #[test]
    fn rejects_removing_a_possible_event_target_or_overwriting_a_local_default() {
        let mut base = board();
        base.nodes.get_mut("n").unwrap().start = true;
        let mut upstream = base.clone();
        upstream.nodes.clear();
        assert!(merge_board(&base, &base, &upstream).is_err());
        let mut local = base.clone();
        upstream = base.clone();
        pin(&mut local).default_value = b"private".to_vec();
        pin(&mut upstream).default_value = b"other".to_vec();
        let conflicts = merge_board(&base, &local, &upstream).unwrap_err();
        assert!(!conflicts.join(" ").contains("private"));
    }
}
