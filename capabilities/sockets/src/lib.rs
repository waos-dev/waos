//! Capability-based TCP, UDP, and DNS networking (`waos-cap-sockets`).
//!
//! Processes without `/svc/sockets` receive `AccessDenied` on all socket and DNS calls.
//! Processes granted a [`SocketsHandle`] can open TCP/UDP sockets and resolve DNS subject to live
//! revocation via [`RevokeToken`].

mod host;

use std::fmt;
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use waos_cap_permissions::{CapabilityProvider, Grant, PermissionError, PermissionRequest};
use waos_kernel::{Namespace, RevokeGate, RevokeToken};

pub use host::HostSockets;

/// Permission capability identifier for network sockets (`/svc/sockets`).
pub const CAP_SOCKETS: &str = "sockets";

/// Error returned by TCP/UDP socket operations.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SocketError {
    AccessDenied,
    NotSupported,
    InvalidArgument,
    OutOfMemory,
    Timeout,
    InvalidState,
    AddressNotBindable,
    AddressInUse,
    RemoteUnreachable,
    ConnectionRefused,
    ConnectionBroken,
    ConnectionReset,
    ConnectionAborted,
    DatagramTooLarge,
    Revoked,
    Other(String),
}

impl From<io::Error> for SocketError {
    fn from(err: io::Error) -> Self {
        match err.kind() {
            io::ErrorKind::PermissionDenied => SocketError::AccessDenied,
            io::ErrorKind::Unsupported => SocketError::NotSupported,
            io::ErrorKind::InvalidInput => SocketError::InvalidArgument,
            io::ErrorKind::OutOfMemory => SocketError::OutOfMemory,
            io::ErrorKind::TimedOut => SocketError::Timeout,
            io::ErrorKind::AddrNotAvailable => SocketError::AddressNotBindable,
            io::ErrorKind::AddrInUse => SocketError::AddressInUse,
            io::ErrorKind::HostUnreachable | io::ErrorKind::NetworkUnreachable => {
                SocketError::RemoteUnreachable
            }
            io::ErrorKind::ConnectionRefused => SocketError::ConnectionRefused,
            io::ErrorKind::BrokenPipe => SocketError::ConnectionBroken,
            io::ErrorKind::ConnectionReset => SocketError::ConnectionReset,
            io::ErrorKind::ConnectionAborted => SocketError::ConnectionAborted,
            _ => SocketError::Other(err.to_string()),
        }
    }
}

impl fmt::Display for SocketError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SocketError::AccessDenied => f.write_str("access denied"),
            SocketError::NotSupported => f.write_str("not supported"),
            SocketError::InvalidArgument => f.write_str("invalid argument"),
            SocketError::OutOfMemory => f.write_str("out of memory"),
            SocketError::Timeout => f.write_str("timed out"),
            SocketError::InvalidState => f.write_str("invalid socket state"),
            SocketError::AddressNotBindable => f.write_str("address not bindable"),
            SocketError::AddressInUse => f.write_str("address in use"),
            SocketError::RemoteUnreachable => f.write_str("remote unreachable"),
            SocketError::ConnectionRefused => f.write_str("connection refused"),
            SocketError::ConnectionBroken => f.write_str("connection broken"),
            SocketError::ConnectionReset => f.write_str("connection reset"),
            SocketError::ConnectionAborted => f.write_str("connection aborted"),
            SocketError::DatagramTooLarge => f.write_str("datagram too large"),
            SocketError::Revoked => f.write_str("sockets capability revoked"),
            SocketError::Other(msg) => f.write_str(msg),
        }
    }
}

impl std::error::Error for SocketError {}

/// Error returned by DNS resolution (`ip-name-lookup`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LookupError {
    AccessDenied,
    InvalidArgument,
    NameUnresolvable,
    TemporaryResolverFailure,
    PermanentResolverFailure,
    Revoked,
    Other(String),
}

impl fmt::Display for LookupError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LookupError::AccessDenied => f.write_str("access denied"),
            LookupError::InvalidArgument => f.write_str("invalid hostname"),
            LookupError::NameUnresolvable => f.write_str("name unresolvable"),
            LookupError::TemporaryResolverFailure => f.write_str("temporary resolver failure"),
            LookupError::PermanentResolverFailure => f.write_str("permanent resolver failure"),
            LookupError::Revoked => f.write_str("sockets capability revoked"),
            LookupError::Other(msg) => f.write_str(msg),
        }
    }
}

impl std::error::Error for LookupError {}

/// Socket options applied to TCP connections and listeners.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TcpSocketOptions {
    pub keep_alive_enabled: Option<bool>,
    pub keep_alive_idle: Option<Duration>,
    pub keep_alive_interval: Option<Duration>,
    pub keep_alive_count: Option<u32>,
    pub hop_limit: Option<u8>,
    pub recv_buf: Option<usize>,
    pub send_buf: Option<usize>,
}

