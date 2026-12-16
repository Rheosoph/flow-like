//! MCP servers signed in with OAuth, on the server. Every request to the owner's servers (their
//! discovery, the client registration, the code exchange, each refresh) runs on the executor as
//! the internal `mcp_oauth_job`; this process keeps the trusted half: the sealed grant, the
//! connection store that refreshes a grant once across replicas, and the secrets each job carries
//! for itself only.

use std::collections::BTreeMap;
use std::time::Duration;

use flow_like_bot_tools::services::mcp_auth::{
    KnownClient, MCP_OAUTH_JOB, McpOauthCall, OAuthClient, Prepared, SECRET_CLIENT, SECRET_CODE,
    SECRET_REFRESH, SECRET_VERIFIER, TokenFailure, TokenFailureKind, TokenSet,
};
use flow_like_bot_tools_host::{JobScope, JobSecrets, ToolJob};
use flow_like_types::data_classification::DataClassification;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::calendar_jobs::{JobBinding, ServerBinding};
use crate::routes::oauth::mcp::{self as grants, McpIssuer};
use crate::{entity::bot_connector, state::AppState};

pub(crate) const AUTH_MCP_OAUTH: &str = "MCP_OAUTH";
const JOB_TIMEOUT: Duration = Duration::from_secs(60);
const RUN_PREFIX: &str = "connector-sign-in-";
/// Executor answers that prove a job never ran.
const NOT_RUN_CODES: [&str; 5] = [
    "bot_tool_executor_unsupported",
    "bot_tool_executor_unauthorized",
    "bot_tool_executor_busy",
    "bot_tool_executor_configuration",
    "bot_tool_executor_rejected",
];

/// What a connector signed in with OAuth keeps sealed: where its tokens come from and the grant.
#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct McpGrant {
    pub issuer: String,
    pub token_endpoint: String,
    pub resource: String,
    pub client: OAuthClient,
    #[serde(default)]
    pub scopes: Vec<String>,
    /// The connection handle of a grant with a refresh token.
    #[serde(default)]
    pub handle: Option<String>,
    /// A grant without a refresh token: its access token, until `expires_at`.
    #[serde(default)]
    pub access_token: Option<String>,
    #[serde(default)]
    pub expires_at: Option<i64>,
}

impl McpGrant {
    pub(crate) fn known_client(&self) -> KnownClient {
        KnownClient {
            issuer: self.issuer.clone(),
            client_id: self.client.client_id.clone(),
            redirect_uris: self.client.redirect_uris.clone(),
        }
    }

    fn at(&self) -> McpIssuer<'_> {
        McpIssuer {
            issuer: &self.issuer,
            client_id: &self.client.client_id,
            token_endpoint: &self.token_endpoint,
        }
    }
}

pub(crate) fn seal_grant(state: &AppState, grant: &McpGrant) -> Result<String, String> {
    let json = serde_json::to_string(grant)
        .map_err(|error| format!("The sign-in could not be encoded: {error}"))?;
    Ok(crate::utils::crypto::encrypt_secret(
        &json,
        &state.encryption_key,
    ))
}

pub(crate) fn open_grant(state: &AppState, row: &bot_connector::Model) -> Result<McpGrant, String> {
    let sealed = row
        .grant_encrypted
        .as_deref()
        .ok_or_else(|| format!("'{}' is not signed in; the owner must sign in", row.label))?;
    crate::utils::crypto::decrypt_secret(sealed, &state.encryption_key)
        .and_then(|json| serde_json::from_str::<McpGrant>(&json).ok())
        .ok_or_else(|| {
            format!(
                "The sign-in of '{}' cannot be read; the owner must sign in again",
                row.label
            )
        })
}

/// How a job ended without an answer.
pub(crate) enum JobError {
    /// The job never ran.
    NotRun(String),
    /// It may have run; its effects are unknown.
    Unconfirmed(String),
    /// It refused before any request left (a token job checks everything first), with the
    /// reason for the owner.
    Refused(String),
}

impl JobError {
    pub(crate) fn message(self) -> String {
        match self {
            Self::NotRun(message) | Self::Unconfirmed(message) | Self::Refused(message) => message,
        }
    }
}

