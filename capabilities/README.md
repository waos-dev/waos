# WaOS4 Capabilities (`capabilities/*`)

Runner-agnostic host capability crates (`waos-cap-*`). Together with [sdk/wasdk/README.md](../sdk/wasdk/README.md) (the guest-side map), this document serves as the single inventory of all capabilities exposed by WaOS4.

## Design Rules

1. **Zero Wasmtime / WIT dependencies.** Every crate under `capabilities/` expresses pure Rust traits, handles, rights attenuation, and live revocation (`RevokeGate` / `RevokeToken`). WIT projection lives exclusively in `bridges/waos-bridge-*`.
2. **1:1 capability ↔ namespace path.** Every permission-brokered service follows `<capability>` ↔ `/svc/<capability>` (e.g. `CAP_SOCKETS = "sockets"` binds `/svc/sockets`), owned by the capability crate via a `CapabilityProvider`. Read/write or distinct privileges split into separate `/svc/*` endpoints rather than runtime flag checks.
3. **Consistent naming.**
   - Plain domain traits/types (`Directory`, `File`, `Sockets`, `Display`, `View`, `PackageStore`)
   - Rights-checked, live-revocable handles (`*Handle`, e.g. `DirHandle`, `SocketsHandle`, `ViewHandle`)
   - Concrete providers: `Host*` / `Local*` (real OS) vs `Simulated*` / `Seeded*` / `Virtual*` (deterministic headless tests)
4. **No `unsafe`.** `unsafe_code = "forbid"` applies across all capability crates.

## Capability Inventory

### 1. Core OS, Storage & Processes

| Crate | Permission ID / Namespace Path | Core Traits & Handles | Built-in Implementations | WIT Bridge(s) |
| --- | --- | --- | --- | --- |
| `waos-cap-permissions` (`permissions`) | `permissions.broker` → `/svc/permissions.broker` | `PermissionBroker`, `CapabilityProvider`, `Prompter`, `PermissionRequest`, `Grant` | `DefaultPermissionBroker`, `AllowListPrompter`, `AlwaysAllow`, `AlwaysDeny` | `waos-bridge-waos-permissions` |
| `waos-cap-files` (`files`) | Mounted under `/fs/*` (plus `/svc/fs.mounts` via `SERVICE_MOUNTS`) | `Directory`, `File`, `DirHandle`, `FileHandle`, `FsHandle`, `MountTable`, `DirWatch` | `HostDirectory`, `SingleFileDir`, `MountTable::in_memory` | `waos-bridge-wasi-fs`, `waos-bridge-waos-file-watcher` |
| `waos-cap-spawn` (`spawn`) | `process.spawn` → `/svc/process.spawn` | `Spawner`, `Executable`, `ProgramResolver` | `LocalSpawner`, `NativeExecutable`, `SchemeResolver`, `InMemoryResolver` | `waos-bridge-waos-kernel` |
| `waos-cap-packages` (`packages`) | `packages.read` → `/svc/packages.read` + `/fs/bin`<br>`packages.manage` → `/svc/packages.manage` | `PackageStore`, `PackageManager`, `PackageManageHandle`, `PackageManifest`, `SourceIndex` | `DirPackageStore`, `ScopedPackageStore`, `HostPackageManager`, `PackageBinDir`, `.wapk` & static `index.json` helpers | `waos-bridge-waos-packages` |
| `waos-cap-terminal` (`terminal`) | `terminal` → `/svc/terminal` | Controlling `Terminal` capability (size, `watch_size`, raw mode, Ctrl-C, direct `/dev/tty` I/O) + `PtySession` host-owned virtual PTY pair | `HostTerminal`, `VirtualTerminal`, `PtySession` | `waos-bridge-waos-terminal` |

### 2. Standard WASI Basics & Networking

| Crate | Permission ID / Namespace Path | Core Traits & Handles | Built-in Implementations | WIT Bridge(s) |
| --- | --- | --- | --- | --- |
| `waos-cap-clocks` (`clocks`) | Granted on boot → `/svc/clocks.monotonic`, `/svc/clocks.system` | `MonotonicClock`, `SystemClock` | `HostClock`, `SimulatedClock` | `waos-bridge-wasi-clocks` |
| `waos-cap-random` (`random`) | Granted on boot → `/svc/random.source` | `RandomSource` | `HostRandom`, `SeededRandom` | `waos-bridge-wasi-random` |
| `waos-cap-sockets` (`sockets`) | `sockets` → `/svc/sockets` | `Sockets`, `SocketsHandle`, `TcpConnection`, `TcpListener`, `UdpEndpoint` | `HostSockets` | `waos-bridge-wasi-sockets` |
| `waos-cap-http` (`http`) | `http` → `/svc/http` | `HttpClient`, `HttpHandle`, `HttpRequest`, `HttpResponse`, `HttpFields`, `HttpBody` | `HostHttp` (`reqwest` + `rustls`), `SimulatedHttp` | `waos-bridge-wasi-http` |

