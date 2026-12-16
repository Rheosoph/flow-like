//! A publish stores a copy for each authorized recipient. A connection only signals that a
//! replay may be due. Every read selects the recipient's rows for the current channel revision.

use crate::{
    db::coordination::coordinate,
    entity::app_realtime_message::{ActiveModel, Column, Entity, Model},
    error::ApiError,
    state::AppState,
};
use chrono::Utc;
use futures_util::{StreamExt, stream};
use sea_orm::{
    ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter, QueryOrder, QuerySelect, Set,
    sea_query::OnConflict,
};
use serde_json::{Value, json};
use std::collections::HashMap;

const RETAINED: i64 = 256;
const TTL_SECS: i64 = 3600;
const PAGE: usize = 32;

pub(super) async fn publish(
    state: &AppState,
    app_id: &str,
    channel: &str,
    recipients: &[String],
    sender: Value,
    data: Value,
) -> Result<(), ApiError> {
    let mut recipients = recipients.to_vec();
    recipients.sort_unstable();
    recipients.dedup();
    if recipients.is_empty() {
        return Ok(());
    }

    let app = app_id.to_owned();
    let scope = channel.to_owned();
    let targets = recipients.clone();
    let message = json!({
        "id": flow_like_types::create_id(),
        "sender": sender,
        "timestamp": Utc::now().timestamp_millis(),
        "data": data,
    })
    .to_string();
    state
        .transaction(move |txn| {
            let app = app.clone();
            let scope = scope.clone();
            let targets = targets.clone();
            let message = message.clone();
            Box::pin(async move {
                // A later cursor must never commit before an earlier one. Take the write
                // intent before reading heads, including on the very first publication.
                coordinate(txn, "app-realtime", &[&app, &scope]).await?;
                append(
                    txn,
                    &app,
                    &scope,
                    &targets,
                    &message,
                    Utc::now().timestamp(),
                )
                .await
            })
        })
        .await?;

    let wakeups: Vec<_> = recipients
        .iter()
        .map(|sub| state.channels.publish_app_wakeup(channel, sub))
        .collect();
    stream::iter(wakeups)
        .buffer_unordered(8)
        .collect::<Vec<_>>()
        .await;
    Ok(())
}

async fn append(
    db: &impl ConnectionTrait,
    app_id: &str,
    channel: &str,
    recipients: &[String],
    message: &str,
    now: i64,
) -> Result<(), ApiError> {
    let heads: HashMap<String, i64> = Entity::find()
        .select_only()
        .column(Column::UserId)
        .column_as(Column::Sequence.max(), "head")
        .filter(Column::AppId.eq(app_id))
        .filter(Column::Channel.eq(channel))
        .filter(Column::UserId.is_in(recipients.to_vec()))
        .group_by(Column::UserId)
        .into_tuple::<(String, i64)>()
        .all(db)
        .await?
        .into_iter()
        .collect();
    let copies = recipients.iter().map(|user| {
        let sequence = heads.get(user).copied().unwrap_or_default() + 1;
        ActiveModel {
            app_id: Set(app_id.to_owned()),
            channel: Set(channel.to_owned()),
            user_id: Set(user.clone()),
            slot: Set(sequence % RETAINED),
            sequence: Set(sequence),
            expires_at: Set(now + TTL_SECS),
            message: Set(message.to_owned()),
        }
    });
    Entity::insert_many(copies)
        .on_conflict(
            OnConflict::columns([Column::AppId, Column::Channel, Column::UserId, Column::Slot])
                .update_columns([Column::Sequence, Column::ExpiresAt, Column::Message])
                .to_owned(),
        )
        .exec_without_returning(db)
        .await?;
    Ok(())
}

pub(super) async fn poll(
    state: &AppState,
    app_id: &str,
    channel: &str,
    sub: &str,
    after: Option<&str>,
) -> Result<Value, ApiError> {
    replay(
        &state.db,
        app_id,
        channel,
        sub,
        after,
        Utc::now().timestamp(),
    )
    .await
}

