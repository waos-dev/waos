#!/usr/bin/env bash
set -euo pipefail

WAOS_BIN="$1"
PKGS_DIR="$2"

OUT="$(printf '{"os":"WaOS4","items":[1,2,3]}\n' | \
  "$WAOS_BIN" run --packages "$PKGS_DIR" pkg://waos.app/jaq -- -r '"\(.os):\(.items | length)"')"

if [ "$OUT" != "WaOS4:3" ]; then
  echo "unexpected jaq output: $OUT" >&2
  exit 1
fi
