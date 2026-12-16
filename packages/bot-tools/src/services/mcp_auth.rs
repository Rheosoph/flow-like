//! Signing a bot in to an MCP server with OAuth, as the MCP authorization spec describes it: the
//! server names its authorization server (RFC 9728), that server publishes its endpoints
//! (RFC 8414 / OpenID discovery), the client registers itself (RFC 7591) and signs in with the
//! authorization code flow, PKCE S256 and the server as `resource` (RFC 8707). Nothing here is
//! configured by a hub: every endpoint comes from the server the owner named, so every request
//! goes through the host's egress rules, never follows a redirect and reads a bounded answer.
//!
//! A server runs these requests on its executor as the internal [`MCP_OAUTH_JOB`]; a desktop
//! calls the functions directly.

use std::time::Duration;

use flow_like_types::base64::Engine as _;
use flow_like_types::base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use flow_like_types::reqwest::{self, Url, header};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use super::egress::resolve_reachable;
use crate::env::{Environment, ToolEnv};
use crate::error::{ToolError, ToolResult, code};
use crate::outcome::ToolOutput;

/// The internal tool a sign-in step runs as on the executor. It is never offered to a model.
pub const MCP_OAUTH_JOB: &str = "mcp_oauth_job";
/// Names of the job's secrets. None is a valid bot secret name, so a bot's own secrets never
/// answer them.
pub const SECRET_CODE: &str = "oauth:code";
pub const SECRET_VERIFIER: &str = "oauth:code_verifier";
pub const SECRET_REFRESH: &str = "oauth:refresh_token";
pub const SECRET_CLIENT: &str = "oauth:client_secret";
/// The name a registration gives the client.
pub const CLIENT_NAME: &str = "Flow-Like";

const TIMEOUT: Duration = Duration::from_secs(20);
const MAX_RESPONSE_BYTES: usize = 256 * 1024;
const MAX_FIELD_CHARS: usize = 2_000;
const MAX_TOKEN_CHARS: usize = 16 * 1024;
const MAX_SCOPES: usize = 50;
const PROTOCOL_VERSION: &str = "2025-06-18";
const OFFLINE_ACCESS: &str = "offline_access";

/// The authorization server of an MCP server, as its metadata describes it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthServer {
    pub issuer: String,
    pub authorization_endpoint: String,
    pub token_endpoint: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub registration_endpoint: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub token_auth_methods: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scopes_supported: Vec<String>,
}

/// Where and how to sign in to one MCP server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Discovery {
    /// The RFC 8707 resource: the server's identifier from its own metadata.
    pub resource: String,
    pub server: AuthServer,
    pub scopes: Vec<String>,
}

/// How the client proves itself at the token endpoint.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClientAuth {
    /// A public client: the `client_id` in the form, PKCE proves the rest.
    #[default]
    None,
    ClientSecretPost,
    ClientSecretBasic,
}

impl ClientAuth {
    fn from_method(method: &str) -> Option<Self> {
        match method {
            "none" => Some(Self::None),
            "client_secret_post" => Some(Self::ClientSecretPost),
            "client_secret_basic" => Some(Self::ClientSecretBasic),
            _ => None,
        }
    }

    fn method(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::ClientSecretPost => "client_secret_post",
            Self::ClientSecretBasic => "client_secret_basic",
        }
    }
}

/// The client a sign-in uses: registered for it, or given by the owner. It never prints its
/// secret.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OAuthClient {
    pub client_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_secret: Option<String>,
    #[serde(default)]
    pub auth: ClientAuth,
    /// The redirect URIs the registration named; empty for a client the owner gave.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub redirect_uris: Vec<String>,
}

impl std::fmt::Debug for OAuthClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OAuthClient")
            .field("client_id", &self.client_id)
            .field("client_secret", &self.client_secret.as_ref().map(|_| "..."))
            .field("auth", &self.auth)
            .finish()
    }
}

/// The tokens an exchange or a refresh returned. It never prints them.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenSet {
    pub access_token: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refresh_token: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_in: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_type: Option<String>,
}

