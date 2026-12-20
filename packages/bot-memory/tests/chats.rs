//! Further 1:1 chats with the owner: their own positions, summaries and state, the owner's
//! facts and entities, and evidence that only resolves in the chat it came from.

use std::collections::HashSet;
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use flow_like_bot_memory::ModelBudget;
use flow_like_bot_memory::compaction::CompactionConfig;
use flow_like_bot_memory::engine::MemoryEngine;
use flow_like_bot_memory::facts::{Evidence, Fact, FactKind, OTHER_CHAT};
use flow_like_bot_memory::host::{
    FactAdmin, MemorySession, PublishedSegment, SegmentSink, SessionOptions, TurnRequest, Tz,
};
use flow_like_bot_memory::model::{FactSource, HistoryItem, Role, Seq};
use flow_like_bot_memory::store::{CompactionState, FactFilter, MemoryStores};
use flow_like_bot_memory::testing::{HashEmbedder, MemoryHistory, StubLlm};
use flow_like_bot_memory::text::content_hash;
use flow_like_bot_memory::tools::{MemorySaveArgs, WriteGate, WriteOutcome, memory_save};
use flow_like_storage::databases::vector::lancedb::connect_lance;
use flow_like_storage::lancedb::Connection;
use flow_like_types::Result;
use tempfile::TempDir;

const WINDOW: u32 = 100_000;
const CHAT_KEY: &str = "account/further-chat";

struct Sink;

#[async_trait]
impl SegmentSink for Sink {
    async fn published(&self) -> Result<HashSet<String>> {
        Ok(HashSet::new())
    }
    async fn write(&self, _: &PublishedSegment) -> Result<()> {
        Ok(())
    }
}

fn now() -> DateTime<Utc> {
    DateTime::parse_from_rfc3339("2026-12-19T12:00:00Z")
        .unwrap()
        .into()
}

async fn connection(dir: &TempDir) -> Connection {
    connect_lance(dir.path().to_str().unwrap())
        .execute()
        .await
        .unwrap()
}

fn embedder() -> Arc<HashEmbedder> {
    Arc::new(HashEmbedder::new("hash", 64))
}

fn engine(stores: MemoryStores) -> MemoryEngine {
    MemoryEngine::new(
        stores,
        Arc::new(StubLlm::new()),
        CompactionConfig::default(),
        Tz::UTC,
    )
}

fn evidence(seq: Seq, chat: Option<&str>, trust: Option<FactSource>) -> Evidence {
    Evidence {
        seq,
        message_id: format!("msg_{seq}_{}", chat.unwrap_or("main")),
        chat: chat.map(str::to_string),
        speaker: None,
        part: None,
        quote: "quoted".into(),
        at: now(),
        partial: false,
        trust,
    }
}

fn fact(id: &str, text: &str, kind: FactKind, evidence: Vec<Evidence>) -> Fact {
    Fact {
        id: id.into(),
        text: text.into(),
        kind,
        subject: "user".into(),
        subject_id: None,
        object: None,
        object_id: None,
        relation: None,
        geojson: None,
        time: None,
        expires_at: None,
        valid_from: None,
        valid_to: None,
        recorded_at: now(),
        expired_at: None,
        evidence,
        segment_id: None,
        source: FactSource::UserStated,
        confidence: 0.9,
        superseded_by: None,
        content_hash: content_hash("user", text),
    }
}

fn save_args(text: &str) -> MemorySaveArgs {
    MemorySaveArgs {
        geojson: None,
        time: None,
        ttl_seconds: None,
        text: text.into(),
        evidence_seq: None,
        kind: Some("preference".into()),
        subject: None,
        object: None,
        relation: None,
        valid_from: None,
        valid_to: None,
    }
}

async fn table_names(connection: &Connection) -> Vec<String> {
    connection.table_names().execute().await.unwrap()
}

async fn session(connection: &Connection, chat_key: Option<&str>) -> MemorySession {
    let mut options = SessionOptions::new(ModelBudget::hosted(32_768, 4_096), Tz::UTC);
    options.chat_key = chat_key.map(str::to_string);
    MemorySession::open(
        connection.clone(),
        None,
        Arc::new(StubLlm::new()),
        embedder(),
        Arc::new(Sink),
        options,
    )
    .await
}

