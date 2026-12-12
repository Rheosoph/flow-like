//! Tool registry of the local MCP server. Each domain module returns its tools; handlers take the
//! JSON arguments the agent sent and return JSON. Offline apps go to the device's own stores,
//! online apps to the hub through the desktop's signed-in session.

mod admin;
mod apps;
mod boards;
mod bots;
mod catalog;
mod device_deploy;
mod device_setup;
mod devices;
mod events;
mod files;
mod flowscript;
mod guide;
mod hub_api;
mod models;
mod ontology;
mod packages;
mod pages;
mod profiles;
mod runs;
mod tables;
mod team;
mod templates;

use crate::functions::ai::{
    frontend_tool_bridge::FrontendToolContext,
    native_platform_tools::NativePlatformSession,
    native_tool_bridge::{self, NativeRunOptions},
};
use flow_like::flow::copilot::tool_spec::{PlatformToolSpec, ToolEffect, resolve_tool_effect};
use reqwest::Method;
use serde_json::{Map, Value, json};
use std::{collections::HashMap, future::Future, pin::Pin, sync::Arc};
use tauri::AppHandle;

pub(super) use super::ui_bridge;
pub(super) use crate::functions::ai::native_platform_tools::{
    boolean, err, limit, required, segment, string,
};

pub(super) type ToolFuture = Pin<Box<dyn Future<Output = Result<Value, String>> + Send>>;
pub(super) type Handler = Arc<dyn Fn(Ctx, Value) -> ToolFuture + Send + Sync>;

#[derive(Clone)]
pub(super) struct Ctx {
    pub(super) app: AppHandle,
    pub(super) request_id: String,
}

#[derive(Clone, Copy)]
pub(super) enum Effect {
    Read,
    Write,
    Destructive,
    /// Read or write depending on the call's `operation`, as the shared FlowPilot spec decides.
    ByOperation(PlatformToolSpec),
    /// An `operation` tool: the listed operations only read, every other one writes.
    ReadOps(&'static [&'static str]),
    /// A raw hub call: `GET` and `HEAD` read, every other method writes.
    ByMethod,
}

impl Effect {
    pub(super) fn read_only_for(&self, args: &Value) -> bool {
        match self {
            Self::Read => true,
            Self::Write | Self::Destructive => false,
            Self::ByOperation(spec) => resolve_tool_effect(spec, args) == ToolEffect::ReadOnly,
            Self::ReadOps(reads) => args
                .get("operation")
                .and_then(Value::as_str)
                .is_some_and(|operation| reads.contains(&operation)),
            Self::ByMethod => args
                .get("method")
                .and_then(Value::as_str)
                .is_some_and(|method| {
                    method.eq_ignore_ascii_case("GET") || method.eq_ignore_ascii_case("HEAD")
                }),
        }
    }

    pub(super) fn offers_reads(&self) -> bool {
        match self {
            Self::Read | Self::ByOperation(_) | Self::ByMethod => true,
            Self::ReadOps(reads) => !reads.is_empty(),
            Self::Write | Self::Destructive => false,
        }
    }
}

pub(super) struct Tool {
    pub(super) name: &'static str,
    pub(super) description: &'static str,
    pub(super) schema: Value,
    pub(super) effect: Effect,
    /// Results that can exceed an agent's default tool-output cap (FlowScript, guides, files).
    pub(super) large_result: bool,
    pub(super) handler: Handler,
}

impl Tool {
    pub(super) fn large(mut self) -> Self {
        self.large_result = true;
        self
    }
}

pub(super) fn tool<F, Fut>(
    name: &'static str,
    effect: Effect,
    description: &'static str,
    schema: Value,
    handler: F,
) -> Tool
where
    F: Fn(Ctx, Value) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Result<Value, String>> + Send + 'static,
{
    Tool {
        name,
        description,
        schema,
        effect,
        large_result: false,
        handler: Arc::new(move |ctx, args| Box::pin(handler(ctx, args))),
    }
}

