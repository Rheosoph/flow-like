use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};

use flow_like_types::Value;

use super::{
    effects::{EffectCatalog, EffectSource, ResolvedEffects, resolve_effects},
    model::{FACTS_VERSION, FlowFacts, ModelRef, NodeRefFact, SinkFact, Source, Taint},
};
use crate::flow::{
    board::{Board, summary::literal_table_ref},
    node::{Node, NodeEffect},
    pin::{Pin, PinType},
    variable::VariableType,
};

const SINK_EFFECTS: [NodeEffect; 6] = [
    NodeEffect::ModelCall,
    NodeEffect::NetworkEgress,
    NodeEffect::SendsMessage,
    NodeEffect::WritesData,
    NodeEffect::ExecutesCode,
    NodeEffect::ControlsSystem,
];
const LOOP_NODES: &[&str] = &[
    "control_for_each",
    "control_for_each_batch",
    "control_for_each_with_break",
    "control_for_each_row",
    "control_while_loop",
    "control_par_for_each",
    "control_par_for_each_batch",
];
const LOOP_BODY_PIN: &str = "exec_out";
const DYNAMIC_MODEL_NODES: &[&str] = &["ai_generative_find_model", "ai_systemone_find_model"];
const VARIABLE_GET_NODE: &str = "variable_get";
const VARIABLE_REF_PIN: &str = "var_ref";
const INBOUND_CATEGORIES: &[&str] = &["Events", "UI"];
const INTERACTIVE_ENTRY_CATEGORIES: &[&str] = &["Events/Chat", "Events/HTTP", "Events/Widget"];
/// Origins kept per source kind on one value; more add nothing a reader can act on.
const ORIGINS_PER_KIND: usize = 8;
/// Agents whose tools call agents: how many rounds of tool input we follow.
const MAX_TOOL_ROUNDS: usize = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
enum Kind {
    Table(u32),
    Stored,
    Inbound,
    Untrusted,
    Secret(u32),
    Model,
}

impl Kind {
    fn maskable(self) -> bool {
        matches!(
            self,
            Kind::Table(_) | Kind::Stored | Kind::Inbound | Kind::Untrusted
        )
    }
}

/// Field order is load-bearing: `insert_capped` ranges over `(kind, masked, ..)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
struct T {
    kind: Kind,
    masked: bool,
    origin: u32,
}

type Label = BTreeSet<T>;

fn insert_capped(set: &mut Label, taint: T) -> bool {
    if set.contains(&taint) {
        return false;
    }
    let lo = T { origin: 0, ..taint };
    let hi = T {
        origin: u32::MAX,
        ..taint
    };
    if set.range(lo..=hi).take(ORIGINS_PER_KIND).count() >= ORIGINS_PER_KIND {
        return false;
    }
    set.insert(taint)
}

fn merge(target: &mut Label, source: &Label) -> bool {
    let mut changed = false;
    for taint in source {
        changed |= insert_capped(target, *taint);
    }
    changed
}

pub(super) struct Graph<'a> {
    pub(super) nodes: Vec<&'a Node>,
    pub(super) effects: Vec<ResolvedEffects>,
    pub(super) categories: Vec<String>,
    pub(super) vertices: usize,
    data_next: Vec<Vec<u32>>,
    pub(super) data_prev: Vec<Vec<u32>>,
    pub(super) exec_next: Vec<Vec<u32>>,
    exec_prev: Vec<u32>,
    loop_bodies: Vec<u32>,
    own: Vec<Label>,
    tables: Vec<String>,
    secrets: Vec<String>,
}

struct Labels {
    inbound: Vec<Label>,
    outbound: Vec<Label>,
}

fn intern(list: &mut Vec<String>, value: &str) -> u32 {
    match list.iter().position(|item| item == value) {
        Some(index) => index as u32,
        None => {
            list.push(value.to_string());
            (list.len() - 1) as u32
        }
    }
}

