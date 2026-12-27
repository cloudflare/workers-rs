//! Workers RPC from Rust. Experimental: the API may change before it is stable.
//!
//! # Calling
//!
//! Describe the remote interface in the app's `.d.ts` and generate it with
//! ts-gen. A service binding typed by that interface (`GREETER: GreeterStub`)
//! makes typed calls directly; a Durable Object stub reaches its class's
//! interface through [`DurableObjectStub::rpc`] when the namespace is declared
//! as `DurableObjectNamespace<TallyStub>`, or through [`Stub::cast`]:
//!
//! ```ignore
//! let total = env.greeter().add(1.0, 2.0).await?;
//! let stub = env.tally().get_by_name("a")?;
//! let count = stub.cast::<TallyStub>().add(1.0).await?;
//! ```
//!
//! Any stub can also be called by name, with arguments that convert to JS:
//!
//! ```ignore
//! let sum = stub.call("add", (1, 2)).await?;
//! let totals: Totals = stub.call("totals", ()).deserialize().await?;
//! ```
//!
//! A call returns the runtime's promise of its result at once. A call made on
//! that promise before it settles is sent with the first, so a chain costs one
//! round trip (promise pipelining). [`PromiseExt::pipeline`] gives a typed
//! method's promise the methods of what it resolves to:
//!
//! ```ignore
//! let n = env.greeter().counter(10.0).pipeline().increment(5.0).await?;
//! let n = stub.call("counter", (10,)).call("increment", (5,)).await?;
//! ```
//!
//! A remote exception rejects the call: a thrown `RangeError` is
//! `Error::Js(JsException::RangeError(_))`, and its `Display` is
//! `RangeError: <message>`.
//!
//! # Serving
//!
//! The methods of an `#[entrypoint]` impl, and the `#[wasm_bindgen]` methods of
//! a `#[durable_object]` struct, are its RPC methods. Arguments and results
//! are what wasm-bindgen converts, plus [`Serde<T>`] for serde types. An object
//! passed by reference is an [`RpcTarget`] made from any `#[wasm_bindgen]`
//! struct.

use std::future::{Future, IntoFuture};
#[cfg(feature = "serde")]
use std::marker::PhantomData;
use std::pin::Pin;

use js_sys::{Array, Promise};
use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;

use crate::{DurableObjectState, DurableObjectStub, Error, ExecutionContext, Fetcher, Result};

#[wasm_bindgen]
extern "C" {
    // `Reflect.apply` rather than `Function.prototype.call`: a stub's property is a
    // callable proxy, on which `.call` would itself be a remote property.
    #[wasm_bindgen(catch, js_namespace = Reflect, js_name = get)]
    fn reflect_get(target: &JsValue, key: &JsValue) -> std::result::Result<JsValue, JsValue>;
    #[wasm_bindgen(catch, js_namespace = Reflect, js_name = apply)]
    fn reflect_apply(
        function: &JsValue,
        this: &JsValue,
        args: &JsValue,
    ) -> std::result::Result<JsValue, JsValue>;
    // A call's result is the runtime's thenable, not a `Promise`.
    #[wasm_bindgen(js_namespace = Promise, js_name = resolve)]
    fn settle(value: &JsValue) -> Promise<JsValue, Error>;
}

#[wasm_bindgen(inline_js = r#"
import { RpcTarget } from "cloudflare:workers";

// The runtime passes by reference only instances constructed as an RpcTarget,
// so each struct's class gets a subclass of RpcTarget forwarding to it.
const inner = new WeakMap();
const classes = new WeakMap();

function classFor(proto) {
  let cls = classes.get(proto);
  if (cls) return cls;
  cls = class extends RpcTarget {};
  for (let p = proto; p && p !== Object.prototype; p = Object.getPrototypeOf(p)) {
    for (const name of Object.getOwnPropertyNames(p)) {
      if (name === "constructor" || name === "free" || name.startsWith("__")) continue;
      if (Object.hasOwn(cls.prototype, name)) continue;
      const d = Object.getOwnPropertyDescriptor(p, name);
      if (typeof d.value === "function") {
        Object.defineProperty(cls.prototype, name, {
          value(...args) { return inner.get(this)[name](...args); },
          writable: true,
          configurable: true,
        });
      } else if (d.get) {
        Object.defineProperty(cls.prototype, name, {
          get() { return inner.get(this)[name]; },
          configurable: true,
        });
      }
    }
  }
  // The runtime disposes a target once no stub of it is left.
  cls.prototype[Symbol.dispose] = function () {
    const value = inner.get(this);
    inner.delete(this);
    value?.free?.();
  };
  classes.set(proto, cls);
  return cls;
}

