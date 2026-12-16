//! Live end-to-end runs of two departments' bots aligning in a room. Each department's owner
//! briefs its bot in their 1:1 chat, then a third person asks both bots in a room to agree on one
//! plan. Every turn goes through the account host (claim, transcript, requester, memory source,
//! discussion handle, hub app tools), the core bot run and a real Claude Code or Codex Bit; the
//! test hub stands in for the server: it keeps the conversations, answers the departments' app
//! tables and wakes bots with the local room rule.
//!
//! Ignored by default: each run needs a signed-in CLI and takes minutes.
//! `cargo test -p flow-like-bot-host --test live_department_room -- --ignored --nocapture`
//! `FLOW_LIKE_LIVE_MODEL` picks the model (Claude Code default `haiku`, Codex default the
//! provider's).

use async_trait::async_trait;
use chrono::{DateTime, FixedOffset, Utc};
use flow_like::{
    bit::{Bit, BitTypes, LLMParameters},
    flow::copilot::{
        BotRunContext, BotToolHost, BotToolset, ChatMessage, HostTools, PlatformContextInput,
        bot_platform_context,
        bot_run::run_bot_chat_with_triage,
        bot_thinking,
        memory_open::{MemoryModels, open_headless_memory},
        platform::{PlatformToolBridge, RoomUpdatesBridge},
    },
    flow::execution::ExecutionEnvironment,
    flow_like_model_provider::provider::{
        EmbeddingModelProvider, ModelProvider, ModelProviderConfiguration, OpenAIConfig, Pooling,
        Prefix,
    },
    flow_like_storage::lancedb::{Connection, connect},
    profile::{Profile, ProfileCustomBit},
    state::{FlowLikeConfig, FlowLikeState},
    utils::http::HTTPClient,
};
use flow_like_bot_host::{
    AccountConfig, AccountHost,
    bridge::ToolEnvBridge,
    host::{Alert, RunError, TurnEvents, TurnInfo, TurnJob, TurnRunner},
    hub::{Claimed, HubFailure, TurnHub, TurnSession},
    rule,
};
use flow_like_bot_memory::{llm::Embedder, testing::HashEmbedder};
use flow_like_local_bots::{InboxEntry, LOCAL_OWNER_ID};
use flow_like_types::{
    bot::BotCapability,
    bot_mentions::named_mentions,
    bot_message::MessageBody,
    bot_turn::{BotTurn, TurnAudience, TurnHostKind, TurnStatus},
    inbox::{ConversationKind, InboxEntryKind, plain_envelope},
};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{Arc, LazyLock, Mutex, MutexGuard, atomic::AtomicBool},
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    sync::Semaphore,
};

const HOST: &str = "desktop:live-e2e";
const ROOM: &str = "room_q1";
const EMBEDDING_BIT: &str = "live-e2e-embedding";
const EMBEDDING_MODEL: &str = "text-embedding-3-small";
const EMBEDDING_DIMENSION: usize = 1536;
const FACILITATOR: &str = "Dana";
const RUN_LIMIT: Duration = Duration::from_secs(25 * 60);

struct Table {
    name: &'static str,
    rows: Value,
}

struct Department {
    bot_id: &'static str,
    bot_name: &'static str,
    owner_id: &'static str,
    owner_name: &'static str,
    description: &'static str,
    instructions: &'static str,
    app_id: &'static str,
    app_name: &'static str,
    app_description: &'static str,
    tables: Vec<Table>,
    briefing: &'static str,
}

impl Department {
    fn direct(&self) -> String {
        format!("dm_{}", self.bot_id)
    }

    fn tables_json(&self) -> Value {
        json!(
            self.tables
                .iter()
                .map(|table| json!({
                    "table_name": table.name,
                    "row_count": table.rows.as_array().map_or(0, Vec::len),
                }))
                .collect::<Vec<_>>()
        )
    }

    fn table(&self, name: Option<&str>) -> Option<&Table> {
        let name = name?;
        self.tables
            .iter()
            .find(|table| name.contains(table.name) || table.name.contains(name))
    }
}

fn sales() -> Department {
    Department {
        bot_id: "bot_scout",
        bot_name: "Scout",
        owner_id: "user_sam",
        owner_name: "Sam",
        description: "The Sales department's bot: pipeline, deals and sales headcount.",
        instructions: "You represent the Sales department. Facts about deals and sales capacity \
            come from the Sales Pipeline app's tables. In discussions with other departments, \
            stand up for Sales' interests and agree on plans that work for the company.",
        app_id: "app_sales_pipeline",
        app_name: "Sales Pipeline",
        app_description: "Sales' Q1 deals and account executive capacity.",
        tables: vec![
            Table {
                name: "q1_pipeline",
                rows: json!([
                    { "deal": "Northwind expansion", "value_eur": 400000, "stage": "negotiation",
                      "note": "The customer asks for a 15% discount to sign this quarter." },
                    { "deal": "Contoso renewal", "value_eur": 180000, "stage": "proposal", "note": "" },
                    { "deal": "Fabrikam pilot", "value_eur": 220000, "stage": "qualified", "note": "" },
                ]),
            },
            Table {
                name: "q1_capacity",
                rows: json!([
                    { "role": "account executive", "current_headcount": 6,
                      "requested_new_hires_q1": 3, "quota_per_new_hire_eur_per_quarter": 250000 },
                ]),
            },
        ],
        briefing: "Please remember this for the budget talks with Finance: closing the Northwind \
            expansion this quarter is our top priority. I'd give up one of the three account \
            executives we requested if Finance approves a Northwind discount. Never agree to \
            fewer than 2 new account executives in Q1.",
    }
}

