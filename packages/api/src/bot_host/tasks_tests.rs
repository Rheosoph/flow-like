use super::{
    calendar_tasks,
    fixture::{assert_code, at, conversation, database as inbox_database, insert_bot},
    place_tasks::{Crossed, Dropped, fire_crossing_locked_in, place_task_of, watched_list_in},
    tasks::{Fired, due_in, fire_locked_in, schedule_of},
};
use crate::{
    entity::{bot, bot_task, bot_turn, conversation_member, inbox_entry},
    routes::{
        bots::tasks::{
            BotTaskConversation, BotTaskInfo, CALENDAR_OWNER_CHAT_ONLY, CreateBotTaskRequest,
            EVENT_LIMIT_REACHED, PLACE_LIMIT_REACHED, PLACE_OWNER_CHAT_ONLY, TASK_CAPABILITY_OFF,
            TASK_CONVERSATION_ENCRYPTED, TaskOrigin, TaskScope, UpdateBotTaskRequest, create_in,
            delete_in, delete_scoped_in, infos_of, list_in, list_scoped_in, origin_of_turn,
            scope_of_turn, update_in, update_scoped_in,
        },
        inbox::{
            fixture::{bot_principal, group, running_turn, user},
            triggers::{trigger_conversation, write_trigger_in},
        },
    },
};
use chrono::{DateTime, Duration, FixedOffset, Utc};
use flow_like_types::{
    bot_calendar::{
        CalendarWake, EventWake, ExternalEventRef, MAX_EVENTS_PER_BOT, TaskEvent,
        UpdateCalendarWake, WAKE_NOTE_PREFIX,
    },
    bot_task::{
        CreateBotTask, MAX_TASKS_PER_BOT, MAX_WATCHED_PLACES, PlaceCrossing, TaskCreator, TaskKind,
        TaskPlace, UpdateBotTask, fire_message_id,
    },
    bot_turn::{STORED_QUEUED, turn_id},
    inbox::{ConversationEncryption, InboxEntryKind, TriggerBody, TriggerSource},
};
use sea_orm::{
    ActiveModelTrait, ActiveValue::Set, ColumnTrait, ConnectionTrait, DatabaseConnection,
    EntityTrait, PaginatorTrait, QueryFilter, Schema, sea_query::Table,
};

const OWNER: &str = "user-a";
const BOT: &str = "bot_a";

async fn database() -> DatabaseConnection {
    let db = inbox_database().await;
    let schema = Schema::new(db.get_database_backend());
    let source = schema.create_table_from_entity(bot_task::Entity);
    let mut table = Table::create();
    table.table(source.get_table_name().unwrap().clone());
    for column in source.get_columns() {
        table.col(column.clone());
    }
    db.execute(&table).await.unwrap();
    insert_bot(&db, BOT, OWNER, "SERVER").await;
    allow_scheduling(&db, BOT).await;
    db
}

async fn allow_scheduling(db: &DatabaseConnection, bot_id: &str) {
    bot::ActiveModel {
        id: Set(bot_id.into()),
        capabilities: Set(vec!["scheduling".to_string()].into()),
        ..Default::default()
    }
    .update(db)
    .await
    .unwrap();
}

fn now() -> DateTime<FixedOffset> {
    Utc::now().fixed_offset()
}

fn request(kind: TaskKind) -> CreateBotTask {
    CreateBotTask {
        kind: Some(kind),
        at: (kind == TaskKind::Once).then(|| (Utc::now() + Duration::hours(2)).to_rfc3339()),
        cron: (kind == TaskKind::Cron).then(|| "0 9 * * *".to_string()),
        tz: (kind == TaskKind::Cron).then(|| "Europe/Berlin".to_string()),
        instruction: "Check the report".into(),
        title: Some("Report".into()),
        enabled: None,
        monitoring: false,
        place: None,
        event: None,
    }
}

async fn make(db: &DatabaseConnection, kind: TaskKind) -> bot_task::Model {
    create_in(
        db,
        OWNER,
        BOT,
        request(kind),
        TaskCreator::Owner,
        None,
        now(),
    )
    .await
    .unwrap()
}

async fn make_due(
    db: &DatabaseConnection,
    kind: TaskKind,
    due: DateTime<FixedOffset>,
) -> bot_task::Model {
    let task = make(db, kind).await;
    bot_task::ActiveModel {
        id: Set(task.id),
        next_run_at: Set(Some(due)),
        ..Default::default()
    }
    .update(db)
    .await
    .unwrap()
}

async fn fire(
    db: &DatabaseConnection,
    task: &bot_task::Model,
    when: DateTime<FixedOffset>,
) -> Fired {
    let conversation = trigger_conversation(db, OWNER, BOT, when)
        .await
        .unwrap()
        .expect("plain conversation");
    fire_locked_in(db, &conversation, task, when).await.unwrap()
}

async fn triggers(db: &DatabaseConnection) -> Vec<inbox_entry::Model> {
    inbox_entry::Entity::find()
        .filter(inbox_entry::Column::Kind.eq("TRIGGER"))
        .filter(inbox_entry::Column::InboxId.eq(BOT))
        .all(db)
        .await
        .unwrap()
}

async fn reload(db: &DatabaseConnection, id: &str) -> bot_task::Model {
    bot_task::Entity::find_by_id(id)
        .one(db)
        .await
        .unwrap()
        .unwrap()
}

#[tokio::test]
async fn a_trigger_lands_in_the_bots_copy_and_queues_a_turn_with_no_hops() {
    let db = database().await;
    let task = make_due(&db, TaskKind::Once, at(-60)).await;
    let fired = fire(&db, &task, now()).await;
    assert!(matches!(fired, Fired::Sent(..)));
    let entries = triggers(&db).await;
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].sender_id, OWNER);
    assert_eq!(entries[0].envelope["body"]["source"], "schedule");
    assert_eq!(entries[0].envelope["body"]["ref_id"], task.id);
    assert_eq!(entries[0].envelope["body"]["title"], "Report");
    assert_eq!(entries[0].envelope["body"]["monitoring"], false);
    let message_id = fire_message_id(&task.id, task.next_run_at.unwrap().with_timezone(&Utc));
    let turn = bot_turn::Entity::find_by_id(turn_id(BOT, &message_id))
        .one(&db)
        .await
        .unwrap()
        .expect("a turn for the trigger");
    assert_eq!(turn.status, STORED_QUEUED);
    assert_eq!(turn.hops, 0);
}

#[tokio::test]
async fn monitoring_opt_in_roundtrips_and_fires_as_trusted_schedule_metadata() {
    let db = database().await;
    let task = create_in(
        &db,
        OWNER,
        BOT,
        CreateBotTask {
            monitoring: true,
            ..request(TaskKind::Cron)
        },
        TaskCreator::Owner,
        None,
        now(),
    )
    .await
    .unwrap();
    assert_eq!(task.monitoring, Some(true));
    assert!(BotTaskInfo::of(list_in(&db, OWNER, BOT).await.unwrap().remove(0), None).monitoring);
    let renamed = update_in(
        &db,
        OWNER,
        BOT,
        &task.id,
        UpdateBotTask {
            title: Some("Watch for changes".into()),
            ..Default::default()
        },
        now(),
    )
    .await
    .unwrap();
    assert_eq!(renamed.monitoring, Some(true));
    assert!(BotTaskInfo::of(reload(&db, &task.id).await, None).monitoring);
    assert!(matches!(
        fire(&db, &renamed, renamed.next_run_at.unwrap()).await,
        Fired::Sent(..)
    ));
    let entries = triggers(&db).await;
    assert_eq!(entries[0].sender_id, OWNER);
    let body = TriggerBody::parse(&entries[0].envelope["body"]).unwrap();
    assert!(body.monitoring);
    assert_eq!(body.source, TriggerSource::Schedule);
    assert_eq!(body.ref_id, task.id);

    let regular = update_in(
        &db,
        OWNER,
        BOT,
        &task.id,
        UpdateBotTask {
            monitoring: Some(false),
            ..Default::default()
        },
        now(),
    )
    .await
    .unwrap();
    assert_eq!(regular.monitoring, Some(false));
    assert!(!BotTaskInfo::of(reload(&db, &task.id).await, None).monitoring);
    assert!(matches!(
        fire(&db, &regular, regular.next_run_at.unwrap()).await,
        Fired::Sent(..)
    ));
    assert!(
        triggers(&db)
            .await
            .iter()
            .any(|entry| entry.envelope["body"]["monitoring"] == false)
    );
}

