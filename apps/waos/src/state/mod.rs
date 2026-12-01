//! What ties the app to Waft's application: the engine started with what Waft reports of the
//! machine and kept current with it, each view a program asks for in a window of its own on a
//! desktop, and on a phone each program in a tab of the deck, which refuses every request, Waft's
//! clipboard as the programs' one, Waft's menus as theirs, a program's menu bar, context menus,
//! file dialogs and notifications its app's on macOS, WaOS's own menu bar, Waft's opener,
//! notifications elsewhere, players, reading of media and cameras as theirs, each system's shell,
//! built by its own module (`shells`), the dev server listening for `waos`, the library over the
//! store in the desktop's launcher or in a window of a phone's size, the questions
//! programs put to their user, the picker of their sound's output among them, shown on macOS in
//! dialogs of the programs' apps (`prompt_dialogs`), the programs recording, and the quit that
//! asks every program first; and on macOS the activity that keeps App Nap from throttling WaOS
//! while WaOS installs or optimizes a program or a program's window is in sight
//! (`app_nap_exemption`).
//!
//! The invariant: nothing here is touched off the main thread, and the system is asked on it alone;
//! what the programs' commands read of it, This computer's home, is kept for them
//! (`logic::phone_files`). What reaches it from the programs' threads and the dev server's are
//! calls posted to a value on the main thread (`waos_thread_bound`): the view requests for WaOS's
//! own windows (`logic::placement`) and the deck's tabs (`deck::tabs`), the questions and the
//! settings' pages the apps ask for (`prompts`), the phone's files' (`phone_files`), who records
//! (`recordings`), the menus' (`menus`), the file dialogs' (`file_dialogs`), the notifications'
//! (`notifications`), the players' (`media_players`), the media assets' (`media_assets`), the
//! image codecs' (`image_codecs`), the video decoders' (`video_decoders`), the cameras'
//! (`cameras`) and the openings (`opener`). Beside them, each on a queue of its own: the
//! clipboard's calls, which keep their order across their awaits (`clipboard`); each view's
//! calls (`waos-program-window`'s), which are also what a window process is sent; on macOS what
//! the programs' apps send (`logic::macos_shell`) and the presence of each of their windows among
//! it; and what the package manager is doing (`waos::packages`).

pub(crate) mod added_views;
#[cfg(target_os = "android")]
pub(crate) mod android_shell;
#[cfg(any(target_os = "macos", test))]
pub(crate) mod app_nap_exemption;
mod app_suspension;
pub(crate) mod cameras;
pub(crate) mod clipboard;
pub(crate) mod deck;
#[cfg(desktop)]
pub(crate) mod desktop_host;
mod device;
pub(crate) mod file_dialogs;
pub(crate) mod image_codecs;
#[cfg(target_os = "ios")]
pub(crate) mod ios_shell;
#[cfg(desktop)]
pub(crate) mod launcher;
pub(crate) mod library;
#[cfg(target_os = "linux")]
pub(crate) mod linux_shell;
pub(crate) mod machine_facts;
#[cfg(target_os = "macos")]
pub(crate) mod macos_shell;
pub(crate) mod media_assets;
pub(crate) mod media_players;
pub(crate) mod menus;
pub(crate) mod native_code;
pub(crate) mod notifications;
pub(crate) mod opener;
pub(crate) mod phone_files;
pub(crate) mod phone_window;
#[cfg(target_os = "macos")]
pub(crate) mod prompt_dialogs;
pub(crate) mod prompts;
pub(crate) mod questions;
#[cfg(desktop)]
pub(crate) mod quitting;
pub(crate) mod recordings;
pub(crate) mod shells;
#[cfg(test)]
pub(crate) mod test_shell;
#[cfg(test)]
pub(crate) mod test_system;
#[cfg(test)]
pub(crate) mod test_turns;
#[cfg(test)]
mod tests;
pub(crate) mod video_decoders;
#[cfg(desktop)]
pub(crate) mod waos_tray;
#[cfg(windows)]
pub(crate) mod windows_shell;

use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use anyhow::{Context, Result};
use futures::channel::mpsc::UnboundedReceiver;
use tokio::sync::watch;
use waft::{App, Entity, IntoWidget, run_widget};
use waft_cupertino::install_cupertino_icon_font;
use waft_single_instance::LaterLaunches;
use waft_winui::install_icon_font;
use waos::sources::SourceProxy;
use waos::{Config, EngineCompiler, Stores, WaOS, WaOSHandle};
use waos_engine::{
    AppInstance, CodeExecution, Compiler, EngineTime, HttpProxy, OpenRequest, Screen, Shell,
    ShellCompositor, ShellFileDialogs, ShellRecordingIndicator, ShellSystemPermissions,
    ViewPlacement,
};
use waos_local::LocalCapabilities;
use waos_package::ProgramId;
use waos_program_window::{PromptWindows, WaftCompositor};

