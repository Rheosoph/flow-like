use crate::flow::{
    compiled::{format::NONE_IDX, plan::PlanNode},
    node::{Node, NodeLogic, NodeState},
    pin::PinType,
    utils::{InlineKeySet, InlineVisitedPins, evaluate_pin_value, guard_set},
    variable::VariableType,
};
use ahash::{AHashMap, AHashSet};
use flow_like_types::{Value, json::json, sync::Mutex, utils::ptr_key};
use std::sync::{Arc, OnceLock, Weak, atomic::AtomicU64};

use super::{
    LogLevel,
    context::{DetachedSubContext, ExecutionContext, LentSubContext},
    drive::Parked,
    inline::{Inline, InlineIo, node_logs},
    internal_pin::InternalPin,
    log::LogMessage,
    plan_run::RunPlan,
    trace::VisitTime,
};

#[cfg(test)]
mod offline_tests;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InternalNodeError {
    DependencyFailed(String),
    ExecutionFailed(String),
    PinNotReady(String),
}

impl InternalNodeError {
    fn into_message(self) -> String {
        match self {
            InternalNodeError::DependencyFailed(message)
            | InternalNodeError::ExecutionFailed(message)
            | InternalNodeError::PinNotReady(message) => message,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        flow::board::ExecutionStage,
        profile::Profile,
        state::{FlowLikeConfig, FlowLikeState},
        utils::http::HTTPClient,
    };
    use flow_like_types::{async_trait, sync::RwLock, tokio};

    #[derive(Default)]
    struct NoopLogic;

    #[async_trait]
    impl NodeLogic for NoopLogic {
        fn get_node(&self) -> Node {
            Node::new("noop", "Noop", "Noop", "Tests")
        }

        async fn run(&self, _context: &mut ExecutionContext) -> flow_like_types::Result<()> {
            Ok(())
        }
    }

    fn internal_node(node: Node) -> Arc<InternalNode> {
        internal_node_with_logic(node, Arc::new(NoopLogic))
    }

    fn internal_node_with_logic(node: Node, logic: Arc<dyn NodeLogic>) -> Arc<InternalNode> {
        let mut pins = AHashMap::new();
        let mut name_cache: AHashMap<String, Vec<Arc<InternalPin>>> = AHashMap::new();

        for pin in node.pins.values() {
            let internal_pin = Arc::new(InternalPin::new(pin, false));
            name_cache
                .entry(pin.name.clone())
                .or_default()
                .push(internal_pin.clone());
            pins.insert(pin.id.clone(), internal_pin);
        }

        let internal = Arc::new(InternalNode::new(node, pins, logic, name_cache));
        for pin in internal.pins.iter() {
            pin.init_node(Arc::downgrade(&internal));
        }
        internal
    }

    struct StringInputLogic;

    #[async_trait]
    impl NodeLogic for StringInputLogic {
        fn get_node(&self) -> Node {
            let mut node = Node::new("text_consumer", "Text Consumer", "Read text", "Tests");
            node.add_input_pin("text", "Text", "Text", VariableType::String)
                .set_default_value(Some(json!(42)));
            node.add_output_pin("value", "Value", "Value", VariableType::Float);
            node
        }

        async fn run(&self, context: &mut ExecutionContext) -> flow_like_types::Result<()> {
            let _: String = context.evaluate_pin("text").await?;
            Ok(())
        }
    }

    async fn test_context(
        root: &Arc<InternalNode>,
        nodes: &[Arc<InternalNode>],
    ) -> ExecutionContext {
        let state = Arc::new(FlowLikeState::new(
            FlowLikeConfig::new(),
            HTTPClient::new_without_refetch(),
        ));
        ExecutionContext::new(
            Arc::new(
                nodes
                    .iter()
                    .map(|node| (node.node_id().to_owned(), node.clone()))
                    .collect(),
            ),
            &Weak::new(),
            &state,
            root,
            &Arc::new(Mutex::new(AHashMap::new())),
            &Arc::new(RwLock::new(AHashMap::new())),
            LogLevel::Debug,
            ExecutionStage::Dev,
            Arc::new(Profile::default()),
            None,
            Arc::new(RwLock::new(vec![])),
            None,
            None,
            Arc::new(AHashMap::new()),
            None,
        )
        .await
    }

    async fn connect(
        source: &Arc<InternalNode>,
        output: &str,
        target: &Arc<InternalNode>,
        input: &str,
    ) {
        let output = source.get_pin_by_name(output).await.unwrap();
        let input = target.get_pin_by_name(input).await.unwrap();
        output.init_connected_to(vec![Arc::downgrade(&input)]);
        input.init_depends_on(vec![Arc::downgrade(&output)]);
    }

    #[tokio::test]
    async fn dependency_failures_preserve_type_errors() {
        for mapped in [false, true] {
            for through_successor in [false, true] {
                let dependency = internal_node_with_logic(
                    StringInputLogic.get_node(),
                    Arc::new(StringInputLogic),
                );
                let mut consumer = Node::new("consumer", "Consumer", "Consumer", "Tests");
                consumer.add_input_pin("exec_in", "Run", "Run", VariableType::Execution);
                consumer.add_input_pin("value", "Value", "Value", VariableType::Float);
                let consumer = internal_node(consumer);
                connect(&dependency, "value", &consumer, "value").await;

                let mut entry = Node::new("entry", "Entry", "Entry", "Tests");
                entry
                    .add_output_pin("exec_out", "Run", "Run", VariableType::Execution)
                    .set_default_value(Some(json!(true)));
                let entry = internal_node(entry);
                connect(&entry, "exec_out", &consumer, "exec_in").await;
                let root = if through_successor { &entry } else { &consumer };
                let mut context =
                    test_context(root, &[entry.clone(), consumer.clone(), dependency.clone()])
                        .await;
                let dependencies =
                    AHashMap::from([(consumer.node_id().to_owned(), vec![dependency])]);

                let result = if mapped {
                    InternalNode::trigger_with_dependencies(
                        &mut context,
                        &mut None,
                        through_successor,
                        &dependencies,
                    )
                    .await
                } else {
                    InternalNode::trigger(&mut context, &mut None, through_successor).await
                };
                let error = result.expect_err("a number cannot be read as text");
                if !through_successor {
                    assert!(matches!(error, InternalNodeError::DependencyFailed(_)));
                }
                let message = error.into_message();
                assert!(message.contains("text_consumer"), "{message}");
                assert!(message.contains("string"), "{message}");
                assert!(message.contains("42"), "{message}");
            }
        }
    }

    #[tokio::test]
    async fn error_handlers_receive_dependency_type_errors() {
        for mapped in [false, true] {
            let dependency =
                internal_node_with_logic(StringInputLogic.get_node(), Arc::new(StringInputLogic));
            let mut consumer = Node::new("consumer", "Consumer", "Consumer", "Tests");
            consumer.add_input_pin("value", "Value", "Value", VariableType::Float);
            consumer.add_output_pin(
                "auto_handle_error",
                "On Error",
                "On Error",
                VariableType::Execution,
            );
            consumer.add_output_pin(
                "auto_handle_error_string",
                "Error",
                "Error",
                VariableType::String,
            );
            let consumer = internal_node(consumer);
            let mut handler = Node::new("handler", "Handler", "Handler", "Tests");
            handler.add_input_pin("exec_in", "Run", "Run", VariableType::Execution);
            let handler = internal_node(handler);
            connect(&dependency, "value", &consumer, "value").await;
            connect(&consumer, "auto_handle_error", &handler, "exec_in").await;
            let mut context =
                test_context(&consumer, &[consumer.clone(), handler, dependency.clone()]).await;
            let dependencies = AHashMap::from([(consumer.node_id().to_owned(), vec![dependency])]);

            let result = if mapped {
                InternalNode::trigger_with_dependencies(
                    &mut context,
                    &mut None,
                    false,
                    &dependencies,
                )
                .await
            } else {
                InternalNode::trigger(&mut context, &mut None, false).await
            };
            result.expect("the error handler should handle the dependency failure");
            let message: String = context
                .evaluate_pin("auto_handle_error_string")
                .await
                .unwrap();
            assert!(message.contains("text_consumer"), "{message}");
            assert!(message.contains("string"), "{message}");
            assert!(message.contains("42"), "{message}");
        }
    }

    struct FailFirstLogic {
        calls: std::sync::atomic::AtomicUsize,
    }

    #[async_trait]
    impl NodeLogic for FailFirstLogic {
        fn get_node(&self) -> Node {
            Node::new("flaky", "Flaky", "Fails once", "Tests")
        }

        async fn run(&self, _context: &mut ExecutionContext) -> flow_like_types::Result<()> {
            let call = self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if call == 0 {
                return Err(flow_like_types::anyhow!("first call fails"));
            }
            Ok(())
        }
    }

    struct CountingLogic {
        runs: Arc<std::sync::atomic::AtomicUsize>,
    }

    #[async_trait]
    impl NodeLogic for CountingLogic {
        fn get_node(&self) -> Node {
            Node::new("counter", "Counter", "Counts runs", "Tests")
        }

        async fn run(&self, _context: &mut ExecutionContext) -> flow_like_types::Result<()> {
            self.runs.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(())
        }
    }

    #[tokio::test]
    async fn error_handler_does_not_fire_after_a_later_successful_run() {
        let runs = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let mut flaky = Node::new("flaky", "Flaky", "Fails once", "Tests");
        flaky.add_output_pin(
            "auto_handle_error",
            "On Error",
            "On Error",
            VariableType::Execution,
        );
        flaky.add_output_pin(
            "auto_handle_error_string",
            "Error",
            "Error",
            VariableType::String,
        );
        let flaky = internal_node_with_logic(
            flaky,
            Arc::new(FailFirstLogic {
                calls: std::sync::atomic::AtomicUsize::new(0),
            }),
        );
        let mut handler = Node::new("handler", "Handler", "Handler", "Tests");
        handler.add_input_pin("exec_in", "Run", "Run", VariableType::Execution);
        let handler =
            internal_node_with_logic(handler, Arc::new(CountingLogic { runs: runs.clone() }));
        connect(&flaky, "auto_handle_error", &handler, "exec_in").await;
        let nodes = [flaky.clone(), handler];

        for _ in 0..2 {
            let mut context = test_context(&flaky, &nodes).await;
            InternalNode::trigger(&mut context, &mut None, true)
                .await
                .expect("the failure is handled and the retry succeeds");
        }

        assert_eq!(runs.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn immutable_name_cache_handles_duplicate_names_and_misses() {
        let mut node = Node::new("target", "Target", "Target", "Tests");
        node.add_input_pin("exec_in", "First", "First", VariableType::Execution);
        node.add_input_pin("exec_in", "Second", "Second", VariableType::Execution);
        let internal = internal_node(node);

        let pins = internal
            .get_pins_by_name("exec_in")
            .await
            .expect("duplicate-name pins should be cached");
        assert_eq!(pins.len(), 2);

        assert!(internal.get_pin_by_name("missing").await.is_err());
        assert!(internal.get_pin_by_name("missing").await.is_err());
    }

    #[test]
    fn single_exec_output_merges_multiple_pins_for_one_target() {
        let mut target_node = Node::new("target", "Target", "Target", "Tests");
        target_node.add_input_pin("exec_in", "First", "First", VariableType::Execution);
        target_node.add_input_pin("exec_in", "Second", "Second", VariableType::Execution);
        let target = internal_node(target_node);
        let target_pins: Vec<_> = target.pins.to_vec();

        let mut source_node = Node::new("source", "Source", "Source", "Tests");
        let source_pin = source_node
            .add_output_pin("exec_out", "Output", "Output", VariableType::Execution)
            .clone();
        let source_pin = Arc::new(InternalPin::new(&source_pin, false));
        source_pin.init_connected_to(target_pins.iter().map(Arc::downgrade).collect());

        let targets = targets_for_single_exec_output(&source_pin);
        assert_eq!(targets.len(), 1);
        assert!(Arc::ptr_eq(&targets[0].node, &target));
        assert_eq!(targets[0].through_pins.len(), 2);
    }
}

#[derive(Clone)]
pub struct ExecutionTarget {
    pub node: Arc<InternalNode>,
    pub through_pins: Vec<Arc<InternalPin>>,
    /// The node's frames when it drives its chains on the engine's steps and has not ended.
    pub(crate) parked: Option<Arc<ParkedFrames>>,
}

/// A strand's driving node between two steps: see [`Frames`].
pub(crate) struct ParkedFrames {
    /// How many units the frames have run, which tells two of their states apart.
    pub(crate) units: u64,
    pub(crate) frames: std::sync::Mutex<Option<Parked>>,
}

/// How [`InternalNode::trigger_node`] left its node.
pub(crate) enum Triggered {
    /// The node ran; the targets of its active exec outputs follow.
    Ran,
    /// The node failed and its error branch took the failure.
    Handled,
    /// The node drives its chains and parked in its context for the engine to step.
    Parked,
}

/// A node of a walk that parked as a driving node, with its child context.
pub(crate) struct ParkedNode {
    pub(crate) target: ExecutionTarget,
    pub(crate) context: Box<DetachedSubContext>,
    pub(crate) guard: Option<AHashSet<String>>,
}

/// A successor walk: depth first, each node at most once. A walk started after a node
/// never holds that node in `seen`.
pub(crate) struct Walk {
    pub(crate) stack: Vec<ExecutionTarget>,
    pub(crate) seen: InlineKeySet<32>,
}

impl Walk {
    pub(crate) fn new(stack: Vec<ExecutionTarget>, seen: InlineKeySet<32>) -> Self {
        Self { stack, seen }
    }

    /// Drops the targets on top of the stack the walk already ran. `false` when none is
    /// left to run.
    pub(crate) fn skip_seen(&mut self) -> bool {
        while let Some(top) = self.stack.last() {
            if !self.seen.contains(Arc::as_ptr(&top.node) as usize) {
                return true;
            }
            self.stack.pop();
        }
        false
    }

    /// The next target the walk has not run, now counted as run.
    pub(crate) fn next_target(&mut self) -> Option<ExecutionTarget> {
        while let Some(next) = self.stack.pop() {
            if self.seen.insert(Arc::as_ptr(&next.node) as usize) {
                return Some(next);
            }
        }
        None
    }
}

impl ExecutionTarget {
    async fn to_sub_context(&self, ctx: &mut ExecutionContext) -> ExecutionContext {
        let mut sub = ctx.create_sub_context(&self.node).await;
        sub.started_by = self.started_by();
        sub
    }

    pub(crate) fn lend_sub_context<'a>(&self, ctx: &'a mut ExecutionContext) -> LentSubContext<'a> {
        let mut sub = ctx.lend_sub_context(&self.node);
        sub.child().started_by = self.started_by();
        sub
    }

    fn started_by(&self) -> Option<Vec<Arc<InternalPin>>> {
        if self.through_pins.is_empty() {
            None
        } else {
            Some(self.through_pins.clone())
        }
    }
}

#[inline]
fn logs_at(ctx: &ExecutionContext, level: LogLevel) -> bool {
    level >= ctx.log_level
}

#[inline]
fn log_debug(ctx: &mut ExecutionContext, message: impl FnOnce() -> String) {
    if logs_at(ctx, LogLevel::Debug) {
        ctx.log_message(&message(), LogLevel::Debug);
    }
}

#[inline]
fn start_debug_log(ctx: &ExecutionContext, message: impl FnOnce() -> String) -> Option<LogMessage> {
    logs_at(ctx, LogLevel::Debug).then(|| LogMessage::new(&message(), LogLevel::Debug, None))
}

#[inline]
fn finish_debug_log(ctx: &mut ExecutionContext, log: &mut Option<LogMessage>) {
    if let Some(mut log) = log.take() {
        log.end();
        ctx.log(log);
    }
}

fn push_execution_target(
    targets: &mut Vec<ExecutionTarget>,
    node: Arc<InternalNode>,
    through_pin: Arc<InternalPin>,
) {
    if let Some(target) = targets
        .iter_mut()
        .find(|target| Arc::ptr_eq(&target.node, &node))
    {
        target.through_pins.push(through_pin);
        return;
    }

    targets.push(ExecutionTarget {
        node,
        through_pins: vec![through_pin],
        parked: None,
    });
}

fn visit_execution_connection(
    pin: Arc<InternalPin>,
    targets: &mut Vec<ExecutionTarget>,
    visited: &mut InlineVisitedPins<16>,
    relay_stack: &mut Vec<Weak<InternalPin>>,
) {
    if !visited.insert(&pin) {
        return;
    }

    if let Some(node) = pin.node().and_then(Weak::upgrade) {
        push_execution_target(targets, node, pin);
    } else {
        relay_stack.extend(pin.connected_to().iter().cloned());
    }
}

/// The common case has one active execution output and direct connections. It needs only
/// the returned target vectors; relay traversal and cycle tracking stay allocation-free for
/// short chains.
pub(crate) fn targets_for_single_exec_output(pin: &Arc<InternalPin>) -> Vec<ExecutionTarget> {
    let connections = pin.connected_to();
    let mut targets = Vec::with_capacity(connections.len());
    let mut visited = InlineVisitedPins::<16>::new();
    let mut relay_stack = Vec::new();

    for connection in connections {
        if let Some(pin) = connection.upgrade() {
            visit_execution_connection(pin, &mut targets, &mut visited, &mut relay_stack);
        }
    }

    while let Some(connection) = relay_stack.pop() {
        if let Some(pin) = connection.upgrade() {
            visit_execution_connection(pin, &mut targets, &mut visited, &mut relay_stack);
        }
    }

    targets
}

/// Targets when several execution outputs fired: each output's connections are walked as a
/// stack, and targets are grouped by node in the order they are first reached.
pub(crate) fn targets_for_exec_outputs(outputs: &[Arc<InternalPin>]) -> Vec<ExecutionTarget> {
    // node_ptr -> (node_arc, pins_vec, seen_pin_ptrs)
    type ExecTargetGroups =
        AHashMap<usize, (Arc<InternalNode>, Vec<Arc<InternalPin>>, AHashSet<usize>)>;
    let mut groups: ExecTargetGroups = AHashMap::with_capacity(outputs.len().saturating_mul(2));
    let mut group_order: Vec<usize> = Vec::with_capacity(groups.len());
    let mut visited_pins: AHashSet<usize> = AHashSet::with_capacity(64);
    let mut stack: Vec<Weak<InternalPin>> = Vec::with_capacity(64);

    for pin in outputs {
        visited_pins.clear();
        stack.clear();
        stack.extend(pin.connected_to().iter().cloned());

        while let Some(next_weak) = stack.pop() {
            let Some(pin_arc) = next_weak.upgrade() else {
                continue;
            };
            let pkey = ptr_key(&pin_arc);
            if !visited_pins.insert(pkey) {
                continue;
            }

            if let Some(node_w) = pin_arc.node() {
                if let Some(parent) = node_w.upgrade() {
                    let nkey = ptr_key(&parent);
                    let entry = groups.entry(nkey).or_insert_with(|| {
                        group_order.push(nkey);
                        (
                            parent.clone(),
                            Vec::with_capacity(2),
                            AHashSet::with_capacity(4),
                        )
                    });
                    if entry.2.insert(pkey) {
                        entry.1.push(pin_arc.clone());
                    }
                }
            } else {
                stack.extend(pin_arc.connected_to().iter().cloned());
            }
        }
    }

    let mut out = Vec::with_capacity(groups.len());
    for nkey in group_order {
        let Some((node, pins, _seen)) = groups.remove(&nkey) else {
            continue;
        };
        out.push(ExecutionTarget {
            node,
            through_pins: pins,
            parked: None,
        });
    }
    out
}

async fn exec_deps_from_map(
    ctx: &mut ExecutionContext,
    recursion_guard: &mut Option<AHashSet<String>>,
    dependencies: &AHashMap<String, Vec<Arc<InternalNode>>>,
) -> Result<(), InternalNodeError> {
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Phase {
        Enter,
        Exit,
    }

    let mut stack: Vec<(Arc<InternalNode>, Phase)> = Vec::new();
    if let Some(roots) = dependencies.get(ctx.node.node_id()) {
        stack.reserve(roots.len().saturating_mul(2));
        for dep in roots.iter() {
            stack.push((dep.clone(), Phase::Enter));
        }
    }

    let mut scheduled = InlineKeySet::<32>::new();
    let mut visiting = InlineKeySet::<32>::new();

    while let Some((n, phase)) = stack.pop() {
        let n_ptr = ptr_key(&n);

        match phase {
            Phase::Enter => {
                if scheduled.contains(n_ptr) {
                    continue;
                }
                if !visiting.insert(n_ptr) {
                    let message = "Cycle detected while resolving mapped dependencies".to_string();
                    ctx.log_message(&message, LogLevel::Error);
                    return Err(InternalNodeError::DependencyFailed(message));
                }
                stack.push((n.clone(), Phase::Exit));

                if let Some(children) = dependencies.get(n.node_id()) {
                    for c in children.iter() {
                        let c_ptr = ptr_key(c);
                        if scheduled.contains(c_ptr) {
                            continue;
                        }
                        stack.push((c.clone(), Phase::Enter));
                    }
                }
            }
            Phase::Exit => {
                visiting.remove(n_ptr);
                if scheduled.contains(n_ptr) {
                    continue;
                }

                if let Some(guard) = recursion_guard
                    && guard.contains(n.node_id())
                {
                    log_debug(ctx, || {
                        format!(
                            "Recursion detected for: {}, skipping execution",
                            n.node_id()
                        )
                    });
                    scheduled.insert(n_ptr);
                    continue;
                }

                let mut log_message = start_debug_log(ctx, || {
                    format!("Triggering mapped dependency: {}", n.node_name())
                });
                let mut sub = ctx.lend_sub_context(&n);
                sub.capture_debug_variables().await;
                let res = run_node_logic_only(sub.child(), recursion_guard).await;
                finish_debug_log(sub.parent(), &mut log_message);
                if res.is_err() {
                    sub.child().end_trace();
                }
                sub.finish();

                if let Err(err) = res {
                    let message = format!(
                        "Failed to trigger mapped dependency '{}': {}",
                        n.node_name(),
                        err.into_message()
                    );
                    ctx.log_message(&message, LogLevel::Error);
                    return Err(InternalNodeError::DependencyFailed(message));
                }

                scheduled.insert(n_ptr);
            }
        }
    }

    Ok(())
}

/// A node between the start and the end of its run: see [`begin_node`].
pub(crate) struct NodeStart {
    pub(crate) debug_log: Option<LogMessage>,
}

/// The part of a node's run before its logic. `None` when the recursion guard holds the
/// node, which then counts as run without running.
async fn begin_node(
    ctx: &mut ExecutionContext,
    recursion_guard: &mut Option<AHashSet<String>>,
) -> flow_like_types::Result<Option<NodeStart>, InternalNodeError> {
    // Check for cancellation before starting
    if ctx.is_cancelled() {
        ctx.log_message("Execution cancelled before node started", LogLevel::Warn);
        ctx.set_state(NodeState::Error).await;
        return Err(InternalNodeError::ExecutionFailed("Cancelled".to_string()));
    }

    ensure_node_execution(ctx).await?;

    ctx.set_state(NodeState::Running).await;
    let node = ctx.node.clone();

    // A previous failure activated this pin; it must not leak into a later successful run.
    // Looked up directly: most nodes have no such pin, and a failed lookup allocates an error.
    if let Some(&offset) = node
        .lookup
        .by_name
        .get("auto_handle_error")
        .and_then(|offsets| offsets.first())
    {
        let _ = ctx
            .deactivate_exec_pin_ref(&node.pins[offset as usize])
            .await;
    }

    if recursion_guard.is_none() {
        *recursion_guard = Some(guard_set());
    }
    if let Some(guard) = recursion_guard {
        if guard.contains(node.node_id()) {
            log_debug(ctx, || {
                format!("Recursion detected for: {}", node.node_id())
            });
            ctx.end_trace();
            return Ok(None);
        }
        guard.insert(node.node_id().to_string());
    }

    let debug_log = start_debug_log(ctx, || {
        format!(
            "Starting Node Execution: {} [{}]",
            node.node_name(),
            node.node_id()
        )
    });

    ctx.increment_nodes_executed();
    Ok(Some(NodeStart { debug_log }))
}

/// The part of a node's run after its logic, which ended with `result`.
pub(crate) async fn end_node(
    ctx: &mut ExecutionContext,
    start: NodeStart,
    result: flow_like_types::Result<()>,
) -> flow_like_types::Result<(), InternalNodeError> {
    let mut log_message = start.debug_log;

    // Check for cancellation after node execution
    if ctx.is_cancelled() {
        ctx.log_message("Execution cancelled after node completed", LogLevel::Warn);
        finish_debug_log(ctx, &mut log_message);
        ctx.end_trace();
        ctx.set_state(NodeState::Error).await;
        return Err(InternalNodeError::ExecutionFailed("Cancelled".to_string()));
    }

    if let Err(e) = result {
        let err_string = format!("{:?}", e);
        ctx.log_message(
            &format!("Failed to execute node: {}", err_string),
            LogLevel::Error,
        );
        finish_debug_log(ctx, &mut log_message);
        ctx.end_trace();
        ctx.set_state(NodeState::Error).await;
        return Err(InternalNodeError::ExecutionFailed(err_string));
    }

    ctx.set_state(NodeState::Success).await;
    finish_debug_log(ctx, &mut log_message);
    ctx.end_trace();
    Ok(())
}

/// Runs the node of `ctx`. A driving node that parks (see [`ExecutionContext::drive_frames`])
/// leaves its run open: `ctx.parked_drive` holds it, and [`end_node`] ends it later.
async fn run_node_logic_only(
    ctx: &mut ExecutionContext,
    recursion_guard: &mut Option<AHashSet<String>>,
) -> flow_like_types::Result<(), InternalNodeError> {
    let Some(start) = begin_node(ctx, recursion_guard).await? else {
        return Ok(());
    };
    let node = ctx.node.clone();
    let inlined = ctx
        .plan
        .clone()
        .and_then(|plan| try_inline(ctx, &plan, &node));
    let result = match inlined {
        Some(logs) => {
            ctx.push_logs(logs);
            Ok(())
        }
        None => node.logic.run(ctx).await,
    };
    if result.is_ok()
        && let Some(parked) = ctx.parked_drive.0.as_mut()
    {
        parked.start = Some(start);
        return Ok(());
    }
    end_node(ctx, start, result).await
}

/// Whether inline ops may stand in for sub contexts of `context`: no debug trace, no
/// streamed node states, no byte scope to promote into, not cancelled.
fn inline_allowed(context: &ExecutionContext) -> bool {
    context.log_level > LogLevel::Debug
        && !context.stream_state
        && !context.has_byte_scope()
        && !context.is_cancelled()
}

fn inline_io<'a>(
    context: &'a mut ExecutionContext,
    plan: &'a RunPlan,
    node: &'a InternalNode,
) -> InlineIo<'a> {
    let scope = context.inline_scope();
    let variables = plan.inline_variables(&context.variables, context.local_variables.as_deref());
    InlineIo::new(
        node,
        context.context_pin_overrides.as_mut(),
        variables,
        scope,
    )
}

