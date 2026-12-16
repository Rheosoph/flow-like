//! Anthropic prompt caching for a system prompt whose head stays the same from call to call.
//!
//! A bot turn's system prompt opens with sections that only change when the bot does and ends with
//! its per-turn context (time, memory). The caller that built it runs its model calls inside
//! [`with_stable_system_prefix`]. Clients that read explicit cache breakpoints then send the stable
//! head as its own system block marked `cache_control` and the rest as a second, unmarked block, so
//! the tools and the head are read from cache by the next call. Automatic caching also keeps the
//! growing message history reusable within a turn. Anthropic's Messages API reads these settings,
//! and OpenRouter does for Claude models. Other requests leave their client unchanged.
//!
//! A bot turn's main requests on the Messages API are also shaped by [`TurnRequests`]: the turn
//! context moves after the history, effort changes per turn without touching the cached prefix,
//! and the Claude API reports why a request missed the cache.

use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, Mutex};

use bytes::Bytes;
use futures::StreamExt;
use rig::http_client::{
    self, HttpClientExt, LazyBody, MultipartForm, Request, Response, StreamingResponse,
    sse::BoxedStream,
};
use rig::wasm_compat::WasmCompatSend;
use serde_json::{Map, Value, json};

use crate::authorization::AuthorizedHttpClient;

mod prewarm;

pub use prewarm::{
    CACHE_WARM_FOR, PREWARM_DEBOUNCE, PrewarmCounts, PrewarmOutcome, PrewarmSkip, PrewarmUsage,
    prewarm_conversation, prewarm_counts,
};

tokio::task_local! {
    static STABLE_SYSTEM_PREFIX: Arc<str>;
    static CACHE_SESSION_KEY: Option<String>;
    static TURN_REQUESTS: TurnRequests;
}

const ANTHROPIC_HOST: &str = "api.anthropic.com";
const EFFORT_BETA: &str = "mid-conversation-output-config-2026-07-01";
const MAX_BREAKPOINTS: usize = 4;

/// The main model requests of one bot turn. Between [`TurnRequests::arm`] and the drop of its
/// guard, a Messages request sent inside [`TurnRequests::scope`] is shaped by the armed
/// [`TurnRequest`] and its stream reports the message id and cache diagnostics back here. Other
/// requests of the turn (research, vision, summaries) pass unchanged.
#[derive(Clone, Debug, Default)]
pub struct TurnRequests(Arc<Mutex<TurnState>>);

#[derive(Debug, Default)]
struct TurnState {
    armed: Option<Arc<TurnRequest>>,
    previous_message_id: Option<String>,
    cache_miss: Option<CacheMiss>,
    late_at: Option<usize>,
    late_applied: bool,
}

/// What the turn's next model request carries beyond the body rig writes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TurnRequest {
    /// The framed host-context block that opens the turn's newest user message, exactly as sent.
    pub context_block: Option<String>,
    /// The same context unframed, for a model that takes it as a `role: system` message.
    pub context: String,
    /// How many blocks of that user message, after the context block, the user wrote.
    pub user_blocks: usize,
    /// The turn's effort level, sent as a per-message effort change where the model takes one.
    pub effort: Option<&'static str>,
    /// The level the request body names for the user's own pick. Where the model takes
    /// per-message effort, the body keeps this level so its cached prefix never changes with
    /// the turn's effort.
    pub anchor_effort: Option<&'static str>,
    /// A level that arrived after the turn's first request. Where the model takes per-message
    /// effort, it follows the newest tool results as one appended effort-only system message,
    /// from the round that first carries it to the end of the turn.
    pub late_effort: Option<&'static str>,
    /// The text that opens the turn's user message, for a turn without a context block: the
    /// per-message effort goes right after that message.
    pub opener: Option<String>,
    /// The run may vary effort per turn, so every request names the per-message effort beta.
    pub effort_beta: bool,
    /// The request lists the turn's tools but must not call one.
    pub no_tools: bool,
}

/// Why Anthropic did not read a request's prefix from its cache, from the response's
/// `diagnostics.cache_miss_reason`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CacheMiss {
    pub reason: String,
    pub missed_tokens: Option<u64>,
}

/// Disarms its [`TurnRequests`] when dropped.
#[must_use = "the request is disarmed when the guard drops"]
pub struct ArmedRequest<'a>(&'a TurnRequests);

impl Drop for ArmedRequest<'_> {
    fn drop(&mut self) {
        self.0.state().armed = None;
    }
}

impl TurnRequests {
    pub async fn scope<F: Future>(&self, future: F) -> F::Output {
        TURN_REQUESTS.scope(self.clone(), future).await
    }

    pub fn arm(&self, request: TurnRequest) -> ArmedRequest<'_> {
        let mut state = self.state();
        state.armed = Some(Arc::new(request));
        state.cache_miss = None;
        drop(state);
        ArmedRequest(self)
    }

    /// Whether a late effort level reached a request as a per-message effort change.
    pub fn late_effort_applied(&self) -> bool {
        self.state().late_applied
    }

    fn pin_late(&self, messages: usize) -> usize {
        *self.state().late_at.get_or_insert(messages)
    }

    fn mark_late_applied(&self) {
        self.state().late_applied = true;
    }

    /// The cache miss the last armed response reported, if any.
    pub fn take_cache_miss(&self) -> Option<CacheMiss> {
        self.state().cache_miss.take()
    }

    fn state(&self) -> std::sync::MutexGuard<'_, TurnState> {
        self.0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn armed() -> Option<(Self, Arc<TurnRequest>, Option<String>)> {
        TURN_REQUESTS
            .try_with(|requests| {
                let state = requests.state();
                let armed = state.armed.clone()?;
                Some((requests.clone(), armed, state.previous_message_id.clone()))
            })
            .ok()
            .flatten()
    }

    /// Reads the id and cache diagnostics from a stream's `message_start` event.
    fn observe(&self, event: &Value) {
        let Some(message) = event.get("message") else {
            return;
        };
        let miss = message
            .pointer("/diagnostics/cache_miss_reason")
            .and_then(|reason| {
                Some(CacheMiss {
                    reason: reason.get("type")?.as_str()?.to_owned(),
                    missed_tokens: reason
                        .get("cache_missed_input_tokens")
                        .and_then(Value::as_u64),
                })
            });
        if let Some(miss) = &miss {
            tracing::info!(
                reason = %miss.reason,
                missed_tokens = ?miss.missed_tokens,
                "Anthropic prompt cache miss"
            );
        }
        let mut state = self.state();
        if let Some(id) = message.get("id").and_then(Value::as_str) {
            state.previous_message_id = Some(id.to_owned());
        }
        state.cache_miss = miss;
    }
}

/// A Claude model id's family and version, as far as the request shaping below needs them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ClaudeModel<'a> {
    family: &'a str,
    version: (u32, u32),
}

impl<'a> ClaudeModel<'a> {
    fn parse(model: &'a str) -> Option<Self> {
        let rest = &model[model.find("claude")? + "claude".len()..];
        let mut family = None;
        let mut version = Vec::with_capacity(2);
        for token in rest
            .split(['-', '@', ':', '.', '_'])
            .filter(|t| !t.is_empty())
        {
            if matches!(token, "opus" | "sonnet" | "haiku" | "fable" | "mythos") {
                family = Some(token);
                continue;
            }
            match token.parse::<u32>() {
                Ok(number) if number < 100 && version.len() < 2 => version.push(number),
                _ => break,
            }
        }
        Some(Self {
            family: family?,
            version: (
                version.first().copied().unwrap_or(0),
                version.get(1).copied().unwrap_or(0),
            ),
        })
    }

    /// Takes `role: system` messages inside `messages` (Claude Sonnet 5 does not).
    fn takes_system_messages(self) -> bool {
        match self.family {
            "fable" | "mythos" => true,
            "opus" => self.version >= (5, 0) || self.version == (4, 8),
            "sonnet" | "haiku" => self.version >= (5, 5),
            _ => false,
        }
    }

    /// Takes a per-message effort change (beta `mid-conversation-output-config-2026-07-01`).
    fn takes_message_effort(self) -> bool {
        match self.family {
            "fable" | "mythos" => self.version >= (5, 1),
            "opus" => self.version >= (5, 0),
            "sonnet" | "haiku" => self.version >= (5, 5),
            _ => false,
        }
    }
}

/// Per-message effort is a 400 with thinking switched off (`disabled`, `between_tools`).
fn thinks(body: &Value) -> bool {
    body.pointer("/thinking/type")
        .and_then(Value::as_str)
        .is_none_or(|kind| kind == "adaptive")
}

