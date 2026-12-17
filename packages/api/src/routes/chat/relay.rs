#![allow(clippy::too_many_arguments)]

//! Shared plumbing for the hosted model proxy.
//!
//! Chat, Responses, and System One share catalog authority, tier enforcement,
//! and usage accounting. Each surface keeps its own request contract and limits.

use crate::entity::llm_usage_tracking;
use crate::{
    entity::bit,
    error::ApiError,
    execution::{live_run::live_run, state::ExecutionRunRecord, subject::account_user_id},
    middleware::jwt::{AppUser, ExecutorUse, ExecutorUser},
    permission::role_permission::{RolePermissions, has_role_permission},
    state::AppState,
    usage_accounting::{
        HostedRateSnapshot, MediaTokens, UsageInvocationSettlement, UsageInvocationStart,
        record_provider_request_id, settle_hosted_usage_invocation,
        start_instance_usage_invocation, start_usage_invocation,
    },
};
use axum::{
    body::Body,
    http::{HeaderMap, HeaderValue, StatusCode},
    response::Response as AxumResponse,
};
use flow_like::bit::{Bit, BitTypes};
use flow_like::flow_like_model_provider::provider::{ModelApiSurface, ModelProvider};
use flow_like_types::Bytes;
use flow_like_types::anyhow;
use flow_like_types::create_id;
use futures_util::StreamExt;
use sea_orm::Set;
use sea_orm::{ActiveEnum, ConnectionTrait, EntityTrait};
use serde_json::Value as JsonValue;
use std::convert::Infallible;

const APP_ID_HEADER: &str = "x-flow-like-app-id";

/// Output reserved for a request without an output limit.
const ESTIMATED_OUTPUT_TOKENS: i64 = 4096;

/// Bound the provider work before reserving money. Hidden conversation state and
/// media inputs reserve the context ceiling because their tokens are not in the
/// request text. Hosted provider tools require their own tariff before enabling.
///
/// A request without an output limit reaches the provider without one when
/// `bills_overrun`, since its settlement charges the full cost; otherwise the
/// reserved estimate becomes the limit.
fn bound_hosted_request(
    body: &mut JsonValue,
    surface: ModelApiSurface,
    rate: &HostedRateSnapshot,
    provider: &HostedProvider,
    bills_overrun: bool,
) -> Result<(i64, i64), ApiError> {
    if surface == ModelApiSurface::SystemOne {
        return bound_systemone_request(body, rate, provider);
    }
    if rate.input_micro_usd_per_million_bytes.is_some() {
        return Err(ApiError::internal(
            "Chat models require a token-based provider tariff",
        ));
    }
    let obj = body
        .as_object_mut()
        .ok_or_else(|| ApiError::bad_request("Expected a request object"))?;
    if obj.get("n").is_some_and(|n| n.as_i64() != Some(1))
        || obj.get("best_of").is_some_and(|n| n.as_i64() != Some(1))
        || obj.get("background").and_then(JsonValue::as_bool) == Some(true)
        || obj.get("web_search_options").is_some()
        || obj.get("prediction").is_some()
        || obj
            .get("service_tier")
            .and_then(JsonValue::as_str)
            .is_some_and(|tier| !matches!(tier, "default" | "auto"))
        || obj
            .get("plugins")
            .and_then(JsonValue::as_array)
            .is_some_and(|plugins| !plugins.is_empty())
        || obj
            .get("tools")
            .and_then(JsonValue::as_array)
            .is_some_and(|tools| {
                tools.iter().any(|tool| {
                    tool.get("type")
                        .and_then(JsonValue::as_str)
                        .is_some_and(|kind| !matches!(kind, "function" | "custom"))
                })
            })
    {
        return Err(ApiError::bad_request(
            "Hosted AI supports one response and client-executed tools. Use your own provider for background generation or provider-billed tools.",
        ));
    }
    let media = answer_media(obj, surface, rate, provider, bills_overrun)?;
    let requested = obj
        .get("max_tokens")
        .or_else(|| obj.get("max_completion_tokens"))
        .or_else(|| obj.get("max_output_tokens"))
        .map(|value| {
            value.as_i64().filter(|value| *value > 0).ok_or_else(|| {
                ApiError::bad_request("Output token limit must be a positive integer")
            })
        })
        .transpose()?;
    let output = requested
        .unwrap_or(ESTIMATED_OUTPUT_TOKENS)
        .min(rate.context_tokens.saturating_sub(1));
    if output <= 0 {
        return Err(ApiError::bad_request(
            "Model context cannot fit this request",
        ));
    }
    for field in [
        "max_tokens",
        "max_completion_tokens",
        "max_output_tokens",
        "models",
        "route",
    ] {
        obj.remove(field);
    }
    let limit_field = match surface {
        ModelApiSurface::Responses => "max_output_tokens",
        _ => "max_completion_tokens",
    };
    obj.insert(limit_field.into(), serde_json::json!(output));
    // OpenRouter caps `max_price` by its text rates; a media answer would match no endpoint.
    if *provider == HostedProvider::OpenRouter
        && rate.provider_pricing_available
        && media.is_empty()
    {
        let routing = obj
            .entry("provider")
            .or_insert_with(|| serde_json::json!({}));
        if !routing.is_object() {
            *routing = serde_json::json!({});
        }
        routing["max_price"] = serde_json::json!({
            "prompt": rate.input_micro_usd_per_million_tokens as f64 / 1_000_000.0,
            "completion": rate.output_micro_usd_per_million_tokens as f64 / 1_000_000.0,
        });
    }
    // Sized with the limit in place, so the reservation is the same whether or not the limit is
    // forwarded.
    let serialized =
        serde_json::to_vec(body).map_err(|_| ApiError::bad_request("Unable to size request"))?;
    if requested.is_none()
        && bills_overrun
        && let Some(obj) = body.as_object_mut()
    {
        obj.remove(limit_field);
    }
    // `modalities` and `audio` ask for the answer's media; they are not media input.
    let request_text = match body.as_object() {
        Some(obj) if !media.is_empty() => {
            let mut request = obj.clone();
            request.remove("modalities");
            request.remove("audio");
            serde_json::to_string(&request).unwrap_or_default()
        }
        _ => String::from_utf8_lossy(&serialized).into_owned(),
    };
    let hidden_input = body.get("previous_response_id").is_some()
        || body.get("conversation").is_some()
        || request_text.contains("image")
        || request_text.contains("audio")
        || request_text.contains("file");
    // Serialized bytes over-count tokens, so they cap the reservation instead of rejecting
    // an output budget that fits; the provider enforces the model's real context window.
    let input_ceiling = rate.context_tokens.saturating_sub(output);
    let input = if hidden_input {
        input_ceiling
    } else {
        (serialized.len() as i64)
            .saturating_add(1024)
            .min(input_ceiling)
    };
    Ok((
        input.saturating_add(output),
        rate.provider_cost_answering_in(&media, input, output),
    ))
}

/// The media a request asks its answer in: `modalities` beyond text, and `audio` (voice and
/// format) for speech. Each needs Chat Completions and an output price on the Bit; OpenRouter,
/// which states the cost of every reply, also serves a caller billed the full cost without one.
fn answer_media(
    obj: &serde_json::Map<String, JsonValue>,
    surface: ModelApiSurface,
    rate: &HostedRateSnapshot,
    provider: &HostedProvider,
    bills_overrun: bool,
) -> Result<Vec<&'static str>, ApiError> {
    let mut media = Vec::new();
    if let Some(modalities) = obj.get("modalities").filter(|value| !value.is_null()) {
        let modalities = modalities
            .as_array()
            .ok_or_else(|| ApiError::bad_request("`modalities` must be a list"))?;
        for modality in modalities {
            match modality.as_str() {
                Some("text") => {}
                Some("image") => media.push("image"),
                Some("audio") => media.push("audio"),
                _ => {
                    return Err(ApiError::bad_request(format!(
                        "Hosted AI answers in text, image or audio, not {modality}"
                    )));
                }
            }
        }
    }
    if obj.get("audio").is_some_and(|audio| !audio.is_null()) {
        media.push("audio");
    }
    media.sort_unstable();
    media.dedup();
    if media.is_empty() {
        return Ok(media);
    }
    if surface != ModelApiSurface::ChatCompletions {
        return Err(ApiError::bad_request(
            "Image and audio answers need a model on the Chat Completions surface",
        ));
    }
    let states_its_cost = *provider == HostedProvider::OpenRouter && bills_overrun;
    if let Some(unpriced) = media
        .iter()
        .find(|modality| rate.media_output_rate(modality).is_none())
        && !states_its_cost
    {
        return Err(ApiError::bad_request(format!(
            "Hosted AI has no {unpriced} price for this model yet. Use your own provider for {unpriced} answers."
        )));
    }
    Ok(media)
}

fn bit_surface(bit: &Bit, provider: &ModelProvider) -> Result<ModelApiSurface, ApiError> {
    if bit.bit_type == BitTypes::SystemOne {
        return Ok(ModelApiSurface::SystemOne);
    }
    if provider.api_surface_or_default() == ModelApiSurface::SystemOne {
        return Err(ApiError::bad_request(
            "System One requires a SystemOne model Bit",
        ));
    }
    Ok(provider.api_surface_or_default())
}

pub(super) fn supports_surface(provider: &HostedProvider, surface: ModelApiSurface) -> bool {
    if surface == ModelApiSurface::SystemOne {
        matches!(
            provider,
            HostedProvider::OpenRouter
                | HostedProvider::Azure
                | HostedProvider::TypeSafe
                | HostedProvider::SystemOneCompatible
                | HostedProvider::Cloudflare
        )
    } else {
        !matches!(
            provider,
            HostedProvider::TypeSafe
                | HostedProvider::SystemOneCompatible
                | HostedProvider::Cloudflare
        )
    }
}

fn bound_systemone_request(
    body: &JsonValue,
    rate: &HostedRateSnapshot,
    provider: &HostedProvider,
) -> Result<(i64, i64), ApiError> {
    if !supports_surface(provider, ModelApiSurface::SystemOne) {
        return Err(ApiError::bad_request(
            "This hosted provider does not support System One",
        ));
    }
    let request = super::systemone::validate_payload(body)?;
    if rate.input_micro_usd_per_million_bytes.is_some() || rate.context_tokens <= 0 {
        return Err(ApiError::bad_request(
            "System One requires a token tariff and positive context length",
        ));
    }
    // LEV evaluates multi-option choices in both orders. Other families can
    // evaluate each question separately, so reserve each possible full context.
    let count = request.questions.len() as i64;
    let evaluations = request
        .questions
        .values()
        .map(|question| match question {
            flow_like::flow_like_model_provider::systemone::SystemOneQuestion::Choice {
                criteria,
                ..
            } if criteria.len() > 1 => 2,
            _ => 1,
        })
        .sum();
    let input = rate.context_tokens.saturating_mul(evaluations);
    let options: i64 = request
        .questions
        .values()
        .map(|question| match question {
            flow_like::flow_like_model_provider::systemone::SystemOneQuestion::Choice {
                criteria,
                ..
            } => criteria.len() as i64,
            _ => 0,
        })
        .sum();
    // A chosen label appears twice, and every choice adds a probability value.
    let output = (serde_json::to_vec(body)?.len() as i64)
        .saturating_mul(2)
        .saturating_add(count.saturating_mul(1024))
        .saturating_add(options.saturating_mul(32));
    Ok((
        input.saturating_add(output),
        rate.provider_cost(input, output),
    ))
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) enum HostedProvider {
    OpenRouter,
    OpenAI,
    Anthropic,
    Bedrock,
    Azure,
    Vertex,
    TypeSafe,
    SystemOneCompatible,
    Cloudflare,
}

impl HostedProvider {
    pub(super) fn from_provider_name(name: &str) -> Option<Self> {
        let name_lower = name.trim().to_lowercase();
        match name_lower.as_str() {
            "premium" | "internal" | "hosted" | "hosted:openrouter" => Some(Self::OpenRouter),
            "hosted:openai" => Some(Self::OpenAI),
            "hosted:anthropic" => Some(Self::Anthropic),
            "hosted:bedrock" => Some(Self::Bedrock),
            "hosted:azure" => Some(Self::Azure),
            "hosted:vertex" => Some(Self::Vertex),
            "hosted:typesafe" => Some(Self::TypeSafe),
            "hosted:systemone_compatible" => Some(Self::SystemOneCompatible),
            "hosted:cloudflare" => Some(Self::Cloudflare),
            _ => None,
        }
    }

    pub(super) fn env_endpoint_key(&self) -> &'static str {
        match self {
            Self::OpenRouter => "OPENROUTER_ENDPOINT",
            Self::OpenAI => "HOSTED_OPENAI_ENDPOINT",
            Self::Anthropic => "HOSTED_ANTHROPIC_ENDPOINT",
            Self::Bedrock => "HOSTED_BEDROCK_ENDPOINT",
            Self::Azure => "HOSTED_AZURE_ENDPOINT",
            Self::Vertex => "HOSTED_VERTEX_ENDPOINT",
            Self::TypeSafe => "HOSTED_TYPESAFE_ENDPOINT",
            Self::SystemOneCompatible => "HOSTED_SYSTEMONE_ENDPOINT",
            Self::Cloudflare => "HOSTED_CLOUDFLARE_ACCOUNT_ID",
        }
    }

    pub(super) fn env_api_key(&self) -> &'static str {
        match self {
            Self::OpenRouter => "OPENROUTER_API_KEY",
            Self::OpenAI => "HOSTED_OPENAI_API_KEY",
            Self::Anthropic => "HOSTED_ANTHROPIC_API_KEY",
            Self::Bedrock => "HOSTED_BEDROCK_API_KEY",
            Self::Azure => "HOSTED_AZURE_API_KEY",
            Self::Vertex => "HOSTED_VERTEX_API_KEY",
            Self::TypeSafe => "HOSTED_TYPESAFE_API_KEY",
            Self::SystemOneCompatible => "HOSTED_SYSTEMONE_API_KEY",
            Self::Cloudflare => "HOSTED_CLOUDFLARE_API_TOKEN",
        }
    }

    pub(super) fn default_endpoint(&self) -> Option<&'static str> {
        match self {
            Self::OpenRouter => Some("https://openrouter.ai/api"),
            Self::OpenAI => Some("https://api.openai.com"),
            Self::Anthropic => Some("https://api.anthropic.com"),
            Self::Bedrock => None,
            Self::Azure => None,
            Self::Vertex => None,
            Self::TypeSafe => Some("https://api.typesafe.ai"),
            Self::SystemOneCompatible | Self::Cloudflare => None,
        }
    }

    /// Upstream URL for `surface`.
    ///
    /// A configured endpoint may already carry either surface's path, so both
    /// are stripped before the provider-specific prefix is rebuilt. That keeps a
    /// deployment whose `HOSTED_*_ENDPOINT` points straight at
    /// `…/v1/chat/completions` working on `/responses` too.
    pub(super) fn endpoint_url(&self, endpoint: &str, surface: ModelApiSurface) -> String {
        if *self == Self::Cloudflare {
            return format!("https://api.cloudflare.com/client/v4/accounts/{endpoint}/ai/run");
        }
        if *self == Self::Azure {
            return azure_endpoint_url(endpoint, surface);
        }
        let endpoint = endpoint.trim_end_matches('/');
        let endpoint = endpoint
            .strip_suffix("/chat/completions")
            .or_else(|| endpoint.strip_suffix("/responses"))
            .or_else(|| endpoint.strip_suffix("/systemone"))
            .unwrap_or(endpoint);
        let path = surface_path(surface);

        if endpoint.ends_with("/v1") {
            return format!("{endpoint}/{path}");
        }

        match self {
            Self::Cloudflare => unreachable!("Cloudflare URL was resolved above"),
            Self::Azure => unreachable!("Azure URL was resolved above"),
            Self::Bedrock if endpoint.ends_with("/openai") => {
                format!("{endpoint}/v1/{path}")
            }
            Self::Bedrock
                if endpoint.starts_with("https://bedrock-runtime.")
                    && super::bedrock_auth::validate_target(&format!(
                        "{endpoint}/openai/v1/{path}"
                    ))
                    .is_ok() =>
            {
                format!("{endpoint}/openai/v1/{path}")
            }
            Self::Vertex if endpoint.ends_with("/openapi") => format!("{endpoint}/{path}"),
            Self::OpenRouter
            | Self::OpenAI
            | Self::Anthropic
            | Self::Bedrock
            | Self::Vertex
            | Self::TypeSafe
            | Self::SystemOneCompatible => {
                format!("{endpoint}/v1/{path}")
            }
        }
    }

    pub(super) fn label(&self) -> &'static str {
        match self {
            Self::OpenRouter => "openrouter",
            Self::OpenAI => "openai",
            Self::Anthropic => "anthropic",
            Self::Bedrock => "bedrock",
            Self::Azure => "azure",
            Self::Vertex => "vertex",
            Self::TypeSafe => "typesafe",
            Self::SystemOneCompatible => "systemone_compatible",
            Self::Cloudflare => "cloudflare",
        }
    }
}

