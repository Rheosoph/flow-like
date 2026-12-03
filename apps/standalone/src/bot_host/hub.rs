//! The device's side of `/devices/{id}/bots/...`: turn lifecycle calls are DPoP-authorized as the
//! device, everything the bot does during a turn (inbox reads, grants, memory) uses the bot token
//! the claim returned. Both token kinds are refreshed from heartbeats.

use async_trait::async_trait;
use flow_like::flow::copilot::REPLY_OUTPUT_FIELD;
use flow_like_bot_host::hub::{
    CODE_SIGNED_OUT, Claimed, ENTRIES, HubFailure, TurnHub, TurnSession, WaitOutcome, answer,
    decode, entries_of,
};
use flow_like_local_bots::InboxEntry;
use flow_like_types::{
    bot_message::ApprovalRequest,
    bot_turn::BotTurn,
    device_bot::{
        DeviceBotInfo, DeviceHeartbeatRequest, DeviceHeartbeatResponse, DeviceHostRequest,
        DevicePollResponse, DeviceReleaseRequest, DeviceReplyRequest, DeviceSilentRequest,
        DeviceToken, DeviceTurnGrant, DeviceUsageGrant, DeviceUsageReport, MAX_POLL_MS,
    },
    tool_grant::SealedApprovalCard,
};
use reqwest::Method;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap},
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::sync::Notify;

const MAX_RESPONSE_BYTES: usize = 8 * 1024 * 1024;
/// The hub waits up to 570 s for an app's run to end before it answers an app tool call.
const APP_TOOL_TIMEOUT: Duration = Duration::from_secs(630);
const MIN_POLL_MS: u64 = 500;

#[async_trait]
pub trait DeviceApi: Send + Sync + 'static {
    fn base_url(&self) -> &str;
    fn device_id(&self) -> &str;
    async fn call(
        &self,
        method: Method,
        path: &str,
        body: Option<&Value>,
    ) -> anyhow::Result<(u16, Vec<u8>)>;
}

#[async_trait]
impl DeviceApi for crate::enrollment::DeviceSession {
    fn base_url(&self) -> &str {
        self.api_base_url()
    }

    fn device_id(&self) -> &str {
        crate::enrollment::DeviceSession::device_id(self)
    }

    async fn call(
        &self,
        method: Method,
        path: &str,
        body: Option<&Value>,
    ) -> anyhow::Result<(u16, Vec<u8>)> {
        self.api_call(method, path, body, MAX_RESPONSE_BYTES).await
    }
}

/// The credentials of one claimed turn; heartbeats replace them before they expire.
pub struct TurnCreds {
    bot_id: String,
    conversation_id: String,
    /// The turn as the claim returned it.
    turn: BotTurn,
    delivery_only: bool,
    bot: Mutex<DeviceToken>,
    executor: Mutex<Option<DeviceToken>>,
    usage: Option<DeviceUsageGrant>,
    started: Instant,
    deadline: i64,
}

fn locked<T>(cell: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    cell.lock().unwrap_or_else(PoisonError::into_inner)
}

impl TurnCreds {
    pub fn new(grant: &DeviceTurnGrant) -> Self {
        Self {
            bot_id: grant.turn.bot_id.clone(),
            conversation_id: grant.turn.conversation_id.clone(),
            turn: grant.turn.clone(),
            delivery_only: grant.delivery_only,
            bot: Mutex::new(grant.bot_token.clone()),
            executor: Mutex::new(
                (!grant.delivery_only)
                    .then(|| grant.executor_token.clone())
                    .flatten(),
            ),
            usage: (!grant.delivery_only)
                .then(|| grant.usage.clone())
                .flatten(),
            started: Instant::now(),
            deadline: grant.deadline,
        }
    }

    pub fn bot_token(&self) -> String {
        locked(&self.bot).token.clone()
    }

    pub fn bot_expires_at(&self) -> i64 {
        locked(&self.bot).expires_at
    }

    /// The bot token outlived its expiry: heartbeats stopped renewing it, so the hub no longer
    /// accepts this device for the turn (revoked, signed out) or cannot be reached.
    pub fn session_lapsed(&self) -> bool {
        self.bot_expires_at() <= unix_now()
    }

    pub fn executor_expires_at(&self) -> Option<i64> {
        locked(&self.executor).as_ref().map(|t| t.expires_at)
    }

    pub fn executor_token(&self) -> Option<String> {
        locked(&self.executor).as_ref().map(|t| t.token.clone())
    }

    fn refresh(&self, beat: &DeviceHeartbeatResponse) {
        if let Some(token) = &beat.bot_token {
            *locked(&self.bot) = token.clone();
        }
        if let Some(token) = &beat.executor_token
            && !self.delivery_only
        {
            *locked(&self.executor) = Some(token.clone());
        }
    }

    fn usage_report(&self) -> Option<DeviceUsageReport> {
        self.usage.as_ref().map(|usage| DeviceUsageReport {
            operation_id: usage.operation_id.clone(),
            elapsed_ms: i64::try_from(self.started.elapsed().as_millis()).unwrap_or(i64::MAX),
        })
    }

    /// A heartbeat the hub accepted, read field by field. The lease is renewed by the 2xx, so a
    /// value from a newer hub this build cannot read never ends a running turn: an unreadable
    /// turn is the claimed one, an unreadable token is not replaced.
    fn read_beat(&self, answered: &Value) -> DeviceHeartbeatResponse {
        let token = |field: &str| {
            answered
                .get(field)
                .and_then(|token| DeviceToken::deserialize(token).ok())
        };
        DeviceHeartbeatResponse {
            turn: answered
                .get("turn")
                .and_then(|turn| BotTurn::deserialize(turn).ok())
                .unwrap_or_else(|| self.turn.clone()),
            bot_token: token("bot_token"),
            executor_token: token("executor_token"),
        }
    }
}

/// What the runner gets from the claim.
pub struct DeviceRunSpec {
    pub grant: DeviceTurnGrant,
    pub creds: Arc<TurnCreds>,
    /// The hub as the bot, for what the turn does besides the host's own calls.
    pub bot_hub: Arc<dyn TurnHub>,
}

struct Shared {
    api: Arc<dyn DeviceApi>,
    http: reqwest::Client,
    host_id: String,
    turns: Mutex<HashMap<String, Arc<TurnCreds>>>,
    next_poll_ms: AtomicU64,
    bots: Mutex<Vec<DeviceBotInfo>>,
    bots_changed: Notify,
    wake: Option<crate::wake::WakeSubscription>,
}

