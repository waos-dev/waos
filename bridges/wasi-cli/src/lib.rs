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
use waos_cap_terminal::Terminal;
use waos_kernel::{ByteReader, ByteWriter, Object, ProcessEnv, ProcessHandle};
use waos_runner_wasm::{Interface, ProcessExit, WasmProcess};
use wasmtime::component::{Access, FutureReader, HasData, Linker, Resource, StreamReader};

use sink_writer::{SinkWriter, SourceReader};

const STDIN_PATH: &str = "/svc/cli.stdin";
const STDOUT_PATH: &str = "/svc/cli.stdout";
const STDERR_PATH: &str = "/svc/cli.stderr";

/// Registers stdin, stdout, and stderr byte-stream capabilities in `ProcessEnv`.
pub fn with_stdio(
    env: ProcessEnv,
    stdin: Arc<dyn ByteReader>,
    stdout: Arc<dyn ByteWriter>,
    stderr: Arc<dyn ByteWriter>,
) -> ProcessEnv {
    with_stdio_objects(
        env,
        Object::from(stdin),
        Object::from(stdout),
        Object::from(stderr),
    )
}

/// Registers pre-assembled stdio kernel [`Object`] handles (e.g. TTY stream handles exposing both
/// `ByteReader`/`ByteWriter` and `Terminal`) in `ProcessEnv`.
pub fn with_stdio_objects(
    env: ProcessEnv,
    stdin: Object,
    stdout: Object,
    stderr: Object,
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

pub struct CliView<'a>(pub &'a mut ProcessHandle);

pub struct TerminalInputRep;
pub struct TerminalOutputRep;

mod bindings {
    wasmtime::component::bindgen!({
        inline: "
            package waos:cli-host;
            world host {
                import wasi:cli/types@0.3.0;
                import wasi:cli/environment@0.3.0;
                import wasi:cli/exit@0.3.0;
                import wasi:cli/stdin@0.3.0;
                import wasi:cli/stdout@0.3.0;
                import wasi:cli/stderr@0.3.0;
                import wasi:cli/terminal-input@0.3.0;
                import wasi:cli/terminal-output@0.3.0;
                import wasi:cli/terminal-stdin@0.3.0;
                import wasi:cli/terminal-stdout@0.3.0;
                import wasi:cli/terminal-stderr@0.3.0;
            }
        ",
        path: ["wit/wasi-cli"],
        imports: {
            "wasi:cli/stdin.read-via-stream": store | trappable,
            "wasi:cli/stdout.write-via-stream": store | trappable,
            "wasi:cli/stderr.write-via-stream": store | trappable,
            default: trappable,
        },
        with: {
            "wasi:cli/terminal-input.terminal-input": super::TerminalInputRep,
            "wasi:cli/terminal-output.terminal-output": super::TerminalOutputRep,
        },
    });
}

pub(crate) use bindings::wasi::cli::types::ErrorCode;
use bindings::wasi::cli::{
    environment, exit, stderr, stdin, stdout, terminal_input, terminal_output, terminal_stderr,
    terminal_stdin, terminal_stdout,
};

pub struct CliBridge;

impl Interface for CliBridge {
    fn add_to_linker(&self, linker: &mut Linker<WasmProcess>) -> wasmtime::Result<()> {
        fn view(wp: &mut WasmProcess) -> CliView<'_> {
            CliView(wp.process_mut())
        }
        environment::add_to_linker::<_, CliHost>(linker, view)?;
        exit::add_to_linker::<_, CliHost>(linker, view)?;
        stdin::add_to_linker::<_, CliHost>(linker, view)?;
        stdout::add_to_linker::<_, CliHost>(linker, view)?;
        stderr::add_to_linker::<_, CliHost>(linker, view)?;
        terminal_input::add_to_linker::<_, CliHost>(linker, view)?;
        terminal_output::add_to_linker::<_, CliHost>(linker, view)?;
        terminal_stdin::add_to_linker::<_, CliHost>(linker, view)?;
        terminal_stdout::add_to_linker::<_, CliHost>(linker, view)?;
        terminal_stderr::add_to_linker::<_, CliHost>(linker, view)
    }
}

