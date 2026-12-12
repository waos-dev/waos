//! Host [`Sockets`] implementation backed by `tokio::net`.

use std::io;
use std::net::{IpAddr, Shutdown, SocketAddr};
use std::sync::Arc;

use async_trait::async_trait;
use socket2::{SockRef, TcpKeepalive};
use tokio::net::{TcpListener as TokioTcpListener, TcpSocket, TcpStream, UdpSocket};

use crate::{
    LookupError, SocketError, Sockets, TcpConnection, TcpListener, TcpSocketOptions, UdpEndpoint,
    UdpSocketOptions,
};

const MAX_UDP_DATAGRAM: usize = 65_535;

/// Native host network stack backed by `tokio::net`.
#[derive(Default)]
pub struct HostSockets;

impl HostSockets {
    pub fn new() -> Self {
        Self
    }
}

#[async_trait]
impl Sockets for HostSockets {
    async fn resolve(&self, name: &str) -> Result<Vec<IpAddr>, LookupError> {
        if name.trim().is_empty() {
            return Err(LookupError::InvalidArgument);
        }
        if let Ok(ip) = name.parse::<IpAddr>() {
            return Ok(vec![ip]);
        }
        let addrs = tokio::net::lookup_host((name, 0))
            .await
            .map_err(|_| LookupError::NameUnresolvable)?;
        let mut ips = Vec::new();
        for addr in addrs {
            if !ips.contains(&addr.ip()) {
                ips.push(addr.ip());
            }
        }
        if ips.is_empty() {
            Err(LookupError::NameUnresolvable)
        } else {
            Ok(ips)
        }
    }

    async fn tcp_connect(
        &self,
        local: Option<SocketAddr>,
        remote: SocketAddr,
        options: &TcpSocketOptions,
    ) -> Result<Arc<dyn TcpConnection>, SocketError> {
        let socket = match remote {
            SocketAddr::V4(_) => TcpSocket::new_v4()?,
            SocketAddr::V6(_) => TcpSocket::new_v6()?,
        };
        apply_tcp_options(SockRef::from(&socket), remote.is_ipv6(), options)?;
        if let Some(bind_addr) = local {
            socket.bind(bind_addr)?;
        }
        let stream = socket.connect(remote).await?;
        Ok(Arc::new(HostTcpConnection::from_stream(stream)?))
    }

    fn tcp_listen(
        &self,
        local: SocketAddr,
        backlog: u32,
        options: &TcpSocketOptions,
    ) -> Result<Arc<dyn TcpListener>, SocketError> {
        let socket = match local {
            SocketAddr::V4(_) => TcpSocket::new_v4()?,
            SocketAddr::V6(_) => TcpSocket::new_v6()?,
        };
        apply_tcp_options(SockRef::from(&socket), local.is_ipv6(), options)?;
        socket.bind(local)?;
        let listener = socket.listen(backlog.max(1))?;
        let bound = listener.local_addr()?;
        Ok(Arc::new(HostTcpListener {
            inner: listener,
            local: bound,
        }))
    }

    fn udp_bind(
        &self,
        local: SocketAddr,
        options: &UdpSocketOptions,
    ) -> Result<Arc<dyn UdpEndpoint>, SocketError> {
        let std_socket = std::net::UdpSocket::bind(local)?;
        apply_udp_options(SockRef::from(&std_socket), local.is_ipv6(), options)?;
        std_socket.set_nonblocking(true)?;
        let socket = UdpSocket::from_std(std_socket)?;
        let bound = socket.local_addr()?;
        Ok(Arc::new(HostUdpEndpoint {
            inner: socket,
            local: bound,
        }))
    }
}