export function rpcTarget(value) {
  const target = new (classFor(Object.getPrototypeOf(value)))();
  inner.set(target, value);
  return target;
}

export function rpcDispose(target) {
  const dispose = target?.[Symbol.dispose];
  if (typeof dispose === "function") dispose.call(target);
}

// What a call that failed before it was sent stands in for: calling it, each
// of its methods and awaiting each of its properties reject with that
// failure; disposing it is a no-op.
export function rpcFailed(error) {
  const fail = () => Promise.reject(error);
  fail.then = (resolve, reject) => fail().then(resolve, reject);
  const noop = () => {};
  return new Proxy(fail, {
    get: (_, name) => (name === "then" ? undefined : name === Symbol.dispose ? noop : fail),
    apply: fail,
  });
}
"#)]
extern "C" {
    #[wasm_bindgen(js_name = rpcTarget)]
    fn rpc_target(value: JsValue) -> RpcTarget;
    #[wasm_bindgen(js_name = rpcDispose)]
    fn rpc_dispose(target: &JsValue);
    #[wasm_bindgen(js_name = rpcFailed)]
    fn rpc_failed(error: &JsValue) -> JsValue;
}

#[wasm_bindgen(module = "cloudflare:workers")]
extern "C" {
    /// An object the runtime passes by reference: the receiver gets a stub, and
    /// its calls run on this object, in this Worker.
    #[wasm_bindgen(extends = js_sys::Object)]
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub type RpcTarget;
}

impl RpcTarget {
    /// Moves a `#[wasm_bindgen]` struct into a new `RpcTarget` whose methods
    /// and getters are the struct's. The struct is freed when the runtime
    /// disposes the target, once no stub of it is left.
    ///
    /// ```ignore
    /// #[wasm_bindgen]
    /// pub struct Counter { value: Cell<f64> }
    ///
    /// #[wasm_bindgen]
    /// impl Counter {
    ///     pub fn increment(&self, by: f64) -> f64 { ... }
    /// }
    ///
    /// let target = RpcTarget::new(Counter { value: Cell::new(0.0) });
    /// ```
    pub fn new(value: impl Into<JsValue>) -> Self {
        rpc_target(value.into())
    }
}

/// The arguments of a call by name: `()`, a tuple of up to eight values that
/// convert into `JsValue`, or a `Vec<JsValue>`.
pub trait RpcArgs {
    fn into_args(self) -> Array;
}

impl RpcArgs for () {
    fn into_args(self) -> Array {
        Array::new()
    }
}

impl RpcArgs for Vec<JsValue> {
    fn into_args(self) -> Array {
        let args = Array::new();
        for arg in self {
            args.push(&arg);
        }
        args
    }
}

macro_rules! tuple_args {
    ($($name:ident)+) => {
        impl<$($name: Into<JsValue>),+> RpcArgs for ($($name,)+) {
            #[allow(non_snake_case)]
            fn into_args(self) -> Array {
                let ($($name,)+) = self;
                let args = Array::new();
                $(args.push(&$name.into());)+
                args
            }
        }
    };
}

tuple_args!(A);
tuple_args!(A B);
tuple_args!(A B C);
tuple_args!(A B C D);
tuple_args!(A B C D E);
tuple_args!(A B C D E F);
tuple_args!(A B C D E F G);
tuple_args!(A B C D E F G H);

fn call(target: &JsValue, method: &str, args: Array) -> std::result::Result<JsValue, JsValue> {
    let function = reflect_get(target, &JsValue::from_str(method))?;
    if !function.is_function() {
        let found = function.js_typeof().as_string().unwrap_or_default();
        return Err(js_sys::TypeError::new(&format!(
            "RPC property `{method}` is not callable (found {found})"
        ))
        .into());
    }
    reflect_apply(&function, target, &args)
}

