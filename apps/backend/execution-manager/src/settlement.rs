//! Settles a run's runtime quota from the duration the manager measured. A run
//! reports its own runtime through its gateway; when that report is lost, its
//! quota stays held until the reservation expires. The manager's report goes
//! straight to the API, and the API keeps whichever settlement arrives first.

use crate::{CommonConfig, Dispatch, Result};
use base64::Engine;
use serde_json::{Value, json};
use std::time::Duration;

/// Lets the run's own settlement, which carries the exact runtime, land first.
const REPORT_DELAY: Duration = Duration::from_secs(10);
const RETRY_BUDGET: Duration = Duration::from_secs(60);

pub struct Supervised {
    url: String,
    manager_token: String,
    executor_jwt: String,
}

impl Supervised {
    /// `None` for a run without a signed runtime allowance: nothing to settle.
    pub fn new(config: &CommonConfig, payload: &Dispatch) -> Option<Self> {
        has_runtime_allowance(&payload.executor_jwt).then(|| Self {
            url: format!(
                "{}/api/v1/execution/quota/supervised",
                config.callback_url.trim_end_matches('/')
            ),
            manager_token: config.token.clone(),
            executor_jwt: payload.executor_jwt.clone(),
        })
    }

    pub async fn report(self, runtime: Duration, status: &'static str, run_id: String) {
        tokio::time::sleep(REPORT_DELAY).await;
        if let Err(error) = self.send(runtime, status, RETRY_BUDGET).await {
            tracing::warn!(run_id = %crate::diagnostic_run_id(&run_id), %error, "Supervised quota settlement failed");
        }
    }

    async fn send(&self, runtime: Duration, status: &str, budget: Duration) -> Result<bool> {
        static CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
        let client = CLIENT.get_or_init(|| {
            reqwest::Client::builder()
                .timeout(Duration::from_secs(10))
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .expect("supervised settlement client")
        });
        let body = json!({
            "runtime_ms": u64::try_from(runtime.as_millis()).unwrap_or(u64::MAX),
            "status": status,
        });
        let deadline = tokio::time::Instant::now() + budget;
        let mut backoff = Duration::from_millis(500);
        loop {
            let failure = match client
                .post(&self.url)
                .bearer_auth(&self.executor_jwt)
                .header("x-execution-manager-token", &self.manager_token)
                .json(&body)
                .send()
                .await
            {
                Ok(response) if response.status().is_success() => {
                    let value: Value = response.json().await?;
                    return Ok(value["accepted"].as_bool().unwrap_or(false));
                }
                Ok(response) if !retryable(response.status()) => {
                    return Err(crate::Error::internal(format!(
                        "API refused the supervised settlement with {}",
                        response.status()
                    )));
                }
                Ok(response) => format!("API answered {}", response.status()),
                Err(error) => error.to_string(),
            };
            if tokio::time::Instant::now() + backoff > deadline {
                return Err(crate::Error::internal(failure));
            }
            tokio::time::sleep(backoff).await;
            backoff = (backoff * 2).min(Duration::from_secs(5));
        }
    }
}

fn retryable(status: reqwest::StatusCode) -> bool {
    status.is_server_error()
        || status == reqwest::StatusCode::REQUEST_TIMEOUT
        || status == reqwest::StatusCode::TOO_MANY_REQUESTS
}

/// Reads the claim without verifying the token: the API verifies it, and this
/// only spares runs without an allowance a request.
fn has_runtime_allowance(jwt: &str) -> bool {
    jwt.split('.')
        .nth(1)
        .and_then(|claims| {
            base64::engine::general_purpose::URL_SAFE_NO_PAD
                .decode(claims)
                .ok()
        })
        .and_then(|claims| serde_json::from_slice::<Value>(&claims).ok())
        .is_some_and(|claims| claims["runtime_limit_ms"].as_u64().is_some())
}

