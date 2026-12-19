use std::{
    collections::{HashMap, HashSet},
    convert::Infallible,
    io,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use bytes::Bytes;
use futures_util::stream;
use http_body_util::{BodyExt, Full, StreamBody, combinators::UnsyncBoxBody};
use hyper::{
    HeaderMap, Method, Request, Response, StatusCode,
    body::{Frame, Incoming},
    header::{CONNECTION, CONTENT_LENGTH, TRANSFER_ENCODING},
    server::conn::http1,
    service::service_fn,
};
use hyper_rustls::{HttpsConnector, HttpsConnectorBuilder};
use hyper_util::{
    client::legacy::{Client, connect::HttpConnector},
    rt::{TokioExecutor, TokioIo, TokioTimer},
};
use serde::Deserialize;
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::TcpStream,
    sync::{OwnedSemaphorePermit, Semaphore},
    time::{sleep, timeout},
};
use tokio_io_timeout::TimeoutStream;
use tokio_util::sync::CancellationToken;

use super::{
    BoxError, CLOCK_SKEW_SECONDS, MAX_POLICY,
    policy::{Policy, PolicyData, now},
};

type Body = UnsyncBoxBody<Bytes, BoxError>;
type HttpClient = Client<HttpsConnector<HttpConnector>, Body>;
const IDLE: Duration = Duration::from_secs(30);
/// Runs of one slot. The manager packs at most 16 runs into a slot.
const MAX_RUNS: usize = 32;
/// Connections of a slot with one run. Clients keep idle tunnels pooled until
/// [`IDLE`] passes, so a shared slot needs room for every run's pool.
pub const DEFAULT_CONNECTIONS: usize = 64;
/// Connections one run of a shared slot may hold, so a run with a wide
/// connection pool cannot take the whole slot's.
const RUN_CONNECTIONS: usize = 64;
/// Callback-origin connections one run may hold on top of [`RUN_CONNECTIONS`].
/// Quota settlement and terminal progress must not queue behind data reads.
const CONTROL_CONNECTIONS: usize = 4;
/// The slot supervisor opens every TCP proxy connection with
/// `FLOW-RUN <64 alphanumeric characters>\n`, naming the run it forwards for.
pub const PREAMBLE: &[u8] = b"FLOW-RUN ";
pub const PROXY_TOKEN_LEN: usize = 64;

/// One run's egress authority. Its token is cancelled on release, expiry or
/// gateway revocation, which closes the run's connections and tunnels.
struct Run {
    policy: Arc<Policy>,
    revoked: CancellationToken,
    connections: Arc<Semaphore>,
    control: Arc<Semaphore>,
}

/// The gateway-wide permit a connection was accepted with.
pub enum Entry {
    Data(OwnedSemaphorePermit),
    Control(OwnedSemaphorePermit),
}

/// Permits of one proxy connection. A control connection may only reach the
/// run's callback origin.
struct Admission {
    control: bool,
    _permits: Vec<OwnedSemaphorePermit>,
}

impl Run {
    fn new(policy: Policy, revoked: CancellationToken) -> Arc<Self> {
        Arc::new(Self {
            policy: Arc::new(policy),
            revoked,
            connections: Arc::new(Semaphore::new(RUN_CONNECTIONS)),
            control: Arc::new(Semaphore::new(CONTROL_CONNECTIONS)),
        })
    }
}

#[derive(Default)]
struct Runs {
    app: Option<String>,
    by_token: HashMap<String, Arc<Run>>,
    released: HashSet<String>,
}

/// How a proxy connection is tied to a run.
#[derive(Clone, Copy)]
pub enum Binding {
    /// The single policy assigned over stdin (one private socket per run).
    Assigned,
    /// A run named by the connection's preamble (shared TCP listener).
    Preamble,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RunGrant {
    policy: PolicyData,
    proxy_token: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RunRelease {
    run_id: String,
}

pub fn valid_proxy_token(token: &str) -> bool {
    token.len() == PROXY_TOKEN_LEN && token.bytes().all(|b| b.is_ascii_alphanumeric())
}

pub struct Gateway {
    single: OnceLock<Arc<Run>>,
    runs: Mutex<Runs>,
    assigned: AtomicBool,
    pub revoked: CancellationToken,
    client: Mutex<Option<HttpClient>>,
    pub connections: Arc<Semaphore>,
    tunnels: Arc<Semaphore>,
    controls: Arc<Semaphore>,
}

impl Gateway {
    pub fn new() -> Result<Arc<Self>, BoxError> {
        Self::with_capacity(DEFAULT_CONNECTIONS)
    }

    /// A gateway that holds at most `connections` connections, tunnels included.
    pub fn with_capacity(connections: usize) -> Result<Arc<Self>, BoxError> {
        let mut http = HttpConnector::new();
        http.enforce_http(false);
        http.set_connect_timeout(Some(Duration::from_secs(15)));
        http.set_nodelay(true);
        let https = HttpsConnectorBuilder::new()
            .with_provider_and_webpki_roots(Arc::new(rustls::crypto::ring::default_provider()))?
            .https_or_http()
            .enable_http1()
            .wrap_connector(http);
        let client = Client::builder(TokioExecutor::new())
            .pool_timer(TokioTimer::new())
            .http1_max_headers(100)
            .http1_max_buf_size(32768)
            .pool_idle_timeout(Duration::from_secs(30))
            .pool_max_idle_per_host(8)
            // A failed mutation must remain ambiguous to the caller. Retrying
            // an apparently idle connection could duplicate a callback or PUT.
            .retry_canceled_requests(false)
            .build(https);
        Ok(Arc::new(Self {
            single: OnceLock::new(),
            runs: Mutex::new(Runs::default()),
            assigned: AtomicBool::new(false),
            revoked: CancellationToken::new(),
            client: Mutex::new(Some(client)),
            connections: Arc::new(Semaphore::new(connections)),
            tunnels: Arc::new(Semaphore::new(connections)),
            controls: Arc::new(Semaphore::new(MAX_RUNS * CONTROL_CONNECTIONS)),
        }))
    }

    /// Unix mode: the one run this gateway will ever serve.
    pub fn assign(self: &Arc<Self>, policy: Policy) -> Result<(), &'static str> {
        if self
            .assigned
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return Err("Policy already assigned");
        }
        let lifetime = Duration::from_secs_f64((policy.data.deadline - now()).max(0.0));
        self.single
            .set(Run::new(policy, self.revoked.child_token()))
            .map_err(|_| "Policy already assigned")?;
        let revoked = self.revoked.clone();
        let gateway = Arc::downgrade(self);
        tokio::spawn(async move {
            tokio::select! { _ = revoked.cancelled() => {}, _ = sleep(lifetime) => {
                if let Some(gateway) = gateway.upgrade() { gateway.revoke(); }
            } }
        });
        Ok(())
    }