fn azure_endpoint_url(endpoint: &str, surface: ModelApiSurface) -> String {
    let endpoint = endpoint.trim_end_matches('/');
    let endpoint = endpoint
        .strip_suffix("/chat/completions")
        .or_else(|| endpoint.strip_suffix("/responses"))
        .or_else(|| endpoint.strip_suffix("/systemone"))
        .unwrap_or(endpoint);
    if surface != ModelApiSurface::SystemOne
        && endpoint.ends_with("/v1")
        && !endpoint.ends_with("/providers/microsoft/v1")
    {
        return format!("{endpoint}/{}", surface_path(surface));
    }
    // Chat and native decisions share a resource and credential, but their API
    // prefixes differ. Allow either configured surface to select the other.
    let root = endpoint
        .strip_suffix("/providers/microsoft/v1")
        .or_else(|| endpoint.strip_suffix("/openai/v1"))
        .or_else(|| endpoint.strip_suffix("/providers/microsoft"))
        .or_else(|| endpoint.strip_suffix("/openai"))
        .or_else(|| endpoint.strip_suffix("/v1"))
        .unwrap_or(endpoint);
    match surface {
        ModelApiSurface::SystemOne => format!("{root}/providers/microsoft/v1/systemone"),
        _ => format!("{root}/openai/v1/{}", surface_path(surface)),
    }
}

fn surface_path(surface: ModelApiSurface) -> &'static str {
    match surface {
        ModelApiSurface::ChatCompletions => "chat/completions",
        ModelApiSurface::Responses => "responses",
        ModelApiSurface::SystemOne => "systemone",
    }
}

fn surface_route(surface: ModelApiSurface) -> &'static str {
    match surface {
        ModelApiSurface::ChatCompletions => "/chat/completions",
        ModelApiSurface::Responses => "/responses",
        ModelApiSurface::SystemOne => "/systemone",
    }
}

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub(crate) struct UsageRequestContext {
    pub(crate) app_id: Option<String>,
    pub(crate) user_id: String,
    pub(crate) technical_user_id: Option<String>,
    #[serde(default)]
    pub(crate) bot_id: Option<String>,
    #[serde(default)]
    pub(crate) conversation_id: Option<String>,
}

fn header_string(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get(name)
        .and_then(|header| header.to_str().ok())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(ToOwned::to_owned)
}

async fn authorize_hosted_workflow(
    executor: &ExecutorUser,
    run: Result<ExecutionRunRecord, ApiError>,
    current_permissions: impl std::future::Future<Output = Result<RolePermissions, ApiError>>,
) -> Result<(), ApiError> {
    let run = run?;
    if crate::execution::live_run::has_ended(&run)
        || run.id != executor.run_id
        || run.app_id != executor.app_id
        || run.technical_user_id != executor.technical_user_id
        || if run.regression_run_id.is_some() {
            // Replay JWTs omit the source event's authority deliberately.
            executor.event_id.is_some()
        } else {
            run.event_id != executor.event_id
        }
        || account_user_id(&executor.sub)
            .is_some_and(|subject| run.user_id.as_deref() != Some(subject))
    {
        return Err(ApiError::forbidden(
            "Hosted model authority does not match a live run",
        ));
    }
    let required = if run.event_id.is_some() || run.regression_run_id.is_some() {
        RolePermissions::ExecuteEvents
    } else {
        RolePermissions::ExecuteBoards
    };
    if !has_role_permission(&current_permissions.await?, required) {
        return Err(ApiError::forbidden(
            "This run no longer has permission to execute in its app",
        ));
    }
    Ok(())
}

async fn authorize_hosted_executor(
    state: &AppState,
    user: &AppUser,
    executor: &ExecutorUser,
) -> Result<(), ApiError> {
    let chained = executor
        .app_chain
        .as_ref()
        .is_some_and(|chain| !chain.is_empty());
    if let Some(bot) = executor.bot.as_ref().filter(|_| !chained) {
        // A bot tool job names its BotTurn, which need not have an ExecutionRun.
        // A bot's workflow still uses the workflow's record and current role.
        let run = crate::routes::execution::progress::get_state_store(state)
            .await?
            .get_run(&executor.run_id)
            .await
            .map_err(|_| ApiError::internal("Unable to verify the executor's run"))?;
        if run.is_none() {
            crate::bot_caller::ensure_token_live(&state.db, bot).await?;
            if !executor.app_id.is_empty() {
                let permission = user
                    .execution_app_permission(&executor.app_id, state, ExecutorUse::Read)
                    .await?;
                if !permission.has_permission(RolePermissions::ExecuteBoards)
                    && !permission.has_permission(RolePermissions::ExecuteEvents)
                {
                    return Err(ApiError::forbidden(
                        "This bot no longer has permission to execute in its app",
                    ));
                }
            }
            return Ok(());
        }
    }
    // A replay's inference remains allowed under its acknowledged side effects.
    // Recheck its live run and present authority just as for a primary run.
    authorize_hosted_workflow(executor, live_run(state, &executor.run_id).await, async {
        user.execution_app_permission(&executor.app_id, state, ExecutorUse::Read)
            .await
            .map(|permission| permission.permissions)
    })
    .await
}

pub(crate) async fn resolve_usage_context(
    state: &AppState,
    user: &AppUser,
    headers: &HeaderMap,
) -> Result<UsageRequestContext, ApiError> {
    if let AppUser::Executor(executor) = user {
        authorize_hosted_executor(state, user, executor).await?;
        let mut user_id = executor.sub.clone();
        let (bot_id, conversation_id) = match &executor.bot {
            Some(bot) => {
                let (owner, conversation_id) =
                    crate::bot_caller::usage_identity(&state.db, bot).await?;
                let chained = executor
                    .app_chain
                    .as_ref()
                    .is_some_and(|chain| !chain.is_empty());
                if chained {
                    user_id = owner;
                } else if owner != executor.sub {
                    return Err(ApiError::forbidden(
                        "Bot usage owner no longer matches this executor",
                    ));
                }
                (Some(bot.bot_id.clone()), conversation_id)
            }
            None => (None, None),
        };
        return Ok(UsageRequestContext {
            app_id: executor.usage_app_id(),
            user_id,
            technical_user_id: executor.technical_user_id.clone(),
            bot_id,
            conversation_id,
        });
    }

    if let AppUser::Bot(bot) = user {
        let (owner, conversation_id) = crate::bot_caller::usage_identity(&state.db, bot).await?;
        let app_id = header_string(headers, APP_ID_HEADER);
        if let Some(app_id) = app_id.as_deref() {
            user.execution_app_permission(app_id, state, ExecutorUse::Read)
                .await?;
        }
        return Ok(UsageRequestContext {
            app_id,
            user_id: owner,
            technical_user_id: None,
            bot_id: Some(bot.bot_id.clone()),
            conversation_id,
        });
    }

    if let AppUser::APIKey(api_key) = user {
        user.execution_app_permission(&api_key.app_id, state, ExecutorUse::Read)
            .await?;
        return Ok(UsageRequestContext {
            app_id: Some(api_key.app_id.clone()),
            user_id: user.effective_user_id()?,
            technical_user_id: Some(api_key.key_id.clone()),
            ..Default::default()
        });
    }

    let app_id = header_string(headers, APP_ID_HEADER);
    if let Some(app_id) = app_id.as_deref() {
        user.execution_app_permission(app_id, state, ExecutorUse::Read)
            .await?;
    }

    Ok(UsageRequestContext {
        app_id,
        user_id: user.effective_user_id()?,
        technical_user_id: None,
        ..Default::default()
    })
}

async fn fetch_provider(
    state: &AppState,
    model_field: &str,
) -> Result<(Bit, ModelProvider, HostedProvider), ApiError> {
    let bit_model = bit::Entity::find_by_id(model_field)
        .one(&state.db)
        .await?
        .ok_or_else(|| anyhow!("Bit not found"))?;
    let bit_model = Bit::from(bit_model);
    let provider = bit_model
        .try_to_provider()
        .ok_or_else(|| anyhow!("Bit is not a model provider"))?;

    let hosted_provider = HostedProvider::from_provider_name(&provider.provider_name).ok_or_else(
        || {
            ApiError::bad_request(format!(
                "Unsupported provider: {}. Supported: Premium, Internal, Hosted, hosted:openrouter, hosted:openai, hosted:anthropic, hosted:bedrock, hosted:azure, hosted:vertex",
                provider.provider_name
            ))
        },
    )?;

    Ok((bit_model, provider, hosted_provider))
}

pub(crate) async fn enforce_tier(
    payer_id: &str,
    state: &AppState,
    provider: &ModelProvider,
) -> Result<(), ApiError> {
    let (plan, user_tier) = crate::quota::payer_plan(state, payer_id).await?;
    let tier = required_model_tier(provider);
    if !user_tier.llm_tiers.iter().any(|t| t == tier) {
        tracing::warn!(
            "User tier {:?} does not allow access to model tier {}",
            user_tier,
            tier
        );
        return Err(ApiError::hosted_model_unavailable(payer_id, &plan, tier));
    }
    Ok(())
}

pub(crate) fn required_model_tier(provider: &ModelProvider) -> &str {
    provider
        .params
        .as_ref()
        .and_then(|params| params.get("tier"))
        .and_then(JsonValue::as_str)
        .unwrap_or("ENTERPRISE")
}

pub(crate) async fn current_instance_model_tier(
    transaction: &sea_orm::DatabaseTransaction,
    bit_id: &str,
    request_path: &str,
) -> Result<String, ApiError> {
    let row = transaction
        .query_one_raw(sea_orm::Statement::from_sql_and_values(
            sea_orm::DatabaseBackend::Postgres,
            "SELECT type::text AS type,parameters FROM \"Bit\" WHERE id=$1",
            [bit_id.into()],
        ))
        .await?
        .ok_or_else(|| ApiError::forbidden("The approved model is no longer available"))?;
    let bit_type = crate::entity::sea_orm_active_enums::BitType::try_from_value(
        &row.try_get::<String>("", "type")?,
    )?;
    let bit = Bit {
        id: bit_id.to_owned(),
        bit_type: bit_type.into(),
        parameters: row
            .try_get::<Option<JsonValue>>("", "parameters")?
            .unwrap_or_default(),
        ..Default::default()
    };
    instance_model_tier(&bit, request_path)
}

fn instance_model_tier(bit: &Bit, request_path: &str) -> Result<String, ApiError> {
    let audio_type = match request_path {
        "/instances/audio/transcriptions" => Some(BitTypes::Stt),
        "/instances/audio/speech" => Some(BitTypes::Tts),
        _ => None,
    };
    if let Some(expected) = audio_type {
        if bit.bit_type != expected {
            return Err(ApiError::forbidden(
                "The approved audio model does not support this endpoint",
            ));
        }
        let (provider, _) = crate::routes::audio::catalog_provider(bit)?;
        return Ok(required_model_tier(&provider).to_owned());
    }
    if request_path == "/instances/images/generations" {
        let provider = crate::routes::images::catalog_provider(bit)?;
        return Ok(required_model_tier(&provider).to_owned());
    }
    if request_path == "/instances/embeddings/embed" {
        crate::routes::embeddings::embed::embedding_provider_for_bit(bit)?;
        return Ok(String::new());
    }
    let expected_surface = match request_path {
        "/instances/chat/completions" => ModelApiSurface::ChatCompletions,
        "/instances/responses" => ModelApiSurface::Responses,
        "/instances/systemone" => ModelApiSurface::SystemOne,
        _ => return Err(ApiError::forbidden("Unsupported instance model endpoint")),
    };
    let provider = bit
        .try_to_provider()
        .ok_or_else(|| ApiError::forbidden("The approved Bit is no longer a model provider"))?;
    if HostedProvider::from_provider_name(&provider.provider_name).is_none()
        || bit_surface(bit, &provider)? != expected_surface
        || !supports_surface(
            &HostedProvider::from_provider_name(&provider.provider_name).unwrap(),
            expected_surface,
        )
    {
        return Err(ApiError::forbidden(
            "The approved model no longer supports this hosted endpoint",
        ));
    }
    Ok(required_model_tier(&provider).to_owned())
}

/// Drop repeated tool declarations, keeping the first of each name.
///
/// Chat Completions nests the name under `function`; the Responses API puts it
/// on the tool itself. Both shapes are accepted so the two routes share one
/// implementation.
pub(super) fn deduplicate_tools(body: &mut JsonValue) {
    if let Some(tools) = body.get_mut("tools").and_then(|t| t.as_array_mut()) {
        let mut seen_names = std::collections::HashSet::new();
        tools.retain(|tool| {
            let name = tool
                .get("function")
                .and_then(|f| f.get("name"))
                .or_else(|| tool.get("name"))
                .and_then(|n| n.as_str())
                .unwrap_or("");
            if name.is_empty() {
                true
            } else {
                seen_names.insert(name.to_string())
            }
        });
    }
}

// Accumulator for streaming usage/cost extraction
#[derive(Default, Debug)]
struct StreamingAccum {
    in_tok: Option<i64>,
    out_tok: Option<i64>,
    cost_micro: Option<i64>,
    provider_request_id: Option<String>,
    raw_usage: Option<JsonValue>,
    model: Option<String>,
    completed: bool,
    /// Generated text, reasoning and tool arguments streamed so far, in UTF-8 bytes.
    streamed_bytes: usize,
    /// Whether images or audio were streamed; their tokens cannot be told from their bytes.
    streamed_media: bool,
}

type SharedAccum = std::sync::Arc<std::sync::Mutex<StreamingAccum>>;

