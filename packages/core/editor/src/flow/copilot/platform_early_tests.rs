use super::super::call_refs;
use super::super::round_cache::{CallKey, MAX_PREFETCH_BYTES, ResultCache};
use super::*;
use crate::flow::copilot::bot_run::BotRunContext;
use crate::flow::copilot::bot_trail::{ToolTrail, TrailBridge};
use crate::flow::copilot::bot_workflows::{
    PromotedTools, WORKFLOW_TOOL_FIELD, WorkflowBridge, WorkflowTool,
};
use crate::flow::copilot::stream::frame_tag;
use flow_like_types::bot::BotCapability;
use rig::message::{ToolCall, ToolFunction};

type Clock = tokio::time::Instant;

/// A host that logs when each call, gate check and warm-up starts and ends.
#[derive(Default)]
struct Host {
    log: Mutex<Vec<(Clock, String)>>,
    arguments: Mutex<Vec<(String, Value)>>,
    verdicts: HashMap<String, Clearance>,
    watches_room: bool,
    /// The run is cancelled as soon as a call starts.
    cancel_on_call: bool,
    cancelled: AtomicBool,
    /// Warm-ups that never finish.
    stall_warmups: bool,
}

impl Host {
    fn asking(tool: &str, verdict: Clearance) -> Self {
        Self {
            verdicts: HashMap::from([(tool.to_string(), verdict)]),
            ..Self::default()
        }
    }

    fn note(&self, entry: String) {
        self.log.lock().unwrap().push((Clock::now(), entry));
    }

    fn count(&self, entry: &str) -> usize {
        self.log
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, logged)| logged == entry)
            .count()
    }

    fn at(&self, entry: &str) -> Clock {
        self.log
            .lock()
            .unwrap()
            .iter()
            .find(|(_, logged)| logged == entry)
            .unwrap_or_else(|| panic!("`{entry}` never happened"))
            .0
    }

    fn received(&self, tool: &str) -> Value {
        self.arguments
            .lock()
            .unwrap()
            .iter()
            .find(|(name, _)| name == tool)
            .map(|(_, arguments)| arguments.clone())
            .unwrap_or_else(|| panic!("`{tool}` never ran"))
    }
}

/// A call as the log names it: the tool and the query or app it reads.
fn label(name: &str, arguments: &Value) -> String {
    match ["query", "app_id"]
        .iter()
        .find_map(|key| arguments.get(*key).and_then(Value::as_str))
    {
        Some(target) => format!("{name} {target}"),
        None => name.to_string(),
    }
}

#[async_trait]
impl PlatformToolBridge for Host {
    async fn call(&self, name: &str, arguments: Value) -> String {
        let label = label(name, &arguments);
        self.note(format!("call:{label}"));
        self.arguments
            .lock()
            .unwrap()
            .push((name.to_string(), arguments.clone()));
        if self.cancel_on_call {
            self.cancelled.store(true, Ordering::Relaxed);
        }
        let delay = arguments.get("delay_ms").and_then(Value::as_u64);
        tokio::time::sleep(Duration::from_millis(delay.unwrap_or(0))).await;
        self.note(format!("done:{label}"));
        let target = |key: &str| arguments.get(key).and_then(Value::as_str).unwrap_or("");
        let mut output = match name {
            "describe_app_interface" => json!({
                "status": "ok",
                "app_id": target("app_id"),
                "events": [{"id": format!("{}-event", target("app_id"))}],
            }),
            "call_app_event" => json!({"status": "ok", "received": arguments}),
            _ => json!({
                "status": "ok",
                "apps": [],
                "marker": format!("inventory {}", target("query")),
            }),
        };
        if let Some(bytes) = arguments.get("bytes").and_then(Value::as_u64) {
            output["padding"] = json!("x".repeat(bytes as usize));
        }
        output.to_string()
    }

    async fn clearance(&self, name: &str, _: &Value) -> Clearance {
        self.note(format!("clearance:{name}"));
        self.verdicts.get(name).cloned().unwrap_or(Clearance::Clear)
    }

    fn watches_room(&self) -> bool {
        self.watches_room
    }

