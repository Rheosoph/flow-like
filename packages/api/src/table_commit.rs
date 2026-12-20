//! Group commit for Lance appends. Runs write their data files themselves and
//! post the uncommitted append transaction; this batcher commits the
//! transactions of one table that arrive within a short window as one version.
//!
//! Every append carries an append id, and every commit of it is keyed by that id,
//! so whichever committer gets there first adds the rows and every other attempt,
//! the run's own included, learns that it is already in the table.

#[cfg(feature = "sqs")]
pub mod queue;
pub mod routing;

use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::{Arc, Mutex, OnceLock},
    time::Duration,
};

use base64::{Engine, engine::general_purpose::STANDARD};
use flow_like_storage::databases::vector::append_commit::{
    APPEND_ID_PROPERTY, find_committed_append,
};
use flow_like_storage::lance::dataset::{
    CommitBuilder, Dataset,
    transaction::{Operation, Transaction},
};
use flow_like_storage::lancedb::{self, Connection};
use flow_like_types::tokio::{self, sync::oneshot};
use futures_util::StreamExt;
use prost::Message;

pub const COMMIT_WINDOW: Duration = Duration::from_millis(50);
pub const MAX_BATCH_TRANSACTIONS: usize = 64;
pub const MAX_BATCH_BYTES: u64 = 256 * 1024 * 1024;
/// Batches whose outcome stayed unknown are committed again; the append ids make that safe.
const UNKNOWN_BATCH_RETRIES: u32 = 2;

/// A Lambda instance serves one request at a time, so its batcher never holds two appends: the
/// run commits faster itself.
pub fn batches_in_process() -> bool {
    std::env::var_os("AWS_LAMBDA_FUNCTION_NAME").is_none()
}

/// Whether `append_id` names an append of the run `run_id`: a run may only commit its own.
pub fn belongs_to_run(append_id: &str, run_id: &str) -> bool {
    append_id
        .strip_prefix(run_id)
        .and_then(|rest| rest.strip_prefix('/'))
        .is_some_and(|rest| !rest.is_empty())
}

/// Where an append ended up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Committed {
    pub version: u64,
    /// An earlier commit had already added the append; nothing was added again.
    pub already: bool,
}
/// Longest a transaction waits to join a batch. One that times out is
/// withdrawn and never committed, so the run may commit it itself; once in a
/// batch, its answer is awaited, since the batch may still commit it.
pub const WAIT_TIMEOUT: Duration = Duration::from_secs(10);
const FILE_CHECK_CONCURRENCY: usize = 8;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommitError {
    Invalid(String),
    NotFound(String),
    Unavailable(String),
}

impl std::fmt::Display for CommitError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Invalid(m) | Self::NotFound(m) | Self::Unavailable(m) => f.write_str(m),
        }
    }
}

#[derive(Debug, Clone)]
pub struct PreparedTransaction {
    pub transaction: Transaction,
    /// The transaction's [`APPEND_ID_PROPERTY`].
    pub append_id: String,
    pub declared_bytes: u64,
}

/// An append to commit, with the app that sent it for the logs.
#[derive(Debug, Clone)]
pub struct AppendToCommit {
    pub app_id: String,
    pub prepared: PreparedTransaction,
}

pub fn decode_transaction(encoded: &str) -> Result<PreparedTransaction, CommitError> {
    let bytes = STANDARD
        .decode(encoded.trim())
        .map_err(|e| CommitError::Invalid(format!("transaction is not valid base64: {e}")))?;
    let message = lance_table::format::pb::Transaction::decode(bytes.as_slice())
        .map_err(|e| CommitError::Invalid(format!("transaction is not a Lance protobuf: {e}")))?;
    let transaction = Transaction::try_from(message)
        .map_err(|e| CommitError::Invalid(format!("transaction cannot be decoded: {e}")))?;
    let append_id = transaction
        .transaction_properties
        .as_deref()
        .and_then(|properties| properties.get(APPEND_ID_PROPERTY))
        .filter(|id| !id.is_empty())
        .cloned()
        .ok_or_else(|| {
            CommitError::Invalid(format!(
                "transaction has no {APPEND_ID_PROPERTY:?} property"
            ))
        })?;
    let declared_bytes = match &transaction.operation {
        Operation::Append { fragments } => fragments
            .iter()
            .flat_map(|f| f.files.iter())
            .filter_map(|file| file.file_size_bytes.get())
            .map(u64::from)
            .fold(0u64, u64::saturating_add),
        _ => 0,
    };
    Ok(PreparedTransaction {
        transaction,
        append_id,
        declared_bytes,
    })
}

/// Rows an append transaction adds.
pub fn appended_rows(transaction: &Transaction) -> u64 {
    match &transaction.operation {
        Operation::Append { fragments } => fragments
            .iter()
            .filter_map(|fragment| fragment.physical_rows)
            .map(|rows| rows as u64)
            .fold(0, u64::saturating_add),
        _ => 0,
    }
}