/// Shapes an armed Messages request. Returns the beta the request has to name, if any.
///
/// On the Claude API, a model that takes mid-conversation system messages gets the turn context
/// as one, right after the user message rig opened with it, and that message's own last block
/// becomes the history's cache breakpoint; the turn's effort goes directly after the same user
/// message. Every request there asks for cache diagnostics against the previous response.
fn shape_turn_request(
    body: &mut Value,
    turn: &TurnRequest,
    cached: bool,
    first_party: bool,
    previous_message_id: Option<&str>,
    late_at: Option<usize>,
) -> Shaped {
    let mut shaped = Shaped::default();
    if turn.no_tools
        && body
            .get("tools")
            .and_then(Value::as_array)
            .is_some_and(|tools| !tools.is_empty())
    {
        body["tool_choice"] = json!({"type": "none"});
    }
    if !first_party {
        return shaped;
    }
    if body.get("diagnostics").is_none() {
        body["diagnostics"] = json!({ "previous_message_id": previous_message_id });
    }
    let model = body
        .get("model")
        .and_then(Value::as_str)
        .map(str::to_ascii_lowercase);
    let Some(claude) = model.as_deref().and_then(ClaudeModel::parse) else {
        return shaped;
    };
    let message_effort = claude.takes_message_effort() && thinks(body);
    let effort = turn.effort.filter(|_| message_effort);
    if message_effort && (turn.effort.is_some() || turn.late_effort.is_some()) {
        keep_anchor_effort(body, turn.anchor_effort);
    }
    if message_effort {
        shaped.late_applied = insert_late_effort(body, turn.late_effort, late_at);
    }
    if claude.takes_system_messages() {
        if turn.context_block.is_some() {
            move_context_to_system(body, turn, cached, effort);
        } else if let (Some(effort), Some(opener)) = (effort, turn.opener.as_deref()) {
            insert_effort_after_opener(body, opener, effort);
        }
    }
    shaped.beta = (turn.effort_beta && claude.takes_message_effort()).then_some(EFFORT_BETA);
    shaped
}

#[derive(Default)]
struct Shaped {
    beta: Option<&'static str>,
    late_applied: bool,
}

fn effort_message(effort: &str) -> Value {
    json!({"role": "system", "content": [], "output_config": {"effort": effort}})
}

/// Puts the body's own effort back to the user's pick, since the turn's effort travels as a message.
fn keep_anchor_effort(body: &mut Value, anchor: Option<&str>) {
    if let Some(anchor) = anchor
        && body.pointer("/output_config/effort").is_some()
    {
        body["output_config"]["effort"] = json!(anchor);
    }
}

fn insert_late_effort(body: &mut Value, effort: Option<&str>, at: Option<usize>) -> bool {
    let (Some(effort), Some(at)) = (effort, at) else {
        return false;
    };
    let Some(messages) = body.get_mut("messages").and_then(Value::as_array_mut) else {
        return false;
    };
    let at = at.min(messages.len());
    messages.insert(at, effort_message(effort));
    true
}

fn insert_effort_after_opener(body: &mut Value, opener: &str, effort: &str) {
    let Some(messages) = body.get_mut("messages").and_then(Value::as_array_mut) else {
        return;
    };
    let Some(index) = messages.iter().rposition(|message| {
        message.get("role").and_then(Value::as_str) == Some("user")
            && message
                .get("content")
                .and_then(Value::as_array)
                .is_some_and(|content| {
                    content.iter().all(|block| {
                        block.get("type").and_then(Value::as_str) != Some("tool_result")
                    }) && content.iter().any(|block| {
                        block.get("type").and_then(Value::as_str) == Some("text")
                            && block.get("text").and_then(Value::as_str) == Some(opener)
                    })
                })
    }) else {
        return;
    };
    messages.insert(index + 1, effort_message(effort));
}

fn move_context_to_system(
    body: &mut Value,
    turn: &TurnRequest,
    cached: bool,
    effort: Option<&str>,
) {
    let Some(block) = turn.context_block.as_deref() else {
        return;
    };
    let room = cached && cache_markers(body) < MAX_BREAKPOINTS;
    let Some(messages) = body.get_mut("messages").and_then(Value::as_array_mut) else {
        return;
    };
    let Some(index) = messages.iter().position(|message| {
        message.get("role").and_then(Value::as_str) == Some("user")
            && message.pointer("/content/0/type").and_then(Value::as_str) == Some("text")
            && message.pointer("/content/0/text").and_then(Value::as_str) == Some(block)
    }) else {
        return;
    };
    let Some(content) = messages[index]
        .get_mut("content")
        .and_then(Value::as_array_mut)
        .filter(|content| content.len() > 1)
    else {
        return;
    };
    content.remove(0);
    if room
        && let Some(last) = turn
            .user_blocks
            .checked_sub(1)
            .and_then(|own| content.get_mut(own))
        && last
            .get("text")
            .is_none_or(|text| text.as_str() != Some(""))
    {
        last["cache_control"] = json!({"type": "ephemeral"});
    }
    let mut inserted = Vec::with_capacity(2);
    if let Some(effort) = effort {
        inserted.push(effort_message(effort));
    }
    inserted.push(json!({"role": "system", "content": [{"type": "text", "text": turn.context}]}));
    messages.splice(index + 1..index + 1, inserted);
}

/// Asks first-party Anthropic to stream a streamed request's client tool inputs as they are
/// generated instead of buffering each one. Server tools carry a versioned `type` and no
/// `input_schema`, and reject the field. Returns whether any tool changed.
fn stream_client_tools_eagerly(body: &mut Value) -> bool {
    if body.get("stream").and_then(Value::as_bool) != Some(true) {
        return false;
    }
    let Some(tools) = body.get_mut("tools").and_then(Value::as_array_mut) else {
        return false;
    };
    let mut changed = false;
    for tool in tools {
        let is_client_tool = tool.get("input_schema").is_some()
            && tool
                .get("type")
                .and_then(Value::as_str)
                .is_none_or(|kind| kind == "custom");
        if is_client_tool && tool.get("eager_input_streaming").is_none() {
            tool["eager_input_streaming"] = Value::Bool(true);
            changed = true;
        }
    }
    changed
}

fn add_beta(headers: &mut http::HeaderMap, beta: &str) {
    let current = headers
        .get("anthropic-beta")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    if current.split(',').any(|name| name.trim() == beta) {
        return;
    }
    let value = match current.trim() {
        "" => beta.to_owned(),
        current => format!("{current},{beta}"),
    };
    if let Ok(value) = http::HeaderValue::from_str(&value) {
        headers.insert("anthropic-beta", value);
    }
}

/// Runs `future` with `prefix` as the stable head of its system prompts. The head ends where a
/// section ends: the system text either is `prefix` or continues with a blank line after it.
pub async fn with_stable_system_prefix<F: Future>(prefix: String, future: F) -> F::Output {
    if prefix.trim().is_empty() {
        return future.await;
    }
    STABLE_SYSTEM_PREFIX.scope(Arc::from(prefix), future).await
}

/// Keeps OpenRouter's provider routing attached to a conversation even when its opening context
/// changes. Only a hash of the caller's conversation identity is sent to the provider.
pub async fn with_conversation_cache<F: Future>(
    prefix: String,
    conversation: Option<String>,
    future: F,
) -> F::Output {
    let session = conversation.map(|identity| session_key(&identity));
    CACHE_SESSION_KEY
        .scope(session, with_stable_system_prefix(prefix, future))
        .await
}

fn session_key(identity: &str) -> String {
    format!("flow-like-{}", blake3::hash(identity.as_bytes()).to_hex())
}

fn stable_system_prefix() -> Option<Arc<str>> {
    STABLE_SYSTEM_PREFIX.try_with(Arc::clone).ok()
}

/// The cache settings the current task runs with. A spawned task does not inherit task locals,
/// so work it does for the same conversation runs under [`CacheScope::run`].
#[derive(Clone, Debug, Default)]
pub struct CacheScope {
    prefix: Option<Arc<str>>,
    session: Option<String>,
}

impl CacheScope {
    pub fn current() -> Self {
        Self {
            prefix: stable_system_prefix(),
            session: CACHE_SESSION_KEY.try_with(Clone::clone).ok().flatten(),
        }
    }

    pub async fn run<F: Future>(self, future: F) -> F::Output {
        let Some(prefix) = self.prefix else {
            return future.await;
        };
        CACHE_SESSION_KEY
            .scope(self.session, STABLE_SYSTEM_PREFIX.scope(prefix, future))
            .await
    }
}

/// Whether OpenRouter routes `model` to a Claude model.
pub fn is_openrouter_claude(model: &str) -> bool {
    model.trim().to_ascii_lowercase().starts_with("anthropic/")
}

/// The Bit provider parameter that states whether a hosted OpenRouter Bit routes to Claude. It
/// takes precedence over what the upstream id and the Bit's model slug suggest, in both
/// directions. A preset id (`@preset/...`) names no model, so a preset needs it or a Claude slug.
pub const ROUTES_TO_CLAUDE_PARAM: &str = "routes_to_claude";