    async fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }

    async fn prewarm(&self, name: &str) {
        self.note(format!("prewarm:{name}"));
        if self.stall_warmups {
            futures::future::pending::<()>().await;
        }
    }

    async fn prewarm_call(&self, name: &str, _: &Value) {
        self.note(format!("prewarm_call:{name}"));
        if self.stall_warmups {
            futures::future::pending::<()>().await;
        }
    }
}

fn words(text: &str) -> Vec<RawStreamingChoice<()>> {
    text.split_inclusive(' ')
        .map(|word| RawStreamingChoice::Message(word.into()))
        .collect()
}

const PACE: Duration = Duration::from_millis(20);

/// A provider that writes 50 chunks a second.
fn paced(rounds: Vec<Vec<RawStreamingChoice<()>>>) -> Client {
    let mut client = Client::new(rounds);
    client.0.pace = Some(PACE);
    client
}

/// The first pieces of a call: its name and its complete arguments, with no finished call yet.
fn begun(id: &str, name: &str, arguments: &Value) -> Vec<RawStreamingChoice<()>> {
    let delta = |content| RawStreamingChoice::ToolCallDelta {
        id: id.into(),
        internal_call_id: id.into(),
        content,
    };
    vec![
        delta(ToolCallDeltaContent::Name(name.into())),
        delta(ToolCallDeltaContent::Delta(arguments.to_string())),
    ]
}

impl Client {
    fn finished_at(&self, round: usize) -> Clock {
        self.0.finished_at.lock().unwrap()[round]
    }
}

struct Turn {
    answer: Result<String>,
    frames: Vec<(Clock, String)>,
}

impl Turn {
    /// `(at, "tag status")` of the tool frames of one call, in the order they went out.
    fn steps(&self, id: &str) -> Vec<(Clock, String)> {
        self.frames
            .iter()
            .filter_map(|(at, frame)| {
                let tag =
                    frame_tag(frame).filter(|tag| matches!(*tag, "tool_start" | "tool_end"))?;
                let body: Value = serde_json::from_str(
                    frame
                        .strip_prefix(&format!("<{tag}>"))?
                        .strip_suffix(&format!("</{tag}>"))?,
                )
                .ok()?;
                (body["tool_call_id"] == id).then(|| {
                    (
                        *at,
                        format!("{tag} {}", body["status"].as_str().unwrap_or_default()),
                    )
                })
            })
            .collect()
    }

    fn statuses(&self, id: &str) -> Vec<String> {
        self.steps(id).into_iter().map(|(_, step)| step).collect()
    }

    fn ended_at(&self, id: &str) -> Clock {
        self.steps(id)
            .into_iter()
            .find(|(_, step)| step.starts_with("tool_end"))
            .unwrap_or_else(|| panic!("`{id}` never ended"))
            .0
    }
}

fn copilot(tools: &[&str]) -> PlatformCopilot {
    PlatformCopilot::new(
        Arc::new(FlowLikeState::new(
            FlowLikeConfig::new(),
            HTTPClient::new_without_refetch(),
        )),
        None,
    )
    .with_tool_specs(
        tools
            .iter()
            .map(|name| find_global_tool_spec(name).unwrap())
            .collect(),
    )
    .with_tool_rounds(4)
}

async fn turn(
    client: &Client,
    host: &Arc<Host>,
    tools: &[&str],
    prefetch: Vec<(String, Value)>,
) -> Turn {
    run(copilot(tools).with_prefetch(prefetch), client, host.clone()).await
}

async fn run(
    copilot: PlatformCopilot,
    client: &Client,
    bridge: Arc<dyn PlatformToolBridge>,
) -> Turn {
    let frames = Arc::new(Mutex::new(Vec::new()));
    let sink = frames.clone();
    let answer = tokio::time::timeout(
        Duration::from_secs(600),
        copilot.chat_with_client(
            PlatformSurface::Orchestrator,
            "Help the owner.".into(),
            "Check the apps.".into(),
            None,
            Vec::new(),
            "scripted".into(),
            client,
            None,
            bridge,
            None,
            Some(move |frame: String| sink.lock().unwrap().push((Clock::now(), frame))),
        ),
    )
    .await
    .expect("the turn never ended");
    let frames = std::mem::take(&mut *frames.lock().unwrap());
    Turn { answer, frames }
}