/// A sweep can remove every row, so an old position alone could match a new publication
/// after numbering restarts. The message id identifies the exact row the client accepted.
fn parse_cursor(cursor: &str) -> Result<(i64, &str), ApiError> {
    if cursor == "0" {
        return Ok((0, ""));
    }
    let invalid = || ApiError::bad_request("Invalid realtime replay cursor");
    let (position, id) = cursor.split_once(':').ok_or_else(invalid)?;
    let position = position.parse::<i64>().map_err(|_| invalid())?;
    if position <= 0 || id.is_empty() || id.len() > 128 || id.chars().any(char::is_control) {
        return Err(invalid());
    }
    Ok((position, id))
}

async fn replay(
    db: &impl ConnectionTrait,
    app_id: &str,
    channel: &str,
    sub: &str,
    after: Option<&str>,
    now: i64,
) -> Result<Value, ApiError> {
    let scoped = Entity::find()
        .filter(Column::AppId.eq(app_id))
        .filter(Column::Channel.eq(channel))
        .filter(Column::UserId.eq(sub))
        .filter(Column::ExpiresAt.gt(now));
    if let Some(cursor) = after {
        let (position, id) = parse_cursor(cursor)?;
        let mut rows = scoped
            .clone()
            .filter(Column::Sequence.gte(position))
            .order_by_asc(Column::Sequence)
            .limit((PAGE + 2) as u64)
            .all(db)
            .await?;
        if position == 0 {
            let reset = rows.first().is_some_and(|row| row.sequence > 1);
            return page(rows, cursor, reset);
        }
        if let Some(previous) = rows.first()
            && previous.sequence == position
            && serde_json::from_str::<Value>(&previous.message)?["id"] == id
        {
            rows.remove(0);
            return page(rows, cursor, false);
        }
    }
    // A cold subscription or a cursor outside the retention window starts with recent state.
    let mut rows = scoped
        .order_by_desc(Column::Sequence)
        .limit(PAGE as u64)
        .all(db)
        .await?;
    rows.reverse();
    page(rows, "0", after.is_some())
}

