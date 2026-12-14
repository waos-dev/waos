//! Host-owned virtual PTY session (`PtySession`) with POSIX cooked/raw line discipline.
//!
//! Combines control state (`VirtualTerminal`) with master/slave byte streams (`ByteReader` /
//! `ByteWriter`) so terminal emulators share one consistent host implementation for:
//! - Cooked mode (`!is_raw_mode()`): local echo (`ECHOCTL`), column-aware Backspace/Ctrl-U/Ctrl-W
//!   editing (handling Tabs, UTF-8 wide characters, and control sequences), `ICRNL` (`\r` -> `\n`),
//!   line buffering, `Ctrl-D` flush / one-shot EOF, and `Ctrl-C` interrupt delivery.
//! - Raw mode (`is_raw_mode()`): verbatim byte passthrough.
//! - Output `ONLCR` (`\n` -> `\r\n`) across chunk boundaries.
//! - Clean EOF on `master_output` the moment all slave output handles close (echo uses a weak
//!   sender so holding `PtySession` or `master_input` never keeps the output stream open).

use std::collections::VecDeque;
use std::io;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use tokio::sync::mpsc;
use unicode_width::UnicodeWidthChar;
use waos_kernel::{ByteReader, ByteWriter, Object};

use crate::{Terminal, VirtualTerminal, terminal_reader, terminal_writer};

const PTY_CHANNEL_CAPACITY: usize = 64;
const TAB_STOP: usize = 8;

const CTRL_C: u8 = 0x03;
const CTRL_D: u8 = 0x04;
const BACKSPACE: u8 = 0x08;
const CTRL_U: u8 = 0x15;
const CTRL_W: u8 = 0x17;
const DEL: u8 = 0x7f;

/// Host-owned virtual PTY pair analogous to Unix `openpty()`.
pub struct PtySession {
    terminal: Arc<VirtualTerminal>,
    master_input: Mutex<Option<Arc<dyn ByteWriter>>>,
    master_output: Mutex<Option<Arc<dyn ByteReader>>>,
    slave_stdin: Mutex<Option<Arc<dyn ByteReader>>>,
    slave_stdout: Mutex<Option<Arc<dyn ByteWriter>>>,
}

impl PtySession {
    pub fn new(cols: u16, rows: u16) -> Self {
        let terminal = Arc::new(VirtualTerminal::new(cols.max(1), rows.max(1)));
        let (slave_in_tx, slave_in_rx) = mpsc::channel::<PtyInputChunk>(PTY_CHANNEL_CAPACITY);
        let (out_tx, out_rx) = mpsc::channel::<Vec<u8>>(PTY_CHANNEL_CAPACITY);
        let echo_tx = out_tx.downgrade();
        let column = Arc::new(Mutex::new(ColumnTracker::default()));

        let master_input: Arc<dyn ByteWriter> = Arc::new(PtyMasterInput {
            terminal: terminal.clone(),
            slave_in_tx,
            echo_tx,
            column: column.clone(),
            cooked: Mutex::new(CookedLine::default()),
        });
        let master_output: Arc<dyn ByteReader> = Arc::new(PtyMasterOutput {
            rx: tokio::sync::Mutex::new(out_rx),
            residual: Mutex::new(VecDeque::new()),
        });
        let slave_stdin: Arc<dyn ByteReader> = Arc::new(PtySlaveInput {
            state: tokio::sync::Mutex::new(SlaveInputState {
                rx: slave_in_rx,
                leftover: Vec::new(),
            }),
        });
        let slave_stdout: Arc<dyn ByteWriter> = Arc::new(PtySlaveOutput {
            terminal: terminal.clone(),
            out_tx,
            column,
            prev_was_cr: Mutex::new(false),
        });
        terminal.attach_direct_io(slave_stdin.clone(), Arc::downgrade(&slave_stdout));

        Self {
            terminal,
            master_input: Mutex::new(Some(master_input)),
            master_output: Mutex::new(Some(master_output)),
            slave_stdin: Mutex::new(Some(slave_stdin)),
            slave_stdout: Mutex::new(Some(slave_stdout)),
        }
    }

    pub fn take_master_input(&self) -> Option<Arc<dyn ByteWriter>> {
        self.master_input
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take()
    }

    pub fn take_master_output(&self) -> Option<Arc<dyn ByteReader>> {
        self.master_output
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take()
    }

    /// Takes the slave-side stdin `ByteReader` for binding at `/svc/cli.stdin`.
    pub fn take_slave_stdin(&self) -> Option<Arc<dyn ByteReader>> {
        self.slave_stdin
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take()
    }

