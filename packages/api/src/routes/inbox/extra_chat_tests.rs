use super::{
    INBOX_DIRECT_FIXED, Reader,
    approvals::{is_main_chat, is_owner_bot_direct},
    conversations::{
        EXTRA_CHAT_TITLE_MAX_CHARS, extra_chat_in, main_chat_is_open, rename_locked, start_direct,
        sync_own_bot_direct, validate_new_conversation,
    },
    deletion::delete_in,
    fixture::{assert_code, at, bot_principal, database, insert_bot, user},
    model::CreateConversationRequest,
    view::conversations_for,
};
use crate::{
    entity::{bot, conversation, inbox_entry, json_types::StringList},
    error::ApiError,
};
use axum::http::StatusCode;
use flow_like_types::inbox::{ConversationEncryption, direct_pair_key};
use sea_orm::{ColumnTrait, DatabaseConnection, EntityTrait, PaginatorTrait, QueryFilter};
use serde_json::json;

const OWNER: &str = "user-a";
const BOT: &str = "bot_1";

async fn own_bot(db: &DatabaseConnection) -> bot::Model {
    insert_bot(db, BOT, OWNER, "SERVER").await;
    bot::Entity::find_by_id(BOT).one(db).await.unwrap().unwrap()
}

async fn main_chat(db: &DatabaseConnection) -> String {
    start_direct(
        db,
        OWNER,
        &bot_principal(BOT),
        ConversationEncryption::Plain,
        at(1),
    )
    .await
    .unwrap()
}

async fn further_chat(
    db: &DatabaseConnection,
    bot: &bot::Model,
    id: &str,
    title: Option<&str>,
) -> String {
    extra_chat_in(db, id, OWNER, bot, title.map(str::to_string), at(2))
        .await
        .unwrap();
    id.to_string()
}

async fn rename(db: &DatabaseConnection, id: &str, title: Option<&str>) -> Result<bool, ApiError> {
    rename_locked(db, id, OWNER, title.map(str::to_string), at(3)).await
}

async fn title_of(db: &DatabaseConnection, id: &str) -> Option<String> {
    conversation::Entity::find_by_id(id)
        .one(db)
        .await
        .unwrap()
        .unwrap()
        .title
}

fn create_request(new_chat: bool, title: Option<&str>) -> CreateConversationRequest {
    serde_json::from_value(json!({
        "kind": "direct",
        "title": title,
        "members": [BOT],
        "new_chat": new_chat,
    }))
    .unwrap()
}

#[test]
fn a_direct_title_is_valid_only_for_a_further_chat() {
    let plan = validate_new_conversation(OWNER, create_request(true, Some("  Plans  "))).unwrap();
    assert_eq!(plan.title.as_deref(), Some("Plans"));
    assert!(validate_new_conversation(OWNER, create_request(false, Some("Plans"))).is_err());
    let plain = validate_new_conversation(OWNER, create_request(false, None)).unwrap();
    assert_eq!(plain.title, None);
}

#[tokio::test]
async fn further_chats_are_distinct_unkeyed_and_flagged() {
    let db = database().await;
    let bot = own_bot(&db).await;
    let main = main_chat(&db).await;
    let long = "x".repeat(EXTRA_CHAT_TITLE_MAX_CHARS + 20);
    let first = further_chat(&db, &bot, "extra-1", Some(&long)).await;
    let second = further_chat(&db, &bot, "extra-2", Some("  ")).await;
    assert_eq!(
        conversation::Entity::find()
            .filter(conversation::Column::DirectKey.is_null())
            .count(&db)
            .await
            .unwrap(),
        2
    );
    let listed = conversations_for(&db, &Reader::own(OWNER), None)
        .await
        .unwrap();
    let flag = |id: &str| {
        listed
            .iter()
            .find(|conversation| conversation.id == id)
            .map(|conversation| (conversation.extra_chat, conversation.title.clone()))
            .unwrap()
    };
    assert_eq!(flag(&main), (false, None));
    assert_eq!(
        flag(&first),
        (true, Some("x".repeat(EXTRA_CHAT_TITLE_MAX_CHARS)))
    );
    assert_eq!(flag(&second).0, true);
    let single = conversations_for(&db, &Reader::own(OWNER), Some(&first))
        .await
        .unwrap();
    assert!(single[0].extra_chat);
}

