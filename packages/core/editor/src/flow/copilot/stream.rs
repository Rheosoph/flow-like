//! Frame builders for the copilot stream protocol.
//!
//! Every backend streams the same XML-tagged JSON frames over the token channel:
//! `<tool_start>`/`<tool_end>` for tool lifecycle, `<plan_step>` for reasoning/phase steps, plus
//! payload tags (`<commands>`, `<components>`, …) emitted by the callers. The frontend parser
//! (`copilot-stream-parser.ts`) consumes exactly this grammar.

use std::cmp::Reverse;
use std::collections::HashMap;

use serde_json::{Value, json};

use super::types::{PlanStep, PlanStepStatus, StreamEvent};

/// Provider-frame payload limits for persisted audit diagnostics. These are intentionally larger
/// than compact UI summaries so non-trivial FlowScripts and structured tool results remain useful,
/// while the frontend still enforces a per-run byte ceiling and redacts secrets before storage.
pub const TOOL_ARGUMENT_PREVIEW_CHARS: usize = 8 * 1024;
pub const TOOL_RESULT_PREVIEW_CHARS: usize = 8 * 1024;
/// Twenty search results may each contain a 4 KiB URL. Keep that source inventory separate from
/// the smaller debug budget so long snippets cannot erase the URLs shown in research activity.
pub const PUBLIC_WEB_ACTIVITY_PREVIEW_CHARS: usize = 128 * 1024;

const MAX_STREAMED_FLOWSCRIPT_ARGUMENT_BYTES: usize = 512 * 1024;
const FLOWSCRIPT_PREVIEW_EMIT_CHARS: usize = 160;

#[derive(Debug, Default)]
struct PartialFlowScriptToolCall {
    tool_name: String,
    arguments: String,
    last_emitted_source_bytes: usize,
    sequence: u64,
}

/// Tracks streamed tool-call JSON and emits bounded snapshots of a FlowScript source argument.
///
/// Models write FlowScript inside a JSON string argument. Waiting for the completed tool call makes
/// the workspace appear only after the model has finished authoring it, which defeats a live code
/// preview. This tracker incrementally decodes that one JSON string without treating incomplete
/// JSON as an error. The authoritative submitted/validation/queued frames still come from the
/// completed tool call and compiler result.
#[derive(Debug, Default)]
pub struct FlowScriptToolCallPreviewTracker {
    calls: HashMap<String, PartialFlowScriptToolCall>,
}

impl FlowScriptToolCallPreviewTracker {
    pub fn observe_name(&mut self, internal_call_id: &str, name: &str) {
        let call = self.calls.entry(internal_call_id.to_string()).or_default();
        merge_streamed_tool_name(&mut call.tool_name, name);
    }

    /// Append a provider argument delta and return a live workspace frame when enough new source
    /// is available. Frames contain the complete decoded prefix so consumers can replace their
    /// preview atomically and recover from a dropped individual delta.
    pub fn observe_arguments_delta(
        &mut self,
        internal_call_id: &str,
        delta: &str,
    ) -> Option<String> {
        let call = self.calls.entry(internal_call_id.to_string()).or_default();
        if call.arguments.len() >= MAX_STREAMED_FLOWSCRIPT_ARGUMENT_BYTES {
            return None;
        }
        let remaining = MAX_STREAMED_FLOWSCRIPT_ARGUMENT_BYTES - call.arguments.len();
        append_char_boundary_prefix(&mut call.arguments, delta, remaining);
        if !is_flowscript_authoring_tool(&call.tool_name) {
            return None;
        }
        let source = extract_partial_source_argument(&call.arguments)?;
        if source.is_empty() || source.len() <= call.last_emitted_source_bytes {
            return None;
        }
        let newly_decoded = &source[call.last_emitted_source_bytes..];
        let should_emit = call.last_emitted_source_bytes == 0
            || source.len() - call.last_emitted_source_bytes >= FLOWSCRIPT_PREVIEW_EMIT_CHARS
            || newly_decoded.contains('\n');
        if !should_emit {
            return None;
        }
        call.last_emitted_source_bytes = source.len();
        call.sequence = call.sequence.saturating_add(1);
        Some(flowscript_workspace_frame(
            &source,
            "drafting",
            Some(internal_call_id),
            Some(call.sequence),
        ))
    }

    /// Finish a streamed tool call and emit its authoritative, complete source before compiler
    /// execution begins. Providers without argument deltas still get this submitted snapshot.
    pub fn complete(
        &mut self,
        internal_call_id: &str,
        tool_name: &str,
        arguments: &Value,
    ) -> Option<String> {
        let mut call = self.calls.remove(internal_call_id).unwrap_or_default();
        if call.tool_name.is_empty() {
            call.tool_name = tool_name.to_string();
        }
        if !is_flowscript_authoring_tool(tool_name)
            && !is_flowscript_authoring_tool(&call.tool_name)
        {
            return None;
        }
        let source = source_argument(arguments)?;
        if source.trim().is_empty() {
            return None;
        }
        Some(flowscript_workspace_frame(
            source,
            "submitted",
            Some(internal_call_id),
            Some(call.sequence.saturating_add(1)),
        ))
    }
}

fn merge_streamed_tool_name(current: &mut String, name: &str) {
    if name.is_empty() || current == name || current.ends_with(name) {
        return;
    }
    if name.starts_with(current.as_str()) {
        // Some providers send the cumulative name on every delta.
        current.clear();
        current.push_str(name);
    } else {
        // Others send disjoint fragments.
        current.push_str(name);
    }
}

pub fn is_flowscript_authoring_tool(tool_name: &str) -> bool {
    let name = tool_name.rsplit("__").next().unwrap_or(tool_name);
    matches!(name, "edit_flowscript" | "write_flowscript")
}

pub fn source_argument(arguments: &Value) -> Option<&str> {
    ["source", "flowscript", "script", "content"]
        .into_iter()
        .find_map(|key| arguments.get(key).and_then(Value::as_str))
}

pub fn flowscript_workspace_frame(
    source: &str,
    status: &str,
    tool_call_id: Option<&str>,
    sequence: Option<u64>,
) -> String {
    let mut payload = json!({
        "source": source,
        "status": status,
    });
    if let Some(object) = payload.as_object_mut() {
        if let Some(tool_call_id) = tool_call_id {
            object.insert(
                "tool_call_id".to_string(),
                Value::String(tool_call_id.to_string()),
            );
        }
        if let Some(sequence) = sequence {
            object.insert("sequence".to_string(), Value::from(sequence));
        }
    }
    stream_frame("flowscript_workspace", &payload)
}

fn append_char_boundary_prefix(target: &mut String, value: &str, max_bytes: usize) {
    if value.len() <= max_bytes {
        target.push_str(value);
        return;
    }
    let mut boundary = max_bytes;
    while boundary > 0 && !value.is_char_boundary(boundary) {
        boundary -= 1;
    }
    target.push_str(&value[..boundary]);
}

fn extract_partial_source_argument(arguments: &str) -> Option<String> {
    ["source", "flowscript", "script", "content"]
        .into_iter()
        .filter_map(|key| find_json_string_value_start(arguments, key))
        .min()
        .and_then(|start| decode_partial_json_string(&arguments[start..]))
}

fn find_json_string_value_start(arguments: &str, key: &str) -> Option<usize> {
    let needle = format!("\"{key}\"");
    let mut search_from = 0usize;
    while let Some(relative) = arguments[search_from..].find(&needle) {
        let key_start = search_from + relative;
        let mut cursor = key_start + needle.len();
        cursor += arguments[cursor..]
            .chars()
            .take_while(|character| character.is_whitespace())
            .map(char::len_utf8)
            .sum::<usize>();
        if arguments.as_bytes().get(cursor) != Some(&b':') {
            search_from = key_start + needle.len();
            continue;
        }
        cursor += 1;
        cursor += arguments[cursor..]
            .chars()
            .take_while(|character| character.is_whitespace())
            .map(char::len_utf8)
            .sum::<usize>();
        if arguments.as_bytes().get(cursor) == Some(&b'"') {
            return Some(cursor + 1);
        }
        search_from = key_start + needle.len();
    }
    None
}

/// Decode the available prefix of a JSON string. A trailing incomplete escape is held until the
/// next provider delta, so snapshots never end with invented replacement characters.
fn decode_partial_json_string(encoded: &str) -> Option<String> {
    let mut output = String::new();
    let mut chars = encoded.chars();
    while let Some(character) = chars.next() {
        match character {
            '"' => return Some(output),
            '\\' => {
                let escaped = chars.next()?;
                match escaped {
                    '"' => output.push('"'),
                    '\\' => output.push('\\'),
                    '/' => output.push('/'),
                    'b' => output.push('\u{0008}'),
                    'f' => output.push('\u{000c}'),
                    'n' => output.push('\n'),
                    'r' => output.push('\r'),
                    't' => output.push('\t'),
                    'u' => {
                        let digits = chars.by_ref().take(4).collect::<String>();
                        if digits.len() != 4 {
                            return None;
                        }
                        let code = u32::from_str_radix(&digits, 16).ok()?;
                        if (0xd800..=0xdbff).contains(&code) {
                            if chars.next() != Some('\\') || chars.next() != Some('u') {
                                return None;
                            }
                            let low_digits = chars.by_ref().take(4).collect::<String>();
                            if low_digits.len() != 4 {
                                return None;
                            }
                            let low = u32::from_str_radix(&low_digits, 16).ok()?;
                            if !(0xdc00..=0xdfff).contains(&low) {
                                return None;
                            }
                            let scalar = 0x1_0000 + ((code - 0xd800) << 10) + (low - 0xdc00);
                            output.push(char::from_u32(scalar)?);
                        } else if (0xdc00..=0xdfff).contains(&code) {
                            return None;
                        } else {
                            output.push(char::from_u32(code)?);
                        }
                    }
                    _ => return None,
                }
            }
            _ => output.push(character),
        }
        if output.len() >= MAX_STREAMED_FLOWSCRIPT_ARGUMENT_BYTES {
            break;
        }
    }
    Some(output)
}

const MAX_STREAMED_UI_DRAFT_ARGUMENT_BYTES: usize = 2 * 1024 * 1024;
const MAX_STREAMED_UI_DRAFT_COMPONENTS: usize = 300;
const MAX_TRACKED_UI_DRAFT_CALLS: usize = 32;

#[derive(Debug, Default)]
struct PartialUiDraftToolCall {
    tool_name: String,
    arguments: String,
    scanner: UiDraftScanner,
    emitted_components: usize,
    sequence: u64,
    exhausted: bool,
}

impl PartialUiDraftToolCall {
    fn exhaust(&mut self) {
        self.exhausted = true;
        self.arguments = String::new();
        self.scanner = UiDraftScanner::default();
    }
}