    /// Takes the sole strong slave-side stdout/stderr `ByteWriter` for binding at
    /// `/svc/cli.stdout` and `/svc/cli.stderr`. Once transferred to the child's namespace,
    /// `master_output` observes EOF immediately when the child exits.
    pub fn take_slave_stdout(&self) -> Option<Arc<dyn ByteWriter>> {
        self.slave_stdout
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take()
    }

    /// Takes the slave-side stdin `ByteReader` wrapped as a TTY handle (`ByteReader` + `Terminal`)
    /// for binding at `/svc/cli.stdin`.
    pub fn take_slave_stdin_handle(&self) -> Option<Object> {
        self.take_slave_stdin()
            .map(|reader| terminal_reader(reader, self.slave_terminal()))
    }

    /// Takes the slave-side stdout/stderr `ByteWriter` wrapped as a TTY handle (`ByteWriter` +
    /// `Terminal`) for binding at `/svc/cli.stdout` and `/svc/cli.stderr`.
    pub fn take_slave_stdout_handle(&self) -> Option<Object> {
        self.take_slave_stdout()
            .map(|writer| terminal_writer(writer, self.slave_terminal()))
    }

    /// Returns the slave-side controlling `Terminal` capability for binding at `/svc/terminal`.
    pub fn slave_terminal(&self) -> Arc<dyn Terminal> {
        self.terminal.clone()
    }

    pub fn set_size(&self, cols: u16, rows: u16) {
        self.terminal.set_size(cols.max(1), rows.max(1));
    }

    pub fn is_raw_mode(&self) -> bool {
        self.terminal.is_raw_mode()
    }

    pub fn interrupt(&self) {
        self.terminal.send_interrupt();
    }
}

enum PtyInputChunk {
    Data(Vec<u8>),
    /// One-shot POSIX canonical EOF (`Ctrl-D` on an empty line): delivers a single 0-byte read
    /// to the active slave reader without permanently closing the PTY for subsequent processes.
    Eof,
}

struct PtySlaveInput {
    state: tokio::sync::Mutex<SlaveInputState>,
}

struct SlaveInputState {
    rx: mpsc::Receiver<PtyInputChunk>,
    leftover: Vec<u8>,
}

#[async_trait]
impl ByteReader for PtySlaveInput {
    async fn read_chunk(&self, max_bytes: usize) -> io::Result<Vec<u8>> {
        if max_bytes == 0 {
            return Ok(Vec::new());
        }
        let mut state = self.state.lock().await;
        if !state.leftover.is_empty() {
            return Ok(take_up_to(&mut state.leftover, max_bytes));
        }
        loop {
            match state.rx.recv().await {
                None | Some(PtyInputChunk::Eof) => return Ok(Vec::new()),
                Some(PtyInputChunk::Data(mut chunk)) => {
                    if chunk.is_empty() {
                        continue;
                    }
                    if chunk.len() <= max_bytes {
                        return Ok(chunk);
                    }
                    state.leftover = chunk.split_off(max_bytes);
                    return Ok(chunk);
                }
            }
        }
    }
}

fn take_up_to(buf: &mut Vec<u8>, max_bytes: usize) -> Vec<u8> {
    if buf.len() <= max_bytes {
        std::mem::take(buf)
    } else {
        let rest = buf.split_off(max_bytes);
        std::mem::replace(buf, rest)
    }
}

struct PtyMasterInput {
    terminal: Arc<VirtualTerminal>,
    slave_in_tx: mpsc::Sender<PtyInputChunk>,
    echo_tx: mpsc::WeakSender<Vec<u8>>,
    column: Arc<Mutex<ColumnTracker>>,
    cooked: Mutex<CookedLine>,
}

#[async_trait]
impl ByteWriter for PtyMasterInput {
    async fn write_chunk(&self, bytes: Vec<u8>) -> io::Result<()> {
        if bytes.is_empty() {
            return Ok(());
        }
        if self.terminal.is_raw_mode() {
            self.cooked
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .clear();
            return self
                .slave_in_tx
                .send(PtyInputChunk::Data(bytes))
                .await
                .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "pty slave stdin closed"));
        }

        let term_cols = usize::from(self.terminal.size().0);
        let output = {
            let mut cooked = self.cooked.lock().unwrap_or_else(|p| p.into_inner());
            let mut column = self.column.lock().unwrap_or_else(|p| p.into_inner());
            cooked.feed(&bytes, &mut column, term_cols)
        };

        if !output.echo.is_empty()
            && let Some(tx) = self.echo_tx.upgrade()
        {
            let _ = tx.send(output.echo).await;
        }
        if output.interrupted {
            self.terminal.send_interrupt();
        }
        for chunk in output.chunks {
            self.slave_in_tx
                .send(chunk)
                .await
                .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "pty slave stdin closed"))?;
        }
        Ok(())
    }
}

