//! Claude Code completions with Flow-Like owning history and tool execution.
//!
//! Each call starts a fresh CLI session and asks for a structured assistant turn, as described
//! in [`super::cli_turn`]. Native CLI tools and MCP are disabled. Sampling parameters are not
//! CLI controls.

use std::any::Any;
#[cfg(not(target_family = "wasm"))]
use std::{path::PathBuf, time::Duration};

use anyhow::{Context, Result, anyhow, bail};
use async_trait::async_trait;
use flow_like_types_contracts::Cacheable;
use rig::{
    completion::{CompletionRequest, CompletionResponse, Message, Usage},
    message::{AssistantContent, Image, ToolResultContent, UserContent},
};
use serde_json::{Value, json};

use super::cli_turn::{self, CliClient, Rejected, TurnCli, TurnResponse};
#[cfg(not(target_family = "wasm"))]
use super::cli_turn::{ExecutableSearch, Invocation, ProcessOutput, WorkingDirectory, run_process};
use super::user_media::{self, Source};
use super::{ModelConstructor, ModelLogic};
use crate::provider::ModelProvider;

const MAX_PROMPT_BYTES: usize = 8 * 1024 * 1024;
/// Base64 of the inline images of one call, beside the request: the API request the CLI sends
/// stays within 32 MB.
const MAX_IMAGE_BYTES: usize = 20 * 1024 * 1024;
const IMAGE_TYPES: &[&str] = &["image/jpeg", "image/png", "image/gif", "image/webp"];
/// A clean call is one round. A direct call of a host function, a rejected envelope or a reply
/// outside the envelope each cost one, and the CLI fails the call when the rounds run out.
const MAX_CLI_ROUNDS: &str = "6";
const OUT_OF_ROUNDS: &str = "it ended without an accepted StructuredOutput call";
/// The closing sentences keep the model from calling the request's functions as CLI tools. A
/// request whose own instructions demand tool calls provokes that, and the CLI rejects each one.
const SYSTEM_PROMPT: &str = "You produce one assistant turn for the Flow-Like host. The JSON request on stdin is the complete conversation, including system instructions, prior assistant tool calls, and tool results. Respect those message roles. Answer the latest user turn using that history and the supplied documents. Return the required envelope: text is assistant response text; tool_calls contains only requested host function calls, with a fresh unique id, an exact registered name, and arguments holding a JSON object matching that tool's parameter schema. The host executes these calls and will supply their results in a later request. Never execute tools yourself or invent their results. Follow tool_choice: none forbids calls, required requires at least one, and specific restricts calls to the named functions and requires at least one. When output_schema is set and no tool call is needed, text must encode JSON conforming to it. Sampling parameters in the request are metadata, not instructions. Return only the next assistant turn. The functions listed under tools in the request belong to the host and are not tools of this session: the only tool you can call is StructuredOutput. Never call a function from the request directly. Put every call you want, including several at once, into tool_calls of a single StructuredOutput call; the tool calls in chat_history were requested the same way. When the request lists no tools, tool_calls must be empty. Text outside the StructuredOutput call is discarded.";
/// Appended to the system prompt of a call that carries images.
const IMAGES_PROMPT: &str = "Each image of the conversation appears in the JSON request as a note such as [Image 1, attached after the request]; the images follow the request in that order, each after its label. Read them as part of the message that names them.";

#[cfg(not(target_family = "wasm"))]
const SEARCH: ExecutableSearch = ExecutableSearch {
    label: ClaudeCode::LABEL,
    binary: "claude",
    env_override: "CLAUDE_CODE_CLI_PATH",
    is_cli: any_file,
    installations: claude_ide_extension_binaries,
};

#[cfg(not(target_family = "wasm"))]
fn any_file(_: &std::path::Path) -> bool {
    true
}

pub struct ClaudeCodeModel {
    client: CliClient<ClaudeCode>,
    default_model: String,
}

impl ClaudeCodeModel {
    pub async fn from_provider(provider: &ModelProvider) -> Result<Self> {
        #[cfg(target_family = "wasm")]
        bail!(ClaudeCode::NATIVE_ONLY);
        #[cfg(not(target_family = "wasm"))]
        {
            let default_model = cli_turn::default_model(provider);
            let timeout = cli_turn::timeout(ClaudeCode::LABEL, provider)?;
            Ok(Self {
                client: CliClient::new(SEARCH.resolve(provider)?, timeout),
                default_model,
            })
        }
    }
}

/// Checks the installed CLI's authentication status without generating a completion.
pub async fn check_available(provider: &ModelProvider) -> Result<()> {
    #[cfg(target_family = "wasm")]
    bail!(ClaudeCode::NATIVE_ONLY);
    #[cfg(not(target_family = "wasm"))]
    {
        let executable = SEARCH.resolve(provider)?;
        let workdir = WorkingDirectory::new(ClaudeCode::WORKDIR_PREFIX, ClaudeCode::LABEL)?;
        let mut command = tokio::process::Command::new(&executable);
        command.args(["auth", "status"]).current_dir(&workdir.0);
        ClaudeCode::environment(&mut command);
        let output = run_process(ClaudeCode::LABEL, command, None, Duration::from_secs(8)).await?;
        let authenticated = serde_json::from_slice::<Value>(&output.stdout)
            .ok()
            .and_then(|status| status.get("loggedIn").and_then(Value::as_bool))
            == Some(true);
        if !output.success || !authenticated {
            bail!(
                "Claude Code is unavailable or signed out. Run `claude auth status` and `claude auth login` on the executor"
            );
        }
        Ok(())
    }
}

impl Cacheable for ClaudeCodeModel {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

#[async_trait]
impl ModelLogic for ClaudeCodeModel {
    async fn provider(&self) -> Result<ModelConstructor> {
        Ok(ModelConstructor {
            inner: Box::new(self.client.clone()),
        })
    }

    async fn default_model(&self) -> Option<String> {
        Some(self.default_model.clone())
    }
}

pub(super) struct ClaudeCode;

impl TurnCli for ClaudeCode {
    const LABEL: &'static str = "Claude Code";
    const NATIVE_ONLY: &'static str =
        "Claude Code requires a native executor with the Claude CLI installed";
    const WORKDIR_PREFIX: &'static str = "flow-like-claude";
    type Input = CliInput;

    fn prepare(request: &CompletionRequest) -> Result<CliInput> {
        validate_request(request)?;
        CliInput::of(request)
    }