    /// TCP mode: one more run of the app this gateway already serves.
    pub fn add_run(self: &Arc<Self>, token: &str, policy: Policy) -> Result<(), &'static str> {
        if !valid_proxy_token(token) {
            return Err("Invalid proxy token");
        }
        let lifetime = Duration::from_secs_f64((policy.data.deadline - now()).max(0.0));
        let run_id = policy.data.run_id.clone();
        let run = {
            let mut runs = self.runs.lock().unwrap_or_else(|error| error.into_inner());
            if self.revoked.is_cancelled() {
                return Err("Execution capability revoked");
            }
            if runs
                .app
                .as_ref()
                .is_some_and(|app| *app != policy.data.app_id)
            {
                return Err("Gateway serves another app");
            }
            if runs.released.contains(&run_id)
                || runs.by_token.contains_key(token)
                || runs
                    .by_token
                    .values()
                    .any(|run| run.policy.data.run_id == run_id)
            {
                return Err("Run already configured");
            }
            if runs.by_token.len() >= MAX_RUNS {
                return Err("Gateway run limit reached");
            }
            runs.app = Some(policy.data.app_id.clone());
            let run = Run::new(policy, self.revoked.child_token());
            runs.by_token.insert(token.to_owned(), run.clone());
            run
        };
        let gateway = Arc::downgrade(self);
        tokio::spawn(async move {
            tokio::select! { _ = run.revoked.cancelled() => {}, _ = sleep(lifetime) => {
                if let Some(gateway) = gateway.upgrade() { gateway.release(&run_id); }
            } }
        });
        Ok(())
    }

    /// Ends one run's authority; later grants for the same run are refused.
    pub fn release(&self, run_id: &str) {
        let mut runs = self.runs.lock().unwrap_or_else(|error| error.into_inner());
        runs.released.insert(run_id.to_owned());
        runs.by_token.retain(|_, run| {
            let keep = run.policy.data.run_id != run_id;
            if !keep {
                run.revoked.cancel();
            }
            keep
        });
    }

    pub fn revoke(&self) {
        self.assigned.store(true, Ordering::Release);
        self.revoked.cancel();
        self.client
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .take();
    }

    fn run_for(&self, token: &[u8]) -> Option<Arc<Run>> {
        let token = std::str::from_utf8(token).ok()?;
        valid_proxy_token(token).then_some(())?;
        self.runs
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .by_token
            .get(token)
            .cloned()
    }

    fn active_run(&self, bound: Option<&Arc<Run>>) -> Result<Arc<Run>, &'static str> {
        let run = match bound {
            Some(run) => run.clone(),
            None => self.single.get().ok_or("No execution assigned")?.clone(),
        };
        if run.revoked.is_cancelled() {
            return Err("Execution capability revoked");
        }
        if now() >= run.policy.data.deadline {
            return Err("Execution capability expired");
        }
        Ok(run)
    }

    #[cfg(test)]
    fn active_policy(&self) -> Result<Arc<Policy>, &'static str> {
        self.active_run(None).map(|run| run.policy.clone())
    }

    /// The gateway-wide permit to serve one more connection, taken before it is
    /// read, so connections that never name a run stay bounded too. `None`
    /// drops the connection.
    pub fn enter(&self) -> Option<Entry> {
        match self.connections.clone().try_acquire_owned() {
            Ok(permit) => Some(Entry::Data(permit)),
            Err(_) => self
                .controls
                .clone()
                .try_acquire_owned()
                .ok()
                .map(Entry::Control),
        }
    }

    /// Data connections hold a gateway permit and a share of the run's data
    /// connections. When either is exhausted the connection falls back to the
    /// separately budgeted control lane.
    fn admit(&self, run: &Run, entry: Entry) -> Option<Admission> {
        let global = match entry {
            Entry::Data(data) => {
                if let Ok(own) = run.connections.clone().try_acquire_owned() {
                    return Some(Admission {
                        control: false,
                        _permits: vec![data, own],
                    });
                }
                drop(data);
                self.controls.clone().try_acquire_owned().ok()?
            }
            Entry::Control(global) => global,
        };
        let own = run.control.clone().try_acquire_owned().ok()?;
        Some(Admission {
            control: true,
            _permits: vec![global, own],
        })
    }

    async fn proxy(
        self: Arc<Self>,
        bound: Option<Arc<Run>>,
        control: bool,
        mut request: Request<Incoming>,
    ) -> Result<Response<Body>, Infallible> {
        let response = async {
            let run = self.active_run(bound.as_ref())?;
            let policy = run.policy.clone();
            let limit = policy.transfer_limit(request.uri());
            validate_headers(request.headers(), limit)?;
            if control
                && (request.method() == Method::CONNECT || !policy.targets_callback(request.uri()))
            {
                return Ok(empty(StatusCode::SERVICE_UNAVAILABLE, true));
            }
            if request.method() == Method::CONNECT {
                // A full gateway answers 503, which clients retry, unlike the 403 of a refusal.
                let Ok(tunnel_permit) = self.tunnels.clone().try_acquire_owned() else {
                    return Ok(empty(StatusCode::SERVICE_UNAVAILABLE, true));
                };
                let target = request.uri().authority().ok_or("CONNECT authority required")?.as_str();
                if request.uri().scheme().is_some() || request.uri().path_and_query().is_some() { return Err("Invalid CONNECT target".into()); }
                let destination = policy.connect_destination(target).await?;
                let upstream = timeout(Duration::from_secs(15), TcpStream::connect(destination.address)).await??;
                upstream.set_nodelay(true)?;
                let upgraded = hyper::upgrade::on(&mut request);
                let revoked = run.revoked.clone();
                tokio::spawn(async move {
                    tokio::select! {
                        _ = revoked.cancelled() => {},
                        _ = async {
                            if let Ok(Ok(client)) = timeout(Duration::from_secs(10), upgraded).await {
                                let _ = tunnel(TokioIo::new(client), upstream, destination.limit).await;
                            }
                        } => {},
                    }
                    drop(tunnel_permit);
                });
                let mut response = empty(StatusCode::OK, false);
                response.headers_mut().remove(CONTENT_LENGTH);
                return Ok(response);
            }
            policy.authorize(request.method(), request.uri(), request.headers())?;
            let (mut parts, body) = request.into_parts();
            strip_hop_headers(&mut parts.headers);
            let request = Request::from_parts(parts, bounded(body, limit));
            let client = self.client.lock().unwrap_or_else(|error| error.into_inner()).clone().ok_or("Execution capability revoked")?;
            let response = timeout(IDLE, client.request(request)).await??;
            let (mut parts, body) = response.into_parts();
            if declared_length(&parts.headers)?.is_some_and(|length| length > limit) {
                return Err("Upstream response exceeds limit".into());
            }
            strip_hop_headers(&mut parts.headers);
            parts.headers.insert(CONNECTION, "close".parse().unwrap());
            Ok::<_, BoxError>(Response::from_parts(parts, bounded(body, limit)))
        }.await;
        Ok(response.unwrap_or_else(|_| empty(StatusCode::FORBIDDEN, true)))
    }

    pub async fn serve_proxy<I>(self: Arc<Self>, io: I, entry: Entry, binding: Binding)
    where
        I: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        let mut io = TimeoutStream::new(io);
        io.set_read_timeout(Some(IDLE));
        io.set_write_timeout(Some(IDLE));
        let mut io = Box::pin(io);
        let (bound, admission) = match binding {
            Binding::Assigned => {
                let Some(admission) = self.single.get().and_then(|run| self.admit(run, entry))
                else {
                    return;
                };
                (None, admission)
            }
            Binding::Preamble => {
                let mut preamble = [0_u8; PREAMBLE.len() + PROXY_TOKEN_LEN + 1];
                let run = match timeout(Duration::from_secs(10), io.read_exact(&mut preamble)).await
                {
                    Ok(Ok(_))
                        if preamble.starts_with(PREAMBLE)
                            && preamble[preamble.len() - 1] == b'\n' =>
                    {
                        self.run_for(&preamble[PREAMBLE.len()..preamble.len() - 1])
                    }
                    _ => None,
                };
                let Some((run, admission)) = run.and_then(|run| {
                    let admission = self.admit(&run, entry)?;
                    Some((run, admission))
                }) else {
                    return;
                };
                (Some(run), admission)
            }
        };
        let control = admission.control;
        let stop = bound
            .as_ref()
            .map_or_else(|| self.revoked.clone(), |run| run.revoked.clone());
        let connection = http1::Builder::new()
            .timer(TokioTimer::new())
            .header_read_timeout(Duration::from_secs(10))
            .max_headers(100)
            .max_buf_size(32768)
            .half_close(true)
            .keep_alive(false)
            .serve_connection(
                TokioIo::new(io),
                service_fn({
                    let gateway = self.clone();
                    move |request| gateway.clone().proxy(bound.clone(), control, request)
                }),
            )
            .with_upgrades();
        tokio::select! { _ = stop.cancelled() => {}, _ = connection => {} }
        drop(admission);
    }

    pub async fn serve_control<I>(self: Arc<Self>, io: I, token: Arc<String>, max_duration: u64)
    where
        I: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        let mut io = TimeoutStream::new(io);
        io.set_read_timeout(Some(Duration::from_secs(10)));
        io.set_write_timeout(Some(Duration::from_secs(10)));
        let connection = http1::Builder::new()
            .timer(TokioTimer::new())
            .header_read_timeout(Duration::from_secs(10))
            .max_headers(32)
            .max_buf_size(16384)
            .keep_alive(false)
            .serve_connection(
                TokioIo::new(Box::pin(io)),
                service_fn(move |request| {
                    self.clone().control(request, token.clone(), max_duration)
                }),
            );
        let _ = timeout(Duration::from_secs(15), connection).await;
    }

    async fn control(
        self: Arc<Self>,
        request: Request<Incoming>,
        token: Arc<String>,
        max_duration: u64,
    ) -> Result<Response<Body>, Infallible> {
        let status = async {
            if request.method() == Method::GET {
                return if matches!(request.uri().path(), "/health" | "/ready")
                    && request.uri().query().is_none()
                {
                    StatusCode::OK
                } else {
                    StatusCode::NOT_FOUND
                };
            }
            if request.method() != Method::POST {
                return StatusCode::METHOD_NOT_ALLOWED;
            }
            if request.headers().get_all("x-gateway-token").iter().count() != 1
                || !constant_time_eq::constant_time_eq(
                    request
                        .headers()
                        .get("x-gateway-token")
                        .map(|v| v.as_bytes())
                        .unwrap_or_default(),
                    token.as_bytes(),
                )
            {
                return StatusCode::FORBIDDEN;
            }
            if request.uri().query().is_some() {
                return StatusCode::NOT_FOUND;
            }
            match request.uri().path() {
                "/revoke" => {
                    self.revoke();
                    StatusCode::OK
                }
                "/release" => match read_json::<RunRelease>(request).await {
                    Ok(release) => {
                        self.release(&release.run_id);
                        StatusCode::NO_CONTENT
                    }
                    Err(status) => status,
                },
                "/configure" => {
                    let grant = match read_json::<RunGrant>(request).await {
                        Ok(grant) => grant,
                        Err(status) => return status,
                    };
                    if grant.policy.deadline > now() + max_duration as f64 + CLOCK_SKEW_SECONDS {
                        return StatusCode::BAD_REQUEST;
                    }
                    let Ok(policy) = Policy::new(grant.policy) else {
                        return StatusCode::BAD_REQUEST;
                    };
                    if !valid_proxy_token(&grant.proxy_token) {
                        return StatusCode::BAD_REQUEST;
                    }
                    if self.add_run(&grant.proxy_token, policy).is_err() {
                        StatusCode::CONFLICT
                    } else {
                        StatusCode::NO_CONTENT
                    }
                }
                _ => StatusCode::NOT_FOUND,
            }
        }
        .await;
        Ok(empty(status, true))
    }
}

