//! The bot tools from `flow-like-bot-tools` as core sees them: which are registered, which
//! capability switches each on, and which a host links and runs ([`HostTools`]).
//!
//! Core depends on the crate with no heavy features: its schemas are the single source of every
//! tool's arguments, and a test fails when the crate gains a tool nobody registered here. The
//! heavy work (code, documents, drivers) stays behind the crate's features, which only hosts
//! enable.

use std::collections::BTreeSet;

use flow_like_bot_tools as tools;
use flow_like_types::base64::{Engine as _, engine::general_purpose::STANDARD};
use flow_like_types::bot::BotCapability;
use flow_like_types::bot_tool_trail::LastTurn;
use serde_json::{Value, json};

use super::bot_discussion::DiscussionReply;
use super::bot_notes::NotesHandle;
use super::bot_reply_files::ReplyFiles;
use super::bot_trail::ToolTrail;
use super::bot_workflows::WORKFLOW_PROPOSE_TOOL;
use super::memory_tools::MemoryHandle;
use super::platform::PLATFORM_TOOL_IMAGE_URLS_FIELD;

use super::tool_spec::{
    PlatformToolSpec, ToolApprovalSpec, ToolApprovalTiming, bot_args_approval,
    bot_connector_approval,
};

const TOOL_TIMEOUT_SECS: u64 = 180;
/// iOS interprets bot code and gives a run 300 s, and a first call also downloads and compiles
/// the interpreter.
const CODE_RUN_TIMEOUT_SECS: u64 = 360;

fn email_ask_message(args: &Value) -> String {
    let recipients = ["to", "cc"]
        .iter()
        .filter_map(|key| args.get(key).and_then(Value::as_array))
        .flatten()
        .filter_map(Value::as_str)
        .collect::<Vec<_>>()
        .join(", ");
    let subject = args
        .get("subject")
        .and_then(Value::as_str)
        .unwrap_or_default();
    format!("The bot wants to email {recipients} with the subject '{subject}'.")
}

fn person_ask_message(args: &Value) -> String {
    let text = args.get("text").and_then(Value::as_str).unwrap_or_default();
    let preview: String = text.trim().chars().take(400).collect();
    let cut = if preview.chars().count() < text.trim().chars().count() {
        "…"
    } else {
        ""
    };
    format!("The bot wants to message a person you chat with: \"{preview}{cut}\"")
}

fn secret_ask_message(args: &Value) -> String {
    let field = |key: &str| {
        args.get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
    };
    let again = if args.get("replace").and_then(Value::as_bool) == Some(true) {
        " (a new value: the stored one was rejected)"
    } else {
        ""
    };
    format!(
        "The bot asks you for the secret {}{again}: {}",
        field("name"),
        field("description")
    )
}

fn skill_call_ask_message(args: &Value) -> String {
    let field = |key: &str| {
        args.get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
    };
    format!(
        "The bot wants to run the tool {} of the skill {} with arguments {}.",
        field("tool"),
        field("skill"),
        args.get("arguments")
            .map(Value::to_string)
            .unwrap_or_default()
    )
}

fn connector_ask_message(tool: &str, args: &Value) -> String {
    let field = |key: &str| args.get(key).and_then(Value::as_str).unwrap_or("?");
    let label = field(tools::services::LABEL_FIELD);
    if tool == tools::services::CONNECTOR_CALL {
        return format!(
            "The bot wants to call the tool '{}' on your connected service '{label}'.",
            field("tool")
        );
    }
    let path = field("path").split('?').next().unwrap_or("?");
    format!(
        "The bot wants to send a {} request to '{label}': {path}",
        field("method").to_ascii_uppercase()
    )
}

