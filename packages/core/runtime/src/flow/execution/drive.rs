//! Nodes that run exec chains repeatedly, such as loops, hand the running of those chains to
//! the engine instead of running them inside their own `run`.
//!
//! The node answers events with what to run next ([`Drive`]). Its counters and items live in a
//! [`DriveState`] the engine keeps for it, not in Rust locals. Each root the node names starts
//! a chain, which runs as `InternalNode::trigger_child` runs it; the node hears how each chain
//! ended before the next one starts.
//!
//! Two drivers run the protocol. Inside a node's `run` ([`run`]) the chains run to their end in
//! place. Where the engine steps the node itself, the node parks after its first answer and
//! [`Frames`] run it a unit at a time: one answer, one root, or one node of a chain's walk. A
//! driving node inside a stepped chain gets a frame of its own. Both drivers run each unit in
//! the context the nested driver runs it in, so they leave the same state and traces.

use super::{
    checkpoint::{FrameAt, FrameCheckpoint, FrameEntry, Indices, Lookup, StrandFrames},
    context::{DetachedSubContext, ExecutionContext, LentSubContext},
    internal_node::{
        ExecutionTarget, InternalNode, InternalNodeError, NodeStart, ParkedNode, Triggered, Walk,
        activate_child_inline, end_node,
    },
    internal_pin::InternalPin,
};
use crate::flow::{cell::ArrayItems, utils::InlineKeySet};
use ahash::AHashSet;
use flow_like_types::{Result, Value, anyhow, bail};
use std::{future::Future, sync::Arc};

/// A node that drives exec chains. [`run`] calls it directly, without boxing its futures;
/// the engine's frames call it through [`NodeLogic::drive`](crate::flow::node::NodeLogic::drive),
/// which the node forwards here.
pub trait Driving: Send + Sync {
    fn drive(
        &self,
        context: &mut ExecutionContext,
        state: &mut DriveState,
        event: DriveEvent,
    ) -> impl Future<Output = Result<Drive>> + Send;
}

/// What a driving node hears.
#[derive(Debug)]
pub enum DriveEvent {
    /// The node was triggered.
    Start,
    /// A root's chain ended, with how it ended.
    Chain(std::result::Result<(), InternalNodeError>),
    /// Every root of the last [`Drive::Chains`] ran.
    ChainsDone,
}

/// What a driving node asks for.
pub enum Drive {
    /// Run the chain each of `roots` starts, one after another. With `guarded`, a root that
    /// is the node itself, or reads its outputs through a pure node that is, does not run
    /// again, as `trigger_child` with the node's id as the recursion guard. With `ok_ends`,
    /// the node hears every chain's end; without, it hears only a failed chain's, and the
    /// next root starts at once.
    Chains {
        roots: Vec<Arc<InternalNode>>,
        guarded: bool,
        ok_ends: bool,
    },
    /// Run the chains of the last [`Drive::Chains`] again, from their first root.
    Repeat,
    /// Go on with the next root of the current chains.
    Continue,
    /// The node is finished. Its active exec outputs continue the run.
    Done,
}

/// A driving node's state between events.
#[derive(Default)]
pub struct DriveState {
    /// The iteration, batch or arm the node is at.
    pub step: u64,
    /// A bound the node read at the start, such as an iteration limit or a batch size.
    pub limit: u64,
    /// The items the node walks, taken as it reaches them.
    pub items: Option<ArrayItems>,
    /// The pins [`Self::pin`] looked up. A checkpoint does not keep them.
    pins: Vec<(&'static str, Arc<InternalPin>)>,
}

impl DriveState {
    pub fn items(&mut self) -> Result<&mut ArrayItems> {
        self.items
            .as_mut()
            .ok_or_else(|| anyhow!("The node's items were not read before its first iteration"))
    }

