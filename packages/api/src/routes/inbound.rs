//! Inbound REST + MCP routers.
//!
//! These routers translate untrusted external HTTP traffic into event
//! dispatches. They live outside `/api/v1/apps/...` because they don't use
//! the standard JWT middleware — authentication is per-registration and
//! enforced from `EventRemoteAuth` config (locked decision: inbound REST
//! does NOT require the caller to hold the `ExecuteEvents` permission).
//!
//! ```text
//! ANY  /r/{slug_or_id}           inbound REST — root path ("/")
//! ANY  /r/{slug_or_id}/{*path}   inbound REST — function/file/openapi
//! ANY  /m/{slug_or_id}           inbound MCP streamable HTTP
//! ```
//!
//! The inbound routers are wrapped with CORS, decompression, compression,
//! body-size and error-reporting layers in `lib.rs` (without the JWT
//! middleware).

use flow_like_storage::object_store::ObjectStoreExt;
use std::{collections::HashMap, str::FromStr, time::Duration};

use axum::{
    Json, Router,
    body::Bytes,
    extract::{Path, RawQuery, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::any,
};
use flow_like::flow::{
    board::Board,
    event::Event as CoreEvent,
    execution::{ExecutionEnvironment, UserExecutionContext, egress::GuardedHttpClient},
    node::Node,
    pin::{Pin, PinType, ValueType},
    variable::VariableType,
};
use flow_like::flow_like_model_provider::egress::ProviderEgress;
use jsonwebtoken::{
    Algorithm,
    jwk::{AlgorithmParameters, Jwk, JwkSet, KeyAlgorithm, KeyOperations, PublicKeyUse},
};
use sea_orm::{ActiveValue::Set, ColumnTrait, EntityTrait, QueryFilter};
use serde_json::{Value, json};

use crate::{
    bot_flow::{BotFlowRun, bind_executor, credential_target},
    correlation::CorrelationContext,
    credentials::validate_path_component,
    entity::{
        event, event_remote_auth, event_remote_registration, event_setup, event_sink,
        execution_run,
        prelude::EventRemoteAuth,
        sea_orm_active_enums::{RunMode, RunStatus},
    },
    error::ApiError,
    execution::{
        ByteStream, DispatchRequest, DispatchTrigger, ExecutionBackend, ExecutionJwtError,
        ExecutionJwtParams, MissingResult, TokenType, collect_generic_result_observed,
        executor_response_bytes, is_jwt_configured, rejection, resolve_wasm_packages,
        sign_execution_jwt, sign_unattended_execution_jwt, stream_http_response,
        variant::{self, ResolvedTarget, STABLE_VARIANT, SplitKey, dispatch_event_json},
        wants_http_event_stream,
    },
    media_links,
    middleware::jwt::{AppUser, BotUser, ConnectedAppUser, OpenIDUser},
    permission::role_permission::RolePermissions,
    routes::{
        app::events::{
            db::{db_model_to_event, decrypt_token},
            parse_version_tuple,
            setup_event::find_event_setup,
        },
        sink::trigger::{
            PinnedFire, SinkUse, pin_fire_for, recheck_fire_for, resolve_sink_run_as,
            run_oauth_tokens, sign_in_failure,
        },
    },
    state::AppState,
    utils::event_alias as alias_util,
};

/// Identity of the caller an inbound event run serves. Calls through the
/// app-connection proxy are threaded into the dispatched run so cross-app
/// REST/MCP hops stay part of the caller's process case (chain, parent run,
/// correlation). A Flow-Like person who called runs the event as themselves;
/// every other caller, public inbound traffic included, runs it as the event's
/// run-as user.
#[derive(Clone, Default)]
pub(crate) struct ProxyCallerContext {
    pub app_chain: Option<Vec<String>>,
    pub parent_run_id: Option<String>,
    pub correlation: Option<CorrelationContext>,
    /// The connected app's execution identity: the role the connection grants,
    /// bounded by the person it passed through, and that subject as
    /// `on_behalf_of`. The proxy resolves this to authorize the call, so
    /// handing it to the run costs nothing and is the only way a flow can see
    /// who reached it.
    ///
    /// Public OAuth only supplies this when Flow-Like authentication is enabled
    /// and the platform has verified the token and the user's app permissions.
    pub user_context: Option<UserExecutionContext>,
    /// The Flow-Like person the run acts as, with their own profile and private
    /// Bits and never the sink's saved profile: a member operation's caller, a
    /// verified Flow-Like login on public MCP, or the person an app connection
    /// passed through, member or not. None of them sends OAuth sign-ins here, so
    /// the run uses the sign-ins saved with the event.
    pub member: Option<MemberExecutionIdentity>,
    /// A bot that called through [`dispatch_bot_mcp_operation`]. The run is paid by its owner
    /// but carries the bot: its credentials, its technical user and an executor token bound to
    /// it. It borrows nothing from the event's sink and never takes a person's profile.
    bot: Option<std::sync::Arc<BotFlowRun>>,
    /// A first-party caller that shows what an MCP tool run pushed to the chat: the run's chat
    /// events ride under the result's `_meta`. Public MCP never sets it.
    chat_events: bool,
}

#[derive(Clone)]
pub(crate) struct MemberExecutionIdentity {
    pub user_id: String,
    pub technical_user_id: Option<String>,
    pub profile_id: Option<String>,
}

impl MemberExecutionIdentity {
    /// A signed-in person with their default profile for the app.
    fn person(user_id: &str) -> Self {
        Self {
            user_id: user_id.to_owned(),
            technical_user_id: None,
            profile_id: None,
        }
    }
}

impl ProxyCallerContext {
    /// A call through the app-connection proxy with the connection's execution
    /// identity. The person the connection passed through runs the event as
    /// themselves; without one the run acts as the event's run-as user, like a
    /// public call.
    pub(crate) fn through_connection(
        app: &ConnectedAppUser,
        user_context: UserExecutionContext,
    ) -> Self {
        Self {
            app_chain: Some(app.app_chain.clone()),
            parent_run_id: app.run_id.clone(),
            correlation: app.correlation.clone(),
            user_context: Some(user_context),
            member: app.person().map(MemberExecutionIdentity::person),
            bot: None,
            chat_events: false,
        }
    }

    /// A verified Flow-Like login on a public surface: the run acts as that person.
    fn signed_in(user_id: &str, user_context: UserExecutionContext) -> Self {
        Self {
            user_context: Some(user_context),
            member: Some(MemberExecutionIdentity::person(user_id)),
            ..Default::default()
        }
    }

    fn uses_sink_credentials(&self) -> bool {
        self.member.is_none() && self.bot.is_none()
    }

    /// A bot's run takes neither the sink's run-as user nor the sign-ins saved with the event:
    /// those belong to a person the bot may not act as.
    fn borrows_from_sink(&self, sink: &event_sink::Model) -> bool {
        self.bot.is_none() && self.sink_use().borrows_from(sink)
    }

    /// A public call that neither signed in nor came through an app connection. A sign-in saved
    /// with the event that must be connected again answers it 409 `OAUTH_RECONNECT_REQUIRED`
    /// without naming the provider.
    fn anonymous(&self) -> bool {
        self.member.is_none() && self.app_chain.is_none()
    }

    /// A person's run is stopped only by a sink a person switched off, not by a release's
    /// pause, and takes only the sign-ins saved with it; any other run uses the sink's run-as
    /// user, and either stops it.
    fn sink_use(&self) -> SinkUse {
        if self.member.is_some() || self.bot.is_some() {
            SinkUse::Person
        } else {
            SinkUse::RunAs
        }
    }

    fn dispatch_trigger(&self) -> DispatchTrigger {
        if self.member.is_some() || self.bot.is_some() {
            DispatchTrigger::User
        } else {
            DispatchTrigger::System
        }
    }

    /// The run's executor token. A run no person called is marked unattended, so the apps it
    /// calls through connections never take the event's run-as user for a person.
    fn sign_executor_jwt(&self, params: ExecutionJwtParams) -> Result<String, ExecutionJwtError> {
        if self.member.is_some() || self.bot.is_some() {
            sign_execution_jwt(params)
        } else {
            sign_unattended_execution_jwt(params)
        }
    }

    fn execution_identity(
        &self,
        sink_user_id: Option<String>,
        fallback_subject: String,
    ) -> (Option<String>, String, Option<String>) {
        if let Some(member) = &self.member {
            return (
                Some(member.user_id.clone()),
                member.user_id.clone(),
                member.technical_user_id.clone(),
            );
        }
        if let Some(bot) = &self.bot {
            return (
                Some(bot.owner_id().to_owned()),
                bot.owner_id().to_owned(),
                Some(bot.bot_id().to_owned()),
            );
        }
        let subject = sink_user_id.clone().unwrap_or(fallback_subject);
        (sink_user_id, subject, None)
    }
}

const INBOUND_RESULT_TIMEOUT: Duration = Duration::from_secs(120);
const MCP_DEFAULT_PROTOCOL_VERSION: &str = "2025-06-18";
const MCP_SUPPORTED_PROTOCOL_VERSIONS: &[&str] = &["2025-06-18", "2025-03-26", "2024-11-05"];
const MCP_WELL_KNOWN_OAUTH_PATH: &str = "/.well-known/oauth-protected-resource";
const MCP_BROWSER_INSPECTOR_TEMPLATE: &str = include_str!("../../../../assets/mcp-inspector.html");
/// The API bearer token occupies `Authorization` on app-connection proxy
/// requests. Callers put registration-level Basic/Bearer/OAuth credentials in
/// this header instead; the proxy restores them to `Authorization` only for
/// the event registration auth check. Single definition shared with the
/// catalog nodes that send it (any rename here changes both sides at once).
/// NOTE: the MCP CORS `Access-Control-Allow-Headers` list in
/// `mcp_options_response` must include this header name verbatim.
pub(crate) use flow_like_types::PROXY_EVENT_AUTHORIZATION_HEADER;
use flow_like_types::app_chat::ChatEventLog;

pub fn rest_routes() -> Router<AppState> {
    Router::new()
        .route("/{slug_or_id}", any(inbound_rest_root))
        .route("/{slug_or_id}/{*path}", any(inbound_rest))
}

pub fn mcp_routes() -> Router<AppState> {
    Router::new()
        .route("/{slug_or_id}", any(inbound_mcp_root))
        .route("/{slug_or_id}/{*path}", any(inbound_mcp))
}

#[tracing::instrument(name = "INBOUND /r/{slug}", skip(state, raw_query, headers, body))]
async fn inbound_rest_root(
    State(state): State<AppState>,
    Path(slug_or_id): Path<String>,
    RawQuery(raw_query): RawQuery,
    headers: HeaderMap,
    method: axum::http::Method,
    body: Bytes,
) -> Response {
    match dispatch_inbound_rest(
        &state,
        &slug_or_id,
        "",
        raw_query.as_deref().unwrap_or(""),
        &headers,
        &method,
        &body,
    )
    .await
    {
        Ok(resp) => resp,
        Err(api_err) => api_err.into_response(),
    }
}

#[tracing::instrument(
    name = "INBOUND /r/{slug}/{path}",
    skip(state, path, raw_query, headers, body)
)]
async fn inbound_rest(
    State(state): State<AppState>,
    Path((slug_or_id, path)): Path<(String, String)>,
    RawQuery(raw_query): RawQuery,
    headers: HeaderMap,
    method: axum::http::Method,
    body: Bytes,
) -> Response {
    match dispatch_inbound_rest(
        &state,
        &slug_or_id,
        &path,
        raw_query.as_deref().unwrap_or(""),
        &headers,
        &method,
        &body,
    )
    .await
    {
        Ok(resp) => resp,
        Err(api_err) => api_err.into_response(),
    }
}

#[tracing::instrument(name = "INBOUND /m/{slug}", skip(state, raw_query, headers, body))]
async fn inbound_mcp_root(
    State(state): State<AppState>,
    Path(slug_or_id): Path<String>,
    RawQuery(raw_query): RawQuery,
    headers: HeaderMap,
    method: axum::http::Method,
    body: Bytes,
) -> Response {
    match dispatch_inbound_mcp(
        &state,
        &slug_or_id,
        "",
        raw_query.as_deref().unwrap_or(""),
        &headers,
        &method,
        &body,
    )
    .await
    {
        Ok(resp) => resp,
        Err(api_err) => api_err.into_response(),
    }
}

#[tracing::instrument(
    name = "INBOUND /m/{slug}/{path}",
    skip(state, path, raw_query, headers, body)
)]
async fn inbound_mcp(
    State(state): State<AppState>,
    Path((slug_or_id, path)): Path<(String, String)>,
    RawQuery(raw_query): RawQuery,
    headers: HeaderMap,
    method: axum::http::Method,
    body: Bytes,
) -> Response {
    match dispatch_inbound_mcp(
        &state,
        &slug_or_id,
        &path,
        raw_query.as_deref().unwrap_or(""),
        &headers,
        &method,
        &body,
    )
    .await
    {
        Ok(resp) => resp,
        Err(api_err) => api_err.into_response(),
    }
}

/// Enforces the event's exposure against the surface it was reached on.
/// `is_public_surface` is true for the public inbound routers and false for
/// the authenticated app-connection proxy.
///
/// - A `PUBLIC` event on the proxy → 403 (call it via its public endpoint).
/// - An `INTERNAL` event on the public router → 404 (never publicly exposed;
///   404 rather than 403 so its existence is not revealed).
#[allow(clippy::result_large_err)] // Err is axum's Response, the currency type of this module
fn enforce_exposure(event_row: &event::Model, is_public_surface: bool) -> Result<(), Response> {
    let internal = flow_like::flow::event::EventExposure::parse(&event_row.exposure).is_internal();
    if is_public_surface && internal {
        return Err((StatusCode::NOT_FOUND, Json(json!({ "error": "not found" }))).into_response());
    }
    if !is_public_surface && !internal {
        return Err((
            StatusCode::FORBIDDEN,
            Json(json!({
                "error": "This event is public; call it through its public endpoint, not the app-connection proxy"
            })),
        )
            .into_response());
    }
    Ok(())
}

/// Headers to use for the registration auth check and downstream forwarding.
/// On the public surface this is the request's own header map (borrowed, no
/// allocation on the hot path); on the internal proxy surface the forwarded
/// registration credential is restored to `Authorization` in an owned copy.
fn registration_auth_headers(
    headers: &HeaderMap,
    is_public_surface: bool,
) -> std::borrow::Cow<'_, HeaderMap> {
    if is_public_surface {
        return std::borrow::Cow::Borrowed(headers);
    }
    let mut auth_headers = headers.clone();
    let registration_authorization = auth_headers.remove(PROXY_EVENT_AUTHORIZATION_HEADER);
    auth_headers.remove(axum::http::header::AUTHORIZATION);
    // Also drop the edge's forwarded copy of the proxy caller's Authorization
    // (CloudFront OAC), which would otherwise shadow the restored
    // registration credential in `viewer_authorization`.
    auth_headers.remove(crate::middleware::jwt::FORWARDED_AUTHORIZATION_HEADER);
    if let Some(value) = registration_authorization {
        auth_headers.insert(axum::http::header::AUTHORIZATION, value);
    }
    std::borrow::Cow::Owned(auth_headers)
}

/// One variant's serving assignment for an inbound request: the registration
/// bucket to read (name + event version) and the dispatch target.
struct ServedVariant {
    /// [`STABLE_VARIANT`] or a Live variant's name — the bucket's equality
    /// scope for every registration and auth lookup on this request.
    name: String,
    /// The bucket's event version: the variant's `EventSetup` pointer, or the
    /// legacy `event.last_setup_version` fallback for stable.
    version: String,
    target: ResolvedTarget,
    /// An explicit pin (header, query, or MCP session prefix) chose this
    /// variant — pinned requests keep their variant's OpenAPI rows (§8.5).
    pinned: bool,
}

/// A populated serving pointer is the servability signal: the in-txn persist
/// only stamps `eventVersion`/`boardId` on success, while a re-setup flips
/// `setup_status` on the same row to `running`/`error` — health metadata, not
/// a serving signal.
pub(crate) fn has_serving_pointer(row: &event_setup::Model) -> bool {
    !row.event_version.is_empty() && !row.board_id.is_empty()
}

/// What the stable bucket serves: the registration version plus the dispatch
/// target its rows were built against.
struct StableServing {
    version: String,
    target: ResolvedTarget,
}

/// The stable serving assignment: the stable `EventSetup` pointer when
/// present — its board pointer names what the bucket's registrations point
/// at, which mid-promote can trail the event row's freshly promoted primary —
/// else the legacy `last_setup_version` scalar (pre-backfill) serving the
/// row's primary.
async fn stable_serving(
    state: &AppState,
    event_row: &event::Model,
    core_event: &CoreEvent,
) -> Result<Option<StableServing>, ApiError> {
    let row = find_event_setup(&state.db, &event_row.app_id, &event_row.id, STABLE_VARIANT)
        .await
        .map_err(ApiError::from)?
        .filter(has_serving_pointer);
    if let Some(row) = row {
        let mut target = ResolvedTarget::primary(core_event);
        target.board_id = row.board_id;
        target.board_version = row.board_version.as_deref().and_then(parse_version_tuple);
        return Ok(Some(StableServing {
            version: row.event_version,
            target,
        }));
    }
    Ok(event_row
        .last_setup_version
        .clone()
        .map(|version| StableServing {
            version,
            target: ResolvedTarget::primary(core_event),
        }))
}

/// Explicit inbound variant pin: the `x-flow-like-variant` header, else the
/// `__variant` query parameter. Only the primary's reserved name and the
/// event's Live variants are valid — cached specs and credentials hang off
/// the name, so a typo must fail loudly instead of hashing into a share.
fn inbound_variant_pin(
    headers: &HeaderMap,
    raw_query: &str,
    core_event: &CoreEvent,
) -> Result<Option<String>, ApiError> {
    let pin = headers
        .get(variant::VARIANT_PIN_HEADER)
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| {
            parse_query_single(raw_query)
                .remove("__variant")
                .map(|value| value.trim().to_string())
                .filter(|value| !value.is_empty())
        });
    let Some(pin) = pin else {
        return Ok(None);
    };
    if pin == STABLE_VARIANT {
        return Ok(Some(pin));
    }
    match variant::explicit_selection(core_event, Some(&pin), None) {
        Ok(variant::ExplicitSelection::Variant(name)) => Ok(Some(name)),
        Ok(_) => Ok(None),
        Err(error) => Err(ApiError::bad_request(error)),
    }
}

/// The stickiest split identity an inbound request offers (D4's inbound
/// tail): the proxy caller's subject when one exists, else the remote
/// address, else an honest per-request draw.
fn inbound_split_key(caller: &ProxyCallerContext, headers: &HeaderMap) -> SplitKey {
    if let Some(subject) = caller.user_context.as_ref().and_then(|context| {
        Some(context.sub.as_str())
            .filter(|sub| !sub.is_empty())
            .or(context.on_behalf_of.as_deref())
            .filter(|subject| !subject.is_empty())
    }) {
        return SplitKey {
            source: variant::SPLIT_SOURCE_SUBJECT,
            value: subject.to_string(),
        };
    }
    let remote_addr = inbound_remote_addr(headers);
    if !remote_addr.is_empty() {
        return SplitKey {
            source: variant::SPLIT_SOURCE_REMOTE_ADDR,
            value: remote_addr,
        };
    }
    SplitKey {
        source: variant::SPLIT_SOURCE_RUN_ID,
        value: flow_like_types::create_id(),
    }
}

/// Resolve which variant's bucket serves this request. An explicit pin wins
/// over the hashed split; a Live variant whose `EventSetup` row has no
/// serving pointer (no successful setup yet) has no inbound surface and
/// falls back to stable. `None` means nothing serves — the event has no
/// completed setup at all.
async fn resolve_served_variant(
    state: &AppState,
    event_row: &event::Model,
    core_event: &CoreEvent,
    pin: Option<&str>,
    split_key: &SplitKey,
    stable: Option<&StableServing>,
) -> Result<Option<ServedVariant>, ApiError> {
    let (target, pinned) = match pin {
        Some(name) if name == STABLE_VARIANT => (ResolvedTarget::primary(core_event), true),
        Some(name) => (
            variant::resolve_live_variant(core_event, &SplitKey::pin(name)),
            true,
        ),
        None => (variant::resolve_live_variant(core_event, split_key), false),
    };
    if let Some(name) = target.variant_name.clone() {
        let setup = find_event_setup(&state.db, &event_row.app_id, &event_row.id, &name)
            .await
            .map_err(ApiError::from)?
            .filter(has_serving_pointer);
        match setup {
            Some(row) => {
                return Ok(Some(ServedVariant {
                    name,
                    version: row.event_version,
                    target,
                    pinned,
                }));
            }
            None => {
                tracing::debug!(
                    event_id = %event_row.id,
                    variant = %name,
                    "variant has no live surface; serving stable"
                );
            }
        }
    }
    Ok(stable.map(|stable| ServedVariant {
        name: STABLE_VARIANT.to_string(),
        version: stable.version.clone(),
        target: stable.target.clone(),
        pinned,
    }))
}

/// The variant name a client-supplied MCP session id pins: its `{variant}~`
/// prefix, when that names the primary or a still-existing Live variant.
/// Anything else is not a pin — the caller hashes the full id instead, which
/// keeps arbitrary legacy `?sessionId=` values deterministic and sticky.
fn mcp_session_variant_pin(session_id: &str, core_event: &CoreEvent) -> Option<String> {
    let (name, _) = session_id.split_once('~')?;
    if name == STABLE_VARIANT {
        return Some(name.to_string());
    }
    match variant::explicit_selection(core_event, Some(name), None) {
        Ok(variant::ExplicitSelection::Variant(name)) => Some(name),
        _ => None,
    }
}

/// Mint an MCP session id carrying the served variant, so every later
/// request in the session — including one hitting another replica that has
/// to recreate the session — re-pins by parsing the prefix.
fn mint_mcp_session_id(served_variant: &str) -> String {
    format!("{}~{}", served_variant, uuid::Uuid::new_v4().simple())
}

/// The event row behind a resolved slug. An id-addressed slug loaded it during
/// resolution; an alias hit has not.
async fn resolved_event_row(
    state: &AppState,
    resolved: alias_util::ResolvedAlias,
) -> Result<event::Model, ApiError> {
    if let Some(event_row) = resolved.event {
        return Ok(event_row);
    }
    event::Entity::find_by_id(&resolved.event_id)
        .filter(event::Column::AppId.eq(&resolved.app_id))
        .one(&state.db)
        .await
        .map_err(ApiError::from)?
        .ok_or_else(|| ApiError::not_found("event not found"))
}

async fn dispatch_inbound_rest(
    state: &AppState,
    slug_or_id: &str,
    path: &str,
    raw_query: &str,
    headers: &HeaderMap,
    method: &axum::http::Method,
    body: &Bytes,
) -> Result<Response, ApiError> {
    let resolved = alias_util::resolve_for_event_type(&state.db, slug_or_id, None, "rest").await?;

    // Load event row to get last_setup_version + node_id (entry).
    let event_row = resolved_event_row(state, resolved).await?;

    dispatch_rest_for_event(
        state,
        &event_row,
        slug_or_id,
        path,
        raw_query,
        headers,
        method,
        body,
        true,
        None,
        &ProxyCallerContext::default(),
    )
    .await
}

/// Give a refused inbound call the same run history a dispatched one gets.
///
/// A published REST or MCP endpoint is often the only integration surface an
/// app exposes, and its 404s land in a caller the app owner cannot see. Without
/// a record, "the webhook stopped working" has no evidence anywhere.
async fn record_inbound_rejection(
    state: &AppState,
    event_row: &event::Model,
    stage: rejection::RejectionStage,
    reason: String,
    body: Option<&Bytes>,
) {
    let payload = body
        .filter(|body| !body.is_empty())
        .and_then(|body| serde_json::from_slice::<Value>(body).ok());

    let context = rejection::RejectedRunContext::new(event_row.app_id.clone(), stage, reason)
        .with_board(
            event_row.board_id.clone().unwrap_or_default(),
            event_row.board_version.clone(),
        )
        .with_event(event_row.id.clone(), event_row.node_id.clone())
        .with_event_version(Some(event_row.event_version.clone()))
        .with_payload(payload);

    rejection::record(state, context).await;
}

