//! The grants of MCP servers a bot's owner signed in to with OAuth. They live in the same
//! connection store as the hub providers' grants, so one replica refreshes a rotating grant at a
//! time; the provider is the server's own authorization server (`mcp:<issuer>`), and its token
//! endpoint comes from the sealed grant the sign-in pinned, not from hub configuration.

use std::future::Future;

use axum::http::StatusCode;
use flow_like_bot_tools::services::mcp_auth::{TokenFailure, TokenFailureKind, TokenSet};

use super::connections::{Connections, REFRESH_NOT_SENT};
use super::{OAuthProxyError, TokenResponse};
use crate::state::State;

/// Where an MCP grant was issued: its authorization server, client and token endpoint.
pub(crate) struct McpIssuer<'a> {
    pub issuer: &'a str,
    pub client_id: &'a str,
    pub token_endpoint: &'a str,
}

fn provider_id(issuer: &str) -> String {
    format!("mcp:{issuer}")
}

fn store<'a>(state: &'a State, owner: &'a str, at: &McpIssuer<'_>) -> Connections<'a> {
    Connections::new(
        &state.db,
        &state.encryption_key,
        &provider_id(at.issuer),
        at.client_id,
        at.token_endpoint,
        Some(owner),
    )
}

fn response_of(tokens: TokenSet) -> TokenResponse {
    TokenResponse {
        access_token: tokens.access_token,
        refresh_token: tokens.refresh_token,
        expires_in: tokens.expires_in,
        token_type: tokens.token_type,
        scope: tokens.scope,
        ..Default::default()
    }
}

fn proxy_error(failure: TokenFailure) -> OAuthProxyError {
    let code = match failure.kind {
        TokenFailureKind::NotSent => REFRESH_NOT_SENT,
        TokenFailureKind::Scope => "oauth_scope_rejected",
        TokenFailureKind::Config => "oauth_provider_rejected",
        TokenFailureKind::Grant | TokenFailureKind::Failed => "oauth_refresh_failed",
    };
    OAuthProxyError::coded(StatusCode::BAD_GATEWAY, code, failure.message)
}

/// Stores the tokens a code exchange returned; the handle names the grant from now on.
pub(crate) async fn adopt(
    state: &State,
    owner: &str,
    at: &McpIssuer<'_>,
    tokens: TokenSet,
) -> Result<String, String> {
    store(state, owner, at)
        .reauthorize(response_of(tokens))
        .await
        .map_err(|error| format!("The sign-in could not be stored: {}", error.message))
}

/// A current access token for the grant behind `handle`, refreshed through `refresh` when it
/// expired. The error is for the owner.
pub(crate) async fn access_token<F, Fut>(
    state: &State,
    owner: &str,
    at: &McpIssuer<'_>,
    handle: &str,
    refresh: F,
) -> Result<String, String>
where
    F: FnOnce(String) -> Fut,
    Fut: Future<Output = Result<TokenSet, TokenFailure>>,
{
    store(state, owner, at)
        .resolve(handle, |provider_refresh| async move {
            refresh(provider_refresh)
                .await
                .map(response_of)
                .map_err(proxy_error)
        })
        .await
        .map(|token| token.access_token)
        .map_err(|error| match error.code {
            "oauth_reauthorization_required" | "oauth_refresh_failed" => {
                "The sign-in expired or was revoked; the owner must sign in again".to_string()
            }
            "oauth_refresh_pending" => "The sign-in is being renewed; try again shortly".into(),
            _ => error.message,
        })
}

/// Deletes the grant behind `handle`.
pub(crate) async fn forget(state: &State, owner: &str, at: &McpIssuer<'_>, handle: &str) {
    if let Err(error) = store(state, owner, at).remove(handle).await {
        tracing::warn!(message = %error.message, "[bot_connectors] an MCP grant could not be deleted");
    }
}
