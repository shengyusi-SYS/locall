//! Hickory owns DNS, caching, retries and TCP fallback. This adapter limits its
//! sockets to the same network as the endpoint, including fixed-address lookups.
use super::*;
use futures_util::future::BoxFuture;
use hickory_resolver::{
    Resolver,
    config::{NameServerConfig, ResolverConfig},
    net::runtime::{RuntimeProvider, TokioRuntimeProvider, iocompat::AsyncIoTokioAsStd},
    proto::rr::{RData, RecordType},
};
use iroh::dns::{self, BoxIter, DnsError, TxtRecordData};
use n0_error::e;
use socket2::{Domain, Socket, Type};
use std::{
    net::{Ipv4Addr, Ipv6Addr},
    time::Duration,
};
use tokio::sync::OnceCell;

pub(super) fn resolver(routes: Arc<Routes>) -> DnsResolver {
    DnsResolver::custom(ScopedDns::new(routes))
}

#[derive(Clone)]
struct Sockets {
    routes: Arc<Routes>,
    tokio: TokioRuntimeProvider,
}

impl RuntimeProvider for Sockets {
    type Handle = <TokioRuntimeProvider as RuntimeProvider>::Handle;
    type Timer = <TokioRuntimeProvider as RuntimeProvider>::Timer;
    type Udp = tokio::net::UdpSocket;
    type Tcp = AsyncIoTokioAsStd<tokio::net::TcpStream>;

    fn create_handle(&self) -> Self::Handle {
        self.tokio.create_handle()
    }

    fn connect_tcp(
        &self,
        target: SocketAddr,
        local: Option<SocketAddr>,
        wait: Option<Duration>,
    ) -> BoxFuture<'static, io::Result<Self::Tcp>> {
        if target.ip().is_loopback() && !self.routes.strict() {
            return self.tokio.connect_tcp(target, local, wait);
        }
        let routes = self.routes.clone();
        Box::pin(async move {
            let socket = routes.tcp(target.is_ipv4(), None)?;
            if let Some(addr) = local {
                socket.bind(addr)?;
            }
            let stream =
                tokio::time::timeout(wait.unwrap_or(dns::DNS_TIMEOUT), socket.connect(target))
                    .await??;
            Ok(AsyncIoTokioAsStd(stream))
        })
    }

    fn bind_udp(
        &self,
        local: SocketAddr,
        target: SocketAddr,
    ) -> BoxFuture<'static, io::Result<Self::Udp>> {
        if target.ip().is_loopback() && !self.routes.strict() {
            return self.tokio.bind_udp(local, target);
        }
        let routes = self.routes.clone();
        Box::pin(async move {
            let socket = Socket::new(Domain::for_address(local), Type::DGRAM, None)?;
            routes.bind(&socket, local.is_ipv4(), None)?;
            socket.set_nonblocking(true)?;
            socket.bind(&local.into())?;
            Self::Udp::from_std(socket.into())
        })
    }
}

type Answer<T> = BoxFuture<'static, Result<BoxIter<T>, DnsError>>;

#[derive(Clone)]
struct ScopedDns {
    routes: Arc<Routes>,
    resolver: Arc<OnceCell<Resolver<Sockets>>>,
}

impl std::fmt::Debug for ScopedDns {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ScopedDns")
    }
}

impl ScopedDns {
    fn new(routes: Arc<Routes>) -> Self {
        Self {
            routes,
            resolver: Arc::default(),
        }
    }

    fn build(&self) -> Result<Resolver<Sockets>, DnsError> {
        let mut servers = Vec::new();
        {
            let list = self.routes.interfaces.borrow();
            for v4 in [true, false] {
                if let Some(nic) = list.select(&self.routes.policy, v4) {
                    for &ip in &nic.dns {
                        if ip.is_ipv4() == v4 && !ip.is_loopback() && !servers.contains(&ip) {
                            servers.push(ip);
                        }
                    }
                }
            }
        }
        // A local DNS stub chooses its own upstream interface. Prefer the
        // actual servers where available and never use a stub in strict mode.
        #[cfg(not(target_os = "android"))]
        if servers.is_empty() {
            let configured = hickory_resolver::system_conf::read_system_conf().ok();
            #[cfg(target_os = "linux")]
            let configured = if configured
                .as_ref()
                .is_some_and(|(c, _)| c.name_servers().iter().all(|s| s.ip.is_loopback()))
            {
                std::fs::read("/run/systemd/resolve/resolv.conf")
                    .ok()
                    .and_then(|data| hickory_resolver::system_conf::parse_resolv_conf(data).ok())
                    .or(configured)
            } else {
                configured
            };
            if let Some((config, _)) = configured {
                servers.extend(
                    config
                        .name_servers()
                        .iter()
                        .map(|s| s.ip)
                        .filter(|ip| !ip.is_loopback() || !self.routes.strict()),
                );
            }
        }
        if servers.is_empty() {
            return Err(e!(DnsError::NoResponse));
        }
        let config = ResolverConfig::from_parts(
            None,
            vec![],
            servers
                .into_iter()
                .map(NameServerConfig::udp_and_tcp)
                .collect(),
        );
        Resolver::builder_with_config(
            config,
            Sockets {
                routes: self.routes.clone(),
                tokio: TokioRuntimeProvider::new(),
            },
        )
        .build()
        .map_err(|_| e!(DnsError::NoResponse))
    }

    fn lookup<T: Send + 'static>(
        &self,
        host: String,
        kind: RecordType,
        extract: fn(&RData) -> Option<T>,
    ) -> Answer<T> {
        let this = self.clone();
        Box::pin(async move {
            let resolver = this
                .resolver
                .get_or_try_init(|| async {
                    let dns = this.clone();
                    tokio::task::spawn_blocking(move || dns.build())
                        .await
                        .map_err(|_| e!(DnsError::NoResponse))?
                })
                .await?;
            let result = resolver.lookup(host, kind).await.map_err(|err| {
                if err.is_nx_domain() {
                    e!(DnsError::NxDomain)
                } else {
                    e!(DnsError::NoResponse)
                }
            })?;
            let rows: Vec<_> = result
                .answers()
                .iter()
                .filter_map(|rec| extract(&rec.data))
                .collect();
            Ok(Box::new(rows.into_iter()) as BoxIter<T>)
        })
    }
}

impl dns::Resolver for ScopedDns {
    fn lookup_ipv4(&self, host: String) -> Answer<Ipv4Addr> {
        self.lookup(host, RecordType::A, |r| match r {
            RData::A(a) => Some(a.0),
            _ => None,
        })
    }
    fn lookup_ipv6(&self, host: String) -> Answer<Ipv6Addr> {
        self.lookup(host, RecordType::AAAA, |r| match r {
            RData::AAAA(a) => Some(a.0),
            _ => None,
        })
    }
    fn lookup_txt(&self, host: String) -> Answer<TxtRecordData> {
        self.lookup(host, RecordType::TXT, |r| match r {
            RData::TXT(txt) => Some(txt.txt_data.iter().cloned().collect()),
            _ => None,
        })
    }
    fn clear_cache(&self) {
        if let Some(resolver) = self.resolver.get() {
            resolver.clear_cache();
        }
    }
    fn reset(&self) -> Box<dyn dns::Resolver> {
        Box::new(Self::new(self.routes.clone()))
    }
}