/// Bytes of generated output in one stream event: Chat Completions deltas, or any Responses
/// `*.delta` event (text, reasoning, refusal and function arguments).
fn streamed_text_bytes(event: &JsonValue) -> usize {
    let text = |value: Option<&JsonValue>| value.and_then(JsonValue::as_str).map_or(0, str::len);
    if event
        .get("type")
        .and_then(JsonValue::as_str)
        .is_some_and(|kind| kind.ends_with(".delta"))
    {
        return text(event.get("delta"));
    }
    let Some(choices) = event.get("choices").and_then(JsonValue::as_array) else {
        return 0;
    };
    choices
        .iter()
        .filter_map(|choice| choice.get("delta"))
        .map(|delta| {
            ["content", "reasoning", "reasoning_content", "refusal"]
                .into_iter()
                .map(|field| text(delta.get(field)))
                .sum::<usize>()
                + delta
                    .get("tool_calls")
                    .and_then(JsonValue::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(|call| call.get("function"))
                    .map(|function| text(function.get("name")) + text(function.get("arguments")))
                    .sum::<usize>()
        })
        .sum()
}

/// Whether a Chat Completions stream event carries drawn images or spoken audio.
fn streams_media(event: &JsonValue) -> bool {
    event
        .get("choices")
        .and_then(JsonValue::as_array)
        .into_iter()
        .flatten()
        .filter_map(|choice| choice.get("delta"))
        .any(|delta| {
            delta
                .get("images")
                .and_then(JsonValue::as_array)
                .is_some_and(|images| !images.is_empty())
                || delta
                    .pointer("/audio/data")
                    .and_then(JsonValue::as_str)
                    .is_some_and(|data| !data.is_empty())
        })
}

fn streamed_tokens(bytes: usize) -> i64 {
    if bytes == 0 {
        return 0;
    }
    i64::try_from(bytes / 4).unwrap_or(i64::MAX).max(1)
}

#[derive(Clone, Debug, Default)]
pub(super) struct ProviderUsageSnapshot {
    pub(super) in_tok: Option<i64>,
    pub(super) out_tok: Option<i64>,
    pub(super) cost_micro: Option<i64>,
    pub(super) provider_request_id: Option<String>,
    pub(super) raw_usage: Option<JsonValue>,
    /// The model that answered, which a router names in every response.
    pub(super) model: Option<String>,
}

/// Locate the object carrying `usage`.
///
/// Chat Completions reports usage on the payload root. Responses reports it on
/// the `response` object, both in the final JSON body and on the streamed
/// `response.completed` event.
fn usage_container(v: &JsonValue) -> Option<&JsonValue> {
    if v.get("usage").is_some() {
        return Some(v);
    }
    v.get("response").filter(|r| r.get("usage").is_some())
}

pub(super) fn extract_usage_and_cost_from_json(v: &JsonValue) -> Option<ProviderUsageSnapshot> {
    let container = usage_container(v).unwrap_or_else(|| v.get("response").unwrap_or(v));
    let empty_usage = JsonValue::Null;
    let usage = container.get("usage").unwrap_or(&empty_usage);
    let in_tok = usage
        .get("prompt_tokens")
        .or_else(|| usage.get("input_tokens"))
        .and_then(|v| v.as_i64());
    let out_tok = usage
        .get("completion_tokens")
        .or_else(|| usage.get("output_tokens"))
        .and_then(|v| v.as_i64());
    let cost_micro = usage
        .get("cost_micro_dollars")
        .or_else(|| usage.get("cost_micros"))
        .and_then(|c| c.as_i64())
        .or_else(|| {
            usage
                .get("cost")
                .or_else(|| usage.get("total_cost"))
                .and_then(|c| c.as_f64())
                .filter(|f| f.is_finite() && *f >= 0.0)
                .map(|f| (f * 1_000_000.0).ceil().min(i64::MAX as f64) as i64)
        });
    let provider_request_id = container
        .get("id")
        .or_else(|| container.get("request_id"))
        .and_then(|id| id.as_str())
        .map(ToOwned::to_owned);
    let model = container
        .get("model")
        .and_then(JsonValue::as_str)
        .filter(|model| !model.trim().is_empty())
        .map(ToOwned::to_owned);
    if in_tok.is_some()
        || out_tok.is_some()
        || cost_micro.is_some()
        || provider_request_id.is_some()
    {
        Some(ProviderUsageSnapshot {
            in_tok,
            out_tok,
            cost_micro,
            provider_request_id,
            raw_usage: (!usage.is_null()).then(|| usage.clone()),
            model,
        })
    } else {
        None
    }
}

/// The prompt tokens of a request body, estimated from its text.
pub(super) fn estimate_prompt_tokens(body: &JsonValue) -> i64 {
    match body {
        JsonValue::String(text) => crate::usage_accounting::estimate_text_tokens(text),
        JsonValue::Array(items) => items.iter().map(estimate_prompt_tokens).sum(),
        JsonValue::Object(map) => map.values().map(estimate_prompt_tokens).sum(),
        _ => 0,
    }
}

#[cfg(test)]
pub(super) fn estimate_payload_tokens(body: &JsonValue) -> i64 {
    let prompt_tokens = estimate_prompt_tokens(body);
    let max_output_tokens = body
        .get("max_tokens")
        .or_else(|| body.get("max_completion_tokens"))
        .or_else(|| body.get("max_output_tokens"))
        .and_then(|value| value.as_i64())
        .unwrap_or(1024);
    (prompt_tokens + max_output_tokens).max(1)
}

fn update_accum_from_snapshot(
    accum: &std::sync::Arc<std::sync::Mutex<StreamingAccum>>,
    snapshot: ProviderUsageSnapshot,
) {
    let mut a = accum.lock().unwrap();
    a.in_tok = snapshot.in_tok.or(a.in_tok);
    a.out_tok = snapshot.out_tok.or(a.out_tok);
    a.cost_micro = snapshot.cost_micro.or(a.cost_micro);
    a.provider_request_id = snapshot
        .provider_request_id
        .or(a.provider_request_id.take());
    a.raw_usage = snapshot.raw_usage.or(a.raw_usage.take());
    a.model = snapshot.model.or(a.model.take());
}

fn process_sse_line(accum: &std::sync::Arc<std::sync::Mutex<StreamingAccum>>, line: &str) {
    let line = line.trim();
    let Some(data) = line.strip_prefix("data:").map(str::trim_start) else {
        return;
    };
    if data == "[DONE]" {
        accum.lock().unwrap().completed = true;
        return;
    }
    let Ok(json) = serde_json::from_str::<JsonValue>(data) else {
        return;
    };
    {
        let mut accum = accum.lock().unwrap();
        accum.streamed_bytes += streamed_text_bytes(&json);
        accum.streamed_media |= streams_media(&json);
    }
    if let Some(snapshot) = extract_usage_and_cost_from_json(&json) {
        if json.get("type").and_then(JsonValue::as_str) == Some("response.completed") {
            accum.lock().unwrap().completed = true;
        }
        update_accum_from_snapshot(accum, snapshot);
    }
}

/// Side-channel usage parser. `buffer` persists across stream chunks so a
/// `data:` line split across two network reads is reassembled before parsing;
/// only lines terminated by `\n` are parsed until `flush` drains the tail at
/// end-of-stream. Never touches the client-visible forwarded bytes.
fn parse_sse_bytes(
    accum: &std::sync::Arc<std::sync::Mutex<StreamingAccum>>,
    buffer: &mut Vec<u8>,
    chunk: &[u8],
    flush: bool,
) {
    buffer.extend_from_slice(chunk);
    while let Some(pos) = buffer.iter().position(|&b| b == b'\n') {
        let line: Vec<u8> = buffer.drain(..=pos).collect();
        if let Ok(text) = std::str::from_utf8(&line) {
            process_sse_line(accum, text);
        }
    }
    if flush && !buffer.is_empty() {
        if let Ok(text) = std::str::from_utf8(buffer) {
            process_sse_line(accum, text);
        }
        buffer.clear();
    }
}

/// Runs after each upstream chunk is parsed and before it is forwarded.
trait ChunkObserver: Send {
    fn observe(&mut self, accum: &SharedAccum) -> impl std::future::Future<Output = ()> + Send;
}

/// Persists the provider's request ID as soon as the stream names it, so an interrupted
/// response can still be reconciled with the provider.
struct ProviderIdRecorder<'a> {
    state: &'a AppState,
    invocation_id: Option<&'a str>,
    saved: Option<String>,
}

impl ChunkObserver for ProviderIdRecorder<'_> {
    async fn observe(&mut self, accum: &SharedAccum) {
        let id = accum.lock().unwrap().provider_request_id.clone();
        if id != self.saved
            && let Some(id) = id
        {
            match record_provider_request_id(self.state, self.invocation_id, &id).await {
                Ok(()) => self.saved = Some(id),
                Err(error) => {
                    tracing::warn!(%error, "Unable to persist hosted provider request ID")
                }
            }
        }
    }
}

/// The tariff this invocation was reserved under, as recorded when it started.
async fn invocation_rate(
    state: &AppState,
    invocation_id: Option<&str>,
) -> Option<HostedRateSnapshot> {
    let row = crate::entity::usage_invocation::Entity::find_by_id(invocation_id?)
        .one(&state.db)
        .await
        .ok()??;
    serde_json::from_value(row.raw_usage?.get("accounting")?.clone()).ok()
}

fn resolved_provider_cost(
    rate: Option<&HostedRateSnapshot>,
    input: Option<i64>,
    output: Option<i64>,
    reported_cost: Option<i64>,
    answering_model: Option<&str>,
    provider_usage: Option<&JsonValue>,
) -> Option<i64> {
    if let Some(cost) = reported_cost.filter(|cost| *cost >= 0) {
        return Some(cost);
    }
    let (Some(input), Some(output), Some(rate)) = (input, output, rate) else {
        return None;
    };
    if !rate.routed_models.is_empty()
        && answering_model.is_none_or(|model| rate.routed_tariff(model).is_none())
    {
        tracing::warn!(
            answering_model,
            "Router reply came from a model without a tariff; charging its dearest routed model"
        );
    }
    let media = provider_usage
        .map(MediaTokens::from_usage)
        .unwrap_or_default();
    rate.known_provider_cost_with_media(answering_model, input, output, media)
}

fn usage_tokens(usage: &JsonValue, names: [&str; 2]) -> Option<i64> {
    names
        .into_iter()
        .find_map(|name| usage.get(name).and_then(JsonValue::as_i64))
}

/// Adds the charged cost, in USD, to a reply's `usage` when the provider states none, so the
/// caller's usage receipt shows it. OpenRouter states its own price; Azure and others do not.
fn state_charged_cost(reply: &mut JsonValue, cost_micro: i64) -> bool {
    let Some(usage) = reply.get_mut("usage").and_then(JsonValue::as_object_mut) else {
        return false;
    };
    if ["cost", "cost_micro_dollars", "cost_micros"]
        .iter()
        .any(|key| usage.get(*key).is_some_and(|value| !value.is_null()))
    {
        return false;
    }
    usage.insert(
        "cost".into(),
        serde_json::json!(cost_micro as f64 / 1_000_000.0),
    );
    true
}

/// The final usage frame of a chat completion stream, priced at the invocation's tariff.
/// Earlier frames, frames that already state a price and non-JSON lines return `None`.
fn priced_usage_frame(line: &[u8], rate: &HostedRateSnapshot) -> Option<Vec<u8>> {
    let text = std::str::from_utf8(line).ok()?;
    let body = text.trim_end_matches(['\r', '\n']);
    let data = body.strip_prefix("data:")?.trim_start();
    if data == "[DONE]" {
        return None;
    }
    let mut frame: JsonValue = serde_json::from_str(data).ok()?;
    let finished = frame
        .get("choices")
        .and_then(JsonValue::as_array)
        .is_none_or(|choices| {
            choices.is_empty()
                || choices
                    .iter()
                    .any(|choice| choice.get("finish_reason").is_some_and(|r| !r.is_null()))
        });
    let usage = frame.get("usage").filter(|usage| usage.is_object())?;
    let input = usage_tokens(usage, ["prompt_tokens", "input_tokens"])?;
    let output = usage_tokens(usage, ["completion_tokens", "output_tokens"])?;
    if !finished {
        return None;
    }
    let model = frame.get("model").and_then(JsonValue::as_str);
    let media = MediaTokens::from_usage(usage);
    let cost = rate.known_provider_cost_with_media(model, input, output, media)?;
    if !state_charged_cost(&mut frame, cost) {
        return None;
    }
    let ending = &text[body.len()..];
    Some(format!("data: {}{ending}", serde_json::to_string(&frame).ok()?).into_bytes())
}

fn with_stated_cost(body: Bytes, cost_micro: i64) -> Bytes {
    let Ok(mut reply) = serde_json::from_slice::<JsonValue>(&body) else {
        return body;
    };
    if !state_charged_cost(&mut reply, cost_micro) {
        return body;
    }
    serde_json::to_vec(&reply).map(Bytes::from).unwrap_or(body)
}

/// Forwards a reply stream with the charged cost stated in its final usage frame. Without a
/// tariff the bytes pass unchanged; with one, whole lines are forwarded until that frame.
struct CostStatement {
    rate: Option<HostedRateSnapshot>,
    pending: Vec<u8>,
    stated: bool,
}

impl CostStatement {
    fn new(rate: Option<HostedRateSnapshot>) -> Self {
        Self {
            rate: rate.filter(|rate| rate.provider_pricing_available),
            pending: Vec::new(),
            stated: false,
        }
    }

    fn forward(&mut self, chunk: Bytes) -> Option<Bytes> {
        let Some(rate) = self.rate.as_ref().filter(|_| !self.stated) else {
            return Some(self.release(chunk));
        };
        self.pending.extend_from_slice(&chunk);
        let end = self.pending.iter().rposition(|byte| *byte == b'\n')?;
        let rest = self.pending.split_off(end + 1);
        let complete = std::mem::replace(&mut self.pending, rest);
        let mut out = Vec::with_capacity(complete.len() + 32);
        for line in complete.split_inclusive(|byte| *byte == b'\n') {
            match (!self.stated)
                .then(|| priced_usage_frame(line, rate))
                .flatten()
            {
                Some(priced) => {
                    out.extend_from_slice(&priced);
                    self.stated = true;
                }
                None => out.extend_from_slice(line),
            }
        }
        Some(Bytes::from(out))
    }

    fn release(&mut self, chunk: Bytes) -> Bytes {
        if self.pending.is_empty() {
            return chunk;
        }
        let mut out = std::mem::take(&mut self.pending);
        out.extend_from_slice(&chunk);
        Bytes::from(out)
    }

    fn finish(&mut self) -> Option<Bytes> {
        (!self.pending.is_empty()).then(|| Bytes::from(std::mem::take(&mut self.pending)))
    }
}

#[derive(Debug, PartialEq)]
struct StreamCharge {
    input: i64,
    output: i64,
    cost_micro: i64,
    raw_usage: Option<JsonValue>,
}

/// What a stream is settled on; `None` keeps the reservation for reconciliation.
///
/// `abandoned_prompt` is the request's prompt estimate when the caller left before the
/// stream completed. Such a stream is charged the provider's figures where it reported them,
/// else that estimate for input and the text streamed so far for output. One that streamed
/// images or audio without reporting its output keeps the reservation instead.
fn stream_charge(
    accum: &StreamingAccum,
    rate: Option<&HostedRateSnapshot>,
    abandoned_prompt: Option<i64>,
) -> Option<StreamCharge> {
    let (input, output, raw_usage) = match (accum.completed, abandoned_prompt) {
        (true, _) => (accum.in_tok, accum.out_tok, accum.raw_usage.clone()),
        (false, Some(_)) if accum.out_tok.is_none() && accum.streamed_media => return None,
        (false, Some(prompt)) => (
            Some(accum.in_tok.unwrap_or(prompt)),
            Some(
                accum
                    .out_tok
                    .unwrap_or_else(|| streamed_tokens(accum.streamed_bytes)),
            ),
            Some(serde_json::json!({
                "clientDisconnected": true,
                "inputTokensEstimated": accum.in_tok.is_none(),
                "outputTokensEstimated": accum.out_tok.is_none(),
                "streamedOutputBytes": accum.streamed_bytes,
                "providerUsage": accum.raw_usage,
            })),
        ),
        (false, None) => return None,
    };
    let cost_micro = resolved_provider_cost(
        rate,
        input,
        output,
        accum.cost_micro,
        accum.model.as_deref(),
        accum.raw_usage.as_ref(),
    )?;
    Some(StreamCharge {
        input: input.unwrap_or(0),
        output: output.unwrap_or(0),
        cost_micro,
        raw_usage,
    })
}

async fn finalize_llm_usage(
    state: &AppState,
    user_sub: &str,
    model_id: &str,
    usage_context: &UsageRequestContext,
    provider: &str,
    endpoint: &str,
    invocation_id: Option<&str>,
    rate: Option<&HostedRateSnapshot>,
    accum: &SharedAccum,
    latency_ms: f64,
    abandoned_prompt: Option<i64>,
) {
    let (charge, provider_request_id) = {
        let a = accum.lock().unwrap();
        (
            stream_charge(&a, rate, abandoned_prompt),
            a.provider_request_id.clone(),
        )
    };
    let Some(charge) = charge else {
        if let Err(e) = settle_hosted_usage_invocation(
            state,
            invocation_id,
            UsageInvocationSettlement {
                status: crate::usage_accounting::STATUS_UNKNOWN_USAGE,
                latency_ms: Some(latency_ms),
                error: abandoned_prompt.map(|_| {
                    "Client disconnected before the provider reported a priced usage".to_owned()
                }),
                ..Default::default()
            },
        )
        .await
        {
            tracing::warn!(error=%e, "Failed to settle unknown LLM usage");
        }
        return;
    };

    if let Err(e) = track_llm_usage(
        state,
        user_sub,
        model_id,
        charge.input,
        charge.output,
        charge.cost_micro,
        latency_ms,
        usage_context.app_id.as_deref(),
        usage_context.technical_user_id.as_deref(),
        Some(provider),
        Some(endpoint),
        invocation_id,
        provider_request_id.as_deref(),
        charge.raw_usage,
        crate::usage_accounting::STATUS_COMPLETED,
    )
    .await
    {
        tracing::warn!(error=%e, "Failed to track LLM usage");
    }
}

#[derive(Debug, PartialEq, Eq)]
enum StreamEnd {
    Finished,
    Failed,
    /// The caller hung up, or the worker was told its reader left.
    Abandoned,
}

/// What ended a provider stream early, as its caller is told.
trait UpstreamFailure: std::fmt::Display {
    /// The request's own time limit ran out, so asking again would end the same way.
    fn out_of_time(&self) -> bool;
}

impl UpstreamFailure for flow_like_types::reqwest::Error {
    fn out_of_time(&self) -> bool {
        self.is_timeout()
    }
}

impl UpstreamFailure for std::io::Error {
    fn out_of_time(&self) -> bool {
        self.kind() == std::io::ErrorKind::TimedOut
    }
}

/// The in-band error that ends a relayed stream. Its `type` tells the caller whether asking
/// again can help: `upstream_stream_error` for a broken provider stream, `upstream_time_limit`
/// for a reply still streaming when the request ran out of time.
fn upstream_failure_frame(error: &impl UpstreamFailure) -> Bytes {
    let (message, kind) = if error.out_of_time() {
        (
            "The model was still answering when this request reached its time limit".to_owned(),
            "upstream_time_limit",
        )
    } else {
        (
            format!("Upstream stream failed mid-response: {error}"),
            "upstream_stream_error",
        )
    };
    Bytes::from(format!(
        "data: {}\n\n",
        flow_like_types::json::json!({ "error": { "message": message, "type": kind } })
    ))
}

/// Forwards upstream chunks until the provider finishes, fails or the caller leaves. Returning
/// drops `upstream`, which aborts the provider request if it is still generating.
async fn pump_stream<S, E>(
    upstream: S,
    tx: &flow_like_types::tokio::sync::mpsc::Sender<Result<Bytes, Infallible>>,
    accum: &SharedAccum,
    statement: &mut CostStatement,
    cancel: Option<&flow_like_types::tokio::sync::Notify>,
    observer: &mut impl ChunkObserver,
) -> StreamEnd
where
    S: futures_util::Stream<Item = Result<Bytes, E>> + Send,
    E: UpstreamFailure,
{
    let mut upstream = std::pin::pin!(upstream);
    let mut sse_buf: Vec<u8> = Vec::new();
    let cancelled = || async {
        match cancel {
            Some(cancel) => cancel.notified().await,
            None => std::future::pending().await,
        }
    };
    let end = loop {
        let chunk = flow_like_types::tokio::select! {
            biased;
            () = tx.closed() => break StreamEnd::Abandoned,
            () = cancelled() => break StreamEnd::Abandoned,
            chunk = upstream.next() => chunk,
        };
        match chunk {
            None => break StreamEnd::Finished,
            Some(Ok(chunk)) => {
                parse_sse_bytes(accum, &mut sse_buf, &chunk, false);
                observer.observe(accum).await;
                if let Some(forwarded) = statement.forward(chunk)
                    && tx.send(Ok(forwarded)).await.is_err()
                {
                    break StreamEnd::Abandoned;
                }
            }
            Some(Err(error)) => {
                // Ending the body silently here would make a truncated answer
                // indistinguishable from a completed one — emit an in-band error frame
                // the client can classify.
                tracing::error!(error=%error, "Error reading upstream stream");
                if let Some(held) = statement.finish() {
                    let _ = tx.send(Ok(held)).await;
                }
                let _ = tx.send(Ok(upstream_failure_frame(&error))).await;
                break StreamEnd::Failed;
            }
        }
    };
    if end == StreamEnd::Finished
        && let Some(held) = statement.finish()
    {
        let _ = tx.send(Ok(held)).await;
    }
    parse_sse_bytes(accum, &mut sse_buf, &[], true);
    end
}

