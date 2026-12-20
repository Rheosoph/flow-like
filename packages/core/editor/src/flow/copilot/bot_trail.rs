//! A bot turn's tool trail: the calls of the turn, recorded for the host to keep on the reply, and
//! the calls of the bot's earlier replies, shown in the prompt (see
//! [`flow_like_types::bot_tool_trail`]). Hosts supply it in [`super::HostTools::with_trail`].
//!
//! Every call keeps its run time, whether it failed and its links: the arguments whose value an
//! earlier call returned ([`TrailStep`]). [`mine_sequences`] finds the tool sequences the bot runs
//! again and again across its replies, for `workflow_propose` to turn into a workflow.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Instant;

use async_trait::async_trait;
use flow_like_bot_memory::tools::tool_definitions;
use flow_like_bot_tools as tools;
use flow_like_types::bot_message::ToolPart;
use flow_like_types::bot_tool_trail::{ToolCall, TrailSection, attach_tool_parts, output_failed};
use serde_json::Value;

use super::bot_notes::{NOTES_CLOSE_TOOL, NOTES_READ_TOOL, NOTES_WRITE_TOOL};
use super::bot_workflows::WORKFLOW_PROPOSE_TOOL;
use super::platform::{Clearance, PlatformToolBridge};
use super::run_recovery::current_speculation;
use super::tool_spec::{MEMORY_SEARCH_TOOL, MEMORY_STORE_TOOL};

/// Calls a reply never keeps: notes and memory hold their results in their own stores, user
/// context is shared for one answer or session, and secrets stay out of the conversation.
const UNKEPT_TOOLS: [&str; 10] = [
    NOTES_WRITE_TOOL,
    NOTES_READ_TOOL,
    NOTES_CLOSE_TOOL,
    MEMORY_STORE_TOOL,
    MEMORY_SEARCH_TOOL,
    tools::user_context::USER_CONTEXT_AVAILABLE,
    tools::user_context::USER_CONTEXT_REQUEST,
    tools::user_context::USER_CONTEXT_SET_STATUS,
    tools::secrets::SECRET_LIST,
    tools::secrets::SECRET_REQUEST,
];

/// Calls that propose instead of doing the work; a sequence holding one is never mined.
const UNMINED_TOOLS: [&str; 2] = [WORKFLOW_PROPOSE_TOOL, tools::skills::SKILL_PROPOSE];
/// The bot's own browser and computer: a board has no node over them, and their element refs
/// last one snapshot, so a sequence holding one is never mined.
const UNMINED_PREFIXES: [&str; 2] = ["browser_", "computer_"];

/// Leaves of one argument or result value a link looks at.
const MAX_LEAVES: usize = 128;
const MAX_DEPTH: usize = 8;
const MAX_ARRAY_ITEMS: usize = 64;
/// Values shorter than this are too common to tell where they came from.
const MIN_LINK_CHARS: usize = 3;
/// Values at least this long are also found inside a result's text.
const MIN_TEXT_LINK_CHARS: usize = 6;
const MAX_LINK_CHARS: usize = 256;
/// Text of one result searched for values found inside it.
const MAX_TEXT_BYTES: usize = 16 * 1024;
/// Arguments of one call searched for inside earlier results.
const MAX_TEXT_SEARCHES: usize = 8;
const MAX_LINKS: usize = 8;
/// Earlier calls of the turn a call's arguments are linked to.
const LINK_LOOKBACK: usize = 8;

/// Replies, and calls of each, that mining reads.
pub const MAX_MINED_TRAILS: usize = flow_like_types::bot_tool_trail::MAX_MINED_REPLIES;
pub const MAX_TRAIL_STEPS: usize = 32;
/// A mined sequence has 2 to 6 calls and ran at least 3 times.
pub const MIN_SEQUENCE: usize = 2;
pub const MAX_SEQUENCE: usize = 6;
pub const MIN_REPEATS: usize = 3;
/// Sequence windows mining examines at most: with the caps above, what bounds its time.
pub const MAX_WINDOWS: usize = 4_096;
pub const MAX_SEQUENCES: usize = 3;
/// Occurrences whose arguments decide what is constant, linked or an input.
const MAX_CLASSIFIED: usize = 8;
const MAX_SOURCES: usize = 32;

