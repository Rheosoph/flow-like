use std::sync::Arc;

use bytes::Bytes;
use flow_like_types_contracts::authorization::{
    AuthorizationError, AuthorizationRequest, RequestAuthorizer, ResourceAudience,
};
use http::{HeaderMap, HeaderValue};
use rig::{
    http_client::{
        self, HttpClientExt, LazyBody, MultipartForm, Request, Response, StreamingResponse,
    },
    wasm_compat::WasmCompatSend,
};

use crate::egress::ProviderEgress;
use crate::{provider::ModelProvider, request_params::RequestParams};

mod hosted_stream;
mod retry;
#[cfg(test)]
mod retry_tests;

pub use hosted_stream::{HOSTED_ABANDON_ROUTE, HOSTED_OPERATION_HEADER};

#[derive(Clone)]
pub struct ScopedRequestAuthorizer {
    provider: Arc<dyn RequestAuthorizer>,
    audience: ResourceAudience,
    base_url: reqwest::Url,
}

fn unambiguous_http_path(path: &str) -> bool {
    let lowercase = path.to_ascii_lowercase();
    !path.contains('\\')
        && !["%2f", "%5c", "%25"]
            .iter()
            .any(|escape| lowercase.contains(escape))
}

impl ScopedRequestAuthorizer {
    pub fn new(
        provider: Arc<dyn RequestAuthorizer>,
        audience: ResourceAudience,
        base_url: &str,
    ) -> Result<Self, AuthorizationError> {
        let base_url =
            reqwest::Url::parse(base_url).map_err(|_| AuthorizationError::InvalidRequest)?;
        let loopback = matches!(
            base_url.host_str(),
            Some("localhost" | "127.0.0.1" | "[::1]")
        );
        if !(base_url.scheme() == "https" || base_url.scheme() == "http" && loopback)
            || base_url.host_str().is_none()
            || !base_url.username().is_empty()
            || base_url.password().is_some()
            || base_url.query().is_some()
            || base_url.fragment().is_some()
            || !unambiguous_http_path(base_url.path())
        {
            return Err(AuthorizationError::InvalidRequest);
        }
        Ok(Self {
            provider,
            audience,
            base_url,
        })
    }

    pub async fn authorize(
        &self,
        method: &str,
        url: &str,
        headers: &mut HeaderMap,
    ) -> Result<(), AuthorizationError> {
        let target = reqwest::Url::parse(url).map_err(|_| AuthorizationError::InvalidRequest)?;
        let base_path = self.base_url.path().trim_end_matches('/');
        if target.origin() != self.base_url.origin()
            || !target.username().is_empty()
            || target.password().is_some()
            || target.fragment().is_some()
            || !unambiguous_http_path(target.path())
            || !(target.path() == base_path || target.path().starts_with(&format!("{base_path}/")))
        {
            return Err(AuthorizationError::InvalidRequest);
        }

        // Remove startup credentials before awaiting the provider. A denied lease
        // never dispatches a request using an earlier identity.
        headers.remove(http::header::AUTHORIZATION);
        headers.remove("dpop");
        let authorization = self
            .provider
            .authorize(AuthorizationRequest {
                audience: self.audience,
                method,
                url,
            })
            .await?;
        authorization.validate()?;
        let mut value = HeaderValue::from_str(authorization.authorization())
            .map_err(|_| AuthorizationError::InvalidResponse)?;
        value.set_sensitive(true);
        headers.insert(http::header::AUTHORIZATION, value);
        if let Some(proof) = authorization.dpop() {
            let mut value =
                HeaderValue::from_str(proof).map_err(|_| AuthorizationError::InvalidResponse)?;
            value.set_sensitive(true);
            headers.insert("dpop", value);
        }
        Ok(())
    }
}

