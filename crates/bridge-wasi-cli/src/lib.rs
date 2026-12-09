//! Standalone WASI 0.3 CLI bridge (`environment`, `stdout`, `stderr`).
//!
//! Demonstrates a second independent WIT bridge crate attaching to `waos-runner-wasm` via
//! `HasData` projection (`CliHost` -> `CliView<'_>`) with zero changes to `waos-runner-wasm`.

use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use async_trait::async_trait;
use tokio::io::AsyncWriteExt;
use tokio::sync::oneshot;
use waos_runner_wasm::{HostContext, Interface};
use wasmtime::StoreContextMut;
use wasmtime::component::{
    Accessor, HasData, Linker, Source, StreamConsumer, StreamReader, StreamResult,
};

/// Service name for the process's stdout capability in `ProcessEnv::services`.
pub const STDOUT_SERVICE: &str = "waos.cli.stdout";
/// Service name for the process's stderr capability in `ProcessEnv::services`.
pub const STDERR_SERVICE: &str = "waos.cli.stderr";

/// Capability trait for writing process output streams (host stdio, memory buffer, UI terminal, etc.).
#[async_trait]
pub trait OutputSink: Send + Sync + 'static {
    async fn write_chunk(&self, bytes: Vec<u8>) -> io::Result<()>;
}

/// Default sink forwarding directly to host stdout.
pub struct HostStdout;

#[async_trait]
impl OutputSink for HostStdout {
    async fn write_chunk(&self, bytes: Vec<u8>) -> io::Result<()> {
        let mut out = tokio::io::stdout();
        out.write_all(&bytes).await?;
        out.flush().await
    }
}

/// Default sink forwarding directly to host stderr.
pub struct HostStderr;

#[async_trait]
impl OutputSink for HostStderr {
    async fn write_chunk(&self, bytes: Vec<u8>) -> io::Result<()> {
        let mut err = tokio::io::stderr();
        err.write_all(&bytes).await?;
        err.flush().await
    }
}

/// `HasData` marker projecting `&mut HostContext` into `CliView<'_>`.
pub struct CliHost;

impl HasData for CliHost {
    type Data<'a> = CliView<'a>;
}

pub struct CliView<'a>(pub &'a mut HostContext);

mod bindings {
    wasmtime::component::bindgen!({
        inline: "
            package waos:cli-host;
            world host {
                import wasi:cli/types@0.3.0;
                import wasi:cli/environment@0.3.0;
                import wasi:cli/stdout@0.3.0;
                import wasi:cli/stderr@0.3.0;
            }
        ",
        path: ["wit/wasi-cli"],
        imports: {
            default: trappable,
        },
    });
}

use bindings::wasi::cli::{environment, stderr, stdout, types::ErrorCode};

/// Pluggable WASI 0.3 CLI interface for `waos-runner-wasm::RunnerBuilder`.
pub struct CliBridge;

impl Interface for CliBridge {
    fn add_to_linker(&self, linker: &mut Linker<HostContext>) -> wasmtime::Result<()> {
        environment::add_to_linker::<HostContext, CliHost>(linker, |ctx| CliView(ctx))?;
        stdout::add_to_linker::<HostContext, CliHost>(linker, |ctx| CliView(ctx))?;
        stderr::add_to_linker::<HostContext, CliHost>(linker, |ctx| CliView(ctx))
    }
}

impl environment::Host for CliView<'_> {
    fn get_environment(&mut self) -> wasmtime::Result<Vec<(String, String)>> {
        Ok(self.0.env_vars().to_vec())
    }

    fn get_arguments(&mut self) -> wasmtime::Result<Vec<String>> {
        Ok(self.0.args().to_vec())
    }

    fn get_initial_cwd(&mut self) -> wasmtime::Result<Option<String>> {
        Ok(None)
    }
}

impl stdout::Host for CliView<'_> {}
impl stderr::Host for CliView<'_> {}

impl<T: Send + 'static> stdout::HostWithStore<T> for CliHost {
    async fn write_via_stream(
        accessor: &Accessor<T, Self>,
        data: StreamReader<u8>,
    ) -> wasmtime::Result<Result<(), ErrorCode>> {
        pipe_to_sink(accessor, STDOUT_SERVICE, data).await
    }
}

impl<T: Send + 'static> stderr::HostWithStore<T> for CliHost {
    async fn write_via_stream(
        accessor: &Accessor<T, Self>,
        data: StreamReader<u8>,
    ) -> wasmtime::Result<Result<(), ErrorCode>> {
        pipe_to_sink(accessor, STDERR_SERVICE, data).await
    }
}

async fn pipe_to_sink<T: Send + 'static>(
    accessor: &Accessor<T, CliHost>,
    service_name: &str,
    mut data: StreamReader<u8>,
) -> wasmtime::Result<Result<(), ErrorCode>> {
    let sink: Option<Arc<dyn OutputSink>> =
        accessor.with(|mut access| access.get().0.service::<dyn OutputSink>(service_name));
    let Some(sink) = sink else {
        accessor.with(|mut access| data.close(&mut access))?;
        return Ok(Err(ErrorCode::Pipe));
    };

    let (tx, rx) = oneshot::channel();
    accessor.with(|mut access| data.pipe(&mut access, SinkWriter::new(sink, tx)))?;
    Ok(rx.await.unwrap_or(Ok(())))
}

type PendingWrite = Pin<Box<dyn Future<Output = io::Result<()>> + Send>>;

struct SinkWriter {
    sink: Arc<dyn OutputSink>,
    writing: Option<(PendingWrite, usize)>,
    done: Option<oneshot::Sender<Result<(), ErrorCode>>>,
}

impl SinkWriter {
    fn new(sink: Arc<dyn OutputSink>, done: oneshot::Sender<Result<(), ErrorCode>>) -> Self {
        Self {
            sink,
            writing: None,
            done: Some(done),
        }
    }

    fn finish(&mut self, res: Result<(), ErrorCode>) {
        if let Some(tx) = self.done.take() {
            let _ = tx.send(res);
        }
    }
}

impl Drop for SinkWriter {
    fn drop(&mut self) {
        self.finish(Ok(()));
    }
}

impl<D> StreamConsumer<D> for SinkWriter {
    type Item = u8;

    fn poll_consume(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        store: StoreContextMut<D>,
        source: Source<'_, u8>,
        finish: bool,
    ) -> Poll<wasmtime::Result<StreamResult>> {
        let mut source = source.as_direct(store);
        let me = &mut *self;
        if me.writing.is_none() {
            let bytes = source.remaining()?;
            if bytes.is_empty() {
                return Poll::Ready(Ok(StreamResult::Completed));
            }
            if finish {
                return Poll::Ready(Ok(StreamResult::Cancelled));
            }
            let chunk = bytes.to_vec();
            let len = chunk.len();
            let sink = me.sink.clone();
            me.writing = Some((
                Box::pin(async move { sink.write_chunk(chunk).await }),
                len,
            ));
        }
        let (fut, len) = me.writing.as_mut().expect("write in flight");
        let res = std::task::ready!(fut.as_mut().poll(cx));
        let len = *len;
        me.writing = None;
        match res {
            Ok(()) => {
                source.mark_read(len);
                Poll::Ready(Ok(StreamResult::Completed))
            }
            Err(_) => {
                me.finish(Err(ErrorCode::Io));
                Poll::Ready(Ok(StreamResult::Dropped))
            }
        }
    }
}