#[derive(Clone)]
pub struct DeviceTurnHub {
    shared: Arc<Shared>,
    bearer: Option<Arc<TurnCreds>>,
}

/// While a push doorbell is live an idle device polls as rarely as the hub's presence window
/// allows: every poll is also the report that keeps the device's bots online. Turns waiting for
/// it always win.
const PUSH_IDLE_POLL_MS: u64 = MAX_POLL_MS;

fn poll_interval_ms(server_ms: u64, push_live: bool) -> u64 {
    if push_live && server_ms == flow_like_types::device_bot::IDLE_POLL_MS {
        PUSH_IDLE_POLL_MS
    } else {
        server_ms
    }
}

/// What every poll and claim tells the hub about this host, so its answer holds nothing this
/// build cannot read.
fn host_request(host_id: &str) -> Value {
    json!({ "host_id": host_id, "capabilities": DeviceHostRequest::known_capabilities() })
}

fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| {
            i64::try_from(elapsed.as_secs()).unwrap_or(i64::MAX)
        })
}

impl DeviceTurnHub {
    pub fn new(api: Arc<dyn DeviceApi>, host_id: String) -> Self {
        Self::woken(api, host_id, None)
    }

    pub fn woken(
        api: Arc<dyn DeviceApi>,
        host_id: String,
        wake: Option<crate::wake::WakeSubscription>,
    ) -> Self {
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(30))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap_or_default();
        Self {
            shared: Arc::new(Shared {
                api,
                http,
                host_id,
                turns: Mutex::default(),
                next_poll_ms: AtomicU64::new(flow_like_types::device_bot::IDLE_POLL_MS),
                bots: Mutex::default(),
                bots_changed: Notify::new(),
                wake,
            }),
            bearer: None,
        }
    }

    pub fn host_id(&self) -> &str {
        &self.shared.host_id
    }

    /// The bots bound to this device as the last poll listed them.
    pub fn device_bots(&self) -> Vec<DeviceBotInfo> {
        locked(&self.shared.bots).clone()
    }

    /// Resolves once a poll lists the device's bots differently than the one before.
    pub async fn bots_changed(&self) {
        self.shared.bots_changed.notified().await;
    }

    /// Publishes the public inbox key of a bot bound to this device, as the device.
    pub async fn publish_inbox_key(&self, key: Value) -> Result<Value, HubFailure> {
        self.device_call(Method::POST, "inbox-keys", Some(key))
            .await
    }

    /// The hub as `bot_id` during the turn this device holds in `conversation_id`.
    pub fn as_bot_in(&self, bot_id: &str, conversation_id: &str) -> Option<Self> {
        let creds = locked(&self.shared.turns)
            .values()
            .find(|creds| creds.bot_id == bot_id && creds.conversation_id == conversation_id)
            .cloned()?;
        Some(Self {
            shared: self.shared.clone(),
            bearer: Some(creds),
        })
    }

    fn remember_bots(&self, bots: Vec<DeviceBotInfo>) {
        let mut known = locked(&self.shared.bots);
        if *known != bots {
            *known = bots;
            self.shared.bots_changed.notify_one();
        }
    }

    fn device_path(&self, tail: &str) -> String {
        format!("/devices/{}/bots/{tail}", self.shared.api.device_id())
    }

    async fn device_call(
        &self,
        method: Method,
        tail: &str,
        body: Option<Value>,
    ) -> Result<Value, HubFailure> {
        let path = self.device_path(tail);
        let (status, bytes) = self
            .shared
            .api
            .call(method, &path, body.as_ref())
            .await
            .map_err(|error| {
                HubFailure::offline(format!(
                    "the hub could not be reached for {path}: {error:#}"
                ))
            })?;
        answer(status, &bytes)
    }

    async fn device_post<T: serde::de::DeserializeOwned>(
        &self,
        tail: &str,
        body: impl Serialize,
    ) -> Result<T, HubFailure> {
        let body = serde_json::to_value(body).map_err(|error| {
            HubFailure::offline(format!("the request for {tail} is not JSON: {error}"))
        })?;
        decode(self.device_call(Method::POST, tail, Some(body)).await?)
    }

    async fn bearer_call(
        &self,
        method: Method,
        path: &str,
        query: &[(&str, String)],
        body: Option<Value>,
    ) -> Result<Value, HubFailure> {
        self.bearer_call_within(method, path, query, body, None)
            .await
    }

    /// `timeout` replaces the client's default for a call the hub answers only once a run ends.
    async fn bearer_call_within(
        &self,
        method: Method,
        path: &str,
        query: &[(&str, String)],
        body: Option<Value>,
        timeout: Option<Duration>,
    ) -> Result<Value, HubFailure> {
        let Some(creds) = &self.bearer else {
            return Err(HubFailure::answered(
                401,
                Some(CODE_SIGNED_OUT),
                format!("{path} needs the bot token of a claimed turn"),
            ));
        };
        let url = format!(
            "{}/{path}",
            self.shared.api.base_url().trim_end_matches('/')
        );
        let mut request = self
            .shared
            .http
            .request(method, &url)
            .query(query)
            .bearer_auth(creds.bot_token());
        if let Some(body) = &body {
            request = request.json(body);
        }
        if let Some(timeout) = timeout {
            request = request.timeout(timeout);
        }
        let response = request
            .send()
            .await
            .map_err(|_| HubFailure::offline(format!("the hub could not be reached for {path}")))?;
        let status = response.status().as_u16();
        let bytes = response
            .bytes()
            .await
            .map_err(|_| HubFailure::offline(format!("the hub's answer for {path} broke off")))?;
        if bytes.len() > MAX_RESPONSE_BYTES {
            return Err(HubFailure::offline(format!(
                "the hub's answer for {path} is too large"
            )));
        }
        answer(status, &bytes)
    }

    fn creds_of(&self, turn_id: &str) -> Option<Arc<TurnCreds>> {
        locked(&self.shared.turns).get(turn_id).cloned()
    }

    fn usage_of(&self, turn_id: &str) -> Option<DeviceUsageReport> {
        self.creds_of(turn_id)
            .and_then(|creds| creds.usage_report())
    }

    fn end_turn(&self, turn_id: &str) {
        locked(&self.shared.turns).remove(turn_id);
    }

    async fn park_with(
        &self,
        turn_id: &str,
        host_id: &str,
        approval: Option<ApprovalRequest>,
        sealed: Option<SealedApprovalCard>,
    ) -> Result<(), HubFailure> {
        let request = flow_like_types::device_bot::DeviceParkRequest {
            host_id: host_id.to_owned(),
            approval,
            sealed,
            usage: self.usage_of(turn_id),
        };
        let _: Value = self
            .device_post(&format!("turns/{turn_id}/park"), request)
            .await?;
        self.end_turn(turn_id);
        Ok(())
    }

    fn remember_turn(&self, turn_id: &str, creds: Arc<TurnCreds>) {
        let now = unix_now();
        let mut turns = locked(&self.shared.turns);
        turns.retain(|_, held| held.deadline > now);
        turns.insert(turn_id.to_owned(), creds);
    }

    async fn give_up(
        &self,
        turn_id: &str,
        host_id: &str,
        code: &str,
        retry: bool,
    ) -> Result<bool, HubFailure> {
        let request = DeviceReleaseRequest {
            host_id: host_id.to_owned(),
            error_code: code.to_owned(),
            retry,
            usage: self.usage_of(turn_id),
        };
        let answered: Value = self
            .device_post(&format!("turns/{turn_id}/release"), request)
            .await?;
        self.end_turn(turn_id);
        Ok(answered
            .get("requeued")
            .and_then(Value::as_bool)
            .unwrap_or(true))
    }

    /// Tells the hub this host is gone so the device's bots stop reading online.
    pub async fn forget(&self) -> Result<u64, HubFailure> {
        let answered = self
            .device_call(
                Method::POST,
                "hosts/forget",
                Some(json!({ "host_id": self.shared.host_id })),
            )
            .await?;
        Ok(answered.get("removed").and_then(Value::as_u64).unwrap_or(0))
    }

    /// Hands every held turn back for a retry; used on shutdown.
    pub async fn release_all(&self, code: &str) {
        let held: Vec<String> = locked(&self.shared.turns).keys().cloned().collect();
        for turn_id in held {
            if let Err(failure) = self.release(&turn_id, &self.shared.host_id, code).await {
                tracing::debug!(%failure, turn_id, "Bot host: releasing a turn on shutdown failed");
            }
        }
    }
}

