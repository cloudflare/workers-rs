//! Rust ergonomics for Workers JSRPC and `ctx.exports` over the `ts-gen`-generated bindings.

use std::ops::Deref;

use js_sys::{Object, Promise, Reflect};
use wasm_bindgen::prelude::*;

use crate::class::{callProxy1, disposeStub, dupStub, wrapRpcTarget};
use crate::{Error, Result};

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
