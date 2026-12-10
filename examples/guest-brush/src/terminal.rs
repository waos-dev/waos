//! `brush_interactive::vt::Terminal` adapter backed by `waos:terminal/control` + `std::io::stdin`.

use std::io::{self, Read};

use brush_interactive::vt::Terminal;

use crate::waos::terminal::control;

pub struct WaOsTerminal;

impl Terminal for WaOsTerminal {
    fn enable_raw_mode(&mut self) -> io::Result<()> {
        control::set_raw_mode(true).map_err(io::Error::other)
    }

    fn disable_raw_mode(&mut self) -> io::Result<()> {
        control::set_raw_mode(false).map_err(io::Error::other)
    }

    fn columns(&self) -> Option<usize> {
        control::get_size().map(|(cols, _)| cols as usize)
    }

    fn is_terminal(&self) -> bool {
        control::get_size().is_some()
    }

    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        io::stdin().read(buffer)
    }
}
