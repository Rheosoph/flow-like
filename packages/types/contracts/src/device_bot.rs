//! Device-hosted bots: what a managed device exchanges with the hub to answer the turns of the
//! bots bound to it (`Bot.location = device`, `Bot.deviceId = <device>`). Every call is a POST
//! to `/devices/{id}/bots/...` authenticated with the device's own DPoP session; the lifecycle
//! mirrors the desktop host's (poll, claim with a lease, heartbeat, then reply, stay silent,
//! park for an approval or release). The grant of a claim carries everything the device needs
//! to run the turn without a user sign-in: tokens bound to the turn, the bot's run spec and the
//! hub-resolved models.

use crate::{
    bot::{BotCapability, BotExecutionMode, BotModelPolicy, BotSystemKind},
    bot_connector::{ConnectorKind, ConnectorRule},
    bot_message::ApprovalRequest,
    bot_skill::SkillIndexEntry,
    bot_turn::{BotTurn, TurnAudience},
    data_classification::DataSensitivity,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

/// The longest a device waits between polls, so its bots stay online (150 s window).
pub const MAX_POLL_MS: u64 = 60_000;
/// The poll rhythm while queued turns wait for this device.
pub const BUSY_POLL_MS: u64 = 2_000;
/// The poll rhythm while nothing waits.
pub const IDLE_POLL_MS: u64 = 30_000;
/// Tokens of a grant or heartbeat with less than this many seconds left are replaced by fresh ones.
pub const TOKEN_REFRESH_SECS: i64 = 300;
/// The most bytes a reply request body may carry: one sealed envelope for every member of the
/// largest conversation.
pub const MAX_REPLY_BYTES: usize =
    crate::inbox::MAX_CONVERSATION_MEMBERS * (crate::inbox::MAX_ENVELOPE_BYTES + 1024) + 64 * 1024;
/// Lifetime of tokens a heartbeat issues, seconds; the lease, not the token, bounds the turn.
pub const REFRESHED_TOKEN_SECS: i64 = 900;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceHostRequest {
    /// Names this host in the turn's lease. 1 to 128 characters without spaces; one per agent boot.
    pub host_id: String,
    /// Modes this host can execute. An older host that omits this runs native bots only.
    #[serde(default)]
    pub execution_modes: Vec<BotExecutionMode>,
    /// Docker readiness measured by the agent, never inferred from its version.
    #[serde(default)]
    pub docker: Option<DeviceDockerSupport>,
    /// Bots whose runtime is ready. Omitted by older hosts, which report every compatible bot.
    #[serde(default)]
    pub ready_bot_ids: Option<Vec<String>>,
    /// Ids of the capabilities this host can run, so the hub never answers with one it cannot
    /// read. A host that sends them also skips what it cannot read in an answer; hosts up to
    /// agent 0.1.17 omit them, know [`UNDECLARED_HOST_CAPABILITIES`] and fail a whole answer
    /// on any value they do not know.
    #[serde(default)]
    pub capabilities: Option<Vec<String>>,
}

/// Everything agent 0.1.17 can read, the last agent that does not declare its capabilities.
/// Frozen: a capability added later is never sent to a host that did not name it.
pub const UNDECLARED_HOST_CAPABILITIES: [BotCapability; 27] = [
    BotCapability::Internet,
    BotCapability::WebRequests,
    BotCapability::ProfileApps,
    BotCapability::SelectedApps,
    BotCapability::CodeExecution,
    BotCapability::ComputerUse,
    BotCapability::BrowserUse,
    BotCapability::Email,
    BotCapability::PushNotifications,
    BotCapability::Scheduling,
    BotCapability::Storage,
    BotCapability::DataStudio,
    BotCapability::Memory,
    BotCapability::Documents,
    BotCapability::Barcodes,
    BotCapability::DataConnections,
    BotCapability::Knowledge,
    BotCapability::Connectors,
    BotCapability::Channels,
    BotCapability::Skills,
    BotCapability::ImageGeneration,
    BotCapability::Delegation,
    BotCapability::CommandLine,
    BotCapability::Encryption,
    BotCapability::Webhook,
    BotCapability::UserContext,
    BotCapability::Flowpilot,
];

impl DeviceHostRequest {
    pub fn supports(&self, mode: BotExecutionMode) -> bool {
        if self.execution_modes.is_empty() {
            mode == BotExecutionMode::Native
        } else {
            self.execution_modes.contains(&mode)
        }
    }

    pub fn runs(&self, capability: BotCapability) -> bool {
        match &self.capabilities {
            Some(known) => known.iter().any(|id| id == capability.as_str()),
            None => UNDECLARED_HOST_CAPABILITIES.contains(&capability),
        }
    }

    /// Whether the host can be sent a connector of `kind`. A host that declares its capabilities
    /// skips the rules it cannot read; an older one fails the whole grant on a kind it does not
    /// know. A new kind does not compile here until it is decided for those older hosts.
    fn reads(&self, kind: Option<ConnectorKind>) -> bool {
        match kind {
            None | Some(ConnectorKind::Oauth | ConnectorKind::Mcp) => true,
            Some(ConnectorKind::Caldav) => self.capabilities.is_some(),
        }
    }

    /// What this build of the agent declares in its poll and claim requests.
    pub fn known_capabilities() -> Vec<&'static str> {
        BotCapability::ALL
            .iter()
            .map(|capability| capability.as_str())
            .collect()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceDockerSupport {
    pub installed: bool,
    pub available: bool,
    #[serde(default)]
    pub reason: Option<String>,
}

/// `POST /devices/{id}/bots/poll`: reports presence for the device's bots and lists its work.
pub type DevicePollRequest = DeviceHostRequest;

/// Drops capability ids this agent doesn't know. Agents lag the hub; failing the whole poll on
/// a newer capability would stall every bot on the device, while a dropped one only withholds tools.
fn known_capabilities<'de, D>(deserializer: D) -> Result<Vec<BotCapability>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(Vec::<String>::deserialize(deserializer)?
        .iter()
        .filter_map(|id| BotCapability::parse(id))
        .collect())
}

