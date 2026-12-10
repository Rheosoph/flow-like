use super::*;
use crate::databases::vector::append_commit::AppendCommit;
use flow_like_types::json::json;
use std::sync::atomic::{AtomicUsize, Ordering};

struct TestDatabase(PathBuf);
impl Drop for TestDatabase {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    CommitLikeTheApi,
    CommitThenLoseTheAnswer,
    NotCommitted,
    Unsupported,
    QueueThenCommit,
    QueueAndDrop,
    QueueAndCommitLate,
}

struct FakeCommitter {
    mode: Mode,
    uri: String,
    calls: AtomicUsize,
    last: std::sync::Mutex<Option<AppendCommit>>,
    late: std::sync::Mutex<Option<flow_like_types::tokio::task::JoinHandle<lance::Result<u64>>>>,
}

impl FakeCommitter {
    fn new(mode: Mode, uri: String) -> Self {
        Self {
            mode,
            uri,
            calls: AtomicUsize::new(0),
            last: Default::default(),
            late: Default::default(),
        }
    }
}

/// Commits an append the way a committer does: keyed by its append id.
async fn commit_like_a_committer(uri: String, transaction: Vec<u8>) -> lance::Result<u64> {
    let decoded = lance_table::format::pb::Transaction::decode(transaction.as_slice()).unwrap();
    let transaction = lance_table::transaction::Transaction::try_from(decoded).unwrap();
    let dataset = Arc::new(lance::Dataset::open(&uri).await.unwrap());
    commit_append_keyed(dataset, transaction)
        .await
        .map(|committed| committed.version().version)
}

#[async_trait]
impl AppendCommitter for FakeCommitter {
    fn append_id(&self) -> String {
        format!("run-1/{}", flow_like_types::create_id())
    }

    async fn commit(&self, request: AppendCommit) -> CommitOutcome {
        self.calls.fetch_add(1, Ordering::SeqCst);
        *self.last.lock().unwrap() = Some(request.clone());
        let uri = self.uri.clone();
        match self.mode {
            Mode::NotCommitted => CommitOutcome::NotCommitted,
            Mode::Unsupported => CommitOutcome::Unsupported,
            Mode::QueueAndDrop => CommitOutcome::Queued,
            Mode::QueueThenCommit | Mode::QueueAndCommitLate => {
                let delay = if self.mode == Mode::QueueThenCommit {
                    std::time::Duration::from_millis(300)
                } else {
                    QUEUED_APPEND_DEADLINE + std::time::Duration::from_secs(1)
                };
                *self.late.lock().unwrap() = Some(flow_like_types::tokio::spawn(async move {
                    flow_like_types::tokio::time::sleep(delay).await;
                    commit_like_a_committer(uri, request.transaction).await
                }));
                CommitOutcome::Queued
            }
            Mode::CommitLikeTheApi | Mode::CommitThenLoseTheAnswer => {
                let version = commit_like_a_committer(uri, request.transaction)
                    .await
                    .unwrap();
                if self.mode == Mode::CommitThenLoseTheAnswer {
                    return CommitOutcome::NotCommitted;
                }
                CommitOutcome::Committed { version }
            }
        }
    }
}

struct Fixture {
    _database: TestDatabase,
    store: LanceDBVectorStore,
    committer: Arc<FakeCommitter>,
}

async fn fixture(mode: Mode, attach: bool) -> Fixture {
    let path = std::env::temp_dir().join(format!("append-commit-{}", flow_like_types::create_id()));
    std::fs::create_dir_all(&path).unwrap();
    let database = TestDatabase(path.clone());
    let mut store = LanceDBVectorStore::new(path.clone(), "orders".into())
        .await
        .unwrap();
    store
        .insert(vec![json!({"id": 1, "name": "seed"})])
        .await
        .unwrap();
    let uri = store.raw().await.unwrap().uri().await.unwrap();
    let committer = Arc::new(FakeCommitter::new(mode, uri));
    if attach {
        store = store.with_append_committer(committer.clone(), AppendScope::User);
    }
    Fixture {
        _database: database,
        store,
        committer,
    }
}

async fn version(store: &LanceDBVectorStore) -> u64 {
    store.raw().await.unwrap().version().await.unwrap()
}