    /// The node's pin `name`, as `context.get_pin_by_name` finds it, looked up once for all
    /// the node's events.
    pub async fn pin(
        &mut self,
        context: &ExecutionContext,
        name: &'static str,
    ) -> Result<Arc<InternalPin>> {
        if let Some((_, pin)) = self
            .pins
            .iter()
            .find(|(known, _)| std::ptr::eq(*known, name) || *known == name)
        {
            return Ok(pin.clone());
        }
        let pin = context.get_pin_by_name(name).await?;
        self.pins.push((name, pin.clone()));
        Ok(pin)
    }
}

/// What runs after a driving node's answer.
enum Next {
    Root(Arc<InternalNode>),
    ChainsDone,
    Done,
}

/// A driving node's state and the roots of its current chains.
#[derive(Default)]
struct Driver {
    state: DriveState,
    roots: Vec<Arc<InternalNode>>,
    /// The root the next chain starts at.
    next: usize,
    guarded: bool,
    ok_ends: bool,
    guard: Option<AHashSet<String>>,
}

impl Driver {
    fn answer(&mut self, answer: Drive, after_chains: bool, node: &InternalNode) -> Result<Next> {
        match answer {
            Drive::Done => return Ok(Next::Done),
            Drive::Chains {
                roots,
                guarded,
                ok_ends,
            } => {
                self.roots = roots;
                self.next = 0;
                self.ok_ends = ok_ends;
                self.set_guarded(guarded, node);
            }
            Drive::Repeat => self.next = 0,
            Drive::Continue if after_chains => {
                return Err(anyhow!(
                    "Node '{}' asked to continue after its chains ended",
                    node.node_name()
                ));
            }
            Drive::Continue => {}
        }
        Ok(self.next_root())
    }

    fn set_guarded(&mut self, guarded: bool, node: &InternalNode) {
        self.guarded = guarded;
        if guarded && self.guard.is_none() {
            self.guard = Some(AHashSet::from_iter([node.node_id().to_string()]));
        }
    }

    fn next_root(&mut self) -> Next {
        match self.roots.get(self.next) {
            Some(root) => {
                self.next += 1;
                Next::Root(root.clone())
            }
            None => Next::ChainsDone,
        }
    }

    /// Whether the node hears `event`. A chain that ended well goes unheard unless the
    /// node asked for `ok_ends`, as if it had answered [`Drive::Continue`].
    fn hears(&self, event: &DriveEvent) -> bool {
        self.ok_ends || !matches!(event, DriveEvent::Chain(Ok(())))
    }