/// Reads a list entry by entry and leaves out the entries this build cannot read. The hub is
/// newer than the agents it answers: an entry with a field or value from the future costs that
/// entry, never the rest of the answer.
fn readable<'de, D, T>(deserializer: D) -> Result<Vec<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::de::DeserializeOwned,
{
    Ok(Option::<Vec<Value>>::deserialize(deserializer)?
        .unwrap_or_default()
        .into_iter()
        .filter_map(|entry| serde_json::from_value(entry).ok())
        .collect())
}

fn idle_poll_ms() -> u64 {
    IDLE_POLL_MS
}

/// A poll rhythm this build cannot read is the idle one.
fn poll_ms<'de, D>(deserializer: D) -> Result<u64, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(Value::deserialize(deserializer)?
        .as_u64()
        .unwrap_or(IDLE_POLL_MS))
}

/// A bot bound to the polling device.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceBotInfo {
    pub id: String,
    #[serde(default)]
    pub execution_mode: BotExecutionMode,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default, deserialize_with = "known_capabilities")]
    pub capabilities: Vec<BotCapability>,
    /// RFC 3339; changes whenever the bot's settings change.
    pub updated_at: String,
}

impl DeviceBotInfo {
    /// The bot as `host` can read it.
    pub fn for_host(mut self, host: &DeviceHostRequest) -> Self {
        self.capabilities
            .retain(|capability| host.runs(*capability));
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DevicePollResponse {
    /// All live bots bound to this device; only compatible, ready bots are reported online.
    /// A bot this build cannot read is left out, so the device does not host it.
    #[serde(default, deserialize_with = "readable")]
    pub bots: Vec<DeviceBotInfo>,
    /// Queued turns of those bots, oldest first (one per bot and conversation, `batched` set).
    /// A turn this build cannot read is left out and stays queued.
    #[serde(default, deserialize_with = "readable")]
    pub turns: Vec<BotTurn>,
    /// Milliseconds until the next poll: short while turns wait, at most [`MAX_POLL_MS`].
    #[serde(default = "idle_poll_ms", deserialize_with = "poll_ms")]
    pub next_poll_ms: u64,
}

impl DevicePollResponse {
    /// The ids of the bots and turns in the hub's `answer` that reading it left out, for the
    /// host's log.
    pub fn unread(&self, answer: &Value) -> Vec<String> {
        let listed = |field: &str| {
            answer
                .get(field)
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .map(|entry| entry.get("id").and_then(Value::as_str).unwrap_or("?"))
        };
        listed("bots")
            .filter(|id| !self.bots.iter().any(|bot| bot.id == *id))
            .chain(listed("turns").filter(|id| !self.turns.iter().any(|turn| turn.id == *id)))
            .map(|id| id.chars().take(64).collect())
            .collect()
    }
}

/// `POST /devices/{id}/bots/turns/{turn}/claim`.
pub type DeviceClaimRequest = DeviceHostRequest;

/// A credential bound to the turn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceToken {
    pub token: String,
    /// Unix seconds.
    pub expires_at: i64,
}

/// The metered model allowance reserved for the turn; echo `operation_id` in the call that ends it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceUsageGrant {
    pub operation_id: String,
    /// Unix milliseconds; the reservation lapses then.
    pub deadline_ms: i64,
}