use crate::logic::asking_now::AskingNow;
use crate::logic::command_line::LibraryPlace;
#[cfg(desktop)]
use crate::logic::dev_server::DevServer;
#[cfg(desktop)]
use crate::logic::developer_access::DeveloperAccess;
use crate::logic::folders::AppFolders;
use crate::logic::noted_file_dialogs::NotedFileDialogs;
use crate::logic::notification_permissions::{
    NotificationPermissionReading, NotificationPermissions,
};
use crate::logic::package_copies::PackageCopies;
use crate::logic::phone_files::{PhoneFilesAccess, ThisComputerHome};
use crate::logic::placement::WaosWindows;
use crate::logic::preferences::PreferencesFile;
use crate::logic::program_faces::ProgramFaces;
use crate::logic::program_shortcuts::SystemShortcuts;
use crate::logic::vsync_waiter::WaftVsync;
use crate::logic::window_manager::{LaunchContainer, PlacementPolicy, WindowManager};
use crate::state::native_code::NativeCode;
use crate::state::prompts::{WaosMachinePicker, WaosOutputPicker, WaosPrompts};
use crate::ui::deck::Deck;
use crate::ui::every_window::{LibraryWindow, every_window, program_windows};
#[cfg(desktop)]
use crate::ui::launcher::launcher_window;
use added_views::follow_added_views;
use cameras::Cameras;
use clipboard::Clipboard;
use deck::home::keep_library_with_the_home;
use deck::tabs::{DeckTabs, Tabs};
use file_dialogs::FileDialogs;
use image_codecs::ImageCodecs;
#[cfg(desktop)]
use launcher::Launcher;
#[cfg(desktop)]
use library::offer_developer_access;
use library::{
    Library, OpenAnswered, ProgramOpened, follow_notification_permissions, keep_system_shortcuts,
    open_library, open_settings_when_asked, request_to_open_with_waos, show_phone_files,
    take_files_opened_with_waos, take_notification_clicks,
};
use media_assets::MediaAssets;
use media_players::MediaPlayers;
use menus::Menus;
use notifications::Notifications;
use opener::Opener;
use phone_files::{PhoneFiles, PhoneFilesPermission, follow_phone_files, phone_files_on_request};
use phone_window::in_phone_window;
use questions::Questions;
use recordings::{RecordingIndicator, Recordings};
use shells::{AppPrompts, SharedParts, this_system};
use video_decoders::VideoDecoders;
use waos_program_window::{AppEntity, serve_on_main_thread};
use waos_thread_bound::ThreadBoundCalls;
#[cfg(desktop)]
use waos_tray::WaosTray;

/// The windows WaOS shows in its own process for the programs running in it.
pub(crate) type ViewWindows = waos_program_window::ViewWindows<AppInstance>;

/// WaOS's own windows, none yet, which ask Waft for one for each request posted through
/// `requests` (`logic::placement`).
pub(crate) fn listen_for_windows(
    app: &mut App,
    requests: ThreadBoundCalls<AppEntity<ViewWindows>>,
) -> Entity<ViewWindows> {
    let windows = ViewWindows::listen(app);
    serve_on_main_thread(app, requests, AppEntity::new(app, windows.clone()));
    windows
}

/// Whether WaOS.app's bundle declares why WaOS uses the microphone, its
/// `NSMicrophoneUsageDescription`, without which macOS ends an app that opens it: it does, in
/// this crate's `[package.metadata.waft.usage_descriptions]`. So the programs' sound devices have
/// this computer's microphone, and a program's `open-microphone` asks its user; were the
/// declaration taken out, this goes false with it, and `open-microphone` answers `not-supported`
/// without asking.
const MICROPHONE_USAGE_DECLARED: bool = true;

/// Whether WaOS.app's bundle declares why WaOS uses the camera, its `NSCameraUsageDescription`,
/// without which macOS ends an app that opens it: it does, in this crate's
/// `[package.metadata.waft.usage_descriptions]`. So the shell has Waft's cameras, where Waft's
/// platform has them; were the declaration taken out, this goes false with it, and a program's
/// `get-cameras` answers none.
const CAMERA_USAGE_DECLARED: bool = true;

