//! Browser (server-side) endpoint for the global FlowPilot assistant.
//!
//! This is the HTTP counterpart of the desktop `global_chat` Tauri command. Both drive the same core
//! loop ([`run_platform_chat`]); the desktop supplies Tauri-backed hooks, the server supplies the
//! hooks here — a DB-loaded [`Profile`], the user's JWT as the model token, an SSE token sink, and a
//! [`PlatformToolBridge`] that round-trips interactive tools back to the browser.
//!
//! ## Backends
//! Only the profile ("Bits") provider models run server-side. The desktop agent-SDK backends (GitHub
//! Copilot / Codex / Claude Code) spawn local CLI subprocesses with on-disk OAuth and cannot run on a
//! shared server, so they are simply not offered here (see [`global_chat_backends`]).
//!
//! ## Metering
//! Hosted inference is metered by the shared model proxy. This route separately
//! meters its own orchestration: hosted-only sessions use the included AI budget,
//! while customer-funded or mixed sessions use cloud runtime. Studio's local
//! assistant path does not reach this route.
//!
//! ## Bidirectional tools
//! SSE is server→client only, but the platform tools (navigate, create app, delegate to the board /
//! widget copilots, ask the user) run in the browser and must return a value to the running loop.
//! The bridge emits a `tool_request` SSE frame — `{ requestId, toolName, arguments, approval,
//! channel }`, the desktop's Tauri-event shape plus the channel ticket — and blocks on the run's
//! [`Channel`]. The browser answers through that ticket's transport (`POST /channels/{run}/push`
//! on the HTTP transport, a cloud pub/sub otherwise), so the reply may land on a different process
//! than the streaming run (each AWS streaming-Lambda request gets its own instance). Stop and
//! steer ride the same channel as `cancel` / `inbound` pushes. Memory tools never reach the bridge
//! (handled in core). Runs are not resumable across a reconnect; a dropped stream lets pending
//! requests expire and get swept.

use std::{
    collections::HashSet,
    convert::Infallible,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use async_trait::async_trait;
use axum::{
    Extension, Json, Router,
    extract::{Path, Query, State},
    response::sse::{Event, KeepAlive, Sse},
    routing::{get, post},
};
use flow_like::bit::BitTypes;
use flow_like::copilot::{ChatImage, CopilotScope, UnifiedCopilotResponse, flowpilot_thinking};
use flow_like::flow::copilot::memory::{AssistantMemory, MemoryEntry, MemoryScope, MemoryStatus};
use flow_like::flow::copilot::platform::{PlatformToolBridge, run_internet_search};
use flow_like::flow::copilot::tool_grants::{ASKS_AGAIN_WEB_CONTENT, grant_set_aside};
use flow_like::flow::copilot::tool_spec::{
    HTTP_REQUEST_TOOL, INTERNET_SEARCH_TOOL, PlatformToolSpec, ResolvedToolApproval,
    find_data_studio_tool_spec, find_global_tool_spec, find_home_tool_spec_for_access,
    find_scout_tool_spec, missing_required_args, resolve_tool_approval,
};
use flow_like::flow::copilot::{
    AttachmentManifestEntry, BotToolset, ChatMessage, GlobalDataStudioContext,
    GlobalOpenBoardContext, GlobalPointedAt, PlatformContextInput, PlatformSpecialist,
    bot_platform_context, bot_talk::BotTalk, build_platform_context, find_bot_tool_spec,
    run_bot_chat_with_talk, run_platform_chat,
};
use flow_like::models::llm::ModelUsageContext;
use flow_like::profile::Profile;
use flow_like_types::bot::BotLocation;
use flow_like_types::channel::{Channel, ChannelOutcome, PollingChannel};
use flow_like_types::tokio::sync::{mpsc, oneshot};
use sea_orm::{ColumnTrait, EntityTrait, QueryFilter};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::copilot::{master_flow_like_state, user_access_token};
use crate::{
    channel::DbChannelStore,
    entity::{bit, profile},
    error::ApiError,
    middleware::jwt::AppUser,
    state::AppState,
};

mod attachments;
pub mod feedback;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/", post(global_chat))
        .route(
            "/feedback",
            axum::routing::put(feedback::upsert_global_chat_feedback),
        )
        .route(
            "/memory",
            get(global_chat_memory_status).delete(global_chat_clear_memory),
        )
        .route("/memory/entries", get(global_chat_list_memories))
        .route(
            "/memory/{id}",
            axum::routing::delete(global_chat_delete_memory),
        )
        .route("/backends", get(global_chat_backends))
}

const MAX_PROMPT_CHARS: usize = 20_000;
const MAX_HISTORY_MESSAGES: usize = 32;
const MAX_HISTORY_MESSAGE_CHARS: usize = 8_000;

// ---------------------------------------------------------------------------------------------
// Run ids and channels
// ---------------------------------------------------------------------------------------------

static RUN_COUNTER: AtomicU64 = AtomicU64::new(1);

/// Lifetime of a chat run's channel. Bounds what a turn that dies without cleanup can leave behind
/// (rows, transport credentials) and matches the STS cap for a chained AssumeRole.
const CHAT_CHANNEL_TTL_SECS: i64 = 3600;

pub(crate) fn next_run_id() -> String {
    let counter = RUN_COUNTER.fetch_add(1, Ordering::Relaxed);
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or_default();
    format!("global-chat-{millis}-{counter}")
}

/// One channel per chat run, keyed by the run id. On the HTTP transport the API polls its own
/// `Channel` rows; on a cloud transport the API process holds the waiter connection for the
/// streaming turn exactly like an executor would.
pub(crate) async fn build_chat_channel(
    state: &AppState,
    run_id: &str,
    sub: &str,
) -> Result<Arc<dyn Channel>, ApiError> {
    let issuer = &state.channels;
    let mint_error = |e: flow_like_types::Error| {
        ApiError::internal(format!("Failed to mint the FlowPilot channel: {e}"))
    };
    if issuer.backend().is_http() {
        let handle = issuer
            .http_handle(run_id, sub, None, CHAT_CHANNEL_TTL_SECS)
            .map_err(mint_error)?;
        return Ok(Arc::new(PollingChannel::new(
            DbChannelStore::new(state.db.clone(), sub, None),
            handle,
        )));
    }
    let grant = issuer
        .grant(run_id, sub, None, CHAT_CHANNEL_TTL_SECS)
        .await
        .map_err(mint_error)?;
    // Eager on purpose: stop/steer may arrive before the first tool call, and a cloud transport
    // only delivers to a waiter that is already subscribed.
    flow_like_channels::connect_executor_channel(&grant)
        .await
        .map_err(|e| ApiError::internal(format!("Failed to open the FlowPilot channel: {e}")))
}

// ---------------------------------------------------------------------------------------------
// Request / response payloads
// ---------------------------------------------------------------------------------------------

/// Request payload for the global FlowPilot assistant. Mirrors the desktop `global_chat` command
/// minus the Tauri-only fields (channel, local attachment urls). The run id is always minted
/// server-side and returned in the opening `run` SSE frame.
#[derive(Debug, Deserialize)]
pub struct GlobalChatRequest {
    /// The user's prompt for this turn.
    pub user_prompt: String,
    /// Prior conversation turns.
    #[serde(default)]
    pub history: Vec<ChatMessage>,
    /// Images attached to the current prompt (base64).
    #[serde(default)]
    pub current_images: Option<Vec<ChatImage>>,
    /// Image URLs to fetch server-side and attach — the browser uploads files to `/tmp` first and
    /// sends the signed download URLs here instead of inlining base64. Only the caller's own
    /// uploads and public HTTPS URLs are fetched, each bounded in size and time; anything else, or
    /// a fetch that fails, is skipped.
    #[serde(default)]
    pub attachment_urls: Option<Vec<String>>,
    /// Every attachment on the current message (name/type/size), including non-image files the model
    /// cannot read itself — surfaced in the context so it can hand the relevant ones to apps it calls.
    #[serde(default)]
    pub attachments_manifest: Option<Vec<AttachmentManifestEntry>>,
    /// The Bits model id to use. Omit to let the profile pick its best model.
    #[serde(default)]
    pub model_id: Option<String>,
    /// Thinking level for the model: `off`, `low`, `mid` or `high`. Omit for `low`. A level the
    /// model rejects is left out of the run.
    #[serde(default)]
    pub reasoning_effort: Option<String>,
    /// The embedding Bits model id enabling profile-scoped semantic memory. Omit to disable memory.
    #[serde(default)]
    pub embedding_model_id: Option<String>,
    /// The profile whose Bits to use. Omit to use the user's first (non-deleted) profile.
    #[serde(default)]
    pub profile_id: Option<String>,
    /// A human label for the signed-in user (name/email) injected into the self-awareness context.
    #[serde(default)]
    pub user_context: Option<String>,
    /// The board the user currently has open, if any.
    #[serde(default)]
    pub board_context: Option<GlobalOpenBoardContext>,
    /// The Data Studio page the user currently has open, if any.
    #[serde(default)]
    pub data_studio_context: Option<GlobalDataStudioContext>,
    /// What the user dragged the bot onto for this message, if anything.
    #[serde(default)]
    pub pointed_at: Option<GlobalPointedAt>,
    /// Reported back in the response's `active_scope`. Defaults to `Board`.
    #[serde(default)]
    pub scope: CopilotScope,
    /// The bot that answers: one of your bots' ids, `general` for Assistant or `flux` for Flux.
    /// Omit it for FlowPilot as it is without Flux's edits. A bot answers with its own persona,
    /// memory and model, with only the tools its capabilities switch on (Flux: FlowPilot's
    /// complete toolset); another person's bot or an unknown id is refused with 404.
    #[serde(default)]
    pub bot_id: Option<String>,
    /// With `bot_id`: the message this chat wrote to the bot's inbox. The reply is stored there
    /// as the bot, and the bot's memory reads and extends that conversation.
    #[serde(default)]
    pub interactive: Option<crate::bot_host::interactive::InteractiveRef>,
    /// With `interactive`: fold the conversation's older messages into a summary before the
    /// reply. Later turns of the conversation on the same server start from that summary.
    #[serde(default)]
    pub compact_context: bool,
}

/// A browser-executed tool result: the `value` of the reply pushed into the run's channel. Same
/// shape the desktop `flowpilot_frontend_tool_result` command accepts.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolResultBody {
    #[serde(default)]
    pub request_id: String,
    pub approved: bool,
    #[serde(default)]
    pub result: Option<Value>,
    #[serde(default)]
    pub error: Option<String>,
}