async fn ids(store: &LanceDBVectorStore) -> Vec<u64> {
    let table = store.raw().await.unwrap();
    table.checkout_latest().await.unwrap();
    let batches = table
        .query()
        .execute()
        .await
        .unwrap()
        .try_collect::<Vec<_>>()
        .await
        .unwrap();
    let mut ids = Vec::new();
    for batch in batches {
        let column = batch.column_by_name("id").unwrap();
        let column =
            arrow_array::cast::AsArray::as_primitive::<arrow_array::types::UInt64Type>(column);
        ids.extend(column.iter().flatten());
    }
    ids.sort_unstable();
    ids
}

async fn insert_one(fixture: &mut Fixture) {
    fixture
        .store
        .insert(vec![json!({"id": 2, "name": "a"})])
        .await
        .unwrap();
}

#[tokio::test]
async fn committed_append_is_visible_and_adds_one_version() {
    let mut fixture = fixture(Mode::CommitLikeTheApi, true).await;
    let before = version(&fixture.store).await;
    fixture
        .store
        .insert(vec![
            json!({"id": 2, "name": "a"}),
            json!({"id": 3, "name": "b"}),
        ])
        .await
        .unwrap();
    assert_eq!(fixture.committer.calls.load(Ordering::SeqCst), 1);
    assert_eq!(version(&fixture.store).await, before + 1);
    assert_eq!(ids(&fixture.store).await, vec![1, 2, 3]);
    let request = fixture.committer.last.lock().unwrap().clone().unwrap();
    assert_eq!(request.scope, AppendScope::User);
    assert_eq!(request.branch, "main");
    assert_eq!(request.table, "orders");
    assert!(request.append_id.starts_with("run-1/"));
    let decoded =
        lance_table::format::pb::Transaction::decode(request.transaction.as_slice()).unwrap();
    assert_eq!(
        decoded.transaction_properties.get(APPEND_ID_PROPERTY),
        Some(&request.append_id)
    );
}

#[tokio::test]
async fn committed_record_batch_append_is_visible() {
    let mut fixture = fixture(Mode::CommitLikeTheApi, true).await;
    let schema = fixture.store.raw().await.unwrap().schema().await.unwrap();
    let batch = RecordBatch::try_new(
        schema.clone(),
        vec![
            Arc::new(arrow_array::UInt64Array::from(vec![7_u64])),
            Arc::new(arrow_array::LargeStringArray::from(vec!["x"])),
        ],
    )
    .unwrap();
    fixture.store.insert_record_batch(batch).await.unwrap();
    assert_eq!(fixture.committer.calls.load(Ordering::SeqCst), 1);
    assert_eq!(ids(&fixture.store).await, vec![1, 7]);
}

#[tokio::test]
async fn an_append_the_committer_did_not_commit_is_committed_by_the_store() {
    let mut fixture = fixture(Mode::NotCommitted, true).await;
    let before = version(&fixture.store).await;
    insert_one(&mut fixture).await;
    assert_eq!(fixture.committer.calls.load(Ordering::SeqCst), 1);
    assert_eq!(version(&fixture.store).await, before + 1);
    assert_eq!(ids(&fixture.store).await, vec![1, 2]);
}

#[tokio::test]
async fn a_lost_answer_after_the_commit_adds_the_rows_once() {
    let mut fixture = fixture(Mode::CommitThenLoseTheAnswer, true).await;
    let before = version(&fixture.store).await;
    insert_one(&mut fixture).await;
    assert_eq!(version(&fixture.store).await, before + 1);
    assert_eq!(ids(&fixture.store).await, vec![1, 2]);
}

#[tokio::test]
async fn a_queued_append_is_awaited_instead_of_committed_twice() {
    let mut fixture = fixture(Mode::QueueThenCommit, true).await;
    let before = version(&fixture.store).await;
    insert_one(&mut fixture).await;
    let late = fixture.committer.late.lock().unwrap().take().unwrap();
    assert_eq!(late.await.unwrap().unwrap(), before + 1);
    assert_eq!(version(&fixture.store).await, before + 1);
    assert_eq!(ids(&fixture.store).await, vec![1, 2]);
}

#[tokio::test]
async fn a_dropped_queued_append_is_committed_by_the_store() {
    let mut fixture = fixture(Mode::QueueAndDrop, true).await;
    let before = version(&fixture.store).await;
    insert_one(&mut fixture).await;
    assert_eq!(version(&fixture.store).await, before + 1);
    assert_eq!(ids(&fixture.store).await, vec![1, 2]);
}