#[tokio::test]
async fn the_main_chat_is_open_until_it_is_missing_or_hidden() {
    let db = database().await;
    own_bot(&db).await;
    let key = direct_pair_key(OWNER, BOT);
    assert!(!main_chat_is_open(&db, OWNER, &key).await.unwrap());
    let main = main_chat(&db).await;
    assert!(main_chat_is_open(&db, OWNER, &key).await.unwrap());
    delete_in(&db, &main, OWNER, at(5)).await.unwrap();
    assert!(!main_chat_is_open(&db, OWNER, &key).await.unwrap());
}

#[tokio::test]
async fn predicates_tell_the_main_chat_from_any_owner_bot_direct() {
    let db = database().await;
    let bot = own_bot(&db).await;
    let main = main_chat(&db).await;
    let extra = further_chat(&db, &bot, "extra-1", None).await;
    let person = start_direct(
        &db,
        OWNER,
        &user("user-d"),
        ConversationEncryption::Plain,
        at(1),
    )
    .await
    .unwrap();
    let row = |id: String| {
        let db = db.clone();
        async move {
            conversation::Entity::find_by_id(id)
                .one(&db)
                .await
                .unwrap()
                .unwrap()
        }
    };
    let (main, extra, person) = (row(main).await, row(extra).await, row(person).await);
    assert!(is_main_chat(&main, OWNER, BOT));
    assert!(!is_main_chat(&extra, OWNER, BOT));
    assert!(is_owner_bot_direct(&db, &main, OWNER, BOT).await.unwrap());
    assert!(is_owner_bot_direct(&db, &extra, OWNER, BOT).await.unwrap());
    assert!(!is_owner_bot_direct(&db, &person, OWNER, BOT).await.unwrap());
    assert!(
        !is_owner_bot_direct(&db, &extra, "user-z", BOT)
            .await
            .unwrap()
    );
}

#[tokio::test]
async fn an_owner_renames_every_chat_with_their_bot_without_a_room_line_and_a_person_chat_stays_fixed()
 {
    let db = database().await;
    let bot = own_bot(&db).await;
    let main = main_chat(&db).await;
    let extra = further_chat(&db, &bot, "extra-1", Some("Old")).await;
    let person = start_direct(
        &db,
        OWNER,
        &user("user-d"),
        ConversationEncryption::Plain,
        at(1),
    )
    .await
    .unwrap();

    assert!(rename(&db, &extra, Some("New")).await.unwrap());
    assert!(!rename(&db, &extra, Some("New")).await.unwrap());
    assert!(rename(&db, &main, Some("Home")).await.unwrap());
    let titles = [title_of(&db, &extra).await, title_of(&db, &main).await];
    assert_eq!(titles, [Some("New".into()), Some("Home".into())]);
    assert_eq!(
        inbox_entry::Entity::find()
            .filter(inbox_entry::Column::Kind.eq("ROOM"))
            .count(&db)
            .await
            .unwrap(),
        0
    );
    let fixed = rename(&db, &person, Some("Nope")).await.unwrap_err();
    assert_code(&fixed, StatusCode::CONFLICT, INBOX_DIRECT_FIXED);
}

#[tokio::test]
async fn encryption_follows_the_bot_in_every_chat_with_its_owner() {
    let db = database().await;
    let mut bot = own_bot(&db).await;
    let main = main_chat(&db).await;
    let extra = further_chat(&db, &bot, "extra-1", None).await;
    let other_owner = start_direct(
        &db,
        "user-z",
        &bot_principal(BOT),
        ConversationEncryption::Plain,
        at(1),
    )
    .await
    .unwrap();
    bot.capabilities = StringList(vec!["encryption".into()]);
    assert!(sync_own_bot_direct(&db, &bot).await.unwrap());
    let encryption = |id: String| {
        let db = db.clone();
        async move {
            conversation::Entity::find_by_id(id)
                .one(&db)
                .await
                .unwrap()
                .unwrap()
                .encryption
        }
    };
    assert_eq!(encryption(main).await, "E2E");
    assert_eq!(encryption(extra).await, "E2E");
    assert_eq!(encryption(other_owner).await, "PLAIN");
    assert!(!sync_own_bot_direct(&db, &bot).await.unwrap());
}
