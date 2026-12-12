//! Standalone WASI 0.3 sockets bridge (`wasi:sockets/types@0.3.0` and
//! `wasi:sockets/ip-name-lookup@0.3.0`) over `waos-cap-sockets`.
//!
//! Default-deny sandbox: processes without `/svc/sockets` load cleanly (allowing Rust `std::net` /
//! `tokio` binaries to link) and receive `ErrorCode::AccessDenied` on socket creation and DNS
//! lookup. Processes granted a [`SocketsHandle`] get full live-revocable TCP, UDP, and DNS.

mod convert;
mod streams;

use std::iter;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use tokio::sync::oneshot;
use waos_cap_sockets::{
    CAP_SOCKETS, SocketsHandle, TcpConnection, TcpListener, TcpSocketOptions, UdpEndpoint,
    UdpSocketOptions,
};
use waos_kernel::{HandleId, Namespace, ProcessEnv, ProcessHandle};
use waos_runner_wasm::{Interface, WasmProcess};
use wasmtime::component::{
    Access, Accessor, FutureReader, HasData, Linker, Resource, StreamReader,
};

use convert::{
    family_matches, from_wit_addr, to_error_code, to_lookup_error, to_wit_addr, to_wit_ip,
    unspecified_addr,
};
use streams::{TcpAcceptor, TcpReader, TcpWriter};

/// Binds a [`SocketsHandle`] into `env` at `/svc/sockets`.
pub fn with_sockets(env: ProcessEnv, sockets: Arc<SocketsHandle>) -> ProcessEnv {
    env.bind(Namespace::service_path(CAP_SOCKETS), sockets)
}

pub(crate) mod bindings {
    wasmtime::component::bindgen!({
        inline: "
            package waos:host;
            world host {
                import wasi:sockets/types@0.3.0;
                import wasi:sockets/ip-name-lookup@0.3.0;
            }
        ",
        path: [
            "../wasi-clocks/wit/wasi-clocks",
            "wit/wasi-sockets",
        ],
        imports: {
            "wasi:sockets/types.[method]tcp-socket.listen": store | trappable,
            "wasi:sockets/types.[method]tcp-socket.send": store | trappable,
            "wasi:sockets/types.[method]tcp-socket.receive": store | trappable,
            default: trappable,
        },
        with: {
            "wasi:sockets/types.tcp-socket": super::TcpSocketResource,
            "wasi:sockets/types.udp-socket": super::UdpSocketResource,
        },
    });
}

use bindings::wasi::clocks::types::Duration;
use bindings::wasi::sockets::ip_name_lookup;
use bindings::wasi::sockets::types::{
    self, ErrorCode, IpAddress, IpAddressFamily, IpSocketAddress,
};

pub(crate) enum TcpSocketState {
    Unbound,
    Bound(SocketAddr),
    Connected(Arc<dyn TcpConnection>),
    Listening(Arc<dyn TcpListener>),
}

struct TcpSocketInner {
    state: TcpSocketState,
    backlog: u32,
    keep_alive_enabled: bool,
    keep_alive_idle: Duration,
    keep_alive_interval: Duration,
    keep_alive_count: u32,
    hop_limit: u8,
    recv_buf: u64,
    send_buf: u64,
    options: TcpSocketOptions,
}

impl TcpSocketInner {
    fn apply_live(&self, delta: &TcpSocketOptions) -> Result<(), ErrorCode> {
        match &self.state {
            TcpSocketState::Connected(conn) => conn.apply_options(delta).map_err(to_error_code),
            TcpSocketState::Listening(listener) => {
                listener.apply_options(delta).map_err(to_error_code)
            }
            TcpSocketState::Unbound | TcpSocketState::Bound(_) => Ok(()),
        }
    }
}

pub struct TcpSocketResource {
    sockets: Arc<SocketsHandle>,
    family: IpAddressFamily,
    inner: Mutex<TcpSocketInner>,
}

