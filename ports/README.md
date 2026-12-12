# WaOS4 Package Ports

Reproducible build recipes for CLI and TUI programs packaged as `.wapk` archives for WaOS4 (`wasm32-wasip3`).

## Layout

Each port lives under `ports/<publisher>/<slug>/` matching its canonical Go-style package ID (for example `waos.app/ripgrep`):

```text
ports/waos.app/<slug>/
├── manifest.toml   # Canonical id (`waos.app/<slug>`), metadata, and [components.<cmd>]
├── build.sh        # Fetches pinned upstream source, builds wasm32-wasip3, copies into $2/bin/
├── test.sh         # Smoke tests installed pkg://<id> against $1 (waos) and $2 (--packages dir)
└── assets/         # Optional icon.png for GUI apps
```

## Verifying a Port

```sh
# Option A: download the prebuilt Linux headless CLI (no local WaOS build required)
curl -fsSL https://waos.app/download/linux | tar -xz
export WAOS_BIN="$PWD/waos"

# Option B: build the headless CLI locally (zero GUI dependencies)
cargo build -p waos-cli --bin waos-headless
export WAOS_BIN="$PWD/target/debug/waos-headless"

# Build, pack, index, SHA-256 install, and smoke-test a port
./ports/verify.sh waos.app/ripgrep "$WAOS_BIN"
./ports/verify.sh waos.app/jaq "$WAOS_BIN"
```

Verified `.wapk` files and `index.json` are written to `ports/_out/repo/`, which you can serve directly over LAN with:

```sh
./target/debug/waos repo serve ports/_out/repo --port 8080
```

See [docs/porting-apps.md](../docs/porting-apps.md) for the full porting guide and troubleshooting tips.