/// A sealed failure report names its code beside the envelopes; a plain one in its body.
fn failure_code_of(message: &Value) -> Option<String> {
    message["failure_code"]
        .as_str()
        .or_else(|| message["envelope"]["body"]["error"]["code"].as_str())
        .map(str::to_owned)
}

#[async_trait]
impl TurnHub for DeviceTurnHub {
    fn supports_recovery(&self) -> bool {
        true
    }

    async fn checkpoint_load(
        &self,
        _bot_id: &str,
        turn_id: &str,
        host_id: &str,
        attempt: u32,
    ) -> Result<Option<flow_like_types::bot_turn::BotRunCheckpoint>, HubFailure> {
        let query = {
            let mut query = url::form_urlencoded::Serializer::new(String::new());
            query
                .append_pair("host_id", host_id)
                .append_pair("attempt", &attempt.to_string());
            query.finish()
        };
        let value = self
            .device_call(
                Method::GET,
                &format!("turns/{turn_id}/checkpoint?{query}"),
                None,
            )
            .await?;
        decode(value.get("checkpoint").cloned().unwrap_or(Value::Null))
    }

    async fn previous_monitor_result(
        &self,
        _bot_id: &str,
        turn_id: &str,
        host_id: &str,
        attempt: u32,
    ) -> Result<Option<String>, HubFailure> {
        let query = {
            let mut query = url::form_urlencoded::Serializer::new(String::new());
            query
                .append_pair("host_id", host_id)
                .append_pair("attempt", &attempt.to_string())
                .append_pair("monitor_baseline", "true");
            query.finish()
        };
        let value = self
            .device_call(
                Method::GET,
                &format!("turns/{turn_id}/checkpoint?{query}"),
                None,
            )
            .await?;
        let result: Option<String> =
            decode(value.get("monitor_result").cloned().unwrap_or(Value::Null))?;
        Ok(result.map(|text| text.chars().take(4_000).collect()))
    }

    async fn checkpoint_save(
        &self,
        _bot_id: &str,
        turn_id: &str,
        host_id: &str,
        attempt: u32,
        checkpoint: &flow_like_types::bot_turn::BotRunCheckpoint,
    ) -> Result<(), HubFailure> {
        self.device_call(
            Method::PUT,
            &format!("turns/{turn_id}/checkpoint"),
            Some(json!({"host_id": host_id, "attempt": attempt, "checkpoint": checkpoint})),
        )
        .await
        .map(|_| ())
    }
    async fn list(&self) -> Result<Vec<BotTurn>, HubFailure> {
        let polled: DevicePollResponse = self
            .device_post("poll", host_request(&self.shared.host_id))
            .await?;
        self.shared.next_poll_ms.store(
            polled.next_poll_ms.clamp(MIN_POLL_MS, MAX_POLL_MS),
            Ordering::Relaxed,
        );
        self.remember_bots(polled.bots);
        Ok(polled.turns)
    }

    fn next_poll(&self) -> Option<Duration> {
        let live = self.shared.wake.as_ref().is_some_and(|wake| wake.is_live());
        Some(Duration::from_millis(poll_interval_ms(
            self.shared.next_poll_ms.load(Ordering::Relaxed),
            live,
        )))
    }

    async fn claim(&self, turn_id: &str, host_id: &str) -> Result<BotTurn, HubFailure> {
        Ok(self.claim_turn(turn_id, host_id).await?.turn)
    }

    async fn claim_turn(&self, turn_id: &str, host_id: &str) -> Result<Claimed, HubFailure> {
        let grant: DeviceTurnGrant = self
            .device_post(&format!("turns/{turn_id}/claim"), host_request(host_id))
            .await?;
        let creds = Arc::new(TurnCreds::new(&grant));
        self.remember_turn(&grant.turn.id, creds.clone());
        let turn = grant.turn.clone();
        let bearer: Arc<dyn TurnHub> = Arc::new(Self {
            shared: self.shared.clone(),
            bearer: Some(creds.clone()),
        });
        Ok(Claimed {
            turn,
            session: Some(TurnSession {
                token: Some(creds.bot_token()),
                hub: Some(bearer.clone()),
                run: Some(Arc::new(DeviceRunSpec {
                    grant,
                    creds,
                    bot_hub: bearer.clone(),
                })),
            }),
        })
    }