/// What WaOS's command line opened as it started WaOS.
#[cfg_attr(
    mobile,
    allow(dead_code, reason = "a phone gives WaOS no command line")
)]
pub(crate) enum OpenedAtStart {
    /// Files opened with WaOS itself, by their paths on the machine, as Windows and Linux start
    /// an app with the files it opens.
    WithWaos(Vec<PathBuf>),
    /// Files `waos open` asked to open with a program, no WaOS answering.
    WithProgram { id: ProgramId, request: OpenRequest },
    /// The program `waos open --program` asked for, as its pin does, with the activation token
    /// the desktop gave the launch.
    Program {
        id: ProgramId,
        activation_token: Option<String>,
    },
}

/// Starts the engine with the programs' apps as its placement on macOS, where each program has its
/// own, and as its menu bar, context menus, file dialogs and notifications there, and the desktop's
/// windows and Waft's notifications elsewhere, the questions shown over them as its prompts and its
/// picker of outputs, the library as its indicator of who records, WaOS.app declaring why it
/// records, Waft's vsync waiter as its screens' refreshes, Waft's compositor, where it has one, as
/// the one programs' layers are made on, Waft's clipboard as its clipboard and Waft's players,
/// reading of media, frame readers and cameras as its own, WaOS.app
/// declaring why it uses the camera, keeps the machine's facts current in it, opens the store,
/// starts the dev server, on a desktop, with this computer's capabilities and the store's global settings for
/// every program it runs, opens the library over the store with the packages opened with WaOS and
/// the clicks on the programs' notifications going to it, shows it in `place`, the programs'
/// windows and their questions, makes a quit ask every program first, and opens what `opened`
/// names, with WaOS or with their program. What `later_launches` of WaOS pass on is read by WaOS's
/// command line and opened so, as the system's own requests are. Where WaOS reaches the phone's
/// files only as the user allows, `phone_files` says whether it may, read on the main thread as
/// WaOS starts and comes back to the front, and This computer's home follows it; a pick of This
/// computer asks for it, and the global settings say it.
pub(crate) fn start(
    app: &mut App,
    folders: AppFolders,
    place: LibraryPlace,
    opened: Option<OpenedAtStart>,
    later_launches: Option<LaterLaunches>,
    phone_files: Option<Rc<dyn PhoneFilesAccess>>,
) -> Result<()> {
    let apps_open_as_chosen = this_system::apps_open_as_chosen(app);
    let system_container = system_container(place, apps_open_as_chosen);
    let preferences = own_preferences(place, &folders, apps_open_as_chosen);
    let package_copies =
        PackageCopies::clear(folders.package_copies.clone()).with_context(|| {
            format!(
                "clearing the packages' copies at {}",
                folders.package_copies.display()
            )
        })?;
    let work = library::work()?;
    let waft = WaftParts::of(app);
    let (recording_indicator, recording_changes) = RecordingIndicator::new();
    let (prompts, prompted) = WaosPrompts::new();
    let prompts = Arc::new(prompts);
    let chosen = (preferences.as_ref()).map(|file| file.read().chosen_container);
    let policy = PlacementPolicy::new(system_container, chosen.unwrap_or_default());
    let phone_files = reach_phone_files(app, phone_files, &prompts);
    let capabilities = local_capabilities(phone_files.home(app));
    let certificate = crate::os::signing_certificate();
    let execution = crate::os::code_execution(certificate.as_ref());
    let execution_kind = execution.clone();
    let config = desktop_config(&folders, work.handle().clone(), &capabilities, execution)?;
    let stores = Stores::files(&folders.store)?;
    let facts = machine_facts::follow(app);
    let device = device::device(app, &waft, &facts, &capabilities);
    let waos = WaOS::start(config, stores, device)?;
    let handle = waos.handle();
    let parts = ShellParts {
        folders: &folders,
        waft: &waft,
        indicator: recording_indicator,
        policy: &policy,
        prompts: &prompts,
        phone_files: phone_files.on_request.clone(),
        screens: facts.screens.clone(),
    };
    let (shell, made) = shell(app, parts, &handle)?;
    waos.set_shell(shell)?;
    // The app keeps WaOS for its whole life, on every system: a desktop's quit shuts it down.
    #[cfg_attr(
        mobile,
        expect(
            unused_variables,
            reason = "a phone ends WaOS with its process, without asking"
        )
    )]
    let waos = app.set_singleton(waos);
    let MadeWithTheShell {
        view_windows,
        prompt_windows,
        prompts,
        shortcuts,
        notification_permissions,
        tab_requests,
        #[cfg(desktop)]
        asking,
        ..
    } = made;
    let PhoneFilesParts {
        followed: phone_files,
        storage: phone_storage,
        ..
    } = phone_files;
    let WaftParts {
        clipboard,
        menus,
        file_dialogs,
        opener,
        notifications,
        media_players,
        media_assets,
        image_codecs,
        video_decoders,
        cameras,
    } = waft;
    app_suspension::follow_app_suspension(app, handle.clone());
    if let Some(clipboard) = clipboard {
        clipboard.serve(app);
    }
    let posted_as_programs =
        notifications.map(|notifications| notifications.serve(app, handle.clone()));
    #[cfg(desktop)]
    let developer_access = DeveloperAccess::at(folders.developer_access.clone());
    #[cfg(desktop)]
    listen_for_the_command(app, waos, handle.clone(), asking, developer_access.clone())?;
    let recordings = Recordings::listen(app, recording_changes, handle.clone());
    let interprets = matches!(execution_kind, CodeExecution::Interpreted);
    let native_code = NativeCode::follow(app, certificate, interprets);
    let library = open_library(
        app,
        handle.clone(),
        package_copies,
        policy.clone(),
        preferences,
        work,
        native_code.clone(),
    )?;
    #[cfg(desktop)]
    offer_developer_access(app, &library, developer_access);
    bring_opened_programs_forward(app, &library, &view_windows);
    let (permissions_said, permission_readings) = notification_permissions;
    follow_notification_permissions(app, &library, permissions_said, permission_readings);
    match opened {
        Some(OpenedAtStart::WithProgram { id, request }) => {
            library.update(app, |library, cx| library.open_with(&id, request, cx));
        }
        Some(OpenedAtStart::Program {
            id,
            activation_token,
        }) => {
            library.update(app, |library, cx| {
                library.open_for_launch(&id, activation_token, cx)
            });
        }
        // Waits for the library to take the files opened with WaOS, below.
        Some(OpenedAtStart::WithWaos(files)) => {
            app.open_requested(request_to_open_with_waos(files));
        }
        None => {}
    }
    open_settings_when_asked(app, &library, prompted.settings);
    if let Some(phone_files) = phone_files.clone() {
        show_phone_files(app, &library, phone_files);
    }
    // A question shows by its app's windows, or as a dialog in WaOS's one window.
    let (placement, prompt_views) = match prompts.filter(|_| !in_one_window(place)) {
        Some(AppPrompts { placement, views }) => (Some(placement), views),
        None => (None, None),
    };
    let questions = Questions::listen(app, prompted.questions, placement, handle.clone());
    let library_window = library_window(
        app,
        place,
        (library.clone(), recordings, questions, native_code.clone()),
        handle.clone(),
        (policy, tab_requests),
        &view_windows,
    );
    // Once the panel follows the library: a click on a program's notification that started WaOS
    // closes the panel it opened at launch, as opening a program does, and a package opens it.
    take_files_opened_with_waos(app, &library, &native_code, later_launches);
    take_notification_clicks(app, &library, posted_as_programs);
    // Once the library opens apps in the deck's tabs, where a shortcut's tap may open one.
    if let Some(shortcuts) = shortcuts {
        keep_system_shortcuts(app, &library, shortcuts);
    }
    let program_windows = program_windows(&view_windows, &prompt_windows);
    let prompt_windows_for_dialogs = Rc::clone(&prompt_windows);
    let windows = every_window(
        Some(library_window),
        program_windows,
        prompt_windows,
        prompt_views,
    );
    run_widget(app, windows);
    // After `run_widget`, which installs the font collection the icons register into.
    install_icon_font(app);
    install_cupertino_icon_font(app);
    if let Some(file_dialogs) = file_dialogs {
        // A phone shows a dialog only over a screen; a desktop's floats where its program has none.
        let screens_of_their_own = cfg!(mobile).then(|| Rc::clone(&prompt_windows_for_dialogs));
        file_dialogs.serve(
            app,
            view_windows.clone(),
            screens_of_their_own,
            phone_storage,
        );
    }
    if let Some(opener) = opener {
        opener.serve(app);
    }
    if let Some(media_players) = media_players {
        media_players.serve(app);
    }
    if let Some(media_assets) = media_assets {
        media_assets.serve(app);
    }
    if let Some(image_codecs) = image_codecs {
        image_codecs.serve(app);
    }
    if let Some(video_decoders) = video_decoders {
        video_decoders.serve(app);
    }
    if let Some(cameras) = cameras {
        cameras.serve(app);
    }
    menus.serve(app, view_windows);
    Ok(())
}

