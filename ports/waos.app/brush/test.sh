#!/usr/bin/env bash
set -euo pipefail

WAOS_BIN="$1"
PKGS_DIR="$2"

OUT="$("$WAOS_BIN" run --packages "$PKGS_DIR" --allow packages.read,process.spawn pkg://waos.app/brush -- -c 'echo hello-brush')"
test "$OUT" = "hello-brush"