/// What the device reports of the model usage when it ends the turn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceUsageReport {
    pub operation_id: String,
    /// Wall-clock milliseconds the model-driven part of the turn ran.
    pub elapsed_ms: i64,
}

/// The fields of the core `BotRunContext` that come from the hub, in contract types.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceBotSpec {
    pub bot_id: String,
    /// Required by the owner. A host must never fall back to native execution.
    #[serde(default)]
    pub execution_mode: BotExecutionMode,
    #[serde(default)]
    pub system: Option<BotSystemKind>,
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub instructions: Option<String>,
    #[serde(default, deserialize_with = "known_capabilities")]
    pub capabilities: Vec<BotCapability>,
    #[serde(default)]
    pub classification: DataSensitivity,
    #[serde(default)]
    pub selected_app_ids: BTreeSet<String>,
    #[serde(default)]
    pub profile_app_ids: BTreeSet<String>,
    /// The bot's workspace app, made on the first claim.
    #[serde(default)]
    pub workspace_app_id: Option<String>,
    #[serde(default)]
    pub embedding_model: Option<String>,
    #[serde(default)]
    pub stt_model: Option<String>,
    #[serde(default)]
    pub tts_model: Option<String>,
    #[serde(default)]
    pub image_model: Option<String>,
    #[serde(default)]
    pub vision_model: Option<String>,
    #[serde(default)]
    pub subtask_model: Option<String>,
    /// A skill this build cannot read is left out.
    #[serde(default, deserialize_with = "readable")]
    pub skills: Vec<SkillIndexEntry>,
    /// A connector this build cannot read is left out; the run refuses calls to it.
    #[serde(default, deserialize_with = "readable")]
    pub connectors: Vec<ConnectorRule>,
    #[serde(default)]
    pub model_policy: BotModelPolicy,
}

impl DeviceBotSpec {
    /// The spec as `host` can read it: without the capabilities it cannot run and the
    /// connectors it would fail on.
    pub fn for_host(mut self, host: &DeviceHostRequest) -> Self {
        self.capabilities
            .retain(|capability| host.runs(*capability));
        self.connectors.retain(|rule| host.reads(rule.kind));
        self
    }
}