fn ask_message(tool: &str, args: &Value) -> String {
    if tools::risk::is_per_action(tool, args)
        && let Some(message) = tools::risk::ask_message(args)
    {
        return message;
    }
    if let Some(message) = tools::crew::ask_message(tool, args) {
        return message;
    }
    if tools::configuration::requires_approval(tool) {
        let fields = args
            .get("changes")
            .and_then(Value::as_object)
            .map(|fields| fields.keys().cloned().collect::<Vec<_>>().join(", "))
            .unwrap_or_default();
        return format!(
            "The bot wants to change its {fields}. Review the proposed values. Approved changes take effect on the next turn."
        );
    }
    if let Some(message) = tools::calendar::ask_message(tool, args) {
        return message;
    }
    if tools::services::POLICY_TOOLS.contains(&tool) {
        return connector_ask_message(tool, args);
    }
    if tool == tools::skills::SKILL_RUN {
        return skill_call_ask_message(args);
    }
    if tool == "shell_run" {
        return shell_ask_message(args);
    }
    if tool == tools::secrets::SECRET_REQUEST {
        return secret_ask_message(args);
    }
    if tool == "email_send" {
        return email_ask_message(args);
    }
    if tool == tools::people::MESSAGE_PERSON {
        return person_ask_message(args);
    }
    if tool == tools::rooms::ROOM_INVITE {
        return tools::rooms::ask_message(args);
    }
    if tool == tools::web::WEB_REQUEST {
        return tools::web::ask_summary(args);
    }
    if let Some(message) = tools::browser::ask_message(tool, args) {
        return message;
    }
    if let Some(message) = tools::computer::ask_message(tool, args) {
        return message;
    }
    let target = ["index", "path", "name", "url"]
        .iter()
        .find_map(|key| args.get(key).and_then(Value::as_str))
        .map(|value| format!(" '{value}'"))
        .unwrap_or_default();
    format!("The bot wants to run {tool}{target}.")
}

fn shell_ask_message(args: &Value) -> String {
    let command = args.get("command").and_then(Value::as_str).unwrap_or("?");
    let line = args
        .get("args")
        .and_then(Value::as_array)
        .map(|parts| {
            parts
                .iter()
                .filter_map(Value::as_str)
                .fold(command.to_string(), |line, part| format!("{line} {part}"))
        })
        .unwrap_or_else(|| command.to_string());
    let how = match args.get("shell").and_then(Value::as_bool) {
        Some(true) => " through a shell",
        _ => "",
    };
    let place = match args.get("outside_sandbox").and_then(Value::as_bool) {
        Some(true) => "directly on this device, outside the sandbox",
        _ => "in the sandbox",
    };
    format!("The bot wants to run the command `{line}`{how} {place}.")
}

macro_rules! registered_tools {
    ($($name:literal),+ $(,)?) => {
        const REGISTERED: &[&str] = &[$($name),+];

        fn schema_fn(name: &str) -> Option<fn() -> Value> {
            match name {
                $($name => Some((|| {
                    tools::spec($name).map_or(json!({ "type": "object" }), |spec| spec.input_schema)
                }) as fn() -> Value),)+
                _ => None,
            }
        }

        fn ask_fn(name: &str) -> Option<fn(&Value) -> String> {
            match name {
                $($name => Some((|args: &Value| ask_message($name, args)) as fn(&Value) -> String),)+
                _ => None,
            }
        }
    };
}