/// Runs `node`'s inline op against `context`'s pins: the lines it logged, or `None` when it
/// has to run through its logic.
fn try_inline(
    context: &mut ExecutionContext,
    plan: &RunPlan,
    node: &InternalNode,
) -> Option<Vec<LogMessage>> {
    let op = plan.plan_node(node)?.inline.clone()?;
    if !inline_allowed(context) {
        return None;
    }
    let mut io = inline_io(context, plan, node);
    match op.run(&mut io) {
        Inline::Done => Some(node_logs(&mut io.take_logs(), &node.meta.id)),
        Inline::Fallback => None,
    }
}

/// Runs pure `node` through its inline op in place of a sub context of `context`. `false`
/// when it has to run through its logic.
fn run_inline(
    context: &mut ExecutionContext,
    plan: &RunPlan,
    node: &Arc<InternalNode>,
    at: &mut VisitTime,
) -> bool {
    let Some(logs) = try_inline(context, plan, node) else {
        return false;
    };
    context.increment_nodes_executed();
    context.record_node(&node.meta.id, logs, at);
    true
}

/// Runs `node`'s activation, its pure program and then the node, through inline ops in
/// `context`'s scope, and records it the way merging the node's sub context would: the
/// node's trace first, then its pure parents'. `false` when a node needs its logic.
fn activate_planned(
    context: &mut ExecutionContext,
    plan: &RunPlan,
    planned: &PlanNode,
    node: &InternalNode,
) -> bool {
    if !planned.inline_activation || !inline_allowed(context) {
        return false;
    }
    let mut io = inline_io(context, plan, node);
    if !plan.run_activation(planned, node, &mut io) {
        return false;
    }
    let logs = io.take_logs();
    record_activation(context, plan, planned, node, logs);
    true
}

