# The parts, and who owns what

WaOS is built as an operating system is: a runtime that runs apps, services that each own one thing, and a desktop and a machine it is handed. This page says what each part is for and what it offers. A part does its own work only, so a change that gives a part another's work, or a new public call, shows here.

## WaOS

The whole: the services and the engine, started in order. As an operating system and its system calls. ([lib.rs](/crates/waos/src/lib.rs))

- **Everything outside asks `WaOS`, and nothing inside it:** the shell, the library, the dev server. Its calls are the things they do; a rule that spans services lives here.
- **Called by** the shell and the dev server. **Calls** its services and the engine.

```rust
WaOS::start(config, stores, device) -> Result<WaOS>
WaOS::set_shell(&self, shell)                    // once
WaOS::suspend(&self)                             // the system suspends WaOS
WaOS::resume(&self)
WaOS::request_exit(&self) -> AppExitResponse     // asks every app whether WaOS may quit
WaOS::shut_down(&self)

WaOS::apps(&self) -> WaOSApps
WaOS::packages(&self) -> WaOSPackages
WaOS::sources(&self) -> WaOSSources
WaOS::settings(&self) -> WaOSSettings
WaOS::activity(&self) -> WaOSActivity
```

Each group holds the calls of one domain. A call is a plain verb, and does not repeat its group's noun.

```rust
// what runs
WaOSApps::open(&self, app, configuration) -> Result<Opened, OpenError>
WaOSApps::stop(&self, app)
WaOSApps::running(&self)                         // the apps that run, and each change
WaOSApps::opening(&self)                         // the opens under way, each with its stage
WaOSApps::instance(&self, app) -> Option<AppInstance>
WaOSApps::output(&self, app)                     // what an app a developer launched writes, and how it ended

// what is installed
WaOSPackages::installed(&self) -> Vec<InstalledProgram>
WaOSPackages::get(&self, app) -> Option<InstalledProgram>
WaOSPackages::icon(&self, app)
WaOSPackages::changes(&self)
WaOSPackages::install_file(&self, package)
WaOSPackages::install_listed(&self, source, app) // downloads it, then installs it
WaOSPackages::install_development(&self, component)
WaOSPackages::holds_component(&self, app, sha256, length) // whether a development install holds this component, so it need not be sent
WaOSPackages::remove(&self, app)
WaOSPackages::installing(&self)                  // the installs under way
WaOSPackages::removing(&self)

// where apps come from
WaOSSources::list(&self)
WaOSSources::add(&self, source)
WaOSSources::remove(&self, source)
WaOSSources::read(&self, source)                 // what a source lists
WaOSSources::picture(&self, picture)

// what the user lets each app use
WaOSSettings::global(&self)
WaOSSettings::change_global(&self, change)
WaOSSettings::of(&self, app)
WaOSSettings::change(&self, app, change)
WaOSSettings::changes(&self)
WaOSSettings::asking(&self)                      // the questions being asked now
WaOSSettings::machines_offered(&self)
WaOSSettings::outputs_offered(&self)

// what each app did
WaOSActivity::days_of(&self, app) -> Vec<AuditDay>
```

- **Opening an app is one call, whoever opens it.** An app not installed is an error; one that runs is told the user opened it again; any other starts.
- *Today:* `start` is handed the shell too, as a function that builds it from `AppManagement`, with the questions, the machine's facts and the sound devices beside it; the shell's parts made there reach WaOS through that `AppManagement`. The shell sets the machine's facts through `WaOS` (`set_screens`, `set_locales` and four more), and reads where each app's views go from `WaOS::places`. An open says where the app shows (`OpenPlace`).

## The engine

Serves an app and the interface, and nothing else: it compiles, loads, runs and stops an app's code in its sandbox, passes each call of the interface to the part of the shell or the device that answers it, and freezes or stops an app when told. As a kernel and an app's runtime. ([engine.rs](/crates/waos-engine/src/engine.rs), [running](/crates/waos-engine/src/running/mod.rs))

- **It decides nothing about what runs,** and knows no other app, nor what is installed. An app that embeds one WaOS app needs the engine alone.
- **Called by** `WaOS`, or by an app that embeds it. **Calls** the shell and the device.

```rust
Engine::new(config, device) -> Result<Engine>
Engine::set_shell(&self, shell)                  // once
Engine::load(&self, component, code) -> Result<Program>
Engine::run(&self, program, environment) -> Result<AppInstance>

// one running app
AppInstance::freeze(&self)
AppInstance::unfreeze(&self)
AppInstance::stop(&self)
AppInstance::request_exit(&self) -> AppExitResponse
AppInstance::wait(&self) -> ExitStatus
AppInstance::open_requested(&self, request)
AppInstance::notification_activated(&self, activation)
AppInstance::active_uses(&self)                  // what it is doing: sound, a recording
```

