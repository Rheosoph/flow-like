//! Group commit on AWS Lambda, where an API instance serves one request at a time.
//! The API queues appends on a standard SQS queue and a committer function commits
//! each delivered batch. Delivery may repeat, reorder or lose messages: the append id
//! keeps every commit idempotent, and a run commits an append it does not see in its
//! table in time itself. Failed messages are dead-lettered for inspection, never retried.

use std::{
    collections::HashMap,
    time::{Duration, SystemTime},
};

use flow_like_types::tokio::sync::OnceCell;
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};

use super::{AppendToCommit, CommitError, commit_appends, decode_transaction};
use crate::{
    push_trigger::{Appender, TableAppend},
    routes::app::db::{ConnectionAccess, connect_app_database},
    state::AppState,
};

/// Names the queue; the API queues appends only where it is set.
pub const QUEUE_URL_ENV: &str = "FLOW_LIKE_TABLE_COMMIT_QUEUE_URL";
/// SQS holds 256 KiB per message; the rest is left for its attributes.
const MAX_MESSAGE_BYTES: usize = 250 * 1024;
/// A run commits its queued append itself after 20 s, so older messages are dropped.
pub const MAX_MESSAGE_AGE: Duration = Duration::from_secs(15);
const TABLE_CONCURRENCY: usize = 4;

/// An append a run asked to commit, queued with the identity the API verified.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct QueuedAppend {
    pub app_id: String,
    /// Set when the table is in the database of the user the run acts as.
    pub user_sub: Option<String>,
    pub table: String,
    /// Base64 of the Lance protobuf transaction; it carries the append id.
    pub transaction: String,
    /// The Event of the appending run, so the rows never trigger that Event. Messages queued
    /// before it existed look the run's Event up.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event_id: Option<String>,
}

pub struct AppendQueue {
    client: aws_sdk_sqs::Client,
    url: String,
}

/// The queue of this deployment, if it has one.
pub async fn configured() -> Option<&'static AppendQueue> {
    static QUEUE: OnceCell<Option<AppendQueue>> = OnceCell::const_new();
    QUEUE
        .get_or_init(|| async {
            let url = std::env::var(QUEUE_URL_ENV)
                .ok()
                .filter(|url| !url.trim().is_empty())?;
            let config = aws_config::load_defaults(aws_config::BehaviorVersion::latest()).await;
            Some(AppendQueue {
                client: aws_sdk_sqs::Client::new(&config),
                url,
            })
        })
        .await
        .as_ref()
}

impl AppendQueue {
    pub async fn send(&self, append: &QueuedAppend) -> Result<(), CommitError> {
        let body = serde_json::to_string(append)
            .map_err(|e| CommitError::Invalid(format!("the append cannot be queued: {e}")))?;
        if body.len() > MAX_MESSAGE_BYTES {
            return Err(CommitError::Unavailable(format!(
                "the append takes {} bytes, more than a queue message holds",
                body.len()
            )));
        }
        self.client
            .send_message()
            .queue_url(&self.url)
            .message_body(body)
            .send()
            .await
            .map_err(|e| CommitError::Unavailable(format!("queuing the append failed: {e}")))?;
        Ok(())
    }
}

/// A delivered message and when the queue received it.
pub struct Delivery {
    /// The queue's message id, which a failure report names.
    pub id: String,
    pub body: String,
    pub sent_at: Option<SystemTime>,
}

type TableKey = (String, Option<String>, String);

/// A delivered append: its message id, the append, and the appending run's Event.
type QueuedCommit = (String, AppendToCommit, Option<String>);

struct Grouped {
    tables: HashMap<TableKey, Vec<QueuedCommit>>,
    /// Messages that cannot be committed and should be dead-lettered for inspection.
    unreadable: Vec<String>,
}

/// Groups deliveries by table. Messages too old to commit are dropped: their runs
/// commit them themselves.
fn group_deliveries(deliveries: Vec<Delivery>, now: SystemTime) -> Grouped {
    let mut grouped = Grouped {
        tables: HashMap::new(),
        unreadable: Vec::new(),
    };
    for delivery in deliveries {
        let age = delivery
            .sent_at
            .and_then(|sent| now.duration_since(sent).ok());
        if age.is_some_and(|age| age > MAX_MESSAGE_AGE) {
            tracing::info!("table commit: dropping a queued append its run commits itself");
            continue;
        }
        let queued: QueuedAppend = match serde_json::from_str(&delivery.body) {
            Ok(queued) => queued,
            Err(error) => {
                tracing::warn!(%error, "table commit: unreadable queued append");
                grouped.unreadable.push(delivery.id);
                continue;
            }
        };
        let prepared = match decode_transaction(&queued.transaction) {
            Ok(prepared) => prepared,
            Err(error) => {
                tracing::warn!(app_id = %queued.app_id, %error, "table commit: invalid queued append");
                grouped.unreadable.push(delivery.id);
                continue;
            }
        };
        grouped
            .tables
            .entry((queued.app_id.clone(), queued.user_sub, queued.table))
            .or_default()
            .push((
                delivery.id,
                AppendToCommit {
                    app_id: queued.app_id,
                    prepared,
                },
                queued.event_id,
            ));
    }
    grouped
}

