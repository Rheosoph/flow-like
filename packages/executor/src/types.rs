use flow_like::credentials::SharedCredentials;
use flow_like::flow::execution::{
    ExecutionMode, LogMeta, LogRetention, RunStatus, UserExecutionContext,
};
use flow_like::flow::variable::Variable;
use flow_like_types::OAuthTokenInput;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

pub use flow_like_types::channel::ChannelGrant;
pub use flow_like_types::dispatch::{CompiledArtifactRef, DispatchPayload, WasmPackageRef};

/// Board version as a tuple (major, minor, patch)
pub type BoardVersion = (u32, u32, u32);

/// Request to execute a flow
/// The API is responsible for resolving events to board_id + board_version before dispatch.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExecutionRequest {
    /// Computed from the wire payload before typed conversion; never accepted from JSON.
    #[serde(skip)]
    pub(crate) dispatch_hash: Option<String>,
    /// Broker job identifier. Queue runtimes bind their ownership lease to
    /// this value; direct runtimes may leave it empty.
    #[serde(default)]
    pub job_id: String,
    /// Credentials for storage access (meta, content, logs buckets)
    pub credentials: SharedCredentials,
    /// Application ID
    pub app_id: String,
    /// Board ID to execute (required)
    pub board_id: String,
    /// Board version as tuple (major, minor, patch) - pre-resolved by API
    #[serde(skip_serializing_if = "Option::is_none")]
    pub board_version: Option<BoardVersion>,
    /// Exact source object ETag for a floating Latest board.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub board_etag: Option<String>,
    /// Node ID to start execution from
    pub node_id: String,
    /// Serialized Event struct when executing via event trigger (optional)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event_json: Option<String>,
    /// Input payload for the execution
    #[serde(skip_serializing_if = "Option::is_none")]
    pub payload: Option<serde_json::Value>,
    /// JWT containing callback_url and run metadata
    pub executor_jwt: String,
    /// OAuth tokens keyed by provider name
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oauth_tokens: Option<HashMap<String, OAuthTokenInput>>,
    /// Whether to stream node state updates (true for interactive boards, false for events/background)
    #[serde(default)]
    pub stream_state: bool,
    /// Execution mode hint from the API dispatch path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution_mode: Option<ExecutionMode>,
    /// Runtime-configured variables to override board variables
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime_variables: Option<HashMap<String, Variable>>,
    /// User execution context (role, permissions, attributes)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_context: Option<UserExecutionContext>,
    /// User profile (bits, hubs, settings) - pre-filtered for cloud deployments
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<serde_json::Value>,
    /// Pre-resolved WASM packages needed for this execution.
    /// Map of package_id → (version, wasm_hash) pre-resolved by the API from AppPackage records.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wasm_packages: Option<HashMap<String, WasmPackageRef>>,
    /// Channel credentials minted by the API: how this run waits for client replies.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel: Option<ChannelGrant>,
    /// Shadow/replay isolation: the run must not write app storage. Validated
    /// against the signed executor JWT claim before execution starts.
    #[serde(default)]
    pub shadow: bool,
    /// Started by a machine, not from the editor: see `DispatchPayload::automatic_run`.
    #[serde(default)]
    pub automatic_run: bool,
    /// The compiled board to run, as a presigned GET the API minted after
    /// assuring the artifact exists. Required: this runtime has no other way to
    /// obtain a board, so a payload without it is rejected rather than run.
    pub artifact: CompiledArtifactRef,
}

/// Result of an execution
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExecutionResult {
    /// Run ID from the JWT
    pub run_id: String,
    /// Final status
    pub status: ExecutionStatus,
    /// Output payload (if any)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output: Option<serde_json::Value>,
    /// Error message (if failed)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Execution duration in milliseconds
    pub duration_ms: u64,
}

/// The run-summary fields of a terminal report (`POST /execution/progress`
/// body, streaming `completed` payload). An absent field means unknown to the
/// reader, never empty.
#[derive(Debug, Clone, Default, Serialize)]
pub struct RunSummary {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub log_level: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub event_version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub nodes: Option<Vec<(String, u8)>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub logs: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub logs_not_kept: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub memory_peak_mb: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub memory_limit_mb: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub memory_exhausted: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host_kind: Option<String>,
}

impl RunSummary {
    /// Adds what the memory watchdog saw and where the run executed.
    pub fn with_instance(mut self, memory: crate::watchdog::MemoryReport) -> Self {
        self.memory_peak_mb = memory.peak_mb;
        self.memory_limit_mb = memory.limit_mb;
        self.memory_exhausted = memory.exhausted.then_some(true);
        self.host_kind = crate::watchdog::host_kind();
        self
    }
}

