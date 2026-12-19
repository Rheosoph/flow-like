//! Files written into watched folders of apps' storage go to the API, which starts the Events
//! watching them ("Files added to folder"). A file in a folder nobody watches costs one cached
//! lookup of its app's watched folders and no API call.

use flow_like_file_accounting::folder_watch::Reporter;
use flow_like_secrets::{
    AwsParameterStoreProviderConfig, ExposeSecret, ProviderConfig, SecretRef, SecretStore,
    SecretStoreConfig,
};
use lambda_runtime::tracing;
use std::time::Duration;

/// How long a container keeps an app's watched folders before asking the database again.
const WATCH_TTL: Duration = Duration::from_secs(30);
const TOKEN_KEY: &str = "SINK_TRIGGER_JWT";

/// On when `API_BASE_URL` and `FILES_ADDED_SECRET_PREFIX` are set: the SSM prefix holding
/// `SINK_TRIGGER_JWT`, a registered `files_added` sink token. Accounting runs without it.
pub async fn reporter_from_env() -> Option<Reporter> {
    let api_base_url = non_empty_env("API_BASE_URL")?;
    let prefix = non_empty_env("FILES_ADDED_SECRET_PREFIX")?;
    let reporter = match read_token(prefix).await {
        Ok(token) => Reporter::new(&api_base_url, token, WATCH_TTL),
        Err(error) => Err(format!(
            "the files_added sink token could not be read: {error}"
        )),
    };
    reporter
        .inspect_err(|error| tracing::error!(%error, "Folder triggers are off"))
        .ok()
}

fn non_empty_env(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

async fn read_token(prefix: String) -> Result<String, String> {
    let secrets = SecretStore::new(SecretStoreConfig::default().with_provider(
        ProviderConfig::AwsParameterStore(AwsParameterStoreProviderConfig {
            prefix: Some(prefix),
            with_decryption: true,
            ..Default::default()
        }),
    ))
    .map_err(|error| error.to_string())?;
    let value = secrets
        .get_secret_string(&SecretRef::new(TOKEN_KEY))
        .await
        .map_err(|error| error.to_string())?;
    Ok(ExposeSecret::expose_secret(&*value).trim().to_owned())
}