/// Commits a delivered batch, one version per table, and returns the ids of the
/// messages that were not committed. Those are reported only to be dead-lettered for
/// inspection: their runs commit them themselves.
pub async fn commit_delivered(state: &AppState, deliveries: Vec<Delivery>) -> Vec<String> {
    let grouped = group_deliveries(deliveries, SystemTime::now());
    let mut failed = grouped.unreadable;
    let table_failures: Vec<Vec<String>> = futures_util::stream::iter(grouped.tables)
        .map(|((app_id, user_sub, table), appends)| async move {
            let ids = appends.iter().map(|(id, ..)| id.clone());
            let connection = match connect_app_database(
                state,
                user_sub.as_deref(),
                &app_id,
                ConnectionAccess::Write,
            )
            .await
            {
                Ok(connection) => connection,
                Err(error) => {
                    tracing::warn!(%app_id, %table, %error, "table commit: the queued appends' database is unavailable");
                    return ids.collect();
                }
            };
            let to_commit: Vec<&AppendToCommit> = appends.iter().map(|(_, append, _)| append).collect();
            let results = commit_appends(&connection, &table, &to_commit).await;
            let failed: Vec<String> = ids
                .zip(&results)
                .filter(|(_, result)| result.is_err())
                .map(|(id, _)| id)
                .collect();
            if user_sub.is_none() {
                signal_added_rows(state, &app_id, &table, &appends, &results).await;
            }
            tracing::info!(
                %app_id,
                %table,
                committed = results.len() - failed.len(),
                failed = failed.len(),
                "table commit: queued appends"
            );
            failed
        })
        .buffer_unordered(TABLE_CONCURRENCY)
        .collect()
        .await;
    failed.extend(table_failures.into_iter().flatten());
    failed
}

/// Tells the table's push triggers about every append this batch added.
async fn signal_added_rows(
    state: &AppState,
    app_id: &str,
    table: &str,
    appends: &[QueuedCommit],
    results: &[Result<super::Committed, CommitError>],
) {
    for ((_, append, event_id), result) in appends.iter().zip(results) {
        let Ok(committed) = result else { continue };
        if committed.already {
            continue;
        }
        let appender = match (event_id, super::append_run_id(&append.prepared.append_id)) {
            (Some(event_id), _) => Appender::Event(Some(event_id.clone())),
            (None, Some(run_id)) => Appender::Run(run_id.to_owned()),
            (None, None) => Appender::Event(None),
        };
        crate::push_trigger::rows_added(
            state,
            TableAppend {
                app_id: app_id.to_owned(),
                table: table.to_owned(),
                rows: super::appended_rows(&append.prepared.transaction),
                version: Some(committed.version),
                appender,
            },
        )
        .await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::{Engine, engine::general_purpose::STANDARD};
    use flow_like_storage::databases::vector::append_commit::APPEND_ID_PROPERTY;
    use flow_like_storage::lance::dataset::transaction::{Operation, Transaction};
    use prost::Message;

    fn queued(app_id: &str, table: &str, append_id: &str) -> String {
        let mut transaction = Transaction::new(1, Operation::Append { fragments: vec![] }, None);
        transaction.transaction_properties = Some(std::sync::Arc::new(HashMap::from([(
            APPEND_ID_PROPERTY.to_string(),
            append_id.to_string(),
        )])));
        serde_json::to_string(&QueuedAppend {
            app_id: app_id.to_string(),
            user_sub: None,
            table: table.to_string(),
            transaction: STANDARD
                .encode(lance_table::format::pb::Transaction::from(&transaction).encode_to_vec()),
            event_id: (append_id == "run-2/b").then(|| "event-2".to_string()),
        })
        .unwrap()
    }

    #[test]
    fn deliveries_group_by_table_and_only_broken_ones_are_dead_lettered() {
        let now = SystemTime::now();
        let fresh = Some(now - Duration::from_secs(1));
        let deliveries = vec![
            Delivery {
                id: "m1".to_string(),
                body: queued("app", "orders", "run-1/a"),
                sent_at: fresh,
            },
            Delivery {
                id: "m2".to_string(),
                body: queued("app", "orders", "run-2/b"),
                sent_at: None,
            },
            Delivery {
                id: "m3".to_string(),
                body: queued("app", "events", "run-1/c"),
                sent_at: fresh,
            },
            Delivery {
                id: "m4".to_string(),
                body: queued("app", "orders", "run-3/d"),
                sent_at: Some(now - MAX_MESSAGE_AGE - Duration::from_secs(1)),
            },
            Delivery {
                id: "m5".to_string(),
                body: "not json".to_string(),
                sent_at: fresh,
            },
        ];
        let grouped = group_deliveries(deliveries, now);
        let ids = |table: &str| -> Vec<(String, String)> {
            grouped.tables[&("app".to_string(), None, table.to_string())]
                .iter()
                .map(|(id, append, _)| (id.clone(), append.prepared.append_id.clone()))
                .collect()
        };
        let events: Vec<Option<&str>> = grouped.tables
            [&("app".to_string(), None, "orders".to_string())]
            .iter()
            .map(|(.., event_id)| event_id.as_deref())
            .collect();
        assert_eq!(events, vec![None, Some("event-2")]);
        let pair = |id: &str, append_id: &str| (id.to_string(), append_id.to_string());
        assert_eq!(grouped.tables.len(), 2);
        assert_eq!(
            ids("orders"),
            vec![pair("m1", "run-1/a"), pair("m2", "run-2/b")]
        );
        assert_eq!(ids("events"), vec![pair("m3", "run-1/c")]);
        assert_eq!(grouped.unreadable, vec!["m5".to_string()]);
    }
}
