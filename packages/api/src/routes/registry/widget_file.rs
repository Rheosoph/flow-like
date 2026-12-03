//! Widget bundle files, served from storage without holding one in memory.
//!
//! A published version keeps each bundle file as an object under
//! `widget-assets/` next to the `.flwb` it was unpacked from. A file is
//! relayed from its object chunk by chunk, whole or as the byte range the
//! request asks for. When the object is missing, the file is read from the
//! `.flwb` through ranged requests: the ZIP directory once per bundle, then
//! the one entry. A path the bundle does not have costs no download of it.

use crate::error::ApiError;
use axum::BoxError;
use axum::body::Body;
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::response::Response;
use bytes::{Bytes, BytesMut};
use flow_like_storage::files::bounded::read_object;
use flow_like_storage::object_store::{GetOptions, ObjectStore, ObjectStoreExt, path::Path};
use flow_like_types::tokio::{
    runtime::Handle,
    sync::{mpsc, oneshot},
    task::spawn_blocking,
};
use flow_like_wasm_schema::sha256_hex;
use flow_like_wasm_schema::widget_bundle::{
    MAX_WIDGET_BUNDLE_ENTRY_BYTES, WidgetBundleManifest, WidgetBundleReader,
};
use flow_like_wasm_schema::widget_range::WantedRange;
use futures::{Stream, stream};
use hyper::body::{Body as HttpBody, Frame, SizeHint};
use pin_project_lite::pin_project;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::ops::Range;
use std::pin::Pin;
use std::sync::{Arc, LazyLock};
use std::task::{Context, Poll, ready};
use std::time::Duration;

/// The end of a bundle that is fetched at once. The ZIP directory of all but
/// huge bundles lies in it.
const TAIL_BYTES: u64 = 1024 * 1024;
/// A ZIP directory that starts before the tail is kept with it up to this size.
const MAX_DIRECTORY_BYTES: u64 = 32 * 1024 * 1024;
/// The first ranged read of an entry. Reads that follow one another double
/// up to [`MAX_WINDOW_BYTES`].
const MIN_WINDOW_BYTES: u64 = 256 * 1024;
const MAX_WINDOW_BYTES: u64 = 8 * 1024 * 1024;
/// Chunks of a bundled entry that may wait for the client.
const ENTRY_CHUNKS: usize = 4;
const INDEX_CACHE_BYTES: u64 = 64 * 1024 * 1024;

/// What is kept of a stored bundle between requests: the bytes its ZIP
/// directory lies in and its `bundle.json`.
struct BundleIndex {
    size: u64,
    tail_start: u64,
    tail: Bytes,
    manifest: WidgetBundleManifest,
}

/// By bundle hash: the index is a function of the bundle's bytes alone.
static BUNDLE_INDEXES: LazyLock<moka::sync::Cache<String, Arc<BundleIndex>>> =
    LazyLock::new(|| {
        moka::sync::Cache::builder()
            .max_capacity(INDEX_CACHE_BYTES)
            .weigher(|_, index: &Arc<BundleIndex>| {
                u32::try_from(index.tail.len()).unwrap_or(u32::MAX).max(1)
            })
            .time_to_idle(Duration::from_secs(15 * 60))
            .build()
    });

/// Blocking, seekable reads of one stored object through ranged requests, as
/// the ZIP reader needs them. Only for blocking threads.
struct RangedObject {
    store: Arc<dyn ObjectStore>,
    location: Path,
    size: u64,
    position: u64,
    tail_start: u64,
    tail: Bytes,
    window_start: u64,
    window: Bytes,
    next_window: u64,
    runtime: Handle,
}

impl RangedObject {
    fn fetch(&self, range: Range<u64>) -> io::Result<Bytes> {
        self.runtime
            .block_on(self.store.get_range(&self.location, range))
            .map_err(io::Error::other)
    }
}

impl Read for RangedObject {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if buffer.is_empty() || self.position >= self.size {
            return Ok(0);
        }
        let (start, bytes) = if self.position >= self.tail_start {
            (self.tail_start, &self.tail)
        } else {
            let window_end = self.window_start + self.window.len() as u64;
            if self.position < self.window_start || self.position >= window_end {
                let follows = !self.window.is_empty() && self.position == window_end;
                self.next_window = if follows {
                    (self.next_window * 2).min(MAX_WINDOW_BYTES)
                } else {
                    MIN_WINDOW_BYTES
                };
                let end = (self.position + self.next_window).min(self.tail_start);
                self.window = self.fetch(self.position..end)?;
                self.window_start = self.position;
            }
            (self.window_start, &self.window)
        };
        let offset = (self.position - start) as usize;
        let count = buffer.len().min(bytes.len().saturating_sub(offset));
        if count == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        buffer[..count].copy_from_slice(&bytes[offset..offset + count]);
        self.position += count as u64;
        Ok(count)
    }
}

impl Seek for RangedObject {
    fn seek(&mut self, target: SeekFrom) -> io::Result<u64> {
        let position = match target {
            SeekFrom::Start(offset) => Some(offset),
            SeekFrom::End(delta) => self.size.checked_add_signed(delta),
            SeekFrom::Current(delta) => self.position.checked_add_signed(delta),
        };
        self.position = position.ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "seek before the start of the stored bundle",
            )
        })?;
        Ok(self.position)
    }
}

pin_project! {
    /// A body of exactly `remaining` bytes relayed from `stream`. It reports
    /// its exact length, and a stream that ends early or runs over ends in an
    /// error instead of a short body: once the response is compressed, nothing
    /// else tells a client that a file it will cache for a year was cut.
    struct SizedBody<S> {
        #[pin]
        stream: S,
        remaining: u64,
    }
}

