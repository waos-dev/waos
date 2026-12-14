# WaOS Engineering Guidelines

This document defines the architectural invariants and coding rules for this repository.

## Workspace Layout

- `crates/` — core runtime (`waos-kernel`, `waos-runner-wasm`, `waos-boot`, `waos-test-programs`).
- `capabilities/` — runner-agnostic capability crates (`waos-cap-*`). **Must have zero Wasmtime or WIT dependencies.**
- `bridges/` — independent WIT bridges (`waos-bridge-*`) projecting capabilities onto `wasmtime::Store<ProcessHandle>`.
- `apps/` — host shell and CLI (`apps/waos` producing the unified `waos` binary; `apps/cli` providing the reusable `waos-cli` library and standalone `waos-headless` binary).
- `sdk/` — guest-side Rust SDKs and UI framework adapters (`wasdk`, `wasdk-adapter-*`).
- `examples/` — standalone `wasm32-unknown-unknown` guest components built automatically by `crates/test-programs/build.rs`.

## Core Principles

1. **Essential complexity only.** Eliminate accidental complexity. Express every essential rule once in code with a single clear owner rather than spreading checks across layers.
2. **Root-cause fixes over patchwork.** Always trace bugs and design flaws to their systemic root cause and fix the underlying invariant or ownership boundary—never pile on surface workarounds, ad-hoc special cases, or duplicate state.
3. **No heuristics or indirect inference.** Never infer a property or capability from correlated signals (e.g. guessing terminal attachment from `stdin && stdout`). Express the fact directly on the owning capability, handle interface, or explicit contract.
4. **Strict crate boundaries.**
   - `capabilities/*` must have zero Wasmtime or WIT dependencies.
   - `apps/*` talk only to `waos-boot` and `capabilities/*`—never depend on `wasmtime` or `bridges/*` directly.
5. **Single owner per invariant.**
   - Built-in bridge registration lives only in `waos-boot`.
   - Permission checks and live revocation (`RevokeGate` / `RevokeToken`) live in `capabilities/*`, never inside WIT bridges.
   - `ProcessHandle::namespace()` is the single source of truth for what a process can access. Lookups always resolve by path or path prefix first—never scan `HandleTable` by type.
   - Service capabilities follow the 1:1 convention `<capability>` ↔ `/svc/<capability>` (e.g. `"packages.read"` → `"/svc/packages.read"`, `"process.spawn"` → `"/svc/process.spawn"`), owned by each `capabilities/*` crate. Separate read/write permissions map to separate `/svc/*` endpoints rather than runtime flag checks.
   - Do not add mirrored query APIs when state is already expressed by `Namespace` or kernel objects.
6. **Consistent capability naming.**
   - **`*Handle`** (`JobHandle`, `ProcessHandle`, `DirHandle`, `FileHandle`, `FsHandle`) — typed, rights-checked, revocable capability handles passed across `Namespace` and `HandleTable`.
   - **`HandleId`** — the process-local `u32` slot index inside `HandleTable`.
   - **Plain domain names** (`Job`, `Process`, `Directory`, `File`, `Node`, `Terminal`, `PackageStore`, ...) — underlying kernel objects or capability traits without a redundant `Backend`/`Object` suffix.
   - **`Host*` / `Simulated*`** (`HostDirectory`, `HostClock`, `HostTerminal`, `SimulatedClock`, `SimulatedTerminal`) — concrete host OS vs deterministic test implementations.
7. **No `unsafe`.** `unsafe_code = "forbid"` is enforced workspace-wide.

## WIT Forward-Compatibility Rules

WaOS WIT interfaces are designed to evolve without breaking existing guest components:

1. **No closed `enum` or `variant` for extensible domains.** Capability names, error categories, event kinds, and option keys must use namespaced strings (e.g. `"packages.read"`, `"packages.spawn"`, `"fs.directory"`), not closed `enum`/`variant` types that break compatibility whenever a new case is added.
2. **Use `resource` + additive methods for extensible options.** Do not pack growing optional parameters into a `record`. Model configuration/request payloads as a `resource` (e.g. `resource request` with `set-reason`, `set-option`, and future typed setters). Adding a new method is backwards-compatible for existing callers.
3. **Additive-only within an interface version.** Never remove or alter existing function signatures, parameter orders, or `record` fields within a released version. Breaking changes require a new interface version.
4. **Minimal return shapes.** Prefer simple results (`result<T, string>`, handles, or bound namespace paths) over complex structs that leak host internals.
5. **Namespace split (`wasdk:*` vs `waos:*`).**
   - `wasdk:*` — generic WebAssembly application interfaces (`wasdk:views`, `wasdk:fonts`, `wasdk:gpu`, ...). Must stay decoupled from each other and have zero `waos:kernel` dependencies.
   - `waos:*` — WaOS kernel/OS primitives and cross-subsystem handle interop (`waos:kernel/*`, `waos:packages/*`, `waos:permissions/*`, `waos:views/handles`, `waos:gpu/surface-handles`).
6. **Unified observation (`watch-xxx` streams vs one-shot `wait`).**
   - Continuous observation uses `watch-xxx: func() -> stream<...>` (or bare `stream` for coalescing state notifications paired with a snapshot getter `xxx()`, backed by `tokio::sync::watch` so slow consumers never accumulate queues and never need synthetic list diffs). Stream end (`None`) uniformly signals revocation or shutdown.
   - One-shot completion stays `async func` or `future<T>` (e.g. `child.wait()`, `device.lost()`, `clocks.wait-for()`).

## Shell UI Guidelines

For all work in `apps/waos/src/ui/` and `apps/waos/src/host/`, follow [docs/ui-design.md](docs/ui-design.md):

1. **Essential UI only.** Zero decorative chrome; express each state once (never repeat the same status across dots, text labels, toolbar counters, and filter chips).
2. **Unified Cupertino foundation.** Follow system Light/Dark dynamically via `WaosTheme::from_context` and prefer native Waft / `waft-cupertino` widgets and platform scroll/windowing physics over custom approximations.
3. **Visual verification & live inspection.** Alongside `WidgetTester` tests, launch GUI guests with per-view emulation flags (`--ignore-input`, `--focus true`, `--in-sight true` — ignores physical input with a one-click `Unlock` pill and keeps frames/focus live across occlusion) and inspect/drive them with `waos ext`:
   ```sh
   waos --ignore-input --focus true --in-sight true path/to/app.wasm
   waos ext list                                               # discover running WaOS processes and extensions
   waos ext ps                                                 # inspect app lifecycles, view metrics, in_sight, overrides, queue depth
   waos ext logs <app> [--tail <bytes>]                        # read captured guest stdout/stderr ring buffer
   waos ext screenshot <app | --view <id>> --out frame.png     # capture raw guest WebGPU frame (read-only, unaffected by host overlay)
   waos ext input <app | --view <id>> <click x y | move x y | scroll x y dx dy | key <logical> | type <text> | focus | close>
   waos ext emulate <app | --view <id>> [--ignore-input true|false] [--focus true|false|auto] [--in-sight true|false|auto]
   waos ext call ext.waft.debugDumpApp                         # call any underlying Waft inspector extension
   ```
   `ps`, `logs`, and `screenshot` are strictly read-only and never wake suspended apps.

## Testing & Verification

- Keep tests deterministic and fast (no real `sleep`; use `SimulatedClock`, `SeededRandom`, and `tokio::sync::Notify`).
- Before finishing any change, run:
  ```sh
  cargo fmt --all
  cargo clippy --workspace --all-targets -- -D warnings
  cargo test
  ```
