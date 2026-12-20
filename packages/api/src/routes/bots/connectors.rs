//! A bot's connectors: the MCP servers, OAuth accounts and CalDAV calendars its owner attached.
//! Owner only; the bot row is checked in SQL on every call. The account grant and the CalDAV
//! password are stored sealed and never returned. Refreshing a server's tool list and a CalDAV
//! discovery are network work on untrusted answers, so both run as jobs on the executor like a
//! bot turn's connector calls; the password travels in that one job only.

use std::collections::BTreeMap;
use std::time::Duration;

use super::{lock_bot, owned_bot, workspace};
use crate::{
    bot_tools::calendar_jobs::ExecutorCalendars,
    bot_tools::connectors::{
        AUTH_BASIC, AUTH_MCP_OAUTH, AUTH_NONE, AUTH_OAUTH, AUTH_SECRET, authorization_of,
        calendars_of, entry_of, open_password, seal_grant, seal_password, to_contract,
    },
    bot_tools::mcp_oauth,
    entity::{bot_connector, bot_secret},
    error::ApiError,
    middleware::jwt::{AppUser, BotUser},
    state::AppState,
};
use axum::{
    Extension, Json,
    extract::{Path, State},
    http::StatusCode,
};
use chrono::Utc;
use flow_like_bot_tools::calendar::caldav::basic_credential;
use flow_like_bot_tools::calendar::{CalendarJobs, discover_with};
use flow_like_bot_tools::services::ConnectorEntry;
use flow_like_bot_tools_host::{JobConnector, JobScope, ToolJob};
use flow_like_types::bot_connector::{
    BotConnector, BotConnectorList, CALDAV_PROVIDER, CalDavCalendarInfo, CallPolicy, ConnectorAuth,
    ConnectorKind, ConnectorPolicy, ConnectorToolInfo, CreateBotConnector, MAX_CONNECTORS_PER_BOT,
    MAX_SCOPES, MAX_TOOLS_SNAPSHOT, MAX_URL_CHARS, UpdateBotConnector, choose_calendar,
    validate_label, validate_tool_policies, validate_username,
};
use flow_like_types::data_classification::DataClassification;
use sea_orm::{
    ActiveModelTrait, ActiveValue::Set, ColumnTrait, ConnectionTrait, EntityTrait, PaginatorTrait,
    QueryFilter,
};
use serde::Serialize;
use utoipa::ToSchema;

pub mod sign_in;

const LIMIT_REACHED: &str = "BOT_CONNECTOR_LIMIT_REACHED";
const SWITCHED_OFF: &str = "BOT_CONNECTOR_SWITCHED_OFF";
const HANDLE_PREFIX: &str = "fl_oauth_";
const MAX_PASSWORD_CHARS: usize = 1024;
const REFRESH_TIMEOUT: Duration = Duration::from_secs(90);

/// Documentation shape of [`BotConnector`]; the wire format is the contract type's.
#[derive(Serialize, ToSchema)]
pub struct BotConnectorSchema {
    pub id: String,
    pub bot_id: String,
    /// `oauth`, `mcp` or `caldav`.
    pub kind: String,
    pub label: String,
    pub provider_id: Option<String>,
    pub url: Option<String>,
    #[schema(value_type = Object)]
    pub auth: serde_json::Value,
    /// A sealed grant is stored; the grant itself is never returned.
    pub has_grant: bool,
    pub scopes: Vec<String>,
    /// `read`, `ask` or `never`.
    pub default_policy: String,
    #[schema(value_type = Object)]
    pub tool_policies: serde_json::Value,
    #[schema(value_type = Vec<Object>)]
    pub tools_snapshot: serde_json::Value,
    /// CalDAV: the calendar the bot reads and writes.
    pub calendar_url: Option<String>,
    /// CalDAV: the account's calendars, `{url, name, color, writable, zone}`, from the last discovery.
    #[schema(value_type = Vec<Object>)]
    pub calendars: serde_json::Value,
    pub updated_at: String,
}

#[derive(Serialize, ToSchema)]
pub struct BotConnectorListSchema {
    pub connectors: Vec<BotConnectorSchema>,
}

fn invalid(message: impl Into<String>) -> ApiError {
    ApiError::bad_request(message.into())
}

fn url_of(raw: &str) -> Result<String, ApiError> {
    let raw = raw.trim();
    let url = flow_like_types::reqwest::Url::parse(raw)
        .map_err(|error| invalid(format!("The server URL is invalid: {error}")))?;
    if raw.chars().count() > MAX_URL_CHARS
        || url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.host_str().is_none()
    {
        return Err(invalid(
            "The server URL must be an https URL without a user name or password",
        ));
    }
    Ok(url.to_string())
}

