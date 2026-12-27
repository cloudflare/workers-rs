# RPC between two Rust Workers

`caller` calls `callee`'s `Greeter` entrypoint through a service binding and
its `Tally` Durable Object through a namespace bound with `script_name`; the
entrypoint calls the Durable Object too. Each Worker's bindings are
generated from a `.d.ts` it declares: `caller/remote.d.ts` describes what the
callee serves, and `callee/env.d.ts` its own Durable Object and
`ctx.exports`. `generate.sh` writes `src/remote.rs` and `src/env.rs` from
them; the generated files are checked in.

```sh
TS_GEN=.../ts-gen TS_GEN_WASM_BINDGEN=.../ts-gen-wasm-bindgen ./generate.sh
WORKER_BUILD=.../worker-build WASM_BINDGEN_BIN=.../wasm-bindgen \
  WRANGLER=.../wrangler node test/run.mjs
```

`test/run.mjs` builds both Workers, serves them with one `wrangler dev` on
port 9041 and checks each route of the caller: typed and by-name calls,
pipelining, errors, serde values, `Date`, `Map`, bytes, streams each way,
functions, `RpcTarget`s each way and their disposal, the Durable Object and
`ctx.exports`.