/// Whether a hosted OpenRouter Bit routes to Claude, so its stable system head gets a cache
/// breakpoint: the explicit [`ROUTES_TO_CLAUDE_PARAM`], else an `anthropic/` upstream id, else a
/// Claude model slug.
pub fn hosted_routes_to_claude(
    params: Option<&HashMap<String, Value>>,
    upstream_model: Option<&str>,
    model_slug: Option<&str>,
) -> bool {
    if let Some(explicit) = params
        .and_then(|params| params.get(ROUTES_TO_CLAUDE_PARAM))
        .and_then(Value::as_bool)
    {
        return explicit;
    }
    upstream_model.is_some_and(is_openrouter_claude)
        || model_slug.is_some_and(|slug| ClaudeModel::parse(&slug.to_ascii_lowercase()).is_some())
}

/// Where a provider's request body holds the system prompt, and whether it reads breakpoints.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CacheDialect {
    /// Anthropic's Messages API: a top-level `system` array of text blocks.
    Messages,
    /// OpenRouter chat completions: system messages of text parts. Only Claude models read the
    /// breakpoint. A hosted Bit's request names the Bit, not its model, so `claude` carries what
    /// the Bit's catalog entry names.
    OpenRouter { claude: bool },
}

/// Marks the stable head in `body`. Returns whether the body changed.
fn mark(dialect: CacheDialect, body: &mut Value, prefix: &str) -> bool {
    // An explicit caller configuration owns its breakpoint budget and TTL ordering.
    if body.get("cache_control").is_some() || cache_markers(body) > 0 {
        return false;
    }
    let marked = match dialect {
        CacheDialect::Messages => body
            .get_mut("system")
            .is_some_and(|system| mark_blocks(system, prefix)),
        CacheDialect::OpenRouter { claude } => {
            let to_claude = claude
                || body
                    .get("model")
                    .and_then(Value::as_str)
                    .is_some_and(is_openrouter_claude);
            to_claude
                && body
                    .get_mut("messages")
                    .and_then(Value::as_array_mut)
                    .is_some_and(|messages| {
                        messages
                            .iter_mut()
                            .filter(|message| {
                                message.get("role").and_then(Value::as_str) == Some("system")
                            })
                            .filter_map(|message| message.get_mut("content"))
                            .any(|content| mark_blocks(content, prefix))
                    })
        }
    };
    if marked {
        // The fixed system breakpoint survives changed turn context; the automatic breakpoint
        // moves with the conversation so repeated tool rounds also reuse their history.
        // Tool-free calls cannot continue this loop; avoid paying to cache their varying tail.
        // A tool-enabled loop uses two of Anthropic's four breakpoint slots.
        if body
            .get("tools")
            .and_then(Value::as_array)
            .is_some_and(|tools| !tools.is_empty())
        {
            body["cache_control"] = json!({"type": "ephemeral"});
        }
        if matches!(dialect, CacheDialect::OpenRouter { .. })
            && body.get("session_id").is_none()
            && body.get("prompt_cache_key").is_none()
            && let Ok(Some(session)) = CACHE_SESSION_KEY.try_with(Clone::clone)
        {
            body["session_id"] = Value::String(session);
        }
    }
    marked
}

fn cache_markers(value: &Value) -> usize {
    let marked = |block: &Value| {
        usize::from(
            block
                .get("cache_control")
                .is_some_and(|value| !value.is_null()),
        )
    };
    let blocks = |content: Option<&Value>| {
        content
            .and_then(Value::as_array)
            .map_or(0, |blocks| blocks.iter().map(marked).sum::<usize>())
    };
    marked(value)
        + blocks(value.get("tools"))
        + blocks(value.get("system"))
        + value
            .get("messages")
            .and_then(Value::as_array)
            .map_or(0, |messages| {
                messages
                    .iter()
                    .map(|message| marked(message) + blocks(message.get("content")))
                    .sum::<usize>()
            })
}

/// Splits the first unmarked text block of `content` that opens with `prefix`. Text content
/// becomes blocks.
fn mark_blocks(content: &mut Value, prefix: &str) -> bool {
    if let Some(text) = content.as_str() {
        let Some(blocks) = split_blocks(text, prefix) else {
            return false;
        };
        *content = Value::Array(blocks);
        return true;
    }
    let Some(blocks) = content.as_array_mut() else {
        return false;
    };
    let Some((index, split)) = blocks.iter().enumerate().find_map(|(index, block)| {
        let text = block
            .get("text")
            .and_then(Value::as_str)
            .filter(|_| block.get("type").and_then(Value::as_str) == Some("text"))
            .filter(|_| block.get("cache_control").is_none_or(Value::is_null))?;
        Some((index, split_blocks(text, prefix)?))
    }) else {
        return false;
    };
    blocks.splice(index..=index, split);
    true
}

/// `prefix` as a block marked as a cache breakpoint, then the rest of `text` after the blank line
/// that ends `prefix`, unmarked.
fn split_blocks(text: &str, prefix: &str) -> Option<Vec<Value>> {
    let rest = text.strip_prefix(prefix)?;
    let tail = match rest {
        "" => None,
        rest => Some(rest.strip_prefix("\n\n")?),
    };
    let mut blocks = vec![json!({
        "type": "text",
        "text": prefix,
        "cache_control": {"type": "ephemeral"},
    })];
    blocks.extend(
        tail.filter(|tail| !tail.trim().is_empty())
            .map(|tail| json!({"type": "text", "text": tail})),
    );
    Some(blocks)
}

/// Rig's HTTP client for Anthropic and OpenRouter. It places the breakpoint of
/// [`with_stable_system_prefix`] and, on the Messages API, keeps a stream's cache counts in its
/// closing usage.
#[derive(Clone, Debug, Default)]
pub(crate) struct CacheBreakpoints {
    inner: AuthorizedHttpClient,
    dialect: Option<CacheDialect>,
}

impl CacheBreakpoints {
    pub(crate) fn new(inner: AuthorizedHttpClient, dialect: CacheDialect) -> Self {
        Self {
            inner,
            dialect: Some(dialect),
        }
    }

    fn marked<T: Into<Bytes>>(&self, request: Request<T>) -> Request<Bytes> {
        self.shaped(request).0
    }

    /// The request as sent, and the turn to report its response to when it is an armed one.
    fn shaped<T: Into<Bytes>>(
        &self,
        request: Request<T>,
    ) -> (Request<Bytes>, Option<TurnRequests>) {
        let request = request.map(|body| -> Bytes { body.into() });
        let Some(dialect) = self.dialect else {
            return (request, None);
        };
        let prefix = stable_system_prefix();
        let turn = TurnRequests::armed().filter(|_| dialect == CacheDialect::Messages);
        let first_party = request.uri().host() == Some(ANTHROPIC_HOST);
        let eager = dialect == CacheDialect::Messages && first_party;
        if request.method() != http::Method::POST || (prefix.is_none() && turn.is_none() && !eager)
        {
            return (request, None);
        }
        let Ok(mut body) = serde_json::from_slice::<Value>(request.body()) else {
            return (request, None);
        };
        let streamed = eager && stream_client_tools_eagerly(&mut body);
        let cached = prefix.is_some_and(|prefix| mark(dialect, &mut body, &prefix));
        let Some((requests, armed, previous)) = turn else {
            return (
                if cached || streamed {
                    rewritten(request, &body, None)
                } else {
                    request
                },
                None,
            );
        };
        let late_at = (first_party && armed.late_effort.is_some()).then(|| {
            requests.pin_late(
                body.get("messages")
                    .and_then(Value::as_array)
                    .map_or(0, Vec::len),
            )
        });
        let Shaped { beta, late_applied } = shape_turn_request(
            &mut body,
            &armed,
            cached,
            first_party,
            previous.as_deref(),
            late_at,
        );
        if late_applied {
            requests.mark_late_applied();
        }
        if first_party
            && !armed.no_tools
            && let Ok(Some(session)) = CACHE_SESSION_KEY.try_with(Clone::clone)
        {
            prewarm::record_template(
                &session,
                &self.inner,
                request.uri(),
                request.headers(),
                beta,
                &body,
            );
        }
        (rewritten(request, &body, beta), Some(requests))
    }
}

fn rewritten(request: Request<Bytes>, body: &Value, beta: Option<&str>) -> Request<Bytes> {
    let Ok(body) = serde_json::to_vec(body) else {
        return request;
    };
    let (mut parts, _) = request.into_parts();
    parts.headers.remove(http::header::CONTENT_LENGTH);
    if let Some(beta) = beta {
        add_beta(&mut parts.headers, beta);
    }
    Request::from_parts(parts, Bytes::from(body))
}

impl HttpClientExt for CacheBreakpoints {
    fn send<T, U>(
        &self,
        request: Request<T>,
    ) -> impl Future<Output = http_client::Result<Response<LazyBody<U>>>> + WasmCompatSend + 'static
    where
        T: Into<Bytes> + WasmCompatSend,
        U: From<Bytes> + WasmCompatSend + 'static,
    {
        self.inner.send(self.marked(request))
    }

