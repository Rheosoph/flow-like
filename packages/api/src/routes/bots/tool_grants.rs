//! A bot's standing tool approvals and the owner's answers to the approval cards of parked
//! turns. A grant says the bot may run a tool for a scope without asking again, on every host;
//! an answer is stored with the turn and queues it again. A bot's turn token may read its grants,
//! report their use and consume answer tokens. Only the owner creates or revokes standing grants
//! and answers approval cards. Every query is scoped to the bot's owner in SQL.

use super::owned_bot;
use crate::{
    audit,
    audit::TxnAudit,
    audit_in, bot_caller,
    bot_host::{
        approvals::{self, GrantRows},
        ledger,
    },
    error::ApiError,
    middleware::jwt::AppUser,
    routes::{
        bots::turns::{BotTurn, TurnHostRequest, checked_host_id},
        inbox::{now_millis, wake},
    },
    state::AppState,
};
use axum::{
    Extension, Json,
    extract::{Path, Query, State},
    http::StatusCode,
};
use flow_like::flow::copilot::tool_grants::GrantStore;
use flow_like_types::{
    bot_message::{ApprovalRequest, ItemDecision},
    tool_grant::{
        ApprovalAnswer, ApprovalDecision, SealedApprovalCard, ToolGrantKey, check_key,
        is_token_scope,
    },
};
use sea_orm::ConnectionTrait;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{collections::BTreeMap, sync::Arc};
use utoipa::{IntoParams, ToSchema};

const MAX_TOUCHED_GRANTS: usize = 50;

async fn grant_host_owner<C: ConnectionTrait>(
    db: &C,
    user: &AppUser,
    bot_id: &str,
) -> Result<String, ApiError> {
    if matches!(user, AppUser::Bot(bot) if bot_caller::is_direct_turn(&bot.turn_id)) {
        return Err(ApiError::forbidden(
            "A direct bot app token cannot access tool approvals",
        ));
    }
    bot_caller::acting_owner_for(db, user, bot_id).await
}

async fn list_grants_for<C: ConnectionTrait>(
    db: &C,
    user: &AppUser,
    bot_id: &str,
    tokens: bool,
) -> Result<Vec<flow_like_types::tool_grant::ToolGrant>, ApiError> {
    let owner = grant_host_owner(db, user, bot_id).await?;
    approvals::list_grants(db, &owner, bot_id, tokens).await
}

async fn put_grant_for<C: ConnectionTrait>(
    db: &C,
    user: &AppUser,
    bot_id: &str,
    key: &ToolGrantKey,
) -> Result<(flow_like_types::tool_grant::ToolGrant, bool), ApiError> {
    let owner = user.sub()?;
    let held = approvals::list_grants(db, &owner, bot_id, true)
        .await?
        .iter()
        .any(|grant| grant.tool == key.tool && grant.scope == key.scope);
    let grant = approvals::grant_in(db, &owner, bot_id, key, now_millis()).await?;
    Ok((grant, held))
}

async fn touch_grants_for<C: ConnectionTrait>(
    db: &C,
    user: &AppUser,
    bot_id: &str,
    grants: Vec<BotToolGrantKey>,
) -> Result<(), ApiError> {
    let owner = grant_host_owner(db, user, bot_id).await?;
    if grants.len() > MAX_TOUCHED_GRANTS {
        return Err(ApiError::bad_request(format!(
            "At most {MAX_TOUCHED_GRANTS} grants per call; this one has {}",
            grants.len()
        )));
    }
    owned_bot(db, &owner, bot_id).await?;
    let keys: Vec<(String, String)> = grants
        .into_iter()
        .map(|key| (key.tool, key.scope))
        .collect();
    approvals::touch_in(db, bot_id, &keys, now_millis()).await?;
    Ok(())
}

async fn remove_grant_for<C: ConnectionTrait + Send>(
    db: &C,
    user: &AppUser,
    bot_id: &str,
    key: &ToolGrantKey,
) -> Result<bool, ApiError> {
    let owner = grant_host_owner(db, user, bot_id).await?;
    if matches!(user, AppUser::Bot(_)) {
        check_key(key).map_err(ApiError::bad_request)?;
        if !is_token_scope(&key.scope) {
            return Err(ApiError::forbidden(
                "A bot turn can consume answer tokens, but only the owner can revoke standing approvals",
            ));
        }
        // Consumption expires old answers before deleting, unlike an owner's revocation.
        return GrantRows::new(db, bot_id, &owner)
            .delete(&key.tool, &key.scope)
            .await
            .map_err(ApiError::from);
    }
    approvals::revoke_in(db, &owner, bot_id, key).await
}

