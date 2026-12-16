//! Global chat runs, stream recovery, steering, and assistant memory.

mod bot_chat;
mod bot_talk;
mod bot_warm;

pub(crate) use bot_chat::local_triage_context;
pub use bot_warm::{__cmd__bot_warm_turn, __tauri_command_name_bot_warm_turn, bot_warm_turn};

use super::attachments::{resolve_attachment_images, with_chat_file_handles};
use super::backend_types::{
    FlowPilotAgentBackendKind, FlowPilotChatBackend, FlowPilotModelSelection,
};
use super::chat::{
    build_global_agent_context, copilot_profile_for, with_reasoning_effort_fallback,
};
use super::external_chat::external_code_agent_chat_internal;
use super::platform_bridge::{DesktopPlatformBridge, FrontendPlatformToolSet};
use super::runtime::{
    COPILOT_RUN_CHANNEL_LIFETIME, cancel_registered_copilot_run, register_copilot_run,
    steering_messages,
};
use super::sdk_chat::copilot_sdk_chat_internal;
use super::stream_events::utf8_prefix;
use super::telemetry::{AGENT_STAGE_RUN, instrumented_agent_stage};
use crate::{
    functions::ai::frontend_tool_bridge::{FrontendToolContext, claim_frontend_tool_owner},
    state::TauriFlowLikeState,
};
use dashmap::DashMap;
use flow_like::{
    copilot::{
        ChatImage, CopilotScope, UnifiedChatMessage, UnifiedCopilotResponse, flowpilot_thinking,
    },
    flow::copilot::{
        AttachmentManifestEntry, BotToolHost, GlobalDataStudioContext, GlobalOpenBoardContext,
        GlobalPointedAt, PlatformContextInput, bot_platform_context,
        bot_run::run_bot_chat_with_triage,
        memory::{AssistantMemory, MemoryEntry, MemoryScope, MemoryStatus},
        platform::{PlatformToolBridge, RoomUpdatesBridge},
        run_platform_chat,
    },
    models::llm::ModelUsageContext,
};
use flow_like_types::channel::{
    Channel as _, ChannelHandle, ChannelPush, ChannelPushKind, InProcessChannel,
    InProcessPushResult,
};
use serde::Serialize;
use std::{
    sync::{Arc, LazyLock, Mutex as StdMutex},
    time::Duration,
};
use tauri::{
    AppHandle, Manager, State,
    ipc::{Channel, InvokeResponseBody},
};
use tokio::sync::watch;

/// Global FlowPilot assistant chat: a separate platform-level agent loop.
///
/// How long a finished/aborted global-chat run stays resumable after completion, so a client that
/// reloads or reconnects a moment after the turn ended can still replay the full transcript.
const GLOBAL_CHAT_RUN_TTL_SECS: u64 = 120;

pub(super) const GLOBAL_CHAT_RUN_MAX_BUFFER_BYTES: usize = 8 * 1024 * 1024;

pub(super) const GLOBAL_CHAT_RUN_MAX_CHUNKS: usize = 8_192;

struct RootModelAnnouncement {
    run_id: Option<String>,
    announced: std::sync::atomic::AtomicBool,
}

impl RootModelAnnouncement {
    fn new(run_id: Option<String>) -> Self {
        Self {
            run_id,
            announced: std::sync::atomic::AtomicBool::new(false),
        }
    }

    fn announce_resolution(&self, frame: &str) -> Option<String> {
        let run_id = self.run_id.as_deref()?;
        let body = frame
            .strip_prefix("<model_resolved>")?
            .strip_suffix("</model_resolved>")?;
        let identity: serde_json::Value = serde_json::from_str(body).ok()?;
        let bit_id = identity["bit_id"]
            .as_str()
            .filter(|id| !id.trim().is_empty())?;
        // The root resolves before any delegated model. Later specialist frames must not replace it.
        if self
            .announced
            .swap(true, std::sync::atomic::Ordering::Relaxed)
        {
            return None;
        }
        Some(
            crate::functions::ai::native_tool_bridge::run_model_announcement(run_id, bit_id)
                .to_string(),
        )
    }
}

#[derive(Default)]
pub(super) struct GlobalChatRunBuffer {
    pub(super) chunks: Vec<String>,
    pub(super) bytes: usize,
    pub(super) truncated: bool,
}

impl GlobalChatRunBuffer {
    pub(super) fn push(&mut self, chunk: &str) {
        const TRUNCATED_FRAME: &str =
            "\n[FlowPilot resumable stream buffer reached its native retention limit]";
        if self.truncated {
            return;
        }
        if self.chunks.len() >= GLOBAL_CHAT_RUN_MAX_CHUNKS
            || self.bytes.saturating_add(chunk.len()) > GLOBAL_CHAT_RUN_MAX_BUFFER_BYTES
        {
            self.truncated = true;
            let remaining = GLOBAL_CHAT_RUN_MAX_BUFFER_BYTES.saturating_sub(self.bytes);
            if remaining > 0 && self.chunks.len() < GLOBAL_CHAT_RUN_MAX_CHUNKS {
                let notice = utf8_prefix(TRUNCATED_FRAME, remaining).to_string();
                self.bytes = self.bytes.saturating_add(notice.len());
                self.chunks.push(notice);
            }
            return;
        }
        self.bytes = self.bytes.saturating_add(chunk.len());
        self.chunks.push(chunk.to_string());
    }
}

/// A single in-flight (or just-finished) `global_chat` generation, addressable by run id so a
/// reloaded webview can re-attach to it via `global_chat_resume`.
///
/// The webview's JS `Channel` dies on reload, but the Rust generation task keeps running — it just
/// streams into a dead channel. This handle mirrors every emitted chunk into an ordered `buffer`
/// (the replay log) and forwards it to whichever `live` channel is currently attached. On resume we
/// swap `live` to the fresh channel and replay the buffer, so the client rebuilds the whole message
/// from a clean parser. `done` flips true when the turn ends, unblocking waiting resumers.
struct GlobalChatRun {
    buffer: StdMutex<GlobalChatRunBuffer>,
    live: StdMutex<Option<Channel<String>>>,
    /// The run's `InProcessChannel`, registered under the run id. Tool replies, steering text
    /// (unsolicited inbound pushes, folded in at the next round boundary) and cancel all arrive
    /// here through `channel_push`; kept alive for the resumable TTL so a client can still take
    /// back unconsumed steering after the turn ended.
    channel: Arc<InProcessChannel>,
    done_tx: watch::Sender<bool>,
    done_rx: watch::Receiver<bool>,
}

/// Native hosts can drop a chat future when an action expires or is cancelled.
/// Keep registry cleanup tied to that future, including its early-return paths.
struct GlobalChatRunGuard {
    run_id: String,
    run: Arc<GlobalChatRun>,
    retain_for_resume: bool,
    completed: bool,
}

impl Drop for GlobalChatRunGuard {
    fn drop(&mut self) {
        let _ = self.run.done_tx.send(true);
        if self.retain_for_resume {
            finish_global_chat_run(self.run_id.clone(), &self.run);
        } else {
            GLOBAL_CHAT_RUNS.remove_if(&self.run_id, |_, entry| Arc::ptr_eq(entry, &self.run));
        }
        // The backend's own guard cancels its token as its future is dropped. Address this
        // channel by Arc so cleanup cannot cancel a newer run that reused the same ID.
        if (!self.completed || !self.retain_for_resume)
            && let Ok(runtime) = tokio::runtime::Handle::try_current()
        {
            let channel = self.run.channel.clone();
            let cancelled = !self.completed;
            let release = !self.retain_for_resume;
            runtime.spawn(async move {
                if cancelled {
                    channel
                        .push(ChannelPush {
                            channel_id: channel.channel_id().to_owned(),
                            request_id: None,
                            kind: ChannelPushKind::Cancel,
                            value: serde_json::Value::Null,
                        })
                        .await;
                }
                if release {
                    release_run_channel(&channel).await;
                }
            });
        }
    }
}