/// The ids of the tool results a request sends last, in order.
fn result_ids(request: &CompletionRequest) -> Vec<String> {
    let messages: Vec<_> = request.chat_history.iter().collect();
    messages
        .into_iter()
        .rev()
        .find_map(|message| match message {
            rig::message::Message::User { content } => {
                let ids: Vec<String> = content
                    .iter()
                    .filter_map(|item| match item {
                        UserContent::ToolResult(result) => Some(result.id.clone()),
                        _ => None,
                    })
                    .collect();
                (!ids.is_empty()).then_some(ids)
            }
            _ => None,
        })
        .unwrap_or_default()
}

fn sent(client: &Client, request: usize) -> String {
    serde_json::to_string(&turn_requests(client)[request]).unwrap()
}

#[tokio::test(start_paused = true)]
async fn a_read_runs_while_the_reply_streams_and_keeps_its_result() {
    let mut reply = streamed_call("read", "list_apps", json!({"query": "alpha"}), 4);
    reply.extend(words(
        "while I look at the rest of the request in some detail. ",
    ));
    let client = paced(vec![reply, text("Alpha is listed.")]);
    let host = Arc::new(Host::default());
    let turn = turn(&client, &host, &["list_apps"], Vec::new()).await;

    assert!(turn.answer.as_ref().unwrap().ends_with("Alpha is listed."));
    let streamed = client.finished_at(0);
    assert!(host.at("call:list_apps alpha") < streamed);
    assert!(turn.ended_at("read") < streamed);
    assert_eq!(host.count("call:list_apps alpha"), 1);
    assert_eq!(
        turn.statuses("read"),
        ["tool_start running", "tool_end done"]
    );
    assert!(sent(&client, 1).contains("inventory alpha"));
}

#[tokio::test(start_paused = true)]
async fn input_that_breaks_the_schema_or_is_not_json_never_runs_early_or_in_its_round() {
    let mut reply = streamed_call(
        "broken",
        "describe_app_interface",
        json!({"app_id": "alpha"}),
        3,
    );
    reply.extend(streamed_call(
        "raw",
        "list_apps",
        json!({"INVALID_JSON": "{\"query\": \"a\" b}"}),
        3,
    ));
    reply.extend(words("while the rest of the reply streams. "));
    let client = paced(vec![reply, text("Sent again.")]);
    let host = Arc::new(Host::default());
    let turn = turn(
        &client,
        &host,
        &["list_apps", "describe_app_interface"],
        Vec::new(),
    )
    .await;

    assert!(turn.answer.as_ref().unwrap().ends_with("Sent again."));
    assert_eq!(host.count("call:describe_app_interface alpha"), 0);
    assert_eq!(host.count("call:list_apps"), 0);
    let results = sent(&client, 1);
    assert!(results.contains("invalid_args"), "{results}");
    assert!(results.contains("invalid_json"), "{results}");
}

#[tokio::test(start_paused = true)]
async fn a_revised_call_runs_as_finished_and_only_an_identical_call_reuses_the_early_read() {
    let mut reply = begun("read", "list_apps", &json!({"query": "alpha"}));
    reply.extend(words("checking the list "));
    reply.extend(call("read", "list_apps", json!({"query": "beta"})));
    reply.extend(words("and the rest."));
    let mut again = call("again", "list_apps", json!({"query": "alpha"}));
    again.extend(call("other", "list_apps", json!({"query": "gamma"})));
    let client = paced(vec![reply, again, text("Done.")]);
    let host = Arc::new(Host::default());
    let turn = turn(&client, &host, &["list_apps"], Vec::new()).await;

    assert!(turn.answer.as_ref().unwrap().ends_with("Done."));
    let streamed = client.finished_at(0);
    assert!(host.at("call:list_apps alpha") < streamed);
    assert!(host.at("call:list_apps beta") >= streamed);
    let first = sent(&client, 1);
    assert!(first.contains("inventory beta") && !first.contains("inventory alpha"));
    assert!(sent(&client, 2).contains("inventory alpha"));
    assert_eq!(
        host.count("call:list_apps alpha"),
        1,
        "the identical call took the early read"
    );
    assert_eq!(host.count("call:list_apps gamma"), 1);
}

