//! The WaOS GUI application library:
//!
//! - `os`: Single `#[cfg]` dispatch point for OS-specific GPU/platform interop (sole `unsafe` layer).
//! - `host`: Platform-agnostic Waft <-> WaOS capability adapters (`MainThread`, display hub,
//!   `CompositionSurfaceTarget`, clipboard, file picker, fonts, system info).
//! - `logic`: Pure-Rust shell rules and view-model projections (unit-tested without Waft UI).
//! - `state`: Reactive Waft `Entity` stores (`LauncherState`, `GuestViews`).
//! - `ui`: Pure Waft widgets (`LauncherPage`, `ProgramCanvas`) tested headlessly with `WidgetTester`.
//! - `desktop_entry`: Desktop entry point (future `ios_entry` / `android_entry` plug in beside it).
#![feature(arbitrary_self_types)]

pub mod desktop_entry;
pub mod host;
pub mod logic;
pub mod os;
pub mod state;
pub mod ui;

pub use desktop_entry::main;