/// Rig retains this adapter inside completion models and tool-loop agents.
/// Every new HTTP request resolves the current lease, including streamed calls.
#[derive(Clone)]
pub struct AuthorizedHttpClient<H = rig::http_client::ReqwestClient> {
    inner: H,
    authorizer: Option<ScopedRequestAuthorizer>,
    egress: ProviderEgress,
    request_params: RequestParams,
    /// Streams come from the Flow-Like API's hosted model relay; see [`Self::hosted_relay`].
    hosted_relay: bool,
}

impl<H> std::fmt::Debug for AuthorizedHttpClient<H> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("AuthorizedHttpClient")
            .field("has_authorizer", &self.authorizer.is_some())
            .field("egress", &self.egress)
            .field("hosted_relay", &self.hosted_relay)
            .finish_non_exhaustive()
    }
}

impl Default for AuthorizedHttpClient {
    fn default() -> Self {
        Self {
            inner: rig::http_client::ReqwestClient::default(),
            authorizer: None,
            egress: ProviderEgress::Open,
            request_params: RequestParams::default(),
            hosted_relay: false,
        }
    }
}

impl AuthorizedHttpClient {
    pub fn new(
        provider: Arc<dyn RequestAuthorizer>,
        audience: ResourceAudience,
        base_url: &str,
    ) -> anyhow::Result<Self> {
        Ok(Self {
            inner: rig::http_client::ReqwestClient::builder()
                .redirect(reqwest_rig::redirect::Policy::none())
                .retry(reqwest_rig::retry::never())
                .build()?,
            authorizer: Some(ScopedRequestAuthorizer::new(provider, audience, base_url)?),
            egress: ProviderEgress::Open,
            request_params: RequestParams::default(),
            hosted_relay: false,
        })
    }

    /// A client for a Bit's own endpoint. `Open` is Rig's default client; the guarded modes
    /// check the scheme and IP-literal host of every request and resolve names through the
    /// policy.
    pub fn for_egress(egress: ProviderEgress) -> anyhow::Result<Self> {
        if egress == ProviderEgress::Open {
            return Ok(Self::default());
        }
        Ok(Self {
            inner: egress
                .guard_rig(rig::http_client::ReqwestClient::builder())
                .build()?,
            authorizer: None,
            egress,
            request_params: RequestParams::default(),
            hosted_relay: false,
        })
    }

    /// Applies a Bit's native request parameters after the SDK has serialized its body.
    pub fn for_provider(provider: &ModelProvider, egress: ProviderEgress) -> anyhow::Result<Self> {
        let mut client = Self::for_egress(egress)?;
        client.request_params = RequestParams::from_provider(provider)?;
        Ok(client)
    }
}

impl<H> AuthorizedHttpClient<H> {
    /// For a hosted Bit through the Flow-Like API: a stream ends with the API's in-band error,
    /// and a reply the caller stops reading before its end is abandoned at the API.
    pub fn hosted_relay(mut self) -> Self {
        self.hosted_relay = true;
        self
    }

    /// Asks for the media the current [`crate::media_capture::MediaCapture`] wants, then applies
    /// the Bit's native request parameters, which win over generated fields.
    fn configure_body(&self, request: &mut Request<Bytes>) -> http_client::Result<()> {
        let media = crate::media_capture::current().filter(|media| media.asks());
        if (self.request_params.is_empty() && media.is_none())
            || request.method() != http::Method::POST
        {
            return Ok(());
        }
        let mut body = match serde_json::from_slice::<serde_json::Value>(request.body()) {
            Ok(body) if body.is_object() => body,
            _ if self.request_params.is_empty() => return Ok(()),
            Ok(_) => {
                return Err(http_client::Error::Instance(Box::new(
                    std::io::Error::other(
                        "Custom request parameters require a JSON object request body",
                    ),
                )));
            }
            Err(error) => return Err(http_client::Error::Instance(Box::new(error))),
        };
        let asked = media.is_some_and(|media| media.ask_in(&mut body));
        if !asked && self.request_params.is_empty() {
            return Ok(());
        }
        self.request_params.apply(&mut body);
        *request.body_mut() = Bytes::from(
            serde_json::to_vec(&body)
                .map_err(|error| http_client::Error::Instance(Box::new(error)))?,
        );
        request.headers_mut().remove(http::header::CONTENT_LENGTH);
        Ok(())
    }