    #[cfg(not(target_family = "wasm"))]
    fn invocation(
        model: &str,
        request: &CompletionRequest,
        input: &CliInput,
        correction: Option<&str>,
        _workdir: &std::path::Path,
    ) -> Result<Invocation> {
        Ok(Invocation {
            args: completion_args(model, request, correction, input.images)?,
            stdin: input.stdin.clone(),
        })
    }

    #[cfg(not(target_family = "wasm"))]
    fn environment(command: &mut tokio::process::Command) {
        command
            .env("CLAUDE_CODE_DISABLE_CLAUDE_MDS", "1")
            .env("CLAUDE_CODE_DISABLE_AUTO_MEMORY", "1")
            .env("CLAUDE_CODE_DISABLE_ATTACHMENTS", "1")
            .env("CLAUDE_CODE_AUTO_CONNECT_IDE", "false")
            .env("ENABLE_CLAUDEAI_MCP_SERVERS", "false")
            .env("DISABLE_AUTOUPDATER", "1")
            .env_remove("CLAUDE_CODE_SIMPLE");
    }

    #[cfg(not(target_family = "wasm"))]
    fn read(
        mut output: ProcessOutput,
        request: &CompletionRequest,
        model: &str,
        input: &CliInput,
    ) -> Result<CompletionResponse<TurnResponse>> {
        if input.images > 0 {
            output.stdout = result_line(output.stdout);
        }
        read_attempt(&output, request, model)
    }
}

fn ran_out_of_rounds(result: &Value) -> bool {
    matches!(
        result.get("subtype").and_then(Value::as_str),
        Some("error_max_turns" | "error_max_structured_output_retries")
    )
}

#[cfg(not(target_family = "wasm"))]
fn read_attempt(
    output: &ProcessOutput,
    request: &CompletionRequest,
    model: &str,
) -> Result<CompletionResponse<TurnResponse>> {
    if output.success {
        return parse_response(&output.stdout, request, model);
    }
    let code = output.exit();
    let message = match cli_failure_detail(&output.stdout, &output.stderr) {
        Some(detail) => {
            format!("Claude Code completion failed (exit {code}, model {model}): {detail}")
        }
        None => format!(
            "Claude Code completion failed (exit {code}, model {model}) without output. Check CLI authentication, model access, and support for --json-schema"
        ),
    };
    match serde_json::from_slice::<Value>(&output.stdout) {
        Ok(result) if ran_out_of_rounds(&result) => Err(Rejected {
            message,
            correction: OUT_OF_ROUNDS.to_owned(),
            usage: reported_usage(&result),
        }
        .into()),
        _ => bail!(message),
    }
}

/// The CLI's arguments. A call with `images` takes and answers stream-json, the only input that
/// carries image blocks.
fn completion_args(
    model: &str,
    request: &CompletionRequest,
    correction: Option<&str>,
    images: usize,
) -> Result<Vec<String>> {
    let mut system_prompt = SYSTEM_PROMPT.to_owned();
    if images > 0 {
        system_prompt.push(' ');
        system_prompt.push_str(IMAGES_PROMPT);
    }
    if let Some(correction) = correction {
        system_prompt.push_str(&format!(
            " The host rejected your previous attempt at this turn because {correction}. Correct that in this attempt."
        ));
    }
    let (output_format, input_format) = if images > 0 {
        ("stream-json", "stream-json")
    } else {
        ("json", "text")
    };
    // --bare skips OAuth/keychain login. Disable ambient settings and execution
    // capabilities individually so the CLI can retain its subscription login.
    let mut args = [
        "--print",
        "--output-format",
        output_format,
        "--input-format",
        input_format,
        "--tools",
        "",
        "--disallowedTools",
        "mcp__*",
        "--strict-mcp-config",
        "--mcp-config",
        "{\"mcpServers\":{}}",
        "--permission-mode",
        "dontAsk",
        "--setting-sources",
        "",
        "--settings",
        "{\"disableAllHooks\":true,\"autoMemoryEnabled\":false}",
        "--disable-slash-commands",
        "--no-session-persistence",
        "--no-chrome",
        "--max-turns",
        MAX_CLI_ROUNDS,
    ]
    .map(str::to_owned)
    .to_vec();
    args.extend([
        "--system-prompt".to_owned(),
        system_prompt,
        "--json-schema".to_owned(),
        serde_json::to_string(&cli_turn::envelope_schema(request))?,
    ]);
    if images > 0 {
        args.push("--verbose".to_owned());
    }
    if !model.trim().is_empty() && model != "default" {
        args.extend(["--model".to_owned(), model.to_owned()]);
    }
    Ok(args)
}

/// What the CLI reads on stdin: the request as JSON text, or, when it carries images, one
/// stream-json user message with that text followed by the images, which the text names.
pub(super) struct CliInput {
    stdin: Vec<u8>,
    images: usize,
}

impl CliInput {
    fn of(request: &CompletionRequest) -> Result<Self> {
        let mut text_only = request.clone();
        let images = lift_images(&mut text_only)?;
        let prompt = serde_json::to_string(&text_only)?;
        if prompt.len() > MAX_PROMPT_BYTES {
            bail!("Claude Code request exceeds the 8 MiB input limit");
        }
        if images.is_empty() {
            return Ok(Self {
                stdin: prompt.into_bytes(),
                images: 0,
            });
        }
        let count = images.len();
        let mut content = vec![json!({"type": "text", "text": prompt})];
        for (index, image) in images.into_iter().enumerate() {
            content.push(json!({"type": "text", "text": format!("Image {}:", index + 1)}));
            content.push(image);
        }
        let message = json!({"type": "user", "message": {"role": "user", "content": content}});
        let mut stdin = serde_json::to_vec(&message)?;
        stdin.push(b'\n');
        Ok(Self {
            stdin,
            images: count,
        })
    }
}

/// Puts a numbered note in place of each image of the user messages and tool results of
/// `request`, and returns the images in that order as the CLI's image blocks.
fn lift_images(request: &mut CompletionRequest) -> Result<Vec<Value>> {
    let mut images = Vec::new();
    let mut inline_bytes = 0;
    for message in request.chat_history.iter_mut() {
        let Message::User { content } = message else {
            continue;
        };
        for part in content.iter_mut() {
            match part {
                UserContent::Image(image) => {
                    images.push(image_block(image, &mut inline_bytes)?);
                    *part = UserContent::text(image_note(images.len()));
                }
                UserContent::ToolResult(result) => {
                    for item in result.content.iter_mut() {
                        if let ToolResultContent::Image(image) = item {
                            images.push(image_block(image, &mut inline_bytes)?);
                            *item = ToolResultContent::text(image_note(images.len()));
                        }
                    }
                }
                _ => {}
            }
        }
    }
    if inline_bytes > MAX_IMAGE_BYTES {
        bail!(
            "Claude Code request carries {} MiB of inline images, more than the {} MiB one call sends",
            inline_bytes.div_ceil(1024 * 1024),
            MAX_IMAGE_BYTES / (1024 * 1024)
        );
    }
    Ok(images)
}

fn image_note(number: usize) -> String {
    format!("[Image {number}, attached after the request]")
}

/// The image block the CLI forwards: a public https link the API fetches, or base64 of a type the
/// API reads. `inline_bytes` adds up the base64 of the call.
fn image_block(image: &Image, inline_bytes: &mut usize) -> Result<Value> {
    let mut image = image.clone();
    user_media::type_image_bytes(&mut image);
    let source = Source::of(&image.data);
    let mime = user_media::image_mime(&image, &source);
    if let Some(mime) = mime.filter(|mime| !IMAGE_TYPES.contains(mime)) {
        bail!("Claude Code reads JPEG, PNG, GIF and WebP images, not {mime}");
    }
    let source = match source {
        Source::Link(url) => json!({"type": "url", "url": url}),
        Source::Inline { base64, .. } => {
            let mime = mime.ok_or_else(|| {
                anyhow!("Claude Code cannot tell the type of an inline image; JPEG, PNG, GIF and WebP are read")
            })?;
            *inline_bytes += base64.len();
            json!({"type": "base64", "media_type": mime, "data": base64})
        }
        Source::LocalLink(_) => bail!(
            "Claude Code reads images inline or by public https link; an image at a local or private link reached it without being downloaded"
        ),
        _ => bail!("Claude Code reads images inline or by public https link"),
    };
    Ok(json!({"type": "image", "source": source}))
}

/// The result event of a stream-json run, the last line that is one; the output as it is when
/// the run ended without one.
fn result_line(stdout: Vec<u8>) -> Vec<u8> {
    let result = stdout
        .split(|byte| *byte == b'\n')
        .rev()
        .find(|line| {
            serde_json::from_slice::<Value>(line)
                .is_ok_and(|event| event.get("type").and_then(Value::as_str) == Some("result"))
        })
        .map(<[u8]>::to_vec);
    result.unwrap_or(stdout)
}

fn validate_request(request: &CompletionRequest) -> Result<()> {
    cli_turn::validate_tools(ClaudeCode::LABEL, request)?;
    for message in request.chat_history.iter() {
        let media = match message {
            Message::User { content } => content.iter().any(|content| {
                !matches!(
                    content,
                    UserContent::Text(_) | UserContent::Image(_) | UserContent::ToolResult(_)
                )
            }),
            Message::Assistant { content, .. } => content
                .iter()
                .any(|content| matches!(content, AssistantContent::Image(_))),
            Message::System { .. } => false,
        };
        if media {
            bail!(
                "Claude Code model completions support text, images and tool results; audio, video, document attachments and images in assistant turns are unsupported"
            );
        }
    }
    Ok(())
}

/// The CLI's own reason for a failed run: the result's subtype, text and errors from stdout, then
/// the end of stderr.
fn cli_failure_detail(stdout: &[u8], stderr: &[u8]) -> Option<String> {
    let mut parts = Vec::new();
    if let Ok(result) = serde_json::from_slice::<Value>(stdout) {
        if let Some(kind) = result
            .get("subtype")
            .and_then(Value::as_str)
            .filter(|kind| *kind != "success")
        {
            parts.push(kind.to_owned());
        }
        if let Some(text) = result.get("result").and_then(Value::as_str) {
            parts.push(text.trim().to_owned());
        }
        if let Some(errors) = result.get("errors").and_then(Value::as_array) {
            parts.extend(errors.iter().map(|error| match error {
                Value::String(text) => text.trim().to_owned(),
                other => other.to_string(),
            }));
        }
    } else {
        let text = String::from_utf8_lossy(stdout);
        parts.push(text.trim().to_owned());
    }
    cli_turn::failure_detail(parts, stderr)
}

fn parse_response(
    stdout: &[u8],
    request: &CompletionRequest,
    model: &str,
) -> Result<CompletionResponse<TurnResponse>> {
    let response: Value =
        serde_json::from_slice(stdout).context("Claude Code did not return a JSON result")?;
    let usage = reported_usage(&response);
    if response.get("is_error").and_then(Value::as_bool) == Some(true)
        || response
            .get("subtype")
            .and_then(Value::as_str)
            .is_some_and(|kind| kind != "success")
    {
        let detail = cli_failure_detail(stdout, &[]).unwrap_or_else(|| "no reason given".into());
        let message =
            format!("Claude Code returned a failed result ({detail}); no tool calls were accepted");
        if ran_out_of_rounds(&response) {
            return Err(Rejected {
                message,
                correction: OUT_OF_ROUNDS.to_owned(),
                usage,
            }
            .into());
        }
        bail!(message);
    }
    cli_turn::accept_turn(
        ClaudeCode::LABEL,
        response.get("structured_output").cloned(),
        usage,
        request,
        model,
    )
}

fn reported_usage(result: &Value) -> Option<Usage> {
    let usage = result.get("usage").filter(|usage| usage.is_object())?;
    let number = |key: &str| usage.get(key).and_then(Value::as_u64).unwrap_or(0);
    let cached = number("cache_read_input_tokens");
    let created = number("cache_creation_input_tokens");
    let input = number("input_tokens")
        .saturating_add(cached)
        .saturating_add(created);
    let output = number("output_tokens");
    Some(Usage {
        input_tokens: input,
        output_tokens: output,
        total_tokens: input.saturating_add(output),
        cached_input_tokens: cached,
        cache_creation_input_tokens: created,
        ..Usage::new()
    })
}

#[cfg(not(target_family = "wasm"))]
fn claude_binary_name() -> &'static str {
    if cfg!(windows) {
        "claude.exe"
    } else {
        "claude"
    }
}

