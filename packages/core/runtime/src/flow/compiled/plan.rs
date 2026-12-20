//! The execution plan of a template: what the interpreter derives from the graph on every
//! activation, computed once. For every node: the pure nodes that feed it and the order an
//! activation runs them in, where each data input reads its value, and which nodes each
//! execution output starts.
//!
//! Indices are template indices: node `i` is `template.nodes[i]`, pin `p` is
//! `template.pins[p]`. The interpreter's run graph uses the same indices
//! ([`RunGraph`]), which is what [`ExecutionPlan::verify`] compares against.

use super::format::NONE_IDX;
use super::template::{CompiledRunTemplate, TemplateNode};
use crate::flow::execution::RunGraph;
use crate::flow::execution::inline::{
    InlineBinder, InlineOp, InlinePin, InlineRole, InlineUpdate, InlineVariable,
};
use crate::flow::execution::internal_node::{
    ExecutionTarget, InternalNode, PureGraph, PureStep, PureWalk, pure_schedule,
    targets_for_exec_outputs, targets_for_single_exec_output,
};
use crate::flow::execution::internal_pin::InternalPin;
use crate::flow::pin::{PinType, ValueType};
use crate::flow::variable::VariableType;
use ahash::{AHashMap, AHashSet};
use flow_like_types::utils::ptr_key;
use std::sync::{Arc, Weak};

pub struct ExecutionPlan {
    nodes: Box<[PlanNode]>,
    /// The node owning each pin, `NONE_IDX` for a layer relay pin.
    pin_owner: Box<[u32]>,
}

pub struct PlanNode {
    /// Pure nodes feeding this node's data inputs, in the interpreter's order.
    pub pure_parents: Box<[u32]>,
    /// The pure nodes an activation of this node runs first, in order.
    pub pure_program: Box<[u32]>,
    /// A dependency cycle stops the activation after `pure_program` ran.
    pub pure_cycle: bool,
    pub inputs: Box<[PlanInput]>,
    pub exec_outputs: Box<[PlanExecOutput]>,
    /// The node's fast path, when its logic has one and the node has no error handler.
    pub inline: Option<Arc<dyn InlineOp>>,
    /// The node and every node of its pure program run inline; no cycle stops them.
    pub inline_activation: bool,
    /// The node's update applied to a variable in place, with the read before and the write
    /// after it.
    pub fused: Option<FusedUpdate>,
}

/// `get V → update → set V` as one change of `V` where it lives. Only the update node's
/// activation fuses: the read is its pure parent, the write its only successor. No other
/// node reads the read's copy, the update's result or the write's output, and the write
/// starts from the update alone, so leaving those pins unwritten is unobservable.
pub struct FusedUpdate {
    /// The variable both nodes name by default; a run where either names another unfuses.
    pub reference: Arc<str>,
    /// Its slot in the run's frame, when the frame holds it.
    pub variable: Option<InlineVariable>,
    pub update: Arc<dyn InlineUpdate>,
    /// The variable read, skipped: the update works on the variable itself.
    pub read: u32,
    pub read_reference: InlinePin,
    pub update_exec: InlinePin,
    pub write: u32,
    pub write_reference: InlinePin,
    pub write_exec: InlinePin,
}

pub struct PlanInput {
    pub pin: u32,
    /// The pins a read visits after the input, each the first dependency of the one
    /// before. The last pin has no dependency: its value, or else its default, is what
    /// the input reads. Empty for an unconnected input.
    pub chain: Box<[u32]>,
    /// The chain returns to a pin it already visited; reading the input fails.
    pub cycle: bool,
}

