//! What a turn already read: results of reads that ran early but were not used (the provider
//! revised or never finished the call, or the round was asked again), and what the turn's
//! prefetch read. A later identical call of the same turn takes one instead of running again. A
//! result serves one call, ages out, and is dropped once a round may change anything.

use super::super::run_recovery::Speculation;
use super::early_dispatch::{EarlyRunner, runs_early};
use super::*;
use futures::future::{BoxFuture, FutureExt, Shared};
use std::collections::BTreeMap;

pub(super) const MAX_PREFETCH_CALLS: usize = 3;
pub(super) const PREFETCH_TIMEOUT: Duration = Duration::from_secs(5);
pub(super) const MAX_PREFETCH_BYTES: usize = 128 * 1024;
const MAX_RESULT_AGE: Duration = Duration::from_secs(60);

/// A read's output, or the read still producing it; `None` when it produced nothing usable.
pub(super) type CachedResult = Shared<BoxFuture<'static, Option<String>>>;

/// A read of the turn that no call of the model has used yet.
#[derive(Clone)]
pub(super) struct CachedRead {
    pub(super) result: CachedResult,
    /// Kept by the call that uses the result.
    pub(super) speculation: Speculation,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) struct CallKey {
    name: String,
    arguments: blake3::Hash,
}

impl CallKey {
    pub(super) fn of(name: &str, arguments: &Value) -> Self {
        Self {
            name: name.to_string(),
            arguments: blake3::hash(canonical(arguments).to_string().as_bytes()),
        }
    }
}

/// `value` with the keys of every object sorted, so key order never tells two calls apart.
fn canonical(value: &Value) -> Value {
    match value {
        Value::Object(fields) => Value::Object(
            fields
                .iter()
                .map(|(key, field)| (key.clone(), canonical(field)))
                .collect::<BTreeMap<_, _>>()
                .into_iter()
                .collect(),
        ),
        Value::Array(items) => Value::Array(items.iter().map(canonical).collect()),
        other => other.clone(),
    }
}

struct Entry {
    read: CachedRead,
    web_content: bool,
    stored: Instant,
}

#[derive(Default)]
pub(super) struct ResultCache {
    entries: HashMap<CallKey, Entry>,
    /// Predicted reads no call has used yet, and how many reads were predicted and used.
    predicted: HashSet<CallKey>,
    predicted_total: usize,
    predicted_used: usize,
    /// Reads the host's first-request prefetch started, and how many a call used.
    prefetched: HashSet<CallKey>,
    prefetch_started: usize,
    prefetch_used: usize,
    /// Whose acceptance the predictions count towards when the turn ends.
    bot_id: Option<String>,
}

/// A read started from a prediction, for [`ResultCache::stage`].
pub(super) struct Staged {
    pub(super) key: CallKey,
    pub(super) read: CachedRead,
}

/// Starts the read of `name` with `arguments` as a result of its own that never reaches the
/// model or the trail on its own, bounded by [`PREFETCH_TIMEOUT`] and [`MAX_PREFETCH_BYTES`].
pub(super) fn start_read(
    runner: &EarlyRunner,
    id: String,
    name: String,
    arguments: Value,
    web_content: bool,
) -> CachedRead {
    let scope = CallScope {
        id,
        round_web_content: web_content,
        held_replay: false,
    };
    let speculation = Speculation::default();
    let read = tokio::time::timeout(
        PREFETCH_TIMEOUT,
        runner.run(scope, name, arguments, speculation.clone()),
    );
    let result = async move {
        read.await.ok().flatten().filter(|output| {
            output.len() <= MAX_PREFETCH_BYTES
                && super::super::run_recovery::gate_waiting_code(output).is_none()
        })
    }
    .boxed()
    .shared();
    CachedRead {
        result,
        speculation,
    }
}

impl Drop for ResultCache {
    fn drop(&mut self) {
        if let Some(bot_id) = &self.bot_id {
            super::next_read::record(
                bot_id,
                self.predicted_used,
                self.predicted_total - self.predicted_used,
            );
        }
    }
}

impl ResultCache {
    fn insert(&mut self, key: CallKey, read: CachedRead, web_content: bool) {
        self.entries.insert(
            key,
            Entry {
                read,
                web_content,
                stored: Instant::now(),
            },
        );
    }

    /// The output of a read that ran while web content was or was not in the model's context.
    pub(super) fn insert_output(
        &mut self,
        key: CallKey,
        output: String,
        speculation: Speculation,
        web_content: bool,
    ) {
        self.insert(
            key,
            CachedRead {
                result: futures::future::ready(Some(output)).boxed().shared(),
                speculation,
            },
            web_content,
        );
    }

