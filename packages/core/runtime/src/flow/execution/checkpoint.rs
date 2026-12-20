//! Checkpoints: a run's state between two top-level steps, as plain data.
//!
//! The run's frame is its state: the strands waiting on the run stack, the variables, every
//! pin that holds a value, and the bookkeeping later steps read (execution counts, visits,
//! the error flag). A checkpoint holds them by template index, so it resumes into a fresh run
//! of the same template, which its fingerprint names. [`RunCheckpoint::encode`] writes the
//! canonical form: equal states give equal bytes. Tables travel as their JSON view.
//!
//! A strand whose node drives its chains on the run's steps (see [`drive`](super::drive)) carries
//! its frames: the node's drive state, where its chain is, and the contexts the chain runs in,
//! with the traces they gathered. A checkpoint then lands inside a loop. Function calls and
//! nodes that drive chains inside their own `run` finish within a step, so a checkpoint lands
//! between their steps. The run's images travel by id, as their raw pixels (see
//! [`images`](super::images)). A run holding other state that only this process can keep
//! (execution cache entries, run resources or completion callbacks that nodes added, variables
//! declared during the run) refuses one.

use super::drive::{Parked, SavedFrames};
use super::function_lookup::FUNCTION_LOOKUP_RESOURCE;
use super::images;
use super::internal_node::{ExecutionTarget, InternalNode, InternalNodeError, ParkedFrames};
use super::internal_pin::InternalPin;
use super::{InternalRun, LogLevel, RunStack};
use crate::flow::cell::{Cell, CellMap};
use crate::flow::compiled::codes::{log_level_code, log_level_from};
use crate::flow::node::NodeState;
use ahash::AHashMap;
use flow_like_types::dispatch::REQUEST_FILES_STORE_REF;
use flow_like_types::image::DynamicImage;
use flow_like_types::json::{Map, Number};
use flow_like_types::{Bytes, Result, Value, anyhow, bail};
use std::sync::Arc;
use std::sync::atomic::Ordering;

const MAGIC: &[u8; 4] = b"FLCK";
const FORMAT: u8 = 3;

/// A run's state between two top-level steps. See the [module](self) for what it holds.
#[derive(Debug, Clone, PartialEq)]
pub struct RunCheckpoint {
    /// The template the run belongs to: [`CompiledRunTemplate::fingerprint`](crate::flow::compiled::CompiledRunTemplate::fingerprint).
    pub fingerprint: [u8; 32],
    /// The run stack, in order.
    pub strands: Vec<Strand>,
    /// Board variables by template index.
    pub variables: Vec<(u32, Cell)>,
    /// The entry function's local variables by id, when the run entered a function layer.
    pub entry_variables: Vec<(String, Cell)>,
    /// Every pin holding a value, by template index.
    pub pins: Vec<(u32, Cell)>,
    /// The run's images by id, in id order.
    pub images: Vec<(String, Arc<DynamicImage>)>,
    /// How often each node that ran was executed, by template index.
    pub exec_calls: Vec<(u32, u64)>,
    /// The nodes the run recorded a visit for, by id, with the highest level they logged.
    pub visited: Vec<(String, LogLevel)>,
    /// A first visit newer than the run's last kept trace.
    pub last_visit: Option<String>,
    pub nodes_executed: u64,
    pub node_errors: bool,
}

/// A target on the run stack: the node, the input pins its activation entered through, and
/// the node's frames while it drives its chains on the run's steps.
#[derive(Debug, Clone, PartialEq)]
pub struct Strand {
    pub node: u32,
    pub through_pins: Vec<u32>,
    pub frames: Option<StrandFrames>,
}

/// A target of a walk: the node, and the input pins its activation enters through.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub node: u32,
    pub through_pins: Vec<u32>,
}

/// A strand's driving node and the driving nodes inside its chains, outermost first.
#[derive(Debug, Clone, PartialEq)]
pub struct StrandFrames {
    /// How many units the frames have run.
    pub units: u64,
    pub frames: Vec<FrameCheckpoint>,
}

/// A driving node between two units of its frames.
#[derive(Debug, Clone, PartialEq)]
pub struct FrameCheckpoint {
    pub node: u32,
    pub entry: FrameEntry,
    pub context: ContextCheckpoint,
    /// The recursion guard of the node's run, sorted.
    pub guard: Option<Vec<String>>,
    /// The debug line the node's run opened, in debug runs.
    pub debug_log: Option<Value>,
    /// The node's [`DriveState`](super::drive::DriveState), its items as JSON.
    pub step: u64,
    pub limit: u64,
    pub items: Option<Value>,
    /// The roots of the node's current chains and the root the next chain starts at.
    pub roots: Vec<u32>,
    pub next_root: u64,
    pub guarded: bool,
    /// Whether the node hears chains that ended well.
    pub ok_ends: bool,
    pub at: FrameAt,
}

/// Where a frame's node ran from.
#[derive(Debug, Clone, PartialEq)]
pub enum FrameEntry {
    /// It is the strand's node.
    Strand,
    /// It is the root of the current chain of the frame below.
    Root,
    /// It is a node of the current walk of the frame below, entered through these pins.
    Walked { through_pins: Vec<u32> },
}

/// What a frame's node does next.
#[derive(Debug, Clone, PartialEq)]
pub enum FrameAt {
    /// It hears that its chains ended.
    ChainsDone,
    /// It hears how the last chain ended.
    ChainEnded(std::result::Result<(), InternalNodeError>),
    /// The chain this root starts runs.
    Root(u32),
    /// The walk after the current chain's root: the root and its context when the root ran
    /// in one of its own, the targets left, and the nodes the walk ran, sorted.
    Walk {
        root: Option<Box<(u32, ContextCheckpoint)>>,
        stack: Vec<Target>,
        seen: Vec<u32>,
    },
    /// The current chain's root drives: its frame is the next one.
    RootDriving,
}

/// What a frame's context holds that a fresh context for its node lacks.
#[derive(Debug, Clone, PartialEq)]
pub struct ContextCheckpoint {
    /// The context's own trace and the traces merged into it, as JSON.
    pub trace: Value,
    pub sub_traces: Vec<Value>,
    /// The nodes the context holds a trace for, sorted.
    pub traced: Vec<String>,
    pub trace_taken: bool,
    pub state: NodeState,
    pub context_state: Vec<(String, Value)>,
    pub result: Option<Value>,
    pub pin_overrides: Option<Vec<(String, Value)>>,
}

/// Template indices of the run's nodes and pins, by address.
pub(crate) struct Indices {
    nodes: AHashMap<usize, u32>,
    pins: AHashMap<usize, u32>,
}

