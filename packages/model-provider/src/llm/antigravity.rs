//! Antigravity CLI (`agy`) completions with Flow-Like owning history and tool execution.
//!
//! Each call runs headless `agy` in a private, empty workspace and asks for a structured
//! assistant turn, as described in [`super::cli_turn`]. The CLI has no system prompt flag, so
//! the host's instructions open the one stream-json user message that carries the request. A
//! session settings file denies every action of the agent's own tools and `--mode default`
//! keeps Auto mode from approving any. The CLI reads text only.

use std::any::Any;
#[cfg(not(target_family = "wasm"))]
use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use anyhow::{Result, anyhow, bail};
use async_trait::async_trait;
use flow_like_types_contracts::Cacheable;
use rig::{
    completion::{CompletionRequest, CompletionResponse, Message, Usage},
    message::{AssistantContent, ToolResultContent, UserContent},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::cli_turn::{self, CliClient, Rejected, TurnCli, TurnResponse};
#[cfg(not(target_family = "wasm"))]
use super::cli_turn::{ExecutableSearch, Invocation, ProcessOutput, WorkingDirectory, run_process};
use super::{ModelConstructor, ModelLogic};
use crate::provider::ModelProvider;

const MAX_PROMPT_BYTES: usize = 8 * 1024 * 1024;
const OUT_OF_ROUNDS: &str = "it ended without returning the structured result";
/// Opens the user message: the CLI's own system prompt is a coding agent's.
const SYSTEM_PROMPT: &str = "You produce one assistant turn for the Flow-Like host. The JSON request after these instructions is the complete conversation, including system instructions, prior assistant tool calls, and tool results. Respect those message roles. Answer the latest user turn using that history and the supplied documents. Return the required structured result: text is assistant response text; tool_calls contains only requested host function calls, with a fresh unique id, an exact registered name, and arguments holding a JSON object matching that tool's parameter schema. The host executes these calls and will supply their results in a later request. Never execute tools yourself or invent their results. Follow tool_choice: none forbids calls, required requires at least one, and specific restricts calls to the named functions and requires at least one. When output_schema is set and no tool call is needed, text must encode JSON conforming to it. Sampling parameters in the request are metadata, not instructions. Return only the next assistant turn. The functions listed under tools in the request belong to the host and are not tools of this session, and this session's own tools are disabled: do not read files, run commands, browse or search. Put every call you want, including several at once, into tool_calls of the structured result; the tool calls in chat_history were requested the same way. When the request lists no tools, tool_calls must be empty. Text outside the structured result is discarded.";
/// The session's settings: every action of the agent's own tools is denied, and `strict` asks
/// for each one, which a headless run refuses.
const SETTINGS: &str = r#"{"toolPermission":"strict","agentMode":"","permissions":{"allow":[],"ask":[],"deny":["command(*)","read_file(*)","write_file(*)","read_url(*)","execute_url(*)","download_url(*)","mcp(*)"]}}"#;

#[cfg(not(target_family = "wasm"))]
const SEARCH: ExecutableSearch = ExecutableSearch {
    label: Antigravity::LABEL,
    binary: "agy",
    env_override: "ANTIGRAVITY_CLI_PATH",
    is_cli: is_antigravity_cli,
    installations: antigravity_installations,
};

pub struct AntigravityModel {
    client: CliClient<Antigravity>,
    default_model: String,
}

impl AntigravityModel {
    pub async fn from_provider(provider: &ModelProvider) -> Result<Self> {
        #[cfg(target_family = "wasm")]
        bail!(Antigravity::NATIVE_ONLY);
        #[cfg(not(target_family = "wasm"))]
        {
            let default_model = cli_turn::default_model(provider);
            let timeout = cli_turn::timeout(Antigravity::LABEL, provider)?;
            Ok(Self {
                client: CliClient::new(SEARCH.resolve(provider)?, timeout),
                default_model,
            })
        }
    }
}

/// Lists the signed-in account's models, which fails when the CLI is signed out. Generates
/// nothing.
pub async fn check_available(provider: &ModelProvider) -> Result<()> {
    #[cfg(target_family = "wasm")]
    bail!(Antigravity::NATIVE_ONLY);
    #[cfg(not(target_family = "wasm"))]
    {
        let executable = SEARCH.resolve(provider)?;
        match list_models(&executable, Duration::from_secs(8)).await {
            Ok(models) if !models.is_empty() => Ok(()),
            _ => bail!(
                "Antigravity is unavailable or signed out. Run `agy` once to sign in, then check `agy models` on the executor"
            ),
        }
    }
}

/// One model the signed-in account offers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AntigravityModelInfo {
    pub id: String,
    pub name: String,
    pub is_default: bool,
}

