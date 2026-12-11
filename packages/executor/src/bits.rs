//! The Bits of a run's hub, read through the run's callback with its executor
//! JWT.
//!
//! A hub may keep its catalog private (`unauthorized_read` off), and a run
//! behind a per-run gateway reaches nothing but its own callback routes, so the
//! anonymous catalog routes a desktop reads are out of reach here. Registered on
//! the run's HTTP client, this catalog answers for the hub at the callback
//! address and under the domain the hub names; other hubs stay on HTTP.

use crate::resolve::{fetch_bounded_with, fetch_optional_with, post_json_bounded_with};
use flow_like::bit::Bit;
use flow_like::hub::{BitSearchQuery, Hub, LocalBitCatalog};
use flow_like_types::{anyhow, async_trait, Result};
use std::collections::HashMap;
use tokio::sync::{Mutex, OnceCell};

/// Bits are small; a search answers one page of the catalog.
const MAX_CATALOG_BYTES: u64 = 16 * 1024 * 1024;

pub(crate) struct RunBitCatalog {
    routes: String,
    jwt: String,
    hub: OnceCell<Option<Hub>>,
    bits: Mutex<HashMap<String, Option<Bit>>>,
}

impl RunBitCatalog {
    pub(crate) fn new(callback_url: &str, app_id: &str, jwt: &str) -> Self {
        Self {
            routes: format!(
                "{}/api/v1/execution/apps/{app_id}",
                callback_url.trim_end_matches('/')
            ),
            jwt: jwt.to_string(),
            hub: OnceCell::new(),
            bits: Mutex::new(HashMap::new()),
        }
    }

    fn bit_url(&self, bit_id: &str) -> Result<String> {
        let mut url = reqwest::Url::parse(&format!("{}/bits", self.routes))?;
        url.path_segments_mut()
            .map_err(|_| anyhow!("The run's callback URL cannot carry a Bit path"))?
            .push(bit_id);
        Ok(url.into())
    }

    async fn describe_hub(&self) -> Option<Hub> {
        let described = async {
            let body = fetch_bounded_with(
                &format!("{}/hub", self.routes),
                Some(&self.jwt),
                MAX_CATALOG_BYTES,
            )
            .await?;
            Ok::<Hub, flow_like_types::Error>(serde_json::from_slice(&body)?)
        };
        match described.await {
            Ok(hub) => Some(hub),
            Err(error) => {
                tracing::warn!(
                    error = %error,
                    "The run's hub did not describe itself; its Bits are read over its public catalog"
                );
                None
            }
        }
    }
}

#[async_trait]
impl LocalBitCatalog for RunBitCatalog {
    /// Asked once per run: a hub that cannot answer leaves the run on the
    /// public catalog instead of asking again for every Bit.
    async fn hub(&self) -> Result<Hub> {
        self.hub
            .get_or_init(|| self.describe_hub())
            .await
            .clone()
            .ok_or_else(|| anyhow!("The run's hub did not describe itself"))
    }

    async fn get_bit(&self, bit_id: &str) -> Result<Option<Bit>> {
        if let Some(found) = self.bits.lock().await.get(bit_id) {
            return Ok(found.clone());
        }
        let body = fetch_optional_with(&self.bit_url(bit_id)?, &self.jwt, MAX_CATALOG_BYTES)
            .await
            .map_err(|error| anyhow!("Reading Bit {bit_id} from the run's hub failed: {error}"))?;
        let found = body
            .map(|body| serde_json::from_slice::<Bit>(&body))
            .transpose()
            .map_err(|error| anyhow!("The run's hub sent an unreadable Bit {bit_id}: {error}"))?;
        self.bits
            .lock()
            .await
            .insert(bit_id.to_string(), found.clone());
        Ok(found)
    }