    fn send_multipart<U>(
        &self,
        request: Request<MultipartForm>,
    ) -> impl Future<Output = http_client::Result<Response<LazyBody<U>>>> + WasmCompatSend + 'static
    where
        U: From<Bytes> + WasmCompatSend + 'static,
    {
        self.inner.send_multipart(request)
    }

    fn send_streaming<T>(
        &self,
        request: Request<T>,
    ) -> impl Future<Output = http_client::Result<StreamingResponse>> + WasmCompatSend
    where
        T: Into<Bytes> + WasmCompatSend,
    {
        let (request, turn) = self.shaped(request);
        let client = self.inner.clone();
        let messages_api = self.dialect == Some(CacheDialect::Messages);
        async move {
            let response = client.send_streaming(request).await?;
            Ok(if messages_api {
                response.map(|body| backfill_cache_counts(body, turn))
            } else {
                response
            })
        }
    }
}

const CACHE_COUNTS: [&str; 2] = ["cache_creation_input_tokens", "cache_read_input_tokens"];
const CUT_OFF_REASONS: [&str; 2] = ["max_tokens", "refusal"];
const INVALID_JSON_KEY: &str = "INVALID_JSON";

#[derive(Debug)]
struct ToolBlock {
    id: String,
    name: String,
    input: String,
}

#[derive(Debug, Default)]
struct StreamWatch {
    counts: Map<String, Value>,
    tools: HashMap<u64, ToolBlock>,
    called_tools: bool,
    cut_off: Option<String>,
}

/// Rig 0.38.2 reads a Messages stream's cache counts from its closing `message_delta` alone. The
/// API states them in `message_start` and may leave them out of the delta, so they are copied
/// over where the delta lacks them. The `message_start` of an armed request also goes to `turn`.
///
/// Eager input streaming hands the client tool inputs the API did not validate. Rig parses a
/// finished input strictly and fails the whole stream on a parse error, so a tool block whose
/// input is not JSON is replaced by one that carries `{"INVALID_JSON": <raw input>}`, which the
/// round answers with an error result. A reply that ends in `max_tokens` or `refusal` after
/// calling tools fails the stream instead of delivering calls that may rest on cut-off input.
fn backfill_cache_counts(mut body: BoxedStream, turn: Option<TurnRequests>) -> BoxedStream {
    Box::pin(async_stream::stream! {
        let mut line = Vec::new();
        let mut watch = StreamWatch::default();
        while let Some(chunk) = body.next().await {
            let chunk = match chunk {
                Ok(chunk) => chunk,
                Err(error) => {
                    yield Err(error);
                    return;
                }
            };
            let mut out = Vec::with_capacity(chunk.len());
            for piece in chunk.split_inclusive(|byte| *byte == b'\n') {
                line.extend_from_slice(piece);
                if line.ends_with(b"\n") {
                    match backfilled(&line, &mut watch, turn.as_ref()) {
                        Some(rewritten) => out.extend_from_slice(&rewritten),
                        None => out.extend_from_slice(&line),
                    }
                    line.clear();
                }
            }
            if let Some(reason) = watch.cut_off.take() {
                yield Err(cut_off_error(&reason));
                return;
            }
            if !out.is_empty() {
                yield Ok(Bytes::from(out));
            }
        }
        if !line.is_empty() {
            yield Ok(Bytes::from(line));
        }
    })
}

fn cut_off_error(reason: &str) -> http_client::Error {
    http_client::Error::Instance(
        format!(
            "The model's reply ended with stop_reason {reason} after calling tools; no tool call of this reply was run"
        )
        .into(),
    )
}

/// The `line` rewritten for the stream's watch, if it needs it. A `message_start` line updates
/// the cache counts and reaches `turn`; a `message_delta` gets the counts it lacks.
fn backfilled(
    line: &[u8],
    watch: &mut StreamWatch,
    turn: Option<&TurnRequests>,
) -> Option<Vec<u8>> {
    let content = line.trim_ascii_end();
    let data = content.strip_prefix(b"data:")?.trim_ascii();
    if !names_a_watched_event(data) {
        return None;
    }
    let mut event: Value = serde_json::from_slice(data).ok()?;
    let kind = event.get("type").and_then(Value::as_str)?.to_owned();
    let terminator = &line[content.len()..];
    match kind.as_str() {
        "message_start" => {
            remember_cache_counts(&event, &mut watch.counts);
            if let Some(turn) = turn {
                turn.observe(&event);
            }
            None
        }
        "message_delta" => {
            let reason = event.pointer("/delta/stop_reason").and_then(Value::as_str);
            if watch.called_tools && reason.is_some_and(|reason| CUT_OFF_REASONS.contains(&reason))
            {
                watch.cut_off = reason.map(str::to_owned);
            }
            add_cache_counts(&mut event, &watch.counts).then(|| {
                let mut rewritten = format!("data: {event}").into_bytes();
                rewritten.extend_from_slice(terminator);
                rewritten
            })
        }
        "content_block_start" => {
            if event.pointer("/content_block/type").and_then(Value::as_str) == Some("tool_use") {
                watch.called_tools = true;
                let index = event.get("index").and_then(Value::as_u64)?;
                let text = |pointer: &str| {
                    event
                        .pointer(pointer)
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned()
                };
                watch.tools.insert(
                    index,
                    ToolBlock {
                        id: text("/content_block/id"),
                        name: text("/content_block/name"),
                        input: String::new(),
                    },
                );
            }
            None
        }
        "content_block_delta" => {
            let index = event.get("index").and_then(Value::as_u64)?;
            let piece = event
                .pointer("/delta/partial_json")
                .and_then(Value::as_str)?;
            watch.tools.get_mut(&index)?.input.push_str(piece);
            None
        }
        "content_block_stop" => {
            let index = event.get("index").and_then(Value::as_u64)?;
            let block = watch.tools.remove(&index)?;
            if block.input.trim().is_empty() || serde_json::from_str::<Value>(&block.input).is_ok()
            {
                return None;
            }
            Some(invalid_input_block(index, &block, terminator))
        }
        _ => None,
    }
}

/// A tool block that carries the unparseable input instead of the broken stream: rig starts a
/// call anew at every `tool_use` start, so the broken one is dropped unfinished.
fn invalid_input_block(index: u64, block: &ToolBlock, terminator: &[u8]) -> Vec<u8> {
    let start = json!({
        "type": "content_block_start",
        "index": index,
        "content_block": {"type": "tool_use", "id": block.id, "name": block.name, "input": {}},
    });
    let input = json!({ INVALID_JSON_KEY: block.input }).to_string();
    let delta = json!({
        "type": "content_block_delta",
        "index": index,
        "delta": {"type": "input_json_delta", "partial_json": input},
    });
    let stop = json!({"type": "content_block_stop", "index": index});
    let mut out = format!("data: {start}\n\ndata: {delta}\n\ndata: {stop}").into_bytes();
    out.extend_from_slice(terminator);
    out
}

fn names_a_watched_event(data: &[u8]) -> bool {
    [
        b"message_start".as_slice(),
        b"message_delta".as_slice(),
        b"content_block_start".as_slice(),
        b"content_block_stop".as_slice(),
        b"input_json_delta".as_slice(),
    ]
    .iter()
    .any(|name| data.windows(name.len()).any(|window| window == *name))
}

fn remember_cache_counts(event: &Value, counts: &mut Map<String, Value>) {
    let Some(usage) = event.pointer("/message/usage") else {
        return;
    };
    for name in CACHE_COUNTS {
        if let Some(count) = usage.get(name).filter(|count| count.is_u64()) {
            counts.insert(name.to_string(), count.clone());
        }
    }
}

/// Adds the remembered counts the event's usage lacks. Returns whether it added any.
fn add_cache_counts(event: &mut Value, counts: &Map<String, Value>) -> bool {
    let Some(usage) = event.get_mut("usage").and_then(Value::as_object_mut) else {
        return false;
    };
    let mut added = false;
    for (name, count) in counts {
        if usage.get(name).is_none_or(Value::is_null) {
            usage.insert(name.clone(), count.clone());
            added = true;
        }
    }
    added
}

#[cfg(test)]
mod tests {
    use super::*;

    const PREFIX: &str = "You are Ada.\n\n## WHAT YOU CAN DO\nSearch the web.";
    const TAIL: &str = "## CONTEXT\nIt is 09:30.";

    fn prompt() -> String {
        format!("{PREFIX}\n\n{TAIL}")
    }

    fn split() -> Value {
        json!([
            {"type": "text", "text": PREFIX, "cache_control": {"type": "ephemeral"}},
            {"type": "text", "text": TAIL},
        ])
    }

