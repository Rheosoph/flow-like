//! Signs a local bot's MCP server in at the server's own authorization server (MCP
//! authorization: discovery, dynamic client registration, PKCE, the RFC 8707 resource), in this
//! process. The PKCE verifier never leaves this process: an open sign-in waits here until its
//! redirect returns, and is gone after a restart. The tokens are sealed with the connector in
//! the local store and go only to the connector's URL. An account bot signs in at the hub.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use flow_like_bot_tools::Environment;
use flow_like_bot_tools::services::{
    self, Credential,
    mcp_auth::{self, Discovery, Grant, KnownClient, OAuthClient, TokenFailureKind, TokenSet},
};
use flow_like_local_bots::McpSignInTarget;
use flow_like_types::bot_connector::{
    BotConnector, ConnectorAuth, ConnectorKind, ConnectorSignIn, FinishConnectorSignIn,
    MAX_CLIENT_ID_CHARS, StartConnectorSignIn, validate_redirect_uri, validate_sign_in_state,
};
use flow_like_types::{Result, anyhow, create_id};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager, State};

use crate::functions::local_bots::{LocalBots, on_store};

const PENDING_FOR: Duration = Duration::from_secs(15 * 60);
const MAX_PENDING: usize = 32;
const MAX_CODE_CHARS: usize = 4096;
const REFRESH_BEFORE_SECONDS: i64 = 60;

struct Pending {
    bot_id: String,
    state: String,
    target: McpSignInTarget,
    url: String,
    redirect_uri: String,
    verifier: String,
    discovery: Discovery,
    client: OAuthClient,
    started: Instant,
}

static PENDING: LazyLock<Mutex<HashMap<String, Pending>>> = LazyLock::new(Default::default);
static REFRESHING: LazyLock<Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>> =
    LazyLock::new(Default::default);

/// What the local store keeps sealed for an MCP server signed in with OAuth.
#[derive(Serialize, Deserialize)]
struct LocalGrant {
    token_endpoint: String,
    resource: String,
    client: OAuthClient,
    #[serde(default)]
    scopes: Vec<String>,
    access_token: String,
    #[serde(default)]
    refresh_token: Option<String>,
    #[serde(default)]
    expires_at: Option<i64>,
}

impl LocalGrant {
    fn new(discovery: &Discovery, client: OAuthClient, tokens: TokenSet) -> Self {
        let mut grant = Self {
            token_endpoint: discovery.server.token_endpoint.clone(),
            resource: discovery.resource.clone(),
            client,
            scopes: discovery.scopes.clone(),
            access_token: String::new(),
            refresh_token: None,
            expires_at: None,
        };
        grant.absorb(tokens);
        grant
    }

    /// Takes a token answer in; a refresh that names no new refresh token keeps the old one.
    fn absorb(&mut self, tokens: TokenSet) {
        self.access_token = tokens.access_token;
        if let Some(refresh) = tokens.refresh_token {
            self.refresh_token = Some(refresh);
        }
        self.expires_at = tokens
            .expires_in
            .map(|seconds| chrono::Utc::now().timestamp().saturating_add(seconds));
    }

    fn fresh(&self) -> bool {
        self.expires_at.is_none_or(|expiry| {
            expiry > chrono::Utc::now().timestamp() + REFRESH_BEFORE_SECONDS
        })
    }

    fn bearer(&self) -> Credential {
        Credential::authorization(format!("Bearer {}", self.access_token))
    }
}

fn failed(error: impl ToString) -> String {
    error.to_string()
}

async fn stored_grant(bots: &LocalBots, bot_id: &str, connector_id: &str) -> Result<LocalGrant> {
    let (bot_id, connector_id) = (bot_id.to_string(), connector_id.to_string());
    let sealed = on_store(bots, move |store| {
        store.connector_mcp_grant(&bot_id, &connector_id)
    })
    .await
    .map_err(|error| anyhow!(error.to_string()))?;
    serde_json::from_str(&sealed)
        .map_err(|error| anyhow!("The stored sign-in is unreadable; sign in again ({error})"))
}

async fn connector_of(
    bots: &LocalBots,
    bot_id: &str,
    connector_id: &str,
) -> std::result::Result<BotConnector, String> {
    let lookup = bot_id.to_string();
    on_store(bots, move |store| store.connectors(&lookup))
        .await
        .map_err(failed)?
        .into_iter()
        .find(|connector| connector.id == connector_id)
        .ok_or_else(|| format!("Bot '{bot_id}' has no connector '{connector_id}'"))
}

