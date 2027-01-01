// `src/bindings.rs` is generated; see CONTRIBUTING.md in the repository.
//
// The bindings need js-sys's unstable API (`--cfg js_sys_unstable_apis`).
// Without it the crate is empty on the host, so workspace-wide host checks
// skip it, and an error on wasm32. The cfg comes before the docs so that the
// docs' examples are dropped with the rest of the crate.
#![cfg(any(js_sys_unstable_apis, target_arch = "wasm32"))]

//! Write Cloudflare Workers in Rust.
//!
//! `worker` compiles to WebAssembly and runs on the Workers runtime. The Workers
//! API is exposed as Rust bindings generated from
//! [`@cloudflare/workers-types`](https://www.npmjs.com/package/@cloudflare/workers-types),
//! for a selected set of the APIs it declares. Not every API is covered yet:
//! there is no Workers AI binding, for example, and [`docs::migration`] lists
//! the gaps with workarounds. On top of the bindings the crate adds Rust
//! helpers: the [`event`], [`durable_object`] and
//! [`entrypoint`] macros, [`Router`], [`Response::builder`] shortcuts, serde
//! support and the [`Error`] type.
//!
//! ```no_run
//! use worker::*;
//!
//! #[event(fetch)]
//! async fn fetch(req: Request, _env: wasm_bindgen::JsValue, _ctx: ExecutionContext) -> Result<Response> {
//!     Response::builder().ok(format!("Hello from {}", req.path()))
//! }
//! ```
//!
//! [`docs::getting_started`] walks through creating, running and deploying a
//! project like this one.
//!
//! # How the bindings work
//!
//! The JavaScript names map to Rust by a few rules. Once you know them, you can
//! read the [Workers documentation](https://developers.cloudflare.com/workers/)
//! and find the Rust call.
//!
//! - Names are snake_case: `headers.getAll()` is [`Headers::get_all`] and
//!   `response.webSocket` is [`Response::web_socket`].
//! - An overloaded JavaScript function becomes several methods named after
//!   their arguments: `new Response(body, init)` is
//!   [`Response::new_with_str_and_init`] for a string body and
//!   [`Response::new_with_readable_stream_and_init`] for a stream.
//! - A call that can throw returns [`Result`]. An async method returns a
//!   promise that you `.await` to get a `Result`.
//! - A value that can be `null` or `undefined` is an `Option`.
//! - Init and options objects have builders:
//!   `ResponseInit::builder().status(201).build()`.
//! - String-valued options are enums, such as [`RequestInitCache::NoStore`].
//!
//! To find an API, search these docs for the snake_case name of the JavaScript
//! type or method, then check its overloads in the type's page.
//!
//! ## Bindings in the environment
//!
//! The second argument of a handler is the environment. Take it as a
//! `js_sys::Object` and look up bindings by name with [`EnvExt`]. The binding
//! types, such as [`KvNamespace`], [`D1Database`], [`R2Bucket`] and
//! [`DurableObjectNamespace`], are the generated ones.
//!
//! ```no_run
//! use worker::*;
//!
//! #[event(fetch)]
//! async fn fetch(_req: Request, env: js_sys::Object, _ctx: ExecutionContext) -> Result<Response> {
//!     let kv: KvNamespace = env.get("MY_KV")?;
//!     let greeting = env.var("GREETING")?;
//!     match kv.get("visits").await? {
//!         Some(visits) => Response::builder().ok(format!("{greeting}: {visits}")),
//!         None => Response::builder().ok(greeting),
//!     }
//! }
//! ```
//!
//! [`docs::getting_started`] shows KV, D1, R2 and Durable Objects, and a typed
//! `Env` that avoids the string lookups.
//!
//! # Async
//!
//! Handlers are `async fn`s. Their futures run on the JavaScript event loop
//! through `wasm-bindgen-futures`, so they don't need to be `Send`, and there is
//! no Tokio runtime by default. To keep work running after the response is
//! sent, pass a future to [`ExecutionContext::spawn`]. For frameworks that
//! require `Send` futures, such as axum, use the [`send`](mod@send) module and
//! the [`#[send]`](macro@send) attribute.
//!
//! # Targets
//!
//! `worker-build` builds for `wasm32-unknown-unknown` by default.
//! `worker-build --emscripten` builds for `wasm32-unknown-emscripten`, which
//! adds a C library and POSIX layer, so crates that need `libc`, C code or Tokio
//! (with the `experimental_tokio` feature) work. Emscripten builds are larger.
//! See [`docs::getting_started`] for how to choose.
//!
//! # Panics
//!
//! A panic is logged with `console.error`. What happens next depends on the
//! build:
//!
//! - With the default `panic=abort` on `wasm32-unknown-unknown`, the
//!   WebAssembly instance can't run again, so the isolate is condemned: the
//!   requests in flight on it fail, and the next request starts a new one.
//! - With `worker-build --panic-unwind`, or in an Emscripten build, a panic
//!   fails only the request that panicked.
//!
//! A `fetch` handler that returns `Err` responds with status 500; use
//! `#[event(fetch, respond_with_errors)]` to put the error text in the body.
//! To replace the default panic hook, set one in an `#[event(start)]` function.
//!
//! # Guides
//!
//! - [`docs::getting_started`]: a new project, local development, bindings,
//!   deploying, targets and debugging.
//! - [`docs::migration`]: upgrading from `worker` 0.9 or 0.10.
//! - [`docs::streaming`]: streaming request and response bodies.
//! - [`docs::upcoming`]: features that are not in this release yet.