/// The models `agy models` lists for the signed-in account. The error carries the CLI's reason.
#[cfg(not(target_family = "wasm"))]
pub async fn list_models(
    executable: &Path,
    timeout: Duration,
) -> Result<Vec<AntigravityModelInfo>> {
    let workdir = WorkingDirectory::new(Antigravity::WORKDIR_PREFIX, Antigravity::LABEL)?;
    let mut command = tokio::process::Command::new(executable);
    command
        .args(["models", "--output-format", "json"])
        .current_dir(&workdir.0);
    Antigravity::environment(&mut command);
    let output = run_process(Antigravity::LABEL, command, None, timeout).await?;
    if !output.success {
        let detail = cli_turn::failure_detail(Vec::new(), &output.stderr)
            .unwrap_or_else(|| "no reason given".into());
        bail!("`agy models` failed (exit {}): {detail}", output.exit());
    }
    parse_model_catalog(&output.stdout)
}

/// Reads the model list of `agy models`: a JSON array or an object holding one, one JSON object
/// per line, or the text table of slug and display name.
pub fn parse_model_catalog(stdout: &[u8]) -> Result<Vec<AntigravityModelInfo>> {
    let text = String::from_utf8_lossy(stdout);
    let entries: Vec<Value> = match serde_json::from_str::<Value>(text.trim()) {
        Ok(Value::Array(entries)) => entries,
        Ok(Value::Object(object)) => ["models", "data", "items"]
            .iter()
            .find_map(|key| object.get(*key).and_then(Value::as_array).cloned())
            .unwrap_or_else(|| vec![Value::Object(object)]),
        Ok(_) => Vec::new(),
        Err(_) => {
            let lines: Vec<Value> = text
                .lines()
                .filter_map(|line| serde_json::from_str::<Value>(line.trim()).ok())
                .filter(Value::is_object)
                .collect();
            if lines.is_empty() {
                text.lines().map(|line| json!(line.trim())).collect()
            } else {
                lines
            }
        }
    };
    let mut models: Vec<AntigravityModelInfo> = Vec::new();
    for entry in entries {
        let Some(model) = catalog_entry(&entry) else {
            continue;
        };
        if !models.iter().any(|existing| existing.id == model.id) {
            models.push(model);
        }
    }
    if models.is_empty() {
        bail!("Antigravity listed no models");
    }
    Ok(models)
}

fn catalog_entry(entry: &Value) -> Option<AntigravityModelInfo> {
    let text = |keys: &[&str]| {
        keys.iter()
            .find_map(|key| entry.get(*key).and_then(Value::as_str))
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
    };
    let (id, name) = match entry {
        Value::String(line) => {
            let line = line.trim();
            let (id, name) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
            (id.trim().to_owned(), name.trim().to_owned())
        }
        Value::Object(_) => {
            let id = text(&["id", "slug", "model", "value", "name"])?;
            let name = text(&["display_name", "displayName", "label", "name"]).unwrap_or_default();
            (id, name)
        }
        _ => return None,
    };
    let plain = !id.is_empty()
        && id.len() <= 128
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ':' | '/'));
    if !plain {
        return None;
    }
    let is_default = ["default", "is_default", "isDefault", "current", "selected"]
        .iter()
        .any(|key| entry.get(*key).and_then(Value::as_bool) == Some(true));
    Some(AntigravityModelInfo {
        name: if name.is_empty() { id.clone() } else { name },
        id,
        is_default,
    })
}

/// The `agy` a Bit without an explicit executable runs. Desktop discovery shares it.
#[cfg(not(target_family = "wasm"))]
pub fn find_executable() -> Option<PathBuf> {
    let provider = ModelProvider {
        provider_name: "custom:antigravity".into(),
        model_id: None,
        version: None,
        api_surface: None,
        params: None,
    };
    SEARCH.resolve(&provider).ok()
}