#[tokio::test]
async fn legacy_null_monitoring_is_a_regular_reminder_and_new_rows_default_false() {
    let db = database().await;
    let task = make_due(&db, TaskKind::Once, at(-60)).await;
    assert_eq!(task.monitoring, Some(false));
    let mut defaulted: bot_task::ActiveModel = task.clone().into();
    defaulted.id = Set("task-default-monitoring".into());
    defaulted.monitoring = sea_orm::ActiveValue::NotSet;
    assert_eq!(defaulted.insert(&db).await.unwrap().monitoring, Some(false));
    let legacy = bot_task::ActiveModel {
        id: Set(task.id),
        monitoring: Set(None),
        ..Default::default()
    }
    .update(&db)
    .await
    .unwrap();
    assert_eq!(reload(&db, &legacy.id).await.monitoring, None);
    assert!(!BotTaskInfo::of(legacy.clone(), None).monitoring);
    assert!(matches!(fire(&db, &legacy, now()).await, Fired::Sent(..)));
    assert_eq!(triggers(&db).await[0].envelope["body"]["monitoring"], false);
}

#[tokio::test]
async fn a_monitoring_edit_invalidates_an_already_selected_due_task() {
    let db = database().await;
    let task = make_due(&db, TaskKind::Once, at(-60)).await;
    let stale = update_in(
        &db,
        OWNER,
        BOT,
        &task.id,
        UpdateBotTask {
            monitoring: Some(true),
            ..Default::default()
        },
        task.updated_at,
    )
    .await
    .unwrap();
    let current = update_in(
        &db,
        OWNER,
        BOT,
        &task.id,
        UpdateBotTask {
            monitoring: Some(false),
            ..Default::default()
        },
        task.updated_at,
    )
    .await
    .unwrap();
    assert!(matches!(fire(&db, &stale, now()).await, Fired::Lost));
    assert!(triggers(&db).await.is_empty());
    assert!(matches!(fire(&db, &current, now()).await, Fired::Sent(..)));
    assert_eq!(triggers(&db).await[0].envelope["body"]["monitoring"], false);
}

#[test]
fn legacy_api_requests_do_not_opt_into_monitoring() {
    let request: CreateBotTaskRequest = serde_json::from_value(serde_json::json!({
        "kind":"once", "at":"2027-01-01T00:00:00Z", "instruction":"Remind me to call"
    }))
    .unwrap();
    assert!(!request.monitoring);
    let update: UpdateBotTaskRequest =
        serde_json::from_value(serde_json::json!({"title":"Rename"})).unwrap();
    assert_eq!(update.monitoring, None);
    let update: UpdateBotTaskRequest =
        serde_json::from_value(serde_json::json!({"monitoring":false})).unwrap();
    assert_eq!(update.monitoring, Some(false));
}

#[tokio::test]
async fn a_trigger_in_a_direct_conversation_wakes_the_bot() {
    let db = database().await;
    let conversation = trigger_conversation(&db, OWNER, BOT, now())
        .await
        .unwrap()
        .unwrap();
    let body = |bot_id: Option<&str>| TriggerBody {
        monitoring: false,
        source: TriggerSource::Webhook,
        ref_id: "hook".into(),
        title: "Hook".into(),
        text: "Do it".into(),
        payload: None,
        payload_handle: None,
        bot_id: bot_id.map(str::to_string),
    };
    write_trigger_in(&db, &conversation, OWNER, "tk-direct", &body(None), now())
        .await
        .unwrap();
    assert!(
        bot_turn::Entity::find_by_id(turn_id(BOT, "tk-direct"))
            .one(&db)
            .await
            .unwrap()
            .is_some(),
        "a direct conversation always wakes the bot"
    );
}

#[tokio::test]
async fn only_one_of_many_sweeps_fires_a_run() {
    let db = database().await;
    let task = make_due(&db, TaskKind::Cron, at(-3_600)).await;
    let conversation = trigger_conversation(&db, OWNER, BOT, now())
        .await
        .unwrap()
        .unwrap();
    let attempts = (0..8).map(|_| fire_locked_in(&db, &conversation, &task, now()));
    let results = futures::future::join_all(attempts).await;
    let fired = results
        .into_iter()
        .filter(|result| matches!(result, Ok(Fired::Sent(..))))
        .count();
    assert_eq!(fired, 1);
    assert_eq!(triggers(&db).await.len(), 1);
    assert_eq!(
        bot_turn::Entity::find().count(&db).await.unwrap(),
        1,
        "one run, one turn"
    );
}

#[tokio::test]
async fn a_second_sweep_after_the_first_finds_nothing_due() {
    let db = database().await;
    let task = make_due(&db, TaskKind::Once, at(-60)).await;
    assert_eq!(due_in(&db, now()).await.unwrap().len(), 1);
    fire(&db, &task, now()).await;
    assert!(due_in(&db, now()).await.unwrap().is_empty());
    assert!(matches!(fire(&db, &task, now()).await, Fired::Lost));
    assert_eq!(triggers(&db).await.len(), 1);
}

#[tokio::test]
async fn a_once_task_is_spent_after_its_run() {
    let db = database().await;
    let task = make_due(&db, TaskKind::Once, at(-60)).await;
    fire(&db, &task, now()).await;
    let after = reload(&db, &task.id).await;
    assert!(!after.enabled);
    assert!(after.next_run_at.is_none());
    assert!(after.last_run_at.is_some());
}

#[tokio::test]
async fn missed_runs_fire_once_and_the_next_run_is_in_the_future() {
    let db = database().await;
    let week_ago = (Utc::now() - Duration::days(7)).fixed_offset();
    let task = make_due(&db, TaskKind::Cron, week_ago).await;
    let sweep = now();
    fire(&db, &task, sweep).await;
    assert_eq!(triggers(&db).await.len(), 1, "seven missed days, one run");
    let after = reload(&db, &task.id).await;
    assert!(after.enabled);
    assert!(after.next_run_at.unwrap() > sweep);
    assert!(due_in(&db, sweep).await.unwrap().is_empty());
    assert!(schedule_of(&after).is_some());
}

#[tokio::test]
async fn paused_tasks_and_tasks_of_desktop_or_deleted_bots_do_not_fire_on_the_server() {
    let db = database().await;
    let paused = make_due(&db, TaskKind::Once, at(-60)).await;
    update_in(
        &db,
        OWNER,
        BOT,
        &paused.id,
        UpdateBotTask {
            enabled: Some(false),
            ..Default::default()
        },
        now(),
    )
    .await
    .unwrap();
    assert!(due_in(&db, now()).await.unwrap().is_empty());
    insert_bot(&db, "bot_d", OWNER, "DESKTOP").await;
    allow_scheduling(&db, "bot_d").await;
    let desktop = create_in(
        &db,
        OWNER,
        "bot_d",
        request(TaskKind::Once),
        TaskCreator::Owner,
        None,
        now(),
    )
    .await
    .unwrap();
    bot_task::ActiveModel {
        id: Set(desktop.id),
        next_run_at: Set(Some(at(-60))),
        ..Default::default()
    }
    .update(&db)
    .await
    .unwrap();
    assert!(due_in(&db, now()).await.unwrap().is_empty());
}