async fn read_json<T: serde::de::DeserializeOwned>(
    request: Request<Incoming>,
) -> Result<T, StatusCode> {
    if validate_headers(request.headers(), MAX_POLICY as u64).is_err()
        || request.headers().contains_key(TRANSFER_ENCODING)
        || !matches!(declared_length(request.headers()), Ok(Some(1..)))
    {
        return Err(StatusCode::BAD_REQUEST);
    }
    let body = match timeout(
        Duration::from_secs(10),
        bounded(request.into_body(), MAX_POLICY as u64).collect(),
    )
    .await
    {
        Ok(Ok(body)) => body.to_bytes(),
        _ => return Err(StatusCode::BAD_REQUEST),
    };
    serde_json::from_slice(&body).map_err(|_| StatusCode::BAD_REQUEST)
}

fn empty(status: StatusCode, close: bool) -> Response<Body> {
    let mut response = Response::new(
        Full::new(Bytes::new())
            .map_err(|never| match never {})
            .boxed_unsync(),
    );
    *response.status_mut() = status;
    response
        .headers_mut()
        .insert(CONTENT_LENGTH, "0".parse().unwrap());
    if close {
        response
            .headers_mut()
            .insert(CONNECTION, "close".parse().unwrap());
    }
    response
}

fn declared_length(headers: &HeaderMap) -> Result<Option<u64>, BoxError> {
    if headers.get_all(CONTENT_LENGTH).iter().count() > 1 {
        return Err("Duplicate content length".into());
    }
    headers
        .get(CONTENT_LENGTH)
        .map(|value| {
            let value = value.to_str()?;
            if value.is_empty() || !value.bytes().all(|b| b.is_ascii_digit()) {
                return Err("Invalid content length".into());
            }
            Ok(value.parse()?)
        })
        .transpose()
}

