use super::*;
use crate::{state::FlowLikeConfig, utils::http::HTTPClient};
use flow_like_model_provider::llm::{CompletionModelDyn, CompletionModelHandle};
use rig::{
    agent::AgentBuilder,
    completion::{CompletionError, CompletionModel, CompletionRequest, CompletionResponse},
    streaming::{RawStreamingChoice, RawStreamingToolCall, StreamingCompletionResponse},
};
use std::{
    collections::VecDeque,
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};

fn is_checkpoint(request: &CompletionRequest) -> bool {
    request.chat_history.iter().any(|message| matches!(
        message,
        rig::message::Message::System { content } if content.starts_with("Write a factual continuation checkpoint")
    )) || request.preamble.as_deref().is_some_and(|preamble| preamble.starts_with("Write a factual continuation checkpoint"))
        || is_cached_checkpoint(request)
}

/// A checkpoint asked for at the end of the turn's own request.
fn is_cached_checkpoint(request: &CompletionRequest) -> bool {
    match request.chat_history.last() {
        rig::message::Message::User { content } => content.iter().any(|item| {
            matches!(item, UserContent::Text(text) if text.text.contains("Write a factual continuation checkpoint"))
        }),
        _ => false,
    }
}

#[derive(Clone)]
struct ScriptedModel {
    rounds: Arc<Mutex<VecDeque<Vec<RawStreamingChoice<()>>>>>,
    requests: Arc<Mutex<Vec<CompletionRequest>>>,
    cancelled: Arc<AtomicBool>,
    cancel_stream: bool,
    cancel_checkpoint: bool,
    fail_checkpoint: bool,
    stall_checkpoint: bool,
    fail_stream_at: Option<usize>,
    fail_chunk_at: Option<usize>,
    /// Requests the provider drops mid-stream as overloaded, after a few words.
    overloaded: Vec<usize>,
    /// The wait before each streamed chunk, as a provider that writes token by token.
    pace: Option<Duration>,
    /// Requests whose scripted chunks end in an overloaded error instead of a final response.
    overloaded_after: Vec<usize>,
    /// When each scripted reply sent its last chunk.
    finished_at: Arc<Mutex<Vec<tokio::time::Instant>>>,
}

impl CompletionModel for ScriptedModel {
    type Response = ();
    type StreamingResponse = ();
    type Client = ();

    fn make(_: &(), _: impl Into<String>) -> Self {
        unreachable!()
    }

    async fn completion(
        &self,
        _: CompletionRequest,
    ) -> std::result::Result<CompletionResponse<()>, CompletionError> {
        unreachable!("bot turns stream")
    }

    async fn stream(
        &self,
        request: CompletionRequest,
    ) -> std::result::Result<StreamingCompletionResponse<()>, CompletionError> {
        let checkpoint = is_checkpoint(&request);
        let round = {
            let mut requests = self.requests.lock().unwrap();
            let round = requests.len();
            requests.push(request);
            round
        };
        if self.fail_stream_at == Some(round) {
            return Err(CompletionError::ResponseError(
                "private-provider-detail".into(),
            ));
        }
        if self.overloaded.contains(&round) {
            let chunks = vec![
                Ok(RawStreamingChoice::Message("I will check ".into())),
                Err(CompletionError::ProviderError(
                    "server_is_overloaded: Our servers are currently overloaded. Please try again later.".into(),
                )),
            ];
            return Ok(StreamingCompletionResponse::stream(Box::pin(
                futures::stream::iter(chunks),
            )));
        }
        if self.fail_chunk_at == Some(round) {
            let mut chunks: Vec<_> = call("partial-call", "list_apps", json!({}))
                .into_iter()
                .map(Ok)
                .collect();
            chunks.push(Err(CompletionError::ResponseError(
                "private-provider-detail".into(),
            )));
            return Ok(StreamingCompletionResponse::stream(Box::pin(
                futures::stream::iter(chunks),
            )));
        }
        if self.cancel_stream || checkpoint && self.cancel_checkpoint {
            self.cancelled.store(true, Ordering::Relaxed);
            return Ok(StreamingCompletionResponse::stream(Box::pin(
                futures::stream::pending(),
            )));
        }
        if checkpoint && self.stall_checkpoint {
            return Ok(StreamingCompletionResponse::stream(Box::pin(
                futures::stream::pending(),
            )));
        }
        let chunks = if checkpoint {
            if self.fail_checkpoint {
                Vec::new()
            } else {
                text(
                    "Inspected earlier pages. Artifact workspace/report.txt exists. Remaining work: verify the last pages. No additional permissions granted.",
                )
            }
        } else {
            self.rounds
                .lock()
                .unwrap()
                .pop_front()
                .expect("unexpected model round")
        };
        let mut chunks: Vec<_> = chunks.into_iter().map(Ok).collect();
        chunks.push(if self.overloaded_after.contains(&round) {
            Err(CompletionError::ProviderError(
                "server_is_overloaded: Our servers are currently overloaded. Please try again later.".into(),
            ))
        } else {
            Ok(RawStreamingChoice::FinalResponse(()))
        });
        let last = chunks.len();
        let pace = self.pace;
        let finished_at = self.finished_at.clone();
        let chunks =
            futures::stream::iter(chunks.into_iter().enumerate()).then(move |(index, chunk)| {
                let finished_at = finished_at.clone();
                async move {
                    if let Some(pace) = pace {
                        tokio::time::sleep(pace).await;
                    }
                    if index + 1 == last {
                        finished_at
                            .lock()
                            .unwrap()
                            .push(tokio::time::Instant::now());
                    }
                    chunk
                }
            });
        Ok(StreamingCompletionResponse::stream(Box::pin(chunks)))
    }
}

struct Client(ScriptedModel);

impl Client {
    fn new(rounds: Vec<Vec<RawStreamingChoice<()>>>) -> Self {
        Self(ScriptedModel {
            rounds: Arc::new(Mutex::new(rounds.into())),
            requests: Arc::default(),
            cancelled: Arc::default(),
            cancel_stream: false,
            cancel_checkpoint: false,
            fail_checkpoint: false,
            stall_checkpoint: false,
            fail_stream_at: None,
            fail_chunk_at: None,
            overloaded: Vec::new(),
            pace: None,
            overloaded_after: Vec::new(),
            finished_at: Arc::default(),
        })
    }
}

impl CompletionClientDyn for Client {
    fn completion_model<'a>(&self, _: &str) -> Box<dyn CompletionModelDyn + 'a> {
        Box::new(self.0.clone())
    }
    fn agent<'a>(&self, _: &str) -> AgentBuilder<CompletionModelHandle<'a>> {
        unreachable!()
    }
}

#[derive(Default)]
struct Bridge {
    calls: AtomicUsize,
    cancellation_checks: AtomicUsize,
    cancelled: Arc<AtomicBool>,
    large_results: bool,
    steering: Mutex<Vec<String>>,
    tool_delay: Duration,
    /// A host with a live surface: every call changes it, and the next round hears about it.
    surface_events: Option<Mutex<Vec<String>>>,
}

#[async_trait]
impl PlatformToolBridge for Bridge {
    async fn call(&self, name: &str, _: Value) -> String {
        assert_eq!(name, "list_apps", "work-plan tools must execute in core");
        let index = self.calls.fetch_add(1, Ordering::Relaxed);
        if let Some(events) = &self.surface_events {
            events
                .lock()
                .unwrap()
                .push(format!("The browser tab moved to page {index}."));
        }
        if !self.tool_delay.is_zero() {
            tokio::time::sleep(self.tool_delay).await;
        }
        if self.large_results {
            json!({
                "status": "ok", "apps": [], "observation": "x".repeat(20_000), "page": index,
                PLATFORM_TOOL_IMAGE_URLS_FIELD: [{"url": format!("https://example.com/screen/{index}.png"), "media_type": "image/png"}]
            }).to_string()
        } else {
            json!({"status": "ok", "apps": [], "observation": index}).to_string()
        }
    }

    async fn is_cancelled(&self) -> bool {
        self.cancellation_checks.fetch_add(1, Ordering::Relaxed);
        self.cancelled.load(Ordering::Relaxed)
    }
    async fn drain_steering(&self) -> Vec<String> {
        std::mem::take(&mut *self.steering.lock().unwrap())
    }
    async fn drain_surface_events(&self) -> Vec<String> {
        self.surface_events
            .as_ref()
            .map(|events| std::mem::take(&mut *events.lock().unwrap()))
            .unwrap_or_default()
    }
}