/// One standing approval.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct BotToolGrant {
    /// The tool, e.g. `code_run`.
    pub tool: String,
    /// `*`, `documents.expensive`, or `app:<id>`, `host:<h>`, `connection:<key>`, `table:<name>`,
    /// `target:<app>:event|page:<id>`.
    pub scope: String,
    pub granted_at: String,
    /// The person who granted it.
    pub granted_by: String,
    /// When the grant lapses: 90 days after the bot last used it. Each use moves it forward,
    /// at most once a day; a lapsed grant is ignored and removed.
    pub expires_at: Option<String>,
}

impl From<flow_like_types::tool_grant::ToolGrant> for BotToolGrant {
    fn from(grant: flow_like_types::tool_grant::ToolGrant) -> Self {
        Self {
            tool: grant.tool,
            scope: grant.scope,
            granted_at: grant.granted_at,
            granted_by: grant.granted_by,
            expires_at: grant.expires_at,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct BotToolGrantList {
    /// Oldest first.
    pub grants: Vec<BotToolGrant>,
}

/// A grant to store or take back.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, ToSchema)]
pub struct BotToolGrantKey {
    #[schema(example = "code_run")]
    pub tool: String,
    #[schema(example = "host:api.example.com")]
    pub scope: String,
}

impl From<BotToolGrantKey> for ToolGrantKey {
    fn from(key: BotToolGrantKey) -> Self {
        Self {
            tool: key.tool,
            scope: key.scope,
        }
    }
}

/// The grants a host's bot just used.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, ToSchema)]
pub struct BotToolGrantTouch {
    /// At most 50 grants; ones the bot doesn't hold (or that lapsed) are ignored.
    pub grants: Vec<BotToolGrantKey>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct BotToolGrantRemoved {
    /// False when the bot had no such grant.
    pub deleted: bool,
}

/// The owner's answer to an approval card.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, ToSchema)]
pub struct BotApprovalAnswer {
    /// The card's id (`ap-…`), also its message id and the turn's `reply_message_id` while waiting.
    pub approval_id: String,
    /// `once` runs this call, `always` also stores a grant, `deny` refuses it. On a card with
    /// several calls, the answer for every call not listed in `items`.
    #[schema(value_type = String, example = "always")]
    pub decision: ApprovalDecision,
    /// Calls of the card answered differently: `{ "args_hash": "…", "decision": "deny" }` each.
    #[serde(default)]
    #[schema(value_type = Vec<Object>)]
    pub items: Vec<ItemDecision>,
    /// With an answer that allows a call: also let the bot run every later call of this run that
    /// would ask, including web requests after it read web content. Deletions and settings
    /// changes still ask.
    #[serde(default)]
    pub rest_of_run: bool,
    /// End-to-end encrypted chat only: the card as your device opened it. The server can't read
    /// the sealed card, so it settles your answer from this copy after checking that its id
    /// follows from the turn and its calls.
    #[serde(default)]
    #[schema(value_type = Option<Object>)]
    pub card: Option<ApprovalRequest>,
    /// End-to-end encrypted chat only: your answer entry sealed to every member's keys, under the
    /// message id `ar-` followed by the card id without its `ap-`.
    #[serde(default)]
    #[schema(value_type = Option<Object>)]
    pub envelopes: Option<BTreeMap<String, Value>>,
}

#[derive(Debug, Default, Deserialize, IntoParams)]
pub struct GrantsQuery {
    /// Hosts only: include the short-lived `once:` and `deny:` answer tokens of parked turns.
    #[serde(default)]
    pub tokens: bool,
}

#[utoipa::path(
    get,
    path = "/bots/{bot_id}/tool-grants",
    tag = "Bots",
    params(("bot_id" = String, Path, description = "Your bot's id"), GrantsQuery),
    responses(
        (status = 200, description = "The owner or the bot's live turn may read its approvals, oldest first. Standing grants lapse 90 days after use; answer tokens are included only with tokens=true and expire after 24 hours.", body = BotToolGrantList),
        (status = 401, description = "Not signed in"),
        (status = 404, description = "You have no bot with this id")
    ),
    security(("bearer_auth" = []))
)]
#[tracing::instrument(name = "GET /bots/{bot_id}/tool-grants", skip(state, user))]
pub async fn list_tool_grants(
    State(state): State<AppState>,
    Extension(user): Extension<AppUser>,
    Path(bot_id): Path<String>,
    Query(query): Query<GrantsQuery>,
) -> Result<Json<BotToolGrantList>, ApiError> {
    let grants = list_grants_for(&state.db, &user, &bot_id, query.tokens).await?;
    Ok(Json(BotToolGrantList {
        grants: grants.into_iter().map(Into::into).collect(),
    }))
}

#[utoipa::path(
    put,
    path = "/bots/{bot_id}/tool-grants",
    tag = "Bots",
    params(("bot_id" = String, Path, description = "Your bot's id")),
    request_body = BotToolGrantKey,
    responses(
        (status = 200, description = "From now on the bot runs this tool for this scope without asking you, on every device. Granting again changes nothing.", body = BotToolGrant),
        (status = 400, description = "The tool or scope is malformed"),
        (status = 401, description = "Not signed in"),
        (status = 404, description = "You have no bot with this id")
    ),
    security(("bearer_auth" = []))
)]
#[tracing::instrument(name = "PUT /bots/{bot_id}/tool-grants", skip(state, user, body))]
pub async fn put_tool_grant(
    State(state): State<AppState>,
    Extension(user): Extension<AppUser>,
    Path(bot_id): Path<String>,
    Json(body): Json<BotToolGrantKey>,
) -> Result<Json<BotToolGrant>, ApiError> {
    let key = ToolGrantKey::from(body);
    let audit = TxnAudit::resolve(&state, &user).await;
    let grant = state
        .transaction(|txn| {
            let (user, bot_id, key, audit) =
                (user.clone(), bot_id.clone(), key.clone(), audit.clone());
            Box::pin(async move {
                let (grant, held) = put_grant_for(txn, &user, &bot_id, &key).await?;
                if !held {
                    audit_in!(
                        txn,
                        audit,
                        "bot.tool_grant.put",
                        "Bot",
                        bot_id,
                        serde_json::json!({ "tool": key.tool, "scope": key.scope })
                    )?;
                }
                Ok::<_, ApiError>(grant)
            })
        })
        .await?;
    Ok(Json(grant.into()))
}