/// Announces the channel a `global_chat` run answers on, so the frontend can push through
/// `channel_push` with the channel-level handle (steer/cancel) as well as per-request handles.
pub const GLOBAL_CHAT_CHANNEL_EVENT: &str = "flowpilot://global-chat-channel";

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct GlobalChatChannelAnnouncement {
    run_id: String,
    channel: ChannelHandle,
}

/// Registry of live global-chat runs, keyed by the assistant message id the frontend generated.
static GLOBAL_CHAT_RUNS: LazyLock<DashMap<String, Arc<GlobalChatRun>>> =
    LazyLock::new(DashMap::new);

/// Register a new run and take ownership of its initial live channel.
fn register_global_chat_run(
    run_id: &str,
    live: Channel<String>,
    channel: Arc<InProcessChannel>,
) -> Arc<GlobalChatRun> {
    let (done_tx, done_rx) = watch::channel(false);
    let run = Arc::new(GlobalChatRun {
        buffer: StdMutex::new(GlobalChatRunBuffer::default()),
        live: StdMutex::new(Some(live)),
        channel,
        done_tx,
        done_rx,
    });
    GLOBAL_CHAT_RUNS.insert(run_id.to_string(), run.clone());
    run
}

/// Close this channel's pending requests. `close` preserves any newer registration of its ID.
async fn release_run_channel(channel: &Arc<InProcessChannel>) {
    channel.close().await;
}

/// A `cancel` pushed onto the run's channel must stop the run the way `cancel_copilot_chat`
/// does — the SDK/CLI backends only observe the run token, not the channel flag.
fn forward_channel_cancel_to_run(
    run_id: String,
    channel: Arc<InProcessChannel>,
    mut done_rx: watch::Receiver<bool>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            if *done_rx.borrow() {
                return;
            }
            if channel.is_cancelled().await {
                // Keep the registry read guard until cancellation finishes. A retiring
                // channel must never cancel a replacement run with the same ID.
                if let Some(run) = GLOBAL_CHAT_RUNS.get(&run_id)
                    && Arc::ptr_eq(&run.channel, &channel)
                    && !*run.done_rx.borrow()
                {
                    cancel_registered_copilot_run(&run_id);
                }
                return;
            }
            tokio::select! {
                changed = done_rx.changed() => {
                    if changed.is_err() {
                        return;
                    }
                }
                _ = tokio::time::sleep(Duration::from_millis(250)) => {}
            }
        }
    })
}

/// A `Channel<String>` whose sends are mirrored into the run (buffer + live forward) instead of
/// going straight to the webview. Passed to the backend in place of the raw JS channel.
fn global_chat_run_channel(run: Arc<GlobalChatRun>) -> Channel<String> {
    Channel::new(move |body: InvokeResponseBody| {
        let chunk = match &body {
            InvokeResponseBody::Json(json) => serde_json::from_str::<String>(json).ok(),
            InvokeResponseBody::Raw(bytes) => String::from_utf8(bytes.clone()).ok(),
        };
        if let Some(chunk) = chunk {
            let mut buffer = run.buffer.lock().unwrap();
            buffer.push(&chunk);
            if let Some(channel) = run.live.lock().unwrap().as_ref() {
                let _ = channel.send(chunk);
            }
        }
        Ok(())
    })
}

/// Mark a run finished and schedule its removal from the registry after the resumable TTL.
fn finish_global_chat_run(run_id: String, run: &Arc<GlobalChatRun>) {
    let _ = run.done_tx.send(true);
    let Ok(runtime) = tokio::runtime::Handle::try_current() else {
        GLOBAL_CHAT_RUNS.remove_if(&run_id, |_, entry| Arc::ptr_eq(entry, run));
        return;
    };
    let run = run.clone();
    runtime.spawn(async move {
        tokio::time::sleep(Duration::from_secs(GLOBAL_CHAT_RUN_TTL_SECS)).await;
        // Only evict if THIS run is still registered — a retry / regeneration of the same message
        // id may have re-registered the run_id meanwhile, and we must not drop that newer run.
        if GLOBAL_CHAT_RUNS
            .remove_if(&run_id, |_, entry| Arc::ptr_eq(entry, &run))
            .is_some()
        {
            release_run_channel(&run.channel).await;
        }
    });
}

fn global_chat_run(run_id: &str) -> Option<Arc<GlobalChatRun>> {
    GLOBAL_CHAT_RUNS
        .get(run_id)
        .map(|entry| entry.value().clone())
}

/// Queue a user instruction for a turn that is already generating. Returns false when the run is
/// unknown, already finished, or its inbound buffer is full, so the frontend can restore the text
/// instead of silently losing it. Equivalent to `channel_push` with kind `inbound` on the run's
/// channel.
#[tauri::command]
pub async fn global_chat_steer(run_id: String, message: String) -> Result<bool, String> {
    let trimmed = message.trim();
    if trimmed.is_empty() {
        return Ok(false);
    }
    let Some(run) = global_chat_run(&run_id) else {
        return Ok(false);
    };
    // A finished run would never drain the queue; refusing is what lets the UI say so.
    if *run.done_rx.borrow() {
        return Ok(false);
    }
    let result = run
        .channel
        .push(ChannelPush {
            channel_id: run_id,
            request_id: None,
            kind: ChannelPushKind::Inbound,
            value: serde_json::Value::String(trimmed.to_string()),
        })
        .await;
    Ok(result == InProcessPushResult::Delivered)
}

/// Hand back instructions the run never got to consume — a turn that ended before reaching a
/// round/idle boundary, or an external CLI run that never restarted a phase. The frontend re-sends
/// them as their own turn, so a steering message is never silently swallowed.
#[tauri::command]
pub async fn global_chat_take_unconsumed_steering(run_id: String) -> Vec<String> {
    drain_global_chat_steering(&run_id).await
}

/// Take everything pushed onto a run's channel since the last drain. Unknown runs drain to nothing.
pub(super) async fn drain_global_chat_steering(run_id: &str) -> Vec<String> {
    match global_chat_run(run_id) {
        Some(run) => steering_messages(run.channel.drain_inbound().await),
        None => Vec::new(),
    }
}

#[derive(Serialize)]
pub struct GlobalChatResumeResult {
    /// True when a live/recent run was found and its transcript replayed onto the new channel.
    pub attached: bool,
    /// Channel-level handle of the re-attached run for `channel_push` (steer/cancel).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub channel: Option<ChannelHandle>,
}

/// Re-attach a reloaded webview to an in-flight (or just-finished) `global_chat` run: swaps the
/// run's live channel to the caller's, replays the full buffer, then blocks until the turn ends so
/// the frontend's awaited invoke resolves exactly like the original send. Returns `attached: false`
/// when no run exists (already GC'd or never registered) — the client then keeps its local
/// checkpoint as-is.
#[tauri::command]
pub async fn global_chat_resume(
    webview: tauri::Webview,
    run_id: String,
    channel: Channel<String>,
) -> Result<GlobalChatResumeResult, String> {
    let Some(run) = global_chat_run(&run_id) else {
        return Ok(GlobalChatResumeResult {
            attached: false,
            channel: None,
        });
    };
    if let Some(control) =
        crate::functions::ai::native_tool_bridge::auto_mode_announcement(&run_id, webview.label())
    {
        let _ = channel.send(control.to_string());
    }

    {
        // Hold the buffer lock across the swap + replay so no concurrent push can interleave: every
        // buffered chunk reaches the new channel in order, and later pushes follow it.
        let buffer = run.buffer.lock().unwrap();
        *run.live.lock().unwrap() = Some(channel.clone());
        for chunk in &buffer.chunks {
            let _ = channel.send(chunk.clone());
        }
    }

    let mut done_rx = run.done_rx.clone();
    if !*done_rx.borrow_and_update() {
        let _ = done_rx.wait_for(|done| *done).await;
    }

    Ok(GlobalChatResumeResult {
        attached: true,
        channel: Some(run.channel.handle()),
    })
}

