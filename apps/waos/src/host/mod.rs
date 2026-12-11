//! Waft-Shell <-> WaOS host capability adapters.
//!
//! Bridges Waft's platform APIs (`Compositor`, `HardwareBufferAllocator`, `Clipboard`,
//! `FileDialogs`, `Screens`, `WidgetsBinding`, `SchedulerBinding`) into WaOS capability traits.

mod clipboard;
mod commands;
mod convert;
mod display;
mod file_picker;
mod fonts;
mod surface;
mod system;
mod view;

pub use convert::{from_gesture_pointer, from_waft_key};
pub use display::{GuestViewHandle, GuestViews, WaftDisplayHub, WaftHost, start_host};
pub use fonts::HostFontStore;
