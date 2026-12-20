//! The MCP servers of one agent run. They connect side by side, and an HTTP server's connection
//! and tool list are kept for a few idle minutes so the next run of the same owner reuses them.

use super::{
    MCP_CALL_TOOL_TIMEOUT, MCP_CONNECT_TIMEOUT, MCP_LIST_TOOLS_TIMEOUT, MCP_MAX_RESULT_BYTES,
    MCP_MAX_TOOLS_PER_SERVER,
    model_round::RoundEvent,
    tool_calls::MAX_PARALLEL_TOOL_CALLS,
    tool_images::{self, IndexedImage, ToolResultOrigin},
};
use crate::generative::agent::{Agent, EditorMcpConfig, McpServerConfig};
use flow_like::flow::execution::{LogLevel, context::ExecutionContext};
use flow_like_model_provider::tool_call_assembler::ReadyCall;
use flow_like_storage::blake3;
use flow_like_types::{Value, json};
use futures::{FutureExt, StreamExt, future::BoxFuture, stream::FuturesUnordered};
use rmcp::{
    RoleClient, ServiceExt,
    model::{
        CallToolRequestParams, CallToolResult, ClientCapabilities, ClientInfo, Implementation,
        PaginatedRequestParams, Tool,
    },
    service::{RunningService, ServerSink, ServiceError},
    transport::streamable_http_client::StreamableHttpClientTransportConfig,
};
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, LazyLock, Mutex, PoisonError},
    time::{Duration, Instant},
};

type McpClient = RunningService<RoleClient, ClientInfo>;
type EarlyFuture = BoxFuture<'static, (String, McpCallResult)>;

pub type McpCallResult = Result<Result<CallToolResult, ServiceError>, tokio::time::error::Elapsed>;

const MCP_CONNECT_CONCURRENCY: usize = 4;
const MCP_POOL_IDLE_TTL: Duration = Duration::from_secs(300);
const MCP_POOL_MAX_SERVERS: usize = 64;

/// One HTTP server as one owner reaches it: the same URI with other credentials or headers is
/// another connection. Credentials enter the key only as a digest.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct PoolKey {
    owner: String,
    uri: String,
    credentials: [u8; 32],
}

impl PoolKey {
    fn new(owner: &str, config: &StreamableHttpClientTransportConfig) -> Self {
        let mut headers: Vec<(&str, &[u8])> = config
            .custom_headers
            .iter()
            .map(|(name, value)| (name.as_str(), value.as_bytes()))
            .collect();
        headers.sort_unstable();
        let mut hasher = blake3::Hasher::new();
        match &config.auth_header {
            Some(auth_header) => {
                hasher.update(&[1]);
                hash_field(&mut hasher, auth_header.as_bytes());
            }
            None => {
                hasher.update(&[0]);
            }
        }
        for (name, value) in headers {
            hash_field(&mut hasher, name.as_bytes());
            hash_field(&mut hasher, value);
        }
        Self {
            owner: owner.to_string(),
            uri: config.uri.to_string(),
            credentials: *hasher.finalize().as_bytes(),
        }
    }
}

fn hash_field(hasher: &mut blake3::Hasher, field: &[u8]) {
    hasher.update(&(field.len() as u64).to_le_bytes());
    hasher.update(field);
}

struct Pooled {
    client: Arc<McpClient>,
    tools: Arc<Vec<Tool>>,
    last_used: Instant,
}

static POOL: LazyLock<Mutex<HashMap<PoolKey, Pooled>>> = LazyLock::new(Default::default);

fn alive(client: &McpClient) -> bool {
    !client.is_closed() && !client.peer().is_transport_closed()
}

fn fresh(entry: &Pooled, now: Instant) -> bool {
    now.saturating_duration_since(entry.last_used) <= MCP_POOL_IDLE_TTL && alive(&entry.client)
}

fn checkout(key: &PoolKey, now: Instant) -> Option<(Arc<McpClient>, Arc<Vec<Tool>>)> {
    let mut pool = POOL.lock().unwrap_or_else(PoisonError::into_inner);
    let entry = pool.get_mut(key)?;
    if !fresh(entry, now) {
        pool.remove(key);
        return None;
    }
    entry.last_used = now;
    Some((entry.client.clone(), entry.tools.clone()))
}

