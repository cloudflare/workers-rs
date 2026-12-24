//! The runtime offers RPC only on an exported class that derives from the platform's
//! `DurableObject` or `WorkerEntrypoint`, which it checks when the module has loaded.
//! wasm-bindgen exports a struct as a class with no parent, so the macros give that
//! class its platform parent from a start function. The parent's constructor does not
//! run: the struct's own takes `(state, env)`.

use js_sys::Object;
use wasm_bindgen::prelude::*;
use wasm_bindgen::ExportedClass;

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(extends = Object)]
    type Class;

    #[wasm_bindgen(method, getter)]
    fn prototype(this: &Class) -> Object;
}

#[wasm_bindgen(module = "cloudflare:workers")]
extern "C" {
    #[wasm_bindgen(thread_local_v2, js_name = DurableObject)]
    static DURABLE_OBJECT: Class;

    #[wasm_bindgen(thread_local_v2, js_name = WorkerEntrypoint)]
    static WORKER_ENTRYPOINT: Class;

    #[wasm_bindgen(thread_local_v2, js_name = WorkflowEntrypoint)]
    static WORKFLOW_ENTRYPOINT: Class;

    #[wasm_bindgen(thread_local_v2, js_name = RpcTarget)]
    static RPC_TARGET: Class;
}

#[wasm_bindgen(inline_js = "
import { RpcTarget } from 'cloudflare:workers';
const wrapperCache = new WeakMap();
export function wrapRpcTarget(target) {
  const proto = Object.getPrototypeOf(target);
  let Wrapper = wrapperCache.get(proto);
  if (!Wrapper) {
    Wrapper = class extends RpcTarget {
      constructor(inner) {
        super();
        Object.defineProperty(this, '__wasm_inner', { value: inner, enumerable: false });
      }
      [Symbol.dispose]() {
        if (typeof this.__wasm_inner.free === 'function') this.__wasm_inner.free();
      }
    };
    for (const key of Object.getOwnPropertyNames(proto)) {
      if (key === 'constructor' || key === 'free' || key === '__destroy_into_raw') continue;
      const desc = Object.getOwnPropertyDescriptor(proto, key);
      if (typeof desc.value === 'function') {
        Wrapper.prototype[key] = function (...args) {
          return this.__wasm_inner[key](...args);
        };
      } else if (desc.get || desc.set) {
        Object.defineProperty(Wrapper.prototype, key, {
          enumerable: desc.enumerable,
          configurable: true,
          get: desc.get ? function () { return this.__wasm_inner[key]; } : undefined,
          set: desc.set ? function (v) { this.__wasm_inner[key] = v; } : undefined,
        });
      }
    }
    wrapperCache.set(proto, Wrapper);
  }
  return new Wrapper(target);
}
export function disposeStub(stub) {
  const fn = stub?.[Symbol.dispose];
  if (typeof fn === 'function') fn.call(stub);
}
export function dupStub(stub) {
  return stub.dup();
}
export function callProxy1(fn, arg) {
  return fn(arg);
}
")]
extern "C" {
    pub(crate) fn wrapRpcTarget(target: JsValue) -> JsValue;
    pub(crate) fn disposeStub(stub: &JsValue);
    pub(crate) fn dupStub(stub: &JsValue) -> JsValue;
    pub(crate) fn callProxy1(fn_: &JsValue, arg: &JsValue) -> JsValue;
}

fn extend<T: ExportedClass>(base: &Class) {
    let class: Class = T::js_class().unchecked_into();
    Object::set_prototype_of(&class.prototype(), &base.prototype());
    Object::set_prototype_of(&class, base);
}

pub fn extend_durable_object<T: ExportedClass>() {
    DURABLE_OBJECT.with(extend::<T>);
}

pub fn extend_worker_entrypoint<T: ExportedClass>() {
    WORKER_ENTRYPOINT.with(extend::<T>);
}

pub fn extend_workflow_entrypoint<T: ExportedClass>() {
    WORKFLOW_ENTRYPOINT.with(extend::<T>);
}

pub fn extend_rpc_target<T: ExportedClass>() {
    RPC_TARGET.with(extend::<T>);
}
