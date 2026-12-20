//! The inbox side of parked turns: where an approval card goes, and posting the card, the
//! owner's answer and the notice of an abandoned wait. The card goes into the conversation the
//! owner and the bot share directly (the turn's own when that is it, else the pair's direct
//! conversation, started when missing). An answer never wakes the bot as a new turn: the parked
//! turn itself is queued again.

use super::{
    conversations::start_direct,
    entries::{Sent, fan_out, repeat_of, validate_send},
    lock_conversation,
    members::Principal,
    model::SendEntryRequest,
};
use crate::{
    entity::{conversation, inbox_entry},
    error::ApiError,
};
use chrono::{DateTime, FixedOffset};
use flow_like_types::{
    bot_message::{ApprovalRequest, ApprovalResponse},
    inbox::{
        ConversationEncryption, InboxEntryKind, PrincipalKind, direct_pair_key, plain_envelope,
    },
    tool_grant::approval_response_message_id,
};
use sea_orm::{ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter};
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// Whether the event is the owner's answer to one of their bot's cards: the sender owns a bot
/// of the conversation, the message id is the one the card's answer has, and the sender's copy
/// holds the card. Any other message carrying an `approval_response` is an ordinary message.
pub(crate) async fn answers_card<C: ConnectionTrait>(
    db: &C,
    conversation_id: &str,
    sender: &str,
    message_id: &str,
    owned_bots: bool,
    envelope: &Value,
) -> Result<bool, ApiError> {
    let Some(response) = envelope
        .get("body")
        .and_then(|body| body.get("approval_response"))
        .filter(|response| !response.is_null())
        .and_then(|response| serde_json::from_value::<ApprovalResponse>(response.clone()).ok())
    else {
        return Ok(false);
    };
    if !owned_bots || message_id != approval_response_message_id(&response.approval_id) {
        return Ok(false);
    }
    Ok(card_in(db, sender, conversation_id, &response.approval_id)
        .await?
        .is_some())
}

/// Whether `row` is the bot's main chat with its owner: the direct conversation under their pair
/// key.
pub(crate) fn is_main_chat(row: &conversation::Model, owner_id: &str, bot_id: &str) -> bool {
    row.direct_key.as_deref() == Some(direct_pair_key(owner_id, bot_id).as_str())
}

/// Whether `row` is a direct conversation of the owner and their bot alone, the main chat or a
/// further one.
pub(crate) async fn is_owner_bot_direct<C: ConnectionTrait>(
    db: &C,
    row: &conversation::Model,
    owner_id: &str,
    bot_id: &str,
) -> Result<bool, ApiError> {
    Ok(is_main_chat(row, owner_id, bot_id)
        || crate::bot_host::memory::is_owner_direct(db, &row.id, owner_id, bot_id).await?)
}

async fn owner_chat_row<C: ConnectionTrait>(
    db: &C,
    owner_id: &str,
    bot_id: &str,
    conversation_id: &str,
) -> Result<Option<conversation::Model>, ApiError> {
    let Some(row) = conversation::Entity::find_by_id(conversation_id)
        .one(db)
        .await?
    else {
        return Ok(None);
    };
    Ok(is_owner_bot_direct(db, &row, owner_id, bot_id)
        .await?
        .then_some(row))
}

/// The conversation an approval card of this bot goes to, started when missing: the turn's own
/// when it is a direct chat of the owner and the bot, else the pair's main chat. `None` when that
/// conversation is end-to-end encrypted: the server cannot write into it.
pub(crate) async fn open_conversation<C: ConnectionTrait>(
    db: &C,
    owner_id: &str,
    bot_id: &str,
    turn_conversation_id: &str,
    now: DateTime<FixedOffset>,
) -> Result<Option<String>, ApiError> {
    let id = match owner_chat_row(db, owner_id, bot_id, turn_conversation_id).await? {
        Some(row) => row.id,
        None => {
            let bot = Principal {
                id: bot_id.to_string(),
                kind: PrincipalKind::Bot,
            };
            start_direct(db, owner_id, &bot, ConversationEncryption::Plain, now).await?
        }
    };
    let row = conversation::Entity::find_by_id(&id).one(db).await?;
    let plain = row.is_some_and(|row| {
        ConversationEncryption::parse(&row.encryption) != Some(ConversationEncryption::E2e)
    });
    Ok(plain.then_some(id))
}

/// The turn's conversation when it is a direct chat of the owner and the bot (main or further)
/// that is end-to-end encrypted: the one place a host-sealed card can go. `None` for any other
/// conversation.
pub(crate) async fn sealed_owner_chat<C: ConnectionTrait>(
    db: &C,
    owner_id: &str,
    bot_id: &str,
    turn_conversation_id: &str,
) -> Result<Option<String>, ApiError> {
    Ok(owner_chat_row(db, owner_id, bot_id, turn_conversation_id)
        .await?
        .filter(|row| {
            ConversationEncryption::parse(&row.encryption) == Some(ConversationEncryption::E2e)
        })
        .map(|row| row.id))
}

/// Whether `conversation_id` is a direct conversation of `owner_id` and `bot_id`, the main chat or
/// a further one.
pub(crate) async fn is_owner_chat<C: ConnectionTrait>(
    db: &C,
    owner_id: &str,
    bot_id: &str,
    conversation_id: &str,
) -> Result<bool, ApiError> {
    Ok(owner_chat_row(db, owner_id, bot_id, conversation_id)
        .await?
        .is_some())
}

