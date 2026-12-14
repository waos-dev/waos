//! Runner-agnostic terminal capability (`waos-cap-terminal`).
//!
//! Zero Wasmtime dependency, zero `unsafe`:
//! - `Terminal`: controlling terminal capability (`/svc/terminal`, capability equivalent of POSIX
//!   `/dev/tty`): dimensions + coalescing resize watch, raw-mode toggle, Ctrl-C interrupt signal,
//!   and direct controlling-terminal input/output streams for pipelines (`cat x.csv | csvlens`).
//! - `terminal_stream`: attaches `Arc<dyn Terminal>` as a secondary interface on a TTY byte-stream
//!   `Object` so per-stream `isatty` is queried directly from the stream handle—never inferred.
//! - `HostTerminal`: opens the host OS controlling terminal (`/dev/tty` on Unix), tracks
//!   `SIGWINCH` resizes, and automatically restores saved termios state on `Drop`.
//! - `VirtualTerminal`: in-memory virtual terminal controller (used by `PtySession` and E2E tests).
//! - `PtySession`: host-owned virtual PTY pair (`openpty` semantics) with POSIX cooked/raw line
//!   discipline and `ONLCR` output translation.

mod pty;

use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};

use async_trait::async_trait;
use tokio::sync::{Notify, watch};
use waos_kernel::{ByteReader, ByteWriter, Object};

pub use pty::PtySession;

/// Capability identifier for the controlling terminal (`/svc/terminal`).
pub const CAP_TERMINAL: &str = "terminal";

/// Wraps a [`ByteReader`] into a kernel [`Object`] that also exposes [`Terminal`], marking the
/// stream handle itself as a TTY input endpoint.
pub fn terminal_reader(reader: Arc<dyn ByteReader>, terminal: Arc<dyn Terminal>) -> Object {
    Object::from(reader).with(terminal)
}

/// Wraps a [`ByteWriter`] into a kernel [`Object`] that also exposes [`Terminal`], marking the
/// stream handle itself as a TTY output endpoint.
pub fn terminal_writer(writer: Arc<dyn ByteWriter>, terminal: Arc<dyn Terminal>) -> Object {
    Object::from(writer).with(terminal)
}

/// Controlling terminal capability (`/svc/terminal`).
#[async_trait]
pub trait Terminal: Send + Sync + 'static {
    /// Returns current `(cols, rows)`.
    fn size(&self) -> (u16, u16);

    /// Subscribes to terminal size updates (coalescing `watch` channel).
    ///
    /// The returned receiver has its current value already marked seen, so `.changed().await`
    /// resolves only on subsequent resizes and returns `Err` when the terminal closes.
    fn watch_size(&self) -> watch::Receiver<(u16, u16)>;

    /// Switches between raw input mode (`true`) and cooked mode (`false`).
    fn set_raw_mode(&self, enabled: bool) -> Result<(), String>;

    /// Waits until an interrupt signal (e.g. Ctrl-C) is delivered to the terminal.
    async fn wait_interrupt(&self);

    /// Opens a direct keyboard reader to the controlling terminal (`/dev/tty` equivalent).
    fn open_input(&self) -> Option<Arc<dyn ByteReader>> {
        None
    }

    /// Opens a direct output writer to the controlling terminal (`/dev/tty` equivalent).
    fn open_output(&self) -> Option<Arc<dyn ByteWriter>> {
        None
    }
}

/// Controlling terminal backed by the host OS `/dev/tty`. Restores saved termios on `Drop`.
pub struct HostTerminal {
    #[cfg(unix)]
    tty: Arc<std::fs::File>,
    #[cfg(unix)]
    saved: Mutex<Option<rustix::termios::Termios>>,
    size_tx: Arc<watch::Sender<(u16, u16)>>,
    #[cfg(unix)]
    winch_started: AtomicBool,
}

impl HostTerminal {
    /// Opens the host process's controlling terminal (`/dev/tty` on Unix).
    ///
    /// Returns `None` when the host process has no controlling terminal (e.g., headless CI,
    /// cron, or detached daemons), regardless of how `stdin`/`stdout`/`stderr` are redirected.
    pub fn open() -> Option<Self> {
        #[cfg(unix)]
        {
            let file = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open("/dev/tty")
                .ok()?;
            let initial = query_unix_size(&file);
            let (size_tx, _) = watch::channel(initial);
            Some(Self {
                tty: Arc::new(file),
                saved: Mutex::new(None),
                size_tx: Arc::new(size_tx),
                winch_started: AtomicBool::new(false),
            })
        }
        #[cfg(not(unix))]
        {
            None
        }
    }

