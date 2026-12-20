//! Inline ops: how the plan engine runs a node without building an `ExecutionContext`.
//!
//! A node opts in through [`NodeLogic::inline`](crate::flow::node::NodeLogic::inline), which
//! binds its pins by name when the plan is compiled. At run time the op reads and writes the
//! pin cells and variables its `run` would. When anything is off the common path (a missing or
//! mistyped value, a value a pin would reject, a busy lock) it returns [`Inline::Fallback`]
//! before writing anything observable, and the node runs through `run`. Errors therefore
//! always come from `run`; log lines an op writes land in the trace its node's context would
//! have merged.

use super::LogLevel;
use super::byte_store::{self, INLINE_BYTES_MAX};
use super::context::ExecutionContext;
use super::internal_node::InternalNode;
use super::internal_pin::InternalPin;
use super::log::LogMessage;
use super::log_flush_policy::LogFlushPolicy;
use crate::flow::cell::Cell;
use crate::flow::compiled::template::{CompiledRunTemplate, TemplateNode};
use crate::flow::pin::PinType;
use crate::flow::utils::{resolve_pin_cell, resolve_pin_shared};
use crate::flow::variable::{Variable, VariableCell, VariableType};
use ahash::AHashMap;
use flow_like_types::{Value, sync::Mutex};
use std::collections::BTreeMap;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

pub enum Inline {
    /// The node ran: its outputs and exec pins hold what `run` would have written.
    Done,
    /// Nothing observable was written; the node has to run through its `run`.
    Fallback,
}

impl From<Option<()>> for Inline {
    fn from(ran: Option<()>) -> Self {
        match ran {
            Some(()) => Self::Done,
            None => Self::Fallback,
        }
    }
}

pub trait InlineOp: Send + Sync {
    fn run(&self, io: &mut InlineIo<'_>) -> Inline;
}

/// A node's change to one input, applied to the value where it lives. The plan fuses it with
/// the variable read feeding that input and the variable write its result feeds, when no
/// other node reads either copy: `items = array::push(items, x)` then grows `items` in place
/// instead of copying it three times.
pub trait InlineUpdate: Send + Sync {
    /// Changes `subject` as `run` changes its copy of the input, or falls back before
    /// touching it. `subject` is the variable's value as stored: byte handles stay handles.
    fn update(&self, io: &mut InlineIo<'_>, subject: &mut Value) -> Inline;

    /// Whether `run` reads the input through the byte store, which expands the handles it
    /// carries. Under a store the plan then updates only a subject without handles, and the
    /// update falls back on any value it would add that carries one
    /// ([`InlineIo::expands`]), so the subject stays without.
    fn expands_handles(&self) -> bool {
        false
    }
}

/// What a node is to the plan besides its op.
pub enum InlineRole {
    /// Copies the variable `reference` names into `value`, as `variable_get` does.
    ReadVariable {
        reference: InlinePin,
        value: InlinePin,
    },
    /// Stores `value_in` in the variable `reference` names and on `value_out`, then fires
    /// `exec_out`, as `variable_set` does.
    WriteVariable {
        reference: InlinePin,
        value_in: InlinePin,
        value_out: InlinePin,
        exec_out: InlinePin,
    },
    /// Turns `subject_in` into `subject_out` through `update`, then fires `exec_out`.
    Update {
        subject_in: InlinePin,
        subject_out: InlinePin,
        exec_out: InlinePin,
        update: Arc<dyn InlineUpdate>,
    },
}

/// A pin of the node, bound by name when the plan is compiled.
#[derive(Clone, Copy, Debug)]
pub struct InlinePin(u16);

/// A variable an op names by a pin's default, bound to its slot in the run's frame when the
/// plan is compiled.
#[derive(Clone, Debug)]
pub struct InlineVariable {
    slot: u32,
    id: Arc<str>,
}

/// Binds an op to the pins of one placed node.
pub struct InlineBinder<'a> {
    template: &'a CompiledRunTemplate,
    /// The variables a run's frame holds, by id, at their slots.
    variables: &'a AHashMap<Arc<str>, u32>,
    node: &'a TemplateNode,
}

impl<'a> InlineBinder<'a> {
    pub(crate) fn new(
        template: &'a CompiledRunTemplate,
        variables: &'a AHashMap<Arc<str>, u32>,
        node: &'a TemplateNode,
    ) -> Self {
        Self {
            template,
            variables,
            node,
        }
    }