/// How the WaOS app starts: its apps' folders and their `/tmp` among `folders`, its apps' code
/// run as `execution` says and compiled with native unwind information where it was asked for,
/// through the system's proxy, freezing an app out of sight as the system does, and its own tasks
/// on `runtime`.
fn desktop_config(
    folders: &AppFolders,
    runtime: tokio::runtime::Handle,
    capabilities: &LocalCapabilities,
    execution: CodeExecution,
) -> Result<Config> {
    let native_unwind_info = native_unwind_info_asked();
    if native_unwind_info {
        tracing::info!("programs are compiled with native unwind information");
    }
    tracing::info!(?execution, "apps' code runs");
    let compiler = Compiler::new(execution, native_unwind_info).context("starting the compiler")?;
    Ok(Config {
        app_folders: folders.store.clone(),
        temporary_folders: folders.temporary_folders.clone(),
        install_compiler: Arc::new(EngineCompiler(compiler.clone())),
        compiler,
        source_proxy: SourceProxy::System,
        first_sources: library::first_sources(),
        http_proxy: HttpProxy::System,
        freeze: crate::os::freeze_policy(),
        time: EngineTime::Real,
        runtime,
        machines: vec![capabilities.machines()],
    })
}

/// The phone's files, where WaOS reaches them only as the user allows: what a pick of This
/// computer asks for them through, where they are, and what follows the user's leave.
struct PhoneFilesParts {
    on_request: Option<PhoneFilesPermission>,
    storage: Option<PathBuf>,
    followed: Option<Entity<PhoneFiles>>,
}

