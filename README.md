# Workers Rust SDK

`worker` exposes the Workers API generated from `@cloudflare/workers-types`
by [ts-gen](https://github.com/wasm-bindgen/ts-gen). Rust helpers live in
[`worker/src/ext`](worker/src/ext), and [`worker-macros`](worker-macros)
exports event handlers and Durable Objects through wasm-bindgen.

```rust
use worker::*;

#[event(fetch)]
async fn fetch(_req: Request, _env: wasm_bindgen::JsValue, _ctx: ExecutionContext) -> Result<Response> {
    Response::builder().ok("Hello from Rust!")
}
```

The app can bind its own `Env` from a TypeScript declaration. The
[compatibility Worker](compat/src/lib.rs) uses the [build script](compat/build.rs)
to generate its `Env`, reusing the SDK's `KVNamespace`, `D1Database` and
other binding types. An `http` handler can take `HttpRequest` and return
`Result<HttpResponse>`.

## Development

Use stable Rust with the `wasm32-unknown-unknown` target, Node 26 and npm 11.

```sh
git submodule update --init
rustup target add wasm32-unknown-unknown
npm ci
npm run generate
npm run lint
npm test
npm run test-http
```

[`generate.sh`](generate.sh) chooses which declarations are exported and
applies [`types/annotations.d.ts`](types/annotations.d.ts) before generating
[`worker/src/bindings.rs`](worker/src/bindings.rs). Regenerate that file
when updating the types, annotations or ts-gen. The generated API uses
`js_sys_unstable_apis`, generic monomorphization and Durable Object
reconstruction. This branch pins the matching wasm-bindgen CLI and crates
and patches two dependencies for the unstable js-sys signatures. These
patches are workspace-local; publishing needs compatible upstream versions.

`worker-build` builds the Worker at `build/index.js`. The generated module
exports the default handler and classes itself. To use the source versions
of the build tools:

```sh
chomp build:wasm-bindgen
chomp build:worker-build
export WASM_BINDGEN_BIN="$PWD/wasm-bindgen/target/debug/wasm-bindgen"
target/debug/worker-build --dev compat/module
```

## Compatibility

`npm test` runs the pinned `@cloudflare/workers-compat` package. Until the
first registry release the pin is an npm tarball under `compat/`, with
integrity and dependencies recorded in `package-lock.json`.

```sh
npm test -- -- spec/kv.spec.ts
npm test -- --features http
METRICS_DIR=target/metrics npm test
```

An external runner can also run `workers-compat run /path/to/workers-rs`.
Both directions use [`workers-compat.json`](workers-compat.json),
[`compat/build.sh`](compat/build.sh) and [`compat/gaps.toml`](compat/gaps.toml).
The runner passes the absolute paths of its app and the bundle directory to
the build script. The SDK supplies the generated API; the runner selects
the Worker environment, tests, and runtime.