/// The run an append id (`{run_id}/{unique}`) belongs to.
pub fn append_run_id(append_id: &str) -> Option<&str> {
    append_id
        .split_once('/')
        .map(|(run_id, _)| run_id)
        .filter(|run_id| !run_id.is_empty())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DataFileCheck {
    pub name: String,
    pub declared_size: Option<u64>,
}

fn is_plain_file_name(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && !name.contains('/')
        && !name.contains('\\')
        && !name.contains("..")
        && !name.contains('\0')
}

/// Checks everything about an append transaction that needs no I/O and returns
/// the data files whose existence and size still have to be verified.
pub fn validate_append(
    transaction: &Transaction,
    schema_field_ids: &HashSet<i32>,
) -> Result<Vec<DataFileCheck>, String> {
    let Operation::Append { fragments } = &transaction.operation else {
        return Err("only append transactions are accepted".to_string());
    };
    if fragments.is_empty() {
        return Err("append transaction has no fragments".to_string());
    }
    let mut checks = Vec::new();
    for fragment in fragments {
        if fragment.deletion_file.is_some() {
            return Err("fragments with deletion files are not accepted".to_string());
        }
        if !fragment.overlays.is_empty() {
            return Err("fragments with data overlays are not accepted".to_string());
        }
        if !fragment.physical_rows.is_some_and(|rows| rows > 0) {
            return Err("fragment physical_rows must be present and greater than 0".to_string());
        }
        if fragment.files.is_empty() {
            return Err("fragment has no data files".to_string());
        }
        for file in &fragment.files {
            if !is_plain_file_name(&file.path) {
                return Err(format!(
                    "data file path {:?} must be a plain file name",
                    file.path
                ));
            }
            if file.base_id.is_some() {
                return Err(format!(
                    "data file {:?} must not reference a base path",
                    file.path
                ));
            }
            if file.fields.is_empty() {
                return Err(format!("data file {:?} has no fields", file.path));
            }
            if let Some(unknown) = file.fields.iter().find(|id| !schema_field_ids.contains(id)) {
                return Err(format!(
                    "data file {:?} has field id {unknown} which is not in the table schema",
                    file.path
                ));
            }
            checks.push(DataFileCheck {
                name: file.path.clone(),
                declared_size: file.file_size_bytes.get().map(u64::from),
            });
        }
    }
    Ok(checks)
}

async fn verify_data_file(
    dataset: &Dataset,
    store: &lance_table_store::Store,
    check: &DataFileCheck,
) -> Result<(), CommitError> {
    let path = dataset.data_dir().join(check.name.as_str());
    match store.size(&path).await {
        Ok(size) => match check.declared_size {
            Some(declared) if declared != size => Err(CommitError::Invalid(format!(
                "data file {:?} has {size} bytes but {declared} were declared",
                check.name
            ))),
            _ => Ok(()),
        },
        Err(e) if is_not_found(&e) => Err(CommitError::Invalid(format!(
            "data file {:?} does not exist in the table's data directory",
            check.name
        ))),
        Err(e) => Err(CommitError::Unavailable(format!(
            "data file {:?} could not be checked: {e}",
            check.name
        ))),
    }
}

fn is_not_found(error: &flow_like_storage::lance::Error) -> bool {
    matches!(error, flow_like_storage::lance::Error::NotFound { .. })
        || error.to_string().to_lowercase().contains("not found")
}

mod lance_table_store {
    pub type Store = flow_like_storage::lance_io::object_store::ObjectStore;
}

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
struct BatchKey {
    dataset_uri: String,
    table: String,
}

struct Pending {
    id: u64,
    append: AppendToCommit,
    reply: oneshot::Sender<Result<Committed, CommitError>>,
}

struct Queue {
    pending: VecDeque<Pending>,
}

/// Withdraws a queued transaction whose caller stopped waiting, so a batch does
/// not carry an append its run is committing itself.
struct Withdraw<'a> {
    batcher: &'a TableCommitBatcher,
    key: Option<BatchKey>,
    id: u64,
}

impl Withdraw<'_> {
    fn now(&mut self) -> bool {
        self.key
            .take()
            .is_some_and(|key| self.batcher.withdraw(&key, self.id))
    }
}

impl Drop for Withdraw<'_> {
    fn drop(&mut self) {
        self.now();
    }
}

/// Frees a table whose committer panicked, so later appends start a new one.
struct Running<'a> {
    batcher: &'a TableCommitBatcher,
    key: &'a BatchKey,
}

impl Drop for Running<'_> {
    fn drop(&mut self) {
        if std::thread::panicking() {
            self.batcher
                .queues
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(self.key);
        }
    }
}

pub struct TableCommitBatcher {
    queues: Mutex<HashMap<BatchKey, Queue>>,
    window: Duration,
    wait_timeout: Duration,
}

pub fn batcher() -> &'static Arc<TableCommitBatcher> {
    static BATCHER: OnceLock<Arc<TableCommitBatcher>> = OnceLock::new();
    BATCHER.get_or_init(|| Arc::new(TableCommitBatcher::new(COMMIT_WINDOW, WAIT_TIMEOUT)))
}

impl TableCommitBatcher {
    pub fn new(window: Duration, wait_timeout: Duration) -> Self {
        Self {
            queues: Mutex::new(HashMap::new()),
            window,
            wait_timeout,
        }
    }

