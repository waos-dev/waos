#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
DIST="$ROOT/dist/packages"
TARGET_DIR="$ROOT/target/guest-packages"

UUTILS_MODE=0
UUTILS_WASM=""
if [[ "${1:-}" == "--uutils" ]]; then
  UUTILS_MODE=1
  UUTILS_WASM="${2:-}"
fi

build_component() {
  local crate="$1"
  local wasm_stem="$2"
  local out_path="$3"

  cargo build --release --target wasm32-unknown-unknown \
    --manifest-path "$ROOT/examples/$crate/Cargo.toml" \
    --target-dir "$TARGET_DIR"

  mkdir -p "$(dirname "$out_path")"
  wasm-tools component new \
    "$TARGET_DIR/wasm32-unknown-unknown/release/${wasm_stem}.wasm" \
    -o "$out_path"
}

build_wasip3() {
  local crate="$1"
  local bin_name="$2"
  local out_path="$3"

  cargo build --release --target wasm32-wasip3 \
    --manifest-path "$ROOT/examples/$crate/Cargo.toml" \
    --target-dir "$ROOT/target/$crate"

  mkdir -p "$(dirname "$out_path")"
  cp "$ROOT/target/$crate/wasm32-wasip3/release/${bin_name}.wasm" "$out_path"
}

build_component guest-sh guest_sh "$DIST/sh/bin/sh.wasm"
cat > "$DIST/sh/manifest.toml" <<'EOF'
id = "sh"
name = "WaOS Shell"
default = "main"

[components.main]
entry = "bin/sh.wasm"
presentation = "terminal"
EOF

build_wasip3 guest-brush guest-brush "$DIST/brush/bin/brush.wasm"
cat > "$DIST/brush/manifest.toml" <<'EOF'
id = "brush"
name = "Brush Bash Shell"
default = "main"

[components.main]
entry = "bin/brush.wasm"
presentation = "terminal"
EOF

rm -rf "$DIST/coreutils"
mkdir -p "$DIST/coreutils/bin"

if [[ "$UUTILS_MODE" -eq 1 ]]; then
  if [[ -z "$UUTILS_WASM" ]]; then
    UUTILS_ROOT="$ROOT/target/uutils-coreutils"
    cargo install coreutils --bin coreutils --locked \
      --git https://github.com/waos-dev/coreutils \
      --rev 413babe57d662953edfbe6d472a0780f7cedbe0d \
      --target wasm32-wasip3 --no-default-features \
      --features "base64,basename,cat,cksum,cp,cut,date,dirname,echo,env,false,head,ls,md5sum,mkdir,mv,nl,printf,pwd,rev,rm,seq,sha256sum,sort,tac,tail,tee,touch,tr,true,uniq,wc" \
      --root "$UUTILS_ROOT"
    UUTILS_WASM="$UUTILS_ROOT/bin/coreutils.wasm"
  fi
  cp "$UUTILS_WASM" "$DIST/coreutils/bin/coreutils.wasm"
  {
    cat <<'EOF'
id = "coreutils"
name = "uutils coreutils"
EOF
    for tool in base64 basename cat cksum cp cut date dirname echo env false head ls md5sum mkdir mv nl printf pwd rev rm seq sha256sum sort tac tail tee touch tr true uniq wc; do
      cat <<EOF

[components.$tool]
entry = "bin/coreutils.wasm"
presentation = "terminal"
EOF
    done
  } > "$DIST/coreutils/manifest.toml"
else
  build_component guest-coreutils guest_coreutils "$DIST/coreutils/bin/coreutils.wasm"
  cat > "$DIST/coreutils/manifest.toml" <<'EOF'
id = "coreutils"
name = "WaOS Coreutils"

[components.echo]
entry = "bin/coreutils.wasm"
presentation = "terminal"

[components.cat]
entry = "bin/coreutils.wasm"
presentation = "terminal"

[components.ls]
entry = "bin/coreutils.wasm"
presentation = "terminal"
EOF
fi

echo "Built packages into $DIST"
echo "Try running:"
echo "  cargo run -p waos-cli -- run pkg://sh --packages dist/packages --ro /home=."
