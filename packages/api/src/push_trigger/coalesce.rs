//! At most one queued or running push run per Event, and exactly one follow-up run for the
//! changes that arrive while it runs.
//!
//! The platform cache only offers `try_insert` (atomic create-if-absent), `get`, `set` and
//! `delete`, so the steps are ordered to lose no change: a change either takes the free slot,
//! or leaves a pending mark that the run's end reads, or finds the slot freed after its mark and
//! takes it itself. Races can only add a redundant run.

use std::time::Duration;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::cache::{CacheStoreError, PlatformCache, Reservation};

/// Longest a push run holds its Event: the cloud runtime limit (15 min) plus queue and setup.
pub(crate) const RUN_TTL: Duration = Duration::from_secs(30 * 60);
/// Push runs one Event may start per UTC hour before the loop breaker stops it.
pub(crate) const MAX_RUNS_PER_HOUR: u32 = 120;
const HOUR_MS: i64 = 60 * 60 * 1000;
const COUNT_SLACK: Duration = Duration::from_secs(5 * 60);
const NAMESPACE: &str = "push-trigger";

/// Coordination state shared by every replica.
#[async_trait]
pub(crate) trait SlotStore: Send + Sync {
    fn now_ms(&self) -> i64;
    async fn get(&self, key: &str) -> Result<Option<Value>, CacheStoreError>;
    async fn set(&self, key: &str, value: Value, ttl: Duration) -> Result<(), CacheStoreError>;
    /// `None` when this call created the entry, else the live entry's value.
    async fn try_insert(
        &self,
        key: &str,
        value: Value,
        ttl: Duration,
    ) -> Result<Option<Value>, CacheStoreError>;
    async fn delete(&self, key: &str) -> Result<bool, CacheStoreError>;
}

#[async_trait]
impl SlotStore for PlatformCache {
    fn now_ms(&self) -> i64 {
        chrono::Utc::now().timestamp_millis()
    }

    async fn get(&self, key: &str) -> Result<Option<Value>, CacheStoreError> {
        PlatformCache::get(self, NAMESPACE, key).await
    }

    async fn set(&self, key: &str, value: Value, ttl: Duration) -> Result<(), CacheStoreError> {
        PlatformCache::set(self, NAMESPACE, key, &value, ttl).await
    }

    async fn try_insert(
        &self,
        key: &str,
        value: Value,
        ttl: Duration,
    ) -> Result<Option<Value>, CacheStoreError> {
        match PlatformCache::try_insert(self, NAMESPACE, key, &value, ttl).await? {
            Reservation::Acquired => Ok(None),
            Reservation::Held(held) => Ok(Some(held)),
        }
    }

    async fn delete(&self, key: &str) -> Result<bool, CacheStoreError> {
        PlatformCache::delete(self, NAMESPACE, key).await
    }
}

/// Files one run lists at most, and the bytes their paths may take; later files only set
/// `truncated`.
pub(crate) const MAX_FILES_PER_RUN: usize = 500;
const MAX_FILE_PATH_BYTES_PER_RUN: usize = 64 * 1024;

/// A file added to a watched folder, by its path below the storage root.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct AddedFile {
    pub path: String,
    pub size: u64,
}

/// What changed in something an Event watches that no run has seen yet.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum Change {
    /// Rows added to a watched table.
    Rows {
        table: String,
        rows: u64,
        #[serde(default)]
        version: Option<u64>,
    },
    /// Files added to a watched folder, oldest first.
    Files {
        folder: String,
        files: Vec<AddedFile>,
        #[serde(default)]
        truncated: bool,
    },
}

/// Adds `added` to `listed` within the per-run limits. A file listed already keeps its place.
fn add_files(listed: &mut Vec<AddedFile>, truncated: &mut bool, added: Vec<AddedFile>) {
    let mut bytes: usize = listed.iter().map(|file| file.path.len()).sum();
    for file in added {
        if let Some(seen) = listed.iter_mut().find(|seen| seen.path == file.path) {
            seen.size = file.size;
        } else if listed.len() >= MAX_FILES_PER_RUN
            || bytes + file.path.len() > MAX_FILE_PATH_BYTES_PER_RUN
        {
            *truncated = true;
        } else {
            bytes += file.path.len();
            listed.push(file);
        }
    }
}