/// Records an activation of `node` as merging its sub context would: the node's trace first,
/// then its pure parents'.
fn record_activation(
    context: &mut ExecutionContext,
    plan: &RunPlan,
    planned: &PlanNode,
    node: &InternalNode,
    mut logs: Vec<(Arc<str>, LogMessage)>,
) {
    let mut at = VisitTime::default();
    context.record_node(&node.meta.id, node_logs(&mut logs, &node.meta.id), &mut at);
    for &parent in planned.pure_program.iter() {
        let parent = &plan.node(parent).meta.id;
        context.record_node(parent, node_logs(&mut logs, parent), &mut at);
    }
    context.add_nodes_executed(planned.pure_program.len() as u64 + 1);
}

/// The update `node` and the variable write after it as one fused update (see
/// [`RunPlan::run_fused`]), recorded as a successor walk records the two activations. The
/// write joins `seen`, as the walk would have taken it in next. `None` when the two have to
/// run apart, among others when the walk has already seen the write and would skip it.
fn activate_fused(
    context: &mut ExecutionContext,
    plan: &RunPlan,
    planned: &PlanNode,
    node: &InternalNode,
    seen: &mut InlineKeySet<32>,
) -> Option<Vec<ExecutionTarget>> {
    let fused = planned.fused.as_ref()?;
    let write = plan.node(fused.write);
    let write_key = Arc::as_ptr(write) as usize;
    let write_planned = plan.plan_node(write)?;
    if seen.contains(write_key) || !inline_allowed(context) {
        return None;
    }
    let mut io = inline_io(context, plan, node);
    if !plan.run_fused(planned, node, &mut io) {
        return None;
    }
    let logs = io.take_logs();
    record_activation(context, plan, planned, node, logs);
    record_activation(context, plan, write_planned, write, Vec::new());
    seen.insert(write_key);
    Some(plan.exec_targets(write_planned, context.context_pin_overrides.as_ref()))
}

