use std::{
    collections::{HashMap, HashSet},
    hash::{Hash, Hasher},
    sync::Arc,
};

use crate::{
    bit::{Bit, BitModelPreference, BitTypes},
    hub::{BitSearchQuery, Hub, bit_exists_on_hub, hub_api_url, hub_origin},
    models::device::DeviceModelProbe,
    state::CompletionModelCapabilities,
    utils::http::HTTPClient,
};
use flow_like_types::{Result, Value, anyhow, tokio::task};
use futures::{StreamExt, future::join_all};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

mod home;
pub use home::validate_home_layout;

#[cfg(test)]
mod bit_sync_tests;

fn split_profile_bit_reference(reference: &str) -> Option<(&str, &str)> {
    let (hub, bit_id) = reference.rsplit_once(':')?;
    if hub.trim().is_empty() || bit_id.trim().is_empty() {
        return None;
    }

    Some((hub, bit_id))
}

/// The Bit id a reference names, whether written `id` or `hub:id`.
pub fn bit_reference_id(reference: &str) -> &str {
    split_profile_bit_reference(reference).map_or(reference, |(_, id)| id)
}

/// One key per hub however its address is spelled: `api.example.com`,
/// `https://api.example.com/` and `https://api.example.com/api/v1` are one hub.
fn hub_identity(hub: &str) -> String {
    hub_api_url(hub, true, &[])
        .ok()
        .map(|url| url.origin())
        .filter(url::Origin::is_tuple)
        .map_or_else(
            || hub.trim().to_ascii_lowercase(),
            |origin| origin.ascii_serialization(),
        )
}

/// What the host can run while a model is selected, and how candidates are probed.
struct ModelSelection {
    only_hosted: bool,
    capabilities: Option<CompletionModelCapabilities>,
    devices: Option<DeviceModelProbe>,
    unavailable_model: Option<String>,
}

impl ModelSelection {
    /// `bit` with its preference score when this host can run it.
    fn candidate(
        &self,
        bit: Bit,
        preference: &BitModelPreference,
        multimodal: bool,
    ) -> Option<(f32, Bit)> {
        if !self.admits(&bit) || (multimodal && !bit.is_multimodal()) {
            return None;
        }
        let score = bit.score(preference).ok()?;
        Some((score, bit))
    }

    /// Whether this host can run `bit` in-process or have its model host serve it.
    fn admits(&self, bit: &Bit) -> bool {
        let routed = self
            .devices
            .as_ref()
            .is_some_and(|devices| devices.may_route(bit));
        Profile::model_matches_host_filter(bit, self.only_hosted, self.capabilities, routed)
    }

    async fn is_available(&self, bit: &Bit) -> bool {
        Profile::model_available(bit, self.capabilities, self.devices.as_ref()).await
    }
}

/// Model selection ended without a model the asking host can run. A retry changes nothing:
/// the profile needs another language model, or the caller another pick.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NoRunnableModel {
    /// Nothing the profile offers is available on the host.
    InProfile,
    /// The model the caller named needs a local completion runtime the host lacks.
    Named { model_id: String },
    /// The model the caller named is neither a custom model nor on a hub the profile reads.
    Unknown { model_id: String },
}

impl std::fmt::Display for NoRunnableModel {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InProfile => formatter.write_str("No available model found in this profile"),
            Self::Named { model_id } => write!(
                formatter,
                "Model {model_id} requires a local completion runtime that this host cannot execute"
            ),
            Self::Unknown { model_id } => write!(
                formatter,
                "Model {model_id} is not a custom model or on any hub of this profile"
            ),
        }
    }
}

impl std::error::Error for NoRunnableModel {}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, Hash, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ConnectionMode {
    Default,
    Straight,
    Step,
    SmoothStep,
    SimpleBezier,
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, Hash, PartialEq, Eq)]
pub struct Settings {
    pub connection_mode: ConnectionMode,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            connection_mode: ConnectionMode::SimpleBezier,
        }
    }
}
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, Hash, PartialEq, Eq)]
pub struct ProfileApp {
    pub app_id: String,
    pub favorite: bool,
    pub favorite_order: Option<i32>,
    pub pinned: bool,
    pub pinned_order: Option<i32>,
}

impl ProfileApp {
    pub fn new(app_id: String) -> Self {
        Self {
            app_id,
            favorite: false,
            favorite_order: None,
            pinned: false,
            pinned_order: None,
        }
    }
}

const MAX_HIDDEN_BOTS: usize = 500;
const MAX_HIDDEN_BOT_ID_LEN: usize = 200;
const MAX_PINNED_BOTS: usize = 100;

fn normalize_bot_keys(
    ids: Vec<String>,
    (kind, verb): (&str, &str),
    max: usize,
) -> Result<Vec<String>, String> {
    let mut seen = HashSet::new();
    let mut keys = Vec::with_capacity(ids.len());
    for id in ids {
        let id = id.trim();
        if id.is_empty() || id.len() > MAX_HIDDEN_BOT_ID_LEN {
            return Err(format!(
                "A {kind} bot id must have 1 to {MAX_HIDDEN_BOT_ID_LEN} characters"
            ));
        }
        if seen.insert(id.to_string()) {
            keys.push(id.to_string());
        }
    }
    if keys.len() > max {
        return Err(format!(
            "A profile can {verb} at most {max} bots, got {}",
            keys.len()
        ));
    }
    Ok(keys)
}

/// The bot ids a profile hides, trimmed and without repeats, in the order given.
pub fn normalize_hidden_bots(ids: Vec<String>) -> Result<Vec<String>, String> {
    normalize_bot_keys(ids, ("hidden", "hide"), MAX_HIDDEN_BOTS)
}

/// The bot keys a profile pins, trimmed and without repeats, in the order given.
pub fn normalize_pinned_bots(ids: Vec<String>) -> Result<Vec<String>, String> {
    normalize_bot_keys(ids, ("pinned", "pin"), MAX_PINNED_BOTS)
}

fn default_secure() -> bool {
    true
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, Hash, PartialEq, Eq)]
pub struct ProfileShortcut {
    pub id: String,
    #[serde(rename = "profileId")]
    pub profile_id: String,
    pub label: String,
    pub path: String,
    #[serde(rename = "appId")]
    pub app_id: Option<String>,
    pub icon: Option<String>,
    pub order: i32,
    #[serde(rename = "createdAt")]
    pub created_at: String,
}

/// A user-owned private bit carried inline on the profile (custom provider
/// configs or private HuggingFace models). `Bit` cannot derive `Hash`/`Eq`
/// (untyped `parameters`), so equality and hashing go through the canonical
/// JSON serialization.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, Default)]
#[serde(transparent)]
pub struct ProfileCustomBit(pub Bit);

impl ProfileCustomBit {
    fn canonical(&self) -> String {
        flow_like_types::json::to_string(&self.0).unwrap_or_default()
    }
}

impl PartialEq for ProfileCustomBit {
    fn eq(&self, other: &Self) -> bool {
        self.canonical() == other.canonical()
    }
}

impl Eq for ProfileCustomBit {}

impl Hash for ProfileCustomBit {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.canonical().hash(state);
    }
}

fn default_template_bot_appearance() -> Value {
    serde_json::json!({ "kind": "pip" })
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq, Eq)]
pub struct TemplateBot {
    #[serde(default = "flow_like_types::create_id")]
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub instructions: Option<String>,
    #[serde(default = "default_template_bot_appearance")]
    pub appearance: Value,
    #[serde(default)]
    pub preset_id: Option<String>,
    #[serde(default)]
    pub model: Option<Value>,
    #[serde(default)]
    pub embedding_model: Option<String>,
    #[serde(default)]
    pub stt_model: Option<String>,
    #[serde(default)]
    pub tts_model: Option<String>,
    #[serde(default)]
    pub image_model: Option<String>,
    #[serde(default)]
    pub vision_model: Option<String>,
    #[serde(default)]
    pub subtask_model: Option<String>,
    #[serde(default)]
    pub classification: Option<Value>,
    #[serde(default)]
    pub capabilities: Vec<String>,
    #[serde(default)]
    pub location: Option<String>,
    #[serde(default)]
    pub app_ids: Vec<String>,
    #[serde(default)]
    pub others_can_invite: bool,
}

impl Hash for TemplateBot {
    fn hash<H: Hasher>(&self, state: &mut H) {
        serde_json::to_string(self).unwrap_or_default().hash(state);
    }
}

