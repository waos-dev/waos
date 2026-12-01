//! The engine an app embeds: one wasmtime engine every program runs on, set up for components
//! with their async ABI, fuel and an epoch tick; one GPU instance every program draws on; the
//! device it asks, handed as it starts, and the shell, an empty one until it is handed once after,
//! with how the apps' pictures reach its compositor (`compositor_config`), whose reports of their
//! changes it follows (`reports`); the programs running, for what WaOS's suspending and resuming
//! and a screen's refresh do to all of them; and the public API that loads and runs programs.
//!
//! The invariants: a run keeps the shell it started with, and what was chosen from that shell is
//! set before the shell is, and read after it, so every part a run uses comes from one shell. Code
//! compiled ahead of time loads only into an engine of the same wasmtime and the same settings. wasmtime checks most of them at every load, but not native unwind
//! information, so a code folder names each file after the engine's settings too
//! (`code_folder`): a setting changed here names other files, and each program is compiled again
//! at its next load.

use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use anyhow::{Context as _, Result, ensure};
use futures::FutureExt;
use futures::future::join_all;
use waos_capabilities::{AudioOutput, AuditDay, AuditLog, ProgramEnvironment};
use wasmtime::{Config, WasmBacktraceDetails};

use crate::access::Days;
use crate::caption_settings::CaptionSettings;
use crate::clipboard::PlatformClipboard;
use crate::code_folder;
use crate::compiler::Compiler;
use crate::compositor_config::CompositorConfig;
use crate::device::Device;
use crate::engine_time::{EngineClock, EngineTime};
use crate::gpu::{self, GpuInstance};
use crate::menus::MenuPlaces;
use crate::network::HttpProxy;
use crate::part::DevicePart;
use crate::part::ShellPart;
use crate::program::Program;
use crate::reports::{self, Followers, Reports};
use crate::running::{AppInstance, HeldProgram, Hold, ProgramStart, Programs};
use crate::screens::Screens;
use crate::shell::{GpuId, Shell};
use crate::source_lines::ComponentFile;
use crate::system::SystemSettings;
use crate::temporary_folders::TemporaryFolders;
use crate::views::ScreenRefreshes;

/// What programs' pictures are kept in on Linux, chosen once as the engine starts from what the
/// shell's compositor shows (`os::buffer_kind`). Every other system has GPU memory alone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BufferKind {
    /// GPU memory the compositor imports, which a program draws into: no copy. On the GPU the
    /// compositor shows from, where it names one, as memory shared by handle opens only there; a
    /// buffer a program allocates is on its device's GPU instead (`hardware_buffers::host`).
    GpuMemory(Option<GpuId>),
    /// Memory the CPU reads: a program draws on its device, and each frame is read back into it.
    /// Where the compositor imports nothing the engine's GPU makes, and where there is no
    /// compositor, as in a headless WaOS, whose pictures only screenshots read.
    #[cfg_attr(
        all(not(target_os = "linux"), not(test)),
        expect(dead_code, reason = "Linux's alone")
    )]
    SharedMemory,
}

/// How the engine is set up.
#[derive(Clone)]
pub struct EngineConfig {
    /// What compiles programs' code, which the engine maps: made first, so whatever compiles apps
    /// at their install is handed it before the engine is made.
    pub compiler: Compiler,
    /// Which proxy programs' HTTP goes through: the system's, as an app sends, or none, as the
    /// tests send, so what they reach does not depend on the machine's settings.
    pub http_proxy: HttpProxy,
    /// What moves the engine's time, which a view's hide and show, its spare hardware buffers and
    /// whatever runs at its ticks are timed by: its own thread every 100 ms, as an app has it, or
    /// a test.
    pub time: EngineTime,
    /// Where each running program's `/tmp` is made, a folder of its own, removed once it ends: a
    /// folder of the app's own among its caches, on the volume of the programs' `/data`, so a file
    /// renamed from one into the other is one rename. One the engine starts on is cleared of what
    /// a crash left there.
    pub temporary_folders: PathBuf,
    /// Where each program's audit summary is kept, day by day: the store, for the WaOS app;
    /// nowhere for an engine given none, as the tests' are.
    pub audit: Option<Arc<dyn AuditLog>>,
}

