#!/usr/bin/env bash
set -euo pipefail

WAOS_BIN="$1"
PKGS_DIR="$2"

# 1. Verify version banner
VER="$("$WAOS_BIN" run --packages "$PKGS_DIR" lua -- -v)"
printf '%s\n' "$VER" | grep -q "Lua 5.4.7"

# 2. Verify Wasm EH setjmp/longjmp (pcall error recovery) and coroutines
OUT="$("$WAOS_BIN" run --packages "$PKGS_DIR" lua -- -e '
  local ok, err = pcall(error, "caught")
  local co = coroutine.create(function()
    coroutine.yield(20)
    return 22
  end)
  local _, a = coroutine.resume(co)
  local _, b = coroutine.resume(co)
  print(tostring(ok) .. ":" .. err .. ":" .. tostring(a + b))
')"
[ "$OUT" = "false:caught:42" ]

# 3. Verify running a script from a read-only mounted directory
FIXTURE_DIR="$(mktemp -d)"
trap 'rm -rf "$FIXTURE_DIR"' EXIT
cat >"$FIXTURE_DIR/fib.lua" <<'EOF'
local function fib(n)
  local a, b = 0, 1
  for _ = 1, n do a, b = b, a + b end
  return a
end
print("fib10=" .. fib(10))
EOF

SCRIPT_OUT="$("$WAOS_BIN" run --packages "$PKGS_DIR" --ro "/work=$FIXTURE_DIR" lua -- /work/fib.lua)"
[ "$SCRIPT_OUT" = "fib10=55" ]