static MEMORY_TOOLS: LazyLock<Vec<&'static str>> = LazyLock::new(|| {
    tool_definitions()
        .into_iter()
        .map(|definition| definition.name)
        .collect()
});

fn kept(tool_name: &str) -> bool {
    !UNKEPT_TOOLS.contains(&tool_name) && !MEMORY_TOOLS.contains(&tool_name)
}

/// An argument whose value an earlier call returned.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct ArgumentLink {
    /// JSON pointer of the argument.
    pub argument: String,
    /// The earlier call: its index in the turn, or in the sequence for [`ArgumentSource`].
    pub step: usize,
    /// JSON pointer of the value in that call's result (`""` for the whole result).
    pub output: String,
    /// The result holds the value itself; `false` when the value occurs inside its text.
    pub exact: bool,
}

/// One call as the trail keeps it.
#[derive(Debug, Clone, PartialEq)]
pub struct TrailStep {
    pub name: String,
    pub arguments: Value,
    /// The result as JSON, or as one string when it is text; `None` when the reply did not keep it.
    pub output: Option<Value>,
    pub ok: bool,
    /// Run time; only the calls of the running turn have one.
    pub duration_ms: Option<u64>,
    pub links: Vec<ArgumentLink>,
}

impl TrailStep {
    /// A call an earlier reply kept as a tool part.
    pub fn from_part(part: &ToolPart) -> Self {
        Self {
            name: part.name.clone(),
            arguments: part.arguments.clone().unwrap_or(Value::Null),
            output: part.result.clone(),
            ok: !part.failed,
            duration_ms: None,
            links: Vec::new(),
        }
    }

    fn recorded(recorded: &Recorded) -> Self {
        let output = serde_json::from_str::<Value>(&recorded.call.output)
            .unwrap_or_else(|_| Value::String(recorded.call.output.clone()));
        Self {
            name: recorded.call.name.clone(),
            arguments: recorded.call.arguments.clone(),
            output: Some(output),
            ok: !output_failed(&recorded.call.output),
            duration_ms: Some(recorded.duration_ms),
            links: Vec::new(),
        }
    }

    fn minable(&self) -> bool {
        self.ok
            && self.arguments.is_object()
            && !UNMINED_TOOLS.contains(&self.name.as_str())
            && !UNMINED_PREFIXES
                .iter()
                .any(|prefix| self.name.starts_with(prefix))
    }
}

fn push_pointer_token(path: &mut String, token: &str) {
    path.push('/');
    path.push_str(&token.replace('~', "~0").replace('/', "~1"));
}

/// The scalar leaves of `value` with their JSON pointers, depth-first in document order, bounded.
fn leaves(value: &Value) -> Vec<(String, &Value)> {
    fn walk<'v>(
        value: &'v Value,
        path: &mut String,
        depth: usize,
        out: &mut Vec<(String, &'v Value)>,
    ) {
        if out.len() >= MAX_LEAVES {
            return;
        }
        match value {
            Value::Object(map) if depth < MAX_DEPTH => {
                for (key, child) in map {
                    let length = path.len();
                    push_pointer_token(path, key);
                    walk(child, path, depth + 1, out);
                    path.truncate(length);
                }
            }
            Value::Array(items) if depth < MAX_DEPTH => {
                for (index, child) in items.iter().take(MAX_ARRAY_ITEMS).enumerate() {
                    let length = path.len();
                    push_pointer_token(path, &index.to_string());
                    walk(child, path, depth + 1, out);
                    path.truncate(length);
                }
            }
            Value::Object(_) | Value::Array(_) => {}
            scalar => out.push((path.clone(), scalar)),
        }
    }
    let mut out = Vec::new();
    walk(value, &mut String::new(), 0, &mut out);
    out
}

/// The text a value is matched by: a string or a number of 3 to 256 characters.
fn link_text(value: &Value) -> Option<String> {
    let text = match value {
        Value::String(text) => text.trim().to_string(),
        Value::Number(number) => number.to_string(),
        _ => return None,
    };
    (MIN_LINK_CHARS..=MAX_LINK_CHARS)
        .contains(&text.chars().count())
        .then_some(text)
}