/// Native Claude Code executables from installed IDE extensions, newest version first.
/// Shared with desktop CLI discovery so custom Bits can use an extension-only installation.
#[cfg(not(target_family = "wasm"))]
pub fn claude_ide_extension_binaries(home: &std::path::Path) -> Vec<PathBuf> {
    let mut extension_dirs = Vec::new();
    for editor in [
        ".vscode",
        ".vscode-insiders",
        ".vscode-oss",
        ".cursor",
        ".windsurf",
    ] {
        let Ok(entries) = std::fs::read_dir(home.join(editor).join("extensions")) else {
            continue;
        };
        extension_dirs.extend(entries.flatten().map(|entry| entry.path()).filter(|path| {
            path.is_dir()
                && path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.starts_with("anthropic.claude-code-"))
        }));
    }
    // Compare numeric versions across editors: 2.1.204 is newer than 2.1.9.
    extension_dirs.sort_by_key(|dir| std::cmp::Reverse(claude_extension_version_key(dir)));
    extension_dirs
        .into_iter()
        .map(|dir| {
            dir.join("resources/native-binary")
                .join(claude_binary_name())
        })
        .filter(|path| cli_turn::is_executable(path))
        .collect()
}

#[cfg(not(target_family = "wasm"))]
fn claude_extension_version_key(path: &std::path::Path) -> Vec<u64> {
    path.file_name()
        .and_then(|name| name.to_str())
        .and_then(|name| name.strip_prefix("anthropic.claude-code-"))
        .map(|rest| {
            rest.split('-')
                .next()
                .unwrap_or_default()
                .split('.')
                .map(|part| part.parse::<u64>().unwrap_or(0))
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::cli_turn::{CliCompletion, MAX_ATTEMPTS, MAX_FAILURE_DETAIL_CHARS};
    use rig::{
        OneOrMany,
        client::CompletionClient,
        completion::{CompletionError, CompletionModel, ToolDefinition},
        message::ToolChoice,
    };
    use serde::Deserialize;

    fn working_directory() -> WorkingDirectory {
        WorkingDirectory::new(ClaudeCode::WORKDIR_PREFIX, ClaudeCode::LABEL).unwrap()
    }

    fn resolve_executable_with_paths(
        provider: &ModelProvider,
        executable_override: Option<&std::ffi::OsStr>,
        dirs: &[PathBuf],
        home: Option<&std::path::Path>,
    ) -> Result<PathBuf> {
        SEARCH.resolve_with_paths(provider, executable_override, dirs, home)
    }

    fn model() -> CliCompletion<ClaudeCode> {
        CliClient::<ClaudeCode>::new(PathBuf::from("/unused/claude"), Duration::from_secs(5))
            .completion_model("sonnet")
    }

    fn request() -> CompletionRequest {
        model().completion_request("What is the weather in Berlin?")
            .tools(vec![ToolDefinition {
                name: "weather".into(),
                description: "Look up weather".into(),
                parameters: json!({"type":"object","properties":{"city":{"type":"string"}},"required":["city"],"additionalProperties":false}),
            }]).build()
    }

    fn tool_result(name: &str, id: &str, arguments: Value) -> Vec<u8> {
        serde_json::to_vec(&json!({
            "type":"result", "subtype":"success", "is_error":false,
            "structured_output":{"text":"", "tool_calls":[{"id":id,"name":name,"arguments":arguments}]},
            "usage":{"input_tokens":10,"output_tokens":5,"cache_read_input_tokens":3,"cache_creation_input_tokens":2}
        })).unwrap()
    }

    #[test]
    fn failed_runs_carry_the_cli_reason() {
        let max_turns = serde_json::to_vec(&json!({
            "type":"result", "subtype":"error_max_turns", "is_error":true,
            "errors":["Reached maximum number of turns (3)"]
        }))
        .unwrap();
        assert_eq!(
            cli_failure_detail(&max_turns, b"").as_deref(),
            Some("error_max_turns | Reached maximum number of turns (3)")
        );
        let too_long = serde_json::to_vec(&json!({
            "type":"result", "subtype":"success", "is_error":true, "result":"Prompt is too long"
        }))
        .unwrap();
        assert_eq!(
            cli_failure_detail(&too_long, b"").as_deref(),
            Some("Prompt is too long")
        );
        assert_eq!(
            cli_failure_detail(b"", b"error: unknown option '--json-schema'\n").as_deref(),
            Some("error: unknown option '--json-schema'")
        );
        assert_eq!(cli_failure_detail(b"", b"  \n"), None);
        let noisy = "x".repeat(5_000);
        let detail = cli_failure_detail(b"", noisy.as_bytes()).unwrap();
        assert_eq!(detail.chars().count(), MAX_FAILURE_DETAIL_CHARS);
        let Err(error) = parse_response(&too_long, &request(), "sonnet") else {
            panic!("a failed result must not be accepted");
        };
        assert!(error.to_string().contains("Prompt is too long"), "{error}");
    }

    #[test]
    fn validates_tool_arguments_and_reports_actual_cli_usage() {
        let response = parse_response(
            &tool_result("weather", "call_1", json!({"city":"Berlin"})),
            &request(),
            "sonnet",
        )
        .unwrap();
        assert_eq!(response.usage.total_tokens, 20);
        assert_eq!(response.usage.cached_input_tokens, 3);
        let AssistantContent::ToolCall(call) = response.choice.first() else {
            panic!("tool call expected")
        };
        assert_eq!(call.id, "call_1");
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
            assert!(
                parse_response(&tool_result(name, id, arguments), &request(), "sonnet").is_err()
            );
        }
    }

    #[test]
    fn enforces_tool_choice_and_prevents_id_reuse() {
        let output = tool_result("weather", "call_1", json!({"city":"Berlin"}));
        let mut request = request();
        request.tool_choice = Some(ToolChoice::None);
        assert!(parse_response(&output, &request, "sonnet").is_err());
        request.tool_choice = Some(ToolChoice::Specific {
            function_names: vec!["other".into()],
        });
        assert!(validate_request(&request).is_err());
        assert!(parse_response(&output, &request, "sonnet").is_err());
        request.tool_choice = Some(ToolChoice::Required);
        let text = br#"{"structured_output":{"text":"done","tool_calls":[]}}"#;
        assert!(parse_response(text, &request, "sonnet").is_err());
        request.tool_choice = None;
        request.chat_history = OneOrMany::many([
            Message::Assistant {
                id: None,
                content: OneOrMany::one(AssistantContent::tool_call(
                    "call_1",
                    "weather",
                    json!({"city":"Berlin"}),
                )),
            },
            Message::tool_result("call_1", "Sunny"),
        ])
        .unwrap();
        assert!(parse_response(&output, &request, "sonnet").is_err());
        assert!(
            parse_response(
                &tool_result("weather", "call_2", json!({"city":"Berlin"})),
                &request,
                "sonnet"
            )
            .is_ok()
        );
    }

    #[test]
    fn rejects_failed_or_unstructured_cli_results() {
        for response in [
            json!({"result":"plain text"}),
            json!({"is_error":true,"structured_output":{"text":"pretend success","tool_calls":[]}}),
            json!({"subtype":"error_max_turns","structured_output":{"text":"partial","tool_calls":[]}}),
            json!({"structured_output":{"text":"done","tool_calls":[],"unexpected":"value"}}),
        ] {
            assert!(
                parse_response(
                    &serde_json::to_vec(&response).unwrap(),
                    &request(),
                    "sonnet"
                )
                .is_err()
            );
        }
    }

    #[test]
    fn output_schema_is_validated_before_text_is_returned() {
        let mut request = request();
        request.output_schema = Some(
            json!({"type":"object","properties":{"count":{"type":"integer"}},"required":["count"]})
                .try_into()
                .unwrap(),
        );
        let response = |text: &str| {
            serde_json::to_vec(&json!({"structured_output":{"text":text,"tool_calls":[]}})).unwrap()
        };
        assert!(parse_response(&response(r#"{"count":4}"#), &request, "sonnet").is_ok());
        assert!(parse_response(&response(r#"{"count":"four"}"#), &request, "sonnet").is_err());
    }

    #[test]
    fn cli_does_not_receive_execution_tools_or_session_resume_flags() {
        let args = completion_args("sonnet", &request(), None, 0).unwrap();
        let value = |flag: &str| {
            args.windows(2)
                .find(|pair| pair[0] == flag)
                .map(|pair| pair[1].as_str())
        };
        assert_eq!(value("--tools"), Some(""));
        assert_eq!(value("--disallowedTools"), Some("mcp__*"));
        assert_eq!(value("--mcp-config"), Some(r#"{"mcpServers":{}}"#));
        assert_eq!(value("--setting-sources"), Some(""));
        assert!(args.iter().any(|arg| arg == "--strict-mcp-config"));
        assert!(args.iter().any(|arg| arg == "--no-session-persistence"));
        for forbidden in [
            "--resume",
            "--continue",
            "--bare",
            "--dangerously-skip-permissions",
        ] {
            assert!(!args.iter().any(|arg| arg == forbidden));
        }
    }

    #[cfg(not(target_family = "wasm"))]
    fn write_discovery_executable(path: &std::path::Path) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, b"#!/bin/sh\nexit 0\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
    }

    #[cfg(not(target_family = "wasm"))]
    #[test]
    fn executable_discovery_uses_newest_extension_after_standalone_paths() {
        let home = working_directory();
        let extension_binary = |editor: &str, version: &str| {
            home.0
                .join(editor)
                .join("extensions")
                .join(format!("anthropic.claude-code-{version}"))
                .join("resources/native-binary")
                .join(claude_binary_name())
        };
        let older = extension_binary(".vscode", "2.1.9");
        let newest = extension_binary(".cursor", "2.1.204");
        write_discovery_executable(&older);
        write_discovery_executable(&newest);
        // An incomplete extension install and an unrelated extension are not CLI candidates.
        std::fs::create_dir_all(extension_binary(".vscode", "99.0.0")).unwrap();
        write_discovery_executable(
            &home
                .0
                .join(".vscode/extensions/other.extension/resources/native-binary")
                .join(claude_binary_name()),
        );
        assert_eq!(
            claude_ide_extension_binaries(&home.0),
            vec![newest.clone(), older]
        );
        let provider = ModelProvider {
            provider_name: "custom:claude-code".into(),
            model_id: Some("sonnet".into()),
            version: None,
            api_surface: None,
            params: None,
        };
        let standalone_dir = home.0.join(".local/bin");
        let dirs = [standalone_dir.clone()];
        assert_eq!(
            resolve_executable_with_paths(&provider, None, &dirs, Some(&home.0)).unwrap(),
            newest
        );
        let standalone = standalone_dir.join(claude_binary_name());
        write_discovery_executable(&standalone);
        assert_eq!(
            resolve_executable_with_paths(&provider, None, &dirs, Some(&home.0)).unwrap(),
            standalone
        );
        assert!(resolve_executable_with_paths(&provider, None, &[], None).is_err());
    }

    #[cfg(not(target_family = "wasm"))]
    #[test]
    fn explicit_executable_and_environment_override_remain_authoritative() {
        let home = working_directory();
        let standalone = home.0.join(claude_binary_name());
        let selected = home.0.join("selected").join(claude_binary_name());
        write_discovery_executable(&standalone);
        write_discovery_executable(&selected);
        let mut provider = ModelProvider {
            provider_name: "custom:claude-code".into(),
            model_id: Some("sonnet".into()),
            version: None,
            api_surface: None,
            params: None,
        };
        let dirs = [home.0.clone()];
        assert_eq!(
            resolve_executable_with_paths(
                &provider,
                Some(selected.as_os_str()),
                &dirs,
                Some(&home.0)
            )
            .unwrap(),
            selected
        );
        let missing = home.0.join("missing");
        assert!(
            resolve_executable_with_paths(
                &provider,
                Some(missing.as_os_str()),
                &dirs,
                Some(&home.0)
            )
            .is_err()
        );
        provider.params = Some(std::collections::HashMap::from([(
            "executable".into(),
            json!(selected),
        )]));
        assert_eq!(
            resolve_executable_with_paths(
                &provider,
                Some(standalone.as_os_str()),
                &dirs,
                Some(&home.0)
            )
            .unwrap(),
            selected
        );
        provider.params = Some(std::collections::HashMap::from([(
            "executable".into(),
            json!(missing),
        )]));
        assert!(
            resolve_executable_with_paths(
                &provider,
                Some(standalone.as_os_str()),
                &dirs,
                Some(&home.0)
            )
            .is_err()
        );
    }

    #[cfg(unix)]
    fn fake_cli(script: &str) -> (WorkingDirectory, CliClient<ClaudeCode>) {
        use std::os::unix::fs::PermissionsExt;
        let dir = working_directory();
        let path = dir.0.join("claude");
        std::fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
        (dir, CliClient::new(path, Duration::from_secs(5)))
    }

    #[cfg(unix)]
    #[test]
    fn cold_schema_validation_fits_default_async_worker_stack() {
        const CHILD: &str = "FLOW_LIKE_CLAUDE_SCHEMA_STACK_TEST";
        if std::env::var_os(CHILD).as_deref() != Some(std::ffi::OsStr::new("1")) {
            // Other tests warm jsonschema's global meta-validator. A fresh process keeps this
            // first-completion regression independent of test order and confines a stack abort.
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "llm::claude_code::tests::cold_schema_validation_fits_default_async_worker_stack",
                    "--nocapture",
                    "--test-threads=1",
                ])
                .env(CHILD, "1")
                .env_remove("RUST_MIN_STACK")
                .output()
                .unwrap();
            assert!(
                output.status.success()
                    && String::from_utf8_lossy(&output.stdout).contains("1 passed"),
                "Cold Claude schema validation failed on a 2 MiB async worker:\n{}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr),
            );
            return;
        }

        #[inline(never)]
        fn poll_with_application_stack<F: std::future::Future>(
            future: std::pin::Pin<&mut F>,
            context: &mut std::task::Context<'_>,
        ) -> std::task::Poll<F::Output> {
            // Flux reaches the provider through nested agent, tool and stream polls.
            let caller_stack = [0_u8; 1024 * 1024];
            std::hint::black_box(&caller_stack);
            let result = future.poll(context);
            std::hint::black_box(&caller_stack);
            result
        }

        async fn nested_completion(
            model: &CliCompletion<ClaudeCode>,
            request: CompletionRequest,
        ) -> std::result::Result<CompletionResponse<TurnResponse>, CompletionError> {
            let mut future = Box::pin(model.completion(request));
            std::future::poll_fn(|context| poll_with_application_stack(future.as_mut(), context))
                .await
        }

        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .thread_stack_size(2 * 1024 * 1024)
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            tokio::spawn(async {
                let arguments = json!({"app_id":"fixture_app", "detail":{"include":["boards"]}});
                let valid = String::from_utf8(tool_result(
                    "get_app_detail", "stack_call", arguments.clone(),
                )).unwrap();
                let invalid = String::from_utf8(tool_result(
                    "get_app_detail", "stack_call", json!({"app_id":1,"detail":{}}),
                )).unwrap();
                let (_dir, client) = fake_cli(&format!(r#"input=$(cat)
printf '%s\n' called >> "$0.calls"
case "$input" in
  *invalid_arguments*) printf '%s' '{invalid}' ;;
  *) printf '%s' '{valid}' ;;
esac"#));
                let model = client.completion_model("selected-stack-test-model");
                let request = |prompt: &str| model.completion_request(prompt).tools(vec![ToolDefinition {
                    name: "get_app_detail".into(),
                    description: "Read an app and its requested details".into(),
                    parameters: json!({
                        "$schema":"https://json-schema.org/draft/2020-12/schema",
                        "$defs":{"details":{
                            "type":"object", "additionalProperties":false,
                            "properties":{"include":{"type":"array", "items":{"enum":["boards","metadata"]}}}
                        }},
                        "type":"object", "additionalProperties":false,
                        "properties":{
                            "app_id":{"type":"string", "pattern":"^[a-z][a-z_]+$"},
                            "detail":{"$ref":"#/$defs/details"}
                        },
                        "required":["app_id","detail"]
                    }),
                }]).build();
                let response = nested_completion(&model, request("Read fixture_app")).await.unwrap();
                let AssistantContent::ToolCall(call) = response.choice.first() else {
                    panic!("validated host tool call expected")
                };
                assert_eq!(call.function.name, "get_app_detail");
                assert_eq!(call.function.arguments, arguments);
                assert_eq!(response.raw_response.model, "selected-stack-test-model");
                assert_eq!(response.usage.output_tokens, 5);

                let error = nested_completion(&model, request("invalid_arguments"))
                    .await.err().unwrap().to_string();
                assert!(error.contains("do not match the registered tool schema"), "{error}");
                let mut malformed = request("invalid_schema");
                malformed.tools[0].parameters["type"] = json!("not_a_json_schema_type");
                let error = nested_completion(&model, malformed).await.err().unwrap().to_string();
                assert!(error.contains("Invalid parameter schema"), "{error}");
                let calls = std::fs::read_to_string(client.executable.with_extension("calls")).unwrap();
                assert_eq!(
                    calls.lines().count(),
                    1 + MAX_ATTEMPTS,
                    "Rejected arguments get every attempt; invalid schemas must fail before invoking the CLI"
                );
            }).await.unwrap();
        });
    }

    /// A CLI that answers `outputs[n]` with exit code `codes[n]` on its n-th run, repeating the
    /// last pair, and records each run's system prompt.
    #[cfg(unix)]
    fn scripted_cli(
        outputs: &[String],
        codes: &[i32],
    ) -> (WorkingDirectory, CliClient<ClaudeCode>) {
        let mut cases = String::new();
        for (index, (output, code)) in outputs.iter().zip(codes).enumerate() {
            let pattern = if index + 1 == outputs.len() {
                "*".to_owned()
            } else {
                (index + 1).to_string()
            };
            cases.push_str(&format!(
                "  {pattern}) printf '%s' '{output}'; exit {code} ;;\n"
            ));
        }
        fake_cli(&format!(
            r#"run=$(($(cat "$0.runs" 2>/dev/null || echo 0) + 1))
echo "$run" > "$0.runs"
while [ "$#" -gt 0 ]; do
  if [ "$1" = --system-prompt ]; then
    shift
    printf '%s' "$1" > "$0.prompt.$run"
  fi
  shift
done
cat > /dev/null
case "$run" in
{cases}esac"#
        ))
    }

    #[cfg(unix)]
    fn runs(client: &CliClient<ClaudeCode>) -> usize {
        std::fs::read_to_string(client.executable.with_extension("runs"))
            .unwrap()
            .trim()
            .parse()
            .unwrap()
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn an_unusable_turn_gets_one_corrected_attempt() {
        let text = |bytes: Vec<u8>| String::from_utf8(bytes).unwrap();
        let valid = text(tool_result("weather", "call_1", json!({"city":"Berlin"})));
        let wrong_arguments = text(tool_result("weather", "call_1", json!({"city":4})));
        let out_of_rounds = json!({
            "type":"result", "subtype":"error_max_turns", "is_error":true,
            "errors":["Reached maximum number of turns (6)"],
            "usage":{"input_tokens":7,"output_tokens":3}
        })
        .to_string();

        let (_dir, client) = scripted_cli(&[wrong_arguments.clone(), valid.clone()], &[0, 0]);
        let response = client
            .completion_model("sonnet")
            .completion(request())
            .await
            .unwrap();
        let AssistantContent::ToolCall(call) = response.choice.first() else {
            panic!("tool call expected")
        };
        assert_eq!(call.function.arguments, json!({"city":"Berlin"}));
        assert_eq!(runs(&client), 2);
        assert_eq!(response.usage.total_tokens, 40, "both attempts are billed");
        assert_eq!(response.raw_response.usage, Some(response.usage));
        let prompt = |run: usize| {
            std::fs::read_to_string(format!("{}.prompt.{run}", client.executable.display()))
                .unwrap()
        };
        assert_eq!(prompt(1), SYSTEM_PROMPT);
        assert!(
            prompt(2).ends_with(
                "because the arguments for weather did not match its parameter schema (failed keyword: type). Correct that in this attempt."
            ),
            "{}",
            prompt(2)
        );

        let (_dir, client) = scripted_cli(&[out_of_rounds.clone(), valid.clone()], &[1, 0]);
        let response = client
            .completion_model("sonnet")
            .completion(request())
            .await
            .unwrap();
        assert_eq!(runs(&client), 2);
        assert_eq!(response.usage.total_tokens, 30);

        let (_dir, client) = scripted_cli(&[wrong_arguments], &[0]);
        let error = client
            .completion_model("sonnet")
            .completion(request())
            .await
            .err()
            .unwrap()
            .to_string();
        assert!(
            error.contains(
                "arguments for weather that do not match the registered tool schema at /properties/city/type"
            ),
            "{error}"
        );
        assert_eq!(runs(&client), MAX_ATTEMPTS);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn failures_the_model_cannot_correct_are_not_retried() {
        let too_long = json!({
            "type":"result", "subtype":"success", "is_error":true, "result":"Prompt is too long"
        })
        .to_string();
        for code in [0, 1] {
            let (_dir, client) = scripted_cli(std::slice::from_ref(&too_long), &[code]);
            let error = client
                .completion_model("sonnet")
                .completion(request())
                .await
                .err()
                .unwrap()
                .to_string();
            assert!(error.contains("Prompt is too long"), "{error}");
            assert_eq!(runs(&client), 1);
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn cli_receives_history_and_stream_returns_rig_tool_calls() {
        use futures::StreamExt;
        use rig::streaming::StreamedAssistantContent;
        let output =
            String::from_utf8(tool_result("weather", "call_2", json!({"city":"Berlin"}))).unwrap();
        let (_dir, client) = fake_cli(&format!(
            "printf '%s\\n' \"$@\" > \"$0.args\"\ncat > \"$0.stdin\"\nprintf '%s' '{output}'"
        ));
        let model = client.completion_model("sonnet");
        let request = model
            .completion_request("and tomorrow?")
            .messages(vec![
                Message::Assistant {
                    id: None,
                    content: OneOrMany::one(AssistantContent::tool_call(
                        "call_1",
                        "weather",
                        json!({"city":"Berlin"}),
                    )),
                },
                Message::tool_result("call_1", "Sunny"),
            ])
            .tools(request().tools)
            .build();
        let expected = serde_json::to_value(&request).unwrap();
        let mut stream = model.stream(request).await.unwrap();
        let mut tool_calls = 0;
        while let Some(event) = stream.next().await {
            if matches!(event.unwrap(), StreamedAssistantContent::ToolCall { .. }) {
                tool_calls += 1;
            }
        }
        assert_eq!(tool_calls, 1);
        let input: Value = serde_json::from_slice(
            &std::fs::read(format!("{}.stdin", client.executable.display())).unwrap(),
        )
        .unwrap();
        assert_eq!(input, expected);
        assert_eq!(stream.response.unwrap().usage.unwrap().total_tokens, 20);
    }

    const PIXEL_PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNkYAAAAAYAAjCB0C8AAAAASUVORK5CYII=";

    #[cfg(unix)]
    #[tokio::test]
    async fn images_follow_the_request_that_names_them_and_the_last_result_event_answers() {
        use rig::message::ImageMediaType;
        let result =
            String::from_utf8(tool_result("weather", "call_2", json!({"city":"Berlin"}))).unwrap();
        let events = format!(
            "{{\"type\":\"system\",\"subtype\":\"init\"}}\n{{\"type\":\"assistant\",\"message\":{{\"content\":[]}}}}\n{result}\n"
        );
        let (_dir, client) = fake_cli(&format!(
            "printf '%s\\n' \"$@\" > \"$0.args\"\ncat > \"$0.stdin\"\nprintf '%s' '{events}'"
        ));
        let model = client.completion_model("sonnet");
        let link = "https://example.com/street.jpg?X-Amz-Signature=abc";
        let prompt = Message::User {
            content: OneOrMany::many(vec![
                UserContent::text("And these photos?"),
                UserContent::image_base64(PIXEL_PNG, None, None),
                UserContent::image_url(link, None, None),
            ])
            .unwrap(),
        };
        let screenshot = UserContent::tool_result(
            "call_1",
            OneOrMany::many(vec![
                ToolResultContent::text("Sunny"),
                ToolResultContent::image_base64(PIXEL_PNG, Some(ImageMediaType::PNG), None),
            ])
            .unwrap(),
        );
        let request = model
            .completion_request(prompt)
            .messages(vec![
                Message::Assistant {
                    id: None,
                    content: OneOrMany::one(AssistantContent::tool_call(
                        "call_1",
                        "weather",
                        json!({"city":"Berlin"}),
                    )),
                },
                Message::User {
                    content: OneOrMany::one(screenshot),
                },
            ])
            .tools(request().tools)
            .build();

        let response = model.completion(request).await.unwrap();
        assert!(
            response
                .choice
                .iter()
                .any(|content| matches!(content, AssistantContent::ToolCall(_)))
        );

        let args =
            std::fs::read_to_string(format!("{}.args", client.executable.display())).unwrap();
        let args: Vec<&str> = args.lines().collect();
        let value = |flag: &str| {
            args.windows(2)
                .find(|pair| pair[0] == flag)
                .map(|pair| pair[1])
        };
        assert_eq!(value("--input-format"), Some("stream-json"));
        assert_eq!(value("--output-format"), Some("stream-json"));
        assert!(args.contains(&"--verbose"));
        assert!(value("--system-prompt").unwrap().contains(IMAGES_PROMPT));

        let stdin =
            std::fs::read_to_string(format!("{}.stdin", client.executable.display())).unwrap();
        assert_eq!(stdin.lines().count(), 1);
        let message: Value = serde_json::from_str(&stdin).unwrap();
        assert_eq!(message["type"], "user");
        let content = message["message"]["content"].as_array().unwrap();
        let conversation = content[0]["text"].as_str().unwrap();
        for number in 1..=3 {
            assert!(conversation.contains(&image_note(number)), "{conversation}");
        }
        assert!(!conversation.contains(PIXEL_PNG) && !conversation.contains("street.jpg"));
        let base64 = |media_type: &str| json!({"type":"image","source":{"type":"base64","media_type":media_type,"data":PIXEL_PNG}});
        assert_eq!(
            content[1..],
            [
                json!({"type":"text","text":"Image 1:"}),
                base64("image/png"),
                json!({"type":"text","text":"Image 2:"}),
                base64("image/png"),
                json!({"type":"text","text":"Image 3:"}),
                json!({"type":"image","source":{"type":"url","url":link}}),
            ]
        );
    }

    #[test]
    fn a_text_call_stays_the_request_json_and_unreadable_images_never_reach_the_cli() {
        use rig::message::{AudioMediaType, ImageMediaType};
        let text = CliInput::of(&request()).unwrap();
        assert_eq!(text.images, 0);
        assert_eq!(text.stdin, serde_json::to_vec(&request()).unwrap());

        let refusal = |part: UserContent| {
            let mut call = request();
            call.chat_history = OneOrMany::one(Message::User {
                content: OneOrMany::many(vec![UserContent::text("look"), part]).unwrap(),
            });
            validate_request(&call)
                .and_then(|()| CliInput::of(&call).map(|_| ()))
                .expect_err("the image is refused")
                .to_string()
        };
        assert!(
            refusal(UserContent::image_base64(
                PIXEL_PNG,
                Some(ImageMediaType::HEIC),
                None
            ))
            .contains("not image/heic")
        );
        assert!(
            refusal(UserContent::image_url(
                "http://127.0.0.1:9/photo.png",
                None,
                None
            ))
            .contains("local or private link")
        );
        assert!(
            refusal(UserContent::image_base64("AAAA", None, None)).contains("cannot tell the type")
        );
        assert!(
            refusal(UserContent::audio("AAAA", Some(AudioMediaType::MP3)))
                .contains("audio, video, document attachments")
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn availability_probe_does_not_generate_or_expose_auth_details() {
        let (_dir, client) = fake_cli(
            "[ \"$1\" = auth ] && [ \"$2\" = status ] || exit 2\nprintf '{\"loggedIn\":true,\"email\":\"private@example.test\"}'",
        );
        let provider = ModelProvider {
            provider_name: "custom:claude-code".into(),
            model_id: Some("sonnet".into()),
            version: None,
            api_surface: None,
            params: Some(std::collections::HashMap::from([(
                "executable".into(),
                json!(client.executable),
            )])),
        };
        check_available(&provider).await.unwrap();
        let loaded = ClaudeCodeModel::from_provider(&provider).await.unwrap();
        assert_eq!(loaded.default_model().await.as_deref(), Some("sonnet"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn availability_requires_affirmative_authentication_json() {
        for output in [r#"{"loggedIn":false}"#, "", "{}", "not-json"] {
            let (_dir, client) = fake_cli(&format!(
                "if [ \"$1\" = auth ] && [ \"$2\" = status ]; then printf '%s' '{output}'; else touch \"$0.completion\"; fi"
            ));
            let provider = ModelProvider {
                provider_name: "custom:claude-code".into(),
                model_id: None,
                version: None,
                api_surface: None,
                params: Some(std::collections::HashMap::from([(
                    "executable".into(),
                    json!(client.executable),
                )])),
            };
            assert!(check_available(&provider).await.is_err());
            assert!(
                super::super::external::build(&provider, true)
                    .await
                    .is_err()
            );
            assert!(!client.executable.with_extension("completion").exists());
        }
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
                request().tools.remove(0)
            }
            async fn call(&self, args: Self::Args) -> std::result::Result<String, Self::Error> {
                assert_eq!(args.city, "Berlin");
                self.0.fetch_add(1, Ordering::SeqCst);
                Ok("HOST_WEATHER_RESULT_SUNNY".to_owned())
            }
        }
        let first = String::from_utf8(tool_result(
            "weather",
            "weather_1",
            json!({"city":"Berlin"}),
        ))
        .unwrap();
        let second = json!({"subtype":"success", "structured_output":{"text":"It is sunny in Berlin.","tool_calls":[]}}).to_string();
        let selected_model = "selected-custom-claude-model";
        for model_in_params in [false, true] {
            let (_dir, client) = fake_cli(&format!(
                r#"if [ "$1" = auth ] && [ "$2" = status ]; then
  printf '%s' '{{"loggedIn":true}}'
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
printf '%s\n' "$input" >> "$0.turns"
case "$input" in
  *HOST_WEATHER_RESULT_SUNNY*) printf '%s' '{second}' ;;
  *) printf '%s' '{first}' ;;
esac"#
            ));
            let mut params = std::collections::HashMap::from([
                ("executable".into(), json!(client.executable)),
                ("timeout_seconds".into(), json!(5)),
            ]);
            if model_in_params {
                params.insert("model_id".into(), json!(selected_model));
            }
            let provider = ModelProvider {
                provider_name: "custom:claude-code".into(),
                model_id: (!model_in_params).then(|| selected_model.to_owned()),
                version: None,
                api_surface: None,
                params: Some(params),
            };
            let loaded = super::super::external::build(&provider, true)
                .await
                .unwrap();
            let model_id = loaded.default_model().await.unwrap();
            assert_eq!(model_id, selected_model);
            let constructor = loaded.provider().await.unwrap();
            let count = Arc::new(AtomicUsize::new(0));
            let agent = constructor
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
            let models =
                std::fs::read_to_string(client.executable.with_extension("models")).unwrap();
            assert_eq!(models.lines().collect::<Vec<_>>(), [selected_model; 2]);
            let turns = std::fs::read_to_string(client.executable.with_extension("turns")).unwrap();
            let turns: Vec<Value> = turns
                .lines()
                .map(|line| serde_json::from_str(line).unwrap())
                .collect();
            assert_eq!(turns.len(), 2);
            let replayed = &turns[1]["chat_history"];
            assert!(replayed.to_string().contains("weather_1"));
            assert!(replayed.to_string().contains("HOST_WEATHER_RESULT_SUNNY"));
        }
    }
}
