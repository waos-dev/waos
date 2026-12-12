//! Runner-agnostic terminal control capability (`waos-cap-terminal`).
//!
//! Zero Wasmtime dependency, zero `unsafe`:
//! - `Terminal`: minimal control plane (size, raw mode toggle, Ctrl-C interrupt signal).
//!   Byte I/O continues to flow through `/svc/cli.{stdin,stdout,stderr}`.
//! - `HostTerminal`: controls the host OS TTY (raw input while preserving `OPOST | ONLCR`
//!   so `\n` translates to `\r\n`, matching `brush-interactive` / readline expectations) and
//!   automatically restores the saved terminal state on `Drop`.
//! - `VirtualTerminal`: in-memory virtual terminal controller (used by `PtySession` and E2E tests).
//! - `PtySession`: host-owned virtual PTY pair (`openpty` semantics) with POSIX cooked/raw line
//!   discipline and `ONLCR` output translation.

mod pty;

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use async_trait::async_trait;
use tokio::sync::Notify;

pub use pty::PtySession;

/// Capability identifier for terminal control (`/svc/terminal.control`).
pub const CAP_TERMINAL: &str = "terminal.control";

/// Minimal terminal control plane.
#[async_trait]
pub trait Terminal: Send + Sync + 'static {
    /// Returns `(cols, rows)`.
    fn size(&self) -> (u16, u16);

    /// Switches between raw input mode (`true`) and cooked mode (`false`).
    fn set_raw_mode(&self, enabled: bool) -> Result<(), String>;

    /// Waits until an interrupt signal (e.g. Ctrl-C) is delivered to the terminal.
    async fn wait_interrupt(&self);
}

/// Terminal control backed by the host OS TTY. Restores original termios automatically on `Drop`.
pub struct HostTerminal {
    #[cfg(unix)]
    saved: Mutex<Option<rustix::termios::Termios>>,
}

impl HostTerminal {
    pub fn new() -> Self {
        Self {
            #[cfg(unix)]
            saved: Mutex::new(None),
        }
    }
}

impl Default for HostTerminal {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl Terminal for HostTerminal {
    fn size(&self) -> (u16, u16) {
        #[cfg(unix)]
        {
            let fd = rustix::stdio::stdout();
            if let Ok(ws) = rustix::termios::tcgetwinsize(fd)
                && ws.ws_col > 0
                && ws.ws_row > 0
            {
                return (ws.ws_col, ws.ws_row);
            }
        }
        (80, 24)
    }

    fn set_raw_mode(&self, enabled: bool) -> Result<(), String> {
        #[cfg(unix)]
        {
            use rustix::termios::{OptionalActions, OutputModes, tcgetattr, tcsetattr};

            let fd = rustix::stdio::stdin();
            let mut saved = self.saved.lock().unwrap_or_else(|p| p.into_inner());
            if enabled {
                let original = tcgetattr(fd).map_err(|e| e.to_string())?;
                let mut raw = original.clone();
                raw.make_raw();
                // Keep output newline translation (`\n` -> `\r\n`) enabled so line editors
                // and child commands do not staircase across columns.
                raw.output_modes |= OutputModes::OPOST | OutputModes::ONLCR;
                tcsetattr(fd, OptionalActions::Now, &raw).map_err(|e| e.to_string())?;
                if saved.is_none() {
                    *saved = Some(original);
                }
            } else if let Some(original) = saved.take() {
                tcsetattr(fd, OptionalActions::Now, &original).map_err(|e| e.to_string())?;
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
}

impl Drop for HostTerminal {
    fn drop(&mut self) {
        #[cfg(unix)]
        {
            let saved = self.saved.lock().unwrap_or_else(|p| p.into_inner()).take();
            if let Some(original) = saved {
                let _ = rustix::termios::tcsetattr(
                    rustix::stdio::stdin(),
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
    size: Mutex<(u16, u16)>,
    raw_mode: AtomicBool,
    pending_interrupt: AtomicBool,
    interrupt: Notify,
}

/// Alias retained for deterministic E2E tests.
pub type SimulatedTerminal = VirtualTerminal;

impl VirtualTerminal {
    pub fn new(cols: u16, rows: u16) -> Self {
        Self {
            size: Mutex::new((cols, rows)),
            raw_mode: AtomicBool::new(false),
            pending_interrupt: AtomicBool::new(false),
            interrupt: Notify::new(),
        }
    }

    pub fn set_size(&self, cols: u16, rows: u16) {
        *self.size.lock().unwrap_or_else(|p| p.into_inner()) = (cols, rows);
    }

    pub fn is_raw_mode(&self) -> bool {
        self.raw_mode.load(Ordering::SeqCst)
    }

    pub fn send_interrupt(&self) {
        self.pending_interrupt.store(true, Ordering::Release);
        self.interrupt.notify_waiters();
    }
}

#[async_trait]
impl Terminal for VirtualTerminal {
    fn size(&self) -> (u16, u16) {
        *self.size.lock().unwrap_or_else(|p| p.into_inner())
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
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[tokio::test]
    async fn simulated_terminal_tracks_size_raw_mode_and_interrupts() {
        let term = Arc::new(SimulatedTerminal::new(100, 30));
        assert_eq!(term.size(), (100, 30));
        assert!(!term.is_raw_mode());

        term.set_raw_mode(true).unwrap();
        assert!(term.is_raw_mode());
        term.set_size(120, 40);
        assert_eq!(term.size(), (120, 40));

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