    /// The read for an identical call whose round has the same web-content mark, once.
    pub(super) fn take(&mut self, key: &CallKey, web_content: bool) -> Option<CachedRead> {
        let entry = self.entries.remove(key)?;
        let fresh = entry.web_content == web_content && entry.stored.elapsed() < MAX_RESULT_AGE;
        if fresh && self.predicted.remove(key) {
            self.predicted_used += 1;
        }
        if fresh && self.prefetched.remove(key) {
            self.prefetch_used += 1;
        }
        fresh.then_some(entry.read)
    }

    /// Counts the reads this turn predicts towards `bot_id`'s acceptance.
    pub(super) fn count_predictions_for(&mut self, bot_id: String) {
        self.bot_id = Some(bot_id);
    }

    /// Reads predicted from the last round's results, waiting for an identical call. One that a
    /// call already has a result for is left out.
    pub(super) fn stage(&mut self, staged: Vec<Staged>, web_content: bool) {
        for Staged { key, read } in staged {
            if self.entries.contains_key(&key) {
                continue;
            }
            self.predicted.insert(key.clone());
            self.predicted_total += 1;
            self.insert(key, read, web_content);
        }
    }

    pub(super) fn holds(&self, key: &CallKey) -> bool {
        self.entries.contains_key(key)
    }

    /// Reads predicted this turn and how many of them a call used.
    pub(super) fn prediction_tally(&self) -> (usize, usize) {
        (self.predicted_total, self.predicted_used)
    }

    /// Reads the prefetch started and how many of them a call used.
    pub(super) fn prefetch_tally(&self) -> (usize, usize) {
        (self.prefetch_started, self.prefetch_used)
    }

    pub(super) fn clear(&mut self) {
        self.entries.clear();
    }

    /// The reads still running, for a round to drive while its reply streams.
    pub(super) fn running(&self) -> Vec<CachedResult> {
        self.entries
            .values()
            .filter(|entry| entry.read.result.peek().is_none())
            .map(|entry| entry.read.result.clone())
            .collect()
    }

    /// Starts up to [`MAX_PREFETCH_CALLS`] of `calls` that may run early, each bounded by
    /// [`PREFETCH_TIMEOUT`] and [`MAX_PREFETCH_BYTES`]. Their results only wait here for an
    /// identical call; they never reach the model on their own.
    pub(super) fn prefetch(
        &mut self,
        calls: Vec<(String, Value)>,
        runner: &EarlyRunner,
        advertised: &HashSet<String>,
        web_content: bool,
    ) {
        let mut started = 0;
        for (name, arguments) in calls {
            if started == MAX_PREFETCH_CALLS {
                break;
            }
            let key = CallKey::of(&name, &arguments);
            if !advertised.contains(&name)
                || !runs_early(&name, &arguments)
                || self.entries.contains_key(&key)
            {
                continue;
            }
            let read = start_read(
                runner,
                format!("prefetch_{started}"),
                name,
                arguments,
                web_content,
            );
            self.prefetched.insert(key.clone());
            self.insert(key, read, web_content);
            started += 1;
            self.prefetch_started += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_key_ignores_key_order_but_not_values() {
        let key = CallKey::of(
            "list_apps",
            &json!({"a": 1, "b": {"x": [1, {"z": 0, "y": 1}]}}),
        );
        assert_eq!(
            key,
            CallKey::of(
                "list_apps",
                &json!({"b": {"x": [1, {"y": 1, "z": 0}]}, "a": 1})
            )
        );
        assert_ne!(
            key,
            CallKey::of(
                "list_apps",
                &json!({"a": 2, "b": {"x": [1, {"z": 0, "y": 1}]}})
            )
        );
        assert_ne!(
            key,
            CallKey::of(
                "describe_app_interface",
                &json!({"a": 1, "b": {"x": [1, {"z": 0, "y": 1}]}})
            )
        );
    }

    #[tokio::test]
    async fn a_result_serves_one_identical_call_with_the_same_web_mark() {
        let mut cache = ResultCache::default();
        let key = CallKey::of("list_apps", &json!({}));
        let apps = || "apps".to_string();
        cache.insert_output(key.clone(), apps(), Speculation::default(), false);
        assert!(
            cache.take(&key, true).is_none(),
            "a result from a round without web content"
        );
        cache.insert_output(key.clone(), apps(), Speculation::default(), false);
        assert_eq!(cache.take(&key, false).unwrap().result.await, Some(apps()));
        assert!(cache.take(&key, false).is_none());
        cache.insert_output(key.clone(), apps(), Speculation::default(), false);
        cache.clear();
        assert!(cache.take(&key, false).is_none());
    }
}