pub(super) fn segment_prefix(category: &str, prefix: &str) -> bool {
    category == prefix
        || category
            .strip_prefix(prefix)
            .is_some_and(|rest| rest.starts_with('/'))
}

fn string_default(pin: &Pin) -> Option<String> {
    flow_like_types::json::from_slice::<String>(pin.default_value.as_deref()?).ok()
}

fn secret_variable(board: &Board, node: &Node) -> Option<String> {
    if node.name != VARIABLE_GET_NODE {
        return None;
    }
    let pin = node
        .pins
        .values()
        .find(|pin| pin.name == VARIABLE_REF_PIN && pin.pin_type == PinType::Input)?;
    let id = string_default(pin)?;
    let variable = board.variables.get(&id).or_else(|| {
        board
            .layers
            .values()
            .find_map(|layer| layer.variables.get(&id))
    })?;
    variable.secret.then(|| variable.name.clone())
}

impl<'a> Graph<'a> {
    pub(super) fn build(board: &'a Board, catalog: &dyn EffectCatalog) -> Self {
        let mut nodes: Vec<&Node> = board.nodes.values().collect();
        nodes.sort_by(|a, b| a.id.cmp(&b.id));
        let mut layer_pins: Vec<&Pin> = board
            .layers
            .values()
            .flat_map(|layer| layer.pins.values())
            .collect();
        layer_pins.sort_by(|a, b| a.id.cmp(&b.id));

        let mut vertex_of: HashMap<&str, u32> = HashMap::new();
        for (index, node) in nodes.iter().enumerate() {
            for pin in node.pins.values() {
                vertex_of.insert(pin.id.as_str(), index as u32);
            }
        }
        for (offset, pin) in layer_pins.iter().enumerate() {
            vertex_of.insert(pin.id.as_str(), (nodes.len() + offset) as u32);
        }
        let vertices = nodes.len() + layer_pins.len();

        let effects: Vec<ResolvedEffects> = nodes
            .iter()
            .map(|node| resolve_effects(node, catalog))
            .collect();
        let categories: Vec<String> = nodes
            .iter()
            .map(|node| {
                catalog
                    .catalog_node(&node.name)
                    .map(|definition| definition.category.clone())
                    .unwrap_or_else(|| node.category.clone())
            })
            .collect();

        let mut data_next = vec![Vec::new(); vertices];
        let mut exec_next = vec![Vec::new(); vertices];
        let mut loop_bodies = Vec::new();
        let mut add = |from: u32, to: u32, pin: &Pin| {
            if from == to {
                return;
            }
            if pin.data_type == VariableType::Execution {
                exec_next[from as usize].push(to);
            } else {
                data_next[from as usize].push(to);
            }
        };

        for (index, node) in nodes.iter().enumerate() {
            let from = index as u32;
            let is_loop = LOOP_NODES.contains(&node.name.as_str());
            for pin in node.pins.values() {
                match pin.pin_type {
                    PinType::Output => {
                        for target in &pin.connected_to {
                            if let Some(&to) = vertex_of.get(target.as_str()) {
                                add(from, to, pin);
                                if is_loop && pin.name == LOOP_BODY_PIN {
                                    loop_bodies.push(to);
                                }
                            }
                        }
                    }
                    PinType::Input => {
                        for source in &pin.depends_on {
                            if let Some(&src) = vertex_of.get(source.as_str()) {
                                add(src, from, pin);
                            }
                        }
                    }
                }
            }
        }
        for (offset, pin) in layer_pins.iter().enumerate() {
            let relay = (nodes.len() + offset) as u32;
            for target in &pin.connected_to {
                if let Some(&to) = vertex_of.get(target.as_str()) {
                    add(relay, to, pin);
                }
            }
            for source in &pin.depends_on {
                if let Some(&src) = vertex_of.get(source.as_str()) {
                    add(src, relay, pin);
                }
            }
        }

        let mut data_prev = vec![Vec::new(); vertices];
        let mut exec_prev = vec![0u32; vertices];
        for list in data_next.iter_mut().chain(exec_next.iter_mut()) {
            list.sort_unstable();
            list.dedup();
        }
        for (from, list) in data_next.iter().enumerate() {
            for &to in list {
                data_prev[to as usize].push(from as u32);
            }
        }
        for list in &exec_next {
            for &to in list {
                exec_prev[to as usize] += 1;
            }
        }
        loop_bodies.sort_unstable();
        loop_bodies.dedup();

        let mut tables = Vec::new();
        let mut secrets = Vec::new();
        let mut own = vec![Label::new(); vertices];
        for (index, node) in nodes.iter().enumerate() {
            let origin = index as u32;
            let label = &mut own[index];
            if effects[index].has(NodeEffect::UntrustedInput) {
                let inbound = node.start == Some(true)
                    || node.event_callback == Some(true)
                    || INBOUND_CATEGORIES
                        .iter()
                        .any(|prefix| segment_prefix(&categories[index], prefix));
                let kind = if inbound {
                    Kind::Inbound
                } else {
                    Kind::Untrusted
                };
                label.insert(T {
                    kind,
                    masked: false,
                    origin,
                });
            }
            if effects[index].has(NodeEffect::ModelCall) {
                label.insert(T {
                    kind: Kind::Model,
                    masked: false,
                    origin,
                });
            }
            if let Some(table) = literal_table_ref(node) {
                label.insert(T {
                    kind: Kind::Table(intern(&mut tables, &table)),
                    masked: false,
                    origin,
                });
            }
            if let Some(variable) = secret_variable(board, node) {
                label.insert(T {
                    kind: Kind::Secret(intern(&mut secrets, &variable)),
                    masked: false,
                    origin,
                });
            }
        }

        Self {
            nodes,
            effects,
            categories,
            vertices,
            data_next,
            data_prev,
            exec_next,
            exec_prev,
            loop_bodies,
            own,
            tables,
            secrets,
        }
    }

