//! Which added files "Files added to folder" Events watch. The storage event workers ask it so
//! that only files in a watched folder reach the API, and the API asks it again to pick the
//! Events a file starts.
//!
//! A watched folder lives in an app's storage: the files people see on the app's Storage page
//! and flows reach through the upload directory, object keys `apps/<app>/upload/<path>`. Paths
//! stay in the encoded form object keys use; folders compare segment by segment after
//! percent-decoding, so a folder typed as `Übersicht` and its listed form `%C3%9Cbersicht`
//! watch the same files.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use percent_encoding::percent_decode_str;
use sea_orm::{ConnectionTrait, DatabaseConnection, DbErr, Statement, Value};
use serde::{Deserialize, Serialize};

/// Event type and sink type of the "Files added to folder" trigger.
pub const FILES_ADDED: &str = "files_added";
/// The API route storage event workers report added files to.
pub const REPORT_PATH: &str = "/api/v1/sink/trigger/files";
/// Files per report, so one request stays small.
pub const MAX_FILES_PER_REPORT: usize = 500;

const APPS_PER_QUERY: usize = 100;
const MAX_CACHED_APPS: usize = 10_000;

/// A file a storage event reported as written.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AddedObject {
    /// The object key, `apps/<app>/upload/<path>` for files of an app's storage.
    pub key: String,
    pub size: u64,
}

/// A file in an app's storage.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Upload<'a> {
    pub app_id: &'a str,
    /// The path below the storage root, encoded as the object key spells it.
    pub path: &'a str,
}

/// The storage file `key` names. `None` for any other key, a folder marker, or a file inside a
/// Lance dataset.
pub fn upload(key: &str) -> Option<Upload<'_>> {
    let (app_id, rest) = key.strip_prefix("apps/")?.split_once('/')?;
    let path = rest.strip_prefix("upload/")?;
    let usable = !app_id.is_empty()
        && !path.is_empty()
        && !path
            .split('/')
            .any(|segment| segment.is_empty() || matches!(decode(segment).as_str(), "." | ".."))
        && crate::dataset_prefix(key).is_none();
    usable.then_some(Upload { app_id, path })
}

fn decode(segment: &str) -> String {
    percent_decode_str(segment)
        .decode_utf8()
        .map(|decoded| decoded.into_owned())
        .unwrap_or_else(|_| segment.to_owned())
}

/// A folder of an app's storage an Event watches.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Folder {
    /// As configured, without leading or trailing `/`; empty for the storage root.
    pub path: String,
    /// Whether files in folders below it count too.
    pub subfolders: bool,
    segments: Vec<String>,
}

impl Folder {
    pub fn new(path: &str, subfolders: bool) -> Self {
        let parts: Vec<&str> = path
            .trim()
            .split('/')
            .filter(|segment| !segment.is_empty())
            .collect();
        Self {
            path: parts.join("/"),
            subfolders,
            segments: parts.into_iter().map(decode).collect(),
        }
    }

    /// The folder a `files_added` Event config names: `{"folder": "<path>", "subfolders": bool}`.
    /// An empty folder is the storage root.
    pub fn from_config(config: &[u8]) -> Option<Self> {
        let value: serde_json::Value = serde_json::from_slice(config).ok()?;
        let path = value.get("folder")?.as_str()?;
        let subfolders = value
            .get("subfolders")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);
        Some(Self::new(path, subfolders))
    }

    /// Whether the file at `path` (below the storage root) lies in this folder.
    pub fn contains(&self, path: &str) -> bool {
        let mut parents: Vec<&str> = path.split('/').collect();
        parents.pop();
        if parents.len() < self.segments.len()
            || (!self.subfolders && parents.len() != self.segments.len())
        {
            return false;
        }
        parents
            .iter()
            .zip(&self.segments)
            .all(|(parent, segment)| decode(parent) == *segment)
    }
}

/// The config bytes an Event row stores as `{"base64": …}`.
pub fn stored_config(config: Option<&serde_json::Value>) -> Option<Vec<u8>> {
    let encoded = config?.get("base64")?.as_str()?;
    base64::Engine::decode(&base64::engine::general_purpose::STANDARD, encoded).ok()
}