impl Change {
    pub(crate) fn files(folder: String, added: Vec<AddedFile>) -> Change {
        let (mut files, mut truncated) = (Vec::new(), false);
        add_files(&mut files, &mut truncated, added);
        Change::Files {
            folder,
            files,
            truncated,
        }
    }

    fn version(&self) -> Option<u64> {
        match self {
            Change::Rows { version, .. } => *version,
            Change::Files { .. } => None,
        }
    }

    fn merge(self, newer: Change) -> Change {
        match (self, newer) {
            (
                Change::Rows { rows, version, .. },
                Change::Rows {
                    table,
                    rows: newer_rows,
                    version: newer_version,
                },
            ) => Change::Rows {
                table,
                rows: rows.saturating_add(newer_rows),
                version: version.max(newer_version),
            },
            (
                Change::Files {
                    mut files,
                    mut truncated,
                    ..
                },
                Change::Files {
                    folder,
                    files: added,
                    truncated: newer_truncated,
                },
            ) => {
                truncated |= newer_truncated;
                add_files(&mut files, &mut truncated, added);
                Change::Files {
                    folder,
                    files,
                    truncated,
                }
            }
            (_, newer) => newer,
        }
    }

    /// The Event type and sink type of the trigger that reports this change.
    pub(crate) fn sink_type(&self) -> &'static str {
        match self {
            Change::Rows { .. } => super::TABLE_ROWS_ADDED,
            Change::Files { .. } => super::FILES_ADDED,
        }
    }

    /// The payload of the run that handles this change.
    pub(crate) fn payload(&self) -> Value {
        match self {
            Change::Rows {
                table,
                rows,
                version,
            } => serde_json::json!({ "table": table, "rows": rows, "version": version }),
            Change::Files {
                folder,
                files,
                truncated,
            } => serde_json::json!({ "folder": folder, "files": files, "truncated": truncated }),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
enum Slot {
    Running {
        run_id: String,
        /// The run starts after this table version was committed, so it sees every change up
        /// to it: appends grouped into one version signal once, not once per append.
        #[serde(default)]
        covers: Option<u64>,
    },
    Paused,
}

impl Slot {
    fn running(run_id: &str, covers: Option<u64>) -> Value {
        serde_json::to_value(Slot::Running {
            run_id: run_id.to_owned(),
            covers,
        })
        .unwrap_or(Value::Null)
    }

    /// An unreadable slot (written by another version) counts as a running one.
    fn read(value: Value) -> Slot {
        serde_json::from_value(value).unwrap_or(Slot::Running {
            run_id: String::new(),
            covers: None,
        })
    }
}

fn covered(covers: Option<u64>, change: &Change) -> bool {
    matches!((covers, change.version()), (Some(covers), Some(version)) if version <= covers)
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Outcome {
    /// Dispatch this run now; when it does not start, call [`Coalescer::release`].
    Start {
        run_id: String,
        change: Change,
    },
    /// A run of the Event is queued or running and will get one follow-up run.
    Pending,
    /// The loop breaker stopped the Event until `until_ms`. `tripped` only on the call that
    /// stopped it, which sends the notice.
    Paused {
        tripped: bool,
        until_ms: i64,
    },
    Idle,
}

pub(crate) struct Coalescer<'a> {
    store: &'a dyn SlotStore,
}

fn slot_key(event_id: &str) -> String {
    format!("slot:{event_id}")
}

fn pending_key(event_id: &str) -> String {
    format!("pending:{event_id}")
}

fn count_key(event_id: &str, hour: i64) -> String {
    format!("count:{event_id}:{hour}")
}

fn hour_end(now_ms: i64) -> i64 {
    (now_ms.div_euclid(HOUR_MS) + 1) * HOUR_MS
}

fn until(end_ms: i64, now_ms: i64) -> Duration {
    Duration::from_millis(end_ms.saturating_sub(now_ms).max(1) as u64)
}

impl<'a> Coalescer<'a> {
    pub(crate) fn new(store: &'a dyn SlotStore) -> Self {
        Self { store }
    }

    /// Something `event_id` watches changed. `new_run_id` is used if a run starts.
    pub(crate) async fn changed(
        &self,
        event_id: &str,
        change: Change,
        new_run_id: String,
    ) -> Result<Outcome, CacheStoreError> {
        let slot = slot_key(event_id);
        let claim = Slot::running(&new_run_id, change.version());
        match self
            .store
            .try_insert(&slot, claim.clone(), RUN_TTL)
            .await?
            .map(Slot::read)
        {
            None => self.start(event_id, new_run_id, change).await,
            Some(Slot::Paused) => Ok(Outcome::Paused {
                tripped: false,
                until_ms: hour_end(self.store.now_ms()),
            }),
            Some(Slot::Running { covers, .. }) if covered(covers, &change) => Ok(Outcome::Pending),
            Some(Slot::Running { .. }) => {
                self.mark(event_id, change.clone()).await?;
                if self.store.get(&slot).await?.is_some()
                    || self
                        .store
                        .try_insert(&slot, claim, RUN_TTL)
                        .await?
                        .is_some()
                {
                    return Ok(Outcome::Pending);
                }
                let pending = self.take_pending(event_id).await?.unwrap_or(change);
                self.start(event_id, new_run_id, pending).await
            }
        }
    }

    /// The push run `run_id` of `event_id` ended. Starts the follow-up run when changes
    /// arrived while it ran.
    pub(crate) async fn ended(
        &self,
        event_id: &str,
        run_id: &str,
        next_run_id: String,
    ) -> Result<Outcome, CacheStoreError> {
        let slot = slot_key(event_id);
        if !self.holds(&slot, run_id).await? {
            return Ok(Outcome::Idle);
        }
        self.store.delete(&slot).await?;
        let Some(pending) = self.read_pending(event_id).await? else {
            return Ok(Outcome::Idle);
        };
        if self
            .store
            .try_insert(
                &slot,
                Slot::running(&next_run_id, pending.version()),
                RUN_TTL,
            )
            .await?
            .is_some()
        {
            return Ok(Outcome::Idle);
        }
        self.store.delete(&pending_key(event_id)).await?;
        self.start(event_id, next_run_id, pending).await
    }

    /// Frees the Event after `run_id` did not start, so the next change tries again.
    pub(crate) async fn release(
        &self,
        event_id: &str,
        run_id: &str,
    ) -> Result<(), CacheStoreError> {
        let slot = slot_key(event_id);
        if self.holds(&slot, run_id).await? {
            self.store.delete(&slot).await?;
        }
        Ok(())
    }

    async fn holds(&self, slot: &str, run_id: &str) -> Result<bool, CacheStoreError> {
        Ok(matches!(
            self.store.get(slot).await?.map(Slot::read),
            Some(Slot::Running { run_id: held, .. }) if held == run_id
        ))
    }

    /// Counts the run against the hour, or stops the Event for the rest of the hour. Only the
    /// slot holder gets here, so the count is not raced.
    async fn start(
        &self,
        event_id: &str,
        run_id: String,
        change: Change,
    ) -> Result<Outcome, CacheStoreError> {
        let now = self.store.now_ms();
        let end = hour_end(now);
        let counter = count_key(event_id, now.div_euclid(HOUR_MS));
        let started = self
            .store
            .get(&counter)
            .await?
            .and_then(|value| value.as_u64())
            .unwrap_or(0);
        if started >= u64::from(MAX_RUNS_PER_HOUR) {
            let paused = serde_json::to_value(Slot::Paused).unwrap_or(Value::Null);
            self.store
                .set(&slot_key(event_id), paused, until(end, now))
                .await?;
            self.store.delete(&pending_key(event_id)).await?;
            return Ok(Outcome::Paused {
                tripped: true,
                until_ms: end,
            });
        }
        self.store
            .set(
                &counter,
                Value::from(started + 1),
                until(end, now) + COUNT_SLACK,
            )
            .await?;
        Ok(Outcome::Start { run_id, change })
    }

    async fn mark(&self, event_id: &str, change: Change) -> Result<(), CacheStoreError> {
        let key = pending_key(event_id);
        let value = serde_json::to_value(&change).unwrap_or(Value::Null);
        let Some(held) = self.store.try_insert(&key, value, RUN_TTL).await? else {
            return Ok(());
        };
        let merged = match serde_json::from_value::<Change>(held) {
            Ok(earlier) => earlier.merge(change),
            Err(_) => change,
        };
        let merged = serde_json::to_value(&merged).unwrap_or(Value::Null);
        self.store.set(&key, merged, RUN_TTL).await
    }

    async fn read_pending(&self, event_id: &str) -> Result<Option<Change>, CacheStoreError> {
        Ok(self
            .store
            .get(&pending_key(event_id))
            .await?
            .and_then(|value| serde_json::from_value(value).ok()))
    }

    async fn take_pending(&self, event_id: &str) -> Result<Option<Change>, CacheStoreError> {
        let pending = self.read_pending(event_id).await?;
        if pending.is_some() {
            self.store.delete(&pending_key(event_id)).await?;
        }
        Ok(pending)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::sync::Mutex;

    /// Starts at a fixed hour boundary plus one minute, so hour tests know where they are.
    pub(crate) struct MemorySlots {
        now_ms: Mutex<i64>,
        entries: Mutex<HashMap<String, (Value, i64)>>,
        /// The next `try_insert` that finds this key held frees it right after, as a run end
        /// on another replica would.
        freed_after_claim: Mutex<Option<String>>,
    }

    impl Default for MemorySlots {
        fn default() -> Self {
            Self {
                now_ms: Mutex::new(1_798_000_000_000 / HOUR_MS * HOUR_MS + 60_000),
                entries: Mutex::default(),
                freed_after_claim: Mutex::default(),
            }
        }
    }

    impl MemorySlots {
        pub(crate) fn advance(&self, by: Duration) {
            *self.now_ms.lock().unwrap() += by.as_millis() as i64;
        }

        fn live(&self, key: &str) -> Option<Value> {
            let now = self.now_ms();
            self.entries
                .lock()
                .unwrap()
                .get(key)
                .filter(|(_, expires)| *expires > now)
                .map(|(value, _)| value.clone())
        }

        fn has(&self, key: &str) -> bool {
            self.live(key).is_some()
        }
    }

    #[async_trait]
    impl SlotStore for MemorySlots {
        fn now_ms(&self) -> i64 {
            *self.now_ms.lock().unwrap()
        }

        async fn get(&self, key: &str) -> Result<Option<Value>, CacheStoreError> {
            Ok(self.live(key))
        }

        async fn set(&self, key: &str, value: Value, ttl: Duration) -> Result<(), CacheStoreError> {
            let expires = self.now_ms() + ttl.as_millis() as i64;
            self.entries
                .lock()
                .unwrap()
                .insert(key.to_owned(), (value, expires));
            Ok(())
        }

        async fn try_insert(
            &self,
            key: &str,
            value: Value,
            ttl: Duration,
        ) -> Result<Option<Value>, CacheStoreError> {
            if let Some(held) = self.live(key) {
                let mut race = self.freed_after_claim.lock().unwrap();
                if race.as_deref() == Some(key) {
                    *race = None;
                    self.entries.lock().unwrap().remove(key);
                }
                return Ok(Some(held));
            }
            self.set(key, value, ttl).await?;
            Ok(None)
        }

        async fn delete(&self, key: &str) -> Result<bool, CacheStoreError> {
            Ok(self.entries.lock().unwrap().remove(key).is_some())
        }
    }

    fn change(rows: u64, version: u64) -> Change {
        Change::Rows {
            table: "outbox".into(),
            rows,
            version: Some(version),
        }
    }

    fn file(path: &str, size: u64) -> AddedFile {
        AddedFile {
            path: path.into(),
            size,
        }
    }

    fn listed(change: &Change) -> (Vec<&str>, bool) {
        match change {
            Change::Files {
                files, truncated, ..
            } => (
                files.iter().map(|file| file.path.as_str()).collect(),
                *truncated,
            ),
            other => panic!("expected files, got {other:?}"),
        }
    }

    fn started(outcome: Outcome) -> (String, Change) {
        match outcome {
            Outcome::Start { run_id, change } => (run_id, change),
            other => panic!("expected a start, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn idle_running_pending_follow_up_idle() {
        let store = MemorySlots::default();
        let coalescer = Coalescer::new(&store);

        let (run, first) = started(
            coalescer
                .changed("e", change(2, 5), "r1".into())
                .await
                .unwrap(),
        );
        assert_eq!((run.as_str(), first), ("r1", change(2, 5)));

        for (rows, version) in [(3, 6), (4, 7)] {
            assert_eq!(
                coalescer
                    .changed("e", change(rows, version), "unused".into())
                    .await
                    .unwrap(),
                Outcome::Pending
            );
        }

        let (follow_up, caught_up) =
            started(coalescer.ended("e", "r1", "r2".into()).await.unwrap());
        assert_eq!(follow_up, "r2");
        assert_eq!(caught_up, change(7, 7));
        assert!(!store.has(&pending_key("e")));

        assert_eq!(
            coalescer.ended("e", "r2", "r3".into()).await.unwrap(),
            Outcome::Idle
        );
        assert!(!store.has(&slot_key("e")));
        let (next, _) = started(
            coalescer
                .changed("e", change(1, 8), "r4".into())
                .await
                .unwrap(),
        );
        assert_eq!(next, "r4");
    }

    #[tokio::test]
    async fn appends_in_the_version_a_run_starts_after_need_no_follow_up() {
        let store = MemorySlots::default();
        let coalescer = Coalescer::new(&store);
        started(
            coalescer
                .changed("e", change(2, 5), "r1".into())
                .await
                .unwrap(),
        );
        for version in [5, 4] {
            assert_eq!(
                coalescer
                    .changed("e", change(1, version), "x".into())
                    .await
                    .unwrap(),
                Outcome::Pending
            );
        }
        assert!(!store.has(&pending_key("e")));
        assert_eq!(
            coalescer.ended("e", "r1", "r2".into()).await.unwrap(),
            Outcome::Idle
        );

        started(
            coalescer
                .changed("e", change(1, 6), "r3".into())
                .await
                .unwrap(),
        );
        let unversioned = Change::Rows {
            table: "outbox".into(),
            rows: 1,
            version: None,
        };
        coalescer
            .changed("e", unversioned, "x".into())
            .await
            .unwrap();
        assert!(
            store.has(&pending_key("e")),
            "a change without a version is never covered"
        );
    }

    #[tokio::test]
    async fn only_the_slot_holder_ends_it() {
        let store = MemorySlots::default();
        let coalescer = Coalescer::new(&store);
        started(
            coalescer
                .changed("e", change(1, 1), "r1".into())
                .await
                .unwrap(),
        );
        coalescer
            .changed("e", change(1, 2), "x".into())
            .await
            .unwrap();

        assert_eq!(
            coalescer.ended("e", "stale", "r2".into()).await.unwrap(),
            Outcome::Idle
        );
        assert!(store.has(&slot_key("e")) && store.has(&pending_key("e")));
        started(coalescer.ended("e", "r1", "r2".into()).await.unwrap());
        assert_eq!(
            coalescer.ended("e", "r1", "r3".into()).await.unwrap(),
            Outcome::Idle,
            "a retried end of the same run starts nothing"
        );
    }

    #[tokio::test]
    async fn events_coalesce_independently() {
        let store = MemorySlots::default();
        let coalescer = Coalescer::new(&store);
        started(
            coalescer
                .changed("a", change(1, 1), "a1".into())
                .await
                .unwrap(),
        );
        started(
            coalescer
                .changed("b", change(1, 1), "b1".into())
                .await
                .unwrap(),
        );
        assert_eq!(
            coalescer.ended("b", "b1", "b2".into()).await.unwrap(),
            Outcome::Idle
        );
        assert_eq!(
            coalescer
                .changed("a", change(1, 2), "x".into())
                .await
                .unwrap(),
            Outcome::Pending
        );
    }

    #[tokio::test]
    async fn a_lost_run_frees_its_event_after_the_ttl() {
        let store = MemorySlots::default();
        let coalescer = Coalescer::new(&store);
        started(
            coalescer
                .changed("e", change(1, 1), "r1".into())
                .await
                .unwrap(),
        );
        store.advance(RUN_TTL - Duration::from_secs(1));
        assert_eq!(
            coalescer
                .changed("e", change(1, 2), "x".into())
                .await
                .unwrap(),
            Outcome::Pending
        );
        store.advance(Duration::from_secs(2));
        let (run, _) = started(
            coalescer
                .changed("e", change(1, 3), "r2".into())
                .await
                .unwrap(),
        );
        assert_eq!(run, "r2");
        assert_eq!(
            coalescer.ended("e", "r1", "r3".into()).await.unwrap(),
            Outcome::Idle,
            "the expired run must not end its successor"
        );
        assert!(store.has(&slot_key("e")));
    }

    #[tokio::test]
    async fn a_change_racing_the_end_takes_the_freed_slot() {
        let store = MemorySlots::default();
        let coalescer = Coalescer::new(&store);
        started(
            coalescer
                .changed("e", change(1, 1), "r1".into())
                .await
                .unwrap(),
        );
        // The run ends after the change found its slot held and before the change's mark, so
        // the end saw nothing pending.
        *store.freed_after_claim.lock().unwrap() = Some(slot_key("e"));
        let (run, caught_up) = started(
            coalescer
                .changed("e", change(5, 2), "r2".into())
                .await
                .unwrap(),
        );
        assert_eq!((run.as_str(), caught_up), ("r2", change(5, 2)));
        assert!(!store.has(&pending_key("e")));
        assert_eq!(
            coalescer.ended("e", "r2", "r3".into()).await.unwrap(),
            Outcome::Idle
        );
    }

    #[tokio::test]
    async fn a_failed_dispatch_frees_the_event() {
        let store = MemorySlots::default();
        let coalescer = Coalescer::new(&store);
        started(
            coalescer
                .changed("e", change(1, 1), "r1".into())
                .await
                .unwrap(),
        );
        coalescer.release("e", "other").await.unwrap();
        assert!(store.has(&slot_key("e")));
        coalescer.release("e", "r1").await.unwrap();
        started(
            coalescer
                .changed("e", change(1, 2), "r2".into())
                .await
                .unwrap(),
        );
    }

    #[tokio::test]
    async fn the_loop_breaker_stops_an_event_for_the_rest_of_the_hour() {
        let store = MemorySlots::default();
        let coalescer = Coalescer::new(&store);
        for n in 0..MAX_RUNS_PER_HOUR {
            let run = format!("r{n}");
            started(
                coalescer
                    .changed("e", change(1, 1), run.clone())
                    .await
                    .unwrap(),
            );
            assert_eq!(
                coalescer.ended("e", &run, "unused".into()).await.unwrap(),
                Outcome::Idle
            );
        }
        let end = hour_end(store.now_ms());
        assert_eq!(
            coalescer
                .changed("e", change(1, 1), "over".into())
                .await
                .unwrap(),
            Outcome::Paused {
                tripped: true,
                until_ms: end
            }
        );
        assert_eq!(
            coalescer
                .changed("e", change(1, 1), "again".into())
                .await
                .unwrap(),
            Outcome::Paused {
                tripped: false,
                until_ms: end
            },
            "only the call that stops the event sends the notice"
        );
        assert!(!store.has(&pending_key("e")));
        started(
            coalescer
                .changed("other", change(1, 1), "o1".into())
                .await
                .unwrap(),
        );

        store.advance(Duration::from_millis((end - store.now_ms()) as u64));
        let (run, _) = started(
            coalescer
                .changed("e", change(1, 1), "next".into())
                .await
                .unwrap(),
        );
        assert_eq!(run, "next");
    }

    #[tokio::test]
    async fn a_follow_up_counts_and_can_trip_the_breaker() {
        let store = MemorySlots::default();
        let coalescer = Coalescer::new(&store);
        for n in 0..MAX_RUNS_PER_HOUR - 1 {
            let run = format!("r{n}");
            started(
                coalescer
                    .changed("e", change(1, 1), run.clone())
                    .await
                    .unwrap(),
            );
            coalescer.ended("e", &run, "unused".into()).await.unwrap();
        }
        started(
            coalescer
                .changed("e", change(1, 1), "last".into())
                .await
                .unwrap(),
        );
        coalescer
            .changed("e", change(1, 2), "x".into())
            .await
            .unwrap();
        assert!(matches!(
            coalescer.ended("e", "last", "follow".into()).await.unwrap(),
            Outcome::Paused { tripped: true, .. }
        ));
    }

    #[tokio::test]
    async fn files_added_during_a_run_accumulate_into_the_follow_up() {
        let store = MemorySlots::default();
        let coalescer = Coalescer::new(&store);
        let (_, first) = started(
            coalescer
                .changed(
                    "e",
                    Change::files("inbox".into(), vec![file("inbox/a.pdf", 1)]),
                    "r1".into(),
                )
                .await
                .unwrap(),
        );
        assert_eq!(listed(&first), (vec!["inbox/a.pdf"], false));
        for added in [
            vec![file("inbox/b.pdf", 2), file("inbox/c.pdf", 3)],
            vec![file("inbox/b.pdf", 5), file("inbox/d.pdf", 4)],
        ] {
            assert_eq!(
                coalescer
                    .changed("e", Change::files("inbox".into(), added), "x".into())
                    .await
                    .unwrap(),
                Outcome::Pending,
                "files never count as covered by the running run"
            );
        }
        let (_, follow_up) = started(coalescer.ended("e", "r1", "r2".into()).await.unwrap());
        assert_eq!(
            listed(&follow_up),
            (vec!["inbox/b.pdf", "inbox/c.pdf", "inbox/d.pdf"], false)
        );
        let Change::Files { files, .. } = &follow_up else {
            unreachable!()
        };
        assert_eq!(files[0].size, 5, "a file added again keeps its newest size");
        assert_eq!(
            follow_up.payload(),
            serde_json::json!({
                "folder": "inbox",
                "files": [
                    {"path": "inbox/b.pdf", "size": 5},
                    {"path": "inbox/c.pdf", "size": 3},
                    {"path": "inbox/d.pdf", "size": 4}
                ],
                "truncated": false
            })
        );
        assert_eq!(follow_up.sink_type(), super::super::FILES_ADDED);
    }

    #[test]
    fn a_run_lists_a_bounded_number_of_files() {
        let many = (0..MAX_FILES_PER_RUN + 3)
            .map(|n| file(&format!("in/{n}.txt"), 1))
            .collect();
        let bounded = Change::files("in".into(), many);
        let (files, truncated) = listed(&bounded);
        assert_eq!((files.len(), truncated), (MAX_FILES_PER_RUN, true));
        assert_eq!(files[0], "in/0.txt");

        let long = "x".repeat(MAX_FILE_PATH_BYTES_PER_RUN / 2);
        let first = Change::files("in".into(), vec![file(&format!("a{long}"), 1)]);
        let merged = first.merge(Change::files(
            "in".into(),
            vec![file(&format!("b{long}"), 1), file("c.txt", 1)],
        ));
        assert_eq!(listed(&merged).0.len(), 2);
        assert!(listed(&merged).1, "the path budget truncates too");

        let rows = change(1, 1).merge(Change::files("in".into(), vec![file("in/a", 1)]));
        assert!(
            matches!(rows, Change::Files { .. }),
            "an Event whose type changed keeps the newest change"
        );
        assert_eq!(
            change(2, 3).payload(),
            serde_json::json!({"table": "outbox", "rows": 2, "version": 3})
        );
    }

    #[test]
    fn hours_end_on_the_boundary() {
        assert_eq!(hour_end(0), HOUR_MS);
        assert_eq!(hour_end(HOUR_MS - 1), HOUR_MS);
        assert_eq!(hour_end(HOUR_MS), 2 * HOUR_MS);
    }
}
