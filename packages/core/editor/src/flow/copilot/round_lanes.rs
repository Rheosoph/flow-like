//! A round's calls once the model's reply is known. Calls run in serialization lanes side by
//! side, and a lane keeps the model's order. A sealed researcher or an image view is a call like
//! any other, so it holds up only its own lane. Each call's end frame goes out as it finishes; the
//! loop folds the results back in call order.

use super::super::strict_arguments;
use super::call_refs::{self, RoundResults};
use super::early_dispatch::{EarlyCall, EarlyOutcome};
use super::round_cache::CachedRead;
use super::*;

/// How a call runs once its lane reaches it.
#[derive(Clone)]
pub(super) enum Prepared {
    /// Through the host bridge or the loop's own tools, with these arguments.
    Run(Value),
    /// Answered while the round was prepared.
    Done(String),
    /// Started while the reply streamed.
    Early(EarlyCall),
    /// An identical read the turn already made or is making.
    Cached(CachedRead),
    /// A sealed researcher with this brief.
    Research(String),
    ImageView(Value),
}

pub(super) struct LaneCall {
    pub(super) index: usize,
    pub(super) id: String,
    pub(super) name: String,
    /// As the model wrote them, for the same-round guards.
    pub(super) raw_arguments: Value,
    pub(super) prepared: Prepared,
    pub(super) related_board: bool,
    pub(super) related_widget: bool,
    /// The calls of the round whose results its `$N.path` references name.
    pub(super) dependencies: Vec<usize>,
    /// When a `Done` call was answered while the round was prepared.
    pub(super) timing: Option<ToolTiming>,
}

/// What a research call adds to its turn beside its result.
pub(super) struct ResearchExtras {
    pub(super) stats: LLMUsageStats,
    pub(super) findings: String,
}

/// What one lane's calls produced, by call index.
pub(super) struct LaneOutcome {
    pub(super) results: Vec<(usize, PlatformToolResult, Option<ToolTiming>)>,
    pub(super) research: Vec<(usize, ResearchExtras)>,
    pub(super) paused: bool,
}

pub(super) struct ResearchModel<'r> {
    pub(super) client: &'r (dyn CompletionClientDyn + Send + Sync),
    pub(super) model_name: &'r str,
    pub(super) thinking: Option<Value>,
    pub(super) deadline: Option<i64>,
}

/// What every lane of one round shares.
pub(super) struct RoundLanes<'r> {
    pub(super) bridge: &'r Arc<dyn PlatformToolBridge>,
    pub(super) memory: Option<&'r Arc<AssistantMemory>>,
    pub(super) web: &'r Arc<WebResearchSession>,
    pub(super) delegated_web: &'r Arc<WebResearchSession>,
    pub(super) web_access: &'r WebAccess,
    pub(super) recovery: Option<&'r Arc<tokio::sync::Mutex<RecoverySession>>>,
    pub(super) recorded: &'r HashMap<String, String>,
    pub(super) saved_plan: Value,
    /// The turn's usage as checkpoints record it, research of this round included once done.
    pub(super) stats: Mutex<LLMUsageStats>,
    pub(super) result_count: usize,
    pub(super) round_web_content: bool,
    pub(super) replays_held_round: bool,
    pub(super) calls_known_at: Instant,
    pub(super) frame_ids: &'r [String],
    pub(super) emit: Option<&'r (dyn Fn(String) + Send + Sync)>,
    pub(super) results: RoundResults,
    pub(super) research: ResearchModel<'r>,
    /// The conversation as the round's request sent it, for image views.
    pub(super) messages: &'r [rig::message::Message],
    pub(super) state: &'r Arc<FlowLikeState>,
}

enum Ran {
    Output {
        output: String,
        timing: Option<ToolTiming>,
        /// The end frame already went out while the reply streamed.
        ended: bool,
    },
    Recorded(String),
    /// Not dispatched: it waits for the owner, or for a call that waits for the owner.
    Held,
}

impl Ran {
    fn output(output: String, timing: Option<ToolTiming>) -> Self {
        Self::Output {
            output,
            timing,
            ended: false,
        }
    }
}

