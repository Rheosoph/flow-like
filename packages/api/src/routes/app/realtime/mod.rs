//! A widget can use only a resource bound to its published bundle in the current app.
//! Provider grants can wake the host. Replay and publication always require fresh membership.
mod channels;
pub mod policy;
mod rooms;

use crate::{
    backend_jwt::{self, TokenType},
    ensure_fresh_permission,
    error::ApiError,
    execution::{live_run::live_run, state::RunVariant},
    middleware::jwt::{AppUser, ExecutorUse, ExecutorUser},
    permission::role_permission::RolePermissions,
    routes::{
        realtime::issue_realtime_grant,
        registry::{
            widget_asset::authorize_widget_version,
            widget_policy::{WidgetTarget, load_stored_widget},
        },
    },
    state::AppState,
};
use axum::{
    Extension, Json, Router,
    extract::{DefaultBodyLimit, Path, State},
    http::header,
    response::{IntoResponse, Response},
    routing::{get, post},
};
use flow_like_types::create_id;
use policy::{Audience, Kind, Resource, digest};
use sea_orm::{ConnectionTrait, Statement};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use utoipa::ToSchema;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/policy", get(policy::get_policy).put(policy::put_policy))
        .route("/channels/subscribe", post(subscribe))
        .route("/channels/poll", post(poll))
        .route("/channels/publish", post(widget_publish))
        .route("/rooms/join", post(join))
        .layer(DefaultBodyLimit::max(64 * 1024))
}

fn viewer(user: &AppUser) -> Result<&str, ApiError> {
    match user {
        AppUser::OpenID(account) => Ok(&account.sub),
        _ => Err(ApiError::FORBIDDEN),
    }
}

fn no_store(body: impl Serialize) -> Response {
    ([(header::CACHE_CONTROL, "private, no-store")], Json(body)).into_response()
}

const CHANNEL_PROFILE: &str = "flow-like-app-channel+jwt";

