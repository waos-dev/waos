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
# Build the waos binary once (or set WAOS_BIN=/path/to/waos)
cargo build -p waos-app --bin waos

# Build, pack, index, SHA-256 install, and smoke-test a port
./ports/verify.sh waos.app/ripgrep
./ports/verify.sh waos.app/jaq
```

Verified `.wapk` files and `index.json` are written to `ports/_out/repo/`, which you can serve directly over LAN with:

```sh
./target/debug/waos repo serve ports/_out/repo --port 8080
```

See [docs/porting-apps.md](../docs/porting-apps.md) for the full porting guide and troubleshooting tips.