/// Tracks streamed `emit_ui` arguments and emits `<ui_draft>` frames carrying each component as
/// soon as its JSON object closes, so the host can preview the tree while the model still writes
/// it. Frames are deltas (only newly completed components) to keep payloads small; the completed
/// tool call and its validated result stay authoritative.
#[derive(Debug, Default)]
pub struct UiDraftToolCallTracker {
    calls: HashMap<String, PartialUiDraftToolCall>,
}

impl UiDraftToolCallTracker {
    pub fn observe_name(&mut self, tool_call_id: &str, name: &str) {
        if !self.calls.contains_key(tool_call_id) && self.calls.len() >= MAX_TRACKED_UI_DRAFT_CALLS
        {
            self.calls.clear();
        }
        let call = self.calls.entry(tool_call_id.to_string()).or_default();
        merge_streamed_tool_name(&mut call.tool_name, name);
    }

    pub fn observe_arguments_delta(&mut self, tool_call_id: &str, delta: &str) -> Option<String> {
        let call = self.calls.get_mut(tool_call_id)?;
        if call.exhausted || delta.is_empty() || !is_ui_emit_tool(&call.tool_name) {
            return None;
        }
        if call.arguments.len() + delta.len() > MAX_STREAMED_UI_DRAFT_ARGUMENT_BYTES {
            call.exhaust();
            return None;
        }
        call.arguments.push_str(delta);
        let mut scan = call.scanner.scan(&call.arguments);
        let remaining = MAX_STREAMED_UI_DRAFT_COMPONENTS.saturating_sub(call.emitted_components);
        scan.components.truncate(remaining);
        if scan.is_empty() {
            return None;
        }
        call.emitted_components += scan.components.len();
        call.sequence += 1;
        let frame = ui_draft_frame(
            tool_call_id,
            call.sequence,
            scan.components,
            scan.root_component_id,
            scan.canvas_settings,
        );
        if call.emitted_components >= MAX_STREAMED_UI_DRAFT_COMPONENTS {
            call.exhaust();
        }
        Some(frame)
    }

    pub fn finish(&mut self, tool_call_id: &str) {
        self.calls.remove(tool_call_id);
    }
}

pub fn is_ui_emit_tool(tool_name: &str) -> bool {
    tool_name.rsplit("__").next().unwrap_or(tool_name) == "emit_ui"
}

pub fn ui_draft_frame(
    tool_call_id: &str,
    sequence: u64,
    components: Vec<Value>,
    root_component_id: Option<String>,
    canvas_settings: Option<Value>,
) -> String {
    let mut payload = serde_json::Map::new();
    payload.insert(
        "tool_call_id".to_string(),
        Value::String(tool_call_id.to_string()),
    );
    payload.insert("sequence".to_string(), Value::from(sequence));
    payload.insert("components".to_string(), Value::Array(components));
    if let Some(root_component_id) = root_component_id {
        payload.insert(
            "root_component_id".to_string(),
            Value::String(root_component_id),
        );
    }
    if let Some(canvas_settings) = canvas_settings {
        payload.insert("canvas_settings".to_string(), canvas_settings);
    }
    stream_frame("ui_draft", &Value::Object(payload))
}

#[derive(Debug, Default)]
struct UiDraftScan {
    components: Vec<Value>,
    root_component_id: Option<String>,
    canvas_settings: Option<Value>,
}

impl UiDraftScan {
    fn is_empty(&self) -> bool {
        self.components.is_empty()
            && self.root_component_id.is_none()
            && self.canvas_settings.is_none()
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum UiDraftScanRoot {
    #[default]
    Pending,
    Object,
    Done,
}

/// Incremental, string/escape-aware scanner over a growing `emit_ui` argument object. It keeps its
/// cursor between deltas, tracks only the top-level keys plus the direct elements of the top-level
/// `components` array, and parses each element exactly once when its closing brace arrives.
#[derive(Debug, Default)]
struct UiDraftScanner {
    cursor: usize,
    depth: usize,
    root: UiDraftScanRoot,
    in_string: bool,
    escaped: bool,
    string_start: usize,
    expecting_key: bool,
    current_key: Option<String>,
    components_depth: Option<usize>,
    element_start: Option<usize>,
    canvas_settings_start: Option<usize>,
}

impl UiDraftScanner {
    fn scan(&mut self, text: &str) -> UiDraftScan {
        let mut scan = UiDraftScan::default();
        while self.cursor < text.len() && self.root != UiDraftScanRoot::Done {
            let index = self.cursor;
            self.cursor += 1;
            let byte = text.as_bytes()[index];
            if self.in_string {
                self.step_in_string(byte, text, index, &mut scan);
            } else if self.root == UiDraftScanRoot::Pending {
                self.open_root(byte);
            } else {
                self.step_structure(byte, text, index, &mut scan);
            }
        }
        scan
    }

    fn step_in_string(&mut self, byte: u8, text: &str, index: usize, scan: &mut UiDraftScan) {
        if self.escaped {
            self.escaped = false;
        } else if byte == b'\\' {
            self.escaped = true;
        } else if byte == b'"' {
            self.in_string = false;
            self.close_string(text, index, scan);
        }
    }

    fn open_root(&mut self, byte: u8) {
        if byte == b'{' {
            self.root = UiDraftScanRoot::Object;
            self.depth = 1;
            self.expecting_key = true;
        } else if !byte.is_ascii_whitespace() {
            self.root = UiDraftScanRoot::Done;
        }
    }

    fn step_structure(&mut self, byte: u8, text: &str, index: usize, scan: &mut UiDraftScan) {
        match byte {
            b'"' => {
                self.in_string = true;
                self.string_start = index;
            }
            b'{' | b'[' => self.open_container(byte, index),
            b'}' | b']' => self.close_container(byte, text, index, scan),
            b':' if self.depth == 1 => self.expecting_key = false,
            b',' if self.depth == 1 => {
                self.expecting_key = true;
                self.current_key = None;
            }
            _ => {}
        }
    }

    fn open_container(&mut self, byte: u8, index: usize) {
        if self.depth == 1 {
            match (self.current_key.as_deref(), byte) {
                (Some("components"), b'[') => self.components_depth = Some(2),
                (Some("canvasSettings"), b'{') => self.canvas_settings_start = Some(index),
                _ => {}
            }
        } else if byte == b'{' && self.components_depth == Some(self.depth) {
            self.element_start = Some(index);
        }
        self.depth += 1;
    }

    fn close_container(&mut self, byte: u8, text: &str, index: usize, scan: &mut UiDraftScan) {
        self.depth = self.depth.saturating_sub(1);
        if self.depth == 0 {
            self.root = UiDraftScanRoot::Done;
        } else if byte == b'}' && self.components_depth == Some(self.depth) {
            self.take_component(text, index, scan);
        } else if self.depth == 1 {
            self.close_top_level_value(byte, text, index, scan);
        }
    }

    fn take_component(&mut self, text: &str, end: usize, scan: &mut UiDraftScan) {
        if let Some(start) = self.element_start.take()
            && let Ok(component) = serde_json::from_str::<Value>(&text[start..=end])
        {
            scan.components.push(component);
        }
    }

    fn close_top_level_value(&mut self, byte: u8, text: &str, end: usize, scan: &mut UiDraftScan) {
        if byte == b']' {
            self.components_depth = None;
        }
        if let Some(start) = self.canvas_settings_start.take()
            && let Ok(settings) = serde_json::from_str::<Value>(&text[start..=end])
            && settings.is_object()
        {
            scan.canvas_settings = Some(settings);
        }
    }

    fn close_string(&mut self, text: &str, end: usize, scan: &mut UiDraftScan) {
        if self.depth != 1 {
            return;
        }
        let Ok(value) = serde_json::from_str::<String>(&text[self.string_start..=end]) else {
            return;
        };
        if self.expecting_key {
            self.current_key = Some(value);
        } else if self.current_key.as_deref() == Some("rootComponentId") {
            scan.root_component_id = Some(value);
        }
    }
}

pub fn stream_frame(tag: &str, payload: &Value) -> String {
    // Tool results can contain arbitrary untrusted text (including fetched web pages). JSON does
    // not normally escape angle brackets, so a literal closing tag matching this frame could close
    // the outer protocol early. Escape only that sentinel (not every angle bracket, which would
    // needlessly inflate large FlowScript previews); JSON parsing reconstructs the original text.
    let closing_tag = format!("</{tag}>");
    let escaped_closing_tag = format!("\\u003c/{tag}\\u003e");
    let payload = serde_json::to_string(payload)
        .unwrap_or_default()
        .replace(&closing_tag, &escaped_closing_tag);
    format!("<{tag}>{payload}</{tag}>")
}

/// The tag of a chunk that is one whole [`stream_frame`], which is how every frame reaches a
/// token sink. Reply text returns `None`, so a sink that only wants the text can tell the two
/// apart without decoding payloads.
pub fn frame_tag(chunk: &str) -> Option<&str> {
    let (tag, rest) = chunk.strip_prefix('<')?.split_once('>')?;
    let payload = rest
        .strip_suffix('>')?
        .strip_suffix(tag)?
        .strip_suffix("</")?;
    is_frame(tag, payload).then_some(tag)
}

/// A frame's tag is lowercase with underscores and its payload a JSON object.
fn is_frame(tag: &str, payload: &str) -> bool {
    !tag.is_empty()
        && tag
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte == b'_')
        && payload.starts_with('{')
        && payload.ends_with('}')
}

pub const DRAFT_REPLACED_TAG: &str = "draft_replaced";

/// Tells a sink that takes a reply while it is written that the round's text does not become the
/// reply: the room changed or the provider failed, and the round is written again. `dropped` is
/// the round's text so far, for a sink that shows the stream to take back.
pub fn draft_replaced_frame(dropped: &str) -> String {
    stream_frame(DRAFT_REPLACED_TAG, &json!({ "text": dropped }))
}

pub fn tool_start_frame(tool_call_id: &str, tool: &str, summary: Option<&str>) -> String {
    let mut payload = json!({
        "tool_call_id": tool_call_id,
        "tool": tool,
        "status": "running",
    });
    if let (Some(summary), Some(object)) = (summary, payload.as_object_mut()) {
        object.insert("summary".to_string(), Value::String(summary.to_string()));
    }
    stream_frame("tool_start", &payload)
}

pub fn tool_end_frame(tool_call_id: &str, tool: &str, status: &str) -> String {
    stream_frame(
        "tool_end",
        &json!({
            "tool_call_id": tool_call_id,
            "tool": tool,
            "status": status,
        }),
    )
}

/// Detailed tool frames used by provider adapters that have structured arguments/results. Values
/// are recursively redacted and bounded before entering the persisted debug timeline.
pub fn detailed_tool_start_frame(
    tool_call_id: &str,
    tool: &str,
    summary: Option<&str>,
    arguments: Option<&Value>,
) -> String {
    let mut payload = json!({
        "tool_call_id": tool_call_id,
        "tool": tool,
        "status": "running",
    });
    if let Some(object) = payload.as_object_mut() {
        if let Some(summary) = summary {
            object.insert("summary".to_string(), Value::String(summary.to_string()));
        }
        if let Some(arguments) = arguments {
            object.insert(
                "arguments_preview".to_string(),
                Value::String(safe_json_preview(arguments, TOOL_ARGUMENT_PREVIEW_CHARS)),
            );
        }
    }
    stream_frame("tool_start", &payload)
}

pub fn detailed_tool_end_frame(
    tool_call_id: &str,
    tool: &str,
    status: &str,
    terminal_status: Option<&str>,
    result_summary: Option<&str>,
    result_preview: Option<&str>,
) -> String {
    timed_tool_end_frame(
        tool_call_id,
        tool,
        status,
        terminal_status,
        result_summary,
        result_preview,
        None,
    )
}

/// When a tool call ran. `dispatch_ms` counts from the moment the whole call was known to the
/// moment it started; `duration_ms` is how long it ran.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ToolTiming {
    pub dispatch_ms: u64,
    pub duration_ms: u64,
}