/// The engine: runs programs and serves `wasdk:platform` and `wasdk:media` to them.
pub struct Engine {
    engine: Arc<wasmtime::Engine>,
    compiler: Compiler,
    gpu: GpuInstance,
    /// The shell, once it is handed one; before, an empty one (`no_shell`), as on a Linux with no
    /// desktop. A run keeps the one it started with for its life.
    shell: OnceLock<Arc<Shell>>,
    no_shell: Arc<Shell>,
    /// How the apps' pictures reach the shell's compositor, chosen as the shell is handed, and
    /// set before it, so a run that has the shell has its configuration; before, none's.
    compositor: OnceLock<CompositorConfig>,
    no_compositor: CompositorConfig,
    /// The screens' refreshes, which every program's frames wait on, asked of the shell once it
    /// is handed.
    refreshes: ScreenRefreshes,
    /// The thread following the screens the shell reports, once it is handed.
    _shell_reports: OnceLock<Reports>,
    /// The device, kept once and reached through by every program.
    device: Arc<Device>,
    /// The screens, none until the shell says which it has.
    screens: Screens,
    settings: SystemSettings,
    caption_settings: Option<CaptionSettings>,
    clipboard: PlatformClipboard,
    /// The thread following what the device reports of its changes, which ends with the engine.
    _reports: Reports,
    /// Where each program's `/tmp` is made.
    temporary_folders: Arc<TemporaryFolders>,
    /// The days of what each program did, counted in memory and kept by their writer, where the
    /// engine keeps them.
    days: Option<Days>,
    http_proxy: HttpProxy,
    /// The engine's time, which every program's lifecycle and hardware buffers read.
    clock: EngineClock,
    programs: Programs,
}

impl Engine {
    /// An engine over `device`, with no shell until it is handed one ([`set_shell`]): until
    /// then a program runs as on a Linux with no desktop, every part of the shell it asks for
    /// none and every view it asks for unsupported. Its time ticks for as long as it lives, as
    /// `config.time` moves it.
    ///
    /// [`set_shell`]: Engine::set_shell
    pub fn new(config: EngineConfig, device: Device) -> Result<Engine> {
        let device = Arc::new(device);
        let temporary_folders = Arc::new(TemporaryFolders::new(config.temporary_folders)?);
        let engine = Arc::clone(config.compiler.engine());
        let compiler = config.compiler;
        let programs = Programs::default();
        let clock = config.time.start(&engine)?;
        let gpu = gpu::instance();
        let screens = Screens::new(Vec::new());
        let settings = SystemSettings::new(
            *device.brightness.borrow(),
            device.locales.borrow().clone(),
            device.time_zone.borrow().clone(),
        );
        let caption_settings = (device.caption_style.as_ref())
            .map(|style| CaptionSettings::new(style.borrow().clone()));
        let clipboard = PlatformClipboard::new(DevicePart::of(&device, |device| {
            device.clipboard.as_deref()
        }));
        let followers = Followers {
            settings: settings.clone(),
            caption_settings: caption_settings.clone(),
            clipboard: clipboard.clone(),
        };
        let reports = reports::follow_device(&device, followers)?;
        let days = config
            .audit
            .map(Days::new)
            .transpose()
            .context("the thread that keeps the programs' days")?;
        Ok(Engine {
            engine,
            compiler,
            shell: OnceLock::new(),
            no_shell: Arc::new(Shell::default()),
            compositor: OnceLock::new(),
            no_compositor: CompositorConfig::none(&gpu),
            refreshes: ScreenRefreshes::new(screens.clone(), programs.clone()),
            _shell_reports: OnceLock::new(),
            gpu,
            clipboard,
            _reports: reports,
            device,
            screens,
            settings,
            caption_settings,
            temporary_folders,
            days,
            http_proxy: config.http_proxy,
            clock,
            programs,
        })
    }

