use axum::{
    Router,
    extract::DefaultBodyLimit,
    routing::{get, post},
};

use crate::state::AppState;

/// The largest request a hosted model takes, inline media included. A run's media handling keeps
/// what it inlines for a hosted model within this, and links travel instead where they can.
pub(crate) const MAX_MODEL_REQUEST_BYTES: usize =
    flow_like::flow_like_model_provider::llm::relay::MAX_REQUEST_BYTES;

pub(crate) fn model_request_limit() -> DefaultBodyLimit {
    DefaultBodyLimit::max(MAX_MODEL_REQUEST_BYTES)
}

mod bedrock_auth;
pub mod completions;
mod hosted_bit_policy;
mod hosted_connection;
pub(crate) mod hosted_worker;
mod relay;
pub(crate) use relay::{
    UsageRequestContext, current_instance_model_tier, enforce_tier, required_model_tier,
    resolve_usage_context, track_llm_usage,
};
pub mod responses;
pub mod systemone;
pub mod usage;

/// Under `/chat`; clients build it from
/// [`flow_like::flow_like_model_provider::authorization::HOSTED_ABANDON_ROUTE`].
const ABANDON_ROUTE: &str = "/operations/{operation_id}/abandon";

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/completions",
            post(completions::invoke_llm).layer(model_request_limit()),
        )
        .route(ABANDON_ROUTE, post(hosted_worker::abandon))
        .route("/usage", get(usage::get_llm_usage))
}

#[cfg(test)]
mod tests {
    #[test]
    fn clients_abandon_replies_on_the_served_route() {
        assert_eq!(
            format!("/chat{}", super::ABANDON_ROUTE),
            flow_like::flow_like_model_provider::authorization::HOSTED_ABANDON_ROUTE
        );
    }
}