#[tokio::test]
async fn a_bot_keeps_at_most_fifty_tasks_and_needs_the_capability() {
    let db = database().await;
    for _ in 0..MAX_TASKS_PER_BOT {
        make(&db, TaskKind::Once).await;
    }
    let error = create_in(
        &db,
        OWNER,
        BOT,
        request(TaskKind::Once),
        TaskCreator::Bot,
        None,
        now(),
    )
    .await
    .unwrap_err();
    assert_eq!(error.status(), axum::http::StatusCode::CONFLICT);
    assert_eq!(
        list_in(&db, OWNER, BOT).await.unwrap().len(),
        MAX_TASKS_PER_BOT
    );

    insert_bot(&db, "bot_plain", OWNER, "SERVER").await;
    let refused = create_in(
        &db,
        OWNER,
        "bot_plain",
        request(TaskKind::Once),
        TaskCreator::Owner,
        None,
        now(),
    )
    .await
    .unwrap_err();
    assert_eq!(refused.status(), axum::http::StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn schedules_are_validated_when_saved() {
    let db = database().await;
    for bad in [
        CreateBotTask {
            cron: Some("* * * * *".into()),
            at: None,
            ..request(TaskKind::Cron)
        },
        CreateBotTask {
            cron: Some("0 9 * *".into()),
            at: None,
            ..request(TaskKind::Cron)
        },
        CreateBotTask {
            tz: Some("Mars/Base".into()),
            ..request(TaskKind::Cron)
        },
        CreateBotTask {
            at: Some("2001-01-01T00:00:00Z".into()),
            ..request(TaskKind::Once)
        },
        CreateBotTask {
            instruction: " ".into(),
            ..request(TaskKind::Once)
        },
    ] {
        let error = create_in(
            &db,
            OWNER,
            BOT,
            bad.clone(),
            TaskCreator::Owner,
            None,
            now(),
        )
        .await
        .unwrap_err();
        assert_eq!(
            error.status(),
            axum::http::StatusCode::BAD_REQUEST,
            "{bad:?}"
        );
    }
}

#[tokio::test]
async fn a_task_belongs_to_its_owner() {
    let db = database().await;
    let task = make(&db, TaskKind::Cron).await;
    assert_eq!(
        list_in(&db, "user-b", BOT).await.unwrap_err().status(),
        axum::http::StatusCode::NOT_FOUND
    );
    assert_eq!(
        delete_in(&db, "user-b", BOT, &task.id)
            .await
            .unwrap_err()
            .status(),
        axum::http::StatusCode::NOT_FOUND
    );
    delete_in(&db, OWNER, BOT, &task.id).await.unwrap();
    assert!(list_in(&db, OWNER, BOT).await.unwrap().is_empty());
}

#[tokio::test]
async fn pausing_and_resuming_moves_the_next_run_to_now_onwards() {
    let db = database().await;
    let task = make(&db, TaskKind::Cron).await;
    let paused = update_in(
        &db,
        OWNER,
        BOT,
        &task.id,
        UpdateBotTask {
            enabled: Some(false),
            ..Default::default()
        },
        now(),
    )
    .await
    .unwrap();
    assert!(!paused.enabled);
    let resumed = update_in(
        &db,
        OWNER,
        BOT,
        &task.id,
        UpdateBotTask {
            enabled: Some(true),
            ..Default::default()
        },
        now(),
    )
    .await
    .unwrap();
    assert!(resumed.enabled);
    assert!(resumed.next_run_at.unwrap() > now());
}

#[test]
fn a_trigger_is_not_sendable_by_clients() {
    assert!(!InboxEntryKind::Trigger.client_sendable());
    let request = crate::routes::inbox::model::SendEntryRequest {
        message_id: "m1".into(),
        kind: InboxEntryKind::Trigger,
        envelope: Some(
            TriggerBody {
                monitoring: true,
                source: TriggerSource::Schedule,
                ref_id: "t".into(),
                title: "t".into(),
                text: "t".into(),
                payload: None,
                payload_handle: None,
                bot_id: None,
            }
            .envelope(),
        ),
        envelopes: None,
        interactive: None,
        turn: None,
    };
    assert!(crate::routes::inbox::entries::validate_send(request).is_err());
}

#[tokio::test]
async fn tasks_of_bots_without_the_scheduling_capability_are_not_due() {
    let db = database().await;
    make_due(&db, TaskKind::Once, at(-60)).await;
    assert_eq!(due_in(&db, now()).await.unwrap().len(), 1);
    bot::ActiveModel {
        id: Set(BOT.into()),
        capabilities: Set(Vec::<String>::new().into()),
        ..Default::default()
    }
    .update(&db)
    .await
    .unwrap();
    assert!(due_in(&db, now()).await.unwrap().is_empty());
    allow_scheduling(&db, BOT).await;
    assert_eq!(due_in(&db, now()).await.unwrap().len(), 1);
}

const MEMBER: &str = "user-b";
const MEMBER_BOT: &str = "bot_b";

/// `team`: the owner, a member, the owner's bot and the member's bot, which reads along.
async fn team(db: &DatabaseConnection, encryption: ConversationEncryption) {
    insert_bot(db, MEMBER_BOT, MEMBER, "SERVER").await;
    let others = [user(MEMBER), bot_principal(BOT), bot_principal(MEMBER_BOT)];
    group(db, "team", OWNER, &others, encryption).await;
}

/// A turn of the owner's bot in `conversation_id` that `requester` woke.
async fn asked_in(db: &DatabaseConnection, turn: &str, conversation_id: &str, requester: &str) {
    running_turn(db, turn, BOT, conversation_id, "host", at(600)).await;
    bot_turn::ActiveModel {
        id: Set(turn.into()),
        requester_id: Set(Some(requester.into())),
        ..Default::default()
    }
    .update(db)
    .await
    .unwrap();
}

/// A due once task the member asked the owner's bot for in `team`.
async fn group_task(db: &DatabaseConnection) -> bot_task::Model {
    team(db, ConversationEncryption::Plain).await;
    asked_in(db, "turn-team", "team", MEMBER).await;
    let origin = origin_of_turn(db, OWNER, BOT, "turn-team")
        .await
        .unwrap()
        .expect("a task asked for in a group fires there");
    let task = create_in(
        db,
        OWNER,
        BOT,
        request(TaskKind::Once),
        TaskCreator::Bot,
        Some(&origin),
        now(),
    )
    .await
    .unwrap();
    bot_task::ActiveModel {
        id: Set(task.id),
        next_run_at: Set(Some(at(-60))),
        ..Default::default()
    }
    .update(db)
    .await
    .unwrap()
}

#[tokio::test]
async fn a_task_asked_for_in_a_group_fires_there_as_the_member_and_wakes_only_its_bot() {
    let db = database().await;
    let task = group_task(&db).await;
    assert_eq!(task.conversation_id.as_deref(), Some("team"));
    assert_eq!(task.requested_by.as_deref(), Some(MEMBER));
    let infos = infos_of(&db, list_in(&db, OWNER, BOT).await.unwrap())
        .await
        .unwrap();
    assert_eq!(
        infos[0].conversation,
        Some(BotTaskConversation {
            id: "team".into(),
            kind: "group".into(),
            title: Some("team".into()),
        })
    );

    let Fired::Sent(_, bots) = fire_locked_in(&db, "team", &task, now()).await.unwrap() else {
        panic!("the task fires in its group");
    };
    let woken: Vec<&str> = bots.iter().map(|bot| bot.bot_id.as_str()).collect();
    assert_eq!(woken, [BOT]);
    let entries = triggers(&db).await;
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].conversation_id, "team");
    assert_eq!(entries[0].sender_id, MEMBER);
    let body = TriggerBody::parse(&entries[0].envelope["body"]).unwrap();
    assert_eq!(body.bot_id.as_deref(), Some(BOT));
    let turn = bot_turn::Entity::find()
        .filter(bot_turn::Column::BotId.eq(BOT))
        .filter(bot_turn::Column::TriggerMessageId.eq(entries[0].message_id.as_str()))
        .one(&db)
        .await
        .unwrap()
        .expect("a turn for the trigger");
    assert_eq!(turn.requester_id.as_deref(), Some(MEMBER));
}