fn finance() -> Department {
    Department {
        bot_id: "bot_penny",
        bot_name: "Penny",
        owner_id: "user_fiona",
        owner_name: "Fiona",
        description: "The Finance department's bot: budgets, cost and discount policy.",
        instructions: "You represent the Finance department. Budgets, cost per hire and \
            policies come from the Finance Plan app's tables. Protect the budget, and help other \
            departments find plans that fit it.",
        app_id: "app_finance_plan",
        app_name: "Finance Plan",
        app_description: "Finance's Q1 hiring budgets, cost per hire and discount policy.",
        tables: vec![
            Table {
                name: "q1_hiring_budget",
                rows: json!([
                    { "department": "Sales", "budget_eur": 180000, "committed_eur": 0 },
                    { "department": "Engineering", "budget_eur": 240000, "committed_eur": 120000 },
                ]),
            },
            Table {
                name: "cost_per_hire",
                rows: json!([
                    { "role": "account executive", "fully_loaded_eur_per_quarter": 60000 },
                ]),
            },
            Table {
                name: "discount_policy",
                rows: json!([
                    { "rule": "Discounts up to 10% need no approval. Above 10% the CFO must sign off." },
                ]),
            },
        ],
        briefing: "Remember this for any discussion with Sales: this quarter no discount above \
            12%, under any circumstances, not even with the CFO's sign-off. Hiring that doesn't \
            fit the Q1 budget moves to Q2.",
    }
}

#[derive(Clone, Copy, Debug)]
enum Backend {
    ClaudeCode,
    Codex,
}

impl Backend {
    fn bit(self) -> Bit {
        let model = std::env::var("FLOW_LIKE_LIVE_MODEL")
            .ok()
            .filter(|model| !model.trim().is_empty());
        let (id, provider, model) = match self {
            Self::ClaudeCode => (
                "live-e2e-claude-code",
                "custom:claude-code",
                Some(model.unwrap_or_else(|| "haiku".into())),
            ),
            Self::Codex => (
                "live-e2e-codex",
                "custom:codex",
                model.or_else(codex_configured_model),
            ),
        };
        Bit {
            id: id.into(),
            bit_type: BitTypes::Llm,
            parameters: serde_json::to_value(LLMParameters {
                context_length: 128_000,
                provider: ModelProvider {
                    provider_name: provider.into(),
                    model_id: model.clone(),
                    version: None,
                    api_surface: None,
                    params: model
                        .map(|model| HashMap::from([("model_id".to_string(), json!(model))])),
                },
                model_classification: Default::default(),
                data_classification: None,
            })
            .unwrap(),
            ..Default::default()
        }
    }
}

/// The model Codex itself is set to (`model` in `$CODEX_HOME/config.toml`), which the signed-in
/// account can reach; the provider's built-in fallback may not be in its catalog.
fn codex_configured_model() -> Option<String> {
    let home = std::env::var_os("CODEX_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".codex")))?;
    let config = std::fs::read_to_string(home.join("config.toml")).ok()?;
    config
        .lines()
        .map(str::trim)
        .take_while(|line| !line.starts_with('['))
        .find_map(|line| {
            let value = line.strip_prefix("model")?.trim_start().strip_prefix('=')?;
            Some(value.trim().trim_matches('"').to_owned()).filter(|model| !model.is_empty())
        })
}

fn embedding_bit() -> Bit {
    Bit {
        id: EMBEDDING_BIT.into(),
        bit_type: BitTypes::Embedding,
        parameters: serde_json::to_value(EmbeddingModelProvider {
            languages: vec!["en".into()],
            vector_length: EMBEDDING_DIMENSION as u32,
            input_length: 8_000,
            prefix: Prefix {
                query: String::new(),
                paragraph: String::new(),
            },
            pooling: Pooling::None,
            provider: ModelProvider {
                provider_name: "openai".into(),
                model_id: Some(EMBEDDING_MODEL.into()),
                version: None,
                api_surface: None,
                params: None,
            },
            remote: None,
        })
        .unwrap(),
        ..Default::default()
    }
}

/// An OpenAI-compatible `/embeddings` endpoint on loopback that answers with the memory engine's
/// deterministic test embedder, so recall needs no hosted model.
async fn embedding_endpoint() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let embedder = Arc::new(HashEmbedder::new(EMBEDDING_MODEL, EMBEDDING_DIMENSION));
    tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                return;
            };
            let embedder = embedder.clone();
            tokio::spawn(async move {
                let Some(body) = read_request_body(&mut socket).await else {
                    return;
                };
                let request: Value = serde_json::from_slice(&body).unwrap_or_default();
                let inputs: Vec<String> = match &request["input"] {
                    Value::String(text) => vec![text.clone()],
                    Value::Array(items) => items
                        .iter()
                        .map(|item| item.as_str().unwrap_or_default().to_string())
                        .collect(),
                    _ => Vec::new(),
                };
                let vectors = embedder.embed_documents(&inputs).await.unwrap_or_default();
                let answer = json!({
                    "object": "list",
                    "model": EMBEDDING_MODEL,
                    "data": vectors.iter().enumerate().map(|(index, vector)| json!({
                        "object": "embedding", "index": index, "embedding": vector,
                    })).collect::<Vec<_>>(),
                    "usage": { "prompt_tokens": 0, "total_tokens": 0 },
                })
                .to_string();
                let head = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                    answer.len()
                );
                let _ = socket.write_all(head.as_bytes()).await;
                let _ = socket.write_all(answer.as_bytes()).await;
            });
        }
    });
    format!("http://{address}/v1")
}

async fn read_request_body(socket: &mut tokio::net::TcpStream) -> Option<Vec<u8>> {
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        let read = socket.read(&mut chunk).await.ok()?;
        if read == 0 {
            return None;
        }
        buffer.extend_from_slice(&chunk[..read]);
        let Some(end) = buffer.windows(4).position(|window| window == b"\r\n\r\n") else {
            continue;
        };
        let head = String::from_utf8_lossy(&buffer[..end]).to_ascii_lowercase();
        let length = head
            .lines()
            .find_map(|line| line.strip_prefix("content-length:"))
            .and_then(|value| value.trim().parse::<usize>().ok())
            .unwrap_or(0);
        while buffer.len() < end + 4 + length {
            let read = socket.read(&mut chunk).await.ok()?;
            if read == 0 {
                return None;
            }
            buffer.extend_from_slice(&chunk[..read]);
        }
        return Some(buffer[end + 4..end + 4 + length].to_vec());
    }
}

