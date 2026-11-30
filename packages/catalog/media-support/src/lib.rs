extern crate flow_like_runtime as flow_like;

pub mod pins;
pub mod provider;
pub mod request;
mod vertex;
pub use vertex::validate_vertex_endpoint;

/// The `custom:vertex` media providers fall back to Google application-default
/// credentials when the provider carries neither an access token nor a
/// service-account key. This uses the host process's own identity. Refuse that
/// server-side before any provider dispatch so a flow cannot use the executor's
/// Google identity.
pub fn ensure_vertex_credentials_explicit(
    context: &flow_like::flow::execution::context::ExecutionContext,
    provider: &flow_like_model_provider::provider::ModelProvider,
) -> flow_like_types::Result<()> {
    ensure_vertex_credentials_explicit_in(context.execution_environment(), provider)
}

/// [`ensure_vertex_credentials_explicit`] for a caller that holds no execution context.
pub fn ensure_vertex_credentials_explicit_in(
    environment: flow_like::flow::execution::ExecutionEnvironment,
    provider: &flow_like_model_provider::provider::ModelProvider,
) -> flow_like_types::Result<()> {
    if provider.provider_name != "custom:vertex" {
        return Ok(());
    }
    let has_explicit = provider.params.as_ref().is_some_and(|params| {
        [
            "access_token",
            "service_account_json",
            "service_account_key",
        ]
        .iter()
        .any(|key| {
            params
                .get(*key)
                .and_then(|value| value.as_str())
                .is_some_and(|value| !value.trim().is_empty())
        })
    });
    if has_explicit {
        return Ok(());
    }
    environment.ensure_no_ambient_credentials("custom:vertex", "application_default")
}
