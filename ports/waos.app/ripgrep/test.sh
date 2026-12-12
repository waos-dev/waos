#!/usr/bin/env bash
set -euo pipefail

WAOS_BIN="$1"
PKGS_DIR="$2"
TMP_WORK="$(mktemp -d)"
trap 'rm -rf "$TMP_WORK"' EXIT

printf 'hello world\nWaOS4 ripgrep test\nanother line\n' > "$TMP_WORK/sample.txt"

OUT="$("$WAOS_BIN" run --packages "$PKGS_DIR" pkg://waos.app/ripgrep \
  --ro "/work=$TMP_WORK" -- -n "WaOS4" /work/sample.txt)"

if [ "$OUT" != "2:WaOS4 ripgrep test" ]; then
  echo "unexpected rg output: $OUT" >&2
  exit 1
fi

VER="$("$WAOS_BIN" run --packages "$PKGS_DIR" pkg://waos.app/ripgrep -- --version)"
printf '%s\n' "$VER" | grep -q "ripgrep 16.0.0"
