use base64::Engine;
use flow_like_storage::databases::vector::append_commit::{
    AppendCommit, AppendCommitter, CommitOutcome,
};
use flow_like_types::async_trait;
use reqwest::StatusCode;
use serde::Deserialize;
use serde_json::json;
use std::time::Duration;

/// Outlasts the API's longest answer: 10 s to join a batch, then a commit that may retry for 30 s.
const COMMIT_TIMEOUT: Duration = Duration::from_secs(90);

/// Sends a run's table appends to the API, which commits many runs' appends as one version.
pub struct ApiAppendCommitter {
    client: reqwest::Client,
    url: String,
    token: String,
    run_id: String,
}

#[derive(Deserialize)]
struct CommitResponse {
    version: u64,
}

impl ApiAppendCommitter {
    pub fn new(callback_url: &str, token: &str, run_id: &str) -> Self {
        let client = reqwest::Client::builder()
            .user_agent(concat!("flow-like-executor/", env!("CARGO_PKG_VERSION")))
            .connect_timeout(Duration::from_secs(5))
            .timeout(COMMIT_TIMEOUT)
            .build()
            .unwrap_or_default();
        Self {
            client,
            url: format!(
                "{}/api/v1/execution/tables/commit",
                callback_url.trim_end_matches('/')
            ),
            token: token.to_owned(),
            run_id: run_id.to_owned(),
        }
    }
}

#[async_trait]
impl AppendCommitter for ApiAppendCommitter {
    /// The API accepts only ids under the run that sends them.
    fn append_id(&self) -> String {
        format!("{}/{}", self.run_id, flow_like_types::create_id())
    }

    async fn commit(&self, request: AppendCommit) -> CommitOutcome {
        let body = json!({
            "scope": request.scope.as_str(),
            "branch": request.branch,
            "table": request.table,
            "append_id": request.append_id,
            "transaction": base64::engine::general_purpose::STANDARD.encode(&request.transaction),
        });
        let response = match self
            .client
            .post(&self.url)
            .bearer_auth(&self.token)
            .json(&body)
            .send()
            .await
        {
            Ok(response) => response,
            Err(error) => {
                tracing::warn!(table = %request.table, %error, "Group commit did not answer; committing directly");
                return CommitOutcome::NotCommitted;
            }
        };
        match response.status() {
            StatusCode::OK => match response.json::<CommitResponse>().await {
                Ok(parsed) => CommitOutcome::Committed {
                    version: parsed.version,
                },
                Err(error) => {
                    tracing::warn!(table = %request.table, %error, "Group commit answer was not a version; committing directly");
                    CommitOutcome::NotCommitted
                }
            },
            StatusCode::ACCEPTED => CommitOutcome::Queued,
            StatusCode::NOT_FOUND => CommitOutcome::Unsupported,
            status => {
                tracing::warn!(table = %request.table, %status, "Group commit refused; committing directly");
                CommitOutcome::NotCommitted
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        http::{HeaderMap, StatusCode},
        response::IntoResponse,
        routing::post,
        Json, Router,
    };
    use flow_like_storage::databases::vector::append_commit::AppendScope;
    use std::sync::Arc;

    type Seen = Arc<tokio::sync::Mutex<Vec<(Option<String>, serde_json::Value)>>>;

    async fn server(status: u16, body: serde_json::Value) -> (String, Seen) {
        let seen: Seen = Default::default();
        let record = seen.clone();
        let router = Router::new().route(
            "/api/v1/execution/tables/commit",
            post(
                move |headers: HeaderMap, Json(request): Json<serde_json::Value>| {
                    let record = record.clone();
                    let body = body.clone();
                    async move {
                        let auth = headers
                            .get("authorization")
                            .and_then(|value| value.to_str().ok())
                            .map(str::to_owned);
                        record.lock().await.push((auth, request));
                        (StatusCode::from_u16(status).unwrap(), Json(body)).into_response()
                    }
                },
            ),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}/", listener.local_addr().unwrap());
        tokio::spawn(async move {
            axum::serve(listener, router).await.unwrap();
        });
        (base, seen)
    }

    fn request() -> AppendCommit {
        AppendCommit {
            scope: AppendScope::User,
            branch: "main".into(),
            table: "orders".into(),
            append_id: "run-1/a".into(),
            transaction: vec![1, 2, 3],
        }
    }

    fn committer(base: &str) -> ApiAppendCommitter {
        ApiAppendCommitter::new(base, "jwt", "run-1")
    }

    #[test]
    fn append_ids_are_unique_and_under_the_run() {
        let committer = committer("http://127.0.0.1");
        let (first, second) = (committer.append_id(), committer.append_id());
        assert!(first.starts_with("run-1/") && second.starts_with("run-1/"));
        assert_ne!(first, second);
    }

    #[tokio::test]
    async fn ok_commits_and_sends_the_contract_body() {
        let (base, seen) = server(200, json!({"version": 7})).await;
        let outcome = committer(&base).commit(request()).await;
        assert_eq!(outcome, CommitOutcome::Committed { version: 7 });
        let seen = seen.lock().await;
        assert_eq!(seen[0].0.as_deref(), Some("Bearer jwt"));
        assert_eq!(
            seen[0].1,
            json!({"scope":"user","branch":"main","table":"orders","append_id":"run-1/a","transaction":"AQID"})
        );
    }

    #[tokio::test]
    async fn accepted_is_queued_and_not_found_is_unsupported() {
        for (status, expected) in [
            (202, CommitOutcome::Queued),
            (404, CommitOutcome::Unsupported),
        ] {
            let (base, _) = server(status, json!({})).await;
            assert_eq!(committer(&base).commit(request()).await, expected);
        }
    }

    #[tokio::test]
    async fn refusals_and_unreadable_answers_are_not_committed() {
        for (status, body) in [
            (500, json!({})),
            (503, json!({})),
            (409, json!({})),
            (401, json!({})),
            (200, json!({"unexpected": true})),
        ] {
            let (base, _) = server(status, body).await;
            let outcome = committer(&base).commit(request()).await;
            assert_eq!(outcome, CommitOutcome::NotCommitted, "status {status}");
        }
    }

    #[tokio::test]
    async fn an_unreachable_api_is_not_committed() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        drop(listener);
        let outcome = committer(&base).commit(request()).await;
        assert_eq!(outcome, CommitOutcome::NotCommitted);
    }
}
