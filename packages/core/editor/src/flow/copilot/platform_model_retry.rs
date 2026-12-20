//! A model round the provider failed for a passing reason (overload, a rate limit, a server error
//! or a dropped connection) is asked again after a pause instead of ending the turn. Nothing the
//! failed round proposed has run yet, so repeating it cannot replay an action. The provider's own
//! HTTP retry only covers opening the response; these failures also arrive inside an open stream.

use super::{PlanStepStatus, PlatformToolBridge, context, plan_step_frame};
use flow_like_types::tokio;
use rig::completion::CompletionError;
use rig::http_client;
use std::io::ErrorKind;
use std::sync::Arc;
use std::time::Duration;

pub(super) const MODEL_RETRY_STEP: &str = "model_retry";

const DELAYS: [Duration; 5] = [
    Duration::from_secs(2),
    Duration::from_secs(5),
    Duration::from_secs(10),
    Duration::from_secs(20),
    Duration::from_secs(30),
];

const PASSING_STATUSES: [u16; 13] = [
    408, 425, 429, 500, 502, 503, 504, 520, 521, 522, 523, 524, 529,
];

const PASSING: [&str; 29] = [
    "overload",
    "server_error",
    "server error",
    "internal_error",
    "internal error",
    "api_error",
    "rate limit",
    "rate_limit",
    "too many requests",
    "service unavailable",
    "service_unavailable",
    "temporarily unavailable",
    "currently unavailable",
    "bad gateway",
    "gateway timeout",
    "timed out",
    "timeout",
    "deadline_exceeded",
    "deadline exceeded",
    "connection reset",
    "connection closed",
    "connection aborted",
    "broken pipe",
    "unexpected eof",
    "body error",
    // reqwest's text for any failed body read, such as a stream cut on its way to the caller.
    "error decoding response body",
    // The Flow-Like API's in-band report of a provider stream that broke mid-reply.
    "upstream_stream_error",
    "disconnected",
    "try again later",
];

/// Waiting does not fix these, even when the same message also reads like a rate limit.
const LASTING: [&str; 21] = [
    // The Flow-Like API cut a reply still streaming at the request's time limit.
    "upstream_time_limit",
    "insufficient_quota",
    "quota",
    "usage_limit",
    "usage limit",
    "billing",
    "credit",
    "context_length",
    "context length",
    "context window",
    "maximum context",
    "too long",
    "invalid_request",
    "invalid request",
    "invalid_api_key",
    "api key",
    "unauthorized",
    "forbidden",
    "permission",
    "not found",
    "unsupported",
];

/// The passing failures of the current round, counted until a round streams to its end.
#[derive(Default)]
pub(super) struct ModelRetries {
    failures: usize,
}

impl ModelRetries {
    /// How long to wait before asking again; `None` when waiting does not help or the round
    /// used up its retries.
    pub(super) fn delay_after(&mut self, error: &CompletionError) -> Option<Duration> {
        if !passing_failure(error) {
            return None;
        }
        let delay = *DELAYS.get(self.failures)?;
        self.failures += 1;
        Some(delay)
    }

    pub(super) fn round_completed(&mut self) {
        self.failures = 0;
    }

    pub(super) fn attempt(&self) -> usize {
        self.failures
    }
}

pub(super) fn passing_failure(error: &CompletionError) -> bool {
    match error {
        CompletionError::ProviderError(message) | CompletionError::ResponseError(message) => {
            passing_message(message)
        }
        CompletionError::HttpError(error) => passing_http(error),
        _ => false,
    }
}

fn passing_http(error: &http_client::Error) -> bool {
    match error {
        http_client::Error::InvalidStatusCode(status) => {
            PASSING_STATUSES.contains(&status.as_u16())
        }
        http_client::Error::InvalidStatusCodeWithMessage(status, message) => {
            PASSING_STATUSES.contains(&status.as_u16()) && !lasting(message)
        }
        http_client::Error::StreamEnded => true,
        http_client::Error::Instance(error) => dropped_connection(error.as_ref()),
        _ => false,
    }
}