impl std::fmt::Debug for TokenSet {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TokenSet")
            .field("refresh_token", &self.refresh_token.as_ref().map(|_| "..."))
            .field("expires_in", &self.expires_in)
            .field("scope", &self.scope)
            .finish_non_exhaustive()
    }
}

/// Why a token request gave no tokens. The kind decides what happens to a stored grant.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TokenFailureKind {
    /// The request never left: refused by the egress rules, a name that did not resolve, a
    /// connection that was not made. The grant is untouched.
    NotSent,
    /// `invalid_scope`, `invalid_target`, `invalid_resource`: the grant stands.
    Scope,
    /// `invalid_client`, `unauthorized_client`, `unsupported_grant_type`, `invalid_request`: the
    /// request was wrong, the grant stands.
    Config,
    /// The grant is gone (`invalid_grant`, any other refusal): sign in again.
    Grant,
    /// The server failed or the answer was lost or unreadable; a rotating grant may be spent.
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenFailure {
    pub kind: TokenFailureKind,
    pub message: String,
}

impl TokenFailure {
    fn new(kind: TokenFailureKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }
}

impl std::fmt::Display for TokenFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

/// A fresh PKCE verifier and its S256 challenge.
pub fn pkce() -> (String, String) {
    let bytes: [u8; 32] = flow_like_types::rand::random();
    let verifier = URL_SAFE_NO_PAD.encode(bytes);
    let challenge = challenge_of(&verifier);
    (verifier, challenge)
}