fn validate_headers(headers: &HeaderMap, max_body: u64) -> Result<(), BoxError> {
    for name in [
        "host",
        "authorization",
        "content-length",
        "transfer-encoding",
    ] {
        if headers.get_all(name).iter().count() > 1 {
            return Err("Duplicate framing or capability header".into());
        }
    }
    let length = declared_length(headers)?;
    if length.is_some_and(|length| length > max_body) {
        return Err("Request body exceeds limit".into());
    }
    if let Some(transfer) = headers.get(TRANSFER_ENCODING)
        && (length.is_some() || !transfer.as_bytes().eq_ignore_ascii_case(b"chunked"))
    {
        return Err("Ambiguous request framing".into());
    }
    if headers.contains_key("trailer") || headers.contains_key("upgrade") {
        return Err("Unsupported request framing".into());
    }
    Ok(())
}

fn strip_hop_headers(headers: &mut HeaderMap) {
    let nominated: Vec<_> = headers
        .get_all(CONNECTION)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .map(|value| value.trim().to_owned())
        .collect();
    for name in nominated {
        headers.remove(name);
    }
    for name in [
        "connection",
        "proxy-connection",
        "keep-alive",
        "proxy-authenticate",
        "proxy-authorization",
        "te",
        "trailer",
        "transfer-encoding",
        "upgrade",
    ] {
        headers.remove(name);
    }
}