impl exit::Host for CliView<'_> {
    fn exit(&mut self, status: Result<(), ()>) -> wasmtime::Result<()> {
        let code = if status.is_ok() { 0 } else { 1 };
        Err(wasmtime::Error::new(ProcessExit(code)))
    }

    fn exit_with_code(&mut self, status_code: u8) -> wasmtime::Result<()> {
        Err(wasmtime::Error::new(ProcessExit(i64::from(status_code))))
    }
}

impl terminal_input::Host for CliView<'_> {}
impl terminal_input::HostTerminalInput for CliView<'_> {
    fn drop(&mut self, _rep: Resource<TerminalInputRep>) -> wasmtime::Result<()> {
        Ok(())
    }
}

impl terminal_output::Host for CliView<'_> {}
impl terminal_output::HostTerminalOutput for CliView<'_> {
    fn drop(&mut self, _rep: Resource<TerminalOutputRep>) -> wasmtime::Result<()> {
        Ok(())
    }
}

impl terminal_stdin::Host for CliView<'_> {
    fn get_terminal_stdin(&mut self) -> wasmtime::Result<Option<Resource<TerminalInputRep>>> {
        if stream_is_terminal(self.0, STDIN_PATH) {
            Ok(Some(Resource::new_own(0)))
        } else {
            Ok(None)
        }
    }
}

impl terminal_stdout::Host for CliView<'_> {
    fn get_terminal_stdout(&mut self) -> wasmtime::Result<Option<Resource<TerminalOutputRep>>> {
        if stream_is_terminal(self.0, STDOUT_PATH) {
            Ok(Some(Resource::new_own(1)))
        } else {
            Ok(None)
        }
    }
}

impl terminal_stderr::Host for CliView<'_> {
    fn get_terminal_stderr(&mut self) -> wasmtime::Result<Option<Resource<TerminalOutputRep>>> {
        if stream_is_terminal(self.0, STDERR_PATH) {
            Ok(Some(Resource::new_own(2)))
        } else {
            Ok(None)
        }
    }
}

fn stream_is_terminal(process: &ProcessHandle, path: &str) -> bool {
    process.namespace().get::<dyn Terminal>(path).is_some()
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
    fn write_via_stream(
        access: Access<'_, T, Self>,
        data: StreamReader<u8>,
    ) -> wasmtime::Result<FutureReader<Result<(), ErrorCode>>> {
        pipe_to_sink(access, STDOUT_PATH, data)
    }
}

impl<T: Send + 'static> stderr::HostWithStore<T> for CliHost {
    fn write_via_stream(
        access: Access<'_, T, Self>,
        data: StreamReader<u8>,
    ) -> wasmtime::Result<FutureReader<Result<(), ErrorCode>>> {
        pipe_to_sink(access, STDERR_PATH, data)
    }
}

fn pipe_to_sink<T: Send + 'static>(
    mut access: Access<'_, T, CliHost>,
    cap_name: &str,
    mut data: StreamReader<u8>,
) -> wasmtime::Result<FutureReader<Result<(), ErrorCode>>> {
    let sink: Option<Arc<dyn ByteWriter>> =
        access.get().0.namespace().get::<dyn ByteWriter>(cap_name);
    let (tx, rx) = oneshot::channel();
    match sink {
        Some(sink) => data.pipe(&mut access, SinkWriter::new(sink, tx))?,
        None => {
            data.close(&mut access)?;
            let _ = tx.send(Err(ErrorCode::Pipe));
        }
    }
    FutureReader::new(&mut access, async move {
        wasmtime::error::Ok(rx.await.unwrap_or(Ok(())))
    })
}