fn clip_bytes(text: &str, max: usize) -> &str {
    if text.len() <= max {
        return text;
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// What a result offers to links: its values by text, and its strings to search in.
struct OutputIndex {
    values: BTreeMap<String, String>,
    texts: Vec<(String, String)>,
}

impl OutputIndex {
    fn of(step: &TrailStep) -> Self {
        let mut values = BTreeMap::new();
        let mut texts = Vec::new();
        let mut budget = MAX_TEXT_BYTES;
        for (pointer, value) in step.output.as_ref().map(leaves).unwrap_or_default() {
            if let Some(text) = link_text(value) {
                values.entry(text).or_insert_with(|| pointer.clone());
            }
            if let Value::String(text) = value
                && budget > 0
            {
                let clipped = clip_bytes(text, budget);
                budget -= clipped.len();
                texts.push((pointer, clipped.to_string()));
            }
        }
        Self { values, texts }
    }

    fn exact(&self, text: &str) -> Option<&String> {
        self.values.get(text)
    }

    fn containing(&self, text: &str) -> Option<&String> {
        self.texts
            .iter()
            .find(|(_, haystack)| haystack.contains(text))
            .map(|(pointer, _)| pointer)
    }
}

/// Links of `arguments` to the `earlier` results, latest first: the nearest result that holds a
/// value, then the nearest whose text contains it.
fn link_arguments(arguments: &Value, earlier: &[(usize, &OutputIndex)]) -> Vec<ArgumentLink> {
    let mut links = Vec::new();
    let mut searches = 0;
    for (argument, value) in leaves(arguments) {
        if links.len() >= MAX_LINKS {
            break;
        }
        let Some(text) = link_text(value) else {
            continue;
        };
        let exact = earlier
            .iter()
            .find_map(|(step, index)| index.exact(&text).map(|output| (*step, output, true)));
        let found = exact.or_else(|| {
            if text.chars().count() < MIN_TEXT_LINK_CHARS || searches >= MAX_TEXT_SEARCHES {
                return None;
            }
            searches += 1;
            earlier.iter().find_map(|(step, index)| {
                index.containing(&text).map(|output| (*step, output, false))
            })
        });
        if let Some((step, output, exact)) = found {
            links.push(ArgumentLink {
                argument,
                step,
                output: output.clone(),
                exact,
            });
        }
    }
    links
}

/// `steps` with the links of their latest [`MAX_TRAIL_STEPS`] calls to the [`LINK_LOOKBACK`]
/// calls before each.
pub fn linked(mut steps: Vec<TrailStep>) -> Vec<TrailStep> {
    let first = steps.len().saturating_sub(MAX_TRAIL_STEPS);
    let from = first.saturating_sub(LINK_LOOKBACK);
    let indices: Vec<OutputIndex> = steps[from..].iter().map(OutputIndex::of).collect();
    let links: Vec<Vec<ArgumentLink>> = (first..steps.len())
        .map(|position| {
            let earlier: Vec<(usize, &OutputIndex)> = (position.saturating_sub(LINK_LOOKBACK)
                ..position)
                .rev()
                .map(|step| (step, &indices[step - from]))
                .collect();
            link_arguments(&steps[position].arguments, &earlier)
        })
        .collect();
    for (step, links) in steps[first..].iter_mut().zip(links) {
        step.links = links;
    }
    steps
}

/// Where an argument of a mined sequence's call comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ArgumentSource {
    /// The same value every time: it stays as in [`SequenceStep::arguments`].
    Constant,
    /// The value differed between the runs: an input of the workflow.
    Input,
    /// Every run took it from the same place in an earlier call of the sequence.
    Linked {
        step: usize,
        output: String,
        exact: bool,
    },
}

/// One call of a mined sequence.
#[derive(Debug, Clone, PartialEq)]
pub struct SequenceStep {
    pub tool: String,
    /// The arguments of its first run.
    pub arguments: Value,
    /// Each argument by JSON pointer, in document order.
    pub sources: Vec<(String, ArgumentSource)>,
}

/// A tool sequence the bot ran again and again.
#[derive(Debug, Clone, PartialEq)]
pub struct MinedSequence {
    /// `s1`, `s2` … by rank.
    pub id: String,
    pub tools: Vec<String>,
    /// Where it ran, as (reply, first call), oldest first; runs in one reply never overlap.
    pub occurrences: Vec<(usize, usize)>,
    pub steps: Vec<SequenceStep>,
}

impl MinedSequence {
    /// Model rounds the runs would have saved as one call each.
    pub fn rounds_saved(&self) -> usize {
        (self.tools.len() - 1) * self.occurrences.len()
    }
}

fn holds(longer: &[&str], shorter: &[&str]) -> bool {
    longer.len() >= shorter.len() && longer.windows(shorter.len()).any(|part| part == shorter)
}

fn classify(
    trails: &[Vec<TrailStep>],
    length: usize,
    runs: &[(usize, usize)],
) -> Vec<SequenceStep> {
    let runs = &runs[..runs.len().min(MAX_CLASSIFIED)];
    let indices: Vec<Vec<OutputIndex>> = runs
        .iter()
        .map(|(trail, start)| {
            trails[*trail][*start..start + length]
                .iter()
                .map(OutputIndex::of)
                .collect()
        })
        .collect();
    let (first_trail, first_start) = runs[0];
    (0..length)
        .map(|position| {
            let first = &trails[first_trail][first_start + position];
            let links: Vec<Vec<ArgumentLink>> = runs
                .iter()
                .zip(&indices)
                .map(|((trail, start), outputs)| {
                    let earlier: Vec<(usize, &OutputIndex)> = (0..position)
                        .rev()
                        .map(|step| (step, &outputs[step]))
                        .collect();
                    link_arguments(&trails[*trail][start + position].arguments, &earlier)
                })
                .collect();
            let sources = leaves(&first.arguments)
                .into_iter()
                .take(MAX_SOURCES)
                .map(|(pointer, value)| {
                    let linked: Option<Vec<&ArgumentLink>> = links
                        .iter()
                        .map(|run| run.iter().find(|link| link.argument == pointer))
                        .collect();
                    let source = match linked {
                        Some(found)
                            if found.windows(2).all(|pair| {
                                (pair[0].step, &pair[0].output, pair[0].exact)
                                    == (pair[1].step, &pair[1].output, pair[1].exact)
                            }) =>
                        {
                            ArgumentSource::Linked {
                                step: found[0].step,
                                output: found[0].output.clone(),
                                exact: found[0].exact,
                            }
                        }
                        _ if runs.iter().all(|(trail, start)| {
                            trails[*trail][start + position].arguments.pointer(&pointer)
                                == Some(value)
                        }) =>
                        {
                            ArgumentSource::Constant
                        }
                        _ => ArgumentSource::Input,
                    };
                    (pointer, source)
                })
                .collect();
            SequenceStep {
                tool: first.name.clone(),
                arguments: first.arguments.clone(),
                sources,
            }
        })
        .collect()
}

/// Where one sequence ran: (reply, its first call).
type Runs = Vec<(usize, usize)>;

/// The tool sequences of 2 to 6 successful calls, of at least two tools, that ran at least
/// [`MIN_REPEATS`] times in `trails` (one list of calls per reply, oldest first), best first by
/// the rounds they would save. A sequence that holds or is held by a better one is left out.
/// Pure and deterministic; reads the latest [`MAX_MINED_TRAILS`] replies, their first
/// [`MAX_TRAIL_STEPS`] calls and at most [`MAX_WINDOWS`] windows.
pub fn mine_sequences(trails: &[Vec<TrailStep>]) -> Vec<MinedSequence> {
    let trails: Vec<Vec<TrailStep>> = trails[trails.len().saturating_sub(MAX_MINED_TRAILS)..]
        .iter()
        .map(|trail| trail.iter().take(MAX_TRAIL_STEPS).cloned().collect())
        .collect();
    let mut found: BTreeMap<Vec<&str>, Runs> = BTreeMap::new();
    let mut windows = 0;
    'scan: for (trail_index, trail) in trails.iter().enumerate() {
        for length in MIN_SEQUENCE..=MAX_SEQUENCE.min(trail.len()) {
            for start in 0..=trail.len() - length {
                windows += 1;
                if windows > MAX_WINDOWS {
                    break 'scan;
                }
                let window = &trail[start..start + length];
                if !window.iter().all(TrailStep::minable) {
                    continue;
                }
                let tools: Vec<&str> = window.iter().map(|step| step.name.as_str()).collect();
                if tools.iter().all(|tool| *tool == tools[0]) {
                    continue;
                }
                let runs = found.entry(tools).or_default();
                let overlaps = runs.last().is_some_and(|(last_trail, last_start)| {
                    *last_trail == trail_index && last_start + length > start
                });
                if !overlaps {
                    runs.push((trail_index, start));
                }
            }
        }
    }
    let mut candidates: Vec<(Vec<&str>, Runs)> = found
        .into_iter()
        .filter(|(_, runs)| runs.len() >= MIN_REPEATS)
        .collect();
    candidates.sort_by(|(left, left_runs), (right, right_runs)| {
        ((right.len() - 1) * right_runs.len())
            .cmp(&((left.len() - 1) * left_runs.len()))
            .then(right.len().cmp(&left.len()))
            .then(left.cmp(right))
    });
    let mut chosen: Vec<(Vec<&str>, Runs)> = Vec::new();
    for (tools, runs) in candidates {
        if chosen.len() >= MAX_SEQUENCES {
            break;
        }
        if chosen
            .iter()
            .any(|(other, _)| holds(other, &tools) || holds(&tools, other))
        {
            continue;
        }
        chosen.push((tools, runs));
    }
    chosen
        .into_iter()
        .enumerate()
        .map(|(rank, (tools, runs))| MinedSequence {
            id: format!("s{}", rank + 1),
            steps: classify(&trails, tools.len(), &runs),
            tools: tools.into_iter().map(str::to_string).collect(),
            occurrences: runs,
        })
        .collect()
}

