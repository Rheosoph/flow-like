//! Push triggers: Events that run when something changes instead of polling on a schedule.
//!
//! `table_rows_added` runs an Event when rows are appended to a project table through the
//! API's commit point or the Data Studio. Watchers are cached per replica, so a commit to a
//! table nobody watches costs no remote call. A run never triggers its own Event, at most one
//! push run per Event is queued or running, and the changes made meanwhile start exactly one
//! follow-up run when it ends ([`coalesce`]). An Event that starts more than
//! [`coalesce::MAX_RUNS_PER_HOUR`] push runs in an hour is stopped for the rest of the hour
//! and its app admins are told once.
//!
//! `files_added` runs an Event when files are written into a folder of the app's storage. The
//! storage event workers (AWS file tracker, Azure and GCP queue workers) report files of watched
//! folders to [`files_added`]; Docker Compose and Kubernetes find them in the storage
//! reconciler's pass. Storage events name no run, so a run that writes into its own folder starts
//! one follow-up run; coalescing and the loop breaker bound that. Files added during a run
//! accumulate into the follow-up run's list.

pub(crate) mod coalesce;
pub(crate) mod watchers;

use std::collections::BTreeMap;

use flow_like::flow::event::{Event, EventExecutionMode};
use flow_like_file_accounting::folder_watch::{self, AddedObject};
use sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QuerySelect};

use crate::{
    entity::{app as app_entity, event_sink, execution_run, sea_orm_active_enums::Status},
    execution::ExecutionClaims,
    routes::sink::trigger::{TriggerEventInput, trigger_push_run},
    state::AppState,
};
use coalesce::{AddedFile, Change, Coalescer, Outcome, SlotStore};

/// Event type and sink type of the "Rows added to table" trigger.
pub(crate) const TABLE_ROWS_ADDED: &str = "table_rows_added";
/// Event type and sink type of the "Files added to folder" trigger.
pub(crate) const FILES_ADDED: &str = folder_watch::FILES_ADDED;

/// Who appended the rows, for the rule that a run never triggers its own Event.
#[derive(Clone, Debug)]
pub(crate) enum Appender {
    /// A run started by this Event, or by none.
    Event(Option<String>),
    /// A run whose Event is looked up only when the table has a watcher (SQS committer).
    #[cfg_attr(not(feature = "sqs"), allow(dead_code))]
    Run(String),
    /// A person, for example in the Data Studio.
    Person,
}

/// Rows appended to a project table (app database, branch `main`).
#[derive(Clone, Debug)]
pub(crate) struct TableAppend {
    pub app_id: String,
    pub table: String,
    pub rows: u64,
    /// The table version holding the rows, when known.
    pub version: Option<u64>,
    pub appender: Appender,
}

fn enabled(state: &AppState) -> bool {
    state
        .platform_config
        .supported_sinks
        .as_ref()
        .is_some_and(|sinks| sinks.table_rows_added)
}

fn files_enabled(state: &AppState) -> bool {
    state
        .platform_config
        .supported_sinks
        .as_ref()
        .is_some_and(|sinks| sinks.files_added)
}

/// Lambda freezes detached tasks once the invocation answers, so work runs inline there.
fn detached_tasks_freeze() -> bool {
    std::env::var_os("AWS_LAMBDA_FUNCTION_NAME").is_some()
}

/// Whether `table` of `app_id` has a watcher. In-memory after the first lookup per replica.
pub(crate) async fn is_watched(state: &AppState, app_id: &str, table: &str) -> bool {
    if !enabled(state) {
        return false;
    }
    match watchers::of_app(&state.db, app_id).await {
        Ok(watchers) => watchers::watched(&watchers, table),
        Err(error) => {
            tracing::warn!(%app_id, %table, %error, "Table triggers: loading the watchers failed");
            false
        }
    }
}

/// Signals the watchers of the table, without holding up the caller where tasks survive it.
pub(crate) async fn rows_added(state: &AppState, append: TableAppend) {
    if !enabled(state) || append.rows == 0 {
        return;
    }
    if detached_tasks_freeze() {
        signal(state, append).await;
    } else {
        let state = state.clone();
        flow_like_types::tokio::spawn(async move { signal(&state, append).await });
    }
}

