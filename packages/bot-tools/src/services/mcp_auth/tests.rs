use std::sync::{Arc, Mutex};

use flow_like_types::tokio::io::{AsyncReadExt, AsyncWriteExt};
use flow_like_types::tokio::net::{TcpListener, TcpStream};
use serde_json::{Value, json};

use super::*;
use crate::testing::FakeEnv;

#[test]
fn a_bearer_challenge_yields_its_metadata_url_and_scope() {
    let params = bearer_params(
        r#"Bearer error="invalid_token", error_description="Missing Authorization header", scope="mcp-api.all:write", resource_metadata="https://mcp.eu.vanta.com/.well-known/oauth-protected-resource""#,
    );
    assert_eq!(params["scope"], "mcp-api.all:write");
    assert_eq!(
        params["resource_metadata"],
        "https://mcp.eu.vanta.com/.well-known/oauth-protected-resource"
    );
    assert_eq!(params["error"], "invalid_token");
    let bare = bearer_params(r#"Bearer realm=mcp, scope="a \"b\"""#);
    assert_eq!(bare["realm"], "mcp");
    assert_eq!(bare["scope"], "a \"b\"");
    assert!(bearer_params("Basic realm=x").is_empty());
}

#[test]
fn a_resource_covers_its_own_origin_and_paths_below_it() {
    let server = Url::parse("https://mcp.eu.vanta.com/mcp").unwrap();
    assert!(resource_covers("https://mcp.eu.vanta.com", &server));
    assert!(resource_covers("https://mcp.eu.vanta.com/", &server));
    assert!(resource_covers("https://mcp.eu.vanta.com/mcp", &server));
    assert!(resource_covers("https://MCP.eu.vanta.com:443/mcp/", &server));
    for other in [
        "https://mcp.vanta.com",
        "https://mcp.eu.vanta.com/mc",
        "https://mcp.eu.vanta.com/mcp/v2",
        "http://mcp.eu.vanta.com",
        "https://mcp.eu.vanta.com:8443",
        "not a url",
    ] {
        assert!(!resource_covers(other, &server), "{other}");
    }
}

#[test]
fn metadata_is_looked_up_where_rfc_8414_and_openid_put_it() {
    let issuer = Url::parse("https://api.vanta.com/mcp").unwrap();
    assert_eq!(
        authorization_server_candidates(&issuer),
        [
            "https://api.vanta.com/.well-known/oauth-authorization-server/mcp",
            "https://api.vanta.com/.well-known/openid-configuration/mcp",
            "https://api.vanta.com/mcp/.well-known/openid-configuration",
        ]
    );
    let root = Url::parse("https://auth.example.com/").unwrap();
    assert_eq!(
        authorization_server_candidates(&root),
        [
            "https://auth.example.com/.well-known/oauth-authorization-server",
            "https://auth.example.com/.well-known/openid-configuration",
        ]
    );
    let server = Url::parse("https://mcp.example.com/v1/mcp").unwrap();
    assert_eq!(
        well_known(&server, "oauth-protected-resource"),
        [
            "https://mcp.example.com/.well-known/oauth-protected-resource/v1/mcp",
            "https://mcp.example.com/.well-known/oauth-protected-resource",
        ]
    );
}

#[test]
fn scopes_come_from_the_challenge_else_the_resource_plus_offline_access() {
    let resource = vec!["read".to_string(), "write".to_string()];
    let offline = vec!["read".to_string(), OFFLINE_ACCESS.to_string()];
    assert_eq!(scopes_for(Some("a b"), &resource, &[]), ["a", "b"]);
    assert_eq!(scopes_for(None, &resource, &[]), ["read", "write"]);
    assert_eq!(
        scopes_for(None, &resource, &offline),
        ["read", "write", OFFLINE_ACCESS]
    );
    assert_eq!(
        scopes_for(Some("offline_access"), &[], &offline),
        [OFFLINE_ACCESS]
    );
}

#[test]
fn metadata_naming_another_issuer_or_without_s256_is_refused() {
    let metadata = |issuer: &str, methods: Value| {
        json!({
            "issuer": issuer,
            "authorization_endpoint": "https://auth.example.com/authorize",
            "token_endpoint": "https://auth.example.com/token",
            "code_challenge_methods_supported": methods,
        })
        .as_object()
        .cloned()
        .unwrap()
    };
    let issuer = "https://auth.example.com";
    assert!(server_of(Environment::Server, issuer, &metadata(issuer, json!(["S256"]))).is_ok());
    assert!(server_of(Environment::Server, issuer, &metadata("https://auth.example.com/", json!([]))).is_ok());
    let other = server_of(
        Environment::Server,
        issuer,
        &metadata("https://evil.example.com", json!(["S256"])),
    )
    .unwrap_err();
    assert!(other.contains("another issuer"), "{other}");
    let plain = server_of(Environment::Server, issuer, &metadata(issuer, json!(["plain"])))
        .unwrap_err();
    assert!(plain.contains("S256"), "{plain}");
    let mut http = metadata(issuer, json!(["S256"]));
    http.insert("token_endpoint".into(), json!("http://auth.example.com/token"));
    assert!(server_of(Environment::Server, issuer, &http).is_err());
}

#[test]
fn token_errors_keep_or_drop_the_grant_by_their_code() {
    let kind = |status: u16, body: Value| {
        tokens_of(status, body.to_string().as_bytes())
            .unwrap_err()
            .kind
    };
    assert_eq!(kind(400, json!({ "error": "invalid_grant" })), TokenFailureKind::Grant);
    assert_eq!(kind(400, json!({ "error": "invalid_target" })), TokenFailureKind::Scope);
    assert_eq!(kind(401, json!({ "error": "invalid_client" })), TokenFailureKind::Config);
    assert_eq!(kind(503, json!({ "error": "temporarily_unavailable" })), TokenFailureKind::Failed);
    assert_eq!(kind(500, json!("oops")), TokenFailureKind::Failed);
    assert!(tokens_of(200, br#"{"token_type":"bearer"}"#).is_err());
    assert!(tokens_of(200, br#"{"access_token":"a","token_type":"mac"}"#).is_err());
    let tokens = tokens_of(
        200,
        br#"{"access_token":"a","refresh_token":"r","expires_in":"3600","token_type":"Bearer"}"#,
    )
    .unwrap();
    assert_eq!(tokens.expires_in, Some(3600));
    assert_eq!(tokens.refresh_token.as_deref(), Some("r"));
    assert!(!format!("{tokens:?}").contains("\"a\""));
}

#[test]
fn the_authorize_url_carries_pkce_the_state_and_the_resource() {
    let discovery = Discovery {
        resource: "https://mcp.eu.vanta.com".into(),
        server: AuthServer {
            issuer: "https://api.vanta.com/mcp".into(),
            authorization_endpoint: "https://api.vanta.com/oauth/authorize?tenant=eu".into(),
            token_endpoint: "https://api.vanta.com/oauth/token".into(),
            registration_endpoint: None,
            token_auth_methods: Vec::new(),
            scopes_supported: Vec::new(),
        },
        scopes: vec!["mcp-api.all:write".into()],
    };
    let (verifier, challenge) = pkce();
    assert_eq!(verifier.len(), 43);
    assert_eq!(challenge_of(&verifier), challenge);
    let url = Url::parse(
        &authorize_url(
            &discovery,
            "client-1",
            "https://flow-like.com/thirdparty/callback",
            "desktop_abc",
            &challenge,
        )
        .unwrap(),
    )
    .unwrap();
    let query: std::collections::HashMap<_, _> = url.query_pairs().into_owned().collect();
    assert_eq!(query["tenant"], "eu");
    assert_eq!(query["response_type"], "code");
    assert_eq!(query["client_id"], "client-1");
    assert_eq!(query["state"], "desktop_abc");
    assert_eq!(query["code_challenge"], challenge);
    assert_eq!(query["code_challenge_method"], "S256");
    assert_eq!(query["resource"], "https://mcp.eu.vanta.com");
    assert_eq!(query["scope"], "mcp-api.all:write");
}

#[derive(Default)]
struct Seen {
    requests: Mutex<Vec<(String, String, String)>>,
}

async fn read_request(stream: &mut TcpStream) -> Option<(String, Vec<u8>)> {
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 4096];
    let header_end = loop {
        if let Some(at) = buffer.windows(4).position(|window| window == b"\r\n\r\n") {
            break at + 4;
        }
        let read = stream.read(&mut chunk).await.ok()?;
        if read == 0 {
            return None;
        }
        buffer.extend_from_slice(&chunk[..read]);
    };
    let head = String::from_utf8_lossy(&buffer[..header_end]).to_string();
    let length = head
        .lines()
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("content-length")
                .then(|| value.trim().parse::<usize>().ok())
                .flatten()
        })
        .unwrap_or(0);
    while buffer.len() < header_end + length {
        let read = stream.read(&mut chunk).await.ok()?;
        if read == 0 {
            return None;
        }
        buffer.extend_from_slice(&chunk[..read]);
    }
    Some((head, buffer[header_end..header_end + length].to_vec()))
}

fn respond(status: &str, extra: &str, body: &Value) -> String {
    let text = body.to_string();
    format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n{text}",
        text.len()
    )
}

async fn serve(mut stream: TcpStream, base: String, seen: Arc<Seen>) {
    let Some((head, body)) = read_request(&mut stream).await else {
        return;
    };
    let mut first = head.lines().next().unwrap_or_default().split_whitespace();
    let method = first.next().unwrap_or_default().to_string();
    let path = first.next().unwrap_or_default().to_string();
    let authorization = head
        .lines()
        .find(|line| line.to_ascii_lowercase().starts_with("authorization:"))
        .map(|line| line.split_once(':').unwrap().1.trim().to_string())
        .unwrap_or_default();
    let body_text = String::from_utf8_lossy(&body).to_string();
    seen.requests
        .lock()
        .unwrap()
        .push((format!("{method} {path}"), body_text.clone(), authorization));
    let response = match (method.as_str(), path.as_str()) {
        ("POST", "/mcp") => respond(
            "401 Unauthorized",
            &format!(
                "WWW-Authenticate: Bearer error=\"invalid_token\", scope=\"tools:read\", resource_metadata=\"{base}/.well-known/oauth-protected-resource\"\r\n"
            ),
            &json!({ "error": "unauthorized" }),
        ),
        ("GET", "/.well-known/oauth-protected-resource") => respond(
            "200 OK",
            "",
            &json!({ "resource": base, "authorization_servers": [format!("{base}/auth")] }),
        ),
        ("GET", "/.well-known/oauth-authorization-server/auth") => respond(
            "200 OK",
            "",
            &json!({
                "issuer": format!("{base}/auth"),
                "authorization_endpoint": format!("{base}/auth/authorize"),
                "token_endpoint": format!("{base}/auth/token"),
                "registration_endpoint": format!("{base}/auth/register"),
                "token_endpoint_auth_methods_supported": ["none"],
                "code_challenge_methods_supported": ["S256"],
                "scopes_supported": ["tools:read", "offline_access"],
            }),
        ),
        ("POST", "/auth/register") => {
            let request: Value = serde_json::from_str(&body_text).unwrap_or(Value::Null);
            respond(
                "201 Created",
                "",
                &json!({
                    "client_id": "client-1",
                    "redirect_uris": request["redirect_uris"],
                    "token_endpoint_auth_method": request["token_endpoint_auth_method"],
                }),
            )
        }
        ("POST", "/auth/token") if body_text.contains("grant_type=refresh_token") => respond(
            "400 Bad Request",
            "",
            &json!({ "error": "invalid_grant", "error_description": "spent" }),
        ),
        ("POST", "/auth/token") => respond(
            "200 OK",
            "",
            &json!({
                "access_token": "access-1",
                "refresh_token": "refresh-1",
                "expires_in": 3600,
                "token_type": "Bearer",
            }),
        ),
        _ => respond("404 Not Found", "", &json!({})),
    };
    let _ = stream.write_all(response.as_bytes()).await;
}

async fn fake_server() -> (String, Arc<Seen>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let seen = Arc::new(Seen::default());
    let (shared, root) = (seen.clone(), base.clone());
    flow_like_types::tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            flow_like_types::tokio::spawn(serve(stream, root.clone(), shared.clone()));
        }
    });
    (base, seen)
}