impl TcpSocketResource {
    pub(crate) fn new_with_state(
        sockets: Arc<SocketsHandle>,
        family: IpAddressFamily,
        state: TcpSocketState,
    ) -> Self {
        Self {
            sockets,
            family,
            inner: Mutex::new(TcpSocketInner {
                state,
                backlog: 128,
                keep_alive_enabled: false,
                keep_alive_idle: 7_200_000_000_000,
                keep_alive_interval: 75_000_000_000,
                keep_alive_count: 9,
                hop_limit: 64,
                recv_buf: 65_536,
                send_buf: 65_536,
                options: TcpSocketOptions::default(),
            }),
        }
    }
}

enum UdpSocketState {
    Unbound,
    Bound {
        endpoint: Arc<dyn UdpEndpoint>,
        peer: Option<SocketAddr>,
    },
}

struct UdpSocketInner {
    state: UdpSocketState,
    hop_limit: u8,
    recv_buf: u64,
    send_buf: u64,
    options: UdpSocketOptions,
}

impl UdpSocketInner {
    fn apply_live(&self, delta: &UdpSocketOptions) -> Result<(), ErrorCode> {
        match &self.state {
            UdpSocketState::Bound { endpoint, .. } => {
                endpoint.apply_options(delta).map_err(to_error_code)
            }
            UdpSocketState::Unbound => Ok(()),
        }
    }
}

pub struct UdpSocketResource {
    sockets: Arc<SocketsHandle>,
    family: IpAddressFamily,
    inner: Mutex<UdpSocketInner>,
}

impl UdpSocketResource {
    fn new(sockets: Arc<SocketsHandle>, family: IpAddressFamily) -> Self {
        Self {
            sockets,
            family,
            inner: Mutex::new(UdpSocketInner {
                state: UdpSocketState::Unbound,
                hop_limit: 64,
                recv_buf: 65_536,
                send_buf: 65_536,
                options: UdpSocketOptions::default(),
            }),
        }
    }
}

struct SocketsHost;

impl HasData for SocketsHost {
    type Data<'a> = SocketsView<'a>;
}

struct SocketsView<'a>(&'a mut ProcessHandle);

impl SocketsView<'_> {
    fn sockets_cap(&self) -> Option<Arc<SocketsHandle>> {
        self.0
            .namespace()
            .get::<SocketsHandle>(&Namespace::service_path(CAP_SOCKETS))
    }

    fn tcp(&self, res: &Resource<TcpSocketResource>) -> wasmtime::Result<Arc<TcpSocketResource>> {
        Ok(self
            .0
            .handles()
            .get::<TcpSocketResource>(HandleId::from_raw(res.rep()))?)
    }

    fn udp(&self, res: &Resource<UdpSocketResource>) -> wasmtime::Result<Arc<UdpSocketResource>> {
        Ok(self
            .0
            .handles()
            .get::<UdpSocketResource>(HandleId::from_raw(res.rep()))?)
    }
}

pub struct SocketsBridge;

impl Interface for SocketsBridge {
    fn add_to_linker(&self, linker: &mut Linker<WasmProcess>) -> wasmtime::Result<()> {
        fn view(wp: &mut WasmProcess) -> SocketsView<'_> {
            SocketsView(wp.process_mut())
        }
        types::add_to_linker::<_, SocketsHost>(linker, view)?;
        ip_name_lookup::add_to_linker::<_, SocketsHost>(linker, view)
    }
}

impl types::Host for SocketsView<'_> {}

impl ip_name_lookup::Host for SocketsView<'_> {}

impl<T: Send + 'static> ip_name_lookup::HostWithStore<T> for SocketsHost {
    async fn resolve_addresses(
        accessor: &Accessor<T, Self>,
        name: String,
    ) -> wasmtime::Result<Result<Vec<IpAddress>, ip_name_lookup::ErrorCode>> {
        let Some(cap) = accessor.with(|mut access| access.get().sockets_cap()) else {
            return Ok(Err(ip_name_lookup::ErrorCode::AccessDenied));
        };
        match cap.resolve(&name).await {
            Ok(ips) => Ok(Ok(ips.into_iter().map(to_wit_ip).collect())),
            Err(err) => Ok(Err(to_lookup_error(err))),
        }
    }
}