struct PtySlaveOutput {
    terminal: Arc<VirtualTerminal>,
    out_tx: mpsc::Sender<Vec<u8>>,
    column: Arc<Mutex<ColumnTracker>>,
    prev_was_cr: Mutex<bool>,
}

#[async_trait]
impl ByteWriter for PtySlaveOutput {
    async fn write_chunk(&self, bytes: Vec<u8>) -> io::Result<()> {
        if bytes.is_empty() {
            return Ok(());
        }
        let translated = {
            let mut prev = self.prev_was_cr.lock().unwrap_or_else(|p| p.into_inner());
            translate_onlcr(&bytes, &mut prev)
        };
        let term_cols = usize::from(self.terminal.size().0);
        self.column
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .advance(&translated, term_cols);
        self.out_tx
            .send(translated)
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "pty master output closed"))
    }
}

struct PtyMasterOutput {
    rx: tokio::sync::Mutex<mpsc::Receiver<Vec<u8>>>,
    residual: Mutex<VecDeque<u8>>,
}

#[async_trait]
impl ByteReader for PtyMasterOutput {
    async fn read_chunk(&self, max_bytes: usize) -> io::Result<Vec<u8>> {
        if max_bytes == 0 {
            return Ok(Vec::new());
        }
        {
            let mut res = self.residual.lock().unwrap_or_else(|p| p.into_inner());
            if !res.is_empty() {
                let n = res.len().min(max_bytes);
                return Ok(res.drain(..n).collect());
            }
        }

        let mut rx = self.rx.lock().await;
        let Some(mut chunk) = rx.recv().await else {
            return Ok(Vec::new());
        };
        if chunk.len() <= max_bytes {
            return Ok(chunk);
        }
        let rest = chunk.split_off(max_bytes);
        self.residual
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .extend(rest);
        Ok(chunk)
    }
}

#[derive(Clone, Copy)]
struct CookedChar {
    byte_len: usize,
    width: usize,
}

struct CookedOutput {
    chunks: Vec<PtyInputChunk>,
    echo: Vec<u8>,
    interrupted: bool,
}

#[derive(Default)]
struct CookedLine {
    buf: Vec<u8>,
    chars: Vec<CookedChar>,
    utf8: Utf8Decoder,
    prev_was_cr: bool,
}

impl CookedLine {
    fn clear(&mut self) {
        self.buf.clear();
        self.chars.clear();
        self.utf8.reset();
        self.prev_was_cr = false;
    }

    fn feed(&mut self, input: &[u8], col: &mut ColumnTracker, term_cols: usize) -> CookedOutput {
        let mut chunks = Vec::new();
        let mut echo = Vec::new();
        let mut interrupted = false;

        for &byte in input {
            if byte == b'\n' && self.prev_was_cr {
                self.prev_was_cr = false;
                continue;
            }
            self.prev_was_cr = byte == b'\r';

            if byte >= 0x80 {
                if let Some((bytes, ch)) = self.utf8.push(byte) {
                    let width = UnicodeWidthChar::width(ch).unwrap_or(0);
                    self.buf.extend_from_slice(&bytes);
                    self.chars.push(CookedChar {
                        byte_len: bytes.len(),
                        width,
                    });
                    echo.extend_from_slice(&bytes);
                    col.advance_cols(width, term_cols);
                }
                continue;
            }
            self.utf8.reset();

            match byte {
                CTRL_C => {
                    self.buf.clear();
                    self.chars.clear();
                    echo.extend_from_slice(b"^C\r\n");
                    col.move_to_col_zero();
                    interrupted = true;
                }
                CTRL_D => {
                    if self.buf.is_empty() {
                        chunks.push(PtyInputChunk::Eof);
                    } else {
                        chunks.push(PtyInputChunk::Data(std::mem::take(&mut self.buf)));
                        self.chars.clear();
                    }
                }
                CTRL_U => {
                    let width: usize = self.chars.drain(..).map(|c| c.width).sum();
                    self.buf.clear();
                    erase_columns(&mut echo, width);
                    col.retreat_cols(width);
                }
                CTRL_W => {
                    let width = self.pop_word();
                    erase_columns(&mut echo, width);
                    col.retreat_cols(width);
                }
                b'\r' | b'\n' => {
                    self.buf.push(b'\n');
                    chunks.push(PtyInputChunk::Data(std::mem::take(&mut self.buf)));
                    self.chars.clear();
                    echo.extend_from_slice(b"\r\n");
                    col.move_to_col_zero();
                }
                BACKSPACE | DEL => {
                    if let Some(ch) = self.pop_char() {
                        erase_columns(&mut echo, ch.width);
                        col.retreat_cols(ch.width);
                    }
                }
                b'\t' => {
                    let width = tab_advance(col.column(), term_cols);
                    self.buf.push(b'\t');
                    self.chars.push(CookedChar { byte_len: 1, width });
                    echo.push(b'\t');
                    col.advance_cols(width, term_cols);
                }
                0x20..=0x7e => {
                    self.buf.push(byte);
                    self.chars.push(CookedChar {
                        byte_len: 1,
                        width: 1,
                    });
                    echo.push(byte);
                    col.advance_cols(1, term_cols);
                }
                ctl => {
                    self.buf.push(ctl);
                    self.chars.push(CookedChar {
                        byte_len: 1,
                        width: 2,
                    });
                    echo.push(b'^');
                    echo.push(ctl + 0x40);
                    col.advance_cols(2, term_cols);
                }
            }
        }
        CookedOutput {
            chunks,
            echo,
            interrupted,
        }
    }

