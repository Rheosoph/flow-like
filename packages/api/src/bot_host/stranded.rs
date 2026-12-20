//! Tells a conversation that its bot won't answer a message: the turn sat queued for an hour
//! because no host took it, or its host stopped responding on every attempt. Without this the
//! ask, or a discussion between bots, ends without a word.

use super::worker::reply_request;
use crate::{
    entity::{bot_turn, conversation, conversation_member, inbox_entry},
    error::ApiError,
    routes::inbox::{
        active_member,
        approvals::{lock, post_in},
        entries::Sent,
        wake,
    },
    state::AppState,
};
use chrono::{DateTime, FixedOffset};
use flow_like_types::{
    bot_turn::{
        ERROR_HOST_LOST, ERROR_QUEUE_EXPIRED, STORED_FAILED, TurnHostKind, failure_message_id,
        reply_message_id,
    },
    inbox::ConversationEncryption,
};
use sea_orm::{ColumnTrait, ConnectionTrait, EntityTrait, PaginatorTrait, QueryFilter};

/// Posts the notice of each turn in `turn_ids` that really failed as expired or lost.
pub(crate) async fn tell(state: &AppState, turn_ids: &[String], now: DateTime<FixedOffset>) {
    for turn_id in turn_ids {
        tell_one(state, turn_id, now).await;
    }
}

async fn tell_one(state: &AppState, turn_id: &str, now: DateTime<FixedOffset>) {
    let result = state
        .transaction(|txn| {
            let turn_id = turn_id.to_owned();
            Box::pin(async move {
                let Some(turn) = bot_turn::Entity::find_by_id(turn_id).one(txn).await? else {
                    return Ok(None);
                };
                lock(txn, &turn.conversation_id).await?;
                notice_in(txn, &turn, now).await
            })
        })
        .await;
    match result {
        Ok(Some(sent)) => {
            wake(state, sent.wake).await;
            super::dispatch(state, &sent.bots).await;
        }
        Ok(None) => {}
        Err(error) => {
            tracing::warn!(%error, turn_id, "Bot turn: the room was not told the bot won't answer")
        }
    }
}

/// The bot's failure reply to the turn's message, as its host would have posted it. None when the
/// turn didn't fail that way, nobody asked the bot, the server can't write to the conversation,
/// or the bot answered after all.
pub(crate) async fn notice_in<C: ConnectionTrait>(
    db: &C,
    turn: &bot_turn::Model,
    now: DateTime<FixedOffset>,
) -> Result<Option<Sent>, ApiError> {
    if turn.status != STORED_FAILED || turn.unprompted == Some(true) {
        return Ok(None);
    }
    let Some(code) = turn.error_code.as_deref() else {
        return Ok(None);
    };
    let Some(text) = notice(code, TurnHostKind::parse(&turn.host_kind)) else {
        return Ok(None);
    };
    if !writable(db, turn).await? || answered(db, turn).await? {
        return Ok(None);
    }
    let request = reply_request(
        turn,
        failure_message_id(&turn.bot_id, &turn.trigger_message_id),
        text,
        Some(code),
    );
    let hops = u32::try_from(turn.hops).unwrap_or(0).saturating_add(1);
    post_in(db, &turn.conversation_id, &turn.bot_id, hops, request, now)
        .await
        .map(Some)
}

fn notice(code: &str, host: Option<TurnHostKind>) -> Option<&'static str> {
    Some(match (code, host) {
        (ERROR_QUEUE_EXPIRED, Some(TurnHostKind::Desktop)) => {
            "I couldn't answer this: the computer I run on was offline for over an hour. Ask me again once it's back online."
        }
        (ERROR_QUEUE_EXPIRED, Some(TurnHostKind::Device)) => {
            "I couldn't answer this: the device I run on was offline for over an hour. Ask me again once it's back online."
        }
        (ERROR_QUEUE_EXPIRED, _) => "I couldn't get to this within an hour. Please ask me again.",
        (ERROR_HOST_LOST, Some(TurnHostKind::Desktop)) => {
            "I couldn't finish this: the computer I run on stopped responding. Please ask me again."
        }
        (ERROR_HOST_LOST, Some(TurnHostKind::Device)) => {
            "I couldn't finish this: the device I run on stopped responding. Please ask me again."
        }
        (ERROR_HOST_LOST, _) => "I couldn't finish this. Please ask me again.",
        _ => return None,
    })
}

/// The server writes plain messages only, and only for a bot still in the conversation.
async fn writable<C: ConnectionTrait>(db: &C, turn: &bot_turn::Model) -> Result<bool, ApiError> {
    let plain = conversation::Entity::find_by_id(&turn.conversation_id)
        .one(db)
        .await?
        .is_some_and(|row| {
            ConversationEncryption::parse(&row.encryption) == Some(ConversationEncryption::Plain)
        });
    if !plain {
        return Ok(false);
    }
    let member = conversation_member::Entity::find_by_id((
        turn.conversation_id.clone(),
        turn.bot_id.clone(),
    ))
    .filter(active_member())
    .count(db)
    .await?;
    Ok(member > 0)
}

async fn answered<C: ConnectionTrait>(db: &C, turn: &bot_turn::Model) -> Result<bool, ApiError> {
    let replies = inbox_entry::Entity::find()
        .filter(inbox_entry::Column::ConversationId.eq(&turn.conversation_id))
        .filter(inbox_entry::Column::SenderId.eq(&turn.bot_id))
        .filter(
            inbox_entry::Column::MessageId
                .eq(reply_message_id(&turn.bot_id, &turn.trigger_message_id)),
        )
        .count(db)
        .await?;
    Ok(replies > 0)
}