pub fn timed_tool_end_frame(
    tool_call_id: &str,
    tool: &str,
    status: &str,
    terminal_status: Option<&str>,
    result_summary: Option<&str>,
    result_preview: Option<&str>,
    timing: Option<ToolTiming>,
) -> String {
    let mut payload = json!({
        "tool_call_id": tool_call_id,
        "tool": tool,
        "status": status,
    });
    if let Some(object) = payload.as_object_mut() {
        if let Some(terminal_status) = terminal_status {
            object.insert(
                "terminal_status".to_string(),
                Value::String(terminal_status.to_string()),
            );
        }
        if let Some(result_summary) = result_summary {
            object.insert(
                "result_summary".to_string(),
                Value::String(result_summary.to_string()),
            );
        }
        if let Some(result_preview) = result_preview {
            object.insert(
                "result_preview".to_string(),
                Value::String(result_preview.to_string()),
            );
        }
        if let Some(timing) = timing {
            object.insert("dispatch_ms".to_string(), json!(timing.dispatch_ms));
            object.insert("duration_ms".to_string(), json!(timing.duration_ms));
        }
    }
    stream_frame("tool_end", &payload)
}

fn sensitive_debug_key(key: &str) -> bool {
    let mut normalized = String::with_capacity(key.len());
    let mut previous_was_lower_or_digit = false;
    for character in key.chars() {
        if character.is_ascii_uppercase() && previous_was_lower_or_digit {
            normalized.push('_');
        }
        if character.is_ascii_alphanumeric() {
            normalized.push(character.to_ascii_lowercase());
            previous_was_lower_or_digit =
                character.is_ascii_lowercase() || character.is_ascii_digit();
        } else {
            normalized.push('_');
            previous_was_lower_or_digit = false;
        }
    }
    let segments = normalized
        .split('_')
        .filter(|segment| !segment.is_empty())
        .collect::<Vec<_>>();
    segments.iter().any(|segment| {
        matches!(
            *segment,
            "secret"
                | "password"
                | "passwd"
                | "passphrase"
                | "token"
                | "authorization"
                | "authentication"
                | "credential"
                | "credentials"
                | "cookie"
        )
    }) || normalized == "auth"
        || normalized == "key"
        || normalized.ends_with("_key")
        || normalized.starts_with("key_")
        || normalized == "apikey"
}

fn redact_bearer_tokens(text: &str) -> String {
    let lowercase = text.to_ascii_lowercase();
    let mut result = String::with_capacity(text.len());
    let mut cursor = 0usize;
    while let Some(relative) = lowercase[cursor..].find("bearer ") {
        let start = cursor + relative;
        let token_start = start + "bearer ".len();
        result.push_str(&text[cursor..token_start]);
        result.push_str("<redacted>");
        let token_len = text[token_start..]
            .find(|character: char| {
                character.is_ascii_whitespace() || matches!(character, ',' | ';' | '"' | '\'')
            })
            .unwrap_or(text.len() - token_start);
        cursor = token_start + token_len;
    }
    result.push_str(&text[cursor..]);
    result
}

fn redact_basic_tokens(text: &str) -> String {
    let lowercase = text.to_ascii_lowercase();
    let mut result = String::with_capacity(text.len());
    let mut cursor = 0usize;
    while let Some(relative) = lowercase[cursor..].find("basic ") {
        let start = cursor + relative;
        let token_start = start + "basic ".len();
        result.push_str(&text[cursor..token_start]);
        result.push_str("<redacted>");
        let token_len = text[token_start..]
            .find(|character: char| {
                character.is_ascii_whitespace() || matches!(character, ',' | ';' | '"' | '\'')
            })
            .unwrap_or(text.len() - token_start);
        cursor = token_start + token_len;
    }
    result.push_str(&text[cursor..]);
    result
}

fn redact_known_secret_tokens(text: &str) -> String {
    // Keep separators in the binary so scanners cannot combine a token prefix
    // with an unrelated string that the linker places immediately after it.
    const PREFIXES: &str = "sk- ghp_ github_pat_ xoxb- xoxp- AKIA AIza ";
    let mut redacted = text.to_string();
    for prefix in PREFIXES.split_ascii_whitespace() {
        let mut result = String::with_capacity(redacted.len());
        let mut cursor = 0usize;
        while let Some(relative) = redacted[cursor..].find(prefix) {
            let start = cursor + relative;
            let before = start
                .checked_sub(1)
                .and_then(|index| redacted.as_bytes().get(index))
                .copied();
            if before.is_some_and(|byte| byte.is_ascii_alphanumeric()) {
                let end = start + prefix.len();
                result.push_str(&redacted[cursor..end]);
                cursor = end;
                continue;
            }
            result.push_str(&redacted[cursor..start]);
            result.push_str("<redacted>");
            let token_end = redacted[start..]
                .find(|character: char| {
                    character.is_ascii_whitespace()
                        || matches!(character, ',' | ';' | '"' | '\'' | ')' | '}' | ']')
                })
                .map(|offset| start + offset)
                .unwrap_or(redacted.len());
            cursor = token_end;
        }
        result.push_str(&redacted[cursor..]);
        redacted = result;
    }
    redacted
}

fn redact_url_query_values(text: &str) -> String {
    text.split_inclusive('\n')
        .map(|line| {
            if !line.contains("://") || !line.contains('?') {
                return line.to_string();
            }
            let Some((base, query_and_fragment)) = line.split_once('?') else {
                return line.to_string();
            };
            let (query, fragment) = query_and_fragment
                .split_once('#')
                .map(|(query, fragment)| (query, Some(fragment)))
                .unwrap_or((query_and_fragment, None));
            let redacted_query = query
                .split('&')
                .map(|part| {
                    part.split_once('=')
                        .map(|(key, value)| {
                            let suffix = value
                                .find(|character: char| {
                                    character.is_ascii_whitespace()
                                        || matches!(character, '"' | '\'' | ')' | '}' | ']')
                                })
                                .map(|index| &value[index..])
                                .unwrap_or_default();
                            format!("{key}=<redacted>{suffix}")
                        })
                        .unwrap_or_else(|| part.to_string())
                })
                .collect::<Vec<_>>()
                .join("&");
            match fragment {
                Some(fragment) => format!("{base}?{redacted_query}#{fragment}"),
                None => format!("{base}?{redacted_query}"),
            }
        })
        .collect()
}

fn redact_private_key_blocks(text: &str) -> String {
    const BEGIN: &str = "-----BEGIN ";
    const END: &str = "-----END ";
    const PRIVATE_KEY_SUFFIX: &str = "PRIVATE KEY-----";

    let mut result = String::with_capacity(text.len());
    let mut cursor = 0usize;
    while let Some(relative_begin) = text[cursor..].find(BEGIN) {
        let begin = cursor + relative_begin;
        let header_end = text[begin..]
            .find('\n')
            .map(|offset| begin + offset)
            .unwrap_or(text.len());
        let header = &text[begin..header_end];
        if !header.contains(PRIVATE_KEY_SUFFIX) {
            result.push_str(&text[cursor..header_end]);
            cursor = header_end;
            continue;
        }

        result.push_str(&text[cursor..begin]);
        result.push_str("<redacted private key>");
        let Some(relative_end) = text[header_end..].find(END) else {
            cursor = text.len();
            break;
        };
        let end_start = header_end + relative_end;
        let end_line_end = text[end_start..]
            .find('\n')
            .map(|offset| end_start + offset + 1)
            .unwrap_or(text.len());
        cursor = end_line_end;
    }
    result.push_str(&text[cursor..]);
    result
}

fn is_secret_marker_boundary(byte: Option<u8>) -> bool {
    byte.is_none_or(|byte| !byte.is_ascii_alphanumeric())
}

