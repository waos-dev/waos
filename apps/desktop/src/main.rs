//! Desktop GUI host for running WebAssembly components with real native windows and GPU.
//!
//! Usage:
//!   cargo run -p waos-desktop -- <path-to-component.wasm>

mod clipboard;
mod commands;
mod convert;
mod display;
mod file_picker;
mod fonts;
mod surface;
mod system;
mod view;

use std::path::PathBuf;
use std::sync::Arc;

use waft_embedder_default::DefaultEmbedder;
use waos_boot::{AppLaunch, AppStorage, System};
use waos_cap_audio::LocalAudio;
use waos_cap_clocks::HostClock;
use waos_cap_gpu::Gpu;
use waos_cap_random::HostRandom;
use waos_kernel::ExitStatus;

use crate::display::{DesktopClient, DesktopHost};
use crate::fonts::HostFontStore;

fn main() {
    let target = parse_target_arg();
    let gpu = Arc::new(Gpu::host());
    let gpu_instance = gpu.instance().clone();

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("failed to build tokio runtime");
    let rt_handle = runtime.handle().clone();

    DefaultEmbedder::default().run(move |platform| {
        let (client, host) = DesktopClient::new(platform, gpu_instance);
        let task_rt = rt_handle.clone();
        rt_handle.spawn(run_guest(target, task_rt, host, gpu));
        client
    });
}

fn parse_target_arg() -> String {
    let Some(target) = std::env::args().nth(1) else {
        eprintln!("usage: waos-desktop <path-to-component.wasm>");
        std::process::exit(2);
    };
    target
}

fn state_root() -> PathBuf {
    std::env::var_os("HOME")
        .map(|home| PathBuf::from(home).join(".waos-desktop"))
        .unwrap_or_else(|| std::env::temp_dir().join("waos-desktop"))
}

async fn run_guest(
    target: String,
    runtime: tokio::runtime::Handle,
    host: DesktopHost,
    gpu: Arc<Gpu>,
) {
    let app_id = PathBuf::from(&target)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("guest")
        .to_owned();

    let clock = Arc::new(HostClock::new());
    let fonts = Arc::new(HostFontStore::platform());
    let audio = Arc::new(LocalAudio::without_microphone());
    let system = match System::builder(runtime)
        .with_app_storage(AppStorage::HostRoot(state_root()))
        .with_clocks(clock.clone(), clock)
        .with_random(Arc::new(HostRandom))
        .with_display(host.display.clone())
        .with_fonts(fonts)
        .with_gpu(gpu)
        .with_system(host.system)
        .with_clipboard(host.clipboard)
        .with_file_picker(host.file_picker)
        .with_audio(audio)
        .build()
    {
        Ok(s) => s,
        Err(err) => {
            eprintln!("failed to boot WaOS system: {err}");
            host.display.quit(1);
            return;
        }
    };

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

    host.display.quit(code);
}
