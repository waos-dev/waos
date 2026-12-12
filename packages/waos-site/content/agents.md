# Build or Port an App on WaOS

Follow this playbook step by step. Ask the user only when installing host tooling or when a design decision is genuinely ambiguous.

## 1. Toolchain & `waos` binary

WaOS runs **WebAssembly Components** targeting **WASI 0.3.0** (`wasm32-wasip3`) on Wasmtime 51.

- **Rust guest toolchain:** pin `nightly-2026-11-15` with target `wasm32-wasip3` in `rust-toolchain.toml` (or invoke `rustup run nightly-2026-11-15 cargo build --release --target wasm32-wasip3`).
- **`waos` unified binary:** one executable serves both the desktop GUI shell and the headless CLI (`waos run`, `waos pack`, `waos install`, `waos list`, `waos source`, `waos repo index`, `waos repo serve`). Build from source with `cargo build -p waos-app --bin waos` (or headless Linux CLI with `cargo build -p waos-cli --bin waos-headless`).

## 2. Package Identity & Layout (`.wapk`)

Use a Go-style publisher-path **package ID** (`<publisher-authority>/<slug>`, such as `waos.app/ripgrep`, `waos.app/jaq`, `waos.app/ruffle`, `github.com/alice/notes`) and name CLI components after their command (not `"main"`) so `/bin/<cmd>` is clean:

```toml
id = "waos.app/ripgrep"
slug = "ripgrep"
name = "ripgrep"
version = "16.0.0"
description = "Recursively searches directories for a regex pattern"
homepage = "https://github.com/BurntSushi/ripgrep"
repository = "https://github.com/BurntSushi/ripgrep"
license = "MIT OR Unlicense"
default = "rg"

[components.rg]
entry = "bin/rg.wasm"
presentation = "terminal"
```

Set `presentation = "window"` and include `icon = "assets/icon.png"` for GUI apps.

## 3. Porting a CLI / TUI Tool (`ports/`)

Add a self-contained recipe under `ports/<id>/` (e.g. `ports/waos.app/ripgrep/`):
- `manifest.toml` — package metadata and `[components.<cmd>]`
- `build.sh <work-dir> <stage-dir>` — fetches pinned upstream source, compiles `wasm32-wasip3`, copies `.wasm` into `$2/bin/`
- `test.sh <waos-bin> <packages-dir>` — smoke-tests real behavior via `"$1" run --packages "$2" pkg://<id> -- ...`

Run the 5-stage verification harness:

```sh
./ports/verify.sh waos.app/<slug>
```

It builds, packs `.wapk`, writes `index.json`, installs with SHA-256 verification into a clean temporary store, and runs `test.sh`.

### Common Rust fixes on `wasm32-wasip3`

- **C allocator failures (`libmimalloc-sys`, `jemalloc`)**: build with `--no-default-features` and enable only pure-Rust features.
- **`getrandom 0.3.x` WASI error**: run `cargo update -p getrandom` (upgrades to `0.4.x`, which supports `wasm32-wasip3`).
- **`openssl-sys` / `native-tls`**: switch to `rustls` or patch `reqwest` to the WaOS4 fork (`wasi:http@0.3.0`).
- **Threads**: WASI 0.3 components are single-threaded; configure single-threaded execution where needed.
- **Pipe `EPIPE` in shell tests**: capture output before `grep -q` (`OUT="$(waos run ...)" && printf '%s\n' "$OUT" | grep -q ...`).

## 4. Porting or Building a GUI App

WaOS exposes portable `wasdk:*` WIT interfaces (`views`, `gpu`, `audio`, `fonts`, `clipboard`, `data-transfer`, `file-picker`, `file-watcher`, `opener`, `system`) plus standard WASI 0.3 (`filesystem`, `clocks`, `random`, `http`, `sockets`).

For Rust GUI apps using `winit` / `egui` / `wgpu` / `reqwest` / `rfd` / `arboard` / `fontdb` / `dirs` / `sys-locale` / `webbrowser`, patch `[patch.crates-io]` to the WaOS4 (`waos4` branch) forks along with `wasdk` and `wasdk-wgpu` (see https://waos.app/docs/porting/ruffle).

## 5. Fast Test & Distribution Loop

```sh
# Direct .wasm test (http & sockets enabled by default; mount files explicitly with --ro/--rw)
waos run target/wasm32-wasip3/release/my-tool.wasm --ro /work=. -- --version

# Pack, index, serve over LAN, and install
waos pack ./my-app -o dist/github.com-alice-notes-0.1.0.wapk
waos repo index ./dist
waos repo serve ./dist --port 8080
waos install github.com/alice/notes --source http://127.0.0.1:8080
```

Read https://waos.app/docs/porting and https://waos.app/docs/reference for full capability details and WIT signatures.
