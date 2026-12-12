//! A local MCP server coding agents (Claude Code, Codex, Cursor, …) use to build Flow-Like apps,
//! offline apps included. Desktop only, off until enabled in Settings, bound to 127.0.0.1, and
//! every request carries one of the bearer tokens the person created there.

mod auth;
mod commands;
mod server;
mod tools;
mod ui_bridge;

pub use commands::*;

use crate::{settings::LocalMcpSettings, state::TauriSettingsState};
use std::sync::Arc;
use tauri::{AppHandle, Manager};

pub struct LocalMcp {
    app: AppHandle,
    tokens: Arc<auth::TokenStore>,
    tools: Arc<tools::Registry>,
    running: tokio::sync::Mutex<Option<server::Running>>,
    last_error: std::sync::Mutex<Option<String>>,
}

pub fn start(app: &AppHandle) {
    let mcp = Arc::new(LocalMcp {
        app: app.clone(),
        tokens: Arc::new(auth::TokenStore::new(app.clone())),
        tools: Arc::new(tools::Registry::build()),
        running: tokio::sync::Mutex::new(None),
        last_error: std::sync::Mutex::new(None),
    });
    app.manage(mcp.clone());
    tauri::async_runtime::spawn(async move { mcp.reconcile().await });
}

impl LocalMcp {
    async fn settings(&self) -> Result<LocalMcpSettings, String> {
        let settings = TauriSettingsState::construct(&self.app)
            .await
            .map_err(|error| error.to_string())?;
        Ok(settings.lock().await.local_mcp.clone())
    }

    fn set_error(&self, error: Option<String>) {
        if let Ok(mut last) = self.last_error.lock() {
            *last = error;
        }
    }

    fn error(&self) -> Option<String> {
        self.last_error.lock().ok().and_then(|last| last.clone())
    }

    async fn running_port(&self) -> Option<u16> {
        self.running
            .lock()
            .await
            .as_ref()
            .map(|running| running.port)
    }

    /// Brings tokens and the listener in line with the saved settings.
    async fn reconcile(&self) {
        let config = match self.settings().await {
            Ok(config) => config,
            Err(error) => {
                self.set_error(Some(error));
                return;
            }
        };
        self.tokens.replace(config.tokens.clone());
        let mut running = self.running.lock().await;
        if config.enabled && running.as_ref().is_some_and(|r| r.port == config.port) {
            return;
        }
        if let Some(previous) = running.take() {
            previous.stop().await;
        }
        if !config.enabled {
            self.set_error(None);
            return;
        }
        match server::serve(
            self.app.clone(),
            self.tokens.clone(),
            self.tools.clone(),
            config.port,
        )
        .await
        {
            Ok(started) => {
                *running = Some(started);
                self.set_error(None);
            }
            Err(error) => {
                tracing::warn!("Local MCP server did not start: {error}");
                self.set_error(Some(error));
            }
        }
    }
}
