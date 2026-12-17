//! What one run of a board can do: the effects of every node a run started at one entry node can
//! reach. A run that only reads may overlap with other reads of the same app.

use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};

use super::{
    effects::{EffectCatalog, EffectSource, ResolvedEffects, resolve_effects},
    facts::{Graph, segment_prefix},
    model::NodeRefFact,
};
use crate::flow::{
    board::{Board, LayerType},
    node::{Node, NodeEffect},
    pin::PinType,
};

/// Effects that leave everything outside the run as it was.
pub const READ_ONLY_EFFECTS: [NodeEffect; 5] = [
    NodeEffect::ReadsData,
    NodeEffect::ModelCall,
    NodeEffect::UntrustedInput,
    NodeEffect::UsesCredentials,
    NodeEffect::MasksPersonalData,
];

/// Nodes that hand work to something acting on its own after them, such as a bot's turn. Their
/// declared effects cover the hand-off, not what follows it.
const HANDS_OFF_CATEGORIES: [&str; 1] = ["Bots"];
const CALL_REFERENCE_NODE: &str = "control_call_reference";
const CALL_REFERENCE_PIN: &str = "fn_ref";
const CALL_FUNCTION_NODE: &str = "control_call_function";
const CALL_FUNCTION_PIN: &str = "function_layer_id";

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EntryEffects {
    pub effects: BTreeSet<NodeEffect>,
    /// Reached nodes whose outcome the effects do not describe: undeclared or WASM effects, a
    /// hand-off, or a call whose target is only known at run time.
    pub unknown: Vec<NodeRefFact>,
}

impl EntryEffects {
    /// Whether a run from this entry changes nothing outside itself.
    pub fn reads_only(&self) -> bool {
        self.unknown.is_empty()
            && self
                .effects
                .iter()
                .all(|effect| READ_ONLY_EFFECTS.contains(effect))
    }
}

/// The effects of a run started at the node `entry`: its execution path, every value and
/// provider that path reads, the functions its nodes reference as tools or call, and every node of
/// a function layer it calls. Over-approximates. `None` when `entry` is not a node of the board.
pub fn entry_effects(
    board: &Board,
    catalog: &dyn EffectCatalog,
    entry: &str,
) -> Option<EntryEffects> {
    let graph = Graph::build(board, catalog);
    let index_of: HashMap<&str, u32> = graph
        .nodes
        .iter()
        .enumerate()
        .map(|(index, node)| (node.id.as_str(), index as u32))
        .collect();
    let start = *index_of.get(entry)?;
    let mut walk = Walk {
        board,
        catalog,
        ran: vec![false; graph.vertices],
        read: vec![false; graph.vertices],
        graph: &graph,
        index_of,
        queue: VecDeque::new(),
        called_layers: HashSet::new(),
        found: EntryEffects::default(),
    };
    walk.visit(start, true);
    while let Some((vertex, runs)) = walk.queue.pop_front() {
        walk.expand(vertex, runs);
    }
    let mut found = walk.found;
    found
        .unknown
        .sort_by(|left, right| left.node_id.cmp(&right.node_id));
    found.unknown.dedup();
    Some(found)
}