async fn signal(state: &AppState, append: TableAppend) {
    let watchers = match watchers::of_app(&state.db, &append.app_id).await {
        Ok(watchers) => watchers,
        Err(error) => {
            tracing::warn!(app_id = %append.app_id, table = %append.table, %error, "Table triggers: loading the watchers failed; rows added are not signalled");
            return;
        }
    };
    if !watchers::watched(&watchers, &append.table) {
        return;
    }
    let appending_event = appending_event(state, &append.appender).await;
    let targets = watchers::targets(&watchers, &append.table, appending_event.as_deref());
    if targets.is_empty() {
        return;
    }
    let Some(store) = slot_store(state).await else {
        return;
    };
    for event_id in targets {
        let change = Change::Rows {
            table: append.table.clone(),
            rows: append.rows,
            version: append.version,
        };
        let outcome = Coalescer::new(&store)
            .changed(event_id, change, flow_like_types::create_id())
            .await;
        follow(state, &store, &append.app_id, event_id, outcome).await;
    }
}

/// The files of `added` in apps' storage, per app.
fn uploads_by_app(added: &[AddedObject]) -> BTreeMap<&str, Vec<AddedFile>> {
    let mut by_app = BTreeMap::<&str, Vec<AddedFile>>::new();
    for object in added {
        if let Some(upload) = folder_watch::upload(&object.key) {
            by_app.entry(upload.app_id).or_default().push(AddedFile {
                path: upload.path.to_owned(),
                size: object.size,
            });
        }
    }
    by_app
}

/// Files written into apps' storage, as storage events or the storage reconciler saw them.
/// Starts or queues a run of each Event watching a folder they lie in and returns how many
/// Events were signalled. Callers wait for it, so it runs inline on every host.
pub(crate) async fn files_added(state: &AppState, added: &[AddedObject]) -> usize {
    if !files_enabled(state) {
        return 0;
    }
    let mut store = None;
    let mut signalled = 0;
    for (app_id, files) in uploads_by_app(added) {
        let watchers = match watchers::of_app(&state.db, app_id).await {
            Ok(watchers) => watchers,
            Err(error) => {
                tracing::warn!(%app_id, %error, "Folder triggers: loading the watchers failed; added files are not signalled");
                continue;
            }
        };
        let targets = watchers::folder_targets(&watchers, &files);
        if targets.is_empty() {
            continue;
        }
        if store.is_none() {
            store = slot_store(state).await;
        }
        let Some(store) = store.as_ref() else {
            return signalled;
        };
        for (event_id, folder, inside) in targets {
            let change = Change::files(folder.path.clone(), inside);
            let outcome = Coalescer::new(store)
                .changed(event_id, change, flow_like_types::create_id())
                .await;
            follow(state, store, app_id, event_id, outcome).await;
            signalled += 1;
        }
    }
    signalled
}

/// The end of a run. Only runs a push trigger started do anything here; their end starts the
/// follow-up run for the changes that arrived meanwhile.
pub(crate) async fn run_ended(state: &AppState, claims: &ExecutionClaims) {
    let (true, Some(event_id)) = (claims.push_trigger, claims.event_id.clone()) else {
        return;
    };
    let state = state.clone();
    let app_id = claims.app_id.clone();
    let run_id = claims.run_id.clone();
    let work = async move {
        let Some(store) = slot_store(&state).await else {
            return;
        };
        let outcome = Coalescer::new(&store)
            .ended(&event_id, &run_id, flow_like_types::create_id())
            .await;
        follow(&state, &store, &app_id, &event_id, outcome).await;
    };
    if detached_tasks_freeze() {
        work.await;
    } else {
        flow_like_types::tokio::spawn(work);
    }
}

async fn slot_store(state: &AppState) -> Option<crate::cache::PlatformCache> {
    match state.cache.platform().await {
        Ok(cache) => Some(cache),
        Err(error) => {
            tracing::warn!(%error, "Push triggers need the platform cache; changes are not signalled");
            None
        }
    }
}

async fn appending_event(state: &AppState, appender: &Appender) -> Option<String> {
    match appender {
        Appender::Event(event_id) => event_id.clone(),
        Appender::Person => None,
        Appender::Run(run_id) => execution_run::Entity::find_by_id(run_id.as_str())
            .select_only()
            .column(execution_run::Column::EventId)
            .into_tuple::<Option<String>>()
            .one(&state.db)
            .await
            .unwrap_or_else(|error| {
                tracing::warn!(%run_id, %error, "Table triggers: the appending run's Event could not be read");
                None
            })
            .flatten(),
    }
}