/// An active Event that watches a folder of its app's storage.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FolderWatch {
    pub event_id: String,
    pub folder: Folder,
}

/// The folder watches of each of `app_ids`: active `files_added` sinks of active Events.
pub async fn load(
    db: &DatabaseConnection,
    app_ids: &[&str],
) -> Result<HashMap<String, Vec<FolderWatch>>, DbErr> {
    let mut watches = HashMap::<String, Vec<FolderWatch>>::new();
    for chunk in app_ids.chunks(APPS_PER_QUERY) {
        let placeholders = (0..chunk.len())
            .map(|index| format!("${}", index + 2))
            .collect::<Vec<_>>()
            .join(", ");
        let sql = format!(
            r#"SELECT s."appId" AS app_id, e."id" AS event_id, e."config" AS config
               FROM "EventSink" s JOIN "Event" e ON e."id" = s."eventId"
               WHERE s."sinkType" = $1 AND s."active" = TRUE
                 AND e."eventType" = $1 AND e."active" = TRUE
                 AND s."appId" IN ({placeholders})"#
        );
        let mut values: Vec<Value> = Vec::with_capacity(chunk.len() + 1);
        values.push(FILES_ADDED.into());
        values.extend(chunk.iter().map(|app_id| Value::from(*app_id)));
        let rows = db
            .query_all_raw(Statement::from_sql_and_values(
                db.get_database_backend(),
                sql,
                values,
            ))
            .await?;
        for row in rows {
            let app_id: String = row.try_get("", "app_id")?;
            let event_id: String = row.try_get("", "event_id")?;
            let config: Option<serde_json::Value> = row.try_get("", "config")?;
            if let Some(folder) = stored_config(config.as_ref())
                .as_deref()
                .and_then(Folder::from_config)
            {
                watches
                    .entry(app_id)
                    .or_default()
                    .push(FolderWatch { event_id, folder });
            }
        }
    }
    Ok(watches)
}

/// Folder watches per app, kept for a short time so a burst of uploads asks the database once.
pub struct WatchCache {
    ttl: Duration,
    entries: Mutex<HashMap<String, (Instant, Arc<[FolderWatch]>)>>,
}

impl WatchCache {
    pub fn new(ttl: Duration) -> Self {
        Self {
            ttl,
            entries: Mutex::default(),
        }
    }

    pub async fn of_apps(
        &self,
        db: &DatabaseConnection,
        app_ids: &[&str],
    ) -> Result<HashMap<String, Arc<[FolderWatch]>>, DbErr> {
        let now = Instant::now();
        let mut found = HashMap::new();
        let mut missing = Vec::new();
        {
            let entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            for app_id in app_ids {
                match entries.get(*app_id) {
                    Some((at, watches)) if now.duration_since(*at) < self.ttl => {
                        found.insert((*app_id).to_owned(), watches.clone());
                    }
                    _ => missing.push(*app_id),
                }
            }
        }
        if missing.is_empty() {
            return Ok(found);
        }
        let mut loaded = load(db, &missing).await?;
        let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        if entries.len() + missing.len() > MAX_CACHED_APPS {
            entries.retain(|_, (at, _)| now.duration_since(*at) < self.ttl);
        }
        for app_id in missing {
            let watches: Arc<[FolderWatch]> = loaded.remove(app_id).unwrap_or_default().into();
            entries.insert(app_id.to_owned(), (now, watches.clone()));
            found.insert(app_id.to_owned(), watches);
        }
        Ok(found)
    }
}

/// The files of `added` that lie in a folder an Event of their app watches. Apps without such
/// an Event cost one cached lookup, files outside watched folders nothing more.
pub async fn watched(
    cache: &WatchCache,
    db: &DatabaseConnection,
    added: Vec<AddedObject>,
) -> Result<Vec<AddedObject>, DbErr> {
    let mut app_ids: Vec<&str> = added
        .iter()
        .filter_map(|object| upload(&object.key))
        .map(|upload| upload.app_id)
        .collect();
    app_ids.sort_unstable();
    app_ids.dedup();
    if app_ids.is_empty() {
        return Ok(Vec::new());
    }
    let watches = cache.of_apps(db, &app_ids).await?;
    Ok(added
        .into_iter()
        .filter(|object| {
            upload(&object.key).is_some_and(|upload| {
                watches.get(upload.app_id).is_some_and(|watches| {
                    watches
                        .iter()
                        .any(|watch| watch.folder.contains(upload.path))
                })
            })
        })
        .collect())
}