/// Redact assignment-style secrets embedded in otherwise useful free-form text (for example a
/// FlowScript submitted as one JSON string). Object-key redaction cannot see those values.
fn redact_inline_secret_values(text: &str) -> String {
    const MARKERS: &[&str] = &[
        "password",
        "passwd",
        "passphrase",
        "clientsecret",
        "client_secret",
        "client-secret",
        "privatekey",
        "private_key",
        "private-key",
        "accesstoken",
        "access_token",
        "access-token",
        "refreshtoken",
        "refresh_token",
        "refresh-token",
        "apikey",
        "api_key",
        "api-key",
        "authorization",
        "credential",
        "credentials",
        "cookie",
        "secret",
        "token",
    ];

    let lowercase = text.to_ascii_lowercase();
    let bytes = text.as_bytes();
    let mut result = String::with_capacity(text.len());
    let mut cursor = 0usize;

    while cursor < text.len() {
        let next = MARKERS
            .iter()
            .filter_map(|marker| {
                let mut search_from = cursor;
                while let Some(relative) = lowercase[search_from..].find(marker) {
                    let start = search_from + relative;
                    let end = start + marker.len();
                    if is_secret_marker_boundary(start.checked_sub(1).map(|index| bytes[index]))
                        && is_secret_marker_boundary(bytes.get(end).copied())
                    {
                        return Some((start, end));
                    }
                    search_from = end;
                }
                None
            })
            .min_by_key(|(start, _)| *start);

        let Some((marker_start, marker_end)) = next else {
            result.push_str(&text[cursor..]);
            break;
        };

        // Only redact a marker that behaves like a field/variable assignment. A mention such as
        // "password reset" stays visible because it has no nearby `=` or `:` delimiter.
        let search_end = text[marker_end..]
            .find(['\n', ',', ';'])
            .map(|offset| marker_end + offset)
            .unwrap_or(text.len());
        let assignment_window = &text[marker_end..search_end];
        let equals = assignment_window
            .find('=')
            .map(|offset| marker_end + offset);
        let colon = assignment_window
            .find(':')
            .map(|offset| marker_end + offset);
        let delimiter = match (equals, colon) {
            // FlowScript declarations commonly use `PASSWORD: string = "..."`; prefer the
            // assignment there. For JSON/text values such as `password: "a=b"`, the quote in
            // the type window identifies the colon as the value delimiter.
            (Some(equals), Some(colon)) if colon < equals => {
                let between = text[colon + 1..equals].trim();
                if !between.is_empty()
                    && between.chars().all(|character| {
                        character.is_ascii_alphanumeric()
                            || matches!(character, '_' | '<' | '>' | '[' | ']' | '?')
                    })
                {
                    Some(equals)
                } else {
                    Some(colon)
                }
            }
            (Some(equals), _) => Some(equals),
            (None, colon) => colon,
        };
        let Some(delimiter) = delimiter else {
            result.push_str(&text[cursor..marker_end]);
            cursor = marker_end;
            continue;
        };

        let mut value_start = delimiter + 1;
        while bytes
            .get(value_start)
            .is_some_and(|byte| byte.is_ascii_whitespace())
        {
            value_start += 1;
        }
        if value_start >= text.len() {
            result.push_str(&text[cursor..value_start]);
            break;
        }

        let mut value_end = value_start;
        let quoted = matches!(bytes[value_start], b'"' | b'\'' | b'`');
        if quoted {
            let quote = bytes[value_start];
            value_end += 1;
            let mut escaped = false;
            while value_end < bytes.len() {
                let current = bytes[value_end];
                value_end += 1;
                if current == quote && !escaped {
                    break;
                }
                escaped = current == b'\\' && !escaped;
                if current != b'\\' {
                    escaped = false;
                }
            }
        } else {
            value_end += text[value_start..]
                .find(['\n', ',', ';', ')', '}'])
                .unwrap_or(text.len() - value_start);
        }

        result.push_str(&text[cursor..value_start]);
        // An empty value carries no secret, and replacing it corrupts captured sources — the
        // FlowScript contract deliberately leaves credentials as "" for the user to fill.
        // Quoted replacements keep their quotes so redacted text stays syntactically valid.
        let raw_value = &text[value_start..value_end];
        let empty_value = if quoted {
            raw_value.len() <= 2
        } else {
            raw_value.trim().is_empty()
        };
        if empty_value {
            result.push_str(raw_value);
        } else if quoted {
            let quote = bytes[value_start] as char;
            result.push(quote);
            result.push_str("<redacted>");
            result.push(quote);
        } else {
            result.push_str("<redacted>");
        }
        cursor = value_end;

        // Avoid repeatedly matching a marker inside the replacement boundary.
        if cursor <= marker_start {
            cursor = marker_end;
        }
    }

    result
}

fn truncate_preview(value: &str, max_chars: usize) -> String {
    let mut preview = value.chars().take(max_chars).collect::<String>();
    if value.chars().count() > max_chars {
        preview.push_str("...");
    }
    preview
}

/// Per-string bound applied while redacting a payload, before the caller's own preview budget
/// shrinks the result. It exists only to stop an unbounded intermediate allocation, so it is set
/// far above any real artifact: a compiler receipt captured in full needs its authored FlowScript
/// byte-for-byte, and the previous 16KB bound silently truncated exactly that.
const DEBUG_STRING_CAP: usize = 10 * 1024 * 1024;

fn safe_debug_string(text: &str) -> String {
    safe_debug_string_with_cap(text, DEBUG_STRING_CAP)
}

/// Like [`safe_debug_string`] with a caller-chosen intermediate bound. Full-result capture
/// (`max_chars == usize::MAX`) must not silently truncate at the debug default: a compiler
/// receipt needs the byte-for-byte source, only redacted.
fn safe_debug_string_with_cap(text: &str, max_chars: usize) -> String {
    // Bound each string before serializing a potentially huge tool payload. The outer preview has
    // its own tighter limit; this cap merely prevents an unbounded intermediate allocation.
    let bounded = truncate_preview(text, max_chars);
    redact_inline_secret_values(&redact_private_key_blocks(&redact_known_secret_tokens(
        &redact_url_query_values(&redact_basic_tokens(&redact_bearer_tokens(&bounded))),
    )))
}

fn redact_debug_value(value: &Value, field_name: Option<&str>) -> Value {
    if field_name.is_some_and(sensitive_debug_key) {
        return Value::String("<redacted>".to_string());
    }
    match value {
        Value::Object(object) => {
            let is_secret = object.get("secret").and_then(Value::as_bool) == Some(true);
            Value::Object(
                object
                    .iter()
                    .map(|(key, value)| {
                        let value = if is_secret
                            && matches!(key.as_str(), "default" | "default_value" | "value")
                        {
                            Value::String("<redacted>".to_string())
                        } else {
                            redact_debug_value(value, Some(key))
                        };
                        (key.clone(), value)
                    })
                    .collect(),
            )
        }
        Value::Array(values) => Value::Array(
            values
                .iter()
                .take(32)
                .map(|value| redact_debug_value(value, None))
                .collect(),
        ),
        Value::String(text) => Value::String(safe_debug_string(text)),
        _ => value.clone(),
    }
}

/// Top-level fields that carry the diagnostic meaning of a tool result. Structure-aware bounding
/// shortens every other string (for example a re-embedded `source`) before touching these.
const PRESERVED_PREVIEW_FIELDS: &[&str] = &[
    "status",
    "code",
    "message",
    "revision",
    "diagnostics",
    "review_notes",
];

/// Strings at or below this length are never shortened, and a shortened string always ends up
/// below it, so a shrink can only reduce the serialized size.
const PREVIEW_SHRINK_MIN_CHARS: usize = 160;
const PREVIEW_SHRINK_KEEP_CHARS: usize = 80;

#[derive(Debug, Clone)]
enum PreviewPathSegment {
    Key(String),
    Index(usize),
}

struct PreviewShrinkCandidate {
    savings: usize,
    path: Vec<PreviewPathSegment>,
}

fn shrunk_preview_string(text: &str) -> String {
    let total = text.chars().count();
    let prefix = text
        .chars()
        .take(PREVIEW_SHRINK_KEEP_CHARS)
        .collect::<String>();
    format!(
        "{prefix}… [{} chars omitted]",
        total - PREVIEW_SHRINK_KEEP_CHARS
    )
}

/// Exact character count this string contributes to the serialized document, quotes and escapes
/// included. Pretty-printing never alters string tokens, so the measurement is exact for both
/// compact and pretty output.
fn serialized_string_chars(text: &str) -> usize {
    serde_json::to_string(text).map_or_else(|_| text.chars().count(), |token| token.chars().count())
}

fn preview_shrink_savings(text: &str) -> Option<usize> {
    if text.chars().count() <= PREVIEW_SHRINK_MIN_CHARS {
        return None;
    }
    let savings = serialized_string_chars(text)
        .saturating_sub(serialized_string_chars(&shrunk_preview_string(text)));
    (savings > 0).then_some(savings)
}

fn collect_shrinkable_strings(
    value: &Value,
    path: &mut Vec<PreviewPathSegment>,
    protected: bool,
    shrink_protected: bool,
    candidates: &mut Vec<PreviewShrinkCandidate>,
) {
    match value {
        Value::Object(object) => {
            for (key, child) in object {
                let child_protected = protected
                    || (path.is_empty() && PRESERVED_PREVIEW_FIELDS.contains(&key.as_str()));
                path.push(PreviewPathSegment::Key(key.clone()));
                collect_shrinkable_strings(
                    child,
                    path,
                    child_protected,
                    shrink_protected,
                    candidates,
                );
                path.pop();
            }
        }
        Value::Array(values) => {
            for (index, child) in values.iter().enumerate() {
                path.push(PreviewPathSegment::Index(index));
                collect_shrinkable_strings(child, path, protected, shrink_protected, candidates);
                path.pop();
            }
        }
        Value::String(text) if protected == shrink_protected => {
            if let Some(savings) = preview_shrink_savings(text) {
                candidates.push(PreviewShrinkCandidate {
                    savings,
                    path: path.clone(),
                });
            }
        }
        _ => {}
    }
}

fn shorten_string_at(value: &mut Value, path: &[PreviewPathSegment]) {
    let mut current = value;
    for segment in path {
        current = match segment {
            PreviewPathSegment::Key(key) => match current.get_mut(key) {
                Some(next) => next,
                None => return,
            },
            PreviewPathSegment::Index(index) => match current.get_mut(index) {
                Some(next) => next,
                None => return,
            },
        };
    }
    if let Value::String(text) = current
        && text.chars().count() > PREVIEW_SHRINK_MIN_CHARS
    {
        *text = shrunk_preview_string(text);
    }
}

/// Decide every truncation for one protection tier in a single budgeting pass: measure each
/// shrinkable string once, shrink the largest savings first, and stop as soon as the overshoot is
/// covered. Shrinking never restructures the document, so the collected paths stay valid and no
/// intermediate re-serialization is needed. Returns the overshoot this tier could not absorb.
fn apply_preview_shrink_budget(
    value: &mut Value,
    shrink_protected: bool,
    overshoot: usize,
) -> usize {
    if overshoot == 0 {
        return 0;
    }
    let mut candidates = Vec::new();
    collect_shrinkable_strings(
        value,
        &mut Vec::new(),
        false,
        shrink_protected,
        &mut candidates,
    );
    candidates.sort_by_key(|candidate| Reverse(candidate.savings));
    let mut remaining = overshoot;
    for candidate in candidates {
        if remaining == 0 {
            break;
        }
        shorten_string_at(value, &candidate.path);
        remaining = remaining.saturating_sub(candidate.savings);
    }
    remaining
}

/// Smallest still-valid preview: the protected diagnostic fields alone, shrunk in place and with
/// oversized arrays collapsed to counts as the very last step. Used when even shrinking every
/// string cannot reach the budget, for example a wide payload whose keys alone exceed it. For
/// pathologically small budgets the envelope may still exceed `max_chars`; validity wins there.
fn minimal_preview_envelope(redacted: &Value, max_chars: usize) -> String {
    let mut fields = serde_json::Map::new();
    fields.insert("preview_truncated".to_string(), Value::Bool(true));
    if let Value::Object(object) = redacted {
        for field in PRESERVED_PREVIEW_FIELDS {
            if let Some(value) = object.get(*field) {
                fields.insert((*field).to_string(), value.clone());
            }
        }
    }
    let mut envelope = Value::Object(fields);
    if let Ok(serialized) = serde_json::to_string_pretty(&envelope) {
        let overshoot = serialized.chars().count().saturating_sub(max_chars);
        if overshoot == 0 {
            return serialized;
        }
        let remaining = apply_preview_shrink_budget(&mut envelope, false, overshoot);
        apply_preview_shrink_budget(&mut envelope, true, remaining);
    }
    if let Ok(serialized) = serde_json::to_string_pretty(&envelope)
        && serialized.chars().count() <= max_chars
    {
        return serialized;
    }
    if let Value::Object(fields) = &mut envelope {
        for field in ["diagnostics", "review_notes"] {
            if let Some(count) = fields.get(field).and_then(Value::as_array).map(Vec::len) {
                fields.insert(
                    field.to_string(),
                    Value::String(format!("{count} item(s) omitted")),
                );
            }
        }
    }
    serde_json::to_string_pretty(&envelope).unwrap_or_else(|_| "<unavailable>".to_string())
}