/// Matches and executes a REST registration of an event. Used by the public
/// inbound router and by the authenticated app-connection proxy. Both surfaces
/// enforce configured per-registration auth. The surface flag only controls
/// PUBLIC/INTERNAL exposure; `injected_auth` is emitted separately as
/// `_client.proxy` for caller attribution.
///
/// The serving variant is resolved before any registration lookup: an
/// explicit pin (`x-flow-like-variant` header / `__variant` query) wins, else
/// the hashed inbound split key assigns the canary share. All registration
/// and auth lookups are then scoped to that variant's bucket.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn dispatch_rest_for_event(
    state: &AppState,
    event_row: &event::Model,
    public_slug: &str,
    path: &str,
    raw_query: &str,
    headers: &HeaderMap,
    method: &axum::http::Method,
    body: &Bytes,
    is_public_surface: bool,
    injected_auth: Option<Value>,
    caller: &ProxyCallerContext,
) -> Result<Response, ApiError> {
    if !event_row.active || event_row.event_type != "rest" {
        return Err(ApiError::not_found("REST event not found or inactive"));
    }

    if let Err(response) = enforce_exposure(event_row, is_public_surface) {
        return Ok(response);
    }

    let resolved = alias_util::ResolvedAlias {
        event_id: event_row.id.clone(),
        app_id: event_row.app_id.clone(),
        event: None,
    };
    let slug_or_id = public_slug;

    let core_event = db_model_to_event(event_row.clone()).map_err(ApiError::internal_error)?;
    let stable = stable_serving(state, event_row, &core_event).await?;

    // Normalize path so `/foo` and `foo` match the same row.
    let normalized = normalize_inbound_path(path);

    // Auto-handle CORS pre-flight: respond with whatever methods the user
    // has registered for this path. CORS/Allow is a browser contract and
    // always describes the stable surface, never a canary share (§8.5).
    if method == axum::http::Method::OPTIONS {
        let Some(version) = stable.as_ref().map(|stable| stable.version.as_str()) else {
            let reason = "event has no completed setup; call POST /setup first";
            record_inbound_rejection(
                state,
                event_row,
                rejection::RejectionStage::Resolution,
                reason.to_string(),
                Some(body),
            )
            .await;
            return Err(ApiError::not_found(reason));
        };
        return Ok(build_options_response(state, &resolved, version, &normalized).await);
    }

    // Resolve the serving variant before any registration lookup: an explicit
    // pin wins, else the hashed inbound split key assigns the canary share.
    let pin = inbound_variant_pin(headers, raw_query, &core_event)?;
    let split_key = inbound_split_key(caller, headers);
    let served = resolve_served_variant(
        state,
        event_row,
        &core_event,
        pin.as_deref(),
        &split_key,
        stable.as_ref(),
    )
    .await?;
    let Some(served) = served else {
        let reason = "event has no completed setup; call POST /setup first";
        record_inbound_rejection(
            state,
            event_row,
            rejection::RejectionStage::Resolution,
            reason.to_string(),
            Some(body),
        )
        .await;
        return Err(ApiError::not_found(reason));
    };

    // Look up matching registration. Exact match wins over templated.
    let matched = match_registration(
        state,
        &resolved.app_id,
        &resolved.event_id,
        &served.version,
        &served.name,
        method,
        &normalized,
    )
    .await?;
    // OpenAPI bypass (§8.5): the kind is only known after the match, and an
    // unpinned request that hash-landed on a canary must still read the
    // stable spec/UI — a canary's share of `GET /openapi.json` would
    // otherwise advertise routes the other share does not serve.
    let mut registration_variant = served.name.clone();
    let matched = match matched {
        Some((registration, _))
            if !served.pinned
                && served.name != STABLE_VARIANT
                && matches!(
                    registration.kind.as_str(),
                    "rest_openapi" | "rest_openapi_ui"
                ) =>
        {
            registration_variant = STABLE_VARIANT.to_string();
            match stable.as_ref().map(|stable| stable.version.as_str()) {
                Some(version) => {
                    match_registration(
                        state,
                        &resolved.app_id,
                        &resolved.event_id,
                        version,
                        STABLE_VARIANT,
                        method,
                        &normalized,
                    )
                    .await?
                }
                None => None,
            }
        }
        other => other,
    };
    let Some((registration, path_params)) = matched else {
        let reason = format!("no registration matches {} {}", method, normalized);
        record_inbound_rejection(
            state,
            event_row,
            rejection::RejectionStage::Resolution,
            reason.clone(),
            Some(body),
        )
        .await;
        return Err(ApiError::not_found(reason));
    };
    let registration_headers = registration_auth_headers(headers, is_public_surface);

    // A connection role authorizes access to the proxy, but does not replace
    // auth explicitly configured on the matched event registration. The auth
    // row must come from the same variant bucket as the matched registration —
    // a caller is never verified against another variant's credential
    // material.
    let auth_claims = if let Some(auth_id) = &registration.auth_id {
        let auth = EventRemoteAuth::find_by_id(auth_id)
            .filter(event_remote_auth::Column::Variant.eq(registration_variant.as_str()))
            .one(&state.db)
            .await
            .map_err(ApiError::from)?
            .ok_or_else(|| {
                ApiError::internal_error(flow_like_types::anyhow!("dangling auth_id"))
            })?;
        verify_inbound_auth(
            state,
            &auth,
            &registration_headers,
            method,
            &normalized,
            body,
        )
        .await?
    } else {
        None
    };
    let client = client_metadata("rest", &registration_headers, auth_claims, injected_auth);

    match registration.kind.as_str() {
        "rest_fn" => {
            dispatch_rest_fn(
                state,
                event_row,
                &served.target,
                &registration,
                &normalized,
                raw_query,
                &path_params,
                &registration_headers,
                method,
                body,
                client,
                caller,
            )
            .await
        }
        "rest_openapi" => {
            // `extras_json` is populated at setup-time with the actual
            // OpenAPI spec (see `expand_rest_config`). Older rows that
            // pre-date the spec generation fall back to a minimal stub.
            let spec = registration
                .extras_json
                .clone()
                .and_then(|v| v.get("spec").cloned())
                .unwrap_or_else(|| json!({"openapi": "3.1.0", "info": {"title": "Flow Like REST", "version": "0.0.0"}, "paths": {}}));
            let spec = with_inbound_openapi_server(spec, slug_or_id);
            let mut resp = Json(spec).into_response();
            resp.headers_mut().insert(
                axum::http::header::CONTENT_TYPE,
                axum::http::HeaderValue::from_static(
                    "application/vnd.oai.openapi+json; charset=utf-8",
                ),
            );
            Ok(resp)
        }
        "rest_openapi_ui" => {
            let spec_path = registration
                .extras_json
                .as_ref()
                .and_then(|v| v.get("spec_path"))
                .and_then(|v| v.as_str())
                .map(normalize_inbound_path)
                .unwrap_or_else(|| "/openapi.json".to_string());
            let spec_url = format!("{}{}", inbound_base_path(slug_or_id), spec_path);
            let mut resp = axum::response::Html(openapi_ui_html(&spec_url)).into_response();
            resp.headers_mut().insert(
                axum::http::header::CONTENT_TYPE,
                axum::http::HeaderValue::from_static("text/html; charset=utf-8"),
            );
            Ok(resp)
        }
        "rest_file" => dispatch_rest_file(state, &registration, &path_params, method).await,
        other => Ok((
            StatusCode::NOT_IMPLEMENTED,
            Json(json!({
                "error": format!("inbound dispatch for kind '{other}' not implemented")
            })),
        )
            .into_response()),
    }
}

async fn dispatch_inbound_mcp(
    state: &AppState,
    slug_or_id: &str,
    path: &str,
    raw_query: &str,
    headers: &HeaderMap,
    method: &axum::http::Method,
    body: &Bytes,
) -> Result<Response, ApiError> {
    let resolved = alias_util::resolve_for_event_type(&state.db, slug_or_id, None, "mcp").await?;
    let event_row = resolved_event_row(state, resolved).await?;

    dispatch_mcp_for_event(
        state,
        &event_row,
        slug_or_id,
        path,
        raw_query,
        headers,
        method,
        body,
        true,
        None,
        &ProxyCallerContext::default(),
    )
    .await
}

/// Serves the MCP surface of an event. Both the public router and authenticated
/// app-connection proxy enforce configured per-registration auth. The surface
/// flag only controls PUBLIC/INTERNAL exposure.
///
/// The serving variant is resolved before the registration lookup: explicit
/// pin > a supplied session id's `{variant}~` prefix > the hashed split key
/// (the session id itself when supplied, else the inbound identity). Minted
/// session ids carry the served variant as their prefix, so a whole MCP
/// session stays on one variant across replicas and recreated sessions.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn dispatch_mcp_for_event(
    state: &AppState,
    event_row: &event::Model,
    public_slug: &str,
    path: &str,
    raw_query: &str,
    headers: &HeaderMap,
    method: &axum::http::Method,
    body: &Bytes,
    is_public_surface: bool,
    injected_auth: Option<Value>,
    caller: &ProxyCallerContext,
) -> Result<Response, ApiError> {
    if !event_row.active || event_row.event_type != "mcp" {
        return Err(ApiError::not_found("MCP event not found or inactive"));
    }

    if let Err(response) = enforce_exposure(event_row, is_public_surface) {
        return Ok(response);
    }

    let slug_or_id = public_slug;

    let core_event = db_model_to_event(event_row.clone()).map_err(ApiError::internal_error)?;
    let stable = stable_serving(state, event_row, &core_event).await?;

    let normalized = normalize_inbound_path(path);
    let registration_headers = registration_auth_headers(headers, is_public_surface);

    // Resolve the serving variant before the registration lookup. Session
    // stickiness: a minted session id carries its variant as a `{variant}~`
    // prefix, so replicas and recreated sessions re-pin by parse; a
    // client-supplied id without a valid prefix hashes as the split key.
    let pin = inbound_variant_pin(headers, raw_query, &core_event)?;
    let supplied_session_id = mcp_session_id(raw_query, &registration_headers);
    let session_pin = supplied_session_id
        .as_deref()
        .and_then(|session_id| mcp_session_variant_pin(session_id, &core_event));
    let split_key = match supplied_session_id.as_deref() {
        Some(session_id) => SplitKey {
            source: variant::SPLIT_SOURCE_SESSION,
            value: session_id.to_string(),
        },
        None => inbound_split_key(caller, headers),
    };
    let served = resolve_served_variant(
        state,
        event_row,
        &core_event,
        pin.as_deref().or(session_pin.as_deref()),
        &split_key,
        stable.as_ref(),
    )
    .await?
    .ok_or_else(|| ApiError::not_found("event has no completed setup; call POST /setup first"))?;

    if method == axum::http::Method::OPTIONS {
        return Ok(mcp_options_response(&registration_headers));
    }

    let registration = event_remote_registration::Entity::find()
        .filter(event_remote_registration::Column::AppId.eq(&event_row.app_id))
        .filter(event_remote_registration::Column::EventId.eq(&event_row.id))
        .filter(event_remote_registration::Column::EventVersion.eq(&served.version))
        .filter(event_remote_registration::Column::Variant.eq(served.name.as_str()))
        .filter(event_remote_registration::Column::Kind.eq("mcp_raw"))
        .one(&state.db)
        .await
        .map_err(ApiError::from)?
        .ok_or_else(|| ApiError::not_found("no MCP registration found"))?;
    let mut config = registration
        .extras_json
        .clone()
        .unwrap_or_else(|| json!({}));
    if !config.is_object() {
        return Err(ApiError::internal(
            "MCP registration config must be an object",
        ));
    }

    let endpoint_path = if is_public_surface {
        format!("/m/{}", urlencoding::encode(slug_or_id))
    } else {
        format!(
            "/api/v1/apps/{}/events/{}/mcp",
            urlencoding::encode(&event_row.app_id),
            urlencoding::encode(&event_row.id)
        )
    };
    // Read the authoritative auth row before discovery as well as execution.
    // Both must describe the same served variant and trust policy.
    let auth = if let Some(auth_id) = &registration.auth_id {
        Some(
            EventRemoteAuth::find_by_id(auth_id)
                .filter(event_remote_auth::Column::AppId.eq(&event_row.app_id))
                .filter(event_remote_auth::Column::EventId.eq(&event_row.id))
                .filter(event_remote_auth::Column::EventVersion.eq(&served.version))
                .filter(event_remote_auth::Column::Variant.eq(served.name.as_str()))
                .one(&state.db)
                .await?
                .ok_or_else(|| ApiError::internal("MCP registration auth is missing"))?,
        )
    } else {
        None
    };
    config["auth"] = auth
        .as_ref()
        .map(|auth| auth.config_json.clone())
        .unwrap_or(Value::Null);
    let flow_like_auth = mcp_flow_like_auth_enabled(&config, is_public_surface)?;
    let resource_url = if flow_like_auth {
        trusted_mcp_resource_url(&state.platform_config, &config["auth"], &endpoint_path)?
    } else {
        mcp_resource_url(&registration_headers, &endpoint_path)
    };

    if normalized == MCP_WELL_KNOWN_OAUTH_PATH && method == axum::http::Method::GET {
        return Ok(mcp_oauth_metadata_response(
            &registration_headers,
            &config,
            &resource_url,
        ));
    }

    if normalized != "/" {
        return Ok((
            StatusCode::NOT_FOUND,
            Json(json!({"error": "MCP endpoint not found"})),
        )
            .into_response());
    }

    let auth_result = if flow_like_auth {
        verify_mcp_platform_oauth(state, &config["auth"], &registration_headers, &resource_url)
            .await
            .map(Some)
    } else if let Some(auth) = &auth {
        verify_inbound_auth(
            state,
            auth,
            &registration_headers,
            method,
            &normalized,
            body,
        )
        .await
    } else {
        Ok(None)
    };
    let auth_claims = match auth_result {
        Ok(claims) => claims,
        Err(error) => {
            return Ok(mcp_auth_error_response(
                error,
                &registration_headers,
                &config["auth"],
                &resource_url,
            ));
        }
    };
    let member_caller = if flow_like_auth {
        Some(
            mcp_member_caller(
                state,
                &event_row.app_id,
                auth_claims
                    .as_ref()
                    .ok_or_else(|| ApiError::unauthorized("Missing OAuth identity"))?,
            )
            .await?,
        )
    } else {
        None
    };
    let caller = member_caller.as_ref().unwrap_or(caller);
    let client = client_metadata("mcp", &registration_headers, auth_claims, injected_auth);
    let session_scope = mcp_session_scope(&event_row.id, &client, caller);

    if method == axum::http::Method::POST {
        mcp_handle_post(
            state,
            event_row,
            &served,
            &config,
            raw_query,
            &registration_headers,
            body,
            client,
            caller,
            &session_scope,
        )
        .await
    } else if method == axum::http::Method::DELETE {
        Ok(mcp_handle_delete(raw_query, &registration_headers, &session_scope).await)
    } else if method == axum::http::Method::GET {
        Ok(mcp_handle_get(&endpoint_path, &registration_headers).await)
    } else {
        let mut resp = (
            StatusCode::METHOD_NOT_ALLOWED,
            Json(json!({"error": "Method Not Allowed"})),
        )
            .into_response();
        resp.headers_mut().insert(
            axum::http::header::ALLOW,
            axum::http::HeaderValue::from_static("GET, POST, DELETE, OPTIONS"),
        );
        apply_mcp_cors(resp.headers_mut(), &registration_headers);
        Ok(resp)
    }
}

fn normalize_inbound_path(path: &str) -> String {
    if path.starts_with('/') {
        path.to_string()
    } else if path.is_empty() {
        "/".to_string()
    } else {
        format!("/{path}")
    }
}

fn mcp_flow_like_auth_enabled(config: &Value, is_public_surface: bool) -> Result<bool, ApiError> {
    let enabled = match config.get("flow_like_auth") {
        None | Some(Value::Bool(false)) => false,
        Some(Value::Bool(true)) => true,
        _ => return Err(ApiError::internal("MCP flow_like_auth must be a boolean")),
    };
    if enabled && !is_oauth_auth(&config["auth"]) {
        return Err(ApiError::internal(
            "Flow-Like MCP authentication requires OAuth",
        ));
    }
    // Connected apps retain their connection role and registration auth.
    Ok(enabled && is_public_surface)
}

fn is_oauth_auth(auth: &Value) -> bool {
    auth.get("type")
        .and_then(Value::as_str)
        .is_some_and(|kind| canonical_auth_kind(kind) == "oauth_bearer")
}

fn trusted_mcp_resource_url(
    hub: &flow_like::hub::Hub,
    auth: &Value,
    endpoint_path: &str,
) -> Result<String, ApiError> {
    let openid = hub
        .authentication
        .as_ref()
        .filter(|auth| auth.variant.eq_ignore_ascii_case("openid"))
        .and_then(|auth| auth.openid.as_ref())
        .ok_or_else(|| ApiError::internal("Platform OpenID authentication is not configured"))?;
    let issuer = openid
        .issuer
        .as_deref()
        .or(openid.authority.as_deref())
        .ok_or_else(|| ApiError::internal("Platform OpenID issuer is not configured"))?;
    if !hub.secure {
        return Err(ApiError::internal(
            "Public MCP OAuth requires an HTTPS platform domain",
        ));
    }
    let mut resource = reqwest::Url::parse(&format!("https://{}", hub.domain))
        .map_err(|_| ApiError::internal("Invalid platform domain for MCP OAuth"))?;
    if hub.domain.chars().any(char::is_whitespace)
        || resource.host_str().is_none()
        || resource.path() != "/"
        || resource.query().is_some()
        || resource.fragment().is_some()
        || !resource.username().is_empty()
        || resource.password().is_some()
    {
        return Err(ApiError::internal("Invalid platform domain for MCP OAuth"));
    }
    resource.set_path(endpoint_path);
    validate_mcp_resource_config(auth, issuer, resource.as_str())?;
    Ok(resource.into())
}

fn validate_mcp_resource_config(
    auth: &Value,
    issuer: &str,
    resource: &str,
) -> Result<(), ApiError> {
    if auth.get("issuer").and_then(Value::as_str) != Some(issuer) {
        return Err(ApiError::internal(
            "MCP OAuth issuer must match the platform OpenID issuer",
        ));
    }
    let audience = auth
        .get("audience")
        .and_then(Value::as_str)
        .and_then(|value| reqwest::Url::parse(value).ok())
        .ok_or_else(|| {
            ApiError::internal("Flow-Like MCP OAuth requires an explicit resource audience")
        })?;
    if audience.as_str() != resource {
        return Err(ApiError::internal(
            "MCP OAuth audience must match the public MCP URL on the platform domain",
        ));
    }
    Ok(())
}

async fn verify_mcp_platform_oauth(
    state: &AppState,
    auth: &Value,
    headers: &HeaderMap,
    resource: &str,
) -> Result<Value, ApiError> {
    let token = crate::middleware::jwt::viewer_authorization(headers)
        .and_then(|value| value.strip_prefix("Bearer "))
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| ApiError::unauthorized("Missing OAuth bearer token"))?;
    let validated = state
        .validate_mcp_token(token, resource)
        .await
        .map_err(|_| ApiError::unauthorized("Invalid MCP access token"))?;
    let claims = json!(validated.claims);
    verify_oauth_scopes(auth, &claims)?;
    Ok(claims)
}

async fn mcp_member_caller(
    state: &AppState,
    app_id: &str,
    claims: &Value,
) -> Result<ProxyCallerContext, ApiError> {
    let sub = claims
        .get("sub")
        .and_then(Value::as_str)
        .filter(|sub| !sub.is_empty())
        .ok_or_else(|| ApiError::unauthorized("Missing OAuth subject"))?;
    let user = AppUser::OpenID(OpenIDUser {
        sub: sub.to_string(),
        // The bearer is restricted to the MCP resource. It is never forwarded
        // as a general platform API token or an upstream service credential.
        access_token: String::new(),
    });
    let permission = user.app_permission_fresh(app_id, state).await?;
    if !permission.has_permission(RolePermissions::ExecuteEvents) {
        return Err(ApiError::FORBIDDEN);
    }
    Ok(ProxyCallerContext::signed_in(
        sub,
        permission.to_user_context(),
    ))
}

fn mcp_auth_error_response(
    error: ApiError,
    headers: &HeaderMap,
    auth: &Value,
    resource: &str,
) -> Response {
    let status = error.status();
    let mut response = error.into_response();
    if is_oauth_auth(auth) && matches!(status, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN) {
        let quote = |value: &str| value.replace('\\', "\\\\").replace('"', "\\\"");
        let metadata = format!(
            "{}{MCP_WELL_KNOWN_OAUTH_PATH}",
            resource.trim_end_matches('/')
        );
        let mut challenge = format!("Bearer resource_metadata=\"{}\"", quote(&metadata));
        if status == StatusCode::FORBIDDEN {
            challenge.push_str(", error=\"insufficient_scope\"");
        } else if crate::middleware::jwt::viewer_authorization(headers).is_some() {
            challenge.push_str(", error=\"invalid_token\"");
        }
        if let Some(scopes) = auth.get("required_scopes").and_then(Value::as_array) {
            let scopes = scopes
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(" ");
            if !scopes.is_empty() {
                challenge.push_str(&format!(", scope=\"{}\"", quote(&scopes)));
            }
        }
        if let Ok(value) = axum::http::HeaderValue::from_str(&challenge) {
            response
                .headers_mut()
                .insert(axum::http::header::WWW_AUTHENTICATE, value);
        }
    }
    apply_mcp_cors(response.headers_mut(), headers);
    response
}

/// Use the published stable MCP contract for a caller authorized to execute this app.
/// The HTTP MCP surfaces keep their separate exposure and registration-auth policies.
pub(crate) async fn dispatch_member_mcp_operation(
    state: &AppState,
    event_row: &event::Model,
    method: &str,
    params: Value,
    member: MemberExecutionIdentity,
    user_context: UserExecutionContext,
    chat_events: bool,
) -> Result<Value, ApiError> {
    let client = json!({
        "protocol": "mcp",
        "proxy": {"via": "app_member", "sub": member.user_id},
    });
    let caller = ProxyCallerContext {
        member: Some(member),
        user_context: Some(user_context),
        chat_events,
        ..Default::default()
    };
    dispatch_mcp_operation(state, event_row, method, params, client, &caller).await
}

/// A bot's MCP operation. The bot must hold ExecuteEvents in the app and may run the event;
/// the owner pays, the run is recorded and credentialed as the bot.
pub(crate) async fn dispatch_bot_mcp_operation(
    state: &AppState,
    event_row: &event::Model,
    method: &str,
    params: Value,
    bot: BotUser,
) -> Result<Value, ApiError> {
    let user = AppUser::Bot(bot);
    let permission = user.app_permission_fresh(&event_row.app_id, state).await?;
    let run = BotFlowRun::admit_event(&user, &event_row.app_id, state, &event_row.id, false)
        .await?
        .ok_or_else(|| ApiError::forbidden("Only a bot may use the bot MCP operation"))?;
    let client = json!({
        "protocol": "mcp",
        "proxy": {"via": "app_bot", "sub": run.bot_id()},
    });
    let caller = ProxyCallerContext {
        user_context: Some(permission.to_user_context()),
        bot: Some(std::sync::Arc::new(run)),
        chat_events: true,
        ..Default::default()
    };
    dispatch_mcp_operation(state, event_row, method, params, client, &caller).await
}

async fn dispatch_mcp_operation(
    state: &AppState,
    event_row: &event::Model,
    method: &str,
    params: Value,
    client: Value,
    caller: &ProxyCallerContext,
) -> Result<Value, ApiError> {
    let (served, config) = served_mcp(state, event_row).await?;
    let response = dispatch_mcp_json_rpc(
        state,
        event_row,
        &served.target,
        &config,
        &json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}),
        &client,
        caller,
    )
    .await?;
    member_mcp_result(response)
}

/// What an active MCP event serves: its stable target and the configuration its setup registered.
async fn served_mcp(
    state: &AppState,
    event_row: &event::Model,
) -> Result<(StableServing, Value), ApiError> {
    if !event_row.active || event_row.event_type != "mcp" {
        return Err(ApiError::not_found("MCP event not found or inactive"));
    }
    let core_event = db_model_to_event(event_row.clone()).map_err(ApiError::internal_error)?;
    let served = stable_serving(state, event_row, &core_event)
        .await?
        .ok_or_else(|| ApiError::not_found("MCP event has no completed setup"))?;
    let registration = event_remote_registration::Entity::find()
        .filter(event_remote_registration::Column::AppId.eq(&event_row.app_id))
        .filter(event_remote_registration::Column::EventId.eq(&event_row.id))
        .filter(event_remote_registration::Column::EventVersion.eq(&served.version))
        .filter(event_remote_registration::Column::Variant.eq(STABLE_VARIANT))
        .filter(event_remote_registration::Column::Kind.eq("mcp_raw"))
        .one(&state.db)
        .await?
        .ok_or_else(|| ApiError::not_found("No MCP registration found"))?;
    Ok((
        served,
        registration.extras_json.unwrap_or_else(|| json!({})),
    ))
}

/// Where a bot's call of the MCP tool `name` starts its run: the served board and the tool's
/// function node. `None` when the event serves no tool of that name.
pub(crate) async fn bot_mcp_tool_start(
    state: &AppState,
    event_row: &event::Model,
    name: &str,
) -> Result<Option<(std::sync::Arc<crate::state::CachedBoard>, String)>, ApiError> {
    let (served, config) = served_mcp(state, event_row).await?;
    let function_refs = mcp_function_refs(&config);
    if function_refs.is_empty() {
        return Ok(None);
    }
    let cached = state
        .master_board_shared(
            &event_row.app_id,
            &served.target.board_id,
            state,
            served.target.board_version,
        )
        .await
        .map_err(mcp_board_load_error)?;
    let node_id = mcp_tool_entries(&cached.board, &function_refs)
        .into_iter()
        .find(|tool| tool.name == name)
        .map(|tool| tool.node_id);
    Ok(node_id.map(|node_id| (cached, node_id)))
}

fn member_mcp_result(response: Option<Value>) -> Result<Value, ApiError> {
    let response =
        response.ok_or_else(|| ApiError::internal("MCP operation returned no result"))?;
    if let Some(error) = response.get("error") {
        let message = error
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("MCP operation failed");
        return Err(ApiError::bad_request(message));
    }
    response
        .get("result")
        .filter(|result| result.is_object())
        .cloned()
        .ok_or_else(|| ApiError::internal("MCP operation returned an invalid result"))
}

fn inbound_base_path(slug_or_id: &str) -> String {
    format!("/r/{}", urlencoding::encode(slug_or_id))
}

fn with_inbound_openapi_server(mut spec: Value, slug_or_id: &str) -> Value {
    let Some(obj) = spec.as_object_mut() else {
        return spec;
    };

    obj.insert(
        "servers".to_string(),
        json!([{
            "url": inbound_base_path(slug_or_id),
            "description": "Flow-Like inbound REST endpoint"
        }]),
    );
    spec
}

fn openapi_ui_html(spec_path: &str) -> String {
    let spec_url =
        serde_json::to_string(spec_path).unwrap_or_else(|_| "\"/openapi.json\"".to_string());
    format!(
        r##"<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width, initial-scale=1">
  <title>Flow Like REST API</title>
  <link rel="icon" href="https://cdn.jsdelivr.net/npm/swagger-ui-dist@5/favicon-32x32.png">
  <link rel="stylesheet" href="https://cdn.jsdelivr.net/npm/swagger-ui-dist@5/swagger-ui.css">
  <style>
    html, body {{
      margin: 0;
      min-height: 100%;
      background: #ffffff;
    }}
    #swagger-ui .topbar {{
      background-color: #111827;
    }}
    #swagger-ui .topbar .download-url-wrapper .select-label {{
      color: #e5e7eb;
    }}
  </style>
</head>
<body>
  <div id="swagger-ui"></div>
  <script src="https://cdn.jsdelivr.net/npm/swagger-ui-dist@5/swagger-ui-bundle.js" crossorigin></script>
  <script src="https://cdn.jsdelivr.net/npm/swagger-ui-dist@5/swagger-ui-standalone-preset.js" crossorigin></script>
  <script>
    window.addEventListener("load", function () {{
      window.ui = SwaggerUIBundle({{
        url: {spec_url},
        dom_id: "#swagger-ui",
        deepLinking: true,
        displayRequestDuration: true,
        filter: true,
        persistAuthorization: true,
        showCommonExtensions: true,
        showExtensions: true,
        tryItOutEnabled: true,
        presets: [
          SwaggerUIBundle.presets.apis,
          SwaggerUIStandalonePreset
        ],
        plugins: [
          SwaggerUIBundle.plugins.DownloadUrl
        ],
        layout: "StandaloneLayout"
      }});
    }});
  </script>
</body>
</html>"##
    )
}

/// Build a CORS pre-flight response describing the methods the user has
/// registered for `normalized_path` on this event. Always permissive on
/// origin so browser-side callers don't need extra setup.
async fn build_options_response(
    state: &AppState,
    resolved: &alias_util::ResolvedAlias,
    version: &str,
    normalized_path: &str,
) -> Response {
    // Pre-flights always describe the stable surface (§8.5).
    let rows = match load_registration_routes(
        state,
        &resolved.app_id,
        &resolved.event_id,
        version,
        STABLE_VARIANT,
    )
    .await
    {
        Ok(rows) => rows,
        Err(_) => return StatusCode::NO_CONTENT.into_response(),
    };

    let mut methods: Vec<String> = rows
        .iter()
        .filter(|r| r.kind == "rest_fn" && registration_matches_path(r, normalized_path))
        .filter_map(|r| r.method.clone())
        .flat_map(|m| {
            if m.eq_ignore_ascii_case("ANY") {
                vec![
                    "GET".to_string(),
                    "POST".to_string(),
                    "PUT".to_string(),
                    "PATCH".to_string(),
                    "DELETE".to_string(),
                    "HEAD".to_string(),
                ]
            } else {
                vec![m.to_uppercase()]
            }
        })
        .collect();
    if rows
        .iter()
        .any(|r| r.kind == "rest_file" && rest_file_registration_matches_path(r, normalized_path))
    {
        methods.push("GET".to_string());
        methods.push("HEAD".to_string());
    }
    if rows
        .iter()
        .any(|r| openapi_registration_matches_get_path(r, normalized_path))
    {
        methods.push("GET".to_string());
    }
    methods.sort();
    methods.dedup();
    methods.push("OPTIONS".to_string());

    let allow = methods.join(", ");
    let mut resp = StatusCode::NO_CONTENT.into_response();
    let h = resp.headers_mut();
    if let Ok(v) = axum::http::HeaderValue::from_str(&allow) {
        h.insert(axum::http::header::ALLOW, v.clone());
        h.insert("access-control-allow-methods", v);
    }
    h.insert(
        "access-control-allow-origin",
        axum::http::HeaderValue::from_static("*"),
    );
    h.insert(
        "access-control-allow-headers",
        axum::http::HeaderValue::from_static("*"),
    );
    h.insert(
        "access-control-max-age",
        axum::http::HeaderValue::from_static("600"),
    );
    resp
}

