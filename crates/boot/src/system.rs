//! High-level `System` assembly and process launching.
//!
//! Host frontends (CLI, GUI shell, tests) plug in capability implementations via
//! `System::builder(...)` and launch `.wasm` or `pkg://` targets via `System::launch(...)`,
//! without directly depending on any `waos-bridge-*` crate or manually assembling `ProcessEnv`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use waos_bridge_waos_audio::{with_audio, with_microphone};
use waos_bridge_waos_clipboard::{with_clipboard_read, with_clipboard_write};
use waos_bridge_waos_file_picker::with_file_picker;
use waos_bridge_waos_fonts::with_fonts;
use waos_bridge_waos_gpu::with_gpu;
use waos_bridge_waos_kernel::WasmExecutable;
use waos_bridge_waos_lifecycle::with_lifecycle;
use waos_bridge_waos_opener::with_opener;
use waos_bridge_waos_permissions::with_permission_broker;
use waos_bridge_waos_system::with_system;
use waos_bridge_waos_terminal::with_terminal;
use waos_bridge_waos_views::with_display;
use waos_bridge_wasi_cli::{EmptyStdin, HostStderr, HostStdin, HostStdout, with_stdio_objects};
use waos_bridge_wasi_clocks::with_clocks;
use waos_bridge_wasi_fs::mount as mount_dir;
use waos_bridge_wasi_http::with_http;
use waos_bridge_wasi_random::with_random;
use waos_bridge_wasi_sockets::with_sockets;
use waos_cap_audio::{
    AudioDevices, AudioHandle, AudioProvider, MicrophoneHandle, MicrophoneProvider,
};
use waos_cap_clipboard::{
    Clipboard, ClipboardReadHandle, ClipboardReadProvider, ClipboardWriteHandle,
    ClipboardWriteProvider,
};
use waos_cap_clocks::{MonotonicClock, SystemClock};
use waos_cap_file_picker::{FilePicker, FilePickerHandle, FilePickerProvider};
use waos_cap_files::{DirHandle, DirRights, MountTable, NullFile, SERVICE_MOUNTS, SingleFileDir};
use waos_cap_fonts::{FontStore, FontsHandle, FontsProvider};
use waos_cap_gpu::{Gpu, GpuHandle, GpuProvider};
use waos_cap_http::{HttpClient, HttpHandle, HttpProvider};
use waos_cap_lifecycle::{LifecycleHandle, LifecycleRegistry};
use waos_cap_opener::{Opener, OpenerHandle, OpenerProvider};
use waos_cap_packages::{
    PackageBinResolver, PackageManageProvider, PackageManager, PackageReadProvider, PackageStore,
};
use waos_cap_permissions::{
    AlwaysDeny, CapabilityProvider, DefaultPermissionBroker, PermissionBroker, PermissionRequest,
    Prompter,
};
use waos_cap_random::RandomSource;
use waos_cap_sockets::{Sockets, SocketsHandle, SocketsProvider};
use waos_cap_spawn::{
    Executable, LocalSpawner, ProgramResolver, SchemeResolver, Spawner, SpawnerProvider,
    spawn_executable,
};
use waos_cap_system::{SystemHandle, SystemInfo, SystemProvider};
use waos_cap_terminal::{Terminal, terminal_reader, terminal_writer};
use waos_cap_views::{Display, DisplayFactory, DisplayHandle, DisplayProvider};
use waos_kernel::{
    ByteReader, ByteWriter, Kernel, Namespace, Object, ProcessEnv, ProcessHandle, RevokeToken,
};
use waos_runner_wasm::{Runner, SignedCodeLoader};

use crate::{AppContainer, AppLaunch, AppSession, AppStorage, LogRegistry, package_resolver};

/// Standard I/O streams attached to a launched process.
pub struct Stdio {
    pub stdin: Object,
    pub stdout: Object,
    pub stderr: Object,
}

impl Stdio {
    /// Connects process stdio to the host process's stdin, stdout, and stderr.
    ///
    /// When a controlling `terminal` is provided, each stream that is itself a host TTY exposes
    /// the [`Terminal`] interface on its handle (never inferred across streams).
    pub fn host() -> Self {
        Self::host_with_terminal(None)
    }

