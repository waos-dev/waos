# Porting Apps to WaOS4

This guide describes how to compile, package, test, and distribute CLI, TUI, and GUI applications for WaOS4. It is written so both humans and autonomous coding agents can port an upstream program end-to-end against a single `waos` binary.

## 1. Runtime & Target

WaOS4 runs **WebAssembly Components** targeting **WASI 0.3.0** (`wasm32-wasip3`) on Wasmtime 51.

- **Rust**: compile to `wasm32-wasip3` (or your workspace's WASI 0.3 component toolchain) to produce a `.wasm` component exporting `wasi:cli/run@0.3.0`.
- **C / C++**: compile with a WASI 0.3 SDK / `wasm-tools component new` to a component exporting `wasi:cli/run@0.3.0`.
- **No host assumptions**: guests only see capabilities mounted into their namespace (`wasi:*` and `wasdk:*`). Do not assume arbitrary host filesystem access or `/proc`.

### Available Capabilities

| Category | Standard / WaSDK Interfaces | Permission ID (`--allow`) |
| --- | --- | --- |
| CLI & I/O | `wasi:cli/*@0.3.0` (`stdin`, `stdout`, `stderr`, `environment`, `exit`) | Granted by default |
| Clocks & Random | `wasi:clocks/*@0.3.0`, `wasi:random/*@0.3.0` | Granted by default |
| Filesystem | `wasi:filesystem/*@0.3.0` | Mounted via `--ro` / `--rw` or app `/data` storage |
| Networking (TCP/UDP/DNS) | `wasi:sockets/*@0.3.0` | `sockets` |
| Terminal / PTY | `wasdk:terminal/*` (size, raw mode, child PTY) | `terminal.control` (automatic in interactive TTY) |
| Packages & Spawning | `wasdk:packages/*`, `wasdk:kernel/*` | `packages.read`, `process.spawn` |
| GUI & Desktop | `wasdk:views/*`, `wasdk:gpu/*`, `wasdk:fonts/*`, `wasdk:clipboard/*`, `wasdk:file-picker/*`, `wasdk:opener/*`, `wasdk:audio/*`, `wasdk:system/*` | `views.display`, `gpu`, `fonts`, `clipboard.read`, `clipboard.write`, `file-picker`, `opener`, `audio`, `microphone`, `system` |

> **Current platform boundaries (planned next):**
> - **`wasi:http@0.3.0`** is next on the roadmap; today, HTTP clients can either use raw `wasi:sockets@0.3.0` + in-guest TLS (e.g. `rustls`) or wait for `wasi:http@0.3.0` support.
> - **Host process inspection** (for tools like `htop` or a Task Manager) is not yet exposed as a capability; WaOS will provide a dedicated read-only process-list capability rather than emulating Linux `/proc`.

## 2. Package Layout (`.wapk`)

A `.wapk` file is a standard ZIP archive containing `manifest.toml`, one or more `.wasm` components, and optional assets (such as an icon):

```text
my-app/
├── manifest.toml
├── bin/
│   └── my-app.wasm
└── assets/
    └── icon.png          # optional (PNG / WebP / JPEG)
```

### `manifest.toml`

```toml
id = "wget"
name = "GNU Wget"
version = "1.25.0"
description = "Non-interactive network downloader"
default = "main"

[components.main]
entry = "bin/wget.wasm"
presentation = "terminal"
```

For GUI applications, set `presentation = "window"` and include an `icon`:

```toml
id = "zed"
name = "Zed"
version = "0.1.0"
description = "High-performance code editor"
icon = "assets/icon.png"
default = "main"

[components.main]
entry = "bin/zed.wasm"
presentation = "window"
```

Rules:
- `id` must be a single clean path segment (no `/`, `\`, `..`, or leading `.`).
- `components` must declare at least one entry; multi-binary packages (like `coreutils`) can declare multiple `[components.<name>]` entries addressed as `pkg://<id>#<component>`.
- `presentation` defaults to `"terminal"`: `"window"` packages appear in desktop/mobile GUI launchers, while `"terminal"` packages are invoked from shells or `waos run`. The underlying capability model is identical.

## 3. Fast Local Test Loop

Build the unified `waos` binary once (or use a prebuilt `waos` binary on `PATH`):

```sh
cargo build -p waos-app --bin waos
```

### Direct `.wasm` smoke test

Run your freshly compiled component directly without packing first:

```sh
waos run target/wasm32-wasip3/release/my-app.wasm \
  --allow sockets \
  --ro /work=. \
  --env RUST_LOG=info \
  -- --version
```

- `--ro <guest>=<host>` / `--rw <guest>=<host>` mount host directories into the guest filesystem.
- `--allow <cap[,cap...]>` pre-approves capabilities without interactive prompts (ideal for CI and agents).
- Everything after `--` is forwarded to the guest as `argv`.
- `waos run` reuses WaOS's persistent Wasmtime AOT cache (`~/.waos/code-cache`), so repeated runs start immediately.

### Pack, Install, and Run by Package ID

```sh
# 1. Pack directory into a validated .wapk archive
waos pack ./my-app -o dist/my-app-0.1.0.wapk

# 2. Install into ~/.waos/packages (or --packages <dir> for an isolated test store)
waos install dist/my-app-0.1.0.wapk

# 3. Verify installation
waos list

# 4. Run via pkg:// URI (terminal/CLI apps)
waos run pkg://my-app -- --help

# 5. Or launch in the GUI shell (window apps)
waos --open my-app
```

## 4. Publishing & Static Package Sources

A WaOS package source is a plain static directory or HTTP(S) endpoint holding `.wapk` files, extracted `icons/`, and an `index.json`:

```json
{
  "packages": [
    {
      "id": "zed",
      "name": "Zed",
      "version": "0.1.0",
      "description": "High-performance code editor",
      "presentation": "window",
      "icon": "icons/zed.png",
      "package": "zed-0.1.0.wapk",
      "sha256": "<64-char-hex-sha256>"
    }
  ]
}
```

### Generate an index and serve over LAN

```sh
# Generate repo/index.json and extract repo/icons/<id>.<ext>
waos repo index ./repo

# Auto-index and serve over HTTP for local testing or installing onto iOS/Android on the same Wi-Fi
waos repo serve ./repo --port 8080
```

### Subscribe and install from a source

```sh
# Supported specifiers:
#   - local folder / file:///path/to/repo
#   - LAN or HTTP URL: 192.168.1.10:8080, http://example.com/repo
#   - GitHub Releases: github.com/<owner>/<repo>
#   - Bare domain (RFC 8615): list.waos.app -> https://list.waos.app/.well-known/waos/index.json
waos source add 192.168.1.10:8080
waos install my-app

# Or one-off install without saving the source
waos install my-app --source ./repo
```

Every package fetched from a source is SHA-256 verified against `index.json` before extraction.

## 5. Checklist for Porting Agents

Before marking a port done, verify:

1. Component builds cleanly for `wasm32-wasip3` and has a valid `manifest.toml`.
2. `waos pack <dir> -o <out>.wapk` succeeds with no manifest warnings.
3. `waos install <out>.wapk --packages <tmp-dir>` and `waos list --packages <tmp-dir>` show the expected ID, version, presentation, and components.
4. `waos run --packages <tmp-dir> pkg://<id> -- <smoke-test-args>` exits with status `0` and produces expected output (passing only the minimal `--allow` capabilities the app actually needs).
5. If testing a multi-package workflow (for example, launching your tool inside `pkg://brush`), confirm `pkg://<id>` resolves cleanly from the same `--packages` store.
