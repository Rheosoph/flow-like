//! What a bot's browser and computer on this device did since its last round, read through the
//! session cache and the machine its tool calls use.

use std::{sync::Arc, time::Duration};

use async_trait::async_trait;
use flow_like::{
    flow::copilot::BotRunContext,
    flow_like_model_provider::llm::ModelLogic,
    flow_like_storage::{
        contracts::column_metadata::ColumnReader, files::store::FlowLikeStore, lancedb::Connection,
    },
};
use flow_like_bot_tools::{KnowledgeEmbedder, Scope, SecretInfo};
use flow_like_types::{
    Result, anyhow, bot::BotCapability, data_classification::DataClassification,
    tokio_util::sync::CancellationToken,
};
use tauri::AppHandle;

use crate::functions::ai::{
    bot_tools::LocalMachine,
    frontend_tool_bridge::FrontendToolContext,
    native_bot_tools::{DesktopToolEnv, ToolHost, latest_sessions},
};

const DRAIN_LIMIT: Duration = Duration::from_secs(5);

/// A drain reads no app, model or secret.
struct NoHost;

#[async_trait]
impl ToolHost for NoHost {
    async fn store(&self, _app_id: &str) -> Result<FlowLikeStore> {
        Err(anyhow!("A surface drain reads no app storage"))
    }

    async fn tables(&self, _app_id: &str) -> Result<(Connection, ColumnReader)> {
        Err(anyhow!("A surface drain reads no tables"))
    }

    async fn model(&self) -> Result<Arc<dyn ModelLogic>> {
        Err(anyhow!("A surface drain uses no model"))
    }

    async fn embedder(&self) -> Result<Option<Arc<dyn KnowledgeEmbedder>>> {
        Ok(None)
    }

    async fn secret(&self, _name: &str) -> Result<Option<String>> {
        Ok(None)
    }

    async fn secrets(&self) -> Result<Vec<SecretInfo>> {
        Ok(Vec::new())
    }
}

/// The bot's workspace and nothing else: a drain reads no app files or tables.
fn drain_scope(bot: &BotRunContext) -> Scope {
    Scope {
        workspace: bot.workspace_app_id.clone(),
        apps: Vec::new(),
        storage: false,
        data_connections: false,
        classification: bot
            .classification
            .classification
            .unwrap_or(DataClassification::Internal),
    }
}

/// The bot's browser and computer, when a bot already used them in this process; nothing starts
/// for a drain.
#[cfg(any(target_os = "macos", windows, target_os = "linux"))]
fn machine_in_use(
    app: &AppHandle,
    bot_id: &str,
    conversation_id: Option<&str>,
    browser_use: bool,
    computer_use: bool,
) -> LocalMachine {
    if crate::functions::ai::bot_tools::view::running_machine_host().is_none() {
        return LocalMachine::default();
    }
    crate::functions::ai::bot_tools::local_machine(
        app,
        bot_id,
        conversation_id,
        browser_use,
        computer_use,
    )
}

#[cfg(not(any(target_os = "macos", windows, target_os = "linux")))]
fn machine_in_use(
    _app: &AppHandle,
    _bot_id: &str,
    _conversation_id: Option<&str>,
    _browser_use: bool,
    _computer_use: bool,
) -> LocalMachine {
    LocalMachine::default()
}

/// The surface changes of the bot this run serves, as one-line notes; empty outside a bot turn
/// or for a bot without a browser or computer.
pub(super) async fn drain(app: &AppHandle, context: Option<&FrontendToolContext>) -> Vec<String> {
    let Some(runtime) = context.and_then(|context| context.bot.as_ref()) else {
        return Vec::new();
    };
    let bot = &runtime.context;
    let browser_use = bot.has(BotCapability::BrowserUse);
    let computer_use = bot.has(BotCapability::ComputerUse);
    if !browser_use && !computer_use {
        return Vec::new();
    }
    let conversation_id = context.and_then(|context| context.conversation_id.as_deref());
    let env = DesktopToolEnv::new(
        Arc::new(NoHost),
        drain_scope(bot),
        latest_sessions(&bot.bot_id, conversation_id).unwrap_or_default(),
        CancellationToken::new(),
        false,
    )
    .with_machine(machine_in_use(
        app,
        &bot.bot_id,
        conversation_id,
        browser_use,
        computer_use,
    ));
    tokio::time::timeout(
        DRAIN_LIMIT,
        flow_like_bot_tools::browser::drain_surface_events(&env),
    )
    .await
    .unwrap_or_else(|_| {
        tracing::debug!("The bot's surface changes were not read in time");
        Vec::new()
    })
}