impl types::HostTcpSocket for SocketsView<'_> {
    fn create(
        &mut self,
        address_family: IpAddressFamily,
    ) -> wasmtime::Result<Result<Resource<TcpSocketResource>, ErrorCode>> {
        let Some(cap) = self.sockets_cap() else {
            return Ok(Err(ErrorCode::AccessDenied));
        };
        if cap.is_revoked() {
            return Ok(Err(ErrorCode::AccessDenied));
        }
        let res = TcpSocketResource::new_with_state(cap, address_family, TcpSocketState::Unbound);
        let id = self.0.handles().add(Arc::new(res))?;
        Ok(Ok(Resource::new_own(id.raw())))
    }

    fn bind(
        &mut self,
        self_: Resource<TcpSocketResource>,
        local_address: IpSocketAddress,
    ) -> wasmtime::Result<Result<(), ErrorCode>> {
        let sock = self.tcp(&self_)?;
        let addr = from_wit_addr(local_address);
        if !family_matches(sock.family, addr) {
            return Ok(Err(ErrorCode::InvalidArgument));
        }
        let mut inner = sock.inner.lock().unwrap_or_else(|p| p.into_inner());
        if !matches!(inner.state, TcpSocketState::Unbound) {
            return Ok(Err(ErrorCode::InvalidState));
        }
        inner.state = TcpSocketState::Bound(addr);
        Ok(Ok(()))
    }

    fn get_local_address(
        &mut self,
        self_: Resource<TcpSocketResource>,
    ) -> wasmtime::Result<Result<IpSocketAddress, ErrorCode>> {
        let sock = self.tcp(&self_)?;
        let inner = sock.inner.lock().unwrap_or_else(|p| p.into_inner());
        let addr = match &inner.state {
            TcpSocketState::Unbound => return Ok(Err(ErrorCode::InvalidState)),
            TcpSocketState::Bound(addr) => Ok(*addr),
            TcpSocketState::Connected(conn) => conn.local_addr(),
            TcpSocketState::Listening(listener) => listener.local_addr(),
        };
        Ok(addr.map(to_wit_addr).map_err(to_error_code))
    }

    fn get_remote_address(
        &mut self,
        self_: Resource<TcpSocketResource>,
    ) -> wasmtime::Result<Result<IpSocketAddress, ErrorCode>> {
        let sock = self.tcp(&self_)?;
        let inner = sock.inner.lock().unwrap_or_else(|p| p.into_inner());
        let TcpSocketState::Connected(conn) = &inner.state else {
            return Ok(Err(ErrorCode::InvalidState));
        };
        Ok(conn.remote_addr().map(to_wit_addr).map_err(to_error_code))
    }

    fn get_is_listening(&mut self, self_: Resource<TcpSocketResource>) -> wasmtime::Result<bool> {
        let sock = self.tcp(&self_)?;
        let inner = sock.inner.lock().unwrap_or_else(|p| p.into_inner());
        Ok(matches!(inner.state, TcpSocketState::Listening(_)))
    }

    fn set_listen_backlog_size(
        &mut self,
        self_: Resource<TcpSocketResource>,
        value: u64,
    ) -> wasmtime::Result<Result<(), ErrorCode>> {
        if value == 0 {
            return Ok(Err(ErrorCode::InvalidArgument));
        }
        let sock = self.tcp(&self_)?;
        sock.inner.lock().unwrap_or_else(|p| p.into_inner()).backlog =
            value.min(u64::from(u32::MAX)) as u32;
        Ok(Ok(()))
    }

    fn get_keep_alive_enabled(
        &mut self,
        self_: Resource<TcpSocketResource>,
    ) -> wasmtime::Result<Result<bool, ErrorCode>> {
        let sock = self.tcp(&self_)?;
        Ok(Ok(sock
            .inner
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .keep_alive_enabled))
    }

    fn set_keep_alive_enabled(
        &mut self,
        self_: Resource<TcpSocketResource>,
        value: bool,
    ) -> wasmtime::Result<Result<(), ErrorCode>> {
        let sock = self.tcp(&self_)?;
        let mut inner = sock.inner.lock().unwrap_or_else(|p| p.into_inner());
        let delta = TcpSocketOptions {
            keep_alive_enabled: Some(value),
            ..Default::default()
        };
        if let Err(err) = inner.apply_live(&delta) {
            return Ok(Err(err));
        }
        inner.keep_alive_enabled = value;
        inner.options.keep_alive_enabled = Some(value);
        Ok(Ok(()))
    }

    fn get_keep_alive_idle_time(
        &mut self,
        self_: Resource<TcpSocketResource>,
    ) -> wasmtime::Result<Result<Duration, ErrorCode>> {
        let sock = self.tcp(&self_)?;
        Ok(Ok(sock
            .inner
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .keep_alive_idle))
    }

    fn set_keep_alive_idle_time(
        &mut self,
        self_: Resource<TcpSocketResource>,
        value: Duration,
    ) -> wasmtime::Result<Result<(), ErrorCode>> {
        if value == 0 {
            return Ok(Err(ErrorCode::InvalidArgument));
        }
        let dur = std::time::Duration::from_nanos(value);
        let sock = self.tcp(&self_)?;
        let mut inner = sock.inner.lock().unwrap_or_else(|p| p.into_inner());
        let delta = TcpSocketOptions {
            keep_alive_idle: Some(dur),
            ..Default::default()
        };
        if let Err(err) = inner.apply_live(&delta) {
            return Ok(Err(err));
        }
        inner.keep_alive_idle = value;
        inner.options.keep_alive_idle = Some(dur);
        Ok(Ok(()))
    }

    fn get_keep_alive_interval(
        &mut self,
        self_: Resource<TcpSocketResource>,
    ) -> wasmtime::Result<Result<Duration, ErrorCode>> {
        let sock = self.tcp(&self_)?;
        Ok(Ok(sock
            .inner
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .keep_alive_interval))
    }

    fn set_keep_alive_interval(
        &mut self,
        self_: Resource<TcpSocketResource>,
        value: Duration,
    ) -> wasmtime::Result<Result<(), ErrorCode>> {
        if value == 0 {
            return Ok(Err(ErrorCode::InvalidArgument));
        }
        let dur = std::time::Duration::from_nanos(value);
        let sock = self.tcp(&self_)?;
        let mut inner = sock.inner.lock().unwrap_or_else(|p| p.into_inner());
        let delta = TcpSocketOptions {
            keep_alive_interval: Some(dur),
            ..Default::default()
        };
        if let Err(err) = inner.apply_live(&delta) {
            return Ok(Err(err));
        }
        inner.keep_alive_interval = value;
        inner.options.keep_alive_interval = Some(dur);
        Ok(Ok(()))
    }

    fn get_keep_alive_count(
        &mut self,
        self_: Resource<TcpSocketResource>,
    ) -> wasmtime::Result<Result<u32, ErrorCode>> {
        let sock = self.tcp(&self_)?;
        Ok(Ok(sock
            .inner
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .keep_alive_count))
    }

    fn set_keep_alive_count(
        &mut self,
        self_: Resource<TcpSocketResource>,
        value: u32,
    ) -> wasmtime::Result<Result<(), ErrorCode>> {
        if value == 0 {
            return Ok(Err(ErrorCode::InvalidArgument));
        }
        let sock = self.tcp(&self_)?;
        let mut inner = sock.inner.lock().unwrap_or_else(|p| p.into_inner());
        let delta = TcpSocketOptions {
            keep_alive_count: Some(value),
            ..Default::default()
        };
        if let Err(err) = inner.apply_live(&delta) {
            return Ok(Err(err));
        }
        inner.keep_alive_count = value;
        inner.options.keep_alive_count = Some(value);
        Ok(Ok(()))
    }

    fn get_hop_limit(
        &mut self,
        self_: Resource<TcpSocketResource>,
    ) -> wasmtime::Result<Result<u8, ErrorCode>> {
        let sock = self.tcp(&self_)?;
        Ok(Ok(sock
            .inner
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .hop_limit))
    }

    fn set_hop_limit(
        &mut self,
        self_: Resource<TcpSocketResource>,
        value: u8,
    ) -> wasmtime::Result<Result<(), ErrorCode>> {
        if value == 0 {
            return Ok(Err(ErrorCode::InvalidArgument));
        }
        let sock = self.tcp(&self_)?;
        let mut inner = sock.inner.lock().unwrap_or_else(|p| p.into_inner());
        let delta = TcpSocketOptions {
            hop_limit: Some(value),
            ..Default::default()
        };
        if let Err(err) = inner.apply_live(&delta) {
            return Ok(Err(err));
        }
        inner.hop_limit = value;
        inner.options.hop_limit = Some(value);
        Ok(Ok(()))
    }

    fn get_receive_buffer_size(
        &mut self,
        self_: Resource<TcpSocketResource>,
    ) -> wasmtime::Result<Result<u64, ErrorCode>> {
        let sock = self.tcp(&self_)?;
        Ok(Ok(sock
            .inner
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .recv_buf))
    }

    fn set_receive_buffer_size(
        &mut self,
        self_: Resource<TcpSocketResource>,
        value: u64,
    ) -> wasmtime::Result<Result<(), ErrorCode>> {
        if value == 0 {
            return Ok(Err(ErrorCode::InvalidArgument));
        }
        let size = value.min(usize::MAX as u64) as usize;
        let sock = self.tcp(&self_)?;
        let mut inner = sock.inner.lock().unwrap_or_else(|p| p.into_inner());
        let delta = TcpSocketOptions {
            recv_buf: Some(size),
            ..Default::default()
        };
        if let Err(err) = inner.apply_live(&delta) {
            return Ok(Err(err));
        }
        inner.recv_buf = value;
        inner.options.recv_buf = Some(size);
        Ok(Ok(()))
    }

    fn get_send_buffer_size(
        &mut self,
        self_: Resource<TcpSocketResource>,
    ) -> wasmtime::Result<Result<u64, ErrorCode>> {
        let sock = self.tcp(&self_)?;
        Ok(Ok(sock
            .inner
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .send_buf))
    }

    fn set_send_buffer_size(
        &mut self,
        self_: Resource<TcpSocketResource>,
        value: u64,
    ) -> wasmtime::Result<Result<(), ErrorCode>> {
        if value == 0 {
            return Ok(Err(ErrorCode::InvalidArgument));
        }
        let size = value.min(usize::MAX as u64) as usize;
        let sock = self.tcp(&self_)?;
        let mut inner = sock.inner.lock().unwrap_or_else(|p| p.into_inner());
        let delta = TcpSocketOptions {
            send_buf: Some(size),
            ..Default::default()
        };
        if let Err(err) = inner.apply_live(&delta) {
            return Ok(Err(err));
        }
        inner.send_buf = value;
        inner.options.send_buf = Some(size);
        Ok(Ok(()))
    }

    fn drop(&mut self, rep: Resource<TcpSocketResource>) -> wasmtime::Result<()> {
        self.0.handles().close(HandleId::from_raw(rep.rep()))?;
        Ok(())
    }
}

