use iroh::endpoint::{BindOpts, Builder, ClientNetwork, PortmapperConfig};
use socket2::{Domain, SockRef, Socket, Type};
use std::net::{Ipv4Addr, Ipv6Addr};
use tokio::net::{TcpListener, TcpSocket, TcpStream};

use super::*;

fn wildcard(v4: bool, port: u16) -> SocketAddr {
    if v4 {
        (Ipv4Addr::UNSPECIFIED, port).into()
    } else {
        (Ipv6Addr::UNSPECIFIED, port).into()
    }
}

impl Network {
    pub(crate) fn endpoint(&self, mut builder: Builder, port: u16) -> crate::Result<Builder> {
        builder = builder.client_network(self.routes.clone());
        if let Some(resolver) = &self.resolver {
            let routes = self.routes.clone();
            builder = builder
                .portmapper_config(PortmapperConfig::Disabled)
                .dns_resolver(resolver.clone())
                .udp_bind_options(netwatch::BindOptions::new().configure_socket(
                    move |socket, family| {
                        routes.bind(
                            &SockRef::from(&socket),
                            family == netwatch::IpFamily::V4,
                            None,
                        )
                    },
                ));
        }
        if port != 0 || self.routes.strict() {
            builder = builder.clear_ip_transports();
            let mut added = false;
            for v4 in [true, false] {
                if !self.routes.enabled(v4) {
                    continue;
                }
                let required = !added
                    || self.routes.strict()
                    || self.ips().iter().any(|ip| ip.is_ipv4() == v4);
                builder = builder
                    .bind_addr_with_opts(
                        wildcard(v4, port),
                        BindOpts::default().set_is_required(required),
                    )
                    .map_err(|_| CoreError::invalid("Invalid UDP listen address"))?;
                added = true;
            }
            if !added {
                return Err(unavailable());
            }
        }
        Ok(builder)
    }

    pub(crate) fn route_source(&self, target: SocketAddr) -> io::Result<IpAddr> {
        let socket = Socket::new(Domain::for_address(target), Type::DGRAM, None)?;
        self.routes.bind(&socket, target.is_ipv4(), None)?;
        socket.connect(&target.into())?;
        socket
            .local_addr()?
            .as_socket()
            .map(|addr| addr.ip())
            .ok_or(io::ErrorKind::AddrNotAvailable.into())
    }

    /// Keep additional ports on the established route, including platform network binding.
    pub(crate) fn parallel_udp(
        &self,
        source: Option<IpAddr>,
        target: SocketAddr,
    ) -> io::Result<tokio::net::UdpSocket> {
        let target = self
            .peer_socket(target)
            .ok_or(io::ErrorKind::AddrNotAvailable)?;
        let socket = Socket::new(Domain::for_address(target), Type::DGRAM, None)?;
        self.routes.bind(&socket, target.is_ipv4(), source)?;
        if let Some(ip) = source {
            let mut local = SocketAddr::new(ip, 0);
            // iroh exposes the local IP without the zone required for a link-local bind.
            if let (SocketAddr::V6(local), SocketAddr::V6(peer)) = (&mut local, target)
                && local.ip().is_unicast_link_local()
            {
                local.set_scope_id(peer.scope_id());
            }
            socket.bind(&local.into())?;
        }
        socket.connect(&target.into())?;
        socket.set_nonblocking(true)?;
        tokio::net::UdpSocket::from_std(socket.into())
    }

    /// The punch listener and its simultaneous opens share the exact source port.
    pub(crate) fn tcp_socket(&self, source: SocketAddr) -> io::Result<TcpSocket> {
        let socket = self.routes.tcp(source.is_ipv4(), Some(source.ip()))?;
        socket.set_reuseaddr(true)?;
        #[cfg(unix)]
        socket.set_reuseport(true)?;
        socket.bind(source)?;
        Ok(socket)
    }

    pub(crate) fn tcp_listeners(&self, port: u16) -> io::Result<Vec<TcpListener>> {
        let mut listeners = Vec::new();
        for v4 in [true, false] {
            if !self.routes.enabled(v4) {
                continue;
            }
            let socket = match self.routes.tcp(v4, None) {
                Ok(socket) => socket,
                Err(_)
                    if !v4 && !listeners.is_empty() && !self.ips().iter().any(IpAddr::is_ipv6) =>
                {
                    continue;
                }
                Err(err) => return Err(err),
            };
            #[cfg(unix)]
            socket.set_reuseaddr(true)?;
            if !v4 {
                SockRef::from(&socket).set_only_v6(true)?;
            }
            // On Windows an outbound interface setting does not restrict accept().
            #[cfg(windows)]
            let local = self
                .routes
                .interfaces
                .borrow()
                .select(&self.routes.policy, v4)
                .and_then(|nic| nic.source(v4))
                .map(|ip| SocketAddr::new(ip, port))
                .unwrap_or_else(|| wildcard(v4, port));
            #[cfg(not(windows))]
            let local = wildcard(v4, port);
            socket.bind(local)?;
            listeners.push(socket.listen(128)?);
        }
        if listeners.is_empty() {
            return Err(io::ErrorKind::AddrNotAvailable.into());
        }
        Ok(listeners)
    }