fn turn(trigger_seq: Seq) -> TurnRequest<'static> {
    TurnRequest {
        trigger_seq,
        state_block: "",
        about_you: "",
        open_task_seqs: &[],
        now: now(),
    }
}

#[tokio::test]
async fn a_further_chat_keeps_its_own_tables_and_writes_the_owners_facts() {
    let dir = TempDir::new().unwrap();
    let connection = connection(&dir).await;
    let main = MemoryStores::open(connection.clone(), embedder(), None).await;
    let chat = MemoryStores::open_chat(connection.clone(), embedder(), None, CHAT_KEY).await;
    let scope = chat.chat_scope().unwrap().to_string();
    assert_eq!(chat.facts.chat(), Some(scope.as_str()));
    assert_eq!(main.chat_scope(), None);
    assert_eq!(main.facts.chat(), None);

    let chat_engine = engine(chat);
    let said = HistoryItem::new(3, "m3", Role::User, now(), "I drink my coffee black.");
    let WriteOutcome::Done((saved, _)) = memory_save(
        &chat_engine,
        &save_args("The user drinks coffee black."),
        &said,
        WriteGate::default(),
        now(),
    )
    .await
    .unwrap() else {
        panic!("the owner's preference was not saved");
    };
    assert_eq!(saved.evidence[0].chat.as_deref(), Some(scope.as_str()));
    assert_eq!(saved.evidence[0].trust, Some(FactSource::UserStated));
    let shared = main.facts.get(&saved.id).await.unwrap().unwrap();
    assert_eq!(
        shared.evidence, saved.evidence,
        "the chat wrote the owner's fact table"
    );

    let chat = chat_engine.stores();
    chat.history
        .index(std::slice::from_ref(&said))
        .await
        .unwrap();
    let mut state = chat.state.load().await.unwrap();
    state.compacted_through = Some(3);
    chat.state.save(&state).await.unwrap();
    assert_eq!(chat.history.count().await.unwrap(), 1);
    assert_eq!(main.history.count().await.unwrap(), 0);
    assert_eq!(main.state.load().await.unwrap().compacted_through, None);
    let names = table_names(&connection).await;
    for table in ["history", "state"] {
        assert!(
            names.contains(&format!("memory_chat_{scope}_{table}")),
            "{names:?}"
        );
    }
    assert!(
        names.iter().all(|name| !name.starts_with("memory_room_")),
        "a chat is no room: {names:?}"
    );

    let admin = FactAdmin::open(connection.clone(), None).await;
    let views = admin.list_views(false).await.unwrap();
    assert_eq!(views.len(), 1, "chat facts are listed once, as the owner's");
    assert_eq!(views[0].conversation_scope, None);
    assert_eq!(views[0].evidence[0].chat.as_deref(), Some(scope.as_str()));

    chat_engine.reset(now()).await.unwrap();
    assert!(
        main.facts.get(&saved.id).await.unwrap().is_some(),
        "resetting a chat keeps the owner's facts"
    );
    assert_eq!(chat.history.count().await.unwrap(), 0);
    assert_eq!(chat.state.load().await.unwrap().compacted_through, None);

    chat.drop_all().await.unwrap();
    let names = table_names(&connection).await;
    assert!(names.iter().all(|name| !name.starts_with("memory_chat_")));
    assert!(names.contains(&"facts".to_string()));
    assert!(main.facts.get(&saved.id).await.unwrap().is_some());
}

#[tokio::test]
async fn resetting_all_memory_clears_further_chats_too() {
    let dir = TempDir::new().unwrap();
    let connection = connection(&dir).await;
    let chat = MemoryStores::open_chat(connection.clone(), embedder(), None, CHAT_KEY).await;
    let said = HistoryItem::new(1, "m1", Role::User, now(), "Remember the blue door.");
    chat.history
        .index(std::slice::from_ref(&said))
        .await
        .unwrap();
    chat.state
        .save(&CompactionState {
            mined_through: Some(1),
            ..Default::default()
        })
        .await
        .unwrap();
    let scope = chat.chat_scope().unwrap().to_string();
    chat.facts
        .insert(&[fact(
            "f_door",
            "The door is blue.",
            FactKind::Knowledge,
            vec![evidence(1, Some(&scope), Some(FactSource::UserStated))],
        )])
        .await
        .unwrap();

    FactAdmin::open(connection.clone(), None)
        .await
        .reset()
        .await
        .unwrap();
    let chat = MemoryStores::open_chat(connection.clone(), embedder(), None, CHAT_KEY).await;
    assert_eq!(chat.history.count().await.unwrap(), 0);
    assert_eq!(chat.state.load().await.unwrap().mined_through, None);
    assert!(chat.facts.get("f_door").await.unwrap().is_none());
}