#[cfg(feature = "forward")]
pub use forward::{ForwardError, Forwarder, Reporter};

#[cfg(feature = "forward")]
mod forward {
    use super::{AddedObject, MAX_FILES_PER_REPORT, REPORT_PATH, WatchCache, watched};
    use sea_orm::DatabaseConnection;
    use std::time::Duration;

    /// The step every storage event worker shares: files of watched folders go to the API.
    pub struct Reporter {
        forwarder: Forwarder,
        watches: WatchCache,
    }

    impl Reporter {
        /// `watch_ttl` is how long the worker keeps an app's watched folders.
        pub fn new(api_base_url: &str, token: String, watch_ttl: Duration) -> Result<Self, String> {
            Ok(Self {
                forwarder: Forwarder::new(api_base_url, token)?,
                watches: WatchCache::new(watch_ttl),
            })
        }

        /// On when `API_BASE_URL` and `FILES_ADDED_SINK_JWT` (a registered `files_added` sink
        /// token) are set. Without them the worker accounts files and reports none.
        pub fn from_env(watch_ttl: Duration) -> Option<Self> {
            let var = |name: &str| {
                std::env::var(name)
                    .ok()
                    .map(|value| value.trim().to_owned())
                    .filter(|value| !value.is_empty())
            };
            let (api_base_url, token) = (var("API_BASE_URL")?, var("FILES_ADDED_SINK_JWT")?);
            Self::new(&api_base_url, token, watch_ttl)
                .inspect_err(|error| tracing::error!(%error, "Folder triggers are off"))
                .ok()
        }

        /// Reports the files of `added` that lie in watched folders. `Err` only for failures a
        /// redelivery can fix; a report the API refuses is logged and dropped.
        pub async fn report(
            &self,
            db: &DatabaseConnection,
            added: Vec<AddedObject>,
        ) -> Result<(), String> {
            let watched = watched(&self.watches, db, added)
                .await
                .map_err(|error| format!("loading the watched folders failed: {error}"))?;
            if watched.is_empty() {
                return Ok(());
            }
            match self.forwarder.forward(&watched).await {
                Ok(()) => Ok(()),
                Err(ForwardError::Rejected(message)) => {
                    tracing::error!(%message, files = watched.len(), "The API refused added files; their folder triggers do not run");
                    Ok(())
                }
                Err(ForwardError::Retryable(message)) => Err(message),
            }
        }
    }

    #[derive(Debug, PartialEq, Eq)]
    pub enum ForwardError {
        /// The API was unreachable or busy; reporting again can succeed.
        Retryable(String),
        /// The API refused the report, for example a revoked token; reporting again cannot help.
        Rejected(String),
    }