/// Ownership shared by SDK, MCP and Bits tool calls throughout one global run.
pub(super) fn global_run_tool_context(
    profile_id: Option<String>,
    run_id: Option<String>,
    source_user_prompt: String,
) -> FrontendToolContext {
    FrontendToolContext {
        profile_id,
        source_user_prompt: Some(source_user_prompt),
        run_id,
        ..Default::default()
    }
}

/// Reuses the board chat backend selection with platform tools and self-awareness context.
#[tauri::command]
pub async fn global_chat(
    app_handle: AppHandle,
    webview: tauri::Webview,
    state: State<'_, TauriFlowLikeState>,
    scope: CopilotScope,
    user_prompt: String,
    current_images: Option<Vec<ChatImage>>,
    history: Option<Vec<UnifiedChatMessage>>,
    model_id: Option<String>,
    reasoning_effort: Option<String>,
    token: Option<String>,
    user_context: Option<String>,
    embedding_model_id: Option<String>,
    attachment_urls: Option<Vec<String>>,
    // Every attachment on the current message (name/type/size), including non-image files the model
    // cannot read itself — surfaced so it can hand the relevant ones to apps it calls.
    attachments_manifest: Option<Vec<AttachmentManifestEntry>>,
    board_context: Option<GlobalOpenBoardContext>,
    // The Data Studio page the user currently has open, so the assistant defaults data work to it.
    data_studio_context: Option<GlobalDataStudioContext>,
    pointed_at: Option<GlobalPointedAt>,
    // Frontend-generated id (the assistant message id) under which this run is registered so a
    // reloaded webview can re-attach via `global_chat_resume`. `None` disables resumability.
    run_id: Option<String>,
    channel: Channel<String>,
    auto_approve: Option<bool>,
    conversation_id: Option<String>,
    // The bot this conversation belongs to: a bot id, `general`, or `flux` (Flux with its account
    // row's edits). Omitted runs FlowPilot as it is.
    bot_id: Option<String>,
    // The message this window wrote to the bot's inbox: the reply is stored there as the bot and
    // the bot's memory reads and extends that conversation.
    interactive: Option<crate::bot_host::interactive::InteractiveArgs>,
    // The person asked to compact the conversation: the turn folds its older messages first.
    compact_context: Option<bool>,
) -> Result<UnifiedCopilotResponse, String> {
    let mut finish = None;
    let mut bot_memory = None;
    let mut notes = None;
    let mut trail = None;
    let mut reply_files = None;
    let mut usage = flow_like::flow::copilot::bot_usage::BotUsage::default();
    let mut recovery = None;
    let mut inbox_conversation_id = None;
    let mut ephemeral_user_context = false;
    let mut live_call = false;
    let mut shared_context = None;
    let mut trigger_files = Vec::new();
    let mut legacy_memory_read_only = interactive.is_some();
    let mut legacy_memory_allowed = interactive.as_ref().map(|_| false);
    let bot_turn_id = interactive
        .as_ref()
        .zip(bot_id.as_deref())
        .map(|(args, bot)| flow_like_types::bot_turn::turn_id(bot, &args.trigger_message_id));
    if let (Some(args), Some(bot)) = (interactive, bot_id.as_deref())
        && let Some(mut run) =
            crate::bot_host::interactive::open_for_app(&app_handle, bot, args).await
    {
        let guard =
            crate::bot_host::interactive::begin(Some(&app_handle), bot, run.conversation_id());
        // Context reads can outlast the initial grace period. Keep the turn reserved while
        // loading them so a background host cannot claim it before generation starts.
        let hold = run.hold();
        inbox_conversation_id = Some(run.conversation_id().to_owned());
        let reads_started = std::time::Instant::now();
        let entries = run.entries().await?;
        ephemeral_user_context = run.ephemeral_user_context(&entries);
        live_call = run.live_call(&entries);
        trigger_files = run.trigger_files(&entries);
        let (access, source) = futures::join!(run.legacy_memory_access(), run.memory());
        legacy_memory_allowed = Some(access.is_some());
        legacy_memory_read_only = access.unwrap_or(true);
        bot_memory = source;
        if bot_memory.is_some() {
            shared_context = run.shared_context(&entries);
        }
        if live_call {
            tracing::info!(
                target: "bot_call_latency",
                route = "interactive",
                reads_ms = reads_started.elapsed().as_millis() as u64,
                "voice call turn reads"
            );
        }
        if !ephemeral_user_context {
            recovery = run
                .recovery(
                    app_handle
                        .try_state::<Arc<flow_like_bot_host::e2e::E2eHost>>()
                        .map(|host| host.inner().clone()),
                )
                .await?;
            notes = run.notes().await;
            trail = Some(run.trail(&entries));
            reply_files = Some(run.reply_files());
        }
        usage = run.usage.clone();
        if !live_call && !ephemeral_user_context {
            let extra_attachments = attachments_manifest
                .as_ref()
                .is_some_and(|manifest| !manifest.is_empty())
                || current_images
                    .as_ref()
                    .is_some_and(|images| !images.is_empty())
                || attachment_urls
                    .as_ref()
                    .is_some_and(|urls| !urls.is_empty());
            let outcome = Box::pin(run.quick_reply(&app_handle, &entries, extra_attachments)).await;
            if outcome != crate::bot_host::interactive::QuickOutcome::Answer {
                if let crate::bot_host::interactive::QuickOutcome::Reacted(emoji) = &outcome {
                    let _ = channel.send(flow_like::flow::copilot::stream::stream_frame(
                        "reaction",
                        &serde_json::json!({
                            "emoji": emoji,
                            "target": run.trigger_message_id(),
                        }),
                    ));
                }
                if let Some(hold) = &hold {
                    hold.abort();
                }
                return Ok(UnifiedCopilotResponse {
                    message: String::new(),
                    commands: Vec::new(),
                    suggestions: Vec::new(),
                    components: Vec::new(),
                    canvas_settings: None,
                    root_component_id: None,
                    flowscript_workspace: None,
                    flow_ir_commit: None,
                    active_scope: scope,
                });
            }
        }
        finish = Some(crate::bot_host::interactive::Finish {
            memory: bot_memory.clone(),
            run,
            guard,
            hold,
        });
    }
    let attachments_manifest = if trigger_files.is_empty() {
        attachments_manifest
    } else {
        Some(flow_like::flow::copilot::with_stored_files(
            attachments_manifest.as_deref().unwrap_or_default(),
            &trigger_files,
        ))
    };
    // Tauri moves this command's future through its dispatcher on the iOS main thread.
    // Keep the chat loop on the heap so those moves fit within the main thread's stack.
    let result = Box::pin(global_chat_native(
        app_handle,
        Some(webview.label().to_owned()),
        state,
        scope,
        user_prompt,
        current_images,
        history,
        model_id.clone(),
        reasoning_effort.clone(),
        token,
        user_context,
        embedding_model_id,
        attachment_urls,
        attachments_manifest,
        board_context,
        data_studio_context,
        pointed_at,
        run_id,
        channel,
        crate::functions::ai::native_tool_bridge::NativeRunOptions {
            usage,
            model_id,
            reasoning_effort,
            conversation_id,
            inbox_conversation_id,
            auto_approve: auto_approve.unwrap_or(false),
            interaction_mode:
                crate::functions::ai::native_tool_bridge::NativeInteractionMode::Interactive,
            bot_memory,
            notes,
            trail,
            reply_files,
            ephemeral_user_context,
            live_call,
            shared_context,
            recovery,
            legacy_memory_read_only,
            legacy_memory_allowed,
            bot_turn_id,
            compaction_requested: compact_context.unwrap_or(false),
            ..Default::default()
        },
        bot_id,
    ))
    .await;
    if let Some(finish) = finish {
        match &result {
            Ok(response) => finish.end(&response.message, None).await,
            Err(error)
                if error == "FlowPilot Bits run was cancelled" || error == "Run cancelled" =>
            {
                finish.cancel().await?;
            }
            Err(error) => finish.end(error, Some("BOT_TURN_INTERACTIVE_FAILED")).await,
        }
    }
    result
}

