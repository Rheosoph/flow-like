//! Conversations as their reader sees them, in a constant number of statements however many
//! conversations there are: one for the conversations with their unread counts and newest
//! message ids, one for the active members, two for participant names, one for the newest messages.

use super::{
    MEMBER_ACTIVE, MEMBER_BLOCKED, MEMBER_DECLINED, MEMBER_PENDING, Reader, active_member,
    conversation_not_found,
    image::sign_images,
    model::{Conversation, ConversationMember, InboxEntry, PendingMember},
    requests, stored,
};
use crate::{
    entity::{conversation_member, inbox_entry},
    error::ApiError,
    state::AppState,
};
use chrono::{DateTime, FixedOffset};
use flow_like_types::inbox::InboxEntryKind;
use sea_orm::{
    ColumnTrait, Condition, ConnectionTrait, DbErr, EntityTrait, FromQueryResult, QueryFilter,
    Statement, Value,
};
use std::collections::{HashMap, HashSet};

/// The most conversations one list returns.
pub(super) const MAX_LISTED_CONVERSATIONS: u64 = 200;

#[derive(Debug, FromQueryResult)]
struct ConversationRow {
    id: String,
    kind: String,
    title: Option<String>,
    image: Option<String>,
    encryption: String,
    direct_key: Option<String>,
    created_by: String,
    created_at: DateTime<FixedOffset>,
    last_activity_at: DateTime<FixedOffset>,
    pinned_at: Option<DateTime<FixedOffset>>,
    history_cleared_at: Option<DateTime<FixedOffset>>,
    cleared_seq: Option<i64>,
    cleared_legacy_at: Option<DateTime<FixedOffset>>,
    unread_count: i64,
    last_entry_id: Option<String>,
}