/// The activation of `target` in a trigger's successor walk, on inline ops alone. Returns
/// the successors, or `None` for the generic activation.
fn activate_inline(
    context: &mut ExecutionContext,
    target: &ExecutionTarget,
    seen: &mut InlineKeySet<32>,
) -> Option<Vec<ExecutionTarget>> {
    let plan = context.plan.clone()?;
    let planned = plan.plan_node(&target.node)?;
    if let Some(successors) = activate_fused(context, &plan, planned, &target.node, seen) {
        return Some(successors);
    }
    activate_planned(context, &plan, planned, &target.node)
        .then(|| plan.exec_targets(planned, context.context_pin_overrides.as_ref()))
}

/// The entry activation of [`InternalNode::trigger_child`] on inline ops alone, recorded in
/// `context` itself, which is what the child context would have merged back. `None` when
/// the node needs a child: no inline activation, or a node of it already in `guard`.
pub(crate) fn activate_child_inline(
    context: &mut ExecutionContext,
    node: &InternalNode,
    guard: Option<&AHashSet<String>>,
    seen: &mut InlineKeySet<32>,
) -> Option<Vec<ExecutionTarget>> {
    let plan = context.plan.clone()?;
    let planned = plan.plan_node(node)?;
    if let Some(guard) = guard
        && (guard.contains(node.node_id())
            || planned
                .pure_program
                .iter()
                .any(|&parent| guard.contains(plan.node(parent).node_id())))
    {
        return None;
    }
    if let Some(successors) = activate_fused(context, &plan, planned, node, seen) {
        return Some(successors);
    }
    activate_planned(context, &plan, planned, node)
        .then(|| plan.exec_targets(planned, context.context_pin_overrides.as_ref()))
}

async fn ensure_node_execution(
    context: &mut ExecutionContext,
) -> flow_like_types::Result<(), InternalNodeError> {
    if let Err(error) = context
        .execution_environment()
        .ensure_node_execution(context.node.node_name(), context.node.only_offline)
    {
        let message = error.to_string();
        context.log_message(&message, LogLevel::Error);
        context.set_state(NodeState::Error).await;
        return Err(InternalNodeError::ExecutionFailed(message));
    }
    Ok(())
}

/// Pure nodes feeding `node`'s data inputs, following relay pins, deduplicated in first-seen
/// order. The graph is immutable once a run is built, so this is computed once per node.
/// A graph the pure-dependency walk can run over: the run's nodes, or a plan's node indices.
pub(crate) trait PureGraph {
    type Node: Clone;
    fn key(&self, node: &Self::Node) -> usize;
    fn for_each_pure_parent(&self, node: &Self::Node, visit: impl FnMut(Self::Node));
}

pub(crate) enum PureStep<N> {
    Run(N),
    Cycle,
}

/// The order in which a node's pure dependencies run: depth first, every node after its own
/// pure parents and at most once. The interpreter and the execution plan both use this walk,
/// so they schedule pure nodes identically, including how far a cycle lets them get.
pub(crate) struct PureWalk<N> {
    stack: Vec<(N, bool)>,
    scheduled: InlineKeySet<32>,
    visiting: InlineKeySet<32>,
}

impl<N: Clone> PureWalk<N> {
    pub(crate) fn new(roots: impl IntoIterator<Item = N>) -> Self {
        let stack: Vec<(N, bool)> = roots.into_iter().map(|root| (root, false)).collect();
        Self {
            stack,
            scheduled: InlineKeySet::new(),
            visiting: InlineKeySet::new(),
        }
    }

    pub(crate) fn next<G: PureGraph<Node = N>>(&mut self, graph: &G) -> Option<PureStep<N>> {
        while let Some((node, exiting)) = self.stack.pop() {
            let key = graph.key(&node);
            if exiting {
                self.visiting.remove(key);
                if self.scheduled.insert(key) {
                    return Some(PureStep::Run(node));
                }
                continue;
            }
            if self.scheduled.contains(key) {
                continue;
            }
            if !self.visiting.insert(key) {
                return Some(PureStep::Cycle);
            }
            self.stack.push((node.clone(), true));
            let scheduled = &self.scheduled;
            let stack = &mut self.stack;
            graph.for_each_pure_parent(&node, |parent| {
                if !scheduled.contains(graph.key(&parent)) {
                    stack.push((parent, false));
                }
            });
        }
        None
    }
}

/// The pure nodes an activation runs before its node: planned, or walked from the graph.
/// Lives on the stack for one dependency walk, so boxing the walk would only add an
/// allocation to the interpreter path.
#[allow(clippy::large_enum_variant)]
enum PureSchedule<'a> {
    Planned {
        plan: &'a RunPlan,
        program: std::slice::Iter<'a, u32>,
        cycle: bool,
    },
    Walk(PureWalk<Arc<InternalNode>>),
}

impl<'a> PureSchedule<'a> {
    /// `None` when `node` has no pure parents.
    fn of(node: &Arc<InternalNode>, plan: Option<&'a RunPlan>) -> Option<Self> {
        if let Some(plan) = plan
            && let Some(planned) = plan.plan_node(node)
        {
            let empty = planned.pure_program.is_empty() && !planned.pure_cycle;
            return (!empty).then(|| Self::Planned {
                plan,
                program: planned.pure_program.iter(),
                cycle: planned.pure_cycle,
            });
        }
        let roots = node.pure_parents();
        (!roots.is_empty())
            .then(|| Self::Walk(PureWalk::new(roots.iter().filter_map(Weak::upgrade))))
    }

    fn next(&mut self) -> Option<PureStep<Arc<InternalNode>>> {
        match self {
            Self::Planned {
                plan,
                program,
                cycle,
            } => match program.next() {
                Some(&node) => Some(PureStep::Run(plan.node(node).clone())),
                None => std::mem::take(cycle).then_some(PureStep::Cycle),
            },
            Self::Walk(walk) => walk.next(&RunPureGraph),
        }
    }
}

struct RunPureGraph;

impl PureGraph for RunPureGraph {
    type Node = Arc<InternalNode>;

    fn key(&self, node: &Arc<InternalNode>) -> usize {
        ptr_key(node)
    }

    fn for_each_pure_parent(
        &self,
        node: &Arc<InternalNode>,
        mut visit: impl FnMut(Arc<InternalNode>),
    ) {
        for parent in node.pure_parents() {
            if let Some(parent) = parent.upgrade() {
                visit(parent);
            }
        }
    }
}

/// The pure nodes `node`'s activation runs, in the interpreter's order, and whether a
/// cycle stops the walk after them.
pub(crate) fn pure_schedule(node: &Arc<InternalNode>) -> (Vec<Arc<InternalNode>>, bool) {
    let mut walk = PureWalk::new(node.pure_parents().iter().filter_map(Weak::upgrade));
    let mut scheduled = Vec::new();
    while let Some(step) = walk.next(&RunPureGraph) {
        match step {
            PureStep::Run(node) => scheduled.push(node),
            PureStep::Cycle => return (scheduled, true),
        }
    }
    (scheduled, false)
}