    /// Queues a transaction and waits for the version it was committed in.
    pub async fn submit(
        self: &Arc<Self>,
        connection: Connection,
        table: &str,
        app_id: &str,
        prepared: PreparedTransaction,
    ) -> Result<Committed, CommitError> {
        let key = BatchKey {
            dataset_uri: connection.uri().to_string(),
            table: table.to_string(),
        };
        static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let id = NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let (reply, mut receiver) = oneshot::channel();
        let starts_window = {
            let mut queues = self.queues.lock().unwrap_or_else(|e| e.into_inner());
            let pending = Pending {
                id,
                append: AppendToCommit {
                    app_id: app_id.to_string(),
                    prepared,
                },
                reply,
            };
            match queues.get_mut(&key) {
                Some(queue) => {
                    queue.pending.push_back(pending);
                    false
                }
                None => {
                    queues.insert(
                        key.clone(),
                        Queue {
                            pending: VecDeque::from([pending]),
                        },
                    );
                    true
                }
            }
        };
        if starts_window {
            let batcher = Arc::clone(self);
            let key = key.clone();
            tokio::spawn(async move { batcher.run_key(key, connection).await });
        }
        let mut withdraw = Withdraw {
            batcher: self,
            key: Some(key),
            id,
        };
        let answer = match tokio::time::timeout(self.wait_timeout, &mut receiver).await {
            Ok(answer) => answer,
            Err(_) if withdraw.now() => {
                return Err(CommitError::Unavailable(format!(
                    "table commit for {table:?} found no batch within {}s",
                    self.wait_timeout.as_secs()
                )));
            }
            Err(_) => receiver.await,
        };
        withdraw.key = None;
        answer.unwrap_or_else(|_| {
            Err(CommitError::Unavailable(
                "table commit batch was dropped".to_string(),
            ))
        })
    }

    /// Removes a transaction that is still queued; `false` once a batch took it.
    fn withdraw(&self, key: &BatchKey, id: u64) -> bool {
        let mut queues = self.queues.lock().unwrap_or_else(|e| e.into_inner());
        let Some(queue) = queues.get_mut(key) else {
            return false;
        };
        let before = queue.pending.len();
        queue.pending.retain(|pending| pending.id != id);
        before != queue.pending.len()
    }

    /// The one committer of a table on this API instance. Appends that arrive
    /// while it commits form its next batch, so batches grow with commit latency
    /// instead of adding writers.
    async fn run_key(self: Arc<Self>, key: BatchKey, connection: Connection) {
        let _running = Running {
            batcher: &self,
            key: &key,
        };
        tokio::time::sleep(self.window).await;
        loop {
            let batch = self.take_batch(&key);
            if batch.is_empty() {
                return;
            }
            self.commit_batch(&key, &connection, batch).await;
        }
    }

    /// The queue stays while its committer runs; an empty take removes it and ends the committer.
    fn take_batch(&self, key: &BatchKey) -> Vec<Pending> {
        let mut queues = self.queues.lock().unwrap_or_else(|e| e.into_inner());
        let Some(queue) = queues.get_mut(key) else {
            return Vec::new();
        };
        if queue.pending.is_empty() {
            queues.remove(key);
            return Vec::new();
        }
        let mut batch = Vec::new();
        let mut bytes = 0u64;
        while let Some(next) = queue.pending.front() {
            let next_bytes = next.append.prepared.declared_bytes;
            let full = batch.len() >= MAX_BATCH_TRANSACTIONS
                || (!batch.is_empty() && bytes.saturating_add(next_bytes) > MAX_BATCH_BYTES);
            if full {
                break;
            }
            bytes = bytes.saturating_add(next_bytes);
            if let Some(pending) = queue.pending.pop_front() {
                batch.push(pending);
            }
        }
        batch
    }

    async fn commit_batch(&self, key: &BatchKey, connection: &Connection, batch: Vec<Pending>) {
        let appends: Vec<&AppendToCommit> = batch.iter().map(|pending| &pending.append).collect();
        let results = commit_appends(connection, &key.table, &appends).await;
        for (pending, result) in batch.into_iter().zip(results) {
            let _ = pending.reply.send(result);
        }
    }
}

/// Commits appends to one table in as few versions as possible, each at most once.
/// Returns one result per append, in order.
pub async fn commit_appends(
    connection: &Connection,
    table: &str,
    appends: &[&AppendToCommit],
) -> Vec<Result<Committed, CommitError>> {
    let mut results: Vec<Option<Result<Committed, CommitError>>> = vec![None; appends.len()];
    let dataset = match open_latest(connection, table).await {
        Ok(dataset) => dataset,
        Err(error) => {
            tracing::warn!(table = %table, error = %error, "table commit: opening the table failed");
            return vec![Err(error); appends.len()];
        }
    };

    let field_ids: HashSet<i32> = dataset.schema().field_ids().into_iter().collect();
    let table_files: HashSet<String> = dataset
        .fragments()
        .iter()
        .flat_map(|fragment| fragment.files.iter().map(|file| file.path.clone()))
        .collect();
    let mut candidates: Vec<(usize, Vec<DataFileCheck>)> = Vec::new();
    let mut in_table: Vec<usize> = Vec::new();
    let mut claimed: HashSet<String> = HashSet::new();
    let mut first_of: HashMap<&str, usize> = HashMap::new();
    let mut repeats: Vec<(usize, usize)> = Vec::new();
    for (index, append) in appends.iter().enumerate() {
        if let Some(&first) = first_of.get(append.prepared.append_id.as_str()) {
            repeats.push((index, first));
            continue;
        }
        first_of.insert(append.prepared.append_id.as_str(), index);
        let checked =
            validate_append(&append.prepared.transaction, &field_ids).and_then(|checks| {
                if checks.iter().any(|check| table_files.contains(&check.name)) {
                    return Ok(None);
                }
                let mut own = HashSet::new();
                match checks
                    .iter()
                    .find(|check| claimed.contains(&check.name) || !own.insert(check.name.clone()))
                {
                    Some(check) => Err(format!("data file {:?} is appended twice", check.name)),
                    None => {
                        claimed.extend(own);
                        Ok(Some(checks))
                    }
                }
            });
        match checked {
            Ok(Some(checks)) => candidates.push((index, checks)),
            Ok(None) => in_table.push(index),
            Err(message) => {
                tracing::warn!(table = %table, app_id = %append.app_id, reason = %message, "table commit: transaction rejected");
                results[index] = Some(Err(CommitError::Invalid(message)));
            }
        }
    }

    for index in in_table {
        results[index] = Some(earlier_commit(&dataset, table, appends[index]).await);
    }

    if !candidates.is_empty() {
        match verify_files(&dataset, &candidates).await {
            Ok(failures) => {
                let mut accepted = Vec::new();
                for (index, _) in candidates {
                    match failures.get(&index) {
                        Some(error) => {
                            tracing::warn!(table = %table, app_id = %appends[index].app_id, reason = %error, "table commit: transaction rejected");
                            results[index] = Some(Err(error.clone()));
                        }
                        None => accepted.push(index),
                    }
                }
                commit_keyed_batch(&dataset, table, appends, accepted, &mut results).await;
            }
            Err(error) => {
                tracing::warn!(table = %table, error = %error, "table commit: data file verification failed");
                for (index, _) in candidates {
                    results[index] = Some(Err(error.clone()));
                }
            }
        }
    }

    // A repeated delivery shares the answer of the append it repeats; its rows were
    // added, if at all, by that one.
    for (index, first) in repeats {
        results[index] = results[first].clone().map(|result| {
            result.map(|committed| Committed {
                already: true,
                ..committed
            })
        });
    }

    results
        .into_iter()
        .map(|result| {
            result.unwrap_or_else(|| {
                Err(CommitError::Unavailable(
                    "the append was not committed".to_string(),
                ))
            })
        })
        .collect()
}