#[tokio::test]
async fn pointers_render_only_in_the_chat_the_evidence_came_from() {
    let dir = TempDir::new().unwrap();
    let connection = connection(&dir).await;
    let chat = MemoryStores::open_chat(connection.clone(), embedder(), None, CHAT_KEY).await;
    let scope = chat.chat_scope().unwrap().to_string();
    let legacy: Fact = serde_json::from_value(serde_json::json!({
        "id": "f_legacy",
        "text": "The user lives in Lyon.",
        "kind": "profile",
        "subject": "user",
        "valid_from": null,
        "valid_to": null,
        "recorded_at": now(),
        "expired_at": null,
        "evidence": [{ "seq": 7, "message_id": "m7", "quote": "I live in Lyon", "at": now() }],
        "segment_id": "s0-1-9",
        "source": "user_stated",
        "confidence": 0.9,
        "superseded_by": null,
        "content_hash": content_hash("user", "The user lives in Lyon."),
    }))
    .unwrap();
    assert_eq!(
        legacy.evidence[0].chat, None,
        "legacy evidence is the main chat's"
    );
    assert!(legacy.line(Tz::UTC, None).contains(" · #7 · "));
    let elsewhere = legacy.line(Tz::UTC, Some(&scope));
    assert!(!elsewhere.contains("#7"), "{elsewhere}");
    assert!(elsewhere.contains(OTHER_CHAT), "{elsewhere}");

    let from_chat = fact(
        "f_chat",
        "The user likes jazz.",
        FactKind::Preference,
        vec![evidence(4, Some(&scope), Some(FactSource::UserStated))],
    );
    assert!(from_chat.line(Tz::UTC, Some(&scope)).contains(" · #4 · "));
    assert!(!from_chat.line(Tz::UTC, None).contains("#4"));
    chat.facts
        .insert(&[legacy.clone(), from_chat.clone()])
        .await
        .unwrap();

    let reader = MemoryHistory::new();
    let trigger = HistoryItem::new(
        5,
        "m5",
        Role::User,
        now(),
        "Where do I live and which music do I like? Lyon jazz",
    );
    reader.push(trigger);
    let further = session(&connection, Some(CHAT_KEY)).await;
    assert_eq!(further.engine().stores().chat_scope(), Some(scope.as_str()));
    let prepared = further.prepare(&reader, &turn(5)).await.unwrap();
    assert!(prepared.prompt.contains("Lyon"), "{}", prepared.prompt);
    assert!(prepared.prompt.contains("jazz"), "{}", prepared.prompt);
    assert!(prepared.prompt.contains("#4"), "{}", prepared.prompt);
    assert!(
        !prepared.prompt.contains("#7"),
        "main-chat positions never reach a further chat: {}",
        prepared.prompt
    );
}

