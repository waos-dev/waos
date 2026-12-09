# WaOS 4 Architecture

WaOS 4 keeps WaOS 3's core insight (**in-process Rust trait capabilities + WASI 0.3 async at the Wasm boundary, no in-process channels/ports**) while fixing the four structural cracks found in WaOS 3.

## Layering

```text
┌──────────────────────────────────────────────────────────┐
│  waos-runtime (Assembly & Policy Layer)                  │
│  AppSpec -> per-app Job + per-mount RevokeGate -> Launch │
├────────────────────────────┬─────────────────────────────┤
│  waos-bridge-wasi-fs       │  (future bridges: clocks,   │
│  Standalone crate via      │   sockets, cli, views, gpu) │
│  Wasmtime HasData view     │  Each in its own crate      │
├────────────────────────────┴─────────────────────────────┤
│  waos-runner-wasm (Zero WASI / FS coupling)              │
│  Engine, Linker<HostContext>, ProcessEnv, Interface      │
├────────────────────────────┬─────────────────────────────┤
│  waos-files                │  (future capability crates) │
│  Directory/File traits +   │  Clock, Network, View, ...  │
│  DirCap/FileCap/FsNodeCap  │  All carry Rights +         │
│  (Rights + RevokeToken)    │  RevokeToken                │
├────────────────────────────┴─────────────────────────────┤
│  waos-kernel                                             │
│  Job, Process, HandleTable, Object, RevokeGate/Token     │
└──────────────────────────────────────────────────────────┘
```

## Key Decisions (What Changed from WaOS 3)

1. **Rights & Live Revocation belong in the capability layer, not the Wasm bridge.**
   - `waos-kernel` provides hierarchical `RevokeGate` / `RevokeToken`.
   - `waos-files` provides `DirCap` / `FileCap` / `FsNodeCap` carrying monotonic `DirRights`/`FileRights` + `RevokeToken`.
   - `HandleTable` and WASI `descriptor` resources both reference `Arc<FsNodeCap>` directly—no private `Descriptor` wrapper, no hardcoded `ALL_RIGHTS`, and ready for cross-process `spawn` delegation.

2. **`waos-runner-wasm` is decoupled from all WIT interfaces via Wasmtime `HasData`.**
   - `waos-runner-wasm` depends only on `waos-kernel` and `wasmtime`.
   - Each WIT bridge (`waos-bridge-wasi-fs`, future `waos-bridge-wasi-clocks`, etc.) lives in its own crate and projects `&mut HostContext` into a local view struct (`FsView<'a>`) via `impl HasData for FsHost`.

3. **Structured `ProcessEnv` replaces flat one-shot `Startup`.**
   - `mounts`: repeatable mounted capabilities (e.g. read-only `/pkg`, read-write `/data`).
   - `services`: repeatable named service capabilities.
   - `handoff`: one-shot handles explicitly passed on `spawn`.
   - `args` / `env_vars`: CLI arguments and environment variables.

4. **Real filesystem semantics in `waos-files`.**
   - Cross-subdirectory `rename_to` works across any two `HostDirectory` instances (no `Arc::ptr_eq` limitation).
   - Lock-free concurrent `pread`/`pwrite` on Unix via `rustix::io`.
   - Transparent trait decorators (`Directory` / `File`) make auditing, mocking, and remote-machine proxying zero-cost to plug into `AppSpec`.