fn validate(payload: &GlobalChatRequest) -> Result<(), ApiError> {
    if payload.user_prompt.chars().count() > MAX_PROMPT_CHARS {
        return Err(ApiError::bad_request(format!(
            "Prompt is too large. Maximum is {MAX_PROMPT_CHARS} characters."
        )));
    }
    if payload.history.len() > MAX_HISTORY_MESSAGES {
        return Err(ApiError::bad_request(format!(
            "Chat history is too large. Maximum is {MAX_HISTORY_MESSAGES} messages."
        )));
    }
    for (index, message) in payload.history.iter().enumerate() {
        if message.content.chars().count() > MAX_HISTORY_MESSAGE_CHARS {
            return Err(ApiError::bad_request(format!(
                "History message {index} is too large. Maximum is {MAX_HISTORY_MESSAGE_CHARS} characters."
            )));
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// Profile loading
// ---------------------------------------------------------------------------------------------

/// Map the API's stored `Profile` row into the core `Profile` the copilot resolves models against.
/// Only `hub`/`hubs`/`bits` are load-bearing for model resolution; the rest is carried for context.
fn profile_model_to_core(model: profile::Model) -> Profile {
    Profile {
        id: model.id,
        name: model.name,
        description: model.description,
        icon: model.icon,
        thumbnail: model.thumbnail,
        interests: model.interests.unwrap_or_default().into(),
        tags: model.tags.unwrap_or_default().into(),
        hub: model.hub,
        secure: true,
        hubs: model.hubs.unwrap_or_default().into(),
        apps: model
            .apps
            .and_then(|value| serde_json::from_value(value).ok()),
        shortcuts: model
            .shortcuts
            .and_then(|value| serde_json::from_value(value).ok()),
        hidden_bots: model.hidden_bots.unwrap_or_default().into(),
        pinned_bots: model.pinned_bots.unwrap_or_default().into(),
        theme: model.theme,
        home_layout: model.home_layout,
        home_default_id: model.home_default_id,
        bits: model.bit_ids.unwrap_or_default().into(),
        custom_bits: vec![],
        template_bots: vec![],
        settings: model
            .settings
            .and_then(|value| serde_json::from_value(value).ok())
            .unwrap_or_default(),
        updated: model.updated_at.to_rfc3339(),
        created: model.created_at.to_rfc3339(),
    }
}

/// Load the requested (or first non-deleted) profile for the authenticated user, mapped to the core
/// `Profile` the copilot resolves models against. `None` when the user has no such profile. Shared by
/// the global-chat and board/widget copilot routes so both resolve the user's Bits (not a server
/// default): with a hosted Bit the model call loops through this server's own metered
/// `/chat/completions`, making tier enforcement + usage tracking automatic.
pub(crate) async fn load_user_profile_opt(
    state: &AppState,
    sub: &str,
    profile_id: Option<&str>,
) -> Result<Option<Arc<Profile>>, ApiError> {
    Ok(load_user_profile_access(state, sub, profile_id)
        .await?
        .map(|(profile, _)| profile))
}

/// As [`load_user_profile_opt`], but also reports what the caller's plan leaves
/// selectable — callers that let the copilot pick a model need this to fail with a
/// real explanation instead of a mid-stream 402.
pub(crate) async fn load_user_profile_access(
    state: &AppState,
    sub: &str,
    profile_id: Option<&str>,
) -> Result<Option<(Arc<Profile>, ProfileModelAccess)>, ApiError> {
    let mut query = profile::Entity::find()
        .filter(profile::Column::UserId.eq(sub))
        .filter(profile::Column::DeletedAt.is_null());
    if let Some(id) = profile_id {
        query = query.filter(profile::Column::Id.eq(id));
    }

    let model = query
        .one(&state.db)
        .await
        .map_err(|e| ApiError::internal(format!("Failed to load profile: {e}")))?;

    let Some(model) = model else {
        return Ok(None);
    };

    let mut profile = profile_model_to_core(model);

    // Hydrate the user's WHOLE custom-bit library, with decrypted provider
    // secrets — the profile only lives inside this request's copilot invocation.
    // The model pickers offer the library independent of profile membership, so
    // an explicitly selected model must resolve here; automatic "best model"
    // selection stays scoped to the profile's `bits` inside `Profile`.
    let custom_bits = crate::routes::user::bits::load_custom_bits_for_user(state, sub, true)
        .await
        .unwrap_or_else(|err| {
            tracing::warn!(sub = %sub, "Failed to load custom bits for profile: {err:?}");
            vec![]
        });
    profile.custom_bits = custom_bits
        .into_iter()
        .map(flow_like::profile::ProfileCustomBit)
        .collect();

    let access = drop_models_above_plan(state, sub, &mut profile).await;

    Ok(Some((Arc::new(profile), access)))
}

/// The code of the rejection that only another language model in the profile resolves.
/// Clients answer it with a model picker.
pub(crate) const PROFILE_MODEL_REQUIRED: &str = "PROFILE_MODEL_REQUIRED";

/// What the profile's language models leave the caller to work with on this server.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct ProfileModelAccess {
    /// LLM/VLM models the profile references, wherever they run.
    pub profile_models: usize,
    /// ...of those, the ones this server runs for the caller: hosted models the plan
    /// covers and models on the caller's own provider.
    pub allowed_models: usize,
    /// ...and the hosted ones the plan leaves out. The rest need one of the caller's devices.
    #[serde(default)]
    pub above_plan: usize,
}

impl ProfileModelAccess {
    /// A profile that offers nothing to auto-select from. `None` when the caller
    /// named a model explicitly — an explicit pick resolves straight off the hub
    /// and is the proxy's business, not ours.
    pub(crate) fn rejection(&self, model_id: Option<&str>) -> Option<ApiError> {
        if model_id.is_some() || self.allowed_models > 0 {
            return None;
        }
        let (status, message) = if self.above_plan > 0 {
            (
                axum::http::StatusCode::PAYMENT_REQUIRED,
                "Your plan does not include the hosted language models in this profile. Add a model your plan covers, or upgrade.",
            )
        } else if self.profile_models > 0 {
            (
                axum::http::StatusCode::BAD_REQUEST,
                "This profile has no language model that runs in the cloud. Its models run on your own devices. Add a hosted model to get an answer here.",
            )
        } else {
            (
                axum::http::StatusCode::BAD_REQUEST,
                "This profile has no language model yet. Add one to get an answer.",
            )
        };
        tracing::warn!(
            profile_models = self.profile_models,
            above_plan = self.above_plan,
            "Profile offers no language model this server can run"
        );
        Some(ApiError::coded(status, PROFILE_MODEL_REQUIRED, message))
    }
}

/// Where this server stands on one of the profile's language models.
#[derive(Debug, PartialEq, Eq)]
enum ModelStanding {
    /// Hosted and in the plan, or on the caller's own provider.
    Runs,
    /// Hosted, but the plan leaves it out.
    AbovePlan,
    /// Needs a runtime on one of the caller's devices.
    Elsewhere,
}

fn model_standing(
    bit: &flow_like::bit::Bit,
    user_tier: &flow_like::hub::UserTier,
) -> ModelStanding {
    let Some(provider) = bit.try_to_provider() else {
        return ModelStanding::Elsewhere;
    };
    let name = provider.provider_name.as_str();
    if flow_like::flow_like_model_provider::provider::is_hosted_provider_name(name) {
        return if crate::model_tier::llm_bit_allowed(bit, user_tier) {
            ModelStanding::Runs
        } else {
            ModelStanding::AbovePlan
        };
    }
    if crate::routes::user::bits::relayable_provider(name) {
        ModelStanding::Runs
    } else {
        ModelStanding::Elsewhere
    }
}

/// Measure the profile's LLM/VLM references against what this server runs for the
/// caller, and strip the hosted ones their plan does not include, so automatic "best
/// model" selection cannot pick one the proxy will reject with a 402 halfway through
/// the stream — or, worse, escape the profile entirely and land on the catalog's
/// flagship. Custom bits are never stripped: those run on the user's own provider
/// credentials, not on a hosted tier. A model that needs one of the user's devices
/// stays too, and counts as neither usable here nor above the plan.
///
/// Best effort — a tier or bit lookup that fails leaves the profile as it was rather
/// than locking the user out of their own models.
async fn drop_models_above_plan(
    state: &AppState,
    sub: &str,
    profile: &mut Profile,
) -> ProfileModelAccess {
    let (custom_models, custom_runnable) = activated_custom_models(profile);
    let unmeasured = ProfileModelAccess {
        profile_models: custom_models,
        allowed_models: custom_runnable,
        above_plan: 0,
    };

    if profile.bits.is_empty() {
        return unmeasured;
    }
    let Some(hub) = hub_model_standing(state, sub, profile).await else {
        return unmeasured;
    };

    let access = ProfileModelAccess {
        profile_models: custom_models + hub.models,
        allowed_models: custom_runnable + hub.runnable,
        above_plan: hub.above_plan.len(),
    };

    if hub.above_plan.is_empty() {
        return access;
    }

    let blocked: HashSet<String> = hub.above_plan.into_iter().collect();
    profile
        .bits
        .retain(|reference| !blocked.contains(flow_like::profile::bit_reference_id(reference)));
    tracing::debug!(
        sub = %sub,
        "Removed {} model(s) above the user's plan from profile {}",
        blocked.len(),
        profile.id
    );

    access
}

/// The custom LLM/VLM bits the profile activated: how many there are, and how many of
/// them run on a provider this server reaches. A user's own Local or MLX model does not.
fn activated_custom_models(profile: &Profile) -> (usize, usize) {
    profile
        .custom_bits
        .iter()
        .map(|custom| &custom.0)
        .filter(|bit| matches!(bit.bit_type, BitTypes::Llm | BitTypes::Vlm))
        .filter(|bit| {
            profile
                .bits
                .iter()
                .any(|reference| flow_like::profile::bit_reference_id(reference) == bit.id)
        })
        .fold((0, 0), |(models, runnable), bit| {
            let runs = bit.try_to_provider().is_some_and(|provider| {
                crate::routes::user::bits::relayable_provider(&provider.provider_name)
            });
            (models + 1, runnable + usize::from(runs))
        })
}

/// The hub LLM/VLM bits a profile references, measured against the caller's plan.
#[derive(Default, serde::Serialize, serde::Deserialize)]
struct HubModelStanding {
    /// Ids of the hosted models the plan leaves out.
    above_plan: Vec<String>,
    models: usize,
    runnable: usize,
}

/// `None` when the caller's tier or the bits could not be read.
async fn hub_model_standing(
    state: &AppState,
    sub: &str,
    profile: &Profile,
) -> Option<HubModelStanding> {
    let user_tier = crate::middleware::jwt::tier_for_sub(state, sub)
        .await
        .inspect_err(
            |err| tracing::warn!(sub = %sub, "Could not resolve tier for model gating: {err:?}"),
        )
        .ok()?;

    let raw_ids: Vec<&str> = profile
        .bits
        .iter()
        .map(|reference| flow_like::profile::bit_reference_id(reference))
        .collect();

    // Every chat turn loads the profile, so keep the bit lookup off the hot path:
    // the verdict only changes when the profile's line-up or the plan changes.
    let cache_key = format!(
        "profile_model_standing:{}:{}:{}",
        profile.id,
        user_tier.llm_tiers.join(","),
        raw_ids.join(",")
    );
    if let Some(cached) = state.get_cache(&cache_key) {
        return Some(cached);
    }

    let rows = bit::Entity::find()
        .filter(bit::Column::Id.is_in(raw_ids))
        .all(&state.db)
        .await
        .inspect_err(|err| {
            tracing::warn!(sub = %sub, "Could not load profile bits for model gating: {err:?}")
        })
        .ok()?;

    let mut standing = HubModelStanding::default();
    for row in rows {
        let id = row.id.clone();
        let bit = flow_like::bit::Bit::from(row);
        if !matches!(bit.bit_type, BitTypes::Llm | BitTypes::Vlm) {
            continue;
        }
        standing.models += 1;
        match model_standing(&bit, &user_tier) {
            ModelStanding::Runs => standing.runnable += 1,
            ModelStanding::AbovePlan => standing.above_plan.push(id),
            ModelStanding::Elsewhere => {}
        }
    }
    state.set_cache(cache_key, &standing);
    Some(standing)
}

#[cfg(test)]
mod profile_model_access_tests {
    use super::*;
    use axum::http::StatusCode;
    use flow_like::{bit::Bit, hub::UserTier};

    fn plan(llm_tiers: &[&str]) -> UserTier {
        UserTier {
            max_non_visible_projects: 0,
            max_remote_executions: 0,
            max_runtime_ms: -1,
            max_concurrent_executions: -1,
            max_ai_cost_micros: -1,
            min_cron_interval_secs: 60,
            pause_dormant_schedules: false,
            execution_tier: "SHARED".to_string(),
            max_total_size: 0,
            max_llm_cost: 0,
            max_llm_calls: None,
            llm_tiers: llm_tiers.iter().map(|tier| tier.to_string()).collect(),
            product_id: None,
        }
    }

    fn model(provider_name: &str, tier: Option<&str>) -> Bit {
        let params = tier.map_or_else(|| json!({}), |tier| json!({ "tier": tier }));
        Bit {
            bit_type: BitTypes::Llm,
            parameters: json!({
                "context_length": 8192,
                "provider": {
                    "provider_name": provider_name,
                    "model_id": "owner/model",
                    "params": params,
                },
                "model_classification": {
                    "cost": 0.3,
                    "speed": 0.3,
                    "reasoning": 0.3,
                    "creativity": 0.3,
                    "factuality": 0.3,
                    "function_calling": 0.3,
                    "safety": 0.3,
                    "openness": 0.3,
                    "multilinguality": 0.3,
                    "coding": 0.3,
                },
            }),
            ..Bit::default()
        }
    }

    #[test]
    fn a_model_on_the_users_device_is_never_a_plan_matter() {
        let pro = plan(&["PRO", "PREMIUM", "FREE"]);
        let enterprise = plan(&["MAX", "PRO", "PREMIUM", "ENTERPRISE", "FREE"]);
        for provider in ["Local", "MLX", "device", "custom:claude-code"] {
            for tier in [&pro, &enterprise] {
                assert_eq!(
                    model_standing(&model(provider, None), tier),
                    ModelStanding::Elsewhere,
                    "{provider}"
                );
            }
        }
    }

    #[test]
    fn a_hosted_model_follows_the_plan_and_an_own_provider_always_runs() {
        let pro = plan(&["PRO", "PREMIUM", "FREE"]);
        assert_eq!(
            model_standing(&model("Premium", Some("PRO")), &pro),
            ModelStanding::Runs
        );
        assert_eq!(
            model_standing(&model("hosted:openrouter", Some("MAX")), &pro),
            ModelStanding::AbovePlan
        );
        assert_eq!(
            model_standing(&model("Hosted", None), &pro),
            ModelStanding::AbovePlan
        );
        assert_eq!(
            model_standing(&model("custom:openai", None), &pro),
            ModelStanding::Runs
        );
    }

    #[test]
    fn only_a_plan_shortfall_is_a_payment_matter() {
        let rejected = |access: ProfileModelAccess| {
            let error = access.rejection(None).expect("nothing here can answer");
            assert_eq!(error.public_code(), PROFILE_MODEL_REQUIRED);
            (
                error.status(),
                error.public_message().unwrap_or_default().to_string(),
            )
        };

        let (status, message) = rejected(ProfileModelAccess::default());
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(message.contains("no language model yet"));

        let (status, message) = rejected(ProfileModelAccess {
            profile_models: 2,
            ..Default::default()
        });
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(message.contains("own devices") && !message.contains("plan"));

        let (status, message) = rejected(ProfileModelAccess {
            profile_models: 3,
            above_plan: 1,
            ..Default::default()
        });
        assert_eq!(status, StatusCode::PAYMENT_REQUIRED);
        assert!(message.contains("plan"));
    }

    #[test]
    fn a_usable_or_named_model_is_never_rejected() {
        let usable = ProfileModelAccess {
            profile_models: 2,
            allowed_models: 1,
            above_plan: 1,
        };
        assert!(usable.rejection(None).is_none());
        assert!(
            ProfileModelAccess::default()
                .rejection(Some("bit"))
                .is_none()
        );
    }

    #[test]
    fn an_access_stored_before_the_plan_count_still_reads() {
        let stored: ProfileModelAccess =
            serde_json::from_value(json!({ "profile_models": 1, "allowed_models": 1 }))
                .expect("the earlier shape");
        assert_eq!(stored.above_plan, 0);
    }
}

// ---------------------------------------------------------------------------------------------
// Server tool bridge
// ---------------------------------------------------------------------------------------------

/// A frame to send down the SSE stream. `Token` carries a raw model/stream chunk; `ToolRequest`
/// carries a serialized tool request the browser must execute.
pub(crate) enum GlobalChatFrame {
    Token(String),
    ToolRequest(Value),
}

/// Server-side platform tool bridge. Emits a `tool_request` frame down the SSE stream (carrying
/// the channel ticket the browser answers through) and blocks the tool future on the run's
/// [`Channel`] — so the reply may arrive on a different process than the streaming run (Lambda),
/// through a Postgres row or a cloud transport. Mirrors the desktop `GlobalPlatformBridge`: same
/// missing-args guard, same approval policy (from the shared core spec), same result
/// normalization — so the frontend tool handlers behave identically on both transports.
pub(crate) struct ServerPlatformBridge {
    channel: Arc<dyn Channel>,
    frames: mpsc::UnboundedSender<GlobalChatFrame>,
    /// Set when this bridge serves a nested specialist rather than the root orchestrator. It picks
    /// the tool specs approval/timeouts are read from.
    specialist: Option<PlatformSpecialist>,
    read_only: bool,
    /// Set when the root turn is a bot run: its tools resolve from the bot tool specs.
    bot: bool,
    /// The bot tools this server runs for the turn (in the API or on the executor).
    bot_tools: Option<Arc<crate::bot_tools::BotToolsHost>>,
    /// The model the browser starts this turn's assistants on; `None` leaves its own selection.
    assistant_model: Option<String>,
}

impl ServerPlatformBridge {
    /// Bridge for the root orchestrator turn that owns the channel.
    pub(crate) fn orchestrator(
        channel: Arc<dyn Channel>,
        frames: mpsc::UnboundedSender<GlobalChatFrame>,
    ) -> Self {
        Self {
            channel,
            frames,
            specialist: None,
            read_only: false,
            bot: false,
            bot_tools: None,
            assistant_model: None,
        }
    }

    /// Bridge for a bot's root turn. Core has already checked each call against the bot's limits.
    pub(crate) fn bot(
        channel: Arc<dyn Channel>,
        frames: mpsc::UnboundedSender<GlobalChatFrame>,
    ) -> Self {
        Self {
            bot: true,
            ..Self::orchestrator(channel, frames)
        }
    }

    /// Bridge for a nested specialist run on its own channel.
    pub(crate) fn specialist(
        channel: Arc<dyn Channel>,
        frames: mpsc::UnboundedSender<GlobalChatFrame>,
        specialist: PlatformSpecialist,
    ) -> Self {
        Self {
            channel,
            frames,
            specialist: Some(specialist),
            read_only: false,
            bot: false,
            bot_tools: None,
            assistant_model: None,
        }
    }

    pub(crate) fn with_bot_tools(
        mut self,
        bot_tools: Option<Arc<crate::bot_tools::BotToolsHost>>,
    ) -> Self {
        self.bot_tools = bot_tools;
        self
    }

    pub(crate) fn with_assistant_model(mut self, model_id: String) -> Self {
        self.assistant_model = Some(model_id);
        self
    }

    pub(crate) fn with_read_only(mut self, read_only: bool) -> Self {
        self.read_only = read_only;
        self
    }

    /// Asks the browser that holds the chat for consent and runs nothing there: the server
    /// runs the tool itself once the browser acknowledges. `Ok(true)` means the owner chose
    /// "don't ask again" (`result.native_remember`). `Err` is the model's answer when the owner
    /// declines or no answer arrives.
    async fn confirm_in_browser(
        &self,
        tool_name: &str,
        arguments: &Value,
        approval: &ResolvedToolApproval,
        timeout_secs: u64,
    ) -> Result<bool, String> {
        let ticket = self
            .channel
            .open(Duration::from_secs(timeout_secs))
            .await
            .map_err(|error| {
                tracing::warn!(%error, tool_name, "[global_chat] failed to register approval request");
                tool_error(tool_name, "Failed to register the approval request.")
            })?;
        let mut approval = json!(approval);
        if grant_set_aside(tool_name, arguments) {
            approval["asks_again"] = json!(ASKS_AGAIN_WEB_CONTENT);
        }
        let request = json!({
            "requestId": ticket.request_id,
            "toolName": tool_name,
            "arguments": arguments,
            "approval": approval,
            "approvalOnly": true,
            "channel": ticket.handle,
        });
        if self
            .frames
            .send(GlobalChatFrame::ToolRequest(request))
            .is_err()
        {
            self.channel.abandon(&ticket).await;
            return Err(tool_error(
                tool_name,
                "The FlowPilot stream is no longer connected.",
            ));
        }
        match self.channel.wait(&ticket, None).await {
            Ok(ChannelOutcome::Responded(value)) => {
                match serde_json::from_value::<ToolResultBody>(value) {
                    Ok(response) => acknowledged_approval(tool_name, response),
                    Err(_) => Err(tool_error(
                        tool_name,
                        "The FlowPilot approval response was malformed.",
                    )),
                }
            }
            Ok(ChannelOutcome::Expired) => Err(json!({
                "status": "timeout",
                "tool": tool_name,
                "message": "Timed out waiting for the owner's approval."
            })
            .to_string()),
            Ok(ChannelOutcome::Cancelled) | Ok(ChannelOutcome::Closed) => Err(tool_error(
                tool_name,
                "The FlowPilot run ended before the owner answered.",
            )),
            Err(error) => {
                tracing::warn!(%error, tool_name, "[global_chat] approval wait failed");
                Err(tool_error(
                    tool_name,
                    "The FlowPilot approval channel failed.",
                ))
            }
        }
    }

    /// The bot tools a bot turn's call of `tool_name` runs on, for warming what it will use.
    fn warmed_bot_tools(&self, tool_name: &str) -> Option<&Arc<crate::bot_tools::BotToolsHost>> {
        self.bot_tools
            .as_ref()
            .filter(|host| self.bot && host.handles(tool_name))
    }

    fn tool_spec(&self, tool_name: &str) -> Option<PlatformToolSpec> {
        if flow_like_bot_tools::user_context::is_user_context_tool(tool_name)
            && !self
                .bot_tools
                .as_ref()
                .is_some_and(|host| host.handles(tool_name))
        {
            return None;
        }
        if self.bot {
            return find_bot_tool_spec(tool_name);
        }
        if self.specialist.is_none()
            && !self.read_only
            && (flow_like_bot_tools::configuration::is_settings_tool(tool_name)
                || flow_like_bot_tools::user_context::is_user_context_tool(tool_name))
            && self
                .bot_tools
                .as_ref()
                .is_some_and(|host| host.handles(tool_name))
        {
            return find_bot_tool_spec(tool_name);
        }
        server_platform_tool_spec(self.specialist, tool_name, self.read_only)
    }
}

fn server_platform_tool_spec(
    specialist: Option<PlatformSpecialist>,
    tool_name: &str,
    read_only: bool,
) -> Option<PlatformToolSpec> {
    match specialist {
        None => find_global_tool_spec(tool_name),
        Some(PlatformSpecialist::DataStudio) if read_only => None,
        Some(PlatformSpecialist::DataStudio) => find_data_studio_tool_spec(tool_name),
        Some(PlatformSpecialist::Scout) => find_scout_tool_spec(tool_name),
        Some(PlatformSpecialist::Home) => find_home_tool_spec_for_access(tool_name, read_only),
    }
}

#[cfg(test)]
mod specialist_tool_spec_tests {
    use super::*;

    #[test]
    fn bot_runtime_extends_only_when_the_host_can_run_it() {
        assert_eq!(
            bounded_assistant_runtime_ms(i64::MAX, true, false),
            1_800_000
        );
        assert_eq!(
            bounded_assistant_runtime_ms(i64::MAX, false, false),
            600_000
        );
        assert_eq!(bounded_assistant_runtime_ms(i64::MAX, true, true), 600_000);
        assert_eq!(bounded_assistant_runtime_ms(42_000, true, false), 42_000);
        assert_eq!(bounded_assistant_runtime_ms(0, true, false), 1);
    }

    #[flow_like_types::tokio::test]
    async fn http_request_approval_failures_never_reach_the_engine() {
        // An engine call with these arguments would fail URL validation instead.
        let arguments = json!({ "url": "not a URL" });
        for (approved, result, error, expected_status) in [
            (false, None, None, "denied"),
            (true, None, None, "error"),
            (true, Some(json!({ "status": "ok" })), None, "error"),
            (
                true,
                Some(json!({ "http_request_approved": true })),
                None,
                "error",
            ),
            (
                true,
                Some(json!({ "status": "unrecognized", "http_request_approved": true })),
                None,
                "error",
            ),
            (
                true,
                Some(json!({ "status": "ok", "http_request_approved": true })),
                Some("failed".to_string()),
                "error",
            ),
        ] {
            let output = complete_http_request_approval(
                &arguments,
                ToolResultBody {
                    request_id: String::new(),
                    approved,
                    result,
                    error,
                },
                false,
                std::future::pending(),
            )
            .await;
            let output: Value = serde_json::from_str(&output).unwrap();
            assert_eq!(output["status"], expected_status);
            if expected_status == "error" {
                assert!(output["error"].as_str().is_some_and(|message| {
                    message == "failed" || message.contains("acknowledge approval")
                }));
            }
        }
        let cancelled = complete_http_request_approval(
            &arguments,
            ToolResultBody {
                request_id: String::new(),
                approved: true,
                result: Some(json!({ "status": "ok", "http_request_approved": true })),
                error: None,
            },
            true,
            std::future::pending(),
        )
        .await;
        let cancelled: Value = serde_json::from_str(&cancelled).unwrap();
        assert_eq!(cancelled["status"], "cancelled");
    }

    #[flow_like_types::tokio::test]
    async fn http_request_preserves_structured_discovery_refusals_without_execution() {
        let refusal = json!({
            "status": "error",
            "code": "local_app_discovery_required",
            "retryable": true,
            "message": "Call list_apps and wait for its result first."
        });
        let result = complete_http_request_approval(
            &json!({ "url": "not a URL" }),
            ToolResultBody {
                request_id: String::new(),
                approved: true,
                result: Some(refusal.clone()),
                error: None,
            },
            false,
            std::future::pending(),
        )
        .await;
        let result: Value = serde_json::from_str(&result).unwrap();
        assert_eq!(result, refusal);
    }

    #[flow_like_types::tokio::test]
    async fn http_cancellation_observes_channel_stop_after_approval_and_expiry() {
        use flow_like_types::channel::{ChannelPush, ChannelPushKind, InProcessChannel};
        use flow_like_types::tokio::time::timeout;

        let channel = InProcessChannel::register(
            flow_like_types::channel::new_request_id(),
            Duration::from_secs(30),
        )
        .await;
        let cancellation = http_request_cancellation(channel.as_ref(), i64::MAX);
        flow_like_types::tokio::pin!(cancellation);
        assert!(
            timeout(Duration::from_millis(10), &mut cancellation)
                .await
                .is_err()
        );
        channel
            .push(ChannelPush {
                channel_id: channel.channel_id().to_string(),
                request_id: None,
                kind: ChannelPushKind::Cancel,
                value: Value::Null,
            })
            .await;
        timeout(Duration::from_secs(1), &mut cancellation)
            .await
            .expect("a later channel stop must interrupt the HTTP request");
        channel.close().await;

        let channel = InProcessChannel::register(
            flow_like_types::channel::new_request_id(),
            Duration::from_secs(30),
        )
        .await;
        timeout(
            Duration::from_secs(1),
            http_request_cancellation(channel.as_ref(), 0),
        )
        .await
        .expect("an expired tool deadline must cancel before transmission");
        channel.close().await;
    }

    #[test]
    fn http_requests_are_available_only_to_the_global_orchestrator() {
        assert!(server_platform_tool_spec(None, HTTP_REQUEST_TOOL, false).is_some());
        for specialist in [
            PlatformSpecialist::Home,
            PlatformSpecialist::Scout,
            PlatformSpecialist::DataStudio,
        ] {
            assert!(
                server_platform_tool_spec(Some(specialist), HTTP_REQUEST_TOOL, false).is_none()
            );
        }
    }

    #[flow_like_types::tokio::test]
    async fn bot_bridge_resolves_bot_tools_and_never_flux_tools() {
        let channel = flow_like_types::channel::InProcessChannel::register(
            "bot-bridge-test",
            Duration::from_secs(30),
        )
        .await;
        let (frames, mut received) = mpsc::unbounded_channel();
        let bridge = ServerPlatformBridge::bot(channel.clone(), frames);
        for tool_name in [
            "list_apps",
            "call_app_chat",
            "get_app_detail",
            "database_tool",
            "graph_query_tool",
            "graph_element_tool",
            "graph_overlay_tool",
            "storage_tool",
        ] {
            assert!(bridge.tool_spec(tool_name).is_some(), "{tool_name}");
        }
        let database_spec = bridge.tool_spec("database_tool").unwrap();
        let insert = json!({ "operation": "insert", "app_id": "app" });
        assert_eq!(resolve_tool_approval(&database_spec, &insert).kind, "none");
        let drop_table = json!({ "operation": "delete_table", "app_id": "app" });
        assert_ne!(
            resolve_tool_approval(&database_spec, &drop_table).kind,
            "none"
        );
        for tool_name in [
            "flowpilot_board",
            "create_app",
            "http_request",
            "navigate_view",
        ] {
            let result = flow_like_types::tokio::time::timeout(
                Duration::from_secs(1),
                bridge.call(tool_name, json!({})),
            )
            .await
            .expect("Flux tools must not open a pending request");
            let result: Value = serde_json::from_str(&result).unwrap();
            assert_eq!(result["code"], "platform_tool_not_advertised");
        }
        assert!(matches!(
            received.try_recv(),
            Err(mpsc::error::TryRecvError::Empty)
        ));
        channel.close().await;
    }

    #[flow_like_types::tokio::test]
    async fn a_bot_turn_names_its_assistant_model_in_tool_requests() {
        for assistant_model in [Some("small"), None] {
            let channel = flow_like_types::channel::InProcessChannel::register(
                flow_like_types::channel::new_request_id(),
                Duration::from_secs(30),
            )
            .await;
            let (frames, mut received) = mpsc::unbounded_channel();
            let mut bridge = ServerPlatformBridge::orchestrator(channel.clone(), frames);
            if let Some(model_id) = assistant_model {
                bridge = bridge.with_assistant_model(model_id.to_string());
            }
            let pending = async move { bridge.call("list_apps", json!({})).await };
            let call = flow_like_types::tokio::spawn(pending);
            let frame =
                flow_like_types::tokio::time::timeout(Duration::from_secs(1), received.recv())
                    .await
                    .expect("the tool request must reach the stream");
            let Some(GlobalChatFrame::ToolRequest(request)) = frame else {
                panic!("expected a tool request frame");
            };
            assert_eq!(
                request["context"]["assistantModelId"].as_str(),
                assistant_model
            );
            call.abort();
            channel.close().await;
        }
    }

    #[flow_like_types::tokio::test]
    async fn home_read_only_bridge_rejects_apply_without_emitting_a_request() {
        let channel = flow_like_types::channel::InProcessChannel::register(
            "home-read-only-bridge-test",
            Duration::from_secs(30),
        )
        .await;
        let (frames, mut received) = mpsc::unbounded_channel();
        let bridge =
            ServerPlatformBridge::specialist(channel.clone(), frames, PlatformSpecialist::Home)
                .with_read_only(true);
        for tool_name in ["apply_home_layout", "database_tool", "unknown_tool"] {
            let result = flow_like_types::tokio::time::timeout(
                Duration::from_secs(1),
                bridge.call(tool_name, json!({})),
            )
            .await
            .expect("unavailable tools must not open a pending request");
            let result: Value = serde_json::from_str(&result).unwrap();
            assert_eq!(result["status"], "error");
            assert_eq!(result["code"], "platform_tool_not_advertised");
            assert!(matches!(
                received.try_recv(),
                Err(mpsc::error::TryRecvError::Empty)
            ));
        }
        for tool_name in ["get_home_context", "validate_home_layout", "list_apps"] {
            assert!(bridge.tool_spec(tool_name).is_some());
        }
        assert!(
            server_platform_tool_spec(Some(PlatformSpecialist::Home), "apply_home_layout", false)
                .is_some()
        );
        channel.close().await;
    }

    #[test]
    fn home_specialist_resolves_only_its_scoped_tools() {
        for tool_name in [
            "get_home_context",
            "get_home_widget_catalog",
            "list_home_data_sources",
            "validate_home_layout",
            "apply_home_layout",
            "list_apps",
            "describe_app_interface",
        ] {
            assert!(
                server_platform_tool_spec(Some(PlatformSpecialist::Home), tool_name, false)
                    .is_some(),
                "Home bridge cannot resolve {tool_name}"
            );
        }
        for foreign_tool in ["flowpilot_board", "emit_ui", "database_tool"] {
            assert!(
                server_platform_tool_spec(Some(PlatformSpecialist::Home), foreign_tool, false)
                    .is_none(),
                "Home bridge must reject {foreign_tool}"
            );
        }
    }
}

fn run_event_payload(run_id: &str, channel: &impl serde::Serialize, model_id: &str) -> Value {
    json!({ "runId": run_id, "channel": channel, "modelId": model_id })
}

#[cfg(test)]
mod run_event_tests {
    use super::*;

    #[test]
    fn the_run_event_names_the_model_the_server_resolved() {
        let payload = run_event_payload("run-1", &json!({ "id": "c" }), "bit-7");
        assert_eq!(payload["modelId"], "bit-7");
        assert_eq!(payload["runId"], "run-1");
        assert_eq!(payload["channel"], json!({ "id": "c" }));
    }
}

fn tool_error(tool_name: &str, error: &str) -> String {
    json!({ "status": "error", "tool": tool_name, "error": error }).to_string()
}

/// Steering pushes carry the instruction as the push `value`: a string, or an object with a
/// `message` field. Blank instructions are dropped.
fn steering_text(value: Value) -> Option<String> {
    let text = match value {
        Value::String(text) => text,
        Value::Object(mut object) => match object.remove("message") {
            Some(Value::String(text)) => text,
            _ => return None,
        },
        _ => return None,
    };
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_string())
}

#[async_trait]
impl PlatformToolBridge for ServerPlatformBridge {
    /// One drain per tool round. On the HTTP transport this is a single indexed read; it is the
    /// only way a browser's steer reaches a turn on another instance.
    async fn drain_steering(&self) -> Vec<String> {
        self.channel
            .drain_inbound()
            .await
            .into_iter()
            .filter_map(steering_text)
            .collect()
    }

    async fn is_cancelled(&self) -> bool {
        self.channel.is_cancelled().await
    }

    async fn bot_secret(&self, name: &str) -> Option<String> {
        if !self.bot {
            return None;
        }
        self.bot_tools.as_ref()?.secret(name).await
    }

    async fn prewarm(&self, tool_name: &str) {
        if let Some(bot_tools) = self.warmed_bot_tools(tool_name) {
            bot_tools.prewarm(tool_name);
        }
    }

    async fn prewarm_call(&self, tool_name: &str, arguments: &Value) {
        if let Some(bot_tools) = self.warmed_bot_tools(tool_name) {
            bot_tools.prewarm_call(tool_name, arguments);
        }
    }

    async fn call(&self, tool_name: &str, arguments: Value) -> String {
        let Some(spec) = self.tool_spec(tool_name) else {
            return json!({
                "status": "error",
                "tool": tool_name,
                "code": "platform_tool_not_advertised",
                "retryable": false,
                "message": "This tool is unavailable in the active FlowPilot surface and was not executed."
            })
            .to_string();
        };

        // Reject calls with missing required arguments before any approval dialog or dispatch, so the
        // model retries with complete arguments (same guard as the desktop / SDK backends).
        if let Some(error) = missing_required_args(&spec, &arguments) {
            return json!({ "status": "error", "error": error }).to_string();
        }

        // Host-local tool: run the web search server-side instead of round-tripping the browser
        // (which has no handler for it), exactly like the desktop bridge.
        if tool_name == INTERNET_SEARCH_TOOL {
            let output = run_internet_search(&arguments).await;
            return serde_json::to_string(&output)
                .unwrap_or_else(|_| "{\"status\":\"error\"}".to_string());
        }

        if (self.bot
            || flow_like_bot_tools::configuration::is_settings_tool(tool_name)
            || flow_like_bot_tools::user_context::is_user_context_tool(tool_name))
            && let Some(bot_tools) = self
                .bot_tools
                .as_ref()
                .filter(|host| host.handles(tool_name))
        {
            if let Some(refused) = bot_tools.crew_refusal(tool_name, &arguments).await {
                return refused;
            }
            let approval = resolve_tool_approval(&spec, &arguments);
            if approval.kind != "none" && !bot_tools.covers(tool_name, &arguments).await {
                match self
                    .confirm_in_browser(tool_name, &arguments, &approval, spec.timeout_secs)
                    .await
                {
                    Ok(true) => bot_tools.remember(tool_name, &arguments).await,
                    Ok(false) => {}
                    Err(output) => return output,
                }
            }
            return bot_tools.run(tool_name, arguments).await;
        }

        let approval = resolve_tool_approval(&spec, &arguments);
        let timeout_secs = spec.timeout_secs;

        // Register BEFORE announcing, so a reply that races the frame always finds its
        // registration. Any instance (or the cloud transport) can then deliver the reply.
        let ticket = match self.channel.open(Duration::from_secs(timeout_secs)).await {
            Ok(ticket) => ticket,
            Err(error) => {
                tracing::warn!(%error, tool_name, "[global_chat] failed to register tool request");
                return tool_error(tool_name, "Failed to register the tool request.");
            }
        };

        let mut request = json!({
            "requestId": ticket.request_id,
            "toolName": tool_name,
            "arguments": arguments,
            "approval": approval,
            "channel": ticket.handle,
        });
        if let Some(model_id) = &self.assistant_model {
            request["context"] = json!({ "assistantModelId": model_id });
        }

        if self
            .frames
            .send(GlobalChatFrame::ToolRequest(request))
            .is_err()
        {
            self.channel.abandon(&ticket).await;
            return tool_error(tool_name, "The FlowPilot stream is no longer connected.");
        }

        match self.channel.wait(&ticket, None).await {
            Ok(ChannelOutcome::Responded(value)) => {
                match serde_json::from_value::<ToolResultBody>(value) {
                    Ok(response) if tool_name == HTTP_REQUEST_TOOL => {
                        complete_http_request_approval(
                            &arguments,
                            response,
                            self.channel.is_cancelled().await,
                            http_request_cancellation(self.channel.as_ref(), ticket.expires_at),
                        )
                        .await
                    }
                    Ok(response) => normalize_response(tool_name, response),
                    Err(_) => tool_error(tool_name, "The FlowPilot tool response was malformed."),
                }
            }
            Ok(ChannelOutcome::Expired) => json!({
                "status": "timeout",
                "tool": tool_name,
                "message": "Timed out waiting for the FlowPilot tool response."
            })
            .to_string(),
            Ok(ChannelOutcome::Cancelled) | Ok(ChannelOutcome::Closed) => tool_error(
                tool_name,
                "The FlowPilot run ended before the tool responded.",
            ),
            Err(error) => {
                tracing::warn!(%error, tool_name, "[global_chat] tool wait failed");
                tool_error(tool_name, "The FlowPilot tool channel failed.")
            }
        }
    }
}

/// `Ok` only when the browser approved and acknowledged that it ran nothing.
fn acknowledged_approval(tool_name: &str, response: ToolResultBody) -> Result<bool, String> {
    if !response.approved || response.error.is_some() {
        return Err(normalize_response(tool_name, response));
    }
    let acknowledged = response
        .result
        .as_ref()
        .and_then(|result| result.get("native_approved"))
        .and_then(Value::as_bool)
        == Some(true);
    if acknowledged {
        let remember = response
            .result
            .as_ref()
            .and_then(|result| result.get("native_remember"))
            .and_then(Value::as_bool)
            == Some(true);
        Ok(remember)
    } else {
        Err(tool_error(
            tool_name,
            "The frontend did not acknowledge approval of this call.",
        ))
    }
}

async fn complete_http_request_approval(
    arguments: &Value,
    response: ToolResultBody,
    cancelled: bool,
    cancellation: impl std::future::Future<Output = ()>,
) -> String {
    if !response.approved || response.error.is_some() {
        return normalize_response(HTTP_REQUEST_TOOL, response);
    }
    if response.result.as_ref().is_some_and(|result| {
        matches!(
            result.get("status").and_then(Value::as_str),
            Some("error" | "denied" | "cancelled" | "timeout")
        )
    }) {
        return normalize_response(HTTP_REQUEST_TOOL, response);
    }
    let acknowledged = response.result.as_ref().is_some_and(|result| {
        result.get("status").and_then(Value::as_str) == Some("ok")
            && result.get("http_request_approved").and_then(Value::as_bool) == Some(true)
            && !result.get("error").is_some_and(|error| !error.is_null())
    });
    if !acknowledged {
        return tool_error(
            HTTP_REQUEST_TOOL,
            "The frontend did not acknowledge approval of this HTTP request.",
        );
    }
    if cancelled {
        return json!({
            "status": "cancelled",
            "tool": HTTP_REQUEST_TOOL,
            "message": "The owning FlowPilot run ended before the HTTP request could execute."
        })
        .to_string();
    }
    flow_like::flow::copilot::http_request::run_http_request_cancellable(arguments, cancellation)
        .await
        .to_string()
}

async fn http_request_cancellation(channel: &dyn Channel, expires_at: i64) {
    loop {
        if flow_like_types::channel::now_unix() >= expires_at || channel.is_cancelled().await {
            return;
        }
        flow_like_types::tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

/// Map a browser tool response into the JSON string the model loop expects. Mirrors the desktop
/// bridge: denied and error responses become status frames; a successful result gets a `status: ok`.
fn normalize_response(tool_name: &str, response: ToolResultBody) -> String {
    if !response.approved {
        return json!({
            "status": "denied",
            "tool": tool_name,
            "message": response.error.unwrap_or_else(|| "User denied the tool request.".to_string())
        })
        .to_string();
    }
    if let Some(error) = response.error {
        return json!({ "status": "error", "tool": tool_name, "error": error }).to_string();
    }
    normalize_tool_result(response.result).to_string()
}

fn normalize_tool_result(result: Option<Value>) -> Value {
    match result {
        Some(Value::Object(mut object)) => {
            object
                .entry("status".to_string())
                .or_insert_with(|| Value::String("ok".to_string()));
            Value::Object(object)
        }
        Some(value) => json!({ "status": "ok", "result": value }),
        None => json!({ "status": "ok" }),
    }
}

// ---------------------------------------------------------------------------------------------
// Handlers
// ---------------------------------------------------------------------------------------------

/// The admitted cloud orchestration allowance accompanies the private worker job.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct AssistantUsage {
    pub operation_id: String,
    pub funding_class: String,
    pub deadline: chrono::DateTime<chrono::Utc>,
    pub max_runtime_ms: i64,
    pub rate: crate::usage_accounting::HostedRateSnapshot,
    pub worker: bool,
}

fn reserved_is_new(usage: &AssistantUsage) -> bool {
    !usage.worker
}

pub(crate) fn ensure_metered_or_customer_provider(provider: &str) -> Result<(), ApiError> {
    let name = provider.trim().to_ascii_lowercase();
    if flow_like::flow_like_model_provider::provider::is_hosted_provider_name(&name)
        || name.starts_with("custom:")
    {
        return Ok(());
    }
    Err(ApiError::bad_request(
        "Choose a hosted model or a model configured with your own provider credentials",
    ))
}

pub(crate) async fn reserve_assistant_usage(
    state: &AppState,
    sub: &str,
    model: &str,
    provider: &str,
    funding: &str,
    app_id: Option<&str>,
) -> Result<AssistantUsage, ApiError> {
    reserve_assistant_usage_with_max_runtime(
        state, sub, model, provider, funding, app_id, 600_000, true, None,
    )
    .await
}

fn assistant_runtime_limit_ms(is_bot: bool, runs_in_hosted_worker: bool) -> i64 {
    // Hosted workers run in Lambda. Keep enough time to settle usage and publish the reply
    // before the platform ends the invocation; device hosts do not use this worker.
    if is_bot && !runs_in_hosted_worker {
        crate::bot_host::worker::MAX_TURN_RUNTIME_MS
    } else {
        600_000
    }
}

fn bounded_assistant_runtime_ms(
    requested_ms: i64,
    is_bot: bool,
    runs_in_hosted_worker: bool,
) -> i64 {
    requested_ms.clamp(1, assistant_runtime_limit_ms(is_bot, runs_in_hosted_worker))
}

pub(crate) fn assistant_rate(
    max_runtime_ms: i64,
    use_worker: bool,
) -> crate::usage_accounting::HostedRateSnapshot {
    let mut rate = crate::usage_accounting::HostedRateSnapshot {
        version: "assistant-api-2026-09-13".into(),
        provider_pricing_available: true,
        input_micro_usd_per_million_tokens: 0,
        input_micro_usd_per_million_bytes: None,
        max_input_bytes: None,
        output_micro_usd_per_million_tokens: 0,
        request_micro_usd: 0,
        context_tokens: 1,
        usd_micro_per_eur: 1_159_200,
        funding_basis_points: 0,
        api_micro_usd_per_million_ms: 20_001,
        serving_request_micro_usd: 1,
        max_request_ms: max_runtime_ms,
        routed_models: Default::default(),
        modalities: Default::default(),
    };
    if use_worker {
        crate::routes::chat::hosted_worker::apply_worker_tariff(&mut rate);
    }
    rate
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn reserve_assistant_usage_with_max_runtime(
    state: &AppState,
    sub: &str,
    model: &str,
    provider: &str,
    funding: &str,
    app_id: Option<&str>,
    max_runtime_ms: i64,
    use_worker: bool,
    bot: Option<&crate::middleware::jwt::BotUser>,
) -> Result<AssistantUsage, ApiError> {
    use sea_orm::{ConnectionTrait, DatabaseBackend, Statement};
    if let Some(bot) = bot {
        let (owner, _) = crate::bot_caller::usage_identity(&state.db, bot).await?;
        if owner != sub {
            return Err(ApiError::forbidden(
                "The bot usage owner does not match this request",
            ));
        }
    }
    let max_runtime_ms = bounded_assistant_runtime_ms(
        max_runtime_ms,
        bot.is_some(),
        use_worker && crate::routes::chat::hosted_worker::enabled(),
    );
    let payer = crate::quota::resolve_payer(state, Some(sub), app_id).await?;
    let (_, tier) = crate::quota::payer_plan(state, &payer).await?;
    let now = chrono::Utc::now();
    let row = state.db.query_one_raw(Statement::from_sql_and_values(DatabaseBackend::Postgres,
        "SELECT used,reserved FROM \"QuotaPeriod\" WHERE \"payerId\"=$1 AND \"periodStart\"<=$2 AND \"periodEnd\">$2 ORDER BY \"periodStart\" DESC LIMIT 1",
        [payer.clone().into(), now.timestamp_millis().into()])).await?;
    let mut occupied = crate::quota::QuotaAmounts::default();
    if let Some(row) = row {
        let used: crate::quota::QuotaAmounts =
            serde_json::from_str(&row.try_get::<String>("", "used")?)?;
        let reserved: crate::quota::QuotaAmounts =
            serde_json::from_str(&row.try_get::<String>("", "reserved")?)?;
        occupied.runtime_ms = used.runtime_ms.saturating_add(reserved.runtime_ms);
        occupied.ai_cost_micros = used.ai_cost_micros.saturating_add(reserved.ai_cost_micros);
    }
    let rate = assistant_rate(max_runtime_ms, use_worker);
    let runtime_ms = if funding == "hosted" || !crate::quota::enforcing() || tier.max_runtime_ms < 0
    {
        max_runtime_ms
    } else {
        tier.max_runtime_ms
            .saturating_sub(occupied.runtime_ms)
            .clamp(1, max_runtime_ms)
    };
    let operation_id = flow_like_types::create_id();
    let deadline = now + chrono::Duration::milliseconds(runtime_ms);
    crate::quota::reserve(
        state,
        crate::quota::QuotaRequest {
            operation_id: operation_id.clone(),
            payer_id: payer.clone(),
            actor_id: Some(sub.into()),
            app_id: app_id.map(ToOwned::to_owned),
            bot_id: bot.map(|bot| bot.bot_id.clone()),
            conversation_id: bot.and_then(|bot| bot.conv_id.clone()),
            model_id: Some(model.into()),
            provider: Some(provider.into()),
            kind: "assistant".into(),
            funding_class: funding.into(),
            execution_mode: "cloud_assistant".into(),
            deadline,
            amounts: if funding == "hosted" {
                crate::quota::QuotaAmounts {
                    ai_cost_micros: rate.all_in_micro_eur(0, runtime_ms),
                    ..Default::default()
                }
            } else {
                crate::quota::QuotaAmounts {
                    runtime_ms,
                    cloud_starts: 1,
                    ..Default::default()
                }
            },
        },
    )
    .await?;
    crate::compute_attempts::associate_current(
        &state.db,
        &operation_id,
        &payer,
        "assistant",
        if funding == "hosted" {
            "ai_serving"
        } else {
            "cloud_orchestration"
        },
    )
    .await?;
    Ok(AssistantUsage {
        operation_id,
        funding_class: funding.into(),
        deadline,
        max_runtime_ms: runtime_ms,
        rate,
        worker: false,
    })
}

pub(crate) async fn settle_assistant_usage(
    state: &AppState,
    usage: &AssistantUsage,
    elapsed_ms: i64,
    success: bool,
) -> Result<(), ApiError> {
    let amounts = if usage.funding_class == "hosted" {
        crate::quota::QuotaAmounts {
            ai_cost_micros: usage.rate.all_in_micro_eur(0, elapsed_ms),
            ..Default::default()
        }
    } else {
        crate::quota::QuotaAmounts {
            runtime_ms: elapsed_ms,
            cloud_starts: 1,
            ..Default::default()
        }
    };
    crate::quota::settle(state, &usage.operation_id, "assistant-terminal", amounts, true,
        json!({"status":if success {"completed"} else {"failed"},"elapsedMs":elapsed_ms,"accounting":usage.rate,"fundingClass":usage.funding_class,
            "providerCostMicroUsd":0,"servingCostMicroUsd":usage.rate.serving_cost(elapsed_ms),
            "costMicroEur":if usage.funding_class=="hosted" {Some(usage.rate.all_in_micro_eur(0,elapsed_ms))} else {None}})).await
}

const RUN_CANCELLED: &str = "Run cancelled";
const BOT_ANSWERS_ON_ITS_HOST: &str = "BOT_ANSWERS_ON_ITS_HOST";

/// A desktop or device bot runs where it lives, with that machine's models, network and tools;
/// this server never answers for it.
fn answers_on_its_host(bot: &crate::routes::bots::runtime::ChatBot) -> ApiError {
    let host = match bot.location {
        BotLocation::Desktop => "your desktop app",
        BotLocation::Device => "its device",
        BotLocation::Server => "the server",
    };
    ApiError::coded(
        axum::http::StatusCode::CONFLICT,
        BOT_ANSWERS_ON_ITS_HOST,
        format!(
            "{} runs on {host}, so it answers there and not in the browser. Your message waits for it in the conversation.",
            bot.context.name
        ),
    )
}

pub async fn global_chat(
    State(state): State<AppState>,
    Extension(user): Extension<AppUser>,
    Json(raw_payload): Json<Value>,
) -> Result<axum::response::Response, ApiError> {
    let sub = user.sub()?;
    let token = user_access_token(&user).ok_or_else(|| {
        ApiError::bad_request("FlowPilot in the browser requires an interactive session")
    })?;
    run_global_chat(state, sub, token, raw_payload, None).await
}

pub(crate) async fn run_global_chat(
    state: AppState,
    sub: String,
    token: String,
    mut raw_payload: Value,
    reserved: Option<AssistantUsage>,
) -> Result<axum::response::Response, ApiError> {
    let mut payload: GlobalChatRequest = serde_json::from_value(raw_payload.clone())
        .map_err(|_| ApiError::bad_request("Invalid assistant request"))?;
    validate(&payload)?;
    let request_started = std::time::Instant::now();
    let (profile, model_access) =
        load_user_profile_access(&state, &sub, payload.profile_id.as_deref())
            .await?
            .ok_or_else(|| {
                ApiError::bad_request(
                    "No profile found for this user. Finish onboarding in the app to create a profile with model Bits, then use FlowPilot in the browser.",
                )
            })?;
    let mut bot =
        crate::routes::bots::runtime::chat_bot(&state, &sub, payload.bot_id.as_deref(), &profile)
            .await?;
    let mut interactive_turn = match (&bot, &payload.interactive) {
        (Some(bot), Some(reference)) => {
            crate::bot_host::interactive::InteractiveTurn::find(
                &state,
                &sub,
                &bot.context.bot_id,
                reference,
            )
            .await?
        }
        _ => None,
    };
    if bot.is_some() && payload.interactive.is_some() && interactive_turn.is_none() {
        return Err(ApiError::not_found(
            "The bot conversation turn is unavailable",
        ));
    }
    if let Some(bot) = bot
        .as_ref()
        .filter(|bot| bot.location != BotLocation::Server)
    {
        if let Some(interactive) = &interactive_turn {
            interactive.hand_to_host(&state).await;
        }
        return Err(answers_on_its_host(bot));
    }
    let mut live_call = false;
    let mut trigger_files = Vec::new();
    let mut trigger_entry = None;
    if let (Some(bot), Some(interactive)) = (&mut bot, &mut interactive_turn) {
        interactive.ensure_owner(&sub)?;
        let (trigger, (trail, last_turn)) = flow_like_types::tokio::join!(
            interactive.trigger_entry(&state),
            interactive.read_trail(&state)
        );
        let trigger = trigger?;
        let facts = interactive.facts_of(trigger.as_ref());
        trigger_files = interactive.files_of(trigger.as_ref());
        bot.context.ephemeral_user_context = facts.ephemeral_user_context;
        bot.context.live_call = facts.live_call;
        bot.context.host_tools = std::mem::take(&mut bot.context.host_tools)
            .with_conversation_key(interactive.turn.conversation_id.clone())
            .with_last_turn(last_turn)
            .with_compaction_requested(payload.compact_context);
        live_call = facts.live_call;
        if !bot.context.ephemeral_user_context
            && let Some(trail) = trail
        {
            interactive.trail = Some(trail.clone());
            bot.context.host_tools = std::mem::take(&mut bot.context.host_tools).with_trail(trail);
        }
        if !bot.context.ephemeral_user_context {
            bot.context.host_tools = std::mem::take(&mut bot.context.host_tools)
                .with_reply_files(interactive.reply_files.clone());
        }
        trigger_entry = trigger;
    }
    if let (Some(bot), Some(interactive)) = (&bot, &interactive_turn)
        && !live_call
        && reserved.is_none()
        && !bot.context.ephemeral_user_context
    {
        let extra_attachments = payload
            .attachments_manifest
            .as_ref()
            .is_some_and(|manifest| !manifest.is_empty())
            || payload
                .current_images
                .as_ref()
                .is_some_and(|images| !images.is_empty())
            || payload
                .attachment_urls
                .as_ref()
                .is_some_and(|urls| !urls.is_empty());
        let outcome = interactive
            .quick_reply(&state, trigger_entry.as_ref(), bot, extra_attachments)
            .await;
        if outcome != crate::bot_host::interactive::QuickOutcome::Answer {
            return quick_reply_response(
                &state,
                &sub,
                bot.model.decision.as_deref().unwrap_or_default(),
                &interactive.turn.trigger_message_id,
                payload.scope,
                outcome,
            )
            .await;
        }
    }
    if let Some(bot) = &mut bot {
        bot.context.host_tools = std::mem::take(&mut bot.context.host_tools)
            .with_user_context(interactive_turn.is_some());
    }
    // A bot runs on its own model when the server can run it, else on the chat's selection.
    if let Some(bot) = &bot {
        let flow_like_state = master_flow_like_state(&state).await?;
        if let Some(model_id) = crate::routes::bots::runtime::server_bot_model(
            &state,
            &sub,
            &flow_like_state,
            &profile,
            &bot.model,
        )
        .await
        {
            payload.model_id = Some(model_id);
        } else if bot.model.primary.is_some() || !bot.model.fallbacks.is_empty() {
            tracing::warn!(
                bot_id = %bot.context.bot_id,
                primary = ?bot.model.primary,
                fallbacks = ?bot.model.fallbacks,
                chat_model = ?payload.model_id,
                "No model of the bot runs on this server; the chat's own selection answers"
            );
        }
        // Memory only with `memory` (FlowPilot bots always), on the bot's own embedding model
        // when it has one.
        payload.embedding_model_id = bot
            .context
            .memory_model(payload.embedding_model_id.as_deref())
            .map(str::to_string);
    }
    if let Some(rejection) = model_access.rejection(payload.model_id.as_deref()) {
        return Err(rejection);
    }
    let flow_like_state = master_flow_like_state(&state).await?;
    let selected_model = profile
        .resolve_completion_model(
            payload.model_id.as_deref(),
            &flow_like::flow::copilot::bot_model_preference(live_call),
            false,
            flow_like::state::FlowLikeState::completion_model_capabilities(&flow_like_state).await,
            None,
            flow_like_state.http_client.clone(),
        )
        .await?;
    let provider = selected_model.try_to_provider().ok_or_else(|| {
        ApiError::bad_request("Selected assistant model is not a completion provider")
    })?;
    ensure_metered_or_customer_provider(&provider.provider_name)?;
    let hosted = flow_like::flow_like_model_provider::provider::is_hosted_provider_name(
        &provider.provider_name,
    );
    let embedding_hosted = if let Some(embedding) = payload.embedding_model_id.as_deref() {
        let bit = profile
            .find_bit(embedding, flow_like_state.http_client.clone())
            .await?;
        let embedding = bit.try_to_embedding().ok_or_else(|| {
            ApiError::bad_request("Selected memory model is not an embedding provider")
        })?;
        Some(
            embedding
                .remote
                .as_ref()
                .is_some_and(|remote| remote.implementation.is_some())
                || flow_like::flow_like_model_provider::provider::is_hosted_provider_name(
                    &embedding.provider.provider_name,
                ),
        )
    } else {
        None
    };
    let funding = if hosted && embedding_hosted != Some(false) {
        "hosted"
    } else if hosted || embedding_hosted == Some(true) {
        "mixed"
    } else {
        "byok"
    };
    payload.model_id = Some(selected_model.id.clone());
    raw_payload["model_id"] = json!(selected_model.id);
    let interactive_scope = match &interactive_turn {
        Some(interactive) => {
            crate::routes::bots::runtime_token::turn_scope(&state.db, &interactive.turn).await?
        }
        None => None,
    };
    let metered_bot = bot.as_ref().map(|bot| crate::middleware::jwt::BotUser {
        bot_id: bot.context.bot_id.clone(),
        turn_id: interactive_turn
            .as_ref()
            .map(|interactive| interactive.turn.id.clone())
            .unwrap_or_else(crate::bot_caller::direct_turn_id),
        conv_id: interactive_scope,
    });
    let model_token = match &metered_bot {
        Some(bot) => Some(
            crate::bot_host::worker::executor_token(
                &sub,
                &bot.bot_id,
                bot.conv_id.as_deref(),
                &bot.turn_id,
                None,
                assistant_runtime_limit_ms(true, crate::routes::chat::hosted_worker::enabled())
                    / 1_000
                    + 120,
            )
            .ok_or_else(|| ApiError::internal("The bot model token could not be signed"))?,
        ),
        None => Some(token.clone()),
    };
    let usage = match reserved {
        Some(usage) if usage.funding_class == funding => usage,
        Some(_) => {
            return Err(ApiError::conflict(
                "Assistant model funding changed before execution. Please start a new turn.",
            ));
        }
        None => {
            reserve_assistant_usage_with_max_runtime(
                &state,
                &sub,
                &selected_model.id,
                &provider.provider_name,
                funding,
                None,
                assistant_runtime_limit_ms(
                    metered_bot.is_some(),
                    crate::routes::chat::hosted_worker::enabled(),
                ),
                true,
                metered_bot.as_ref(),
            )
            .await?
        }
    };
    if crate::routes::chat::hosted_worker::enabled() && reserved_is_new(&usage) {
        let mut worker_usage = usage.clone();
        worker_usage.worker = true;
        return crate::routes::chat::hosted_worker::dispatch(
            state,
            crate::routes::chat::hosted_worker::HostedAiJob::new(
                usage.operation_id.clone(),
                crate::routes::chat::hosted_worker::HostedWork::GlobalAssistant {
                    payload: raw_payload,
                    sub,
                    token,
                    usage: worker_usage,
                },
                usage.deadline,
            )
            .with_pace(if live_call {
                crate::routes::chat::hosted_worker::JobPace::Fast
            } else {
                crate::routes::chat::hosted_worker::JobPace::Standard
            }),
        )
        .await;
    }
    if !usage.worker && !crate::quota::mark_started(&state, &usage.operation_id).await? {
        return Err(ApiError::conflict(
            "Assistant operation has already started",
        ));
    }
    let token = model_token;
    let usage_started = std::time::Instant::now();
    let run_id = next_run_id();

    let hold = interactive_turn
        .as_ref()
        .map(|interactive| interactive.hold(&state));
    let reads_started = std::time::Instant::now();
    let attachments_manifest = flow_like::flow::copilot::with_stored_files(
        payload.attachments_manifest.as_deref().unwrap_or_default(),
        &trigger_files,
    );
    let wrote = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (opened, legacy_memory_policy, (attachments_manifest, attached_files)) = flow_like_types::tokio::join!(
        async {
            match (&bot, &interactive_turn) {
                (Some(bot), Some(interactive)) => {
                    crate::bot_host::memory::open_turn(
                        &state,
                        &flow_like_state,
                        &profile,
                        &bot.context,
                        &selected_model,
                        &interactive.turn,
                        &token,
                        &wrote,
                    )
                    .await
                }
                _ => None,
            }
        },
        async {
            match (&bot, &interactive_turn) {
                (Some(bot), Some(interactive)) => crate::bot_host::memory::memory_policy(
                    &state.db,
                    &interactive.turn.conversation_id,
                    &interactive.turn.owner_id,
                    &bot.context.bot_id,
                )
                .await
                .ok()
                .flatten()
                .map(|policy| (policy.use_owner_memory, policy.room))
                .unwrap_or((false, false)),
                _ => (true, false),
            }
        },
        async {
            match &bot {
                Some(_) => attachments::with_turn_files(&state, &sub, attachments_manifest).await,
                None => (attachments_manifest, Default::default()),
            }
        }
    );
    let reads_ms = reads_started.elapsed().as_millis() as u64;
    let memory_turn = match (&mut bot, opened) {
        (Some(bot), Some(opened)) => {
            bot.context.host_tools = opened.host_tools(std::mem::take(&mut bot.context.host_tools));
            Some(opened)
        }
        _ => None,
    };

    // Profile-scoped semantic memory, enabled only when the client selected an embedding model.
    // User-scoped by `sub` so tenants never share a namespace. Failures degrade to no memory.
    let memory = match payload
        .embedding_model_id
        .as_deref()
        .filter(|_| legacy_memory_policy.0 && (memory_turn.is_none() || legacy_memory_policy.1))
    {
        Some(embedding_id) if !embedding_id.trim().is_empty() => {
            match profile
                .find_bit(embedding_id, flow_like_state.http_client.clone())
                .await
            {
                Ok(bit) => {
                    // A bot keeps its own memory; FlowPilot (and Flux, for now) the profile's.
                    let memory_scope = match &bot {
                        Some(bot) => bot.context.memory_scope(&profile.id),
                        None => MemoryScope::Profile(profile.id.clone()),
                    };
                    match AssistantMemory::open(
                        flow_like_state.clone(),
                        Some(&sub),
                        &memory_scope,
                        &bit,
                        token.clone(),
                        Some(ModelUsageContext {
                            app_id: None,
                            run_id: Some(run_id.clone()),
                            api_base_url: None,
                        }),
                    )
                    .await
                    {
                        Ok(memory) => Some(Arc::new(if legacy_memory_policy.1 {
                            memory.read_only()
                        } else {
                            memory
                        })),
                        Err(error) => {
                            tracing::warn!(%error, "[global_chat] memory init failed");
                            None
                        }
                    }
                }
                Err(error) => {
                    tracing::warn!(%error, embedding_id, "[global_chat] embedding model not found");
                    None
                }
            }
        }
        _ => None,
    };

    let context_input = PlatformContextInput {
        user_context: payload.user_context.as_deref(),
        active_profile: Some((profile.name.as_str(), profile.id.as_str())),
        switchable_profiles: &[],
        open_board: payload.board_context.as_ref(),
        open_data_studio: payload.data_studio_context.as_ref(),
        pointed_at: payload.pointed_at.as_ref(),
        attachments: &attachments_manifest,
    };
    let context = match &bot {
        Some(bot) => bot_platform_context(&bot.context, context_input),
        None => build_platform_context(context_input),
    };
    // A turn answering shared context keeps the chat's prompt and history: memory holds only
    // value-free notes of it. Other memory turns read live session snapshots from a section.
    let ephemeral_user_context = bot
        .as_ref()
        .is_some_and(|bot| bot.context.ephemeral_user_context);
    let context = match (&memory_turn, &interactive_turn) {
        (Some(opened), Some(interactive)) if !ephemeral_user_context => {
            let shared = crate::bot_host::history::shared_context(
                &state.db,
                &interactive.turn.bot_id,
                &interactive.turn.conversation_id,
            )
            .await?;
            [Some(context), Some(opened.context().to_string()), shared]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join("\n\n")
        }
        (Some(opened), _) => format!("{context}\n\n{}", opened.context()),
        (None, _) => context,
    };
    if let Some(opened) = memory_turn.as_ref().filter(|_| !ephemeral_user_context) {
        payload.user_prompt = opened.prompt().to_string();
        payload.history = opened.history();
    }

    // Merge inline base64 images with any signed-URL attachments fetched server-side.
    let current_images = {
        let mut images = payload.current_images.take().unwrap_or_default();
        if let Some(urls) = payload.attachment_urls.as_deref() {
            images.extend(attachments::resolve_attachment_images(&state, &sub, urls).await);
        }
        (!images.is_empty()).then_some(images)
    };

    let scope = payload.scope;

    let channel = build_chat_channel(&state, &run_id, &sub).await?;
    let (frames_tx, mut frames_rx) = mpsc::unbounded_channel::<GlobalChatFrame>();
    let bridge: Arc<dyn PlatformToolBridge> = Arc::new(match &bot {
        Some(bot) => {
            let principal = metered_bot.as_ref();
            let (bot_tools, assistant_model) = flow_like_types::tokio::join!(
                crate::bot_tools::turn_host(
                    &state,
                    &sub,
                    principal.map_or(run_id.as_str(), |principal| principal.turn_id.as_str()),
                    &bot.context,
                    &profile,
                    &flow_like_state,
                    &selected_model,
                    token.clone(),
                    crate::routes::bots::tool_grants::rows_for_owner(
                        &state,
                        &bot.context.bot_id,
                        &sub
                    ),
                    principal.and_then(|principal| principal.conv_id.as_deref()),
                    interactive_turn
                        .as_ref()
                        .map(|turn| turn.turn.conversation_id.as_str()),
                    Some(flow_like_bot_tools::TurnSite::OwnerLive),
                    attached_files,
                ),
                crate::routes::bots::runtime::server_assistant_model(
                    &state,
                    &sub,
                    &flow_like_state,
                    &profile,
                    bot.context.subtask_model.as_deref(),
                    &selected_model.id,
                )
            );
            let bridge = if bot.context.toolset == BotToolset::Capabilities {
                ServerPlatformBridge::bot(channel.clone(), frames_tx.clone())
            } else {
                ServerPlatformBridge::orchestrator(channel.clone(), frames_tx.clone())
            };
            bridge
                .with_bot_tools(bot_tools)
                .with_assistant_model(assistant_model)
        }
        _ => ServerPlatformBridge::orchestrator(channel.clone(), frames_tx.clone()),
    });

    let token_frames = frames_tx.clone();
    let first_token_ms = Arc::new(std::sync::atomic::AtomicU64::new(u64::MAX));
    let first_token_at = first_token_ms.clone();
    let bot_usage = interactive_turn.as_ref().map(|turn| turn.usage.clone());
    let on_token = move |chunk: String| {
        if let Some(usage) = &bot_usage {
            usage.observe(&chunk);
        }
        let _ = first_token_at.compare_exchange(
            u64::MAX,
            request_started.elapsed().as_millis() as u64,
            std::sync::atomic::Ordering::Relaxed,
            std::sync::atomic::Ordering::Relaxed,
        );
        let _ = token_frames.send(GlobalChatFrame::Token(chunk));
    };

    let (done_tx, mut done_rx) = oneshot::channel::<Result<UnifiedCopilotResponse, String>>();
    let channel_for_task = channel.clone();

    let talk = bot.as_ref().map(|bot| {
        let host = crate::bot_host::talk::ServerTalkHost::for_chat(state.clone(), &sub, &run_id);
        Arc::new(BotTalk::for_run(
            Arc::new(host),
            &bot.context,
            flow_like_types::bot::BotLocation::Server,
        ))
    });
    let usage_state = state.clone();
    let sub_task_compute = bot.as_ref().map(|bot| bot.context.compute.clone());
    flow_like_types::tokio::spawn(async move {
        let remaining = (usage.deadline - chrono::Utc::now())
            .num_milliseconds()
            .max(1) as u64;
        let thinking = Some(if live_call {
            flow_like::flow::copilot::bot_thinking(true)
        } else {
            flowpilot_thinking(payload.reasoning_effort.as_deref())
        });
        let prep_ms = request_started.elapsed().as_millis() as u64;
        let model_label = payload.model_id.clone().unwrap_or_default();
        let chat = async move {
            match bot {
                Some(bot) => {
                    run_bot_chat_with_talk(
                        flow_like_state,
                        Some(profile),
                        Arc::new(bot.context),
                        context,
                        payload.user_prompt,
                        current_images,
                        payload.history,
                        payload.model_id,
                        thinking,
                        token,
                        bridge,
                        memory,
                        Some(on_token),
                        talk,
                    )
                    .await
                }
                None => {
                    run_platform_chat(
                        flow_like_state,
                        Some(profile),
                        context,
                        payload.user_prompt,
                        current_images,
                        payload.history,
                        payload.model_id,
                        thinking,
                        token,
                        bridge,
                        memory,
                        Some(on_token),
                    )
                    .await
                }
            }
        };
        let result = flow_like_types::tokio::time::timeout(Duration::from_millis(remaining), chat).await
        .map_err(|_| "The cloud assistant reached its runtime allowance. You can continue locally in Studio or review your plan's usage.".to_owned())
        .and_then(|result| result.map_err(|error| error.to_string()))
        .map(|message| UnifiedCopilotResponse {
            message,
            commands: Vec::new(),
            components: Vec::new(),
            canvas_settings: None,
            root_component_id: None,
            flowscript_workspace: None,
            flow_ir_commit: None,
            suggestions: Vec::new(),
            active_scope: scope,
        })
        .map_err(|e| e.to_string());

        if let Err(error) = settle_assistant_usage(
            &usage_state,
            &usage,
            usage_started.elapsed().as_millis().min(i64::MAX as u128) as i64
                + sub_task_compute.map_or(0, |compute| compute.extra_millis()),
            result.is_ok(),
        )
        .await
        {
            tracing::error!(%error, operation_id = %usage.operation_id, "Assistant usage settlement remains pending");
        }

        if let Some(hold) = hold {
            hold.abort();
        }
        if live_call && let Some(interactive) = &interactive_turn {
            let first_token = first_token_ms.load(std::sync::atomic::Ordering::Relaxed);
            tracing::info!(
                target: "bot_call_latency",
                route = "interactive",
                turn_id = %interactive.turn.id,
                bot_id = %interactive.turn.bot_id,
                queued_ms = chrono::Utc::now().timestamp_millis()
                    - interactive.turn.created_at.timestamp_millis()
                    - request_started.elapsed().as_millis() as i64,
                prep_ms,
                reads_ms,
                first_token_ms = (first_token != u64::MAX).then_some(first_token),
                total_ms = request_started.elapsed().as_millis() as u64,
                model = %model_label,
                ok = result.is_ok(),
                "voice call turn"
            );
        }
        if let Some(interactive) = &interactive_turn {
            if live_call && matches!(&result, Err(error) if error.contains(RUN_CANCELLED)) {
                if let Err(error) = crate::bot_host::ledger::cancel_owned_in(
                    &usage_state.db,
                    &interactive.turn.owner_id,
                    &interactive.turn.bot_id,
                    &interactive.turn.id,
                    crate::routes::inbox::now_millis(),
                )
                .await
                {
                    tracing::warn!(%error, turn_id = %interactive.turn.id, "Interactive chat: the cancelled live call turn was not cancelled");
                }
            } else {
                let (text, code) = match &result {
                    Ok(response) => (response.message.as_str(), None),
                    Err(error) => (error.as_str(), Some("BOT_TURN_INTERACTIVE_FAILED")),
                };
                if let Err(error) = interactive.store_reply(&usage_state, text, code).await {
                    tracing::error!(%error, turn_id = %interactive.turn.id, "Interactive chat: the reply was not stored");
                }
            }
        }
        if let (Ok(_), Some(opened)) = (&result, memory_turn) {
            opened.finish();
        }

        // Close here (not in the SSE stream) so rows and transport connections never leak when the
        // client disconnects.
        channel_for_task.close().await;
        let _ = done_tx.send(result);
    });

    let stream = async_stream::stream! {
        yield Ok::<Event, Infallible>(
            Event::default()
                .event("run")
                .data(run_event_payload(&run_id, &channel.handle(), &selected_model.id).to_string()),
        );

        let mut frame_stream_open = true;
        loop {
            flow_like_types::tokio::select! {
                frame = frames_rx.recv(), if frame_stream_open => {
                    match frame {
                        Some(GlobalChatFrame::Token(token)) => {
                            yield Ok::<Event, Infallible>(Event::default().event("token").data(token));
                        }
                        Some(GlobalChatFrame::ToolRequest(request)) => {
                            yield Ok::<Event, Infallible>(Event::default().event("tool_request").data(request.to_string()));
                        }
                        None => {
                            frame_stream_open = false;
                        }
                    }
                }
                result = &mut done_rx => {
                    // Drain any buffered frames the task produced before completing so
                    // trailing incremental tokens are not dropped by the select! race.
                    while let Ok(frame) = frames_rx.try_recv() {
                        match frame {
                            GlobalChatFrame::Token(token) => {
                                yield Ok::<Event, Infallible>(Event::default().event("token").data(token));
                            }
                            GlobalChatFrame::ToolRequest(request) => {
                                yield Ok::<Event, Infallible>(Event::default().event("tool_request").data(request.to_string()));
                            }
                        }
                    }
                    match result {
                        Ok(Ok(resp)) => {
                            let json = serde_json::to_string(&resp).unwrap_or_else(|_| "{}".to_string());
                            yield Ok::<Event, Infallible>(Event::default().event("final").data(json));
                        }
                        Ok(Err(err)) => {
                            let json = serde_json::to_string(&json!({ "error": err })).unwrap_or_else(|_| "{\"error\":\"unknown\"}".to_string());
                            yield Ok::<Event, Infallible>(Event::default().event("error").data(json));
                        }
                        Err(_closed) => {
                            yield Ok::<Event, Infallible>(Event::default().event("error").data("{\"error\":\"copilot task cancelled\"}"));
                        }
                    }
                    break;
                }
            }
        }
    };

    let sse = Sse::new(stream).keep_alive(
        KeepAlive::new()
            .text("keep-alive")
            .interval(Duration::from_secs(15)),
    );
    Ok(<Sse<_> as axum::response::IntoResponse>::into_response(sse))
}

/// The stream of a 1:1 turn the cheap decision ended without the main model: a reaction frame
/// the chat shows on the user's message, or nothing at all, then an empty final answer.
async fn quick_reply_response(
    state: &AppState,
    sub: &str,
    model_id: &str,
    trigger_message_id: &str,
    scope: CopilotScope,
    outcome: crate::bot_host::interactive::QuickOutcome,
) -> Result<axum::response::Response, ApiError> {
    let run_id = next_run_id();
    let channel = build_chat_channel(state, &run_id, sub).await?;
    let run = run_event_payload(&run_id, &channel.handle(), model_id).to_string();
    channel.close().await;
    let reaction = match outcome {
        crate::bot_host::interactive::QuickOutcome::Reacted(emoji) => {
            Some(flow_like::flow::copilot::stream::stream_frame(
                "reaction",
                &json!({ "emoji": emoji, "target": trigger_message_id }),
            ))
        }
        _ => None,
    };
    let done = serde_json::to_string(&UnifiedCopilotResponse {
        message: String::new(),
        commands: Vec::new(),
        components: Vec::new(),
        canvas_settings: None,
        root_component_id: None,
        flowscript_workspace: None,
        flow_ir_commit: None,
        suggestions: Vec::new(),
        active_scope: scope,
    })
    .unwrap_or_else(|_| "{}".to_owned());
    let stream = async_stream::stream! {
        yield Ok::<Event, Infallible>(Event::default().event("run").data(run));
        if let Some(frame) = reaction {
            yield Ok::<Event, Infallible>(Event::default().event("token").data(frame));
        }
        yield Ok::<Event, Infallible>(Event::default().event("final").data(done));
    };
    Ok(<Sse<_> as axum::response::IntoResponse>::into_response(
        Sse::new(stream),
    ))
}

/// Query for the memory endpoints: FlowPilot's memory of `profile_id`, or with `bot_id` the
/// memory of one of the caller's bots (`general` for Assistant).
#[derive(Debug, Deserialize)]
pub struct MemoryQuery {
    pub profile_id: String,
    #[serde(default)]
    pub bot_id: Option<String>,
}

impl MemoryQuery {
    async fn scope(&self, state: &AppState, sub: &str) -> Result<MemoryScope, ApiError> {
        crate::routes::bots::runtime::memory_scope(
            &state.db,
            sub,
            &self.profile_id,
            self.bot_id.as_deref(),
        )
        .await
    }
}

/// Stored-memory count + the embedding model that produced it, for the caller's user-scoped memory.
/// Memory is isolated by the authenticated `sub`, so the `profile_id` only ever addresses the
/// caller's own namespace.
pub async fn global_chat_memory_status(
    State(state): State<AppState>,
    Extension(user): Extension<AppUser>,
    Query(query): Query<MemoryQuery>,
) -> Result<Json<MemoryStatus>, ApiError> {
    let sub = user.sub()?;
    let scope = query.scope(&state, &sub).await?;
    let flow_like_state = master_flow_like_state(&state).await?;
    let status = AssistantMemory::status(flow_like_state, Some(&sub), &scope)
        .await
        .map_err(|e| ApiError::internal(format!("Failed to read memory: {e}")))?;
    Ok(Json(status))
}

/// Drop the caller's memory table for a profile or bot (used when the embedding model changes).
pub async fn global_chat_clear_memory(
    State(state): State<AppState>,
    Extension(user): Extension<AppUser>,
    Query(query): Query<MemoryQuery>,
) -> Result<Json<Value>, ApiError> {
    let sub = user.sub()?;
    let scope = query.scope(&state, &sub).await?;
    let flow_like_state = master_flow_like_state(&state).await?;
    AssistantMemory::clear(flow_like_state, Some(&sub), &scope)
        .await
        .map_err(|e| ApiError::internal(format!("Failed to clear memory: {e}")))?;
    Ok(Json(json!({ "status": "ok" })))
}

/// List the caller's stored observations for a profile or bot (newest first) for
/// review/management.
pub async fn global_chat_list_memories(
    State(state): State<AppState>,
    Extension(user): Extension<AppUser>,
    Query(query): Query<MemoryQuery>,
) -> Result<Json<Vec<MemoryEntry>>, ApiError> {
    let sub = user.sub()?;
    let scope = query.scope(&state, &sub).await?;
    let flow_like_state = master_flow_like_state(&state).await?;
    let entries = AssistantMemory::list(flow_like_state, Some(&sub), &scope)
        .await
        .map_err(|e| ApiError::internal(format!("Failed to list memories: {e}")))?;
    Ok(Json(entries))
}

/// Delete a single stored observation by id from the caller's memory.
pub async fn global_chat_delete_memory(
    State(state): State<AppState>,
    Extension(user): Extension<AppUser>,
    Path(id): Path<String>,
    Query(query): Query<MemoryQuery>,
) -> Result<Json<Value>, ApiError> {
    let sub = user.sub()?;
    let scope = query.scope(&state, &sub).await?;
    let flow_like_state = master_flow_like_state(&state).await?;
    AssistantMemory::delete_entry(flow_like_state, Some(&sub), &scope, &id)
        .await
        .map_err(|e| ApiError::internal(format!("Failed to delete memory: {e}")))?;
    Ok(Json(json!({ "status": "ok" })))
}

/// Backends available to the browser FlowPilot for this deployment. Unlike the desktop, no agent-SDK
/// backends (GitHub Copilot / Codex / Claude Code) are offered — they are local-only — so the client
/// should hide them and use profile Bits models exclusively.
#[derive(Debug, Serialize)]
pub struct GlobalChatBackends {
    /// Whether profile Bits (provider) models are available. Always true server-side.
    pub bits_enabled: bool,
    /// Agent-SDK backends available in this environment. Always empty in the browser.
    pub agent_backends: Vec<String>,
}

pub async fn global_chat_backends(
    Extension(user): Extension<AppUser>,
) -> Result<Json<GlobalChatBackends>, ApiError> {
    let _ = user.sub()?;
    Ok(Json(GlobalChatBackends {
        bits_enabled: true,
        agent_backends: Vec::new(),
    }))
}
