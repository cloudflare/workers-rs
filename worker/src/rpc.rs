use std::fmt;
use std::future::{Future, IntoFuture};
use std::pin::Pin;
use std::task::{Context, Poll};

use js_sys::futures::JsFuture;
use js_sys::{Array, Function, Promise, Reflect};
use serde::{de::DeserializeOwned, Serialize};
use wasm_bindgen::{JsCast, JsValue};

use crate::{Error, Fetcher, Result};

/// Serialize a Rust value to a plain JavaScript value for Workers RPC.
///
/// Maps are serialized as plain JS objects (`{}`) rather than ES `Map` instances,
/// matching the structured object shapes JavaScript Workers and `serde_json` expect.
pub fn to_js<T: Serialize>(value: &T) -> Result<JsValue> {
    let serializer = serde_wasm_bindgen::Serializer::new().serialize_maps_as_objects(true);
    Ok(value.serialize(&serializer)?)
}

/// Deserialize a JavaScript value returned by Workers RPC into a Rust type.
pub fn from_js<T: DeserializeOwned>(value: JsValue) -> Result<T> {
    Ok(serde_wasm_bindgen::from_value(value)?)
}

fn invoke_rpc_method(target: &JsValue, method: &str, args: &Array) -> Result<RpcPromise> {
    let prop = Reflect::get(target, &JsValue::from_str(method))?;
    let func: Function = prop.dyn_into().map_err(|val| {
        Error::RustError(format!(
            "RPC property `{method}` is not callable (got `{}`)",
            js_sys::JsString::from(val)
                .as_string()
                .unwrap_or_else(|| "<unknown>".to_string())
        ))
    })?;
    // Use `Reflect.apply` rather than `Function::call*` / `Function::apply` so
    // Proxy-based Workers `RpcStub` / `JsRpcProperty` callables invoke their
    // `[[Call]]` handler directly instead of looking up a remote `.call` property.
    let raw = Reflect::apply(&func, target, args)?;
    Ok(RpcPromise(raw))
}

fn slice_to_array(args: &[JsValue]) -> Array {
    let arr = Array::new_with_length(args.len() as u32);
    for (i, arg) in args.iter().enumerate() {
        arr.set(i as u32, arg.clone());
    }
    arr
}

/// A handle to a Cloudflare Workers RPC stub (service binding, Dynamic Worker
/// entrypoint, `exports.*`, or returned `RpcTarget` / `RpcStub`).
///
/// Methods are invoked with `Reflect.apply` so Proxy-based RPC method handles
/// work without triggering `.call` property lookups, and calls return an
/// [`RpcPromise`] that can be awaited directly or pipelined.
#[derive(Debug, Clone)]
pub struct RpcStub(JsValue);

impl RpcStub {
    /// Wrap any JavaScript Workers RPC stub or object.
    pub fn new(inner: impl Into<JsValue>) -> Self {
        Self(inner.into())
    }

    /// Return the underlying [`JsValue`].
    pub fn into_inner(self) -> JsValue {
        self.0
    }

    /// Invoke an RPC method with a slice of [`JsValue`] arguments.
    pub fn call(&self, method: &str, args: &[JsValue]) -> Result<RpcPromise> {
        invoke_rpc_method(&self.0, method, &slice_to_array(args))
    }

    /// Invoke an RPC method with zero arguments.
    pub fn call0(&self, method: &str) -> Result<RpcPromise> {
        invoke_rpc_method(&self.0, method, &Array::new())
    }

    /// Invoke an RPC method with one [`JsValue`] argument.
    pub fn call1(&self, method: &str, arg: &JsValue) -> Result<RpcPromise> {
        let arr = Array::of1(arg);
        invoke_rpc_method(&self.0, method, &arr)
    }

    /// Invoke an RPC method with a pre-built JavaScript [`Array`] of arguments.
    pub fn call_args(&self, method: &str, args: &Array) -> Result<RpcPromise> {
        invoke_rpc_method(&self.0, method, args)
    }

    /// Access an RPC property on this stub. The returned [`RpcPromise`] can be
    /// awaited directly to fetch the property's value, or pipelined with
    /// [`RpcPromise::call`] / [`RpcPromise::property`].
    pub fn property(&self, name: &str) -> Result<RpcPromise> {
        let raw = Reflect::get(&self.0, &JsValue::from_str(name))?;
        Ok(RpcPromise(raw))
    }
}