#[derive(Debug, Clone)]
struct Recorded {
    call: ToolCall,
    duration_ms: u64,
}

struct TrailInner {
    prior: Option<TrailSection>,
    calls: Mutex<Vec<Option<Recorded>>>,
}

/// The trail of one turn: the section of earlier calls it shows and the calls it makes.
#[derive(Clone)]
pub struct ToolTrail(Arc<TrailInner>);

impl ToolTrail {
    /// `prior` is the section the host built from the bot's earlier replies.
    pub fn new(prior: Option<TrailSection>) -> Self {
        Self(Arc::new(TrailInner {
            prior,
            calls: Mutex::new(Vec::new()),
        }))
    }

    pub fn section(&self) -> Option<&TrailSection> {
        self.0.prior.as_ref()
    }

    /// The finished calls of this turn in the order they started.
    pub fn calls(&self) -> Vec<ToolCall> {
        self.lock()
            .iter()
            .flatten()
            .map(|recorded| recorded.call.clone())
            .collect()
    }

    /// The finished calls of this turn with their run time, outcome and links.
    pub fn steps(&self) -> Vec<TrailStep> {
        linked(
            self.lock()
                .iter()
                .flatten()
                .map(TrailStep::recorded)
                .collect(),
        )
    }

    /// The sequences the bot's earlier replies repeat ([`mine_sequences`]).
    pub fn mined(&self) -> Vec<MinedSequence> {
        let replies: Vec<Vec<TrailStep>> = self
            .section()
            .map(|section| {
                section
                    .replies
                    .iter()
                    .map(|parts| parts.iter().map(TrailStep::from_part).collect())
                    .collect()
            })
            .unwrap_or_default();
        mine_sequences(&replies)
    }