    /// Hands the engine its shell, once: every program started from now on reaches it, and one
    /// started before runs on with none. The shell may be shared with whoever else answers to it,
    /// as WaOS's permissions ask the user through its prompts. An error where the engine has a
    /// shell already, which it keeps.
    pub fn set_shell(&self, shell: impl Into<Arc<Shell>>) -> Result<()> {
        let shell = shell.into();
        let already = || anyhow::anyhow!("the engine has a shell already");
        ensure!(self.shell.get().is_none(), already());
        (self.compositor)
            .set(CompositorConfig::of(&shell, &self.gpu))
            .map_err(|_| already())?;
        let reports = reports::follow_shell(&shell, self.screens.clone())?;
        let _ = self._shell_reports.set(reports);
        if let Some(vsync) = ShellPart::of(&shell, |shell| Some(&*shell.vsync)) {
            self.refreshes.told_by(vsync);
        }
        // Last, so a run that has the shell has all that was chosen from it.
        self.shell.set(shell).map_err(|_| already())
    }

    /// The shell a program started now runs with: the engine's, or an empty one before it has
    /// one.
    fn shell(&self) -> &Arc<Shell> {
        self.shell.get().unwrap_or(&self.no_shell)
    }

    /// How the pictures of a program on the shell read just before reach its compositor.
    fn compositor_config(&self) -> &CompositorConfig {
        self.compositor.get().unwrap_or(&self.no_compositor)
    }

    /// The outputs the device's sound devices offer, as a picker shows them; none without sound
    /// devices.
    pub fn audio_outputs(&self) -> Vec<AudioOutput> {
        (self.device.audio.as_ref())
            .map(|devices| devices.outputs())
            .unwrap_or_default()
    }

    /// The compiler it was made with, whose code it maps.
    pub fn compiler(&self) -> &Compiler {
        &self.compiler
    }

    /// The program at `component`, mapped from its code in `code`, compiled there first when this
    /// engine's is not; blocks while compiling, so call it off the main thread.
    ///
    /// The caller's contract, which the code mapped is trusted on: `code` is a folder of the
    /// caller's own that only the engine writes in, and it belongs to `component` alone, whose
    /// file never changes once compiled. A component that may change, as a program being built
    /// does, gets a code folder named by its content.
    pub fn load(&self, component: &Path, code: &Path) -> Result<Program> {
        let file = ComponentFile::at(component);
        let compiled = code_folder::load(&self.engine, component, code)?;
        Ok(Program::new(compiled, name_of(component), file))
    }

    /// The days kept of what the program `name` did, newest first, today's as counted now in
    /// place of the one kept; none where the engine keeps no days. Reads the kept days from the
    /// engine's audit log.
    pub fn days_of(&self, name: &str) -> Vec<AuditDay> {
        self.days
            .as_ref()
            .map(|days| days.days_of(name))
            .unwrap_or_default()
    }

    /// Keeps every program's day as counted now, after each day the writer was asked to keep
    /// before, and returns once they are kept: an app calls it as it quits, after its programs
    /// end, since a process ended without unwinding never drops the engine. Writes files, so
    /// call it off the main thread.
    pub fn keep_every_day(&self) {
        if let Some(days) = &self.days {
            days.keep_all();
        }
    }

    /// Starts `program` on a thread of its own, with `environment` as its capabilities and a
    /// `/tmp` of its own. It has no view until it asks for one, and every request goes to the
    /// shell's placement.
    pub fn run(&self, program: &Program, environment: ProgramEnvironment) -> Result<AppInstance> {
        self.start(program, environment, None, false)
    }

    /// Starts `program` as [`run`](Self::run) does, frozen before its first instruction where it
    /// starts out of sight, as one started while WaOS is suspended does: none of its code runs
    /// until it is unfrozen, or comes in sight. What whoever decides the apps' freeze starts an
    /// app with while it freezes the others.
    pub fn run_frozen(
        &self,
        program: &Program,
        environment: ProgramEnvironment,
    ) -> Result<AppInstance> {
        self.start(program, environment, None, true)
    }