pub struct PlanExecOutput {
    pub pin: u32,
    /// The nodes this output starts when it is the only output that fired.
    pub targets: Box<[PlanTarget]>,
    /// Every `(node, input pin)` this output reaches, in the order it reaches them when
    /// several outputs fired. [`ExecutionPlan::targets_of_outputs`] merges them.
    pub reach: Box<[(u32, u32)]>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanTarget {
    pub node: u32,
    pub through_pins: Box<[u32]>,
}

impl ExecutionPlan {
    pub fn compile(template: &CompiledRunTemplate) -> Self {
        let mut pin_owner = vec![NONE_IDX; template.pins.len()].into_boxed_slice();
        for (node_idx, node) in template.nodes.iter().enumerate() {
            for &pin in node.pins.iter() {
                let owner = &mut pin_owner[pin as usize];
                if *owner == NONE_IDX {
                    *owner = node_idx as u32;
                }
            }
        }

        let pure_parents: Vec<Box<[u32]>> = template
            .nodes
            .iter()
            .map(|node| collect_pure_parents(template, &pin_owner, &node.pins))
            .collect();

        let variables = frame_variables(template);
        let inline: Vec<Option<Arc<dyn InlineOp>>> = template
            .nodes
            .iter()
            .map(|node| inline_op(template, &variables, node))
            .collect();
        let roles: Vec<Option<InlineRole>> = template
            .nodes
            .iter()
            .map(|node| inline_role(template, &variables, node))
            .collect();

        let nodes = template
            .nodes
            .iter()
            .enumerate()
            .map(|(node_idx, node)| {
                let (pure_program, pure_cycle) =
                    plan_pure_program(&pure_parents, &pure_parents[node_idx]);
                let mut inputs = Vec::new();
                let mut exec_outputs = Vec::new();
                for &pin in node.pins.iter() {
                    let template_pin = &template.pins[pin as usize];
                    let execution = template_pin.data_type == VariableType::Execution;
                    match template_pin.pin_type {
                        PinType::Input if !execution => {
                            inputs.push(plan_input(template, pin));
                        }
                        PinType::Output if execution => {
                            exec_outputs.push(plan_exec_output(template, &pin_owner, pin));
                        }
                        _ => {}
                    }
                }
                let inline_activation = inline[node_idx].is_some()
                    && !pure_cycle
                    && pure_program
                        .iter()
                        .all(|&parent| inline[parent as usize].is_some());
                let fused = (!pure_cycle)
                    .then(|| {
                        fused_update(
                            template,
                            &variables,
                            &pin_owner,
                            &roles,
                            &pure_parents,
                            node_idx as u32,
                        )
                    })
                    .flatten()
                    .filter(|fused| {
                        matches!(&exec_outputs[..], [output]
                            if matches!(&output.targets[..], [target] if target.node == fused.write))
                            && pure_program.iter().all(|&parent| {
                                parent == fused.read || inline[parent as usize].is_some()
                            })
                    });
                PlanNode {
                    pure_parents: pure_parents[node_idx].clone(),
                    pure_program,
                    pure_cycle,
                    inputs: inputs.into_boxed_slice(),
                    exec_outputs: exec_outputs.into_boxed_slice(),
                    inline: inline[node_idx].clone(),
                    inline_activation,
                    fused,
                }
            })
            .collect();

        Self { nodes, pin_owner }
    }

    pub fn nodes(&self) -> &[PlanNode] {
        &self.nodes
    }

    /// The node owning `pin`, or `None` for a layer relay pin.
    pub fn pin_owner(&self, pin: u32) -> Option<u32> {
        self.pin_owner
            .get(pin as usize)
            .copied()
            .filter(|&owner| owner != NONE_IDX)
    }

    /// The nodes started when all of `outputs` fired: grouped by node in the order the
    /// outputs reach them, each input pin once per node.
    pub fn targets_of_outputs<'a>(
        outputs: impl IntoIterator<Item = &'a PlanExecOutput>,
    ) -> Vec<PlanTarget> {
        let mut groups: Vec<(u32, Vec<u32>)> = Vec::new();
        let mut group_of: AHashMap<u32, usize> = AHashMap::new();
        for output in outputs {
            for &(node, pin) in output.reach.iter() {
                let group = *group_of.entry(node).or_insert_with(|| {
                    groups.push((node, Vec::new()));
                    groups.len() - 1
                });
                let pins = &mut groups[group].1;
                if !pins.contains(&pin) {
                    pins.push(pin);
                }
            }
        }
        groups
            .into_iter()
            .map(|(node, pins)| PlanTarget {
                node,
                through_pins: pins.into_boxed_slice(),
            })
            .collect()
    }

