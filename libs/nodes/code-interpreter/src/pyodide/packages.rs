//! The host's half of the sandboxes' `micropip`: package downloads on the guest's behalf.
//!
//! The guest has no network. `micropip.py` writes a request (`{"url", "accept", "sha256"}`) to
//! `<mailbox>/req/<id>.json`; [`serve`] fetches it and writes `<mailbox>/res/<id>.body`, then
//! `<mailbox>/res/<id>.json` (`{"status", "content_type", "error"}`) last, so the guest never
//! reads half an answer. Only HTTPS URLs on [`PACKAGE_HOSTS`] are fetched, redirects included.
//! A download that names its sha256 is refused on a mismatch and kept on disk under that hash;
//! index pages stay in memory for a few minutes.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use async_trait::async_trait;
use flow_like_types::Bytes;
use flow_like_types::reqwest::{self, Url};
use futures::StreamExt;
use serde::Deserialize;
use serde_json::json;

use crate::sandbox::artifact::sha256_hex;

pub const MICROPIP_SCRIPT: &str = include_str!("micropip.py");
/// Hosts the guest's downloads may reach.
pub const PACKAGE_HOSTS: &[&str] = &[
    "pypi.org",
    "files.pythonhosted.org",
    "python-registry.wasix.org",
];
const PYPI_SIMPLE: &str = "https://pypi.org/simple";
const WASIX_SIMPLE: &str = "https://python-registry.wasix.org/simple";
const ACCEPTS: &[&str] = &["application/vnd.pypi.simple.v1+json", "text/html"];
const LIB_DIR: &str = ".lib";
const MAILBOX_DIR: &str = ".pip";
const MAX_RESPONSE_BYTES: u64 = 256 * 1024 * 1024;
const MAX_RUN_BYTES: u64 = 1024 * 1024 * 1024;
const PAGE_TTL: Duration = Duration::from_secs(600);
const POLL: Duration = Duration::from_millis(5);
const GUEST_TIMEOUT_SECS: u64 = 120;
const ATTEMPTS: u32 = 3;
const RETRY_DELAY: Duration = Duration::from_millis(400);

/// Which wheels a sandbox's Python loads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PackageTarget {
    /// The Wasmtime builds: no `dlopen`, so pure-Python wheels from PyPI only.
    Wasi,
    /// WASIX: native `wasix_wasm32` wheels from Wasmer's index too.
    Wasix,
}

/// The bootstrap's `micropip` settings for a run whose `/flow` holds [`stage`]'s files.
pub fn guest_config(target: PackageTarget, flow: &str, site: &str) -> serde_json::Value {
    let (indexes, platforms) = match target {
        PackageTarget::Wasi => (json!([{ "url": PYPI_SIMPLE, "format": "json" }]), json!([])),
        PackageTarget::Wasix => (
            json!([
                { "url": WASIX_SIMPLE, "format": "html" },
                { "url": PYPI_SIMPLE, "format": "json" }
            ]),
            json!(["wasix_wasm32"]),
        ),
    };
    json!({
        "lib": format!("{flow}/{LIB_DIR}"),
        "mailbox": format!("{flow}/{MAILBOX_DIR}"),
        "site": site,
        "indexes": indexes,
        "platforms": platforms,
        "timeout": GUEST_TIMEOUT_SECS,
    })
}

/// Writes `micropip.py` and the mailbox folders into a run's `/flow`.
pub async fn stage(root: &Path) -> Result<()> {
    for dir in [
        root.join(LIB_DIR),
        root.join(MAILBOX_DIR).join("req"),
        root.join(MAILBOX_DIR).join("res"),
    ] {
        tokio::fs::create_dir_all(&dir)
            .await
            .with_context(|| format!("create {}", dir.display()))?;
    }
    let shim = root.join(LIB_DIR).join("micropip.py");
    tokio::fs::write(&shim, MICROPIP_SCRIPT)
        .await
        .with_context(|| format!("write {}", shim.display()))
}

/// Where a run's requests arrive and its answers go: a host folder or the guest's own memory.
#[async_trait]
pub trait Mailbox: Send + Sync {
    /// Ids of the requests the guest has finished writing.
    async fn pending(&self) -> Result<Vec<String>>;
    /// Reads a request and removes it.
    async fn take(&self, id: &str) -> Result<Vec<u8>>;
    async fn answer(&self, id: &str, status: &[u8], body: &[u8]) -> Result<()>;
}