    /// Starts `program` as [`run`](Self::run) does, but held before its first instruction until the
    /// [`HeldProgram`] answered is dropped, so whoever listens to it once [`HeldProgram::linked`]
    /// resolves hears it from its start.
    pub fn run_held(
        &self,
        program: &Program,
        environment: ProgramEnvironment,
    ) -> Result<(AppInstance, HeldProgram)> {
        let (held, hold) = crate::running::hold();
        let running = self.start(program, environment, Some(hold), false)?;
        Ok((running, held))
    }

    fn start(
        &self,
        program: &Program,
        environment: ProgramEnvironment,
        hold: Option<Hold>,
        frozen: bool,
    ) -> Result<AppInstance> {
        ensure!(
            wasmtime::Engine::same(&self.engine, program.component().engine()),
            "{} was loaded by another engine",
            program.name()
        );
        let temporary = self.temporary_folders.make(program.name());
        let shell = Arc::clone(self.shell());
        let compositor = self.compositor_config();
        let start = ProgramStart {
            engine: wasmtime::Engine::clone(&self.engine),
            gpu: Arc::clone(&self.gpu),
            hardware_buffers: compositor.hardware_buffers,
            programs_adapter: compositor.programs_adapter,
            screenshots: Arc::clone(&compositor.screenshots),
            component: program.component().clone(),
            name: program.name().to_owned(),
            file: program.file().clone(),
            compositor: compositor.compositor(&shell),
            menus: MenuPlaces::of(&shell),
            shell,
            device: Arc::clone(&self.device),
            screens: self.screens.clone(),
            refreshes: self.refreshes.clone(),
            settings: self.settings.clone(),
            caption_settings: self.caption_settings.clone(),
            clipboard: self.clipboard.clone(),
            environment,
            temporary_folder: temporary.as_ref().map(|folder| folder.path().to_owned()),
            days: self.days.clone(),
            http_proxy: self.http_proxy,
            clock: self.clock.clone(),
            programs: self.programs.clone(),
            view_layers: Arc::default(),
            hold,
            frozen,
        };
        AppInstance::start(start, temporary)
    }

    /// The system suspended WaOS (iOS's `didEnterBackground`, Android's `ProcessLifecycleOwner`
    /// `ON_STOP`): every program is `paused` and draws nothing from now; one started before WaOS
    /// resumes starts so. Resolves once no GPU work of any program is in flight, which the shell
    /// awaits before it lets the system suspend WaOS: iOS refuses GPU work from a suspended app.
    /// Whoever decides the programs' freeze freezes them ([`AppInstance::freeze`]).
    pub fn suspend(&self) -> impl Future<Output = ()> + Send + 'static + use<> {
        let gpu_work_done = self.programs.suspend();
        join_all(gpu_work_done).map(|_: Vec<()>| ())
    }

    /// The system resumed WaOS: every program is back in the state its views give.
    pub fn resume(&self) {
        self.programs.resume();
    }

    /// The engine's clock: real time, or the time a test moves (`EngineTime`), which what is
    /// decided by how long a program has been out of sight waits on.
    pub fn clock(&self) -> EngineClock {
        self.clock.clone()
    }
}

impl Drop for Engine {
    /// The engine goes once every day is kept, so nothing counted is lost with it.
    fn drop(&mut self) {
        self.keep_every_day();
    }
}