    /// The recursion guard each root runs with.
    fn guard(&self) -> Option<&AHashSet<String>> {
        if self.guarded {
            self.guard.as_ref()
        } else {
            None
        }
    }
}

/// Where a driving node parks in its context. A clone of the context starts without it.
#[derive(Default)]
pub(crate) struct ParkedSlot(pub(crate) Option<Box<ParkedDrive>>);

impl Clone for ParkedSlot {
    fn clone(&self) -> Self {
        Self(None)
    }
}

/// A driving node that answered its start with chains to run, parked in its context for the
/// engine to step.
pub(crate) struct ParkedDrive {
    driver: Driver,
    at: At,
    pub(crate) start: Option<NodeStart>,
}

/// The `run` of a driving node: drives it to its end inside this call, or parks it where the
/// engine steps it (see [`ExecutionContext::drive_frames`]).
pub async fn run<L: Driving + ?Sized>(logic: &L, context: &mut ExecutionContext) -> Result<()> {
    let mut driver = Driver::default();
    let answer = logic
        .drive(context, &mut driver.state, DriveEvent::Start)
        .await?;
    let mut next = driver.answer(answer, false, &context.node)?;
    if context.drive_frames {
        let at = match next {
            Next::Done => return Ok(()),
            Next::Root(root) => At::Root(root),
            Next::ChainsDone => At::Event(DriveEvent::ChainsDone),
        };
        context.parked_drive.0 = Some(Box::new(ParkedDrive {
            driver,
            at,
            start: None,
        }));
        return Ok(());
    }
    loop {
        let event = match next {
            Next::Done => return Ok(()),
            Next::Root(root) => {
                DriveEvent::Chain(InternalNode::trigger_child(context, &root, driver.guard()).await)
            }
            Next::ChainsDone => DriveEvent::ChainsDone,
        };
        if !driver.hears(&event) {
            next = driver.next_root();
            continue;
        }
        let after_chains = matches!(event, DriveEvent::ChainsDone);
        let answer = logic.drive(context, &mut driver.state, event).await?;
        next = driver.answer(answer, after_chains, &context.node)?;
    }
}

/// A parked strand's frames between two steps.
pub(crate) enum Parked {
    /// As the last step left them.
    Live(Frames),
    /// As a checkpoint holds them; the strand's next step rebuilds them.
    Saved(SavedFrames),
}

/// Frames as a checkpoint holds them, and the run's nodes and pins its indices name.
pub(crate) struct SavedFrames {
    pub(crate) frames: StrandFrames,
    pub(crate) lookup: Lookup,
}

/// A strand's driving node and the driving nodes running inside its chains, innermost last,
/// stepped by the engine a unit at a time.
pub(crate) struct Frames {
    frames: Vec<Frame>,
    units: u64,
}

/// How a unit of [`Frames`] left them.
pub(crate) enum Stepped {
    /// The strand's node still drives.
    Driving,
    /// The strand's node ended its run with `run`, which [`InternalNode::after_run`] takes on.
    Ended {
        context: Box<ExecutionContext>,
        run: std::result::Result<(), InternalNodeError>,
        guard: Option<AHashSet<String>>,
    },
}

struct Frame {
    context: FrameContext,
    entry: Entry,
    start: NodeStart,
    guard: Option<AHashSet<String>>,
    driver: Driver,
    at: At,
}

enum FrameContext {
    /// The context the run step built for the strand's node.
    Strand(Box<ExecutionContext>),
    /// A context lent from the frame below.
    Lent(Box<DetachedSubContext>),
}

impl FrameContext {
    fn get(&mut self) -> &mut ExecutionContext {
        match self {
            FrameContext::Strand(context) => context,
            FrameContext::Lent(context) => context.child(),
        }
    }
}

/// Where a frame's node ran from, which decides what follows its end.
enum Entry {
    /// The strand's node.
    Strand,
    /// The root of the current chain of the frame below.
    Root,
    /// A node of the current walk of the frame below, reached through this target.
    Walked(ExecutionTarget),
}

enum At {
    /// The node hears this next.
    Event(DriveEvent),
    /// The chain this root starts runs next.
    Root(Arc<InternalNode>),
    /// The walk after the current chain's root. It runs in the root's context when the root
    /// ran in one of its own.
    Walk {
        root: Option<Box<DetachedSubContext>>,
        walk: Box<Walk>,
    },
    /// The current chain's root drives: its frame is the next one up.
    RootDriving,
}

impl Frame {
    /// The frame of the node that parked in `context`: `trigger_node` or `walk_node` said so.
    fn new(mut context: FrameContext, entry: Entry, guard: Option<AHashSet<String>>) -> Self {
        let parked = *context
            .get()
            .parked_drive
            .0
            .take()
            .expect("a node taken as parked holds its drive");
        Self {
            context,
            entry,
            start: parked
                .start
                .expect("a node parks only inside its run, which records the start"),
            guard,
            driver: parked.driver,
            at: parked.at,
        }
    }
}

impl Frames {
    /// The frames of a strand whose node parked in `context`.
    pub(crate) fn park(context: Box<ExecutionContext>, guard: Option<AHashSet<String>>) -> Self {
        Self {
            frames: vec![Frame::new(
                FrameContext::Strand(context),
                Entry::Strand,
                guard,
            )],
            units: 0,
        }
    }

    pub(crate) fn units(&self) -> u64 {
        self.units
    }

    /// The frames as a checkpoint keeps them.
    pub(crate) fn checkpoint(&mut self, indices: &Indices) -> Result<StrandFrames> {
        let mut frames = Vec::with_capacity(self.frames.len());
        for frame in &mut self.frames {
            let context = frame.context.get();
            let node = indices.node(&context.node)?;
            let record = context.frame_record()?;
            let entry = match &frame.entry {
                Entry::Strand => FrameEntry::Strand,
                Entry::Root => FrameEntry::Root,
                Entry::Walked(target) => FrameEntry::Walked {
                    through_pins: indices.pins(&target.through_pins)?,
                },
            };
            let guard = frame.guard.as_ref().map(|guard| {
                let mut ids: Vec<String> = guard.iter().cloned().collect();
                ids.sort();
                ids
            });
            let debug_log = frame
                .start
                .debug_log
                .as_ref()
                .map(flow_like_types::json::to_value)
                .transpose()?;
            let at = match &mut frame.at {
                At::Event(DriveEvent::ChainsDone) => FrameAt::ChainsDone,
                At::Event(DriveEvent::Chain(ended)) => FrameAt::ChainEnded(ended.clone()),
                At::Event(DriveEvent::Start) => {
                    bail!("Checkpoint refused: node {node} parked before it started")
                }
                At::Root(root) => FrameAt::Root(indices.node(root)?),
                At::Walk { root, walk } => {
                    let root = match root {
                        Some(root) => {
                            let context = root.child();
                            Some(Box::new((
                                indices.node(&context.node)?,
                                context.frame_record()?,
                            )))
                        }
                        None => None,
                    };
                    let mut seen = walk
                        .seen
                        .keys()
                        .into_iter()
                        .map(|key| indices.node_key(key))
                        .collect::<Result<Vec<_>>>()?;
                    seen.sort_unstable();
                    FrameAt::Walk {
                        root,
                        stack: walk
                            .stack
                            .iter()
                            .map(|target| indices.target(target))
                            .collect::<Result<_>>()?,
                        seen,
                    }
                }
                At::RootDriving => FrameAt::RootDriving,
            };
            let driver = &frame.driver;
            frames.push(FrameCheckpoint {
                node,
                entry,
                context: record,
                guard,
                debug_log,
                step: driver.state.step,
                limit: driver.state.limit,
                items: driver.state.items.as_ref().map(ArrayItems::to_json),
                roots: driver
                    .roots
                    .iter()
                    .map(|root| indices.node(root))
                    .collect::<Result<_>>()?,
                next_root: driver.next as u64,
                guarded: driver.guarded,
                ok_ends: driver.ok_ends,
                at,
            });
        }
        Ok(StrandFrames {
            units: self.units,
            frames,
        })
    }

