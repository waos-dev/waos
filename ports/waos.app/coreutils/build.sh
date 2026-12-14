#!/usr/bin/env bash
set -euo pipefail

WORK_DIR="$1"
STAGE_DIR="$2"
SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../../.." && pwd)"
COMMIT="413babe57d662953edfbe6d472a0780f7cedbe0d"
TOOLCHAIN="${WAOS_TOOLCHAIN:-nightly-2026-11-15}"
SRC_DIR="$WORK_DIR/coreutils-$COMMIT"

if [ ! -d "$SRC_DIR" ]; then
  curl -sSL -A "waos-ports/0.1" \
    "https://github.com/waos-dev/coreutils/archive/$COMMIT.tar.gz" \
    | tar -xz -C "$WORK_DIR"
  cat >>"$SRC_DIR/Cargo.toml" <<EOF

[patch.crates-io]
getrandom = { path = "$REPO_ROOT/ports/_patches/getrandom-0.2" }
EOF
fi

(
  cd "$SRC_DIR"
  rustup run "$TOOLCHAIN" cargo build \
    --release \
    --target wasm32-wasip3 \
    --no-default-features \
    --features feat_common_core,env
)

mkdir -p "$STAGE_DIR/bin"
cp "$SRC_DIR/target/wasm32-wasip3/release/coreutils.wasm" "$STAGE_DIR/bin/coreutils.wasm"