#[tokio::test(start_paused = true)]
async fn a_call_the_provider_never_finishes_is_dropped_and_its_step_closed() {
    let mut reply = begun("ghost", "list_apps", &json!({"query": "ghost"}));
    reply.extend(words("then the real one "));
    reply.extend(call("real", "list_apps", json!({"query": "real"})));
    let client = paced(vec![reply, text("Done.")]);
    let host = Arc::new(Host::default());
    let turn = turn(&client, &host, &["list_apps"], Vec::new()).await;

    assert!(turn.answer.as_ref().unwrap().ends_with("Done."));
    assert_eq!(
        turn.statuses("ghost"),
        ["tool_start running", "tool_end cancelled"]
    );
    assert_eq!(result_ids(&turn_requests(&client)[1]), ["real"]);
    assert!(!sent(&client, 1).contains("inventory ghost"));
}

#[tokio::test(start_paused = true)]
async fn room_turns_actions_and_reads_the_gate_asks_about_wait_for_the_finished_reply() {
    let cases = [
        (
            Host {
                watches_room: true,
                ..Host::default()
            },
            "list_apps",
            json!({"query": "room"}),
        ),
        (
            Host::default(),
            "call_app_event",
            json!({"app_id": "a-1", "event_id": "e-1"}),
        ),
        (
            Host::asking("describe_app_interface", Clearance::Asks),
            "describe_app_interface",
            json!({"app_id": "asks", "event_id": "e-1"}),
        ),
    ];
    for (host, name, arguments) in cases {
        let host = Arc::new(host);
        let mut reply = streamed_call("call", name, arguments.clone(), 2);
        reply.extend(words("and a few more words after the call. "));
        let client = paced(vec![reply, text("Done.")]);
        let turn = turn(
            &client,
            &host,
            &["list_apps", "describe_app_interface", "call_app_event"],
            Vec::new(),
        )
        .await;
        let label = label(name, &arguments);
        assert!(turn.answer.is_ok(), "{label}");
        let streamed = client.finished_at(0);
        assert!(
            host.at(&format!("call:{label}")) >= streamed,
            "{label} started before the reply ended"
        );
        if !host.verdicts.is_empty() {
            assert!(host.at(&format!("clearance:{name}")) < streamed);
        }
    }
}

#[tokio::test(start_paused = true)]
async fn a_refused_read_never_runs_and_takes_the_refusal_as_its_result() {
    let refusal = json!({"status": "error", "code": "owner_refused_read"}).to_string();
    let host = Arc::new(Host::asking(
        "describe_app_interface",
        Clearance::Refused(refusal),
    ));
    let mut reply = streamed_call(
        "refused",
        "describe_app_interface",
        json!({"app_id": "a-1", "event_id": "e-1"}),
        2,
    );
    reply.extend(words("and a few more words after the call. "));
    let client = paced(vec![reply, text("Done.")]);
    let turn = turn(&client, &host, &["describe_app_interface"], Vec::new()).await;

    assert!(turn.answer.is_ok());
    assert_eq!(host.count("clearance:describe_app_interface"), 1);
    assert_eq!(host.count("call:describe_app_interface a-1"), 0);
    assert!(sent(&client, 1).contains("owner_refused_read"));
    assert_eq!(
        turn.statuses("refused"),
        ["tool_start running", "tool_end error"]
    );
}

#[tokio::test(start_paused = true)]
async fn cancelling_a_turn_drops_its_running_early_call() {
    let host = Arc::new(Host {
        cancel_on_call: true,
        ..Host::default()
    });
    let mut reply = streamed_call(
        "slow",
        "list_apps",
        json!({"query": "slow", "delay_ms": 60_000}),
        2,
    );
    reply.extend(words(
        "this reply keeps going for a good while longer than the cancellation check takes to notice the stop. ",
    ));
    let client = paced(vec![reply, text("Done.")]);
    let turn = turn(&client, &host, &["list_apps"], Vec::new()).await;

    assert!(turn.answer.unwrap_err().to_string().contains("cancelled"));
    tokio::time::sleep(Duration::from_secs(120)).await;
    assert_eq!(host.count("call:list_apps slow"), 1);
    assert_eq!(host.count("done:list_apps slow"), 0);
}