pub(super) struct Registry {
    tools: Vec<Tool>,
    index: HashMap<&'static str, usize>,
}

impl Registry {
    pub(super) fn build() -> Self {
        let tools = [
            guide::tools(),
            apps::tools(),
            boards::tools(),
            flowscript::tools(),
            catalog::tools(),
            events::tools(),
            pages::tools(),
            files::tools(),
            tables::tools(),
            ontology::tools(),
            runs::tools(),
            admin::tools(),
            team::tools(),
            packages::tools(),
            templates::tools(),
            profiles::tools(),
            models::tools(),
            bots::tools(),
            devices::tools(),
            device_deploy::tools(),
            device_setup::tools(),
            hub_api::tools(),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>();
        let index = tools
            .iter()
            .enumerate()
            .map(|(position, tool)| (tool.name, position))
            .collect::<HashMap<_, _>>();
        debug_assert_eq!(index.len(), tools.len(), "duplicate local MCP tool name");
        Self { tools, index }
    }

    pub(super) fn get(&self, name: &str) -> Option<&Tool> {
        self.index.get(name).map(|position| &self.tools[*position])
    }

    pub(super) fn iter(&self) -> impl Iterator<Item = &Tool> {
        self.tools.iter()
    }
}

/// JSON Schema object with `additionalProperties: false`.
pub(super) fn object(properties: Value, required: &[&str]) -> Value {
    json!({
        "type": "object",
        "properties": properties,
        "required": required,
        "additionalProperties": false,
    })
}

/// Adds the `app_id` property every app-scoped tool takes.
pub(super) fn app_object(properties: Value, required: &[&str]) -> Value {
    let mut merged = Map::new();
    merged.insert(
        "app_id".into(),
        json!({"type": "string", "description": "App id from list_apps."}),
    );
    if let Value::Object(properties) = properties {
        merged.extend(properties);
    }
    let required = std::iter::once("app_id")
        .chain(required.iter().copied())
        .collect::<Vec<_>>();
    object(Value::Object(merged), &required)
}

/// Schema of an `operation` tool: `operation` is required and limited to `operations`; every
/// other property is optional here, and each operation's handler checks what it needs.
pub(super) fn operation_object(operations: &[&str], properties: Value) -> Value {
    let mut merged = Map::new();
    merged.insert(
        "operation".into(),
        json!({"type": "string", "enum": operations}),
    );
    if let Value::Object(properties) = properties {
        merged.extend(properties);
    }
    object(Value::Object(merged), &["operation"])
}

/// [`operation_object`] plus the required `app_id`.
pub(super) fn app_operation_object(operations: &[&str], properties: Value) -> Value {
    let mut schema = operation_object(operations, properties);
    schema["properties"]["app_id"] =
        json!({"type": "string", "description": "App id from list_apps."});
    schema["required"] = json!(["operation", "app_id"]);
    schema
}

pub(super) fn operation(args: &Value) -> Result<&str, String> {
    args.get("operation")
        .and_then(Value::as_str)
        .ok_or_else(|| "This tool requires operation.".to_owned())
}

pub(super) fn unknown_operation(tool: &str, operation: &str) -> String {
    format!("'{tool}' has no operation '{operation}'.")
}

/// Irreversible operations name their target twice: `confirm` must repeat it exactly, so a
/// mixed-up id fails instead of deleting the wrong thing.
pub(super) fn confirm(args: &Value, expected: &str, what: &str) -> Result<(), String> {
    match args.get("confirm").and_then(Value::as_str) {
        Some(given) if given == expected => Ok(()),
        Some(given) => Err(format!(
            "confirm '{given}' does not match the {what} '{expected}'; nothing was changed."
        )),
        None => Err(format!(
            "This cannot be undone. Repeat the {what} '{expected}' in confirm to go ahead."
        )),
    }
}

/// The current profile and signed-in account, for calls that target no single app.
pub(super) async fn session(ctx: &Ctx) -> Result<NativePlatformSession, String> {
    NativePlatformSession::new(&ctx.app, None).await
}

/// Like [`session`], but refuses when no account is signed in on the current profile.
pub(super) async fn signed_in_session(ctx: &Ctx) -> Result<NativePlatformSession, String> {
    let session = session(ctx).await?;
    if session.subject.is_none() {
        return Err("This needs a signed-in Flow-Like account on the current profile. Sign in in the desktop app and retry.".into());
    }
    Ok(session)
}

/// `path?key=value&…` with every value URL-encoded; `None` and empty values are left out.
pub(super) fn with_query(path: &str, query: &[(&str, Option<String>)]) -> String {
    let pairs = query
        .iter()
        .filter_map(|(key, value)| {
            value
                .as_deref()
                .filter(|value| !value.is_empty())
                .map(|value| format!("{key}={}", urlencoding::encode(value)))
        })
        .collect::<Vec<_>>();
    if pairs.is_empty() {
        path.to_owned()
    } else {
        format!("{path}?{}", pairs.join("&"))
    }
}

pub(super) fn optional_u64(args: &Value, key: &str) -> Option<u64> {
    args.get(key).and_then(Value::as_u64)
}

pub(super) fn optional_string(args: &Value, key: &str) -> Option<String> {
    string(args, key, key).map(str::to_owned)
}

pub(super) fn to_json(value: impl serde::Serialize) -> Result<Value, String> {
    serde_json::to_value(value).map_err(err)
}

/// The app a call targets, checked against the current profile, and where its data lives.
pub(super) struct AppTarget {
    pub(super) session: NativePlatformSession,
    pub(super) app_id: String,
    /// Offline (local-only) app: every read and write stays on this device.
    pub(super) local: bool,
}

impl AppTarget {
    pub(super) async fn resolve(ctx: &Ctx, args: &Value) -> Result<Self, String> {
        let session = NativePlatformSession::new(&ctx.app, None).await?;
        let app_id = session.app_id(args)?;
        let local = session.is_local(&app_id).await?;
        Ok(Self {
            session,
            app_id,
            local,
        })
    }