fn grant_of(grant: Option<&str>) -> Result<Option<String>, ApiError> {
    match grant.map(str::trim).filter(|grant| !grant.is_empty()) {
        Some(handle) if handle.starts_with(HANDLE_PREFIX) && handle.len() < 200 => {
            Ok(Some(handle.to_string()))
        }
        Some(_) => Err(invalid(
            "Connect the account again: only a stored sign-in handle can be attached",
        )),
        None => Ok(None),
    }
}

fn scopes_of(scopes: Vec<String>) -> Result<Vec<String>, ApiError> {
    if scopes.len() > MAX_SCOPES || scopes.iter().any(|scope| scope.len() > 300) {
        return Err(invalid(format!(
            "At most {MAX_SCOPES} scopes of 300 characters"
        )));
    }
    Ok(scopes)
}

pub(crate) async fn owned_connector<C: ConnectionTrait>(
    db: &C,
    owner_id: &str,
    bot_id: &str,
    connector_id: &str,
) -> Result<bot_connector::Model, ApiError> {
    owned_bot(db, owner_id, bot_id).await?;
    bot_connector::Entity::find_by_id(connector_id)
        .filter(bot_connector::Column::BotId.eq(bot_id))
        .one(db)
        .await?
        .ok_or_else(|| ApiError::not_found(format!("Connector '{connector_id}' not found")))
}

fn info(row: bot_connector::Model) -> Result<BotConnector, ApiError> {
    let id = row.id.clone();
    to_contract(&row).ok_or_else(|| {
        ApiError::internal(format!(
            "Connector '{id}' was stored with an unknown kind or policy"
        ))
    })
}

async fn label_free<C: ConnectionTrait>(
    db: &C,
    bot_id: &str,
    label: &str,
    except: Option<&str>,
) -> Result<(), ApiError> {
    let taken = bot_connector::Entity::find()
        .filter(bot_connector::Column::BotId.eq(bot_id))
        .all(db)
        .await?
        .iter()
        .any(|row| row.label.eq_ignore_ascii_case(label) && Some(row.id.as_str()) != except);
    if taken {
        return Err(ApiError::conflict(format!(
            "The bot already has a connector called '{label}'"
        )));
    }
    Ok(())
}

async fn secret_exists<C: ConnectionTrait>(
    db: &C,
    bot_id: &str,
    name: &str,
) -> Result<bool, ApiError> {
    Ok(
        bot_secret::Entity::find_by_id((bot_id.to_string(), name.to_string()))
            .one(db)
            .await?
            .is_some(),
    )
}

#[utoipa::path(
    get,
    path = "/bots/{bot_id}/connectors",
    tag = "Bots",
    params(("bot_id" = String, Path, description = "Your bot's id")),
    responses(
        (status = 200, description = "The MCP servers and accounts attached to your bot, with their policies and tool lists; never a sign-in. The bot's own runtime token may read them.", body = BotConnectorListSchema),
        (status = 401, description = "Not signed in"),
        (status = 404, description = "You have no bot with this id")
    ),
    security(("bearer_auth" = []))
)]
#[tracing::instrument(name = "GET /bots/{bot_id}/connectors", skip(state, user))]
pub async fn list_bot_connectors(
    State(state): State<AppState>,
    Extension(user): Extension<AppUser>,
    Path(bot_id): Path<String>,
) -> Result<Json<BotConnectorList>, ApiError> {
    let sub = crate::bot_caller::acting_owner_for(&state.db, &user, &bot_id).await?;
    owned_bot(&state.db, &sub, &bot_id).await?;
    let connectors = crate::bot_tools::connectors::rows_of(&state, &bot_id)
        .await?
        .iter()
        .filter_map(to_contract)
        .collect();
    Ok(Json(BotConnectorList { connectors }))
}

#[derive(Debug, Serialize, ToSchema)]
pub struct ConnectorEntries {
    /// The connectors as a bot run resolves them: rule, kind, endpoint and the hosts an account's token may reach.
    #[schema(value_type = Vec<Object>)]
    pub entries: Vec<ConnectorEntry>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct ConnectorCredential {
    /// The `Authorization` header value for one call; absent when the connector needs no sign-in.
    pub authorization: Option<String>,
}

#[utoipa::path(
    get,
    path = "/bots/{bot_id}/connectors/entries",
    tag = "Bots",
    description = "The bot's connectors as a bot run resolves them, for a host that calls the servers itself. Needs the bot's own runtime token.",
    params(("bot_id" = String, Path, description = "The bot's id")),
    responses(
        (status = 200, description = "Rule, kind, endpoint and token hosts per connector; never a sign-in", body = ConnectorEntries),
        (status = 401, description = "Not a runtime token of this bot, or its turn ended"),
        (status = 404, description = "No such bot")
    ),
    security(("bearer_auth" = []))
)]
#[tracing::instrument(name = "GET /bots/{bot_id}/connectors/entries", skip(state, user))]
pub async fn list_bot_connector_entries(
    State(state): State<AppState>,
    Extension(user): Extension<AppUser>,
    Path(bot_id): Path<String>,
) -> Result<Json<ConnectorEntries>, ApiError> {
    runtime_owner(&state, &user, &bot_id).await?;
    let entries = crate::bot_tools::connectors::rows_of(&state, &bot_id)
        .await?
        .iter()
        .filter_map(|row| entry_of(&state, row))
        .collect();
    Ok(Json(ConnectorEntries { entries }))
}