impl types::HostTcpSocketWithStore<WasmProcess> for SocketsHost {
    async fn connect(
        accessor: &Accessor<WasmProcess, Self>,
        self_: Resource<TcpSocketResource>,
        remote_address: IpSocketAddress,
    ) -> wasmtime::Result<Result<(), ErrorCode>> {
        let sock = accessor.with(|mut access| access.get().tcp(&self_))?;
        let remote = from_wit_addr(remote_address);
        if !family_matches(sock.family, remote) || remote.port() == 0 {
            return Ok(Err(ErrorCode::InvalidArgument));
        }
        let (local, options) = {
            let inner = sock.inner.lock().unwrap_or_else(|p| p.into_inner());
            let local = match inner.state {
                TcpSocketState::Unbound => None,
                TcpSocketState::Bound(addr) => Some(addr),
                TcpSocketState::Connected(_) | TcpSocketState::Listening(_) => {
                    return Ok(Err(ErrorCode::InvalidState));
                }
            };
            (local, inner.options.clone())
        };
        match sock.sockets.tcp_connect(local, remote, &options).await {
            Ok(conn) => {
                sock.inner.lock().unwrap_or_else(|p| p.into_inner()).state =
                    TcpSocketState::Connected(conn);
                Ok(Ok(()))
            }
            Err(err) => Ok(Err(to_error_code(err))),
        }
    }

