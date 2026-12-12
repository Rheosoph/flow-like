use std::fmt::Display;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

#[cfg(feature = "aws")]
use aws_credentials::AwsRuntimeCredentials;
#[cfg(feature = "azure")]
use azure_credentials::AzureRuntimeCredentials;
use flow_like::credentials::SharedCredentials;
use flow_like::flow::execution::ExecutionEnvironment;
use flow_like::flow_like_model_provider::egress::ProviderEgress;
use flow_like::flow_like_storage::files::store::FlowLikeStore;
use flow_like::hub::hub_api_url;
use flow_like::state::FlowLikeState;
use flow_like::utils::http::{HTTPClient, HubEgress, LocalHub};
use flow_like_storage::lance::session::Session as LanceSession;
use flow_like_storage::lancedb::connection::ConnectBuilder;
use flow_like_types::Result;
use flow_like_types::async_trait;
use flow_like_types::reqwest::Url;
#[cfg(feature = "gcp")]
use gcp_credentials::GcpRuntimeCredentials;
#[cfg(feature = "r2")]
use r2_credentials::R2RuntimeCredentials;
use serde::{Deserialize, Serialize};
use tracing::instrument;

use crate::state::AppState;
use crate::state::State;

#[cfg(feature = "aws")]
pub mod aws_credentials;
#[cfg(feature = "azure")]
pub mod azure_credentials;
#[cfg(feature = "gcp")]
pub mod gcp_credentials;
pub(crate) mod instance_storage;
pub mod local_credentials;
pub mod mixed_credentials;
#[cfg(feature = "r2")]
pub mod r2_credentials;

/// One Lance session for every table this process opens, so a warm instance
/// keeps manifests, file metadata and indexes between requests. Object stores
/// stay keyed by their storage options, so each credential keeps its own client,
/// and every open still resolves the latest table version from storage.
fn process_lance_session() -> Arc<LanceSession> {
    static SESSION: LazyLock<Arc<LanceSession>> =
        LazyLock::new(|| FlowLikeState::retained_lance_session(None));
    SESSION.clone()
}

/// URLs of the hubs the operator configured: the platform's own and the ones it depends on.
fn platform_hub_urls<'a>(domain: &'a str, hubs: &'a [String]) -> impl Iterator<Item = Url> + 'a {
    std::iter::once(domain)
        .chain(hubs.iter().map(String::as_str))
        .filter_map(|hub| hub_api_url(hub, true, &[]).ok())
}

/// The hub client of anything the API resolves for a caller. A profile names the hubs its
/// Bits are read from, and so does every Bit and every hub's own dependency list, so a hub
/// other than the platform's own must pass the server's egress mode before it is asked.
/// The platform's own Bits are read from its database: asked over HTTP, they would leave
/// through the public address without a caller, which a private catalog refuses.
pub(crate) fn server_hub_client(state: &AppState) -> Result<HTTPClient> {
    let platform = &state.platform_config;
    let own_hubs = platform_hub_urls(&platform.domain, &platform.hubs);
    let client = HTTPClient::new_without_refetch()
        .confined_to(HubEgress::new(ProviderEgress::for_server(), own_hubs))?;
    let catalog = Arc::new(crate::routes::bit::local_catalog::HubBitCatalog::new(state));
    Ok(client.serving(LocalHub::new(&platform.domain, catalog)?))
}

/// Validates that a path component (sub, app_id) does not contain path traversal
/// or injection characters. Allows alphanumeric, hyphens, underscores, and dots.
pub fn validate_path_component(value: &str, name: &str) -> Result<()> {
    if value.contains("..")
        || value.contains('/')
        || value.contains('\\')
        || value.contains('\0')
        || value.contains('*')
    {
        return Err(flow_like_types::anyhow!(
            "Invalid {}: contains forbidden characters (path traversal or wildcards)",
            name
        ));
    }
    if !value
        .chars()
        .all(|c| c.is_alphanumeric() || c == '-' || c == '_' || c == '.' || c == '|' || c == ':')
    {
        return Err(flow_like_types::anyhow!(
            "Invalid {}: contains forbidden characters",
            name
        ));
    }
    Ok(())
}

pub use flow_like_types::storage_paths::{storage_path_segment, temporary_prefixes};