/// Components with their async ABI, fuel and an epoch tick for what a program costs and for
/// freezing it, backtraces without wasmtime's details, and native unwind information where
/// `native_unwind_info` asks for it. Cranelift compiles programs for this system's engine
/// ([`compile_for_this_system`]). A program's trap is caught on macOS by a signal handler on its
/// own thread, as on every other Unix; on iOS by wasmtime's Mach exception thread, through
/// exception ports on each thread that runs a program, which iOS asks before the task-wide ports
/// of an attached debugger, so a trap never stops in the debugger.
///
/// The invariant: every engine in the process is made from this config, since wasmtime installs
/// its trap handler once, at the first engine, and refuses an engine that asks for another.
pub(crate) fn engine_config(native_unwind_info: bool) -> Config {
    let mut config = Config::new();
    compile_for_this_system(&mut config);
    // On macOS wasmtime's Mach exception thread lets a trap end the whole process when a caught
    // signal, such as a child's `SIGCHLD`, interrupts its read of the trapping thread's registers.
    // iOS's sandbox lets an app start no child process.
    config.macos_use_mach_ports(cfg!(target_os = "ios"));
    config.wasm_component_model(true);
    config.wasm_component_model_async(true);
    // A program's `std::thread`s, the component model's cooperative threads: they take turns on the
    // program's one thread, so threaded crates run, never faster.
    config.wasm_component_model_threading(true);
    config.consume_fuel(true);
    // How a program's fuel gets read: a tick interrupts it wherever it is, which is the one
    // moment wasmtime lets the engine look into a running store.
    config.epoch_interruption(true);
    // A backtrace names each frame by its function alone: wasmtime's details would read the
    // program's DWARF at every unwind, a stop's among them. A program that fails has its frames'
    // files and lines read then (`source_lines`). Part of the code file's name, as every setting.
    config.wasm_backtrace_details(WasmBacktraceDetails::Disable);
    // Windows walks every frame with it to handle an exception, so wasmtime refuses it off there.
    config.native_unwind_info(native_unwind_info || cfg!(windows));
    config
}

/// iOS runs code an app did not sign only from pages an attached debugger prepares, and from iOS
/// 26 never from a page that was writable: what its emulators call JIT. While a debugger is
/// attached when the engine is made, StikDebug running its `universal.js`, programs are compiled
/// to this machine's own code, which `os::DebuggerCodeMemory` moves onto pages the debugger
/// prepares; without one, to Pulley's bytecode, which wasmtime's interpreter runs, many times
/// slower. A code folder keeps a file of each, so a start with a debugger and one without each
/// find their own. The simulator always runs Pulley, though it would map Cranelift's code, so that
/// it fails where an iPhone would.
///
/// Native code traps as on macOS, by faults wasmtime catches (`engine_config`'s Mach ports),
/// rather than by a call into the runtime at every check, which made Zed's code 830 MB against
/// 416 MB and its compile peak at 6.1 GB against 3.4 GB. Pulley checks every access itself. Either
/// way a program's memory reserves only what it holds and room to grow, not wasmtime's 64-bit
/// 4 GiB, which spares the bounds checks: iOS gives an app a few gigabytes of address space in
/// all, so the second program's 4 GiB failed to map.
#[cfg(all(target_os = "ios", not(target_abi = "sim")))]
fn compile_for_this_system(config: &mut Config) {
    tracing::info!(
        "iOS lets WaOS allocate {:.1} GB more",
        crate::os::available_memory() as f64 / f64::from(1 << 30)
    );
    let debugger_attached = crate::os::is_debugger_attached();
    compile_for_ios(config, debugger_attached);
    if debugger_attached {
        config.with_custom_code_memory(Some(Arc::new(crate::os::DebuggerCodeMemory)));
    }
}

/// The simulator is held to an iPhone's rule without a debugger: Pulley.
#[cfg(all(target_os = "ios", target_abi = "sim"))]
fn compile_for_this_system(config: &mut Config) {
    compile_for_ios(config, false);
}

/// Elsewhere programs are compiled to this machine's own code, Cranelift's default.
#[cfg(not(target_os = "ios"))]
fn compile_for_this_system(_config: &mut Config) {}

/// [`compile_for_this_system`] on iOS, with a debugger attached or not.
#[cfg(any(target_os = "ios", test))]
fn compile_for_ios(config: &mut Config, debugger_attached: bool) {
    match ios_target(debugger_attached) {
        Some(target) => {
            config
                .target(target)
                .expect("the iOS target is one wasmtime names");
            config.signals_based_traps(false);
            tracing::info!(
                "programs run on Pulley, wasmtime's interpreter: no debugger is attached"
            );
        }
        None => {
            tracing::info!("programs run as native code, on pages the attached debugger prepares")
        }
    }
    config.memory_reservation(0);
    // Room for a memory to grow before it is moved and copied; a move per 256 MiB grown keeps
    // copies rare, and a dozen programs still fit in iOS's address space.
    config.memory_reservation_for_growth(256 << 20);
}