impl From<&LogMeta> for RunSummary {
    fn from(meta: &LogMeta) -> Self {
        RunSummary {
            log_level: Some(meta.log_level),
            event_version: meta.event_version.clone(),
            nodes: meta.nodes.clone(),
            logs: meta.logs,
            logs_not_kept: meta.logs_not_kept,
            ..RunSummary::default()
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum ExecutionStatus {
    Running,
    Completed,
    Failed,
    Cancelled,
}

impl ExecutionStatus {
    /// Converts the core run status after `InternalRun::execute` has finished.
    /// A still-running status at that boundary is invalid and must fail closed.
    pub fn from_final_run_status(status: &RunStatus) -> Self {
        match status {
            RunStatus::Success => Self::Completed,
            RunStatus::Failed => Self::Failed,
            RunStatus::Stopped => Self::Cancelled,
            RunStatus::Running => Self::Failed,
        }
    }
}

/// Event emitted during execution
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExecutionEvent {
    /// Unique event ID
    pub id: String,
    /// Run ID this event belongs to
    pub run_id: String,
    /// Sequence number for ordering
    pub sequence: i32,
    /// Event type (log, progress, output, error, chunk, etc.)
    pub event_type: EventType,
    /// Event payload
    pub payload: serde_json::Value,
    /// Timestamp when event was created
    pub created_at: chrono::DateTime<chrono::Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum EventType {
    Log,
    Progress,
    Output,
    Error,
    Chunk,
    NodeStart,
    NodeEnd,
    Custom(String),
}

fn decode_board_selector(
    wire_version: Option<BoardVersion>,
    board_etag: Option<String>,
) -> flow_like_types::Result<(Option<BoardVersion>, Option<String>)> {
    use flow_like_types::dispatch::ETAG_BOUND_LATEST_VERSION_SENTINEL;

    let board_etag = board_etag
        .map(|etag| etag.trim().to_string())
        .filter(|etag| !etag.is_empty());
    match (wire_version, board_etag) {
        (Some(version), Some(etag)) if version == ETAG_BOUND_LATEST_VERSION_SENTINEL => {
            Ok((None, Some(etag)))
        }
        (Some(version), None) if version == ETAG_BOUND_LATEST_VERSION_SENTINEL => Err(
            flow_like_types::anyhow!("ETag-bound Latest dispatch is missing board_etag"),
        ),
        (version, Some(_)) => Err(flow_like_types::anyhow!(
            "board_etag requires the ETag-bound Latest wire selector, got {version:?}"
        )),
        (version, None) => Ok((version, None)),
    }
}

impl ExecutionRequest {
    /// Automatic runs of an event that does not ask for full logs keep the log table only
    /// when they have issues. Editor runs, replays and every run without an event keep it.
    pub(crate) fn log_retention(
        &self,
        event: Option<&flow_like::flow::event::Event>,
    ) -> LogRetention {
        let automatic = self.automatic_run && !self.shadow;
        match event {
            Some(event) if automatic && !event.keep_full_logs => LogRetention::OnIssues,
            _ => LogRetention::Full,
        }
    }
}

impl TryFrom<DispatchPayload> for ExecutionRequest {
    type Error = flow_like_types::Error;

    fn try_from(p: DispatchPayload) -> Result<Self, Self::Error> {
        let dispatch_hash = flow_like_types::dispatch::dispatch_payload_hash(&p)?;
        let credentials: SharedCredentials = serde_json::from_value(p.credentials)?;
        let runtime_variables = p
            .runtime_variables
            .map(serde_json::from_value)
            .transpose()?;
        let user_context = p.user_context.map(serde_json::from_value).transpose()?;
        let execution_mode = match p.execution_mode.as_deref() {
            Some(value) => Some(ExecutionMode::parse(value).ok_or_else(|| {
                flow_like_types::anyhow!(
                    "Invalid execution_mode '{}'. Expected one of: sync, async, event, scheduled",
                    value
                )
            })?),
            None => None,
        };

        let (board_version, board_etag) = decode_board_selector(p.board_version, p.board_etag)?;
        let artifact = p.artifact.ok_or_else(|| {
            flow_like_types::anyhow!(
                "dispatch payload carries no compiled artifact reference; the API must be upgraded before this executor"
            )
        })?;

        Ok(Self {
            dispatch_hash: Some(dispatch_hash),
            job_id: p.job_id,
            credentials,
            app_id: p.app_id,
            board_id: p.board_id,
            board_version,
            board_etag,
            node_id: p.node_id,
            event_json: p.event_json,
            payload: p.payload,
            executor_jwt: p.executor_jwt,
            oauth_tokens: p.oauth_tokens,
            stream_state: p.stream_state,
            execution_mode,
            runtime_variables,
            user_context,
            profile: p.profile,
            wasm_packages: p.wasm_packages,
            channel: p.channel,
            shadow: p.shadow,
            automatic_run: p.automatic_run,
            artifact,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn final_core_run_status_is_not_masked_as_completed() {
        assert_eq!(
            ExecutionStatus::from_final_run_status(&RunStatus::Success),
            ExecutionStatus::Completed
        );
        assert_eq!(
            ExecutionStatus::from_final_run_status(&RunStatus::Failed),
            ExecutionStatus::Failed
        );
        assert_eq!(
            ExecutionStatus::from_final_run_status(&RunStatus::Stopped),
            ExecutionStatus::Cancelled
        );
        assert_eq!(
            ExecutionStatus::from_final_run_status(&RunStatus::Running),
            ExecutionStatus::Failed
        );
    }

    #[test]
    fn rejected_run_summary_reports_a_fatal_run_with_one_log_and_no_nodes() {
        use flow_like::flow::execution::rejection::{RejectedRun, RejectionStage};

        let meta = RejectedRun::new("app-1", "board-1", RejectionStage::Setup, "no channel")
            .with_event("event-1", Some("1.0.3".to_string()))
            .log_meta();

        assert_eq!(
            serde_json::to_value(RunSummary::from(&meta)).unwrap(),
            serde_json::json!({
                "log_level": 4,
                "event_version": "1.0.3",
                "nodes": [],
                "logs": 1
            })
        );
    }

    /// The JSON body `build_executor_payload` sends over every direct
    /// transport (HTTP, SSE, Lambda stream) for an ETag-bound Latest run.
    fn etag_latest_wire_json() -> serde_json::Value {
        serde_json::json!({
            "job_id": "job-1",
            "run_id": "run-1",
            "app_id": "app-1",
            "board_id": "board-1",
            "board_version": [u32::MAX, u32::MAX, u32::MAX],
            "board_etag": "etag-a",
            "node_id": "node-1",
            "user_id": "user-1",
            "credentials": {
                "Aws": {
                    "access_key_id": "AKIAIOSFODNN7EXAMPLE",
                    "secret_access_key": "secret",
                    "session_token": null,
                    "meta_bucket": "meta",
                    "content_bucket": "content",
                    "logs_bucket": "logs",
                    "region": "us-east-1",
                    "expiration": null
                }
            },
            "executor_jwt": "jwt",
            "callback_url": "https://api.example",
            "stream_state": true,
            "artifact": {
                "url": "https://meta.example/tmp/apps/app-1/compiled/drafts/board-1/etag-a_fp.flcb?sig",
                "path": "tmp/apps/app-1/compiled/drafts/board-1/etag-a_fp.flcb",
                "source_etag": "etag-a",
                "registry_fingerprint": "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
            }
        })
    }

    #[test]
    fn a_payload_without_a_compiled_artifact_is_rejected() {
        let mut json = etag_latest_wire_json();
        json.as_object_mut().unwrap().remove("artifact");
        let payload: DispatchPayload =
            serde_json::from_value(json).expect("the wire field is optional");
        let error = ExecutionRequest::try_from(payload)
            .expect_err("an executor cannot run without an artifact reference");
        assert!(
            error.to_string().contains("compiled artifact reference"),
            "{error}"
        );
    }

    #[test]
    fn dispatch_wire_payload_reaches_validation_with_the_sentinel_decoded() {
        use flow_like_types::dispatch::ETAG_BOUND_LATEST_VERSION_SENTINEL;

        let payload: DispatchPayload = serde_json::from_value(etag_latest_wire_json())
            .expect("wire body deserializes as DispatchPayload");
        let request = ExecutionRequest::try_from(payload).expect("selector decodes");
        assert_eq!(request.board_version, None);
        assert_eq!(request.board_etag.as_deref(), Some("etag-a"));

        // Deserializing the same body directly as ExecutionRequest (the old
        // router path) leaves the raw sentinel in place, which validation
        // rejects — the router must decode through DispatchPayload.
        let raw: ExecutionRequest = serde_json::from_value(etag_latest_wire_json())
            .expect("serde ignores the DispatchPayload-only fields");
        assert_eq!(raw.board_version, Some(ETAG_BOUND_LATEST_VERSION_SENTINEL));
        assert_eq!(raw.board_etag.as_deref(), Some("etag-a"));
    }

    #[test]
    fn etag_latest_wire_selector_is_explicit_and_fail_closed() {
        use flow_like_types::dispatch::ETAG_BOUND_LATEST_VERSION_SENTINEL;

        assert_eq!(
            decode_board_selector(
                Some(ETAG_BOUND_LATEST_VERSION_SENTINEL),
                Some(" etag-a ".into())
            )
            .unwrap(),
            (None, Some("etag-a".into()))
        );
        assert!(decode_board_selector(Some(ETAG_BOUND_LATEST_VERSION_SENTINEL), None).is_err());
        assert!(decode_board_selector(None, Some("etag-a".into())).is_err());
        assert_eq!(
            decode_board_selector(Some((1, 2, 3)), None).unwrap(),
            (Some((1, 2, 3)), None)
        );
    }
}