fn owner_client_id(request: &StartConnectorSignIn) -> std::result::Result<Option<&str>, String> {
    let client_id = request
        .client_id
        .as_deref()
        .map(str::trim)
        .filter(|id| !id.is_empty());
    if client_id.is_some_and(|id| {
        id.chars().count() > MAX_CLIENT_ID_CHARS || id.chars().any(char::is_control)
    }) {
        return Err(format!(
            "The client id has at most {MAX_CLIENT_ID_CHARS} characters and no control characters"
        ));
    }
    Ok(client_id)
}

/// Where the sign-in goes, the server's URL, and the sign-in it replaces (with its issuer).
async fn target_of(
    bots: &LocalBots,
    bot_id: &str,
    request: &StartConnectorSignIn,
) -> std::result::Result<(McpSignInTarget, String, Option<(String, LocalGrant)>), String> {
    if let Some(connector_id) = request.connector_id.clone() {
        let connector = connector_of(bots, bot_id, &connector_id).await?;
        if connector.kind != ConnectorKind::Mcp {
            return Err(format!(
                "'{}' is not an MCP server, so it cannot sign in with OAuth",
                connector.label
            ));
        }
        let url = connector
            .url
            .clone()
            .ok_or_else(|| format!("'{}' has no server URL", connector.label))?;
        let previous = match &connector.auth {
            ConnectorAuth::McpOauth { issuer } => stored_grant(bots, bot_id, &connector_id)
                .await
                .ok()
                .map(|grant| (issuer.clone(), grant)),
            _ => None,
        };
        let target = McpSignInTarget::Existing {
            connector_id,
            url: url.clone(),
        };
        return Ok((target, url, previous));
    }
    let url = request
        .url
        .as_deref()
        .map(str::trim)
        .filter(|url| !url.is_empty())
        .ok_or("An MCP server needs a URL")?
        .to_string();
    let (lookup, wanted) = (
        bot_id.to_string(),
        request.label.clone().unwrap_or_default(),
    );
    let label = on_store(bots, move |store| {
        store.check_new_connector(&lookup, &wanted)
    })
    .await
    .map_err(failed)?;
    let target = McpSignInTarget::New {
        label,
        url: url.clone(),
        default_policy: request.default_policy,
    };
    Ok((target, url, None))
}

/// Starts signing an MCP server in for a bot on this device: finds its authorization server,
/// registers a client unless the last sign-in's still fits, and returns the URL the person opens.
#[tauri::command]
pub async fn local_bot_connector_sign_in(
    bots: State<'_, LocalBots>,
    bot_id: String,
    request: StartConnectorSignIn,
) -> std::result::Result<ConnectorSignIn, String> {
    let redirect_uri = validate_redirect_uri(&request.redirect_uri)?;
    validate_sign_in_state(&request.state)?;
    let client_id = owner_client_id(&request)?;
    let (target, url, previous) = target_of(&bots, &bot_id, &request).await?;
    let known = previous.as_ref().map(|(issuer, grant)| KnownClient {
        issuer: issuer.clone(),
        client_id: grant.client.client_id.clone(),
        redirect_uris: grant.client.redirect_uris.clone(),
    });
    let prepared = mcp_auth::prepare(
        Environment::Local,
        &url,
        &redirect_uri,
        client_id,
        known.as_ref(),
    )
    .await?;
    let client = match previous {
        Some((_, grant))
            if client_id.is_none()
                && !prepared.registered
                && grant.client.client_id == prepared.client.client_id =>
        {
            grant.client
        }
        _ => prepared.client,
    };
    let (verifier, challenge) = mcp_auth::pkce();
    let authorize_url = mcp_auth::authorize_url(
        &prepared.discovery,
        &client.client_id,
        &redirect_uri,
        &request.state,
        &challenge,
    )?;
    let pending = format!("mcp_{}", create_id());
    let answer = ConnectorSignIn {
        authorize_url,
        pending: pending.clone(),
        issuer: prepared.discovery.server.issuer.clone(),
        scopes: prepared.discovery.scopes.clone(),
    };
    let mut waiting = PENDING
        .lock()
        .map_err(|_| "The open sign-ins are unavailable".to_string())?;
    waiting.retain(|_, open| open.started.elapsed() < PENDING_FOR);
    if waiting.len() >= MAX_PENDING {
        return Err("Too many sign-ins are open; finish one or wait 15 minutes".into());
    }
    waiting.insert(
        pending,
        Pending {
            bot_id,
            state: request.state,
            target,
            url,
            redirect_uri,
            verifier,
            discovery: prepared.discovery,
            client,
            started: Instant::now(),
        },
    );
    Ok(answer)
}

