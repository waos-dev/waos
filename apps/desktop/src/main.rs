//! Desktop GUI host for WaOS:
//!
//! - Multi-app Launcher box (default, no arguments):
//!   `cargo run -p waos-desktop`
//! - Direct single-app launch (for quick dev/testing):
//!   `cargo run -p waos-desktop -- <path-to-component.wasm>`
#![feature(arbitrary_self_types)]

mod clipboard;
mod commands;
mod convert;
mod display;
mod file_picker;
mod fonts;
mod launcher;
mod surface;
mod system;
mod view;

use std::path::PathBuf;
use std::sync::Arc;

use waft_embedder_default::DefaultEmbedder;
use waos_boot::{AppCatalog, AppLaunch, AppManager, AppStorage, JsonCatalogStore, System};
use waos_cap_audio::LocalAudio;
use waos_cap_clocks::HostClock;
use waos_cap_gpu::Gpu;
use waos_cap_random::HostRandom;
use waos_kernel::ExitStatus;

use crate::display::{DesktopClient, DesktopHost};
use crate::fonts::HostFontStore;

fn main() {
    let direct_target = std::env::args().nth(1);
    let gpu = Arc::new(Gpu::host());
    let gpu_instance = gpu.instance().clone();

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("failed to build tokio runtime");
    let rt_handle = runtime.handle().clone();

    DefaultEmbedder::default().run(move |platform| {
        let (mut client, host) = DesktopClient::new(platform.clone(), gpu_instance);
        let display_hub = host.display_hub.clone();
        let system = match build_system(rt_handle.clone(), host, gpu) {
            Ok(sys) => Arc::new(sys),
            Err(err) => {
                eprintln!("failed to boot WaOS system: {err}");
                display_hub.quit(1);
                return client;
            }
        };

        if let Some(target) = direct_target {
            rt_handle.spawn(run_direct_guest(target, system, display_hub));
        } else {
            let store = Arc::new(JsonCatalogStore::new(state_root().join("apps.json")));
            let catalog = AppCatalog::with_store(store).unwrap_or_else(|err| {
                eprintln!("failed to load app catalog ({err}); starting with empty catalog");
                AppCatalog::in_memory()
            });
            let manager = Arc::new(AppManager::new(system, catalog).with_windows(display_hub));
            client.attach_shell(launcher::create_shell(platform, manager, rt_handle.clone()));
        }

        client
    });
}

fn state_root() -> PathBuf {
    std::env::var_os("HOME")
        .map(|home| PathBuf::from(home).join(".waos-desktop"))
        .unwrap_or_else(|| std::env::temp_dir().join("waos-desktop"))
}

fn build_system(
    runtime: tokio::runtime::Handle,
    host: DesktopHost,
    gpu: Arc<Gpu>,
) -> Result<System, String> {
    let clock = Arc::new(HostClock::new());
    let fonts = Arc::new(HostFontStore::platform());
    let audio = Arc::new(LocalAudio::without_microphone());
    System::builder(runtime)
        .with_app_storage(AppStorage::HostRoot(state_root()))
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
    target: String,
    system: Arc<System>,
    display_hub: Arc<crate::display::DesktopDisplayHub>,
) {
    let app_id = PathBuf::from(&target)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("guest")
        .to_owned();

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
