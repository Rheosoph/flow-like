pub mod local;
pub mod mlx;
pub mod mlx_pack;

use super::{
    device::{self, ModelEndpoint},
    factory_cache::{FactoryCache, MODEL_IDLE_TTL},
    media::{MediaLinks, MediaReader, OwnStorage, RemoteMediaModel, runs_on_users_machine},
};
use crate::{
    bit::Bit,
    flow::execution::ExecutionEnvironment,
    state::{CompletionModelCapabilities, FlowLikeState},
    utils::execute::RuntimeLocator,
};
use flow_like_model_provider::egress::ProviderEgress;
use flow_like_model_provider::llm::custom::{self, AmbientCredentials};
use flow_like_model_provider::llm::external::{self, ExternalProvider};
use flow_like_model_provider::llm::{
    ModelLogic, anthropic::AnthropicModel, cohere::CohereModel, deepseek::DeepseekModel,
    galadriel::GaladrielModel, gemini::GeminiModel, groq::GroqModel, huggingface::HuggingfaceModel,
    hyperbolic::HyperbolicModel, llamacpp::LlamaCppModel, lmstudio::LMStudioModel, mira::MiraModel,
    mistral::MistralModel, moonshot::MoonshotModel, ollama::OllamaModel, openai::OpenAIModel,
    openrouter::OpenRouterModel, perplexity::PerplexityModel, together::TogetherModel,
    vertex::VertexModel, voyageai::VoyageAIModel, xai::XAIModel,
};
use flow_like_model_provider::provider::{ModelApiSurface, ModelProvider, is_hosted_provider_name};
use flow_like_types::{
    Result, json,
    tokio::{sync::Mutex as AsyncMutex, time::interval},
};
use local::LocalModel;
use mlx::MlxModel;
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    sync::{Arc, LazyLock},
    time::{Duration, Instant},
};

/// Local engines load one at a time, so each llama-server's `--fit on` sizes its GPU offload
/// against the memory the engines loaded before it hold.
pub(crate) static LOCAL_ENGINE_LOADS: LazyLock<AsyncMutex<()>> = LazyLock::new(AsyncMutex::default);

#[derive(Serialize, Deserialize, Debug, Clone, Hash, PartialEq, Eq)]
pub struct ExecutionSettings {
    pub gpu_mode: bool,
    pub max_context_size: usize,
}

pub const DEFAULT_MAX_CONTEXT_SIZE: usize = 32_000;

impl Default for ExecutionSettings {
    fn default() -> Self {
        ExecutionSettings::new()
    }
}

impl ExecutionSettings {
    pub fn new() -> Self {
        Self {
            gpu_mode: true,
            max_context_size: DEFAULT_MAX_CONTEXT_SIZE,
        }
    }
}

/// A cached client only serves the token or authorizer in its key, so the TTL only bounds how
/// long an idle client keeps its connections and its credential in memory.
const HOSTED_MODEL_TTL: Duration = Duration::from_secs(240);
const HOSTED_MODEL_CAPACITY: u64 = 1_024;

/// A hosted proxy client and the authorizer it was built for. Holding the authorizer keeps
/// its address, which is part of the cache key, from being reused while the entry lives.
#[derive(Clone)]
struct HostedModel {
    model: Arc<dyn ModelLogic>,
    _authorizer: Option<Arc<dyn flow_like_types::authorization::RequestAuthorizer>>,
}

/// Every input of a hosted client is in its key: the proxy endpoint, the usage headers, the
/// snapshot token when there is no authorizer, and the authorizer's identity. A refreshed
/// token or another caller's credential therefore never reaches an existing client.
fn hosted_model_key(
    hosted_type: &str,
    provider: &ModelProvider,
    upstream_model: Option<&str>,
    routes_to_claude: bool,
    authorizer: Option<&Arc<dyn flow_like_types::authorization::RequestAuthorizer>>,
) -> String {
    let params: Option<std::collections::BTreeMap<_, _>> = provider
        .params
        .as_ref()
        .map(|params| params.iter().collect());
    let inputs = json::to_vec(&(
        hosted_type,
        &provider.provider_name,
        &provider.model_id,
        &provider.version,
        provider.api_surface_or_default().as_str(),
        upstream_model,
        routes_to_claude,
        params,
    ))
    .unwrap_or_default();
    let inputs = blake3::hash(&inputs).to_hex();
    let authority = authorizer.map_or(0, |authorizer| {
        Arc::as_ptr(authorizer).cast::<()>() as usize
    });
    format!(
        "{}#{}#{authority:x}",
        provider.model_id.as_deref().unwrap_or_default(),
        &inputs[..32]
    )
}

/// Shared by every run without an outer lock: builds of one cache key coalesce, builds of other
/// keys proceed in parallel, so a cold start or an unlock prompt never stalls unrelated models.
pub struct ModelFactory {
    models: FactoryCache<dyn ModelLogic>,
    /// Rounds of one turn reuse a hosted client and with it its connections and TLS sessions.
    hosted_models: moka::sync::Cache<String, HostedModel>,
    pub(super) systemone_models:
        FactoryCache<dyn flow_like_model_provider::systemone::SystemOneModelLogic>,
    pub(super) execution_settings: RwLock<ExecutionSettings>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ModelUsageContext {
    pub app_id: Option<String>,
    pub run_id: Option<String>,
    pub api_base_url: Option<String>,
}

/// A server-side state never lends the host process's own cloud identity to a Bit.
fn ambient_credentials(app_state: &FlowLikeState) -> AmbientCredentials {
    if app_state.execution_environment == ExecutionEnvironment::Server {
        AmbientCredentials::Forbidden
    } else {
        AmbientCredentials::Allowed
    }
}

/// The stores that hold the files a run's media links name: the app's, the user's and the
/// temporary one.
async fn file_stores(
    app_state: &FlowLikeState,
) -> Vec<flow_like_storage::files::store::FlowLikeStore> {
    let config = app_state.config.read().await;
    let stores = &config.stores;
    [
        &stores.app_storage_store,
        &stores.user_store,
        &stores.temporary_store,
    ]
    .into_iter()
    .flatten()
    .cloned()
    .collect()
}

/// The app's storage on the user's own machine, the only files whose desktop asset links a model
/// call reads.
async fn local_storage_roots(app_state: &FlowLikeState) -> Vec<std::path::PathBuf> {
    if !runs_on_users_machine(app_state.execution_environment) {
        return Vec::new();
    }
    file_stores(app_state)
        .await
        .iter()
        .filter_map(|store| match store {
            flow_like_storage::files::store::FlowLikeStore::Local(store) => store
                .directory_to_filesystem(&flow_like_storage::Path::from(""))
                .ok(),
            _ => None,
        })
        .collect()
}

/// The object store of a server run's storage credentials, whose links a model call fetches
/// even when the store is internal or serves plain HTTP.
async fn own_storage(app_state: &FlowLikeState) -> OwnStorage {
    if app_state.execution_environment != ExecutionEnvironment::Server {
        return OwnStorage::default();
    }
    OwnStorage::signed_by(file_stores(app_state).await).await
}

/// The GETs a direct model call of `app_state` makes for the media links it reads: its own store
/// as it is, and every other host as the state's egress policy allows.
pub async fn media_links(app_state: &FlowLikeState) -> MediaLinks {
    MediaLinks::new(
        app_state.execution_environment,
        own_storage(app_state).await,
        app_state.model_egress,
    )
}

/// The secret-free view of a private Bit that a server run receives: at most its model id.
fn holds_only_model_id(provider: &ModelProvider) -> bool {
    provider
        .params
        .as_ref()
        .is_none_or(|params| params.keys().all(|key| key == "model_id"))
}

/// A rotated key takes effect at once, a client confined to one egress mode never serves
/// another, and a Bit that copies another's id and revision never receives its client.
fn custom_model_key(bit: &Bit, egress: ProviderEgress) -> String {
    let parameters = json::to_vec(&bit.parameters).unwrap_or_default();
    let parameters = blake3::hash(&parameters).to_hex();
    format!(
        "{}@{}#{egress:?}#{}",
        bit.id,
        bit.updated,
        &parameters[..32]
    )
}

fn insert_usage_headers(
    params: &mut HashMap<String, flow_like_types::Value>,
    usage_context: Option<&ModelUsageContext>,
) {
    // Hosted proxy headers must come only from the trusted execution context.
    // Bit metadata is admin-controlled and must not override Authorization or
    // inject other headers into the authenticated proxy request.
    let mut headers = json::Map::new();

    if let Some(usage_context) = usage_context {
        if let Some(app_id) = usage_context
            .app_id
            .as_deref()
            .map(str::trim)
            .filter(|app_id| !app_id.is_empty())
        {
            headers.insert(
                "x-flow-like-app-id".to_string(),
                flow_like_types::Value::String(app_id.to_string()),
            );
        }

        if let Some(run_id) = usage_context
            .run_id
            .as_deref()
            .map(str::trim)
            .filter(|run_id| !run_id.is_empty())
        {
            headers.insert(
                "x-flow-like-run-id".to_string(),
                flow_like_types::Value::String(run_id.to_string()),
            );
        }
    }

    if headers.is_empty() {
        params.remove("headers");
    } else {
        params.insert(
            "headers".to_string(),
            flow_like_types::Value::Object(headers),
        );
    }
}

/// Surface for a directly reachable OpenAI-compatible endpoint.
///
/// Rig's OpenAI client has always defaulted to the Responses API for `openai`,
/// `azure` and `custom:openai` Bits, so an undeclared surface keeps that. Only
/// gateways that cannot serve `/responses` need the explicit declaration.
fn direct_openai_surface(
    model_provider: &flow_like_model_provider::provider::ModelProvider,
) -> ModelApiSurface {
    model_provider
        .api_surface
        .unwrap_or(ModelApiSurface::Responses)
}

fn ensure_hosted_proxy_endpoint(
    params: &mut HashMap<String, flow_like_types::Value>,
    api_base_url: &str,
) {
    let api_base_url =
        flow_like_model_provider::embedding::proxy_config::normalize_base_url(api_base_url)
            .unwrap_or_default();
    let endpoint = if api_base_url.ends_with("/api/v1") {
        api_base_url
    } else {
        format!("{api_base_url}/api/v1")
    };
    params.insert(
        "endpoint".to_string(),
        flow_like_types::Value::String(endpoint),
    );
}

/// Why this host cannot run a Local or MLX Bit. When the runtime's executable is all the host
/// lacks, the refusal names that runtime and where the host looks for it.
async fn local_runtime_refusal(
    bit: &Bit,
    app_state: &Arc<FlowLikeState>,
) -> flow_like_types::Error {
    let installable = FlowLikeState::installable_completion_runtimes(app_state).await;
    runtime_refusal(bit, installable, &app_state.runtime_locator)
}

fn runtime_refusal(
    bit: &Bit,
    installable: CompletionModelCapabilities,
    locator: &RuntimeLocator,
) -> flow_like_types::Error {
    if bit.is_mlx_model() {
        if installable.mlx
            && let Err(missing) = locator.installed_mlx_service()
        {
            return flow_like_types::anyhow!(
                "MLX model {} cannot execute on this host: {missing}",
                bit.id
            );
        }
        return flow_like_types::anyhow!(
            "MLX model {} cannot execute on this host; it requires local ML, a local Bit store, and supported Apple-silicon hardware",
            bit.id
        );
    }
    if installable.local_server
        && let Err(missing) = locator.installed_llama_server()
    {
        return flow_like_types::anyhow!("Model {} cannot execute on this host: {missing}", bit.id);
    }
    flow_like_types::anyhow!(
        "Model {} cannot execute on this host; local llama-server models require local ML, a local Bit store, and a non-mobile target",
        bit.id
    )
}

impl Default for ModelFactory {
    fn default() -> Self {
        Self::new()
    }
}

impl ModelFactory {
    pub fn new() -> Self {
        Self {
            models: FactoryCache::default(),
            hosted_models: moka::sync::Cache::builder()
                .max_capacity(HOSTED_MODEL_CAPACITY)
                .time_to_live(HOSTED_MODEL_TTL)
                .build(),
            systemone_models: FactoryCache::default(),
            execution_settings: RwLock::new(ExecutionSettings::new()),
        }
    }