#[tokio::test]
async fn a_committer_that_commits_after_the_store_adds_nothing() {
    let mut fixture = fixture(Mode::QueueAndCommitLate, true).await;
    let before = version(&fixture.store).await;
    insert_one(&mut fixture).await;
    assert_eq!(version(&fixture.store).await, before + 1);
    let late = fixture.committer.late.lock().unwrap().take().unwrap();
    let error = late.await.unwrap().unwrap_err();
    assert_eq!(error.append_already_committed_version(), Some(before + 1));
    assert_eq!(version(&fixture.store).await, before + 1);
    assert_eq!(ids(&fixture.store).await, vec![1, 2]);
}

#[tokio::test]
async fn unsupported_commits_directly_and_stops_asking() {
    let mut fixture = fixture(Mode::Unsupported, true).await;
    fixture
        .store
        .insert(vec![json!({"id": 2, "name": "a"})])
        .await
        .unwrap();
    fixture
        .store
        .insert(vec![json!({"id": 3, "name": "b"})])
        .await
        .unwrap();
    assert_eq!(fixture.committer.calls.load(Ordering::SeqCst), 1);
    assert_eq!(ids(&fixture.store).await, vec![1, 2, 3]);
}

#[tokio::test]
async fn store_without_committer_appends_as_before() {
    let mut fixture = fixture(Mode::CommitLikeTheApi, false).await;
    insert_one(&mut fixture).await;
    assert_eq!(fixture.committer.calls.load(Ordering::SeqCst), 0);
    assert_eq!(ids(&fixture.store).await, vec![1, 2]);
}

#[tokio::test]
async fn missing_table_is_created_without_the_committer() {
    let path = std::env::temp_dir().join(format!("append-commit-{}", flow_like_types::create_id()));
    std::fs::create_dir_all(&path).unwrap();
    let _database = TestDatabase(path.clone());
    let committer = Arc::new(FakeCommitter::new(Mode::CommitLikeTheApi, String::new()));
    let mut store = LanceDBVectorStore::new(path, "fresh".into())
        .await
        .unwrap()
        .with_append_committer(committer.clone(), AppendScope::App);
    store
        .insert(vec![json!({"id": 1, "name": "seed"})])
        .await
        .unwrap();
    assert_eq!(committer.calls.load(Ordering::SeqCst), 0);
    assert_eq!(ids(&store).await, vec![1]);
}

/// Guards the batch property name the fork writes, which `records_append` reads.
#[tokio::test]
async fn a_batch_commit_records_every_append_id() {
    let fixture = fixture(Mode::NotCommitted, false).await;
    let dataset = Arc::new(lance::Dataset::open(&fixture.committer.uri).await.unwrap());
    let schema = fixture.store.raw().await.unwrap().schema().await.unwrap();
    let mut staged = Vec::new();
    for (id, append_id) in [(5_u64, "run-1/a"), (6, "run-2/b")] {
        let batch = RecordBatch::try_new(
            schema.clone(),
            vec![
                Arc::new(arrow_array::UInt64Array::from(vec![id])),
                Arc::new(arrow_array::LargeStringArray::from(vec!["x"])),
            ],
        )
        .unwrap();
        let params = lance::dataset::WriteParams {
            mode: lance::dataset::WriteMode::Append,
            transaction_properties: Some(Arc::new(HashMap::from([(
                APPEND_ID_PROPERTY.to_string(),
                append_id.to_string(),
            )]))),
            ..Default::default()
        };
        staged.push(
            lance::dataset::InsertBuilder::new(dataset.clone())
                .with_params(&params)
                .execute_uncommitted(vec![batch])
                .await
                .unwrap(),
        );
    }
    let committed = lance::dataset::CommitBuilder::new(dataset.clone())
        .with_append_idempotency_property(APPEND_ID_PROPERTY)
        .execute_batch(staged)
        .await
        .unwrap();
    let version = committed.dataset.version().version;
    for append_id in ["run-1/a", "run-2/b"] {
        let (found, latest) = find_committed_append(&dataset, dataset.version().version, append_id)
            .await
            .unwrap();
        assert_eq!((found, latest), (Some(version), version), "{append_id}");
    }
    let (missing, _) = find_committed_append(&dataset, dataset.version().version, "run-3/c")
        .await
        .unwrap();
    assert_eq!(missing, None);
}