registered_tools!(
    "bot_configuration",
    "bot_models",
    "bot_update_configuration",
    "list_bots",
    "get_bot",
    "create_bot",
    "update_bot",
    "delete_bot",
    "list_bot_devices",
    "file_list",
    "file_read",
    "file_save",
    "file_write",
    "file_link",
    "knowledge_create",
    "knowledge_add",
    "knowledge_search",
    "knowledge_list",
    "knowledge_drop",
    "file_summarize",
    "file_extract",
    "file_extract_content",
    "pdf_render",
    "excel_inspect",
    "document_create",
    "document_fill",
    "data_sources",
    "data_query",
    "code_run",
    "message_owner",
    "list_people",
    "message_person",
    "room_invite",
    "user_context_available",
    "user_context_request",
    "user_context_set_status",
    "schedule_task",
    "list_tasks",
    "cancel_task",
    "update_task",
    "find_place",
    "watch_place",
    "list_places",
    "cancel_place",
    "calendar_list",
    "calendar_create",
    "calendar_update",
    "calendar_delete",
    "calendar_free_slots",
    "calendar_wake_settings",
    "shell_run",
    "browser_open",
    "browser_snapshot",
    "browser_act",
    "browser_screenshot",
    "browser_close",
    "browser_challenge",
    "computer_screenshot",
    "computer_act",
    "computer_wait",
    "computer_windows",
    "computer_window",
    "computer_launch",
    "computer_read_text",
    "email_send",
    "email_reply",
    "image_generate",
    "barcode_read",
    "secret_list",
    "secret_request",
    "skill_load",
    "skill_propose",
    "skill_call",
    "skill_run",
    "connector_tools",
    "connector_call",
    "connector_request",
    "web_request",
);

/// Offered in group chats to every bot, without a capability: the owner approves each call.
pub(super) fn is_room_tool(name: &str) -> bool {
    name == tools::rooms::ROOM_INVITE
}

/// Offered beside a tool that takes secrets by name rather than through a capability of their own.
pub(super) fn is_secret_tool(name: &str) -> bool {
    [tools::secrets::SECRET_LIST, tools::secrets::SECRET_REQUEST].contains(&name)
}

/// Whether the offered tools include one that takes a secret by name.
pub(super) fn uses_secrets(offered: &[&str]) -> bool {
    offered
        .iter()
        .any(|name| tools::secrets::SECRET_USERS.contains(name))
}

/// Tools that need the machine's own browser, screen or keyboard; `HostTools::linked` leaves
/// them out and `with_local_machine` adds them.
const LOCAL_MACHINE_TOOLS: &[&str] = &[
    "browser_open",
    "browser_snapshot",
    "browser_act",
    "browser_screenshot",
    "browser_close",
    "browser_challenge",
    "computer_screenshot",
    "computer_act",
    "computer_wait",
    "computer_windows",
    "computer_window",
    "computer_launch",
    "computer_read_text",
];

pub const TOOL_IMAGES_FIELD: &str = PLATFORM_TOOL_IMAGE_URLS_FIELD;

/// The text a host returns to the model for a finished tool: the envelope, with the outcome's
/// images moved into the field the tool loop turns into image parts of the result message
/// (up to 12 images, 8 MiB each, 24 MiB in total).
pub fn tool_outcome_output(outcome: &tools::ToolOutcome) -> String {
    let mut envelope = outcome.envelope();
    if !outcome.images.is_empty()
        && let Some(object) = envelope.as_object_mut()
    {
        let images: Vec<Value> = outcome
            .images
            .iter()
            .map(|image| json!({ "data": STANDARD.encode(&image.data), "media_type": image.mime }))
            .collect();
        object.insert(TOOL_IMAGES_FIELD.to_string(), Value::Array(images));
    }
    envelope.to_string()
}

/// The capability that switches `spec` on; `None` leaves the tool unoffered.
pub(super) fn required_capability(spec: &tools::ToolSpec) -> Option<BotCapability> {
    if let Some(id) = spec.capability {
        return BotCapability::parse(id);
    }
    match spec.name {
        "code_run" => return Some(BotCapability::CodeExecution),
        "image_generate" => return Some(BotCapability::ImageGeneration),
        _ => {}
    }
    match spec.module {
        "files" => Some(BotCapability::Storage),
        "knowledge" => Some(BotCapability::Knowledge),
        "code" => Some(BotCapability::CodeExecution),
        "data" => Some(BotCapability::DataStudio),
        "connectors" | "odbc" => Some(BotCapability::DataConnections),
        "documents" | "excel" => Some(BotCapability::Documents),
        "image" => Some(BotCapability::ImageGeneration),
        _ => None,
    }
}

