//! Signing an MCP server in with OAuth, with nothing configured on the hub. The server names its
//! authorization server; the executor discovers it and registers Flow-Like as a client there; the
//! owner signs in at that server, and the app brings the code back once. The sign-in in between
//! travels sealed through the app, so no row ever holds a half-finished sign-in.

use axum::{
    Extension, Json,
    extract::{Path, State},
    http::StatusCode,
};
use chrono::Utc;
use flow_like_bot_tools::services::mcp_auth::{Discovery, OAuthClient, authorize_url, pkce};
use flow_like_types::bot_connector::{
    BotConnector, ConnectorKind, ConnectorPolicy, ConnectorSignIn, FinishConnectorSignIn,
    MAX_CLIENT_ID_CHARS, StartConnectorSignIn, validate_label, validate_redirect_uri,
    validate_sign_in_state,
};
use sea_orm::{ActiveModelTrait, ActiveValue::Set};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use super::{
    BotConnectorSchema, NewConnector, create_in, info, invalid, label_free, owned_connector,
    refresh_tool_list, url_of,
};
use crate::bot_tools::mcp_oauth::{self, AUTH_MCP_OAUTH, CodeExchange, McpGrant};
use crate::routes::bots::{lock_bot, owned_bot};
use crate::{entity::bot_connector, error::ApiError, middleware::jwt::AppUser, state::AppState};

const PENDING_KIND: &str = "mcp_connector_sign_in";
const PENDING_SECONDS: i64 = 15 * 60;
const MAX_CODE_CHARS: usize = 4_096;
const MAX_PENDING_CHARS: usize = 64 * 1024;
const SIGN_IN_FAILED: &str = "BOT_CONNECTOR_SIGN_IN_FAILED";

/// Documentation shape of [`ConnectorSignIn`].
#[derive(Serialize, ToSchema)]
pub struct ConnectorSignInSchema {
    /// Open this in a browser to sign in at the server's authorization server.
    pub authorize_url: String,
    /// Hand this back unchanged to finish the sign-in; it expires after 15 minutes.
    pub pending: String,
    pub issuer: String,
    pub scopes: Vec<String>,
}

/// A sign-in between its start and its finish, sealed with the server's key.
#[derive(Serialize, Deserialize)]
struct Pending {
    kind: String,
    owner: String,
    bot_id: String,
    connector_id: Option<String>,
    label: String,
    url: String,
    policy: Option<ConnectorPolicy>,
    state: String,
    redirect_uri: String,
    verifier: String,
    discovery: Discovery,
    client: OAuthClient,
    expires_at: i64,
}

fn sign_in_failed(message: String) -> ApiError {
    ApiError::coded(StatusCode::BAD_REQUEST, SIGN_IN_FAILED, message)
}

fn client_id_of(raw: Option<&str>) -> Result<Option<String>, ApiError> {
    match raw.map(str::trim).filter(|id| !id.is_empty()) {
        Some(id)
            if id.chars().count() > MAX_CLIENT_ID_CHARS || id.chars().any(char::is_control) =>
        {
            Err(invalid(format!(
                "A client id has at most {MAX_CLIENT_ID_CHARS} characters and no control characters"
            )))
        }
        other => Ok(other.map(str::to_string)),
    }
}

fn seal(state: &AppState, pending: &Pending) -> Result<String, ApiError> {
    let json = serde_json::to_string(pending)
        .map_err(|error| ApiError::internal(format!("Cannot encode the sign-in: {error}")))?;
    Ok(crate::utils::crypto::encrypt_secret(
        &json,
        &state.encryption_key,
    ))
}

fn open(state: &AppState, sealed: &str) -> Result<Pending, ApiError> {
    let unreadable = || invalid("This sign-in is unreadable; start it again");
    if sealed.len() > MAX_PENDING_CHARS {
        return Err(unreadable());
    }
    let pending = crate::utils::crypto::decrypt_secret(sealed.trim(), &state.encryption_key)
        .and_then(|json| serde_json::from_str::<Pending>(&json).ok())
        .ok_or_else(unreadable)?;
    if pending.kind != PENDING_KIND {
        return Err(unreadable());
    }
    Ok(pending)
}

