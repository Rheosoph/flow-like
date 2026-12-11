//! Model completions from a local agent CLI, with Flow-Like owning history and tool execution.
//!
//! Each call starts a fresh CLI run that answers one structured assistant turn: its text and the
//! host function calls it requests. The host checks that turn against the request and runs the
//! CLI once more when the model can correct it. Streaming emits the checked final turn, so it
//! does not provide token latency.

use std::{collections::HashSet, marker::PhantomData, path::PathBuf, time::Duration};

#[cfg(not(target_family = "wasm"))]
use std::path::Path;

use anyhow::{Context, Result, anyhow, bail};
use rig::{
    OneOrMany,
    completion::{
        CompletionError, CompletionModel, CompletionRequest, CompletionResponse, GetTokenUsage,
        Message, Usage,
    },
    message::{AssistantContent, ToolChoice, UserContent},
    streaming::{RawStreamingChoice, RawStreamingToolCall, StreamingCompletionResponse},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::provider::ModelProvider;

pub(super) const MAX_TOOL_CALLS: usize = 32;
/// CLI runs per model call: the first, and one more when the model's turn was unusable.
#[cfg(not(target_family = "wasm"))]
pub(super) const MAX_ATTEMPTS: usize = 2;
#[cfg(not(target_family = "wasm"))]
const MAX_OUTPUT_BYTES: usize = 8 * 1024 * 1024;
#[cfg(not(target_family = "wasm"))]
const MAX_ERROR_BYTES: usize = 64 * 1024;
pub(super) const MAX_FAILURE_DETAIL_CHARS: usize = 800;

/// A local agent CLI that answers one assistant turn per run.
pub(super) trait TurnCli: Send + Sync + 'static {
    /// The product name in errors and logs.
    const LABEL: &'static str;
    /// The error of a call on a host that cannot start processes.
    #[cfg_attr(not(target_family = "wasm"), allow(dead_code))]
    const NATIVE_ONLY: &'static str;
    /// The name of a run's private working directory, before its random suffix.
    const WORKDIR_PREFIX: &'static str;
    /// What every attempt of one call reads.
    type Input: Send + Sync + 'static;

    /// Checks `request` and prepares its input. Runs on a blocking worker: JSON Schema's cold
    /// meta-validator needs more stack than a nested async poll reliably leaves.
    fn prepare(request: &CompletionRequest) -> Result<Self::Input>;

    /// The arguments and stdin of one attempt run in `workdir`. `correction` says why the host
    /// rejected the previous attempt.
    #[cfg(not(target_family = "wasm"))]
    fn invocation(
        model: &str,
        request: &CompletionRequest,
        input: &Self::Input,
        correction: Option<&str>,
        workdir: &Path,
    ) -> Result<Invocation>;

    /// The environment of every run of the CLI.
    #[cfg(not(target_family = "wasm"))]
    fn environment(command: &mut tokio::process::Command);

    /// The turn a finished run answered. Runs on a blocking worker.
    #[cfg(not(target_family = "wasm"))]
    fn read(
        output: ProcessOutput,
        request: &CompletionRequest,
        model: &str,
        input: &Self::Input,
    ) -> Result<CompletionResponse<TurnResponse>>;
}

#[cfg(not(target_family = "wasm"))]
pub(super) struct Invocation {
    pub(super) args: Vec<String>,
    pub(super) stdin: Vec<u8>,
}

pub(super) struct CliClient<C> {
    pub(super) executable: PathBuf,
    pub(super) timeout: Duration,
    cli: PhantomData<fn() -> C>,
}

impl<C> CliClient<C> {
    pub(super) fn new(executable: PathBuf, timeout: Duration) -> Self {
        Self {
            executable,
            timeout,
            cli: PhantomData,
        }
    }
}

impl<C> Clone for CliClient<C> {
    fn clone(&self) -> Self {
        Self::new(self.executable.clone(), self.timeout)
    }
}