#[tokio::test]
async fn a_group_task_pauses_once_the_member_who_asked_left() {
    let db = database().await;
    let task = group_task(&db).await;
    conversation_member::ActiveModel {
        conversation_id: Set("team".into()),
        principal_id: Set(MEMBER.into()),
        left_at: Set(Some(at(1))),
        ..Default::default()
    }
    .update(&db)
    .await
    .unwrap();
    assert!(matches!(
        fire_locked_in(&db, "team", &task, now()).await.unwrap(),
        Fired::Paused
    ));
    let paused = reload(&db, &task.id).await;
    assert!(!paused.enabled);
    assert!(paused.last_run_at.is_none());
    assert!(triggers(&db).await.is_empty());
    assert!(due_in(&db, now()).await.unwrap().is_empty());
    assert!(matches!(
        fire_locked_in(&db, "team", &task, now()).await.unwrap(),
        Fired::Lost
    ));
}

#[tokio::test]
async fn turns_in_the_owner_chat_or_woken_by_a_bot_keep_tasks_in_the_owner_chat() {
    let db = database().await;
    team(&db, ConversationEncryption::Plain).await;
    let direct = trigger_conversation(&db, OWNER, BOT, now())
        .await
        .unwrap()
        .expect("plain conversation");
    asked_in(&db, "turn-direct", &direct, OWNER).await;
    asked_in(&db, "turn-bot", "team", MEMBER_BOT).await;
    asked_in(&db, "turn-owner", "team", OWNER).await;
    for turn in ["turn-direct", "turn-bot", "turn-unknown"] {
        assert_eq!(
            origin_of_turn(&db, OWNER, BOT, turn).await.unwrap(),
            None,
            "{turn}"
        );
    }
    assert_eq!(
        origin_of_turn(&db, MEMBER, BOT, "turn-owner")
            .await
            .unwrap(),
        None
    );
    assert_eq!(
        origin_of_turn(&db, OWNER, BOT, "turn-owner").await.unwrap(),
        Some(TaskOrigin {
            conversation_id: "team".into(),
            requested_by: OWNER.into(),
        })
    );
}

#[tokio::test]
async fn an_encrypted_group_refuses_a_task_that_could_never_fire() {
    let db = database().await;
    team(&db, ConversationEncryption::E2e).await;
    asked_in(&db, "turn-sealed", "team", MEMBER).await;
    let error = origin_of_turn(&db, OWNER, BOT, "turn-sealed")
        .await
        .unwrap_err();
    assert_code(
        &error,
        axum::http::StatusCode::CONFLICT,
        TASK_CONVERSATION_ENCRYPTED,
    );
}

async fn ask_in_team(db: &DatabaseConnection, turn: &str, requester: &str) -> TaskOrigin {
    asked_in(db, turn, "team", requester).await;
    let origin = origin_of_turn(db, OWNER, BOT, turn)
        .await
        .unwrap()
        .expect("a turn in a group has an origin");
    create_in(
        db,
        OWNER,
        BOT,
        request(TaskKind::Once),
        TaskCreator::Bot,
        Some(&origin),
        now(),
    )
    .await
    .unwrap();
    origin
}

async fn retitle(
    db: &DatabaseConnection,
    task_id: &str,
    scope: &TaskScope,
) -> Result<bot_task::Model, crate::error::ApiError> {
    update_scoped_in(
        db,
        OWNER,
        BOT,
        task_id,
        UpdateBotTask {
            title: Some("Changed".into()),
            ..Default::default()
        },
        now(),
        scope,
    )
    .await
}

#[tokio::test]
async fn a_room_turn_lists_only_the_tasks_of_that_room() {
    let db = database().await;
    let private = make(&db, TaskKind::Cron).await;
    let room_task = group_task(&db).await;
    let scope = scope_of_turn(&db, OWNER, BOT, "turn-team").await.unwrap();
    let listed = list_scoped_in(&db, OWNER, BOT, &scope).await.unwrap();
    assert_eq!(
        listed.iter().map(|row| row.id.as_str()).collect::<Vec<_>>(),
        [room_task.id.as_str()]
    );
    assert_eq!(list_in(&db, OWNER, BOT).await.unwrap().len(), 2);
    assert!(listed.iter().all(|row| row.id != private.id));
}

#[tokio::test]
async fn a_room_turn_cannot_change_or_cancel_a_private_task() {
    let db = database().await;
    let private = make(&db, TaskKind::Cron).await;
    group_task(&db).await;
    let scope = scope_of_turn(&db, OWNER, BOT, "turn-team").await.unwrap();
    assert!(matches!(scope, TaskScope::Conversation(_)));
    let missing = retitle(&db, "task_missing", &scope).await.unwrap_err();
    let hidden = retitle(&db, &private.id, &scope).await.unwrap_err();
    assert_eq!(hidden.status(), axum::http::StatusCode::NOT_FOUND);
    assert_eq!(
        hidden.to_string().replace(&private.id, "X"),
        missing.to_string().replace("task_missing", "X")
    );
    let cancelled = delete_scoped_in(&db, OWNER, BOT, &private.id, &scope)
        .await
        .unwrap_err();
    assert_eq!(cancelled.status(), axum::http::StatusCode::NOT_FOUND);
    assert_eq!(reload(&db, &private.id).await.title, private.title);
}

#[tokio::test]
async fn a_turn_the_server_does_not_know_reaches_no_task() {
    let db = database().await;
    let private = make(&db, TaskKind::Cron).await;
    let room_task = group_task(&db).await;
    let scope = scope_of_turn(&db, OWNER, BOT, "turn-unknown")
        .await
        .unwrap();
    assert_eq!(scope, TaskScope::Nothing);
    assert!(
        list_scoped_in(&db, OWNER, BOT, &scope)
            .await
            .unwrap()
            .is_empty()
    );
    for task in [&private, &room_task] {
        let refused = retitle(&db, &task.id, &scope).await.unwrap_err();
        assert_eq!(refused.status(), axum::http::StatusCode::NOT_FOUND);
        let refused = delete_scoped_in(&db, OWNER, BOT, &task.id, &scope)
            .await
            .unwrap_err();
        assert_eq!(refused.status(), axum::http::StatusCode::NOT_FOUND);
    }
}

#[tokio::test]
async fn a_turn_another_bot_asked_for_is_held_to_its_room() {
    let db = database().await;
    let private = make(&db, TaskKind::Cron).await;
    let room_task = group_task(&db).await;
    asked_in(&db, "turn-bot", "team", MEMBER_BOT).await;
    let scope = scope_of_turn(&db, OWNER, BOT, "turn-bot").await.unwrap();
    assert_eq!(
        scope,
        TaskScope::Conversation(TaskOrigin {
            conversation_id: "team".into(),
            requested_by: MEMBER_BOT.into(),
        })
    );
    let listed = list_scoped_in(&db, OWNER, BOT, &scope).await.unwrap();
    assert_eq!(
        listed.iter().map(|row| row.id.as_str()).collect::<Vec<_>>(),
        [room_task.id.as_str()]
    );
    for task in [&private, &room_task] {
        let refused = retitle(&db, &task.id, &scope).await.unwrap_err();
        assert_eq!(refused.status(), axum::http::StatusCode::NOT_FOUND);
    }
}

