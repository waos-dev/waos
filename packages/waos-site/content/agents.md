# Build or Port an App on WaOS

Follow this playbook step by step. Ask the user only when installing host tooling or when a design decision is genuinely ambiguous.

## 1. Toolchain & `waos` binary

WaOS runs **WebAssembly Components** targeting **WASI 0.3.0** (`wasm32-wasip3`) on Wasmtime 51.

- **Rust guest toolchain:** pin `nightly-2026-11-15` with target `wasm32-wasip3` in `rust-toolchain.toml` (or invoke `rustup run nightly-2026-11-15 cargo build --release --target wasm32-wasip3`).
- **`waos` unified binary:** one executable serves both the desktop GUI shell and the headless CLI (`waos run`, `waos ext`, `waos pack`, `waos install`, `waos list`, `waos source`, `waos repo index`, `waos repo serve`). Build from source with `cargo build -p waos-app --bin waos` (or headless Linux CLI with `cargo build -p waos-cli --bin waos-headless`).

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

## 3. Porting a CLI / TUI Tool (`waos-dev/ports`)

Add a self-contained recipe in `waos-dev/ports` under `<id>/` (e.g. `waos.app/ripgrep/`):
- `manifest.toml` — package metadata and `[components.<cmd>]`
- `build.sh <work-dir> <stage-dir>` — fetches pinned upstream source, compiles `wasm32-wasip3`, copies `.wasm` into `$2/bin/`
- `test.sh <waos-bin> <packages-dir>` — smoke-tests real behavior via `"$1" run --packages "$2" pkg://<id> -- ...`

Run the 5-stage verification harness:

```sh
./verify.sh waos.app/<slug>
```

It builds, packs `.wapk`, writes `index.json`, installs with SHA-256 verification into a clean temporary store, and runs `test.sh`.

### Common Rust & C fixes on `wasm32-wasip3`

- **C allocator or C regex failures (`libmimalloc-sys`, `jemalloc`, `onig_sys`)**: build with `--no-default-features` and enable pure-Rust alternatives (e.g. `syntect` `regex-fancy`).
- **`getrandom 0.3.x` WASI error**: run `cargo update -p getrandom` (upgrades to `0.4.x`, which supports `wasm32-wasip3`).
- **Component imports `wasi:io/error@0.2.12` / `wasi:random/random@0.2.12`**: a transitive crate pulled `getrandom 0.2.x` (`wasi_snapshot_preview1`); patch `[patch.crates-io]` with `getrandom = { path = "<ports-repo>/_patches/getrandom-0.2" }` to delegate cleanly to `getrandom 0.4` (`wasi:random@0.3.0`).
- **HTTP / HTTPS clients (`reqwest`, `openssl-sys`, `native-tls`)**: patch `reqwest` to the WaOS4 fork (`waos4` branch — supports both async and `reqwest::blocking` + `multipart` over `wasi:http@0.3.0` using host TLS and system proxy). Skip default hop-by-hop `Connection` headers (`wasi:http` forbids them) and return an explicit error on unsupported native TLS/proxy flags.
- **Pure C / ANSI C tools (e.g. `waos.app/lua`)**: compile with `wasi-sdk 34+` using `--target=wasm32-wasip3 -O2 -fwasm-exceptions -mllvm -wasm-enable-sjlj -mllvm -wasm-use-legacy-eh=false` and link `-lsetjmp -lwasi-emulated-signal -lwasi-emulated-process-clocks`.
- **Threads**: WASI 0.3 components are single-threaded; configure single-threaded execution where needed.
- **Pipe `EPIPE` in shell tests**: capture output before `grep -q` (`OUT="$(waos run ...)" && printf '%s\n' "$OUT" | grep -q ...`).

## 4. Porting or Building a GUI App

WaOS exposes portable `wasdk:*` WIT interfaces (`views`, `gpu`, `audio`, `fonts`, `clipboard`, `data-transfer`, `file-picker`, `file-watcher`, `opener`, `system`) plus standard WASI 0.3 (`filesystem`, `clocks`, `random`, `http`, `sockets`).

For Rust GUI apps using `winit` / `egui` / `wgpu` / `reqwest` / `rfd` / `arboard` / `fontdb` / `dirs` / `sys-locale` / `webbrowser`, patch `[patch.crates-io]` to the WaOS4 (`waos4` branch) forks along with `wasdk` and `wasdk-wgpu` (see https://waos.app/docs/porting/ruffle).

## 5. Fast Test & Distribution Loop

```sh
# Direct .wasm test (http & sockets enabled by default; mount files explicitly with --ro/--rw)
waos run target/wasm32-wasip3/release/my-tool.wasm --ro /work=. -- --version

# Direct GUI .wasm test + live inspection / automation via `waos ext`
waos --ignore-input --focus true --in-sight true target/wasm32-wasip3/release/my-gui-app.wasm &
waos ext ps                                                 # lifecycle, view size/scale, in_sight, overrides, queued input
waos ext logs my-gui-app                                    # captured stdout/stderr ring buffer (read-only)
waos ext screenshot my-gui-app --out frame.png              # capture raw guest WebGPU frame (read-only)
waos ext input my-gui-app click 320 240                     # click / move / scroll / key / type / focus / close
waos ext emulate my-gui-app --ignore-input false --focus auto --in-sight auto
waos ext input my-gui-app close                             # graceful close

# Pack, index, serve over LAN, and install
waos pack ./my-app -o dist/github.com-alice-notes-0.1.0.wapk
waos repo index ./dist
waos repo serve ./dist --port 8080
waos install github.com/alice/notes --source http://127.0.0.1:8080
```

Read https://waos.app/docs/porting and https://waos.app/docs/reference for full capability details and WIT signatures.