    fn listen(
        mut store: Access<'_, WasmProcess, Self>,
        self_: Resource<TcpSocketResource>,
    ) -> wasmtime::Result<Result<StreamReader<Resource<TcpSocketResource>>, ErrorCode>> {
        let sock = store.get().tcp(&self_)?;
        let (local, backlog, options) = {
            let inner = sock.inner.lock().unwrap_or_else(|p| p.into_inner());
            let addr = match inner.state {
                TcpSocketState::Bound(addr) => addr,
                TcpSocketState::Unbound => unspecified_addr(sock.family),
                TcpSocketState::Connected(_) | TcpSocketState::Listening(_) => {
                    return Ok(Err(ErrorCode::InvalidState));
                }
            };
            (addr, inner.backlog, inner.options.clone())
        };
        let listener = match sock.sockets.tcp_listen(local, backlog, &options) {
            Ok(listener) => listener,
            Err(err) => return Ok(Err(to_error_code(err))),
        };
        sock.inner.lock().unwrap_or_else(|p| p.into_inner()).state =
            TcpSocketState::Listening(listener.clone());
        let stream = StreamReader::new(
            &mut store,
            TcpAcceptor::new(sock.sockets.clone(), sock.family, listener),
        )?;
        Ok(Ok(stream))
    }

