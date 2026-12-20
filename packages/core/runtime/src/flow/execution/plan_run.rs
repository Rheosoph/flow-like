//! Running a board on its [`ExecutionPlan`].
//!
//! The interpreter's entry points stay the same. With a [`RunPlan`] on the context, an
//! activation runs the node's planned pure program instead of walking the graph for it, and
//! successors come from the planned targets of the exec outputs that fired. Pins stay the
//! storage, so nodes that drive their bodies through `InternalNode::trigger` work on either
//! engine, and both engines can serve the same run.

use super::inline::{Inline, InlineIo, InlinePin, InlineScope, InlineVariables, node_logs};
use super::internal_node::{ExecutionTarget, InternalNode};
use super::internal_pin::InternalPin;
use super::log::LogMessage;
use super::trace::Trace;
use crate::flow::compiled::plan::{ExecutionPlan, PlanNode, PlanTarget};
use crate::flow::utils::resolve_pin_shared;
use crate::flow::variable::{Declared, Variable, VariableCell};
use ahash::AHashMap;
use flow_like_types::{Value, sync::Mutex};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::SystemTime;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ExecutionEngine {
    /// Walks the board graph on every activation.
    Interpreter,
    /// Follows the template's compiled [`ExecutionPlan`].
    #[default]
    Plan,
}

impl ExecutionEngine {
    pub const ENV: &str = "FLOW_LIKE_EXECUTION_ENGINE";

    /// The plan engine, unless `FLOW_LIKE_EXECUTION_ENGINE=interpreter` keeps every run of the
    /// process on the interpreter. A checkpoint taken on one engine resumes on the other.
    pub fn from_env() -> Self {
        match std::env::var(Self::ENV).as_deref() {
            Ok("interpreter") => Self::Interpreter,
            _ => Self::Plan,
        }
    }
}

/// The template's shared [`ExecutionPlan`] with the run's nodes and pins at the plan's indices.
pub struct RunPlan {
    plan: Arc<ExecutionPlan>,
    nodes: Arc<[Arc<InternalNode>]>,
    pins: Arc<[Arc<InternalPin>]>,
    /// Nodes a top-level inline step already gave a trace, so later visits need none.
    visited: Box<[AtomicBool]>,
    /// The run's scope and its variables' value cells at the template's variable indices,
    /// the slots the plan binds. A cell keeps its identity for the whole run.
    variables: Arc<Mutex<AHashMap<String, Variable>>>,
    frame: Box<[Arc<VariableCell>]>,
}

impl RunPlan {
    pub(crate) fn new(
        plan: Arc<ExecutionPlan>,
        nodes: Arc<[Arc<InternalNode>]>,
        pins: Arc<[Arc<InternalPin>]>,
        variables: Arc<Mutex<AHashMap<String, Variable>>>,
        frame: Box<[Arc<VariableCell>]>,
    ) -> Self {
        let visited = nodes.iter().map(|_| AtomicBool::new(false)).collect();
        Self {
            plan,
            nodes,
            pins,
            visited,
            variables,
            frame,
        }
    }