#[tokio::test]
async fn a_member_cannot_change_another_members_room_task_but_the_owner_can() {
    let db = database().await;
    let members = group_task(&db).await;
    let owners_scope = TaskScope::Conversation(ask_in_team(&db, "turn-owner-team", OWNER).await);
    let members_scope = scope_of_turn(&db, OWNER, BOT, "turn-team").await.unwrap();
    let owners_task = list_scoped_in(&db, OWNER, BOT, &owners_scope)
        .await
        .unwrap()
        .into_iter()
        .find(|row| row.requested_by.as_deref() == Some(OWNER))
        .unwrap();

    let refused = retitle(&db, &owners_task.id, &members_scope)
        .await
        .unwrap_err();
    assert_eq!(refused.status(), axum::http::StatusCode::NOT_FOUND);
    let refused = delete_scoped_in(&db, OWNER, BOT, &owners_task.id, &members_scope)
        .await
        .unwrap_err();
    assert_eq!(refused.status(), axum::http::StatusCode::NOT_FOUND);
    assert!(retitle(&db, &members.id, &members_scope).await.is_ok());

    assert!(retitle(&db, &members.id, &owners_scope).await.is_ok());
    delete_scoped_in(&db, OWNER, BOT, &members.id, &owners_scope)
        .await
        .unwrap();
}

#[tokio::test]
async fn the_owners_direct_chat_and_encrypted_rooms_are_scoped_correctly() {
    let db = database().await;
    let private = make(&db, TaskKind::Cron).await;
    group_task(&db).await;
    let direct = trigger_conversation(&db, OWNER, BOT, now())
        .await
        .unwrap()
        .expect("plain conversation");
    asked_in(&db, "turn-direct", &direct, OWNER).await;
    let scope = scope_of_turn(&db, OWNER, BOT, "turn-direct").await.unwrap();
    assert_eq!(scope, TaskScope::Everything);
    assert_eq!(
        list_scoped_in(&db, OWNER, BOT, &scope).await.unwrap().len(),
        2
    );
    assert!(retitle(&db, &private.id, &scope).await.is_ok());

    let sealed = database().await;
    team(&sealed, ConversationEncryption::E2e).await;
    asked_in(&sealed, "turn-sealed", "team", MEMBER).await;
    make(&sealed, TaskKind::Cron).await;
    let scope = scope_of_turn(&sealed, OWNER, BOT, "turn-sealed")
        .await
        .unwrap();
    assert!(matches!(scope, TaskScope::Conversation(_)));
    assert!(
        list_scoped_in(&sealed, OWNER, BOT, &scope)
            .await
            .unwrap()
            .is_empty()
    );
}

fn place(on: PlaceCrossing, repeat: bool) -> TaskPlace {
    TaskPlace {
        latitude: 52.52,
        longitude: 13.405,
        radius_m: 150.0,
        on,
        label: "Home".into(),
        repeat,
        until: None,
    }
}

fn place_request(on: PlaceCrossing, repeat: bool) -> CreateBotTask {
    CreateBotTask {
        kind: Some(TaskKind::Place),
        instruction: "Remind me to water the plants".into(),
        title: Some("Plants".into()),
        place: Some(place(on, repeat)),
        ..Default::default()
    }
}

async fn allow_location(db: &DatabaseConnection, bot_id: &str) {
    bot::ActiveModel {
        id: Set(bot_id.into()),
        capabilities: Set(vec!["scheduling".to_string(), "location".to_string()].into()),
        ..Default::default()
    }
    .update(db)
    .await
    .unwrap();
}

async fn make_place(db: &DatabaseConnection, on: PlaceCrossing, repeat: bool) -> bot_task::Model {
    create_in(
        db,
        OWNER,
        BOT,
        place_request(on, repeat),
        TaskCreator::Owner,
        None,
        now(),
    )
    .await
    .unwrap()
}

async fn cross(
    db: &DatabaseConnection,
    task_id: &str,
    crossing: PlaceCrossing,
    occurred_at: DateTime<FixedOffset>,
) -> Crossed {
    let (bot, task) = place_task_of(db, OWNER, BOT, task_id).await.unwrap();
    let conversation = trigger_conversation(db, OWNER, BOT, occurred_at)
        .await
        .unwrap()
        .expect("plain conversation");
    fire_crossing_locked_in(
        db,
        &conversation,
        &task,
        &bot,
        crossing,
        occurred_at.to_utc(),
        occurred_at,
    )
    .await
    .unwrap()
}

fn dropped(crossed: Crossed) -> Dropped {
    match crossed {
        Crossed::Dropped(dropped) => dropped,
        Crossed::Sent(..) => panic!("the crossing fired"),
    }
}

#[tokio::test]
async fn a_place_task_needs_the_location_capability_and_the_owners_own_chat() {
    let db = database().await;
    let error = create_in(
        &db,
        OWNER,
        BOT,
        place_request(PlaceCrossing::Enter, false),
        TaskCreator::Owner,
        None,
        now(),
    )
    .await
    .unwrap_err();
    assert_code(
        &error,
        axum::http::StatusCode::FORBIDDEN,
        TASK_CAPABILITY_OFF,
    );

    allow_location(&db, BOT).await;
    let task = make_place(&db, PlaceCrossing::Enter, false).await;
    assert_eq!(task.kind, "PLACE");
    assert_eq!(task.next_run_at, None);
    assert_eq!(task.place_on.as_deref(), Some("ENTER"));

    team(&db, ConversationEncryption::Plain).await;
    asked_in(&db, "turn-team", "team", MEMBER).await;
    let origin = origin_of_turn(&db, OWNER, BOT, "turn-team")
        .await
        .unwrap()
        .unwrap();
    let error = create_in(
        &db,
        OWNER,
        BOT,
        place_request(PlaceCrossing::Enter, false),
        TaskCreator::Bot,
        Some(&origin),
        now(),
    )
    .await
    .unwrap_err();
    assert_code(
        &error,
        axum::http::StatusCode::CONFLICT,
        PLACE_OWNER_CHAT_ONLY,
    );
}

#[tokio::test]
async fn an_owner_watches_at_most_twenty_places_across_bots() {
    let db = database().await;
    allow_location(&db, BOT).await;
    insert_bot(&db, "bot_c", OWNER, "SERVER").await;
    allow_location(&db, "bot_c").await;
    for _ in 0..MAX_WATCHED_PLACES - 1 {
        make_place(&db, PlaceCrossing::Enter, false).await;
    }
    create_in(
        &db,
        OWNER,
        "bot_c",
        place_request(PlaceCrossing::Exit, true),
        TaskCreator::Owner,
        None,
        now(),
    )
    .await
    .unwrap();
    let error = create_in(
        &db,
        OWNER,
        BOT,
        place_request(PlaceCrossing::Enter, false),
        TaskCreator::Owner,
        None,
        now(),
    )
    .await
    .unwrap_err();
    assert_code(
        &error,
        axum::http::StatusCode::CONFLICT,
        PLACE_LIMIT_REACHED,
    );
}

#[tokio::test]
async fn the_place_list_holds_only_what_phones_should_watch() {
    let db = database().await;
    allow_location(&db, BOT).await;
    let live = make_place(&db, PlaceCrossing::Both, true).await;
    let done = make_place(&db, PlaceCrossing::Enter, false).await;
    let expired = make_place(&db, PlaceCrossing::Enter, false).await;
    let paused = make_place(&db, PlaceCrossing::Enter, false).await;
    bot_task::ActiveModel {
        id: Set(done.id.clone()),
        last_run_at: Set(Some(now())),
        ..Default::default()
    }
    .update(&db)
    .await
    .unwrap();
    bot_task::ActiveModel {
        id: Set(expired.id.clone()),
        place_until: Set(Some(at(-60))),
        ..Default::default()
    }
    .update(&db)
    .await
    .unwrap();
    bot_task::ActiveModel {
        id: Set(paused.id.clone()),
        enabled: Set(false),
        ..Default::default()
    }
    .update(&db)
    .await
    .unwrap();
    make(&db, TaskKind::Cron).await;

    insert_bot(&db, "bot_c", OWNER, "SERVER").await;
    create_in(
        &db,
        OWNER,
        "bot_c",
        place_request(PlaceCrossing::Enter, false),
        TaskCreator::Owner,
        None,
        now(),
    )
    .await
    .unwrap_err();

    insert_bot(&db, MEMBER_BOT, MEMBER, "SERVER").await;
    allow_location(&db, MEMBER_BOT).await;
    create_in(
        &db,
        MEMBER,
        MEMBER_BOT,
        place_request(PlaceCrossing::Enter, false),
        TaskCreator::Owner,
        None,
        now(),
    )
    .await
    .unwrap();

    let listed = watched_list_in(&db, OWNER, Utc::now()).await.unwrap();
    assert_eq!(listed.places.len(), 1);
    assert_eq!(listed.places[0].task_id, live.id);
    assert_eq!(listed.places[0].bot_id, BOT);

    bot::ActiveModel {
        id: Set(BOT.into()),
        capabilities: Set(vec!["scheduling".to_string()].into()),
        ..Default::default()
    }
    .update(&db)
    .await
    .unwrap();
    assert!(
        watched_list_in(&db, OWNER, Utc::now())
            .await
            .unwrap()
            .places
            .is_empty()
    );
}

