//! Unix-style sandboxed process and virtual-PTY spawning over WaOS kernel capabilities.
//!
//! Translates POSIX program names (`/bin/brush`, `ls`, ...) into WaOS program URLs
//! (`bin://brush`, `bin://ls`), requests `packages.read` and `process.spawn` on demand via
//! `waos:permissions/broker`, and forwards only safe sandboxed capabilities (mounted directories,
//! `/bin`, clocks, random, and package/spawn handles) to child processes.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::future::{Future, poll_fn};
use std::io;
use std::path::Path;
use std::pin::Pin;
use std::rc::Rc;
use std::task::{Poll, Waker};

use crate::waos::kernel::handles::Handle;
use crate::waos::kernel::namespace;
use crate::waos::kernel::pipe::{self, Reader as PipeReader, Writer as PipeWriter};
use crate::waos::kernel::process as kernel_process;
use crate::waos::permissions::broker::{self, Request};
use crate::waos::terminal::pty;

pub use crate::waos::kernel::process::ExitStatus;

const CAP_PACKAGES_READ: &str = "packages.read";
const CAP_PROCESS_SPAWN: &str = "process.spawn";
const CTRL_C: u8 = 0x03;
const CTRL_D: u8 = 0x04;
const BACKSPACE: u8 = 0x08;
const DEL: u8 = 0x7f;

/// Resolves a POSIX program name or WaOS URL into a `waos:kernel/process.spawn` URL.
///
/// - `pkg://...` and `bin://...` pass through unchanged.
/// - `/bin/<cmd>` maps to `bin://<cmd>`.
/// - Bare `<cmd>` (containing no `/`) maps to `bin://<cmd>`.
pub fn resolve_program_url(program: &str) -> io::Result<String> {
    if program.starts_with("pkg://") || program.starts_with("bin://") {
        return Ok(program.to_owned());
    }
    if let Some(cmd) = program.strip_prefix("/bin/") {
        if !cmd.is_empty() && !cmd.contains('/') {
            return Ok(format!("bin://{cmd}"));
        }
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("invalid command path: {program}"),
        ));
    }
    if !program.is_empty() && !program.contains('/') {
        return Ok(format!("bin://{program}"));
    }
    Err(io::Error::new(
        io::ErrorKind::NotFound,
        format!("program path is outside /bin and has no WaOS URL scheme: {program}"),
    ))
}

/// Returns the user's configured default shell (`$SHELL`, else `/bin/brush` if present, else `/bin/sh`).
pub fn default_shell() -> String {
    if let Ok(shell) = std::env::var("SHELL")
        && !shell.is_empty()
    {
        return shell;
    }
    if Path::new("/bin/brush").exists() {
        return "/bin/brush".to_owned();
    }
    "/bin/sh".to_owned()
}

/// Ensures `capability` is bound in this process's namespace, requesting it from the host
/// `waos:permissions/broker` if absent.
pub async fn ensure_capability(capability: &str, reason: &str) -> io::Result<()> {
    let svc_path = format!("/svc/{capability}");
    if namespace::get_handle(&svc_path).is_some() {
        return Ok(());
    }
    let req = Request::new(capability);
    if !reason.is_empty() {
        req.set_reason(reason);
    }
    broker::request_capability(req)
        .await
        .map(|_| ())
        .map_err(|err| io::Error::new(io::ErrorKind::PermissionDenied, err))
}

/// Ensures both `packages.read` and `process.spawn` are available in this process's namespace.
pub async fn ensure_spawn_capabilities(reason: &str) -> io::Result<()> {
    ensure_capability(CAP_PACKAGES_READ, reason).await?;
    ensure_capability(CAP_PROCESS_SPAWN, reason).await
}

/// Unix-style builder for spawning sandboxed WaOS child processes.
#[derive(Clone, Debug)]
pub struct Command {
    program: String,
    args: Vec<String>,
    env: Vec<(String, String)>,
    inherit_env: bool,
    current_dir: Option<String>,
    permission_reason: Option<String>,
}

impl Command {
    pub fn new(program: impl Into<String>) -> Self {
        Self {
            program: program.into(),
            args: Vec::new(),
            env: Vec::new(),
            inherit_env: true,
            current_dir: None,
            permission_reason: None,
        }
    }

    pub fn arg(&mut self, arg: impl Into<String>) -> &mut Self {
        self.args.push(arg.into());
        self
    }

