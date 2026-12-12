//! Unified cross-platform entry point for `waos-app` powered by `#[waft::main]`.
//!
//! Runs directly on `waft::Shell`:
//! - Desktop multi-app Launcher (default, no arguments): `cargo run -p waos-app`
//! - Desktop phone-deck preview: `cargo run -p waos-app -- --phone [--packages <dir>]`
//! - Desktop direct single-app launch: `cargo run -p waos-app -- [--packages <dir>] <app.wasm>`
//! - iOS / Android: boots directly into the Safari-style Deck on the OS's implicit primary view.

// `#[waft::main]` emits `#[unsafe(no_mangle)]` on Android (`android_main`) and Web (`main`).
#![cfg_attr(any(target_os = "android", target_arch = "wasm32"), allow(unsafe_code))]

use std::path::Path;
use std::sync::{Arc, OnceLock};

use waos_boot::{AppCatalog, AppLaunch, AppManager, AppStorage, JsonCatalogStore, System};
use waos_cap_audio::LocalAudio;
use waos_cap_clocks::HostClock;
use waos_cap_files::HostDirectory;
use waos_cap_gpu::Gpu;
use waos_cap_packages::DirPackageStore;
use waos_cap_random::HostRandom;
use waos_kernel::ExitStatus;

use crate::host::{
    HostFontStore, PromptOverlay, WaftDisplayHub, WaftHost, start_host_capabilities,
};
use crate::logic::launch::{LaunchConfig, LaunchMode, default_state_root};
use crate::logic::placement::PlacementPolicy;
use crate::state::deck::DeckState;
use crate::state::guest_views::{GuestViews, GuestViewsConfig};
use crate::state::launcher::LauncherState;
use crate::ui::{self, ShellSurface};

/// Process-lifetime Tokio runtime shared by the WaOS kernel and guest runners.
///
/// Kept in a static because `#[waft::main]`'s setup callback returns as soon as the widget tree
/// is mounted while the platform event loop keeps running.
static TOKIO_RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();

fn tokio_handle() -> tokio::runtime::Handle {
    TOKIO_RUNTIME
        .get_or_init(|| {
            tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
                .expect("failed to build tokio runtime")
        })
        .handle()
        .clone()
}

fn resolve_launch_config() -> LaunchConfig {
    #[cfg(any(target_os = "ios", target_os = "android"))]
    {
        LaunchConfig::from_mobile_args(std::env::args().skip(1))
    }
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    {
        match LaunchConfig::from_args(std::env::args().skip(1)) {
            Ok(cfg) => cfg,
            Err(err) => {
                eprintln!("waos-app: {err}");
                eprintln!(
                    "usage: waos-app [--phone] [--packages <dir>] [--open <app>] [<app.wasm>]"
                );
                std::process::exit(2);
            }
        }
    }
}