async fn run_job(
    state: &AppState,
    owner: &str,
    bot_id: &str,
    call: &McpOauthCall,
    secrets: BTreeMap<String, String>,
) -> Result<Value, JobError> {
    let executor = super::executor_for(state).ok_or_else(|| {
        JobError::NotRun(
            "This server has no executor, so it cannot reach MCP servers to sign in".to_string(),
        )
    })?;
    let identity = ServerBinding::fresh_runs(state, owner, bot_id, RUN_PREFIX)
        .bind()
        .await
        .map_err(JobError::NotRun)?;
    let job = ToolJob {
        tool: MCP_OAUTH_JOB.to_string(),
        args: serde_json::to_value(call)
            .map_err(|error| JobError::NotRun(format!("Cannot encode the sign-in job: {error}")))?,
        owner: owner.to_string(),
        bot_id: bot_id.to_string(),
        turn_id: identity.principal.turn_id.clone(),
        workspace: identity.workspace.clone(),
        scope: JobScope {
            storage: false,
            data_connections: false,
            classification: DataClassification::Confidential,
            apps: Vec::new(),
        },
        credentials: BTreeMap::from([(identity.workspace.clone(), identity.credential.clone())]),
        models: Default::default(),
        allow_expensive_documents: false,
        secrets: JobSecrets(secrets),
        connectors: Vec::new(),
        skill_call: None,
        files: Vec::new(),
    };
    let text = serde_json::to_string(&job)
        .map_err(|error| JobError::NotRun(format!("Cannot encode the sign-in job: {error}")))?;
    let reply = executor
        .run(
            owner,
            &identity.principal,
            &identity.workspace,
            text,
            JOB_TIMEOUT,
        )
        .await
        .map_err(|error| {
            tracing::warn!(%error, bot_id, "[bot_connectors] a sign-in job failed on the executor");
            if NOT_RUN_CODES.contains(&error.code) {
                JobError::NotRun(error.message.to_string())
            } else {
                JobError::Unconfirmed(error.message.to_string())
            }
        })?;
    let envelope: Value = serde_json::from_str(&reply.output).map_err(|_| {
        JobError::Unconfirmed("The executor answered the sign-in job unreadably".to_string())
    })?;
    if envelope["status"] != "ok" {
        let message = envelope["error"]["message"]
            .as_str()
            .or_else(|| envelope["message"].as_str())
            .unwrap_or("The sign-in step failed")
            .to_string();
        return Err(JobError::Refused(message));
    }
    Ok(envelope["result"].clone())
}

/// Discovers the server's sign-in and its client (the owner's, a known one that fits, or a new
/// registration), on the executor.
pub(crate) async fn prepare(
    state: &AppState,
    owner: &str,
    bot_id: &str,
    url: &str,
    redirect_uri: &str,
    client_id: Option<String>,
    known: Option<KnownClient>,
) -> Result<Prepared, String> {
    let call = McpOauthCall::Prepare {
        url: url.to_string(),
        redirect_uri: redirect_uri.to_string(),
        client_id,
        known,
    };
    let result = run_job(state, owner, bot_id, &call, BTreeMap::new())
        .await
        .map_err(JobError::message)?;
    serde_json::from_value(result["prepared"].clone())
        .map_err(|_| "The sign-in discovery answered unreadably".to_string())
}

async fn tokens(
    state: &AppState,
    owner: &str,
    bot_id: &str,
    call: McpOauthCall,
    mut secrets: BTreeMap<String, String>,
    client: &OAuthClient,
) -> Result<TokenSet, TokenFailure> {
    if let Some(secret) = &client.client_secret {
        secrets.insert(SECRET_CLIENT.to_string(), secret.clone());
    }
    let result = run_job(state, owner, bot_id, &call, secrets)
        .await
        .map_err(|error| match error {
            JobError::NotRun(message) | JobError::Refused(message) => TokenFailure {
                kind: TokenFailureKind::NotSent,
                message,
            },
            JobError::Unconfirmed(message) => TokenFailure {
                kind: TokenFailureKind::Failed,
                message,
            },
        })?;
    if let Some(failure) = result.get("failure") {
        return Err(
            serde_json::from_value(failure.clone()).unwrap_or_else(|_| TokenFailure {
                kind: TokenFailureKind::Failed,
                message: "The token request failed".to_string(),
            }),
        );
    }
    serde_json::from_value(result["tokens"].clone()).map_err(|_| TokenFailure {
        kind: TokenFailureKind::Failed,
        message: "The token request answered unreadably".to_string(),
    })
}