    pub(super) fn app(&self) -> AppHandle {
        self.session.app_handle.clone()
    }

    /// `apps/{app_id}{suffix}` on the hub. `suffix` starts with `/` or is empty.
    pub(super) async fn hub(
        &self,
        method: Method,
        suffix: &str,
        body: Option<&Value>,
    ) -> Result<Value, String> {
        self.session
            .request(
                method,
                &format!("apps/{}{suffix}", segment(&self.app_id)),
                body,
            )
            .await
    }
}

/// Runs one of FlowPilot's native tools under a throwaway run claim. The agent's harness owns
/// approvals, so the claim auto-approves; tools that need an interactive window stay unavailable.
pub(super) async fn native(ctx: &Ctx, tool: &str, args: &Value) -> Result<Value, String> {
    let run_id = format!("local-mcp-{}", flow_like_types::create_id());
    let _claim = native_tool_bridge::claim_run(
        &ctx.app,
        &run_id,
        NativeRunOptions {
            auto_approve: true,
            ..Default::default()
        },
    )
    .await?;
    let context = FrontendToolContext {
        run_id: Some(run_id),
        ..Default::default()
    };
    native_tool_bridge::execute(&ctx.app, tool, args, Some(&context), &ctx.request_id).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn every_tool_is_unique_and_takes_an_object_with_required_app_id() {
        let registry = Registry::build();
        let mut names = HashSet::new();
        for tool in registry.iter() {
            assert!(names.insert(tool.name), "duplicate tool {}", tool.name);
            assert!(!tool.description.trim().is_empty(), "{}", tool.name);
            assert_eq!(tool.schema["type"], "object", "{}", tool.name);
            assert!(tool.schema["properties"].is_object(), "{}", tool.name);
            let operation_tool = tool.schema["properties"].get("operation").is_some();
            if tool.schema["properties"].get("app_id").is_some() && !operation_tool {
                let required = tool.schema["required"].as_array();
                assert!(
                    required.is_some_and(|names| names.iter().any(|name| name == "app_id")),
                    "{} takes app_id but does not require it",
                    tool.name
                );
            }
        }
        for expected in [
            "list_apps",
            "get_flowscript",
            "apply_flowscript",
            "search_nodes",
            "write_file",
            "database",
            "ontology",
            "update_page",
            "upsert_event",
            "execute_event",
            "get_run_logs",
            "hub_api_search",
            "hub_api_call",
            "profiles",
            "profile_apps",
            "profile_home",
            "models",
            "bots",
            "bot_tasks",
            "bot_chat",
            "bot_turns",
            "bot_memory",
            "package_projects",
            "registry",
            "app_packages",
            "templates",
            "team",
            "roles",
            "suites",
            "app_admin",
            "devices",
            "device_control",
            "device_deploy",
            "device_setup",
        ] {
            assert!(registry.get(expected).is_some(), "missing {expected}");
        }
    }

    #[test]
    fn read_only_tokens_get_only_the_read_operations_of_shared_tools() {
        let registry = Registry::build();
        let effect = |name: &str| registry.get(name).map(|tool| tool.effect).unwrap();
        let read = |name: &str, operation: &str| {
            effect(name).read_only_for(&json!({ "operation": operation }))
        };
        assert!(read("database", "list_tables"));
        assert!(read("database", "query"));
        assert!(!read("database", "insert"));
        assert!(!read("database", "delete_table"));
        assert!(read("ontology", "get_schema"));
        assert!(!read("ontology", "delete_overlay"));
        assert!(!read("ontology_action", "invoke_action"));
        assert!(!effect("apply_flowscript").offers_reads());
        assert!(effect("get_flowscript").read_only_for(&json!({})));
        assert!(read("hub_api_search", "anything"));
        let call = effect("hub_api_call");
        assert!(call.read_only_for(&json!({"method": "GET"})));
        assert!(call.read_only_for(&json!({"method": "head"})));
        assert!(!call.read_only_for(&json!({"method": "DELETE"})));
        assert!(!call.read_only_for(&json!({})));
    }

    #[test]
    fn every_listed_read_is_an_operation_of_its_tool() {
        for tool in Registry::build().iter() {
            let Effect::ReadOps(reads) = tool.effect else {
                continue;
            };
            let operations = tool.schema["properties"]["operation"]["enum"]
                .as_array()
                .unwrap_or_else(|| panic!("{} lists reads but no operation enum", tool.name));
            for read in reads {
                assert!(
                    operations.iter().any(|operation| operation == read),
                    "{} lists read '{read}' that is not one of its operations",
                    tool.name
                );
            }
        }
    }

    #[test]
    fn operation_tools_read_only_for_their_listed_reads_and_confirm_targets() {
        let effect = Effect::ReadOps(&["list", "get"]);
        assert!(effect.offers_reads());
        assert!(effect.read_only_for(&json!({"operation": "list"})));
        assert!(!effect.read_only_for(&json!({"operation": "delete"})));
        assert!(!effect.read_only_for(&json!({})));
        assert!(!Effect::ReadOps(&[]).offers_reads());
        let schema = app_operation_object(&["list"], json!({"name": {"type": "string"}}));
        assert_eq!(schema["required"], json!(["operation", "app_id"]));
        assert_eq!(schema["properties"]["operation"]["enum"], json!(["list"]));
        assert!(confirm(&json!({"confirm": "b1"}), "b1", "bot id").is_ok());
        assert!(confirm(&json!({"confirm": "b2"}), "b1", "bot id").is_err());
        assert!(confirm(&json!({}), "b1", "bot id").is_err());
        assert_eq!(
            with_query("apps/a/team", &[("limit", Some("5".into())), ("q", None)]),
            "apps/a/team?limit=5"
        );
    }
}
