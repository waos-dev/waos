# WaOS 4 Architecture

WaOS 4 is a flat hosted capability OS base: **in-process Rust trait capabilities + WASI 0.3 async at the Wasm boundary, zero in-process channels/ports, and a single per-process handle table**.

## Workspace Layout

```text
waos4/
├── apps/                    # Host frontends
│   ├── waos/                # waos-app: unified `waos` binary (Waft GUI shell on Desktop/iOS/Android + desktop CLI dispatch)
│   └── cli/                 # waos-cli: reusable headless CLI library (`run`, `pack`, `install`, `source`, `repo`) + `waos-headless` bin
├── crates/                  # Core kernel, Wasm runner, system assembly, and E2E suite
│   ├── kernel/              # waos-kernel: Job, ProcessHandle, Namespace, ProcessEnv, HandleTable, RevokeGate
│   ├── runner-wasm/         # waos-runner-wasm: Engine, Linker<ProcessHandle>, Interface, AOT code cache, ProcessResources
│   ├── boot/                # waos-boot: single owner of built-in bridge assembly, System, AppContainer, AppManager
│   └── test-programs/       # waos-test-programs: build.rs guest builder + deterministic E2E tests
├── capabilities/            # Runner-agnostic Rust capabilities (`waos-cap-*`, zero Wasm/WIT) — see capabilities/README.md
├── bridges/                 # Independent WIT bridges via Wasmtime HasData (`waos-bridge-wasi-*` & `waos-bridge-waos-*`)
├── sdk/                     # Guest-side Rust SDKs (`wasdk`, `wasdk-macros`, `wasdk-wgpu`, `wasdk-adapter-gpui`) — see sdk/wasdk/README.md
└── docs/                    # Architecture, UI design (`ui-design.md`), and app porting (`porting-apps.md`)
```

- Host capability inventory: [capabilities/README.md](../capabilities/README.md)
- Guest SDK & WIT API map: [sdk/wasdk/README.md](../sdk/wasdk/README.md)
- Shell UI guidelines: [docs/ui-design.md](ui-design.md)
- Porting & packaging apps: [docs/porting-apps.md](porting-apps.md)

## Key Decisions

1. **Path-based `Namespace` (`/fs/...` + `/svc/...`) backed by a single `HandleTable`.**
   - `job.create_process(name, env)` installs every initial capability into `ProcessHandle::handles()` and binds its path in `ProcessHandle::namespace()`.
   - Lookups always locate by exact path (`/svc/clocks.monotonic`, `/svc/sockets`) or prefix (`/fs`); `HandleTable::get::<T>` only performs safety type checking, never type-scanning.
   - `ProcessHandle` is placed directly in Wasmtime's `Store<ProcessHandle>` (no extra `ProcessContext` wrapper); native Rust processes and Wasm bridges read the exact same process state.

2. **Rights & Live Revocation live in the capability layer, not the Wasm bridge.**
   - `waos-kernel` provides hierarchical `RevokeGate` / `RevokeToken`.
   - Each `waos-cap-*` crate owns its rights attenuation, revocation checks, and `CapabilityProvider` (1:1 `<capability>` ↔ `/svc/<capability>`).

3. **Each WIT bridge is decoupled via Wasmtime `HasData` and owns its registration helper.**
   - `waos-runner-wasm` depends only on `waos-kernel` and `wasmtime`.
   - Each bridge (`waos-bridge-*`) projects `&mut ProcessHandle` into a local view and exposes typed registration helpers (`mount`, `with_stdio`, `with_sockets`, `with_display`, ...) so namespace paths stay private.
   - `waos-boot` is the single owner assembling built-in bridges into `System` and managed stateful `AppContainer`s (`/data`, `/cache`, `/tmp`, persistent `MountTable`).