fn check_in(key: PoolKey, client: Arc<McpClient>, tools: Arc<Vec<Tool>>, now: Instant) {
    let mut pool = POOL.lock().unwrap_or_else(PoisonError::into_inner);
    pool.retain(|_, entry| fresh(entry, now));
    if pool.len() >= MCP_POOL_MAX_SERVERS
        && !pool.contains_key(&key)
        && let Some(oldest) = pool
            .iter()
            .min_by_key(|(_, entry)| entry.last_used)
            .map(|(key, _)| key.clone())
    {
        pool.remove(&oldest);
    }
    pool.insert(
        key,
        Pooled {
            client,
            tools,
            last_used: now,
        },
    );
}

/// A pooled connection one run uses. A transport failure drops it from the pool, so the next
/// run connects again.
pub struct PoolLease {
    key: PoolKey,
    client: Arc<McpClient>,
}

impl PoolLease {
    fn evict(&self) {
        let mut pool = POOL.lock().unwrap_or_else(PoisonError::into_inner);
        if pool
            .get(&self.key)
            .is_some_and(|entry| Arc::ptr_eq(&entry.client, &self.client))
        {
            pool.remove(&self.key);
        }
    }
}

/// Where a tool name the model sees is served.
#[derive(Clone)]
pub struct McpRoute {
    pub peer: ServerSink,
    pub server_tool_name: String,
    pub read_only: bool,
    lease: Option<Arc<PoolLease>>,
}

/// The connected servers of a run. The clients stay open while this lives.
#[derive(Default)]
pub struct McpServers {
    pub toolsets: Vec<(Vec<Tool>, ServerSink)>,
    pub routes: HashMap<String, McpRoute>,
    _clients: Vec<Arc<McpClient>>,
}

#[derive(Clone, Copy)]
enum Registration<'a> {
    Http(&'a McpServerConfig),
    Editor(&'a EditorMcpConfig),
}

impl Registration<'_> {
    fn label(&self) -> String {
        match self {
            Registration::Http(config) => config.uri.clone(),
            Registration::Editor(config) => format!("{} ({})", config.editor, config.element_ref),
        }
    }

    fn tool_filter(&self) -> Option<&HashSet<String>> {
        match self {
            Registration::Http(config) => config.tool_filter.as_ref(),
            Registration::Editor(config) => config.tool_filter.as_ref(),
        }
    }
}

struct Opened {
    client: Arc<McpClient>,
    tools: Arc<Vec<Tool>>,
    lease: Option<Arc<PoolLease>>,
    notes: Vec<(String, LogLevel)>,
}

fn client_info() -> ClientInfo {
    let mut implementation = Implementation::new("Flow-Like", "alpha");
    implementation.website_url = Some("https://flow-like.com".to_string());
    ClientInfo::new(ClientCapabilities::default(), implementation)
}

/// Pooled connections never cross apps or users. A context without that identity does not pool.
fn pool_owner(context: &ExecutionContext) -> Option<String> {
    context
        .execution_cache
        .as_ref()
        .map(|cache| format!("{}\u{1f}{}", cache.app_id, cache.sub))
}