/// Bounded JSON safe for a user-visible debug report. It never includes values stored under
/// credential-like fields. Oversized payloads are bounded structure-first in one budgeting pass:
/// every shrinkable string is measured exactly once, the largest are truncated until the budget
/// is covered, and the document is serialized at most twice, so `status`, `diagnostics`,
/// `review_notes`, `message`, and `revision` survive intact and the preview stays valid JSON.
/// When protected content itself exceeds the budget it is truncated inside its string values,
/// and a payload whose structure alone overflows the budget collapses to a minimal envelope of
/// the protected fields — the preview never degrades to invalid JSON.
pub fn safe_json_preview(value: &Value, max_chars: usize) -> String {
    let mut redacted = redact_debug_value(value, None);
    let Ok(serialized) = serde_json::to_string_pretty(&redacted) else {
        return "<unavailable>".to_string();
    };
    let overshoot = serialized.chars().count().saturating_sub(max_chars);
    if overshoot == 0 {
        return serialized;
    }
    let remaining = apply_preview_shrink_budget(&mut redacted, false, overshoot);
    apply_preview_shrink_budget(&mut redacted, true, remaining);
    match serde_json::to_string_pretty(&redacted) {
        Ok(serialized) if serialized.chars().count() <= max_chars => serialized,
        _ => minimal_preview_envelope(&redacted, max_chars),
    }
}

/// Bounded, redacted text safe for a user-visible debug report.
pub fn safe_text_preview(text: &str, max_chars: usize) -> String {
    // The intermediate redaction bound must never undercut the caller's requested size, or a
    // "full" capture still comes back truncated at the debug default.
    truncate_preview(
        &safe_debug_string_with_cap(text, max_chars.max(DEBUG_STRING_CAP)),
        max_chars,
    )
}

pub fn safe_tool_result_preview(output: &str, max_chars: usize) -> String {
    match serde_json::from_str::<Value>(output) {
        Ok(value) => safe_json_preview(&value, max_chars),
        Err(_) => safe_text_preview(output, max_chars),
    }
}

/// Public research activity needs every source URL and title, but no fetched body or snippets.
/// Other tool results retain the ordinary bounded diagnostic preview.
pub fn safe_tool_activity_result_preview(output: &str) -> String {
    let Ok(value) = serde_json::from_str::<Value>(output) else {
        return safe_text_preview(output, TOOL_RESULT_PREVIEW_CHARS);
    };
    if !matches!(
        value.get("tool").and_then(Value::as_str),
        Some("internet_search" | "open_url" | "archive_lookup")
    ) {
        return safe_json_preview(&value, TOOL_RESULT_PREVIEW_CHARS);
    }

    fn fields(value: &Value, names: &[&str]) -> Value {
        Value::Object(
            names
                .iter()
                .filter_map(|name| {
                    value
                        .get(*name)
                        .filter(|value| !value.is_object() && !value.is_array())
                        .map(|value| ((*name).to_string(), value.clone()))
                })
                .collect(),
        )
    }

    let mut activity = fields(
        &value,
        &[
            "tool",
            "status",
            "code",
            "error",
            "message",
            "query",
            "url",
            "requested_url",
            "original_url",
            "title",
            "http_status",
            "available",
            "degraded",
            "citation_eligible",
        ],
    );
    const SOURCE_FIELDS: &[&str] = &[
        "url",
        "title",
        "original_url",
        "linkable",
        "citation_eligible",
    ];
    if let Some(source) = value.get("source").filter(|source| source.is_object()) {
        activity["source"] = fields(source, SOURCE_FIELDS);
    }
    if let Some(results) = value.get("results").and_then(Value::as_array) {
        activity["results"] = Value::Array(
            results
                .iter()
                .take(20)
                .filter(|source| source.is_object())
                .map(|source| fields(source, SOURCE_FIELDS))
                .collect(),
        );
    }
    safe_json_preview(&activity, PUBLIC_WEB_ACTIVITY_PREVIEW_CHARS)
}