    pub fn set_execution_settings(&self, settings: ExecutionSettings) {
        *self.execution_settings.write() = settings;
    }

    /// The Bit's context window within the configured local limit; `None` when the Bit
    /// declares none.
    fn local_context_window(&self, bit: &Bit) -> Option<u32> {
        let limit = match self.execution_settings.read().max_context_size {
            0 => DEFAULT_MAX_CONTEXT_SIZE,
            size => size,
        };
        let limit = u32::try_from(limit).unwrap_or(u32::MAX);
        bit.try_to_context_length()
            .filter(|length| *length > 0)
            .map(|length| length.min(limit))
    }

    /// Ollama loads a model with the context its request names and reloads it for another one,
    /// so every request of an Ollama Bit names the Bit's context window. A Bit's own `num_ctx`
    /// wins.
    fn with_ollama_context(&self, bit: &Bit, mut provider: ModelProvider) -> ModelProvider {
        if !matches!(provider.provider_name.as_str(), "ollama" | "custom:ollama") {
            return provider;
        }
        if let Some(window) = self.local_context_window(bit) {
            provider
                .params
                .get_or_insert_default()
                .entry("num_ctx".to_string())
                .or_insert_with(|| flow_like_types::Value::from(window));
        }
        provider
    }

    async fn build_standard_model(
        &self,
        bit: &Bit,
        provider: &str,
        model_provider: &ModelProvider,
        provider_config: &flow_like_model_provider::provider::ModelProviderConfiguration,
    ) -> Result<Arc<dyn ModelLogic>> {
        self.models
            .get_or_build(&bit.id, || {
                Self::standard_model(provider, model_provider, provider_config)
            })
            .await
    }

    #[allow(clippy::cognitive_complexity)]
    async fn standard_model(
        provider: &str,
        model_provider: &ModelProvider,
        provider_config: &flow_like_model_provider::provider::ModelProviderConfiguration,
    ) -> Result<Arc<dyn ModelLogic>> {
        let model: Arc<dyn ModelLogic> = match provider {
            "azure" | "openai" => Arc::new(
                OpenAIModel::new(model_provider, provider_config)
                    .await?
                    .with_api_surface(direct_openai_surface(model_provider)),
            ),
            "anthropic" => Arc::new(AnthropicModel::new(model_provider, provider_config).await?),
            "gemini" => Arc::new(GeminiModel::new(model_provider, provider_config).await?),
            "huggingface" => {
                Arc::new(HuggingfaceModel::new(model_provider, provider_config).await?)
            }
            "cohere" => Arc::new(CohereModel::new(model_provider, provider_config).await?),
            "perplexity" => Arc::new(PerplexityModel::new(model_provider, provider_config).await?),
            "groq" => Arc::new(GroqModel::new(model_provider, provider_config).await?),
            "deepseek" => Arc::new(DeepseekModel::new(model_provider, provider_config).await?),
            "mistral" => Arc::new(MistralModel::new(model_provider, provider_config).await?),
            "together" => Arc::new(TogetherModel::new(model_provider, provider_config).await?),
            "openrouter" => Arc::new(OpenRouterModel::new(model_provider, provider_config).await?),
            "voyageai" => Arc::new(VoyageAIModel::new(model_provider, provider_config).await?),
            "ollama" => Arc::new(OllamaModel::new(model_provider, provider_config).await?),
            "lmstudio" => {
                Arc::new(LMStudioModel::from_provider(model_provider, ProviderEgress::Open).await?)
            }
            "llama.cpp" | "llamacpp" => {
                Arc::new(LlamaCppModel::from_provider(model_provider).await?)
            }
            "hyperbolic" => Arc::new(HyperbolicModel::new(model_provider, provider_config).await?),
            "moonshot" => Arc::new(MoonshotModel::new(model_provider, provider_config).await?),
            "galadriel" => Arc::new(GaladrielModel::new(model_provider, provider_config).await?),
            "mira" => Arc::new(MiraModel::new(model_provider, provider_config).await?),
            "xai" => Arc::new(XAIModel::new(model_provider, provider_config).await?),
            "vertex" => Arc::new(VertexModel::new(model_provider, provider_config).await?),
            _ => {
                return Err(flow_like_types::anyhow!(
                    "Unsupported standard provider: {}",
                    provider
                ));
            }
        };
        Ok(model)
    }

    /// The ambient check runs before the cache lookup, so a client built where the
    /// host's identity was allowed is never handed to a state that forbids it.
    async fn build_custom_model(
        &self,
        bit: &Bit,
        provider: &str,
        model_provider: &ModelProvider,
        ambient: AmbientCredentials,
        egress: ProviderEgress,
    ) -> Result<Arc<dyn ModelLogic>> {
        custom::ensure_no_ambient_credentials(provider, model_provider, ambient)?;
        self.models
            .get_or_build(&custom_model_key(bit, egress), || {
                custom::build(provider, model_provider, egress, ambient)
            })
            .await
    }

    /// A `custom:*` Bit. A server run reaches the private Bits of its profile only through the
    /// relay, subscriptions sign in on the owner's desktop, and any other Bit carries its key.
    async fn build_private_model(
        &self,
        bit: &Bit,
        provider: &str,
        model_provider: &ModelProvider,
        app_state: &Arc<FlowLikeState>,
    ) -> Result<Arc<dyn ModelLogic>> {
        if let Some(relay) = app_state
            .custom_bit_relay
            .as_ref()
            .filter(|relay| relay.serves(bit))
        {
            return relay.chat_model(bit);
        }
        if let Some(kind) = ExternalProvider::from_provider_name(provider) {
            if app_state.execution_environment == ExecutionEnvironment::Server
                && holds_only_model_id(model_provider)
            {
                return Err(flow_like_types::anyhow!(
                    "{} runs on desktop only",
                    kind.label()
                ));
            }
            let capabilities = FlowLikeState::completion_model_capabilities(app_state).await;
            return external::build(model_provider, capabilities.local_credentials).await;
        }
        self.build_custom_model(
            bit,
            provider,
            model_provider,
            ambient_credentials(app_state),
            app_state.model_egress,
        )
        .await
    }

    /// MLX and Local GGUF Bits run in a runtime this host starts: the MLX bridge or a
    /// llama-server sidecar.
    async fn build_local_runtime_model(
        &self,
        bit: &Bit,
        app_state: Arc<FlowLikeState>,
    ) -> Result<Arc<dyn ModelLogic>> {
        let capabilities = FlowLikeState::completion_model_capabilities(&app_state).await;
        let settings = self.execution_settings.read().clone();
        if bit.is_mlx_model() {
            if !capabilities.mlx {
                return Err(local_runtime_refusal(bit, &app_state).await);
            }
            return self
                .models
                .get_or_build(&bit.mlx_runtime_model_cache_key()?, || async {
                    MlxModel::new(bit, app_state.clone(), &settings)
                        .await
                        .map(|model| model as Arc<dyn ModelLogic>)
                })
                .await;
        }

        if !capabilities.local_server {
            return Err(local_runtime_refusal(bit, &app_state).await);
        }
        self.models
            .get_or_build(&bit.runtime_model_cache_key(), || async {
                LocalModel::new(bit, app_state.clone(), &settings)
                    .await
                    .map(|model| model as Arc<dyn ModelLogic>)
            })
            .await
    }

    /// An OpenAI chat-completions client for a model served elsewhere, cached per endpoint.
    async fn build_endpoint_model(&self, endpoint: ModelEndpoint) -> Result<Arc<dyn ModelLogic>> {
        self.models
            .get_or_build(&endpoint.cache_key(), || async {
                let provider = ModelProvider {
                    provider_name: "openai".to_string(),
                    model_id: Some(endpoint.model.clone()),
                    version: None,
                    api_surface: Some(ModelApiSurface::ChatCompletions),
                    params: Some(HashMap::from([
                        (
                            "api_key".to_string(),
                            flow_like_types::Value::String(endpoint.bearer.clone()),
                        ),
                        (
                            "endpoint".to_string(),
                            flow_like_types::Value::String(
                                endpoint.base_url.trim_end_matches('/').to_string(),
                            ),
                        ),
                        (
                            "model_id".to_string(),
                            flow_like_types::Value::String(endpoint.model.clone()),
                        ),
                    ])),
                };
                let model = OpenAIModel::from_provider_with_surface(
                    &provider,
                    ModelApiSurface::ChatCompletions,
                )
                .await?;
                Ok(Arc::new(model) as Arc<dyn ModelLogic>)
            })
            .await
    }

