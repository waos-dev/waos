//! Desktop entry point for `waos-app`:
//!
//! Runs directly on `waft::Shell` with no custom `EmbedderClient` wrapper:
//! - Multi-app Launcher box (default, no arguments): `cargo run -p waos-app`
//! - Direct single-app launch (same shell, launcher hidden): `cargo run -p waos-app -- <app.wasm>`

use std::sync::Arc;

use waft::Shell;
use waft_embedder_default::DefaultEmbedder;
use waos_boot::{AppCatalog, AppLaunch, AppManager, AppStorage, JsonCatalogStore, System};
use waos_cap_audio::LocalAudio;
use waos_cap_clocks::HostClock;
use waos_cap_gpu::Gpu;
use waos_cap_random::HostRandom;
use waos_kernel::ExitStatus;

use crate::host::{HostFontStore, WaftDisplayHub, WaftHost, start_host_capabilities};
use crate::logic::launch::{LaunchMode, default_state_root};
use crate::state::guest_views::GuestViews;
use crate::state::launcher::LauncherState;
use crate::ui;

pub fn main() {
    let mode = LaunchMode::from_args(std::env::args().skip(1));
    let gpu = Arc::new(Gpu::host());
    let gpu_instance = gpu.instance().clone();

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("failed to build tokio runtime");
    let rt_handle = runtime.handle().clone();

    DefaultEmbedder::default().run(move |platform| {
        Shell::new(platform, move |app| {
            let (host, view_tx, view_rx) = start_host_capabilities(app);
            let display_hub = host.display_hub.clone();
            let guest_views = GuestViews::start(
                app,
                gpu_instance,
                host.main.clone(),
                display_hub.clone(),
                view_tx,
                view_rx,
            );
            let system = match build_system(rt_handle.clone(), host, gpu) {
                Ok(sys) => Arc::new(sys),
                Err(err) => {
                    eprintln!("failed to boot WaOS system: {err}");
                    display_hub.quit(1);
                    return;
                }
            };

            match mode {
                LaunchMode::Direct { target, app_id } => {
                    ui::mount_shell(app, None, guest_views);
                    rt_handle.spawn(run_direct_guest(app_id, target, system, display_hub));
                }
                LaunchMode::Launcher => {
                    let store = Arc::new(JsonCatalogStore::new(
                        default_state_root().join("apps.json"),
                    ));
                    let catalog = AppCatalog::with_store(store).unwrap_or_else(|err| {
                        eprintln!(
                            "failed to load app catalog ({err}); starting with empty catalog"
                        );
                        AppCatalog::in_memory()
                    });
                    let manager =
                        Arc::new(AppManager::new(system, catalog).with_windows(display_hub));
                    let launcher_state =
                        app.new_entity(|cx| LauncherState::new(manager, rt_handle.clone(), cx));
                    ui::mount_shell(app, Some(launcher_state), guest_views);
                }
            }
        })
    });
}

fn build_system(
    runtime: tokio::runtime::Handle,
    host: WaftHost,
    gpu: Arc<Gpu>,
) -> Result<System, String> {
    let clock = Arc::new(HostClock::new());
    let fonts = Arc::new(HostFontStore::platform());
    let audio = Arc::new(LocalAudio::without_microphone());
    System::builder(runtime)
        .with_app_storage(AppStorage::HostRoot(default_state_root()))
        .with_clocks(clock.clone(), clock)
        .with_random(Arc::new(HostRandom))
        .with_display_factory(host.display_hub)
        .with_fonts(fonts)
        .with_gpu(gpu)
        .with_system(host.system)
        .with_clipboard(host.clipboard)
        .with_file_picker(host.file_picker)
        .with_audio(audio)
        .build()
}

async fn run_direct_guest(
    app_id: String,
    target: String,
    system: Arc<System>,
    display_hub: Arc<WaftDisplayHub>,
) {
    let code = match system
        .launch_app(&app_id, &target, AppLaunch::desktop())
        .await
    {
        Ok(session) => match session.wait().await {
            ExitStatus::Exited(c) => c as i32,
            ExitStatus::Killed => 1,
            ExitStatus::Crashed(msg) => {
                eprintln!("guest crashed: {msg}");
                1
            }
        },
        Err(err) => {
            eprintln!("failed to launch guest: {err}");
            1
        }
    };

    display_hub.quit(code);
}