fn dropped_connection(error: &(dyn std::error::Error + 'static)) -> bool {
    let mut source = Some(error);
    while let Some(current) = source {
        if let Some(io) = current.downcast_ref::<std::io::Error>()
            && matches!(
                io.kind(),
                ErrorKind::ConnectionReset
                    | ErrorKind::ConnectionAborted
                    | ErrorKind::ConnectionRefused
                    | ErrorKind::NotConnected
                    | ErrorKind::BrokenPipe
                    | ErrorKind::TimedOut
                    | ErrorKind::UnexpectedEof
            )
        {
            return true;
        }
        source = current.source();
    }
    passing_message(&error.to_string())
}

fn passing_message(message: &str) -> bool {
    let message = message.to_ascii_lowercase();
    !LASTING.iter().any(|needle| message.contains(needle))
        && PASSING.iter().any(|needle| message.contains(needle))
}

fn lasting(message: &str) -> bool {
    let message = message.to_ascii_lowercase();
    LASTING.iter().any(|needle| message.contains(needle))
}

/// Shows the person why the turn pauses, then waits; a cancelled run stops waiting.
pub(super) async fn wait<F: Fn(String)>(
    bridge: &Arc<dyn PlatformToolBridge>,
    on_token: Option<&F>,
    step_id: String,
    retries: &ModelRetries,
    delay: Duration,
    stage: &str,
    error: &CompletionError,
) -> flow_like_types::Result<()> {
    let attempt = retries.attempt();
    tracing::warn!(
        stage,
        attempt,
        max_attempts = DELAYS.len(),
        retry_in_ms = delay.as_millis() as u64,
        %error,
        "Bot model temporarily unavailable; asking again"
    );
    let seconds = delay.as_secs();
    if let Some(callback) = on_token {
        callback(plan_step_frame(
            step_id.clone(),
            format!(
                "The model service is busy. Asking again in {seconds} s (retry {attempt} of {}).",
                DELAYS.len()
            ),
            PlanStepStatus::InProgress,
            MODEL_RETRY_STEP,
        ));
    }
    context::cancellable(bridge, tokio::time::sleep(delay)).await?;
    if let Some(callback) = on_token {
        callback(plan_step_frame(
            step_id,
            format!("The model service was busy; asked again after {seconds} s."),
            PlanStepStatus::Completed,
            MODEL_RETRY_STEP,
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use flow_like_types::reqwest::StatusCode;

    fn provider(message: &str) -> CompletionError {
        CompletionError::ProviderError(message.into())
    }

    fn status(code: u16, message: &str) -> CompletionError {
        CompletionError::HttpError(http_client::Error::InvalidStatusCodeWithMessage(
            StatusCode::from_u16(code).unwrap(),
            message.into(),
        ))
    }

    #[test]
    fn overload_inside_an_open_stream_is_passing() {
        assert!(passing_failure(&provider(
            "server_is_overloaded: Our servers are currently overloaded. Please try again later."
        )));
        assert!(passing_failure(&provider("overloaded_error: Overloaded")));
        assert!(passing_failure(&CompletionError::HttpError(
            http_client::Error::StreamEnded
        )));
        assert!(passing_failure(&status(503, "{}")));
        assert!(passing_failure(&status(
            429,
            "Rate limit reached for requests"
        )));
    }

    #[test]
    fn dropped_connections_are_passing() {
        let reset = std::io::Error::new(ErrorKind::ConnectionReset, "peer reset");
        assert!(passing_failure(&CompletionError::HttpError(
            http_client::Error::Instance(Box::new(reset))
        )));
    }

    #[test]
    fn a_stream_cut_mid_reply_is_passing() {
        assert!(passing_failure(&provider(
            "Http client error: error decoding response body"
        )));
        assert!(passing_failure(&provider(
            "Http client error: Hosted model failed (upstream_stream_error): Upstream stream failed mid-response: connection reset"
        )));
        assert!(passing_failure(&provider(
            "Http client error: Hosted model failed (502): Provider disconnected"
        )));
    }

    #[test]
    fn a_reply_cut_at_its_time_limit_ends_the_round() {
        assert!(!passing_failure(&provider(
            "Http client error: Hosted model failed (upstream_time_limit): The model was still answering when this request reached its time limit; error decoding response body"
        )));
    }

    #[test]
    fn failures_waiting_cannot_fix_end_the_round() {
        assert!(!passing_failure(&status(
            400,
            "Unsupported value: 'none' is not supported with this model"
        )));
        assert!(!passing_failure(&status(
            429,
            "You exceeded your current quota, please check your plan and billing details."
        )));
        assert!(!passing_failure(&provider(
            "usage_limit_reached: The usage limit has been reached"
        )));
        assert!(!passing_failure(&provider(
            "context_length_exceeded: the request timed out on its 400k tokens"
        )));
        assert!(!passing_failure(&CompletionError::ResponseError(
            "private-provider-detail".into()
        )));
    }

    #[test]
    fn retries_grow_and_stop_until_a_round_completes() {
        let overloaded = provider("server_is_overloaded");
        let mut retries = ModelRetries::default();
        let delays: Vec<_> = std::iter::from_fn(|| retries.delay_after(&overloaded)).collect();
        assert_eq!(delays, DELAYS);
        assert_eq!(retries.attempt(), DELAYS.len());
        retries.round_completed();
        assert_eq!(retries.delay_after(&overloaded), Some(DELAYS[0]));
    }
}