#[tokio::test]
async fn a_desktop_discovers_registers_and_trades_a_code_for_tokens() {
    let (base, seen) = fake_server().await;
    let redirect = "https://flow-like.com/thirdparty/callback";
    let prepared = prepare(Environment::Local, &format!("{base}/mcp"), redirect, None, None)
        .await
        .unwrap();
    assert!(prepared.registered);
    assert_eq!(prepared.client.client_id, "client-1");
    assert_eq!(prepared.client.auth, ClientAuth::None);
    assert_eq!(prepared.discovery.resource, base);
    assert_eq!(prepared.discovery.scopes, ["tools:read", OFFLINE_ACCESS]);
    assert_eq!(prepared.discovery.server.issuer, format!("{base}/auth"));

    let known = KnownClient {
        issuer: prepared.discovery.server.issuer.clone(),
        client_id: "client-1".into(),
        redirect_uris: vec![redirect.into()],
    };
    let again = prepare(
        Environment::Local,
        &format!("{base}/mcp"),
        redirect,
        None,
        Some(&known),
    )
    .await
    .unwrap();
    assert!(!again.registered);
    let registrations = seen
        .requests
        .lock()
        .unwrap()
        .iter()
        .filter(|(line, _, _)| line == "POST /auth/register")
        .count();
    assert_eq!(registrations, 1);

    let (verifier, _) = pkce();
    let tokens = request_tokens(
        Environment::Local,
        &prepared.discovery.server.token_endpoint,
        &prepared.client,
        Some(&prepared.discovery.resource),
        Grant::Code {
            code: "code-1",
            verifier: &verifier,
            redirect_uri: redirect,
        },
    )
    .await
    .unwrap();
    assert_eq!(tokens.access_token, "access-1");
    assert_eq!(tokens.refresh_token.as_deref(), Some("refresh-1"));
    let exchange = seen
        .requests
        .lock()
        .unwrap()
        .iter()
        .find(|(line, body, _)| line == "POST /auth/token" && body.contains("code-1"))
        .cloned()
        .unwrap();
    let form: std::collections::HashMap<String, String> =
        Url::parse(&format!("http://x/?{}", exchange.1))
            .unwrap()
            .query_pairs()
            .into_owned()
            .collect();
    assert_eq!(form["grant_type"], "authorization_code");
    assert_eq!(form["code_verifier"], verifier);
    assert_eq!(form["client_id"], "client-1");
    assert_eq!(form["resource"], base);
    assert_eq!(form["redirect_uri"], redirect);

    let spent = request_tokens(
        Environment::Local,
        &prepared.discovery.server.token_endpoint,
        &prepared.client,
        Some(&prepared.discovery.resource),
        Grant::Refresh {
            refresh_token: "refresh-1",
            scope: None,
        },
    )
    .await
    .unwrap_err();
    assert_eq!(spent.kind, TokenFailureKind::Grant);
}