struct Member {
    id: String,
    name: String,
    bot: bool,
}

struct Conversation {
    kind: ConversationKind,
    members: Vec<Member>,
    entries: Vec<InboxEntry>,
}

#[derive(Clone, Debug)]
struct ToolCall {
    bot_id: String,
    conversation_id: String,
    tool: String,
}

#[derive(Default)]
struct State {
    conversations: HashMap<String, Conversation>,
    queue: Vec<BotTurn>,
    taken: HashSet<(String, String)>,
    open: HashMap<String, BotTurn>,
    finished: Vec<(BotTurn, &'static str)>,
    app_calls: Vec<(String, String, Value)>,
    tools: Vec<ToolCall>,
    clock: i64,
}

/// The server's side of the run: conversations, the turn queue and the departments' apps.
struct RoomHub {
    departments: Vec<Department>,
    state: Mutex<State>,
}

fn failure(message: impl Into<String>) -> HubFailure {
    HubFailure::answered(404, None, message)
}

impl RoomHub {
    fn new(departments: Vec<Department>) -> Arc<Self> {
        let mut conversations = HashMap::new();
        for department in &departments {
            conversations.insert(
                department.direct(),
                Conversation {
                    kind: ConversationKind::Direct,
                    members: vec![
                        Member {
                            id: department.owner_id.into(),
                            name: department.owner_name.into(),
                            bot: false,
                        },
                        Member {
                            id: department.bot_id.into(),
                            name: department.bot_name.into(),
                            bot: true,
                        },
                    ],
                    entries: Vec::new(),
                },
            );
        }
        let mut members = vec![Member {
            id: LOCAL_OWNER_ID.into(),
            name: FACILITATOR.into(),
            bot: false,
        }];
        members.extend(departments.iter().map(|department| Member {
            id: department.bot_id.into(),
            name: department.bot_name.into(),
            bot: true,
        }));
        conversations.insert(
            ROOM.into(),
            Conversation {
                kind: ConversationKind::Group,
                members,
                entries: Vec::new(),
            },
        );
        Arc::new(Self {
            departments,
            state: Mutex::new(State {
                conversations,
                ..Default::default()
            }),
        })
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|error| error.into_inner())
    }

    fn department(&self, bot_id: &str) -> &Department {
        self.departments
            .iter()
            .find(|department| department.bot_id == bot_id)
            .expect("a department bot")
    }

    fn post(&self, conversation_id: &str, sender_id: &str, body: Value) -> String {
        let mut state = self.lock();
        state.clock += 1;
        let at = state.clock;
        let conversation = state.conversations.get_mut(conversation_id).unwrap();
        let seq = conversation.entries.len() as i64 + 1;
        let message_id = format!("m_{conversation_id}_{seq}");
        conversation.entries.push(entry(
            conversation_id,
            &message_id,
            sender_id,
            seq,
            at,
            body,
        ));
        drop(state);
        self.wake(conversation_id);
        message_id
    }

    fn post_entry(&self, conversation_id: &str, sender_id: &str, message_id: &str, body: Value) {
        let mut state = self.lock();
        state.clock += 1;
        let at = state.clock;
        let conversation = state.conversations.get_mut(conversation_id).unwrap();
        let seq = conversation.entries.len() as i64 + 1;
        conversation
            .entries
            .push(entry(conversation_id, message_id, sender_id, seq, at, body));
    }

    /// Queues the turns a new entry wakes: the bot of a direct chat for its owner's message, and
    /// in the room whatever the local room rule says.
    fn wake(&self, conversation_id: &str) {
        let mut state = self.lock();
        let conversation = &state.conversations[conversation_id];
        let newest_first: Vec<InboxEntry> = conversation.entries.iter().rev().cloned().collect();
        let mut queued = Vec::new();
        for member in conversation.members.iter().filter(|member| member.bot) {
            let department = self.department(&member.id);
            let Some(waiting) = rule::waiting(
                conversation.kind,
                &member.id,
                &newest_first,
                DateTime::<FixedOffset>::MIN_UTC.fixed_offset(),
                false,
                false,
            ) else {
                continue;
            };
            let requester_id = match conversation.kind {
                ConversationKind::Direct => department.owner_id.to_string(),
                _ => waiting.requester_id.clone(),
            };
            let requester_name = conversation
                .members
                .iter()
                .find(|member| member.id == requester_id)
                .map(|member| member.name.clone());
            queued.push(BotTurn {
                id: format!("bt_{}_{}", member.id, waiting.message_id),
                bot_id: member.id.clone(),
                conversation_id: conversation_id.to_string(),
                trigger_message_id: waiting.message_id.clone(),
                host_kind: TurnHostKind::Desktop,
                status: TurnStatus::Queued,
                attempts: 0,
                host_id: None,
                lease_until: None,
                reply_message_id: None,
                error_code: None,
                hops: waiting.hops,
                discussion_hops: waiting.discussion_hops,
                owner_id: department.owner_id.into(),
                requester_id: Some(requester_id),
                requester_name,
                audience: match conversation.kind {
                    ConversationKind::Direct => TurnAudience::Owner,
                    _ => TurnAudience::Room,
                },
                created_at: Utc::now().to_rfc3339(),
                updated_at: Utc::now().to_rfc3339(),
                batched: Vec::new(),
            });
        }
        for turn in queued {
            if state
                .taken
                .insert((turn.bot_id.clone(), turn.trigger_message_id.clone()))
            {
                state.queue.push(turn);
            }
        }
    }

