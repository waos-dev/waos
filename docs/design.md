# WaOS 4 Architecture

WaOS 4 is a flat hosted capability OS base: **in-process Rust trait capabilities + WASI 0.3 async at the Wasm boundary, zero in-process channels/ports, and no premature App/Component tree abstraction**.

## Layering

```text
┌──────────────────────────────────────────────────────────┐
│  waos-cli (host entrypoint; future GUI/app layer sits    │
│  here once manifests & permission UI exist)              │
├────────────────────────────┬─────────────────────────────┤
│  waos-bridge-wasi-fs       │  waos-bridge-wasi-cli       │
│  Standalone crate via      │  Standalone crate via       │
│  Wasmtime HasData view     │  Wasmtime HasData view      │
├────────────────────────────┴─────────────────────────────┤
│  waos-runner-wasm (Zero WASI / FS coupling)              │
│  Engine, Linker<ProcessContext>, ProcessEnv, Interface   │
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

## Key Decisions

1. **Everything granted to a process is a Capability (`ProcessEnv::capabilities`).**
   - No artificial split between `mounts` and `services`. Directories (`"/home"`, `"/pkg"`), stdio (`"cli.stdout"`), clocks, or remote proxies all enter through `ProcessEnv::capability(name, object)`.
   - Each bridge owns its capability registration helper (`mount`, `with_stdio`) so key names stay private.

2. **Rights & Live Revocation live in the capability layer, not the Wasm bridge.**
   - `waos-kernel` provides hierarchical `RevokeGate` / `RevokeToken` (the in-process equivalent of a server closing its channel endpoint).
   - `waos-files` provides `DirCap` / `FileCap` / `FsNodeCap` carrying monotonic rights + `RevokeToken`.
   - `HandleTable` and WASI `descriptor` resources both reference `Arc<FsNodeCap>` directly.

3. **`waos-runner-wasm` is decoupled from all WIT interfaces via Wasmtime `HasData`.**
   - Each WIT bridge lives in its own crate and projects `&mut ProcessContext` into a local view struct (`FsView`, `CliView`).

4. **Stay at the `Job` / `Process` level until higher-level App concepts are actually needed.**
   - Callers (like `waos-cli`) directly create a `Job`, `Process`, `RevokeGate`, and `ProcessEnv`, avoiding premature `AppSpec` / `AppInstance` wrappers.
