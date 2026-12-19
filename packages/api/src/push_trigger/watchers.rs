//! Which Events of an app watch which table or folder, cached per replica.

use std::{
    sync::{Arc, LazyLock},
    time::Duration,
};

use flow_like_file_accounting::folder_watch::{Folder, stored_config};
use sea_orm::{ColumnTrait, EntityTrait, QueryFilter, QuerySelect};

use super::{FILES_ADDED, TABLE_ROWS_ADDED, coalesce::AddedFile};
use crate::entity::{event, event_sink};

/// How long another replica keeps a watcher list after a sink of the app changed.
const WATCHER_TTL: Duration = Duration::from_secs(30);

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Watch {
    Table(String),
    Folder(Folder),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Watcher {
    pub event_id: String,
    pub watch: Watch,
}

pub(crate) type Watchers = Arc<[Watcher]>;

static CACHE: LazyLock<moka::sync::Cache<String, Watchers>> = LazyLock::new(|| {
    moka::sync::Cache::builder()
        .max_capacity(20_000)
        .time_to_live(WATCHER_TTL)
        .build()
});

/// Drops this replica's watcher list of `app_id` after one of its sinks changed.
pub(crate) fn invalidate(app_id: &str) {
    CACHE.invalidate(app_id);
}

pub(crate) async fn of_app(
    db: &sea_orm::DatabaseConnection,
    app_id: &str,
) -> Result<Watchers, sea_orm::DbErr> {
    if let Some(watchers) = CACHE.get(app_id) {
        return Ok(watchers);
    }
    let watchers = load(db, app_id).await?;
    CACHE.insert(app_id.to_owned(), watchers.clone());
    Ok(watchers)
}

const WATCHING_TYPES: [&str; 2] = [TABLE_ROWS_ADDED, FILES_ADDED];

async fn load(db: &sea_orm::DatabaseConnection, app_id: &str) -> Result<Watchers, sea_orm::DbErr> {
    let event_ids: Vec<String> = event_sink::Entity::find()
        .select_only()
        .column(event_sink::Column::EventId)
        .filter(event_sink::Column::AppId.eq(app_id))
        .filter(event_sink::Column::SinkType.is_in(WATCHING_TYPES))
        .filter(event_sink::Column::Active.eq(true))
        .into_tuple()
        .all(db)
        .await?;
    if event_ids.is_empty() {
        return Ok(Arc::from([]));
    }
    let rows: Vec<(String, String, Option<serde_json::Value>)> = event::Entity::find()
        .select_only()
        .column(event::Column::Id)
        .column(event::Column::EventType)
        .column(event::Column::Config)
        .filter(event::Column::AppId.eq(app_id))
        .filter(event::Column::Id.is_in(event_ids))
        .filter(event::Column::Active.eq(true))
        .filter(event::Column::EventType.is_in(WATCHING_TYPES))
        .into_tuple()
        .all(db)
        .await?;
    Ok(rows
        .into_iter()
        .filter_map(|(event_id, event_type, config)| {
            let watch = watch(&event_type, &stored_config(config.as_ref())?)?;
            Some(Watcher { event_id, watch })
        })
        .collect())
}

/// What an Event of `event_type` with `config` watches.
fn watch(event_type: &str, config: &[u8]) -> Option<Watch> {
    match event_type {
        TABLE_ROWS_ADDED => watched_table(config).map(Watch::Table),
        FILES_ADDED => Folder::from_config(config).map(Watch::Folder),
        _ => None,
    }
}

/// The table a `table_rows_added` Event config names.
pub(crate) fn watched_table(config: &[u8]) -> Option<String> {
    let value: serde_json::Value = serde_json::from_slice(config).ok()?;
    value
        .get("table")?
        .as_str()
        .map(str::trim)
        .filter(|table| !table.is_empty())
        .map(str::to_owned)
}

fn watches_table<'a>(watcher: &'a Watcher, table: &str) -> Option<&'a str> {
    matches!(&watcher.watch, Watch::Table(watched) if watched == table)
        .then_some(watcher.event_id.as_str())
}

/// Whether any Event watches `table`.
pub(crate) fn watched(watchers: &[Watcher], table: &str) -> bool {
    watchers
        .iter()
        .any(|watcher| watches_table(watcher, table).is_some())
}

/// The Events to signal for rows added to `table` by a run of `committing_event`. A run never
/// signals its own Event.
pub(crate) fn targets<'a>(
    watchers: &'a [Watcher],
    table: &str,
    committing_event: Option<&str>,
) -> Vec<&'a str> {
    watchers
        .iter()
        .filter_map(|watcher| watches_table(watcher, table))
        .filter(|event_id| Some(*event_id) != committing_event)
        .collect()
}