/// Socket options applied to UDP endpoints.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UdpSocketOptions {
    pub hop_limit: Option<u8>,
    pub recv_buf: Option<usize>,
    pub send_buf: Option<usize>,
}

/// Connected bidirectional TCP stream.
#[async_trait]
pub trait TcpConnection: Send + Sync + 'static {
    fn local_addr(&self) -> Result<SocketAddr, SocketError>;
    fn remote_addr(&self) -> Result<SocketAddr, SocketError>;
    fn apply_options(&self, _options: &TcpSocketOptions) -> Result<(), SocketError> {
        Ok(())
    }
    async fn read(&self, max_len: usize) -> Result<Vec<u8>, SocketError>;
    async fn write(&self, data: &[u8]) -> Result<usize, SocketError>;
    async fn shutdown_write(&self) -> Result<(), SocketError>;
}

/// Listening TCP socket accepting incoming connections.
#[async_trait]
pub trait TcpListener: Send + Sync + 'static {
    fn local_addr(&self) -> Result<SocketAddr, SocketError>;
    fn apply_options(&self, _options: &TcpSocketOptions) -> Result<(), SocketError> {
        Ok(())
    }
    async fn accept(&self) -> Result<Arc<dyn TcpConnection>, SocketError>;
}

/// Bound UDP socket sending and receiving datagrams.
#[async_trait]
pub trait UdpEndpoint: Send + Sync + 'static {
    fn local_addr(&self) -> Result<SocketAddr, SocketError>;
    fn apply_options(&self, _options: &UdpSocketOptions) -> Result<(), SocketError> {
        Ok(())
    }
    async fn send_to(&self, data: &[u8], remote: SocketAddr) -> Result<(), SocketError>;
    async fn recv_from(&self) -> Result<(Vec<u8>, SocketAddr), SocketError>;
}

/// Host network socket provider trait (implemented by [`HostSockets`] or in-memory test fakes).
#[async_trait]
pub trait Sockets: Send + Sync + 'static {
    async fn resolve(&self, name: &str) -> Result<Vec<IpAddr>, LookupError>;
    async fn tcp_connect(
        &self,
        local: Option<SocketAddr>,
        remote: SocketAddr,
        options: &TcpSocketOptions,
    ) -> Result<Arc<dyn TcpConnection>, SocketError>;
    fn tcp_listen(
        &self,
        local: SocketAddr,
        backlog: u32,
        options: &TcpSocketOptions,
    ) -> Result<Arc<dyn TcpListener>, SocketError>;
    fn udp_bind(
        &self,
        local: SocketAddr,
        options: &UdpSocketOptions,
    ) -> Result<Arc<dyn UdpEndpoint>, SocketError>;
}

/// Live-revocable capability handle to [`Sockets`] bound at `/svc/sockets`.
#[derive(Clone)]
pub struct SocketsHandle {
    inner: Arc<dyn Sockets>,
    revoke: RevokeToken,
}

impl SocketsHandle {
    pub fn new(inner: Arc<dyn Sockets>, revoke: RevokeToken) -> Self {
        Self { inner, revoke }
    }

    pub fn revoke_token(&self) -> &RevokeToken {
        &self.revoke
    }

    pub fn is_revoked(&self) -> bool {
        self.revoke.is_revoked()
    }

    fn check_alive(&self) -> Result<(), SocketError> {
        if self.revoke.is_revoked() {
            Err(SocketError::Revoked)
        } else {
            Ok(())
        }
    }

    pub async fn resolve(&self, name: &str) -> Result<Vec<IpAddr>, LookupError> {
        if self.revoke.is_revoked() {
            return Err(LookupError::Revoked);
        }
        tokio::select! {
            biased;
            () = self.revoke.wait_revoked() => Err(LookupError::Revoked),
            res = self.inner.resolve(name) => res,
        }
    }

    pub async fn tcp_connect(
        &self,
        local: Option<SocketAddr>,
        remote: SocketAddr,
        options: &TcpSocketOptions,
    ) -> Result<Arc<dyn TcpConnection>, SocketError> {
        self.check_alive()?;
        let conn = tokio::select! {
            biased;
            () = self.revoke.wait_revoked() => return Err(SocketError::Revoked),
            res = self.inner.tcp_connect(local, remote, options) => res?,
        };
        Ok(Arc::new(RevocableTcpConnection {
            inner: conn,
            revoke: self.revoke.clone(),
        }))
    }

    pub fn tcp_listen(
        &self,
        local: SocketAddr,
        backlog: u32,
        options: &TcpSocketOptions,
    ) -> Result<Arc<dyn TcpListener>, SocketError> {
        self.check_alive()?;
        let listener = self.inner.tcp_listen(local, backlog, options)?;
        Ok(Arc::new(RevocableTcpListener {
            inner: listener,
            revoke: self.revoke.clone(),
        }))
    }

