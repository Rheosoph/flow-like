#![allow(clippy::too_many_arguments)]

//! Shared plumbing for the hosted model proxy.
//!
//! Chat, Responses, and System One share catalog authority, tier enforcement,
//! and usage accounting. Each surface keeps its own request contract and limits.

use crate::entity::llm_usage_tracking;
use crate::{
    entity::bit,
    error::ApiError,
    execution::subject::account_user_id,
    middleware::jwt::{AppUser, ExecutorUse},
    state::AppState,
    usage_accounting::{
        HostedRateSnapshot, UsageInvocationSettlement, UsageInvocationStart,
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
        || obj.get("audio").is_some()
        || obj.get("web_search_options").is_some()
        || obj.get("prediction").is_some()
        || obj
            .get("service_tier")
            .and_then(JsonValue::as_str)
            .is_some_and(|tier| !matches!(tier, "default" | "auto"))
        || obj
            .get("modalities")
            .and_then(JsonValue::as_array)
            .is_some_and(|modalities| modalities.iter().any(|mode| mode.as_str() != Some("text")))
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
    if *provider == HostedProvider::OpenRouter && rate.provider_pricing_available {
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
    let hidden_input = body.get("previous_response_id").is_some()
        || body.get("conversation").is_some()
        || String::from_utf8_lossy(&serialized).contains("image")
        || String::from_utf8_lossy(&serialized).contains("audio")
        || String::from_utf8_lossy(&serialized).contains("file");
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
        rate.provider_cost(input, output),
    ))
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
            Self::Azure if endpoint.ends_with("/openai") => format!("{endpoint}/v1/{path}"),
            Self::Azure => format!("{endpoint}/openai/v1/{path}"),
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

pub(crate) async fn resolve_usage_context(
    state: &AppState,
    user: &AppUser,
    headers: &HeaderMap,
) -> Result<UsageRequestContext, ApiError> {
    if let AppUser::Executor(executor) = user {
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
                    user.execution_app_permission(&executor.app_id, state, ExecutorUse::Read)
                        .await?;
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
    completed: bool,
}

#[derive(Clone, Debug, Default)]
pub(super) struct ProviderUsageSnapshot {
    pub(super) in_tok: Option<i64>,
    pub(super) out_tok: Option<i64>,
    pub(super) cost_micro: Option<i64>,
    pub(super) provider_request_id: Option<String>,
    pub(super) raw_usage: Option<JsonValue>,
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
        })
    } else {
        None
    }
}

