#!/usr/bin/env bash
set -euo pipefail

WAOS_BIN="$1"
PKGS_DIR="$2"

OUT="$("$WAOS_BIN" run --packages "$PKGS_DIR" pkg://waos.app/coreutils#echo -- hello-coreutils)"
test "$OUT" = "hello-coreutils"

SEQ_OUT="$("$WAOS_BIN" run --packages "$PKGS_DIR" pkg://waos.app/coreutils#seq -- 1 3)"
test "$SEQ_OUT" = "$(printf '1\n2\n3')"
