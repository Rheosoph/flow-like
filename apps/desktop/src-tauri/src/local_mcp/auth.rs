use crate::settings::{LocalMcpAccess, LocalMcpToken};
use axum::{
    body::Body,
    extract::{Request, State},
    http::{HeaderMap, StatusCode, header},
    middleware::Next,
    response::{IntoResponse, Response},
};
use flow_like_types::{
    base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD},
    rand::RngCore,
};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, RwLock},
    time::{SystemTime, UNIX_EPOCH},
};
use tauri::AppHandle;

const TOKEN_PREFIX: &str = "flmcp_";
const LAST_USED_PERSIST_INTERVAL_MS: u64 = 60 * 60 * 1000;

/// What the presented token may do, attached to every authenticated HTTP request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Grant {
    pub(super) access: LocalMcpAccess,
}

impl Grant {
    pub(super) fn read_only(&self) -> bool {
        self.access == LocalMcpAccess::ReadOnly
    }
}

pub(super) struct IssuedToken {
    pub(super) record: LocalMcpToken,
    pub(super) secret: String,
}

pub(super) fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or_default()
}

fn digest(secret: &str) -> String {
    format!("{:x}", Sha256::digest(secret.as_bytes()))
}

fn constant_time_eq(left: &str, right: &str) -> bool {
    left.len() == right.len()
        && left
            .bytes()
            .zip(right.bytes())
            .fold(0u8, |diff, (a, b)| diff | (a ^ b))
            == 0
}

pub(super) fn issue(name: String, client: String, access: LocalMcpAccess) -> IssuedToken {
    let mut bytes = [0u8; 32];
    flow_like_types::rand::rng().fill_bytes(&mut bytes);
    let secret = format!("{TOKEN_PREFIX}{}", URL_SAFE_NO_PAD.encode(bytes));
    let hint = secret[secret.len() - 4..].to_owned();
    IssuedToken {
        record: LocalMcpToken {
            id: flow_like_types::create_id(),
            name,
            client,
            access,
            hash: digest(&secret),
            hint,
            created_at: now_ms(),
            last_used_at: None,
        },
        secret,
    }
}

type PersistUse = Box<dyn Fn(String, u64) + Send + Sync>;

/// The saved tokens plus when each was last presented. Usage is persisted at most hourly so an
/// agent polling the server does not rewrite the settings file on every call.
pub(super) struct TokenStore {
    tokens: RwLock<Vec<LocalMcpToken>>,
    used: Mutex<HashMap<String, u64>>,
    persist_use: Option<PersistUse>,
}

impl TokenStore {
    pub(super) fn new(app: AppHandle) -> Self {
        Self {
            tokens: RwLock::new(Vec::new()),
            used: Mutex::new(HashMap::new()),
            persist_use: Some(Box::new(move |id, at| {
                let app = app.clone();
                tauri::async_runtime::spawn(async move {
                    if let Err(error) = super::commands::record_last_used(&app, &id, at).await {
                        tracing::debug!("Local MCP: could not record token use: {error}");
                    }
                });
            })),
        }
    }

    pub(super) fn replace(&self, tokens: Vec<LocalMcpToken>) {
        if let Ok(mut current) = self.tokens.write() {
            *current = tokens;
        }
    }

    pub(super) fn last_used(&self, id: &str) -> Option<u64> {
        self.used.lock().ok()?.get(id).copied()
    }

    fn verify(&self, secret: &str) -> Option<(LocalMcpToken, Grant)> {
        if !secret.starts_with(TOKEN_PREFIX) {
            return None;
        }
        let presented = digest(secret);
        let tokens = self.tokens.read().ok()?;
        tokens
            .iter()
            .find(|token| constant_time_eq(&token.hash, &presented))
            .map(|token| {
                (
                    token.clone(),
                    Grant {
                        access: token.access,
                    },
                )
            })
    }

    fn touch(&self, token: &LocalMcpToken) {
        let now = now_ms();
        if let Ok(mut used) = self.used.lock() {
            used.insert(token.id.clone(), now);
        }
        let stale = token
            .last_used_at
            .is_none_or(|previous| now.saturating_sub(previous) >= LAST_USED_PERSIST_INTERVAL_MS);
        if !stale {
            return;
        }
        if let Ok(mut tokens) = self.tokens.write()
            && let Some(cached) = tokens.iter_mut().find(|cached| cached.id == token.id)
        {
            cached.last_used_at = Some(now);
        }
        if let Some(persist_use) = &self.persist_use {
            persist_use(token.id.clone(), now);
        }
    }
}

fn bearer(headers: &HeaderMap) -> Option<&str> {
    let value = headers.get(header::AUTHORIZATION)?.to_str().ok()?.trim();
    let (scheme, token) = value.split_once(' ')?;
    scheme
        .eq_ignore_ascii_case("bearer")
        .then(|| token.trim())
        .filter(|token| !token.is_empty())
}