#[cfg(test)]
pub(super) fn estimate_payload_tokens(body: &JsonValue) -> i64 {
    use crate::usage_accounting::estimate_text_tokens;
    fn collect_string_tokens(value: &JsonValue) -> i64 {
        match value {
            JsonValue::String(text) => estimate_text_tokens(text),
            JsonValue::Array(items) => items.iter().map(collect_string_tokens).sum(),
            JsonValue::Object(map) => map.values().map(collect_string_tokens).sum(),
            _ => 0,
        }
    }

    let prompt_tokens = collect_string_tokens(body);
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
    if let Ok(json) = serde_json::from_str::<JsonValue>(data)
        && let Some(snapshot) = extract_usage_and_cost_from_json(&json)
    {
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

async fn persist_stream_provider_id(
    state: &AppState,
    invocation_id: Option<&str>,
    accum: &std::sync::Arc<std::sync::Mutex<StreamingAccum>>,
    saved: &mut Option<String>,
) {
    let id = accum.lock().unwrap().provider_request_id.clone();
    if id != *saved
        && let Some(id) = id
    {
        match record_provider_request_id(state, invocation_id, &id).await {
            Ok(()) => *saved = Some(id),
            Err(error) => tracing::warn!(%error, "Unable to persist hosted provider request ID"),
        }
    }
}

async fn resolved_provider_cost(
    state: &AppState,
    invocation_id: Option<&str>,
    input: Option<i64>,
    output: Option<i64>,
    reported_cost: Option<i64>,
) -> Option<i64> {
    if let Some(cost) = reported_cost.filter(|cost| *cost >= 0) {
        return Some(cost);
    }
    let (Some(input), Some(output), Some(id)) = (input, output, invocation_id) else {
        return None;
    };
    let row = crate::entity::usage_invocation::Entity::find_by_id(id)
        .one(&state.db)
        .await
        .ok()??;
    let rate: HostedRateSnapshot =
        serde_json::from_value(row.raw_usage?.get("accounting")?.clone()).ok()?;
    rate.known_provider_cost(input, output)
}

async fn finalize_llm_usage(
    state: &AppState,
    user_sub: &str,
    model_id: &str,
    usage_context: &UsageRequestContext,
    provider: &str,
    endpoint: &str,
    invocation_id: Option<&str>,
    accum: &std::sync::Arc<std::sync::Mutex<StreamingAccum>>,
    latency_ms: f64,
) {
    let (in_tok, out_tok, cost_micro, provider_request_id, raw_usage) = {
        let a = accum.lock().unwrap();
        (
            a.in_tok,
            a.out_tok,
            a.cost_micro,
            a.provider_request_id.clone(),
            a.raw_usage.clone(),
        )
    };

    let completed = accum.lock().unwrap().completed;
    let cost_micro = if completed {
        resolved_provider_cost(state, invocation_id, in_tok, out_tok, cost_micro).await
    } else {
        None
    };
    if cost_micro.is_none() {
        if let Err(e) = settle_hosted_usage_invocation(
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
        return;
    }

    if let Err(e) = track_llm_usage(
        state,
        user_sub,
        model_id,
        in_tok.unwrap_or(0),
        out_tok.unwrap_or(0),
        cost_micro.unwrap_or(0),
        latency_ms,
        usage_context.app_id.as_deref(),
        usage_context.technical_user_id.as_deref(),
        Some(provider),
        Some(endpoint),
        invocation_id,
        provider_request_id.as_deref(),
        raw_usage,
        crate::usage_accounting::STATUS_COMPLETED,
    )
    .await
    {
        tracing::warn!(error=%e, "Failed to track LLM usage");
    }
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

    let accum = std::sync::Arc::new(std::sync::Mutex::new(StreamingAccum::default()));

    if llm_stream_background_drain_enabled() {
        let (tx, mut rx) =
            flow_like_types::tokio::sync::mpsc::channel::<Result<Bytes, Infallible>>(16);
        let accum_task = accum.clone();
        let invocation_id_task = invocation_id.clone();

        flow_like_types::tokio::spawn(async move {
            let mut upstream = resp.bytes_stream();
            let mut client_disconnected = false;
            let mut saved_provider_id = None;
            let mut sse_buf: Vec<u8> = Vec::new();

            while let Some(chunk) = upstream.next().await {
                match chunk {
                    Ok(chunk_bytes) => {
                        parse_sse_bytes(&accum_task, &mut sse_buf, &chunk_bytes, false);
                        persist_stream_provider_id(
                            &state,
                            invocation_id_task.as_deref(),
                            &accum_task,
                            &mut saved_provider_id,
                        )
                        .await;
                        if !client_disconnected && tx.send(Ok(chunk_bytes)).await.is_err() {
                            client_disconnected = true;
                        }
                    }
                    Err(error) => {
                        // Ending the body silently here would make a truncated
                        // answer indistinguishable from a completed one — emit
                        // an in-band error frame the client can classify.
                        tracing::error!(error=%error, "Error reading upstream stream");
                        let frame = format!(
                            "data: {}\n\n",
                            flow_like_types::json::json!({
                                "error": {
                                    "message": format!("Upstream stream failed mid-response: {error}"),
                                    "type": "upstream_stream_error"
                                }
                            })
                        );
                        let _ = tx.send(Ok(Bytes::from(frame))).await;
                        break;
                    }
                }
            }
            parse_sse_bytes(&accum_task, &mut sse_buf, &[], true);

            let latency_ms = started_at.elapsed().as_secs_f64() * 1000.0;
            finalize_llm_usage(
                &state,
                &user_sub,
                &model_id,
                &usage_context,
                &provider,
                &endpoint,
                invocation_id_task.as_deref(),
                &accum_task,
                latency_ms,
            )
            .await;
        });

        let body_stream = async_stream::stream! {
            while let Some(item) = rx.recv().await {
                yield item;
            }
        };
        let body = passthrough_byte_stream(body_stream);
        return Ok(builder.body(body).unwrap());
    }

    let accum_stream = accum.clone();
    let body_stream = async_stream::stream! {
        let mut upstream = resp.bytes_stream();
        let mut sse_buf: Vec<u8> = Vec::new();
        let mut saved_provider_id = None;

        while let Some(chunk) = upstream.next().await {
            match chunk {
                Ok(chunk_bytes) => {
                    parse_sse_bytes(&accum_stream, &mut sse_buf, &chunk_bytes, false);
                    persist_stream_provider_id(&state, invocation_id.as_deref(), &accum_stream, &mut saved_provider_id).await;
                    yield Ok(chunk_bytes);
                }
                Err(error) => {
                    // Ending the body silently here would make a truncated
                    // answer indistinguishable from a completed one — emit an
                    // in-band error frame the client can classify.
                    tracing::error!(error=%error, "Error reading upstream stream");
                    let frame = format!(
                        "data: {}\n\n",
                        flow_like_types::json::json!({
                            "error": {
                                "message": format!("Upstream stream failed mid-response: {error}"),
                                "type": "upstream_stream_error"
                            }
                        })
                    );
                    yield Ok(Bytes::from(frame));
                    break;
                }
            }
        }
        parse_sse_bytes(&accum_stream, &mut sse_buf, &[], true);

        let latency_ms = started_at.elapsed().as_secs_f64() * 1000.0;
        finalize_llm_usage(
            &state,
            &user_sub,
            &model_id,
            &usage_context,
            &provider,
            &endpoint,
            invocation_id.as_deref(),
            &accum_stream,
            latency_ms,
        )
        .await;
    };
    let body = passthrough_byte_stream(body_stream);
    Ok(builder.body(body).unwrap())
}

fn llm_stream_background_drain_enabled() -> bool {
    !super::hosted_worker::enabled()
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
    let cost = if let Some(usage) = &usage {
        resolved_provider_cost(
            state,
            invocation_id,
            usage.in_tok,
            usage.out_tok,
            usage.cost_micro,
        )
        .await
    } else {
        None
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
        handle_streaming(
            request_builder,
            state,
            user_sub,
            upstream_model_id,
            usage_context,
            provider_label,
            url,
            invocation_id,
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
}