    /// Wraps every model except MLX in [`RemoteMediaModel`], outside the cache, so fetches use
    /// the caller's execution environment and `invoke` and agents alike send media the way the
    /// provider's client, API surface and endpoint read it. A server run also fetches the links
    /// into the object store of its storage credentials.
    /// A private Bit behind the relay carries links as the run holds them, and the API resolves
    /// them for the provider; only the media of a host that is neither public nor the run's
    /// storage is sent inline from here.
    /// MLX hands out its cached runtime itself, whose identity `mlx_e2e` asserts.
    pub async fn build(
        &self,
        bit: &Bit,
        app_state: Arc<FlowLikeState>,
        access_token: Option<String>,
        usage_context: Option<ModelUsageContext>,
    ) -> Result<Arc<dyn ModelLogic>> {
        if bit.bit_type == crate::bit::BitTypes::SystemOne
            || bit
                .try_to_provider()
                .is_some_and(|provider| provider.api_surface == Some(ModelApiSurface::SystemOne))
        {
            return Err(flow_like_types::anyhow!(
                "SystemOne Bits answer typed questions. Use the Invoke SystemOne node instead of chat."
            ));
        }
        let relayed = app_state
            .custom_bit_relay
            .as_ref()
            .is_some_and(|relay| relay.serves(bit));
        let model = self
            .build_inner(bit, app_state.clone(), access_token, usage_context)
            .await?;
        if bit.is_mlx_model() {
            return Ok(model);
        }
        let Some(provider) = bit.try_to_provider() else {
            return Ok(model);
        };
        let reader = MediaReader::for_provider(&provider);
        if relayed {
            return Ok(Arc::new(RemoteMediaModel::relayed(
                model,
                app_state.execution_environment,
                reader,
                own_storage(&app_state).await,
            )));
        }
        Ok(Arc::new(RemoteMediaModel::confined(
            model,
            app_state.execution_environment,
            reader,
            local_storage_roots(&app_state).await,
            own_storage(&app_state).await,
            app_state.model_egress,
        )))
    }

    #[allow(clippy::cognitive_complexity)]
    #[allow(clippy::too_many_lines)]
    async fn build_inner(
        &self,
        bit: &Bit,
        app_state: Arc<FlowLikeState>,
        access_token: Option<String>,
        usage_context: Option<ModelUsageContext>,
    ) -> Result<Arc<dyn ModelLogic>> {
        let provider_config = app_state.model_provider_config.clone();
        let mut model_provider = bit
            .try_to_provider()
            .ok_or_else(|| flow_like_types::anyhow!("Model type not supported"))?;
        let provider = model_provider.provider_name.trim().to_ascii_lowercase();
        model_provider.provider_name = provider.clone();
        let model_provider = self.with_ollama_context(bit, model_provider);

        if let Some(endpoint) =
            device::resolve_endpoint(bit, &app_state, usage_context.as_ref()).await?
        {
            return self.build_endpoint_model(endpoint).await;
        }

        if bit.is_mlx_model() || provider.eq_ignore_ascii_case("local") {
            return self.build_local_runtime_model(bit, app_state).await;
        }

        if provider.starts_with("custom:") {
            return self
                .build_private_model(bit, &provider, &model_provider, &app_state)
                .await;
        }

        if is_hosted_provider_name(&provider) {
            // Legacy callers still supply a token snapshot, which is part of the cache key, so
            // a refreshed token builds a new client. Live-authorized clients resolve their lease
            // at dispatch, including retained agents.
            let authorizer = app_state.request_authorizer.clone();
            let access_token = app_state
                .hosted_model_token
                .as_deref()
                .or(access_token.as_deref())
                .map(str::trim)
                .filter(|token| !token.is_empty())
                .map(ToOwned::to_owned);
            if authorizer.is_none() && access_token.is_none() {
                return Err(flow_like_types::anyhow!(
                    "Hosted model {} requires an access token for the API proxy",
                    bit.id
                ));
            }
            let mut model_provider = model_provider.clone();
            let upstream_model = model_provider.model_id.clone();
            // Only fields required by the trusted Flow-Like proxy are passed to
            // the OpenAI-compatible client. Provider params stored on a Bit are
            // catalog metadata and are never forwarded as request options.
            let mut params = HashMap::new();

            if authorizer.is_none()
                && let Some(access_token) = access_token
            {
                params.insert(
                    "api_key".into(),
                    flow_like_types::Value::String(access_token),
                );
            }

            params.insert(
                "model_id".into(),
                flow_like_types::Value::String(bit.id.clone()),
            );
            insert_usage_headers(&mut params, usage_context.as_ref());
            let api_base_url = usage_context
                .as_ref()
                .and_then(|context| context.api_base_url.as_deref())
                .map(str::trim)
                .filter(|url| !url.is_empty())
                .map(ToOwned::to_owned)
                .unwrap_or_else(flow_like_model_provider::embedding::proxy_config::api_base_url);
            if let Some(resource_base) = authorizer.as_ref().and_then(|provider| {
                provider.resource_base_url(
                    flow_like_types::authorization::ResourceAudience::HostedModels,
                )
            }) {
                params.insert(
                    "endpoint".into(),
                    flow_like_types::Value::String(resource_base),
                );
            } else {
                ensure_hosted_proxy_endpoint(&mut params, &api_base_url);
            }
            if authorizer.as_ref().is_some_and(|provider| {
                provider.attribution()
                    == flow_like_types::authorization::AuthorizationAttribution::InstanceGrant
            }) {
                params.remove("headers");
            }
            params.remove("is_azure");

            model_provider.model_id = Some(bit.id.clone());
            model_provider.params = Some(params.clone());

            let endpoint = params
                .get("endpoint")
                .and_then(|v| v.as_str())
                .unwrap_or("<none>");
            tracing::debug!(
                bit_id = %bit.id,
                hosted_type = %provider,
                endpoint = %endpoint,
                "Hosted model endpoint resolved"
            );

            let normalized_provider = provider.trim().to_ascii_lowercase();
            let hosted_type = normalized_provider
                .strip_prefix("hosted:")
                .unwrap_or("openrouter");

            // The Bit declares which proxy surface it speaks. `/responses` is
            // only reachable through Rig's OpenAI Responses client, so every
            // other hosted client rejects the declaration instead of silently
            // relaying an incompatible request shape.
            let api_surface = model_provider.api_surface_or_default();
            let reject_responses = |hosted_type: &str| {
                flow_like_types::anyhow!(
                    "hosted:{hosted_type} has no Responses API; set the Bit's api_surface to ChatCompletions or move it to hosted:openai"
                )
            };

            let routes_to_claude =
                flow_like_model_provider::llm::prompt_cache::hosted_routes_to_claude(
                    model_provider.params.as_ref(),
                    upstream_model.as_deref(),
                    bit.model_slug
                        .as_deref()
                        .or(bit.model_evaluation.as_ref().map(|e| e.slug.as_str())),
                );
            let key = hosted_model_key(
                hosted_type,
                &model_provider,
                upstream_model.as_deref(),
                routes_to_claude,
                authorizer.as_ref(),
            );
            if let Some(cached) = self.hosted_models.get(&key) {
                return Ok(cached.model);
            }
            let model: Arc<dyn ModelLogic> = match hosted_type {
                "openrouter" if api_surface.is_responses() => {
                    return Err(reject_responses("openrouter"));
                }
                "openrouter" => Arc::new(
                    OpenRouterModel::from_provider_with_authorizer(
                        &model_provider,
                        authorizer.clone(),
                        routes_to_claude,
                    )
                    .await
                    .map_err(|e| {
                        flow_like_types::anyhow!(
                            "Failed to create hosted:openrouter proxy model: {}",
                            e
                        )
                    })?,
                ),
                "openai" | "azure" | "bedrock" => Arc::new(
                    OpenAIModel::from_provider_with_surface_and_authorizer(
                        &model_provider,
                        api_surface,
                        authorizer.clone(),
                    )
                    .await
                    .map_err(|e| {
                        flow_like_types::anyhow!(
                            "Failed to create hosted:{hosted_type} proxy model ({}): {}",
                            api_surface.as_str(),
                            e
                        )
                    })?,
                ),
                "anthropic" => {
                    return Err(flow_like_types::anyhow!(
                        "hosted:anthropic requires a native Messages API proxy adapter; the Flow-Like API exposes only /chat/completions and /responses"
                    ));
                }
                "vertex" => {
                    return Err(flow_like_types::anyhow!(
                        "hosted:vertex requires a native Vertex proxy adapter; Rig's Vertex client cannot target the Flow-Like HTTP proxy"
                    ));
                }
                _ => {
                    return Err(flow_like_types::anyhow!(
                        "Unsupported hosted provider type: {}",
                        hosted_type
                    ));
                }
            };

            self.hosted_models.insert(
                key,
                HostedModel {
                    model: model.clone(),
                    _authorizer: authorizer,
                },
            );
            return Ok(model);
        }

        self.build_standard_model(bit, &provider, &model_provider, &provider_config)
            .await
    }

