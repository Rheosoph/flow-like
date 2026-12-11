//! Sends each table's appends to one API instance, so that a table has one committer
//! and its versions are not contended by several. The owner of a table is chosen by
//! rendezvous hashing over the instances a headless Service resolves to; instances
//! that see different peer lists for a moment only add contention, never wrong
//! results, since every commit is keyed by its append id.

use std::{
    net::{IpAddr, SocketAddr},
    sync::OnceLock,
    time::{Duration, Instant},
};

use axum::{
    http::{HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use flow_like_types::tokio::sync::Mutex;
use serde::Serialize;

/// `host:port` of the headless Service listing every ready API instance.
pub const PEERS_ENV: &str = "FLOW_LIKE_TABLE_COMMIT_PEERS";
/// This instance's own address among them.
pub const POD_IP_ENV: &str = "POD_IP";
/// Path a non-owner forwards to. Instances without routing do not serve it, so a
/// forward never reaches one that would commit without the append id.
pub const OWNED_COMMIT_PATH: &str = "/api/v1/execution/tables/commit/owned";
const PEER_REFRESH: Duration = Duration::from_secs(2);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(2);
/// Longer than an owner holds a commit: 10 s to join a batch, then Lance's 30 s of
/// commit retries.
const FORWARD_TIMEOUT: Duration = Duration::from_secs(60);

pub struct TableRouter {
    peers_address: String,
    own_ip: IpAddr,
    client: reqwest::Client,
    peers: Mutex<Option<(Instant, Vec<SocketAddr>)>>,
}

/// The router of this instance, where peers and its own address are configured.
pub fn configured() -> Option<&'static TableRouter> {
    static ROUTER: OnceLock<Option<TableRouter>> = OnceLock::new();
    ROUTER
        .get_or_init(|| {
            let peers_address = std::env::var(PEERS_ENV)
                .ok()
                .filter(|address| !address.trim().is_empty())?;
            let own_ip = std::env::var(POD_IP_ENV).ok()?.trim().parse().ok()?;
            TableRouter::new(peers_address, own_ip)
                .inspect_err(|error| tracing::warn!(%error, "table commit routing is off"))
                .ok()
        })
        .as_ref()
}

impl TableRouter {
    pub fn new(peers_address: String, own_ip: IpAddr) -> Result<Self, reqwest::Error> {
        Ok(Self {
            peers_address,
            own_ip,
            client: reqwest::Client::builder()
                .connect_timeout(CONNECT_TIMEOUT)
                .timeout(FORWARD_TIMEOUT)
                .build()?,
            peers: Mutex::new(None),
        })
    }

    /// The peer that owns `table_key`, or `None` when this instance does or no peer
    /// is known.
    pub async fn owner(&self, table_key: &str) -> Option<SocketAddr> {
        let peers = self.peers().await;
        rendezvous_owner(table_key, &peers).filter(|owner| owner.ip() != self.own_ip)
    }

    async fn peers(&self) -> Vec<SocketAddr> {
        let mut cached = self.peers.lock().await;
        if let Some((resolved, peers)) = cached.as_ref()
            && resolved.elapsed() < PEER_REFRESH
        {
            return peers.clone();
        }
        match flow_like_types::tokio::net::lookup_host(self.peers_address.as_str()).await {
            Ok(addresses) => {
                let mut peers: Vec<SocketAddr> = addresses.collect();
                peers.sort();
                peers.dedup();
                *cached = Some((Instant::now(), peers.clone()));
                peers
            }
            Err(error) => {
                tracing::warn!(peers = %self.peers_address, %error, "table commit: resolving the API peers failed");
                *cached = None;
                Vec::new()
            }
        }
    }

    /// Sends a commit request to `owner` and returns its answer. An error means the
    /// owner gave no answer, or does not serve owned commits; the caller then commits
    /// here, which the append id keeps from adding rows twice.
    pub async fn forward(
        &self,
        owner: SocketAddr,
        authorization: &HeaderValue,
        request: &impl Serialize,
    ) -> Result<Response, String> {
        let response = self
            .client
            .post(format!("http://{owner}{OWNED_COMMIT_PATH}"))
            .header(header::AUTHORIZATION, authorization)
            .json(request)
            .send()
            .await
            .map_err(|error| format!("forwarding to {owner} failed: {error}"))?;
        let status = response.status();
        if status == StatusCode::NOT_FOUND
            && !response
                .headers()
                .get(header::CONTENT_TYPE)
                .is_some_and(|value| value.as_bytes().starts_with(b"application/json"))
        {
            return Err(format!("{owner} does not serve owned table commits"));
        }
        let content_type = response.headers().get(header::CONTENT_TYPE).cloned();
        let body = response
            .bytes()
            .await
            .map_err(|error| format!("reading the answer of {owner} failed: {error}"))?;
        let mut relayed = (status, body).into_response();
        if let Some(content_type) = content_type {
            relayed
                .headers_mut()
                .insert(header::CONTENT_TYPE, content_type);
        }
        Ok(relayed)
    }
}

/// The key a table is routed by: the database it lives in and its name.
pub fn table_key(app_id: &str, user_sub: Option<&str>, table: &str) -> String {
    format!("{app_id}\u{0}{}\u{0}{table}", user_sub.unwrap_or_default())
}

/// The peer with the highest score for `key`. Adding or removing a peer moves only
/// the tables that peer gains or held.
pub fn rendezvous_owner(key: &str, peers: &[SocketAddr]) -> Option<SocketAddr> {
    peers.iter().copied().max_by_key(|peer| score(key, peer))
}

fn score(key: &str, peer: &SocketAddr) -> (u64, SocketAddr) {
    let mut hasher = blake3::Hasher::new();
    hasher.update(key.as_bytes());
    hasher.update(&[0]);
    hasher.update(peer.ip().to_string().as_bytes());
    let digest = hasher.finalize();
    let mut first = [0u8; 8];
    first.copy_from_slice(&digest.as_bytes()[..8]);
    (u64::from_be_bytes(first), *peer)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Json, Router, routing::post};
    use std::collections::HashMap;

    fn peers(count: u8) -> Vec<SocketAddr> {
        (1..=count)
            .map(|n| SocketAddr::from(([10, 42, 0, n], 8080)))
            .collect()
    }

    #[test]
    fn every_instance_picks_the_same_owner() {
        let all = peers(4);
        let mut reversed = all.clone();
        reversed.reverse();
        for table in ["orders", "events", "users"] {
            let key = table_key("app", None, table);
            assert_eq!(
                rendezvous_owner(&key, &all),
                rendezvous_owner(&key, &reversed)
            );
        }
        assert_eq!(rendezvous_owner("t", &[]), None);
    }

    #[test]
    fn losing_a_peer_moves_only_its_tables() {
        let all = peers(4);
        let gone = all[1];
        let rest: Vec<_> = all.iter().copied().filter(|peer| *peer != gone).collect();
        let mut moved = 0;
        for n in 0..400 {
            let key = table_key("app", None, &format!("t{n}"));
            let before = rendezvous_owner(&key, &all).unwrap();
            let after = rendezvous_owner(&key, &rest).unwrap();
            if before == gone {
                moved += 1;
            } else {
                assert_eq!(before, after);
            }
        }
        assert!((60..=140).contains(&moved), "{moved} of 400 tables moved");
    }

    #[test]
    fn tables_spread_over_the_peers() {
        let all = peers(3);
        let mut owned: HashMap<SocketAddr, usize> = HashMap::new();
        for n in 0..300 {
            let key = table_key("app", Some("user"), &format!("t{n}"));
            *owned
                .entry(rendezvous_owner(&key, &all).unwrap())
                .or_default() += 1;
        }
        assert_eq!(owned.len(), 3);
        assert!(owned.values().all(|count| (60..=140).contains(count)));
    }

    #[test]
    fn the_user_database_is_part_of_the_key() {
        assert_ne!(
            table_key("app", None, "t"),
            table_key("app", Some("user"), "t")
        );
    }

    async fn serve(router: Router) -> SocketAddr {
        let listener = flow_like_types::tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .unwrap();
        let address = listener.local_addr().unwrap();
        flow_like_types::tokio::spawn(async move { axum::serve(listener, router).await });
        address
    }

    fn router() -> TableRouter {
        TableRouter::new("localhost:1".into(), "10.0.0.1".parse().unwrap()).unwrap()
    }

    #[flow_like_types::tokio::test]
    async fn the_owners_answer_is_relayed() {
        let owner = serve(Router::new().route(
            OWNED_COMMIT_PATH,
            post(|Json(body): Json<serde_json::Value>| async move {
                Json(serde_json::json!({"version": 7, "already_committed": false, "echo": body}))
            }),
        ))
        .await;
        let response = router()
            .forward(
                owner,
                &HeaderValue::from_static("Bearer token"),
                &serde_json::json!({"table": "t"}),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = axum::body::to_bytes(response.into_body(), 1024)
            .await
            .unwrap();
        let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(body["version"], 7);
        assert_eq!(body["echo"]["table"], "t");
    }

    #[flow_like_types::tokio::test]
    async fn an_owner_without_routing_or_no_owner_at_all_is_an_error() {
        let old = serve(Router::new()).await;
        let token = HeaderValue::from_static("Bearer token");
        let body = serde_json::json!({});
        assert!(router().forward(old, &token, &body).await.is_err());
        let closed = {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            listener.local_addr().unwrap()
        };
        assert!(router().forward(closed, &token, &body).await.is_err());
    }

    #[flow_like_types::tokio::test]
    async fn refusals_of_the_owner_are_relayed() {
        let owner = serve(Router::new().route(
            OWNED_COMMIT_PATH,
            post(|| async {
                (
                    StatusCode::NOT_FOUND,
                    Json(serde_json::json!({"error": "table not found"})),
                )
            }),
        ))
        .await;
        let response = router()
            .forward(
                owner,
                &HeaderValue::from_static("Bearer token"),
                &serde_json::json!({}),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
    }
}