fn collect_pure_parents(node: &InternalNode) -> Box<[Weak<InternalNode>]> {
    let mut result: Vec<Arc<InternalNode>> = Vec::new();

    for pin in node.pins.iter() {
        if pin.pin_type != PinType::Input || pin.data_type == VariableType::Execution {
            continue;
        }
        pin_pure_parents(pin, &mut result);
    }

    if result.len() > 1 {
        let mut seen = InlineKeySet::<16>::new();
        result.retain(|n| seen.insert(ptr_key(n)));
    }

    result.iter().map(Arc::downgrade).collect()
}

/// Pure nodes feeding `pin`, following relay pins, pushed in first-seen order.
fn pin_pure_parents(pin: &InternalPin, result: &mut Vec<Arc<InternalNode>>) {
    let mut visited_pins = InlineKeySet::<16>::new();
    let mut stack: Vec<Weak<InternalPin>> = pin.depends_on().to_vec();

    while let Some(dep_weak) = stack.pop() {
        let Some(dep_arc) = dep_weak.upgrade() else {
            continue;
        };
        if !visited_pins.insert(ptr_key(&dep_arc)) {
            continue;
        }

        if let Some(node_weak) = dep_arc.node() {
            if let Some(parent) = node_weak.upgrade()
                && parent.is_pure_cached()
            {
                result.push(parent);
            }
        } else {
            stack.extend(dep_arc.depends_on().iter().cloned());
        }
    }
}

/// Cached immutable metadata from Node to avoid locking
#[derive(Clone)]
pub struct NodeMeta {
    pub id: Arc<str>,
    pub name: Arc<str>,
    pub is_pure: bool,
    /// Whether this node may be selected as the root of an `InternalRun`.
    /// Template-backed function-layer internals set this to false unless the
    /// node is an explicit start node.
    pub can_seed_run: bool,
    /// Nearest owning Function layer for template-backed nodes.
    pub function_layer_id: Option<Arc<str>>,
}

impl NodeMeta {
    pub fn from_node(node: &Node) -> Self {
        Self {
            id: Arc::from(node.id.as_str()),
            name: Arc::from(node.name.as_str()),
            is_pure: node.is_pure(),
            // `Node` alone does not carry function-body ownership. Callers
            // assembling an InternalNode outside a compiled template retain
            // the historical direct-execution behavior.
            can_seed_run: true,
            function_layer_id: None,
        }
    }
}

/// Per-node pin lookup tables. Offsets index the node's local pin slice, so a
/// run template can build these once and share them across every run.
#[derive(Default)]
pub struct NodePinLookup {
    pub by_id: AHashMap<String, u16>,
    pub by_name: AHashMap<String, Vec<u16>>,
}

impl NodePinLookup {
    pub fn from_pins(pins: &[Arc<InternalPin>]) -> Self {
        let mut lookup = NodePinLookup {
            by_id: AHashMap::with_capacity(pins.len()),
            by_name: AHashMap::with_capacity(pins.len()),
        };
        for (offset, pin) in pins.iter().enumerate() {
            lookup.by_id.insert(pin.id.to_string(), offset as u16);
            lookup
                .by_name
                .entry(pin.name.to_string())
                .or_default()
                .push(offset as u16);
        }
        lookup
    }
}

pub struct InternalNode {
    pub node: Arc<Mutex<Node>>,
    /// Cached immutable metadata - no lock needed for access
    pub meta: NodeMeta,
    /// Local pin order matches the lookup offsets (sorted by pin index, then id).
    pub pins: Box<[Arc<InternalPin>]>,
    pub logic: Arc<dyn NodeLogic>,
    only_offline: bool,
    pub exec_calls: AtomicU64,
    lookup: Arc<NodePinLookup>,
    pure_parents: OnceLock<Box<[Weak<InternalNode>]>>,
    /// Index of this node in its template and execution plan; `NONE_IDX` outside a template.
    plan_index: u32,
}

impl InternalNode {
    pub fn new(
        node: Node,
        pins: AHashMap<String, Arc<InternalPin>>,
        logic: Arc<dyn NodeLogic>,
        _name_cache: AHashMap<String, Vec<Arc<InternalPin>>>,
    ) -> Self {
        let meta = NodeMeta::from_node(&node);
        let only_offline = logic.get_node().only_offline;
        let mut local: Vec<Arc<InternalPin>> = pins.into_values().collect();
        local.sort_by(|a, b| a.index.cmp(&b.index).then_with(|| a.id.cmp(&b.id)));
        let lookup = Arc::new(NodePinLookup::from_pins(&local));

        InternalNode {
            node: Arc::new(Mutex::new(node)),
            meta,
            pins: local.into_boxed_slice(),
            logic,
            only_offline,
            lookup,
            exec_calls: AtomicU64::new(0),
            pure_parents: OnceLock::new(),
            plan_index: NONE_IDX,
        }
    }

    /// Assemble a node from template parts: everything except the per-run pin
    /// instances is shared across runs.
    pub fn from_parts(
        node: Arc<Mutex<Node>>,
        meta: NodeMeta,
        pins: Box<[Arc<InternalPin>]>,
        lookup: Arc<NodePinLookup>,
        logic: Arc<dyn NodeLogic>,
    ) -> Self {
        let only_offline = logic.get_node().only_offline;
        Self::from_trusted_parts(node, meta, pins, lookup, logic, only_offline, NONE_IDX)
    }

    /// Reuse the catalog restriction already resolved by a compiled template.
    pub(crate) fn from_trusted_parts(
        node: Arc<Mutex<Node>>,
        meta: NodeMeta,
        pins: Box<[Arc<InternalPin>]>,
        lookup: Arc<NodePinLookup>,
        logic: Arc<dyn NodeLogic>,
        only_offline: bool,
        plan_index: u32,
    ) -> Self {
        InternalNode {
            node,
            meta,
            pins,
            logic,
            only_offline,
            lookup,
            exec_calls: AtomicU64::new(0),
            pure_parents: OnceLock::new(),
            plan_index,
        }
    }

    #[inline]
    pub(crate) fn plan_index(&self) -> Option<u32> {
        (self.plan_index != NONE_IDX).then_some(self.plan_index)
    }

    #[inline]
    pub(crate) fn pure_parents(&self) -> &[Weak<InternalNode>] {
        self.pure_parents.get_or_init(|| collect_pure_parents(self))
    }

    /// Get cached node ID without locking
    #[inline]
    pub fn node_id(&self) -> &str {
        self.meta.id.as_ref()
    }

    /// Clone the cached node ID without allocating.
    #[inline]
    pub fn shared_node_id(&self) -> Arc<str> {
        self.meta.id.clone()
    }

    /// Get cached node name without locking
    #[inline]
    pub fn node_name(&self) -> &str {
        &self.meta.name
    }

    /// Get cached is_pure without locking
    #[inline]
    pub fn is_pure_cached(&self) -> bool {
        self.meta.is_pure
    }

    /// Whether this node may be used as a run's root entry.
    #[inline]
    pub fn can_seed_run(&self) -> bool {
        self.meta.can_seed_run
    }

    /// Nearest Function layer that owns this node, if any.
    #[inline]
    pub fn function_layer_id(&self) -> Option<&str> {
        self.meta.function_layer_id.as_deref()
    }

    /// Retained for source compatibility; the immutable cache is populated eagerly by `new`.
    #[inline]
    pub async fn ensure_cache(&self, _name: &str) {}

    pub async fn get_pin_by_name(&self, name: &str) -> flow_like_types::Result<Arc<InternalPin>> {
        self.lookup
            .by_name
            .get(name)
            .and_then(|offsets| offsets.first())
            .map(|&offset| self.pins[offset as usize].clone())
            .ok_or_else(|| flow_like_types::anyhow!("Pin {} not found", name))
    }

    pub async fn get_pins_by_name(
        &self,
        name: &str,
    ) -> flow_like_types::Result<Vec<Arc<InternalPin>>> {
        self.lookup
            .by_name
            .get(name)
            .map(|offsets| {
                offsets
                    .iter()
                    .map(|&offset| self.pins[offset as usize].clone())
                    .collect()
            })
            .ok_or_else(|| flow_like_types::anyhow!("Pin {} not found", name))
    }

    pub fn get_pin_by_id(&self, id: &str) -> flow_like_types::Result<Arc<InternalPin>> {
        self.lookup
            .by_id
            .get(id)
            .map(|&offset| self.pins[offset as usize].clone())
            .ok_or_else(|| flow_like_types::anyhow!("Pin {} not found", id))
    }

    pub async fn orphaned(&self) -> bool {
        for pin in self.pins.iter() {
            // No lock needed - direct access to immutable fields
            if pin.pin_type != PinType::Input {
                continue;
            }

            if pin.depends_on().is_empty() && pin.default_value.is_none() {
                return true;
            }
        }

        false
    }

