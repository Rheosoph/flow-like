//! Warms what a bot's next turn reuses when a person starts typing or speaking to it. Nothing
//! here sends a model request, asks the person anything or writes a message: it resolves access
//! as the turn does, then primes the caches the turn reads (credentials, the hub's Bit
//! definitions, the opened memory session with its models, the code sandbox).

use std::{
    collections::HashMap,
    sync::{
        LazyLock, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use flow_like::flow::copilot::{
    bot_warm, decision_model::resolve_decision_model, memory_open, resolve_host_completion_model,
};
use flow_like_types::bot_turn::INTERACTIVE_HOST_PREFIX;
use tauri::{AppHandle, State};

use super::super::{backend_types::FlowPilotModelSelection, chat::copilot_profile_for};
use super::bot_chat;
use crate::bot_host::interactive::{InteractiveArgs, open_for_app};
use crate::state::TauriFlowLikeState;

const WARM_WINDOW: Duration = Duration::from_secs(60);
const MAX_WARMS_IN_FLIGHT: usize = 2;
const MAX_TRACKED: usize = 256;

type Window = HashMap<(String, String), Instant>;

static WINDOWS: LazyLock<Mutex<Window>> = LazyLock::new(Default::default);
static IN_FLIGHT: AtomicUsize = AtomicUsize::new(0);

/// Whether a warm-up of this conversation may run now: none ran in the last window.
fn claim_window(windows: &mut Window, bot_id: &str, conversation_id: &str, now: Instant) -> bool {
    windows.retain(|_, at| now.duration_since(*at) < WARM_WINDOW);
    if windows.len() >= MAX_TRACKED {
        return false;
    }
    let key = (bot_id.to_owned(), conversation_id.to_owned());
    if windows.contains_key(&key) {
        return false;
    }
    windows.insert(key, now);
    true
}

struct InFlight;

impl InFlight {
    fn enter() -> Option<Self> {
        IN_FLIGHT
            .try_update(Ordering::AcqRel, Ordering::Acquire, |count| {
                (count < MAX_WARMS_IN_FLIGHT).then_some(count + 1)
            })
            .ok()
            .map(|_| Self)
    }
}

impl Drop for InFlight {
    fn drop(&mut self) {
        IN_FLIGHT.fetch_sub(1, Ordering::AcqRel);
    }
}

#[derive(Default)]
struct Warmed {
    credentials: bool,
    model: bool,
    memory: Option<bool>,
    decision: bool,
    code: bool,
}

/// Prepares the next turn of `bot_id` in `conversation_id` while the person is still typing or
/// speaking. Failures stay at debug level: the turn does its own preparation either way.
#[tauri::command]
pub async fn bot_warm_turn(
    app_handle: AppHandle,
    state: State<'_, TauriFlowLikeState>,
    bot_id: String,
    conversation_id: String,
    model_id: Option<String>,
    embedding_model_id: Option<String>,
    live_call: Option<bool>,
) -> Result<(), String> {
    let claimed = claim_window(
        &mut WINDOWS
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()),
        &bot_id,
        &conversation_id,
        Instant::now(),
    );
    let Some(_slot) = claimed.then(InFlight::enter).flatten() else {
        return Ok(());
    };
    let started = Instant::now();
    match warm(
        &app_handle,
        &state.0,
        &bot_id,
        &conversation_id,
        model_id,
        embedding_model_id,
        live_call.unwrap_or(false),
    )
    .await
    {
        Ok(Some(warmed)) => tracing::info!(
            target: "bot_turn_warm",
            %bot_id,
            %conversation_id,
            credentials = warmed.credentials,
            model = warmed.model,
            memory = ?warmed.memory,
            decision = warmed.decision,
            code = warmed.code,
            ms = started.elapsed().as_millis() as u64,
            "bot_turn_warm"
        ),
        Ok(None) => {}
        Err(error) => tracing::debug!(%error, %bot_id, "bot_turn_warm skipped"),
    }
    Ok(())
}

async fn warm(
    app: &AppHandle,
    state: &std::sync::Arc<flow_like::state::FlowLikeState>,
    bot_id: &str,
    conversation_id: &str,
    model_id: Option<String>,
    embedding_model_id: Option<String>,
    live_call: bool,
) -> Result<Option<Warmed>, String> {
    let Some(run) = open_for_app(
        app,
        bot_id,
        InteractiveArgs {
            conversation_id: conversation_id.to_owned(),
            trigger_message_id: String::new(),
            client_run_id: format!("{INTERACTIVE_HOST_PREFIX}warm"),
        },
    )
    .await
    else {
        return Ok(None);
    };
    let Some(newest) = run.newest_message_id().await else {
        return Ok(None);
    };
    let run = run.answering(newest);

    let profile_id = current_profile_id(app).await?;
    let identity = bot_chat::profile_identity(app, &profile_id).await?;
    let profile = copilot_profile_for(app, &profile_id)
        .await
        .ok_or("The profile no longer exists")?;
    let mut warmed = Warmed::default();
    let mut model_state = (**state).clone();
    model_state.device_model_connector = None;
    let token = match identity
        .as_ref()
        .and_then(|identity| identity.auth.as_ref())
    {
        Some(binding) => {
            let token =
                crate::execution_credentials::authorize_native_models(&mut model_state, binding)
                    .await?;
            model_state.device_model_connector = None;
            warmed.credentials = true;
            Some(token)
        }
        None => None,
    };
    let Some(bot) = bot_chat::load_bot(
        app,
        Some(bot_id),
        identity.as_ref(),
        Some(profile.as_ref()),
        flow_like::flow::copilot::BotToolHost::Chat,
    )
    .await?
    else {
        return Ok(None);
    };
    if bot.account
        && let Some(binding) = identity
            .as_ref()
            .and_then(|identity| identity.auth.as_ref())
    {
        model_state.request_authorizer =
            Some(crate::execution_credentials::native_bot_model_authorizer(
                binding.clone(),
                bot.context.bot_id.clone(),
                None,
            ));
    }
    let model_state = std::sync::Arc::new(model_state);

    let selection = FlowPilotModelSelection::parse(model_id);
    let bot_model = if bot.runs_flowpilot() {
        bot_chat::flowpilot_model(&model_state, Some(profile.as_ref()), &bot)
            .await
            .ok()
            .flatten()
    } else {
        bot_chat::bot_model(
            &model_state,
            &profile,
            &bot,
            bot_chat::chat_bits_model(&selection),
            live_call,
        )
        .await
        .ok()
    };
    warmed.model = bot_model.is_some();

    if let Some(source) = run.memory().await {
        match resolve_host_completion_model(&model_state, &profile, bot_model.as_deref()).await {
            Ok(completion) => {
                let models = memory_open::MemoryModels {
                    state: &model_state,
                    profile: &profile,
                    completion: &completion,
                    chat_embedding: embedding_model_id.as_deref(),
                    token: token.clone(),
                    run_id: None,
                    connection: None,
                };
                warmed.memory =
                    memory_open::warm_headless_memory(&models, &bot.context, source).await;
            }
            Err(error) => {
                tracing::debug!(%error, %bot_id, "bot_turn_warm found no model for memory")
            }
        }
    }

    if warmed.memory.is_none() && bot.context.decision_model.is_some() {
        warmed.decision = resolve_decision_model(
            &model_state,
            &profile,
            bot.context.decision_model.as_deref(),
            bot.context.decision_hosted_only,
            token,
            None,
        )
        .await
        .is_ok_and(|model| model.is_some());
        if warmed.decision {
            bot_warm::note_warmed(&format!("{bot_id}/{conversation_id}"), "decision");
        }
    }

    if bot
        .context
        .host_tools
        .runs(flow_like_bot_tools::code::CODE_RUN)
    {
        warmed.code =
            flow_like_bot_tools::code::prewarm(flow_like_bot_tools::code::default_backend(), None);
    }
    Ok(Some(warmed))
}

async fn current_profile_id(app: &AppHandle) -> Result<String, String> {
    let settings = crate::state::TauriSettingsState::construct(app)
        .await
        .map_err(|error| error.to_string())?;
    let profile = settings
        .lock()
        .await
        .get_current_profile()
        .map_err(|error| error.to_string())?;
    Ok(profile.hub_profile.id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_conversation_warms_once_per_window() {
        let mut windows = Window::new();
        let now = Instant::now();
        assert!(claim_window(&mut windows, "bot", "chat", now));
        assert!(!claim_window(
            &mut windows,
            "bot",
            "chat",
            now + Duration::from_secs(30)
        ));
        assert!(claim_window(&mut windows, "bot", "other", now));
        assert!(claim_window(&mut windows, "bot", "chat", now + WARM_WINDOW));
    }

    #[test]
    fn tracking_is_bounded() {
        let mut windows = Window::new();
        let now = Instant::now();
        for index in 0..MAX_TRACKED {
            assert!(claim_window(&mut windows, "bot", &index.to_string(), now));
        }
        assert!(!claim_window(&mut windows, "bot", "one more", now));
    }

    #[test]
    fn warms_in_flight_are_capped() {
        let first = InFlight::enter();
        let second = InFlight::enter();
        assert!(first.is_some() && second.is_some());
        assert!(InFlight::enter().is_none());
        drop(first);
        assert!(InFlight::enter().is_some());
    }
}