#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, Hash, PartialEq, Eq)]
pub struct Profile {
    #[serde(default = "flow_like_types::create_id")]
    pub id: String,
    pub name: String,
    pub description: Option<String>,
    #[serde(default)]
    pub icon: Option<String>,
    pub thumbnail: Option<String>,
    #[serde(default)]
    pub interests: Vec<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub hub: String,
    #[serde(default = "default_secure")]
    pub secure: bool,
    #[serde(default)]
    pub hubs: Vec<String>,
    #[serde(default)]
    pub apps: Option<Vec<ProfileApp>>,
    #[serde(default)]
    pub shortcuts: Option<Vec<ProfileShortcut>>,
    /// Bots this profile leaves out of its crew, pickers and Home. A custom bot goes by its id,
    /// a built-in one by its system key, so the choice holds for its account and device rows.
    /// Hiding is a view filter: the bot keeps running and stays reachable through its chats.
    #[serde(default)]
    pub hidden_bots: Vec<String>,
    /// Bots this profile pins to the menu, in order. Entries are named like `hidden_bots`.
    #[serde(default)]
    pub pinned_bots: Vec<String>,
    #[serde(default)]
    pub home_layout: Option<Value>,
    #[serde(default)]
    pub home_default_id: Option<String>,
    #[serde(default)]
    pub theme: Option<Value>,
    pub bits: Vec<String>, // hub:id
    /// User-owned private bits. Only the owner's desktop and the hub hold their
    /// provider secrets. Server runs carry secret-free views (provider and
    /// model, no key or endpoint) and call them through the hub's model relay;
    /// the browser client and the server profile row never see a secret.
    /// Schema-wise these are plain `Bit`s (the wrapper is serde-transparent);
    /// `schemars(with)` keeps the generated schema referencing `Bit` instead
    /// of minting a duplicate inline type, which would cascade renames through
    /// the quicktype-generated TS.
    #[serde(default)]
    #[schemars(with = "Vec<Bit>")]
    pub custom_bits: Vec<ProfileCustomBit>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub template_bots: Vec<TemplateBot>,
    #[serde(default)]
    pub settings: Settings,
    pub updated: String,
    pub created: String,
}

impl Default for Profile {
    fn default() -> Self {
        Self {
            id: flow_like_types::create_id(),
            name: "".to_string(),
            description: Some("".to_string()),
            thumbnail: Some("".to_string()),
            hub: "".to_string(),
            secure: true,
            hubs: vec![],
            bits: vec![],
            custom_bits: vec![],
            template_bots: vec![],
            icon: Some("".to_string()),
            interests: vec![],
            tags: vec![],
            apps: Some(vec![]),
            shortcuts: Some(vec![]),
            hidden_bots: vec![],
            pinned_bots: vec![],
            home_layout: None,
            home_default_id: None,
            theme: None,
            settings: Settings {
                connection_mode: ConnectionMode::SimpleBezier,
            },
            updated: "".to_string(),
            created: "".to_string(),
        }
    }
}

impl Profile {
    fn is_self_hosted_provider_name(provider_name: &str) -> bool {
        matches!(
            provider_name.trim().to_ascii_lowercase().as_str(),
            "local"
                | "local:any-tts"
                | "llama.cpp"
                | "llamacpp"
                | "ollama"
                | "custom:ollama"
                | "lmstudio"
                | "custom:lmstudio"
                | "mlx"
                | crate::models::device::DEVICE_PROVIDER_NAME
        )
    }

    /// Check if a bit is a local model (requires local hosting capabilities)
    fn is_local_model(bit: &Bit) -> bool {
        if let Some(parameters) = bit.try_to_systemone() {
            return Self::is_self_hosted_provider_name(&parameters.provider.provider_name);
        }
        if bit.try_to_provider().is_some_and(|provider| {
            flow_like_model_provider::llm::external::ExternalProvider::from_provider_name(
                &provider.provider_name,
            )
            .is_some_and(|kind| kind.requires_local_credentials(&provider))
        }) {
            return true;
        }
        if bit.bit_type == crate::bit::BitTypes::Tts {
            return true;
        }

        if let Ok(llm_params) =
            flow_like_types::json::from_value::<crate::bit::LLMParameters>(bit.parameters.clone())
        {
            if Self::is_self_hosted_provider_name(&llm_params.provider.provider_name) {
                return true;
            }
        } else if let Ok(vlm_params) =
            flow_like_types::json::from_value::<crate::bit::VLMParameters>(bit.parameters.clone())
            && Self::is_self_hosted_provider_name(&vlm_params.provider.provider_name)
        {
            return true;
        }

        false
    }

    fn can_execute_completion_model(bit: &Bit, capabilities: CompletionModelCapabilities) -> bool {
        if bit.try_to_provider().is_some_and(|provider| {
            flow_like_model_provider::llm::external::ExternalProvider::from_provider_name(
                &provider.provider_name,
            )
            .is_some_and(|kind| kind.requires_local_credentials(&provider))
        }) {
            return capabilities.local_credentials;
        }
        if bit.is_mlx_model() {
            return capabilities.mlx;
        }
        if bit.is_device_model() {
            return capabilities.device_models;
        }

        let requires_local_server = bit
            .try_to_provider()
            .is_some_and(|provider| provider.provider_name.trim().eq_ignore_ascii_case("local"));
        !requires_local_server || capabilities.local_server
    }

    /// `routed`: the device's model host may serve `bit`, so it needs no runtime in this process.
    fn model_matches_host_filter(
        bit: &Bit,
        only_hosted: bool,
        capabilities: Option<CompletionModelCapabilities>,
        routed: bool,
    ) -> bool {
        if only_hosted && Self::is_local_model(bit) {
            return false;
        }
        routed
            || capabilities
                .is_none_or(|capabilities| Self::can_execute_completion_model(bit, capabilities))
    }

    async fn external_model_available(
        bit: &Bit,
        capabilities: Option<CompletionModelCapabilities>,
    ) -> bool {
        let Some(provider) = bit.try_to_provider() else {
            return true;
        };
        if flow_like_model_provider::llm::external::ExternalProvider::from_provider_name(
            &provider.provider_name,
        )
        .is_none()
        {
            return true;
        }
        let available = flow_like_model_provider::llm::external::check_available(
            &provider,
            capabilities.is_some_and(|caps| caps.local_credentials),
        )
        .await;
        if available.is_err() {
            // Do not log provider parameters or upstream bodies: they can contain credentials.
            tracing::debug!(bit_id = %bit.id, "Skipping unavailable external model");
        }
        available.is_ok()
    }

    /// Bits the device's model host serves are available when its router answers them, and device
    /// models when the probe reaches them, which may prompt the user to unlock the device. Without
    /// a probe device models are unreachable, and a Bit the router does not serve needs its runtime
    /// in this process.
    async fn model_available(
        bit: &Bit,
        capabilities: Option<CompletionModelCapabilities>,
        devices: Option<&DeviceModelProbe>,
    ) -> bool {
        if let Some(devices) = devices
            && let Some(available) = devices.availability(bit).await
        {
            return available;
        }
        if bit.is_device_model() {
            return false;
        }
        capabilities
            .is_none_or(|capabilities| Self::can_execute_completion_model(bit, capabilities))
            && Self::external_model_available(bit, capabilities).await
    }

    /// Personal providers and device models can be unavailable at run time; a saved preference
    /// for one falls back instead of failing.
    fn falls_back_when_unavailable(bit: &Bit) -> bool {
        bit.is_device_model()
            || bit.try_to_provider().is_some_and(|provider| {
                flow_like_model_provider::llm::external::ExternalProvider::from_provider_name(
                    &provider.provider_name,
                )
                .is_some()
            })
    }

    /// Gets the best model based on the preference
    /// `remote = true` skips this profile's own bits entirely and scores the whole
    /// hub catalog instead — recommendation/discovery only. Anything that runs on
    /// the user's behalf must pass `false`, or it can land on a model their plan
    /// does not include.
    /// When only_hosted=true, filters out local models that require hosting capabilities
    pub async fn get_best_model(
        &self,
        preference: &BitModelPreference,
        multimodal: bool,
        remote: bool,
        http_client: Arc<HTTPClient>,
    ) -> Result<Bit> {
        self.get_best_model_filtered(preference, multimodal, remote, false, http_client)
            .await
    }

    /// Resolve an explicitly selected model or choose the best profile model
    /// that this host can execute.
    ///
    /// `capabilities` applies to both paths. This matters for explicit model
    /// IDs, which otherwise bypass automatic filtering and can reach an
    /// unsupported local runtime. `devices` probes device candidates and, on a
    /// device, the Bits its model host serves; any unavailable one is skipped
    /// for the next candidate.
    pub async fn resolve_completion_model(
        &self,
        model_id: Option<&str>,
        preference: &BitModelPreference,
        multimodal: bool,
        capabilities: CompletionModelCapabilities,
        devices: Option<&DeviceModelProbe>,
        http_client: Arc<HTTPClient>,
    ) -> Result<Bit> {
        let mut selection = ModelSelection {
            only_hosted: false,
            capabilities: Some(capabilities),
            devices: devices.map(DeviceModelProbe::for_selection),
            unavailable_model: None,
        };
        if let Some(model_id) = model_id {
            let bit = self
                .find_selected_model(model_id, http_client.clone())
                .await?;
            if Self::falls_back_when_unavailable(&bit) {
                if selection.admits(&bit) && selection.is_available(&bit).await {
                    return Ok(bit);
                }
                // An unavailable personal provider must not strand a saved use-case preference.
                tracing::debug!(bit_id = %bit.id, "Falling back from unavailable model");
                selection.unavailable_model = Some(bit.id);
            } else if !selection.admits(&bit) {
                return Err(NoRunnableModel::Named {
                    model_id: model_id.to_string(),
                }
                .into());
            } else {
                return Ok(bit);
            }
        }

        self.get_best_model_filtered_inner(preference, multimodal, false, &selection, http_client)
            .await
    }

