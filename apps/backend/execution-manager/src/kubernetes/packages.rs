//! Verified package artifacts a shared slot's supervisor fetches for its runs.
//!
//! Wasmtime maps a package's compiled code from its file, which needs a mount
//! that allows executable mappings. A run gets no writable location like that,
//! so the supervisor, outside the run's sandbox, downloads each artifact through
//! the gateway under the run's proxy token, checks its blake3 checksum and
//! stores it under that checksum. Runs see the directory read-only at
//! [`launch::RUN_PACKAGE_DIRECTORY`](super::launch::RUN_PACKAGE_DIRECTORY). A
//! slot serves one app, so its runs share the cache and one download.

use std::{
    collections::HashMap,
    fs::Permissions,
    os::unix::fs::PermissionsExt,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};

use flow_like_types_contracts::dispatch::{WasmPackageRef, cached_cwasm_name};
use tokio::{io::AsyncWriteExt, net::TcpListener, time::Instant};
use tokio_util::sync::CancellationToken;

use super::slot::relay_to_gateway;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const READ_TIMEOUT: Duration = Duration::from_secs(60);

struct Entry {
    bytes: u64,
    used: Instant,
}

#[derive(Default)]
struct Ledger {
    entries: HashMap<String, Entry>,
    /// Bytes of downloads in progress.
    reserved: u64,
}

pub struct PackageCache {
    directory: PathBuf,
    budget: u64,
    gateway: (String, u16),
    ledger: Mutex<Ledger>,
    downloads: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
}

impl PackageCache {
    pub fn new(directory: PathBuf, budget: u64, gateway: (String, u16)) -> Self {
        Self {
            directory,
            budget,
            gateway,
            ledger: Mutex::default(),
            downloads: Mutex::default(),
        }
    }

    /// Fetches the artifacts of a run's packages the cache does not hold yet. A
    /// package that cannot be cached is logged and skipped; the run then
    /// downloads it itself and reports its own error.
    pub async fn prefetch(&self, packages: &HashMap<String, WasmPackageRef>, token: &str) {
        let fetches = packages.iter().map(|(package_id, package)| async move {
            if let Err(stage) = self.ensure(package, token).await {
                tracing::warn!(
                    package_id = %package_id,
                    version = %package.version,
                    stage,
                    "Execution slot could not cache a package artifact"
                );
            }
        });
        futures_util::future::join_all(fetches).await;
    }

