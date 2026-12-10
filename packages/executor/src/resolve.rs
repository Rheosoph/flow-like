//! Resolves [`DispatchPayloadRef`] into a concrete [`DispatchPayload`].
//!
//! Queue-based runtimes (SQS → Lambda, EventBridge → ECS) may receive
//! either an inline payload or a signed reference to the full payload in object
//! storage. Remote references bind the URL and content hash to the worker JWT.

use flow_like_types::dispatch::{DispatchPayload, DispatchPayloadRef};
use std::sync::OnceLock;
use std::time::Duration;

const FETCH_CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const FETCH_TIMEOUT: Duration = Duration::from_secs(60);
/// Pauses before the second and the third attempt of a bounded fetch.
///
/// Every bounded fetch is an idempotent GET. The failures seen in production
/// came at once (`error sending request` about 0.1 s in), and a failed fetch
/// of a run's compiled artifact rejects the whole run, so a short retry on a
/// new connection costs far less than the lost run.
const FETCH_RETRY_DELAYS: [Duration; 2] = [Duration::from_millis(250), Duration::from_secs(1)];
/// No retry starts once this much time has passed since the first attempt,
/// so a slow or hanging endpoint is not retried into minutes of startup.
const FETCH_RETRY_WINDOW: Duration = Duration::from_secs(15);
/// The HTTP sink accepts bodies up to 10 MiB, and JSON string escaping can
/// inflate the staged form up to ~6x, so the cap must leave that headroom
/// while still preventing unbounded buffering.
pub const MAX_REMOTE_PAYLOAD_BYTES: u64 = 64 * 1024 * 1024;

/// Payload cap, overridable via `EXECUTOR_MAX_REMOTE_PAYLOAD_BYTES` (min 1 MiB).
pub fn max_remote_payload_bytes() -> u64 {
    static CAP: OnceLock<u64> = OnceLock::new();
    *CAP.get_or_init(|| {
        std::env::var("EXECUTOR_MAX_REMOTE_PAYLOAD_BYTES")
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
            .filter(|v| *v >= 1024 * 1024)
            .unwrap_or(MAX_REMOTE_PAYLOAD_BYTES)
    })
}

/// Resolve a [`DispatchPayloadRef`] into a [`DispatchPayload`].
///
/// - `Inline` → returned as-is.
/// - `Remote` → validates the reference, fetches bounded JSON, and checks its hash.
pub async fn resolve_payload(
    payload_ref: DispatchPayloadRef,
) -> Result<DispatchPayload, ResolveError> {
    match payload_ref {
        DispatchPayloadRef::Inline(payload) => Ok(*payload),
        DispatchPayloadRef::Remote { remote_url } => {
            // The presigned URL carries its bearer-equivalent signature in the
            // query string, so it must never appear in logs.
            tracing::info!("Fetching remote dispatch payload");

            let (url, proof) = flow_like_types::dispatch::split_claim_check_url(&remote_url)
                .ok_or_else(|| {
                    ResolveError::Deserialize("Unsigned claim-check reference".into())
                })?;
            let claims = crate::jwt::verify_claim_check(proof)
                .await
                .map_err(|_| ResolveError::Fetch("Invalid claim-check signature".to_string()))?;
            let binding = claims.claim_check;
            if !binding.matches_url(url) {
                return Err(ResolveError::Deserialize(
                    "Invalid claim-check URL binding".into(),
                ));
            }
            let body = fetch_bounded(url, max_remote_payload_bytes()).await?;
            if !binding.matches_body(&body) {
                return Err(ResolveError::Deserialize(
                    "Claim-check content hash mismatch".to_string(),
                ));
            }
            serde_json::from_slice(&body).map_err(|e| ResolveError::Deserialize(e.to_string()))
        }
    }
}

/// GET a presigned URL with connect/total timeouts, redirects refused, and the
/// response body capped at `max_bytes`. Transport failures and 408, 429 and
/// 5xx answers are retried twice at most, within 15 s of the first attempt.
pub async fn fetch_bounded(url: &str, max_bytes: u64) -> Result<Vec<u8>, ResolveError> {
    fetch_bounded_with(url, None, max_bytes).await
}