impl PhoneFilesParts {
    /// This computer's home, as the phone's files say it, where WaOS gives the apps one.
    fn home(&self, app: &App) -> Option<ThisComputerHome> {
        (self.followed.as_ref()).map(|phone_files| phone_files.read(app).home())
    }
}

/// The phone's files reached through `access`, where WaOS reaches them only as the user allows,
/// the user told through `prompts` when they are off.
fn reach_phone_files(
    app: &mut App,
    access: Option<Rc<dyn PhoneFilesAccess>>,
    prompts: &WaosPrompts,
) -> PhoneFilesParts {
    let (on_request, followed) = (access.as_ref())
        .map(|access| phone_files_on_request(access.as_ref(), prompts.phone_files_off()))
        .unzip();
    let storage = (followed.as_ref()).map(|followed| followed.storage.root().to_owned());
    let followed = access
        .zip(followed)
        .map(|(access, followed)| follow_phone_files(app, access, followed));
    PhoneFilesParts {
        on_request,
        storage,
        followed,
    }
}

/// What Waft's platform gives the engine's shell and device, made before the engine and served
/// once it is.
struct WaftParts {
    clipboard: Option<Clipboard>,
    menus: Menus,
    file_dialogs: Option<FileDialogs>,
    opener: Option<Opener>,
    notifications: Option<Notifications>,
    media_players: Option<MediaPlayers>,
    media_assets: Option<MediaAssets>,
    image_codecs: Option<ImageCodecs>,
    video_decoders: Option<VideoDecoders>,
    cameras: Option<Cameras>,
}

impl WaftParts {
    /// What `app`'s platform has, its cameras where WaOS.app declares why it uses them.
    fn of(app: &App) -> WaftParts {
        let platform = app.platform();
        let platform = platform.as_ref();
        WaftParts {
            clipboard: Clipboard::of(platform),
            menus: Menus::of(platform),
            file_dialogs: FileDialogs::of(platform),
            opener: Opener::of(platform),
            notifications: Notifications::of(platform),
            media_players: MediaPlayers::of(platform),
            media_assets: MediaAssets::of(platform),
            image_codecs: ImageCodecs::of(platform),
            video_decoders: VideoDecoders::of(platform),
            cameras: CAMERA_USAGE_DECLARED
                .then(|| Cameras::of(platform))
                .flatten(),
        }
    }
}

/// What the desktop app made with the engine's shell and keeps: the apps' windows in WaOS's own
/// process and their prompts there, where the system's shell shows the prompts, the system's
/// shortcuts of the installed apps, what the system says of each app's notifications, the tabs
/// asked for, and what their users are asked now.
struct MadeWithTheShell {
    view_windows: Entity<ViewWindows>,
    prompt_windows: Rc<PromptWindows>,
    prompts: Option<AppPrompts>,
    shortcuts: Option<Rc<dyn SystemShortcuts>>,
    notification_permissions: (
        NotificationPermissions,
        UnboundedReceiver<NotificationPermissionReading>,
    ),
    tab_requests: ThreadBoundCalls<AppEntity<Tabs>>,
    /// What the programs' users are asked now, which the dev server tells; a phone has none.
    #[cfg_attr(mobile, expect(dead_code, reason = "the dev server's alone"))]
    asking: Arc<AskingNow>,
}