    /// The frame slot of the variable an unconnected input names by default. A run that
    /// writes another name into the pin reads that variable instead.
    pub fn variable(&self, reference: InlinePin) -> Option<InlineVariable> {
        let pin = &self.template.pins[self.pin_index(reference) as usize];
        if !pin.depends_on.is_empty() {
            return None;
        }
        let id = pin.default_value.as_deref()?.as_str()?;
        let (id, &slot) = self.variables.get_key_value(id)?;
        Some(InlineVariable {
            slot,
            id: id.clone(),
        })
    }

    /// The pin `context.get_pin_by_name(name)` finds, when it is a data input.
    pub fn input(&self, name: &str) -> Option<InlinePin> {
        self.pin(name, PinType::Input, false)
    }

    /// The pins `context.get_pins_by_name(name)` finds, in its order, when all are data inputs.
    pub fn inputs(&self, name: &str) -> Option<Box<[InlinePin]>> {
        self.node
            .lookup
            .by_name
            .get(name)?
            .iter()
            .map(|&offset| {
                let pin = &self.template.pins[self.node.pins[offset as usize] as usize];
                (pin.pin_type == PinType::Input && pin.data_type != VariableType::Execution)
                    .then_some(InlinePin(offset))
            })
            .collect()
    }

    /// The pin `context.get_pin_by_name(name)` finds, when it is a data output.
    pub fn output(&self, name: &str) -> Option<InlinePin> {
        self.pin(name, PinType::Output, false)
    }

    /// The pin `context.get_pin_by_name(name)` finds, when it is an exec output.
    pub fn exec_output(&self, name: &str) -> Option<InlinePin> {
        self.pin(name, PinType::Output, true)
    }

    /// The value a bound pin holds when nothing is connected to it or written to it.
    pub fn default_value(&self, pin: InlinePin) -> Option<&'a Arc<Value>> {
        self.template.pins[self.pin_index(pin) as usize]
            .default_value
            .as_ref()
    }

    /// The bound pin's index in the template.
    pub(crate) fn pin_index(&self, pin: InlinePin) -> u32 {
        self.node.pins[pin.0 as usize]
    }

    fn pin(&self, name: &str, pin_type: PinType, execution: bool) -> Option<InlinePin> {
        let offset = *self.node.lookup.by_name.get(name)?.first()?;
        let pin = &self.template.pins[self.node.pins[offset as usize] as usize];
        let is_execution = pin.data_type == VariableType::Execution;
        (pin.pin_type == pin_type && is_execution == execution).then_some(InlinePin(offset))
    }
}

/// What the context an op stands in for does with log lines and byte handles.
#[derive(Clone, Copy)]
pub(crate) struct InlineScope {
    level: LogLevel,
    /// A single line stays in the node's trace until it merges, instead of spilling to the
    /// run at once.
    merged: bool,
    /// The run holds a byte store, so reads that materialize expand the handles they meet.
    byte_store: bool,
}

impl InlineScope {
    pub(crate) fn new(
        level: LogLevel,
        spill_threshold: usize,
        flush_interval: Duration,
        byte_store: bool,
    ) -> Self {
        let policy = LogFlushPolicy {
            interval: flush_interval,
            spill_threshold,
        };
        Self {
            level,
            merged: !policy.should_spill(1, Duration::ZERO)
                && flush_interval >= Duration::from_secs(1),
            byte_store,
        }
    }
}

