//! Unified cross-platform entry point for `waos`:
//!
//! - Desktop & iOS: driven by `#[waft::main]`
//!   - Desktop Launcher (default): `waos` (or `cargo run -p waos-app`)
//!   - Desktop phone-deck preview: `waos --phone [--tabs|--multi-task]`
//!   - Desktop direct single-app launch: `waos [--packages <dir>] <app.wasm>`
//!   - Desktop headless CLI (`run`, `pack`, `install`, `uninstall`, `list`, `source`, `repo`):
//!     dispatched in `src/main.rs` before Waft initializes.
//!   - iOS: boots directly into the Safari-style Deck on UIKit's implicit primary view; on an iPad
//!     (the deck's view in a `UIWindowScene` WaOS manages) each app opens in a window scene of its
//!     own, on an iPhone in a Deck tab (`PlacementPolicy::follow_deck_window`).
//! - Android: `android_main` captures `internal_data_path()` (`filesDir`) for WaOS's persistent
//!   state root and boots in multi-task mode (each app in its own Recents `WaftDocumentActivity`),
//!   while keeping Deck tab mode one `LaunchContainer` switch away (`--tabs`).

// Android's `#[unsafe(no_mangle)] fn android_main` (and `#[waft::main]` on Web) export FFI entry symbols.
#![cfg_attr(any(target_os = "android", target_arch = "wasm32"), allow(unsafe_code))]

use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use waos_boot::{
    AppCatalog, AppLaunch, AppManager, AppStorage, JsonCatalogStore, SignedCodeLoader, System,
};
use waos_cap_audio::LocalAudio;
use waos_cap_files::HostDirectory;
use waos_cap_gpu::Gpu;
use waos_cap_http::HostHttp;
use waos_cap_lifecycle::{FreezePolicy, LifecycleRegistry};
use waos_cap_packages::{
    DEFAULT_OFFICIAL_SOURCE, DirPackageStore, HostPackageManager, PackageManager, SourcesConfig,
};
use waos_cap_random::HostRandom;
use waos_cap_sockets::HostSockets;
use waos_kernel::ExitStatus;

use crate::host::{
    CompositorAdapterChooser, HostFontStore, PromptOverlay, WaftDisplayHub, WaftHost,
    start_host_capabilities,
};
use crate::logic::launch::{LaunchConfig, LaunchMode, default_state_root};
use crate::logic::placement::{LaunchContainer, PlacementPolicy};
use crate::os::{self, Desktop, SecondaryLaunches};
use crate::state::deck::DeckState;
use crate::state::guest_views::{GuestViews, GuestViewsConfig};
use crate::state::ios_signing::IosSigningState;
use crate::state::launcher::LauncherState;
use crate::state::sources::SourcesState;
use crate::ui::{self, ShellSurface};

/// Process-lifetime Tokio runtime shared by the WaOS kernel and guest runners.
///
/// Kept in a static because Waft's setup callback returns as soon as the widget tree is mounted
/// while the platform event loop keeps running.
static TOKIO_RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();

#[cfg(target_os = "android")]
static ANDROID_STATE_ROOT: OnceLock<PathBuf> = OnceLock::new();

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

fn resolve_state_root() -> PathBuf {
    #[cfg(target_os = "android")]
    {
        if let Some(root) = ANDROID_STATE_ROOT.get() {
            return root.clone();
        }
    }
    default_state_root()
}

fn resolve_launch_config() -> LaunchConfig {
    // iPhone forces tabs once the deck's view arrives without a window.
    #[cfg(any(target_os = "android", target_os = "ios"))]
    {
        LaunchConfig::from_mobile_args(std::env::args().skip(1), LaunchContainer::Window)
    }
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    {
        match LaunchConfig::from_args(std::env::args().skip(1)) {
            Ok(cfg) => cfg,
            Err(err) => {
                eprintln!("{err}");
                eprintln!("run `waos --help` for CLI subcommands");
                std::process::exit(2);
            }
        }
    }
}