/// The capability behind a registered tool that the bot-tools crate links in this build, or
/// behind `workflow_propose`, which core answers.
pub(super) fn tool_capability(name: &str) -> Option<BotCapability> {
    if name == WORKFLOW_PROPOSE_TOOL {
        return Some(BotCapability::Workflows);
    }
    if !REGISTERED.contains(&name) {
        return None;
    }
    tools::spec(name).and_then(|spec| required_capability(&spec))
}

/// The core spec of a registered tool, with approval from the crate's own spec.
pub fn bot_tool_spec(name: &str) -> Option<PlatformToolSpec> {
    let schema = schema_fn(name)?;
    let spec = tools::spec(name)?;
    Some(PlatformToolSpec {
        name: spec.name,
        description: spec.description,
        schema,
        approval: match (spec.approval, ask_fn(name)) {
            (tools::Approval::Ask, Some(message)) => ToolApprovalSpec::Mutating {
                title: "Approve bot action",
                message,
                timing: ToolApprovalTiming::BeforeExecution,
            },
            _ if tools::services::POLICY_TOOLS.contains(&name) => {
                bot_connector_approval(ask_fn(name))
            }
            _ if !spec.approval_args.is_empty() => bot_args_approval(),
            _ => ToolApprovalSpec::None,
        },
        timeout_secs: if name == tools::code::CODE_RUN {
            CODE_RUN_TIMEOUT_SECS
        } else {
            TOOL_TIMEOUT_SECS
        },
    })
}

/// Every registered tool this build of the bot-tools crate links, in registration order.
pub fn linked_tool_names() -> Vec<&'static str> {
    REGISTERED
        .iter()
        .copied()
        .filter(|name| tools::spec(name).is_some())
        .collect()
}

/// The bot-tools tools a host links and runs. A bot is offered a tool only when it holds the
/// tool's capability and the host's set contains it. Empty by default: a host that runs none of
/// them keeps today's behavior.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HostTools {
    names: BTreeSet<&'static str>,
    code_languages: Vec<String>,
    memory: Option<MemoryHandle>,
    notes: Option<NotesHandle>,
    trail: Option<ToolTrail>,
    last_turn: Option<LastTurn>,
    reply_files: Option<ReplyFiles>,
    discussion: Option<DiscussionReply>,
    conversation_key: Option<String>,
    compaction_requested: bool,
}

impl HostTools {
    pub fn none() -> Self {
        Self::default()
    }

    /// Every tool the bot-tools crate links in this build: for a host that runs them all in
    /// process.
    pub fn linked() -> Self {
        Self {
            names: linked_tool_names()
                .into_iter()
                .filter(|name| !LOCAL_MACHINE_TOOLS.contains(name))
                .collect(),
            ..Self::default()
        }
    }

    /// Adds the tools that drive this machine's browser, screen and keyboard. Only a host with a
    /// desktop (and the backends behind `ToolEnv::browser` and `ToolEnv::computer`) asks for them.
    pub fn with_local_machine(mut self) -> Self {
        self.names.extend(
            linked_tool_names()
                .into_iter()
                .filter(|name| LOCAL_MACHINE_TOOLS.contains(name)),
        );
        self
    }

    /// Stops running `name`: a host that links a tool but cannot run it here leaves it out.
    pub fn without(mut self, name: &str) -> Self {
        self.names.remove(name);
        self
    }

    /// Exactly the named tools that are registered and linked; unknown names are dropped.
    pub fn only<S: AsRef<str>>(names: &[S]) -> Self {
        Self {
            names: linked_tool_names()
                .into_iter()
                .filter(|linked| names.iter().any(|name| name.as_ref() == *linked))
                .collect(),
            ..Self::default()
        }
    }

    /// Runs the memory tools of a headless turn with `memory`; offered to bots that remember.
    pub fn with_memory(mut self, memory: MemoryHandle) -> Self {
        self.memory = Some(memory);
        self
    }