#[utoipa::path(
    post,
    path = "/bots/{bot_id}/connectors/sign-in",
    tag = "Bots",
    description = "Starts signing an MCP server in with OAuth, without any setup on the hub: the server is asked where to sign in, Flow-Like registers itself there as a client, and you get the address to sign in at. Give label and url for a new server, or connector_id to sign an existing one in again.",
    params(("bot_id" = String, Path, description = "Your bot's id")),
    request_body(content = Object, description = "connector_id, or label and url (https); redirect_uri (the app's /thirdparty/callback), state (the app's own), client_id (only for a server that lets no client register itself), default_policy"),
    responses(
        (status = 200, description = "Where to sign in, and the sealed sign-in to hand back when the server redirects", body = ConnectorSignInSchema),
        (status = 400, description = "The label, URL, redirect URI or state is invalid; or BOT_CONNECTOR_SIGN_IN_FAILED: the server does not sign in with OAuth, or refused the registration (the message says why)"),
        (status = 401, description = "Not signed in"),
        (status = 404, description = "You have no such bot or connector"),
        (status = 409, description = "The label is taken")
    ),
    security(("bearer_auth" = []))
)]
#[tracing::instrument(
    name = "POST /bots/{bot_id}/connectors/sign-in",
    skip(state, user, body)
)]
pub async fn start_connector_sign_in(
    State(state): State<AppState>,
    Extension(user): Extension<AppUser>,
    Path(bot_id): Path<String>,
    Json(body): Json<StartConnectorSignIn>,
) -> Result<Json<ConnectorSignIn>, ApiError> {
    let sub = user.sub()?;
    owned_bot(&state.db, &sub, &bot_id).await?;
    let redirect_uri = validate_redirect_uri(&body.redirect_uri).map_err(invalid)?;
    validate_sign_in_state(&body.state).map_err(invalid)?;
    let client_id = client_id_of(body.client_id.as_deref())?;
    let (label, url, previous) = match body.connector_id.as_deref() {
        Some(connector_id) => {
            let row = owned_connector(&state.db, &sub, &bot_id, connector_id).await?;
            if row.kind != ConnectorKind::Mcp.column() {
                return Err(invalid("Only an MCP server signs in with OAuth"));
            }
            let url = row
                .url
                .clone()
                .ok_or_else(|| invalid("The connector has no server URL"))?;
            let previous = (row.auth_kind == AUTH_MCP_OAUTH)
                .then(|| mcp_oauth::open_grant(&state, &row).ok())
                .flatten();
            (row.label, url, previous)
        }
        None => {
            let label =
                validate_label(body.label.as_deref().unwrap_or_default()).map_err(invalid)?;
            let url = url_of(
                body.url
                    .as_deref()
                    .ok_or_else(|| invalid("An MCP server needs a URL"))?,
            )?;
            label_free(&state.db, &bot_id, &label, None).await?;
            (label, url, None)
        }
    };
    let known = previous
        .as_ref()
        .filter(|_| client_id.is_none())
        .map(McpGrant::known_client);
    let prepared = mcp_oauth::prepare(&state, &sub, &bot_id, &url, &redirect_uri, client_id, known)
        .await
        .map_err(sign_in_failed)?;
    let client = match previous
        .filter(|grant| !prepared.registered && grant.client.client_id == prepared.client.client_id)
    {
        Some(grant) => grant.client,
        None => prepared.client,
    };
    let (verifier, challenge) = pkce();
    let authorize_url = authorize_url(
        &prepared.discovery,
        &client.client_id,
        &redirect_uri,
        &body.state,
        &challenge,
    )
    .map_err(sign_in_failed)?;
    let answer = ConnectorSignIn {
        authorize_url,
        pending: String::new(),
        issuer: prepared.discovery.server.issuer.clone(),
        scopes: prepared.discovery.scopes.clone(),
    };
    let pending = seal(
        &state,
        &Pending {
            kind: PENDING_KIND.to_string(),
            owner: sub,
            bot_id,
            connector_id: body.connector_id,
            label,
            url,
            policy: body.default_policy,
            state: body.state,
            redirect_uri,
            verifier,
            discovery: prepared.discovery,
            client,
            expires_at: Utc::now().timestamp() + PENDING_SECONDS,
        },
    )?;
    Ok(Json(ConnectorSignIn { pending, ..answer }))
}