    /// Connects process stdio to the host's stdin, stdout, and stderr, attaching `terminal` to
    /// whichever individual host streams are terminals (`io::IsTerminal`).
    pub fn host_with_terminal(terminal: Option<Arc<dyn Terminal>>) -> Self {
        use std::io::{self, IsTerminal};

        let stdin_reader: Arc<dyn ByteReader> = Arc::new(HostStdin);
        let stdout_writer: Arc<dyn ByteWriter> = Arc::new(HostStdout);
        let stderr_writer: Arc<dyn ByteWriter> = Arc::new(HostStderr);

        let stdin = match (&terminal, io::stdin().is_terminal()) {
            (Some(term), true) => terminal_reader(stdin_reader, term.clone()),
            _ => Object::from(stdin_reader),
        };
        let stdout = match (&terminal, io::stdout().is_terminal()) {
            (Some(term), true) => terminal_writer(stdout_writer, term.clone()),
            _ => Object::from(stdout_writer),
        };
        let stderr = match (&terminal, io::stderr().is_terminal()) {
            (Some(term), true) => terminal_writer(stderr_writer, term.clone()),
            _ => Object::from(stderr_writer),
        };
        Self {
            stdin,
            stdout,
            stderr,
        }
    }

    /// Connects process stdio to custom `ByteReader` / `ByteWriter` implementations.
    pub fn custom(
        stdin: Arc<dyn ByteReader>,
        stdout: Arc<dyn ByteWriter>,
        stderr: Arc<dyn ByteWriter>,
    ) -> Self {
        Self {
            stdin: Object::from(stdin),
            stdout: Object::from(stdout),
            stderr: Object::from(stderr),
        }
    }

    /// Connects process stdio to pre-assembled kernel [`Object`] handles (e.g. PTY slave handles
    /// carrying both byte-stream and [`Terminal`] interfaces).
    pub fn handles(stdin: Object, stdout: Object, stderr: Object) -> Self {
        Self {
            stdin,
            stdout,
            stderr,
        }
    }

    /// Connects stdin to EOF (`EmptyStdin`) and stdout/stderr to custom sinks.
    pub fn with_sinks(stdout: Arc<dyn ByteWriter>, stderr: Arc<dyn ByteWriter>) -> Self {
        Self::custom(Arc::new(EmptyStdin), stdout, stderr)
    }
}

/// Per-launch configuration for `System::launch`.
pub struct LaunchSpec {
    pub name: String,
    pub stdio: Stdio,
    pub terminal: Option<Arc<dyn Terminal>>,
    pub display: Option<Arc<DisplayHandle>>,
    pub fonts: Option<Arc<FontsHandle>>,
    pub gpu: Option<Arc<GpuHandle>>,
    pub lifecycle: Option<Arc<LifecycleHandle>>,
    pub system: Option<Arc<SystemHandle>>,
    pub clipboard_read: Option<Arc<ClipboardReadHandle>>,
    pub clipboard_write: Option<Arc<ClipboardWriteHandle>>,
    pub file_picker: Option<Arc<FilePickerHandle>>,
    pub opener: Option<Arc<OpenerHandle>>,
    pub audio: Option<Arc<AudioHandle>>,
    pub microphone: Option<Arc<MicrophoneHandle>>,
    pub sockets: Option<Arc<SocketsHandle>>,
    pub http: Option<Arc<HttpHandle>>,
    pub mounts: Vec<(String, DirHandle)>,
    pub mount_table: Option<Arc<MountTable>>,
    pub env_vars: Vec<(String, String)>,
    pub args: Vec<String>,
    pub pre_grants: Vec<String>,
}