    /// Where this plan disagrees with the graph the interpreter builds for a run of
    /// `template`, one line per difference. Empty when they agree.
    pub fn verify(&self, template: &CompiledRunTemplate) -> Vec<String> {
        let graph = RunGraph::instantiate(template);
        let node_index: AHashMap<usize, u32> = graph
            .nodes
            .iter()
            .enumerate()
            .map(|(idx, node)| (ptr_key(node), idx as u32))
            .collect();
        let pin_index: AHashMap<usize, u32> = graph
            .pins
            .iter()
            .enumerate()
            .map(|(idx, pin)| (ptr_key(pin), idx as u32))
            .collect();
        let node_of = |node: &Arc<InternalNode>| node_index.get(&ptr_key(node)).copied();
        let pin_of = |pin: &Arc<InternalPin>| pin_index.get(&ptr_key(pin)).copied();
        let targets_of = |targets: Vec<ExecutionTarget>| -> Vec<Option<(u32, Vec<Option<u32>>)>> {
            targets
                .iter()
                .map(|target| {
                    Some((
                        node_of(&target.node)?,
                        target.through_pins.iter().map(pin_of).collect(),
                    ))
                })
                .collect()
        };
        let plan_targets = |targets: &[PlanTarget]| -> Vec<Option<(u32, Vec<Option<u32>>)>> {
            targets
                .iter()
                .map(|target| {
                    Some((
                        target.node,
                        target.through_pins.iter().map(|&pin| Some(pin)).collect(),
                    ))
                })
                .collect()
        };

        let mut differences = Vec::new();
        for (node_idx, (plan, run_node)) in self.nodes.iter().zip(graph.nodes.iter()).enumerate() {
            let mut differ = |what: &str, plan: String, interpreter: String| {
                let node = &template.nodes[node_idx];
                differences.push(format!(
                    "node {} ({}): {what} differ: plan {plan}, interpreter {interpreter}",
                    node.id, node.name
                ));
            };

            let parents: Vec<Option<u32>> = run_node
                .pure_parents()
                .iter()
                .map(|parent| parent.upgrade().and_then(|parent| node_of(&parent)))
                .collect();
            let planned: Vec<Option<u32>> = plan.pure_parents.iter().copied().map(Some).collect();
            if parents != planned {
                differ(
                    "pure parents",
                    format!("{planned:?}"),
                    format!("{parents:?}"),
                );
            }

            let (scheduled, cycle) = pure_schedule(run_node);
            let scheduled: Vec<Option<u32>> = scheduled.iter().map(node_of).collect();
            let planned: Vec<Option<u32>> = plan.pure_program.iter().copied().map(Some).collect();
            if scheduled != planned || cycle != plan.pure_cycle {
                differ(
                    "pure programs",
                    format!("{planned:?} cycle {}", plan.pure_cycle),
                    format!("{scheduled:?} cycle {cycle}"),
                );
            }

            let inputs: Vec<u32> = run_node
                .pins
                .iter()
                .filter(|pin| {
                    pin.pin_type == PinType::Input && pin.data_type != VariableType::Execution
                })
                .filter_map(pin_of)
                .collect();
            let planned: Vec<u32> = plan.inputs.iter().map(|input| input.pin).collect();
            if inputs != planned {
                differ("data inputs", format!("{planned:?}"), format!("{inputs:?}"));
            }
            for input in plan.inputs.iter() {
                let (chain, cycle) = interpreter_read_chain(&graph.pins[input.pin as usize]);
                let chain: Vec<Option<u32>> = chain.iter().map(pin_of).collect();
                let planned: Vec<Option<u32>> = input.chain.iter().copied().map(Some).collect();
                if chain != planned || cycle != input.cycle {
                    differ(
                        &format!("read chains of pin {}", input.pin),
                        format!("{planned:?} cycle {}", input.cycle),
                        format!("{chain:?} cycle {cycle}"),
                    );
                }
            }

            let outputs: Vec<Arc<InternalPin>> = run_node
                .pins
                .iter()
                .filter(|pin| {
                    pin.pin_type == PinType::Output && pin.data_type == VariableType::Execution
                })
                .cloned()
                .collect();
            let planned: Vec<u32> = plan.exec_outputs.iter().map(|output| output.pin).collect();
            let found: Vec<Option<u32>> = outputs.iter().map(pin_of).collect();
            if found != planned.iter().copied().map(Some).collect::<Vec<_>>() {
                differ(
                    "execution outputs",
                    format!("{planned:?}"),
                    format!("{found:?}"),
                );
                continue;
            }
            for (output, run_output) in plan.exec_outputs.iter().zip(outputs.iter()) {
                let single = targets_of(targets_for_single_exec_output(run_output));
                if single != plan_targets(&output.targets) {
                    differ(
                        &format!("targets of output {}", output.pin),
                        format!("{:?}", output.targets),
                        format!("{single:?}"),
                    );
                }
                let alone = targets_of(targets_for_exec_outputs(std::slice::from_ref(run_output)));
                let planned = Self::targets_of_outputs([output]);
                if alone != plan_targets(&planned) {
                    differ(
                        &format!("reach of output {}", output.pin),
                        format!("{planned:?}"),
                        format!("{alone:?}"),
                    );
                }
            }
            if outputs.len() > 1 {
                let together = targets_of(targets_for_exec_outputs(&outputs));
                let planned = Self::targets_of_outputs(plan.exec_outputs.iter());
                if together != plan_targets(&planned) {
                    differ(
                        "targets when every output fired",
                        format!("{planned:?}"),
                        format!("{together:?}"),
                    );
                }
            }
        }
        differences
    }
}

