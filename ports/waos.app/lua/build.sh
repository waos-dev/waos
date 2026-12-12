#!/usr/bin/env bash
set -euo pipefail

WORK_DIR="$1"
STAGE_DIR="$2"
VERSION="5.4.7"
SRC_DIR="$WORK_DIR/lua-$VERSION"

# Locate wasi-sdk 34+ (ships wasm32-wasip3 sysroot and wasm-component-ld).
WASI_SDK="${WASI_SDK:-}"
if [ -z "$WASI_SDK" ]; then
  for candidate in /opt/wasi-sdk "$HOME/wasi-sdk" "$HOME/code/waos-app/wasi-sdk"; do
    if [ -x "$candidate/bin/clang" ] && [ -d "$candidate/share/wasi-sysroot/lib/wasm32-wasip3" ]; then
      WASI_SDK="$candidate"
      break
    fi
  done
fi
if [ -z "$WASI_SDK" ] || [ ! -x "$WASI_SDK/bin/clang" ]; then
  echo "error: wasi-sdk 34+ with wasm32-wasip3 support is required (set WASI_SDK=/path/to/wasi-sdk)" >&2
  exit 1
fi

if [ ! -d "$SRC_DIR" ]; then
  curl -sSL "https://www.lua.org/ftp/lua-$VERSION.tar.gz" | tar -xz -C "$WORK_DIR"
fi

SHIM_C="$WORK_DIR/wasi_shim.c"
cat >"$SHIM_C" <<'EOF'
#include <errno.h>
#include <stdio.h>

/* POSIX helpers omitted by WASI: return clean ISO C errors instead of failing link. */
FILE *tmpfile(void) { errno = ENOSYS; return NULL; }
char *tmpnam(char *s) { (void)s; errno = ENOSYS; return NULL; }
int system(const char *cmd) {
    if (!cmd) return 0;
    errno = ENOSYS;
    return -1;
}
EOF

SRCS=()
for f in "$SRC_DIR"/src/*.c; do
  [ "$(basename "$f")" = "luac.c" ] && continue
  SRCS+=("$f")
done

mkdir -p "$STAGE_DIR/bin"
"$WASI_SDK/bin/clang" \
  --target=wasm32-wasip3 \
  -O2 \
  -fwasm-exceptions \
  -mllvm -wasm-enable-sjlj \
  -mllvm -wasm-use-legacy-eh=false \
  -DL_tmpnam=32 \
  -D_WASI_EMULATED_SIGNAL \
  -D_WASI_EMULATED_PROCESS_CLOCKS \
  "${SRCS[@]}" \
  "$SHIM_C" \
  -lm -lsetjmp -lwasi-emulated-signal -lwasi-emulated-process-clocks \
  -o "$STAGE_DIR/bin/lua.wasm"