/// The mailbox in a host folder: `root` is the run's `/flow`.
pub struct DirMailbox {
    dir: PathBuf,
}

impl DirMailbox {
    pub fn new(root: &Path) -> Self {
        Self {
            dir: root.join(MAILBOX_DIR),
        }
    }
}

#[async_trait]
impl Mailbox for DirMailbox {
    async fn pending(&self) -> Result<Vec<String>> {
        let mut ids = Vec::new();
        let mut entries = tokio::fs::read_dir(self.dir.join("req")).await?;
        while let Some(entry) = entries.next_entry().await? {
            if let Some(id) = request_id(&entry.file_name().to_string_lossy()) {
                ids.push(id.to_string());
            }
        }
        Ok(ids)
    }

    async fn take(&self, id: &str) -> Result<Vec<u8>> {
        let path = self.dir.join("req").join(format!("{id}.json"));
        let bytes = tokio::fs::read(&path).await?;
        tokio::fs::remove_file(&path).await?;
        Ok(bytes)
    }

    async fn answer(&self, id: &str, status: &[u8], body: &[u8]) -> Result<()> {
        let res = self.dir.join("res");
        if !body.is_empty() {
            tokio::fs::write(res.join(format!("{id}.body")), body).await?;
        }
        let part = res.join(format!("{id}.part"));
        tokio::fs::write(&part, status).await?;
        tokio::fs::rename(&part, res.join(format!("{id}.json"))).await?;
        Ok(())
    }
}

/// The id of a finished request file: `<id>.json`, the id plain ASCII letters and digits.
pub fn request_id(file_name: &str) -> Option<&str> {
    let id = file_name.strip_suffix(".json")?;
    (!id.is_empty() && id.len() <= 64 && id.chars().all(|c| c.is_ascii_alphanumeric()))
        .then_some(id)
}

/// Answers the guest's requests until the task is dropped (see [`ServeGuard`]).
pub async fn serve(mailbox: Arc<dyn Mailbox>, fetcher: Arc<PackageFetcher>) {
    let mut used = 0u64;
    loop {
        if let Ok(ids) = mailbox.pending().await {
            for id in ids {
                let request = match mailbox.take(&id).await {
                    Ok(request) => request,
                    Err(e) => {
                        tracing::debug!("micropip request {id} vanished: {e:#}");
                        continue;
                    }
                };
                let answer = fetcher.answer(&request, &mut used).await;
                if let Err(e) = mailbox.answer(&id, &answer.status, &answer.body).await {
                    tracing::warn!("answering micropip request {id} failed: {e:#}");
                }
            }
        }
        tokio::time::sleep(POLL).await;
    }
}

/// Stops [`serve`] when the run is over, on every path out of it.
pub struct ServeGuard(tokio::task::JoinHandle<()>);

impl ServeGuard {
    pub fn spawn(mailbox: Arc<dyn Mailbox>, fetcher: Arc<PackageFetcher>) -> Self {
        Self(tokio::spawn(serve(mailbox, fetcher)))
    }
}

impl Drop for ServeGuard {
    fn drop(&mut self) {
        self.0.abort();
    }
}

#[derive(Deserialize)]
struct FetchRequest {
    url: String,
    #[serde(default)]
    accept: Option<String>,
    #[serde(default)]
    sha256: Option<String>,
}

#[derive(Clone)]
struct Fetched {
    status: u16,
    content_type: String,
    body: Bytes,
}

pub struct Answer {
    pub status: Vec<u8>,
    pub body: Bytes,
}

impl Answer {
    fn fetched(fetched: Fetched) -> Self {
        Self {
            status: json!({ "status": fetched.status, "content_type": fetched.content_type })
                .to_string()
                .into_bytes(),
            body: fetched.body,
        }
    }

    fn failed(error: impl std::fmt::Display) -> Self {
        Self {
            status: json!({ "status": 0, "error": error.to_string() })
                .to_string()
                .into_bytes(),
            body: Bytes::new(),
        }
    }
}

/// Fetches from the package indexes for the guests, with the policy and caches above.
pub struct PackageFetcher {
    client: reqwest::Client,
    wheel_dir: Option<PathBuf>,
    pages: Mutex<HashMap<String, (Instant, Fetched)>>,
}

