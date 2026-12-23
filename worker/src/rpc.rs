//! Workers JSRPC, `ctx.exports`, `cloudflare:workers`, Dynamic Workers (`WorkerLoader`),
//! and Durable Object Facets helpers.

use std::ops::Deref;

use js_sys::{Function, Object, Promise, Reflect};
use wasm_bindgen::prelude::*;

use crate::class::{callProxy1, disposeStub, dupStub, wrapRpcTarget};
use crate::{Error, Fetcher, Result};

/// RAII handle for a remote Workers RPC stub (`RpcStub<T>`).
///
/// Dropping the handle automatically calls `stub[Symbol.dispose]()` in JS.
/// Use [`RpcStub::dup`] to create an independent duplicate handle that outlives
/// the original.
#[derive(Debug)]
pub struct RpcStub<T: JsCast> {
    inner: T,
}

impl<T: JsCast> RpcStub<T> {
    /// Wraps a JS RPC stub value so it will be disposed on drop.
    pub fn new(inner: T) -> Self {
        Self { inner }
    }

    /// Duplicates the underlying RPC stub (`stub.dup()`), returning a new
    /// independently owned handle.
    pub fn dup(&self) -> Self {
        Self {
            inner: dupStub(self.inner.as_ref()).unchecked_into(),
        }
    }

    /// Explicitly disposes this stub (same as dropping it).
    pub fn dispose(self) {
        drop(self);
    }

    /// Consumes the wrapper without disposing the underlying JS stub.
    pub fn into_inner(self) -> T {
        let inner = self.inner.as_ref().clone().unchecked_into();
        std::mem::forget(self);
        inner
    }
}

impl<T: JsCast> Deref for RpcStub<T> {
    type Target = T;

    fn deref(&self) -> &Self::Target {
        &self.inner
    }
}

impl<T: JsCast> Drop for RpcStub<T> {
    fn drop(&mut self) {
        disposeStub(self.inner.as_ref());
    }
}

/// Extension trait for pipelining RPC calls through an unawaited `RpcPromise`.
pub trait RpcPromiseExt {
    /// Views an unawaited RPC `Promise` as its target stub interface so chained
    /// RPC methods can be invoked in a single round-trip without awaiting first.
    fn pipeline<T: JsCast>(&self) -> &T;
}

impl<R, E> RpcPromiseExt for Promise<R, E> {
    fn pipeline<T: JsCast>(&self) -> &T {
        self.unchecked_ref::<T>()
    }
}

/// Wraps a `#[rpc_target]` wasm-bindgen struct in a real JS `class extends RpcTarget`
/// instance so workerd recognizes its internal `RpcTarget` brand and disposes it via
/// `[Symbol.dispose]()` calling `free()`.
pub fn into_rpc_target<T: Into<JsValue>>(target: T) -> JsValue {
    wrapRpcTarget(target.into())
}

/// Calls a JS function or workerd RPC Proxy callable (`fn(arg)`) directly without
/// accessing `.call` on the Proxy (which workerd RPC would dispatch as a remote method
/// named `"call"`).
pub fn call_rpc_fn(func: &JsValue, arg: &JsValue) -> JsValue {
    callProxy1(func, arg)
}

/// Calls a loopback export binding from `ctx.exports` (or `cloudflare:workers` `exports`)
/// with dynamic `{ props }`, returning the configured loopback binding cast to `T`.
pub fn call_loopback_with_props<T: JsCast>(export: &JsValue, props: &JsValue) -> Result<T> {
    let opts = Object::new();
    Reflect::set(&opts, "props", props)?;
    let bound = callProxy1(export, &opts.into());
    Ok(bound.unchecked_into())
}

/// Looks up a named binding on a `ctx.exports` (or `cloudflare:workers` `exports`) object.
pub fn get_export<T: JsCast>(exports: &JsValue, name: &str) -> Result<T> {
    let obj: &Object = exports
        .dyn_ref()
        .ok_or_else(|| Error::Rust("exports is not an object".to_owned()))?;
    let val = Reflect::get::<JsValue, _>(obj, name)?
        .ok_or_else(|| Error::Rust(format!("export `{name}` not found on exports")))?;
    if val.is_undefined() || val.is_null() {
        return Err(Error::Rust(format!("export `{name}` not found on exports")));
    }
    Ok(val.unchecked_into())
}

#[wasm_bindgen(inline_js = "
import { env, exports } from 'cloudflare:workers';
export function getCloudflareExports() { return exports; }
export function getCloudflareEnv() { return env; }
")]
extern "C" {
    #[wasm_bindgen(js_name = "getCloudflareExports")]
    pub fn cloudflare_exports() -> JsValue;

    #[wasm_bindgen(js_name = "getCloudflareEnv")]
    pub fn cloudflare_env() -> JsValue;
}

#[wasm_bindgen(module = "cloudflare:workers")]
extern "C" {
    /// Temporarily overrides `cloudflare:workers` `exports` for the duration of `callback`.
    #[wasm_bindgen(js_name = "withExports", catch)]
    pub fn with_exports(
        new_exports: &JsValue,
        callback: &Function<fn() -> JsValue>,
    ) -> Result<JsValue, JsValue>;

    /// Temporarily overrides `cloudflare:workers` `env` for the duration of `callback`.
    #[wasm_bindgen(js_name = "withEnv", catch)]
    pub fn with_env(
        new_env: &JsValue,
        callback: &Function<fn() -> JsValue>,
    ) -> Result<JsValue, JsValue>;

    /// Temporarily overrides both `env` and `exports` for the duration of `callback`.
    #[wasm_bindgen(js_name = "withEnvAndExports", catch)]
    pub fn with_env_and_exports(
        new_env: &JsValue,
        new_exports: &JsValue,
        callback: &Function<fn() -> JsValue>,
    ) -> Result<JsValue, JsValue>;
}

#[wasm_bindgen]
extern "C" {
    /// Dynamic Worker loader binding (`WorkerLoader`).
    #[wasm_bindgen(extends = Object)]
    #[derive(Clone, Debug)]
    pub type WorkerLoader;

    #[wasm_bindgen(method, catch)]
    pub fn get(
        this: &WorkerLoader,
        name: Option<&str>,
        get_code: &Function<fn() -> Object>,
    ) -> Result<WorkerStub, JsValue>;

    /// Handle to a dynamically loaded Worker returned by [`WorkerLoader::get`].
    #[wasm_bindgen(extends = Object)]
    #[derive(Clone, Debug)]
    pub type WorkerStub;

    #[wasm_bindgen(method, js_name = "getEntrypoint", catch)]
    pub fn get_entrypoint(this: &WorkerStub) -> Result<Fetcher, JsValue>;

    #[wasm_bindgen(method, js_name = "getEntrypoint", catch)]
    pub fn get_entrypoint_with_name(
        this: &WorkerStub,
        name: Option<&str>,
        options: &JsValue,
    ) -> Result<Fetcher, JsValue>;
}
