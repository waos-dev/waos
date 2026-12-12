//! Desktop entry point for `waos-app`:
//!
//! Runs directly on `waft::Shell` with no custom `EmbedderClient` wrapper:
//! - Multi-app Launcher box (default, no arguments): `cargo run -p waos-app`
//! - Direct single-app launch (same shell, launcher hidden):
//!   `cargo run -p waos-app -- [--packages <dir>] <app.wasm>`

use std::path::Path;
use std::sync::Arc;

use waft::Shell;
use waft_embedder_default::DefaultEmbedder;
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

pub fn main() {
    let config = match LaunchConfig::from_args(std::env::args().skip(1)) {
        Ok(cfg) => cfg,
        Err(err) => {
            eprintln!("waos-app: {err}");
            eprintln!("usage: waos-app [--phone] [--packages <dir>] [<app.wasm>]");
            std::process::exit(2);
        }
    };
    let state_root = default_state_root();
    let packages_dir = config.resolve_packages_dir(&state_root);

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
            let system =
                match build_system(rt_handle.clone(), host, gpu, &state_root, &packages_dir) {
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
                    ui::mount_shell(
                        app,
                        ShellSurface::Desktop { launcher },
                        guest_views,
                        prompter,
                    );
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
                }
            }
        })
    });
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