/// The status the API records for a run that ended without its own report.
pub fn terminal_status(result: &Result<Value>) -> &'static str {
    match result {
        Ok(value) => match value["status"]
            .as_str()
            .map(str::to_ascii_lowercase)
            .as_deref()
        {
            Some("completed" | "success" | "succeeded") | None => "completed",
            Some("cancelled" | "canceled") => "cancelled",
            Some("timeout" | "timed_out") => "timeout",
            Some(_) => "failed",
        },
        Err(_) => "failed",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Json, Router, http::HeaderMap, http::StatusCode, routing::post};
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    fn jwt(claims: Value) -> String {
        let encode = |value: &Value| {
            base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(value.to_string())
        };
        format!(
            "{}.{}.sig",
            encode(&json!({"alg":"ES256"})),
            encode(&claims)
        )
    }

    async fn api(
        statuses: Vec<StatusCode>,
    ) -> (String, Arc<AtomicUsize>, Arc<std::sync::Mutex<Vec<Value>>>) {
        let calls = Arc::new(AtomicUsize::new(0));
        let bodies = Arc::new(std::sync::Mutex::new(Vec::new()));
        let (counter, seen) = (calls.clone(), bodies.clone());
        let app = Router::new().route(
            "/api/v1/execution/quota/supervised",
            post(move |headers: HeaderMap, Json(body): Json<Value>| {
                let call = counter.fetch_add(1, Ordering::SeqCst);
                let status = statuses.get(call).copied().unwrap_or(StatusCode::OK);
                assert_eq!(
                    headers["x-execution-manager-token"],
                    "m".repeat(32).as_str()
                );
                assert!(
                    headers["authorization"]
                        .to_str()
                        .unwrap()
                        .starts_with("Bearer ")
                );
                seen.lock().unwrap().push(body);
                async move { (status, Json(json!({"accepted": true}))) }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (url, calls, bodies)
    }

    fn supervised(url: &str) -> Supervised {
        Supervised {
            url: format!("{url}/api/v1/execution/quota/supervised"),
            manager_token: "m".repeat(32),
            executor_jwt: jwt(json!({"run_id":"run","runtime_limit_ms":30_000})),
        }
    }

    #[test]
    fn only_runs_with_an_allowance_are_reported() {
        assert!(has_runtime_allowance(&jwt(
            json!({"runtime_limit_ms":30_000})
        )));
        assert!(!has_runtime_allowance(&jwt(json!({"run_id":"run"}))));
        assert!(!has_runtime_allowance("not-a-jwt"));
    }

    #[test]
    fn terminal_status_follows_the_run_result() {
        assert_eq!(
            terminal_status(&Ok(json!({"status":"Completed"}))),
            "completed"
        );
        assert_eq!(terminal_status(&Ok(json!({"status":"Failed"}))), "failed");
        assert_eq!(terminal_status(&Ok(json!({}))), "completed");
        assert_eq!(
            terminal_status(&Err(crate::Error::internal("lost"))),
            "failed"
        );
    }

    #[tokio::test]
    async fn transient_failures_are_retried_until_accepted() {
        let (url, calls, bodies) = api(vec![
            StatusCode::SERVICE_UNAVAILABLE,
            StatusCode::BAD_GATEWAY,
        ])
        .await;
        let accepted = supervised(&url)
            .send(
                Duration::from_millis(1_234),
                "completed",
                Duration::from_secs(10),
            )
            .await
            .unwrap();
        assert!(accepted);
        assert_eq!(calls.load(Ordering::SeqCst), 3);
        assert_eq!(
            bodies.lock().unwrap()[2],
            json!({"runtime_ms":1_234,"status":"completed"})
        );
    }

    #[tokio::test]
    async fn refusals_are_not_retried() {
        let (url, calls, _) = api(vec![StatusCode::FORBIDDEN]).await;
        assert!(
            supervised(&url)
                .send(Duration::from_secs(1), "failed", Duration::from_secs(10))
                .await
                .is_err()
        );
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn retries_stop_at_the_budget() {
        let (url, calls, _) = api(vec![StatusCode::SERVICE_UNAVAILABLE; 100]).await;
        let started = std::time::Instant::now();
        assert!(
            supervised(&url)
                .send(
                    Duration::from_secs(1),
                    "failed",
                    Duration::from_millis(1_200)
                )
                .await
                .is_err()
        );
        assert!(started.elapsed() < Duration::from_secs(3));
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }
}