/// The board variables a run's frame holds, by id, at their template index. A variable a
/// layer declares as well is left out: a function's local scope could shadow it.
fn frame_variables(template: &CompiledRunTemplate) -> AHashMap<Arc<str>, u32> {
    let local: AHashSet<&str> = template
        .board
        .layers
        .values()
        .flat_map(|layer| layer.variables.keys().map(String::as_str))
        .collect();
    template
        .variables
        .iter()
        .enumerate()
        .filter(|(_, declared)| !local.contains(declared.variable.id.as_str()))
        .map(|(slot, declared)| (Arc::from(declared.variable.id.as_str()), slot as u32))
        .collect()
}

/// A node wired to an error handler keeps its `run`, because failures have to reach the
/// handler; so does an offline-only node, because `run` is where the environment refuses it.
fn inline_op(
    template: &CompiledRunTemplate,
    variables: &AHashMap<Arc<str>, u32>,
    node: &TemplateNode,
) -> Option<Arc<dyn InlineOp>> {
    if node.only_offline || node.lookup.by_name.contains_key("auto_handle_error") {
        return None;
    }
    node.logic
        .inline(&InlineBinder::new(template, variables, node))
}

/// The node's role, under the same conditions as its op.
fn inline_role(
    template: &CompiledRunTemplate,
    variables: &AHashMap<Arc<str>, u32>,
    node: &TemplateNode,
) -> Option<InlineRole> {
    if node.only_offline || node.lookup.by_name.contains_key("auto_handle_error") {
        return None;
    }
    node.logic
        .inline_role(&InlineBinder::new(template, variables, node))
}