/// The answer for an append whose data files the table already holds: a repeated
/// delivery of an append an earlier commit added. Files the table holds under another
/// append id are refused, since committing them again would duplicate their rows.
async fn earlier_commit(
    dataset: &Dataset,
    table: &str,
    append: &AppendToCommit,
) -> Result<Committed, CommitError> {
    let prepared = &append.prepared;
    match find_committed_append(
        dataset,
        prepared.transaction.read_version,
        &prepared.append_id,
    )
    .await
    {
        Ok((Some(version), _)) => Ok(Committed {
            version,
            already: true,
        }),
        Ok((None, _)) => {
            tracing::warn!(table = %table, app_id = %append.app_id, "table commit: data files already in the table under another append");
            Err(CommitError::Invalid(
                "the append's data files are already in the table under another append".to_string(),
            ))
        }
        Err(error) => Err(CommitError::Unavailable(format!(
            "looking for an earlier commit of the append failed: {error}"
        ))),
    }
}

/// Commits the accepted appends as one version, keyed by their append ids. Appends an
/// earlier commit already added leave the batch with that commit's version; the rest
/// are committed again without them.
async fn commit_keyed_batch(
    dataset: &Arc<Dataset>,
    table: &str,
    appends: &[&AppendToCommit],
    mut remaining: Vec<usize>,
    results: &mut [Option<Result<Committed, CommitError>>],
) {
    let mut unknown_retries = 0;
    while !remaining.is_empty() {
        let transactions = remaining
            .iter()
            .map(|&index| appends[index].prepared.transaction.clone())
            .collect();
        let error = match CommitBuilder::new(dataset.clone())
            .with_append_idempotency_property(APPEND_ID_PROPERTY)
            .execute_batch(transactions)
            .await
        {
            Ok(result) => {
                let version = result.dataset.version().version;
                for index in remaining {
                    results[index] = Some(Ok(Committed {
                        version,
                        already: false,
                    }));
                }
                return;
            }
            Err(error) => error,
        };
        if let Some(committed) = error.appends_already_committed_versions() {
            let before = remaining.len();
            remaining.retain(|&index| {
                let append_id = &appends[index].prepared.append_id;
                match committed.iter().find(|(id, _)| id == append_id) {
                    Some((_, version)) => {
                        results[index] = Some(Ok(Committed {
                            version: *version,
                            already: true,
                        }));
                        false
                    }
                    None => true,
                }
            });
            if remaining.len() < before {
                continue;
            }
        } else if error.is_commit_status_unknown() && unknown_retries < UNKNOWN_BATCH_RETRIES {
            unknown_retries += 1;
            continue;
        }
        let app_ids: Vec<&str> = remaining
            .iter()
            .map(|&index| appends[index].app_id.as_str())
            .collect();
        tracing::warn!(table = %table, ?app_ids, error = %error, "table commit: batch commit failed");
        let failure = CommitError::Unavailable(format!(
            "committing {} appends to {table:?} failed: {error}",
            remaining.len()
        ));
        for index in remaining {
            results[index] = Some(Err(failure.clone()));
        }
        return;
    }
}

