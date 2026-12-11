use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use async_trait::async_trait;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppendScope {
    App,
    User,
}

impl AppendScope {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::App => "app",
            Self::User => "user",
        }
    }
}

/// Transaction property naming one logical append. Every commit of an append, by any
/// committer, deduplicates by it, so an append lands in its table at most once.
pub const APPEND_ID_PROPERTY: &str = "flow_like.append_id";

/// Where Lance records the append ids of a batched commit, as a JSON array.
const APPEND_BATCH_PROPERTY: &str = "lance.append_batch.flow_like.append_id";

/// Whether a committed transaction's properties record `append_id`, alone or in a batch.
pub fn records_append(
    properties: &std::collections::HashMap<String, String>,
    append_id: &str,
) -> bool {
    properties
        .get(APPEND_ID_PROPERTY)
        .is_some_and(|id| id == append_id)
        || properties
            .get(APPEND_BATCH_PROPERTY)
            .and_then(|ids| flow_like_types::json::from_str::<Vec<String>>(ids).ok())
            .is_some_and(|ids| ids.iter().any(|id| id == append_id))
}

/// The version after `after` that committed `append_id`, if any, and the latest version.
pub async fn find_committed_append(
    dataset: &lance::Dataset,
    after: u64,
    append_id: &str,
) -> lance::Result<(Option<u64>, u64)> {
    let latest = dataset.latest_version_id().await?;
    for version in after + 1..=latest {
        let transaction = dataset
            .checkout_version(version)
            .await?
            .read_transaction()
            .await?;
        let found = transaction.is_some_and(|transaction| {
            matches!(
                transaction.operation,
                lance::dataset::transaction::Operation::Append { .. }
            ) && transaction
                .transaction_properties
                .as_deref()
                .is_some_and(|properties| records_append(properties, append_id))
        });
        if found {
            return Ok((Some(version), latest));
        }
    }
    Ok((None, latest))
}

/// An append whose data files are written and whose transaction is not yet committed.
#[derive(Debug, Clone)]
pub struct AppendCommit {
    pub scope: AppendScope,
    pub branch: String,
    pub table: String,
    /// The transaction's [`APPEND_ID_PROPERTY`].
    pub append_id: String,
    /// A Lance `pb::Transaction` in protobuf encoding.
    pub transaction: Vec<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommitOutcome {
    /// The table holds the append at `version`, committed by this request or an earlier one.
    Committed { version: u64 },
    /// The committer queued the append. The store watches the table for it, then
    /// commits it itself.
    Queued,
    /// The committer did not commit the append, or cannot tell. The store commits it
    /// itself; the append id keeps a second commit from adding the rows again.
    NotCommitted,
    /// The committer does not exist on this deployment; the store stops asking.
    Unsupported,
}

#[async_trait]
pub trait AppendCommitter: Send + Sync {
    /// A new id for one append, unique across every run.
    fn append_id(&self) -> String;

    async fn commit(&self, request: AppendCommit) -> CommitOutcome;
}

#[derive(Clone)]
pub(crate) struct AppendCommitSlot {
    pub(crate) committer: Arc<dyn AppendCommitter>,
    pub(crate) scope: AppendScope,
    unsupported: Arc<AtomicBool>,
}

impl AppendCommitSlot {
    pub(crate) fn new(committer: Arc<dyn AppendCommitter>, scope: AppendScope) -> Self {
        Self {
            committer,
            scope,
            unsupported: Arc::new(AtomicBool::new(false)),
        }
    }

    pub(crate) fn is_unsupported(&self) -> bool {
        self.unsupported.load(Ordering::Relaxed)
    }

    pub(crate) fn mark_unsupported(&self) {
        self.unsupported.store(true, Ordering::Relaxed);
    }
}