/// The fused update of node `update`, when the graph proves no one sees the copies it skips:
/// see [`FusedUpdate`].
fn fused_update(
    template: &CompiledRunTemplate,
    variables: &AHashMap<Arc<str>, u32>,
    pin_owner: &[u32],
    roles: &[Option<InlineRole>],
    pure_parents: &[Box<[u32]>],
    update: u32,
) -> Option<FusedUpdate> {
    let pins = &template.pins;
    let binder = InlineBinder::new(template, variables, &template.nodes[update as usize]);
    let Some(InlineRole::Update {
        subject_in,
        subject_out,
        exec_out: update_exec,
        update: op,
    }) = &roles[update as usize]
    else {
        return None;
    };
    let subject_in = binder.pin_index(*subject_in);
    let subject_out = binder.pin_index(*subject_out);
    let update_exec_pin = binder.pin_index(*update_exec);

    let read_value = sole(&pins[subject_in as usize].depends_on)?;
    let read = pin_owner[read_value as usize];
    let read_node = template.nodes.get(read as usize)?;
    let read_binder = InlineBinder::new(template, variables, read_node);
    let Some(InlineRole::ReadVariable {
        reference: read_reference,
        value,
    }) = &roles[read as usize]
    else {
        return None;
    };
    let reference = constant_string(template, read_binder.pin_index(*read_reference))?;
    if read_binder.pin_index(*value) != read_value
        || sole(&pins[read_value as usize].connected_to)? != subject_in
        || !pure_parents[read as usize].is_empty()
    {
        return None;
    }

    let write_exec_in = sole(&pins[update_exec_pin as usize].connected_to)?;
    let write = pin_owner[write_exec_in as usize];
    let write_node = template.nodes.get(write as usize)?;
    let write_binder = InlineBinder::new(template, variables, write_node);
    let Some(InlineRole::WriteVariable {
        reference: write_reference,
        value_in,
        value_out,
        exec_out: write_exec,
    }) = &roles[write as usize]
    else {
        return None;
    };
    let value_in = write_binder.pin_index(*value_in);
    let value_out = write_binder.pin_index(*value_out);
    let write_exec_in_pin = &pins[write_exec_in as usize];
    if write_exec_in_pin.pin_type != PinType::Input
        || write_exec_in_pin.data_type != VariableType::Execution
        || sole(&write_exec_in_pin.depends_on)? != update_exec_pin
        || constant_string(template, write_binder.pin_index(*write_reference))? != reference
        || sole(&pins[value_in as usize].depends_on)? != subject_out
        || sole(&pins[subject_out as usize].connected_to)? != value_in
        || !pins[value_out as usize].connected_to.is_empty()
        || !pure_parents[write as usize].is_empty()
    {
        return None;
    }
    let plain = |pin: u32| {
        let pin = &pins[pin as usize];
        pin.data_type != VariableType::Geometry
            && !(pin.data_type == VariableType::Byte && pin.value_type == ValueType::Array)
    };
    if ![read_value, subject_in, subject_out, value_in, value_out]
        .into_iter()
        .all(plain)
    {
        return None;
    }

    Some(FusedUpdate {
        variable: read_binder.variable(*read_reference),
        reference,
        update: op.clone(),
        read,
        read_reference: *read_reference,
        update_exec: *update_exec,
        write,
        write_reference: *write_reference,
        write_exec: *write_exec,
    })
}

fn sole(pins: &[u32]) -> Option<u32> {
    match pins {
        [pin] => Some(*pin),
        _ => None,
    }
}

/// The string an unconnected pin holds unless a run writes it: its default.
fn constant_string(template: &CompiledRunTemplate, pin: u32) -> Option<Arc<str>> {
    let pin = &template.pins[pin as usize];
    if !pin.depends_on.is_empty() {
        return None;
    }
    pin.default_value.as_deref()?.as_str().map(Arc::from)
}

struct PlanPureGraph<'a> {
    pure_parents: &'a [Box<[u32]>],
}

impl PureGraph for PlanPureGraph<'_> {
    type Node = u32;

    fn key(&self, node: &u32) -> usize {
        *node as usize
    }

    fn for_each_pure_parent(&self, node: &u32, mut visit: impl FnMut(u32)) {
        for &parent in self.pure_parents[*node as usize].iter() {
            visit(parent);
        }
    }
}

fn plan_pure_program(pure_parents: &[Box<[u32]>], roots: &[u32]) -> (Box<[u32]>, bool) {
    let graph = PlanPureGraph { pure_parents };
    let mut walk = PureWalk::new(roots.iter().copied());
    let mut program = Vec::new();
    while let Some(step) = walk.next(&graph) {
        match step {
            PureStep::Run(node) => program.push(node),
            PureStep::Cycle => return (program.into_boxed_slice(), true),
        }
    }
    (program.into_boxed_slice(), false)
}

/// Pure owners of every pin a data input depends on, looking through relay pins; first
/// occurrence wins. Mirrors `collect_pure_parents` in the interpreter.
fn collect_pure_parents(
    template: &CompiledRunTemplate,
    pin_owner: &[u32],
    pins: &[u32],
) -> Box<[u32]> {
    let mut parents = Vec::new();
    for &pin in pins {
        let input = &template.pins[pin as usize];
        if input.pin_type != PinType::Input || input.data_type == VariableType::Execution {
            continue;
        }
        let mut visited = AHashSet::new();
        let mut stack: Vec<u32> = input.depends_on.to_vec();
        while let Some(dependency) = stack.pop() {
            if !visited.insert(dependency) {
                continue;
            }
            match pin_owner[dependency as usize] {
                NONE_IDX => stack.extend(template.pins[dependency as usize].depends_on.iter()),
                owner if template.nodes[owner as usize].is_pure => parents.push(owner),
                _ => {}
            }
        }
    }
    let mut seen = AHashSet::new();
    parents.retain(|parent| seen.insert(*parent));
    parents.into_boxed_slice()
}