/// Checks the declared data files of each candidate; failures are keyed by the
/// candidate's index.
async fn verify_files(
    dataset: &Arc<Dataset>,
    candidates: &[(usize, Vec<DataFileCheck>)],
) -> Result<HashMap<usize, CommitError>, CommitError> {
    let store = dataset
        .object_store(None)
        .await
        .map_err(|e| CommitError::Unavailable(format!("table object store is unavailable: {e}")))?;
    let mut jobs: Vec<(usize, DataFileCheck)> = Vec::new();
    for (index, checks) in candidates {
        jobs.extend(checks.iter().map(|check| (*index, check.clone())));
    }
    let results: Vec<(usize, Result<(), CommitError>)> = futures_util::stream::iter(jobs)
        .map(|(index, check)| {
            let store = store.clone();
            let dataset = dataset.clone();
            async move { (index, verify_data_file(&dataset, &store, &check).await) }
        })
        .buffer_unordered(FILE_CHECK_CONCURRENCY)
        .collect()
        .await;
    let mut failures: HashMap<usize, CommitError> = HashMap::new();
    for (index, result) in results {
        if let Err(error) = result {
            let entry = failures.entry(index).or_insert_with(|| error.clone());
            if matches!(entry, CommitError::Unavailable(_)) {
                continue;
            }
            if matches!(error, CommitError::Unavailable(_)) {
                *entry = error;
            }
        }
    }
    Ok(failures)
}

async fn open_latest(
    connection: &Connection,
    table_name: &str,
) -> Result<Arc<Dataset>, CommitError> {
    let table = connection
        .open_table(table_name)
        .execute()
        .await
        .map_err(|e| match e {
            lancedb::Error::TableNotFound { .. } => {
                CommitError::NotFound(format!("table {table_name:?} does not exist"))
            }
            other => {
                CommitError::Unavailable(format!("table {table_name:?} cannot be opened: {other}"))
            }
        })?;
    let wrapper = table.dataset().ok_or_else(|| {
        CommitError::Unavailable(format!("table {table_name:?} is not a native Lance table"))
    })?;
    let current = wrapper.get().await.map_err(|e| {
        CommitError::Unavailable(format!("table {table_name:?} dataset cannot be read: {e}"))
    })?;
    let mut dataset = (*current).clone();
    dataset.checkout_latest().await.map_err(|e| {
        CommitError::Unavailable(format!(
            "table {table_name:?} latest version cannot be read: {e}"
        ))
    })?;
    Ok(Arc::new(dataset))
}

#[cfg(test)]
mod tests {
    use super::*;
    use flow_like_storage::arrow_array::{Int32Array, RecordBatch, StringArray};
    use flow_like_storage::arrow_schema::{DataType, Field, Schema};
    use flow_like_storage::lance::dataset::{InsertBuilder, WriteMode, WriteParams};

    fn schema() -> Arc<Schema> {
        Arc::new(Schema::new(vec![
            Field::new("id", DataType::Int32, false),
            Field::new("name", DataType::Utf8, false),
        ]))
    }

    fn batch(start: i32, rows: i32) -> RecordBatch {
        RecordBatch::try_new(
            schema(),
            vec![
                Arc::new(Int32Array::from_iter_values(start..start + rows)),
                Arc::new(StringArray::from_iter_values(
                    (start..start + rows).map(|i| format!("row-{i}")),
                )),
            ],
        )
        .unwrap()
    }

    async fn create_table(dir: &std::path::Path) -> Connection {
        let connection = lancedb::connect(dir.to_str().unwrap())
            .execute()
            .await
            .unwrap();
        connection
            .create_table("t", batch(0, 3))
            .execute()
            .await
            .unwrap();
        connection
    }

    async fn latest(connection: &Connection) -> Arc<Dataset> {
        open_latest(connection, "t").await.unwrap()
    }

    async fn uncommitted_append(dataset: &Arc<Dataset>, start: i32, rows: i32) -> Transaction {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let append_id = format!(
            "run-1/{}",
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        );
        staged_append(dataset, start, rows, &append_id).await
    }

    async fn staged_append(
        dataset: &Arc<Dataset>,
        start: i32,
        rows: i32,
        append_id: &str,
    ) -> Transaction {
        let params = WriteParams {
            mode: WriteMode::Append,
            transaction_properties: Some(Arc::new(HashMap::from([(
                APPEND_ID_PROPERTY.to_string(),
                append_id.to_string(),
            )]))),
            ..Default::default()
        };
        InsertBuilder::new(dataset.clone())
            .with_params(&params)
            .execute_uncommitted(vec![batch(start, rows)])
            .await
            .unwrap()
    }

    fn prepared(transaction: Transaction) -> PreparedTransaction {
        let encoded = STANDARD
            .encode(lance_table::format::pb::Transaction::from(&transaction).encode_to_vec());
        PreparedTransaction {
            declared_bytes: 0,
            ..decode_transaction(&encoded).unwrap()
        }
    }

    fn with_append_id(mut transaction: Transaction, append_id: &str) -> Transaction {
        transaction.transaction_properties = Some(Arc::new(HashMap::from([(
            APPEND_ID_PROPERTY.to_string(),
            append_id.to_string(),
        )])));
        transaction
    }

    fn append(transaction: Transaction) -> AppendToCommit {
        AppendToCommit {
            app_id: "app".to_string(),
            prepared: prepared(transaction),
        }
    }

    fn field_ids(dataset: &Dataset) -> HashSet<i32> {
        dataset.schema().field_ids().into_iter().collect()
    }

    fn with_fragments(
        transaction: &Transaction,
        edit: impl FnOnce(&mut Vec<lance_table::format::Fragment>),
    ) -> Transaction {
        let mut changed = transaction.clone();
        if let Operation::Append { fragments } = &mut changed.operation {
            edit(fragments);
        }
        changed
    }

