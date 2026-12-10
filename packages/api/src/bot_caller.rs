//! Rules for routes that a bot token may call. A bot acts only as itself: `?as=` must be the
//! token's bot, a turn route names the token's turn, a room route the token's room. The owner is
//! never read from the token; it is resolved from the live bot row.

use crate::{
    entity::{bot, bot_turn},
    error::ApiError,
    middleware::jwt::{AppUser, BotUser},
};
use flow_like_types::bot_turn::TurnStatus;
use sea_orm::{ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter};

/// Hosts finish memory, notes and delivery after the reply, so a token outlives its turn briefly.
pub(crate) const TOKEN_GRACE_SECONDS: i64 = 300;

const DIRECT_TURN_PREFIX: &str = "direct:";

/// The turn id of a bot answering outside any `BotTurn` row, such as an owner's app call or a
/// live chat that is no inbox turn. Its tokens are bounded by their own expiry.
pub(crate) fn direct_turn_id() -> String {
    format!("{DIRECT_TURN_PREFIX}{}", flow_like_types::create_id())
}

pub(crate) fn is_direct_turn(turn_id: &str) -> bool {
    turn_id.starts_with(DIRECT_TURN_PREFIX)
}

/// What a route names that a bot token must match.
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct Names<'a> {
    pub as_bot: Option<&'a str>,
    pub conversation: Option<&'a str>,
    pub turn: Option<&'a str>,
}

fn trimmed(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|value| !value.is_empty())
}

pub(crate) fn ensure_as_self(bot: &BotUser, as_bot: Option<&str>) -> Result<(), ApiError> {
    match trimmed(as_bot) {
        Some(named) if named != bot.bot_id => {
            Err(ApiError::forbidden("A bot token acts only as its own bot"))
        }
        _ => Ok(()),
    }
}

pub(crate) fn ensure_turn(bot: &BotUser, turn_id: &str) -> Result<(), ApiError> {
    if bot.turn_id == turn_id {
        Ok(())
    } else {
        Err(ApiError::forbidden(
            "This bot token belongs to another turn",
        ))
    }
}

pub(crate) fn ensure_room(bot: &BotUser, conversation_id: &str) -> Result<(), ApiError> {
    if is_direct_turn(&bot.turn_id) {
        return Err(ApiError::forbidden(
            "A direct bot app token cannot access inbox conversations",
        ));
    }
    match bot.conv_id.as_deref() {
        Some(room) if !room.eq_ignore_ascii_case(conversation_id) => Err(ApiError::forbidden(
            "This bot token belongs to another conversation",
        )),
        _ => Ok(()),
    }
}

pub(crate) fn check(bot: &BotUser, names: &Names<'_>) -> Result<(), ApiError> {
    ensure_as_self(bot, names.as_bot)?;
    if let Some(conversation) = names.conversation {
        ensure_room(bot, conversation)?;
    }
    if let Some(turn) = names.turn {
        ensure_turn(bot, turn)?;
    }
    Ok(())
}

/// A turn token works while its turn is queued, running or waiting, and for a short grace after
/// it ended. Direct app tokens name no turn row and are bounded by their own expiry.
pub(crate) async fn ensure_token_live<C: ConnectionTrait>(
    db: &C,
    bot: &BotUser,
) -> Result<(), ApiError> {
    if is_direct_turn(&bot.turn_id) {
        return Ok(());
    }
    let turn = bot_turn::Entity::find_by_id(bot.turn_id.as_str())
        .filter(bot_turn::Column::BotId.eq(bot.bot_id.as_str()))
        .one(db)
        .await?
        .ok_or_else(|| ApiError::unauthorized("The bot token's turn no longer exists"))?;
    let live = matches!(
        TurnStatus::parse(&turn.status),
        Some(TurnStatus::Queued | TurnStatus::Running | TurnStatus::Waiting)
    );
    let ended_for = chrono::Utc::now().timestamp() - turn.updated_at.timestamp();
    if live || ended_for < TOKEN_GRACE_SECONDS {
        Ok(())
    } else {
        Err(ApiError::unauthorized(format!(
            "The bot token's turn '{}' ended more than {TOKEN_GRACE_SECONDS} seconds ago",
            bot.turn_id
        )))
    }
}

pub(crate) async fn live_owner<C: ConnectionTrait>(
    db: &C,
    bot_id: &str,
) -> Result<String, ApiError> {
    bot::Entity::find_by_id(bot_id)
        .filter(bot::Column::DeletedAt.is_null())
        .one(db)
        .await?
        .map(|row| row.owner_id)
        .ok_or_else(|| ApiError::unauthorized("Bot is no longer available"))
}

/// Hosted inference retains the signed bot identity and rechecks live ownership and membership.
/// The room comes only from a server-issued token, never from caller-supplied usage headers.
pub(crate) async fn usage_identity<C: ConnectionTrait>(
    db: &C,
    bot: &BotUser,
) -> Result<(String, Option<String>), ApiError> {
    let owner = live_owner(db, &bot.bot_id).await?;
    if let Some(room) = bot.conv_id.as_deref() {
        crate::bot_permission::room_limits(db, &bot.bot_id, room).await?;
    }
    Ok((owner, bot.conv_id.clone()))
}

/// The person on whose behalf a route runs: the caller themselves, or the owner of the bot the
/// token names after `names` matched the token.
pub(crate) async fn acting_owner<C: ConnectionTrait>(
    db: &C,
    user: &AppUser,
    names: &Names<'_>,
) -> Result<String, ApiError> {
    match user {
        AppUser::Bot(bot) => {
            check(bot, names)?;
            ensure_token_live(db, bot).await?;
            live_owner(db, &bot.bot_id).await
        }
        _ => user.sub(),
    }
}

/// [`acting_owner`] for a route that names its bot in the path: a bot token must be that bot's.
pub(crate) async fn acting_owner_for<C: ConnectionTrait>(
    db: &C,
    user: &AppUser,
    bot_id: &str,
) -> Result<String, ApiError> {
    let names = Names {
        as_bot: Some(bot_id),
        ..Names::default()
    };
    acting_owner(db, user, &names).await
}

/// Routes that reach the owner's contacts are closed to a bot token minted for a room turn.
pub(crate) fn ensure_owner_conversation(user: &AppUser) -> Result<(), ApiError> {
    match user {
        AppUser::Bot(bot) if bot.conv_id.is_some() => Err(ApiError::forbidden(
            "A bot reaches its owner's contacts only in the owner's own conversation",
        )),
        _ => Ok(()),
    }
}

/// The bot a write names: the token's own bot, or `as` for a person.
pub(crate) fn bot_named<'a>(user: &'a AppUser, as_bot: Option<&'a str>) -> Option<&'a str> {
    match user {
        AppUser::Bot(bot) => Some(bot.bot_id.as_str()),
        _ => trimmed(as_bot),
    }
}

#[cfg(test)]
#[path = "bot_caller_tests.rs"]
mod tests;