fn plan_input(template: &CompiledRunTemplate, pin: u32) -> PlanInput {
    let mut chain = Vec::new();
    let mut visited = AHashSet::from([pin]);
    let mut current = pin;
    while let Some(&next) = template.pins[current as usize].depends_on.first() {
        if !visited.insert(next) {
            return PlanInput {
                pin,
                chain: chain.into_boxed_slice(),
                cycle: true,
            };
        }
        chain.push(next);
        current = next;
    }
    PlanInput {
        pin,
        chain: chain.into_boxed_slice(),
        cycle: false,
    }
}

/// The interpreter's read of `pin` without values: follow the first dependency until a pin
/// has none (see `evaluate_pin_shared`).
fn interpreter_read_chain(pin: &Arc<InternalPin>) -> (Vec<Arc<InternalPin>>, bool) {
    let mut chain = Vec::new();
    let mut visited = AHashSet::from([ptr_key(pin)]);
    let mut current = pin.clone();
    while let Some(next) = current.depends_on().first().and_then(Weak::upgrade) {
        if !visited.insert(ptr_key(&next)) {
            return (chain, true);
        }
        chain.push(next.clone());
        current = next;
    }
    (chain, false)
}

fn plan_exec_output(template: &CompiledRunTemplate, pin_owner: &[u32], pin: u32) -> PlanExecOutput {
    let connections = &template.pins[pin as usize].connected_to;

    let mut targets: Vec<(u32, Vec<u32>)> = Vec::new();
    let mut visited = AHashSet::new();
    let mut relays = Vec::new();
    let mut visit = |next: u32, relays: &mut Vec<u32>| {
        if !visited.insert(next) {
            return;
        }
        match pin_owner[next as usize] {
            NONE_IDX => relays.extend(template.pins[next as usize].connected_to.iter()),
            owner => match targets.iter_mut().find(|(node, _)| *node == owner) {
                Some((_, pins)) => pins.push(next),
                None => targets.push((owner, vec![next])),
            },
        }
    };
    for &next in connections.iter() {
        visit(next, &mut relays);
    }
    while let Some(next) = relays.pop() {
        visit(next, &mut relays);
    }

    let mut reach = Vec::new();
    let mut visited = AHashSet::new();
    let mut stack: Vec<u32> = connections.to_vec();
    while let Some(next) = stack.pop() {
        if !visited.insert(next) {
            continue;
        }
        match pin_owner[next as usize] {
            NONE_IDX => stack.extend(template.pins[next as usize].connected_to.iter()),
            owner => reach.push((owner, next)),
        }
    }

    PlanExecOutput {
        pin,
        targets: targets
            .into_iter()
            .map(|(node, pins)| PlanTarget {
                node,
                through_pins: pins.into_boxed_slice(),
            })
            .collect(),
        reach: reach.into_boxed_slice(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::flow::board::{Board, Layer, LayerType};
    use crate::flow::execution::context::ExecutionContext;
    use crate::flow::node::{Node, NodeLogic};
    use crate::flow::pin::{Pin, ValueType};
    use crate::state::FlowNodeRegistryInner;
    use flow_like_storage::Path;
    use flow_like_types::{Result, async_trait, json::json};
    use std::collections::BTreeSet;

    const IN: PinType = PinType::Input;
    const OUT: PinType = PinType::Output;
    const EXEC: VariableType = VariableType::Execution;
    const INT: VariableType = VariableType::Integer;

    struct TestLogic(Node);

    #[async_trait]
    impl NodeLogic for TestLogic {
        fn get_node(&self) -> Node {
            self.0.clone()
        }

        async fn run(&self, _: &mut ExecutionContext) -> Result<()> {
            Ok(())
        }
    }

    struct Fixture {
        board: Board,
        registry: FlowNodeRegistryInner,
    }

    impl Fixture {
        fn new() -> Self {
            Self {
                board: Board::new_detached(None, Path::default()),
                registry: FlowNodeRegistryInner::new(16),
            }
        }

        fn node(&mut self, id: &str, pins: &[(&str, PinType, VariableType)]) {
            let mut node = Node::new(id, id, "", "Tests");
            node.id = id.to_string();
            for (name, pin_type, data_type) in pins {
                match pin_type {
                    PinType::Input => node.add_input_pin(name, name, "", data_type.clone()),
                    PinType::Output => node.add_output_pin(name, name, "", data_type.clone()),
                };
            }
            self.registry
                .insert(node.clone(), Arc::new(TestLogic(node.clone())));
            self.board.nodes.insert(node.id.clone(), node);
        }

        fn relay(&mut self, id: &str, pin_type: PinType, data_type: VariableType) {
            let layer = self
                .board
                .layers
                .entry("group".to_string())
                .or_insert_with(|| {
                    Layer::new("group".into(), "group".into(), LayerType::Collapsed)
                });
            let index = layer.pins.len() as u16;
            layer.pins.insert(
                id.to_string(),
                Pin {
                    id: id.to_string(),
                    name: id.to_string(),
                    friendly_name: id.to_string(),
                    description: String::new(),
                    pin_type,
                    data_type,
                    schema: None,
                    value_type: ValueType::Normal,
                    depends_on: BTreeSet::new(),
                    connected_to: BTreeSet::new(),
                    default_value: None,
                    index,
                    options: None,
                    value: None,
                },
            );
        }

        /// `node.pin` names a node pin, a bare id a relay pin.
        fn pin_id(&self, pin: &str) -> String {
            match pin.split_once('.') {
                Some((node, name)) => self.board.nodes[node]
                    .get_pin_by_name(name)
                    .unwrap_or_else(|| panic!("{pin} is missing"))
                    .id
                    .clone(),
                None => pin.to_string(),
            }
        }

        fn pin_mut(&mut self, id: &str) -> &mut Pin {
            if let Some(node) = self
                .board
                .nodes
                .values_mut()
                .find(|node| node.pins.contains_key(id))
            {
                return node.pins.get_mut(id).expect("pin exists");
            }
            self.board
                .layers
                .values_mut()
                .find_map(|layer| layer.pins.get_mut(id))
                .unwrap_or_else(|| panic!("pin {id} is missing"))
        }

        fn link(&mut self, from: &str, to: &str) {
            let (from, to) = (self.pin_id(from), self.pin_id(to));
            self.pin_mut(&from).connected_to.insert(to.clone());
            self.pin_mut(&to).depends_on.insert(from);
        }

        fn template(self) -> CompiledRunTemplate {
            CompiledRunTemplate::from_board(Arc::new(self.board), &self.registry)
                .expect("the test board compiles")
        }
    }

    fn fixture() -> Fixture {
        let mut f = Fixture::new();
        f.node("entry", &[("exec_out", OUT, EXEC)]);
        f.node(
            "step",
            &[
                ("exec_in", IN, EXEC),
                ("a", IN, INT),
                ("b", IN, INT),
                ("exec_out", OUT, EXEC),
                ("other", OUT, EXEC),
            ],
        );
        f.board
            .nodes
            .get_mut("step")
            .unwrap()
            .pins
            .values_mut()
            .find(|pin| pin.name == "b")
            .unwrap()
            .set_default_value(Some(json!(1)));
        f.node("one", &[("out", OUT, INT)]);
        f.node("two", &[("in", IN, INT), ("out", OUT, INT)]);
        f.node("sum", &[("x", IN, INT), ("y", IN, INT), ("out", OUT, INT)]);
        f.node("after_a", &[("exec_in", IN, EXEC)]);
        f.node("after_b", &[("exec_in", IN, EXEC)]);
        f.node("loop_a", &[("in", IN, INT), ("out", OUT, INT)]);
        f.node("loop_b", &[("in", IN, INT), ("out", OUT, INT)]);
        f.node(
            "cyclic",
            &[
                ("exec_in", IN, EXEC),
                ("value", IN, INT),
                ("looped", IN, INT),
            ],
        );
        f.relay("data_relay", IN, INT);
        f.relay("exec_relay", IN, EXEC);
        f.relay("ring_a", IN, INT);
        f.relay("ring_b", IN, INT);

        f.link("entry.exec_out", "step.exec_in");
        f.link("sum.out", "step.a");
        f.link("one.out", "two.in");
        f.link("one.out", "sum.x");
        f.link("two.out", "sum.x");
        f.link("two.out", "data_relay");
        f.link("data_relay", "sum.y");
        f.link("step.exec_out", "after_a.exec_in");
        f.link("step.exec_out", "exec_relay");
        f.link("exec_relay", "after_b.exec_in");
        f.link("step.other", "after_b.exec_in");
        f.link("loop_a.out", "loop_b.in");
        f.link("loop_b.out", "loop_a.in");
        f.link("loop_a.out", "cyclic.value");
        f.link("ring_a", "ring_b");
        f.link("ring_b", "ring_a");
        f.link("ring_a", "cyclic.looped");
        f
    }

    #[test]
    fn plan_matches_the_interpreter_graph() {
        let template = fixture().template();
        let plan = ExecutionPlan::compile(&template);
        assert_eq!(plan.verify(&template), Vec::<String>::new());
    }

    #[test]
    fn plan_schedules_pure_dependencies_and_resolves_reads() {
        let template = fixture().template();
        let plan = ExecutionPlan::compile(&template);
        let idx = |id: &str| template.node_idx_by_id[id];
        let node = |id: &str| &plan.nodes()[idx(id) as usize];
        let input = |node_id: &str, name: &str| {
            node(node_id)
                .inputs
                .iter()
                .find(|input| template.pins[input.pin as usize].name.as_ref() == name)
                .unwrap_or_else(|| panic!("{node_id}.{name} is not a data input"))
        };
        let output = |node_id: &str, name: &str| {
            node(node_id)
                .exec_outputs
                .iter()
                .find(|output| template.pins[output.pin as usize].name.as_ref() == name)
                .unwrap_or_else(|| panic!("{node_id}.{name} is not an execution output"))
        };

        let step = node("step");
        assert_eq!(&*step.pure_parents, &[idx("sum")]);
        let program = &step.pure_program;
        let position = |id: &str| program.iter().position(|&n| n == idx(id)).unwrap();
        assert_eq!(program.len(), 3);
        assert!(position("one") < position("two"));
        assert_eq!(position("sum"), 2);
        assert!(!step.pure_cycle);

        let a = input("step", "a");
        assert_eq!(a.chain.len(), 1);
        assert_eq!(plan.pin_owner(a.chain[0]), Some(idx("sum")));
        assert!(input("step", "b").chain.is_empty());
        let y = input("sum", "y");
        assert_eq!(y.chain.len(), 2);
        assert_eq!(plan.pin_owner(y.chain[0]), None);
        assert_eq!(plan.pin_owner(y.chain[1]), Some(idx("two")));
        let mut sum_parents = node("sum").pure_parents.to_vec();
        sum_parents.sort_unstable();
        let mut expected = vec![idx("one"), idx("two")];
        expected.sort_unstable();
        assert_eq!(sum_parents, expected);

        let mut targets: Vec<u32> = output("step", "exec_out")
            .targets
            .iter()
            .map(|target| target.node)
            .collect();
        targets.sort_unstable();
        let mut expected = vec![idx("after_a"), idx("after_b")];
        expected.sort_unstable();
        assert_eq!(targets, expected);
        let other = &output("step", "other").targets;
        assert_eq!(other.len(), 1);
        assert_eq!(other[0].node, idx("after_b"));
        let together = ExecutionPlan::targets_of_outputs(step.exec_outputs.iter());
        assert_eq!(together.len(), 2);
        let after_b = together
            .iter()
            .find(|target| target.node == idx("after_b"))
            .unwrap();
        assert_eq!(after_b.through_pins.len(), 1);

        let cyclic = node("cyclic");
        assert_eq!(&*cyclic.pure_parents, &[idx("loop_a")]);
        assert!(cyclic.pure_program.is_empty());
        assert!(cyclic.pure_cycle);
        assert!(input("cyclic", "looped").cycle);
        assert!(!input("cyclic", "value").cycle);
    }
}
