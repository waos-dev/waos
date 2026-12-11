//! The WaOS GUI application library:
//!
//! - `host`: Waft-embedder <-> WaOS capability bridges (display, GPU surface, clipboard, file
//!   picker, fonts, system info).
//! - `logic`: Pure-Rust shell rules and view-model projections (unit-tested without Waft UI).
//! - `state`: Reactive Waft `Entity` stores connecting `waos-boot` (`AppManager`) and async tasks.
//! - `ui`: Pure Waft widgets tested headlessly with `WidgetTester`.
//! - `desktop_entry`: Desktop entry point (future `ios_entry` / `android_entry` plug in beside it).
#![feature(arbitrary_self_types)]

pub mod desktop_entry;
pub mod host;
pub mod logic;
pub mod state;
pub mod ui;

pub use desktop_entry::main;