pub fn challenge_of(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

/// An endpoint a sign-in may use: https, or http on this machine's loopback for a desktop.
fn endpoint(environment: Environment, raw: &str, what: &str) -> Result<Url, String> {
    let raw = raw.trim();
    if raw.is_empty() || raw.chars().count() > MAX_FIELD_CHARS {
        return Err(format!("The {what} is missing or too long"));
    }
    let url = Url::parse(raw).map_err(|error| format!("The {what} '{raw}' is invalid: {error}"))?;
    let local_http =
        url.scheme() == "http" && environment == Environment::Local && host_is_loopback(&url);
    if !(url.scheme() == "https" || local_http)
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
        || url.host_str().is_none()
    {
        return Err(format!(
            "The {what} '{raw}' must be an https URL without a user name, password or fragment"
        ));
    }
    Ok(url)
}

fn host_is_loopback(url: &Url) -> bool {
    let host = url.host_str().unwrap_or_default().trim_matches(['[', ']']);
    host.eq_ignore_ascii_case("localhost")
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

struct Fetched {
    status: u16,
    challenge: Option<String>,
    body: Vec<u8>,
}

enum FetchError {
    NotSent(String),
    Failed(String),
}

impl FetchError {
    fn message(self) -> String {
        match self {
            Self::NotSent(message) | Self::Failed(message) => message,
        }
    }
}

enum Body {
    Json(Value),
    Form(Vec<(&'static str, String)>),
}

async fn fetch(
    environment: Environment,
    url: &Url,
    body: Option<Body>,
    basic: Option<(&str, &str)>,
) -> Result<Fetched, FetchError> {
    let reachable = resolve_reachable(environment, url.as_str())
        .await
        .map_err(FetchError::NotSent)?;
    let mut builder = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(TIMEOUT)
        .pool_max_idle_per_host(0);
    if !reachable.addrs.is_empty() {
        builder = builder.resolve_to_addrs(&reachable.host, &reachable.addrs);
    }
    let client = builder.build().map_err(|error| {
        FetchError::NotSent(format!("The HTTP client could not be created: {error}"))
    })?;
    let mut request = match &body {
        Some(_) => client.post(reachable.url.clone()),
        None => client.get(reachable.url.clone()),
    }
    .header(header::USER_AGENT, "Flow-Like-Bot");
    request = match body {
        Some(Body::Json(value)) => request
            .header(header::ACCEPT, "application/json, text/event-stream")
            .header("MCP-Protocol-Version", PROTOCOL_VERSION)
            .json(&value),
        Some(Body::Form(pairs)) => request
            .header(header::ACCEPT, "application/json")
            .form(&pairs),
        None => request.header(header::ACCEPT, "application/json"),
    };
    if let Some((user, password)) = basic {
        let encode = |part: &str| urlencoding::encode(part).into_owned();
        let pair = format!("{}:{}", encode(user), encode(password));
        request = request.header(
            header::AUTHORIZATION,
            format!("Basic {}", STANDARD.encode(pair)),
        );
    }
    let host = reachable.host.clone();
    let mut response = request.send().await.map_err(|error| {
        let not_sent = error.is_connect() || error.is_builder();
        let message = format!("'{host}' could not be reached: {}", error.without_url());
        if not_sent {
            FetchError::NotSent(message)
        } else {
            FetchError::Failed(message)
        }
    })?;
    let status = response.status().as_u16();
    let challenge = response
        .headers()
        .get(header::WWW_AUTHENTICATE)
        .and_then(|value| value.to_str().ok())
        .map(str::to_string);
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|error| {
        FetchError::Failed(format!(
            "Reading the answer of '{host}' failed: {}",
            error.without_url()
        ))
    })? {
        if bytes.len() + chunk.len() > MAX_RESPONSE_BYTES {
            return Err(FetchError::Failed(format!(
                "'{host}' answered with more than {MAX_RESPONSE_BYTES} bytes"
            )));
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(Fetched {
        status,
        challenge,
        body: bytes,
    })
}

fn json_object(bytes: &[u8]) -> Option<Map<String, Value>> {
    match serde_json::from_slice::<Value>(bytes).ok()? {
        Value::Object(map) => Some(map),
        _ => None,
    }
}

fn text(map: &Map<String, Value>, key: &str) -> Option<String> {
    map.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty() && value.chars().count() <= MAX_FIELD_CHARS)
        .map(str::to_string)
}

fn texts(map: &Map<String, Value>, key: &str) -> Vec<String> {
    map.get(key)
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .filter(|item| !item.is_empty() && item.len() <= 300)
                .take(MAX_SCOPES)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// The parameters of a `Bearer` challenge (`resource_metadata`, `scope`, …), names lowercased.
pub fn bearer_params(challenge: &str) -> Map<String, Value> {
    let mut params = Map::new();
    let Some(start) = challenge.to_ascii_lowercase().find("bearer") else {
        return params;
    };
    let mut rest = &challenge[start + "bearer".len()..];
    loop {
        rest = rest.trim_start_matches([' ', ',', '\t']);
        let Some(eq) = rest.find('=') else { break };
        let name = rest[..eq].trim();
        if name.is_empty() || name.contains(' ') {
            break;
        }
        rest = rest[eq + 1..].trim_start();
        let value = if let Some(quoted) = rest.strip_prefix('"') {
            let mut value = String::new();
            let mut chars = quoted.char_indices();
            let mut end = quoted.len();
            while let Some((at, ch)) = chars.next() {
                match ch {
                    '\\' => {
                        if let Some((_, next)) = chars.next() {
                            value.push(next);
                        }
                    }
                    '"' => {
                        end = at + 1;
                        break;
                    }
                    other => value.push(other),
                }
            }
            rest = &quoted[end.min(quoted.len())..];
            value
        } else {
            let end = rest.find(',').unwrap_or(rest.len());
            let value = rest[..end].trim().to_string();
            rest = &rest[end..];
            value
        };
        params.insert(name.to_ascii_lowercase(), Value::String(value));
    }
    params
}

/// Whether a protected resource's `resource` covers the server URL: same origin, and its path a
/// prefix of the server's on a segment boundary.
pub fn resource_covers(resource: &str, server: &Url) -> bool {
    let Ok(resource) = Url::parse(resource) else {
        return false;
    };
    if resource.scheme() != server.scheme()
        || resource.host_str().map(str::to_ascii_lowercase)
            != server.host_str().map(str::to_ascii_lowercase)
        || resource.port_or_known_default() != server.port_or_known_default()
    {
        return false;
    }
    let base = resource.path().trim_end_matches('/');
    let path = server.path();
    base.is_empty() || path == base || path.starts_with(&format!("{base}/"))
}

fn origin(url: &Url) -> String {
    url.origin().ascii_serialization()
}

fn well_known(url: &Url, suffix: &str) -> Vec<String> {
    let path = url.path().trim_end_matches('/');
    let mut candidates = Vec::new();
    if !path.is_empty() {
        candidates.push(format!("{}/.well-known/{suffix}{path}", origin(url)));
    }
    candidates.push(format!("{}/.well-known/{suffix}", origin(url)));
    candidates
}

fn authorization_server_candidates(issuer: &Url) -> Vec<String> {
    let path = issuer.path().trim_end_matches('/');
    let root = origin(issuer);
    if path.is_empty() {
        return vec![
            format!("{root}/.well-known/oauth-authorization-server"),
            format!("{root}/.well-known/openid-configuration"),
        ];
    }
    vec![
        format!("{root}/.well-known/oauth-authorization-server{path}"),
        format!("{root}/.well-known/openid-configuration{path}"),
        format!("{root}{path}/.well-known/openid-configuration"),
    ]
}

fn same_issuer(left: &str, right: &str) -> bool {
    left.trim_end_matches('/') == right.trim_end_matches('/')
}

struct Probe {
    resource_metadata: Option<String>,
    scope: Option<String>,
}

/// Asks the server to start a session without a sign-in, to read the challenge it answers with.
async fn probe(environment: Environment, server: &Url) -> Result<Probe, String> {
    let initialize = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "protocolVersion": PROTOCOL_VERSION,
            "capabilities": {},
            "clientInfo": { "name": CLIENT_NAME, "version": "1" },
        },
    });
    let fetched = fetch(environment, server, Some(Body::Json(initialize)), None)
        .await
        .map_err(FetchError::message)?;
    if (200..300).contains(&fetched.status) {
        return Err(
            "The server answered without asking for a sign-in; add it with no sign-in instead"
                .to_string(),
        );
    }
    let params = fetched
        .challenge
        .as_deref()
        .map(bearer_params)
        .unwrap_or_default();
    Ok(Probe {
        resource_metadata: text(&params, "resource_metadata"),
        scope: text(&params, "scope"),
    })
}

struct ProtectedResource {
    resource: String,
    issuer: String,
    scopes: Vec<String>,
}

async fn protected_resource(
    environment: Environment,
    server: &Url,
    hinted: Option<String>,
) -> Result<ProtectedResource, String> {
    let mut candidates: Vec<String> = hinted.into_iter().collect();
    candidates.extend(well_known(server, "oauth-protected-resource"));
    candidates.dedup();
    let mut last = None;
    for candidate in candidates {
        let url = endpoint(environment, &candidate, "resource metadata URL")?;
        let fetched = match fetch(environment, &url, None, None).await {
            Ok(fetched) => fetched,
            Err(error) => {
                last = Some(error.message());
                continue;
            }
        };
        if fetched.status != 200 {
            continue;
        }
        let Some(map) = json_object(&fetched.body) else {
            continue;
        };
        let resource = text(&map, "resource").ok_or_else(|| {
            format!("The resource metadata at '{candidate}' names no resource")
        })?;
        if !resource_covers(&resource, server) {
            return Err(format!(
                "The resource metadata at '{candidate}' is for '{resource}', not for '{server}'"
            ));
        }
        let issuer = texts(&map, "authorization_servers")
            .into_iter()
            .next()
            .ok_or_else(|| {
                format!("The resource metadata at '{candidate}' names no authorization server")
            })?;
        return Ok(ProtectedResource {
            resource,
            issuer,
            scopes: texts(&map, "scopes_supported"),
        });
    }
    Err(last.unwrap_or_else(|| {
        format!(
            "'{server}' does not say where to sign in (no OAuth protected resource metadata); use a bearer token from a secret instead"
        )
    }))
}

async fn authorization_server(environment: Environment, issuer: &str) -> Result<AuthServer, String> {
    let issuer_url = endpoint(environment, issuer, "authorization server")?;
    let mut last = None;
    for candidate in authorization_server_candidates(&issuer_url) {
        let url = endpoint(environment, &candidate, "authorization server metadata URL")?;
        let fetched = match fetch(environment, &url, None, None).await {
            Ok(fetched) => fetched,
            Err(error) => {
                last = Some(error.message());
                continue;
            }
        };
        if fetched.status != 200 {
            continue;
        }
        let Some(map) = json_object(&fetched.body) else {
            continue;
        };
        return server_of(environment, issuer, &map);
    }
    Err(last.unwrap_or_else(|| {
        format!("The authorization server '{issuer}' publishes no OAuth metadata")
    }))
}

fn server_of(
    environment: Environment,
    issuer: &str,
    map: &Map<String, Value>,
) -> Result<AuthServer, String> {
    let named = text(map, "issuer").unwrap_or_default();
    if !same_issuer(&named, issuer) {
        return Err(format!(
            "The metadata of '{issuer}' names another issuer ('{named}'); refusing it"
        ));
    }
    let required = |key: &str, what: &str| -> Result<String, String> {
        let raw = text(map, key)
            .ok_or_else(|| format!("The authorization server '{issuer}' has no {what}"))?;
        endpoint(environment, &raw, what).map(|url| url.to_string())
    };
    let methods = texts(map, "code_challenge_methods_supported");
    if !methods.is_empty() && !methods.iter().any(|method| method == "S256") {
        return Err(format!(
            "The authorization server '{issuer}' does not support PKCE with S256, which MCP requires"
        ));
    }
    let registration_endpoint = match text(map, "registration_endpoint") {
        Some(raw) => Some(endpoint(environment, &raw, "registration endpoint")?.to_string()),
        None => None,
    };
    Ok(AuthServer {
        issuer: named,
        authorization_endpoint: required("authorization_endpoint", "authorization endpoint")?,
        token_endpoint: required("token_endpoint", "token endpoint")?,
        registration_endpoint,
        token_auth_methods: texts(map, "token_endpoint_auth_methods_supported"),
        scopes_supported: texts(map, "scopes_supported"),
    })
}

fn scopes_for(challenge: Option<&str>, resource: &[String], server: &[String]) -> Vec<String> {
    let mut scopes: Vec<String> = match challenge {
        Some(scope) => scope.split_whitespace().map(str::to_string).collect(),
        None => resource.to_vec(),
    };
    if server.iter().any(|scope| scope == OFFLINE_ACCESS)
        && !scopes.iter().any(|scope| scope == OFFLINE_ACCESS)
    {
        scopes.push(OFFLINE_ACCESS.to_string());
    }
    scopes.truncate(MAX_SCOPES);
    scopes
}

/// Finds where and how to sign in to the MCP server at `server_url`.
pub async fn discover(environment: Environment, server_url: &str) -> Result<Discovery, String> {
    let server = endpoint(environment, server_url, "server URL")?;
    let probe = probe(environment, &server).await?;
    let resource = protected_resource(environment, &server, probe.resource_metadata).await?;
    let auth = authorization_server(environment, &resource.issuer).await?;
    let scopes = scopes_for(
        probe.scope.as_deref(),
        &resource.scopes,
        &auth.scopes_supported,
    );
    Ok(Discovery {
        resource: resource.resource,
        server: auth,
        scopes,
    })
}

fn auth_to_request(server: &AuthServer) -> ClientAuth {
    let offered = |method: &str| server.token_auth_methods.iter().any(|m| m == method);
    if server.token_auth_methods.is_empty() || offered("none") {
        ClientAuth::None
    } else if offered("client_secret_post") {
        ClientAuth::ClientSecretPost
    } else {
        ClientAuth::ClientSecretBasic
    }
}

/// Registers a client for `redirect_uri` at the server's registration endpoint.
pub async fn register(
    environment: Environment,
    server: &AuthServer,
    redirect_uri: &str,
    scopes: &[String],
) -> Result<OAuthClient, String> {
    let raw = server.registration_endpoint.as_deref().ok_or_else(|| {
        format!(
            "'{}' does not let clients register themselves; enter the client id the server's owner gave you",
            server.issuer
        )
    })?;
    let url = endpoint(environment, raw, "registration endpoint")?;
    let wanted = auth_to_request(server);
    let mut request = json!({
        "client_name": CLIENT_NAME,
        "redirect_uris": [redirect_uri],
        "grant_types": ["authorization_code", "refresh_token"],
        "response_types": ["code"],
        "token_endpoint_auth_method": wanted.method(),
    });
    if !scopes.is_empty() {
        request["scope"] = Value::String(scopes.join(" "));
    }
    let fetched = fetch(environment, &url, Some(Body::Json(request)), None)
        .await
        .map_err(FetchError::message)?;
    let map = json_object(&fetched.body);
    if !(200..300).contains(&fetched.status) {
        let reason = map
            .as_ref()
            .and_then(|map| text(map, "error_description").or_else(|| text(map, "error")))
            .unwrap_or_else(|| format!("HTTP {}", fetched.status));
        return Err(format!(
            "'{}' refused to register Flow-Like as a client: {reason}",
            server.issuer
        ));
    }
    let map = map.ok_or_else(|| {
        format!(
            "'{}' answered the registration with something unreadable",
            server.issuer
        )
    })?;
    let client_id = text(&map, "client_id")
        .filter(|id| id.chars().count() <= 512)
        .ok_or_else(|| format!("'{}' registered a client without an id", server.issuer))?;
    let client_secret = text(&map, "client_secret");
    let auth = text(&map, "token_endpoint_auth_method")
        .and_then(|method| ClientAuth::from_method(&method))
        .unwrap_or(wanted);
    if auth != ClientAuth::None && client_secret.is_none() {
        return Err(format!(
            "'{}' registered a confidential client without a secret",
            server.issuer
        ));
    }
    Ok(OAuthClient {
        client_id,
        client_secret,
        auth,
        redirect_uris: vec![redirect_uri.to_string()],
    })
}

/// The URL the owner opens to sign in.
pub fn authorize_url(
    discovery: &Discovery,
    client_id: &str,
    redirect_uri: &str,
    state: &str,
    challenge: &str,
) -> Result<String, String> {
    let mut url = Url::parse(&discovery.server.authorization_endpoint)
        .map_err(|error| format!("The authorization endpoint is invalid: {error}"))?;
    {
        let mut query = url.query_pairs_mut();
        query
            .append_pair("response_type", "code")
            .append_pair("client_id", client_id)
            .append_pair("redirect_uri", redirect_uri)
            .append_pair("state", state)
            .append_pair("code_challenge", challenge)
            .append_pair("code_challenge_method", "S256")
            .append_pair("resource", &discovery.resource);
        if !discovery.scopes.is_empty() {
            query.append_pair("scope", &discovery.scopes.join(" "));
        }
    }
    Ok(url.to_string())
}

/// What a token request trades in.
pub enum Grant<'a> {
    Code {
        code: &'a str,
        verifier: &'a str,
        redirect_uri: &'a str,
    },
    Refresh {
        refresh_token: &'a str,
        scope: Option<&'a str>,
    },
}

/// One token request at `token_endpoint`.
pub async fn request_tokens(
    environment: Environment,
    token_endpoint: &str,
    client: &OAuthClient,
    resource: Option<&str>,
    grant: Grant<'_>,
) -> Result<TokenSet, TokenFailure> {
    let url = endpoint(environment, token_endpoint, "token endpoint")
        .map_err(|message| TokenFailure::new(TokenFailureKind::NotSent, message))?;
    let mut form: Vec<(&'static str, String)> = match grant {
        Grant::Code {
            code,
            verifier,
            redirect_uri,
        } => vec![
            ("grant_type", "authorization_code".into()),
            ("code", code.into()),
            ("code_verifier", verifier.into()),
            ("redirect_uri", redirect_uri.into()),
        ],
        Grant::Refresh {
            refresh_token,
            scope,
        } => {
            let mut form = vec![
                ("grant_type", "refresh_token".into()),
                ("refresh_token", refresh_token.to_string()),
            ];
            if let Some(scope) = scope.filter(|scope| !scope.is_empty()) {
                form.push(("scope", scope.to_string()));
            }
            form
        }
    };
    if let Some(resource) = resource {
        form.push(("resource", resource.to_string()));
    }
    let secret = client.client_secret.as_deref();
    let basic = match client.auth {
        ClientAuth::ClientSecretBasic => {
            let secret = secret.ok_or_else(|| {
                TokenFailure::new(TokenFailureKind::Config, "The client has no secret")
            })?;
            Some((client.client_id.as_str(), secret))
        }
        ClientAuth::ClientSecretPost => {
            let secret = secret.ok_or_else(|| {
                TokenFailure::new(TokenFailureKind::Config, "The client has no secret")
            })?;
            form.push(("client_id", client.client_id.clone()));
            form.push(("client_secret", secret.to_string()));
            None
        }
        ClientAuth::None => {
            form.push(("client_id", client.client_id.clone()));
            None
        }
    };
    let fetched = fetch(environment, &url, Some(Body::Form(form)), basic)
        .await
        .map_err(|error| match error {
            FetchError::NotSent(message) => TokenFailure::new(TokenFailureKind::NotSent, message),
            FetchError::Failed(message) => TokenFailure::new(TokenFailureKind::Failed, message),
        })?;
    tokens_of(fetched.status, &fetched.body)
}

fn tokens_of(status: u16, body: &[u8]) -> Result<TokenSet, TokenFailure> {
    let map = json_object(body);
    if !(200..300).contains(&status) {
        let error = map.as_ref().and_then(|map| text(map, "error"));
        let description = map
            .as_ref()
            .and_then(|map| text(map, "error_description"))
            .map(|text| text.chars().take(300).collect::<String>());
        let kind = match error.as_deref() {
            Some("invalid_scope" | "invalid_target" | "invalid_resource") => {
                TokenFailureKind::Scope
            }
            Some(
                "invalid_client" | "unauthorized_client" | "unsupported_grant_type"
                | "invalid_request",
            ) => TokenFailureKind::Config,
            Some(_) if (400..500).contains(&status) => TokenFailureKind::Grant,
            _ => TokenFailureKind::Failed,
        };
        let reason = match (error, description) {
            (Some(error), Some(description)) => format!("{error}: {description}"),
            (Some(error), None) => error,
            (None, _) => format!("HTTP {status}"),
        };
        return Err(TokenFailure::new(
            kind,
            format!("The authorization server refused the token request ({reason})"),
        ));
    }
    let unreadable = || {
        TokenFailure::new(
            TokenFailureKind::Failed,
            "The authorization server answered with unreadable tokens",
        )
    };
    let map = map.ok_or_else(unreadable)?;
    let access_token = map
        .get("access_token")
        .and_then(Value::as_str)
        .filter(|token| !token.is_empty() && token.len() <= MAX_TOKEN_CHARS)
        .ok_or_else(unreadable)?
        .to_string();
    let token_type = text(&map, "token_type");
    if token_type
        .as_deref()
        .is_some_and(|kind| !kind.eq_ignore_ascii_case("bearer"))
    {
        return Err(TokenFailure::new(
            TokenFailureKind::Failed,
            "The authorization server issued a token that is not a bearer token",
        ));
    }
    let expires_in = match map.get("expires_in") {
        Some(Value::Number(number)) => number.as_i64(),
        Some(Value::String(text)) => text.trim().parse().ok(),
        _ => None,
    };
    Ok(TokenSet {
        access_token,
        refresh_token: map
            .get("refresh_token")
            .and_then(Value::as_str)
            .filter(|token| !token.is_empty() && token.len() <= MAX_TOKEN_CHARS)
            .map(str::to_string),
        expires_in,
        scope: text(&map, "scope"),
        token_type,
    })
}

/// A client a sign-in already registered, for a reconnect to reuse.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KnownClient {
    pub issuer: String,
    pub client_id: String,
    #[serde(default)]
    pub redirect_uris: Vec<String>,
}

