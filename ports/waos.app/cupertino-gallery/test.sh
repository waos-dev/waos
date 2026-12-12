#!/usr/bin/env bash
set -euo pipefail

WAOS_BIN="$1"
PKGS_DIR="$2"

# Window apps cannot open a GUI in headless CI; verify installation and component payload.
OUT="$("$WAOS_BIN" list --packages "$PKGS_DIR")"
printf '%s\n' "$OUT" | grep -q 'waos.app/cupertino-gallery'
test -s "$PKGS_DIR/waos.app/cupertino-gallery/bin/cupertino-gallery.wasm"
test -s "$PKGS_DIR/waos.app/cupertino-gallery/assets/icon.png"