#[tokio::test(start_paused = true)]
async fn a_retried_reply_drops_running_early_calls_and_reuses_finished_reads() {
    let mut reply = streamed_call("alpha", "list_apps", json!({"query": "alpha"}), 2);
    reply.extend(streamed_call(
        "slow",
        "list_apps",
        json!({"query": "slow", "delay_ms": 60_000}),
        2,
    ));
    reply.extend(words("before the provider fails. "));
    let mut retried = call("alpha-again", "list_apps", json!({"query": "alpha"}));
    retried.extend(call("beta", "list_apps", json!({"query": "beta"})));
    let mut client = paced(vec![reply, retried, text("Done.")]);
    client.0.overloaded_after = vec![0];
    let host = Arc::new(Host::default());
    let turn = turn(&client, &host, &["list_apps"], Vec::new()).await;

    assert!(turn.answer.as_ref().unwrap().ends_with("Done."));
    assert_eq!(host.count("call:list_apps alpha"), 1);
    assert_eq!(host.count("call:list_apps beta"), 1);
    assert_eq!(host.count("call:list_apps slow"), 1);
    assert_eq!(host.count("done:list_apps slow"), 0);
    assert_eq!(
        turn.statuses("slow").last().map(String::as_str),
        Some("tool_end cancelled")
    );
    assert!(sent(&client, 2).contains("inventory alpha"));
}

#[tokio::test(start_paused = true)]
async fn research_runs_beside_the_other_calls_of_its_round() {
    let mut round = call(
        "research",
        RESEARCH_AGENT_TOOL,
        json!({
            "question": "How large is the market for hexagonal spatial indexes in logistics software?",
            "context": "The owner compares two inventory apps and needs a market size."
        }),
    );
    round.extend(call(
        "describe",
        "describe_app_interface",
        json!({"app_id": "a-1", "event_id": "e-1", "delay_ms": 50}),
    ));
    let findings = words(
        "The market is small but grows quickly, and most logistics vendors still index with square grids. ",
    );
    let client = paced(vec![round, findings, text("Both are in.")]);
    let host = Arc::new(Host::default());
    let turn = turn(
        &client,
        &host,
        &[RESEARCH_AGENT_TOOL, "describe_app_interface"],
        Vec::new(),
    )
    .await;

    assert!(turn.answer.as_ref().unwrap().ends_with("Both are in."));
    assert!(turn.ended_at("describe") < turn.ended_at("research"));
    assert_eq!(
        result_ids(&turn_requests(&client)[2]),
        ["research", "describe"]
    );
}

#[tokio::test(start_paused = true)]
async fn end_frames_follow_finish_order_while_results_keep_call_order() {
    let mut round = call(
        "slow",
        "describe_app_interface",
        json!({"app_id": "slow", "event_id": "e-1", "delay_ms": 300}),
    );
    round.extend(call(
        "fast",
        "describe_app_interface",
        json!({"app_id": "fast", "event_id": "e-1"}),
    ));
    let client = paced(vec![round, text("Done.")]);
    let host = Arc::new(Host::default());
    let turn = turn(&client, &host, &["describe_app_interface"], Vec::new()).await;

    assert!(turn.answer.is_ok());
    assert!(turn.ended_at("fast") < turn.ended_at("slow"));
    assert_eq!(result_ids(&turn_requests(&client)[1]), ["slow", "fast"]);
}

#[tokio::test(start_paused = true)]
async fn a_reference_waits_for_its_call_and_takes_the_value_it_names() {
    let mut round = call(
        "describe",
        "describe_app_interface",
        json!({"app_id": "a-1", "event_id": "e-1", "delay_ms": 200}),
    );
    round.extend(call(
        "run",
        "call_app_event",
        json!({"app_id": "$1.app_id", "event_id": "$1.events.0.id", "note": "costs $1.50"}),
    ));
    let client = paced(vec![round, text("Done.")]);
    let host = Arc::new(Host::default());
    let turn = turn(
        &client,
        &host,
        &["describe_app_interface", "call_app_event"],
        Vec::new(),
    )
    .await;

    assert!(turn.answer.is_ok());
    assert!(host.at("call:call_app_event a-1") >= host.at("done:describe_app_interface a-1"));
    assert_eq!(
        host.received("call_app_event"),
        json!({"app_id": "a-1", "event_id": "a-1-event", "note": "costs $1.50"})
    );
}

