//! `brush_interactive::vt::Terminal` adapter backed by `waos:terminal/tty` + `std::io::stdin`.

use std::io::{self, IsTerminal, Read};

use brush_interactive::vt::Terminal;

use crate::waos::terminal::tty;

pub struct WaOsTerminal;

impl Terminal for WaOsTerminal {
    fn enable_raw_mode(&mut self) -> io::Result<()> {
        tty::set_raw_mode(true).map_err(io::Error::other)
    }

    fn disable_raw_mode(&mut self) -> io::Result<()> {
        tty::set_raw_mode(false).map_err(io::Error::other)
    }

    fn columns(&self) -> Option<usize> {
        tty::get_size().map(|size| size.cols as usize)
    }

    fn is_terminal(&self) -> bool {
        io::stdin().is_terminal()
    }

    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        io::stdin().read(buffer)
    }
}