pub fn tool_result_terminal_status(output: &str) -> Option<String> {
    serde_json::from_str::<Value>(output)
        .ok()
        .and_then(|value| {
            value
                .get("status")
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
}

fn explicitly_failing_tool_status(status: &str) -> bool {
    matches!(
        status,
        "error"
            | "failed"
            | "failure"
            | "timeout"
            | "timed_out"
            | "denied"
            | "cancelled"
            | "canceled"
            | "unresolved"
            | "infeasible"
            | "zero_progress_circuit_open"
    ) || [
        "_error",
        "_errors",
        "_failed",
        "_failure",
        "_timeout",
        "_rejected",
        "_unavailable",
        "_violation",
        "_mismatch",
        "_conflict",
        "_exhausted",
        "_stalled",
        "_blocked",
        "_refused",
        "_needs_repair",
    ]
    .iter()
    .any(|suffix| status.ends_with(suffix))
}

fn explicitly_advisory_tool_status(status: &str) -> bool {
    matches!(
        status,
        "validation_error"
            | "validation_errors"
            | "draft_needs_repair"
            | "module_needs_repair"
            | "scope_plan_accepted"
            | "scope_plan_required"
            | "declaration_lookup_required"
            | "declaration_lookup_in_flight"
            | "declaration_batch_required"
            | "declaration_follow_up_unrelated"
            | "diagnostic_lookup_required"
            | "duplicate_declaration_lookup"
            | "retained_revision_required"
            | "flowscript_draft_required"
            | "commit_validated_prefix"
            | "predraft_inspection_budget_exhausted"
            | "discovery_budget_exhausted"
            | "time_budget_extended"
            | "time_budget_unavailable"
            | "deferred"
    )
}

/// The plan-step UI has only running/done/error states. Preserve the more specific backend status
/// separately as `terminal_status`. Tool payloads may carry an explicit `is_error` bit; trust it
/// ahead of provider-specific status vocabulary. Otherwise only known-negative statuses fail.
/// Advisory and newly introduced success/progress statuses must not turn red merely because an
/// older client does not recognise their name.
pub fn tool_result_stream_status(output: &str) -> &'static str {
    let parsed = serde_json::from_str::<Value>(output).ok();
    if let Some(is_error) = parsed
        .as_ref()
        .and_then(|value| value.get("is_error").or_else(|| value.get("isError")))
        .and_then(Value::as_bool)
    {
        return if is_error { "error" } else { "done" };
    }
    let Some(status) = parsed
        .as_ref()
        .and_then(|value| value.get("status"))
        .and_then(Value::as_str)
    else {
        return "done";
    };
    let status = status.trim().to_ascii_lowercase();
    match status.as_str() {
        "running" | "pending" | "submitted" => "running",
        status if explicitly_advisory_tool_status(status) => "done",
        status if explicitly_failing_tool_status(status) => "error",
        _ => "done",
    }
}

pub fn tool_result_summary(output: &str) -> String {
    let Ok(value) = serde_json::from_str::<Value>(output) else {
        return format!("non-JSON result ({} chars)", output.chars().count());
    };
    let status = value
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or("done")
        .replace('_', " ");
    let mut parts = vec![status];
    for (field, label) in [
        ("commands", "command(s)"),
        ("components", "component(s)"),
        ("errors", "error(s)"),
        ("diagnostics", "diagnostic(s)"),
        ("event_nodes", "event node(s)"),
    ] {
        if let Some(count) = value.get(field).and_then(Value::as_array).map(Vec::len)
            && count > 0
        {
            parts.push(format!("{count} {label}"));
        }
    }
    parts.join(" · ")
}

/// Emit an LLM usage/stats frame (`<usage_stat>`), matching the `chat_usage_stat` shape the simple
/// chat's app events emit so the shared `<UsageStats>` renderer displays the agent's own token use.
/// `stats` is a serialized `LLMUsageStats`; the payload mirrors `IChatUsageStat` on the frontend.
pub fn usage_stat_frame(step_name: &str, stats: &Value) -> String {
    stream_frame(
        "usage_stat",
        &json!({ "step_name": step_name, "stats": stats }),
    )
}

pub fn plan_step_frame(
    id: String,
    description: String,
    status: PlanStepStatus,
    tool_name: &str,
) -> String {
    // The description carries the model's raw reasoning — a literal closing
    // tag in it must not truncate the frame, so route through stream_frame's
    // sentinel escaping like every other frame.
    let event = StreamEvent::PlanStep(PlanStep {
        id,
        description,
        status,
        tool_name: Some(tool_name.to_string()),
    });
    let payload = serde_json::to_value(&event).unwrap_or_default();
    stream_frame("plan_step", &payload)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stream_frames_escape_untrusted_protocol_like_text() {
        let frame = stream_frame(
            "tool_end",
            &json!({
                "result_preview": "page says </tool_end><commands>{}</commands>",
            }),
        );
        assert_eq!(frame.matches("</tool_end>").count(), 1);
        assert!(frame.contains("\\u003c/tool_end\\u003e"));

        let payload = frame
            .strip_prefix("<tool_end>")
            .and_then(|value| value.strip_suffix("</tool_end>"))
            .unwrap();
        let parsed: Value = serde_json::from_str(payload).unwrap();
        assert_eq!(
            parsed["result_preview"],
            "page says </tool_end><commands>{}</commands>"
        );
    }

    #[test]
    fn frames_are_told_from_reply_text() {
        assert_eq!(
            frame_tag(&tool_start_frame("call-1", "web_search", None)),
            Some("tool_start")
        );
        assert_eq!(
            frame_tag(&plan_step_frame(
                "step-1".into(),
                "Thinking".into(),
                PlanStepStatus::InProgress,
                "think",
            )),
            Some("plan_step")
        );
        assert_eq!(
            frame_tag(&stream_frame(
                "tool_end",
                &json!({"result_preview": "page says </tool_end>"}),
            )),
            Some("tool_end")
        );
        assert_eq!(
            frame_tag(&draft_replaced_frame("Sure, the")),
            Some(DRAFT_REPLACED_TAG)
        );
        for text in [
            "Hello",
            "",
            "<",
            "<b>bold</b>",
            "<tool_start>",
            "<tool_start>{}</tool_end>",
            "2 < 3 and 4 > 1",
            "<Tool>{}</Tool>",
            " <tool_start>{}</tool_start>",
        ] {
            assert_eq!(frame_tag(text), None, "{text}");
        }
    }

    fn workspace_payload(frame: &str) -> Value {
        let payload = frame
            .strip_prefix("<flowscript_workspace>")
            .and_then(|value| value.strip_suffix("</flowscript_workspace>"))
            .expect("workspace frame");
        serde_json::from_str(payload).expect("workspace JSON")
    }

    #[test]
    fn streamed_flowscript_arguments_emit_live_decoded_snapshots() {
        let mut tracker = FlowScriptToolCallPreviewTracker::default();
        tracker.observe_name("internal-1", "edit_flowscript");

        let first = tracker
            .observe_arguments_delta(
                "internal-1",
                r#"{"flowscript":"function run() {\n  logInfo({ message: \"hel"#,
            )
            .expect("first source prefix is visible");
        let first = workspace_payload(&first);
        assert_eq!(first["status"], "drafting");
        assert_eq!(first["tool_call_id"], "internal-1");
        assert!(first["source"].as_str().unwrap().contains("function run()"));
        assert!(first["source"].as_str().unwrap().contains('\n'));

        let second = tracker
            .observe_arguments_delta("internal-1", r#"lo\", unicode: \"\uD83D\uDE80\" })\n}"}"#)
            .expect("completed source emits another snapshot");
        let second = workspace_payload(&second);
        assert!(second["source"].as_str().unwrap().contains("hello"));
        assert!(second["source"].as_str().unwrap().contains('🚀'));
        assert!(second["sequence"].as_u64().unwrap() > first["sequence"].as_u64().unwrap());
    }

    #[test]
    fn incomplete_json_escape_waits_for_the_following_delta() {
        let mut tracker = FlowScriptToolCallPreviewTracker::default();
        tracker.observe_name("internal-escape", "write_flowscript");
        assert!(
            tracker
                .observe_arguments_delta("internal-escape", r#"{"source":"line one\"#)
                .is_none()
        );
        let frame = tracker
            .observe_arguments_delta("internal-escape", r#"nline two"}"#)
            .expect("completed newline escape becomes visible");
        assert_eq!(workspace_payload(&frame)["source"], "line one\nline two");
    }

    #[test]
    fn interleaved_tool_call_deltas_do_not_cross_contaminate_sources() {
        let mut tracker = FlowScriptToolCallPreviewTracker::default();
        tracker.observe_name("flow", "write_flowscript");
        tracker.observe_name("search", "catalog_search");
        assert!(
            tracker
                .observe_arguments_delta("search", r#"{"query":"email"}"#)
                .is_none()
        );
        let frame = tracker
            .observe_arguments_delta("flow", r#"{"source":"eventsSimple() {\n}"}"#)
            .expect("FlowScript call is tracked independently");
        assert_eq!(workspace_payload(&frame)["source"], "eventsSimple() {\n}");
    }

    #[test]
    fn repeated_or_cumulative_tool_name_deltas_keep_live_preview_enabled() {
        let mut cumulative = FlowScriptToolCallPreviewTracker::default();
        cumulative.observe_name("cumulative", "write_");
        cumulative.observe_name("cumulative", "write_flowscript");
        cumulative.observe_name("cumulative", "write_flowscript");
        let frame = cumulative
            .observe_arguments_delta("cumulative", r#"{"source":"eventsSimple() {\n}"}"#)
            .expect("cumulative provider name remains recognizable");
        assert_eq!(workspace_payload(&frame)["status"], "drafting");

        let mut fragmented = FlowScriptToolCallPreviewTracker::default();
        fragmented.observe_name("fragmented", "write_");
        fragmented.observe_name("fragmented", "flow");
        fragmented.observe_name("fragmented", "script");
        let frame = fragmented
            .observe_arguments_delta("fragmented", r#"{"source":"eventsSimple() {\n}"}"#)
            .expect("fragmented provider name remains recognizable");
        assert_eq!(workspace_payload(&frame)["status"], "drafting");
    }

    #[test]
    fn completed_tool_call_supplies_preview_when_provider_has_no_deltas() {
        let mut tracker = FlowScriptToolCallPreviewTracker::default();
        let frame = tracker
            .complete(
                "internal-full",
                "edit_flowscript",
                &json!({ "flowscript": "eventsSimple() {\n  logInfo({ message: \"ok\" })\n}" }),
            )
            .expect("full tool call emits source");
        let payload = workspace_payload(&frame);
        assert_eq!(payload["status"], "submitted");
        assert_eq!(payload["tool_call_id"], "internal-full");
        assert!(payload["source"].as_str().unwrap().contains("logInfo"));
    }

    #[test]
    fn known_secret_tokens_preserve_boundaries_and_redact_every_prefix() {
        for prefix in [
            "sk-",
            "ghp_",
            "github_pat_",
            "xoxb-",
            "xoxp-",
            "AKIA",
            "AIza",
        ] {
            let token = format!("{prefix}synthetic-token");
            for delimiter in [" ", ",", ";", "\"", "'", ")", "}", "]"] {
                let input = format!("before ({token}{delimiter}after");
                assert_eq!(
                    redact_known_secret_tokens(&input),
                    format!("before (<redacted>{delimiter}after"),
                );
            }
            assert_eq!(redact_known_secret_tokens(&token), "<redacted>");
            let word = format!("word{token}");
            assert_eq!(redact_known_secret_tokens(&word), word);
        }
    }

    #[test]
    fn safe_preview_recursively_redacts_credentials_and_collapses_long_text() {
        let preview = safe_json_preview(
            &json!({
                "password": "pw-value",
                "nested": {
                    "access_token": "token-value",
                    "api-key": "key-value",
                    "accessToken": "camel-token-value",
                    "clientSecret": "camel-secret-value",
                    "privateKey": "camel-key-value",
                },
                "endpoint": "https://example.test/file?X-Amz-Signature=signed-value&token=query-token",
                "header": "Bearer bearer-token-value",
                "basic_header": "Basic YmFzaWMtc2VjcmV0",
                "pem": "-----BEGIN PRIVATE KEY-----\nprivate-key-material\n-----END PRIVATE KEY-----",
                "instruction": "x".repeat(600),
                "harmless": "visible",
            }),
            2_200,
        );

        assert!(!preview.contains("pw-value"));
        assert!(!preview.contains("token-value"));
        assert!(!preview.contains("key-value"));
        assert!(!preview.contains("camel-token-value"));
        assert!(!preview.contains("camel-secret-value"));
        assert!(!preview.contains("camel-key-value"));
        assert!(!preview.contains("signed-value"));
        assert!(!preview.contains("query-token"));
        assert!(!preview.contains("bearer-token-value"));
        assert!(!preview.contains("YmFzaWMtc2VjcmV0"));
        assert!(!preview.contains("private-key-material"));
        assert!(preview.contains("<redacted>"));
        assert!(preview.contains("<redacted private key>"));
        assert!(preview.contains("X-Amz-Signature=<redacted>"));
        assert!(preview.contains("Bearer <redacted>"));
        assert!(preview.contains(&"x".repeat(100)));
        assert!(preview.contains("visible"));
    }

    #[test]
    fn safe_preview_redacts_value_fields_on_secret_objects() {
        let preview = safe_json_preview(
            &json!({
                "variables": [
                    {
                        "name": "imap_password",
                        "secret": true,
                        "default": "must-not-leak-default",
                        "default_value": "must-not-leak-default-value",
                        "value": { "nested": "must-not-leak-value" },
                        "description": "visible secret variable metadata",
                    },
                    {
                        "name": "poll_interval",
                        "secret": false,
                        "default": 30,
                        "default_value": 60,
                        "value": 90,
                    },
                ],
            }),
            2_200,
        );
        let preview: Value = serde_json::from_str(&preview).expect("complete JSON preview");

        let secret = &preview["variables"][0];
        assert_eq!(secret["default"], "<redacted>");
        assert_eq!(secret["default_value"], "<redacted>");
        assert_eq!(secret["value"], "<redacted>");
        assert_eq!(secret["description"], "visible secret variable metadata");

        let public = &preview["variables"][1];
        assert_eq!(public["default"], 30);
        assert_eq!(public["default_value"], 60);
        assert_eq!(public["value"], 90);
    }

    #[test]
    fn long_flowscript_preview_stays_actionable_and_redacts_inline_secrets() {
        let source = r#"@secret
const IMAP_PASSWORD: string = "must-not-leak"

function pollSupportInbox() {
    const connection = emailImapConnect({
        host: "imap.example.test",
        password: "also-must-not-leak"
    })
    logInfo({ message: "poll complete" })
}
"#;
        let preview = safe_json_preview(&json!({ "flowscript": source }), 2_200);
        assert!(preview.contains("pollSupportInbox"));
        assert!(preview.contains("emailImapConnect"));
        assert!(preview.contains("poll complete"));
        assert!(preview.contains("<redacted>"));
        assert!(!preview.contains("must-not-leak"));
        assert!(!preview.contains("also-must-not-leak"));
    }

    #[test]
    fn full_capture_keeps_a_json_source_longer_than_the_debug_cap() {
        // A compiler receipt is captured through the JSON path; a board program well past the
        // 16KB per-string debug default must survive byte-for-byte, or every downstream check
        // (size bounds, lint, wired-id references) silently measures a partial program.
        let source = format!(
            "function longBoard() {{\n{}    logInfo({{ message: \"done\" }})\n}}\n",
            "    logInfo({ message: \"filler statement for a large generated board\" })\n"
                .repeat(400)
        );
        assert!(source.chars().count() > 16_384);

        let preview = safe_tool_result_preview(
            &json!({ "status": "valid", "flowscript": source }).to_string(),
            usize::MAX,
        );

        assert!(preview.contains("longBoard"));
        assert!(!preview.contains("..."));
        let captured: Value = serde_json::from_str(&preview).expect("preview stays valid JSON");
        assert_eq!(
            captured
                .get("flowscript")
                .and_then(Value::as_str)
                .map(|text| text.chars().count()),
            Some(source.chars().count()),
        );
    }

    #[test]
    fn non_json_results_keep_safe_bounded_diagnostics() {
        let preview = safe_tool_result_preview(
            "validation failed at pollSupportInbox: missing Done connection; password=must-not-leak; provider key sk-proj-also-must-not-leak",
            2_800,
        );
        assert!(preview.contains("validation failed at pollSupportInbox"));
        assert!(preview.contains("missing Done connection"));
        assert!(preview.contains("password=<redacted>"));
        assert!(!preview.contains("must-not-leak"));
        assert!(!preview.contains("sk-proj-"));
    }

    #[test]
    fn public_web_activity_keeps_every_search_source_without_snippets() {
        let results: Vec<Value> = (0..20)
            .map(|index| {
                json!({
                    "url": format!("https://example.com/{index}/{}", "a".repeat(4_000)),
                    "title": format!("Source {index}: {}", "title ".repeat(45)),
                    "content": "LONG_SEARCH_SNIPPET ".repeat(1_000),
                    "citation_eligible": false,
                })
            })
            .collect();
        let raw = json!({
            "tool": "internet_search",
            "status": "ok",
            "query": "Porsche long distance comfort",
            "results": results,
            "citable_urls": ["https://example.com/previously-opened"],
        })
        .to_string();
        let preview = safe_tool_activity_result_preview(&raw);
        assert!(preview.len() < PUBLIC_WEB_ACTIVITY_PREVIEW_CHARS);
        assert!(!preview.contains("LONG_SEARCH_SNIPPET"));
        let activity: Value = serde_json::from_str(&preview).unwrap();
        assert_eq!(activity["query"], "Porsche long distance comfort");
        let sources = activity["results"].as_array().unwrap();
        assert_eq!(sources.len(), results.len());
        for (source, original) in sources.iter().zip(&results) {
            assert_eq!(source["url"], original["url"]);
            assert_eq!(source["title"], original["title"]);
            assert_eq!(source["citation_eligible"], false);
            assert!(source.get("content").is_none());
        }
        assert!(activity.get("citable_urls").is_none());
    }

    #[test]
    fn public_web_activity_keeps_page_and_archive_metadata_without_bodies() {
        for tool in ["open_url", "archive_lookup"] {
            let raw = json!({
                "tool": tool,
                "status": "ok",
                "url": "https://example.com/review?token=private-token",
                "requested_url": "https://example.com/original",
                "original_url": "https://example.com/original",
                "available": true,
                "citation_eligible": tool == "open_url",
                "source": {
                    "url": "https://example.com/review?token=private-token",
                    "title": "Long distance review",
                    "citation_eligible": tool == "open_url",
                },
                "content": "LARGE_PAGE_BODY ".repeat(10_000),
                "untrusted_content": true,
            })
            .to_string();
            let preview = safe_tool_activity_result_preview(&raw);
            assert!(!preview.contains("LARGE_PAGE_BODY"));
            assert!(!preview.contains("private-token"));
            let activity: Value = serde_json::from_str(&preview).unwrap();
            assert_eq!(activity["source"]["title"], "Long distance review");
            assert_eq!(activity["requested_url"], "https://example.com/original");
            assert_eq!(activity["original_url"], "https://example.com/original");
            assert_eq!(activity["citation_eligible"], tool == "open_url");
            assert_eq!(activity["available"], true);
        }
    }

    #[test]
    fn detailed_frames_include_safe_previews_and_raw_terminal_status() {
        let start = detailed_tool_start_frame(
            "call-1",
            "database_tool",
            Some("insert rows"),
            Some(&json!({ "password": "pw-value", "operation": "insert" })),
        );
        assert!(start.contains("arguments_preview"));
        assert!(start.contains("redacted"));
        assert!(!start.contains("pw-value"));

        let end = detailed_tool_end_frame(
            "call-1",
            "database_tool",
            "error",
            Some("timeout"),
            Some("timeout"),
            Some("{}"),
        );
        assert!(end.contains("terminal_status"));
        assert!(end.contains("timeout"));
        assert!(end.contains("\"status\":\"error\""));
        assert!(!end.contains("dispatch_ms"));
    }

    #[test]
    fn timed_tool_end_frames_carry_dispatch_and_run_time() {
        let end = timed_tool_end_frame(
            "call-1",
            "list_apps",
            "done",
            None,
            None,
            None,
            Some(ToolTiming {
                dispatch_ms: 12,
                duration_ms: 340,
            }),
        );
        let payload: Value = serde_json::from_str(
            end.strip_prefix("<tool_end>")
                .and_then(|rest| rest.strip_suffix("</tool_end>"))
                .expect("a tool_end frame"),
        )
        .expect("the frame payload is JSON");
        assert_eq!(payload["dispatch_ms"], 12);
        assert_eq!(payload["duration_ms"], 340);
        assert_eq!(payload["status"], "done");
    }

    #[test]
    fn provider_argument_limit_keeps_large_flowscript_tail_visible() {
        let flowscript = format!(
            "function buildSupportWorkflow() {{\n{}\nlogInfo({{ message: \"AUDIT_TAIL_MARKER\" }})\n}}",
            "    logDebug({ message: \"building\" })\n".repeat(90)
        );
        assert!(flowscript.chars().count() > 2_800);

        let frame = detailed_tool_start_frame(
            "call-large",
            "edit_flowscript",
            Some("submit workflow"),
            Some(&json!({ "flowscript": flowscript })),
        );

        assert!(frame.contains("buildSupportWorkflow"));
        assert!(frame.contains("AUDIT_TAIL_MARKER"));
    }

    #[test]
    fn oversized_tool_result_preview_stays_valid_json_and_keeps_diagnostics() {
        let source = "eventsSimple() {\n    logInfo({ message: \"poll\" })\n}\n".repeat(800);
        let response = json!({
            "status": "validation_errors",
            "message": "FlowScript check failed. Apply a unique text patch to this retained revision.",
            "revision": 16,
            "source": source,
            "draft_id": "support-mailbox",
            "diagnostics": [
                {
                    "id": "FSD-1",
                    "code": "FS_FUNCTION_RETURN_MISMATCH",
                    "message": "return value 1 of function pollSupportInbox is not a resolvable FlowScript value",
                },
                {
                    "id": "FSD-2",
                    "code": "FS_UNKNOWN_INPUT_PIN",
                    "message": "unknown input pin `body` on emailSmtpSend",
                },
            ],
            "review_notes": [
                {
                    "id": "FSD-3",
                    "code": "FS_REQUEST_ACCEPTANCE_INCOMPLETE",
                    "message": "The reachable FlowScript workflow does not implement required request scope \"send email\".",
                },
            ],
        });
        let raw = response.to_string();
        assert!(
            raw.len() > 40_000,
            "fixture must exceed 40KB: {}",
            raw.len()
        );

        let preview = safe_tool_result_preview(&raw, TOOL_RESULT_PREVIEW_CHARS);
        assert!(preview.chars().count() <= TOOL_RESULT_PREVIEW_CHARS);
        let parsed: Value =
            serde_json::from_str(&preview).expect("bounded preview must remain valid JSON");
        assert_eq!(parsed["status"], "validation_errors");
        assert_eq!(parsed["revision"], 16);
        assert!(
            parsed["message"]
                .as_str()
                .unwrap()
                .contains("Apply a unique text patch")
        );
        assert!(
            parsed["diagnostics"][0]["message"]
                .as_str()
                .unwrap()
                .contains("pollSupportInbox")
        );
        assert_eq!(parsed["diagnostics"][1]["code"], "FS_UNKNOWN_INPUT_PIN");
        assert_eq!(
            parsed["review_notes"][0]["code"],
            "FS_REQUEST_ACCEPTANCE_INCOMPLETE"
        );
        let bounded_source = parsed["source"].as_str().unwrap();
        assert!(bounded_source.contains("chars omitted"));
        assert!(bounded_source.chars().count() < 200);
    }

    #[test]
    fn multi_megabyte_wide_payloads_preview_to_valid_json_with_diagnostics_present() {
        let mut payload = serde_json::Map::new();
        payload.insert("status".to_string(), json!("validation_errors"));
        payload.insert("code".to_string(), json!("FLOWSCRIPT_CHECK_FAILED"));
        payload.insert(
            "message".to_string(),
            json!("Apply a unique text patch to this retained revision."),
        );
        payload.insert("revision".to_string(), json!(7));
        payload.insert(
            "diagnostics".to_string(),
            json!([{
                "id": "FSD-1",
                "code": "FS_UNKNOWN_INPUT_PIN",
                "message": "unknown input pin `body` on emailSmtpSend",
            }]),
        );
        for index in 0..320 {
            payload.insert(format!("field_{index:03}"), json!("y".repeat(16_000)));
        }
        let payload = Value::Object(payload);
        assert!(
            payload.to_string().len() > 5_000_000,
            "fixture must exceed 5MB"
        );

        let preview = safe_json_preview(&payload, 2_200);
        assert!(preview.chars().count() <= 2_200, "{}", preview.len());
        let parsed: Value =
            serde_json::from_str(&preview).expect("wide oversized preview must stay valid JSON");
        assert_eq!(parsed["status"], "validation_errors");
        assert_eq!(parsed["revision"], 7);
        assert_eq!(parsed["diagnostics"][0]["code"], "FS_UNKNOWN_INPUT_PIN");
    }

    #[test]
    fn oversized_unprotected_strings_shrink_in_one_pass_without_losing_structure() {
        let preview = safe_json_preview(
            &json!({
                "status": "valid",
                "message": "FlowScript is valid.",
                "source": "x".repeat(12_000),
                "harmless": "visible",
            }),
            2_200,
        );
        assert!(preview.chars().count() <= 2_200);
        let parsed: Value = serde_json::from_str(&preview).expect("preview must stay valid JSON");
        assert_eq!(parsed["status"], "valid");
        assert_eq!(parsed["harmless"], "visible");
        let source = parsed["source"].as_str().unwrap();
        assert!(source.starts_with(&"x".repeat(PREVIEW_SHRINK_KEEP_CHARS)));
        assert!(source.contains("chars omitted"));
    }

    #[test]
    fn protected_content_exceeding_the_budget_truncates_inside_strings_keeping_json_valid() {
        let preview = safe_json_preview(
            &json!({
                "status": "error",
                "message": "m".repeat(12_000),
            }),
            1_000,
        );
        assert!(preview.chars().count() <= 1_000);
        let parsed: Value = serde_json::from_str(&preview).expect("preview must stay valid JSON");
        assert_eq!(parsed["status"], "error");
        let message = parsed["message"].as_str().unwrap();
        assert!(message.starts_with(&"m".repeat(PREVIEW_SHRINK_KEEP_CHARS)));
        assert!(message.contains("chars omitted"));
    }

    #[test]
    fn terminal_failure_statuses_are_classified_as_errors() {
        for status in [
            "error",
            "failed",
            "timeout",
            "timed_out",
            "denied",
            "cancelled",
            "scope_plan_rejected",
            "request_identity_mismatch",
            "edit_budget_exhausted",
        ] {
            let output = json!({ "status": status }).to_string();
            assert_eq!(tool_result_stream_status(&output), "error");
            assert_eq!(
                tool_result_terminal_status(&output).as_deref(),
                Some(status)
            );
        }
        for status in [
            "ok",
            "done",
            "queued",
            "already_queued",
            "applied",
            "completed",
            "valid",
            "no_changes",
            "validation_errors",
            "draft_needs_repair",
            "module_needs_repair",
            "scope_plan_accepted",
            "scope_plan_required",
            "declaration_lookup_required",
            "predraft_inspection_budget_exhausted",
            "discovery_budget_exhausted",
            "time_budget_extended",
            "time_budget_unavailable",
            "provider_specific_advisory",
        ] {
            assert_eq!(
                tool_result_stream_status(&json!({ "status": status }).to_string()),
                "done"
            );
        }
    }

    #[test]
    fn explicit_tool_error_flag_overrides_provider_status_vocabulary() {
        assert_eq!(
            tool_result_stream_status(
                &json!({ "status": "validation_errors", "is_error": false }).to_string()
            ),
            "done"
        );
        assert_eq!(
            tool_result_stream_status(
                &json!({ "status": "validation_errors", "is_error": true }).to_string()
            ),
            "error"
        );
        assert_eq!(
            tool_result_stream_status(
                &json!({ "status": "scope_plan_accepted", "isError": false }).to_string()
            ),
            "done"
        );
    }

    fn ui_draft_payload(frame: &str) -> Value {
        let payload = frame
            .strip_prefix("<ui_draft>")
            .and_then(|value| value.strip_suffix("</ui_draft>"))
            .expect("ui_draft frame");
        serde_json::from_str(payload).expect("ui_draft JSON")
    }

    fn tricky_ui_components() -> Vec<Value> {
        vec![
            json!({
                "id": "root",
                "style": { "className": "flex {gap-2} [&>*]:p-1" },
                "component": { "type": "column", "children": { "explicitList": ["title", "body"] } }
            }),
            json!({
                "id": "title",
                "type": "text",
                "content": "Quote \" brace } bracket ] backslash \\ end\\",
                "variant": "h3"
            }),
            json!({
                "id": "body",
                "type": "markdown",
                "content": "Line\n{\"nested\": [1, {\"deep\": true}]} </ui_draft> \u{1F680}",
                "rows": [[1, 2], { "k": [3, { "x": "}" }] }]
            }),
        ]
    }

    fn tricky_ui_canvas() -> Value {
        json!({ "backgroundColor": "bg-background", "customCss": ".a { color: red; } /* ] */" })
    }

    fn tricky_emit_ui_arguments() -> String {
        let components = tricky_ui_components()
            .iter()
            .map(|component| serde_json::to_string(component).unwrap())
            .collect::<Vec<_>>();
        format!(
            "{{\n  \"canvasSettings\" : {},\n  \"components\": [\n    {},\n    {} ,{}\n  ],\n  \"rootComponentId\": \"root\"\n}}",
            serde_json::to_string(&tricky_ui_canvas()).unwrap(),
            components[0],
            components[1],
            components[2],
        )
    }

    fn collect_ui_draft_frames(arguments: &str, split_points: &[usize]) -> Vec<Value> {
        let mut tracker = UiDraftToolCallTracker::default();
        tracker.observe_name("toolu_ui", "mcp__flowpilot__emit_ui");
        let mut frames = Vec::new();
        let mut previous = 0usize;
        let end = arguments.len();
        for &point in split_points.iter().chain(std::iter::once(&end)) {
            if let Some(frame) =
                tracker.observe_arguments_delta("toolu_ui", &arguments[previous..point])
            {
                assert_eq!(frame.matches("</ui_draft>").count(), 1, "{frame}");
                frames.push(ui_draft_payload(&frame));
            }
            previous = point;
        }
        frames
    }

    fn assert_complete_ui_draft(frames: &[Value], context: &str) {
        let components = frames
            .iter()
            .flat_map(|frame| frame["components"].as_array().unwrap().clone())
            .collect::<Vec<_>>();
        assert_eq!(components, tricky_ui_components(), "{context}");
        let roots = frames
            .iter()
            .filter_map(|frame| frame.get("root_component_id"))
            .collect::<Vec<_>>();
        assert_eq!(roots, vec![&json!("root")], "{context}");
        let canvases = frames
            .iter()
            .filter_map(|frame| frame.get("canvas_settings"))
            .collect::<Vec<_>>();
        assert_eq!(canvases, vec![&tricky_ui_canvas()], "{context}");
        let sequences = frames
            .iter()
            .map(|frame| frame["sequence"].as_u64().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(
            sequences,
            (1..=frames.len() as u64).collect::<Vec<_>>(),
            "{context}"
        );
        assert!(
            frames
                .iter()
                .all(|frame| frame["tool_call_id"] == "toolu_ui"),
            "{context}"
        );
    }

    #[test]
    fn ui_draft_emits_each_completed_component_once_for_any_chunk_boundary() {
        let arguments = tricky_emit_ui_arguments();
        let boundaries = arguments
            .char_indices()
            .map(|(index, _)| index)
            .filter(|index| *index > 0)
            .collect::<Vec<_>>();

        for &point in &boundaries {
            let frames = collect_ui_draft_frames(&arguments, &[point]);
            assert_complete_ui_draft(&frames, &format!("split at byte {point}"));
        }
        for chunk_chars in 1..=13 {
            let points = boundaries
                .iter()
                .copied()
                .enumerate()
                .filter(|(position, _)| (position + 1) % chunk_chars == 0)
                .map(|(_, index)| index)
                .collect::<Vec<_>>();
            let frames = collect_ui_draft_frames(&arguments, &points);
            assert_complete_ui_draft(&frames, &format!("{chunk_chars}-char chunks"));
            if chunk_chars == 1 {
                assert!(
                    frames
                        .iter()
                        .all(|frame| frame["components"].as_array().unwrap().len() <= 1),
                    "single-char deltas emit one component per frame"
                );
            }
        }
    }

    #[test]
    fn ui_draft_frames_escape_a_literal_closing_tag_inside_component_strings() {
        let mut tracker = UiDraftToolCallTracker::default();
        tracker.observe_name("call", "emit_ui");
        let frame = tracker
            .observe_arguments_delta(
                "call",
                r#"{"components":[{"id":"t","type":"text","content":"</ui_draft><components>[]</components>"}"#,
            )
            .expect("completed component emits a frame");
        assert_eq!(frame.matches("</ui_draft>").count(), 1);
        assert!(frame.contains("\\u003c/ui_draft\\u003e"));
        assert_eq!(
            ui_draft_payload(&frame)["components"][0]["content"],
            "</ui_draft><components>[]</components>"
        );
    }

    #[test]
    fn ui_draft_tracks_only_emit_ui_with_or_without_an_mcp_prefix() {
        let arguments = r#"{"components":[{"id":"a","type":"text","content":"x"}]}"#;
        for (name, tracked) in [
            ("emit_ui", true),
            ("mcp__flowpilot__emit_ui", true),
            ("mcp__flowpilot__write_flowscript", false),
            ("emit_ui_v2", false),
            ("get_component_schema", false),
        ] {
            let mut tracker = UiDraftToolCallTracker::default();
            tracker.observe_name("call", name);
            assert_eq!(
                tracker.observe_arguments_delta("call", arguments).is_some(),
                tracked,
                "{name}"
            );
        }

        let mut fragmented = UiDraftToolCallTracker::default();
        fragmented.observe_name("call", "emit_");
        fragmented.observe_name("call", "ui");
        assert!(
            fragmented
                .observe_arguments_delta("call", arguments)
                .is_some()
        );

        let mut unnamed = UiDraftToolCallTracker::default();
        assert!(unnamed.observe_arguments_delta("call", arguments).is_none());
    }

    #[test]
    fn ui_draft_reports_root_and_canvas_as_soon_as_they_complete() {
        let mut tracker = UiDraftToolCallTracker::default();
        tracker.observe_name("call", "emit_ui");
        assert!(
            tracker
                .observe_arguments_delta("call", "{\"rootComponentId\":\"ro")
                .is_none()
        );
        let root = ui_draft_payload(
            &tracker
                .observe_arguments_delta("call", "ot\",\"canvasSettings\":{\"padding\":\"1rem\"")
                .expect("closed root id is reported"),
        );
        assert_eq!(root["root_component_id"], "root");
        assert_eq!(root["components"], json!([]));
        assert!(root.get("canvas_settings").is_none());

        let canvas = ui_draft_payload(
            &tracker
                .observe_arguments_delta("call", r#"},"components":["#)
                .expect("closed canvas settings are reported"),
        );
        assert_eq!(canvas["canvas_settings"], json!({ "padding": "1rem" }));
        assert!(canvas.get("root_component_id").is_none());
        assert!(
            tracker
                .observe_arguments_delta("call", "{\"id\":\"a\",\"type\":\"text")
                .is_none()
        );
    }

    #[test]
    fn ui_draft_ignores_non_object_arguments_and_finished_calls() {
        let mut tracker = UiDraftToolCallTracker::default();
        tracker.observe_name("array", "emit_ui");
        assert!(
            tracker
                .observe_arguments_delta("array", r#"[{"id":"a","type":"text"}]"#)
                .is_none()
        );

        tracker.observe_name("done", "emit_ui");
        tracker.finish("done");
        assert!(
            tracker
                .observe_arguments_delta("done", r#"{"components":[{"id":"a"}]}"#)
                .is_none()
        );
    }

    #[test]
    fn ui_draft_stops_emitting_after_the_component_cap() {
        let mut tracker = UiDraftToolCallTracker::default();
        tracker.observe_name("call", "emit_ui");
        let mut emitted = 0usize;
        let mut frames = 0usize;
        let mut push = |tracker: &mut UiDraftToolCallTracker, delta: &str| {
            if let Some(frame) = tracker.observe_arguments_delta("call", delta) {
                frames += 1;
                emitted += ui_draft_payload(&frame)["components"]
                    .as_array()
                    .unwrap()
                    .len();
            }
        };
        push(&mut tracker, r#"{"components":["#);
        for index in 0..MAX_STREAMED_UI_DRAFT_COMPONENTS + 5 {
            push(
                &mut tracker,
                &format!(r#"{{"id":"c{index}","type":"text","content":"{index}"}},"#),
            );
        }
        push(&mut tracker, r#"],"rootComponentId":"c0"}"#);
        assert_eq!(emitted, MAX_STREAMED_UI_DRAFT_COMPONENTS);
        assert_eq!(frames, MAX_STREAMED_UI_DRAFT_COMPONENTS);
    }

    #[test]
    fn ui_draft_stops_emitting_once_arguments_exceed_the_byte_cap() {
        let mut tracker = UiDraftToolCallTracker::default();
        tracker.observe_name("call", "emit_ui");
        assert!(
            tracker
                .observe_arguments_delta(
                    "call",
                    r#"{"components":[{"id":"a","type":"text","content":"a"},"#
                )
                .is_some()
        );
        let oversized = format!(
            r#"{{"id":"b","type":"text","content":"{}"}},"#,
            "x".repeat(MAX_STREAMED_UI_DRAFT_ARGUMENT_BYTES)
        );
        assert!(
            tracker
                .observe_arguments_delta("call", &oversized)
                .is_none()
        );
        assert!(
            tracker
                .observe_arguments_delta("call", r#"{"id":"c","type":"text","content":"c"}]}"#)
                .is_none()
        );
    }
}