impl<S, E> HttpBody for SizedBody<S>
where
    S: Stream<Item = Result<Bytes, E>>,
    E: Into<BoxError>,
{
    type Data = Bytes;
    type Error = BoxError;

    fn poll_frame(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, BoxError>>> {
        let mut this = self.project();
        loop {
            if *this.remaining == 0 {
                return Poll::Ready(None);
            }
            return Poll::Ready(Some(match ready!(this.stream.as_mut().poll_next(cx)) {
                Some(Ok(chunk)) if chunk.is_empty() => continue,
                Some(Ok(chunk)) if chunk.len() as u64 > *this.remaining => Err(format!(
                    "Widget file is {} bytes longer than its storage reported",
                    chunk.len() as u64 - *this.remaining
                )
                .into()),
                Some(Ok(chunk)) => {
                    *this.remaining -= chunk.len() as u64;
                    Ok(Frame::data(chunk))
                }
                Some(Err(error)) => Err(error.into()),
                None => Err(format!(
                    "Widget file ended {} bytes before its length",
                    *this.remaining
                )
                .into()),
            }));
        }
    }

    fn is_end_stream(&self) -> bool {
        self.remaining == 0
    }

    fn size_hint(&self) -> SizeHint {
        SizeHint::with_exact(self.remaining)
    }
}

fn sized<S, E>(stream: S, length: u64) -> Body
where
    S: Stream<Item = Result<Bytes, E>> + Send + 'static,
    E: Into<BoxError> + 'static,
{
    Body::new(SizedBody {
        stream,
        remaining: length,
    })
}

/// The single byte range of a request. A range under an `If-Range` that
/// names another file reads as no range, which answers with the whole file.
fn wanted_range(headers: &HeaderMap, etag: &str) -> Option<WantedRange> {
    let value = headers.get(header::RANGE)?.to_str().ok()?;
    if let Some(condition) = headers.get(header::IF_RANGE)
        && condition.to_str().ok()?.trim() != etag
    {
        return None;
    }
    WantedRange::parse(value)
}

/// Whether the client already holds the file `etag` names.
fn is_current(headers: &HeaderMap, etag: &str) -> bool {
    headers
        .get_all(header::IF_NONE_MATCH)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .map(str::trim)
        .any(|candidate| candidate == "*" || candidate.trim_start_matches("W/") == etag)
}

fn answer(status: StatusCode, etag: &str, length: Option<u64>, body: Body) -> Response {
    let mut response = Response::new(body);
    *response.status_mut() = status;
    let headers = response.headers_mut();
    if let Ok(etag) = HeaderValue::from_str(etag) {
        headers.insert(header::ETAG, etag);
    }
    if let Some(length) = length {
        headers.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
        headers.insert(header::CONTENT_LENGTH, HeaderValue::from(length));
    }
    response
}

fn with_content_range(mut response: Response, range: String) -> Response {
    if let Ok(range) = HeaderValue::from_str(&range) {
        response.headers_mut().insert(header::CONTENT_RANGE, range);
    }
    response
}

fn whole(etag: &str, size: u64, body: Body) -> Response {
    answer(StatusCode::OK, etag, Some(size), body)
}

fn partial(etag: &str, range: &Range<u64>, size: u64, body: Body) -> Response {
    with_content_range(
        answer(
            StatusCode::PARTIAL_CONTENT,
            etag,
            Some(range.end - range.start),
            body,
        ),
        format!("bytes {}-{}/{size}", range.start, range.end - 1),
    )
}

fn unsatisfiable(etag: &str, size: u64) -> Response {
    with_content_range(
        answer(StatusCode::RANGE_NOT_SATISFIABLE, etag, None, Body::empty()),
        format!("bytes */{size}"),
    )
}

fn not_found(path: &str) -> ApiError {
    ApiError::not_found(format!("Widget asset not found: {}", path))
}

/// What the reader of a bundled entry sends once its size is known. Dropping
/// the sender asks for nothing.
enum EntryPlan {
    Whole,
    Part(Range<u64>),
}

struct BundledEntry {
    size: u64,
    plan: oneshot::Sender<EntryPlan>,
    chunks: mpsc::Receiver<io::Result<Bytes>>,
}

impl BundledEntry {
    fn body(self, plan: EntryPlan, length: u64) -> Body {
        let mut chunks = self.chunks;
        let _ = self.plan.send(plan);
        sized(stream::poll_fn(move |cx| chunks.poll_recv(cx)), length)
    }
}

type OpenedEntry = flow_like_types::Result<Option<(u64, oneshot::Sender<EntryPlan>)>>;

/// Hands the bytes of one entry to the response body as they are read. The
/// last chunk is held back until the copy has ended: a whole entry is checked
/// against its hash only then, and a body that already had all its bytes
/// could no longer fail.
struct ChunkSink {
    chunks: mpsc::Sender<io::Result<Bytes>>,
    whole: bool,
    skip: u64,
    take: u64,
    held: Option<Bytes>,
}

impl ChunkSink {
    fn new(chunks: mpsc::Sender<io::Result<Bytes>>, plan: &EntryPlan) -> Self {
        let (whole, skip, take) = match plan {
            EntryPlan::Whole => (true, 0, u64::MAX),
            EntryPlan::Part(range) => (false, range.start, range.end - range.start),
        };
        Self {
            chunks,
            whole,
            skip,
            take,
            held: None,
        }
    }

    fn finish(mut self, copied: flow_like_types::Result<()>) {
        let delivered = if self.whole {
            copied.is_ok()
        } else {
            self.take == 0
        };
        let last = if delivered {
            self.held.take().map(Ok)
        } else {
            Some(Err(match copied {
                Err(error) => io::Error::other(format!("{error:#}")),
                Ok(()) => io::ErrorKind::UnexpectedEof.into(),
            }))
        };
        if let Some(last) = last {
            let _ = self.chunks.blocking_send(last);
        }
    }
}

impl Write for ChunkSink {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        if self.take == 0 {
            return Err(io::Error::other("the requested range is complete"));
        }
        let skipped = self.skip.min(buffer.len() as u64) as usize;
        self.skip -= skipped as u64;
        let kept = self.take.min((buffer.len() - skipped) as u64) as usize;
        if kept > 0 {
            self.take -= kept as u64;
            let chunk = Bytes::copy_from_slice(&buffer[skipped..skipped + kept]);
            if let Some(previous) = self.held.replace(chunk) {
                self.chunks
                    .blocking_send(Ok(previous))
                    .map_err(|_| io::Error::from(io::ErrorKind::BrokenPipe))?;
            }
        }
        Ok(buffer.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Runs on a blocking thread: reports the entry, waits for what the request
/// wants of it and sends that.
fn send_bundled_entry(
    object: RangedObject,
    manifest: WidgetBundleManifest,
    path: String,
    opened: oneshot::Sender<OpenedEntry>,
    chunks: mpsc::Sender<io::Result<Bytes>>,
) {
    let mut reader = match WidgetBundleReader::reopen_stored(object, manifest) {
        Ok(reader) => reader,
        Err(error) => {
            let _ = opened.send(Err(error));
            return;
        }
    };
    if !reader.contains(&path) {
        let _ = opened.send(Ok(None));
        return;
    }
    let size = match reader.entry_size(&path) {
        Ok(size) if size <= MAX_WIDGET_BUNDLE_ENTRY_BYTES => size,
        Ok(size) => {
            tracing::warn!(%path, size, "Widget bundle entry is larger than the entry limit");
            let _ = opened.send(Ok(None));
            return;
        }
        Err(error) => {
            let _ = opened.send(Err(error));
            return;
        }
    };
    let (plan, wanted) = oneshot::channel();
    if opened.send(Ok(Some((size, plan)))).is_err() {
        return;
    }
    let Ok(plan) = wanted.blocking_recv() else {
        return;
    };
    let mut sink = ChunkSink::new(chunks, &plan);
    let copied = match plan {
        EntryPlan::Whole => reader.copy_entry(&path, &mut sink).map(drop),
        EntryPlan::Part(_) => reader.copy_entry_raw(&path, &mut sink).map(drop),
    };
    sink.finish(copied);
}

/// The stored widget files of one package version.
#[derive(Clone)]
pub struct WidgetFiles {
    store: Arc<dyn ObjectStore>,
    unpacked: Path,
    bundle: Path,
    bundle_hash: String,
}

impl WidgetFiles {
    /// `unpacked` is the prefix the bundle's files were unpacked under and
    /// `bundle` the stored `.flwb`, whose bytes hash to `bundle_hash`.
    pub fn new(
        store: Arc<dyn ObjectStore>,
        unpacked: Path,
        bundle: Path,
        bundle_hash: impl Into<String>,
    ) -> Self {
        Self {
            store,
            unpacked,
            bundle,
            bundle_hash: bundle_hash.into(),
        }
    }

    fn object(&self, path: &str) -> Path {
        path.split('/')
            .filter(|segment| !segment.is_empty())
            .fold(self.unpacked.clone(), |object, segment| {
                object.join(segment)
            })
    }

    /// A version never changes its bundle, so the bundle hash and the path
    /// name one file's bytes for good.
    fn etag(&self, path: &str) -> String {
        let digest = sha256_hex(format!("{}\n{}", self.bundle_hash, path).as_bytes());
        format!("\"{}\"", &digest[..32])
    }

    /// A reader of the stored bundle that already holds its last bytes.
    fn ranged(&self, size: u64, tail_start: u64, tail: Bytes) -> RangedObject {
        RangedObject {
            store: self.store.clone(),
            location: self.bundle.clone(),
            size,
            position: 0,
            tail_start,
            tail,
            window_start: 0,
            window: Bytes::new(),
            next_window: MIN_WINDOW_BYTES,
            runtime: Handle::current(),
        }
    }

    async fn index(&self) -> flow_like_types::Result<Arc<BundleIndex>> {
        if let Some(index) = BUNDLE_INDEXES.get(&self.bundle_hash) {
            return Ok(index);
        }
        let size = self.store.head(&self.bundle).await?.size;
        if size == 0 {
            flow_like_types::bail!("The stored widget bundle is empty");
        }
        let mut tail_start = size.saturating_sub(TAIL_BYTES);
        let mut tail = self.store.get_range(&self.bundle, tail_start..size).await?;
        let object = self.ranged(size, tail_start, tail.clone());
        let (directory, manifest) = spawn_blocking(move || {
            let reader = WidgetBundleReader::open_stored(object)?;
            flow_like_types::Ok((reader.directory_start(), reader.manifest().clone()))
        })
        .await??;
        if directory < tail_start && size - directory <= MAX_DIRECTORY_BYTES {
            let front = self
                .store
                .get_range(&self.bundle, directory..tail_start)
                .await?;
            let mut joined = BytesMut::with_capacity(front.len() + tail.len());
            joined.extend_from_slice(&front);
            joined.extend_from_slice(&tail);
            tail = joined.freeze();
            tail_start = directory;
        }
        let index = Arc::new(BundleIndex {
            size,
            tail_start,
            tail,
            manifest,
        });
        BUNDLE_INDEXES.insert(self.bundle_hash.clone(), index.clone());
        Ok(index)
    }

    /// The entry of the stored bundle, or `None` when the bundle has no such file.
    async fn open_bundled(&self, path: &str) -> Result<Option<BundledEntry>, ApiError> {
        let index = self.index().await.map_err(|error| {
            tracing::warn!(
                bundle = %self.bundle,
                error = format!("{error:#}"),
                "Stored widget bundle could not be read"
            );
            ApiError::not_found("Widget bundle not found for this version")
        })?;
        let (opened, entry) = oneshot::channel();
        let (sender, chunks) = mpsc::channel(ENTRY_CHUNKS);
        let object = self.ranged(index.size, index.tail_start, index.tail.clone());
        let manifest = index.manifest.clone();
        let entry_path = path.to_string();
        spawn_blocking(move || send_bundled_entry(object, manifest, entry_path, opened, sender));
        match entry.await {
            Ok(Ok(Some((size, plan)))) => Ok(Some(BundledEntry { size, plan, chunks })),
            Ok(Ok(None)) => Ok(None),
            Ok(Err(error)) => Err(ApiError::internal(format!(
                "Failed to read widget asset: {error:#}"
            ))),
            Err(_) => Err(ApiError::internal(
                "Failed to read widget asset: its reader stopped",
            )),
        }
    }

    /// A whole file, for the documents the API rewrites before it serves them.
    pub async fn read(&self, path: &str) -> Result<Vec<u8>, ApiError> {
        if let Ok(result) = self.store.get(&self.object(path)).await
            && let Ok(bytes) = read_object(result, MAX_WIDGET_BUNDLE_ENTRY_BYTES).await
        {
            return Ok(bytes);
        }
        let Some(entry) = self.open_bundled(path).await? else {
            return Err(not_found(path));
        };
        let size = entry.size;
        let mut chunks = entry.chunks;
        let _ = entry.plan.send(EntryPlan::Whole);
        let mut bytes = Vec::with_capacity(usize::try_from(size).unwrap_or(0));
        while let Some(chunk) = chunks.recv().await {
            let chunk = chunk.map_err(|error| {
                ApiError::internal(format!("Failed to read widget asset: {error}"))
            })?;
            bytes.extend_from_slice(&chunk);
        }
        if bytes.len() as u64 != size {
            return Err(ApiError::internal(format!(
                "Failed to read widget asset: {} holds {} bytes, its bundle declares {}",
                path,
                bytes.len(),
                size
            )));
        }
        Ok(bytes)
    }

    /// Answers from the unpacked object, or `None` when it cannot be read,
    /// which leaves the request to the stored bundle.
    async fn respond_unpacked(
        &self,
        path: &str,
        head: bool,
        wanted: Option<WantedRange>,
        etag: &str,
    ) -> Option<Response> {
        let object = self.object(path);
        if !head && wanted.is_none() {
            let result = self.store.get(&object).await.ok()?;
            let size = result.meta.size;
            return Some(whole(etag, size, sized(result.into_stream(), size)));
        }
        let size = self.store.head(&object).await.ok()?.size;
        let Some(wanted) = wanted else {
            return Some(whole(etag, size, Body::empty()));
        };
        let Some(range) = wanted.within(size) else {
            return Some(unsatisfiable(etag, size));
        };
        let options = GetOptions::new().with_range(Some(range));
        let result = self.store.get_opts(&object, options).await.ok()?;
        let range = result.range.clone();
        let length = range.end - range.start;
        Some(partial(
            etag,
            &range,
            size,
            sized(result.into_stream(), length),
        ))
    }

    /// One file as the answer to a GET or HEAD request: whole, the byte range
    /// the request asks for, or not modified. The response carries the
    /// status, the body and what describes them (`Content-Length`,
    /// `Content-Range`, `Accept-Ranges`, `ETag`); the route adds the rest.
    pub async fn respond(
        &self,
        path: &str,
        method: &Method,
        headers: &HeaderMap,
    ) -> Result<Response, ApiError> {
        let etag = self.etag(path);
        if is_current(headers, &etag) {
            return Ok(answer(StatusCode::NOT_MODIFIED, &etag, None, Body::empty()));
        }
        let head = method == Method::HEAD;
        // Ranges are defined for GET alone.
        let wanted = if head {
            None
        } else {
            wanted_range(headers, &etag)
        };
        if let Some(response) = self.respond_unpacked(path, head, wanted, &etag).await {
            return Ok(response);
        }
        let Some(entry) = self.open_bundled(path).await? else {
            return Err(not_found(path));
        };
        let size = entry.size;
        if head {
            return Ok(whole(&etag, size, Body::empty()));
        }
        let Some(wanted) = wanted else {
            return Ok(whole(&etag, size, entry.body(EntryPlan::Whole, size)));
        };
        Ok(match wanted.within(size) {
            Some(range) => {
                let length = range.end - range.start;
                let body = entry.body(EntryPlan::Part(range.clone()), length);
                partial(&etag, &range, size, body)
            }
            None => unsatisfiable(&etag, size),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::middleware::deadline::deadline_middleware;
    use axum::Router;
    use axum::body::to_bytes;
    use axum::http::Request;
    use axum::middleware::from_fn;
    use axum::routing::get;
    use flow_like_storage::object_store::{self, *};
    use flow_like_wasm_schema::widget::WidgetContract;
    use flow_like_wasm_schema::widget_bundle::{BuilderWidget, WidgetBundleBuilder};
    use futures::stream::BoxStream;
    use std::sync::Mutex;
    use tower::ServiceExt;

    const BUNDLE: &str = "widget-bundles/com.example.w/1.0.0.flwb";
    const UNPACKED: &str = "widget-assets/com.example.w/1.0.0";
    const CHUNK: &str = "shared/engine.bin";
    const ENTRY: &str = "widgets/kpi-card/index.html";
    const CHUNK_BYTES: usize = 3 * 1024 * 1024 + 4321;

    /// What a request read from storage: the object, and the bytes when it
    /// asked for a part of it.
    #[derive(Debug, Clone, PartialEq, Eq)]
    enum Seen {
        Head(String),
        Whole(String),
        Part(String, Range<u64>),
    }

    #[derive(Debug, Default)]
    struct WatchedStore {
        inner: memory::InMemory,
        seen: Mutex<Vec<Seen>>,
    }

    impl WatchedStore {
        fn take(&self) -> Vec<Seen> {
            std::mem::take(&mut self.seen.lock().unwrap())
        }
    }

    impl std::fmt::Display for WatchedStore {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            write!(f, "widget-file-test-store")
        }
    }

    #[async_trait::async_trait]
    impl ObjectStore for WatchedStore {
        async fn put_opts(
            &self,
            path: &Path,
            payload: PutPayload,
            opts: PutOptions,
        ) -> object_store::Result<PutResult> {
            self.inner.put_opts(path, payload, opts).await
        }
        async fn put_multipart_opts(
            &self,
            path: &Path,
            opts: PutMultipartOptions,
        ) -> object_store::Result<Box<dyn MultipartUpload>> {
            self.inner.put_multipart_opts(path, opts).await
        }
        async fn get_opts(&self, path: &Path, opts: GetOptions) -> object_store::Result<GetResult> {
            let seen = match (&opts.range, opts.head) {
                (_, true) => Seen::Head(path.to_string()),
                (Some(GetRange::Bounded(range)), _) => Seen::Part(path.to_string(), range.clone()),
                (Some(other), _) => panic!("unexpected range request {other}"),
                (None, _) => Seen::Whole(path.to_string()),
            };
            self.seen.lock().unwrap().push(seen);
            self.inner.get_opts(path, opts).await
        }
        fn delete_stream(
            &self,
            paths: BoxStream<'static, object_store::Result<Path>>,
        ) -> BoxStream<'static, object_store::Result<Path>> {
            self.inner.delete_stream(paths)
        }
        fn list(
            &self,
            prefix: Option<&Path>,
        ) -> BoxStream<'static, object_store::Result<ObjectMeta>> {
            self.inner.list(prefix)
        }
        async fn list_with_delimiter(
            &self,
            prefix: Option<&Path>,
        ) -> object_store::Result<ListResult> {
            self.inner.list_with_delimiter(prefix).await
        }
        async fn copy_opts(
            &self,
            from: &Path,
            to: &Path,
            opts: CopyOptions,
        ) -> object_store::Result<()> {
            self.inner.copy_opts(from, to, opts).await
        }
    }

    /// Bytes that deflate cannot shrink. `seed` makes each test's bundle, and
    /// with it its index cache entry, its own.
    fn chunk(seed: u64) -> Vec<u8> {
        let mut state = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
        (0..CHUNK_BYTES)
            .map(|_| {
                state = state
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1_442_695_040_888_963_407);
                (state >> 56) as u8
            })
            .collect()
    }

    fn bundle(seed: u64) -> (Vec<u8>, String) {
        WidgetBundleBuilder::new("com.example.w", "1.0.0")
            .created_at("2026-12-01T00:00:00Z")
            .add_shared_chunk("engine.bin", chunk(seed))
            .add_widget(BuilderWidget {
                id: "kpi-card".into(),
                name: "KPI".into(),
                description: String::new(),
                framework: None,
                entry_html: format!("<html><body>kpi {seed}</body></html>").into_bytes(),
                contract: WidgetContract::new("kpi-card"),
                assets: vec![CHUNK.into()],
                thumbnail: None,
            })
            .build()
            .unwrap()
    }

    /// A published version: its bundle, and its unpacked files when `unpacked`.
    async fn published(seed: u64, unpacked: bool) -> (Arc<WatchedStore>, WidgetFiles, Vec<u8>) {
        let (bytes, hash) = bundle(seed);
        stored(bytes, hash, unpacked, seed).await
    }

    async fn stored(
        bytes: Vec<u8>,
        hash: String,
        unpacked: bool,
        seed: u64,
    ) -> (Arc<WatchedStore>, WidgetFiles, Vec<u8>) {
        let store = Arc::new(WatchedStore::default());
        store
            .inner
            .put(&Path::from(BUNDLE), bytes.clone().into())
            .await
            .unwrap();
        if unpacked {
            let mut reader = WidgetBundleReader::from_bytes(bytes).unwrap();
            for path in [CHUNK, ENTRY, "bundle.json"] {
                let data = reader.read_entry_raw(path).unwrap();
                store
                    .inner
                    .put(&Path::from(format!("{UNPACKED}/{path}")), data.into())
                    .await
                    .unwrap();
            }
        }
        let files = WidgetFiles::new(
            store.clone(),
            Path::from(UNPACKED),
            Path::from(BUNDLE),
            hash,
        );
        (store, files, chunk(seed))
    }

    fn request(pairs: &[(header::HeaderName, &str)]) -> HeaderMap {
        pairs
            .iter()
            .map(|(name, value)| (name.clone(), HeaderValue::from_str(value).unwrap()))
            .collect()
    }

    fn text(response: &Response, name: header::HeaderName) -> String {
        response
            .headers()
            .get(name)
            .map(|value| value.to_str().unwrap().to_string())
            .unwrap_or_default()
    }

    async fn bytes_of(response: Response) -> Vec<u8> {
        to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap()
            .to_vec()
    }

    async fn get_file(files: &WidgetFiles, path: &str, headers: &HeaderMap) -> Response {
        files.respond(path, &Method::GET, headers).await.unwrap()
    }

    fn object(path: &str) -> String {
        format!("{UNPACKED}/{path}")
    }

    #[tokio::test]
    async fn an_unpacked_file_is_relayed_whole_with_its_length_and_validator() {
        let (store, files, engine) = published(1, true).await;

        let response = get_file(&files, CHUNK, &HeaderMap::new()).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            text(&response, header::CONTENT_LENGTH),
            CHUNK_BYTES.to_string()
        );
        assert_eq!(text(&response, header::ACCEPT_RANGES), "bytes");
        let etag = text(&response, header::ETAG);
        assert!(
            etag.len() == 34 && etag.starts_with('"') && etag.ends_with('"'),
            "{etag}"
        );
        assert_eq!(
            response.body().size_hint().exact(),
            Some(CHUNK_BYTES as u64),
            "the deadline middleware sends a body of known length whole"
        );
        assert_eq!(bytes_of(response).await, engine);
        assert_eq!(store.take(), [Seen::Whole(object(CHUNK))]);

        let other = get_file(&files, ENTRY, &HeaderMap::new()).await;
        assert_ne!(text(&other, header::ETAG), etag);
        let (_, republished, _) = published(2, true).await;
        assert_ne!(
            text(
                &get_file(&republished, CHUNK, &HeaderMap::new()).await,
                header::ETAG
            ),
            etag,
            "another bundle's file of the same name is another file"
        );
    }

    #[tokio::test]
    async fn a_range_is_answered_with_that_part_alone() {
        let (store, files, engine) = published(3, true).await;
        let size = CHUNK_BYTES as u64;
        for (wanted, range) in [
            ("bytes=0-9", 0..10),
            ("bytes=10-", 10..size),
            ("bytes=-5", size - 5..size),
            ("bytes=5-100000000", 5..size),
            (" Bytes = 7 - 7 ", 7..8),
            (&format!("bytes={}-", size - 1), size - 1..size),
        ] {
            let response = get_file(&files, CHUNK, &request(&[(header::RANGE, wanted)])).await;
            assert_eq!(response.status(), StatusCode::PARTIAL_CONTENT, "{wanted}");
            assert_eq!(
                text(&response, header::CONTENT_RANGE),
                format!("bytes {}-{}/{size}", range.start, range.end - 1),
                "{wanted}"
            );
            assert_eq!(
                text(&response, header::CONTENT_LENGTH),
                (range.end - range.start).to_string(),
                "{wanted}"
            );
            assert_eq!(
                bytes_of(response).await,
                &engine[range.start as usize..range.end as usize],
                "{wanted}"
            );
            assert_eq!(
                store.take(),
                [
                    Seen::Head(object(CHUNK)),
                    Seen::Part(object(CHUNK), range.clone())
                ],
                "{wanted}"
            );
        }

        for wanted in [format!("bytes={size}-"), "bytes=-0".to_string()] {
            let response = get_file(&files, CHUNK, &request(&[(header::RANGE, &wanted)])).await;
            assert_eq!(
                response.status(),
                StatusCode::RANGE_NOT_SATISFIABLE,
                "{wanted}"
            );
            assert_eq!(
                text(&response, header::CONTENT_RANGE),
                format!("bytes */{size}")
            );
            assert!(bytes_of(response).await.is_empty());
            assert_eq!(store.take(), [Seen::Head(object(CHUNK))], "{wanted}");
        }

        for ignored in [
            "bytes=0-1,5-6",
            "items=0-5",
            "bytes=5-2",
            "bytes=abc-",
            "bytes=+1-2",
            "bytes=-",
            "bytes",
        ] {
            let response = get_file(&files, CHUNK, &request(&[(header::RANGE, ignored)])).await;
            assert_eq!(response.status(), StatusCode::OK, "{ignored}");
            assert_eq!(text(&response, header::CONTENT_RANGE), "", "{ignored}");
            assert_eq!(store.take(), [Seen::Whole(object(CHUNK))], "{ignored}");
        }
    }

    #[tokio::test]
    async fn a_range_stands_only_for_the_file_the_client_already_has_part_of() {
        let (_, files, _) = published(4, true).await;
        let etag = text(
            &get_file(&files, CHUNK, &HeaderMap::new()).await,
            header::ETAG,
        );
        let resumed = get_file(
            &files,
            CHUNK,
            &request(&[(header::RANGE, "bytes=100-"), (header::IF_RANGE, &etag)]),
        )
        .await;
        assert_eq!(resumed.status(), StatusCode::PARTIAL_CONTENT);

        for other in ["\"another\"", "Tue, 01 Dec 2026 00:00:00 GMT"] {
            let restarted = get_file(
                &files,
                CHUNK,
                &request(&[(header::RANGE, "bytes=100-"), (header::IF_RANGE, other)]),
            )
            .await;
            assert_eq!(restarted.status(), StatusCode::OK, "{other}");
            assert_eq!(
                text(&restarted, header::CONTENT_LENGTH),
                CHUNK_BYTES.to_string()
            );
        }
    }

    #[tokio::test]
    async fn a_held_copy_is_confirmed_without_reading_storage() {
        let (store, files, _) = published(5, true).await;
        let etag = text(
            &get_file(&files, CHUNK, &HeaderMap::new()).await,
            header::ETAG,
        );
        store.take();

        for held in [
            etag.clone(),
            format!("W/{etag}"),
            format!("\"other\", {etag}"),
            "*".to_string(),
        ] {
            for method in [Method::GET, Method::HEAD] {
                let response = files
                    .respond(CHUNK, &method, &request(&[(header::IF_NONE_MATCH, &held)]))
                    .await
                    .unwrap();
                assert_eq!(response.status(), StatusCode::NOT_MODIFIED, "{held}");
                assert_eq!(text(&response, header::ETAG), etag);
                assert!(bytes_of(response).await.is_empty());
            }
        }
        assert!(store.take().is_empty());

        let changed = get_file(
            &files,
            CHUNK,
            &request(&[(header::IF_NONE_MATCH, "\"other\"")]),
        )
        .await;
        assert_eq!(changed.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn head_reports_a_file_without_reading_it() {
        for unpacked in [true, false] {
            let (store, files, _) = published(6 + u64::from(unpacked), unpacked).await;
            let response = files
                .respond(
                    CHUNK,
                    &Method::HEAD,
                    &request(&[(header::RANGE, "bytes=0-9")]),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            assert_eq!(
                text(&response, header::CONTENT_LENGTH),
                CHUNK_BYTES.to_string()
            );
            assert_eq!(text(&response, header::ACCEPT_RANGES), "bytes");
            assert!(bytes_of(response).await.is_empty());
            let seen = store.take();
            if unpacked {
                assert_eq!(seen, [Seen::Head(object(CHUNK))]);
            } else {
                assert!(read_bytes(&seen, BUNDLE) < 2 * TAIL_BYTES, "{seen:?}");
            }
        }
    }

    /// Bytes of `location` the requests asked for; a whole read panics.
    fn read_bytes(seen: &[Seen], location: &str) -> u64 {
        seen.iter()
            .map(|seen| match seen {
                Seen::Part(path, range) if path == location => range.end - range.start,
                Seen::Whole(path) if path == location => {
                    panic!("{location} was read whole")
                }
                _ => 0,
            })
            .sum()
    }

    #[tokio::test]
    async fn a_version_without_unpacked_files_is_served_from_its_bundle() {
        let (store, files, engine) = published(8, false).await;
        let size = CHUNK_BYTES as u64;

        let small = get_file(&files, ENTRY, &HeaderMap::new()).await;
        assert_eq!(small.status(), StatusCode::OK);
        let html = bytes_of(small).await;
        assert_eq!(html, b"<html><body>kpi 8</body></html>");
        let seen = store.take();
        assert!(
            read_bytes(&seen, BUNDLE) < 2 * TAIL_BYTES,
            "a small file must not cost the bundle: {seen:?}"
        );

        let response = get_file(&files, CHUNK, &HeaderMap::new()).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(text(&response, header::CONTENT_LENGTH), size.to_string());
        assert_eq!(response.body().size_hint().exact(), Some(size));
        assert_eq!(bytes_of(response).await, engine);
        let seen = store.take();
        assert!(
            read_bytes(&seen, BUNDLE) <= size + MAX_WINDOW_BYTES,
            "{seen:?}"
        );
        assert!(
            seen.len() < 12,
            "reads that follow one another grow: {seen:?}"
        );

        for (wanted, range) in [
            ("bytes=0-9", 0..10),
            ("bytes=1048570-1048590", 1_048_570..1_048_591),
            ("bytes=-3", size - 3..size),
        ] {
            let response = get_file(&files, CHUNK, &request(&[(header::RANGE, wanted)])).await;
            assert_eq!(response.status(), StatusCode::PARTIAL_CONTENT, "{wanted}");
            assert_eq!(
                text(&response, header::CONTENT_RANGE),
                format!("bytes {}-{}/{size}", range.start, range.end - 1)
            );
            assert_eq!(
                bytes_of(response).await,
                &engine[range.start as usize..range.end as usize],
                "{wanted}"
            );
        }
        let unsatisfiable = get_file(
            &files,
            CHUNK,
            &request(&[(header::RANGE, &format!("bytes={size}-"))]),
        )
        .await;
        assert_eq!(unsatisfiable.status(), StatusCode::RANGE_NOT_SATISFIABLE);

        assert_eq!(files.read(ENTRY).await.unwrap(), html);
    }

    #[tokio::test]
    async fn a_path_the_bundle_lacks_costs_no_download() {
        for unpacked in [true, false] {
            let (store, files, _) = published(10 + u64::from(unpacked), unpacked).await;
            for round in 0..2 {
                let error = files
                    .respond("shared/app.js.map", &Method::GET, &HeaderMap::new())
                    .await
                    .unwrap_err();
                assert_eq!(error.status(), StatusCode::NOT_FOUND);
                let seen = store.take();
                let asked = read_bytes(&seen, BUNDLE);
                if round == 0 {
                    assert!(asked < 2 * TAIL_BYTES, "{seen:?}");
                } else {
                    assert_eq!(
                        seen,
                        [Seen::Whole(object("shared/app.js.map"))],
                        "the bundle's directory is known by now"
                    );
                }
            }
            assert!(files.read("widgets/missing/index.html").await.is_err());
        }
    }

    #[tokio::test]
    async fn a_missing_bundle_is_not_found() {
        let store = Arc::new(WatchedStore::default());
        let files = WidgetFiles::new(
            store,
            Path::from(UNPACKED),
            Path::from(BUNDLE),
            "0".repeat(64),
        );
        let error = files
            .respond(CHUNK, &Method::GET, &HeaderMap::new())
            .await
            .unwrap_err();
        assert_eq!(error.status(), StatusCode::NOT_FOUND);
    }

    /// The bundle with one entry's bytes replaced and `bundle.json` kept.
    fn tampered(bytes: &[u8], path: &str, replacement: &[u8]) -> Vec<u8> {
        let mut archive = zip::ZipArchive::new(io::Cursor::new(bytes)).unwrap();
        let mut output = io::Cursor::new(Vec::new());
        let mut writer = zip::ZipWriter::new(&mut output);
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        let names: Vec<String> = archive
            .file_names()
            .map(|name| name.unwrap().into_owned())
            .collect();
        for name in names {
            let mut data = Vec::new();
            archive
                .by_name(&name)
                .unwrap()
                .read_to_end(&mut data)
                .unwrap();
            if name == path {
                data = replacement.to_vec();
            }
            writer.start_file(name, options).unwrap();
            writer.write_all(&data).unwrap();
        }
        writer.finish().unwrap();
        output.into_inner()
    }

    /// A version served from a bundle whose large file differs in its last
    /// byte from what `bundle.json` declares.
    async fn corrupted(seed: u64) -> WidgetFiles {
        let (bytes, _) = bundle(seed);
        let mut replaced = chunk(seed);
        let last = replaced.len() - 1;
        replaced[last] ^= 0xff;
        let bytes = tampered(&bytes, CHUNK, &replaced);
        let hash = sha256_hex(&bytes);
        stored(bytes, hash, false, seed).await.1
    }

    #[tokio::test]
    async fn a_bundled_file_that_fails_its_hash_never_arrives_whole() {
        let files = corrupted(12).await;

        let response = get_file(&files, CHUNK, &HeaderMap::new()).await;
        assert_eq!(response.status(), StatusCode::OK);
        let error = to_bytes(response.into_body(), usize::MAX)
            .await
            .expect_err("the body must fail before its last byte");
        assert!(format!("{error:?}").contains("Hash mismatch"), "{error:?}");
        assert!(files.read(CHUNK).await.is_err());
    }

    fn body_of(chunks: Vec<&'static [u8]>, length: u64) -> Body {
        sized(
            stream::iter(
                chunks
                    .into_iter()
                    .map(|chunk| Ok::<_, io::Error>(Bytes::from_static(chunk))),
            ),
            length,
        )
    }

    #[tokio::test]
    async fn a_body_is_its_declared_length_or_an_error() {
        let exact = body_of(vec![b"ab", b"", b"cd"], 4);
        assert_eq!(to_bytes(exact, 16).await.unwrap(), "abcd");
        assert!(to_bytes(body_of(vec![], 0), 16).await.unwrap().is_empty());

        let short = to_bytes(body_of(vec![b"ab"], 4), 16).await.unwrap_err();
        assert!(
            format!("{short:?}").contains("ended 2 bytes before"),
            "{short:?}"
        );
        let long = to_bytes(body_of(vec![b"abcdef"], 4), 16).await.unwrap_err();
        assert!(format!("{long:?}").contains("2 bytes longer"), "{long:?}");

        let failing = sized(
            stream::iter([
                Ok(Bytes::from_static(b"ab")),
                Err(io::Error::other("storage went away")),
            ]),
            4,
        );
        let error = to_bytes(failing, 16).await.unwrap_err();
        assert!(
            format!("{error:?}").contains("storage went away"),
            "{error:?}"
        );
    }

    /// The files behind a real HTTP server that compresses like the API does.
    async fn serve(files: WidgetFiles) -> String {
        let file =
            move |method: Method,
                  headers: HeaderMap,
                  axum::extract::Path(path): axum::extract::Path<String>| {
                let files = files.clone();
                async move { files.respond(&path, &method, &headers).await }
            };
        let router = Router::new()
            .route("/{*path}", get(file))
            .layer(tower_http::compression::CompressionLayer::new());
        let listener = flow_like_types::tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .unwrap();
        let address = listener.local_addr().unwrap();
        flow_like_types::tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        format!("http://{address}/{CHUNK}")
    }

    /// A client that shows responses as they were sent: other crates turn on
    /// reqwest's decoders, which would ask for and unpack encodings unseen.
    fn raw_client() -> reqwest::Client {
        reqwest::Client::builder()
            .no_gzip()
            .no_brotli()
            .no_deflate()
            .no_zstd()
            .no_proxy()
            .build()
            .unwrap()
    }

    #[tokio::test]
    async fn over_http_a_file_arrives_whole_packed_or_in_parts() {
        for unpacked in [true, false] {
            let (_, files, engine) = published(13 + u64::from(unpacked), unpacked).await;
            let url = serve(files).await;
            let client = raw_client();

            let plain = client.get(&url).send().await.unwrap();
            assert_eq!(plain.status(), StatusCode::OK);
            assert_eq!(
                plain.headers()[header::CONTENT_LENGTH],
                CHUNK_BYTES.to_string()
            );
            assert_eq!(plain.bytes().await.unwrap(), engine);

            let head = client.head(&url).send().await.unwrap();
            assert_eq!(head.status(), StatusCode::OK);
            assert_eq!(
                head.headers()[header::CONTENT_LENGTH],
                CHUNK_BYTES.to_string()
            );
            assert!(head.bytes().await.unwrap().is_empty());

            let packed = client
                .get(&url)
                .header(header::ACCEPT_ENCODING, "gzip")
                .send()
                .await
                .unwrap();
            assert_eq!(packed.headers()[header::CONTENT_ENCODING], "gzip");
            assert!(!packed.headers().contains_key(header::CONTENT_LENGTH));
            assert!(packed.bytes().await.unwrap().starts_with(&[0x1f, 0x8b]));

            let part = client
                .get(&url)
                .header(header::ACCEPT_ENCODING, "gzip")
                .header(header::RANGE, "bytes=1048570-1048589")
                .send()
                .await
                .unwrap();
            assert_eq!(part.status(), StatusCode::PARTIAL_CONTENT);
            assert!(
                !part.headers().contains_key(header::CONTENT_ENCODING),
                "a part is never packed, its range counts the file's own bytes"
            );
            assert_eq!(
                part.headers()[header::CONTENT_RANGE],
                format!("bytes 1048570-1048589/{CHUNK_BYTES}")
            );
            assert_eq!(part.bytes().await.unwrap(), &engine[1_048_570..1_048_590]);
        }
    }

    #[tokio::test]
    async fn over_http_a_file_that_fails_its_hash_is_a_failed_transfer() {
        let url = serve(corrupted(15).await).await;
        let client = raw_client();
        for encoding in ["identity", "gzip"] {
            let response = client
                .get(&url)
                .header(header::ACCEPT_ENCODING, encoding)
                .send()
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            assert!(
                response.bytes().await.is_err(),
                "a client must not receive a complete {encoding} response it would cache"
            );
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_file_that_takes_longer_than_the_read_deadline_still_arrives_whole() {
        let slow = || async {
            let chunks = stream::unfold(0u8, |sent| async move {
                (sent < 3).then_some(())?;
                flow_like_types::tokio::time::sleep(Duration::from_secs(8)).await;
                Some((Ok::<_, io::Error>(Bytes::from_static(b"part")), sent + 1))
            });
            whole("\"tag\"", 12, sized(chunks, 12))
        };
        let router = Router::new().nest(
            "/api/v1",
            Router::new()
                .route(
                    "/registry/package/{package_id}/widget-sandbox/{version}/{*path}",
                    get(slow),
                )
                .layer(from_fn(deadline_middleware)),
        );
        let response = router
            .oneshot(
                Request::builder()
                    .uri("/api/v1/registry/package/p/widget-sandbox/1.0.0/shared/engine.bin")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            to_bytes(response.into_body(), 64).await.unwrap(),
            "partpartpart",
            "24 s of body under the 10 s read deadline"
        );
    }
}
