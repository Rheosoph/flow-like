use super::skills::{
    Origin, SKILLS_CAPABILITY, active_skills, create_in, delete_in, list_in, package_skill_in,
    set_status_in, update_in, workflow_specs, workflow_tools,
};
use crate::{
    entity::{bot, bot_skill, event},
    routes::app::events::db::event_to_db_model,
    routes::inbox::fixture::{database as inbox_database, insert_bot},
};
use axum::http::StatusCode;
use chrono::Utc;
use flow_like::flow::copilot::{BotRunContext, WorkflowSpec, WorkflowTool};
use flow_like::flow::event::{Event, EventInput};
use flow_like_types::bot::BotCapability;
use flow_like_types::bot_skill::{CreateBotSkill, SkillSource, SkillStatus, UpdateBotSkill};
use sea_orm::{
    ActiveModelTrait, ConnectionTrait, DatabaseConnection, EntityTrait, Schema, Set,
    sea_query::Table,
};
use serde_json::json;
use std::collections::HashMap;

async fn database() -> DatabaseConnection {
    let db = inbox_database().await;
    db.execute_unprepared(
        r#"CREATE TABLE public."BotSkill" (
            "id" TEXT PRIMARY KEY, "botId" TEXT NOT NULL, "name" TEXT NOT NULL,
            "description" TEXT NOT NULL, "body" TEXT NOT NULL, "source" TEXT NOT NULL,
            "status" TEXT NOT NULL, "tools" TEXT NOT NULL, "createdAt" TEXT NOT NULL,
            "updatedAt" TEXT NOT NULL)"#,
    )
    .await
    .unwrap();
    db
}

async fn skilled_bot(db: &DatabaseConnection, id: &str, owner: &str) {
    insert_bot(db, id, owner, "SERVER").await;
    let mut row: bot::ActiveModel = bot::Entity::find_by_id(id)
        .one(db)
        .await
        .unwrap()
        .unwrap()
        .into();
    row.capabilities = Set(vec![SKILLS_CAPABILITY.to_string()].into());
    row.update(db).await.unwrap();
}

fn skill(name: &str) -> CreateBotSkill {
    CreateBotSkill {
        name: name.into(),
        description: "Writes the weekly report".into(),
        body: "Collect the numbers, then write three bullet points.".into(),
        tools: Vec::new(),
    }
}

#[tokio::test]
async fn another_users_bot_gives_404_on_every_skill_route() {
    let db = database().await;
    skilled_bot(&db, "bot-a", "user-a").await;
    let now = Utc::now().fixed_offset();
    let made = create_in(
        &db,
        "user-a",
        "bot-a",
        skill("weekly"),
        Origin::owner(),
        now,
    )
    .await
    .unwrap();
    assert_eq!(made.status, SkillStatus::Active.stored());

    let not_found =
        |error: crate::error::ApiError| assert_eq!(error.status(), StatusCode::NOT_FOUND);
    not_found(list_in(&db, "user-b", "bot-a").await.unwrap_err());
    not_found(
        create_in(&db, "user-b", "bot-a", skill("other"), Origin::owner(), now)
            .await
            .unwrap_err(),
    );
    not_found(
        update_in(
            &db,
            "user-b",
            "bot-a",
            &made.id,
            UpdateBotSkill {
                body: Some("hijacked".into()),
                ..Default::default()
            },
            now,
        )
        .await
        .unwrap_err(),
    );
    for status in [SkillStatus::Active, SkillStatus::Disabled] {
        not_found(
            set_status_in(&db, "user-b", "bot-a", &made.id, status, now)
                .await
                .unwrap_err(),
        );
    }
    not_found(
        delete_in(&db, "user-b", "bot-a", &made.id)
            .await
            .unwrap_err(),
    );

    let row = bot_skill::Entity::find_by_id(made.id.clone())
        .one(&db)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.body, made.body);
}

#[tokio::test]
async fn a_skill_is_reachable_only_through_its_own_bot() {
    let db = database().await;
    skilled_bot(&db, "bot-a", "user-a").await;
    skilled_bot(&db, "bot-b", "user-a").await;
    let now = Utc::now().fixed_offset();
    let made = create_in(
        &db,
        "user-a",
        "bot-a",
        skill("weekly"),
        Origin::owner(),
        now,
    )
    .await
    .unwrap();
    let error = delete_in(&db, "user-a", "bot-b", &made.id)
        .await
        .unwrap_err();
    assert_eq!(error.status(), StatusCode::NOT_FOUND);
    assert!(delete_in(&db, "user-a", "bot-a", &made.id).await.is_ok());
}

