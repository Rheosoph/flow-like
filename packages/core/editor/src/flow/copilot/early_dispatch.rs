//! Calls that start while the model still writes its reply. A call starts early only when it
//! reads and nothing else (a core read on [`CORE_READS`], or a bot tool whose spec neither
//! mutates nor asks), it is advertised, the turn is not a room turn, and every call the model
//! wrote before it started early too. It runs only when the host's gate clears it without asking;
//! a refusal the gate spends on it is its result. The provider's
//! finished call stays the authority: a call it confirms keeps its early result, one it revises
//! or never finishes loses it, and a round that is asked again loses its running calls.
//!
//! The same round warms the host: `prewarm` once a call's name arrives, `prewarm_call` once a
//! call that will not start early is complete. Every future here is polled beside the model
//! stream inside the turn's task, never spawned: the cost meter and the prompt-cache scope are
//! task-locals, and all of it is dropped with the round.

use super::super::run_recovery::{Speculation, scope_call, speculate};
use super::super::strict_arguments;
use super::round_cache::{CachedRead, CallKey, ResultCache};
use super::*;
use flow_like_model_provider::tool_call_assembler::{Completion, ReadyCall, ToolCallAssembler};
use futures::future::{BoxFuture, FutureExt, Shared};
use futures::stream::FuturesUnordered;
use rig::message::ToolCall;

/// Core tools that only read. Their approval metadata cannot tell: several global tools that
/// open views or store memory ask for no approval either.
const CORE_READS: [&str; 3] = ["list_apps", "describe_app_interface", MEMORY_SEARCH_TOOL];

pub(super) type Emit<'e> = Option<&'e (dyn Fn(String) + Send + Sync)>;

/// Whether a tool only reads, by the core list or its bot-tool spec.
pub(super) fn reads_only(name: &str) -> bool {
    CORE_READS.contains(&name)
        || flow_like_bot_tools::spec(name).is_some_and(|spec| {
            !spec.mutating
                && spec.approval == flow_like_bot_tools::Approval::None
                && spec.approval_args.is_empty()
        })
}

/// Whether a call may start before the model finished its reply.
pub(super) fn runs_early(name: &str, arguments: &Value) -> bool {
    reads_only(name) && !call_refs::has_references(arguments)
}

/// Whether a call leaves everything outside the turn as it was, so what the turn read before it
/// stays current.
pub(super) fn changes_nothing(name: &str) -> bool {
    reads_only(name)
        || is_public_web_tool(name)
        || matches!(
            name,
            UPDATE_WORK_PLAN_TOOL
                | RESEARCH_AGENT_TOOL
                | IMAGE_VIEW_TOOL
                | UI_PATTERNS_TOOL
                | super::tool_output_store::READ_TOOL_OUTPUT_TOOL
        )
}

/// Runs reads outside their round: early calls and the turn's prefetch.
#[derive(Clone)]
pub(super) struct EarlyRunner {
    bridge: Arc<dyn PlatformToolBridge>,
    memory: Option<Arc<AssistantMemory>>,
    web_session: Arc<WebResearchSession>,
    web_access: WebAccess,
}

impl EarlyRunner {
    pub(super) fn new(
        bridge: &Arc<dyn PlatformToolBridge>,
        memory: Option<&Arc<AssistantMemory>>,
        web_session: &Arc<WebResearchSession>,
        web_access: &WebAccess,
    ) -> Self {
        Self {
            bridge: bridge.clone(),
            memory: memory.cloned(),
            web_session: web_session.clone(),
            web_access: web_access.clone(),
        }
    }

    /// The call's output when the host's gate clears it without asking, or the owner's refusal,
    /// which the gate spends on this call; `None` when the gate would ask, and the call runs in
    /// its round as usual. What the call leaves for the turn's record waits in `speculation`.
    pub(super) fn run(
        &self,
        scope: CallScope,
        name: String,
        arguments: Value,
        speculation: Speculation,
    ) -> BoxFuture<'static, Option<String>> {
        let runner = self.clone();
        let read = async move {
            match scope_call(scope.clone(), runner.bridge.clearance(&name, &arguments)).await {
                Clearance::Clear => {}
                Clearance::Asks => return None,
                Clearance::Refused(refusal) => return Some(refusal),
            }
            Some(
                scope_call(
                    scope,
                    execute_platform_tool(
                        &name,
                        arguments,
                        &runner.bridge,
                        runner.memory.as_ref(),
                        &runner.web_session,
                        &runner.web_access,
                    ),
                )
                .await,
            )
        };
        speculate(speculation, read).boxed()
    }
}

#[derive(Debug, Clone)]
pub(super) enum EarlyOutcome {
    /// The call ran, or the owner refused it; its raw output.
    Ran { output: String, timing: ToolTiming },
    /// The gate would ask: the call runs in its round as usual.
    Declined,
}