async fn runtime_owner(state: &AppState, user: &AppUser, bot_id: &str) -> Result<String, ApiError> {
    if !matches!(user, AppUser::Bot(_)) {
        return Err(ApiError::forbidden(
            "Only the bot's own runtime token receives connector sign-ins",
        ));
    }
    let owner = crate::bot_caller::acting_owner_for(&state.db, user, bot_id).await?;
    owned_bot(&state.db, &owner, bot_id).await?;
    Ok(owner)
}

#[utoipa::path(
    post,
    path = "/bots/{bot_id}/connectors/{connector_id}/credential",
    tag = "Bots",
    description = "The sign-in for one call of a connector, resolved now: an account's access token (refreshed here, never its refresh token) or the bot's secret. Needs the bot's own runtime token and only works while its turn runs.",
    params(
        ("bot_id" = String, Path, description = "The bot's id"),
        ("connector_id" = String, Path, description = "The connector's id")
    ),
    responses(
        (status = 200, description = "The Authorization header value for this call", body = ConnectorCredential),
        (status = 401, description = "Not a runtime token of this bot, or its turn ended"),
        (status = 403, description = "The caller is not the bot's runtime token; or BOT_CONNECTOR_SWITCHED_OFF: the owner set every call of this connector to never"),
        (status = 404, description = "The bot has no such connector"),
        (status = 409, description = "BOT_CONNECTOR_NO_SIGN_IN: the secret or account is missing or must be reconnected")
    ),
    security(("bearer_auth" = []))
)]
#[tracing::instrument(
    name = "POST /bots/{bot_id}/connectors/{connector_id}/credential",
    skip(state, user)
)]
pub async fn bot_connector_credential(
    State(state): State<AppState>,
    Extension(user): Extension<AppUser>,
    Path((bot_id, connector_id)): Path<(String, String)>,
) -> Result<Json<ConnectorCredential>, ApiError> {
    let owner = runtime_owner(&state, &user, &bot_id).await?;
    let row = owned_connector(&state.db, &owner, &bot_id, &connector_id).await?;
    refuse_switched_off(&row)?;
    let authorization = authorization_of(&state, &owner, &row)
        .await
        .map_err(|message| {
            ApiError::coded(StatusCode::CONFLICT, "BOT_CONNECTOR_NO_SIGN_IN", message)
        })?;
    Ok(Json(ConnectorCredential { authorization }))
}

/// Refuses the sign-in of a connector on which core would refuse every call: the owner set the
/// default and every tool (MCP) or both reads and writes (account) to `never`. A connector with
/// any call left that runs or asks keeps its sign-in.
pub(crate) fn refuse_switched_off(row: &bot_connector::Model) -> Result<(), ApiError> {
    let connector = to_contract(row).ok_or_else(|| {
        ApiError::internal(format!(
            "Connector '{}' was stored with an unknown kind or policy",
            row.id
        ))
    })?;
    let rule = connector.rule();
    let off = match connector.kind {
        ConnectorKind::Mcp => {
            connector.default_policy == ConnectorPolicy::Never
                && rule
                    .tools
                    .iter()
                    .map(|tool| tool.name.as_str())
                    .chain(rule.tool_policies.keys().map(String::as_str))
                    .all(|name| rule.call_policy(name) == CallPolicy::Never)
        }
        ConnectorKind::Oauth | ConnectorKind::Caldav => ["GET", "POST"]
            .into_iter()
            .all(|method| rule.request_call_policy(method) == CallPolicy::Never),
    };
    if off {
        return Err(ApiError::coded(
            StatusCode::FORBIDDEN,
            SWITCHED_OFF,
            format!(
                "The owner set every call of '{}' to never, so the bot gets no sign-in for it",
                connector.label
            ),
        ));
    }
    Ok(())
}

