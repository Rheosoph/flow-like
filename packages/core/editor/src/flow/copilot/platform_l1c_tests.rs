use super::super::next_read::{self, MIN_TOOL_TIME};
use super::super::step_check;
use super::super::tool_output_store::READ_TOOL_OUTPUT_TOOL;
use super::*;
use flow_like_model_provider::step_done;
use flow_like_model_provider::systemone::{
    SystemOneAnswer, SystemOneModelLogic, SystemOneRequest, SystemOneResponse,
};
use std::sync::atomic::AtomicUsize;

/// A decision model that answers every question the same way after `delay`.
struct Judge {
    noul: f64,
    delay: Duration,
    asked: AtomicUsize,
}

impl Judge {
    fn new(noul: f64, delay_ms: u64) -> Arc<Self> {
        Arc::new(Self {
            noul,
            delay: Duration::from_millis(delay_ms),
            asked: AtomicUsize::new(0),
        })
    }

    fn asked(&self) -> usize {
        self.asked.load(Ordering::SeqCst)
    }
}

impl flow_like_types::Cacheable for Judge {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

#[async_trait]
impl SystemOneModelLogic for Judge {
    async fn invoke(&self, request: &SystemOneRequest) -> Result<SystemOneResponse> {
        self.asked.fetch_add(1, Ordering::SeqCst);
        tokio::time::sleep(self.delay).await;
        Ok(SystemOneResponse {
            model: "judge".into(),
            answers: request
                .questions
                .keys()
                .map(|id| (id.clone(), SystemOneAnswer::Noul { noul: self.noul }))
                .collect(),
            usage: None,
            extra: Default::default(),
        })
    }
}

/// A host whose reads of `alpha` take 400 ms and whose read of `large` returns 100 000 bytes.
#[derive(Default)]
struct Lab {
    log: Mutex<Vec<(Clock, String)>>,
}

impl Lab {
    fn starts(&self, entry: &str) -> Vec<Clock> {
        self.log
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, logged)| logged == entry)
            .map(|(at, _)| *at)
            .collect()
    }

    fn count(&self, entry: &str) -> usize {
        self.starts(entry).len()
    }
}

#[async_trait]
impl PlatformToolBridge for Lab {
    async fn call(&self, name: &str, arguments: Value) -> String {
        let label = label(name, &arguments);
        self.log
            .lock()
            .unwrap()
            .push((Clock::now(), format!("call:{label}")));
        let query = arguments.get("query").and_then(Value::as_str);
        if query == Some("alpha") {
            tokio::time::sleep(Duration::from_millis(400)).await;
        }
        let mut output = json!({"status": "ok", "apps": [], "received": arguments});
        if query == Some("large") {
            output["padding"] = json!("x".repeat(100_000));
        }
        output.to_string()
    }
}

async fn run_on(
    surface: PlatformSurface,
    copilot: PlatformCopilot,
    client: &Client,
    bridge: Arc<dyn PlatformToolBridge>,
) -> Result<String> {
    tokio::time::timeout(
        Duration::from_secs(600),
        copilot.chat_with_client(
            surface,
            "Help the owner.".into(),
            "Check the apps.".into(),
            None,
            Vec::new(),
            "scripted".into(),
            client,
            None,
            bridge,
            None,
            None::<fn(String)>,
        ),
    )
    .await
    .expect("the turn never ended")
}

struct SlowCancel {
    cancel_at: Clock,
    interval: Option<Duration>,
}

#[async_trait]
impl PlatformToolBridge for SlowCancel {
    async fn call(&self, _: &str, _: Value) -> String {
        String::new()
    }

    async fn is_cancelled(&self) -> bool {
        Clock::now() >= self.cancel_at
    }

    fn cancel_poll_interval(&self) -> Duration {
        self.interval.unwrap_or(DEFAULT_CANCEL_POLL)
    }
}

#[tokio::test(start_paused = true)]
async fn a_bridge_with_a_short_poll_interval_sees_the_cancel_within_one_interval() {
    for (interval, expected_by) in [(Some(Duration::from_millis(40)), 140), (None, 100 + 250)] {
        let started = Clock::now();
        let bridge: Arc<dyn PlatformToolBridge> = Arc::new(SlowCancel {
            cancel_at: started + Duration::from_millis(100),
            interval,
        });
        let result =
            context::cancellable(&bridge, tokio::time::sleep(Duration::from_secs(60))).await;
        let seen = started.elapsed();
        assert!(result.is_err());
        assert!(seen >= Duration::from_millis(100), "{seen:?}");
        assert!(
            seen <= Duration::from_millis(expected_by),
            "{interval:?}: {seen:?}"
        );
    }
}

const ACT: &str = "call_app_event";

fn act(id: &str, app: &str) -> Vec<RawStreamingChoice<()>> {
    call(id, ACT, json!({"app_id": app, "event_id": "save"}))
}

fn subtask(judge: Arc<Judge>) -> PlatformCopilot {
    copilot(&[ACT])
        .with_long_running()
        .with_step_judge(judge, step_done::DEFAULT_THRESHOLD)
}