type Outcome = Shared<BoxFuture<'static, EarlyOutcome>>;

/// A call that started while the reply streamed.
#[derive(Clone)]
pub(super) struct EarlyCall {
    outcome: Outcome,
    /// Its end frame went out while the reply streamed.
    pub(super) ended: bool,
    /// Kept by the call of the reply that uses its result.
    pub(super) speculation: Speculation,
}

impl EarlyCall {
    pub(super) async fn outcome(&self) -> EarlyOutcome {
        self.outcome.clone().await
    }

    fn ran(&self) -> Option<&str> {
        match self.outcome.peek()? {
            EarlyOutcome::Ran { output, .. } => Some(output),
            EarlyOutcome::Declined => None,
        }
    }
}

/// A call of the streaming reply, from its first piece on.
#[derive(Default)]
struct Seen {
    internal_id: String,
    id: String,
    name: String,
    arguments: Value,
    early: Option<EarlyCall>,
    warmed: bool,
    confirmed: bool,
}

/// One round's early calls and warm-up while its reply streams.
pub(super) struct EarlyRound<'a> {
    runner: EarlyRunner,
    advertised: &'a HashSet<String>,
    warms: bool,
    starts_early: bool,
    web_content: bool,
    assembler: ToolCallAssembler,
    calls: Vec<Seen>,
    /// Indices into `calls` in the order the provider finished them.
    finished: Vec<usize>,
    /// The last early call of each serialization lane, which the next one in that lane waits for.
    lanes: HashMap<String, Outcome>,
    /// Early calls (by index), warm-ups and the turn's running prefetch, driven with the stream.
    background: FuturesUnordered<BoxFuture<'static, Option<usize>>>,
}

impl<'a> EarlyRound<'a> {
    /// `warms` when the round offers tools; `starts_early` when its calls may also start early.
    pub(super) fn new(
        runner: EarlyRunner,
        advertised: &'a HashSet<String>,
        warms: bool,
        starts_early: bool,
        web_content: bool,
        cache: &ResultCache,
    ) -> Self {
        let background = FuturesUnordered::new();
        for read in cache.running() {
            background.push(read.map(|_| None).boxed());
        }
        Self {
            runner,
            advertised,
            warms,
            starts_early: starts_early && warms,
            web_content,
            assembler: ToolCallAssembler::new(),
            calls: Vec::new(),
            finished: Vec::new(),
            lanes: HashMap::new(),
            background,
        }
    }

    /// Runs `future` while the round's background work goes on; for awaits before the reply
    /// streams, when no early call has started yet.
    pub(super) async fn alongside<T>(&mut self, future: impl std::future::Future<Output = T>) -> T {
        tokio::pin!(future);
        loop {
            tokio::select! {
                biased;
                output = &mut future => return output,
                Some(_) = self.background.next(), if !self.background.is_empty() => {}
            }
        }
    }

    /// Drives `work` with the round's other background work; it ends with the round.
    pub(super) fn drive(&mut self, work: BoxFuture<'static, ()>) {
        self.background.push(work.map(|_| None).boxed());
    }

    pub(super) fn busy(&self) -> bool {
        !self.background.is_empty()
    }

    /// The next piece of background work to finish: `Some(index)` for an early call.
    pub(super) async fn next(&mut self) -> Option<Option<usize>> {
        self.background.next().await
    }

    fn seen(&mut self, internal_id: &str) -> usize {
        match self
            .calls
            .iter()
            .position(|call| call.internal_id == internal_id)
        {
            Some(index) => index,
            None => {
                self.calls.push(Seen {
                    internal_id: internal_id.to_string(),
                    ..Seen::default()
                });
                self.calls.len() - 1
            }
        }
    }

    /// A streamed piece of a call. Returns the call when it may start now, for [`Self::start`].
    pub(super) fn delta(
        &mut self,
        id: &str,
        internal_id: &str,
        content: &ToolCallDeltaContent,
    ) -> Option<ReadyCall> {
        let index = self.seen(internal_id);
        if let ToolCallDeltaContent::Name(name) = content
            && self.calls[index].name.is_empty()
        {
            self.calls[index].name = name.clone();
            if self.warms {
                let bridge = self.runner.bridge.clone();
                let name = name.clone();
                self.background.push(
                    async move {
                        bridge.prewarm(&name).await;
                        None
                    }
                    .boxed(),
                );
            }
        }
        let ready = self.assembler.delta(id, internal_id, content)?;
        let call = &mut self.calls[index];
        call.id = ready.id.clone();
        call.name = ready.name.clone();
        call.arguments = ready.arguments.clone();
        if self.may_start(index) {
            return Some(ready);
        }
        self.warm(index);
        None
    }