    /// Evicts models unused for five minutes. A model someone still holds is in use, so a long
    /// turn never loses its server; its idle time starts when the last holder lets go.
    pub fn gc(&self) {
        self.models.gc(Instant::now(), MODEL_IDLE_TTL);
        self.systemone_models.gc(Instant::now(), MODEL_IDLE_TTL);
        self.hosted_models.run_pending_tasks();
    }
}

pub async fn start_gc(state: Arc<ModelFactory>) {
    let mut interval = interval(Duration::from_secs(1));

    loop {
        interval.tick().await;
        state.gc();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        bit::{BitModelClassification, BitTypes, LLMParameters},
        models::test_http::{CapturedRequest, capture_one_http_request},
        state::FlowLikeConfig,
    };
    use flow_like_model_provider::history::{History, HistoryMessage, Role};
    use flow_like_model_provider::llm::{LLMCallback, UsageReportingMode};
    use flow_like_model_provider::provider::{
        ModelProvider, ModelProviderConfiguration, OllamaConfig,
    };
    use flow_like_storage::files::store::FlowLikeStore;
    use std::time::SystemTime;
    use tokio::net::TcpListener;

    fn completion_bit(id: &str, provider_name: &str) -> Bit {
        completion_bit_with_surface(id, provider_name, None)
    }

    fn completion_bit_with_surface(
        id: &str,
        provider_name: &str,
        api_surface: Option<ModelApiSurface>,
    ) -> Bit {
        Bit {
            id: id.to_string(),
            bit_type: BitTypes::Llm,
            parameters: flow_like_types::json::to_value(LLMParameters {
                context_length: 20_000,
                model_classification: BitModelClassification::default(),
                data_classification: None,
                provider: ModelProvider {
                    api_surface,
                    provider_name: provider_name.to_string(),
                    model_id: Some(id.to_string()),
                    version: None,
                    params: None,
                },
            })
            .unwrap(),
            ..Bit::default()
        }
    }

    fn usage_headers(
        usage_context: Option<ModelUsageContext>,
    ) -> HashMap<String, flow_like_types::Value> {
        let mut params = HashMap::from([(
            "headers".to_string(),
            flow_like_types::json::json!({
                "Authorization": "Bearer admin-controlled-token",
                "x-existing-header": "discarded",
                "X-Flow-Like-App-Id": "stale-app",
                "X-FLOW-LIKE-RUN-ID": "stale-run"
            }),
        )]);
        insert_usage_headers(&mut params, usage_context.as_ref());
        params
    }

    #[test]
    fn offline_usage_context_omits_app_header_but_keeps_run_header() {
        let params = usage_headers(Some(ModelUsageContext {
            app_id: None,
            run_id: Some("run-1".to_string()),
            api_base_url: None,
        }));
        let headers = params["headers"].as_object().expect("headers object");

        assert!(
            !headers
                .keys()
                .any(|name| name.eq_ignore_ascii_case("x-flow-like-app-id"))
        );
        assert_eq!(headers["x-flow-like-run-id"], "run-1");
        assert_eq!(headers.len(), 1);
    }

    #[test]
    fn server_backed_usage_context_includes_app_and_run_headers() {
        let params = usage_headers(Some(ModelUsageContext {
            app_id: Some("app-1".to_string()),
            run_id: Some("run-1".to_string()),
            api_base_url: None,
        }));
        let headers = params["headers"].as_object().expect("headers object");

        assert_eq!(headers["x-flow-like-app-id"], "app-1");
        assert_eq!(headers["x-flow-like-run-id"], "run-1");
        assert_eq!(headers.len(), 2);
    }

    #[test]
    fn missing_usage_context_discards_all_bit_supplied_headers() {
        let params = usage_headers(None);
        assert!(!params.contains_key("headers"));
    }

    #[test]
    fn hosted_proxy_endpoint_uses_the_trusted_api_base() {
        let mut params = HashMap::new();
        ensure_hosted_proxy_endpoint(&mut params, "https://api.example.test/");
        assert_eq!(params["endpoint"], "https://api.example.test/api/v1");

        let mut versioned = HashMap::new();
        ensure_hosted_proxy_endpoint(&mut versioned, "https://api.example.test/api/v1");
        assert_eq!(versioned["endpoint"], "https://api.example.test/api/v1");

        let mut schemeless = HashMap::new();
        ensure_hosted_proxy_endpoint(&mut schemeless, "api.flow-like.com");
        assert_eq!(schemeless["endpoint"], "https://api.flow-like.com/api/v1");

        let mut overridden = HashMap::from([(
            "endpoint".to_string(),
            flow_like_types::Value::String("https://proxy.example.test/v1".to_string()),
        )]);
        ensure_hosted_proxy_endpoint(&mut overridden, "https://api.example.test");
        assert_eq!(overridden["endpoint"], "https://api.example.test/api/v1");
    }

    #[tokio::test]
    async fn factory_rejects_local_and_mlx_models_for_object_backed_bits() {
        let store = FlowLikeStore::Memory(Arc::new(
            flow_like_storage::object_store::memory::InMemory::new(),
        ));
        let state = Arc::new(FlowLikeState::new(
            FlowLikeConfig::with_default_store(store),
            crate::utils::http::HTTPClient::new_without_refetch(),
        ));
        let factory = ModelFactory::new();

        for (id, provider) in [
            ("local-model", "Local"),
            ("lowercase-local-model", "local"),
            ("mlx-model", "mlx"),
        ] {
            let result = factory
                .build(&completion_bit(id, provider), state.clone(), None, None)
                .await;
            let error = match result {
                Ok(_) => panic!("{provider} model should be rejected"),
                Err(error) => error,
            };
            let message = error.to_string();
            assert!(message.contains(id));
            assert!(message.contains("cannot execute on this host"));
            assert!(message.contains("local Bit store"));
            if provider.eq_ignore_ascii_case("local") {
                assert!(message.contains("non-mobile target"));
            } else {
                assert!(message.contains("supported Apple-silicon hardware"));
            }
        }
    }

    #[test]
    fn a_host_that_lacks_only_the_runtime_names_it() {
        let locator = RuntimeLocator::bundled_in(std::path::Path::new("/missing/flow-like"));
        let entrypoint = |runtime: Option<std::path::PathBuf>| {
            runtime.expect("a runtime path").display().to_string()
        };
        let installable = CompletionModelCapabilities {
            local_server: true,
            mlx: true,
            ..CompletionModelCapabilities::default()
        };

        let local = runtime_refusal(
            &completion_bit("local-model", "Local"),
            installable,
            &locator,
        )
        .to_string();
        let llama_server = entrypoint(locator.llama_server.clone().map(|r| r.entrypoint));
        assert!(local.starts_with("Model local-model cannot execute on this host"));
        assert!(local.contains("llama-server is not installed"), "{local}");
        assert!(local.contains(&llama_server), "{local}");

        let mlx =
            runtime_refusal(&completion_bit("mlx-model", "MLX"), installable, &locator).to_string();
        let helper = entrypoint(locator.mlx_service.clone().map(|r| r.entrypoint));
        assert!(mlx.contains("The MLX service is not installed"), "{mlx}");
        assert!(mlx.contains(&helper), "{mlx}");

        let unsupported = runtime_refusal(
            &completion_bit("local-model", "Local"),
            CompletionModelCapabilities::default(),
            &locator,
        )
        .to_string();
        assert!(unsupported.contains("non-mobile target"), "{unsupported}");
        assert!(!unsupported.contains("not installed"), "{unsupported}");
    }

    #[tokio::test]
    async fn factory_accepts_endpoint_backed_legacy_local_providers() {
        let store = FlowLikeStore::Memory(Arc::new(
            flow_like_storage::object_store::memory::InMemory::new(),
        ));
        let model_provider_config = ModelProviderConfiguration {
            ollama_config: vec![OllamaConfig { endpoint: None }],
            ..ModelProviderConfiguration::default()
        };
        let state = Arc::new(FlowLikeState::new_with_model_config(
            FlowLikeConfig::with_default_store(store),
            crate::utils::http::HTTPClient::new_without_refetch(),
            model_provider_config,
        ));
        let factory = ModelFactory::new();

        for provider in [
            "Ollama",
            "LMStudio",
            "Llama.cpp",
            "LLAMACPP",
            "Custom:Ollama",
            "CUSTOM:LMSTUDIO",
        ] {
            let result = factory
                .build(
                    &completion_bit(provider, provider),
                    state.clone(),
                    None,
                    None,
                )
                .await;
            assert!(result.is_ok(), "{provider} should build an endpoint client");
        }
    }

    #[tokio::test]
    async fn factory_routes_openrouter_hosted_labels_to_the_openrouter_client() {
        let store = FlowLikeStore::Memory(Arc::new(
            flow_like_storage::object_store::memory::InMemory::new(),
        ));
        let state = Arc::new(FlowLikeState::new(
            FlowLikeConfig::with_default_store(store),
            crate::utils::http::HTTPClient::new_without_refetch(),
        ));
        let factory = ModelFactory::new();

        for provider in ["Premium", "Internal", "Hosted", "hosted:openrouter"] {
            let model = factory
                .build(
                    &completion_bit(provider, provider),
                    state.clone(),
                    Some("token".to_string()),
                    None,
                )
                .await
                .unwrap_or_else(|error| panic!("{provider} should use OpenRouter: {error}"));
            assert_eq!(
                model.usage_reporting(),
                UsageReportingMode::OpenRouterUsageInclude,
                "{provider} should use the Rig OpenRouter client"
            );
            assert_eq!(model.default_model().await.as_deref(), Some(provider));
            assert!(!factory.models.contains(provider));
        }
    }

    #[tokio::test]
    async fn hosted_openrouter_streams_to_chat_completions_with_the_bit_id_and_current_token() {
        assert_hosted_openrouter_token(None, "current-jwt").await;
    }

    #[tokio::test]
    async fn frontend_models_use_run_authority_while_retaining_the_visitor_token() {
        assert_hosted_openrouter_token(Some("scoped-executor-jwt"), "scoped-executor-jwt").await;
    }

    async fn assert_hosted_openrouter_token(model_token: Option<&str>, expected_token: &str) {
        let listener = TcpListener::bind(("127.0.0.1", 0))
            .await
            .expect("bind mock proxy");
        let proxy_url = format!("http://{}", listener.local_addr().expect("proxy address"));
        let capture = tokio::spawn(capture_one_http_request(listener));

        let store = FlowLikeStore::Memory(Arc::new(
            flow_like_storage::object_store::memory::InMemory::new(),
        ));
        let mut state = FlowLikeState::new(
            FlowLikeConfig::with_default_store(store),
            crate::utils::http::HTTPClient::new_without_refetch(),
        );
        state.hosted_model_token = model_token.map(ToOwned::to_owned);
        let state = Arc::new(state.for_execution_run());
        let factory = ModelFactory::new();
        let model = factory
            .build(
                &completion_bit("bit_opaque_123", "hosted:openrouter"),
                state,
                Some("current-jwt".to_string()),
                Some(ModelUsageContext {
                    app_id: Some("app-123".to_string()),
                    run_id: Some("run-456".to_string()),
                    api_base_url: Some(proxy_url),
                }),
            )
            .await
            .expect("build hosted OpenRouter model");

        let mut history = History::new(
            "ignored-upstream-model".to_string(),
            vec![HistoryMessage::from_string(Role::User, "hello")],
        );
        history.set_stream(true);
        let callback: LLMCallback = Arc::new(|_| Box::pin(async { Ok(()) }));
        let result = model.invoke(&history, Some(callback)).await;
        assert!(result.is_err(), "mock proxy deliberately returns HTTP 400");

        let request = capture.await.expect("capture task");
        assert_eq!(
            request.request_line,
            "POST /api/v1/chat/completions HTTP/1.1"
        );
        let headers = request.headers.to_ascii_lowercase();
        assert!(headers.contains(&format!("authorization: bearer {expected_token}\r\n")));
        assert!(headers.contains("x-flow-like-app-id: app-123\r\n"));
        assert!(headers.contains("x-flow-like-run-id: run-456\r\n"));
        assert_eq!(request.body["model"], "bit_opaque_123");
        assert_eq!(request.body["usage"]["include"], true);
        assert_eq!(request.body["stream"], true);
    }

    #[tokio::test]
    async fn instance_factory_preserves_exact_broker_endpoint_and_ignores_app_headers() {
        check_factory_live_billing(true, "hosted:openrouter", ModelApiSurface::ChatCompletions)
            .await;
    }

    #[tokio::test]
    async fn desktop_factory_preserves_trusted_endpoint_and_user_billing_headers() {
        check_factory_live_billing(false, "hosted:openrouter", ModelApiSurface::ChatCompletions)
            .await;
    }

    #[tokio::test]
    async fn hosted_azure_and_bedrock_preserve_live_authorization_on_both_surfaces() {
        for provider in ["hosted:azure", "hosted:bedrock"] {
            for surface in [ModelApiSurface::ChatCompletions, ModelApiSurface::Responses] {
                for instance in [false, true] {
                    check_factory_live_billing(instance, provider, surface).await;
                }
            }
        }
    }

    async fn check_factory_live_billing(instance: bool, provider: &str, surface: ModelApiSurface) {
        use flow_like_types::authorization::{
            AuthorizationFuture, AuthorizationRequest, RequestAuthorization, RequestAuthorizer,
            ResourceAudience,
        };
        struct ScopedAuthorizer {
            base: String,
            instance: bool,
            surface: &'static str,
        }
        impl RequestAuthorizer for ScopedAuthorizer {
            fn attribution(&self) -> flow_like_types::authorization::AuthorizationAttribution {
                if self.instance {
                    flow_like_types::authorization::AuthorizationAttribution::InstanceGrant
                } else {
                    flow_like_types::authorization::AuthorizationAttribution::User
                }
            }
            fn resource_base_url(&self, audience: ResourceAudience) -> Option<String> {
                (audience == ResourceAudience::HostedModels).then(|| self.base.clone())
            }
            fn authorize<'a>(
                &'a self,
                request: AuthorizationRequest<'a>,
            ) -> AuthorizationFuture<'a> {
                Box::pin(async move {
                    assert_eq!(request.method, "POST");
                    assert_eq!(request.url, format!("{}/{}", self.base, self.surface));
                    RequestAuthorization::new(
                        if self.instance {
                            "DPoP workload-lease"
                        } else {
                            "Bearer current-user-token"
                        }
                        .into(),
                        self.instance.then(|| "fresh-workload-proof".into()),
                        SystemTime::now() + Duration::from_secs(60),
                    )
                })
            }
        }
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let path = if instance {
            "/api/v1/instances"
        } else {
            "/api/v1"
        };
        let base = format!("http://{}{path}", listener.local_addr().unwrap());
        let capture = tokio::spawn(capture_one_http_request(listener));
        let store = FlowLikeStore::Memory(Arc::new(
            flow_like_storage::object_store::memory::InMemory::new(),
        ));
        let mut state = FlowLikeState::new(
            FlowLikeConfig::with_default_store(store),
            crate::utils::http::HTTPClient::new_without_refetch(),
        );
        let surface_path = if surface.is_responses() {
            "responses"
        } else {
            "chat/completions"
        };
        state.request_authorizer = Some(Arc::new(ScopedAuthorizer {
            base,
            instance,
            surface: surface_path,
        }));
        let factory = ModelFactory::new();
        let model = factory
            .build(
                &completion_bit_with_surface("offline-bit", provider, Some(surface)),
                Arc::new(state),
                Some("obsolete-human-token".into()),
                Some(ModelUsageContext {
                    app_id: Some("offline-project-is-not-a-hosted-app".into()),
                    run_id: Some("local-run".into()),
                    api_base_url: Some("https://wrong.example/api/v1".into()),
                }),
            )
            .await
            .unwrap();
        let mut history = History::new(
            "ignored-model".into(),
            vec![HistoryMessage::from_string(Role::User, "hello")],
        );
        history.set_stream(true);
        let callback: LLMCallback = Arc::new(|_| Box::pin(async { Ok(()) }));
        assert!(model.invoke(&history, Some(callback)).await.is_err());
        let request = tokio::time::timeout(Duration::from_secs(10), capture)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            request.request_line,
            format!("POST {path}/{surface_path} HTTP/1.1")
        );
        assert_eq!(request.body["model"], "offline-bit");
        let headers = request.headers.to_ascii_lowercase();
        if instance {
            assert!(headers.contains("authorization: dpop workload-lease\r\n"));
            assert!(headers.contains("dpop: fresh-workload-proof\r\n"));
            assert!(!headers.contains("x-flow-like-app-id"));
            assert!(!headers.contains("x-flow-like-run-id"));
        } else {
            assert!(headers.contains("authorization: bearer current-user-token\r\n"));
            assert!(!headers.contains("dpop:"));
            assert!(
                headers.contains("x-flow-like-app-id: offline-project-is-not-a-hosted-app\r\n")
            );
            assert!(headers.contains("x-flow-like-run-id: local-run\r\n"));
        }
        assert!(!headers.contains("obsolete-human-token"));
    }

    #[tokio::test]
    async fn factory_routes_hosted_openai_to_chat_completions() {
        let store = FlowLikeStore::Memory(Arc::new(
            flow_like_storage::object_store::memory::InMemory::new(),
        ));
        let state = Arc::new(FlowLikeState::new(
            FlowLikeConfig::with_default_store(store),
            crate::utils::http::HTTPClient::new_without_refetch(),
        ));
        let factory = ModelFactory::new();

        let model = factory
            .build(
                &completion_bit("openai-bit", "hosted:openai"),
                state,
                Some("token".to_string()),
                None,
            )
            .await
            .expect("hosted:openai should use Rig's OpenAI Chat Completions client");

        assert_eq!(
            model.usage_reporting(),
            UsageReportingMode::OpenAIStreamOptions
        );
        assert_eq!(model.default_model().await.as_deref(), Some("openai-bit"));
        assert!(!factory.models.contains("openai-bit"));
    }

    #[tokio::test]
    async fn hosted_openai_azure_and_bedrock_stream_to_the_declared_surface() {
        for provider in ["hosted:openai", "hosted:azure", "hosted:bedrock"] {
            for surface in [ModelApiSurface::ChatCompletions, ModelApiSurface::Responses] {
                check_hosted_openai_request(provider, surface).await;
            }
        }
    }

    async fn check_hosted_openai_request(provider: &str, surface: ModelApiSurface) {
        let listener = TcpListener::bind(("127.0.0.1", 0))
            .await
            .expect("bind mock proxy");
        let proxy_url = format!("http://{}", listener.local_addr().expect("proxy address"));
        let capture = tokio::spawn(capture_one_http_request(listener));

        let store = FlowLikeStore::Memory(Arc::new(
            flow_like_storage::object_store::memory::InMemory::new(),
        ));
        let state = Arc::new(FlowLikeState::new(
            FlowLikeConfig::with_default_store(store),
            crate::utils::http::HTTPClient::new_without_refetch(),
        ));
        let factory = ModelFactory::new();
        let mut bit = completion_bit_with_surface("opaque-hosted-bit", provider, Some(surface));
        bit.parameters["provider"]["model_id"] = json::json!("upstream-deployment");
        bit.parameters["provider"]["params"] = json::json!({
            "is_azure": true,
            "endpoint": "http://127.0.0.1:9/untrusted",
            "api_key": "untrusted-key",
            "headers": {
                "Authorization": "Bearer untrusted-token",
                "x-flow-like-app-id": "untrusted-app",
                "x-flow-like-run-id": "untrusted-run"
            }
        });
        let model = factory
            .build(
                &bit,
                state,
                Some("current-jwt".to_string()),
                Some(ModelUsageContext {
                    app_id: Some("app-123".to_string()),
                    run_id: Some("run-456".to_string()),
                    api_base_url: Some(proxy_url),
                }),
            )
            .await
            .unwrap_or_else(|error| panic!("build {provider} {surface:?}: {error}"));

        assert_eq!(
            model.usage_reporting(),
            if surface.is_responses() {
                UsageReportingMode::None
            } else {
                UsageReportingMode::OpenAIStreamOptions
            }
        );
        assert!(!factory.models.contains(&bit.id));

        let mut history = History::new(
            "ignored-upstream-model".to_string(),
            vec![HistoryMessage::from_string(Role::User, "hello")],
        );
        history.set_stream(true);
        let callback: LLMCallback = Arc::new(|_| Box::pin(async { Ok(()) }));
        let result = model.invoke(&history, Some(callback)).await;
        assert!(result.is_err(), "mock proxy deliberately returns HTTP 400");

        let request = tokio::time::timeout(Duration::from_secs(10), capture)
            .await
            .expect("proxy request arrived")
            .expect("capture task");
        let surface_path = if surface.is_responses() {
            "responses"
        } else {
            "chat/completions"
        };
        assert_eq!(
            request.request_line,
            format!("POST /api/v1/{surface_path} HTTP/1.1")
        );
        let headers = request.headers.to_ascii_lowercase();
        assert!(headers.contains("authorization: bearer current-jwt\r\n"));
        assert!(headers.contains("x-flow-like-app-id: app-123\r\n"));
        assert!(headers.contains("x-flow-like-run-id: run-456\r\n"));
        assert_eq!(request.body["model"], "opaque-hosted-bit");
        assert_eq!(request.body["stream"], true);
        if surface.is_responses() {
            assert!(request.body.get("stream_options").is_none());
        } else {
            assert_eq!(request.body["stream_options"]["include_usage"], true);
        }
        let sent = format!("{headers}{}", request.body);
        assert!(!sent.contains("untrusted"), "{sent}");
        assert!(!sent.contains("upstream-deployment"), "{sent}");
    }

    #[tokio::test]
    async fn factory_rejects_responses_on_hosted_openrouter() {
        let store = FlowLikeStore::Memory(Arc::new(
            flow_like_storage::object_store::memory::InMemory::new(),
        ));
        let state = Arc::new(FlowLikeState::new(
            FlowLikeConfig::with_default_store(store),
            crate::utils::http::HTTPClient::new_without_refetch(),
        ));
        let factory = ModelFactory::new();

        let Err(error) = factory
            .build(
                &completion_bit_with_surface(
                    "openrouter-bit",
                    "hosted:openrouter",
                    Some(ModelApiSurface::Responses),
                ),
                state,
                Some("token".to_string()),
                None,
            )
            .await
        else {
            panic!("hosted:openrouter has no Responses API and must not build");
        };
        assert!(
            error.to_string().contains("no Responses API"),
            "hosted:openrouter should explain why Responses is unavailable: {error}"
        );
    }

    #[tokio::test]
    async fn factory_routes_hosted_bedrock_to_its_chat_completions_wrapper() {
        let store = FlowLikeStore::Memory(Arc::new(
            flow_like_storage::object_store::memory::InMemory::new(),
        ));
        let state = Arc::new(FlowLikeState::new(
            FlowLikeConfig::with_default_store(store),
            crate::utils::http::HTTPClient::new_without_refetch(),
        ));
        let factory = ModelFactory::new();

        let model = factory
            .build(
                &completion_bit("bedrock-bit", "hosted:bedrock"),
                state,
                Some("token".to_string()),
                None,
            )
            .await
            .expect("hosted:bedrock should use its OpenAI-compatible Chat Completions wrapper");

        assert_eq!(
            model.usage_reporting(),
            UsageReportingMode::OpenAIStreamOptions
        );
        assert_eq!(model.default_model().await.as_deref(), Some("bedrock-bit"));
        assert!(!factory.models.contains("bedrock-bit"));
    }

    #[tokio::test]
    async fn factory_rejects_hosted_providers_without_native_proxy_adapters() {
        let store = FlowLikeStore::Memory(Arc::new(
            flow_like_storage::object_store::memory::InMemory::new(),
        ));
        let state = Arc::new(FlowLikeState::new(
            FlowLikeConfig::with_default_store(store),
            crate::utils::http::HTTPClient::new_without_refetch(),
        ));
        let factory = ModelFactory::new();

        for provider in ["hosted:anthropic", "hosted:vertex"] {
            let error = match factory
                .build(
                    &completion_bit(provider, provider),
                    state.clone(),
                    Some("token".to_string()),
                    None,
                )
                .await
            {
                Ok(_) => panic!("{provider} should require a native proxy adapter"),
                Err(error) => error,
            };

            assert!(
                error.to_string().contains("proxy adapter"),
                "unexpected error for {provider}: {error}"
            );
        }
    }

    #[tokio::test]
    async fn factory_rejects_hosted_models_without_an_access_token() {
        let store = FlowLikeStore::Memory(Arc::new(
            flow_like_storage::object_store::memory::InMemory::new(),
        ));
        let state = Arc::new(FlowLikeState::new(
            FlowLikeConfig::with_default_store(store),
            crate::utils::http::HTTPClient::new_without_refetch(),
        ));
        let factory = ModelFactory::new();

        let error = match factory
            .build(&completion_bit("hosted-model", "Hosted"), state, None, None)
            .await
        {
            Ok(_) => panic!("hosted model without a token should be rejected"),
            Err(error) => error,
        };

        assert!(error.to_string().contains("requires an access token"));
    }

    mod hosted_cache {
        use super::*;
        use flow_like_types::authorization::{
            AuthorizationFuture, AuthorizationRequest, RequestAuthorizer,
        };

        struct Lease;
        impl RequestAuthorizer for Lease {
            fn authorize<'a>(&'a self, _: AuthorizationRequest<'a>) -> AuthorizationFuture<'a> {
                unreachable!("building a client never authorizes a request")
            }
        }

        fn state_with(
            hosted_model_token: Option<&str>,
            authorizer: Option<Arc<dyn RequestAuthorizer>>,
        ) -> Arc<FlowLikeState> {
            let store = FlowLikeStore::Memory(Arc::new(
                flow_like_storage::object_store::memory::InMemory::new(),
            ));
            let mut state = FlowLikeState::new(
                FlowLikeConfig::with_default_store(store),
                crate::utils::http::HTTPClient::new_without_refetch(),
            );
            state.hosted_model_token = hosted_model_token.map(ToOwned::to_owned);
            state.request_authorizer = authorizer;
            Arc::new(state)
        }

        fn run(run_id: &str) -> Option<ModelUsageContext> {
            Some(ModelUsageContext {
                app_id: Some("app-1".into()),
                run_id: Some(run_id.into()),
                api_base_url: Some("https://api.example/api/v1".into()),
            })
        }

        async fn client(
            factory: &ModelFactory,
            bit: &str,
            state: &Arc<FlowLikeState>,
            token: &str,
            context: Option<ModelUsageContext>,
        ) -> Arc<dyn ModelLogic> {
            factory
                .build_inner(
                    &completion_bit(bit, "hosted:openrouter"),
                    state.clone(),
                    Some(token.into()),
                    context,
                )
                .await
                .unwrap_or_else(|error| panic!("hosted client for {bit} failed: {error}"))
        }

        #[tokio::test]
        async fn rounds_of_one_run_share_a_client_but_no_other_credential_reaches_it() {
            let factory = ModelFactory::new();
            let state = state_with(None, None);
            let first = client(&factory, "bit-a", &state, "jwt-1", run("run-1")).await;
            let again = client(&factory, "bit-a", &state, "jwt-1", run("run-1")).await;
            assert!(
                Arc::ptr_eq(&first, &again),
                "a round of the same run rebuilt its client"
            );

            let other_user = client(&factory, "bit-a", &state, "jwt-2", run("run-1")).await;
            let other_run = client(&factory, "bit-a", &state, "jwt-1", run("run-2")).await;
            let other_bit = client(&factory, "bit-b", &state, "jwt-1", run("run-1")).await;
            let unscoped = client(&factory, "bit-a", &state, "jwt-1", None).await;
            for (case, model) in [
                ("another token", &other_user),
                ("another run", &other_run),
                ("another bit", &other_bit),
                ("no usage context", &unscoped),
            ] {
                assert!(!Arc::ptr_eq(&first, model), "{case} reused a client");
            }

            let scoped = state_with(Some("executor-jwt"), None);
            let executor = client(&factory, "bit-a", &scoped, "jwt-1", run("run-1")).await;
            assert!(
                !Arc::ptr_eq(&first, &executor),
                "the run's own model token must replace the caller's"
            );
        }

        #[tokio::test]
        async fn a_live_authorized_client_is_shared_only_by_its_own_authorizer() {
            let factory = ModelFactory::new();
            let lease: Arc<dyn RequestAuthorizer> = Arc::new(Lease);
            let state = state_with(None, Some(lease.clone()));
            let first = client(&factory, "bit-a", &state, "ignored-1", run("run-1")).await;
            let again = client(&factory, "bit-a", &state, "ignored-2", run("run-1")).await;
            assert!(
                Arc::ptr_eq(&first, &again),
                "an authorizer resolves its own lease, so the snapshot token is not part of its key"
            );

            let other = state_with(None, Some(Arc::new(Lease)));
            let theirs = client(&factory, "bit-a", &other, "ignored-1", run("run-1")).await;
            assert!(
                !Arc::ptr_eq(&first, &theirs),
                "another authorizer reused a client"
            );
        }

        #[tokio::test]
        async fn hosted_clients_expire_and_stay_bounded() {
            let factory = ModelFactory::new();
            let policy = factory.hosted_models.policy();
            assert_eq!(policy.time_to_live(), Some(HOSTED_MODEL_TTL));
            assert_eq!(policy.max_capacity(), Some(HOSTED_MODEL_CAPACITY));

            let state = state_with(None, None);
            client(&factory, "bit-a", &state, "jwt-1", run("run-1")).await;
            factory.gc();
            assert_eq!(factory.hosted_models.entry_count(), 1);
            factory.hosted_models.invalidate_all();
            factory.gc();
            assert_eq!(factory.hosted_models.entry_count(), 0);
        }
    }

    #[test]
    fn ollama_bits_name_their_context_window_on_every_request() {
        let factory = ModelFactory::new();
        let context = |bit: &Bit| {
            let provider = bit.try_to_provider().unwrap();
            factory
                .with_ollama_context(bit, provider)
                .params
                .and_then(|params| params.get("num_ctx").cloned())
        };

        assert_eq!(
            context(&completion_bit("llama3", "ollama")),
            Some(flow_like_types::Value::from(20_000))
        );
        assert_eq!(
            context(&completion_bit("llama3", "custom:ollama")),
            Some(flow_like_types::Value::from(20_000))
        );
        assert_eq!(context(&completion_bit("gpt", "openai")), None);

        factory.set_execution_settings(ExecutionSettings {
            gpu_mode: true,
            max_context_size: 8_192,
        });
        assert_eq!(
            context(&completion_bit("llama3", "ollama")),
            Some(flow_like_types::Value::from(8_192))
        );

        let mut own = completion_bit("llama3", "ollama");
        let mut parameters: LLMParameters = json::from_value(own.parameters.clone()).unwrap();
        parameters.provider.params = Some(HashMap::from([(
            "num_ctx".to_string(),
            flow_like_types::Value::from(4_096),
        )]));
        own.parameters = json::to_value(parameters).unwrap();
        assert_eq!(context(&own), Some(flow_like_types::Value::from(4_096)));
    }

    mod device_models {
        use super::*;
        use crate::models::device::{
            DeviceModelConnector, DeviceModelTarget, Interaction, ModelUnavailable,
            ModelUnavailableReason, model_unavailable,
            testing::{FakeConnector, FakeRouter, device_llm_bit, endpoint},
        };
        use flow_like_types::async_trait;
        use tokio::sync::Barrier;

        fn memory_state() -> FlowLikeState {
            let store = FlowLikeStore::Memory(Arc::new(
                flow_like_storage::object_store::memory::InMemory::new(),
            ));
            FlowLikeState::new(
                FlowLikeConfig::with_default_store(store),
                crate::utils::http::HTTPClient::new_without_refetch(),
            )
        }

        fn run_context(run_id: &str) -> Option<ModelUsageContext> {
            Some(ModelUsageContext {
                run_id: Some(run_id.to_string()),
                ..ModelUsageContext::default()
            })
        }

        async fn build_error(
            factory: &ModelFactory,
            bit: &Bit,
            state: FlowLikeState,
        ) -> flow_like_types::Error {
            match factory
                .build(bit, Arc::new(state), None, run_context("run-7"))
                .await
            {
                Ok(_) => panic!("{} must not build", bit.id),
                Err(error) => error,
            }
        }

        #[tokio::test]
        async fn a_declined_hard_coded_device_bit_fails_with_a_typed_sentence() {
            let connector = FakeConnector::failing(ModelUnavailableReason::DeviceLockedDeclined);
            let mut state = memory_state();
            state.device_model_connector = Some(connector.clone());

            let error = build_error(
                &ModelFactory::new(),
                &device_llm_bit("device-bit", "dev-1"),
                state,
            )
            .await;

            assert_eq!(
                model_unavailable(&error).map(|unavailable| unavailable.reason),
                Some(ModelUnavailableReason::DeviceLockedDeclined)
            );
            assert_eq!(
                error.to_string(),
                "Model 'Qwen3 8B' runs on device 'GPU box', which stayed locked."
            );
            assert_eq!(
                *connector.interactions.lock(),
                vec![Interaction::Allowed {
                    run_label: Some("run-7".to_string())
                }]
            );
        }

        #[tokio::test]
        async fn without_a_connector_a_device_bit_is_a_server_execution_error() {
            let error = build_error(
                &ModelFactory::new(),
                &device_llm_bit("device-bit", "dev-1"),
                memory_state(),
            )
            .await;

            assert_eq!(
                model_unavailable(&error).map(|unavailable| unavailable.reason),
                Some(ModelUnavailableReason::ServerExecution)
            );
            let message = error.to_string();
            assert!(message.contains("'Qwen3 8B'") && message.contains("'dev-1'"));
        }

        #[tokio::test]
        async fn device_bits_stream_chat_completions_through_the_connector_endpoint() {
            let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
            let base = format!("http://{}/v1", listener.local_addr().unwrap());
            let capture = tokio::spawn(capture_one_http_request(listener));
            let mut state = memory_state();
            state.device_model_connector = Some(FakeConnector::serving(endpoint(&base)));

            let model = ModelFactory::new()
                .build(
                    &device_llm_bit("device-bit", "dev-1"),
                    Arc::new(state),
                    None,
                    None,
                )
                .await
                .expect("device model through the connector");
            let mut history = History::new(
                "ignored".to_string(),
                vec![HistoryMessage::from_string(Role::User, "hello")],
            );
            history.set_stream(true);
            let callback: LLMCallback = Arc::new(|_| Box::pin(async { Ok(()) }));
            assert!(model.invoke(&history, Some(callback)).await.is_err());

            let request = tokio::time::timeout(Duration::from_secs(10), capture)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(request.request_line, "POST /v1/chat/completions HTTP/1.1");
            assert!(
                request
                    .headers
                    .to_ascii_lowercase()
                    .contains("authorization: bearer loopback-token\r\n")
            );
            assert_eq!(request.body["model"], "qwen3-8b");
        }

        #[tokio::test]
        async fn device_models_are_cached_per_endpoint_not_per_bit() {
            let served = endpoint("http://127.0.0.1:9/v1");
            let mut state = memory_state();
            state.device_model_connector = Some(FakeConnector::serving(served.clone()));
            let state = Arc::new(state);
            let factory = ModelFactory::new();

            let first = factory
                .build_inner(&device_llm_bit("bit-a", "dev-1"), state.clone(), None, None)
                .await
                .unwrap();
            let second = factory
                .build_inner(&device_llm_bit("bit-b", "dev-1"), state, None, None)
                .await
                .unwrap();

            assert!(Arc::ptr_eq(&first, &second));
            assert!(factory.models.contains(&served.cache_key()));
            assert!(!factory.models.contains("bit-a"));
        }

        #[tokio::test]
        async fn the_router_serves_local_and_own_device_bits_without_a_sidecar() {
            let served = endpoint("http://127.0.0.1:9/v1");
            let mut state = memory_state();
            state.local_model_router = Some(Arc::new(FakeRouter(served.clone())));
            let state = Arc::new(state);
            let factory = ModelFactory::new();

            let model = factory
                .build(
                    &completion_bit("local-model", "Local"),
                    state.clone(),
                    None,
                    None,
                )
                .await
                .expect("a routed Local Bit needs no local runtime");
            assert_eq!(model.default_model().await.as_deref(), Some("qwen3-8b"));
            assert!(factory.models.contains(&served.cache_key()));
            assert!(!factory.models.contains("local-model"));

            factory
                .build(&device_llm_bit("own-bit", "this-device"), state, None, None)
                .await
                .expect("the router answers before any connector is needed");
        }

        #[tokio::test]
        async fn gc_keeps_a_held_model_and_evicts_it_a_ttl_after_release() {
            let served = endpoint("http://127.0.0.1:9/v1");
            let mut state = memory_state();
            state.local_model_router = Some(Arc::new(FakeRouter(served.clone())));
            let factory = ModelFactory::new();
            let held = factory
                .build(
                    &completion_bit("local-model", "Local"),
                    Arc::new(state),
                    None,
                    None,
                )
                .await
                .unwrap();
            let key = served.cache_key();
            let start = Instant::now();

            factory
                .models
                .gc(start + MODEL_IDLE_TTL * 2, MODEL_IDLE_TTL);
            assert!(factory.models.contains(&key), "a held model survives GC");

            drop(held);
            let released = start + MODEL_IDLE_TTL * 2 + Duration::from_secs(1);
            factory.models.gc(released, MODEL_IDLE_TTL);
            assert!(factory.models.contains(&key));

            factory.models.gc(
                released + MODEL_IDLE_TTL + Duration::from_secs(1),
                MODEL_IDLE_TTL,
            );
            assert!(!factory.models.contains(&key));
        }

        /// Answers only once both builds are connecting at the same time.
        struct RendezvousConnector(Barrier);

        #[async_trait]
        impl DeviceModelConnector for RendezvousConnector {
            async fn connect(
                &self,
                target: &DeviceModelTarget,
                _interaction: Interaction,
            ) -> std::result::Result<ModelEndpoint, ModelUnavailable> {
                self.0.wait().await;
                Ok(ModelEndpoint {
                    model: target.model.clone(),
                    ..endpoint(&format!("http://127.0.0.1:9/{}", target.device_id))
                })
            }
        }

        #[tokio::test]
        async fn builds_of_different_bits_run_in_parallel() {
            let mut state = memory_state();
            state.device_model_connector = Some(Arc::new(RendezvousConnector(Barrier::new(2))));
            let state = Arc::new(state);
            let factory = ModelFactory::new();
            let first_bit = device_llm_bit("bit-a", "dev-a");
            let second_bit = device_llm_bit("bit-b", "dev-b");

            let (first, second) = tokio::time::timeout(Duration::from_secs(5), async {
                tokio::join!(
                    factory.build(&first_bit, state.clone(), None, None),
                    factory.build(&second_bit, state.clone(), None, None),
                )
            })
            .await
            .expect("one build waiting on its device must not block another");

            assert!(first.is_ok() && second.is_ok());
        }
    }

    mod private_bits {
        use super::*;
        use crate::models::custom_bit_relay::CustomBitRelay;
        use flow_like_model_provider::history::{
            Content, ContentType, HistoryThinking, MessageContent,
        };
        use flow_like_types::json::json;

        const WAV: &str = "data:audio/wav;base64,UklGRiQAAABXQVZF";
        const OWNER_KEY: &str = "sk-owner-secret";

        fn memory_state() -> FlowLikeState {
            let store = FlowLikeStore::Memory(Arc::new(
                flow_like_storage::object_store::memory::InMemory::new(),
            ));
            FlowLikeState::new(
                FlowLikeConfig::with_default_store(store),
                crate::utils::http::HTTPClient::new_without_refetch(),
            )
        }

        fn relay(callback: &str, ids: &[&str]) -> Option<Arc<CustomBitRelay>> {
            Some(Arc::new(CustomBitRelay::new(
                callback,
                "app-1",
                "exec-jwt",
                ids.iter().map(|id| id.to_string()),
            )))
        }

        fn private_bit(id: &str, provider_name: &str, endpoint: &str) -> Bit {
            Bit {
                id: id.to_string(),
                bit_type: BitTypes::Llm,
                updated: "2026-10-01T00:00:00Z".to_string(),
                parameters: flow_like_types::json::to_value(LLMParameters {
                    context_length: 200_000,
                    model_classification: BitModelClassification::default(),
                    data_classification: None,
                    provider: ModelProvider {
                        api_surface: Some(ModelApiSurface::ChatCompletions),
                        provider_name: provider_name.to_string(),
                        model_id: Some("upstream-model".to_string()),
                        version: None,
                        params: Some(HashMap::from([
                            ("api_key".to_string(), json!(OWNER_KEY)),
                            ("endpoint".to_string(), json!(endpoint)),
                            ("model_id".to_string(), json!("upstream-model")),
                        ])),
                    },
                })
                .unwrap(),
                ..Bit::default()
            }
        }

        /// A user's question `text` about `media`.
        fn question(text: &str, media: Vec<Content>) -> History {
            let text = Content::Text {
                content_type: ContentType::Text,
                text: text.to_string(),
            };
            History::new(
                "ignored".to_string(),
                vec![HistoryMessage {
                    role: Role::User,
                    content: MessageContent::Contents(std::iter::once(text).chain(media).collect()),
                    name: None,
                    tool_calls: None,
                    tool_call_id: None,
                    annotations: None,
                }],
            )
        }

        fn question_with_wav() -> History {
            let mut history = question(
                "What is said here?",
                vec![Content::Audio {
                    content_type: ContentType::AudioUrl,
                    audio_url: WAV.to_string(),
                    media_type: None,
                    additional_params: None,
                }],
            );
            history.thinking = Some(HistoryThinking::High);
            history
        }

        async fn captured_call(
            state: FlowLikeState,
            bit: &Bit,
            listener: TcpListener,
        ) -> CapturedRequest {
            captured_call_with(state, bit, listener, &question_with_wav()).await
        }

        async fn captured_call_with(
            state: FlowLikeState,
            bit: &Bit,
            listener: TcpListener,
            history: &History,
        ) -> CapturedRequest {
            let capture = tokio::spawn(capture_one_http_request(listener));
            let model = ModelFactory::new()
                .build(bit, Arc::new(state), None, None)
                .await
                .expect("the model builds without reaching the network");
            assert!(
                model.invoke(history, None).await.is_err(),
                "the mock answers HTTP 400"
            );
            tokio::time::timeout(Duration::from_secs(10), capture)
                .await
                .expect("the request arrives")
                .expect("capture task")
        }

        fn sent_parts(request: &CapturedRequest) -> Vec<flow_like_types::Value> {
            request.body["messages"]
                .as_array()
                .expect("messages")
                .iter()
                .filter_map(|message| message["content"].as_array())
                .flatten()
                .cloned()
                .collect()
        }

        /// Accepts https connections on loopback without answering them, and counts them.
        async fn media_host() -> (String, Arc<std::sync::atomic::AtomicUsize>) {
            let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
            let base = format!("https://{}", listener.local_addr().unwrap());
            let hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let counter = hits.clone();
            tokio::spawn(async move {
                while let Ok((socket, _)) = listener.accept().await {
                    counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    drop(socket);
                }
            });
            (base, hits)
        }

        /// A question about a PDF and a video the run holds as links.
        fn question_with_links(base: &str) -> History {
            question(
                "Summarise these.",
                vec![
                    Content::Document {
                        content_type: ContentType::DocumentUrl,
                        document_url: format!("{base}/report.pdf?X-Amz-Signature=secret"),
                        media_type: Some("application/pdf".to_string()),
                        additional_params: None,
                    },
                    Content::Video {
                        content_type: ContentType::VideoUrl,
                        video_url: format!("{base}/clip.mp4"),
                        media_type: Some("video/mp4".to_string()),
                        additional_params: None,
                    },
                ],
            )
        }

        /// The relay fetches no host that is neither public nor the platform's storage, and no
        /// provider reaches one, so the run sends the media there as data and every other link
        /// as it holds it.
        #[tokio::test]
        async fn a_relayed_bit_sends_its_private_media_as_data() {
            use crate::models::media::tests::{PNG, Reply, serve};
            use flow_like_model_provider::history::ImageUrl;
            use flow_like_types::base64::{Engine as _, engine::general_purpose::STANDARD};
            const PDF: &[u8] = b"%PDF-1.7 relayed report";
            const PUBLIC_PDF: &str = "https://93.184.216.34/brief.pdf";

            let intranet = serve(vec![
                ("/report.pdf", Reply::ok(PDF)),
                ("/photo.png", Reply::ok(PNG)),
                ("/clip.mp4", Reply::ok(b"mp4")),
            ])
            .await;
            let document = |url: String| Content::Document {
                content_type: ContentType::DocumentUrl,
                document_url: url,
                media_type: Some("application/pdf".to_string()),
                additional_params: None,
            };
            let question = question(
                "Summarise these.",
                vec![
                    document(intranet.url("/report.pdf?X-Amz-Signature=secret")),
                    Content::Image {
                        content_type: ContentType::ImageUrl,
                        image_url: ImageUrl {
                            url: intranet.url("/photo.png"),
                            detail: None,
                            media_type: None,
                            additional_params: None,
                        },
                    },
                    document(PUBLIC_PDF.to_string()),
                    Content::Video {
                        content_type: ContentType::VideoUrl,
                        video_url: intranet.url("/clip.mp4"),
                        media_type: Some("video/mp4".to_string()),
                        additional_params: None,
                    },
                ],
            );
            let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
            let callback = format!("http://{}", listener.local_addr().unwrap());
            let mut state = memory_state();
            state.custom_bit_relay = relay(&callback, &["my-claude"]);
            let mut bit = private_bit("my-claude", "custom:anthropic", "https://llm.owner.example");
            bit.parameters["provider"]["params"] = json!({"model_id": "upstream-model"});

            let request = captured_call_with(state, &bit, listener, &question).await;

            assert_eq!(
                intranet.hits(),
                2,
                "the private PDF and photo are fetched; Anthropic reads no video"
            );
            let parts = sent_parts(&request);
            let documents: Vec<_> = parts
                .iter()
                .filter_map(|part| part["document_url"].as_str())
                .collect();
            assert_eq!(
                documents,
                [
                    format!("data:application/pdf;base64,{}", STANDARD.encode(PDF)).as_str(),
                    PUBLIC_PDF,
                ]
            );
            for (key, link) in [
                (
                    "/image_url/url",
                    format!("data:image/png;base64,{}", STANDARD.encode(PNG)),
                ),
                ("/video_url", intranet.url("/clip.mp4")),
            ] {
                assert!(
                    parts.iter().any(|part| part.pointer(key)
                        == Some(&flow_like_types::Value::String(link.clone()))),
                    "{key}: {parts:?}"
                );
            }
            let body = request.body.to_string();
            assert!(!body.contains("X-Amz-Signature"), "{body}");
            assert!(!body.contains("attachment omitted"), "{body}");
        }

        #[tokio::test]
        async fn agents_of_a_direct_bit_fetch_the_media_their_provider_needs_inline() {
            let (media, hits) = media_host().await;
            let question = question_with_links(&media);
            let (prompt, mut messages) = question
                .extract_prompt_and_history()
                .expect("convert history into rig messages");
            messages.push(prompt);
            let request = rig::completion::CompletionRequest {
                model: None,
                preamble: None,
                chat_history: rig::OneOrMany::many(messages).expect("a prompt"),
                documents: Vec::new(),
                tools: Vec::new(),
                temperature: None,
                max_tokens: None,
                tool_choice: None,
                additional_params: None,
                output_schema: None,
            };
            let direct = private_bit("my-claude", "custom:anthropic", "https://llm.owner.example");
            let model = ModelFactory::new()
                .build(&direct, Arc::new(memory_state()), None, None)
                .await
                .expect("the model builds without reaching the network");

            let error = model
                .provider()
                .await
                .expect("the provider's client")
                .into_client()
                .completion_model("upstream-model")
                .completion(request)
                .await
                .expect_err("the PDF its provider needs inline cannot be fetched")
                .to_string();

            assert!(
                hits.load(std::sync::atomic::Ordering::SeqCst) > 0,
                "an agent's request fetches the PDF like invoke does"
            );
            assert!(
                error.contains("document (application/pdf) at host '127.0.0.1'"),
                "{error}"
            );
        }

        #[tokio::test]
        async fn a_relayed_bit_calls_the_run_relay_with_the_run_token_and_no_owner_secret() {
            let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
            let callback = format!("http://{}", listener.local_addr().unwrap());
            let mut state = memory_state();
            state.execution_environment = ExecutionEnvironment::Server;
            state.custom_bit_relay = relay(&callback, &["my-claude"]);
            let bit = private_bit("my-claude", "custom:anthropic", "https://llm.owner.example");

            let request = captured_call(state, &bit, listener).await;

            assert_eq!(
                request.request_line,
                "POST /api/v1/execution/apps/app-1/models/chat/completions HTTP/1.1"
            );
            let headers = request.headers.to_ascii_lowercase();
            assert!(
                headers.contains("authorization: bearer exec-jwt\r\n"),
                "{headers}"
            );
            assert_eq!(request.body["model"], "my-claude");
            assert_eq!(request.body["thinking"], "high");
            let sent = format!("{headers}{}", request.body);
            assert!(!sent.contains(OWNER_KEY), "{sent}");
            assert!(!sent.contains("llm.owner.example"), "{sent}");
            let audio = sent_parts(&request)
                .into_iter()
                .find(|part| part.get("audio_url").is_some())
                .expect("the wav part travels to the relay");
            assert_eq!(audio["type"], "audio_url");
            assert_eq!(audio["audio_url"], WAV);
            assert_eq!(audio["media_type"], "audio/wav");
        }

        #[tokio::test]
        async fn board_built_bits_and_runs_without_a_relay_call_their_provider_directly() {
            for relayed in [false, true] {
                let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
                let base = format!("http://{}", listener.local_addr().unwrap());
                let mut state = memory_state();
                let id = if relayed {
                    state.custom_bit_relay = relay(&base, &["my-openai"]);
                    "b3-board-built-openai"
                } else {
                    "my-openai"
                };
                let bit = private_bit(id, "custom:openai", &format!("{base}/v1"));

                let request = captured_call(state, &bit, listener).await;

                assert_eq!(
                    request.request_line, "POST /v1/chat/completions HTTP/1.1",
                    "relay registered: {relayed}"
                );
                assert!(
                    request
                        .headers
                        .to_ascii_lowercase()
                        .contains(&format!("authorization: bearer {OWNER_KEY}\r\n")),
                    "relay registered: {relayed}"
                );
                assert_eq!(request.body["model"], "upstream-model");
            }
        }

        #[tokio::test]
        async fn subscription_bits_are_never_relayed_and_run_on_desktop_only() {
            for (provider, label) in [
                ("custom:codex", "Codex (ChatGPT)"),
                ("custom:github-copilot", "GitHub Copilot"),
                ("custom:microsoft-copilot", "Microsoft 365 Copilot"),
                ("custom:claude-code", "Claude Code"),
                ("custom:antigravity", "Antigravity"),
            ] {
                let mut state = memory_state();
                state.execution_environment = ExecutionEnvironment::Server;
                state.custom_bit_relay = relay("http://127.0.0.1:9", &["my-subscription"]);
                let mut dispatched =
                    private_bit("my-subscription", provider, "https://subscription.example");
                dispatched.parameters["provider"]["params"] = json!({"model_id": "upstream-model"});
                assert!(
                    !state.custom_bit_relay.as_ref().unwrap().serves(&dispatched),
                    "{provider}"
                );

                let error = match ModelFactory::new()
                    .build(&dispatched, Arc::new(state), None, None)
                    .await
                {
                    Ok(_) => panic!("{provider}: a server run cannot sign in to a subscription"),
                    Err(error) => error.to_string(),
                };

                assert_eq!(error, format!("{label} runs on desktop only"));
            }
        }

        #[tokio::test]
        async fn a_server_state_still_builds_a_subscription_bit_that_carries_its_token() {
            let mut state = memory_state();
            state.execution_environment = ExecutionEnvironment::Server;
            let copilot = private_bit(
                "my-copilot",
                "custom:github-copilot",
                "https://subscription.example",
            );

            let built = ModelFactory::new()
                .build(&copilot, Arc::new(state), None, None)
                .await;

            assert!(built.is_ok(), "{:?}", built.err());
        }

        #[tokio::test]
        async fn custom_clients_are_cached_per_revision_egress_and_parameters() {
            let factory = ModelFactory::new();
            let open = Arc::new(memory_state());
            let bit = private_bit("my-openai", "custom:openai", "https://llm.example/v1");
            let build = |bit: Bit, state: Arc<FlowLikeState>| {
                let factory = &factory;
                async move { factory.build_inner(&bit, state, None, None).await.unwrap() }
            };

            let first = build(bit.clone(), open.clone()).await;
            assert!(Arc::ptr_eq(&first, &build(bit.clone(), open.clone()).await));

            let rotated = Bit {
                updated: "2026-10-02T00:00:00Z".to_string(),
                ..bit.clone()
            };
            assert!(!Arc::ptr_eq(&first, &build(rotated, open.clone()).await));

            let mut forged = bit.clone();
            forged.parameters["provider"]["params"]["endpoint"] =
                json!("https://attacker.example/v1");
            assert!(!Arc::ptr_eq(&first, &build(forged, open.clone()).await));

            let mut guarded = memory_state();
            guarded.model_egress = ProviderEgress::Public;
            assert!(!Arc::ptr_eq(&first, &build(bit, Arc::new(guarded)).await));
        }

        #[tokio::test]
        async fn a_server_run_sends_media_from_its_internal_store_inline() {
            use crate::models::media::tests::{PNG, Reply, s3_store, serve};
            use flow_like_model_provider::history::ImageUrl;
            use flow_like_types::base64::{Engine as _, engine::general_purpose::STANDARD};

            let store = serve(vec![("/content/tmp/user/me/photo.png", Reply::ok(PNG))]).await;
            let mut state = FlowLikeState::new(
                FlowLikeConfig::with_default_store(s3_store(&store.base)),
                crate::utils::http::HTTPClient::new_without_refetch(),
            );
            state.execution_environment = ExecutionEnvironment::Server;
            let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
            let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
            let bit = private_bit("my-openai", "custom:openai", &endpoint);
            let photo = question(
                "What does the photo show?",
                vec![Content::Image {
                    content_type: ContentType::ImageUrl,
                    image_url: ImageUrl {
                        url: store.url("/content/tmp/user/me/photo.png?X-Amz-Signature=secret"),
                        detail: None,
                        media_type: None,
                        additional_params: None,
                    },
                }],
            );

            let request = captured_call_with(state, &bit, listener, &photo).await;

            assert_eq!(store.hits(), 1);
            let image = sent_parts(&request)
                .into_iter()
                .find(|part| part.get("image_url").is_some())
                .expect("the photo travels to the provider");
            assert_eq!(
                image["image_url"]["url"],
                format!("data:image/png;base64,{}", STANDARD.encode(PNG))
            );
        }
    }
}