fn allows_legacy_owner_memory(
    explicit: Option<bool>,
    source: Option<bool>,
    requester: Option<&flow_like::flow::copilot::TurnRequester>,
    nested: bool,
) -> bool {
    if let Some(allowed) = source {
        return allowed && explicit.unwrap_or(true);
    }
    // A bot-to-bot exchange has no authoritative owner or group memory policy. A caller's
    // grant to ask another bot must not turn the callee's private memory on implicitly.
    if nested {
        return false;
    }
    explicit.unwrap_or_else(|| {
        requester.is_none_or(|requester| {
            requester.audience == flow_like_types::bot_turn::TurnAudience::Owner
                && requester.requester_id == requester.owner_id
        })
    })
}

const UNSET_MS: u64 = u64::MAX;

struct CallTiming {
    prep_ms: std::sync::atomic::AtomicU64,
    first_token_ms: std::sync::atomic::AtomicU64,
    model: StdMutex<String>,
}

impl Default for CallTiming {
    fn default() -> Self {
        Self {
            prep_ms: std::sync::atomic::AtomicU64::new(UNSET_MS),
            first_token_ms: std::sync::atomic::AtomicU64::new(UNSET_MS),
            model: StdMutex::new(String::new()),
        }
    }
}

impl CallTiming {
    fn model_ready(&self, started: std::time::Instant, model: &str) {
        self.prep_ms.store(
            started.elapsed().as_millis() as u64,
            std::sync::atomic::Ordering::Relaxed,
        );
        if let Ok(mut label) = self.model.lock() {
            *label = model.to_owned();
        }
    }

    fn first_token(&self, started: std::time::Instant) {
        let _ = self.first_token_ms.compare_exchange(
            UNSET_MS,
            started.elapsed().as_millis() as u64,
            std::sync::atomic::Ordering::Relaxed,
            std::sync::atomic::Ordering::Relaxed,
        );
    }

    fn log(&self, started: std::time::Instant, turn_id: &str, bot_id: &str, ok: bool) {
        let set = |value: &std::sync::atomic::AtomicU64| {
            let value = value.load(std::sync::atomic::Ordering::Relaxed);
            (value != UNSET_MS).then_some(value)
        };
        let model = self
            .model
            .lock()
            .map(|label| label.clone())
            .unwrap_or_default();
        tracing::info!(
            target: "bot_call_latency",
            route = "interactive",
            turn_id,
            bot_id,
            prep_ms = set(&self.prep_ms),
            first_token_ms = set(&self.first_token_ms),
            total_ms = started.elapsed().as_millis() as u64,
            model = %model,
            ok,
            "voice call turn"
        );
    }
}

