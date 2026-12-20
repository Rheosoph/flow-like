use super::{
    fixture::{at, conversation, database, delivery, insert_bot, message, recipient},
    ledger::{enqueue_in, recover_in},
    stranded::notice_in,
};
use crate::{
    entity::{bot_turn, inbox_entry},
    routes::inbox::delivery::BotRecipient,
};
use flow_like_types::{
    bot::BotLocation,
    bot_turn::{
        ERROR_QUEUE_EXPIRED, QUEUED_EXPIRY_SECS, failure_message_id, reply_message_id, turn_id,
    },
    inbox::ConversationKind,
};
use sea_orm::{ColumnTrait, ConnectionTrait, DatabaseConnection, EntityTrait, QueryFilter};
use serde_json::json;

const ROOM: &str = "c1";
const BOT: &str = "bot_penny";
const MEMBERS: [&str; 3] = ["user-a", "user-f", BOT];

async fn room(encryption: &str, penny: BotRecipient) -> DatabaseConnection {
    let db = database().await;
    insert_bot(&db, BOT, "user-f", "DESKTOP").await;
    conversation(&db, ROOM, "GROUP", encryption, &MEMBERS).await;
    message(
        &db,
        ROOM,
        "m1",
        "user-a",
        1,
        json!({ "text": "@Penny what is left of the Q1 hiring budget?", "hops": 0 }),
        &MEMBERS,
    )
    .await;
    db.execute_unprepared(r#"UPDATE public."Conversation" SET "lastSeq" = 1"#)
        .await
        .unwrap();
    enqueue_in(&db, &delivery(ConversationKind::Group, vec![penny]), at(1))
        .await
        .unwrap();
    db
}

fn asked() -> BotRecipient {
    let mut penny = recipient(BOT, "user-f", BotLocation::Desktop);
    penny.mentioned = true;
    penny
}

async fn expire(db: &DatabaseConnection) -> bot_turn::Model {
    let recovered = recover_in(db, at(QUEUED_EXPIRY_SECS + 100)).await.unwrap();
    assert_eq!(recovered.expired, 1);
    assert_eq!(recovered.stranded, vec![turn_id(BOT, "m1")]);
    bot_turn::Entity::find_by_id(turn_id(BOT, "m1"))
        .one(db)
        .await
        .unwrap()
        .unwrap()
}

async fn notices(db: &DatabaseConnection) -> usize {
    inbox_entry::Entity::find()
        .filter(inbox_entry::Column::MessageId.eq(failure_message_id(BOT, "m1")))
        .all(db)
        .await
        .unwrap()
        .len()
}

#[tokio::test]
async fn a_desktop_bot_offline_for_an_hour_tells_the_room_it_wont_answer() {
    let db = room("PLAIN", asked()).await;
    let turn = expire(&db).await;
    assert_eq!(turn.error_code.as_deref(), Some(ERROR_QUEUE_EXPIRED));

    let sent = notice_in(&db, &turn, at(QUEUED_EXPIRY_SECS + 101))
        .await
        .unwrap()
        .unwrap();
    let body = &sent.entry.envelope["body"];
    assert_eq!(sent.entry.sender_id, BOT);
    assert_eq!(body["reply_to"], "m1");
    assert_eq!(body["error"]["code"], ERROR_QUEUE_EXPIRED);
    assert!(
        body["text"]
            .as_str()
            .unwrap()
            .contains("the computer I run on was offline")
    );
    assert!(sent.wake.iter().any(|person| person == "user-a"));

    let posted = notices(&db).await;
    assert!(posted > 0);
    notice_in(&db, &turn, at(QUEUED_EXPIRY_SECS + 102))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(notices(&db).await, posted);
}

#[tokio::test]
async fn a_bot_that_only_read_along_stays_quiet_when_its_turn_expires() {
    let mut reader = recipient(BOT, "user-f", BotLocation::Desktop);
    reader.read_along = true;
    let db = room("PLAIN", reader).await;
    let turn = expire(&db).await;
    assert!(
        notice_in(&db, &turn, at(QUEUED_EXPIRY_SECS + 101))
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(notices(&db).await, 0);
}

#[tokio::test]
async fn the_server_posts_no_notice_into_an_end_to_end_room() {
    let db = room("E2E", asked()).await;
    let turn = expire(&db).await;
    assert!(
        notice_in(&db, &turn, at(QUEUED_EXPIRY_SECS + 101))
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(notices(&db).await, 0);
}

#[tokio::test]
async fn a_bot_that_answered_after_all_gets_no_notice() {
    let db = room("PLAIN", asked()).await;
    let turn = expire(&db).await;
    message(
        &db,
        ROOM,
        &reply_message_id(BOT, "m1"),
        BOT,
        2,
        json!({ "text": "About €180k.", "reply_to": "m1", "hops": 1 }),
        &MEMBERS,
    )
    .await;
    assert!(
        notice_in(&db, &turn, at(QUEUED_EXPIRY_SECS + 101))
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(notices(&db).await, 0);
}