    /// Resolve a model the user explicitly selected for this run. An unavailable selection is
    /// reported to the caller; saved preferences and automatic selection keep their fallback path.
    /// Custom models may come from the user's hydrated library without profile activation.
    pub async fn resolve_explicit_completion_model(
        &self,
        model_id: &str,
        capabilities: CompletionModelCapabilities,
        devices: Option<&DeviceModelProbe>,
        http_client: Arc<HTTPClient>,
    ) -> Result<Bit> {
        let bit = self.find_selected_model(model_id, http_client).await?;
        if !matches!(bit.bit_type, BitTypes::Llm | BitTypes::Vlm) {
            return Err(anyhow!(
                "Selected model `{model_id}` is not a completion model. Choose a language model."
            ));
        }
        let provider = bit.try_to_provider().ok_or_else(|| {
            anyhow!(
                "Selected model `{model_id}` has invalid completion parameters. Check its model settings."
            )
        })?;
        let devices = devices.map(DeviceModelProbe::for_selection);
        if let Some(devices) = &devices
            && let Some(available) = devices.availability(&bit).await
        {
            return if available {
                Ok(bit)
            } else {
                Err(anyhow!(
                    "Selected model `{model_id}` is unavailable on its device. Connect that device or choose another model."
                ))
            };
        }
        if bit.is_device_model() {
            return Err(anyhow!(
                "Selected model `{model_id}` needs a device connection. Connect that device or choose another model."
            ));
        }
        if flow_like_model_provider::llm::external::ExternalProvider::from_provider_name(
            &provider.provider_name,
        )
        .is_some()
        {
            flow_like_model_provider::llm::external::check_available(
                &provider,
                capabilities.local_credentials,
            )
            .await
            .map_err(|error| anyhow!("Selected model `{model_id}` is unavailable: {error}"))?;
        } else if !Self::can_execute_completion_model(&bit, capabilities) {
            return Err(NoRunnableModel::Named {
                model_id: model_id.to_string(),
            }
            .into());
        }
        Ok(bit)
    }

    /// Honor a chat choice only while it remains an active, executable completion model.
    /// Stale browser selections use the same profile fallback as automatic selection.
    pub async fn resolve_chat_completion_model(
        &self,
        model_id: &str,
        preference: &BitModelPreference,
        require_vlm: bool,
        capabilities: CompletionModelCapabilities,
        devices: Option<&DeviceModelProbe>,
        http_client: Arc<HTTPClient>,
    ) -> Result<Bit> {
        let multimodal = require_vlm || preference.multimodal == Some(true);
        let mut selection = ModelSelection {
            only_hosted: false,
            capabilities: Some(capabilities),
            devices: devices.map(DeviceModelProbe::for_selection),
            unavailable_model: None,
        };
        let reference = self
            .bits
            .iter()
            .find(|reference| bit_reference_id(reference) == model_id);
        if let Some(reference) = reference
            && let Ok(bit) = self.get_profile_bit(reference, http_client.clone()).await
            && matches!(bit.bit_type, BitTypes::Llm | BitTypes::Vlm)
            && bit.score(preference).is_ok()
            && (!multimodal || bit.is_multimodal())
            && selection.admits(&bit)
        {
            if selection.is_available(&bit).await {
                return Ok(bit);
            }
            selection.unavailable_model = Some(bit.id);
        }

        self.get_best_model_filtered_inner(preference, multimodal, false, &selection, http_client)
            .await
    }

    /// Select the first available SystemOne Bit in this profile's activated model order.
    pub async fn find_decision_model(
        &self,
        capabilities: CompletionModelCapabilities,
        devices: Option<&DeviceModelProbe>,
        http_client: Arc<HTTPClient>,
    ) -> Result<Bit> {
        let selection = ModelSelection {
            only_hosted: false,
            capabilities: Some(capabilities),
            devices: devices.map(DeviceModelProbe::for_selection),
            unavailable_model: None,
        };
        let mut seen = HashSet::new();
        for bit_ref in &self.bits {
            let bit = match self.get_profile_bit(bit_ref, http_client.clone()).await {
                Ok(bit) => bit,
                Err(error) => {
                    tracing::warn!(bit = %bit_ref, %error, "Skipping unresolved profile bit");
                    continue;
                }
            };
            let Some(parameters) = bit.try_to_systemone() else {
                continue;
            };
            if !seen.insert(bit.id.clone())
                || parameters.context_length == 0
                || !selection.admits(&bit)
            {
                continue;
            }
            let available = if crate::models::systemone::supports_provider(
                &parameters.provider.provider_name,
            ) {
                selection.is_available(&bit).await
            } else if let Some(devices) = &selection.devices {
                // Device endpoints are resolved before the factory's native provider dispatch.
                devices.availability(&bit).await == Some(true)
            } else {
                false
            };
            if available {
                return Ok(bit);
            }
        }
        Err(anyhow!(
            "No available SystemOne decision model found in this profile"
        ))
    }

    /// Create a copy of this profile with only hosted models (filters out local models)
    /// This is useful for cloud deployments where local models cannot be hosted
    pub fn filter_hosted_only(&self) -> Self {
        let mut filtered = self.clone();
        filtered.bits.retain(|_bit_ref| {
            // We can't check the actual bit without fetching it from the hub,
            // so we filter based on known patterns in the bit reference
            // Desktop app will use the full profile; cloud will use filtered
            true // Keep all for now - actual filtering happens in get_best_model_filtered
        });
        filtered
    }

    /// Gets the best model based on the preference with filtering options
    /// When only_hosted=true, filters out local models that require hosting capabilities
    pub async fn get_best_model_filtered(
        &self,
        preference: &BitModelPreference,
        multimodal: bool,
        remote: bool,
        only_hosted: bool,
        http_client: Arc<HTTPClient>,
    ) -> Result<Bit> {
        let selection = ModelSelection {
            only_hosted,
            capabilities: None,
            devices: None,
            unavailable_model: None,
        };
        self.get_best_model_filtered_inner(preference, multimodal, remote, &selection, http_client)
            .await
    }

    async fn get_best_model_filtered_inner(
        &self,
        preference: &BitModelPreference,
        multimodal: bool,
        remote: bool,
        selection: &ModelSelection,
        http_client: Arc<HTTPClient>,
    ) -> Result<Bit> {
        let multimodal = multimodal || preference.multimodal.unwrap_or(false);
        let mut candidates: Vec<(f32, Bit)> = self
            .activated_custom_bits()
            .into_iter()
            .filter_map(|bit| selection.candidate(bit.clone(), preference, multimodal))
            .collect();

        if !remote {
            for bit_ref in &self.bits {
                let bit = match self.get_profile_bit(bit_ref, http_client.clone()).await {
                    Ok(bit) => bit,
                    Err(err) => {
                        tracing::warn!(
                            bit = %bit_ref,
                            error = %err,
                            "Skipping unresolved profile bit"
                        );
                        continue;
                    }
                };
                candidates.extend(selection.candidate(bit, preference, multimodal));
            }

            return Self::select_available_model(candidates, selection).await;
        }

        let preference = preference.parse();
        let hub_models = self.hub_completion_models(http_client).await?;
        candidates.extend(
            hub_models
                .into_iter()
                .filter_map(|bit| selection.candidate(bit, &preference, multimodal)),
        );
        Self::select_available_model(candidates, selection).await
    }

    /// Every LLM and VLM the profile's hubs list; a hub that fails to answer is skipped.
    async fn hub_completion_models(&self, http_client: Arc<HTTPClient>) -> Result<Vec<Bit>> {
        let query = BitSearchQuery::builder()
            .with_bit_types(vec![BitTypes::Vlm, BitTypes::Llm])
            .build();
        let mut bits: HashMap<String, Bit> = HashMap::new();
        for hub in self.get_available_hubs(http_client).await? {
            if let Ok(models) = hub.search_bit(&query).await {
                bits.extend(models.into_iter().map(|bit| (bit.id.clone(), bit)));
            }
        }
        Ok(bits.into_values().collect())
    }

    async fn select_available_model(
        mut candidates: Vec<(f32, Bit)>,
        selection: &ModelSelection,
    ) -> Result<Bit> {
        // Stable sorting preserves profile order for equal scores. Probe only
        // candidates that can win, and never probe a hydrated Bit twice.
        candidates.sort_by(|a, b| b.0.total_cmp(&a.0));
        let mut seen: HashSet<String> = selection.unavailable_model.iter().cloned().collect();
        for (_, bit) in candidates {
            if seen.insert(bit.id.clone()) && selection.is_available(&bit).await {
                return Ok(bit);
            }
        }
        Err(NoRunnableModel::InProfile.into())
    }

    /// Looks up a user-owned custom bit carried on this profile by id. Resolves
    /// against everything hydrated into `custom_bits`, activated or not: picking
    /// a model explicitly is the activation.
    pub fn custom_bit(&self, bit_id: &str) -> Option<Bit> {
        self.custom_bits
            .iter()
            .map(|custom| &custom.0)
            .find(|bit| bit.id == bit_id)
            .cloned()
    }

    /// The custom bits this profile activated through its `bits` references.
    /// Hosts may hydrate `custom_bits` with the user's whole library so an
    /// explicitly selected model always resolves; discovery — best-model
    /// scoring and search — stays scoped to the profile's own line-up.
    fn activated_custom_bits(&self) -> Vec<&Bit> {
        let activated: HashSet<&str> = self
            .bits
            .iter()
            .map(|reference| {
                reference
                    .rsplit_once(':')
                    .map_or(reference.as_str(), |(_, id)| id)
            })
            .collect();

        self.custom_bits
            .iter()
            .map(|custom| &custom.0)
            .filter(|bit| activated.contains(bit.id.as_str()))
            .collect()
    }

