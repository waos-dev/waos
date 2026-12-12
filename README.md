# WaOS

**Real desktop apps. On your terms.**

WaOS is a capability-based user-space operating system that runs desktop applications and CLI tools compiled to **WebAssembly Components (WASI 0.3 / `wasm32-wasip3`)** across macOS, Windows, Linux, iOS, and Android.

- **Permissions you control live** — Every process runs in an isolated `/fs` + `/svc` namespace. Grant individual folders or capabilities on demand, and revoke them at runtime without restarting.
- **Native speed, not a web wrapper** — Hardware WebGPU, native OS windows (desktop), Safari-style tab deck (iOS), multi-task activities (Android), Web Audio, fonts, clipboard, and IME, backed by Wasmtime AOT code caching.
- **One `.wapk`, every device** — A single self-contained package runs across desktop and mobile with clean uninstall and zero background clutter.
- **Open distribution** — Install short names from `list.waos.app`, open a local `.wapk`, or pull directly from `github.com/<owner>/<repo>` or any `.well-known/waos/index.json` domain.

Docs & porting playbook: **[waos.app](https://waos.app)** · **[waos.app/docs](https://waos.app/docs)** · **[waos.app/agents.md](https://waos.app/agents.md)**

---

## Quick Start

Requires the Rust nightly toolchain pinned in [`rust-toolchain.toml`](rust-toolchain.toml) (`nightly-2026-11-15` with target `wasm32-wasip3`):

```sh
# Build the unified `waos` binary (GUI launcher + headless CLI + package manager)
cargo build -p waos-app --bin waos

# Or build the headless CLI binary (CI / Linux servers / porting agents)
cargo build -p waos-cli --bin waos-headless
```

### Run & Manage Packages

```sh
# Launch the desktop shell (or `--phone` for the mobile Deck preview)
waos
waos --open ruffle

# Install from list.waos.app, a local .wapk, or directly from GitHub Releases
waos install ripgrep
waos install github.com/owner/repo

# Run an installed CLI tool or raw .wasm component
waos run rg --ro /work=. -- "TODO" /work
waos run target/wasm32-wasip3/release/my-tool.wasm -- --version

# Pack, index, and serve your own static package source
waos pack ./my-app -o dist/github.com-owner-myapp-0.1.0.wapk
waos repo index ./dist
waos repo serve ./dist --port 8080
```

---

## Repository Layout

| Directory | Purpose |
| --- | --- |
| `crates/kernel` | Capability-based processes, jobs, namespaces (`/fs`, `/svc`), and live `RevokeGate` |
| `crates/boot` | `System`, `AppManager`, `AppCatalog`, AOT code cache, and persistent app containers |
| `capabilities/` | Modular OS capability crates (`files`, `packages`, `http`, `sockets`, `gpu`, `audio`, `views`, `terminal`, `permissions`, …) |
| `bridges/` | WASI 0.3 & `wasdk:*` / `waos:*` WIT definitions and Wasmtime host bindings |
| `sdk/` | Guest Rust SDK (`wasdk`, `wasdk-wgpu`, `wasdk-adapter-waft`) |
| `apps/waos` | Unified cross-platform `waos` binary (macOS / Windows / Linux / iOS / Android shell + CLI) |
| `apps/cli` | Headless `waos-headless` runner, packager, and static repo server |
| `ports/` | Reproducible CLI/TUI port recipes and 5-stage `./ports/verify.sh` harness |
| `packages/waos-site` | Website and documentation (`waos.app`, Next.js + Fumadocs) |
| `docs/` | Architecture, shell UI design language, and [app porting guide](docs/porting-apps.md) |

---

## Porting Apps

See [`docs/porting-apps.md`](docs/porting-apps.md) or point a coding agent at `https://waos.app/agents.md`. Verify any recipe under `ports/<publisher>/<slug>/` end-to-end:

```sh
./ports/verify.sh waos.app/ripgrep
./ports/verify.sh waos.app/jaq
```