#[derive(Clone)]
pub(crate) struct NewConnector {
    pub(super) kind: ConnectorKind,
    pub(super) label: String,
    pub(super) url: Option<String>,
    pub(super) provider_id: Option<String>,
    pub(super) auth_kind: &'static str,
    pub(super) auth_ref: Option<String>,
    pub(super) grant_encrypted: Option<String>,
    pub(super) scopes: Vec<String>,
    pub(super) policy: ConnectorPolicy,
    pub(super) calendar_url: Option<String>,
    pub(super) calendars: Option<serde_json::Value>,
}

/// Inserts the connector once the bot is the caller's and has room.
pub(crate) async fn create_in<C: ConnectionTrait>(
    db: &C,
    owner_id: &str,
    bot_id: &str,
    new: NewConnector,
) -> Result<bot_connector::Model, ApiError> {
    owned_bot(db, owner_id, bot_id).await?;
    if new.auth_kind == AUTH_SECRET
        && !secret_exists(db, bot_id, new.auth_ref.as_deref().unwrap_or_default()).await?
    {
        return Err(invalid(
            "The bot has no secret with that name; store it first",
        ));
    }
    let count = bot_connector::Entity::find()
        .filter(bot_connector::Column::BotId.eq(bot_id))
        .count(db)
        .await?;
    if count >= MAX_CONNECTORS_PER_BOT as u64 {
        return Err(ApiError::coded(
            StatusCode::CONFLICT,
            LIMIT_REACHED,
            format!("A bot has at most {MAX_CONNECTORS_PER_BOT} connectors"),
        ));
    }
    label_free(db, bot_id, &new.label, None).await?;
    let now = Utc::now().fixed_offset();
    Ok(bot_connector::ActiveModel {
        id: Set(format!("bc_{}", uuid::Uuid::new_v4().simple())),
        bot_id: Set(bot_id.to_string()),
        kind: Set(new.kind.column().to_string()),
        label: Set(new.label),
        provider_id: Set(new.provider_id),
        url: Set(new.url),
        auth_kind: Set(new.auth_kind.to_string()),
        auth_ref: Set(new.auth_ref),
        grant_encrypted: Set(new.grant_encrypted),
        scopes: Set(serde_json::json!(new.scopes)),
        default_policy: Set(new.policy.column().to_string()),
        tool_policies: Set(serde_json::json!({})),
        tools_snapshot: Set(serde_json::json!([])),
        confirmed_hashes: Set(serde_json::json!({})),
        calendar_url: Set(new.calendar_url),
        calendars: Set(new.calendars),
        created_at: Set(now),
        updated_at: Set(now),
    }
    .insert(db)
    .await?)
}

/// A CalDAV password as the owner typed it; never trimmed, never echoed.
fn password_of(grant: Option<&str>) -> Result<String, ApiError> {
    let password = grant
        .filter(|password| !password.trim().is_empty())
        .ok_or_else(|| {
            invalid("A CalDAV calendar needs its password (for iCloud an app-specific password)")
        })?;
    if password.chars().count() > MAX_PASSWORD_CHARS || password.chars().any(char::is_control) {
        return Err(invalid(format!(
            "The password has at most {MAX_PASSWORD_CHARS} characters and no control characters"
        )));
    }
    Ok(password.to_string())
}

/// The calendars a CalDAV account offers, found by a job on the executor with the server's egress
/// rules (public https hosts only). 503 without an executor; 400 with a message for the owner
/// otherwise (a wrong password says HTTP 401 and "password").
async fn calendars_at(
    state: &AppState,
    owner: &str,
    bot_id: &str,
    account: (&str, &str),
    username: &str,
    password: &str,
) -> Result<Vec<CalDavCalendarInfo>, ApiError> {
    let (label, url) = account;
    let jobs = ExecutorCalendars::unbound(state, owner, bot_id);
    if jobs.ready().is_err() {
        return Err(ApiError::service_unavailable(
            "This server has no executor, so it cannot reach CalDAV servers",
        ));
    }
    discover_with(&jobs, label, url, basic_credential(username, password))
        .await
        .map_err(invalid)
}