impl LaunchSpec {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            stdio: Stdio::host(),
            terminal: None,
            display: None,
            fonts: None,
            gpu: None,
            lifecycle: None,
            system: None,
            clipboard_read: None,
            clipboard_write: None,
            file_picker: None,
            opener: None,
            audio: None,
            microphone: None,
            sockets: None,
            http: None,
            mounts: Vec::new(),
            mount_table: None,
            env_vars: Vec::new(),
            args: Vec::new(),
            pre_grants: Vec::new(),
        }
    }

    pub fn with_stdio(mut self, stdio: Stdio) -> Self {
        self.stdio = stdio;
        self
    }

    pub fn with_terminal(mut self, terminal: Arc<dyn Terminal>) -> Self {
        self.terminal = Some(terminal);
        self
    }

    pub fn with_display(mut self, display: Arc<DisplayHandle>) -> Self {
        self.display = Some(display);
        self
    }

    pub fn with_fonts(mut self, fonts: Arc<FontsHandle>) -> Self {
        self.fonts = Some(fonts);
        self
    }

    pub fn with_gpu(mut self, gpu: Arc<GpuHandle>) -> Self {
        self.gpu = Some(gpu);
        self
    }

    pub fn with_lifecycle(mut self, lifecycle: Arc<LifecycleHandle>) -> Self {
        self.lifecycle = Some(lifecycle);
        self
    }

    pub fn with_system(mut self, system: Arc<SystemHandle>) -> Self {
        self.system = Some(system);
        self
    }

    pub fn with_clipboard_read(mut self, read: Arc<ClipboardReadHandle>) -> Self {
        self.clipboard_read = Some(read);
        self
    }

    pub fn with_clipboard_write(mut self, write: Arc<ClipboardWriteHandle>) -> Self {
        self.clipboard_write = Some(write);
        self
    }

    pub fn with_file_picker(mut self, picker: Arc<FilePickerHandle>) -> Self {
        self.file_picker = Some(picker);
        self
    }

    pub fn with_opener(mut self, opener: Arc<OpenerHandle>) -> Self {
        self.opener = Some(opener);
        self
    }

    pub fn with_audio(mut self, audio: Arc<AudioHandle>) -> Self {
        self.audio = Some(audio);
        self
    }

    pub fn with_microphone(mut self, microphone: Arc<MicrophoneHandle>) -> Self {
        self.microphone = Some(microphone);
        self
    }

    pub fn with_sockets(mut self, sockets: Arc<SocketsHandle>) -> Self {
        self.sockets = Some(sockets);
        self
    }

    pub fn with_http(mut self, http: Arc<HttpHandle>) -> Self {
        self.http = Some(http);
        self
    }

    pub fn with_mount(mut self, guest_path: impl Into<String>, cap: DirHandle) -> Self {
        self.mounts.push((guest_path.into(), cap));
        self
    }

    pub fn with_mount_table(mut self, table: Arc<MountTable>) -> Self {
        self.mount_table = Some(table);
        self
    }

    pub fn with_env_var(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.env_vars.push((key.into(), value.into()));
        self
    }

    pub fn with_arg(mut self, arg: impl Into<String>) -> Self {
        self.args.push(arg.into());
        self
    }

    /// Requests and binds a capability through the `PermissionBroker` before `_start` runs
    /// (needed for `wasi-libc` programs that snapshot preopened directories like `/bin` at startup).
    pub fn with_capability(mut self, capability: impl Into<String>) -> Self {
        self.pre_grants.push(capability.into());
        self
    }
}

/// Configures and builds a `System` from host capability implementations.
pub struct SystemBuilder {
    runtime: tokio::runtime::Handle,
    clocks: Option<(Arc<dyn MonotonicClock>, Arc<dyn SystemClock>)>,
    random: Option<Arc<dyn RandomSource>>,
    packages: Option<Arc<dyn PackageStore>>,
    package_manager: Option<Arc<dyn PackageManager>>,
    display: Option<Arc<dyn Display>>,
    display_factory: Option<Arc<dyn DisplayFactory>>,
    fonts: Option<Arc<dyn FontStore>>,
    gpu: Option<Arc<Gpu>>,
    lifecycle_registry: Option<Arc<LifecycleRegistry>>,
    system: Option<Arc<dyn SystemInfo>>,
    clipboard: Option<Arc<dyn Clipboard>>,
    file_picker: Option<Arc<dyn FilePicker>>,
    opener: Option<Arc<dyn Opener>>,
    audio: Option<Arc<dyn AudioDevices>>,
    sockets: Option<Arc<dyn Sockets>>,
    http: Option<Arc<dyn HttpClient>>,
    prompter: Option<Arc<dyn Prompter>>,
    storage: AppStorage,
    code_cache_dir: Option<PathBuf>,
    signed_code_loader: Option<Arc<dyn SignedCodeLoader>>,
    extra_providers: Vec<Arc<dyn CapabilityProvider>>,
}

impl SystemBuilder {
    pub fn new(runtime: tokio::runtime::Handle) -> Self {
        Self {
            runtime,
            clocks: None,
            random: None,
            packages: None,
            package_manager: None,
            display: None,
            display_factory: None,
            fonts: None,
            gpu: None,
            lifecycle_registry: None,
            system: None,
            clipboard: None,
            file_picker: None,
            opener: None,
            audio: None,
            sockets: None,
            http: None,
            prompter: None,
            storage: AppStorage::Ephemeral,
            code_cache_dir: None,
            signed_code_loader: None,
            extra_providers: Vec::new(),
        }
    }

