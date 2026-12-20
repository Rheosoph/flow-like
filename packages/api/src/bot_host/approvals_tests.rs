use super::{
    approvals::{
        BOT_APPROVAL_UNKNOWN, BOT_TURN_NOT_WAITING, Expired, GrantRows, SealedAnswer, answer_in,
        answer_sealed_in, cancel_in, expire_in, grant_in, list_grants, park_in, park_sealed_in,
        revoke_in, sweep_grants,
    },
    fixture::{
        assert_code, at, conversation, database, delivery, insert_bot, participant_wait, recipient,
    },
    ledger::{self, BOT_TURN_LEASE_LOST, ClaimRequest, claim_in, enqueue_in, recover_in},
};
use crate::{
    entity::{bot_decision_wait, bot_tool_grant, bot_turn, inbox_entry},
    routes::inbox::{
        approvals::{is_owner_chat, open_conversation, sealed_owner_chat},
        now_millis,
    },
};
use axum::http::StatusCode;
use chrono::{DateTime, Duration, FixedOffset};
use flow_like::flow::copilot::tool_grants::{
    GrantCheck, GrantStore, ParkedBatch, approval_request, check_call,
};
use flow_like_types::{
    bot::BotLocation,
    bot_message::{ApprovalRequest, ItemDecision},
    bot_turn::{STORED_CANCELLED, STORED_QUEUED, STORED_WAITING, TurnHostKind, turn_id},
    inbox::{ConversationKind, direct_pair_key},
    tool_grant::{
        APPROVAL_WAIT_DAYS, ApprovalAnswer, ApprovalDecision, ERROR_APPROVAL_EXPIRED,
        ERROR_APPROVAL_ITEM_UNKNOWN, SealedApprovalCard, ToolGrantKey, args_hash,
        sealed_approval_response_message_id,
    },
};
use sea_orm::{
    ColumnTrait, ConnectionTrait, DatabaseConnection, EntityTrait, PaginatorTrait, QueryFilter,
    sea_query::Expr,
};
use serde_json::{Value, json};
use std::{collections::BTreeMap, sync::Arc};

const OWNER: &str = "user-a";
const BOT: &str = "bot_1";
const HOST: &str = "server:1";

fn key(tool: &str, scope: &str) -> ToolGrantKey {
    ToolGrantKey {
        tool: tool.into(),
        scope: scope.into(),
    }
}

fn drop_args() -> Value {
    json!({ "index": "notes" })
}

async fn grants_db() -> DatabaseConnection {
    let db = database().await;
    db.execute_unprepared(
        r#"CREATE TABLE public."BotToolGrant" (
            "id" TEXT PRIMARY KEY, "botId" TEXT NOT NULL, "ownerId" TEXT NOT NULL,
            "tool" TEXT NOT NULL, "scope" TEXT NOT NULL, "grantedAt" TEXT NOT NULL,
            "grantedBy" TEXT NOT NULL, "expiresAt" TEXT, UNIQUE ("botId", "tool", "scope"))"#,
    )
    .await
    .unwrap();
    db
}

/// The owner's direct conversation with a bot whose turn for `m1` runs under `HOST`.
async fn running() -> (DatabaseConnection, bot_turn::Model) {
    let db = grants_db().await;
    insert_bot(&db, BOT, OWNER, "SERVER").await;
    conversation(&db, "c1", "DIRECT", "PLAIN", &[OWNER, BOT]).await;
    db.execute_unprepared(&format!(
        r#"UPDATE public."Conversation" SET "directKey" = '{}' WHERE "id" = 'c1'"#,
        direct_pair_key(OWNER, BOT)
    ))
    .await
    .unwrap();
    let mut target = recipient(BOT, OWNER, BotLocation::Server);
    target.conversation_id = "c1".into();
    target.trigger_message_id = "m1".into();
    enqueue_in(
        &db,
        &delivery(ConversationKind::Direct, vec![target]),
        at(1),
    )
    .await
    .unwrap();
    let now = now_millis();
    claim_in(
        &db,
        &ClaimRequest {
            turn_id: turn_id(BOT, "m1"),
            owner_id: None,
            host_kind: TurnHostKind::Server,
            host_id: HOST.into(),
            now,
        },
    )
    .await
    .unwrap()
    .unwrap();
    let turn = ledger::find(&db, &turn_id(BOT, "m1"), None)
        .await
        .unwrap()
        .unwrap();
    (db, turn)
}

fn card(turn: &bot_turn::Model) -> ApprovalRequest {
    approval_request(
        &turn.id,
        "knowledge_drop",
        &drop_args(),
        None,
        "Drops 'notes'.",
    )
}

async fn parked() -> (DatabaseConnection, bot_turn::Model, ApprovalRequest) {
    let (db, turn) = running().await;
    let card = card(&turn);
    park_in(&db, &turn, HOST, &card, "c1", now_millis())
        .await
        .unwrap();
    let turn = ledger::find(&db, &turn.id, None).await.unwrap().unwrap();
    (db, turn, card)
}

fn answer(card: &ApprovalRequest, decision: ApprovalDecision) -> ApprovalAnswer {
    ApprovalAnswer {
        approval_id: card.id.clone(),
        decision,
        items: Vec::new(),
        rest_of_run: false,
    }
}

