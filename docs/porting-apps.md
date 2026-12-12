# Porting Apps to WaOS4

This guide describes how to compile, package, test, and distribute CLI, TUI, and GUI applications for WaOS4. It is written so both humans and autonomous coding agents can port an upstream program end-to-end against a single `waos` binary.

## 1. Runtime & Target

WaOS4 runs **WebAssembly Components** targeting **WASI 0.3.0** (`wasm32-wasip3`) on Wasmtime 51.

- **Rust**: use `rustup run nightly-2026-11-15 cargo build --release --target wasm32-wasip3` (pin `nightly-2026-11-15` + `wasm32-wasip3` in `rust-toolchain.toml`) to emit a `.wasm` component exporting `wasi:cli/run@0.3.0`.
- **C / C++**: compile with a WASI 0.3 SDK / `wasm-tools component new` to a component exporting `wasi:cli/run@0.3.0`.
- **No host assumptions**: guests only see capabilities mounted into their namespace (`wasi:*` and `wasdk:*`). Do not assume arbitrary host filesystem access or `/proc`.

### Available Capabilities

| Category | Standard / WaSDK Interfaces | Default Policy |
| --- | --- | --- |
| CLI & I/O | `wasi:cli/*@0.3.0` (`stdin`, `stdout`, `stderr`, `environment`, `exit`) | Granted by default |
| Clocks & Random | `wasi:clocks/*@0.3.0`, `wasi:random/*@0.3.0` | Granted by default |
| Networking (TCP/UDP/DNS) | `wasi:sockets/*@0.3.0` | Granted by default (`sockets`, revocable) |
| HTTP / HTTPS Client | `wasi:http/{types,client}@0.3.0` | Granted by default (`http`, revocable) |
| Filesystem | `wasi:filesystem/*@0.3.0` | Explicit via `--ro` / `--rw`, powerbox `file-picker`, or app `/data` storage |
| Terminal / PTY | `waos:terminal/*` (size, raw mode, child PTY) | Automatic in interactive TTY |
| Packages & Spawning | `waos:kernel/process`, `waos:permissions/broker` | Prompted / `--allow packages.read`, `packages.manage` |
| GUI & Desktop | `wasdk:views/*`, `wasdk:gpu/*`, `wasdk:fonts/*`, `wasdk:clipboard/*`, `wasdk:file-picker/*`, `wasdk:opener/*`, `wasdk:audio/*`, `wasdk:system/*` | Granted by default for desktop/mobile window apps (revocable) |

> **Current platform boundaries:**
> - **Host process inspection** (for tools like `htop`) is not yet exposed as a capability; WaOS will expose a read-only `process.list` capability rather than emulating Linux `/proc`.
> - **Hardware video decoding** (`wasdk:video-decoders`) is not yet implemented; multimedia apps should fall back to software decoders.

## 2. Package Identity & Layout (`.wapk`)

WaOS4 separates **machine identity**, **human short name**, and **shell commands**:

1. **Canonical `id` (Go-style publisher path)**: `<publisher-authority>/<name>`, e.g.:
   - Official WaOS ports: `waos.app/ripgrep`, `waos.app/jaq`, `waos.app/zed`, `waos.app/ruffle`
   - Community GitHub release: `github.com/<owner>/<repo>`
   - Independent domain publisher: `<domain>/<name>` (served via RFC 8615 `https://<domain>/.well-known/waos/index.json`)
   - Note: `id` identifies **who publishes the WaOS package**; upstream source lives in `repository`.
2. **Short name (`slug`, optional)**: defaults to the last path segment of `id` (`ripgrep`, `jaq`, `zed`). Users run `waos install ripgrep` / `waos uninstall ripgrep` without typing the full `id`; if two subscribed sources conflict on a short name, WaOS reports both full IDs to disambiguate.
3. **Shell commands (`[components.<cmd>]`)**: every component named `<cmd> != "main"` is projected into `/bin/<cmd>` and listed in `index.json`'s `commands` array.

A `.wapk` file is a standard ZIP archive containing `manifest.toml`, one or more `.wasm` components, and optional assets:

```text
ripgrep/
├── manifest.toml
├── bin/
│   └── rg.wasm
└── assets/
    └── icon.png          # optional (PNG / WebP / JPEG; recommended for window apps)
```

### CLI `manifest.toml`

```toml
id = "waos.app/ripgrep"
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

### GUI `manifest.toml`

```toml
id = "waos.app/ruffle"
name = "Ruffle"
version = "0.8.0"
description = "Flash Player emulator written in Rust"
homepage = "https://ruffle.rs"
repository = "https://github.com/waos-dev/ruffle"
license = "MIT OR Apache-2.0"
icon = "assets/icon.png"
default = "ruffle"

[components.ruffle]
entry = "bin/ruffle.wasm"
presentation = "window"
```

Rules:
- `id` must be a clean relative path of 1–6 segments (no leading/trailing `/`, no `..`, no hidden `.` segments, no `#`, `:`, `\`, or whitespace).
- Installed packages are stored in nested directories under `~/.waos/packages/<id>/` (e.g. `~/.waos/packages/waos.app/ripgrep/`).
- `components` must declare at least one entry; multi-binary packages (such as `waos.app/coreutils`) declare multiple `[components.<cmd>]` entries addressed as `pkg://<id>#<cmd>` or `/bin/<cmd>`.
- `presentation` defaults to `"terminal"`; `"window"` packages appear in desktop and mobile launchers.