    pub fn args<I, S>(&mut self, args: I) -> &mut Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.args.extend(args.into_iter().map(Into::into));
        self
    }

    pub fn env(&mut self, key: impl Into<String>, val: impl Into<String>) -> &mut Self {
        self.env.push((key.into(), val.into()));
        self
    }

    pub fn envs<I, K, V>(&mut self, vars: I) -> &mut Self
    where
        I: IntoIterator<Item = (K, V)>,
        K: Into<String>,
        V: Into<String>,
    {
        for (k, v) in vars {
            self.env(k, v);
        }
        self
    }

    pub fn env_clear(&mut self) -> &mut Self {
        self.inherit_env = false;
        self.env.clear();
        self
    }

    pub fn current_dir(&mut self, dir: impl Into<String>) -> &mut Self {
        self.current_dir = Some(dir.into());
        self
    }

    /// Human-readable reason shown if the host prompts the user for `packages.read` / `process.spawn`.
    pub fn permission_reason(&mut self, reason: impl Into<String>) -> &mut Self {
        self.permission_reason = Some(reason.into());
        self
    }

    /// Spawns the command with piped `stdin`, `stdout`, and `stderr`.
    pub async fn spawn(&self) -> io::Result<Child> {
        let reason = self
            .permission_reason
            .as_deref()
            .unwrap_or("run sandboxed commands");
        ensure_spawn_capabilities(reason).await?;

        let url = resolve_program_url(&self.program)?;
        let (stdin_w, stdin_r) = pipe::create_pipe();
        let (stdout_w, stdout_r) = pipe::create_pipe();
        let (stderr_w, stderr_r) = pipe::create_pipe();

        let mut ns = collect_forwarded_namespace();
        ns.push(("/svc/cli.stdin".to_owned(), stdin_r.to_handle()));
        ns.push(("/svc/cli.stdout".to_owned(), stdout_w.to_handle()));
        ns.push(("/svc/cli.stderr".to_owned(), stderr_w.to_handle()));

        let env = self.build_env(false);
        let child = spawn_with_namespace(&url, &self.program, &self.args, env, &ns).await?;
        drop(stdin_r);
        drop(stdout_w);
        drop(stderr_w);

        Ok(Child {
            process: child,
            stdin: Some(stdin_w),
            stdout: Some(stdout_r),
            stderr: Some(stderr_r),
        })
    }

    /// Spawns the command attached to a new virtual PTY (`waos:terminal/pty`) of `(cols, rows)`.
    pub async fn spawn_in_terminal(&self, cols: u16, rows: u16) -> io::Result<TerminalChild> {
        let reason = self
            .permission_reason
            .as_deref()
            .unwrap_or("open an interactive terminal shell");
        ensure_spawn_capabilities(reason).await?;

        let url = resolve_program_url(&self.program)?;
        let controller = Rc::new(pty::Controller::new(cols.max(1), rows.max(1)));
        let (stdin_w, stdin_r) = pipe::create_pipe();
        let (out_w, out_r) = pipe::create_pipe();

        let mut ns = collect_forwarded_namespace();
        ns.push(("/svc/cli.stdin".to_owned(), stdin_r.to_handle()));
        ns.push(("/svc/cli.stdout".to_owned(), out_w.to_handle()));
        ns.push(("/svc/cli.stderr".to_owned(), out_w.to_handle()));
        ns.push(("/svc/terminal.control".to_owned(), controller.to_handle()));

        let env = self.build_env(true);
        let child = spawn_with_namespace(&url, &self.program, &self.args, env, &ns).await?;
        drop(stdin_r);
        drop(out_w);

        let echo = Rc::new(RefCell::new(EchoQueue::default()));
        Ok(TerminalChild {
            process: child,
            input: TerminalInput {
                writer: stdin_w,
                pty: controller.clone(),
                cooked: RefCell::new(CookedLine::default()),
                echo: echo.clone(),
            },
            output: TerminalOutput {
                reader: Rc::new(out_r),
                pending_read: None,
                echo,
                prev_was_cr: false,
            },
            control: TerminalControl { pty: controller },
        })
    }

    fn build_env(&self, is_terminal: bool) -> Vec<(String, String)> {
        let mut vars: Vec<(String, String)> = if self.inherit_env {
            std::env::vars().collect()
        } else {
            Vec::new()
        };

        for (key, value) in &self.env {
            upsert_env(&mut vars, key, value);
        }
        if let Some(dir) = &self.current_dir {
            upsert_env(&mut vars, "PWD", dir);
        }
        if !vars.iter().any(|(k, _)| k == "PATH") {
            vars.push(("PATH".to_owned(), "/bin".to_owned()));
        }
        if is_terminal && !vars.iter().any(|(k, _)| k == "TERM") {
            vars.push(("TERM".to_owned(), "xterm-256color".to_owned()));
        }
        vars
    }
}

/// A spawned child process with piped stdio.
pub struct Child {
    process: kernel_process::Child,
    pub stdin: Option<PipeWriter>,
    pub stdout: Option<PipeReader>,
    pub stderr: Option<PipeReader>,
}

impl Child {
    pub fn kill(&self) {
        self.process.kill();
    }

