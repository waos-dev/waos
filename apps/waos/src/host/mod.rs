//! Waft-Shell <-> WaOS host capability adapters.
//!
//! Each capability (`WaftClipboard`, `WaftFilePicker`, `WaftSystem`, `WaftDisplayHub`) is
//! self-contained with zero cross-capability coupling and zero Waft `Entity` dependencies.

mod adapter_chooser;
mod clipboard;
mod convert;
mod display;
mod file_picker;
mod fonts;
mod input;
mod main_thread;
mod opener;
mod picked_handles;
mod prompter;
mod registry;
mod surface;
mod system;
mod text_input;
mod view;

use std::sync::Arc;

use tokio::sync::mpsc;
use waft::App;
use waos_cap_clocks::HostClock;

pub use adapter_chooser::CompositorAdapterChooser;
pub use clipboard::WaftClipboard;
pub use convert::{EventClock, from_gesture_pointer, from_waft_key};
pub(crate) use convert::{
    decode_icon_image, from_waft_metrics, from_waft_rect, snapshot_screens, to_waft_rect,
    to_waft_size, to_waft_window_config,
};
pub use display::{GuestViewCmd, ScreensState, WaftDisplayHub, WindowCmd};
pub use file_picker::WaftFilePicker;
pub use fonts::HostFontStore;
pub(crate) use input::is_modifier_logical;
pub use input::{InputClocks, InputRouter, PointerIdAllocator};
pub use main_thread::MainThread;
pub use opener::WaftOpener;
pub use prompter::{PermissionPromptModel, PromptOverlay, WaftPrompter};
pub use registry::{
    EmulationPatch, FallbackFrameTicker, FrameScheduler, ViewEmulation, ViewRecord, ViewRecordSpec,
    ViewRegistry, ViewSnapshot,
};
pub use surface::{CompositionSurfaceTarget, FrameAllocators};
pub use system::WaftSystem;
pub use text_input::{TextInputCmd, WaftTextInput};
pub(crate) use text_input::{
    from_waft_action, from_waft_editing_value, logical_rect, to_waft_configuration,
    to_waft_editing_value,
};
pub use view::{WaftView, WaftWindow, WindowCaches};

/// Assembled host capabilities backed by a running `waft::Shell`'s `App`.
pub struct WaftHost {
    pub main: MainThread,
    pub clock: Arc<HostClock>,
    pub display_hub: Arc<WaftDisplayHub>,
    pub system: Arc<WaftSystem>,
    pub clipboard: Arc<WaftClipboard>,
    pub file_picker: Arc<WaftFilePicker>,
    pub opener: Arc<WaftOpener>,
    pub prompter: Arc<WaftPrompter>,
}

/// Starts all independent host capability adapters on `app`, returning `(WaftHost, view_tx, view_rx)`
/// so `state::guest_views::GuestViews::start` can attach the reactive guest view entity.
pub fn start_host_capabilities(
    app: &mut App,
) -> (
    WaftHost,
    mpsc::UnboundedSender<GuestViewCmd>,
    mpsc::UnboundedReceiver<GuestViewCmd>,
) {
    let main = MainThread::start(app);
    let clock = Arc::new(HostClock::new());
    let (view_tx, view_rx) = mpsc::unbounded_channel();
    let screens = Arc::new(ScreensState::new(snapshot_screens(&app.platform())));
    let registry = Arc::new(ViewRegistry::new());
    let display_hub = Arc::new(WaftDisplayHub::new(
        main.clone(),
        view_tx.clone(),
        screens,
        registry,
    ));
    let system = WaftSystem::start(app);
    let clipboard = WaftClipboard::start(app);
    let file_picker = Arc::new(WaftFilePicker::new(main.clone()));
    let opener = Arc::new(WaftOpener::new(main.clone()));
    let prompter = WaftPrompter::new(main.clone());

    let host = WaftHost {
        main,
        clock,
        display_hub,
        system,
        clipboard,
        file_picker,
        opener,
        prompter,
    };
    (host, view_tx, view_rx)
}