/// Takes the lines `node_id` logged out of `logs`.
pub(crate) fn node_logs(
    logs: &mut Vec<(Arc<str>, LogMessage)>,
    node_id: &Arc<str>,
) -> Vec<LogMessage> {
    if logs.is_empty() {
        return Vec::new();
    }
    let (own, rest): (Vec<_>, Vec<_>) = std::mem::take(logs)
        .into_iter()
        .partition(|(logged_by, _)| logged_by == node_id);
    *logs = rest;
    own.into_iter().map(|(_, log)| log).collect()
}

/// The variables an op reaches: the run's scope, the function's local scope, and the run's
/// frame, which holds the run's variables at the slots the plan bound.
pub(crate) struct InlineVariables<'a> {
    pub(crate) global: &'a Mutex<AHashMap<String, Variable>>,
    pub(crate) local: Option<&'a Mutex<AHashMap<String, Variable>>>,
    pub(crate) frame: &'a [Arc<VariableCell>],
}

/// What an op reaches at run time: its node's pins and the run's variables.
pub struct InlineIo<'a> {
    node: &'a InternalNode,
    overrides: Option<&'a mut BTreeMap<String, Arc<Value>>>,
    variables: InlineVariables<'a>,
    scope: InlineScope,
    logs: Vec<(Arc<str>, LogMessage)>,
}

static ACTIVE: LazyLock<Arc<Value>> = LazyLock::new(|| Arc::new(Value::Bool(true)));
static INACTIVE: LazyLock<Arc<Value>> = LazyLock::new(|| Arc::new(Value::Bool(false)));

impl<'a> InlineIo<'a> {
    pub(crate) fn new(
        node: &'a InternalNode,
        overrides: Option<&'a mut BTreeMap<String, Arc<Value>>>,
        variables: InlineVariables<'a>,
        scope: InlineScope,
    ) -> Self {
        Self {
            node,
            overrides,
            variables,
            scope,
            logs: Vec::new(),
        }
    }

    /// The lines the ops logged, each with the id of the node that logged it.
    pub(crate) fn take_logs(&mut self) -> Vec<(Arc<str>, LogMessage)> {
        std::mem::take(&mut self.logs)
    }

    pub(crate) fn retarget(&mut self, node: &'a InternalNode) {
        self.node = node;
    }