    #[test]
    fn messages_system_splits_after_the_stable_head() {
        let mut body = json!({"system": [{"type": "text", "text": prompt()}], "messages": [], "tools": [{"name": "search"}]});
        assert!(mark(CacheDialect::Messages, &mut body, PREFIX));
        assert_eq!(body["system"], split());
        assert_eq!(body["messages"], json!([]));
        assert_eq!(body["cache_control"], json!({"type": "ephemeral"}));
    }

    #[test]
    fn growing_tool_history_uses_automatic_caching_without_rewriting_messages() {
        let mut history = vec![json!({"role": "user", "content": "Find item 7"})];
        for round in 0..3 {
            let mut body =
                json!({"system": prompt(), "messages": history, "tools": [{"name": "search"}]});
            assert!(mark(CacheDialect::Messages, &mut body, PREFIX));
            assert_eq!(body["system"], split());
            assert_eq!(body["cache_control"], json!({"type": "ephemeral"}));
            assert_eq!(body["messages"], json!(history));
            history.push(json!({"role": "assistant", "content": [{
                "type": "tool_use", "id": format!("call-{round}"), "name": "search",
                "input": {"item": 7},
            }]}));
            history.push(json!({"role": "user", "content": [{
                "type": "tool_result", "tool_use_id": format!("call-{round}"),
                "content": format!("Result {round}"),
            }]}));
        }
    }

    #[test]
    fn tool_free_calls_cache_only_the_stable_system_prefix() {
        for tools in [None, Some(json!([])), Some(Value::Null)] {
            let mut body =
                json!({"system": prompt(), "messages": [{"role": "user", "content": "Conclude"}]});
            if let Some(tools) = tools {
                body["tools"] = tools;
            }
            assert!(mark(CacheDialect::Messages, &mut body, PREFIX));
            assert_eq!(body["system"], split());
            assert!(body.get("cache_control").is_none());
            assert_eq!(cache_markers(&body), 1);
        }
    }

    #[test]
    fn caller_cache_configuration_keeps_its_breakpoints_and_ttl() {
        for extra in [
            json!({"cache_control": {"type": "ephemeral", "ttl": "1h"}}),
            json!({"cache_control": null}),
            json!({"messages": [{"role": "user", "content": [
                {"type": "text", "text": "A", "cache_control": {"type": "ephemeral"}},
                {"type": "text", "text": "B", "cache_control": {"type": "ephemeral"}},
                {"type": "text", "text": "C", "cache_control": {"type": "ephemeral"}},
                {"type": "text", "text": "D", "cache_control": {"type": "ephemeral"}},
            ]}]}),
        ] {
            let mut body = json!({"system": prompt()});
            body.as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            let before = body.clone();
            assert!(!mark(CacheDialect::Messages, &mut body, PREFIX));
            assert_eq!(body, before);
        }
    }

    #[test]
    fn a_tool_data_field_named_cache_control_does_not_disable_caching() {
        let mut body = json!({
            "system": prompt(),
            "tools": [{"name": "set_cache", "input_schema": {
                "type": "object", "properties": {"cache_control": {"type": "string"}}
            }}],
            "messages": [{"role": "assistant", "content": [{
                "type": "tool_use", "id": "call", "name": "set_cache",
                "input": {"cache_control": "public"}
            }]}]
        });
        assert!(mark(CacheDialect::Messages, &mut body, PREFIX));
        assert_eq!(cache_markers(&body), 2);
        assert_eq!(
            body["messages"][0]["content"][0]["input"]["cache_control"],
            "public"
        );
    }

    #[test]
    fn a_prompt_that_is_only_the_head_is_one_marked_block() {
        let mut body = json!({"system": [{"type": "text", "text": PREFIX}]});
        assert!(mark(CacheDialect::Messages, &mut body, PREFIX));
        assert_eq!(body["system"], json!([split()[0].clone()]));
    }

    #[test]
    fn a_head_that_ends_inside_a_section_or_differs_marks_nothing() {
        for system in [
            format!("{PREFIX} and more"),
            "Another prompt entirely.".to_string(),
        ] {
            let mut body = json!({"system": [{"type": "text", "text": system}]});
            let before = body.clone();
            assert!(!mark(CacheDialect::Messages, &mut body, PREFIX));
            assert_eq!(body, before);
        }
    }

    #[test]
    fn earlier_system_blocks_stay_in_front() {
        let mut body = json!({"system": [
            {"type": "text", "text": "Respond by calling the `submit` tool."},
            {"type": "text", "text": prompt()},
        ]});
        assert!(mark(CacheDialect::Messages, &mut body, PREFIX));
        let system = body["system"].as_array().unwrap();
        assert_eq!(system[0]["text"], "Respond by calling the `submit` tool.");
        assert!(system[0].get("cache_control").is_none());
        assert_eq!(Value::Array(system[1..].to_vec()), split());
    }

    #[test]
    fn openrouter_marks_claude_models_and_hosted_claude_bits_only() {
        let body = |model: &str| {
            json!({
                "model": model,
                "messages": [
                    {"role": "system", "content": [{"type": "text", "text": prompt()}]},
                    {"role": "user", "content": "Hi"},
                ],
            })
        };
        let mut claude = body("anthropic/claude-sonnet-4.5");
        assert!(mark(
            CacheDialect::OpenRouter { claude: false },
            &mut claude,
            PREFIX
        ));
        assert_eq!(claude["messages"][0]["content"], split());
        assert_eq!(claude["messages"][1]["content"], "Hi");

        let mut other = body("openai/gpt-4o-mini");
        assert!(!mark(
            CacheDialect::OpenRouter { claude: false },
            &mut other,
            PREFIX
        ));
        assert_eq!(other, body("openai/gpt-4o-mini"));

        let mut hosted = body("bit-id");
        assert!(mark(
            CacheDialect::OpenRouter { claude: true },
            &mut hosted,
            PREFIX
        ));
        assert_eq!(hosted["messages"][0]["content"], split());
    }

    #[test]
    fn openrouter_string_content_becomes_parts() {
        let mut body = json!({
            "model": "anthropic/claude-opus-4.5",
            "messages": [{"role": "system", "content": prompt()}],
        });
        assert!(mark(
            CacheDialect::OpenRouter { claude: false },
            &mut body,
            PREFIX
        ));
        assert_eq!(body["messages"][0]["content"], split());
    }

    #[tokio::test]
    async fn requests_outside_the_scope_are_sent_as_rig_wrote_them() {
        let client = CacheBreakpoints::new(AuthorizedHttpClient::default(), CacheDialect::Messages);
        let body =
            serde_json::to_vec(&json!({"system": [{"type": "text", "text": prompt()}]})).unwrap();
        let request = || {
            Request::post("https://api.example.test/v1/messages")
                .body(body.clone())
                .unwrap()
        };

        assert_eq!(client.marked(request()).body().as_ref(), body.as_slice());
        let marked =
            with_stable_system_prefix(PREFIX.to_string(), async { client.marked(request()) }).await;
        let sent: Value = serde_json::from_slice(marked.body()).unwrap();
        assert_eq!(sent["system"], split());
        let blank =
            with_stable_system_prefix(" ".to_string(), async { client.marked(request()) }).await;
        assert_eq!(blank.body().as_ref(), body.as_slice());
    }

    #[tokio::test]
    async fn nested_workers_use_their_own_prefix_and_restore_the_parent() {
        with_stable_system_prefix(PREFIX.to_string(), async {
            assert_eq!(stable_system_prefix().as_deref(), Some(PREFIX));
            with_stable_system_prefix("Worker instructions".to_string(), async {
                let client =
                    CacheBreakpoints::new(AuthorizedHttpClient::default(), CacheDialect::Messages);
                let request = Request::post("https://api.example.test/v1/messages")
                    .body(
                        serde_json::to_vec(&json!({
                            "system": "Worker instructions\n\nWorker context", "messages": [],
                            "tools": [{"name": "search"}],
                        }))
                        .unwrap(),
                    )
                    .unwrap();
                let sent: Value = serde_json::from_slice(client.marked(request).body()).unwrap();
                assert_eq!(sent["system"][0]["text"], "Worker instructions");
                assert_eq!(cache_markers(&sent), 2);
            })
            .await;
            assert_eq!(stable_system_prefix().as_deref(), Some(PREFIX));
        })
        .await;
        assert!(stable_system_prefix().is_none());
    }