    #[cfg(unix)]
    fn ensure_winch_watcher(&self) {
        if self.winch_started.swap(true, Ordering::AcqRel) {
            return;
        }
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            self.winch_started.store(false, Ordering::Release);
            return;
        };
        let weak_tty = Arc::downgrade(&self.tty);
        let weak_tx = Arc::downgrade(&self.size_tx);
        handle.spawn(async move {
            let Ok(mut sigwinch) =
                tokio::signal::unix::signal(tokio::signal::unix::SignalKind::window_change())
            else {
                return;
            };
            while sigwinch.recv().await.is_some() {
                let (Some(tty), Some(tx)) = (weak_tty.upgrade(), weak_tx.upgrade()) else {
                    break;
                };
                let next = query_unix_size(&tty);
                tx.send_if_modified(|cur| {
                    if *cur != next {
                        *cur = next;
                        true
                    } else {
                        false
                    }
                });
            }
        });
    }
}

#[cfg(unix)]
fn query_unix_size(file: &std::fs::File) -> (u16, u16) {
    if let Ok(ws) = rustix::termios::tcgetwinsize(file)
        && ws.ws_col > 0
        && ws.ws_row > 0
    {
        return (ws.ws_col, ws.ws_row);
    }
    (80, 24)
}

#[cfg(unix)]
struct HostTtyReader(tokio::sync::Mutex<tokio::fs::File>);

#[cfg(unix)]
#[async_trait]
impl ByteReader for HostTtyReader {
    async fn read_chunk(&self, max_bytes: usize) -> io::Result<Vec<u8>> {
        use tokio::io::AsyncReadExt;
        if max_bytes == 0 {
            return Ok(Vec::new());
        }
        let mut buf = vec![0u8; max_bytes];
        let mut file = self.0.lock().await;
        let n = file.read(&mut buf).await?;
        buf.truncate(n);
        Ok(buf)
    }
}

#[cfg(unix)]
struct HostTtyWriter(tokio::sync::Mutex<tokio::fs::File>);

#[cfg(unix)]
#[async_trait]
impl ByteWriter for HostTtyWriter {
    async fn write_chunk(&self, bytes: Vec<u8>) -> io::Result<()> {
        use tokio::io::AsyncWriteExt;
        if bytes.is_empty() {
            return Ok(());
        }
        let mut file = self.0.lock().await;
        file.write_all(&bytes).await?;
        file.flush().await
    }
}

#[async_trait]
impl Terminal for HostTerminal {
    fn size(&self) -> (u16, u16) {
        #[cfg(unix)]
        {
            query_unix_size(&self.tty)
        }
        #[cfg(not(unix))]
        {
            *self.size_tx.borrow()
        }
    }

    fn watch_size(&self) -> watch::Receiver<(u16, u16)> {
        #[cfg(unix)]
        self.ensure_winch_watcher();
        let mut rx = self.size_tx.subscribe();
        rx.borrow_and_update();
        rx
    }

    fn set_raw_mode(&self, enabled: bool) -> Result<(), String> {
        #[cfg(unix)]
        {
            use rustix::termios::{OptionalActions, OutputModes, tcgetattr, tcsetattr};

            let mut saved = self.saved.lock().unwrap_or_else(|p| p.into_inner());
            if enabled {
                let original = tcgetattr(&*self.tty).map_err(|e| e.to_string())?;
                let mut raw = original.clone();
                raw.make_raw();
                // Keep output newline translation (`\n` -> `\r\n`) enabled so line editors
                // and child commands do not staircase across columns.
                raw.output_modes |= OutputModes::OPOST | OutputModes::ONLCR;
                tcsetattr(&*self.tty, OptionalActions::Now, &raw).map_err(|e| e.to_string())?;
                if saved.is_none() {
                    *saved = Some(original);
                }
            } else if let Some(original) = saved.take() {
                tcsetattr(&*self.tty, OptionalActions::Now, &original)
                    .map_err(|e| e.to_string())?;
            }
            Ok(())
        }
        #[cfg(not(unix))]
        {
            let _ = enabled;
            Err("raw mode is only supported on Unix hosts".to_owned())
        }
    }

    async fn wait_interrupt(&self) {
        let _ = tokio::signal::ctrl_c().await;
    }

    fn open_input(&self) -> Option<Arc<dyn ByteReader>> {
        #[cfg(unix)]
        {
            let dup = self.tty.try_clone().ok()?;
            Some(Arc::new(HostTtyReader(tokio::sync::Mutex::new(
                tokio::fs::File::from_std(dup),
            ))))
        }
        #[cfg(not(unix))]
        {
            None
        }
    }

    fn open_output(&self) -> Option<Arc<dyn ByteWriter>> {
        #[cfg(unix)]
        {
            let dup = self.tty.try_clone().ok()?;
            Some(Arc::new(HostTtyWriter(tokio::sync::Mutex::new(
                tokio::fs::File::from_std(dup),
            ))))
        }
        #[cfg(not(unix))]
        {
            None
        }
    }
}

