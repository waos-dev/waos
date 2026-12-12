#!/usr/bin/env bash
set -euo pipefail

WORK_DIR="$1"
STAGE_DIR="$2"
VERSION="16.0.0"
TOOLCHAIN="${WAOS_TOOLCHAIN:-nightly-2026-11-15}"
SRC_DIR="$WORK_DIR/ripgrep-$VERSION"

if [ ! -d "$SRC_DIR" ]; then
  curl -sSL -A "waos-ports/0.1" \
    "https://crates.io/api/v1/crates/ripgrep/$VERSION/download" \
    | tar -xz -C "$WORK_DIR"
fi

(
  cd "$SRC_DIR"
  rustup run "$TOOLCHAIN" cargo build --release --target wasm32-wasip3
)

mkdir -p "$STAGE_DIR/bin"
cp "$SRC_DIR/target/wasm32-wasip3/release/rg.wasm" "$STAGE_DIR/bin/rg.wasm"