/// The target iOS's programs are compiled to: Pulley's, unless a debugger is attached, when it is
/// this machine's own (`None`, Cranelift's default).
#[cfg(any(target_os = "ios", test))]
fn ios_target(debugger_attached: bool) -> Option<&'static str> {
    (!debugger_attached).then_some("pulley64")
}

/// What names the component at `path`: its file's name without the extension.
fn name_of(path: &Path) -> String {
    path.file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

/// The choice of what iOS's programs are compiled to, and the native code an iPad with a debugger
/// attached runs, compiled here for this machine.
#[cfg(test)]
mod ios_compile_tests {
    use wasmtime::{Engine, Instance, Module, Store, Trap};

    use super::*;

    #[test]
    fn ios_compiles_to_pulley_unless_a_debugger_is_attached() {
        assert_eq!(ios_target(false), Some("pulley64"));
        assert_eq!(ios_target(true), None);
    }

    #[test]
    fn ios_with_a_debugger_attached_traps_an_access_out_of_bounds() {
        let mut config = Config::new();
        compile_for_ios(&mut config, true);
        // The trap handler this test process's other engines installed: wasmtime has one.
        config.macos_use_mach_ports(cfg!(target_os = "ios"));
        let engine = Engine::new(&config).unwrap();
        let module = Module::new(
            &engine,
            r#"(module
                (memory 1)
                (func (export "read_past_the_end") (result i32)
                    (i32.load (i32.const 65536))))"#,
        )
        .unwrap();
        let mut store = Store::new(&engine, ());
        let instance = Instance::new(&mut store, &module, &[]).unwrap();
        let read_past_the_end = instance
            .get_typed_func::<(), i32>(&mut store, "read_past_the_end")
            .unwrap();

        let error = read_past_the_end.call(&mut store, ()).unwrap_err();

        assert!(!engine.is_pulley());
        assert_eq!(error.downcast_ref::<Trap>(), Some(&Trap::MemoryOutOfBounds));
    }
}

/// A program stopped gives every GPU object it held back, measured on macOS as the experiment
/// measured it: wgpu-core's registries, read from inside the crate, and Metal's count of what is
/// allocated on the device. The program is `examples/triangle`, built by the test programs'
/// crate, on a shell of this module's whose screen refreshes as soon as it is asked and which
/// releases each hardware buffer as it is presented.
#[cfg(all(test, target_os = "macos"))]
mod tests {
    use std::sync::{Condvar, Mutex};
    use std::thread;
    use std::time::{Duration, Instant};

    use futures::executor::block_on;
    use objc2::rc::Retained;
    use objc2::runtime::ProtocolObject;
    use objc2_metal::MTLDevice;

    use super::*;
    use crate::bindings::wasdk::platform::screens::ScreenId;
    use crate::bindings::wasdk::platform::views::{
        Cursor, Insets, Metrics, Placement, ViewError, ViewFocusDirection, ViewFocusState,
    };
    use crate::lifecycle::Presence;
    use crate::running::ExitStatus;
    use crate::shell::OnRefresh;
    use crate::shell::{
        HardwareBuffer, PlacedView, ShellCompositionLayer, ShellView, ViewPlacement, ViewRequest,
        VsyncWaiter,
    };

    /// How long a program may take to draw its first frames.
    const DRAWING_TIMEOUT: Duration = Duration::from_secs(60);

    /// How long what a program held may take to go once it has ended: a frame still on the GPU
    /// is waited for first.
    const RELEASE_TIMEOUT: Duration = Duration::from_secs(5);

    /// The one screen the shell's views are on.
    const SCREEN: ScreenId = 1;

    /// How long after it is asked the shell's screen refreshes.
    const REFRESH_INTERVAL: Duration = Duration::from_millis(1);

    /// A shell whose screen refreshes a moment after it is asked, on a thread of its own, which
    /// counts the frames presented and releases each hardware buffer at once, and gives no view on
    /// request.
    #[derive(Default)]
    struct Refreshing {
        presents: Mutex<usize>,
        /// Told at each present.
        presented: Condvar,
    }