    pub fn memory(&self) -> Option<&MemoryHandle> {
        self.memory.as_ref()
    }

    /// Keeps the bot's notes in the conversation the turn answers; every bot gets the notes
    /// tools and section when a host passes them.
    pub fn with_notes(mut self, notes: NotesHandle) -> Self {
        self.notes = Some(notes);
        self
    }

    pub fn notes(&self) -> Option<&NotesHandle> {
        self.notes.as_ref()
    }

    /// Records the turn's tool calls for its reply and shows those of the bot's earlier replies.
    /// Hosts pass it only for the owner's direct conversation with the bot.
    pub fn with_trail(mut self, trail: ToolTrail) -> Self {
        self.trail = Some(trail);
        self
    }

    pub fn trail(&self) -> Option<&ToolTrail> {
        self.trail.as_ref()
    }

    /// When the conversation's newest earlier reply made its last model request and at what
    /// thinking level, from the receipt that reply carries. Without it the turn never changes
    /// its thinking level while the conversation may still hold a warm prompt cache.
    pub fn with_last_turn(mut self, last_turn: Option<LastTurn>) -> Self {
        self.last_turn = last_turn;
        self
    }

    pub fn last_turn(&self) -> Option<&LastTurn> {
        self.last_turn.as_ref()
    }

    /// Collects the files the bot attaches with `file_attach`; offered only when a host passes
    /// it, and that host puts them on the stored reply.
    pub fn with_reply_files(mut self, files: ReplyFiles) -> Self {
        self.reply_files = Some(files);
        self
    }

    pub fn reply_files(&self) -> Option<&ReplyFiles> {
        self.reply_files.as_ref()
    }

    /// Collects the longer discussion a room turn proposes with `discussion_propose` and the
    /// outcome it ends one with (`discussion_end`); offered only when a host passes it, and that
    /// host puts both on the stored reply ([`DiscussionReply::attach`]).
    pub fn with_discussion(mut self, reply: DiscussionReply) -> Self {
        self.discussion = Some(reply);
        self
    }

    pub fn discussion(&self) -> Option<&DiscussionReply> {
        self.discussion.as_ref()
    }

    /// Names the conversation the turn answers, unique on this host. The conversation's next
    /// turn then starts from this turn's summary of its older messages instead of summarizing
    /// them again. Hosts pass it only when the turn's history is that conversation's own.
    pub fn with_conversation_key(mut self, key: String) -> Self {
        self.conversation_key = Some(key);
        self
    }

    pub fn conversation_key(&self) -> Option<&String> {
        self.conversation_key.as_ref()
    }

    /// The person asked to compact the conversation: before its first request, the turn folds
    /// the older messages of the conversation [`Self::with_conversation_key`] names.
    pub fn with_compaction_requested(mut self, requested: bool) -> Self {
        self.compaction_requested = requested;
        self
    }

    pub fn compaction_requested(&self) -> bool {
        self.compaction_requested
    }

    /// The languages `code_run` runs on this host (`ToolEnv::code_languages`). None: the host
    /// can't run code, so `code_run` is not offered.
    pub fn with_code_languages<S: AsRef<str>>(mut self, languages: &[S]) -> Self {
        self.code_languages = languages.iter().map(|id| id.as_ref().to_string()).collect();
        if self.code_languages.is_empty() {
            self.names.remove("code_run");
        }
        self
    }

    /// Whether this host can run `shell_run` (it needs a process to start: not iOS, Android or a server).
    pub fn with_shell(mut self, available: bool) -> Self {
        if !available {
            self.names.remove("shell_run");
        }
        self
    }

    /// A host only advertises context requests when it can reach this conversation's people.
    pub fn with_user_context(mut self, available: bool) -> Self {
        if !available {
            self.names
                .remove(tools::user_context::USER_CONTEXT_AVAILABLE);
            self.names.remove(tools::user_context::USER_CONTEXT_REQUEST);
            self.names
                .remove(tools::user_context::USER_CONTEXT_SET_STATUS);
        }
        self
    }

