use super::{
    auth::{self, Grant, TokenStore},
    tools::{Ctx, Registry, Tool},
};
use axum::{
    Router,
    http::request::Parts,
    middleware::{from_fn, from_fn_with_state},
};
use rmcp::{
    ErrorData, RoleServer, ServerHandler,
    model::{
        CallToolRequestParams, CallToolResult, Content, Implementation, ListToolsResult, Meta,
        PaginatedRequestParams, ServerCapabilities, ServerInfo, ToolAnnotations,
    },
    service::RequestContext,
    transport::streamable_http_server::{
        StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
    },
};
use serde_json::{Value, json};
use std::{net::Ipv4Addr, sync::Arc, time::Duration};
use tauri::AppHandle;
use tokio_util::sync::CancellationToken;

const MAX_RESULT_SIZE_META_KEY: &str = "anthropic/maxResultSizeChars";
const LARGE_RESULT_SIZE_CHARS: u64 = 500_000;
const SSE_KEEP_ALIVE: Duration = Duration::from_secs(15);

const INSTRUCTIONS: &str = "Flow-Like local MCP server: build and manage Flow-Like on this desktop, including offline (local-only) apps the hosted API cannot reach. Calls act as the desktop's current profile and signed-in account; app tools reach the apps in that profile. Offline apps are read and written on this device only; online apps are read from and written to the hub. \
Typical app loop: list_apps or create_app -> inspect_app -> list_boards -> get_flowscript -> flowscript_guide (read once per session) and search_nodes for exact node names -> check_flowscript -> apply_flowscript -> upsert_event (entry points, routes) and pages -> execute_event -> list_runs / get_run_logs. \
FlowScript apply is a reconcile: send back the whole document you read (or the scoped file/selection with its scope_anchors) with your edits, keeping every //@n anchor of code you did not delete. Removing nodes requires allow_deletions=true. Run check_flowscript before apply and fix every diagnostic. \
Beyond apps, tools with an `operation` field manage one area each: profiles (also the icon), profile_apps (add, pin, order, sidebar shortcuts), profile_home (landing page), models, bots and their tasks, chats, turns and memory, package_projects, registry (publish package versions), app_packages, templates, team, roles, suites, app_admin, devices, device_control, device_deploy (deploy and update apps on devices) and device_setup (pair a new device). Irreversible operations need `confirm` repeating the target's id. Device actions run through the open Flow-Like window and need that device's keys unlocked there: device_control unlock asks the person for the password in the window. Device passwords are typed by the person in the Flow-Like window, never passed through MCP; tell them to look at the window before such a call. \
For any online feature without a dedicated tool, find the endpoint with hub_api_search and call it with hub_api_call.";

#[derive(Clone)]
struct LocalMcpServer {
    app: AppHandle,
    tools: Arc<Registry>,
}

fn grant(context: &RequestContext<RoleServer>) -> Option<Grant> {
    context
        .extensions
        .get::<Parts>()
        .and_then(|parts| parts.extensions.get::<Grant>())
        .copied()
}

fn describe(tool: &Tool) -> rmcp::model::Tool {
    let annotations = ToolAnnotations::new()
        .read_only(matches!(tool.effect, super::tools::Effect::Read))
        .destructive(matches!(tool.effect, super::tools::Effect::Destructive))
        .open_world(false);
    let schema = match &tool.schema {
        Value::Object(schema) => schema.clone(),
        _ => serde_json::Map::from_iter([("type".to_owned(), json!("object"))]),
    };
    let described = rmcp::model::Tool::new(tool.name, tool.description, Arc::new(schema))
        .with_annotations(annotations);
    if tool.large_result {
        let mut meta = Meta::new();
        meta.0.insert(
            MAX_RESULT_SIZE_META_KEY.into(),
            LARGE_RESULT_SIZE_CHARS.into(),
        );
        described.with_meta(meta)
    } else {
        described
    }
}

/// Native tools report refusals as `{status: "error" | ...}` values; agents need them flagged.
fn reports_failure(value: &Value) -> bool {
    matches!(
        value.get("status").and_then(Value::as_str),
        Some(
            "error"
                | "failed"
                | "denied"
                | "unavailable"
                | "interaction_required"
                | "timeout"
                | "cancelled"
        )
    )
}

fn render(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        other => serde_json::to_string(other).unwrap_or_else(|_| other.to_string()),
    }
}

