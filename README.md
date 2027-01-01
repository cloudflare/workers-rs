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
to generate its `Env`, reusing the SDK's `KvNamespace`, `D1Database` and
other binding types. An `http` handler can take `HttpRequest` and return
`Result<HttpResponse>`.

## Migrating an app

* Remove `worker-sys` and import the generated types from `worker`. For
  example, use `worker::Headers` directly and `Headers::new()?` to construct
  one. Fallible methods such as `headers.append(name, value)?` report errors;
  `collect::<Headers>()` skips invalid entries.
* Replace the old `worker::Env` parameter with your generated `Env`. For
  dynamic lookup, take `env: js_sys::Object` and use `EnvExt`, for example
  `let images: R2Bucket = env.get("IMAGES")?`. Use `ExecutionContext` for the
  third argument.
* For RPC, mark a struct and its impl `#[entrypoint]` and implement
  `WorkerEntrypoint`, as in [the example](compat/src/rpc.rs). The class is
  exported under the struct's name; `#[entrypoint(default)]` makes it the
  default export, whose impl holds `fetch(&self, req)` and the other handlers
  in place of `#[event(...)]` functions, beside the methods that were free
  `#[wasm_bindgen]` functions. The RPC methods of a `#[durable_object]` struct
  go in a `#[wasm_bindgen] impl`.
* Point Wrangler's `main` at `build/index.js`. The SDK logs panics with
  `console.error`; to handle them differently, set a panic hook in
  `#[event(start)]` as in [the example](compat/src/lib.rs). An abort of the
  WebAssembly instance (a panic with the default `panic=abort`, an
  `unreachable` trap, a stack overflow or running out of memory) condemns its
  isolate with `abortIsolate()` from `cloudflare:workers`: the requests in
  flight on it fail and the next request starts a new isolate. With
  `--panic-unwind` a panic fails only its own request. `--emscripten` builds
  unwind by default, and an abort there, such as a panic inside Tokio's
  drivers with no Rust frame to unwind to, condemns the isolate the same way.

To try the SDK before release, add your app as a member of this workspace
so it inherits the dependency patches. For a crate at `my-app/`, put the
handler above in `my-app/src/lib.rs` and include this in `my-app/Cargo.toml`:

```toml
[lib]
crate-type = ["cdylib"]

[dependencies]
worker = { path = "../worker" }
```

Build with the matching tools below, substituting `my-app` for `compat/module`.
Use the [hello-world template](templates/hello-world) for the Wrangler layout.

## Calling Workers and Durable Objects over RPC (experimental)

`worker::rpc` calls the methods of service bindings and Durable Object stubs.
Its API may change. The bindings are typed by a `.d.ts` you write for what
you call, and ts-gen turns it into Rust. [`examples/rpc`](examples/rpc) is a
caller and a callee written this way.

1. Describe the remote interface. Every method returns a promise, since every
   RPC call is asynchronous:

   ```ts
   interface Env {
     readonly GREETER: GreeterStub;
     readonly TALLY: DurableObjectNamespace<TallyStub>;
   }
   interface GreeterStub {
     greet(name: string): Promise<string>;
     counter(start: number): Promise<CounterStub>;
   }
   interface CounterStub {
     increment(by: number): Promise<number>;
     [Symbol.dispose](): void;
   }
   interface TallyStub {
     add(by: number): Promise<number>;
   }
   ```

2. Generate the bindings, as [`examples/rpc/generate.sh`](examples/rpc/generate.sh)
   does, mapping the binding types to the SDK's. Declaring a mapping with a
   parameter keeps the stub's type on a namespace, which needs a ts-gen with
   generic externals:

   ```sh
   ts-gen --input remote.d.ts --output src/remote.rs -- \
     --experimental-generic-mono --promise-returns promise --error-type ::worker::Error \
     --external 'DurableObjectNamespace<T>=::worker::DurableObjectNamespace' \
     --external 'Fetcher<T>=::worker::Fetcher' \
     --external 'ReadableStream=::worker::ReadableStream' \
     --external 'RpcTarget=::worker::rpc::RpcTarget'
   ```

3. Call through them. A call on a promise before it settles is pipelined
   with the call that makes it:

   ```rust
   use worker::rpc::{PromiseExt, Stub};

   let greeting = env.greeter().greet("Ada").await?;
   let n = env.greeter().counter(10.0).pipeline().increment(5.0).await?;
   let total = env.tally().get_by_name("a")?.rpc().add(1.0).await?;
   let sum = env.greeter().call("add", (1, 2)).await?; // by name, untyped
   ```

A remote exception rejects the call with its class, so a thrown `RangeError`
is `Error::Js(JsException::RangeError(_))`. Values cross as wasm-bindgen
converts them, including `Date`, `Map`, byte arrays, `bigint`, streams and
functions, and `Serde<T>` carries a serde value. `RpcTarget::new` passes a
`#[wasm_bindgen]` struct by reference; it is freed when the runtime disposes
the target. `Stub::invoke` calls a function received over
RPC; `js_sys::Function::call` would look up a remote method named `call`.
`ctx.exports_as::<Exports>()` types `ctx.exports` by an interface you declare.

## Development

Use rustup, Node 26 and npm 11. `rust-toolchain.toml` pins the compiler and Wasm target.

```sh
git submodule update --init
rustup toolchain install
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
`js_sys_unstable_apis` and generic monomorphization. This branch pins the
matching wasm-bindgen CLI and crates and patches two dependencies for the
unstable js-sys signatures. These patches are workspace-local; publishing
needs compatible upstream versions.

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