async fn resolve(
    db: &DatabaseConnection,
    turn: &bot_turn::Model,
    card: &ApprovalRequest,
    decision: ApprovalDecision,
) -> Result<bot_turn::Model, crate::error::ApiError> {
    answer_in(
        db,
        OWNER,
        BOT,
        &turn.id,
        &answer(card, decision),
        "c1",
        now_millis(),
    )
    .await
    .map(|(turn, _)| turn)
}

fn rows(db: &DatabaseConnection) -> GrantRows<Arc<DatabaseConnection>> {
    GrantRows::new(Arc::new(db.clone()), BOT, OWNER)
}

#[tokio::test]
async fn approval_resume_clears_only_the_origin_rooms_older_dependency() {
    for newer in [false, true] {
        let (db, mut turn) = running().await;
        conversation(&db, "origin", "GROUP", "PLAIN", &[OWNER, BOT]).await;
        conversation(&db, "other", "GROUP", "PLAIN", &[OWNER, BOT]).await;
        bot_turn::Entity::update_many()
            .col_expr(bot_turn::Column::ConversationId, Expr::value("origin"))
            .filter(bot_turn::Column::Id.eq(&turn.id))
            .exec(&db)
            .await
            .unwrap();
        turn.conversation_id = "origin".into();
        let card = card(&turn);
        let now = now_millis();
        park_in(&db, &turn, HOST, &card, "c1", now).await.unwrap();
        let cutoff = now + Duration::seconds(2);
        participant_wait(
            &db,
            BOT,
            "origin",
            cutoff + Duration::seconds(if newer { 1 } else { -1 }),
        )
        .await;
        participant_wait(&db, BOT, "other", now).await;
        let (resumed, _) = answer_in(
            &db,
            OWNER,
            BOT,
            &turn.id,
            &answer(&card, ApprovalDecision::Once),
            "c1",
            cutoff,
        )
        .await
        .unwrap();
        assert_eq!(resumed.status, STORED_QUEUED);
        let origin = bot_decision_wait::Entity::find_by_id((BOT.into(), "origin".into()))
            .one(&db)
            .await
            .unwrap();
        assert_eq!(origin.is_some(), newer);
        assert!(
            bot_decision_wait::Entity::find_by_id((BOT.into(), "other".into()))
                .one(&db)
                .await
                .unwrap()
                .is_some()
        );
    }
}

#[tokio::test]
async fn a_grant_is_the_owners_alone_idempotent_and_listed_without_tokens() {
    let db = grants_db().await;
    insert_bot(&db, BOT, OWNER, "SERVER").await;
    insert_bot(&db, "bot_other", "user-b", "SERVER").await;
    let granted = now_millis();
    let first = grant_in(&db, OWNER, BOT, &key("code_run", "host:a.com"), granted)
        .await
        .unwrap();
    let again = grant_in(
        &db,
        OWNER,
        BOT,
        &key("code_run", "host:a.com"),
        granted + Duration::seconds(895),
    )
    .await
    .unwrap();
    assert_eq!(first, again);
    rows(&db).put("code_run", "once:abc").await.unwrap();
    assert_eq!(list_grants(&db, OWNER, BOT, false).await.unwrap().len(), 1);
    assert_eq!(list_grants(&db, OWNER, BOT, true).await.unwrap().len(), 2);

    for stranger in ["user-b", "user-c"] {
        assert_code(
            &list_grants(&db, stranger, BOT, false).await.unwrap_err(),
            StatusCode::NOT_FOUND,
            "NOT_FOUND",
        );
        assert!(
            grant_in(&db, stranger, BOT, &key("code_run", "*"), at(1))
                .await
                .is_err()
        );
        assert!(
            revoke_in(&db, stranger, BOT, &key("code_run", "host:a.com"))
                .await
                .is_err()
        );
    }
    assert!(list_grants(&db, OWNER, "bot_other", false).await.is_err());
    assert_eq!(bot_tool_grant::Entity::find().count(&db).await.unwrap(), 2);

    assert!(
        revoke_in(&db, OWNER, BOT, &key("code_run", "host:a.com"))
            .await
            .unwrap()
    );
    assert!(
        !revoke_in(&db, OWNER, BOT, &key("code_run", "host:a.com"))
            .await
            .unwrap()
    );
    for bad in [key("code run", "*"), key("code_run", "bogus")] {
        assert_eq!(
            grant_in(&db, OWNER, BOT, &bad, at(1))
                .await
                .unwrap_err()
                .status(),
            StatusCode::BAD_REQUEST
        );
    }
}

#[tokio::test]
async fn a_grant_covers_exactly_its_scope_for_the_core_lookup() {
    let db = grants_db().await;
    insert_bot(&db, BOT, OWNER, "SERVER").await;
    let store = rows(&db);
    assert_eq!(
        check_call(&store, "knowledge_drop", &drop_args(), None)
            .await
            .unwrap(),
        GrantCheck::Missing
    );
    grant_in(
        &db,
        OWNER,
        BOT,
        &key("knowledge_drop", "table:notes"),
        now_millis(),
    )
    .await
    .unwrap();
    assert_eq!(
        check_call(&store, "knowledge_drop", &drop_args(), None)
            .await
            .unwrap(),
        GrantCheck::Granted
    );
    assert_eq!(
        check_call(&store, "knowledge_drop", &json!({ "index": "other" }), None)
            .await
            .unwrap(),
        GrantCheck::Missing
    );
    let other_bot = GrantRows::new(Arc::new(db.clone()), "bot_x", OWNER);
    assert_eq!(
        check_call(&other_bot, "knowledge_drop", &drop_args(), None)
            .await
            .unwrap(),
        GrantCheck::Missing
    );
}