#[tokio::test]
async fn a_confidential_client_proves_itself_with_basic_auth() {
    let (base, seen) = fake_server().await;
    let client = OAuthClient {
        client_id: "id:1".into(),
        client_secret: Some("s&cret".into()),
        auth: ClientAuth::ClientSecretBasic,
        redirect_uris: Vec::new(),
    };
    request_tokens(
        Environment::Local,
        &format!("{base}/auth/token"),
        &client,
        None,
        Grant::Code {
            code: "code-2",
            verifier: "v",
            redirect_uri: "https://flow-like.com/thirdparty/callback",
        },
    )
    .await
    .unwrap();
    let (_, body, authorization) = seen.requests.lock().unwrap().last().cloned().unwrap();
    assert_eq!(
        authorization,
        format!("Basic {}", STANDARD.encode("id%3A1:s%26cret"))
    );
    assert!(!body.contains("client_secret"));
    assert!(!format!("{client:?}").contains("s&cret"));
}

#[tokio::test]
async fn a_server_refuses_plain_http_and_private_hosts_before_sending() {
    let failure = request_tokens(
        Environment::Server,
        "http://127.0.0.1:9/token",
        &OAuthClient {
            client_id: "c".into(),
            client_secret: None,
            auth: ClientAuth::None,
            redirect_uris: Vec::new(),
        },
        None,
        Grant::Refresh {
            refresh_token: "r",
            scope: None,
        },
    )
    .await
    .unwrap_err();
    assert_eq!(failure.kind, TokenFailureKind::NotSent);
    let private = discover(Environment::Server, "https://127.0.0.1/mcp")
        .await
        .unwrap_err();
    assert!(private.contains("public"), "{private}");
    assert!(discover(Environment::Local, "http://example.com/mcp").await.is_err());
}

#[tokio::test]
async fn the_job_runs_only_on_a_server() {
    let env = FakeEnv::new().await;
    let refused = mcp_oauth_job(
        &env,
        McpOauthCall::Prepare {
            url: "https://mcp.example.com/mcp".into(),
            redirect_uri: "https://flow-like.com/thirdparty/callback".into(),
            client_id: None,
            known: None,
        },
    )
    .await
    .unwrap_err();
    assert_eq!(refused.code, code::NOT_SUPPORTED);

    *env.environment.lock().unwrap() = Environment::Server;
    let mixed = mcp_oauth_job(
        &env,
        McpOauthCall::Token {
            token_endpoint: "https://auth.example.com/token".into(),
            client_id: "c".into(),
            auth: ClientAuth::None,
            resource: None,
            redirect_uri: None,
            scope: None,
        },
    )
    .await
    .unwrap_err();
    assert_eq!(mixed.code, code::INVALID_ARGS);
}