async fn subtask_turn(
    judge: Arc<Judge>,
    rounds: Vec<Vec<RawStreamingChoice<()>>>,
) -> (Client, Arc<Lab>, Result<String>, Duration) {
    let client = paced(rounds);
    let host = Arc::new(Lab::default());
    let started = Clock::now();
    let answer = run_on(
        PlatformSurface::Subtask,
        subtask(judge),
        &client,
        host.clone(),
    )
    .await;
    (client, host, answer, started.elapsed())
}

#[tokio::test(start_paused = true)]
async fn a_subtask_round_without_calls_ends_the_run_without_waiting_for_the_verdict() {
    let judge = Judge::new(0.2, 30_000);
    let mut first = words("Saved the file. ");
    first.extend(act("one", "a"));
    let (_, host, answer, elapsed) =
        subtask_turn(judge.clone(), vec![first, text("All done.")]).await;
    assert!(answer.unwrap().ends_with("All done."));
    assert_eq!(judge.asked(), 1, "the round that acted was judged");
    assert!(elapsed < Duration::from_secs(5), "{elapsed:?}");
    assert_eq!(host.count("call:call_app_event a"), 1);
}

#[tokio::test(start_paused = true)]
async fn a_verified_verdict_drops_the_calls_of_a_round_that_has_them_and_replies_with_the_last_text()
 {
    let judge = Judge::new(0.95, 600);
    let mut first = words("Saved the file. ");
    first.extend(act("one", "a"));
    let mut second = words("Now the second one ");
    second.extend(act("two", "b"));
    let (_, host, answer, _) = subtask_turn(judge, vec![first, second]).await;
    assert_eq!(answer.unwrap().trim(), "Saved the file.");
    assert_eq!(host.count("call:call_app_event a"), 1);
    assert_eq!(host.count("call:call_app_event b"), 0, "the held call ran");
}

#[tokio::test(start_paused = true)]
async fn a_verified_end_without_any_text_replies_with_the_fixed_line() {
    let judge = Judge::new(0.95, 600);
    let second = act("two", "b");
    let (_, host, answer, _) = subtask_turn(judge, vec![act("one", "a"), second]).await;
    assert_eq!(answer.unwrap(), step_done::VERIFIED_TEXT);
    assert_eq!(host.count("call:call_app_event b"), 0);
}

#[tokio::test(start_paused = true)]
async fn a_verdict_that_comes_first_and_verifies_drops_the_stream() {
    let judge = Judge::new(0.95, 5);
    let long = words(&"and the reply goes on for a good while ".repeat(40));
    let mut second = long;
    second.extend(act("two", "b"));
    let (client, host, answer, _) = subtask_turn(judge, vec![act("one", "a"), second]).await;
    assert_eq!(answer.unwrap(), step_done::VERIFIED_TEXT);
    assert_eq!(
        client.0.finished_at.lock().unwrap().len(),
        1,
        "the second reply streamed to its end"
    );
    assert_eq!(host.count("call:call_app_event b"), 0);
}

#[tokio::test(start_paused = true)]
async fn a_verdict_below_the_threshold_lets_the_held_calls_run() {
    let judge = Judge::new(0.3, 200);
    let (_, host, answer, _) = subtask_turn(
        judge,
        vec![act("one", "a"), act("two", "b"), text("Both saved.")],
    )
    .await;
    assert!(answer.unwrap().ends_with("Both saved."));
    assert_eq!(host.count("call:call_app_event b"), 1);
}

#[test]
fn only_a_read_free_round_is_not_judged() {
    let reads = [(
        "a".to_string(),
        "list_apps".to_string(),
        "{}".to_string(),
        Vec::new(),
    )];
    assert!(step_check::request("Check", &[], &reads).is_some());
    assert!(early_dispatch::changes_nothing("list_apps"));
    assert!(!early_dispatch::changes_nothing(ACT));
}

fn read(query: &str) -> Vec<RawStreamingChoice<()>> {
    call(
        &format!("read_{query}"),
        "list_apps",
        json!({"query": query}),
    )
}

fn guessing(judge: Arc<Judge>, bot: &str) -> PlatformCopilot {
    copilot(&["list_apps"]).with_decision_model(judge, bot.to_string())
}

/// `(predicted, used)` counted for the bot by the turn that just ended.
fn window(bot: &str) -> Vec<bool> {
    next_read::window_of(bot)
}

#[tokio::test(start_paused = true)]
async fn a_predicted_read_starts_with_the_next_request_and_serves_the_identical_call() {
    let judge = Judge::new(0.9, 50);
    let client = paced(vec![
        read("alpha"),
        {
            let mut reply = words("Looking at it again for a moment longer. ");
            reply.extend(read("alpha"));
            reply
        },
        text("Done."),
    ]);
    let host = Arc::new(Lab::default());
    let answer = run_on(
        PlatformSurface::Orchestrator,
        guessing(judge.clone(), "d5-hit"),
        &client,
        host.clone(),
    )
    .await;
    assert!(answer.unwrap().ends_with("Done."));
    let runs = host.starts("call:list_apps alpha");
    assert_eq!(runs.len(), 2, "round 1 and the prediction, nothing more");
    assert!(
        runs[1] < client.finished_at(1),
        "the prediction ran while round 2 still streamed"
    );
    assert_eq!(window("d5-hit"), [true]);
    assert!(judge.asked() >= 1);
}