/// Prefixes shared by the issuer and the device protocol. Each has a directory boundary.
pub fn device_execute_prefixes(
    sub: &str,
    app_id: &str,
) -> Result<std::collections::BTreeMap<flow_like_device_protocol::StoragePurpose, String>> {
    use flow_like_device_protocol::StoragePurpose;
    if sub.is_empty() || app_id.is_empty() {
        return Err(flow_like_types::anyhow!("Sub or App ID cannot be empty"));
    }
    validate_path_component(sub, "sub")?;
    validate_path_component(app_id, "app_id")?;
    Ok(std::collections::BTreeMap::from([
        (StoragePurpose::Files, format!("apps/{app_id}/upload/")),
        (StoragePurpose::Storage, format!("apps/{app_id}/storage/")),
        (
            StoragePurpose::User,
            // Match get_user_dir and SharedCredentials::db_path_from_base.
            format!(
                "{}/",
                flow_like_storage::Path::from(format!("users/{sub}/apps/{app_id}"))
            ),
        ),
        (
            StoragePurpose::Temporary,
            format!("{}/", temporary_prefixes(sub, app_id).0),
        ),
    ]))
}

pub(super) fn device_execute_expiry(expires_at: i64) -> Result<chrono::DateTime<chrono::Utc>> {
    let remaining = expires_at - chrono::Utc::now().timestamp();
    if remaining <= 0 || remaining > flow_like_device_protocol::MAX_INSTANCE_STORAGE_LEASE_SECONDS {
        return Err(flow_like_types::anyhow!(
            "Device storage authorization expired"
        ));
    }
    chrono::DateTime::from_timestamp(expires_at, 0)
        .ok_or_else(|| flow_like_types::anyhow!("Invalid device credential expiry"))
}

#[async_trait]
pub trait RuntimeCredentialsTrait {
    async fn to_state(&self, state: AppState) -> Result<FlowLikeState>;
    async fn to_db(&self, app_id: &str) -> Result<ConnectBuilder>;
    async fn to_db_scoped(&self, sub: &str, app_id: &str) -> Result<ConnectBuilder>;
    #[allow(clippy::wrong_self_convention)] // &self by design: callers keep the credentials and derive a shared view repeatedly
    fn into_shared_credentials(&self) -> SharedCredentials;
}

#[derive(Clone, Debug)]
pub enum CredentialsAccess {
    EditApp,
    ReadApp,
    /// Read access to an app's content bucket prefix (`apps/{app_id}/...`).
    /// This excludes metadata that must pass through server-side secret stripping.
    /// Offline forks use individual signed downloads with server-enforced exclusions.
    ReadAppContent,
    /// Read and write access to the app's full content prefix, including databases.
    /// Bot workspace uploads use this scope. Metadata remains behind the API's
    /// resource permissions and validation; file-only clients use `EditAppFiles`.
    EditAppContent,
    /// Read access to `apps/{app_id}/upload/*` in the content bucket.
    /// Project databases and metadata require their own API permissions.
    ReadAppFiles,
    /// Read and write access to `apps/{app_id}/upload/*` in the content bucket.
    EditAppFiles,
    /// Read-only access scoped to the project LanceDB at
    /// `apps/{app_id}/storage/db` on the **content** bucket only.
    /// Exists for app-to-app shared database access: a connected app
    /// may query the shared database directly, but must not see the
    /// rest of the app's content (e.g. `apps/{app_id}/upload/*`),
    /// which `ReadAppContent` would expose.
    ReadAppDb,
    /// Read+write access scoped to the project LanceDB at
    /// `apps/{app_id}/storage/db` on the **content** bucket only.
    /// Exists for app-to-app shared database access: a connected app
    /// may write to the shared database directly, but must not touch
    /// the rest of the app's content (e.g. `apps/{app_id}/upload/*`),
    /// which `EditAppContent` would expose.
    EditAppDb,
    EditUser,
    ReadUser,
    InvokeNone,
    InvokeRead,
    InvokeWrite,
    /// Server-side execution credentials. These are only sent to trusted
    /// executors, not returned by the client-facing invoke presign route.
    /// They include app content read/write for workflow storage and read-only
    /// app metadata so the executor can load the board/event definition.
    ServerExecute,
    /// Device data access excludes project metadata, logs, and global scratch.
    DeviceExecute {
        write: bool,
        expires_at: i64,
    },
    /// Shadow/replay execution credentials: `ServerExecute` with writes to the
    /// app and user content prefixes dropped (reads/lists kept). Scratch
    /// (`tmp/*`) stays writable and run logs stay append-only so the shadow
    /// run itself is still recorded. Providers without per-prefix access
    /// control mirror `ServerExecute` and rely on the in-process
    /// `ReadOnlyStore` decorator for enforcement.
    ShadowExecute,
    ReadLogs,
}