    /// The frames `saved` holds, rebuilt around `context`, a fresh context for the strand's
    /// node: every context a frame or walk runs in is lent from the one below it, as the units
    /// that made them lent it, and takes back what it held.
    pub(crate) fn restore(context: Box<ExecutionContext>, saved: &SavedFrames) -> Result<Self> {
        let lookup = &saved.lookup;
        let mut strand = Some(context);
        let mut frames: Vec<Frame> = Vec::with_capacity(saved.frames.frames.len());
        for record in &saved.frames.frames {
            let node = lookup.node(record.node)?;
            let (mut context, entry) = match (&record.entry, frames.last_mut()) {
                (FrameEntry::Strand, None) => (
                    FrameContext::Strand(strand.take().expect("one strand frame")),
                    Entry::Strand,
                ),
                (FrameEntry::Root, Some(below)) => {
                    if !matches!(below.at, At::RootDriving) {
                        bail!(
                            "The checkpoint puts a root's frame above a frame whose root does not drive"
                        );
                    }
                    let below = below.context.get();
                    (lend(below.lend_sub_context(node)), Entry::Root)
                }
                (FrameEntry::Walked { through_pins }, Some(below)) => {
                    let target = ExecutionTarget {
                        node: node.clone(),
                        through_pins: lookup.pins(through_pins)?,
                        parked: None,
                    };
                    let At::Walk { root, .. } = &mut below.at else {
                        bail!("The checkpoint puts a walked node's frame above no walk");
                    };
                    let walk_context = match root.as_mut() {
                        Some(root) => root.child(),
                        None => below.context.get(),
                    };
                    let lent = lend(target.lend_sub_context(walk_context));
                    (lent, Entry::Walked(target))
                }
                _ => bail!(
                    "The checkpoint's frame for node {} does not fit the frame below it",
                    record.node
                ),
            };
            context.get().restore_frame_record(&record.context)?;
            let at = restored_at(&record.at, context.get(), lookup)?;
            let mut driver = Driver {
                state: DriveState {
                    step: record.step,
                    limit: record.limit,
                    items: record.items.clone().map(restored_items).transpose()?,
                    ..DriveState::default()
                },
                roots: record
                    .roots
                    .iter()
                    .map(|&root| lookup.node(root).cloned())
                    .collect::<Result<_>>()?,
                next: record.next_root as usize,
                ok_ends: record.ok_ends,
                ..Driver::default()
            };
            driver.set_guarded(record.guarded, node);
            frames.push(Frame {
                context,
                entry,
                start: NodeStart {
                    debug_log: record
                        .debug_log
                        .clone()
                        .map(flow_like_types::json::from_value)
                        .transpose()?,
                },
                guard: record
                    .guard
                    .as_ref()
                    .map(|ids| ids.iter().cloned().collect()),
                driver,
                at,
            });
        }
        if strand.is_some() {
            bail!("The checkpoint's frames do not start with the strand's node");
        }
        if matches!(frames.last().map(|frame| &frame.at), Some(At::RootDriving)) {
            bail!("The checkpoint's innermost frame waits on a root without a frame");
        }
        Ok(Self {
            frames,
            units: saved.frames.units,
        })
    }