#[utoipa::path(
    patch,
    path = "/bots/{bot_id}/tool-grants",
    tag = "Bots",
    params(("bot_id" = String, Path, description = "Your bot's id")),
    request_body = BotToolGrantTouch,
    responses(
        (status = 204, description = "A host reports that the bot used these standing grants: their expiry moves 90 days past now, at most once a day each. Grants that don't exist or already lapsed stay as they are."),
        (status = 400, description = "More than 50 grants"),
        (status = 401, description = "Not signed in"),
        (status = 404, description = "You have no bot with this id")
    ),
    security(("bearer_auth" = []))
)]
#[tracing::instrument(name = "PATCH /bots/{bot_id}/tool-grants", skip(state, user, body))]
pub async fn touch_tool_grants(
    State(state): State<AppState>,
    Extension(user): Extension<AppUser>,
    Path(bot_id): Path<String>,
    Json(body): Json<BotToolGrantTouch>,
) -> Result<StatusCode, ApiError> {
    touch_grants_for(&state.db, &user, &bot_id, body.grants).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(
    delete,
    path = "/bots/{bot_id}/tool-grants",
    tag = "Bots",
    params(("bot_id" = String, Path, description = "Your bot's id")),
    request_body = BotToolGrantKey,
    responses(
        (status = 200, description = "The owner revokes a grant, or the bot's live turn consumes a once:/deny: answer token. A bot token cannot revoke standing grants.", body = BotToolGrantRemoved),
        (status = 400, description = "The tool or scope is malformed"),
        (status = 401, description = "Not signed in"),
        (status = 404, description = "You have no bot with this id")
    ),
    security(("bearer_auth" = []))
)]
#[tracing::instrument(name = "DELETE /bots/{bot_id}/tool-grants", skip(state, user, body))]
pub async fn delete_tool_grant(
    State(state): State<AppState>,
    Extension(user): Extension<AppUser>,
    Path(bot_id): Path<String>,
    Json(body): Json<BotToolGrantKey>,
) -> Result<Json<BotToolGrantRemoved>, ApiError> {
    let key = ToolGrantKey::from(body);
    let audit = TxnAudit::resolve(&state, &user).await;
    let deleted = state
        .transaction(|txn| {
            let (user, bot_id, key, audit) =
                (user.clone(), bot_id.clone(), key.clone(), audit.clone());
            Box::pin(async move {
                let deleted = remove_grant_for(txn, &user, &bot_id, &key).await?;
                if deleted {
                    audit_in!(
                        txn,
                        audit,
                        "bot.tool_grant.revoke",
                        "Bot",
                        bot_id,
                        serde_json::json!({ "tool": key.tool, "scope": key.scope })
                    )?;
                }
                Ok::<_, ApiError>(deleted)
            })
        })
        .await?;
    Ok(Json(BotToolGrantRemoved { deleted }))
}