    pub(crate) async fn connect_tcp(&self, target: SocketAddr) -> io::Result<TcpStream> {
        let stream = self
            .routes
            .tcp(target.is_ipv4(), None)?
            .connect(target)
            .await?;
        if self.routes.strict() && !self.source_permitted(stream.local_addr()?.ip()) {
            return Err(io::ErrorKind::AddrNotAvailable.into());
        }
        Ok(stream)
    }
}

impl Routes {
    fn enabled(&self, v4: bool) -> bool {
        !self.strict() || self.interfaces.borrow().select(&self.policy, v4).is_some()
    }

    pub(super) fn tcp(&self, v4: bool, source: Option<IpAddr>) -> io::Result<TcpSocket> {
        let socket = if v4 {
            TcpSocket::new_v4()?
        } else {
            TcpSocket::new_v6()?
        };
        self.bind(&SockRef::from(&socket), v4, source)?;
        Ok(socket)
    }

    pub(super) fn bind(&self, socket: &Socket, v4: bool, source: Option<IpAddr>) -> io::Result<()> {
        if self.policy == Egress::System
            || (!self.strict() && source.is_some() && source == self.bind_ip)
        {
            return Ok(());
        }
        let list = self.interfaces.borrow();
        let Some(nic) = list.select(&self.policy, v4) else {
            return if self.strict() {
                Err(io::ErrorKind::AddrNotAvailable.into())
            } else {
                Ok(())
            };
        };
        match bind_device(socket, nic, v4) {
            Err(error) if !self.strict() => {
                tracing::debug!(%error, "Using the system network for this socket");
                Ok(())
            }
            result => result,
        }
    }
}

impl ClientNetwork for Routes {
    fn tcp_socket(&self, remote: SocketAddr) -> io::Result<TcpSocket> {
        self.tcp(remote.is_ipv4(), None)
    }

    fn allows_local_ip(&self, ip: IpAddr) -> bool {
        let list = self.interfaces.borrow();
        list.select(&self.policy, ip.is_ipv4())
            .map_or(!self.strict(), |nic| nic.addresses.contains(&ip))
    }

    fn connected(&self, url: &RelayUrl, local: SocketAddr) {
        self.relays.write().unwrap().insert(url.clone(), local.ip());
    }

    fn http_client(&self, builder: reqwest::ClientBuilder) -> reqwest::ClientBuilder {
        #[cfg(any(target_os = "linux", target_vendor = "apple"))]
        {
            let list = self.interfaces.borrow();
            if let Some(nic) = list
                .select(&self.policy, true)
                .or_else(|| list.select(&self.policy, false))
            {
                return builder.interface(&nic.device);
            }
        }
        builder
    }
}

#[cfg(target_os = "linux")]
fn bind_device(socket: &Socket, nic: &Interface, _v4: bool) -> io::Result<()> {
    socket.bind_device(Some(nic.device.as_bytes()))
}

#[cfg(target_vendor = "apple")]
fn bind_device(socket: &Socket, nic: &Interface, v4: bool) -> io::Result<()> {
    let index = std::num::NonZeroU32::new(nic.index).ok_or(io::ErrorKind::AddrNotAvailable)?;
    if v4 {
        socket.bind_device_by_index_v4(Some(index))
    } else {
        socket.bind_device_by_index_v6(Some(index))
    }
}

#[cfg(windows)]
fn bind_device(socket: &Socket, nic: &Interface, v4: bool) -> io::Result<()> {
    use std::os::windows::io::AsRawSocket;
    use windows_sys::Win32::Networking::WinSock::{
        IP_UNICAST_IF, IPPROTO_IP, IPPROTO_IPV6, IPV6_UNICAST_IF, SOCKET, SOCKET_ERROR,
        WSAGetLastError, setsockopt,
    };
    let (level, key, index) = if v4 {
        (IPPROTO_IP, IP_UNICAST_IF, nic.index.to_be())
    } else {
        (IPPROTO_IPV6, IPV6_UNICAST_IF, nic.index)
    };
    // Winsock takes IPv4 interface indices in network byte order, IPv6 in host order.
    let result = unsafe {
        setsockopt(
            socket.as_raw_socket() as SOCKET,
            level,
            key,
            std::ptr::from_ref(&index).cast(),
            size_of::<u32>() as i32,
        )
    };
    if result == SOCKET_ERROR {
        Err(io::Error::from_raw_os_error(unsafe { WSAGetLastError() }))
    } else {
        Ok(())
    }
}

#[cfg(target_os = "android")]
fn bind_device(socket: &Socket, nic: &Interface, _v4: bool) -> io::Result<()> {
    use std::os::fd::AsRawFd;
    #[link(name = "android")]
    unsafe extern "C" {
        fn android_setsocknetwork(network: u64, fd: i32) -> i32;
    }
    let handle = nic.network_handle.ok_or(io::ErrorKind::AddrNotAvailable)?;
    if unsafe { android_setsocknetwork(handle, socket.as_raw_fd()) } == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[cfg(not(any(
    target_os = "linux",
    target_os = "android",
    target_vendor = "apple",
    windows
)))]
fn bind_device(_socket: &Socket, _nic: &Interface, _v4: bool) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}