#[derive(Clone, Debug, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
#[schema(as = AppRealtimeWidget)]
pub struct Widget {
    package_id: String,
    package_version: String,
    widget_id: String,
    bundle_hash: String,
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct AppSubscription {
    account_id: String,
    name: String,
    widget: Widget,
    #[serde(default)]
    publish: bool,
    #[serde(default)]
    http: bool,
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct AppRoomJoin {
    account_id: String,
    name: String,
    widget: Widget,
    fingerprint: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ChannelClaims {
    typ: TokenType,
    iss: String,
    aud: String,
    sub: String,
    app: String,
    widget: Widget,
    name: String,
    channel: String,
    publish: bool,
    jti: String,
    iat: i64,
    nbf: i64,
    exp: i64,
}

impl ChannelClaims {
    fn new(app: String, request: AppSubscription, channel: String) -> Self {
        let typ = TokenType::AppChannel;
        let time = backend_jwt::make_time_claims(typ, None);
        Self {
            typ,
            iss: backend_jwt::issuer().into(),
            aud: typ.audience().into(),
            sub: request.account_id,
            app,
            widget: request.widget,
            name: request.name,
            channel,
            publish: request.publish,
            jti: create_id(),
            iat: time.iat,
            nbf: time.nbf,
            exp: time.exp,
        }
    }

    fn verify(token: &str, app: &str, sub: &str, write: bool) -> Result<Self, ApiError> {
        let claims: Self = backend_jwt::verify_typed(token, TokenType::AppChannel, CHANNEL_PROFILE)
            .map_err(|_| ApiError::FORBIDDEN)?;
        if claims.typ != TokenType::AppChannel
            || claims.app != app
            || claims.sub != sub
            || (write && !claims.publish)
        {
            return Err(ApiError::FORBIDDEN);
        }
        Ok(claims)
    }
}

struct Access {
    resource: Resource,
    scope: String,
}

async fn access(
    state: &AppState,
    user: &AppUser,
    app: &str,
    sub: &str,
    name: &str,
    widget: &Widget,
    kind: Kind,
    publishing: bool,
) -> Result<Access, ApiError> {
    if viewer(user)? != sub {
        return Err(ApiError::FORBIDDEN);
    }
    let member = ensure_fresh_permission!(user, app, state, RolePermissions::ExecuteEvents);
    let policy = policy::load(&state.db, app).await?;
    let resource = policy.find(kind, name)?;
    resource.admit(widget, sub, &member.role.id, publishing)?;
    // Registry preview access alone must never open a channel or room in a project.
    let pin = crate::package_license::usable_pin(&state.db, app, &widget.package_id)
        .await?
        .ok_or(ApiError::FORBIDDEN)?;
    if !crate::package_license::pin_covers_widget_version(&state.db, &pin, &widget.package_version)
        .await?
    {
        return Err(ApiError::FORBIDDEN);
    }
    Ok(Access {
        resource: resource.clone(),
        scope: resource.scope(&state.encryption_key, app, &policy.revision, sub),
    })
}

/// Check the registry at issuance and renewal. Page JSON cannot grant a capability.
async fn check_bundle(
    state: &AppState,
    user: &AppUser,
    app: &str,
    widget: &Widget,
    kind: Kind,
    publish: bool,
) -> Result<(), ApiError> {
    let target = WidgetTarget {
        package_id: &widget.package_id,
        version: &widget.package_version,
        widget_id: &widget.widget_id,
    };
    let version =
        authorize_widget_version(state, user, target.package_id, target.version, Some(app)).await?;
    let stored = load_stored_widget(state, target).await?;
    if version.bundle_hash != widget.bundle_hash || stored.bundle_hash != widget.bundle_hash {
        return Err(ApiError::FORBIDDEN);
    }
    let caps = stored
        .contract
        .map_err(|_| ApiError::FORBIDDEN)?
        .capabilities
        .unwrap_or_default();
    if match kind {
        Kind::Channel => {
            caps.realtime != Some(true) || (publish && caps.realtime_publish != Some(true))
        }
        Kind::Room => caps.realtime_peers != Some(true),
    } {
        return Err(ApiError::FORBIDDEN);
    }
    Ok(())
}

async fn channel_access(
    state: &AppState,
    user: &AppUser,
    app: &str,
    token: &str,
    write: bool,
) -> Result<Access, ApiError> {
    let claims = ChannelClaims::verify(token, app, viewer(user)?, write)?;
    let access = access(
        state,
        user,
        app,
        &claims.sub,
        &claims.name,
        &claims.widget,
        Kind::Channel,
        claims.publish,
    )
    .await?;
    if access.scope != claims.channel {
        return Err(ApiError::FORBIDDEN);
    }
    Ok(access)
}

/// Keep one row per publisher or grant recipient, independent of the number of resources.
async fn charge(
    state: &AppState,
    app: &str,
    purpose: &str,
    actor: &str,
    units: i64,
    limit: i64,
) -> Result<(), ApiError> {
    let scope = digest(&state.encryption_key, &["usage", app, purpose, actor]);
    let minute = chrono::Utc::now().timestamp().div_euclid(60);
    record_usage(&state.db, app, &scope, minute, units, limit).await
}

async fn record_usage(
    db: &impl ConnectionTrait,
    app: &str,
    scope: &str,
    minute: i64,
    units: i64,
    limit: i64,
) -> Result<(), ApiError> {
    if units <= 0 || units > limit {
        return Err(ApiError::too_many_requests(
            "Realtime request exceeds the app limit",
        ));
    }
    let result = db.execute_raw(Statement::from_sql_and_values(db.get_database_backend(),
        r#"INSERT INTO "AppRealtimeUsage" ("appId","scope","minute","units") VALUES ($1,$2,$3,$4)
           ON CONFLICT ("appId","scope") DO UPDATE SET "minute"=$3,
             "units"=CASE WHEN "AppRealtimeUsage"."minute"=$3 THEN "AppRealtimeUsage"."units"+$4 ELSE $4 END
           WHERE "AppRealtimeUsage"."minute"<$3 OR ("AppRealtimeUsage"."minute"=$3 AND "AppRealtimeUsage"."units"+$4 <= $5)"#,
        [app.into(),scope.into(),minute.into(),units.into(),limit.into()])).await?;
    if result.rows_affected() != 1 {
        return Err(ApiError::too_many_requests(
            "Realtime limit reached. Try again next minute",
        ));
    }
    Ok(())
}

#[utoipa::path(post, operation_id="subscribe_app_channel", path="/apps/{app_id}/realtime/channels/subscribe", tag="realtime",
    params(("app_id" = String, Path)), security(("bearer_auth" = [])), request_body=AppSubscription,
    responses((status=200,description="Host-only channel and receive-only wakeup grants",body=Object)))]
pub async fn subscribe(
    State(state): State<AppState>,
    Extension(user): Extension<AppUser>,
    Path(app): Path<String>,
    Json(req): Json<AppSubscription>,
) -> Result<Response, ApiError> {
    let access = access(
        &state,
        &user,
        &app,
        &req.account_id,
        &req.name,
        &req.widget,
        Kind::Channel,
        req.publish,
    )
    .await?;
    charge(&state, &app, "grant", &req.account_id, 1, 60).await?;
    check_bundle(&state, &user, &app, &req.widget, Kind::Channel, req.publish).await?;
    let http = req.http;
    let claims = ChannelClaims::new(app, req, access.scope);
    let grant = backend_jwt::sign_typed(&claims, CHANNEL_PROFILE)
        .map_err(|_| ApiError::service_unavailable("Channel signing is unavailable"))?;
    let (_, Json(connection)) =
        issue_realtime_grant(state.channels.transport(), http, |prefer_http| {
            state
                .channels
                .connect_app_channel(&claims.channel, &claims.sub, prefer_http)
        })
        .await?;
    Ok(no_store(
        json!({"grant":grant,"channel":claims.channel,"expiresAt":claims.exp,
        "serverTime":chrono::Utc::now().timestamp(),"connection":connection}),
    ))
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct AppChannelPoll {
    grant: String,
    after: Option<String>,
}

#[utoipa::path(post, operation_id="poll_app_channel", path="/apps/{app_id}/realtime/channels/poll", tag="realtime",
    params(("app_id" = String, Path)), security(("bearer_auth" = [])), request_body=AppChannelPoll,
    responses((status=200, description="Messages for the current member after the supplied cursor",body=Object)))]