    pub async fn is_ready(&self) -> flow_like_types::Result<bool> {
        for pin in self.pins.iter() {
            // Direct access to immutable fields - no lock needed
            let pin_type = &pin.pin_type;
            let data_type = &pin.data_type;

            if *pin_type != PinType::Input {
                continue;
            }

            let has_default = pin.has_default;
            let deps = pin.depends_on();

            if deps.is_empty() && !has_default {
                return Ok(false);
            }

            // execution pins can have multiple inputs for different paths leading to it. We only need to make sure that one of them is valid!
            let is_execution = *data_type == VariableType::Execution;
            let mut execution_valid = false;

            for depends_on_pin in deps {
                let depends_on_pin = depends_on_pin
                    .upgrade()
                    .ok_or_else(|| flow_like_types::anyhow!("Failed to lock Pin"))?;

                // Only value access needs locking
                let has_value = depends_on_pin.holds_value();

                // non execution pins need all inputs to be valid
                if !has_value && !is_execution {
                    return Ok(false);
                }

                if has_value {
                    execution_valid = true;
                }
            }

            if is_execution && !execution_valid {
                return Ok(false);
            }
        }

        Ok(true)
    }

    pub async fn get_connected(&self) -> flow_like_types::Result<Vec<Arc<InternalNode>>> {
        let mut connected = Vec::with_capacity(self.pins.len());
        let mut seen_nodes: AHashSet<usize> = AHashSet::new();
        let mut visited_pins: AHashSet<usize> = AHashSet::new();
        let mut stack: Vec<Weak<InternalPin>> = Vec::new();

        for pin in self.pins.iter() {
            // Direct access to immutable fields - no lock needed
            if pin.pin_type != PinType::Output {
                continue;
            }

            let conn = pin.connected_to();
            let cap = conn.len();
            visited_pins.clear();
            stack.clear();
            if stack.capacity() < cap {
                stack.reserve(cap - stack.capacity());
            }
            stack.extend(conn.iter().cloned());

            while let Some(next_weak) = stack.pop() {
                let pin_arc = next_weak
                    .upgrade()
                    .ok_or_else(|| flow_like_types::anyhow!("Failed to lock Pin"))?;

                let pin_key = Arc::as_ptr(&pin_arc) as usize;
                if !visited_pins.insert(pin_key) {
                    continue;
                }

                // Direct access - no lock needed
                if let Some(node_weak) = pin_arc.node() {
                    if let Some(parent) = node_weak.upgrade() {
                        let node_key = Arc::as_ptr(&parent) as usize;
                        if seen_nodes.insert(node_key) {
                            connected.push(parent);
                        }
                    }
                } else {
                    stack.extend(pin_arc.connected_to().iter().cloned());
                }
            }
        }

        Ok(connected)
    }

    pub async fn get_connected_exec(
        &self,
        filter_valid: bool,
        context: &ExecutionContext,
    ) -> flow_like_types::Result<Vec<ExecutionTarget>> {
        if filter_valid
            && let Some(plan) = &context.plan
            && let Some(planned) = plan.plan_node(self)
        {
            return Ok(plan.exec_targets(planned, context.context_pin_overrides.as_ref()));
        }

        let mut first_active_output = None;
        let mut additional_active_outputs = Vec::new();

        for pin in self.pins.iter() {
            // Direct access to immutable fields - no lock needed
            if pin.pin_type != PinType::Output || pin.data_type != VariableType::Execution {
                continue;
            }

            if filter_valid {
                match evaluate_pin_value(pin.clone(), &context.context_pin_overrides).await {
                    Ok(Value::Bool(true)) => {}
                    _ => continue,
                }
            }

            if first_active_output.is_none() {
                first_active_output = Some(pin.clone());
            } else {
                additional_active_outputs.push(pin.clone());
            }
        }

        let Some(first_active_output) = first_active_output else {
            return Ok(Vec::new());
        };

        if additional_active_outputs.is_empty() {
            return Ok(targets_for_single_exec_output(&first_active_output));
        }

        additional_active_outputs.insert(0, first_active_output);
        Ok(targets_for_exec_outputs(&additional_active_outputs))
    }

    /// Nodes wired to this node's `auto_handle_error` pin.
    ///
    /// That pin only exists once the node is opted into error handling, so an absent,
    /// inactive or mistyped pin means "no handler configured" and yields an empty list.
    /// `Err` is reserved for a pin that exists but cannot be read.
    pub async fn get_error_handled_nodes(
        &self,
        context: &ExecutionContext,
    ) -> flow_like_types::Result<Vec<Arc<InternalNode>>> {
        let Ok(pin) = self.get_pin_by_name("auto_handle_error").await else {
            return Ok(Vec::new());
        };

        // Direct access to immutable fields - no lock needed
        if pin.pin_type != PinType::Output || pin.data_type != VariableType::Execution {
            return Ok(Vec::new());
        }

        let active = evaluate_pin_value(pin.clone(), &context.context_pin_overrides).await?;
        if !matches!(active, Value::Bool(true)) {
            return Ok(Vec::new());
        }

        let conn = pin.connected_to();
        let cap = conn.len();
        let mut connected = Vec::with_capacity(cap);
        let mut seen_nodes: AHashSet<usize> = AHashSet::with_capacity(cap.saturating_mul(2));
        let mut visited_pins: AHashSet<usize> = AHashSet::with_capacity(cap.saturating_mul(4));
        let mut stack: Vec<Weak<InternalPin>> = conn.to_vec();

        while let Some(next_weak) = stack.pop() {
            let pin_arc = next_weak
                .upgrade()
                .ok_or_else(|| flow_like_types::anyhow!("Failed to lock Pin"))?;

            let pin_key = Arc::as_ptr(&pin_arc) as usize;
            if !visited_pins.insert(pin_key) {
                continue;
            }

            // Direct access - no lock needed
            if let Some(node_weak) = pin_arc.node() {
                if let Some(parent) = node_weak.upgrade() {
                    let node_key = Arc::as_ptr(&parent) as usize;
                    if seen_nodes.insert(node_key) {
                        connected.push(parent);
                    }
                }
            } else {
                // relay through standalone pins
                stack.extend(pin_arc.connected_to().iter().cloned());
            }
        }

        Ok(connected)
    }

    pub async fn get_dependencies(&self) -> flow_like_types::Result<Vec<Arc<InternalNode>>> {
        let mut dependencies = Vec::with_capacity(self.pins.len());
        let mut seen_nodes: AHashSet<usize> = AHashSet::new();
        let mut visited_pins: AHashSet<usize> = AHashSet::new();
        let mut stack: Vec<Weak<InternalPin>> = Vec::new();

        for pin in self.pins.iter() {
            // Direct access to immutable fields - no lock needed
            if pin.pin_type != PinType::Input {
                continue;
            }

            let deps = pin.depends_on();
            let cap = deps.len();
            visited_pins.clear();
            stack.clear();
            if stack.capacity() < cap {
                stack.reserve(cap - stack.capacity());
            }
            stack.extend(deps.iter().cloned());

            while let Some(dep_weak) = stack.pop() {
                let dep_arc = dep_weak
                    .upgrade()
                    .ok_or_else(|| flow_like_types::anyhow!("Failed to lock Pin"))?;

                let pin_key = Arc::as_ptr(&dep_arc) as usize;
                if !visited_pins.insert(pin_key) {
                    continue;
                }

                // Direct access - no lock needed
                if let Some(node_weak) = dep_arc.node() {
                    if let Some(parent) = node_weak.upgrade() {
                        let node_key = Arc::as_ptr(&parent) as usize;
                        if seen_nodes.insert(node_key) {
                            dependencies.push(parent);
                        }
                    }
                } else {
                    stack.extend(dep_arc.depends_on().iter().cloned());
                }
            }
        }

        Ok(dependencies)
    }

    /// Use cached is_pure for performance
    pub async fn is_pure(&self) -> bool {
        self.meta.is_pure
    }

    pub async fn trigger_missing_dependencies(
        context: &mut ExecutionContext,
        recursion_guard: &mut Option<AHashSet<String>>,
        _with_successors: bool, // not used here
    ) -> bool {
        Self::resolve_missing_dependencies(context, recursion_guard)
            .await
            .is_ok()
    }

    /// Runs the pure nodes `pin` reads through again, so its next read sees their current
    /// inputs. A node's activation runs those of all its inputs once; a driving node that
    /// reads a pin again between its chains refreshes it first.
    pub async fn refresh_pin_dependencies(
        context: &mut ExecutionContext,
        pin: &InternalPin,
    ) -> flow_like_types::Result<()> {
        let mut roots = Vec::new();
        pin_pure_parents(pin, &mut roots);
        if roots.is_empty() {
            return Ok(());
        }
        let plan = context.plan.clone();
        let schedule = PureSchedule::Walk(PureWalk::new(roots));
        Self::run_pure_schedule(context, &mut None, plan.as_deref(), schedule)
            .await
            .map_err(|error| flow_like_types::anyhow!(error.into_message()))
    }

    async fn resolve_missing_dependencies(
        context: &mut ExecutionContext,
        recursion_guard: &mut Option<AHashSet<String>>,
    ) -> Result<(), InternalNodeError> {
        let node = context.node.clone();
        let plan = context.plan.clone();
        let Some(schedule) = PureSchedule::of(&node, plan.as_deref()) else {
            return Ok(());
        };
        Self::run_pure_schedule(context, recursion_guard, plan.as_deref(), schedule).await
    }