/// The open sign-in `id`, once: a wrong bot or state spends it too.
fn take_pending(id: &str, bot_id: &str, state: &str) -> std::result::Result<Pending, String> {
    let open = PENDING
        .lock()
        .map_err(|_| "The open sign-ins are unavailable".to_string())?
        .remove(id)
        .ok_or("This sign-in is unknown or expired; start it again")?;
    if open.bot_id != bot_id || open.state != state {
        return Err("This sign-in belongs to another request; start it again".into());
    }
    if open.started.elapsed() >= PENDING_FOR {
        return Err("This sign-in expired; start it again".into());
    }
    Ok(open)
}

/// Finishes a sign-in with the code its redirect returned: trades it for tokens, keeps them
/// sealed with the connector, and asks the server for its tools.
#[tauri::command]
pub async fn local_bot_connector_sign_in_finish(
    bots: State<'_, LocalBots>,
    bot_id: String,
    request: FinishConnectorSignIn,
) -> std::result::Result<BotConnector, String> {
    let open = take_pending(&request.pending, &bot_id, &request.state)?;
    let code = request.code.trim();
    if code.is_empty() || code.chars().count() > MAX_CODE_CHARS {
        return Err("The sign-in returned no usable code".into());
    }
    let tokens = mcp_auth::request_tokens(
        Environment::Local,
        &open.discovery.server.token_endpoint,
        &open.client,
        Some(&open.discovery.resource),
        Grant::Code {
            code,
            verifier: &open.verifier,
            redirect_uri: &open.redirect_uri,
        },
    )
    .await
    .map_err(|failure| format!("The server did not finish the sign-in: {failure}"))?;
    let grant = LocalGrant::new(&open.discovery, open.client, tokens);
    let authorization = grant.bearer();
    let sealed = serde_json::to_string(&grant).map_err(failed)?;
    let issuer = open.discovery.server.issuer;
    let owner = bot_id.clone();
    let connector = on_store(&bots, move |store| {
        store.attach_mcp_sign_in(&owner, open.target, &issuer, &sealed)
    })
    .await
    .map_err(failed)?;
    let listed = services::fetch_tools(&services::McpEndpoint {
        url: open.url,
        authorization: authorization.header().map(str::to_string),
        environment: Environment::Local,
    })
    .await;
    match listed {
        Ok(tools) => on_store(&bots, move |store| {
            store.set_connector_tools(&bot_id, &connector.id, tools)
        })
        .await
        .map_err(failed),
        Err(error) => {
            tracing::warn!(%error, connector = %connector.id, "Signed in, but the MCP server listed no tools");
            Ok(connector)
        }
    }
}

fn refresh_lock(connector_id: &str) -> Arc<tokio::sync::Mutex<()>> {
    REFRESHING
        .lock()
        .map(|mut locks| locks.entry(connector_id.to_string()).or_default().clone())
        .unwrap_or_default()
}

/// The `Authorization` value of a local bot's MCP server signed in with OAuth: the stored access
/// token while it is fresh, else a refreshed one (one refresh per connector at a time).
pub(crate) async fn local_authorization(
    app: &AppHandle,
    connector: &BotConnector,
) -> Result<Credential> {
    let bots = app
        .try_state::<LocalBots>()
        .ok_or_else(|| anyhow!("Bots on this device are unavailable"))?;
    let lock = refresh_lock(&connector.id);
    let _refreshing = lock.lock().await;
    let mut grant = stored_grant(&bots, &connector.bot_id, &connector.id)
        .await
        .map_err(|error| anyhow!("'{}': {error}", connector.label))?;
    if grant.fresh() {
        return Ok(grant.bearer());
    }
    let refresh_token = grant.refresh_token.clone().ok_or_else(|| {
        anyhow!(
            "The sign-in of '{}' expired; sign in to it again",
            connector.label
        )
    })?;
    let tokens = mcp_auth::request_tokens(
        Environment::Local,
        &grant.token_endpoint,
        &grant.client,
        Some(&grant.resource),
        Grant::Refresh {
            refresh_token: &refresh_token,
            scope: None,
        },
    )
    .await
    .map_err(|failure| match failure.kind {
        TokenFailureKind::Grant => anyhow!(
            "'{}' ended its sign-in; sign in to it again ({failure})",
            connector.label
        ),
        _ => anyhow!(
            "Refreshing the sign-in of '{}' failed: {failure}",
            connector.label
        ),
    })?;
    grant.absorb(tokens);
    let sealed = serde_json::to_string(&grant)?;
    let (bot_id, connector_id) = (connector.bot_id.clone(), connector.id.clone());
    on_store(&bots, move |store| {
        store.set_connector_mcp_grant(&bot_id, &connector_id, &sealed)
    })
    .await
    .map_err(|error| {
        anyhow!(
            "Keeping the refreshed sign-in of '{}' failed: {error}",
            connector.label
        )
    })?;
    Ok(grant.bearer())
}