fn page(mut rows: Vec<Model>, previous: &str, reset: bool) -> Result<Value, ApiError> {
    let more = rows.len() > PAGE;
    rows.truncate(PAGE);
    let mut cursor = previous.to_owned();
    let mut messages = Vec::with_capacity(rows.len());
    for row in rows {
        let message = serde_json::from_str::<Value>(&row.message)?;
        let id = message["id"].as_str().ok_or_else(|| {
            ApiError::internal_error(flow_like_types::anyhow!("Realtime message has no ID"))
        })?;
        cursor = format!("{}:{id}", row.sequence);
        messages.push(message);
    }
    Ok(json!({"messages": messages, "cursor": cursor, "more": more, "reset": reset}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use flow_like_types::tokio;
    use sea_orm::{ConnectOptions, Database, DatabaseConnection, PaginatorTrait};

    const MIGRATION: &str =
        include_str!("../../../../prisma/migrations/20261213140000_app_realtime/migration.sql");

    async fn database() -> DatabaseConnection {
        let db = Database::connect(
            ConnectOptions::new("sqlite::memory:")
                .max_connections(1)
                .clone(),
        )
        .await
        .unwrap();
        db.execute_unprepared("ATTACH DATABASE ':memory:' AS public")
            .await
            .unwrap();
        for ddl in MIGRATION.split(';').filter(|ddl| !ddl.trim().is_empty()) {
            db.execute_unprepared(
                &ddl.replace("CREATE TABLE ", "CREATE TABLE public.")
                    .replace("CREATE INDEX ", "CREATE INDEX public."),
            )
            .await
            .unwrap();
        }
        db
    }

    async fn send(db: &DatabaseConnection, users: &[&str], n: i64) {
        let message = json!({
            "id": format!("msg{n}"),
            "sender": {"type": "workflow", "id": "run"},
            "timestamp": 1000,
            "data": {"number": n},
        });
        append(
            db,
            "app",
            "channel",
            &users
                .iter()
                .map(|user| user.to_string())
                .collect::<Vec<_>>(),
            &message.to_string(),
            1,
        )
        .await
        .unwrap();
    }

    async fn read(db: &DatabaseConnection, user: &str, after: Option<&str>) -> Value {
        replay(db, "app", "channel", user, after, 2).await.unwrap()
    }

    #[test]
    fn both_migrations_create_the_same_tables_and_indexes() {
        let dsql = include_str!(
            "../../../../prisma/migrations-dsql/20261213140000_app_realtime/migration.sql"
        );
        assert_eq!(MIGRATION, dsql.replace("INDEX ASYNC", "INDEX"));
    }

    #[tokio::test]
    async fn replay_is_scoped_and_recipient_sequences_are_independent() {
        let db = database().await;
        send(&db, &["a"], 1).await;
        send(&db, &["a", "b"], 2).await;
        for (app, channel, user) in [
            ("other", "channel", "a"),
            ("app", "another", "b"),
            ("app", "channel", "c"),
        ] {
            let result = replay(&db, app, channel, user, None, 2).await.unwrap();
            assert_eq!(result["messages"], json!([]));
        }
        let a = read(&db, "a", None).await;
        let b = read(&db, "b", None).await;
        assert_eq!(a["messages"][1], b["messages"][0]);
        assert_eq!(a["cursor"], "2:msg2");
        assert_eq!(b["cursor"], "1:msg2");
        assert_eq!(b["messages"][0]["sender"]["type"], "workflow");
        assert_eq!(b["messages"][0]["data"]["number"], 2);
        assert_eq!(read(&db, "b", Some("1:msg2")).await["messages"], json!([]));
        assert!(
            replay(&db, "app", "channel", "a", Some("bad"), 2)
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn pages_follow_commit_order_even_with_tied_timestamps() {
        let db = database().await;
        let empty = read(&db, "a", None).await;
        for n in 1..=35 {
            send(&db, &["a"], n).await;
        }
        let page1 = read(&db, "a", empty["cursor"].as_str()).await;
        assert_eq!(page1["messages"][0]["id"], "msg1");
        assert_eq!(page1["more"], true);
        assert_eq!(page1["cursor"], "32:msg32");
        let page2 = read(&db, "a", page1["cursor"].as_str()).await;
        assert_eq!(page2["messages"].as_array().unwrap().len(), 3);
        assert_eq!(page2["messages"][0]["id"], "msg33");
        assert_eq!(page2["cursor"], "35:msg35");
        assert_eq!(page2["more"], false);
        let recent = read(&db, "a", None).await;
        assert_eq!(recent["messages"][0]["id"], "msg4");
        assert_eq!(recent["cursor"], page2["cursor"]);
        assert_eq!(recent["reset"], false);
    }

    #[tokio::test]
    async fn overflow_and_expiry_reset_old_cursors() {
        let db = database().await;
        for n in 1..=RETAINED + 1 {
            send(&db, &["a"], n).await;
        }
        assert_eq!(Entity::find().count(&db).await.unwrap(), RETAINED as u64);
        let gap = read(&db, "a", Some("1:msg1")).await;
        assert_eq!(gap["reset"], true);
        assert_eq!(gap["cursor"], "257:msg257");
        let expired = replay(
            &db,
            "app",
            "channel",
            "a",
            gap["cursor"].as_str(),
            1 + TTL_SECS,
        )
        .await
        .unwrap();
        assert_eq!(expired["messages"], json!([]));
        assert_eq!(expired["reset"], true);
        assert_eq!(expired["cursor"], "0");

        Entity::delete_many().exec(&db).await.unwrap();
        send(&db, &["a"], 300).await;
        let restarted = read(&db, "a", Some("1:msg1")).await;
        assert_eq!(restarted["reset"], true);
        assert_eq!(restarted["messages"][0]["id"], "msg300");
    }
}