    pub async fn wait(&self) -> ExitStatus {
        self.process.wait().await
    }

    /// Splits into `(stdin, stdout, stderr, process)` for driving I/O concurrently.
    pub fn into_parts(
        self,
    ) -> (
        Option<PipeWriter>,
        Option<PipeReader>,
        Option<PipeReader>,
        kernel_process::Child,
    ) {
        (self.stdin, self.stdout, self.stderr, self.process)
    }
}

/// A child process running inside a virtual PTY (`waos:terminal/pty`).
pub struct TerminalChild {
    process: kernel_process::Child,
    input: TerminalInput,
    output: TerminalOutput,
    control: TerminalControl,
}

impl TerminalChild {
    /// Splits into independent input, output, PTY control, and process wait/kill halves.
    pub fn into_parts(
        self,
    ) -> (
        TerminalInput,
        TerminalOutput,
        TerminalControl,
        kernel_process::Child,
    ) {
        (self.input, self.output, self.control, self.process)
    }
}

/// Write half of a [`TerminalChild`].
///
/// When the child has enabled raw mode (`pty.is_raw_mode()`), bytes pass through verbatim.
/// Otherwise this implements a standard POSIX cooked-mode line discipline: local echo,
/// Backspace editing, `ICRNL` (`\r` -> `\n`) line buffering, `Ctrl-D` flush, and `Ctrl-C`
/// interrupt delivery so plain `stdin`/`fgets` programs (like `lua`, `cat`, `read`) work
/// interactively inside virtual terminals.
pub struct TerminalInput {
    writer: PipeWriter,
    pty: Rc<pty::Controller>,
    cooked: RefCell<CookedLine>,
    echo: Rc<RefCell<EchoQueue>>,
}

impl TerminalInput {
    pub async fn write(&self, bytes: Vec<u8>) -> io::Result<()> {
        if self.pty.is_raw_mode() {
            self.cooked.borrow_mut().clear();
            return self.writer.write(bytes).await.map_err(io::Error::other);
        }

        let (to_child, to_echo, interrupted) = self.cooked.borrow_mut().feed(&bytes);
        if !to_echo.is_empty() {
            self.echo.borrow_mut().push(&to_echo);
        }
        if interrupted {
            self.pty.interrupt();
        }
        if to_child.is_empty() {
            return Ok(());
        }
        self.writer.write(to_child).await.map_err(io::Error::other)
    }
}

type PendingPipeRead = Pin<Box<dyn Future<Output = Result<Vec<u8>, String>>>>;

/// Read half of a [`TerminalChild`] merging cooked-mode local echo with child output and
/// applying `ONLCR` (`\n` -> `\r\n`) across chunk boundaries.
pub struct TerminalOutput {
    reader: Rc<PipeReader>,
    pending_read: Option<PendingPipeRead>,
    echo: Rc<RefCell<EchoQueue>>,
    prev_was_cr: bool,
}

impl TerminalOutput {
    pub async fn read(&mut self, max_bytes: u64) -> io::Result<Vec<u8>> {
        let cap = usize::try_from(max_bytes).unwrap_or(64 * 1024).max(1);
        poll_fn(|cx| {
            // Serve cooked-mode echo bytes promptly without cancelling any in-flight pipe read.
            if let Some(echo_bytes) = self.echo.borrow_mut().pop(cap) {
                return Poll::Ready(Ok(echo_bytes));
            }
            self.echo.borrow_mut().register_waker(cx.waker());

            let pending = self.pending_read.get_or_insert_with(|| {
                let reader = self.reader.clone();
                Box::pin(async move { reader.read(max_bytes).await })
            });
            match pending.as_mut().poll(cx) {
                Poll::Pending => Poll::Pending,
                Poll::Ready(res) => {
                    self.pending_read = None;
                    let raw = match res {
                        Ok(bytes) => bytes,
                        Err(err) => return Poll::Ready(Err(io::Error::other(err))),
                    };
                    if raw.is_empty() {
                        return Poll::Ready(Ok(raw));
                    }
                    Poll::Ready(Ok(translate_onlcr(&raw, &mut self.prev_was_cr)))
                }
            }
        })
        .await
    }
}

#[derive(Default)]
struct EchoQueue {
    buf: VecDeque<u8>,
    waker: Option<Waker>,
}

impl EchoQueue {
    fn push(&mut self, bytes: &[u8]) {
        self.buf.extend(bytes);
        if let Some(waker) = self.waker.take() {
            waker.wake();
        }
    }

    fn pop(&mut self, max_bytes: usize) -> Option<Vec<u8>> {
        if self.buf.is_empty() {
            return None;
        }
        let n = self.buf.len().min(max_bytes);
        Some(self.buf.drain(..n).collect())
    }

    fn register_waker(&mut self, waker: &Waker) {
        self.waker = Some(waker.clone());
    }
}