    pub(super) fn is_node(&self, vertex: u32) -> bool {
        (vertex as usize) < self.nodes.len()
    }

    fn has(&self, vertex: u32, effect: NodeEffect) -> bool {
        self.is_node(vertex) && self.effects[vertex as usize].has(effect)
    }

    /// A node without execution pins that declares effects hands a capability (tools, memory,
    /// an MCP server) to the model call it feeds: the effects happen when that model uses it.
    fn is_provider(&self, vertex: u32) -> bool {
        self.is_node(vertex)
            && !super::effects::has_exec_pins(self.nodes[vertex as usize])
            && !self.effects[vertex as usize].effects.is_empty()
    }

    fn transfer(&self, vertex: u32, inbound: &Label, extra: Option<&Label>) -> Label {
        let index = vertex as usize;
        if !self.is_node(vertex) {
            return inbound.clone();
        }
        let masks = self.has(vertex, NodeEffect::MasksPersonalData);
        let mut out = Label::new();
        for taint in inbound {
            let mut taint = *taint;
            if masks && taint.kind.maskable() {
                taint.masked = true;
            }
            insert_capped(&mut out, taint);
        }
        merge(&mut out, &self.own[index]);
        if let Some(extra) = extra {
            merge(&mut out, extra);
        }
        if self.has(vertex, NodeEffect::ReadsData)
            && !out.iter().any(|taint| matches!(taint.kind, Kind::Table(_)))
        {
            insert_capped(
                &mut out,
                T {
                    kind: Kind::Stored,
                    masked: false,
                    origin: vertex,
                },
            );
        }
        out
    }

