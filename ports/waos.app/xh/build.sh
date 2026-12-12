#!/usr/bin/env bash
set -euo pipefail

WORK_DIR="$1"
STAGE_DIR="$2"
SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../../.." && pwd)"
VERSION="0.26.3"
TOOLCHAIN="${WAOS_TOOLCHAIN:-nightly-2026-11-15}"
SRC_DIR="$WORK_DIR/xh-$VERSION"

# Resolve WaOS4 crate forks (prefer local sibling checkouts if present, else git branches).
FORKS_DIR="${WAOS_FORKS_DIR:-$(cd "$REPO_ROOT/.." && pwd)/waos-apps/forks}"
if [ -d "$FORKS_DIR/reqwest" ]; then
  REQWEST_PATCH="reqwest = { path = \"$FORKS_DIR/reqwest\" }"
else
  REQWEST_PATCH='reqwest = { git = "https://github.com/waos-dev/reqwest", branch = "waos4" }'
fi
if [ -d "$FORKS_DIR/dirs-rs" ]; then
  DIRS_PATCH="dirs = { path = \"$FORKS_DIR/dirs-rs\" }"
else
  DIRS_PATCH='dirs = { git = "https://github.com/waos-dev/dirs-rs", branch = "waos4" }'
fi

if [ ! -d "$SRC_DIR" ]; then
  curl -sSL -A "waos-ports/0.1" \
    "https://crates.io/api/v1/crates/xh/$VERSION/download" \
    | tar -xz -C "$WORK_DIR"
  patch -p1 -d "$SRC_DIR" < "$SCRIPT_DIR/waos.patch"
  cat >>"$SRC_DIR/Cargo.toml" <<EOF

[patch.crates-io]
wasdk = { path = "$REPO_ROOT/sdk/wasdk" }
getrandom = { path = "$REPO_ROOT/ports/_patches/getrandom-0.2" }
$REQWEST_PATCH
$DIRS_PATCH
EOF
fi

(
  cd "$SRC_DIR"
  rustup run "$TOOLCHAIN" cargo build --release --target wasm32-wasip3 --no-default-features
)

mkdir -p "$STAGE_DIR/bin"
cp "$SRC_DIR/target/wasm32-wasip3/release/xh.wasm" "$STAGE_DIR/bin/xh.wasm"
