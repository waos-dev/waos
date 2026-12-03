# The parts, and who owns what

WaOS is built as an operating system is: a runtime that runs apps, services that each own one thing, and a desktop and a machine it is handed. This page says what each part is for and what it offers. A part does its own work only, so a change that gives a part another's work, or a new public call, shows here.

## WaOS

The whole: the services and the engine, started in order. As an operating system and its system calls. ([lib.rs](/crates/waos/src/lib.rs))

- **Everything outside asks `WaOS`, and nothing inside it:** the shell, the library, the dev server. Its calls are the things they do; a rule that spans services lives here.
- **No service calls another:** each is made over its own store, and a call of `WaOS` asks them in order, handing each what is another's (the version to run, an app's name). *Why:* two services that call each other need a lock order nobody sees: an open came to start the old version during an install. ([lib.rs](/crates/waos/src/lib.rs))
- **Called by** the shell and the dev server. **Calls** its services and the engine.
- **One owner keeps `WaOS` and shuts it down: the app's singleton, on every system, for the life of the process,** whose quit shuts it down once every app agrees; a test's fixture keeps its own. Everyone else holds a `WaOSHandle`, on any thread, which keeps no WaOS running: after the shut-down each call answers `ShutDown`. *Why:* a part that held WaOS itself kept a whole WaOS alive. ([quitting.rs](/apps/waos/src/state/quitting.rs))

```rust
WaOS::start(config, stores, device) -> Result<WaOS>
WaOS::set_shell(&self, shell)                    // once
WaOS::handle(&self) -> WaOSHandle
WaOS::shut_down(&self)                           // once or more: each resolves once WaOS has ended

WaOSHandle::suspend(&self)                       // the system suspends WaOS
WaOSHandle::resume(&self)
WaOSHandle::request_exit(&self) -> AppExitResponse // asks every app whether WaOS may quit

WaOSHandle::apps(&self) -> Result<WaOSApps, ShutDown>
WaOSHandle::packages(&self) -> Result<WaOSPackages, ShutDown>
WaOSHandle::sources(&self) -> Result<WaOSSources, ShutDown>
WaOSHandle::settings(&self) -> Result<WaOSSettings, ShutDown>
WaOSHandle::activity(&self) -> Result<WaOSActivity, ShutDown>
```

Each group holds the calls of one domain. A call is a plain verb, and does not repeat its group's noun.

```rust
// what runs
WaOSApps::open(&self, app, configuration) -> Result<Opened, OpenError>
WaOSApps::stop(&self, app)
WaOSApps::running(&self)                         // the apps that run, and each change
WaOSApps::opening(&self)                         // the opens under way, each with its stage
WaOSApps::instance(&self, app) -> Option<Process> // the process WaOS started as the app was opened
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

## The engine

Serves an app and the interface, and nothing else: it compiles, loads, runs and stops an app's code in its sandbox, passes each call of the interface to the part of the shell or the device that answers it, and freezes or stops an app when told. As a kernel and an app's runtime. ([engine.rs](/crates/waos-engine/src/engine.rs), [running](/crates/waos-engine/src/running/mod.rs))

- **It decides nothing about what runs,** and knows no other app, nor what is installed. An app that embeds one WaOS app needs the engine alone.
- **Called by** `WaOS`, or by an app that embeds it. **Calls** the shell, the device, and the audit log `WaOS` hands it.

```rust
Engine::new(config, device) -> Result<Engine>
Engine::set_shell(&self, shell)                  // once
Engine::load(&self, component, code) -> Result<Program>
Engine::run(&self, program, environment) -> Result<Process>
Engine::run_frozen(&self, program, environment) -> Result<Process> // frozen before its first instruction, as while WaOS is suspended
Engine::audio_outputs(&self) -> Vec<AudioOutput> // the device's sound outputs, for the settings
Engine::clock(&self) -> EngineClock             // real time or a test's; clock.interval(period).tick() waits in it