impl Display for CredentialsAccess {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CredentialsAccess::EditApp => write!(f, "edit_app"),
            CredentialsAccess::ReadApp => write!(f, "read_app"),
            CredentialsAccess::ReadAppContent => write!(f, "read_app_content"),
            CredentialsAccess::EditAppContent => write!(f, "edit_app_content"),
            CredentialsAccess::ReadAppFiles => write!(f, "read_app_files"),
            CredentialsAccess::EditAppFiles => write!(f, "edit_app_files"),
            CredentialsAccess::ReadAppDb => write!(f, "read_app_db"),
            CredentialsAccess::EditAppDb => write!(f, "edit_app_db"),
            CredentialsAccess::EditUser => write!(f, "edit_user"),
            CredentialsAccess::ReadUser => write!(f, "read_user"),
            CredentialsAccess::InvokeNone => write!(f, "invoke_none"),
            CredentialsAccess::InvokeRead => write!(f, "invoke_read"),
            CredentialsAccess::InvokeWrite => write!(f, "invoke_write"),
            CredentialsAccess::ServerExecute => write!(f, "server_execute"),
            CredentialsAccess::DeviceExecute { write, expires_at } => {
                write!(
                    f,
                    "device_execute:{}:{expires_at}",
                    if *write { "rw" } else { "ro" }
                )
            }
            CredentialsAccess::ShadowExecute => write!(f, "shadow_execute"),
            CredentialsAccess::ReadLogs => write!(f, "read_logs"),
        }
    }
}