#[tokio::test]
async fn skills_need_the_capability_and_only_active_ones_are_indexed() {
    let db = database().await;
    insert_bot(&db, "bare", "user-a", "SERVER").await;
    let now = Utc::now().fixed_offset();
    let refused = create_in(&db, "user-a", "bare", skill("weekly"), Origin::owner(), now)
        .await
        .unwrap_err();
    assert_eq!(refused.status(), StatusCode::FORBIDDEN);

    skilled_bot(&db, "bot-a", "user-a").await;
    create_in(&db, "user-a", "bot-a", skill("owned"), Origin::owner(), now)
        .await
        .unwrap();
    let proposed = create_in(
        &db,
        "user-a",
        "bot-a",
        skill("proposed"),
        Origin::proposed_by_bot(),
        now,
    )
    .await
    .unwrap();
    assert_eq!(proposed.status, SkillStatus::Pending.stored());
    let context = BotRunContext {
        bot_id: "bot-a".into(),
        ..Default::default()
    };
    let names = |(index, _): (Vec<flow_like_types::bot_skill::SkillIndexEntry>, _)| {
        index
            .into_iter()
            .map(|entry| entry.name)
            .collect::<Vec<_>>()
    };
    assert_eq!(
        names(active_skills(&db, &context).await.unwrap()),
        ["owned"]
    );
    set_status_in(
        &db,
        "user-a",
        "bot-a",
        &proposed.id,
        SkillStatus::Active,
        now,
    )
    .await
    .unwrap();
    assert_eq!(
        names(active_skills(&db, &context).await.unwrap()),
        ["owned", "proposed"]
    );
}

async fn from_package(db: &DatabaseConnection, row: bot_skill::Model, status: SkillStatus) {
    let mut active: bot_skill::ActiveModel = row.into();
    active.source = Set(SkillSource::Package {
        id: "acme.tools".into(),
        version: "1.0.0".into(),
    }
    .stored());
    active.status = Set(status.stored().to_string());
    active.update(db).await.unwrap();
}

#[tokio::test]
async fn only_an_active_package_skill_of_the_callers_bot_names_a_package() {
    let db = database().await;
    skilled_bot(&db, "bot-a", "user-a").await;
    let now = Utc::now().fixed_offset();
    let made =
        |name: &'static str| create_in(&db, "user-a", "bot-a", skill(name), Origin::owner(), now);
    let tools = made("tools").await.unwrap();
    let pending = made("pending").await.unwrap();
    let plain = made("plain").await.unwrap();
    from_package(&db, tools.clone(), SkillStatus::Active).await;
    from_package(&db, pending.clone(), SkillStatus::Pending).await;

    let (skill, package_id) = package_skill_in(&db, "user-a", "bot-a", &tools.id)
        .await
        .unwrap();
    assert_eq!(
        (skill.name.as_str(), package_id.as_str()),
        ("tools", "acme.tools")
    );

    for (owner, id, expected) in [
        ("user-a", &pending.id, StatusCode::NOT_FOUND),
        ("user-a", &plain.id, StatusCode::BAD_REQUEST),
        ("user-b", &tools.id, StatusCode::NOT_FOUND),
    ] {
        let refused = package_skill_in(&db, owner, "bot-a", id).await.unwrap_err();
        assert_eq!(refused.status(), expected, "{owner} {id}");
    }
}

async fn with_events(db: &DatabaseConnection) {
    let source = Schema::new(db.get_database_backend()).create_table_from_entity(event::Entity);
    let mut table = Table::create();
    table.table(source.get_table_name().unwrap().clone());
    for column in source.get_columns() {
        table.col(column.clone());
    }
    db.execute(&table).await.unwrap();
}

fn workflow(tool: &str, app_id: &str) -> CreateBotSkill {
    let spec = WorkflowSpec {
        version: 1,
        tool: tool.into(),
        app_id: app_id.into(),
        description: "Mails the newest invoice.".into(),
        inputs: json!({ "type": "object", "properties": { "to": { "type": "string" } } }),
        steps: Vec::new(),
        board: json!({}),
        event: json!({}),
    };
    CreateBotSkill {
        name: format!(
            "workflow-{}",
            tool.trim_start_matches("wf_").replace('_', "-")
        ),
        description: "Mails the newest invoice.".into(),
        body: format!(
            "Mails the newest invoice.\n\n```flow-like-workflow\n{}\n```\n",
            serde_json::to_string_pretty(&spec).unwrap()
        ),
        tools: Vec::new(),
    }
}

fn workflow_event(id: &str, name: &str, active: bool, inputs: Vec<EventInput>) -> Event {
    Event {
        id: id.into(),
        name: name.into(),
        description: String::new(),
        board_id: "wf-board".into(),
        board_version: None,
        node_id: "entry".into(),
        variables: HashMap::new(),
        config: Vec::new(),
        active,
        canary: None,
        variants: Vec::new(),
        priority: 0,
        event_type: "api".into(),
        notes: None,
        event_version: (0, 0, 1),
        created_at: std::time::UNIX_EPOCH,
        updated_at: std::time::UNIX_EPOCH,
        default_page_id: None,
        inputs,
        route: None,
        is_default: false,
        execution_mode: Default::default(),
        exposure: Default::default(),
        correlation_mappings: None,
        keep_full_logs: false,
        execution_tier: None,
    }
}