    /// Puts this turn's calls on its reply `body` as tool parts.
    pub fn attach(&self, body: &mut Value) {
        attach_tool_parts(body, &self.calls());
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<Option<Recorded>>> {
        self.0
            .calls
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn begin(&self) -> usize {
        let mut calls = self.lock();
        calls.push(None);
        calls.len() - 1
    }

    fn finish(&self, slot: usize, call: ToolCall, duration_ms: u64) {
        if let Some(entry) = self.lock().get_mut(slot) {
            *entry = Some(Recorded { call, duration_ms });
        }
    }
}

impl fmt::Debug for ToolTrail {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ToolTrail")
            .field("prior", &self.0.prior.is_some())
            .field("calls", &self.lock().len())
            .finish()
    }
}

impl PartialEq for ToolTrail {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for ToolTrail {}

/// Records every call the model makes, with the output it reads and its run time, into the
/// turn's trail. A read that ran before the model asked for it goes in only once a call of the
/// reply uses its result.
pub(super) struct TrailBridge {
    trail: ToolTrail,
    inner: Arc<dyn PlatformToolBridge>,
}

impl TrailBridge {
    pub(super) fn new(trail: ToolTrail, inner: Arc<dyn PlatformToolBridge>) -> Self {
        Self { trail, inner }
    }
}

#[async_trait]
impl PlatformToolBridge for TrailBridge {
    async fn call(&self, tool_name: &str, arguments: Value) -> String {
        if !kept(tool_name) {
            return self.inner.call(tool_name, arguments).await;
        }
        let speculation = current_speculation();
        let slot = speculation.is_none().then(|| self.trail.begin());
        let started = Instant::now();
        let output = self.inner.call(tool_name, arguments.clone()).await;
        let duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        let call = ToolCall {
            name: tool_name.to_string(),
            arguments,
            output: output.clone(),
        };
        match (slot, speculation) {
            (Some(slot), _) => self.trail.finish(slot, call, duration_ms),
            (None, Some(speculation)) => {
                let trail = self.trail.clone();
                speculation.defer(move || trail.finish(trail.begin(), call, duration_ms));
            }
            (None, None) => {}
        }
        output
    }