#[cfg(test)]
mod tests {
    use super::*;
    use flow_like_bot_tools::services::mcp_auth::{AuthServer, ClientAuth};

    fn discovery() -> Discovery {
        Discovery {
            resource: "https://mcp.example.com".into(),
            server: AuthServer {
                issuer: "https://auth.example.com".into(),
                authorization_endpoint: "https://auth.example.com/authorize".into(),
                token_endpoint: "https://auth.example.com/token".into(),
                registration_endpoint: None,
                token_auth_methods: vec!["none".into()],
                scopes_supported: Vec::new(),
            },
            scopes: vec!["mcp:all".into()],
        }
    }

    fn tokens(access: &str, refresh: Option<&str>, expires_in: Option<i64>) -> TokenSet {
        TokenSet {
            access_token: access.into(),
            refresh_token: refresh.map(str::to_string),
            expires_in,
            scope: None,
            token_type: Some("Bearer".into()),
        }
    }

    #[test]
    fn a_refresh_keeps_the_refresh_token_it_was_not_given_again() {
        let client = OAuthClient {
            client_id: "client".into(),
            client_secret: None,
            auth: ClientAuth::None,
            redirect_uris: vec!["https://flow-like.com/thirdparty/callback".into()],
        };
        let mut grant = LocalGrant::new(&discovery(), client, tokens("a1", Some("r1"), Some(5)));
        assert!(!grant.fresh(), "a token about to expire is refreshed first");
        assert_eq!(grant.token_endpoint, "https://auth.example.com/token");
        assert_eq!(grant.resource, "https://mcp.example.com");
        grant.absorb(tokens("a2", None, Some(3600)));
        assert!(grant.fresh());
        assert_eq!(grant.refresh_token.as_deref(), Some("r1"));
        assert_eq!(grant.bearer().header(), Some("Bearer a2"));
        grant.absorb(tokens("a3", Some("r2"), None));
        assert!(grant.fresh(), "a token without an expiry stays usable");
        assert_eq!(grant.refresh_token.as_deref(), Some("r2"));
    }

    #[test]
    fn an_open_sign_in_is_spent_by_a_wrong_answer() {
        let open = |id: &str| {
            PENDING.lock().unwrap().insert(
                id.into(),
                Pending {
                    bot_id: "bot".into(),
                    state: "desktop_state123".into(),
                    target: McpSignInTarget::Existing {
                        connector_id: "bc_1".into(),
                        url: "https://mcp.example.com/mcp".into(),
                    },
                    url: "https://mcp.example.com/mcp".into(),
                    redirect_uri: "https://flow-like.com/thirdparty/callback".into(),
                    verifier: "v".into(),
                    discovery: discovery(),
                    client: OAuthClient {
                        client_id: "client".into(),
                        client_secret: None,
                        auth: ClientAuth::None,
                        redirect_uris: Vec::new(),
                    },
                    started: Instant::now(),
                },
            );
        };
        open("mcp_wrong_state");
        assert!(take_pending("mcp_wrong_state", "bot", "desktop_other123").is_err());
        assert!(
            take_pending("mcp_wrong_state", "bot", "desktop_state123").is_err(),
            "a refused answer spends the sign-in"
        );
        open("mcp_right");
        assert!(take_pending("mcp_right", "other-bot", "desktop_state123").is_err());
        open("mcp_right");
        assert!(take_pending("mcp_right", "bot", "desktop_state123").is_ok());
        assert!(take_pending("mcp_right", "bot", "desktop_state123").is_err());
    }
}