impl PackageFetcher {
    /// `cache_dir`: where wheels are kept between runs; `None` keeps none.
    pub fn new(cache_dir: Option<PathBuf>) -> Self {
        let client = reqwest::Client::builder()
            .user_agent("flow-like-sandbox-micropip/1")
            .connect_timeout(Duration::from_secs(20))
            .timeout(Duration::from_secs(300))
            .redirect(reqwest::redirect::Policy::custom(|attempt| {
                if attempt.previous().len() >= 5 {
                    attempt.error("too many redirects")
                } else if allowed(attempt.url()).is_ok() {
                    attempt.follow()
                } else {
                    attempt.error("redirect away from the package indexes")
                }
            }))
            .build()
            .unwrap_or_default();
        Self {
            client,
            wheel_dir: cache_dir.map(|dir| dir.join("wheels")),
            pages: Mutex::new(HashMap::new()),
        }
    }

    pub fn shared() -> Arc<Self> {
        static SHARED: std::sync::OnceLock<Arc<PackageFetcher>> = std::sync::OnceLock::new();
        SHARED
            .get_or_init(|| {
                Arc::new(Self::new(Some(
                    crate::sandbox::default_data_dir().join("pypi"),
                )))
            })
            .clone()
    }

    /// The answer to one raw request; `used` counts this run's downloaded bytes.
    pub async fn answer(&self, request: &[u8], used: &mut u64) -> Answer {
        let request: FetchRequest = match serde_json::from_slice(request) {
            Ok(request) => request,
            Err(e) => return Answer::failed(format!("unreadable request: {e}")),
        };
        let fetched = self
            .fetch(
                &request.url,
                request.accept.as_deref(),
                request.sha256.as_deref(),
            )
            .await;
        match fetched {
            Ok(fetched) => {
                *used += fetched.body.len() as u64;
                if *used > MAX_RUN_BYTES {
                    return Answer::failed(format!(
                        "this run downloaded more than {} MiB of packages",
                        MAX_RUN_BYTES / (1024 * 1024)
                    ));
                }
                Answer::fetched(fetched)
            }
            Err(e) => Answer::failed(format!("{e:#}")),
        }
    }

    async fn fetch(
        &self,
        url: &str,
        accept: Option<&str>,
        sha256: Option<&str>,
    ) -> Result<Fetched> {
        let mut url = Url::parse(url).with_context(|| format!("'{url}' is not a URL"))?;
        url.set_fragment(None);
        allowed(&url)?;
        if let Some(accept) = accept
            && !ACCEPTS.contains(&accept)
        {
            bail!("unsupported Accept '{accept}'");
        }
        let sha256 = sha256.map(str::to_ascii_lowercase);
        if let Some(sha256) = &sha256 {
            if sha256.len() != 64 || !sha256.chars().all(|c| c.is_ascii_hexdigit()) {
                bail!("'{sha256}' is not a sha256");
            }
            if let Some(cached) = self.cached_file(sha256).await {
                return Ok(cached);
            }
        }
        let page_key = format!("{url} {}", accept.unwrap_or_default());
        if sha256.is_none()
            && let Some(cached) = self.cached_page(&page_key)
        {
            return Ok(cached);
        }

        let fetched = self.download(&url, accept).await?;
        if fetched.status == 200
            && let Some(expected) = &sha256
        {
            let actual = sha256_hex(&fetched.body);
            if &actual != expected {
                bail!("{url} has sha256 {actual}, but its index lists {expected}");
            }
            self.keep_file(expected, &fetched.body).await;
        } else if sha256.is_none() && matches!(fetched.status, 200 | 404) {
            self.pages
                .lock()
                .map_err(|_| anyhow!("page cache poisoned"))?
                .insert(page_key, (Instant::now(), fetched.clone()));
        }
        Ok(fetched)
    }