#[tokio::test]
async fn a_crossing_fires_the_task_into_the_owners_chat_once() {
    let db = database().await;
    allow_location(&db, BOT).await;
    let task = make_place(&db, PlaceCrossing::Enter, false).await;
    let when = now();

    let Crossed::Sent(_, bots) = cross(&db, &task.id, PlaceCrossing::Enter, when).await else {
        panic!("the arrival fires the task");
    };
    assert_eq!(bots.len(), 1);
    let entries = triggers(&db).await;
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].sender_id, OWNER);
    assert_eq!(
        entries[0].message_id,
        fire_message_id(&task.id, when.to_utc())
    );
    let body = TriggerBody::parse(&entries[0].envelope["body"]).unwrap();
    assert_eq!(body.source, TriggerSource::Schedule);
    assert_eq!(body.ref_id, task.id);
    assert_eq!(
        body.text,
        "Location trigger: your owner arrived at Home.\n\nRemind me to water the plants"
    );
    assert_eq!(reload(&db, &task.id).await.last_run_at, Some(when));

    let again = cross(
        &db,
        &task.id,
        PlaceCrossing::Enter,
        when + Duration::minutes(30),
    )
    .await;
    assert_eq!(dropped(again), Dropped::NotWatched);
    assert_eq!(triggers(&db).await.len(), 1);
}

#[tokio::test]
async fn a_second_phone_within_ten_minutes_does_not_fire_a_repeating_place_again() {
    let db = database().await;
    allow_location(&db, BOT).await;
    let task = make_place(&db, PlaceCrossing::Both, true).await;
    let first = now();

    assert!(matches!(
        cross(&db, &task.id, PlaceCrossing::Enter, first).await,
        Crossed::Sent(..)
    ));
    let duplicate = cross(
        &db,
        &task.id,
        PlaceCrossing::Enter,
        first + Duration::minutes(2),
    )
    .await;
    assert_eq!(dropped(duplicate), Dropped::Duplicate);
    assert_eq!(triggers(&db).await.len(), 1);

    let later = first + Duration::minutes(11);
    assert!(matches!(
        cross(&db, &task.id, PlaceCrossing::Exit, later).await,
        Crossed::Sent(..)
    ));
    let entries = triggers(&db).await;
    assert_eq!(entries.len(), 2);
    let texts: Vec<String> = entries
        .iter()
        .map(|entry| TriggerBody::parse(&entry.envelope["body"]).unwrap().text)
        .collect();
    assert!(
        texts
            .iter()
            .any(|text| text.starts_with("Location trigger: your owner left Home."))
    );
}

#[tokio::test]
async fn a_crossing_in_the_wrong_direction_or_for_a_stopped_place_does_not_fire() {
    let db = database().await;
    allow_location(&db, BOT).await;
    let task = make_place(&db, PlaceCrossing::Enter, false).await;
    assert_eq!(
        dropped(cross(&db, &task.id, PlaceCrossing::Exit, now()).await),
        Dropped::Direction
    );
    assert_eq!(reload(&db, &task.id).await.last_run_at, None);

    bot_task::ActiveModel {
        id: Set(task.id.clone()),
        place_until: Set(Some(at(-60))),
        ..Default::default()
    }
    .update(&db)
    .await
    .unwrap();
    assert_eq!(
        dropped(cross(&db, &task.id, PlaceCrossing::Enter, now()).await),
        Dropped::NotWatched
    );
    assert!(triggers(&db).await.is_empty());
}

#[tokio::test]
async fn another_owners_place_task_reads_as_missing() {
    let db = database().await;
    allow_location(&db, BOT).await;
    let task = make_place(&db, PlaceCrossing::Enter, false).await;
    let time_task = make(&db, TaskKind::Cron).await;
    assert!(place_task_of(&db, OWNER, BOT, &task.id).await.is_ok());
    assert!(place_task_of(&db, MEMBER, BOT, &task.id).await.is_err());
    assert!(
        place_task_of(&db, OWNER, "bot_zzz", &task.id)
            .await
            .is_err()
    );
    assert!(place_task_of(&db, OWNER, BOT, &time_task.id).await.is_err());
}