#[tokio::test]
async fn parking_posts_the_card_waits_without_a_lease_and_the_host_can_do_it_once() {
    let (db, turn) = running().await;
    let card = card(&turn);
    let sent = park_in(&db, &turn, HOST, &card, "c1", now_millis())
        .await
        .unwrap();
    assert_eq!(sent.entry.sender_id, BOT);
    let parked = ledger::find(&db, &turn.id, None).await.unwrap().unwrap();
    assert_eq!(parked.status, STORED_WAITING);
    assert_eq!(parked.reply_message_id.as_deref(), Some(card.id.as_str()));
    assert!(parked.lease_until.is_none() && parked.host_id.is_none());
    let entry = inbox_entry::Entity::find()
        .filter(inbox_entry::Column::MessageId.eq(card.id.as_str()))
        .filter(inbox_entry::Column::InboxId.eq(OWNER))
        .one(&db)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(entry.envelope["body"]["approval"]["tool"], "knowledge_drop");
    assert_eq!(entry.envelope["body"]["approval"]["scope"], "table:notes");
    assert_code(
        &park_in(&db, &turn, HOST, &card, "c1", now_millis())
            .await
            .unwrap_err(),
        StatusCode::CONFLICT,
        BOT_TURN_LEASE_LOST,
    );
}

#[tokio::test]
async fn a_host_that_lost_its_lease_cannot_park() {
    let (db, turn) = running().await;
    let card = card(&turn);
    assert_code(
        &park_in(&db, &turn, "server:other", &card, "c1", now_millis())
            .await
            .unwrap_err(),
        StatusCode::CONFLICT,
        BOT_TURN_LEASE_LOST,
    );
    let still = ledger::find(&db, &turn.id, None).await.unwrap().unwrap();
    assert_eq!(still.status, "RUNNING");
    assert_eq!(inbox_entry::Entity::find().count(&db).await.unwrap(), 0);
}

#[tokio::test]
async fn once_leaves_a_token_queues_the_turn_and_wakes_no_new_turn() {
    let (db, turn, card) = parked().await;
    let queued = resolve(&db, &turn, &card, ApprovalDecision::Once)
        .await
        .unwrap();
    assert_eq!(queued.status, STORED_QUEUED);
    assert!(queued.reply_message_id.is_none() && queued.lease_until.is_none());
    assert_eq!(bot_turn::Entity::find().count(&db).await.unwrap(), 1);
    assert!(
        list_grants(&db, OWNER, BOT, false)
            .await
            .unwrap()
            .is_empty()
    );
    let store = rows(&db);
    assert_eq!(
        check_call(&store, "knowledge_drop", &drop_args(), None)
            .await
            .unwrap(),
        GrantCheck::Once
    );
    assert_eq!(
        check_call(&store, "knowledge_drop", &drop_args(), None)
            .await
            .unwrap(),
        GrantCheck::Missing
    );
    let response = inbox_entry::Entity::find()
        .filter(inbox_entry::Column::InboxId.eq(OWNER))
        .filter(inbox_entry::Column::SenderId.eq(OWNER))
        .one(&db)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        response.envelope["body"]["approval_response"]["decision"],
        "once"
    );
    assert_eq!(response.envelope["body"]["reply_to"], card.id.as_str());
}

#[tokio::test]
async fn always_stores_a_grant_that_covers_the_next_call() {
    let (db, turn, card) = parked().await;
    resolve(&db, &turn, &card, ApprovalDecision::Always)
        .await
        .unwrap();
    let grants = list_grants(&db, OWNER, BOT, false).await.unwrap();
    assert_eq!(
        grants
            .iter()
            .map(|g| (g.tool.as_str(), g.scope.as_str()))
            .collect::<Vec<_>>(),
        [("knowledge_drop", "table:notes")]
    );
    let store = rows(&db);
    assert_eq!(
        check_call(&store, "knowledge_drop", &drop_args(), None)
            .await
            .unwrap(),
        GrantCheck::Granted
    );
}

#[tokio::test]
async fn an_answer_for_the_rest_of_the_run_leaves_a_turn_token_and_no_grant() {
    let (db, turn, card) = parked().await;
    let run = ApprovalAnswer {
        rest_of_run: true,
        ..answer(&card, ApprovalDecision::Once)
    };
    let (queued, _) = answer_in(&db, OWNER, BOT, &turn.id, &run, "c1", now_millis())
        .await
        .unwrap();
    assert_eq!(queued.status, STORED_QUEUED);
    assert!(
        list_grants(&db, OWNER, BOT, false)
            .await
            .unwrap()
            .is_empty()
    );
    let store = rows(&db);
    let allowance = format!("{}{}", flow_like_types::tool_grant::RUN_PREFIX, turn.id);
    assert!(
        store
            .has(flow_like_types::tool_grant::AUTO_APPROVE_TOOL, &allowance)
            .await
            .unwrap()
    );
    let other = format!("{}another-turn", flow_like_types::tool_grant::RUN_PREFIX);
    assert!(
        !store
            .has(flow_like_types::tool_grant::AUTO_APPROVE_TOOL, &other)
            .await
            .unwrap()
    );
    let response = inbox_entry::Entity::find()
        .filter(inbox_entry::Column::InboxId.eq(OWNER))
        .filter(inbox_entry::Column::SenderId.eq(OWNER))
        .one(&db)
        .await
        .unwrap()
        .unwrap();
    let body = &response.envelope["body"]["approval_response"];
    assert_eq!(body["decision"], "once");
    assert_eq!(body["rest_of_run"], true);
}