    /// Runs the pure nodes `schedule` gives, in its order: inline where the plan can, else
    /// in a lent child context. The first that fails ends the schedule.
    async fn run_pure_schedule(
        context: &mut ExecutionContext,
        recursion_guard: &mut Option<AHashSet<String>>,
        plan: Option<&RunPlan>,
        mut schedule: PureSchedule<'_>,
    ) -> Result<(), InternalNodeError> {
        let mut at = VisitTime::default();

        while let Some(step) = schedule.next() {
            let node_arc = match step {
                PureStep::Run(node) => node,
                PureStep::Cycle => {
                    let message = "Cycle detected while resolving dependencies".to_string();
                    context.log_message(&message, LogLevel::Error);
                    return Err(InternalNodeError::DependencyFailed(message));
                }
            };

            if let Some(guard) = recursion_guard
                && guard.contains(node_arc.node_id())
            {
                log_debug(context, || {
                    format!(
                        "Recursion detected for: {}, skipping execution",
                        node_arc.node_id()
                    )
                });
                continue;
            }

            if let Some(plan) = plan
                && run_inline(context, plan, &node_arc, &mut at)
            {
                recursion_guard
                    .get_or_insert_with(guard_set)
                    .insert(node_arc.node_id().to_string());
                continue;
            }

            // Execute dependency (no successors)
            let mut log_message = start_debug_log(context, || {
                format!("Triggering missing dependency: {}", node_arc.node_name())
            });
            let mut sub = context.lend_sub_context(&node_arc);
            sub.capture_debug_variables().await;
            let res = run_node_logic_only(sub.child(), recursion_guard).await;
            finish_debug_log(sub.parent(), &mut log_message);
            if res.is_err() {
                sub.child().end_trace();
            }
            sub.finish();
            at = VisitTime::default();

            if let Err(err) = res {
                let message = format!(
                    "Failed to trigger dependency '{}': {}",
                    node_arc.node_name(),
                    err.into_message()
                );
                context.log_message(&message, LogLevel::Error);
                return Err(InternalNodeError::DependencyFailed(message));
            }
        }

        Ok(())
    }

    /// Route a node failure into the board's `On Error` branch.
    ///
    /// `Ok(())` means the board handled it: the error branch and everything downstream of
    /// it ran to completion, so callers continue rather than unwinding, and the run is not
    /// marked failed. `Err` means nothing was wired to handle it (or the handler chain
    /// itself failed), and the error must keep propagating.
    ///
    /// The node stays in [`NodeState::Error`] either way — it did fail, and the editor
    /// should show that — so a caller cannot use the state to tell the two apart.
    pub async fn handle_error(
        context: &mut ExecutionContext,
        error: &str,
        recursion_guard: &mut Option<AHashSet<String>>,
    ) -> Result<(), InternalNodeError> {
        let _ = context.activate_exec_pin("auto_handle_error").await;
        let _ = context
            .set_pin_value("auto_handle_error_string", json!(error))
            .await;

        let connected = match context.node.get_error_handled_nodes(context).await {
            Ok(connected) => connected,
            Err(err) => {
                context.log_message(
                    &format!("Failed to read the error handling pin: {}", err),
                    LogLevel::Error,
                );
                return Err(InternalNodeError::ExecutionFailed(error.to_string()));
            }
        };

        if connected.is_empty() {
            let node = context.node.clone();
            log_debug(context, || {
                format!(
                    "No error handler wired to {}, propagating the error",
                    node.node_name()
                )
            });
            return Err(InternalNodeError::ExecutionFailed(error.to_string()));
        }

        // Iterate each error handler and walk its successors iteratively (DFS).
        for handler in connected {
            let mut sub = context.create_sub_context(&handler).await;

            // Use SAME recursion_guard here (parity with original)
            if let Err(error) =
                InternalNode::resolve_missing_dependencies(&mut sub, recursion_guard).await
            {
                let err_string = format!(
                    "Failed to trigger missing dependencies for error handler: {}",
                    error.into_message()
                );
                let _ = sub
                    .set_pin_value("auto_handle_error_string", json!(err_string.clone()))
                    .await;
                sub.end_trace();
                context.push_sub_context(&mut sub);
                return Err(InternalNodeError::ExecutionFailed(err_string));
            }

            // run handler node
            if let Err(e) = run_node_logic_only(&mut sub, recursion_guard).await {
                let err_string = e.into_message();
                let _ = sub
                    .set_pin_value("auto_handle_error_string", json!(err_string.clone()))
                    .await;
                sub.end_trace();
                context.push_sub_context(&mut sub);
                return Err(InternalNodeError::ExecutionFailed(err_string));
            }

            // walk successors of the error handler (still using the same guard)
            let mut stack: Vec<ExecutionTarget> =
                match handler.get_connected_exec(true, context).await {
                    Ok(v) => v,
                    Err(err) => {
                        let err_string = format!("{:?}", err);
                        let _ = sub
                            .set_pin_value("auto_handle_error_string", json!(err_string.clone()))
                            .await;
                        sub.end_trace();
                        context.push_sub_context(&mut sub);
                        return Err(InternalNodeError::ExecutionFailed(err_string));
                    }
                };

            let mut seen_exec_ptrs = InlineKeySet::<32>::new();

            while let Some(next) = stack.pop() {
                let key = Arc::as_ptr(&next.node) as usize;
                if !seen_exec_ptrs.insert(key) {
                    continue;
                }

                let mut sub2 = next.to_sub_context(context).await;

                if let Err(error) =
                    InternalNode::resolve_missing_dependencies(&mut sub2, recursion_guard).await
                {
                    let err_string = format!(
                        "Failed to trigger successor dependencies (error chain): {}",
                        error.into_message()
                    );
                    let _ = sub2
                        .set_pin_value("auto_handle_error_string", json!(err_string.clone()))
                        .await;
                    sub2.end_trace();
                    context.push_sub_context(&mut sub2);
                    let _ = sub
                        .set_pin_value("auto_handle_error_string", json!("error chain aborted"))
                        .await;
                    sub.end_trace();
                    context.push_sub_context(&mut sub);
                    return Err(InternalNodeError::ExecutionFailed(err_string));
                }

                if let Err(e) = run_node_logic_only(&mut sub2, recursion_guard).await {
                    let err_string = e.into_message();
                    let _ = sub2
                        .set_pin_value("auto_handle_error_string", json!(err_string.clone()))
                        .await;
                    sub2.end_trace();
                    context.push_sub_context(&mut sub2);
                    let _ = sub
                        .set_pin_value("auto_handle_error_string", json!("error chain aborted"))
                        .await;
                    sub.end_trace();
                    context.push_sub_context(&mut sub);
                    return Err(InternalNodeError::ExecutionFailed(err_string));
                }

                match next.node.get_connected_exec(true, context).await {
                    Ok(more) => {
                        for s in more {
                            stack.push(s);
                        }
                    }
                    Err(err) => {
                        let err_string = format!("{:?}", err);
                        let _ = sub2
                            .set_pin_value("auto_handle_error_string", json!(err_string.clone()))
                            .await;
                        sub2.end_trace();
                        context.push_sub_context(&mut sub2);
                        let _ = sub
                            .set_pin_value("auto_handle_error_string", json!("error chain aborted"))
                            .await;
                        sub.end_trace();
                        context.push_sub_context(&mut sub);
                        return Err(InternalNodeError::ExecutionFailed(err_string));
                    }
                }

                sub2.end_trace();
                context.push_sub_context(&mut sub2);
            }

            sub.end_trace();
            context.push_sub_context(&mut sub);
        }

        context.set_state(NodeState::Error).await;
        Ok(())
    }

    /// Runs `node` and the exec path it starts as a child of `context`, then merges the
    /// child's traces back: `create_sub_context`, `trigger` with a copy of
    /// `recursion_guard`, `end_trace` and `push_sub_context` in one call. The run-wide
    /// fields are lent instead of copied, and when the plan runs the node inline there is
    /// no child at all: its exec path is walked from `context` directly.
    pub async fn trigger_child(
        context: &mut ExecutionContext,
        node: &Arc<InternalNode>,
        recursion_guard: Option<&AHashSet<String>>,
    ) -> flow_like_types::Result<(), InternalNodeError> {
        let mut seen = InlineKeySet::<32>::new();
        if let Some(successors) = activate_child_inline(context, node, recursion_guard, &mut seen) {
            return Self::walk_successors(context, successors, seen, false).await;
        }
        let mut guard = recursion_guard.cloned();
        let mut sub = context.lend_sub_context(node);
        sub.capture_debug_variables().await;
        let run = Self::trigger(sub.child(), &mut guard, true).await;
        sub.child().end_trace();
        sub.finish();
        run
    }

    pub async fn trigger(
        context: &mut ExecutionContext,
        recursion_guard: &mut Option<AHashSet<String>>,
        with_successors: bool,
    ) -> flow_like_types::Result<(), InternalNodeError> {
        let triggered = Self::trigger_node(context, recursion_guard).await?;
        if with_successors
            && matches!(triggered, Triggered::Ran)
            && let Some(successors) = Self::successors_after(context, recursion_guard).await?
        {
            Self::walk_successors(context, successors, InlineKeySet::new(), false).await?;
        }
        Ok(())
    }

    /// `trigger` without the successor walk: the node's missing dependencies, then the node,
    /// with its error branch taking a failure.
    pub(crate) async fn trigger_node(
        context: &mut ExecutionContext,
        recursion_guard: &mut Option<AHashSet<String>>,
    ) -> flow_like_types::Result<Triggered, InternalNodeError> {
        if let Err(error) = Self::resolve_missing_dependencies(context, recursion_guard).await {
            let message = error.into_message();
            context.end_trace();
            return InternalNode::handle_error(context, &message, recursion_guard)
                .await
                .map(|()| Triggered::Handled)
                .map_err(|error| InternalNodeError::DependencyFailed(error.into_message()));
        }
        let run = run_node_logic_only(context, recursion_guard).await;
        if run.is_ok() && context.parked_drive.0.is_some() {
            return Ok(Triggered::Parked);
        }
        Self::after_run(context, run, recursion_guard).await
    }

