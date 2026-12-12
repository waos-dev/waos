#!/usr/bin/env bash
# End-to-end verification harness for one WaOS4 port recipe under ports/<id>/.
#
# Usage:
#   ./ports/verify.sh <package-id> [path-to-waos-bin]
#
# Steps performed:
#   1. Runs ports/<id>/build.sh <work-dir> <stage-dir> to build the wasm32-wasip3 component(s)
#   2. Copies ports/<id>/manifest.toml into <stage-dir> and packs <out-dir>/<id>-<version>.wapk
#   3. Generates <out-dir>/index.json via `waos repo index`
#   4. Installs <id> from <out-dir> into a clean temporary package store (SHA-256 verified)
#   5. Runs ports/<id>/test.sh <waos-bin> <tmp-packages-dir>
set -euo pipefail

if [ "$#" -lt 1 ]; then
  echo "usage: $0 <package-id> [waos-bin]" >&2
  exit 2
fi

PORT_ID="$1"
ROOT_DIR="$(cd "$(dirname "$0")/.." && pwd)"
PORT_DIR="$ROOT_DIR/ports/$PORT_ID"
WAOS_BIN="${2:-${WAOS_BIN:-$ROOT_DIR/target/debug/waos}}"

if [ ! -d "$PORT_DIR" ]; then
  echo "error: port directory not found: $PORT_DIR" >&2
  exit 1
fi
if [ ! -x "$WAOS_BIN" ]; then
  echo "error: waos binary not found or not executable: $WAOS_BIN" >&2
  echo "build it first with: cargo build -p waos-app --bin waos" >&2
  exit 1
fi

WORK_DIR="$ROOT_DIR/ports/_work/$PORT_ID"
OUT_DIR="$ROOT_DIR/ports/_out/repo"
STAGE_DIR="$(mktemp -d)"
TEST_PKGS="$(mktemp -d)"
trap 'rm -rf "$STAGE_DIR" "$TEST_PKGS"' EXIT

mkdir -p "$WORK_DIR" "$OUT_DIR"

VERSION="$(sed -n 's/^version[[:space:]]*=[[:space:]]*"\([^"]*\)".*/\1/p' "$PORT_DIR/manifest.toml" | head -n 1)"
WAPK_STEM="${PORT_ID//\//-}"
WAPK_NAME="${WAPK_STEM}${VERSION:+-$VERSION}.wapk"

echo "==> [1/5] Building $PORT_ID"
bash "$PORT_DIR/build.sh" "$WORK_DIR" "$STAGE_DIR"

echo "==> [2/5] Packing $WAPK_NAME"
cp "$PORT_DIR/manifest.toml" "$STAGE_DIR/manifest.toml"
if [ -d "$PORT_DIR/assets" ]; then
  cp -R "$PORT_DIR/assets" "$STAGE_DIR/assets"
fi
"$WAOS_BIN" pack "$STAGE_DIR" -o "$OUT_DIR/$WAPK_NAME"

echo "==> [3/5] Indexing $OUT_DIR"
"$WAOS_BIN" repo index "$OUT_DIR"

echo "==> [4/5] Installing $PORT_ID from local source into isolated store"
"$WAOS_BIN" install "$PORT_ID" --source "$OUT_DIR" --packages "$TEST_PKGS"
"$WAOS_BIN" list --packages "$TEST_PKGS"

echo "==> [5/5] Running smoke tests for $PORT_ID"
bash "$PORT_DIR/test.sh" "$WAOS_BIN" "$TEST_PKGS"

echo "OK: $PORT_ID verified -> $OUT_DIR/$WAPK_NAME"