- *Today:* the engine is made with its shell (`Engine::new(config, shell, platform)`). It decides when an app out of sight is frozen (`EngineConfig::freeze`), suspends and resumes every app, and answers an app's days. WaOS sets the machine's facts in it (`set_screens`, `set_locales` and four more). An instance has `ended`, which answers a `ProgramEnd`, and no `freeze` or `unfreeze`.

## The shell

The desktop or mobile environment WaOS is told: the window manager and the system's UI, as WindowServer, the Dock and Notification Center are, or Android's window manager and SystemUI. ([shell](/crates/waos-engine/src/shell/mod.rs))

- **Each part is an interface.** The system WaOS runs on fulfils it, or a WaOS app holding that role does.
- **With no shell, apps run as on a Linux with no desktop:** a part an app asks for is none, and a request for a view is `unsupported`.
- **The launcher is part of the shell, and WaOS never calls it:** the library, a click on the Dock, a shortcut. It calls `WaOS`.
- **Where an app shows is the shell's alone:** a window, a task, a tab.
- **Called by** the engine, and by permissions for its questions. **Calls** `WaOS`.

```rust
Shell {
    // window manager
    views: Box<dyn ViewPlacement>,               // an app asks for a view: a window is made, and shows it
    vsync: Box<dyn VsyncWaiter>,
    screens,                                     // the screens, and each change
    compositor: Option<Box<dyn Compositor>>,
    // the system's UI
    prompts: Box<dyn Prompts>,                   // the questions put to the user
    notifications: Option<Box<dyn Notifications>>,
    menu_bar: Option<Box<dyn MenuBar>>,
    context_menus: Option<Box<dyn ContextMenus>>,
    tray_icons: Option<Box<dyn TrayIcons>>,
    file_dialogs: Option<Box<dyn FileDialogs>>,
    audio_output_picker: Option<Box<dyn AudioOutputPicker>>,
    machine_picker: Option<Box<dyn MachinePicker>>,
    recording_indicator: Option<Box<dyn RecordingIndicator>>,
    system_permissions: Option<Box<dyn SystemPermissions>>,
}
```

- *Today:* `Shell` holds the device's parts too, each shared (`Arc`) and named with `Shell` before it; the questions are handed apart from it. The library decides where an app shows before it opens it.

## The device

The machine's hardware services and its settings, handed to WaOS as it starts, as CoreMediaIO, coreaudiod and the pasteboard server are, or Android's CameraService, AudioFlinger and ClipboardService. ([shell](/crates/waos-engine/src/shell/mod.rs))

- **Each hardware part lists the devices of one kind, and says when the list changes.** A camera plugged in joins the list; so can one on another machine, as an iPhone's joins a Mac's.
- **Called by** the engine. **Calls** nothing of WaOS.

```rust
Device {
    cameras: Option<Box<dyn Cameras>>,
    simulated_cameras: Option<Box<dyn Cameras>>,
    audio: Option<Box<dyn AudioDevices>>,
    image_codecs: Option<Box<dyn ImageCodecs>>,
    gpus: Option<Box<dyn Gpus>>,                 // each GPU's video decoders
    video_frame_readers: Option<Box<dyn VideoFrameReaders>>,
    media_players: Option<Box<dyn MediaPlayers>>,
    media_assets: Option<Box<dyn MediaAssets>>,
    clipboard: Option<Box<dyn Clipboard>>,
    opener: Option<Box<dyn Opener>>,
    fonts,                                       // the machine's installed fonts
    // settings, each with its changes
    locales,
    time_zone,
    brightness,                                  // light or dark
    caption_style,
}
```

- *Today:* the device has no type. Its parts are in `Shell`, its settings are `PlatformState`, and its sound devices and fonts are handed to each run. The sound devices do not say when their list changes.

## Inside WaOS

Each thing WaOS keeps has one owner, which keeps every rule about it. None is reached from outside.

- **The app instances** start, stop and freeze apps, at most one of each. They know nothing of windows. ([app_instances.rs](/crates/waos/src/app_instances.rs))
  - *Today:* the engine decides the freeze.
- **Packages** own what is installed, and every change to it. ([packages](/crates/waos-services/src/packages/mod.rs))
- **Permissions** own what the user lets each app use, and the questions being asked. ([permissions](/crates/waos-services/src/permissions/mod.rs))
- **App storage** owns each app's own folders. ([app_storage](/crates/waos-services/src/app_storage/mod.rs))
- **The activity record** owns what each app did. ([activity](/crates/waos-services/src/activity/mod.rs))
  - *Today:* the engine counts the day and hands it over.
- **Sources** own the app listings and their downloads. ([sources](/crates/waos-services/src/sources/mod.rs))
- **Inspection and an app's entries in the system** own nothing: they follow. ([inspection.rs](/crates/waos-capabilities/src/inspection.rs))
- **Removing an app** takes everything that is its. ([manager.rs](/crates/waos-services/src/packages/manager.rs))
- *Today:* all but the app instances are a crate of their own, `waos-services`.