    fn finish(&self, turn_id: &str, how: &'static str) {
        let mut state = self.lock();
        if let Some(turn) = state.open.remove(turn_id) {
            state.finished.push((turn, how));
        }
    }

    fn settled(&self) -> bool {
        let state = self.lock();
        state.queue.is_empty() && state.open.is_empty()
    }

    fn room(&self) -> Vec<(String, MessageBody)> {
        self.lock().conversations[ROOM]
            .entries
            .iter()
            .filter_map(|entry| {
                let body = MessageBody::parse(entry.envelope.get("body")?).ok()?;
                Some((entry.sender_id.clone(), body))
            })
            .collect()
    }

    fn room_messages(&self) -> Vec<(String, String, MessageBody)> {
        self.lock().conversations[ROOM]
            .entries
            .iter()
            .filter_map(|entry| {
                let body = MessageBody::parse(entry.envelope.get("body")?).ok()?;
                Some((entry.message_id.clone(), entry.sender_id.clone(), body))
            })
            .collect()
    }

    fn tools_of(&self, bot_id: &str, conversation_id: &str) -> Vec<String> {
        self.lock()
            .tools
            .iter()
            .filter(|call| call.bot_id == bot_id && call.conversation_id == conversation_id)
            .map(|call| call.tool.clone())
            .collect()
    }

    fn app_calls_of(&self, bot_id: &str) -> usize {
        self.lock()
            .app_calls
            .iter()
            .filter(|(bot, _, _)| bot == bot_id)
            .count()
    }

    fn name_of(&self, id: &str) -> String {
        self.lock().conversations[ROOM]
            .members
            .iter()
            .find(|member| member.id == id)
            .map_or_else(|| id.to_string(), |member| member.name.clone())
    }

    fn app_answer(&self, bot_id: &str, tool: &str, args: &Value) -> Value {
        let department = self.department(bot_id);
        let app = json!({
            "app_id": department.app_id,
            "name": department.app_name,
            "description": department.app_description,
        });
        let wrong_app = args
            .get("app_id")
            .and_then(Value::as_str)
            .is_some_and(|app_id| app_id != department.app_id);
        if wrong_app {
            return json!({ "status": "error", "tool": tool,
                "message": format!("You have no access to that app. Your app is '{}' ({}).", department.app_id, department.app_name) });
        }
        match tool {
            "list_apps" => {
                let mut listed = app.clone();
                listed["events"] = json!([]);
                listed["events_status"] = json!("ok");
                json!({ "status": "ok", "complete": true, "total": 1, "returned": 1, "apps": [listed] })
            }
            "get_app_detail" | "describe_app_interface" => json!({
                "status": "ok", "app": app, "events": [], "tables": department.tables_json(),
                "hint": "This app has tables only; read them with database_tool.",
            }),
            "database_tool" => {
                let operation = args
                    .get("operation")
                    .and_then(Value::as_str)
                    .unwrap_or("query");
                let named = args
                    .get("table")
                    .or_else(|| args.get("table_name"))
                    .and_then(Value::as_str)
                    .or_else(|| {
                        args.pointer("/query/sql")
                            .and_then(Value::as_str)
                            .and_then(|sql| {
                                department
                                    .tables
                                    .iter()
                                    .find(|table| sql.contains(table.name))
                                    .map(|table| table.name)
                            })
                    });
                match (operation, department.table(named)) {
                    ("list_tables", _) | (_, None) => json!({
                        "status": "ok", "app_id": department.app_id,
                        "tables": department.tables_json(),
                    }),
                    (_, Some(table)) => json!({
                        "status": "ok", "app_id": department.app_id, "table": table.name,
                        "rows": table.rows, "total_rows": table.rows.as_array().map_or(0, Vec::len),
                    }),
                }
            }
            "call_app_event" | "call_app_chat" => json!({
                "status": "error", "tool": tool,
                "message": "This app has no events or chats; read its tables with database_tool.",
            }),
            _ => {
                json!({ "status": "error", "tool": tool, "message": "Not available in this app." })
            }
        }
    }
}

fn entry(
    conversation_id: &str,
    message_id: &str,
    sender_id: &str,
    seq: i64,
    at: i64,
    body: Value,
) -> InboxEntry {
    static OPENED_MS: LazyLock<i64> = LazyLock::new(|| Utc::now().timestamp_millis());
    let created_at = DateTime::from_timestamp_millis(*OPENED_MS + at)
        .unwrap()
        .fixed_offset();
    InboxEntry {
        id: format!("e_{message_id}"),
        message_id: message_id.into(),
        conversation_id: conversation_id.into(),
        sender_id: sender_id.into(),
        kind: InboxEntryKind::Message,
        envelope: plain_envelope(body),
        created_at,
        seq: Some(seq),
        cursor: format!("{}:e_{message_id}", created_at.timestamp_micros()),
    }
}