#[tokio::test(start_paused = true)]
async fn a_prediction_that_is_not_called_is_dropped_and_stays_out_of_the_trail() {
    let judge = Judge::new(0.9, 5);
    let client = paced(vec![read("alpha"), read("beta"), text("Done.")]);
    let host = Arc::new(Lab::default());
    let trail = ToolTrail::new(None);
    let answer = run_on(
        PlatformSurface::Orchestrator,
        guessing(judge, "d5-miss"),
        &client,
        Arc::new(TrailBridge::new(trail.clone(), host.clone())),
    )
    .await;
    assert!(answer.unwrap().ends_with("Done."));
    let mut recorded: Vec<String> = trail
        .calls()
        .iter()
        .map(|call| label(&call.name, &call.arguments))
        .collect();
    recorded.sort();
    assert_eq!(recorded, ["list_apps alpha", "list_apps beta"]);
    assert_eq!(host.count("call:list_apps alpha"), 2, "the prediction ran");
    assert_eq!(window("d5-miss"), [false]);
}

#[tokio::test(start_paused = true)]
async fn tool_time_under_the_floor_asks_for_no_prediction() {
    let judge = Judge::new(0.9, 50);
    assert!(MIN_TOOL_TIME > Duration::from_millis(50));
    let client = paced(vec![read("beta"), read("beta"), text("Done.")]);
    let host = Arc::new(Lab::default());
    let answer = run_on(
        PlatformSurface::Orchestrator,
        guessing(judge.clone(), "d5-quick"),
        &client,
        host.clone(),
    )
    .await;
    assert!(answer.unwrap().ends_with("Done."));
    assert_eq!(judge.asked(), 0);
    assert!(window("d5-quick").is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_prediction_of_a_call_that_changes_something_is_never_a_candidate() {
    let judge = Judge::new(0.9, 50);
    let client = paced(vec![
        {
            let mut reply = read("alpha");
            reply.extend(act("act", "a"));
            reply
        },
        text("Done."),
    ]);
    let host = Arc::new(Lab::default());
    let answer = run_on(
        PlatformSurface::Orchestrator,
        copilot(&["list_apps", ACT]).with_decision_model(judge.clone(), "d5-write".into()),
        &client,
        host.clone(),
    )
    .await;
    assert!(answer.unwrap().ends_with("Done."));
    assert_eq!(
        host.count("call:call_app_event a"),
        1,
        "the action ran once, in its round"
    );
}

#[tokio::test(start_paused = true)]
async fn a_bot_whose_predictions_keep_missing_is_switched_off() {
    let bot = "d5-off";
    next_read::record(bot, 0, next_read::WINDOW);
    assert!(!next_read::enabled(bot));
    let judge = Judge::new(0.9, 50);
    let client = paced(vec![read("alpha"), read("alpha"), text("Done.")]);
    let host = Arc::new(Lab::default());
    let answer = run_on(
        PlatformSurface::Orchestrator,
        guessing(judge.clone(), bot),
        &client,
        host.clone(),
    )
    .await;
    assert!(answer.unwrap().ends_with("Done."));
    assert_eq!(judge.asked(), 0, "a switched-off bot asks nothing");
}

fn read_back(request: &CompletionRequest) -> String {
    serde_json::to_string(request).unwrap()
}

#[tokio::test(start_paused = true)]
async fn a_large_read_only_output_is_trimmed_with_a_handle_the_model_reads_back() {
    let host = Arc::new(Lab::default());
    let client = paced(vec![
        read("large"),
        call(
            "more",
            READ_TOOL_OUTPUT_TOOL,
            json!({"handle": "out_1", "offset": 50_000, "length": 100}),
        ),
        text("Done."),
    ]);
    let answer = run_on(
        PlatformSurface::Orchestrator,
        copilot(&["list_apps"]).with_long_running(),
        &client,
        host.clone(),
    )
    .await;
    assert!(answer.unwrap().ends_with("Done."));
    let requests = turn_requests(&client);
    assert!(read_back(&requests[1]).contains("out_1"));
    assert!(read_back(&requests[1]).contains(READ_TOOL_OUTPUT_TOOL));
    assert!(read_back(&requests[2]).contains("returned_chars"));
    let tools = |request: &CompletionRequest| {
        request
            .tools
            .iter()
            .map(|tool| tool.name.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(tools(&requests[0]), tools(&requests[2]));
    assert!(tools(&requests[0]).contains(&READ_TOOL_OUTPUT_TOOL.to_string()));
    assert_eq!(host.count("call:list_apps large"), 1);
    assert_eq!(host.count(&format!("call:{READ_TOOL_OUTPUT_TOOL}")), 0);
}