fn checked_new(state: &AppState, body: CreateBotConnector) -> Result<NewConnector, ApiError> {
    let label = validate_label(&body.label).map_err(invalid)?;
    let scopes = scopes_of(body.scopes)?;
    let policy = body.default_policy.unwrap_or(ConnectorPolicy::Ask);
    let (auth_kind, auth_ref, provider_id) = match &body.auth {
        ConnectorAuth::Basic { username } => {
            if body.kind != ConnectorKind::Caldav {
                return Err(invalid(
                    "Only a CalDAV calendar signs in with a user name and password",
                ));
            }
            (
                AUTH_BASIC,
                Some(validate_username(username).map_err(invalid)?),
                Some(CALDAV_PROVIDER.to_string()),
            )
        }
        ConnectorAuth::None => (AUTH_NONE, None, None),
        ConnectorAuth::McpOauth { .. } => {
            return Err(invalid(
                "An MCP server signs in with OAuth through the sign-in flow: POST /bots/{bot_id}/connectors/sign-in",
            ));
        }
        ConnectorAuth::Secret { name } => {
            if !flow_like_types::bot_message::is_secret_name(name) {
                return Err(invalid("The secret name is invalid"));
            }
            (AUTH_SECRET, Some(name.clone()), None)
        }
        ConnectorAuth::Oauth { provider_id } => {
            if !state.oauth_providers.contains_key(provider_id) {
                return Err(invalid(format!(
                    "'{provider_id}' is not a configured provider"
                )));
            }
            (
                AUTH_OAUTH,
                Some(provider_id.clone()),
                Some(provider_id.clone()),
            )
        }
    };
    let url = match body.kind {
        ConnectorKind::Mcp => {
            let url = url_of(
                body.url
                    .as_deref()
                    .ok_or_else(|| invalid("An MCP server needs a URL"))?,
            )?;
            if let Some(provider) = &provider_id {
                let trusted = state
                    .oauth_providers
                    .get(provider)
                    .and_then(|config| config.mcp_url.as_deref());
                if trusted != Some(url.as_str()) {
                    return Err(invalid(
                        "A provider's sign-in goes only to the MCP endpoint the hub configured for it",
                    ));
                }
            }
            Some(url)
        }
        ConnectorKind::Oauth => {
            if provider_id.is_none() {
                return Err(invalid("An account needs a provider: use auth type oauth"));
            }
            None
        }
        ConnectorKind::Caldav => {
            if auth_kind != AUTH_BASIC {
                return Err(invalid(
                    "A CalDAV calendar signs in with a user name and password: use auth type basic",
                ));
            }
            Some(url_of(body.url.as_deref().ok_or_else(|| {
                invalid("A CalDAV calendar needs the address of its server")
            })?)?)
        }
    };
    let grant_encrypted = if auth_kind == AUTH_BASIC {
        Some(seal_password(state, &password_of(body.grant.as_deref())?))
    } else {
        let grant = grant_of(body.grant.as_deref())?;
        if auth_kind == AUTH_OAUTH && grant.is_none() {
            return Err(invalid("Connect the account first, then attach it"));
        }
        grant.map(|handle| seal_grant(state, &handle))
    };
    Ok(NewConnector {
        kind: body.kind,
        label,
        url,
        provider_id,
        auth_kind,
        auth_ref,
        grant_encrypted,
        scopes,
        policy,
        calendar_url: None,
        calendars: None,
    })
}

#[utoipa::path(
    post,
    path = "/bots/{bot_id}/connectors",
    tag = "Bots",
    params(("bot_id" = String, Path, description = "Your bot's id")),
    request_body(content = Object, description = "kind (mcp, oauth or caldav), label, url (https, for MCP and CalDAV), auth ({type: none | secret | oauth | basic}; basic carries the CalDAV username), grant (the stored sign-in handle of an account, or the CalDAV password), scopes, default_policy, calendar_url (CalDAV: the calendar to use; the first writable one when omitted)"),
    responses(
        (status = 201, description = "The connector was attached. An MCP server's tool list is fetched with a refresh; a CalDAV calendar comes back with the calendars its server offers and the one in use", body = BotConnectorSchema),
        (status = 400, description = "The label, URL, secret name, provider or sign-in is invalid, or the CalDAV server refused the sign-in or could not be reached (the message says why)"),
        (status = 401, description = "Not signed in"),
        (status = 404, description = "You have no bot with this id"),
        (status = 409, description = "BOT_CONNECTOR_LIMIT_REACHED: a bot has at most 20 connectors; or the label is taken"),
        (status = 503, description = "This server has no executor, so it cannot reach a CalDAV server")
    ),
    security(("bearer_auth" = []))
)]
#[tracing::instrument(name = "POST /bots/{bot_id}/connectors", skip(state, user, body))]
pub async fn create_bot_connector(
    State(state): State<AppState>,
    Extension(user): Extension<AppUser>,
    Path(bot_id): Path<String>,
    Json(body): Json<CreateBotConnector>,
) -> Result<(StatusCode, Json<BotConnector>), ApiError> {
    let sub = user.sub()?;
    let password = body.grant.clone();
    let wanted = body.calendar_url.clone();
    let mut new = checked_new(&state, body)?;
    if new.kind == ConnectorKind::Caldav {
        owned_bot(&state.db, &sub, &bot_id).await?;
        let calendars = calendars_at(
            &state,
            &sub,
            &bot_id,
            (&new.label, new.url.as_deref().unwrap_or_default()),
            new.auth_ref.as_deref().unwrap_or_default(),
            password.as_deref().unwrap_or_default(),
        )
        .await?;
        new.calendar_url = Some(choose_calendar(&calendars, wanted.as_deref()).map_err(invalid)?);
        new.calendars = Some(serde_json::json!(calendars));
    }
    let row = state
        .transaction(|txn| {
            let (sub, bot_id, new) = (sub.clone(), bot_id.clone(), new.clone());
            Box::pin(async move {
                lock_bot(txn, &bot_id).await?;
                create_in(txn, &sub, &bot_id, new).await
            })
        })
        .await?;
    Ok((StatusCode::CREATED, Json(info(row)?)))
}

