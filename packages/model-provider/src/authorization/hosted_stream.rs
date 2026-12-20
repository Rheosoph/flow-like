//! A hosted Bit's stream through the Flow-Like API. The API's in-band errors end the stream as
//! errors, and a reply the caller stops reading before its end is abandoned at the API. On AWS
//! the API never sees a caller's connection close, so without that call the model keeps
//! generating, and is billed, until the request's time limit.

use std::time::Duration;

use bytes::Bytes;
use futures::{StreamExt, future::BoxFuture};
use rig::http_client::{HttpClientExt, Request, sse::BoxedStream};

use super::AuthorizedHttpClient;
use crate::sse_in_band::{Scanned, SseScan};

/// The response header that names a hosted reply's operation.
pub const HOSTED_OPERATION_HEADER: &str = "x-flow-like-operation-id";
/// Where a caller abandons a hosted reply, under the API base that serves `/chat/completions`
/// and `/responses`.
pub const HOSTED_ABANDON_ROUTE: &str = "/chat/operations/{operation_id}/abandon";

const SOURCE: &str = "Hosted model";
const MODEL_ROUTES: [&str; 2] = ["/chat/completions", "/responses"];
const ABANDON_TIMEOUT: Duration = Duration::from_secs(10);

/// The abandon URL for a reply to `request_uri`, or `None` when the request did not go to one of
/// the API's model routes or the operation id is malformed.
pub(super) fn abandon_url(request_uri: &http::Uri, operation_id: &str) -> Option<String> {
    let well_formed = !operation_id.is_empty()
        && operation_id.len() <= 128
        && operation_id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_');
    if !well_formed {
        return None;
    }
    let path = request_uri.path();
    let base = MODEL_ROUTES
        .iter()
        .find_map(|route| path.strip_suffix(route))?;
    Some(format!(
        "{}://{}{base}{}",
        request_uri.scheme_str()?,
        request_uri.authority()?,
        HOSTED_ABANDON_ROUTE.replace("{operation_id}", operation_id)
    ))
}

/// The call that abandons the reply `response_headers` name, with the original request's
/// credentials; `None` when the reply names no operation.
pub(super) fn abandon_call<H>(
    client: &AuthorizedHttpClient<H>,
    request: &Request<Bytes>,
    response_headers: &http::HeaderMap,
) -> Option<BoxFuture<'static, ()>>
where
    H: HttpClientExt + Clone + 'static,
{
    let operation_id = response_headers
        .get(HOSTED_OPERATION_HEADER)?
        .to_str()
        .ok()?
        .to_owned();
    let url = abandon_url(request.uri(), &operation_id)?;
    let mut abandon = Request::post(url).body(Bytes::new()).ok()?;
    if let Some(authorization) = request.headers().get(http::header::AUTHORIZATION) {
        abandon
            .headers_mut()
            .insert(http::header::AUTHORIZATION, authorization.clone());
    }
    let client = client.clone();
    Some(Box::pin(async move {
        let sent = async {
            client.admit(&abandon)?;
            client.authorize(&mut abandon).await?;
            client.inner.send::<Bytes, Bytes>(abandon).await
        };
        match tokio::time::timeout(ABANDON_TIMEOUT, sent).await {
            Ok(Ok(response)) if response.status().is_success() => {
                tracing::debug!(%operation_id, "Abandoned a hosted model reply");
            }
            Ok(Ok(response)) => {
                tracing::warn!(%operation_id, status = %response.status(), "The API refused to abandon a hosted model reply");
            }
            Ok(Err(error)) => {
                tracing::warn!(%operation_id, %error, "Could not abandon a hosted model reply");
            }
            Err(_) => {
                tracing::warn!(%operation_id, "Abandoning a hosted model reply timed out");
            }
        }
    }))
}

/// Ends the stream with the API's in-band error, and abandons the reply when the stream breaks
/// or is dropped before its end. A reply that ended on its own, cleanly or with an in-band
/// error, is not abandoned.
pub(super) fn guard(mut body: BoxedStream, abandon: Option<BoxFuture<'static, ()>>) -> BoxedStream {
    Box::pin(async_stream::stream! {
        let mut abandon = AbandonOnDrop(abandon);
        let mut scan = SseScan::new(SOURCE);
        while let Some(chunk) = body.next().await {
            let chunk = match chunk {
                Ok(chunk) => chunk,
                Err(error) => {
                    yield Err(error);
                    return;
                }
            };
            match scan.scan(&chunk) {
                Scanned::Pass => {
                    if scan.finished() {
                        abandon.disarm();
                    }
                    yield Ok(chunk);
                }
                Scanned::Failed { before, error } => {
                    abandon.disarm();
                    if !before.is_empty() {
                        yield Ok(before);
                    }
                    yield Err(error);
                    return;
                }
            }
        }
        abandon.disarm();
    })
}