/// Whether a file named `agy` is the Antigravity CLI. The Antigravity editor's command-line
/// launcher, which opens the editor, can carry the same name.
#[cfg(not(target_family = "wasm"))]
pub fn is_antigravity_cli(path: &Path) -> bool {
    use std::io::Read;
    let Ok(file) = std::fs::File::open(path) else {
        return false;
    };
    let mut head = Vec::with_capacity(16 * 1024);
    if file.take(16 * 1024).read_to_end(&mut head).is_err() {
        return false;
    }
    !head
        .windows(b"ELECTRON_RUN_AS_NODE".len())
        .any(|window| window == b"ELECTRON_RUN_AS_NODE")
}

/// Where the Antigravity installer puts `agy` on Windows, which no searched directory covers.
#[cfg(not(target_family = "wasm"))]
fn antigravity_installations(home: &Path) -> Vec<PathBuf> {
    if cfg!(windows) {
        vec![home.join("AppData/Local/agy/bin/agy.exe")]
    } else {
        Vec::new()
    }
}

impl Cacheable for AntigravityModel {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

#[async_trait]
impl ModelLogic for AntigravityModel {
    async fn provider(&self) -> Result<ModelConstructor> {
        Ok(ModelConstructor {
            inner: Box::new(self.client.clone()),
        })
    }

    async fn default_model(&self) -> Option<String> {
        Some(self.default_model.clone())
    }
}

pub(super) struct Antigravity;

/// The request as JSON text.
pub(super) struct Conversation(String);

impl TurnCli for Antigravity {
    const LABEL: &'static str = "Antigravity";
    const NATIVE_ONLY: &'static str =
        "Antigravity requires a native executor with the Antigravity CLI installed";
    const WORKDIR_PREFIX: &'static str = "flow-like-antigravity";
    type Input = Conversation;

    fn prepare(request: &CompletionRequest) -> Result<Conversation> {
        validate_request(request)?;
        let conversation = serde_json::to_string(request)?;
        if conversation.len() > MAX_PROMPT_BYTES {
            bail!("Antigravity request exceeds the 8 MiB input limit");
        }
        Ok(Conversation(conversation))
    }

    #[cfg(not(target_family = "wasm"))]
    fn invocation(
        model: &str,
        request: &CompletionRequest,
        input: &Conversation,
        correction: Option<&str>,
        workdir: &Path,
    ) -> Result<Invocation> {
        let settings = workdir.join("settings.json");
        std::fs::write(&settings, SETTINGS).map_err(|error| {
            anyhow!("Could not write the Antigravity session settings: {error}")
        })?;
        Ok(Invocation {
            args: completion_args(model, request, &settings)?,
            stdin: user_message(input, correction)?,
        })
    }

    #[cfg(not(target_family = "wasm"))]
    fn environment(command: &mut tokio::process::Command) {
        command.env("AGY_CLI_DISABLE_AUTO_UPDATE", "1");
    }