pub async fn global_chat_native(
    app_handle: AppHandle,
    webview: Option<String>,
    state: State<'_, TauriFlowLikeState>,
    scope: CopilotScope,
    user_prompt: String,
    current_images: Option<Vec<ChatImage>>,
    history: Option<Vec<UnifiedChatMessage>>,
    model_id: Option<String>,
    reasoning_effort: Option<String>,
    token: Option<String>,
    user_context: Option<String>,
    embedding_model_id: Option<String>,
    attachment_urls: Option<Vec<String>>,
    // Every attachment on the current message (name/type/size), including non-image files the model
    // cannot read itself — surfaced so it can hand the relevant ones to apps it calls.
    attachments_manifest: Option<Vec<AttachmentManifestEntry>>,
    board_context: Option<GlobalOpenBoardContext>,
    // The Data Studio page the user currently has open, so the assistant defaults data work to it.
    data_studio_context: Option<GlobalDataStudioContext>,
    pointed_at: Option<GlobalPointedAt>,
    // Frontend-generated id (the assistant message id) under which this run is registered so a
    // reloaded webview can re-attach via `global_chat_resume`. `None` disables resumability.
    run_id: Option<String>,
    channel: Channel<String>,
    options: crate::functions::ai::native_tool_bridge::NativeRunOptions,
    // A bot id, `general` or `flux` runs the turn as that bot (`flux` signed out is FlowPilot);
    // `None` is FlowPilot.
    bot_id: Option<String>,
) -> Result<UnifiedCopilotResponse, String> {
    // Keep model selection, memory and delegated tools on the profile that owns this run.
    let mut options = options;
    let usage = options.usage.clone();
    let nested_talk = options.bot_talk.take();
    let answered_round = options.answered_round.take();
    let bot_memory = options.bot_memory.take();
    let notes = options.notes.take();
    let trail = options.trail.take();
    let reply_files = options.reply_files.take();
    let discussion = options.discussion.take();
    let recovery = options
        .recovery
        .take()
        .map(|recovery| usage.with_recovery(recovery));
    let room_updates = options.room_updates.take();
    let requester = options.requester.take();
    let reply_stream = options.reply_stream.take();
    let acknowledgement = options.acknowledgement;
    let live_call = options.live_call;
    let call_started = std::time::Instant::now();
    let log_call = live_call
        && options.interaction_mode
            == crate::functions::ai::native_tool_bridge::NativeInteractionMode::Interactive;
    let call_timing = Arc::new(CallTiming::default());
    let tool_gate = options.tool_gate.take();
    let ephemeral_user_context = options.ephemeral_user_context;
    let seed_taint = options.seed_taint;
    let shared_context = options.shared_context.take();
    let suppress_owner_notifications = options.suppress_owner_notifications;
    let compaction_requested = options.compaction_requested;
    let host_triage = options.triage.take();
    let legacy_memory_allowed = allows_legacy_owner_memory(
        options.legacy_memory_allowed,
        bot_memory.as_ref().map(|source| source.use_owner_memory),
        requester.as_ref(),
        nested_talk.is_some(),
    );
    let room_memory = options.legacy_memory_read_only
        || bot_memory.as_ref().is_some_and(|source| source.room)
        || requester.as_ref().is_some_and(|requester| {
            requester.audience == flow_like_types::bot_turn::TurnAudience::Room
        });
    let approval_gate = options.approval_gate.clone();
    let bot_turn_id = options.bot_turn_id.clone().or_else(|| {
        approval_gate
            .as_ref()
            .map(|gate| gate.turn_id().to_string())
    });
    options.attachments = attachments_manifest.clone().unwrap_or_default();
    let conversation_id = options.conversation_id.clone();
    let has_inbox_conversation = options.inbox_conversation_id.is_some();
    let conversation_key = options
        .inbox_conversation_id
        .clone()
        .or_else(|| conversation_id.clone());
    let run_id = Some(run_id.unwrap_or_else(flow_like_types::create_id));
    let _native_run = crate::functions::ai::native_tool_bridge::claim_run(
        &app_handle,
        run_id.as_deref().unwrap(),
        options,
    )
    .await?;
    if let Some(owner) = webview.as_deref() {
        let id = run_id.as_deref().expect("native run id");
        crate::functions::ai::native_tool_bridge::bind_auto_mode_owner(id, owner)?;
        if let Some(control) =
            crate::functions::ai::native_tool_bridge::auto_mode_announcement(id, owner)
        {
            let _ = channel.send(control.to_string());
        }
    }
    let identity_context = global_run_tool_context(None, run_id.clone(), String::new());
    let identity = crate::functions::ai::native_tool_bridge::run_identity(Some(&identity_context));
    let profile_id = &identity
        .as_ref()
        .ok_or("The owning FlowPilot run is no longer active.")?
        .profile_id;
    let profile = Some(
        copilot_profile_for(&app_handle, profile_id)
            .await
            .ok_or("The FlowPilot profile no longer exists.")?,
    );
    let mut model_state = (*state.0).clone();
    model_state.device_model_connector = None;
    let token = match identity
        .as_ref()
        .and_then(|identity| identity.auth.as_ref())
    {
        Some(binding) => Some(
            crate::execution_credentials::authorize_native_models(&mut model_state, binding)
                .await?,
        ),
        None => {
            if token.is_some() {
                if let Some(identity) = &identity {
                    crate::native_auth::request_login(identity.profile_id.clone());
                }
                return Err(
                    "The desktop session needs sign-in before this run can continue.".into(),
                );
            }
            None
        }
    };
    if let Some(recovery) = &recovery
        && let Some(checkpoint) = recovery.load().await.map_err(|error| error.to_string())?
        && let Some(message) = flow_like::flow::copilot::run_recovery::finished_reply(&checkpoint)
            .map_err(|error| error.to_string())?
    {
        usage.restore(&checkpoint);
        if identity
            .as_ref()
            .and_then(|identity| identity.auth.as_ref())
            .is_some_and(|auth| !auth.is_current())
        {
            return Err(
                "The desktop session changed before the saved reply could be delivered.".into(),
            );
        }
        let _ = channel.send(message.clone());
        return Ok(UnifiedCopilotResponse {
            message,
            commands: Vec::new(),
            suggestions: Vec::new(),
            components: Vec::new(),
            canvas_settings: None,
            root_component_id: None,
            flowscript_workspace: None,
            flow_ir_commit: None,
            active_scope: scope,
        });
    }
    let model_selection = FlowPilotModelSelection::parse(model_id);
    // Without a webview nobody can answer questions or see inline pages, so a bot gets only the
    // tools this desktop runs natively.
    let tool_host = match webview {
        Some(_) => BotToolHost::Chat,
        None => BotToolHost::Native,
    };
    let mut bot = bot_chat::load_bot(
        &app_handle,
        bot_id.as_deref(),
        identity.as_ref(),
        profile.as_deref(),
        tool_host,
    )
    .await?;
    if let Some(bot) = bot.as_ref().filter(|bot| bot.account)
        && let Some(binding) = identity
            .as_ref()
            .and_then(|identity| identity.auth.as_ref())
    {
        model_state.request_authorizer =
            Some(crate::execution_credentials::native_bot_model_authorizer(
                binding.clone(),
                bot.context.bot_id.clone(),
                bot_turn_id.clone(),
            ));
    }
    let model_state = Arc::new(model_state);
    if let Some(bot) = bot.as_mut() {
        let context = std::sync::Arc::make_mut(&mut bot.context);
        context.host_tools =
            std::mem::take(&mut context.host_tools).with_user_context(has_inbox_conversation);
        if let Some(notes) = notes {
            context.host_tools = std::mem::take(&mut context.host_tools).with_notes(notes);
        }
        if let Some(trail) = trail {
            context.host_tools = std::mem::take(&mut context.host_tools).with_trail(trail);
        }
        if let Some(files) = reply_files {
            context.host_tools = std::mem::take(&mut context.host_tools).with_reply_files(files);
        }
        if let Some(proposals) = discussion {
            context.host_tools = std::mem::take(&mut context.host_tools).with_discussion(proposals);
        }
        if let Some(key) = conversation_key {
            context.host_tools = std::mem::take(&mut context.host_tools)
                .with_conversation_key(key)
                .with_compaction_requested(compaction_requested);
        }
        std::sync::Arc::make_mut(&mut bot.context).recovery = recovery.map(Into::into);
        std::sync::Arc::make_mut(&mut bot.context).acknowledgement = acknowledgement;
        std::sync::Arc::make_mut(&mut bot.context).live_call = live_call;
        std::sync::Arc::make_mut(&mut bot.context).spoken_drafts = reply_stream.is_some();
        std::sync::Arc::make_mut(&mut bot.context).tool_gate = tool_gate;
        std::sync::Arc::make_mut(&mut bot.context).ephemeral_user_context = ephemeral_user_context;
        std::sync::Arc::make_mut(&mut bot.context).seed_taint = seed_taint;
        std::sync::Arc::make_mut(&mut bot.context).suppress_owner_notifications =
            suppress_owner_notifications;
    }
    if let (Some(bot), Some(requester)) = (bot.as_mut(), requester) {
        std::sync::Arc::make_mut(&mut bot.context).requester = Some(requester);
    }
    let talk = match bot.as_ref().filter(|bot| !bot.context.acknowledgement) {
        Some(bot) => {
            bot_talk::talk_for(
                &app_handle,
                &bot.context,
                nested_talk,
                answered_round.as_ref(),
                approval_gate,
                profile_id,
                run_id.as_deref().unwrap_or_default(),
            )
            .await
        }
        None => None,
    };
    let _workspace = bot
        .as_ref()
        .and_then(|bot| bot.admit_workspace(run_id.as_deref().expect("native run id")));
    // A capabilities bot always runs on the Bits path, on the model its policy and this desktop
    // allow. Flux uses its configured primary/fallback list, or the chat selection when unset.
    let bot_model = match (&bot, &profile) {
        (Some(bot), profile) if bot.runs_flowpilot() => {
            bot_chat::flowpilot_model(&model_state, profile.as_deref(), bot).await?
        }
        (Some(bot), Some(profile)) => Some(
            bot_chat::bot_model(
                &model_state,
                profile,
                bot,
                bot_chat::chat_bits_model(&model_selection),
                live_call,
            )
            .await?,
        ),
        _ => None,
    };
    if let (Some(model_id), Some(id)) = (bot_model.as_deref(), run_id.as_deref()) {
        let _ = channel.send(
            crate::functions::ai::native_tool_bridge::run_model_announcement(id, model_id)
                .to_string(),
        );
    }
    // Its assistants run on the bot's sub-task model when this desktop can run it, else on that
    // model.
    let assistant_model = match (&bot, &profile) {
        (Some(bot), Some(profile)) => {
            flow_like::flow::copilot::resolve_subtask_model(
                &model_state,
                Some(profile.as_ref()),
                bot.context.subtask_model.as_deref(),
                bot_model.as_deref(),
            )
            .await
        }
        _ => None,
    };
    let mut history = history.unwrap_or_default();
    let mut user_prompt = user_prompt;
    let mut user_context = user_context;
    let headless_memory = match (bot.as_mut(), profile.as_deref(), bot_memory) {
        (Some(bot), Some(profile), Some(source)) => {
            flow_like::flow::copilot::memory_open::open_for_run(
                &model_state,
                profile,
                &mut bot.context,
                bot_model.as_deref(),
                source,
                embedding_model_id.as_deref(),
                token.clone(),
                run_id.as_deref(),
            )
            .await
        }
        _ => None,
    };
    // A turn answering shared context keeps the host's prompt and history: memory holds only
    // value-free notes of it. Memory turns read live session snapshots from their own section.
    if let Some(memory) = &headless_memory {
        if !ephemeral_user_context {
            history = memory
                .prepared()
                .history
                .iter()
                .map(|message| UnifiedChatMessage {
                    role: if message.role == flow_like_bot_memory::model::Role::Assistant {
                        flow_like::flow::copilot::ChatRole::Assistant
                    } else {
                        flow_like::flow::copilot::ChatRole::User
                    },
                    content: message.text.clone(),
                    images: None,
                })
                .collect();
            user_prompt = memory.prompt().to_string();
        }
        let sections = [
            user_context.filter(|context| !context.trim().is_empty()),
            Some(memory.context().to_string()),
            shared_context.filter(|_| !ephemeral_user_context),
        ];
        user_context = Some(
            sections
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join("\n\n"),
        );
    }
    let attachments_manifest = attachments_manifest.unwrap_or_default();
    let context = match &bot {
        Some(bot) if !bot.runs_flowpilot() => bot_platform_context(
            &bot.context,
            PlatformContextInput {
                user_context: user_context.as_deref(),
                active_profile: profile
                    .as_deref()
                    .map(|profile| (profile.name.as_str(), profile.id.as_str())),
                switchable_profiles: &[],
                open_board: board_context.as_ref(),
                open_data_studio: data_studio_context.as_ref(),
                pointed_at: pointed_at.as_ref(),
                attachments: &with_chat_file_handles(&attachments_manifest),
            },
        ),
        _ => {
            build_global_agent_context(
                &app_handle,
                profile.as_deref(),
                user_context.as_deref(),
                board_context.as_ref(),
                data_studio_context.as_ref(),
                pointed_at.as_ref(),
                &attachments_manifest,
            )
            .await
        }
    };

    // Attachments arrive as URLs (local tmp files / presigned uploads, like the simple chat) and
    // are resolved to base64 images here, right before the model call.
    let current_images = {
        let mut images = current_images.unwrap_or_default();
        if let Some(urls) = attachment_urls.as_deref() {
            images.extend(resolve_attachment_images(urls).await);
        }
        (!images.is_empty()).then_some(images)
    };

    // Profile-scoped semantic memory, enabled only when the user selected an embedding model.
    // Shared by every backend so recall and the memory tools behave identically regardless of
    // the selected model. A bot remembers only with `memory` (FlowPilot bots always), on its own
    // embedding model when it has one.
    let chat_embedding_model_id = embedding_model_id.clone();
    let embedding_model_id = match &bot {
        Some(bot) => bot
            .context
            .memory_model(embedding_model_id.as_deref())
            .map(str::to_string),
        None => embedding_model_id,
    };
    let embedding_model_id = embedding_model_id
        .filter(|_| legacy_memory_allowed && (headless_memory.is_none() || room_memory));
    let memory =
        if let (Some(profile_arc), Some(embedding_id)) = (&profile, embedding_model_id.as_ref()) {
            match profile_arc
                .find_bit(embedding_id, model_state.http_client.clone())
                .await
            {
                Ok(bit) => {
                    let usage_context = run_id.as_ref().map(|run_id| ModelUsageContext {
                        app_id: None,
                        run_id: Some(run_id.clone()),
                        api_base_url: None,
                    });
                    // A bot keeps its own memory; FlowPilot (and Flux, for now) the profile's.
                    let memory_scope = match &bot {
                        Some(bot) => bot.context.memory_scope(&profile_arc.id),
                        None => MemoryScope::Profile(profile_arc.id.clone()),
                    };
                    match AssistantMemory::open(
                        model_state.clone(),
                        None,
                        &memory_scope,
                        &bit,
                        token.clone(),
                        usage_context,
                    )
                    .await
                    {
                        Ok(memory) => Some(Arc::new(if room_memory {
                            memory.read_only()
                        } else {
                            memory
                        })),
                        Err(error) => {
                            eprintln!("[global_chat] memory init failed: {error}");
                            None
                        }
                    }
                }
                Err(error) => {
                    eprintln!("[global_chat] embedding model '{embedding_id}' not found: {error}");
                    None
                }
            }
        } else {
            None
        };

    // Register the run (if the frontend gave a run id) and stream through a mirror channel that
    // buffers every chunk + forwards to the live webview channel, so a reload can re-attach and
    // replay via `global_chat_resume`. Without a run id, stream straight to the raw channel.
    // The run's channel is registered under the frontend run id before any backend starts, so
    // every nested/delegated run joins it and the frontend can address it from the first frame.
    let chat_channel = InProcessChannel::register(
        run_id.clone().unwrap_or_else(flow_like_types::create_id),
        COPILOT_RUN_CHANNEL_LIFETIME,
    )
    .await;
    let _tool_owner = webview
        .as_deref()
        .map(|label| claim_frontend_tool_owner(chat_channel.channel_id(), label));
    let run = run_id
        .as_ref()
        .map(|id| register_global_chat_run(id, channel.clone(), chat_channel.clone()));
    let mut run_guard = run_id
        .as_ref()
        .zip(run.as_ref())
        .map(|(id, run)| GlobalChatRunGuard {
            run_id: id.clone(),
            run: run.clone(),
            retain_for_resume: webview.is_some(),
            completed: false,
        });
    if let (Some(run_id), Some(run)) = (run_id.as_ref(), run.as_ref()) {
        drop(forward_channel_cancel_to_run(
            run_id.clone(),
            chat_channel.clone(),
            run.done_rx.clone(),
        ));
        if webview.is_some() {
            crate::utils::emit_to_ui(
                &app_handle,
                GLOBAL_CHAT_CHANNEL_EVENT,
                GlobalChatChannelAnnouncement {
                    run_id: run_id.clone(),
                    channel: chat_channel.handle(),
                },
            );
        }
    }
    let sink = match &run {
        Some(run) => global_chat_run_channel(run.clone()),
        None => channel,
    };
    let sink = Channel::new(move |body: InvokeResponseBody| {
        let chunk = match &body {
            InvokeResponseBody::Json(json) => serde_json::from_str::<String>(json).ok(),
            InvokeResponseBody::Raw(bytes) => String::from_utf8(bytes.clone()).ok(),
        };
        if let Some(chunk) = chunk {
            usage.observe(&chunk);
            sink.send(chunk)?;
        }
        Ok(())
    });
    crate::functions::ai::native_tool_bridge::set_run_stream(
        run_id.as_deref().expect("native run id"),
        sink.clone(),
    );
    let source_user_prompt = user_prompt.clone();
    let mut global_tool_context = global_run_tool_context(
        profile.as_ref().map(|profile| profile.id.clone()),
        run_id.clone(),
        source_user_prompt.clone(),
    );
    global_tool_context.conversation_id = conversation_id;
    global_tool_context.bot = bot.as_ref().map(|bot| {
        Arc::new(crate::functions::ai::native_bot_tools::BotToolRuntime {
            account: bot.account,
            context: bot.context.clone(),
            state: model_state.clone(),
            profile: profile.clone(),
            token: token.clone(),
            model_id: bot_model
                .clone()
                .or_else(|| model_selection.model_id.clone()),
            assistant_model_id: assistant_model.clone(),
            embedding_model_id: bot
                .context
                .embedding_model
                .clone()
                .or(chat_embedding_model_id),
            run_id: run_id.clone(),
            turn_id: bot_turn_id.clone(),
        })
    });

    let backend = match &bot {
        Some(bot)
            if bot.context.acknowledgement || !bot.runs_flowpilot() || bot_model.is_some() =>
        {
            FlowPilotChatBackend::Bits
        }
        _ => model_selection.backend,
    };
    let result = async {
        match backend {
            FlowPilotChatBackend::Agent(FlowPilotAgentBackendKind::GithubCopilot) => {
                let model_id = model_selection
                    .model_id
                    .as_deref()
                    .filter(|model_id| !model_id.trim().is_empty())
                    .ok_or_else(|| "GitHub Copilot backend requires a model id".to_string())?;
                let context = context_with_memory(
                    bot_chat::agent_context(context, bot.as_ref()),
                    memory.as_ref(),
                    &user_prompt,
                )
                .await;

                instrumented_agent_stage(
                    &app_handle,
                    FlowPilotAgentBackendKind::GithubCopilot,
                    AGENT_STAGE_RUN,
                    with_reasoning_effort_fallback(reasoning_effort.as_deref(), |effort| {
                        copilot_sdk_chat_internal(
                            app_handle.clone(),
                            model_id,
                            effort,
                            scope,
                            None,
                            None,
                            &[],
                            None,
                            None,
                            user_prompt.clone(),
                            source_user_prompt.clone(),
                            source_user_prompt.clone(),
                            None,
                            current_images.clone(),
                            history.clone(),
                            sink.clone(),
                            Some(context.clone()),
                            memory.clone(),
                            Some(global_tool_context.clone()),
                            // Register under the frontend run id so cancel_copilot_chat can stop
                            // this run (the e2e runner and the UI stop button both cancel by that
                            // id).
                            run_id.clone(),
                            false,
                            false,
                        )
                    }),
                )
                .await
            }
            FlowPilotChatBackend::Agent(agent_backend) => {
                let model_id = model_selection
                    .model_id
                    .clone()
                    .unwrap_or_else(|| "default".to_string());
                let context = context_with_memory(
                    bot_chat::agent_context(context, bot.as_ref()),
                    memory.as_ref(),
                    &user_prompt,
                )
                .await;

                instrumented_agent_stage(
                    &app_handle,
                    agent_backend,
                    AGENT_STAGE_RUN,
                    with_reasoning_effort_fallback(reasoning_effort.as_deref(), |effort| {
                        external_code_agent_chat_internal(
                            app_handle.clone(),
                            agent_backend,
                            &model_id,
                            effort,
                            scope,
                            None,
                            None,
                            &[],
                            None,
                            None,
                            user_prompt.clone(),
                            source_user_prompt.clone(),
                            source_user_prompt.clone(),
                            None,
                            current_images.clone(),
                            history.clone(),
                            sink.clone(),
                            Some(context.clone()),
                            memory.clone(),
                            Some(global_tool_context.clone()),
                            // Register under the frontend run id so cancel_copilot_chat can stop
                            // this run (the e2e runner and the UI stop button both cancel by that
                            // id).
                            run_id.clone(),
                            false,
                            false,
                        )
                    }),
                )
                .await
            }
            FlowPilotChatBackend::Bits => {
                // Profile ("Bits") models are made tool-capable via the same rig machinery the board
                // copilot uses for Bits (get_model + rig agent + manual tool loop), but with the platform
                // tools + global prompt. Platform tools run through the frontend bridge (GLOBAL event).
                // The whole loop lives in core (`run_platform_chat`); the desktop only supplies the
                // Tauri-backed tool bridge and token sink. Memory recall happens inside the loop.
                let (run_cancellation, _run_registration) = register_copilot_run(run_id.as_deref());
                let desktop_bridge = DesktopPlatformBridge {
                    bridge: crate::functions::ai::frontend_tool_bridge::FrontendToolBridge::new_with_event(
                        app_handle.clone(),
                        crate::functions::ai::frontend_tool_bridge::GLOBAL_FRONTEND_TOOL_EVENT,
                        chat_channel.clone(),
                    )
                    .with_context(Some(global_tool_context)),
                    tool_set: FrontendPlatformToolSet::Global,
                    cancellation: run_cancellation.clone(),
                    // Lets the core loop drain this run's channel inbox between tool rounds.
                    steerable: true,
                };
                let bridge: Arc<dyn PlatformToolBridge> = match &bot {
                    Some(bot) if !bot.runs_flowpilot() => {
                        Arc::new(bot_chat::BotDesktopBridge(
                            desktop_bridge,
                            bot.context.workspace_app_id.clone(),
                        ))
                    }
                    _ => Arc::new(desktop_bridge),
                };
                let bridge: Arc<dyn PlatformToolBridge> = match room_updates {
                    Some(updates) => Arc::new(RoomUpdatesBridge::new(bridge, updates)),
                    None => bridge,
                };

                let board_history: Vec<flow_like::flow::copilot::ChatMessage> = history
                    .into_iter()
                    .map(|m| flow_like::flow::copilot::ChatMessage {
                        role: m.role,
                        content: m.content,
                        images: m.images,
                    })
                    .collect();

                call_timing.model_ready(
                    call_started,
                    bot_model
                        .as_deref()
                        .or(model_selection.model_id.as_deref())
                        .unwrap_or_default(),
                );
                let token_timing = call_timing.clone();
                let model_announcement = RootModelAnnouncement::new(run_id.clone());
                let on_token = move |token: String| {
                    token_timing.first_token(call_started);
                    if let Some(announcement) = model_announcement.announce_resolution(&token) {
                        let _ = sink.send(announcement);
                    }
                    if let Some(reply) = &reply_stream {
                        reply.push(&token);
                    }
                    let _ = sink.send(token);
                };

                let thinking = Some(match &bot {
                    Some(bot) if bot.context.live_call => {
                        flow_like::flow::copilot::bot_thinking(true)
                    }
                    _ => flowpilot_thinking(reasoning_effort.as_deref()),
                });
                // Model and tool state must not inflate the enclosing native run's future.
                let platform_chat = async {
                    match bot {
                        Some(mut bot) => {
                            let triage = host_triage.and_then(|triage| {
                                flow_like_bot_host::triage::accept(
                                    std::sync::Arc::make_mut(&mut bot.context),
                                    profile.as_deref().map_or("", |profile| profile.id.as_str()),
                                    Some(triage),
                                )
                            });
                            Box::pin(run_bot_chat_with_triage(
                                model_state.clone(),
                                profile,
                                bot.context,
                                context,
                                user_prompt,
                                current_images,
                                board_history,
                                bot_model.or(model_selection.model_id),
                                thinking,
                                token,
                                bridge,
                                memory,
                                Some(on_token),
                                talk,
                                triage,
                            ))
                            .await
                        }
                        None => {
                            Box::pin(run_platform_chat(
                                model_state.clone(),
                                profile,
                                context,
                                user_prompt,
                                current_images,
                                board_history,
                                model_selection.model_id,
                                thinking,
                                token,
                                bridge,
                                memory,
                                Some(on_token),
                            ))
                            .await
                        }
                    }
                };
                let message = tokio::select! {
                    result = platform_chat => result.map_err(|error| error.to_string())?,
                    _ = run_cancellation.cancelled() => {
                        return Err("FlowPilot Bits run was cancelled".to_string());
                    }
                };

                Ok(UnifiedCopilotResponse {
                    message,
                    commands: Vec::new(),
                    suggestions: Vec::new(),
                    components: Vec::new(),
                    canvas_settings: None,
                    root_component_id: None,
                    flowscript_workspace: None,
                    flow_ir_commit: None,
                    active_scope: scope,
                })
            }
        }
    }
    .await;

    if log_call {
        call_timing.log(
            call_started,
            bot_turn_id.as_deref().unwrap_or_default(),
            bot_id.as_deref().unwrap_or_default(),
            result.is_ok(),
        );
    }

    if let Some(guard) = &mut run_guard {
        guard.completed = true;
    } else {
        release_run_channel(&chat_channel).await;
    }

    result
}