impl ServerHandler for LocalMcpServer {
    fn get_info(&self) -> ServerInfo {
        ServerInfo::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(
                Implementation::new("flow-like", env!("CARGO_PKG_VERSION"))
                    .with_title("Flow-Like Desktop"),
            )
            .with_instructions(INSTRUCTIONS)
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        let read_only = grant(&context).is_none_or(|grant| grant.read_only());
        let tools = self
            .tools
            .iter()
            .filter(|tool| !read_only || tool.effect.offers_reads())
            .map(describe)
            .collect();
        Ok(ListToolsResult::with_all_items(tools))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResult, ErrorData> {
        let name = request.name.to_string();
        let Some(tool) = self.tools.get(&name) else {
            return Err(ErrorData::invalid_params(
                format!("Unknown tool '{name}'."),
                None,
            ));
        };
        let args = Value::Object(request.arguments.unwrap_or_default());
        let read_only_grant = grant(&context).is_none_or(|grant| grant.read_only());
        if read_only_grant && !tool.effect.read_only_for(&args) {
            return Ok(CallToolResult::error(vec![Content::text(format!(
                "This access token is read-only; '{name}' would change data. Create a full-access token in Flow-Like Settings > Local MCP server."
            ))]));
        }
        let ctx = Ctx {
            app: self.app.clone(),
            request_id: format!("local-mcp-{}", flow_like_types::create_id()),
        };
        let mutating = !tool.effect.read_only_for(&args);
        let outcome = tokio::select! {
            outcome = (tool.handler)(ctx, args) => outcome,
            _ = context.ct.cancelled() => Err("The agent cancelled this call.".into()),
        };
        match outcome {
            Ok(value) => {
                let failed = reports_failure(&value);
                if mutating && !failed {
                    crate::utils::emit_to_ui(
                        &self.app,
                        "flowpilot://native-tool-completed",
                        json!({ "toolName": name, "runId": Value::Null }),
                    );
                }
                let content = vec![Content::text(render(&value))];
                Ok(if failed {
                    CallToolResult::error(content)
                } else {
                    CallToolResult::success(content)
                })
            }
            Err(message) => {
                tracing::debug!("Local MCP tool '{name}' failed: {message}");
                Ok(CallToolResult::error(vec![Content::text(message)]))
            }
        }
    }
}

pub(super) struct Running {
    pub(super) port: u16,
    shutdown: CancellationToken,
    task: tauri::async_runtime::JoinHandle<()>,
}

impl Running {
    pub(super) async fn stop(self) {
        self.shutdown.cancel();
        let _ = self.task.await;
    }
}

pub(super) async fn serve(
    app: AppHandle,
    tokens: Arc<TokenStore>,
    tools: Arc<Registry>,
    port: u16,
) -> Result<Running, String> {
    let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, port))
        .await
        .map_err(|error| format!("Port {port} on 127.0.0.1 is unavailable: {error}"))?;
    let mut config = StreamableHttpServerConfig::default();
    config.stateful_mode = true;
    config.sse_keep_alive = Some(SSE_KEEP_ALIVE);
    config.allowed_origins = vec![
        format!("http://127.0.0.1:{port}"),
        format!("http://localhost:{port}"),
    ];
    let shutdown = config.cancellation_token.clone();
    let service: StreamableHttpService<LocalMcpServer, LocalSessionManager> =
        StreamableHttpService::new(
            move || {
                Ok(LocalMcpServer {
                    app: app.clone(),
                    tools: tools.clone(),
                })
            },
            Default::default(),
            config,
        );
    let router = Router::new()
        .nest_service("/mcp", service)
        .layer(from_fn(
            crate::functions::ai::copilot::validate_mcp_session_start,
        ))
        .layer(from_fn_with_state(tokens, auth::require_token));
    let stop = shutdown.clone();
    let task = tauri::async_runtime::spawn(async move {
        if let Err(error) = axum::serve(listener, router)
            .with_graceful_shutdown(async move { stop.cancelled_owned().await })
            .await
        {
            tracing::warn!("Local MCP server stopped: {error}");
        }
    });
    tracing::info!("Local MCP server listening on http://127.0.0.1:{port}/mcp");
    Ok(Running {
        port,
        shutdown,
        task,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_refusals_are_flagged_as_errors() {
        assert!(reports_failure(&json!({"status": "error", "message": "x"})));
        assert!(reports_failure(&json!({"status": "unavailable"})));
        assert!(!reports_failure(&json!({"status": "ok"})));
        assert!(!reports_failure(&json!(["a"])));
        assert!(!reports_failure(&json!("plain text")));
    }
}