impl Indices {
    fn new(run: &InternalRun) -> Self {
        Self {
            nodes: run
                .plan_nodes
                .iter()
                .enumerate()
                .map(|(index, node)| (Arc::as_ptr(node) as usize, index as u32))
                .collect(),
            pins: run
                .pins
                .iter()
                .enumerate()
                .map(|(index, pin)| (Arc::as_ptr(pin) as usize, index as u32))
                .collect(),
        }
    }

    pub(crate) fn node(&self, node: &Arc<InternalNode>) -> Result<u32> {
        self.node_key(Arc::as_ptr(node) as usize).map_err(|_| {
            anyhow!(
                "Checkpoint refused: node {} is not in the run's template",
                node.meta.id
            )
        })
    }

    /// The index of the node at address `key`, as a walk's `seen` set holds it.
    pub(crate) fn node_key(&self, key: usize) -> Result<u32> {
        self.nodes
            .get(&key)
            .copied()
            .ok_or_else(|| anyhow!("Checkpoint refused: a walk ran a node outside the template"))
    }

    pub(crate) fn pins(&self, pins: &[Arc<InternalPin>]) -> Result<Vec<u32>> {
        pins.iter()
            .map(|pin| {
                self.pins
                    .get(&(Arc::as_ptr(pin) as usize))
                    .copied()
                    .ok_or_else(|| {
                        anyhow!(
                            "Checkpoint refused: pin {} is not in the run's template",
                            pin.id()
                        )
                    })
            })
            .collect()
    }

    pub(crate) fn target(&self, target: &ExecutionTarget) -> Result<Target> {
        Ok(Target {
            node: self.node(&target.node)?,
            through_pins: self.pins(&target.through_pins)?,
        })
    }
}

/// The run's nodes and pins by template index, as a resumed run finds what a checkpoint names.
pub(crate) struct Lookup {
    nodes: Arc<[Arc<InternalNode>]>,
    pins: Arc<[Arc<InternalPin>]>,
}

impl Lookup {
    pub(crate) fn node(&self, index: u32) -> Result<&Arc<InternalNode>> {
        self.nodes
            .get(index as usize)
            .ok_or_else(|| anyhow!("The checkpoint names node {index}, which the template lacks"))
    }

    pub(crate) fn pins(&self, indices: &[u32]) -> Result<Vec<Arc<InternalPin>>> {
        indices
            .iter()
            .map(|&index| {
                self.pins.get(index as usize).cloned().ok_or_else(|| {
                    anyhow!("The checkpoint names pin {index}, which the template lacks")
                })
            })
            .collect()
    }

    pub(crate) fn target(&self, target: &Target) -> Result<ExecutionTarget> {
        Ok(ExecutionTarget {
            node: self.node(target.node)?.clone(),
            through_pins: self.pins(&target.through_pins)?,
            parked: None,
        })
    }

    /// Fails on the first index in `frames` the template lacks.
    fn check(&self, frames: &StrandFrames) -> Result<()> {
        for frame in &frames.frames {
            self.node(frame.node)?;
            if let FrameEntry::Walked { through_pins } = &frame.entry {
                self.pins(through_pins)?;
            }
            for &root in &frame.roots {
                self.node(root)?;
            }
            match &frame.at {
                FrameAt::Root(root) => {
                    self.node(*root)?;
                }
                FrameAt::Walk { root, stack, seen } => {
                    if let Some(root) = root {
                        self.node(root.0)?;
                    }
                    for target in stack {
                        self.target(target)?;
                    }
                    for &node in seen {
                        self.node(node)?;
                    }
                }
                FrameAt::ChainsDone | FrameAt::ChainEnded(_) | FrameAt::RootDriving => {}
            }
        }
        Ok(())
    }
}

impl InternalRun {
    /// The run's state between two top-level steps.
    pub async fn checkpoint(&self) -> Result<RunCheckpoint> {
        self.ensure_checkpointable().await?;
        let indices = Indices::new(self);
        let strands = self
            .stack
            .stack
            .iter()
            .map(|target| {
                let Target { node, through_pins } = indices.target(target)?;
                let frames = match &target.parked {
                    Some(parked) => Some(strand_frames(parked, &indices, &target.node)?),
                    None => None,
                };
                Ok(Strand {
                    node,
                    through_pins,
                    frames,
                })
            })
            .collect::<Result<_>>()?;

        let mut variables = Vec::with_capacity(self.template.variables.len());
        {
            let scope = self.variables.lock().await;
            for (slot, declared) in self.template.variables.iter().enumerate() {
                let variable = scope.get(&declared.variable.id).ok_or_else(|| {
                    anyhow!(
                        "Checkpoint refused: variable {} left the run's scope",
                        declared.variable.name
                    )
                })?;
                variables.push((slot as u32, variable.value.lock().await.cell()));
            }
        }
        let mut entry_variables = Vec::new();
        if let Some(scope) = &self.entry_scope {
            for (id, variable) in scope.local_variables.lock().await.iter() {
                entry_variables.push((id.clone(), variable.value.lock().await.cell()));
            }
            entry_variables.sort_by(|(left, _), (right, _)| left.cmp(right));
        }

        let pins = self
            .pins
            .iter()
            .enumerate()
            .filter_map(|(index, pin)| Some((index as u32, pin.get_cell()?)))
            .collect();
        let images = images::capture(&self.cache).await?;
        let exec_calls = self
            .plan_nodes
            .iter()
            .enumerate()
            .filter_map(|(index, node)| {
                let calls = node.exec_calls.load(Ordering::Relaxed);
                (calls > 0).then_some((index as u32, calls))
            })
            .collect();
        let (mut visited, last_visit) = {
            let run = self.run.lock().await;
            let visited: Vec<(String, LogLevel)> = run
                .visited_nodes
                .iter()
                .map(|(id, level)| (id.to_string(), *level))
                .collect();
            (visited, run.last_visit.as_deref().map(str::to_string))
        };
        visited.sort_by(|(left, _), (right, _)| left.cmp(right));

        Ok(RunCheckpoint {
            fingerprint: self.template.fingerprint(),
            strands,
            variables,
            entry_variables,
            pins,
            images,
            exec_calls,
            visited,
            last_visit,
            nodes_executed: self.meta.nodes_executed.load(Ordering::Relaxed),
            node_errors: self.has_node_errors.load(Ordering::Relaxed),
        })
    }