## 3. Recipe Workflow (`ports/`)

For CLI and TUI programs, add a self-contained recipe under `ports/<id>/` (e.g. `ports/waos.app/<slug>/`):

```text
ports/waos.app/<slug>/
├── manifest.toml   # Canonical id, metadata & [components.<cmd>]
├── build.sh        # Fetches pinned source, builds wasm32-wasip3, copies into $2/bin/
└── test.sh         # Smoke tests installed pkg://<id> using $1 (waos) and $2 (--packages dir)
```

Reference ports in this repository:
- [ports/waos.app/ripgrep](file:///Users/mac/code/waos4/ports/waos.app/ripgrep/manifest.toml) — zero-patch Rust CLI.
- [ports/waos.app/jaq](file:///Users/mac/code/waos4/ports/waos.app/jaq/manifest.toml) — disables C allocator (`--no-default-features`) and upgrades `getrandom` for `wasm32-wasip3`.

Run the single-command verification harness (builds, packs `.wapk`, indexes `index.json`, installs with SHA-256 verification into an isolated temp store, and executes `test.sh`):

```sh
cargo build -p waos-app --bin waos

./ports/verify.sh waos.app/ripgrep
./ports/verify.sh waos.app/jaq
```

### Direct `.wasm` Smoke Test

```sh
waos run target/wasm32-wasip3/release/my-tool.wasm \
  --ro /work=. \
  --env RUST_LOG=info \
  -- --version
```

## 4. Common Rust Porting Fixes (`wasm32-wasip3`)

| Symptom | Cause | Standard Fix |
| --- | --- | --- |
| `libmimalloc-sys` / `tikv-jemalloc-sys` fails with missing C headers (`wchar.h`, etc.) | Default features enable a C global allocator | Build with `--no-default-features` (re-enabling only pure-Rust features) |
| `getrandom 0.3.x`: `Unknown version of WASI (only previews 1 and 2 are supported)` | `getrandom < 0.4` lacks `wasm32-wasip3` support | Run `cargo update -p getrandom` (upgrades to `0.4.x` which supports WASI 0.3) |
| `openssl-sys` / `native-tls` fails to compile | C OpenSSL dependency | Switch crate features to `rustls` or patch `reqwest` to the WaOS4 fork (`wasi:http@0.3.0`) |
| `std::thread::spawn` panics at runtime | Single-threaded WASI component | Configure single-threaded mode (e.g. `--threads 1` / disable `rayon`) |
| `rg: I/O error (os error 29)` when piped into `grep -q` | Downstream reader closed pipe early (`EPIPE`) | Capture output first (`OUT="$(waos run ...)"`) before piping to `grep -q` |
| GUI / HTTP / Clipboard / File Dialog crates need WaOS4 backends | Standard crates lack `target_os = "wasi"` backends | Patch `[patch.crates-io]` to the WaOS4 forks (`waos4` branch): `winit`, `egui`, `reqwest`, `rfd`, `arboard`, `fontdb`, `dirs-rs`, `sys-locale`, `webbrowser-rs`, plus `wasdk` and `wasdk-wgpu` |

## 5. Static Package Sources & Unified `waos install`

A WaOS package source is any static folder or HTTP(S) endpoint serving `.wapk` files, extracted `icons/`, and `index.json`:

```json
{
  "packages": [
    {
      "id": "waos.app/ripgrep",
      "slug": "ripgrep",
      "name": "ripgrep",
      "version": "16.0.0",
      "description": "Recursively searches directories for a regex pattern",
      "homepage": "https://github.com/BurntSushi/ripgrep",
      "repository": "https://github.com/BurntSushi/ripgrep",
      "license": "MIT OR Unlicense",
      "presentation": "terminal",
      "commands": ["rg"],
      "package": "waos.app-ripgrep-16.0.0.wapk",
      "size": 5884759,
      "sha256": "<64-char-hex-sha256>"
    }
  ]
}
```

WaOS pre-configures `list.waos.app` on first run and unifies source and package resolution:

```sh
# Short name (resolved via configured sources, e.g. list.waos.app)
waos install ripgrep
waos install rg

# Direct publisher path (works even without `waos source add`, like `go install`)
waos install github.com/alice/notes
waos install alice.dev/notes

# Local repo index & LAN server (install onto iOS/Android over Wi-Fi)
waos repo index ./repo
waos repo serve ./repo --port 8080
```

Every `.wapk` fetched from a source is SHA-256 verified against `index.json` before extraction.

## 6. Checklist for Porting Agents

Before finishing a port, verify:

1. `ports/waos.app/<slug>/manifest.toml` uses canonical `id = "waos.app/<slug>"`, accurate metadata (`version`/`description`/`homepage`/`repository`/`license`), and named `[components.<cmd>]`.
2. `./ports/verify.sh waos.app/<slug>` exits with status `0` (covering build, pack, `index.json`, SHA-256 verified install, and `test.sh`).
3. `test.sh` exercises real functionality (mounted files via `--ro` or piped stdin), not just `--help`.
4. No build artifacts (`target/`, `_work/`, `_out/`, `.wapk`) are committed to git.
