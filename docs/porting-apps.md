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
- [`ports/waos.app/brush`](../ports/waos.app/brush/manifest.toml) — Bash-compatible interactive shell (`waos-dev/brush`).
- [`ports/waos.app/ripgrep`](../ports/waos.app/ripgrep/manifest.toml) — zero-patch Rust CLI.
- [`ports/waos.app/jaq`](../ports/waos.app/jaq/manifest.toml) — disables C allocator (`--no-default-features`) and upgrades `getrandom` for `wasm32-wasip3`.
- [`ports/waos.app/lua`](../ports/waos.app/lua/manifest.toml) — pure ANSI C (`lua 5.4.7`) compiled via `wasi-sdk 34+` with standard Wasm EH `setjmp`/`longjmp` (`-mllvm -wasm-use-legacy-eh=false`).
- [`ports/waos.app/xh`](../ports/waos.app/xh/manifest.toml) — synchronous HTTP/HTTPS CLI using the WaOS4 `reqwest` fork (`reqwest::blocking` + `multipart` over `wasi:http@0.3.0`), `ports/_patches/getrandom-0.2`, and pure-Rust `syntect` (`regex-fancy`).

### Getting `waos` (Prebuilt CLI — Recommended for Porting Agents)

You do **not** need to compile WaOS from source to port and verify packages. Download the prebuilt CLI from the latest GitHub release:

```sh
# Linux x86_64 (zero GUI dependencies, glibc >= 2.35 — works in cloud/CI containers)
curl -fsSL https://waos.app/download/linux | tar -xz
export WAOS_BIN="$PWD/waos"

# macOS arm64 (via GitHub CLI)
gh release download --repo waos-dev/waos -p 'WaOS-*-macos-arm64.tar.gz' -O - | tar -xz
export WAOS_BIN="$PWD/waos"
```

Or build the headless CLI locally without GUI dependencies:

```sh
cargo build -p waos-cli --bin waos-headless
export WAOS_BIN="$PWD/target/debug/waos-headless"
```

The verification harness builds, packs, indexes, and installs the port in an isolated store with SHA-256 verification. It checks that each installed binary links against the supplied host before running `test.sh`. Window apps still need a graphical host for UI testing.

```sh
./ports/verify.sh waos.app/brush "$WAOS_BIN"
./ports/verify.sh waos.app/ripgrep "$WAOS_BIN"
./ports/verify.sh waos.app/jaq "$WAOS_BIN"
./ports/verify.sh waos.app/lua "$WAOS_BIN"
./ports/verify.sh waos.app/xh "$WAOS_BIN"
```

### Direct `.wasm` Smoke Test

```sh
waos run target/wasm32-wasip3/release/my-tool.wasm \
  --ro /work=. \
  --env RUST_LOG=info \
  -- --version
```

## 4. Common Rust & C Porting Fixes (`wasm32-wasip3`)