    /// Puts `checkpoint` into this run, a fresh run of the template the checkpoint was taken
    /// from, built with the same payload. `execute` then continues where the checkpointed run
    /// stopped.
    pub async fn resume_from(&mut self, checkpoint: &RunCheckpoint) -> Result<()> {
        if checkpoint.fingerprint != self.template.fingerprint() {
            bail!("The checkpoint belongs to another template than this run's");
        }
        let node = |index: u32| {
            self.plan_nodes.get(index as usize).ok_or_else(|| {
                anyhow!("The checkpoint names node {index}, which the template lacks")
            })
        };
        let pin = |index: u32| {
            self.pins.get(index as usize).ok_or_else(|| {
                anyhow!("The checkpoint names pin {index}, which the template lacks")
            })
        };

        let mut stack = RunStack::with_capacity(checkpoint.strands.len());
        for strand in &checkpoint.strands {
            let parked = match &strand.frames {
                Some(frames) => {
                    let lookup = Lookup {
                        nodes: self.plan_nodes.clone(),
                        pins: self.pins.clone(),
                    };
                    lookup.check(frames)?;
                    Some(Arc::new(ParkedFrames {
                        units: frames.units,
                        frames: std::sync::Mutex::new(Some(Parked::Saved(SavedFrames {
                            frames: frames.clone(),
                            lookup,
                        }))),
                    }))
                }
                None => None,
            };
            stack.push(ExecutionTarget {
                node: node(strand.node)?.clone(),
                through_pins: strand
                    .through_pins
                    .iter()
                    .map(|&index| pin(index).cloned())
                    .collect::<Result<_>>()?,
                parked,
            });
        }
        let pins = checkpoint
            .pins
            .iter()
            .map(|(index, cell)| Ok((pin(*index)?, cell)))
            .collect::<Result<Vec<_>>>()?;
        let exec_calls = checkpoint
            .exec_calls
            .iter()
            .map(|(index, calls)| Ok((node(*index)?, *calls)))
            .collect::<Result<Vec<_>>>()?;
        let mut variables = Vec::with_capacity(checkpoint.variables.len());
        {
            let scope = self.variables.lock().await;
            for (slot, cell) in &checkpoint.variables {
                let declared = self.template.variables.get(*slot as usize).ok_or_else(|| {
                    anyhow!("The checkpoint names variable {slot}, which the template lacks")
                })?;
                let variable = scope.get(&declared.variable.id).ok_or_else(|| {
                    anyhow!(
                        "Variable {} is missing from the run's scope",
                        declared.variable.name
                    )
                })?;
                variables.push((variable.value.clone(), cell));
            }
        }
        if !checkpoint.entry_variables.is_empty() {
            let scope = self.entry_scope.as_ref().ok_or_else(|| {
                anyhow!("The checkpoint holds function-local variables, but this run did not enter a function")
            })?;
            let locals = scope.local_variables.lock().await;
            for (id, cell) in &checkpoint.entry_variables {
                let variable = locals.get(id).ok_or_else(|| {
                    anyhow!("Local variable {id} is missing from the run's entry scope")
                })?;
                variables.push((variable.value.clone(), cell));
            }
        }

        for (variable, cell) in variables {
            variable.lock().await.set_cell(cell.clone());
        }
        for pin in self.pins.iter() {
            pin.reset().await;
        }
        for (pin, cell) in pins {
            pin.set_cell(cell.clone());
        }
        images::restore(&self.cache, &checkpoint.images).await;
        for node in self.plan_nodes.iter() {
            node.exec_calls.store(0, Ordering::Relaxed);
        }
        for (node, calls) in exec_calls {
            node.exec_calls.store(calls, Ordering::Relaxed);
        }
        {
            let mut run = self.run.lock().await;
            run.visited_nodes = checkpoint
                .visited
                .iter()
                .map(|(id, level)| (Arc::from(id.as_str()), *level))
                .collect();
            run.last_visit = checkpoint.last_visit.as_deref().map(Arc::from);
        }
        if let Some(plan) = &self.plan {
            let traced: Vec<u32> = checkpoint
                .visited
                .iter()
                .filter_map(|(id, _)| self.template.node_idx_by_id.get(id.as_str()).copied())
                .collect();
            plan.restore_traced(&traced);
        }
        self.meta
            .nodes_executed
            .store(checkpoint.nodes_executed, Ordering::Relaxed);
        self.has_node_errors
            .store(checkpoint.node_errors, Ordering::Relaxed);
        self.stack = Arc::new(stack);
        Ok(())
    }

    async fn ensure_checkpointable(&self) -> Result<()> {
        if let Some(key) = self
            .cache
            .read()
            .await
            .iter()
            .find(|(key, entry)| {
                key.as_str() != REQUEST_FILES_STORE_REF
                    && !images::is_image_bookkeeping(key, entry.as_ref())
            })
            .map(|(key, _)| key.clone())
        {
            bail!(
                "Checkpoint refused: the execution cache holds {key}, which lives only in this process"
            );
        }
        if let Some(key) = self
            .meta
            .resources
            .keys()
            .into_iter()
            .find(|key| key != FUNCTION_LOOKUP_RESOURCE)
        {
            bail!(
                "Checkpoint refused: the run holds the resource {key}, which lives only in this process"
            );
        }
        if !self.completion_callbacks.read().await.is_empty() {
            bail!(
                "Checkpoint refused: a node registered a completion callback, which lives only in this process"
            );
        }
        let declared = self.variables.lock().await.len();
        if declared != self.template.variables.len() {
            bail!("Checkpoint refused: the run declared variables its template does not");
        }
        Ok(())
    }
}

/// The frames a parked strand's node holds, as a checkpoint keeps them.
fn strand_frames(
    parked: &ParkedFrames,
    indices: &Indices,
    node: &InternalNode,
) -> Result<StrandFrames> {
    let mut frames = parked
        .frames
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    match frames.as_mut() {
        Some(Parked::Live(frames)) => frames.checkpoint(indices),
        Some(Parked::Saved(saved)) => Ok(saved.frames.clone()),
        None => bail!(
            "Checkpoint refused: node {} is parked, but a step holds its frames",
            node.meta.id
        ),
    }
}