    #[cfg(not(target_family = "wasm"))]
    fn read(
        output: ProcessOutput,
        request: &CompletionRequest,
        model: &str,
        _input: &Conversation,
    ) -> Result<CompletionResponse<TurnResponse>> {
        read_attempt(&output, request, model)
    }
}

/// The CLI's arguments: headless stream-json in and out, the envelope as the structured output
/// schema, and the session settings at `settings`.
#[cfg(not(target_family = "wasm"))]
fn completion_args(
    model: &str,
    request: &CompletionRequest,
    settings: &Path,
) -> Result<Vec<String>> {
    let mut args = [
        "--input-format",
        "stream-json",
        "--output-format",
        "stream-json",
        "--mode",
        "default",
    ]
    .map(str::to_owned)
    .to_vec();
    args.extend([
        "--settings".to_owned(),
        settings.display().to_string(),
        "--json-schema".to_owned(),
        serde_json::to_string(&cli_turn::envelope_schema(request))?,
    ]);
    if !model.trim().is_empty() && model != "default" {
        args.extend(["--model".to_owned(), model.to_owned()]);
    }
    Ok(args)
}

/// The one stream-json user message of a run: the host's instructions, then the request.
fn user_message(input: &Conversation, correction: Option<&str>) -> Result<Vec<u8>> {
    let mut instructions = SYSTEM_PROMPT.to_owned();
    if let Some(correction) = correction {
        instructions.push_str(&format!(
            " The host rejected your previous attempt at this turn because {correction}. Correct that in this attempt."
        ));
    }
    let content = format!("{instructions}\n\nRequest:\n{}", input.0);
    let mut line = serde_json::to_vec(&json!({"event": "user", "message": {"content": content}}))?;
    line.push(b'\n');
    Ok(line)
}

fn validate_request(request: &CompletionRequest) -> Result<()> {
    cli_turn::validate_tools(Antigravity::LABEL, request)?;
    for message in request.chat_history.iter() {
        let media = match message {
            Message::User { content } => content.iter().any(|content| match content {
                UserContent::Text(_) => false,
                UserContent::ToolResult(result) => result
                    .content
                    .iter()
                    .any(|item| !matches!(item, ToolResultContent::Text(_))),
                _ => true,
            }),
            Message::Assistant { content, .. } => content
                .iter()
                .any(|content| matches!(content, AssistantContent::Image(_))),
            Message::System { .. } => false,
        };
        if media {
            bail!(
                "Antigravity model completions support text and tool results; image, audio, video and document attachments are unsupported"
            );
        }
    }
    Ok(())
}

/// The payload of the run's final `result` event.
fn result_event(stdout: &[u8]) -> Option<Value> {
    stdout
        .split(|byte| *byte == b'\n')
        .rev()
        .filter_map(|line| serde_json::from_slice::<Value>(line).ok())
        .find(|event| event.get("event").and_then(Value::as_str) == Some("result"))
        .map(|event| match event.get("result") {
            Some(result) if result.is_object() => result.clone(),
            _ => event,
        })
}

#[cfg(not(target_family = "wasm"))]
fn read_attempt(
    output: &ProcessOutput,
    request: &CompletionRequest,
    model: &str,
) -> Result<CompletionResponse<TurnResponse>> {
    let code = output.exit();
    let Some(result) = result_event(&output.stdout) else {
        return Err(match cli_turn::failure_detail(Vec::new(), &output.stderr) {
            Some(detail) => anyhow!(
                "Antigravity completion failed (exit {code}, model {model}) without a result: {detail}"
            ),
            None => anyhow!(
                "Antigravity completion failed (exit {code}, model {model}) without output. Check that `agy` is signed in, the model is available to the account, and the CLI supports --input-format stream-json"
            ),
        });
    };
    let usage = reported_usage(&result);
    let status = result.get("status").and_then(Value::as_str).unwrap_or("");
    if let Some(denied) = result
        .get("denied_actions")
        .and_then(Value::as_array)
        .filter(|denied| !denied.is_empty())
    {
        tracing::debug!(
            model,
            denied = denied.len(),
            "Antigravity refused own tool actions"
        );
    }
    if !output.success || !status.eq_ignore_ascii_case("SUCCESS") {
        let mut parts = vec![status.to_owned()];
        for key in ["error", "finished_reason"] {
            if let Some(text) = result.get(key).and_then(Value::as_str) {
                parts.push(text.trim().to_owned());
            }
        }
        let detail = cli_turn::failure_detail(parts, &output.stderr)
            .unwrap_or_else(|| "no reason given".into());
        let message = format!(
            "Antigravity returned a failed result (exit {code}, model {model}: {detail}); no tool calls were accepted"
        );
        if missed_structured_result(&result) {
            return Err(Rejected {
                message,
                correction: OUT_OF_ROUNDS.to_owned(),
                usage,
            }
            .into());
        }
        bail!(message);
    }
    let envelope = result
        .get("structured_output")
        .filter(|envelope| !envelope.is_null())
        .cloned();
    if envelope.is_none() {
        return Err(Rejected {
            message: "Antigravity answered without the structured result".to_owned(),
            correction: OUT_OF_ROUNDS.to_owned(),
            usage,
        }
        .into());
    }
    cli_turn::accept_turn(Antigravity::LABEL, envelope, usage, request, model)
}

/// A run that failed because the model never returned the structured result.
fn missed_structured_result(result: &Value) -> bool {
    result
        .get("error")
        .and_then(Value::as_str)
        .map(str::to_ascii_lowercase)
        .is_some_and(|error| {
            [
                "finish tool",
                "structured output",
                "structured_output",
                "json schema",
            ]
            .iter()
            .any(|marker| error.contains(marker))
        })
}

fn reported_usage(result: &Value) -> Option<Usage> {
    let usage = result.get("usage").filter(|usage| usage.is_object())?;
    let number = |key: &str| usage.get(key).and_then(Value::as_u64).unwrap_or(0);
    let cached = number("cache_read_tokens");
    let input = number("input_tokens").max(cached);
    let output = number("output_tokens");
    let thinking = number("thinking_tokens");
    let total = number("total_tokens");
    Some(Usage {
        input_tokens: input,
        output_tokens: output,
        total_tokens: if total > 0 {
            total
        } else {
            input.saturating_add(output).saturating_add(thinking)
        },
        cached_input_tokens: cached,
        reasoning_tokens: thinking,
        ..Usage::new()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::cli_turn::{CliCompletion, MAX_ATTEMPTS, tests::weather_request};
    use rig::{
        OneOrMany,
        client::CompletionClient,
        completion::{CompletionModel, ToolDefinition},
        message::ToolChoice,
    };

    fn result_line(result: Value) -> String {
        format!(
            "{}\n{}\n{}\n",
            json!({"event":"init","conversation_id":"c1","init":{"cwd":"/tmp/x","tools":[],"permission_mode":"request-review"}}),
            json!({"event":"step_update","step_update":{"conversation_id":"c1","step_index":0,"state":"DONE","step_type":"agent_response","text_delta":"thinking"}}),
            json!({"event":"result","result":result})
        )
    }

    fn tool_turn(name: &str, id: &str, arguments: Value) -> String {
        result_line(json!({
            "conversation_id":"c1", "status":"SUCCESS", "response":"",
            "structured_output":{"text":"", "tool_calls":[{"id":id,"name":name,"arguments":arguments}]},
            "usage":{"input_tokens":10,"output_tokens":5,"thinking_tokens":4,"cache_read_tokens":3,"total_tokens":19}
        }))
    }

    fn output(stdout: &str, code: i32) -> ProcessOutput {
        ProcessOutput {
            success: code == 0,
            code: Some(code),
            stdout: stdout.as_bytes().to_vec(),
            stderr: Vec::new(),
        }
    }

    #[test]
    fn the_last_result_event_answers_with_its_usage() {
        let response = read_attempt(
            &output(&tool_turn("weather", "call_1", json!({"city":"Berlin"})), 0),
            &weather_request(),
            "gemini-model",
        )
        .unwrap();
        let AssistantContent::ToolCall(call) = response.choice.first() else {
            panic!("tool call expected")
        };
        assert_eq!(call.function.arguments, json!({"city":"Berlin"}));
        assert_eq!(response.usage.input_tokens, 10);
        assert_eq!(response.usage.cached_input_tokens, 3);
        assert_eq!(response.usage.reasoning_tokens, 4);
        assert_eq!(response.usage.total_tokens, 19);
        assert_eq!(response.raw_response.finish_reason, "tool_calls");
    }

    #[test]
    fn failed_or_unstructured_runs_are_not_accepted() {
        let failed = result_line(json!({
            "conversation_id":"", "status":"ERROR", "response":"", "error":"quota exhausted"
        }));
        let error = read_attempt(&output(&failed, 3), &weather_request(), "m")
            .err()
            .unwrap();
        assert!(error.to_string().contains("quota exhausted"), "{error}");
        assert!(error.downcast_ref::<Rejected>().is_none());

        let missed = result_line(json!({
            "status":"ERROR", "error":"model failed to call the finish tool"
        }));
        let error = read_attempt(&output(&missed, 3), &weather_request(), "m")
            .err()
            .unwrap();
        assert!(error.downcast_ref::<Rejected>().is_some(), "{error}");

        let plain = result_line(json!({"status":"SUCCESS", "response":"It is sunny."}));
        let error = read_attempt(&output(&plain, 0), &weather_request(), "m")
            .err()
            .unwrap();
        assert!(error.downcast_ref::<Rejected>().is_some(), "{error}");

        let error = read_attempt(&output("", 1), &weather_request(), "m")
            .err()
            .unwrap();
        assert!(error.to_string().contains("without output"), "{error}");

        let success_but_failed_exit = tool_turn("weather", "call_1", json!({"city":"Berlin"}));
        assert!(
            read_attempt(
                &output(&success_but_failed_exit, 1),
                &weather_request(),
                "m"
            )
            .is_err()
        );
    }

    #[test]
    fn requests_with_media_never_reach_the_cli() {
        let mut request = weather_request();
        request.chat_history = OneOrMany::one(Message::User {
            content: OneOrMany::many(vec![
                UserContent::text("look"),
                UserContent::image_url("https://example.com/a.png", None, None),
            ])
            .unwrap(),
        });
        let error = Antigravity::prepare(&request).err().unwrap().to_string();
        assert!(error.contains("image, audio, video"), "{error}");
    }

    #[cfg(not(target_family = "wasm"))]
    #[test]
    fn the_cli_runs_headless_with_its_own_tools_denied() {
        let workdir =
            WorkingDirectory::new(Antigravity::WORKDIR_PREFIX, Antigravity::LABEL).unwrap();
        let request = weather_request();
        let input = Antigravity::prepare(&request).unwrap();
        let invocation = Antigravity::invocation(
            "gemini-model",
            &request,
            &input,
            Some("the arguments for weather did not match its parameter schema"),
            &workdir.0,
        )
        .unwrap();
        let value = |flag: &str| {
            invocation
                .args
                .windows(2)
                .find(|pair| pair[0] == flag)
                .map(|pair| pair[1].as_str())
        };
        assert_eq!(value("--input-format"), Some("stream-json"));
        assert_eq!(value("--output-format"), Some("stream-json"));
        assert_eq!(value("--mode"), Some("default"));
        assert_eq!(value("--model"), Some("gemini-model"));
        for forbidden in [
            "-p",
            "--print",
            "--dangerously-skip-permissions",
            "--continue",
        ] {
            assert!(!invocation.args.iter().any(|arg| arg == forbidden));
        }
        let settings: Value =
            serde_json::from_str(&std::fs::read_to_string(value("--settings").unwrap()).unwrap())
                .unwrap();
        assert_eq!(settings["toolPermission"], "strict");
        let denied = settings["permissions"]["deny"].as_array().unwrap();
        for action in [
            "command(*)",
            "read_file(*)",
            "write_file(*)",
            "read_url(*)",
            "mcp(*)",
        ] {
            assert!(denied.contains(&json!(action)), "{action}");
        }
        let schema: Value = serde_json::from_str(value("--json-schema").unwrap()).unwrap();
        assert_eq!(schema, cli_turn::envelope_schema(&request));

        let stdin = String::from_utf8(invocation.stdin).unwrap();
        assert_eq!(stdin.lines().count(), 1);
        let message: Value = serde_json::from_str(&stdin).unwrap();
        assert_eq!(message["event"], "user");
        let content = message["message"]["content"].as_str().unwrap();
        assert!(content.starts_with(SYSTEM_PROMPT));
        assert!(content.contains("Correct that in this attempt."));
        let (_, conversation) = content.split_once("\n\nRequest:\n").unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(conversation).unwrap(),
            serde_json::to_value(&request).unwrap()
        );

        let default =
            Antigravity::invocation("default", &request, &input, None, &workdir.0).unwrap();
        assert!(!default.args.iter().any(|arg| arg == "--model"));
    }

    #[test]
    fn model_catalogs_are_read_in_every_listed_shape() {
        let expected = |is_default: bool| {
            vec![
                AntigravityModelInfo {
                    id: "gemini-4-neon-high".into(),
                    name: "Gemini 4 Neon (High)".into(),
                    is_default,
                },
                AntigravityModelInfo {
                    id: "gemini-4-neon-low".into(),
                    name: "Gemini 4 Neon (Low)".into(),
                    is_default: false,
                },
            ]
        };
        let array = br#"[{"id":"gemini-4-neon-high","display_name":"Gemini 4 Neon (High)","default":true},{"slug":"gemini-4-neon-low","displayName":"Gemini 4 Neon (Low)"}]"#;
        assert_eq!(parse_model_catalog(array).unwrap(), expected(true));
        let object = br#"{"models":[{"id":"gemini-4-neon-high","label":"Gemini 4 Neon (High)"},{"id":"gemini-4-neon-low","name":"Gemini 4 Neon (Low)"}]}"#;
        assert_eq!(parse_model_catalog(object).unwrap(), expected(false));
        let lines = b"{\"id\":\"gemini-4-neon-high\",\"display_name\":\"Gemini 4 Neon (High)\"}\n{\"id\":\"gemini-4-neon-low\",\"display_name\":\"Gemini 4 Neon (Low)\"}\n";
        assert_eq!(parse_model_catalog(lines).unwrap(), expected(false));
        let table = b"gemini-4-neon-high           Gemini 4 Neon (High)\ngemini-4-neon-low            Gemini 4 Neon (Low)\n\n";
        assert_eq!(parse_model_catalog(table).unwrap(), expected(false));
        assert!(parse_model_catalog(b"").is_err());
        assert!(parse_model_catalog(b"[{\"id\":\"has space; rm -rf\"}]").is_err());
    }

    #[cfg(unix)]
    fn fake_cli(script: &str) -> (WorkingDirectory, PathBuf) {
        use std::os::unix::fs::PermissionsExt;
        let dir = WorkingDirectory::new(Antigravity::WORKDIR_PREFIX, Antigravity::LABEL).unwrap();
        let path = dir.0.join("agy");
        std::fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
        (dir, path)
    }

    #[cfg(unix)]
    fn provider(executable: &Path) -> ModelProvider {
        ModelProvider {
            provider_name: "custom:antigravity".into(),
            model_id: Some("gemini-model".into()),
            version: None,
            api_surface: None,
            params: Some(std::collections::HashMap::from([(
                "executable".into(),
                json!(executable),
            )])),
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn availability_lists_models_and_never_generates() {
        let (_dir, cli) = fake_cli(
            "[ \"$1\" = models ] || { touch \"$0.completion\"; exit 2; }\nprintf '%s' '[{\"id\":\"gemini-model\",\"display_name\":\"Gemini\"}]'",
        );
        check_available(&provider(&cli)).await.unwrap();
        assert!(!cli.with_extension("completion").exists());

        let (_dir, cli) = fake_cli(
            "[ \"$1\" = models ] || touch \"$0.completion\"\necho 'Error: authentication required. Run agy to log in.' >&2\nexit 1",
        );
        let error = check_available(&provider(&cli)).await.err().unwrap();
        assert!(error.to_string().contains("signed out"), "{error}");
        assert!(
            super::super::external::build(&provider(&cli), true)
                .await
                .is_err()
        );
        assert!(!cli.with_extension("completion").exists());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn an_unusable_turn_gets_one_corrected_attempt_and_both_are_billed() {
        let wrong = tool_turn("weather", "call_1", json!({"city":4}));
        let valid = tool_turn("weather", "call_1", json!({"city":"Berlin"}));
        let (_dir, cli) = fake_cli(&format!(
            r#"run=$(($(cat "$0.runs" 2>/dev/null || echo 0) + 1))
echo "$run" > "$0.runs"
cat > "$0.stdin.$run"
case "$run" in
  1) printf '%s' '{wrong}' ;;
  *) printf '%s' '{valid}' ;;
esac"#
        ));
        let model: CliCompletion<Antigravity> =
            CliClient::<Antigravity>::new(cli.clone(), Duration::from_secs(5))
                .completion_model("gemini-model");
        let response = model.completion(weather_request()).await.unwrap();
        let AssistantContent::ToolCall(call) = response.choice.first() else {
            panic!("tool call expected")
        };
        assert_eq!(call.function.arguments, json!({"city":"Berlin"}));
        assert_eq!(response.usage.total_tokens, 38, "both attempts are billed");
        let runs: usize = std::fs::read_to_string(cli.with_extension("runs"))
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        assert_eq!(runs, MAX_ATTEMPTS);
        let second = std::fs::read_to_string(format!("{}.stdin.2", cli.display())).unwrap();
        assert!(
            second.contains("failed keyword: type). Correct that in this attempt."),
            "{second}"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn custom_provider_keeps_selected_model_across_host_tool_turns() {
        use rig::completion::Prompt;
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };
        struct WeatherTool(Arc<AtomicUsize>);
        #[derive(Deserialize)]
        struct WeatherArgs {
            city: String,
        }
        impl rig::tool::Tool for WeatherTool {
            const NAME: &'static str = "weather";
            type Error = std::convert::Infallible;
            type Args = WeatherArgs;
            type Output = String;
            async fn definition(&self, _prompt: String) -> ToolDefinition {
                weather_request().tools.remove(0)
            }
            async fn call(&self, args: Self::Args) -> std::result::Result<String, Self::Error> {
                assert_eq!(args.city, "Berlin");
                self.0.fetch_add(1, Ordering::SeqCst);
                Ok("HOST_WEATHER_RESULT_SUNNY".to_owned())
            }
        }
        let first = tool_turn("weather", "weather_1", json!({"city":"Berlin"}));
        let second = result_line(json!({
            "status":"SUCCESS", "structured_output":{"text":"It is sunny in Berlin.","tool_calls":[]}
        }));
        let (_dir, cli) = fake_cli(&format!(
            r#"if [ "$1" = models ]; then
  printf '%s' '[{{"id":"gemini-model"}}]'
  exit 0
fi
while [ "$#" -gt 0 ]; do
  if [ "$1" = --model ]; then
    shift
    printf '%s\n' "$1" >> "$0.models"
  fi
  shift
done
input=$(cat)
case "$input" in
  *HOST_WEATHER_RESULT_SUNNY*) printf '%s' '{second}' ;;
  *) printf '%s' '{first}' ;;
esac"#
        ));
        let mut provider = provider(&cli);
        provider
            .params
            .as_mut()
            .unwrap()
            .insert("timeout_seconds".into(), json!(5));
        let loaded = super::super::external::build(&provider, true)
            .await
            .unwrap();
        let model_id = loaded.default_model().await.unwrap();
        assert_eq!(model_id, "gemini-model");
        let count = Arc::new(AtomicUsize::new(0));
        let agent = loaded
            .provider()
            .await
            .unwrap()
            .client()
            .agent(&model_id)
            .tool(WeatherTool(count.clone()))
            .build();
        let reply = agent
            .prompt("What is the weather in Berlin?")
            .max_turns(2)
            .await
            .unwrap();
        assert_eq!(reply, "It is sunny in Berlin.");
        assert_eq!(count.load(Ordering::SeqCst), 1);
        let models = std::fs::read_to_string(cli.with_extension("models")).unwrap();
        assert_eq!(models.lines().collect::<Vec<_>>(), ["gemini-model"; 2]);
    }

    #[cfg(unix)]
    #[test]
    fn the_editor_launcher_named_agy_is_not_the_cli() {
        let (_dir, cli) = fake_cli("exit 0");
        assert!(is_antigravity_cli(&cli));
        let (_dir, launcher) = fake_cli(
            "ELECTRON=\"/Applications/Antigravity.app/Contents/MacOS/Electron\"\nELECTRON_RUN_AS_NODE=1 \"$ELECTRON\" \"$@\"",
        );
        assert!(!is_antigravity_cli(&launcher));
        let dirs = [launcher.parent().unwrap().to_path_buf()];
        let bare = ModelProvider {
            params: None,
            ..provider(&launcher)
        };
        assert!(SEARCH.resolve_with_paths(&bare, None, &dirs, None).is_err());
        let dirs = [
            launcher.parent().unwrap().to_path_buf(),
            cli.parent().unwrap().to_path_buf(),
        ];
        assert_eq!(
            SEARCH.resolve_with_paths(&bare, None, &dirs, None).unwrap(),
            cli
        );
    }

    #[test]
    fn tool_choice_none_forbids_calls() {
        let mut request = weather_request();
        request.tool_choice = Some(ToolChoice::None);
        let stdout = tool_turn("weather", "call_1", json!({"city":"Berlin"}));
        assert!(read_attempt(&output(&stdout, 0), &request, "m").is_err());
    }
}