#[utoipa::path(
    post,
    path = "/bots/{bot_id}/turns/{turn_id}/approval",
    tag = "Bots",
    params(
        ("bot_id" = String, Path, description = "Your bot's id"),
        ("turn_id" = String, Path, description = "The waiting turn")
    ),
    request_body = BotApprovalAnswer,
    responses(
        (status = 200, description = "Your answer is recorded in the conversation and the turn is queued again: `once` lets this one call run, `always` also stores a grant, `deny` tells the bot you refused.", body = BotTurn),
        (status = 400, description = "BOT_APPROVAL_ITEM_UNKNOWN: `items` names a call that is not on the card, or one call twice; a card in an end-to-end encrypted chat needs `card` and `envelopes`, and the card must match its id"),
        (status = 401, description = "Not signed in"),
        (status = 404, description = "You have no such bot or turn"),
        (status = 409, description = "BOT_TURN_NOT_WAITING: the turn is not waiting for an approval (answered already, cancelled or finished); BOT_APPROVAL_UNKNOWN: the turn waits for another card")
    ),
    security(("bearer_auth" = []))
)]
#[tracing::instrument(
    name = "POST /bots/{bot_id}/turns/{turn_id}/approval",
    skip(state, user, body)
)]
pub async fn answer_approval(
    State(state): State<AppState>,
    Extension(user): Extension<AppUser>,
    Path((bot_id, turn_id)): Path<(String, String)>,
    Json(body): Json<BotApprovalAnswer>,
) -> Result<Json<BotTurn>, ApiError> {
    let sub = user.sub()?;
    let sealed = match (body.card, body.envelopes) {
        (Some(card), Some(envelopes)) => Some(approvals::SealedAnswer { card, envelopes }),
        (None, None) => None,
        _ => {
            return Err(ApiError::bad_request(
                "`card` and `envelopes` go together: both for an end-to-end encrypted chat, neither otherwise",
            ));
        }
    };
    let answer = ApprovalAnswer {
        approval_id: body.approval_id,
        decision: body.decision,
        items: body.items,
        rest_of_run: body.rest_of_run,
    };
    let turn = approvals::answer(&state, &sub, &bot_id, &turn_id, &answer, sealed.as_ref()).await?;
    audit!(
        state,
        user,
        "bot.turn.approval",
        "Bot",
        bot_id,
        serde_json::json!({
            "turn_id": turn.id,
            "decision": answer.decision.as_str(),
            "rest_of_run": answer.rest_of_run
        })
    );
    Ok(Json(ledger::turn_json(&turn, Vec::new()).into()))
}

/// A desktop host parks the turn it holds behind an approval card: `approval` for a plain chat,
/// `sealed` for your end-to-end encrypted chat with the bot.
#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct ParkTurnRequest {
    /// The host holding the turn's lease.
    pub host_id: String,
    /// The card to post; `id` is `ap-` and a hash of the turn and the call.
    #[serde(default)]
    #[schema(value_type = Option<Object>)]
    pub approval: Option<ApprovalRequest>,
    /// The card the host sealed for your end-to-end encrypted chat with the bot:
    /// `{ approval_id, envelopes }`. The server posts it unread.
    #[serde(default)]
    #[schema(value_type = Option<Object>)]
    pub sealed: Option<SealedApprovalCard>,
}