impl RunCheckpoint {
    /// The canonical binary form: varints, little-endian numbers, UTF-8 text, entries in the
    /// order the checkpoint holds them.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Writer(Vec::new());
        out.0.extend_from_slice(MAGIC);
        out.u8(FORMAT);
        out.0.extend_from_slice(&self.fingerprint);
        out.len(self.strands.len());
        for strand in &self.strands {
            out.varint(strand.node as u64);
            out.indices(&strand.through_pins);
            match &strand.frames {
                Some(frames) => {
                    out.u8(1);
                    out.strand_frames(frames);
                }
                None => out.u8(0),
            }
        }
        out.len(self.variables.len());
        for (slot, cell) in &self.variables {
            out.varint(*slot as u64);
            out.cell(cell);
        }
        out.len(self.entry_variables.len());
        for (id, cell) in &self.entry_variables {
            out.str(id);
            out.cell(cell);
        }
        out.len(self.pins.len());
        for (index, cell) in &self.pins {
            out.varint(*index as u64);
            out.cell(cell);
        }
        out.len(self.images.len());
        let mut raw = Vec::new();
        for (id, image) in &self.images {
            out.str(id);
            raw.clear();
            images::encode_raw(image, &mut raw);
            out.len(raw.len());
            out.0.extend_from_slice(&raw);
        }
        out.len(self.exec_calls.len());
        for (index, calls) in &self.exec_calls {
            out.varint(*index as u64);
            out.varint(*calls);
        }
        out.len(self.visited.len());
        for (id, level) in &self.visited {
            out.str(id);
            out.u8(log_level_code(level));
        }
        match &self.last_visit {
            Some(id) => {
                out.u8(1);
                out.str(id);
            }
            None => out.u8(0),
        }
        out.varint(self.nodes_executed);
        out.u8(self.node_errors as u8);
        out.0
    }

    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let mut input = Reader { bytes, at: 0 };
        if input.take(MAGIC.len())? != MAGIC {
            bail!("Not a run checkpoint: the leading bytes are not {MAGIC:?}");
        }
        let format = input.u8()?;
        if format != FORMAT {
            bail!(
                "Run checkpoint format {format} is not supported; this runtime reads format {FORMAT}"
            );
        }
        let mut fingerprint = [0; 32];
        fingerprint.copy_from_slice(input.take(32)?);
        let strands = input.list(|input| {
            Ok(Strand {
                node: input.index()?,
                through_pins: input.list(Reader::index)?,
                frames: input.option(Reader::strand_frames)?,
            })
        })?;
        let variables = input.list(|input| Ok((input.index()?, input.cell()?)))?;
        let entry_variables = input.list(|input| Ok((input.str()?, input.cell()?)))?;
        let pins = input.list(|input| Ok((input.index()?, input.cell()?)))?;
        let images = input.list(|input| Ok((input.str()?, Arc::new(input.image()?))))?;
        let exec_calls = input.list(|input| Ok((input.index()?, input.varint()?)))?;
        let visited = input.list(|input| Ok((input.str()?, input.level()?)))?;
        let last_visit = match input.u8()? {
            0 => None,
            1 => Some(input.str()?),
            flag => bail!(
                "Run checkpoint: invalid last-visit flag {flag} at byte {}",
                input.at - 1
            ),
        };
        let nodes_executed = input.varint()?;
        let node_errors = match input.u8()? {
            0 => false,
            1 => true,
            flag => bail!(
                "Run checkpoint: invalid error flag {flag} at byte {}",
                input.at - 1
            ),
        };
        if input.at != bytes.len() {
            bail!(
                "Run checkpoint: {} bytes follow the end at byte {}",
                bytes.len() - input.at,
                input.at
            );
        }
        Ok(Self {
            fingerprint,
            strands,
            variables,
            entry_variables,
            pins,
            images,
            exec_calls,
            visited,
            last_visit,
            nodes_executed,
            node_errors,
        })
    }
}

mod tag {
    pub const NULL: u8 = 0;
    pub const BOOL: u8 = 1;
    pub const I64: u8 = 2;
    pub const U64: u8 = 3;
    pub const F64: u8 = 4;
    pub const STR: u8 = 5;
    pub const F32S: u8 = 6;
    pub const F64S: u8 = 7;
    pub const I64S: u8 = 8;
    pub const LIST: u8 = 9;
    pub const MAP: u8 = 10;
    pub const JSON: u8 = 11;
    pub const BYTES: u8 = 12;
}

mod json_tag {
    pub const NULL: u8 = 0;
    pub const FALSE: u8 = 1;
    pub const TRUE: u8 = 2;
    pub const INT: u8 = 3;
    pub const UINT: u8 = 4;
    pub const FLOAT: u8 = 5;
    pub const STRING: u8 = 6;
    pub const ARRAY: u8 = 7;
    pub const OBJECT: u8 = 8;
}

struct Writer(Vec<u8>);

impl Writer {
    fn u8(&mut self, value: u8) {
        self.0.push(value);
    }

    fn varint(&mut self, mut value: u64) {
        while value >= 0x80 {
            self.0.push(value as u8 | 0x80);
            value >>= 7;
        }
        self.0.push(value as u8);
    }

    fn zigzag(&mut self, value: i64) {
        self.varint(((value << 1) ^ (value >> 63)) as u64);
    }

    fn len(&mut self, len: usize) {
        self.varint(len as u64);
    }

    fn str(&mut self, text: &str) {
        self.len(text.len());
        self.0.extend_from_slice(text.as_bytes());
    }

    fn indices(&mut self, indices: &[u32]) {
        self.len(indices.len());
        for &index in indices {
            self.varint(index as u64);
        }
    }

    fn option<T>(&mut self, value: Option<&T>, write: impl FnOnce(&mut Self, &T)) {
        match value {
            Some(value) => {
                self.u8(1);
                write(self, value);
            }
            None => self.u8(0),
        }
    }

    fn strand_frames(&mut self, frames: &StrandFrames) {
        self.varint(frames.units);
        self.len(frames.frames.len());
        for frame in &frames.frames {
            self.frame(frame);
        }
    }

    fn frame(&mut self, frame: &FrameCheckpoint) {
        self.varint(frame.node as u64);
        match &frame.entry {
            FrameEntry::Strand => self.u8(0),
            FrameEntry::Root => self.u8(1),
            FrameEntry::Walked { through_pins } => {
                self.u8(2);
                self.indices(through_pins);
            }
        }
        self.context(&frame.context);
        self.option(frame.guard.as_ref(), |out, guard| {
            out.len(guard.len());
            for id in guard {
                out.str(id);
            }
        });
        self.option(frame.debug_log.as_ref(), Self::json);
        self.varint(frame.step);
        self.varint(frame.limit);
        self.option(frame.items.as_ref(), Self::json);
        self.indices(&frame.roots);
        self.varint(frame.next_root);
        self.u8(frame.guarded as u8);
        self.u8(frame.ok_ends as u8);
        match &frame.at {
            FrameAt::ChainsDone => self.u8(0),
            FrameAt::ChainEnded(Ok(())) => self.u8(1),
            FrameAt::ChainEnded(Err(error)) => {
                self.u8(2);
                self.node_error(error);
            }
            FrameAt::Root(root) => {
                self.u8(3);
                self.varint(*root as u64);
            }
            FrameAt::Walk { root, stack, seen } => {
                self.u8(4);
                self.option(root.as_deref(), |out, (node, context)| {
                    out.varint(*node as u64);
                    out.context(context);
                });
                self.len(stack.len());
                for target in stack {
                    self.varint(target.node as u64);
                    self.indices(&target.through_pins);
                }
                self.indices(seen);
            }
            FrameAt::RootDriving => self.u8(5),
        }
    }