    pub fn with_clocks(
        mut self,
        monotonic: Arc<dyn MonotonicClock>,
        system: Arc<dyn SystemClock>,
    ) -> Self {
        self.clocks = Some((monotonic, system));
        self
    }

    pub fn with_random(mut self, random: Arc<dyn RandomSource>) -> Self {
        self.random = Some(random);
        self
    }

    pub fn with_packages(mut self, store: Arc<dyn PackageStore>) -> Self {
        self.packages = Some(store);
        self
    }

    pub fn with_package_manager(mut self, manager: Arc<dyn PackageManager>) -> Self {
        self.package_manager = Some(manager);
        self
    }

    pub fn with_display(mut self, display: Arc<dyn Display>) -> Self {
        self.display = Some(display);
        self
    }

    pub fn with_display_factory(mut self, factory: Arc<dyn DisplayFactory>) -> Self {
        self.display_factory = Some(factory);
        self
    }

    pub fn with_fonts(mut self, fonts: Arc<dyn FontStore>) -> Self {
        self.fonts = Some(fonts);
        self
    }

    pub fn with_gpu(mut self, gpu: Arc<Gpu>) -> Self {
        self.gpu = Some(gpu);
        self
    }

    pub fn with_lifecycle_registry(mut self, registry: Arc<LifecycleRegistry>) -> Self {
        self.lifecycle_registry = Some(registry);
        self
    }

    pub fn with_system(mut self, system: Arc<dyn SystemInfo>) -> Self {
        self.system = Some(system);
        self
    }

    pub fn with_clipboard(mut self, clipboard: Arc<dyn Clipboard>) -> Self {
        self.clipboard = Some(clipboard);
        self
    }

    pub fn with_file_picker(mut self, picker: Arc<dyn FilePicker>) -> Self {
        self.file_picker = Some(picker);
        self
    }

    pub fn with_opener(mut self, opener: Arc<dyn Opener>) -> Self {
        self.opener = Some(opener);
        self
    }

    pub fn with_audio(mut self, audio: Arc<dyn AudioDevices>) -> Self {
        self.audio = Some(audio);
        self
    }

    pub fn with_sockets(mut self, sockets: Arc<dyn Sockets>) -> Self {
        self.sockets = Some(sockets);
        self
    }

    pub fn with_http(mut self, http: Arc<dyn HttpClient>) -> Self {
        self.http = Some(http);
        self
    }

    pub fn with_prompter(mut self, prompter: Arc<dyn Prompter>) -> Self {
        self.prompter = Some(prompter);
        self
    }

    /// Configures where managed apps keep `/data`, `/cache`, `/tmp`, and persistent mounts.
    pub fn with_app_storage(mut self, storage: AppStorage) -> Self {
        self.storage = storage;
        self
    }

    /// Enables an on-disk mmap AOT code cache rooted at `dir` (e.g. `~/.waos/code-cache`).
    pub fn with_code_cache(mut self, dir: impl Into<PathBuf>) -> Self {
        self.code_cache_dir = Some(dir.into());
        self
    }

    /// Configures a platform-signed native code loader (used on physical iOS devices).
    pub fn with_signed_code_loader(mut self, loader: Arc<dyn SignedCodeLoader>) -> Self {
        self.signed_code_loader = Some(loader);
        self
    }

    pub fn with_permission_provider(mut self, provider: Arc<dyn CapabilityProvider>) -> Self {
        self.extra_providers.push(provider);
        self
    }