/// Each Event watching a folder of the app, with the `files` that lie in its folder. Events none
/// of the files concern are left out.
pub(crate) fn folder_targets<'a>(
    watchers: &'a [Watcher],
    files: &[AddedFile],
) -> Vec<(&'a str, &'a Folder, Vec<AddedFile>)> {
    watchers
        .iter()
        .filter_map(|watcher| match &watcher.watch {
            Watch::Folder(folder) => {
                let inside: Vec<AddedFile> = files
                    .iter()
                    .filter(|file| folder.contains(&file.path))
                    .cloned()
                    .collect();
                (!inside.is_empty()).then_some((watcher.event_id.as_str(), folder, inside))
            }
            Watch::Table(_) => None,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn watcher(event_id: &str, table: &str) -> Watcher {
        Watcher {
            event_id: event_id.into(),
            watch: Watch::Table(table.into()),
        }
    }

    fn folder_watcher(event_id: &str, folder: &str, subfolders: bool) -> Watcher {
        Watcher {
            event_id: event_id.into(),
            watch: Watch::Folder(Folder::new(folder, subfolders)),
        }
    }

    #[test]
    fn only_watchers_of_the_table_match() {
        let watchers = [
            watcher("send", "outbox"),
            watcher("intake", "requests"),
            folder_watcher("files", "outbox", true),
            watcher("audit", "outbox"),
        ];
        assert_eq!(targets(&watchers, "outbox", None), ["send", "audit"]);
        assert_eq!(targets(&watchers, "requests", None), ["intake"]);
        assert!(targets(&watchers, "Outbox", None).is_empty());
        assert!(targets(&watchers, "other", None).is_empty());
        assert!(watched(&watchers, "outbox") && !watched(&watchers, "other"));
        assert!(targets(&[], "outbox", None).is_empty());
    }

    #[test]
    fn a_run_never_signals_its_own_event() {
        let watchers = [watcher("send", "outbox"), watcher("audit", "outbox")];
        assert_eq!(targets(&watchers, "outbox", Some("send")), ["audit"]);
        assert_eq!(
            targets(&watchers, "outbox", Some("unrelated")),
            ["send", "audit"]
        );
        assert!(targets(&[watcher("send", "outbox")], "outbox", Some("send")).is_empty());
    }

    #[test]
    fn each_folder_watcher_gets_the_files_in_its_folder() {
        let watchers = [
            watcher("rows", "inbox"),
            folder_watcher("inbox", "inbox", false),
            folder_watcher("tree", "inbox", true),
            folder_watcher("other", "outbox", false),
        ];
        let file = |path: &str| AddedFile {
            path: path.into(),
            size: 1,
        };
        let files = ["inbox/a.pdf", "inbox/2026/b.pdf", "c.pdf"].map(file);
        let targets: Vec<_> = folder_targets(&watchers, &files)
            .into_iter()
            .map(|(event_id, folder, files)| {
                let paths: Vec<String> = files.into_iter().map(|file| file.path).collect();
                (event_id, folder.path.as_str(), paths)
            })
            .collect();
        assert_eq!(
            targets,
            [
                ("inbox", "inbox", vec!["inbox/a.pdf".to_owned()]),
                (
                    "tree",
                    "inbox",
                    vec!["inbox/a.pdf".to_owned(), "inbox/2026/b.pdf".to_owned()]
                ),
            ]
        );
        assert!(folder_targets(&watchers, &[file("outbox/sub/x")]).is_empty());
    }

    #[test]
    fn the_watch_comes_from_the_stored_event_config() {
        let config = br#"{"sink_type":"table_rows_added","table":" outbox "}"#;
        assert_eq!(watched_table(config).as_deref(), Some("outbox"));
        assert_eq!(
            watch(TABLE_ROWS_ADDED, config),
            Some(Watch::Table("outbox".into()))
        );
        assert_eq!(
            watch(FILES_ADDED, br#"{"folder":"in","subfolders":true}"#),
            Some(Watch::Folder(Folder::new("in", true)))
        );
        assert_eq!(watch(FILES_ADDED, config), None);
        assert_eq!(watch("cron", config), None);
        for config in [
            &br#"{"table":""}"#[..],
            br#"{"table":7}"#,
            br#"{}"#,
            b"not json",
            b"",
        ] {
            assert_eq!(watched_table(config), None);
        }
    }
}