/// Connects every MCP server of `agent`, at most [`MCP_CONNECT_CONCURRENCY`] at a time. Tool
/// names are made unique in registration order, so the tool list does not depend on which
/// server answered first.
pub async fn connect_servers(context: &mut ExecutionContext, agent: &Agent) -> McpServers {
    let registrations: Vec<Registration> = agent
        .mcp_servers
        .iter()
        .map(Registration::Http)
        .chain(agent.editor_mcp_servers.iter().map(Registration::Editor))
        .collect();
    let mut servers = McpServers::default();
    if registrations.is_empty() {
        return servers;
    }

    let info = client_info();
    let owner = pool_owner(context);
    let opened: Vec<Result<Opened, String>> = {
        let context = &*context;
        let opening: Vec<_> = registrations
            .iter()
            .map(|registration| open(context, *registration, &info, owner.as_deref()))
            .collect();
        futures::stream::iter(opening)
            .buffered(MCP_CONNECT_CONCURRENCY)
            .collect()
            .await
    };

    for (server_index, (registration, opened)) in registrations.iter().zip(opened).enumerate() {
        let label = registration.label();
        let opened = match opened {
            Ok(opened) => opened,
            Err(error) => {
                context.log_message(&error, LogLevel::Error);
                continue;
            }
        };
        for (note, level) in &opened.notes {
            context.log_message(note, *level);
        }
        if opened.tools.is_empty() {
            context.log_message(
                &format!("No tools available from MCP server {}", label),
                LogLevel::Warn,
            );
            continue;
        }
        let mut tools: Vec<Tool> = match registration.tool_filter() {
            Some(filter) => opened
                .tools
                .iter()
                .filter(|tool| filter.contains(&*tool.name))
                .cloned()
                .collect(),
            None => opened.tools.as_ref().clone(),
        };
        if tools.is_empty() {
            context.log_message(
                &format!("No matching tools after filtering for MCP server {}", label),
                LogLevel::Warn,
            );
            continue;
        }

        let peer = opened.client.peer().to_owned();
        // A colliding name is namespaced so the model-facing name keeps routing to the server
        // that serves it; a name that still collides is dropped rather than misrouted.
        tools.retain_mut(|tool| {
            let server_tool_name = tool.name.to_string();
            let mut registered_name = server_tool_name.clone();
            if servers.routes.contains_key(&registered_name) {
                let namespaced = format!("srv{server_index}_{server_tool_name}");
                if servers.routes.contains_key(&namespaced) {
                    context.log_message(
                        &format!(
                            "Skipping MCP tool '{}' from server {}: name collides even after namespacing",
                            server_tool_name, label
                        ),
                        LogLevel::Warn,
                    );
                    return false;
                }
                context.log_message(
                    &format!(
                        "Namespacing colliding MCP tool '{}' from server {} as '{}'",
                        server_tool_name, label, namespaced
                    ),
                    LogLevel::Warn,
                );
                tool.name = namespaced.clone().into();
                registered_name = namespaced;
            }
            let read_only = tool
                .annotations
                .as_ref()
                .and_then(|annotations| annotations.read_only_hint)
                .unwrap_or(false);
            servers.routes.insert(
                registered_name,
                McpRoute {
                    peer: peer.clone(),
                    server_tool_name,
                    read_only,
                    lease: opened.lease.clone(),
                },
            );
            true
        });
        if tools.is_empty() {
            continue;
        }
        servers.toolsets.push((tools, peer));
        servers._clients.push(opened.client);
    }
    servers
}

async fn open(
    context: &ExecutionContext,
    registration: Registration<'_>,
    info: &ClientInfo,
    owner: Option<&str>,
) -> Result<Opened, String> {
    let label = registration.label();
    match registration {
        Registration::Http(config) => open_http(context, config, info, owner, &label).await,
        Registration::Editor(config) => {
            let transport = crate::agent::editor_mcp::EditorMcpTransport::new(context, config)
                .map_err(|error| format!("Failed to connect to editor {}: {}", label, error))?;
            let client = connected(
                tokio::time::timeout(MCP_CONNECT_TIMEOUT, info.clone().serve(transport)).await,
                &label,
            )?;
            let listed = list_tools(&client, &label).await;
            Ok(Opened {
                client: Arc::new(client),
                tools: Arc::new(listed.tools),
                lease: None,
                notes: listed.notes,
            })
        }
    }
}