pub async fn poll(
    State(state): State<AppState>,
    Extension(user): Extension<AppUser>,
    Path(app): Path<String>,
    Json(req): Json<AppChannelPoll>,
) -> Result<Response, ApiError> {
    let access = channel_access(&state, &user, &app, &req.grant, false).await?;
    let page = channels::poll(
        &state,
        &app,
        &access.scope,
        viewer(&user)?,
        req.after.as_deref(),
    )
    .await?;
    Ok(no_store(page))
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct AppChannelPublish {
    grant: String,
    data: Value,
}

#[utoipa::path(post, operation_id="publish_app_channel", path="/apps/{app_id}/realtime/channels/publish", tag="realtime",
    params(("app_id" = String, Path)), security(("bearer_auth" = [])), request_body=AppChannelPublish,
    responses((status=200,description="Widget message stored for authorized recipients",body=Object)))]
pub async fn widget_publish(
    State(state): State<AppState>,
    Extension(user): Extension<AppUser>,
    Path(app): Path<String>,
    Json(req): Json<AppChannelPublish>,
) -> Result<Response, ApiError> {
    let access = channel_access(&state, &user, &app, &req.grant, true).await?;
    let sub = viewer(&user)?;
    let target = matches!(access.resource.audience, Audience::Personal).then_some(sub);
    let id = digest(&state.encryption_key, &["sender", &access.scope, sub]);
    deliver(
        &state,
        &app,
        &access,
        target,
        json!({"type":"widget","id":id}),
        req.data,
    )
    .await
}

async fn deliver(
    state: &AppState,
    app: &str,
    access: &Access,
    target: Option<&str>,
    sender: Value,
    data: Value,
) -> Result<Response, ApiError> {
    let size = serde_json::to_vec(&data)
        .map_err(|_| ApiError::bad_request("Invalid message"))?
        .len();
    if size > 16 * 1024 {
        return Err(ApiError::bad_request(
            "Realtime messages may contain up to 16 KiB",
        ));
    }
    let recipients = access.resource.recipients(&state.db, app, target).await?;
    let units = (recipients.len() * size.max(1).div_ceil(1024)) as i64;
    charge(state, app, "delivery", "app", units, 16384).await?;
    channels::publish(state, app, &access.scope, &recipients, sender, data).await?;
    Ok(no_store(json!({"accepted":true})))
}