    async fn ensure(&self, package: &WasmPackageRef, token: &str) -> Result<(), &'static str> {
        let name = cached_cwasm_name(&package.cwasm_checksum).ok_or("checksum_format")?;
        let download = self
            .downloads
            .lock()
            .expect("package downloads")
            .entry(name.clone())
            .or_default()
            .clone();
        let _one_download = download.lock().await;
        if let Some(entry) = self.ledger().entries.get_mut(&name) {
            entry.used = Instant::now();
            return Ok(());
        }
        let started = Instant::now();
        let bytes = self.download(package, &name, token).await?;
        tracing::info!(
            version = %package.version,
            bytes,
            seconds = started.elapsed().as_secs_f64(),
            "Execution slot cached a package artifact"
        );
        Ok(())
    }

    fn ledger(&self) -> std::sync::MutexGuard<'_, Ledger> {
        self.ledger.lock().expect("package ledger")
    }

    async fn download(
        &self,
        package: &WasmPackageRef,
        name: &str,
        token: &str,
    ) -> Result<u64, &'static str> {
        let proxy = GatewayProxy::start(token, &self.gateway)
            .await
            .map_err(|_| "proxy")?;
        let mut client = reqwest::Client::builder()
            .proxy(reqwest::Proxy::all(proxy.url()).map_err(|_| "client")?)
            .connect_timeout(CONNECT_TIMEOUT)
            .read_timeout(READ_TIMEOUT)
            .redirect(reqwest::redirect::Policy::none());
        for root in site_roots() {
            client = client.add_root_certificate(root);
        }
        let client = client.build().map_err(|_| "client")?;
        let mut response = client
            .get(&package.cwasm_url)
            .send()
            .await
            .map_err(|_| "request")?;
        if !response.status().is_success() {
            tracing::warn!(
                status = response.status().as_u16(),
                "Package artifact download refused"
            );
            return Err("status");
        }
        let bytes = response.content_length().ok_or("unknown_size")?;
        self.reserve(bytes)?;
        let stored = self.store(&mut response, package, name).await;
        let mut ledger = self.ledger();
        ledger.reserved -= bytes;
        stored?;
        ledger.entries.insert(
            name.to_owned(),
            Entry {
                bytes,
                used: Instant::now(),
            },
        );
        Ok(bytes)
    }

    /// Frees room for `bytes` by deleting the least recently used artifacts. A
    /// run that still maps a deleted file keeps it until it ends.
    fn reserve(&self, bytes: u64) -> Result<(), &'static str> {
        if bytes > self.budget {
            return Err("larger_than_cache");
        }
        let mut ledger = self.ledger();
        loop {
            let held: u64 = ledger.entries.values().map(|entry| entry.bytes).sum();
            if held + ledger.reserved + bytes <= self.budget {
                ledger.reserved += bytes;
                return Ok(());
            }
            let oldest = ledger
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.used)
                .map(|(name, _)| name.clone())
                .ok_or("cache_full")?;
            ledger.entries.remove(&oldest);
            let _ = std::fs::remove_file(self.directory.join(&oldest));
        }
    }

    async fn store(
        &self,
        response: &mut reqwest::Response,
        package: &WasmPackageRef,
        name: &str,
    ) -> Result<(), &'static str> {
        let partial = tempfile::Builder::new()
            .prefix(".partial-")
            .permissions(Permissions::from_mode(0o644))
            .tempfile_in(&self.directory)
            .map_err(|_| "spool")?;
        let mut file =
            tokio::fs::File::from_std(partial.as_file().try_clone().map_err(|_| "spool")?);
        let mut hasher = blake3::Hasher::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| "read")? {
            hasher.update(&chunk);
            file.write_all(&chunk).await.map_err(|_| "spool")?;
        }
        file.flush().await.map_err(|_| "spool")?;
        drop(file);
        if hasher.finalize().to_hex().as_str() != package.cwasm_checksum {
            return Err("checksum");
        }
        partial
            .persist(self.directory.join(name))
            .map_err(|_| "persist")?;
        Ok(())
    }
}

/// The site CA a lab or on-prem install mounts for its object store.
fn site_roots() -> Vec<reqwest::Certificate> {
    std::env::var_os("SSL_CERT_FILE")
        .and_then(|path| std::fs::read(path).ok())
        .and_then(|pem| reqwest::Certificate::from_pem_bundle(&pem).ok())
        .unwrap_or_default()
}

/// A loopback proxy in the supervisor's network namespace that opens each
/// connection to the gateway under one run's proxy token, so a download is held
/// to that run's egress policy. Runs have their own network namespace and
/// cannot reach it.
struct GatewayProxy {
    address: std::net::SocketAddr,
    closed: CancellationToken,
}

impl GatewayProxy {
    async fn start(token: &str, gateway: &(String, u16)) -> std::io::Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let address = listener.local_addr()?;
        let closed = CancellationToken::new();
        tokio::spawn(serve(
            listener,
            token.to_owned(),
            gateway.clone(),
            closed.clone(),
        ));
        Ok(Self { address, closed })
    }

    fn url(&self) -> String {
        format!("http://{}", self.address)
    }
}

impl Drop for GatewayProxy {
    fn drop(&mut self) {
        self.closed.cancel();
    }
}