/// Append the shared memory recall/instruction sections to the platform context for the agent
/// backends, whose system prompt is assembled here (the Bits path does the same inside
/// `PlatformCopilot::chat`).
async fn context_with_memory(
    context: String,
    memory: Option<&Arc<AssistantMemory>>,
    user_prompt: &str,
) -> String {
    match memory {
        Some(memory) => format!("{context}{}", memory.prompt_sections(user_prompt).await),
        None => context,
    }
}

/// Stored-memory count + the embedding model that produced them, so the UI can warn before
/// switching to an incompatible embedding model. `bot_id` reads the memory that bot's chat uses:
/// its own, or for Flux (`flux` or its row) FlowPilot's memory of the profile, as without one.
#[tauri::command]
pub async fn global_chat_memory_status(
    app_handle: AppHandle,
    state: State<'_, TauriFlowLikeState>,
    profile_id: String,
    bot_id: Option<String>,
) -> Result<MemoryStatus, String> {
    let scope = bot_chat::resolved_memory_scope(&app_handle, profile_id, bot_id.as_deref()).await?;
    AssistantMemory::status(state.0.clone(), None, &scope)
        .await
        .map_err(|e| e.to_string())
}

/// Delete all memories of FlowPilot in a profile, or of one bot (used when the user switches the
/// embedding model).
#[tauri::command]
pub async fn global_chat_clear_memory(
    app_handle: AppHandle,
    state: State<'_, TauriFlowLikeState>,
    profile_id: String,
    bot_id: Option<String>,
) -> Result<(), String> {
    let scope = bot_chat::resolved_memory_scope(&app_handle, profile_id, bot_id.as_deref()).await?;
    AssistantMemory::clear(state.0.clone(), None, &scope)
        .await
        .map_err(|e| e.to_string())
}

