use std::collections::HashSet;
use std::fmt;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex};

use wasmer_wasix::virtual_net::{
    self, NetworkError, VirtualNetworking, VirtualTcpSocket, host::LocalNetworking,
};

/// Which hosts a run may reach. Names are matched exactly (lowercase, no trailing dot);
/// `allow_ip` vets every address they resolve to, e.g. public-only on a server.
#[derive(Clone)]
pub struct EgressPolicy {
    pub hosts: Vec<String>,
    pub allow_ip: Arc<dyn Fn(IpAddr) -> bool + Send + Sync>,
}

impl fmt::Debug for EgressPolicy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EgressPolicy")
            .field("hosts", &self.hosts)
            .finish_non_exhaustive()
    }
}

/// Outbound TCP to the allowed hosts only. The guest resolves names through the host, and a
/// connection is allowed only to an address a permitted name resolved to (or a permitted
/// literal address). No listening, UDP, raw or ICMP sockets.
pub(crate) struct EgressNetworking {
    inner: LocalNetworking,
    policy: EgressPolicy,
    granted: Mutex<HashSet<IpAddr>>,
}

impl EgressNetworking {
    pub(crate) fn new(policy: EgressPolicy) -> Self {
        let literal: HashSet<IpAddr> = policy
            .hosts
            .iter()
            .filter_map(|host| host.trim_matches(['[', ']']).parse::<IpAddr>().ok())
            .filter(|ip| (policy.allow_ip)(*ip))
            .collect();
        Self {
            inner: LocalNetworking::new(),
            policy,
            granted: Mutex::new(literal),
        }
    }

    fn allows_name(&self, host: &str) -> bool {
        let host = host.trim_end_matches('.').to_ascii_lowercase();
        self.policy.hosts.contains(&host)
    }

    fn granted(&self) -> std::sync::MutexGuard<'_, HashSet<IpAddr>> {
        self.granted
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

impl fmt::Debug for EgressNetworking {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EgressNetworking")
            .field("policy", &self.policy)
            .finish_non_exhaustive()
    }
}

#[async_trait::async_trait]
impl VirtualNetworking for EgressNetworking {
    async fn resolve(
        &self,
        host: &str,
        port: Option<u16>,
        _dns_server: Option<IpAddr>,
    ) -> virtual_net::Result<Vec<IpAddr>> {
        if let Ok(ip) = host.trim_matches(['[', ']']).parse::<IpAddr>() {
            return if self.granted().contains(&ip) {
                Ok(vec![ip])
            } else {
                Err(NetworkError::PermissionDenied)
            };
        }
        if !self.allows_name(host) {
            return Err(NetworkError::PermissionDenied);
        }
        let resolved: Vec<IpAddr> = self
            .inner
            .resolve(host, port, None)
            .await?
            .into_iter()
            .filter(|ip| (self.policy.allow_ip)(*ip))
            .collect();
        if resolved.is_empty() {
            return Err(NetworkError::PermissionDenied);
        }
        self.granted().extend(resolved.iter().copied());
        Ok(resolved)
    }

    async fn connect_tcp(
        &self,
        addr: SocketAddr,
        peer: SocketAddr,
    ) -> virtual_net::Result<Box<dyn VirtualTcpSocket + Sync>> {
        if !self.granted().contains(&peer.ip()) {
            return Err(NetworkError::PermissionDenied);
        }
        self.inner.connect_tcp(addr, peer).await
    }
}
