use super::board::ExecutionStage;
use super::event::Event;
use super::oauth::OAuthToken;
use super::{
    board::Board,
    node::NodeState,
    variable::{Variable, VariableCell},
};
use crate::a2ui::ElementCache;
use crate::app::AppVisibility;
use crate::credentials::SharedCredentials;
use crate::flow::compiled::CompiledRunTemplate;
use crate::flow::execution::drive::{Frames, Parked, Stepped};
use crate::flow::execution::internal_node::{
    ExecutionTarget, InternalNodeError, NodeMeta, ParkedFrames, Triggered,
};
use crate::profile::Profile;
use crate::state::FlowLikeState;
use ahash::{AHashMap, AHashSet, AHasher};
use context::{ExecutionContext, fresh_local_variable_scope, stream_prune_detached};
use flow_like_storage::Path;
#[cfg(feature = "flow-runtime")]
use flow_like_storage::arrow_array::{RecordBatch, RecordBatchIterator, RecordBatchReader};
#[cfg(feature = "flow-runtime")]
use flow_like_storage::arrow_schema::SchemaRef;
use flow_like_storage::files::store::FlowLikeStore;
use flow_like_types::base64::Engine;
use flow_like_types::base64::engine::general_purpose::{URL_SAFE, URL_SAFE_NO_PAD};
use flow_like_types::channel::{Channel, InProcessChannel, MAX_TTL};
use flow_like_types::dispatch::REQUEST_FILES_STORE_REF;
use flow_like_types::intercom::InterComCallback;
#[cfg(feature = "flow-runtime")]
use flow_like_types::json::to_vec;
use flow_like_types::sync::{Mutex, RwLock};
use flow_like_types::tokio_util::sync::CancellationToken;
use flow_like_types::utils::ptr_key;
use flow_like_types::{Cacheable, anyhow, create_id};
use flow_like_types::{Context, Value};
use futures::StreamExt;
use futures::future::BoxFuture;
use internal_node::InternalNode;
use internal_pin::{InternalPin, RunLinks};
use log::LogMessage;
pub use log_retention::LogRetention;
use log_retention::LogRetentionState;
#[cfg(feature = "flow-runtime")]
use log_summary::LogSummary;
use log_summary::LogSummaryBuilder;
use num_cpus;
use run_index::RunIndex;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::hash_map::Entry;
use std::hash::Hasher;
use std::sync::PoisonError;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};
use std::{sync::Arc, time::SystemTime};
use trace::Trace;

pub mod branch;
pub mod byte_store;
mod checkpoint;
pub mod context;
pub mod device;
pub mod drive;
pub mod egress;
mod function_lookup;
pub mod images;
pub mod inline;
pub mod internal_node;
pub mod internal_pin;
pub mod log;
mod log_flush_policy;
#[cfg(feature = "flow-runtime")]
pub mod log_query;
pub mod log_retention;
pub mod log_summary;
pub mod plan_run;
pub mod rejection;
pub mod resources;
pub mod run_index;
pub mod service;
pub mod trace;
pub mod user_context;

pub use checkpoint::{
    ContextCheckpoint, FrameAt, FrameCheckpoint, FrameEntry, RunCheckpoint, Strand, StrandFrames,
    Target,
};
use log_flush_policy::LogFlushPolicy;
pub use log_flush_policy::{DEFAULT_CONTEXT_LOG_SPILL_THRESHOLD, DEFAULT_RUN_LOG_FLUSH_INTERVAL};
pub use user_context::{ExecutionPrincipal, LOCAL_USER_SUB, RoleContext, UserExecutionContext};

const USE_DEPENDENCY_GRAPH: bool = false;
const RUN_LOCK_TIMEOUT: Duration = Duration::from_secs(3);
/// Inline steps one pass of the run loop takes before it looks at the run again.
const MAX_BATCHED_STEPS: usize = 64;

async fn wait_for_flush_tick_or_cancel(
    interval: &mut flow_like_types::tokio::time::Interval,
    cancel: &CancellationToken,
) -> bool {
    flow_like_types::tokio::select! {
        _ = cancel.cancelled() => false,
        _ = interval.tick() => true,
    }
}

async fn flush_run_periodically(
    run: Arc<Mutex<Run>>,
    flush_interval: Duration,
    cancel: CancellationToken,
) {
    // The first flush belongs one period from now. Awaiting an immediate tick
    // before checking cancellation adds a timer-resolution delay to short runs.
    let mut interval = flow_like_types::tokio::time::interval_at(
        flow_like_types::tokio::time::Instant::now() + flush_interval,
        flush_interval,
    );

    while wait_for_flush_tick_or_cancel(&mut interval, &cancel).await {
        if cancel.is_cancelled() {
            break;
        }
        let prepared: Option<PreparedFlush> =
            match lock_with_timeout(run.as_ref(), "run_flush_prepare").await {
                Ok(mut run) => {
                    if run.traces.is_empty() {
                        None
                    } else {
                        match run.prepare_flush(false) {
                            Ok(prepared) => prepared,
                            Err(err) => {
                                eprintln!("[Error] preparing background log flush: {:?}", err);
                                None
                            }
                        }
                    }
                }
                Err(err) => {
                    eprintln!("[Error] {}", err);
                    None
                }
            };

        if let Some(prepared) = prepared {
            match prepared.write().await {
                Ok(result) => {
                    if result.created_table {
                        match lock_with_timeout(run.as_ref(), "run_flush_finalize").await {
                            Ok(mut run) => {
                                run.log_initialized = true;
                            }
                            Err(err) => {
                                eprintln!("[Error] {}", err);
                            }
                        }
                    }
                }
                Err(err) => {
                    eprintln!("[Error] background log flush: {:?}", err);
                }
            }
        }
    }
}

pub(super) async fn lock_with_timeout<'a, T>(
    mutex: &'a Mutex<T>,
    label: &str,
) -> flow_like_types::Result<flow_like_types::tokio::sync::MutexGuard<'a, T>> {
    flow_like_types::tokio::time::timeout(RUN_LOCK_TIMEOUT, mutex.lock())
        .await
        .map_err(|_| anyhow!("Timeout acquiring {}", label))
}

#[derive(
    Serialize, Deserialize, JsonSchema, Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord,
)]
pub enum LogLevel {
    Debug = 0,
    Info = 1,
    Warn = 2,
    Error = 3,
    Fatal = 4,
}

impl LogLevel {
    pub fn from_u32(value: u32) -> Self {
        match value {
            0 => LogLevel::Debug,
            1 => LogLevel::Info,
            2 => LogLevel::Warn,
            3 => LogLevel::Error,
            4 => LogLevel::Fatal,
            _ => LogLevel::Debug,
        }
    }

    pub fn from_u8(value: u8) -> Self {
        match value {
            0 => LogLevel::Debug,
            1 => LogLevel::Info,
            2 => LogLevel::Warn,
            3 => LogLevel::Error,
            4 => LogLevel::Fatal,
            _ => LogLevel::Debug,
        }
    }

    pub fn to_u32(self) -> u32 {
        match self {
            LogLevel::Debug => 0,
            LogLevel::Info => 1,
            LogLevel::Warn => 2,
            LogLevel::Error => 3,
            LogLevel::Fatal => 4,
        }
    }

    pub fn to_u8(self) -> u8 {
        match self {
            LogLevel::Debug => 0,
            LogLevel::Info => 1,
            LogLevel::Warn => 2,
            LogLevel::Error => 3,
            LogLevel::Fatal => 4,
        }
    }
}

pub use flow_like_core_contracts::execution::ExecutionEnvironment;

#[derive(
    Serialize, Deserialize, JsonSchema, Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord,
)]
#[serde(rename_all = "snake_case")]
#[derive(Default)]
pub enum ExecutionMode {
    #[default]
    Sync,
    Async,
    Event,
    Scheduled,
}

impl ExecutionMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Sync => "sync",
            Self::Async => "async",
            Self::Event => "event",
            Self::Scheduled => "scheduled",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "sync" | "synchronous" => Some(Self::Sync),
            "async" | "asynchronous" | "queue" | "queued" => Some(Self::Async),
            "event" => Some(Self::Event),
            "scheduled" | "schedule" | "cron" => Some(Self::Scheduled),
            _ => None,
        }
    }

    pub fn from_event(event: Option<&Event>) -> Self {
        match event {
            Some(event) if event.event_type.eq_ignore_ascii_case("cron") => Self::Scheduled,
            Some(_) => Self::Event,
            None => Self::Sync,
        }
    }
}

/// One summary row per run, kept in the host's [`RunIndex`]. `payload` is the
/// recorded event input; listings return it empty and readers fetch the
/// sidecar written by [`run_index::write_run_payload`].
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone)]
pub struct LogMeta {
    pub app_id: String,
    pub run_id: String,
    pub board_id: String,
    pub start: u64,
    pub end: u64,
    pub log_level: u8,
    pub version: String,
    pub nodes: Option<Vec<(String, u8)>>,
    pub logs: Option<u64>,
    /// Rows a quiet run counted but did not store; `logs` then counts only what was stored.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub logs_not_kept: Option<u64>,
    pub node_id: String,
    pub event_version: Option<String>,
    pub event_id: String,
    pub payload: Vec<u8>,
    /// Why the run failed when its logs cannot say: a rejected trigger, a
    /// crashed executor, a run the sweeper timed out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_message: Option<String>,
    /// Runtime-only field - not stored, set based on fetch source
    #[serde(default)]
    pub is_remote: bool,
}

#[derive(Clone)]
pub struct ExecutorPaymentAuth {
    token: String,
    callback_url: String,
}
impl ExecutorPaymentAuth {
    pub fn new(token: String, callback_url: String) -> Self {
        Self {
            token,
            callback_url,
        }
    }
    pub fn token(&self) -> &str {
        &self.token
    }
    pub fn callback_url(&self) -> &str {
        &self.callback_url
    }
}

/// API credentials installed by an executor after verifying its dispatch token.
/// Kept outside payloads and variables so workflow data cannot replace them.
#[derive(Clone)]
pub struct ExecutorApiAuth {
    token: String,
    api_url: String,
}

impl ExecutorApiAuth {
    pub fn new(token: String, api_url: String) -> Self {
        Self { token, api_url }
    }

    pub fn token(&self) -> &str {
        &self.token
    }

    pub fn api_url(&self) -> &str {
        &self.api_url
    }
}

impl std::fmt::Debug for ExecutorApiAuth {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ExecutorApiAuth")
            .field("token", &"[REDACTED]")
            .field("api_url", &self.api_url)
            .finish()
    }
}

/// A chat's model choice, captured with the event settings used to start this run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChatModelSelection {
    pub model_id: String,
    pub require_vlm: bool,
}

impl ChatModelSelection {
    fn from_payload(
        entry_node_name: Option<&str>,
        event_config: Option<&[u8]>,
        payload: Option<&Value>,
    ) -> Option<Self> {
        if entry_node_name != Some("events_chat") {
            return None;
        }
        let model_id = payload?.get("selected_model")?.as_str()?.trim();
        if model_id.is_empty() {
            return None;
        }
        let config =
            event_config.and_then(|config| flow_like_types::json::from_slice::<Value>(config).ok());
        if config
            .as_ref()
            .and_then(|config| config.get("allow_model_selection"))
            .and_then(Value::as_bool)
            == Some(false)
        {
            return None;
        }
        Some(Self {
            model_id: model_id.to_string(),
            require_vlm: config
                .as_ref()
                .and_then(|config| config.get("require_vlm"))
                .and_then(Value::as_bool)
                .unwrap_or(false),
        })
    }
}

#[derive(Clone)]
pub struct Run {
    pub executor_payment_auth: Option<ExecutorPaymentAuth>,
    pub executor_api_auth: Option<ExecutorApiAuth>,
    pub id: String,
    pub app_id: String,
    /// Server-backed app ID used for hosted-model usage attribution.
    /// Offline apps keep their local `app_id` for storage, but leave this unset.
    pub model_usage_app_id: Option<String>,
    pub traces: Vec<Trace>,
    pub status: RunStatus,
    pub start: SystemTime,
    pub end: SystemTime,
    pub board: Arc<Board>,
    pub log_level: LogLevel,
    pub payload: Arc<RunPayload>,
    pub chat_model_selection: Option<ChatModelSelection>,
    /// `payload._elements`, shared by every node of the run instead of cloned per read.
    pub elements: Arc<RwLock<ElementCache>>,
    /// Live package state and host resources, closed when this execution ends.
    pub resources: Arc<resources::RunResources>,
    pub sub: String,
    pub highest_log_level: LogLevel,
    pub log_initialized: bool,
    pub logs: u64,
    pub stream_state: bool,
    pub log_spill_threshold: usize,
    pub log_flush_interval: Duration,
    pub nodes_executed: Arc<AtomicU64>,
    /// Shadow/replay isolation: app storage, user store and app meta store are
    /// wrapped read-only for every context built from this run.
    pub shadow: bool,

    pub event_id: Option<String>,
    pub event_version: Option<String>,

    pub visited_nodes: AHashMap<Arc<str>, LogLevel>,
    /// Above Debug a first visit keeps no trace. Set when one is newer than the last kept
    /// trace, so a terminal log still lands on the node whose trace it would have joined.
    last_visit: Option<Arc<str>>,
    /// Counts and repeat groups of every flushed log; written as the run's summary sidecar.
    pub log_summary: LogSummaryBuilder,
    pub(crate) log_retention: LogRetentionState,
    pub log_store: Option<FlowLikeStore>,
    pub run_index: Option<Arc<dyn RunIndex>>,
    #[cfg(feature = "flow-runtime")]
    pub log_db: Option<
        Arc<dyn Fn(Path) -> flow_like_storage::lancedb::connection::ConnectBuilder + Send + Sync>,
    >,
    #[cfg(feature = "flow-runtime")]
    pub lance_write_options: Option<flow_like_storage::lancedb::table::WriteOptions>,
    #[cfg(feature = "flow-runtime")]
    pub(crate) log_table: LogTableHandle,
}

impl Run {
    pub(crate) fn push_trace(&mut self, mut trace: Trace) {
        let first_for_node = match self.visited_nodes.entry(trace.node_id.clone()) {
            Entry::Vacant(visit) => {
                visit.insert(LogLevel::Debug);
                true
            }
            Entry::Occupied(_) => false,
        };

        // Non-empty traces carry user-visible diagnostics and are never
        // deduplicated. An empty trace only says that its node ran, which
        // `visited_nodes` records; Debug still keeps one per node.
        if trace.logs.is_empty() {
            if !first_for_node {
                return;
            }
            if self.log_level > LogLevel::Debug {
                self.last_visit = Some(trace.node_id);
                return;
            }
        }
        self.last_visit = None;
        trace.ensure_id();
        self.traces.push(trace);
    }

    /// Adds a log the run ends with to its last trace, or to a trace for `fallback_node`
    /// when the run kept none since the last flush.
    fn push_terminal_log(&mut self, log: LogMessage, fallback_node: Arc<str>) {
        if let Some(node_id) = self.last_visit.take() {
            let mut trace = Trace::new_shared(node_id);
            trace.logs.push(log);
            self.push_trace(trace);
        } else if let Some(trace) = self.traces.last_mut() {
            trace.logs.push(log);
        } else {
            let mut trace = Trace::new_shared(fallback_node);
            trace.logs.push(log);
            self.push_trace(trace);
        }
    }

    /// Any visited node, for a terminal log of a run that kept no trace.
    fn any_visited_node(&self) -> Arc<str> {
        self.visited_nodes
            .keys()
            .next()
            .cloned()
            .unwrap_or_else(|| Arc::from("system"))
    }

    pub(crate) fn extend_traces(&mut self, traces: impl IntoIterator<Item = Trace>) {
        for trace in traces {
            self.push_trace(trace);
        }
    }

    fn push_node_log(
        &mut self,
        node_id: &str,
        operation_id: Option<String>,
        message: &str,
        log_level: LogLevel,
    ) {
        let mut log = LogMessage::new(message, log_level, operation_id);
        log.node_id = Some(node_id.to_string());
        let mut trace = Trace::new(node_id);
        trace.logs.push(log);
        trace.finish();
        self.push_trace(trace);
    }

    #[cfg(feature = "flow-runtime")]
    pub(crate) fn prepare_flush(
        &mut self,
        finalize: bool,
    ) -> flow_like_types::Result<Option<PreparedFlush>> {
        let db_fn = match self.log_db.as_ref() {
            Some(db) => db.clone(),
            None => {
                tracing::debug!(
                    "No log database configured - logs will not be persisted to LanceDB"
                );
                return Ok(None);
            }
        };

        let base_path = Path::from("runs")
            .join(self.app_id.clone())
            .join(self.board.id.clone());
        tracing::debug!(path = %base_path, finalize, traces = self.traces.len(), "Preparing log flush");

        // 1) pre‑count total logs, reserve once, and find highest level in one pass
        let total = self.traces.iter().map(|t| t.logs.len()).sum();
        let mut logs = Vec::with_capacity(total);
        let mut highest = self.highest_log_level;
        self.last_visit = None;
        for trace in self.traces.drain(..) {
            if !self.visited_nodes.contains_key(trace.node_id.as_ref()) {
                self.visited_nodes
                    .insert(trace.node_id.clone(), LogLevel::Debug);
            }
            let node_level = self
                .visited_nodes
                .get_mut(trace.node_id.as_ref())
                .expect("trace node was registered above");

            for log in trace.logs {
                let lvl = log.log_level;

                if lvl > highest {
                    highest = lvl;
                }

                if lvl > *node_level {
                    *node_level = lvl;
                }

                logs.push(log);
            }
        }
        self.highest_log_level = highest;

        // Oldest first within a flush, and every row carries its repeat group.
        logs.sort_by_key(|log| log.start);
        for log in logs.iter_mut() {
            let level = log.log_level.to_u8();
            let fingerprint = log_summary::fingerprint(log.node_id.as_deref(), level, &log.message);
            let start = log
                .start
                .duration_since(SystemTime::UNIX_EPOCH)
                .map(|elapsed| elapsed.as_micros() as u64)
                .unwrap_or_default();
            self.log_summary.record(
                log.node_id.as_deref(),
                level,
                start,
                &log.message,
                Some(&fingerprint),
            );
            log.fingerprint = Some(fingerprint.id);
        }

        let logs = self
            .log_retention
            .settle(logs, highest, finalize, &self.status);
        self.logs = self.logs.saturating_add(logs.len() as u64);

        // 2) build arrow batch in-memory
        let arrow_batch = LogMessage::into_arrow(logs)?;
        let schema = arrow_batch.schema();

        let (meta, summary) = if finalize {
            let vs = &self.board.version;
            let version_string = format!("v{}-{}-{}", vs.0, vs.1, vs.2);
            let start_micros = self
                .start
                .duration_since(SystemTime::UNIX_EPOCH)?
                .as_micros()
                .try_into()
                .map_err(|_| anyhow!("start timestamp overflowed u64"))?;
            let end_micros = self
                .end
                .duration_since(SystemTime::UNIX_EPOCH)?
                .as_micros()
                .try_into()
                .map_err(|_| anyhow!("end timestamp overflowed u64"))?;
            // Replay records contain event input only, never runtime variable overrides.
            let payload =
                to_vec(&self.payload.payload.clone().unwrap_or(Value::Null)).unwrap_or_default();
            let visited_nodes = self
                .visited_nodes
                .drain()
                .map(|(k, v)| (k.to_string(), v.to_u8()))
                .collect::<Vec<(String, u8)>>();
            let not_kept = self.log_retention.not_kept();
            let summary = (!self.log_summary.is_empty()).then(|| {
                let mut summary = self.log_summary.finish(
                    true,
                    Some(visited_nodes.iter().map(|(id, _)| id.clone()).collect()),
                );
                if not_kept > 0 {
                    summary.full_logs = false;
                    summary.logs_not_kept = not_kept;
                }
                summary
            });

            let meta = LogMeta {
                app_id: self.app_id.clone(),
                run_id: self.id.clone(),
                board_id: self.board.id.clone(),
                start: start_micros,
                end: end_micros,
                log_level: self.highest_log_level.to_u8(),
                version: version_string,
                nodes: Some(visited_nodes),
                logs: Some(self.logs),
                logs_not_kept: (not_kept > 0).then_some(not_kept),
                node_id: self.payload.id.clone(),
                event_id: self.event_id.clone().unwrap_or("".to_string()),
                event_version: self.event_version.clone(),
                payload,
                error_message: None,
                is_remote: false,
            };
            (Some(meta), summary)
        } else {
            (None, None)
        };

        Ok(Some(PreparedFlush {
            db_fn,
            base_path,
            run_id: self.id.clone(),
            arrow_batch,
            schema,
            log_initialized: self.log_initialized,
            meta,
            summary,
            write_options: self.lance_write_options.clone(),
            log_store: self.log_store.clone(),
            run_index: self.run_index.clone(),
            log_table: self.log_table.clone(),
        }))
    }

    pub async fn flush_logs(&mut self, finalize: bool) -> flow_like_types::Result<Option<LogMeta>> {
        let Some(prepared) = self.prepare_flush(finalize)? else {
            return Ok(None);
        };

        let result = prepared.write().await?;
        if result.created_table {
            self.log_initialized = true;
        }

        Ok(result.meta)
    }
}

#[cfg(not(feature = "flow-runtime"))]
impl Run {
    pub(crate) fn prepare_flush(
        &mut self,
        _finalize: bool,
    ) -> flow_like_types::Result<Option<PreparedFlush>> {
        Ok(None)
    }
}

#[cfg(feature = "flow-runtime")]
pub(crate) struct PreparedFlush {
    db_fn:
        Arc<dyn Fn(Path) -> flow_like_storage::lancedb::connection::ConnectBuilder + Send + Sync>,
    base_path: Path,
    run_id: String,
    arrow_batch: RecordBatch,
    schema: SchemaRef,
    log_initialized: bool,
    meta: Option<LogMeta>,
    summary: Option<LogSummary>,
    write_options: Option<flow_like_storage::lancedb::table::WriteOptions>,
    log_store: Option<FlowLikeStore>,
    run_index: Option<Arc<dyn RunIndex>>,
    log_table: LogTableHandle,
}

/// The run's open log table, shared by every flush of the run so periodic
/// flushes append without reconnecting.
#[cfg(feature = "flow-runtime")]
#[derive(Clone, Default)]
pub(crate) struct LogTableHandle(Arc<std::sync::Mutex<Option<flow_like_storage::lancedb::Table>>>);

