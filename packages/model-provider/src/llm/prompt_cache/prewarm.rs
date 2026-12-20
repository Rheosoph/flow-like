//! Cache pre-warm for Anthropic's Messages API (D8). When a person starts speaking in a call or
//! typing in a composer, the conversation's prefix is written to the prompt cache with a
//! `max_tokens: 0` request, so the real request that follows reads it instead of prefilling it.
//!
//! The prefix is the last armed request of the conversation, cut after its history breakpoint:
//! the exact bytes the next turn's request starts with. The store is process-local; a process that
//! never sent a main request for the conversation has no template and skips.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use bytes::Bytes;
use http::{HeaderMap, Method, Uri};
use rig::http_client::{HttpClientExt, Request};
use serde_json::{Value, json};

use super::{ClaudeModel, add_beta, cache_markers};
use crate::authorization::AuthorizedHttpClient;

/// The cache entry of the last request is still alive this long after it (Anthropic's 5-minute TTL
/// with a margin); a pre-warm inside it would only re-write what is there.
pub const CACHE_WARM_FOR: Duration = Duration::from_secs(240);
/// One pre-warm per conversation in this window, however often the composer asks.
pub const PREWARM_DEBOUNCE: Duration = Duration::from_secs(3);
/// A pre-warm the next real request did not follow within this is counted as unused.
const PREWARM_USED_WITHIN: Duration = Duration::from_secs(300);
const MAX_TEMPLATES: usize = 256;
const TEMPLATE_LIFETIME: Duration = Duration::from_secs(900);

static TEMPLATES: LazyLock<Mutex<HashMap<String, Template>>> = LazyLock::new(Mutex::default);
static SENT: AtomicU64 = AtomicU64::new(0);
static USED: AtomicU64 = AtomicU64::new(0);
static UNUSED: AtomicU64 = AtomicU64::new(0);
static SKIPPED: AtomicU64 = AtomicU64::new(0);
static FAILED: AtomicU64 = AtomicU64::new(0);

struct Template {
    client: AuthorizedHttpClient,
    uri: Uri,
    headers: HeaderMap,
    body: Value,
    last_request: Instant,
    last_attempt: Option<Instant>,
    pending: Option<Instant>,
    in_flight: bool,
}

/// How many pre-warms were sent, followed by a real request (used), left alone (unused), skipped
/// or failed since the process started.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PrewarmCounts {
    pub sent: u64,
    pub used: u64,
    pub unused: u64,
    pub skipped: u64,
    pub failed: u64,
}