    impl Refreshing {
        fn presents(&self) -> usize {
            *self.presents.lock().unwrap()
        }

        fn wait_for_presents(&self, count: usize) {
            let (_presents, waited) = self
                .presented
                .wait_timeout_while(self.presents.lock().unwrap(), DRAWING_TIMEOUT, |presents| {
                    *presents < count
                })
                .unwrap();
            assert!(!waited.timed_out(), "{count} frames were never presented");
        }
    }

    impl ShellView for Refreshing {
        fn present(
            &self,
            _hardware_buffer: HardwareBuffer,
            _layers: Vec<(Arc<dyn ShellCompositionLayer>, Placement)>,
            _opaque: bool,
            released: Box<dyn FnOnce() + Send + Sync>,
        ) {
            *self.presents.lock().unwrap() += 1;
            self.presented.notify_all();
            released();
        }

        fn set_cursor(&self, _cursor: Cursor) {}

        fn request_focus_change(&self, _state: ViewFocusState, _direction: ViewFocusDirection) {}

        fn set_handles_back(&self, _handles: bool) {}
    }

    impl VsyncWaiter for Refreshing {
        fn next_vsync(&self, _screen: ScreenId, on_refresh: OnRefresh) {
            thread::spawn(move || {
                thread::sleep(REFRESH_INTERVAL);
                let now = Instant::now();
                on_refresh(now, now + REFRESH_INTERVAL);
            });
        }
    }

    /// Where the views go on `Refreshing`: each request answered at once with a view of its own.
    struct PlacedOn(Arc<Refreshing>);

    impl ViewPlacement for PlacedOn {
        fn view_requested(
            &self,
            program: &AppInstance,
            request: ViewRequest,
        ) -> Result<(), ViewError> {
            program.add_view(request.id, placed_view(&self.0));
            Ok(())
        }
    }

    /// An engine over `shell`, which `shell` reports its refreshes to.
    fn engine(shell: &Arc<Refreshing>) -> Arc<Engine> {
        let config = EngineConfig {
            compiler: Compiler::new(false).unwrap(),
            http_proxy: HttpProxy::None,
            time: EngineTime::Real,
            temporary_folders: std::env::temp_dir().join("waos-tests"),
            audit: None,
        };
        let shell_parts = Shell {
            views: Box::new(PlacedOn(Arc::clone(shell))),
            vsync: Box::new(Arc::clone(shell)),
            screens: tokio::sync::watch::channel(Vec::new()).1,
            compositor: None,
            prompts: Box::new(crate::NoPrompts),
            system_permissions: None,
            menu_bar: None,
            context_menus: None,
            tray_icons: None,
            audio_output_picker: None,
            recording_indicator: None,
            file_dialogs: None,
            notifications: None,
            machine_picker: None,
        };
        let engine = Engine::new(config, Device::default()).expect("an engine");
        engine
            .set_shell(shell_parts)
            .expect("the engine's one shell");
        Arc::new(engine)
    }

    /// A view of 1600 by 1000 pixels on `shell`, on its screen, in sight and focused.
    fn placed_view(shell: &Arc<Refreshing>) -> PlacedView {
        let none = Insets {
            left: 0.0,
            top: 0.0,
            right: 0.0,
            bottom: 0.0,
        };
        PlacedView {
            view: Arc::clone(shell) as Arc<dyn ShellView>,
            text_input: None,
            system_bars: None,
            window: None,
            metrics: Metrics {
                width: 1600,
                height: 1000,
                device_pixel_ratio: 2.0,
                padding: none,
                view_padding: none,
                view_insets: none,
            },
            screen: Some(SCREEN),
            presence: Presence {
                on_screen: true,
                occluded: false,
                focused: true,
            },
        }
    }

    /// What is held on the GPU: wgpu-core's objects of each kind, and Metal's bytes.
    #[derive(Clone, Debug, PartialEq)]
    struct GpuHoldings {
        objects: Vec<(&'static str, usize)>,
        metal_allocated: usize,
    }