#[cfg(not(target_os = "android"))]
#[waft::main]
fn start(app: &mut waft::App) {
    start_shell(app);
}

#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
fn android_main(android_app: waft::AndroidApp) {
    os::init_logging();
    if let Some(files_dir) = android_app.internal_data_path() {
        let _ = ANDROID_STATE_ROOT.set(files_dir.join("waos"));
    }
    waft::DefaultEmbedder::default()
        .android_app(android_app)
        .run(|platform| waft::Shell::new(platform, start_shell));
}

/// The GPU apps draw with: on the API the compositor shares memory with, apps' adapters on the GPU
/// it shows from where it names one, and devices opened as this OS imports buffers into them.
fn host_gpu(app: &waft::App) -> Gpu {
    let mut gpu = Gpu::host(os::GPU_BACKENDS);
    let compositor_gpu = app
        .platform()
        .compositor()
        .and_then(|compositor| compositor.accepted_buffers().gpu());
    if let Some(compositor_gpu) = compositor_gpu {
        gpu = gpu.with_adapter_chooser(Arc::new(CompositorAdapterChooser::new(compositor_gpu)));
    }
    if let Some(opener) = os::gpu_device_opener() {
        gpu = gpu.with_device_opener(opener);
    }
    gpu
}

fn start_shell(app: &mut waft::App) {
    let config = resolve_launch_config();
    let state_root = resolve_state_root();
    let packages_dir = config.resolve_packages_dir(&state_root);
    let (desktop, secondary_launches) = match Desktop::claim(&config, &state_root) {
        Some((desktop, secondary)) => (Some(desktop), secondary),
        None => (None, None),
    };

    let gpu = Arc::new(host_gpu(app));
    let rt_handle = tokio_handle();
    let (host, view_tx, view_rx) = start_host_capabilities(app);
    let lifecycle_registry = start_lifecycle_registry(&host, &rt_handle);
    let display_hub = host.display_hub.clone();
    let prompter = host.prompter.clone();
    let deck_state =
        matches!(config.mode, LaunchMode::Phone).then(|| app.new_entity(|_| DeckState::new()));
    let guest_views = GuestViews::start(
        app,
        GuestViewsConfig {
            gpu: gpu.clone(),
            lifecycle_registry: lifecycle_registry.clone(),
            runtime: rt_handle.clone(),
            clock: host.clock.clone(),
            hub: display_hub.clone(),
            view_tx,
            view_rx,
            policy: placement_policy(&config),
            deck: deck_state.clone(),
            desktop: desktop.clone(),
            default_emulation: config.emulation,
        },
    );

    let (package_manager, http) = init_package_manager(&state_root, &packages_dir);
    let (signed_code_loader, ios_signing) = init_ios_signing(app);
    let system = match build_system(
        rt_handle.clone(),
        host,
        gpu,
        lifecycle_registry.clone(),
        http,
        package_manager,
        signed_code_loader,
        &state_root,
        &packages_dir,
    ) {
        Ok(sys) => Arc::new(sys),
        Err(err) => {
            eprintln!("failed to boot WaOS system: {err}");
            display_hub.quit(1);
            return;
        }
    };

    crate::ext::register_waos_extensions(
        app,
        system.clone(),
        display_hub.clone(),
        guest_views.clone(),
        lifecycle_registry,
        rt_handle.clone(),
    );

    match config.mode {
        LaunchMode::Direct { target, app_id } => {
            ui::mount_shell(app, ShellSurface::Direct, guest_views, prompter);
            rt_handle.spawn(run_direct_guest(app_id, target, system, display_hub));
        }
        LaunchMode::Launcher => start_launcher(
            app,
            system,
            display_hub,
            guest_views,
            prompter,
            &state_root,
            rt_handle,
            desktop,
            secondary_launches,
            config.open_app,
        ),
        LaunchMode::Phone => start_phone(
            app,
            system,
            display_hub,
            guest_views,
            prompter,
            deck_state.expect("phone mode initializes DeckState"),
            ios_signing,
            &state_root,
            rt_handle,
            config.open_app,
        ),
    }
}