    fn may_start(&self, index: usize) -> bool {
        let call = &self.calls[index];
        self.starts_early
            && !call.id.is_empty()
            && self.advertised.contains(&call.name)
            && runs_early(&call.name, &call.arguments)
            && strict_arguments::denial(&call.name, &call.arguments).is_none()
            && self.calls[..index]
                .iter()
                .all(|before| before.early.is_some())
    }

    fn warm(&mut self, index: usize) {
        let call = &mut self.calls[index];
        if call.warmed {
            return;
        }
        call.warmed = true;
        let (name, arguments) = (call.name.clone(), call.arguments.clone());
        self.prewarm_call(name, arguments);
    }

    fn prewarm_call(&mut self, name: String, arguments: Value) {
        if !self.warms {
            return;
        }
        let bridge = self.runner.bridge.clone();
        self.background.push(
            async move {
                bridge.prewarm_call(&name, &arguments).await;
                None
            }
            .boxed(),
        );
    }

    /// Starts a call [`Self::delta`] returned. An identical read the turn already has is taken
    /// from `cache` instead of running again.
    pub(super) fn start(&mut self, ready: ReadyCall, cache: &mut ResultCache, emit: Emit<'_>) {
        let index = self.seen(&ready.internal_call_id);
        let lane = platform_tool_serialization_lane(&ready.name, &ready.arguments);
        let before = lane.as_ref().and_then(|lane| self.lanes.get(lane).cloned());
        let cached: Option<CachedRead> = cache.take(
            &CallKey::of(&ready.name, &ready.arguments),
            self.web_content,
        );
        let speculation = Speculation::default();
        let read = self.runner.run(
            CallScope {
                id: ready.id.clone(),
                round_web_content: self.web_content,
                held_replay: false,
            },
            ready.name.clone(),
            ready.arguments.clone(),
            speculation.clone(),
        );
        let uses = speculation.clone();
        let outcome = async move {
            if let Some(before) = before
                && matches!(before.await, EarlyOutcome::Declined)
            {
                return EarlyOutcome::Declined;
            }
            let started = Instant::now();
            let output = match cached {
                Some(cached) => match cached.result.await {
                    Some(output) => {
                        uses.defer(move || cached.speculation.keep());
                        Some(output)
                    }
                    None => read.await,
                },
                None => read.await,
            };
            match output {
                Some(output) => EarlyOutcome::Ran {
                    output,
                    timing: ToolTiming {
                        dispatch_ms: 0,
                        duration_ms: context::millis_since(started),
                    },
                },
                None => EarlyOutcome::Declined,
            }
        }
        .boxed()
        .shared();
        if let Some(lane) = lane {
            self.lanes.insert(lane, outcome.clone());
        }
        self.background
            .push(outcome.clone().map(move |_| Some(index)).boxed());
        if let Some(emit) = emit {
            emit(detailed_tool_start_frame(
                &ready.id,
                &ready.name,
                None,
                Some(&ready.arguments),
            ));
        }
        self.calls[index].early = Some(EarlyCall {
            outcome,
            ended: false,
            speculation,
        });
    }

    /// The provider finished a call.
    pub(super) fn tool_call(&mut self, internal_id: &str, tool_call: &ToolCall, emit: Emit<'_>) {
        let index = self.seen(internal_id);
        self.finished.push(index);
        match self.assembler.complete(internal_id, tool_call) {
            Completion::Confirmed => {
                self.calls[index].confirmed = true;
                self.settle(Some(index), emit);
            }
            Completion::New(ready) | Completion::Revised(ready) => {
                // An early call keeps the arguments it ran with; its result is not this call's.
                let call = &mut self.calls[index];
                if call.early.is_none() {
                    call.id.clone_from(&ready.id);
                    call.name.clone_from(&ready.name);
                    call.arguments.clone_from(&ready.arguments);
                    call.warmed = true;
                }
                self.prewarm_call(ready.name, ready.arguments);
            }
        }
    }

    /// Background work finished; a confirmed early call that ran sends its end frame now.
    pub(super) fn settle(&mut self, finished: Option<usize>, emit: Emit<'_>) {
        let Some(call) = finished.and_then(|index| self.calls.get_mut(index)) else {
            return;
        };
        if !call.confirmed {
            return;
        }
        let Some(early) = call.early.as_mut().filter(|early| !early.ended) else {
            return;
        };
        let Some(EarlyOutcome::Ran { output, timing }) = early.outcome.peek() else {
            return;
        };
        let (output, _) = split_platform_tool_output(output.clone());
        if super::super::run_recovery::gate_waiting_code(&output).is_some() {
            return;
        }
        early.ended = true;
        if let Some(emit) = emit {
            emit(finished_tool_frame(
                &call.id,
                &call.name,
                &output,
                Some(*timing),
            ));
        }
    }