fn unauthorized() -> Response {
    let mut response = (
        StatusCode::UNAUTHORIZED,
        "Flow-Like local MCP: send an access token from Settings > Local MCP server as 'Authorization: Bearer <token>'.",
    )
        .into_response();
    response.headers_mut().insert(
        header::WWW_AUTHENTICATE,
        header::HeaderValue::from_static("Bearer realm=\"flow-like-local-mcp\""),
    );
    response
}

pub(super) async fn require_token(
    State(store): State<Arc<TokenStore>>,
    mut request: Request<Body>,
    next: Next,
) -> Response {
    let Some((token, grant)) = bearer(request.headers()).and_then(|secret| store.verify(secret))
    else {
        return unauthorized();
    };
    store.touch(&token);
    request.extensions_mut().insert(grant);
    next.run(request).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Router, extract::Extension, middleware::from_fn_with_state, routing::post};
    use tower::ServiceExt;

    fn detached(tokens: Vec<LocalMcpToken>) -> Arc<TokenStore> {
        Arc::new(TokenStore {
            tokens: RwLock::new(tokens),
            used: Mutex::new(HashMap::new()),
            persist_use: None,
        })
    }

    async fn call(store: Arc<TokenStore>, authorization: Option<&str>) -> (StatusCode, String) {
        let router =
            Router::new()
                .route(
                    "/mcp",
                    post(|Extension(grant): Extension<Grant>| async move {
                        format!("{:?}", grant.access)
                    }),
                )
                .layer(from_fn_with_state(store, require_token));
        let mut request = Request::builder().method("POST").uri("/mcp");
        if let Some(value) = authorization {
            request = request.header(header::AUTHORIZATION, value);
        }
        let response = router
            .oneshot(request.body(Body::empty()).unwrap())
            .await
            .unwrap();
        let status = response.status();
        let body = axum::body::to_bytes(response.into_body(), 1024)
            .await
            .unwrap();
        (status, String::from_utf8_lossy(&body).into_owned())
    }

    #[tokio::test]
    async fn only_saved_tokens_pass_and_carry_their_access() {
        let full = issue(
            "Claude Code".into(),
            "claude-code".into(),
            LocalMcpAccess::Full,
        );
        let read = issue("Codex".into(), "codex".into(), LocalMcpAccess::ReadOnly);
        let store = detached(vec![full.record.clone(), read.record.clone()]);

        let (status, body) = call(store.clone(), Some(&format!("Bearer {}", full.secret))).await;
        assert_eq!((status, body.as_str()), (StatusCode::OK, "Full"));
        let (status, body) = call(store.clone(), Some(&format!("Bearer {}", read.secret))).await;
        assert_eq!((status, body.as_str()), (StatusCode::OK, "ReadOnly"));
        assert!(store.last_used(&full.record.id).is_some());

        let forged = format!("Bearer {}", full.record.hash);
        for header in [
            None,
            Some("Bearer"),
            Some("Bearer flmcp_wrong"),
            Some(forged.as_str()),
        ] {
            let (status, _) = call(store.clone(), header).await;
            assert_eq!(status, StatusCode::UNAUTHORIZED, "{header:?}");
        }

        store.replace(vec![read.record.clone()]);
        let (status, _) = call(store, Some(&format!("Bearer {}", full.secret))).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "revoked token");
    }

    #[test]
    fn issued_secret_matches_only_its_own_hash() {
        let issued = issue(
            "Claude Code".into(),
            "claude-code".into(),
            LocalMcpAccess::Full,
        );
        assert!(issued.secret.starts_with(TOKEN_PREFIX));
        assert_eq!(issued.record.hash, digest(&issued.secret));
        assert!(issued.secret.ends_with(&issued.record.hint));
        let other = issue("Codex".into(), "codex".into(), LocalMcpAccess::ReadOnly);
        assert_ne!(issued.record.hash, other.record.hash);
        assert!(!constant_time_eq(&issued.record.hash, &other.record.hash));
    }

    #[test]
    fn bearer_header_parsing_is_strict() {
        let mut headers = HeaderMap::new();
        assert_eq!(bearer(&headers), None);
        headers.insert(header::AUTHORIZATION, "Bearer flmcp_abc".parse().unwrap());
        assert_eq!(bearer(&headers), Some("flmcp_abc"));
        headers.insert(
            header::AUTHORIZATION,
            "bearer   flmcp_abc ".parse().unwrap(),
        );
        assert_eq!(bearer(&headers), Some("flmcp_abc"));
        headers.insert(header::AUTHORIZATION, "Basic flmcp_abc".parse().unwrap());
        assert_eq!(bearer(&headers), None);
        headers.insert(header::AUTHORIZATION, "Bearer ".parse().unwrap());
        assert_eq!(bearer(&headers), None);
    }
}