/// What a host parks a turn behind, checked: exactly one of a plain card and a sealed one.
#[allow(
    clippy::large_enum_variant,
    reason = "one per parked turn, never stored"
)]
pub(crate) enum ParkCard {
    Plain(ApprovalRequest),
    Sealed(SealedApprovalCard),
}

impl ParkCard {
    pub(crate) fn of(
        approval: Option<ApprovalRequest>,
        sealed: Option<SealedApprovalCard>,
    ) -> Result<Self, ApiError> {
        match (approval, sealed) {
            (Some(card), None) => Ok(Self::Plain(card)),
            (None, Some(sealed)) => Ok(Self::Sealed(sealed)),
            _ => Err(ApiError::bad_request(
                "Send exactly one of `approval` (plain chat) and `sealed` (end-to-end encrypted chat)",
            )),
        }
    }
}

#[utoipa::path(
    post,
    path = "/bots/turns/{turn_id}/park",
    tag = "Bots",
    params(("turn_id" = String, Path, description = "The turn you claimed")),
    request_body = ParkTurnRequest,
    responses(
        (status = 200, description = "The bot posted the approval card in its conversation with you and the turn waits (`waiting`, no lease) until you answer. Stop working on it.", body = BotTurn),
        (status = 400, description = "The card or host_id is malformed"),
        (status = 401, description = "Not signed in"),
        (status = 404, description = "You have no such turn"),
        (status = 409, description = "BOT_TURN_LEASE_LOST: the turn isn't running under this host; BOT_APPROVAL_UNREACHABLE: a plain card for your end-to-end encrypted chat with the bot (seal it instead), or a sealed card for a turn outside that chat")
    ),
    security(("bearer_auth" = []))
)]
#[tracing::instrument(name = "POST /bots/turns/{turn_id}/park", skip(state, user, body))]
pub async fn park_turn(
    State(state): State<AppState>,
    Extension(user): Extension<AppUser>,
    Path(turn_id): Path<String>,
    Json(body): Json<ParkTurnRequest>,
) -> Result<Json<BotTurn>, ApiError> {
    let names = bot_caller::Names {
        turn: Some(&turn_id),
        ..Default::default()
    };
    let sub = bot_caller::acting_owner(&state.db, &user, &names).await?;
    let host_id = checked_host_id(TurnHostRequest {
        host_id: body.host_id,
    })?;
    let turn = ledger::find(&state.db, &turn_id, Some(&sub))
        .await?
        .ok_or_else(|| ledger::Refusal::NotFound.into_api(&turn_id))?;
    owned_bot(&state.db, &sub, &turn.bot_id).await?;
    match ParkCard::of(body.approval, body.sealed)? {
        ParkCard::Plain(card) => {
            flow_like_types::bot_message::MessageBody {
                approval: Some(card.clone()),
                ..Default::default()
            }
            .check()
            .map_err(|error| ApiError::bad_request(error.to_string()))?;
            if card.turn_id != turn.id {
                return Err(ApiError::bad_request("approval.turn_id must be this turn"));
            }
            approvals::park_held(&state, &turn, &host_id, &card).await?;
        }
        ParkCard::Sealed(sealed) => {
            approvals::park_sealed(&state, &turn, &host_id, &sealed).await?;
        }
    }
    wake(&state, [sub.clone()]).await;
    let parked = ledger::find(&state.db, &turn_id, Some(&sub))
        .await?
        .ok_or_else(|| ledger::Refusal::NotFound.into_api(&turn_id))?;
    Ok(Json(ledger::turn_json(&parked, Vec::new()).into()))
}

pub(crate) fn rows_for_owner(
    state: &AppState,
    bot_id: &str,
    owner_id: &str,
) -> Arc<dyn GrantStore> {
    Arc::new(GrantRows::new(Arc::new(state.db.clone()), bot_id, owner_id))
}

#[cfg(test)]
#[path = "tool_grants_tests.rs"]
mod tests;