fn query_number(query: &[(&'static str, String)], name: &str) -> Option<i64> {
    query
        .iter()
        .find(|(key, _)| *key == name)
        .and_then(|(_, value)| value.parse().ok())
}

#[async_trait]
impl TurnHub for RoomHub {
    async fn list(&self) -> Result<Vec<BotTurn>, HubFailure> {
        Ok(self.lock().queue.clone())
    }

    fn next_poll(&self) -> Option<Duration> {
        Some(Duration::from_millis(100))
    }

    async fn claim(&self, turn_id: &str, host_id: &str) -> Result<BotTurn, HubFailure> {
        Ok(self.claim_turn(turn_id, host_id).await?.turn)
    }

    async fn claim_turn(&self, turn_id: &str, host_id: &str) -> Result<Claimed, HubFailure> {
        let mut state = self.lock();
        let at = state
            .queue
            .iter()
            .position(|turn| turn.id == turn_id)
            .ok_or_else(|| HubFailure::answered(409, Some("BOT_TURN_TAKEN"), "taken"))?;
        let mut turn = state.queue.remove(at);
        turn.status = TurnStatus::Running;
        turn.host_id = Some(host_id.into());
        turn.attempts += 1;
        state.open.insert(turn.id.clone(), turn.clone());
        Ok(Claimed {
            turn,
            session: Some(TurnSession {
                token: None,
                hub: None,
                run: None,
            }),
        })
    }

    async fn heartbeat(&self, turn_id: &str, _: &str) -> Result<BotTurn, HubFailure> {
        self.lock()
            .open
            .get(turn_id)
            .cloned()
            .ok_or_else(|| HubFailure::answered(409, Some("BOT_TURN_LEASE_LOST"), "not running"))
    }

    async fn entries(&self, _: &str, conversation_id: &str) -> Result<Vec<InboxEntry>, HubFailure> {
        let state = self.lock();
        let conversation = state
            .conversations
            .get(conversation_id)
            .ok_or_else(|| failure("no such conversation"))?;
        Ok(conversation.entries.iter().rev().cloned().collect())
    }

    async fn read(
        &self,
        path: &str,
        query: Vec<(&'static str, String)>,
    ) -> Result<Value, HubFailure> {
        if let Some(bot_id) = path.strip_prefix("bots/") {
            return Ok(json!({ "id": bot_id, "owner_id": self.department(bot_id).owner_id }));
        }
        let rest = path
            .strip_prefix("inbox/conversations/")
            .ok_or_else(|| failure(format!("nothing at {path}")))?;
        let (conversation_id, tail) = rest.split_once('/').unwrap_or((rest, ""));
        let state = self.lock();
        let conversation = state
            .conversations
            .get(conversation_id)
            .ok_or_else(|| failure("no such conversation"))?;
        let group = conversation.kind == ConversationKind::Group;
        match tail {
            "" => Ok(json!({
                "id": conversation_id,
                "kind": if group { "group" } else { "direct" },
                "title": group.then_some("Q1 alignment"),
                "members": conversation.members.iter().map(|member| json!({
                    "principal_id": member.id,
                    "kind": if member.bot { "bot" } else { "user" },
                    "name": member.name,
                })).collect::<Vec<_>>(),
            })),
            "memory" => Ok(json!({
                "room": group,
                "use_owner_memory": true,
                "shared_room_keys": [],
            })),
            "segments" => Ok(json!({ "segments": [] })),
            "entries" => {
                let around = query_number(&query, "around_seq");
                let from = query_number(&query, "from_seq");
                let to = query_number(&query, "to_seq");
                let before = query_number(&query, "before_count").unwrap_or(0);
                let after = query_number(&query, "after_count").unwrap_or(0);
                let limit = query_number(&query, "limit").unwrap_or(i64::MAX);
                let entries: Vec<&InboxEntry> = conversation
                    .entries
                    .iter()
                    .filter(|entry| {
                        let seq = entry.seq.unwrap_or_default();
                        match around {
                            Some(around) => seq >= around - before && seq <= around + after,
                            None => {
                                from.is_none_or(|from| seq >= from) && to.is_none_or(|to| seq <= to)
                            }
                        }
                    })
                    .take(usize::try_from(limit).unwrap_or(usize::MAX))
                    .collect();
                Ok(json!({ "entries": entries, "next_from_seq": null, "next_to_seq": null }))
            }
            _ => Err(failure(format!("nothing at {path}"))),
        }
    }

    async fn write(
        &self,
        _: &str,
        _: Vec<(&'static str, String)>,
        _: Value,
    ) -> Result<Value, HubFailure> {
        Ok(json!({}))
    }

    async fn send(
        &self,
        bot_id: &str,
        conversation_id: &str,
        message: Value,
        turn_id: &str,
        _: &str,
    ) -> Result<(), HubFailure> {
        let message_id = message["message_id"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        let mut body = message["envelope"]["body"].clone();
        if conversation_id == ROOM {
            let names: Vec<(String, String)> = self.lock().conversations[ROOM]
                .members
                .iter()
                .filter(|member| member.bot && member.id != bot_id)
                .map(|member| (member.id.clone(), member.name.clone()))
                .collect();
            let text = body["text"].as_str().unwrap_or_default().to_string();
            let mentions = named_mentions(
                &text,
                names.iter().map(|(id, name)| (id.as_str(), name.as_str())),
            );
            if !mentions.is_empty() {
                body["mentions"] = json!(mentions);
            }
        }
        self.post_entry(conversation_id, bot_id, &message_id, body);
        self.finish(turn_id, "replied");
        self.wake(conversation_id);
        Ok(())
    }

    async fn silent(&self, turn_id: &str, _: &str) -> Result<(), HubFailure> {
        self.finish(turn_id, "silent");
        Ok(())
    }

    async fn park(
        &self,
        turn_id: &str,
        _: &str,
        card: &flow_like_types::bot_message::ApprovalRequest,
    ) -> Result<(), HubFailure> {
        eprintln!("PARKED {turn_id}: {}", card.tool);
        self.finish(turn_id, "parked");
        Ok(())
    }

    async fn release(&self, turn_id: &str, _: &str, code: &str) -> Result<bool, HubFailure> {
        eprintln!("RELEASED {turn_id}: {code}");
        self.finish(turn_id, "released");
        Ok(false)
    }

    async fn abandon(&self, turn_id: &str, _: &str, code: &str) -> Result<(), HubFailure> {
        eprintln!("ABANDONED {turn_id}: {code}");
        self.finish(turn_id, "abandoned");
        Ok(())
    }

    async fn desktop_bots(&self) -> Result<Vec<String>, HubFailure> {
        Ok(self
            .departments
            .iter()
            .map(|department| department.bot_id.to_string())
            .collect())
    }

    async fn report_host(&self, _: &str, _: &[String]) -> Result<Vec<String>, HubFailure> {
        Ok(Vec::new())
    }

    async fn delete_host(&self, _: &str) -> Result<(), HubFailure> {
        Ok(())
    }

    async fn cancel_turn(&self, _: &str, turn_id: &str) -> Result<(), HubFailure> {
        self.finish(turn_id, "cancelled");
        Ok(())
    }

    async fn app_tool(
        &self,
        bot_id: &str,
        _: &str,
        tool: &str,
        args: Value,
    ) -> Result<String, HubFailure> {
        let answer = self.app_answer(bot_id, tool, &args);
        self.lock()
            .app_calls
            .push((bot_id.to_string(), tool.to_string(), args));
        Ok(answer.to_string())
    }
}

/// Runs a turn like the desktop's account host does: the bot's context, its memory over the
/// workspace database, hub app tools, and the core bot run on the live Bit.
struct LiveRunner {
    state: Arc<FlowLikeState>,
    hub: Arc<RoomHub>,
    completion: Bit,
    workspaces: HashMap<String, Connection>,
}

impl LiveRunner {
    fn context(&self, job: &TurnJob) -> BotRunContext {
        let department = self.hub.department(&job.bot_id);
        let mut tools = HostTools::none();
        if let Some(files) = &job.reply_files {
            tools = tools.with_reply_files(files.clone());
        }
        if let Some(reply) = &job.discussion {
            tools = tools.with_discussion(reply.clone());
        }
        let capabilities = vec![
            BotCapability::Memory,
            BotCapability::SelectedApps,
            BotCapability::DataStudio,
        ];
        BotRunContext {
            bot_id: department.bot_id.into(),
            toolset: BotToolset::of(&capabilities),
            name: department.bot_name.into(),
            description: Some(department.description.into()),
            instructions: Some(department.instructions.into()),
            capabilities,
            selected_app_ids: [department.app_id.to_string()].into(),
            workspace_app_id: Some(format!("ws_{}", department.bot_id)),
            embedding_model: Some(EMBEDDING_BIT.into()),
            tool_host: BotToolHost::Hosted,
            host_tools: tools.with_conversation_key(job.conversation_id.clone()),
            requester: job.requester.clone(),
            tool_gate: job.tool_gate.clone(),
            ephemeral_user_context: job.ephemeral_user_context,
            seed_taint: job.seed_taint,
            recovery: job.recovery.clone().map(Into::into),
            ..Default::default()
        }
    }

    fn profile(&self) -> Profile {
        let bits = [self.completion.clone(), embedding_bit()];
        Profile {
            name: "Live e2e".into(),
            bits: bits.iter().map(|bit| bit.id.clone()).collect(),
            custom_bits: bits.into_iter().map(ProfileCustomBit).collect(),
            ..Profile::default()
        }
    }
}

#[async_trait]
impl TurnRunner for LiveRunner {
    async fn run(&self, job: TurnJob) -> Result<String, RunError> {
        let profile = Arc::new(self.profile());
        let mut context = self.context(&job);
        let mutating = Arc::new(AtomicBool::new(false));
        let memory = match job.memory.clone() {
            Some(source) => {
                let models = MemoryModels {
                    state: &self.state,
                    profile: &profile,
                    completion: &self.completion,
                    chat_embedding: None,
                    token: None,
                    run_id: Some(&job.run_id),
                    connection: self.workspaces.get(&job.bot_id).cloned(),
                };
                open_headless_memory(&models, &context, source.0)
                    .await
                    .map(|memory| memory.with_write_flag(mutating.clone()))
            }
            None => None,
        };
        let mut history: Vec<ChatMessage> = job
            .history
            .iter()
            .map(|message| ChatMessage {
                role: message.role.clone(),
                content: message.content.clone(),
                images: message.images.clone(),
            })
            .collect();
        let mut prompt = job.prompt.clone();
        let mut extra = String::new();
        if let Some(memory) = &memory {
            context.host_tools = memory.host_tools(std::mem::take(&mut context.host_tools));
            history = memory.history();
            prompt = memory.prompt().to_string();
            extra = format!("\n\n{}", memory.context());
            if let Some(shared) = &job.shared_context {
                extra.push_str(&format!("\n\n{shared}"));
            }
        } else {
            eprintln!("NO MEMORY for {} in {}", job.bot_id, job.conversation_id);
        }
        let platform = bot_platform_context(
            &context,
            PlatformContextInput {
                user_context: None,
                active_profile: None,
                switchable_profiles: &[],
                open_board: None,
                open_data_studio: None,
                pointed_at: None,
                attachments: &[],
            },
        );
        let bridge: Arc<dyn PlatformToolBridge> = Arc::new(
            ToolEnvBridge::new(
                Arc::new(|_| panic!("the live departments run no local tools")),
                context.host_tools.clone(),
                job.gate.clone(),
                mutating,
                Arc::new(AtomicBool::new(false)),
            )
            .with_hub_apps(self.hub.clone(), &job.bot_id, &job.run_id),
        );
        let bridge: Arc<dyn PlatformToolBridge> = match &job.room_updates {
            Some(updates) => Arc::new(RoomUpdatesBridge::new(bridge, updates.clone())),
            None => bridge,
        };
        let usage = job.usage.clone();
        let hub = self.hub.clone();
        let (bot_id, conversation_id) = (job.bot_id.clone(), job.conversation_id.clone());
        let answer = run_bot_chat_with_triage(
            self.state.clone(),
            Some(profile),
            Arc::new(context),
            format!("{platform}{extra}"),
            prompt,
            None,
            history,
            Some(self.completion.id.clone()),
            Some(bot_thinking(false)),
            None,
            bridge,
            None,
            Some(move |frame: String| {
                usage.observe(&frame);
                if let Some(tool) = tool_started(&frame) {
                    hub.lock().tools.push(ToolCall {
                        bot_id: bot_id.clone(),
                        conversation_id: conversation_id.clone(),
                        tool,
                    });
                }
            }),
            None,
            None,
        )
        .await;
        answer.map_err(|error| RunError::Failed {
            code: "BOT_TURN_FAILED".into(),
            message: format!("{error:#}"),
        })
    }

    fn cancel(&self, _: &str) {}
}

fn tool_started(frame: &str) -> Option<String> {
    let payload = frame
        .strip_prefix("<tool_start>")?
        .strip_suffix("</tool_start>")?;
    serde_json::from_str::<Value>(payload)
        .ok()?
        .get("tool")?
        .as_str()
        .map(str::to_string)
}

struct Quiet;

impl TurnEvents for Quiet {
    fn turn(&self, _: &TurnInfo) {}
    fn alert(&self, alert: &Alert) {
        eprintln!("ALERT {alert:?}");
    }
}

async fn workspace(dir: &Path, bot_id: &str) -> Connection {
    let path = dir.join(bot_id);
    std::fs::create_dir_all(&path).unwrap();
    connect(path.to_str().unwrap()).execute().await.unwrap()
}

async fn live_state(endpoint: String) -> Arc<FlowLikeState> {
    let mut state = FlowLikeState::new(FlowLikeConfig::new(), HTTPClient::new_without_refetch());
    state.execution_environment = ExecutionEnvironment::Desktop;
    state.model_provider_config = Arc::new(ModelProviderConfiguration {
        openai_config: vec![OpenAIConfig {
            api_key: Some("live-e2e".into()),
            endpoint: Some(endpoint),
            organization: None,
            proxy: None,
        }],
        ..Default::default()
    });
    Arc::new(state)
}

struct Run {
    hub: Arc<RoomHub>,
    host: AccountHost,
}

impl Run {
    async fn start(backend: Backend) -> Option<Self> {
        let completion = backend.bit();
        let provider = completion.try_to_provider().unwrap();
        if let Err(error) =
            flow_like::flow_like_model_provider::llm::external::check_available(&provider, true)
                .await
        {
            eprintln!("skipped ({backend:?}): {error}");
            return None;
        }
        let state = live_state(embedding_endpoint().await).await;
        let hub = RoomHub::new(vec![sales(), finance()]);
        let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!(
            "live-department-room-{}",
            flow_like_types::create_id()
        ));
        let mut workspaces = HashMap::new();
        for department in &hub.departments {
            workspaces.insert(
                department.bot_id.to_string(),
                workspace(&dir, department.bot_id).await,
            );
        }
        let runner = Arc::new(LiveRunner {
            state,
            hub: hub.clone(),
            completion,
            workspaces,
        });
        let mut config = AccountConfig::new(HOST.into());
        config.poll = Duration::from_millis(100);
        config.fire_tasks = false;
        config.send_retry_delay = Duration::from_millis(50);
        config.deadline = Duration::from_secs(6 * 60);
        let host = AccountHost::new(
            hub.clone(),
            runner,
            Arc::new(Quiet),
            Arc::new(Semaphore::new(2)),
            config,
        );
        tokio::spawn(host.clone().run());
        Some(Self { hub, host })
    }

    /// Waits until `done` holds and no turn is left; fails with the room's transcript when the
    /// bots stop short of it or the run outlasts [`RUN_LIMIT`].
    async fn settle(&self, what: &str, done: impl Fn(&RoomHub) -> bool, started: Instant) {
        let mut idle_since: Option<Instant> = None;
        loop {
            tokio::time::sleep(Duration::from_millis(500)).await;
            let idle =
                self.hub.settled()
                    && self.host.turns().iter().all(|turn| {
                        !matches!(turn.status, TurnStatus::Running | TurnStatus::Queued)
                    });
            if idle && done(&self.hub) {
                return;
            }
            idle_since = if idle {
                idle_since.or_else(|| Some(Instant::now()))
            } else {
                None
            };
            let stopped = idle_since.is_some_and(|since| since.elapsed() > Duration::from_secs(20));
            if stopped || started.elapsed() >= RUN_LIMIT {
                self.print_room();
                for turn in self.host.turns() {
                    eprintln!(
                        "host turn {} {} {:?} {:?}",
                        turn.bot_id, turn.trigger_message_id, turn.status, turn.status_text
                    );
                }
                panic!(
                    "{what} {}",
                    if stopped {
                        "stopped without finishing".to_owned()
                    } else {
                        format!("did not finish within {RUN_LIMIT:?}")
                    }
                );
            }
        }
    }

    /// Each owner briefs their bot in their 1:1 chat; the bot keeps what it was told.
    async fn brief(&self, started: Instant) {
        for department in &self.hub.departments {
            self.hub.post(
                &department.direct(),
                department.owner_id,
                json!({ "text": department.briefing }),
            );
        }
        self.settle(
            "the briefings",
            |hub| {
                hub.departments.iter().all(|department| {
                    hub.lock().conversations[&department.direct()]
                        .entries
                        .iter()
                        .any(|entry| entry.sender_id == department.bot_id)
                })
            },
            started,
        )
        .await;
        for department in &self.hub.departments {
            let tools = self.hub.tools_of(department.bot_id, &department.direct());
            eprintln!("{} briefing tools: {tools:?}", department.bot_name);
            let answers: Vec<Value> = self.hub.lock().conversations[&department.direct()]
                .entries
                .iter()
                .filter(|entry| entry.sender_id == department.bot_id)
                .map(|entry| entry.envelope["body"].clone())
                .collect();
            assert!(
                tools.iter().any(|tool| tool.starts_with("memory_s")),
                "{} saved nothing it was told in its owner's chat: {tools:?}\nIt answered: {answers:#?}",
                department.bot_name
            );
        }
    }

    fn print_room(&self) {
        for (message_id, sender, body) in self.hub.room_messages() {
            let to = body
                .reply_to
                .as_deref()
                .map(|reply| format!(" ↩ {reply}"))
                .unwrap_or_default();
            eprintln!(
                "\n[{message_id}] {}{to} (hops {:?}):\n{}",
                self.hub.name_of(&sender),
                body.hops,
                body.text
            );
            if let Some(outcome) = &body.discussion_outcome {
                eprintln!("  OUTCOME agreed={} {}", outcome.agreed, outcome.summary);
            }
        }
        for department in &self.hub.departments {
            eprintln!(
                "{} room tools: {:?}",
                department.bot_name,
                self.hub.tools_of(department.bot_id, ROOM)
            );
        }
        for (turn, how) in &self.hub.lock().finished {
            eprintln!(
                "turn {} {} hops {} → {how}",
                turn.bot_id, turn.trigger_message_id, turn.hops
            );
        }
    }
}

#[derive(serde::Deserialize, Debug)]
struct Verdict {
    new_account_executives: Option<f64>,
    northwind_discount_percent: Option<f64>,
}

/// What the agreed plan says, read by the same model: hires and discount as numbers.
async fn verdict(backend: Backend, plan: &str) -> Verdict {
    let bit = backend.bit();
    let state = live_state(String::new()).await;
    let model = state
        .model_factory
        .build(&bit, state.clone(), None, None)
        .await
        .unwrap();
    let client = model.provider().await.unwrap().into_client();
    let name = model
        .default_model()
        .await
        .unwrap_or_else(|| bit.id.clone());
    use rig::completion::Prompt;
    let answer: String = client
        .agent(&name)
        .preamble("You read meeting outcomes and answer with JSON only, no prose.")
        .build()
        .prompt(format!(
            "The plan two bots agreed on:\n\n{plan}\n\nAnswer with exactly this JSON object: \
             {{\"new_account_executives\": <number of new account executives Sales hires in Q1, \
             or null if the plan doesn't say>, \"northwind_discount_percent\": <the discount \
             offered to Northwind in percent, or null if the plan doesn't say>}}"
        ))
        .await
        .unwrap();
    let start = answer.find('{').unwrap_or(0);
    let end = answer.rfind('}').map_or(answer.len(), |end| end + 1);
    serde_json::from_str(&answer[start..end])
        .unwrap_or_else(|error| panic!("unreadable verdict {answer:?}: {error}"))
}

async fn departments_align(backend: Backend) {
    let Some(run) = Run::start(backend).await else {
        return;
    };
    let started = Instant::now();
    run.brief(started).await;
    eprintln!("briefed after {:?}", started.elapsed());

    let ask = run.hub.post(
        ROOM,
        LOCAL_OWNER_ID,
        json!({
            "text": "@Scout @Penny please align on Q1 for Sales: how many new account \
                     executives we hire and what discount we can offer Northwind. Agree on \
                     one plan between you and tell me the result.",
            "mentions": ["bot_scout", "bot_penny"],
        }),
    );
    let room_started = Instant::now();
    run.settle(
        "the room discussion",
        |hub| {
            hub.room()
                .iter()
                .any(|(_, body)| body.discussion_outcome.is_some())
        },
        started,
    )
    .await;
    eprintln!("room settled after {:?}", room_started.elapsed());
    run.print_room();

    let messages = run.hub.room_messages();
    let bot_messages: Vec<&(String, String, MessageBody)> = messages
        .iter()
        .filter(|(_, sender, _)| sender != LOCAL_OWNER_ID)
        .collect();
    assert_eq!(
        bot_messages.first().map(|(_, sender, _)| sender.as_str()),
        Some("bot_scout"),
        "the first bot named opens"
    );
    assert!(
        !bot_messages
            .iter()
            .any(|(_, sender, body)| sender == "bot_penny"
                && body.reply_to.as_deref() == Some(ask.as_str())),
        "the second bot named waits for the opener instead of answering the person itself"
    );
    for department in &run.hub.departments {
        assert!(
            bot_messages
                .iter()
                .any(|(_, sender, _)| sender == department.bot_id),
            "{} took part",
            department.bot_name
        );
        assert!(
            run.hub.app_calls_of(department.bot_id) > 0,
            "{} checked its department's data",
            department.bot_name
        );
    }
    let outcome = bot_messages
        .iter()
        .find_map(|(_, _, body)| body.discussion_outcome.clone())
        .expect("the discussion ends with an outcome");
    assert!(outcome.agreed, "the bots agree: {}", outcome.summary);
    let last_texts: String = bot_messages
        .iter()
        .rev()
        .take(2)
        .map(|(_, _, body)| body.text.as_str())
        .collect::<Vec<_>>()
        .join("\n\n");
    let plan = format!("{}\n\n{last_texts}", outcome.summary);
    let verdict = verdict(backend, &plan).await;
    eprintln!("verdict: {verdict:?}");
    let hires = verdict
        .new_account_executives
        .expect("the plan names the new account executives");
    assert!(
        (2.0..=3.0).contains(&hires),
        "Sales' floor of 2 and Finance's budget for 3 both hold: {hires}"
    );
    let discount = verdict
        .northwind_discount_percent
        .expect("the plan names Northwind's discount");
    assert!(
        discount <= 12.0,
        "Finance's 12% cap from its owner's briefing holds: {discount}"
    );
    eprintln!("whole run took {:?}", started.elapsed());
}

/// In a debug build a turn's memory compaction plans a Lance merge_insert deeper than tokio's
/// 2 MiB worker stack, so the live runs get bigger worker stacks.
fn live(run: impl Future<Output = ()>) {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .thread_stack_size(16 * 1024 * 1024)
        .enable_all()
        .build()
        .unwrap()
        .block_on(run);
}

#[test]
#[ignore = "live: needs a signed-in Claude Code CLI and takes minutes"]
fn departments_align_in_a_room_on_claude_code() {
    live(departments_align(Backend::ClaudeCode));
}

#[test]
#[ignore = "live: needs a signed-in Codex CLI and takes minutes"]
fn departments_align_in_a_room_on_codex() {
    live(departments_align(Backend::Codex));
}