    fn propagate(&self, extra: &HashMap<u32, Label>) -> Labels {
        let mut inbound = vec![Label::new(); self.vertices];
        let mut outbound = vec![Label::new(); self.vertices];
        let mut queued = vec![true; self.vertices];
        let mut queue: VecDeque<u32> = (0..self.vertices as u32).collect();
        while let Some(vertex) = queue.pop_front() {
            queued[vertex as usize] = false;
            let out = self.transfer(vertex, &inbound[vertex as usize], extra.get(&vertex));
            if !merge(&mut outbound[vertex as usize], &out) {
                continue;
            }
            let out = outbound[vertex as usize].clone();
            for &next in &self.data_next[vertex as usize] {
                if merge(&mut inbound[next as usize], &out) && !queued[next as usize] {
                    queued[next as usize] = true;
                    queue.push_back(next);
                }
            }
        }
        Labels { inbound, outbound }
    }

    /// Upstream data of a model call, without crossing another model call: where its model, its
    /// tools and its agent configuration come from.
    fn model_region(&self, sink: u32) -> Vec<u32> {
        let mut seen = vec![false; self.vertices];
        let mut region = Vec::new();
        let mut queue = VecDeque::from([sink]);
        seen[sink as usize] = true;
        while let Some(vertex) = queue.pop_front() {
            if self.is_node(vertex) {
                region.push(vertex);
            }
            if vertex != sink && self.has(vertex, NodeEffect::ModelCall) {
                continue;
            }
            for &previous in &self.data_prev[vertex as usize] {
                if !seen[previous as usize] {
                    seen[previous as usize] = true;
                    queue.push_back(previous);
                }
            }
        }
        region
    }

    fn tool_entries(&self, region: &[u32]) -> Vec<u32> {
        let index_of: HashMap<&str, u32> = self
            .nodes
            .iter()
            .enumerate()
            .map(|(index, node)| (node.id.as_str(), index as u32))
            .collect();
        let mut entries = Vec::new();
        for &vertex in region {
            let Some(refs) = self.nodes[vertex as usize]
                .fn_refs
                .as_ref()
                .filter(|refs| refs.can_reference_fns)
            else {
                continue;
            };
            entries.extend(
                refs.fn_refs
                    .iter()
                    .filter_map(|id| index_of.get(id.as_str()).copied()),
            );
        }
        entries.sort_unstable();
        entries.dedup();
        entries
    }

    fn exec_reach(&self, starts: &[u32], stop: impl Fn(u32) -> bool) -> Vec<bool> {
        let mut reached = vec![false; self.vertices];
        let mut queue: VecDeque<u32> = VecDeque::new();
        for &start in starts {
            if !reached[start as usize] {
                reached[start as usize] = true;
                queue.push_back(start);
            }
        }
        while let Some(vertex) = queue.pop_front() {
            if stop(vertex) {
                continue;
            }
            for &next in &self.exec_next[vertex as usize] {
                if !reached[next as usize] {
                    reached[next as usize] = true;
                    queue.push_back(next);
                }
            }
        }
        reached
    }

    fn model_sinks(&self) -> Vec<u32> {
        (0..self.nodes.len() as u32)
            .filter(|&vertex| self.has(vertex, NodeEffect::ModelCall))
            .collect()
    }

    /// What a model passes into the functions it calls as tools: whatever it saw, plus its own
    /// output.
    fn tool_inputs(&self, labels: &Labels) -> HashMap<u32, Label> {
        let mut extra: HashMap<u32, Label> = HashMap::new();
        for sink in self.model_sinks() {
            let region = self.model_region(sink);
            for entry in self.tool_entries(&region) {
                let label = extra.entry(entry).or_default();
                merge(label, &labels.inbound[sink as usize]);
                insert_capped(
                    label,
                    T {
                        kind: Kind::Model,
                        masked: false,
                        origin: sink,
                    },
                );
            }
        }
        extra
    }