fn openapi_registration_matches_get_path(r: &RegistrationRoute, normalized_path: &str) -> bool {
    match r.kind.as_str() {
        "rest_openapi" => {
            r.path == normalized_path
                || openapi_ui_path_from_registration(r).as_deref() == Some(normalized_path)
        }
        "rest_openapi_ui" => r.path == normalized_path,
        _ => false,
    }
}

fn openapi_ui_path_from_registration(r: &RegistrationRoute) -> Option<String> {
    r.extras_json
        .as_ref()
        .and_then(|extras| {
            extras
                .get("ui_path")
                .or_else(|| extras.get("route").and_then(|route| route.get("ui_path")))
        })
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|path| !path.is_empty())
        .map(normalize_inbound_path)
}

fn openapi_ui_extras(r: &event_remote_registration::Model) -> Value {
    let mut extras = r.extras_json.clone().unwrap_or_else(|| json!({}));
    if let Some(obj) = extras.as_object_mut() {
        obj.insert("spec_path".to_string(), Value::String(r.path.clone()));
        extras
    } else {
        json!({ "spec_path": r.path.clone() })
    }
}

/// Match a normalized path against either an exact registration path or a
/// `{name}` template. Returns true only if the segment counts match.
fn registration_matches_path(r: &RegistrationRoute, path: &str) -> bool {
    if r.path == path {
        return true;
    }
    match_template(&r.path, path).is_some()
}

/// Match a `{name}` template against a concrete path. Returns the
/// captured params (empty when there are none, `None` when the template
/// does not match).
fn match_template(template: &str, path: &str) -> Option<HashMap<String, String>> {
    let t_parts: Vec<&str> = template
        .trim_start_matches('/')
        .split('/')
        .filter(|s| !s.is_empty())
        .collect();
    let p_parts: Vec<&str> = path
        .trim_start_matches('/')
        .split('/')
        .filter(|s| !s.is_empty())
        .collect();
    if t_parts.len() != p_parts.len() {
        return None;
    }
    let mut params = HashMap::new();
    for (tseg, pseg) in t_parts.iter().zip(p_parts.iter()) {
        if let Some(name) = tseg.strip_prefix('{').and_then(|s| s.strip_suffix('}')) {
            let value = urlencoding::decode(pseg)
                .map(|c| c.into_owned())
                .unwrap_or_else(|_| (*pseg).to_string());
            params.insert(name.to_string(), value);
        } else if tseg != pseg {
            return None;
        }
    }
    Some(params)
}

fn rest_file_route_prefix(path: &str) -> Option<String> {
    let path = normalize_inbound_path(path);
    let prefix = path.strip_suffix("/{filename}")?;
    Some(if prefix.is_empty() {
        "/".to_string()
    } else {
        prefix.to_string()
    })
}

pub(crate) fn normalize_rest_file_mount_path(path: String) -> String {
    let trimmed = path.trim_end_matches('/');
    if trimmed.is_empty() {
        "/".to_string()
    } else {
        trimmed.to_string()
    }
}

fn rest_file_mount_path(path: &str) -> String {
    normalize_rest_file_mount_path(
        rest_file_route_prefix(path).unwrap_or_else(|| normalize_inbound_path(path)),
    )
}