    /// [`Self::download_once`], again after a dropped connection, a 429 or a 5xx.
    async fn download(&self, url: &Url, accept: Option<&str>) -> Result<Fetched> {
        let mut attempt = 1;
        loop {
            let result = self.download_once(url, accept).await;
            let transient = match &result {
                Ok(fetched) => fetched.status == 429 || fetched.status >= 500,
                Err(e) => e.chain().any(|cause| {
                    cause
                        .downcast_ref::<reqwest::Error>()
                        .is_some_and(|e| !e.is_redirect() && !e.is_builder())
                }),
            };
            if !transient || attempt == ATTEMPTS {
                return result;
            }
            tokio::time::sleep(RETRY_DELAY * attempt).await;
            attempt += 1;
        }
    }

    async fn download_once(&self, url: &Url, accept: Option<&str>) -> Result<Fetched> {
        let mut request = self.client.get(url.clone());
        if let Some(accept) = accept {
            request = request.header(reqwest::header::ACCEPT, accept);
        }
        let response = request
            .send()
            .await
            .with_context(|| format!("request {url}"))?;
        let status = response.status().as_u16();
        let content_type = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
            .to_string();
        if response
            .content_length()
            .is_some_and(|length| length > MAX_RESPONSE_BYTES)
        {
            bail!("{url} is larger than {MAX_RESPONSE_BYTES} bytes");
        }
        let mut body = Vec::new();
        let mut stream = response.bytes_stream();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.with_context(|| format!("read {url}"))?;
            if body.len() as u64 + chunk.len() as u64 > MAX_RESPONSE_BYTES {
                bail!("{url} is larger than {MAX_RESPONSE_BYTES} bytes");
            }
            body.extend_from_slice(&chunk);
        }
        Ok(Fetched {
            status,
            content_type,
            body: Bytes::from(body),
        })
    }

    fn cached_page(&self, key: &str) -> Option<Fetched> {
        let mut pages = self.pages.lock().ok()?;
        pages.retain(|_, (at, _)| at.elapsed() < PAGE_TTL);
        pages.get(key).map(|(_, fetched)| fetched.clone())
    }

    /// The kept file with this content hash; one that no longer matches is deleted.
    async fn cached_file(&self, sha256: &str) -> Option<Fetched> {
        let path = self.wheel_dir.as_ref()?.join(sha256);
        let body = tokio::fs::read(&path).await.ok()?;
        if sha256_hex(&body) != sha256 {
            let _ = tokio::fs::remove_file(&path).await;
            return None;
        }
        Some(Fetched {
            status: 200,
            content_type: "application/octet-stream".to_string(),
            body: Bytes::from(body),
        })
    }

    async fn keep_file(&self, sha256: &str, body: &[u8]) {
        let Some(dir) = &self.wheel_dir else {
            return;
        };
        let body = body.to_vec();
        let target = dir.join(sha256);
        let dir = dir.clone();
        let kept = tokio::task::spawn_blocking(move || -> std::io::Result<()> {
            std::fs::create_dir_all(&dir)?;
            let mut part = tempfile::NamedTempFile::new_in(&dir)?;
            std::io::Write::write_all(&mut part, &body)?;
            part.persist(&target).map_err(|e| e.error)?;
            Ok(())
        })
        .await;
        match kept {
            Ok(Ok(())) => {}
            Ok(Err(e)) => tracing::warn!("keeping package file {sha256} failed: {e}"),
            Err(e) => tracing::warn!("keeping package file {sha256} failed: {e}"),
        }
    }
}