    fn taint(&self, taint: &T) -> Taint {
        let source = match taint.kind {
            Kind::Table(index) => Source::Table {
                name: self.tables[index as usize].clone(),
            },
            Kind::Stored => Source::StoredData,
            Kind::Inbound => Source::Inbound,
            Kind::Untrusted => Source::Untrusted,
            Kind::Secret(index) => Source::Secret {
                variable: self.secrets[index as usize].clone(),
            },
            Kind::Model => Source::ModelOutput,
        };
        Taint {
            source,
            origin: self.nodes[taint.origin as usize].id.clone(),
            masked: taint.masked,
        }
    }

    fn models(&self, region: &[u32]) -> Vec<ModelRef> {
        let mut models = BTreeSet::new();
        for &vertex in region {
            let node = self.nodes[vertex as usize];
            if DYNAMIC_MODEL_NODES.contains(&node.name.as_str()) {
                models.insert(ModelRef::Dynamic);
            }
            for pin in node.pins.values() {
                let Some(bytes) = pin.default_value.as_deref() else {
                    continue;
                };
                if !contains(bytes, b"provider_name") {
                    continue;
                }
                if let Ok(value) = flow_like_types::json::from_slice::<Value>(bytes) {
                    collect_models(&value, &mut models);
                }
            }
        }
        if models.is_empty() {
            models.insert(ModelRef::Dynamic);
        }
        models.into_iter().collect()
    }

    fn node_ref(&self, vertex: u32) -> NodeRefFact {
        let node = self.nodes[vertex as usize];
        NodeRefFact {
            node_id: node.id.clone(),
            node_name: node.name.clone(),
            friendly_name: node.friendly_name.clone(),
        }
    }