/// [`fetch_bounded`] with an optional bearer token, for hub endpoints that
/// authenticate the executor by its JWT rather than by a presigned URL.
pub async fn fetch_bounded_with(
    url: &str,
    bearer: Option<&str>,
    max_bytes: u64,
) -> Result<Vec<u8>, ResolveError> {
    fetch_retrying(url, bearer, max_bytes)
        .await
        .map_err(|failure| failure.error)
}

/// [`fetch_bounded_with`] for a hub resource that may not exist: `None` when
/// the hub answers 404.
pub async fn fetch_optional_with(
    url: &str,
    bearer: &str,
    max_bytes: u64,
) -> Result<Option<Vec<u8>>, ResolveError> {
    match fetch_retrying(url, Some(bearer), max_bytes).await {
        Ok(body) => Ok(Some(body)),
        Err(failure) if failure.status == Some(reqwest::StatusCode::NOT_FOUND) => Ok(None),
        Err(failure) => Err(failure.error),
    }
}

async fn fetch_retrying(
    url: &str,
    bearer: Option<&str>,
    max_bytes: u64,
) -> Result<Vec<u8>, FetchFailure> {
    let client = bounded_client().await.map_err(|error| FetchFailure {
        error,
        transient: false,
        status: None,
    })?;
    let started = tokio::time::Instant::now();
    let mut attempts = 1;
    loop {
        let failure = match fetch_once(authorized(client.get(url), bearer), max_bytes).await {
            Ok(body) => return Ok(body),
            Err(failure) => failure,
        };
        let retry = FETCH_RETRY_DELAYS
            .get(attempts - 1)
            .copied()
            .filter(|delay| failure.transient && started.elapsed() + *delay < FETCH_RETRY_WINDOW);
        let Some(delay) = retry else {
            return Err(match failure.error {
                ResolveError::Fetch(message) if attempts > 1 => FetchFailure {
                    error: ResolveError::Fetch(format!("{message} (after {attempts} attempts)")),
                    ..failure
                },
                _ => failure,
            });
        };
        // The URL is a bearer capability: the log names the failure only.
        tracing::warn!(attempt = attempts, error = %failure.error, "Bounded fetch failed; retrying");
        tokio::time::sleep(delay).await;
        attempts += 1;
    }
}

/// POST `body` as JSON to a hub endpoint that authenticates the executor by
/// `bearer`, reading at most `max_bytes` of the answer. Sent once: the caller
/// decides whether a failed request is worth another.
pub async fn post_json_bounded_with<T: serde::Serialize + ?Sized>(
    url: &str,
    bearer: &str,
    body: &T,
    max_bytes: u64,
) -> Result<Vec<u8>, ResolveError> {
    let client = bounded_client().await?;
    fetch_once(
        authorized(client.post(url), Some(bearer)).json(body),
        max_bytes,
    )
    .await
    .map_err(|failure| failure.error)
}

async fn bounded_client() -> Result<&'static reqwest::Client, ResolveError> {
    static CLIENT: tokio::sync::OnceCell<reqwest::Client> = tokio::sync::OnceCell::const_new();
    CLIENT
        .get_or_try_init(|| async {
            reqwest::Client::builder()
                .user_agent(concat!("flow-like-executor/", env!("CARGO_PKG_VERSION")))
                .redirect(reqwest::redirect::Policy::none())
                .connect_timeout(FETCH_CONNECT_TIMEOUT)
                .timeout(FETCH_TIMEOUT)
                .build()
                .map_err(|e| ResolveError::Fetch(e.to_string()))
        })
        .await
}

fn authorized(request: reqwest::RequestBuilder, bearer: Option<&str>) -> reqwest::RequestBuilder {
    match bearer {
        Some(token) => request.bearer_auth(token),
        None => request,
    }
}

/// One failed fetch attempt, whether another attempt could succeed, and the
/// HTTP status the endpoint answered with, if it answered.
struct FetchFailure {
    error: ResolveError,
    transient: bool,
    status: Option<reqwest::StatusCode>,
}

impl FetchFailure {
    fn permanent(message: String) -> Self {
        Self {
            error: ResolveError::Fetch(message),
            transient: false,
            status: None,
        }
    }

    /// The connection or the body stream broke, or a timeout fired. Only a
    /// builder error, an unusable URL, fails the same way every time.
    fn transport(error: reqwest::Error) -> Self {
        let transient = !error.is_builder();
        Self {
            error: ResolveError::Fetch(error_chain(&error.without_url())),
            transient,
            status: None,
        }
    }
}