fn upstream_error_response(
    status: StatusCode,
    headers: &HeaderMap,
    body: Bytes,
    latency_ms: f64,
) -> (AxumResponse, UsageInvocationSettlement) {
    let error = format!(
        "Upstream error {status}: {}",
        String::from_utf8_lossy(&body)
    );
    tracing::warn!(%status, body = %String::from_utf8_lossy(&body), "LLM invoke upstream error");
    let usage = extract_usage_from_body(&body);
    let settlement = UsageInvocationSettlement {
        // A rejected request incurred no inference usage. Timeouts and server
        // failures can follow dispatch, so retain their reservation for reconciliation.
        status: if matches!(
            status,
            StatusCode::BAD_REQUEST
                | StatusCode::UNAUTHORIZED
                | StatusCode::PAYMENT_REQUIRED
                | StatusCode::FORBIDDEN
                | StatusCode::NOT_FOUND
                | StatusCode::PAYLOAD_TOO_LARGE
                | StatusCode::UNSUPPORTED_MEDIA_TYPE
                | StatusCode::UNPROCESSABLE_ENTITY
                | StatusCode::TOO_MANY_REQUESTS
        ) && usage.is_none()
        {
            crate::usage_accounting::STATUS_FAILED
        } else {
            crate::usage_accounting::STATUS_UNKNOWN_USAGE
        },
        input_tokens: usage.as_ref().and_then(|usage| usage.in_tok).unwrap_or(0),
        output_tokens: usage.as_ref().and_then(|usage| usage.out_tok).unwrap_or(0),
        cost_micro_dollars: usage
            .as_ref()
            .and_then(|usage| usage.cost_micro)
            .unwrap_or(0),
        provider_request_id: usage
            .as_ref()
            .and_then(|usage| usage.provider_request_id.clone()),
        raw_usage: usage.and_then(|usage| usage.raw_usage),
        error: Some(error),
        latency_ms: Some(latency_ms),
        ..Default::default()
    };
    let mut response = AxumResponse::builder().status(status).header(
        axum::http::header::CONTENT_TYPE,
        headers
            .get(axum::http::header::CONTENT_TYPE)
            .cloned()
            .unwrap_or_else(|| HeaderValue::from_static("application/json")),
    );
    if let Some(retry_after) = headers.get(axum::http::header::RETRY_AFTER) {
        response = response.header(axum::http::header::RETRY_AFTER, retry_after);
    }
    (response.body(Body::from(body)).unwrap(), settlement)
}

pub(super) async fn handle_streaming(
    request_builder: flow_like_types::reqwest::RequestBuilder,
    state: AppState,
    user_sub: String,
    model_id: String,
    usage_context: UsageRequestContext,
    provider: String,
    endpoint: String,
    invocation_id: Option<String>,
    prompt_tokens: i64,
    cancel: Option<std::sync::Arc<flow_like_types::tokio::sync::Notify>>,
) -> Result<AxumResponse, ApiError> {
    let started_at = std::time::Instant::now();
    let resp = match request_builder.send().await {
        Ok(resp) => resp,
        Err(e) => {
            tracing::error!(error=%e, "Upstream streaming request failed");
            let _ = settle_hosted_usage_invocation(
                &state,
                invocation_id.as_deref(),
                UsageInvocationSettlement {
                    status: crate::usage_accounting::STATUS_UNKNOWN_USAGE,
                    error: Some(e.to_string()),
                    latency_ms: Some(started_at.elapsed().as_secs_f64() * 1000.0),
                    ..Default::default()
                },
            )
            .await;
            return Err(ApiError::internal_error(anyhow!(
                "Upstream request failed: {e}"
            )));
        }
    };
    if !resp.status().is_success() {
        let status = resp.status();
        let headers = resp.headers().clone();
        let body = match resp.bytes().await {
            Ok(body) => body,
            Err(error) => {
                let _ = settle_hosted_usage_invocation(
                    &state,
                    invocation_id.as_deref(),
                    UsageInvocationSettlement {
                        status: crate::usage_accounting::STATUS_UNKNOWN_USAGE,
                        error: Some(error.to_string()),
                        latency_ms: Some(started_at.elapsed().as_secs_f64() * 1000.0),
                        ..Default::default()
                    },
                )
                .await;
                return Err(ApiError::internal_error(anyhow!(
                    "Failed to read upstream error body: {error}"
                )));
            }
        };
        let (response, settlement) = upstream_error_response(
            status,
            &headers,
            body,
            started_at.elapsed().as_secs_f64() * 1000.0,
        );
        let _ = settle_hosted_usage_invocation(&state, invocation_id.as_deref(), settlement).await;
        // The worker must retain a completed HTTP rejection as a response.
        // Returning Err here would replace its status and body with a generic 502.
        return Ok(response);
    }

    let mut builder = AxumResponse::builder().status(resp.status());
    if let Some(ct) = resp.headers().get(axum::http::header::CONTENT_TYPE) {
        builder = builder.header(axum::http::header::CONTENT_TYPE, ct);
    } else {
        builder = builder.header(axum::http::header::CONTENT_TYPE, "text/event-stream");
    }

    let accum = SharedAccum::default();
    let rate = invocation_rate(&state, invocation_id.as_deref()).await;
    let prompt_tokens = rate
        .as_ref()
        .map_or(prompt_tokens, |rate| prompt_tokens.min(rate.context_tokens));
    let mut statement = CostStatement::new(rate.clone());
    let (tx, mut rx) = flow_like_types::tokio::sync::mpsc::channel::<Result<Bytes, Infallible>>(16);

    // The task holds `tx` until settlement finishes, so a worker that reads the body to its end
    // never returns before the usage is recorded.
    flow_like_types::tokio::spawn(async move {
        let mut recorder = ProviderIdRecorder {
            state: &state,
            invocation_id: invocation_id.as_deref(),
            saved: None,
        };
        let end = pump_stream(
            resp.bytes_stream(),
            &tx,
            &accum,
            &mut statement,
            cancel.as_deref(),
            &mut recorder,
        )
        .await;
        if end == StreamEnd::Abandoned {
            tracing::info!(
                invocation_id = ?invocation_id,
                model = %model_id,
                "Hosted stream abandoned by its caller; provider request aborted"
            );
        }
        finalize_llm_usage(
            &state,
            &user_sub,
            &model_id,
            &usage_context,
            &provider,
            &endpoint,
            invocation_id.as_deref(),
            rate.as_ref(),
            &accum,
            started_at.elapsed().as_secs_f64() * 1000.0,
            (end == StreamEnd::Abandoned).then_some(prompt_tokens),
        )
        .await;
        drop(tx);
    });

    let body_stream = async_stream::stream! {
        while let Some(item) = rx.recv().await {
            yield item;
        }
    };
    Ok(builder.body(passthrough_byte_stream(body_stream)).unwrap())
}

pub(super) async fn handle_non_streaming(
    request_builder: flow_like_types::reqwest::RequestBuilder,
    upstream_model_id: &str,
    state: &AppState,
    user_sub: &str,
    usage_context: &UsageRequestContext,
    provider: &str,
    endpoint: &str,
    invocation_id: Option<&str>,
    systemone_payload: Option<&JsonValue>,
) -> Result<AxumResponse, ApiError> {
    let start = std::time::Instant::now();
    let resp = match request_builder.send().await {
        Ok(resp) => resp,
        Err(e) => {
            tracing::error!(error=%e, "Upstream request failed");
            let _ = settle_hosted_usage_invocation(
                state,
                invocation_id,
                UsageInvocationSettlement {
                    status: crate::usage_accounting::STATUS_UNKNOWN_USAGE,
                    error: Some(e.to_string()),
                    latency_ms: Some(start.elapsed().as_secs_f64() * 1000.0),
                    ..Default::default()
                },
            )
            .await;
            return Err(ApiError::internal_error(anyhow!(
                "Upstream request failed: {e}"
            )));
        }
    };
    let status = resp.status();
    let headers = resp.headers().clone();
    let body_result: Result<Bytes, ApiError> = async {
        if let Some(systemone_payload) = systemone_payload {
            let mut response = resp;
            let mut bytes = Vec::new();
            while let Some(chunk) = response
                .chunk()
                .await
                .map_err(|_| ApiError::internal("Unable to read System One response"))?
            {
                if bytes.len().saturating_add(chunk.len()) > 16 * 1024 * 1024 {
                    return Err(ApiError::internal("System One response exceeds 16 MiB"));
                }
                bytes.extend_from_slice(&chunk);
            }
            let bytes = Bytes::from(bytes);
            if status.is_success() {
                return super::systemone::normalize_response(&bytes, systemone_payload, provider);
            }
            Ok(bytes)
        } else {
            resp.bytes()
                .await
                .map_err(|e| ApiError::internal_error(anyhow!("Failed to read upstream body: {e}")))
        }
    }
    .await;
    let latency_ms = start.elapsed().as_secs_f64() * 1000.0;
    let body_bytes = match body_result {
        Ok(bytes) => bytes,
        Err(error) => {
            let _ = settle_hosted_usage_invocation(
                state,
                invocation_id,
                UsageInvocationSettlement {
                    status: crate::usage_accounting::STATUS_UNKNOWN_USAGE,
                    error: Some(error.to_string()),
                    latency_ms: Some(latency_ms),
                    ..Default::default()
                },
            )
            .await;
            return Err(error);
        }
    };
    if !status.is_success() {
        let (response, settlement) =
            upstream_error_response(status, &headers, body_bytes, latency_ms);
        let _ = settle_hosted_usage_invocation(state, invocation_id, settlement).await;
        return Ok(response);
    }
    tracing::info!(model = %upstream_model_id, bytes = body_bytes.len(), latency_ms = latency_ms, "LLM invoke success (non-stream)");
    let usage = extract_usage_from_body(&body_bytes);
    let rate = match &usage {
        Some(_) => invocation_rate(state, invocation_id).await,
        None => None,
    };
    let cost = usage.as_ref().and_then(|usage| {
        resolved_provider_cost(
            rate.as_ref(),
            usage.in_tok,
            usage.out_tok,
            usage.cost_micro,
            usage.model.as_deref(),
            usage.raw_usage.as_ref(),
        )
    });
    let body_bytes = match (&usage, cost) {
        (Some(usage), Some(cost)) if usage.cost_micro.is_none() => {
            with_stated_cost(body_bytes, cost)
        }
        _ => body_bytes,
    };
    if let (Some(usage), Some(cost)) = (usage, cost) {
        if let Err(e) = track_llm_usage(
            state,
            user_sub,
            upstream_model_id,
            usage.in_tok.unwrap_or(0),
            usage.out_tok.unwrap_or(0),
            cost,
            latency_ms,
            usage_context.app_id.as_deref(),
            usage_context.technical_user_id.as_deref(),
            Some(provider),
            Some(endpoint),
            invocation_id,
            usage.provider_request_id.as_deref(),
            usage.raw_usage,
            crate::usage_accounting::STATUS_COMPLETED,
        )
        .await
        {
            tracing::warn!(error=%e, "Failed to track LLM usage");
        }
    } else if let Err(e) = settle_hosted_usage_invocation(
        state,
        invocation_id,
        UsageInvocationSettlement {
            status: crate::usage_accounting::STATUS_UNKNOWN_USAGE,
            latency_ms: Some(latency_ms),
            ..Default::default()
        },
    )
    .await
    {
        tracing::warn!(error=%e, "Failed to settle unknown LLM usage");
    }
    let content_type = headers
        .get(axum::http::header::CONTENT_TYPE)
        .cloned()
        .unwrap_or_else(|| HeaderValue::from_static("application/json"));
    let response = AxumResponse::builder()
        .status(status)
        .header(axum::http::header::CONTENT_TYPE, content_type)
        .body(Body::from(body_bytes))
        .unwrap();
    Ok(response)
}

/// Rewrite a caller payload into the upstream request body.
///
/// Returns the body to forward and whether the caller asked for a stream.
pub(super) type PrepareUpstreamBody =
    fn(&JsonValue, &str, Option<&str>, &HostedProvider) -> (JsonValue, bool);

/// Resolve the Bit, authorize the caller, and relay the request upstream.
///
/// `surface` is the route's own surface. A Bit that declares a different one is
/// rejected. Each route preserves its own API contract.
pub(super) async fn relay_request(
    state: AppState,
    user: AppUser,
    headers: HeaderMap,
    payload: JsonValue,
    surface: ModelApiSurface,
    prepare_upstream_body: PrepareUpstreamBody,
) -> Result<AxumResponse, ApiError> {
    relay_authorized_request(
        state,
        RelayCaller::Human(user),
        headers,
        payload,
        surface,
        prepare_upstream_body,
    )
    .await
}

pub(super) async fn relay_instance_request(
    state: AppState,
    headers: HeaderMap,
    mut payload: JsonValue,
    surface: ModelApiSurface,
    path: &str,
    prepare_upstream_body: PrepareUpstreamBody,
) -> Result<AxumResponse, ApiError> {
    let model = payload
        .get("model")
        .and_then(JsonValue::as_str)
        .ok_or_else(|| ApiError::bad_request("Missing 'model' field"))?;
    let usage =
        crate::instances::authenticate_model_request(&state, &headers, "POST", path, model).await?;
    // Provider attribution must not be supplied by the workload itself.
    if let Some(object) = payload.as_object_mut() {
        object.remove("user");
    }
    relay_authorized_request(
        state,
        RelayCaller::Instance(usage),
        headers,
        payload,
        surface,
        prepare_upstream_body,
    )
    .await
}

enum RelayCaller {
    Human(AppUser),
    Instance(crate::instances::VerifiedInstanceUsage),
}