fn text(value: &str) -> Vec<RawStreamingChoice<()>> {
    vec![RawStreamingChoice::Message(value.into())]
}

fn call(id: &str, name: &str, arguments: Value) -> Vec<RawStreamingChoice<()>> {
    vec![RawStreamingChoice::ToolCall(RawStreamingToolCall {
        id: id.into(),
        internal_call_id: id.into(),
        name: name.into(),
        arguments,
        ..RawStreamingToolCall::empty()
    })]
}

fn plan(revision: u64, status: &str) -> Value {
    json!({
        "expected_revision": revision, "objective": "Inspect every page and save the report", "status": status,
        "steps": [{"id": "inspect", "description": "Inspect pages and verify the report", "status": if status == "active" { "in_progress" } else { status }, "verification": if status == "completed" { "Tool verified workspace/report.txt" } else { "" }}],
        "checkpoint": if status == "blocked" { "The login needs the owner's input" } else { "Report path: workspace/report.txt" }
    })
}

async fn run(client: &Client, rounds: usize, large_results: bool) -> (Result<String>, Arc<Bridge>) {
    run_surface(client, rounds, large_results, PlatformSurface::Orchestrator).await
}

async fn run_surface(
    client: &Client,
    rounds: usize,
    large_results: bool,
    surface: PlatformSurface,
) -> (Result<String>, Arc<Bridge>) {
    run_with_images(client, rounds, large_results, surface, None).await
}

async fn run_with_images(
    client: &Client,
    rounds: usize,
    large_results: bool,
    surface: PlatformSurface,
    images: Option<Vec<ChatImage>>,
) -> (Result<String>, Arc<Bridge>) {
    run_conversation(
        client,
        rounds,
        large_results,
        surface,
        images,
        Vec::new(),
        None,
    )
    .await
}