fn placement_policy(config: &LaunchConfig) -> PlacementPolicy {
    match config.mode {
        LaunchMode::Phone => match config.phone_container {
            LaunchContainer::Tab => PlacementPolicy::phone(),
            LaunchContainer::Window => PlacementPolicy::mobile_multitask(),
        },
        LaunchMode::Launcher | LaunchMode::Direct { .. } => PlacementPolicy::desktop(),
    }
}

fn start_lifecycle_registry(
    host: &WaftHost,
    rt_handle: &tokio::runtime::Handle,
) -> Arc<LifecycleRegistry> {
    let lifecycle_registry = Arc::new(LifecycleRegistry::new(host.clock.clone()));
    let freeze_policy = FreezePolicy::current_platform();
    if freeze_policy.freeze_hidden_after.is_some() {
        let registry = lifecycle_registry.clone();
        rt_handle.spawn(async move {
            let mut ticker = tokio::time::interval(std::time::Duration::from_millis(500));
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                ticker.tick().await;
                registry.apply_freeze_policy(&freeze_policy);
            }
        });
    }
    lifecycle_registry
}

fn init_package_manager(
    state_root: &Path,
    packages_dir: &Path,
) -> (Arc<dyn PackageManager>, Arc<HostHttp>) {
    let http = Arc::new(HostHttp::new());
    let _ = SourcesConfig::seed_default_if_missing(state_root, &[DEFAULT_OFFICIAL_SOURCE]);
    let package_manager: Arc<dyn PackageManager> = Arc::new(HostPackageManager::new(
        state_root,
        packages_dir,
        http.clone(),
    ));
    (package_manager, http)
}

fn init_ios_signing(
    app: &mut waft::App,
) -> (
    Option<Arc<dyn SignedCodeLoader>>,
    Option<waft::Entity<IosSigningState>>,
) {
    let signing_controller = os::native_signing_controller();
    let signed_code_loader = signing_controller
        .as_ref()
        .map(|controller| controller.clone().code_loader());
    let ios_signing =
        signing_controller.map(|controller| app.new_entity(|_| IosSigningState::new(controller)));
    if let Some(signing_entity) = ios_signing.clone() {
        app.set_open_requested_handler(Some(std::rc::Rc::new(move |app, request| {
            for link in &request.links {
                let handled =
                    signing_entity.update(app, |state, cx| state.handle_callback_link(link, cx));
                if !handled {
                    tracing::info!(%link, "unhandled open-url link");
                }
            }
        })));
    }
    (signed_code_loader, ios_signing)
}

#[allow(clippy::too_many_arguments)]
fn start_launcher(
    app: &mut waft::App,
    system: Arc<System>,
    display_hub: Arc<WaftDisplayHub>,
    guest_views: waft::Entity<GuestViews>,
    prompter: Arc<crate::host::WaftPrompter>,
    state_root: &Path,
    rt_handle: tokio::runtime::Handle,
    desktop: Option<Desktop>,
    secondary_launches: Option<SecondaryLaunches>,
    open_app: Option<String>,
) {
    let (manager, launcher, sources) =
        create_shell_states(app, system, display_hub, state_root, rt_handle.clone());
    if let Some(desktop) = desktop {
        desktop.keep_entries_synced(manager, &rt_handle);
    }
    guest_views.update(app, |g, cx| g.attach_launcher(launcher.clone(), cx));
    if let Some(launches) = secondary_launches {
        Desktop::listen_secondary_launches(app, launches, launcher.clone(), guest_views.clone());
    }
    let open_after = open_app.map(|id| (launcher.clone(), guest_views.clone(), id));
    ui::mount_shell(
        app,
        ShellSurface::Desktop { launcher, sources },
        guest_views,
        prompter,
    );
    if let Some((launcher, guest_views, app_id)) = open_after {
        if let Some(token) = Desktop::initial_activation_token() {
            guest_views.update(app, |g, _| g.set_activation_token(app_id.clone(), token));
        }
        schedule_auto_open(app, launcher, app_id);
    }
}