async fn relay_authorized_request(
    state: AppState,
    caller: RelayCaller,
    headers: HeaderMap,
    payload: JsonValue,
    surface: ModelApiSurface,
    prepare_upstream_body: PrepareUpstreamBody,
) -> Result<AxumResponse, ApiError> {
    let model_field = payload
        .get("model")
        .and_then(|v| v.as_str())
        .ok_or_else(|| ApiError::bad_request("Missing 'model' field"))?;
    let (bit, provider, hosted_provider) = fetch_provider(&state, model_field).await?;

    let bit_surface = bit_surface(&bit, &provider)?;
    if bit_surface != surface {
        return Err(ApiError::bad_request(format!(
            "Model {model_field} speaks the {} API; call {} instead.",
            bit_surface.as_str(),
            surface_route(bit_surface)
        )));
    }

    if !supports_surface(&hosted_provider, surface) {
        return Err(ApiError::bad_request(
            "This hosted provider does not support the requested API",
        ));
    }

    let (usage_context, tracking_id_opt) = match &caller {
        RelayCaller::Human(user) => {
            let context = resolve_usage_context(&state, user, &headers).await?;
            let payer_id = crate::quota::resolve_payer(
                &state,
                Some(&context.user_id),
                context.app_id.as_deref(),
            )
            .await?;
            enforce_tier(&payer_id, &state, &provider).await?;
            (context, user.tracking_id(&state).await.ok().flatten())
        }
        RelayCaller::Instance(usage) => (
            UsageRequestContext {
                app_id: usage.app_id.clone(),
                user_id: usage.delegated_user_id.clone(),
                technical_user_id: None,
                ..Default::default()
            },
            None,
        ),
    };
    let upstream_model_id = provider
        .model_id
        .clone()
        .unwrap_or_else(|| model_field.to_string());
    let (mut upstream_body, stream) = prepare_upstream_body(
        &payload,
        &upstream_model_id,
        tracking_id_opt.as_deref(),
        &hosted_provider,
    );
    let connection = super::hosted_connection::resolve(&state, &hosted_provider, surface).await?;
    let url = connection.url.clone();
    let provider_label = hosted_provider.label().to_string();
    let user_sub = usage_context.user_id.clone();
    let (mut rate, _) = crate::bit_pricing::hosted_bit_rate(&bit);
    super::hosted_worker::apply_worker_tariff(&mut rate);
    let (estimated_tokens, estimated_cost) = bound_hosted_request(
        &mut upstream_body,
        surface,
        &rate,
        &hosted_provider,
        matches!(caller, RelayCaller::Human(_)),
    )?;
    let use_worker = super::hosted_worker::enabled();
    // Authenticate before reserving usage when sending directly. Queued work
    // obtains fresh credentials in the worker and rechecks the catalog there.
    let request = if use_worker {
        connection
            .authorize(
                &state,
                Some(&bit.id),
                &upstream_model_id,
                surface,
                &upstream_body,
            )
            .await?;
        None
    } else {
        Some(
            connection
                .request(
                    &state,
                    Some(&bit.id),
                    &upstream_model_id,
                    surface,
                    &upstream_body,
                    std::time::Duration::from_millis(rate.max_request_ms as u64),
                )
                .await?,
        )
    };
    let start = UsageInvocationStart {
        kind: "llm",
        user_id: Some(&user_sub),
        technical_user_id: usage_context.technical_user_id.as_deref(),
        app_id: usage_context.app_id.as_deref(),
        bot_id: usage_context.bot_id.as_deref(),
        conversation_id: usage_context.conversation_id.as_deref(),
        provider: Some(&provider_label),
        endpoint: Some(&url),
        model_id: Some(&upstream_model_id),
        estimated_tokens,
        estimated_cost_micro_dollars: estimated_cost,
        rate: Some(rate.clone()),
    };
    let invocation_id = match &caller {
        RelayCaller::Human(_) => start_usage_invocation(&state, start).await?,
        RelayCaller::Instance(usage) => {
            start_instance_usage_invocation(&state, start, usage, required_model_tier(&provider))
                .await?
        }
    };
    let id = invocation_id
        .as_deref()
        .ok_or_else(|| ApiError::internal("Hosted AI reservation is missing"))?;
    if use_worker {
        return super::hosted_worker::dispatch(
            state,
            super::hosted_worker::HostedAiJob::new(
                id.to_owned(),
                super::hosted_worker::HostedWork::Chat {
                    bit_id: Some(bit.id.clone()),
                    body: upstream_body,
                    responses_api: surface == ModelApiSurface::Responses,
                    systemone_api: surface == ModelApiSurface::SystemOne,
                    stream,
                    provider: hosted_provider,
                    model_id: upstream_model_id,
                    context: usage_context,
                },
                chrono::Utc::now() + chrono::Duration::milliseconds(rate.max_request_ms),
            ),
        )
        .await;
    }
    if !crate::quota::mark_started(&state, id).await? {
        return Err(ApiError::conflict(
            "Hosted AI operation has already started",
        ));
    }
    let mut request_builder =
        request.ok_or_else(|| ApiError::internal("Hosted request is missing"))?;

    if let Some(tracking_id) = &tracking_id_opt {
        request_builder = request_builder.header("X-User-Id", tracking_id);
    }

    if stream {
        let prompt_tokens = estimate_prompt_tokens(&upstream_body);
        handle_streaming(
            request_builder,
            state,
            user_sub,
            upstream_model_id,
            usage_context,
            provider_label,
            url,
            invocation_id,
            prompt_tokens,
            None,
        )
        .await
    } else {
        handle_non_streaming(
            request_builder,
            &upstream_model_id,
            &state,
            &user_sub,
            &usage_context,
            &provider_label,
            &url,
            invocation_id.as_deref(),
            (surface == ModelApiSurface::SystemOne).then_some(&upstream_body),
        )
        .await
    }
}

// -------- Cost Tracking --------
pub(super) fn extract_usage_from_body(body: &[u8]) -> Option<ProviderUsageSnapshot> {
    if let Ok(v) = serde_json::from_slice::<JsonValue>(body) {
        return extract_usage_and_cost_from_json(&v);
    }
    None
}

pub(crate) async fn track_llm_usage(
    state: &AppState,
    user_sub: &str,
    model: &str,
    token_in: i64,
    token_out: i64,
    price: i64,
    latency_ms: f64,
    app_id: Option<&str>,
    technical_user_id: Option<&str>,
    provider: Option<&str>,
    endpoint: Option<&str>,
    invocation_id: Option<&str>,
    provider_request_id: Option<&str>,
    raw_usage: Option<JsonValue>,
    settlement_status: &'static str,
) -> Result<(), flow_like_types::Error> {
    let record = usage_row(
        user_sub,
        model,
        token_in,
        token_out,
        price,
        latency_ms,
        app_id,
        technical_user_id,
        provider,
        endpoint,
        invocation_id,
        provider_request_id,
        raw_usage.clone(),
    );
    settle_hosted_usage_invocation(
        state,
        invocation_id,
        UsageInvocationSettlement {
            status: settlement_status,
            input_tokens: token_in,
            output_tokens: token_out,
            cost_micro_dollars: price,
            latency_ms: Some(latency_ms),
            provider_request_id: provider_request_id.map(ToOwned::to_owned),
            raw_usage,
            ..Default::default()
        },
    )
    .await?;

    llm_usage_tracking::Entity::insert(record)
        .on_conflict(
            sea_orm::sea_query::OnConflict::column(llm_usage_tracking::Column::Id)
                .do_nothing()
                .to_owned(),
        )
        .exec_without_returning(&state.db)
        .await?;

    Ok(())
}

/// A run's placeholder or pseudonymous subject is recorded without a user.
fn usage_row(
    user_sub: &str,
    model: &str,
    token_in: i64,
    token_out: i64,
    price: i64,
    latency_ms: f64,
    app_id: Option<&str>,
    technical_user_id: Option<&str>,
    provider: Option<&str>,
    endpoint: Option<&str>,
    invocation_id: Option<&str>,
    provider_request_id: Option<&str>,
    raw_usage: Option<JsonValue>,
) -> llm_usage_tracking::ActiveModel {
    let now = chrono::Utc::now().fixed_offset();
    llm_usage_tracking::ActiveModel {
        id: Set(invocation_id
            .map(ToOwned::to_owned)
            .unwrap_or_else(create_id)),
        model_id: Set(model.to_string()),
        provider: Set(provider.map(ToOwned::to_owned)),
        endpoint: Set(endpoint.map(ToOwned::to_owned)),
        invocation_id: Set(invocation_id.map(ToOwned::to_owned)),
        provider_request_id: Set(provider_request_id.map(ToOwned::to_owned)),
        raw_usage: Set(raw_usage),
        token_in: Set(token_in),
        token_out: Set(token_out),
        latency: Set(Some(latency_ms)),
        user_id: Set(account_user_id(user_sub).map(ToOwned::to_owned)),
        technical_user_id: Set(technical_user_id.map(ToOwned::to_owned)),
        app_id: Set(app_id.map(ToOwned::to_owned)),
        price: Set(price),
        created_at: Set(now),
        updated_at: Set(now),
    }
}