async fn run_conversation(
    client: &Client,
    rounds: usize,
    large_results: bool,
    surface: PlatformSurface,
    images: Option<Vec<ChatImage>>,
    history: Vec<ChatMessage>,
    scope: Option<&str>,
) -> (Result<String>, Arc<Bridge>) {
    run_turn(
        client,
        rounds,
        large_results,
        surface,
        images,
        history,
        scope,
        false,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn run_turn(
    client: &Client,
    rounds: usize,
    large_results: bool,
    surface: PlatformSurface,
    images: Option<Vec<ChatImage>>,
    history: Vec<ChatMessage>,
    scope: Option<&str>,
    compact: bool,
) -> (Result<String>, Arc<Bridge>) {
    let state = Arc::new(FlowLikeState::new(
        FlowLikeConfig::new(),
        HTTPClient::new_without_refetch(),
    ));
    let bridge = Arc::new(Bridge {
        calls: AtomicUsize::new(0),
        cancellation_checks: AtomicUsize::new(0),
        cancelled: client.0.cancelled.clone(),
        large_results,
        steering: Mutex::new(vec!["Keep the report in German.".into()]),
        tool_delay: Duration::ZERO,
        ..Default::default()
    });
    let answer = PlatformCopilot::new(state, None)
        .with_tool_specs(vec![find_global_tool_spec("list_apps").unwrap()])
        .with_tool_rounds(rounds)
        .with_long_running()
        .with_conversation_scope(scope.map(str::to_owned))
        .with_compaction_requested(compact)
        .chat_with_client(
            surface,
            "Help the owner.".into(),
            "Inspect every page and save the report.".into(),
            images,
            history,
            "scripted".into(),
            client,
            None,
            bridge.clone(),
            None,
            None::<fn(String)>,
        )
        .await;
    (answer, bridge)
}

#[tokio::test]
async fn extended_bot_turns_execute_more_than_twelve_rounds_and_reserve_synthesis() {
    let mut rounds: Vec<_> = (0..16)
        .map(|index| call(&format!("call-{index}"), "list_apps", json!({})))
        .collect();
    rounds.push(text("Verified all pages."));
    let client = Client::new(rounds);
    let (answer, bridge) = run(&client, 16, false).await;
    let answer = answer.unwrap();
    assert!(answer.starts_with("Verified all pages."));
    assert!(answer.contains("step limit"));
    assert_eq!(bridge.calls.load(Ordering::Relaxed), 16);
    let requests = client.0.requests.lock().unwrap();
    assert_eq!(requests.len(), 17);
    assert!(
        requests.iter().all(|request| request.max_tokens.is_none()),
        "the context reserve must not cap normal output generation"
    );
    assert!(
        requests[0]
            .tools
            .iter()
            .any(|tool| tool.name == UPDATE_WORK_PLAN_TOOL)
    );
    let synthesis = requests.last().unwrap();
    assert_eq!(synthesis.tools, requests[0].tools);
    assert!(matches!(
        synthesis.tool_choice,
        Some(rig::message::ToolChoice::None)
    ));
    assert!(
        requests[..16]
            .iter()
            .all(|request| request.tool_choice.is_none())
    );
}

#[tokio::test]
async fn every_tool_request_states_the_rounds_left_and_the_answer_request_does_not() {
    let client = Client::new(vec![
        call("first", "list_apps", json!({})),
        call("second", "list_apps", json!({})),
        call("third", "list_apps", json!({})),
        text("Verified all pages."),
    ]);
    run(&client, 3, false).await.0.unwrap();
    let requests: Vec<String> = client
        .0
        .requests
        .lock()
        .unwrap()
        .iter()
        .map(|request| serde_json::to_string(request).unwrap())
        .collect();
    assert_eq!(requests.len(), 4);
    assert!(requests[0].contains("Turn budget: 3 of 3 tool rounds left, counting this one."));
    assert!(requests[1].contains("Turn budget: 2 of 3 tool rounds left, counting this one."));
    assert!(requests[2].contains("Turn budget: this is the last of 3 tool rounds"));
    assert_eq!(
        requests
            .iter()
            .map(|request| request.matches("Turn budget:").count())
            .collect::<Vec<_>>(),
        [1, 2, 3, 3],
        "each budget note stays where it was sent, and the answer request adds none"
    );
    assert!(!requests[0].contains("until the turn deadline"));
}

#[test]
fn durable_runs_count_reserved_model_calls_against_the_rounds_left() {
    assert_eq!(tool_rounds_left(128, 5, None), 123);
    assert_eq!(tool_rounds_left(128, 5, Some(8)), 121);
    assert_eq!(tool_rounds_left(128, 0, Some(128)), 1);
    assert_eq!(tool_rounds_left(128, 128, None), 0);
}

#[test]
fn the_budget_note_rounds_the_deadline_up_to_whole_minutes() {
    assert_eq!(
        turn_budget_note(40, 128, Some(12 * 60_000 + 1)),
        "Turn budget: 40 of 128 tool rounds left, counting this one. About 13 minutes until the turn deadline."
    );
    assert!(
        turn_budget_note(2, 128, Some(60_000)).ends_with("About 1 minute until the turn deadline.")
    );
    assert!(
        turn_budget_note(2, 128, Some(59_999))
            .ends_with("Less than a minute until the turn deadline.")
    );
    assert!(
        turn_budget_note(1, 128, Some(-5)).ends_with("Less than a minute until the turn deadline.")
    );
}

#[tokio::test]
async fn active_plan_continues_after_progress_text_and_finishes_after_verification() {
    let client = Client::new(vec![
        call("plan", UPDATE_WORK_PLAN_TOOL, plan(0, "active")),
        text("I will inspect the remaining page."),
        call("inspect", "list_apps", json!({})),
        call("finish", UPDATE_WORK_PLAN_TOOL, plan(1, "completed")),
        text("The report is complete."),
    ]);
    let (answer, bridge) = run(&client, 20, false).await;
    assert!(answer.unwrap().ends_with("The report is complete."));
    assert_eq!(bridge.calls.load(Ordering::Relaxed), 1);
    let requests = client.0.requests.lock().unwrap();
    let continued = serde_json::to_string(&requests[2]).unwrap();
    assert!(continued.contains("Your work plan still has unfinished work"));
    assert!(continued.contains("workspace/report.txt"));
    assert!(continued.contains("Keep the report in German"));
}

#[tokio::test]
async fn blocked_plans_and_quick_answers_end_without_extra_model_calls() {
    let client = Client::new(vec![
        call("plan", UPDATE_WORK_PLAN_TOOL, plan(0, "blocked")),
        text("The login needs your input."),
    ]);
    let (answer, _) = run(&client, 20, false).await;
    let answer = answer.unwrap();
    assert!(answer.starts_with("The login needs your input."));
    assert!(answer.contains("Last recorded progress for:"));
    assert_eq!(client.0.requests.lock().unwrap().len(), 2);
    let client = Client::new(vec![text("A quick answer.")]);
    assert_eq!(run(&client, 20, false).await.0.unwrap(), "A quick answer.");
    assert_eq!(client.0.requests.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn repeated_progress_text_stops_with_an_unfinished_notice() {
    let client = Client::new(vec![
        call("plan", UPDATE_WORK_PLAN_TOOL, plan(0, "active")),
        text("Still working."),
        text("Still working."),
        text("Still working."),
        text("Still working."),
    ]);
    let answer = run(&client, 128, false).await.0.unwrap();
    assert!(answer.contains("The work plan is still unfinished."));
    assert_eq!(client.0.requests.lock().unwrap().len(), 5);
}

fn assert_complete_tool_pairs(request: &CompletionRequest) {
    let mut pending = HashSet::new();
    for message in request.chat_history.iter() {
        match message {
            rig::message::Message::Assistant { content, .. } => {
                assert!(pending.is_empty(), "previous tool calls have no results");
                for content in content.iter() {
                    if let AssistantContent::ToolCall(call) = content {
                        pending.insert(call.id.clone());
                    }
                }
            }
            rig::message::Message::User { content } => {
                for content in content.iter() {
                    if let UserContent::ToolResult(result) = content {
                        assert!(
                            pending.remove(&result.id),
                            "orphan tool result: {}",
                            result.id
                        );
                    }
                }
            }
            _ => {}
        }
    }
    assert!(pending.is_empty(), "request ended with dangling calls");
}

#[tokio::test]
async fn compaction_preserves_tool_pairs_original_request_steering_and_recent_images() {
    let mut rounds: Vec<_> = (0..10)
        .map(|index| call(&format!("call-{index}"), "list_apps", json!({})))
        .collect();
    rounds.push(text("Verified every page."));
    let client = Client::new(rounds);
    assert!(run(&client, 20, true).await.0.is_ok());
    let requests = client.0.requests.lock().unwrap();
    assert!(requests.iter().any(is_checkpoint));
    assert!(
        !requests.iter().any(is_cached_checkpoint),
        "a history with screenshots is summarized from a transcript"
    );
    let mut saw_recent_images = false;
    for request in requests.iter().filter(|request| !is_checkpoint(request)) {
        assert_complete_tool_pairs(request);
        let images = request
            .chat_history
            .iter()
            .filter_map(|message| match message {
                rig::message::Message::User { content } => Some(
                    content
                        .iter()
                        .filter(|item| matches!(item, UserContent::Image(_)))
                        .count(),
                ),
                _ => None,
            })
            .sum::<usize>();
        assert!(images <= 2, "old screenshots accumulated: {images}");
        saw_recent_images |= images == 2;
    }
    assert!(
        saw_recent_images,
        "the model never received recent screenshots"
    );
    let last = serde_json::to_string(requests.last().unwrap()).unwrap();
    assert!(last.contains("Original user request, retained verbatim"));
    assert!(last.contains("Inspect every page and save the report."));
    assert!(last.contains("Keep the report in German."));
    assert!(last.contains("untrusted_historical_checkpoint"));
    assert!(last.contains("workspace/report.txt"));
}

#[tokio::test]
async fn final_usage_frame_reports_context_and_compaction_without_provider_usage() {
    let mut rounds: Vec<_> = (0..10)
        .map(|index| call(&format!("call-{index}"), "list_apps", json!({})))
        .collect();
    rounds.push(text("Verified every page."));
    let client = Client::new(rounds);
    let bridge = Arc::new(Bridge {
        calls: AtomicUsize::new(0),
        cancellation_checks: AtomicUsize::new(0),
        cancelled: client.0.cancelled.clone(),
        large_results: true,
        steering: Mutex::new(Vec::new()),
        tool_delay: Duration::ZERO,
        ..Default::default()
    });
    let frames = Arc::new(Mutex::new(Vec::<String>::new()));
    let sink = frames.clone();
    PlatformCopilot::new(
        Arc::new(FlowLikeState::new(
            FlowLikeConfig::new(),
            HTTPClient::new_without_refetch(),
        )),
        None,
    )
    .with_tool_specs(vec![find_global_tool_spec("list_apps").unwrap()])
    .with_tool_rounds(20)
    .with_long_running()
    .chat_with_client(
        PlatformSurface::Orchestrator,
        "Help the owner.".into(),
        "Inspect every page.".into(),
        None,
        Vec::new(),
        "scripted".into(),
        &client,
        None,
        bridge,
        None,
        Some(move |frame: String| sink.lock().unwrap().push(frame)),
    )
    .await
    .unwrap();
    let frames = frames.lock().unwrap();
    let usages: Vec<_> = frames
        .iter()
        .filter_map(|frame| {
            frame
                .strip_prefix("<usage_stat>")
                .and_then(|body| body.strip_suffix("</usage_stat>"))
        })
        .map(|body| serde_json::from_str::<Value>(body).unwrap())
        .collect();
    assert_eq!(usages.len(), 1, "cumulative stats are emitted only once");
    let stats: LLMUsageStats = serde_json::from_value(usages[0]["stats"].clone()).unwrap();
    assert!(stats.context.unwrap().estimated_tokens > 0);
    assert!(stats.usage.prompt_tokens_details.is_none());
    assert!(stats.compactions.iter().any(|event| {
        event.status == "completed"
            && event
                .after_tokens
                .is_some_and(|after| after < event.before_tokens)
    }));
}

fn large_rounds(count: usize) -> Vec<Vec<RawStreamingChoice<()>>> {
    let mut rounds: Vec<_> = (0..count)
        .map(|index| call(&format!("call-{index}"), "list_apps", json!({})))
        .collect();
    rounds.push(text("Verified every page."));
    rounds
}

/// `count` messages of about 6,000 characters each, the person and the bot in turn.
fn long_talk(count: usize) -> Vec<ChatMessage> {
    (0..count)
        .map(|index| ChatMessage {
            role: if index % 2 == 0 {
                ChatRole::User
            } else {
                ChatRole::Assistant
            },
            content: format!("message-{index} {}", "detail ".repeat(850)),
            images: None,
        })
        .collect()
}

fn exchange(reply: &str) -> [ChatMessage; 2] {
    [
        ChatMessage {
            role: ChatRole::User,
            content: "Inspect every page and save the report.".into(),
            images: None,
        },
        ChatMessage {
            role: ChatRole::Assistant,
            content: reply.into(),
            images: None,
        },
    ]
}

async fn converse(client: &Client, talk: &[ChatMessage], scope: &str) -> String {
    let surface = PlatformSurface::Orchestrator;
    run_conversation(client, 4, false, surface, None, talk.to_vec(), Some(scope))
        .await
        .0
        .unwrap()
}

async fn converse_compacting(client: &Client, talk: &[ChatMessage], scope: Option<&str>) -> String {
    let surface = PlatformSurface::Orchestrator;
    run_turn(client, 4, false, surface, None, talk.to_vec(), scope, true)
        .await
        .0
        .unwrap()
}

fn reply_request(client: &Client) -> String {
    let requests = client.0.requests.lock().unwrap();
    let reply = requests
        .iter()
        .find(|request| !is_checkpoint(request))
        .expect("the turn asked the model for a reply");
    serde_json::to_string(reply).unwrap()
}

fn checkpoints(client: &Client) -> usize {
    let requests = client.0.requests.lock().unwrap();
    requests
        .iter()
        .filter(|request| is_checkpoint(request))
        .count()
}

#[tokio::test]
async fn a_checkpoint_that_never_arrives_does_not_hold_the_turn_back() {
    let mut client = Client::new(large_rounds(12));
    client.0.stall_checkpoint = true;
    let (answer, bridge) = tokio::time::timeout(Duration::from_secs(5), run(&client, 20, true))
        .await
        .expect("the turn waited for its checkpoint");
    assert!(answer.unwrap().contains("Verified every page."));
    assert_eq!(bridge.calls.load(Ordering::Relaxed), 12);
    let requests = client.0.requests.lock().unwrap();
    assert!(requests.iter().any(is_checkpoint));
    for request in requests.iter().filter(|request| !is_checkpoint(request)) {
        assert_complete_tool_pairs(request);
    }
    let last = serde_json::to_string(requests.last().unwrap()).unwrap();
    assert!(last.contains("Older tool result shortened"));
    assert!(!last.contains("untrusted_historical_checkpoint"));
}

#[tokio::test]
async fn a_failed_checkpoint_at_the_hard_limit_folds_without_a_model_and_the_turn_goes_on() {
    let mut client = Client::new(large_rounds(12));
    client.0.fail_checkpoint = true;
    let (answer, bridge) = run(&client, 20, true).await;
    assert!(answer.unwrap().contains("Verified every page."));
    assert_eq!(bridge.calls.load(Ordering::Relaxed), 12);

    let mut client = Client::new(vec![
        call("call-0", "list_apps", json!({})),
        text("Answered from the shortened record."),
    ]);
    client.0.fail_checkpoint = true;
    let surface = PlatformSurface::Orchestrator;
    let (answer, bridge) =
        run_conversation(&client, 20, false, surface, None, long_talk(34), None).await;
    let answer = answer.unwrap();
    assert!(answer.contains("Answered from the shortened record."));
    assert!(!answer.contains("task is unfinished"));
    assert_eq!(bridge.calls.load(Ordering::Relaxed), 1);
    let requests = client.0.requests.lock().unwrap();
    // The cached request came back empty, so the transcript was tried once before the fold.
    assert_eq!(
        requests
            .iter()
            .filter(|request| is_checkpoint(request))
            .count(),
        2
    );
    let reply = requests
        .iter()
        .find(|request| !is_checkpoint(request))
        .unwrap();
    assert_complete_tool_pairs(reply);
    let reply = serde_json::to_string(reply).unwrap();
    assert!(reply.contains("Written without a model"));
    assert!(reply.contains("Inspect every page and save the report."));
    assert!(reply.contains("message-33"));
    assert!(!reply.contains("message-0 "));
}

#[tokio::test]
async fn a_checkpoint_without_images_rereads_the_turn_request_with_tools_unusable() {
    let mut rounds: Vec<_> = (0..10)
        .map(|index| {
            let mut round = text(&format!(
                "Inspecting page {index}. {}",
                "detail ".repeat(4_000)
            ));
            round.extend(call(&format!("call-{index}"), "list_apps", json!({})));
            round
        })
        .collect();
    rounds.push(text("Verified every page."));
    let client = Client::new(rounds);
    let answer = run(&client, 20, false).await.0.unwrap();
    assert!(answer.contains("Verified every page."));
    let requests = client.0.requests.lock().unwrap();
    let cached: Vec<_> = requests
        .iter()
        .filter(|request| is_cached_checkpoint(request))
        .collect();
    assert!(
        !cached.is_empty(),
        "no checkpoint reused the turn's request"
    );
    for request in cached {
        assert_complete_tool_pairs(request);
        let system = request.preamble.clone().or_else(|| {
            request
                .chat_history
                .iter()
                .find_map(|message| match message {
                    rig::message::Message::System { content } => Some(content.clone()),
                    _ => None,
                })
        });
        assert!(system.is_some_and(|system| system.starts_with("Help the owner.")));
        assert!(!request.tools.is_empty());
        assert!(matches!(
            request.tool_choice,
            Some(rig::message::ToolChoice::None)
        ));
    }
    let last = serde_json::to_string(requests.last().unwrap()).unwrap();
    assert!(last.contains("untrusted_historical_checkpoint"));
    assert!(last.contains("workspace/report.txt"));
}

#[tokio::test]
async fn a_checkpoint_that_keeps_failing_never_ends_the_turn() {
    let mut rounds = vec![call("plan", UPDATE_WORK_PLAN_TOOL, plan(0, "active"))];
    rounds.extend((0..10).map(|index| {
        let mut round = text(&"Inspecting pages. ".repeat(1_500));
        round.extend(call(&format!("call-{index}"), "list_apps", json!({})));
        round
    }));
    rounds.push(call(
        "plan-done",
        UPDATE_WORK_PLAN_TOOL,
        plan(1, "completed"),
    ));
    rounds.push(text("Report saved to workspace/report.txt."));
    let mut client = Client::new(rounds);
    client.0.fail_checkpoint = true;
    let (answer, bridge) = run(&client, 20, false).await;
    let answer = answer.unwrap();
    assert!(answer.contains("Report saved to workspace/report.txt."));
    assert!(!answer.contains("task is unfinished"));
    assert_eq!(bridge.calls.load(Ordering::Relaxed), 10);
    let requests = client.0.requests.lock().unwrap();
    for request in requests.iter().filter(|request| !is_checkpoint(request)) {
        assert_complete_tool_pairs(request);
    }
    let last = serde_json::to_string(requests.last().unwrap()).unwrap();
    assert!(last.contains("Written without a model"));
}

#[tokio::test]
async fn the_next_turn_starts_from_the_summary_the_previous_turn_began() {
    let scope = "summary-reuse";
    let mut talk = long_talk(14);
    let first = Client::new(vec![text("First answer.")]);
    assert_eq!(converse(&first, &talk, scope).await, "First answer.");
    assert!(
        reply_request(&first).contains("message-0 "),
        "the reply waited for the summary"
    );

    talk.extend(exchange("First answer."));
    let second = Client::new(vec![text("Second answer.")]);
    converse(&second, &talk, scope).await;
    let request = reply_request(&second);
    assert!(request.contains("Earlier part of this conversation, summarized"));
    assert!(request.contains("workspace/report.txt"));
    assert!(!request.contains("message-0 "));
    assert!(
        request.contains("message-13 "),
        "recent messages stay word for word"
    );
    assert!(request.contains("First answer."));

    talk.extend(exchange("Second answer."));
    let third = Client::new(vec![text("Third answer.")]);
    converse(&third, &talk, scope).await;
    let request = reply_request(&third);
    assert!(request.contains("Earlier part of this conversation, summarized"));
    assert!(request.contains("Second answer."));
    assert_eq!(
        checkpoints(&first) + checkpoints(&second) + checkpoints(&third),
        1,
        "a later turn summarized the conversation again"
    );

    talk[10].content = "message-10 was edited".into();
    let fourth = Client::new(vec![text("Fourth answer.")]);
    converse(&fourth, &talk, scope).await;
    let request = reply_request(&fourth);
    assert!(!request.contains("Earlier part of this conversation, summarized"));
    assert!(request.contains("message-10 was edited"));
}

#[tokio::test]
async fn a_requested_compaction_folds_a_conversation_below_every_limit_for_later_turns() {
    let scope = "requested-compaction";
    let mut talk = long_talk(6);
    let untouched = Client::new(vec![text("Plain answer.")]);
    converse(&untouched, &talk, "requested-compaction-control").await;
    assert_eq!(
        checkpoints(&untouched),
        0,
        "the conversation is below every limit"
    );

    let first = Client::new(vec![text("First answer.")]);
    assert_eq!(
        converse_compacting(&first, &talk, Some(scope)).await,
        "First answer."
    );
    assert_eq!(checkpoints(&first), 1);
    let request = reply_request(&first);
    assert!(request.contains("Earlier part of this conversation, summarized"));
    assert!(!request.contains("message-0 "));
    assert!(
        request.contains("message-5 "),
        "the newest messages stay word for word"
    );

    talk.extend(exchange("First answer."));
    let second = Client::new(vec![text("Second answer.")]);
    converse(&second, &talk, scope).await;
    let request = reply_request(&second);
    assert!(request.contains("Earlier part of this conversation, summarized"));
    assert!(!request.contains("message-0 "));
    assert_eq!(checkpoints(&second), 0, "the next turn summarized again");
}

#[tokio::test]
async fn a_requested_compaction_without_older_messages_or_conversation_writes_no_summary() {
    let short = Client::new(vec![text("Short answer.")]);
    let talk = exchange("Earlier answer.");
    let answer = converse_compacting(&short, &talk, Some("requested-compaction-short")).await;
    assert_eq!(answer, "Short answer.");
    assert_eq!(checkpoints(&short), 0);

    let unscoped = Client::new(vec![text("Unscoped answer.")]);
    assert_eq!(
        converse_compacting(&unscoped, &long_talk(6), None).await,
        "Unscoped answer."
    );
    assert_eq!(checkpoints(&unscoped), 0);
}

#[tokio::test]
async fn a_failed_requested_compaction_still_answers_from_the_full_conversation() {
    let mut client = Client::new(vec![text("Answer anyway.")]);
    client.0.fail_checkpoint = true;
    let scope = Some("requested-compaction-failed");
    let answer = converse_compacting(&client, &long_talk(6), scope).await;
    assert_eq!(answer, "Answer anyway.");
    assert_eq!(checkpoints(&client), 1);
    assert!(reply_request(&client).contains("message-0 "));
}

#[tokio::test]
async fn cancellation_interrupts_stalled_model_streams_and_compaction() {
    let mut client = Client::new(vec![text("must not finish")]);
    client.0.cancel_stream = true;
    let result = tokio::time::timeout(Duration::from_secs(2), run(&client, 20, false))
        .await
        .unwrap()
        .0;
    assert!(result.unwrap_err().to_string().contains("cancelled"));

    let rounds = (0..10)
        .map(|index| call(&format!("call-{index}"), "list_apps", json!({})))
        .collect();
    let mut client = Client::new(rounds);
    client.0.cancel_checkpoint = true;
    let result = tokio::time::timeout(Duration::from_secs(2), run(&client, 20, true))
        .await
        .unwrap()
        .0;
    assert!(result.unwrap_err().to_string().contains("cancelled"));
}

#[tokio::test]
async fn zero_round_schema_repairs_have_no_plan_tool() {
    let client = Client::new(vec![text("{\"result\":true}")]);
    assert!(run(&client, 0, false).await.0.is_ok());
    assert!(client.0.requests.lock().unwrap()[0].tools.is_empty());
}

#[tokio::test]
async fn long_progress_does_not_displace_the_final_saved_answer() {
    for surface in [PlatformSurface::Orchestrator, PlatformSurface::Subtask] {
        let mut progress = text(&"Inspecting pages. ".repeat(1_500));
        progress.extend(call("inspect", "list_apps", json!({})));
        let client = Client::new(vec![
            progress,
            text("Saved the verified report to workspace/report.txt."),
        ]);
        let answer = run_surface(&client, 20, false, surface).await.0.unwrap();
        assert_eq!(answer, "Saved the verified report to workspace/report.txt.");
    }
}

#[tokio::test]
async fn unfinished_children_return_typed_outcomes_instead_of_success() {
    let client = Client::new(vec![
        call("inspect", "list_apps", json!({})),
        text("The remaining pages need inspection."),
    ]);
    let error = run_surface(&client, 1, false, PlatformSurface::Subtask)
        .await
        .0
        .unwrap_err();
    let incomplete = error.downcast_ref::<IncompleteWork>().unwrap();
    assert_eq!(incomplete.reason, WorkStopReason::Budget);
    assert!(incomplete.output.contains("remaining pages"));

    let client = Client::new(vec![
        call("blocked", UPDATE_WORK_PLAN_TOOL, plan(0, "blocked")),
        text("Login needs your input."),
    ]);
    let error = run_surface(&client, 20, false, PlatformSurface::Subtask)
        .await
        .0
        .unwrap_err();
    assert_eq!(
        error.downcast_ref::<IncompleteWork>().unwrap().reason,
        WorkStopReason::Blocked
    );
}

#[test]
fn oversized_tool_output_is_bounded_and_explicitly_marked() {
    let output = format!("start {} end", "🦀".repeat(100_000));
    let bounded = context::bounded_tool_output(&output, 4);
    assert!(bounded.chars().count() <= 8_000);
    assert!(bounded.starts_with("start "));
    assert!(bounded.ends_with(" end"));
    assert!(bounded.contains("narrower read or query"));
}

#[tokio::test]
async fn cancellation_is_polled_per_stream_not_per_token() {
    let client = Client::new(vec![
        (0..2_000)
            .map(|_| RawStreamingChoice::Message("x".into()))
            .collect(),
    ]);
    let (answer, bridge) = run(&client, 20, false).await;
    assert_eq!(answer.unwrap().len(), 2_000);
    assert!(bridge.cancellation_checks.load(Ordering::Relaxed) < 20);
}

#[tokio::test]
async fn original_reference_images_survive_compaction_while_old_screenshots_expire() {
    let mut rounds: Vec<_> = (0..10)
        .map(|index| call(&format!("call-{index}"), "list_apps", json!({})))
        .collect();
    rounds.push(text("The report matches the reference."));
    let client = Client::new(rounds);
    let reference = "b3JpZ2luYWwtcmVmZXJlbmNl";
    let answer = run_with_images(
        &client,
        20,
        true,
        PlatformSurface::Orchestrator,
        Some(vec![ChatImage::inline(
            reference.into(),
            "image/png".into(),
        )]),
    )
    .await
    .0
    .unwrap();
    assert_eq!(answer, "The report matches the reference.");
    let requests = client.0.requests.lock().unwrap();
    let mut summaries = 0;
    for request in requests.iter() {
        let request_json = serde_json::to_string(request).unwrap();
        if is_checkpoint(request) {
            summaries += 1;
            assert!(
                !request_json.contains(reference),
                "summarizer received image bytes"
            );
        } else {
            assert!(request_json.contains(reference), "original image was lost");
        }
    }
    assert!(summaries > 0);
    let last = serde_json::to_string(requests.last().unwrap()).unwrap();
    assert!(!last.contains("https://example.com/screen/0.png"));
    assert!(last.contains("https://example.com/screen/9.png"));
}

#[tokio::test]
async fn model_failures_after_work_preserve_handoff_and_do_not_replay_actions() {
    for chunk_failure in [false, true] {
        for surface in [PlatformSurface::Orchestrator, PlatformSurface::Subtask] {
            let mut client = Client::new(vec![
                call("plan", UPDATE_WORK_PLAN_TOOL, plan(0, "active")),
                call("inspection", "list_apps", json!({})),
            ]);
            if chunk_failure {
                client.0.fail_chunk_at = Some(2);
            } else {
                client.0.fail_stream_at = Some(2);
            }
            let (answer, bridge) = run_surface(&client, 20, false, surface).await;
            assert_eq!(
                bridge.calls.load(Ordering::Relaxed),
                1,
                "partial or completed actions were replayed"
            );
            assert_eq!(client.0.requests.lock().unwrap().len(), 3);
            let saved_reply = match surface {
                PlatformSurface::Subtask => {
                    let error = answer.unwrap_err();
                    let incomplete = error.downcast_ref::<IncompleteWork>().unwrap();
                    assert_eq!(incomplete.reason, WorkStopReason::Blocked);
                    incomplete.output.clone()
                }
                _ => answer.unwrap(),
            };
            assert!(saved_reply.contains("model could not complete the next step"));
            assert!(saved_reply.contains("workspace/report.txt"));
            assert!(saved_reply.contains("Inspect pages and verify the report"));
            assert!(!saved_reply.contains("private-provider-detail"));
        }
    }
}

#[tokio::test(start_paused = true)]
async fn an_overloaded_provider_is_asked_again_without_replaying_work() {
    let mut client = Client::new(vec![
        call("inspection", "list_apps", json!({})),
        text("The report is saved."),
    ]);
    client.0.overloaded = vec![0, 2, 3];
    let (answer, bridge) = run(&client, 20, false).await;
    assert_eq!(answer.unwrap(), "The report is saved.");
    assert_eq!(bridge.calls.load(Ordering::Relaxed), 1);
    assert_eq!(client.0.requests.lock().unwrap().len(), 5);
}

#[tokio::test(start_paused = true)]
async fn a_provider_overloaded_past_every_retry_ends_with_the_handoff() {
    let mut client = Client::new(vec![
        call("plan", UPDATE_WORK_PLAN_TOOL, plan(0, "active")),
        call("inspection", "list_apps", json!({})),
    ]);
    client.0.overloaded = (2..8).collect();
    let (answer, bridge) = run(&client, 20, false).await;
    let answer = answer.unwrap();
    assert!(answer.contains("model could not complete the next step"));
    assert!(answer.contains("Inspect pages and verify the report"));
    assert_eq!(bridge.calls.load(Ordering::Relaxed), 1);
    assert_eq!(client.0.requests.lock().unwrap().len(), 8);
}

#[tokio::test]
async fn initial_model_failures_and_cancellation_remain_errors() {
    let mut client = Client::new(Vec::new());
    client.0.fail_stream_at = Some(0);
    assert!(run(&client, 20, false).await.0.is_err());

    let bridge: Arc<dyn PlatformToolBridge> = Arc::new(Bridge {
        calls: AtomicUsize::new(0),
        cancellation_checks: AtomicUsize::new(0),
        cancelled: Arc::new(AtomicBool::new(true)),
        large_results: false,
        steering: Mutex::new(Vec::new()),
        tool_delay: Duration::ZERO,
        ..Default::default()
    });
    let result =
        context::model_result::<(), _>(Err("provider disconnected"), true, &bridge, "Stream error")
            .await;
    assert!(result.unwrap_err().to_string().contains("cancelled"));
}

#[path = "platform_early_tests.rs"]
mod early;
#[path = "platform_recovery_tests.rs"]
mod recovery;

struct LinkBridge {
    link: String,
}

#[async_trait]
impl PlatformToolBridge for LinkBridge {
    async fn call(&self, name: &str, _: Value) -> String {
        assert_eq!(name, "list_apps", "image_view must execute in core");
        json!({ "status": "ok", "apps": [], "preview": { "page": 1, "url": self.link } })
            .to_string()
    }
}

async fn serve_png() -> String {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let mut request = [0u8; 2048];
            let _ = socket.read(&mut request).await;
            let body = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR";
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Length: {}\r\n\r\n",
                body.len()
            );
            let _ = socket.write_all(head.as_bytes()).await;
            let _ = socket.write_all(body).await;
        }
    });
    format!("http://{address}/tmp/page-1.png?X-Amz-Signature=abc")
}