    impl std::fmt::Display for ForwardError {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            match self {
                Self::Retryable(message) | Self::Rejected(message) => f.write_str(message),
            }
        }
    }

    /// Reports added files of watched folders to the API with a `files_added` sink token.
    pub struct Forwarder {
        client: reqwest::Client,
        url: String,
        token: String,
    }

    impl Forwarder {
        pub fn new(api_base_url: &str, token: String) -> Result<Self, String> {
            let client = reqwest::Client::builder()
                .user_agent(concat!("flow-like-files-added/", env!("CARGO_PKG_VERSION")))
                .connect_timeout(Duration::from_secs(5))
                .timeout(Duration::from_secs(60))
                .build()
                .map_err(|error| format!("files added HTTP client: {error}"))?;
            Ok(Self {
                client,
                url: format!("{}{REPORT_PATH}", api_base_url.trim_end_matches('/')),
                token,
            })
        }

        pub async fn forward(&self, files: &[AddedObject]) -> Result<(), ForwardError> {
            for chunk in files.chunks(MAX_FILES_PER_REPORT) {
                let response = self
                    .client
                    .post(&self.url)
                    .bearer_auth(&self.token)
                    .json(&serde_json::json!({ "files": chunk }))
                    .send()
                    .await
                    .map_err(|error| {
                        ForwardError::Retryable(format!("reporting added files failed: {error}"))
                    })?;
                let status = response.status();
                if status.is_success() {
                    continue;
                }
                let body = response.text().await.unwrap_or_default();
                let message = format!("reporting added files answered {status}: {body}");
                return Err(
                    if status.is_server_error()
                        || status == reqwest::StatusCode::TOO_MANY_REQUESTS
                        || status == reqwest::StatusCode::REQUEST_TIMEOUT
                    {
                        ForwardError::Retryable(message)
                    } else {
                        ForwardError::Rejected(message)
                    },
                );
            }
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_files_of_an_apps_storage_are_uploads() {
        assert_eq!(
            upload("apps/a1/upload/in/x.pdf"),
            Some(Upload {
                app_id: "a1",
                path: "in/x.pdf"
            })
        );
        assert_eq!(upload("apps/a1/upload/x.pdf").unwrap().path, "x.pdf");
        for key in [
            "apps/a1/storage/x.pdf",
            "apps/a1/upload",
            "apps/a1/upload/",
            "apps/a1/upload/in/",
            "apps/a1/upload/in//x.pdf",
            "apps//upload/x.pdf",
            "users/u/apps/a1/upload/x.pdf",
            "apps/a1/upload/db/t.lance/data/f.lance",
            "apps/a1/upload/../../a2/upload/x.pdf",
            "apps/a1/upload/in/./x.pdf",
            "apps/a1/upload/%2E%2E/x.pdf",
        ] {
            assert_eq!(upload(key), None, "{key}");
        }
    }

    #[test]
    fn a_folder_holds_its_direct_files_and_subfolders_only_when_asked() {
        let inbox = Folder::new("/inbox/2026/", false);
        assert_eq!(inbox.path, "inbox/2026");
        assert!(inbox.contains("inbox/2026/a.pdf"));
        assert!(!inbox.contains("inbox/2026/done/a.pdf"));
        assert!(!inbox.contains("inbox/a.pdf"));
        assert!(!inbox.contains("inbox/20260/a.pdf"));
        assert!(!inbox.contains("Inbox/2026/a.pdf"));

        let tree = Folder::new("inbox", true);
        assert!(tree.contains("inbox/a.pdf") && tree.contains("inbox/2026/done/a.pdf"));
        assert!(!tree.contains("outbox/a.pdf") && !tree.contains("a.pdf"));

        let root = Folder::new("", false);
        assert_eq!(root.path, "");
        assert!(root.contains("a.pdf") && !root.contains("inbox/a.pdf"));
        assert!(Folder::new(" / ", true).contains("inbox/a.pdf"));
    }

    #[test]
    fn typed_and_listed_folder_names_watch_the_same_files() {
        let key = "%C3%9Cbersicht (2)%231/report.pdf";
        assert!(Folder::new("Übersicht (2)#1", false).contains(key));
        assert!(Folder::new("%C3%9Cbersicht (2)%231", false).contains(key));
        assert!(Folder::new("100%25", false).contains("100%25/a.txt"));
    }

    #[test]
    fn the_folder_comes_from_the_event_config() {
        let config = br#"{"sink_type":"files_added","folder":"inbox","subfolders":true}"#;
        assert_eq!(
            Folder::from_config(config),
            Some(Folder::new("inbox", true))
        );
        assert_eq!(
            Folder::from_config(br#"{"folder":""}"#),
            Some(Folder::new("", false))
        );
        for config in [&br#"{}"#[..], br#"{"folder":7}"#, b"not json"] {
            assert_eq!(Folder::from_config(config), None);
        }
        let stored = serde_json::json!({
            "base64": base64::Engine::encode(&base64::engine::general_purpose::STANDARD, config)
        });
        assert_eq!(stored_config(Some(&stored)).as_deref(), Some(&config[..]));
        assert_eq!(stored_config(Some(&serde_json::json!({}))), None);
    }
}