impl From<Fetcher> for RpcStub {
    fn from(fetcher: Fetcher) -> Self {
        Self(JsValue::from(fetcher))
    }
}

impl From<JsValue> for RpcStub {
    fn from(inner: JsValue) -> Self {
        Self(inner)
    }
}

impl From<RpcStub> for JsValue {
    fn from(stub: RpcStub) -> Self {
        stub.0
    }
}

impl AsRef<JsValue> for RpcStub {
    fn as_ref(&self) -> &JsValue {
        &self.0
    }
}

/// A promise or custom thenable returned by a Cloudflare Workers RPC call or
/// property access (`RpcPromise`, `RpcProperty`, or standard JS `Promise`).
///
/// Workers' `RpcPromise` is a custom thenable (to support promise pipelining)
/// rather than a native `Promise`, so `dyn_into::<js_sys::Promise>()` fails on
/// it. `RpcPromise` assimilates the underlying thenable via `Promise.resolve()`
/// when awaited and also exposes pipelined `.call(...)` and `.property(...)`
/// before awaiting.
#[derive(Debug, Clone)]
pub struct RpcPromise(JsValue);

impl RpcPromise {
    /// Wrap a raw [`JsValue`] returned from an RPC call or property access.
    pub fn new(inner: impl Into<JsValue>) -> Self {
        Self(inner.into())
    }

    /// Return the underlying [`JsValue`].
    pub fn into_inner(self) -> JsValue {
        self.0
    }

    /// Convert this thenable into a standard JavaScript [`Promise`] via
    /// `Promise.resolve()`.
    pub fn into_promise(&self) -> Promise {
        Promise::resolve(&self.0)
    }

    /// Pipeline an RPC method call on the unresolved result of this promise.
    pub fn call(&self, method: &str, args: &[JsValue]) -> Result<RpcPromise> {
        invoke_rpc_method(&self.0, method, &slice_to_array(args))
    }

    /// Pipeline a zero-argument RPC method call on the unresolved result.
    pub fn call0(&self, method: &str) -> Result<RpcPromise> {
        invoke_rpc_method(&self.0, method, &Array::new())
    }

    /// Pipeline a one-argument RPC method call on the unresolved result.
    pub fn call1(&self, method: &str, arg: &JsValue) -> Result<RpcPromise> {
        let arr = Array::of1(arg);
        invoke_rpc_method(&self.0, method, &arr)
    }

    /// Pipeline an RPC method call with a pre-built JavaScript [`Array`] of arguments.
    pub fn call_args(&self, method: &str, args: &Array) -> Result<RpcPromise> {
        invoke_rpc_method(&self.0, method, args)
    }

    /// Pipeline a property access on the unresolved result of this promise.
    pub fn property(&self, name: &str) -> Result<RpcPromise> {
        let raw = Reflect::get(&self.0, &JsValue::from_str(name))?;
        Ok(RpcPromise(raw))
    }

    /// Await this RPC promise and deserialize the resolved value with `serde`.
    pub async fn json<T: DeserializeOwned>(self) -> Result<T> {
        let val = self.await?;
        from_js(val)
    }
}

impl From<JsValue> for RpcPromise {
    fn from(inner: JsValue) -> Self {
        Self(inner)
    }
}

impl From<Promise> for RpcPromise {
    fn from(promise: Promise) -> Self {
        Self(promise.into())
    }
}

impl From<RpcPromise> for JsValue {
    fn from(promise: RpcPromise) -> Self {
        promise.0
    }
}

impl AsRef<JsValue> for RpcPromise {
    fn as_ref(&self) -> &JsValue {
        &self.0
    }
}

impl IntoFuture for RpcPromise {
    type Output = Result<JsValue>;
    type IntoFuture = RpcFuture;

    fn into_future(self) -> Self::IntoFuture {
        RpcFuture(JsFuture::from(Promise::resolve(&self.0)))
    }
}

/// Future returned when awaiting an [`RpcPromise`].
pub struct RpcFuture(JsFuture);

impl fmt::Debug for RpcFuture {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RpcFuture").finish_non_exhaustive()
    }
}

impl Future for RpcFuture {
    type Output = Result<JsValue>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        Pin::new(&mut self.0)
            .poll(cx)
            .map(|res| res.map_err(Error::from))
    }
}