    #[tokio::test]
    async fn openrouter_affinity_uses_conversation_identity_without_exposing_it() {
        async fn request(
            conversation: &str,
            context: &str,
            override_key: Option<(&str, &str)>,
        ) -> Value {
            with_conversation_cache(PREFIX.into(), Some(conversation.into()), async {
                let mut body = json!({
                    "model": "anthropic/claude-opus-5-5",
                    "messages": [{"role": "system", "content": format!("{PREFIX}\n\n{context}")}],
                });
                if let Some((key, value)) = override_key {
                    body[key] = json!(value);
                }
                assert!(mark(
                    CacheDialect::OpenRouter { claude: false },
                    &mut body,
                    PREFIX
                ));
                body
            })
            .await
        }
        let first = request("owner\nbot\nroom", "09:30", None).await;
        let next = request("owner\nbot\nroom", "10:00", None).await;
        assert_eq!(first["session_id"], next["session_id"]);
        assert_ne!(first["session_id"], "owner\nbot\nroom");
        assert_ne!(
            first["session_id"],
            request("another-room", "09:30", None).await["session_id"]
        );
        assert_eq!(
            request("owner\nbot\nroom", "09:30", Some(("session_id", "custom"))).await["session_id"],
            "custom"
        );
        let keyed = request(
            "owner\nbot\nroom",
            "09:30",
            Some(("prompt_cache_key", "custom")),
        )
        .await;
        assert_eq!(keyed["prompt_cache_key"], "custom");
        assert!(keyed.get("session_id").is_none());
    }

    /// The body an OpenAI agent call with the bot prompt put on the wire.
    async fn openai_body(stable: Option<&str>) -> String {
        use crate::egress::ProviderEgress;
        use crate::llm::ModelLogic;
        use crate::llm::openai::OpenAIModel;
        use crate::llm::test_support::{json_response, responses_completion, serve_once};
        use crate::provider::ModelProvider;
        use rig::completion::Completion;
        use std::collections::HashMap;

        let (endpoint, server) = serve_once(json_response(responses_completion("gpt-5"))).await;
        let params = [
            ("api_key", "test-key"),
            ("model_id", "gpt-5"),
            ("endpoint", endpoint.as_str()),
        ]
        .map(|(name, value)| (name.to_string(), json!(value)));
        let provider = ModelProvider {
            provider_name: "openai".to_string(),
            model_id: None,
            version: None,
            api_surface: None,
            params: Some(HashMap::from(params)),
        };
        let model = OpenAIModel::from_provider(&provider, ProviderEgress::Open)
            .await
            .unwrap();
        let agent = model
            .provider()
            .await
            .unwrap()
            .into_client()
            .agent("gpt-5")
            .preamble(&prompt())
            .build();
        let call = async {
            agent
                .completion("Hi", Vec::<rig::completion::Message>::new())
                .await
                .unwrap()
                .send()
                .await
                .unwrap();
        };
        match stable {
            Some(stable) => with_stable_system_prefix(stable.to_string(), call).await,
            None => call.await,
        }
        server.await.unwrap()
    }

    #[tokio::test]
    async fn openai_requests_are_byte_identical_with_or_without_a_stable_head() {
        let plain = openai_body(None).await;
        assert_eq!(plain, openai_body(Some(PREFIX)).await);
        assert!(plain.contains("## CONTEXT"), "{plain}");
        assert!(!plain.contains("cache_control"), "{plain}");
    }

    #[tokio::test]
    async fn stream_cache_counts_reach_the_closing_delta_across_chunk_boundaries() {
        let start = json!({"type": "message_start", "message": {"usage": {
            "input_tokens": 12, "cache_creation_input_tokens": 0,
            "cache_read_input_tokens": 4096, "output_tokens": 1,
        }}});
        let delta = json!({
            "type": "message_delta", "delta": {"stop_reason": "end_turn"},
            "usage": {"output_tokens": 5},
        });
        let text = json!({"type": "content_block_delta", "index": 0,
            "delta": {"type": "text_delta", "text": "message_delta is a word here"}});
        let wire = format!(
            "event: message_start\ndata: {start}\n\ndata: {text}\r\n\r\nevent: message_delta\ndata: {delta}\n\n"
        );
        let chunks: Vec<http_client::Result<Bytes>> = wire
            .as_bytes()
            .chunks(7)
            .map(|chunk| Ok(Bytes::copy_from_slice(chunk)))
            .collect();

        let out: Vec<u8> = backfill_cache_counts(Box::pin(futures::stream::iter(chunks)), None)
            .map(|chunk| chunk.unwrap().to_vec())
            .concat()
            .await;
        let out = String::from_utf8(out).unwrap();

        let (before, closing) = out.rsplit_once("data: ").unwrap();
        assert!(wire.starts_with(before), "{out}");
        let closing: Value = serde_json::from_str(closing.trim()).unwrap();
        assert_eq!(closing["usage"]["cache_read_input_tokens"], 4096);
        assert_eq!(closing["usage"]["cache_creation_input_tokens"], 0);
        assert_eq!(closing["usage"]["output_tokens"], 5);
        assert!(out.ends_with("\n\n"));

        let complete = json!({
            "type": "message_delta", "delta": {"stop_reason": "end_turn"},
            "usage": {"output_tokens": 5, "cache_read_input_tokens": 4096,
                "cache_creation_input_tokens": 0},
        });
        let untouched = format!("data: {start}\n\ndata: {complete}\n\n");
        let chunk: http_client::Result<Bytes> = Ok(Bytes::from(untouched.clone()));
        let out: Vec<u8> = backfill_cache_counts(Box::pin(futures::stream::iter([chunk])), None)
            .map(|chunk| chunk.unwrap().to_vec())
            .concat()
            .await;
        assert_eq!(String::from_utf8(out).unwrap(), untouched);
    }

    const CONTEXT: &str = "It is 09:30. The owner is in Berlin.";
    const CONTEXT_BLOCK: &str = "Host context:\nIt is 09:30. The owner is in Berlin.";
    const NOTE: &str = "Turn budget: 3 of 4 tool rounds left, counting this one.";

    /// A tool round of a bot turn as rig writes it for `model`: an earlier exchange, the newest
    /// user message opened by the context block, one tool call and its result.
    fn turn_body(model: &str) -> Value {
        json!({
            "model": model,
            "system": prompt(),
            "tools": [{"name": "list_apps", "input_schema": {"type": "object"}}],
            "tool_choice": {"type": "auto"},
            "messages": [
                {"role": "user", "content": [{"type": "text", "text": "Hello"}]},
                {"role": "assistant", "content": [{"type": "text", "text": "Hi."}]},
                {"role": "user", "content": [
                    {"type": "text", "text": CONTEXT_BLOCK},
                    {"type": "text", "text": "List my apps."},
                    {"type": "text", "text": NOTE},
                ]},
                {"role": "assistant", "content": [
                    {"type": "tool_use", "id": "call-1", "name": "list_apps", "input": {}},
                ]},
                {"role": "user", "content": [
                    {"type": "tool_result", "tool_use_id": "call-1", "content": "[]"},
                ]},
            ],
        })
    }

    fn turn_request() -> TurnRequest {
        TurnRequest {
            context_block: Some(CONTEXT_BLOCK.to_string()),
            context: CONTEXT.to_string(),
            user_blocks: 1,
            effort: Some("low"),
            anchor_effort: None,
            late_effort: None,
            opener: None,
            effort_beta: true,
            no_tools: false,
        }
    }

    /// `body` as the Messages client sends it to `url` inside an armed bot turn.
    async fn sent(
        url: &str,
        body: &Value,
        requests: &TurnRequests,
        turn: TurnRequest,
    ) -> (Value, Option<String>) {
        let client = CacheBreakpoints::new(AuthorizedHttpClient::default(), CacheDialect::Messages);
        let request = Request::post(url)
            .header("anthropic-beta", "files-api-2025-04-14")
            .body(serde_json::to_vec(body).unwrap())
            .unwrap();
        let sent = requests
            .scope(with_stable_system_prefix(PREFIX.to_string(), async {
                let _armed = requests.arm(turn);
                client.marked(request)
            }))
            .await;
        let beta = sent
            .headers()
            .get("anthropic-beta")
            .map(|value| value.to_str().unwrap().to_string());
        (serde_json::from_slice(sent.body()).unwrap(), beta)
    }

    #[tokio::test]
    async fn the_turn_context_follows_the_newest_user_message_as_a_system_message() {
        let requests = TurnRequests::default();
        let (body, beta) = sent(
            "https://api.anthropic.com/v1/messages",
            &turn_body("claude-opus-5-5"),
            &requests,
            turn_request(),
        )
        .await;
        let messages = body["messages"].as_array().unwrap();
        assert_eq!(
            messages[2]["content"],
            json!([
                {"type": "text", "text": "List my apps.", "cache_control": {"type": "ephemeral"}},
                {"type": "text", "text": NOTE},
            ])
        );
        assert_eq!(
            messages[3],
            json!({"role": "system", "content": [], "output_config": {"effort": "low"}})
        );
        assert_eq!(
            messages[4],
            json!({"role": "system", "content": [{"type": "text", "text": CONTEXT}]})
        );
        assert_eq!(messages[5]["role"], "assistant");
        assert_eq!(messages.len(), 7);
        assert_eq!(body["system"], split());
        assert_eq!(body["cache_control"], json!({"type": "ephemeral"}));
        assert_eq!(cache_markers(&body), 3);
        assert_eq!(body["diagnostics"], json!({"previous_message_id": null}));
        assert_eq!(body["tool_choice"], json!({"type": "auto"}));
        assert_eq!(
            beta.as_deref(),
            Some("files-api-2025-04-14,mid-conversation-output-config-2026-07-01")
        );
    }