impl RoundLanes<'_> {
    pub(super) async fn run_lane(&self, calls: Vec<LaneCall>) -> Result<LaneOutcome> {
        let mut lane = LaneOutcome {
            results: Vec::with_capacity(calls.len()),
            research: Vec::new(),
            paused: false,
        };
        let mut held = Vec::new();
        for call in calls {
            let (index, id, name) = (call.index, call.id.clone(), call.name.clone());
            match self.run_call(call, lane.paused, &mut lane.research).await {
                Ran::Recorded(output) => {
                    self.results.publish(index, Some(&output));
                    self.end_frame(index, &name, &output, None);
                    lane.results
                        .push((index, (id, name, output, Vec::new()), None));
                }
                Ran::Held => {
                    // A call that waits for the owner holds back the rest of its ordered lane:
                    // each is asked about, never run, and joins the turn's card.
                    self.results.publish(index, None);
                    lane.paused = true;
                    held.push((id, name));
                }
                Ran::Output {
                    output,
                    timing,
                    ended,
                } => {
                    let (output, images) = split_platform_tool_output(output);
                    // The gate's pause stays open until the host confirms it parked.
                    if super::super::run_recovery::gate_waiting_code(&output).is_some() {
                        self.results.publish(index, None);
                        lane.paused = true;
                        continue;
                    }
                    self.record(&id, &name, &output).await?;
                    self.results.publish(index, Some(&output));
                    if !ended {
                        self.end_frame(index, &name, &output, timing);
                    }
                    lane.results
                        .push((index, (id, name, output, images), timing));
                }
            }
        }
        if let Some(recovery) = self.recovery {
            recovery.lock().await.record_held(&held).await?;
        }
        Ok(lane)
    }

    async fn run_call(
        &self,
        call: LaneCall,
        paused: bool,
        research: &mut Vec<(usize, ResearchExtras)>,
    ) -> Ran {
        if let Some(output) = self.recorded.get(&call.id) {
            return Ran::Recorded(output.clone());
        }
        if let Some(output) = same_round_page_dependency_guard_result(
            &call.name,
            &call.raw_arguments,
            call.related_board,
            call.related_widget,
        )
        .or_else(|| {
            same_round_workflow_event_guard_result(
                &call.name,
                &call.raw_arguments,
                call.related_board,
            )
        }) {
            return Ran::output(output, None);
        }
        let scope = CallScope {
            id: call.id.clone(),
            round_web_content: self.round_web_content,
            held_replay: self.replays_held_round,
        };
        let mut prepared = call.prepared;
        if let Prepared::Done(output) = prepared {
            return Ran::output(output, call.timing);
        }
        if paused {
            if !call.dependencies.is_empty() {
                return Ran::Held;
            }
            let arguments = match &prepared {
                Prepared::Run(arguments) => arguments,
                _ => &call.raw_arguments,
            };
            return match super::super::run_recovery::scope_call(
                scope,
                self.bridge.clearance(&call.name, arguments),
            )
            .await
            {
                Clearance::Refused(output) => Ran::output(output, None),
                Clearance::Clear | Clearance::Asks => Ran::Held,
            };
        }
        if !call.dependencies.is_empty() {
            let Some(outputs) = self.results.wait(&call.dependencies).await else {
                return Ran::Held;
            };
            if let Prepared::Run(arguments) = &prepared {
                match call_refs::resolve(&call.name, arguments, &outputs) {
                    Ok(resolved) => prepared = Prepared::Run(resolved),
                    Err(output) => return Ran::output(output, None),
                }
            }
        }
        let started = Instant::now();
        let output = match prepared {
            Prepared::Run(arguments) => self.execute(scope, &call.name, arguments).await,
            Prepared::Early(early) => match early.outcome().await {
                EarlyOutcome::Ran { output, timing } => {
                    early.speculation.keep();
                    return Ran::Output {
                        output,
                        timing: Some(timing),
                        ended: early.ended,
                    };
                }
                EarlyOutcome::Declined => self.execute(scope, &call.name, call.raw_arguments).await,
            },
            Prepared::Cached(read) => match read.result.await {
                Some(output) => {
                    read.speculation.keep();
                    output
                }
                None => self.execute(scope, &call.name, call.raw_arguments).await,
            },
            Prepared::Research(brief) => {
                let (output, extras) = self.research_call(&brief, call.index).await;
                if let Some(extras) = extras {
                    research.push((call.index, extras));
                }
                output
            }
            Prepared::ImageView(arguments) => {
                let links = crate::models::llm::media_links(self.state).await;
                let messages: Vec<&rig::message::Message> = self.messages.iter().collect();
                run_image_view(&arguments, &messages, &links).await
            }
            Prepared::Done(output) => output,
        };
        Ran::output(
            output,
            Some(context::tool_timing(self.calls_known_at, started)),
        )
    }

    async fn execute(&self, scope: CallScope, name: &str, arguments: Value) -> String {
        if let Some(denial) = strict_arguments::denial(name, &arguments) {
            return denial;
        }
        super::super::run_recovery::scope_call(
            scope,
            execute_platform_tool(
                name,
                arguments,
                self.bridge,
                self.memory,
                self.web,
                self.web_access,
            ),
        )
        .await
    }

    async fn record(&self, id: &str, name: &str, output: &str) -> Result<()> {
        let Some(recovery) = self.recovery else {
            return Ok(());
        };
        let stats = self.stats.lock().unwrap().clone();
        recovery
            .lock()
            .await
            .record_result(
                id,
                name,
                context::bounded_tool_output(output, self.result_count),
                self.saved_plan.clone(),
                self.web.snapshot(),
                self.delegated_web.snapshot(),
                stats,
            )
            .await
    }

    fn end_frame(&self, index: usize, name: &str, output: &str, timing: Option<ToolTiming>) {
        if let (Some(emit), Some(frame_id)) = (self.emit, self.frame_ids.get(index)) {
            emit(finished_tool_frame(frame_id, name, output, timing));
        }
    }

    /// Runs one sealed researcher. Failed calls keep their spent allowance: the assistant can
    /// refine the brief while the shared turn budget still permits research.
    async fn research_call(&self, brief: &str, index: usize) -> (String, Option<ResearchExtras>) {
        let timeout_secs = find_global_tool_spec(RESEARCH_AGENT_TOOL)
            .map(|spec| spec.timeout_secs)
            .unwrap_or(900);
        // Research ends itself inside this budget and keeps time for the answer; the timeout
        // around it only catches a run that hangs.
        let time_budget = research_time_budget(timeout_secs, self.research.deadline);
        let progress = SealedResearchProgress {
            parent_request_id: self.frame_ids.get(index).map_or("", String::as_str),
            on_token: self.emit,
        };
        progress.lifecycle("started", "progress");
        let outcome = tokio::time::timeout(
            time_budget + RESEARCH_TURN_RESERVE,
            run_sealed_research_agent(
                self.research.client,
                self.research.model_name,
                self.research.thinking.clone(),
                brief,
                self.delegated_web,
                self.web_access,
                time_budget,
                &progress,
            ),
        )
        .await;
        progress.lifecycle(
            "finished",
            if matches!(&outcome, Ok(Ok(_))) {
                "done"
            } else {
                "error"
            },
        );
        match outcome {
            Ok(Ok(outcome)) => {
                self.stats.lock().unwrap().merge(&outcome.stats);
                // The researcher's verified pages become citable here: its findings are about to
                // enter this context, and a synthesis that may cite nothing behind them is worse
                // than no research.
                self.web.adopt_opened_urls(&outcome.opened_urls);
                let mut result = json!({
                    "status": if outcome.incomplete.is_some() { "partial" } else { "ok" },
                    "directed_by_assistant": true,
                    "findings": outcome.findings,
                    "citable_urls": outcome.opened_urls,
                });
                if let Some(reason) = outcome.incomplete {
                    result["incomplete"] = json!(reason);
                    result["note"] = json!(
                        "The researcher returned page excerpts instead of a write-up. Answer from them as evidence, check them against the question yourself, and say what stays unverified."
                    );
                }
                if outcome.unverified_links_removed > 0 {
                    result["unverified_links_removed"] = json!(outcome.unverified_links_removed);
                    result["note"] = json!(
                        "Links to pages the researcher could not open were reduced to their site name and marked 'unverified source'. Treat those as leads, never as evidence, and never rebuild their URLs."
                    );
                }
                (
                    result.to_string(),
                    Some(ResearchExtras {
                        stats: outcome.stats,
                        findings: outcome.findings,
                    }),
                )
            }
            Ok(Err(error)) => {
                tracing::warn!("Sealed research failed: {error:#}");
                (
                    json!({
                        "status": "error",
                        "code": "sealed_research_failed",
                        "retryable": true,
                        "message": error.to_string(),
                    })
                    .to_string(),
                    None,
                )
            }
            Err(_) => {
                tracing::warn!("Sealed research exceeded its {timeout_secs}-second limit");
                (
                    json!({
                        "status": "timeout",
                        "code": "sealed_research_timeout",
                        "retryable": false,
                        "message": format!("The sealed researcher exceeded its {timeout_secs}-second execution limit."),
                    })
                    .to_string(),
                    None,
                )
            }
        }
    }
}
