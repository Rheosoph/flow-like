use crate::CompilerError;
use reqwest::{Certificate, Client, ClientBuilder};
use std::io::Read;
use std::path::Path;

const MAX_CA_BUNDLE_BYTES: u64 = 4 * 1024 * 1024;

/// Add the operator's private roots without replacing reqwest's public roots.
/// Callers retain their own URL, redirect and timeout policies.
pub(crate) fn client_builder() -> Result<ClientBuilder, CompilerError> {
    let path = std::env::var_os("SSL_CERT_FILE");
    client_builder_with_ca_file(path.as_deref().map(Path::new))
}

fn client_builder_with_ca_file(path: Option<&Path>) -> Result<ClientBuilder, CompilerError> {
    let mut builder = Client::builder();
    let Some(path) = path else {
        return Ok(builder);
    };
    let invalid = || CompilerError::Config("Invalid configured compiler CA bundle".into());
    if path.as_os_str().is_empty() {
        return Err(invalid());
    }
    let file = std::fs::File::open(path).map_err(|_| invalid())?;
    let metadata = file.metadata().map_err(|_| invalid())?;
    if !metadata.is_file() || metadata.len() > MAX_CA_BUNDLE_BYTES {
        return Err(invalid());
    }
    let mut pem = Vec::new();
    file.take(MAX_CA_BUNDLE_BYTES + 1)
        .read_to_end(&mut pem)
        .map_err(|_| invalid())?;
    if pem.len() as u64 > MAX_CA_BUNDLE_BYTES {
        return Err(invalid());
    }
    let text = std::str::from_utf8(&pem).map_err(|_| invalid())?;
    let certificates = Certificate::from_pem_bundle(&pem).map_err(|_| invalid())?;
    // PEM parsers can skip unrelated or incomplete blocks. A configured bundle
    // must contain complete certificates, with no private-key or other blocks.
    if certificates.is_empty()
        || text.matches("-----BEGIN ").count() != certificates.len()
        || text.matches("-----END ").count() != certificates.len()
    {
        return Err(invalid());
    }
    for certificate in certificates {
        builder = builder.add_root_certificate(certificate);
    }
    Ok(builder)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rcgen::{BasicConstraints, CertificateParams, DnType, IsCa, Issuer, KeyPair};
    use std::sync::Arc;
    use std::time::Duration;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use tokio_rustls::{rustls, TlsAcceptor};

    struct Server {
        port: u16,
        root_pem: String,
        task: tokio::task::JoinHandle<()>,
    }

    impl Drop for Server {
        fn drop(&mut self) {
            self.task.abort();
        }
    }

    async fn tls_server() -> Server {
        let ca_key = KeyPair::generate().unwrap();
        let mut ca_params = CertificateParams::new(Vec::<String>::new()).unwrap();
        ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        ca_params
            .distinguished_name
            .push(DnType::CommonName, "compiler test CA");
        let ca = ca_params.self_signed(&ca_key).unwrap();
        let issuer = Issuer::new(ca_params, ca_key);
        let leaf_key = KeyPair::generate().unwrap();
        let leaf = CertificateParams::new(vec!["localhost".into()])
            .unwrap()
            .signed_by(&leaf_key, &issuer)
            .unwrap();
        let config = rustls::ServerConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(
            vec![leaf.der().clone()],
            rustls::pki_types::PrivatePkcs8KeyDer::from(leaf_key.serialize_der()).into(),
        )
        .unwrap();
        let acceptor = TlsAcceptor::from(Arc::new(config));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let task = tokio::spawn(async move {
            loop {
                let (stream, _) = listener.accept().await.unwrap();
                let Ok(Ok(mut stream)) =
                    tokio::time::timeout(Duration::from_secs(3), acceptor.accept(stream)).await
                else {
                    continue;
                };
                let mut request = [0; 4096];
                let Ok(Ok(count)) =
                    tokio::time::timeout(Duration::from_secs(3), stream.read(&mut request)).await
                else {
                    continue;
                };
                if count > 0 {
                    let _ = stream
                        .write_all(
                            b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nOK",
                        )
                        .await;
                }
            }
        });
        Server {
            port,
            root_pem: ca.pem(),
            task,
        }
    }

    fn client(path: Option<&Path>) -> Client {
        client_builder_with_ca_file(path)
            .unwrap()
            .no_proxy()
            .timeout(Duration::from_secs(3))
            .build()
            .unwrap()
    }

    #[tokio::test]
    async fn configured_ca_accepts_private_tls_without_disabling_verification() {
        let server = tls_server().await;
        let directory = tempfile::tempdir().unwrap();
        let bundle = directory.path().join("bundle.pem");
        std::fs::write(&bundle, &server.root_pem).unwrap();
        let url = format!("https://localhost:{}/", server.port);
        assert!(
            client(None).get(&url).send().await.is_err(),
            "public roots must reject the private CA"
        );
        let trusted = client(Some(&bundle));
        assert_eq!(
            trusted
                .get(&url)
                .send()
                .await
                .unwrap()
                .text()
                .await
                .unwrap(),
            "OK"
        );
        assert!(
            trusted
                .get(format!("https://127.0.0.1:{}/", server.port))
                .send()
                .await
                .is_err(),
            "private CA trust must not disable hostname checks"
        );
        let unrelated = tls_server().await;
        assert!(
            trusted
                .get(format!("https://localhost:{}/", unrelated.port))
                .send()
                .await
                .is_err(),
            "a configured CA must not trust an unrelated CA"
        );
    }

    #[test]
    fn configured_invalid_ca_fails_closed_without_exposing_path_or_contents() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("private-path-marker.pem");
        for bytes in [
            b"".as_slice(),
            b"private-content-marker",
            b"-----BEGIN CERTIFICATE-----\nbroken\n-----END CERTIFICATE-----\n",
        ] {
            std::fs::write(&path, bytes).unwrap();
            let error = client_builder_with_ca_file(Some(&path))
                .and_then(|builder| {
                    builder.build().map_err(|_| {
                        CompilerError::Config("failed to build compiler HTTP client".into())
                    })
                })
                .unwrap_err()
                .to_string();
            assert!(!error.contains("private-path-marker"));
            assert!(!error.contains("private-content-marker"));
        }
        std::fs::remove_file(&path).unwrap();
        assert!(client_builder_with_ca_file(Some(&path)).is_err());
        assert!(client_builder_with_ca_file(Some(Path::new(""))).is_err());
        assert!(client_builder_with_ca_file(Some(directory.path())).is_err());
        std::fs::write(&path, vec![b'x'; MAX_CA_BUNDLE_BYTES as usize + 1]).unwrap();
        assert!(client_builder_with_ca_file(Some(&path)).is_err());
    }

    #[tokio::test]
    async fn configured_bundle_accepts_multiple_roots_and_rejects_partial_blocks() {
        let first = tls_server().await;
        let second = tls_server().await;
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("roots.pem");
        let roots = format!("{}\n{}", first.root_pem, second.root_pem);
        std::fs::write(&path, &roots).unwrap();
        let trusted = client(Some(&path));
        for port in [first.port, second.port] {
            assert_eq!(
                trusted
                    .get(format!("https://localhost:{port}/"))
                    .send()
                    .await
                    .unwrap()
                    .status(),
                200
            );
        }
        std::fs::write(&path, format!("{roots}\n-----BEGIN CERTIFICATE-----\n")).unwrap();
        assert!(client_builder_with_ca_file(Some(&path)).is_err());
    }
}