#[tokio::test(start_paused = true)]
async fn a_reference_that_names_nothing_fails_only_its_own_call() {
    let mut round = call(
        "describe",
        "describe_app_interface",
        json!({"app_id": "a-1", "event_id": "e-1"}),
    );
    round.extend(call(
        "missing",
        "call_app_event",
        json!({"app_id": "$1.missing"}),
    ));
    round.extend(call(
        "forward",
        "call_app_event",
        json!({"app_id": "$4.app_id"}),
    ));
    round.extend(call("inventory", "list_apps", json!({"query": "all"})));
    let client = paced(vec![round, text("Done.")]);
    let host = Arc::new(Host::default());
    let turn = turn(
        &client,
        &host,
        &["describe_app_interface", "call_app_event", "list_apps"],
        Vec::new(),
    )
    .await;

    assert!(turn.answer.is_ok());
    let results = sent(&client, 1);
    assert_eq!(results.matches("call_reference_unresolved").count(), 2);
    assert!(results.contains("Its result has: status, app_id, events."));
    assert!(results.contains("only the calls before this one (1 to 2)"));
    assert_eq!(host.count("call:describe_app_interface a-1"), 1);
    assert_eq!(host.count("call:list_apps all"), 1);
    assert!(
        host.arguments
            .lock()
            .unwrap()
            .iter()
            .all(|(name, _)| name != "call_app_event")
    );
    assert_eq!(
        result_ids(&turn_requests(&client)[1]),
        ["describe", "missing", "forward", "inventory"]
    );
}

#[test]
fn a_reference_to_the_board_call_lifts_the_same_round_guard() {
    let tool_call = |id: &str, name: &str, arguments: Value| {
        ToolCall::new(id.into(), ToolFunction::new(name.into(), arguments))
    };
    let calls = vec![
        tool_call(
            "board",
            "flowpilot_board",
            json!({"app_id": "a", "mode": "edit"}),
        ),
        tool_call(
            "event",
            "upsert_event",
            json!({"app_id": "a", "board_id": "$1.board_id", "node_id": "$1.event_nodes.0.id"}),
        ),
    ];
    let masked: Vec<Value> = calls
        .iter()
        .map(|call| call_refs::masked(&call.function.arguments))
        .collect();
    let related = |dependencies: &[usize]| {
        round_has_related_call(
            1,
            &calls,
            &masked,
            dependencies,
            is_related_editing_board_call,
        )
    };
    assert!(related(&[]));
    assert!(!related(&[0]));
    assert!(
        same_round_workflow_event_guard_result(
            "upsert_event",
            &calls[1].function.arguments,
            related(&[0])
        )
        .is_none()
    );
}

#[test]
fn image_view_runs_beside_every_lane_and_surface_events_make_one_quoted_note() {
    assert_eq!(
        platform_tool_serialization_lane(IMAGE_VIEW_TOOL, &json!({})),
        None
    );
    assert_eq!(surface_events_note(&[" ".into()]), None);
    let note = surface_events_note(&["Tab 2 opened example.com.".into(), "".into()]).unwrap();
    assert!(note.starts_with(SURFACE_NOTE_LEAD));
    assert!(note.ends_with("[\"Tab 2 opened example.com.\"]"));
}