    async fn heartbeat(&self, turn_id: &str, host_id: &str) -> Result<BotTurn, HubFailure> {
        let request = DeviceHeartbeatRequest {
            host_id: host_id.to_owned(),
            bot_token_expires_at: self.creds_of(turn_id).map(|creds| creds.bot_expires_at()),
            executor_token_expires_at: self
                .creds_of(turn_id)
                .and_then(|creds| creds.executor_expires_at()),
        };
        let answered: Value = self
            .device_post(&format!("turns/{turn_id}/heartbeat"), request)
            .await?;
        let Some(creds) = self.creds_of(turn_id) else {
            return decode::<DeviceHeartbeatResponse>(answered).map(|beat| beat.turn);
        };
        let beat = creds.read_beat(&answered);
        creds.refresh(&beat);
        Ok(beat.turn)
    }

    async fn release(&self, turn_id: &str, host_id: &str, code: &str) -> Result<bool, HubFailure> {
        self.give_up(turn_id, host_id, code, true).await
    }

    async fn abandon(&self, turn_id: &str, host_id: &str, code: &str) -> Result<(), HubFailure> {
        self.give_up(turn_id, host_id, code, false)
            .await
            .map(|_| ())
    }

    async fn silent(&self, turn_id: &str, host_id: &str) -> Result<(), HubFailure> {
        let request = DeviceSilentRequest {
            host_id: host_id.to_owned(),
            usage: self.usage_of(turn_id),
        };
        let _: Value = self
            .device_post(&format!("turns/{turn_id}/silent"), request)
            .await?;
        self.end_turn(turn_id);
        Ok(())
    }

    async fn wait_for(
        &self,
        turn_id: &str,
        host_id: &str,
        participant_id: &str,
    ) -> Result<WaitOutcome, HubFailure> {
        let result: Value = self
            .device_post(
                &format!("turns/{turn_id}/wait"),
                json!({
                    "host_id": host_id,
                    "participant_id": participant_id,
                    "usage": self.usage_of(turn_id),
                }),
            )
            .await?;
        let outcome: WaitOutcome = decode(result.get("status").cloned().unwrap_or(Value::Null))?;
        if outcome == WaitOutcome::Parked {
            self.end_turn(turn_id);
        }
        Ok(outcome)
    }

    async fn park(
        &self,
        turn_id: &str,
        host_id: &str,
        card: &ApprovalRequest,
    ) -> Result<(), HubFailure> {
        self.park_with(turn_id, host_id, Some(card.clone()), None)
            .await
    }

    async fn park_sealed(
        &self,
        turn_id: &str,
        host_id: &str,
        sealed: &SealedApprovalCard,
    ) -> Result<(), HubFailure> {
        self.park_with(turn_id, host_id, None, Some(sealed.clone()))
            .await
    }

    async fn send(
        &self,
        _bot_id: &str,
        conversation_id: &str,
        message: Value,
        turn_id: &str,
        host_id: &str,
    ) -> Result<(), HubFailure> {
        let given = |field: &str| message.get(field).filter(|value| !value.is_null());
        let malformed = |why: &str| {
            HubFailure::offline(format!("the reply to conversation {conversation_id} {why}"))
        };
        let message_id = message["message_id"]
            .as_str()
            .ok_or_else(|| malformed("has no message_id"))?;
        let envelopes: Option<BTreeMap<String, Value>> = given("envelopes")
            .map(|sealed| serde_json::from_value(sealed.clone()))
            .transpose()
            .map_err(|_| malformed("has envelopes that are not a map of member ids"))?;
        let envelope = given("envelope").cloned();
        if envelope.is_some() == envelopes.is_some() {
            return Err(malformed(
                "needs either one plain envelope or sealed envelopes, one per member",
            ));
        }
        let request = DeviceReplyRequest {
            host_id: host_id.to_owned(),
            message_id: message_id.to_owned(),
            envelope: envelope.unwrap_or(Value::Null),
            envelopes,
            failure_code: failure_code_of(&message),
            usage: self.usage_of(turn_id),
        };
        let _: Value = self
            .device_post(&format!("turns/{turn_id}/reply"), request)
            .await?;
        self.end_turn(turn_id);
        Ok(())
    }

    async fn entries(
        &self,
        bot_id: &str,
        conversation_id: &str,
    ) -> Result<Vec<InboxEntry>, HubFailure> {
        let path = format!("inbox/conversations/{conversation_id}/entries");
        let page = self
            .bearer_call(
                Method::GET,
                &path,
                &[("as", bot_id.to_owned()), ("limit", ENTRIES.to_string())],
                None,
            )
            .await?;
        entries_of(page)
    }

    async fn desktop_bots(&self) -> Result<Vec<String>, HubFailure> {
        Ok(Vec::new())
    }

    async fn report_host(
        &self,
        _host_id: &str,
        _bot_ids: &[String],
    ) -> Result<Vec<String>, HubFailure> {
        Ok(Vec::new())
    }

    async fn delete_host(&self, _host_id: &str) -> Result<(), HubFailure> {
        self.forget().await.map(drop)
    }

    async fn cancel_turn(&self, bot_id: &str, turn_id: &str) -> Result<(), HubFailure> {
        Err(HubFailure::offline(format!(
            "a device cannot cancel turn {turn_id} of bot {bot_id}; its lease will lapse"
        )))
    }

