//! Waft-embedder <-> WaOS host capability adapters.
//!
//! Bridges `waft-embedder` platform APIs (windows, GPU surfaces, clipboard, file dialogs, fonts,
//! system info) into WaOS capability traits (`DisplayFactory`, `WindowManager`, `Clipboard`,
//! `FilePicker`, `FontStore`, `SystemInfo`). Contains zero UI widgets.

mod clipboard;
mod commands;
mod convert;
mod display;
mod file_picker;
mod fonts;
mod surface;
mod system;
mod view;

pub use display::{DesktopClient, DesktopDisplayHub, DesktopHost};
pub use fonts::HostFontStore;
