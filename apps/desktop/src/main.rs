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
use waos_boot::{LaunchSpec, System};
use waos_cap_audio::{AudioHandle, LocalAudio};
use waos_cap_clipboard::{ClipboardReadHandle, ClipboardWriteHandle};
use waos_cap_clocks::HostClock;
use waos_cap_file_picker::FilePickerHandle;
use waos_cap_files::{DirHandle, DirRights, HostDirectory};
use waos_cap_fonts::FontsHandle;
use waos_cap_gpu::{Gpu, GpuHandle};
use waos_cap_random::HostRandom;
use waos_cap_system::SystemHandle;
use waos_cap_views::DisplayHandle;
use waos_kernel::{ExitStatus, RevokeGate, RevokeToken};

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

async fn run_guest(
    target: String,
    runtime: tokio::runtime::Handle,
    host: DesktopHost,
    gpu: Arc<Gpu>,
) {
    let name = PathBuf::from(&target)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("guest")
        .to_owned();

    let clock = Arc::new(HostClock::new());
    let fonts = Arc::new(HostFontStore::platform());
    let audio = Arc::new(LocalAudio::without_microphone());
    let system = match System::builder(runtime)
        .with_clocks(clock.clone(), clock)
        .with_random(Arc::new(HostRandom))
        .with_display(host.display.clone())
        .with_fonts(fonts.clone())
        .with_gpu(gpu.clone())
        .with_system(host.system.clone())
        .with_clipboard(host.clipboard.clone())
        .with_file_picker(host.file_picker.clone())
        .with_audio(audio.clone())
        .build()
    {
        Ok(s) => s,
        Err(err) => {
            eprintln!("failed to boot WaOS system: {err}");
            host.display.quit(1);
            return;
        }
    };

    let display_gate = RevokeGate::new();
    let fonts_gate = RevokeGate::new();
    let gpu_gate = RevokeGate::new();
    let system_gate = RevokeGate::new();
    let clipboard_read_gate = RevokeGate::new();
    let clipboard_write_gate = RevokeGate::new();
    let file_picker_gate = RevokeGate::new();
    let audio_gate = RevokeGate::new();
    let mut spec = LaunchSpec::new(&name)
        .with_display(Arc::new(DisplayHandle::new(
            host.display.clone(),
            display_gate.token(),
        )))
        .with_fonts(Arc::new(FontsHandle::new(fonts, fonts_gate.token())))
        .with_gpu(Arc::new(GpuHandle::new(gpu, gpu_gate.token())))
        .with_system(Arc::new(SystemHandle::new(
            host.system,
            system_gate.token(),
        )))
        .with_clipboard_read(Arc::new(ClipboardReadHandle::new(
            host.clipboard.clone(),
            clipboard_read_gate.token(),
        )))
        .with_clipboard_write(Arc::new(ClipboardWriteHandle::new(
            host.clipboard,
            clipboard_write_gate.token(),
        )))
        .with_file_picker(Arc::new(FilePickerHandle::new(
            host.file_picker,
            file_picker_gate.token(),
        )))
        .with_audio(Arc::new(AudioHandle::new(audio, audio_gate.token())))
        .with_env_var("TMPDIR", "/tmp");

    match app_storage_mounts(&name) {
        Ok(mounts) => {
            for (guest_path, dir) in mounts {
                spec = spec.with_mount(guest_path, dir);
            }
        }
        Err(err) => {
            eprintln!("failed to prepare app storage mounts: {err}");
            host.display.quit(1);
            return;
        }
    }

    let code = match system.launch(&target, spec).await {
        Ok(proc) => match proc.wait().await {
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

    drop(display_gate);
    drop(fonts_gate);
    drop(gpu_gate);
    drop(system_gate);
    drop(clipboard_read_gate);
    drop(clipboard_write_gate);
    drop(file_picker_gate);
    drop(audio_gate);
    host.display.quit(code);
}

fn app_storage_mounts(name: &str) -> std::io::Result<Vec<(String, DirHandle)>> {
    let root = std::env::var_os("HOME")
        .map(|home| PathBuf::from(home).join(".waos-desktop").join(name))
        .unwrap_or_else(|| std::env::temp_dir().join("waos-desktop").join(name));
    let mut mounts = Vec::with_capacity(3);
    for (guest, subdir) in [("/data", "data"), ("/cache", "cache"), ("/tmp", "tmp")] {
        let host_dir = root.join(subdir);
        std::fs::create_dir_all(&host_dir)?;
        let dir = Arc::new(HostDirectory::open(&host_dir)?);
        mounts.push((
            guest.to_owned(),
            DirHandle::new(dir, DirRights::READ_WRITE, RevokeToken::never()),
        ));
    }
    Ok(mounts)
}