    fn pop_char(&mut self) -> Option<CookedChar> {
        let ch = self.chars.pop()?;
        let new_len = self.buf.len().saturating_sub(ch.byte_len);
        self.buf.truncate(new_len);
        Some(ch)
    }

    fn pop_word(&mut self) -> usize {
        let mut width = 0;
        while self.last_byte_is_space() {
            width += self.pop_char().map_or(0, |c| c.width);
        }
        while !self.chars.is_empty() && !self.last_byte_is_space() {
            width += self.pop_char().map_or(0, |c| c.width);
        }
        width
    }

    fn last_byte_is_space(&self) -> bool {
        matches!(self.buf.last(), Some(b' ' | b'\t'))
    }
}

fn erase_columns(echo: &mut Vec<u8>, cols: usize) {
    for _ in 0..cols {
        echo.extend_from_slice(b"\x08 \x08");
    }
}

fn tab_advance(col: usize, term_cols: usize) -> usize {
    let next_stop = ((col / TAB_STOP) + 1) * TAB_STOP;
    let max_col = term_cols.saturating_sub(1);
    next_stop.min(max_col).saturating_sub(col)
}

#[derive(Default)]
struct ColumnTracker {
    col: usize,
    ansi: AnsiState,
    utf8: Utf8Decoder,
}

#[derive(Default, Clone, Copy)]
enum AnsiState {
    #[default]
    Normal,
    Esc,
    Csi,
    Osc,
    OscEsc,
}

impl ColumnTracker {
    fn column(&self) -> usize {
        self.col
    }

    fn move_to_col_zero(&mut self) {
        self.col = 0;
        self.utf8.reset();
    }

    fn advance_cols(&mut self, width: usize, term_cols: usize) {
        if term_cols > 0 && self.col + width > term_cols {
            self.col = width % term_cols;
        } else {
            self.col += width;
        }
    }

    fn retreat_cols(&mut self, width: usize) {
        self.col = self.col.saturating_sub(width);
    }

    fn advance(&mut self, bytes: &[u8], term_cols: usize) {
        for &byte in bytes {
            match self.ansi {
                AnsiState::Normal => match byte {
                    0x1b => {
                        self.utf8.reset();
                        self.ansi = AnsiState::Esc;
                    }
                    b'\r' | b'\n' => self.move_to_col_zero(),
                    BACKSPACE => {
                        self.utf8.reset();
                        self.retreat_cols(1);
                    }
                    b'\t' => {
                        self.utf8.reset();
                        let width = tab_advance(self.col, term_cols);
                        self.col += width;
                    }
                    0x20..=0x7e => {
                        self.utf8.reset();
                        self.advance_cols(1, term_cols);
                    }
                    0x80..=0xff => {
                        if let Some((_, ch)) = self.utf8.push(byte) {
                            let width = UnicodeWidthChar::width(ch).unwrap_or(0);
                            self.advance_cols(width, term_cols);
                        }
                    }
                    _ => self.utf8.reset(),
                },
                AnsiState::Esc => {
                    self.ansi = match byte {
                        b'[' => AnsiState::Csi,
                        b']' | b'P' | b'X' | b'^' | b'_' => AnsiState::Osc,
                        0x20..=0x2f => AnsiState::Esc,
                        _ => AnsiState::Normal,
                    };
                }
                AnsiState::Csi => {
                    if (0x40..=0x7e).contains(&byte) {
                        self.ansi = AnsiState::Normal;
                    }
                }
                AnsiState::Osc => match byte {
                    0x07 => self.ansi = AnsiState::Normal,
                    0x1b => self.ansi = AnsiState::OscEsc,
                    _ => {}
                },
                AnsiState::OscEsc => {
                    self.ansi = AnsiState::Normal;
                }
            }
        }
    }
}