    pub fn udp_bind(
        &self,
        local: SocketAddr,
        options: &UdpSocketOptions,
    ) -> Result<Arc<dyn UdpEndpoint>, SocketError> {
        self.check_alive()?;
        let endpoint = self.inner.udp_bind(local, options)?;
        Ok(Arc::new(RevocableUdpEndpoint {
            inner: endpoint,
            revoke: self.revoke.clone(),
        }))
    }
}

struct RevocableTcpConnection {
    inner: Arc<dyn TcpConnection>,
    revoke: RevokeToken,
}

#[async_trait]
impl TcpConnection for RevocableTcpConnection {
    fn local_addr(&self) -> Result<SocketAddr, SocketError> {
        self.inner.local_addr()
    }

    fn remote_addr(&self) -> Result<SocketAddr, SocketError> {
        self.inner.remote_addr()
    }

    fn apply_options(&self, options: &TcpSocketOptions) -> Result<(), SocketError> {
        if self.revoke.is_revoked() {
            return Err(SocketError::Revoked);
        }
        self.inner.apply_options(options)
    }

    async fn read(&self, max_len: usize) -> Result<Vec<u8>, SocketError> {
        if self.revoke.is_revoked() {
            return Err(SocketError::Revoked);
        }
        tokio::select! {
            biased;
            () = self.revoke.wait_revoked() => Err(SocketError::Revoked),
            res = self.inner.read(max_len) => res,
        }
    }

    async fn write(&self, data: &[u8]) -> Result<usize, SocketError> {
        if self.revoke.is_revoked() {
            return Err(SocketError::Revoked);
        }
        tokio::select! {
            biased;
            () = self.revoke.wait_revoked() => Err(SocketError::Revoked),
            res = self.inner.write(data) => res,
        }
    }

    async fn shutdown_write(&self) -> Result<(), SocketError> {
        if self.revoke.is_revoked() {
            return Err(SocketError::Revoked);
        }
        self.inner.shutdown_write().await
    }
}

struct RevocableTcpListener {
    inner: Arc<dyn TcpListener>,
    revoke: RevokeToken,
}

#[async_trait]
impl TcpListener for RevocableTcpListener {
    fn local_addr(&self) -> Result<SocketAddr, SocketError> {
        self.inner.local_addr()
    }

    fn apply_options(&self, options: &TcpSocketOptions) -> Result<(), SocketError> {
        if self.revoke.is_revoked() {
            return Err(SocketError::Revoked);
        }
        self.inner.apply_options(options)
    }

    async fn accept(&self) -> Result<Arc<dyn TcpConnection>, SocketError> {
        if self.revoke.is_revoked() {
            return Err(SocketError::Revoked);
        }
        let conn = tokio::select! {
            biased;
            () = self.revoke.wait_revoked() => return Err(SocketError::Revoked),
            res = self.inner.accept() => res?,
        };
        Ok(Arc::new(RevocableTcpConnection {
            inner: conn,
            revoke: self.revoke.clone(),
        }))
    }
}

struct RevocableUdpEndpoint {
    inner: Arc<dyn UdpEndpoint>,
    revoke: RevokeToken,
}

#[async_trait]
impl UdpEndpoint for RevocableUdpEndpoint {
    fn local_addr(&self) -> Result<SocketAddr, SocketError> {
        self.inner.local_addr()
    }

    fn apply_options(&self, options: &UdpSocketOptions) -> Result<(), SocketError> {
        if self.revoke.is_revoked() {
            return Err(SocketError::Revoked);
        }
        self.inner.apply_options(options)
    }

    async fn send_to(&self, data: &[u8], remote: SocketAddr) -> Result<(), SocketError> {
        if self.revoke.is_revoked() {
            return Err(SocketError::Revoked);
        }
        tokio::select! {
            biased;
            () = self.revoke.wait_revoked() => Err(SocketError::Revoked),
            res = self.inner.send_to(data, remote) => res,
        }
    }

    async fn recv_from(&self) -> Result<(Vec<u8>, SocketAddr), SocketError> {
        if self.revoke.is_revoked() {
            return Err(SocketError::Revoked);
        }
        tokio::select! {
            biased;
            () = self.revoke.wait_revoked() => Err(SocketError::Revoked),
            res = self.inner.recv_from() => res,
        }
    }
}

/// `CapabilityProvider` that grants a revocable [`SocketsHandle`] at `/svc/sockets`.
pub struct SocketsProvider {
    sockets: Arc<dyn Sockets>,
}

impl SocketsProvider {
    pub fn new(sockets: Arc<dyn Sockets>) -> Self {
        Self { sockets }
    }
}

#[async_trait]
impl CapabilityProvider for SocketsProvider {
    fn capability(&self) -> &str {
        CAP_SOCKETS
    }

    async fn grant(
        &self,
        _requester: &str,
        _request: &PermissionRequest,
    ) -> Result<Grant, PermissionError> {
        let gate = RevokeGate::new();
        let handle = Arc::new(SocketsHandle::new(self.sockets.clone(), gate.token()));
        Ok(Grant::new()
            .bind(Namespace::service_path(CAP_SOCKETS), handle)
            .with_revoke(gate))
    }
}