    /// The early call each of the provider's finished `tool_calls` uses, `None` where it runs as
    /// usual. Early calls form a prefix of the reply; one that the provider revised or never
    /// finished loses its place, and what it read goes to `cache` for an identical later call.
    pub(super) fn finish(
        self,
        tool_calls: &[ToolCall],
        cache: &mut ResultCache,
        emit: Emit<'_>,
    ) -> Vec<Option<EarlyCall>> {
        let finished: Vec<String> = self
            .finished
            .iter()
            .map(|index| self.calls[*index].internal_id.clone())
            .collect();
        let unconfirmed = self.assembler.unconfirmed(&finished);
        if !unconfirmed.is_empty() {
            tracing::info!(
                ?unconfirmed,
                "Calls the provider never finished were dropped"
            );
        }
        let mut used = HashSet::new();
        let mut prefix = true;
        let kept: Vec<Option<EarlyCall>> = tool_calls
            .iter()
            .enumerate()
            .map(|(position, tool_call)| {
                let early = self
                    .finished
                    .get(position)
                    .map(|index| (*index, &self.calls[*index]))
                    .filter(|(_, call)| prefix && call.confirmed && call.id == tool_call.id)
                    .and_then(|(index, call)| Some((index, call.early.clone()?)));
                prefix &= early.is_some();
                early.map(|(index, early)| {
                    used.insert(index);
                    early
                })
            })
            .collect();
        let reused: HashSet<&str> = tool_calls.iter().map(|call| call.id.as_str()).collect();
        for (index, call) in self.calls.iter().enumerate() {
            let Some(early) = call.early.as_ref().filter(|_| !used.contains(&index)) else {
                continue;
            };
            // A confirmed call left out ran before a call the model wrote ahead of it, so what
            // it read may already be stale.
            if !call.confirmed {
                self.keep_read(call, early, cache);
            }
            if !early.ended
                && !reused.contains(call.id.as_str())
                && let Some(emit) = emit
            {
                emit(super::super::stream::tool_end_frame(
                    &call.id,
                    &call.name,
                    "cancelled",
                ));
            }
        }
        kept
    }

    /// The round is asked again or ends before its calls run: what early calls read goes to
    /// `cache`, running ones stop, and every step they opened is closed.
    pub(super) fn abandon(self, cache: &mut ResultCache, emit: Emit<'_>) {
        for call in &self.calls {
            let Some(early) = &call.early else {
                continue;
            };
            self.keep_read(call, early, cache);
            if !early.ended
                && let Some(emit) = emit
            {
                emit(super::super::stream::tool_end_frame(
                    &call.id,
                    &call.name,
                    "cancelled",
                ));
            }
        }
    }

    /// What an unused early call read, for an identical later call of the turn.
    fn keep_read(&self, call: &Seen, early: &EarlyCall, cache: &mut ResultCache) {
        if let Some(output) = early.ran()
            && super::super::run_recovery::gate_waiting_code(output).is_none()
        {
            cache.insert_output(
                CallKey::of(&call.name, &call.arguments),
                output.to_string(),
                early.speculation.clone(),
                self.web_content,
            );
        }
    }
}

/// Closes the steps of early calls whose round ends before its calls run.
pub(super) fn close_unused(
    tool_calls: &[ToolCall],
    early_calls: &[Option<EarlyCall>],
    emit: Emit<'_>,
) {
    let Some(emit) = emit else {
        return;
    };
    for (call, early) in tool_calls.iter().zip(early_calls) {
        if early.as_ref().is_some_and(|early| !early.ended) {
            emit(super::super::stream::tool_end_frame(
                &call.id,
                &call.function.name,
                "cancelled",
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_known_reads_start_early() {
        for read in [
            "list_apps",
            "describe_app_interface",
            MEMORY_SEARCH_TOOL,
            flow_like_bot_tools::files::FILE_READ,
            flow_like_bot_tools::people::LIST_PEOPLE,
        ] {
            assert!(runs_early(read, &json!({})), "{read}");
        }
        for action in [
            "navigate_view",
            "open_app_page",
            "ask_user",
            "call_app_event",
            MEMORY_STORE_TOOL,
            RESEARCH_AGENT_TOOL,
            SPAWN_SUBTASKS_TOOL,
            UPDATE_WORK_PLAN_TOOL,
            INTERNET_SEARCH_TOOL,
            flow_like_bot_tools::files::FILE_WRITE,
            flow_like_bot_tools::secrets::SECRET_REQUEST,
            "unknown_tool",
        ] {
            assert!(!runs_early(action, &json!({})), "{action}");
        }
        assert!(!runs_early(
            "describe_app_interface",
            &json!({"app_id": "$1.app_id"})
        ));
        assert!(changes_nothing(RESEARCH_AGENT_TOOL));
        assert!(!changes_nothing("call_app_event"));
    }
}
