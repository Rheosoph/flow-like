//! Pushes for messages between people, grouped by conversation, and the per-person mute that
//! silences them. Only active members are told: a request's recipient hears nothing until they
//! accept. The mute lives in the person's own member row (`limits.muted`), next to
//! `limits.watching`; people use that row's limits for nothing else.

use super::{MEMBER_ACTIVE, active_member, model::InboxEntry, stored};
use crate::{
    bot_notify::text_of,
    entity::{conversation, conversation_member, sea_orm_active_enums::NotificationType, user},
    error::ApiError,
    middleware::jwt::AppUser,
    push_notifications::{
        DispatchNotificationInput, insert_notification_idempotent, push_stored_notification,
    },
    routes::user::identity::public_display_name,
    state::AppState,
};
use axum::{
    Extension, Json,
    extract::{Path, State},
};
use flow_like_types::{
    Result, Value,
    bot_notify::preview,
    inbox::{CallBody, ConversationKind, InboxEntryKind, PrincipalKind},
};
use sea_orm::{
    ColumnTrait, ConnectionTrait, DatabaseTransaction, DbErr, EntityTrait, QueryFilter,
    QuerySelect, sea_query::Expr,
};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

const MUTE_KEY: &str = "muted";
const WATCH_KEY: &str = "watching";
const NO_PREVIEW: &str = "Sent you a message";
const CALL_STARTED: &str = "Started a call";

fn mentions_recipient(entry: &InboxEntry, recipient: &str) -> bool {
    entry.envelope["enc"].as_str() == Some("none")
        && entry.envelope["body"]["mentions"]
            .as_array()
            .is_some_and(|mentions| {
                mentions
                    .iter()
                    .any(|value| value.as_str() == Some(recipient))
            })
}

fn notification_priority(
    entry: &InboxEntry,
    recipient: &str,
) -> flow_like_types::user_availability::NotificationPriority {
    use flow_like_types::user_availability::NotificationPriority;
    if InboxEntryKind::parse(&entry.kind) == Some(InboxEntryKind::Call) {
        return NotificationPriority::Call;
    }
    if mentions_recipient(entry, recipient) {
        return NotificationPriority::Mention;
    }
    NotificationPriority::Routine
}

pub(crate) fn is_muted(limits: Option<&Value>) -> bool {
    flag(limits, MUTE_KEY)
}