    impl GpuHoldings {
        fn read(engine: &Engine, metal: &Retained<ProtocolObject<dyn MTLDevice>>) -> GpuHoldings {
            GpuHoldings {
                objects: gpu::objects_by_kind(&engine.gpu),
                metal_allocated: metal.currentAllocatedSize(),
            }
        }

        /// What is held once it is back to `before` in what `checked` names, or, if it is not
        /// within [`RELEASE_TIMEOUT`], what is held then.
        fn once_back_to(
            before: &GpuHoldings,
            checked: Checked,
            engine: &Engine,
            metal: &Retained<ProtocolObject<dyn MTLDevice>>,
        ) -> GpuHoldings {
            let deadline = Instant::now() + RELEASE_TIMEOUT;
            loop {
                let now = GpuHoldings::read(engine, metal);
                if now.is_back_to(before, checked) || Instant::now() > deadline {
                    return now;
                }
                thread::sleep(Duration::from_millis(50));
            }
        }

        fn is_back_to(&self, before: &GpuHoldings, checked: Checked) -> bool {
            let metal_back = self.metal_allocated <= before.metal_allocated;
            self.objects == before.objects && (checked == Checked::Objects || metal_back)
        }
    }

    /// What a run's stop is checked for: wgpu-core's objects on every run, and Metal's bytes once
    /// a run before it has warmed Metal's caches, which keep what that first program left them.
    #[derive(Clone, Copy, PartialEq)]
    enum Checked {
        Objects,
        ObjectsAndMetal,
    }

    /// What was held before a run, while it drew, and once it was stopped.
    struct RunHoldings {
        before: GpuHoldings,
        drawing: GpuHoldings,
        stopped: GpuHoldings,
    }

    fn mib(bytes: usize) -> f64 {
        bytes as f64 / (1024.0 * 1024.0)
    }

    /// Runs triangle until it has drawn ten frames and stops it where it stands, twice. Metal
    /// keeps caches of its own once the process has had a device, which do not grow after a
    /// first program ended, so the first run warms them and Metal's count is checked on the
    /// second; wgpu-core's objects are checked on both.
    #[test]
    fn stopping_triangle_gives_its_gpu_objects_back() {
        let shell = Arc::new(Refreshing::default());
        let engine = engine(&shell);
        let triangle = engine
            .load(
                Path::new(waos_test_programs::TRIANGLE),
                &waos_test_programs::code_of(waos_test_programs::TRIANGLE),
            )
            .expect("triangle loads");
        let metal = objc2_metal::MTLCreateSystemDefaultDevice().expect("a Metal device");
        let runs = [
            ("first", Checked::Objects),
            ("second", Checked::ObjectsAndMetal),
        ];
        let [first, second] = runs.map(|(run, checked)| {
            let before = GpuHoldings::read(&engine, &metal);
            let presented = shell.presents();
            let running = engine
                .run(&triangle, ProgramEnvironment::default())
                .expect("triangle runs");
            shell.wait_for_presents(presented + 10);
            let drawing = GpuHoldings::read(&engine, &metal);
            running.stop();
            assert!(matches!(block_on(running.wait()), ExitStatus::Stopped));
            let stopped = GpuHoldings::once_back_to(&before, checked, &engine, &metal);
            eprintln!(
                "triangle, {run} run: Metal allocated {:.1} MiB before it started, {:.1} MiB while it drew, {:.1} MiB once it was stopped",
                mib(before.metal_allocated),
                mib(drawing.metal_allocated),
                mib(stopped.metal_allocated)
            );
            RunHoldings {
                before,
                drawing,
                stopped,
            }
        });
        for (run, holdings) in [("first", &first), ("second", &second)] {
            assert_ne!(
                holdings.drawing.objects, holdings.before.objects,
                "triangle's {run} run held GPU objects while it drew"
            );
            assert_eq!(
                holdings.stopped.objects, holdings.before.objects,
                "wgpu-core's objects, by kind, once triangle's {run} run was stopped"
            );
        }
        assert!(
            second.stopped.metal_allocated <= second.before.metal_allocated,
            "Metal's allocations once triangle's second run was stopped: {} bytes, against {} before it",
            second.stopped.metal_allocated,
            second.before.metal_allocated
        );
    }
}