    async fn search_bits(&self, query: &BitSearchQuery) -> Result<Vec<Bit>> {
        let body = post_json_bounded_with(
            &format!("{}/bits", self.routes),
            &self.jwt,
            query,
            MAX_CATALOG_BYTES,
        )
        .await
        .map_err(|error| anyhow!("Searching the run's hub for Bits failed: {error}"))?;
        serde_json::from_slice(&body)
            .map_err(|error| anyhow!("The run's hub answered a Bit search unreadably: {error}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        extract::Path,
        http::{HeaderMap, StatusCode},
        routing::{get, post},
        Json, Router,
    };
    use flow_like::bit::BitTypes;
    use flow_like::profile::Profile;
    use flow_like::utils::http::{HTTPClient, LocalHub};
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };

    const DOMAIN: &str = "api.flow-like.home.arpa";

    fn authorized(headers: &HeaderMap) -> bool {
        headers
            .get("authorization")
            .and_then(|value| value.to_str().ok())
            == Some("Bearer run-jwt")
    }

    async fn hub_routes(
        describes_itself: bool,
    ) -> (String, Arc<AtomicUsize>, tokio::task::JoinHandle<()>) {
        let reads = Arc::new(AtomicUsize::new(0));
        let bit_reads = reads.clone();
        let app = Router::new()
            .route(
                "/api/v1/execution/apps/app-1/hub",
                get(move |headers: HeaderMap| async move {
                    if !describes_itself || !authorized(&headers) {
                        return Err(StatusCode::NOT_FOUND);
                    }
                    let mut hub: serde_json::Value =
                        serde_json::from_str(include_str!("../../../flow-like.config.json"))
                            .unwrap();
                    hub["domain"] = DOMAIN.into();
                    hub["hubs"] = serde_json::json!([]);
                    Ok(Json(hub))
                }),
            )
            .route(
                "/api/v1/execution/apps/app-1/bits/{bit_id}",
                get(move |headers: HeaderMap, Path(bit_id): Path<String>| {
                    let reads = bit_reads.clone();
                    async move {
                        reads.fetch_add(1, Ordering::SeqCst);
                        if !authorized(&headers) {
                            return Err(StatusCode::UNAUTHORIZED);
                        }
                        if bit_id != "router" {
                            return Err(StatusCode::NOT_FOUND);
                        }
                        Ok(Json(Bit {
                            id: bit_id,
                            hub: DOMAIN.to_string(),
                            bit_type: BitTypes::Llm,
                            ..Bit::default()
                        }))
                    }
                }),
            )
            .route(
                "/api/v1/execution/apps/app-1/bits",
                post(|headers: HeaderMap| async move {
                    if !authorized(&headers) {
                        return Err(StatusCode::UNAUTHORIZED);
                    }
                    Ok(Json(vec![Bit {
                        id: "router".to_string(),
                        ..Bit::default()
                    }]))
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        (format!("http://{address}"), reads, server)
    }

    fn run_client(callback: &str) -> Arc<HTTPClient> {
        let catalog = Arc::new(RunBitCatalog::new(callback, "app-1", "run-jwt"));
        let local = LocalHub::new(callback, catalog).unwrap();
        Arc::new(HTTPClient::new_without_refetch().serving(local))
    }

    #[tokio::test]
    async fn a_run_reads_its_hubs_bits_through_the_callback_however_the_profile_names_the_hub() {
        let (callback, reads, server) = hub_routes(true).await;
        let http_client = run_client(&callback);
        let profile = Profile {
            hub: callback.clone(),
            bits: vec![format!("{DOMAIN}:router"), "router".to_string()],
            ..Profile::default()
        };

        for reference in [format!("{DOMAIN}:router"), "router".to_string()] {
            let bit = profile
                .find_bit(&reference, http_client.clone())
                .await
                .unwrap();
            assert_eq!(bit.id, "router", "{reference}");
        }
        assert_eq!(reads.load(Ordering::SeqCst), 1, "a run asks for a Bit once");
        assert!(profile
            .find_bit(&format!("{DOMAIN}:deleted"), http_client.clone())
            .await
            .is_err());

        let hub = Hub::new(DOMAIN, http_client).await.unwrap();
        assert_eq!(hub.domain, DOMAIN);
        let found = hub
            .search_bit(&BitSearchQuery::builder().build())
            .await
            .unwrap();
        assert_eq!(found.len(), 1);
        server.abort();
    }

    #[tokio::test]
    async fn a_hub_that_cannot_describe_itself_leaves_the_run_on_its_public_catalog() {
        let (callback, reads, server) = hub_routes(false).await;
        let http_client = run_client(&callback);

        assert!(http_client.local_catalog(&callback).await.is_none());
        assert!(http_client.local_catalog(DOMAIN).await.is_none());
        assert_eq!(reads.load(Ordering::SeqCst), 0);
        server.abort();
    }
}