struct AbandonOnDrop(Option<BoxFuture<'static, ()>>);

impl AbandonOnDrop {
    fn disarm(&mut self) {
        self.0 = None;
    }
}

impl Drop for AbandonOnDrop {
    fn drop(&mut self) {
        let Some(call) = self.0.take() else {
            return;
        };
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn(call);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rig::http_client;
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };

    fn flagged() -> (Arc<AtomicBool>, BoxFuture<'static, ()>) {
        let called = Arc::new(AtomicBool::new(false));
        let flag = called.clone();
        (
            called,
            Box::pin(async move { flag.store(true, Ordering::SeqCst) }),
        )
    }

    fn body(items: Vec<http_client::Result<Bytes>>) -> BoxedStream {
        Box::pin(futures::stream::iter(items))
    }

    async fn settle() {
        for _ in 0..10 {
            tokio::task::yield_now().await;
        }
    }

    const TEXT: &[u8] = b"data: {\"choices\":[{\"delta\":{\"content\":\"Hi\"}}]}\n\n";

    #[test]
    fn the_abandon_url_sits_under_the_model_routes_base() {
        let chat: http::Uri = "https://api.example.test/api/v1/chat/completions"
            .parse()
            .unwrap();
        assert_eq!(
            abandon_url(&chat, "op_1-a").as_deref(),
            Some("https://api.example.test/api/v1/chat/operations/op_1-a/abandon")
        );
        let responses: http::Uri = "http://127.0.0.1:9/api/v1/responses".parse().unwrap();
        assert_eq!(
            abandon_url(&responses, "op").as_deref(),
            Some("http://127.0.0.1:9/api/v1/chat/operations/op/abandon")
        );
        let other: http::Uri = "https://api.example.test/api/v1/embeddings"
            .parse()
            .unwrap();
        assert!(abandon_url(&other, "op").is_none());
        for id in ["", "../op", "op/abandon", "op?x=1", &"a".repeat(129)] {
            assert!(abandon_url(&chat, id).is_none(), "{id}");
        }
    }

    #[tokio::test]
    async fn an_in_band_error_ends_the_stream_without_abandoning() {
        let (called, abandon) = flagged();
        let mut frame = TEXT.to_vec();
        frame.extend_from_slice(
            b"data: {\"error\":{\"message\":\"Upstream stream failed mid-response: reset\",\"type\":\"upstream_stream_error\"}}\n\n",
        );
        let mut stream = guard(body(vec![Ok(Bytes::from(frame))]), Some(abandon));
        assert_eq!(&stream.next().await.unwrap().unwrap()[..], TEXT);
        let error = stream.next().await.unwrap().unwrap_err().to_string();
        assert!(
            error.contains("Hosted model failed (upstream_stream_error): Upstream stream failed"),
            "{error}"
        );
        assert!(stream.next().await.is_none());
        drop(stream);
        settle().await;
        assert!(!called.load(Ordering::SeqCst));
    }

    #[tokio::test]
    async fn a_broken_stream_is_abandoned() {
        let (called, abandon) = flagged();
        let mut stream = guard(
            body(vec![
                Ok(Bytes::from_static(TEXT)),
                Err(http_client::Error::Instance(Box::new(
                    std::io::Error::other("error decoding response body"),
                ))),
            ]),
            Some(abandon),
        );
        stream.next().await.unwrap().unwrap();
        assert!(stream.next().await.unwrap().is_err());
        assert!(stream.next().await.is_none());
        settle().await;
        assert!(called.load(Ordering::SeqCst));
    }

    #[tokio::test]
    async fn a_reply_dropped_before_its_end_is_abandoned() {
        let (called, abandon) = flagged();
        let mut stream = guard(
            body(vec![
                Ok(Bytes::from_static(TEXT)),
                Ok(Bytes::from_static(TEXT)),
            ]),
            Some(abandon),
        );
        stream.next().await.unwrap().unwrap();
        drop(stream);
        settle().await;
        assert!(called.load(Ordering::SeqCst));
    }

    /// A request as `"{method} {uri}"` and its Authorization header.
    type Sent = (String, Option<String>);

    /// Streams a reply that names `op_1` and never ends; records every other request.
    #[derive(Clone, Default)]
    struct OpenReply(Arc<std::sync::Mutex<Vec<Sent>>>);

    impl HttpClientExt for OpenReply {
        fn send<T, U>(
            &self,
            request: Request<T>,
        ) -> impl Future<
            Output = http_client::Result<http_client::Response<http_client::LazyBody<U>>>,
        > + rig::wasm_compat::WasmCompatSend
        + 'static
        where
            T: Into<Bytes> + rig::wasm_compat::WasmCompatSend,
            U: From<Bytes> + rig::wasm_compat::WasmCompatSend + 'static,
        {
            let authorization = request
                .headers()
                .get(http::header::AUTHORIZATION)
                .map(|value| value.to_str().unwrap().to_owned());
            self.0.lock().unwrap().push((
                format!("{} {}", request.method(), request.uri()),
                authorization,
            ));
            async {
                let body: http_client::LazyBody<U> = Box::pin(async { Ok(U::from(Bytes::new())) });
                Ok(http_client::Response::new(body))
            }
        }

        #[allow(
            clippy::manual_async_fn,
            reason = "the trait wants a 'static future; an async fn would borrow self"
        )]
        fn send_multipart<U>(
            &self,
            _request: Request<http_client::MultipartForm>,
        ) -> impl Future<
            Output = http_client::Result<http_client::Response<http_client::LazyBody<U>>>,
        > + rig::wasm_compat::WasmCompatSend
        + 'static
        where
            U: From<Bytes> + rig::wasm_compat::WasmCompatSend + 'static,
        {
            async { Err(http_client::Error::StreamEnded) }
        }

        async fn send_streaming<T>(
            &self,
            _request: Request<T>,
        ) -> http_client::Result<http_client::StreamingResponse>
        where
            T: Into<Bytes> + rig::wasm_compat::WasmCompatSend,
        {
            let body: BoxedStream = Box::pin(
                futures::stream::iter([Ok(Bytes::from_static(TEXT))])
                    .chain(futures::stream::pending()),
            );
            let mut response = http_client::Response::new(body);
            response.headers_mut().insert(
                HOSTED_OPERATION_HEADER,
                http::HeaderValue::from_static("op_1"),
            );
            Ok(response)
        }
    }

    #[tokio::test]
    async fn a_hosted_client_abandons_with_the_callers_credentials() {
        let backend = OpenReply::default();
        let client = AuthorizedHttpClient {
            inner: backend.clone(),
            authorizer: None,
            egress: crate::egress::ProviderEgress::Open,
            request_params: crate::request_params::RequestParams::default(),
            hosted_relay: false,
        };
        let request = || {
            Request::post("https://api.example.test/api/v1/chat/completions")
                .header(http::header::AUTHORIZATION, "Bearer run-token")
                .body(Bytes::from_static(b"{}"))
                .unwrap()
        };

        let mut plain = client.send_streaming(request()).await.unwrap().into_body();
        plain.next().await.unwrap().unwrap();
        drop(plain);
        settle().await;
        assert!(backend.0.lock().unwrap().is_empty());

        let hosted = client.hosted_relay();
        let mut reply = hosted.send_streaming(request()).await.unwrap().into_body();
        reply.next().await.unwrap().unwrap();
        drop(reply);
        for _ in 0..100 {
            if !backend.0.lock().unwrap().is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert_eq!(
            *backend.0.lock().unwrap(),
            vec![(
                "POST https://api.example.test/api/v1/chat/operations/op_1/abandon".to_owned(),
                Some("Bearer run-token".to_owned())
            )]
        );
    }

    #[tokio::test]
    async fn a_finished_reply_is_not_abandoned() {
        let (ended, abandon) = flagged();
        let mut stream = guard(body(vec![Ok(Bytes::from_static(TEXT))]), Some(abandon));
        while stream.next().await.is_some() {}
        drop(stream);
        let (done, abandon_after_done) = flagged();
        let mut stream = guard(
            body(vec![
                Ok(Bytes::from_static(TEXT)),
                Ok(Bytes::from_static(b"data: [DONE]\n\n")),
                Ok(Bytes::from_static(TEXT)),
            ]),
            Some(abandon_after_done),
        );
        stream.next().await.unwrap().unwrap();
        stream.next().await.unwrap().unwrap();
        drop(stream);
        settle().await;
        assert!(!ended.load(Ordering::SeqCst));
        assert!(!done.load(Ordering::SeqCst));
    }
}