/// Who woke the turn. `addressed` and `reactions` come from reading the conversation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceRequester {
    pub requester_id: String,
    #[serde(default)]
    pub requester_name: Option<String>,
    pub owner_id: String,
    #[serde(default)]
    pub owner_name: Option<String>,
    pub audience: TurnAudience,
    /// The room's title, when the turn runs in a group.
    #[serde(default)]
    pub room: Option<String>,
}

/// The models the hub resolved for the turn, exactly as for a server turn (hosted or
/// customer-provider Bits only). Each Bit is the serialized core `Bit`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeviceModels {
    /// The id of the selected completion model.
    pub model_id: String,
    pub completion: Value,
    /// The bot's fallback Bits that run here, in order.
    #[serde(default)]
    pub fallbacks: Vec<Value>,
    /// The embedding Bit the bot's memory uses, when it remembers.
    #[serde(default)]
    pub embedding: Option<Value>,
    #[serde(default)]
    pub embedding_model_id: Option<String>,
    /// The hosted image generation Bit behind the bot's `image_generate`, when it has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<Value>,
    /// The hosted System One Bit used for the bot's response decisions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision: Option<Value>,
    /// The hosted vision Bit that reads a turn's images when the completion model cannot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vision: Option<Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceConversation {
    pub id: String,
    /// `direct` or `group`.
    pub kind: String,
    #[serde(default)]
    pub title: Option<String>,
}

/// A claim's result: the turn is the device's until `turn.lease_until`, kept by heartbeats.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeviceTurnGrant {
    /// Only publish the already-finished checkpoint. Models are unused, and no model or tool
    /// execution is permitted; a missing completed checkpoint fails the grant.
    #[serde(default)]
    pub delivery_only: bool,
    /// The claimed turn with `batched` and `requester_name`.
    pub turn: BotTurn,
    pub host_id: String,
    pub conversation: DeviceConversation,
    pub bot: DeviceBotSpec,
    #[serde(default)]
    pub requester: Option<DeviceRequester>,
    /// Empty when `delivery_only` is set.
    pub models: DeviceModels,
    /// Acts as the bot for this turn (inbox reads, secrets, grants, memory, workspace presign,
    /// notify).
    pub bot_token: DeviceToken,
    /// The owner-paid token for hosted model calls and app callbacks, bound to the bot, the
    /// conversation, the turn and the workspace app.
    #[serde(default)]
    pub executor_token: Option<DeviceToken>,
    #[serde(default)]
    pub usage: Option<DeviceUsageGrant>,
    /// Unix seconds; neither token outlives the turn's deadline.
    pub deadline: i64,
}

/// `POST …/turns/{turn}/heartbeat`: keeps the lease and reports when the tokens in hand expire,
/// so the hub can replace the ones that are about to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceHeartbeatRequest {
    pub host_id: String,
    /// Unix seconds, from the grant or the last refresh.
    #[serde(default)]
    pub bot_token_expires_at: Option<i64>,
    #[serde(default)]
    pub executor_token_expires_at: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceHeartbeatResponse {
    pub turn: BotTurn,
    /// Set when the bot token has less than [`TOKEN_REFRESH_SECS`] left.
    #[serde(default)]
    pub bot_token: Option<DeviceToken>,
    /// Set when the executor token has less than [`TOKEN_REFRESH_SECS`] left.
    #[serde(default)]
    pub executor_token: Option<DeviceToken>,
}

/// `POST …/turns/{turn}/reply`: the bot's answer, or its failure report, and the turn's
/// completion, in one step. `message_id` is `reply_message_id(bot, trigger)`, or
/// `failure_message_id(bot, trigger)` together with `failure_code`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeviceReplyRequest {
    pub host_id: String,
    pub message_id: String,
    /// `{ v: 1, enc: "none", body }` as `POST /inbox/conversations/{id}/entries` takes it; null
    /// in an end-to-end encrypted conversation.
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub envelope: Value,
    /// An end-to-end encrypted conversation's reply: one sealed envelope per member, by member id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub envelopes: Option<BTreeMap<String, Value>>,
    #[serde(default)]
    pub failure_code: Option<String>,
    #[serde(default)]
    pub usage: Option<DeviceUsageReport>,
}