/// Refuses anything but HTTPS on [`PACKAGE_HOSTS`]' default port, without credentials.
fn allowed(url: &Url) -> Result<()> {
    if url.scheme() != "https" {
        bail!("only https package URLs are fetched, not '{url}'");
    }
    let host = url.host_str().unwrap_or_default();
    if !PACKAGE_HOSTS.contains(&host) {
        bail!(
            "'{host}' is not a package index this sandbox reaches ({})",
            PACKAGE_HOSTS.join(", ")
        );
    }
    if url.port().is_some() || !url.username().is_empty() || url.password().is_some() {
        bail!("'{url}' carries a port or credentials");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_https_on_the_package_hosts_is_allowed() {
        let ok = |url: &str| allowed(&Url::parse(url).unwrap()).is_ok();
        assert!(ok("https://pypi.org/simple/requests/"));
        assert!(ok(
            "https://files.pythonhosted.org/packages/a/b/x-1-py3-none-any.whl"
        ));
        assert!(ok("https://python-registry.wasix.org/simple/shapely/"));
        assert!(!ok("http://pypi.org/simple/requests/"));
        assert!(!ok("https://pypi.org.evil.example/simple/"));
        assert!(!ok("https://169.254.169.254/latest/meta-data/"));
        assert!(!ok("https://pypi.org:8443/simple/"));
        assert!(!ok("https://user:secret@pypi.org/simple/"));
        assert!(!ok("file:///etc/passwd"));
    }

    #[test]
    fn request_ids_are_plain_names() {
        assert_eq!(
            request_id("0a1b2c3d4e5f6a7b.json"),
            Some("0a1b2c3d4e5f6a7b")
        );
        assert_eq!(request_id("0a1b.tmp"), None);
        assert_eq!(request_id("../x.json"), None);
        assert_eq!(request_id(".json"), None);
    }

    #[tokio::test]
    async fn refused_requests_answer_with_an_error_and_no_body() {
        let fetcher = PackageFetcher::new(None);
        let mut used = 0;
        for request in [
            json!({ "url": "https://example.com/x.whl" }),
            json!({ "url": "https://pypi.org/simple/x/", "accept": "text/x-evil" }),
            json!({ "url": "https://files.pythonhosted.org/x.whl", "sha256": "../../etc/passwd" }),
            json!({ "nope": 1 }),
        ] {
            let answer = fetcher
                .answer(request.to_string().as_bytes(), &mut used)
                .await;
            let status: serde_json::Value = serde_json::from_slice(&answer.status).unwrap();
            assert!(status["error"].as_str().is_some(), "{status}");
            assert!(answer.body.is_empty());
        }
        assert_eq!(used, 0);
    }

    #[tokio::test]
    async fn kept_files_are_served_by_hash_and_dropped_once_they_no_longer_match() {
        let dir = tempfile::tempdir().unwrap();
        let fetcher = PackageFetcher::new(Some(dir.path().to_path_buf()));
        let wheel = b"PK wheel bytes";
        let sha256 = sha256_hex(wheel);
        assert!(fetcher.cached_file(&sha256).await.is_none());

        fetcher.keep_file(&sha256, wheel).await;
        let kept = dir.path().join("wheels").join(&sha256);
        assert_eq!(
            std::fs::read_dir(dir.path().join("wheels"))
                .unwrap()
                .count(),
            1
        );
        let cached = fetcher.cached_file(&sha256).await.unwrap();
        assert_eq!((cached.status, &cached.body[..]), (200, &wheel[..]));

        let mut used = 0;
        let request = json!({ "url": "https://files.pythonhosted.org/x.whl", "sha256": sha256.to_uppercase() });
        let answer = fetcher
            .answer(request.to_string().as_bytes(), &mut used)
            .await;
        assert_eq!(&answer.body[..], wheel);
        assert_eq!(used, wheel.len() as u64);

        std::fs::write(&kept, b"tampered").unwrap();
        assert!(fetcher.cached_file(&sha256).await.is_none());
        assert!(!kept.exists());
    }

    #[tokio::test]
    async fn the_dir_mailbox_hands_over_finished_requests_only() {
        let dir = tempfile::tempdir().unwrap();
        stage(dir.path()).await.unwrap();
        let req = dir.path().join(".pip/req");
        std::fs::write(req.join("abc123.tmp"), b"half").unwrap();
        std::fs::write(req.join("abc123.json"), b"{\"url\":\"x\"}").unwrap();
        std::fs::write(req.join("..evil.json"), b"{}").unwrap();
        let mailbox = DirMailbox::new(dir.path());
        assert_eq!(mailbox.pending().await.unwrap(), vec!["abc123".to_string()]);
        assert_eq!(mailbox.take("abc123").await.unwrap(), b"{\"url\":\"x\"}");
        assert!(mailbox.pending().await.unwrap().is_empty());

        mailbox
            .answer("abc123", b"{\"status\":200}", b"body")
            .await
            .unwrap();
        let res = dir.path().join(".pip/res");
        assert_eq!(std::fs::read(res.join("abc123.body")).unwrap(), b"body");
        assert_eq!(
            std::fs::read(res.join("abc123.json")).unwrap(),
            b"{\"status\":200}"
        );
        assert!(!res.join("abc123.part").exists());
        assert!(dir.path().join(".lib/micropip.py").is_file());
    }
}
