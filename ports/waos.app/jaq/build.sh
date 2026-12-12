#!/usr/bin/env bash
set -euo pipefail

WORK_DIR="$1"
STAGE_DIR="$2"
VERSION="3.2.0"
TOOLCHAIN="${WAOS_TOOLCHAIN:-nightly-2026-11-15}"
SRC_DIR="$WORK_DIR/jaq-$VERSION"

if [ ! -d "$SRC_DIR" ]; then
  curl -sSL -A "waos-ports/0.1" \
    "https://crates.io/api/v1/crates/jaq/$VERSION/download" \
    | tar -xz -C "$WORK_DIR"
fi

(
  cd "$SRC_DIR"
  # Upgrade getrandom 0.3.3 -> 0.4.x for native wasm32-wasip3 support and disable mimalloc C allocator.
  rustup run "$TOOLCHAIN" cargo update -p getrandom
  rustup run "$TOOLCHAIN" cargo build --release --target wasm32-wasip3 --no-default-features
)

mkdir -p "$STAGE_DIR/bin"
cp "$SRC_DIR/target/wasm32-wasip3/release/jaq.wasm" "$STAGE_DIR/bin/jaq.wasm"