/// One step of a sign-in on the executor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum McpOauthCall {
    /// Discovers the server's sign-in and registers a client unless one fits.
    Prepare {
        url: String,
        redirect_uri: String,
        /// A client id the owner gave, for a server without registration.
        #[serde(default)]
        client_id: Option<String>,
        #[serde(default)]
        known: Option<KnownClient>,
    },
    /// Trades a code (secrets `oauth:code`, `oauth:code_verifier`) or a refresh token (secret
    /// `oauth:refresh_token`) for tokens. A confidential client's secret is `oauth:client_secret`.
    Token {
        token_endpoint: String,
        client_id: String,
        #[serde(default)]
        auth: ClientAuth,
        #[serde(default)]
        resource: Option<String>,
        #[serde(default)]
        redirect_uri: Option<String>,
        #[serde(default)]
        scope: Option<String>,
    },
}

/// What a prepare step found.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Prepared {
    pub discovery: Discovery,
    /// The client to sign in with; its secret only when this step registered it.
    pub client: OAuthClient,
    /// Whether this step registered the client.
    pub registered: bool,
}

/// Discovers the server's sign-in and picks the client: the owner's, a known one that fits, or a
/// new registration.
pub async fn prepare(
    environment: Environment,
    url: &str,
    redirect_uri: &str,
    client_id: Option<&str>,
    known: Option<&KnownClient>,
) -> Result<Prepared, String> {
    let discovery = discover(environment, url).await?;
    if let Some(client_id) = client_id.map(str::trim).filter(|id| !id.is_empty()) {
        return Ok(Prepared {
            client: OAuthClient {
                client_id: client_id.to_string(),
                client_secret: None,
                auth: ClientAuth::None,
                redirect_uris: Vec::new(),
            },
            discovery,
            registered: false,
        });
    }
    if let Some(known) = known.filter(|known| {
        same_issuer(&known.issuer, &discovery.server.issuer)
            && known.redirect_uris.iter().any(|uri| uri == redirect_uri)
    }) {
        return Ok(Prepared {
            client: OAuthClient {
                client_id: known.client_id.clone(),
                client_secret: None,
                auth: ClientAuth::None,
                redirect_uris: known.redirect_uris.clone(),
            },
            discovery,
            registered: false,
        });
    }
    let client = register(environment, &discovery.server, redirect_uri, &discovery.scopes).await?;
    Ok(Prepared {
        discovery,
        client,
        registered: true,
    })
}