    /// What ops reach in `global` and `local`, with the frame when `global` is this run's
    /// scope.
    pub(crate) fn inline_variables<'a>(
        &'a self,
        global: &'a Arc<Mutex<AHashMap<String, Variable>>>,
        local: Option<&'a Mutex<AHashMap<String, Variable>>>,
    ) -> InlineVariables<'a> {
        let frame: &[Arc<VariableCell>] = if Arc::ptr_eq(global, &self.variables) {
            &self.frame
        } else {
            &[]
        };
        InlineVariables {
            global,
            local,
            frame,
        }
    }

    /// Forget which nodes have a trace, for a run that starts over.
    pub(crate) fn reset_visits(&self) {
        for visited in self.visited.iter() {
            visited.store(false, Ordering::Relaxed);
        }
    }

    /// Marks exactly `traced` as having a trace. Indices past the plan are ignored. A node
    /// marked without one only goes without its empty first-visit trace, which the run drops
    /// for a node it recorded a visit for anyway.
    pub(crate) fn restore_traced(&self, traced: &[u32]) {
        self.reset_visits();
        for &index in traced {
            if let Some(visited) = self.visited.get(index as usize) {
                visited.store(true, Ordering::Relaxed);
            }
        }
    }

    /// The plan of `node`, when `node` belongs to this run.
    pub(crate) fn plan_node(&self, node: &InternalNode) -> Option<&PlanNode> {
        let index = node.plan_index()? as usize;
        let run_node = self.nodes.get(index)?;
        std::ptr::eq(Arc::as_ptr(run_node), node).then(|| &self.plan.nodes()[index])
    }

    pub(crate) fn node(&self, index: u32) -> &Arc<InternalNode> {
        &self.nodes[index as usize]
    }

    fn planned(&self, index: u32) -> &PlanNode {
        &self.plan.nodes()[index as usize]
    }

    /// Runs the pure program of `planned`, then `node`, through their inline ops in `io`'s
    /// scope. `false` as soon as one falls back: what ran before stays written, and the
    /// generic activation that takes over writes it again.
    pub(crate) fn run_activation<'a>(
        &'a self,
        planned: &PlanNode,
        node: &'a InternalNode,
        io: &mut InlineIo<'a>,
    ) -> bool {
        if !planned.inline_activation {
            return false;
        }
        for &parent in planned.pure_program.iter() {
            let Some(op) = self.planned(parent).inline.as_deref() else {
                return false;
            };
            io.retarget(self.node(parent));
            if let Inline::Fallback = op.run(io) {
                return false;
            }
        }
        let Some(op) = planned.inline.as_deref() else {
            return false;
        };
        io.retarget(node);
        matches!(op.run(io), Inline::Done)
    }

    /// The fused update of `planned`
    /// (see [`FusedUpdate`](crate::flow::compiled::plan::FusedUpdate)): the pure program
    /// without the variable read, the update on the variable in place, and the exec outputs
    /// the update and the write fire. `false` while the variable is still untouched when the
    /// update has to run unfused: another variable named at run time, a busy lock, an op or
    /// an update that falls back (an update whose `run` materializes byte handles does so
    /// under a byte store).
    pub(crate) fn run_fused<'a>(
        &'a self,
        planned: &PlanNode,
        node: &'a InternalNode,
        io: &mut InlineIo<'a>,
    ) -> bool {
        let Some(fused) = &planned.fused else {
            return false;
        };
        if !self.names(io, fused.read, fused.read_reference, &fused.reference)
            || !self.names(io, fused.write, fused.write_reference, &fused.reference)
        {
            return false;
        }
        for &parent in planned.pure_program.iter() {
            if parent == fused.read {
                continue;
            }
            let Some(op) = self.planned(parent).inline.as_deref() else {
                return false;
            };
            io.retarget(self.node(parent));
            if let Inline::Fallback = op.run(io) {
                return false;
            }
        }
        io.retarget(node);
        let Some(cell) = io.variable(fused.variable.as_ref(), &fused.reference) else {
            return false;
        };
        let Ok(mut subject) = cell.try_lock() else {
            return false;
        };
        if !subject.declared().is_some_and(Declared::accepts_any) {
            return false;
        }
        let expands = io.has_byte_store() && fused.update.expands_handles();
        if expands && !subject.holds_no_byte_handles() {
            return false;
        }
        if let Inline::Fallback = fused.update.update(io, &mut subject) {
            return false;
        }
        if expands {
            subject.keep_no_byte_handles();
        }
        drop(subject);
        io.fire(fused.update_exec, true);
        io.retarget(self.node(fused.write));
        io.fire(fused.write_exec, true);
        true
    }

    fn names<'a>(
        &'a self,
        io: &mut InlineIo<'a>,
        node: u32,
        reference: InlinePin,
        expected: &str,
    ) -> bool {
        io.retarget(self.node(node));
        io.read(reference)
            .is_some_and(|name| name.as_str() == Some(expected))
    }

    /// A top-level step on the plan's inline ops alone: the successors, and the traces a
    /// merged step context would hand the run, the node before its pure parents: an empty
    /// one for every node this run has not traced yet, and one for every node that logged.
    /// `None` when a node of the activation has to run through its logic.
    pub(crate) fn step_inline(
        &self,
        node: &InternalNode,
        variables: &Arc<Mutex<AHashMap<String, Variable>>>,
        local_variables: Option<&Mutex<AHashMap<String, Variable>>>,
        scope: InlineScope,
        nodes_executed: &AtomicU64,
    ) -> Option<(Vec<ExecutionTarget>, Vec<Trace>)> {
        let planned = self.plan_node(node)?;
        let index = node.plan_index()?;
        let variables = self.inline_variables(variables, local_variables);
        let mut io = InlineIo::new(node, None, variables, scope);
        if !self.run_activation(planned, node, &mut io) {
            return None;
        }
        let mut logs = io.take_logs();
        let at = step_time(&logs);
        let traces = self.step_traces(planned, index, &mut logs, at, nodes_executed);
        Some((self.exec_targets(planned, None), traces))
    }

    /// The variable write `node`'s update is fused with, when it has one.
    pub(crate) fn fused_write(&self, node: &InternalNode) -> Option<&Arc<InternalNode>> {
        Some(self.node(self.plan_node(node)?.fused.as_ref()?.write))
    }

    /// [`Self::step_inline`] for an update fused with the variable write after it: the two
    /// steps the run loop would take one after the other, the write's counted against
    /// `limit` as the loop counts it. `None`, the count untouched, when the two have to step
    /// apart.
    pub(crate) fn step_fused(
        &self,
        node: &InternalNode,
        variables: &Arc<Mutex<AHashMap<String, Variable>>>,
        local_variables: Option<&Mutex<AHashMap<String, Variable>>>,
        scope: InlineScope,
        nodes_executed: &AtomicU64,
        limit: u64,
    ) -> Option<(Vec<ExecutionTarget>, Vec<Trace>)> {
        let planned = self.plan_node(node)?;
        let index = node.plan_index()?;
        let write_index = planned.fused.as_ref()?.write;
        let write = self.node(write_index);
        let write_planned = self.plan_node(write)?;
        let calls = &write.exec_calls;
        if calls.fetch_add(1, Ordering::Relaxed) >= limit {
            calls.fetch_sub(1, Ordering::Relaxed);
            return None;
        }
        let variables = self.inline_variables(variables, local_variables);
        let mut io = InlineIo::new(node, None, variables, scope);
        if !self.run_fused(planned, node, &mut io) {
            calls.fetch_sub(1, Ordering::Relaxed);
            return None;
        }
        let mut logs = io.take_logs();
        let at = step_time(&logs);
        let mut traces = self.step_traces(planned, index, &mut logs, at, nodes_executed);
        traces.extend(self.step_traces(write_planned, write_index, &mut logs, at, nodes_executed));
        Some((self.exec_targets(write_planned, None), traces))
    }

    /// The traces of one step's activation, the node before its pure parents, and its count.
    fn step_traces(
        &self,
        planned: &PlanNode,
        index: u32,
        logs: &mut Vec<(Arc<str>, LogMessage)>,
        at: SystemTime,
        nodes_executed: &AtomicU64,
    ) -> Vec<Trace> {
        nodes_executed.fetch_add(planned.pure_program.len() as u64 + 1, Ordering::Relaxed);
        std::iter::once(&index)
            .chain(planned.pure_program.iter())
            .filter_map(|&visited| {
                let node_id = &self.node(visited).meta.id;
                self.step_trace(visited, node_logs(logs, node_id), at)
            })
            .collect()
    }

    fn step_trace(&self, index: u32, logs: Vec<LogMessage>, at: SystemTime) -> Option<Trace> {
        let visited = &self.visited[index as usize];
        let first = !(visited.load(Ordering::Relaxed) || visited.swap(true, Ordering::Relaxed));
        let node_id = self.node(index).meta.id.clone();
        if !logs.is_empty() {
            return Some(Trace::logged(node_id, logs, at));
        }
        first.then(|| Trace::visit(node_id, at))
    }

    pub(crate) fn pin(&self, index: u32) -> &Arc<InternalPin> {
        &self.pins[index as usize]
    }

    /// The nodes started by the exec outputs of `planned` that hold `true`, as
    /// `InternalNode::get_connected_exec` finds them.
    pub(crate) fn exec_targets(
        &self,
        planned: &PlanNode,
        overrides: Option<&BTreeMap<String, Arc<Value>>>,
    ) -> Vec<ExecutionTarget> {
        let mut fired = planned.exec_outputs.iter().filter(|output| {
            matches!(
                resolve_pin_shared(self.pin(output.pin).clone(), overrides).as_deref(),
                Ok(Value::Bool(true))
            )
        });
        let Some(first) = fired.next() else {
            return Vec::new();
        };
        let Some(second) = fired.next() else {
            return self.targets(&first.targets);
        };
        self.targets(&ExecutionPlan::targets_of_outputs(
            [first, second].into_iter().chain(fired),
        ))
    }

    fn targets(&self, targets: &[PlanTarget]) -> Vec<ExecutionTarget> {
        targets
            .iter()
            .map(|target| ExecutionTarget {
                node: self.node(target.node).clone(),
                through_pins: target
                    .through_pins
                    .iter()
                    .map(|&pin| self.pin(pin).clone())
                    .collect(),
                parked: None,
            })
            .collect()
    }
}

/// The time a step's traces carry. Inline steps run only above Debug, where the run keeps no
/// empty trace and so never reads a visit's time: the clock is read only when a node logged.
fn step_time(logs: &[(Arc<str>, LogMessage)]) -> SystemTime {
    if logs.is_empty() {
        SystemTime::UNIX_EPOCH
    } else {
        SystemTime::now()
    }
}