    /// What `trigger` makes of how the node's run ended: a failure goes to its error branch.
    pub(crate) async fn after_run(
        context: &mut ExecutionContext,
        run: flow_like_types::Result<(), InternalNodeError>,
        recursion_guard: &mut Option<AHashSet<String>>,
    ) -> flow_like_types::Result<Triggered, InternalNodeError> {
        let Err(error) = run else {
            return Ok(Triggered::Ran);
        };
        let err_string = error.into_message();
        context.log_message(
            &format!("Failed to execute node: {}", err_string),
            LogLevel::Error,
        );
        InternalNode::handle_error(context, &err_string, recursion_guard)
            .await
            .map(|()| Triggered::Handled)
    }

    /// The targets of the exec outputs the node of `context` left active. `None` when they
    /// cannot be read and the node's error branch took that failure.
    pub(crate) async fn successors_after(
        context: &mut ExecutionContext,
        recursion_guard: &mut Option<AHashSet<String>>,
    ) -> flow_like_types::Result<Option<Vec<ExecutionTarget>>, InternalNodeError> {
        match context.node.get_connected_exec(true, context).await {
            Ok(nodes) => Ok(Some(nodes)),
            Err(err) => {
                let err_string = format!("{:?}", err);
                context.log_message(
                    &format!("Failed to get successors: {}", err_string),
                    LogLevel::Error,
                );
                InternalNode::handle_error(context, &err_string, recursion_guard)
                    .await
                    .map(|()| None)
            }
        }
    }

    /// Runs `successors` and what they start, depth first, each node once: `seen` holds the
    /// nodes this walk has already run. Every successor runs with a fresh recursion guard.
    async fn walk_successors(
        context: &mut ExecutionContext,
        successors: Vec<ExecutionTarget>,
        seen: InlineKeySet<32>,
        drive_frames: bool,
    ) -> flow_like_types::Result<(), InternalNodeError> {
        let mut walk = Walk::new(successors, seen);
        while let Some(next) = walk.next_target() {
            if let Some(parked) = Self::walk_node(context, &mut walk, next, drive_frames).await? {
                return Err(InternalNodeError::ExecutionFailed(format!(
                    "Node '{}' parked where no engine steps it",
                    parked.target.node.node_name()
                )));
            }
        }
        Ok(())
    }

    /// One unit of a successor walk: runs `next`, which [`Walk::next_target`] gave, in a
    /// child of `context`, and adds the targets it activates to the walk. A failure its error
    /// branch did not take ends the walk. With `drive_frames`, a driving node parks instead of
    /// driving to its end and comes back with its child context.
    pub(crate) async fn walk_node(
        context: &mut ExecutionContext,
        walk: &mut Walk,
        next: ExecutionTarget,
        drive_frames: bool,
    ) -> flow_like_types::Result<Option<ParkedNode>, InternalNodeError> {
        if let Some(successors) = activate_inline(context, &next, &mut walk.seen) {
            walk.stack.extend(successors);
            return Ok(None);
        }

        let mut sub = next.lend_sub_context(context);
        sub.child().drive_frames = drive_frames;
        sub.capture_debug_variables().await;
        let mut local_guard: Option<AHashSet<String>> = None;

        if let Err(error) = Self::resolve_missing_dependencies(sub.child(), &mut local_guard).await
        {
            let err_string = format!(
                "Failed to trigger dependencies of successor '{}': {}",
                next.node.node_name(),
                error.into_message()
            );
            let handled =
                InternalNode::handle_error(sub.child(), &err_string, &mut local_guard).await;
            sub.child().end_trace();
            sub.finish();
            return handled.map(|()| None);
        }

        let run = run_node_logic_only(sub.child(), &mut local_guard).await;
        if run.is_ok() && sub.child().parked_drive.0.is_some() {
            return Ok(Some(ParkedNode {
                target: next,
                context: sub.detach(),
                guard: local_guard,
            }));
        }
        Self::walk_node_ran(sub, walk, &next, run, local_guard)
            .await
            .map(|()| None)
    }

    /// The rest of `next`'s walk unit once its run ended with `run`.
    pub(crate) async fn walk_node_ran(
        mut sub: LentSubContext<'_>,
        walk: &mut Walk,
        next: &ExecutionTarget,
        run: flow_like_types::Result<(), InternalNodeError>,
        mut local_guard: Option<AHashSet<String>>,
    ) -> flow_like_types::Result<(), InternalNodeError> {
        let failure = match run {
            Err(error) => Some(error.into_message()),
            Ok(()) => match next.node.get_connected_exec(true, sub.parent()).await {
                Ok(more) => {
                    walk.stack.extend(more);
                    None
                }
                Err(err) => Some(format!("{:?}", err)),
            },
        };
        let handled = match failure {
            Some(err_string) => {
                InternalNode::handle_error(sub.child(), &err_string, &mut local_guard).await
            }
            None => Ok(()),
        };
        sub.child().end_trace();
        sub.finish();
        handled
    }

    pub async fn trigger_with_dependencies(
        context: &mut ExecutionContext,
        recursion_guard: &mut Option<AHashSet<String>>,
        with_successors: bool,
        dependencies: &AHashMap<String, Vec<Arc<InternalNode>>>,
    ) -> flow_like_types::Result<(), InternalNodeError> {
        ensure_node_execution(context).await?;
        context.set_state(NodeState::Running).await;

        let node = context.node.clone();

        if recursion_guard.is_none() {
            *recursion_guard = Some(guard_set());
        }
        if let Some(guard) = recursion_guard {
            if guard.contains(node.node_id()) {
                log_debug(context, || {
                    format!("Recursion detected for: {}", node.node_id())
                });
                context.end_trace();
                return Ok(());
            }
            guard.insert(node.node_id().to_string());
        }

        // 1) Execute precomputed dependencies iteratively (no recursion)
        if let Err(error) = exec_deps_from_map(context, recursion_guard, dependencies).await {
            let message = error.into_message();
            return InternalNode::handle_error(context, &message, recursion_guard)
                .await
                .map_err(|error| InternalNodeError::DependencyFailed(error.into_message()));
        }

        // 2) Run this node (no successors here)
        let logic = node.logic.clone();
        let mut log_message = start_debug_log(context, || {
            format!(
                "Starting Node Execution: {} [{}]",
                node.node_name(),
                node.node_id()
            )
        });
        context.increment_nodes_executed();
        let result = logic.run(context).await;

        if let Err(e) = result {
            let err_string = format!("{:?}", e);
            context.log_message(
                &format!("Failed to execute node: {}", err_string),
                LogLevel::Error,
            );
            finish_debug_log(context, &mut log_message);
            context.end_trace();
            context.set_state(NodeState::Error).await;
            return InternalNode::handle_error(context, &err_string, recursion_guard).await;
        }

        context.set_state(NodeState::Success).await;
        finish_debug_log(context, &mut log_message);
        context.end_trace();

        // 3) Walk successors iteratively (DFS), like your non-recursive `trigger`
        if with_successors {
            let successors = match context.node.get_connected_exec(true, context).await {
                Ok(nodes) => nodes,
                Err(err) => {
                    let err_string = format!("{:?}", err);
                    context.log_message(
                        &format!("Failed to get successors: {}", err_string.clone()),
                        LogLevel::Error,
                    );
                    return InternalNode::handle_error(context, &err_string, recursion_guard).await;
                }
            };

            let mut stack: Vec<ExecutionTarget> = Vec::with_capacity(successors.len());
            stack.extend(successors);

            let mut seen_exec_ptrs = InlineKeySet::<32>::new();

            while let Some(next) = stack.pop() {
                let key = Arc::as_ptr(&next.node) as usize;
                if !seen_exec_ptrs.insert(key) {
                    continue;
                }

                let mut sub = next.lend_sub_context(context);
                sub.capture_debug_variables().await;

                // Fresh recursion guard per successor to mirror original semantics
                let mut local_guard: Option<AHashSet<String>> = None;

                // Execute *its* mapped deps (fresh executed set semantics like before)
                if let Err(error) =
                    exec_deps_from_map(sub.child(), &mut local_guard, dependencies).await
                {
                    let err_string = format!(
                        "Failed to trigger mapped dependencies of successor '{}': {}",
                        next.node.node_name(),
                        error.into_message()
                    );
                    let handled =
                        InternalNode::handle_error(sub.child(), &err_string, &mut local_guard)
                            .await;
                    sub.child().end_trace();
                    sub.finish();
                    handled?;
                    continue;
                }

                // Run successor node
                if let Err(e) = run_node_logic_only(sub.child(), &mut local_guard).await {
                    let err_string = e.into_message();
                    let handled =
                        InternalNode::handle_error(sub.child(), &err_string, &mut local_guard)
                            .await;
                    sub.child().end_trace();
                    sub.finish();
                    handled?;
                    continue;
                }

                // Enqueue its successors (DFS)
                match next.node.get_connected_exec(true, sub.parent()).await {
                    Ok(more) => {
                        for s in more {
                            stack.push(s);
                        }
                    }
                    Err(err) => {
                        let err_string = format!("{:?}", err);
                        let handled =
                            InternalNode::handle_error(sub.child(), &err_string, &mut local_guard)
                                .await;
                        sub.child().end_trace();
                        sub.finish();
                        handled?;
                        continue;
                    }
                }

                sub.child().end_trace();
                sub.finish();
            }
        }

        Ok(())
    }
}