/// What the WaOS app builds the engine's shell with besides WaOS: where WaOS keeps its
/// files, Waft's parts, the indicator of who records, where each app's views go, what asks the
/// apps' users, and the phone's files, where a pick of This computer asks for them.
struct ShellParts<'a> {
    folders: &'a AppFolders,
    waft: &'a WaftParts,
    indicator: RecordingIndicator,
    policy: &'a PlacementPolicy,
    prompts: &'a Arc<WaosPrompts>,
    phone_files: Option<PhoneFilesPermission>,
    /// The screens, and each change of them.
    screens: watch::Receiver<Vec<Screen>>,
}

/// The engine's shell in the WaOS app, made from `parts` with `waos` in hand: the parts every
/// system takes from Waft (`shared_shell`), which this system's shell fills in where it differs,
/// with the apps' windows in WaOS's own process and their prompts there.
fn shell(
    app: &mut App,
    parts: ShellParts<'_>,
    waos: &WaOSHandle,
) -> Result<(Shell, MadeWithTheShell)> {
    let ShellParts {
        folders,
        waft,
        indicator,
        policy,
        prompts,
        phone_files,
        screens,
    } = parts;
    let faces = program_faces(waos, folders);
    let (own_windows, requests) = WaosWindows::new(faces.clone());
    let view_windows = listen_for_windows(app, requests);
    let prompt_windows = questions::prompt_windows(app, view_windows.clone(), faces);
    let (tabs, tab_requests) = DeckTabs::new();
    let views = Box::new(WindowManager {
        policy: policy.clone(),
        tabs: Box::new(tabs.clone()),
        windows: Box::new(own_windows),
    });
    let asking = AskingNow::new();
    let dialogs = Dialogs {
        prompts: Arc::clone(prompts),
        output_picker: prompts.output_picker(Arc::clone(&asking)),
        machine_picker: prompts.machine_picker(Arc::clone(&asking), phone_files.clone()),
    };
    let mut shell = shared_shell(app, waft, views, screens, indicator, dialogs, &asking)?;
    shell.system_permissions =
        phone_files.map(|phone_files| Box::new(phone_files) as Box<dyn ShellSystemPermissions>);
    let (notification_permissions, permission_readings) = NotificationPermissions::new();
    let shared = SharedParts {
        shell,
        policy: policy.clone(),
        tabs,
        asking: Arc::clone(&asking),
        folders,
        waos: waos.clone(),
        prompt_windows: Rc::clone(&prompt_windows),
        notification_permissions: notification_permissions.clone(),
    };
    let built = this_system::shell(app, shared);
    let made = MadeWithTheShell {
        view_windows,
        prompt_windows,
        prompts: built.prompts,
        shortcuts: built.shortcuts,
        notification_permissions: (notification_permissions, permission_readings),
        tab_requests,
        asking,
    };
    Ok((built.shell, made))
}

/// What asks the apps' users: their questions, and the pickers they pick a sound's output and a
/// machine with, on sheets put as their questions are.
struct Dialogs {
    prompts: Arc<WaosPrompts>,
    output_picker: WaosOutputPicker,
    machine_picker: WaosMachinePicker,
}

/// The engine's shell as every system has it: `views` its placement, `screens` its screens, `waft`'s parts, the dialogs,
/// `indicator` as its indicator of who records, WaOS.app declaring why it records, the file
/// dialogs noted in `asking`, Waft's vsync waiter as its screens' refreshes and Waft's compositor, where it has one, as the one apps' layers are made on; no menu bar and
/// no permissions of the system's, which a system's shell sets where it has them.
fn shared_shell(
    app: &App,
    waft: &WaftParts,
    views: Box<dyn ViewPlacement>,
    screens: watch::Receiver<Vec<Screen>>,
    indicator: RecordingIndicator,
    dialogs: Dialogs,
    asking: &Arc<AskingNow>,
) -> Result<Shell> {
    let waiter = app
        .platform()
        .vsync_waiter()
        .context("Waft's platform has no screen refreshes to pace programs by")?;

    let compositor = app
        .platform()
        .compositor()
        .map(|compositor| Box::new(WaftCompositor::new(compositor)) as Box<dyn ShellCompositor>);
    Ok(Shell {
        views,
        vsync: Box::new(WaftVsync::new(waiter)),
        screens,
        compositor,
        prompts: Box::new(dialogs.prompts),
        system_permissions: None,
        menu_bar: None,
        context_menus: waft.menus.context_menus(),
        tray_icons: waft.menus.tray_icons(),
        audio_output_picker: Some(Box::new(dialogs.output_picker)),
        // Wherever an app may record, with either device, which each declaration decides.
        recording_indicator: (MICROPHONE_USAGE_DECLARED || CAMERA_USAGE_DECLARED)
            .then(|| Box::new(indicator) as Box<dyn ShellRecordingIndicator>),
        file_dialogs: waft.file_dialogs.as_ref().map(|dialogs| {
            let (dialogs, asking) = (dialogs.shell(), Arc::clone(asking));
            Box::new(NotedFileDialogs { dialogs, asking }) as Box<dyn ShellFileDialogs>
        }),
        notifications: waft.notifications.as_ref().map(Notifications::shell),
        machine_picker: Some(Box::new(dialogs.machine_picker)),
    })
}

