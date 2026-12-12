use super::{LocalMcp, auth};
use crate::{
    settings::{LocalMcpAccess, LocalMcpSettings, LocalMcpToken, Settings},
    state::TauriSettingsState,
};
use serde::Serialize;
use std::sync::Arc;
use tauri::{AppHandle, State};

const MIN_PORT: u16 = 1024;
const MAX_TOKEN_NAME: usize = 80;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalMcpTokenView {
    id: String,
    name: String,
    client: String,
    access: LocalMcpAccess,
    hint: String,
    created_at: u64,
    last_used_at: Option<u64>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalMcpStatus {
    enabled: bool,
    port: u16,
    running: bool,
    url: String,
    error: Option<String>,
    tool_count: usize,
    tokens: Vec<LocalMcpTokenView>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalMcpCreatedToken {
    token: LocalMcpTokenView,
    secret: String,
    status: LocalMcpStatus,
}

fn view(mcp: &LocalMcp, token: &LocalMcpToken) -> LocalMcpTokenView {
    LocalMcpTokenView {
        id: token.id.clone(),
        name: token.name.clone(),
        client: token.client.clone(),
        access: token.access,
        hint: token.hint.clone(),
        created_at: token.created_at,
        last_used_at: mcp.tokens.last_used(&token.id).or(token.last_used_at),
    }
}

async fn status(mcp: &LocalMcp) -> Result<LocalMcpStatus, String> {
    let config = mcp.settings().await?;
    let running = mcp.running_port().await == Some(config.port) && config.enabled;
    Ok(LocalMcpStatus {
        enabled: config.enabled,
        port: config.port,
        running,
        url: format!("http://127.0.0.1:{}/mcp", config.port),
        error: mcp.error(),
        tool_count: mcp.tools.iter().count(),
        tokens: config.tokens.iter().map(|token| view(mcp, token)).collect(),
    })
}

async fn update<T>(
    app: &AppHandle,
    change: impl FnOnce(&mut LocalMcpSettings) -> Result<T, String>,
) -> Result<T, String> {
    let settings = TauriSettingsState::construct(app)
        .await
        .map_err(|error| error.to_string())?;
    let mut settings = settings.lock().await;
    let result = change(&mut settings.local_mcp)?;
    Settings::try_serialize(&settings)
        .map_err(|error| format!("Could not save settings: {error}"))?;
    Ok(result)
}

pub(super) async fn record_last_used(app: &AppHandle, id: &str, at: u64) -> Result<(), String> {
    update(app, |config| {
        if let Some(token) = config.tokens.iter_mut().find(|token| token.id == id) {
            token.last_used_at = Some(at);
        }
        Ok(())
    })
    .await
}

#[tauri::command]
pub async fn local_mcp_status(mcp: State<'_, Arc<LocalMcp>>) -> Result<LocalMcpStatus, String> {
    status(&mcp).await
}

#[tauri::command]
pub async fn local_mcp_set_enabled(
    app_handle: AppHandle,
    mcp: State<'_, Arc<LocalMcp>>,
    enabled: bool,
) -> Result<LocalMcpStatus, String> {
    update(&app_handle, |config| {
        config.enabled = enabled;
        Ok(())
    })
    .await?;
    mcp.reconcile().await;
    status(&mcp).await
}

#[tauri::command]
pub async fn local_mcp_set_port(
    app_handle: AppHandle,
    mcp: State<'_, Arc<LocalMcp>>,
    port: u16,
) -> Result<LocalMcpStatus, String> {
    if port < MIN_PORT {
        return Err(format!("Choose a port from {MIN_PORT} to 65535."));
    }
    update(&app_handle, |config| {
        config.port = port;
        Ok(())
    })
    .await?;
    mcp.reconcile().await;
    status(&mcp).await
}

#[tauri::command]
pub async fn local_mcp_create_token(
    app_handle: AppHandle,
    mcp: State<'_, Arc<LocalMcp>>,
    name: String,
    client: String,
    access: LocalMcpAccess,
) -> Result<LocalMcpCreatedToken, String> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > MAX_TOKEN_NAME {
        return Err(format!(
            "Give the token a name of 1 to {MAX_TOKEN_NAME} characters."
        ));
    }
    let issued = auth::issue(name.to_owned(), client.trim().to_owned(), access);
    let record = issued.record.clone();
    update(&app_handle, move |config| {
        config.tokens.push(issued.record);
        Ok(())
    })
    .await?;
    mcp.reconcile().await;
    Ok(LocalMcpCreatedToken {
        token: view(&mcp, &record),
        secret: issued.secret,
        status: status(&mcp).await?,
    })
}

#[tauri::command]
pub async fn local_mcp_revoke_token(
    app_handle: AppHandle,
    mcp: State<'_, Arc<LocalMcp>>,
    id: String,
) -> Result<LocalMcpStatus, String> {
    update(&app_handle, |config| {
        let before = config.tokens.len();
        config.tokens.retain(|token| token.id != id);
        if config.tokens.len() == before {
            return Err(format!("No access token with id '{id}'."));
        }
        Ok(())
    })
    .await?;
    mcp.reconcile().await;
    status(&mcp).await
}

/// The main window's side of [`super::ui_bridge::call`]: `ack` on receipt, then `ok` or `error`.
#[tauri::command]
pub async fn local_mcp_ui_respond(
    request_id: String,
    phase: String,
    value: Option<serde_json::Value>,
    message: Option<String>,
) -> Result<bool, String> {
    Ok(match phase.as_str() {
        "ack" => super::ui_bridge::acknowledge(&request_id),
        "ok" => super::ui_bridge::answer(&request_id, Ok(value.unwrap_or_default())),
        "error" => super::ui_bridge::answer(
            &request_id,
            Err(message.unwrap_or_else(|| "The Flow-Like window reported a failure.".into())),
        ),
        other => return Err(format!("Unknown local MCP answer phase '{other}'.")),
    })
}
