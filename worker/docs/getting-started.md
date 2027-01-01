Create a Rust Worker, run it locally, use bindings and deploy it.

# Prerequisites

- Rust from [rustup](https://rustup.rs) with the WebAssembly target:
  `rustup target add wasm32-unknown-unknown`.
- Node.js, for [Wrangler](https://developers.cloudflare.com/workers/wrangler/).
- [`cargo-generate`](https://github.com/cargo-generate/cargo-generate):
  `cargo install cargo-generate`.

# Create a project

```sh
cargo generate cloudflare/workers-rs
```

<!-- TODO(release): the templates on the branch still depend on `worker = "0.10"`
and `worker-build@^0.10`, which on crates.io are the hand-written API. Update
them to the release version before publishing these docs. -->

Pick `templates/hello-world`. Use `templates/hello-world-http` if you want the
handler to take and return `http` crate types. The prompt about
`panic=unwind` is explained in [Panics](#panics).

The project has three files that matter:

`Cargo.toml` builds a `cdylib`:

```toml
[lib]
crate-type = ["cdylib"]

[dependencies]
worker = "0.10"
```

`wrangler.toml` runs `worker-build` and points Wrangler at its output:

```toml
name = "my-worker"
main = "build/index.js"
compatibility_date = "2026-12-01"

[build]
command = "cargo install -q worker-build && worker-build --release"
```

`src/lib.rs` holds the handler:

```rust,no_run
use worker::*;

#[event(fetch)]
async fn fetch(_req: Request, _env: wasm_bindgen::JsValue, _ctx: ExecutionContext) -> Result<Response> {
    Response::builder().ok("Hello World!")
}
```

The bindings need `--cfg js_sys_unstable_apis`. `worker-build` adds it, but
`cargo check` and rust-analyzer don't, so add a `.cargo/config.toml` to the
project:

```toml
[build]
target = "wasm32-unknown-unknown"

[target.wasm32-unknown-unknown]
rustflags = ["--cfg", "js_sys_unstable_apis"]
```

<!-- TODO(Guy): the templates have no .cargo/config.toml yet; add one there
instead of asking users to. -->

# Run it locally

```sh
npx wrangler dev
```

Wrangler runs the `[build]` command, then serves the Worker on
`http://localhost:8787`. It rebuilds when files in `src/` change.

# Write a handler

A handler is an `async fn` marked with [`#[event]`](crate::event). The fetch
handler gets the [`Request`](crate::Request), the environment and the
[`ExecutionContext`](crate::ExecutionContext). Other kinds are `scheduled`,
`queue`, `email`, `connect` and `start`.

[`Router`](crate::Router) matches paths and methods:

```rust,no_run
use worker::*;

#[event(fetch)]
async fn fetch(req: Request, env: js_sys::Object, _ctx: ExecutionContext) -> Result<Response> {
    Router::new()
        .get("/", |_req, _ctx| Response::builder().ok("home"))
        .get_async("/users/:id", |_req, ctx| async move {
            let id = ctx.param("id").cloned().unwrap_or_default();
            Response::builder().from_json(&serde_json::json!({ "id": id }))
        })
        .run(req, env)
        .await
}
```

Responses are built with [`Response::builder`](crate::Response::builder):

```rust,no_run
# use worker::*;
# fn f() -> Result<()> {
let res = Response::builder()
    .status(201)
    .header("x-request-id", "abc")?
    .from_json(&serde_json::json!({ "ok": true }))?;
# Ok(()) }
```

# Bindings

Declare bindings in `wrangler.toml`. In Rust, take the environment as a
`js_sys::Object` and look each binding up by name with
[`EnvExt`](crate::EnvExt). The lookup fails if the binding is missing, and
does not check its type.

## KV

```toml
[[kv_namespaces]]
binding = "CACHE"
id = "<namespace id>"
```

```rust,no_run
use worker::*;

#[event(fetch)]
async fn fetch(req: Request, env: js_sys::Object, _ctx: ExecutionContext) -> Result<Response> {
    let kv: KvNamespace = env.get("CACHE")?;
    let path = req.path();
    if let Some(value) = kv.get(&path).await? {
        return Response::builder().ok(value);
    }
    kv.put_builder(&path, "first visit")?
        .expiration_ttl(3600)
        .execute()
        .await?;
    Response::builder().ok("stored")
}
```

`kv.get` and `kv.put` are the generated bindings. `get_builder`, `put_builder`,
`list_builder` and `get_bulk` add options, metadata and serde.

## D1

```toml
[[d1_databases]]
binding = "DB"
database_name = "my-db"
database_id = "<database id>"
```

```rust,no_run
use serde::Deserialize;
use wasm_bindgen::JsValue;
use worker::*;

#[derive(Deserialize)]
struct User {
    id: u32,
    name: String,
}

async fn users(env: &js_sys::Object, min_id: u32) -> Result<Vec<User>> {
    let db: D1Database = env.get("DB")?;
    let result = db
        .prepare("SELECT id, name FROM users WHERE id >= ?1")
        .bind(&[JsValue::from(min_id)])?
        .all()
        .await?;
    result
        .results()
        .into_iter()
        .map(|row| Ok(serde_wasm_bindgen::from_value(row)?))
        .collect()
}
```

Add `serde` and `serde-wasm-bindgen` to your dependencies for the row
conversion.

<!-- TODO(Guy): 0.9's `query!` macro and typed `D1Result::results::<T>()` are
not in the SDK yet (they are helpers in compat/src/d1.rs). Update this example
if they move to worker/src/ext. -->

## R2

```toml
[[r2_buckets]]
binding = "FILES"
bucket_name = "my-bucket"
```

```rust,no_run
use worker::*;

async fn copy(env: &js_sys::Object) -> Result<Option<String>> {
    let bucket: R2Bucket = env.get("FILES")?;
    bucket.put_with_str("hello.txt", "Hello, R2").await?;
    match bucket.get("hello.txt").await? {
        Some(object) => Ok(Some(object.text().await?)),
        None => Ok(None),
    }
}
```

## Durable Objects

A Durable Object is a struct marked [`#[durable_object]`](crate::durable_object)
that implements [`DurableObject`](crate::DurableObject). The class is exported
under the struct's name.

```toml
[[durable_objects.bindings]]
name = "COUNTER"
class_name = "Counter"

[[migrations]]
tag = "v1"
new_sqlite_classes = ["Counter"]
```

```rust,no_run
use worker::*;

#[durable_object]
pub struct Counter {
    state: DurableObjectState,
}

impl DurableObject for Counter {
    type Env = js_sys::Object;

    fn new(state: DurableObjectState, _env: js_sys::Object) -> Self {
        Self { state }
    }

    async fn fetch(&self, _req: Request) -> Result<Response> {
        let storage = self.state.storage();
        let count = storage.get_into::<u64>("count").await?.unwrap_or(0) + 1;
        storage.put_serialized("count", &count).await?;
        Response::builder().ok(count.to_string())
    }
}

#[event(fetch)]
async fn fetch(_req: Request, env: js_sys::Object, _ctx: ExecutionContext) -> Result<Response> {
    let namespace: DurableObjectNamespace = env.get("COUNTER")?;
    let stub = namespace.get_by_name("global")?;
    stub.fetch_with_str("https://counter/").await
}
```

The trait also has `alarm` and the WebSocket hibernation callbacks
(`websocket_message`, `websocket_close`, `websocket_error`).

## Service bindings and RPC (experimental)

An [`#[entrypoint]`](crate::entrypoint) struct is exported as a class that
extends `WorkerEntrypoint`. Its methods can be called over RPC from another
Worker through a service binding:

```rust,no_run
use worker::*;

#[entrypoint]
pub struct Greeter {}

impl WorkerEntrypoint for Greeter {
    type Env = js_sys::Object;

    fn new(_ctx: ExecutionContext, _env: js_sys::Object) -> Self {
        Self {}
    }
}

#[entrypoint]
impl Greeter {
    pub fn greet(&self, name: String) -> String {
        format!("Hello, {name}")
    }
}
```

There are no generated bindings for a stub's RPC methods, because they depend
on your service. Declare them yourself with `wasm_bindgen`, the same way the
generated bindings are written:

```rust,no_run
use wasm_bindgen::prelude::*;
use worker::*;

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(extends = js_sys::Object)]
    pub type GreeterService;

    #[wasm_bindgen(method, catch)]
    fn greet(this: &GreeterService, name: &str) -> js_sys::Promise<String, Error>;
}

#[event(fetch)]
async fn fetch(_req: Request, env: js_sys::Object, _ctx: ExecutionContext) -> Result<Response> {
    let greeter: GreeterService = env.get("GREETER")?;
    Response::builder().ok(greeter.greet("Rust").await?)
}
```

The calling Worker's `wrangler.toml` binds the service:

```toml
[[services]]
binding = "GREETER"
service = "greeter"
entrypoint = "Greeter"
```

`#[entrypoint(default)]` makes the class the default export. Its impl then
holds the handlers, such as `async fn fetch(&self, req: Request)`, in place of
`#[event(...)]` functions.

## A typed environment

Instead of looking bindings up by string, you can declare an `Env` type with
one getter per binding. The handler macros pass the argument through as
whatever type you name.

```rust,no_run
use wasm_bindgen::prelude::*;
use worker::*;

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(extends = js_sys::Object)]
    pub type Env;

    #[wasm_bindgen(method, getter = CACHE)]
    fn cache(this: &Env) -> KvNamespace;

    #[wasm_bindgen(method, getter = GREETING)]
    fn greeting(this: &Env) -> String;
}

#[event(fetch)]
async fn fetch(_req: Request, env: Env, _ctx: ExecutionContext) -> Result<Response> {
    let cached = env.cache().get("greeting").await?;
    Response::builder().ok(cached.unwrap_or_else(|| env.greeting()))
}
```

`EnvExt` also works on such an `Env`, since it extends `js_sys::Object`.

<!-- TODO: the repository's compat Worker generates its Env from a .d.ts with
ts-gen in a build script (compat/build.rs). Document that path once ts-gen is
published and a generator for wrangler config exists. -->

# Deploy

```sh
npx wrangler login
npx wrangler deploy
```

`wrangler deploy` runs the `[build]` command and uploads the result. Create KV namespaces, D1 databases and R2 buckets first with
`npx wrangler kv namespace create`, `npx wrangler d1 create` and
`npx wrangler r2 bucket create`, and put their IDs in `wrangler.toml`.

# Choose a target

`worker-build` builds for `wasm32-unknown-unknown` unless you pass
`--emscripten`.

`wasm32-unknown-unknown` has no C library. Use it when your dependencies are
pure Rust. It gives the smallest module.

`wasm32-unknown-emscripten` (`worker-build --emscripten`) links your crate
through Emscripten, which provides a C library, a POSIX layer and an in-memory
file system. Use it when a dependency compiles C code, needs `libc`, or uses
`std::fs` or Tokio. With the `experimental_tokio` feature, handlers run on a
Tokio runtime, and `tokio::time` and `tokio::net` TCP connections work. The
module is larger, and the first build downloads the Emscripten SDK.

An Emscripten build links a binary, and `--emscripten` rejects a `cdylib`.
Make the library an `rlib`, put the handlers in it as usual, and add a
`src/main.rs` that links it, with an empty `main`. Pass `--bin <name>` if the
package has several binaries.

```toml
# Cargo.toml
[lib]
crate-type = ["rlib"]
```

```rust,ignore
// src/main.rs
use my_worker as _;

fn main() {}
```

```toml
# wrangler.toml
compatibility_flags = ["new_module_registry", "nodejs_compat"]

[build]
command = "cargo install -q worker-build && worker-build --release --emscripten"
```

The `new_module_registry` flag gives the Emscripten glue `import.meta.url`.
Install the target with `rustup target add wasm32-unknown-emscripten`. emcc
needs Python 3.10 or later as `python3`; the one that ships with Xcode is
3.9.

<!-- TODO(Guy): the release plan makes Emscripten the default target, with
panic=unwind. worker-build on the branch still defaults to
wasm32-unknown-unknown and panic=abort. Rewrite this section and "Panics"
when the default flips. Also confirm what an Emscripten project needs in
Cargo.toml (bin target, src/main.rs) and point at a template. -->

# Debugging

## Panics

A panic prints its message and location with `console.error`. In
`wrangler dev` this appears in the terminal; in production it appears in
[Workers Logs](https://developers.cloudflare.com/workers/observability/logs/workers-logs/)
and `npx wrangler tail`.

What happens after a panic depends on how the Worker was built:

- `wasm32-unknown-unknown` with the default `panic=abort`: the WebAssembly
  instance can't be used again. The isolate is condemned: other requests in
  flight on it fail, and the next request starts a fresh isolate.
- `worker-build --panic-unwind`: the panic fails only its own request, and the
  instance keeps serving. This rebuilds the standard library and needs a
  nightly toolchain.
- `--emscripten`: panics unwind by default. A panic with no Rust frame to
  unwind to, such as one inside Tokio's drivers, aborts the instance and
  condemns the isolate as above.

An `unreachable` trap, a stack overflow or running out of memory also condemns
the isolate in every build.

To handle panics yourself, set a hook in a `start` function. The SDK's default
hook is installed first, so yours replaces it:

```rust,no_run
use worker::*;

#[event(start)]
fn start() {
    std::panic::set_hook(Box::new(|info| {
        console_error!("panic: {info}");
    }));
}
```

A `fetch` handler that returns `Err` logs the error and responds with status
500. `#[event(fetch, respond_with_errors)]` puts the error's text in the
response body instead.

## Source maps

`worker-build` can write a source map that maps WebAssembly offsets to Rust
files and lines:

```toml
[package.metadata.wasm-pack.profile.dev]
source-map = true

[package.metadata.wasm-pack.profile.release]
source-map = true
```

The map is written to `build/index_bg.wasm.map`. Debug (`--dev`) maps embed the
source text, so a debugger can show it without your files; install
`rustup component add rust-src` to include the standard library's. With
`source-map-variables = true` in the dev profile, Chrome DevTools also shows
local variables. See the
[worker-build README](https://github.com/cloudflare/workers-rs/tree/main/worker-build#wasm-source-maps)
for the trade-offs.

To debug locally, run `npx wrangler dev` and press `d` to open DevTools.

<!-- TODO(Guy): confirm that wrangler dev's DevTools loads
build/index_bg.wasm.map without extra config, and whether production stack
traces (wrangler tail / Workers Logs) are symbolicated from it. -->

## Logging

[`console_log!`](crate::console_log), `console_warn!`, `console_error!` and
`console_debug!` take `format!` arguments and write to the console.