/// Listens for `waos` on the socket `waos-dev-protocol` names, serving it through `served`:
/// installing what it sends, launching an installed app and opening files with one, telling each
/// attach what `asking` says its app's user is asked, and taking computers on the network too
/// while `access` is on; and makes a quit ask every app running first, stopping the server and
/// shutting `waos`, the app's own, down once they agree. Not on a phone: `waos` reaches none yet,
/// and the system ends an app there without asking it.
#[cfg(desktop)]
fn listen_for_the_command(
    app: &mut App,
    waos: waft::Handle<WaOS>,
    served: WaOSHandle,
    asking: Arc<AskingNow>,
    access: DeveloperAccess,
) -> Result<()> {
    let socket = waos_dev_protocol::listener_path();
    let server = DevServer::start(served, asking, &socket, access)
        .with_context(|| format!("listening for waos at {}", socket.display()))?;
    tracing::info!(socket = %socket.display(), "WaOS listens for waos");
    quitting::ask_programs_before_quitting(app, waos, server);
    Ok(())
}

/// The container every app the user opens shows in, in WaOS shown in `place`: a window on a
/// desktop, a tab of the deck in a phone's place there; none where `apps_open_as_chosen`, on
/// Android and an iPad, where the user chooses.
fn system_container(place: LibraryPlace, apps_open_as_chosen: bool) -> Option<LaunchContainer> {
    if apps_open_as_chosen {
        return None;
    }
    match place {
        LibraryPlace::Launcher | LibraryPlace::ClosedLauncher => Some(LaunchContainer::Window),
        LibraryPlace::Phone => Some(LaunchContainer::Tab),
    }
}

/// The file of WaOS's own preferences among `folders`, where WaOS shown in `place` offers a
/// choice of its own: where `apps_open_as_chosen`, on Android and an iPad, the container apps open
/// in, and in a desktop's launcher, whether WaOS is kept in the Dock or the taskbar; none in a
/// phone's window on a desktop, nor on an iPhone.
fn own_preferences(
    place: LibraryPlace,
    folders: &AppFolders,
    apps_open_as_chosen: bool,
) -> Option<PreferencesFile> {
    let offers_a_choice = apps_open_as_chosen || place != LibraryPlace::Phone;
    offers_a_choice.then(|| PreferencesFile::at(folders.preferences.clone()))
}

/// A program opened from `library` that has windows of its own among `windows` brings its front
/// one forward, as its task comes forward on Android, with the activation token of the launch that
/// opened it, which a program with no window yet shows its next one with.
pub(crate) fn bring_opened_programs_forward(
    app: &mut App,
    library: &Entity<Library>,
    windows: &Entity<ViewWindows>,
) {
    let forward = windows.downgrade();
    app.subscribe(library, move |app, opened: &ProgramOpened| {
        if let Some(windows) = forward.upgrade() {
            let (id, token) = (opened.id.as_str(), opened.activation_token.clone());
            windows.update(app, |windows, cx| {
                windows.bring_forward_for_launch(id, token, cx);
            });
        }
    })
    .detach();
}

/// This computer's capabilities, its sound without the microphone where WaOS's bundle does not
/// say why it records, and its home the one `home` keeps, where WaOS gives it.
fn local_capabilities(home: Option<ThisComputerHome>) -> LocalCapabilities {
    let capabilities = if MICROPHONE_USAGE_DECLARED {
        LocalCapabilities::new()
    } else {
        LocalCapabilities::without_microphone()
    };
    match home {
        Some(home) => capabilities.with_home(Arc::new(move || home.get())),
        None => capabilities,
    }
}