fn rest_file_is_directory_registration(r: &RegistrationRoute) -> bool {
    r.extras_json
        .as_ref()
        .and_then(|extras| extras.get("directory"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
        || rest_file_route_prefix(&r.path).is_some()
}

fn rest_file_subpath_for_request(route_path: &str, normalized_path: &str) -> Option<String> {
    let mount = rest_file_mount_path(route_path);
    let subpath = if mount == "/" {
        normalized_path.strip_prefix('/')?
    } else if normalized_path == mount {
        ""
    } else {
        normalized_path.strip_prefix(&format!("{}/", mount.trim_end_matches('/')))?
    };
    Some(subpath.to_string())
}

fn rest_file_registration_matches_path(r: &RegistrationRoute, normalized_path: &str) -> bool {
    if !rest_file_is_directory_registration(r) {
        return r.path == normalized_path;
    }
    rest_file_subpath_for_request(&r.path, normalized_path).is_some()
}

fn app_scoped_content_path(
    app_id: &str,
    flow_path: &str,
    subpath: Option<&str>,
) -> Result<flow_like_storage::Path, ApiError> {
    validate_path_component(app_id, "app_id")
        .map_err(|_| ApiError::internal("event has invalid app id"))?;

    let app_prefix = format!("apps/{app_id}");
    let mut relative = flow_path
        .trim()
        .trim_start_matches('/')
        .trim_end_matches('/')
        .to_string();
    if relative == app_prefix {
        relative.clear();
    } else if let Some(rest) = relative.strip_prefix(&format!("{app_prefix}/")) {
        relative = rest.to_string();
    }

    let mut path = flow_like_storage::Path::from("apps").join(app_id);
    if !relative.is_empty() {
        path = append_object_path_segments(path, relative.as_str());
    }
    if let Some(subpath) = subpath {
        let subpath = subpath.trim_start_matches('/');
        if !subpath.is_empty() {
            path = append_object_path_segments(path, subpath);
        }
    }

    Ok(path)
}

fn append_object_path_segments(
    path: flow_like_storage::Path,
    value: &str,
) -> flow_like_storage::Path {
    flow_like_storage::join_object_path(&path, value)
}

/// What route matching reads of a registration. `extras_json` is rebuilt from
/// the keys matching looks at, so the generated spec a `rest_openapi` row stores
/// there only leaves the database for the row that is actually served.
struct RegistrationRoute {
    id: String,
    kind: String,
    method: Option<String>,
    path: String,
    extras_json: Option<Value>,
}

async fn load_registration_routes(
    state: &AppState,
    app_id: &str,
    event_id: &str,
    version: &str,
    variant: &str,
) -> Result<Vec<RegistrationRoute>, sea_orm::DbErr> {
    use sea_orm::{QuerySelect, sea_query::Expr};

    let rows = event_remote_registration::Entity::find()
        .select_only()
        .columns([
            event_remote_registration::Column::Id,
            event_remote_registration::Column::Kind,
            event_remote_registration::Column::Method,
            event_remote_registration::Column::Path,
        ])
        .expr_as(Expr::cust(r#""extrasJson"->'ui_path'"#), "ui_path")
        .expr_as(
            Expr::cust(r#""extrasJson"->'route'->'ui_path'"#),
            "route_ui_path",
        )
        .expr_as(Expr::cust(r#""extrasJson"->'directory'"#), "directory")
        .filter(event_remote_registration::Column::AppId.eq(app_id))
        .filter(event_remote_registration::Column::EventId.eq(event_id))
        .filter(event_remote_registration::Column::EventVersion.eq(version))
        .filter(event_remote_registration::Column::Variant.eq(variant))
        .into_tuple::<(
            String,
            String,
            Option<String>,
            String,
            Option<Value>,
            Option<Value>,
            Option<Value>,
        )>()
        .all(&state.db)
        .await?;

    Ok(rows
        .into_iter()
        .map(
            |(id, kind, method, path, ui_path, route_ui_path, directory)| {
                let mut extras = serde_json::Map::new();
                if let Some(ui_path) = ui_path {
                    extras.insert("ui_path".to_string(), ui_path);
                }
                if let Some(route_ui_path) = route_ui_path {
                    extras.insert("route".to_string(), json!({ "ui_path": route_ui_path }));
                }
                if let Some(directory) = directory {
                    extras.insert("directory".to_string(), directory);
                }
                RegistrationRoute {
                    id,
                    kind,
                    method,
                    path,
                    extras_json: (!extras.is_empty()).then(|| Value::Object(extras)),
                }
            },
        )
        .collect())
}

async fn load_matched_registration(
    state: &AppState,
    route: &RegistrationRoute,
    params: HashMap<String, String>,
) -> Result<Option<(event_remote_registration::Model, HashMap<String, String>)>, ApiError> {
    let registration = event_remote_registration::Entity::find_by_id(&route.id)
        .one(&state.db)
        .await
        .map_err(ApiError::from)?;
    Ok(registration.map(|registration| (registration, params)))
}

async fn match_registration(
    state: &AppState,
    app_id: &str,
    event_id: &str,
    version: &str,
    variant: &str,
    method: &axum::http::Method,
    normalized_path: &str,
) -> Result<Option<(event_remote_registration::Model, HashMap<String, String>)>, ApiError> {
    let rows = load_registration_routes(state, app_id, event_id, version, variant)
        .await
        .map_err(ApiError::from)?;

    let method_str = method.as_str().to_uppercase();
    let method_ok = |r: &RegistrationRoute| -> bool {
        r.method
            .as_deref()
            .map(|m| m.eq_ignore_ascii_case(&method_str) || m.eq_ignore_ascii_case("ANY"))
            .unwrap_or(true)
    };

    // 1. rest_fn — exact path + method match (most specific).
    if let Some(hit) = rows
        .iter()
        .find(|r| r.kind == "rest_fn" && r.path == normalized_path && method_ok(r))
    {
        return load_matched_registration(state, hit, HashMap::new()).await;
    }

    // 2. rest_fn — templated path + method match.
    for r in rows.iter().filter(|r| r.kind == "rest_fn" && method_ok(r)) {
        if let Some(params) = match_template(&r.path, normalized_path) {
            return load_matched_registration(state, r, params).await;
        }
    }

    // 3. rest_openapi — exact spec path or UI path, GET only.
    if method == axum::http::Method::GET
        && let Some(hit) = rows.iter().find(|r| {
            matches!(r.kind.as_str(), "rest_openapi" | "rest_openapi_ui")
                && r.path == normalized_path
        })
    {
        return load_matched_registration(state, hit, HashMap::new()).await;
    }
    if method == axum::http::Method::GET {
        for r in rows.iter().filter(|r| r.kind == "rest_openapi") {
            if openapi_ui_path_from_registration(r).as_deref() == Some(normalized_path) {
                let Some((mut hit, params)) =
                    load_matched_registration(state, r, HashMap::new()).await?
                else {
                    return Ok(None);
                };
                hit.extras_json = Some(openapi_ui_extras(&hit));
                hit.kind = "rest_openapi_ui".to_string();
                hit.path = normalized_path.to_string();
                return Ok(Some((hit, params)));
            }
        }
    }

    // 4. rest_file — exact file routes, then directory mount routes.
    // Directory mounts accept both `/static` and `/static/{filename}` config
    // shapes but are matched by their mount path, mirroring the local runtime.
    if matches!(method, &axum::http::Method::GET | &axum::http::Method::HEAD) {
        // 4a. Exact single-file route.
        if let Some(hit) = rows.iter().find(|r| {
            r.kind == "rest_file"
                && !rest_file_is_directory_registration(r)
                && r.path == normalized_path
        }) {
            return load_matched_registration(state, hit, HashMap::new()).await;
        }

        // 4b. Longest directory mount prefix.
        let mut best: Option<&RegistrationRoute> = None;
        for r in rows.iter().filter(|r| r.kind == "rest_file") {
            if !rest_file_is_directory_registration(r)
                || rest_file_subpath_for_request(&r.path, normalized_path).is_none()
            {
                continue;
            }
            let mount_len = rest_file_mount_path(&r.path).len();
            let best_mount_len = best
                .map(|b| rest_file_mount_path(&b.path).len())
                .unwrap_or(0);
            if mount_len > best_mount_len {
                best = Some(r);
            }
        }
        if let Some(hit) = best {
            let mut params = HashMap::new();
            params.insert(
                "__subpath".to_string(),
                rest_file_subpath_for_request(&hit.path, normalized_path).unwrap_or_default(),
            );
            return load_matched_registration(state, hit, params).await;
        }
    }

    Ok(None)
}

/// Verify inbound auth. All variants supported.
async fn verify_inbound_auth(
    state: &AppState,
    auth: &event_remote_auth::Model,
    headers: &HeaderMap,
    method: &axum::http::Method,
    normalized_path: &str,
    body: &Bytes,
) -> Result<Option<Value>, ApiError> {
    let cfg = &auth.config_json;
    let kind = cfg
        .get("type")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    match canonical_auth_kind(&kind) {
        "none" | "" => Ok(None),
        "api_key" => {
            let header = cfg
                .get("header")
                .and_then(|v| v.as_str())
                .unwrap_or("x-api-key");
            let expected = secret_config_value(cfg, "key", &state.encryption_key)?;
            let provided = headers
                .get(header)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("");
            if provided.is_empty() || !constant_time_eq(provided.as_bytes(), expected.as_bytes()) {
                return Err(ApiError::unauthorized("invalid api key"));
            }
            Ok(None)
        }
        "bearer_token" => {
            let expected = secret_config_value(cfg, "token", &state.encryption_key)?;
            let provided = crate::middleware::jwt::viewer_authorization(headers)
                .and_then(|v| v.strip_prefix("Bearer "))
                .unwrap_or("");
            if provided.is_empty() || !constant_time_eq(provided.as_bytes(), expected.as_bytes()) {
                return Err(ApiError::unauthorized("invalid bearer token"));
            }
            Ok(None)
        }
        "basic_auth" => {
            let user = cfg.get("username").and_then(|v| v.as_str()).unwrap_or("");
            let pass = secret_config_value(cfg, "password", &state.encryption_key)?;
            let expected = base64::Engine::encode(
                &base64::engine::general_purpose::STANDARD,
                format!("{user}:{pass}"),
            );
            let provided = crate::middleware::jwt::viewer_authorization(headers)
                .and_then(|v| v.strip_prefix("Basic "))
                .unwrap_or("");
            if provided.is_empty() || !constant_time_eq(provided.as_bytes(), expected.as_bytes()) {
                return Err(ApiError::unauthorized("invalid basic auth"));
            }
            Ok(None)
        }
        "hmac_sha256" => {
            verify_hmac_sha256(
                cfg,
                headers,
                method.as_str(),
                normalized_path,
                body,
                &state.encryption_key,
            )?;
            Ok(None)
        }
        "oauth_bearer" => verify_oauth_bearer(state, cfg, headers).await.map(Some),
        other => Err(ApiError::internal(format!(
            "unknown inbound auth kind '{other}'"
        ))),
    }
}

fn canonical_auth_kind(kind: &str) -> &str {
    match kind {
        "o_auth_bearer" | "oauth_bearer" => "oauth_bearer",
        other => other,
    }
}

fn secret_config_value(
    cfg: &Value,
    field: &str,
    encryption_key: &[u8; 32],
) -> Result<String, ApiError> {
    let encrypted_field = format!("{field}_encrypted");
    if let Some(encrypted) = cfg.get(&encrypted_field).and_then(|v| v.as_str()) {
        return decrypt_token(encrypted, encryption_key).ok_or_else(|| {
            ApiError::internal(format!("failed to decrypt auth config field '{field}'"))
        });
    }
    Ok(cfg
        .get(field)
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string())
}

/// Constant-time byte comparison. Returns false for unequal lengths.
fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff: u8 = 0;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// HMAC-SHA256 verification.
///
/// Canonical signed string is `<timestamp>.<raw-body>` (matches Stripe /
/// Slack-style schemes). The provided signature header may be `hex` or
/// `base64`; both are accepted (constant-time compared).
fn verify_hmac_sha256(
    cfg: &Value,
    headers: &HeaderMap,
    method: &str,
    path: &str,
    body: &Bytes,
    encryption_key: &[u8; 32],
) -> Result<(), ApiError> {
    use hmac::{Hmac, Mac};
    use sha2::Sha256;

    let secret = secret_config_value(cfg, "secret", encryption_key)?;
    if secret.is_empty() {
        return Err(ApiError::internal("hmac config missing 'secret'"));
    }
    let sig_header = cfg
        .get("signature_header")
        .and_then(|v| v.as_str())
        .unwrap_or("x-signature");
    let ts_header = cfg
        .get("timestamp_header")
        .and_then(|v| v.as_str())
        .unwrap_or("x-timestamp");
    let max_skew = cfg
        .get("max_skew_seconds")
        .and_then(|v| v.as_u64())
        .unwrap_or(300);

    let ts_str = headers
        .get(ts_header)
        .and_then(|v| v.to_str().ok())
        .ok_or_else(|| ApiError::unauthorized("missing hmac timestamp header"))?;
    let provided_sig = headers
        .get(sig_header)
        .and_then(|v| v.to_str().ok())
        .ok_or_else(|| ApiError::unauthorized("missing hmac signature header"))?
        // Allow `sha256=<value>` prefix common in github-style webhooks.
        .trim_start_matches("sha256=")
        .trim();

    let ts: i64 = ts_str
        .parse()
        .map_err(|_| ApiError::unauthorized("invalid hmac timestamp"))?;
    if max_skew > 0 {
        let now = chrono::Utc::now().timestamp();
        if (now - ts).unsigned_abs() > max_skew {
            return Err(ApiError::unauthorized("hmac timestamp outside skew window"));
        }
    }

    let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(secret.as_bytes())
        .map_err(|e| ApiError::internal(format!("hmac key init failed: {e}")))?;
    let canonical = format!(
        "{}\n{}\n{}\n{}",
        method.to_uppercase(),
        path,
        ts_str.trim(),
        sha256_hex(body)
    );
    mac.update(canonical.as_bytes());
    let expected = mac.finalize().into_bytes();

    let expected_hex = hex_encode(&expected);

    if constant_time_eq(provided_sig.as_bytes(), expected_hex.as_bytes()) {
        Ok(())
    } else {
        Err(ApiError::unauthorized("hmac signature mismatch"))
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::Digest;
    hex_encode(&sha2::Sha256::digest(bytes))
}

fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

/// Cached JWKS by URL with a short TTL. Tiny in-process cache; on first
/// miss a single HTTP GET runs and the result lives for 5 minutes. This
/// avoids hammering the IdP on every inbound request without inviting a
/// distributed cache.
static JWKS_CACHE: std::sync::LazyLock<
    flow_like_types::tokio::sync::Mutex<
        HashMap<String, (std::time::Instant, jsonwebtoken::jwk::JwkSet)>,
    >,
> = std::sync::LazyLock::new(|| flow_like_types::tokio::sync::Mutex::new(HashMap::new()));

const JWKS_TTL: Duration = Duration::from_secs(300);
const IDENTITY_FETCH_TIMEOUT: Duration = Duration::from_secs(10);
const IDENTITY_LOOKUP_TIMEOUT: Duration = Duration::from_secs(5);
/// How long a failed identity-provider fetch is remembered.
const IDENTITY_FAILURE_TTL: Duration = Duration::from_secs(30);
/// The largest JWKS or discovery document an identity provider may answer with.
const IDENTITY_DOCUMENT_MAX_BYTES: usize = 4 * 1024 * 1024;
/// Hosts of identity providers on this server's own network that inbound endpoints may fetch
/// keys from, separated by commas or whitespace.
const IDENTITY_PROVIDER_HOSTS_ENV: &str = "IDENTITY_PROVIDER_HOSTS";
const OAUTH_KEYS_UNCONFIGURED: &str =
    "oauth_bearer auth requires `jwks_url`, `jwks_flow_path`, or `oidc_discovery_url`";

/// How an inbound endpoint fetches the identity-provider documents its auth config names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum IdentityFetch {
    /// A host the operator trusts, or a local environment: the reach of HTTP nodes, which
    /// server-side refuses loopback, link-local and cloud metadata hosts and no other.
    Trusted(ExecutionEnvironment),
    /// Any other host on a server: public HTTPS only, on every redirect too, so the author of
    /// an endpoint cannot point the API at its own network.
    Public,
}

impl IdentityFetch {
    /// The fetch for the URL an endpoint's author configured. A document that URL leads to, the
    /// `jwks_uri` of a discovery document, is fetched the same way.
    fn of(
        environment: ExecutionEnvironment,
        trusted_hosts: &std::collections::HashSet<String>,
        configured: &str,
    ) -> Self {
        let trusted = flow_like_types::reqwest::Url::parse(configured)
            .ok()
            .and_then(|url| url.host_str().map(normalized_host))
            .is_some_and(|host| trusted_hosts.contains(&host));
        if trusted || environment != ExecutionEnvironment::Server {
            Self::Trusted(environment)
        } else {
            Self::Public
        }
    }
}

fn normalized_host(host: &str) -> String {
    host.trim().trim_end_matches('.').to_ascii_lowercase()
}

/// The hosts of `configured` URLs and the hosts an operator lists in `setting`.
fn identity_hosts<'a>(
    configured: impl IntoIterator<Item = &'a str>,
    setting: Option<&str>,
) -> std::collections::HashSet<String> {
    let configured = configured
        .into_iter()
        .filter_map(|url| flow_like_types::reqwest::Url::parse(url).ok())
        .filter_map(|url| url.host_str().map(normalized_host));
    let listed = setting
        .unwrap_or_default()
        .split(|separator: char| separator == ',' || separator.is_whitespace())
        .map(normalized_host)
        .filter(|host| !host.is_empty());
    configured.chain(listed).collect()
}

/// The identity-provider hosts the operator vouches for: the platform's own OpenID provider,
/// its OAuth providers, and the hosts listed in `IDENTITY_PROVIDER_HOSTS`.
fn trusted_identity_hosts(state: &AppState) -> std::collections::HashSet<String> {
    let openid = state
        .platform_config
        .authentication
        .as_ref()
        .and_then(|authentication| authentication.openid.as_ref());
    let own = openid.into_iter().flat_map(|openid| {
        [
            openid.issuer.as_deref(),
            openid.authority.as_deref(),
            openid.discovery_url.as_deref(),
            openid.user_info_url.as_deref(),
            Some(openid.jwks_url.as_str()),
        ]
    });
    let oauth = state.oauth_providers.values().flat_map(|provider| {
        [
            Some(provider.token_url.as_str()),
            provider.revoke_url.as_deref(),
            provider.userinfo_url.as_deref(),
            provider.device_auth_url.as_deref(),
        ]
    });
    identity_hosts(
        own.chain(oauth).flatten(),
        std::env::var(IDENTITY_PROVIDER_HOSTS_ENV).ok().as_deref(),
    )
}

/// Starts the GET of the identity-provider document `what` names in errors.
async fn identity_provider_get(
    fetch: IdentityFetch,
    url: &str,
    what: &str,
) -> Result<flow_like_types::reqwest::RequestBuilder, ApiError> {
    let request = match fetch {
        IdentityFetch::Trusted(environment) => GuardedHttpClient::new(environment)
            .and_then(|client| client.get(url))
            .map_err(|e| ApiError::internal(format!("{what} fetch refused: {e}")))?,
        IdentityFetch::Public => {
            let parsed = flow_like_types::reqwest::Url::parse(url)
                .map_err(|_| ApiError::internal(format!("{what} fetch refused: invalid URL")))?;
            let allowed = flow_like_types::tokio::time::timeout(
                IDENTITY_LOOKUP_TIMEOUT,
                ProviderEgress::Public.ensure_endpoint_allowed(url),
            )
            .await
            .is_ok_and(|checked| checked.is_ok());
            if !allowed {
                return Err(ApiError::internal(format!(
                    "{what} fetch refused: '{}' is not a public HTTPS host. An operator can list \
                     an identity provider on this server's own network in \
                     {IDENTITY_PROVIDER_HOSTS_ENV}",
                    parsed.host_str().unwrap_or_default()
                )));
            }
            media_links::guarded_client(
                ProviderEgress::Public,
                flow_like_types::reqwest::Client::builder(),
            )
            .map_err(|e| ApiError::internal(format!("{what} fetch client failed: {e}")))?
            .get(parsed)
        }
    };
    Ok(request.timeout(IDENTITY_FETCH_TIMEOUT))
}

/// The JSON document of an identity provider's answer, refused past the size limit.
async fn identity_document<T: serde::de::DeserializeOwned>(
    response: flow_like_types::reqwest::Response,
    what: &str,
) -> Result<T, ApiError> {
    let body = media_links::read_capped(response, IDENTITY_DOCUMENT_MAX_BYTES)
        .await
        .map_err(|e| ApiError::internal(format!("{what} read failed: {e}")))?;
    serde_json::from_slice(&body)
        .map_err(|e| ApiError::internal(format!("{what} parse failed: {e}")))
}

/// Identity-provider URLs whose fetch failed within [`IDENTITY_FAILURE_TTL`].
static IDENTITY_FAILURES: std::sync::LazyLock<
    std::sync::Mutex<HashMap<String, std::time::Instant>>,
> = std::sync::LazyLock::new(Default::default);

/// Runs `fetch` for the documents behind `source` unless it failed moments ago. A request needs
/// no valid token to start that fetch, so a failing one is not repeated for every request.
async fn remembering_failure<T, Fut>(
    source: &str,
    fetch: impl FnOnce() -> Fut,
) -> Result<T, ApiError>
where
    Fut: std::future::Future<Output = Result<T, ApiError>>,
{
    let failures = || {
        IDENTITY_FAILURES
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    };
    let failed_recently = failures()
        .get(source)
        .is_some_and(|failed_at| failed_at.elapsed() < IDENTITY_FAILURE_TTL);
    if failed_recently {
        return Err(ApiError::internal(
            "identity provider keys could not be fetched moments ago; the fetch is retried shortly",
        ));
    }
    let result = fetch().await;
    if result.is_err() {
        let mut failures = failures();
        failures.retain(|_, failed_at| failed_at.elapsed() < IDENTITY_FAILURE_TTL);
        failures.insert(source.to_owned(), std::time::Instant::now());
    }
    result
}

async fn get_jwks(
    fetch: IdentityFetch,
    jwks_url: &str,
) -> Result<jsonwebtoken::jwk::JwkSet, ApiError> {
    {
        let cache = JWKS_CACHE.lock().await;
        if let Some((fetched_at, jwks)) = cache.get(jwks_url)
            && fetched_at.elapsed() < JWKS_TTL
        {
            return Ok(jwks.clone());
        }
    }
    let resp = identity_provider_get(fetch, jwks_url, "jwks")
        .await?
        .send()
        .await
        .map_err(|e| ApiError::internal(format!("jwks fetch failed: {}", e.without_url())))?;
    if !resp.status().is_success() {
        return Err(ApiError::internal(format!(
            "jwks fetch returned status {}",
            resp.status()
        )));
    }
    let jwks: jsonwebtoken::jwk::JwkSet = identity_document(resp, "jwks").await?;
    let mut cache = JWKS_CACHE.lock().await;
    cache.retain(|_, (at, _)| at.elapsed() < JWKS_TTL);
    cache.insert(
        jwks_url.to_string(),
        (std::time::Instant::now(), jwks.clone()),
    );
    Ok(jwks)
}

const OIDC_DISCOVERY_NAMESPACE: &str = "oidc-discovery-v1";
const OIDC_DISCOVERY_TTL: Duration = Duration::from_secs(60);

#[derive(serde::Serialize, serde::Deserialize)]
struct CachedOidcDiscovery {
    jwks_uri: String,
    expires_at_ms: u64,
}

struct OidcDiscovery {
    jwks_uri: String,
    cache_ttl: Duration,
}

fn discovery_now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

fn oidc_discovery_cache_key(cfg: &Value) -> String {
    // Include the exact issuer, URL, and remaining auth configuration. Only the
    // digest is stored, so configurations cannot reuse each other's discovery.
    sha256_hex(cfg.to_string().as_bytes())
}

fn oidc_discovery_cache_ttl(headers: &HeaderMap) -> Duration {
    let mut seconds = OIDC_DISCOVERY_TTL.as_secs();
    for header in headers.get_all(axum::http::header::CACHE_CONTROL) {
        let Ok(value) = header.to_str() else {
            return Duration::ZERO;
        };
        for directive in value.split(',') {
            let (name, value) = directive
                .trim()
                .split_once('=')
                .unwrap_or((directive.trim(), ""));
            if ["no-store", "no-cache", "private"]
                .iter()
                .any(|v| name.trim().eq_ignore_ascii_case(v))
            {
                return Duration::ZERO;
            }
            if name.trim().eq_ignore_ascii_case("max-age")
                || name.trim().eq_ignore_ascii_case("s-maxage")
            {
                let Ok(max_age) = value.trim().trim_matches('"').parse::<u64>() else {
                    return Duration::ZERO;
                };
                seconds = seconds.min(max_age);
            }
        }
    }
    if headers
        .get_all(axum::http::header::VARY)
        .iter()
        .any(|value| {
            value.to_str().map_or(true, |value| {
                value.split(',').any(|item| item.trim() == "*")
            })
        })
    {
        return Duration::ZERO;
    }
    let age = headers
        .get(axum::http::header::AGE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or_default();
    Duration::from_secs(seconds.saturating_sub(age))
}

fn cacheable_jwks_uri(uri: &str) -> bool {
    reqwest::Url::parse(uri).is_ok_and(|url| {
        matches!(url.scheme(), "https" | "http")
            && url.username().is_empty()
            && url.password().is_none()
    })
}

async fn fetch_oidc_discovery(
    fetch: IdentityFetch,
    disco: String,
) -> Result<OidcDiscovery, ApiError> {
    let resp = identity_provider_get(fetch, &disco, "oidc discovery")
        .await?
        .send()
        .await
        .map_err(|e| {
            ApiError::internal(format!("oidc discovery fetch failed: {}", e.without_url()))
        })?;
    if !resp.status().is_success() {
        return Err(ApiError::internal(format!(
            "oidc discovery returned status {}",
            resp.status()
        )));
    }
    let cache_ttl = oidc_discovery_cache_ttl(resp.headers());
    let doc: Value = identity_document(resp, "oidc discovery").await?;
    let jwks_uri = doc
        .get("jwks_uri")
        .and_then(Value::as_str)
        .ok_or_else(|| ApiError::internal("oidc discovery document has no `jwks_uri`"))?;
    Ok(OidcDiscovery {
        jwks_uri: jwks_uri.to_owned(),
        cache_ttl,
    })
}

/// Resolve the JWKS URL: prefer explicit configuration, then reuse successful
/// discovery briefly across replicas. JWT validation and the JWKS key TTL are
/// independent of this metadata cache.
async fn resolve_jwks_url(
    cache: &crate::cache::CacheBackendHandle,
    cfg: &Value,
    fetch: IdentityFetch,
) -> Result<String, ApiError> {
    resolve_jwks_url_with(cache, cfg, |disco| fetch_oidc_discovery(fetch, disco)).await
}

/// The identity-provider URL an endpoint's author configured, in the order it is resolved.
fn configured_identity_url(cfg: &Value) -> Option<&str> {
    ["jwks_url", "oidc_discovery_url"]
        .into_iter()
        .find_map(|key| cfg.get(key).and_then(Value::as_str))
}

async fn resolve_jwks_url_with<F, Fut>(
    cache: &crate::cache::CacheBackendHandle,
    cfg: &Value,
    fetch: F,
) -> Result<String, ApiError>
where
    F: FnOnce(String) -> Fut,
    Fut: std::future::Future<Output = Result<OidcDiscovery, ApiError>>,
{
    if let Some(url) = cfg.get("jwks_url").and_then(|v| v.as_str()) {
        return Ok(url.to_string());
    }
    if let Some(disco) = cfg.get("oidc_discovery_url").and_then(|v| v.as_str()) {
        let key = oidc_discovery_cache_key(cfg);
        let now = discovery_now_ms();
        if let Some(hit) = crate::cache::best_effort::get::<CachedOidcDiscovery>(
            cache,
            OIDC_DISCOVERY_NAMESPACE,
            &key,
        )
        .await
            && hit.expires_at_ms > now
            && hit.expires_at_ms.saturating_sub(now) <= OIDC_DISCOVERY_TTL.as_millis() as u64
            && cacheable_jwks_uri(&hit.jwks_uri)
        {
            return Ok(hit.jwks_uri);
        }
        let discovered = fetch(disco.to_owned()).await?;
        let ttl = discovered.cache_ttl.min(OIDC_DISCOVERY_TTL);
        if !ttl.is_zero() && cacheable_jwks_uri(&discovered.jwks_uri) {
            crate::cache::best_effort::set(
                cache,
                OIDC_DISCOVERY_NAMESPACE,
                &key,
                &CachedOidcDiscovery {
                    jwks_uri: discovered.jwks_uri.clone(),
                    expires_at_ms: discovery_now_ms().saturating_add(ttl.as_millis() as u64),
                },
                ttl,
            )
            .await;
        }
        return Ok(discovered.jwks_uri);
    }
    Err(ApiError::internal(OAUTH_KEYS_UNCONFIGURED))
}

fn jwks_object_path(cfg: &Value) -> Result<Option<flow_like_storage::Path>, ApiError> {
    let Some(flow_path) = cfg.get("jwks_flow_path").filter(|v| !v.is_null()) else {
        return Ok(None);
    };
    flow_path
        .get("path")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(flow_like_storage::normalize_object_path)
        .map(Some)
        .ok_or_else(|| ApiError::internal("jwks_flow_path missing path"))
}

async fn oauth_jwks(state: &AppState, cfg: &Value) -> Result<jsonwebtoken::jwk::JwkSet, ApiError> {
    if let Some(inline) = cfg.get("jwks_json") {
        return serde_json::from_value(inline.clone())
            .map_err(|e| ApiError::internal(format!("jwks_json parse failed: {e}")));
    }

    if let Some(object_path) = jwks_object_path(cfg)? {
        let credentials = state
            .master_credentials()
            .await
            .map_err(ApiError::internal_error)?;
        let store = credentials
            .to_store(false)
            .await
            .map_err(ApiError::internal_error)?;
        let file = store
            .as_generic()
            .get(&object_path)
            .await
            .map_err(|e| ApiError::internal(format!("jwks_flow_path fetch failed: {e}")))?;
        let bytes = file
            .bytes()
            .await
            .map_err(|e| ApiError::internal(format!("jwks_flow_path read failed: {e}")))?;
        return serde_json::from_slice::<jsonwebtoken::jwk::JwkSet>(&bytes)
            .map_err(|e| ApiError::internal(format!("jwks_flow_path parse failed: {e}")));
    }

    let Some(source) = configured_identity_url(cfg) else {
        return Err(ApiError::internal(OAUTH_KEYS_UNCONFIGURED));
    };
    let fetch = IdentityFetch::of(
        ExecutionEnvironment::server_default(),
        &trusted_identity_hosts(state),
        source,
    );
    remembering_failure(source, || async {
        let jwks_url = resolve_jwks_url(&state.cache, cfg, fetch).await?;
        get_jwks(fetch, &jwks_url).await
    })
    .await
}

async fn verify_oauth_bearer(
    state: &AppState,
    cfg: &Value,
    headers: &HeaderMap,
) -> Result<Value, ApiError> {
    use jsonwebtoken::{DecodingKey, Validation, decode};

    let token = crate::middleware::jwt::viewer_authorization(headers)
        .and_then(|v| v.strip_prefix("Bearer "))
        .ok_or_else(|| ApiError::unauthorized("missing bearer token"))?
        .trim();
    let header = parse_oauth_header(token)?;
    let alg = header.alg;
    if !is_asymmetric_jwt_algorithm(alg) {
        return Err(ApiError::unauthorized("unsupported oauth token algorithm"));
    }

    let jwks = oauth_jwks(state, cfg).await?;
    let candidates = candidate_jwks(&jwks, header.kid.as_deref());
    if candidates.is_empty() {
        return Err(ApiError::unauthorized("no matching jwk for token kid"));
    }

    let mut validation = Validation::new(alg);
    validation.validate_exp = true;
    validation.validate_nbf = true;
    if let Some(iss) = cfg.get("issuer").and_then(|v| v.as_str()) {
        validation.set_issuer(&[iss]);
    }
    if let Some(aud) = cfg.get("audience").and_then(|v| v.as_str()) {
        validation.set_audience(&[aud]);
    } else {
        validation.validate_aud = false;
    }
    validation.algorithms = vec![alg];

    let mut last_error = None;
    for jwk in candidates {
        if !jwk_matches_oauth_header(jwk, alg) {
            continue;
        }
        let key = match DecodingKey::from_jwk(jwk) {
            Ok(key) => key,
            Err(error) => {
                last_error = Some(format!("jwk decode failed: {error}"));
                continue;
            }
        };
        let data = match decode::<Value>(token, &key, &validation) {
            Ok(data) => data,
            Err(error) => {
                last_error = Some(format!("jwt verification failed: {error}"));
                continue;
            }
        };

        verify_oauth_scopes(cfg, &data.claims)?;

        return Ok(data.claims);
    }

    Err(ApiError::unauthorized(last_error.unwrap_or_else(|| {
        "no usable jwk matched token algorithm".to_string()
    })))
}

fn parse_oauth_header(token: &str) -> Result<jsonwebtoken::Header, ApiError> {
    use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
    let invalid = || ApiError::unauthorized("Malformed OAuth bearer token");
    let mut parts = token.split('.');
    let _header = parts.next().ok_or_else(invalid)?;
    let payload = parts.next().ok_or_else(invalid)?;
    let signature = parts.next().ok_or_else(invalid)?;
    if parts.next().is_some() || signature.is_empty() {
        return Err(invalid());
    }
    URL_SAFE_NO_PAD.decode(signature).map_err(|_| invalid())?;
    let payload = URL_SAFE_NO_PAD.decode(payload).map_err(|_| invalid())?;
    if !serde_json::from_slice::<Value>(&payload)
        .map_err(|_| invalid())?
        .is_object()
    {
        return Err(invalid());
    }
    jsonwebtoken::decode_header(token).map_err(|_| invalid())
}

fn verify_oauth_scopes(cfg: &Value, claims: &Value) -> Result<(), ApiError> {
    if let Some(required) = cfg.get("required_scopes").and_then(|v| v.as_array()) {
        let claim_scopes: Vec<String> = claims
            .get("scope")
            .and_then(|v| v.as_str())
            .map(|s| s.split_whitespace().map(String::from).collect())
            .or_else(|| {
                claims
                    .get("scp")
                    .and_then(Value::as_str)
                    .map(|s| s.split_whitespace().map(String::from).collect())
            })
            .or_else(|| {
                claims.get("scp").and_then(|v| v.as_array()).map(|a| {
                    a.iter()
                        .filter_map(|s| s.as_str().map(String::from))
                        .collect()
                })
            })
            .unwrap_or_default();
        for needed in required {
            let needed_str = needed.as_str().unwrap_or("");
            if !claim_scopes.iter().any(|s| s == needed_str) {
                return Err(ApiError::forbidden(format!(
                    "missing required scope: {needed_str}"
                )));
            }
        }
    }
    Ok(())
}

fn candidate_jwks<'a>(jwks: &'a JwkSet, kid: Option<&str>) -> Vec<&'a Jwk> {
    if let Some(kid) = kid {
        jwks.find(kid).into_iter().collect()
    } else {
        jwks.keys.iter().collect()
    }
}

fn jwk_matches_oauth_header(jwk: &Jwk, alg: Algorithm) -> bool {
    if jwk
        .common
        .public_key_use
        .as_ref()
        .is_some_and(|usage| usage != &PublicKeyUse::Signature)
    {
        return false;
    }
    if jwk.common.key_operations.as_ref().is_some_and(|ops| {
        !ops.iter()
            .any(|op| matches!(op, KeyOperations::Verify | KeyOperations::Sign))
    }) {
        return false;
    }
    if let Some(key_alg) = &jwk.common.key_algorithm
        && !key_algorithm_matches(key_alg, alg)
    {
        return false;
    }
    jwk_key_family_matches(jwk, alg)
}

fn key_algorithm_matches(key_alg: &KeyAlgorithm, alg: Algorithm) -> bool {
    Algorithm::from_str(&key_alg.to_string()).is_ok_and(|jwk_alg| jwk_alg == alg)
}

fn jwk_key_family_matches(jwk: &Jwk, alg: Algorithm) -> bool {
    match &jwk.algorithm {
        AlgorithmParameters::RSA(_) => matches!(
            alg,
            Algorithm::RS256
                | Algorithm::RS384
                | Algorithm::RS512
                | Algorithm::PS256
                | Algorithm::PS384
                | Algorithm::PS512
        ),
        AlgorithmParameters::EllipticCurve(_) => {
            matches!(alg, Algorithm::ES256 | Algorithm::ES384)
        }
        AlgorithmParameters::OctetKeyPair(_) => alg == Algorithm::EdDSA,
        _ => false,
    }
}

fn is_asymmetric_jwt_algorithm(alg: Algorithm) -> bool {
    matches!(
        alg,
        Algorithm::RS256
            | Algorithm::RS384
            | Algorithm::RS512
            | Algorithm::PS256
            | Algorithm::PS384
            | Algorithm::PS512
            | Algorithm::ES256
            | Algorithm::ES384
            | Algorithm::EdDSA
    )
}

/// Dispatch a static-file (`rest_file`) inbound request by issuing a
/// 307 redirect to a short-lived signed URL. This keeps the file payload
/// off the API process — the client downloads directly from the object
/// store (S3/GCS/Azure/etc.).
async fn dispatch_rest_file(
    state: &AppState,
    registration: &event_remote_registration::Model,
    path_params: &HashMap<String, String>,
    method: &axum::http::Method,
) -> Result<Response, ApiError> {
    let extras = registration
        .extras_json
        .as_ref()
        .ok_or_else(|| ApiError::internal("rest_file row has no extras_json"))?;

    let flow_path = extras
        .get("flow_path")
        .ok_or_else(|| ApiError::internal("rest_file extras missing flow_path"))?;
    let base_object_path = flow_path
        .get("path")
        .and_then(|v| v.as_str())
        .ok_or_else(|| ApiError::internal("rest_file flow_path missing path"))?
        .trim_end_matches('/')
        .to_string();

    let is_directory = extras
        .get("directory")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
        || rest_file_route_prefix(&registration.path).is_some()
        || path_params.contains_key("__subpath");

    // Resolve the requested subpath under the event app's content prefix.
    // `app_scoped_content_path` always starts from `apps/{app_id}`; object
    // store Path handling is responsible for rejecting traversal components.
    let object_path = if is_directory {
        let raw_sub = path_params
            .get("__subpath")
            .cloned()
            .or_else(|| path_params.get("filename").cloned())
            .unwrap_or_default();
        let sub = urlencoding::decode(&raw_sub)
            .map(|c| c.into_owned())
            .unwrap_or(raw_sub);
        if sub.is_empty() {
            return Err(ApiError::not_found("missing filename"));
        }
        app_scoped_content_path(&registration.app_id, &base_object_path, Some(&sub))?
    } else {
        app_scoped_content_path(&registration.app_id, &base_object_path, None)?
    };

    let credentials = state
        .master_credentials()
        .await
        .map_err(ApiError::internal_error)?;
    let store = credentials
        .to_store(false)
        .await
        .map_err(ApiError::internal_error)?;

    let signed = store
        .sign(method.as_str(), &object_path, Duration::from_secs(60 * 5))
        .await
        .map_err(ApiError::internal_error)?;

    // HEAD requests get the same redirect; the client follows it and
    // re-issues HEAD against the signed URL.
    let mut resp = Response::builder()
        .status(StatusCode::TEMPORARY_REDIRECT)
        .body(axum::body::Body::empty())
        .map_err(|error| ApiError::internal_error(flow_like_types::anyhow!(error)))?;
    let headers_mut = resp.headers_mut();
    if let Ok(loc) = axum::http::HeaderValue::from_str(signed.as_str()) {
        headers_mut.insert(axum::http::header::LOCATION, loc);
    }
    headers_mut.insert(
        axum::http::header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static("private, max-age=60"),
    );
    if let Some(ct) = extras.get("content_type").and_then(|v| v.as_str())
        && let Ok(v) = axum::http::HeaderValue::from_str(ct)
    {
        headers_mut.insert(axum::http::header::CONTENT_TYPE, v);
    }
    Ok(resp)
}

#[allow(clippy::too_many_arguments)]
async fn dispatch_rest_fn(
    state: &AppState,
    event_row: &event::Model,
    target: &ResolvedTarget,
    registration: &event_remote_registration::Model,
    request_path: &str,
    raw_query: &str,
    path_params: &HashMap<String, String>,
    headers: &HeaderMap,
    method: &axum::http::Method,
    body: &Bytes,
    client: Value,
    caller: &ProxyCallerContext,
) -> Result<Response, ApiError> {
    let content_type = headers
        .get(axum::http::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    let body_value = match parse_rest_body_value(body, &content_type) {
        Ok(value) => value,
        Err(error) => {
            let reason = error
                .public_message()
                .unwrap_or("request body could not be parsed")
                .to_string();
            record_inbound_rejection(
                state,
                event_row,
                rejection::RejectionStage::Payload,
                reason,
                None,
            )
            .await;
            return Err(error);
        }
    };
    let headers_single = header_map_to_json(headers);
    let query_single = parse_query_single(raw_query);
    let mut args = rest_args_from_body_and_query(&body_value, &query_single);

    let request_id = headers
        .get("traceparent")
        .or_else(|| headers.get("x-request-id"))
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_string())
        .unwrap_or_else(flow_like_types::create_id);

    // The target node id is what the registration carries: setup-time we
    // resolve `function_refs[0]` and persist it there, so this points at
    // the actual handler — NOT the REST server config node.
    let target_node_id = registration
        .node_id
        .clone()
        .ok_or_else(|| ApiError::internal("registration has no target node_id"))?;

    let payload_with_client = payload_with_client(body_value.clone(), &client);
    let request_value = json!({
        "method": method.as_str(),
        "path": request_path,
        "query": query_single.clone(),
        "headers": headers_single,
        "body": body_value.clone(),
        "body_text": String::from_utf8(body.to_vec()).ok(),
        "body_bytes": body.to_vec(),
        "_client": client.clone(),
    });

    args.insert("payload".to_string(), payload_with_client);
    args.insert("request".to_string(), request_value);
    args.insert("method".to_string(), json!(method.as_str()));
    args.insert("path".to_string(), json!(request_path));
    args.insert("query".to_string(), json!(query_single));
    args.insert("headers".to_string(), json!(header_map_to_json(headers)));
    args.insert("body".to_string(), body_value.clone());
    args.insert(
        "body_text".to_string(),
        json!(String::from_utf8(body.to_vec()).ok()),
    );
    args.insert("body_bytes".to_string(), json!(body.to_vec()));
    args.insert("_client".to_string(), client.clone());
    args.insert(
        "__inbound_rest".to_string(),
        json!({
            "method": method.as_str(),
            "path": request_path,
            "registration_path": registration.path,
            "target_node_id": target_node_id,
            "path_params": path_params,
            "request_id": request_id,
            "content_type": content_type,
        }),
    );

    let (bytes, run_id, db) = dispatch_event_stream(
        state,
        event_row,
        target,
        target_node_id,
        Some(Value::Object(args)),
        caller,
    )
    .await?;
    if wants_http_event_stream(headers) {
        Ok(stream_http_response(
            bytes,
            run_id,
            Some(db),
            INBOUND_RESULT_TIMEOUT,
            rest_stream_result,
        ))
    } else {
        let mut response =
            materialize_response(collect_inbound_result(bytes, run_id, db, |_| {}).await?);
        response.headers_mut().append(
            axum::http::header::VARY,
            axum::http::HeaderValue::from_static("Accept"),
        );
        Ok(response)
    }
}

fn rest_stream_result(result: Value) -> Value {
    result
        .get("__inbound_response")
        .cloned()
        .or_else(|| local_response_envelope(&result))
        .map(|envelope| envelope.get("body").cloned().unwrap_or(Value::Null))
        .unwrap_or(result)
}

/// Dispatch an inbound request into the served variant's board and collect
/// the flow's generic result. `target` carries the variant's board triple and
/// variables overlay (the primary's for stable); `target_node_id` is the
/// matched registration's handler node on that board.
async fn dispatch_event_collect(
    state: &AppState,
    event_row: &event::Model,
    target: &ResolvedTarget,
    target_node_id: String,
    payload: Option<Value>,
    caller: &ProxyCallerContext,
    observe: impl FnMut(&Value) + Send,
) -> Result<Value, ApiError> {
    let (bytes, run_id, db) =
        dispatch_event_stream(state, event_row, target, target_node_id, payload, caller).await?;
    collect_inbound_result(bytes, run_id, db, observe).await
}

async fn collect_inbound_result(
    bytes: ByteStream,
    run_id: String,
    db: crate::audit::ExecutionAuditContext,
    observe: impl FnMut(&Value) + Send,
) -> Result<Value, ApiError> {
    collect_generic_result_observed(
        bytes,
        run_id.clone(),
        Some(db),
        INBOUND_RESULT_TIMEOUT,
        observe,
    )
    .await
    .map_err(|missing| missing_result_error(&run_id, missing))
}

fn missing_result_error(run_id: &str, missing: MissingResult) -> ApiError {
    match missing {
        MissingResult::TimedOut => {
            ApiError::gateway_timeout("flow did not return a result within the allotted time")
        }
        MissingResult::RunFailed => ApiError::bad_gateway(format!(
            "flow run {run_id} failed before it returned a result; the run's logs hold the error"
        )),
        MissingResult::NoResult => ApiError::bad_gateway(format!(
            "flow run {run_id} finished without returning a result"
        )),
    }
}

fn mcp_error_text(error: &ApiError) -> String {
    match error.public_message() {
        Some(message) => format!("{error}: {message}"),
        None => error.to_string(),
    }
}

async fn dispatch_event_stream(
    state: &AppState,
    event_row: &event::Model,
    target: &ResolvedTarget,
    target_node_id: String,
    payload: Option<Value>,
    caller: &ProxyCallerContext,
) -> Result<(ByteStream, String, crate::audit::ExecutionAuditContext), ApiError> {
    if !is_jwt_configured() {
        return Err(ApiError::internal_error(flow_like_types::anyhow!(
            "Execution JWT signing not configured (missing BACKEND_KEY/BACKEND_PUB)"
        )));
    }

    let mut core_event = db_model_to_event(event_row.clone()).map_err(ApiError::internal_error)?;
    // The stable bucket's pointer can trail the event row's primary
    // mid-promote; the dispatched event must carry the bucket's board — the
    // one its registrations were built against. `dispatch_event_json`
    // short-circuits for a primary target, so stamp the row copy here.
    if target.variant_name.is_none() {
        core_event.board_id = target.board_id.clone();
        core_event.board_version = target.board_version;
        core_event.node_id = target.node_id.clone();
    }
    let board_id = target.board_id.clone();
    if board_id.is_empty() {
        return Err(ApiError::internal("event has no associated board_id"));
    }

    let sink = event_sink::Entity::find()
        .filter(event_sink::Column::AppId.eq(&event_row.app_id))
        .filter(event_sink::Column::EventId.eq(&event_row.id))
        .one(&state.db)
        .await
        .map_err(ApiError::from)?;

    if let Some(sink) = sink.as_ref()
        && !caller.sink_use().admits(sink)
    {
        return Err(ApiError::not_found("event sink is inactive"));
    }

    let sink_user_id = if let Some(sink) = sink.as_ref().filter(|_| caller.uses_sink_credentials())
    {
        resolve_sink_run_as(state, sink).await?
    } else {
        None
    };
    let (actor_user_id, executor_subject, technical_user_id) = caller.execution_identity(
        sink_user_id,
        sink.as_ref()
            .map(|sink| format!("sink:{}", sink.id))
            .unwrap_or_else(|| format!("inbound:{}", event_row.id)),
    );
    // A run that borrows from the sink fixes what it runs first: a run as the sink's user takes
    // its grants and profile, a person's run only the sign-ins saved with the event. A person's
    // run that borrows nothing keeps no sink.
    let (mut sink, board_etag) = match sink {
        Some(sink) if caller.borrows_from_sink(&sink) => {
            let PinnedFire { sink, board_etag } =
                pin_fire_for(state, sink, target, caller.sink_use()).await?;
            (Some(sink), board_etag)
        }
        _ => (None, None),
    };

    let (credential_subject, credentials_access) = credential_target(
        caller.bot.as_deref(),
        &executor_subject,
        crate::credentials::CredentialsAccess::ServerExecute,
    );
    let credentials = state
        .scoped_credentials(&credential_subject, &event_row.app_id, credentials_access)
        .await?;
    let shared_credentials = credentials.into_shared_credentials();
    let credentials_json = serde_json::to_string(&shared_credentials).map_err(ApiError::from)?;

    // No caller of this door supplies sign-ins of its own, so a person's run takes the
    // event's saved sign-ins like any other run, while the user they belong to may run it.
    let oauth_tokens = run_oauth_tokens(state, sink.as_mut(), caller.sink_use(), None)
        .await
        .map_err(|error| sign_in_failure(caller.anonymous(), error))?;

    let run_id = flow_like_types::create_id();
    // Tie the run into the caller's process case: proxied calls inherit the
    // caller's trace/keys; public inbound traffic roots a fresh case.
    let parent_run_id = caller.parent_run_id.clone();
    let mut correlation = caller.correlation.clone().unwrap_or_default();
    if correlation.trace_id.is_none() {
        correlation.trace_id = parent_run_id.clone().or_else(|| Some(run_id.clone()));
    }
    // Auto-extract business keys via the event's correlation mappings.
    if let (Some(mappings), Some(payload_value)) = (
        core_event
            .correlation_mappings
            .as_ref()
            .filter(|mappings| !mappings.is_empty()),
        payload.as_ref(),
    ) {
        let extracted = crate::correlation::extract_mapped_keys(payload_value, mappings);
        if !extracted.is_empty() {
            correlation = correlation.with_keys(&extracted);
        }
    }
    let callback_url =
        std::env::var("API_BASE_URL").unwrap_or_else(|_| "http://localhost:8080".to_string());
    let executor_jwt = caller
        .sign_executor_jwt(ExecutionJwtParams {
            user_id: executor_subject.clone(),
            technical_user_id: technical_user_id.clone(),
            run_id: run_id.clone(),
            app_id: event_row.app_id.clone(),
            board_id: board_id.clone(),
            event_id: Some(event_row.id.clone()),
            app_chain: caller.app_chain.clone(),
            correlation: correlation.clone().into_option(),
            callback_url: callback_url.clone(),
            token_type: TokenType::Executor,
            ttl_seconds: Some(24 * 60 * 60),
            shadow: None,
        })
        .map_err(|error| ApiError::internal_error(flow_like_types::anyhow!(error)))?;
    let executor_jwt = bind_executor(caller.bot.as_deref(), executor_jwt)?;

    let input_payload_len = payload
        .as_ref()
        .map(|p| {
            serde_json::to_string(p)
                .map(|s| s.len() as i64)
                .unwrap_or(0)
        })
        .unwrap_or(0);
    let event_json = dispatch_event_json(&core_event, target).map_err(ApiError::from)?;
    let wasm_packages = resolve_wasm_packages(state, &event_row.app_id).await;

    let request = DispatchRequest {
        run_id: run_id.clone(),
        app_id: event_row.app_id.clone(),
        board_id: board_id.clone(),
        board_version: target.board_version,
        board_etag,
        node_id: target_node_id,
        event_json: Some(event_json),
        payload,
        user_id: executor_subject,
        credentials_json,
        jwt: executor_jwt,
        callback_url,
        oauth_tokens,
        stream_state: false,
        execution_mode: Some(flow_like::flow::execution::ExecutionMode::Event),
        runtime_variables: None,
        // Proxy callers keep the connection's role, bounded by the person it
        // passed through; member operations carry the same identity and app
        // role as direct event invocation.
        user_context: caller.user_context.clone(),
        profile: match (caller.bot.as_deref(), &caller.member, sink.as_ref()) {
            (Some(bot), _, _) => {
                crate::execution::caller_dispatch_profile(
                    state,
                    &bot.user(),
                    bot.owner_id(),
                    None,
                    &event_row.app_id,
                )
                .await
                .0
            }
            (None, Some(member), _) => {
                crate::execution::fetch_profile_for_dispatch(
                    state,
                    &member.user_id,
                    member.profile_id.as_deref(),
                    &event_row.app_id,
                )
                .await
            }
            (None, None, Some(sink)) => {
                crate::execution::sink_dispatch_profile(state, sink, actor_user_id.as_deref()).await
            }
            (None, None, None) => None,
        },
        custom_bit_owner: actor_user_id.clone().filter(|_| caller.bot.is_none()),
        wasm_packages,
        channel: None,
        trigger: caller.dispatch_trigger(),
        shadow: false,
        artifact: None,
    };

    // Read again right before the run is recorded: refreshing the grants can take a while, and
    // a pinned version's sink was not read since the run started.
    if let Some(sink) = &sink {
        recheck_fire_for(state, sink, caller.sink_use()).await?;
    }

    let now = chrono::Utc::now().fixed_offset();
    let run = execution_run::ActiveModel {
        id: Set(run_id.clone()),
        board_id: Set(board_id),
        version: Set(None),
        event_id: Set(Some(event_row.id.clone())),
        node_id: Set(Some(request.node_id.clone())),
        status: Set(RunStatus::Pending),
        mode: Set(RunMode::Http),
        run_variant: Set(target.run_variant()),
        variant_name: Set(target.variant_name.clone()),
        shadow_of_run_id: Set(None),
        regression_run_id: Set(None),
        log_level: Set(0),
        input_payload_len: Set(input_payload_len),
        input_payload_key: Set(None),
        output_payload_len: Set(0),
        error_message: Set(None),
        progress: Set(0),
        current_step: Set(None),
        started_at: Set(None),
        completed_at: Set(None),
        expires_at: Set(Some(now + chrono::Duration::hours(24))),
        user_id: Set(actor_user_id),
        technical_user_id: Set(technical_user_id),
        caller_app_chain: Set(caller.app_chain.clone().map(Into::into)),
        trace_id: Set(correlation.trace_id.clone()),
        parent_run_id: Set(parent_run_id.clone()),
        correlation_keys: Set(correlation.keys_json()),
        app_id: Set(event_row.app_id.clone()),
        created_at: Set(now),
        updated_at: Set(now),
        event_version: Set(Some(format!(
            "{}.{}.{}",
            core_event.event_version.0, core_event.event_version.1, core_event.event_version.2
        ))),
        nodes: Set(None),
        logs_count: Set(None),
        logs_not_kept: Set(None),
        execution_tier: Set(None),
        host_kind: Set(None),
        memory_peak_mb: Set(None),
        memory_limit_mb: Set(None),
        memory_exhausted: Set(None),
        retry_of_run_id: Set(None),
        retried_as_run_id: Set(None),
        tier_change: Set(None),
    };
    let run_model = crate::entity::caller_apps::insert_run_with_caller_apps(&state.db, run)
        .await
        .map_err(ApiError::from)?;

    crate::audit::record_execution_dispatch_for(state, &run_model, "inbound").await?;

    let db = crate::audit::ExecutionAuditContext::from(state);
    let bytes = match state.dispatcher.backend() {
        ExecutionBackend::LambdaStream => {
            let (_dispatch_response, byte_stream) =
                match state.dispatcher.dispatch_streaming(request).await {
                    Ok(response) => Ok(response),
                    Err(error) => {
                        crate::audit::record_execution_dispatch_failure(state, &run_id, "inbound")
                            .await?;
                        Err(error)
                    }
                }
                .map_err(ApiError::from)?;
            byte_stream
        }
        _ => {
            let (_dispatch_response, executor_response) =
                match state.dispatcher.dispatch_http_sse(request).await {
                    Ok(response) => Ok(response),
                    Err(error) => {
                        crate::audit::record_execution_dispatch_failure(state, &run_id, "inbound")
                            .await?;
                        Err(error)
                    }
                }
                .map_err(ApiError::from)?;
            executor_response_bytes(executor_response)
        }
    };
    Ok((bytes, run_id, db))
}

fn parse_rest_body_value(body: &Bytes, content_type: &str) -> Result<Value, ApiError> {
    if body.is_empty() {
        return Ok(Value::Null);
    }
    let ct = content_type
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if ct == "application/json" || ct.ends_with("+json") {
        return serde_json::from_slice(body)
            .map_err(|e| ApiError::bad_request(format!("Invalid JSON request body: {e}")));
    }
    Ok(match String::from_utf8(body.to_vec()) {
        Ok(text) => Value::String(text),
        Err(_) => Value::Array(body.iter().map(|byte| Value::from(*byte)).collect()),
    })
}

fn parse_query_single(raw: &str) -> HashMap<String, String> {
    let mut out: HashMap<String, String> = HashMap::new();
    if raw.is_empty() {
        return out;
    }
    for pair in raw.split('&').filter(|s| !s.is_empty()) {
        let (k, v) = match pair.split_once('=') {
            Some((k, v)) => (k, v),
            None => (pair, ""),
        };
        let key = urlencoding::decode(&k.replace('+', " "))
            .map(|c| c.into_owned())
            .unwrap_or_else(|_| k.to_string());
        let value = urlencoding::decode(&v.replace('+', " "))
            .map(|c| c.into_owned())
            .unwrap_or_else(|_| v.to_string());
        out.insert(key, value);
    }
    out
}

fn rest_args_from_body_and_query(
    body: &Value,
    query: &HashMap<String, String>,
) -> serde_json::Map<String, Value> {
    let mut args = serde_json::Map::new();

    for (key, value) in query {
        if !is_rest_internal_arg_key(key) {
            args.insert(key.clone(), Value::String(value.clone()));
        }
    }

    if let Some(body_object) = body.as_object() {
        for (key, value) in body_object {
            args.insert(key.clone(), value.clone());
        }
    }

    args
}

fn is_rest_internal_arg_key(name: &str) -> bool {
    matches!(
        name,
        "_client"
            | "request"
            | "method"
            | "path"
            | "query"
            | "headers"
            | "body"
            | "body_text"
            | "body_bytes"
            | "payload"
            | "__inbound_rest"
            | "__variant"
    )
}

fn header_map_to_json(headers: &HeaderMap) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for (name, value) in headers.iter() {
        if let Ok(value) = value.to_str() {
            out.insert(name.as_str().to_ascii_lowercase(), value.to_string());
        }
    }
    out
}

fn inbound_remote_addr(headers: &HeaderMap) -> String {
    headers
        .get("x-forwarded-for")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(',').next())
        .map(|s| s.trim().to_string())
        .or_else(|| {
            headers
                .get("x-real-ip")
                .and_then(|v| v.to_str().ok())
                .map(|s| s.to_string())
        })
        .unwrap_or_default()
}

fn client_metadata(
    protocol: &str,
    headers: &HeaderMap,
    oauth_claims: Option<Value>,
    proxy_identity: Option<Value>,
) -> Value {
    let mut client = serde_json::Map::new();
    client.insert(
        "remote_addr".to_string(),
        json!(inbound_remote_addr(headers)),
    );
    client.insert("protocol".to_string(), json!(protocol));

    if let Some(claims) = oauth_claims {
        if let Some(value) = claims.get("sub").cloned() {
            client.insert("sub".to_string(), value);
        }
        if let Some(value) = claims.get("iss").cloned() {
            client.insert("issuer".to_string(), value);
        }
        if let Some(value) = claims.get("aud").cloned() {
            client.insert("audience".to_string(), value);
        }
        if let Some(value) = claims
            .get("client_id")
            .or_else(|| claims.get("azp"))
            .or_else(|| claims.get("appid"))
            .cloned()
        {
            client.insert("client_id".to_string(), value);
        }
        if let Some(value) = claims.get("email").cloned() {
            client.insert("email".to_string(), value);
        }
        let scopes = scopes_from_claims(&claims);
        if !scopes.is_empty() {
            client.insert(
                "scopes".to_string(),
                Value::Array(scopes.into_iter().map(Value::String).collect()),
            );
        }
        client.insert(
            "auth".to_string(),
            json!({
                "type": "oauth_bearer",
                "claims": claims
            }),
        );
    }

    if let Some(proxy_identity) = proxy_identity {
        client.insert("proxy".to_string(), proxy_identity);
    }

    Value::Object(client)
}

fn scopes_from_claims(claims: &Value) -> Vec<String> {
    let mut scopes = Vec::new();
    if let Some(scope) = claims.get("scope").and_then(|value| value.as_str()) {
        scopes.extend(scope.split_whitespace().map(ToString::to_string));
    }
    if let Some(scope) = claims.get("scp").and_then(|value| value.as_str()) {
        scopes.extend(scope.split_whitespace().map(ToString::to_string));
    }
    for key in ["scp", "permissions"] {
        if let Some(values) = claims.get(key).and_then(|value| value.as_array()) {
            scopes.extend(
                values
                    .iter()
                    .filter_map(|value| value.as_str().map(ToString::to_string)),
            );
        }
    }
    scopes.sort();
    scopes.dedup();
    scopes
}

fn payload_with_client(payload: Value, client: &Value) -> Value {
    match payload {
        Value::Object(mut object) => {
            object.insert("_client".to_string(), client.clone());
            Value::Object(object)
        }
        other => json!({
            "payload": other,
            "_client": client
        }),
    }
}

#[derive(Clone, Debug)]
struct InboundMcpSession {
    event_id: String,
    protocol_version: String,
    initialized: bool,
    created_at: std::time::Instant,
}

static MCP_SESSIONS: std::sync::LazyLock<
    flow_like_types::tokio::sync::Mutex<HashMap<String, InboundMcpSession>>,
> = std::sync::LazyLock::new(|| flow_like_types::tokio::sync::Mutex::new(HashMap::new()));

fn mcp_session_scope(event_id: &str, client: &Value, caller: &ProxyCallerContext) -> String {
    // Namespace every storage key, including anonymous sessions. A client-supplied
    // session id can never address another event's or another user's SSE channel.
    // Only verified claims and authorized caller identity reach this function.
    let identity = json!([
        event_id,
        client.get("issuer"),
        client.get("sub"),
        client.get("client_id"),
        caller.member.as_ref().map(|member| member.user_id.as_str()),
        client.get("proxy"),
    ]);
    blake3::hash(identity.to_string().as_bytes())
        .to_hex()
        .to_string()
}

fn mcp_session_key(scope: &str, session_id: &str) -> String {
    format!("{scope}:{session_id}")
}

#[derive(Clone, Debug)]
struct McpToolEntry {
    name: String,
    description: Option<String>,
    schema: Value,
    node_id: String,
    argument_aliases: HashMap<String, String>,
    unfillable_arguments: Vec<UnfillableArgument>,
}

struct ToolMetadata {
    name: String,
    description: Option<String>,
    schema: Value,
    argument_aliases: HashMap<String, String>,
    unfillable_arguments: Vec<UnfillableArgument>,
}

/// A required argument whose pin has no stored default. The Generic Event leaves such a pin
/// unset when the caller omits it, so the run fails at its first read and the caller only
/// sees a run failure.
#[derive(Clone, Debug, PartialEq, Eq)]
struct UnfillableArgument {
    public_name: String,
    pin_name: String,
}

fn mcp_options_response(headers: &HeaderMap) -> Response {
    let mut resp = StatusCode::NO_CONTENT.into_response();
    {
        let h = resp.headers_mut();
        h.insert(
            axum::http::header::ALLOW,
            axum::http::HeaderValue::from_static("GET, POST, DELETE, OPTIONS"),
        );
        h.insert(
            "access-control-allow-methods",
            axum::http::HeaderValue::from_static("GET, POST, DELETE, OPTIONS"),
        );
        h.insert(
            "access-control-allow-headers",
            headers
                .get("access-control-request-headers")
                .cloned()
                .unwrap_or_else(|| {
                    axum::http::HeaderValue::from_static(
                        "Content-Type, Authorization, X-Flow-Like-Event-Authorization, Mcp-Session-Id, MCP-Protocol-Version, Last-Event-ID, Accept",
                    )
                }),
        );
        h.insert(
            "access-control-max-age",
            axum::http::HeaderValue::from_static("86400"),
        );
    }
    apply_mcp_cors(resp.headers_mut(), headers);
    resp
}

fn apply_mcp_cors(response_headers: &mut HeaderMap, request_headers: &HeaderMap) {
    let origin = request_headers
        .get(axum::http::header::ORIGIN)
        .and_then(|v| v.to_str().ok());
    let origin_value = origin.unwrap_or("*");
    if let Ok(value) = axum::http::HeaderValue::from_str(origin_value) {
        response_headers.insert("access-control-allow-origin", value);
    }
    response_headers.insert(
        "access-control-expose-headers",
        axum::http::HeaderValue::from_static(
            "Mcp-Session-Id, MCP-Protocol-Version, WWW-Authenticate",
        ),
    );
    if origin.is_some() {
        response_headers.insert(
            "access-control-allow-credentials",
            axum::http::HeaderValue::from_static("true"),
        );
        response_headers.insert(
            axum::http::header::VARY,
            axum::http::HeaderValue::from_static("Origin"),
        );
    }
}

fn mcp_oauth_metadata_response(headers: &HeaderMap, config: &Value, resource: &str) -> Response {
    let auth = config.get("auth").cloned().unwrap_or(Value::Null);
    let body = if auth
        .get("type")
        .and_then(|v| v.as_str())
        .is_some_and(|v| canonical_auth_kind(v) == "oauth_bearer")
    {
        let mut body = json!({
            "resource": resource,
            "bearer_methods_supported": ["header"],
            "resource_documentation": "https://modelcontextprotocol.io",
        });
        if let Some(map) = body.as_object_mut() {
            if let Some(issuer) = auth
                .get("issuer")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|v| !v.is_empty())
            {
                map.insert(
                    "authorization_servers".to_string(),
                    json!([issuer.to_string()]),
                );
            }
            if let Some(scopes) = auth.get("required_scopes").and_then(|v| v.as_array())
                && !scopes.is_empty()
            {
                map.insert("scopes_supported".to_string(), Value::Array(scopes.clone()));
            }
        }
        body
    } else {
        json!({
            "resource": resource,
            "bearer_methods_supported": [],
        })
    };
    let mut resp = Json(body).into_response();
    apply_mcp_cors(resp.headers_mut(), headers);
    resp
}

fn mcp_resource_url(headers: &HeaderMap, endpoint_path: &str) -> String {
    let scheme = headers
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(ToString::to_string)
        .unwrap_or_else(|| {
            let host = headers
                .get(axum::http::header::HOST)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("");
            if host.starts_with("localhost")
                || host.starts_with("127.")
                || host.starts_with("[::1]")
                || host.starts_with("::1")
            {
                "http".to_string()
            } else {
                "https".to_string()
            }
        });
    let host = headers
        .get(axum::http::header::HOST)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("localhost");
    format!("{scheme}://{host}{endpoint_path}")
}

fn mcp_session_id(raw_query: &str, headers: &HeaderMap) -> Option<String> {
    headers
        .get("mcp-session-id")
        .and_then(|v| v.to_str().ok())
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
        .or_else(|| parse_query_single(raw_query).remove("sessionId"))
}

fn negotiate_mcp_protocol_version(requested: Option<&str>) -> String {
    match requested {
        Some(v) if MCP_SUPPORTED_PROTOCOL_VERSIONS.contains(&v) => v.to_string(),
        _ => MCP_DEFAULT_PROTOCOL_VERSION.to_string(),
    }
}

fn mcp_protocol_version_from_headers(headers: &HeaderMap) -> String {
    let requested = headers
        .get("mcp-protocol-version")
        .and_then(|v| v.to_str().ok());
    negotiate_mcp_protocol_version(requested)
}

fn new_mcp_session(
    event_id: &str,
    protocol_version: String,
    initialized: bool,
) -> InboundMcpSession {
    InboundMcpSession {
        event_id: event_id.to_string(),
        protocol_version,
        initialized,
        created_at: std::time::Instant::now(),
    }
}

async fn prune_expired_mcp_sessions() {
    const TTL: Duration = Duration::from_secs(60 * 60 * 6);
    let mut sessions = MCP_SESSIONS.lock().await;
    sessions.retain(|_, session| session.created_at.elapsed() < TTL);
}

#[allow(clippy::too_many_arguments)]
async fn mcp_handle_post(
    state: &AppState,
    event_row: &event::Model,
    served: &ServedVariant,
    config: &Value,
    raw_query: &str,
    headers: &HeaderMap,
    body: &Bytes,
    client: Value,
    caller: &ProxyCallerContext,
    session_scope: &str,
) -> Result<Response, ApiError> {
    let payload: Value = serde_json::from_slice(body).map_err(|_| {
        ApiError::bad_request("MCP POST body must be a valid JSON-RPC object or array")
    })?;
    let (items, is_batch) = if let Some(items) = payload.as_array() {
        (items.clone(), true)
    } else {
        (vec![payload], false)
    };
    let has_initialize = items
        .iter()
        .any(|item| item.get("method").and_then(|v| v.as_str()) == Some("initialize"));
    let supplied_session_id = mcp_session_id(raw_query, headers);
    let mut assigned_session_id = supplied_session_id.clone();
    prune_expired_mcp_sessions().await;

    if !has_initialize && supplied_session_id.is_none() {
        return Ok(mcp_json_response(
            StatusCode::BAD_REQUEST,
            json_rpc_error(None, -32600, "Missing Mcp-Session-Id header"),
            None,
            headers,
        ));
    }

    if let Some(session_id) = supplied_session_id.as_ref()
        && !has_initialize
    {
        let client_protocol = headers
            .get("mcp-protocol-version")
            .and_then(|v| v.to_str().ok())
            .map(str::to_string);
        let mut sessions = MCP_SESSIONS.lock().await;
        let session_key = mcp_session_key(session_scope, session_id);
        if let Some(session) = sessions.get(&session_key) {
            if session.event_id != event_row.id {
                return Ok(mcp_json_response(
                    StatusCode::NOT_FOUND,
                    json_rpc_error(None, -32001, "Session not found"),
                    None,
                    headers,
                ));
            }
            if let Some(client_protocol) = client_protocol.as_deref()
                && client_protocol != session.protocol_version
                && !MCP_SUPPORTED_PROTOCOL_VERSIONS.contains(&client_protocol)
            {
                return Ok(mcp_json_response(
                    StatusCode::BAD_REQUEST,
                    json_rpc_error(
                        None,
                        -32600,
                        &format!("Unsupported MCP-Protocol-Version: {client_protocol}"),
                    ),
                    None,
                    headers,
                ));
            }
        } else {
            if let Some(client_protocol) = client_protocol.as_deref()
                && !MCP_SUPPORTED_PROTOCOL_VERSIONS.contains(&client_protocol)
            {
                return Ok(mcp_json_response(
                    StatusCode::BAD_REQUEST,
                    json_rpc_error(
                        None,
                        -32600,
                        &format!("Unsupported MCP-Protocol-Version: {client_protocol}"),
                    ),
                    None,
                    headers,
                ));
            }
            let session = new_mcp_session(
                &event_row.id,
                mcp_protocol_version_from_headers(headers),
                true,
            );
            tracing::debug!(
                session_id = %session_id,
                event_id = %event_row.id,
                "MCP session not found locally; recreated session for stateless request"
            );
            sessions.insert(session_key, session);
        }
    }

    let mut responses = Vec::new();
    for item in &items {
        let method_name = item.get("method").and_then(|v| v.as_str()).unwrap_or("");
        if method_name == "initialize" {
            let (response, session_id) = handle_mcp_initialize(
                &event_row.id,
                &served.name,
                item,
                assigned_session_id.clone(),
                session_scope,
            )
            .await;
            assigned_session_id = Some(session_id);
            if let Some(response) = response {
                responses.push(response);
            }
            continue;
        }

        if method_name == "notifications/initialized" {
            if let Some(session_id) = assigned_session_id.as_ref()
                && let Some(session) = MCP_SESSIONS
                    .lock()
                    .await
                    .get_mut(&mcp_session_key(session_scope, session_id))
            {
                session.initialized = true;
            }
            continue;
        }

        if let Some(response) = dispatch_mcp_json_rpc(
            state,
            event_row,
            &served.target,
            config,
            item,
            &client,
            caller,
        )
        .await?
        {
            responses.push(response);
        }
    }

    if responses.is_empty() {
        return Ok(mcp_empty_response(
            StatusCode::ACCEPTED,
            assigned_session_id,
            headers,
        ));
    }

    let body_value = if is_batch {
        Value::Array(responses)
    } else {
        responses.into_iter().next().unwrap_or_else(|| json!({}))
    };
    let accept = headers
        .get(axum::http::header::ACCEPT)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let (wants_json, wants_sse) = parse_accept_types(accept);
    if wants_sse {
        Ok(mcp_sse_response(body_value, assigned_session_id, headers))
    } else if wants_json {
        Ok(mcp_json_response(
            StatusCode::OK,
            body_value,
            assigned_session_id,
            headers,
        ))
    } else {
        Ok(mcp_text_response(
            StatusCode::NOT_ACCEPTABLE,
            "Not Acceptable: client must accept application/json or text/event-stream",
            headers,
        ))
    }
}

async fn handle_mcp_initialize(
    event_id: &str,
    served_variant: &str,
    payload: &Value,
    existing_session_id: Option<String>,
    session_scope: &str,
) -> (Option<Value>, String) {
    let id = payload.get("id").cloned();
    let requested = payload
        .get("params")
        .and_then(|p| p.get("protocolVersion"))
        .and_then(|v| v.as_str());
    let protocol_version = negotiate_mcp_protocol_version(requested);
    let session_id = existing_session_id.unwrap_or_else(|| mint_mcp_session_id(served_variant));
    let session_key = mcp_session_key(session_scope, &session_id);
    let mut sessions = MCP_SESSIONS.lock().await;
    let session = new_mcp_session(event_id, protocol_version.clone(), false);
    sessions.insert(session_key, session);
    let result = json!({
        "protocolVersion": protocol_version,
        "capabilities": {
            "tools": {"listChanged": false},
            "resources": {"subscribe": false, "listChanged": false},
            "prompts": {"listChanged": false},
            "logging": {},
            "completions": {}
        },
        "serverInfo": {
            "name": "Flow Like MCP Server",
            "version": env!("CARGO_PKG_VERSION")
        },
        "instructions": "Flow Like MCP server exposing flow functions as tools."
    });
    let response = id
        .as_ref()
        .map(|_| json!({"jsonrpc": "2.0", "id": id, "result": result}));
    (response, session_id)
}

async fn mcp_handle_delete(raw_query: &str, headers: &HeaderMap, session_scope: &str) -> Response {
    let Some(session_id) = mcp_session_id(raw_query, headers) else {
        return mcp_text_response(
            StatusCode::BAD_REQUEST,
            "Missing Mcp-Session-Id header",
            headers,
        );
    };
    let removed = MCP_SESSIONS
        .lock()
        .await
        .remove(&mcp_session_key(session_scope, &session_id))
        .is_some();
    if removed {
        mcp_empty_response(StatusCode::NO_CONTENT, None, headers)
    } else {
        mcp_text_response(StatusCode::NOT_FOUND, "Session not found", headers)
    }
}

/// Streamable HTTP makes the server-to-client stream optional: a server that does
/// not send server-initiated messages answers GET with 405 instead. Flow Like
/// serves tool calls on POST only and returns every response inline on the
/// request that asked for it, so there is nothing for a stream to carry.
///
/// Holding one open per client also costs a whole container for the lifetime of
/// the connection on serverless targets, which is what this endpoint used to do.
async fn mcp_handle_get(endpoint_path: &str, headers: &HeaderMap) -> Response {
    let accept = headers
        .get(axum::http::header::ACCEPT)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if accepts_html(accept) {
        return mcp_browser_inspector_response(endpoint_path, headers);
    }

    let mut resp = mcp_text_response(
        StatusCode::METHOD_NOT_ALLOWED,
        "Method Not Allowed: this server does not offer an SSE stream. Send JSON-RPC requests as POST; responses are returned on the POST itself.",
        headers,
    );
    resp.headers_mut().insert(
        axum::http::header::ALLOW,
        axum::http::HeaderValue::from_static("POST, DELETE, OPTIONS"),
    );
    resp
}

fn mcp_browser_inspector_response(endpoint_path: &str, headers: &HeaderMap) -> Response {
    let endpoint_path_json =
        serde_json::to_string(&endpoint_path).unwrap_or_else(|_| "\"/m\"".to_string());
    let html =
        MCP_BROWSER_INSPECTOR_TEMPLATE.replace("__ENDPOINT_PATH_JSON__", &endpoint_path_json);
    let mut resp = axum::response::Html(html).into_response();
    resp.headers_mut().insert(
        axum::http::header::CONTENT_TYPE,
        axum::http::HeaderValue::from_static("text/html; charset=utf-8"),
    );
    apply_mcp_cors(resp.headers_mut(), headers);
    resp
}

#[allow(clippy::too_many_arguments)]
async fn dispatch_mcp_json_rpc(
    state: &AppState,
    event_row: &event::Model,
    target: &ResolvedTarget,
    config: &Value,
    payload: &Value,
    client: &Value,
    caller: &ProxyCallerContext,
) -> Result<Option<Value>, ApiError> {
    let id = payload.get("id").cloned();
    let method = payload.get("method").and_then(|v| v.as_str()).unwrap_or("");
    let params = payload.get("params").cloned().unwrap_or_else(|| json!({}));
    let notification = id.is_none();

    let result = match method {
        "notifications/initialized"
        | "notifications/cancelled"
        | "notifications/roots/list_changed"
        | "notifications/progress" => return Ok(None),
        "ping" => json!({}),
        "tools/list" => {
            let tools = mcp_tools_for_event(state, event_row, config, target).await?;
            json!({
                "tools": tools.into_iter().map(|tool| {
                    let mut item = serde_json::Map::new();
                    item.insert("name".to_string(), json!(tool.name));
                    if let Some(description) = tool.description {
                        item.insert("description".to_string(), json!(description));
                    }
                    item.insert("inputSchema".to_string(), tool.schema);
                    Value::Object(item)
                }).collect::<Vec<_>>()
            })
        }
        "tools/call" => {
            return mcp_tool_call_response(
                state, event_row, target, config, id, params, client, caller,
            )
            .await;
        }
        "resources/list" => json!({
            "resources": mcp_resources(config).into_iter().map(|resource| {
                let mut item = serde_json::Map::new();
                item.insert("uri".to_string(), resource.get("uri").cloned().unwrap_or(Value::Null));
                item.insert("name".to_string(), resource.get("name").cloned().unwrap_or(Value::Null));
                if let Some(description) = resource.get("description").cloned().filter(|v| !v.is_null()) {
                    item.insert("description".to_string(), description);
                }
                if let Some(mime) = resource.get("mime_type").or_else(|| resource.get("mimeType")).cloned().filter(|v| !v.is_null()) {
                    item.insert("mimeType".to_string(), mime);
                }
                Value::Object(item)
            }).collect::<Vec<_>>()
        }),
        "resources/templates/list" => json!({"resourceTemplates": []}),
        "resources/read" => {
            match mcp_resource_read(state, &event_row.app_id, config, &params).await {
                Ok(value) => value,
                Err((code, message)) => return Ok(Some(json_rpc_error(id, code, &message))),
            }
        }
        "resources/subscribe" | "resources/unsubscribe" => json!({}),
        "prompts/list" => json!({
            "prompts": mcp_prompts(config).into_iter().map(|prompt| {
                let mut item = serde_json::Map::new();
                item.insert("name".to_string(), prompt.get("name").cloned().unwrap_or(Value::Null));
                if let Some(description) = prompt.get("description").cloned().filter(|v| !v.is_null()) {
                    item.insert("description".to_string(), description);
                }
                let template = prompt.get("template").and_then(|v| v.as_str()).unwrap_or("");
                item.insert("arguments".to_string(), json!(prompt_argument_specs(template)));
                Value::Object(item)
            }).collect::<Vec<_>>()
        }),
        "prompts/get" => match mcp_prompt_get(config, &params) {
            Ok(value) => value,
            Err((code, message)) => return Ok(Some(json_rpc_error(id, code, &message))),
        },
        "logging/setLevel" => json!({}),
        "completion/complete" => json!({
            "completion": {
                "values": [],
                "total": 0,
                "hasMore": false
            }
        }),
        _ => {
            if notification {
                return Ok(None);
            }
            return Ok(Some(json_rpc_error(id, -32601, "Method not found")));
        }
    };

    if notification {
        Ok(None)
    } else {
        Ok(Some(json!({"jsonrpc": "2.0", "id": id, "result": result})))
    }
}

#[allow(clippy::too_many_arguments)]
async fn mcp_tool_call_response(
    state: &AppState,
    event_row: &event::Model,
    target: &ResolvedTarget,
    config: &Value,
    id: Option<Value>,
    params: Value,
    client: &Value,
    caller: &ProxyCallerContext,
) -> Result<Option<Value>, ApiError> {
    let name = params.get("name").and_then(|v| v.as_str()).unwrap_or("");
    let arguments = params
        .get("arguments")
        .cloned()
        .unwrap_or_else(|| json!({}));
    let tools = mcp_tools_for_event(state, event_row, config, target).await?;
    let Some(tool) = tools.into_iter().find(|tool| tool.name == name) else {
        // JSON-RPC reports this inside a 200, so the caller's transport layer
        // shows nothing wrong and the app owner sees no failed run at all.
        let reason = format!("Unknown tool: {name}");
        record_inbound_rejection(
            state,
            event_row,
            rejection::RejectionStage::Resolution,
            reason.clone(),
            None,
        )
        .await;
        return Ok(Some(json_rpc_error(id, -32602, &reason)));
    };

    let normalized_arguments = normalize_tool_arguments(&arguments, &tool);
    let missing = missing_tool_arguments(&normalized_arguments, &tool);
    if !missing.is_empty() {
        let reason = missing_tool_arguments_text(&tool.name, &missing);
        let body = serde_json::to_vec(&arguments).ok().map(Bytes::from);
        record_inbound_rejection(
            state,
            event_row,
            rejection::RejectionStage::Payload,
            reason.clone(),
            body.as_ref(),
        )
        .await;
        return Ok(Some(
            json!({"jsonrpc": "2.0", "id": id, "result": mcp_tool_error(reason)}),
        ));
    }
    let mut args = normalized_arguments
        .as_object()
        .cloned()
        .unwrap_or_default();
    args.insert(
        "payload".to_string(),
        payload_with_client(normalized_arguments, client),
    );
    args.insert("_client".to_string(), client.clone());
    let mut chat = caller.chat_events.then(ChatEventLog::default);
    let collected = dispatch_event_collect(
        state,
        event_row,
        target,
        tool.node_id,
        Some(Value::Object(args)),
        caller,
        |event| {
            if let Some(chat) = chat.as_mut() {
                chat.push(event);
            }
        },
    )
    .await;
    let mut result = match collected {
        Ok(value) => json!({
            "content": [{"type": "text", "text": result_text(&value)}],
            "isError": false
        }),
        Err(err) => mcp_tool_error(mcp_error_text(&err)),
    };
    if let Some(chat) = chat {
        chat.attach(&mut result);
    }
    Ok(Some(json!({"jsonrpc": "2.0", "id": id, "result": result})))
}

async fn mcp_tools_for_event(
    state: &AppState,
    event_row: &event::Model,
    config: &Value,
    target: &ResolvedTarget,
) -> Result<Vec<McpToolEntry>, ApiError> {
    let function_refs = mcp_function_refs(config);
    if function_refs.is_empty() {
        return Ok(Vec::new());
    }

    // The served variant's board — the registered function node ids and
    // their schemas live there.
    let board = state
        .master_board(
            "inbound",
            &event_row.app_id,
            &target.board_id,
            state,
            target.board_version,
        )
        .await
        .map_err(mcp_board_load_error)?;
    Ok(mcp_tool_entries(&board, &function_refs))
}

fn mcp_function_refs(config: &Value) -> Vec<String> {
    config
        .get("function_refs")
        .and_then(|v| v.as_array())
        .map(|refs| {
            refs.iter()
                .filter_map(|v| v.as_str().map(ToString::to_string))
                .collect()
        })
        .unwrap_or_default()
}

/// MCP's Streamable HTTP transport reserves 404 for an expired session, which clients answer by
/// re-initializing. A served board that cannot be loaded (e.g. deleted while its MCP Event stays
/// active) is a server fault for the app owner, so it never becomes the usual missing-board 404.
fn mcp_board_load_error(error: flow_like_types::Error) -> ApiError {
    ApiError::from_board_format_error(&error)
        .unwrap_or_else(|| ApiError::internal(format!("{error:#}")))
}

fn mcp_tool_entries(board: &Board, function_refs: &[String]) -> Vec<McpToolEntry> {
    let mut out = Vec::new();
    let mut used_names = std::collections::HashSet::new();
    for node_id in function_refs {
        let Some(node) = board.nodes.get(node_id) else {
            continue;
        };
        let metadata = tool_metadata(node, &board.refs);
        let mut name = metadata.name.clone();
        let mut suffix = 2u32;
        while used_names.contains(&name) {
            name = format!("{}_{}", metadata.name, suffix);
            suffix += 1;
        }
        used_names.insert(name.clone());
        out.push(McpToolEntry {
            name,
            description: metadata.description,
            schema: metadata.schema,
            node_id: node_id.clone(),
            argument_aliases: metadata.argument_aliases,
            unfillable_arguments: metadata.unfillable_arguments,
        });
    }
    out
}

fn tool_metadata(node: &Node, board_refs: &HashMap<String, String>) -> ToolMetadata {
    let name_source = if node.friendly_name.trim().is_empty() {
        node.name.as_str()
    } else {
        node.friendly_name.as_str()
    };
    let name = sanitize_identifier(name_source);
    let description = resolved_mcp_description(&node.description, board_refs);
    let mut properties = serde_json::Map::new();
    let mut required = Vec::new();
    let mut unfillable_arguments = Vec::new();
    let mut argument_aliases = HashMap::new();
    let mut used_argument_names = std::collections::HashSet::new();
    for pin in node.pins.values() {
        if pin.pin_type != PinType::Output || pin.data_type == VariableType::Execution {
            continue;
        }
        if pin.name == "_client" || pin.name == "payload" {
            continue;
        }
        let argument_name = unique_tool_argument_name(pin, &used_argument_names);
        used_argument_names.insert(argument_name.clone());
        register_tool_argument_aliases(&mut argument_aliases, &argument_name, pin);
        let mut schema = pin_schema(
            &pin.data_type,
            &pin.value_type,
            pin.schema
                .as_deref()
                .map(|schema| resolve_mcp_text_ref(schema, board_refs))
                .as_deref(),
            resolved_mcp_description(&pin.description, board_refs)
                .unwrap_or_default()
                .as_str(),
        );
        if pin.is_optional() {
            let default = pin.effective_default(board_refs);
            if !default.is_null()
                && let Some(obj) = schema.as_object_mut()
            {
                obj.insert("default".to_string(), default);
            }
        } else {
            required.push(argument_name.clone());
            if pin.default_value.is_none() {
                unfillable_arguments.push(UnfillableArgument {
                    public_name: argument_name.clone(),
                    pin_name: pin.name.clone(),
                });
            }
        }
        properties.insert(argument_name, schema);
    }
    unfillable_arguments.sort_unstable_by(|a, b| a.public_name.cmp(&b.public_name));

    let mut schema = json!({
        "type": "object",
        "properties": properties,
        "additionalProperties": true
    });
    if !required.is_empty()
        && let Some(obj) = schema.as_object_mut()
    {
        required.sort_unstable();
        obj.insert("required".to_string(), json!(required));
    }

    ToolMetadata {
        name,
        description,
        schema,
        argument_aliases,
        unfillable_arguments,
    }
}

pub(crate) fn sanitize_identifier(input: &str) -> String {
    let mut output = String::with_capacity(input.len());
    for ch in input.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' {
            output.push(ch.to_ascii_lowercase());
        } else if ch.is_whitespace() {
            output.push('_');
        }
    }
    let output = output.trim_matches('_').to_string();
    if output.is_empty() {
        "function".to_string()
    } else {
        output
    }
}