    fn send(
        mut store: Access<'_, WasmProcess, Self>,
        self_: Resource<TcpSocketResource>,
        mut data: StreamReader<u8>,
    ) -> wasmtime::Result<FutureReader<Result<(), ErrorCode>>> {
        let sock = store.get().tcp(&self_)?;
        let conn = {
            let inner = sock.inner.lock().unwrap_or_else(|p| p.into_inner());
            match &inner.state {
                TcpSocketState::Connected(conn) => Some(conn.clone()),
                _ => None,
            }
        };
        let (ending, ended) = oneshot::channel();
        match conn {
            Some(conn) => data.pipe(&mut store, TcpWriter::new(conn, ending))?,
            None => {
                data.close(&mut store)?;
                let _ = ending.send(Err(ErrorCode::InvalidState));
            }
        }
        FutureReader::new(&mut store, async move {
            wasmtime::error::Ok(ended.await.unwrap_or(Ok(())))
        })
    }

    fn receive(
        mut store: Access<'_, WasmProcess, Self>,
        self_: Resource<TcpSocketResource>,
    ) -> wasmtime::Result<(StreamReader<u8>, FutureReader<Result<(), ErrorCode>>)> {
        let sock = store.get().tcp(&self_)?;
        let conn = {
            let inner = sock.inner.lock().unwrap_or_else(|p| p.into_inner());
            match &inner.state {
                TcpSocketState::Connected(conn) => Some(conn.clone()),
                _ => None,
            }
        };
        let (ending, ended) = oneshot::channel();
        let stream = match conn {
            Some(conn) => StreamReader::new(&mut store, TcpReader::new(conn, ending))?,
            None => {
                let _ = ending.send(Err(ErrorCode::InvalidState));
                StreamReader::new(&mut store, iter::empty())?
            }
        };
        let future = FutureReader::new(&mut store, async move {
            wasmtime::error::Ok(ended.await.unwrap_or(Ok(())))
        })?;
        Ok((stream, future))
    }
}