    fn innermost(&mut self) -> &mut Frame {
        self.frames
            .last_mut()
            .expect("frames hold the strand's frame until it ends")
    }

    /// Runs the innermost frame's next unit.
    pub(crate) async fn step(&mut self) -> Stepped {
        self.units += 1;
        let frame = self.innermost();
        match std::mem::replace(&mut frame.at, At::RootDriving) {
            At::Event(event) => return self.answer(event).await,
            At::Root(root) => self.start_root(root).await,
            At::Walk { root, walk } => self.walk(root, walk).await,
            At::RootDriving => {
                unreachable!("a frame whose root drives always has that root's frame above it")
            }
        }
        Stepped::Driving
    }

    async fn answer(&mut self, event: DriveEvent) -> Stepped {
        let frame = self.innermost();
        let next = if frame.driver.hears(&event) {
            let after_chains = matches!(event, DriveEvent::ChainsDone);
            let context = frame.context.get();
            let logic = context.node.logic.clone();
            match logic.drive(context, &mut frame.driver.state, event).await {
                Ok(answer) => frame.driver.answer(answer, after_chains, &context.node),
                Err(error) => Err(error),
            }
        } else {
            Ok(frame.driver.next_root())
        };
        match next {
            Ok(Next::Root(root)) => frame.at = At::Root(root),
            Ok(Next::ChainsDone) => frame.at = At::Event(DriveEvent::ChainsDone),
            Ok(Next::Done) => return self.end(Ok(())).await,
            Err(error) => return self.end(Err(error)).await,
        }
        Stepped::Driving
    }

    /// The first unit of a chain, as `trigger_child` starts it.
    async fn start_root(&mut self, root: Arc<InternalNode>) {
        let frame = self.innermost();
        let context = frame.context.get();
        let mut seen = InlineKeySet::new();
        if let Some(successors) =
            activate_child_inline(context, &root, frame.driver.guard(), &mut seen)
        {
            frame.at = walk_or_end(context, None, Box::new(Walk::new(successors, seen)));
            return;
        }
        let mut guard = frame.driver.guard().cloned();
        let mut sub = context.lend_sub_context(&root);
        sub.child().drive_frames = true;
        sub.capture_debug_variables().await;
        let triggered = InternalNode::trigger_node(sub.child(), &mut guard).await;
        if matches!(triggered, Ok(Triggered::Parked)) {
            let lent = FrameContext::Lent(sub.detach());
            frame.at = At::RootDriving;
            self.frames.push(Frame::new(lent, Entry::Root, guard));
            return;
        }
        frame.at = root_chain(sub, triggered, guard).await;
    }

    async fn walk(&mut self, mut root: Option<Box<DetachedSubContext>>, mut walk: Box<Walk>) {
        let frame = self.innermost();
        let Some(next) = walk.next_target() else {
            frame.at = end_chain(frame.context.get(), root, Ok(()));
            return;
        };
        let context = match root.as_mut() {
            Some(root) => root.child(),
            None => frame.context.get(),
        };
        match InternalNode::walk_node(context, &mut walk, next, true).await {
            Ok(Some(ParkedNode {
                target,
                context,
                guard,
            })) => {
                frame.at = At::Walk { root, walk };
                let lent = FrameContext::Lent(context);
                self.frames
                    .push(Frame::new(lent, Entry::Walked(target), guard));
            }
            Ok(None) => frame.at = walk_or_end(frame.context.get(), root, walk),
            Err(error) => frame.at = end_chain(frame.context.get(), root, Err(error)),
        }
    }