fn bounded<B>(body: B, max: u64) -> Body
where
    B: http_body::Body<Data = Bytes> + Send + Unpin + 'static,
    B::Error: Into<BoxError>,
{
    if body.is_end_stream() {
        return Full::new(Bytes::new())
            .map_err(|never| match never {})
            .boxed_unsync();
    }
    let frames = stream::try_unfold((body, 0_u64), move |(mut body, total)| async move {
        match timeout(IDLE, body.frame()).await? {
            None => Ok(None),
            Some(Err(error)) => Err(error.into()),
            Some(Ok(frame)) => {
                if frame.is_trailers() {
                    return Err("HTTP trailers are unsupported".into());
                }
                let data = frame.into_data().map_err(|_| "Unsupported body frame")?;
                let total = total
                    .checked_add(data.len() as u64)
                    .ok_or("Body exceeds limit")?;
                if total > max {
                    return Err("Body exceeds limit".into());
                }
                Ok(Some((Frame::data(data), (body, total))))
            }
        }
    });
    StreamBody::new(frames).boxed_unsync()
}

async fn tunnel<A, B>(mut client: A, mut upstream: B, limit: u64) -> io::Result<()>
where
    A: AsyncRead + AsyncWrite + Unpin,
    B: AsyncRead + AsyncWrite + Unpin,
{
    let mut client_buf = [0_u8; 16384];
    let mut upstream_buf = [0_u8; 16384];
    let mut total = 0_u64;
    loop {
        tokio::select! {
            read = client.read(&mut client_buf) => {
                let count = read?; if count == 0 { return Ok(()); }
                total += count as u64; if total > limit { return Err(io::Error::other("Tunnel exceeds limit")); }
                timeout(IDLE, upstream.write_all(&client_buf[..count])).await??;
            },
            read = upstream.read(&mut upstream_buf) => {
                let count = read?; if count == 0 { return Ok(()); }
                total += count as u64; if total > limit { return Err(io::Error::other("Tunnel exceeds limit")); }
                timeout(IDLE, client.write_all(&upstream_buf[..count])).await??;
            },
            _ = sleep(IDLE) => return Err(io::Error::new(io::ErrorKind::TimedOut, "Tunnel idle timeout")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gateway::MAX_BODY;
    use serde_json::json;
    use std::sync::atomic::AtomicUsize;
    use tokio::net::{TcpListener, UnixListener, UnixStream};

    fn policy_data(origin: &str) -> PolicyData {
        PolicyData {
            callback_url: "http://callback:8080".into(),
            object_store_url: origin.into(),
            app_id: "app".into(),
            run_id: "run".into(),
            executor_jwt: "jwt".into(),
            deadline: now() + 60.0,
            buckets: vec!["bucket".into()],
            allowed_https_hosts: vec![],
            object_store_tls_gateway: false,
            channel_nats_url: None,
        }
    }

    async fn raw<I: AsyncRead + AsyncWrite + Unpin>(mut stream: I, request: &str) -> String {
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut response = Vec::new();
        timeout(Duration::from_secs(3), stream.read_to_end(&mut response))
            .await
            .unwrap()
            .unwrap();
        String::from_utf8(response).unwrap()
    }

    async fn control(gateway: Arc<Gateway>) -> (std::net::SocketAddr, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let task = tokio::spawn(async move {
            loop {
                let (stream, _) = listener.accept().await.unwrap();
                tokio::spawn(
                    gateway
                        .clone()
                        .serve_control(stream, Arc::new("g".repeat(64)), 3600),
                );
            }
        });
        (address, task)
    }

    async fn post(
        address: std::net::SocketAddr,
        path: &str,
        token: &str,
        body: &serde_json::Value,
    ) -> String {
        let body = body.to_string();
        let request = format!(
            "POST {path} HTTP/1.1\r\nHost: {address}\r\nX-Gateway-Token: {token}\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        raw(TcpStream::connect(address).await.unwrap(), &request).await
    }

    #[test]
    fn framing_and_hop_headers_cannot_change_authority() {
        let mut headers = HeaderMap::new();
        headers.insert(CONTENT_LENGTH, "3".parse().unwrap());
        headers.insert(TRANSFER_ENCODING, "chunked".parse().unwrap());
        assert!(validate_headers(&headers, MAX_BODY).is_err());
        headers.remove(TRANSFER_ENCODING);
        headers.append("authorization", "a".parse().unwrap());
        headers.append("authorization", "b".parse().unwrap());
        assert!(validate_headers(&headers, MAX_BODY).is_err());
        headers.clear();
        headers.insert(CONNECTION, "keep-alive, X-Private".parse().unwrap());
        headers.insert("x-private", "secret".parse().unwrap());
        headers.insert("x-public", "ok".parse().unwrap());
        strip_hop_headers(&mut headers);
        assert!(!headers.contains_key("x-private"));
        assert!(headers.contains_key("x-public"));
    }

    #[tokio::test]
    async fn streaming_body_limits_count_all_frames_and_reject_trailers() {
        let chunks = || {
            StreamBody::new(stream::iter([
                Ok::<_, Infallible>(Frame::data(Bytes::from_static(b"ab"))),
                Ok(Frame::data(Bytes::from_static(b"cd"))),
            ]))
        };
        assert!(bounded(chunks(), 3).collect().await.is_err());
        assert_eq!(
            bounded(chunks(), 4).collect().await.unwrap().to_bytes(),
            "abcd"
        );
        let trailers = StreamBody::new(stream::iter([
            Ok::<_, Infallible>(Frame::data(Bytes::from_static(b"a"))),
            Ok(Frame::trailers(HeaderMap::new())),
        ]));
        assert!(bounded(trailers, 10).collect().await.is_err());
    }

    #[tokio::test]
    async fn a_tunnel_closes_once_both_directions_pass_its_limit() {
        let (client, mut client_end) = tokio::io::duplex(1 << 16);
        let (upstream, mut upstream_end) = tokio::io::duplex(1 << 16);
        let relay = tokio::spawn(tunnel(client, upstream, 1000));
        client_end.write_all(&[1; 400]).await.unwrap();
        upstream_end.read_exact(&mut [0; 400]).await.unwrap();
        upstream_end.write_all(&[2; 600]).await.unwrap();
        client_end.read_exact(&mut [0; 600]).await.unwrap();
        upstream_end.write_all(&[3; 1]).await.unwrap();
        assert!(relay.await.unwrap().is_err());
    }

    #[tokio::test]
    async fn revoke_before_assignment_is_permanent() {
        let gateway = Gateway::new().unwrap();
        assert!(gateway.active_policy().is_err());
        gateway.revoke();
        let data = PolicyData {
            callback_url: "http://callback:8080".into(),
            object_store_url: "http://objects:9000".into(),
            app_id: "app".into(),
            run_id: "run".into(),
            executor_jwt: "jwt".into(),
            deadline: now() + 60.0,
            buckets: vec!["bucket".into()],
            allowed_https_hosts: vec![],
            object_store_tls_gateway: false,
            channel_nats_url: None,
        };
        assert!(gateway.assign(Policy::new(data).unwrap()).is_err());
        assert!(gateway.active_policy().is_err());
    }

    #[tokio::test]
    async fn execution_deadline_revokes_policy_and_drops_idle_pool() {
        let gateway = Gateway::new().unwrap();
        let mut data = policy_data("http://objects:9000");
        data.deadline = now() + 0.05;
        gateway.assign(Policy::new(data).unwrap()).unwrap();
        timeout(Duration::from_secs(1), gateway.revoked.cancelled())
            .await
            .unwrap();
        assert!(gateway.active_policy().is_err());
        assert!(gateway.client.lock().unwrap().is_none());
    }

    #[tokio::test]
    async fn real_unix_proxy_reuses_upstream_without_granting_admin_access() {
        let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", upstream.local_addr().unwrap());
        let connections = Arc::new(AtomicUsize::new(0));
        let count = connections.clone();
        let upstream_task = tokio::spawn(async move {
            loop {
                let (stream, _) = upstream.accept().await.unwrap();
                count.fetch_add(1, Ordering::Relaxed);
                tokio::spawn(async move {
                    let _ = http1::Builder::new()
                        .serve_connection(
                            TokioIo::new(stream),
                            service_fn(|request: Request<Incoming>| async move {
                                assert!(!request.headers().contains_key("x-strip"));
                                assert!(
                                    !request.headers().contains_key(TRANSFER_ENCODING),
                                    "An empty GET must stay empty"
                                );
                                let response =
                                    Response::new(Full::new(Bytes::from_static(b"object")));
                                Ok::<_, Infallible>(response)
                            }),
                        )
                        .await;
                });
            }
        });
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("proxy.sock");
        let listener = UnixListener::bind(&path).unwrap();
        let gateway = Gateway::new().unwrap();
        gateway
            .assign(Policy::new(policy_data(&origin)).unwrap())
            .unwrap();
        let gateway_task = tokio::spawn(async move {
            loop {
                let (stream, _) = listener.accept().await.unwrap();
                let permit = gateway.connections.clone().acquire_owned().await.unwrap();
                tokio::spawn(gateway.clone().serve_proxy(
                    stream,
                    Entry::Data(permit),
                    Binding::Assigned,
                ));
            }
        });
        for (path_part, status) in [
            ("/bucket/key", "200"),
            ("/bucket/second", "200"),
            ("/?Action=AssumeRole", "403"),
            ("/bucket?policy", "403"),
            ("/private/key", "403"),
        ] {
            let request = format!(
                "GET {origin}{path_part} HTTP/1.1\r\nHost: {}\r\nConnection: close, X-Strip\r\nX-Strip: private\r\n\r\n",
                origin.trim_start_matches("http://")
            );
            let response = raw(UnixStream::connect(&path).await.unwrap(), &request).await;
            assert!(
                response.starts_with(&format!("HTTP/1.1 {status}")),
                "{response}"
            );
            if status == "200" {
                assert!(response.contains("object"));
            }
        }
        assert_eq!(
            connections.load(Ordering::Relaxed),
            1,
            "Fully consumed responses should return their connection to this run's pool"
        );
        gateway_task.abort();
        upstream_task.abort();
    }

    async fn read_head<I: AsyncRead + Unpin>(client: &mut I) -> String {
        let mut response = vec![];
        timeout(Duration::from_secs(3), async {
            loop {
                response.push(client.read_u8().await.unwrap());
                if response.ends_with(b"\r\n\r\n") {
                    break;
                }
            }
        })
        .await
        .unwrap();
        String::from_utf8(response).unwrap()
    }

    async fn closed(client: &mut TcpStream) -> bool {
        let mut byte = [0; 1];
        timeout(Duration::from_secs(3), client.read(&mut byte))
            .await
            .unwrap()
            .unwrap_or(0)
            == 0
    }

    fn preamble(token: &str) -> Vec<u8> {
        [PREAMBLE, token.as_bytes(), b"\n"].concat()
    }

    #[tokio::test]
    async fn real_tcp_gateway_binds_connections_to_their_run_and_releases_one_run() {
        let gateway = Gateway::new().unwrap();
        let (control_address, control_task) = control(gateway.clone()).await;
        let proxy_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let proxy_address = proxy_listener.local_addr().unwrap();
        let service = gateway.clone();
        let proxy_task = tokio::spawn(async move {
            loop {
                let (stream, _) = proxy_listener.accept().await.unwrap();
                let permit = service.connections.clone().acquire_owned().await.unwrap();
                tokio::spawn(service.clone().serve_proxy(
                    stream,
                    Entry::Data(permit),
                    Binding::Preamble,
                ));
            }
        });
        let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let upstream_address = upstream.local_addr().unwrap();
        let grant = |run: &str, app: &str, token: &str| {
            let mut data = policy_data(&format!("https://{upstream_address}"));
            data.object_store_tls_gateway = true;
            data.run_id = run.into();
            data.app_id = app.into();
            json!({"policy": data, "proxy_token": token})
        };
        let (first, second) = ("a".repeat(64), "b".repeat(64));
        let control_token = "g".repeat(64);
        let configure = |body: serde_json::Value, token: String| async move {
            post(control_address, "/configure", &token, &body).await
        };
        assert!(
            configure(grant("run-a", "app", &first), "wrong".into())
                .await
                .starts_with("HTTP/1.1 403")
        );
        assert!(
            configure(grant("run-a", "app", &first), control_token.clone())
                .await
                .starts_with("HTTP/1.1 204")
        );
        assert!(
            configure(grant("run-a", "app", &second), control_token.clone())
                .await
                .starts_with("HTTP/1.1 409"),
            "One grant per run"
        );
        assert!(
            configure(grant("run-x", "other-app", &second), control_token.clone())
                .await
                .starts_with("HTTP/1.1 409"),
            "A slot's gateway serves one app"
        );
        assert!(
            configure(grant("run-b", "app", "short"), control_token.clone())
                .await
                .starts_with("HTTP/1.1 400")
        );
        let ahead = |run: &str, seconds: f64| {
            let mut body = grant(run, "app", &"d".repeat(64));
            body["policy"]["deadline"] = json!(now() + 3600.0 + seconds);
            body
        };
        assert!(
            configure(ahead("run-far", 600.0), control_token.clone())
                .await
                .starts_with("HTTP/1.1 400"),
            "A deadline beyond the execution budget is refused"
        );
        assert!(
            configure(ahead("run-skew", 2.0), control_token.clone())
                .await
                .starts_with("HTTP/1.1 204"),
            "A manager clock slightly ahead of this node still grants the full budget"
        );
        assert!(
            post(
                control_address,
                "/release",
                &control_token,
                &json!({"run_id": "run-skew"})
            )
            .await
            .starts_with("HTTP/1.1 204")
        );
        assert!(
            configure(grant("run-b", "app", &second), control_token.clone())
                .await
                .starts_with("HTTP/1.1 204")
        );

        for opening in [
            preamble(&"c".repeat(64)),
            vec![b'x'; preamble(&first).len()],
        ] {
            let mut client = TcpStream::connect(proxy_address).await.unwrap();
            client.write_all(&opening).await.unwrap();
            assert!(closed(&mut client).await, "Unknown runs reach no policy");
        }

        let tunnel = |token: String| async move {
            let mut client = TcpStream::connect(proxy_address).await.unwrap();
            client.write_all(&preamble(&token)).await.unwrap();
            client
                .write_all(
                    format!(
                        "CONNECT {upstream_address} HTTP/1.1\r\nHost: {upstream_address}\r\n\r\n"
                    )
                    .as_bytes(),
                )
                .await
                .unwrap();
            client
        };
        let mut run_a = tunnel(first.clone()).await;
        let (_peer_a, _) = timeout(Duration::from_secs(3), upstream.accept())
            .await
            .unwrap()
            .unwrap();
        assert!(read_head(&mut run_a).await.starts_with("HTTP/1.1 200"));
        let mut run_b = tunnel(second.clone()).await;
        let (mut peer_b, _) = timeout(Duration::from_secs(3), upstream.accept())
            .await
            .unwrap()
            .unwrap();
        assert!(read_head(&mut run_b).await.starts_with("HTTP/1.1 200"));

        assert!(
            post(
                control_address,
                "/release",
                &control_token,
                &json!({"run_id": "run-a"})
            )
            .await
            .starts_with("HTTP/1.1 204")
        );
        assert!(closed(&mut run_a).await, "Release closes the run's tunnels");
        run_b.write_all(b"ping").await.unwrap();
        let mut ping = [0; 4];
        timeout(Duration::from_secs(3), peer_b.read_exact(&mut ping))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(&ping, b"ping", "Other runs keep their tunnels");
        assert!(
            configure(
                grant("run-a", "app", &"d".repeat(64)),
                control_token.clone()
            )
            .await
            .starts_with("HTTP/1.1 409"),
            "A released run cannot be granted again"
        );

        assert!(
            post(control_address, "/revoke", &control_token, &json!({}))
                .await
                .starts_with("HTTP/1.1 200")
        );
        assert!(closed(&mut run_b).await);
        assert!(
            configure(
                grant("run-c", "app", &"e".repeat(64)),
                control_token.clone()
            )
            .await
            .starts_with("HTTP/1.1 409")
        );
        proxy_task.abort();
        control_task.abort();
    }
    async fn serve_listener(gateway: Arc<Gateway>, listener: TcpListener) {
        loop {
            let (stream, _) = listener.accept().await.unwrap();
            if let Some(entry) = gateway.enter() {
                tokio::spawn(
                    gateway
                        .clone()
                        .serve_proxy(stream, entry, Binding::Preamble),
                );
            }
        }
    }

    async fn upstream_ok() -> (String, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let task = tokio::spawn(async move {
            loop {
                let (stream, _) = listener.accept().await.unwrap();
                tokio::spawn(async move {
                    let _ = http1::Builder::new()
                        .serve_connection(
                            TokioIo::new(stream),
                            service_fn(|_: Request<Incoming>| async {
                                Ok::<_, Infallible>(Response::new(Full::new(Bytes::from_static(
                                    b"ok",
                                ))))
                            }),
                        )
                        .await;
                });
            }
        });
        (origin, task)
    }

    async fn until(condition: impl Fn() -> bool) {
        timeout(Duration::from_secs(3), async {
            while !condition() {
                sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn callback_origin_has_its_own_connection_budget() {
        let (callback, callback_task) = upstream_ok().await;
        let (storage, storage_task) = upstream_ok().await;
        let gateway = Gateway::new().unwrap();
        let token = "a".repeat(64);
        let mut data = policy_data(&storage);
        data.callback_url = callback.clone();
        gateway.add_run(&token, Policy::new(data).unwrap()).unwrap();
        let run = gateway.run_for(token.as_bytes()).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(serve_listener(gateway.clone(), listener));

        let mut data_connections = vec![];
        for _ in 0..RUN_CONNECTIONS {
            let mut client = TcpStream::connect(address).await.unwrap();
            client.write_all(&preamble(&token)).await.unwrap();
            data_connections.push(client);
        }
        until(|| run.connections.available_permits() == 0).await;

        let get = |origin: &str, path: &str| {
            format!(
                "GET {origin}{path} HTTP/1.1\r\nHost: {}\r\n\r\n",
                origin.trim_start_matches("http://")
            )
        };
        let opening = preamble(&token);
        let open = |request: String| {
            let opening = opening.clone();
            async move {
                let mut client = TcpStream::connect(address).await.unwrap();
                client.write_all(&opening).await.unwrap();
                raw(client, &request).await
            }
        };
        let jwks = "/api/v1/execution/.well-known/jwks.json";
        let response = open(get(&callback, jwks)).await;
        assert!(response.starts_with("HTTP/1.1 200"), "{response}");
        let response = open(get(&storage, "/bucket/key")).await;
        assert!(
            response.starts_with("HTTP/1.1 503"),
            "Data requests cannot use control permits: {response}"
        );
        until(|| run.control.available_permits() == CONTROL_CONNECTIONS).await;

        let mut control_connections = vec![];
        for _ in 0..CONTROL_CONNECTIONS {
            let mut client = TcpStream::connect(address).await.unwrap();
            client.write_all(&preamble(&token)).await.unwrap();
            control_connections.push(client);
        }
        until(|| run.control.available_permits() == 0).await;
        let mut extra = TcpStream::connect(address).await.unwrap();
        extra.write_all(&preamble(&token)).await.unwrap();
        assert!(
            closed(&mut extra).await,
            "Control permits are bounded per run"
        );
        assert_eq!(run.connections.available_permits(), 0);

        drop(control_connections);
        until(|| run.control.available_permits() == CONTROL_CONNECTIONS).await;
        let response = open(get(&callback, jwks)).await;
        assert!(response.starts_with("HTTP/1.1 200"), "{response}");

        drop(data_connections);
        server.abort();
        callback_task.abort();
        storage_task.abort();
    }

    #[tokio::test]
    async fn control_budget_is_separate_per_run() {
        let gateway = Gateway::new().unwrap();
        let (first, second) = ("a".repeat(64), "b".repeat(64));
        for (run, token) in [("run-a", &first), ("run-b", &second)] {
            let mut data = policy_data("http://objects:9000");
            data.run_id = run.into();
            gateway.add_run(token, Policy::new(data).unwrap()).unwrap();
        }
        let (a, b) = (
            gateway.run_for(first.as_bytes()).unwrap(),
            gateway.run_for(second.as_bytes()).unwrap(),
        );
        let held: Vec<_> = (0..CONTROL_CONNECTIONS)
            .map(|_| gateway.admit(&a, control_entry(&gateway)).unwrap())
            .collect();
        assert!(held.iter().all(|admission| admission.control));
        assert!(gateway.admit(&a, control_entry(&gateway)).is_none());
        assert!(gateway.admit(&b, control_entry(&gateway)).unwrap().control);
    }

    fn control_entry(gateway: &Gateway) -> Entry {
        Entry::Control(gateway.controls.clone().try_acquire_owned().unwrap())
    }

    #[test]
    fn connections_beyond_both_gateway_budgets_are_dropped_unread() {
        let gateway = Gateway::with_capacity(16).unwrap();
        let held: Vec<_> = std::iter::from_fn(|| gateway.enter()).collect();
        assert_eq!(held.len(), 16 + MAX_RUNS * CONTROL_CONNECTIONS);
        assert!(
            held[..16]
                .iter()
                .all(|entry| matches!(entry, Entry::Data(_)))
        );
        assert!(gateway.enter().is_none());
    }
}