/// Something RPC calls can be made on: a service binding, a Durable Object
/// stub, a generated stub interface, a stub received as a `JsValue`, or a
/// call's [`RpcPromise`], which pipelines.
pub trait Stub: AsRef<JsValue> {
    /// Calls `method` with `args`. The call is sent at once; await the result
    /// to learn how it went.
    fn call(&self, method: &str, args: impl RpcArgs) -> RpcPromise {
        RpcPromise::new(call(self.as_ref(), method, args.into_args()))
    }

    /// Calls this stub as a function: a function passed over RPC arrives as a
    /// stub of it. Its own `call` and `apply` are remote methods, so
    /// `js_sys::Function::call*` would look up a method of that name instead.
    fn invoke(&self, args: impl RpcArgs) -> RpcPromise {
        RpcPromise::new(reflect_apply(
            self.as_ref(),
            &JsValue::UNDEFINED,
            &args.into_args(),
        ))
    }

    /// The property `name` of the remote object: a getter's or field's value,
    /// or a stub of a nested object.
    fn get(&self, name: &str) -> RpcPromise {
        RpcPromise::new(reflect_get(self.as_ref(), &JsValue::from_str(name)))
    }

    /// This stub viewed as `T`, such as the generated interface its target
    /// implements. The cast is unchecked: a method the target lacks rejects
    /// when called. On an unsettled [`RpcPromise`], `T`'s calls pipeline.
    fn cast<T: JsCast>(&self) -> &T {
        self.as_ref().unchecked_ref()
    }

    /// Releases the stub now rather than when the request ends, letting the
    /// remote side drop its object. A no-op on what has no `Symbol.dispose`.
    fn dispose(&self) {
        rpc_dispose(self.as_ref())
    }
}

impl<T: JsCast> Stub for T {}

/// A call on a call that failed before it was sent fails with that call's
/// error, as does each call on what [`Stub::cast`] makes of it.
impl Stub for RpcPromise {
    fn call(&self, method: &str, args: impl RpcArgs) -> RpcPromise {
        match &self.0 {
            Ok(value) => value.call(method, args),
            Err(_) => self.clone(),
        }
    }

    fn invoke(&self, args: impl RpcArgs) -> RpcPromise {
        match &self.0 {
            Ok(value) => value.invoke(args),
            Err(_) => self.clone(),
        }
    }

    fn get(&self, name: &str) -> RpcPromise {
        match &self.0 {
            Ok(value) => value.get(name),
            Err(_) => self.clone(),
        }
    }

    fn dispose(&self) {
        if let Ok(value) = &self.0 {
            value.dispose()
        }
    }
}

impl<T: JsCast> Fetcher<T> {
    /// The binding as its entrypoint's interface, when declared as
    /// `Fetcher<GreeterStub>`.
    pub fn rpc(&self) -> &T {
        self.unchecked_ref()
    }
}

impl<T: JsCast> DurableObjectStub<T> {
    /// The stub as its class's interface, when its namespace is declared as
    /// `DurableObjectNamespace<TallyStub>`.
    pub fn rpc(&self) -> &T {
        self.unchecked_ref()
    }
}

/// Typed promise pipelining on the promises generated methods return.
pub trait PromiseExt<T> {
    /// The pending result viewed as `T`, so that `T`'s calls are sent along
    /// with the call that makes it, before it settles. Only an RPC call's
    /// promise pipelines; on any other promise the calls fail.
    fn pipeline(&self) -> &T;
}

impl<T: JsCast, E> PromiseExt<T> for Promise<T, E> {
    fn pipeline(&self) -> &T {
        self.unchecked_ref()
    }
}

/// The pending result of a call by name. Await it for the result as a
/// `JsValue`, or use [`RpcPromise::typed`] or [`RpcPromise::deserialize`];
/// make calls on it ([`Stub`]) to pipeline them on the result.
///
/// A call that fails before it is sent, such as one on a property that is
/// not a method, holds its error: awaiting it, or any call made on it, gives
/// that error.
#[derive(Debug, Clone)]
pub struct RpcPromise(std::result::Result<JsValue, Failed>);

/// A call that failed before it was sent: its error, and the object that
/// calls on what [`Stub::cast`] makes of it are sent to, which rejects each
/// with that error.
#[derive(Debug, Clone)]
struct Failed {
    error: JsValue,
    view: JsValue,
}

impl RpcPromise {
    fn new(result: std::result::Result<JsValue, JsValue>) -> Self {
        Self(result.map_err(|error| Failed {
            view: rpc_failed(&error),
            error,
        }))
    }