async fn job_secret(env: &dyn ToolEnv, name: &str) -> ToolResult<Option<String>> {
    env.secret(name)
        .await
        .map_err(|error| ToolError::new(code::FAILED, format!("Reading '{name}': {error}")))
}

/// The internal job: one sign-in step against the job's own arguments and secrets. Only a server's
/// executor runs it; the answer is `{prepared}`, `{tokens}` or `{failure}`.
pub async fn mcp_oauth_job(env: &dyn ToolEnv, call: McpOauthCall) -> ToolResult<ToolOutput> {
    if env.environment() != Environment::Server {
        return Err(ToolError::new(
            code::NOT_SUPPORTED,
            "Sign-in jobs run only on a server's executor",
        ));
    }
    match call {
        McpOauthCall::Prepare {
            url,
            redirect_uri,
            client_id,
            known,
        } => {
            let prepared = prepare(
                Environment::Server,
                &url,
                &redirect_uri,
                client_id.as_deref(),
                known.as_ref(),
            )
            .await
            .map_err(|message| ToolError::new(code::FAILED, message))?;
            Ok(ToolOutput::new(json!({ "prepared": prepared })))
        }
        McpOauthCall::Token {
            token_endpoint,
            client_id,
            auth,
            resource,
            redirect_uri,
            scope,
        } => {
            let client = OAuthClient {
                client_id,
                client_secret: job_secret(env, SECRET_CLIENT).await?,
                auth,
                redirect_uris: Vec::new(),
            };
            let refresh = job_secret(env, SECRET_REFRESH).await?;
            let code = job_secret(env, SECRET_CODE).await?;
            let verifier = job_secret(env, SECRET_VERIFIER).await?;
            let grant = match (&refresh, &code, &verifier, &redirect_uri) {
                (Some(refresh_token), None, _, _) => Grant::Refresh {
                    refresh_token,
                    scope: scope.as_deref(),
                },
                (None, Some(code), Some(verifier), Some(redirect_uri)) => Grant::Code {
                    code,
                    verifier,
                    redirect_uri,
                },
                _ => {
                    return Err(ToolError::invalid(
                        "A token job carries either a refresh token or a code with its verifier and redirect URI",
                    ));
                }
            };
            let answer = match request_tokens(
                Environment::Server,
                &token_endpoint,
                &client,
                resource.as_deref(),
                grant,
            )
            .await
            {
                Ok(tokens) => json!({ "tokens": tokens }),
                Err(failure) => json!({ "failure": failure }),
            };
            Ok(ToolOutput::new(answer))
        }
    }
}

#[cfg(test)]
mod tests;