impl Drop for HostTerminal {
    fn drop(&mut self) {
        #[cfg(unix)]
        {
            let saved = self.saved.lock().unwrap_or_else(|p| p.into_inner()).take();
            if let Some(original) = saved {
                let _ = rustix::termios::tcsetattr(
                    &*self.tty,
                    rustix::termios::OptionalActions::Now,
                    &original,
                );
            }
        }
    }
}

/// In-memory virtual [`Terminal`] controlled programmatically by a parent terminal emulator
/// (e.g. via `waos:terminal/pty`) or by deterministic tests.
pub struct VirtualTerminal {
    size_tx: watch::Sender<(u16, u16)>,
    raw_mode: AtomicBool,
    pending_interrupt: AtomicBool,
    interrupt: Notify,
    direct_input: Mutex<Option<Arc<dyn ByteReader>>>,
    direct_output: Mutex<Weak<dyn ByteWriter>>,
}

/// Alias retained for deterministic E2E tests.
pub type SimulatedTerminal = VirtualTerminal;

impl VirtualTerminal {
    pub fn new(cols: u16, rows: u16) -> Self {
        let (size_tx, _) = watch::channel((cols, rows));
        Self {
            size_tx,
            raw_mode: AtomicBool::new(false),
            pending_interrupt: AtomicBool::new(false),
            interrupt: Notify::new(),
            direct_input: Mutex::new(None),
            direct_output: Mutex::new(Weak::<DummyWriter>::new()),
        }
    }

    pub(crate) fn attach_direct_io(
        &self,
        input: Arc<dyn ByteReader>,
        output: Weak<dyn ByteWriter>,
    ) {
        *self.direct_input.lock().unwrap_or_else(|p| p.into_inner()) = Some(input);
        *self.direct_output.lock().unwrap_or_else(|p| p.into_inner()) = output;
    }

    pub fn set_size(&self, cols: u16, rows: u16) {
        self.size_tx.send_if_modified(|cur| {
            let next = (cols, rows);
            if *cur != next {
                *cur = next;
                true
            } else {
                false
            }
        });
    }

    pub fn is_raw_mode(&self) -> bool {
        self.raw_mode.load(Ordering::SeqCst)
    }

    pub fn send_interrupt(&self) {
        self.pending_interrupt.store(true, Ordering::Release);
        self.interrupt.notify_waiters();
    }
}

struct DummyWriter;

#[async_trait]
impl ByteWriter for DummyWriter {
    async fn write_chunk(&self, _bytes: Vec<u8>) -> io::Result<()> {
        Ok(())
    }
}

#[async_trait]
impl Terminal for VirtualTerminal {
    fn size(&self) -> (u16, u16) {
        *self.size_tx.borrow()
    }

    fn watch_size(&self) -> watch::Receiver<(u16, u16)> {
        let mut rx = self.size_tx.subscribe();
        rx.borrow_and_update();
        rx
    }

    fn set_raw_mode(&self, enabled: bool) -> Result<(), String> {
        self.raw_mode.store(enabled, Ordering::SeqCst);
        Ok(())
    }

    async fn wait_interrupt(&self) {
        loop {
            let notified = self.interrupt.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.pending_interrupt.swap(false, Ordering::AcqRel) {
                return;
            }
            notified.await;
        }
    }

    fn open_input(&self) -> Option<Arc<dyn ByteReader>> {
        self.direct_input
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    fn open_output(&self) -> Option<Arc<dyn ByteWriter>> {
        self.direct_output
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .upgrade()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn simulated_terminal_tracks_size_watch_raw_mode_and_interrupts() {
        let term = Arc::new(SimulatedTerminal::new(100, 30));
        assert_eq!(term.size(), (100, 30));
        assert!(!term.is_raw_mode());

        let mut size_rx = term.watch_size();
        term.set_raw_mode(true).unwrap();
        assert!(term.is_raw_mode());

        // Rapid resizes coalesce to the latest dimensions.
        term.set_size(110, 35);
        term.set_size(120, 40);
        assert_eq!(term.size(), (120, 40));
        size_rx.changed().await.unwrap();
        assert_eq!(*size_rx.borrow_and_update(), (120, 40));

        let term2 = term.clone();
        let waiter = tokio::spawn(async move {
            term2.wait_interrupt().await;
        });
        tokio::task::yield_now().await;
        term.send_interrupt();
        waiter.await.unwrap();

        // An interrupt sent while nobody is waiting must not be lost.
        term.send_interrupt();
        term.wait_interrupt().await;
    }
}