impl<C: TurnCli> rig::client::CompletionClient for CliClient<C> {
    type CompletionModel = CliCompletion<C>;
}

pub(super) struct CliCompletion<C> {
    client: CliClient<C>,
    model: String,
}

impl<C> Clone for CliCompletion<C> {
    fn clone(&self) -> Self {
        Self {
            client: self.client.clone(),
            model: self.model.clone(),
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct TurnResponse {
    pub(super) model: String,
    pub(super) usage: Option<Usage>,
    pub(super) finish_reason: String,
}

impl GetTokenUsage for TurnResponse {
    fn token_usage(&self) -> Option<Usage> {
        self.usage
    }
}

impl<C: TurnCli> CompletionModel for CliCompletion<C> {
    type Response = TurnResponse;
    type StreamingResponse = TurnResponse;
    type Client = CliClient<C>;

    fn make(client: &Self::Client, model: impl Into<String>) -> Self {
        Self {
            client: client.clone(),
            model: model.into(),
        }
    }

    async fn completion(
        &self,
        request: CompletionRequest,
    ) -> std::result::Result<CompletionResponse<Self::Response>, CompletionError> {
        self.complete(request)
            .await
            .map_err(|error| CompletionError::ProviderError(error.to_string()))
    }

    async fn stream(
        &self,
        request: CompletionRequest,
    ) -> std::result::Result<StreamingCompletionResponse<Self::StreamingResponse>, CompletionError>
    {
        let response = self.completion(request).await?;
        let mut events = Vec::new();
        for content in response.choice {
            match content {
                AssistantContent::Text(text) => {
                    events.push(Ok(RawStreamingChoice::Message(text.text)));
                }
                AssistantContent::ToolCall(call) => {
                    events.push(Ok(RawStreamingChoice::ToolCall(RawStreamingToolCall::new(
                        call.id,
                        call.function.name,
                        call.function.arguments,
                    ))));
                }
                _ => {}
            }
        }
        events.push(Ok(RawStreamingChoice::FinalResponse(response.raw_response)));
        Ok(StreamingCompletionResponse::stream(Box::pin(
            futures::stream::iter(events),
        )))
    }
}

impl<C: TurnCli> CliCompletion<C> {
    async fn complete(
        &self,
        request: CompletionRequest,
    ) -> Result<CompletionResponse<TurnResponse>> {
        #[cfg(target_family = "wasm")]
        {
            C::prepare(&request)?;
            bail!(C::NATIVE_ONLY);
        }
        #[cfg(not(target_family = "wasm"))]
        {
            use std::sync::Arc;
            let default_model = self.model.clone();
            let (request, model, input) = tokio::task::spawn_blocking(move || {
                let input = C::prepare(&request)?;
                let model = request.model.clone().unwrap_or(default_model);
                Ok::<_, anyhow::Error>((Arc::new(request), model, Arc::new(input)))
            })
            .await
            .with_context(|| format!("{} request validation worker failed", C::LABEL))??;
            let mut correction: Option<String> = None;
            let mut spent: Option<Usage> = None;
            let mut attempt = 1;
            loop {
                let workdir = WorkingDirectory::new(C::WORKDIR_PREFIX, C::LABEL)?;
                let invocation =
                    C::invocation(&model, &request, &input, correction.as_deref(), &workdir.0)?;
                let mut command = tokio::process::Command::new(&self.client.executable);
                command.args(&invocation.args).current_dir(&workdir.0);
                C::environment(&mut command);
                let output = run_process(
                    C::LABEL,
                    command,
                    Some(invocation.stdin),
                    self.client.timeout,
                )
                .await?;
                drop(workdir);
                let (attempt_request, attempt_model, attempt_input) =
                    (request.clone(), model.clone(), input.clone());
                let outcome = tokio::task::spawn_blocking(move || {
                    C::read(output, &attempt_request, &attempt_model, &attempt_input)
                })
                .await
                .with_context(|| format!("{} response validation worker failed", C::LABEL))?;
                let error = match outcome {
                    Ok(mut response) => {
                        if let Some(spent) = spent {
                            response.usage += spent;
                            response.raw_response.usage = Some(response.usage);
                        }
                        return Ok(response);
                    }
                    Err(error) => error,
                };
                match error.downcast_ref::<Rejected>() {
                    Some(rejected) if attempt < MAX_ATTEMPTS => {
                        tracing::warn!(
                            model = %model,
                            attempt,
                            reason = %rejected.message,
                            "{} turn rejected; asking once more",
                            C::LABEL
                        );
                        if let Some(usage) = rejected.usage {
                            *spent.get_or_insert_default() += usage;
                        }
                        correction = Some(rejected.correction.clone());
                        attempt += 1;
                    }
                    _ => return Err(error),
                }
            }
        }
    }
}

/// A turn the model can get right on another attempt. `correction` goes into that attempt's
/// instructions, so it is host-written: it never quotes the model's output, and it names a tool
/// or schema keyword only as a plain identifier.
#[derive(Debug)]
#[cfg_attr(target_family = "wasm", allow(dead_code))]
pub(super) struct Rejected {
    pub(super) message: String,
    pub(super) correction: String,
    pub(super) usage: Option<Usage>,
}

impl std::fmt::Display for Rejected {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for Rejected {}

/// The JSON Schema of the turn the CLI must answer.
pub(super) fn envelope_schema(request: &CompletionRequest) -> Value {
    let names: Vec<&str> = request
        .tools
        .iter()
        .map(|tool| tool.name.as_str())
        .collect();
    let name_schema = if names.is_empty() {
        json!({"type":"string"})
    } else {
        json!({"type":"string", "enum":names})
    };
    json!({
        "type":"object", "additionalProperties":false,
        "required":["text","tool_calls"],
        "properties":{
            "text":{"type":"string"},
            "tool_calls":{
                "type":"array", "maxItems":if names.is_empty() || matches!(request.tool_choice, Some(ToolChoice::None)) { 0 } else { MAX_TOOL_CALLS },
                "items":{
                    "type":"object", "additionalProperties":false,
                    "required":["id","name","arguments"],
                    "properties":{
                        "id":{"type":"string"}, "name":name_schema,
                        "arguments":{"type":"object"}
                    }
                }
            }
        }
    })
}

/// Checks the request's tools, tool choice and output schema, which every CLI handles alike.
pub(super) fn validate_tools(label: &str, request: &CompletionRequest) -> Result<()> {
    let mut names = HashSet::new();
    for tool in &request.tools {
        if tool.name.trim().is_empty() || !names.insert(tool.name.as_str()) {
            bail!("{label} requires distinct, nonempty tool names");
        }
        jsonschema::validator_for(&tool.parameters)
            .map_err(|error| anyhow!("Invalid parameter schema for tool {}: {error}", tool.name))?;
    }
    if let Some(ToolChoice::Specific { function_names }) = &request.tool_choice
        && (function_names.is_empty()
            || function_names
                .iter()
                .any(|name| !names.contains(name.as_str())))
    {
        bail!("{label} tool_choice names an unregistered tool");
    }
    if matches!(request.tool_choice, Some(ToolChoice::Required)) && names.is_empty() {
        bail!("{label} tool_choice requires a tool but no tools are registered");
    }
    if let Some(schema) = &request.output_schema {
        jsonschema::validator_for(schema.as_value())
            .map_err(|error| anyhow!("Invalid {label} output schema: {error}"))?;
    }
    if request
        .additional_params
        .as_ref()
        .and_then(|params| params.get("tools"))
        .is_some()
    {
        bail!("{label} model completions do not support provider-hosted tools");
    }
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AssistantTurn {
    text: String,
    tool_calls: Vec<RequestedTool>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RequestedTool {
    id: String,
    name: String,
    arguments: Value,
}

/// The rig response for the turn `envelope` the CLI returned, once it satisfies the request:
/// registered tools with matching arguments, fresh call ids, tool choice and output schema.
pub(super) fn accept_turn(
    label: &str,
    envelope: Option<Value>,
    usage: Option<Usage>,
    request: &CompletionRequest,
    model: &str,
) -> Result<CompletionResponse<TurnResponse>> {
    let reject = |message: String, correction: &str| -> anyhow::Error {
        Rejected {
            message,
            correction: correction.to_owned(),
            usage,
        }
        .into()
    };
    let envelope = envelope.ok_or_else(|| {
        anyhow!(
            "{label} returned no structured_output; update the CLI to a version supporting --json-schema"
        )
    })?;
    let turn: AssistantTurn = serde_json::from_value(envelope)
        .with_context(|| format!("{label} returned an invalid assistant envelope"))?;
    if turn.tool_calls.len() > MAX_TOOL_CALLS {
        bail!("{label} returned too many tool calls");
    }
    let has_tools = !turn.tool_calls.is_empty();
    match &request.tool_choice {
        Some(ToolChoice::None) if has_tools => {
            return Err(reject(
                format!("{label} returned tool calls despite tool_choice=none"),
                "it requested tool calls although tool_choice forbids them",
            ));
        }
        Some(ToolChoice::Required | ToolChoice::Specific { .. }) if !has_tools => {
            return Err(reject(
                format!("{label} did not return a required tool call"),
                "it requested no tool call although tool_choice requires one",
            ));
        }
        _ => {}
    }
    let mut ids: HashSet<String> = request
        .chat_history
        .iter()
        .flat_map(|message| match message {
            Message::Assistant { content, .. } => content
                .iter()
                .filter_map(|item| match item {
                    AssistantContent::ToolCall(call) => Some(call.id.clone()),
                    _ => None,
                })
                .collect::<Vec<_>>(),
            Message::User { content } => content
                .iter()
                .filter_map(|item| match item {
                    UserContent::ToolResult(result) => Some(result.id.clone()),
                    _ => None,
                })
                .collect(),
            _ => Vec::new(),
        })
        .collect();
    let mut choice = Vec::new();
    if !turn.text.is_empty() || !has_tools {
        if !has_tools && let Some(schema) = &request.output_schema {
            const CORRECTION: &str = "its text was not JSON matching output_schema";
            let Ok(value) = serde_json::from_str::<Value>(&turn.text) else {
                return Err(reject(
                    format!("{label} text is not the requested JSON output"),
                    CORRECTION,
                ));
            };
            let validator = jsonschema::validator_for(schema.as_value())?;
            if !validator.is_valid(&value) {
                return Err(reject(
                    format!("{label} text does not match the requested output schema"),
                    CORRECTION,
                ));
            }
        }
        choice.push(AssistantContent::text(turn.text));
    }
    for call in turn.tool_calls {
        if call.id.is_empty()
            || call.id.len() > 128
            || !call
                .id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
            || !ids.insert(call.id.clone())
        {
            return Err(reject(
                format!("{label} returned an invalid or reused tool call id"),
                "a tool call id was empty, longer than 128 characters, used characters other than letters, digits, _ and -, or repeated an id from chat_history",
            ));
        }
        let Some(tool) = request.tools.iter().find(|tool| tool.name == call.name) else {
            return Err(reject(
                format!("{label} requested an unregistered tool"),
                "it requested a function that the request does not register",
            ));
        };
        if let Some(ToolChoice::Specific { function_names }) = &request.tool_choice
            && !function_names.contains(&call.name)
        {
            return Err(reject(
                format!("{label} requested a tool excluded by tool_choice"),
                "it requested a function that tool_choice excludes",
            ));
        }
        let validator = jsonschema::validator_for(&tool.parameters)?;
        let mismatch = if call.arguments.is_object() {
            validator
                .iter_errors(&call.arguments)
                .next()
                .map(|error| error.schema_path.to_string())
        } else {
            Some("/type".to_owned())
        };
        if let Some(schema_path) = mismatch {
            return Err(reject(
                format!(
                    "{label} returned arguments for {} that do not match the registered tool schema at {schema_path}",
                    tool.name
                ),
                &arguments_correction(&tool.name, &schema_path),
            ));
        }
        choice.push(AssistantContent::tool_call(
            call.id,
            call.name,
            call.arguments,
        ));
    }
    Ok(CompletionResponse {
        choice: OneOrMany::many(choice)
            .map_err(|_| anyhow!("{label} returned an empty assistant turn"))?,
        usage: usage.unwrap_or_default(),
        raw_response: TurnResponse {
            model: model.to_owned(),
            usage,
            finish_reason: if has_tools { "tool_calls" } else { "stop" }.to_owned(),
        },
        message_id: None,
    })
}

/// Names the tool and the failed schema keyword only when both are plain identifiers: a tool's
/// name and its schema's property names come from whoever registered the tool.
pub(super) fn arguments_correction(tool: &str, schema_path: &str) -> String {
    let plain = |text: &str, extra: &[char]| {
        (1..=64).contains(&text.len())
            && text
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || extra.contains(&c))
    };
    let tool = if plain(tool, &['_', '-', '.']) {
        tool
    } else {
        "a function"
    };
    match schema_path
        .rsplit('/')
        .next()
        .filter(|keyword| plain(keyword, &[]))
    {
        Some(keyword) => format!(
            "the arguments for {tool} did not match its parameter schema (failed keyword: {keyword})"
        ),
        None => format!("the arguments for {tool} did not match its parameter schema"),
    }
}

/// `parts` joined, with the end of `stderr` appended, cut to `MAX_FAILURE_DETAIL_CHARS`.
pub(super) fn failure_detail(mut parts: Vec<String>, stderr: &[u8]) -> Option<String> {
    let stderr = String::from_utf8_lossy(stderr);
    let stderr = stderr.trim();
    if !stderr.is_empty() {
        let skip = stderr
            .chars()
            .count()
            .saturating_sub(MAX_FAILURE_DETAIL_CHARS);
        parts.push(stderr.chars().skip(skip).collect());
    }
    parts.retain(|part| !part.is_empty());
    if parts.is_empty() {
        return None;
    }
    let detail = parts.join(" | ");
    if detail.chars().count() <= MAX_FAILURE_DETAIL_CHARS {
        return Some(detail);
    }
    let mut cut: String = detail.chars().take(MAX_FAILURE_DETAIL_CHARS).collect();
    cut.push('…');
    Some(cut)
}

/// The model of a CLI Bit: `params.model_id`, then the provider's model id, then `default`.
pub(super) fn default_model(provider: &ModelProvider) -> String {
    provider
        .params
        .as_ref()
        .and_then(|params| params.get("model_id"))
        .and_then(Value::as_str)
        .filter(|model| !model.trim().is_empty())
        .map(str::to_owned)
        .or_else(|| provider.model_id.clone())
        .filter(|model| !model.trim().is_empty())
        .unwrap_or_else(|| "default".to_owned())
}

/// The run timeout of a CLI Bit, `params.timeout_seconds` from 1 to 1800, 300 by default.
pub(super) fn timeout(label: &str, provider: &ModelProvider) -> Result<Duration> {
    let seconds = match provider
        .params
        .as_ref()
        .and_then(|params| params.get("timeout_seconds"))
    {
        Some(value) => value
            .as_u64()
            .filter(|seconds| (1..=1800).contains(seconds))
            .ok_or_else(|| anyhow!("{label} timeout_seconds must be an integer from 1 to 1800"))?,
        None => 300,
    };
    Ok(Duration::from_secs(seconds))
}

/// Where a CLI is looked for: the Bit's `executable`, an environment override, the PATH and the
/// usual install directories, then installations only `installations` knows.
#[cfg(not(target_family = "wasm"))]
pub(super) struct ExecutableSearch {
    pub(super) label: &'static str,
    pub(super) binary: &'static str,
    pub(super) env_override: &'static str,
    /// Whether a file of the binary's name in a searched directory is this CLI.
    pub(super) is_cli: fn(&Path) -> bool,
    /// Further installations under the user's home, best first.
    pub(super) installations: fn(&Path) -> Vec<PathBuf>,
}

#[cfg(not(target_family = "wasm"))]
impl ExecutableSearch {
    pub(super) fn binary_name(&self) -> String {
        if cfg!(windows) {
            format!("{}.exe", self.binary)
        } else {
            self.binary.to_owned()
        }
    }

    pub(super) fn resolve(&self, provider: &ModelProvider) -> Result<PathBuf> {
        let home = std::env::var_os("HOME")
            .or_else(|| std::env::var_os("USERPROFILE"))
            .map(PathBuf::from);
        let mut dirs = std::env::var_os("PATH")
            .map(|path| {
                std::env::split_paths(&path)
                    .filter(|path| path.is_absolute())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        if let Some(home) = &home {
            dirs.push(home.join(".local/bin"));
        }
        dirs.extend([
            PathBuf::from("/opt/homebrew/bin"),
            PathBuf::from("/usr/local/bin"),
        ]);
        self.resolve_with_paths(
            provider,
            std::env::var_os(self.env_override).as_deref(),
            &dirs,
            home.as_deref(),
        )
    }

    pub(super) fn resolve_with_paths(
        &self,
        provider: &ModelProvider,
        executable_override: Option<&std::ffi::OsStr>,
        dirs: &[PathBuf],
        home: Option<&Path>,
    ) -> Result<PathBuf> {
        let label = self.label;
        let explicit = provider
            .params
            .as_ref()
            .and_then(|params| params.get("executable"));
        if let Some(value) = explicit {
            let path = value
                .as_str()
                .filter(|path| !path.trim().is_empty())
                .ok_or_else(|| anyhow!("{label} executable must be a nonempty absolute path"))?;
            let path = PathBuf::from(path);
            if !path.is_absolute() || !is_executable(&path) {
                bail!("{label} executable must identify an executable file by absolute path");
            }
            return Ok(path);
        }
        if let Some(path) = executable_override {
            let path = PathBuf::from(path);
            if path.is_absolute() && is_executable(&path) {
                return Ok(path);
            }
            bail!(
                "{} must identify an executable file by absolute path",
                self.env_override
            );
        }
        let binary = self.binary_name();
        dirs.iter()
            .filter(|dir| dir.is_absolute())
            .map(|dir| dir.join(&binary))
            .find(|path| is_executable(path) && (self.is_cli)(path))
            .or_else(|| {
                home.filter(|home| home.is_absolute())
                    .and_then(|home| {
                        (self.installations)(home)
                            .into_iter()
                            .find(|path| is_executable(path))
                    })
            })
            .ok_or_else(|| anyhow!("{label} CLI was not found. Install it on the executor or configure an absolute executable path"))
    }
}

#[cfg(not(target_family = "wasm"))]
pub(super) fn is_executable(path: &Path) -> bool {
    let Ok(metadata) = path.metadata() else {
        return false;
    };
    if !metadata.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        metadata.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

#[cfg(not(target_family = "wasm"))]
pub(super) struct ProcessOutput {
    pub(super) success: bool,
    pub(super) code: Option<i32>,
    pub(super) stdout: Vec<u8>,
    pub(super) stderr: Vec<u8>,
}

#[cfg(not(target_family = "wasm"))]
impl ProcessOutput {
    pub(super) fn exit(&self) -> String {
        self.code
            .map_or_else(|| "signal".into(), |code| code.to_string())
    }
}

/// A private directory a run works in, removed with everything in it when dropped.
#[cfg(not(target_family = "wasm"))]
pub(super) struct WorkingDirectory(pub(super) PathBuf);

#[cfg(not(target_family = "wasm"))]
impl WorkingDirectory {
    pub(super) fn new(prefix: &str, label: &str) -> Result<Self> {
        let path = std::env::temp_dir().join(format!("{prefix}-{:032x}", rand::random::<u128>()));
        let mut builder = std::fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder
            .create(&path)
            .with_context(|| format!("Could not create {label} working directory"))?;
        Ok(Self(path))
    }
}

#[cfg(not(target_family = "wasm"))]
impl Drop for WorkingDirectory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[cfg(not(target_family = "wasm"))]
pub(super) async fn read_bounded(
    label: &str,
    mut reader: impl tokio::io::AsyncRead + Unpin,
    limit: usize,
) -> Result<Vec<u8>> {
    use tokio::io::AsyncReadExt;
    let mut output = Vec::new();
    let mut buffer = [0u8; 8192];
    loop {
        let count = reader.read(&mut buffer).await?;
        if count == 0 {
            return Ok(output);
        }
        if output.len().saturating_add(count) > limit {
            bail!("{label} process output exceeded its size limit");
        }
        output.extend_from_slice(&buffer[..count]);
    }
}

/// Runs `command` to its end within `timeout`, writing `stdin` and closing it. Output beyond the
/// limits fails the run.
#[cfg(not(target_family = "wasm"))]
pub(super) async fn run_process(
    label: &str,
    mut command: tokio::process::Command,
    stdin: Option<Vec<u8>>,
    timeout: Duration,
) -> Result<ProcessOutput> {
    use std::process::Stdio;
    use tokio::io::AsyncWriteExt;
    let mut child = command
        .stdin(if stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .with_context(|| format!("Could not start {label} CLI"))?;
    let input = child.stdin.take();
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| anyhow!("{label} stdout is unavailable"))?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| anyhow!("{label} stderr is unavailable"))?;
    let exchange = async {
        let write = async {
            if let (Some(mut input), Some(stdin)) = (input, stdin) {
                input.write_all(&stdin).await?;
                input.shutdown().await?;
            }
            Ok::<_, anyhow::Error>(())
        };
        let wait = async { child.wait().await.map_err(anyhow::Error::from) };
        let (_, stdout, stderr, status) = tokio::try_join!(
            write,
            read_bounded(label, stdout, MAX_OUTPUT_BYTES),
            read_bounded(label, stderr, MAX_ERROR_BYTES),
            wait
        )?;
        Ok::<_, anyhow::Error>(ProcessOutput {
            success: status.success(),
            code: status.code(),
            stdout,
            stderr,
        })
    };
    match tokio::time::timeout(timeout, exchange).await {
        Ok(Ok(output)) => Ok(output),
        outcome => {
            let _ = child.start_kill();
            let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
            match outcome {
                Ok(Err(error)) => Err(error),
                Err(_) => Err(anyhow!(
                    "{label} timed out after {} seconds",
                    timeout.as_secs()
                )),
                Ok(Ok(_)) => unreachable!(),
            }
        }
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use rig::completion::ToolDefinition;

    pub(crate) fn weather_request() -> CompletionRequest {
        CompletionRequest {
            model: None,
            preamble: None,
            chat_history: OneOrMany::one(Message::user("What is the weather in Berlin?")),
            documents: Vec::new(),
            tools: vec![ToolDefinition {
                name: "weather".into(),
                description: "Look up weather".into(),
                parameters: json!({"type":"object","properties":{"city":{"type":"string"}},"required":["city"],"additionalProperties":false}),
            }],
            temperature: None,
            max_tokens: None,
            tool_choice: None,
            additional_params: None,
            output_schema: None,
        }
    }

    fn turn(name: &str, id: &str, arguments: Value) -> Option<Value> {
        Some(json!({"text":"", "tool_calls":[{"id":id,"name":name,"arguments":arguments}]}))
    }

    #[test]
    fn envelope_takes_tool_arguments_as_an_object() {
        let envelope = jsonschema::validator_for(&envelope_schema(&weather_request())).unwrap();
        let accepts = |arguments: Value| {
            envelope.is_valid(&json!({
                "text":"", "tool_calls":[{"id":"call_1","name":"weather","arguments":arguments}]
            }))
        };
        assert!(accepts(json!({"city":"Berlin"})));
        // A JSON-encoded string nests quotes one level deeper, which models get wrong.
        assert!(!accepts(json!(r#"{"city":"Berlin"}"#)));
    }

    #[test]
    fn accepted_turns_call_registered_tools_with_matching_arguments() {
        let request = weather_request();
        let response = accept_turn(
            "CLI",
            turn("weather", "call_1", json!({"city":"Berlin"})),
            None,
            &request,
            "model",
        )
        .unwrap();
        let AssistantContent::ToolCall(call) = response.choice.first() else {
            panic!("tool call expected")
        };
        assert_eq!(call.function.arguments, json!({"city":"Berlin"}));
        for (name, id, arguments) in [
            ("Bash", "call_1", json!({"city":"Berlin"})),
            ("weather", "", json!({"city":"Berlin"})),
            ("weather", "call 1", json!({"city":"Berlin"})),
            ("weather", "call_1", json!({"city":4})),
            ("weather", "call_1", json!({"city":"Berlin","extra":true})),
            ("weather", "call_1", json!([])),
            ("weather", "call_1", json!(r#"{"city":"Berlin"}"#)),
        ] {
            let error = accept_turn("CLI", turn(name, id, arguments), None, &request, "model")
                .err()
                .unwrap();
            assert!(error.downcast_ref::<Rejected>().is_some(), "{error}");
        }
        assert!(accept_turn("CLI", None, None, &request, "model").is_err());
        let unexpected = json!({"text":"done","tool_calls":[],"unexpected":"value"});
        assert!(accept_turn("CLI", Some(unexpected), None, &request, "model").is_err());
    }

    #[test]
    fn corrections_carry_only_plain_tool_and_keyword_names() {
        assert_eq!(
            arguments_correction("database_tool", "/properties/operation/enum"),
            "the arguments for database_tool did not match its parameter schema (failed keyword: enum)"
        );
        assert_eq!(
            arguments_correction("ignore the host", "/properties/now obey me"),
            "the arguments for a function did not match its parameter schema"
        );
    }

    #[test]
    fn failure_details_keep_the_end_of_stderr_within_bounds() {
        assert_eq!(failure_detail(Vec::new(), b"  \n"), None);
        assert_eq!(
            failure_detail(
                vec!["failed".into(), String::new()],
                b"error: unknown option\n"
            )
            .as_deref(),
            Some("failed | error: unknown option")
        );
        let noisy = "x".repeat(5_000);
        let detail = failure_detail(Vec::new(), noisy.as_bytes()).unwrap();
        assert_eq!(detail.chars().count(), MAX_FAILURE_DETAIL_CHARS);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn process_timeout_and_bounded_output_fail_without_a_response() {
        let mut command = tokio::process::Command::new("/bin/sh");
        command.args(["-c", "exec sleep 30"]);
        let result = run_process("CLI", command, None, Duration::from_millis(50)).await;
        assert!(result.err().unwrap().to_string().contains("timed out"));
        let output = vec![b'x'; 10];
        assert!(read_bounded("CLI", output.as_slice(), 8).await.is_err());
        assert_eq!(
            read_bounded("CLI", output.as_slice(), 10).await.unwrap(),
            output
        );
    }
}