#[derive(Default)]
struct Utf8Decoder {
    buf: [u8; 4],
    len: usize,
    expected: usize,
}

impl Utf8Decoder {
    fn reset(&mut self) {
        self.len = 0;
        self.expected = 0;
    }

    fn push(&mut self, byte: u8) -> Option<(Vec<u8>, char)> {
        if self.len == 0 {
            self.expected = match byte {
                0xc2..=0xdf => 2,
                0xe0..=0xef => 3,
                0xf0..=0xf4 => 4,
                _ => return None,
            };
            self.buf[0] = byte;
            self.len = 1;
            return None;
        }
        if (byte & 0b1100_0000) != 0b1000_0000 {
            self.reset();
            return self.push(byte);
        }
        self.buf[self.len] = byte;
        self.len += 1;
        if self.len < self.expected {
            return None;
        }
        let slice = &self.buf[..self.len];
        let res = std::str::from_utf8(slice)
            .ok()
            .and_then(|s| s.chars().next())
            .map(|ch| (slice.to_vec(), ch));
        self.reset();
        res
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

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn pty_cooked_mode_echoes_edits_translates_cr_and_signals_eof_on_slave_drop() {
        let pty = PtySession::new(80, 24);
        let master_in = pty.take_master_input().unwrap();
        let master_out = pty.take_master_output().unwrap();
        let slave_in = pty.take_slave_stdin().unwrap();
        let slave_out = pty.take_slave_stdout().unwrap();
        assert!(pty.take_master_input().is_none());
        assert!(pty.take_slave_stdout().is_none());

        // Type "ab\x7fc\r" in cooked mode -> echoes "ab\x08 \x08c\r\n" and sends "ac\n" to slave.
        master_in.write_chunk(b"ab\x7fc\r".to_vec()).await.unwrap();
        let echoed = master_out.read_chunk(64).await.unwrap();
        assert_eq!(echoed, b"ab\x08 \x08c\r\n");
        let received = slave_in.read_chunk(64).await.unwrap();
        assert_eq!(received, b"ac\n");

        // Slave stdout applies ONLCR.
        slave_out.write_chunk(b"hi\n".to_vec()).await.unwrap();
        let out = master_out.read_chunk(64).await.unwrap();
        assert_eq!(out, b"hi\r\n");

        // Ctrl-C in cooked mode interrupts slave and echoes ^C\r\n.
        let ctrl = pty.slave_terminal();
        let waiter = tokio::spawn(async move { ctrl.wait_interrupt().await });
        tokio::task::yield_now().await;
        master_in
            .write_chunk(b"discard\x03".to_vec())
            .await
            .unwrap();
        waiter.await.unwrap();
        let echo_cc = master_out.read_chunk(64).await.unwrap();
        assert_eq!(echo_cc, b"discard^C\r\n");

        // Dropping slave_out triggers clean EOF on master_out even while pty and master_in stay alive.
        drop(slave_out);
        let eof = master_out.read_chunk(64).await.unwrap();
        assert!(eof.is_empty());
    }

    #[tokio::test]
    async fn pty_cooked_ctrl_d_flushes_or_sends_one_shot_eof() {
        let pty = PtySession::new(80, 24);
        let master_in = pty.take_master_input().unwrap();
        let slave_in = pty.take_slave_stdin().unwrap();

        // Ctrl-D on empty line delivers a single 0-byte EOF read without closing the PTY.
        master_in.write_chunk(b"\x04".to_vec()).await.unwrap();
        let eof = slave_in.read_chunk(64).await.unwrap();
        assert!(eof.is_empty());

        // Subsequent input still arrives cleanly (e.g. parent shell resumes after child exits).
        master_in
            .write_chunk(b"abc\x04\x04".to_vec())
            .await
            .unwrap();
        assert_eq!(slave_in.read_chunk(64).await.unwrap(), b"abc");
        assert!(slave_in.read_chunk(64).await.unwrap().is_empty());

        master_in.write_chunk(b"next\r".to_vec()).await.unwrap();
        assert_eq!(slave_in.read_chunk(64).await.unwrap(), b"next\n");
    }

    #[tokio::test]
    async fn pty_cooked_backspace_erases_full_tab_and_wide_char_widths() {
        let pty = PtySession::new(80, 24);
        let master_in = pty.take_master_input().unwrap();
        let master_out = pty.take_master_output().unwrap();
        let slave_in = pty.take_slave_stdin().unwrap();
        let slave_out = pty.take_slave_stdout().unwrap();

        // Prompt "> " advances column to 2 (with ANSI color ignored).
        slave_out
            .write_chunk(b"\x1b[32m> \x1b[0m".to_vec())
            .await
            .unwrap();
        let _ = master_out.read_chunk(64).await.unwrap();

        // Tab from col 2 jumps 6 columns to col 8; Backspace erases all 6 columns.
        master_in.write_chunk(b"\t\x7f".to_vec()).await.unwrap();
        let echoed = master_out.read_chunk(64).await.unwrap();
        let mut expected = vec![b'\t'];
        for _ in 0..6 {
            expected.extend_from_slice(b"\x08 \x08");
        }
        assert_eq!(echoed, expected);

        // Wide CJK char ("你", width 2) + Tab (col 4 -> 8, width 4), then two Backspaces.
        master_in
            .write_chunk("你\t\x7f\x7fx\r".as_bytes().to_vec())
            .await
            .unwrap();
        let echoed = master_out.read_chunk(128).await.unwrap();
        let mut expected = "你\t".as_bytes().to_vec();
        for _ in 0..(4 + 2) {
            expected.extend_from_slice(b"\x08 \x08");
        }
        expected.extend_from_slice(b"x\r\n");
        assert_eq!(echoed, expected);
        assert_eq!(slave_in.read_chunk(64).await.unwrap(), b"x\n");
    }

    #[tokio::test]
    async fn pty_raw_mode_passes_bytes_verbatim_without_echo() {
        let pty = PtySession::new(80, 24);
        let master_in = pty.take_master_input().unwrap();
        let slave_in = pty.take_slave_stdin().unwrap();
        let ctrl = pty.slave_terminal();
        ctrl.set_raw_mode(true).unwrap();

        master_in
            .write_chunk(b"\x03hello\r".to_vec())
            .await
            .unwrap();
        let received = slave_in.read_chunk(64).await.unwrap();
        assert_eq!(received, b"\x03hello\r");
    }

    #[tokio::test]
    async fn pty_slave_handles_carry_terminal_interface_and_direct_tty_io() {
        let pty = PtySession::new(80, 24);
        let master_in = pty.take_master_input().unwrap();
        let master_out = pty.take_master_output().unwrap();
        let stdin_obj = pty.take_slave_stdin_handle().unwrap();
        let stdout_obj = pty.take_slave_stdout_handle().unwrap();

        assert!(stdin_obj.get::<dyn ByteReader>().is_some());
        assert!(stdin_obj.get::<dyn Terminal>().is_some());
        assert!(stdout_obj.get::<dyn ByteWriter>().is_some());
        assert!(stdout_obj.get::<dyn Terminal>().is_some());

        // Direct `/dev/tty` open_input / open_output work through the controlling terminal.
        let term = pty.slave_terminal();
        let mut size_rx = term.watch_size();
        pty.set_size(132, 43);
        size_rx.changed().await.unwrap();
        assert_eq!(*size_rx.borrow_and_update(), (132, 43));

        term.set_raw_mode(true).unwrap();
        let direct_in = term.open_input().unwrap();
        let direct_out = term.open_output().unwrap();
        master_in.write_chunk(b"q".to_vec()).await.unwrap();
        assert_eq!(direct_in.read_chunk(8).await.unwrap(), b"q");
        direct_out.write_chunk(b"prompt:".to_vec()).await.unwrap();
        assert_eq!(master_out.read_chunk(16).await.unwrap(), b"prompt:");

        // Dropping stdout handles + direct_out still yields clean EOF on master_out.
        drop(direct_out);
        drop(stdout_obj);
        assert!(master_out.read_chunk(16).await.unwrap().is_empty());
        assert!(term.open_output().is_none());
    }
}