    pub fn build(self) -> Result<System, String> {
        let runtime = self.runtime.clone();
        let kernel = Kernel::new(self.runtime);
        let runner = Arc::new(
            crate::wasm_runner_with_options(self.code_cache_dir, self.signed_code_loader)
                .map_err(|e| format!("failed to initialize Wasm runner: {e:#}"))?,
        );

        let prompter = self.prompter.unwrap_or_else(|| Arc::new(AlwaysDeny));
        let mut broker = DefaultPermissionBroker::new(prompter);
        let mut has_providers = false;

        let packages = self.packages.clone();
        let pkg_resolver: Option<Arc<dyn ProgramResolver>> = if let Some(store) = self.packages {
            let pkgs = Arc::new(package_resolver(store.clone(), runner.clone()));
            let bins = Arc::new(PackageBinResolver::new(store.clone(), pkgs.clone()));
            let resolver: Arc<dyn ProgramResolver> = Arc::new(
                SchemeResolver::new()
                    .with_scheme("pkg", pkgs)
                    .with_scheme("bin", bins),
            );
            let spawner: Arc<dyn Spawner> = Arc::new(LocalSpawner::new(resolver.clone()));
            broker.register(Arc::new(PackageReadProvider::new(store)));
            broker.register(Arc::new(SpawnerProvider::new(spawner)));
            has_providers = true;
            Some(resolver)
        } else {
            None
        };

        let package_manager = self.package_manager.clone();
        if let Some(manager) = &self.package_manager {
            broker.register(Arc::new(PackageManageProvider::new(manager.clone())));
            has_providers = true;
        }
        if let Some(factory) = self.display_factory {
            broker.register(Arc::new(DisplayProvider::from_factory(factory)));
            has_providers = true;
        } else if let Some(display) = self.display {
            broker.register(Arc::new(DisplayProvider::new(display)));
            has_providers = true;
        }
        if let Some(fonts) = self.fonts {
            broker.register(Arc::new(FontsProvider::new(fonts)));
            has_providers = true;
        }
        if let Some(gpu) = self.gpu {
            broker.register(Arc::new(GpuProvider::new(gpu)));
            has_providers = true;
        }
        if let Some(system) = self.system {
            broker.register(Arc::new(SystemProvider::new(system)));
            has_providers = true;
        }
        if let Some(clipboard) = self.clipboard {
            broker.register(Arc::new(ClipboardReadProvider::new(clipboard.clone())));
            broker.register(Arc::new(ClipboardWriteProvider::new(clipboard)));
            has_providers = true;
        }
        if let Some(picker) = self.file_picker {
            broker.register(Arc::new(FilePickerProvider::new(picker)));
            has_providers = true;
        }
        if let Some(opener) = self.opener {
            broker.register(Arc::new(OpenerProvider::new(opener)));
            has_providers = true;
        }
        let lifecycle_registry = self
            .lifecycle_registry
            .unwrap_or_else(|| Arc::new(LifecycleRegistry::host()));
        if let Some(audio) = self.audio {
            broker.register(Arc::new(
                AudioProvider::new(audio.clone())
                    .with_lifecycle_registry(lifecycle_registry.clone()),
            ));
            broker.register(Arc::new(
                MicrophoneProvider::new(audio).with_lifecycle_registry(lifecycle_registry.clone()),
            ));
            has_providers = true;
        }
        if let Some(sockets) = self.sockets {
            broker.register(Arc::new(SocketsProvider::new(sockets)));
            has_providers = true;
        }
        if let Some(http) = self.http {
            broker.register(Arc::new(HttpProvider::new(http)));
            has_providers = true;
        }

        for provider in self.extra_providers {
            broker.register(provider);
            has_providers = true;
        }

        let default_broker: Option<Arc<DefaultPermissionBroker>> = if has_providers {
            Some(Arc::new(broker))
        } else {
            None
        };
        let broker: Option<Arc<dyn PermissionBroker>> = default_broker
            .as_ref()
            .map(|b| b.clone() as Arc<dyn PermissionBroker>);

        Ok(System {
            runtime,
            kernel,
            runner,
            clocks: self.clocks,
            random: self.random,
            packages,
            package_manager,
            pkg_resolver,
            broker,
            default_broker,
            lifecycle_registry,
            logs: Arc::new(LogRegistry::default()),
            storage: self.storage,
        })
    }
}

/// An assembled WaOS runtime instance ready to launch `.wasm` files and `pkg://` components.
pub struct System {
    runtime: tokio::runtime::Handle,
    kernel: Kernel,
    runner: Arc<Runner>,
    clocks: Option<(Arc<dyn MonotonicClock>, Arc<dyn SystemClock>)>,
    random: Option<Arc<dyn RandomSource>>,
    packages: Option<Arc<dyn PackageStore>>,
    package_manager: Option<Arc<dyn PackageManager>>,
    pkg_resolver: Option<Arc<dyn ProgramResolver>>,
    broker: Option<Arc<dyn PermissionBroker>>,
    default_broker: Option<Arc<DefaultPermissionBroker>>,
    lifecycle_registry: Arc<LifecycleRegistry>,
    logs: Arc<LogRegistry>,
    storage: AppStorage,
}