/// Match the navigation badge's pinned list window and active human membership
/// without loading message envelopes, names, images or bot permissions.
pub(super) async fn person_unread_total<C: ConnectionTrait>(
    db: &C,
    reader: &str,
) -> Result<u64, DbErr> {
    #[derive(FromQueryResult)]
    struct BadgeRow {
        unread: i64,
        limits: Option<serde_json::Value>,
    }
    let unread =
        super::summary::unread_sql("$1", r#"p."conversationId""#, "$2", r#"p."lastReadAt""#);
    let sql = format!(
        r#"SELECT p.limits,
        CASE WHEN p."unreadCount" IS NULL THEN {unread} ELSE p."unreadCount" END AS unread
        FROM (
            SELECT m."conversationId", m."unreadCount", m."lastReadAt", m.limits
            FROM "ConversationMember" m
            JOIN "Conversation" c ON c.id = m."conversationId"
            LEFT JOIN "PinnedConversation" pc ON pc."principalId" = $1 AND pc."conversationId" = c.id
            WHERE m."principalId" = $1 AND m."leftAt" IS NULL AND m.status = 'ACTIVE' AND m."hiddenAt" IS NULL
            ORDER BY (pc."pinnedAt" IS NULL), pc."pinnedAt" DESC, c."lastActivityAt" DESC, c.id DESC
            LIMIT {MAX_LISTED_CONVERSATIONS}
        ) p
        WHERE (p."unreadCount" IS NULL OR p."unreadCount" > 0) AND EXISTS (
            SELECT 1 FROM "ConversationMember" other
            WHERE other."conversationId" = p."conversationId" AND other."principalId" <> $1
              AND other."principalKind" = 'USER' AND other.status = 'ACTIVE' AND other."leftAt" IS NULL
        )"#
    );
    let rows = BadgeRow::find_by_statement(Statement::from_sql_and_values(
        db.get_database_backend(),
        sql,
        [
            reader.into(),
            stored(InboxEntryKind::Message.as_str()).into(),
        ],
    ))
    .all(db)
    .await?;
    Ok(rows
        .into_iter()
        .filter(|row| !super::person_push::is_watching(row.limits.as_ref()))
        .map(|row| row.unread.max(0) as u64)
        .sum())
}

/// The reader's conversations: pinned ones first, newest pin first, then newest activity first,
/// so a pinned conversation never falls off the limit; with `only`, just that one if the reader
/// is an active member. Only people pin, so a bot's inbox lists no pins. Unread counts and newest
/// messages come from the membership ([`super::summary`]); a membership no write has summarized
/// yet is counted live, a range scan of the `(inboxId, conversationId, createdAt)` index.
fn conversations_statement(
    db: &impl ConnectionTrait,
    reader: &Reader,
    only: Option<&str>,
) -> Statement {
    let mut values: Vec<Value> = vec![
        reader.inbox.as_str().into(),
        stored(InboxEntryKind::Message.as_str()).into(),
    ];
    let mut filter = if only.is_none() {
        r#" AND m."hiddenAt" IS NULL"#.to_string()
    } else {
        String::new()
    };
    if let Some(conversation_id) = only {
        values.push(conversation_id.into());
        filter.push_str(&format!(r#" AND c."id" = ${}"#, values.len()));
    }
    let unread = super::summary::unread_sql("$1", r#"p."id""#, "$2", r#"p."lastReadAt""#);
    let newest = super::summary::newest_sql("$1", r#"p."id""#, "$2");
    let sql = format!(
        r#"SELECT p."id" AS id, p."kind" AS kind, p."title" AS title, p."image" AS image,
       p."encryption" AS encryption, p."directKey" AS direct_key,
       p."createdBy" AS created_by, p."createdAt" AS created_at,
       p."lastActivityAt" AS last_activity_at, p."pinnedAt" AS pinned_at, p."clearedAt" AS history_cleared_at,
       p."clearedSeq" AS cleared_seq, p."clearedLegacyAt" AS cleared_legacy_at,
       CASE WHEN p."unreadCount" IS NULL THEN {unread} ELSE p."unreadCount" END AS unread_count,
       CASE WHEN p."unreadCount" IS NULL THEN {newest} ELSE p."lastEntryId" END AS last_entry_id
FROM (
    SELECT c."id", c."kind", c."title", c."image", c."encryption", c."directKey", c."createdBy", c."createdAt",
           c."lastActivityAt", m."lastReadAt", m."clearedAt", m."clearedSeq", m."clearedLegacyAt",
           m."unreadCount", m."lastEntryId", pc."pinnedAt"
    FROM "ConversationMember" m
    JOIN "Conversation" c ON c."id" = m."conversationId"
    LEFT JOIN "PinnedConversation" pc
      ON pc."principalId" = $1 AND pc."conversationId" = c."id"
    WHERE m."principalId" = $1 AND m."leftAt" IS NULL AND m."status" = 'ACTIVE'{filter}
    ORDER BY (pc."pinnedAt" IS NULL), pc."pinnedAt" DESC, c."lastActivityAt" DESC, c."id" DESC
    LIMIT {MAX_LISTED_CONVERSATIONS}
) p
ORDER BY (p."pinnedAt" IS NULL), p."pinnedAt" DESC, p."lastActivityAt" DESC, p."id" DESC"#
    );
    Statement::from_sql_and_values(db.get_database_backend(), sql, values)
}

/// Conversations the reader is an active member of, with active members, the reader's unread
/// count and newest message.
pub(super) async fn conversations_for<C: ConnectionTrait>(
    db: &C,
    reader: &Reader,
    only: Option<&str>,
) -> Result<Vec<Conversation>, DbErr> {
    let rows = ConversationRow::find_by_statement(conversations_statement(db, reader, only))
        .all(db)
        .await?;
    if rows.is_empty() {
        return Ok(Vec::new());
    }
    let ids: Vec<String> = rows.iter().map(|row| row.id.clone()).collect();
    let ((mut members, mut pending, bot_owners), mut last_entries) = flow_like_types::tokio::try_join!(
        members_and_pending_by_conversation(db, &ids),
        entries_by_id(db, &reader.inbox, &rows),
    )?;
    let muted = flagged_conversations(reader, &members, super::person_push::is_muted);
    let watching = flagged_conversations(reader, &members, super::person_push::is_watching);
    mask_other_bot_limits(reader, &bot_owners, &mut members);
    Ok(rows
        .into_iter()
        .map(|row| Conversation {
            members: members.remove(&row.id).unwrap_or_default(),
            pending: pending
                .remove(&row.id)
                .map(|pending| {
                    if row.kind.eq_ignore_ascii_case("direct") {
                        requests::masked(pending)
                    } else {
                        pending
                    }
                })
                .unwrap_or_default(),
            muted: muted.contains(&row.id),
            watching: watching.contains(&row.id),
            pinned_at: row.pinned_at,
            history_cleared_at: row.history_cleared_at,
            unread_count: u64::try_from(row.unread_count).unwrap_or(0),
            last_entry: row
                .last_entry_id
                .as_deref()
                .and_then(|id| last_entries.remove(id)),
            extra_chat: row.direct_key.is_none() && row.kind.eq_ignore_ascii_case("direct"),
            kind: row.kind.to_ascii_lowercase(),
            encryption: row.encryption.to_ascii_lowercase(),
            id: row.id,
            title: row.title,
            image_url: None,
            image: row.image,
            created_by: row.created_by,
            created_at: row.created_at,
            last_activity_at: row.last_activity_at,
        })
        .collect())
}

fn flagged_conversations(
    reader: &Reader,
    members: &HashMap<String, Vec<ConversationMember>>,
    flagged: fn(Option<&serde_json::Value>) -> bool,
) -> HashSet<String> {
    if reader.owner.is_some() {
        return HashSet::new();
    }
    members
        .iter()
        .filter(|(_, members)| {
            members.iter().any(|member| {
                member.principal_id == reader.inbox && flagged(member.limits.as_ref())
            })
        })
        .map(|(id, _)| id.clone())
        .collect()
}

/// Fetches both active and pending/declined/blocked members in one `ConversationMember` scan,
/// resolves participant names by principal kind in parallel, and returns bot owners so
/// room-limit visibility needs no second `Bot` query.
async fn members_and_pending_by_conversation<C: ConnectionTrait>(
    db: &C,
    conversation_ids: &[String],
) -> Result<
    (
        HashMap<String, Vec<ConversationMember>>,
        HashMap<String, Vec<PendingMember>>,
        HashMap<String, String>,
    ),
    DbErr,
> {
    let all_rows = conversation_member::Entity::find()
        .filter(conversation_member::Column::ConversationId.is_in(conversation_ids.iter().cloned()))
        .filter(
            Condition::any()
                .add(active_member())
                .add(conversation_member::Column::Status.eq(MEMBER_PENDING))
                .add(conversation_member::Column::Status.eq(MEMBER_DECLINED))
                .add(conversation_member::Column::Status.eq(MEMBER_BLOCKED)),
        )
        .all(db)
        .await?;

    let mut active = Vec::new();
    let mut pending_rows = Vec::new();
    for member in all_rows {
        if member.left_at.is_none() && member.status == MEMBER_ACTIVE {
            active.push(member);
        } else if matches!(
            member.status.as_str(),
            MEMBER_PENDING | MEMBER_DECLINED | MEMBER_BLOCKED
        ) {
            pending_rows.push(member);
        }
    }
    active.sort_by(|a, b| {
        a.joined_at
            .cmp(&b.joined_at)
            .then_with(|| a.principal_id.cmp(&b.principal_id))
    });
    // Invitations without a time go last, as `ORDER BY "invitedAt"` puts NULLs.
    pending_rows.sort_by(|a, b| {
        a.invited_at
            .is_none()
            .cmp(&b.invited_at.is_none())
            .then_with(|| a.invited_at.cmp(&b.invited_at))
            .then_with(|| a.principal_id.cmp(&b.principal_id))
    });

    let mut user_ids: HashSet<&str> = HashSet::new();
    let mut bot_ids: HashSet<&str> = HashSet::new();
    let mut outside_ids: HashSet<&str> = HashSet::new();
    for member in &active {
        let id = member.principal_id.as_str();
        if id.starts_with(crate::bot_channels::OUTSIDE_REQUESTER_PREFIX) {
            outside_ids.insert(id);
        } else if member.principal_kind.eq_ignore_ascii_case("BOT") {
            bot_ids.insert(id);
        } else {
            user_ids.insert(id);
        }
    }
    let user_vec: Vec<&str> = user_ids.into_iter().collect();
    let bot_vec: Vec<&str> = bot_ids.into_iter().collect();
    let outside_vec: Vec<&str> = outside_ids.into_iter().collect();
    let (names, bot_owners) =
        crate::bot_host::history::sender_names_by_kind(db, &user_vec, &bot_vec, &outside_vec)
            .await?;

    let mut members: HashMap<String, Vec<ConversationMember>> = HashMap::new();
    for member in active {
        let conversation_id = member.conversation_id.clone();
        let name = names.get(&member.principal_id).cloned();
        let mut member = ConversationMember::from(member);
        member.name = name;
        members.entry(conversation_id).or_default().push(member);
    }
    let mut pending: HashMap<String, Vec<PendingMember>> = HashMap::new();
    for member in pending_rows {
        pending
            .entry(member.conversation_id.clone())
            .or_default()
            .push(member.into());
    }
    Ok((members, pending, bot_owners))
}

/// Room limits show only to the owner of the bot they limit; everyone else sees none.
fn mask_other_bot_limits(
    reader: &Reader,
    bot_owners: &HashMap<String, String>,
    members: &mut HashMap<String, Vec<ConversationMember>>,
) {
    let owner = reader.owner.as_deref().unwrap_or(&reader.inbox);
    for member in members.values_mut().flatten() {
        if member.limits.is_some()
            && bot_owners.get(&member.principal_id).map(String::as_str) != Some(owner)
        {
            member.limits = None;
        }
    }
}

/// The newest messages the rows name, from the reader's inbox, by entry id.
/// `last_entry_id` points to a `MESSAGE` entry, so checking `cleared` and the
/// reader's already-loaded clear boundaries in memory avoids correlated SQL subqueries.
async fn entries_by_id<C: ConnectionTrait>(
    db: &C,
    reader: &str,
    rows: &[ConversationRow],
) -> Result<HashMap<String, InboxEntry>, DbErr> {
    let mut boundaries: HashMap<&str, (Option<i64>, Option<DateTime<FixedOffset>>)> =
        HashMap::with_capacity(rows.len());
    let mut ids = Vec::new();
    for row in rows {
        if let Some(id) = row.last_entry_id.as_ref() {
            ids.push(id.clone());
            boundaries.insert(row.id.as_str(), (row.cleared_seq, row.cleared_legacy_at));
        }
    }
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    Ok(inbox_entry::Entity::find()
        .filter(inbox_entry::Column::Id.is_in(ids))
        .filter(inbox_entry::Column::InboxId.eq(reader))
        .all(db)
        .await?
        .into_iter()
        .filter(|entry| {
            if entry.cleared == Some(true) {
                return false;
            }
            if let Some(&(cleared_seq, cleared_legacy_at)) =
                boundaries.get(entry.conversation_id.as_str())
            {
                if let (Some(seq), Some(cs)) = (entry.seq, cleared_seq)
                    && seq <= cs
                {
                    return false;
                }
                if entry.seq.is_none()
                    && let Some(cla) = cleared_legacy_at
                    && entry.created_at <= cla
                {
                    return false;
                }
            }
            true
        })
        .map(|row| (row.id.clone(), InboxEntry::from(row)))
        .collect())
}

/// One conversation as `reader` sees it, if they are an active member.
pub(super) async fn conversation_for<C: ConnectionTrait>(
    db: &C,
    reader: &Reader,
    conversation_id: &str,
) -> Result<Option<Conversation>, DbErr> {
    Ok(conversations_for(db, reader, Some(conversation_id))
        .await?
        .into_iter()
        .next())
}

/// [`conversation_for`] with its picture's link, a conversation the reader is not in reading as
/// missing.
pub(super) async fn visible_conversation(
    state: &AppState,
    reader: &Reader,
    conversation_id: &str,
) -> Result<Conversation, ApiError> {
    let mut conversation = conversation_for(&state.db, reader, conversation_id)
        .await?
        .ok_or_else(|| conversation_not_found(conversation_id))?;
    sign_images(state, std::slice::from_mut(&mut conversation)).await;
    Ok(conversation)
}
