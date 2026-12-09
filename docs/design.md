# WaOS 4 Architecture

WaOS 4 is a flat hosted capability OS base: **in-process Rust trait capabilities + WASI 0.3 async at the Wasm boundary, zero in-process channels/ports, and a single per-process handle table**.

## Workspace Layout

```text
waos4/
├── crates/                  # Core kernel, runners, and CLI entrypoint
│   ├── kernel/              # waos-kernel: Job, Process, ProcessEnv, StartupTable, HandleTable, RevokeGate
│   ├── runner-wasm/         # waos-runner-wasm: Engine, Linker<ProcessContext>, Interface
│   └── cli/                 # waos-cli: `waos run`
├── capabilities/            # Runner-agnostic Rust capabilities (zero Wasm/WIT, `waos-cap-*`)
│   ├── files/               # waos-cap-files: Directory/File + DirCap/FileCap/FsNodeCap
│   └── clocks/              # waos-cap-clocks: MonotonicClock/SystemClock + HostClock/SimulatedClock
└── bridges/                 # Standalone WIT bridges via Wasmtime HasData (`waos-bridge-*`)
    ├── wasi-fs/             # waos-bridge-wasi-fs
    ├── wasi-cli/            # waos-bridge-wasi-cli
    └── wasi-clocks/         # waos-bridge-wasi-clocks
```

## Key Decisions

1. **Single handle table per process (`Process::handles()`).**
   - `ProcessEnv::install` places every initial capability (directories, stdio, clocks, etc.) into `Process::handles()` and returns a `StartupTable` (`name -> Handle`).
   - Every capability a process holds—initial or dynamically opened—has a `Handle(u32)` in the same table, making future `spawn` delegation uniform and ensuring `Process` exit drops everything via `close_all()`.

2. **Rights & Live Revocation live in the capability layer, not the Wasm bridge.**
   - `waos-kernel` provides hierarchical `RevokeGate` / `RevokeToken`.
   - `waos-cap-files` is the sole owner of filesystem rights and revocation checks (`DirCap`/`FileCap`).

3. **Each WIT bridge is decoupled via Wasmtime `HasData` and owns its registration helper.**
   - `waos-runner-wasm` depends only on `waos-kernel` and `wasmtime`.
   - Each bridge (`waos-bridge-*`) projects `&mut ProcessContext` into a local view (`FsView`, `CliView`, `ClocksView`) and exposes typed registration helpers (`mount`, `with_stdio`, `with_clocks`) so capability key names stay private.