impl types::HostUdpSocket for SocketsView<'_> {
    fn create(
        &mut self,
        address_family: IpAddressFamily,
    ) -> wasmtime::Result<Result<Resource<UdpSocketResource>, ErrorCode>> {
        let Some(cap) = self.sockets_cap() else {
            return Ok(Err(ErrorCode::AccessDenied));
        };
        if cap.is_revoked() {
            return Ok(Err(ErrorCode::AccessDenied));
        }
        let id = self
            .0
            .handles()
            .add(Arc::new(UdpSocketResource::new(cap, address_family)))?;
        Ok(Ok(Resource::new_own(id.raw())))
    }

    fn bind(
        &mut self,
        self_: Resource<UdpSocketResource>,
        local_address: IpSocketAddress,
    ) -> wasmtime::Result<Result<(), ErrorCode>> {
        let sock = self.udp(&self_)?;
        let addr = from_wit_addr(local_address);
        if !family_matches(sock.family, addr) {
            return Ok(Err(ErrorCode::InvalidArgument));
        }
        let mut inner = sock.inner.lock().unwrap_or_else(|p| p.into_inner());
        if !matches!(inner.state, UdpSocketState::Unbound) {
            return Ok(Err(ErrorCode::InvalidState));
        }
        let endpoint = match sock.sockets.udp_bind(addr, &inner.options) {
            Ok(ep) => ep,
            Err(err) => return Ok(Err(to_error_code(err))),
        };
        inner.state = UdpSocketState::Bound {
            endpoint,
            peer: None,
        };
        Ok(Ok(()))
    }

    fn connect(
        &mut self,
        self_: Resource<UdpSocketResource>,
        remote_address: IpSocketAddress,
    ) -> wasmtime::Result<Result<(), ErrorCode>> {
        let sock = self.udp(&self_)?;
        let remote = from_wit_addr(remote_address);
        if !family_matches(sock.family, remote) || remote.port() == 0 {
            return Ok(Err(ErrorCode::InvalidArgument));
        }
        let mut inner = sock.inner.lock().unwrap_or_else(|p| p.into_inner());
        if matches!(inner.state, UdpSocketState::Unbound) {
            let endpoint = match sock
                .sockets
                .udp_bind(unspecified_addr(sock.family), &inner.options)
            {
                Ok(ep) => ep,
                Err(err) => return Ok(Err(to_error_code(err))),
            };
            inner.state = UdpSocketState::Bound {
                endpoint,
                peer: Some(remote),
            };
        } else if let UdpSocketState::Bound { peer, .. } = &mut inner.state {
            *peer = Some(remote);
        }
        Ok(Ok(()))
    }

    fn get_local_address(
        &mut self,
        self_: Resource<UdpSocketResource>,
    ) -> wasmtime::Result<Result<IpSocketAddress, ErrorCode>> {
        let sock = self.udp(&self_)?;
        let inner = sock.inner.lock().unwrap_or_else(|p| p.into_inner());
        let UdpSocketState::Bound { endpoint, .. } = &inner.state else {
            return Ok(Err(ErrorCode::InvalidState));
        };
        Ok(endpoint
            .local_addr()
            .map(to_wit_addr)
            .map_err(to_error_code))
    }

    fn get_remote_address(
        &mut self,
        self_: Resource<UdpSocketResource>,
    ) -> wasmtime::Result<Result<IpSocketAddress, ErrorCode>> {
        let sock = self.udp(&self_)?;
        let inner = sock.inner.lock().unwrap_or_else(|p| p.into_inner());
        let UdpSocketState::Bound {
            peer: Some(peer), ..
        } = &inner.state
        else {
            return Ok(Err(ErrorCode::InvalidState));
        };
        Ok(Ok(to_wit_addr(*peer)))
    }

    fn get_unicast_hop_limit(
        &mut self,
        self_: Resource<UdpSocketResource>,
    ) -> wasmtime::Result<Result<u8, ErrorCode>> {
        let sock = self.udp(&self_)?;
        Ok(Ok(sock
            .inner
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .hop_limit))
    }

    fn set_unicast_hop_limit(
        &mut self,
        self_: Resource<UdpSocketResource>,
        value: u8,
    ) -> wasmtime::Result<Result<(), ErrorCode>> {
        if value == 0 {
            return Ok(Err(ErrorCode::InvalidArgument));
        }
        let sock = self.udp(&self_)?;
        let mut inner = sock.inner.lock().unwrap_or_else(|p| p.into_inner());
        let delta = UdpSocketOptions {
            hop_limit: Some(value),
            ..Default::default()
        };
        if let Err(err) = inner.apply_live(&delta) {
            return Ok(Err(err));
        }
        inner.hop_limit = value;
        inner.options.hop_limit = Some(value);
        Ok(Ok(()))
    }

    fn get_receive_buffer_size(
        &mut self,
        self_: Resource<UdpSocketResource>,
    ) -> wasmtime::Result<Result<u64, ErrorCode>> {
        let sock = self.udp(&self_)?;
        Ok(Ok(sock
            .inner
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .recv_buf))
    }

    fn set_receive_buffer_size(
        &mut self,
        self_: Resource<UdpSocketResource>,
        value: u64,
    ) -> wasmtime::Result<Result<(), ErrorCode>> {
        if value == 0 {
            return Ok(Err(ErrorCode::InvalidArgument));
        }
        let size = value.min(usize::MAX as u64) as usize;
        let sock = self.udp(&self_)?;
        let mut inner = sock.inner.lock().unwrap_or_else(|p| p.into_inner());
        let delta = UdpSocketOptions {
            recv_buf: Some(size),
            ..Default::default()
        };
        if let Err(err) = inner.apply_live(&delta) {
            return Ok(Err(err));
        }
        inner.recv_buf = value;
        inner.options.recv_buf = Some(size);
        Ok(Ok(()))
    }

    fn get_send_buffer_size(
        &mut self,
        self_: Resource<UdpSocketResource>,
    ) -> wasmtime::Result<Result<u64, ErrorCode>> {
        let sock = self.udp(&self_)?;
        Ok(Ok(sock
            .inner
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .send_buf))
    }

    fn set_send_buffer_size(
        &mut self,
        self_: Resource<UdpSocketResource>,
        value: u64,
    ) -> wasmtime::Result<Result<(), ErrorCode>> {
        if value == 0 {
            return Ok(Err(ErrorCode::InvalidArgument));
        }
        let size = value.min(usize::MAX as u64) as usize;
        let sock = self.udp(&self_)?;
        let mut inner = sock.inner.lock().unwrap_or_else(|p| p.into_inner());
        let delta = UdpSocketOptions {
            send_buf: Some(size),
            ..Default::default()
        };
        if let Err(err) = inner.apply_live(&delta) {
            return Ok(Err(err));
        }
        inner.send_buf = value;
        inner.options.send_buf = Some(size);
        Ok(Ok(()))
    }

    fn drop(&mut self, rep: Resource<UdpSocketResource>) -> wasmtime::Result<()> {
        self.0.handles().close(HandleId::from_raw(rep.rep()))?;
        Ok(())
    }
}