impl System {
    /// Returns the configured [`PackageStore`], if any.
    pub fn packages(&self) -> Option<&Arc<dyn PackageStore>> {
        self.packages.as_ref()
    }

    /// Returns the configured [`PackageManager`], if any.
    pub fn package_manager(&self) -> Option<&Arc<dyn PackageManager>> {
        self.package_manager.as_ref()
    }

    /// Returns the shared [`LifecycleRegistry`] tracking running apps.
    pub fn lifecycle_registry(&self) -> &Arc<LifecycleRegistry> {
        &self.lifecycle_registry
    }

    /// Returns the bounded per-app stdout/stderr [`LogRegistry`].
    pub fn logs(&self) -> &Arc<LogRegistry> {
        &self.logs
    }
}

impl System {
    pub fn builder(runtime: tokio::runtime::Handle) -> SystemBuilder {
        SystemBuilder::new(runtime)
    }

    pub fn runtime(&self) -> &tokio::runtime::Handle {
        &self.runtime
    }

    pub fn kernel(&self) -> &Kernel {
        &self.kernel
    }

    /// Launches either a `pkg://id[#component]` / `bin://<cmd>` URL or a local `.wasm` file.
    pub async fn launch(&self, target: &str, spec: LaunchSpec) -> Result<ProcessHandle, String> {
        let name = spec.name.clone();
        let executable = self.resolve_executable(target).await?;
        let identity = executable
            .identity()
            .map(str::to_owned)
            .unwrap_or_else(|| spec.name.clone());
        let env = self.assemble_env(spec, &identity).await?;
        spawn_executable(&self.kernel.root_job(), executable.as_ref(), &name, env)
            .map_err(|e| format!("failed to launch `{target}`: {e}"))
    }

    /// Launches a stateful managed app with its own [`AppContainer`] (`/data`, `/cache`, `/tmp`,
    /// persistent [`MountTable`]) and live-revocable startup capabilities held in [`AppSession`].
    pub async fn launch_app(
        &self,
        app_id: impl Into<String>,
        target: &str,
        launch: AppLaunch,
    ) -> Result<AppSession, String> {
        let app_id = app_id.into();
        let executable = self.resolve_executable(target).await?;
        let container = AppContainer::open(&self.storage, &app_id)?;

        let identity = executable
            .identity()
            .map(str::to_owned)
            .unwrap_or_else(|| app_id.clone());
        let stdio = Stdio {
            stdin: launch.stdio.stdin,
            stdout: self.logs.tee_writer(&identity, launch.stdio.stdout),
            stderr: self.logs.tee_writer(&identity, launch.stdio.stderr),
        };
        let mut spec = LaunchSpec::new(&app_id)
            .with_stdio(stdio)
            .with_mount_table(container.mounts.clone());
        for (guest_path, dir) in container.storage_mounts {
            spec = spec.with_mount(guest_path, dir);
        }
        for (guest_path, dir) in launch.extra_mounts {
            spec = spec.with_mount(guest_path, dir);
        }
        for (k, v) in launch.env_vars {
            spec = spec.with_env_var(k, v);
        }
        for arg in launch.args {
            spec = spec.with_arg(arg);
        }

        let lifecycle = self.lifecycle_registry.get_or_create(&identity);
        let lifecycle_handle = Arc::new(LifecycleHandle::new(
            lifecycle.clone(),
            RevokeToken::never(),
        ));
        spec = spec.with_lifecycle(lifecycle_handle);
        let mut env = self.assemble_env(spec, &identity).await?;
        let mut gates = HashMap::new();
        if !launch.capabilities.is_empty() {
            let broker = self
                .default_broker
                .as_ref()
                .ok_or("granting app capabilities requires capabilities registered on System")?;
            for cap in launch.capabilities {
                let grant = broker
                    .mint(&identity, &PermissionRequest::new(&cap))
                    .await
                    .map_err(|e| {
                        format!("failed to mint capability `{cap}` for `{identity}`: {e}")
                    })?;
                for (path, obj) in grant.bindings {
                    env = env.bind(path, obj);
                }
                if let Some(gate) = grant.revoke {
                    gates.insert(cap, gate);
                }
            }
        }

        let process = spawn_executable(&self.kernel.root_job(), executable.as_ref(), &app_id, env)
            .map_err(|e| format!("failed to launch `{target}`: {e}"))?;
        lifecycle.attach_job(process.job().clone());
        Ok(AppSession::new(
            identity,
            process,
            container.mounts,
            lifecycle,
            gates,
            self.default_broker.clone(),
        ))
    }