    #[flow_like_types::tokio::test]
    async fn real_append_validates_and_round_trips_through_protobuf() {
        let dir = tempfile::tempdir().unwrap();
        let connection = create_table(dir.path()).await;
        let dataset = latest(&connection).await;
        let transaction = uncommitted_append(&dataset, 100, 2).await;

        let checks = validate_append(&transaction, &field_ids(&dataset)).unwrap();
        assert_eq!(checks.len(), 1);

        let message = lance_table::format::pb::Transaction::from(&transaction);
        let encoded = STANDARD.encode(message.encode_to_vec());
        let prepared = decode_transaction(&encoded).unwrap();
        assert!(validate_append(&prepared.transaction, &field_ids(&dataset)).is_ok());
        assert!(prepared.declared_bytes > 0 || checks[0].declared_size.is_none());
    }

    #[flow_like_types::tokio::test]
    async fn rejects_invalid_transactions() {
        let dir = tempfile::tempdir().unwrap();
        let connection = create_table(dir.path()).await;
        let dataset = latest(&connection).await;
        let ids = field_ids(&dataset);
        let good = uncommitted_append(&dataset, 100, 2).await;

        for bad_path in ["../x.lance", "a/b.lance", "a\\b.lance", "", ".."] {
            let t = with_fragments(&good, |f| f[0].files[0].path = bad_path.to_string());
            let error = validate_append(&t, &ids).unwrap_err();
            assert!(error.contains("plain file name"), "{bad_path}: {error}");
        }

        let t = with_fragments(&good, |f| f[0].files[0].base_id = Some(1));
        assert!(validate_append(&t, &ids).unwrap_err().contains("base path"));

        let t = with_fragments(&good, |f| {
            f[0].deletion_file = Some(lance_table::format::DeletionFile {
                read_version: 1,
                id: 1,
                file_type: lance_table::format::DeletionFileType::Array,
                num_deleted_rows: Some(1),
                base_id: None,
            })
        });
        assert!(validate_append(&t, &ids).unwrap_err().contains("deletion"));

        let t = with_fragments(&good, |f| f[0].physical_rows = None);
        assert!(
            validate_append(&t, &ids)
                .unwrap_err()
                .contains("physical_rows")
        );
        let t = with_fragments(&good, |f| f[0].physical_rows = Some(0));
        assert!(
            validate_append(&t, &ids)
                .unwrap_err()
                .contains("physical_rows")
        );

        let t = with_fragments(&good, |f| f[0].files[0].fields = Arc::from(vec![999]));
        assert!(validate_append(&t, &ids).unwrap_err().contains("999"));

        let mut delete = good.clone();
        delete.operation = Operation::Delete {
            updated_fragments: vec![],
            deleted_fragment_ids: vec![],
            predicate: String::new(),
        };
        assert!(
            validate_append(&delete, &ids)
                .unwrap_err()
                .contains("append")
        );
    }

    fn pending_with(transaction: Transaction) -> Pending {
        let (reply, _rx) = oneshot::channel();
        Pending {
            id: 0,
            append: append(transaction),
            reply,
        }
    }

    #[flow_like_types::tokio::test]
    async fn missing_file_and_size_mismatch_are_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let connection = create_table(dir.path()).await;
        let dataset = latest(&connection).await;
        let ids = field_ids(&dataset);
        let good = uncommitted_append(&dataset, 100, 2).await;

        let missing = with_fragments(&good, |f| f[0].files[0].path = "nope.lance".to_string());
        let mismatch = with_fragments(&good, |f| {
            let size = f[0].files[0]
                .file_size_bytes
                .get()
                .map(u64::from)
                .unwrap_or(1);
            f[0].files[0].file_size_bytes =
                flow_like_storage::lance_io::utils::CachedFileSize::new(size + 7);
        });
        let candidates: Vec<(usize, Vec<DataFileCheck>)> = [good.clone(), missing, mismatch]
            .into_iter()
            .enumerate()
            .map(|(index, t)| (index, validate_append(&t, &ids).unwrap()))
            .collect();

