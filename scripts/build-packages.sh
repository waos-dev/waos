#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
DIST="$ROOT/dist/packages"
TARGET_DIR="$ROOT/target/guest-packages"

build_component() {
  local crate="$1"
  local wasm_stem="$2"
  local out_path="$3"

  cargo build --release --target wasm32-unknown-unknown \
    --manifest-path "$ROOT/examples/$crate/Cargo.toml" \
    --target-dir "$TARGET_DIR"

  mkdir -p "$(dirname "$out_path")"
  wasm-tools component new \
    "$TARGET_DIR/wasm32-unknown-unknown/release/${wasm_stem}.wasm" \
    -o "$out_path"
}

build_component guest-sh guest_sh "$DIST/sh/bin/sh.wasm"
cat > "$DIST/sh/manifest.toml" <<'EOF'
id = "sh"
name = "WaOS Shell"
default = "main"

[components.main]
entry = "bin/sh.wasm"
presentation = "terminal"
EOF

build_component guest-coreutils guest_coreutils "$DIST/coreutils/bin/coreutils.wasm"
cat > "$DIST/coreutils/manifest.toml" <<'EOF'
id = "coreutils"
name = "WaOS Coreutils"

[components.echo]
entry = "bin/coreutils.wasm"
presentation = "terminal"

[components.cat]
entry = "bin/coreutils.wasm"
presentation = "terminal"

[components.ls]
entry = "bin/coreutils.wasm"
presentation = "terminal"
EOF

echo "Built packages into $DIST"
echo "Try running:"
echo "  cargo run -p waos-cli -- run pkg://sh --packages dist/packages --ro /home=."
