//! Waft platform embedder over WaOS4 `wasdk`.
//!
//! Lets native Waft applications (`waft`, `waft-cupertino`, `waft-widgets`) run directly as
//! sandboxed WaOS4 WebAssembly components (`wasm32-wasip3`) with GPU rendering (`valo` over
//! `wasdk-wgpu`), native windows, system fonts, IME text input, clipboard, file picker, and
//! external opener support.
//!
//! ```ignore
//! #[wasdk::main]
//! async fn main() {
//!     wasdk_adapter_waft::run(|app| {
//!         waft::run_app(app, MyApp);
//!     })
//!     .await;
//! }
//! ```

mod clipboard;
mod dispatcher;
mod event_loop;
mod file_dialogs;
mod fonts;
mod keys;
mod opener;
mod platform;
mod pointer;
mod renderer;
mod screens;
mod system;
mod text_input;
mod typing;
mod views;
mod windows;

use std::rc::Rc;

use futures::channel::mpsc;
use waft_embedder::PlatformRef;
use waft_foundation::App;
use waft_shell::Shell;

use crate::event_loop::{EventLoop, GlobalStreams};
use crate::platform::WasdkPlatform;
use crate::renderer::Renderer;

/// Runs a Waft application until all windows close or the app quits, then flushes the clipboard.
pub async fn run(setup: impl FnOnce(&mut App)) {
    let (tx, rx) = mpsc::unbounded();
    let renderer = Rc::new(Renderer::new().await);
    let platform = WasdkPlatform::new(renderer, tx.clone());

    // Subscribe to global host streams BEFORE snapshotting `raw_views()` and running `setup`,
    // which calls `request_view()`. On synchronous embedded hosts (e.g. iOS / Deck tabs), the
    // host emits `ViewChange::Added` immediately upon `request_view()`; subscribing first ensures
    // no startup view or failure event can ever be missed.
    let streams = GlobalStreams::open();

    // Register any views the host pre-created before `Shell::new` inspects `Platform::views()`.
    let initial_views: Vec<_> = wasdk::views::raw_views()
        .into_iter()
        .map(|raw| platform.add_view(wasdk::views::View::new(raw)))
        .collect();

    let client = Shell::new(Rc::clone(&platform) as PlatformRef, setup);
    let mut event_loop = EventLoop::new(Rc::clone(&platform), client, tx, rx);
    event_loop.spawn_global_watchers(streams);
    for view in &initial_views {
        event_loop.spawn_view_watcher(view);
    }

    event_loop.run().await;
    platform.flush_clipboard().await;
}