    async fn tool_keys(&self, bot_id: &str) -> Result<Vec<(String, String)>, HubFailure> {
        let list = self
            .bearer_call(
                Method::GET,
                &format!("bots/{bot_id}/tool-grants"),
                &[("tokens", "true".into())],
                None,
            )
            .await?;
        Ok(list
            .get("grants")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|grant| {
                Some((
                    grant.get("tool")?.as_str()?.to_owned(),
                    grant.get("scope")?.as_str()?.to_owned(),
                ))
            })
            .collect())
    }

    async fn put_tool_key(&self, bot_id: &str, tool: &str, scope: &str) -> Result<(), HubFailure> {
        self.bearer_call(
            Method::PUT,
            &format!("bots/{bot_id}/tool-grants"),
            &[],
            Some(json!({ "tool": tool, "scope": scope })),
        )
        .await
        .map(drop)
    }

    async fn delete_tool_key(
        &self,
        bot_id: &str,
        tool: &str,
        scope: &str,
    ) -> Result<bool, HubFailure> {
        let removed = self
            .bearer_call(
                Method::DELETE,
                &format!("bots/{bot_id}/tool-grants"),
                &[],
                Some(json!({ "tool": tool, "scope": scope })),
            )
            .await?;
        Ok(removed.get("deleted").and_then(Value::as_bool) == Some(true))
    }

    async fn app_tool(
        &self,
        bot_id: &str,
        turn_id: &str,
        tool: &str,
        args: Value,
    ) -> Result<String, HubFailure> {
        self.bearer_call_within(
            Method::POST,
            &format!("bots/{bot_id}/turns/{turn_id}/app-tools/{tool}"),
            &[
                ("host_id", self.shared.host_id.clone()),
                (REPLY_OUTPUT_FIELD, "true".to_string()),
            ],
            Some(args),
            Some(APP_TOOL_TIMEOUT),
        )
        .await
        .map(|result| result.to_string())
    }

    async fn read(
        &self,
        path: &str,
        query: Vec<(&'static str, String)>,
    ) -> Result<Value, HubFailure> {
        self.bearer_call(Method::GET, path, &query, None).await
    }

    async fn write(
        &self,
        path: &str,
        query: Vec<(&'static str, String)>,
        body: Value,
    ) -> Result<Value, HubFailure> {
        self.bearer_call(Method::POST, path, &query, Some(body))
            .await
    }

    async fn put(
        &self,
        path: &str,
        query: Vec<(&'static str, String)>,
        body: Value,
    ) -> Result<Value, HubFailure> {
        self.bearer_call(Method::PUT, path, &query, Some(body))
            .await
    }

    async fn patch(
        &self,
        path: &str,
        query: Vec<(&'static str, String)>,
        body: Value,
    ) -> Result<Value, HubFailure> {
        self.bearer_call(Method::PATCH, path, &query, Some(body))
            .await
    }

    async fn delete(
        &self,
        path: &str,
        query: Vec<(&'static str, String)>,
    ) -> Result<Value, HubFailure> {
        self.bearer_call(Method::DELETE, path, &query, None).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    use flow_like_types::bot_turn::{TurnAudience, TurnHostKind, TurnStatus};
    use std::collections::VecDeque;

    type Recorded = Vec<(Method, String, Option<Value>)>;

    #[derive(Default)]
    struct FakeApi {
        answers: Mutex<VecDeque<(u16, Value)>>,
        requests: Mutex<Recorded>,
    }

    impl FakeApi {
        fn answering(answers: impl IntoIterator<Item = (u16, Value)>) -> Arc<Self> {
            Arc::new(Self {
                answers: Mutex::new(answers.into_iter().collect()),
                requests: Mutex::default(),
            })
        }

        fn requests(&self) -> Recorded {
            self.requests.lock().unwrap().clone()
        }
    }

    #[async_trait]
    impl DeviceApi for FakeApi {
        fn base_url(&self) -> &str {
            "https://hub.test/api/v1"
        }

        fn device_id(&self) -> &str {
            "dev1"
        }

        async fn call(
            &self,
            method: Method,
            path: &str,
            body: Option<&Value>,
        ) -> anyhow::Result<(u16, Vec<u8>)> {
            self.requests
                .lock()
                .unwrap()
                .push((method, path.to_owned(), body.cloned()));
            let (status, body) = self
                .answers
                .lock()
                .unwrap()
                .pop_front()
                .ok_or_else(|| anyhow::anyhow!("no scripted answer for {path}"))?;
            Ok((status, serde_json::to_vec(&body)?))
        }
    }

    fn turn(id: &str) -> BotTurn {
        BotTurn {
            id: id.into(),
            bot_id: "bot".into(),
            conversation_id: "conv".into(),
            trigger_message_id: "m1".into(),
            host_kind: TurnHostKind::Device,
            status: TurnStatus::Running,
            attempts: 1,
            host_id: Some("device:dev1".into()),
            lease_until: None,
            reply_message_id: None,
            error_code: None,
            hops: 0,
            discussion_hops: None,
            owner_id: "owner".into(),
            requester_id: None,
            requester_name: None,
            audience: TurnAudience::Owner,
            created_at: Utc::now().to_rfc3339(),
            updated_at: Utc::now().to_rfc3339(),
            batched: Vec::new(),
        }
    }

    fn grant(id: &str) -> Value {
        json!({
            "turn": turn(id),
            "host_id": "device:dev1",
            "conversation": { "id": "conv", "kind": "direct" },
            "bot": { "bot_id": "bot", "name": "Ada" },
            "models": { "model_id": "m", "completion": {} },
            "bot_token": { "token": "bot-1", "expires_at": 100 },
            "executor_token": { "token": "exec-1", "expires_at": 100 },
            "usage": { "operation_id": "op-1", "deadline_ms": 1 },
            "deadline": unix_now() + 600,
        })
    }

    fn hub(api: &Arc<FakeApi>) -> DeviceTurnHub {
        DeviceTurnHub::new(api.clone(), "device:dev1".into())
    }

    #[test]
    fn delivery_credentials_cannot_acquire_execution_tokens_or_usage() {
        let mut value = grant("bt_delivery");
        value["delivery_only"] = json!(true);
        let grant: DeviceTurnGrant = serde_json::from_value(value).unwrap();
        let creds = TurnCreds::new(&grant);
        assert!(creds.executor_token().is_none());
        assert!(creds.executor_expires_at().is_none());
        assert!(creds.usage_report().is_none());
        creds.refresh(&DeviceHeartbeatResponse {
            turn: grant.turn.clone(),
            bot_token: Some(DeviceToken {
                token: "refreshed-bot".into(),
                expires_at: 200,
            }),
            executor_token: Some(DeviceToken {
                token: "unexpected-executor".into(),
                expires_at: 200,
            }),
        });
        assert_eq!(creds.bot_token(), "refreshed-bot");
        assert!(creds.executor_token().is_none());
    }

    #[tokio::test]
    async fn a_poll_lists_turns_and_sets_the_next_poll_within_bounds() {
        let api = FakeApi::answering([(
            200,
            json!({ "bots": [], "turns": [turn("bt_1")], "next_poll_ms": 1 }),
        )]);
        let hub = hub(&api);
        let turns = hub.list().await.unwrap();
        assert_eq!(turns.len(), 1);
        assert_eq!(hub.next_poll(), Some(Duration::from_millis(MIN_POLL_MS)));
        let (method, path, body) = api.requests().remove(0);
        assert_eq!(
            (method, path.as_str()),
            (Method::POST, "/devices/dev1/bots/poll")
        );
        let body = body.unwrap();
        assert_eq!(body["host_id"], "device:dev1");
        let declared: Vec<&str> = body["capabilities"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .collect();
        assert_eq!(declared, DeviceHostRequest::known_capabilities());
        assert!(declared.contains(&"calendar") && declared.contains(&"location"));
    }

    #[test]
    fn an_idle_poll_stretches_only_while_the_doorbell_is_live() {
        use flow_like_types::device_bot::{BUSY_POLL_MS, IDLE_POLL_MS};
        assert_eq!(poll_interval_ms(IDLE_POLL_MS, true), 60_000);
        assert_eq!(poll_interval_ms(IDLE_POLL_MS, false), IDLE_POLL_MS);
        assert_eq!(poll_interval_ms(BUSY_POLL_MS, true), BUSY_POLL_MS);
        assert_eq!(poll_interval_ms(BUSY_POLL_MS, false), BUSY_POLL_MS);
    }

    /// The hub counts a device's bots offline 150 s after the last poll; the 300 s this stretch
    /// once used made them read offline half of the time.
    #[test]
    fn no_poll_interval_outlasts_the_hubs_presence_window() {
        use flow_like_types::device_bot::{BUSY_POLL_MS, IDLE_POLL_MS};
        for server_ms in [BUSY_POLL_MS, IDLE_POLL_MS, MAX_POLL_MS] {
            for live in [false, true] {
                assert!(poll_interval_ms(server_ms, live) <= MAX_POLL_MS);
            }
        }
    }

    #[tokio::test]
    async fn the_hub_polls_slowly_when_idle_and_the_doorbell_is_live() {
        let wake = Arc::new(crate::wake::DeviceWake::default());
        let idle = json!({ "bots": [], "turns": [], "next_poll_ms": flow_like_types::device_bot::IDLE_POLL_MS });
        let api = FakeApi::answering([(200, idle.clone()), (200, idle)]);
        let hub = DeviceTurnHub::woken(api, "device:dev1".into(), Some(wake.subscribe()));
        hub.list().await.unwrap();
        assert_eq!(
            hub.next_poll(),
            Some(Duration::from_millis(
                flow_like_types::device_bot::IDLE_POLL_MS
            ))
        );
        wake.set_live(true);
        assert_eq!(
            hub.next_poll(),
            Some(Duration::from_millis(PUSH_IDLE_POLL_MS))
        );
    }

    #[tokio::test]
    async fn a_claim_returns_the_bot_token_and_the_run_spec() {
        let api = FakeApi::answering([(200, grant("bt_1"))]);
        let claimed = hub(&api).claim_turn("bt_1", "device:dev1").await.unwrap();
        let session = claimed.session.unwrap();
        assert_eq!(session.token.as_deref(), Some("bot-1"));
        let spec = session
            .run
            .unwrap()
            .downcast::<DeviceRunSpec>()
            .ok()
            .unwrap();
        assert_eq!(spec.creds.executor_token().as_deref(), Some("exec-1"));
        let (_, path, body) = api.requests().remove(0);
        assert_eq!(path, "/devices/dev1/bots/turns/bt_1/claim");
        assert_eq!(body, Some(host_request("device:dev1")));
    }

    #[tokio::test]
    async fn a_heartbeat_replaces_the_tokens_the_turn_uses() {
        let api = FakeApi::answering([
            (200, grant("bt_1")),
            (
                200,
                json!({ "turn": turn("bt_1"), "bot_token": { "token": "bot-2", "expires_at": 900 } }),
            ),
        ]);
        let hub = hub(&api);
        let claimed = hub.claim_turn("bt_1", "device:dev1").await.unwrap();
        hub.heartbeat("bt_1", "device:dev1").await.unwrap();
        let creds = hub.creds_of("bt_1").unwrap();
        assert_eq!(creds.bot_token(), "bot-2");
        assert_eq!(creds.executor_token().as_deref(), Some("exec-1"));
        assert!(claimed.session.is_some());
    }

    #[tokio::test]
    async fn a_heartbeat_the_hub_accepted_keeps_the_lease_whatever_a_newer_hub_adds() {
        let mut newer = json!(turn("bt_1"));
        newer["status"] = json!("a_status_from_the_future");
        newer["priority"] = json!({ "level": 3 });
        let api = FakeApi::answering([
            (200, grant("bt_1")),
            (
                200,
                json!({
                    "turn": newer,
                    "bot_token": { "token": "bot-2", "expires_at": 900 },
                    "executor_token": "a token in a shape from the future",
                    "lease": { "renewed": true },
                }),
            ),
        ]);
        let hub = hub(&api);
        hub.claim_turn("bt_1", "device:dev1").await.unwrap();
        let held = hub.heartbeat("bt_1", "device:dev1").await.unwrap();
        assert_eq!(held.id, "bt_1");
        let creds = hub.creds_of("bt_1").unwrap();
        assert_eq!(creds.bot_token(), "bot-2");
        assert_eq!(creds.executor_token().as_deref(), Some("exec-1"));
    }

    #[tokio::test]
    async fn a_poll_from_a_newer_hub_lists_what_this_build_can_read() {
        let mut future_turn = json!(turn("bt_future"));
        future_turn["audience"] = json!("an_audience_from_the_future");
        let api = FakeApi::answering([(
            200,
            json!({
                "bots": [
                    { "id": "bot", "updated_at": "2026-12-03T09:00:00Z" },
                    { "id": "bot_future", "execution_mode": "microvm", "updated_at": "2026-12-03T09:00:00Z" },
                ],
                "turns": [turn("bt_1"), future_turn],
                "next_poll_ms": { "idle": 30000, "busy": 2000 },
                "a_field_from_the_future": true,
            }),
        )]);
        let hub = hub(&api);
        let turns = hub.list().await.unwrap();
        assert_eq!(turns.len(), 1);
        assert_eq!(turns[0].id, "bt_1");
        let bots: Vec<String> = hub.device_bots().into_iter().map(|bot| bot.id).collect();
        assert_eq!(bots, ["bot"]);
        assert_eq!(
            hub.next_poll(),
            Some(Duration::from_millis(
                flow_like_types::device_bot::IDLE_POLL_MS
            ))
        );
    }

    #[tokio::test]
    async fn a_reply_carries_the_envelope_the_failure_code_and_the_usage_report() {
        let api = FakeApi::answering([
            (200, grant("bt_1")),
            (
                200,
                json!({ "turn": turn("bt_1"), "message_id": "rf-1", "posted": true }),
            ),
        ]);
        let hub = hub(&api);
        hub.claim_turn("bt_1", "device:dev1").await.unwrap();
        let message = json!({
            "message_id": "rf-1",
            "kind": "message",
            "envelope": flow_like_types::inbox::plain_envelope(
                json!({ "text": "no", "error": { "code": "BOT_TURN_MODEL_ERROR" } })
            ),
        });
        hub.send("bot", "conv", message, "bt_1", "device:dev1")
            .await
            .unwrap();
        let (_, path, body) = api.requests().remove(1);
        assert_eq!(path, "/devices/dev1/bots/turns/bt_1/reply");
        let body = body.unwrap();
        assert_eq!(body["message_id"], "rf-1");
        assert_eq!(body["failure_code"], "BOT_TURN_MODEL_ERROR");
        assert_eq!(body["usage"]["operation_id"], "op-1");
        assert!(hub.creds_of("bt_1").is_none());
    }

    #[tokio::test]
    async fn a_reply_without_exactly_one_envelope_form_is_refused_before_any_request() {
        let api = FakeApi::answering([]);
        let plain = flow_like_types::inbox::plain_envelope(json!({ "text": "hi" }));
        for message in [
            json!({ "message_id": "re-1", "kind": "message" }),
            json!({ "message_id": "re-1", "kind": "message", "envelopes": [] }),
            json!({ "message_id": "re-1", "envelope": plain, "envelopes": { "owner": plain } }),
            json!({ "kind": "message", "envelope": plain }),
        ] {
            let failure = hub(&api)
                .send("bot", "conv", message.clone(), "bt_1", "device:dev1")
                .await
                .unwrap_err();
            assert!(failure.message.contains("conversation conv"), "{message}");
        }
        assert!(api.requests().is_empty());
    }

    #[tokio::test]
    async fn a_sealed_reply_carries_only_the_envelopes_and_the_failure_code() {
        let api = FakeApi::answering([
            (200, grant("bt_1")),
            (
                200,
                json!({ "turn": turn("bt_1"), "message_id": "rf-1", "posted": true }),
            ),
        ]);
        let hub = hub(&api);
        hub.claim_turn("bt_1", "device:dev1").await.unwrap();
        let sealed = json!({ "v": 1, "enc": "hpke-x25519-sha256-chacha20poly1305", "ct": "c2VhbGVk", "keys": [] });
        let message = json!({
            "message_id": "rf-1",
            "kind": "message",
            "envelopes": { "owner": sealed, "bot": sealed },
            "failure_code": "BOT_TURN_MODEL_ERROR",
        });
        hub.send("bot", "conv", message, "bt_1", "device:dev1")
            .await
            .unwrap();
        let body = api.requests().remove(1).2.unwrap();
        assert!(body.get("envelope").is_none(), "{body}");
        assert_eq!(body["envelopes"]["owner"], sealed);
        assert_eq!(body["envelopes"]["bot"], sealed);
        assert_eq!(body["failure_code"], "BOT_TURN_MODEL_ERROR");
        let request: DeviceReplyRequest = serde_json::from_value(body).unwrap();
        assert!(request.envelope.is_null());
    }

    #[tokio::test]
    async fn a_held_turn_lends_its_bot_token_for_that_bot_and_conversation_only() {
        let api = FakeApi::answering([(200, grant("bt_1"))]);
        let hub = hub(&api);
        assert!(hub.as_bot_in("bot", "conv").is_none());
        hub.claim_turn("bt_1", "device:dev1").await.unwrap();
        let lent = hub.as_bot_in("bot", "conv").unwrap();
        assert_eq!(lent.bearer.unwrap().bot_token(), "bot-1");
        assert!(hub.as_bot_in("bot", "other").is_none());
        assert!(hub.as_bot_in("other", "conv").is_none());
    }

    #[tokio::test]
    async fn release_retries_and_abandon_fails_the_turn() {
        let api = FakeApi::answering([
            (200, json!({ "turn": turn("bt_1") })),
            (200, json!({ "turn": turn("bt_2") })),
        ]);
        let hub = hub(&api);
        hub.release("bt_1", "device:dev1", "BOT_TURN_FAILED")
            .await
            .unwrap();
        hub.abandon("bt_2", "device:dev1", "BOT_ENCRYPTED")
            .await
            .unwrap();
        let requests = api.requests();
        assert_eq!(requests[0].2.as_ref().unwrap()["retry"], true);
        assert_eq!(requests[1].2.as_ref().unwrap()["retry"], false);
        assert_eq!(
            requests[1].2.as_ref().unwrap()["error_code"],
            "BOT_ENCRYPTED"
        );
    }

    #[tokio::test]
    async fn release_reports_whether_the_hub_queued_the_turn_again() {
        let api = FakeApi::answering([
            (200, json!({ "turn": turn("bt_1"), "requeued": false })),
            (200, json!({ "turn": turn("bt_2"), "requeued": true })),
            (200, json!({ "turn": turn("bt_3") })),
        ]);
        let hub = hub(&api);
        assert!(
            !hub.release("bt_1", "device:dev1", "BOT_TURN_FAILED")
                .await
                .unwrap()
        );
        assert!(
            hub.release("bt_2", "device:dev1", "BOT_TURN_FAILED")
                .await
                .unwrap()
        );
        assert!(
            hub.release("bt_3", "device:dev1", "BOT_TURN_FAILED")
                .await
                .unwrap()
        );
    }

    #[test]
    fn the_session_lapses_once_the_bot_token_has_expired_unrenewed() {
        let mut value = grant("bt_1");
        value["bot_token"] = json!({ "token": "bot-1", "expires_at": unix_now() + 300 });
        let grant: DeviceTurnGrant = serde_json::from_value(value).unwrap();
        let creds = TurnCreds::new(&grant);
        assert!(!creds.session_lapsed());
        creds.refresh(&DeviceHeartbeatResponse {
            turn: grant.turn.clone(),
            bot_token: Some(DeviceToken {
                token: "stale".into(),
                expires_at: unix_now() - 1,
            }),
            executor_token: None,
        });
        assert!(creds.session_lapsed());
    }

    #[tokio::test]
    async fn every_call_that_ends_a_turn_echoes_the_usage_operation() {
        let ended = || json!({ "turn": turn("bt_1") });
        let card: flow_like_types::bot_message::ApprovalRequest = serde_json::from_value(json!({
            "id": "a1", "turn_id": "bt_1", "tool": "file_save", "summary": "s",
            "scope": "", "args_hash": "h",
        }))
        .unwrap();
        let plain = flow_like_types::inbox::plain_envelope(json!({ "text": "hi" }));
        let reply = json!({ "message_id": "re-1", "kind": "message", "envelope": plain });
        for (tail, end) in [("reply", 0), ("silent", 1), ("park", 2), ("release", 3)] {
            let api = FakeApi::answering([
                (200, grant("bt_1")),
                (
                    200,
                    if end == 0 {
                        json!({ "turn": turn("bt_1"), "message_id": "re-1", "posted": true })
                    } else {
                        ended()
                    },
                ),
            ]);
            let hub = hub(&api);
            hub.claim_turn("bt_1", "device:dev1").await.unwrap();
            match end {
                0 => {
                    hub.send("bot", "conv", reply.clone(), "bt_1", "device:dev1")
                        .await
                }
                1 => hub.silent("bt_1", "device:dev1").await,
                2 => hub.park("bt_1", "device:dev1", &card).await,
                _ => hub
                    .release("bt_1", "device:dev1", "BOT_TURN_FAILED")
                    .await
                    .map(|_| ()),
            }
            .unwrap();
            let (_, path, body) = api.requests().remove(1);
            assert_eq!(path, format!("/devices/dev1/bots/turns/bt_1/{tail}"));
            assert_eq!(body.unwrap()["usage"]["operation_id"], "op-1", "{tail}");
        }
    }

    #[tokio::test]
    async fn participant_wait_uses_device_auth_and_releases_usage_only_when_parked() {
        for (status, expected) in [
            ("parked", WaitOutcome::Parked),
            ("already_answered", WaitOutcome::AlreadyAnswered),
            ("unavailable", WaitOutcome::Unavailable),
            ("superseded", WaitOutcome::Superseded),
        ] {
            let api =
                FakeApi::answering([(200, grant("bt_1")), (200, json!({ "status": status }))]);
            let hub = hub(&api);
            hub.claim_turn("bt_1", "device:dev1").await.unwrap();
            assert_eq!(
                hub.wait_for("bt_1", "device:dev1", "peer").await.unwrap(),
                expected
            );
            let (_, path, body) = api.requests().remove(1);
            assert_eq!(path, "/devices/dev1/bots/turns/bt_1/wait");
            let body = body.unwrap();
            assert_eq!(body["participant_id"], "peer");
            assert_eq!(body["usage"]["operation_id"], "op-1");
            assert_eq!(
                hub.usage_of("bt_1").is_none(),
                expected == WaitOutcome::Parked
            );
        }
    }

    #[tokio::test]
    async fn heartbeats_report_the_token_expiries() {
        let api =
            FakeApi::answering([(200, grant("bt_1")), (200, json!({ "turn": turn("bt_1") }))]);
        let hub = hub(&api);
        hub.claim_turn("bt_1", "device:dev1").await.unwrap();
        hub.heartbeat("bt_1", "device:dev1").await.unwrap();
        let body = api.requests().remove(1).2.unwrap();
        assert_eq!(body["bot_token_expires_at"], 100);
        assert_eq!(body["executor_token_expires_at"], 100);
    }

    #[tokio::test]
    async fn recovery_uses_device_identity_and_includes_the_claim_fence() {
        let checkpoint = flow_like_types::bot_turn::BotRunCheckpoint {
            revision: 1,
            started_at_ms: 1000,
            deadline_at_ms: 31_000,
            state: json!({"phase":"ready"}),
        };
        let api = FakeApi::answering([
            (200, json!({"checkpoint": checkpoint})),
            (200, json!({"ok":true})),
        ]);
        let hub = hub(&api);
        assert_eq!(
            hub.checkpoint_load("bot", "bt_1", "device:dev1", 2)
                .await
                .unwrap(),
            Some(checkpoint.clone())
        );
        hub.checkpoint_save("bot", "bt_1", "device:dev1", 2, &checkpoint)
            .await
            .unwrap();
        let requests = api.requests();
        assert_eq!(requests[0].0, Method::GET);
        assert_eq!(
            requests[0].1,
            "/devices/dev1/bots/turns/bt_1/checkpoint?host_id=device%3Adev1&attempt=2"
        );
        assert_eq!(requests[1].0, Method::PUT);
        assert_eq!(requests[1].1, "/devices/dev1/bots/turns/bt_1/checkpoint");
        assert_eq!(
            requests[1].2.as_ref().unwrap(),
            &json!({"host_id":"device:dev1","attempt":2,"checkpoint":checkpoint})
        );
    }

    #[tokio::test]
    async fn monitor_baselines_use_the_current_device_claim_and_cap_the_result() {
        let api = FakeApi::answering([(
            200,
            json!({"checkpoint":null,"monitor_result":"🙂".repeat(5_000)}),
        )]);
        let result = hub(&api)
            .previous_monitor_result("bot", "bt_1", "device:dev1", 2)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(result.chars().count(), 4_000);
        let requests = api.requests();
        assert_eq!(requests[0].0, Method::GET);
        assert_eq!(
            requests[0].1,
            "/devices/dev1/bots/turns/bt_1/checkpoint?host_id=device%3Adev1&attempt=2&monitor_baseline=true"
        );
        assert!(requests[0].2.is_none());
    }

    #[tokio::test]
    async fn a_lost_lease_is_recognised_from_the_hubs_error() {
        let api = FakeApi::answering([(
            409,
            json!({ "error": { "code": CODE_LEASE_LOST_CODE, "message": "taken" } }),
        )]);
        let failure = hub(&api)
            .heartbeat("bt_1", "device:dev1")
            .await
            .unwrap_err();
        assert!(failure.lease_lost());
    }

    #[tokio::test]
    async fn reads_as_the_bot_need_a_claimed_turn() {
        let api = FakeApi::answering([]);
        let failure = hub(&api).entries("bot", "conv").await.unwrap_err();
        assert!(failure.signed_out());
    }

    const CODE_LEASE_LOST_CODE: &str = flow_like_bot_host::hub::CODE_LEASE_LOST;
}