/// List saved memories (newest first) of FlowPilot in a profile, or of one bot, so the UI can
/// review and manage them.
#[tauri::command]
pub async fn global_chat_list_memories(
    app_handle: AppHandle,
    state: State<'_, TauriFlowLikeState>,
    profile_id: String,
    bot_id: Option<String>,
) -> Result<Vec<MemoryEntry>, String> {
    let scope = bot_chat::resolved_memory_scope(&app_handle, profile_id, bot_id.as_deref()).await?;
    AssistantMemory::list(state.0.clone(), None, &scope)
        .await
        .map_err(|e| e.to_string())
}

/// Delete a single saved memory by id.
#[tauri::command]
pub async fn global_chat_delete_memory(
    app_handle: AppHandle,
    state: State<'_, TauriFlowLikeState>,
    profile_id: String,
    id: String,
    bot_id: Option<String>,
) -> Result<(), String> {
    let scope = bot_chat::resolved_memory_scope(&app_handle, profile_id, bot_id.as_deref()).await?;
    AssistantMemory::delete_entry(state.0.clone(), None, &scope, &id)
        .await
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod lifecycle_tests {
    use super::*;

    #[test]
    fn explicit_model_selection_announces_resolved_root_bit_once() {
        let announcement = RootModelAnnouncement::new(Some("run-1".into()));
        for frame in [
            "ordinary text",
            "<model_resolved>invalid</model_resolved>",
            "<model_resolved>{\"bit_id\":\"\"}</model_resolved>",
        ] {
            assert!(announcement.announce_resolution(frame).is_none());
        }
        let resolved = |bit_id: &str| {
            flow_like::flow::copilot::stream::stream_frame(
                "model_resolved",
                &serde_json::json!({
                    "bit_id": bit_id,
                    "provider_name": "custom:claude-code",
                    "configured_model_id": "opus",
                    "model_id": "opus",
                }),
            )
        };
        let frame = announcement
            .announce_resolution(&resolved("actual-bit"))
            .unwrap();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&frame).unwrap(),
            serde_json::json!({
                "type": "native_run_model", "run_id": "run-1", "model_id": "actual-bit",
            }),
        );
        assert!(
            announcement
                .announce_resolution(&resolved("nested-bit"))
                .is_none()
        );
        assert!(
            RootModelAnnouncement::new(None)
                .announce_resolution(&resolved("actual-bit"))
                .is_none()
        );
    }

    // Inspect the concrete async return type without constructing a Tauri app or polling it.
    macro_rules! future_size {
        ($function:path; $($argument:ident),+ $(,)?) => {{
            const fn size<$($argument,)+ F: std::future::Future>(
                _: fn($($argument),+) -> F,
            ) -> usize {
                std::mem::size_of::<F>()
            }
            size($function)
        }};
    }

    // Evaluate this during `cargo check --tests`, without linking the desktop test app.
    const _: () = {
        // Leave room for UIKit and Tauri's repeated by-value moves on iOS's 1 MiB main stack.
        const COMMAND: usize = future_size!(
            global_chat;
            A0, A1, A2, A3, A4, A5, A6, A7, A8, A9, A10,
            A11, A12, A13, A14, A15, A16, A17, A18, A19, A20, A21, A22, A23,
        );
        const NATIVE: usize = future_size!(
            global_chat_native;
            A0, A1, A2, A3, A4, A5, A6, A7, A8, A9, A10,
            A11, A12, A13, A14, A15, A16, A17, A18, A19, A20,
        );
        assert!(
            COMMAND <= 16 * 1024,
            "global_chat future exceeds the iOS stack budget"
        );
        // The native run is boxed before dispatch. Bound its construction on the worker separately.
        assert!(
            NATIVE <= 64 * 1024,
            "global_chat_native future exceeds its worker stack budget"
        );
    };

    #[test]
    fn nested_bots_need_an_authoritative_source_for_private_memory() {
        for (explicit, source, nested, expected) in [
            (None, None, false, true),
            (None, None, true, false),
            (Some(true), None, true, false),
            (None, Some(false), true, false),
            (None, Some(true), true, true),
            (Some(true), Some(false), false, false),
            (Some(false), Some(true), false, false),
        ] {
            assert_eq!(
                allows_legacy_owner_memory(explicit, source, None, nested),
                expected,
            );
        }
    }

    async fn fixture(id: &str, retain_for_resume: bool) -> GlobalChatRunGuard {
        let channel = InProcessChannel::register(id, Duration::from_secs(60)).await;
        GlobalChatRunGuard {
            run_id: id.to_owned(),
            run: register_global_chat_run(id, Channel::new(|_| Ok(())), channel),
            retain_for_resume,
            completed: false,
        }
    }

    async fn wait_for_release(id: &str) {
        tokio::time::timeout(Duration::from_secs(1), async {
            while InProcessChannel::lookup(id).await.is_some() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("native channel released");
    }

    #[tokio::test]
    async fn native_action_timeout_cleans_up_run_and_backend() {
        let id = flow_like_types::create_id();
        let guard = fixture(&id, false).await;
        let run = guard.run.clone();
        let (cancelled, backend_guard) = register_copilot_run(Some(&id));
        let result = tokio::time::timeout(Duration::from_millis(1), async move {
            let _guard = guard;
            let _backend_guard = backend_guard;
            std::future::pending::<()>().await;
        })
        .await;
        assert!(result.is_err());
        assert!(cancelled.is_cancelled());
        assert!(*run.done_rx.borrow());
        assert!(global_chat_run(&id).is_none());
        wait_for_release(&id).await;
        assert!(run.channel.is_cancelled().await);
    }

    #[tokio::test]
    async fn successful_native_action_releases_without_channel_cancellation() {
        let id = flow_like_types::create_id();
        let mut guard = fixture(&id, false).await;
        let run = guard.run.clone();
        guard.completed = true;
        drop(guard);
        assert!(*run.done_rx.borrow());
        assert!(global_chat_run(&id).is_none());
        wait_for_release(&id).await;
        assert!(!run.channel.is_cancelled().await);
    }

    #[tokio::test]
    async fn stale_native_action_cleanup_preserves_replacement_run() {
        let id = flow_like_types::create_id();
        let stale = fixture(&id, false).await;
        let old_run = stale.run.clone();
        let current = fixture(&id, false).await;
        let (current_token, _backend_guard) = register_copilot_run(Some(&id));
        old_run
            .channel
            .push(ChannelPush {
                channel_id: id.clone(),
                request_id: None,
                kind: ChannelPushKind::Cancel,
                value: serde_json::Value::Null,
            })
            .await;
        forward_channel_cancel_to_run(id.clone(), old_run.channel.clone(), old_run.done_rx.clone())
            .await
            .unwrap();
        drop(stale);
        tokio::time::timeout(Duration::from_secs(1), async {
            while !old_run.channel.is_cancelled().await {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert!(!current_token.is_cancelled());
        assert!(!current.run.channel.is_cancelled().await);
        assert!(Arc::ptr_eq(&global_chat_run(&id).unwrap(), &current.run));
        assert!(Arc::ptr_eq(
            &InProcessChannel::lookup(&id).await.unwrap(),
            &current.run.channel,
        ));
        drop(current);
        wait_for_release(&id).await;
    }

    #[tokio::test]
    async fn foreground_completion_preserves_resume_buffer() {
        let id = flow_like_types::create_id();
        let mut guard = fixture(&id, true).await;
        guard.completed = true;
        let run = guard.run.clone();
        drop(guard);
        assert!(*run.done_rx.borrow());
        assert!(Arc::ptr_eq(&global_chat_run(&id).unwrap(), &run));
        assert!(!run.channel.is_cancelled().await);
        GLOBAL_CHAT_RUNS.remove(&id);
        release_run_channel(&run.channel).await;
    }
}
