//! Standalone WASI 0.3 CLI bridge (`environment`, `stdin`, `stdout`, `stderr`).
//!
//! Backed directly by `waos_kernel::{ByteReader, ByteWriter}`, so any kernel `pipe()`, host
//! stdio, or in-memory buffer works identically across Wasm and native Rust processes.

mod sink_writer;

use std::io;
use std::iter;
use std::sync::Arc;

use async_trait::async_trait;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::oneshot;
use waos_kernel::{ByteReader, ByteWriter, Process, ProcessEnv};
use waos_runner_wasm::Interface;
use wasmtime::component::{Access, Accessor, FutureReader, HasData, Linker, StreamReader};

use sink_writer::{SinkWriter, SourceReader};

const STDIN_PATH: &str = "/svc/cli.stdin";
const STDOUT_PATH: &str = "/svc/cli.stdout";
const STDERR_PATH: &str = "/svc/cli.stderr";

/// Registers stdin, stdout, and stderr capabilities in `ProcessEnv`.
pub fn with_stdio(
    env: ProcessEnv,
    stdin: Arc<dyn ByteReader>,
    stdout: Arc<dyn ByteWriter>,
    stderr: Arc<dyn ByteWriter>,
) -> ProcessEnv {
    env.bind(STDIN_PATH, stdin)
        .bind(STDOUT_PATH, stdout)
        .bind(STDERR_PATH, stderr)
}

/// Host stdin capability.
pub struct HostStdin;

#[async_trait]
impl ByteReader for HostStdin {
    async fn read_chunk(&self, max_bytes: usize) -> io::Result<Vec<u8>> {
        let mut buf = vec![0u8; max_bytes];
        let n = tokio::io::stdin().read(&mut buf).await?;
        buf.truncate(n);
        Ok(buf)
    }
}

/// Empty stdin capability (always immediately returns EOF).
pub struct EmptyStdin;

#[async_trait]
impl ByteReader for EmptyStdin {
    async fn read_chunk(&self, _max_bytes: usize) -> io::Result<Vec<u8>> {
        Ok(Vec::new())
    }
}

/// Host stdout capability.
pub struct HostStdout;

#[async_trait]
impl ByteWriter for HostStdout {
    async fn write_chunk(&self, bytes: Vec<u8>) -> io::Result<()> {
        let mut out = tokio::io::stdout();
        out.write_all(&bytes).await?;
        out.flush().await
    }
}

/// Host stderr capability.
pub struct HostStderr;

#[async_trait]
impl ByteWriter for HostStderr {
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

pub struct CliView<'a>(pub &'a mut Process);

mod bindings {
    wasmtime::component::bindgen!({
        inline: "
            package waos:cli-host;
            world host {
                import wasi:cli/types@0.3.0;
                import wasi:cli/environment@0.3.0;
                import wasi:cli/stdin@0.3.0;
                import wasi:cli/stdout@0.3.0;
                import wasi:cli/stderr@0.3.0;
            }
        ",
        path: ["wit/wasi-cli"],
        imports: {
            "wasi:cli/stdin.read-via-stream": store | trappable,
            default: trappable,
        },
    });
}

pub(crate) use bindings::wasi::cli::types::ErrorCode;
use bindings::wasi::cli::{environment, stderr, stdin, stdout};

pub struct CliBridge;

impl Interface for CliBridge {
    fn add_to_linker(&self, linker: &mut Linker<Process>) -> wasmtime::Result<()> {
        environment::add_to_linker::<Process, CliHost>(linker, |proc| CliView(proc))?;
        stdin::add_to_linker::<Process, CliHost>(linker, |proc| CliView(proc))?;
        stdout::add_to_linker::<Process, CliHost>(linker, |proc| CliView(proc))?;
        stderr::add_to_linker::<Process, CliHost>(linker, |proc| CliView(proc))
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

impl stdin::Host for CliView<'_> {}
impl stdout::Host for CliView<'_> {}
impl stderr::Host for CliView<'_> {}

impl<T: Send + 'static> stdin::HostWithStore<T> for CliHost {
    fn read_via_stream(
        mut access: Access<'_, T, Self>,
    ) -> wasmtime::Result<(StreamReader<u8>, FutureReader<Result<(), ErrorCode>>)> {
        let source = access.get().0.namespace().get::<dyn ByteReader>(STDIN_PATH);
        let (tx, rx) = oneshot::channel();
        let stream = match source {
            Some(source) => StreamReader::new(&mut access, SourceReader::new(source, tx))?,
            None => {
                let _ = tx.send(Err(ErrorCode::Pipe));
                StreamReader::new(&mut access, iter::empty())?
            }
        };
        let done = FutureReader::new(&mut access, async move {
            wasmtime::error::Ok(rx.await.unwrap_or(Ok(())))
        })?;
        Ok((stream, done))
    }
}

impl<T: Send + 'static> stdout::HostWithStore<T> for CliHost {
    async fn write_via_stream(
        accessor: &Accessor<T, Self>,
        data: StreamReader<u8>,
    ) -> wasmtime::Result<Result<(), ErrorCode>> {
        pipe_to_sink(accessor, STDOUT_PATH, data).await
    }
}

impl<T: Send + 'static> stderr::HostWithStore<T> for CliHost {
    async fn write_via_stream(
        accessor: &Accessor<T, Self>,
        data: StreamReader<u8>,
    ) -> wasmtime::Result<Result<(), ErrorCode>> {
        pipe_to_sink(accessor, STDERR_PATH, data).await
    }
}

async fn pipe_to_sink<T: Send + 'static>(
    accessor: &Accessor<T, CliHost>,
    cap_name: &str,
    mut data: StreamReader<u8>,
) -> wasmtime::Result<Result<(), ErrorCode>> {
    let sink: Option<Arc<dyn ByteWriter>> =
        accessor.with(|mut access| access.get().0.namespace().get::<dyn ByteWriter>(cap_name));
    let Some(sink) = sink else {
        accessor.with(|mut access| data.close(&mut access))?;
        return Ok(Err(ErrorCode::Pipe));
    };

    let (tx, rx) = oneshot::channel();
    accessor.with(|mut access| data.pipe(&mut access, SinkWriter::new(sink, tx)))?;
    Ok(rx.await.unwrap_or(Ok(())))
}