    #[tokio::test]
    async fn models_without_system_messages_keep_the_context_block() {
        let requests = TurnRequests::default();
        for model in [
            "claude-sonnet-5",
            "claude-opus-4-6",
            "claude-haiku-4-5-20251001",
        ] {
            let before = turn_body(model);
            let (body, beta) = sent(
                "https://api.anthropic.com/v1/messages",
                &before,
                &requests,
                turn_request(),
            )
            .await;
            assert_eq!(body["messages"], before["messages"], "{model}");
            assert_eq!(body["diagnostics"], json!({"previous_message_id": null}));
            assert_eq!(beta.as_deref(), Some("files-api-2025-04-14"), "{model}");
        }
    }

    fn effort_system_messages(body: &Value) -> Vec<(usize, String)> {
        body["messages"]
            .as_array()
            .unwrap()
            .iter()
            .enumerate()
            .filter(|(_, message)| message["role"] == "system" && message["content"] == json!([]))
            .map(|(index, message)| {
                (
                    index,
                    message["output_config"]["effort"]
                        .as_str()
                        .unwrap()
                        .to_owned(),
                )
            })
            .collect()
    }

    #[tokio::test]
    async fn the_turns_effort_travels_as_a_message_and_the_body_keeps_the_users_pick() {
        let mut before = turn_body("claude-opus-5-5");
        before["output_config"] = json!({"effort": "medium"});
        let turn = TurnRequest {
            effort: Some("medium"),
            anchor_effort: Some("low"),
            ..turn_request()
        };
        let (body, _) = sent(
            "https://api.anthropic.com/v1/messages",
            &before,
            &TurnRequests::default(),
            turn.clone(),
        )
        .await;
        assert_eq!(body["output_config"]["effort"], "low");
        assert_eq!(effort_system_messages(&body), [(3, "medium".to_owned())]);

        let (proxied, _) = sent(
            "https://llm-gateway.example.test/v1/messages",
            &before,
            &TurnRequests::default(),
            turn,
        )
        .await;
        assert_eq!(proxied["output_config"]["effort"], "medium");
        assert!(effort_system_messages(&proxied).is_empty());
    }

    #[tokio::test]
    async fn a_turn_without_a_context_block_still_gets_its_effort_after_its_opening_message() {
        let mut before = turn_body("claude-opus-5-5");
        before["messages"][2]["content"] = json!([
            {"type": "text", "text": "List my apps."},
        ]);
        let turn = TurnRequest {
            context_block: None,
            effort: Some("high"),
            opener: Some("List my apps.".into()),
            ..turn_request()
        };
        let (body, _) = sent(
            "https://api.anthropic.com/v1/messages",
            &before,
            &TurnRequests::default(),
            turn,
        )
        .await;
        assert_eq!(effort_system_messages(&body), [(3, "high".to_owned())]);
        assert_eq!(body["messages"][2], before["messages"][2]);
        assert_eq!(body["messages"].as_array().unwrap().len(), 6);

        let (default_effort, _) = sent(
            "https://api.anthropic.com/v1/messages",
            &before,
            &TurnRequests::default(),
            TurnRequest {
                context_block: None,
                opener: Some("List my apps.".into()),
                ..turn_request()
            },
        )
        .await;
        assert_eq!(
            effort_system_messages(&default_effort),
            [(3, "low".to_owned())]
        );
        let (no_effort_model, _) = sent(
            "https://api.anthropic.com/v1/messages",
            &turn_body("claude-sonnet-5"),
            &TurnRequests::default(),
            TurnRequest {
                context_block: None,
                opener: Some("List my apps.".into()),
                ..turn_request()
            },
        )
        .await;
        assert!(effort_system_messages(&no_effort_model).is_empty());
    }

    #[tokio::test]
    async fn a_late_effort_follows_the_tool_results_of_the_round_that_first_carries_it() {
        let requests = TurnRequests::default();
        let late = TurnRequest {
            effort: None,
            late_effort: Some("high"),
            ..turn_request()
        };
        let first = turn_body("claude-opus-5-5");
        let (body, _) = sent(
            "https://api.anthropic.com/v1/messages",
            &first,
            &requests,
            late.clone(),
        )
        .await;
        assert_eq!(effort_system_messages(&body), [(6, "high".to_owned())]);
        assert!(requests.late_effort_applied());

        let mut next = turn_body("claude-opus-5-5");
        let messages = next["messages"].as_array_mut().unwrap();
        messages.push(json!({"role": "assistant", "content": [
            {"type": "tool_use", "id": "call-2", "name": "list_apps", "input": {}},
        ]}));
        messages.push(json!({"role": "user", "content": [
            {"type": "tool_result", "tool_use_id": "call-2", "content": "[]"},
        ]}));
        let (again, _) = sent(
            "https://api.anthropic.com/v1/messages",
            &next,
            &requests,
            late.clone(),
        )
        .await;
        assert_eq!(
            effort_system_messages(&again),
            [(6, "high".to_owned())],
            "the message stays where the first round put it"
        );
        assert_eq!(again["messages"].as_array().unwrap().len(), 9);

        let other = TurnRequests::default();
        let (proxied, _) = sent(
            "https://llm-gateway.example.test/v1/messages",
            &first,
            &other,
            late,
        )
        .await;
        assert!(effort_system_messages(&proxied).is_empty());
        assert!(!other.late_effort_applied());
    }

    #[tokio::test]
    async fn thinking_switched_off_takes_no_effort_change() {
        let mut before = turn_body("claude-sonnet-5-5");
        before["thinking"] = json!({"type": "between_tools"});
        let (body, _) = sent(
            "https://api.anthropic.com/v1/messages",
            &before,
            &TurnRequests::default(),
            turn_request(),
        )
        .await;
        let messages = body["messages"].as_array().unwrap();
        assert_eq!(messages.len(), 6);
        assert_eq!(
            messages[3],
            json!({"role": "system", "content": [{"type": "text", "text": CONTEXT}]})
        );
    }

    #[tokio::test]
    async fn proxies_get_neither_diagnostics_nor_moved_context() {
        let before = turn_body("claude-opus-5-5");
        let turn = TurnRequest {
            no_tools: true,
            ..turn_request()
        };
        let (body, beta) = sent(
            "https://llm-gateway.example.test/v1/messages",
            &before,
            &TurnRequests::default(),
            turn,
        )
        .await;
        assert_eq!(body["messages"], before["messages"]);
        assert!(body.get("diagnostics").is_none());
        assert_eq!(body["tool_choice"], json!({"type": "none"}));
        assert_eq!(beta.as_deref(), Some("files-api-2025-04-14"));
    }

    #[tokio::test]
    async fn disarmed_requests_are_only_prefix_marked() {
        let client = CacheBreakpoints::new(AuthorizedHttpClient::default(), CacheDialect::Messages);
        let requests = TurnRequests::default();
        let body = turn_body("claude-opus-5-5");
        let request = Request::post("https://api.anthropic.com/v1/messages")
            .body(serde_json::to_vec(&body).unwrap())
            .unwrap();
        let sent = requests
            .scope(with_stable_system_prefix(PREFIX.to_string(), async {
                drop(requests.arm(turn_request()));
                client.marked(request)
            }))
            .await;
        let sent: Value = serde_json::from_slice(sent.body()).unwrap();
        assert_eq!(sent["messages"], body["messages"]);
        assert!(sent.get("diagnostics").is_none());
        assert_eq!(cache_markers(&sent), 2);
    }

    fn sse(events: &[Value]) -> Vec<http_client::Result<Bytes>> {
        events
            .iter()
            .map(|event| Ok(Bytes::from(format!("data: {event}\n\n"))))
            .collect()
    }

    fn tool_start(index: u64) -> Value {
        json!({"type": "content_block_start", "index": index,
            "content_block": {"type": "tool_use", "id": "toolu_1", "name": "list_apps", "input": {}}})
    }

    fn input_piece(index: u64, piece: &str) -> Value {
        json!({"type": "content_block_delta", "index": index,
            "delta": {"type": "input_json_delta", "partial_json": piece}})
    }

    fn stop(index: u64) -> Value {
        json!({"type": "content_block_stop", "index": index})
    }

    fn message_end(reason: &str) -> Value {
        json!({"type": "message_delta", "delta": {"stop_reason": reason},
            "usage": {"output_tokens": 5, "cache_read_input_tokens": 0,
                "cache_creation_input_tokens": 0}})
    }