async fn open_http(
    context: &ExecutionContext,
    config: &McpServerConfig,
    info: &ClientInfo,
    owner: Option<&str>,
    label: &str,
) -> Result<Opened, String> {
    let transport_config = crate::agent::mcp_transport_config_for_execution(config, context)
        .await
        .map_err(|error| format!("Failed to authorize MCP server {}: {}", label, error))?;
    let key = owner.map(|owner| PoolKey::new(owner, &transport_config));
    if let Some(key) = &key
        && let Some((client, tools)) = checkout(key, Instant::now())
    {
        return Ok(Opened {
            lease: Some(Arc::new(PoolLease {
                key: key.clone(),
                client: client.clone(),
            })),
            notes: vec![(
                format!(
                    "Reusing the open connection to MCP server {} ({} tools)",
                    label,
                    tools.len()
                ),
                LogLevel::Debug,
            )],
            client,
            tools,
        });
    }

    let transport = crate::agent::mcp_http::transport(transport_config)
        .map_err(|error| format!("Failed to configure MCP server {}: {}", label, error))?;
    let client = Arc::new(connected(
        tokio::time::timeout(MCP_CONNECT_TIMEOUT, info.clone().serve(transport)).await,
        label,
    )?);
    let listed = list_tools(&client, label).await;
    let tools = Arc::new(listed.tools);
    let lease = match key {
        Some(key) if listed.complete && !tools.is_empty() => {
            check_in(key.clone(), client.clone(), tools.clone(), Instant::now());
            Some(Arc::new(PoolLease {
                key,
                client: client.clone(),
            }))
        }
        _ => None,
    };
    Ok(Opened {
        client,
        tools,
        lease,
        notes: listed.notes,
    })
}

fn connected<E: std::fmt::Display>(
    result: Result<Result<McpClient, E>, tokio::time::error::Elapsed>,
    label: &str,
) -> Result<McpClient, String> {
    match result {
        Ok(Ok(client)) => Ok(client),
        Ok(Err(error)) => Err(format!(
            "Failed to connect to MCP server {}: {}",
            label, error
        )),
        Err(_) => Err(format!(
            "Timed out connecting to MCP server {} after {:?}",
            label, MCP_CONNECT_TIMEOUT
        )),
    }
}

struct Listed {
    tools: Vec<Tool>,
    /// Every page arrived and the list was not cut at the cap.
    complete: bool,
    notes: Vec<(String, LogLevel)>,
}

async fn list_tools(client: &McpClient, label: &str) -> Listed {
    let mut listed = Listed {
        tools: Vec::new(),
        complete: false,
        notes: Vec::new(),
    };
    let mut cursor: Option<PaginatedRequestParams> = None;
    loop {
        let response =
            match tokio::time::timeout(MCP_LIST_TOOLS_TIMEOUT, client.list_tools(cursor.clone()))
                .await
            {
                Ok(Ok(response)) => response,
                Ok(Err(error)) => {
                    listed.notes.push((
                        format!("Failed to fetch tools from MCP server {}: {}", label, error),
                        LogLevel::Error,
                    ));
                    return listed;
                }
                Err(_) => {
                    listed.notes.push((
                        format!(
                            "Timed out fetching tools from MCP server {} after {:?}",
                            label, MCP_LIST_TOOLS_TIMEOUT
                        ),
                        LogLevel::Error,
                    ));
                    return listed;
                }
            };
        listed.tools.extend(response.tools);
        if listed.tools.len() >= MCP_MAX_TOOLS_PER_SERVER {
            listed.tools.truncate(MCP_MAX_TOOLS_PER_SERVER);
            listed.notes.push((
                format!(
                    "MCP server {} exposed more than {} tools; truncating the tool list",
                    label, MCP_MAX_TOOLS_PER_SERVER
                ),
                LogLevel::Warn,
            ));
            return listed;
        }
        match response.next_cursor {
            Some(next) => {
                cursor = Some(PaginatedRequestParams::default().with_cursor(Some(next)));
            }
            None => {
                listed.complete = true;
                return listed;
            }
        }
    }
}

/// Calls the tool. Needs no execution context, so calls of one round can run side by side.
pub async fn call(route: &McpRoute, arguments: &Value) -> McpCallResult {
    let mut params = CallToolRequestParams::new(route.server_tool_name.clone());
    params.arguments = arguments.as_object().cloned();
    tokio::time::timeout(MCP_CALL_TOOL_TIMEOUT, route.peer.call_tool(params)).await
}

struct EarlyCall {
    ordinal: usize,
    name: String,
    arguments: Value,
    started: Instant,
}