fn apply_tcp_options(
    sock: SockRef<'_>,
    is_ipv6: bool,
    options: &TcpSocketOptions,
) -> Result<(), SocketError> {
    if let Some(enabled) = options.keep_alive_enabled {
        sock.set_keepalive(enabled)?;
    }
    if options.keep_alive_idle.is_some()
        || options.keep_alive_interval.is_some()
        || options.keep_alive_count.is_some()
    {
        let mut ka = TcpKeepalive::new();
        if let Some(idle) = options.keep_alive_idle {
            ka = ka.with_time(idle);
        }
        #[cfg(not(target_os = "openbsd"))]
        if let Some(interval) = options.keep_alive_interval {
            ka = ka.with_interval(interval);
        }
        #[cfg(not(any(target_os = "windows", target_os = "openbsd")))]
        if let Some(count) = options.keep_alive_count {
            ka = ka.with_retries(count);
        }
        sock.set_tcp_keepalive(&ka)?;
    }
    if let Some(hop) = options.hop_limit {
        if is_ipv6 {
            sock.set_unicast_hops_v6(u32::from(hop))?;
        } else {
            sock.set_ttl_v4(u32::from(hop))?;
        }
    }
    if let Some(size) = options.recv_buf {
        sock.set_recv_buffer_size(size)?;
    }
    if let Some(size) = options.send_buf {
        sock.set_send_buffer_size(size)?;
    }
    Ok(())
}

fn apply_udp_options(
    sock: SockRef<'_>,
    is_ipv6: bool,
    options: &UdpSocketOptions,
) -> Result<(), SocketError> {
    if let Some(hop) = options.hop_limit {
        if is_ipv6 {
            sock.set_unicast_hops_v6(u32::from(hop))?;
        } else {
            sock.set_ttl_v4(u32::from(hop))?;
        }
    }
    if let Some(size) = options.recv_buf {
        sock.set_recv_buffer_size(size)?;
    }
    if let Some(size) = options.send_buf {
        sock.set_send_buffer_size(size)?;
    }
    Ok(())
}

struct HostTcpConnection {
    stream: TcpStream,
    local: SocketAddr,
    remote: SocketAddr,
}

impl HostTcpConnection {
    fn from_stream(stream: TcpStream) -> Result<Self, SocketError> {
        let local = stream.local_addr()?;
        let remote = stream.peer_addr()?;
        Ok(Self {
            stream,
            local,
            remote,
        })
    }
}

#[async_trait]
impl TcpConnection for HostTcpConnection {
    fn local_addr(&self) -> Result<SocketAddr, SocketError> {
        Ok(self.local)
    }

    fn remote_addr(&self) -> Result<SocketAddr, SocketError> {
        Ok(self.remote)
    }

    fn apply_options(&self, options: &TcpSocketOptions) -> Result<(), SocketError> {
        apply_tcp_options(SockRef::from(&self.stream), self.local.is_ipv6(), options)
    }

    async fn read(&self, max_len: usize) -> Result<Vec<u8>, SocketError> {
        let mut buf = vec![0u8; max_len.clamp(1, 64 * 1024)];
        loop {
            self.stream.readable().await?;
            match self.stream.try_read(&mut buf) {
                Ok(n) => {
                    buf.truncate(n);
                    return Ok(buf);
                }
                Err(err) if err.kind() == io::ErrorKind::WouldBlock => continue,
                Err(err) => return Err(err.into()),
            }
        }
    }

    async fn write(&self, data: &[u8]) -> Result<usize, SocketError> {
        loop {
            self.stream.writable().await?;
            match self.stream.try_write(data) {
                Ok(n) => return Ok(n),
                Err(err) if err.kind() == io::ErrorKind::WouldBlock => continue,
                Err(err) => return Err(err.into()),
            }
        }
    }

    async fn shutdown_write(&self) -> Result<(), SocketError> {
        SockRef::from(&self.stream).shutdown(Shutdown::Write)?;
        Ok(())
    }
}

struct HostTcpListener {
    inner: TokioTcpListener,
    local: SocketAddr,
}

#[async_trait]
impl TcpListener for HostTcpListener {
    fn local_addr(&self) -> Result<SocketAddr, SocketError> {
        Ok(self.local)
    }

