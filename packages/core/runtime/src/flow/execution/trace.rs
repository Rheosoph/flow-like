use super::log::LogMessage;
use crate::flow::variable::Variable;
use ahash::AHashMap;
use flow_like_types::sync::Mutex;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::{sync::Arc, time::SystemTime};

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone)]
pub struct Trace {
    pub id: String,
    pub node_id: Arc<str>,
    pub logs: Vec<LogMessage>,
    pub start: SystemTime,
    pub end: SystemTime,

    // for debugging purposes only
    pub variables: Option<Vec<Variable>>,
}

/// The one clock read shared by the visit traces of an inline activation, taken on first use.
#[derive(Default)]
pub(crate) struct VisitTime(Option<SystemTime>);

impl VisitTime {
    pub(crate) fn get(&mut self) -> SystemTime {
        *self.0.get_or_insert_with(SystemTime::now)
    }
}

/// Monotonic source for trace ids.
///
/// A trace is created for every `ExecutionContext`, i.e. once per node execution, so this
/// runs tens of millions of times on a loop-heavy board. `cuid2` is SHA3-based and was
/// costing far more than the identifier is worth: nothing joins on a trace id — log rows
/// carry their own `operation_id` and are grouped by `node_id` — so a counter is enough.
static TRACE_SEQUENCE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

impl Trace {
    pub fn new(node_id: &str) -> Self {
        Self::new_shared(Arc::from(node_id))
    }

    pub fn new_shared(node_id: Arc<str>) -> Self {
        let start = SystemTime::now();
        Trace {
            id: Self::next_id(),
            node_id,
            logs: vec![],
            start,
            end: start,
            variables: None,
        }
    }

    /// The empty, finished trace of a node that ran without logging, at `at`. It gets its id
    /// only when the run keeps it ([`Trace::ensure_id`]): most are dropped as repeat visits.
    pub(crate) fn visit(node_id: Arc<str>, at: SystemTime) -> Self {
        Trace {
            id: String::new(),
            node_id,
            logs: vec![],
            start: at,
            end: at,
            variables: None,
        }
    }

    /// The finished trace of a node whose inline op logged `logs`, as its sub context leaves
    /// it: it starts no later than its first line and ends no earlier than `at`.
    pub(crate) fn logged(node_id: Arc<str>, logs: Vec<LogMessage>, at: SystemTime) -> Self {
        let start = logs.first().map_or(at, |log| log.start.min(at));
        let end = logs.last().map_or(at, |log| log.end.max(at));
        Trace {
            id: String::new(),
            node_id,
            logs,
            start,
            end,
            variables: None,
        }
    }

    pub(crate) fn ensure_id(&mut self) {
        if self.id.is_empty() {
            self.id = Self::next_id();
        }
    }

    /// Process-unique trace id. Runs are stored in per-run tables, so uniqueness within a
    /// process is all any consumer can rely on anyway.
    fn next_id() -> String {
        let mut sequence = TRACE_SEQUENCE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let mut digits = [0u8; 20];
        let mut start = digits.len();
        loop {
            start -= 1;
            digits[start] = b'0' + (sequence % 10) as u8;
            sequence /= 10;
            if sequence == 0 {
                break;
            }
        }
        let mut id = String::with_capacity(21);
        id.push('t');
        id.extend(digits[start..].iter().map(|&digit| digit as char));
        id
    }

    /// Move the trace payload out while preserving its identity on the context.
    ///
    /// Contexts may be merged more than once by nested execution paths. Moving the
    /// logs makes subsequent merges contribute only logs written after the first merge.
    pub fn take(&mut self) -> Self {
        Self {
            id: self.id.clone(),
            node_id: self.node_id.clone(),
            logs: std::mem::take(&mut self.logs),
            start: self.start,
            end: self.end,
            variables: self.variables.take(),
        }
    }

    pub fn get_start(&self) -> SystemTime {
        if self.logs.is_empty() {
            return self.start;
        }

        let found_earliest = self.logs.iter().min_by_key(|log| log.start).unwrap();
        found_earliest.start
    }

    pub fn finish(&mut self) {
        self.end = SystemTime::now();
    }

    pub async fn snapshot_variables(&mut self, variables: &Arc<Mutex<AHashMap<String, Variable>>>) {
        self.variables = Some(
            variables
                .lock()
                .await
                .values()
                .filter(|variable| !variable.secret && !variable.runtime_configured)
                .cloned()
                .collect(),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::flow::execution::LogLevel;
    use crate::flow::pin::ValueType;
    use crate::flow::variable::VariableType;

    #[tokio::test]
    async fn snapshots_omit_secret_and_runtime_configured_variables() {
        let mut variables = AHashMap::new();
        for (name, secret, runtime_configured) in [
            ("ordinary", false, false),
            ("secret", true, false),
            ("runtime", false, true),
            ("runtime-secret", true, true),
        ] {
            let mut variable = Variable::new(name, VariableType::String, ValueType::Normal);
            variable.secret = secret;
            variable.runtime_configured = runtime_configured;
            variable.set_default_value(flow_like_types::json::json!(format!("{name}-value")));
            variables.insert(name.to_string(), variable);
        }
        let variables = Arc::new(Mutex::new(variables));
        let mut trace = Trace::new("node");
        trace.snapshot_variables(&variables).await;

        let snapshot = trace.variables.as_ref().expect("variable snapshot");
        assert_eq!(snapshot.len(), 1);
        assert_eq!(snapshot[0].name, "ordinary");
        assert_eq!(
            snapshot[0].default_value,
            Some(flow_like_types::json::to_vec(&"ordinary-value").unwrap())
        );
        assert_eq!(variables.lock().await.len(), 4);
    }

    #[test]
    fn trace_ids_are_unique() {
        let first = Trace::new("node");
        let second = Trace::new("node");

        assert_ne!(first.id, second.id);
    }

    #[test]
    fn take_moves_logs_and_preserves_identity() {
        let mut trace = Trace::new("node");
        trace
            .logs
            .push(LogMessage::new("message", LogLevel::Info, None));
        let id = trace.id.clone();
        let node_id = trace.node_id.clone();

        let taken = trace.take();

        assert_eq!(taken.id, id);
        assert_eq!(taken.node_id, node_id);
        assert_eq!(taken.logs.len(), 1);
        assert!(trace.logs.is_empty());
        assert_eq!(trace.id, id);
        assert_eq!(trace.node_id, node_id);
    }
}