/// Read-only MCP calls started while the model still streams its reply. A call starts only when
/// every earlier call of the round started this way, so it never overtakes a call that may change
/// something. The provider's finished call decides whether an early result is used.
#[derive(Default)]
pub struct EarlyCalls {
    next: usize,
    blocked: bool,
    started: HashMap<String, EarlyCall>,
    running: FuturesUnordered<EarlyFuture>,
    finished: HashMap<String, McpCallResult>,
}

impl EarlyCalls {
    /// `routes` are the read-only tools a call may start early for.
    pub fn apply(&mut self, event: RoundEvent, routes: &HashMap<String, McpRoute>) {
        match event {
            RoundEvent::Ready(ordinal, ready) => self.offer(ordinal, ready, routes),
            RoundEvent::Revised(internal_call_id) => self.revise(&internal_call_id),
        }
    }

    fn offer(&mut self, ordinal: usize, ready: ReadyCall, routes: &HashMap<String, McpRoute>) {
        let route = routes.get(&ready.name).filter(|route| {
            route.read_only
                && !self.blocked
                && ordinal == self.next
                && self.started.len() < MAX_PARALLEL_TOOL_CALLS
        });
        let Some(route) = route.cloned() else {
            self.blocked = true;
            return;
        };
        self.next += 1;
        let internal_call_id = ready.internal_call_id.clone();
        let arguments = ready.arguments.clone();
        self.started.insert(
            ready.internal_call_id,
            EarlyCall {
                ordinal,
                name: ready.name,
                arguments: ready.arguments,
                started: Instant::now(),
            },
        );
        self.running.push(Box::pin(async move {
            let result = call(&route, &arguments).await;
            (internal_call_id, result)
        }));
        // Polling until nothing is ready sends the request; the reply arrives while the stream goes on.
        while let Some(Some((id, result))) = self.running.next().now_or_never() {
            self.finished.insert(id, result);
        }
    }

    /// The revised call may now change what later calls read, so their early results go too.
    fn revise(&mut self, internal_call_id: &str) {
        self.blocked = true;
        if let Some(revised) = self.started.get(internal_call_id).map(|call| call.ordinal) {
            self.started.retain(|_, call| call.ordinal < revised);
        }
    }

    pub fn is_running(&self) -> bool {
        !self.running.is_empty()
    }

    /// Waits until one running call finishes.
    pub async fn settle_one(&mut self) {
        if let Some((id, result)) = self.running.next().await {
            self.finished.insert(id, result);
        }
    }

    /// Whether the call started early with exactly this name and these arguments.
    pub fn covers(&self, internal_call_id: &str, name: &str, arguments: &Value) -> bool {
        self.started
            .get(internal_call_id)
            .is_some_and(|call| call.name == name && &call.arguments == arguments)
    }

    /// Waits for the running calls and returns the results of `wanted` (internal call id to the
    /// call's place in the round), each with the time it started.
    pub async fn results(
        mut self,
        wanted: HashMap<String, usize>,
    ) -> Vec<(usize, McpCallResult, Instant)> {
        while let Some((id, result)) = self.running.next().await {
            self.finished.insert(id, result);
        }
        wanted
            .into_iter()
            .filter_map(|(id, index)| {
                let started = self.started.get(&id)?.started;
                let result = self.finished.remove(&id)?;
                Some((index, result, started))
            })
            .collect()
    }
}