#[cfg(not(js_sys_unstable_apis))]
compile_error!("worker needs `--cfg js_sys_unstable_apis` in RUSTFLAGS (see README.md)");

#[allow(clippy::all)]
mod bindings;
mod class;
mod durable;
mod entrypoint;
mod error;
mod ext;
mod init;
mod router;

pub mod docs;
pub mod send;
pub mod signal;

pub use bindings::cloudflare::email::EmailMessage;
pub use bindings::cloudflare::sockets::{
    connect, connect_with_address, connect_with_address_and_options, connect_with_options,
};
/// The message a hibernating WebSocket delivers to `websocket_message`.
pub use bindings::DurableObjectMessage as DataKind;
pub use bindings::*;
pub use durable::DurableObject;
pub use entrypoint::WorkerEntrypoint;
pub use error::{Error, Result};
pub use ext::*;
pub use router::{RouteContext, RouteParams, Router};
pub use worker_macros::{durable_object, entrypoint, event, send};

pub use js_sys;
#[cfg(feature = "url")]
pub use url;
pub use wasm_bindgen;
pub use wasm_bindgen_futures;

/// `ok::Ok(value)` is `Result::<_, Error>::Ok(value)`. A module rather than a crate-root
/// function so that `use worker::*` does not shadow the `Ok` pattern.
pub mod ok {
    #[allow(non_snake_case)]
    pub fn Ok<T>(value: T) -> crate::Result<T> {
        crate::Result::Ok(value)
    }
}

#[doc(hidden)]
pub mod __macro {
    use wasm_bindgen::JsValue;

    pub use worker_macros::consume;

    pub use crate::class::{extend_durable_object, extend_worker_entrypoint};
    pub use crate::durable::has_durable_object_attribute;
    pub use crate::entrypoint::has_entrypoint_attribute;
    pub use crate::init::init;
    use crate::Response;

    /// Logs the handler error and builds the 500 response; `respond_with_errors`
    /// passes the error's `Display` text for the body.
    pub fn error_response(err: JsValue, message: Option<String>) -> Response {
        crate::console().error(std::slice::from_ref(&err));
        let body = message.unwrap_or_else(|| "INTERNAL SERVER ERROR".to_owned());
        Response::builder()
            .error(body, 500)
            .expect("a text response with status 500 cannot throw")
    }
}