### 3. GUI, Graphics & Audio

| Crate | Permission ID / Namespace Path | Core Traits & Handles | Built-in Implementations | WIT Bridge(s) |
| --- | --- | --- | --- | --- |
| `waos-cap-views` (`views`) | `views.display` → `/svc/views.display` | `Display`, `DisplayFactory`, `DisplayHandle`, `View`, `ViewHandle`, `Window`, `WindowHandle`, `ManagedWindow`, text input (`IME`) & pointer/key events | `SimulatedDisplay`, `SimulatedViewControl` (host impl in `apps/waos`) | `waos-bridge-waos-views` |
| `waos-cap-gpu` (`gpu`) | `gpu` → `/svc/gpu` | `Gpu`, `GpuHandle`, `AdapterChooser`, `DeviceOpener` (backed by `wgpu-core`) | `Gpu::host(backends)` (Metal/Vulkan/DX12), `Gpu::simulated()` (`noop`) | `waos-bridge-waos-gpu` |
| `waos-cap-fonts` (`fonts`) | `fonts` → `/svc/fonts` | `FontStore`, `FontFace`, `FontsHandle` | `SimulatedFontStore` (host impl via `valo-fontmgr` in `apps/waos`) | `waos-bridge-waos-fonts` |
| `waos-cap-audio` (`audio`) | `audio` → `/svc/audio`<br>`microphone` → `/svc/microphone` | `AudioDevices`, `AudioHandle`, `MicrophoneHandle`, `AudioOutput` | `LocalAudio` (`feature = "local"`), `SimulatedAudio` | `waos-bridge-waos-audio` |

### 4. Desktop & Mobile Shell Integration

| Crate | Permission ID / Namespace Path | Core Traits & Handles | Built-in Implementations | WIT Bridge(s) |
| --- | --- | --- | --- | --- |
| `waos-cap-system` (`system`) | `system` → `/svc/system` | `SystemInfo`, `SystemHandle` (OS kind, light/dark `Brightness`, locales, IANA timezone + watch stream) | `SimulatedSystem` (host impl in `apps/waos`) | `waos-bridge-waos-system` |
| `waos-cap-data-transfer` (`data-transfer`) | Shared primitive crate (no standalone `/svc/*`) | `DataDraft`, `DataItem`, `DataItemHandle`, `DataRequest`, `DataRequestHandle` (multi-MIME bytes, delayed promises, file refs) | In-crate transfer primitives | `waos-bridge-waos-data-transfer` |
| `waos-cap-clipboard` (`clipboard`) | `clipboard.read` → `/svc/clipboard.read`<br>`clipboard.write` → `/svc/clipboard.write` | `Clipboard`, `ClipboardReadHandle`, `ClipboardWriteHandle`, `CopyRequest`, `Paste` (built on `data-transfer`) | `SimulatedClipboard` (host impl in `apps/waos`) | `waos-bridge-waos-clipboard` |
| `waos-cap-file-picker` (`file-picker`) | `file-picker` → `/svc/file-picker` | `FilePicker`, `FilePickerHandle`, `OpenOptions`, `FolderOptions`, `SaveOptions` (returns `ExternalTarget`s for `MountTable`) | `SimulatedFilePicker` (host impl in `apps/waos`) | `waos-bridge-waos-file-picker` |
| `waos-cap-opener` (`opener`) | `opener` → `/svc/opener` | `Opener`, `OpenerHandle` (open URL, open mounted file in default app, reveal in file manager) | `SimulatedOpener` (host impl in `apps/waos`) | `waos-bridge-waos-opener` |

## Adding a New Capability

1. Create `capabilities/<name>` (`waos-cap-<name>`) with traits, revocable `*Handle`, `CAP_<NAME>`, `CapabilityProvider`, and a `Simulated*` (and `Host*` where OS-independent) implementation. Keep it free of Wasmtime/WIT.
2. Create `bridges/waos-bridge-<name>` projecting `/svc/<name>` onto Wasmtime's `Store<ProcessHandle>`.
3. Register the bridge and `SystemBuilder::with_<name>(...)` in `crates/boot`.
4. Wire host implementations in `apps/cli` and/or `apps/waos`, and add a row to this table (plus [sdk/wasdk/README.md](../sdk/wasdk/README.md) if exposed to `wasdk`).
