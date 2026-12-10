//! GPUI `Platform` adapter over WaOS4 `wasdk` (`wasdk:views`, `wasdk:fonts`, and `wasdk-wgpu`).

mod dispatcher;
mod display;
mod event_loop;
mod input;
mod keys;
mod platform;
mod slot;
mod text_system;
mod window;

use std::rc::Rc;

use futures::channel::mpsc;
use gpui::{App, Application};
use gpui_wgpu::WgpuContext;

pub use gpui;

use crate::event_loop::EventLoop;
use crate::platform::WasdkPlatform;

/// Runs a GPUI app as a WaOS component until it quits.
pub async fn run(on_launch: impl FnOnce(&mut App) + 'static) {
    run_with(|application| application, on_launch).await;
}

/// Runs a GPUI app as a WaOS component, configuring `Application` first (assets, quit mode, etc.).
pub async fn run_with(
    configure: impl FnOnce(Application) -> Application,
    on_launch: impl FnOnce(&mut App) + 'static,
) {
    let context = match WgpuContext::new_wasi(wasdk_wgpu::instance()).await {
        Ok(context) => context,
        Err(error) => {
            log::error!("no GPU for the program: {error:#}");
            return;
        }
    };

    // Subscribe to view, screen, and system changes before `on_launch` so requests made inside
    // `on_launch` are guaranteed to deliver their `ViewChange::Added` on this stream.
    let view_changes = wasdk::views::watch_views();
    let screen_changes = wasdk::screens::watch_screens();
    let system_changes = wasdk::system::watch_system();
    let (notices_tx, notices_rx) = mpsc::unbounded();
    let platform = Rc::new(WasdkPlatform::new(context, notices_tx));
    let application = Application::with_platform(Rc::clone(&platform) as Rc<dyn gpui::Platform>);
    let _app = configure(application).run_embedded(on_launch);
    EventLoop::new(
        platform,
        notices_rx,
        view_changes,
        screen_changes,
        system_changes,
    )
    .run()
    .await;
}