pub fn prewarm_counts() -> PrewarmCounts {
    PrewarmCounts {
        sent: SENT.load(Ordering::Relaxed),
        used: USED.load(Ordering::Relaxed),
        unused: UNUSED.load(Ordering::Relaxed),
        skipped: SKIPPED.load(Ordering::Relaxed),
        failed: FAILED.load(Ordering::Relaxed),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PrewarmSkip {
    /// No main request of the conversation went through this process.
    NoTemplate,
    /// The last request is recent, so the cache entry is still alive.
    Warm,
    /// The prefix is below the model's minimum cacheable size.
    TooSmall,
    /// A pre-warm of this conversation is running.
    InFlight,
    /// The last pre-warm of this conversation was moments ago.
    Debounced,
}

/// Token counts of a pre-warm response, for the caller to bill through its usage record.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PrewarmUsage {
    pub input_tokens: u64,
    pub cache_creation_input_tokens: u64,
    pub cache_read_input_tokens: u64,
}

#[derive(Debug, PartialEq, Eq)]
pub enum PrewarmOutcome {
    Sent(PrewarmUsage),
    Skipped(PrewarmSkip),
    Failed(String),
}

fn templates() -> MutexGuard<'static, HashMap<String, Template>> {
    TEMPLATES
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// The smallest prefix, in tokens, the model caches.
fn minimum_cacheable_tokens(model: &str) -> usize {
    match ClaudeModel::parse(&model.to_ascii_lowercase()) {
        Some(claude) if claude.family == "sonnet" => 2048,
        Some(claude) if claude.family == "opus" && claude.version < (4, 5) => 1024,
        _ => 4096,
    }
}

/// The body of a pre-warm: the request cut after its history breakpoint, `max_tokens: 0`, and
/// none of the fields that request rejects. `None` when the request has no history breakpoint or
/// forces a tool.
fn prewarm_body(request: &Value) -> Option<Value> {
    let mut body = request.clone();
    let object = body.as_object_mut()?;
    if object
        .get("tool_choice")
        .and_then(|choice| choice.get("type"))
        .and_then(Value::as_str)
        .is_some_and(|kind| !matches!(kind, "auto" | "none"))
    {
        return None;
    }
    let messages = object.get_mut("messages")?.as_array_mut()?;
    let breakpoint = messages
        .iter()
        .rposition(|message| cache_markers(&json!({"messages": [message]})) > 0)?;
    messages.truncate(breakpoint + 1);
    for field in ["stream", "compaction", "diagnostics"] {
        object.remove(field);
    }
    if let Some(output) = object
        .get_mut("output_config")
        .and_then(Value::as_object_mut)
    {
        output.remove("format");
        if output.is_empty() {
            object.remove("output_config");
        }
    }
    object.insert("max_tokens".to_owned(), json!(0));
    Some(body)
}

/// Keeps the conversation's latest main request as the template of its next pre-warm.
pub(super) fn record_template(
    session: &str,
    client: &AuthorizedHttpClient,
    uri: &Uri,
    headers: &HeaderMap,
    beta: Option<&str>,
    request: &Value,
) {
    record_template_at(session, client, uri, headers, beta, request, Instant::now());
}

fn record_template_at(
    session: &str,
    client: &AuthorizedHttpClient,
    uri: &Uri,
    headers: &HeaderMap,
    beta: Option<&str>,
    request: &Value,
    now: Instant,
) {
    let Some(body) = prewarm_body(request) else {
        return;
    };
    let mut headers = headers.clone();
    headers.remove(http::header::CONTENT_LENGTH);
    if let Some(beta) = beta {
        add_beta(&mut headers, beta);
    }
    let mut store = templates();
    prune(&mut store, now);
    let (last_attempt, pending, in_flight) =
        store
            .remove(session)
            .map_or((None, None, false), |previous| {
                settle_pending(previous.pending, now);
                (previous.last_attempt, None, previous.in_flight)
            });
    store.insert(
        session.to_owned(),
        Template {
            client: client.clone(),
            uri: uri.clone(),
            headers,
            body,
            last_request: now,
            last_attempt,
            pending,
            in_flight,
        },
    );
}

fn settle_pending(pending: Option<Instant>, now: Instant) {
    let Some(sent) = pending else {
        return;
    };
    if now.saturating_duration_since(sent) <= PREWARM_USED_WITHIN {
        USED.fetch_add(1, Ordering::Relaxed);
    } else {
        UNUSED.fetch_add(1, Ordering::Relaxed);
    }
}

fn prune(store: &mut HashMap<String, Template>, now: Instant) {
    store.retain(|_, template| {
        let keep = now.saturating_duration_since(template.last_request) < TEMPLATE_LIFETIME
            || template.in_flight;
        if !keep && template.pending.is_some() {
            UNUSED.fetch_add(1, Ordering::Relaxed);
        }
        keep
    });
    while store.len() >= MAX_TEMPLATES {
        let Some(oldest) = store
            .iter()
            .min_by_key(|(_, template)| template.last_request)
            .map(|(key, _)| key.clone())
        else {
            break;
        };
        if let Some(removed) = store.remove(&oldest)
            && removed.pending.is_some()
        {
            UNUSED.fetch_add(1, Ordering::Relaxed);
        }
    }
}

struct Plan {
    client: AuthorizedHttpClient,
    request: Request<Bytes>,
}

/// Applies the skip rules and claims the conversation's pre-warm slot.
fn plan(session: &str, now: Instant) -> Result<Plan, PrewarmSkip> {
    let mut store = templates();
    prune(&mut store, now);
    let template = store.get_mut(session).ok_or(PrewarmSkip::NoTemplate)?;
    if template.in_flight {
        return Err(PrewarmSkip::InFlight);
    }
    if template
        .last_attempt
        .is_some_and(|at| now.saturating_duration_since(at) < PREWARM_DEBOUNCE)
    {
        return Err(PrewarmSkip::Debounced);
    }
    if now.saturating_duration_since(template.last_request) < CACHE_WARM_FOR {
        return Err(PrewarmSkip::Warm);
    }
    let model = template
        .body
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if template.body.to_string().len() / 4 < minimum_cacheable_tokens(model) {
        return Err(PrewarmSkip::TooSmall);
    }
    let payload = serde_json::to_vec(&template.body).map_err(|_| PrewarmSkip::NoTemplate)?;
    let mut request = Request::builder().method(Method::POST).uri(&template.uri);
    if let Some(headers) = request.headers_mut() {
        headers.extend(template.headers.clone());
    }
    let request = request
        .body(Bytes::from(payload))
        .map_err(|_| PrewarmSkip::NoTemplate)?;
    template.in_flight = true;
    template.last_attempt = Some(now);
    Ok(Plan {
        client: template.client.clone(),
        request,
    })
}

fn finish(session: &str, sent: bool, now: Instant) {
    if let Some(template) = templates().get_mut(session) {
        template.in_flight = false;
        if sent {
            template.pending = Some(now);
        }
    }
}

fn usage_of(response: &Value) -> PrewarmUsage {
    let count = |name: &str| {
        response
            .pointer(&format!("/usage/{name}"))
            .and_then(Value::as_u64)
            .unwrap_or(0)
    };
    PrewarmUsage {
        input_tokens: count("input_tokens"),
        cache_creation_input_tokens: count("cache_creation_input_tokens"),
        cache_read_input_tokens: count("cache_read_input_tokens"),
    }
}

/// Writes the conversation's prefix to Anthropic's cache. The request runs in the caller's task,
/// so a [`crate::cost_meter::CostMeter`] measuring it sees the response, and the returned token
/// counts belong in the caller's usage record. `identity` is the same string the turns pass to
/// [`super::with_conversation_cache`].
pub async fn prewarm_conversation(identity: &str) -> PrewarmOutcome {
    let session = super::session_key(identity);
    let now = Instant::now();
    let plan = match plan(&session, now) {
        Ok(plan) => plan,
        Err(skip) => {
            SKIPPED.fetch_add(1, Ordering::Relaxed);
            return PrewarmOutcome::Skipped(skip);
        }
    };
    let outcome = send(plan).await;
    finish(
        &session,
        matches!(outcome, PrewarmOutcome::Sent(_)),
        Instant::now(),
    );
    match &outcome {
        PrewarmOutcome::Sent(usage) => {
            SENT.fetch_add(1, Ordering::Relaxed);
            tracing::info!(
                cache_creation_input_tokens = usage.cache_creation_input_tokens,
                cache_read_input_tokens = usage.cache_read_input_tokens,
                input_tokens = usage.input_tokens,
                "Anthropic prompt cache pre-warmed"
            );
        }
        PrewarmOutcome::Failed(error) => {
            FAILED.fetch_add(1, Ordering::Relaxed);
            tracing::warn!(%error, "Anthropic prompt cache pre-warm failed");
        }
        PrewarmOutcome::Skipped(_) => {}
    }
    outcome
}

async fn send(plan: Plan) -> PrewarmOutcome {
    let response = match plan.client.send::<Bytes, Bytes>(plan.request).await {
        Ok(response) => response,
        Err(error) => return PrewarmOutcome::Failed(error.to_string()),
    };
    let status = response.status();
    let body = match response.into_body().await {
        Ok(body) => body,
        Err(error) => return PrewarmOutcome::Failed(error.to_string()),
    };
    if !status.is_success() {
        return PrewarmOutcome::Failed(format!(
            "status {status}: {}",
            String::from_utf8_lossy(&body[..body.len().min(300)])
        ));
    }
    match serde_json::from_slice::<Value>(&body) {
        Ok(response) => PrewarmOutcome::Sent(usage_of(&response)),
        Err(error) => PrewarmOutcome::Failed(format!("unreadable response: {error}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn marker() -> Value {
        json!({"type": "ephemeral"})
    }

    fn real_request() -> Value {
        json!({
            "model": "claude-sonnet-5-5",
            "max_tokens": 4096,
            "stream": true,
            "cache_control": marker(),
            "diagnostics": {"previous_message_id": null},
            "tool_choice": {"type": "auto"},
            "output_config": {"effort": "low", "format": {"type": "json_schema"}},
            "thinking": {"type": "adaptive"},
            "system": [{"type": "text", "text": "head", "cache_control": marker()}],
            "tools": [{"name": "search"}],
            "messages": [
                {"role": "user", "content": [{"type": "text", "text": "hello"}]},
                {"role": "assistant", "content": [{"type": "text", "text": "hi"}]},
                {"role": "user", "content": [
                    {"type": "text", "text": "question", "cache_control": marker()}
                ]},
                {"role": "system", "content": [], "output_config": {"effort": "low"}},
                {"role": "system", "content": [{"type": "text", "text": "context"}]},
            ],
        })
    }

    static STORE_TESTS: Mutex<()> = Mutex::new(());

    fn serial() -> MutexGuard<'static, ()> {
        STORE_TESTS
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn big() -> Value {
        let mut request = real_request();
        request["messages"][0]["content"][0]["text"] = json!("x".repeat(40_000));
        request
    }

    #[test]
    fn the_prewarm_keeps_the_prefix_and_drops_what_max_tokens_zero_rejects() {
        let request = real_request();
        let body = prewarm_body(&request).unwrap();
        assert_eq!(body["max_tokens"], json!(0));
        for field in ["stream", "diagnostics", "compaction"] {
            assert!(body.get(field).is_none(), "{field}");
        }
        assert!(body["output_config"].get("format").is_none());
        assert_eq!(body["output_config"]["effort"], "low");
        for field in ["model", "system", "tools", "thinking", "tool_choice"] {
            assert_eq!(body[field], request[field], "{field}");
        }
        assert_eq!(
            body["messages"],
            json!(request["messages"].as_array().unwrap()[..3])
        );
        let prefix = serde_json::to_vec(&body["messages"]).unwrap();
        let real =
            serde_json::to_vec(&json!(request["messages"].as_array().unwrap()[..3])).unwrap();
        assert_eq!(prefix, real);
    }

    #[test]
    fn a_request_without_a_history_breakpoint_or_with_a_forced_tool_has_no_prewarm() {
        let mut request = real_request();
        request["messages"][2]["content"][0]
            .as_object_mut()
            .unwrap()
            .remove("cache_control");
        assert!(prewarm_body(&request).is_none());
        let mut forced = real_request();
        forced["tool_choice"] = json!({"type": "tool", "name": "search"});
        assert!(prewarm_body(&forced).is_none());
    }

    fn record(session: &str, request: &Value, at: Instant) {
        record_template_at(
            session,
            &AuthorizedHttpClient::default(),
            &Uri::from_static("https://api.anthropic.com/v1/messages"),
            &HeaderMap::new(),
            Some("mid-conversation-output-config-2026-07-01"),
            request,
            at,
        );
    }

    #[test]
    fn skip_rules_apply_in_order_and_a_slot_is_claimed_once() {
        let _serial = serial();
        let start = Instant::now();
        assert_eq!(
            plan("skip-none", start).err(),
            Some(PrewarmSkip::NoTemplate)
        );

        record("skip-warm", &big(), start);
        assert_eq!(
            plan("skip-warm", start + Duration::from_secs(60)).err(),
            Some(PrewarmSkip::Warm)
        );

        record("skip-small", &real_request(), start);
        assert_eq!(
            plan("skip-small", start + Duration::from_secs(600)).err(),
            Some(PrewarmSkip::TooSmall)
        );

        record("skip-claim", &big(), start);
        let later = start + Duration::from_secs(600);
        let claimed = plan("skip-claim", later).unwrap();
        assert_eq!(claimed.request.method(), Method::POST);
        let sent: Value = serde_json::from_slice(claimed.request.body()).unwrap();
        assert_eq!(sent["max_tokens"], json!(0));
        assert!(
            claimed.request.headers()["anthropic-beta"]
                .to_str()
                .unwrap()
                .contains("mid-conversation-output-config")
        );
        assert_eq!(plan("skip-claim", later).err(), Some(PrewarmSkip::InFlight));
        finish("skip-claim", true, later);
        assert_eq!(
            plan("skip-claim", later + Duration::from_secs(1)).err(),
            Some(PrewarmSkip::Debounced)
        );
        assert!(plan("skip-claim", later + Duration::from_secs(4)).is_ok());
    }

    #[test]
    fn a_real_request_after_a_prewarm_counts_it_as_used() {
        let _serial = serial();
        let start = Instant::now();
        let before = prewarm_counts();
        record("used", &big(), start);
        let later = start + Duration::from_secs(600);
        assert!(plan("used", later).is_ok());
        finish("used", true, later);
        record("used", &big(), later + Duration::from_secs(5));
        let after = prewarm_counts();
        assert!(after.used > before.used);

        assert!(plan("used", later + Duration::from_secs(300)).is_ok());
        finish("used", true, later + Duration::from_secs(300));
        record("used", &big(), later + Duration::from_secs(700));
        assert!(prewarm_counts().unused > before.unused);
    }

    #[test]
    fn one_identity_cannot_reach_the_template_of_another() {
        let _serial = serial();
        let start = Instant::now();
        let session = |identity: &str| super::super::session_key(identity);
        record(&session("profile\nbot-a\nconv-1"), &big(), start);
        let later = start + Duration::from_secs(600);
        for other in [
            "profile\nbot-b\nconv-1",
            "profile\nbot-a\nconv-2",
            "other-profile\nbot-a\nconv-1",
        ] {
            assert_eq!(
                plan(&session(other), later).err(),
                Some(PrewarmSkip::NoTemplate),
                "{other}"
            );
        }
        assert!(plan(&session("profile\nbot-a\nconv-1"), later).is_ok());
    }

    #[test]
    fn a_template_is_dropped_once_its_lifetime_is_over() {
        let _serial = serial();
        let start = Instant::now();
        record("expiring", &big(), start);
        assert_eq!(
            plan(
                "expiring",
                start + TEMPLATE_LIFETIME + Duration::from_secs(1)
            )
            .err(),
            Some(PrewarmSkip::NoTemplate)
        );
        assert!(!templates().contains_key("expiring"));
    }

    #[test]
    fn usage_is_read_from_the_response() {
        let usage = usage_of(&json!({"usage": {
            "input_tokens": 3, "cache_creation_input_tokens": 9000, "cache_read_input_tokens": 0
        }}));
        assert_eq!(
            usage,
            PrewarmUsage {
                input_tokens: 3,
                cache_creation_input_tokens: 9000,
                cache_read_input_tokens: 0
            }
        );
    }

    #[test]
    fn minimum_sizes_follow_the_model_family() {
        assert_eq!(minimum_cacheable_tokens("claude-sonnet-5-5"), 2048);
        assert_eq!(minimum_cacheable_tokens("claude-opus-5"), 4096);
        assert_eq!(minimum_cacheable_tokens("claude-haiku-5-5"), 4096);
        assert_eq!(minimum_cacheable_tokens("claude-opus-4-1"), 1024);
    }
}