pub(crate) fn resolve_mcp_text_ref(value: &str, board_refs: &HashMap<String, String>) -> String {
    let trimmed = value.trim();
    if trimmed == "16248035215404677707" {
        return String::new();
    }
    board_refs
        .get(trimmed)
        .cloned()
        .unwrap_or_else(|| trimmed.to_string())
}

pub(crate) fn resolved_mcp_description(
    value: &str,
    board_refs: &HashMap<String, String>,
) -> Option<String> {
    let resolved = resolve_mcp_text_ref(value, board_refs);
    let trimmed = resolved.trim();
    if trimmed.is_empty() || trimmed.chars().all(|ch| ch.is_ascii_digit()) {
        None
    } else {
        Some(trimmed.to_string())
    }
}

pub(crate) fn unique_tool_argument_name(
    pin: &Pin,
    used: &std::collections::HashSet<String>,
) -> String {
    let friendly = sanitize_identifier(pin.friendly_name.trim());
    let raw = sanitize_identifier(pin.name.trim());
    for candidate in [&friendly, &raw] {
        if !candidate.is_empty() && !used.contains(candidate) {
            return candidate.clone();
        }
    }
    let base = if !friendly.is_empty() {
        friendly
    } else if !raw.is_empty() {
        raw
    } else {
        "arg".to_string()
    };
    let mut candidate = base.clone();
    let mut suffix = 2u32;
    while used.contains(&candidate) {
        candidate = format!("{}_{}", base, suffix);
        suffix += 1;
    }
    candidate
}