/// The tool result the model receives for a finished MCP call.
pub async fn output(
    context: &mut ExecutionContext,
    name: &str,
    route: &McpRoute,
    result: McpCallResult,
    deliver_images: bool,
    next_image_index: &mut usize,
) -> (Value, Vec<IndexedImage>) {
    match result {
        Ok(Ok(result)) => {
            let value = json::to_value(result)
                .unwrap_or_else(|_| json::json!({"message": "Tool executed"}));
            let (value, images) = tool_images::extract_tool_images(
                context,
                value,
                ToolResultOrigin::Mcp,
                deliver_images,
                next_image_index,
            )
            .await;
            let serialized = json::to_string(&value).unwrap_or_default();
            context.log_message(
                &format!(
                    "MCP tool '{}' returned successfully with result {}",
                    name, serialized
                ),
                LogLevel::Debug,
            );
            let byte_len = serialized.len();
            if byte_len > MCP_MAX_RESULT_BYTES {
                context.log_message(
                    &format!(
                        "MCP tool '{}' result of {} bytes exceeds cap {}; returning an error instead of overflowing context",
                        name, byte_len, MCP_MAX_RESULT_BYTES
                    ),
                    LogLevel::Warn,
                );
                return (
                    json::json!({
                        "error": format!(
                            "Tool result too large ({} bytes, limit {}). Ask the tool to return less data or paginate.",
                            byte_len, MCP_MAX_RESULT_BYTES
                        )
                    }),
                    Vec::new(),
                );
            }
            (value, images)
        }
        Ok(Err(error)) => {
            if matches!(
                error,
                ServiceError::TransportClosed | ServiceError::TransportSend(_)
            ) && let Some(lease) = &route.lease
            {
                lease.evict();
            }
            context.log_message(
                &format!("MCP tool '{}' call failed: {}", name, error),
                LogLevel::Error,
            );
            (json::json!({"error": format!("{}", error)}), Vec::new())
        }
        Err(_) => {
            context.log_message(
                &format!(
                    "MCP tool '{}' timed out after {:?}",
                    name, MCP_CALL_TOOL_TIMEOUT
                ),
                LogLevel::Error,
            );
            (
                json::json!({
                    "error": format!("Tool '{}' timed out after {:?}", name, MCP_CALL_TOOL_TIMEOUT)
                }),
                Vec::new(),
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use reqwest_mcp::header::{HeaderName, HeaderValue};

    fn config(token: Option<&str>, header: &str) -> StreamableHttpClientTransportConfig {
        let mut config = StreamableHttpClientTransportConfig::with_uri("https://mcp.example.test");
        config.auth_header = token.map(str::to_string);
        config.custom_headers = HashMap::from([(
            HeaderName::from_static("x-api-key"),
            HeaderValue::from_str(header).unwrap(),
        )]);
        config
    }

    #[test]
    fn connections_are_pooled_per_owner_and_credentials() {
        let key = PoolKey::new("app\u{1f}ada", &config(Some("a"), "k"));
        assert_eq!(key, PoolKey::new("app\u{1f}ada", &config(Some("a"), "k")));
        assert_ne!(key, PoolKey::new("app\u{1f}bob", &config(Some("a"), "k")));
        assert_ne!(key, PoolKey::new("app\u{1f}ada", &config(Some("b"), "k")));
        assert_ne!(key, PoolKey::new("app\u{1f}ada", &config(None, "k")));
        assert_ne!(
            key,
            PoolKey::new("app\u{1f}ada", &config(Some("a"), "other"))
        );
        assert!(checkout(&key, Instant::now()).is_none());
    }

    struct Recorder(tokio::sync::mpsc::UnboundedSender<Value>);

    impl rmcp::ServerHandler for Recorder {
        async fn call_tool(
            &self,
            request: CallToolRequestParams,
            _context: rmcp::service::RequestContext<rmcp::RoleServer>,
        ) -> Result<CallToolResult, rmcp::ErrorData> {
            let arguments = Value::Object(request.arguments.unwrap_or_default());
            let _ = self.0.send(arguments.clone());
            Ok(CallToolResult::success(vec![rmcp::model::Content::text(
                arguments.to_string(),
            )]))
        }
    }

    struct Server {
        client: RunningService<RoleClient, ()>,
        _server: RunningService<rmcp::RoleServer, Recorder>,
        calls: tokio::sync::mpsc::UnboundedReceiver<Value>,
    }

    impl Server {
        async fn start() -> Self {
            let (client_io, server_io) = tokio::io::duplex(64 * 1024);
            let (sender, calls) = tokio::sync::mpsc::unbounded_channel();
            let (server, client) =
                tokio::join!(Recorder(sender).serve(server_io), ().serve(client_io));
            Server {
                client: client.expect("test MCP client connects"),
                _server: server.expect("test MCP server starts"),
                calls,
            }
        }

        fn routes(&self) -> HashMap<String, McpRoute> {
            let route = |read_only| McpRoute {
                peer: self.client.peer().clone(),
                server_tool_name: "lookup".to_string(),
                read_only,
                lease: None,
            };
            HashMap::from([
                ("lookup".to_string(), route(true)),
                ("write".to_string(), route(false)),
            ])
        }

        async fn next_call(&mut self) -> Value {
            tokio::time::timeout(Duration::from_secs(5), self.calls.recv())
                .await
                .expect("the server got a call within 5 s")
                .expect("the server is running")
        }
    }

    fn ready(ordinal: usize, internal_call_id: &str, name: &str, q: u64) -> RoundEvent {
        RoundEvent::Ready(
            ordinal,
            ReadyCall {
                internal_call_id: internal_call_id.to_string(),
                id: internal_call_id.to_string(),
                name: name.to_string(),
                arguments: json::json!({ "q": q }),
            },
        )
    }

    #[tokio::test]
    async fn read_only_calls_start_while_streaming_until_another_call_comes() {
        let mut server = Server::start().await;
        let routes = server.routes();
        let mut early = EarlyCalls::default();

        early.apply(ready(0, "a", "lookup", 1), &routes);
        assert_eq!(server.next_call().await, json::json!({ "q": 1 }));
        early.apply(ready(1, "b", "lookup", 2), &routes);
        assert_eq!(server.next_call().await, json::json!({ "q": 2 }));
        early.apply(ready(2, "c", "write", 3), &routes);
        early.apply(ready(3, "d", "lookup", 4), &routes);

        assert!(early.covers("a", "lookup", &json::json!({ "q": 1 })));
        assert!(!early.covers("a", "lookup", &json::json!({ "q": 9 })));
        assert!(!early.covers("c", "write", &json::json!({ "q": 3 })));
        assert!(!early.covers("d", "lookup", &json::json!({ "q": 4 })));

        let mut results = early
            .results(HashMap::from([("a".to_string(), 0), ("b".to_string(), 1)]))
            .await;
        results.sort_by_key(|(index, _, _)| *index);
        let texts: Vec<(usize, String)> = results
            .into_iter()
            .map(|(index, result, _)| {
                let result = result.expect("in time").expect("call succeeds");
                let text = result.content[0].as_text().expect("text").text.clone();
                (index, text)
            })
            .collect();
        assert_eq!(
            texts,
            vec![(0, r#"{"q":1}"#.to_string()), (1, r#"{"q":2}"#.to_string())]
        );
        assert!(server.calls.try_recv().is_err());
    }

    #[tokio::test]
    async fn early_calls_stop_at_a_revision_or_a_call_out_of_order() {
        let mut server = Server::start().await;
        let routes = server.routes();

        let mut revised = EarlyCalls::default();
        revised.apply(ready(0, "a", "lookup", 1), &routes);
        revised.apply(ready(1, "b", "lookup", 2), &routes);
        revised.apply(RoundEvent::Revised("a".to_string()), &routes);
        revised.apply(ready(2, "c", "lookup", 3), &routes);
        assert!(!revised.covers("a", "lookup", &json::json!({ "q": 1 })));
        assert!(!revised.covers("b", "lookup", &json::json!({ "q": 2 })));
        assert!(!revised.covers("c", "lookup", &json::json!({ "q": 3 })));
        assert!(revised.results(HashMap::new()).await.is_empty());
        let mut seen = vec![server.next_call().await, server.next_call().await];
        seen.sort_by_key(|call| call["q"].as_u64());
        assert_eq!(seen, vec![json::json!({ "q": 1 }), json::json!({ "q": 2 })]);

        let mut out_of_order = EarlyCalls::default();
        out_of_order.apply(ready(1, "b", "lookup", 2), &routes);
        out_of_order.apply(ready(0, "a", "lookup", 1), &routes);
        assert!(!out_of_order.is_running());
        assert!(!out_of_order.covers("a", "lookup", &json::json!({ "q": 1 })));
        assert!(server.calls.try_recv().is_err());
    }
}