    fn admit<T>(&self, request: &Request<T>) -> http_client::Result<()> {
        self.egress
            .check_uri(request.uri())
            .map_err(|error| http_client::Error::Instance(Box::new(error)))
    }

    async fn authorize<T>(&self, request: &mut Request<T>) -> http_client::Result<()> {
        if let Some(authorizer) = &self.authorizer {
            let method = request.method().as_str().to_owned();
            let url = request.uri().to_string();
            authorizer
                .authorize(&method, &url, request.headers_mut())
                .await
                .map_err(|error| http_client::Error::Instance(Box::new(error)))?;
        }
        Ok(())
    }
}

impl<H: HttpClientExt + Clone + 'static> HttpClientExt for AuthorizedHttpClient<H> {
    fn send<T, U>(
        &self,
        request: Request<T>,
    ) -> impl Future<Output = http_client::Result<Response<LazyBody<U>>>> + WasmCompatSend + 'static
    where
        T: Into<Bytes> + WasmCompatSend,
        U: From<Bytes> + WasmCompatSend + 'static,
    {
        let client = self.clone();
        let mut request = request.map(|body| -> Bytes { body.into() });
        async move {
            client.admit(&request)?;
            client.configure_body(&mut request)?;
            let meter = crate::cost_meter::current();
            let media = crate::media_capture::current();
            let response = retry::send(&request, || {
                let mut attempt = request.clone();
                let client = &client;
                async move {
                    client.authorize(&mut attempt).await?;
                    client.inner.send::<Bytes, Bytes>(attempt).await
                }
            })
            .await?;
            let (parts, body) = response.into_parts();
            let body: LazyBody<U> = Box::pin(async move {
                let body = body.await?;
                if let Some(meter) = &meter {
                    crate::cost_meter::record_body(meter, &body);
                }
                if let Some(media) = &media {
                    crate::media_capture::record_body(media, &body);
                }
                Ok(U::from(body))
            });
            Ok(Response::from_parts(parts, body))
        }
    }

    fn send_multipart<U>(
        &self,
        mut request: Request<MultipartForm>,
    ) -> impl Future<Output = http_client::Result<Response<LazyBody<U>>>> + WasmCompatSend + 'static
    where
        U: From<Bytes> + WasmCompatSend + 'static,
    {
        let client = self.clone();
        async move {
            client.admit(&request)?;
            client.authorize(&mut request).await?;
            client.inner.send_multipart(request).await
        }
    }

    fn send_streaming<T>(
        &self,
        request: Request<T>,
    ) -> impl Future<Output = http_client::Result<StreamingResponse>> + WasmCompatSend
    where
        T: Into<Bytes> + WasmCompatSend,
    {
        let client = self.clone();
        let mut request = request.map(|body| -> Bytes { body.into() });
        async move {
            client.admit(&request)?;
            client.configure_body(&mut request)?;
            let meter = crate::cost_meter::current();
            let media = crate::media_capture::current();
            let response = retry::send(&request, || {
                let mut attempt = request.clone();
                let client = &client;
                async move {
                    client.authorize(&mut attempt).await?;
                    client.inner.send_streaming(attempt).await
                }
            })
            .await?;
            let response = match meter {
                Some(meter) => response.map(|body| crate::cost_meter::record_stream(meter, body)),
                None => response,
            };
            let response = match media {
                Some(media) => {
                    response.map(|body| crate::media_capture::record_stream(media, body))
                }
                None => response,
            };
            if !client.hosted_relay || !response.status().is_success() {
                return Ok(response);
            }
            let abandon = hosted_stream::abandon_call(&client, &request, response.headers());
            Ok(response.map(|body| hosted_stream::guard(body, abandon)))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flow_like_types_contracts::authorization::RequestAuthorization;
    use rig::completion::Prompt;
    use std::{
        sync::{
            Mutex,
            atomic::{AtomicUsize, Ordering},
        },
        time::{Duration, SystemTime},
    };

    #[test]
    fn request_overrides_update_body_length_without_touching_headers_or_gets() {
        let client = AuthorizedHttpClient {
            request_params: RequestParams::new(
                serde_json::json!({"future_option": [false, null, 7]}),
            )
            .unwrap(),
            ..Default::default()
        };
        let mut request = Request::post("https://models.test/v1/messages")
            .header(http::header::CONTENT_LENGTH, "2")
            .header(http::header::AUTHORIZATION, "Bearer private-key")
            .body(Bytes::from_static(b"{}"))
            .unwrap();
        client.configure_body(&mut request).unwrap();
        assert!(
            request
                .headers()
                .get(http::header::CONTENT_LENGTH)
                .is_none()
        );
        assert_eq!(
            request.headers()[http::header::AUTHORIZATION],
            "Bearer private-key"
        );
        let body: serde_json::Value = serde_json::from_slice(request.body()).unwrap();
        assert_eq!(body, serde_json::json!({"future_option": [false, null, 7]}));

        let mut get = Request::get("https://models.test/v1/models")
            .body(Bytes::new())
            .unwrap();
        client.configure_body(&mut get).unwrap();
        assert!(get.body().is_empty());
    }

    #[derive(Default)]
    struct RotatingAuthorizer(AtomicUsize);

    impl RequestAuthorizer for RotatingAuthorizer {
        fn authorize<'a>(
            &'a self,
            request: AuthorizationRequest<'a>,
        ) -> std::pin::Pin<
            Box<dyn Future<Output = Result<RequestAuthorization, AuthorizationError>> + Send + 'a>,
        > {
            Box::pin(async move {
                assert_eq!(request.audience, ResourceAudience::HostedModels);
                assert_eq!(request.method, "POST");
                assert_eq!(
                    request.url,
                    "https://api.example.test/api/v1/chat/completions"
                );
                let generation = self.0.load(Ordering::SeqCst);
                if generation == 2 {
                    return Err(AuthorizationError::Denied);
                }
                RequestAuthorization::new(
                    format!("DPoP token-{generation}"),
                    Some(format!("proof-{generation}")),
                    SystemTime::now() + Duration::from_secs(60),
                )
            })
        }
    }

    #[derive(Clone, Default)]
    struct RecordingClient(Arc<Mutex<Vec<HeaderMap>>>);

    impl HttpClientExt for RecordingClient {
        fn send<T, U>(
            &self,
            request: Request<T>,
        ) -> impl Future<Output = http_client::Result<Response<LazyBody<U>>>> + WasmCompatSend + 'static
        where
            T: Into<Bytes> + WasmCompatSend,
            U: From<Bytes> + WasmCompatSend + 'static,
        {
            self.0.lock().unwrap().push(request.headers().clone());
            async {
                let body: LazyBody<U> = Box::pin(async {
                    Ok(U::from(Bytes::from_static(br#"{"id":"request","object":"chat.completion","created":1,"model":"model","choices":[{"index":0,"message":{"role":"assistant","content":"ok"},"finish_reason":"stop"}],"usage":{"prompt_tokens":1,"completion_tokens":1,"total_tokens":2}}"#)))
                });
                Ok(Response::new(body))
            }
        }
        #[allow(
            clippy::manual_async_fn,
            reason = "the trait wants a 'static future; an async fn would borrow self"
        )]
        fn send_multipart<U>(
            &self,
            _request: Request<MultipartForm>,
        ) -> impl Future<Output = http_client::Result<Response<LazyBody<U>>>> + WasmCompatSend + 'static
        where
            U: From<Bytes> + WasmCompatSend + 'static,
        {
            async {
                Err(http_client::Error::Instance(Box::new(
                    AuthorizationError::InvalidRequest,
                )))
            }
        }
        fn send_streaming<T>(
            &self,
            request: Request<T>,
        ) -> impl Future<Output = http_client::Result<StreamingResponse>> + WasmCompatSend
        where
            T: Into<Bytes> + WasmCompatSend,
        {
            self.0.lock().unwrap().push(request.headers().clone());
            async {
                let body: rig::http_client::sse::BoxedStream = Box::pin(futures::stream::empty());
                Ok(Response::new(body))
            }
        }
    }

    #[tokio::test]
    async fn retained_rig_http_client_refreshes_each_request_and_never_falls_back_on_denial() {
        let provider = Arc::new(RotatingAuthorizer::default());
        let backend = RecordingClient::default();
        let client = AuthorizedHttpClient {
            inner: backend.clone(),
            authorizer: Some(
                ScopedRequestAuthorizer::new(
                    provider.clone(),
                    ResourceAudience::HostedModels,
                    "https://api.example.test/api/v1",
                )
                .unwrap(),
            ),
            egress: ProviderEgress::Open,
            request_params: RequestParams::default(),
            hosted_relay: false,
        };
        let rig_client = rig::providers::openai::CompletionsClient::builder()
            .api_key("obsolete-startup-token")
            .base_url("https://api.example.test/api/v1")
            .http_client(client.clone())
            .build()
            .unwrap();
        let request = || {
            Request::post("https://api.example.test/api/v1/chat/completions")
                .header("authorization", "Bearer obsolete-startup-token")
                .body(Bytes::new())
                .unwrap()
        };
        let _: Response<LazyBody<Bytes>> = rig_client.send(request()).await.unwrap();
        provider.0.store(1, Ordering::SeqCst);
        let _: Response<LazyBody<Bytes>> = rig_client.send(request()).await.unwrap();
        rig_client.send_streaming(request()).await.unwrap();
        provider.0.store(2, Ordering::SeqCst);
        assert!(rig_client.send::<_, Bytes>(request()).await.is_err());
        let requests = backend.0.lock().unwrap();
        assert_eq!(requests.len(), 3);
        assert_eq!(requests[0]["authorization"], "DPoP token-0");
        assert_eq!(requests[1]["authorization"], "DPoP token-1");
        assert_eq!(requests[2]["authorization"], "DPoP token-1");
        assert_eq!(requests[1]["dpop"], "proof-1");
    }

    #[tokio::test]
    #[ignore = "requires loopback TCP binding"]
    #[allow(deprecated)]
    async fn retained_hosted_rig_agent_rotates_credentials_on_real_http_requests() {
        use crate::{
            llm::{ModelLogic, openai::OpenAIModel},
            provider::{ModelApiSurface, ModelProvider},
        };
        use flow_like_types_contracts::authorization::AuthorizationFuture;
        use std::{
            collections::HashMap,
            io::{Read, Write},
            net::TcpListener,
            thread,
            time::Instant,
        };

        struct LoopbackAuthorizer {
            url: String,
            generation: AtomicUsize,
        }
        impl RequestAuthorizer for LoopbackAuthorizer {
            fn authorize<'a>(
                &'a self,
                request: AuthorizationRequest<'a>,
            ) -> AuthorizationFuture<'a> {
                Box::pin(async move {
                    assert_eq!(request.url, self.url);
                    assert_eq!(request.method, "POST");
                    assert_eq!(request.audience, ResourceAudience::HostedModels);
                    let generation = self.generation.load(Ordering::SeqCst);
                    if generation == 2 {
                        return Err(AuthorizationError::Denied);
                    }
                    RequestAuthorization::new(
                        format!("DPoP token-{generation}"),
                        Some(format!("proof-{generation}")),
                        SystemTime::now() + Duration::from_secs(60),
                    )
                })
            }
        }

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        listener.set_nonblocking(true).unwrap();
        let server = thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(15);
            let mut received = Vec::new();
            while received.len() < 2 {
                let (mut stream, _) = match listener.accept() {
                    Ok(stream) => stream,
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        assert!(
                            Instant::now() < deadline,
                            "model requests did not reach the test server"
                        );
                        thread::sleep(Duration::from_millis(5));
                        continue;
                    }
                    Err(error) => panic!("test server accept failed: {error}"),
                };
                // Accepted sockets can inherit the listener's nonblocking mode.
                stream.set_nonblocking(false).unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                stream
                    .set_write_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                let mut bytes = Vec::new();
                let mut buffer = [0u8; 4096];
                loop {
                    let count = stream.read(&mut buffer).unwrap();
                    assert!(count > 0, "request closed before its body completed");
                    bytes.extend_from_slice(&buffer[..count]);
                    assert!(bytes.len() <= 64 * 1024);
                    if let Some(end) = bytes.windows(4).position(|window| window == b"\r\n\r\n") {
                        let headers = String::from_utf8_lossy(&bytes[..end]).to_ascii_lowercase();
                        let length: usize = headers
                            .lines()
                            .find_map(|line| line.strip_prefix("content-length:"))
                            .map(str::trim)
                            .unwrap_or("0")
                            .parse()
                            .unwrap();
                        if bytes.len() >= end + 4 + length {
                            break;
                        }
                    }
                }
                let response = br#"{"id":"request","object":"chat.completion","created":1,"model":"model","choices":[{"index":0,"message":{"role":"assistant","content":"ok"},"finish_reason":"stop"}],"usage":{"prompt_tokens":1,"completion_tokens":1,"total_tokens":2}}"#;
                write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", response.len()).unwrap();
                stream.write_all(response).unwrap();
                received.push(String::from_utf8(bytes).unwrap().to_ascii_lowercase());
            }
            received
        });
        let endpoint = format!("http://{address}/api/v1");
        let authorizer = Arc::new(LoopbackAuthorizer {
            url: format!("{endpoint}/chat/completions"),
            generation: AtomicUsize::new(0),
        });
        let provider = ModelProvider {
            provider_name: "hosted:openai".into(),
            api_surface: Some(ModelApiSurface::ChatCompletions),
            model_id: Some("model".into()),
            version: None,
            params: Some(HashMap::from([
                ("endpoint".into(), serde_json::Value::String(endpoint)),
                ("model_id".into(), serde_json::Value::String("model".into())),
            ])),
        };
        let model = OpenAIModel::from_provider_with_surface_and_authorizer(
            &provider,
            ModelApiSurface::ChatCompletions,
            Some(authorizer.clone()),
        )
        .await
        .unwrap();
        let constructor = model.provider().await.unwrap();
        let agent = constructor.inner.agent("model").build();
        assert_eq!(agent.prompt("first").await.unwrap(), "ok");
        authorizer.generation.store(1, Ordering::SeqCst);
        assert_eq!(agent.prompt("second").await.unwrap(), "ok");
        authorizer.generation.store(2, Ordering::SeqCst);
        let denied = agent.prompt("denied").await.unwrap_err().to_string();
        assert!(
            denied.contains("Resource authorization was denied"),
            "{denied}"
        );
        let requests = server.join().unwrap();
        assert!(requests[0].contains("authorization: dpop token-0\r\n"));
        assert!(requests[1].contains("authorization: dpop token-1\r\n"));
        assert!(requests[1].contains("dpop: proof-1\r\n"));
    }

    #[tokio::test]
    async fn guarded_client_refuses_disallowed_hosts_before_sending() {
        let backend = RecordingClient::default();
        let client = AuthorizedHttpClient {
            inner: backend.clone(),
            authorizer: None,
            egress: ProviderEgress::Public,
            request_params: RequestParams::default(),
            hosted_relay: false,
        };
        let request = |url: &str| Request::post(url).body(Bytes::new()).unwrap();
        for url in [
            "https://127.0.0.1/v1/chat/completions",
            "https://[::1]/v1/chat/completions",
            "https://169.254.169.254/latest/meta-data/",
            "https://10.0.0.1/v1/chat/completions",
            "https://localhost/v1/chat/completions",
            "http://api.example.test/v1/chat/completions",
        ] {
            assert!(
                client.send::<_, Bytes>(request(url)).await.is_err(),
                "{url}"
            );
            assert!(client.send_streaming(request(url)).await.is_err(), "{url}");
            let multipart = Request::post(url).body(MultipartForm::new()).unwrap();
            let error = client
                .send_multipart::<Bytes>(multipart)
                .await
                .err()
                .expect("a disallowed host is refused")
                .to_string();
            assert!(error.contains("Model endpoint"), "{url}: {error}");
        }
        assert!(backend.0.lock().unwrap().is_empty());

        let _: Response<LazyBody<Bytes>> = client
            .send(request("https://api.example.test/v1/chat/completions"))
            .await
            .unwrap();
        assert_eq!(backend.0.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn guarded_rig_client_never_follows_redirects() {
        let (addr, served) = crate::egress::tests::answer_every_connection(
            "HTTP/1.1 307 Temporary Redirect\r\nlocation: http://models.test/next\r\ncontent-length: 0\r\nconnection: close\r\n\r\n",
        )
        .await;
        let client = AuthorizedHttpClient {
            inner: ProviderEgress::Private
                .guard_rig(rig::http_client::ReqwestClient::builder().resolve("models.test", addr))
                .build()
                .unwrap(),
            authorizer: None,
            egress: ProviderEgress::Private,
            request_params: RequestParams::default(),
            hosted_relay: false,
        };
        let request = Request::post(format!(
            "http://models.test:{}/v1/chat/completions",
            addr.port()
        ))
        .body(Bytes::new())
        .unwrap();
        let error = client
            .send::<_, Bytes>(request)
            .await
            .err()
            .expect("a redirect is not followed");
        assert!(error.to_string().contains("307"), "{error}");
        assert_eq!(served.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn open_egress_is_the_default_client() {
        assert_eq!(
            AuthorizedHttpClient::for_egress(ProviderEgress::Open)
                .unwrap()
                .egress,
            ProviderEgress::Open
        );
        assert_eq!(
            AuthorizedHttpClient::for_egress(ProviderEgress::Public)
                .unwrap()
                .egress,
            ProviderEgress::Public
        );
    }

    #[test]
    fn live_authority_requires_https_except_explicit_loopback() {
        let provider = Arc::new(RotatingAuthorizer::default());
        for base in [
            "https://api.example.test/api/v1",
            "http://localhost:3000/api/v1",
            "http://127.0.0.1:3000/api/v1",
            "http://[::1]:3000/api/v1",
        ] {
            assert!(
                ScopedRequestAuthorizer::new(
                    provider.clone(),
                    ResourceAudience::HostedModels,
                    base
                )
                .is_ok(),
                "{base}"
            );
        }
        for base in [
            "http://api.example.test/api/v1",
            "http://192.168.1.20/api/v1",
            "http://localhost.example.test/api/v1",
        ] {
            assert!(
                ScopedRequestAuthorizer::new(
                    provider.clone(),
                    ResourceAudience::HostedModels,
                    base
                )
                .is_err(),
                "{base}"
            );
        }
    }

    #[tokio::test]
    async fn refuses_a_different_origin_or_neighboring_path_before_authorizing() {
        let authorizer = ScopedRequestAuthorizer::new(
            Arc::new(RotatingAuthorizer::default()),
            ResourceAudience::HostedModels,
            "https://api.example.test/api/v1",
        )
        .unwrap();
        for url in [
            "https://attacker.test/api/v1/chat/completions",
            "https://api.example.test/api/v10/chat/completions",
            "https://user@api.example.test/api/v1/chat/completions",
            "https://api.example.test/api/v1/..%2fadmin",
            "https://api.example.test/api/v1/%252e%252e/admin",
            "https://api.example.test/api/v1/%5c..%5cadmin",
        ] {
            assert_eq!(
                authorizer
                    .authorize("POST", url, &mut HeaderMap::new())
                    .await,
                Err(AuthorizationError::InvalidRequest)
            );
        }
    }
}
