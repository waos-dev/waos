//! `ProcessLauncher` for `brush` over `waos:kernel/{handles,namespace,pipe,process}`.

use std::any::Any;
use std::io;
use std::path::Path;

use brush_core::ExecutionResult;
use brush_core::ShellFd;
use brush_core::extensions::{Pipe, ProcessLauncher};
use brush_core::openfiles::{OpenFile, OpenFiles, OpenOptions, Stream};
use brush_core::processes::{ChildProcess, LaunchRequest};
use brush_core::sys::fs::NullStream;
use send_wrapper::SendWrapper;

use crate::files::RedirectedFile;
use crate::pipes::{self, PipeReaderEnd, PipeWriterEnd};
use crate::waos::kernel::handles::Handle;
use crate::waos::kernel::namespace;
use crate::waos::kernel::process::{self, ExitStatus, SpawnConfig};
use crate::waos::terminal::control;

const INTERRUPTED: u8 = 130;
const KILLED: u8 = 137;

const STANDARD_STREAMS: [(ShellFd, &str); 3] = [
    (OpenFiles::STDIN_FD, "/svc/cli.stdin"),
    (OpenFiles::STDOUT_FD, "/svc/cli.stdout"),
    (OpenFiles::STDERR_FD, "/svc/cli.stderr"),
];

#[derive(Clone, Default)]
pub struct Launcher;

impl ProcessLauncher for Launcher {
    fn spawn(&self, request: LaunchRequest) -> io::Result<ChildProcess> {
        let url = resolve_program_url(&request.program.to_string_lossy());

        let mut owned: Vec<(String, Handle)> = Vec::new();
        for path in namespace::list_paths() {
            if should_forward(&path)
                && let Some(h) = namespace::get_handle(&path)
            {
                owned.push((path, h));
            }
        }

        // Forward `/svc/terminal.control` only when child inherits both stdin and stdout from terminal.
        let inherits_terminal = matches!(
            request.open_files.try_fd(OpenFiles::STDIN_FD),
            Some(OpenFile::Stdin(_))
        ) && matches!(
            request.open_files.try_fd(OpenFiles::STDOUT_FD),
            Some(OpenFile::Stdout(_))
        );
        if inherits_terminal && let Some(h) = namespace::get_handle("/svc/terminal.control") {
            owned.push(("/svc/terminal.control".to_owned(), h));
        }

        for (fd, svc_path) in STANDARD_STREAMS {
            if let Some(handle) = stream_handle(&request.open_files, fd)? {
                owned.push((svc_path.to_owned(), handle));
            }
        }

        let ns_entries: Vec<(String, &Handle)> =
            owned.iter().map(|(p, h)| (p.clone(), h)).collect();

        let mut args = vec![request.argv0.clone()];
        args.extend(request.args.iter().cloned());

        let mut env: Vec<(String, String)> = request
            .env
            .iter()
            .filter(|(k, _)| k != "PWD")
            .cloned()
            .collect();
        env.push((
            "PWD".to_owned(),
            request.working_dir.to_string_lossy().into_owned(),
        ));

        let config = SpawnConfig {
            name: request.argv0.clone(),
            args,
            env,
            namespace: ns_entries,
        };

        let child = process::spawn(&url, &config).map_err(spawn_error)?;
        let ended = async move {
            tokio::select! {
                status = child.wait() => match status {
                    ExitStatus::Exited(code) => Ok(ExecutionResult::new(code as u8)),
                    ExitStatus::Killed => Ok(ExecutionResult::new(KILLED)),
                    ExitStatus::Crashed(reason) => Err(io::Error::other(reason)),
                },
                true = control::wait_interrupt() => {
                    child.kill();
                    let _ = child.wait().await;
                    Ok(ExecutionResult::new(INTERRUPTED))
                }
            }
        };
        Ok(ChildProcess::from_future(SendWrapper::new(ended)))
    }

    fn pipe(&self) -> io::Result<Option<Pipe>> {
        Ok(Some(pipes::pipe()))
    }

    fn open_file(&self, path: &Path, options: OpenOptions) -> io::Result<Option<Box<dyn Stream>>> {
        Ok(Some(Box::new(RedirectedFile::open(path, options)?)))
    }
}

fn resolve_program_url(program: &str) -> String {
    if program.starts_with("pkg://") || program.starts_with("bin://") {
        return program.to_owned();
    }
    let bare = program.strip_prefix("/bin/").unwrap_or(program);
    format!("bin://{bare}")
}

fn should_forward(path: &str) -> bool {
    if path == "/pkg" {
        return false;
    }
    if !path.starts_with("/svc/") {
        return true;
    }
    matches!(
        path,
        "/svc/clocks.monotonic"
            | "/svc/clocks.system"
            | "/svc/random.source"
            | "/svc/http"
            | "/svc/sockets"
    )
}

fn stream_handle(open_files: &OpenFiles, fd: ShellFd) -> io::Result<Option<Handle>> {
    match open_files.try_fd(fd) {
        None => Ok(None),
        Some(OpenFile::Stdin(_)) => Ok(namespace::get_handle("/svc/cli.stdin")),
        Some(OpenFile::Stdout(_)) => Ok(namespace::get_handle("/svc/cli.stdout")),
        Some(OpenFile::Stderr(_)) => Ok(namespace::get_handle("/svc/cli.stderr")),
        Some(OpenFile::Stream(stream)) => stream_to_handle(stream.as_any(), fd),
        Some(_) => Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "unsupported file descriptor for child stdio",
        )),
    }
}

fn stream_to_handle(stream: &dyn Any, fd: ShellFd) -> io::Result<Option<Handle>> {
    if stream.is::<NullStream>() {
        Ok(None)
    } else if let Some(reader) = stream.downcast_ref::<PipeReaderEnd>() {
        Ok(Some(reader.to_handle()))
    } else if let Some(writer) = stream.downcast_ref::<PipeWriterEnd>() {
        Ok(Some(writer.to_handle()))
    } else if let Some(file) = stream.downcast_ref::<RedirectedFile>() {
        let handle = if fd == OpenFiles::STDIN_FD {
            file.to_reader_handle()?
        } else {
            file.to_writer_handle()?
        };
        Ok(Some(handle))
    } else {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "unsupported stream type for child process",
        ))
    }
}

fn spawn_error(msg: String) -> io::Error {
    if msg.contains("not found") {
        io::Error::new(io::ErrorKind::NotFound, msg)
    } else {
        io::Error::other(msg)
    }
}