        let failures = verify_files(&dataset, &candidates).await.unwrap();
        assert!(!failures.contains_key(&0));
        assert!(matches!(&failures[&1], CommitError::Invalid(m) if m.contains("does not exist")));
        assert!(matches!(&failures[&2], CommitError::Invalid(m) if m.contains("declared")));
    }

    #[flow_like_types::tokio::test]
    async fn concurrent_appends_commit_as_one_version() {
        let dir = tempfile::tempdir().unwrap();
        let connection = create_table(dir.path()).await;
        let dataset = latest(&connection).await;
        let base_version = dataset.version().version;
        let batcher = Arc::new(TableCommitBatcher::new(
            Duration::from_millis(300),
            Duration::from_secs(30),
        ));

        let count = 6;
        let mut handles = Vec::new();
        for i in 0..count {
            let prepared = prepared(uncommitted_append(&dataset, 100 + i * 10, 2).await);
            let batcher = batcher.clone();
            let connection = connection.clone();
            handles.push(tokio::spawn(async move {
                batcher.submit(connection, "t", "app", prepared).await
            }));
        }
        let mut versions = HashSet::new();
        for handle in handles {
            versions.insert(handle.await.unwrap().unwrap().version);
        }
        assert_eq!(versions, HashSet::from([base_version + 1]));

        let after = latest(&connection).await;
        assert_eq!(after.version().version, base_version + 1);
        assert_eq!(
            after.count_rows(None).await.unwrap(),
            3 + count as usize * 2
        );
    }

    #[flow_like_types::tokio::test]
    async fn a_table_keeps_one_committer_until_its_queue_drains() {
        let dir = tempfile::tempdir().unwrap();
        let connection = create_table(dir.path()).await;
        let dataset = latest(&connection).await;
        let transaction = uncommitted_append(&dataset, 100, 2).await;
        let batcher = TableCommitBatcher::new(COMMIT_WINDOW, WAIT_TIMEOUT);
        let key = BatchKey {
            dataset_uri: connection.uri().to_string(),
            table: "t".to_string(),
        };
        let queued =
            |batcher: &TableCommitBatcher| batcher.queues.lock().unwrap().contains_key(&key);
        batcher.queues.lock().unwrap().insert(
            key.clone(),
            Queue {
                pending: VecDeque::from([pending_with(transaction)]),
            },
        );

        assert_eq!(batcher.take_batch(&key).len(), 1);
        assert!(
            queued(&batcher),
            "appends arriving during the commit must join this committer, not start another"
        );
        assert!(batcher.take_batch(&key).is_empty());
        assert!(!queued(&batcher));
    }

    #[flow_like_types::tokio::test]
    async fn one_invalid_transaction_does_not_fail_the_others() {
        let dir = tempfile::tempdir().unwrap();
        let connection = create_table(dir.path()).await;
        let dataset = latest(&connection).await;
        let batcher = Arc::new(TableCommitBatcher::new(
            Duration::from_millis(300),
            Duration::from_secs(30),
        ));
        let good = uncommitted_append(&dataset, 100, 2).await;
        let bad = with_fragments(&uncommitted_append(&dataset, 200, 2).await, |f| {
            f[0].files[0].path = "missing.lance".to_string()
        });
        let submit = |t: Transaction| {
            let batcher = batcher.clone();
            let connection = connection.clone();
            tokio::spawn(async move { batcher.submit(connection, "t", "app", prepared(t)).await })
        };
        let (a, b) = (submit(good), submit(bad));
        assert!(a.await.unwrap().is_ok());
        assert!(matches!(b.await.unwrap(), Err(CommitError::Invalid(_))));
        assert_eq!(latest(&connection).await.count_rows(None).await.unwrap(), 5);
    }

    #[flow_like_types::tokio::test]
    async fn a_repeated_append_shares_its_answer() {
        let dir = tempfile::tempdir().unwrap();
        let connection = create_table(dir.path()).await;
        let dataset = latest(&connection).await;
        let batcher = Arc::new(TableCommitBatcher::new(
            Duration::from_millis(300),
            Duration::from_secs(30),
        ));
        let append = uncommitted_append(&dataset, 100, 2).await;
        let results = futures::future::join_all((0..2).map(|_| {
            let (batcher, connection, transaction) =
                (batcher.clone(), connection.clone(), append.clone());
            tokio::spawn(async move {
                batcher
                    .submit(connection, "t", "app", prepared(transaction))
                    .await
            })
        }))
        .await;
        let committed: Vec<Committed> = results
            .into_iter()
            .map(|result| result.unwrap().unwrap())
            .collect();
        assert_eq!(committed[0].version, committed[1].version);
        assert_eq!(committed.iter().filter(|c| !c.already).count(), 1);
        assert_eq!(latest(&connection).await.count_rows(None).await.unwrap(), 5);
    }

    #[flow_like_types::tokio::test]
    async fn a_data_file_under_two_append_ids_is_committed_once() {
        let dir = tempfile::tempdir().unwrap();
        let connection = create_table(dir.path()).await;
        let dataset = latest(&connection).await;
        let first = uncommitted_append(&dataset, 100, 2).await;
        let copy = with_append_id(first.clone(), "run-1/copy");
        let appends = [append(first), append(copy)];
        let results = commit_appends(&connection, "t", &appends.iter().collect::<Vec<_>>()).await;
        assert!(results[0].is_ok());
        assert!(
            matches!(&results[1], Err(CommitError::Invalid(m)) if m.contains("appended twice"))
        );
        assert_eq!(latest(&connection).await.count_rows(None).await.unwrap(), 5);
    }

    #[flow_like_types::tokio::test]
    async fn a_resent_append_is_answered_with_its_earlier_commit() {
        let dir = tempfile::tempdir().unwrap();
        let connection = create_table(dir.path()).await;
        let dataset = latest(&connection).await;
        let batcher = Arc::new(TableCommitBatcher::new(
            Duration::from_millis(10),
            WAIT_TIMEOUT,
        ));
        let append = uncommitted_append(&dataset, 100, 2).await;
        let submit = |transaction: Transaction| {
            batcher.submit(connection.clone(), "t", "app", prepared(transaction))
        };
        let first = submit(append.clone()).await.unwrap();
        assert!(!first.already);
        assert_eq!(
            submit(append.clone()).await,
            Ok(Committed {
                version: first.version,
                already: true
            })
        );
        assert!(matches!(
            submit(with_append_id(append, "run-1/other")).await,
            Err(CommitError::Invalid(m)) if m.contains("under another append")
        ));
        assert_eq!(latest(&connection).await.count_rows(None).await.unwrap(), 5);
    }

    #[flow_like_types::tokio::test]
    async fn a_transaction_that_found_no_batch_is_withdrawn() {
        let dir = tempfile::tempdir().unwrap();
        let connection = create_table(dir.path()).await;
        let dataset = latest(&connection).await;
        let batcher = Arc::new(TableCommitBatcher::new(
            Duration::from_millis(400),
            Duration::from_millis(50),
        ));
        let result = batcher
            .submit(
                connection.clone(),
                "t",
                "app",
                prepared(uncommitted_append(&dataset, 100, 2).await),
            )
            .await;
        assert!(matches!(result, Err(CommitError::Unavailable(_))));
        tokio::time::sleep(Duration::from_millis(600)).await;
        assert_eq!(latest(&connection).await.count_rows(None).await.unwrap(), 3);
    }

    #[flow_like_types::tokio::test]
    async fn unknown_table_is_not_found() {
        let dir = tempfile::tempdir().unwrap();
        let connection = create_table(dir.path()).await;
        let dataset = latest(&connection).await;
        let transaction = uncommitted_append(&dataset, 100, 1).await;
        let batcher = Arc::new(TableCommitBatcher::new(
            Duration::from_millis(10),
            WAIT_TIMEOUT,
        ));
        let result = batcher
            .submit(connection, "other", "app", prepared(transaction))
            .await;
        assert!(matches!(result, Err(CommitError::NotFound(_))));
    }

    #[flow_like_types::tokio::test]
    async fn appends_an_earlier_commit_added_are_not_added_again() {
        let dir = tempfile::tempdir().unwrap();
        let connection = create_table(dir.path()).await;
        let dataset = latest(&connection).await;
        let first = staged_append(&dataset, 100, 2, "run-1/first").await;
        let by_the_run = CommitBuilder::new(dataset.clone())
            .with_append_idempotency_property(APPEND_ID_PROPERTY)
            .execute(first)
            .await
            .unwrap()
            .version()
            .version;

        // A copy of the append the run already committed, staged to new files, and
        // two appends nobody committed yet.
        let replay = staged_append(&dataset, 100, 2, "run-1/first").await;
        let second = uncommitted_append(&dataset, 200, 2).await;
        let third = uncommitted_append(&dataset, 300, 2).await;
        let appends = [append(replay), append(second), append(third)];
        let results = commit_appends(&connection, "t", &appends.iter().collect::<Vec<_>>()).await;

        assert_eq!(
            results[0],
            Ok(Committed {
                version: by_the_run,
                already: true
            })
        );
        let batch = Committed {
            version: by_the_run + 1,
            already: false,
        };
        assert_eq!(results[1], Ok(batch));
        assert_eq!(results[2], Ok(batch));
        let after = latest(&connection).await;
        assert_eq!(after.version().version, by_the_run + 1);
        assert_eq!(after.count_rows(None).await.unwrap(), 3 + 2 * 3);
    }

    #[flow_like_types::tokio::test]
    async fn an_append_id_is_committed_once_per_batch() {
        let dir = tempfile::tempdir().unwrap();
        let connection = create_table(dir.path()).await;
        let dataset = latest(&connection).await;
        let first = staged_append(&dataset, 100, 2, "run-1/same").await;
        let copy = staged_append(&dataset, 200, 2, "run-1/same").await;
        let appends = [append(first), append(copy)];
        let results = commit_appends(&connection, "t", &appends.iter().collect::<Vec<_>>()).await;
        let first = results[0].clone().unwrap();
        assert_eq!(
            results[1],
            Ok(Committed {
                version: first.version,
                already: true
            })
        );
        assert_eq!(latest(&connection).await.count_rows(None).await.unwrap(), 5);
    }

    #[flow_like_types::tokio::test]
    async fn a_transaction_without_an_append_id_is_invalid() {
        let dir = tempfile::tempdir().unwrap();
        let connection = create_table(dir.path()).await;
        let dataset = latest(&connection).await;
        let mut transaction = uncommitted_append(&dataset, 100, 2).await;
        transaction.transaction_properties = None;
        let encoded = STANDARD
            .encode(lance_table::format::pb::Transaction::from(&transaction).encode_to_vec());
        assert!(matches!(
            decode_transaction(&encoded),
            Err(CommitError::Invalid(m)) if m.contains(APPEND_ID_PROPERTY)
        ));
    }

    #[flow_like_types::tokio::test]
    async fn an_append_counts_the_rows_of_its_fragments() {
        let dir = tempfile::tempdir().unwrap();
        let connection = create_table(dir.path()).await;
        let dataset = latest(&connection).await;
        let transaction = uncommitted_append(&dataset, 100, 7).await;
        assert_eq!(appended_rows(&transaction), 7);
    }

    #[test]
    fn an_append_id_names_its_run() {
        assert_eq!(append_run_id("run-1/abc"), Some("run-1"));
        assert_eq!(append_run_id("run-1/abc/def"), Some("run-1"));
        assert_eq!(append_run_id("/abc"), None);
        assert_eq!(append_run_id("abc"), None);
    }

    #[test]
    fn append_ids_must_belong_to_the_run() {
        assert!(belongs_to_run("run-1/abc", "run-1"));
        assert!(!belongs_to_run("run-1/", "run-1"));
        assert!(!belongs_to_run("run-10/abc", "run-1"));
        assert!(!belongs_to_run("run-2/abc", "run-1"));
        assert!(!belongs_to_run("abc", "run-1"));
    }

    #[test]
    fn garbage_input_is_invalid() {
        assert!(matches!(
            decode_transaction("%%%"),
            Err(CommitError::Invalid(_))
        ));
        let bytes = STANDARD.encode(b"\xff\xff\xff");
        assert!(matches!(
            decode_transaction(&bytes),
            Err(CommitError::Invalid(_))
        ));
    }
}
