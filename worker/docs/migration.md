Upgrade a Worker from `worker` 0.9 or 0.10 to this release.

<!-- TODO(Guy): name the release version (0.11?). 0.10.0 shipped on
2026-12-25 with the hand-written bindings, so this guide treats 0.9 and 0.10
as one starting point. -->

In 0.9 and 0.10, the bindings were written by hand. In this release they are
generated from `@cloudflare/workers-types`, so the Rust API follows the
JavaScript API: the same names in snake_case, one method per overload, and the
same nullability. The Rust helpers you used most (`#[event]`, `Router`,
`console_log!`, `Delay`, `Cors`, serde, `ByteStream`) are still here, often
with the same names. The crate page explains the naming rules under
[How the bindings work](crate#how-the-bindings-work).

Most changes are mechanical. Work through it in this order:

1. Update `Cargo.toml`, `.cargo/config.toml` and `wrangler.toml` ([Project
   setup](#project-setup)).
2. Change the handler signatures ([Handlers](#handlers)).
3. Run `cargo check` and fix each error. [Compiler errors](#compiler-errors)
   maps the common error messages to the section with the fix.
4. Run `npx wrangler dev` and test every route. Some changes compile but
   behave differently; they are listed in [Behavior changes](#behavior-changes).

Old code is marked `// 0.10` and new code `// new`. Every new snippet in this
guide compiles against this release.

A few things have no direct replacement and take the most time. Check for
them first:

- `WebSocket::events()` is gone: add event listeners ([WebSockets](#websockets)).
- `Socket` no longer implements Tokio's `AsyncRead` and `AsyncWrite`
  ([Sockets](#sockets)).
- There is no `Ai` binding and no `worker::observability`
  ([Bindings](#bindings), [Other renames](#other-renames)).
- Queue messages are untyped `JsValue`s ([Queues](#queues)).
- `RequestInit::builder()` builds a type that `fetch` rejects; use
  `builder_typed()` ([Requests](#requests)).
- Some calls return [`JsException`](crate::JsException) instead of
  [`Error`](crate::Error) ([Errors](#errors)).
- `worker::Url` is now the JavaScript `URL` class, not `url::Url`.
- `Response::from_json` and the other constructors moved to
  `Response::builder()`, and the compiler doesn't point there
  ([Responses](#responses)).

If a library you depend on takes `worker` types in its public API, such as a
`&KvStore`, it needs a release for this version before your project can
upgrade: two versions of `worker` in one build don't interoperate.

# Project setup

## Cargo.toml

```toml
[dependencies]
# 0.10: worker = { version = "0.10", features = ["d1", "queue", "http", "axum"] }
worker = { version = "0.10", features = ["http"] }
```

<!-- TODO(release): replace "0.10" with the release version here. -->

- Remove the `d1`, `queue`, `axum` and `timezone` features. D1 and Queues are
  always available; `axum` and `timezone` are gone.
- Add the `url` feature if you use `req.url_parsed()`, `worker::url` or
  `Fetch::from(url::Url)`. It is no longer on by default.
- `serde` is still a default feature.
- `worker` no longer re-exports `worker_sys`, `web_sys`, `async_trait` or
  `serde_wasm_bindgen`. Add `serde-wasm-bindgen` to your dependencies if you
  convert JavaScript values with serde, for example D1 rows or queue messages.
- `js_sys` and `wasm_bindgen` are re-exported. If your crate has no `js-sys`
  dependency of its own, write `worker::js_sys::Object`, or bring it into
  scope with `use worker::*;`.

While this release depends on a patched wasm-bindgen, any `web-sys`,
`js-sys` or `wasm-bindgen` dependency in your project must resolve to the
same versions, so pin them exactly:

```toml
web-sys = "=0.3.107"
```

Otherwise a fresh `Cargo.lock` picks newer crates.io versions, Cargo warns
that a patch "was not used", and the build fails with macro errors inside
`worker/src/bindings.rs`.

<!-- TODO(Guy): until the wasm-bindgen unfork, serde-wasm-bindgen must resolve
to the patched copy (vendor-patches/serde-wasm-bindgen, =0.6.5) and apps have
to be workspace members to pick up the [patch] entries. Say what users do once
it is published. -->

## .cargo/config.toml

The bindings use js-sys's unstable API. `worker-build` adds the flag, but
`cargo check`, `cargo clippy` and rust-analyzer need it too:

```toml
[build]
target = "wasm32-unknown-unknown"

[target.wasm32-unknown-unknown]
rustflags = ["--cfg", "js_sys_unstable_apis"]
```

Without it, a wasm32 build fails with:

```text
worker needs `--cfg js_sys_unstable_apis` in RUSTFLAGS (see README.md)
```

On the host target, the crate is empty, and every `worker::` path fails to
resolve.

## wrangler.toml

```toml
main = "build/index.js"

[build]
command = "cargo install -q worker-build && worker-build --release"
```

- If `main` is `build/worker/shim.mjs`, change it to `build/index.js`.
  `worker-build` no longer writes the `shim.mjs` alias.
- Remove `RUN_TO_COMPLETION` from `[vars]` or the build environment. It is
  ignored. Use [`ExecutionContext::spawn`](crate::ExecutionContext::spawn) for
  work that must finish after the response.
- Update `worker-build` together with `worker`. The flags are the same:
  `--release`, `--dev`, `--panic-unwind`, `--emscripten`.

## Emscripten builds

`worker-build --emscripten` needs a different project layout from the
default `wasm32-unknown-unknown` build:

```toml
# Cargo.toml: wasm32-unknown-unknown needs a cdylib.
[lib]
crate-type = ["cdylib"]
```

```toml
# Cargo.toml: --emscripten rejects a cdylib and links a binary.
[lib]
crate-type = ["rlib"]
```

```rust,ignore
// src/main.rs, for --emscripten only
use my_worker as _;

fn main() {}
```

```toml
# wrangler.toml, for --emscripten only
compatibility_flags = ["new_module_registry", "nodejs_compat"]
```

- emcc needs Python 3.10 or later as `python3`. The Python that ships with
  Xcode is 3.9, and emcc then fails with an assertion inside a very long link
  command.
- Panics unwind, so `js_sys::Function::from_fn` requires an `UnwindSafe`
  closure. Code that builds for `wasm32-unknown-unknown` can fail here until
  you wrap the captured values in `std::panic::AssertUnwindSafe`.
- A module that fails to load with "Incorrect type for map entry
  '___instance_signal'" hit a `worker-build` bug, fixed in an upcoming
  release.

<!-- TODO(Guy): if Emscripten becomes the default, the templates need the rlib
+ bin layout and the two flags, and worker-build should check Python and the
flags. -->

# Handlers

```rust,ignore
// 0.10
#[event(fetch)]
async fn fetch(req: Request, env: Env, ctx: Context) -> Result<Response> {
    let kv = env.kv("CACHE")?;
    Response::ok("hi")
}
```

```rust,no_run
// new
use worker::*;

#[event(fetch)]
async fn fetch(req: Request, env: js_sys::Object, ctx: ExecutionContext) -> Result<Response> {
    let kv: KvNamespace = env.get("CACHE")?;
    Response::builder().ok("hi")
}
```

- `worker::Env` is gone. Take the environment as `js_sys::Object` and look up
  bindings with [`EnvExt`](crate::EnvExt), or declare a typed `Env` (see
  [A typed environment](crate::docs::getting_started#a-typed-environment)).
  The macro passes the argument through as whatever type you name.
- `Context` is [`ExecutionContext`](crate::ExecutionContext).
- The error type of a handler must convert into `JsValue`. `worker::Error`
  and `JsValue` both do.

The other handler kinds:

```rust,ignore
// 0.10
#[event(scheduled)]
async fn scheduled(event: ScheduledEvent, env: Env, ctx: ScheduleContext) {}

#[event(queue)]
async fn queue(batch: MessageBatch<Job>, env: Env, ctx: Context) -> Result<()> {
    for message in batch.messages()? {
        let job: &Job = message.body();
    }
    Ok(())
}

#[event(connect(tcp))]
async fn connect(socket: Socket, env: Env, ctx: Context) -> Result<()> { Ok(()) }
```

```rust,no_run
// new
use worker::*;

#[derive(serde::Deserialize)]
struct Job {
    id: u32,
}

#[event(scheduled)]
async fn scheduled(controller: ScheduledController, env: js_sys::Object, ctx: ExecutionContext) {
    console_log!("{} at {}", controller.cron(), controller.scheduled_time());
}

#[event(queue)]
async fn queue(batch: MessageBatch, env: js_sys::Object, ctx: ExecutionContext) -> Result<()> {
    for message in batch.messages() {
        let job: Job = message.body_into()?;
        message.ack()?;
    }
    Ok(())
}

#[event(connect)]
async fn connect(socket: Socket, env: js_sys::Object, ctx: ExecutionContext) -> Result<()> {
    socket.close().await?;
    Ok(())
}
```

- `scheduled` gets a [`ScheduledController`](crate::ScheduledController)
  (`cron()`, `scheduled_time()`, `no_retry()`). `ScheduledEvent::ty()` has no
  replacement.
- `queue` gets an untyped `MessageBatch`. Deserialize each body with
  `message.body_into::<T>()?`. `messages()` returns a `Vec`, and `ack`,
  `retry`, `ack_all` and `retry_all` return `Result`.
- `connect` has no `(tcp)` or `(udp)` form: one handler serves both.
  `UdpSocket` is gone.
- `email` is unchanged apart from `env` and `ctx`.
- `start` is unchanged.

Custom request and response types implement
[`FromRequest`](crate::FromRequest) and [`IntoResponse`](crate::IntoResponse):
`from_raw(web_sys::Request)` is `from_request(Request) -> Result<Self>`, and
`into_raw()` is `into_response() -> Result<Response>`.

`ctx.wait_until(future)` is now `ctx.spawn(future)`. The generated
`wait_until` takes a JavaScript `&Promise`, as in JavaScript.

# Compiler errors

Search this list for the start of the error message.

- ``cannot find type `Env` in this scope``, ``cannot find type `Context` in
  this scope``: see [Handlers](#handlers). Ignore the hint to import
  `std::task::Context`.
- ``no method named `kv` found for struct `worker::js_sys::Object` ``, and the
  same for `secret`, `var`, `d1`, `bucket`, `durable_object`, `service`,
  `queue`: see [Bindings](#bindings).
- ``expected `&Response`, found `&str` `` on `Response::ok(..)`,
  ``this function takes 0 arguments but 2 arguments were supplied`` on
  `Response::error(..)`, ``no associated function or constant named
  `from_json` found``: see [Responses](#responses).
- ``no method named `with_status` found``, ``no method named `status_code`
  found``: see [Responses](#responses).
- ``the `?` operator cannot be applied to type `std::string::String` `` on
  `req.url()?`, ``expected `Value`, found `JsValue` `` on `req.json()`: see
  [Requests](#requests).
- ``no method named `set` found for enum `std::result::Result` `` after
  `Headers::new()`: see [Headers](#headers).
- ``no method named `text` found for struct `worker::js_sys::Promise` `` on
  `kv.get(..).text()`, ``the `?` operator cannot be applied to type
  `worker::js_sys::Promise<(), worker::Error>` `` on `kv.put(..)?`: see
  [KV](#kv).
- ``cannot find `query` in `worker` `` (the D1 macro), ``cannot find type
  `D1Type` ``: see [D1](#d1).
- ``cannot find type `State` ``, ``not all trait items implemented, missing:
  `Env` ``, ``expected `Result<(), Error>`, found `Result<Response, Error>` ``
  on `alarm`, ``no method named `put_multiple` found``: see
  [Durable Objects](#durable-objects).
- ``no field `server` on type `worker::WebSocketPair` ``, ``cannot find type
  `WebSocketIncomingMessage` ``, ``no method named `events` found``: see
  [WebSockets](#websockets).
- ``expected `&Promise`, found `async` block`` on `ctx.wait_until`: use
  `ctx.spawn`.
- ``no variant, associated function, or constant named `RustError` found for
  enum `worker::Error` ``: see [Errors](#errors).
- ``cannot find type `FormEntry` ``: see [Requests](#requests).
- `` `connect` has no protocol option``: see [Handlers](#handlers).
- `` `worker::Url` and `url::Url` have similar names``: `worker::Url` is now
  the JavaScript `URL` class. Use `url::Url` with the `url` feature.
- ``depends on `worker` with feature `d1` but `worker` does not have that
  feature``: see [Cargo.toml](#cargotoml).
- `` `?` couldn't convert the error to `worker::Error` `` with ``From<!>`` or
  ``From<Infallible>``: see [http and axum](#http-and-axum).
- `` `?` couldn't convert the error to `MyError` `` with
  ``From<JsException>`` not implemented: see [Errors](#errors).
- ``expected `&RequestInit<RequestInitCfProperties>`, found
  `&RequestInit<Object>` `` (or the reverse for `Request`): see
  [Requests](#requests).
- ``no method named `query_pairs` found`` (and other `url::Url` methods):
  `worker::Url` is now the JavaScript `URL` class.
- ``class `X` referenced by an impl block does not match any exported
  struct`` from the wasm-bindgen CLI: put `#[entrypoint(default)]` on both
  the struct and its impl. See [RPC](#rpc).
- A Cargo warning that a `[patch.crates-io]` entry "was not used", followed
  by errors inside `worker/src/bindings.rs`: see [Cargo.toml](#cargotoml).
- `--emscripten` refusing `crate-type = ["cdylib"]`, or emcc failing with a
  Python assertion: see [Emscripten builds](#emscripten-builds).
- ``can't compare `std::string::String` with `Method` `` (E0277) on
  `req.method() == Method::Get`: `req.method()` returns a `String`. Parse it with `req.method().parse::<Method>()?`
  or compare with `"GET"`.

# Bindings

Each 0.10 shortcut on `Env` becomes `env.get::<T>(name)`, with `T` the
generated binding type:

```rust,ignore
// 0.10
let token = env.secret("API_TOKEN")?.to_string();
let greeting = env.var("GREETING")?.to_string();
let kv = env.kv("CACHE")?;
let db = env.d1("DB")?;
let bucket = env.bucket("FILES")?;
let counter = env.durable_object("COUNTER")?;
let backend = env.service("BACKEND")?;
let jobs = env.queue("JOBS")?;
```

```rust,no_run
// new
use worker::*;

fn bindings(env: &js_sys::Object) -> Result<()> {
    let token: String = env.secret("API_TOKEN")?;
    let greeting: String = env.var("GREETING")?;
    let kv: KvNamespace = env.get("CACHE")?;
    let db: D1Database = env.get("DB")?;
    let bucket: R2Bucket = env.get("FILES")?;
    let counter: DurableObjectNamespace = env.get("COUNTER")?;
    let backend: Fetcher = env.get("BACKEND")?;
    let jobs: Queue = env.get("JOBS")?;
    Ok(())
}
```

`env.get` fails when the binding is missing but doesn't check its type, so
name the right one. Renamed binding types:

- `KvStore` is [`KvNamespace`](crate::KvNamespace), `Bucket` is
  [`R2Bucket`](crate::R2Bucket), `D1Database` keeps its name.
- `ObjectNamespace`, `ObjectId`, `Stub`, `State` and `Storage` are
  `DurableObjectNamespace`, `DurableObjectId`, `DurableObjectStub`,
  `DurableObjectState` and `DurableObjectStorage`.
- `SecretStore` is `SecretsStoreSecret`, `RateLimiter` is `RateLimit`,
  `DynamicDispatcher` is `DispatchNamespace`.
- `Hyperdrive`, `AnalyticsEngineDataset`, `SendEmail` and `Fetcher` keep
  their names.

There is no `Ai` type in this release. Declare the methods you use, as in
[Service bindings and RPC](crate::docs::getting_started#service-bindings-and-rpc-experimental):

```rust,no_run
use wasm_bindgen::prelude::*;
use worker::*;

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(extends = js_sys::Object)]
    pub type Ai;

    #[wasm_bindgen(method, catch)]
    fn run(this: &Ai, model: &str, inputs: &JsValue) -> js_sys::Promise<JsValue, Error>;
}
```

<!-- TODO(Guy): Ai is missing from generate.sh's --export list (raised on #1200). -->

`RouteContext` no longer has binding shortcuts (`ctx.kv(..)`, `ctx.secret(..)`
and so on). Use `ctx.env`, which is your environment value. See
[Router](#router).

# Requests

```rust,ignore
// 0.10
let url = req.url()?;
let method = req.method();
let body: Body = req.json().await?;
let bytes = req.bytes().await?;
req.headers_mut()?.set("x-a", "1")?;
```

```rust,no_run
// new
use worker::*;

#[derive(serde::Deserialize)]
struct Body {
    name: String,
}

async fn read(req: Request) -> Result<()> {
    let url: String = req.url();
    let parsed: url::Url = req.url_parsed()?; // feature "url"
    let path = req.path();
    let method: Method = req.method().parse()?;
    let country = req.cf().and_then(|cf| cf.country());
    let copy = req.clone()?;
    let body: Body = copy.json_into().await?;
    let bytes: Vec<u8> = req.bytes().await?.to_vec();
    Ok(())
}
```

The headers of the request a handler receives are immutable: `set` on them
returns an error. To change them, copy them into a new `Headers` and build a
new `Request` from the old one with them:

```rust,no_run
use wasm_bindgen::JsCast;
use worker::*;

async fn forward(req: &Request) -> Result<Response> {
    let headers = Headers::new_with_headers(&req.headers())?;
    headers.set("x-a", "1")?;
    let init = RequestInit::builder().headers_with_headers(&headers).build();
    // A copy of `req` (method, URL and body) with the new headers. The
    // constructor is typed for any request, so view `req` as one.
    let copy = Request::new_with_request_and_init(req.unchecked_ref(), &init)?;
    fetch_with_request(&copy).await
}
```

- `url()` returns the `String`; `url_parsed()` returns a `url::Url`.
- `method()` returns the `String`; parse it into [`Method`](crate::Method).
- The body readers take `&self`. `json()` returns a `JsValue`; use
  `json_into::<T>()` for serde. `bytes()` returns a `Uint8Array`.
- `headers_mut()` is gone. `headers()` returns the live `Headers`, which can
  be changed only on a request the Worker constructed itself.
- `cf()` returns the generated `IncomingRequestCfProperties`.
  `Cf::timezone()` (chrono) is gone; parse `timezone()` yourself.

Form data:

```rust,ignore
// 0.10
match req.form_data().await?.get("file") {
    Some(FormEntry::Field(text)) => {}
    Some(FormEntry::File(file)) => { let bytes = file.bytes().await?; }
    None => {}
}
```

```rust,no_run
// new
use worker::*;

async fn upload(req: Request) -> Result<()> {
    match req.form_data().await?.get("file") {
        Some(FormDataGetResult::String(text)) => {}
        Some(FormDataGetResult::File(file)) => {
            let name = file.name();
            let bytes = file.bytes().await?.to_vec();
        }
        None => {}
    }
    Ok(())
}
```

Building a request:

```rust,ignore
// 0.10
let req = Request::new_with_init(
    "https://example.com",
    RequestInit::new().with_method(Method::Post).with_body(Some(body.into())),
)?;
```

```rust,no_run
// new
use worker::*;

fn build() -> Result<()> {
    let get = Request::new_with_method("https://example.com", Method::Post)?;
    let init = RequestInit::<RequestInitCfProperties>::builder_typed()
        .method("POST")
        .body_with_str("{}")
        .build();
    let post = Request::<wasm_bindgen::JsValue, _>::new_with_str_and_init("https://example.com", &init)?;
    Ok(())
}
```

`RequestInit` is generic over the type of its `cf` field. Build it with
`builder_typed()` and name `RequestInitCfProperties` as above. The plain
`RequestInit::builder()` builds a `RequestInit<Object>`, which the global
`fetch_with_str_and_init` rejects, and a `Request` made from it is a
`Request<_, Object>`, which `Fetch::Request` rejects. `Fetcher::fetch_with_*`
take the plain builder's type.

<!-- TODO(Guy): consider defaulting the cf type in builder() so the common
case needs no turbofish. -->

# Responses

```rust,ignore
// 0.10
Response::ok("hi")
Response::error("not found", 404)
Response::from_json(&value)
Response::from_html(html)
Response::from_bytes(bytes)
Response::empty()
Response::from_websocket(client)
Response::builder().with_status(201).with_header("x-a", "1")?.ok("hi")
Response::ok("hi")?.with_status(404).with_cors(&cors)?
```

```rust,no_run
// new
use worker::*;

fn responses(value: serde_json::Value, client: WebSocket, cors: Cors) -> Result<()> {
    Response::builder().ok("hi")?;
    Response::builder().error("not found", 404)?;
    Response::builder().from_json(&value)?;
    Response::builder().from_html("<p>hi</p>")?;
    Response::builder().from_bytes(vec![1u8, 2, 3])?;
    Response::builder().empty()?;
    Response::builder().from_websocket(client)?;
    Response::builder().status(201).header("x-a", "1")?.ok("hi")?;
    Response::builder().status(404).cors(&cors)?.ok("hi")?;
    Response::redirect_with_status("https://example.com/", 302)?;
    Ok(())
}
```

Every constructor moved to [`Response::builder`](crate::Response::builder),
which is the generated `ResponseInit` builder with the 0.10 shortcuts added.
`Response::ok` still exists, but it is now the JavaScript `ok` getter, which
is why the 0.10 call gives a confusing type error.

A JavaScript `Response` can't be changed after it is made, so `with_status`,
`with_headers` and `headers_mut` are gone. To change a response you already
have, split it with [`into_parts`](crate::Response::into_parts):

```rust,no_run
use worker::*;

fn not_found(upstream: Response) -> Result<Response> {
    let (builder, body) = upstream.into_parts();
    builder.status(404).body(body)
}
```

`res.with_cors(&cors)?` still works on a response the Worker built. It fails on
one received from `fetch`, whose headers are immutable; rebuild that one with
`into_parts` first.

Reading a response:

```rust,ignore
// 0.10
res.status_code()
res.json::<T>().await?
res.bytes().await?
res.stream()?
res.cloned()?
res.websocket()
```

```rust,no_run
// new
use worker::*;

async fn read(res: Response) -> Result<()> {
    let status: u16 = res.status();
    let copy = res.clone()?;
    let value: serde_json::Value = copy.json_into().await?;
    let socket = res.web_socket();
    let stream = res.bytes_stream(); // Option<ByteStream>
    Ok(())
}
```

`with_encode_body(EncodeBody::Manual)` is
`.encode_body(ResponseInitEncodeBody::Manual)` on the builder.

# Headers

```rust,ignore
// 0.10
let headers = Headers::new();
headers.set("x-a", "1")?;
for (name, value) in headers.entries() {}
```

```rust,no_run
// new
use worker::*;

fn headers() -> Result<()> {
    let headers = Headers::new()?;
    headers.set("x-a", "1")?;
    headers.append("set-cookie", "a=1")?;
    let cookies: Vec<String> = headers.get_all("set-cookie")?;
    for (name, value) in &headers {
        let (name, value) = (String::from(name), String::from(value));
    }
    let collected: Headers = [("x-b", "2")].into_iter().collect();
    Ok(())
}
```

`Headers::new()` returns `Result`; `Headers::default()` doesn't. Iterating
yields JavaScript strings, which convert with `String::from`. Collecting into
`Headers` skips invalid names and values.

# Outbound fetch

```rust,ignore
// 0.10
Fetch::Url(Url::parse("https://example.com")?).send().await?;
backend.fetch_request(req).await?;
```

```rust,no_run
// new
use wasm_bindgen::convert::Upcast;
use worker::*;

async fn outbound(backend: Fetcher, req: Request) -> Result<()> {
    let res = Fetch::from("https://example.com").send().await?;
    let res = fetch_with_str("https://example.com").await?;

    let init = RequestInit::<RequestInitCfProperties>::builder_typed()
        .method("POST")
        .body_with_str("hi")
        .cache(RequestInitCache::NoStore)
        .build();
    let res = fetch_with_str_and_init("https://example.com", &init).await?;

    let res = backend.fetch_with_str("https://backend/health").await?;
    let res = backend.fetch_with_request::<wasm_bindgen::JsValue>(req.upcast()).await?;
    Ok(())
}
```

- `Fetch::Url` holds a `String`. `From<url::Url>` needs the `url` feature.
- `fetch_with_str`, `fetch_with_str_and_init` and `fetch_with_request` are the
  generated global `fetch`.
- `CacheMode` is `RequestInitCache`.
- `Fetcher::fetch_with_*` are its overloads. Under the `http` feature, they
  no longer return `http` types; convert with `try_into()`.
- `Fetcher::into_rpc` is gone. See [RPC](#rpc).

# Router

```rust,ignore
// 0.10
Router::new()
    .get_async("/kv/:key", |_req, ctx| async move {
        let kv = ctx.kv("CACHE")?;
        // ...
    })
    .run(req, env)
    .await
```

```rust,no_run
// new
use worker::*;

async fn route(req: Request, env: js_sys::Object) -> Result<Response> {
    Router::<js_sys::Object>::new()
        .get("/", |_req, _ctx| Response::builder().ok("home"))
        .get_async("/kv/:key", |_req, ctx| async move {
            let kv: KvNamespace = ctx.env.get("CACHE")?;
            let key = ctx.param("key").cloned().unwrap_or_default();
            Response::builder().ok(kv.get(&key).await?.unwrap_or_default())
        })
        .run(req, env)
        .await
}
```

`Router` is generic over the environment type. Name it when a handler uses
`ctx.env`: `Router::<Env>::new()`. Shared data works as before:
`Router::<Env, D>::with_data(data)` and `ctx.data`.

# KV

The generated `get`, `put` and `list` take the JavaScript names, so the 0.10
builders gained a `_builder` suffix.

```rust,ignore
// 0.10
kv.put("k", "v")?.execute().await?;
kv.put("k", &value)?.expiration_ttl(60).execute().await?;
let text = kv.get("k").text().await?;
let value = kv.get("k").json::<T>().await?;
let keys = kv.list().prefix("a".into()).execute().await?.keys;
kv.put_bytes("k", &bytes)?.execute().await?;
```

```rust,no_run
// new
use worker::*;

#[derive(serde::Serialize, serde::Deserialize)]
struct Value {
    n: u32,
}

async fn kv(kv: KvNamespace) -> Result<()> {
    kv.put("k", "v").await?;
    let text: Option<String> = kv.get("k").await?;
    kv.delete("k").await?;

    kv.put_builder("k", &Value { n: 1 })?
        .expiration_ttl(60)
        .execute()
        .await?;
    let value: Option<Value> = kv.get_builder("k").cache_ttl(60).json().await?;
    let bytes: Option<Vec<u8>> = kv.get_builder("k").bytes().await?;

    let list = kv.list_builder().prefix("a").limit(10).execute().await?;
    for key in list.keys() {
        let name: String = key.name();
    }

    kv.put_bytes("k", &[1, 2, 3]).execute().await?;
    let many = kv.get_bulk(&["a", "b"]).text().await?;
    Ok(())
}
```

- `KvError` is gone; errors are [`Error`](crate::Error).
- The list result has getters instead of fields: `keys()`,
  `list_complete()`, `cursor()`.
- `put_bytes` no longer returns `Result`.

# D1

```rust,ignore
// 0.10
let statement = worker::query!(&db, "SELECT * FROM people WHERE id > ?", &1)?;
let people: Vec<Person> = statement.all().await?.results()?;
let first: Option<Person> = statement.first(None).await?;
let name: Option<String> = statement.first(Some("name")).await?;
```

```rust,no_run
// new
use wasm_bindgen::JsValue;
use worker::*;

#[derive(serde::Deserialize)]
struct Person {
    id: u32,
    name: String,
}

async fn people(db: D1Database) -> Result<()> {
    let statement = db
        .prepare("SELECT * FROM people WHERE id > ?")
        .bind(&[JsValue::from(1)])?;

    let people: Vec<Person> = statement
        .all()
        .await?
        .results()
        .into_iter()
        .map(|row| Ok(serde_wasm_bindgen::from_value(row)?))
        .collect::<Result<_>>()?;

    let first: Option<Person> = statement
        .first_typed::<JsValue>()
        .await?
        .map(serde_wasm_bindgen::from_value)
        .transpose()?;

    let name: Option<String> = statement.first_with_col_name_typed::<String>("name").await?;

    let changes = db.prepare("DELETE FROM people").run().await?.meta().changes();
    db.batch(&[db.prepare("SELECT 1"), db.prepare("SELECT 2")]).await?;
    Ok(())
}
```

`query!`, `D1Type`, `bind_refs`, `batch_bind` and the typed `results::<T>()`
are gone. Bind `JsValue`s, and convert rows with `serde_wasm_bindgen`. To keep
`query!`'s behavior of binding serde values of any mix of types, with `None` as
SQL `NULL`, define this macro:

```rust,no_run
use worker::*;

macro_rules! query {
    ($db:expr, $sql:expr $(, $arg:expr)* $(,)?) => {{
        let serializer = serde_wasm_bindgen::Serializer::new().serialize_missing_as_null(true);
        let values: Vec<wasm_bindgen::JsValue> =
            vec![$(serde::Serialize::serialize(&$arg, &serializer)?),*];
        $db.prepare($sql).bind(&values)
    }};
}

async fn insert(db: &D1Database, name: &str, age: u32, email: Option<String>) -> Result<()> {
    query!(db, "INSERT INTO people (name, age, email) VALUES (?, ?, ?)", name, age, email)?
        .run()
        .await?;
    Ok(())
}
```

<!-- TODO(Guy): query!, D1Type and typed results live only in compat/src/d1.rs.
If they move into worker/src/ext before the release, replace this section
with them. -->

`raw_with_d1_prepared_statement_options` with `column_names` set returns
`[columns, ...rows]` in JavaScript, but its Rust type is a pair, so only the
first row is reachable. Until that is fixed, cast the result:

```rust,no_run
use wasm_bindgen::JsCast;
use worker::*;

async fn raw_with_columns(statement: &D1PreparedStatement) -> Result<js_sys::Array> {
    let options = D1PreparedStatementOptions::new();
    options.set_column_names(true);
    let result = statement
        .raw_with_d1_prepared_statement_options(&options)
        .await?;
    // Element 0 holds the column names; each later element is a row.
    Ok(result.unchecked_into::<js_sys::Array>())
}
```

<!-- TODO(Guy): ts-gen lowers the rest element of [string[], ...T[]] as one
slot. -->

`D1Error::cause()` is gone. A D1 error is an `Error::Js`, and the SQLite
message is the JavaScript error's `cause`.

# R2

```rust,ignore
// 0.10
bucket.put("k", "v".to_string()).http_metadata(metadata).execute().await?;
let text = bucket.get("k").execute().await?.unwrap().body().unwrap().text().await?;
bucket.list().prefix("t").limit(10).execute().await?;
bucket.delete_multiple(vec!["a", "b"]).await?;
```

```rust,no_run
// new
use worker::*;

async fn r2(bucket: R2Bucket) -> Result<()> {
    bucket.put_with_str("k", "v").await?;

    let metadata = R2httpMetadata::builder().content_type("text/plain").build();
    let options = R2PutOptions::builder()
        .http_metadata_with_r2http_metadata(&metadata)
        .build();
    bucket.put_with_str_and_r2_put_options("k", "v", &options).await?;

    if let Some(object) = bucket.get("k").await? {
        let text = object.text().await?;
        let size = object.size();
    }

    let listed = bucket
        .list_with_options(&R2ListOptions::builder().prefix("t").limit(10).build())
        .await?;
    for object in listed.objects() {
        let key = object.key();
    }

    bucket.delete("k").await?;
    bucket.delete_with_slice(&["a", "b"]).await?;
    Ok(())
}
```

The put, get and list builders became the generated overloads and options
builders (`R2PutOptions`, `R2GetOptions`, `R2ListOptions`, `R2httpMetadata`).
`Object` is `R2Object`, or `R2ObjectBody` when it has a body. Upload bytes
with `put_with_buffer` or `put_with_typed_array`, or a stream with `put`.

# Durable Objects

```rust,ignore
// 0.10
#[durable_object]
pub struct Counter {
    state: State,
    env: Env,
}

impl DurableObject for Counter {
    fn new(state: State, env: Env) -> Self {
        Self { state, env }
    }

    async fn fetch(&self, req: Request) -> Result<Response> {
        let count: u32 = self.state.storage().get("count").await?.unwrap_or(0);
        self.state.storage().put("count", count + 1).await?;
        Response::ok(count.to_string())
    }

    async fn alarm(&self) -> Result<Response> {
        Response::ok("done")
    }

    async fn websocket_message(&self, ws: WebSocket, message: WebSocketIncomingMessage) -> Result<()> {
        Ok(())
    }
}
```

```rust,no_run
// new
use worker::*;

#[durable_object]
pub struct Counter {
    state: DurableObjectState,
    env: js_sys::Object,
}

impl DurableObject for Counter {
    type Env = js_sys::Object;

    fn new(state: DurableObjectState, env: js_sys::Object) -> Self {
        Self { state, env }
    }

    async fn fetch(&self, req: Request) -> Result<Response> {
        let storage = self.state.storage();
        let count: u32 = storage.get_into("count").await?.unwrap_or(0);
        storage.put_serialized("count", &(count + 1)).await?;
        Response::builder().ok(count.to_string())
    }

    async fn alarm(&self) -> Result<()> {
        Ok(())
    }

    async fn websocket_message(&self, ws: WebSocket, message: DataKind) -> Result<()> {
        match message {
            DataKind::String(text) => ws.send_with_str(text)?,
            DataKind::ArrayBuffer(buffer) => ws.send(&js_sys::Uint8Array::new(&buffer))?,
        }
        Ok(())
    }
}
```

- Add `type Env`, the type of the constructor's `env` argument.
- `alarm` returns `Result<()>`.
- `websocket_message` gets a [`DataKind`](crate::DataKind), the generated
  `String` or `ArrayBuffer` union.
- `#[durable_object(connect)]` and `DurableObject::connect` are gone.
- Alarm retry information is not passed to `alarm`.

Storage:

```rust,ignore
// 0.10
storage.get::<u32>("k").await?;
storage.put("k", 1).await?;
storage.put_multiple(entries).await?;
storage.set_alarm(Duration::from_secs(60)).await?;
storage.transaction_sync(|| { /* ... */ Ok(()) })?;
```

```rust,no_run
// new
use worker::*;

#[derive(serde::Serialize)]
struct Entries {
    a: u32,
    b: u32,
}

async fn storage(storage: DurableObjectStorage) -> Result<()> {
    let value: Option<u32> = storage.get_into("k").await?;
    storage.put_serialized("k", &1).await?;
    storage.put_entries_serialized(&Entries { a: 1, b: 2 }).await?;
    storage.set_alarm(js_sys::Date::now() + 60_000.0).await?;
    let alarm: Option<i64> = storage.get_alarm().await?.map(|time| *time);
    storage.try_transaction_sync(|| {
        storage.sql().exec("INSERT INTO t VALUES (1)", &[])?;
        Ok(())
    })?;
    Ok(())
}
```

- `get::<T>` (serde) is `get_into::<T>`, and `put` (serde) is
  `put_serialized`. The generated `get` and `put` take raw JavaScript values.
- `put_multiple` is `put_entries_serialized`.
- `transaction_sync` is `try_transaction_sync`.
- **`set_alarm` takes an absolute time** in milliseconds since the epoch. In
  0.10, an `i64` or a `Duration` was an offset from now. The new call takes
  an `f64`, so converting `set_alarm(60_000)` to `set_alarm(60_000.0)` compiles
  but sets an alarm in 1970, which fires at once. Add `js_sys::Date::now()`.
- The async `transaction(closure)` and `block_concurrency_while(future)` have
  no replacement. The generated `block_concurrency_while` takes a JavaScript
  function.
- `SqlStorageValue` and the typed `exec` and cursor helpers are gone. `exec`
  takes `&[JsValue]`, and `cursor.to_array()` returns rows to convert with
  `serde_wasm_bindgen`.
- `state.wait_until` takes a `&Promise`.

Stubs:

```rust,ignore
// 0.10
let stub = env.durable_object("COUNTER")?.id_from_name("a")?.get_stub()?;
stub.fetch_with_request(req).await?;
```

```rust,no_run
// new
use wasm_bindgen::convert::Upcast;
use worker::*;

async fn call(namespace: DurableObjectNamespace, req: Request) -> Result<Response> {
    let stub = namespace.get_by_name("a")?;
    stub.fetch_with_str("https://counter/").await?;

    let stub = namespace.get(&namespace.id_from_name("a")?)?;
    stub.fetch_with_request::<wasm_bindgen::JsValue>(req.upcast()).await
}
```

WebSocket hibernation: `state.accept_web_socket(&ws)?`,
`accept_web_socket_with_tags`, `get_web_sockets()?` and
`get_web_sockets_with_tag(tag)?` return `Result`. Attachments are
`JsValue`s: `ws.serialize_attachment(&value)?` and
`ws.deserialize_attachment()?`.

# RPC

In 0.10, RPC methods were free `#[wasm_bindgen]` functions on the default
export, and callers used `Fetcher::into_rpc`. Now an entrypoint is a class,
and its methods are the RPC methods:

```rust,ignore
// 0.10
#[wasm_bindgen]
pub async fn add(a: u32, b: u32) -> u32 { a + b }
```

```rust,no_run
// new
use worker::*;

#[entrypoint]
pub struct Calculator {}

impl WorkerEntrypoint for Calculator {
    type Env = js_sys::Object;

    fn new(_ctx: ExecutionContext, _env: js_sys::Object) -> Self {
        Self {}
    }
}

#[entrypoint]
impl Calculator {
    pub fn add(&self, a: u32, b: u32) -> u32 {
        a + b
    }
}
```

`#[entrypoint(default)]` makes the class the default export; its impl then
holds `fetch` and the other handlers in place of `#[event(...)]` functions.
Put `#[entrypoint(default)]` on both the struct and the impl. The methods of
a `#[durable_object]` struct go in a `#[wasm_bindgen] impl`.

On the calling side, declare the stub's methods yourself. See
[Service bindings and RPC](crate::docs::getting_started#service-bindings-and-rpc-experimental).
RPC is experimental in this release.

# Queues

```rust,ignore
// 0.10
queue.send(Job { id: 1 }).await?;
queue.send_batch(vec![MessageBuilder::new(job).build()]).await?;
```

```rust,no_run
// new
use worker::*;

#[derive(serde::Serialize)]
struct Job {
    id: u32,
}

async fn send(queue: Queue, jobs: &[Job]) -> Result<()> {
    queue.send(serde_wasm_bindgen::to_value(&Job { id: 1 })?).await?;
    let batch = jobs
        .iter()
        .map(|job| Ok(MessageSendRequest::new(serde_wasm_bindgen::to_value(job)?)))
        .collect::<Result<js_sys::Array<MessageSendRequest<wasm_bindgen::JsValue>>>>()?;
    queue.send_batch(&batch).await?;
    Ok(())
}
```

`serde_wasm_bindgen::to_value` turns a Rust struct into a JavaScript object,
but a map, including `serde_json::json!({...})`, into a JavaScript `Map`,
which the queue delivers as `{}`. Serialize maps with the JSON-compatible
serializer:

```rust,no_run
use serde::Serialize;
use worker::*;

async fn send_json(queue: &Queue, value: &serde_json::Value) -> Result<()> {
    let serializer = serde_wasm_bindgen::Serializer::json_compatible();
    queue.send(value.serialize(&serializer)?).await?;
    Ok(())
}
```

Queue helpers that take serde values directly are coming in an upcoming
release. `MessageBuilder`, `BatchMessageBuilder`, `send_raw` and
`QueueContentType` are gone; `send_batch` takes a `js_sys::Array` of
`MessageSendRequest`s, and `delay_seconds` is an `f64` there. Receiving is in [Handlers](#handlers).

# Cache

```rust,ignore
// 0.10
let cache = Cache::default();
cache.get(&key, false).await?;
cache.put(&key, res.cloned()?).await?;
```

```rust,no_run
// new
use worker::*;

async fn cache(key: &str, res: Response) -> Result<()> {
    let cache: Cache = caches().default();
    let hit: Option<Response> = cache.match_with_str(key).await?;
    cache.put_with_str(key, &res.clone()?).await?;
    let deleted: bool = cache.delete_with_str(key).await?;
    let named = caches().open("mine").await?;
    Ok(())
}
```

The JavaScript globals are functions: `caches()`, `crypto()`, `console()`.

# WebSockets

```rust,ignore
// 0.10
let pair = WebSocketPair::new()?;
pair.server.accept()?;
let mut events = pair.server.events()?;
while let Some(event) = events.next().await { /* ... */ }
```

```rust,no_run
// new
use wasm_bindgen::JsCast;
use worker::*;

fn echo() -> Result<Response> {
    let (client, server) = WebSocketPair::new()?.into();
    server.accept()?;
    let socket = server.clone();
    let on_message: js_sys::Function<fn(MessageEvent) -> js_sys::Undefined> =
        js_sys::Function::from_fn(move |event: MessageEvent| {
            if let Some(text) = event.data().as_string() {
                let _ = socket.send_with_str(format!("echo {text}"));
            }
            js_sys::Undefined::UNDEFINED
        });
    server.add_event_listener("message", on_message.unchecked_ref())?;
    Response::builder().from_websocket(client)
}
```

Other changes on `WebSocket` and `MessageEvent`:

- `let WebSocketPair { client, server } = pair` is
  `let (client, server) = pair.into()`.
- `ws.send_with_bytes(bytes)` is `ws.send(&js_sys::Uint8Array::from(bytes))`.
- `ws.close(Some(1000), None::<String>)` is `ws.close_with_code(1000)?`, and
  with a reason `ws.close_with_code_and_reason(Some(1000), "bye")?`.
- `event.text()` is `event.data().as_string()`, and `event.bytes()` is
  `event.data().dyn_ref::<js_sys::ArrayBuffer>()`.
- In an Emscripten build, wrap values the listener captures in
  `AssertUnwindSafe` (see [Emscripten builds](#emscripten-builds)).

`ws.events()` and `WebsocketEvent` have no replacement yet; add a listener for
each event type. `WebSocket::connect` is gone: `fetch` with an
`Upgrade: websocket` header and take `res.web_socket()`.

<!-- TODO(Guy): ws.events() as a Stream is re-implemented in compat/src/util.rs.
Move it to the SDK before the release, or keep this listener example. -->

# Sockets

```rust,ignore
// 0.10
let mut socket = Socket::builder().connect("example.com", 80)?;
socket.write_all(b"GET / HTTP/1.0\r\n\r\n").await?;
```

```rust,no_run
// new
use worker::*;

async fn get() -> Result<()> {
    let socket: Socket = connect("example.com:80")?;
    socket.opened().await?;
    let writer = socket.writable().get_writer()?;
    writer
        .write_with_chunk(js_sys::Uint8Array::from(&b"GET / HTTP/1.0\r\n\r\n"[..]))
        .await?;
    writer.release_lock()?;
    let reader = socket.readable().get_reader()?;
    let chunk = reader.read().await?;
    reader.release_lock()?;
    socket.close().await?;
    Ok(())
}
```

- `Socket` no longer implements Tokio's `AsyncRead` and `AsyncWrite`, so
  crates such as `tokio-postgres` can't use it directly. To get them back,
  write an adapter: read through `ByteStream::from(socket.readable())`,
  mapping its items to `std::io::Result<bytes::Bytes>` for
  `tokio_util::io::StreamReader`, write through
  `wasm_streams::WritableStream::into_async_write`, and join the two halves
  with `tokio::io::join`.
- `Socket::builder().connect(host, port)?` is `connect("host:port")?`.
- **Dropping a socket no longer closes it.** Call `socket.close().await?`.
- `ConnectionBuilder` and `SecureTransport` are replaced by
  `connect_with_options` and `SocketOptions`.

<!-- TODO(Guy): no AsyncRead/AsyncWrite on Socket breaks the tokio-postgres
pattern 0.10 documented. Confirm this is intended for the release, and whether
Emscripten + tokio::net is the recommended path. -->

# Email

```rust,no_run
// new
use worker::*;

async fn send(sender: SendEmail, message: ForwardableEmailMessage) -> Result<()> {
    let email = EmailMessageBuilder::builder("from@example.com", "Hello")
        .to_with_str("to@example.com")
        .text("hello")
        .build();
    sender.send_with_builder(&email).await?;
    message.forward("other@example.com").await?;
    Ok(())
}
```

The `worker::email` module is flattened into the crate root.
`ForwardableEmailMessage::raw_bytes` is gone: read `message.raw()` with
`ByteStream::from`.

# Errors

```rust,ignore
// 0.10
Err(Error::RustError("boom".into()))
```

```rust,no_run
// new
use worker::*;

fn fail() -> Result<()> {
    Err(Error::Rust("boom".into()))
}

fn classify(err: &Error) {
    if let Error::Js(JsException::TypeError(error)) = err {
        let message = error.message();
    }
}
```

[`Error`](crate::Error) has three variants: `Js(JsException)` for anything
JavaScript threw, `Rust(String)` and `Serde`. `KvError`, `D1`, `Internal`,
`JsError` and the other 0.10 variants are gone. `From<&str>` and
`From<String>` still work, so `Err("boom".into())` is unchanged.

Bindings whose JavaScript docs say they throw, such as the `Headers`
methods, return `Result<T, JsException>` instead. `?` converts a
`JsException` into `Error`, but if your own error type implements
`From<worker::Error>`, it also needs `From<JsException>`:

```rust,no_run
use worker::*;

enum AppError {
    Worker(Error),
}

impl From<Error> for AppError {
    fn from(error: Error) -> Self {
        AppError::Worker(error)
    }
}

impl From<JsException> for AppError {
    fn from(error: JsException) -> Self {
        AppError::Worker(error.into())
    }
}
```

`Error` no longer converts from `std::io::Error`, `Utf8Error` or
`js_sys::Error`. Map them with `.map_err(|e| Error::Rust(e.to_string()))`.

<!-- TODO(Guy): the io/UTF-8/js_sys and Infallible conversions are small
additions; if they land before the release, drop the map_err advice here and
in "http and axum". -->

# http and axum

```rust,no_run
// new
use worker::*;

#[event(fetch)]
async fn fetch(req: HttpRequest, _env: js_sys::Object, _ctx: ExecutionContext) -> Result<HttpResponse> {
    let path = req.uri().path().to_owned();
    Ok(http::Response::builder()
        .status(200)
        .body(ByteStream::empty())?)
}
```

- The body type is [`ByteStream`](crate::ByteStream):
  `HttpRequest = http::Request<ByteStream>`. `worker::Body` is now the
  JavaScript `Body` mixin.
- A handler can return `http::Response<B>` for any `http_body::Body`, such as
  axum's body, so the `axum` feature is gone.
- `Error` no longer implements `From<Infallible>`, so
  `router.call(req).await?` doesn't compile. Match instead:
  `match router.call(req).await { Ok(res) => Ok(res), Err(never) => match never {} }`.
- `statusText` is dropped by the conversions.

# Other renames

- `worker::Date` is `js_sys::Date`, with [`DateExt`](crate::DateExt):
  `js_sys::Date::current()`, `as_millis()`, `DateInit`.
- `console_log!` and the other console macros, `Delay`, `Cors`, `#[send]`,
  `send::SendFuture`, `Method` and `ok::Ok` are unchanged.
- `worker::observability` is gone. `ctx.tracing().start_span(name)?` returns
  a `Span` that you `end()` yourself; there is no `in_scope` or
  `enter_span_async`, so spans don't nest.
- `crypto::DigestStream::new(DigestStreamAlgorithm::Sha256)` maps to
  `DigestStream::new("SHA-256")?`, but that fails at runtime with
  "DigestStream is not defined", because workerd only has
  `crypto.DigestStream`. Construct it from there with `js_sys::Reflect`
  until the binding is fixed.
- `crypto().subtle()` and `crypto().random_uuid()` are the Web Crypto API.
- The KV list result is a JavaScript object and doesn't implement
  `Serialize`; read `keys()`, or stringify it with `js_sys::JSON::stringify`.
- `AbortController::abort()` and `AbortSignal::abort()` return `Result`.
- `worker::Date::now()` was a `Date`; `js_sys::Date::now()` is an `f64` of
  milliseconds. Use `js_sys::Date::current()` for the object.

<!-- TODO(Guy): DigestStream needs js_namespace = crypto in the annotations,
and its WritableStream type argument is dropped, so pipe_to(&digest) doesn't
type-check. -->

# Behavior changes

These compile but behave differently:

- `set_alarm` takes an absolute time, not an offset from now (see
  [Durable Objects](#durable-objects)).
- Dropping a `Socket` doesn't close it.

- `ScheduledController` has no `type` getter; 0.10 always returned
  `"scheduled"`.
- Panics: with `--panic-unwind` or `--emscripten`, a panic becomes a thrown
  `PanicError`, the request gets a 500, and the isolate and its state
  survive. With the default `panic=abort`, the isolate is condemned as in
  0.10, and the panicking request gets no response.
- Error messages from JavaScript come through as they are, such as
  `TypeError: ...`, instead of 0.10's `js error: JsValue(...)` wrapping, and
  D1 errors keep their `D1_ERROR` prefix. Code that matches on error text may
  need updating.

These are the same as in 0.10, and often asked about:

- A `fetch` handler error logs the error and responds with status 500. Use
  `#[event(fetch, respond_with_errors)]` to put the error text in the body.
  Because the error becomes a response rather than a thrown exception,
  `ctx.pass_through_on_exception()` doesn't forward the request to the
  origin for an `Err`; only a thrown exception or an unwinding panic does.
- KV's `json` getters parse with `serde_json`, so a stored value that isn't
  valid JSON fails with a serde message such as `expected value at line 1
  column 1`, not a JavaScript `SyntaxError`.
- Dropping a pending `fetch` future doesn't cancel the request. Pass an
  `AbortSignal` with `Fetch::send_with_signal` instead.
- With the default `panic=abort`, a panic condemns the isolate. See
  [Panics](crate::docs::getting_started#panics).

<!-- TODO(Guy): open question on #1200 whether a fetch handler error should
throw instead of answering 500. -->