/// A reply's result: the first copy on a repeat.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeviceReplyResponse {
    pub turn: BotTurn,
    pub message_id: String,
    /// Whether this call posted the reply (`false`: it was already posted).
    pub posted: bool,
}

/// `POST …/turns/{turn}/silent`: the bot read along and stays quiet.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceSilentRequest {
    pub host_id: String,
    #[serde(default)]
    pub usage: Option<DeviceUsageReport>,
}

/// `POST …/turns/{turn}/wait`: defer until one room participant speaks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceWaitRequest {
    pub host_id: String,
    pub participant_id: String,
    #[serde(default)]
    pub usage: Option<DeviceUsageReport>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceWaitResponse {
    /// `parked`, `already_answered`, `unavailable`, or `superseded` by a new topic.
    pub status: String,
}

/// `POST …/turns/{turn}/park`: the turn needs its owner's approval and sleeps until answered.
/// Exactly one of `approval` (posted by the hub in a plain chat) and `sealed` (the owner's
/// end-to-end encrypted chat) is set.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceParkRequest {
    pub host_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval: Option<ApprovalRequest>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sealed: Option<crate::tool_grant::SealedApprovalCard>,
    #[serde(default)]
    pub usage: Option<DeviceUsageReport>,
}

/// `POST …/turns/{turn}/release`: the device gives the turn up. `retry` queues it again with a
/// backoff; otherwise it ends `FAILED` with `error_code` and posts nothing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceReleaseRequest {
    pub host_id: String,
    pub error_code: String,
    #[serde(default)]
    pub retry: bool,
    #[serde(default)]
    pub usage: Option<DeviceUsageReport>,
}

/// The turn after silent, park or release.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceTurnState {
    pub turn: BotTurn,
}