    fn pin(&self, pin: InlinePin) -> &'a Arc<InternalPin> {
        &self.node.pins[pin.0 as usize]
    }

    /// The value `run` reads from this input, or `None` where that read fails.
    pub fn read(&self, pin: InlinePin) -> Option<Arc<Value>> {
        resolve_pin_shared(self.pin(pin).clone(), self.overrides.as_deref()).ok()
    }

    /// The value `run` reads from this input, in the form its writer wrote it.
    pub fn read_cell(&self, pin: InlinePin) -> Option<Cell> {
        resolve_pin_cell(self.pin(pin).clone(), self.overrides.as_deref()).ok()
    }

    /// The input as `evaluate_pin::<i64>` reads it.
    pub fn read_i64(&self, pin: InlinePin) -> Option<i64> {
        self.read_cell(pin)?.as_i64()
    }

    /// The input as `evaluate_pin::<f64>` reads it.
    pub fn read_f64(&self, pin: InlinePin) -> Option<f64> {
        self.read_cell(pin)?.as_f64()
    }

    /// The input as `evaluate_pin::<bool>` reads it.
    pub fn read_bool(&self, pin: InlinePin) -> Option<bool> {
        self.read_cell(pin)?.as_bool()
    }

    /// Whether `set_pin_ref_shared_value` would store `value` on this output as it is.
    pub fn accepts(&self, pin: InlinePin, value: &Value) -> bool {
        let pin = self.pin(pin);
        pin.validate_value(value).is_ok() && !ExecutionContext::is_internable_byte_array(pin, value)
    }

    /// Stores `value` on an output as `publish_shared_pin_value` does. Check it with
    /// [`InlineIo::accepts`] before the op writes anything.
    pub fn write(&mut self, pin: InlinePin, value: Arc<Value>) {
        let pin = self.pin(pin);
        if let Some(overrides) = self.overrides.as_deref_mut() {
            overrides.insert(pin.id().to_string(), value.clone());
        }
        pin.set_shared_value(value);
    }

    /// Whether `set_pin_ref_cell` would store `cell` on this output as it is. A buffer past
    /// [`INLINE_BYTES_MAX`] would go into the run's store.
    pub fn accepts_cell(&self, pin: InlinePin, cell: &Cell) -> bool {
        match cell {
            Cell::Json(value) => self.accepts(pin, value),
            Cell::Bytes(bytes) => {
                bytes.len() <= INLINE_BYTES_MAX && self.pin(pin).data_type != VariableType::Geometry
            }
            _ => !ExecutionContext::checks_values(self.pin(pin)),
        }
    }

    /// Stores `cell` on an output as `set_pin_ref_cell` does. Check it with
    /// [`InlineIo::accepts_cell`] before the op writes anything.
    pub fn write_cell(&mut self, pin: InlinePin, cell: Cell) {
        match cell {
            Cell::Json(value) => self.write(pin, value),
            typed if self.overrides.is_some() => self.write(pin, typed.json_view()),
            typed => self.pin(pin).set_cell(typed),
        }
    }

    /// Whether a line logged here stays in the node's trace, as one logged by `run` would.
    /// When it is not, the op must fall back before writing anything.
    pub fn can_log(&self) -> bool {
        self.scope.merged
    }

    /// Whether the run holds a byte store. Without one, reads that materialize byte handles
    /// (`evaluate_pin_to_ref`, typed reads) return the stored value unchanged.
    pub fn has_byte_store(&self) -> bool {
        self.scope.byte_store
    }

    /// Whether a read that materializes (`evaluate_pin_to_ref`, typed reads) gives `run`
    /// something other than `value`: under a byte store, the handles it carries are expanded,
    /// or fail when their buffers are gone. An op falls back where this holds for a value it
    /// reads that way; for any other value the stored one is what `run` reads.
    pub fn expands(&self, value: &Arc<Value>) -> bool {
        self.scope.byte_store && byte_store::shared_carries_handle(value)
    }

    /// [`Self::expands`] for a value in the form its writer wrote it.
    pub fn expands_cell(&self, cell: &Cell) -> bool {
        self.scope.byte_store && byte_store::cell_carries_handle(cell)
    }

    /// Logs a line as `context.log_message` does: below the run's log level it is dropped.
    /// Check [`InlineIo::can_log`] first.
    pub fn log(&mut self, message: &str, level: LogLevel) {
        if level < self.scope.level {
            return;
        }
        let mut log = LogMessage::new(message, level, None);
        log.node_id = Some(self.node.meta.id.to_string());
        self.logs.push((self.node.meta.id.clone(), log));
    }

    /// Sets an exec output as `activate_exec_pin_ref` and `deactivate_exec_pin_ref` do.
    pub fn fire(&self, pin: InlinePin, active: bool) {
        let value: &Arc<Value> = if active { &ACTIVE } else { &INACTIVE };
        self.pin(pin).set_shared_value(value.clone());
    }

    /// The value cell of the variable `id` names, as `get_variable_value_ref` finds it. It
    /// comes from the frame when the plan bound `id` there (no local scope declares a frame
    /// variable), otherwise from the local scope first. `None` when the variable is missing
    /// or a scope is locked.
    ///
    /// Check the cell's [`declared`](crate::flow::variable::VariableGuard::declared) type
    /// before writing: a cell no run declared falls back.
    pub fn variable(&self, bound: Option<&InlineVariable>, id: &str) -> Option<Arc<VariableCell>> {
        if let Some(bound) = bound
            && bound.id.as_ref() == id
            && let Some(cell) = self.variables.frame.get(bound.slot as usize)
        {
            return Some(cell.clone());
        }
        if let Some(local) = self.variables.local
            && let Some(variable) = local.try_lock().ok()?.get(id)
        {
            return Some(variable.value.clone());
        }
        self.variables
            .global
            .try_lock()
            .ok()?
            .get(id)
            .map(|variable| variable.value.clone())
    }
}
