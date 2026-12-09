//! Standalone WASI 0.3 CLI bridge (`environment`, `stdout`, `stderr`).
//!
//! Attaches to `waos-runner-wasm` via Wasmtime's `HasData` projection (`CliHost` -> `CliView`)
//! with zero coupling in `waos-runner-wasm`.

mod sink_writer;

use std::io;
use std::sync::Arc;

use async_trait::async_trait;
use tokio::io::AsyncWriteExt;
use tokio::sync::oneshot;
use waos_kernel::ProcessEnv;
use waos_runner_wasm::{Interface, ProcessContext};
use wasmtime::component::{Accessor, HasData, Linker, StreamReader};

use sink_writer::SinkWriter;

const STDOUT_CAP: &str = "cli.stdout";
const STDERR_CAP: &str = "cli.stderr";

/// Registers stdout and stderr output sinks in `ProcessEnv`.
/// Keeps the capability key names private to `waos-bridge-wasi-cli`.
pub fn with_stdio(
    env: ProcessEnv,
    stdout: Arc<dyn OutputSink>,
    stderr: Arc<dyn OutputSink>,
) -> ProcessEnv {
    env.capability(STDOUT_CAP, stdout)
        .capability(STDERR_CAP, stderr)
}

/// Capability trait for process output streams (host stdio, in-memory buffer, UI terminal, etc.).
#[async_trait]
pub trait OutputSink: Send + Sync + 'static {
    async fn write_chunk(&self, bytes: Vec<u8>) -> io::Result<()>;
}

pub struct HostStdout;

#[async_trait]
impl OutputSink for HostStdout {
    async fn write_chunk(&self, bytes: Vec<u8>) -> io::Result<()> {
        let mut out = tokio::io::stdout();
        out.write_all(&bytes).await?;
        out.flush().await
    }
}

pub struct HostStderr;

#[async_trait]
impl OutputSink for HostStderr {
    async fn write_chunk(&self, bytes: Vec<u8>) -> io::Result<()> {
        let mut err = tokio::io::stderr();
        err.write_all(&bytes).await?;
        err.flush().await
    }
}

pub struct CliHost;

impl HasData for CliHost {
    type Data<'a> = CliView<'a>;
}

pub struct CliView<'a>(pub &'a mut ProcessContext);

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

pub(crate) use bindings::wasi::cli::types::ErrorCode;
use bindings::wasi::cli::{environment, stderr, stdout};

pub struct CliBridge;

impl Interface for CliBridge {
    fn add_to_linker(&self, linker: &mut Linker<ProcessContext>) -> wasmtime::Result<()> {
        environment::add_to_linker::<ProcessContext, CliHost>(linker, |ctx| CliView(ctx))?;
        stdout::add_to_linker::<ProcessContext, CliHost>(linker, |ctx| CliView(ctx))?;
        stderr::add_to_linker::<ProcessContext, CliHost>(linker, |ctx| CliView(ctx))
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
        pipe_to_sink(accessor, STDOUT_CAP, data).await
    }
}

impl<T: Send + 'static> stderr::HostWithStore<T> for CliHost {
    async fn write_via_stream(
        accessor: &Accessor<T, Self>,
        data: StreamReader<u8>,
    ) -> wasmtime::Result<Result<(), ErrorCode>> {
        pipe_to_sink(accessor, STDERR_CAP, data).await
    }
}

async fn pipe_to_sink<T: Send + 'static>(
    accessor: &Accessor<T, CliHost>,
    cap_name: &str,
    mut data: StreamReader<u8>,
) -> wasmtime::Result<Result<(), ErrorCode>> {
    let sink: Option<Arc<dyn OutputSink>> =
        accessor.with(|mut access| access.get().0.capability::<dyn OutputSink>(cap_name));
    let Some(sink) = sink else {
        accessor.with(|mut access| data.close(&mut access))?;
        return Ok(Err(ErrorCode::Pipe));
    };

    let (tx, rx) = oneshot::channel();
    accessor.with(|mut access| data.pipe(&mut access, SinkWriter::new(sink, tx)))?;
    Ok(rx.await.unwrap_or(Ok(())))
}