    fn custom_bits_matching(&self, query: &BitSearchQuery) -> Vec<Bit> {
        self.activated_custom_bits()
            .into_iter()
            .filter(|bit| {
                query
                    .bit_types
                    .as_ref()
                    .is_none_or(|types| types.contains(&bit.bit_type))
            })
            .filter(|bit| {
                query.search.as_ref().is_none_or(|search| {
                    let search = search.to_lowercase();
                    bit.meta.values().any(|meta| {
                        meta.name.to_lowercase().contains(&search)
                            || meta.description.to_lowercase().contains(&search)
                    })
                })
            })
            .cloned()
            .collect()
    }

    pub async fn search_bits(
        &self,
        query: &BitSearchQuery,
        http_client: Arc<HTTPClient>,
    ) -> Result<Vec<Bit>> {
        let hubs = self.get_available_hubs(http_client).await?;
        let mut bits: HashMap<String, Bit> = HashMap::new();
        for bit in self.custom_bits_matching(query) {
            bits.insert(bit.id.clone(), bit);
        }
        for hub in hubs {
            let hub_bits = hub.search_bit(query).await;
            let hub_bits = match hub_bits {
                Ok(models) => models,
                Err(err) => {
                    tracing::warn!(error = %err, "Bit could not be queried");
                    continue;
                }
            };
            for bit in hub_bits {
                if !bits.contains_key(&bit.id) {
                    bits.insert(bit.id.clone(), bit.clone());
                }
            }
        }
        let bits = bits.into_values().collect();
        Ok(bits)
    }

    pub async fn get_bit(
        &self,
        bit: String,
        hub: Option<String>,
        http_client: Arc<HTTPClient>,
    ) -> Result<Bit> {
        if let Some(custom) = self.custom_bit(&bit) {
            return Ok(custom);
        }

        if let Some(hub) = hub {
            let hub = Hub::new(&hub, http_client).await?;
            let bit = hub.get_bit(&bit).await?;
            return Ok(bit);
        }

        let hubs = self.get_available_hubs(http_client).await?;
        for hub in hubs {
            let found = hub.get_bit(&bit).await;
            if let Ok(found) = found {
                return Ok(found);
            }
        }
        Err(flow_like_types::anyhow!(
            "Bit not found: {bit} (not in profile {} or any of its hubs)",
            self.id
        ))
    }

    /// [`Self::find_bit`] for a model the caller selected; one found nowhere asks for another pick.
    async fn find_selected_model(
        &self,
        model_id: &str,
        http_client: Arc<HTTPClient>,
    ) -> Result<Bit> {
        self.find_bit(model_id, http_client).await.map_err(|error| {
            error.context(NoRunnableModel::Unknown {
                model_id: model_id.to_string(),
            })
        })
    }

    /// The Bit `bit_id` names: a custom Bit, a Bit of the hub a `hub:id` reference
    /// names, or for a bare id the first of the profile's hubs that has it.
    pub async fn find_bit(&self, bit_id: &str, http_client: Arc<HTTPClient>) -> Result<Bit> {
        if let Some(custom) = self.custom_bit(bit_id) {
            return Ok(custom);
        }

        if let Some((hub, id)) = split_profile_bit_reference(bit_id) {
            if let Some(custom) = self.custom_bit(id) {
                return Ok(custom);
            }
            let source = Hub::new(hub, http_client).await?;
            return source
                .get_bit(id)
                .await
                .map_err(|error| anyhow!("Bit {id} not found on hub {hub}: {error}"));
        }

        let hubs = self.get_available_hubs(http_client).await?;
        for hub in hubs {
            let bit = hub.get_bit(bit_id).await;
            if let Ok(bit) = bit {
                return Ok(bit);
            }
        }
        Err(flow_like_types::anyhow!(
            "Bit not found: {bit_id} (not in profile {} or any of its hubs)",
            self.id
        ))
    }

    /// Resolve a model selected from this profile without accepting a new catalog source.
    pub async fn resolve_model_reference(
        &self,
        reference: &str,
        http_client: Arc<HTTPClient>,
    ) -> Result<Bit> {
        let (hub, id) = split_profile_bit_reference(reference)
            .map_or((None, reference), |(hub, id)| (Some(hub), id));
        if let Some(bit) = self.custom_bit(id) {
            if hub.is_some_and(|hub| hub != bit.hub) {
                return Err(anyhow!("Model reference changes its configured hub"));
            }
            return Ok(bit);
        }
        let selected = self.bits.iter().find(|selected| {
            let (selected_hub, selected_id) = split_profile_bit_reference(selected)
                .map_or((None, selected.as_str()), |(hub, id)| (Some(hub), id));
            selected_id == id && hub.is_none_or(|hub| selected_hub == Some(hub))
        });
        let selected =
            selected.ok_or_else(|| anyhow!("Add this model to the profile before using it"))?;
        self.get_profile_bit(selected, http_client).await
    }

    async fn get_profile_bit(&self, bit_ref: &str, http_client: Arc<HTTPClient>) -> Result<Bit> {
        if bit_ref.trim().is_empty() {
            return Err(anyhow!("Invalid bit format: {}", bit_ref));
        }

        self.find_bit(bit_ref, http_client).await
    }

    /// References safe to remove during sync. Unreachable hubs, invalid responses,
    /// and statuses other than 404 leave the reference intact for a later retry.
    pub async fn missing_bit_references(&self, http_client: Arc<HTTPClient>) -> Vec<String> {
        let mut hubs = HashSet::new();
        for hub in std::iter::once(&self.hub).chain(&self.hubs) {
            if let Some(hub) = hub_origin(hub, self.secure) {
                hubs.insert(hub);
            }
        }
        for reference in &self.bits {
            if let Some((hub, _)) = split_profile_bit_reference(reference)
                && let Some(hub) = hub_origin(hub, self.secure)
            {
                hubs.insert(hub);
            }
        }

        // Collect before awaiting so the borrowed map closure is not held in the Send future.
        let checks: Vec<_> = self
            .bits
            .iter()
            .map(|reference| {
                let hubs = &hubs;
                let http_client = http_client.clone();
                async move {
                    let (source, id) = split_profile_bit_reference(reference)
                        .map_or((None, reference.as_str()), |(hub, id)| (Some(hub), id));
                    if id.trim().is_empty() || self.custom_bit(id).is_some() {
                        return None;
                    }
                    let sources = match source {
                        Some(hub) => hub_origin(hub, self.secure).into_iter().collect(),
                        None => hubs.iter().cloned().collect::<Vec<_>>(),
                    };
                    if sources.is_empty() {
                        return None;
                    }
                    let missing = async {
                        for hub in sources {
                            if !matches!(
                                bit_exists_on_hub(&hub, id, http_client.clone()).await,
                                Ok(false)
                            ) {
                                return false;
                            }
                        }
                        true
                    };
                    // A slow hub must not hold profile sync indefinitely.
                    match flow_like_types::tokio::time::timeout(
                        std::time::Duration::from_secs(15),
                        missing,
                    )
                    .await
                    {
                        Ok(true) => Some(reference.clone()),
                        _ => None,
                    }
                }
            })
            .collect();
        futures::stream::iter(checks)
            .buffered(8)
            .filter_map(|missing| async { missing })
            .collect()
            .await
    }

    /// The hubs this profile reads Bits from, each once however its address is
    /// spelled, the hub this process serves first.
    pub async fn get_available_hubs(&self, http_client: Arc<HTTPClient>) -> Result<Vec<Hub>> {
        let referenced = self
            .bits
            .iter()
            .filter_map(|reference| split_profile_bit_reference(reference).map(|(hub, _)| hub));
        let mut seen = HashSet::new();
        let hubs: Vec<String> = std::iter::once(self.hub.as_str())
            .chain(self.hubs.iter().map(String::as_str))
            .chain(referenced)
            .map(str::trim)
            .filter(|hub| !hub.is_empty() && seen.insert(hub_identity(hub)))
            .map(str::to_string)
            .collect();
        let mut ranked = Vec::with_capacity(hubs.len());
        for hub in hubs {
            let remote = http_client.local_catalog(&hub).await.is_none();
            ranked.push((remote, hub));
        }
        ranked.sort_by_key(|(remote, _)| *remote);

        let hub_futures: Vec<_> = ranked
            .into_iter()
            .map(|(_, hub)| {
                let http_client = http_client.clone();
                task::spawn(async move { Hub::new(&hub, http_client).await })
            })
            .collect();

        let results = join_all(hub_futures).await;
        let built_hubs = results
            .into_iter()
            .filter_map(|f| f.ok())
            .flatten()
            .collect();

        Ok(built_hubs)
    }

    pub async fn add_bit(&mut self, bit: &Bit) {
        let bit_id = format!("{}:{}", bit.hub, bit.id);
        let bit_exists = self
            .bits
            .iter()
            .any(|reference| reference.split(':').next_back() == Some(bit.id.as_str()));
        if bit_exists {
            return;
        }
        self.bits.push(bit_id);
    }

    pub fn remove_bit(&mut self, bit: &Bit) {
        self.bits
            .retain(|reference| reference.split(':').next_back() != Some(bit.id.as_str()));
    }
}