fn register_tool_argument_aliases(
    aliases: &mut HashMap<String, String>,
    public_name: &str,
    pin: &Pin,
) {
    register_tool_argument_alias(aliases, public_name, &pin.name);
    register_tool_argument_alias(aliases, &pin.name, &pin.name);
    register_tool_argument_alias(aliases, &sanitize_identifier(&pin.name), &pin.name);
    register_tool_argument_alias(aliases, &pin.friendly_name, &pin.name);
    register_tool_argument_alias(aliases, &sanitize_identifier(&pin.friendly_name), &pin.name);
}

fn register_tool_argument_alias(
    aliases: &mut HashMap<String, String>,
    alias: &str,
    pin_name: &str,
) {
    let trimmed = alias.trim();
    if !trimmed.is_empty() {
        aliases
            .entry(trimmed.to_string())
            .or_insert_with(|| pin_name.to_string());
    }
}

pub(crate) fn pin_schema(
    data_type: &VariableType,
    value_type: &ValueType,
    schema: Option<&str>,
    description: &str,
) -> Value {
    let mut base = match data_type {
        VariableType::String | VariableType::PathBuf | VariableType::Date => {
            json!({"type": "string"})
        }
        VariableType::Integer | VariableType::Byte => json!({"type": "integer"}),
        VariableType::Float => json!({"type": "number"}),
        VariableType::Boolean => json!({"type": "boolean"}),
        VariableType::Geometry => flow_like::flow::variable::geometry_kind_from_schema(schema)
            .map(flow_like_types::geometry::geometry_json_schema)
            .unwrap_or_else(|_| json!(false)),
        VariableType::Struct | VariableType::Generic => schema
            .and_then(|schema| serde_json::from_str::<Value>(schema).ok())
            .unwrap_or_else(|| json!({"type": "object"})),
        VariableType::Execution => json!({"type": "null"}),
    };
    if let Some(obj) = base.as_object_mut()
        && !description.is_empty()
    {
        obj.insert("description".to_string(), json!(description));
    }
    match value_type {
        ValueType::Array | ValueType::HashSet => json!({"type": "array", "items": base}),
        ValueType::HashMap => json!({"type": "object", "additionalProperties": base}),
        ValueType::Normal => base,
    }
}

fn mcp_tool_error(text: String) -> Value {
    json!({
        "content": [{"type": "text", "text": text}],
        "isError": true
    })
}

/// Matches keys the way the Generic Event does: exact pin name, else lowercase without `_`.
fn payload_match_key(key: &str) -> String {
    key.to_lowercase().replace('_', "")
}

fn missing_tool_arguments(arguments: &Value, tool: &McpToolEntry) -> Vec<String> {
    let provided: std::collections::HashSet<String> = arguments
        .as_object()
        .map(|args| args.keys().map(|key| payload_match_key(key)).collect())
        .unwrap_or_default();
    tool.unfillable_arguments
        .iter()
        .filter(|argument| !provided.contains(&payload_match_key(&argument.pin_name)))
        .map(|argument| argument.public_name.clone())
        .collect()
}

fn missing_tool_arguments_text(tool: &str, missing: &[String]) -> String {
    let noun = if missing.len() == 1 {
        "argument"
    } else {
        "arguments"
    };
    format!(
        "Missing required {noun} for {tool}: {}. Call it again with every argument its inputSchema lists under required.",
        missing.join(", ")
    )
}

fn normalize_tool_arguments(arguments: &Value, tool: &McpToolEntry) -> Value {
    let Some(args) = arguments.as_object() else {
        return arguments.clone();
    };
    let mut normalized = serde_json::Map::new();
    for (key, value) in args {
        let target_key = tool
            .argument_aliases
            .get(key)
            .cloned()
            .unwrap_or_else(|| key.clone());
        if target_key != *key && normalized.contains_key(&target_key) {
            continue;
        }
        normalized.insert(target_key, value.clone());
    }
    Value::Object(normalized)
}

fn mcp_resources(config: &Value) -> Vec<Value> {
    config
        .get("resources")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default()
}

async fn mcp_resource_read(
    state: &AppState,
    app_id: &str,
    config: &Value,
    params: &Value,
) -> Result<Value, (i64, String)> {
    let uri = params.get("uri").and_then(|v| v.as_str()).unwrap_or("");
    if uri.is_empty() {
        return Err((-32602, "Missing required parameter: uri".to_string()));
    }
    let Some(resource) = mcp_resources(config)
        .into_iter()
        .find(|resource| resource.get("uri").and_then(|v| v.as_str()) == Some(uri))
    else {
        return Err((-32002, format!("Resource not found: {uri}")));
    };
    let flow_path = resource
        .get("flow_path")
        .ok_or_else(|| (-32002, format!("Resource has no flow_path: {uri}")))?;
    let path = flow_path
        .get("path")
        .and_then(|v| v.as_str())
        .ok_or_else(|| (-32002, format!("Resource has invalid flow_path: {uri}")))?;
    let object_path = app_scoped_content_path(app_id, path, None)
        .map_err(|e| (-32002, format!("Resource path is outside app scope: {e}")))?;
    let bytes = read_content_file(state, &object_path)
        .await
        .map_err(|e| (-32002, format!("Failed to read resource {uri}: {e}")))?;
    let mime_type = resource
        .get("mime_type")
        .or_else(|| resource.get("mimeType"))
        .and_then(|v| v.as_str())
        .map(ToString::to_string)
        .unwrap_or_else(|| {
            flow_like_types::mime_guess::from_path(object_path.as_ref())
                .first_or_octet_stream()
                .to_string()
        });
    let content = match std::str::from_utf8(&bytes) {
        Ok(text) => json!({
            "uri": uri,
            "mimeType": mime_type,
            "text": text
        }),
        Err(_) => json!({
            "uri": uri,
            "mimeType": mime_type,
            "blob": base64::Engine::encode(&base64::engine::general_purpose::STANDARD, &bytes)
        }),
    };
    Ok(json!({"contents": [content]}))
}

async fn read_content_file(
    state: &AppState,
    path: &flow_like_storage::Path,
) -> Result<Vec<u8>, ApiError> {
    let credentials = state
        .master_credentials()
        .await
        .map_err(ApiError::internal_error)?;
    let store = credentials
        .to_store(false)
        .await
        .map_err(ApiError::internal_error)?;
    let file = store
        .as_generic()
        .get(path)
        .await
        .map_err(|e| ApiError::internal(format!("object fetch failed: {e}")))?;
    let bytes = file
        .bytes()
        .await
        .map_err(|e| ApiError::internal(format!("object read failed: {e}")))?;
    Ok(bytes.to_vec())
}

fn mcp_prompts(config: &Value) -> Vec<Value> {
    config
        .get("prompts")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default()
}

fn prompt_argument_specs(template: &str) -> Vec<Value> {
    let mut seen = std::collections::BTreeSet::new();
    let mut out = Vec::new();
    let bytes = template.as_bytes();
    let mut i = 0;
    while i + 1 < bytes.len() {
        if bytes[i] == b'{' && bytes[i + 1] == b'{' {
            let start = i + 2;
            if let Some(end) = template[start..].find("}}") {
                let name = template[start..start + end].trim();
                if !name.is_empty() && seen.insert(name.to_string()) {
                    out.push(json!({
                        "name": name,
                        "required": true
                    }));
                }
                i = start + end + 2;
                continue;
            }
        }
        i += 1;
    }
    out
}

fn mcp_prompt_get(config: &Value, params: &Value) -> Result<Value, (i64, String)> {
    let name = params.get("name").and_then(|v| v.as_str()).unwrap_or("");
    if name.is_empty() {
        return Err((-32602, "Missing required parameter: name".to_string()));
    }
    let Some(prompt) = mcp_prompts(config)
        .into_iter()
        .find(|prompt| prompt.get("name").and_then(|v| v.as_str()) == Some(name))
    else {
        return Err((-32602, format!("Prompt not found: {name}")));
    };
    let template = prompt
        .get("template")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let arguments = params
        .get("arguments")
        .cloned()
        .unwrap_or_else(|| json!({}));
    Ok(json!({
        "description": prompt.get("description").cloned().unwrap_or(Value::Null),
        "messages": [{
            "role": "user",
            "content": {
                "type": "text",
                "text": substitute_prompt_template(template, &arguments)
            }
        }]
    }))
}

fn substitute_prompt_template(template: &str, arguments: &Value) -> String {
    let map = arguments.as_object().cloned().unwrap_or_default();
    let mut output = String::with_capacity(template.len());
    let bytes = template.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if i + 1 < bytes.len() && bytes[i] == b'{' && bytes[i + 1] == b'{' {
            let start = i + 2;
            if let Some(rel_end) = template[start..].find("}}") {
                let name = template[start..start + rel_end].trim();
                if let Some(value) = map.get(name) {
                    match value {
                        Value::String(s) => output.push_str(s),
                        other => output.push_str(&serde_json::to_string(other).unwrap_or_default()),
                    }
                } else {
                    output.push_str(&template[i..start + rel_end + 2]);
                }
                i = start + rel_end + 2;
                continue;
            }
        }
        let Some(ch) = template[i..].chars().next() else {
            break;
        };
        output.push(ch);
        i += ch.len_utf8();
    }
    output
}

fn result_text(value: &Value) -> String {
    value
        .as_str()
        .map(ToString::to_string)
        .unwrap_or_else(|| serde_json::to_string(value).unwrap_or_default())
}