#[tokio::test(start_paused = true)]
async fn prefetch_reads_at_most_three_calls_within_its_limits() {
    let host = Arc::new(Host::asking("describe_app_interface", Clearance::Asks));
    let bridge: Arc<dyn PlatformToolBridge> = host.clone();
    let runner = EarlyRunner::new(
        &bridge,
        None,
        &Arc::new(WebResearchSession::new("")),
        &WebAccess::default(),
    );
    let advertised: HashSet<String> = ["list_apps", "call_app_event", "describe_app_interface"]
        .map(String::from)
        .into();
    let read = |arguments: Value| ("list_apps".to_string(), arguments);
    let slow = json!({"query": "slow", "delay_ms": 60_000});
    let gated = (
        "describe_app_interface".to_string(),
        json!({"app_id": "gated"}),
    );
    let mut cache = ResultCache::default();
    cache.prefetch(
        vec![
            ("call_app_event".into(), json!({"app_id": "a-1"})),
            (MEMORY_SEARCH_TOOL.into(), json!({"query": "unadvertised"})),
            gated.clone(),
            read(json!({"query": "alpha"})),
            read(json!({"query": "alpha"})),
            read(slow.clone()),
            read(json!({"query": "fourth"})),
        ],
        &runner,
        &advertised,
        false,
    );
    assert_eq!(cache.running().len(), 3);
    futures::future::join_all(cache.running()).await;
    let mut take =
        |(name, arguments): (String, Value)| cache.take(&CallKey::of(&name, &arguments), false);
    let alpha = take(read(json!({"query": "alpha"}))).unwrap().result.await;
    assert!(alpha.unwrap().contains("inventory alpha"));
    assert_eq!(
        take(read(slow)).unwrap().result.await,
        None,
        "a read past the timeout is dropped"
    );
    assert!(take(read(json!({"query": "fourth"}))).is_none());
    assert_eq!(
        take(gated).unwrap().result.await,
        None,
        "a read the gate would ask about does not run"
    );
    assert_eq!(host.count("clearance:describe_app_interface"), 1);
    assert_eq!(host.count("call:describe_app_interface gated"), 0);
    assert_eq!(host.count("call:list_apps alpha"), 1);
    assert_eq!(host.count("done:list_apps slow"), 0);
    assert_eq!(host.count("call:list_apps fourth"), 0);
    assert_eq!(host.count("call:call_app_event a-1"), 0);

    let large = read(json!({"query": "large", "bytes": MAX_PREFETCH_BYTES}));
    let mut cache = ResultCache::default();
    cache.prefetch(vec![large.clone()], &runner, &advertised, false);
    futures::future::join_all(cache.running()).await;
    assert_eq!(host.count("done:list_apps large"), 1);
    assert_eq!(
        cache
            .take(&CallKey::of(&large.0, &large.1), false)
            .unwrap()
            .result
            .await,
        None,
        "a result over the byte cap is dropped"
    );
}

#[tokio::test(start_paused = true)]
async fn a_prefetched_read_answers_the_identical_call_and_never_enters_the_prompt() {
    let client = paced(vec![
        call("read", "list_apps", json!({"query": "alpha"})),
        text("Done."),
    ]);
    let host = Arc::new(Host::default());
    let turn = turn(
        &client,
        &host,
        &["list_apps"],
        vec![("list_apps".into(), json!({"query": "alpha"}))],
    )
    .await;

    assert!(turn.answer.as_ref().unwrap().ends_with("Done."));
    assert_eq!(host.count("call:list_apps alpha"), 1);
    assert!(host.at("call:list_apps alpha") < client.finished_at(0));
    assert!(!sent(&client, 0).contains("inventory alpha"));
    assert!(sent(&client, 1).contains("inventory alpha"));
}

#[tokio::test(start_paused = true)]
async fn warm_ups_run_beside_the_stream_and_never_hold_it() {
    let host = Arc::new(Host {
        stall_warmups: true,
        ..Host::default()
    });
    let mut reply = streamed_call("read", "list_apps", json!({"query": "alpha"}), 2);
    reply.extend(streamed_call(
        "run",
        "call_app_event",
        json!({"app_id": "a-1", "event_id": "e-1"}),
        3,
    ));
    let chunks = reply.len() as u32 + 1;
    let client = paced(vec![reply, text("Done.")]);
    let started = Clock::now();
    let turn = turn(&client, &host, &["list_apps", "call_app_event"], Vec::new()).await;

    assert!(turn.answer.as_ref().unwrap().ends_with("Done."));
    assert!(
        client.finished_at(0) - started <= PACE * chunks + Duration::from_millis(5),
        "a stalled warm-up held the stream back"
    );
    assert_eq!(host.count("prewarm:list_apps"), 1);
    assert_eq!(host.count("prewarm:call_app_event"), 1);
    assert_eq!(host.count("prewarm_call:call_app_event"), 1);
    assert_eq!(host.count("prewarm_call:list_apps"), 0);
    assert!(host.at("prewarm_call:call_app_event") < client.finished_at(0));
    assert!(host.at("call:list_apps alpha") < client.finished_at(0));
}