fn message(message_id: String, body: Value) -> SendEntryRequest {
    SendEntryRequest {
        message_id,
        kind: InboxEntryKind::Message,
        envelope: Some(plain_envelope(body)),
        envelopes: None,
        interactive: None,
        turn: None,
    }
}

/// Posts the card as the bot, in the transaction that parks the turn. A repeat returns the first
/// copy.
pub(crate) async fn post_card_in<C: ConnectionTrait>(
    txn: &C,
    conversation_id: &str,
    bot_id: &str,
    hops: u32,
    card: &ApprovalRequest,
    now: DateTime<FixedOffset>,
) -> Result<Sent, ApiError> {
    let request = message(card.id.clone(), card.message_body(hops));
    post_in(txn, conversation_id, bot_id, hops, request, now).await
}

/// Posts a message a device sealed in an end-to-end encrypted chat (a host's card, the owner's
/// answer to it) without reading it. A repeat returns the first copy.
pub(crate) async fn post_sealed_in<C: ConnectionTrait>(
    txn: &C,
    conversation_id: &str,
    sender: &str,
    hops: u32,
    message_id: &str,
    envelopes: &BTreeMap<String, Value>,
    now: DateTime<FixedOffset>,
) -> Result<Sent, ApiError> {
    let request = SendEntryRequest {
        message_id: message_id.to_string(),
        kind: InboxEntryKind::Message,
        envelope: None,
        envelopes: Some(envelopes.clone()),
        interactive: None,
        turn: None,
    };
    post_in(txn, conversation_id, sender, hops, request, now).await
}

/// Whether the owner's copy of `conversation_id` holds the bot's sealed card `approval_id`.
pub(crate) async fn holds_sealed_card<C: ConnectionTrait>(
    db: &C,
    owner_id: &str,
    bot_id: &str,
    conversation_id: &str,
    approval_id: &str,
) -> Result<bool, ApiError> {
    Ok(inbox_entry::Entity::find()
        .filter(super::deletion::visible_entries())
        .filter(inbox_entry::Column::InboxId.eq(owner_id))
        .filter(inbox_entry::Column::ConversationId.eq(conversation_id))
        .filter(inbox_entry::Column::SenderId.eq(bot_id))
        .filter(inbox_entry::Column::MessageId.eq(approval_id))
        .one(db)
        .await?
        .is_some())
}

/// Posts the owner's answer to a card; it replies to the card and wakes nobody.
pub(crate) async fn post_answer_in<C: ConnectionTrait>(
    txn: &C,
    conversation_id: &str,
    owner_id: &str,
    response: &ApprovalResponse,
    now: DateTime<FixedOffset>,
) -> Result<Sent, ApiError> {
    let body = json!({
        "text": "",
        "reply_to": response.approval_id,
        "approval_response": response,
    });
    let request = message(approval_response_message_id(&response.approval_id), body);
    post_in(txn, conversation_id, owner_id, 0, request, now).await
}

/// Posts a plain note as the bot, e.g. that a wait ended unanswered.
pub(crate) async fn post_notice_in<C: ConnectionTrait>(
    txn: &C,
    conversation_id: &str,
    bot_id: &str,
    message_id: &str,
    text: &str,
    now: DateTime<FixedOffset>,
) -> Result<Sent, ApiError> {
    let request = message(message_id.to_string(), json!({ "text": text, "hops": 0 }));
    post_in(txn, conversation_id, bot_id, 0, request, now).await
}

/// Posts `request` as `sender` outside the send route, in the caller's transaction. A repeat
/// returns the first copy.
pub(crate) async fn post_in<C: ConnectionTrait>(
    txn: &C,
    conversation_id: &str,
    sender: &str,
    hops: u32,
    request: SendEntryRequest,
    now: DateTime<FixedOffset>,
) -> Result<Sent, ApiError> {
    if let Some(sent) = repeat_of(txn, conversation_id, sender, &request.message_id).await? {
        return Ok(sent);
    }
    let outgoing = validate_send(request)?;
    fan_out(txn, conversation_id, sender, hops, &outgoing, now).await
}

/// Serializes the writes of one conversation; call first in the transaction.
pub(crate) async fn lock(
    txn: &sea_orm::DatabaseTransaction,
    conversation_id: &str,
) -> Result<(), sea_orm::DbErr> {
    lock_conversation(txn, conversation_id).await
}

/// The card with this id in the owner's copy of the conversation.
pub(crate) async fn card_in<C: ConnectionTrait>(
    db: &C,
    owner_id: &str,
    conversation_id: &str,
    approval_id: &str,
) -> Result<Option<ApprovalRequest>, ApiError> {
    let row = inbox_entry::Entity::find()
        .filter(super::deletion::visible_entries())
        .filter(inbox_entry::Column::InboxId.eq(owner_id))
        .filter(inbox_entry::Column::ConversationId.eq(conversation_id))
        .filter(inbox_entry::Column::MessageId.eq(approval_id))
        .one(db)
        .await?;
    Ok(row
        .and_then(|row| row.envelope.get("body")?.get("approval").cloned())
        .and_then(|card| serde_json::from_value(card).ok()))
}