    async fn resolve_executable(&self, target: &str) -> Result<Arc<dyn Executable>, String> {
        if target.contains("://") {
            let resolver = self
                .pkg_resolver
                .as_ref()
                .ok_or("running a URL target requires a package store")?;
            return resolver
                .resolve(target)
                .await
                .map_err(|e| format!("failed to resolve `{target}`: {e}"));
        }

        let path = Path::new(target);
        let bytes =
            std::fs::read(path).map_err(|e| format!("failed to read {}: {e}", path.display()))?;
        let program = self
            .runner
            .compile(&bytes)
            .map_err(|e| format!("failed to compile component: {e}"))?;
        Ok(Arc::new(WasmExecutable::new(self.runner.clone(), program)))
    }

    async fn assemble_env(&self, spec: LaunchSpec, identity: &str) -> Result<ProcessEnv, String> {
        let mut env = with_stdio_objects(
            ProcessEnv::new().with_identity(identity),
            spec.stdio.stdin,
            spec.stdio.stdout,
            spec.stdio.stderr,
        );
        if let Some(terminal) = spec.terminal {
            env = with_terminal(env, terminal);
        }
        if let Some(display) = spec.display {
            env = with_display(env, display);
        }
        if let Some(fonts) = spec.fonts {
            env = with_fonts(env, fonts);
        }
        if let Some(gpu) = spec.gpu {
            env = with_gpu(env, gpu);
        }
        if let Some(lifecycle) = spec.lifecycle {
            env = with_lifecycle(env, lifecycle);
        }
        if let Some(system) = spec.system {
            env = with_system(env, system);
        }
        if let Some(read) = spec.clipboard_read {
            env = with_clipboard_read(env, read);
        }
        if let Some(write) = spec.clipboard_write {
            env = with_clipboard_write(env, write);
        }
        if let Some(picker) = spec.file_picker {
            env = with_file_picker(env, picker);
        }
        if let Some(opener) = spec.opener {
            env = with_opener(env, opener);
        }
        if let Some(audio) = spec.audio {
            env = with_audio(env, audio);
        }
        if let Some(microphone) = spec.microphone {
            env = with_microphone(env, microphone);
        }
        if let Some(sockets) = spec.sockets {
            env = with_sockets(env, sockets);
        }
        if let Some(http) = spec.http {
            env = with_http(env, http);
        }
        if let Some((monotonic, wall)) = &self.clocks {
            env = with_clocks(env, monotonic.clone(), wall.clone());
        }
        if let Some(random) = &self.random {
            env = with_random(env, random.clone());
        }
        if let Some(broker) = &self.broker {
            env = with_permission_broker(env, broker.clone());
            for cap in spec.pre_grants {
                let grant = broker
                    .authorize(identity, &PermissionRequest::new(cap))
                    .await
                    .map_err(|e| format!("failed to grant startup capability: {e}"))?;
                for (path, obj) in grant.bindings {
                    env = env.bind(path, obj);
                }
            }
        } else if !spec.pre_grants.is_empty() {
            return Err("pre-granting capabilities requires a permission broker".to_owned());
        }
        if !spec.mounts.iter().any(|(path, _)| path == "/dev") {
            let dev_dir = DirHandle::new(
                Arc::new(SingleFileDir::from_file("null", Arc::new(NullFile))),
                DirRights::READ_WRITE,
                RevokeToken::never(),
            );
            env = mount_dir(env, "/dev", dev_dir)?;
        }
        for (guest_path, cap) in spec.mounts {
            env = mount_dir(env, &guest_path, cap)?;
        }
        let mount_table = spec
            .mount_table
            .unwrap_or_else(|| Arc::new(MountTable::in_memory()));
        env = mount_table.restore_into(env).await;
        env = env.bind(Namespace::service_path(SERVICE_MOUNTS), mount_table);
        let has_shell = spec.env_vars.iter().any(|(k, _)| k == "SHELL");
        if self.pkg_resolver.is_some() && !has_shell {
            env = env.env_var("SHELL", "/bin/brush");
        }
        for (k, v) in spec.env_vars {
            env = env.env_var(k, v);
        }
        env = env.arg(&spec.name);
        for arg in spec.args {
            env = env.arg(arg);
        }
        Ok(env)
    }
}