#[tokio::test]
async fn a_refusal_for_the_rest_of_the_run_allows_nothing() {
    let (db, turn, card) = parked().await;
    let refusal = ApprovalAnswer {
        rest_of_run: true,
        ..answer(&card, ApprovalDecision::Deny)
    };
    answer_in(&db, OWNER, BOT, &turn.id, &refusal, "c1", now_millis())
        .await
        .unwrap();
    let allowance = format!("{}{}", flow_like_types::tool_grant::RUN_PREFIX, turn.id);
    assert!(
        !rows(&db)
            .has(flow_like_types::tool_grant::AUTO_APPROVE_TOOL, &allowance)
            .await
            .unwrap()
    );
}

#[tokio::test]
async fn deny_leaves_a_refusal_the_resumed_run_is_told() {
    let (db, turn, card) = parked().await;
    let queued = resolve(&db, &turn, &card, ApprovalDecision::Deny)
        .await
        .unwrap();
    assert_eq!(queued.status, STORED_QUEUED);
    assert!(
        list_grants(&db, OWNER, BOT, false)
            .await
            .unwrap()
            .is_empty()
    );
    let store = rows(&db);
    assert_eq!(
        check_call(&store, "knowledge_drop", &drop_args(), None)
            .await
            .unwrap(),
        GrantCheck::Denied
    );
}