async fn follow(
    state: &AppState,
    store: &dyn SlotStore,
    app_id: &str,
    event_id: &str,
    outcome: Result<Outcome, crate::cache::CacheStoreError>,
) {
    match outcome {
        Ok(Outcome::Start { run_id, change }) => {
            if !dispatch(state, app_id, event_id, &run_id, change).await
                && let Err(error) = Coalescer::new(store).release(event_id, &run_id).await
            {
                tracing::warn!(%event_id, %run_id, %error, "Push triggers: releasing a run that did not start failed; the Event waits for the slot to expire");
            }
        }
        Ok(Outcome::Paused {
            tripped: true,
            until_ms,
        }) => notify_paused(state, app_id, event_id, until_ms).await,
        Ok(_) => {}
        Err(error) => {
            tracing::warn!(%app_id, %event_id, %error, "Push triggers: coordination state unavailable; this change starts no run");
        }
    }
}

/// Starts the push run. `false` when it did not start.
async fn dispatch(
    state: &AppState,
    app_id: &str,
    event_id: &str,
    run_id: &str,
    change: Change,
) -> bool {
    let sink_type = change.sink_type();
    let (sink, event) = match live_target(state, app_id, event_id, sink_type).await {
        Ok(Some(target)) => target,
        Ok(None) => {
            watchers::invalidate(app_id);
            return false;
        }
        Err(error) => {
            tracing::warn!(%app_id, %event_id, %error, "Push triggers: the Event could not be read");
            return false;
        }
    };
    let input = TriggerEventInput {
        event_id: event_id.to_owned(),
        payload: Some(change.payload()),
        idempotency_key: None,
        actor: None,
        oauth_tokens: None,
    };
    match trigger_push_run(state, sink, event, input, run_id.to_owned()).await {
        Ok(response) if response.triggered => true,
        Ok(response) => {
            tracing::warn!(%app_id, %event_id, %run_id, %sink_type, message = %response.message, "Push triggers: the run was not dispatched");
            false
        }
        Err(error) => {
            tracing::warn!(%app_id, %event_id, %run_id, %sink_type, %error, "Push triggers: the run was refused");
            false
        }
    }
}

/// The active `sink_type` sink and Event of an active app, as a push run needs them.
async fn live_target(
    state: &AppState,
    app_id: &str,
    event_id: &str,
    sink_type: &str,
) -> flow_like_types::Result<Option<(event_sink::Model, Event)>> {
    if app_entity::Entity::find_by_id(app_id)
        .filter(app_entity::Column::Status.eq(Status::Active))
        .one(&state.db)
        .await?
        .is_none()
    {
        return Ok(None);
    }
    let Some(sink) = event_sink::Entity::find()
        .filter(event_sink::Column::EventId.eq(event_id))
        .filter(event_sink::Column::AppId.eq(app_id))
        .filter(event_sink::Column::Active.eq(true))
        .filter(event_sink::Column::SinkType.eq(sink_type))
        .one(&state.db)
        .await?
    else {
        return Ok(None);
    };
    let event =
        crate::routes::app::events::db::get_event_from_db_opt(&state.db, event_id, app_id).await?;
    Ok(event
        .filter(|event| {
            event.active
                && event.event_type == sink_type
                && event.execution_mode == EventExecutionMode::Remote
        })
        .map(|event| (sink, event)))
}

fn paused_notice_id(event_id: &str, until_ms: i64, user_id: &str) -> String {
    let identity = serde_json::to_vec(&(event_id, until_ms, user_id)).unwrap_or_default();
    format!("table-trigger-paused:{}", blake3::hash(&identity).to_hex())
}

fn paused_notice(event_name: &str, event_type: &str, until_ms: i64) -> (String, String) {
    let until = chrono::DateTime::from_timestamp_millis(until_ms)
        .map(|at| at.format("%H:%M UTC").to_string())
        .unwrap_or_else(|| "the end of the hour".to_owned());
    let max = coalesce::MAX_RUNS_PER_HOUR;
    let description = if event_type == FILES_ADDED {
        format!(
            "\"{event_name}\" started more than {max} runs from added files in one hour, which usually means a flow writes into the folder that starts it, or flows keep writing into each other's folders. It starts no runs until {until}; after that, the next added file starts it again. Files added meanwhile stay in the folder."
        )
    } else {
        format!(
            "\"{event_name}\" started more than {max} runs from added table rows in one hour, which usually means flows keep adding rows to each other's tables. It starts no runs until {until}; after that, the next added row starts it again. Rows added meanwhile stay in the table."
        )
    };
    (
        format!("\"{event_name}\" paused until {until}"),
        description,
    )
}