#[cfg(feature = "flow-runtime")]
impl LogTableHandle {
    fn get(&self) -> Option<flow_like_storage::lancedb::Table> {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn set(&self, table: Option<flow_like_storage::lancedb::Table>) {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = table;
    }
}

#[cfg(not(feature = "flow-runtime"))]
pub(crate) struct PreparedFlush;

pub(crate) struct FlushResult {
    pub created_table: bool,
    pub meta: Option<LogMeta>,
}

/// The final log write of a finished run, split off so callers can report the
/// run before the table, summary sidecar and index entry are persisted.
#[must_use = "dropping PendingRunLogs discards the final run logs"]
pub struct PendingRunLogs {
    prepared: Option<PreparedFlush>,
    run: Arc<Mutex<Run>>,
}

impl PendingRunLogs {
    pub async fn persist(self) -> flow_like_types::Result<()> {
        let Some(prepared) = self.prepared else {
            return Ok(());
        };
        let result = prepared.write().await?;
        if result.created_table {
            match lock_with_timeout(self.run.as_ref(), "run_finalize_mark").await {
                Ok(mut run) => {
                    run.log_initialized = true;
                }
                Err(err) => {
                    eprintln!("[Error] {}", err);
                }
            }
        }
        Ok(())
    }
}

#[cfg(feature = "flow-runtime")]
impl PreparedFlush {
    const MAX_RETRIES: u32 = 3;
    const INITIAL_BACKOFF_MS: u64 = 100;

    fn meta(&self) -> Option<LogMeta> {
        self.meta.clone()
    }

    pub async fn write(self) -> flow_like_types::Result<FlushResult> {
        let mut last_err = None;

        for attempt in 0..Self::MAX_RETRIES {
            if attempt > 0 {
                let backoff = Self::INITIAL_BACKOFF_MS * (1 << (attempt - 1));
                flow_like_types::tokio::time::sleep(Duration::from_millis(backoff)).await;
            }

            match self.try_write().await {
                Ok(result) => {
                    futures::join!(self.write_summary_sidecar(), self.record_in_index());
                    return Ok(result);
                }
                Err(err) => {
                    eprintln!(
                        "[Warn] log flush attempt {}/{} failed: {:?}",
                        attempt + 1,
                        Self::MAX_RETRIES,
                        err
                    );
                    last_err = Some(err);
                }
            }
        }

        Err(last_err.unwrap())
    }

    async fn write_summary_sidecar(&self) {
        if let (Some(meta), Some(summary), Some(store)) =
            (&self.meta, &self.summary, &self.log_store)
            && let Err(error) = log_summary::write_run_summary(
                store,
                &meta.app_id,
                &meta.board_id,
                &meta.run_id,
                summary,
            )
            .await
        {
            tracing::warn!(run_id = %meta.run_id, error = %error, "Failed to write run log summary sidecar");
        }
    }

    // The log table is already written: an index failure must
    // not drop the meta callers report the run with, nor retry.
    async fn record_in_index(&self) {
        if let Some(meta) = &self.meta
            && let Err(error) =
                run_index::record_run(meta, self.log_store.as_ref(), self.run_index.as_ref()).await
        {
            tracing::error!(run_id = %meta.run_id, error = %error, "Failed to record run in run index");
        }
    }

    fn make_iter(&self) -> Box<dyn RecordBatchReader + Send> {
        Box::new(RecordBatchIterator::new(
            vec![self.arrow_batch.clone()].into_iter().map(Ok),
            self.schema.clone(),
        ))
    }

    async fn try_add(
        &self,
        table: &flow_like_storage::lancedb::Table,
    ) -> flow_like_types::Result<()> {
        let mut add = table.add(self.make_iter());
        if let Some(opts) = &self.write_options {
            add = add.write_options(opts.clone());
        }
        add.execute().await?;
        Ok(())
    }

    async fn try_write(&self) -> flow_like_types::Result<FlushResult> {
        // A run that logged nothing gets no table; readers take a missing table as no logs.
        if self.arrow_batch.num_rows() == 0 {
            return Ok(FlushResult {
                created_table: false,
                meta: self.meta.clone(),
            });
        }
        let created_table = match self.log_table.get() {
            Some(table) => {
                if let Err(error) = self.try_add(&table).await {
                    // A stale handle must not pin every retry to the same failure.
                    self.log_table.set(None);
                    return Err(error);
                }
                false
            }
            None => {
                let (table, created_table) = self.connect_and_write().await?;
                self.log_table.set(Some(table));
                created_table
            }
        };

        Ok(FlushResult {
            created_table,
            meta: self.meta.clone(),
        })
    }

    async fn connect_and_write(
        &self,
    ) -> flow_like_types::Result<(flow_like_storage::lancedb::Table, bool)> {
        let db = (self.db_fn)(self.base_path.clone()).execute().await?;

        // A fresh run has no table yet, so the open probe would only fail.
        if self.log_initialized {
            match db.open_table(&self.run_id).execute().await {
                Ok(table) => {
                    self.try_add(&table).await?;
                    return Ok((table, false));
                }
                Err(open_err) => {
                    tracing::debug!(run_id = %self.run_id, error = %open_err, "open_table failed, will create");
                }
            }
        }

        // Table doesn't exist yet — try to create it with data
        let mut builder = db.create_table(&self.run_id, self.make_iter());
        if let Some(opts) = &self.write_options {
            builder = builder.write_options(opts.clone());
        }
        let table = match builder.execute().await {
            Ok(table) => table,
            Err(create_err) => {
                // Another concurrent flush likely created the table between our
                // open_table and create_table calls — fall back to open + add.
                tracing::debug!(run_id = %self.run_id, error = %create_err, "create_table failed, falling back to open+add");
                let table = db.open_table(&self.run_id).execute().await.map_err(|e| {
                    flow_like_types::anyhow!(
                        "create_table failed ({create_err}), then open_table also failed: {e}"
                    )
                })?;
                self.try_add(&table).await?;
                table
            }
        };

        Ok((table, !self.log_initialized))
    }
}

#[cfg(not(feature = "flow-runtime"))]
impl PreparedFlush {
    fn meta(&self) -> Option<LogMeta> {
        None
    }

    pub async fn write(self) -> flow_like_types::Result<FlushResult> {
        Ok(FlushResult {
            created_table: false,
            meta: None,
        })
    }
}

#[derive(Clone)]
struct RunStack {
    stack: Vec<ExecutionTarget>,
    deduplication: AHashSet<usize>,
    hash: u64,
}

impl RunStack {
    fn with_capacity(capacity: usize) -> Self {
        RunStack {
            stack: Vec::with_capacity(capacity),
            deduplication: AHashSet::with_capacity(capacity.saturating_mul(2)),
            hash: 0u64,
        }
    }

    fn push(&mut self, target: ExecutionTarget) {
        let nkey = ptr_key(&target.node);

        if !self.deduplication.insert(nkey) {
            return;
        }

        self.hash ^= Self::target_hash(&target);

        self.stack.push(target);
    }

    /// The hash of a stack that holds only `target`. A parked strand's hash changes with
    /// every unit its frames run, so a step that advanced them counts as progress.
    fn target_hash(target: &ExecutionTarget) -> u64 {
        let Some(parked) = &target.parked else {
            return Self::node_hash(&target.node);
        };
        let mut h = AHasher::default();
        h.write_usize(ptr_key(&target.node));
        h.write_u64(parked.units);
        h.finish()
    }

    /// The hash of a stack that holds only a target of `node`.
    fn node_hash(node: &Arc<InternalNode>) -> u64 {
        let mut h = AHasher::default();
        h.write_usize(ptr_key(node));
        h.finish()
    }

    #[inline]
    fn hash(&self) -> u64 {
        self.hash
    }
    #[inline]
    fn len(&self) -> usize {
        self.stack.len()
    }
}

#[derive(Clone)]
struct RunEntryScope {
    function_layer_id: Arc<str>,
    local_variables: Arc<Mutex<AHashMap<String, Variable>>>,
}

impl RunEntryScope {
    fn new(function_layer_id: Arc<str>, board: &Board) -> flow_like_types::Result<Self> {
        let layer = board
            .layers
            .get(function_layer_id.as_ref())
            .ok_or_else(|| {
                anyhow!(
                    "Function layer {} for the run entry is missing",
                    function_layer_id
                )
            })?;
        Ok(Self {
            function_layer_id,
            local_variables: fresh_local_variable_scope(&layer.variables),
        })
    }

    fn applies_to(&self, node: &InternalNode) -> bool {
        node.function_layer_id() == Some(self.function_layer_id.as_ref())
    }

    async fn reset(&self) {
        for variable in self.local_variables.lock().await.values_mut() {
            let value = variable
                .default_value
                .as_ref()
                .map_or(Value::Null, |bytes| {
                    flow_like_types::json::from_slice(bytes).unwrap_or(Value::Null)
                });
            variable.value.lock().await.set(value);
        }
    }
}

pub type EventTrigger =
    Arc<dyn Fn(&InternalRun) -> BoxFuture<'_, flow_like_types::Result<()>> + Send + Sync>;

use std::sync::atomic::{AtomicBool, AtomicU64};

/// Cached immutable fields from Run to avoid locking during hot path execution
#[derive(Clone)]
pub struct RunMeta {
    pub executor_payment_auth: Option<ExecutorPaymentAuth>,
    pub executor_api_auth: Option<ExecutorApiAuth>,
    pub run_id: String,
    pub app_id: String,
    pub model_usage_app_id: Option<String>,
    pub board_id: String,
    pub board_dir: Path,
    pub sub: String,
    pub stream_state: bool,
    pub environment: ExecutionEnvironment,
    pub execution_mode: ExecutionMode,
    pub log_spill_threshold: usize,
    pub log_flush_interval: Duration,
    pub nodes_executed: Arc<AtomicU64>,
    pub elements: Arc<RwLock<ElementCache>>,
    pub resources: Arc<resources::RunResources>,
    /// Shadow/replay isolation: app storage, user store and app meta store are
    /// wrapped read-only for every context built from this run.
    pub shadow: bool,
}

impl RunMeta {
    pub fn increment_nodes_executed(&self) {
        self.nodes_executed.fetch_add(1, Ordering::Relaxed);
    }

    pub fn get_nodes_executed(&self) -> u64 {
        self.nodes_executed
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    pub(crate) fn has_byte_store(&self) -> bool {
        self.resources
            .get::<byte_store::ByteStore>(byte_store::BYTE_STORE_RESOURCE)
            .is_some()
    }
}

fn reset_execution_counters(
    nodes: &AHashMap<String, Arc<InternalNode>>,
    nodes_executed: &AtomicU64,
) {
    nodes_executed.store(0, Ordering::Relaxed);
    for node in nodes.values() {
        node.exec_calls.store(0, Ordering::Relaxed);
    }
}

fn stack_for_entry(
    nodes: &AHashMap<String, Arc<InternalNode>>,
    entry_node_id: &str,
) -> flow_like_types::Result<RunStack> {
    let node = nodes
        .get(entry_node_id)
        .cloned()
        .ok_or_else(|| anyhow!("Entry node {} not found", entry_node_id))?;
    if !node.can_seed_run() {
        return Err(anyhow!(
            "Node {} is inside a function layer and is not an entry node",
            entry_node_id
        ));
    }
    let mut stack = RunStack::with_capacity(1);
    stack.push(ExecutionTarget {
        node,
        through_pins: Vec::new(),
        parked: None,
    });
    Ok(stack)
}

fn model_usage_app_id_for_visibility(app_id: &str, visibility: &AppVisibility) -> Option<String> {
    match visibility {
        AppVisibility::Offline => None,
        _ => Some(app_id.to_string()),
    }
}

#[derive(Clone)]
pub struct InternalRun {
    pub run: Arc<Mutex<Run>>,
    pub nodes: Arc<AHashMap<String, Arc<InternalNode>>>,
    pub dependencies: AHashMap<String, Vec<Arc<InternalNode>>>,
    /// All pin instances of this run, in template arena order.
    pub pins: Arc<[Arc<InternalPin>]>,
    pub variables: Arc<Mutex<AHashMap<String, Variable>>>,
    pub cache: Arc<RwLock<AHashMap<String, Arc<dyn Cacheable>>>>,
    pub profile: Arc<Profile>,
    pub callback: InterComCallback,
    pub credentials: Option<Arc<SharedCredentials>>,
    pub token: Option<String>,
    pub oauth_tokens: Arc<AHashMap<String, OAuthToken>>,
    /// User context for this execution
    pub user_context: Option<UserExecutionContext>,
    /// Reply conduit to the run's client, shared by every context of this run.
    pub channel: Arc<dyn Channel>,
    resource_owner: Arc<resources::RunResourceOwner>,
    function_lookup: Arc<function_lookup::RunFunctionLookup>,
    template: Arc<CompiledRunTemplate>,
    /// The run's nodes in template order, as the plan indexes them.
    plan_nodes: Arc<[Arc<InternalNode>]>,
    plan: Option<Arc<plan_run::RunPlan>>,

    stack: Arc<RunStack>,
    /// Fresh Function-local variables for a directly selected layer entry.
    /// Ordinary CallFunction execution continues to create its own invocation
    /// scope and never uses this field.
    entry_scope: Option<RunEntryScope>,
    concurrency_limit: u64,
    cpus: usize,
    log_level: LogLevel,
    completion_callbacks: Arc<RwLock<Vec<EventTrigger>>>,
    /// Set to true when any node execution fails
    has_node_errors: Arc<AtomicBool>,
    log_flush_interval: Duration,
    cancellation_token: Option<CancellationToken>,
    cancellation_log_level: LogLevel,
    cancellation_log_message: String,

    // Cached immutable fields from Run to avoid locking
    pub meta: RunMeta,
    pub board: Arc<Board>,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone)]
pub struct RunPayload {
    pub id: String,
    pub payload: Option<Value>,
    /// Runtime-configured variables and secrets (for local execution).
    /// These override board variable defaults when present.
    #[serde(default)]
    pub runtime_variables: Option<std::collections::HashMap<String, Variable>>,
    /// When true (default), secret variables from runtime_variables are ignored
    /// unless they are also marked as runtime_configured.
    /// Set to false only for trusted local (desktop) execution.
    #[serde(default)]
    pub filter_secrets: Option<bool>,
}

/// Pick the value a variable runs with: caller-supplied runtime vars > event
/// overrides > the board default.
///
/// The two override channels layer rather than exclude each other. A
/// runtime_configured variable the caller did not supply still picks up the value
/// configured on the event, which is the only way a headless trigger (cron, rest,
/// mcp) can populate one — it has no user session to prompt.
///
/// Callers are untrusted, so with `filter_secrets` set they may only override
/// runtime_configured vars; secrets from them are ignored to prevent injection.
/// Event overrides are authored with WriteEvents permission, so they may
/// additionally carry secrets.
fn resolve_variable_override<'a>(
    variable_id: &str,
    board_variable: &'a Variable,
    runtime_variables: &'a std::collections::HashMap<String, Variable>,
    event_variables: &'a std::collections::HashMap<String, Variable>,
    filter_secrets: bool,
) -> &'a Variable {
    let allow_runtime_override =
        board_variable.runtime_configured || (board_variable.secret && !filter_secrets);
    let allow_event_override =
        board_variable.exposed || board_variable.runtime_configured || board_variable.secret;

    allow_runtime_override
        .then(|| runtime_variables.get(variable_id))
        .flatten()
        .or_else(|| {
            allow_event_override
                .then(|| event_variables.get(variable_id))
                .flatten()
        })
        .unwrap_or(board_variable)
}

/// The pins and nodes of one run, built from a shared template. Pin `i` is template pin `i`
/// and node `i` is template node `i`; only pins a node owns know their node, so layer
/// relay pins stay owner-less.
pub(crate) struct RunGraph {
    pub(crate) pins: Arc<[Arc<InternalPin>]>,
    pub(crate) nodes: Arc<[Arc<InternalNode>]>,
}

impl RunGraph {
    pub(crate) fn instantiate(template: &CompiledRunTemplate) -> Self {
        let links = Arc::new(RunLinks::new(template.link_layout.clone()));
        let pins: Arc<[Arc<InternalPin>]> = template
            .pins
            .iter()
            .enumerate()
            .map(|(index, tp)| {
                Arc::new(InternalPin::from_template(tp, links.clone(), index as u32))
            })
            .collect();
        links.link_pins(&pins);

        let nodes: Arc<[Arc<InternalNode>]> = template
            .nodes
            .iter()
            .enumerate()
            .map(|(plan_index, tn)| {
                let node_pins: Box<[Arc<InternalPin>]> = tn
                    .pins
                    .iter()
                    .map(|&arena_idx| pins[arena_idx as usize].clone())
                    .collect();
                let meta = NodeMeta {
                    id: tn.id.clone(),
                    name: tn.name.clone(),
                    is_pure: tn.is_pure,
                    can_seed_run: tn.can_seed_run,
                    function_layer_id: tn.function_layer_id.clone(),
                };
                Arc::new(InternalNode::from_trusted_parts(
                    tn.node.clone(),
                    meta,
                    node_pins,
                    tn.lookup.clone(),
                    tn.logic.clone(),
                    tn.only_offline,
                    plan_index as u32,
                ))
            })
            .collect();
        links.link_nodes(&nodes);

        Self { pins, nodes }
    }
}

