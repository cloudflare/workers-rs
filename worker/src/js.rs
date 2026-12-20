//! Ergonomic JavaScript interop helpers that work uniformly under both
//! `panic = "abort"` and `panic = "unwind"` (such as `wasm32-unknown-emscripten`
//! and `worker-build --panic-unwind`).
//!
//! Under `panic = "unwind"`, `wasm-bindgen` requires `UnwindSafe` on futures
//! passed to `future_to_promise` and closures passed to `Closure::new` /
//! `Closure::once_into_js`. In single-threaded Workers, closures and futures
//! routinely capture `Rc<RefCell<...>>`, `Env`, or `worker::Error`, forcing
//! `AssertUnwindSafe` wrappers on every capture. The helpers here assert unwind
//! safety at the JS boundary (matching `#[event]`, `#[durable_object]`,
//! `#[entrypoint]`, and `Context::wait_until`) while still catching panics and
//! rejecting promises / throwing JS errors cleanly.

use std::future::Future;
use std::panic::AssertUnwindSafe;

use js_sys::Promise;
use wasm_bindgen::closure::{Closure, IntoWasmClosure, WasmClosure, WasmClosureFnOnceAbort};
use wasm_bindgen::JsValue;

/// Convert a Rust `Future` into a JavaScript [`Promise`] without requiring
/// `UnwindSafe`, preserving the active [`crate::observability`] trace span.
///
/// Under `panic = "unwind"`, panics in `future` are caught and converted into a
/// rejected `Promise`.
pub fn future_to_promise<F>(future: F) -> Promise
where
    F: Future<Output = std::result::Result<JsValue, JsValue>> + 'static,
{
    let future = crate::observability::in_current_span(future);
    js_sys::futures::future_to_promise(AssertUnwindSafe(future))
}

/// Create an owned [`Closure`] from a `Fn` / `FnMut` without requiring
/// `UnwindSafe`.
///
/// Under `panic = "unwind"`, panics in the closure are still caught and
/// converted into JS exceptions.
pub fn closure<T, F>(f: F) -> Closure<T>
where
    T: ?Sized + WasmClosure,
    F: IntoWasmClosure<T> + 'static,
{
    Closure::own_assert_unwind_safe(f)
}

/// Create a one-shot [`Closure`] from an `FnOnce` without requiring
/// `UnwindSafe`.
///
/// Under `panic = "unwind"`, panics in the closure are still caught and
/// converted into JS exceptions.
pub fn closure_once<T, F, A, R>(f: F) -> Closure<T>
where
    T: ?Sized + WasmClosure,
    F: WasmClosureFnOnceAbort<T, A, R>,
{
    Closure::once_assert_unwind_safe(f)
}

/// Convert a one-shot `FnOnce` directly into a GC-managed JavaScript function
/// (`JsValue`) without requiring `UnwindSafe`.
///
/// Under `panic = "unwind"`, panics in the closure are still caught and
/// converted into JS exceptions.
pub fn closure_once_into_js<T, F, A, R>(f: F) -> JsValue
where
    T: ?Sized + WasmClosure,
    F: WasmClosureFnOnceAbort<T, A, R>,
{
    Closure::<T>::once_assert_unwind_safe(f).into_js_value()
}