    fn node_error(&mut self, error: &InternalNodeError) {
        let (kind, message) = match error {
            InternalNodeError::DependencyFailed(message) => (0, message),
            InternalNodeError::ExecutionFailed(message) => (1, message),
            InternalNodeError::PinNotReady(message) => (2, message),
        };
        self.u8(kind);
        self.str(message);
    }

    fn context(&mut self, context: &ContextCheckpoint) {
        self.json(&context.trace);
        self.len(context.sub_traces.len());
        for trace in &context.sub_traces {
            self.json(trace);
        }
        self.len(context.traced.len());
        for id in &context.traced {
            self.str(id);
        }
        self.u8(context.trace_taken as u8);
        self.u8(match context.state {
            NodeState::Idle => 0,
            NodeState::Running => 1,
            NodeState::Success => 2,
            NodeState::Error => 3,
        });
        self.len(context.context_state.len());
        for (key, value) in &context.context_state {
            self.str(key);
            self.json(value);
        }
        self.option(context.result.as_ref(), Self::json);
        self.option(context.pin_overrides.as_ref(), |out, overrides| {
            out.len(overrides.len());
            for (pin, value) in overrides {
                out.str(pin);
                out.json(value);
            }
        });
    }

    fn cell(&mut self, cell: &Cell) {
        match cell {
            Cell::Null => self.u8(tag::NULL),
            Cell::Bool(value) => {
                self.u8(tag::BOOL);
                self.u8(*value as u8);
            }
            Cell::I64(value) => {
                self.u8(tag::I64);
                self.zigzag(*value);
            }
            Cell::U64(value) => {
                self.u8(tag::U64);
                self.varint(*value);
            }
            Cell::F64(value) => {
                self.u8(tag::F64);
                self.0.extend_from_slice(&value.to_bits().to_le_bytes());
            }
            Cell::Str(text) => {
                self.u8(tag::STR);
                self.str(text);
            }
            Cell::F32s(values) => {
                self.u8(tag::F32S);
                self.len(values.len());
                for value in values.iter() {
                    self.0.extend_from_slice(&value.to_bits().to_le_bytes());
                }
            }
            Cell::F64s(values) => {
                self.u8(tag::F64S);
                self.len(values.len());
                for value in values.iter() {
                    self.0.extend_from_slice(&value.to_bits().to_le_bytes());
                }
            }
            Cell::I64s(values) => {
                self.u8(tag::I64S);
                self.len(values.len());
                for value in values.iter() {
                    self.0.extend_from_slice(&value.to_le_bytes());
                }
            }
            Cell::Bytes(bytes) => {
                self.u8(tag::BYTES);
                self.len(bytes.len());
                self.0.extend_from_slice(bytes);
            }
            Cell::List(items) => {
                self.u8(tag::LIST);
                self.len(items.len());
                for item in items.iter() {
                    self.cell(item);
                }
            }
            Cell::Map(fields) => {
                self.u8(tag::MAP);
                self.len(fields.len());
                for (key, value) in fields.iter() {
                    self.str(key);
                    self.cell(value);
                }
            }
            Cell::Table(table) => {
                self.u8(tag::JSON);
                self.json(&table.to_json());
            }
            Cell::Json(value) => {
                self.u8(tag::JSON);
                self.json(value);
            }
        }
    }

    fn json(&mut self, value: &Value) {
        match value {
            Value::Null => self.u8(json_tag::NULL),
            Value::Bool(false) => self.u8(json_tag::FALSE),
            Value::Bool(true) => self.u8(json_tag::TRUE),
            Value::Number(number) => {
                if let Some(value) = number.as_i64() {
                    self.u8(json_tag::INT);
                    self.zigzag(value);
                } else if let Some(value) = number.as_u64() {
                    self.u8(json_tag::UINT);
                    self.varint(value);
                } else {
                    self.u8(json_tag::FLOAT);
                    let value = number.as_f64().unwrap_or(f64::NAN);
                    self.0.extend_from_slice(&value.to_bits().to_le_bytes());
                }
            }
            Value::String(text) => {
                self.u8(json_tag::STRING);
                self.str(text);
            }
            Value::Array(items) => {
                self.u8(json_tag::ARRAY);
                self.len(items.len());
                for item in items {
                    self.json(item);
                }
            }
            Value::Object(fields) => {
                self.u8(json_tag::OBJECT);
                self.len(fields.len());
                for (key, value) in fields {
                    self.str(key);
                    self.json(value);
                }
            }
        }
    }
}

struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, len: usize) -> Result<&'a [u8]> {
        let end = self
            .at
            .checked_add(len)
            .filter(|&end| end <= self.bytes.len())
            .ok_or_else(|| {
                anyhow!(
                    "Run checkpoint is truncated: {len} bytes wanted at byte {}, {} left",
                    self.at,
                    self.bytes.len() - self.at
                )
            })?;
        let taken = &self.bytes[self.at..end];
        self.at = end;
        Ok(taken)
    }

    fn u8(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }

    fn varint(&mut self) -> Result<u64> {
        let start = self.at;
        let mut value = 0u64;
        for shift in (0..64).step_by(7) {
            let byte = self.u8()?;
            value |= u64::from(byte & 0x7f) << shift;
            if byte & 0x80 == 0 {
                return Ok(value);
            }
        }
        bail!("Run checkpoint: varint at byte {start} is longer than 10 bytes")
    }

    fn zigzag(&mut self) -> Result<i64> {
        let value = self.varint()?;
        Ok((value >> 1) as i64 ^ -((value & 1) as i64))
    }

    fn index(&mut self) -> Result<u32> {
        let start = self.at;
        u32::try_from(self.varint()?)
            .map_err(|_| anyhow!("Run checkpoint: index at byte {start} exceeds u32"))
    }

    /// A length of items that take at least one byte each, so a corrupt length fails
    /// instead of reserving memory for it.
    fn len(&mut self) -> Result<usize> {
        let start = self.at;
        let len = self.varint()?;
        let left = (self.bytes.len() - self.at) as u64;
        if len > left {
            bail!("Run checkpoint: length {len} at byte {start} exceeds the {left} bytes left");
        }
        Ok(len as usize)
    }

    fn list<T>(&mut self, mut item: impl FnMut(&mut Self) -> Result<T>) -> Result<Vec<T>> {
        let len = self.len()?;
        let mut items = Vec::with_capacity(len);
        for _ in 0..len {
            items.push(item(self)?);
        }
        Ok(items)
    }

    fn str(&mut self) -> Result<String> {
        let len = self.len()?;
        let start = self.at;
        let bytes = self.take(len)?;
        String::from_utf8(bytes.to_vec())
            .map_err(|_| anyhow!("Run checkpoint: text at byte {start} is not UTF-8"))
    }

    fn image(&mut self) -> Result<DynamicImage> {
        let len = self.len()?;
        let start = self.at;
        images::decode_raw(self.take(len)?)
            .map_err(|error| anyhow!("Run checkpoint: image at byte {start}: {error}"))
    }

    fn level(&mut self) -> Result<LogLevel> {
        let code = self.u8()?;
        log_level_from(code).map_err(|_| {
            anyhow!(
                "Run checkpoint: unknown log level {code} at byte {}",
                self.at - 1
            )
        })
    }

    fn le<const N: usize>(&mut self) -> Result<[u8; N]> {
        let mut bytes = [0; N];
        bytes.copy_from_slice(self.take(N)?);
        Ok(bytes)
    }

    /// `count` elements of `N` bytes each.
    fn numbers<const N: usize, T>(&mut self, read: fn([u8; N]) -> T) -> Result<Vec<T>> {
        let start = self.at;
        let count = self.varint()?;
        let left = (self.bytes.len() - self.at) as u64;
        if count.checked_mul(N as u64).is_none_or(|bytes| bytes > left) {
            bail!("Run checkpoint: {count} numbers at byte {start} exceed the {left} bytes left");
        }
        (0..count).map(|_| self.le::<N>().map(read)).collect()
    }

    fn cell(&mut self) -> Result<Cell> {
        let at = self.at;
        Ok(match self.u8()? {
            tag::NULL => Cell::Null,
            tag::BOOL => Cell::Bool(self.flag()?),
            tag::I64 => Cell::I64(self.zigzag()?),
            tag::U64 => Cell::U64(self.varint()?),
            tag::F64 => Cell::F64(f64::from_bits(u64::from_le_bytes(self.le()?))),
            tag::STR => Cell::Str(Arc::from(self.str()?)),
            tag::F32S => {
                Cell::F32s(Arc::new(self.numbers(|bytes: [u8; 4]| {
                    f32::from_bits(u32::from_le_bytes(bytes))
                })?))
            }
            tag::F64S => {
                Cell::F64s(Arc::new(self.numbers(|bytes: [u8; 8]| {
                    f64::from_bits(u64::from_le_bytes(bytes))
                })?))
            }
            tag::I64S => Cell::I64s(Arc::new(self.numbers(i64::from_le_bytes)?)),
            tag::BYTES => {
                let len = self.len()?;
                Cell::from(Bytes::copy_from_slice(self.take(len)?))
            }
            tag::LIST => Cell::List(Arc::new(self.list(Self::cell)?)),
            tag::MAP => {
                let fields: CellMap = self
                    .list(|input| Ok((Arc::from(input.str()?), input.cell()?)))?
                    .into_iter()
                    .collect();
                Cell::Map(Arc::new(fields))
            }
            tag::JSON => Cell::Json(Arc::new(self.json()?)),
            tag => bail!("Run checkpoint: unknown cell tag {tag} at byte {at}"),
        })
    }

    fn flag(&mut self) -> Result<bool> {
        match self.u8()? {
            0 => Ok(false),
            1 => Ok(true),
            flag => bail!(
                "Run checkpoint: invalid boolean {flag} at byte {}",
                self.at - 1
            ),
        }
    }

    fn option<T>(&mut self, item: impl FnOnce(&mut Self) -> Result<T>) -> Result<Option<T>> {
        Ok(if self.flag()? {
            Some(item(self)?)
        } else {
            None
        })
    }

    fn strand_frames(&mut self) -> Result<StrandFrames> {
        Ok(StrandFrames {
            units: self.varint()?,
            frames: self.list(Self::frame)?,
        })
    }

    fn frame(&mut self) -> Result<FrameCheckpoint> {
        let node = self.index()?;
        let entry_at = self.at;
        let entry = match self.u8()? {
            0 => FrameEntry::Strand,
            1 => FrameEntry::Root,
            2 => FrameEntry::Walked {
                through_pins: self.list(Self::index)?,
            },
            tag => bail!("Run checkpoint: unknown frame entry {tag} at byte {entry_at}"),
        };
        let context = self.context()?;
        let guard = self.option(|input| input.list(Self::str))?;
        let debug_log = self.option(Self::json)?;
        let step = self.varint()?;
        let limit = self.varint()?;
        let items = self.option(Self::json)?;
        let roots = self.list(Self::index)?;
        let next_root = self.varint()?;
        let guarded = self.flag()?;
        let ok_ends = self.flag()?;
        let at_byte = self.at;
        let at = match self.u8()? {
            0 => FrameAt::ChainsDone,
            1 => FrameAt::ChainEnded(Ok(())),
            2 => FrameAt::ChainEnded(Err(self.node_error()?)),
            3 => FrameAt::Root(self.index()?),
            4 => FrameAt::Walk {
                root: self.option(|input| Ok(Box::new((input.index()?, input.context()?))))?,
                stack: self.list(|input| {
                    Ok(Target {
                        node: input.index()?,
                        through_pins: input.list(Self::index)?,
                    })
                })?,
                seen: self.list(Self::index)?,
            },
            5 => FrameAt::RootDriving,
            tag => bail!("Run checkpoint: unknown frame position {tag} at byte {at_byte}"),
        };
        Ok(FrameCheckpoint {
            node,
            entry,
            context,
            guard,
            debug_log,
            step,
            limit,
            items,
            roots,
            next_root,
            guarded,
            ok_ends,
            at,
        })
    }

    fn node_error(&mut self) -> Result<InternalNodeError> {
        let at = self.at;
        let kind = self.u8()?;
        let message = self.str()?;
        Ok(match kind {
            0 => InternalNodeError::DependencyFailed(message),
            1 => InternalNodeError::ExecutionFailed(message),
            2 => InternalNodeError::PinNotReady(message),
            kind => bail!("Run checkpoint: unknown node error kind {kind} at byte {at}"),
        })
    }

    fn context(&mut self) -> Result<ContextCheckpoint> {
        let trace = self.json()?;
        let sub_traces = self.list(Self::json)?;
        let traced = self.list(Self::str)?;
        let trace_taken = self.flag()?;
        let at = self.at;
        let state = match self.u8()? {
            0 => NodeState::Idle,
            1 => NodeState::Running,
            2 => NodeState::Success,
            3 => NodeState::Error,
            code => bail!("Run checkpoint: unknown node state {code} at byte {at}"),
        };
        let context_state = self.list(|input| Ok((input.str()?, input.json()?)))?;
        let result = self.option(Self::json)?;
        let pin_overrides =
            self.option(|input| input.list(|input| Ok((input.str()?, input.json()?))))?;
        Ok(ContextCheckpoint {
            trace,
            sub_traces,
            traced,
            trace_taken,
            state,
            context_state,
            result,
            pin_overrides,
        })
    }

    fn json(&mut self) -> Result<Value> {
        let at = self.at;
        Ok(match self.u8()? {
            json_tag::NULL => Value::Null,
            json_tag::FALSE => Value::Bool(false),
            json_tag::TRUE => Value::Bool(true),
            json_tag::INT => Value::from(self.zigzag()?),
            json_tag::UINT => Value::from(self.varint()?),
            json_tag::FLOAT => {
                let value = f64::from_bits(u64::from_le_bytes(self.le()?));
                Value::Number(Number::from_f64(value).ok_or_else(|| {
                    anyhow!("Run checkpoint: non-finite JSON number at byte {at}")
                })?)
            }
            json_tag::STRING => Value::String(self.str()?),
            json_tag::ARRAY => Value::Array(self.list(Self::json)?),
            json_tag::OBJECT => {
                let mut fields = Map::new();
                for (key, value) in self.list(|input| Ok((input.str()?, input.json()?)))? {
                    fields.insert(key, value);
                }
                Value::Object(fields)
            }
            tag => bail!("Run checkpoint: unknown JSON tag {tag} at byte {at}"),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flow_like_types::json::json;

    fn context(node: &str) -> ContextCheckpoint {
        ContextCheckpoint {
            trace: json!({"id": "t1", "node_id": node, "logs": [], "start": {"secs_since_epoch": 1, "nanos_since_epoch": 2}}),
            sub_traces: vec![json!({"node_id": "b", "logs": [{"message": "é"}]})],
            traced: vec!["b".to_string(), node.to_string()],
            trace_taken: true,
            state: NodeState::Running,
            context_state: vec![("key".to_string(), json!([1, -2, 2.5]))],
            result: Some(json!({"done": true})),
            pin_overrides: Some(vec![("pin".to_string(), json!(null))]),
        }
    }

    /// Frames using every entry, position and optional field.
    fn frames() -> StrandFrames {
        let frame = |entry, at| FrameCheckpoint {
            node: 4,
            entry,
            context: context("loop"),
            guard: Some(vec!["loop".to_string()]),
            debug_log: Some(json!({"message": "Starting"})),
            step: 2,
            limit: u64::MAX,
            items: Some(json!([null, null, {"row": 3}])),
            roots: vec![5, 6],
            next_root: 1,
            guarded: true,
            ok_ends: true,
            at,
        };
        StrandFrames {
            units: 17,
            frames: vec![
                frame(
                    FrameEntry::Strand,
                    FrameAt::Walk {
                        root: Some(Box::new((5, context("root")))),
                        stack: vec![Target {
                            node: 7,
                            through_pins: vec![1, 2],
                        }],
                        seen: vec![7, 8],
                    },
                ),
                frame(
                    FrameEntry::Walked {
                        through_pins: vec![3],
                    },
                    FrameAt::RootDriving,
                ),
                frame(FrameEntry::Root, FrameAt::Root(6)),
                frame(FrameEntry::Root, FrameAt::ChainsDone),
                frame(FrameEntry::Root, FrameAt::ChainEnded(Ok(()))),
                frame(
                    FrameEntry::Root,
                    FrameAt::ChainEnded(Err(InternalNodeError::PinNotReady("pin".into()))),
                ),
                FrameCheckpoint {
                    guard: None,
                    debug_log: None,
                    items: None,
                    context: ContextCheckpoint {
                        result: None,
                        pin_overrides: None,
                        ..context("plain")
                    },
                    at: FrameAt::Walk {
                        root: None,
                        stack: Vec::new(),
                        seen: Vec::new(),
                    },
                    ..frame(FrameEntry::Strand, FrameAt::ChainsDone)
                },
            ],
        }
    }

    fn checkpoint_with(cells: Vec<Cell>) -> RunCheckpoint {
        RunCheckpoint {
            fingerprint: [7; 32],
            strands: vec![
                Strand {
                    node: 3,
                    through_pins: vec![9, 12],
                    frames: None,
                },
                Strand {
                    node: 300,
                    through_pins: vec![],
                    frames: Some(frames()),
                },
            ],
            variables: cells
                .iter()
                .cloned()
                .enumerate()
                .map(|(slot, cell)| (slot as u32, cell))
                .collect(),
            entry_variables: vec![("local".to_string(), Cell::I64(-1))],
            pins: cells
                .into_iter()
                .enumerate()
                .map(|(index, cell)| (index as u32 * 1000, cell))
                .collect(),
            images: test_images(),
            exec_calls: vec![(0, 1), (5, u64::MAX)],
            visited: vec![
                ("a".to_string(), LogLevel::Debug),
                ("é".to_string(), LogLevel::Fatal),
            ],
            last_visit: Some("a".to_string()),
            nodes_executed: 1 << 40,
            node_errors: true,
        }
    }

    fn test_images() -> Vec<(String, Arc<DynamicImage>)> {
        use flow_like_types::image::{ImageBuffer, Luma, Rgb, Rgba};
        vec![
            (
                "a".to_string(),
                Arc::new(DynamicImage::ImageRgb8(ImageBuffer::from_fn(
                    3,
                    2,
                    |x, y| Rgb([x as u8, y as u8, 255]),
                ))),
            ),
            (
                "b".to_string(),
                Arc::new(DynamicImage::ImageLuma16(ImageBuffer::from_fn(
                    1,
                    2,
                    |_, y| Luma([u16::MAX - y as u16]),
                ))),
            ),
            (
                "c".to_string(),
                Arc::new(DynamicImage::ImageRgba32F(ImageBuffer::from_fn(
                    2,
                    1,
                    |x, _| Rgba([-0.0, f32::MIN_POSITIVE, x as f32 + 0.5, 1.0]),
                ))),
            ),
            (
                "empty".to_string(),
                Arc::new(DynamicImage::ImageLumaA8(ImageBuffer::new(0, 0))),
            ),
        ]
    }

    fn cells() -> Vec<Cell> {
        let mut map = CellMap::default();
        map.insert(Arc::from("z"), Cell::I64(1));
        map.insert(
            Arc::from("a"),
            Cell::List(Arc::new(vec![Cell::Null, Cell::Bool(false)])),
        );
        vec![
            Cell::Null,
            Cell::Bool(true),
            Cell::I64(i64::MIN),
            Cell::I64(i64::MAX),
            Cell::I64(0),
            Cell::U64(u64::MAX),
            Cell::F64(-0.0),
            Cell::F64(f64::INFINITY),
            Cell::F64(1e-300),
            Cell::Str(Arc::from("tëxt")),
            Cell::F32s(Arc::new(vec![0.1, f32::MIN_POSITIVE, -2.5])),
            Cell::F64s(Arc::new(vec![0.1, -0.0])),
            Cell::I64s(Arc::new(vec![i64::MIN, 0, i64::MAX])),
            Cell::from(Bytes::new()),
            Cell::from(Bytes::from_static(&[0, 1, 127, 128, 255])),
            Cell::from(Bytes::from(vec![7u8; 20 * 1024])),
            Cell::Map(Arc::new(map)),
            Cell::Json(Arc::new(json!({
                "z": [1, -1, 18446744073709551615u64, 0.5, "s", null, true, false],
                "a": {"nested": {}},
                "m": []
            }))),
        ]
    }

    /// Exact equality: typed cells by variant and bits, JSON by value and key order.
    fn same(left: &Cell, right: &Cell) -> bool {
        match (left, right) {
            (Cell::F64(left), Cell::F64(right)) => left.to_bits() == right.to_bits(),
            (Cell::F32s(left), Cell::F32s(right)) => left
                .iter()
                .map(|value| value.to_bits())
                .eq(right.iter().map(|value| value.to_bits())),
            (Cell::F64s(left), Cell::F64s(right)) => left
                .iter()
                .map(|value| value.to_bits())
                .eq(right.iter().map(|value| value.to_bits())),
            (Cell::List(left), Cell::List(right)) => {
                left.len() == right.len() && left.iter().zip(right.iter()).all(|(l, r)| same(l, r))
            }
            (Cell::Map(left), Cell::Map(right)) => {
                left.len() == right.len()
                    && left
                        .iter()
                        .zip(right.iter())
                        .all(|((lk, lv), (rk, rv))| lk == rk && same(lv, rv))
            }
            (Cell::Json(left), Cell::Json(right)) => {
                left == right
                    && flow_like_types::json::to_string(left).ok()
                        == flow_like_types::json::to_string(right).ok()
            }
            _ => std::mem::discriminant(left) == std::mem::discriminant(right) && left == right,
        }
    }

    #[test]
    fn checkpoints_decode_to_what_was_encoded_and_encode_canonically() {
        let checkpoint = checkpoint_with(cells());
        let bytes = checkpoint.encode();
        let decoded = RunCheckpoint::decode(&bytes).unwrap();
        assert_eq!(decoded.encode(), bytes);
        assert_eq!(decoded.strands, checkpoint.strands);
        assert_eq!(decoded.images, checkpoint.images);
        assert_eq!(decoded.exec_calls, checkpoint.exec_calls);
        assert_eq!(decoded.visited, checkpoint.visited);
        assert_eq!(decoded.last_visit, checkpoint.last_visit);
        assert_eq!(decoded.nodes_executed, checkpoint.nodes_executed);
        assert!(decoded.node_errors);
        for ((_, left), (_, right)) in decoded.pins.iter().zip(checkpoint.pins.iter()) {
            assert!(same(left, right), "{left:?} decoded from {right:?}");
        }
        assert_eq!(decoded.pins.len(), checkpoint.pins.len());
        let nan =
            RunCheckpoint::decode(&checkpoint_with(vec![Cell::F64(f64::NAN)]).encode()).unwrap();
        assert!(matches!(nan.pins[0].1, Cell::F64(value) if value.is_nan()));
    }

    #[derive(Debug)]
    struct Rows(Value);

    impl crate::flow::cell::TableCell for Rows {
        fn to_json(&self) -> Value {
            self.0.clone()
        }

        fn rows(&self) -> Option<usize> {
            self.0.as_array().map(Vec::len)
        }

        fn row(&self, index: usize) -> Option<Value> {
            self.0.as_array()?.get(index).cloned()
        }

        fn as_any(&self) -> &dyn std::any::Any {
            self
        }
    }

    #[test]
    fn tables_travel_as_their_json_view() {
        let rows =
            json!([{"id": 1, "label": "a", "half": 0.5}, {"id": 2, "label": "b", "half": 1.0}]);
        let table = Cell::Table(Arc::new(Rows(rows.clone())));
        let view = Cell::Json(Arc::new(rows));
        let bytes = checkpoint_with(vec![table]).encode();
        assert_eq!(bytes, checkpoint_with(vec![view.clone()]).encode());
        let decoded = RunCheckpoint::decode(&bytes).unwrap();
        assert!(same(&decoded.pins[0].1, &view));
    }

    #[test]
    fn damaged_checkpoints_fail_with_where_they_broke() {
        let bytes = checkpoint_with(cells()).encode();
        for cut in [0, 3, 5, 36, bytes.len() / 2, bytes.len() - 1] {
            let error = RunCheckpoint::decode(&bytes[..cut])
                .unwrap_err()
                .to_string();
            assert!(
                error.contains("byte") || error.contains("Not a run checkpoint"),
                "cut at {cut}: {error}"
            );
        }
        let mut trailing = bytes.clone();
        trailing.push(0);
        assert!(
            RunCheckpoint::decode(&trailing)
                .unwrap_err()
                .to_string()
                .contains("follow the end")
        );
        let mut format = bytes.clone();
        format[4] = 9;
        assert!(
            RunCheckpoint::decode(&format)
                .unwrap_err()
                .to_string()
                .contains("format 9")
        );
        let mut huge = MAGIC.to_vec();
        huge.push(FORMAT);
        huge.extend_from_slice(&[0; 32]);
        huge.extend_from_slice(&[0xff, 0xff, 0xff, 0xff, 0x0f]);
        assert!(
            RunCheckpoint::decode(&huge)
                .unwrap_err()
                .to_string()
                .contains("exceeds")
        );
    }
}
