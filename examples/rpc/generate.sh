#!/usr/bin/env bash
# Generates each Worker's Rust bindings from its .d.ts. `TS_GEN` and
# `TS_GEN_WASM_BINDGEN` name the two ts-gen binaries; generic arguments on
# `DurableObjectNamespace<T>` need a ts-gen that keeps them on an external
# type declared with parameters.
set -euo pipefail
cd "$(dirname "$0")"
: "${TS_GEN:?set TS_GEN to the ts-gen binary}"
: "${TS_GEN_WASM_BINDGEN:?set TS_GEN_WASM_BINDGEN to the ts-gen-wasm-bindgen binary}"
export TS_GEN_WASM_BINDGEN
flags=(
  --experimental-generic-mono --promise-returns promise --error-type ::worker::Error
  --external 'Fetcher<T>=::worker::Fetcher'
  --external 'DurableObjectNamespace<T>=::worker::DurableObjectNamespace'
  --external 'ReadableStream=::worker::ReadableStream'
  --external 'RpcTarget=::worker::rpc::RpcTarget'
)
"$TS_GEN" --input callee/env.d.ts --output callee/src/env.rs -- "${flags[@]}"
"$TS_GEN" --input caller/remote.d.ts --output caller/src/remote.rs -- "${flags[@]}"