    async fn settle(self) -> Result<JsValue> {
        let value = self.0.map_err(|failed| Error::from(failed.error))?;
        settle(&value).await
    }

    /// The result as `T`, unchecked, such as a generated stub interface.
    pub async fn typed<T: JsCast>(self) -> Result<T> {
        Ok(self.settle().await?.unchecked_into())
    }

    /// The result deserialized into `T`.
    #[cfg(feature = "serde")]
    pub async fn deserialize<T: serde::de::DeserializeOwned>(self) -> Result<T> {
        Ok(serde_wasm_bindgen::from_value(self.settle().await?)?)
    }
}

/// Any value or thenable, such as what a function stub's call returns, to
/// await as a call's result.
impl From<JsValue> for RpcPromise {
    fn from(value: JsValue) -> Self {
        Self(Ok(value))
    }
}

impl AsRef<JsValue> for RpcPromise {
    fn as_ref(&self) -> &JsValue {
        match &self.0 {
            Ok(value) => value,
            Err(failed) => &failed.view,
        }
    }
}

impl IntoFuture for RpcPromise {
    type Output = Result<JsValue>;
    type IntoFuture = Pin<Box<dyn Future<Output = Result<JsValue>>>>;

    fn into_future(self) -> Self::IntoFuture {
        Box::pin(self.settle())
    }
}

/// A serde value crossing RPC as the JS value `serde_wasm_bindgen` makes of
/// it (maps as plain objects), as an argument or a result.
///
/// An argument is deserialized when the method calls [`Serde::into_inner`],
/// so a value of the wrong shape is an `Err` there rather than a trap.
#[cfg(feature = "serde")]
pub struct Serde<T> {
    value: JsValue,
    _type: PhantomData<T>,
}

#[cfg(feature = "serde")]
impl<T: serde::Serialize> Serde<T> {
    pub fn new(value: &T) -> Result<Self> {
        let serializer = serde_wasm_bindgen::Serializer::new().serialize_maps_as_objects(true);
        Ok(Self {
            value: value.serialize(&serializer)?,
            _type: PhantomData,
        })
    }
}

#[cfg(feature = "serde")]
impl<T: serde::de::DeserializeOwned> Serde<T> {
    pub fn into_inner(self) -> Result<T> {
        Ok(serde_wasm_bindgen::from_value(self.value)?)
    }
}

#[cfg(feature = "serde")]
impl<T> From<Serde<T>> for JsValue {
    fn from(value: Serde<T>) -> Self {
        value.value
    }
}

#[cfg(feature = "serde")]
impl<T> wasm_bindgen::describe::WasmDescribe for Serde<T> {
    fn describe() {
        <JsValue as wasm_bindgen::describe::WasmDescribe>::describe()
    }
}

#[cfg(feature = "serde")]
impl<T> wasm_bindgen::convert::FromWasmAbi for Serde<T> {
    type Abi = <JsValue as wasm_bindgen::convert::FromWasmAbi>::Abi;

    unsafe fn from_abi(js: Self::Abi) -> Self {
        Self {
            value: unsafe { <JsValue as wasm_bindgen::convert::FromWasmAbi>::from_abi(js) },
            _type: PhantomData,
        }
    }
}

#[cfg(feature = "serde")]
impl<T> wasm_bindgen::convert::IntoWasmAbi for Serde<T> {
    type Abi = <JsValue as wasm_bindgen::convert::IntoWasmAbi>::Abi;

    fn into_abi(self) -> Self::Abi {
        self.value.into_abi()
    }
}

/// `ctx.exports`: the Worker's own entrypoints and Durable Object namespaces,
/// as loopback bindings.
pub trait ExportsExt {
    /// `ctx.exports` viewed as `T`, an interface the app declares, such as
    /// `interface Exports { Greeter: Fetcher<GreeterStub> }`. Unchecked.
    fn exports_as<T: JsCast>(&self) -> T;
}

impl<Props> ExportsExt for ExecutionContext<Props> {
    fn exports_as<T: JsCast>(&self) -> T {
        self.exports().unchecked_into()
    }
}

impl<Props> ExportsExt for DurableObjectState<Props> {
    fn exports_as<T: JsCast>(&self) -> T {
        self.exports().unchecked_into()
    }
}