| Symptom | Cause | Standard Fix |
| --- | --- | --- |
| `libmimalloc-sys` / `tikv-jemalloc-sys` / `onig_sys` fails with C build errors | Default features enable a C dependency | Pass `--no-default-features` and switch to pure-Rust features (e.g. `syntect` `regex-onig` → `regex-fancy`) |
| `getrandom 0.3.x`: `Unknown version of WASI` | `getrandom < 0.4` lacks `wasm32-wasip3` support | Run `cargo update -p getrandom` (upgrades to `0.4.x`) |
| Component imports `wasi:io/error@0.2.12` or `wasi:random/random@0.2.12` | A transitive crate pulls `getrandom 0.2.x` (`wasi_snapshot_preview1`), causing `wasm-component-ld` to inject the WASI P1→P2 adapter | Patch `[patch.crates-io]` with `getrandom = { path = "<repo>/ports/_patches/getrandom-0.2" }` (delegates to `getrandom 0.4` → `wasi:random@0.3.0`) |
| `openssl-sys` / `native-tls` or HTTP client needs host TLS | Guest cannot use native OpenSSL directly | Patch `reqwest` to the WaOS4 fork (`waos4` branch — supports both async and `reqwest::blocking` + `multipart` over `wasi:http@0.3.0` with host TLS & proxy). Reject native-only flags (`--proxy`, `--verify=no`, `--cert`) explicitly rather than silently ignoring them |
| `WaOS refuses the header connection: HeaderError::Forbidden` | `wasi:http` rejects hop-by-hop headers (`connection`, `keep-alive`, `transfer-encoding`, `host`) | Do not inject default `Connection: keep-alive` headers on `target_os = "wasi"` |
| C port fails with `legacy_exceptions feature required for try instruction` | `clang -fwasm-exceptions` defaults to legacy Wasm EH | Compile C with `wasi-sdk 34+` (`--target=wasm32-wasip3 -fwasm-exceptions -mllvm -wasm-enable-sjlj -mllvm -wasm-use-legacy-eh=false`) and link `-lsetjmp -lwasi-emulated-signal -lwasi-emulated-process-clocks` |
| `std::thread::spawn` panics at runtime | Rust’s default WASI libc lacks thread support | Enable [cooperative threads](#cooperative-threads) for required workers, or disable optional workers (e.g. `--threads 1`) |
| `rg: I/O error (os error 29)` when piped into `grep -q` | Downstream reader closed pipe early (`EPIPE`) | Capture output first (`OUT="$(waos run ...)"`) before piping to `grep -q` |
| GUI / HTTP / Clipboard / File Dialog crates need WaOS4 backends | Standard crates lack `target_os = "wasi"` backends | Patch `[patch.crates-io]` to the WaOS4 forks (`waos4` branch): `winit`, `egui`, `reqwest`, `rfd`, `arboard`, `fontdb`, `dirs-rs`, `sys-locale`, `webbrowser-rs`, plus `wasdk` and `wasdk-wgpu` |

### Cooperative threads

Apps such as Hummingbird and Zed can use `std::thread::spawn` for workers that run Tokio, SQLite, or `tiny_http`. Threads take turns on one core. A CPU-bound worker must yield for other threads to make progress. [WaOS already enables `wasm_component_model_threading(true)`](../crates/runner-wasm/src/lib.rs).

Set `WASI_SDK` to the wasi-sdk 34 installation directory. Build native dependencies and link the Rust app against the same bundled `experimental-coop-threads` sysroot.

```sh
coop_sysroot="$WASI_SDK/share/wasi-sysroot/experimental-coop-threads"
coop_libs="$coop_sysroot/lib/wasm32-wasip3"

export CC_wasm32_wasip3="$WASI_SDK/bin/clang"
export CXX_wasm32_wasip3="$WASI_SDK/bin/clang++"
export AR_wasm32_wasip3="$WASI_SDK/bin/llvm-ar"
export CFLAGS_wasm32_wasip3="--sysroot=$coop_sysroot"
export CXXFLAGS_wasm32_wasip3="--sysroot=$coop_sysroot"
export CARGO_TARGET_WASM32_WASIP3_RUSTFLAGS="-C link-self-contained=no -L native=$coop_libs -C link-arg=$coop_libs/crt1-command.o"
cargo build --release --target wasm32-wasip3
```

Keep any other target flags your app needs, such as `--cfg tokio_unstable` for Hummingbird’s Tokio features.

## 5. Static Package Sources & Unified `waos install`

A WaOS package source is any static folder or HTTP(S) endpoint serving `.wapk` files, optional extracted icon PNGs, and `index.json`:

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

### Publishing to GitHub Releases & `list.waos.app`

1. **Direct GitHub Release source (zero gatekeeping)**:
   - Pack with `waos pack`, copy the optional icon PNG, and run `waos repo index <dir>` to emit `index.json`.
   - Upload `index.json`, `*.wapk`, and icon PNG to a GitHub Release marked **Latest** (`github.com/<owner>/<repo>` resolves automatically to `.../releases/latest/download/index.json`).
   - Always bump SemVer `version` in `manifest.toml` on every release (published `.wapk` URLs on `list.waos.app` are immutable).
2. **Official catalog (`list.waos.app`)**:
   - Open a PR to [`waos-dev/apps`](https://github.com/waos-dev/apps) adding a `[[package]]` entry (`id` + `source`) to `catalog.toml`.
   - **Namespace rules**: `waos.app/*` is reserved for `github.com/waos-dev/*`; community packages must match their publisher authority (`github.com/<owner>/<name>` or `<domain>/<name>`).
   - Once merged, `waos-dev/apps` mirrors verified immutable `.wapk` archives and icons into `https://list.waos.app/.well-known/waos/index.json` automatically on its hourly sync (or on manual workflow dispatch).
3. **Local maintainer layout**:
   - Keep all `waos-dev` repositories side by side under `~/code/waos-dev/<repo>` (`waos`, `apps`, `zed`, `hummingbird`, `ruffle`, and the Rust ecosystem forks) matching `github.com/waos-dev/<repo>` 1:1.

### Inspecting & Driving GUI Apps (`waos ext`)

When porting or debugging a GUI component, launch it with `waos --ignore-input --focus true --in-sight true path/to/app.wasm` (or `waos --open <pkg-id>`) and inspect or automate it from another shell using `waos ext`:

```sh
waos ext ps                                                 # check lifecycle, metrics, in_sight, overrides, queued_input
waos ext logs <app> [--tail <bytes>]                        # read captured guest stdout/stderr ring buffer
waos ext screenshot <app | --view <id>> --out frame.png     # capture raw guest WebGPU frame (unaffected by host overlay)
waos ext input <app | --view <id>> <click x y | move x y | scroll x y dx dy | key <logical> | type <text> | focus | close>
waos ext emulate <app | --view <id>> [--ignore-input true|false] [--focus true|false|auto] [--in-sight true|false|auto]
```

`ps`, `logs`, and `screenshot` are strictly read-only and do not wake suspended apps. `--ignore-input` locks physical user input (with a one-click `Unlock` pill in the window), while `--focus true` and `--in-sight true` keep focus and vsync frames live even when the window is occluded.

## 6. Checklist for Porting Agents

Before finishing a port, verify:

1. `ports/waos.app/<slug>/manifest.toml` uses canonical `id = "waos.app/<slug>"`, accurate metadata (`version`/`description`/`homepage`/`repository`/`license`), and named `[components.<cmd>]`.
2. `./ports/verify.sh waos.app/<slug>` exits with status `0` (covering build, pack, `index.json`, SHA-256 verified install, and `test.sh`).
3. `test.sh` exercises real functionality (mounted files via `--ro` or piped stdin), not just `--help`.
4. No build artifacts (`target/`, `_work/`, `_out/`, `.wapk`) are committed to git.