#[tokio::test]
async fn the_time_sweep_never_fires_a_place_task() {
    let db = database().await;
    allow_location(&db, BOT).await;
    let task = make_place(&db, PlaceCrossing::Both, true).await;
    assert!(schedule_of(&task).is_none());
    assert!(
        due_in(&db, now() + Duration::days(30))
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn a_task_keeps_its_kind_and_a_new_place_arms_it_again() {
    let db = database().await;
    allow_location(&db, BOT).await;
    let task = make_place(&db, PlaceCrossing::Enter, false).await;
    cross(&db, &task.id, PlaceCrossing::Enter, now()).await;
    assert!(reload(&db, &task.id).await.last_run_at.is_some());

    let error = update_in(
        &db,
        OWNER,
        BOT,
        &task.id,
        UpdateBotTask {
            at: Some((Utc::now() + Duration::hours(1)).to_rfc3339()),
            ..Default::default()
        },
        now(),
    )
    .await
    .unwrap_err();
    assert_code(&error, axum::http::StatusCode::BAD_REQUEST, "BAD_REQUEST");

    let rearmed = update_in(
        &db,
        OWNER,
        BOT,
        &task.id,
        UpdateBotTask {
            place: Some(TaskPlace {
                label: "Office".into(),
                ..place(PlaceCrossing::Exit, true)
            }),
            ..Default::default()
        },
        now(),
    )
    .await
    .unwrap();
    assert_eq!(rearmed.last_run_at, None);
    assert_eq!(rearmed.place_label.as_deref(), Some("Office"));
    assert_eq!(rearmed.place_on.as_deref(), Some("EXIT"));

    let time_task = make(&db, TaskKind::Cron).await;
    let error = update_in(
        &db,
        OWNER,
        BOT,
        &time_task.id,
        UpdateBotTask {
            place: Some(place(PlaceCrossing::Enter, false)),
            ..Default::default()
        },
        now(),
    )
    .await
    .unwrap_err();
    assert_code(&error, axum::http::StatusCode::BAD_REQUEST, "BAD_REQUEST");
}

fn event_at(starts: DateTime<Utc>) -> TaskEvent {
    TaskEvent {
        starts_at: starts.to_rfc3339(),
        ends_at: None,
        all_day: false,
        location: Some("Room 4".into()),
        wake: None,
        wake_offsets: Vec::new(),
        external: None,
        link: None,
    }
}

fn event_request(event: TaskEvent) -> CreateBotTask {
    CreateBotTask {
        kind: Some(TaskKind::Event),
        instruction: String::new(),
        title: Some("Dentist".into()),
        event: Some(event),
        ..Default::default()
    }
}

fn external(event_id: &str) -> ExternalEventRef {
    ExternalEventRef {
        connector_id: "conn".into(),
        provider: "google".into(),
        calendar_id: "primary".into(),
        event_id: event_id.into(),
    }
}

async fn allow_calendar(db: &DatabaseConnection, bot_id: &str, scheduling: bool) {
    let mut capabilities = vec!["calendar".to_string()];
    if scheduling {
        capabilities.push("scheduling".to_string());
    }
    bot::ActiveModel {
        id: Set(bot_id.into()),
        capabilities: Set(capabilities.into()),
        ..Default::default()
    }
    .update(db)
    .await
    .unwrap();
}

async fn wake_on(db: &DatabaseConnection, offsets: Vec<u32>) {
    let bot = bot::Entity::find_by_id(BOT).one(db).await.unwrap().unwrap();
    calendar_tasks::apply_in(
        db,
        &bot,
        UpdateCalendarWake {
            enabled: Some(true),
            offsets_minutes: Some(offsets),
            ..Default::default()
        },
        now(),
    )
    .await
    .unwrap();
}

async fn make_event(
    db: &DatabaseConnection,
    event: TaskEvent,
    author: TaskCreator,
) -> bot_task::Model {
    create_in(db, OWNER, BOT, event_request(event), author, None, now())
        .await
        .unwrap()
}

#[tokio::test]
async fn an_event_task_needs_the_calendar_capability_and_the_owners_own_chat() {
    let db = database().await;
    let event = event_at(Utc::now() + Duration::hours(5));
    let error = create_in(
        &db,
        OWNER,
        BOT,
        event_request(event.clone()),
        TaskCreator::Owner,
        None,
        now(),
    )
    .await
    .unwrap_err();
    assert_code(
        &error,
        axum::http::StatusCode::FORBIDDEN,
        TASK_CAPABILITY_OFF,
    );

    allow_calendar(&db, BOT, true).await;
    team(&db, ConversationEncryption::Plain).await;
    asked_in(&db, "turn-team", "team", MEMBER).await;
    let origin = origin_of_turn(&db, OWNER, BOT, "turn-team")
        .await
        .unwrap()
        .unwrap();
    let error = create_in(
        &db,
        OWNER,
        BOT,
        event_request(event.clone()),
        TaskCreator::Bot,
        Some(&origin),
        now(),
    )
    .await
    .unwrap_err();
    assert_code(
        &error,
        axum::http::StatusCode::CONFLICT,
        CALENDAR_OWNER_CHAT_ONLY,
    );

    let task = make_event(&db, event, TaskCreator::Owner).await;
    assert_eq!(task.kind, "EVENT");
    assert!(task.conversation_id.is_none());
}

#[tokio::test]
async fn an_event_task_refuses_at_place_and_a_missing_event() {
    let db = database().await;
    allow_calendar(&db, BOT, false).await;
    let event = event_at(Utc::now() + Duration::hours(5));
    let mut with_at = event_request(event.clone());
    with_at.at = Some((Utc::now() + Duration::hours(1)).to_rfc3339());
    let mut without_event = event_request(event);
    without_event.event = None;
    let mut untitled = without_event.clone();
    untitled.event = Some(event_at(Utc::now() + Duration::hours(5)));
    untitled.title = None;
    for request in [with_at, without_event, untitled] {
        let error = create_in(&db, OWNER, BOT, request, TaskCreator::Owner, None, now())
            .await
            .unwrap_err();
        assert_eq!(
            error.status(),
            axum::http::StatusCode::BAD_REQUEST,
            "{error:?}"
        );
    }
}

#[tokio::test]
async fn an_events_wake_ups_come_from_the_bots_settings_and_its_own_override() {
    let db = database().await;
    allow_calendar(&db, BOT, false).await;
    let start = Utc::now() + Duration::hours(5);
    let quiet = make_event(&db, event_at(start), TaskCreator::Owner).await;
    assert_eq!(quiet.next_run_at, None);
    assert!(!quiet.enabled);

    let mut own = event_at(start);
    own.wake = Some(EventWake {
        enabled: true,
        offsets_minutes: vec![60],
    });
    let own = make_event(&db, own, TaskCreator::Owner).await;
    let stored = calendar_tasks::event_of(&own).unwrap();
    assert_eq!(stored.wake_offsets, vec![60]);
    assert_eq!(
        own.next_run_at.unwrap().timestamp(),
        (start - Duration::minutes(60)).timestamp()
    );
    assert!(own.enabled);

    wake_on(&db, vec![30]).await;
    let quiet = reload(&db, &quiet.id).await;
    assert_eq!(
        quiet.next_run_at.unwrap().timestamp(),
        (start - Duration::minutes(30)).timestamp()
    );
    assert!(quiet.enabled);
    assert_eq!(quiet.monitoring, Some(true));
    let own = reload(&db, &own.id).await;
    assert_eq!(
        own.next_run_at.unwrap().timestamp(),
        (start - Duration::minutes(60)).timestamp()
    );
}

#[tokio::test]
async fn an_event_of_a_connected_calendar_is_one_bot_written_row() {
    let db = database().await;
    allow_calendar(&db, BOT, false).await;
    wake_on(&db, vec![15]).await;
    let start = Utc::now() + Duration::hours(5);
    let mut event = event_at(start);
    event.external = Some(external("evt-1"));
    let first = make_event(&db, event.clone(), TaskCreator::Owner).await;
    assert_eq!(first.created_by, "BOT");
    assert_eq!(first.owner_written, Some(false));
    assert!(first.request_message_id.is_none());

    let mut moved = event_at(start + Duration::hours(1));
    moved.external = Some(external("evt-1"));
    let second = make_event(&db, moved, TaskCreator::Owner).await;
    assert_eq!(second.id, first.id);
    assert_eq!(
        second.next_run_at.unwrap().timestamp(),
        (start + Duration::hours(1) - Duration::minutes(15)).timestamp()
    );
    let rows = calendar_tasks::rows_of(&db, BOT).await.unwrap();
    assert_eq!(rows.len(), 1);

    let mut other = event_at(start);
    other.external = Some(external("evt-2"));
    make_event(&db, other, TaskCreator::Bot).await;
    assert_eq!(calendar_tasks::rows_of(&db, BOT).await.unwrap().len(), 2);
}

#[tokio::test]
async fn events_have_their_own_cap_and_do_not_use_up_the_task_cap() {
    let db = database().await;
    allow_calendar(&db, BOT, true).await;
    let start = Utc::now() + Duration::hours(5);
    let rows = (0..MAX_EVENTS_PER_BOT).map(|index| bot_task::ActiveModel {
        id: Set(format!("event-{index}")),
        bot_id: Set(BOT.into()),
        owner_id: Set(OWNER.into()),
        kind: Set("EVENT".into()),
        instruction: Set(String::new()),
        title: Set(format!("Event {index}")),
        enabled: Set(false),
        created_by: Set("OWNER".into()),
        created_at: Set(now()),
        updated_at: Set(now()),
        event: Set(Some(serde_json::to_value(event_at(start)).unwrap())),
        ..Default::default()
    });
    bot_task::Entity::insert_many(rows).exec(&db).await.unwrap();

    let error = create_in(
        &db,
        OWNER,
        BOT,
        event_request(event_at(start)),
        TaskCreator::Owner,
        None,
        now(),
    )
    .await
    .unwrap_err();
    assert_code(
        &error,
        axum::http::StatusCode::CONFLICT,
        EVENT_LIMIT_REACHED,
    );
    for _ in 0..MAX_TASKS_PER_BOT {
        make(&db, TaskKind::Once).await;
    }
}

#[tokio::test]
async fn moving_an_event_arms_it_again_and_an_unmoved_one_keeps_its_runs() {
    let db = database().await;
    allow_calendar(&db, BOT, false).await;
    wake_on(&db, vec![15]).await;
    let start = Utc::now() + Duration::hours(5);
    let task = make_event(&db, event_at(start), TaskCreator::Owner).await;
    bot_task::ActiveModel {
        id: Set(task.id.clone()),
        last_run_at: Set(Some(now())),
        ..Default::default()
    }
    .update(&db)
    .await
    .unwrap();

    let renamed = update_in(
        &db,
        OWNER,
        BOT,
        &task.id,
        UpdateBotTask {
            title: Some("Dentist, 2nd visit".into()),
            ..Default::default()
        },
        now(),
    )
    .await
    .unwrap();
    assert!(renamed.last_run_at.is_some());
    assert_eq!(renamed.title, "Dentist, 2nd visit");

    let later = start + Duration::hours(2);
    let moved = update_in(
        &db,
        OWNER,
        BOT,
        &task.id,
        UpdateBotTask {
            event: Some(event_at(later)),
            ..Default::default()
        },
        now(),
    )
    .await
    .unwrap();
    assert!(moved.last_run_at.is_none());
    assert_eq!(
        moved.next_run_at.unwrap().timestamp(),
        (later - Duration::minutes(15)).timestamp()
    );
    assert!(moved.enabled);

    let error = update_in(
        &db,
        OWNER,
        BOT,
        &task.id,
        UpdateBotTask {
            at: Some((Utc::now() + Duration::hours(1)).to_rfc3339()),
            ..Default::default()
        },
        now(),
    )
    .await
    .unwrap_err();
    assert_eq!(error.status(), axum::http::StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn an_event_wake_up_writes_the_wake_text_and_moves_to_the_next_wake() {
    let db = database().await;
    allow_calendar(&db, BOT, false).await;
    wake_on(&db, vec![15]).await;
    let start = Utc::now() + Duration::days(1);
    let task = create_in(
        &db,
        OWNER,
        BOT,
        CreateBotTask {
            cron: Some("0 9 * * *".into()),
            tz: Some("Europe/Berlin".into()),
            ..event_request(event_at(start))
        },
        TaskCreator::Owner,
        None,
        now(),
    )
    .await
    .unwrap();
    let due = Utc::now() - Duration::minutes(1);
    let task = bot_task::ActiveModel {
        id: Set(task.id),
        next_run_at: Set(Some(due.fixed_offset())),
        ..Default::default()
    }
    .update(&db)
    .await
    .unwrap();

    let when = now();
    assert!(matches!(fire(&db, &task, when).await, Fired::Sent(..)));
    let entries = triggers(&db).await;
    assert_eq!(entries.len(), 1);
    let text = entries[0].envelope["body"]["text"].as_str().unwrap();
    assert!(text.starts_with(WAKE_NOTE_PREFIX), "{text}");
    assert!(text.contains(&task.id), "{text}");
    let after = reload(&db, &task.id).await;
    assert!(after.last_run_at.is_some());
    assert!(after.next_run_at.is_some_and(|next| next > when));
    assert!(after.enabled);
}

#[tokio::test]
async fn a_one_off_event_is_done_after_its_last_wake_up() {
    let db = database().await;
    allow_calendar(&db, BOT, false).await;
    wake_on(&db, vec![15]).await;
    let task = make_event(
        &db,
        event_at(Utc::now() + Duration::minutes(10)),
        TaskCreator::Owner,
    )
    .await;
    let task = bot_task::ActiveModel {
        id: Set(task.id),
        next_run_at: Set(Some((Utc::now() - Duration::seconds(5)).fixed_offset())),
        ..Default::default()
    }
    .update(&db)
    .await
    .unwrap();
    assert!(matches!(fire(&db, &task, now()).await, Fired::Sent(..)));
    let after = reload(&db, &task.id).await;
    assert_eq!(after.next_run_at, None);
    assert!(!after.enabled);
}

#[tokio::test]
async fn the_sweep_fires_event_tasks_of_bots_that_hold_calendar_only() {
    let db = database().await;
    allow_calendar(&db, BOT, false).await;
    wake_on(&db, vec![15]).await;
    let task = make_event(
        &db,
        event_at(Utc::now() + Duration::hours(3)),
        TaskCreator::Owner,
    )
    .await;
    bot_task::ActiveModel {
        id: Set(task.id.clone()),
        next_run_at: Set(Some(at(0))),
        ..Default::default()
    }
    .update(&db)
    .await
    .unwrap();
    let due = due_in(&db, now()).await.unwrap();
    assert_eq!(due.len(), 1);
    let bot_row = bot::Entity::find_by_id(BOT)
        .one(&db)
        .await
        .unwrap()
        .unwrap();
    assert!(super::tasks::can_fire(&bot_row, &due[0]));

    allow_scheduling(&db, BOT).await;
    let bot_row = bot::Entity::find_by_id(BOT)
        .one(&db)
        .await
        .unwrap()
        .unwrap();
    assert!(!super::tasks::can_fire(&bot_row, &due[0]));
    assert!(super::tasks::can_fire(
        &bot_row,
        &make(&db, TaskKind::Once).await
    ));
}

#[tokio::test]
async fn changing_the_calendar_settings_works_every_event_out_again() {
    let db = database().await;
    allow_calendar(&db, BOT, false).await;
    let start = Utc::now() + Duration::hours(5);
    let mut skipped = event_at(start);
    skipped.all_day = true;
    let plain = make_event(&db, event_at(start), TaskCreator::Owner).await;
    let all_day = make_event(&db, skipped, TaskCreator::Owner).await;
    assert!(!plain.enabled && !all_day.enabled);

    let bot_row = bot::Entity::find_by_id(BOT)
        .one(&db)
        .await
        .unwrap()
        .unwrap();
    let (wake, changed) = calendar_tasks::apply_in(
        &db,
        &bot_row,
        UpdateCalendarWake {
            enabled: Some(true),
            ..Default::default()
        },
        now(),
    )
    .await
    .unwrap();
    assert_eq!(
        wake,
        CalendarWake {
            enabled: true,
            ..CalendarWake::default()
        }
    );
    assert_eq!(changed.len(), 1);
    assert!(reload(&db, &plain.id).await.enabled);
    assert!(!reload(&db, &all_day.id).await.enabled);
}

#[tokio::test]
async fn native_summaries_require_the_live_bot_owner_and_bound_the_request() {
    use crate::routes::bots::tasks::task_summaries;
    let db = database().await;
    let task = make(&db, TaskKind::Once).await;
    let ids = vec![BOT.to_string(), "unknown".into()];
    assert!(
        task_summaries(&db, "someone-else", ids.clone())
            .await
            .unwrap()
            .is_empty()
    );
    let rows = task_summaries(&db, OWNER, ids.clone()).await.unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].id, task.id);
    assert!(
        task_summaries(&db, OWNER, vec![BOT.into(); 101])
            .await
            .is_err()
    );
    bot::ActiveModel {
        id: Set(BOT.into()),
        deleted_at: Set(Some(now())),
        ..Default::default()
    }
    .update(&db)
    .await
    .unwrap();
    assert!(task_summaries(&db, OWNER, ids).await.unwrap().is_empty());
}

#[tokio::test]
async fn a_turn_in_a_further_chat_keeps_its_tasks_there_and_the_owner_scope_reaches_all() {
    let db = database().await;
    let main = trigger_conversation(&db, OWNER, BOT, now())
        .await
        .unwrap()
        .expect("plain conversation");
    let further = "side";
    conversation(&db, further, "DIRECT", "PLAIN", &[OWNER, BOT]).await;
    asked_in(&db, "turn-side", further, OWNER).await;
    asked_in(&db, "turn-main", &main, OWNER).await;

    assert_eq!(
        origin_of_turn(&db, OWNER, BOT, "turn-main").await.unwrap(),
        None
    );
    let origin = origin_of_turn(&db, OWNER, BOT, "turn-side")
        .await
        .unwrap()
        .expect("a further chat keeps its tasks");
    assert_eq!(
        origin,
        TaskOrigin {
            conversation_id: further.into(),
            requested_by: OWNER.into(),
        }
    );
    let task = create_in(
        &db,
        OWNER,
        BOT,
        request(TaskKind::Once),
        TaskCreator::Bot,
        Some(&origin),
        now(),
    )
    .await
    .unwrap();
    assert_eq!(task.conversation_id.as_deref(), Some(further));
    assert_eq!(
        scope_of_turn(&db, OWNER, BOT, "turn-side").await.unwrap(),
        TaskScope::Everything
    );
}