#[allow(clippy::too_many_arguments)]
fn start_phone(
    app: &mut waft::App,
    system: Arc<System>,
    display_hub: Arc<WaftDisplayHub>,
    guest_views: waft::Entity<GuestViews>,
    prompter: Arc<crate::host::WaftPrompter>,
    deck: waft::Entity<DeckState>,
    ios_signing: Option<waft::Entity<IosSigningState>>,
    state_root: &Path,
    rt_handle: tokio::runtime::Handle,
    open_app: Option<String>,
) {
    let prompt_overlay = PromptOverlay::start(app, &prompter);
    let (_manager, launcher, sources) =
        create_shell_states(app, system, display_hub, state_root, rt_handle);
    guest_views.update(app, |g, cx| g.attach_launcher(launcher.clone(), cx));
    let open_after = open_app.map(|id| (launcher.clone(), id));
    ui::mount_shell(
        app,
        ShellSurface::Phone {
            launcher,
            sources,
            deck,
            prompt_overlay,
            ios_signing,
        },
        guest_views,
        prompter,
    );
    os::prune_stale_restorable_tasks(&app.platform());
    if let Some((launcher, app_id)) = open_after {
        schedule_auto_open(app, launcher, app_id);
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

fn create_shell_states(
    app: &mut waft::App,
    system: Arc<System>,
    display_hub: Arc<WaftDisplayHub>,
    state_root: &Path,
    rt_handle: tokio::runtime::Handle,
) -> (
    Arc<AppManager>,
    waft::Entity<LauncherState>,
    waft::Entity<SourcesState>,
) {
    let package_manager = system
        .package_manager()
        .expect("build_system configures PackageManager")
        .clone();
    let store = Arc::new(JsonCatalogStore::new(state_root.join("apps.json")));
    let catalog = AppCatalog::with_store(store).unwrap_or_else(|err| {
        eprintln!("failed to load app catalog ({err}); starting with empty catalog");
        AppCatalog::in_memory()
    });
    let manager = Arc::new(AppManager::new(system, catalog).with_windows(display_hub));
    let launcher = app.new_entity(|cx| LauncherState::new(manager.clone(), rt_handle.clone(), cx));
    let sources = app.new_entity(|cx| {
        SourcesState::with_cache_dir(
            package_manager,
            manager.clone(),
            rt_handle,
            state_root.join("store-cache"),
            cx,
        )
    });
    (manager, launcher, sources)
}

#[allow(clippy::too_many_arguments)]
fn build_system(
    runtime: tokio::runtime::Handle,
    host: WaftHost,
    gpu: Arc<Gpu>,
    lifecycle_registry: Arc<LifecycleRegistry>,
    http: Arc<HostHttp>,
    package_manager: Arc<dyn PackageManager>,
    signed_code_loader: Option<Arc<dyn SignedCodeLoader>>,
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

    let fonts = Arc::new(HostFontStore::platform());
    let audio = Arc::new(LocalAudio::without_microphone());
    let mut builder = System::builder(runtime)
        .with_app_storage(AppStorage::host_root_with_reopener(
            state_root.join("apps"),
            host.file_picker.clone(),
        ))
        .with_code_cache(state_root.join("code-cache"))
        .with_packages(packages)
        .with_package_manager(package_manager)
        .with_prompter(host.prompter)
        .with_clocks(host.clock.clone(), host.clock)
        .with_random(Arc::new(HostRandom))
        .with_sockets(Arc::new(HostSockets::new()))
        .with_http(http)
        .with_display_factory(host.display_hub)
        .with_fonts(fonts)
        .with_gpu(gpu)
        .with_lifecycle_registry(lifecycle_registry)
        .with_system(host.system)
        .with_clipboard(host.clipboard)
        .with_file_picker(host.file_picker)
        .with_opener(host.opener)
        .with_audio(audio);
    if let Some(loader) = signed_code_loader {
        builder = builder.with_signed_code_loader(loader);
    }
    builder.build()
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