async fn serve(
    listener: TcpListener,
    token: String,
    gateway: (String, u16),
    closed: CancellationToken,
) {
    loop {
        let accepted = tokio::select! {
            _ = closed.cancelled() => return,
            accepted = listener.accept() => accepted,
        };
        let Ok((incoming, _)) = accepted else {
            continue;
        };
        let (token, gateway, closed) = (token.clone(), gateway.clone(), closed.clone());
        tokio::spawn(async move { relay_to_gateway(incoming, &token, &gateway, &closed).await });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};

    fn package(body: &[u8], url: String) -> WasmPackageRef {
        WasmPackageRef {
            version: "1.0.0".into(),
            wasm_hash: String::new(),
            wasm_url: String::new(),
            cwasm_url: url,
            cwasm_checksum: blake3::hash(body).to_hex().to_string(),
            permissions: None,
        }
    }

    /// Stands in for the gateway: checks the preamble, then answers every
    /// proxied GET with `body`.
    async fn gateway(body: &'static [u8], token: &'static str) -> (String, u16) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            loop {
                let (stream, _) = listener.accept().await.unwrap();
                tokio::spawn(async move {
                    let mut reader = BufReader::new(stream);
                    let mut line = String::new();
                    reader.read_line(&mut line).await.unwrap();
                    assert_eq!(line, format!("FLOW-RUN {token}\n"));
                    let mut head = Vec::new();
                    while !head.ends_with(b"\r\n\r\n") {
                        head.push(reader.read_u8().await.unwrap());
                    }
                    let status = if String::from_utf8_lossy(&head).contains("/missing") {
                        "404 Not Found"
                    } else {
                        "200 OK"
                    };
                    let mut stream = reader.into_inner();
                    let reply = format!(
                        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    stream.write_all(reply.as_bytes()).await.unwrap();
                    stream.write_all(body).await.unwrap();
                });
            }
        });
        ("127.0.0.1".into(), port)
    }

    const TOKEN: &str = "t0123456789012345678901234567890123456789012345678901234567890xy";

    #[tokio::test]
    async fn artifacts_are_fetched_once_under_the_run_token_and_verified() {
        const BODY: &[u8] = b"compiled package";
        let directory = tempfile::tempdir().unwrap();
        let cache = PackageCache::new(directory.path().into(), 1 << 20, gateway(BODY, TOKEN).await);
        let good = package(BODY, "http://objects.test/flow-like-meta/a.cwasm".into());
        let name = cached_cwasm_name(&good.cwasm_checksum).unwrap();
        let mut wrong = package(
            b"other",
            "http://objects.test/flow-like-meta/b.cwasm".into(),
        );
        wrong.version = "2.0.0".into();
        let missing = package(b"gone", "http://objects.test/missing".into());
        let packages = HashMap::from([
            ("good".to_string(), good.clone()),
            ("wrong".to_string(), wrong.clone()),
            ("missing".to_string(), missing),
        ]);
        cache.prefetch(&packages, TOKEN).await;
        assert_eq!(std::fs::read(directory.path().join(&name)).unwrap(), BODY);
        let files: Vec<_> = std::fs::read_dir(directory.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        assert_eq!(files, std::slice::from_ref(&name), "no partial or unverified files stay");
        assert_eq!(
            cache.ensure(&wrong, TOKEN).await,
            Err("checksum"),
            "a mismatching artifact is never stored"
        );
        std::fs::remove_file(directory.path().join(&name)).unwrap();
        cache.ensure(&good, TOKEN).await.unwrap();
        assert!(
            !directory.path().join(&name).exists(),
            "a cached artifact is not downloaded again"
        );
    }

    #[tokio::test]
    async fn the_least_recently_used_artifacts_make_room_within_the_budget() {
        let directory = tempfile::tempdir().unwrap();
        let cache = PackageCache::new(directory.path().into(), 25, ("127.0.0.1".into(), 9));
        for (name, age) in [("old", 30), ("new", 10)] {
            std::fs::write(directory.path().join(name), b"0123456789").unwrap();
            cache.ledger().entries.insert(
                name.into(),
                Entry {
                    bytes: 10,
                    used: Instant::now() - Duration::from_secs(age),
                },
            );
        }
        cache.reserve(10).unwrap();
        assert!(!directory.path().join("old").exists());
        assert!(directory.path().join("new").exists());
        assert_eq!(cache.reserve(26), Err("larger_than_cache"));
        assert_eq!(cache.ledger().reserved, 10);
    }
}