    fn facts(&self, board: &Board, labels: &Labels) -> FlowFacts {
        let roots: Vec<u32> = (0..self.vertices as u32)
            .filter(|&vertex| {
                self.exec_prev[vertex as usize] == 0
                    && (!self.exec_next[vertex as usize].is_empty()
                        || (self.is_node(vertex)
                            && super::effects::has_exec_pins(self.nodes[vertex as usize])))
            })
            .collect();
        let ungated = self.exec_reach(&roots, |vertex| self.has(vertex, NodeEffect::HumanApproval));
        let in_loop = self.exec_reach(&self.loop_bodies, |vertex| {
            self.is_node(vertex) && LOOP_NODES.contains(&self.nodes[vertex as usize].name.as_str())
        });

        let regions: HashMap<u32, Vec<u32>> = self
            .model_sinks()
            .into_iter()
            .map(|vertex| (vertex, self.model_region(vertex)))
            .collect();
        let providers: HashSet<u32> = regions
            .iter()
            .filter(|(sink, _)| super::effects::has_exec_pins(self.nodes[**sink as usize]))
            .flat_map(|(sink, region)| region.iter().filter(move |member| *member != sink))
            .copied()
            .filter(|&member| self.is_provider(member))
            .collect();

        let mut sinks = Vec::new();
        for vertex in 0..self.nodes.len() as u32 {
            if providers.contains(&vertex) {
                continue;
            }
            let index = vertex as usize;
            if !SINK_EFFECTS
                .iter()
                .any(|effect| self.effects[index].has(*effect))
            {
                continue;
            }
            let node = self.nodes[index];
            let mut sink = SinkFact {
                node_id: node.id.clone(),
                node_name: node.name.clone(),
                friendly_name: node.friendly_name.clone(),
                effects: self.effects[index].effects.iter().copied().collect(),
                taints: labels.inbound[index]
                    .iter()
                    .map(|taint| self.taint(taint))
                    .collect(),
                models: Vec::new(),
                gated: super::effects::has_exec_pins(node) && !ungated[index],
                in_loop: in_loop[index],
                tool_effects: Vec::new(),
                tool_taints: BTreeSet::new(),
            };
            if let Some(region) = regions.get(&vertex) {
                let region = region.as_slice();
                sink.models = self.models(region);
                let mut tool_effects = BTreeSet::new();
                let mut tool_taints = Label::new();
                let entries = self.tool_entries(region);
                let reach = self.exec_reach(&entries, |_| false);
                for (tool, reached) in reach.iter().enumerate().take(self.nodes.len()) {
                    if !reached {
                        continue;
                    }
                    tool_effects.extend(self.effects[tool].effects.iter().copied());
                    merge(&mut tool_taints, &labels.outbound[tool]);
                }
                for &member in region {
                    if member != vertex && self.is_provider(member) {
                        tool_effects.extend(self.effects[member as usize].effects.iter().copied());
                    }
                    if self.has(member, NodeEffect::ExternalTools) {
                        tool_effects.extend([
                            NodeEffect::ExternalTools,
                            NodeEffect::NetworkEgress,
                            NodeEffect::UntrustedInput,
                        ]);
                        insert_capped(
                            &mut tool_taints,
                            T {
                                kind: Kind::Untrusted,
                                masked: false,
                                origin: member,
                            },
                        );
                    }
                }
                tool_effects.remove(&NodeEffect::HumanApproval);
                sink.tool_effects = tool_effects.into_iter().collect();
                sink.tool_taints = tool_taints
                    .iter()
                    .filter(|taint| !(taint.kind == Kind::Model && taint.origin == vertex))
                    .map(|taint| self.taint(taint))
                    .collect();
            }
            sinks.push(sink);
        }

        let mut effects = BTreeSet::new();
        let mut unknown_nodes = Vec::new();
        let mut node_count = 0u32;
        let mut connection_count = 0u32;
        let mut interactive = false;
        for (index, node) in self.nodes.iter().enumerate() {
            if node.name == "reroute" {
                continue;
            }
            node_count += 1;
            connection_count += node
                .pins
                .values()
                .map(|pin| pin.connected_to.len() as u32)
                .sum::<u32>();
            effects.extend(self.effects[index].effects.iter().copied());
            if self.effects[index].source == EffectSource::Unknown {
                unknown_nodes.push(self.node_ref(index as u32));
            }
            if node.start == Some(true)
                && INTERACTIVE_ENTRY_CATEGORIES
                    .iter()
                    .any(|prefix| segment_prefix(&self.categories[index], prefix))
            {
                interactive = true;
            }
        }
        let sources = labels
            .outbound
            .iter()
            .flatten()
            .map(|taint| self.taint(taint).source)
            .collect();

        FlowFacts {
            version: FACTS_VERSION,
            board_id: board.id.clone(),
            node_count,
            connection_count: connection_count / 2,
            effects: effects.into_iter().collect(),
            sinks,
            unknown_nodes,
            interactive,
            log_level: board.log_level as u8,
            sources,
        }
    }
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window == needle)
}

fn collect_models(value: &Value, out: &mut BTreeSet<ModelRef>) {
    match value {
        Value::Object(map) => {
            if let (Some(provider), Some(model_id)) = (
                map.get("provider_name").and_then(Value::as_str),
                map.get("model_id").and_then(Value::as_str),
            ) && !model_id.trim().is_empty()
            {
                out.insert(ModelRef::Static {
                    provider: provider.to_string(),
                    model_id: model_id.to_string(),
                });
            }
            for nested in map.values() {
                collect_models(nested, out);
            }
        }
        Value::Array(items) => {
            for item in items {
                collect_models(item, out);
            }
        }
        _ => {}
    }
}

/// Everything the governance rules need from one board, without any context.
pub fn extract_flow_facts(board: &Board, catalog: &dyn EffectCatalog) -> FlowFacts {
    let graph = Graph::build(board, catalog);
    let mut extra = HashMap::new();
    let mut labels = graph.propagate(&extra);
    for _ in 0..MAX_TOOL_ROUNDS {
        let next = graph.tool_inputs(&labels);
        if next == extra {
            break;
        }
        extra = next;
        labels = graph.propagate(&extra);
    }
    graph.facts(board, &labels)
}