#[derive(Default)]
struct CookedLine {
    line: Vec<u8>,
    prev_was_cr: bool,
}

impl CookedLine {
    fn clear(&mut self) {
        self.line.clear();
        self.prev_was_cr = false;
    }

    /// Processes incoming keyboard bytes in canonical/cooked mode, returning
    /// `(bytes_to_child_stdin, bytes_to_echo, interrupted)`.
    fn feed(&mut self, input: &[u8]) -> (Vec<u8>, Vec<u8>, bool) {
        let mut to_child = Vec::new();
        let mut to_echo = Vec::new();
        let mut interrupted = false;

        for &byte in input {
            // Collapse CRLF into a single newline.
            if byte == b'\n' && self.prev_was_cr {
                self.prev_was_cr = false;
                continue;
            }
            self.prev_was_cr = byte == b'\r';

            match byte {
                CTRL_C => {
                    self.line.clear();
                    to_echo.extend_from_slice(b"^C\r\n");
                    interrupted = true;
                }
                CTRL_D => {
                    if !self.line.is_empty() {
                        to_child.append(&mut self.line);
                    }
                }
                b'\r' | b'\n' => {
                    self.line.push(b'\n');
                    to_child.append(&mut self.line);
                    to_echo.extend_from_slice(b"\r\n");
                }
                BACKSPACE | DEL => {
                    if pop_last_utf8_char(&mut self.line) {
                        to_echo.extend_from_slice(b"\x08 \x08");
                    }
                }
                b => {
                    self.line.push(b);
                    if b >= 0x20 || b == b'\t' {
                        to_echo.push(b);
                    }
                }
            }
        }
        (to_child, to_echo, interrupted)
    }
}

fn pop_last_utf8_char(buf: &mut Vec<u8>) -> bool {
    if buf.is_empty() {
        return false;
    }
    while let Some(last) = buf.pop() {
        // Stop once we have removed the leading byte of a UTF-8 sequence (not 0b10xx_xxxx).
        if (last & 0b1100_0000) != 0b1000_0000 {
            break;
        }
    }
    true
}

/// Control handle for resizing or interrupting a [`TerminalChild`].
#[derive(Clone)]
pub struct TerminalControl {
    pty: Rc<pty::Controller>,
}

impl TerminalControl {
    pub fn resize(&self, cols: u16, rows: u16) {
        self.pty.set_size(cols.max(1), rows.max(1));
    }

    pub fn interrupt(&self) {
        self.pty.interrupt();
    }
}

fn translate_onlcr(input: &[u8], prev_was_cr: &mut bool) -> Vec<u8> {
    let mut out = Vec::with_capacity(input.len() + 16);
    for &byte in input {
        if byte == b'\n' && !*prev_was_cr {
            out.push(b'\r');
        }
        out.push(byte);
        *prev_was_cr = byte == b'\r';
    }
    out
}

async fn spawn_with_namespace(
    url: &str,
    program: &str,
    args: &[String],
    env: Vec<(String, String)>,
    ns: &[(String, Handle)],
) -> io::Result<kernel_process::Child> {
    let name = Path::new(program)
        .file_name()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or(program)
        .to_owned();
    let mut full_args = Vec::with_capacity(args.len() + 1);
    full_args.push(name.clone());
    full_args.extend(args.iter().cloned());

    let namespace: Vec<(String, &Handle)> = ns.iter().map(|(p, h)| (p.clone(), h)).collect();
    let config = kernel_process::SpawnConfig {
        name,
        namespace,
        args: full_args,
        env,
    };
    kernel_process::spawn(url.to_owned(), config)
        .await
        .map_err(map_spawn_error)
}

fn collect_forwarded_namespace() -> Vec<(String, Handle)> {
    let mut entries = Vec::new();
    for path in namespace::list_paths() {
        if should_forward(&path)
            && let Some(handle) = namespace::get_handle(&path)
        {
            entries.push((path, handle));
        }
    }
    entries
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
            | "/svc/packages.read"
            | "/svc/process.spawn"
            | "/svc/http"
            | "/svc/sockets"
    )
}

fn upsert_env(vars: &mut Vec<(String, String)>, key: &str, value: &str) {
    if let Some((_, existing)) = vars.iter_mut().find(|(k, _)| k == key) {
        *existing = value.to_owned();
    } else {
        vars.push((key.to_owned(), value.to_owned()));
    }
}

fn map_spawn_error(msg: String) -> io::Error {
    if msg.contains("not found") {
        io::Error::new(io::ErrorKind::NotFound, msg)
    } else if msg.contains("denied") || msg.contains("not granted") {
        io::Error::new(io::ErrorKind::PermissionDenied, msg)
    } else {
        io::Error::other(msg)
    }
}