// one running process, which acts for the app the user opened: its tree's root
Process::freeze(&self)                           // the app's, until unfreeze or in sight; it runs while something keeps it running
Process::unfreeze(&self)
Process::lifecycle(&self) -> AppLifecycle       // its app's lifecycle state, how long it has held it and been out of sight
Process::work(&self) -> AppWork                 // what keeps its app running: its sound, a recording, a camera, a request to answer
Process::stop(&self)                             // ends it, its workers and the processes it started
Process::request_exit(&self) -> AppExitResponse
Process::wait(&self) -> ExitStatus               // the code it exited with, the signal that ended it, a failure, or stopped
Process::parent(&self) -> Option<&Process>       // none for the one WaOS started as the app was opened
Process::open_requested(&self, request)
Process::notification_activated(&self, activation)
Process::active_uses(&self)                      // what its app is doing: sound, a recording
```

- *Today:* the engine suspends and resumes every app, and answers an app's days.

## The shell

The desktop or mobile environment WaOS is told: the window manager and the system's UI, as WindowServer, the Dock and Notification Center are, or Android's window manager and SystemUI. ([shell](/crates/waos-engine/src/shell/mod.rs))

- **Each part is an interface.** The system WaOS runs on fulfils it, or a WaOS app holding that role does.
- **With no shell, apps run as on a Linux with no desktop:** a part an app asks for is none, and a request for a view is `unsupported`. The engine holds `Shell::default()`, such a shell, until it is handed one. ([shell](/crates/waos-engine/src/shell/mod.rs))
- **The launcher is part of the shell, and WaOS never calls it:** the library, a click on the Dock, a shortcut. It calls `WaOS`.
- **Where an app shows is the shell's alone:** a window, a task, a tab.
- **Called by** the engine, and by permissions for its questions. **Calls** `WaOS`.

```rust
Shell {
    // window manager
    views: Box<dyn ViewPlacement>,               // an app asks for a view: a window is made, and shows it
    vsync: Box<dyn VsyncWaiter>,
    screens,                                     // the screens, and each change
    compositor: Option<Box<dyn ShellCompositor>>,
    // the system's UI
    prompts: Box<dyn Prompts>,                   // the questions put to the user
    notifications: Option<Box<dyn ShellNotifications>>,
    menu_bar: Option<Box<dyn ShellMenuBar>>,
    context_menus: Option<Box<dyn ShellContextMenus>>,
    tray_icons: Option<Box<dyn ShellTrayIcons>>,
    file_dialogs: Option<Box<dyn ShellFileDialogs>>,
    audio_output_picker: Option<Box<dyn ShellAudioOutputPicker>>,
    machine_picker: Option<Box<dyn ShellMachinePicker>>,
    recording_indicator: Option<Box<dyn ShellRecordingIndicator>>,
    system_permissions: Option<Box<dyn ShellSystemPermissions>>,
}
```

## The device

The machine's hardware services and its settings, handed to WaOS as it starts, as CoreMediaIO, coreaudiod and the pasteboard server are, or Android's CameraService, AudioFlinger and ClipboardService. ([device.rs](/crates/waos-engine/src/device.rs))

- **Each hardware part lists the devices of one kind, and says when the list changes.** A camera plugged in joins the list; so can one on another machine, as an iPhone's joins a Mac's.
- **Called by** the engine. **Calls** nothing of WaOS.

```rust
Device {
    cameras: Option<Box<dyn DeviceCameras>>,
    simulated_cameras: Option<Box<dyn DeviceCameras>>,
    audio: Option<Box<dyn AudioDevices>>,
    image_codecs: Option<Box<dyn DeviceImageCodecs>>,
    gpus: Option<Box<dyn DeviceGpus>>,           // each GPU's video decoders
    video_frame_readers: Option<Box<dyn DeviceVideoFrameReaders>>,
    media_players: Option<Box<dyn DeviceMediaPlayers>>,
    media_assets: Option<Box<dyn DeviceMediaAssets>>,
    clipboard: Option<Box<dyn DeviceClipboard>>,
    opener: Option<Box<dyn DeviceOpener>>,
    fonts: Option<Box<dyn FontManager>>,         // the machine's installed fonts
    // settings, each with its changes
    locales,
    time_zone,
    brightness,                                  // light or dark
    caption_style,
}
```

- *Today:* the sound devices do not say when their list changes.

## Inside WaOS

Each thing WaOS keeps has one owner, which keeps every rule about it. None is reached from outside.

- **The app instances** start, stop and freeze apps, at most one of each, and only its latest install: a start of an install older than a change they were told of is refused. They know nothing of windows, nor of what is installed. ([app_instances.rs](/crates/waos/src/app_instances.rs))
- **An app out of sight long enough, with nothing keeping it running, is frozen,** by the policy the app instances are handed: on a phone ten seconds after it is hidden, and three after WaOS is suspended; on a desktop, where no system suspends WaOS, never. Where the policy gives no grace period, one started while WaOS is suspended is frozen before its first instruction. ([freeze_policy.rs](/crates/waos/src/app_instances/freeze_policy.rs), [the app's](/apps/waos/src/os/freeze_policy.rs))
- **Packages** own what is installed, and every change to it, each numbered; and which commands are installed, each a name an installed app declares, which every process sees in `/bin`. ([packages](/crates/waos/src/services/packages/mod.rs))
- **Permissions** own what the user lets each app use, and the questions being asked. ([permissions](/crates/waos/src/services/permissions/mod.rs))
- **App storage** owns each app's own folders. ([app_storage](/crates/waos/src/services/app_storage/mod.rs))
- **The activity record** owns what each app did; whose days are kept (an app installed, and recorded) is `WaOS`'s rule, handed to it with each call. ([activity](/crates/waos/src/services/activity/mod.rs))
  - *Today:* the engine counts the day and hands it over.
- **Sources** own the app listings and their downloads. ([sources](/crates/waos/src/services/sources/mod.rs))
- **Inspection and an app's entries in the system** own nothing: they follow. ([inspection.rs](/crates/waos-capabilities/src/inspection.rs))
- **Installing an app** stops the version that runs, once the new one is in place. **Removing an app** stops it, asks each owner to forget it (its own folders, its settings, its days), and takes it out of the record last, so a removal cut short leaves it installed, to remove again; nothing starts it in between. ([waos_packages.rs](/crates/waos/src/waos_packages.rs))