/// The confirmed hashes after an update: a tool whose policy the owner just set, or that they
/// confirmed, takes its current schema hash; every other tool keeps what it had.
fn confirmed_after(current: &BotConnector, body: &UpdateBotConnector) -> BTreeMap<String, String> {
    let mut hashes = current.confirmed_hashes.clone();
    let hash_of = |name: &str| {
        current
            .tools_snapshot
            .iter()
            .find(|tool| tool.name == name)
            .map(|tool| tool.schema_hash.clone())
    };
    if let Some(policies) = &body.tool_policies {
        for (name, policy) in policies {
            if current.tool_policies.get(name) != Some(policy)
                && let Some(hash) = hash_of(name)
            {
                hashes.insert(name.clone(), hash);
            }
        }
        hashes.retain(|name, _| policies.contains_key(name));
    }
    for name in &body.confirm_tools {
        if let Some(hash) = hash_of(name) {
            hashes.insert(name.clone(), hash);
        }
    }
    hashes
}

#[utoipa::path(
    patch,
    path = "/bots/{bot_id}/connectors/{connector_id}",
    tag = "Bots",
    params(
        ("bot_id" = String, Path, description = "Your bot's id"),
        ("connector_id" = String, Path, description = "The connector's id")
    ),
    request_body(content = Object, description = "Any of label, default_policy, tool_policies (tool name, or read / write for accounts and CalDAV calendars, to read | ask | never), grant (a new sign-in handle, or a new CalDAV password), scopes, calendar_url (CalDAV: another calendar of the connector's calendars)"),
    responses(
        (status = 200, description = "The updated connector", body = BotConnectorSchema),
        (status = 400, description = "A field is invalid"),
        (status = 401, description = "Not signed in"),
        (status = 404, description = "You have no such bot or connector"),
        (status = 409, description = "The label is taken")
    ),
    security(("bearer_auth" = []))
)]
#[tracing::instrument(
    name = "PATCH /bots/{bot_id}/connectors/{connector_id}",
    skip(state, user, body)
)]
pub async fn update_bot_connector(
    State(state): State<AppState>,
    Extension(user): Extension<AppUser>,
    Path((bot_id, connector_id)): Path<(String, String)>,
    Json(body): Json<UpdateBotConnector>,
) -> Result<Json<BotConnector>, ApiError> {
    let sub = user.sub()?;
    let row = owned_connector(&state.db, &sub, &bot_id, &connector_id).await?;
    let mut active: bot_connector::ActiveModel = row.clone().into();
    if let Some(label) = &body.label {
        let label = validate_label(label).map_err(invalid)?;
        label_free(&state.db, &bot_id, &label, Some(&connector_id)).await?;
        active.label = Set(label);
    }
    if let Some(policy) = body.default_policy {
        active.default_policy = Set(policy.column().to_string());
    }
    let current = to_contract(&row)
        .ok_or_else(|| ApiError::internal("The connector has an unknown kind or policy"))?;
    if let Some(policies) = &body.tool_policies {
        validate_tool_policies(policies).map_err(invalid)?;
        let stored: BTreeMap<&String, &str> = policies
            .iter()
            .map(|(name, policy)| (name, policy.column()))
            .collect();
        active.tool_policies = Set(serde_json::json!(stored));
    }
    if body.tool_policies.is_some() || !body.confirm_tools.is_empty() {
        let hashes = confirmed_after(&current, &body);
        active.confirmed_hashes = Set(serde_json::json!(hashes));
    }
    if row.auth_kind == AUTH_BASIC {
        if let Some(grant) = body
            .grant
            .as_deref()
            .filter(|grant| !grant.trim().is_empty())
        {
            active.grant_encrypted = Set(Some(seal_password(&state, &password_of(Some(grant))?)));
        }
    } else if let Some(grant) = grant_of(body.grant.as_deref())? {
        if row.auth_kind != AUTH_OAUTH {
            return Err(invalid(
                "Only an account or a CalDAV calendar takes a sign-in",
            ));
        }
        active.grant_encrypted = Set(Some(seal_grant(&state, &grant)));
    }
    if let Some(wanted) = body.calendar_url.as_deref() {
        if row.kind != ConnectorKind::Caldav.column() {
            return Err(invalid("Only a CalDAV connector has a calendar to choose"));
        }
        let chosen = choose_calendar(&calendars_of(&row), Some(wanted)).map_err(invalid)?;
        active.calendar_url = Set(Some(chosen));
    }
    if let Some(scopes) = body.scopes {
        active.scopes = Set(serde_json::json!(scopes_of(scopes)?));
    }
    active.updated_at = Set(Utc::now().fixed_offset());
    Ok(Json(info(active.update(&state.db).await?)?))
}