/// The content-bucket prefixes `mode` may reach: the app's prefix, the user's prefix, or both.
#[cfg(any(feature = "aws", feature = "gcp", feature = "r2"))]
pub(crate) fn scoped_content_path_prefixes(
    apps_prefix: &str,
    user_prefix: &str,
    mode: &CredentialsAccess,
) -> (Option<String>, Option<String>) {
    let app = matches!(
        mode,
        CredentialsAccess::EditApp
            | CredentialsAccess::ReadApp
            | CredentialsAccess::ReadAppContent
            | CredentialsAccess::EditAppContent
            | CredentialsAccess::ReadAppFiles
            | CredentialsAccess::EditAppFiles
            | CredentialsAccess::ReadAppDb
            | CredentialsAccess::EditAppDb
            | CredentialsAccess::InvokeRead
            | CredentialsAccess::InvokeWrite
            | CredentialsAccess::ServerExecute
            | CredentialsAccess::DeviceExecute { .. }
            | CredentialsAccess::ShadowExecute
    )
    .then(|| apps_prefix.to_string());

    let user = matches!(
        mode,
        CredentialsAccess::EditUser
            | CredentialsAccess::ReadUser
            | CredentialsAccess::InvokeNone
            | CredentialsAccess::InvokeRead
            | CredentialsAccess::InvokeWrite
            | CredentialsAccess::ServerExecute
            | CredentialsAccess::DeviceExecute { .. }
            | CredentialsAccess::ShadowExecute
    )
    .then(|| user_prefix.to_string());

    (app, user)
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[allow(
    clippy::large_enum_variant,
    reason = "variants are feature-gated, so the size gap depends on the build; one per run"
)]
pub enum RuntimeCredentials {
    #[cfg(feature = "aws")]
    Aws(AwsRuntimeCredentials),
    #[cfg(feature = "azure")]
    Azure(AzureRuntimeCredentials),
    #[cfg(feature = "gcp")]
    Gcp(GcpRuntimeCredentials),
    #[cfg(feature = "r2")]
    R2(R2RuntimeCredentials),
    Mixed(mixed_credentials::MixedRuntimeCredentials),
}

impl RuntimeCredentials {
    /// Scoped credentials without a known expiry are never reused from cache.
    /// Mixed credentials expire when their first constituent grant expires.
    pub fn expires_soon(&self, margin: chrono::Duration) -> bool {
        match self {
            #[cfg(feature = "aws")]
            Self::Aws(credentials) => credentials
                .expiration
                .is_none_or(|expiry| expiry <= chrono::Utc::now() + margin),
            #[cfg(feature = "azure")]
            Self::Azure(credentials) => credentials
                .expiration
                .is_none_or(|expiry| expiry <= chrono::Utc::now() + margin),
            #[cfg(feature = "gcp")]
            Self::Gcp(credentials) => credentials
                .expiration
                .is_none_or(|expiry| expiry <= chrono::Utc::now() + margin),
            #[cfg(feature = "r2")]
            Self::R2(credentials) => credentials
                .expiration
                .is_none_or(|expiry| expiry <= chrono::Utc::now() + margin),
            Self::Mixed(credentials) => {
                [&credentials.meta, &credentials.content, &credentials.logs]
                    .into_iter()
                    .any(|credentials| credentials.expires_soon(margin))
            }
        }
    }

    fn configured_provider_name() -> String {
        std::env::var("RUNTIME_CREDENTIALS_PROVIDER")
            .or_else(|_| std::env::var("STORAGE_PROVIDER"))
            .unwrap_or_else(|_| mixed_credentials::default_provider_name().to_string())
    }

    /// Whether the **content** store behind this credential is Azure Blob.
    ///
    /// Callers use this to decide whether a credential can mint signed URLs at
    /// all: an Azure SAS cannot sign a new URL, so those routes fall back to
    /// master credentials. A mixed deployment has to unwrap to its content
    /// credential to answer that — reporting `false` for a mixed set whose
    /// content bucket is Azure sends the caller down the scoped branch, where
    /// every signature then fails.
    pub fn is_azure(&self) -> bool {
        match self {
            #[cfg(feature = "azure")]
            RuntimeCredentials::Azure(_) => true,
            RuntimeCredentials::Mixed(mixed) => mixed.content.is_azure(),
            #[allow(unreachable_patterns)]
            _ => false,
        }
    }

    /// When this credential set stops working, or `None` for a static one.
    ///
    /// Scoped credentials are short-lived session credentials on every provider
    /// that mints them, so anything derived from them — a signed URL above all —
    /// dies with them no matter what deadline it advertises.
    pub fn expiration(&self) -> Option<chrono::DateTime<chrono::Utc>> {
        match self {
            #[cfg(feature = "aws")]
            RuntimeCredentials::Aws(aws) => aws.expiration,
            #[cfg(feature = "azure")]
            RuntimeCredentials::Azure(azure) => azure.expiration,
            #[cfg(feature = "gcp")]
            RuntimeCredentials::Gcp(gcp) => gcp.expiration,
            #[cfg(feature = "r2")]
            RuntimeCredentials::R2(r2) => r2.expiration,
            RuntimeCredentials::Mixed(mixed) => mixed.content.expiration(),
        }
    }

    /// The longest a URL signed with this credential can honestly claim to live.
    ///
    /// A SigV4 presigned URL carries the signing credential in its query string,
    /// so an object store rejects it the moment that credential expires — a URL
    /// signed for 24 hours with a one-hour session token is dead after the hour
    /// and answers 403 for the remaining twenty-three. That matters beyond the
    /// wasted requests: clients cache signed URLs by the deadline the URL states,
    /// so an overstated deadline makes them hold a dead link and suppress the
    /// re-signed one that would have worked.
    ///
    /// The margin covers the round trip from here to the browser that will use
    /// the URL, and the floor keeps a nearly-expired credential from producing a
    /// URL that is already useless — such a URL still fails, but it fails while
    /// the caller is looking at it rather than silently later.
    pub fn signing_ttl(&self, desired: Duration) -> Duration {
        const MARGIN: chrono::TimeDelta = chrono::TimeDelta::minutes(1);
        const FLOOR: Duration = Duration::from_secs(60);

        let Some(expiration) = self.expiration() else {
            return desired;
        };

        let remaining = expiration - chrono::Utc::now() - MARGIN;
        let Ok(remaining) = remaining.to_std() else {
            return FLOOR;
        };

        desired.min(remaining).max(FLOOR)
    }

    pub async fn scoped(
        sub: &str,
        app_id: &str,
        state: &State,
        mode: CredentialsAccess,
    ) -> Result<Self> {
        if matches!(mode, CredentialsAccess::DeviceExecute { .. }) {
            let master = Self::master_credentials().await?;
            let mut content = &master;
            while let RuntimeCredentials::Mixed(mixed) = content {
                content = &mixed.content;
            }
            return mixed_credentials::scope_inner(content, sub, app_id, state, mode).await;
        }

        // Check for mixed-provider configuration first (runtime detection).
        // When per-bucket providers differ, scope each independently.
        if let Some(mixed) = mixed_credentials::MixedRuntimeCredentials::detect_from_env() {
            return Ok(RuntimeCredentials::Mixed(
                mixed.scoped_credentials(sub, app_id, state, mode).await?,
            ));
        }

        let provider = Self::configured_provider_name();

        #[cfg(feature = "r2")]
        if provider.eq_ignore_ascii_case("r2")
            && matches!(
                mode,
                CredentialsAccess::ServerExecute | CredentialsAccess::ShadowExecute
            )
        {
            return Ok(RuntimeCredentials::Mixed(
                R2RuntimeCredentials::from_env()
                    .scoped_server_execute_credentials(sub, app_id)
                    .await?,
            ));
        }

        let credentials = mixed_credentials::provider_to_runtime_credentials(&provider)?;
        mixed_credentials::scope_inner(&credentials, sub, app_id, state, mode).await
    }

    pub async fn master_credentials() -> Result<Self> {
        // Check for mixed-provider configuration first.
        if let Some(mixed) = mixed_credentials::MixedRuntimeCredentials::detect_from_env() {
            return Ok(RuntimeCredentials::Mixed(mixed.master_credentials().await?));
        }

        let provider = Self::configured_provider_name();
        let credentials = mixed_credentials::provider_to_runtime_credentials(&provider)?;
        mixed_credentials::master_inner(&credentials).await
    }

    pub async fn to_store(&self, meta: bool) -> Result<FlowLikeStore> {
        self.to_store_type(if meta {
            flow_like::credentials::StoreType::Meta
        } else {
            flow_like::credentials::StoreType::Content
        })
        .await
    }

    pub async fn to_store_type(
        &self,
        store_type: flow_like::credentials::StoreType,
    ) -> Result<FlowLikeStore> {
        self.into_shared_credentials()
            .to_store_type(store_type)
            .await
    }

    /// Opens an optional standard-S3 bucket for high-churn ephemeral objects
    /// (`system/dispatch/*`, `system/quota/*`, `system/hosted-ai/*`) when
    /// `EPHEMERAL_BUCKET_NAME` is configured. Returns `None` when unset so
    /// callers fall back to `meta_bucket`.
    pub async fn ephemeral_store_from_env(&self) -> Result<Option<FlowLikeStore>> {
        let Some(bucket) = std::env::var("EPHEMERAL_BUCKET_NAME")
            .ok()
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
        else {
            return Ok(None);
        };
        #[cfg(feature = "aws")]
        match self {
            RuntimeCredentials::Aws(aws) => return Ok(Some(aws.ephemeral_store(bucket).await?)),
            RuntimeCredentials::Mixed(mixed) => {
                if let RuntimeCredentials::Aws(aws) = mixed.meta.as_ref() {
                    return Ok(Some(aws.ephemeral_store(bucket).await?));
                }
            }
            #[allow(unreachable_patterns)]
            _ => {}
        }
        let _ = bucket;
        Ok(None)
    }

    pub async fn to_db(&self, app_id: &str) -> Result<ConnectBuilder> {
        let builder = match self {
            #[cfg(feature = "aws")]
            RuntimeCredentials::Aws(aws) => aws.to_db(app_id).await,
            #[cfg(feature = "azure")]
            RuntimeCredentials::Azure(azure) => azure.to_db(app_id).await,
            #[cfg(feature = "gcp")]
            RuntimeCredentials::Gcp(gcp) => gcp.to_db(app_id).await,
            #[cfg(feature = "r2")]
            RuntimeCredentials::R2(r2) => r2.to_db(app_id).await,
            RuntimeCredentials::Mixed(mixed) => mixed.to_db(app_id).await,
        }?;
        Ok(builder.session(process_lance_session()))
    }

    pub async fn to_db_scoped(&self, sub: &str, app_id: &str) -> Result<ConnectBuilder> {
        let builder = match self {
            #[cfg(feature = "aws")]
            RuntimeCredentials::Aws(aws) => aws.to_db_scoped(sub, app_id).await,
            #[cfg(feature = "azure")]
            RuntimeCredentials::Azure(azure) => azure.to_db_scoped(sub, app_id).await,
            #[cfg(feature = "gcp")]
            RuntimeCredentials::Gcp(gcp) => gcp.to_db_scoped(sub, app_id).await,
            #[cfg(feature = "r2")]
            RuntimeCredentials::R2(r2) => r2.to_db_scoped(sub, app_id).await,
            RuntimeCredentials::Mixed(mixed) => mixed.to_db_scoped(sub, app_id).await,
        }?;
        Ok(builder.session(process_lance_session()))
    }

    #[instrument(skip(self, state), level = "debug")]
    pub async fn to_state(&self, state: AppState) -> Result<FlowLikeState> {
        let package_widget_source = state.wasm_registry.clone();
        let hub_client = server_hub_client(&state)?;
        let mut flow_state = match self {
            #[cfg(feature = "aws")]
            RuntimeCredentials::Aws(aws) => aws.to_state(state).await,
            #[cfg(feature = "azure")]
            RuntimeCredentials::Azure(azure) => azure.to_state(state).await,
            #[cfg(feature = "gcp")]
            RuntimeCredentials::Gcp(gcp) => gcp.to_state(state).await,
            #[cfg(feature = "r2")]
            RuntimeCredentials::R2(r2) => r2.to_state(state).await,
            RuntimeCredentials::Mixed(mixed) => mixed.to_state(state).await,
        }?;

        // The API is a shared server: anything built on this state must not
        // fall back to the process's own cloud identity, and calls to a private
        // model's own endpoint or to a hub a profile names must stay out of the
        // network the API runs in.
        flow_state.execution_environment = ExecutionEnvironment::Server;
        flow_state.model_egress = ProviderEgress::for_server();
        flow_state.http_client = Arc::new(hub_client);

        if let Some(package_widget_source) = package_widget_source {
            flow_state
                .register_package_widget_source(package_widget_source)
                .await;
        }

        Ok(flow_state)
    }

    #[instrument(skip(self), level = "debug")]
    pub fn into_shared_credentials(&self) -> SharedCredentials {
        match self {
            #[cfg(feature = "aws")]
            RuntimeCredentials::Aws(aws) => aws.into_shared_credentials(),
            #[cfg(feature = "azure")]
            RuntimeCredentials::Azure(azure) => azure.into_shared_credentials(),
            #[cfg(feature = "gcp")]
            RuntimeCredentials::Gcp(gcp) => gcp.into_shared_credentials(),
            #[cfg(feature = "r2")]
            RuntimeCredentials::R2(r2) => r2.into_shared_credentials(),
            RuntimeCredentials::Mixed(mixed) => mixed.into_shared_credentials(),
        }
    }
}

#[cfg(test)]
mod hub_client_tests {
    use super::*;
    use flow_like::hub::Hub;

    #[test]
    fn the_operators_hubs_are_the_platform_domain_and_its_dependency_hubs() {
        let hubs = [
            "hub.partner.io".to_string(),
            " ".to_string(),
            "http://api:8080".to_string(),
        ];
        let urls: Vec<String> = platform_hub_urls("api.example.com", &hubs)
            .map(String::from)
            .collect();
        assert_eq!(
            urls,
            [
                "https://api.example.com/api/v1",
                "https://hub.partner.io/api/v1",
                "http://api:8080/api/v1"
            ]
        );
    }

    #[tokio::test]
    async fn a_profile_hub_on_the_servers_own_network_is_refused() {
        let own = platform_hub_urls("api.example.com", &[]);
        let http = Arc::new(
            HTTPClient::new_without_refetch()
                .confined_to(HubEgress::new(ProviderEgress::for_server(), own))
                .unwrap(),
        );
        for hub in [
            "169.254.169.254",
            "127.0.0.1:8080",
            "localhost",
            "[fd00:ec2::254]",
        ] {
            let refused = Hub::new(hub, http.clone()).await.unwrap_err().to_string();
            assert!(
                refused.contains("is outside the addresses this server may reach"),
                "{hub}: {refused}"
            );
        }
    }

    #[test]
    fn every_state_and_dependency_lookup_the_api_builds_uses_the_confined_hub_client() {
        let state = include_str!("credentials.rs");
        assert!(state.contains("let hub_client = server_hub_client(&state)?;"));
        assert!(state.contains("flow_state.http_client = Arc::new(hub_client);"));
        let dependencies = include_str!("routes/bit/get_with_dependencies.rs");
        assert!(dependencies.contains("server_hub_client(state)?"));
        assert!(!dependencies.contains("HTTPClient::new_without_refetch()"));
    }
}

#[cfg(test)]
mod storage_path_segment_tests {
    use super::{
        CredentialsAccess, device_execute_prefixes, storage_path_segment, temporary_prefixes,
        validate_path_component,
    };

    /// The overwhelmingly common shape — an opaque ID — must survive untouched,
    /// or every existing scratch object moves the day this lands.
    #[test]
    fn device_user_prefix_matches_existing_server_object_keys() {
        use flow_like_device_protocol::StoragePurpose;
        for sub in ["owner", "auth0|owner", "sink:actor", "josé"] {
            let prefix = device_execute_prefixes(sub, "project")
                .unwrap()
                .remove(&StoragePurpose::User)
                .unwrap();
            let user_directory = flow_like_storage::Path::from(format!("users/{sub}/apps/project"));
            assert_eq!(prefix, format!("{user_directory}/"));
            let database = flow_like_storage::Path::from(format!("users/{sub}/apps/project/db"));
            assert_eq!(format!("{prefix}db"), database.to_string());
        }
        assert_eq!(
            device_execute_prefixes("auth0|owner", "project").unwrap()[&StoragePurpose::User],
            "users/auth0%7Cowner/apps/project/"
        );
    }

    #[test]
    fn device_credential_cache_keys_include_access_and_expiry() {
        let read = CredentialsAccess::DeviceExecute {
            write: false,
            expires_at: 100,
        }
        .to_string();
        let write = CredentialsAccess::DeviceExecute {
            write: true,
            expires_at: 100,
        }
        .to_string();
        let earlier = CredentialsAccess::DeviceExecute {
            write: false,
            expires_at: 50,
        }
        .to_string();
        assert_ne!(read, write);
        assert_ne!(read, earlier);
    }

    /// `State::scoped_credentials` caches a grant under this text and the audit
    /// trail records it, so two modes sharing it would share one grant.
    #[test]
    fn every_access_mode_has_its_own_cache_key() {
        let modes = [
            CredentialsAccess::EditApp,
            CredentialsAccess::ReadApp,
            CredentialsAccess::ReadAppContent,
            CredentialsAccess::EditAppContent,
            CredentialsAccess::ReadAppFiles,
            CredentialsAccess::EditAppFiles,
            CredentialsAccess::ReadAppDb,
            CredentialsAccess::EditAppDb,
            CredentialsAccess::EditUser,
            CredentialsAccess::ReadUser,
            CredentialsAccess::InvokeNone,
            CredentialsAccess::InvokeRead,
            CredentialsAccess::InvokeWrite,
            CredentialsAccess::ServerExecute,
            CredentialsAccess::ShadowExecute,
            CredentialsAccess::ReadLogs,
        ];
        let keys: std::collections::BTreeSet<String> =
            modes.iter().map(ToString::to_string).collect();
        assert_eq!(keys.len(), modes.len(), "{keys:?}");
        assert!(keys.contains("read_app_files") && keys.contains("edit_app_files"));
    }

    #[test]
    fn already_safe_segments_are_returned_verbatim() {
        for value in ["app-1", "user_1", "01JABCDEF0123456789", "a.b-c_d"] {
            assert_eq!(storage_path_segment(value, "fallback"), value);
        }
    }

    /// `validate_path_component` admits `|` and `:` because IdP subjects use
    /// them, so the collapse they force is the normal case, not an edge case.
    #[test]
    fn subjects_that_collapse_stay_distinguishable() {
        for value in ["auth0|123", "auth0:123", "auth0_123"] {
            assert!(
                validate_path_component(value, "sub").is_ok(),
                "{value} should reach the sanitiser at all"
            );
        }
        let segments = ["auth0|123", "auth0:123", "auth0_123"]
            .map(|value| storage_path_segment(value, "user"))
            .to_vec();

        let mut unique = segments.clone();
        unique.sort();
        unique.dedup();
        assert_eq!(
            unique.len(),
            segments.len(),
            "distinct subjects must not share a scratch directory: {segments:?}"
        );
        assert_eq!(storage_path_segment("auth0_123", "user"), "auth0_123");
    }

    #[test]
    fn the_digest_is_stable_across_calls() {
        assert_eq!(
            storage_path_segment("sink:abc", "user"),
            storage_path_segment("sink:abc", "user")
        );
    }

    #[test]
    fn empty_and_fully_stripped_values_fall_back_without_colliding() {
        assert_eq!(storage_path_segment("", "user"), "user");
        let dots = storage_path_segment("...", "user");
        let underscores = storage_path_segment("___", "user");
        assert!(dots.starts_with("user-"), "{dots}");
        assert!(underscores.starts_with("user-"), "{underscores}");
        assert_ne!(dots, underscores);
    }

    #[test]
    fn segments_never_exceed_the_ceiling_or_end_in_a_separator() {
        let long = "a".repeat(200);
        let segment = storage_path_segment(&long, "user");
        assert!(segment.len() <= 80, "{} chars", segment.len());
        assert!(!segment.ends_with('_') && !segment.ends_with('.'));
        // Truncation alone must not merge two different subjects.
        assert_ne!(segment, storage_path_segment(&format!("{long}b"), "user"));
    }

    /// The prefix a scoped credential authorises and the path the `/tmp` route
    /// and the HTTP-sink offload write must be built from the same segments.
    /// This is the invariant every cloud's prefix builder now depends on.
    #[test]
    fn temporary_prefixes_match_what_the_writers_build() {
        let (user_prefix, global_prefix) = temporary_prefixes("sink:abc", "app-1");
        assert_eq!(
            user_prefix,
            format!(
                "tmp/user/{}/apps/{}",
                storage_path_segment("sink:abc", "user"),
                storage_path_segment("app-1", "app")
            )
        );
        assert_eq!(global_prefix, "tmp/global/apps/app-1");
        assert!(!user_prefix.contains(':'), "{user_prefix}");
    }
}

#[cfg(all(test, feature = "aws"))]
mod signing_ttl_tests {
    use super::*;

    fn credentials_expiring_at(
        expiration: Option<chrono::DateTime<chrono::Utc>>,
    ) -> RuntimeCredentials {
        RuntimeCredentials::Aws(AwsRuntimeCredentials {
            access_key_id: Some("AKIATEST".to_string()),
            secret_access_key: Some("secret".to_string()),
            session_token: Some("token".to_string()),
            meta_bucket: "meta".to_string(),
            content_bucket: "content".to_string(),
            logs_bucket: "logs".to_string(),
            region: "us-east-1".to_string(),
            expiration,
            content_path_prefix: None,
            user_content_path_prefix: None,
        })
    }

    /// A signed URL carries its signing credential, so it dies with it. Advertising
    /// a longer deadline is what makes a client cache a link that is already dead.

    #[test]
    fn signing_ttl_never_outlives_a_session_credential() {
        let credentials =
            credentials_expiring_at(Some(chrono::Utc::now() + chrono::Duration::minutes(40)));

        let ttl = credentials.signing_ttl(Duration::from_secs(60 * 60 * 24));
        assert!(
            ttl <= Duration::from_secs(40 * 60),
            "a 24h TTL must be cut down to the credential's 40 remaining minutes, got {ttl:?}"
        );
        assert!(
            ttl >= Duration::from_secs(30 * 60),
            "the clamp must not throw away usable lifetime, got {ttl:?}"
        );
    }

    /// A mixed deployment signs content with its content credential, so that is the
    /// one whose lifetime bounds the URL.

    #[test]
    fn signing_ttl_reads_through_a_mixed_credential_set() {
        let short =
            credentials_expiring_at(Some(chrono::Utc::now() + chrono::Duration::minutes(9)));
        let mixed = RuntimeCredentials::Mixed(mixed_credentials::MixedRuntimeCredentials {
            meta: Box::new(credentials_expiring_at(None)),
            content: Box::new(short),
            logs: Box::new(credentials_expiring_at(None)),
        });

        assert!(
            mixed.signing_ttl(Duration::from_secs(60 * 60 * 24)) <= Duration::from_secs(9 * 60)
        );
    }

    #[test]
    fn signing_ttl_keeps_the_request_for_a_static_credential() {
        let day = Duration::from_secs(60 * 60 * 24);
        assert_eq!(credentials_expiring_at(None).signing_ttl(day), day);
    }

    #[test]
    fn signing_ttl_floors_an_already_dead_credential() {
        let credentials =
            credentials_expiring_at(Some(chrono::Utc::now() - chrono::Duration::hours(1)));
        assert_eq!(
            credentials.signing_ttl(Duration::from_secs(60 * 60 * 24)),
            Duration::from_secs(60)
        );
    }
}

#[cfg(all(test, feature = "aws"))]
mod expiration_tests {
    use super::*;

    fn credentials(minutes: Option<i64>) -> RuntimeCredentials {
        let mut credentials = AwsRuntimeCredentials::new("meta", "content", "logs", "us-east-1");
        credentials.expiration =
            minutes.map(|minutes| chrono::Utc::now() + chrono::Duration::minutes(minutes));
        RuntimeCredentials::Aws(credentials)
    }

    #[test]
    fn cached_grants_require_known_expiry_and_safety_margin() {
        let margin = chrono::Duration::minutes(2);
        assert!(credentials(None).expires_soon(margin));
        assert!(credentials(Some(-1)).expires_soon(margin));
        assert!(credentials(Some(1)).expires_soon(margin));
        assert!(!credentials(Some(10)).expires_soon(margin));
        let mixed = RuntimeCredentials::Mixed(mixed_credentials::MixedRuntimeCredentials {
            meta: Box::new(credentials(Some(10))),
            content: Box::new(credentials(Some(1))),
            logs: Box::new(credentials(Some(20))),
        });
        assert!(mixed.expires_soon(margin));
    }
}