    /// The innermost frame's node ended its drive with `result`: ends its run and goes on
    /// where it ran from.
    async fn end(&mut self, result: Result<()>) -> Stepped {
        let mut ended = self
            .frames
            .pop()
            .expect("frames hold the strand's frame until it ends");
        let run = end_node(ended.context.get(), ended.start, result).await;
        let mut guard = ended.guard;
        let lent = match ended.context {
            FrameContext::Strand(context) => {
                return Stepped::Ended {
                    context,
                    run,
                    guard,
                };
            }
            FrameContext::Lent(lent) => lent,
        };
        let frame = self.innermost();
        match ended.entry {
            Entry::Root => {
                let mut sub = lent.reattach(frame.context.get());
                let triggered = InternalNode::after_run(sub.child(), run, &mut guard).await;
                frame.at = root_chain(sub, triggered, guard).await;
            }
            Entry::Walked(target) => {
                let At::Walk { mut root, mut walk } =
                    std::mem::replace(&mut frame.at, At::RootDriving)
                else {
                    unreachable!("a walked node's frame sits above a walk")
                };
                let context = match root.as_mut() {
                    Some(root) => root.child(),
                    None => frame.context.get(),
                };
                let sub = lent.reattach(context);
                frame.at =
                    match InternalNode::walk_node_ran(sub, &mut walk, &target, run, guard).await {
                        Ok(()) => walk_or_end(frame.context.get(), root, walk),
                        Err(error) => end_chain(frame.context.get(), root, Err(error)),
                    };
            }
            Entry::Strand => unreachable!("the strand's frame is the outermost one"),
        }
        Stepped::Driving
    }
}

/// A context lent for a frame, kept apart from its parent: it runs with the engine stepping
/// what parks in it.
fn lend(mut sub: LentSubContext<'_>) -> FrameContext {
    sub.child().drive_frames = true;
    FrameContext::Lent(sub.detach())
}

fn restored_items(items: Value) -> Result<ArrayItems> {
    match items {
        Value::Array(items) => Ok(ArrayItems::Json(items)),
        other => bail!("The checkpoint holds a frame's items as {other}, not as an array"),
    }
}

/// A frame's position from a checkpoint. A walk's root context is lent from `context`, the
/// frame's own.
fn restored_at(at: &FrameAt, context: &mut ExecutionContext, lookup: &Lookup) -> Result<At> {
    Ok(match at {
        FrameAt::ChainsDone => At::Event(DriveEvent::ChainsDone),
        FrameAt::ChainEnded(ended) => At::Event(DriveEvent::Chain(ended.clone())),
        FrameAt::Root(root) => At::Root(lookup.node(*root)?.clone()),
        FrameAt::RootDriving => At::RootDriving,
        FrameAt::Walk { root, stack, seen } => {
            let root = match root.as_deref() {
                Some((node, record)) => {
                    let mut sub = context.lend_sub_context(lookup.node(*node)?);
                    sub.child().drive_frames = true;
                    sub.child().restore_frame_record(record)?;
                    Some(sub.detach())
                }
                None => None,
            };
            let mut keys = InlineKeySet::new();
            for &node in seen {
                keys.insert(Arc::as_ptr(lookup.node(node)?) as usize);
            }
            At::Walk {
                root,
                walk: Box::new(Walk::new(
                    stack
                        .iter()
                        .map(|target| lookup.target(target))
                        .collect::<Result<_>>()?,
                    keys,
                )),
            }
        }
    })
}

/// The chain after its root ran in `sub` and `trigger_node` left it `triggered`: the walk of
/// what the root activated, or the chain's end. `trigger` with successors, then
/// `trigger_child`, end a chain the same way.
async fn root_chain(
    mut sub: LentSubContext<'_>,
    triggered: std::result::Result<Triggered, InternalNodeError>,
    mut guard: Option<AHashSet<String>>,
) -> At {
    let ended = match triggered {
        Ok(Triggered::Ran) => match InternalNode::successors_after(sub.child(), &mut guard).await {
            Ok(Some(successors)) if !successors.is_empty() => {
                return At::Walk {
                    root: Some(sub.detach()),
                    walk: Box::new(Walk::new(successors, InlineKeySet::new())),
                };
            }
            Ok(_) => Ok(()),
            Err(error) => Err(error),
        },
        Ok(Triggered::Handled | Triggered::Parked) => Ok(()),
        Err(error) => Err(error),
    };
    sub.child().end_trace();
    sub.finish();
    At::Event(DriveEvent::Chain(ended))
}

fn walk_or_end(
    context: &mut ExecutionContext,
    root: Option<Box<DetachedSubContext>>,
    mut walk: Box<Walk>,
) -> At {
    if walk.skip_seen() {
        At::Walk { root, walk }
    } else {
        end_chain(context, root, Ok(()))
    }
}

/// The current chain's end as the driving node hears it. A root that ran in a context of its
/// own finishes into the node's.
fn end_chain(
    context: &mut ExecutionContext,
    root: Option<Box<DetachedSubContext>>,
    ended: std::result::Result<(), InternalNodeError>,
) -> At {
    if let Some(root) = root {
        let mut root = root.reattach(context);
        root.child().end_trace();
        root.finish();
    }
    At::Event(DriveEvent::Chain(ended))
}