/// Whether `layer` is `ancestor` or nested in it.
pub fn layer_inside(board: &Board, layer: &str, ancestor: &str) -> bool {
    let mut seen = HashSet::new();
    let mut current = Some(layer);
    while let Some(id) = current {
        if id == ancestor {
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

struct Walk<'w, 'a> {
    board: &'a Board,
    catalog: &'w dyn EffectCatalog,
    graph: &'w Graph<'a>,
    index_of: HashMap<&'a str, u32>,
    /// Vertices the run executes: their execution successors run too.
    ran: Vec<bool>,
    /// Vertices whose values or capabilities the run uses.
    read: Vec<bool>,
    queue: VecDeque<(u32, bool)>,
    called_layers: HashSet<&'a str>,
    found: EntryEffects,
}

impl<'a> Walk<'_, 'a> {
    fn visit(&mut self, vertex: u32, runs: bool) {
        let index = vertex as usize;
        if runs {
            if self.ran[index] {
                return;
            }
            self.ran[index] = true;
        } else if self.read[index] || self.ran[index] {
            return;
        }
        self.read[index] = true;
        self.queue.push_back((vertex, runs));
    }

    fn expand(&mut self, vertex: u32, runs: bool) {
        let graph = self.graph;
        let index = vertex as usize;
        for &previous in &graph.data_prev[index] {
            self.visit(previous, false);
        }
        if runs {
            for &next in &graph.exec_next[index] {
                self.visit(next, true);
            }
        }
        if !graph.is_node(vertex) {
            return;
        }
        let node = graph.nodes[index];
        self.note(node, &graph.effects[index], &graph.categories[index]);
        self.follow_calls(node);
    }

    fn note(&mut self, node: &Node, resolved: &ResolvedEffects, category: &str) {
        self.found.effects.extend(resolved.effects.iter().copied());
        if resolved.source == EffectSource::Unknown
            || node.wasm.is_some()
            || HANDS_OFF_CATEGORIES
                .iter()
                .any(|prefix| segment_prefix(category, prefix))
        {
            self.unresolved(node);
        }
    }

    fn follow_calls(&mut self, node: &'a Node) {
        if let Some(refs) = node.fn_refs.as_ref().filter(|refs| refs.can_reference_fns) {
            for id in &refs.fn_refs {
                self.run_node(id, node);
            }
        }
        match node.name.as_str() {
            CALL_REFERENCE_NODE => match literal(node, CALL_REFERENCE_PIN) {
                Some(id) => self.run_node(&id, node),
                None => self.unresolved(node),
            },
            CALL_FUNCTION_NODE => match literal(node, CALL_FUNCTION_PIN) {
                Some(layer) => self.run_layer(&layer, node),
                None => self.unresolved(node),
            },
            _ => {}
        }
    }

    fn run_node(&mut self, id: &str, caller: &Node) {
        match self.index_of.get(id) {
            Some(&vertex) => self.visit(vertex, true),
            None => self.unresolved(caller),
        }
    }

    /// Runs every node of a called function layer, nested layers included.
    fn run_layer(&mut self, layer_id: &str, caller: &Node) {
        let board = self.board;
        let Some((id, layer)) = board
            .layers
            .get_key_value(layer_id)
            .filter(|(_, layer)| matches!(layer.r#type, LayerType::Function))
        else {
            self.unresolved(caller);
            return;
        };
        if !self.called_layers.insert(id.as_str()) {
            return;
        }
        let members: Vec<u32> = self
            .graph
            .nodes
            .iter()
            .enumerate()
            .filter(|(_, node)| {
                node.layer
                    .as_deref()
                    .is_some_and(|member| layer_inside(board, member, &layer.id))
            })
            .map(|(index, _)| index as u32)
            .collect();
        for vertex in members {
            self.visit(vertex, true);
        }
        for nested in board
            .layers
            .values()
            .filter(|nested| layer_inside(board, &nested.id, &layer.id))
        {
            for node in nested.nodes.values() {
                self.note_outside_graph(node);
            }
        }
    }

    /// A node kept on its layer rather than the board: its effects count, and a call it makes
    /// cannot be followed.
    fn note_outside_graph(&mut self, node: &Node) {
        let catalog = self.catalog;
        let category = catalog
            .catalog_node(&node.name)
            .map_or(node.category.as_str(), |definition| {
                definition.category.as_str()
            });
        self.note(node, &resolve_effects(node, catalog), category);
        if node
            .fn_refs
            .as_ref()
            .is_some_and(|refs| refs.can_reference_fns)
            || matches!(node.name.as_str(), CALL_REFERENCE_NODE | CALL_FUNCTION_NODE)
        {
            self.unresolved(node);
        }
    }

    fn unresolved(&mut self, node: &Node) {
        self.found.unknown.push(NodeRefFact {
            node_id: node.id.clone(),
            node_name: node.name.clone(),
            friendly_name: node.friendly_name.clone(),
        });
    }
}

/// The text an unconnected input pin holds.
fn literal(node: &Node, pin_name: &str) -> Option<String> {
    let pin = node
        .pins
        .values()
        .find(|pin| pin.name == pin_name && pin.pin_type == PinType::Input)?;
    if !pin.depends_on.is_empty() {
        return None;
    }
    let value: String = flow_like_types::json::from_slice(pin.default_value.as_deref()?).ok()?;
    let value = value.trim();
    (!value.is_empty()).then(|| value.to_string())
}