#[utoipa::path(
    delete,
    path = "/bots/{bot_id}/connectors/{connector_id}",
    tag = "Bots",
    params(
        ("bot_id" = String, Path, description = "Your bot's id"),
        ("connector_id" = String, Path, description = "The connector's id")
    ),
    responses(
        (status = 204, description = "The connector and its stored sign-in are gone"),
        (status = 401, description = "Not signed in"),
        (status = 404, description = "You have no such bot or connector")
    ),
    security(("bearer_auth" = []))
)]
#[tracing::instrument(
    name = "DELETE /bots/{bot_id}/connectors/{connector_id}",
    skip(state, user)
)]
pub async fn delete_bot_connector(
    State(state): State<AppState>,
    Extension(user): Extension<AppUser>,
    Path((bot_id, connector_id)): Path<(String, String)>,
) -> Result<StatusCode, ApiError> {
    let sub = user.sub()?;
    let row = owned_connector(&state.db, &sub, &bot_id, &connector_id).await?;
    bot_connector::Entity::delete_many()
        .filter(bot_connector::Column::Id.eq(&connector_id))
        .filter(bot_connector::Column::BotId.eq(&bot_id))
        .exec(&state.db)
        .await?;
    if row.auth_kind == AUTH_MCP_OAUTH
        && let Ok(grant) = mcp_oauth::open_grant(&state, &row)
    {
        mcp_oauth::forget(&state, &sub, &grant).await;
    }
    Ok(StatusCode::NO_CONTENT)
}

/// Asks a CalDAV server for its calendars again with the stored password. The chosen calendar
/// stays while the server still offers it.
async fn refresh_calendars(
    state: &AppState,
    owner: &str,
    row: bot_connector::Model,
) -> Result<Json<BotConnector>, ApiError> {
    let password = open_password(state, &row).map_err(|message| {
        ApiError::coded(StatusCode::CONFLICT, "BOT_CONNECTOR_NO_SIGN_IN", message)
    })?;
    let calendars = calendars_at(
        state,
        owner,
        &row.bot_id,
        (&row.label, row.url.as_deref().unwrap_or_default()),
        row.auth_ref.as_deref().unwrap_or_default(),
        &password,
    )
    .await?;
    let kept = row
        .calendar_url
        .clone()
        .filter(|url| calendars.iter().any(|calendar| &calendar.url == url));
    let chosen = kept.or_else(|| choose_calendar(&calendars, None).ok());
    let mut active: bot_connector::ActiveModel = row.into();
    active.calendars = Set(Some(serde_json::json!(calendars)));
    active.calendar_url = Set(chosen);
    active.updated_at = Set(Utc::now().fixed_offset());
    Ok(Json(info(active.update(&state.db).await?)?))
}

fn tools_from(output: &str) -> Result<Vec<ConnectorToolInfo>, ApiError> {
    let envelope: serde_json::Value = serde_json::from_str(output).map_err(|_| {
        ApiError::service_unavailable("The executor answered with something unreadable")
    })?;
    if envelope["status"] != "ok" {
        let message = envelope["message"]
            .as_str()
            .or_else(|| envelope["error"]["message"].as_str())
            .unwrap_or("The server could not be reached");
        return Err(ApiError::coded(
            StatusCode::BAD_GATEWAY,
            "BOT_CONNECTOR_UNREACHABLE",
            message.to_string(),
        ));
    }
    serde_json::from_value(envelope["result"]["tools"].clone())
        .map_err(|_| ApiError::service_unavailable("The tool list was unreadable"))
}