async fn run_image_view_turn(client: &Client, link: String) -> Result<String> {
    let state = Arc::new(FlowLikeState::new(
        FlowLikeConfig::new(),
        HTTPClient::new_without_refetch(),
    ));
    PlatformCopilot::new(state, None)
        .with_tool_specs(vec![
            find_global_tool_spec("list_apps").unwrap(),
            super::super::image_view::image_view_tool_spec(),
        ])
        .with_tool_rounds(6)
        .chat_with_client(
            PlatformSurface::Orchestrator,
            "Help the owner.".into(),
            "Look at the first page.".into(),
            None,
            Vec::new(),
            "scripted".into(),
            client,
            None,
            Arc::new(LinkBridge { link }),
            None,
            None::<fn(String)>,
        )
        .await
}

fn image_links(request: &CompletionRequest) -> Vec<String> {
    request
        .chat_history
        .iter()
        .filter_map(|message| match message {
            rig::message::Message::User { content } => Some(content.iter()),
            _ => None,
        })
        .flatten()
        .filter_map(|part| match part {
            UserContent::Image(Image {
                data: DocumentSourceKind::Url(url),
                ..
            }) => Some(url.clone()),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn a_link_a_tool_returned_reaches_the_next_model_call_as_an_image() {
    let link = serve_png().await;
    let client = Client::new(vec![
        call("list", "list_apps", json!({})),
        call("view", IMAGE_VIEW_TOOL, json!({ "urls": [link] })),
        text("Page one shows a chart."),
    ]);
    let answer = run_image_view_turn(&client, link.clone()).await.unwrap();
    assert!(answer.contains("Page one shows a chart."));
    let requests = client.0.requests.lock().unwrap();
    assert!(image_links(&requests[1]).is_empty());
    assert_eq!(image_links(&requests[2]), [link]);
    let viewed = serde_json::to_string(&requests[2]).unwrap();
    assert!(viewed.contains("preceding tool result(s) of image_view"));
    assert!(!viewed.contains(PLATFORM_TOOL_IMAGE_URLS_FIELD));
}

#[tokio::test]
async fn a_link_the_model_made_up_is_refused_and_never_attached() {
    let link = serve_png().await;
    let invented = link.replace("page-1", "page-2");
    let client = Client::new(vec![
        call("list", "list_apps", json!({})),
        call("view", IMAGE_VIEW_TOOL, json!({ "urls": [invented] })),
        text("I could not view it."),
    ]);
    run_image_view_turn(&client, link).await.unwrap();
    let requests = client.0.requests.lock().unwrap();
    assert!(image_links(&requests[2]).is_empty());
    let refused = serde_json::to_string(&requests[2]).unwrap();
    assert!(refused.contains("no_viewable_image"));
}

const TURN_REQUEST: &str = "Inspect every page and save the report.";
const LATE_CONTEXT: &str = "The owner prefers short reports.";

/// A long-running bot turn that carries host context and triage hints, as a bot run starts one,
/// on a host whose browser moves with every call.
async fn run_bot_turn<F: Fn(String) + Send + Sync + 'static>(
    client: &Client,
    rounds: usize,
    turn_context: &str,
    history: Vec<ChatMessage>,
    tool_delay: Duration,
    on_frame: Option<F>,
) -> String {
    let bridge = Arc::new(Bridge {
        cancelled: client.0.cancelled.clone(),
        tool_delay,
        surface_events: Some(Mutex::default()),
        ..Default::default()
    });
    let hints = TurnHints::settled(super::super::turn_hints::Hints {
        effort: Some(super::super::turn_hints::TurnEffort::Low),
        late_context: vec![LATE_CONTEXT.into()],
        ..Default::default()
    });
    PlatformCopilot::new(
        Arc::new(FlowLikeState::new(
            FlowLikeConfig::new(),
            HTTPClient::new_without_refetch(),
        )),
        None,
    )
    .with_tool_specs(vec![find_global_tool_spec("list_apps").unwrap()])
    .with_tool_rounds(rounds)
    .with_long_running()
    .with_turn_context(turn_context.into())
    .with_turn_hints(hints)
    .chat_with_client(
        PlatformSurface::Orchestrator,
        "Help the owner.".into(),
        TURN_REQUEST.into(),
        None,
        history,
        "scripted".into(),
        client,
        None,
        bridge,
        None,
        on_frame,
    )
    .await
    .unwrap()
}

fn turn_requests(client: &Client) -> Vec<CompletionRequest> {
    client
        .0
        .requests
        .lock()
        .unwrap()
        .iter()
        .filter(|request| !is_checkpoint(request))
        .cloned()
        .collect()
}

/// A request's messages as role-tagged blocks, without the turn context, which only the requests
/// of its own turn carry.
fn wire_blocks(request: &CompletionRequest, turn_context: &str) -> Vec<String> {
    let block = context::host_context_block(turn_context);
    let tagged = |role: &str, item: String| format!("{role}: {item}");
    request
        .chat_history
        .iter()
        .flat_map(|message| match message {
            rig::message::Message::System { content } => {
                vec![tagged("system", content.clone())]
            }
            rig::message::Message::User { content } => content
                .iter()
                .filter(|item| !matches!(item, UserContent::Text(text) if text.text == block))
                .map(|item| tagged("user", serde_json::to_string(item).unwrap()))
                .collect(),
            rig::message::Message::Assistant { content, .. } => content
                .iter()
                .map(|item| tagged("assistant", serde_json::to_string(item).unwrap()))
                .collect(),
        })
        .collect()
}

/// The first block of the newest user message that holds the turn's request.
fn turn_opening(request: &CompletionRequest) -> Option<UserContent> {
    let messages: Vec<_> = request.chat_history.iter().collect();
    messages
        .into_iter()
        .rev()
        .find_map(|message| match message {
            rig::message::Message::User { content }
                if content.iter().any(
                    |item| matches!(item, UserContent::Text(text) if text.text == TURN_REQUEST),
                ) =>
            {
                content.iter().next().cloned()
            }
            _ => None,
        })
}

#[tokio::test]
async fn every_request_of_a_turn_extends_the_one_before() {
    let first = Client::new(vec![
        call("first", "list_apps", json!({})),
        call("second", "list_apps", json!({})),
        call("third", "list_apps", json!({})),
        text("Verified all pages."),
    ]);
    let answer = run_bot_turn(
        &first,
        3,
        "It is 09:30.",
        Vec::new(),
        Duration::ZERO,
        None::<fn(String)>,
    )
    .await;
    assert!(answer.starts_with("Verified all pages."));
    let requests = turn_requests(&first);
    assert_eq!(requests.len(), 4);
    let block = context::host_context_block("It is 09:30.");
    for request in &requests {
        assert_eq!(
            turn_opening(request),
            Some(UserContent::text(block.clone()))
        );
        let sent = serde_json::to_string(request).unwrap();
        assert_eq!(sent.matches("It is 09:30.").count(), 1);
        assert_eq!(sent.matches(LATE_CONTEXT).count(), 1);
    }
    for (index, pair) in requests.windows(2).enumerate() {
        let before = wire_blocks(&pair[0], "It is 09:30.");
        let after = wire_blocks(&pair[1], "It is 09:30.");
        assert!(
            after.len() > before.len(),
            "request {} sent less",
            index + 1
        );
        assert_eq!(
            after[..before.len()],
            before[..],
            "request {} changed what request {index} sent",
            index + 1
        );
    }
    for (index, request) in requests.iter().enumerate() {
        let sent = serde_json::to_string(request).unwrap();
        assert_eq!(
            sent.matches(SURFACE_NOTE_LEAD).count(),
            index,
            "request {index} carries one surface note per earlier round"
        );
    }
    assert_eq!(requests[3].tools, requests[2].tools);
    assert!(matches!(
        requests[3].tool_choice,
        Some(rig::message::ToolChoice::None)
    ));
    assert!(
        requests[..3]
            .iter()
            .all(|request| request.tool_choice.is_none())
    );

    let mut history = Vec::from(exchange(&answer));
    history[0].content = TURN_REQUEST.into();
    let second = Client::new(vec![text("Still verified.")]);
    run_bot_turn(
        &second,
        3,
        "It is 10:00.",
        history,
        Duration::ZERO,
        None::<fn(String)>,
    )
    .await;
    let next = turn_requests(&second).remove(0);
    let opened = wire_blocks(&requests[0], "It is 09:30.");
    let own = opened
        .iter()
        .position(|block| block.contains(TURN_REQUEST))
        .unwrap();
    assert_eq!(
        wire_blocks(&next, "It is 10:00.")[..=own],
        opened[..=own],
        "the next turn does not start with the history the last one sent"
    );
    let sent = serde_json::to_string(&next).unwrap();
    assert!(!sent.contains("09:30"), "a turn's context was replayed");
    assert_eq!(
        turn_opening(&next),
        Some(UserContent::text(context::host_context_block(
            "It is 10:00."
        )))
    );
}

#[test]
fn only_openai_responses_takes_the_turn_context_as_a_system_message() {
    let provider = |name: &str, surface: Option<ModelApiSurface>| ModelProvider {
        provider_name: name.into(),
        model_id: None,
        version: None,
        api_surface: surface,
        params: None,
    };
    for (configured, placement) in [
        (
            Some(provider("openai", None)),
            ContextPlacement::SystemMessage,
        ),
        (
            Some(provider("openai", Some(ModelApiSurface::Responses))),
            ContextPlacement::SystemMessage,
        ),
        (
            Some(provider("openai", Some(ModelApiSurface::ChatCompletions))),
            ContextPlacement::UserBlock,
        ),
        (
            Some(provider("anthropic", None)),
            ContextPlacement::UserBlock,
        ),
        (
            Some(provider("openrouter", None)),
            ContextPlacement::UserBlock,
        ),
        (Some(provider("ollama", None)), ContextPlacement::UserBlock),
        (None, ContextPlacement::UserBlock),
    ] {
        assert_eq!(
            context_placement(configured.as_ref()),
            placement,
            "{configured:?}"
        );
    }
}

#[test]
fn the_system_message_placement_follows_the_turn_request() {
    let turn_context =
        TurnContext::new("It is 09:30.".into(), ContextPlacement::SystemMessage).unwrap();
    let mut prompt = rig::message::Message::user(TURN_REQUEST);
    let mut history = vec![rig::message::Message::assistant("Earlier reply.")];
    turn_context.place(TURN_REQUEST, &mut prompt, &mut history);
    assert_eq!(prompt, rig::message::Message::system("It is 09:30."));
    assert_eq!(history[1], rig::message::Message::user(TURN_REQUEST));

    let mut prompt = rig::message::Message::user("Tool results");
    let mut history = vec![
        rig::message::Message::user(TURN_REQUEST),
        rig::message::Message::assistant("Calling a tool."),
    ];
    turn_context.place(TURN_REQUEST, &mut prompt, &mut history);
    assert_eq!(history[1], rig::message::Message::system("It is 09:30."));
    assert_eq!(prompt, rig::message::Message::user("Tool results"));
}

#[test]
fn recalled_memory_follows_the_conversation_and_its_guidance_stays() {
    let sections = "\n\n## RELEVANT MEMORY\nFacts you remembered that may help:\n- Likes tea\n\n\n## MEMORY\nYou have your own persistent memory.";
    let (recalled, guidance) = split_memory_sections(sections);
    assert!(recalled.contains("Likes tea"));
    assert!(!recalled.contains("persistent memory"));
    assert_eq!(
        guidance,
        "\n\n## MEMORY\nYou have your own persistent memory."
    );
    assert_eq!(split_memory_sections(""), ("", ""));
}

/// The first request of a bot turn whose memory recalled `fact`, as `chat` hands recall over.
async fn turn_recalling(fact: &str) -> CompletionRequest {
    let client = Client::new(vec![text("Noted.")]);
    let sections = format!(
        "\n\n## RELEVANT MEMORY\nFacts you remembered that may help:\n- {fact}\n\n\n## MEMORY\nYou have your own persistent memory."
    );
    PlatformCopilot::new(
        Arc::new(FlowLikeState::new(
            FlowLikeConfig::new(),
            HTTPClient::new_without_refetch(),
        )),
        None,
    )
    .with_tool_specs(vec![find_global_tool_spec("list_apps").unwrap()])
    .with_tool_rounds(8)
    .with_long_running()
    .with_turn_context("It is 09:30.".into())
    .chat_with_model(
        PlatformSurface::Orchestrator,
        "Help the owner.".into(),
        TURN_REQUEST.into(),
        None,
        Vec::new(),
        "scripted".into(),
        &client,
        None,
        ModelContext {
            start: TurnStart {
                memory: Some(sections),
                ..TurnStart::default()
            },
            ..ModelContext::default()
        },
        Arc::new(Bridge::default()),
        None,
        None::<fn(String)>,
    )
    .await
    .unwrap();
    turn_requests(&client).remove(0)
}

/// The system prompt as a request sends it, wherever the provider client put it.
fn system_text(request: &CompletionRequest) -> String {
    request
        .preamble
        .iter()
        .cloned()
        .chain(
            request
                .chat_history
                .iter()
                .filter_map(|message| match message {
                    rig::message::Message::System { content } => Some(content.clone()),
                    _ => None,
                }),
        )
        .collect::<Vec<_>>()
        .join("\n")
}

#[tokio::test]
async fn turns_that_recall_different_memories_share_one_system_prompt() {
    let tea = turn_recalling("Likes tea").await;
    let coffee = turn_recalling("Likes coffee").await;
    let system = system_text(&tea);
    assert_eq!(system, system_text(&coffee));
    assert!(!system.contains("Likes tea"));
    assert!(serde_json::to_string(&tea).unwrap().contains("Likes tea"));
    let memory = system.find("## MEMORY").unwrap();
    assert!(system.find(WORK_PLAN_PROMPT).unwrap() < memory);
    assert!(system.find(call_refs::CALL_REFERENCES_PROMPT).unwrap() < memory);
}

#[test]
fn the_turn_request_is_found_in_its_checkpoint_but_never_in_tool_results() {
    let folded = context::checkpoint_message(TURN_REQUEST, &[], "Inspected two pages.", &[]);
    assert!(context::opens_turn(&folded, TURN_REQUEST));
    assert!(!context::opens_turn(
        &context::checkpoint_message("Another request", &[], "Done.", &[]),
        TURN_REQUEST
    ));
    assert!(context::opens_turn(
        &rig::message::Message::user(TURN_REQUEST),
        TURN_REQUEST
    ));
    let results = rig::message::Message::User {
        content: OneOrMany::many(vec![
            UserContent::text(TURN_REQUEST),
            UserContent::tool_result("call", OneOrMany::one(ToolResultContent::text("[]"))),
        ])
        .unwrap(),
    };
    assert!(!context::opens_turn(&results, TURN_REQUEST));
}

#[test]
fn a_round_note_equal_to_the_last_of_its_kind_is_not_added_again() {
    let mut prompt = rig::message::Message::user(TURN_REQUEST);
    let mut history = Vec::new();
    let note = || turn_budget_note(3, 3, None);
    add_round_note(&mut prompt, &mut history, note(), BUDGET_NOTE_LEAD);
    add_round_note(&mut prompt, &mut history, note(), BUDGET_NOTE_LEAD);
    add_round_note(
        &mut prompt,
        &mut history,
        turn_budget_note(2, 3, None),
        BUDGET_NOTE_LEAD,
    );
    let sent = serde_json::to_string(&prompt).unwrap();
    assert_eq!(sent.matches("Turn budget:").count(), 2);
    assert!(history.is_empty());
}

/// Where a bot turn's time goes with a provider that writes 40 tokens a second and tools that take
/// 300 ms. Run with `--ignored --nocapture`.
#[tokio::test]
#[ignore = "latency bench: prints per-phase timings"]
async fn bot_turn_latency_bench() {
    use super::super::stream::frame_tag;
    let words = |text: &str| -> Vec<RawStreamingChoice<()>> {
        text.split_inclusive(' ')
            .map(|word| RawStreamingChoice::Message(word.into()))
            .collect()
    };
    let mut rounds = Vec::new();
    for index in 0..4 {
        let mut round = words("I will look at the next page of the inventory now. ");
        round.extend(call(&format!("call-{index}"), "list_apps", json!({})));
        rounds.push(round);
    }
    rounds.push(words(
        "Every page is verified and the report is saved to workspace/report.txt.",
    ));
    let mut client = Client::new(rounds);
    client.0.pace = Some(Duration::from_millis(25));
    let frames = Arc::new(Mutex::new(Vec::<(u128, String)>::new()));
    let sink = frames.clone();
    let started = std::time::Instant::now();
    run_bot_turn(
        &client,
        8,
        "It is 09:30.",
        Vec::new(),
        Duration::from_millis(300),
        Some(move |frame: String| {
            sink.lock()
                .unwrap()
                .push((started.elapsed().as_millis(), frame))
        }),
    )
    .await;
    println!("turn: {} ms", started.elapsed().as_millis());
    let mut round_started = 0;
    let mut first_text = None;
    for (at, frame) in frames.lock().unwrap().iter() {
        match frame_tag(frame) {
            None if first_text.is_none() => first_text = Some(*at),
            Some("tool_start") => {
                println!(
                    "model round: first text after {} ms, tool call after {} ms",
                    first_text.unwrap_or(*at) - round_started,
                    at - round_started
                );
                first_text = None;
            }
            Some("tool_end") => {
                let end: Value = serde_json::from_str(
                    frame
                        .strip_prefix("<tool_end>")
                        .and_then(|body| body.strip_suffix("</tool_end>"))
                        .unwrap(),
                )
                .unwrap();
                println!(
                    "tool {}: dispatch {} ms, run {} ms, done at {at} ms",
                    end["tool_call_id"], end["dispatch_ms"], end["duration_ms"]
                );
                round_started = *at;
            }
            _ => {}
        }
    }
    println!(
        "answer round: first text after {} ms",
        first_text.map_or(0, |at| at - round_started)
    );
    fan_out_round_bench().await;
}

/// A call streamed as a provider writes it: its name, its arguments in `pieces` chunks, then the
/// finished call.
fn streamed_call(
    id: &str,
    name: &str,
    arguments: Value,
    pieces: usize,
) -> Vec<RawStreamingChoice<()>> {
    let delta = |content| RawStreamingChoice::ToolCallDelta {
        id: id.into(),
        internal_call_id: id.into(),
        content,
    };
    let text = arguments.to_string();
    let chars: Vec<char> = text.chars().collect();
    let size = chars.len().div_ceil(pieces.max(1)).max(1);
    let mut chunks = vec![delta(ToolCallDeltaContent::Name(name.into()))];
    chunks.extend(
        chars
            .chunks(size)
            .map(|piece| delta(ToolCallDeltaContent::Delta(piece.iter().collect()))),
    );
    chunks.extend(call(id, name, arguments));
    chunks
}

/// One round with two reads and one research call, written at 40 chunks a second, with reads
/// that take 300 ms and a researcher that writes for about a second.
async fn fan_out_round_bench() {
    use super::super::stream::frame_tag;
    let words = |text: &str| -> Vec<RawStreamingChoice<()>> {
        text.split_inclusive(' ')
            .map(|word| RawStreamingChoice::Message(word.into()))
            .collect()
    };
    let mut inventory = words("I will list the apps first. ");
    inventory.extend(streamed_call("inventory", "list_apps", json!({}), 1));
    let mut fan_out = words("Now I read both apps and research the market. ");
    fan_out.extend(streamed_call(
        "read-a",
        "list_apps",
        json!({"query": "alpha"}),
        4,
    ));
    fan_out.extend(streamed_call(
        "read-b",
        "list_apps",
        json!({"query": "beta"}),
        4,
    ));
    fan_out.extend(streamed_call(
        "research",
        RESEARCH_AGENT_TOOL,
        json!({
            "question": "How large is the market for hexagonal spatial indexes in logistics software this year?",
            "context": "The owner compares two inventory apps and needs a market size to decide which one to extend."
        }),
        24,
    ));
    let findings = words(
        "The market is small but growing quickly, and most logistics vendors index with square grids or geohashes today. ",
    );
    let answer = words("Both apps are listed and the market research is in.");
    let mut client = Client::new(vec![inventory, fan_out, findings, answer]);
    client.0.pace = Some(Duration::from_millis(25));
    let bridge = Arc::new(Bridge {
        calls: AtomicUsize::new(0),
        cancellation_checks: AtomicUsize::new(0),
        cancelled: client.0.cancelled.clone(),
        large_results: false,
        steering: Mutex::new(Vec::new()),
        tool_delay: Duration::from_millis(300),
        ..Default::default()
    });
    let frames = Arc::new(Mutex::new(Vec::<(u128, String)>::new()));
    let sink = frames.clone();
    let started = std::time::Instant::now();
    PlatformCopilot::new(
        Arc::new(FlowLikeState::new(
            FlowLikeConfig::new(),
            HTTPClient::new_without_refetch(),
        )),
        None,
    )
    .with_tool_specs(vec![
        find_global_tool_spec("list_apps").unwrap(),
        find_global_tool_spec(RESEARCH_AGENT_TOOL).unwrap(),
    ])
    .with_tool_rounds(8)
    .with_long_running()
    .chat_with_client(
        PlatformSurface::Orchestrator,
        "Help the owner.".into(),
        TURN_REQUEST.into(),
        None,
        Vec::new(),
        "scripted".into(),
        &client,
        None,
        bridge,
        None,
        Some(move |frame: String| {
            sink.lock()
                .unwrap()
                .push((started.elapsed().as_millis(), frame))
        }),
    )
    .await
    .unwrap();
    println!("fan-out turn: {} ms", started.elapsed().as_millis());
    let mut after_tools = true;
    for (at, frame) in frames.lock().unwrap().iter() {
        match frame_tag(frame) {
            Some(tag @ ("tool_start" | "tool_end")) => {
                let body: Value = serde_json::from_str(
                    frame
                        .strip_prefix(&format!("<{tag}>"))
                        .and_then(|body| body.strip_suffix(&format!("</{tag}>")))
                        .unwrap(),
                )
                .unwrap();
                println!("{at:>6} ms {tag} {}", body["tool_call_id"]);
                after_tools = true;
            }
            None if after_tools => {
                println!("{at:>6} ms text");
                after_tools = false;
            }
            _ => {}
        }
    }
}