    async fn streamed(events: &[Value]) -> (String, Option<String>) {
        let mut body = backfill_cache_counts(Box::pin(futures::stream::iter(sse(events))), None);
        let mut out = String::new();
        let mut error = None;
        while let Some(chunk) = body.next().await {
            match chunk {
                Ok(chunk) => out.push_str(std::str::from_utf8(&chunk).unwrap()),
                Err(failure) => error = Some(failure.to_string()),
            }
        }
        (out, error)
    }

    #[tokio::test]
    async fn valid_tool_inputs_pass_through_untouched() {
        let events = [
            tool_start(1),
            input_piece(1, "{\"app_id\":"),
            input_piece(1, "\"a\"}"),
            stop(1),
            message_end("tool_use"),
        ];
        let (out, error) = streamed(&events).await;
        assert_eq!(error, None);
        let wire: String = events
            .iter()
            .map(|event| format!("data: {event}\n\n"))
            .collect();
        assert_eq!(out, wire);
    }

    #[tokio::test]
    async fn an_input_that_is_not_json_becomes_an_invalid_json_call() {
        let events = [
            tool_start(1),
            input_piece(1, "{\"query\": \"say \"hi\" now\"}"),
            stop(1),
            message_end("tool_use"),
        ];
        let (out, error) = streamed(&events).await;
        assert_eq!(error, None);
        let blocks: Vec<Value> = out
            .split("\n\n")
            .filter_map(|frame| frame.strip_prefix("data: "))
            .map(|data| serde_json::from_str(data).unwrap())
            .collect();
        let kinds: Vec<&str> = blocks.iter().map(|b| b["type"].as_str().unwrap()).collect();
        assert_eq!(
            kinds,
            [
                "content_block_start",
                "content_block_delta",
                "content_block_start",
                "content_block_delta",
                "content_block_stop",
                "message_delta"
            ]
        );
        assert_eq!(blocks[2]["content_block"]["id"], "toolu_1");
        let replaced: Value =
            serde_json::from_str(blocks[3]["delta"]["partial_json"].as_str().unwrap()).unwrap();
        assert_eq!(replaced["INVALID_JSON"], "{\"query\": \"say \"hi\" now\"}");
    }

    #[tokio::test]
    async fn a_cut_off_reply_that_called_tools_fails_the_stream() {
        for reason in ["max_tokens", "refusal"] {
            let events = [
                tool_start(0),
                input_piece(0, "{}"),
                stop(0),
                message_end(reason),
            ];
            let (out, error) = streamed(&events).await;
            assert!(error.unwrap().contains(reason));
            assert!(!out.contains("message_delta"), "{out}");
        }
        let text_only = [message_end("max_tokens")];
        assert_eq!(streamed(&text_only).await.1, None);
        let finished = [tool_start(0), stop(0), message_end("tool_use")];
        assert_eq!(streamed(&finished).await.1, None);
    }

    fn eager_body(stream: bool) -> Value {
        json!({
            "model": "claude-opus-5-5",
            "stream": stream,
            "system": "plain",
            "tools": [
                {"name": "list_apps", "input_schema": {"type": "object"}},
                {"name": "custom_one", "type": "custom", "input_schema": {"type": "object"}},
                {"type": "web_search_20260318", "name": "web_search"},
                {"type": "bash_20250124", "name": "bash"},
            ],
            "messages": [{"role": "user", "content": "hi"}],
        })
    }

    fn eager_sent(url: &str, body: &Value) -> Bytes {
        let client = CacheBreakpoints::new(AuthorizedHttpClient::default(), CacheDialect::Messages);
        let request = Request::post(url)
            .body(serde_json::to_vec(body).unwrap())
            .unwrap();
        client.marked(request).into_body()
    }

    #[test]
    fn streamed_first_party_requests_flag_client_tools_only_and_stay_byte_stable() {
        let url = "https://api.anthropic.com/v1/messages";
        let first = eager_sent(url, &eager_body(true));
        let second = eager_sent(url, &eager_body(true));
        assert_eq!(first, second);
        let sent: Value = serde_json::from_slice(&first).unwrap();
        let tools = sent["tools"].as_array().unwrap();
        assert_eq!(tools[0]["eager_input_streaming"], json!(true));
        assert_eq!(tools[1]["eager_input_streaming"], json!(true));
        assert!(tools[2].get("eager_input_streaming").is_none());
        assert!(tools[3].get("eager_input_streaming").is_none());
    }

    #[test]
    fn non_streaming_and_proxied_requests_are_not_flagged() {
        let body = eager_body(false);
        let direct = eager_sent("https://api.anthropic.com/v1/messages", &body);
        assert_eq!(serde_json::from_slice::<Value>(&direct).unwrap(), body);
        let body = eager_body(true);
        let proxied = eager_sent("https://llm-gateway.example.test/v1/messages", &body);
        assert_eq!(serde_json::from_slice::<Value>(&proxied).unwrap(), body);
    }

    #[tokio::test]
    async fn the_next_request_names_the_previous_response_and_misses_are_reported() {
        let requests = TurnRequests::default();
        let start = json!({"type": "message_start", "message": {
            "id": "msg_01", "usage": {"input_tokens": 12},
            "diagnostics": {"cache_miss_reason": {
                "type": "system_changed", "cache_missed_input_tokens": 4096,
            }},
        }});
        let wire = format!("event: message_start\ndata: {start}\n\n");
        let chunk: http_client::Result<Bytes> = Ok(Bytes::from(wire.clone()));
        let out: Vec<u8> = backfill_cache_counts(
            Box::pin(futures::stream::iter([chunk])),
            Some(requests.clone()),
        )
        .map(|chunk| chunk.unwrap().to_vec())
        .concat()
        .await;
        assert_eq!(String::from_utf8(out).unwrap(), wire);
        assert_eq!(
            requests.take_cache_miss(),
            Some(CacheMiss {
                reason: "system_changed".to_string(),
                missed_tokens: Some(4096),
            })
        );
        assert_eq!(requests.take_cache_miss(), None);

        let (body, _) = sent(
            "https://api.anthropic.com/v1/messages",
            &turn_body("claude-opus-5-5"),
            &requests,
            turn_request(),
        )
        .await;
        assert_eq!(
            body["diagnostics"],
            json!({"previous_message_id": "msg_01"})
        );

        for diagnostics in [Value::Null, json!({"cache_miss_reason": null})] {
            let start = json!({"type": "message_start", "message": {"id": "msg_02", "diagnostics": diagnostics}});
            requests.observe(&start);
            assert_eq!(requests.take_cache_miss(), None);
        }
    }

    #[test]
    fn claude_models_that_take_system_messages_and_effort_changes() {
        let cases = [
            ("claude-opus-5-5", true, true),
            ("claude-opus-5", true, true),
            ("claude-opus-4-8", true, false),
            ("claude-opus-4-7", false, false),
            ("claude-fable-5", true, false),
            ("claude-fable-5-2", true, true),
            ("claude-mythos-5-1", true, true),
            ("claude-sonnet-5", false, false),
            ("claude-sonnet-5-5", true, true),
            ("claude-haiku-5-5", true, true),
            ("claude-haiku-4-5-20251001", false, false),
            ("gpt-5", false, false),
        ];
        for (model, system, effort) in cases {
            let claude = ClaudeModel::parse(model);
            assert_eq!(
                claude.is_some_and(ClaudeModel::takes_system_messages),
                system,
                "{model}"
            );
            assert_eq!(
                claude.is_some_and(ClaudeModel::takes_message_effort),
                effort,
                "{model}"
            );
        }
    }

    #[test]
    fn a_hosted_bit_routes_to_claude_by_parameter_upstream_or_slug() {
        let param = |value| HashMap::from([(ROUTES_TO_CLAUDE_PARAM.to_string(), json!(value))]);
        let cases = [
            (None, Some("anthropic/claude-sonnet-5.5"), None, true),
            (None, Some("@preset/claude-sonnet"), None, false),
            (
                None,
                Some("@preset/claude-sonnet"),
                Some("claude-sonnet-5-5"),
                true,
            ),
            (None, Some("@preset/gpt-fast"), Some("gpt-6-2"), false),
            (None, Some("@preset/glm"), Some("glm-5"), false),
            (None, Some("@preset/anything"), None, false),
            (Some(param(true)), Some("@preset/claude-sonnet"), None, true),
            (
                Some(param(false)),
                Some("anthropic/claude-sonnet-5.5"),
                None,
                false,
            ),
            (Some(param(false)), None, Some("claude-sonnet-5-5"), false),
            (
                Some(HashMap::from([(
                    ROUTES_TO_CLAUDE_PARAM.into(),
                    json!("yes"),
                )])),
                None,
                None,
                false,
            ),
        ];
        for (params, upstream, slug, expected) in cases {
            assert_eq!(
                hosted_routes_to_claude(params.as_ref(), upstream, slug),
                expected,
                "{params:?} {upstream:?} {slug:?}"
            );
        }
    }
}