async fn fetch_once(
    request: reqwest::RequestBuilder,
    max_bytes: u64,
) -> Result<Vec<u8>, FetchFailure> {
    let mut response = request.send().await.map_err(FetchFailure::transport)?;

    let status = response.status();
    if !status.is_success() {
        return Err(FetchFailure {
            error: ResolveError::Fetch(format!("HTTP {status} from payload URL")),
            transient: status.is_server_error()
                || status == reqwest::StatusCode::REQUEST_TIMEOUT
                || status == reqwest::StatusCode::TOO_MANY_REQUESTS,
            status: Some(status),
        });
    }

    if response
        .content_length()
        .is_some_and(|length| length > max_bytes)
    {
        return Err(FetchFailure::permanent(format!(
            "remote payload exceeds the {max_bytes} byte limit"
        )));
    }

    let mut body =
        Vec::with_capacity(response.content_length().unwrap_or_default().min(max_bytes) as usize);
    while let Some(chunk) = response.chunk().await.map_err(FetchFailure::transport)? {
        if (body.len() as u64).saturating_add(chunk.len() as u64) > max_bytes {
            return Err(FetchFailure::permanent(format!(
                "remote payload exceeds the {max_bytes} byte limit"
            )));
        }
        body.extend_from_slice(&chunk);
    }

    Ok(body)
}

/// An error and its causes on one line. reqwest's own message for a failed
/// send is only `error sending request`; the cause (a closed connection, a
/// refused connect, a DNS failure) tells a transient fault from a broken
/// deployment. The URL was stripped, and transport causes never carry the
/// query string that holds a presigned signature.
fn error_chain(error: &dyn std::error::Error) -> String {
    let mut message = error.to_string();
    let mut source = error.source();
    while let Some(cause) = source {
        let cause_message = cause.to_string();
        if !message.contains(&cause_message) {
            message.push_str(": ");
            message.push_str(&cause_message);
        }
        source = cause.source();
    }
    message
}

/// Convenience: parse a JSON string as [`DispatchPayloadRef`] and resolve it.
pub async fn resolve_payload_from_str(json: &str) -> Result<DispatchPayload, ResolveError> {
    let payload_ref: DispatchPayloadRef =
        serde_json::from_str(json).map_err(|e| ResolveError::Deserialize(e.to_string()))?;
    resolve_payload(payload_ref).await
}

#[derive(Debug, thiserror::Error)]
pub enum ResolveError {
    #[error("Failed to fetch remote payload: {0}")]
    Fetch(String),
    #[error("Failed to deserialize payload: {0}")]
    Deserialize(String),
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{extract::ConnectInfo, http::HeaderMap, response::Redirect, routing::get, Router};
    use std::{net::SocketAddr, sync::Arc};

    #[tokio::test]
    async fn bounded_fetches_reuse_connections_without_reusing_credentials() {
        let observations = Arc::new(tokio::sync::Mutex::new(Vec::new()));
        let received = observations.clone();
        let router = Router::new().route(
            "/",
            get(
                move |ConnectInfo(peer): ConnectInfo<SocketAddr>, headers: HeaderMap| {
                    let received = received.clone();
                    async move {
                        let token = headers
                            .get(reqwest::header::AUTHORIZATION)
                            .map(|value| value.to_str().unwrap().to_owned());
                        received.lock().await.push((peer, token));
                        "payload"
                    }
                },
            ),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            axum::serve(
                listener,
                router.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .await
            .unwrap();
        });

        for token in [None, Some("first-run"), Some("second-run"), None] {
            assert_eq!(
                fetch_bounded_with(&base, token, 64).await.unwrap(),
                b"payload"
            );
        }

        let observations = observations.lock().await;
        assert_eq!(observations.len(), 4);
        assert!(observations
            .iter()
            .all(|(peer, _)| *peer == observations[0].0));
        assert_eq!(
            observations
                .iter()
                .map(|(_, token)| token.as_deref())
                .collect::<Vec<_>>(),
            [
                None,
                Some("Bearer first-run"),
                Some("Bearer second-run"),
                None
            ]
        );
        server.abort();
    }