fn flag(limits: Option<&Value>, key: &str) -> bool {
    limits
        .and_then(|limits| limits.get(key))
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

/// Whether the member only watches the conversation: a bot owner seated beside their bot, who
/// hears of a message only when it names them.
pub(crate) fn is_watching(limits: Option<&Value>) -> bool {
    flag(limits, WATCH_KEY)
}

/// `limits` with `key` set, or removed when `on` is false; `None` once nothing is left.
fn with_flag(limits: Option<&Value>, key: &str, on: bool) -> Option<Value> {
    let mut object = limits
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    if on {
        object.insert(key.to_string(), Value::Bool(true));
    } else {
        object.remove(key);
    }
    (!object.is_empty()).then_some(Value::Object(object))
}

/// The people a message from `sender` pushes to: active, unmuted members other than the sender.
/// A watching member is told only when `mentions` names them. `members` are every row of the
/// conversation, pending and declined ones included.
fn push_targets_for(
    members: &[conversation_member::Model],
    sender: &str,
    mentions: impl Fn(&str) -> bool,
) -> Vec<String> {
    members
        .iter()
        .filter(|member| {
            member.left_at.is_none()
                && member.status == MEMBER_ACTIVE
                && member.principal_id != sender
                && PrincipalKind::parse(&member.principal_kind) == Some(PrincipalKind::User)
                && !is_muted(member.limits.as_ref())
                && (!is_watching(member.limits.as_ref()) || mentions(&member.principal_id))
        })
        .map(|member| member.principal_id.clone())
        .collect()
}

/// [`push_targets_for`] for a message that names nobody.
#[cfg(test)]
pub(crate) fn push_targets(members: &[conversation_member::Model], sender: &str) -> Vec<String> {
    push_targets_for(members, sender, |_| false)
}

/// Whether `user_id` only watches the conversation.
pub(crate) async fn is_watching_in<C: ConnectionTrait>(
    db: &C,
    conversation_id: &str,
    user_id: &str,
) -> Result<bool> {
    let member = conversation_member::Entity::find()
        .filter(conversation_member::Column::ConversationId.eq(conversation_id))
        .filter(conversation_member::Column::PrincipalId.eq(user_id))
        .filter(conversation_member::Column::PrincipalKind.eq(stored(PrincipalKind::User.as_str())))
        .filter(active_member())
        .one(db)
        .await?;
    Ok(member.is_some_and(|member| is_watching(member.limits.as_ref())))
}

/// Makes `user_id` a watching member of the conversation, keeping any other limit they hold, and
/// returns whether their row changed.
pub(crate) async fn mark_watching<C: ConnectionTrait>(
    db: &C,
    conversation_id: &str,
    user_id: &str,
) -> Result<bool, ApiError> {
    let Some(member) = conversation_member::Entity::find()
        .filter(conversation_member::Column::ConversationId.eq(conversation_id))
        .filter(conversation_member::Column::PrincipalId.eq(user_id))
        .filter(conversation_member::Column::PrincipalKind.eq(stored(PrincipalKind::User.as_str())))
        .filter(active_member())
        .one(db)
        .await?
    else {
        return Ok(false);
    };
    if is_watching(member.limits.as_ref()) {
        return Ok(false);
    }
    let limits = with_flag(member.limits.as_ref(), WATCH_KEY, true);
    conversation_member::Entity::update_many()
        .col_expr(conversation_member::Column::Limits, Expr::value(limits))
        .filter(conversation_member::Column::ConversationId.eq(conversation_id))
        .filter(conversation_member::Column::PrincipalId.eq(user_id))
        .filter(conversation_member::Column::PrincipalKind.eq(stored(PrincipalKind::User.as_str())))
        .exec(db)
        .await?;
    Ok(true)
}

fn stable_id(recipient: &str, message_id: &str) -> String {
    let digest = blake3::hash(format!("{recipient}\0{message_id}").as_bytes()).to_hex();
    format!("pm-{}", &digest[..32])
}

pub(crate) fn chat_link(conversation_id: &str) -> String {
    format!(
        "/bots?conversation={}",
        urlencoding::encode(conversation_id)
    )
}

fn call_link(conversation_id: &str, message_id: &str) -> String {
    format!(
        "{}&call={}",
        chat_link(conversation_id),
        urlencoding::encode(message_id)
    )
}

pub(crate) fn group_key(conversation_id: &str) -> String {
    format!("chat:{conversation_id}")
}

async fn sender_name<C: ConnectionTrait>(db: &C, sender: &str) -> Result<String, DbErr> {
    Ok(user::Entity::find_by_id(sender)
        .select_only()
        .column(user::Column::Name)
        .column(user::Column::PreferredUsername)
        .into_tuple::<(Option<String>, Option<String>)>()
        .one(db)
        .await?
        .and_then(|(name, preferred)| {
            public_display_name(name.as_deref(), preferred.as_deref(), None)
        })
        .unwrap_or_else(|| "Someone".to_string()))
}

fn push_body(entry: &InboxEntry) -> Option<String> {
    match InboxEntryKind::parse(&entry.kind)? {
        InboxEntryKind::Message => {
            let text = preview(&text_of(Some(&entry.envelope)));
            Some(if text.is_empty() {
                NO_PREVIEW.to_string()
            } else {
                text
            })
        }
        InboxEntryKind::Call => {
            let body = entry.envelope.get("body")?;
            (CallBody::parse(body) == Ok(CallBody::Started)).then(|| CALL_STARTED.to_string())
        }
        _ => None,
    }
}

/// One recipient's notification of a person's message, under an id stable per recipient and
/// message, so a repeat notifies once.
pub(crate) struct Notice {
    pub(crate) id: String,
    pub(crate) input: DispatchNotificationInput,
}

/// The notifications of a person's message, or the start of their call: one for each other
/// active, unmuted person of its conversation.
async fn message_notices<C: ConnectionTrait>(
    db: &C,
    entry: &InboxEntry,
) -> Result<Vec<Notice>, DbErr> {
    let Some(body) = push_body(entry) else {
        return Ok(Vec::new());
    };
    let link = if InboxEntryKind::parse(&entry.kind) == Some(InboxEntryKind::Call) {
        call_link(&entry.conversation_id, &entry.message_id)
    } else {
        chat_link(&entry.conversation_id)
    };
    let members = conversation_member::Entity::find()
        .filter(conversation_member::Column::ConversationId.eq(entry.conversation_id.as_str()))
        .all(db)
        .await?;
    let from_person = members.iter().any(|member| {
        member.principal_id == entry.sender_id
            && PrincipalKind::parse(&member.principal_kind) == Some(PrincipalKind::User)
    });
    let targets = push_targets_for(&members, &entry.sender_id, |user| {
        mentions_recipient(entry, user)
    });
    if !from_person || targets.is_empty() {
        return Ok(Vec::new());
    }
    let room = conversation::Entity::find_by_id(entry.conversation_id.as_str())
        .one(db)
        .await?
        .filter(|row| ConversationKind::parse(&row.kind) == Some(ConversationKind::Group))
        .and_then(|row| row.title);
    let name = sender_name(db, &entry.sender_id).await?;
    let title = match room {
        Some(room) => format!("{name} in {room}"),
        None => name,
    };
    Ok(targets
        .iter()
        .map(|recipient| Notice {
            id: stable_id(recipient, &entry.message_id),
            input: DispatchNotificationInput {
                notification_priority: notification_priority(entry, recipient),
                bot_context: None,
                user_id: recipient.clone(),
                app_id: None,
                title: title.clone(),
                description: Some(body.clone()),
                icon: None,
                image: None,
                link: Some(link.clone()),
                notification_type: NotificationType::System,
                source_run_id: Some(group_key(&entry.conversation_id)),
                source_node_id: Some(entry.message_id.clone()),
            },
        })
        .collect())
}

/// Pushes a person's message, or the start of their call, to the other active, unmuted people of
/// its conversation. A repeat of the same entry notifies once. Returns how many people were told.
#[cfg(test)]
pub(crate) async fn notify_message<C: ConnectionTrait>(
    db: &C,
    sink: &dyn crate::bot_notify::NoticeSink,
    entry: &InboxEntry,
) -> Result<usize> {
    let notices = message_notices(db, entry).await?;
    let told = notices.len();
    for notice in notices {
        sink.send(&notice.id, notice.input).await?;
    }
    Ok(told)
}

/// Writes the notifications of a person's send inside the send's transaction, in one savepoint:
/// they commit exactly when the message does, and a failure is logged and undone without
/// failing the send. A conflict is returned so the send reruns. Push the result with
/// [`push_recorded`] once the send committed.
pub(crate) async fn record_in(
    txn: &DatabaseTransaction,
    entry: &InboxEntry,
) -> Result<Vec<Notice>, DbErr> {
    if push_body(entry).is_none() {
        return Ok(Vec::new());
    }
    let sent = entry.clone();
    let recorded = crate::db::savepoint::<_, _, DbErr>(txn, |sp| {
        Box::pin(async move {
            let notices = message_notices(sp, &sent).await?;
            for notice in &notices {
                insert_notification_idempotent(sp, &notice.id, &notice.input).await?;
            }
            Ok(notices)
        })
    })
    .await?;
    Ok(recorded.unwrap_or_else(|error| {
        tracing::warn!(%error, conversation_id = %entry.conversation_id, "Failed to push a person's message");
        Vec::new()
    }))
}

/// Pushes what [`record_in`] wrote to every recipient at once. Best effort: a message stands
/// without its push.
pub(crate) async fn push_recorded(state: &AppState, conversation_id: &str, notices: &[Notice]) {
    futures::future::join_all(notices.iter().map(|notice| async move {
        if let Err(error) = push_stored_notification(state, &notice.id, &notice.input).await {
            tracing::warn!(%error, conversation_id, "Failed to push a person's message");
        }
    }))
    .await;
}

#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct SetMuteRequest {
    pub muted: bool,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct MuteState {
    pub conversation_id: String,
    pub muted: bool,
}

pub(crate) async fn set_muted_in<C: ConnectionTrait>(
    db: &C,
    conversation_id: &str,
    sub: &str,
    muted: bool,
) -> Result<u64, ApiError> {
    let Some(member) = conversation_member::Entity::find()
        .filter(conversation_member::Column::ConversationId.eq(conversation_id))
        .filter(conversation_member::Column::PrincipalId.eq(sub))
        .filter(conversation_member::Column::PrincipalKind.eq(stored(PrincipalKind::User.as_str())))
        .filter(active_member())
        .one(db)
        .await?
    else {
        return Ok(0);
    };
    let limits = with_flag(member.limits.as_ref(), MUTE_KEY, muted);
    Ok(conversation_member::Entity::update_many()
        .col_expr(conversation_member::Column::Limits, Expr::value(limits))
        .filter(conversation_member::Column::ConversationId.eq(conversation_id))
        .filter(conversation_member::Column::PrincipalId.eq(sub))
        .filter(conversation_member::Column::PrincipalKind.eq(stored(PrincipalKind::User.as_str())))
        .filter(active_member())
        .exec(db)
        .await?
        .rows_affected)
}

#[utoipa::path(
    patch,
    path = "/inbox/conversations/{conversation_id}/mute",
    tag = "Inbox",
    params(("conversation_id" = String, Path, description = "The conversation")),
    request_body = SetMuteRequest,
    responses(
        (status = 200, description = "Whether the conversation is muted for you: a muted conversation sends you no push; messages still arrive and count as unread.", body = MuteState),
        (status = 401, description = "Not signed in"),
        (status = 404, description = "You are not in this conversation")
    ),
    security(("bearer_auth" = []))
)]
#[tracing::instrument(
    name = "PATCH /inbox/conversations/{conversation_id}/mute",
    skip(state, user, body)
)]
pub async fn set_mute(
    State(state): State<AppState>,
    Extension(user): Extension<AppUser>,
    Path(conversation_id): Path<String>,
    Json(body): Json<SetMuteRequest>,
) -> Result<Json<MuteState>, ApiError> {
    let sub = user.sub()?;
    if set_muted_in(&state.db, &conversation_id, &sub, body.muted).await? != 1 {
        return Err(super::conversation_not_found(&conversation_id));
    }
    super::wake(&state, [sub]).await;
    Ok(Json(MuteState {
        conversation_id,
        muted: body.muted,
    }))
}