// Turn a stream of Bytes into a Body verbatim.
fn passthrough_byte_stream<S>(s: S) -> Body
where
    S: futures_util::Stream<Item = Result<Bytes, Infallible>> + Send + 'static,
{
    Body::from_stream(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hosted_executor_fixture() -> (ExecutorUser, ExecutionRunRecord) {
        use crate::execution::state::{RunMode, RunStatus, RunVariant};
        let executor = ExecutorUser {
            sub: "user-1".into(),
            app_id: "app-1".into(),
            run_id: "run-1".into(),
            technical_user_id: None,
            app_chain: None,
            correlation: None,
            shadow: false,
            hosted_frontend: false,
            event_id: None,
            custom_bits_owner: None,
            unattended: false,
            bot: None,
        };
        let run = ExecutionRunRecord {
            id: executor.run_id.clone(),
            board_id: "board-1".into(),
            version: None,
            event_id: None,
            status: RunStatus::Running,
            mode: RunMode::Http,
            run_variant: RunVariant::Primary,
            variant_name: None,
            shadow_of_run_id: None,
            regression_run_id: None,
            input_payload_len: 0,
            output_payload_len: 0,
            error_message: None,
            progress: 0,
            current_step: None,
            started_at: None,
            completed_at: None,
            expires_at: Some(chrono::Utc::now().timestamp_millis() + 60_000),
            user_id: Some(executor.sub.clone()),
            technical_user_id: None,
            app_id: executor.app_id.clone(),
            created_at: 0,
            updated_at: 0,
        };
        (executor, run)
    }

    #[tokio::test]
    async fn hosted_executor_rejects_missing_ended_and_mismatched_runs_before_authority() {
        let (executor, run) = hosted_executor_fixture();
        let mut cases = vec![Err(ApiError::forbidden("Run no longer exists"))];
        for change in 0..8 {
            let mut changed = run.clone();
            match change {
                0 => changed.status = crate::execution::state::RunStatus::Completed,
                1 => changed.expires_at = Some(0),
                2 => changed.id = "another-run".into(),
                3 => changed.app_id = "another-app".into(),
                4 => changed.user_id = Some("another-user".into()),
                5 => changed.user_id = None,
                6 => changed.technical_user_id = Some("another-key".into()),
                _ => changed.event_id = Some("another-event".into()),
            }
            cases.push(Ok(changed));
        }
        for run in cases {
            let permission_read = std::cell::Cell::new(false);
            let result = authorize_hosted_workflow(&executor, run, async {
                permission_read.set(true);
                Ok(RolePermissions::Owner)
            })
            .await;
            assert_eq!(result.unwrap_err().status(), StatusCode::FORBIDDEN);
            assert!(!permission_read.get());
        }
    }

    #[tokio::test]
    async fn hosted_executor_rechecks_revoked_authority_and_execution_role() {
        let (executor, run) = hosted_executor_fixture();
        for permission in [
            Err(ApiError::forbidden("Role was revoked")),
            Ok(RolePermissions::empty()),
            Ok(RolePermissions::ReadBoards),
            Ok(RolePermissions::ExecuteEvents),
        ] {
            let permission_read = std::cell::Cell::new(false);
            let result = authorize_hosted_workflow(&executor, Ok(run.clone()), async {
                permission_read.set(true);
                permission
            })
            .await;
            assert!(permission_read.get());
            assert_eq!(result.unwrap_err().status(), StatusCode::FORBIDDEN);
        }
        for permissions in [
            RolePermissions::ExecuteBoards,
            RolePermissions::Admin,
            RolePermissions::Owner,
        ] {
            authorize_hosted_workflow(&executor, Ok(run.clone()), async { Ok(permissions) })
                .await
                .unwrap();
        }
    }

    #[tokio::test]
    async fn hosted_executor_preserves_event_visitors_and_acknowledged_replay_inference() {
        let (mut executor, mut run) = hosted_executor_fixture();
        executor.hosted_frontend = true;
        executor.sub = "frontend:event-1:visitor-1".into();
        executor.event_id = Some("event-1".into());
        run.event_id = executor.event_id.clone();
        run.user_id = None;
        authorize_hosted_workflow(&executor, Ok(run.clone()), async {
            Ok(RolePermissions::ExecuteEvents)
        })
        .await
        .unwrap();
        assert!(
            authorize_hosted_workflow(&executor, Ok(run.clone()), async {
                Ok(RolePermissions::ExecuteBoards)
            })
            .await
            .is_err()
        );

        let (mut executor, mut run) = hosted_executor_fixture();
        executor.shadow = true;
        run.regression_run_id = Some("suite-run-1".into());
        run.event_id = Some("source-event-1".into());
        authorize_hosted_workflow(&executor, Ok(run.clone()), async {
            Ok(RolePermissions::ExecuteEvents)
        })
        .await
        .unwrap();
        assert!(
            authorize_hosted_workflow(&executor, Ok(run), async {
                Err(ApiError::forbidden("Replay authority revoked"))
            })
            .await
            .is_err()
        );
    }

    #[tokio::test]
    async fn upstream_rejections_preserve_status_body_and_retry_after() {
        for (status, body, retry_after) in [
            (
                StatusCode::NOT_FOUND,
                r#"{"error":{"code":404,"message":"No endpoints available","metadata":{"reason":"free-model-training-violation-by-account"}}}"#,
                None,
            ),
            (
                StatusCode::TOO_MANY_REQUESTS,
                r#"{"error":{"code":429,"message":"Rate limit exceeded"}}"#,
                Some("30"),
            ),
        ] {
            let mut headers = HeaderMap::new();
            headers.insert(
                axum::http::header::CONTENT_TYPE,
                HeaderValue::from_static("application/json; charset=utf-8"),
            );
            if let Some(retry_after) = retry_after {
                headers.insert(
                    axum::http::header::RETRY_AFTER,
                    HeaderValue::from_static(retry_after),
                );
            }
            let (response, settlement) = upstream_error_response(
                status,
                &headers,
                Bytes::from_static(body.as_bytes()),
                25.0,
            );
            assert_eq!(response.status(), status);
            assert_eq!(
                response.headers()[axum::http::header::CONTENT_TYPE],
                "application/json; charset=utf-8"
            );
            assert_eq!(
                response
                    .headers()
                    .get(axum::http::header::RETRY_AFTER)
                    .map(|value| value.to_str().unwrap()),
                retry_after
            );
            assert_eq!(
                axum::body::to_bytes(response.into_body(), usize::MAX)
                    .await
                    .unwrap(),
                body
            );
            assert_eq!(settlement.status, crate::usage_accounting::STATUS_FAILED);
            assert_eq!(settlement.cost_micro_dollars, 0);
            assert_eq!(settlement.input_tokens, 0);
            assert_eq!(settlement.output_tokens, 0);
            assert_eq!(settlement.latency_ms, Some(25.0));
            assert!(settlement.error.unwrap().contains(body));
        }
    }

    #[test]
    fn ambiguous_upstream_failures_keep_usage_reserved() {
        for (status, body) in [
            (StatusCode::REQUEST_TIMEOUT, "{}"),
            (StatusCode::from_u16(499).unwrap(), "{}"),
            (StatusCode::BAD_GATEWAY, "{}"),
            (StatusCode::SERVICE_UNAVAILABLE, "{}"),
            (
                StatusCode::BAD_REQUEST,
                r#"{"error":{"message":"failed"},"usage":{"prompt_tokens":12,"completion_tokens":2,"cost":0.01}}"#,
            ),
        ] {
            let (response, settlement) = upstream_error_response(
                status,
                &HeaderMap::new(),
                Bytes::from_static(body.as_bytes()),
                25.0,
            );
            assert_eq!(response.status(), status);
            assert_eq!(
                settlement.status,
                crate::usage_accounting::STATUS_UNKNOWN_USAGE
            );
        }
    }

    #[test]
    fn upstream_errors_keep_reported_usage_for_reconciliation() {
        let body = serde_json::json!({
            "id": "gen-partial",
            "error": {"message": "Provider failed after generation"},
            "usage": {"prompt_tokens": 12, "completion_tokens": 2, "cost": 0.01},
        });
        let (_, settlement) = upstream_error_response(
            StatusCode::BAD_GATEWAY,
            &HeaderMap::new(),
            Bytes::from(serde_json::to_vec(&body).unwrap()),
            25.0,
        );
        assert_eq!(
            settlement.status,
            crate::usage_accounting::STATUS_UNKNOWN_USAGE
        );
        assert_eq!(settlement.input_tokens, 12);
        assert_eq!(settlement.output_tokens, 2);
        assert_eq!(settlement.cost_micro_dollars, 10_000);
        assert_eq!(
            settlement.provider_request_id.as_deref(),
            Some("gen-partial")
        );
        assert_eq!(settlement.raw_usage, Some(body["usage"].clone()));
    }

    fn test_bit(pricing: JsonValue) -> Bit {
        Bit {
            id: "hosted-preset".into(),
            bit_type: flow_like::bit::BitTypes::Llm,
            parameters: serde_json::json!({
                "context_length": 32_768,
                "model_classification": flow_like::bit::BitModelClassification::default(),
                "provider": {"provider_name": "hosted:openrouter", "model_id": "@preset/claude-sonnet"},
                "pricing": pricing,
            }),
            ..Default::default()
        }
    }

    fn test_rate() -> HostedRateSnapshot {
        crate::bit_pricing::hosted_bit_rate(&test_bit(serde_json::json!({
            "input_micro_usd_per_million_tokens": 1_000_000,
            "output_micro_usd_per_million_tokens": 4_000_000,
        })))
        .0
    }

    #[test]
    fn systemone_is_intrinsic_and_reserves_each_question_without_chat_parameters() {
        let mut bit = test_bit(JsonValue::Null);
        bit.bit_type = BitTypes::SystemOne;
        bit.parameters["provider"]["params"] = serde_json::json!({"tier":"FREE"});
        assert_eq!(
            instance_model_tier(&bit, "/instances/systemone").unwrap(),
            "FREE"
        );
        assert!(instance_model_tier(&bit, "/instances/chat/completions").is_err());
        bit.parameters["provider"]["provider_name"] = serde_json::json!("hosted:openai");
        assert!(instance_model_tier(&bit, "/instances/systemone").is_err());
        let mut body = serde_json::json!({"model":"jev", "state":"message", "questions":{
            "a":{"type":"noul","instructions":"Urgent?"},
            "b":{"type":"noul","instructions":"Refund?"}
        }});
        let before = body.clone();
        let rate = test_rate();
        let (tokens, cost) = bound_hosted_request(
            &mut body,
            ModelApiSurface::SystemOne,
            &rate,
            &HostedProvider::OpenRouter,
            true,
        )
        .unwrap();
        assert_eq!(body, before);
        assert!(tokens >= rate.context_tokens * 2);
        assert!(cost > 0);
        assert!(
            bound_hosted_request(
                &mut body,
                ModelApiSurface::SystemOne,
                &rate,
                &HostedProvider::OpenAI,
                true,
            )
            .is_err()
        );
        let usage = extract_usage_and_cost_from_json(
            &serde_json::json!({"usage":{"input_tokens":10,"output_tokens":0,"cost":0.0001}}),
        )
        .unwrap();
        assert_eq!(
            (usage.in_tok, usage.out_tok, usage.cost_micro),
            (Some(10), Some(0), Some(100))
        );
    }

    #[test]
    fn systemone_reserves_both_lev_choice_orders() {
        let body = serde_json::json!({"model":"lev", "state":"message", "questions":{
            "choice":{"type":"choice","instructions":"Route?","criteria":{"one":null,"two":null}},
            "single":{"type":"choice","instructions":"Relevant?","criteria":{"one":null}},
            "noul":{"type":"noul","instructions":"Urgent?"}
        }});
        let rate = test_rate();
        let (tokens, cost) =
            bound_systemone_request(&body, &rate, &HostedProvider::SystemOneCompatible).unwrap();
        let input = rate.context_tokens * 4;
        let output = serde_json::to_vec(&body).unwrap().len() as i64 * 2 + 3 * 1024 + 3 * 32;
        assert_eq!(tokens, input + output);
        assert_eq!(cost, rate.provider_cost(input, output));
    }

    #[test]
    fn systemone_provider_endpoints_use_native_paths() {
        for (provider, base, expected) in [
            (
                HostedProvider::OpenRouter,
                "https://openrouter.ai/api/v1/chat/completions",
                "https://openrouter.ai/api/v1/systemone",
            ),
            (
                HostedProvider::TypeSafe,
                "https://api.typesafe.ai",
                "https://api.typesafe.ai/v1/systemone",
            ),
            (
                HostedProvider::SystemOneCompatible,
                "https://gateway.example/v1/systemone",
                "https://gateway.example/v1/systemone",
            ),
        ] {
            assert_eq!(
                provider.endpoint_url(base, ModelApiSurface::SystemOne),
                expected
            );
            assert!(supports_surface(&provider, ModelApiSurface::SystemOne));
        }
        assert!(!supports_surface(
            &HostedProvider::TypeSafe,
            ModelApiSurface::ChatCompletions
        ));
    }

    #[test]
    fn instance_audio_requires_the_matching_bit_and_current_hosted_tier() {
        for (bit_type, path, other) in [
            (
                BitTypes::Stt,
                "/instances/audio/transcriptions",
                "/instances/audio/speech",
            ),
            (
                BitTypes::Tts,
                "/instances/audio/speech",
                "/instances/audio/transcriptions",
            ),
        ] {
            let mut bit = Bit {
                id: "hosted-audio".into(),
                bit_type,
                parameters: serde_json::json!({"provider": {
                    "provider_name": "hosted:openrouter", "model_id": "openai/audio",
                    "params": {"tier": "FREE"},
                }}),
                ..Default::default()
            };
            assert_eq!(instance_model_tier(&bit, path).unwrap(), "FREE");
            for denied in [
                other,
                "/instances/chat/completions",
                "/instances/images/generations",
                "/audio/speech",
                "/instances/audio/speech?model=other",
            ] {
                assert!(instance_model_tier(&bit, denied).is_err(), "{denied}");
            }
            bit.parameters["provider"]["params"]["tier"] = serde_json::json!("PREMIUM");
            assert_eq!(instance_model_tier(&bit, path).unwrap(), "PREMIUM");
            bit.parameters["provider"]["provider_name"] = serde_json::json!("custom:openrouter");
            assert!(instance_model_tier(&bit, path).is_err());
        }
    }

    #[test]
    fn instance_images_require_an_image_bit_and_recheck_its_tier() {
        let mut bit = Bit {
            id: "hosted-image".into(),
            bit_type: BitTypes::ImageGeneration,
            parameters: serde_json::json!({
                "provider": {
                    "provider_name": "hosted:openrouter",
                    "model_id": "google/gemini-2.5-flash-image",
                    "params": {"tier": "FREE"}
                },
                "pricing": {"request_micro_usd": 100_000}
            }),
            ..Default::default()
        };
        let image_path = "/instances/images/generations";
        assert_eq!(instance_model_tier(&bit, image_path).unwrap(), "FREE");
        for path in [
            "/instances/chat/completions",
            "/instances/responses",
            "/instances/systemone",
            "/instances/embeddings/embed",
        ] {
            assert!(instance_model_tier(&bit, path).is_err());
        }
        bit.parameters["provider"]["params"]["tier"] = serde_json::json!("PREMIUM");
        assert_eq!(instance_model_tier(&bit, image_path).unwrap(), "PREMIUM");
        bit.parameters["provider"]["provider_name"] = serde_json::json!("custom:openrouter");
        assert!(instance_model_tier(&bit, image_path).is_err());
        assert!(instance_model_tier(&test_bit(JsonValue::Null), image_path).is_err());
    }

    #[test]
    fn instance_model_policy_rechecks_provider_surface_and_tier() {
        let mut bit = test_bit(JsonValue::Null);
        bit.parameters["provider"]["params"] = serde_json::json!({"tier":"FREE"});
        assert_eq!(
            instance_model_tier(&bit, "/instances/chat/completions").unwrap(),
            "FREE"
        );
        assert!(instance_model_tier(&bit, "/instances/responses").is_err());
        assert!(instance_model_tier(&bit, "/chat/completions").is_err());
        assert!(instance_model_tier(&bit, "/instances/embeddings/embed").is_err());
        bit.parameters["provider"]["api_surface"] = serde_json::json!(ModelApiSurface::Responses);
        assert!(instance_model_tier(&bit, "/instances/chat/completions").is_err());
        assert_eq!(
            instance_model_tier(&bit, "/instances/responses").unwrap(),
            "FREE"
        );
        bit.parameters["provider"]["params"]["tier"] = serde_json::json!("ENTERPRISE");
        assert_eq!(
            instance_model_tier(&bit, "/instances/responses").unwrap(),
            "ENTERPRISE"
        );
        bit.parameters["provider"]["provider_name"] = serde_json::json!("local");
        assert!(instance_model_tier(&bit, "/instances/responses").is_err());
    }

    #[test]
    fn missing_bit_price_allows_presets_without_restricting_them_to_free_providers() {
        let (rate, _) = crate::bit_pricing::hosted_bit_rate(&test_bit(JsonValue::Null));
        rate.validate().unwrap();
        for surface in [ModelApiSurface::ChatCompletions, ModelApiSurface::Responses] {
            let mut body = serde_json::json!({
                "model": "@preset/claude-sonnet",
                "messages": [{"role": "user", "content": "Hello"}],
            });
            let (tokens, cost) =
                bound_hosted_request(&mut body, surface, &rate, &HostedProvider::OpenRouter, true)
                    .unwrap();
            assert!(tokens > 0);
            assert_eq!(cost, 0);
            assert!(body.get("provider").is_none());
            assert_eq!(body["model"], "@preset/claude-sonnet");
        }
    }

    #[test]
    fn explicitly_free_bit_still_limits_provider_prices_to_zero() {
        let (rate, _) = crate::bit_pricing::hosted_bit_rate(&test_bit(serde_json::json!({
            "input_micro_usd_per_million_tokens": 0,
            "output_micro_usd_per_million_tokens": 0,
        })));
        let mut body = serde_json::json!({"model": "@preset/free"});
        bound_hosted_request(
            &mut body,
            ModelApiSurface::ChatCompletions,
            &rate,
            &HostedProvider::OpenRouter,
            true,
        )
        .unwrap();
        assert_eq!(body["provider"]["max_price"]["prompt"], 0.0);
        assert_eq!(body["provider"]["max_price"]["completion"], 0.0);
    }

    #[test]
    fn hosted_reservation_locks_model_routing_and_output_work() {
        let mut body = serde_json::json!({"model":"selected", "messages":[{"role":"user","content":"Hello"}],
            "models":["expensive-fallback"], "max_tokens":512, "max_output_tokens":999999,
            "provider":{"max_price":{"prompt":999}}});
        let (tokens, cost) = bound_hosted_request(
            &mut body,
            ModelApiSurface::ChatCompletions,
            &test_rate(),
            &HostedProvider::OpenRouter,
            true,
        )
        .unwrap();
        assert!(tokens > 512 && cost > 0);
        assert!(body.get("models").is_none());
        assert!(body.get("max_tokens").is_none());
        assert!(body.get("max_output_tokens").is_none());
        assert_eq!(body["max_completion_tokens"], 512);
        assert_eq!(body["provider"]["max_price"]["prompt"], 1.0);
    }

    #[test]
    fn explicit_output_budget_is_forwarded_within_the_context_window() {
        let rate = test_rate();
        let prompt = "Describe the screen and plan the next step. ".repeat(600);
        for (requested, forwarded) in [(20_000, 20_000), (100_000, rate.context_tokens - 1)] {
            let mut body = serde_json::json!({
                "model": "selected",
                "messages": [{"role": "user", "content": prompt}],
                "max_tokens": requested,
            });
            let (tokens, cost) = bound_hosted_request(
                &mut body,
                ModelApiSurface::ChatCompletions,
                &rate,
                &HostedProvider::OpenRouter,
                true,
            )
            .unwrap();
            assert_eq!(body["max_completion_tokens"], forwarded);
            assert!(body.get("max_tokens").is_none());
            assert!(tokens <= rate.context_tokens && cost > 0);
        }
    }

    #[test]
    fn missing_output_limit_reaches_the_provider_only_when_overrun_is_billed() {
        let rate = test_rate();
        for surface in [ModelApiSurface::ChatCompletions, ModelApiSurface::Responses] {
            let request = serde_json::json!({
                "model": "selected",
                "messages": [{"role": "user", "content": "Hello"}],
            });
            let mut billed = request.clone();
            let reservation = bound_hosted_request(
                &mut billed,
                surface,
                &rate,
                &HostedProvider::OpenRouter,
                true,
            )
            .unwrap();
            for field in ["max_tokens", "max_completion_tokens", "max_output_tokens"] {
                assert!(billed.get(field).is_none(), "{field} in {billed}");
            }

            let mut capped = request;
            let capped_reservation = bound_hosted_request(
                &mut capped,
                surface,
                &rate,
                &HostedProvider::OpenRouter,
                false,
            )
            .unwrap();
            let key = match surface {
                ModelApiSurface::Responses => "max_output_tokens",
                _ => "max_completion_tokens",
            };
            assert_eq!(capped[key], ESTIMATED_OUTPUT_TOKENS);
            assert_eq!(reservation, capped_reservation);
            assert!(reservation.0 > ESTIMATED_OUTPUT_TOKENS && reservation.1 > 0);
        }
    }

    #[test]
    fn hosted_requests_reject_work_with_unbounded_extra_provider_charges() {
        for mut body in [
            serde_json::json!({"n":2}),
            serde_json::json!({"best_of":2}),
            serde_json::json!({"background":true}),
            serde_json::json!({"web_search_options":{}}),
            serde_json::json!({"prediction":{"content":"predicted tokens"}}),
            serde_json::json!({"service_tier":"priority"}),
            serde_json::json!({"tools":[{"type":"web_search"}]}),
            serde_json::json!({"modalities":["audio"]}),
        ] {
            assert!(
                bound_hosted_request(
                    &mut body,
                    ModelApiSurface::Responses,
                    &test_rate(),
                    &HostedProvider::OpenRouter,
                    true,
                )
                .is_err()
            );
        }
    }

    fn media_rate() -> HostedRateSnapshot {
        crate::bit_pricing::hosted_bit_rate(&test_bit(serde_json::json!({
            "input_micro_usd_per_million_tokens": 1_000_000,
            "output_micro_usd_per_million_tokens": 4_000_000,
            "modalities": {
                "audio": {
                    "input_micro_usd_per_million_tokens": 32_000_000,
                    "output_micro_usd_per_million_tokens": 64_000_000,
                },
                "image": {"output_micro_usd_per_million_tokens": 30_000_000},
            },
        })))
        .0
    }

    fn bound_chat(
        mut body: JsonValue,
        rate: &HostedRateSnapshot,
        provider: HostedProvider,
        bills_overrun: bool,
    ) -> Result<(JsonValue, i64, i64), ApiError> {
        let (tokens, cost) = bound_hosted_request(
            &mut body,
            ModelApiSurface::ChatCompletions,
            rate,
            &provider,
            bills_overrun,
        )?;
        Ok((body, tokens, cost))
    }

    #[test]
    fn media_answers_are_admitted_at_their_mediums_price() {
        let rate = media_rate();
        let request = |modalities: JsonValue| {
            serde_json::json!({
                "model": "m",
                "messages": [{"role": "user", "content": "Say hi"}],
                "max_tokens": 1000,
                "modalities": modalities,
            })
        };
        let at_text_rates = |tokens: i64| rate.provider_cost(tokens - 1000, 1000);
        let (drawn, image_tokens, image) = bound_chat(
            request(serde_json::json!(["text", "image"])),
            &rate,
            HostedProvider::OpenRouter,
            true,
        )
        .unwrap();
        let mut spoken = request(serde_json::json!(["text", "audio"]));
        spoken["audio"] = serde_json::json!({"voice": "alloy", "format": "pcm16"});
        let (spoken, audio_tokens, audio) =
            bound_chat(spoken, &rate, HostedProvider::Azure, false).unwrap();

        assert_eq!(
            image - at_text_rates(image_tokens),
            1000 * (30_000_000 - 4_000_000) / 1_000_000
        );
        assert_eq!(
            audio - at_text_rates(audio_tokens),
            1000 * (64_000_000 - 4_000_000) / 1_000_000
        );
        assert!(
            drawn.pointer("/provider/max_price").is_none(),
            "a text price cap would match no image endpoint: {drawn}"
        );
        assert_eq!(drawn["modalities"], serde_json::json!(["text", "image"]));
        assert_eq!(spoken["audio"]["voice"], "alloy");
        let (text_body, text_tokens, text) = bound_chat(
            request(serde_json::json!(["text"])),
            &rate,
            HostedProvider::OpenRouter,
            true,
        )
        .unwrap();
        assert_eq!(text, at_text_rates(text_tokens));
        assert!(text_body.pointer("/provider/max_price").is_some());
    }

    #[test]
    fn unpriced_or_unsupported_media_answers_are_refused_before_any_charge() {
        let speak = serde_json::json!({
            "messages": [], "modalities": ["text", "audio"], "audio": {"voice": "alloy"},
        });
        let unpriced = test_rate();
        for (provider, bills_overrun) in [
            (HostedProvider::Azure, true),
            (HostedProvider::OpenRouter, false),
        ] {
            let error = bound_chat(speak.clone(), &unpriced, provider, bills_overrun).unwrap_err();
            assert!(format!("{error:?}").contains("no audio price"), "{error:?}");
        }
        assert!(bound_chat(speak.clone(), &unpriced, HostedProvider::OpenRouter, true).is_ok());

        let mut responses = speak.clone();
        assert!(
            bound_hosted_request(
                &mut responses,
                ModelApiSurface::Responses,
                &media_rate(),
                &HostedProvider::OpenRouter,
                true,
            )
            .is_err()
        );
        for modalities in [
            serde_json::json!(["text", "video"]),
            serde_json::json!("image"),
        ] {
            let body = serde_json::json!({"messages": [], "modalities": modalities});
            assert!(bound_chat(body, &media_rate(), HostedProvider::OpenRouter, true).is_err());
        }
    }

    #[test]
    fn media_tokens_settle_at_their_own_rates_and_a_stated_cost_still_wins() {
        let rate = media_rate();
        let usage = serde_json::json!({
            "prompt_tokens": 1_000,
            "completion_tokens": 3_000,
            "prompt_tokens_details": {"audio_tokens": 400},
            "completion_tokens_details": {"audio_tokens": 2_000, "image_tokens": 500},
        });
        let charged = resolved_provider_cost(
            Some(&rate),
            Some(1_000),
            Some(3_000),
            None,
            None,
            Some(&usage),
        )
        .unwrap();
        let expected = (600 * 1_000_000
            + 400 * 32_000_000
            + 500 * 4_000_000
            + 2_000 * 64_000_000
            + 500 * 30_000_000)
            / 1_000_000;
        assert_eq!(charged, expected);
        assert_eq!(
            resolved_provider_cost(
                Some(&rate),
                Some(1_000),
                Some(3_000),
                Some(7),
                None,
                Some(&usage)
            ),
            Some(7)
        );
        let text_only = test_rate();
        assert_eq!(
            resolved_provider_cost(
                Some(&text_only),
                Some(1_000),
                Some(3_000),
                None,
                None,
                Some(&usage)
            ),
            text_only.known_provider_cost(None, 1_000, 3_000)
        );

        let frame = format!(
            "data: {}\n",
            serde_json::json!({"model": "m", "choices": [], "usage": usage})
        );
        let priced = priced_usage_frame(frame.as_bytes(), &rate).unwrap();
        let priced: JsonValue = serde_json::from_str(
            std::str::from_utf8(&priced)
                .unwrap()
                .trim_start_matches("data: ")
                .trim(),
        )
        .unwrap();
        assert_eq!(priced["usage"]["cost"], expected as f64 / 1_000_000.0);
    }

    #[test]
    fn bit_media_prices_must_name_audio_or_image_with_nonnegative_rates() {
        for pricing in [
            serde_json::json!({"input_micro_usd_per_million_tokens": 1, "output_micro_usd_per_million_tokens": 1,
                "modalities": {"video": {"output_micro_usd_per_million_tokens": 1}}}),
            serde_json::json!({"input_micro_usd_per_million_tokens": 1, "output_micro_usd_per_million_tokens": 1,
                "modalities": {"audio": {"output_micro_usd_per_million_tokens": -1}}}),
        ] {
            assert!(crate::bit_pricing::validate_bit_pricing(&test_bit(pricing)).is_err());
        }
        assert!(
            crate::bit_pricing::validate_bit_pricing(&test_bit(serde_json::json!({
                "input_micro_usd_per_million_tokens": 1, "output_micro_usd_per_million_tokens": 1,
                "modalities": {"image": {"output_micro_usd_per_million_tokens": 30_000_000}},
            })))
            .is_ok()
        );
        assert!(media_rate().validate().is_ok());
    }

    #[test]
    fn provider_receipt_is_available_before_stream_usage_arrives() {
        let accum = std::sync::Arc::new(std::sync::Mutex::new(StreamingAccum::default()));
        let mut buffer = Vec::new();
        parse_sse_bytes(
            &accum,
            &mut buffer,
            b"data:{\"id\":\"gen-receipt\",\"choices\":[]}\n\n",
            false,
        );
        assert_eq!(
            accum.lock().unwrap().provider_request_id.as_deref(),
            Some("gen-receipt")
        );
        assert!(!accum.lock().unwrap().completed);
        parse_sse_bytes(&accum, &mut buffer, b"data: [DONE]\n\n", false);
        assert!(accum.lock().unwrap().completed);
    }

    #[test]
    fn split_sse_usage_is_reassembled_and_missing_cost_stays_unknown() {
        let accum = std::sync::Arc::new(std::sync::Mutex::new(StreamingAccum::default()));
        let mut buffer = Vec::new();
        parse_sse_bytes(
            &accum,
            &mut buffer,
            b"data: {\"usage\":{\"prompt_tok",
            false,
        );
        parse_sse_bytes(
            &accum,
            &mut buffer,
            b"ens\":4,\"completion_tokens\":8}}\n",
            false,
        );
        let snapshot = accum.lock().unwrap();
        assert_eq!(snapshot.in_tok, Some(4));
        assert_eq!(snapshot.out_tok, Some(8));
        assert_eq!(snapshot.cost_micro, None);
        assert!(!snapshot.completed);
    }

    #[test]
    fn test_hosted_provider_completion_urls_match_openai_compatible_endpoints() {
        let surface = ModelApiSurface::ChatCompletions;
        assert_eq!(
            HostedProvider::Anthropic.endpoint_url("https://api.anthropic.com", surface),
            "https://api.anthropic.com/v1/chat/completions"
        );
        assert_eq!(
            HostedProvider::Bedrock
                .endpoint_url("https://bedrock-mantle.eu-central-1.api.aws/v1", surface),
            "https://bedrock-mantle.eu-central-1.api.aws/v1/chat/completions"
        );
        assert_eq!(
            HostedProvider::Azure.endpoint_url("https://example.openai.azure.com", surface),
            "https://example.openai.azure.com/openai/v1/chat/completions"
        );
        assert_eq!(
            HostedProvider::Vertex.endpoint_url(
                "https://europe-west1-aiplatform.googleapis.com/v1/projects/project/locations/europe-west1/endpoints/openapi",
                surface,
            ),
            "https://europe-west1-aiplatform.googleapis.com/v1/projects/project/locations/europe-west1/endpoints/openapi/chat/completions"
        );
        assert_eq!(
            HostedProvider::OpenAI
                .endpoint_url("https://gateway.example/v1/chat/completions/", surface),
            "https://gateway.example/v1/chat/completions"
        );
    }

    #[test]
    fn test_hosted_provider_responses_urls() {
        let surface = ModelApiSurface::Responses;
        assert_eq!(
            HostedProvider::OpenAI.endpoint_url("https://api.openai.com", surface),
            "https://api.openai.com/v1/responses"
        );
        assert_eq!(
            HostedProvider::Azure.endpoint_url("https://example.openai.azure.com", surface),
            "https://example.openai.azure.com/openai/v1/responses"
        );
        assert_eq!(
            HostedProvider::OpenAI.endpoint_url("https://gateway.example/v1/responses/", surface),
            "https://gateway.example/v1/responses"
        );
        // A deployment pinned at the completions path still resolves /responses.
        assert_eq!(
            HostedProvider::OpenAI
                .endpoint_url("https://gateway.example/v1/chat/completions", surface),
            "https://gateway.example/v1/responses"
        );
    }

    #[test]
    fn azure_resource_and_api_endpoints_select_the_requested_surface() {
        for root in [
            "https://example.openai.azure.com",
            "https://example.services.ai.azure.com",
        ] {
            for suffix in [
                "",
                "/",
                "/openai",
                "/openai/v1",
                "/openai/v1/chat/completions/",
                "/openai/v1/responses",
                "/providers/microsoft/v1",
                "/providers/microsoft/v1/systemone/",
            ] {
                for (surface, path) in [
                    (
                        ModelApiSurface::ChatCompletions,
                        "/openai/v1/chat/completions",
                    ),
                    (ModelApiSurface::Responses, "/openai/v1/responses"),
                    (
                        ModelApiSurface::SystemOne,
                        "/providers/microsoft/v1/systemone",
                    ),
                ] {
                    assert!(supports_surface(&HostedProvider::Azure, surface));
                    assert_eq!(
                        HostedProvider::Azure.endpoint_url(&format!("{root}{suffix}"), surface),
                        format!("{root}{path}")
                    );
                }
            }
        }
    }

    #[test]
    fn bedrock_runtime_roots_and_explicit_api_paths_reach_both_surfaces() {
        for root in [
            "https://bedrock-runtime.eu-central-1.amazonaws.com",
            "https://bedrock-runtime.cn-north-1.amazonaws.com.cn",
        ] {
            for suffix in [
                "",
                "/",
                "/openai",
                "/openai/v1",
                "/openai/v1/chat/completions/",
                "/openai/v1/responses",
            ] {
                for surface in [ModelApiSurface::ChatCompletions, ModelApiSurface::Responses] {
                    let url =
                        HostedProvider::Bedrock.endpoint_url(&format!("{root}{suffix}"), surface);
                    assert_eq!(url, format!("{root}/openai/v1/{}", surface_path(surface)));
                    assert!(super::super::bedrock_auth::validate_target(&url).is_ok());
                }
            }
        }
        for surface in [ModelApiSurface::ChatCompletions, ModelApiSurface::Responses] {
            assert_eq!(
                HostedProvider::Bedrock
                    .endpoint_url("https://bedrock-mantle.eu-central-1.api.aws", surface),
                format!(
                    "https://bedrock-mantle.eu-central-1.api.aws/v1/{}",
                    surface_path(surface)
                )
            );
            assert_eq!(
                HostedProvider::Bedrock.endpoint_url("https://gateway.example", surface),
                format!("https://gateway.example/v1/{}", surface_path(surface))
            );
        }
    }

    #[test]
    fn test_hosted_provider_from_name() {
        assert_eq!(
            HostedProvider::from_provider_name("Hosted"),
            Some(HostedProvider::OpenRouter)
        );
        assert_eq!(
            HostedProvider::from_provider_name("Premium"),
            Some(HostedProvider::OpenRouter)
        );
        assert_eq!(
            HostedProvider::from_provider_name(" internal "),
            Some(HostedProvider::OpenRouter)
        );
        assert_eq!(
            HostedProvider::from_provider_name("hosted:openrouter"),
            Some(HostedProvider::OpenRouter)
        );
        assert_eq!(
            HostedProvider::from_provider_name("hosted:openai"),
            Some(HostedProvider::OpenAI)
        );
        assert_eq!(
            HostedProvider::from_provider_name("hosted:anthropic"),
            Some(HostedProvider::Anthropic)
        );
        assert_eq!(
            HostedProvider::from_provider_name("hosted:bedrock"),
            Some(HostedProvider::Bedrock)
        );
        assert_eq!(
            HostedProvider::from_provider_name("hosted:azure"),
            Some(HostedProvider::Azure)
        );
        assert_eq!(
            HostedProvider::from_provider_name("hosted:vertex"),
            Some(HostedProvider::Vertex)
        );
        assert_eq!(HostedProvider::from_provider_name("unknown"), None);
    }

    #[test]
    fn test_extract_usage_from_body() {
        let body = serde_json::json!({
            "id": "chatcmpl-test",
            "usage": {"prompt_tokens": 12, "completion_tokens": 34, "total_tokens": 46}
        });
        let bytes = serde_json::to_vec(&body).unwrap();
        let usage = extract_usage_from_body(&bytes).unwrap();
        assert_eq!(usage.in_tok, Some(12));
        assert_eq!(usage.out_tok, Some(34));
        assert_eq!(usage.cost_micro, None);
        assert_eq!(usage.provider_request_id.as_deref(), Some("chatcmpl-test"));
    }

    #[test]
    fn test_extract_usage_from_responses_body() {
        let body = serde_json::json!({
            "id": "resp_test",
            "object": "response",
            "usage": {"input_tokens": 7, "output_tokens": 11, "total_tokens": 18}
        });
        let bytes = serde_json::to_vec(&body).unwrap();
        let usage = extract_usage_from_body(&bytes).unwrap();
        assert_eq!(usage.in_tok, Some(7));
        assert_eq!(usage.out_tok, Some(11));
        assert_eq!(usage.provider_request_id.as_deref(), Some("resp_test"));
    }

    #[test]
    fn test_extract_usage_from_responses_completed_event() {
        let event = serde_json::json!({
            "type": "response.completed",
            "response": {
                "id": "resp_stream",
                "usage": {"input_tokens": 3, "output_tokens": 5}
            }
        });
        let usage = extract_usage_and_cost_from_json(&event).unwrap();
        assert_eq!(usage.in_tok, Some(3));
        assert_eq!(usage.out_tok, Some(5));
        assert_eq!(usage.provider_request_id.as_deref(), Some("resp_stream"));
    }

    #[test]
    fn a_routed_stream_remembers_the_model_that_answered() {
        let accum = std::sync::Arc::new(std::sync::Mutex::new(StreamingAccum::default()));
        let mut buffer = Vec::new();
        let stream = concat!(
            "data: {\"id\":\"c1\",\"model\":\"\",\"choices\":[],\"prompt_filter_results\":[]}\n\n",
            "data: {\"id\":\"c1\",\"model\":\"gpt-5-mini-2025-08-07\",\"choices\":[{\"delta\":{\"content\":\"hi\"}}]}\n\n",
            "data: {\"id\":\"c1\",\"model\":\"gpt-5-mini-2025-08-07\",\"choices\":[],\"usage\":{\"prompt_tokens\":10,\"completion_tokens\":2}}\n\n",
            "data: [DONE]\n\n",
        );
        parse_sse_bytes(&accum, &mut buffer, stream.as_bytes(), true);
        let accum = accum.lock().unwrap();
        assert_eq!(accum.model.as_deref(), Some("gpt-5-mini-2025-08-07"));
        assert_eq!((accum.in_tok, accum.out_tok), (Some(10), Some(2)));
        assert!(accum.completed);

        let responses = serde_json::json!({
            "type": "response.completed",
            "response": {"id": "r", "model": "gpt-6.1-terra-2026-10-26", "usage": {"input_tokens": 1, "output_tokens": 1}}
        });
        assert_eq!(
            extract_usage_and_cost_from_json(&responses)
                .unwrap()
                .model
                .as_deref(),
            Some("gpt-6.1-terra-2026-10-26")
        );
    }

    const PRICED_STREAM: &str = concat!(
        "data: {\"id\":\"c1\",\"model\":\"m\",\"choices\":[{\"delta\":{\"content\":\"hi\"}}],\"usage\":null}\n\n",
        "data: {\"id\":\"c1\",\"model\":\"m\",\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
        "data: {\"id\":\"c1\",\"model\":\"m\",\"choices\":[],\"usage\":{\"prompt_tokens\":1000,\"completion_tokens\":500}}\r\n\r\n",
        "data: [DONE]\n\n",
    );

    fn stated_costs(body: &str) -> Vec<f64> {
        body.lines()
            .filter_map(|line| line.strip_prefix("data: "))
            .filter_map(|data| serde_json::from_str::<JsonValue>(data).ok())
            .filter_map(|frame| frame.pointer("/usage/cost").and_then(JsonValue::as_f64))
            .collect()
    }

    fn forward_in_pieces(statement: &mut CostStatement, body: &str, size: usize) -> String {
        let mut out = Vec::new();
        for piece in body.as_bytes().chunks(size) {
            if let Some(bytes) = statement.forward(Bytes::copy_from_slice(piece)) {
                out.extend_from_slice(&bytes);
            }
        }
        if let Some(bytes) = statement.finish() {
            out.extend_from_slice(&bytes);
        }
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn an_unpriced_stream_states_the_charged_cost_once_in_its_final_usage_frame() {
        let rate = test_rate();
        let charged = rate.known_provider_cost(Some("m"), 1000, 500).unwrap();
        for size in [1, 7, 64, PRICED_STREAM.len()] {
            let forwarded = forward_in_pieces(
                &mut CostStatement::new(Some(rate.clone())),
                PRICED_STREAM,
                size,
            );
            assert_eq!(
                stated_costs(&forwarded),
                vec![charged as f64 / 1_000_000.0],
                "{size}"
            );
            assert!(forwarded.contains("}\r\n\r\ndata: [DONE]\n\n"), "{size}");
            assert_eq!(
                forwarded.lines().count(),
                PRICED_STREAM.lines().count(),
                "{size}"
            );
        }
    }

    #[test]
    fn a_stream_without_a_tariff_or_with_a_stated_price_passes_unchanged() {
        assert_eq!(
            forward_in_pieces(&mut CostStatement::new(None), PRICED_STREAM, 5),
            PRICED_STREAM
        );
        let mut unpriced = test_rate();
        unpriced.provider_pricing_available = false;
        assert_eq!(
            forward_in_pieces(&mut CostStatement::new(Some(unpriced)), PRICED_STREAM, 5),
            PRICED_STREAM
        );
        let stated = PRICED_STREAM.replace(
            "\"completion_tokens\":500}",
            "\"completion_tokens\":500,\"cost\":0.5}",
        );
        let forwarded = forward_in_pieces(&mut CostStatement::new(Some(test_rate())), &stated, 9);
        assert_eq!(forwarded, stated);
    }

    #[test]
    fn a_routed_reply_states_the_answering_models_charge() {
        let mut rate = test_rate();
        rate.routed_models.insert(
            "gpt-5-mini".into(),
            crate::usage_accounting::TokenTariff {
                input_micro_usd_per_million_tokens: 2_000_000,
                output_micro_usd_per_million_tokens: 8_000_000,
                request_micro_usd: 0,
            },
        );
        rate.routed_models.insert(
            "gpt-5".into(),
            crate::usage_accounting::TokenTariff {
                input_micro_usd_per_million_tokens: 5_000_000,
                output_micro_usd_per_million_tokens: 40_000_000,
                request_micro_usd: 0,
            },
        );
        let frame = b"data: {\"model\":\"gpt-5-mini-2025-08-07\",\"choices\":[],\"usage\":{\"prompt_tokens\":1000,\"completion_tokens\":500}}\n";
        let priced = String::from_utf8(priced_usage_frame(frame, &rate).unwrap()).unwrap();
        let charged = rate
            .known_provider_cost(Some("gpt-5-mini-2025-08-07"), 1000, 500)
            .unwrap();
        assert_ne!(
            charged,
            rate.known_provider_cost(Some("other"), 1000, 500).unwrap()
        );
        assert_eq!(stated_costs(&priced), vec![charged as f64 / 1_000_000.0]);
        assert!(priced.ends_with("}\n"));
    }

    #[test]
    fn a_non_streamed_reply_states_its_charge_unless_the_provider_did() {
        let body = Bytes::from_static(
            br#"{"id":"c","choices":[],"usage":{"prompt_tokens":3,"completion_tokens":4}}"#,
        );
        let priced: JsonValue = serde_json::from_slice(&with_stated_cost(body, 1234)).unwrap();
        assert_eq!(priced["usage"]["cost"], serde_json::json!(0.001234));
        let stated = Bytes::from_static(br#"{"usage":{"prompt_tokens":3,"cost":0.5}}"#);
        assert_eq!(with_stated_cost(stated.clone(), 1234), stated);
        let no_usage = Bytes::from_static(br#"{"id":"c"}"#);
        assert_eq!(with_stated_cost(no_usage.clone(), 1234), no_usage);
    }

    #[test]
    fn cache_counts_pass_through_the_hosted_reply_and_do_not_change_the_charge() {
        let rate = test_rate();
        let plain = br#"data: {"model":"m","choices":[],"usage":{"prompt_tokens":1000,"completion_tokens":50}}
"#;
        let with_counts = br#"data: {"model":"m","choices":[],"usage":{"prompt_tokens":1000,"completion_tokens":50,"prompt_tokens_details":{"cached_tokens":0,"cache_write_tokens":0}}}
"#;
        let priced_plain = priced_usage_frame(plain, &rate).unwrap();
        let priced = priced_usage_frame(with_counts, &rate).unwrap();
        let frame: JsonValue =
            serde_json::from_slice(&priced[b"data: ".len()..priced.len() - 1]).unwrap();
        assert_eq!(
            frame["usage"]["prompt_tokens_details"],
            serde_json::json!({"cached_tokens": 0, "cache_write_tokens": 0})
        );
        let cost = |bytes: &[u8]| {
            stated_costs(std::str::from_utf8(bytes).unwrap())
                .first()
                .copied()
        };
        assert!(cost(&priced).is_some());
        assert_eq!(cost(&priced), cost(&priced_plain));
        let usage = extract_usage_and_cost_from_json(&frame).unwrap();
        assert_eq!(
            usage.raw_usage.unwrap()["prompt_tokens_details"]["cached_tokens"],
            0
        );
    }

    #[test]
    fn test_deduplicate_tools() {
        let mut body = serde_json::json!({
            "tools": [
                {"function": {"name": "query_knowledge"}},
                {"function": {"name": "search"}},
                {"function": {"name": "query_knowledge"}},
                {"function": {"name": "search"}}
            ]
        });
        deduplicate_tools(&mut body);
        let tools = body.get("tools").unwrap().as_array().unwrap();
        assert_eq!(tools.len(), 2);
    }

    #[test]
    fn test_deduplicate_flat_responses_tools() {
        let mut body = serde_json::json!({
            "tools": [
                {"type": "function", "name": "query_knowledge"},
                {"type": "function", "name": "search"},
                {"type": "function", "name": "query_knowledge"}
            ]
        });
        deduplicate_tools(&mut body);
        let tools = body.get("tools").unwrap().as_array().unwrap();
        assert_eq!(tools.len(), 2);
    }

    #[test]
    fn test_estimate_payload_tokens_uses_max_output_tokens() {
        let body = serde_json::json!({"input": "hello", "max_output_tokens": 256});
        assert!(estimate_payload_tokens(&body) > 256);
    }

    #[test]
    fn usage_rows_name_a_user_only_for_account_subjects() {
        for (subject, user) in [
            ("user-1", Some("user-1")),
            ("frontend:event-1:run-run-1", None),
            ("frontend:event-1:anonymous-session", None),
            ("sink:sink-1", None),
            ("inbound:event-1", None),
            ("regression:suite-1", None),
            ("", None),
        ] {
            let row = usage_row(
                subject,
                "model",
                10,
                5,
                0,
                12.5,
                Some("app-1"),
                None,
                Some("custom:openai"),
                Some("models.example.com"),
                None,
                None,
                None,
            );
            assert_eq!(row.user_id, Set(user.map(ToOwned::to_owned)), "{subject:?}");
            assert_eq!(row.endpoint, Set(Some("models.example.com".to_owned())));
            assert_eq!(row.price, Set(0));
        }
    }

    impl ChunkObserver for () {
        async fn observe(&mut self, _: &SharedAccum) {}
    }

    const TEXT_EVENT: &[u8] =
        b"data: {\"id\":\"gen-1\",\"choices\":[{\"delta\":{\"content\":\"abcd\"}}]}\n\n";

    /// An upstream that streams forever and records when it is dropped.
    fn endless_upstream(
        dropped: std::sync::Arc<std::sync::atomic::AtomicBool>,
    ) -> impl futures_util::Stream<Item = Result<Bytes, std::io::Error>> + Send {
        struct Flag(std::sync::Arc<std::sync::atomic::AtomicBool>);
        impl Drop for Flag {
            fn drop(&mut self) {
                self.0.store(true, std::sync::atomic::Ordering::SeqCst);
            }
        }
        futures_util::stream::unfold(Flag(dropped), |flag| async move {
            flow_like_types::tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            Some((Ok(Bytes::from_static(TEXT_EVENT)), flag))
        })
    }

    #[test]
    fn streamed_output_counts_generated_text_reasoning_and_tool_arguments() {
        for (event, bytes) in [
            (
                serde_json::json!({"choices":[{"delta":{"role":"assistant","content":"Hello","reasoning":"why"}}]}),
                8,
            ),
            (
                serde_json::json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_1","type":"function","function":{"name":"run","arguments":"{\"a\":1}"}}]}}]}),
                10,
            ),
            (
                serde_json::json!({"type":"response.output_text.delta","delta":"Hi there"}),
                8,
            ),
            (
                serde_json::json!({"type":"response.function_call_arguments.delta","delta":"{}"}),
                2,
            ),
            (
                serde_json::json!({"type":"response.completed","response":{"usage":{"input_tokens":3}}}),
                0,
            ),
            (
                serde_json::json!({"choices":[],"usage":{"prompt_tokens":3}}),
                0,
            ),
        ] {
            assert_eq!(streamed_text_bytes(&event), bytes, "{event}");
        }
        assert_eq!(streamed_tokens(0), 0);
        assert_eq!(streamed_tokens(3), 1);
        assert_eq!(streamed_tokens(400), 100);
    }

    #[test]
    fn an_abandoned_stream_is_charged_its_prompt_estimate_and_streamed_output() {
        let rate = test_rate();
        let accum = StreamingAccum {
            streamed_bytes: 400,
            provider_request_id: Some("gen-1".into()),
            ..Default::default()
        };
        let charge = stream_charge(&accum, Some(&rate), Some(1_000)).unwrap();
        assert_eq!((charge.input, charge.output), (1_000, 100));
        assert_eq!(
            charge.cost_micro,
            rate.known_provider_cost(None, 1_000, 100).unwrap()
        );
        let raw = charge.raw_usage.unwrap();
        assert_eq!(raw["clientDisconnected"], true);
        assert_eq!(raw["inputTokensEstimated"], true);
        assert_eq!(raw["outputTokensEstimated"], true);
        assert_eq!(raw["streamedOutputBytes"], 400);

        let reported = StreamingAccum {
            in_tok: Some(1_200),
            streamed_bytes: 400,
            ..Default::default()
        };
        let charge = stream_charge(&reported, Some(&rate), Some(1_000)).unwrap();
        assert_eq!((charge.input, charge.output), (1_200, 100));
        assert_eq!(charge.raw_usage.unwrap()["inputTokensEstimated"], false);

        let nothing_streamed = StreamingAccum::default();
        let charge = stream_charge(&nothing_streamed, Some(&rate), Some(10)).unwrap();
        assert_eq!((charge.input, charge.output), (10, 0));
    }

    #[test]
    fn a_cut_media_answer_without_usage_keeps_its_reservation() {
        let rate = media_rate();
        let accum: SharedAccum = Default::default();
        for event in [
            serde_json::json!({"choices": [{"delta": {"content": "Here it is."}}]}),
            serde_json::json!({"choices": [{"delta": {"images": [
                {"type": "image_url", "image_url": {"url": "data:image/png;base64,iVBORw0KGgo="}},
            ]}}]}),
        ] {
            process_sse_line(&accum, &format!("data: {event}"));
        }
        let cut = accum.lock().unwrap();
        assert!(cut.streamed_media);
        assert_eq!(stream_charge(&cut, Some(&rate), Some(1_000)), None);

        let reported = StreamingAccum {
            out_tok: Some(1_290),
            streamed_media: true,
            ..Default::default()
        };
        let charge = stream_charge(&reported, Some(&rate), Some(1_000)).unwrap();
        assert_eq!((charge.input, charge.output), (1_000, 1_290));

        let spoken = serde_json::json!({"choices": [{"delta": {"audio": {"data": "AAAA"}}}]});
        assert!(streams_media(&spoken));
        let transcript =
            serde_json::json!({"choices": [{"delta": {"audio": {"transcript": "Hi"}}}]});
        assert!(!streams_media(&transcript));
    }

    #[test]
    fn completed_streams_keep_provider_figures_and_unknown_ones_keep_the_reservation() {
        let rate = test_rate();
        let completed = StreamingAccum {
            in_tok: Some(30),
            out_tok: Some(20),
            raw_usage: Some(serde_json::json!({"prompt_tokens":30})),
            completed: true,
            streamed_bytes: 4_000,
            ..Default::default()
        };
        for abandoned in [None, Some(5_000)] {
            let charge = stream_charge(&completed, Some(&rate), abandoned).unwrap();
            assert_eq!((charge.input, charge.output), (30, 20));
            assert_eq!(
                charge.raw_usage,
                Some(serde_json::json!({"prompt_tokens":30}))
            );
        }
        let incomplete = StreamingAccum {
            streamed_bytes: 400,
            ..Default::default()
        };
        assert_eq!(stream_charge(&incomplete, Some(&rate), None), None);
        assert_eq!(stream_charge(&incomplete, None, Some(1_000)), None);
        let mut unpriced = test_rate();
        unpriced.provider_pricing_available = false;
        assert_eq!(
            stream_charge(&incomplete, Some(&unpriced), Some(1_000)),
            None
        );
    }

    #[tokio::test]
    async fn a_caller_that_hangs_up_drops_the_upstream() {
        use std::sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        };
        let (tx, mut rx) = flow_like_types::tokio::sync::mpsc::channel(16);
        let accum = SharedAccum::default();
        let dropped = Arc::new(AtomicBool::new(false));
        let pump = flow_like_types::tokio::spawn({
            let accum = accum.clone();
            let dropped = dropped.clone();
            async move {
                let mut statement = CostStatement::new(None);
                pump_stream(
                    endless_upstream(dropped),
                    &tx,
                    &accum,
                    &mut statement,
                    None,
                    &mut (),
                )
                .await
            }
        });
        for _ in 0..2 {
            assert_eq!(&rx.recv().await.unwrap().unwrap()[..], TEXT_EVENT);
        }
        drop(rx);
        let end = flow_like_types::tokio::time::timeout(std::time::Duration::from_secs(5), pump)
            .await
            .expect("the pump stops once the caller is gone")
            .unwrap();
        assert_eq!(end, StreamEnd::Abandoned);
        assert!(dropped.load(Ordering::SeqCst));
        let accum = accum.lock().unwrap();
        assert!(accum.streamed_bytes >= 8);
        assert!(!accum.completed);
    }

    #[tokio::test]
    async fn a_worker_cancel_drops_the_upstream_while_the_body_is_still_read() {
        use std::sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        };
        let (tx, mut rx) = flow_like_types::tokio::sync::mpsc::channel(16);
        let accum = SharedAccum::default();
        let dropped = Arc::new(AtomicBool::new(false));
        let cancel = Arc::new(flow_like_types::tokio::sync::Notify::new());
        let pump = flow_like_types::tokio::spawn({
            let dropped = dropped.clone();
            let cancel = cancel.clone();
            async move {
                let mut statement = CostStatement::new(None);
                let end = pump_stream(
                    endless_upstream(dropped),
                    &tx,
                    &accum,
                    &mut statement,
                    Some(&cancel),
                    &mut (),
                )
                .await;
                drop(tx);
                end
            }
        });
        rx.recv().await.unwrap().unwrap();
        cancel.notify_one();
        while rx.recv().await.is_some() {}
        let end = flow_like_types::tokio::time::timeout(std::time::Duration::from_secs(5), pump)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(end, StreamEnd::Abandoned);
        assert!(dropped.load(Ordering::SeqCst));
    }

    #[tokio::test]
    async fn finished_and_failed_streams_forward_everything_they_received() {
        let finished = futures_util::stream::iter([
            Ok::<_, std::io::Error>(Bytes::from_static(TEXT_EVENT)),
            Ok(Bytes::from_static(
                b"data: {\"choices\":[],\"usage\":{\"prompt_tokens\":3,\"completion_tokens\":1}}\n\ndata: [DONE]\n\n",
            )),
        ]);
        let (tx, mut rx) = flow_like_types::tokio::sync::mpsc::channel(16);
        let accum = SharedAccum::default();
        let end = pump_stream(
            finished,
            &tx,
            &accum,
            &mut CostStatement::new(None),
            None,
            &mut (),
        )
        .await;
        drop(tx);
        assert_eq!(end, StreamEnd::Finished);
        let mut body = Vec::new();
        while let Some(chunk) = rx.recv().await {
            body.extend_from_slice(&chunk.unwrap());
        }
        assert!(body.ends_with(b"data: [DONE]\n\n"));
        {
            let snapshot = accum.lock().unwrap();
            assert!(snapshot.completed);
            assert_eq!((snapshot.in_tok, snapshot.out_tok), (Some(3), Some(1)));
        }

        let failed = futures_util::stream::iter([
            Ok(Bytes::from_static(TEXT_EVENT)),
            Err(std::io::Error::other("reset")),
        ]);
        let (tx, mut rx) = flow_like_types::tokio::sync::mpsc::channel(16);
        let end = pump_stream(
            failed,
            &tx,
            &SharedAccum::default(),
            &mut CostStatement::new(None),
            None,
            &mut (),
        )
        .await;
        drop(tx);
        assert_eq!(end, StreamEnd::Failed);
        let mut body = Vec::new();
        while let Some(chunk) = rx.recv().await {
            body.extend_from_slice(&chunk.unwrap());
        }
        assert!(String::from_utf8_lossy(&body).contains("upstream_stream_error"));
    }

    /// reqwest reports a request timeout that elapses mid-body as "error decoding response
    /// body"; the caller is told it was the time limit, which asking again would hit as well.
    #[tokio::test]
    async fn a_reply_cut_by_the_request_time_limit_says_so() {
        use flow_like_types::tokio::{
            io::{AsyncReadExt, AsyncWriteExt},
            net::TcpListener,
            time::{Duration, sleep},
        };
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        flow_like_types::tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            let mut chunk = [0; 1024];
            while !request.windows(4).any(|window| window == b"\r\n\r\n") {
                let read = socket.read(&mut chunk).await.unwrap();
                request.extend_from_slice(&chunk[..read]);
            }
            socket
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n")
                .await
                .unwrap();
            let frame = format!(
                "{:x}\r\n{}\r\n",
                TEXT_EVENT.len(),
                String::from_utf8_lossy(TEXT_EVENT)
            );
            socket.write_all(frame.as_bytes()).await.unwrap();
            sleep(Duration::from_secs(10)).await;
        });
        let response = flow_like_types::reqwest::Client::new()
            .post(format!("http://{address}/v1/chat/completions"))
            .timeout(Duration::from_millis(500))
            .body("{}")
            .send()
            .await
            .unwrap();
        let (tx, mut rx) = flow_like_types::tokio::sync::mpsc::channel(16);
        let end = pump_stream(
            response.bytes_stream(),
            &tx,
            &SharedAccum::default(),
            &mut CostStatement::new(None),
            None,
            &mut (),
        )
        .await;
        drop(tx);
        assert_eq!(end, StreamEnd::Failed);
        let mut body = Vec::new();
        while let Some(chunk) = rx.recv().await {
            body.extend_from_slice(&chunk.unwrap());
        }
        let body = String::from_utf8_lossy(&body);
        assert!(body.starts_with(std::str::from_utf8(TEXT_EVENT).unwrap()));
        assert!(body.contains("\"type\":\"upstream_time_limit\""), "{body}");
    }

    /// The provider side of an abandoned stream sees its connection closed, which is what
    /// stops generation.
    #[tokio::test]
    async fn abandoning_a_relayed_stream_closes_the_provider_connection() {
        use flow_like_types::tokio::{
            io::{AsyncReadExt, AsyncWriteExt},
            net::TcpListener,
            time::{Duration, sleep, timeout},
        };
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let provider = flow_like_types::tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            let mut chunk = [0; 1024];
            while !request.windows(4).any(|window| window == b"\r\n\r\n") {
                let read = socket.read(&mut chunk).await.unwrap();
                request.extend_from_slice(&chunk[..read]);
            }
            let (mut reader, mut writer) = socket.into_split();
            writer
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\n\r\n")
                .await
                .unwrap();
            let frame = format!(
                "{:x}\r\n{}\r\n",
                TEXT_EVENT.len(),
                String::from_utf8_lossy(TEXT_EVENT)
            );
            let mut sent = 0usize;
            loop {
                flow_like_types::tokio::select! {
                    read = reader.read(&mut chunk) => {
                        if matches!(read, Ok(0) | Err(_)) {
                            return sent;
                        }
                    }
                    () = sleep(Duration::from_millis(10)) => {
                        if writer.write_all(frame.as_bytes()).await.is_err() {
                            return sent;
                        }
                        sent += 1;
                    }
                }
            }
        });
        let response = flow_like_types::reqwest::Client::new()
            .post(format!("http://{address}/v1/chat/completions"))
            .body("{}")
            .send()
            .await
            .unwrap();
        let (tx, mut rx) = flow_like_types::tokio::sync::mpsc::channel(16);
        let pump = flow_like_types::tokio::spawn(async move {
            pump_stream(
                response.bytes_stream(),
                &tx,
                &SharedAccum::default(),
                &mut CostStatement::new(None),
                None,
                &mut (),
            )
            .await
        });
        for _ in 0..3 {
            rx.recv().await.unwrap().unwrap();
        }
        drop(rx);
        assert_eq!(pump.await.unwrap(), StreamEnd::Abandoned);
        let sent = timeout(Duration::from_secs(5), provider)
            .await
            .expect("the provider sees its connection close")
            .unwrap();
        assert!(sent >= 3);
    }
}