impl<T: Send + 'static> types::HostUdpSocketWithStore<T> for SocketsHost {
    async fn send(
        accessor: &Accessor<T, Self>,
        self_: Resource<UdpSocketResource>,
        data: Vec<u8>,
        remote_address: Option<IpSocketAddress>,
    ) -> wasmtime::Result<Result<(), ErrorCode>> {
        let sock = accessor.with(|mut access| access.get().udp(&self_))?;
        let (endpoint, target) = {
            let inner = sock.inner.lock().unwrap_or_else(|p| p.into_inner());
            let UdpSocketState::Bound { endpoint, peer } = &inner.state else {
                return Ok(Err(ErrorCode::InvalidState));
            };
            let target = match (remote_address.map(from_wit_addr), *peer) {
                (Some(explicit), None) => explicit,
                (None, Some(connected)) => connected,
                (Some(explicit), Some(connected)) if explicit == connected => explicit,
                _ => return Ok(Err(ErrorCode::InvalidArgument)),
            };
            (endpoint.clone(), target)
        };
        if !family_matches(sock.family, target) || target.port() == 0 {
            return Ok(Err(ErrorCode::InvalidArgument));
        }
        match endpoint.send_to(&data, target).await {
            Ok(()) => Ok(Ok(())),
            Err(err) => Ok(Err(to_error_code(err))),
        }
    }

    async fn receive(
        accessor: &Accessor<T, Self>,
        self_: Resource<UdpSocketResource>,
    ) -> wasmtime::Result<Result<(Vec<u8>, IpSocketAddress), ErrorCode>> {
        let sock = accessor.with(|mut access| access.get().udp(&self_))?;
        let endpoint = {
            let inner = sock.inner.lock().unwrap_or_else(|p| p.into_inner());
            let UdpSocketState::Bound { endpoint, .. } = &inner.state else {
                return Ok(Err(ErrorCode::InvalidState));
            };
            endpoint.clone()
        };
        match endpoint.recv_from().await {
            Ok((bytes, peer)) => Ok(Ok((bytes, to_wit_addr(peer)))),
            Err(err) => Ok(Err(to_error_code(err))),
        }
    }
}