#[cfg(test)]
mod tests {
    use super::{NoRunnableModel, Profile, ProfileCustomBit, split_profile_bit_reference};
    use crate::{
        bit::{
            Bit, BitModelClassification, BitModelPreference, BitTypes, LLMParameters, VLMParameters,
        },
        state::CompletionModelCapabilities,
        utils::http::HTTPClient,
    };
    use flow_like_model_provider::provider::ModelProvider;
    use flow_like_types::tokio;
    use std::sync::Arc;

    fn completion_bit(id: &str, provider_name: &str) -> Bit {
        Bit {
            id: id.to_string(),
            bit_type: BitTypes::Llm,
            parameters: flow_like_types::json::to_value(LLMParameters {
                context_length: 20_000,
                model_classification: BitModelClassification::default(),
                data_classification: None,
                provider: ModelProvider {
                    api_surface: None,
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

    fn profile_with_models(models: Vec<Bit>) -> Profile {
        Profile {
            bits: models.iter().map(|bit| bit.id.clone()).collect(),
            custom_bits: models.into_iter().map(ProfileCustomBit).collect(),
            ..Profile::default()
        }
    }

    #[tokio::test]
    async fn chat_model_selection_prefers_the_users_active_model() {
        let profile = profile_with_models(vec![
            completion_bit("automatic", "hosted:openai"),
            completion_bit("chosen", "hosted:openai"),
        ]);
        let client = Arc::new(HTTPClient::new_without_refetch());
        let preference = BitModelPreference::default();
        let automatic = profile
            .resolve_completion_model(
                None,
                &preference,
                false,
                CompletionModelCapabilities::default(),
                None,
                client.clone(),
            )
            .await
            .unwrap();
        assert_eq!(automatic.id, "automatic");
        let selected = profile
            .resolve_chat_completion_model(
                "chosen",
                &preference,
                false,
                CompletionModelCapabilities::default(),
                None,
                client,
            )
            .await
            .unwrap();
        assert_eq!(selected.id, "chosen");
    }

    #[tokio::test]
    async fn chat_model_selection_falls_back_from_stale_inactive_and_ineligible_models() {
        let mut not_a_completion = completion_bit("embedding", "hosted:openai");
        not_a_completion.bit_type = BitTypes::Embedding;
        let mut malformed = completion_bit("malformed", "hosted:openai");
        malformed.parameters = flow_like_types::json::json!({});
        let mut profile = profile_with_models(vec![
            completion_bit("automatic", "hosted:openai"),
            completion_bit("inactive", "hosted:openai"),
            completion_bit("unsupported-local", "Local"),
            completion_bit("unavailable-provider", "custom:claude-code"),
            not_a_completion,
            malformed,
        ]);
        profile.bits.retain(|id| id != "inactive");
        for id in [
            "removed",
            "inactive",
            "unsupported-local",
            "unavailable-provider",
            "embedding",
            "malformed",
        ] {
            let selected = profile
                .resolve_chat_completion_model(
                    id,
                    &BitModelPreference::default(),
                    false,
                    CompletionModelCapabilities::default(),
                    None,
                    Arc::new(HTTPClient::new_without_refetch()),
                )
                .await
                .unwrap();
            assert_eq!(selected.id, "automatic", "{id}");
        }
    }

    #[tokio::test]
    async fn chat_model_selection_preserves_vision_requirements() {
        let mut vision = completion_bit("vision", "hosted:openai");
        vision.bit_type = BitTypes::Vlm;
        let profile = profile_with_models(vec![completion_bit("text", "hosted:openai"), vision]);
        for (require_vlm, preference) in [
            (true, BitModelPreference::default()),
            (
                false,
                BitModelPreference {
                    multimodal: Some(true),
                    ..Default::default()
                },
            ),
        ] {
            let selected = profile
                .resolve_chat_completion_model(
                    "text",
                    &preference,
                    require_vlm,
                    CompletionModelCapabilities::default(),
                    None,
                    Arc::new(HTTPClient::new_without_refetch()),
                )
                .await
                .unwrap();
            assert_eq!(selected.id, "vision");
        }
    }

    fn decision_bit(id: &str, provider_name: &str) -> Bit {
        let mut bit = completion_bit(id, provider_name);
        bit.bit_type = BitTypes::SystemOne;
        bit
    }

    #[tokio::test]
    async fn decision_model_selection_uses_active_profile_order_and_valid_decision_bits() {
        let mut malformed = decision_bit("malformed", "hosted:systemone_compatible");
        malformed.parameters["context_length"] = flow_like_types::json::json!(0);
        let mut profile = profile_with_models(vec![
            decision_bit("inactive", "hosted:systemone_compatible"),
            decision_bit("second", "hosted:systemone_compatible"),
            decision_bit("first", "hosted:systemone_compatible"),
            completion_bit("chat", "hosted:openai"),
            malformed,
        ]);
        profile.bits = vec![
            "".into(),
            "chat".into(),
            "malformed".into(),
            "first".into(),
            "second".into(),
        ];

        let selected = profile
            .find_decision_model(
                CompletionModelCapabilities::default(),
                None,
                Arc::new(HTTPClient::new_without_refetch()),
            )
            .await
            .unwrap();

        assert_eq!(selected.id, "first");
    }

    #[tokio::test]
    async fn decision_model_selection_respects_local_runtime_capabilities() {
        let profile = profile_with_models(vec![
            decision_bit("local", "Local"),
            decision_bit("hosted", "hosted:systemone_compatible"),
        ]);
        for (local_server, expected) in [(false, "hosted"), (true, "local")] {
            let selected = profile
                .find_decision_model(
                    CompletionModelCapabilities {
                        local_server,
                        ..CompletionModelCapabilities::default()
                    },
                    None,
                    Arc::new(HTTPClient::new_without_refetch()),
                )
                .await
                .unwrap();
            assert_eq!(selected.id, expected);
        }
    }

    #[tokio::test]
    async fn decision_model_selection_skips_unsupported_systemone_providers() {
        let profile = profile_with_models(vec![
            decision_bit("unsupported-hosted", "hosted:openai"),
            decision_bit("unsupported-custom", "custom:ollama"),
            decision_bit("unsupported-local", "MLX"),
            decision_bit("supported", "hosted:systemone_compatible"),
        ]);
        let selected = profile
            .find_decision_model(
                CompletionModelCapabilities {
                    mlx: true,
                    ..CompletionModelCapabilities::default()
                },
                None,
                Arc::new(HTTPClient::new_without_refetch()),
            )
            .await
            .unwrap();

        assert_eq!(selected.id, "supported");
    }

    #[tokio::test]
    async fn decision_model_selection_does_not_fall_back_to_chat_or_inactive_models() {
        let mut profile = profile_with_models(vec![
            completion_bit("chat", "hosted:openai"),
            decision_bit("inactive", "hosted:systemone_compatible"),
        ]);
        profile.bits = vec!["chat".into()];

        let error = profile
            .find_decision_model(
                CompletionModelCapabilities::default(),
                None,
                Arc::new(HTTPClient::new_without_refetch()),
            )
            .await
            .unwrap_err();

        assert_eq!(
            error.to_string(),
            "No available SystemOne decision model found in this profile"
        );
    }

    #[tokio::test]
    async fn systemone_model_references_keep_profile_credentials_and_pinned_hubs() {
        let mut bit = completion_bit("decision", "custom:systemone");
        bit.bit_type = BitTypes::SystemOne;
        bit.hub = "https://api.flow-like.com".into();
        bit.parameters["provider"]["params"] =
            flow_like_types::json::json!({"api_key":"profile-key"});
        let profile = profile_with_models(vec![bit.clone()]);
        let http = Arc::new(HTTPClient::new_without_refetch());
        for reference in ["decision", "https://api.flow-like.com:decision"] {
            let resolved = profile
                .resolve_model_reference(reference, http.clone())
                .await
                .unwrap();
            assert_eq!(
                resolved.parameters["provider"]["params"]["api_key"],
                "profile-key"
            );
        }
        for reference in [
            "https://unselected.invalid:decision",
            "https://unselected.invalid:unknown",
        ] {
            assert!(
                profile
                    .resolve_model_reference(reference, http.clone())
                    .await
                    .is_err()
            );
        }
    }

    #[tokio::test]
    async fn unavailable_external_models_fall_back_for_discovery_and_explicit_preferences() {
        for provider in [
            "custom:claude-code",
            "custom:codex",
            "custom:github-copilot",
            "custom:microsoft-copilot",
        ] {
            let profile = profile_with_models(vec![
                completion_bit("personal", provider),
                completion_bit("fallback", "hosted:openai"),
            ]);
            for requested in [None, Some("personal")] {
                let selected = profile
                    .resolve_completion_model(
                        requested,
                        &BitModelPreference::default(),
                        false,
                        CompletionModelCapabilities::default(),
                        None,
                        Arc::new(HTTPClient::new_without_refetch()),
                    )
                    .await
                    .unwrap();
                assert_eq!(selected.id, "fallback", "provider {provider}");
            }
        }
    }

    #[tokio::test]
    async fn explicit_run_selection_reports_unavailable_claude_without_falling_back() {
        let dir = tempfile::tempdir().unwrap();
        let mut claude = completion_bit("chosen-claude", "custom:claude-code");
        claude.parameters["provider"]["params"] = flow_like_types::json::json!({
            "executable": dir.path().join("missing-claude"),
        });
        let profile =
            profile_with_models(vec![claude, completion_bit("fallback", "hosted:openai")]);
        let capabilities = CompletionModelCapabilities {
            local_credentials: true,
            ..Default::default()
        };
        let client = Arc::new(HTTPClient::new_without_refetch());

        let error = profile
            .resolve_explicit_completion_model("chosen-claude", capabilities, None, client.clone())
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("chosen-claude"), "{error}");
        assert!(error.contains("Claude Code executable"), "{error}");

        let automatic = profile
            .resolve_completion_model(
                None,
                &BitModelPreference::default(),
                false,
                capabilities,
                None,
                client,
            )
            .await
            .unwrap();
        assert_eq!(automatic.id, "fallback");
    }

    #[tokio::test]
    async fn explicit_run_selection_resolves_a_custom_model_outside_profile_membership() {
        let mut profile = profile_with_models(vec![
            completion_bit("active", "hosted:openai"),
            completion_bit("library-choice", "custom:openai"),
        ]);
        profile.bits = vec!["active".into()];

        let selected = profile
            .resolve_explicit_completion_model(
                "library-choice",
                CompletionModelCapabilities::default(),
                None,
                Arc::new(HTTPClient::new_without_refetch()),
            )
            .await
            .unwrap();

        assert_eq!(selected.id, "library-choice");
        assert_eq!(profile.bits, ["active"]);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn explicit_run_selection_keeps_an_authenticated_claude_library_model() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let cli = dir.path().join("claude");
        std::fs::write(
            &cli,
            "#!/bin/sh\n[ \"$1\" = auth ] && [ \"$2\" = status ] || exit 2\nprintf '{\"loggedIn\":true}'\n",
        )
        .unwrap();
        std::fs::set_permissions(&cli, std::fs::Permissions::from_mode(0o700)).unwrap();
        let mut claude = completion_bit("chosen-claude", "custom:claude-code");
        claude.parameters["provider"]["params"] = flow_like_types::json::json!({
            "executable": cli,
            "model_id": "sonnet",
        });
        let mut profile =
            profile_with_models(vec![claude, completion_bit("active", "hosted:openai")]);
        profile.bits = vec!["active".into()];

        let selected = profile
            .resolve_explicit_completion_model(
                "chosen-claude",
                CompletionModelCapabilities {
                    local_credentials: true,
                    ..Default::default()
                },
                None,
                Arc::new(HTTPClient::new_without_refetch()),
            )
            .await
            .unwrap();

        assert_eq!(selected.id, "chosen-claude");
        assert_eq!(
            selected.parameters["provider"]["params"]["model_id"],
            "sonnet"
        );
    }

    #[tokio::test]
    async fn unavailable_external_models_do_not_activate_other_library_models() {
        let mut profile = profile_with_models(vec![
            completion_bit("personal", "custom:claude-code"),
            completion_bit("inactive", "hosted:openai"),
        ]);
        profile.bits = vec!["personal".into()];
        assert!(
            profile
                .resolve_completion_model(
                    None,
                    &BitModelPreference::default(),
                    false,
                    CompletionModelCapabilities::default(),
                    None,
                    Arc::new(HTTPClient::new_without_refetch()),
                )
                .await
                .is_err()
        );
    }

    #[test]
    fn local_account_providers_are_filtered_from_hosted_execution() {
        assert!(Profile::is_local_model(&completion_bit(
            "claude",
            "custom:claude-code"
        )));
        assert!(Profile::is_local_model(&completion_bit(
            "codex",
            "custom:codex"
        )));
        assert!(!Profile::is_local_model(&completion_bit(
            "microsoft",
            "custom:microsoft-copilot"
        )));
    }

    #[test]
    fn hidden_bots_are_trimmed_deduplicated_and_bounded() {
        let hidden = super::normalize_hidden_bots(vec![
            " bot-a ".to_string(),
            "general".to_string(),
            "bot-a".to_string(),
        ])
        .unwrap();
        assert_eq!(hidden, vec!["bot-a", "general"]);

        assert!(super::normalize_hidden_bots(vec!["  ".to_string()]).is_err());
        assert!(super::normalize_hidden_bots(vec!["x".repeat(201)]).is_err());
        let too_many = (0..501).map(|index| format!("bot-{index}")).collect();
        assert!(super::normalize_hidden_bots(too_many).is_err());
    }

    #[test]
    fn pinned_bots_keep_order_and_are_bounded() {
        let pinned = super::normalize_pinned_bots(vec![
            " b ".to_string(),
            "a".to_string(),
            "b".to_string(),
        ])
        .unwrap();
        assert_eq!(pinned, vec!["b", "a"]);
        assert!(super::normalize_pinned_bots(vec!["  ".to_string()]).is_err());
        let too_many = (0..101).map(|index| format!("bot-{index}")).collect();
        assert!(super::normalize_pinned_bots(too_many).is_err());
    }

    #[test]
    fn profiles_saved_before_hidden_bots_load_with_none_hidden() {
        let mut saved = flow_like_types::json::to_value(Profile::default()).unwrap();
        saved.as_object_mut().unwrap().remove("hidden_bots");
        let profile: Profile = flow_like_types::json::from_value(saved).unwrap();
        assert!(profile.hidden_bots.is_empty());
    }

    #[test]
    fn split_profile_bit_reference_handles_hub_urls() {
        assert_eq!(
            split_profile_bit_reference("https://api.flow-like.com:s14lujkm2gut2mwg0zo3imxv"),
            Some(("https://api.flow-like.com", "s14lujkm2gut2mwg0zo3imxv"))
        );
        assert_eq!(
            split_profile_bit_reference("api.flow-like.com:s14lujkm2gut2mwg0zo3imxv"),
            Some(("api.flow-like.com", "s14lujkm2gut2mwg0zo3imxv"))
        );
    }

    #[test]
    fn split_profile_bit_reference_allows_bare_bit_ids() {
        assert_eq!(
            split_profile_bit_reference("s14lujkm2gut2mwg0zo3imxv"),
            None
        );
    }

    #[tokio::test]
    async fn profile_add_bit_deduplicates_bare_and_hub_references() {
        let mut profile = Profile {
            bits: vec!["s14lujkm2gut2mwg0zo3imxv".to_string()],
            ..Profile::default()
        };
        let bit = crate::bit::Bit {
            id: "s14lujkm2gut2mwg0zo3imxv".to_string(),
            hub: "https://api.flow-like.com".to_string(),
            ..crate::bit::Bit::default()
        };
        profile.add_bit(&bit).await;

        assert_eq!(bit.id, "s14lujkm2gut2mwg0zo3imxv");
        assert_eq!(profile.bits, vec!["s14lujkm2gut2mwg0zo3imxv"]);
    }

    #[tokio::test]
    async fn best_model_skips_missing_profile_bits() {
        let profile = Profile {
            bits: vec!["missing-bit".to_string()],
            ..Profile::default()
        };
        let http_client = Arc::new(HTTPClient::new_without_refetch());

        let err = profile
            .get_best_model_filtered(
                &BitModelPreference::default(),
                false,
                false,
                false,
                http_client,
            )
            .await
            .unwrap_err();

        assert_eq!(err.to_string(), "No available model found in this profile");
    }

    #[tokio::test]
    async fn completion_model_selection_skips_local_models_for_hosted_only_hosts() {
        let profile = profile_with_models(vec![
            completion_bit("local-model", "Local"),
            completion_bit("hosted-model", "hosted:openai"),
        ]);

        let selected = profile
            .resolve_completion_model(
                None,
                &BitModelPreference::default(),
                false,
                CompletionModelCapabilities::default(),
                None,
                Arc::new(HTTPClient::new_without_refetch()),
            )
            .await
            .unwrap();

        assert_eq!(selected.id, "hosted-model");
    }

    #[tokio::test]
    async fn completion_model_selection_preserves_local_models_for_capable_hosts() {
        let profile = profile_with_models(vec![completion_bit("local-model", "Local")]);

        let selected = profile
            .resolve_completion_model(
                None,
                &BitModelPreference::default(),
                false,
                CompletionModelCapabilities {
                    local_server: true,
                    mlx: false,
                    local_credentials: false,
                    device_models: false,
                },
                None,
                Arc::new(HTTPClient::new_without_refetch()),
            )
            .await
            .unwrap();

        assert_eq!(selected.id, "local-model");
    }

    #[tokio::test]
    async fn explicit_embedded_completion_model_is_rejected_on_hosted_only_hosts() {
        let profile = profile_with_models(vec![
            completion_bit("local-model", "Local"),
            completion_bit("hosted-model", "hosted:openai"),
        ]);
        let http_client = Arc::new(HTTPClient::new_without_refetch());

        let error = profile
            .resolve_completion_model(
                Some("local-model"),
                &BitModelPreference::default(),
                false,
                CompletionModelCapabilities::default(),
                None,
                http_client.clone(),
            )
            .await
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("requires a local completion runtime")
        );
        assert_eq!(
            error.downcast_ref::<NoRunnableModel>(),
            Some(&NoRunnableModel::Named {
                model_id: "local-model".to_string()
            })
        );

        let selected = profile
            .resolve_completion_model(
                Some("hosted-model"),
                &BitModelPreference::default(),
                false,
                CompletionModelCapabilities::default(),
                None,
                http_client,
            )
            .await
            .unwrap();
        assert_eq!(selected.id, "hosted-model");
    }

    #[tokio::test]
    async fn local_only_profile_returns_error_when_host_cannot_execute_it() {
        let profile = profile_with_models(vec![completion_bit("local-model", "Local")]);

        let error = profile
            .resolve_completion_model(
                None,
                &BitModelPreference::default(),
                false,
                CompletionModelCapabilities::default(),
                None,
                Arc::new(HTTPClient::new_without_refetch()),
            )
            .await
            .unwrap_err();

        assert_eq!(
            error.to_string(),
            "No available model found in this profile"
        );
        assert_eq!(
            error.downcast_ref::<NoRunnableModel>(),
            Some(&NoRunnableModel::InProfile)
        );
    }

    #[tokio::test]
    async fn endpoint_backed_models_do_not_require_embedded_runtime_capabilities() {
        for provider_name in ["custom:ollama", "custom:lmstudio"] {
            let bit = completion_bit(provider_name, provider_name);
            let profile = profile_with_models(vec![bit]);

            let selected = profile
                .resolve_completion_model(
                    Some(provider_name),
                    &BitModelPreference::default(),
                    false,
                    CompletionModelCapabilities::default(),
                    None,
                    Arc::new(HTTPClient::new_without_refetch()),
                )
                .await
                .unwrap();

            assert_eq!(selected.id, provider_name);
        }
    }

    #[tokio::test]
    async fn mobile_capabilities_skip_llama_server_but_allow_mlx() {
        let profile = profile_with_models(vec![
            completion_bit("local-model", "Local"),
            completion_bit("mlx-model", "MLX"),
            completion_bit("hosted-model", "hosted:openai"),
        ]);

        let selected = profile
            .resolve_completion_model(
                None,
                &BitModelPreference::default(),
                false,
                CompletionModelCapabilities {
                    local_server: false,
                    mlx: true,
                    local_credentials: false,
                    device_models: false,
                },
                None,
                Arc::new(HTTPClient::new_without_refetch()),
            )
            .await
            .unwrap();

        assert_eq!(selected.id, "mlx-model");
    }

    #[tokio::test]
    async fn unsupported_mlx_is_skipped_when_an_executable_model_exists() {
        let profile = profile_with_models(vec![
            completion_bit("mlx-model", "MLX"),
            completion_bit("hosted-model", "hosted:openai"),
        ]);

        let selected = profile
            .resolve_completion_model(
                None,
                &BitModelPreference::default(),
                false,
                CompletionModelCapabilities {
                    local_server: true,
                    mlx: false,
                    local_credentials: false,
                    device_models: false,
                },
                None,
                Arc::new(HTTPClient::new_without_refetch()),
            )
            .await
            .unwrap();

        assert_eq!(selected.id, "hosted-model");
    }

    #[test]
    fn custom_bits_resolve_by_id_but_stay_profile_scoped_for_discovery() {
        let custom_bit = |id: &str| {
            super::ProfileCustomBit(crate::bit::Bit {
                id: id.to_string(),
                bit_type: BitTypes::Llm,
                ..crate::bit::Bit::default()
            })
        };

        let profile = Profile {
            bits: vec!["https://api.flow-like.com:activated".to_string()],
            custom_bits: vec![custom_bit("activated"), custom_bit("library-only")],
            ..Profile::default()
        };

        assert!(profile.custom_bit("activated").is_some());
        assert!(
            profile.custom_bit("library-only").is_some(),
            "an explicitly selected library model must resolve"
        );

        let activated: Vec<&str> = profile
            .activated_custom_bits()
            .iter()
            .map(|bit| bit.id.as_str())
            .collect();
        assert_eq!(activated, vec!["activated"]);
    }

    #[test]
    fn local_model_detection_includes_custom_local_providers() {
        for provider_name in ["custom:ollama", "custom:lmstudio"] {
            let bit = crate::bit::Bit {
                bit_type: BitTypes::Vlm,
                parameters: flow_like_types::json::to_value(VLMParameters {
                    context_length: 20000,
                    model_classification: BitModelClassification::default(),
                    data_classification: None,
                    provider: ModelProvider {
                        api_surface: None,
                        provider_name: provider_name.to_string(),
                        model_id: Some("local-model".to_string()),
                        version: None,
                        params: None,
                    },
                })
                .unwrap(),
                ..crate::bit::Bit::default()
            };

            assert!(
                Profile::is_local_model(&bit),
                "{provider_name} should be treated as local-only"
            );
        }
    }

    mod device_models {
        use super::*;
        use crate::models::device::{
            DeviceModelProbe, Interaction, ModelUnavailableReason,
            testing::{FakeConnector, FakeRouter, device_llm_bit, endpoint},
        };

        fn profile() -> Profile {
            profile_with_models(vec![
                device_llm_bit("device-model", "dev-1"),
                completion_bit("fallback", "hosted:openai"),
            ])
        }

        fn with_device_models() -> CompletionModelCapabilities {
            CompletionModelCapabilities {
                device_models: true,
                ..CompletionModelCapabilities::default()
            }
        }

        #[tokio::test]
        async fn decision_model_selection_probes_devices_and_falls_back_when_unavailable() {
            let mut device = device_llm_bit("device-decision", "dev-1");
            device.bit_type = BitTypes::SystemOne;
            let profile = profile_with_models(vec![
                device,
                decision_bit("hosted", "hosted:systemone_compatible"),
            ]);
            for (connector, expected) in [
                (
                    FakeConnector::serving(endpoint("http://127.0.0.1:9/v1")),
                    "device-decision",
                ),
                (
                    FakeConnector::failing(ModelUnavailableReason::DeviceLockedDeclined),
                    "hosted",
                ),
            ] {
                let probe = DeviceModelProbe::new(connector.clone(), Interaction::Forbidden);
                let selected = profile
                    .find_decision_model(
                        with_device_models(),
                        Some(&probe),
                        Arc::new(HTTPClient::new_without_refetch()),
                    )
                    .await
                    .unwrap();
                assert_eq!(selected.id, expected);
                assert_eq!(connector.calls(), 1);
            }
        }

        async fn select(
            profile: &Profile,
            model_id: Option<&str>,
            capabilities: CompletionModelCapabilities,
            devices: Option<&DeviceModelProbe>,
        ) -> Bit {
            profile
                .resolve_completion_model(
                    model_id,
                    &BitModelPreference::default(),
                    false,
                    capabilities,
                    devices,
                    Arc::new(HTTPClient::new_without_refetch()),
                )
                .await
                .expect("a model is selected")
        }

        #[tokio::test]
        async fn find_model_falls_back_when_the_device_stays_locked() {
            let connector = FakeConnector::failing(ModelUnavailableReason::DeviceLockedDeclined);
            let run = Interaction::Allowed {
                run_label: Some("run-1".to_string()),
            };
            let probe = DeviceModelProbe::new(connector.clone(), run.clone());

            let selected = select(&profile(), None, with_device_models(), Some(&probe)).await;
            assert_eq!(selected.id, "fallback");
            assert_eq!(*connector.interactions.lock(), vec![run]);

            let preferred = select(
                &profile(),
                Some("device-model"),
                with_device_models(),
                Some(&probe),
            )
            .await;
            assert_eq!(preferred.id, "fallback");
            assert_eq!(connector.calls(), 2, "one probe per selection");
        }

        #[tokio::test]
        async fn find_model_picks_a_reachable_device_model() {
            let probe = DeviceModelProbe::new(
                FakeConnector::serving(endpoint("http://127.0.0.1:9/v1")),
                Interaction::Forbidden,
            );

            let selected = select(&profile(), None, with_device_models(), Some(&probe)).await;
            assert_eq!(selected.id, "device-model");
        }

        #[tokio::test]
        async fn hosts_without_a_connector_skip_device_models() {
            for model_id in [None, Some("device-model")] {
                let selected = select(
                    &profile(),
                    model_id,
                    CompletionModelCapabilities::default(),
                    None,
                )
                .await;
                assert_eq!(selected.id, "fallback", "{model_id:?}");
            }

            let unprobed = select(&profile(), None, with_device_models(), None).await;
            assert_eq!(unprobed.id, "fallback");
        }

        #[test]
        fn device_models_are_filtered_from_hosted_only_selection() {
            assert!(Profile::is_local_model(&device_llm_bit(
                "device-model",
                "dev-1"
            )));
        }

        /// A placement's probe: the device's model host behind a router, and no connector.
        fn on_a_device() -> DeviceModelProbe {
            let router = Arc::new(FakeRouter(endpoint("http://127.0.0.1:9/v1")));
            DeviceModelProbe::for_host(None, Some(router), Interaction::Forbidden)
                .expect("a router makes a probe")
        }

        #[tokio::test]
        async fn find_model_on_a_device_picks_the_bits_its_model_host_serves() {
            let probe = on_a_device();
            for served in [
                completion_bit("local-model", "Local"),
                device_llm_bit("own-model", "this-device"),
            ] {
                let profile = profile_with_models(vec![
                    served.clone(),
                    completion_bit("fallback", "hosted:openai"),
                ]);
                let capabilities = CompletionModelCapabilities::default();

                let selected = select(&profile, None, capabilities, Some(&probe)).await;
                assert_eq!(selected.id, served.id);
                let preferred = select(
                    &profile,
                    Some(served.id.as_str()),
                    capabilities,
                    Some(&probe),
                )
                .await;
                assert_eq!(preferred.id, served.id);

                let unrouted = select(&profile, None, capabilities, None).await;
                assert_eq!(unrouted.id, "fallback");
            }
        }

        #[tokio::test]
        async fn bits_the_model_host_does_not_serve_still_need_their_runtime_here() {
            let probe = on_a_device();
            let profile = profile_with_models(vec![
                completion_bit("mlx-model", "MLX"),
                completion_bit("fallback", "hosted:openai"),
            ]);

            let without_mlx = select(
                &profile,
                None,
                CompletionModelCapabilities::default(),
                Some(&probe),
            )
            .await;
            assert_eq!(without_mlx.id, "fallback");

            let with_mlx = CompletionModelCapabilities {
                mlx: true,
                ..CompletionModelCapabilities::default()
            };
            let selected = select(&profile, None, with_mlx, Some(&probe)).await;
            assert_eq!(selected.id, "mlx-model");
        }

        #[tokio::test]
        async fn one_selection_asks_a_declined_device_once() {
            let connector = FakeConnector::failing(ModelUnavailableReason::DeviceLockedDeclined);
            let probe =
                DeviceModelProbe::new(connector.clone(), Interaction::Allowed { run_label: None });
            let profile = profile_with_models(vec![
                device_llm_bit("first", "dev-1"),
                device_llm_bit("second", "dev-1"),
                completion_bit("fallback", "hosted:openai"),
            ]);

            let selected = select(&profile, None, with_device_models(), Some(&probe)).await;
            assert_eq!(selected.id, "fallback");
            assert_eq!(
                connector.calls(),
                1,
                "the second model is on the declined device"
            );

            let preferred =
                select(&profile, Some("second"), with_device_models(), Some(&probe)).await;
            assert_eq!(preferred.id, "fallback");
            assert_eq!(connector.calls(), 2, "the next selection asks again");
        }

        #[tokio::test]
        async fn a_missing_model_does_not_rule_out_its_device() {
            let connector = FakeConnector::failing(ModelUnavailableReason::ModelMissing);
            let probe = DeviceModelProbe::new(connector.clone(), Interaction::Forbidden);
            let profile = profile_with_models(vec![
                device_llm_bit("first", "dev-1"),
                device_llm_bit("second", "dev-1"),
                completion_bit("fallback", "hosted:openai"),
            ]);

            let selected = select(&profile, None, with_device_models(), Some(&probe)).await;
            assert_eq!(selected.id, "fallback");
            assert_eq!(connector.calls(), 2);
        }
    }
}

#[cfg(test)]
mod local_hub_tests {
    use super::{NoRunnableModel, Profile};
    use crate::{
        bit::{Bit, BitModelClassification, BitModelPreference, BitTypes, LLMParameters},
        hub::{BitSearchQuery, Hub, LocalBitCatalog},
        state::CompletionModelCapabilities,
        utils::http::{HTTPClient, LocalHub},
    };
    use flow_like_model_provider::provider::ModelProvider;
    use flow_like_types::{Result, async_trait, tokio};
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    const OWN: &str = "https://api.example.com";
    const CALLBACK: &str = "http://flow-like-api:8080";

    struct Catalog {
        bits: Vec<Bit>,
        reads: AtomicUsize,
        describes_itself: bool,
    }

    #[async_trait]
    impl LocalBitCatalog for Catalog {
        async fn hub(&self) -> Result<Hub> {
            if !self.describes_itself {
                return Err(flow_like_types::anyhow!("hub info unavailable"));
            }
            let mut hub: Hub =
                serde_json::from_str(include_str!("../../../../flow-like.config.json"))?;
            hub.domain = OWN.to_string();
            hub.hubs = vec![];
            Ok(hub)
        }

        async fn get_bit(&self, bit_id: &str) -> Result<Option<Bit>> {
            self.reads.fetch_add(1, Ordering::SeqCst);
            Ok(self.bits.iter().find(|bit| bit.id == bit_id).cloned())
        }

        async fn search_bits(&self, _query: &BitSearchQuery) -> Result<Vec<Bit>> {
            Ok(self.bits.clone())
        }
    }

    fn catalog_at(
        address: &str,
        ids: &[&str],
        describes_itself: bool,
    ) -> (Arc<Catalog>, Arc<HTTPClient>) {
        let catalog = Arc::new(Catalog {
            bits: ids
                .iter()
                .map(|id| Bit {
                    id: id.to_string(),
                    hub: OWN.to_string(),
                    bit_type: BitTypes::Llm,
                    parameters: serde_json::to_value(LLMParameters {
                        context_length: 128_000,
                        model_classification: BitModelClassification::default(),
                        data_classification: None,
                        provider: ModelProvider {
                            api_surface: None,
                            provider_name: "hosted:azure".to_string(),
                            model_id: Some(id.to_string()),
                            version: None,
                            params: None,
                        },
                    })
                    .unwrap(),
                    ..Bit::default()
                })
                .collect(),
            reads: AtomicUsize::new(0),
            describes_itself,
        });
        let local = LocalHub::new(address, catalog.clone()).unwrap();
        (
            catalog,
            Arc::new(HTTPClient::new_without_refetch().serving(local)),
        )
    }

    fn served(ids: &[&str]) -> (Arc<Catalog>, Arc<HTTPClient>) {
        catalog_at("api.example.com", ids, true)
    }

    #[tokio::test]
    async fn a_run_reaches_its_hubs_bits_at_the_callback_and_under_the_hubs_domain() {
        let (catalog, http_client) = catalog_at(CALLBACK, &["router", "sol"], true);
        let profile = Profile {
            hub: CALLBACK.to_string(),
            bits: vec!["router".to_string(), "api.example.com:sol".to_string()],
            ..Profile::default()
        };

        let bit = profile
            .resolve_completion_model(
                None,
                &BitModelPreference::default(),
                false,
                CompletionModelCapabilities::default(),
                None,
                http_client.clone(),
            )
            .await
            .unwrap();
        assert_eq!(bit.id, "router");
        for (reference, id) in [("router", "router"), ("api.example.com:sol", "sol")] {
            let bit = profile
                .find_bit(reference, http_client.clone())
                .await
                .unwrap();
            assert_eq!(bit.id, id, "{reference}");
        }
        assert!(catalog.reads.load(Ordering::SeqCst) >= 4);
    }

    #[tokio::test]
    async fn a_catalog_that_cannot_describe_its_hub_is_not_used() {
        let (catalog, http_client) = catalog_at("127.0.0.1:9", &["router"], false);

        assert!(http_client.local_catalog("127.0.0.1:9").await.is_none());
        assert!(Hub::new("127.0.0.1:9", http_client).await.is_err());
        assert_eq!(catalog.reads.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn the_served_hubs_bits_resolve_from_its_catalog_however_they_are_referenced() {
        let (catalog, http_client) = served(&["router", "sol", "terra", "decision"]);
        let profile = Profile {
            hub: "api.example.com".to_string(),
            bits: vec![
                "router".to_string(),
                "api.example.com:sol".to_string(),
                "https://api.example.com/:terra".to_string(),
                "HTTPS://API.EXAMPLE.COM/api/v1:decision".to_string(),
            ],
            ..Profile::default()
        };

        for (reference, id) in [
            ("router", "router"),
            ("api.example.com:sol", "sol"),
            ("https://api.example.com/:terra", "terra"),
            ("HTTPS://API.EXAMPLE.COM/api/v1:decision", "decision"),
        ] {
            let bit = profile
                .find_bit(reference, http_client.clone())
                .await
                .unwrap();
            assert_eq!(bit.id, id, "{reference}");
        }
        assert_eq!(catalog.reads.load(Ordering::SeqCst), 4);
    }

    #[tokio::test]
    async fn every_spelling_of_one_hub_is_asked_once() {
        let (_, http_client) = served(&[]);
        let profile = Profile {
            hub: "https://api.example.com".to_string(),
            hubs: vec![
                "api.example.com".to_string(),
                " https://api.example.com/api/v1/ ".to_string(),
            ],
            bits: vec!["api.example.com:router".to_string()],
            ..Profile::default()
        };

        let hubs = profile.get_available_hubs(http_client).await.unwrap();
        assert_eq!(hubs.len(), 1);
        assert_eq!(hubs[0].domain, OWN);
    }

    #[tokio::test]
    async fn a_bit_of_another_hub_is_never_read_from_the_served_catalog() {
        let (catalog, http_client) = served(&["router"]);
        let profile = Profile {
            hub: "api.example.com".to_string(),
            ..Profile::default()
        };

        assert!(
            profile
                .find_bit("127.0.0.1:9:router", http_client)
                .await
                .is_err()
        );
        assert_eq!(catalog.reads.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn a_selected_model_found_nowhere_asks_for_another_pick() {
        let (_, http_client) = served(&[]);
        let profile = Profile {
            hub: "api.example.com".to_string(),
            ..Profile::default()
        };

        let error = profile
            .resolve_completion_model(
                Some("deleted-model"),
                &BitModelPreference::default(),
                false,
                CompletionModelCapabilities::default(),
                None,
                http_client,
            )
            .await
            .unwrap_err();
        assert_eq!(
            error.downcast_ref::<NoRunnableModel>(),
            Some(&NoRunnableModel::Unknown {
                model_id: "deleted-model".to_string()
            })
        );
    }
}