impl InternalRun {
    #[allow(clippy::too_many_arguments)]
    pub async fn new(
        app_id: &str,
        board: Arc<Board>,
        event: Option<Event>,
        handler: &Arc<FlowLikeState>,
        profile: &Profile,
        payload: &RunPayload,
        stream_state: bool,
        callback: InterComCallback,
        credentials: Option<SharedCredentials>,
        token: Option<String>,
        oauth_tokens: std::collections::HashMap<String, OAuthToken>,
    ) -> flow_like_types::Result<Self> {
        Self::new_with_run_id(
            app_id,
            board,
            event,
            handler,
            profile,
            payload,
            stream_state,
            callback,
            credentials,
            token,
            oauth_tokens,
            None,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn new_with_run_id(
        app_id: &str,
        board: Arc<Board>,
        event: Option<Event>,
        handler: &Arc<FlowLikeState>,
        profile: &Profile,
        payload: &RunPayload,
        stream_state: bool,
        callback: InterComCallback,
        credentials: Option<SharedCredentials>,
        token: Option<String>,
        oauth_tokens: std::collections::HashMap<String, OAuthToken>,
        run_id: Option<String>,
    ) -> flow_like_types::Result<Self> {
        let registry = handler.node_registry.read().await.node_registry.clone();
        let template = Arc::new(CompiledRunTemplate::from_board(board, registry.as_ref())?);
        Self::from_template(
            app_id,
            template,
            event,
            handler,
            profile,
            payload,
            stream_state,
            callback,
            credentials,
            token,
            oauth_tokens,
            run_id,
            None,
        )
        .await
    }

    /// Construct a run from a shared compiled template. Topology, node logic,
    /// pin lookups and parsed defaults are reused from the template; only
    /// per-run state (pin values, variables, stack) is allocated here.
    #[allow(clippy::too_many_arguments)]
    pub async fn from_template(
        app_id: &str,
        template: Arc<CompiledRunTemplate>,
        event: Option<Event>,
        handler: &Arc<FlowLikeState>,
        profile: &Profile,
        payload: &RunPayload,
        stream_state: bool,
        callback: InterComCallback,
        credentials: Option<SharedCredentials>,
        token: Option<String>,
        oauth_tokens: std::collections::HashMap<String, OAuthToken>,
        run_id: Option<String>,
        channel: Option<Arc<dyn Channel>>,
    ) -> flow_like_types::Result<Self> {
        template.ensure_execution_environment(handler.execution_environment)?;
        let board = template.board.clone();
        let oauth_tokens: AHashMap<String, OAuthToken> = oauth_tokens.into_iter().collect();

        let before = Instant::now();
        let run_id = run_id.unwrap_or_else(create_id);
        // Local hosts (desktop, tests) answer in-process; remote executors pass the transport
        // channel built from their grant.
        let channel: Arc<dyn Channel> = match channel {
            Some(channel) => channel,
            None => InProcessChannel::register(run_id.clone(), MAX_TTL).await,
        };
        let execution_mode = ExecutionMode::from_event(event.as_ref());

        let run_index = handler.config.read().await.callbacks.run_index.clone();
        #[cfg(feature = "flow-runtime")]
        let (log_store, db, lance_write_options) = {
            let guard = handler.config.read().await;
            let log_store = guard.stores.log_store.clone();
            // Flushes connect through the run's Lance Session: it carries the
            // host's store registry and keeps caches instead of a default per connect.
            let session = handler.lance_session.clone();
            let db = guard.callbacks.build_logs_database.clone().map(
                |build| -> crate::credentials::LogsDbBuilder {
                    Arc::new(move |path: Path| build(path).session(session.clone()))
                },
            );
            let write_opts = guard.callbacks.lance_write_options.clone();
            tracing::debug!(
                has_log_store = log_store.is_some(),
                has_log_db = db.is_some(),
                "InternalRun: Reading log configuration from state"
            );
            (log_store, db, write_opts)
        };
        #[cfg(not(feature = "flow-runtime"))]
        let log_store = handler.config.read().await.stores.log_store.clone();

        // derive sub from token (JWT) or default to the local placeholder
        let sub_value = token
            .as_ref()
            .and_then(|t| extract_sub_from_jwt(t).ok())
            .unwrap_or_else(|| LOCAL_USER_SUB.to_string());

        let nodes_executed = Arc::new(AtomicU64::new(0));
        let elements = Arc::new(RwLock::new(ElementCache::from_payload(
            payload.payload.as_ref(),
        )));
        let resources = Arc::new(resources::RunResources::default());
        let log_flush_policy = LogFlushPolicy::from_env();
        let run = Run {
            executor_payment_auth: None,
            executor_api_auth: None,
            id: run_id.clone(),
            app_id: app_id.to_string(),
            model_usage_app_id: Some(app_id.to_string()),
            traces: vec![],
            status: RunStatus::Running,
            start: SystemTime::now(),
            end: SystemTime::now(),
            log_level: board.log_level,
            board: board.clone(),
            payload: Arc::new(payload.clone()),
            chat_model_selection: ChatModelSelection::from_payload(
                board.nodes.get(&payload.id).map(|node| node.name.as_str()),
                event.as_ref().map(|event| event.config.as_slice()),
                payload.payload.as_ref(),
            ),
            elements: elements.clone(),
            resources: resources.clone(),
            sub: sub_value.clone(),
            highest_log_level: LogLevel::Debug,
            log_initialized: false,
            logs: 0,
            stream_state,
            log_spill_threshold: log_flush_policy.spill_threshold,
            log_flush_interval: log_flush_policy.interval,
            nodes_executed: nodes_executed.clone(),
            shadow: false,

            event_id: event.as_ref().map(|e| e.id.clone()),
            event_version: event.as_ref().map(|e| {
                let (major, minor, patch) = e.event_version;
                format!("{}.{}.{}", major, minor, patch)
            }),

            visited_nodes: AHashMap::with_capacity(board.nodes.len()),
            last_visit: None,
            log_summary: LogSummaryBuilder::default(),
            log_retention: LogRetentionState::default(),
            log_store,
            run_index,
            #[cfg(feature = "flow-runtime")]
            log_db: db,
            #[cfg(feature = "flow-runtime")]
            lance_write_options,
            #[cfg(feature = "flow-runtime")]
            log_table: LogTableHandle::default(),
        };

        let run = Arc::new(Mutex::new(run));

        let dependencies = AHashMap::with_capacity(board.nodes.len());

        let event_variables = event
            .as_ref()
            .map(|e| e.variables.clone())
            .unwrap_or_default();

        // Extract runtime_variables from payload
        let runtime_variables = payload.runtime_variables.clone().unwrap_or_default();
        let filter_secrets = payload.filter_secrets.unwrap_or(true);

        let variables = Arc::new(Mutex::new({
            let mut map = AHashMap::with_capacity(template.variables.len());
            for tv in template.variables.iter() {
                let variable = resolve_variable_override(
                    &tv.variable.id,
                    &tv.variable,
                    &runtime_variables,
                    &event_variables,
                    filter_secrets,
                );

                // The board default was parsed once at template build; only
                // caller/event overrides still need a JSON parse.
                let uses_board_default = std::ptr::eq(variable, &tv.variable);
                let value = if uses_board_default {
                    tv.parsed_default.as_deref().cloned().unwrap_or(Value::Null)
                } else {
                    match &variable.default_value {
                        Some(bytes) => {
                            flow_like_types::json::from_slice::<Value>(bytes).unwrap_or(Value::Null)
                        }
                        None => Value::Null,
                    }
                };

                let mut var = variable.clone();
                if tv.variable.data_type == crate::flow::variable::VariableType::Geometry {
                    // The caller supplies the value; the board owns its Geometry contract.
                    var = tv.variable.clone();
                    // Stored null defaults are unset; explicit runtime values remain strict.
                    if (!uses_board_default && variable.default_value.is_some()) || !value.is_null()
                    {
                        var.validate_value(&value)?;
                    }
                }
                // Overrides supply values without weakening the board's privacy flags.
                var.secret |= tv.variable.secret;
                var.runtime_configured |= tv.variable.runtime_configured;
                var.value = Arc::new(VariableCell::declared(value, &var));
                map.insert(tv.variable.id.clone(), var);
            }
            map
        }));

        let RunGraph {
            pins,
            nodes: run_nodes,
        } = RunGraph::instantiate(&template);

        let mut nodes = AHashMap::with_capacity(template.nodes.len());
        let mut stack = RunStack::with_capacity(1);
        let mut entry_function_layer_id = None;

        for (tn, internal_node) in template.nodes.iter().zip(run_nodes.iter()) {
            if tn.can_seed_run && payload.id.as_str() == tn.id.as_ref() {
                stack.push(ExecutionTarget {
                    node: internal_node.clone(),
                    through_pins: vec![],
                    parked: None,
                });
                if tn.seeds_function_scope {
                    entry_function_layer_id = tn.function_layer_id.clone();
                }
            }

            nodes.insert(String::from(&*tn.id), internal_node.clone());
        }
        let entry_scope = entry_function_layer_id
            .map(|layer_id| RunEntryScope::new(layer_id, &board))
            .transpose()?;

        tracing::debug!(
            elapsed = ?before.elapsed(),
            nodes = nodes.len(),
            pins = pins.len(),
            "InternalRun::new completed"
        );

        let cache = Arc::new(RwLock::new(AHashMap::new()));
        let temporary_store = {
            let config = handler.config.read().await;
            config.stores.temporary_store.clone()
        };
        if let Some(temporary_store) = temporary_store {
            let cacheable_store: Arc<dyn Cacheable> = Arc::new(temporary_store);
            cache
                .write()
                .await
                .insert(REQUEST_FILES_STORE_REF.to_string(), cacheable_store);
        }

        let nodes = Arc::new(nodes);
        let function_lookup = Arc::new(function_lookup::RunFunctionLookup::new(
            template.function_topology.clone(),
            pins.clone(),
            &nodes,
        ));
        resources.get_or_insert_with(function_lookup::FUNCTION_LOOKUP_RESOURCE, || {
            function_lookup.clone()
        })?;

        let mut internal_run = InternalRun {
            run,
            nodes,
            pins,
            variables,
            cache,
            stack: Arc::new(stack),
            entry_scope,
            concurrency_limit: 128_000,
            cpus: num_cpus::get().max(4) * 4,
            callback,
            credentials: credentials.map(Arc::new),
            token,
            oauth_tokens: Arc::new(oauth_tokens),
            dependencies,
            log_level: board.log_level,
            profile: Arc::new(profile.clone()),
            completion_callbacks: Arc::new(RwLock::new(vec![])),
            user_context: None,
            channel,
            resource_owner: Arc::new(resources::RunResourceOwner(resources.clone())),
            function_lookup,
            template,
            plan_nodes: run_nodes,
            plan: None,
            has_node_errors: Arc::new(AtomicBool::new(false)),
            log_flush_interval: log_flush_policy.interval,
            cancellation_token: None,
            cancellation_log_level: LogLevel::Fatal,
            cancellation_log_message: "Run cancelled".to_string(),
            // Cached immutable fields from Run
            meta: RunMeta {
                executor_payment_auth: None,
                executor_api_auth: None,
                run_id: run_id.clone(),
                app_id: app_id.to_string(),
                model_usage_app_id: Some(app_id.to_string()),
                board_id: board.id.clone(),
                board_dir: board.board_dir.clone(),
                sub: sub_value.clone(),
                stream_state,
                // Inherit the state's environment so a run built on a
                // server-side state is `Server` even if the entry point never
                // calls `set_execution_environment` — the gates in nodes and
                // host functions must not fail open by omission.
                environment: handler.execution_environment,
                execution_mode,
                log_spill_threshold: log_flush_policy.spill_threshold,
                log_flush_interval: log_flush_policy.interval,
                nodes_executed,
                elements,
                resources,
                shadow: false,
            },
            board: board.clone(),
        };
        internal_run.set_execution_engine(plan_run::ExecutionEngine::from_env());
        Ok(internal_run)
    }

    /// Which engine runs this run's nodes. Call before `execute`.
    pub fn set_execution_engine(&mut self, engine: plan_run::ExecutionEngine) {
        self.plan = match engine {
            plan_run::ExecutionEngine::Interpreter => None,
            plan_run::ExecutionEngine::Plan => Some(Arc::new(plan_run::RunPlan::new(
                self.template.plan().clone(),
                self.plan_nodes.clone(),
                self.pins.clone(),
                self.variables.clone(),
                self.frame_variables(),
            ))),
        };
    }

    /// The value cells of the template's variables, in template order: the slots the plan
    /// binds. Empty, so every op looks variables up by id, while the scope is locked or
    /// lacks one of them.
    fn frame_variables(&self) -> Box<[Arc<VariableCell>]> {
        let Ok(variables) = self.variables.try_lock() else {
            return Box::default();
        };
        self.template
            .variables
            .iter()
            .map(|declared| {
                variables
                    .get(&declared.variable.id)
                    .map(|variable| variable.value.clone())
            })
            .collect::<Option<_>>()
            .unwrap_or_default()
    }

    pub fn execution_engine(&self) -> plan_run::ExecutionEngine {
        match self.plan {
            Some(_) => plan_run::ExecutionEngine::Plan,
            None => plan_run::ExecutionEngine::Interpreter,
        }
    }

    pub async fn set_log_flush_policy(
        &mut self,
        flush_interval: Duration,
        spill_threshold: usize,
    ) -> flow_like_types::Result<()> {
        let flush_interval = if flush_interval.is_zero() {
            DEFAULT_RUN_LOG_FLUSH_INTERVAL
        } else {
            flush_interval
        };

        let spill_threshold = spill_threshold.max(1);
        let mut run = lock_with_timeout(self.run.as_ref(), "set_log_flush_policy").await?;
        run.log_spill_threshold = spill_threshold;
        run.log_flush_interval = flush_interval;
        self.log_flush_interval = flush_interval;
        self.meta.log_spill_threshold = spill_threshold;
        self.meta.log_flush_interval = self.log_flush_interval;

        Ok(())
    }

    pub async fn set_executor_payment_auth(&mut self, auth: ExecutorPaymentAuth) {
        self.run.lock().await.executor_payment_auth = Some(auth.clone());
        self.meta.executor_payment_auth = Some(auth);
    }

    pub async fn set_executor_api_auth(&mut self, auth: ExecutorApiAuth) {
        self.run.lock().await.executor_api_auth = Some(auth.clone());
        self.meta.executor_api_auth = Some(auth);
    }

    pub fn set_cancellation_token(&mut self, token: CancellationToken) {
        self.cancellation_token = Some(token);
    }

    pub fn set_cancellation_log(&mut self, message: impl Into<String>, level: LogLevel) {
        self.cancellation_log_message = message.into();
        self.cancellation_log_level = level;
    }

    pub fn set_execution_environment(&mut self, environment: ExecutionEnvironment) {
        self.meta.environment = environment;
    }

    pub fn set_execution_mode(&mut self, mode: ExecutionMode) {
        self.meta.execution_mode = mode;
    }

    /// Configure hosted-model usage attribution from the app's persisted visibility.
    /// Offline app IDs only exist locally and must not be authorized as cloud app IDs.
    pub async fn set_usage_attribution_from_visibility(&mut self, visibility: &AppVisibility) {
        let app_id = model_usage_app_id_for_visibility(&self.meta.app_id, visibility);
        {
            let mut run = self.run.lock().await;
            run.model_usage_app_id = app_id.clone();
        }
        self.meta.model_usage_app_id = app_id;
    }

    /// Set the user execution context for this run
    pub fn set_user_context(&mut self, user_context: UserExecutionContext) {
        self.user_context = Some(user_context);
    }

    /// Override the execution subject after the transport token has been
    /// verified. This keeps PAT-backed runs tied to the executor JWT subject.
    pub async fn set_execution_sub(&mut self, sub: String) {
        {
            let mut run = self.run.lock().await;
            run.sub = sub.clone();
        }
        self.meta.sub = sub;
    }

    /// Mark the run as a shadow/replay run: every execution context built from
    /// it wraps app storage, user store and app meta store read-only.
    pub async fn set_shadow(&mut self, shadow: bool) {
        {
            let mut run = self.run.lock().await;
            run.shadow = shadow;
        }
        self.meta.shadow = shadow;
    }

    pub async fn set_log_retention(&mut self, retention: LogRetention) {
        self.run.lock().await.log_retention.retention = retention;
    }

    /// Set the user execution context for offline/local execution
    pub fn set_offline_user_context(&mut self) {
        self.user_context = Some(UserExecutionContext::offline());
    }

    /// Set the user execution context for a run with no server-side role to
    /// consult — an offline app, or a signed-out session — adopting the run's
    /// subject. Those runs are owner-equivalent. Signed-in runs keep the
    /// caller's identity; unauthenticated ones fall back to the offline
    /// placeholder. Call after any subject override so the context matches the
    /// run.
    pub async fn set_local_user_context(&mut self) {
        let sub = self.run.lock().await.sub.clone();
        self.user_context = Some(UserExecutionContext::local(sub));
    }

    /// Set the context for a hosted app whose role could not be resolved. The
    /// run keeps its subject but carries no permissions, so a permission gate
    /// fails closed instead of silently passing as owner.
    pub async fn set_unresolved_user_context(&mut self) {
        let sub = self.run.lock().await.sub.clone();
        self.user_context = Some(UserExecutionContext::new(sub));
    }

    /// Adopt an identity resolved against the hub. Sets the run subject as well
    /// as the context so the two identity channels agree: storage paths, WASM
    /// nodes and `Get Executing User` all name the same subject. Used by local
    /// runs of hosted apps, where the role has to come from the server rather
    /// than being assumed.
    pub async fn set_resolved_user_context(&mut self, user_context: UserExecutionContext) {
        if !user_context.sub.is_empty() {
            self.set_execution_sub(user_context.sub.clone()).await;
        }
        self.user_context = Some(user_context);
    }

    /// Get the user execution context if available
    pub fn user_context(&self) -> Option<&UserExecutionContext> {
        self.user_context.as_ref()
    }

    // Reuse the same run, but reset the states
    pub async fn fork(&mut self) -> flow_like_types::Result<()> {
        if self.stack.len() != 0 {
            return Err(flow_like_types::anyhow!(
                "Cannot fork a run that is not finished"
            ));
        }

        let entry_node_id = {
            let run = lock_with_timeout(self.run.as_ref(), "run_fork_entry").await?;
            run.payload.id.clone()
        };
        let next_stack = stack_for_entry(&self.nodes, &entry_node_id)?;

        // Fork can reuse compiled topology and a run ID, but never live package state.
        self.meta.resources.shutdown().await;
        let resources = Arc::new(resources::RunResources::default());
        resources.get_or_insert_with(function_lookup::FUNCTION_LOOKUP_RESOURCE, || {
            self.function_lookup.clone()
        })?;

        self.cache.write().await.clear();
        self.stack = Arc::new(next_stack);
        self.concurrency_limit = 128_000;
        self.has_node_errors.store(false, Ordering::Relaxed);
        reset_execution_counters(&self.nodes, &self.meta.nodes_executed);
        {
            let mut run = lock_with_timeout(self.run.as_ref(), "run_fork").await?;
            run.resources = resources.clone();
            run.status = RunStatus::Running;
            run.traces.clear();
            run.last_visit = None;
            run.visited_nodes.clear();
            run.logs = 0;
            run.log_retention.reset();
            run.highest_log_level = LogLevel::Debug;
            run.log_initialized = false;
            run.start = SystemTime::now();
            run.end = SystemTime::now();
        }
        self.meta.resources = resources.clone();
        self.resource_owner = Arc::new(resources::RunResourceOwner(resources));
        for node in self.nodes.values() {
            for pin in node.pins.iter() {
                // Reset is async but pin access is lock-free
                pin.reset().await;
            }
        }
        for variable in self.variables.lock().await.values_mut() {
            let default = variable.default_value.as_ref();
            let value = default.map_or(Value::Null, |v| {
                flow_like_types::json::from_slice(v).unwrap()
            });
            variable.value.lock().await.set(value);
        }
        if let Some(entry_scope) = &self.entry_scope {
            entry_scope.reset().await;
        }
        if let Some(plan) = &self.plan {
            plan.reset_visits();
        }

        Ok(())
    }

    async fn step_parallel(
        &mut self,
        stack: Arc<RunStack>,
        handler: &Arc<FlowLikeState>,
        log_level: LogLevel,
        stage: ExecutionStage,
    ) {
        let variables = &self.variables;
        let cache = &self.cache;
        let dependencies = &self.dependencies;
        let run = self.run.clone();
        let profile = self.profile.clone();
        let concurrency_limit = self.concurrency_limit;
        let callback = self.callback.clone();
        let meta = self.meta.clone();
        let user_context = self.user_context.clone();
        let has_node_errors = self.has_node_errors.clone();
        let cancellation_token = self.cancellation_token.clone();
        let cancellation_log_level = self.cancellation_log_level;
        let cancellation_log_message = self.cancellation_log_message.clone();
        let entry_scope = self.entry_scope.clone();

        let new_stack = futures::stream::iter(stack.stack.clone())
            .map(|target| {
                let handler = handler.clone();
                let run = run.clone();
                let meta = meta.clone();
                let profile = profile.clone();
                let callback = callback.clone();
                let stage = stage.clone();
                let completion_callbacks = self.completion_callbacks.clone();
                let credentials = self.credentials.clone();
                let token = self.token.clone();
                let nodes = self.nodes.clone();
                let oauth_tokens = self.oauth_tokens.clone();
                let channel = self.channel.clone();
                let user_context = user_context.clone();
                let has_node_errors = has_node_errors.clone();
                let cancellation_token = cancellation_token.clone();
                let cancellation_log_message = cancellation_log_message.clone();
                let entry_scope = entry_scope.clone();
                let plan = self.plan.clone();

                async move {
                    step_core(
                        nodes,
                        target,
                        concurrency_limit,
                        &handler,
                        &run,
                        &meta,
                        entry_scope,
                        variables,
                        cache,
                        log_level,
                        stage,
                        dependencies,
                        &profile,
                        &callback,
                        &completion_callbacks,
                        credentials,
                        token,
                        oauth_tokens,
                        channel,
                        user_context,
                        cancellation_token,
                        cancellation_log_level,
                        cancellation_log_message,
                        &has_node_errors,
                        plan,
                        true,
                        DriveMode::Nested,
                    )
                    .await
                }
            })
            .buffer_unordered(self.cpus)
            .fold(
                (RunStack::with_capacity(stack.stack.len()), Vec::new()),
                |mut acc: (RunStack, Vec<Trace>), result| async move {
                    if let Ok((inner_iter, traces)) = result {
                        for node in inner_iter {
                            acc.0.push(node);
                        }
                        acc.1.extend(traces);
                    }
                    acc
                },
            )
            .await;

        // Merge all collected traces in one lock acquisition
        if !new_stack.1.is_empty()
            && let Ok(mut run_locked) =
                lock_with_timeout(self.run.as_ref(), "run_traces_batch_merge").await
        {
            run_locked.extend_traces(new_stack.1);
        }

        self.stack = Arc::new(new_stack.0);
    }

    /// Runs the stack's one target. With `batch`, runs on through the single successors the
    /// plan steps inline, as the run loop would one step at a time, and stops wherever the
    /// loop would act on the stack: a step that left it unchanged, a cancelled run. Returns
    /// the hash of the stack the last step consumed.
    async fn step_single(
        &mut self,
        stack: Arc<RunStack>,
        handler: &Arc<FlowLikeState>,
        log_level: LogLevel,
        stage: ExecutionStage,
        batch: bool,
    ) -> u64 {
        let mut target = stack.stack.first().cloned().unwrap();
        let mut consumed = stack.hash();
        let mut traces = Vec::new();
        let mut steps = 0;
        let successors = loop {
            let Some((successors, step_traces, last)) = self.step_inline(&target, log_level, batch)
            else {
                break self
                    .step_generic(target, handler, log_level, stage, &mut traces, batch)
                    .await;
            };
            consumed = last;
            steps += 1;
            if traces.is_empty() {
                traces = step_traces;
            } else {
                traces.extend(step_traces);
            }
            if !batch || steps == MAX_BATCHED_STEPS || successors.len() != 1 {
                break Some(successors);
            }
            let next_hash = RunStack::target_hash(&successors[0]);
            if next_hash == consumed || self.is_cancelled() {
                break Some(successors);
            }
            consumed = next_hash;
            target = successors.into_iter().next().expect("one successor");
        };

        let mut new_stack = RunStack::with_capacity(stack.len());
        for node in successors.into_iter().flatten() {
            new_stack.push(node);
        }
        // Merge traces in one lock acquisition
        if !traces.is_empty()
            && let Ok(mut run_locked) =
                lock_with_timeout(self.run.as_ref(), "run_traces_single_merge").await
        {
            run_locked.extend_traces(traces);
        }

        self.stack = Arc::new(new_stack);
        consumed
    }

    fn is_cancelled(&self) -> bool {
        self.cancellation_token
            .as_ref()
            .is_some_and(CancellationToken::is_cancelled)
    }

    /// `step_core`'s inline step of `target`, with the execution count it keeps, and the
    /// hash of the stack its last activation consumed. With `fuse`, a fused update steps on
    /// through its variable write, which is then that last activation. `None`, the count
    /// untouched, when the step needs `step_core`.
    fn step_inline(
        &self,
        target: &ExecutionTarget,
        log_level: LogLevel,
        fuse: bool,
    ) -> Option<(Vec<ExecutionTarget>, Vec<Trace>, u64)> {
        let plan = self.plan.as_deref()?;
        if target.parked.is_some()
            || log_level <= LogLevel::Debug
            || self.meta.stream_state
            || self.is_cancelled()
        {
            return None;
        }
        let calls = &target.node.exec_calls;
        if calls.fetch_add(1, Ordering::Relaxed) >= self.concurrency_limit {
            calls.fetch_sub(1, Ordering::Relaxed);
            return None;
        }
        let entry_scope = self
            .entry_scope
            .as_ref()
            .filter(|scope| scope.applies_to(&target.node));
        let local_variables = entry_scope.map(|scope| scope.local_variables.as_ref());
        let scope = inline::InlineScope::new(
            log_level,
            self.meta.log_spill_threshold,
            self.meta.log_flush_interval,
            self.meta.has_byte_store(),
        );
        let fused = fuse
            .then(|| plan.fused_write(&target.node))
            .flatten()
            .filter(|write| {
                let applies = |scope: &RunEntryScope| scope.applies_to(write);
                self.entry_scope.as_ref().is_some_and(applies) == entry_scope.is_some()
            });
        let step = fused
            .and_then(|write| {
                let (successors, traces) = plan.step_fused(
                    &target.node,
                    &self.variables,
                    local_variables,
                    scope,
                    &self.meta.nodes_executed,
                    self.concurrency_limit,
                )?;
                Some((successors, traces, RunStack::node_hash(write)))
            })
            .or_else(|| {
                let (successors, traces) = plan.step_inline(
                    &target.node,
                    &self.variables,
                    local_variables,
                    scope,
                    &self.meta.nodes_executed,
                )?;
                Some((successors, traces, RunStack::target_hash(target)))
            });
        if step.is_none() {
            calls.fetch_sub(1, Ordering::Relaxed);
        }
        step
    }

    /// `target` through `step_core` without its inline step, which [`Self::step_inline`]
    /// tried. Its traces join `traces`; `None` when the step failed. With `batch` a driving
    /// node drives its chains inside its `run`; without, each step runs one unit of its
    /// frames.
    async fn step_generic(
        &self,
        target: ExecutionTarget,
        handler: &Arc<FlowLikeState>,
        log_level: LogLevel,
        stage: ExecutionStage,
        traces: &mut Vec<Trace>,
        batch: bool,
    ) -> Option<Vec<ExecutionTarget>> {
        let (successors, step_traces) = step_core(
            self.nodes.clone(),
            target,
            self.concurrency_limit,
            handler,
            &self.run,
            &self.meta,
            self.entry_scope.clone(),
            &self.variables,
            &self.cache,
            log_level,
            stage,
            &self.dependencies,
            &self.profile,
            &self.callback,
            &self.completion_callbacks,
            self.credentials.clone(),
            self.token.clone(),
            self.oauth_tokens.clone(),
            self.channel.clone(),
            self.user_context.clone(),
            self.cancellation_token.clone(),
            self.cancellation_log_level,
            self.cancellation_log_message.clone(),
            &self.has_node_errors,
            self.plan.clone(),
            false,
            if batch {
                DriveMode::Nested
            } else {
                DriveMode::Units
            },
        )
        .await
        .ok()?;
        traces.extend(step_traces);
        Some(successors)
    }

    /// One step of the run, or with `batch` the inline steps that follow it alone. Returns
    /// the hash of the stack the last step consumed.
    async fn step(&mut self, handler: Arc<FlowLikeState>, batch: bool) -> u64 {
        let start = Instant::now();

        // Use cached values instead of locking Run
        let stage = self.board.stage.clone();
        let log_level = self.log_level;
        let stack = self.stack.clone();

        let consumed = match stack.len() {
            1 => {
                self.step_single(stack, &handler, log_level, stage, batch)
                    .await
            }
            _ => {
                let consumed = stack.hash();
                self.step_parallel(stack, &handler, log_level, stage).await;
                consumed
            }
        };

        tracing::debug!(elapsed = ?start.elapsed(), "InternalRun::step completed");
        consumed
    }

    pub async fn execute(&mut self, handler: Arc<FlowLikeState>) -> Option<LogMeta> {
        let (meta, pending) = self.execute_deferred(handler).await;
        match pending.persist().await {
            Ok(()) => meta,
            Err(err) => {
                eprintln!("[Error] flushing logs (final): {:?}", err);
                None
            }
        }
    }

    pub async fn execute_deferred(
        &mut self,
        handler: Arc<FlowLikeState>,
    ) -> (Option<LogMeta>, PendingRunLogs) {
        let resources = self.meta.resources.clone();
        let mut resource_guard = resources::AbortResourcesOnDrop::new(&resources);
        let start = Instant::now();
        let flush_interval = self.log_flush_interval;

        {
            match lock_with_timeout(self.run.as_ref(), "run_start").await {
                Ok(mut run) => {
                    run.start = SystemTime::now();
                }
                Err(err) => {
                    eprintln!("[Error] {}", err);
                }
            }
        }

        // Spawn background flush task for long-running nodes
        let run_clone = self.run.clone();
        let flush_cancel = CancellationToken::new();
        // A dropped execution future must also release the flush task's run snapshot.
        let _flush_cancel_on_drop = flush_cancel.clone().drop_guard();
        let flush_task = flow_like_types::tokio::spawn(flush_run_periodically(
            run_clone,
            flush_interval,
            flush_cancel.clone(),
        ));

        let mut current_stack_len = self.stack.len();
        let mut errored = false;

        while current_stack_len > 0 {
            let consumed = if let Some(token) = self.cancellation_token.clone() {
                flow_like_types::tokio::select! {
                    biased;
                    _ = token.cancelled() => break,
                    consumed = self.step(handler.clone(), true) => consumed,
                }
            } else {
                self.step(handler.clone(), true).await
            };

            current_stack_len = self.stack.len();
            if self.stack.hash() == consumed {
                errored = true;
                tracing::warn!("Execution stopped because the stack did not change");
                match lock_with_timeout(self.run.as_ref(), "run_stack_unchanged").await {
                    Ok(mut run) => {
                        let mut trace = Trace::new("system");
                        trace.logs.push(LogMessage::new(
                            "Execution stopped because the same nodes were scheduled again without progress",
                            LogLevel::Error,
                            None,
                        ));
                        trace.finish();
                        run.push_trace(trace);
                    }
                    Err(err) => {
                        eprintln!("[Error] {}", err);
                    }
                }
                break;
            }
        }

        // Check if any node reported an error during execution
        if self.has_node_errors.load(Ordering::Relaxed) {
            errored = true;
        }
        let cancelled = self
            .cancellation_token
            .as_ref()
            .is_some_and(|token| token.is_cancelled());
        if cancelled {
            resources.abort();
        }
        let cancellation_log_level = self.cancellation_log_level;
        let cancellation_log_message = self.cancellation_log_message.clone();

        // Stop background flush task
        flush_cancel.cancel();
        let _ = flush_task.await;

        if self.trigger_completion_callbacks().await {
            // Completion callbacks persist buffered data and other final
            // side-effects. Reporting Success after one fails hides data loss
            // from callers, so include callback failures in final run status.
            errored = true;
        }
        stream_prune_detached(&self.cache, &self.callback).await;
        self.drop_nodes().await;
        resources.shutdown().await;
        resource_guard.disarm();

        let deferred = {
            let prepared: Option<PreparedFlush> =
                match lock_with_timeout(self.run.as_ref(), "run_finalize").await {
                    Ok(mut run) => {
                        run.end = SystemTime::now();
                        run.status = if cancelled {
                            RunStatus::Stopped
                        } else if errored {
                            RunStatus::Failed
                        } else {
                            RunStatus::Success
                        };
                        if cancelled {
                            if cancellation_log_level > run.highest_log_level {
                                run.highest_log_level = cancellation_log_level;
                            }
                            let cancel_log = LogMessage::new(
                                &cancellation_log_message,
                                cancellation_log_level,
                                None,
                            );
                            run.push_terminal_log(cancel_log, Arc::from("system"));
                        }
                        match run.prepare_flush(true) {
                            Ok(prepared) => prepared,
                            Err(err) => {
                                eprintln!("[Error] preparing logs (final): {:?}", err);
                                None
                            }
                        }
                    }
                    Err(err) => {
                        eprintln!("[Error] {}", err);
                        None
                    }
                };

            let meta = prepared.as_ref().and_then(PreparedFlush::meta);
            (
                meta,
                PendingRunLogs {
                    prepared,
                    run: self.run.clone(),
                },
            )
        };

        tracing::debug!(elapsed = ?start.elapsed(), "InternalRun::execute completed");

        deferred
    }

    pub async fn debug_step(&mut self, handler: Arc<FlowLikeState>) -> bool {
        let resources = self.meta.resources.clone();
        let mut resource_guard = resources::AbortResourcesOnDrop::new(&resources);
        let stack_hash = self.stack.hash();
        if self.stack.len() == 0 {
            resources.shutdown().await;
            match lock_with_timeout(self.run.as_ref(), "run_debug_step_success").await {
                Ok(mut run) => {
                    run.end = SystemTime::now();
                    run.status = RunStatus::Success;
                }
                Err(err) => {
                    eprintln!("[Error] {}", err);
                }
            }
            return false;
        }

        if let Some(token) = self.cancellation_token.clone() {
            flow_like_types::tokio::select! {
                biased;
                _ = token.cancelled() => {
                    resources.shutdown().await;
                    if let Ok(mut run) = lock_with_timeout(self.run.as_ref(), "run_debug_cancel").await {
                        run.end = SystemTime::now();
                        run.status = RunStatus::Stopped;
                    }
                    return false;
                }
                _ = self.step(handler.clone(), false) => {}
            }
        } else {
            self.step(handler.clone(), false).await;
        }

        if self.stack.len() == 0 {
            resources.shutdown().await;
            match lock_with_timeout(self.run.as_ref(), "run_debug_step_success").await {
                Ok(mut run) => {
                    run.end = SystemTime::now();
                    run.status = RunStatus::Success;
                }
                Err(err) => {
                    eprintln!("[Error] {}", err);
                }
            }
            return false;
        }

        let new_stack_hash = self.stack.hash();
        if new_stack_hash == stack_hash {
            resources.shutdown().await;
            match lock_with_timeout(self.run.as_ref(), "run_debug_step_failed").await {
                Ok(mut run) => {
                    run.end = SystemTime::now();
                    run.status = RunStatus::Failed;
                }
                Err(err) => {
                    eprintln!("[Error] {}", err);
                }
            }
            return false;
        }

        resource_guard.disarm();
        true
    }

    pub async fn get_run(&self) -> Run {
        self.run.lock().await.clone()
    }

    pub async fn get_traces(&self) -> Vec<Trace> {
        self.run.lock().await.traces.clone()
    }

    pub async fn get_status(&self) -> RunStatus {
        self.run.lock().await.status.clone()
    }

    /// Records an error discovered after the originating node context has
    /// finished, such as a deferred database flush failure.
    pub async fn log_node_error(&self, node_id: &str, operation_id: Option<String>, message: &str) {
        self.run
            .lock()
            .await
            .push_node_log(node_id, operation_id, message, LogLevel::Error);
    }

    /// Records a best-effort operation warning after the originating node context has
    /// finished. Unlike an error returned from a completion callback, this does not fail
    /// the run.
    pub async fn log_node_warning(
        &self,
        node_id: &str,
        operation_id: Option<String>,
        message: &str,
    ) {
        if LogLevel::Warn >= self.log_level {
            self.run
                .lock()
                .await
                .push_node_log(node_id, operation_id, message, LogLevel::Warn);
        }
    }

    /// Runs every completion callback and reports whether any failed.
    ///
    /// Callbacks belong to one execution. Drain them before awaiting so a
    /// callback cannot deadlock by interacting with the registry itself and
    /// forked runs do not retain already-completed hooks.
    async fn trigger_completion_callbacks(&self) -> bool {
        let callbacks = {
            let mut callbacks = self.completion_callbacks.write().await;
            std::mem::take(&mut *callbacks)
        };
        let mut failed = false;
        for callback in callbacks {
            if let Err(err) = callback(self).await {
                failed = true;
                eprintln!("[Error] executing completion callback: {:?}", err);
            }
        }
        failed
    }

    async fn drop_nodes(&self) {
        let all_nodes = self.nodes.values();
        for node in all_nodes {
            node.logic.on_drop().await;
        }
    }

    // ONLY CALL THIS IF WE ARE BEING CANCELLED
    pub async fn flush_logs_cancelled(&mut self) -> flow_like_types::Result<Option<LogMeta>> {
        self.meta.resources.shutdown().await;
        let prepared = {
            let mut run = lock_with_timeout(self.run.as_ref(), "run_cancel").await?;
            run.highest_log_level = LogLevel::Fatal;
            run.status = RunStatus::Stopped;
            run.end = SystemTime::now();

            let cancel_log = LogMessage::new("Run cancelled", LogLevel::Fatal, None);
            let fallback = run.any_visited_node();
            run.push_terminal_log(cancel_log, fallback);

            run.prepare_flush(true)?
        };

        if let Some(prepared) = prepared {
            let result = prepared.write().await?;
            if result.created_table {
                let mut run = lock_with_timeout(self.run.as_ref(), "run_cancel_mark").await?;
                run.log_initialized = true;
            }
            Ok(result.meta)
        } else {
            Ok(None)
        }
    }
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone)]
pub enum RunStatus {
    Running,
    Success,
    Failed,
    Stopped,
}

#[allow(clippy::too_many_arguments)]
async fn step_core(
    nodes: Arc<AHashMap<String, Arc<InternalNode>>>,
    target: ExecutionTarget,
    concurrency_limit: u64,
    handler: &Arc<FlowLikeState>,
    run: &Arc<Mutex<Run>>,
    run_meta: &RunMeta,
    entry_scope: Option<RunEntryScope>,
    variables: &Arc<Mutex<AHashMap<String, Variable>>>,
    cache: &Arc<RwLock<AHashMap<String, Arc<dyn Cacheable>>>>,
    log_level: LogLevel,
    stage: ExecutionStage,
    dependencies: &AHashMap<String, Vec<Arc<InternalNode>>>,
    profile: &Arc<Profile>,
    callback: &InterComCallback,
    completion_callbacks: &Arc<RwLock<Vec<EventTrigger>>>,
    credentials: Option<Arc<SharedCredentials>>,
    token: Option<String>,
    oauth_tokens: Arc<AHashMap<String, OAuthToken>>,
    channel: Arc<dyn Channel>,
    user_context: Option<UserExecutionContext>,
    cancellation_token: Option<CancellationToken>,
    cancellation_log_level: LogLevel,
    cancellation_log_message: String,
    has_node_errors: &Arc<AtomicBool>,
    plan: Option<Arc<plan_run::RunPlan>>,
    try_inline: bool,
    drive: DriveMode,
) -> flow_like_types::Result<(Vec<ExecutionTarget>, Vec<Trace>)> {
    let saved = match &target.parked {
        Some(parked) => {
            let taken = parked
                .frames
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take();
            match taken {
                Some(Parked::Live(frames)) => {
                    return Ok(drive_frames(target, frames, drive, has_node_errors).await);
                }
                Some(Parked::Saved(saved)) => Some(saved),
                None => {
                    let message = format!(
                        "Node '{}' is parked, but another step holds its frames",
                        target.node.node_name()
                    );
                    return Ok(failed_step(&target.node, &message, has_node_errors));
                }
            }
        }
        None => None,
    };

    // Check Node State and Validate Execution Count (to stop infinite loops)
    if saved.is_none() {
        let calls_before = target.node.exec_calls.fetch_add(1, Ordering::Relaxed);
        if calls_before >= concurrency_limit {
            let message = format!(
                "Concurrency limit of {} executions reached for node '{}' [{}]; stopping to break a possible infinite loop",
                concurrency_limit,
                target.node.node_name(),
                target.node.node_id()
            );
            return Ok(failed_step(&target.node, &message, has_node_errors));
        }
    }

    if try_inline
        && saved.is_none()
        && let Some(plan) = plan.as_deref()
        && log_level > LogLevel::Debug
        && !run_meta.stream_state
        && !cancellation_token
            .as_ref()
            .is_some_and(CancellationToken::is_cancelled)
    {
        let local_variables = entry_scope
            .as_ref()
            .filter(|scope| scope.applies_to(&target.node))
            .map(|scope| scope.local_variables.clone());
        if let Some(step) = plan.step_inline(
            &target.node,
            variables,
            local_variables.as_deref(),
            inline::InlineScope::new(
                log_level,
                run_meta.log_spill_threshold,
                run_meta.log_flush_interval,
                run_meta.has_byte_store(),
            ),
            &run_meta.nodes_executed,
        ) {
            return Ok(step);
        }
    }

    let weak_run = Arc::downgrade(run);
    // Use with_meta to avoid locking Run
    let mut context = ExecutionContext::with_meta(
        nodes,
        &weak_run,
        run_meta,
        handler,
        &target.node,
        variables,
        cache,
        log_level,
        stage.clone(),
        profile.clone(),
        callback.clone(),
        completion_callbacks.clone(),
        credentials,
        token,
        oauth_tokens,
        Some(channel),
    )
    .await;
    if let Some(entry_scope) = entry_scope.filter(|scope| scope.applies_to(&target.node)) {
        context.local_variables = Some(entry_scope.local_variables);
    }
    context.user_context = user_context;
    context.plan = plan;
    if let Some(token) = cancellation_token {
        context.set_cancellation_token(token);
    }
    context.started_by = if target.through_pins.is_empty() {
        None
    } else {
        Some(target.through_pins.clone())
    };

    if context.is_cancelled() {
        context.log_message(&cancellation_log_message, cancellation_log_level);
        has_node_errors.store(true, Ordering::Relaxed);
        let traces = context.take_traces();
        return Ok((Vec::new(), traces));
    }

    context.drive_frames = drive == DriveMode::Units;
    if let Some(saved) = saved {
        return Ok(match Frames::restore(Box::new(context), &saved) {
            Ok(frames) => drive_frames(target, frames, drive, has_node_errors).await,
            Err(error) => {
                let message = format!(
                    "Node '{}' could not resume from its checkpoint: {error:?}",
                    target.node.node_name()
                );
                failed_step(&target.node, &message, has_node_errors)
            }
        });
    }
    let mut guard = None;
    let outcome = if USE_DEPENDENCY_GRAPH {
        InternalNode::trigger_with_dependencies(&mut context, &mut guard, false, dependencies).await
    } else {
        match InternalNode::trigger_node(&mut context, &mut guard).await {
            Ok(Triggered::Parked) => {
                let frames = Frames::park(Box::new(context), guard);
                if drive == DriveMode::Units {
                    return Ok((vec![park(target, frames)], Vec::new()));
                }
                return Ok(drive_frames(target, frames, drive, has_node_errors).await);
            }
            triggered => triggered.map(|_| ()),
        }
    };
    Ok(finish_step(&target, context, outcome, has_node_errors).await)
}

/// How a run step treats a node that drives exec chains (see [`drive`]).
#[derive(Clone, Copy, PartialEq, Eq)]
enum DriveMode {
    /// A node drives its chains to their end inside its `run`. Frames that a resumed run
    /// left parked run to their end within the step.
    Nested,
    /// A node parks after its first answer, and each step runs one unit of its frames. Its
    /// strand stays on the stack until the node ends.
    Units,
}

fn park(mut target: ExecutionTarget, frames: Frames) -> ExecutionTarget {
    target.parked = Some(Arc::new(ParkedFrames {
        units: frames.units(),
        frames: std::sync::Mutex::new(Some(Parked::Live(frames))),
    }));
    target
}

/// A step that ended `node`'s strand with `message` as its error.
fn failed_step(
    node: &InternalNode,
    message: &str,
    has_node_errors: &Arc<AtomicBool>,
) -> (Vec<ExecutionTarget>, Vec<Trace>) {
    has_node_errors.store(true, Ordering::Relaxed);
    let node_id = node.node_id();
    let mut log = LogMessage::new(message, LogLevel::Error, None);
    log.node_id = Some(node_id.to_string());
    let mut trace = Trace::new(node_id);
    trace.logs.push(log);
    trace.finish();
    (Vec::new(), vec![trace])
}

/// Runs a parked strand's frames: one unit with [`DriveMode::Units`], else to their end.
async fn drive_frames(
    mut target: ExecutionTarget,
    mut frames: Frames,
    drive: DriveMode,
    has_node_errors: &Arc<AtomicBool>,
) -> (Vec<ExecutionTarget>, Vec<Trace>) {
    loop {
        match frames.step().await {
            Stepped::Driving if drive == DriveMode::Units => {
                return (vec![park(target, frames)], Vec::new());
            }
            Stepped::Driving => {}
            Stepped::Ended {
                mut context,
                run,
                mut guard,
            } => {
                let outcome = InternalNode::after_run(&mut context, run, &mut guard)
                    .await
                    .map(|_| ());
                target.parked = None;
                return finish_step(&target, *context, outcome, has_node_errors).await;
            }
        }
    }
}

/// The end of `target`'s step after its node's run ended with `outcome`: the targets its
/// active exec outputs lead to, and the traces it left.
async fn finish_step(
    target: &ExecutionTarget,
    mut context: ExecutionContext,
    outcome: Result<(), InternalNodeError>,
    has_node_errors: &Arc<AtomicBool>,
) -> (Vec<ExecutionTarget>, Vec<Trace>) {
    if let Err(err) = &outcome {
        eprintln!("[Error] executing node: {:?}", err);
    }

    let traces = context.take_traces();

    let state = context.get_state();

    if state == NodeState::Success {
        let connected = target
            .node
            .get_connected_exec(true, &context)
            .await
            .unwrap();
        drop(context);
        let mut connected_nodes = Vec::with_capacity(connected.len());
        for connected_node in connected {
            connected_nodes.push(connected_node);
        }
        return (connected_nodes, traces);
    }

    // The node errored but the board handled it: `handle_error` already ran the whole
    // `On Error` branch, so there is nothing left to queue and the run has not failed.
    if outcome.is_ok() {
        return (Vec::new(), traces);
    }

    // Flag this run as having node errors so RunStatus reflects the failure
    has_node_errors.store(true, Ordering::Relaxed);

    // Return traces even on failure so error logs are not silently dropped
    (Vec::new(), traces)
}

#[derive(Deserialize)]
struct Claims {
    sub: String,
}

pub fn extract_sub_from_jwt(token: &str) -> flow_like_types::Result<String> {
    // Accept "Bearer " case-insensitively and trim
    let raw = token.trim();
    let raw = raw
        .strip_prefix("Bearer ")
        .or_else(|| raw.strip_prefix("bearer "))
        .unwrap_or(raw);

    // Require exactly 3 segments: header.payload.signature
    let mut parts = raw.split('.');
    let _header_b64 = parts
        .next()
        .ok_or_else(|| anyhow!("invalid JWT: missing header segment"))?;
    let payload_b64 = parts
        .next()
        .ok_or_else(|| anyhow!("invalid JWT: missing payload segment"))?;
    let _sig_b64 = parts
        .next()
        .ok_or_else(|| anyhow!("invalid JWT: missing signature segment"))?;
    if parts.next().is_some() {
        return Err(anyhow!("invalid JWT: too many segments"));
    }

    // Decode payload (support both unpadded and padded base64url)
    let decoded = URL_SAFE_NO_PAD
        .decode(payload_b64.as_bytes())
        .or_else(|_| URL_SAFE.decode(payload_b64.as_bytes()))
        .context("failed to base64url-decode JWT payload")?;

    // Minimal, typed deserialize for clarity/perf
    let claims: Claims =
        flow_like_types::json::from_slice(&decoded).context("invalid JWT JSON payload")?;

    Ok(claims.sub)
}

pub async fn flush_run_cancelled(
    run: &Arc<Mutex<Run>>,
) -> flow_like_types::Result<Option<LogMeta>> {
    let resources = lock_with_timeout(run.as_ref(), "run_cancel_resources")
        .await?
        .resources
        .clone();
    resources.shutdown().await;
    let prepared = {
        let mut run = flow_like_types::tokio::time::timeout(RUN_LOCK_TIMEOUT, run.lock())
            .await
            .map_err(|_| anyhow!("Timeout acquiring run lock for cancel flush"))?;
        run.highest_log_level = LogLevel::Fatal;
        run.status = RunStatus::Stopped;
        run.end = std::time::SystemTime::now();

        let cancel_log = LogMessage::new("Run cancelled", LogLevel::Fatal, None);
        let fallback = run.any_visited_node();
        run.push_terminal_log(cancel_log, fallback);

        run.prepare_flush(true)?
    };

    if let Some(prepared) = prepared {
        let result = prepared.write().await?;
        if result.created_table {
            let mut run = flow_like_types::tokio::time::timeout(RUN_LOCK_TIMEOUT, run.lock())
                .await
                .map_err(|_| anyhow!("Timeout acquiring run lock after cancel flush"))?;
            run.log_initialized = true;
        }
        Ok(result.meta)
    } else {
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::flow::board::commands::pins::connect_pins::connect_pins;
    use crate::flow::board::{Board, Layer, LayerType};
    use crate::flow::node::{Node, NodeLogic};
    use crate::flow::pin::ValueType;
    use crate::flow::variable::VariableType;
    use crate::profile::Profile;
    use crate::state::{FlowLikeConfig, FlowLikeState, FlowNodeRegistryInner};
    use crate::utils::http::HTTPClient;
    use flow_like_storage::Path;
    use flow_like_types::{async_trait, intercom::BufferedInterComHandler, tokio};

    #[test]
    fn chat_model_selection_uses_the_run_event_settings_and_accepts_older_clients() {
        let selected = flow_like_types::json::json!({ "selected_model": "my-model" });
        assert_eq!(
            ChatModelSelection::from_payload(Some("events_chat"), None, Some(&selected)),
            Some(ChatModelSelection {
                model_id: "my-model".into(),
                require_vlm: false,
            })
        );
        assert_eq!(
            ChatModelSelection::from_payload(
                Some("events_chat"),
                Some(br#"{"require_vlm":true}"#),
                Some(&selected),
            ),
            Some(ChatModelSelection {
                model_id: "my-model".into(),
                require_vlm: true,
            })
        );
        assert!(
            ChatModelSelection::from_payload(
                Some("events_chat"),
                Some(br#"{"allow_model_selection":false}"#),
                Some(&selected),
            )
            .is_none()
        );
        assert!(
            ChatModelSelection::from_payload(Some("events_generic"), None, Some(&selected))
                .is_none()
        );
        for payload in [
            flow_like_types::json::json!({ "messages": [] }),
            flow_like_types::json::json!({ "selected_model": null }),
            flow_like_types::json::json!({ "selected_model": " " }),
        ] {
            assert!(
                ChatModelSelection::from_payload(
                    Some("events_chat"),
                    Some(br#"{"require_vlm":true}"#),
                    Some(&payload),
                )
                .is_none()
            );
        }
    }

    #[test]
    fn executor_api_auth_debug_redacts_the_token() {
        let auth = ExecutorApiAuth::new("signed-secret".into(), "https://api.example".into());
        let debug = format!("{auth:?}");
        assert!(!debug.contains("signed-secret"));
        assert!(debug.contains("[REDACTED]"));
        assert_eq!(auth.token(), "signed-secret");
        assert_eq!(auth.api_url(), "https://api.example");
    }

    struct NoopLogic;

    const SCOPED_VARIABLE_ID: &str = "shared-variable";

    #[async_trait]
    impl NodeLogic for NoopLogic {
        fn get_node(&self) -> Node {
            Node::new("noop", "Noop", "Noop", "Tests")
        }

        async fn run(&self, _context: &mut ExecutionContext) -> flow_like_types::Result<()> {
            Ok(())
        }
    }

    struct ScopedEntryLogic {
        values_before_write: Arc<std::sync::Mutex<Vec<Value>>>,
    }

    #[async_trait]
    impl NodeLogic for ScopedEntryLogic {
        fn get_node(&self) -> Node {
            let mut node = Node::new("scoped_entry", "Scoped Entry", "", "Tests");
            node.add_output_pin("exec_out", "Out", "", VariableType::Execution);
            node
        }

        async fn run(&self, context: &mut ExecutionContext) -> flow_like_types::Result<()> {
            let variable = context.get_variable(SCOPED_VARIABLE_ID).await?;
            let mut value = variable.value.lock().await;
            self.values_before_write
                .lock()
                .expect("record entry value")
                .push(value.clone());
            *value = flow_like_types::json::json!("layer-mutated");
            drop(value);
            context.activate_exec_pin("exec_out").await
        }
    }

    struct ScopedProbeLogic {
        observed_values: Arc<std::sync::Mutex<Vec<Value>>>,
    }

    #[async_trait]
    impl NodeLogic for ScopedProbeLogic {
        fn get_node(&self) -> Node {
            let mut node = Node::new("scoped_probe", "Scoped Probe", "", "Tests");
            node.add_input_pin("exec_in", "In", "", VariableType::Execution);
            node
        }

        async fn run(&self, context: &mut ExecutionContext) -> flow_like_types::Result<()> {
            let variable = context.get_variable(SCOPED_VARIABLE_ID).await?;
            let value = variable.value.lock().await.clone();
            self.observed_values
                .lock()
                .expect("record probe value")
                .push(value);
            Ok(())
        }
    }

    async fn state_with_node_logics(logics: Vec<Arc<dyn NodeLogic>>) -> Arc<FlowLikeState> {
        let state = Arc::new(FlowLikeState::new(
            FlowLikeConfig::new(),
            HTTPClient::new_without_refetch(),
        ));
        let mut registry = FlowNodeRegistryInner::new(logics.len());
        for logic in logics {
            registry.insert(logic.get_node(), logic);
        }
        state.node_registry.write().await.node_registry = Arc::new(registry);
        state
    }

    async fn state_with_noop_node() -> Arc<FlowLikeState> {
        let logic: Arc<dyn NodeLogic> = Arc::new(NoopLogic);
        state_with_node_logics(vec![logic]).await
    }

    fn layer_entry_board(start: bool) -> (Board, String) {
        let mut board = Board::new_detached(Some("layer-entry".to_string()), Path::default());
        let mut node = NoopLogic.get_node();
        node.id = if start {
            "layer-start".to_string()
        } else {
            "layer-internal".to_string()
        };
        node.set_start(start);
        let node_id = node.id.clone();
        let mut layer = Layer::new(
            "function-layer".to_string(),
            "Function Layer".to_string(),
            LayerType::Function,
        );
        layer.nodes.insert(node_id.clone(), node);
        board.layers.insert(layer.id.clone(), layer);
        (board, node_id)
    }

    fn tagged_layer_entry_board(start: bool) -> (Board, String) {
        let mut board =
            Board::new_detached(Some("tagged-layer-entry".to_string()), Path::default());
        let layer = Layer::new(
            "function-layer".to_string(),
            "Function Layer".to_string(),
            LayerType::Function,
        );
        board.layers.insert(layer.id.clone(), layer);

        let mut node = NoopLogic.get_node();
        node.id = if start {
            "tagged-layer-start".to_string()
        } else {
            "tagged-layer-internal".to_string()
        };
        node.layer = Some("function-layer".to_string());
        node.set_start(start);
        let node_id = node.id.clone();
        board.nodes.insert(node_id.clone(), node);
        (board, node_id)
    }

    fn variable_with_default(id: &str, default: Value) -> Variable {
        let mut variable = Variable::new(id, VariableType::String, ValueType::Normal);
        variable.id = id.to_string();
        variable.set_default_value(default);
        variable
    }

    fn test_intercom_callback() -> InterComCallback {
        BufferedInterComHandler::new(
            Arc::new(|_events| Box::pin(async { Ok(()) })),
            Some(100),
            Some(400),
            Some(false),
        )
        .into_callback()
    }

    mod run_graph_links {
        use super::*;
        use crate::flow::compiled::format::NONE_IDX;
        use std::sync::Weak;

        struct WireLogic;

        #[async_trait]
        impl NodeLogic for WireLogic {
            fn get_node(&self) -> Node {
                let mut node = Node::new("wire", "Wire", "", "Tests");
                node.add_input_pin("exec_in", "In", "", VariableType::Execution);
                node.add_input_pin("value_in", "Value", "", VariableType::String);
                node.add_output_pin("exec_out", "Out", "", VariableType::Execution);
                node.add_output_pin("value_out", "Value", "", VariableType::String);
                node
            }

            async fn run(&self, _context: &mut ExecutionContext) -> flow_like_types::Result<()> {
                Ok(())
            }
        }

        fn pin_id(node: &Node, name: &str) -> String {
            node.pins
                .values()
                .find(|pin| pin.name == name)
                .unwrap()
                .id
                .clone()
        }

        async fn fan_out_template() -> Arc<CompiledRunTemplate> {
            let state = state_with_node_logics(vec![Arc::new(WireLogic)]).await;
            let mut board = Board::new_detached(Some("run-graph-links".into()), Path::default());
            let mut layer = Layer::new("function".into(), "Function".into(), LayerType::Function);
            let mut nodes = Vec::new();
            for id in ["source", "left", "right"] {
                let mut node = WireLogic.get_node();
                node.id = id.into();
                nodes.push(node);
            }
            let mut relay = nodes[0].pins[&pin_id(&nodes[0], "value_out")].clone();
            relay.id = "relay-only".into();
            layer.pins.insert(relay.id.clone(), relay);
            board.layers.insert(layer.id.clone(), layer);
            let (exec_out, value_out) = (
                pin_id(&nodes[0], "exec_out"),
                pin_id(&nodes[0], "value_out"),
            );
            let targets: Vec<(String, String, String)> = nodes[1..]
                .iter()
                .map(|node| {
                    (
                        node.id.clone(),
                        pin_id(node, "exec_in"),
                        pin_id(node, "value_in"),
                    )
                })
                .collect();
            for node in nodes {
                board.nodes.insert(node.id.clone(), node);
            }
            for (node, exec_in, value_in) in &targets {
                connect_pins(&mut board, "source", &exec_out, node, exec_in).unwrap();
                connect_pins(&mut board, "source", &value_out, node, value_in).unwrap();
            }
            let registry = state.node_registry.read().await.node_registry.clone();
            Arc::new(CompiledRunTemplate::from_board(Arc::new(board), &registry).unwrap())
        }

        fn targets(links: &[Weak<InternalPin>]) -> Vec<*const InternalPin> {
            links
                .iter()
                .map(|link| Arc::as_ptr(&link.upgrade().unwrap()))
                .collect()
        }

        #[tokio::test]
        async fn run_pins_link_to_the_pins_and_nodes_their_template_names() {
            let template = fan_out_template().await;
            assert!(template.pins.iter().any(|pin| pin.connected_to.len() == 2));
            assert!(template.pins.iter().any(|pin| !pin.depends_on.is_empty()));
            assert!(template.pins.iter().any(|pin| pin.owner_node == NONE_IDX));

            let graph = RunGraph::instantiate(&template);
            let arena = |indices: &[u32]| -> Vec<*const InternalPin> {
                indices
                    .iter()
                    .map(|&index| Arc::as_ptr(&graph.pins[index as usize]))
                    .collect()
            };
            for (tp, pin) in template.pins.iter().zip(graph.pins.iter()) {
                assert_eq!(targets(pin.connected_to()), arena(&tp.connected_to));
                assert_eq!(targets(pin.depends_on()), arena(&tp.depends_on));
                match tp.owner_node {
                    NONE_IDX => assert!(pin.node().is_none()),
                    owner => assert!(Arc::ptr_eq(
                        &pin.node().unwrap().upgrade().unwrap(),
                        &graph.nodes[owner as usize],
                    )),
                }
            }
            for node in graph.nodes.iter() {
                for pin in node.pins.iter() {
                    assert!(Arc::ptr_eq(&pin.node().unwrap().upgrade().unwrap(), node));
                }
            }

            let other = RunGraph::instantiate(&template);
            for (pin, other_pin) in graph.pins.iter().zip(other.pins.iter()) {
                for link in other_pin
                    .connected_to()
                    .iter()
                    .chain(other_pin.depends_on())
                {
                    assert!(
                        !graph
                            .pins
                            .iter()
                            .any(|own| Arc::ptr_eq(own, &link.upgrade().unwrap()))
                    );
                }
                assert!(!Arc::ptr_eq(pin, other_pin));
            }

            let pin = Arc::downgrade(&graph.pins[0]);
            let node = Arc::downgrade(&graph.nodes[0]);
            drop(graph);
            assert!(pin.upgrade().is_none());
            assert!(node.upgrade().is_none());
        }
    }

    mod compiled_function_lookups {
        use super::*;
        use crate::flow::compiled::{
            CompiledBoard, compile_board_with_catalog, decode_artifact, encode_artifact,
            peek_header,
        };

        fn node(id: &str, pin_id: &str, layer: Option<&str>) -> Node {
            let mut node = NoopLogic.get_node();
            node.id = id.to_string();
            node.layer = layer.map(str::to_string);
            node.set_start(true);
            let mut pin = node
                .add_output_pin("value", "Value", "", VariableType::String)
                .clone();
            pin.id = pin_id.to_string();
            node.pins.clear();
            node.pins.insert(pin.id.clone(), pin);
            node
        }

        async fn fixture() -> (Arc<FlowLikeState>, CompiledBoard) {
            let state = state_with_noop_node().await;
            let mut board = Board::new_detached(Some("lookup-test".into()), Path::default());
            let mut layer = Layer::new("function".into(), "Function".into(), LayerType::Function);
            let local = node("local", "local-value", None);
            let mut relay = local.pins["local-value"].clone();
            relay.id = "relay-only".into();
            layer.pins.insert(relay.id.clone(), relay);
            layer.nodes.insert(local.id.clone(), local);
            board.layers.insert(layer.id.clone(), layer);
            for node in [
                node("entry", "entry-value", None),
                node("tagged", "tagged-value", Some("function")),
                node("outside", "outside-value", None),
            ] {
                board.nodes.insert(node.id.clone(), node);
            }
            let registry = state.node_registry.read().await.node_registry.clone();
            let compiled = compile_board_with_catalog(&board, &registry).unwrap();
            (state, compiled)
        }

        async fn template(
            state: &FlowLikeState,
            compiled: &CompiledBoard,
        ) -> Arc<CompiledRunTemplate> {
            let registry = state.node_registry.read().await.node_registry.clone();
            // The existing version-4 archive contains all information needed by
            // the new indexes; loading it does not require an artifact migration.
            let bytes = encode_artifact(compiled, &registry.fingerprint()).unwrap();
            assert_eq!(peek_header(&bytes).unwrap().format_version, 4);
            let decoded = decode_artifact(&bytes, Some(&registry.fingerprint())).unwrap();
            Arc::new(
                CompiledRunTemplate::from_compiled(&decoded, &registry, Path::default()).unwrap(),
            )
        }

        async fn run(
            state: &Arc<FlowLikeState>,
            template: Arc<CompiledRunTemplate>,
        ) -> InternalRun {
            InternalRun::from_template(
                "test-app",
                template,
                None,
                state,
                &Profile::default(),
                &RunPayload {
                    id: "entry".into(),
                    payload: None,
                    runtime_variables: None,
                    filter_secrets: None,
                },
                false,
                test_intercom_callback(),
                None,
                None,
                std::collections::HashMap::new(),
                None,
                None,
            )
            .await
            .unwrap()
        }

        async fn context(state: &Arc<FlowLikeState>, run: &InternalRun) -> ExecutionContext {
            ExecutionContext::with_meta(
                run.nodes.clone(),
                &Arc::downgrade(&run.run),
                &run.meta,
                state,
                &run.nodes["entry"],
                &run.variables,
                &run.cache,
                LogLevel::Info,
                run.board.stage.clone(),
                run.profile.clone(),
                run.callback.clone(),
                run.completion_callbacks.clone(),
                None,
                None,
                run.oauth_tokens.clone(),
                Some(run.channel.clone()),
            )
            .await
        }

        #[tokio::test]
        async fn shared_template_indexes_keep_values_local_and_survive_fork() {
            let (state, compiled) = fixture().await;
            let template = template(&state, &compiled).await;
            let mut first = run(&state, template.clone()).await;
            let second = run(&state, template.clone()).await;
            assert!(Arc::ptr_eq(
                &first.function_lookup.topology,
                &second.function_lookup.topology,
            ));
            assert!(Arc::ptr_eq(
                &first.function_lookup.topology,
                &template.function_topology,
            ));
            assert!(!Arc::ptr_eq(
                &first.function_lookup.pins,
                &second.function_lookup.pins
            ));

            let retained = context(&state, &first).await;
            let other = context(&state, &second).await;
            let pin = retained.runtime_pin_by_id("entry-value").unwrap();
            let other_pin = other.runtime_pin_by_id("entry-value").unwrap();
            assert!(!Arc::ptr_eq(&pin, &other_pin));
            pin.set_value(flow_like_types::json::json!("first only"))
                .await;
            assert_eq!(other_pin.get_raw_value().await, None);
            let child = retained.create_sub_context(&first.nodes["tagged"]).await;
            assert!(Arc::ptr_eq(
                &pin,
                &child.runtime_pin_by_id("entry-value").unwrap()
            ));
            assert!(retained.runtime_pin_by_id("relay-only").is_none());
            assert!(retained.runtime_pin_by_id("missing").is_none());

            assert_eq!(
                retained.function_pin_owner(&first.board, "function", "local-value"),
                Some("local".into()),
            );
            assert_eq!(
                retained.function_pin_owner(&first.board, "function", "tagged-value"),
                Some("tagged".into()),
            );
            assert_eq!(
                retained.function_pin_owner(&first.board, "function", "outside-value"),
                None
            );
            assert_eq!(
                retained.function_pin_owner(&first.board, "missing", "entry-value"),
                None
            );

            first.execute(state.clone()).await;
            assert!(first.meta.resources.is_closed());
            assert!(Arc::ptr_eq(
                &pin,
                &retained.runtime_pin_by_id("entry-value").unwrap()
            ));
            let old_resources = first.meta.resources.clone();
            first.fork().await.unwrap();
            assert!(!Arc::ptr_eq(&old_resources, &first.meta.resources));
            let forked = context(&state, &first).await;
            assert!(Arc::ptr_eq(
                &pin,
                &forked.runtime_pin_by_id("entry-value").unwrap()
            ));
            assert_eq!(pin.get_raw_value().await, None);
            assert!(Arc::ptr_eq(
                &first.function_lookup.topology,
                &template.function_topology
            ));
        }

        #[tokio::test]
        async fn compiled_lookup_falls_back_for_replaced_nodes_and_board() {
            let (state, compiled) = fixture().await;
            let template = template(&state, &compiled).await;
            let first = run(&state, template.clone()).await;
            let second = run(&state, template).await;
            let mut context = context(&state, &first).await;
            context.nodes = second.nodes.clone();
            let pin = context.runtime_pin_by_id("entry-value").unwrap();
            assert!(Arc::ptr_eq(
                &pin,
                &second.nodes["entry"].get_pin_by_id("entry-value").unwrap()
            ));
            assert!(!Arc::ptr_eq(
                &pin,
                &first.nodes["entry"].get_pin_by_id("entry-value").unwrap()
            ));

            let mut other_board = (*first.board).clone();
            other_board
                .layers
                .get_mut("function")
                .unwrap()
                .nodes
                .clear();
            let replacement = node("replacement", "local-value", Some("function"));
            other_board
                .nodes
                .insert(replacement.id.clone(), replacement);
            assert_eq!(
                context.function_pin_owner(&other_board, "function", "local-value"),
                Some("replacement".into()),
            );
        }

        #[tokio::test]
        async fn accepted_duplicate_pin_ids_keep_runtime_scan_precedence() {
            let (state, mut compiled) = fixture().await;
            for pin in &mut compiled.pins {
                if pin.id == "tagged-value" || pin.id == "local-value" {
                    pin.id = "entry-value".into();
                }
            }
            let template = template(&state, &compiled).await;
            assert_eq!(template.function_topology.runtime_pins["entry-value"], None);
            let run = run(&state, template).await;
            let context = context(&state, &run).await;
            let scanned = context
                .nodes
                .values()
                .find_map(|node| node.get_pin_by_id("entry-value").ok())
                .unwrap();
            assert!(Arc::ptr_eq(
                &scanned,
                &context.runtime_pin_by_id("entry-value").unwrap()
            ));
            assert_eq!(
                context.function_pin_owner(&run.board, "function", "entry-value"),
                Some("local".into()),
            );
        }

        #[tokio::test]
        async fn accepted_duplicates_keep_last_local_pin_and_last_node() {
            let (state, mut compiled) = fixture().await;
            let entry_index = compiled
                .nodes
                .iter()
                .position(|node| node.id == "entry")
                .unwrap();
            let original_pin = compiled.nodes[entry_index].pins[0];
            let repeated_pin = compiled.pins[original_pin as usize].clone();
            let repeated_index = compiled.pins.len() as u32;
            compiled.pins.push(repeated_pin);
            compiled.nodes[entry_index].pins.push(repeated_index);

            let first_template = template(&state, &compiled).await;
            assert_eq!(
                first_template.function_topology.runtime_pins["entry-value"],
                Some(repeated_index),
            );
            let first_run = run(&state, first_template).await;
            let first_context = context(&state, &first_run).await;
            assert!(Arc::ptr_eq(
                &first_context.runtime_pin_by_id("entry-value").unwrap(),
                &first_run.nodes["entry"]
                    .get_pin_by_id("entry-value")
                    .unwrap(),
            ));

            let mut replacement = compiled
                .nodes
                .iter()
                .find(|node| node.id == "outside")
                .unwrap()
                .clone();
            replacement.id = "entry".into();
            compiled.nodes.push(replacement);
            let second_template = template(&state, &compiled).await;
            assert!(
                !second_template
                    .function_topology
                    .runtime_pins
                    .contains_key("entry-value")
            );
            let second_run = run(&state, second_template).await;
            let second_context = context(&state, &second_run).await;
            assert!(second_context.runtime_pin_by_id("entry-value").is_none());
            assert!(Arc::ptr_eq(
                &second_context.runtime_pin_by_id("outside-value").unwrap(),
                &second_run.nodes["entry"]
                    .get_pin_by_id("outside-value")
                    .unwrap(),
            ));
        }
    }

    mod offline_node_execution {
        use super::*;
        use crate::flow::compiled::compile_board_with_catalog;
        use std::sync::atomic::AtomicU64;

        struct ProbeLogic {
            calls: Arc<AtomicU64>,
            only_offline: bool,
            pure: bool,
        }

        #[async_trait]
        impl NodeLogic for ProbeLogic {
            fn get_node(&self) -> Node {
                let mut node = Node::new("offline_probe", "Probe", "", "Tests");
                node.set_only_offline(self.only_offline);
                node.add_output_pin("value", "Value", "", VariableType::String);
                if !self.pure {
                    node.add_output_pin("exec", "Out", "", VariableType::Execution);
                }
                node
            }

            async fn run(&self, context: &mut ExecutionContext) -> flow_like_types::Result<()> {
                self.calls.fetch_add(1, Ordering::Relaxed);
                context
                    .set_pin_value("value", flow_like_types::json::json!("probe"))
                    .await
            }
        }

        async fn template(
            only_offline: bool,
            pure: bool,
            in_layer: bool,
        ) -> (Arc<FlowLikeState>, Arc<CompiledRunTemplate>, Arc<AtomicU64>) {
            let calls = Arc::new(AtomicU64::new(0));
            let logic = Arc::new(ProbeLogic {
                calls: calls.clone(),
                only_offline,
                pure,
            });
            let state = state_with_node_logics(vec![logic.clone(), Arc::new(NoopLogic)]).await;
            let mut board = Board::new_detached(Some("offline-policy".into()), Path::default());
            let mut node = logic.get_node();
            node.id = "probe".into();
            node.set_start(true);
            // A workflow author can forge both the source and compiled flag.
            node.only_offline = !only_offline;
            if in_layer {
                let mut layer =
                    Layer::new("function".into(), "Function".into(), LayerType::Function);
                layer.nodes.insert(node.id.clone(), node);
                board.layers.insert(layer.id.clone(), layer);
            } else {
                board.nodes.insert(node.id.clone(), node);
            }
            let registry = state.node_registry.read().await.node_registry.clone();
            let mut compiled = compile_board_with_catalog(&board, &registry).unwrap();
            compiled
                .nodes
                .iter_mut()
                .for_each(|node| node.only_offline = !only_offline);
            let template =
                CompiledRunTemplate::from_compiled(&compiled, &registry, Path::default())
                    .expect("template accepts source metadata before host policy is applied");
            (state, Arc::new(template), calls)
        }

        fn server_state() -> Arc<FlowLikeState> {
            let mut state =
                FlowLikeState::new(FlowLikeConfig::new(), HTTPClient::new_without_refetch());
            state.execution_environment = ExecutionEnvironment::Server;
            Arc::new(state)
        }

        async fn run(
            state: &Arc<FlowLikeState>,
            template: Arc<CompiledRunTemplate>,
            entry: &str,
        ) -> flow_like_types::Result<InternalRun> {
            InternalRun::from_template(
                "test-app",
                template,
                None,
                state,
                &Profile::default(),
                &RunPayload {
                    id: entry.into(),
                    payload: None,
                    runtime_variables: None,
                    filter_secrets: None,
                },
                false,
                test_intercom_callback(),
                None,
                None,
                std::collections::HashMap::new(),
                None,
                None,
            )
            .await
        }

        async fn context(
            state: &Arc<FlowLikeState>,
            run: &InternalRun,
            id: &str,
        ) -> ExecutionContext {
            ExecutionContext::with_meta(
                run.nodes.clone(),
                &Arc::downgrade(&run.run),
                &run.meta,
                state,
                &run.nodes[id],
                &run.variables,
                &run.cache,
                LogLevel::Debug,
                run.board.stage.clone(),
                run.profile.clone(),
                run.callback.clone(),
                run.completion_callbacks.clone(),
                None,
                None,
                run.oauth_tokens.clone(),
                Some(run.channel.clone()),
            )
            .await
        }

        #[tokio::test]
        async fn forged_flags_and_cached_templates_cannot_enable_offline_nodes_on_servers() {
            for pure in [false, true] {
                for in_layer in [false, true] {
                    let (local, template, calls) = template(true, pure, in_layer).await;
                    let mut local_run = run(&local, template.clone(), "probe").await.unwrap();
                    local_run.execute(local).await;
                    assert!(matches!(local_run.get_status().await, RunStatus::Success));
                    assert_eq!(calls.load(Ordering::Relaxed), 1);

                    // Reuse the same immutable template after a successful local run.
                    let error = run(&server_state(), template, "probe").await.err().unwrap();
                    assert!(error.to_string().contains("requires local execution"));
                    assert_eq!(calls.load(Ordering::Relaxed), 1);
                }
            }
        }

        #[test]
        fn catalog_restriction_changes_invalidate_cached_templates() {
            let logic = Arc::new(ProbeLogic {
                calls: Arc::new(AtomicU64::new(0)),
                only_offline: false,
                pure: false,
            });
            let mut registry = FlowNodeRegistryInner::new(1);
            let mut node = logic.get_node();
            registry.insert(node.clone(), logic.clone());
            let fingerprint = registry.fingerprint();
            node.only_offline = true;
            registry.insert(node, logic);
            assert_ne!(registry.fingerprint(), fingerprint);
        }

        #[tokio::test]
        async fn catalog_allows_server_safe_nodes_despite_forged_source_flags() {
            let (_, template, calls) = template(false, false, false).await;
            let state = server_state();
            let mut run = run(&state, template, "probe").await.unwrap();
            run.execute(state).await;
            assert!(matches!(run.get_status().await, RunStatus::Success));
            assert_eq!(calls.load(Ordering::Relaxed), 1);
        }

        #[tokio::test]
        async fn environment_changes_are_checked_by_both_node_dispatch_paths() {
            for mapped in [false, true] {
                let (state, template, calls) = template(true, false, false).await;
                let mut run = run(&state, template, "probe").await.unwrap();
                run.set_execution_environment(ExecutionEnvironment::Server);
                let mut context = context(&state, &run, "probe").await;
                let result = if mapped {
                    InternalNode::trigger_with_dependencies(
                        &mut context,
                        &mut None,
                        false,
                        &AHashMap::new(),
                    )
                    .await
                } else {
                    InternalNode::trigger(&mut context, &mut None, false).await
                };
                assert!(result.is_err());
                assert_eq!(calls.load(Ordering::Relaxed), 0);
                assert!(matches!(context.get_state(), NodeState::Error));
            }
        }

        #[tokio::test]
        async fn pure_dependencies_inherit_the_server_restriction() {
            let (state, source_template, calls) = template(true, true, false).await;
            let mut board = (*source_template.board).clone();
            let mut consumer = NoopLogic.get_node();
            consumer.id = "consumer".into();
            let input = consumer
                .add_input_pin("value", "Value", "", VariableType::String)
                .id
                .clone();
            let output = board.nodes["probe"]
                .get_pin_by_name("value")
                .unwrap()
                .id
                .clone();
            board.nodes.insert(consumer.id.clone(), consumer);
            connect_pins(&mut board, "probe", &output, "consumer", &input).unwrap();
            let registry = state.node_registry.read().await.node_registry.clone();
            let template =
                Arc::new(CompiledRunTemplate::from_board(Arc::new(board), &registry).unwrap());
            let mut run = run(&state, template, "consumer").await.unwrap();
            run.set_execution_environment(ExecutionEnvironment::Server);
            run.execute(state).await;
            assert!(matches!(run.get_status().await, RunStatus::Failed));
            assert_eq!(calls.load(Ordering::Relaxed), 0);
        }

        #[tokio::test]
        async fn standalone_contexts_inherit_the_host_environment() {
            let (local, template, calls) = template(true, false, false).await;
            let run = run(&local, template, "probe").await.unwrap();
            let mut context = ExecutionContext::new(
                run.nodes.clone(),
                &Arc::downgrade(&run.run),
                &server_state(),
                &run.nodes["probe"],
                &run.variables,
                &run.cache,
                LogLevel::Debug,
                run.board.stage.clone(),
                run.profile.clone(),
                run.callback.clone(),
                run.completion_callbacks.clone(),
                None,
                None,
                run.oauth_tokens.clone(),
                Some(run.channel.clone()),
            )
            .await;
            assert_eq!(
                context.execution_environment(),
                ExecutionEnvironment::Server
            );
            assert!(
                InternalNode::trigger(&mut context, &mut None, false)
                    .await
                    .is_err()
            );
            assert_eq!(calls.load(Ordering::Relaxed), 0);
        }
    }

    mod geometry_defaults {
        use super::*;
        use crate::flow::utils::evaluate_pin_value;
        use flow_like_types::json::json;
        use std::collections::HashMap;

        async fn run_with_default(
            value_type: ValueType,
            default: Option<Value>,
            runtime_override: Option<Value>,
        ) -> flow_like_types::Result<InternalRun> {
            let state = state_with_noop_node().await;
            let mut board = Board::new_detached(Some("geometry-defaults".into()), Path::default());
            let mut node = NoopLogic.get_node();
            node.add_input_pin("geometry", "Geometry", "", VariableType::Geometry)
                .set_value_type(value_type.clone())
                .set_default_value(default.clone());
            let node_id = node.id.clone();
            board.nodes.insert(node_id.clone(), node);

            let mut variable = Variable::new("geometry", VariableType::Geometry, value_type);
            variable.id = "geometry".into();
            variable.runtime_configured = true;
            if let Some(default) = default {
                variable.set_default_value(default);
            }
            let runtime_variables = runtime_override.map(|value| {
                let mut supplied = variable.clone();
                supplied.set_default_value(value);
                HashMap::from([(variable.id.clone(), supplied)])
            });
            board.variables.insert(variable.id.clone(), variable);

            InternalRun::new(
                "test-app",
                Arc::new(board),
                None,
                &state,
                &Profile::default(),
                &RunPayload {
                    id: node_id,
                    payload: None,
                    runtime_variables,
                    filter_secrets: None,
                },
                false,
                test_intercom_callback(),
                None,
                None,
                HashMap::new(),
            )
            .await
        }

        #[tokio::test]
        async fn null_geometry_defaults_initialize_as_unset_for_every_container() {
            for value_type in [
                ValueType::Normal,
                ValueType::Array,
                ValueType::HashSet,
                ValueType::HashMap,
            ] {
                for default in [None, Some(Value::Null)] {
                    let run = run_with_default(value_type.clone(), default, None)
                        .await
                        .expect("an unset Geometry declaration must allow run initialization");
                    let variable = run.variables.lock().await["geometry"].clone();
                    assert!(variable.value.lock().await.is_null());

                    let node = run.nodes.values().next().unwrap();
                    let pin = node.get_pin_by_name("geometry").await.unwrap();
                    assert!(!pin.has_default());
                    assert!(pin.default_value.is_none());
                    let error = evaluate_pin_value(pin, &None).await.unwrap_err();
                    assert!(error.to_string().contains("has no value"), "{error}");
                }
            }
        }

        #[tokio::test]
        async fn geometry_defaults_preserve_supplied_values_for_every_container() {
            let point = json!({"type": "Point", "coordinates": [13.405, 52.52]});
            for (value_type, value) in [
                (ValueType::Normal, point.clone()),
                (ValueType::Array, json!([point])),
                (ValueType::HashSet, json!([point])),
                (ValueType::HashMap, json!({"location": point})),
            ] {
                let run = run_with_default(value_type, Some(value.clone()), None)
                    .await
                    .unwrap();
                let variable = run.variables.lock().await["geometry"].clone();
                assert_eq!(*variable.value.lock().await, value);
                let pin = run
                    .nodes
                    .values()
                    .next()
                    .unwrap()
                    .get_pin_by_name("geometry")
                    .await
                    .unwrap();
                assert!(pin.has_default());
                assert_eq!(evaluate_pin_value(pin, &None).await.unwrap(), value);
            }
        }

        #[tokio::test]
        async fn unset_geometry_defaults_do_not_allow_null_runtime_overrides() {
            for value_type in [
                ValueType::Normal,
                ValueType::Array,
                ValueType::HashSet,
                ValueType::HashMap,
            ] {
                let result =
                    run_with_default(value_type, Some(Value::Null), Some(Value::Null)).await;
                assert!(
                    result.is_err(),
                    "explicit Geometry overrides must be valid values"
                );
            }
            let point = json!({"type": "Point", "coordinates": [13.405, 52.52]});
            let run = run_with_default(ValueType::Normal, Some(Value::Null), Some(point.clone()))
                .await
                .expect("a valid Geometry override can populate an unset variable");
            let variable = run.variables.lock().await["geometry"].clone();
            assert_eq!(*variable.value.lock().await, point);
        }
    }

    mod runtime_variable_privacy {
        use super::*;
        use std::collections::HashMap;

        async fn run_with_overrides(
            secret: bool,
            runtime_configured: bool,
            override_on_event: bool,
        ) -> (Arc<FlowLikeState>, InternalRun) {
            let state = state_with_noop_node().await;
            let mut board = Board::new_detached(Some("privacy".to_string()), Path::default());
            let node = NoopLogic.get_node();
            let node_id = node.id.clone();
            board.nodes.insert(node_id.clone(), node);
            let mut variable = variable_with_default("configured", Value::Null);
            variable.secret = secret;
            variable.runtime_configured = runtime_configured;
            variable.exposed = true;
            board.variables.insert(variable.id.clone(), variable);
            // Caller and Event metadata must not be able to clear the board's flags.
            let override_variable = variable_with_default(
                "configured",
                flow_like_types::json::json!("private-runtime-value"),
            );
            let overrides = HashMap::from([("configured".to_string(), override_variable)]);
            let event = override_on_event.then(|| Event {
                id: "event".to_string(),
                name: "Privacy".to_string(),
                description: String::new(),
                board_id: board.id.clone(),
                board_version: None,
                node_id: node_id.clone(),
                variables: overrides.clone(),
                config: Vec::new(),
                active: true,
                canary: None,
                variants: Vec::new(),
                priority: 0,
                event_type: "quick_action".to_string(),
                notes: None,
                event_version: (0, 0, 0),
                created_at: SystemTime::UNIX_EPOCH,
                updated_at: SystemTime::UNIX_EPOCH,
                default_page_id: None,
                inputs: Vec::new(),
                route: None,
                is_default: false,
                execution_mode: Default::default(),
                exposure: Default::default(),
                correlation_mappings: None,
                keep_full_logs: false,
                execution_tier: None,
            });
            let payload = RunPayload {
                id: node_id,
                payload: Some(flow_like_types::json::json!({"input": "ordinary-event-value"})),
                runtime_variables: (!override_on_event).then_some(overrides),
                filter_secrets: Some(false),
            };
            let run = InternalRun::new(
                "test-app",
                Arc::new(board),
                event,
                &state,
                &Profile::default(),
                &payload,
                false,
                test_intercom_callback(),
                None,
                None,
                HashMap::new(),
            )
            .await
            .expect("build privacy test run");
            (state, run)
        }

        async fn context_for_run(
            state: &Arc<FlowLikeState>,
            run: &InternalRun,
        ) -> ExecutionContext {
            let node = run.nodes.values().next().expect("test node");
            ExecutionContext::with_meta(
                run.nodes.clone(),
                &Arc::downgrade(&run.run),
                &run.meta,
                state,
                node,
                &run.variables,
                &run.cache,
                LogLevel::Debug,
                run.board.stage.clone(),
                run.profile.clone(),
                run.callback.clone(),
                run.completion_callbacks.clone(),
                None,
                None,
                run.oauth_tokens.clone(),
                Some(run.channel.clone()),
            )
            .await
        }

        #[tokio::test]
        async fn executor_api_auth_propagates_without_replacing_the_run_token() {
            let (state, mut run) = run_with_overrides(false, false, false).await;
            assert!(run.meta.executor_api_auth.is_none());
            assert!(run.run.lock().await.executor_api_auth.is_none());
            assert!(
                context_for_run(&state, &run)
                    .await
                    .executor_api_auth
                    .is_none()
            );
            run.token = Some("user-pat".into());
            run.set_executor_api_auth(ExecutorApiAuth::new(
                "signed-executor-token".into(),
                "https://signed-api.example".into(),
            ))
            .await;
            assert_eq!(run.token.as_deref(), Some("user-pat"));

            let context = context_for_run(&state, &run).await;
            let child = context.create_sub_context(&context.node).await;
            let locked_run_context = ExecutionContext::new(
                run.nodes.clone(),
                &Arc::downgrade(&run.run),
                &state,
                &context.node,
                &run.variables,
                &run.cache,
                LogLevel::Debug,
                run.board.stage.clone(),
                run.profile.clone(),
                run.callback.clone(),
                run.completion_callbacks.clone(),
                None,
                run.token.clone(),
                run.oauth_tokens.clone(),
                Some(run.channel.clone()),
            )
            .await;
            assert_eq!(locked_run_context.token.as_deref(), Some("user-pat"));
            for context in [context, child, locked_run_context] {
                let auth = context.executor_api_auth.as_ref().unwrap();
                assert_eq!(auth.token(), "signed-executor-token");
                assert_eq!(auth.api_url(), "https://signed-api.example");
            }
        }

        #[tokio::test]
        async fn overrides_preserve_board_privacy_flags_and_omit_sensitive_snapshots() {
            for (secret, runtime_configured) in [(true, false), (false, true), (true, true)] {
                for override_on_event in [false, true] {
                    let (state, run) =
                        run_with_overrides(secret, runtime_configured, override_on_event).await;
                    let context = context_for_run(&state, &run).await;
                    let variable = context.get_variable("configured").await.unwrap();
                    assert_eq!(variable.secret, secret);
                    assert_eq!(variable.runtime_configured, runtime_configured);
                    let (value, sensitive) =
                        context.get_variable_value_ref("configured").await.unwrap();
                    assert!(sensitive);
                    assert_eq!(
                        *value.lock().await,
                        flow_like_types::json::json!("private-runtime-value")
                    );
                    assert!(context.trace.variables.as_ref().unwrap().is_empty());
                }
            }
        }

        #[tokio::test]
        async fn local_variable_reads_apply_the_same_privacy_flags() {
            let (state, run) = run_with_overrides(false, false, true).await;
            let mut context = context_for_run(&state, &run).await;
            let (_, sensitive) = context.get_variable_value_ref("configured").await.unwrap();
            assert!(!sensitive);
            assert_eq!(context.trace.variables.as_ref().unwrap().len(), 1);

            for (secret, runtime_configured) in
                [(false, false), (true, false), (false, true), (true, true)]
            {
                let mut variable = variable_with_default("configured", Value::Null);
                variable.secret = secret;
                variable.runtime_configured = runtime_configured;
                variable.value = Arc::new(crate::flow::variable::VariableCell::new(
                    flow_like_types::json::json!("local-value"),
                ));
                context.local_variables = Some(Arc::new(Mutex::new(AHashMap::from_iter([(
                    variable.id.clone(),
                    variable,
                )]))));
                let (value, sensitive) =
                    context.get_variable_value_ref("configured").await.unwrap();
                assert_eq!(sensitive, secret || runtime_configured);
                assert_eq!(
                    *value.lock().await,
                    flow_like_types::json::json!("local-value")
                );
            }
        }

        #[cfg(feature = "flow-runtime")]
        #[tokio::test]
        async fn recorded_run_payload_excludes_all_runtime_variables() {
            let (_, run) = run_with_overrides(true, true, false).await;
            let mut run = run.run.lock().await;
            let mut payload = run.payload.as_ref().clone();
            payload.runtime_variables.as_mut().unwrap().insert(
                "nonsecret".to_string(),
                variable_with_default(
                    "nonsecret",
                    flow_like_types::json::json!("private-nonsecret-value"),
                ),
            );
            run.payload = Arc::new(payload);
            run.log_db = Some(Arc::new(|_| {
                flow_like_storage::lancedb::connect("memory://")
            }));

            let prepared = run.prepare_flush(true).unwrap().unwrap();
            let meta = prepared.meta.expect("final run metadata");
            let recorded: Value = flow_like_types::json::from_slice(&meta.payload).unwrap();
            assert_eq!(
                recorded,
                flow_like_types::json::json!({"input": "ordinary-event-value"})
            );
            let serialized = flow_like_types::json::to_string(&meta).unwrap();
            assert!(!serialized.contains("runtime_variables"));
            assert_eq!(
                meta.payload,
                flow_like_types::json::to_vec(&recorded).unwrap()
            );
        }
    }

    mod resource_lifecycle {
        use super::*;
        use crate::flow::execution::resources::RunResource;
        use std::sync::atomic::AtomicUsize;

        #[derive(Default)]
        struct ResourceProbe {
            closed: AtomicBool,
            shutdowns: AtomicUsize,
        }

        #[async_trait]
        impl RunResource for ResourceProbe {
            fn abort(&self) {
                self.closed.store(true, Ordering::SeqCst);
            }

            async fn shutdown(&self) {
                self.shutdowns.fetch_add(1, Ordering::SeqCst);
                self.abort();
            }
        }

        struct ResourceLogic {
            observed: Arc<std::sync::Mutex<Vec<Arc<ResourceProbe>>>>,
            pending: Option<Arc<tokio::sync::Notify>>,
            fail: bool,
        }

        #[async_trait]
        impl NodeLogic for ResourceLogic {
            fn get_node(&self) -> Node {
                let mut node = Node::new("resource_probe", "Resource Probe", "", "Tests");
                node.add_input_pin("exec_in", "In", "", VariableType::Execution);
                node.add_output_pin("exec_out", "Out", "", VariableType::Execution);
                node
            }

            async fn run(&self, context: &mut ExecutionContext) -> flow_like_types::Result<()> {
                let resource = context
                    .resources
                    .get_or_insert_with("package", || Arc::new(ResourceProbe::default()))?;
                let child = context.create_sub_context(&context.node).await;
                assert!(Arc::ptr_eq(&context.resources, &child.resources));
                self.observed.lock().unwrap().push(resource);
                if let Some(pending) = &self.pending {
                    pending.notify_one();
                    std::future::pending::<()>().await;
                }
                if self.fail {
                    return Err(anyhow!("resource node failed"));
                }
                context.activate_exec_pin("exec_out").await
            }
        }

        async fn make_run(
            logic: Arc<ResourceLogic>,
            pair: bool,
        ) -> (InternalRun, Arc<FlowLikeState>) {
            let state = state_with_node_logics(vec![logic.clone()]).await;
            let mut board = Board::new_detached(Some("resource-lifecycle".into()), Path::default());
            let mut entry = logic.get_node();
            entry.id = "resource-start".into();
            entry.set_start(true);
            let entry_id = entry.id.clone();
            let output = entry
                .pins
                .values()
                .find(|pin| pin.name == "exec_out")
                .unwrap()
                .id
                .clone();
            board.nodes.insert(entry.id.clone(), entry);
            if pair {
                let mut next = logic.get_node();
                next.id = "resource-use".into();
                let next_id = next.id.clone();
                let input = next
                    .pins
                    .values()
                    .find(|pin| pin.name == "exec_in")
                    .unwrap()
                    .id
                    .clone();
                board.nodes.insert(next.id.clone(), next);
                connect_pins(&mut board, &entry_id, &output, &next_id, &input).unwrap();
            }
            let run = InternalRun::new(
                "test-app",
                Arc::new(board),
                None,
                &state,
                &Profile::default(),
                &RunPayload {
                    id: entry_id,
                    payload: None,
                    runtime_variables: None,
                    filter_secrets: Some(true),
                },
                false,
                test_intercom_callback(),
                None,
                None,
                std::collections::HashMap::new(),
            )
            .await
            .unwrap();
            (run, state)
        }

        fn logic(fail: bool, pending: Option<Arc<tokio::sync::Notify>>) -> Arc<ResourceLogic> {
            Arc::new(ResourceLogic {
                observed: Arc::new(std::sync::Mutex::new(Vec::new())),
                pending,
                fail,
            })
        }

        #[tokio::test]
        async fn nodes_share_resources_until_completion_and_forks_start_fresh() {
            let logic = logic(false, None);
            let (mut run, state) = make_run(logic.clone(), true).await;
            run.execute(state.clone()).await;
            assert!(matches!(run.get_status().await, RunStatus::Success));
            {
                let observed = logic.observed.lock().unwrap();
                assert_eq!(observed.len(), 2);
                assert!(Arc::ptr_eq(&observed[0], &observed[1]));
                assert!(observed[0].closed.load(Ordering::SeqCst));
                assert_eq!(observed[0].shutdowns.load(Ordering::SeqCst), 1);
            }
            let old_resources = run.meta.resources.clone();
            run.fork().await.unwrap();
            assert!(!Arc::ptr_eq(&old_resources, &run.meta.resources));
            run.execute(state).await;
            let observed = logic.observed.lock().unwrap();
            assert_eq!(observed.len(), 4);
            assert!(!Arc::ptr_eq(&observed[0], &observed[2]));
            assert!(observed[2].closed.load(Ordering::SeqCst));
        }

        #[tokio::test]
        async fn loop_guard_fails_the_run_with_an_error_log() {
            let logic = logic(false, None);
            let state = state_with_node_logics(vec![logic.clone()]).await;
            let mut board = Board::new_detached(Some("loop-guard".into()), Path::default());
            let pin_id = |node: &Node, name: &str| {
                node.pins
                    .values()
                    .find(|pin| pin.name == name)
                    .unwrap()
                    .id
                    .clone()
            };
            let mut first = logic.get_node();
            first.id = "loop-first".into();
            first.set_start(true);
            let mut second = logic.get_node();
            second.id = "loop-second".into();
            let first_out = pin_id(&first, "exec_out");
            let first_in = pin_id(&first, "exec_in");
            let second_out = pin_id(&second, "exec_out");
            let second_in = pin_id(&second, "exec_in");
            board.nodes.insert(first.id.clone(), first);
            board.nodes.insert(second.id.clone(), second);
            connect_pins(
                &mut board,
                "loop-first",
                &first_out,
                "loop-second",
                &second_in,
            )
            .unwrap();
            connect_pins(
                &mut board,
                "loop-second",
                &second_out,
                "loop-first",
                &first_in,
            )
            .unwrap();
            let mut run = InternalRun::new(
                "test-app",
                Arc::new(board),
                None,
                &state,
                &Profile::default(),
                &RunPayload {
                    id: "loop-first".into(),
                    payload: None,
                    runtime_variables: None,
                    filter_secrets: Some(true),
                },
                false,
                test_intercom_callback(),
                None,
                None,
                std::collections::HashMap::new(),
            )
            .await
            .unwrap();
            run.concurrency_limit = 3;

            run.execute(state).await;

            assert!(matches!(run.get_status().await, RunStatus::Failed));
            let traces = run.get_traces().await;
            assert!(traces.iter().flat_map(|trace| &trace.logs).any(|log| {
                log.log_level == LogLevel::Error && log.message.contains("Concurrency limit of 3")
            }));
        }

        #[tokio::test]
        async fn failure_closes_resources() {
            let logic = logic(true, None);
            let (mut run, state) = make_run(logic.clone(), false).await;
            run.execute(state).await;
            assert!(matches!(run.get_status().await, RunStatus::Failed));
            assert!(
                logic.observed.lock().unwrap()[0]
                    .closed
                    .load(Ordering::SeqCst)
            );
        }

        #[tokio::test]
        async fn cancellation_closes_resources_from_a_pending_node() {
            let started = Arc::new(tokio::sync::Notify::new());
            let logic = logic(false, Some(started.clone()));
            let (mut run, state) = make_run(logic.clone(), false).await;
            let cancellation = CancellationToken::new();
            run.set_cancellation_token(cancellation.clone());
            tokio::join!(run.execute(state), async {
                started.notified().await;
                cancellation.cancel();
            });
            assert!(matches!(run.get_status().await, RunStatus::Stopped));
            assert!(
                logic.observed.lock().unwrap()[0]
                    .closed
                    .load(Ordering::SeqCst)
            );
        }

        #[tokio::test]
        async fn dropping_execution_future_closes_resources_while_run_is_retained() {
            let started = Arc::new(tokio::sync::Notify::new());
            let logic = logic(false, Some(started.clone()));
            let (mut run, state) = make_run(logic.clone(), false).await;
            let mut execution = Box::pin(run.execute(state));
            tokio::select! {
                _ = &mut execution => panic!("pending node returned"),
                _ = started.notified() => {}
            }
            drop(execution);
            assert!(run.meta.resources.is_closed());
            assert!(
                logic.observed.lock().unwrap()[0]
                    .closed
                    .load(Ordering::SeqCst)
            );
        }

        #[tokio::test]
        async fn debug_steps_keep_resources_between_nodes_then_close_them() {
            let logic = logic(false, None);
            let (mut run, state) = make_run(logic.clone(), true).await;
            assert!(run.debug_step(state.clone()).await);
            assert!(
                !logic.observed.lock().unwrap()[0]
                    .closed
                    .load(Ordering::SeqCst)
            );
            assert!(!run.debug_step(state).await);
            let observed = logic.observed.lock().unwrap();
            assert!(Arc::ptr_eq(&observed[0], &observed[1]));
            assert!(observed[0].closed.load(Ordering::SeqCst));
        }

        #[tokio::test]
        async fn dropping_last_run_owner_closes_resources_despite_retained_metadata() {
            let logic = logic(false, None);
            let (mut run, state) = make_run(logic.clone(), true).await;
            assert!(run.debug_step(state).await);
            let retained_meta = run.meta.clone();
            let retained_snapshot = run.get_run().await;
            let retained_run = run.clone();
            drop(run);
            assert!(!retained_meta.resources.is_closed());
            drop(retained_run);
            assert!(retained_meta.resources.is_closed());
            assert!(retained_snapshot.resources.is_closed());
            assert!(
                logic.observed.lock().unwrap()[0]
                    .closed
                    .load(Ordering::SeqCst)
            );
        }
    }

    mod variable_overrides {
        use super::*;
        use crate::flow::pin::ValueType;
        use crate::flow::variable::VariableType;
        use std::collections::HashMap;

        fn var(name: &str, value: &str) -> Variable {
            let mut variable = Variable::new(name, VariableType::String, ValueType::Normal);
            variable.default_value =
                Some(flow_like_types::json::to_vec(&flow_like_types::json::json!(value)).unwrap());
            variable
        }

        fn resolved(
            board_variable: &Variable,
            runtime: &HashMap<String, Variable>,
            event: &HashMap<String, Variable>,
            filter_secrets: bool,
        ) -> String {
            let picked =
                resolve_variable_override("v1", board_variable, runtime, event, filter_secrets);
            String::from_utf8(picked.default_value.clone().unwrap()).unwrap()
        }

        fn map(variable: Variable) -> HashMap<String, Variable> {
            HashMap::from([("v1".to_string(), variable)])
        }

        /// The regression this whole feature rests on: before layering, a
        /// runtime_configured variable took the runtime branch and never looked at
        /// the event, so cron/rest/mcp overrides were silently dead.
        #[test]
        fn runtime_configured_var_falls_back_to_the_event_override() {
            let mut board_variable = var("API_KEY", "board");
            board_variable.runtime_configured = true;

            assert_eq!(
                resolved(
                    &board_variable,
                    &HashMap::new(),
                    &map(var("API_KEY", "event")),
                    true,
                ),
                "\"event\""
            );
        }

        #[test]
        fn caller_supplied_runtime_var_beats_the_event_override() {
            let mut board_variable = var("API_KEY", "board");
            board_variable.runtime_configured = true;

            assert_eq!(
                resolved(
                    &board_variable,
                    &map(var("API_KEY", "runtime")),
                    &map(var("API_KEY", "event")),
                    true,
                ),
                "\"runtime\""
            );
        }

        #[test]
        fn board_default_stands_when_neither_channel_supplies_one() {
            let mut board_variable = var("API_KEY", "board");
            board_variable.runtime_configured = true;

            assert_eq!(
                resolved(&board_variable, &HashMap::new(), &HashMap::new(), true),
                "\"board\""
            );
        }

        /// Desktop runs with filter_secrets off, which used to route every secret
        /// down the runtime branch and drop its event override too.
        #[test]
        fn trusted_local_secret_still_falls_back_to_the_event_override() {
            let mut board_variable = var("TOKEN", "board");
            board_variable.secret = true;

            assert_eq!(
                resolved(
                    &board_variable,
                    &HashMap::new(),
                    &map(var("TOKEN", "event")),
                    false,
                ),
                "\"event\""
            );
        }

        #[test]
        fn untrusted_caller_cannot_inject_a_secret() {
            let mut board_variable = var("TOKEN", "board");
            board_variable.secret = true;

            assert_eq!(
                resolved(
                    &board_variable,
                    &map(var("TOKEN", "injected")),
                    &HashMap::new(),
                    true,
                ),
                "\"board\""
            );
        }

        #[test]
        fn exposed_var_keeps_taking_its_event_override() {
            let mut board_variable = var("LIMIT", "board");
            board_variable.exposed = true;

            assert_eq!(
                resolved(
                    &board_variable,
                    &HashMap::new(),
                    &map(var("LIMIT", "event")),
                    true,
                ),
                "\"event\""
            );
        }

        /// A plain internal variable is not addressable from either channel.
        #[test]
        fn plain_var_ignores_both_channels() {
            let board_variable = var("INTERNAL", "board");

            assert_eq!(
                resolved(
                    &board_variable,
                    &map(var("INTERNAL", "runtime")),
                    &map(var("INTERNAL", "event")),
                    false,
                ),
                "\"board\""
            );
        }
    }

    async fn background_flush_run() -> InternalRun {
        let state = state_with_noop_node().await;
        InternalRun::new(
            "test-app",
            Arc::new(Board::new_detached(
                Some("background-flush".into()),
                Path::default(),
            )),
            None,
            &state,
            &Profile::default(),
            &RunPayload {
                id: "unused-entry".into(),
                payload: None,
                runtime_variables: None,
                filter_secrets: None,
            },
            false,
            test_intercom_callback(),
            None,
            None,
            std::collections::HashMap::new(),
        )
        .await
        .expect("build run")
    }

    #[tokio::test]
    async fn background_flush_cancelled_before_start_never_waits_for_timer() {
        let run = background_flush_run().await;
        let cancel = CancellationToken::new();
        cancel.cancel();
        let task = flush_run_periodically(run.run.clone(), Duration::from_secs(60), cancel);
        futures::pin_mut!(task);

        assert!(
            futures::poll!(&mut task).is_ready(),
            "a completed short run must not wait for the initial timer tick"
        );
    }

    #[tokio::test]
    async fn background_flush_wait_is_interrupted_by_cancellation() {
        let run = background_flush_run().await;
        let cancel = CancellationToken::new();
        let task = flush_run_periodically(run.run.clone(), Duration::from_secs(60), cancel.clone());
        futures::pin_mut!(task);

        assert!(futures::poll!(&mut task).is_pending());
        cancel.cancel();
        assert!(
            futures::poll!(&mut task).is_ready(),
            "cancellation must interrupt the first flush wait"
        );
    }

    #[cfg(feature = "flow-runtime")]
    mod log_flush {
        use super::*;
        use flow_like_storage::arrow_array::Int32Array;
        use flow_like_storage::arrow_schema::{DataType, Field, Schema};
        use std::sync::atomic::AtomicUsize;

        async fn run_with_log_db(connects: Arc<AtomicUsize>) -> (Arc<FlowLikeState>, InternalRun) {
            let uri = format!("memory://run-logs-{}", create_id());
            let mut config = FlowLikeConfig::new();
            config.register_build_logs_database(Arc::new(move |_path: Path| {
                connects.fetch_add(1, Ordering::SeqCst);
                flow_like_storage::lancedb::connect(&uri)
            }));
            let state = Arc::new(FlowLikeState::new(
                config,
                HTTPClient::new_without_refetch(),
            ));
            let board = Board::new_detached(Some("log-flush".to_string()), Path::default());
            let payload = RunPayload {
                id: "unused-entry".to_string(),
                payload: None,
                runtime_variables: None,
                filter_secrets: Some(true),
            };
            let run = InternalRun::new(
                "test-app",
                Arc::new(board),
                None,
                &state,
                &Profile::default(),
                &payload,
                false,
                test_intercom_callback(),
                None,
                None,
                std::collections::HashMap::new(),
            )
            .await
            .expect("build run");
            (state, run)
        }

        async fn flush(run: &InternalRun, message: &str) -> FlushResult {
            let prepared = {
                let mut run = run.run.lock().await;
                run.push_node_log("node", None, message, LogLevel::Info);
                run.prepare_flush(false)
                    .expect("prepare flush")
                    .expect("log database configured")
            };
            prepared.write().await.expect("flush logs")
        }

        async fn cached_table(run: &InternalRun) -> flow_like_storage::lancedb::Table {
            run.run
                .lock()
                .await
                .log_table
                .get()
                .expect("flush caches the log table")
        }

        #[tokio::test]
        async fn explicit_log_flush_policy_overrides_defaults_for_every_context_path() {
            let (_state, mut run) = run_with_log_db(Arc::new(AtomicUsize::new(0))).await;
            run.set_log_flush_policy(Duration::from_secs(30), 250)
                .await
                .unwrap();

            assert_eq!(run.log_flush_interval, Duration::from_secs(30));
            assert_eq!(run.meta.log_flush_interval, Duration::from_secs(30));
            assert_eq!(run.meta.log_spill_threshold, 250);
            {
                let shared = run.run.lock().await;
                assert_eq!(shared.log_flush_interval, Duration::from_secs(30));
                assert_eq!(shared.log_spill_threshold, 250);
            }

            run.set_log_flush_policy(Duration::ZERO, 0).await.unwrap();
            assert_eq!(run.meta.log_flush_interval, DEFAULT_RUN_LOG_FLUSH_INTERVAL);
            assert_eq!(run.meta.log_spill_threshold, 1);
            let shared = run.run.lock().await;
            assert_eq!(shared.log_flush_interval, DEFAULT_RUN_LOG_FLUSH_INTERVAL);
            assert_eq!(shared.log_spill_threshold, 1);
        }

        #[tokio::test]
        async fn final_flush_keeps_short_run_and_error_logs_below_the_batch_threshold() {
            for failed in [false, true] {
                let (_state, mut run) = run_with_log_db(Arc::new(AtomicUsize::new(0))).await;
                run.set_log_flush_policy(Duration::from_secs(60), 500)
                    .await
                    .unwrap();
                let prepared = {
                    let mut shared = run.run.lock().await;
                    shared.status = if failed {
                        RunStatus::Failed
                    } else {
                        RunStatus::Success
                    };
                    shared.push_node_log("node", None, "final diagnostic", LogLevel::Error);
                    shared.prepare_flush(true).unwrap().unwrap()
                };
                assert_eq!(prepared.arrow_batch.num_rows(), 1);
                assert_eq!(prepared.meta.as_ref().unwrap().logs, Some(1));
                assert_eq!(matches!(run.get_status().await, RunStatus::Failed), failed);
                prepared.write().await.unwrap();
                assert_eq!(cached_table(&run).await.count_rows(None).await.unwrap(), 1);
            }
        }

        #[tokio::test]
        async fn a_run_that_logged_nothing_leaves_no_table_and_reads_as_empty() {
            let (state, run) = run_with_log_db(Arc::new(AtomicUsize::new(0))).await;
            let prepared = run.run.lock().await.prepare_flush(true).unwrap().unwrap();
            assert_eq!(prepared.arrow_batch.num_rows(), 0);

            let result = prepared.write().await.unwrap();

            assert!(!result.created_table);
            let meta = result.meta.expect("the final flush still reports the run");
            assert_eq!(meta.logs, Some(0));
            assert!(run.run.lock().await.log_table.get().is_none());
            assert!(
                state
                    .query_run(&meta, "", None, None)
                    .await
                    .unwrap()
                    .is_empty()
            );

            let lost = LogMeta {
                logs: Some(3),
                ..meta
            };
            let error = state.query_run(&lost, "", None, None).await.unwrap_err();
            assert!(error.chain().any(|cause| matches!(
                cause.downcast_ref::<flow_like_storage::lancedb::Error>(),
                Some(flow_like_storage::lancedb::Error::TableNotFound { .. })
            )));
        }

        async fn quiet_run(status: RunStatus, levels: &[LogLevel]) -> (Arc<FlowLikeState>, InternalRun, FlushResult, Option<LogSummary>) {
            let (state, run) = run_with_log_db(Arc::new(AtomicUsize::new(0))).await;
            let prepared = {
                let mut shared = run.run.lock().await;
                shared.log_retention.retention = LogRetention::OnIssues;
                for (index, level) in levels.iter().enumerate() {
                    shared.push_node_log("node", None, &format!("message {index}"), *level);
                }
                shared.prepare_flush(false).unwrap().unwrap()
            };
            let midway = prepared.write().await.unwrap();
            let held_back = !levels.iter().any(|level| *level >= LogLevel::Warn);
            assert_eq!(midway.created_table, !held_back);
            let prepared = {
                let mut shared = run.run.lock().await;
                shared.status = status;
                shared.prepare_flush(true).unwrap().unwrap()
            };
            let summary = prepared.summary.clone();
            let mut result = prepared.write().await.unwrap();
            result.created_table |= midway.created_table;
            (state, run, result, summary)
        }

        #[tokio::test]
        async fn a_clean_quiet_run_skips_the_table_and_reads_as_empty() {
            let (state, run, result, summary) = quiet_run(
                RunStatus::Success,
                &[LogLevel::Info, LogLevel::Info, LogLevel::Debug],
            )
            .await;

            assert!(!result.created_table);
            let meta = result.meta.expect("the final flush reports the run");
            assert_eq!(meta.logs, Some(0));
            assert_eq!(meta.logs_not_kept, Some(3));
            assert!(run.run.lock().await.log_table.get().is_none());
            let summary = summary.expect("a quiet run still has a summary");
            assert!(!summary.full_logs);
            assert_eq!(summary.logs_not_kept, 3);
            assert_eq!(summary.total, 3);
            assert!(
                state
                    .query_run(&meta, "", None, None)
                    .await
                    .unwrap()
                    .is_empty()
            );
        }

        #[tokio::test]
        async fn a_warning_keeps_every_row_of_a_quiet_run() {
            let (_state, run, result, summary) = quiet_run(
                RunStatus::Success,
                &[LogLevel::Info, LogLevel::Warn, LogLevel::Info],
            )
            .await;

            assert!(result.created_table);
            let meta = result.meta.unwrap();
            assert_eq!(meta.logs, Some(3));
            assert_eq!(meta.logs_not_kept, None);
            assert!(summary.unwrap().full_logs);
            assert_eq!(cached_table(&run).await.count_rows(None).await.unwrap(), 3);
        }

        #[tokio::test]
        async fn a_failed_quiet_run_keeps_its_rows() {
            let (_state, run, result, _summary) =
                quiet_run(RunStatus::Failed, &[LogLevel::Info, LogLevel::Info]).await;

            assert!(result.created_table);
            assert_eq!(result.meta.unwrap().logs, Some(2));
            assert_eq!(cached_table(&run).await.count_rows(None).await.unwrap(), 2);
        }

        #[tokio::test]
        async fn full_retention_keeps_a_clean_run() {
            let (_state, run) = run_with_log_db(Arc::new(AtomicUsize::new(0))).await;
            let prepared = {
                let mut shared = run.run.lock().await;
                shared.push_node_log("node", None, "fine", LogLevel::Info);
                shared.status = RunStatus::Success;
                shared.prepare_flush(true).unwrap().unwrap()
            };
            let result = prepared.write().await.unwrap();
            assert!(result.created_table);
            assert_eq!(result.meta.unwrap().logs_not_kept, None);
        }

        #[tokio::test]
        async fn cancellation_flush_does_not_wait_for_the_configured_interval() {
            let (_state, mut run) = run_with_log_db(Arc::new(AtomicUsize::new(0))).await;
            run.set_log_flush_policy(Duration::from_secs(60), 500)
                .await
                .unwrap();
            run.run
                .lock()
                .await
                .push_node_log("node", None, "tail", LogLevel::Info);
            let meta = flow_like_types::tokio::time::timeout(
                Duration::from_secs(5),
                run.flush_logs_cancelled(),
            )
            .await
            .expect("cancellation must not wait for the 60-second interval")
            .unwrap()
            .unwrap();
            assert_eq!(meta.logs, Some(2));
            assert!(matches!(run.get_status().await, RunStatus::Stopped));
            assert_eq!(cached_table(&run).await.count_rows(None).await.unwrap(), 2);
        }

        #[tokio::test]
        async fn flushes_append_through_one_connection_on_the_run_session() {
            let connects = Arc::new(AtomicUsize::new(0));
            let (state, run) = run_with_log_db(connects.clone()).await;

            assert!(flush(&run, "first").await.created_table);
            assert!(!flush(&run, "second").await.created_table);

            assert_eq!(connects.load(Ordering::SeqCst), 1);
            let table = cached_table(&run).await;
            assert_eq!(table.count_rows(None).await.unwrap(), 2);
            let dataset = table.dataset().unwrap().get().await.unwrap();
            assert!(Arc::ptr_eq(&dataset.session(), &state.lance_session));
        }

        #[tokio::test]
        async fn execute_deferred_returns_the_meta_before_the_log_table_exists() {
            let (state, mut run) = run_with_log_db(Arc::new(AtomicUsize::new(0))).await;
            run.run
                .lock()
                .await
                .push_node_log("node", None, "deferred", LogLevel::Info);

            let (meta, pending) = run.execute_deferred(state).await;

            assert!(meta.is_some());
            assert!(run.run.lock().await.log_table.get().is_none());
            assert!(!run.run.lock().await.log_initialized);

            pending.persist().await.expect("persist final logs");

            assert!(run.run.lock().await.log_initialized);
            assert_eq!(cached_table(&run).await.count_rows(None).await.unwrap(), 1);
        }

        #[tokio::test]
        async fn execute_still_returns_the_meta_with_the_table_written() {
            let (state, mut run) = run_with_log_db(Arc::new(AtomicUsize::new(0))).await;
            run.run
                .lock()
                .await
                .push_node_log("node", None, "immediate", LogLevel::Info);

            let meta = run.execute(state).await;

            assert!(meta.is_some());
            assert_eq!(cached_table(&run).await.count_rows(None).await.unwrap(), 1);
        }

        #[tokio::test]
        async fn failed_append_on_the_cached_table_reconnects_on_retry() {
            let connects = Arc::new(AtomicUsize::new(0));
            let (_state, run) = run_with_log_db(connects.clone()).await;
            let schema = Arc::new(Schema::new(vec![Field::new("x", DataType::Int32, false)]));
            let batch =
                RecordBatch::try_new(schema, vec![Arc::new(Int32Array::from(vec![1]))]).unwrap();
            let stale =
                flow_like_storage::lancedb::connect(&format!("memory://stale-{}", create_id()))
                    .execute()
                    .await
                    .unwrap()
                    .create_table("stale", batch)
                    .execute()
                    .await
                    .unwrap();
            run.run.lock().await.log_table.set(Some(stale));

            assert!(flush(&run, "after stale handle").await.created_table);

            assert_eq!(connects.load(Ordering::SeqCst), 1);
            let table = cached_table(&run).await;
            assert_eq!(table.name(), run.run.lock().await.id);
            assert_eq!(table.count_rows(None).await.unwrap(), 1);
        }
    }

    /// The gates in nodes and host functions key off the run's environment,
    /// whose default is the permissive `Local`. A run built on a server-side
    /// state must therefore be `Server` even when the entry point never calls
    /// `set_execution_environment` — otherwise a forgotten call fails open.
    #[tokio::test]
    async fn run_inherits_server_environment_from_state_without_explicit_set() {
        let mut state =
            FlowLikeState::new(FlowLikeConfig::new(), HTTPClient::new_without_refetch());
        state.execution_environment = ExecutionEnvironment::Server;
        let state = Arc::new(state);
        let board = Board::new_detached(Some("env-inherit".to_string()), Path::default());
        let payload = RunPayload {
            id: "unused-entry".to_string(),
            payload: None,
            runtime_variables: None,
            filter_secrets: Some(true),
        };
        let intercom = BufferedInterComHandler::new(
            Arc::new(|_events| Box::pin(async { Ok(()) })),
            Some(100),
            Some(400),
            Some(false),
        );
        let run = InternalRun::new(
            "test-app",
            Arc::new(board),
            None,
            &state,
            &Profile::default(),
            &payload,
            false,
            intercom.into_callback(),
            None,
            None,
            std::collections::HashMap::new(),
        )
        .await
        .expect("build run");

        assert_eq!(run.meta.environment, ExecutionEnvironment::Server);
        assert!(
            run.meta
                .environment
                .ensure_no_ambient_credentials("test", "environment")
                .is_err(),
            "server runs must refuse ambient credentials"
        );

        let local_state = Arc::new(FlowLikeState::new(
            FlowLikeConfig::new(),
            HTTPClient::new_without_refetch(),
        ));
        let local_board = Board::new_detached(Some("env-local".to_string()), Path::default());
        let local_run = InternalRun::new(
            "test-app",
            Arc::new(local_board),
            None,
            &local_state,
            &Profile::default(),
            &payload,
            false,
            BufferedInterComHandler::new(
                Arc::new(|_events| Box::pin(async { Ok(()) })),
                Some(100),
                Some(400),
                Some(false),
            )
            .into_callback(),
            None,
            None,
            std::collections::HashMap::new(),
        )
        .await
        .expect("build run");
        assert_eq!(local_run.meta.environment, ExecutionEnvironment::Local);
    }

    #[tokio::test]
    async fn deferred_errors_are_recorded_against_the_originating_node() {
        let state = Arc::new(FlowLikeState::new(
            FlowLikeConfig::new(),
            HTTPClient::new_without_refetch(),
        ));
        let mut board = Board::new_detached(Some("deferred-error".to_string()), Path::default());
        // Mandatory deferred-write diagnostics must survive even when the
        // board's normal log filter is stricter than Error.
        board.log_level = LogLevel::Fatal;
        let payload = RunPayload {
            id: "unused-entry".to_string(),
            payload: None,
            runtime_variables: None,
            filter_secrets: Some(true),
        };
        let intercom = BufferedInterComHandler::new(
            Arc::new(|_events| Box::pin(async { Ok(()) })),
            Some(100),
            Some(400),
            Some(false),
        );
        let mut run = InternalRun::new(
            "test-app",
            Arc::new(board),
            None,
            &state,
            &Profile::default(),
            &payload,
            false,
            intercom.into_callback(),
            None,
            None,
            std::collections::HashMap::new(),
        )
        .await
        .expect("build run");

        run.completion_callbacks.write().await.push(Arc::new(|run| {
            Box::pin(async move {
                run.log_node_error(
                    "writer-node",
                    Some("writer-operation".to_string()),
                    "Database upsert failed: one row was not persisted",
                )
                .await;
                Err(anyhow!("deferred database write failed"))
            })
        }));

        run.execute(state).await;

        assert!(matches!(run.get_status().await, RunStatus::Failed));
        assert!(
            run.completion_callbacks.read().await.is_empty(),
            "completion callbacks must not leak into a forked execution"
        );
        let traces = run.get_traces().await;
        assert_eq!(traces.len(), 1);
        assert_eq!(traces[0].node_id.as_ref(), "writer-node");
        assert_eq!(traces[0].logs.len(), 1);
        assert_eq!(traces[0].logs[0].node_id.as_deref(), Some("writer-node"));
        assert_eq!(
            traces[0].logs[0].operation_id.as_deref(),
            Some("writer-operation")
        );
        assert_eq!(traces[0].logs[0].log_level, LogLevel::Error);
    }

    #[tokio::test]
    async fn explicit_layer_body_start_node_seeds_and_reseeds_the_run() {
        let state = state_with_noop_node().await;
        let (board, entry_node_id) = layer_entry_board(true);
        let payload = RunPayload {
            id: entry_node_id.clone(),
            payload: None,
            runtime_variables: None,
            filter_secrets: Some(true),
        };
        let mut run = InternalRun::new(
            "test-app",
            Arc::new(board),
            None,
            &state,
            &Profile::default(),
            &payload,
            false,
            test_intercom_callback(),
            None,
            None,
            std::collections::HashMap::new(),
        )
        .await
        .expect("build layer-entry run");

        assert_eq!(run.stack.len(), 1);
        assert_eq!(run.stack.stack[0].node.node_id(), entry_node_id);
        run.execute(state.clone()).await;
        assert_eq!(run.meta.get_nodes_executed(), 1);
        assert!(matches!(run.get_status().await, RunStatus::Success));

        run.fork().await.expect("reseed explicit layer entry");
        assert_eq!(run.stack.len(), 1);
        run.execute(state).await;
        assert_eq!(run.meta.get_nodes_executed(), 1);
        assert!(matches!(run.get_status().await, RunStatus::Success));
    }

    #[tokio::test]
    async fn non_start_layer_body_node_remains_function_only() {
        let state = state_with_noop_node().await;
        let (board, internal_node_id) = layer_entry_board(false);
        let payload = RunPayload {
            id: internal_node_id,
            payload: None,
            runtime_variables: None,
            filter_secrets: Some(true),
        };
        let mut run = InternalRun::new(
            "test-app",
            Arc::new(board),
            None,
            &state,
            &Profile::default(),
            &payload,
            false,
            test_intercom_callback(),
            None,
            None,
            std::collections::HashMap::new(),
        )
        .await
        .expect("build function-only layer run");

        assert_eq!(run.stack.len(), 0);
        let error = run.fork().await.unwrap_err().to_string();
        assert!(error.contains("not an entry node"), "{error}");
    }

    #[tokio::test]
    async fn tagged_non_start_function_node_preserves_direct_execution_compatibility() {
        let state = state_with_noop_node().await;
        let (board, internal_node_id) = tagged_layer_entry_board(false);
        let payload = RunPayload {
            id: internal_node_id,
            payload: None,
            runtime_variables: None,
            filter_secrets: Some(true),
        };
        let mut run = InternalRun::new(
            "test-app",
            Arc::new(board),
            None,
            &state,
            &Profile::default(),
            &payload,
            false,
            test_intercom_callback(),
            None,
            None,
            std::collections::HashMap::new(),
        )
        .await
        .expect("build tagged function-only run");

        assert_eq!(run.stack.len(), 1);
        assert_eq!(run.stack.stack[0].node.node_id(), payload.id);
        assert!(
            run.entry_scope.is_none(),
            "legacy direct targets must retain their pre-layer variable behavior"
        );
        run.execute(state).await;
        assert!(matches!(run.get_status().await, RunStatus::Success));
        run.fork()
            .await
            .expect("tagged Board.nodes targets remain directly executable");
        assert_eq!(run.stack.len(), 1);
    }

    #[tokio::test]
    async fn tagged_layer_entry_shares_and_resets_function_local_variables() {
        let entry_values = Arc::new(std::sync::Mutex::new(Vec::new()));
        let probe_values = Arc::new(std::sync::Mutex::new(Vec::new()));
        let entry_logic: Arc<dyn NodeLogic> = Arc::new(ScopedEntryLogic {
            values_before_write: entry_values.clone(),
        });
        let probe_logic: Arc<dyn NodeLogic> = Arc::new(ScopedProbeLogic {
            observed_values: probe_values.clone(),
        });
        let state = state_with_node_logics(vec![entry_logic.clone(), probe_logic.clone()]).await;
        let (board, entry_id) = scoped_layer_entry_board(&entry_logic, &probe_logic);

        let payload = RunPayload {
            id: entry_id,
            payload: None,
            runtime_variables: None,
            filter_secrets: Some(true),
        };
        let mut run = start_run(&state, &board, &payload).await;

        run.execute(state.clone()).await;
        assert_eq!(run.meta.get_nodes_executed(), 2);
        assert!(matches!(run.get_status().await, RunStatus::Success));

        run.fork().await.expect("reseed scoped layer entry");
        run.execute(state).await;
        assert_eq!(run.meta.get_nodes_executed(), 2);
        assert!(matches!(run.get_status().await, RunStatus::Success));
        assert_eq!(
            *entry_values.lock().expect("entry observations"),
            vec![
                flow_like_types::json::json!("layer-default"),
                flow_like_types::json::json!("layer-default"),
            ]
        );
        assert_eq!(
            *probe_values.lock().expect("probe observations"),
            vec![
                flow_like_types::json::json!("layer-mutated"),
                flow_like_types::json::json!("layer-mutated"),
            ]
        );
    }

    /// The entry checkpointed after its first step resumes with the function-local value that
    /// step wrote, not the layer default a fresh run starts with.
    #[tokio::test]
    async fn a_resumed_layer_entry_keeps_its_function_local_variables() {
        let entry_values = Arc::new(std::sync::Mutex::new(Vec::new()));
        let probe_values = Arc::new(std::sync::Mutex::new(Vec::new()));
        let entry_logic: Arc<dyn NodeLogic> = Arc::new(ScopedEntryLogic {
            values_before_write: entry_values.clone(),
        });
        let probe_logic: Arc<dyn NodeLogic> = Arc::new(ScopedProbeLogic {
            observed_values: probe_values.clone(),
        });
        let state = state_with_node_logics(vec![entry_logic.clone(), probe_logic.clone()]).await;
        let (board, entry_id) = scoped_layer_entry_board(&entry_logic, &probe_logic);
        let payload = RunPayload {
            id: entry_id,
            payload: None,
            runtime_variables: None,
            filter_secrets: Some(true),
        };

        let mut first = start_run(&state, &board, &payload).await;
        assert!(first.debug_step(state.clone()).await);
        let bytes = first
            .checkpoint()
            .await
            .expect("checkpoint the layer entry")
            .encode();
        let checkpoint = RunCheckpoint::decode(&bytes).expect("the checkpoint decodes");
        assert_eq!(
            checkpoint.entry_variables,
            vec![(
                SCOPED_VARIABLE_ID.to_string(),
                crate::flow::cell::Cell::from(flow_like_types::json::json!("layer-mutated"))
            )]
        );

        let mut resumed = start_run(&state, &board, &payload).await;
        resumed
            .resume_from(&checkpoint)
            .await
            .expect("resume the layer entry");
        resumed.execute(state.clone()).await;
        assert!(matches!(resumed.get_status().await, RunStatus::Success));
        assert_eq!(resumed.meta.get_nodes_executed(), 2);
        assert_eq!(
            *entry_values.lock().expect("entry observations"),
            vec![flow_like_types::json::json!("layer-default")]
        );
        assert_eq!(
            *probe_values.lock().expect("probe observations"),
            vec![flow_like_types::json::json!("layer-mutated")]
        );

        let pixels = flow_like_types::image::DynamicImage::ImageRgb8(
            flow_like_types::image::RgbImage::from_fn(3, 2, |x, y| {
                flow_like_types::image::Rgb([x as u8, y as u8, 7])
            }),
        );
        let image_id = images::add_image(&first.cache, pixels.clone()).await;
        let copy_id = images::copy_image(&first.cache, &image_id)
            .await
            .expect("copy the image");
        let checkpoint = RunCheckpoint::decode(
            &first
                .checkpoint()
                .await
                .expect("a run holding images checkpoints")
                .encode(),
        )
        .expect("the checkpoint with images decodes");
        assert_eq!(checkpoint.images.len(), 2);
        let mut with_images = start_run(&state, &board, &payload).await;
        with_images
            .resume_from(&checkpoint)
            .await
            .expect("resume a run holding images");
        for id in [&image_id, &copy_id] {
            let handle = images::image_handle(&with_images.cache, id)
                .await
                .expect("the resumed run holds the image");
            assert_eq!(*handle.lock().await, pixels);
        }

        struct ProcessLocal;
        impl Cacheable for ProcessLocal {
            fn as_any(&self) -> &dyn std::any::Any {
                self
            }
            fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
                self
            }
        }
        first
            .cache
            .write()
            .await
            .insert("process-local".to_string(), Arc::new(ProcessLocal));
        let refused = first.checkpoint().await.unwrap_err().to_string();
        assert!(
            refused.contains("execution cache holds process-local"),
            "{refused}"
        );
        first.cache.write().await.remove("process-local");
        first
            .completion_callbacks
            .write()
            .await
            .push(Arc::new(|_| Box::pin(async { Ok(()) })));
        let refused = first.checkpoint().await.unwrap_err().to_string();
        assert!(refused.contains("completion callback"), "{refused}");
    }

    async fn start_run(
        state: &Arc<FlowLikeState>,
        board: &Board,
        payload: &RunPayload,
    ) -> InternalRun {
        InternalRun::new(
            "test-app",
            Arc::new(board.clone()),
            None,
            state,
            &Profile::default(),
            payload,
            false,
            test_intercom_callback(),
            None,
            None,
            std::collections::HashMap::new(),
        )
        .await
        .expect("build scoped layer-entry run")
    }

    /// A Function layer declaring [`SCOPED_VARIABLE_ID`], with a start node that writes it and
    /// a probe after it that reads it, both in a collapsed sub-layer. Returns the start node.
    fn scoped_layer_entry_board(
        entry_logic: &Arc<dyn NodeLogic>,
        probe_logic: &Arc<dyn NodeLogic>,
    ) -> (Board, String) {
        let mut board =
            Board::new_detached(Some("scoped-layer-entry".to_string()), Path::default());
        board.variables.insert(
            SCOPED_VARIABLE_ID.to_string(),
            variable_with_default(
                SCOPED_VARIABLE_ID,
                flow_like_types::json::json!("global-default"),
            ),
        );

        let mut function_layer = Layer::new(
            "function-layer".to_string(),
            "Function Layer".to_string(),
            LayerType::Function,
        );
        function_layer.variables.insert(
            SCOPED_VARIABLE_ID.to_string(),
            variable_with_default(
                SCOPED_VARIABLE_ID,
                flow_like_types::json::json!("layer-default"),
            ),
        );
        let mut collapsed_layer = Layer::new(
            "collapsed-layer".to_string(),
            "Collapsed Layer".to_string(),
            LayerType::Collapsed,
        );
        collapsed_layer.parent_id = Some(function_layer.id.clone());
        board
            .layers
            .insert(function_layer.id.clone(), function_layer);
        board
            .layers
            .insert(collapsed_layer.id.clone(), collapsed_layer);

        let mut entry = entry_logic.get_node();
        entry.id = "scoped-entry-node".to_string();
        entry.layer = Some("collapsed-layer".to_string());
        entry.set_start(true);
        let entry_id = entry.id.clone();
        let entry_exec_pin = entry
            .get_pin_by_name("exec_out")
            .expect("entry execution output")
            .id
            .clone();

        let mut probe = probe_logic.get_node();
        probe.id = "scoped-probe-node".to_string();
        probe.layer = Some("collapsed-layer".to_string());
        let probe_id = probe.id.clone();
        let probe_exec_pin = probe
            .get_pin_by_name("exec_in")
            .expect("probe execution input")
            .id
            .clone();

        board.nodes.insert(entry_id.clone(), entry);
        board.nodes.insert(probe_id.clone(), probe);
        connect_pins(
            &mut board,
            &entry_id,
            &entry_exec_pin,
            &probe_id,
            &probe_exec_pin,
        )
        .expect("connect layer entry to its successor");
        (board, entry_id)
    }

    #[tokio::test]
    async fn top_level_non_start_node_keeps_direct_execution_behavior() {
        let state = state_with_noop_node().await;
        let mut board = Board::new_detached(Some("top-level-entry".to_string()), Path::default());
        let mut node = NoopLogic.get_node();
        node.id = "top-level-non-start".to_string();
        node.set_start(false);
        let node_id = node.id.clone();
        board.nodes.insert(node_id.clone(), node);
        let payload = RunPayload {
            id: node_id,
            payload: None,
            runtime_variables: None,
            filter_secrets: Some(true),
        };
        let run = InternalRun::new(
            "test-app",
            Arc::new(board),
            None,
            &state,
            &Profile::default(),
            &payload,
            false,
            test_intercom_callback(),
            None,
            None,
            std::collections::HashMap::new(),
        )
        .await
        .expect("build top-level direct run");

        assert_eq!(run.stack.len(), 1);
    }

    struct RerenderListLogic;

    #[async_trait]
    impl NodeLogic for RerenderListLogic {
        fn get_node(&self) -> Node {
            Node::new("rerender_list", "Rerender List", "", "Tests")
        }

        async fn run(&self, context: &mut ExecutionContext) -> flow_like_types::Result<()> {
            use flow_like_types::json::json;
            context
                .upsert_element("page/feed-list", json!({ "type": "clearChildren" }))
                .await?;
            context
                .upsert_element(
                    "page/feed-list",
                    json!({ "type": "pushChild", "childId": "row-2" }),
                )
                .await
        }
    }

    #[tokio::test]
    async fn a_run_that_detached_children_ends_with_prune_detached() {
        let logic: Arc<dyn NodeLogic> = Arc::new(RerenderListLogic);
        let state = state_with_node_logics(vec![logic]).await;
        let mut board = Board::new_detached(Some("rerender".to_string()), Path::default());
        let node = RerenderListLogic.get_node();
        let node_id = node.id.clone();
        board.nodes.insert(node_id.clone(), node);
        let payload = RunPayload {
            id: node_id,
            payload: None,
            runtime_variables: None,
            filter_secrets: Some(true),
        };
        let events = Arc::new(std::sync::Mutex::new(Vec::<Value>::new()));
        let sink = events.clone();
        let callback: InterComCallback = Some(Arc::new(move |event| {
            if event.event_type == "a2ui" {
                sink.lock().unwrap().push(event.payload);
            }
            Box::pin(async { Ok(()) })
        }));
        let mut run = InternalRun::new(
            "test-app",
            Arc::new(board),
            None,
            &state,
            &Profile::default(),
            &payload,
            false,
            callback,
            None,
            None,
            std::collections::HashMap::new(),
        )
        .await
        .expect("build rerender run");

        run.execute(state).await;

        let events = events.lock().unwrap();
        let kinds: Vec<&str> = events
            .iter()
            .map(|event| event["type"].as_str().unwrap_or_default())
            .collect();
        assert_eq!(kinds, ["upsertElement", "upsertElement", "pruneDetached"]);
        assert_eq!(
            events[2],
            flow_like_types::json::json!({
                "type": "pruneDetached",
                "element_ids": ["page/feed-list"]
            })
        );
    }

    #[test]
    fn fork_helpers_reseed_entry_and_clear_execution_counts() {
        let node_definition = Node::new("noop", "Noop", "Noop", "Tests");
        let node_id = node_definition.id.clone();
        let node = Arc::new(InternalNode::new(
            node_definition,
            AHashMap::new(),
            Arc::new(NoopLogic),
            AHashMap::new(),
        ));
        node.exec_calls.store(17, Ordering::Relaxed);
        let nodes = AHashMap::from([(node_id.clone(), node.clone())]);
        let nodes_executed = AtomicU64::new(23);

        reset_execution_counters(&nodes, &nodes_executed);
        let stack = stack_for_entry(&nodes, &node_id).expect("entry node should seed the stack");

        assert_eq!(node.exec_calls.load(Ordering::Relaxed), 0);
        assert_eq!(nodes_executed.load(Ordering::Relaxed), 0);
        assert_eq!(stack.len(), 1);
        assert_eq!(stack.stack[0].node.node_id(), node_id);
    }

    #[test]
    fn offline_apps_are_not_attributed_as_server_apps() {
        assert_eq!(
            model_usage_app_id_for_visibility("local-app", &AppVisibility::Offline),
            None
        );
    }

    #[test]
    fn server_backed_apps_keep_app_attribution() {
        for visibility in [
            AppVisibility::Public,
            AppVisibility::PublicRequestAccess,
            AppVisibility::Private,
            AppVisibility::Prototype,
        ] {
            assert_eq!(
                model_usage_app_id_for_visibility("cloud-app", &visibility),
                Some("cloud-app".to_string())
            );
        }
    }
}
