# WaOS 4 Architecture

WaOS 4 is a flat hosted capability OS base: **in-process Rust trait capabilities + WASI 0.3 async at the Wasm boundary, zero in-process channels/ports, and a single per-process handle table**.

## Workspace Layout

```text
waos4/
├── crates/                  # Core kernel, runners, and CLI entrypoint
│   ├── kernel/              # waos-kernel: Job, Process, Namespace, ProcessEnv, HandleTable, RevokeGate
│   ├── runner-wasm/         # waos-runner-wasm: Engine, Linker<Process>, Interface, ProcessResources
│   ├── boot/                # waos-boot: single owner of built-in bridge assembly (`wasm_runner()`)
│   ├── cli/                 # waos-cli: `waos run`
│   └── test-programs/       # waos-test-programs: build.rs guest builder + deterministic E2E tests
├── capabilities/            # Runner-agnostic Rust capabilities (zero Wasm/WIT, `waos-cap-*`)
│   ├── files/               # waos-cap-files: Directory/File + DirCap/FileCap/FsNodeCap
│   ├── clocks/              # waos-cap-clocks: MonotonicClock/SystemClock + HostClock/SimulatedClock
│   ├── random/              # waos-cap-random: RandomSource + HostRandom/SeededRandom
│   ├── spawn/               # waos-cap-spawn: Executable trait, SchemeResolver/InMemoryResolver, LocalSpawner
│   └── packages/            # waos-cap-packages: multi-component Package, Dir/ScopedPackageStore, PackageRunner, PackageResolver
└── bridges/                 # Standalone WIT bridges via Wasmtime HasData (`waos-bridge-*`)
    ├── waos-kernel/         # waos-bridge-waos-kernel: waos:kernel/{handles,namespace,process}
    ├── wasi-fs/             # waos-bridge-wasi-fs
    ├── wasi-cli/            # waos-bridge-wasi-cli
    ├── wasi-clocks/         # waos-bridge-wasi-clocks
    └── wasi-random/         # waos-bridge-wasi-random
```

## Key Decisions

1. **Path-based `Namespace` (`/fs/...` + `/svc/...`) backed by a single `HandleTable`.**
   - `job.create_process(name, env)` installs every initial capability into `Process::handles()` and binds its path in `Process::namespace()`.
   - Lookups always locate by exact path (`/svc/clocks.monotonic`) or prefix (`/fs`); `HandleTable::get::<T>` only performs safety type checking, never type-scanning.
   - `Process` is placed directly in Wasmtime's `Store<Process>` (no extra `ProcessContext` wrapper); native Rust processes and Wasm bridges read the exact same `Process`.

2. **Rights & Live Revocation live in the capability layer, not the Wasm bridge.**
   - `waos-kernel` provides hierarchical `RevokeGate` / `RevokeToken`.
   - `waos-cap-files` is the sole owner of filesystem rights and revocation checks (`DirCap`/`FileCap`).

3. **Each WIT bridge is decoupled via Wasmtime `HasData` and owns its registration helper.**
   - `waos-runner-wasm` depends only on `waos-kernel` and `wasmtime`.
   - Each bridge (`waos-bridge-*`) projects `&mut Process` into a local view (`FsView`, `CliView`, `ClocksView`, `RandomView`) and exposes typed registration helpers (`mount`, `with_stdio`, `with_clocks`, `with_random`) so namespace paths stay private.
