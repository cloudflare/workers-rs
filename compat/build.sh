#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
export WORKERS_COMPAT_APP="${1:?missing app declarations directory}"
out=${2:?missing output directory}
shift 2

mkdir -p "${CARGO_TARGET_DIR:-target}"
export CARGO_TARGET_DIR="$(cd "${CARGO_TARGET_DIR:-target}" && pwd)"
cargo build --quiet --locked -p worker-build --bin worker-build
# wasm-bindgen ignores its own Cargo.lock, so the one its CLI is built with is kept here.
cp compat/wasm-bindgen.lock wasm-bindgen/Cargo.lock
cargo build --quiet --locked --manifest-path wasm-bindgen/Cargo.toml --target-dir wasm-bindgen/target -p wasm-bindgen-cli --bin wasm-bindgen
export WASM_BINDGEN_BIN="$PWD/wasm-bindgen/target/debug/wasm-bindgen"
builder="$CARGO_TARGET_DIR/debug/worker-build"
crate=compat/module
if [[ ${1:-} = --emscripten ]]; then
  crate=compat
fi
profile=(--dev)
for arg in "$@"; do
  case "$arg" in --release|--profiling|--profile|--profile=*|--dev) profile=() ;; esac
done
(
  cd "$crate"
  "$builder" ${profile[@]+"${profile[@]}"} --no-opt --out-dir "$out" "$@"
)
if [[ $crate = compat ]]; then
  printf '%s\n' new_module_registry nodejs_compat > "$out/compat-flags"
else
  rm -f "$out/compat-flags"
fi