    async fn clearance(&self, tool_name: &str, arguments: &Value) -> Clearance {
        self.inner.clearance(tool_name, arguments).await
    }

    fn supports_tool(&self, tool_name: &str) -> bool {
        self.inner.supports_tool(tool_name)
    }

    async fn drain_steering(&self) -> Vec<String> {
        self.inner.drain_steering().await
    }

    fn watches_room(&self) -> bool {
        self.inner.watches_room()
    }

    async fn drain_room_updates(&self) -> Vec<String> {
        self.inner.drain_room_updates().await
    }

    async fn is_cancelled(&self) -> bool {
        self.inner.is_cancelled().await
    }

    fn cancel_poll_interval(&self) -> std::time::Duration {
        self.inner.cancel_poll_interval()
    }

    async fn prewarm(&self, tool_name: &str) {
        self.inner.prewarm(tool_name).await
    }

    async fn prewarm_call(&self, tool_name: &str, arguments: &Value) {
        self.inner.prewarm_call(tool_name, arguments).await
    }

    async fn side_by_side_reads(&self, tool_name: &str, arguments: &Value) -> usize {
        self.inner.side_by_side_reads(tool_name, arguments).await
    }

    async fn drain_surface_events(&self) -> Vec<String> {
        self.inner.drain_surface_events().await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flow_like_types::bot_message::MessageBody;
    use serde_json::json;

    struct Echo;

    #[async_trait]
    impl PlatformToolBridge for Echo {
        async fn call(&self, tool_name: &str, arguments: Value) -> String {
            if tool_name == "slow" {
                flow_like_types::tokio::time::sleep(std::time::Duration::from_millis(30)).await;
            }
            if tool_name == "broken" {
                return json!({ "status": "error", "message": "no" }).to_string();
            }
            json!({ "status": "ok", "tool": tool_name, "args": arguments }).to_string()
        }
    }

    #[tokio::test]
    async fn the_trail_keeps_calls_in_order_and_skips_working_state_tools() {
        let trail = ToolTrail::new(None);
        let bridge = TrailBridge::new(trail.clone(), Arc::new(Echo));
        bridge
            .call("database_tool", json!({ "table_name": "cards" }))
            .await;
        bridge.call(NOTES_WRITE_TOOL, json!({ "key": "k" })).await;
        bridge.call("memory_search", json!({ "query": "x" })).await;
        bridge
            .call(tools::user_context::USER_CONTEXT_REQUEST, json!({}))
            .await;
        bridge
            .call("web_fetch", json!({ "url": "https://x" }))
            .await;

        let names: Vec<String> = trail.calls().into_iter().map(|call| call.name).collect();
        assert_eq!(names, ["database_tool", "web_fetch"]);

        let mut body = json!({ "text": "Karte 3" });
        trail.attach(&mut body);
        let parsed = MessageBody::parse(&body).unwrap();
        assert_eq!(parsed.parts.len(), 2);
        assert_eq!(parsed.parts[1].id(), "t2");
    }

    #[tokio::test]
    async fn steps_carry_run_time_outcome_and_links_to_earlier_results() {
        let trail = ToolTrail::new(None);
        let bridge = TrailBridge::new(trail.clone(), Arc::new(Echo));
        bridge.call("slow", json!({ "id": "order-4711" })).await;
        bridge.call("broken", json!({})).await;
        bridge
            .call(
                "lookup",
                json!({ "order": "order-4711", "note": "see order-4711 today", "n": 1 }),
            )
            .await;

        let steps = trail.steps();
        assert_eq!(steps.len(), 3);
        assert!(steps[0].duration_ms.unwrap() >= 30);
        assert!(steps[0].ok);
        assert!(!steps[1].ok);
        assert_eq!(
            steps[2].links,
            [ArgumentLink {
                argument: "/order".into(),
                step: 0,
                output: "/args/id".into(),
                exact: true,
            }]
        );
        assert!(steps[0].links.is_empty());
    }

    fn step(name: &str, arguments: Value, output: Value) -> TrailStep {
        TrailStep {
            name: name.into(),
            arguments,
            output: Some(output),
            ok: true,
            duration_ms: None,
            links: Vec::new(),
        }
    }

    #[test]
    fn a_value_inside_an_earlier_text_links_without_an_exact_path() {
        let steps = linked(vec![
            step(
                "search",
                json!({ "q": "kev" }),
                json!({ "text": "go to https://x.example/feed now" }),
            ),
            step(
                "fetch",
                json!({ "url": "https://x.example/feed" }),
                json!({}),
            ),
        ]);
        assert_eq!(
            steps[1].links,
            [ArgumentLink {
                argument: "/url".into(),
                step: 0,
                output: "/text".into(),
                exact: false,
            }]
        );
    }

    #[test]
    fn short_and_boolean_values_never_link() {
        let steps = linked(vec![
            step("a", json!({}), json!({ "n": 12, "ok": true, "id": "ab" })),
            step("b", json!({ "n": 12, "ok": true, "id": "ab" }), json!({})),
        ]);
        assert!(steps[1].links.is_empty());
    }

    /// A reply that lists orders, reads one and mails it, with this run's own values.
    fn routine(order: &str, recipient: &str) -> Vec<TrailStep> {
        vec![
            step(
                "database_tool",
                json!({ "operation": "query", "query": { "sql": "SELECT id FROM orders" } }),
                json!({ "rows": [{ "id": order }] }),
            ),
            step(
                "call_app_event",
                json!({ "app_id": "crm", "event_id": "invoice", "payload": { "order": order } }),
                json!({ "status": "ok", "url": format!("https://crm.example/{order}.pdf") }),
            ),
            step(
                "email_send",
                json!({ "to": [recipient], "subject": "Invoice", "file": format!("https://crm.example/{order}.pdf") }),
                json!({ "status": "ok" }),
            ),
        ]
    }

    #[test]
    fn mining_finds_the_repeated_sequence_and_where_its_arguments_come_from() {
        let trails = vec![
            routine("o-100", "a@x.de"),
            vec![step(
                "web_fetch",
                json!({ "url": "https://y" }),
                json!("text"),
            )],
            routine("o-200", "b@x.de"),
            routine("o-300", "c@x.de"),
        ];
        let mined = mine_sequences(&trails);
        assert_eq!(mined.len(), 1, "{mined:#?}");
        let sequence = &mined[0];
        assert_eq!(sequence.id, "s1");
        assert_eq!(
            sequence.tools,
            ["database_tool", "call_app_event", "email_send"]
        );
        assert_eq!(sequence.occurrences, [(0, 0), (2, 0), (3, 0)]);
        assert_eq!(sequence.rounds_saved(), 6);
        let sources = |position: usize| -> Vec<(String, ArgumentSource)> {
            sequence.steps[position].sources.clone()
        };
        assert_eq!(
            sources(0),
            [
                ("/operation".to_string(), ArgumentSource::Constant),
                ("/query/sql".to_string(), ArgumentSource::Constant),
            ]
        );
        assert!(sources(1).contains(&(
            "/payload/order".to_string(),
            ArgumentSource::Linked {
                step: 0,
                output: "/rows/0/id".into(),
                exact: true,
            }
        )));
        assert!(sources(2).contains(&("/to/0".to_string(), ArgumentSource::Input)));
        assert!(sources(2).contains(&(
            "/file".to_string(),
            ArgumentSource::Linked {
                step: 1,
                output: "/url".into(),
                exact: true,
            }
        )));
    }

    #[test]
    fn mining_is_deterministic_and_needs_three_successful_runs() {
        let trails = vec![
            routine("o-1", "a@x.de"),
            routine("o-2", "b@x.de"),
            routine("o-3", "c@x.de"),
        ];
        assert_eq!(mine_sequences(&trails), mine_sequences(&trails));

        let mut failing = trails.clone();
        failing[2][1].ok = false;
        assert!(mine_sequences(&failing).is_empty());

        assert!(mine_sequences(&trails[..2]).is_empty());
    }

    #[test]
    fn one_tool_again_and_again_proposals_and_the_bots_browser_are_not_sequences() {
        let same: Vec<Vec<TrailStep>> = (0..5)
            .map(|_| vec![step("web_fetch", json!({ "url": "https://a" }), json!("x")); 4])
            .collect();
        assert!(mine_sequences(&same).is_empty());

        let proposing: Vec<Vec<TrailStep>> = (0..5)
            .map(|_| {
                vec![
                    step("list_apps", json!({}), json!({})),
                    step(
                        WORKFLOW_PROPOSE_TOOL,
                        json!({ "sequence": "s1" }),
                        json!({}),
                    ),
                ]
            })
            .collect();
        assert!(mine_sequences(&proposing).is_empty());

        let browsing: Vec<Vec<TrailStep>> = (0..5)
            .map(|_| {
                vec![
                    step("browser_open", json!({ "url": "https://a" }), json!({})),
                    step("browser_act", json!({ "ref": "e12" }), json!({})),
                    step("computer_screenshot", json!({}), json!({})),
                ]
            })
            .collect();
        assert!(mine_sequences(&browsing).is_empty());
    }

    #[test]
    fn mining_stays_within_its_caps() {
        let tools = ["a", "b", "c", "d"];
        let long: Vec<TrailStep> = (0..500)
            .map(|index| {
                step(
                    tools[index % 4],
                    json!({ "i": index }),
                    json!({ "v": index }),
                )
            })
            .collect();
        let trails: Vec<Vec<TrailStep>> = vec![long; 200];
        let mined = mine_sequences(&trails);
        assert!(mined.len() <= MAX_SEQUENCES);
        for sequence in &mined {
            assert!((MIN_SEQUENCE..=MAX_SEQUENCE).contains(&sequence.tools.len()));
            assert!(
                sequence
                    .occurrences
                    .iter()
                    .all(|(trail, start)| *trail < MAX_MINED_TRAILS
                        && start + sequence.tools.len() <= MAX_TRAIL_STEPS)
            );
            assert!(
                sequence
                    .steps
                    .iter()
                    .all(|step| step.sources.len() <= MAX_SOURCES)
            );
        }
        assert_eq!(mine_sequences(&trails), mined);
    }

    #[test]
    fn the_longest_saving_sequence_wins_over_the_ones_it_holds() {
        let trails: Vec<Vec<TrailStep>> = (0..4)
            .map(|run| {
                vec![
                    step("a", json!({ "x": run }), json!({})),
                    step("b", json!({}), json!({})),
                    step("c", json!({}), json!({})),
                ]
            })
            .collect();
        let mined = mine_sequences(&trails);
        assert_eq!(mined.len(), 1);
        assert_eq!(mined[0].tools, ["a", "b", "c"]);
        assert_eq!(
            mined[0].steps[0].sources,
            [("/x".to_string(), ArgumentSource::Input)]
        );
    }
}