#[utoipa::path(
    post,
    path = "/bots/{bot_id}/connectors/sign-in/finish",
    tag = "Bots",
    description = "Finishes signing an MCP server in with OAuth: the code the server's sign-in returned is traded for the bot's access, which stays sealed here, and the connector is attached (or signed in again) with the server's tools.",
    params(("bot_id" = String, Path, description = "Your bot's id")),
    request_body(content = Object, description = "pending (as the start returned it), state and code (from the redirect)"),
    responses(
        (status = 200, description = "The connector, signed in; its tool list is fetched when the server answers", body = BotConnectorSchema),
        (status = 400, description = "The sign-in is unreadable, expired or not this bot's, or BOT_CONNECTOR_SIGN_IN_FAILED: the server refused the code (the message says why)"),
        (status = 401, description = "Not signed in"),
        (status = 404, description = "You have no such bot or connector"),
        (status = 409, description = "BOT_CONNECTOR_LIMIT_REACHED or the label is taken")
    ),
    security(("bearer_auth" = []))
)]
#[tracing::instrument(
    name = "POST /bots/{bot_id}/connectors/sign-in/finish",
    skip(state, user, body)
)]
pub async fn finish_connector_sign_in(
    State(state): State<AppState>,
    Extension(user): Extension<AppUser>,
    Path(bot_id): Path<String>,
    Json(body): Json<FinishConnectorSignIn>,
) -> Result<Json<BotConnector>, ApiError> {
    let sub = user.sub()?;
    let pending = open(&state, &body.pending)?;
    if pending.owner != sub || pending.bot_id != bot_id || pending.state != body.state {
        return Err(invalid(
            "This sign-in belongs to another bot, person or attempt; start it again",
        ));
    }
    if pending.expires_at < Utc::now().timestamp() {
        return Err(invalid("This sign-in expired; start it again"));
    }
    let code = body.code.trim();
    if code.is_empty() || code.len() > MAX_CODE_CHARS {
        return Err(invalid("The sign-in returned no usable code"));
    }
    owned_bot(&state.db, &sub, &bot_id).await?;
    let tokens = mcp_oauth::exchange(
        &state,
        &sub,
        &bot_id,
        code,
        CodeExchange {
            token_endpoint: &pending.discovery.server.token_endpoint,
            client: &pending.client,
            resource: &pending.discovery.resource,
            redirect_uri: &pending.redirect_uri,
            verifier: &pending.verifier,
        },
    )
    .await
    .map_err(sign_in_failed)?;
    let grant = McpGrant {
        issuer: pending.discovery.server.issuer.clone(),
        token_endpoint: pending.discovery.server.token_endpoint.clone(),
        resource: pending.discovery.resource.clone(),
        client: pending.client.clone(),
        scopes: pending.discovery.scopes.clone(),
        handle: None,
        access_token: None,
        expires_at: None,
    };
    let grant = mcp_oauth::grant_from(&state, &sub, grant, tokens)
        .await
        .map_err(sign_in_failed)?;
    let sealed = mcp_oauth::seal_grant(&state, &grant).map_err(ApiError::internal)?;
    let stored = match &pending.connector_id {
        Some(connector_id) => {
            sign_in_again(&state, &sub, &pending, connector_id, &grant, sealed).await
        }
        None => attach(&state, &sub, &pending, &grant, sealed).await,
    };
    let row = match stored {
        Ok(row) => row,
        Err(error) => {
            mcp_oauth::forget(&state, &sub, &grant).await;
            return Err(error);
        }
    };
    let row = match refresh_tool_list(&state, &sub, row.clone()).await {
        Ok(refreshed) => refreshed,
        Err(error) => {
            tracing::warn!(%error, bot_id, "[bot_connectors] the tool list after a sign-in could not be fetched");
            row
        }
    };
    Ok(Json(info(row)?))
}

async fn attach(
    state: &AppState,
    sub: &str,
    pending: &Pending,
    grant: &McpGrant,
    sealed: String,
) -> Result<bot_connector::Model, ApiError> {
    let new = NewConnector {
        kind: ConnectorKind::Mcp,
        label: pending.label.clone(),
        url: Some(pending.url.clone()),
        provider_id: None,
        auth_kind: AUTH_MCP_OAUTH,
        auth_ref: Some(grant.issuer.clone()),
        grant_encrypted: Some(sealed),
        scopes: grant.scopes.clone(),
        policy: pending.policy.unwrap_or(ConnectorPolicy::Ask),
        calendar_url: None,
        calendars: None,
    };
    let (sub, bot_id) = (sub.to_string(), pending.bot_id.clone());
    state
        .transaction(|txn| {
            let (sub, bot_id, new) = (sub.clone(), bot_id.clone(), new.clone());
            Box::pin(async move {
                lock_bot(txn, &bot_id).await?;
                create_in(txn, &sub, &bot_id, new).await
            })
        })
        .await
}

async fn sign_in_again(
    state: &AppState,
    sub: &str,
    pending: &Pending,
    connector_id: &str,
    grant: &McpGrant,
    sealed: String,
) -> Result<bot_connector::Model, ApiError> {
    let row = owned_connector(&state.db, sub, &pending.bot_id, connector_id).await?;
    if row.url.as_deref() != Some(pending.url.as_str()) {
        return Err(invalid(
            "The connector's server changed during the sign-in; start it again",
        ));
    }
    let previous = (row.auth_kind == AUTH_MCP_OAUTH)
        .then(|| mcp_oauth::open_grant(state, &row).ok())
        .flatten()
        .filter(|previous| previous.handle.is_some() && previous.handle != grant.handle);
    let mut active: bot_connector::ActiveModel = row.into();
    active.auth_kind = Set(AUTH_MCP_OAUTH.to_string());
    active.auth_ref = Set(Some(grant.issuer.clone()));
    active.provider_id = Set(None);
    active.grant_encrypted = Set(Some(sealed));
    active.scopes = Set(serde_json::json!(grant.scopes));
    active.updated_at = Set(Utc::now().fixed_offset());
    let updated = active.update(&state.db).await?;
    if let Some(previous) = previous {
        mcp_oauth::forget(state, sub, &previous).await;
    }
    Ok(updated)
}