#[tokio::test]
async fn an_answer_needs_the_waiting_turn_its_card_and_its_owner() {
    let (db, turn, card) = parked().await;
    let wrong = ApprovalAnswer {
        approval_id: "ap-other".into(),
        decision: ApprovalDecision::Always,
        items: Vec::new(),
        rest_of_run: false,
    };
    let refused = answer_in(&db, OWNER, BOT, &turn.id, &wrong, "c1", now_millis())
        .await
        .unwrap_err();
    assert_code(&refused, StatusCode::CONFLICT, BOT_APPROVAL_UNKNOWN);
    assert!(
        answer_in(
            &db,
            "user-b",
            BOT,
            &turn.id,
            &answer(&card, ApprovalDecision::Always),
            "c1",
            now_millis()
        )
        .await
        .is_err()
    );
    assert!(list_grants(&db, OWNER, BOT, true).await.unwrap().is_empty());

    resolve(&db, &turn, &card, ApprovalDecision::Once)
        .await
        .unwrap();
    let again = resolve(&db, &turn, &card, ApprovalDecision::Always)
        .await
        .unwrap_err();
    assert_code(&again, StatusCode::CONFLICT, BOT_TURN_NOT_WAITING);
    assert!(
        list_grants(&db, OWNER, BOT, false)
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn cancelling_a_waiting_turn_posts_a_notice_after_the_approval() {
    let (db, turn, card) = parked().await;
    let (cancelled, sent) = cancel_in(&db, OWNER, BOT, &turn.id, now_millis())
        .await
        .unwrap();
    assert_eq!(cancelled.status, STORED_CANCELLED);
    let notice = sent.unwrap().entry;
    assert_eq!(notice.conversation_id, "c1");
    assert_eq!(notice.sender_id, BOT);
    assert_ne!(notice.message_id, card.id);
    assert!(notice.envelope["body"]["approval"].is_null());
    assert_eq!(
        notice.envelope["body"]["text"],
        "You cancelled this task. I no longer need your approval."
    );
    let stored_card = inbox_entry::Entity::find()
        .filter(inbox_entry::Column::InboxId.eq(OWNER))
        .filter(inbox_entry::Column::MessageId.eq(card.id.as_str()))
        .one(&db)
        .await
        .unwrap()
        .unwrap();
    assert!(notice.seq > stored_card.seq);
    assert!(notice.created_at > stored_card.created_at);
    assert_code(
        &resolve(&db, &turn, &card, ApprovalDecision::Once)
            .await
            .unwrap_err(),
        StatusCode::CONFLICT,
        BOT_TURN_NOT_WAITING,
    );
    assert!(
        cancel_in(&db, OWNER, BOT, &turn.id, now_millis())
            .await
            .is_err()
    );
}

#[tokio::test]
async fn cancelling_a_running_turn_posts_no_approval_notice() {
    let (db, turn) = running().await;
    let (cancelled, sent) = cancel_in(&db, OWNER, BOT, &turn.id, now_millis())
        .await
        .unwrap();
    assert_eq!(cancelled.status, STORED_CANCELLED);
    assert!(sent.is_none());
}

#[tokio::test]
async fn recovery_leaves_a_waiting_turn_alone_and_seven_days_cancel_it_with_a_notice() {
    let (db, turn, _) = parked().await;
    let long_after = now_millis() + Duration::days(30);
    recover_in(&db, long_after).await.unwrap();
    let waiting = ledger::find(&db, &turn.id, None).await.unwrap().unwrap();
    assert_eq!(waiting.status, STORED_WAITING);

    let now = now_millis();
    assert!(
        expire_in(&db, &waiting, Some("c1"), now)
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(
        ledger::find(&db, &turn.id, None)
            .await
            .unwrap()
            .unwrap()
            .status,
        STORED_WAITING
    );
    let eight_days_ago: DateTime<FixedOffset> = now - Duration::days(APPROVAL_WAIT_DAYS + 1);
    bot_turn::Entity::update_many()
        .col_expr(bot_turn::Column::UpdatedAt, Expr::value(eight_days_ago))
        .filter(bot_turn::Column::Id.eq(turn.id.as_str()))
        .exec(&db)
        .await
        .unwrap();
    let stale = ledger::find(&db, &turn.id, None).await.unwrap().unwrap();
    let notice = expire_in(&db, &stale, Some("c1"), now)
        .await
        .unwrap()
        .unwrap();
    assert!(
        notice.entry.envelope["body"]["text"]
            .as_str()
            .unwrap()
            .contains("seven days")
    );
    let ended = ledger::find(&db, &turn.id, None).await.unwrap().unwrap();
    assert_eq!(
        (ended.status.as_str(), ended.error_code.as_deref()),
        (STORED_CANCELLED, Some(ERROR_APPROVAL_EXPIRED))
    );
    let _ = Expired::default();
}

#[tokio::test]
async fn answer_tokens_older_than_a_day_are_ignored_and_swept() {
    let db = grants_db().await;
    insert_bot(&db, BOT, OWNER, "SERVER").await;
    let store = rows(&db);
    let hash = args_hash("knowledge_drop", &drop_args());
    store
        .put("knowledge_drop", &format!("once:{hash}"))
        .await
        .unwrap();
    store.put("knowledge_drop", "table:old").await.unwrap();
    let old: DateTime<FixedOffset> = now_millis() - Duration::hours(25);
    bot_tool_grant::Entity::update_many()
        .col_expr(bot_tool_grant::Column::GrantedAt, Expr::value(old))
        .exec(&db)
        .await
        .unwrap();
    let listed = store.list().await.unwrap();
    assert_eq!(
        listed.iter().map(|k| k.scope.as_str()).collect::<Vec<_>>(),
        ["table:old"]
    );
    assert_eq!(
        check_call(&store, "knowledge_drop", &drop_args(), None)
            .await
            .unwrap(),
        GrantCheck::Missing
    );
}

async fn set_expiry(db: &DatabaseConnection, at: Option<DateTime<FixedOffset>>) {
    bot_tool_grant::Entity::update_many()
        .col_expr(bot_tool_grant::Column::ExpiresAt, Expr::value(at))
        .exec(db)
        .await
        .unwrap();
}

async fn expiry(db: &DatabaseConnection) -> Option<DateTime<FixedOffset>> {
    bot_tool_grant::Entity::find()
        .one(db)
        .await
        .unwrap()
        .unwrap()
        .expires_at
}

#[tokio::test]
async fn a_grant_lapses_after_ninety_days_unused_and_a_use_slides_it_once_a_day() {
    let db = grants_db().await;
    insert_bot(&db, BOT, OWNER, "SERVER").await;
    let store = rows(&db);
    store.put("knowledge_drop", "table:notes").await.unwrap();
    let granted = expiry(&db).await.unwrap();
    assert!(granted > now_millis() + Duration::days(89));

    let args = drop_args();
    let used = || check_call(&store, "knowledge_drop", &args, None);
    assert_eq!(used().await.unwrap(), GrantCheck::Granted);
    assert_eq!(expiry(&db).await, Some(granted), "a use within a day waits");

    set_expiry(&db, Some(now_millis() + Duration::days(60))).await;
    assert_eq!(used().await.unwrap(), GrantCheck::Granted);
    assert!(expiry(&db).await.unwrap() > now_millis() + Duration::days(89));

    let lapsed = now_millis() - Duration::minutes(1);
    set_expiry(&db, Some(lapsed)).await;
    assert_eq!(used().await.unwrap(), GrantCheck::Missing);
    assert!(store.list().await.unwrap().is_empty());
    assert!(
        list_grants(&db, OWNER, BOT, true).await.unwrap().is_empty(),
        "the owner's list leaves lapsed grants out"
    );
    store
        .touch(&[flow_like::flow::copilot::tool_grants::GrantKey::new(
            "knowledge_drop",
            "table:notes",
        )])
        .await
        .unwrap();
    assert_eq!(
        expiry(&db).await,
        Some(lapsed),
        "a use never revives a grant"
    );

    assert_eq!(sweep_grants(&db, now_millis()).await.unwrap(), 1);
    assert_eq!(bot_tool_grant::Entity::find().count(&db).await.unwrap(), 0);
}

#[tokio::test]
async fn granting_again_renews_a_lapsed_grant_and_the_sweep_stamps_old_rows() {
    let db = grants_db().await;
    insert_bot(&db, BOT, OWNER, "SERVER").await;
    let store = rows(&db);
    store.put("knowledge_drop", "table:notes").await.unwrap();
    set_expiry(&db, Some(now_millis() - Duration::days(1))).await;
    let renewed = grant_in(
        &db,
        OWNER,
        BOT,
        &key("knowledge_drop", "table:notes"),
        now_millis(),
    )
    .await
    .unwrap();
    assert!(renewed.expires_at.is_some());
    assert_eq!(store.list().await.unwrap().len(), 1);

    set_expiry(&db, None).await;
    assert_eq!(
        store.list().await.unwrap().len(),
        1,
        "an unstamped row is live"
    );
    assert_eq!(sweep_grants(&db, now_millis()).await.unwrap(), 0);
    assert!(expiry(&db).await.unwrap() > now_millis() + Duration::days(89));
}

#[tokio::test]
async fn the_parked_card_names_who_woke_the_turn() {
    let (db, mut turn) = running().await;
    turn.requester_id = Some("user-c".into());
    let card = card(&turn);
    park_in(&db, &turn, HOST, &card, "c1", now_millis())
        .await
        .unwrap();
    let posted = crate::routes::inbox::approvals::card_in(&db, OWNER, "c1", &card.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(posted.requester_id.as_deref(), Some("user-c"));
    assert_eq!(posted.room, None);
}

#[tokio::test]
async fn an_expired_notification_cannot_approve_before_the_sweeper_runs() {
    let (db, turn, card) = parked().await;
    let now = turn.updated_at + Duration::days(APPROVAL_WAIT_DAYS);
    let error = answer_in(
        &db,
        OWNER,
        BOT,
        &turn.id,
        &answer(&card, ApprovalDecision::Once),
        "c1",
        now,
    )
    .await
    .unwrap_err();
    assert_code(&error, StatusCode::CONFLICT, ERROR_APPROVAL_EXPIRED);
    assert!(list_grants(&db, OWNER, BOT, true).await.unwrap().is_empty());
    let unchanged = ledger::find(&db, &turn.id, None).await.unwrap().unwrap();
    assert_eq!(unchanged.status, STORED_WAITING);
}

#[tokio::test]
async fn an_approval_answered_after_the_deadline_rebases_it_without_touching_the_state() {
    use crate::entity::bot_turn_checkpoint;
    let (db, turn, card) = parked().await;
    let state = json!({"version":1,"phase":"tools_in_flight"});
    let started = (now_millis() - Duration::hours(3)).timestamp_millis();
    super::recovery::ensure_metadata(&db, &turn).await.unwrap();
    bot_turn_checkpoint::Entity::update_many()
        .col_expr(bot_turn_checkpoint::Column::Revision, Expr::value(4))
        .col_expr(
            bot_turn_checkpoint::Column::StartedAtMs,
            Expr::value(started),
        )
        .col_expr(
            bot_turn_checkpoint::Column::DeadlineAtMs,
            Expr::value(started + 1_800_000),
        )
        .col_expr(
            bot_turn_checkpoint::Column::State,
            Expr::value(state.clone()),
        )
        .filter(bot_turn_checkpoint::Column::TurnId.eq(&turn.id))
        .exec(&db)
        .await
        .unwrap();
    let before = now_millis().timestamp_millis();
    resolve(&db, &turn, &card, ApprovalDecision::Once)
        .await
        .unwrap();
    let row = bot_turn_checkpoint::Entity::find_by_id(&turn.id)
        .one(&db)
        .await
        .unwrap()
        .unwrap();
    assert!(row.started_at_ms >= before);
    assert_eq!(
        row.deadline_at_ms,
        row.started_at_ms + super::worker::MAX_TURN_RUNTIME_MS
    );
    assert_eq!((row.revision, row.state), (4, state));
}

const DROPPED: [&str; 3] = ["notes", "pets", "birds"];

fn drop_of(index: &str) -> Value {
    json!({ "index": index })
}

fn item(index: &str, decision: ApprovalDecision) -> ItemDecision {
    ItemDecision {
        args_hash: args_hash("knowledge_drop", &drop_of(index)),
        decision,
    }
}

/// A turn parked behind one card for three drops.
async fn parked_batch() -> (DatabaseConnection, bot_turn::Model, ApprovalRequest) {
    let (db, turn) = running().await;
    let batch = ParkedBatch::new(&turn.id);
    for index in DROPPED {
        let description = format!("Drops '{index}'.");
        let card = approval_request(
            &turn.id,
            "knowledge_drop",
            &drop_of(index),
            None,
            &description,
        );
        batch.park(card, false);
    }
    let card = batch.card().unwrap();
    assert_eq!(card.items.len(), DROPPED.len());
    park_in(&db, &turn, HOST, &card, "c1", now_millis())
        .await
        .unwrap();
    let turn = ledger::find(&db, &turn.id, None).await.unwrap().unwrap();
    (db, turn, card)
}

async fn drop_check(db: &DatabaseConnection, index: &str) -> GrantCheck {
    check_call(&rows(db), "knowledge_drop", &drop_of(index), None)
        .await
        .unwrap()
}

#[tokio::test]
async fn an_answer_with_items_stores_each_decision() {
    let (db, turn, card) = parked_batch().await;
    let answer = ApprovalAnswer {
        items: vec![
            item("pets", ApprovalDecision::Always),
            item("birds", ApprovalDecision::Deny),
        ],
        ..answer(&card, ApprovalDecision::Once)
    };
    let (queued, sent) = answer_in(&db, OWNER, BOT, &turn.id, &answer, "c1", now_millis())
        .await
        .unwrap();
    assert_eq!(queued.status, STORED_QUEUED);
    let response = &sent.entry.envelope["body"]["approval_response"];
    assert_eq!(response["decision"], "once");
    assert_eq!(
        response["items"],
        serde_json::to_value(&answer.items).unwrap()
    );
    assert_eq!(drop_check(&db, "notes").await, GrantCheck::Once);
    assert_eq!(drop_check(&db, "pets").await, GrantCheck::Granted);
    assert_eq!(drop_check(&db, "birds").await, GrantCheck::Denied);
}

#[tokio::test]
async fn an_old_client_answer_applies_to_every_item() {
    let (db, turn, card) = parked_batch().await;
    resolve(&db, &turn, &card, ApprovalDecision::Always)
        .await
        .unwrap();
    for index in DROPPED {
        assert_eq!(drop_check(&db, index).await, GrantCheck::Granted, "{index}");
    }
    assert_eq!(
        list_grants(&db, OWNER, BOT, false).await.unwrap().len(),
        DROPPED.len()
    );
}

#[tokio::test]
async fn an_unknown_item_is_refused() {
    let (db, turn, card) = parked_batch().await;
    let unknown = ItemDecision {
        args_hash: "not-on-the-card".into(),
        decision: ApprovalDecision::Deny,
    };
    for items in [
        vec![unknown],
        vec![
            item("pets", ApprovalDecision::Deny),
            item("pets", ApprovalDecision::Once),
        ],
    ] {
        let answer = ApprovalAnswer {
            items,
            ..answer(&card, ApprovalDecision::Once)
        };
        let refused = answer_in(&db, OWNER, BOT, &turn.id, &answer, "c1", now_millis())
            .await
            .unwrap_err();
        assert_code(
            &refused,
            StatusCode::BAD_REQUEST,
            ERROR_APPROVAL_ITEM_UNKNOWN,
        );
    }
    assert!(list_grants(&db, OWNER, BOT, true).await.unwrap().is_empty());
    let waiting = ledger::find(&db, &turn.id, None).await.unwrap().unwrap();
    assert_eq!(waiting.status, STORED_WAITING);
}

fn sealed_envelopes() -> BTreeMap<String, Value> {
    [OWNER, BOT]
        .iter()
        .map(|member| {
            (
                member.to_string(),
                json!({ "v": 1, "enc": "hpke", "key_id": format!("k_{member}"), "enc_key": "ZQ==", "ct": "Yw==" }),
            )
        })
        .collect()
}

/// [`parked`] in the owner's end-to-end encrypted chat: the host sealed the card.
async fn parked_sealed() -> (DatabaseConnection, bot_turn::Model, ApprovalRequest) {
    let (db, turn) = running().await;
    db.execute_unprepared(
        r#"UPDATE public."Conversation" SET "encryption" = 'E2E' WHERE "id" = 'c1'"#,
    )
    .await
    .unwrap();
    let card = card(&turn);
    let chat = sealed_owner_chat(&db, OWNER, BOT, &turn.conversation_id)
        .await
        .unwrap()
        .expect("the turn runs in the owner's encrypted chat");
    let sealed = SealedApprovalCard {
        approval_id: card.id.clone(),
        envelopes: sealed_envelopes(),
    };
    park_sealed_in(&db, &turn, HOST, &sealed, &chat, now_millis())
        .await
        .unwrap();
    let turn = ledger::find(&db, &turn.id, None).await.unwrap().unwrap();
    (db, turn, card)
}

fn opened(card: &ApprovalRequest) -> SealedAnswer {
    SealedAnswer {
        card: card.clone(),
        envelopes: sealed_envelopes(),
    }
}

async fn resolve_sealed(
    db: &DatabaseConnection,
    turn: &bot_turn::Model,
    sealed: &SealedAnswer,
    decision: ApprovalDecision,
) -> Result<bot_turn::Model, crate::error::ApiError> {
    answer_sealed_in(
        db,
        OWNER,
        BOT,
        &turn.id,
        &answer(&sealed.card, decision),
        "c1",
        sealed,
        now_millis(),
    )
    .await
    .map(|(turn, _)| turn)
}

#[tokio::test]
async fn a_sealed_card_parks_the_turn_and_is_posted_unread_in_the_encrypted_owner_chat() {
    let (db, turn, card) = parked_sealed().await;
    assert_eq!(turn.status, STORED_WAITING);
    assert_eq!(turn.reply_message_id.as_deref(), Some(card.id.as_str()));
    assert!(turn.lease_until.is_none());
    let copy = inbox_entry::Entity::find()
        .filter(inbox_entry::Column::InboxId.eq(OWNER))
        .filter(inbox_entry::Column::MessageId.eq(card.id.as_str()))
        .one(&db)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(copy.sender_id, BOT);
    assert_eq!(copy.envelope["enc"], "hpke");
    assert!(copy.envelope.get("body").is_none());
}

#[tokio::test]
async fn only_the_owners_encrypted_direct_chat_takes_a_sealed_card() {
    let (db, turn) = running().await;
    assert!(
        sealed_owner_chat(&db, OWNER, BOT, &turn.conversation_id)
            .await
            .unwrap()
            .is_none()
    );
    conversation(&db, "room", "GROUP", "E2E", &[OWNER, BOT]).await;
    assert!(
        sealed_owner_chat(&db, OWNER, BOT, "room")
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn a_sealed_answer_settles_from_the_opened_card_and_posts_the_sealed_answer() {
    let (db, turn, card) = parked_sealed().await;
    let queued = resolve_sealed(&db, &turn, &opened(&card), ApprovalDecision::Always)
        .await
        .unwrap();
    assert_eq!(queued.status, STORED_QUEUED);
    assert!(queued.reply_message_id.is_none());
    let grants = list_grants(&db, OWNER, BOT, false).await.unwrap();
    assert_eq!(
        grants
            .iter()
            .map(|g| (g.tool.as_str(), g.scope.as_str()))
            .collect::<Vec<_>>(),
        [("knowledge_drop", "table:notes")]
    );
    let response = inbox_entry::Entity::find()
        .filter(inbox_entry::Column::InboxId.eq(OWNER))
        .filter(inbox_entry::Column::SenderId.eq(OWNER))
        .one(&db)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        response.message_id,
        sealed_approval_response_message_id(&card.id)
    );
    assert_eq!(response.envelope["enc"], "hpke");
}

#[tokio::test]
async fn a_sealed_answer_refuses_a_card_its_id_does_not_name() {
    let (db, turn, card) = parked_sealed().await;
    let mut forged = card.clone();
    forged.args_hash = args_hash("knowledge_drop", &json!({ "index": "other" }));
    let refused = resolve_sealed(&db, &turn, &opened(&forged), ApprovalDecision::Always)
        .await
        .unwrap_err();
    assert_eq!(refused.status(), StatusCode::BAD_REQUEST);
    let mut elsewhere = card.clone();
    elsewhere.turn_id = "bt_other".into();
    let refused = resolve_sealed(&db, &turn, &opened(&elsewhere), ApprovalDecision::Always)
        .await
        .unwrap_err();
    assert_eq!(refused.status(), StatusCode::BAD_REQUEST);
    assert!(list_grants(&db, OWNER, BOT, true).await.unwrap().is_empty());
    let waiting = ledger::find(&db, &turn.id, None).await.unwrap().unwrap();
    assert_eq!(waiting.status, STORED_WAITING);
}

#[tokio::test]
async fn a_sealed_answer_needs_the_bots_card_in_the_chat() {
    let (db, turn) = running().await;
    db.execute_unprepared(
        r#"UPDATE public."Conversation" SET "encryption" = 'E2E' WHERE "id" = 'c1'"#,
    )
    .await
    .unwrap();
    let card = card(&turn);
    wait_without_card(&db, &turn, &card).await;
    let turn = ledger::find(&db, &turn.id, None).await.unwrap().unwrap();
    let refused = resolve_sealed(&db, &turn, &opened(&card), ApprovalDecision::Once)
        .await
        .unwrap_err();
    assert_code(&refused, StatusCode::CONFLICT, BOT_APPROVAL_UNKNOWN);
}

/// A turn waiting on `card` whose card never reached the chat.
async fn wait_without_card(
    db: &DatabaseConnection,
    turn: &bot_turn::Model,
    card: &ApprovalRequest,
) {
    bot_turn::Entity::update_many()
        .col_expr(bot_turn::Column::Status, Expr::value(STORED_WAITING))
        .col_expr(
            bot_turn::Column::ReplyMessageId,
            Expr::value(card.id.as_str()),
        )
        .filter(bot_turn::Column::Id.eq(turn.id.as_str()))
        .exec(db)
        .await
        .unwrap();
}

#[tokio::test]
async fn a_card_goes_into_the_direct_chat_of_its_turn_and_groups_use_the_main_chat() {
    let (db, _turn) = running().await;
    conversation(&db, "c2", "DIRECT", "PLAIN", &[OWNER, BOT]).await;
    conversation(&db, "room", "GROUP", "PLAIN", &[OWNER, BOT, "user-b"]).await;
    conversation(&db, "c3", "DIRECT", "E2E", &[OWNER, BOT]).await;
    conversation(&db, "other", "DIRECT", "PLAIN", &["user-b", BOT]).await;
    let now = now_millis();
    for (turn_chat, expected) in [
        ("c1", "c1"),
        ("c2", "c2"),
        ("room", "c1"),
        ("other", "c1"),
        ("", "c1"),
    ] {
        assert_eq!(
            open_conversation(&db, OWNER, BOT, turn_chat, now)
                .await
                .unwrap()
                .as_deref(),
            Some(expected),
            "turn in '{turn_chat}'"
        );
    }
    assert!(
        open_conversation(&db, OWNER, BOT, "c3", now)
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(
        sealed_owner_chat(&db, OWNER, BOT, "c3").await.unwrap(),
        Some("c3".to_string())
    );
    assert!(
        sealed_owner_chat(&db, OWNER, BOT, "c2")
            .await
            .unwrap()
            .is_none()
    );
    for (chat, owner_chat) in [
        ("c1", true),
        ("c2", true),
        ("room", false),
        ("other", false),
    ] {
        assert_eq!(
            is_owner_chat(&db, OWNER, BOT, chat).await.unwrap(),
            owner_chat,
            "{chat}"
        );
    }
}

#[tokio::test]
async fn an_approval_for_a_turn_in_a_further_chat_is_parked_answered_and_cancelled_there() {
    let (db, turn) = running().await;
    conversation(&db, "c2", "DIRECT", "PLAIN", &[OWNER, BOT]).await;
    let card = card(&turn);
    park_in(&db, &turn, HOST, &card, "c2", now_millis())
        .await
        .unwrap();
    let held = |conversation: &str| {
        inbox_entry::Entity::find()
            .filter(inbox_entry::Column::InboxId.eq(OWNER))
            .filter(inbox_entry::Column::ConversationId.eq(conversation))
            .count(&db)
    };
    assert_eq!(held("c2").await.unwrap(), 1);
    assert_eq!(held("c1").await.unwrap(), 0);
    let (_, sent) = cancel_in(&db, OWNER, BOT, &turn.id, now_millis())
        .await
        .unwrap();
    assert!(sent.is_some());
    assert_eq!(held("c2").await.unwrap(), 2);
    assert_eq!(held("c1").await.unwrap(), 0);
}