#[tokio::test(start_paused = true)]
async fn only_calls_of_the_reply_reach_the_trail_each_once() {
    let mut reply = streamed_call(
        "used",
        "describe_app_interface",
        json!({"app_id": "crm", "event_id": "e-1"}),
        2,
    );
    reply.extend(begun(
        "revised",
        "describe_app_interface",
        &json!({"app_id": "old", "event_id": "e-1"}),
    ));
    reply.extend(words("checking the rest "));
    reply.extend(call(
        "revised",
        "describe_app_interface",
        json!({"app_id": "new", "event_id": "e-1"}),
    ));
    reply.extend(call("prefetched", "list_apps", json!({"query": "kept"})));
    let client = paced(vec![reply, text("Done.")]);
    let host = Arc::new(Host::default());
    let trail = ToolTrail::new(None);
    let turn = run(
        copilot(&["list_apps", "describe_app_interface"]).with_prefetch(vec![
            ("list_apps".into(), json!({"query": "kept"})),
            ("list_apps".into(), json!({"query": "unused"})),
        ]),
        &client,
        Arc::new(TrailBridge::new(trail.clone(), host.clone())),
    )
    .await;

    assert!(turn.answer.as_ref().unwrap().ends_with("Done."));
    for ran in [
        "describe_app_interface crm",
        "describe_app_interface old",
        "describe_app_interface new",
        "list_apps kept",
        "list_apps unused",
    ] {
        assert_eq!(host.count(&format!("call:{ran}")), 1, "{ran}");
    }
    let mut recorded: Vec<String> = trail
        .calls()
        .iter()
        .map(|call| label(&call.name, &call.arguments))
        .collect();
    recorded.sort();
    assert_eq!(
        recorded,
        [
            "describe_app_interface crm",
            "describe_app_interface new",
            "list_apps kept",
        ]
    );
}

#[tokio::test(start_paused = true)]
async fn a_promoted_workflow_is_listed_after_the_tools_and_runs_through_its_bridge() {
    let bot = BotRunContext {
        capabilities: BotCapability::ALL.to_vec(),
        selected_app_ids: ["crm".to_string()].into(),
        workflow_tools: vec![WorkflowTool {
            name: "wf_invoice".into(),
            description: "Invoices an order.".into(),
            app_id: "crm".into(),
            event_id: "event-invoice".into(),
            input_schema: json!({"type": "object", "properties": {"order": {"type": "string"}}})
                .to_string(),
        }],
        ..BotRunContext::default()
    };
    let promoted = || PromotedTools::for_turn(&bot, true, &["list_apps"]);
    assert!(!promoted().is_empty());
    let host = Arc::new(Host::default());
    let invoicing = paced(vec![
        call("invoice", "wf_invoice", json!({"order": "o-1"})),
        text("Invoiced."),
    ]);
    let idle = paced(vec![text("Nothing to do.")]);
    for client in [&invoicing, &idle] {
        let turn = run(
            copilot(&["list_apps"]).with_extra_tools(promoted().definitions()),
            client,
            Arc::new(WorkflowBridge::new(None, None, promoted(), host.clone())),
        )
        .await;
        assert!(turn.answer.is_ok());
    }

    let received = host.received("call_app_event");
    assert_eq!(received["event_id"], "event-invoice");
    assert_eq!(received["payload"], json!({"order": "o-1"}));
    assert_eq!(received[WORKFLOW_TOOL_FIELD], "wf_invoice");
    let tools = |client: &Client, request: usize| {
        serde_json::to_string(&turn_requests(client)[request].tools).unwrap()
    };
    let names: Vec<String> = turn_requests(&invoicing)[0]
        .tools
        .iter()
        .map(|tool| tool.name.clone())
        .collect();
    assert_eq!(names.last().map(String::as_str), Some("wf_invoice"));
    assert!(names.contains(&"list_apps".to_string()));
    assert_eq!(tools(&invoicing, 0), tools(&invoicing, 1));
    assert_eq!(tools(&invoicing, 0), tools(&idle, 0));
}

#[path = "platform_l1c_tests.rs"]
mod l1c;