#[cfg(test)]
mod tests {
    use super::{mark_watching, record_in, set_muted_in};
    use crate::{
        db::{AsDbConflict, DbConflict, DbDialect, RetryPolicy, retry_transaction},
        entity::notification,
        error::ApiError,
        routes::inbox::{
            Reader,
            entries::person_send_in,
            fixture::{at, copies, database, group, text, user},
            view::conversations_for,
        },
    };
    use flow_like_types::inbox::ConversationEncryption;
    use sea_orm::{
        ConnectionTrait, DatabaseConnection, EntityTrait, QueryOrder, QuerySelect, TransactionTrait,
    };
    use std::sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
    };

    const NOTIFICATION_TABLE: &str = r#"CREATE TABLE public."Notification" (
        "id" TEXT PRIMARY KEY, "userId" TEXT NOT NULL, "appId" TEXT, "title" TEXT NOT NULL,
        "description" TEXT, "icon" TEXT, "link" TEXT, "read" INTEGER NOT NULL,
        "sourceRunId" TEXT, "sourceNodeId" TEXT, "createdAt" TEXT NOT NULL, "readAt" TEXT,
        "type" TEXT NOT NULL)"#;

    /// "room" of user-a, user-b and user-c; without `notifications`, every notification insert
    /// fails.
    async fn room(notifications: bool) -> DatabaseConnection {
        let db = database().await;
        if notifications {
            db.execute_unprepared(NOTIFICATION_TABLE).await.unwrap();
        }
        group(
            &db,
            "room",
            "user-a",
            &[user("user-b"), user("user-c")],
            ConversationEncryption::Plain,
        )
        .await;
        db
    }

    /// Every stored notification as (recipient, id).
    async fn notified(db: &DatabaseConnection) -> Vec<(String, String)> {
        notification::Entity::find()
            .select_only()
            .column(notification::Column::UserId)
            .column(notification::Column::Id)
            .order_by_asc(notification::Column::UserId)
            .into_tuple()
            .all(db)
            .await
            .unwrap()
    }

    fn recipients(rows: &[(String, String)]) -> Vec<&str> {
        rows.iter().map(|(user, _)| user.as_str()).collect()
    }

    #[tokio::test]
    async fn a_persons_send_commits_its_notifications_with_the_message() {
        let db = room(true).await;
        let txn = db.begin().await.unwrap();
        let (_, notices) = person_send_in(&txn, "room", "user-a", &text("m1"), at(1))
            .await
            .unwrap();
        assert_eq!(notices.len(), 2);
        txn.rollback().await.unwrap();
        assert!(copies(&db, "m1").await.is_empty());
        assert!(notified(&db).await.is_empty());

        let txn = db.begin().await.unwrap();
        let (sent, notices) = person_send_in(&txn, "room", "user-a", &text("m1"), at(1))
            .await
            .unwrap();
        txn.commit().await.unwrap();
        assert_eq!(copies(&db, "m1").await.len(), 3);
        let rows = notified(&db).await;
        assert_eq!(recipients(&rows), ["user-b", "user-c"]);
        let mut ids: Vec<&str> = notices.iter().map(|notice| notice.id.as_str()).collect();
        ids.sort();
        let mut stored: Vec<&str> = rows.iter().map(|(_, id)| id.as_str()).collect();
        stored.sort();
        assert_eq!(ids, stored);
        let input = &notices[0].input;
        assert_eq!(input.title, "Someone in room");
        assert_eq!(input.description.as_deref(), Some("m1"));
        assert_eq!(input.source_run_id.as_deref(), Some("chat:room"));
        assert_eq!(
            input.source_node_id.as_deref(),
            Some(sent.entry.message_id.as_str())
        );
    }

    #[tokio::test]
    async fn a_failed_notification_insert_leaves_the_send_committed() {
        let db = room(false).await;
        let outgoing = Arc::new(text("m1"));
        let (sent, notices) = retry_transaction(
            &db,
            DbDialect::Postgres,
            None,
            &RetryPolicy::default(),
            |txn| {
                let outgoing = outgoing.clone();
                Box::pin(
                    async move { person_send_in(txn, "room", "user-a", &outgoing, at(1)).await },
                )
            },
        )
        .await
        .unwrap();
        assert!(notices.is_empty());
        assert_eq!(sent.entry.message_id, "m1");
        assert_eq!(copies(&db, "m1").await.len(), 3);
    }

    #[tokio::test]
    async fn a_rerun_send_writes_each_notification_once() {
        let db = room(true).await;
        let outgoing = Arc::new(text("m1"));
        let attempts = AtomicU32::new(0);
        let (sent, notices) = retry_transaction(
            &db,
            DbDialect::Postgres,
            None,
            &RetryPolicy::default(),
            |txn| {
                let outgoing = outgoing.clone();
                let attempt = attempts.fetch_add(1, Ordering::Relaxed) + 1;
                Box::pin(async move {
                    let sent = person_send_in(txn, "room", "user-a", &outgoing, at(1)).await?;
                    if attempt == 1 {
                        return Err(ApiError::bad_request("lost the commit race")
                            .with_conflict(DbConflict::Serialization));
                    }
                    Ok(sent)
                })
            },
        )
        .await
        .unwrap();
        assert_eq!(attempts.load(Ordering::Relaxed), 2);
        assert_eq!(notices.len(), 2);
        assert_eq!(copies(&db, "m1").await.len(), 3);
        assert_eq!(recipients(&notified(&db).await), ["user-b", "user-c"]);

        let txn = db.begin().await.unwrap();
        let (_, repeated) = person_send_in(&txn, "room", "user-a", &outgoing, at(2))
            .await
            .unwrap();
        assert!(repeated.is_empty(), "a repeat of the send records nothing");
        let recorded_again = record_in(&txn, &sent.entry).await.unwrap();
        assert_eq!(recorded_again.len(), 2);
        txn.commit().await.unwrap();
        assert_eq!(recipients(&notified(&db).await), ["user-b", "user-c"]);
    }

    #[tokio::test]
    async fn the_list_flags_the_readers_watching_seat_and_a_mute_keeps_it() {
        let db = database().await;
        group(
            &db,
            "room",
            "user-a",
            &[user("user-b")],
            ConversationEncryption::Plain,
        )
        .await;
        assert!(mark_watching(&db, "room", "user-b").await.unwrap());
        assert!(!mark_watching(&db, "room", "user-b").await.unwrap());
        set_muted_in(&db, "room", "user-b", true).await.unwrap();
        let theirs = conversations_for(&db, &Reader::own("user-b"), None)
            .await
            .unwrap();
        assert!(theirs[0].watching && theirs[0].muted);
        set_muted_in(&db, "room", "user-b", false).await.unwrap();
        let theirs = conversations_for(&db, &Reader::own("user-b"), None)
            .await
            .unwrap();
        assert!(theirs[0].watching && !theirs[0].muted);
        let mine = conversations_for(&db, &Reader::own("user-a"), None)
            .await
            .unwrap();
        assert!(!mine[0].watching);
    }

    #[test]
    fn only_a_stored_call_or_recipient_mention_gets_a_focus_exception() {
        use flow_like_types::user_availability::NotificationPriority;
        let mut entry = super::InboxEntry {
            id: "copy".into(),
            message_id: "message".into(),
            conversation_id: "room".into(),
            sender_id: "sender".into(),
            kind: "message".into(),
            envelope: serde_json::json!({"v":1,"enc":"none","body":{"text":"Hello","mentions":["recipient"]}}),
            created_at: chrono::Utc::now().fixed_offset(),
            seq: Some(1),
            cursor: "cursor".into(),
        };
        assert_eq!(
            super::notification_priority(&entry, "recipient"),
            NotificationPriority::Mention
        );
        assert_eq!(
            super::notification_priority(&entry, "other"),
            NotificationPriority::Routine
        );
        entry.envelope["enc"] = "sealed".into();
        assert_eq!(
            super::notification_priority(&entry, "recipient"),
            NotificationPriority::Routine
        );
        entry.kind = "call".into();
        assert_eq!(
            super::notification_priority(&entry, "recipient"),
            NotificationPriority::Call
        );
    }

    #[test]
    fn notification_links_keep_identifiers_in_their_query_parameters() {
        assert_eq!(
            super::chat_link("room&call=other"),
            "/bots?conversation=room%26call%3Dother"
        );
        assert_eq!(
            super::call_link("room&call=other", "call#1?"),
            "/bots?conversation=room%26call%3Dother&call=call%231%3F"
        );
    }
}