#[utoipa::path(
    post,
    path = "/bots/{bot_id}/connectors/{connector_id}/refresh",
    tag = "Bots",
    params(
        ("bot_id" = String, Path, description = "Your bot's id"),
        ("connector_id" = String, Path, description = "The connector's id")
    ),
    responses(
        (status = 200, description = "The MCP server was asked for its tools, or the CalDAV server for its calendars; the connector holds the new list", body = BotConnectorSchema),
        (status = 400, description = "Only MCP servers and CalDAV calendars can be refreshed; or the CalDAV server refused the sign-in or could not be reached (the message says why)"),
        (status = 401, description = "Not signed in"),
        (status = 404, description = "You have no such bot or connector"),
        (status = 409, description = "The bot cannot have a workspace (Flux), or its workspace is being deleted"),
        (status = 502, description = "BOT_CONNECTOR_UNREACHABLE: the server did not answer"),
        (status = 503, description = "This server has no executor to reach MCP or CalDAV servers")
    ),
    security(("bearer_auth" = []))
)]
#[tracing::instrument(
    name = "POST /bots/{bot_id}/connectors/{connector_id}/refresh",
    skip(state, user)
)]
pub async fn refresh_bot_connector(
    State(state): State<AppState>,
    Extension(user): Extension<AppUser>,
    Path((bot_id, connector_id)): Path<(String, String)>,
) -> Result<Json<BotConnector>, ApiError> {
    let sub = user.sub()?;
    let row = owned_connector(&state.db, &sub, &bot_id, &connector_id).await?;
    if row.kind == ConnectorKind::Caldav.column() {
        return refresh_calendars(&state, &sub, row).await;
    }
    if row.kind != ConnectorKind::Mcp.column() {
        return Err(invalid(
            "Only an MCP server or a CalDAV calendar can be refreshed",
        ));
    }
    Ok(Json(info(refresh_tool_list(&state, &sub, row).await?)?))
}

/// Asks an MCP server for its tools on the executor and keeps the list with the connector.
pub(crate) async fn refresh_tool_list(
    state: &AppState,
    sub: &str,
    row: bot_connector::Model,
) -> Result<bot_connector::Model, ApiError> {
    let (bot_id, connector_id) = (row.bot_id.clone(), row.id.clone());
    let executor = crate::bot_tools::executor_for(state).ok_or_else(|| {
        ApiError::service_unavailable("This server has no executor, so it cannot reach MCP servers")
    })?;
    let workspace = workspace::ensure(state, sub, &bot_id).await?.app_id;
    let entry = entry_of(state, &row)
        .ok_or_else(|| ApiError::internal("The connector has an unknown kind or policy"))?;
    let authorization = authorization_of(state, sub, &row)
        .await
        .map_err(|message| {
            ApiError::coded(StatusCode::CONFLICT, "BOT_CONNECTOR_NO_SIGN_IN", message)
        })?;
    let credentials = crate::bot_tools::owner_credentials(state, sub, &workspace)
        .await
        .map_err(|error| ApiError::internal(format!("Cannot scope credentials: {error}")))?;
    let job = ToolJob {
        tool: flow_like_bot_tools::services::CONNECTOR_REFRESH.to_string(),
        args: serde_json::json!({ "connector": connector_id }),
        owner: sub.to_string(),
        bot_id: bot_id.clone(),
        turn_id: format!("connector-refresh-{}", uuid::Uuid::new_v4().simple()),
        workspace: workspace.clone(),
        scope: JobScope {
            storage: false,
            data_connections: false,
            classification: DataClassification::Public,
            apps: Vec::new(),
        },
        credentials: BTreeMap::from([(
            workspace.clone(),
            serde_json::to_value(credentials).map_err(|error| {
                ApiError::internal(format!("Cannot encode credentials: {error}"))
            })?,
        )]),
        models: Default::default(),
        allow_expensive_documents: false,
        secrets: Default::default(),
        connectors: vec![JobConnector {
            entry,
            authorization,
        }],
        skill_call: None,
        files: Vec::new(),
    };
    let principal = BotUser {
        bot_id: bot_id.clone(),
        turn_id: job.turn_id.clone(),
        conv_id: None,
    };
    let text = serde_json::to_string(&job)
        .map_err(|error| ApiError::internal(format!("Cannot encode the job: {error}")))?;
    let reply = executor
        .run(sub, &principal, &workspace, text, REFRESH_TIMEOUT)
        .await
        .map_err(|error| {
            tracing::warn!(%error, "[bot_connectors] the tool list refresh failed on the executor");
            ApiError::coded(
                StatusCode::BAD_GATEWAY,
                "BOT_CONNECTOR_UNREACHABLE",
                "The executor could not reach the server",
            )
        })?;
    let mut tools = tools_from(&reply.output)?;
    tools.truncate(MAX_TOOLS_SNAPSHOT);
    let mut active: bot_connector::ActiveModel = row.into();
    active.tools_snapshot = Set(serde_json::json!(tools));
    active.updated_at = Set(Utc::now().fixed_offset());
    Ok(active.update(&state.db).await?)
}