/// What a code exchange needs besides the code.
pub(crate) struct CodeExchange<'a> {
    pub token_endpoint: &'a str,
    pub client: &'a OAuthClient,
    pub resource: &'a str,
    pub redirect_uri: &'a str,
    pub verifier: &'a str,
}

/// Trades the owner's code for tokens, on the executor.
pub(crate) async fn exchange(
    state: &AppState,
    owner: &str,
    bot_id: &str,
    code: &str,
    with: CodeExchange<'_>,
) -> Result<TokenSet, String> {
    let call = McpOauthCall::Token {
        token_endpoint: with.token_endpoint.to_string(),
        client_id: with.client.client_id.clone(),
        auth: with.client.auth,
        resource: Some(with.resource.to_string()),
        redirect_uri: Some(with.redirect_uri.to_string()),
        scope: None,
    };
    let secrets = BTreeMap::from([
        (SECRET_CODE.to_string(), code.to_string()),
        (SECRET_VERIFIER.to_string(), with.verifier.to_string()),
    ]);
    tokens(state, owner, bot_id, call, secrets, with.client)
        .await
        .map_err(|failure| failure.message)
}

/// The grant to keep after a code exchange: a stored connection when the server issued a refresh
/// token, else the access token itself until it expires.
pub(crate) async fn grant_from(
    state: &AppState,
    owner: &str,
    mut grant: McpGrant,
    tokens: TokenSet,
) -> Result<McpGrant, String> {
    if tokens.refresh_token.is_some() {
        grant.handle = Some(grants::adopt(state, owner, &grant.at(), tokens).await?);
        grant.access_token = None;
        grant.expires_at = None;
    } else {
        grant.expires_at = tokens
            .expires_in
            .map(|seconds| chrono::Utc::now().timestamp().saturating_add(seconds));
        grant.access_token = Some(tokens.access_token);
        grant.handle = None;
    }
    Ok(grant)
}

/// The `Authorization` value of one call of the connector `row`, refreshed when it expired.
pub(crate) async fn authorization(
    state: &AppState,
    owner: &str,
    row: &bot_connector::Model,
) -> Result<Option<String>, String> {
    let grant = open_grant(state, row)?;
    if let Some(handle) = grant.handle.clone() {
        let refresh = |refresh_token: String| {
            let grant = grant.clone();
            async move {
                let call = McpOauthCall::Token {
                    token_endpoint: grant.token_endpoint.clone(),
                    client_id: grant.client.client_id.clone(),
                    auth: grant.client.auth,
                    resource: Some(grant.resource.clone()),
                    redirect_uri: None,
                    scope: None,
                };
                let secrets = BTreeMap::from([(SECRET_REFRESH.to_string(), refresh_token)]);
                tokens(state, owner, &row.bot_id, call, secrets, &grant.client).await
            }
        };
        let token = grants::access_token(state, owner, &grant.at(), &handle, refresh)
            .await
            .map_err(|message| format!("'{}': {message}", row.label))?;
        return Ok(Some(format!("Bearer {token}")));
    }
    let current = grant.access_token.filter(|_| {
        grant
            .expires_at
            .is_none_or(|expiry| expiry > chrono::Utc::now().timestamp() + 30)
    });
    match current {
        Some(token) => Ok(Some(format!("Bearer {token}"))),
        None => Err(format!(
            "The sign-in of '{}' expired and the server issued no refresh token; the owner must sign in again",
            row.label
        )),
    }
}

/// Deletes the stored grant of a connector that is going away or signed in anew.
pub(crate) async fn forget(state: &AppState, owner: &str, grant: &McpGrant) {
    if let Some(handle) = &grant.handle {
        grants::forget(state, owner, &grant.at(), handle).await;
    }
}