fn json_rpc_error(id: Option<Value>, code: i64, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

fn parse_accept_types(accept: &str) -> (bool, bool) {
    let trimmed = accept.trim();
    if trimmed.is_empty() || trimmed.contains("*/*") {
        return (true, true);
    }
    let mut wants_json = false;
    let mut wants_sse = false;
    for piece in trimmed.split(',') {
        let mime = piece
            .split(';')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        if mime == "application/json" || mime == "application/*" {
            wants_json = true;
        }
        if mime == "text/event-stream" || mime == "text/*" {
            wants_sse = true;
        }
    }
    (wants_json, wants_sse)
}

fn accepts_html(accept: &str) -> bool {
    accept.split(',').any(|piece| {
        let mime = piece
            .split(';')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        mime == "text/html" || mime == "application/xhtml+xml"
    })
}

fn mcp_json_response(
    status: StatusCode,
    body: Value,
    session_id: Option<String>,
    request_headers: &HeaderMap,
) -> Response {
    let mut resp = Json(body).into_response();
    *resp.status_mut() = status;
    if let Some(session_id) = session_id
        && let Ok(value) = axum::http::HeaderValue::from_str(&session_id)
    {
        resp.headers_mut().insert("mcp-session-id", value);
    }
    apply_mcp_cors(resp.headers_mut(), request_headers);
    resp
}

fn mcp_sse_response(
    body: Value,
    session_id: Option<String>,
    request_headers: &HeaderMap,
) -> Response {
    let data = serde_json::to_string(&body).unwrap_or_else(|_| "{}".to_string());
    let event_id = uuid::Uuid::new_v4().simple().to_string();
    let mut bytes = Vec::new();
    bytes.extend_from_slice(format!("id: {event_id}\n").as_bytes());
    bytes.extend_from_slice(b"event: message\n");
    for line in data.split('\n') {
        bytes.extend_from_slice(format!("data: {line}\n").as_bytes());
    }
    bytes.extend_from_slice(b"\n");
    let mut resp = Response::new(axum::body::Body::from(bytes));
    *resp.status_mut() = StatusCode::OK;
    resp.headers_mut().insert(
        axum::http::header::CONTENT_TYPE,
        axum::http::HeaderValue::from_static("text/event-stream"),
    );
    resp.headers_mut().insert(
        axum::http::header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static("no-cache, no-transform"),
    );
    if let Some(session_id) = session_id
        && let Ok(value) = axum::http::HeaderValue::from_str(&session_id)
    {
        resp.headers_mut().insert("mcp-session-id", value);
    }
    apply_mcp_cors(resp.headers_mut(), request_headers);
    resp
}

fn mcp_empty_response(
    status: StatusCode,
    session_id: Option<String>,
    request_headers: &HeaderMap,
) -> Response {
    let mut resp = Response::new(axum::body::Body::empty());
    *resp.status_mut() = status;
    if let Some(session_id) = session_id
        && let Ok(value) = axum::http::HeaderValue::from_str(&session_id)
    {
        resp.headers_mut().insert("mcp-session-id", value);
    }
    apply_mcp_cors(resp.headers_mut(), request_headers);
    resp
}

fn mcp_text_response(status: StatusCode, text: &str, request_headers: &HeaderMap) -> Response {
    let mut resp = Response::new(axum::body::Body::from(text.to_string()));
    *resp.status_mut() = status;
    resp.headers_mut().insert(
        axum::http::header::CONTENT_TYPE,
        axum::http::HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    apply_mcp_cors(resp.headers_mut(), request_headers);
    resp
}

/// Materialize a workflow result into an HTTP response. If the result is
/// shaped like `{ "__inbound_response": { status, headers, content_type,
/// body } }` we honor it precisely; otherwise we fall back to a
/// `200 application/json` body containing the raw value (legacy contract).
///
/// `body` rules inside the envelope:
///   * a JSON value (object/array/number/bool) → JSON-encoded body
///   * a string → raw bytes (matched against `content_type`)
///   * `{ "__b64": "..." }` → base64-decoded raw bytes
///   * missing/null → empty body
fn materialize_response(result: Value) -> Response {
    let envelope = result
        .as_object()
        .and_then(|o| o.get("__inbound_response"))
        .cloned();

    let Some(env) = envelope.or_else(|| local_response_envelope(&result)) else {
        return body_response(StatusCode::OK, HeaderMap::new(), result);
    };

    let status = env
        .get("status")
        .and_then(|v| v.as_u64())
        .and_then(|c| u16::try_from(c).ok())
        .and_then(|c| StatusCode::from_u16(c).ok())
        .unwrap_or(StatusCode::OK);

    let content_type = env
        .get("content_type")
        .and_then(|v| v.as_str())
        .unwrap_or("application/json")
        .to_string();

    let body_value = env.get("body").cloned().unwrap_or(Value::Null);
    let body_bytes: Vec<u8> = match &body_value {
        Value::Null => Vec::new(),
        Value::String(s) => s.as_bytes().to_vec(),
        Value::Object(o) if o.contains_key("__b64") => {
            match o.get("__b64").and_then(|v| v.as_str()) {
                Some(s) => base64::Engine::decode(&base64::engine::general_purpose::STANDARD, s)
                    .unwrap_or_default(),
                None => Vec::new(),
            }
        }
        other => serde_json::to_vec(other).unwrap_or_default(),
    };

    let mut resp = Response::new(axum::body::Body::from(body_bytes));
    *resp.status_mut() = status;

    let headers_mut = resp.headers_mut();
    if let Ok(ct) = axum::http::HeaderValue::from_str(&content_type) {
        headers_mut.insert(axum::http::header::CONTENT_TYPE, ct);
    }

    if let Some(map) = env.get("headers").and_then(|v| v.as_object()) {
        for (k, v) in map {
            let name = match axum::http::HeaderName::try_from(k.as_str()) {
                Ok(n) => n,
                Err(_) => continue,
            };
            let value_str = match v {
                Value::String(s) => s.clone(),
                Value::Number(n) => n.to_string(),
                Value::Bool(b) => b.to_string(),
                _ => continue,
            };
            if let Ok(hv) = axum::http::HeaderValue::from_str(&value_str) {
                headers_mut.append(name, hv);
            }
        }
    }

    resp
}

fn local_response_envelope(result: &Value) -> Option<Value> {
    let obj = result.as_object()?;
    if !(obj.contains_key("body")
        || obj.contains_key("status")
        || obj.contains_key("status_code")
        || obj.contains_key("headers"))
    {
        return None;
    }

    let status = obj
        .get("status_code")
        .or_else(|| obj.get("status"))
        .cloned()
        .unwrap_or_else(|| json!(200));
    let mut env = serde_json::Map::new();
    env.insert("status".to_string(), status);
    if let Some(headers) = obj.get("headers").cloned() {
        env.insert("headers".to_string(), headers);
    }
    if let Some(body) = obj.get("body").cloned() {
        if body.is_string() {
            env.insert(
                "content_type".to_string(),
                json!("text/plain; charset=utf-8"),
            );
        }
        env.insert("body".to_string(), body);
    } else {
        env.insert("body".to_string(), Value::Null);
    }
    Some(Value::Object(env))
}

fn body_response(status: StatusCode, mut headers: HeaderMap, body: Value) -> Response {
    let body_bytes = match body {
        Value::Null => Vec::new(),
        Value::String(text) => {
            headers.entry(axum::http::header::CONTENT_TYPE).or_insert(
                axum::http::HeaderValue::from_static("text/plain; charset=utf-8"),
            );
            text.into_bytes()
        }
        other => {
            headers.entry(axum::http::header::CONTENT_TYPE).or_insert(
                axum::http::HeaderValue::from_static("application/json; charset=utf-8"),
            );
            serde_json::to_vec(&other).unwrap_or_default()
        }
    };

    let mut resp = Response::new(axum::body::Body::from(body_bytes));
    *resp.status_mut() = status;
    *resp.headers_mut() = headers;
    resp
}

#[cfg(test)]
mod tests {
    use flow_like::flow::pin::PinOptions;
    use jsonwebtoken::{Algorithm, jwk::Jwk};
    use serde_json::json;

    use super::{
        MissingResult, PROXY_EVENT_AUTHORIZATION_HEADER, ProxyCallerContext, canonical_auth_kind,
        client_metadata, inbound_base_path, is_asymmetric_jwt_algorithm, jwk_matches_oauth_header,
        jwks_object_path, mcp_error_text, mcp_resource_url, missing_result_error,
        parse_query_single, registration_auth_headers, rest_args_from_body_and_query,
        rest_stream_result, with_inbound_openapi_server,
    };

    #[test]
    fn mcp_tool_errors_name_a_failed_run_instead_of_a_gateway_timeout() {
        let failed = mcp_error_text(&missing_result_error("run-1", MissingResult::RunFailed));
        assert!(failed.starts_with("502 Bad Gateway"), "{failed}");
        assert!(failed.contains("flow run run-1 failed"), "{failed}");

        let timed_out = mcp_error_text(&missing_result_error("run-1", MissingResult::TimedOut));
        assert!(timed_out.starts_with("504 Gateway Timeout"), "{timed_out}");
        assert!(timed_out.contains("allotted time"), "{timed_out}");
    }

    #[test]
    fn streamed_rest_result_matches_buffered_response_envelopes() {
        let body = json!({"answer": 42});
        for result in [
            body.clone(),
            json!({"body": body}),
            json!({"status_code": 201, "headers": {"x-test": "value"}, "body": body}),
            json!({"__inbound_response": {"status": 201, "body": body}}),
        ] {
            assert_eq!(rest_stream_result(result), body);
        }
        assert_eq!(
            rest_stream_result(json!({"status_code": 204})),
            serde_json::Value::Null
        );
        assert_eq!(
            rest_stream_result(json!("text result")),
            json!("text result")
        );
    }

    #[tokio::test]
    async fn identity_discovery_accepts_plain_http_and_large_documents_locally() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let expected = format!("http://{address}/keys");
        let body =
            json!({"jwks_uri": expected, "provider_extension": "x".repeat(300 * 1024)}).to_string();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = [0; 4096];
            assert!(socket.read(&mut request).await.unwrap() > 0);
            socket.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()).as_bytes()).await.unwrap();
            socket.write_all(body.as_bytes()).await.unwrap();
        });
        let result = super::fetch_oidc_discovery(
            super::IdentityFetch::Trusted(super::ExecutionEnvironment::Local),
            format!("http://{address}/discovery"),
        )
        .await
        .unwrap();
        assert_eq!(result.jwks_uri, expected);
        server.await.unwrap();
    }

    #[tokio::test]
    async fn identity_provider_fetches_refuse_host_plane_destinations_server_side() {
        use super::{ExecutionEnvironment::Server, IdentityFetch};
        use std::time::Duration;

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        for url in [
            format!("http://{address}/keys"),
            format!("http://localhost:{}/keys", address.port()),
            "http://169.254.169.254/latest/meta-data/".to_string(),
            "http://[::ffff:169.254.169.254]/latest/meta-data/".to_string(),
            "http://metadata.google.internal/computeMetadata/v1/".to_string(),
        ] {
            for fetch in [IdentityFetch::Trusted(Server), IdentityFetch::Public] {
                assert!(super::get_jwks(fetch, &url).await.is_err(), "{url}");
                assert!(
                    super::fetch_oidc_discovery(fetch, url.clone())
                        .await
                        .is_err(),
                    "{url}"
                );
            }
        }
        assert!(
            tokio::time::timeout(Duration::from_millis(100), listener.accept())
                .await
                .is_err(),
            "no request may reach the loopback listener"
        );
    }

    #[tokio::test]
    async fn an_untrusted_identity_provider_must_be_public_https() {
        use super::IdentityFetch;
        use std::time::Duration;

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        for url in [
            format!("https://{address}/keys"),
            "https://10.0.0.5/keys".to_string(),
            "https://192.168.1.20:8443/realms/main/certs".to_string(),
            "https://[fd00::5]/keys".to_string(),
            "http://login.example.com/keys".to_string(),
        ] {
            let started = std::time::Instant::now();
            assert!(
                super::get_jwks(IdentityFetch::Public, &url).await.is_err(),
                "{url}"
            );
            assert!(
                super::fetch_oidc_discovery(IdentityFetch::Public, url.clone())
                    .await
                    .is_err(),
                "{url}"
            );
            assert!(
                started.elapsed() < Duration::from_secs(2),
                "{url} is refused before any connection is tried"
            );
        }
        assert!(
            tokio::time::timeout(Duration::from_millis(100), listener.accept())
                .await
                .is_err(),
            "no request may reach the loopback listener"
        );
    }

    #[test]
    fn only_operator_named_identity_providers_keep_the_reach_of_http_nodes() {
        use super::{ExecutionEnvironment, IdentityFetch, identity_hosts};

        let trusted = identity_hosts(
            [
                "https://Login.Corp.Example/realms/main",
                "http://keycloak.internal:8080/realms/main/protocol/openid-connect/certs",
                "not a url",
            ],
            Some(" idp.lan, 10.20.0.7\tAuth.Corp.Example. "),
        );
        assert_eq!(
            trusted,
            std::collections::HashSet::from(
                [
                    "login.corp.example",
                    "keycloak.internal",
                    "idp.lan",
                    "10.20.0.7",
                    "auth.corp.example"
                ]
                .map(String::from)
            )
        );
        assert!(identity_hosts([], None).is_empty());

        let server = ExecutionEnvironment::Server;
        for url in [
            "http://keycloak.internal:8080/realms/main/protocol/openid-connect/certs",
            "https://LOGIN.corp.example./.well-known/openid-configuration",
            "http://10.20.0.7/keys",
        ] {
            assert_eq!(
                IdentityFetch::of(server, &trusted, url),
                IdentityFetch::Trusted(server),
                "{url}"
            );
        }
        for url in [
            "http://intranet.corp.example/keys",
            "https://login.corp.example.attacker.test/keys",
            "https://10.20.0.8/keys",
            "not a url",
        ] {
            assert_eq!(
                IdentityFetch::of(server, &trusted, url),
                IdentityFetch::Public,
                "{url}"
            );
        }
        let local = ExecutionEnvironment::Local;
        assert_eq!(
            IdentityFetch::of(local, &trusted, "http://intranet.corp.example/keys"),
            IdentityFetch::Trusted(local),
            "a local environment keeps every host"
        );
    }

    #[tokio::test]
    async fn a_failed_identity_fetch_is_not_repeated_for_the_next_request() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let fetches = AtomicUsize::new(0);
        let fetch = |source: &'static str, succeed: bool| {
            let fetches = &fetches;
            super::remembering_failure(source, move || async move {
                fetches.fetch_add(1, Ordering::SeqCst);
                if succeed {
                    Ok(())
                } else {
                    Err(super::ApiError::internal("identity provider is down"))
                }
            })
        };
        let failing = "https://failing-identity-provider.test/keys";
        assert!(fetch(failing, false).await.is_err());
        assert!(fetch(failing, true).await.is_err(), "remembered");
        assert_eq!(fetches.load(Ordering::SeqCst), 1);

        let working = "https://working-identity-provider.test/keys";
        assert!(fetch(working, true).await.is_ok());
        assert!(fetch(working, true).await.is_ok());
        assert_eq!(
            fetches.load(Ordering::SeqCst),
            3,
            "a success is not remembered"
        );
    }

    #[tokio::test]
    async fn an_identity_document_past_the_size_limit_is_refused() {
        let response = |bytes: usize| {
            let mut body = br#"{"keys":[],"padding":""#.to_vec();
            body.resize(bytes - 2, b'x');
            body.extend_from_slice(br#""}"#);
            flow_like_types::reqwest::Response::from(axum::http::Response::new(
                flow_like_types::reqwest::Body::from(body),
            ))
        };
        let limit = super::IDENTITY_DOCUMENT_MAX_BYTES;
        assert!(
            super::identity_document::<super::Value>(response(limit), "jwks")
                .await
                .is_ok()
        );
        assert!(
            super::identity_document::<super::Value>(response(limit + 1), "jwks")
                .await
                .is_err()
        );
    }

    #[test]
    fn malformed_oauth_tokens_fail_before_fetching_keys() {
        for token in [
            "",
            "one-part",
            "eyJhbGciOiJSUzI1NiJ9.invalid.sig",
            "eyJhbGciOiJSUzI1NiJ9.e30.",
            "eyJhbGciOiJSUzI1NiJ9.e30.c2ln.extra",
        ] {
            assert!(super::parse_oauth_header(token).is_err(), "{token}");
        }
        assert!(super::parse_oauth_header("eyJhbGciOiJSUzI1NiJ9.e30.c2ln").is_ok());
    }

    #[test]
    fn oauth_header_parsing_accepts_large_claim_sets() {
        use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
        let claims =
            json!({"groups": (0..2_000).map(|n| format!("group-{n}")).collect::<Vec<_>>()});
        let payload = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&claims).unwrap());
        let token = format!("eyJhbGciOiJSUzI1NiJ9.{payload}.c2ln");
        assert!(token.len() > 16 * 1024);
        assert_eq!(
            super::parse_oauth_header(&token).unwrap().alg,
            Algorithm::RS256
        );
    }

    #[test]
    fn oidc_discovery_respects_provider_cache_limits() {
        use axum::http::{HeaderMap, HeaderValue, header};
        use std::time::Duration;

        let mut headers = HeaderMap::new();
        assert_eq!(
            super::oidc_discovery_cache_ttl(&headers),
            Duration::from_secs(60)
        );
        for (value, expected) in [
            ("public, max-age=3600", 60),
            ("max-age=30", 30),
            ("max-age=600, s-maxage=20", 20),
            ("no-store", 0),
            ("no-cache", 0),
            ("private = \"Set-Cookie\"", 0),
            ("max-age=0", 0),
            ("max-age=invalid", 0),
        ] {
            headers.insert(header::CACHE_CONTROL, HeaderValue::from_str(value).unwrap());
            assert_eq!(
                super::oidc_discovery_cache_ttl(&headers),
                Duration::from_secs(expected)
            );
        }
        headers.insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static("max-age=30"),
        );
        headers.insert(header::AGE, HeaderValue::from_static("5"));
        assert_eq!(
            super::oidc_discovery_cache_ttl(&headers),
            Duration::from_secs(25)
        );
        headers.insert(header::VARY, HeaderValue::from_static("*"));
        assert_eq!(super::oidc_discovery_cache_ttl(&headers), Duration::ZERO);
        assert!(!super::cacheable_jwks_uri(
            "https://user:secret@issuer.example/jwks"
        ));
    }

    #[tokio::test]
    async fn oidc_discovery_is_shared_config_isolated_and_refreshes_after_expiry() {
        use super::{
            CachedOidcDiscovery, OIDC_DISCOVERY_NAMESPACE, OIDC_DISCOVERY_TTL, OidcDiscovery,
        };
        use crate::cache::{CacheBackendHandle, best_effort};

        let cache = CacheBackendHandle::memory_for_test();
        let cfg = json!({
            "oidc_discovery_url": "https://issuer.example/discovery",
            "issuer": "https://issuer.example",
            "audience": "first-client",
        });
        let first = super::resolve_jwks_url_with(&cache, &cfg, |url| async move {
            assert_eq!(url, "https://issuer.example/discovery");
            Ok(OidcDiscovery {
                jwks_uri: "https://issuer.example/keys-1".into(),
                cache_ttl: OIDC_DISCOVERY_TTL,
            })
        })
        .await
        .unwrap();
        let fresh = CacheBackendHandle::from_store_for_test(cache.store().await.unwrap());
        let hit = super::resolve_jwks_url_with(&fresh, &cfg, |_| async {
            panic!("a different Lambda should reuse shared discovery metadata");
        })
        .await
        .unwrap();
        assert_eq!(hit, first);

        for (field, value) in [
            ("issuer", "https://other-issuer.example"),
            (
                "oidc_discovery_url",
                "https://issuer.example/other-discovery",
            ),
            ("audience", "second-client"),
        ] {
            let mut changed = cfg.clone();
            changed[field] = json!(value);
            let found = super::resolve_jwks_url_with(&fresh, &changed, |_| async {
                Ok(OidcDiscovery {
                    jwks_uri: "https://issuer.example/config-specific".into(),
                    cache_ttl: OIDC_DISCOVERY_TTL,
                })
            })
            .await
            .unwrap();
            assert_eq!(found, "https://issuer.example/config-specific");
        }

        // Explicit expiry is checked even if a backend has not removed its row.
        best_effort::set(
            &fresh,
            OIDC_DISCOVERY_NAMESPACE,
            &super::oidc_discovery_cache_key(&cfg),
            &CachedOidcDiscovery {
                jwks_uri: first,
                expires_at_ms: super::discovery_now_ms().saturating_sub(1),
            },
            OIDC_DISCOVERY_TTL,
        )
        .await;
        let rotated = super::resolve_jwks_url_with(&fresh, &cfg, |_| async {
            Ok(OidcDiscovery {
                jwks_uri: "https://issuer.example/keys-2".into(),
                cache_ttl: OIDC_DISCOVERY_TTL,
            })
        })
        .await
        .unwrap();
        assert_eq!(rotated, "https://issuer.example/keys-2");
    }

    #[tokio::test]
    async fn oidc_discovery_does_not_cache_failures_or_override_explicit_urls() {
        use super::{OIDC_DISCOVERY_NAMESPACE, OidcDiscovery};
        use crate::cache::{CacheBackendHandle, best_effort};
        use std::time::Duration;

        let cache = CacheBackendHandle::memory_for_test();
        let mut cfg = json!({"oidc_discovery_url": "https://issuer.example/discovery"});
        assert!(
            super::resolve_jwks_url_with(&cache, &cfg, |_| async {
                Err(crate::error::ApiError::internal("discovery unavailable"))
            })
            .await
            .is_err()
        );
        let found = super::resolve_jwks_url_with(&cache, &cfg, |_| async {
            Ok(OidcDiscovery {
                jwks_uri: "https://issuer.example/keys".into(),
                cache_ttl: Duration::ZERO,
            })
        })
        .await
        .unwrap();
        assert_eq!(found, "https://issuer.example/keys");
        assert!(
            best_effort::get::<super::CachedOidcDiscovery>(
                &cache,
                OIDC_DISCOVERY_NAMESPACE,
                &super::oidc_discovery_cache_key(&cfg),
            )
            .await
            .is_none()
        );

        cfg["jwks_url"] = json!("https://issuer.example/explicit");
        let explicit = super::resolve_jwks_url_with(&cache, &cfg, |_| async {
            panic!("explicit JWKS configuration must bypass discovery");
        })
        .await
        .unwrap();
        assert_eq!(explicit, "https://issuer.example/explicit");
    }

    #[test]
    fn jwks_object_path_resolves_raw_and_encoded_flow_paths_to_one_key() {
        let raw = "apps/x/upload/Übersicht (2)#1.json";
        let expected = flow_like_storage::Path::from(raw);
        assert_eq!(
            expected.as_ref(),
            "apps/x/upload/%C3%9Cbersicht (2)%231.json"
        );

        let from_raw = jwks_object_path(&json!({ "jwks_flow_path": { "path": raw } }))
            .unwrap()
            .unwrap();
        let from_encoded =
            jwks_object_path(&json!({ "jwks_flow_path": { "path": expected.as_ref() } }))
                .unwrap()
                .unwrap();

        assert_eq!(from_raw, expected);
        assert_eq!(from_encoded, expected);
        assert_eq!(
            flow_like_storage::display_file_name(&from_encoded).as_deref(),
            Some("Übersicht (2)#1.json")
        );
        assert!(jwks_object_path(&json!({})).unwrap().is_none());
        assert!(jwks_object_path(&json!({ "jwks_flow_path": { "path": "  " } })).is_err());
    }

    #[test]
    fn mcp_platform_identity_is_opt_in_and_public_only() {
        assert!(!super::mcp_flow_like_auth_enabled(&json!({}), true).unwrap());
        let config = json!({"flow_like_auth": true, "auth": {"type": "oauth_bearer"}});
        assert!(super::mcp_flow_like_auth_enabled(&config, true).unwrap());
        assert!(!super::mcp_flow_like_auth_enabled(&config, false).unwrap());
        for config in [
            json!({"flow_like_auth": true}),
            json!({"flow_like_auth": true, "auth": {"type": "bearer_token"}}),
            json!({"flow_like_auth": "true", "auth": {"type": "oauth_bearer"}}),
        ] {
            assert!(super::mcp_flow_like_auth_enabled(&config, true).is_err());
        }
    }

    #[test]
    fn mcp_resource_binding_rejects_other_issuers_hosts_and_paths() {
        let issuer = "https://cognito.example/pool";
        let resource = "https://api.example.com/m/tools";
        let valid = json!({"issuer": issuer, "audience": resource});
        assert!(super::validate_mcp_resource_config(&valid, issuer, resource).is_ok());
        for invalid in [
            json!({"issuer": "https://untrusted.example", "audience": resource}),
            json!({"issuer": issuer}),
            json!({"issuer": issuer, "audience": "web-client-id"}),
            json!({"issuer": issuer, "audience": "https://other.example/m/tools"}),
            json!({"issuer": issuer, "audience": "https://api.example.com/m/other"}),
            json!({"issuer": issuer, "audience": "https://api.example.com/m/tools/"}),
            json!({"issuer": issuer, "audience": "https://api.example.com/m/tools?token=x"}),
        ] {
            assert!(super::validate_mcp_resource_config(&invalid, issuer, resource).is_err());
        }
    }

    #[test]
    fn mcp_trusted_resource_uses_only_the_configured_platform_origin() {
        let mut hub: flow_like::hub::Hub = serde_json::from_str(include_str!(
            "../../../../apps/backend/kubernetes/flow-like.config.example.json"
        ))
        .unwrap();
        hub.domain = "api.example.com".into();
        hub.secure = true;
        hub.authentication.as_mut().unwrap().variant = "openid".into();
        hub.authentication
            .as_mut()
            .unwrap()
            .openid
            .as_mut()
            .unwrap()
            .issuer = Some("https://issuer.example/pool".into());
        let auth = json!({"issuer": "https://issuer.example/pool", "audience": "https://api.example.com/m/tools"});
        assert_eq!(
            super::trusted_mcp_resource_url(&hub, &auth, "/m/tools").unwrap(),
            "https://api.example.com/m/tools"
        );
        hub.secure = false;
        assert!(super::trusted_mcp_resource_url(&hub, &auth, "/m/tools").is_err());
        hub.secure = true;
        for domain in [
            "user:password@api.example.com",
            "api.example.com/path",
            "api.example.com?query",
            "api.example.com#fragment",
            "api.example.com\n",
        ] {
            hub.domain = domain.into();
            assert!(super::trusted_mcp_resource_url(&hub, &auth, "/m/tools").is_err());
        }
    }

    /// The server offers no server-to-client stream, so GET must answer 405 per
    /// the Streamable HTTP transport. A stream here would pin one container per
    /// connected client for the life of the connection on serverless targets.
    #[tokio::test]
    async fn mcp_get_refuses_to_open_a_listening_stream() {
        let mut headers = axum::http::HeaderMap::new();
        headers.insert("accept", "text/event-stream".parse().unwrap());
        let response = super::mcp_handle_get("/m/tools", &headers).await;
        assert_eq!(
            response.status(),
            axum::http::StatusCode::METHOD_NOT_ALLOWED
        );
        assert_eq!(
            response.headers()[axum::http::header::ALLOW],
            "POST, DELETE, OPTIONS"
        );
        assert!(!response.headers().contains_key("mcp-session-id"));

        // A legacy client supplying ?sessionId= gets the same refusal rather than
        // a stream it would wait on forever.
        let response = super::mcp_handle_get("/m/tools", &headers).await;
        assert_eq!(
            response.status(),
            axum::http::StatusCode::METHOD_NOT_ALLOWED
        );

        // The browser inspector is still served to humans opening the URL.
        let mut html = axum::http::HeaderMap::new();
        html.insert("accept", "text/html".parse().unwrap());
        assert_eq!(
            super::mcp_handle_get("/m/tools", &html).await.status(),
            axum::http::StatusCode::OK
        );
    }

    #[test]
    fn mcp_session_identity_includes_each_supported_oauth_client_claim() {
        let headers = axum::http::HeaderMap::new();
        let caller = ProxyCallerContext::default();
        let client = |key: &str, id: &str| {
            let mut claims = json!({"iss": "https://issuer/pool", "sub": "alice"});
            claims[key] = json!(id);
            client_metadata("mcp", &headers, Some(claims), None)
        };
        let expected = super::mcp_session_scope("event", &client("client_id", "claude"), &caller);
        for claim in ["client_id", "azp", "appid"] {
            assert_eq!(
                super::mcp_session_scope("event", &client(claim, "claude"), &caller),
                expected
            );
            assert_ne!(
                super::mcp_session_scope("event", &client(claim, "other"), &caller),
                expected
            );
        }
    }

    #[tokio::test]
    async fn mcp_oauth_discovery_challenge_points_to_public_metadata() {
        let headers = axum::http::HeaderMap::new();
        let resource = "https://api.example.com/m/tools";
        let auth = json!({
            "type": "oauth_bearer", "issuer": "https://cognito.example/pool",
            "required_scopes": ["mcp/invoke"]
        });
        let response = super::mcp_auth_error_response(
            super::ApiError::unauthorized("Missing OAuth bearer token"),
            &headers,
            &auth,
            resource,
        );
        assert_eq!(response.status(), axum::http::StatusCode::UNAUTHORIZED);
        assert_eq!(
            response.headers()["www-authenticate"],
            "Bearer resource_metadata=\"https://api.example.com/m/tools/.well-known/oauth-protected-resource\", scope=\"mcp/invoke\""
        );
        assert!(
            response.headers()["access-control-expose-headers"]
                .to_str()
                .unwrap()
                .contains("WWW-Authenticate")
        );
        let metadata =
            super::mcp_oauth_metadata_response(&headers, &json!({"auth": auth}), resource);
        let bytes = axum::body::to_bytes(metadata.into_body(), 8192)
            .await
            .unwrap();
        let document: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(document["resource"], resource);
        assert_eq!(
            document["authorization_servers"],
            json!(["https://cognito.example/pool"])
        );
        assert_eq!(document["scopes_supported"], json!(["mcp/invoke"]));
    }

    #[test]
    fn mcp_oauth_rejects_missing_scopes_and_distinguishes_token_errors() {
        let auth = json!({"type": "oauth_bearer", "required_scopes": ["mcp/invoke"]});
        assert!(super::verify_oauth_scopes(&auth, &json!({"scope": "openid mcp/invoke"})).is_ok());
        assert!(super::verify_oauth_scopes(&auth, &json!({"scp": ["mcp/invoke"]})).is_ok());
        assert!(super::verify_oauth_scopes(&auth, &json!({"scp": "openid mcp/invoke"})).is_ok());
        assert!(
            super::verify_oauth_scopes(&auth, &json!({"permissions": ["mcp/invoke"]})).is_err()
        );
        let error = super::verify_oauth_scopes(&auth, &json!({"scope": "openid"})).unwrap_err();
        let mut headers = axum::http::HeaderMap::new();
        headers.insert("authorization", "Bearer expired".parse().unwrap());
        let response =
            super::mcp_auth_error_response(error, &headers, &auth, "https://api.example/m/tools");
        assert_eq!(response.status(), axum::http::StatusCode::FORBIDDEN);
        assert!(
            response.headers()["www-authenticate"]
                .to_str()
                .unwrap()
                .contains("error=\"insufficient_scope\"")
        );
        let response = super::mcp_auth_error_response(
            super::ApiError::UNAUTHORIZED,
            &headers,
            &auth,
            "https://api.example/m/tools",
        );
        assert!(
            response.headers()["www-authenticate"]
                .to_str()
                .unwrap()
                .contains("error=\"invalid_token\"")
        );
        let response = super::mcp_auth_error_response(
            super::ApiError::UNAUTHORIZED,
            &headers,
            &json!({"type": "api_key"}),
            "https://api.example/m/tools",
        );
        assert!(!response.headers().contains_key("www-authenticate"));
    }

    #[tokio::test]
    async fn mcp_sessions_isolate_users_clients_and_events_even_with_the_same_id() {
        let event_id = uuid::Uuid::new_v4().to_string();
        let caller = ProxyCallerContext::default();
        let identity =
            json!({"issuer": "https://issuer/pool", "sub": "alice", "client_id": "claude"});
        let alice = super::mcp_session_scope(&event_id, &identity, &caller);
        let bob = super::mcp_session_scope(
            &event_id,
            &json!({"issuer": "https://issuer/pool", "sub": "bob", "client_id": "claude"}),
            &caller,
        );
        let other_client = super::mcp_session_scope(
            &event_id,
            &json!({"issuer": "https://issuer/pool", "sub": "alice", "client_id": "other"}),
            &caller,
        );
        let anonymous = super::mcp_session_scope(&event_id, &json!({}), &caller);
        let other_event = super::mcp_session_scope("other-event", &identity, &caller);
        for scope in [&bob, &other_client, &anonymous, &other_event] {
            assert_ne!(scope, &alice);
        }
        let session_id = "stable~same-client-supplied-session";
        let key = super::mcp_session_key(&alice, session_id);
        let session = super::new_mcp_session(&event_id, "2025-06-18".into(), true);
        super::MCP_SESSIONS
            .lock()
            .await
            .insert(key.clone(), session);
        let mut headers = axum::http::HeaderMap::new();
        headers.insert("mcp-session-id", session_id.parse().unwrap());
        for scope in [&bob, &other_client, &anonymous, &other_event] {
            assert_eq!(
                super::mcp_handle_delete("", &headers, scope).await.status(),
                axum::http::StatusCode::NOT_FOUND
            );
        }
        // Initializing under another identity with the same client-supplied id
        // lands in a separate entry rather than adopting Alice's.
        let (_, bob_id) = super::handle_mcp_initialize(
            &event_id,
            "stable",
            &json!({
                "jsonrpc": "2.0", "id": 1, "method": "initialize",
                "params": {"protocolVersion": "2025-06-18"}
            }),
            Some(session_id.into()),
            &bob,
        )
        .await;
        assert_eq!(bob_id, session_id);
        let bob_key = super::mcp_session_key(&bob, session_id);
        assert_ne!(bob_key, key);
        assert!(super::MCP_SESSIONS.lock().await.contains_key(&key));
        assert_eq!(
            super::mcp_handle_delete("", &headers, &alice)
                .await
                .status(),
            axum::http::StatusCode::NO_CONTENT
        );
        assert_eq!(
            super::mcp_handle_delete("", &headers, &bob).await.status(),
            axum::http::StatusCode::NO_CONTENT
        );
    }

    #[test]
    fn member_mcp_operations_preserve_results_and_surface_protocol_errors() {
        let result = json!({"content": [{"type": "text", "text": "[]"}], "isError": false});
        assert_eq!(
            super::member_mcp_result(Some(json!({"jsonrpc": "2.0", "id": 1, "result": result})))
                .unwrap(),
            result
        );
        let failure = json!({"content": [{"type": "text", "text": "failed"}], "isError": true});
        assert_eq!(
            super::member_mcp_result(Some(json!({"result": failure}))).unwrap(),
            failure
        );
        let error = super::member_mcp_result(Some(json!({"error": {
            "code": -32602, "message": "Unknown tool: private_function"
        }})))
        .unwrap_err();
        assert_eq!(error.status(), axum::http::StatusCode::BAD_REQUEST);
        assert_eq!(
            error.public_message(),
            Some("Unknown tool: private_function")
        );
        assert!(super::member_mcp_result(None).is_err());
    }

    /// A call from `app-a` through the connection proxy, as `remote_proxy` builds it.
    fn connection(sub: Option<&str>, technical_user_id: Option<&str>) -> ProxyCallerContext {
        let app = super::ConnectedAppUser {
            bot: None,
            sub: sub.map(str::to_owned),
            origin_app_id: "app-a".to_string(),
            target_app_id: "app-b".to_string(),
            app_chain: vec!["app-a".to_string()],
            technical_user_id: technical_user_id.map(str::to_owned),
            run_id: Some("run-a".to_string()),
            correlation: None,
        };
        let context = super::UserExecutionContext::connected_app("app-a", Default::default())
            .with_on_behalf_of(app.sub.clone());
        ProxyCallerContext::through_connection(&app, context)
    }

    #[test]
    fn only_first_party_callers_get_chat_events_on_an_mcp_result() {
        assert!(!ProxyCallerContext::default().chat_events);
        assert!(!connection(Some("ada"), None).chat_events);
        assert!(
            !ProxyCallerContext::signed_in("ada", super::UserExecutionContext::new("ada"))
                .chat_events
        );
    }

    fn executor_params(sub: &str) -> super::ExecutionJwtParams {
        super::ExecutionJwtParams {
            user_id: sub.to_string(),
            technical_user_id: None,
            run_id: "run-b".to_string(),
            app_id: "app-b".to_string(),
            board_id: "board-b".to_string(),
            event_id: Some("event-b".to_string()),
            app_chain: Some(vec!["app-a".to_string()]),
            correlation: None,
            callback_url: "http://localhost:8080".to_string(),
            token_type: super::TokenType::Executor,
            ttl_seconds: Some(60),
            shadow: None,
        }
    }

    /// Who an inbound run acts as. A Flow-Like person who called (a verified Flow-Like
    /// login, the person an app connection passed through) runs as themselves and never
    /// borrows the sink's run-as user, grants or profile. Every other caller runs as the
    /// event's run-as user, or under a placeholder without one, and is signed unattended.
    #[test]
    fn inbound_runs_act_as_the_person_who_called_else_as_the_event() {
        use super::{DispatchTrigger, UserExecutionContext};
        crate::backend_jwt::init_for_tests();
        let person = Some("person");
        let signed_in =
            ProxyCallerContext::signed_in("person", UserExecutionContext::new("person"));
        let (creator, key) = (Some("creator"), Some("key-a"));
        let visitor = Some("frontend:event-a:run-run-a");
        let unattended = Some("run:run-a");
        let public = ProxyCallerContext::default();
        for (case, caller, acts_for) in [
            ("Flow-Like login", signed_in, person),
            ("person via connection", connection(person, None), person),
            ("key via connection", connection(creator, key), None),
            ("visitor via connection", connection(visitor, None), None),
            (
                "unattended run via connection",
                connection(unattended, None),
                None,
            ),
            ("nobody via connection", connection(None, None), None),
            ("anonymous public call", public, None),
        ] {
            let trigger = match acts_for {
                Some(_) => DispatchTrigger::User,
                None => DispatchTrigger::System,
            };
            let actor = acts_for.unwrap_or("run-as").to_string();
            assert_eq!(caller.uses_sink_credentials(), acts_for.is_none(), "{case}");
            let sink_use = match acts_for {
                Some(_) => super::SinkUse::Person,
                None => super::SinkUse::RunAs,
            };
            assert_eq!(caller.sink_use(), sink_use, "{case}");
            assert_eq!(caller.dispatch_trigger(), trigger, "{case}");
            assert_eq!(
                caller.execution_identity(Some("run-as".to_string()), "sink:sink-1".to_string()),
                (Some(actor.clone()), actor.clone(), None),
                "{case}"
            );
            let token = caller.sign_executor_jwt(executor_params(&actor)).unwrap();
            let claims = crate::execution::verify_execution_jwt(&token).unwrap();
            assert_eq!(claims.unattended, acts_for.is_none(), "{case}");
        }
        assert_eq!(
            ProxyCallerContext::default().execution_identity(None, "inbound:event".to_string()),
            (None, "inbound:event".to_string(), None)
        );
    }

    #[test]
    fn member_operations_run_as_the_member_with_their_key_and_profile() {
        let caller = ProxyCallerContext {
            member: Some(super::MemberExecutionIdentity {
                user_id: "member".to_string(),
                technical_user_id: Some("api-key".to_string()),
                profile_id: Some("selected-profile".to_string()),
            }),
            ..Default::default()
        };
        assert!(!caller.uses_sink_credentials());
        assert_eq!(caller.dispatch_trigger(), super::DispatchTrigger::User);
        assert_eq!(
            caller.execution_identity(Some("run-as".to_string()), "sink:sink-1".to_string()),
            (
                Some("member".to_string()),
                "member".to_string(),
                Some("api-key".to_string())
            )
        );
    }

    /// A call through a connection stays in the calling run's case and tells the run which
    /// app called on whose behalf; the person it passed through runs with their default
    /// profile and no API key.
    #[test]
    fn connection_calls_stay_in_the_callers_case() {
        let caller = connection(Some("person"), None);
        assert_eq!(caller.app_chain, Some(vec!["app-a".to_string()]));
        assert_eq!(caller.parent_run_id.as_deref(), Some("run-a"));
        let context = caller.user_context.as_ref().unwrap();
        assert!(context.is_connected_app());
        assert_eq!(context.origin_app_id(), Some("app-a"));
        assert_eq!(context.on_behalf_of(), Some("person"));
        let member = caller.member.as_ref().unwrap();
        assert_eq!(member.user_id, "person");
        assert_eq!(member.technical_user_id, None);
        assert_eq!(member.profile_id, None);
    }

    fn sink(active: bool, released: bool, grants: bool) -> super::event_sink::Model {
        let now = chrono::Utc::now().fixed_offset();
        super::event_sink::Model {
            id: "sink-b".into(),
            event_id: "event-b".into(),
            app_id: "app-b".into(),
            sink_type: "rest".into(),
            active,
            path: None,
            auth_token: None,
            webhook_secret: None,
            cron_expression: None,
            cron_timezone: None,
            pat_encrypted: None,
            oauth_tokens_encrypted: grants.then(|| "saved-grants".into()),
            profile_json: None,
            created_at: now,
            updated_at: now,
            method: None,
            run_as_user_id: (!released).then(|| "run-as".into()),
            run_as_released_at: released.then_some(now),
            paused_reason: None,
        }
    }

    /// A person's call borrows from the event's sink only the OAuth sign-ins saved with it,
    /// and a release's pause does not stop it; a sink a person switched off does. Any other
    /// call runs as the sink's user, borrows its grants and profile, and any pause stops it.
    #[test]
    fn a_persons_call_survives_a_release_and_borrows_only_saved_sign_ins() {
        let person = connection(Some("person"), None);
        let nobody = ProxyCallerContext::default();
        for (case, sink, person_admitted, run_as_admitted) in [
            ("on", sink(true, false, false), true, true),
            ("paused by a release", sink(false, true, false), true, false),
            ("switched off", sink(false, false, false), false, false),
        ] {
            assert_eq!(
                person.sink_use().admits(&sink),
                person_admitted,
                "person: {case}"
            );
            assert_eq!(
                nobody.sink_use().admits(&sink),
                run_as_admitted,
                "run as: {case}"
            );
        }
        let person = person.sink_use();
        let nobody = nobody.sink_use();
        assert!(person.borrows_from(&sink(true, false, true)));
        assert!(!person.borrows_from(&sink(true, false, false)));
        assert!(nobody.borrows_from(&sink(true, false, false)));
        let legacy = super::event_sink::Model {
            run_as_user_id: None,
            pat_encrypted: Some("legacy-pat".into()),
            ..sink(true, false, true)
        };
        assert!(
            !person.borrows_from(&legacy),
            "a legacy sink's grants belong to nobody the hub resolves them for"
        );
        assert!(nobody.takes_saved_grants(&legacy));
    }

    /// A run that borrows from the sink fixes the draft it runs after the run-as check and
    /// before it takes the sink's grants and profile, and dispatches exactly that draft: a run
    /// as the sink's user always, a person's run when the event saved sign-ins. A person's run
    /// never takes the sink's saved profile.
    #[test]
    fn a_run_as_the_sink_pins_its_draft_before_it_uses_the_sink() {
        dispatches_in_order(&[
            "!caller.sink_use().admits(sink)",
            "resolve_sink_run_as(state, sink)",
            "Some(sink) if caller.borrows_from_sink(&sink) => {",
            "pin_fire_for(state, sink, target, caller.sink_use()).await?",
            "_ => (None, None),",
            "run_oauth_tokens(state, sink.as_mut(), caller.sink_use(), None)",
            "(None, Some(member), _) => {",
            "(None, None, Some(sink)) => {",
            "sink_dispatch_profile(",
            "insert_run_with_caller_apps(",
        ]);
        let body = dispatch_event_stream_body();
        assert!(body.contains("        board_etag,\n"));
        assert!(!body.contains("board_etag: None"));
    }

    /// A run that borrowed from the sink reads it once more after it took the grants and
    /// profile, right before the run is recorded and dispatched, so a sink switched off or
    /// rebound while the grants were refreshed stops it, for a pinned version too. A person's
    /// run whose saved sign-ins were withheld is checked against the sink as the pause left it.
    #[test]
    fn a_run_that_borrowed_from_the_sink_reads_it_once_more_before_it_starts() {
        dispatches_in_order(&[
            "run_oauth_tokens(state, sink.as_mut(), caller.sink_use(), None)",
            "sink_dispatch_profile(",
            "if let Some(sink) = &sink {",
            "recheck_fire_for(state, sink, caller.sink_use()).await?;",
            "insert_run_with_caller_apps(",
            "dispatch_streaming(request)",
            "dispatch_http_sse(request)",
        ]);
        assert_eq!(
            dispatch_event_stream_body()
                .matches("recheck_fire_for(")
                .count(),
            1
        );
    }

    /// A sign-in saved with the event that must be connected again answers every caller 409
    /// `OAUTH_RECONNECT_REQUIRED`. A public call without a login learns only that the event's
    /// owner must reconnect a service, never which provider. A Flow-Like login, a member
    /// operation and every call through an app connection still learn which.
    #[test]
    fn only_an_anonymous_public_call_is_kept_from_which_saved_sign_in_failed() {
        use crate::routes::sink::trigger::{OAUTH_RECONNECT_REQUIRED, saved_grant_failure};
        let member = ProxyCallerContext {
            member: Some(super::MemberExecutionIdentity {
                user_id: "member".to_string(),
                technical_user_id: Some("api-key".to_string()),
                profile_id: None,
            }),
            ..Default::default()
        };
        let login = ProxyCallerContext::signed_in("ada", super::UserExecutionContext::new("ada"));
        let person = connection(Some("person"), None);
        let key = connection(Some("creator"), Some("key-a"));
        for (case, caller, anonymous) in [
            ("anonymous public call", ProxyCallerContext::default(), true),
            ("Flow-Like login", login, false),
            ("member operation", member, false),
            ("person via connection", person, false),
            ("key via connection", key, false),
            ("nobody via connection", connection(None, None), false),
        ] {
            assert_eq!(caller.anonymous(), anonymous, "{case}");
            let reconnect = "Reconnect OAuth provider 'google' before running this workflow";
            let refused = saved_grant_failure(super::ApiError::unauthorized(reconnect));
            let told = super::sign_in_failure(caller.anonymous(), refused);
            assert_eq!(told.public_code(), OAUTH_RECONNECT_REQUIRED, "{case}");
            assert_eq!(told.status(), axum::http::StatusCode::CONFLICT, "{case}");
            let message = told.public_message().unwrap_or_default();
            assert_eq!(message.contains("google"), !anonymous, "{case}: {message}");
        }
        let body = dispatch_event_stream_body();
        let tokens = &body[body.find("let oauth_tokens = run_oauth_tokens(").unwrap()..];
        let tokens = &tokens[..tokens.find(';').unwrap()];
        assert!(
            tokens.contains(".map_err(|error| sign_in_failure(caller.anonymous(), error))"),
            "{tokens}"
        );
    }

    /// The body of `dispatch_event_stream` in this file.
    fn dispatch_event_stream_body() -> &'static str {
        let body = include_str!("inbound.rs")
            .split_once("\nasync fn dispatch_event_stream(")
            .expect("dispatch_event_stream exists")
            .1;
        body.split_once("\n}\n").map_or(body, |(body, _)| body)
    }

    fn dispatches_in_order(steps: &[&str]) {
        let body = dispatch_event_stream_body();
        let mut from = 0;
        for step in steps {
            let found = body[from..].find(step).unwrap_or_else(|| {
                panic!("dispatch_event_stream calls {step} after the steps before it")
            });
            from += found + step.len();
        }
    }

    #[test]
    fn mcp_tool_schema_excludes_framework_pins_with_or_without_arguments() {
        let mut node = super::Node::new("list_notes", "List Notes", "List notes", "Tests");
        node.add_output_pin(
            "exec_out",
            "Exec",
            "Execute",
            super::VariableType::Execution,
        );
        node.add_output_pin(
            "payload",
            "Payload",
            "Request payload",
            super::VariableType::Struct,
        );
        node.add_output_pin("_client", "Client", "Client", super::VariableType::Struct);
        let refs = super::HashMap::new();

        let metadata = super::tool_metadata(&node, &refs);
        let (schema, aliases) = (metadata.schema, metadata.argument_aliases);
        assert_eq!(schema["type"], json!("object"));
        assert_eq!(schema["properties"], json!({}));
        assert!(schema.get("required").is_none());
        assert!(aliases.is_empty());

        node.add_output_pin(
            "note_limit",
            "Limit",
            "Maximum notes",
            super::VariableType::Integer,
        );
        let metadata = super::tool_metadata(&node, &refs);
        let (schema, aliases) = (metadata.schema, metadata.argument_aliases);
        assert_eq!(
            schema["properties"],
            json!({"limit": {"type": "integer", "description": "Maximum notes"}})
        );
        assert_eq!(schema["required"], json!(["limit"]));
        assert_eq!(aliases.get("limit").map(String::as_str), Some("note_limit"));
        assert!(!aliases.contains_key("payload"));
        assert!(!aliases.contains_key("_client"));
    }

    #[test]
    fn mcp_tool_schema_requires_non_optional_pins_and_defaults_optional_ones() {
        let mut node = super::Node::new("search_notes", "Search Notes", "Search", "Tests");
        node.add_output_pin(
            "query",
            "Query",
            "Search query",
            super::VariableType::String,
        );
        node.add_output_pin(
            "note_limit",
            "Limit",
            "Maximum notes",
            super::VariableType::Integer,
        )
        .set_options(PinOptions::new().set_optional(true).build())
        .set_default_value(Some(json!(20)));
        let refs = super::HashMap::new();

        let schema = super::tool_metadata(&node, &refs).schema;
        assert_eq!(schema["required"], json!(["query"]));
        assert_eq!(
            schema["properties"]["limit"],
            json!({"type": "integer", "description": "Maximum notes", "default": 20})
        );
        assert!(schema["properties"]["query"].get("default").is_none());
    }

    #[test]
    fn mcp_tool_schema_omits_required_when_every_pin_is_optional() {
        let mut node = super::Node::new("search_notes", "Search Notes", "Search", "Tests");
        node.add_output_pin(
            "query",
            "Query",
            "Search query",
            super::VariableType::String,
        )
        .set_options(PinOptions::new().set_optional(true).build());
        node.add_output_pin(
            "cursor",
            "Cursor",
            "Page cursor",
            super::VariableType::String,
        )
        .set_options(PinOptions::new().set_optional(true).build())
        .set_default_value(Some(json!(null)));
        let refs = super::HashMap::new();

        let metadata = super::tool_metadata(&node, &refs);
        let schema = metadata.schema;
        assert!(schema.get("required").is_none());
        assert_eq!(schema["properties"]["query"]["default"], json!(""));
        assert_eq!(schema["properties"]["cursor"]["default"], json!(""));
        assert!(metadata.unfillable_arguments.is_empty());
    }

    fn get_template_tool() -> super::McpToolEntry {
        let mut node = super::Node::new("events_generic", "Get Template", "Get", "Tests");
        node.add_output_pin(
            "template",
            "Template",
            "Template name",
            super::VariableType::String,
        );
        node.add_output_pin(
            "doc_format",
            "Format",
            "Output format",
            super::VariableType::String,
        )
        .set_default_value(Some(json!("pdf")));
        node.add_output_pin("note", "Note", "Free text", super::VariableType::String)
            .set_options(PinOptions::new().set_optional(true).build());
        let metadata = super::tool_metadata(&node, &super::HashMap::new());
        super::McpToolEntry {
            name: metadata.name,
            description: metadata.description,
            schema: metadata.schema,
            node_id: "node".to_string(),
            argument_aliases: metadata.argument_aliases,
            unfillable_arguments: metadata.unfillable_arguments,
        }
    }

    #[test]
    fn only_required_pins_without_a_stored_default_are_unfillable() {
        let tool = get_template_tool();
        assert_eq!(tool.schema["required"], json!(["format", "template"]));
        assert_eq!(
            tool.unfillable_arguments,
            vec![super::UnfillableArgument {
                public_name: "template".to_string(),
                pin_name: "template".to_string(),
            }]
        );
    }

    #[test]
    fn a_tool_call_without_an_unfillable_argument_is_refused_by_name() {
        let tool = get_template_tool();
        for arguments in [json!({}), json!({"name": "invoice"}), json!(null)] {
            let normalized = super::normalize_tool_arguments(&arguments, &tool);
            assert_eq!(
                super::missing_tool_arguments(&normalized, &tool),
                vec!["template".to_string()],
                "{arguments}"
            );
        }
        assert_eq!(
            super::missing_tool_arguments_text("get_template", &["template".to_string()]),
            "Missing required argument for get_template: template. Call it again with every argument its inputSchema lists under required."
        );
    }

    #[test]
    fn a_tool_call_passes_when_the_event_would_match_the_argument() {
        let tool = get_template_tool();
        for arguments in [
            json!({"template": "invoice"}),
            json!({"Template": "invoice"}),
            json!({"TEMPLATE": "invoice"}),
            json!({"tem_plate": "invoice"}),
            json!({"template": null}),
        ] {
            let normalized = super::normalize_tool_arguments(&arguments, &tool);
            assert!(
                super::missing_tool_arguments(&normalized, &tool).is_empty(),
                "{arguments}"
            );
        }
    }

    #[test]
    fn inbound_base_path_encodes_the_route_key() {
        assert_eq!(inbound_base_path("event/id alias"), "/r/event%2Fid%20alias");
    }

    /// Public `/r` and `/m` traffic dispatches with the default caller. Giving
    /// that a user context would hand every anonymous internet caller a role,
    /// so permission gates inside the board would start passing.
    #[test]
    fn public_inbound_traffic_carries_no_principal() {
        let caller = ProxyCallerContext::default();

        assert!(caller.user_context.is_none());
        assert!(caller.app_chain.is_none());
        assert!(caller.parent_run_id.is_none());
    }

    #[test]
    fn oauth_auth_kind_accepts_legacy_serialization() {
        assert_eq!(canonical_auth_kind("oauth_bearer"), "oauth_bearer");
        assert_eq!(canonical_auth_kind("o_auth_bearer"), "oauth_bearer");
    }

    #[test]
    fn oauth_jwk_filter_rejects_mismatched_or_symmetric_algorithms() {
        let rsa_jwk: Jwk = serde_json::from_value(json!({
            "kty": "RSA",
            "kid": "rsa",
            "use": "sig",
            "alg": "RS256",
            "n": "sXch",
            "e": "AQAB"
        }))
        .unwrap();
        let hmac_jwk: Jwk = serde_json::from_value(json!({
            "kty": "oct",
            "kid": "hmac",
            "alg": "HS256",
            "k": "YWJjZGVmZ2hpamtsbW5vcA"
        }))
        .unwrap();

        assert!(jwk_matches_oauth_header(&rsa_jwk, Algorithm::RS256));
        assert!(!jwk_matches_oauth_header(&rsa_jwk, Algorithm::ES256));
        assert!(!is_asymmetric_jwt_algorithm(Algorithm::HS256));
        assert!(!jwk_matches_oauth_header(&hmac_jwk, Algorithm::HS256));
    }

    #[test]
    fn openapi_spec_server_points_to_current_inbound_route() {
        let spec = json!({
            "openapi": "3.1.0",
            "info": {"title": "Test", "version": "1.0.0"},
            "paths": {"/hi": {"get": {}}}
        });

        let spec = with_inbound_openapi_server(spec, "public-alias");

        assert_eq!(spec["servers"][0]["url"], json!("/r/public-alias"));
        assert_eq!(spec["paths"]["/hi"], json!({"get": {}}));
    }

    #[test]
    fn rest_query_params_fill_named_args_without_overwriting_body_or_internal_args() {
        let query = parse_query_single(
            "name=from-query&limit=10&payload=ignored&body=ignored&encoded=hello+world&__variant=canary",
        );
        let body = json!({
            "name": "from-body",
            "active": true
        });

        let args = rest_args_from_body_and_query(&body, &query);

        assert_eq!(args.get("name").cloned(), Some(json!("from-body")));
        assert_eq!(args.get("limit").cloned(), Some(json!("10")));
        assert_eq!(args.get("active").cloned(), Some(json!(true)));
        assert_eq!(args.get("encoded").cloned(), Some(json!("hello world")));
        assert!(!args.contains_key("payload"));
        assert!(!args.contains_key("body"));
        // The variant pin routes the request; it must never leak into flow args.
        assert!(!args.contains_key("__variant"));
    }

    #[test]
    fn mcp_resource_url_uses_http_for_localhost_without_forwarded_proto() {
        let mut headers = axum::http::HeaderMap::new();
        headers.insert(
            axum::http::header::HOST,
            axum::http::HeaderValue::from_static("localhost:8080"),
        );

        assert_eq!(
            mcp_resource_url(&headers, "/m/mcp-event"),
            "http://localhost:8080/m/mcp-event"
        );
        assert_eq!(
            mcp_resource_url(&headers, "/api/v1/apps/target/events/mcp-event/mcp"),
            "http://localhost:8080/api/v1/apps/target/events/mcp-event/mcp"
        );
    }

    #[test]
    fn proxy_registration_auth_replaces_only_the_api_authorization_for_auth_checks() {
        let mut headers = axum::http::HeaderMap::new();
        headers.insert(
            axum::http::header::AUTHORIZATION,
            axum::http::HeaderValue::from_static("Bearer app-connection-token"),
        );
        headers.insert(
            crate::middleware::jwt::FORWARDED_AUTHORIZATION_HEADER,
            axum::http::HeaderValue::from_static("Bearer app-connection-token"),
        );
        headers.insert(
            PROXY_EVENT_AUTHORIZATION_HEADER,
            axum::http::HeaderValue::from_static("Bearer registration-token"),
        );

        let auth_headers = registration_auth_headers(&headers, false);

        assert!(!auth_headers.contains_key(crate::middleware::jwt::FORWARDED_AUTHORIZATION_HEADER));

        assert_eq!(
            auth_headers
                .get(axum::http::header::AUTHORIZATION)
                .and_then(|value| value.to_str().ok()),
            Some("Bearer registration-token")
        );
        assert!(!auth_headers.contains_key(PROXY_EVENT_AUTHORIZATION_HEADER));
        assert_eq!(
            headers
                .get(axum::http::header::AUTHORIZATION)
                .and_then(|value| value.to_str().ok()),
            Some("Bearer app-connection-token")
        );
    }

    #[test]
    fn public_registration_auth_ignores_the_proxy_only_header() {
        let mut headers = axum::http::HeaderMap::new();
        headers.insert(
            axum::http::header::AUTHORIZATION,
            axum::http::HeaderValue::from_static("Bearer public-token"),
        );
        headers.insert(
            PROXY_EVENT_AUTHORIZATION_HEADER,
            axum::http::HeaderValue::from_static("Bearer proxy-token"),
        );

        let auth_headers = registration_auth_headers(&headers, true);

        assert_eq!(
            auth_headers
                .get(axum::http::header::AUTHORIZATION)
                .and_then(|value| value.to_str().ok()),
            Some("Bearer public-token")
        );
    }

    #[test]
    fn proxy_without_registration_authorization_does_not_forward_connection_bearer() {
        let mut headers = axum::http::HeaderMap::new();
        headers.insert(
            axum::http::header::AUTHORIZATION,
            axum::http::HeaderValue::from_static("Bearer app-connection-token"),
        );

        let auth_headers = registration_auth_headers(&headers, false);

        assert!(!auth_headers.contains_key(axum::http::header::AUTHORIZATION));
        assert!(!auth_headers.contains_key(PROXY_EVENT_AUTHORIZATION_HEADER));
    }

    #[test]
    fn registration_oauth_and_proxy_identity_have_separate_client_metadata() {
        let client = client_metadata(
            "rest",
            &axum::http::HeaderMap::new(),
            Some(json!({
                "sub": "registered-user",
                "iss": "https://issuer.example"
            })),
            Some(json!({
                "via": "app_connection",
                "origin_app_id": "source-app"
            })),
        );

        assert_eq!(client["sub"], json!("registered-user"));
        assert_eq!(client["auth"]["type"], json!("oauth_bearer"));
        assert_eq!(client["proxy"]["via"], json!("app_connection"));
        assert_eq!(client["proxy"]["origin_app_id"], json!("source-app"));
    }

    #[tokio::test]
    async fn missing_mcp_board_is_a_server_error_not_a_session_ending_404() {
        let missing = flow_like::flow::board::Board::load_proto(
            std::sync::Arc::new(flow_like_storage::object_store::memory::InMemory::new()),
            &flow_like_storage::object_store::path::Path::from("apps/app"),
            "gone",
            None,
        )
        .await
        .unwrap_err();

        let error = super::mcp_board_load_error(missing);
        assert_eq!(
            error.status(),
            axum::http::StatusCode::INTERNAL_SERVER_ERROR
        );
        assert_eq!(error.public_message(), None);
    }
}