#[waft::main]
fn start(app: &mut waft::App) {
    let config = resolve_launch_config();
    let state_root = default_state_root();
    let packages_dir = config.resolve_packages_dir(&state_root);

    let gpu = Arc::new(Gpu::host());
    let gpu_instance = gpu.instance().clone();
    let rt_handle = tokio_handle();

    let (host, view_tx, view_rx) = start_host_capabilities(app);
    let display_hub = host.display_hub.clone();
    let prompter = host.prompter.clone();
    let is_phone = matches!(config.mode, LaunchMode::Phone);
    let policy = if is_phone {
        PlacementPolicy::phone()
    } else {
        PlacementPolicy::desktop()
    };
    let deck_state = is_phone.then(|| app.new_entity(|_| DeckState::new()));
    let guest_views = GuestViews::start(
        app,
        GuestViewsConfig {
            gpu_instance,
            main: host.main.clone(),
            hub: display_hub.clone(),
            view_tx,
            view_rx,
            policy,
            deck: deck_state.clone(),
        },
    );
    let system = match build_system(rt_handle.clone(), host, gpu, &state_root, &packages_dir) {
        Ok(sys) => Arc::new(sys),
        Err(err) => {
            eprintln!("failed to boot WaOS system: {err}");
            display_hub.quit(1);
            return;
        }
    };

    match config.mode {
        LaunchMode::Direct { target, app_id } => {
            ui::mount_shell(app, ShellSurface::Direct, guest_views, prompter);
            rt_handle.spawn(run_direct_guest(app_id, target, system, display_hub));
        }
        LaunchMode::Launcher => {
            let launcher = create_launcher_state(
                app,
                system,
                display_hub,
                &state_root,
                &packages_dir,
                rt_handle.clone(),
            );
            let open_after = config.open_app.map(|id| (launcher.clone(), id));
            ui::mount_shell(
                app,
                ShellSurface::Desktop { launcher },
                guest_views,
                prompter,
            );
            if let Some((launcher, app_id)) = open_after {
                schedule_auto_open(app, launcher, app_id);
            }
        }
        LaunchMode::Phone => {
            let prompt_overlay = PromptOverlay::start(app, &prompter);
            let launcher = create_launcher_state(
                app,
                system,
                display_hub,
                &state_root,
                &packages_dir,
                rt_handle.clone(),
            );
            let open_after = config.open_app.map(|id| (launcher.clone(), id));
            ui::mount_shell(
                app,
                ShellSurface::Phone {
                    launcher,
                    deck: deck_state.expect("phone mode initializes DeckState"),
                    prompt_overlay,
                },
                guest_views,
                prompter,
            );
            if let Some((launcher, app_id)) = open_after {
                schedule_auto_open(app, launcher, app_id);
            }
        }
    }
}

fn schedule_auto_open(app: &mut waft::App, launcher: waft::Entity<LauncherState>, app_id: String) {
    waft::SchedulerBinding::add_post_frame_callback(
        app,
        waft::FrameCallback::new(move |app, _| {
            launcher.update(app, |s, cx| s.launch_or_focus(app_id.clone(), cx));
        }),
        None,
    );
}

fn create_launcher_state(
    app: &mut waft::App,
    system: Arc<System>,
    display_hub: Arc<WaftDisplayHub>,
    state_root: &Path,
    packages_dir: &Path,
    rt_handle: tokio::runtime::Handle,
) -> waft::Entity<LauncherState> {
    let store = Arc::new(JsonCatalogStore::new(state_root.join("apps.json")));
    let catalog = AppCatalog::with_store(store).unwrap_or_else(|err| {
        eprintln!("failed to load app catalog ({err}); starting with empty catalog");
        AppCatalog::in_memory()
    });
    let manager = Arc::new(
        AppManager::new(system, catalog)
            .with_packages_dir(packages_dir)
            .with_windows(display_hub),
    );
    app.new_entity(|cx| LauncherState::new(manager, rt_handle, cx))
}

fn build_system(
    runtime: tokio::runtime::Handle,
    host: WaftHost,
    gpu: Arc<Gpu>,
    state_root: &Path,
    packages_dir: &Path,
) -> Result<System, String> {
    std::fs::create_dir_all(packages_dir).map_err(|e| {
        format!(
            "failed to prepare packages directory {}: {e}",
            packages_dir.display()
        )
    })?;
    let pkg_root = HostDirectory::open(packages_dir).map_err(|e| {
        format!(
            "failed to open packages directory {}: {e}",
            packages_dir.display()
        )
    })?;
    let packages = Arc::new(DirPackageStore::new(Arc::new(pkg_root)));

    let clock = Arc::new(HostClock::new());
    let fonts = Arc::new(HostFontStore::platform());
    let audio = Arc::new(LocalAudio::without_microphone());
    System::builder(runtime)
        .with_app_storage(AppStorage::HostRoot(state_root.join("apps")))
        .with_code_cache(state_root.join("code-cache"))
        .with_packages(packages)
        .with_prompter(host.prompter)
        .with_clocks(clock.clone(), clock)
        .with_random(Arc::new(HostRandom))
        .with_display_factory(host.display_hub)
        .with_fonts(fonts)
        .with_gpu(gpu)
        .with_system(host.system)
        .with_clipboard(host.clipboard)
        .with_file_picker(host.file_picker)
        .with_opener(host.opener)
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
