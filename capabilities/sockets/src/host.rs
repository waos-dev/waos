//! Host [`Sockets`] implementation backed by `tokio::net`.

use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;

use async_trait::async_trait;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::{TcpListener as TokioTcpListener, TcpSocket, TcpStream, UdpSocket};
use tokio::sync::Mutex;

use crate::{LookupError, SocketError, Sockets, TcpConnection, TcpListener, UdpEndpoint};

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
    ) -> Result<Arc<dyn TcpConnection>, SocketError> {
        let stream = match local {
            Some(bind_addr) => {
                let socket = match remote {
                    SocketAddr::V4(_) => TcpSocket::new_v4()?,
                    SocketAddr::V6(_) => TcpSocket::new_v6()?,
                };
                socket.bind(bind_addr)?;
                socket.connect(remote).await?
            }
            None => TcpStream::connect(remote).await?,
        };
        Ok(Arc::new(HostTcpConnection::from_stream(stream)?))
    }

    fn tcp_listen(
        &self,
        local: SocketAddr,
        backlog: u32,
    ) -> Result<Arc<dyn TcpListener>, SocketError> {
        let socket = match local {
            SocketAddr::V4(_) => TcpSocket::new_v4()?,
            SocketAddr::V6(_) => TcpSocket::new_v6()?,
        };
        socket.bind(local)?;
        let listener = socket.listen(backlog.max(1))?;
        let bound = listener.local_addr()?;
        Ok(Arc::new(HostTcpListener {
            inner: listener,
            local: bound,
        }))
    }

    fn udp_bind(&self, local: SocketAddr) -> Result<Arc<dyn UdpEndpoint>, SocketError> {
        let std_socket = std::net::UdpSocket::bind(local)?;
        std_socket.set_nonblocking(true)?;
        let socket = UdpSocket::from_std(std_socket)?;
        let bound = socket.local_addr()?;
        Ok(Arc::new(HostUdpEndpoint {
            inner: socket,
            local: bound,
        }))
    }
}

struct HostTcpConnection {
    reader: Mutex<OwnedReadHalf>,
    writer: Mutex<OwnedWriteHalf>,
    local: SocketAddr,
    remote: SocketAddr,
}

impl HostTcpConnection {
    fn from_stream(stream: TcpStream) -> Result<Self, SocketError> {
        let local = stream.local_addr()?;
        let remote = stream.peer_addr()?;
        let (read_half, write_half) = stream.into_split();
        Ok(Self {
            reader: Mutex::new(read_half),
            writer: Mutex::new(write_half),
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

    async fn read(&self, max_len: usize) -> Result<Vec<u8>, SocketError> {
        let mut buf = vec![0u8; max_len.clamp(1, 64 * 1024)];
        let n = self.reader.lock().await.read(&mut buf).await?;
        buf.truncate(n);
        Ok(buf)
    }

    async fn write(&self, data: &[u8]) -> Result<usize, SocketError> {
        let n = self.writer.lock().await.write(data).await?;
        Ok(n)
    }

    async fn shutdown_write(&self) -> Result<(), SocketError> {
        self.writer.lock().await.shutdown().await?;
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

        // TCP loopback echo.
        let bind = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0));
        let listener = handle.tcp_listen(bind, 16).unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            let conn = listener.accept().await.unwrap();
            let got = conn.read(64).await.unwrap();
            conn.write(&got).await.unwrap();
            conn.shutdown_write().await.unwrap();
        });

        let client = handle.tcp_connect(None, addr).await.unwrap();
        client.write(b"ping").await.unwrap();
        client.shutdown_write().await.unwrap();
        assert_eq!(client.read(64).await.unwrap(), b"ping");
        server.await.unwrap();

        // UDP loopback datagram.
        let a = handle.udp_bind(bind).unwrap();
        let b = handle.udp_bind(bind).unwrap();
        a.send_to(b"udp-hi", b.local_addr().unwrap()).await.unwrap();
        let (payload, from) = b.recv_from().await.unwrap();
        assert_eq!(payload, b"udp-hi");
        assert_eq!(from, a.local_addr().unwrap());

        // Live revocation blocks both new and already-open sockets.
        gate.revoke();
        assert_eq!(handle.resolve("127.0.0.1").await, Err(LookupError::Revoked));
        assert!(matches!(handle.udp_bind(bind), Err(SocketError::Revoked)));
        assert!(matches!(
            a.send_to(b"after", b.local_addr().unwrap()).await,
            Err(SocketError::Revoked)
        ));
    }
}