fn order_pin() -> EventInput {
    EventInput {
        id: "pin-order".into(),
        name: "order".into(),
        friendly_name: "Order".into(),
        description: String::new(),
        data_type: "String".into(),
        value_type: "Normal".into(),
        schema: None,
        default_value: None,
        optional: false,
        index: 1,
        sensitive: false,
        valid_values: None,
        range: None,
        step: None,
        default_omitted: false,
        inputs_format: 0,
    }
}

#[tokio::test]
async fn an_approved_workflow_is_a_tool_once_its_event_exists_in_an_app_the_bot_may_use() {
    let db = database().await;
    with_events(&db).await;
    skilled_bot(&db, "bot-a", "user-a").await;
    let now = Utc::now().fixed_offset();
    for (request, origin) in [
        (workflow("wf_mail", "app-workspace"), Origin::owner()),
        (workflow("wf_unbuilt", "app-workspace"), Origin::owner()),
        (workflow("wf_asleep", "app-workspace"), Origin::owner()),
        (workflow("wf_elsewhere", "app-foreign"), Origin::owner()),
        (
            workflow("wf_pending", "app-workspace"),
            Origin::proposed_by_bot(),
        ),
        (skill("weekly"), Origin::owner()),
    ] {
        create_in(&db, "user-a", "bot-a", request, origin, now)
            .await
            .unwrap();
    }
    for (app, event) in [
        (
            "app-workspace",
            workflow_event("event-mail", "wf_mail", true, vec![order_pin()]),
        ),
        (
            "app-workspace",
            workflow_event("event-asleep", "wf_asleep", false, Vec::new()),
        ),
        (
            "app-workspace",
            workflow_event("event-pending", "wf_pending", true, Vec::new()),
        ),
        (
            "app-foreign",
            workflow_event("event-elsewhere", "wf_elsewhere", true, Vec::new()),
        ),
        (
            "app-other",
            workflow_event("event-other", "wf_mail", true, Vec::new()),
        ),
    ] {
        event::Entity::insert(event_to_db_model(app, &event))
            .exec(&db)
            .await
            .unwrap();
    }
    let context = BotRunContext {
        bot_id: "bot-a".into(),
        capabilities: vec![BotCapability::Skills, BotCapability::Workflows],
        workspace_app_id: Some("app-workspace".into()),
        ..Default::default()
    };

    let (index, tools) = active_skills(&db, &context).await.unwrap();
    assert_eq!(
        index
            .iter()
            .map(|entry| entry.name.as_str())
            .collect::<Vec<_>>(),
        [
            "weekly",
            "workflow-asleep",
            "workflow-elsewhere",
            "workflow-mail",
            "workflow-unbuilt"
        ]
    );
    assert_eq!(
        tools,
        [WorkflowTool {
            name: "wf_mail".into(),
            description: "Mails the newest invoice.".into(),
            app_id: "app-workspace".into(),
            event_id: "event-mail".into(),
            input_schema: json!({
                "type": "object",
                "properties": { "order": { "type": "string", "description": "Order" } },
                "required": ["order"],
            })
            .to_string(),
        }]
    );
}

#[tokio::test]
async fn without_workflows_and_skills_both_on_no_workflow_is_a_tool_and_events_are_not_read() {
    let db = database().await;
    skilled_bot(&db, "bot-a", "user-a").await;
    let now = Utc::now().fixed_offset();
    for request in [workflow("wf_mail", "app-workspace"), skill("weekly")] {
        create_in(&db, "user-a", "bot-a", request, Origin::owner(), now)
            .await
            .unwrap();
    }
    let rows = bot_skill::Entity::find().all(&db).await.unwrap();
    for capabilities in [
        vec![BotCapability::Skills],
        vec![BotCapability::Workflows],
        Vec::new(),
    ] {
        let context = BotRunContext {
            bot_id: "bot-a".into(),
            capabilities: capabilities.clone(),
            workspace_app_id: Some("app-workspace".into()),
            ..Default::default()
        };
        assert!(
            workflow_specs(&rows, &context).is_empty(),
            "{capabilities:?}"
        );
        let (index, tools) = active_skills(&db, &context).await.unwrap();
        assert_eq!(index.len(), 2, "{capabilities:?}");
        assert!(tools.is_empty(), "{capabilities:?}");
    }
    assert_eq!(
        workflow_tools(&db, &[]).await.unwrap(),
        Vec::<WorkflowTool>::new(),
        "no Event table here, so any Event query would fail"
    );

    let on = BotRunContext {
        bot_id: "bot-a".into(),
        capabilities: vec![BotCapability::Skills, BotCapability::Workflows],
        workspace_app_id: Some("app-workspace".into()),
        ..Default::default()
    };
    assert_eq!(workflow_specs(&rows, &on).len(), 1);
    assert!(
        workflow_tools(&db, &workflow_specs(&rows, &on))
            .await
            .is_err(),
        "with a workflow the Event table is read"
    );
}