/// Whether WaOS in `place` has one window, the deck's, where its apps open in tabs and their
/// questions show as dialogs: a phone's place, and any on Android and iOS, which have no desktop,
/// whose launcher WaOS is elsewhere.
pub(crate) fn in_one_window(place: LibraryPlace) -> bool {
    place == LibraryPlace::Phone || cfg!(mobile)
}

/// WaOS's own window, the library shown in it with the programs recording, in `place`: the
/// launcher's, shown from launch or closed, which hands the focus back to the programs' windows
/// among `view_windows`, or, where WaOS has one window, the deck, with its tabs, whose closing
/// stops a program in `waos`, the apps' questions and what WaOS says of the certificate that signs
/// their code over it, and the programs' windows the platform
/// gives WaOS kept among `view_windows`.
fn library_window(
    app: &mut App,
    #[cfg_attr(
        mobile,
        expect(
            unused_variables,
            reason = "Android and iOS have no launcher: one window is all"
        )
    )]
    place: LibraryPlace,
    (library, recordings, questions, native_code): (
        Entity<Library>,
        Entity<Recordings>,
        Entity<Questions>,
        Entity<NativeCode>,
    ),
    waos: WaOSHandle,
    (policy, tab_requests): (PlacementPolicy, ThreadBoundCalls<AppEntity<Tabs>>),
    view_windows: &Entity<ViewWindows>,
) -> LibraryWindow {
    #[cfg(desktop)]
    if !in_one_window(place) {
        let launcher = Launcher::new(app, &library, view_windows.clone());
        launcher.update(app, |launcher, cx| {
            if place == LibraryPlace::Launcher {
                launcher.summoned("WaOS started", cx);
            } else {
                launcher.started_closed(cx);
            }
        });
        WaosTray::follow(app, &library, &launcher);
        return launcher_window(&launcher, &library, &recordings);
    }
    let tabs = Tabs::listen(app, waos, policy, tab_requests);
    let deck = Deck {
        tabs,
        library,
        recordings,
        questions,
        native_code,
    };
    phone_deck(app, deck, view_windows)
}

/// The deck, its tabs the home, which is the library, and each program opened in it, laid out as
/// on a phone: in WaOS's implicit view, which the platform adds as a phone gives its app the
/// screen, or, where it adds none at the start, in a window of a phone's size it asks for, as
/// Waft's `run_app_with` does for an app's own view (`phone_window`). An app's
/// window Android restores from Recents, which no running app asked for, is `added_views`': a
/// first one starts its app again in `view_windows`, any other closing.
pub(crate) fn phone_deck(
    app: &mut App,
    deck: Deck,
    view_windows: &Entity<ViewWindows>,
) -> LibraryWindow {
    let Deck { library, tabs, .. } = deck.clone();
    library.update(app, |library, _| library.open_in(tabs.clone()));
    show_opened_programs_in_tabs(app, &library, &tabs);
    keep_library_with_the_home(app, &library, &tabs);
    let window = in_phone_window(app, deck.into_widget());
    follow_added_views(app, &library, &tabs, view_windows);
    window
}

/// A program opened from `library` that has a tab among `tabs` has the deck head to it, as its
/// windows come forward on a desktop, and one that does not, where programs open in tabs, gets
/// its tab at once, which says what WaOS answered the open.
fn show_opened_programs_in_tabs(app: &mut App, library: &Entity<Library>, tabs: &Entity<Tabs>) {
    let opened_in = tabs.downgrade();
    app.subscribe(library, move |app, opened: &ProgramOpened| {
        if let Some(tabs) = opened_in.upgrade() {
            tabs.update(app, |tabs, cx| tabs.program_opened(&opened.id, cx));
        }
    })
    .detach();
    let answered_in = tabs.downgrade();
    app.subscribe(library, move |app, answered: &OpenAnswered| {
        if let Some(tabs) = answered_in.upgrade() {
            let answer = answered.answer.clone();
            tabs.update(app, |tabs, cx| tabs.open_answered(&answered.id, answer, cx));
        }
    })
    .detach();
}

/// The faces of the programs `waos` has installed, with the identities of the installed ones where
/// a window is an app of its own, their icons for the system among `folders`.
fn program_faces(waos: &WaOSHandle, folders: &AppFolders) -> ProgramFaces {
    ProgramFaces::new(waos.clone(), this_system::app_identities(folders))
}

/// Whether WaOS was started with `WAOS_NATIVE_UNWIND_INFO=1` in its environment, asking for
/// programs compiled with what a native profiler or debugger needs to walk through their frames
/// (`Compiler::new`).
fn native_unwind_info_asked() -> bool {
    std::env::var_os("WAOS_NATIVE_UNWIND_INFO").is_some_and(|value| value == "1")
}