/// `POST /devices/{id}/bots/hosts/forget`: the device shuts down; its bots stop reading online.
pub type DeviceForgetRequest = DeviceHostRequest;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceForgetResponse {
    pub removed: u64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn optional_fields_may_be_absent_on_the_wire() {
        let reply: DeviceReplyRequest = serde_json::from_value(serde_json::json!({
            "host_id": "device:1",
            "message_id": "re-1",
            "envelope": { "v": 1, "enc": "none", "body": { "text": "hi" } }
        }))
        .unwrap();
        assert!(reply.failure_code.is_none() && reply.usage.is_none());
        let poll: DevicePollResponse =
            serde_json::from_value(serde_json::json!({ "next_poll_ms": 2000 })).unwrap();
        assert!(poll.bots.is_empty() && poll.turns.is_empty());
        let release: DeviceReleaseRequest = serde_json::from_value(
            serde_json::json!({ "host_id": "d", "error_code": "BOT_TURN_FAILED" }),
        )
        .unwrap();
        assert!(!release.retry);
    }

    #[test]
    fn execution_modes_are_explicit_and_older_hosts_are_native_only() {
        let old: DeviceClaimRequest =
            serde_json::from_value(serde_json::json!({"host_id":"old"})).unwrap();
        assert!(old.supports(BotExecutionMode::Native));
        assert!(!old.supports(BotExecutionMode::Docker));
        let isolated: DeviceClaimRequest = serde_json::from_value(serde_json::json!({
            "host_id":"container", "execution_modes":["docker"]
        }))
        .unwrap();
        assert!(isolated.supports(BotExecutionMode::Docker));
        assert!(!isolated.supports(BotExecutionMode::Native));
        assert!(
            serde_json::from_value::<DeviceClaimRequest>(serde_json::json!({
                "host_id":"future", "execution_modes":["unknown"]
            }))
            .is_err()
        );
    }

    #[test]
    fn capabilities_newer_than_the_agent_are_dropped_not_fatal() {
        let poll: DevicePollResponse = serde_json::from_value(serde_json::json!({
            "next_poll_ms": 30000,
            "bots": [{
                "id": "bot_1",
                "capabilities": ["memory", "capability_from_the_future", "email"],
                "updated_at": "2026-11-28T06:52:42Z"
            }]
        }))
        .unwrap();
        assert_eq!(
            poll.bots[0].capabilities,
            vec![BotCapability::Memory, BotCapability::Email]
        );
        let spec: DeviceBotSpec = serde_json::from_value(serde_json::json!({
            "bot_id": "bot_1",
            "name": "Communi",
            "capabilities": ["capability_from_the_future", "scheduling"]
        }))
        .unwrap();
        assert_eq!(spec.capabilities, vec![BotCapability::Scheduling]);
    }

    #[test]
    fn a_host_is_sent_only_the_capabilities_it_can_read() {
        let host = |body: Value| serde_json::from_value::<DeviceHostRequest>(body).unwrap();
        let undeclared = host(serde_json::json!({"host_id": "agent-0.1.17"}));
        let partial = host(serde_json::json!({
            "host_id": "agent", "capabilities": ["memory", "capability_from_the_future"]
        }));
        let current = host(serde_json::json!({
            "host_id": "agent", "capabilities": DeviceHostRequest::known_capabilities()
        }));
        assert!(BotCapability::ALL.iter().all(|all| current.runs(*all)));

        let info = DeviceBotInfo {
            id: "bot_1".into(),
            execution_mode: BotExecutionMode::Native,
            name: None,
            capabilities: vec![
                BotCapability::Memory,
                BotCapability::Calendar,
                BotCapability::Location,
                BotCapability::Email,
            ],
            updated_at: "2026-12-03T09:00:00Z".into(),
        };
        assert_eq!(
            info.clone().for_host(&undeclared).capabilities,
            vec![BotCapability::Memory, BotCapability::Email]
        );
        assert_eq!(
            info.clone().for_host(&partial).capabilities,
            vec![BotCapability::Memory]
        );
        assert_eq!(info.clone().for_host(&current), info);

        let mut spec: DeviceBotSpec = serde_json::from_value(serde_json::json!({
            "bot_id": "bot_1",
            "name": "Communi",
            "capabilities": ["calendar", "connectors", "scheduling"]
        }))
        .unwrap();
        let rule = |id: &str, kind| ConnectorRule {
            id: id.into(),
            kind: Some(kind),
            ..ConnectorRule::default()
        };
        spec.connectors = vec![
            rule("icloud", ConnectorKind::Caldav),
            rule("docs", ConnectorKind::Mcp),
        ];
        let legacy = spec.clone().for_host(&undeclared);
        assert_eq!(
            legacy.capabilities,
            vec![BotCapability::Connectors, BotCapability::Scheduling]
        );
        assert_eq!(legacy.connectors, vec![rule("docs", ConnectorKind::Mcp)]);
        assert_eq!(spec.clone().for_host(&current), spec);
    }

    #[test]
    fn a_host_that_declares_nothing_never_gets_what_came_after_agent_0_1_17() {
        let undeclared: DeviceHostRequest =
            serde_json::from_value(serde_json::json!({"host_id": "agent-0.1.17"})).unwrap();
        for capability in BotCapability::ALL {
            assert_eq!(
                undeclared.runs(capability),
                UNDECLARED_HOST_CAPABILITIES.contains(&capability)
            );
        }
        assert!(!undeclared.runs(BotCapability::Calendar));
        assert!(!undeclared.runs(BotCapability::Location));
        let frozen: BTreeSet<&str> = UNDECLARED_HOST_CAPABILITIES
            .iter()
            .map(|capability| capability.as_str())
            .collect();
        assert_eq!(frozen.len(), 27, "the set agent 0.1.17 reads never changes");
        assert!(undeclared.reads(Some(ConnectorKind::Mcp)) && undeclared.reads(None));
        assert!(!undeclared.reads(Some(ConnectorKind::Caldav)));
    }

    #[test]
    fn an_answer_from_a_newer_hub_costs_only_the_entries_this_build_cannot_read() {
        let turn = |id: &str, audience: &str| {
            serde_json::json!({
                "id": id, "bot_id": "bot_ok", "conversation_id": "c", "trigger_message_id": "m",
                "host_kind": "device", "status": "queued", "attempts": 0, "hops": 0,
                "audience": audience,
                "created_at": "2026-12-03T09:00:00Z", "updated_at": "2026-12-03T09:00:00Z"
            })
        };
        let answer = serde_json::json!({
            "bots": [
                { "id": "bot_ok", "capabilities": ["memory"], "updated_at": "2026-12-03T09:00:00Z" },
                { "id": "bot_future_mode", "execution_mode": "microvm", "updated_at": "2026-12-03T09:00:00Z" },
                { "id": "bot_new_field", "execution_mode": "docker", "isolation": { "level": 3 },
                  "updated_at": "2026-12-03T09:00:00Z" },
                "not a bot"
            ],
            "turns": [turn("bt_ok", "owner"), turn("bt_future_audience", "team")],
            "a_field_from_the_future": { "any": ["shape"] }
        });
        let poll = DevicePollResponse::deserialize(&answer).unwrap();
        let ids: Vec<&str> = poll.bots.iter().map(|bot| bot.id.as_str()).collect();
        assert_eq!(ids, ["bot_ok", "bot_new_field"]);
        assert_eq!(poll.turns.len(), 1);
        assert_eq!(poll.turns[0].id, "bt_ok");
        assert_eq!(poll.next_poll_ms, IDLE_POLL_MS);
        assert_eq!(
            poll.unread(&answer),
            ["bot_future_mode", "?", "bt_future_audience"]
        );
        let empty = DevicePollResponse::deserialize(&serde_json::json!({
            "bots": null, "turns": null, "next_poll_ms": { "idle": 30000 }
        }))
        .unwrap();
        assert!(empty.bots.is_empty() && empty.unread(&serde_json::json!({})).is_empty());
        assert_eq!(empty.next_poll_ms, IDLE_POLL_MS);
    }

    #[test]
    fn a_grant_keeps_what_it_can_read_and_fails_on_what_it_must_not_guess() {
        let rule = |id: &str, kind| ConnectorRule {
            id: id.into(),
            kind: Some(kind),
            ..ConnectorRule::default()
        };
        let mut future_connector = serde_json::to_value(rule("mail", ConnectorKind::Mcp)).unwrap();
        future_connector["kind"] = "imap".into();
        let spec = |mode: &str| {
            serde_json::from_value::<DeviceBotSpec>(serde_json::json!({
                "bot_id": "bot_1",
                "name": "Communi",
                "execution_mode": mode,
                "capabilities": ["capability_from_the_future", "connectors"],
                "connectors": [future_connector, rule("docs", ConnectorKind::Mcp)],
                "skills": [
                    { "name": "triage", "description": "Sort the inbox" },
                    { "name": 7 }
                ],
                "a_field_from_the_future": true
            }))
        };
        let read = spec("docker").unwrap();
        assert_eq!(read.capabilities, vec![BotCapability::Connectors]);
        assert_eq!(read.connectors, vec![rule("docs", ConnectorKind::Mcp)]);
        assert_eq!(read.skills.len(), 1);
        assert!(
            spec("microvm").is_err(),
            "an isolation the owner required is never replaced by a default"
        );
    }

    #[test]
    fn polling_never_outlasts_the_presence_window() {
        const {
            assert!(
                MAX_POLL_MS <= 60_000 && IDLE_POLL_MS <= MAX_POLL_MS && BUSY_POLL_MS < IDLE_POLL_MS
            )
        };
    }
}