/// One notice per app admin for each pause of an Event.
async fn notify_paused(state: &AppState, app_id: &str, event_id: &str, until_ms: i64) {
    use crate::entity::{event, sea_orm_active_enums::NotificationType};
    use crate::push_notifications::{DispatchNotificationInput, dispatch_notification_idempotent};

    tracing::warn!(%app_id, %event_id, until_ms, "Push triggers: loop breaker paused the Event");
    let admins = match crate::routes::app::connection::admin_user_ids(state, app_id).await {
        Ok(admins) => admins,
        Err(error) => {
            tracing::warn!(%app_id, %event_id, %error, "Push triggers: the admins to notify could not be read");
            return;
        }
    };
    let (name, event_type) = event::Entity::find_by_id(event_id)
        .select_only()
        .column(event::Column::Name)
        .column(event::Column::EventType)
        .into_tuple::<(String, String)>()
        .one(&state.db)
        .await
        .ok()
        .flatten()
        .unwrap_or_else(|| (event_id.to_owned(), TABLE_ROWS_ADDED.to_owned()));
    let (title, description) = paused_notice(&name, &event_type, until_ms);
    for user_id in admins {
        let id = paused_notice_id(event_id, until_ms, &user_id);
        if let Err(error) = dispatch_notification_idempotent(
            state,
            &id,
            DispatchNotificationInput {
                notification_priority: Default::default(),
                bot_context: None,
                user_id,
                app_id: Some(app_id.to_owned()),
                title: title.clone(),
                description: Some(description.clone()),
                icon: Some("pause".into()),
                image: None,
                link: Some(format!("/library/config/events?id={app_id}")),
                notification_type: NotificationType::System,
                source_run_id: None,
                source_node_id: None,
            },
        )
        .await
        {
            tracing::warn!(%app_id, %event_id, %error, "Push triggers: the pause notice was not stored");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pause_notifies_each_admin_once() {
        let first = paused_notice_id("event", 3_600_000, "ada");
        assert!(first.starts_with("table-trigger-paused:"));
        assert_eq!(first, paused_notice_id("event", 3_600_000, "ada"));
        for other in [
            paused_notice_id("other", 3_600_000, "ada"),
            paused_notice_id("event", 7_200_000, "ada"),
            paused_notice_id("event", 3_600_000, "bob"),
        ] {
            assert_ne!(first, other);
        }
    }

    #[test]
    fn the_notice_names_the_event_and_when_it_resumes() {
        let (title, description) =
            paused_notice("Send outbox", TABLE_ROWS_ADDED, 1_798_002_000_000);
        assert!(title.contains("Send outbox") && title.contains("UTC"));
        assert!(description.contains("120 runs") && description.contains("table rows"));
        let (_, files) = paused_notice("Scan inbox", FILES_ADDED, 1_798_002_000_000);
        assert!(files.contains("120 runs from added files") && files.contains("folder"));
    }

    #[test]
    fn only_storage_files_are_grouped_by_their_app() {
        let added = [
            ("apps/a/upload/in/x.pdf", 3),
            ("apps/b/upload/y.pdf", 4),
            ("apps/a/upload/z.pdf", 5),
            ("apps/a/storage/node/state.bin", 6),
            ("users/u/apps/a/upload/w.pdf", 7),
        ]
        .map(|(key, size)| AddedObject {
            key: key.into(),
            size,
        });
        let grouped = uploads_by_app(&added);
        let paths = |app: &str| -> Vec<(&str, u64)> {
            grouped[app]
                .iter()
                .map(|file| (file.path.as_str(), file.size))
                .collect()
        };
        assert_eq!(grouped.len(), 2);
        assert_eq!(paths("a"), [("in/x.pdf", 3), ("z.pdf", 5)]);
        assert_eq!(paths("b"), [("y.pdf", 4)]);
    }

    #[test]
    fn only_push_runs_end_through_the_hook() {
        let claims: ExecutionClaims = serde_json::from_value(serde_json::json!({
            "sub": "user", "run_id": "run", "app_id": "app", "board_id": "board",
            "event_id": "event", "callback_url": "", "typ": "executor", "iss": "test",
            "aud": "test", "iat": 1, "nbf": 1, "exp": 2, "jti": "token"
        }))
        .unwrap();
        assert!(!claims.push_trigger, "older tokens carry no push flag");
        let mut value = serde_json::to_value(&claims).unwrap();
        assert!(value.get("push_trigger").is_none());
        value["push_trigger"] = true.into();
        let push: ExecutionClaims = serde_json::from_value(value).unwrap();
        assert!(push.push_trigger);
    }
}