#[utoipa::path(post, operation_id="join_app_room", path="/apps/{app_id}/realtime/rooms/join", tag="realtime",
    params(("app_id" = String, Path)), security(("bearer_auth" = [])), request_body=AppRoomJoin,
    responses((status=200,description="Certificate-bound access to one app room",body=Object)))]
pub async fn join(
    State(state): State<AppState>,
    Extension(user): Extension<AppUser>,
    Path(app): Path<String>,
    Json(req): Json<AppRoomJoin>,
) -> Result<Response, ApiError> {
    let access = access(
        &state,
        &user,
        &app,
        &req.account_id,
        &req.name,
        &req.widget,
        Kind::Room,
        false,
    )
    .await?;
    charge(&state, &app, "grant", &req.account_id, 1, 60).await?;
    check_bundle(&state, &user, &app, &req.widget, Kind::Room, false).await?;
    Ok(
        rooms::join(&state, &req.account_id, &access.scope, &req.fingerprint)
            .await?
            .into_response(),
    )
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct WorkflowPublication {
    name: String,
    data: Value,
    target_user_sub: Option<String>,
}

fn direct_executor<'a>(user: &'a AppUser, app: &str) -> Result<&'a ExecutorUser, ApiError> {
    let AppUser::Executor(executor) = user else {
        return Err(ApiError::FORBIDDEN);
    };
    if executor.app_id != app
        || executor.event_id.as_deref().is_none_or(str::is_empty)
        || executor
            .app_chain
            .as_ref()
            .is_some_and(|chain| !chain.is_empty())
        || executor.hosted_frontend
        || executor.bot.is_some()
        || executor.shadow
    {
        return Err(ApiError::FORBIDDEN);
    }
    Ok(executor)
}

fn publishing_event<'a>(
    resource: &Resource,
    executor: &ExecutorUser,
    run_app: &str,
    run_event: Option<&'a str>,
    variant: RunVariant,
) -> Result<&'a str, ApiError> {
    let event = run_event.ok_or(ApiError::FORBIDDEN)?;
    if run_app != executor.app_id
        || executor.event_id.as_deref() != Some(event)
        || !matches!(variant, RunVariant::Primary | RunVariant::Canary)
        || !resource.publisher_events.iter().any(|id| id == event)
    {
        return Err(ApiError::FORBIDDEN);
    }
    Ok(event)
}

#[utoipa::path(post, operation_id="publish_app_event_message", path="/execution/apps/{app_id}/realtime/publish", tag="realtime",
    params(("app_id" = String, Path)), security(("bearer_auth" = [])), request_body=WorkflowPublication,
    responses((status=200,description="Message from a live, authorized Event run",body=Object)))]
pub async fn publish(
    State(state): State<AppState>,
    Extension(user): Extension<AppUser>,
    Path(app): Path<String>,
    Json(req): Json<WorkflowPublication>,
) -> Result<Response, ApiError> {
    let executor = direct_executor(&user, &app)?;
    let caller = user
        .execution_app_permission(
            &app,
            &state,
            ExecutorUse::Write("publish realtime messages"),
        )
        .await?;
    if !caller.has_permission(RolePermissions::ExecuteEvents) {
        return Err(ApiError::FORBIDDEN);
    }
    let policy = policy::load(&state.db, &app).await?;
    let resource = policy.find(Kind::Channel, &req.name)?;
    let run = live_run(&state, &executor.run_id).await?;
    let event = publishing_event(
        resource,
        executor,
        &run.app_id,
        run.event_id.as_deref(),
        run.run_variant,
    )?;
    let target = req.target_user_sub.as_deref().or_else(|| {
        if matches!(resource.audience, Audience::Personal) && !executor.unattended {
            caller.sub.as_deref()
        } else {
            None
        }
    });
    let access = Access {
        resource: resource.clone(),
        scope: resource.scope(
            &state.encryption_key,
            &app,
            &policy.revision,
            target.unwrap_or_default(),
        ),
    };
    deliver(
        &state,
        &app,
        &access,
        target,
        json!({"type":"workflow","id":event}),
        req.data,
    )
    .await
}

#[cfg(test)]
mod tests;