#[tokio::test]
async fn deleting_a_message_in_one_chat_never_touches_another_chats_evidence() {
    let dir = TempDir::new().unwrap();
    let connection = connection(&dir).await;
    let owner = MemoryStores::open(connection.clone(), embedder(), None).await;
    let chat =
        engine(MemoryStores::open_chat(connection.clone(), embedder(), None, CHAT_KEY).await);
    let scope = chat.stores().chat_scope().unwrap().to_string();
    let user = Some(FactSource::UserStated);
    let both = fact(
        "f_both",
        "The user is vegetarian.",
        FactKind::Preference,
        vec![evidence(5, None, None), evidence(5, Some(&scope), user)],
    );
    let only_chat = fact(
        "f_chat",
        "The user plays the cello.",
        FactKind::Preference,
        vec![evidence(5, Some(&scope), user)],
    );
    let only_main = fact(
        "f_main",
        "The user lives in Lyon.",
        FactKind::Profile,
        vec![evidence(5, None, None)],
    );
    owner
        .facts
        .insert(&[both, only_chat, only_main.clone()])
        .await
        .unwrap();
    let ids = |found: Vec<Fact>| {
        let mut ids: Vec<String> = found.into_iter().map(|fact| fact.id).collect();
        ids.sort();
        ids
    };
    assert_eq!(
        ids(owner.facts.with_evidence(&[5]).await.unwrap()),
        ["f_both", "f_main"]
    );
    assert_eq!(
        ids(chat.stores().facts.with_evidence(&[5]).await.unwrap()),
        ["f_both", "f_chat"]
    );

    let main = session(&connection, None).await;
    let reader = MemoryHistory::new();
    reader.push(HistoryItem::new(
        9,
        "m9",
        Role::User,
        now(),
        "Am I vegetarian, and do I play the cello?",
    ));
    let before = main.prepare(&reader, &turn(9)).await.unwrap();
    assert!(
        before
            .prompt
            .contains(&format!("[f_chat · {OTHER_CHAT} · ")),
        "{}",
        before.prompt
    );

    let history = MemoryHistory::new();
    history.push(HistoryItem::new(
        5,
        "m5",
        Role::User,
        now(),
        "I'm vegetarian and play cello.",
    ));
    history.delete(5);
    let report = chat
        .on_messages_deleted(&[5], &history, WINDOW, now())
        .await
        .unwrap();
    assert_eq!(report.facts_deleted, ["f_chat"]);
    assert_eq!(report.facts_updated, ["f_both"]);

    let after = main.prepare(&reader, &turn(9)).await.unwrap();
    assert!(
        after.prompt.contains("[f_both · #5 · "),
        "the open main chat reads the facts another chat rewrote and pruned: {}",
        after.prompt
    );
    assert!(!after.prompt.contains("f_chat"), "{}", after.prompt);

    let facts = MemoryStores::open(connection.clone(), embedder(), None)
        .await
        .facts;
    let kept = facts.get("f_both").await.unwrap().unwrap();
    assert_eq!(kept.evidence, vec![evidence(5, None, None)]);
    assert_eq!(
        kept.source,
        FactSource::UserStated,
        "main evidence still backs it"
    );
    assert_eq!(
        facts.get("f_main").await.unwrap().unwrap().evidence,
        only_main.evidence
    );
    assert!(facts.get("f_chat").await.unwrap().is_none());
}

#[tokio::test]
async fn evidence_from_another_chat_keeps_its_recorded_trust_after_a_deletion() {
    let dir = TempDir::new().unwrap();
    let connection = connection(&dir).await;
    let main = engine(MemoryStores::open(connection.clone(), embedder(), None).await);
    let chat = MemoryStores::open_chat(connection.clone(), embedder(), None, CHAT_KEY).await;
    let scope = chat.chat_scope().unwrap().to_string();
    let backed = fact(
        "f_backed",
        "The user prefers window seats.",
        FactKind::Preference,
        vec![
            evidence(2, None, None),
            evidence(9, Some(&scope), Some(FactSource::UserStated)),
        ],
    );
    let inferred = fact(
        "f_inferred",
        "The user prefers aisle seats.",
        FactKind::Preference,
        vec![
            evidence(2, None, None),
            evidence(9, Some(&scope), Some(FactSource::BotInferred)),
        ],
    );
    let facts = &main.stores().facts;
    facts
        .insert(&[backed.clone(), inferred.clone()])
        .await
        .unwrap();

    let history = MemoryHistory::new();
    history.push(HistoryItem::new(
        2,
        "m2",
        Role::User,
        now(),
        "Window seats, please.",
    ));
    history.delete(2);
    main.on_messages_deleted(&[2], &history, WINDOW, now())
        .await
        .unwrap();
    let kept = facts.get("f_backed").await.unwrap().unwrap();
    assert_eq!(kept.evidence_seqs(), Vec::<Seq>::new());
    assert_eq!(kept.evidence_seqs_in(Some(&scope)), [9]);
    assert_eq!(kept.source, FactSource::UserStated);
    assert!(
        facts.get("f_inferred").await.unwrap().is_none(),
        "a preference only the bot stated in another chat goes with the owner's words"
    );
    assert_eq!(
        facts
            .all(&FactFilter::default())
            .await
            .unwrap()
            .into_iter()
            .map(|fact| fact.id)
            .collect::<Vec<_>>(),
        ["f_backed"]
    );
}