    pub fn code_languages(&self) -> &[String] {
        &self.code_languages
    }

    pub fn runs(&self, name: &str) -> bool {
        self.names.contains(name)
    }

    pub fn names(&self) -> impl Iterator<Item = &'static str> + '_ {
        self.names.iter().copied()
    }

    pub fn is_empty(&self) -> bool {
        self.names.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_tool_of_the_crate_is_registered_and_has_a_capability() {
        for spec in tools::specs() {
            assert!(
                REGISTERED.contains(&spec.name),
                "{} is not registered in capability_tools.rs",
                spec.name
            );
            assert!(
                required_capability(&spec).is_some()
                    || is_secret_tool(spec.name)
                    || is_room_tool(spec.name)
                    || tools::configuration::is_settings_tool(spec.name),
                "{} has no capability",
                spec.name
            );
            let core = bot_tool_spec(spec.name).expect(spec.name);
            assert_eq!((core.schema)(), spec.input_schema, "{}", spec.name);
        }
    }

    #[test]
    fn files_need_storage_and_knowledge_needs_knowledge() {
        assert_eq!(tool_capability("file_read"), Some(BotCapability::Storage));
        assert_eq!(
            tool_capability("knowledge_search"),
            Some(BotCapability::Knowledge)
        );
        assert_eq!(tool_capability("database_tool"), None);
    }

    #[test]
    fn proposing_workflows_needs_workflows_and_promoted_tools_have_no_capability() {
        assert_eq!(
            tool_capability(WORKFLOW_PROPOSE_TOOL),
            Some(BotCapability::Workflows)
        );
        assert_eq!(
            tool_capability("skill_propose"),
            Some(BotCapability::Skills)
        );
        assert_eq!(tool_capability("wf_weekly_invoices"), None);
    }

    #[test]
    fn only_knowledge_drop_and_tools_with_approval_args_have_an_approval() {
        for name in linked_tool_names() {
            let asks = !matches!(
                bot_tool_spec(name).expect(name).approval,
                ToolApprovalSpec::None
            );
            let outside = !tools::spec(name).expect(name).approval_args.is_empty();
            assert_eq!(
                asks,
                matches!(
                    name,
                    "knowledge_drop"
                        | "bot_update_configuration"
                        | "create_bot"
                        | "update_bot"
                        | "delete_bot"
                        | "shell_run"
                        | "browser_open"
                        | "computer_screenshot"
                        | "computer_act"
                        | "computer_window"
                        | "computer_launch"
                        | "computer_read_text"
                        | "email_send"
                        | "email_reply"
                        | "message_person"
                        | "room_invite"
                        | "secret_request"
                        | "skill_run"
                        | "web_request"
                ) || outside,
                "{name}"
            );
        }
    }

    #[test]
    fn browser_and_computer_tools_follow_their_capabilities() {
        for name in [
            "browser_open",
            "browser_snapshot",
            "browser_act",
            "browser_screenshot",
            "browser_close",
            "browser_challenge",
        ] {
            assert_eq!(
                tool_capability(name),
                Some(BotCapability::BrowserUse),
                "{name}"
            );
        }
        for name in [
            "computer_screenshot",
            "computer_act",
            "computer_wait",
            "computer_windows",
            "computer_window",
            "computer_launch",
            "computer_read_text",
        ] {
            assert_eq!(
                tool_capability(name),
                Some(BotCapability::ComputerUse),
                "{name}"
            );
        }
    }

    #[test]
    fn opening_a_page_in_the_owners_browser_says_so_when_it_asks() {
        let spec = bot_tool_spec("browser_open").expect("browser_open");
        let ToolApprovalSpec::Mutating { message, .. } = spec.approval else {
            panic!("browser_open must ask");
        };
        assert_eq!(
            message(&json!({ "url": "https://shop.example/" })),
            "The bot wants to run browser_open 'https://shop.example/'."
        );
        assert_eq!(
            message(&json!({ "url": "https://shop.example/", "browser": "owner" })),
            "The bot wants to open 'https://shop.example/' in your own browser, where you are signed in."
        );
    }

    #[test]
    fn web_requests_ask_with_the_site_and_need_their_own_capability() {
        assert_eq!(
            tool_capability("web_request"),
            Some(BotCapability::WebRequests)
        );
        let spec = bot_tool_spec("web_request").expect("web_request");
        let ToolApprovalSpec::Mutating { message, .. } = spec.approval else {
            panic!("web_request must ask");
        };
        assert_eq!(
            message(&json!({ "url": "https://www.cisa.gov/feeds/kev.xml?x=1" })),
            "The bot wants to send a GET request to www.cisa.gov/feeds/kev.xml?x=1."
        );
    }

    #[test]
    fn calendar_tools_need_the_calendar_and_writes_ask_with_the_calendar() {
        for name in [
            "calendar_list",
            "calendar_create",
            "calendar_update",
            "calendar_delete",
            "calendar_free_slots",
            "calendar_wake_settings",
        ] {
            assert_eq!(
                tool_capability(name),
                Some(BotCapability::Calendar),
                "{name}"
            );
        }
        assert!(matches!(
            bot_tool_spec("calendar_list")
                .expect("calendar_list")
                .approval,
            ToolApprovalSpec::None
        ));
        let spec = bot_tool_spec("calendar_create").expect("calendar_create");
        let ToolApprovalSpec::Mutating { message, .. } = spec.approval else {
            panic!("calendar_create asks under the connector's policy");
        };
        assert_eq!(
            message(&json!({
                "title": "Dentist",
                "starts_at": "2026-11-21T10:00:00+01:00",
                "calendar": "c-google",
                "connector_label": "Work",
            })),
            "The bot wants to add \"Dentist\" starting 2026-11-21T10:00:00+01:00 to your calendar 'Work'."
        );
    }

    #[test]
    fn outcome_images_become_the_tool_loop_image_field() {
        let mut output = tools::ToolOutput::new(json!({ "pages": 1 }));
        output.images.push(tools::ToolImage {
            label: "page 1".into(),
            mime: "image/png".into(),
            data: flow_like_types::Bytes::from_static(b"png"),
        });
        let outcome = tools::ToolOutcome::from_output("pdf_render", output, 16 * 1024);
        let text = tool_outcome_output(&outcome);
        let mut value: Value = serde_json::from_str(&text).unwrap();
        let images = super::super::platform::take_platform_tool_image_urls(&mut value);
        assert_eq!(images.len(), 1);
        assert_eq!(images[0].media_type, "image/png");
        assert_eq!(
            images[0].data.as_deref(),
            Some(STANDARD.encode(b"png").as_str())
        );
        assert!(value.get(TOOL_IMAGES_FIELD).is_none());
        assert_eq!(value["pages"], 1);
    }

    #[test]
    fn host_tools_keep_only_linked_names() {
        let tools = HostTools::only(&["file_read", "nonsense"]);
        assert!(tools.runs("file_read"));
        assert!(!tools.runs("nonsense"));
        assert!(!tools.runs("file_write"));
        assert!(HostTools::none().is_empty());
        let none: [&str; 0] = [];
        assert!(
            !HostTools::only(&["code_run"])
                .with_code_languages(&none)
                .runs("code_run")
        );
        let python = HostTools::only(&["code_run"]).with_code_languages(&["python"]);
        assert_eq!(python.code_languages(), ["python"]);
        assert!(python.runs("code_run") == linked_tool_names().contains(&"code_run"));
        assert!(HostTools::linked().runs("knowledge_drop"));
    }
}