    fn apply_options(&self, options: &TcpSocketOptions) -> Result<(), SocketError> {
        apply_tcp_options(SockRef::from(&self.inner), self.local.is_ipv6(), options)
    }

    async fn accept(&self) -> Result<Arc<dyn TcpConnection>, SocketError> {
        let (stream, _) = self.inner.accept().await?;
        Ok(Arc::new(HostTcpConnection::from_stream(stream)?))
    }
}

struct HostUdpEndpoint {
    inner: UdpSocket,
    local: SocketAddr,
}

#[async_trait]
impl UdpEndpoint for HostUdpEndpoint {
    fn local_addr(&self) -> Result<SocketAddr, SocketError> {
        Ok(self.local)
    }

    fn apply_options(&self, options: &UdpSocketOptions) -> Result<(), SocketError> {
        apply_udp_options(SockRef::from(&self.inner), self.local.is_ipv6(), options)
    }

    async fn send_to(&self, data: &[u8], remote: SocketAddr) -> Result<(), SocketError> {
        self.inner.send_to(data, remote).await?;
        Ok(())
    }

    async fn recv_from(&self) -> Result<(Vec<u8>, SocketAddr), SocketError> {
        let mut buf = vec![0u8; MAX_UDP_DATAGRAM];
        let (n, peer) = self.inner.recv_from(&mut buf).await?;
        buf.truncate(n);
        Ok((buf, peer))
    }
}

#[cfg(test)]
mod tests {
    use std::net::{Ipv4Addr, SocketAddrV4};

    use waos_kernel::RevokeGate;

    use super::*;
    use crate::SocketsHandle;

    #[tokio::test]
    async fn loopback_tcp_udp_dns_and_live_revocation() {
        let gate = RevokeGate::new();
        let handle = SocketsHandle::new(Arc::new(HostSockets::new()), gate.token());

        // DNS literal & localhost.
        let ips = handle.resolve("127.0.0.1").await.unwrap();
        assert_eq!(ips, vec![IpAddr::V4(Ipv4Addr::LOCALHOST)]);

        // TCP loopback echo with real OS socket options applied before & after connect.
        let bind = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0));
        let tcp_opts = TcpSocketOptions {
            keep_alive_enabled: Some(true),
            hop_limit: Some(42),
            ..Default::default()
        };
        let listener = handle.tcp_listen(bind, 16, &tcp_opts).unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            let conn = listener.accept().await.unwrap();
            let got = conn.read(64).await.unwrap();
            conn.write(&got).await.unwrap();
            conn.shutdown_write().await.unwrap();
        });

        let client = handle.tcp_connect(None, addr, &tcp_opts).await.unwrap();
        client.write(b"ping").await.unwrap();
        client.shutdown_write().await.unwrap();
        assert_eq!(client.read(64).await.unwrap(), b"ping");
        server.await.unwrap();

        // UDP loopback datagram with real OS socket options.
        let udp_opts = UdpSocketOptions {
            hop_limit: Some(33),
            ..Default::default()
        };
        let a = handle.udp_bind(bind, &udp_opts).unwrap();
        let b = handle.udp_bind(bind, &UdpSocketOptions::default()).unwrap();
        a.send_to(b"udp-hi", b.local_addr().unwrap()).await.unwrap();
        let (payload, from) = b.recv_from().await.unwrap();
        assert_eq!(payload, b"udp-hi");
        assert_eq!(from, a.local_addr().unwrap());

        // Live revocation blocks both new and already-open sockets.
        gate.revoke();
        assert_eq!(handle.resolve("127.0.0.1").await, Err(LookupError::Revoked));
        assert!(matches!(
            handle.udp_bind(bind, &UdpSocketOptions::default()),
            Err(SocketError::Revoked)
        ));
        assert!(matches!(
            a.send_to(b"after", b.local_addr().unwrap()).await,
            Err(SocketError::Revoked)
        ));
    }
}