    #[tokio::test]
    async fn pooled_fetches_still_reject_redirects_and_oversized_bodies() {
        let router = Router::new()
            .route(
                "/redirect",
                get(|| async { Redirect::temporary("/payload") }),
            )
            .route("/payload", get(|| async { "payload" }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            axum::serve(listener, router).await.unwrap();
        });

        let redirect = fetch_bounded(&format!("{base}/redirect"), 64)
            .await
            .unwrap_err();
        assert!(matches!(redirect, ResolveError::Fetch(message) if message.contains("307")));
        let oversized = fetch_bounded(&format!("{base}/payload"), 3)
            .await
            .unwrap_err();
        assert!(
            matches!(oversized, ResolveError::Fetch(message) if message.contains("3 byte limit"))
        );
        server.abort();
    }

    /// Answers the n-th connection with `script[n]`: `None` closes it without
    /// a response, as a server that dropped the connection would, and a status
    /// answers with that status. Connections past the script get `200 payload`.
    async fn scripted_server(
        script: Vec<Option<u16>>,
    ) -> (
        String,
        Arc<std::sync::atomic::AtomicUsize>,
        tokio::task::JoinHandle<()>,
    ) {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/artifact.flcb", listener.local_addr().unwrap());
        let connections = Arc::new(AtomicUsize::new(0));
        let counted = connections.clone();
        let server = tokio::spawn(async move {
            loop {
                let (mut socket, _) = listener.accept().await.unwrap();
                let index = counted.fetch_add(1, Ordering::SeqCst);
                let mut head = Vec::new();
                let mut buffer = [0u8; 1024];
                while !head.windows(4).any(|window| window == b"\r\n\r\n") {
                    match socket.read(&mut buffer).await {
                        Ok(0) | Err(_) => break,
                        Ok(read) => head.extend_from_slice(&buffer[..read]),
                    }
                }
                let Some(status) = script.get(index).copied().unwrap_or(Some(200)) else {
                    drop(socket);
                    continue;
                };
                let body = if status == 200 { "payload" } else { "" };
                let response = format!(
                    "HTTP/1.1 {status} Scripted\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = socket.write_all(response.as_bytes()).await;
            }
        });
        (url, connections, server)
    }

    #[tokio::test]
    async fn a_dropped_connection_is_retried_on_a_new_one() {
        let (url, connections, server) = scripted_server(vec![None]).await;

        assert_eq!(fetch_bounded(&url, 64).await.unwrap(), b"payload");
        assert_eq!(connections.load(std::sync::atomic::Ordering::SeqCst), 2);
        server.abort();
    }

    #[tokio::test]
    async fn transient_answers_are_retried_until_the_attempts_run_out() {
        let (url, connections, server) = scripted_server(vec![Some(500), None]).await;
        assert_eq!(fetch_bounded(&url, 64).await.unwrap(), b"payload");
        assert_eq!(connections.load(std::sync::atomic::Ordering::SeqCst), 3);
        server.abort();

        let (url, connections, server) =
            scripted_server(vec![Some(503), Some(429), Some(408), Some(503)]).await;
        let error = fetch_bounded(&url, 64).await.unwrap_err();
        assert!(
            matches!(&error, ResolveError::Fetch(message)
                if message.contains("408") && message.ends_with("(after 3 attempts)")),
            "{error}"
        );
        assert_eq!(connections.load(std::sync::atomic::Ordering::SeqCst), 3);
        server.abort();
    }

    #[tokio::test]
    async fn permanent_answers_fail_on_the_first_attempt() {
        for status in [403, 404] {
            let (url, connections, server) = scripted_server(vec![Some(status)]).await;
            let error = fetch_bounded(&url, 64).await.unwrap_err();
            assert!(
                matches!(&error, ResolveError::Fetch(message)
                    if message.contains(&status.to_string()) && !message.contains("attempts")),
                "{error}"
            );
            assert_eq!(connections.load(std::sync::atomic::Ordering::SeqCst), 1);
            server.abort();
        }
    }

    #[test]
    fn transport_errors_name_their_cause() {
        #[derive(Debug)]
        struct Cause;
        impl std::fmt::Display for Cause {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("connection closed before message completed")
            }
        }
        impl std::error::Error for Cause {}

        #[derive(Debug)]
        struct Send(Cause);
        impl std::fmt::Display for Send {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("error sending request")
            }
        }
        impl std::error::Error for Send {
            fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
                Some(&self.0)
            }
        }

        assert_eq!(
            error_chain(&Send(Cause)),
            "error sending request: connection closed before message completed"
        );
    }
}
