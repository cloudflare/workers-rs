import { WorkerEntrypoint } from "cloudflare:workers";
import * as exports from "./index_bg.js";

Error.stackTraceLimit = 100;
const initState = exports.__worker_init_state();

function checkReinitialize() {
  if (initState.criticalError) {
    console.log("Reinitializing Wasm application");
    exports.__wbg_reset_state();
    initState.criticalError = false;
    initState.instanceId++;
  }
}

addEventListener('error', (e) => {
  handleMaybeCritical(e.error);
});

function handleMaybeCritical(e) {
  if (e instanceof WebAssembly.RuntimeError) {
    console.error('Critical', e);
    initState.criticalError = true;
  }
}

function onReject(e) {
  handleMaybeCritical(e);
  throw e;
}

function handleResult(result) {
  if (result && typeof result.then === 'function') {
    return result.then(undefined, onReject);
  }
  return result;
}

class Entrypoint extends WorkerEntrypoint {}

$HANDLERS

const wrappedMethods = new WeakMap();

function wrapMethod(fn) {
  let wrapped = wrappedMethods.get(fn);
  if (wrapped === undefined) {
    wrapped = function(...args) {
      checkReinitialize();
      try {
        return handleResult(fn.apply(this, args));
      } catch (e) {
        handleMaybeCritical(e);
        throw e;
      }
    };
    wrappedMethods.set(fn, wrapped);
  }
  return wrapped;
}

const instanceProxyHooks = {
  get(target, prop, receiver) {
    if (target.instanceId !== initState.instanceId) {
      target.instance = Reflect.construct(target.ctor, target.args, target.newTarget);
      target.instanceId = initState.instanceId;
    }
    const original = Reflect.get(target.instance, prop, receiver);
    if (typeof original !== 'function' || prop === 'constructor') return original;
    return wrapMethod(original);
  },
  set: (target, prop, value, receiver) => Reflect.set(target.instance, prop, value, receiver),
  has: (target, prop) => Reflect.has(target.instance, prop),
  deleteProperty: (target, prop) => Reflect.deleteProperty(target.instance, prop),
  apply: (target, thisArg, args) => Reflect.apply(target.instance, thisArg, args),
  construct: (target, args, newTarget) => Reflect.construct(target.instance, args, newTarget),
  getPrototypeOf: (target) => Reflect.getPrototypeOf(target.instance),
  setPrototypeOf: (target, proto) => Reflect.setPrototypeOf(target.instance, proto),
  isExtensible: (target) => Reflect.isExtensible(target.instance),
  preventExtensions: (target) => Reflect.preventExtensions(target.instance),
  getOwnPropertyDescriptor: (target, prop) => Reflect.getOwnPropertyDescriptor(target.instance, prop),
  defineProperty: (target, prop, descriptor) => Reflect.defineProperty(target.instance, prop, descriptor),
  ownKeys: (target) => Reflect.ownKeys(target.instance),
};

const classProxyHooks = {
  construct(ctor, args, newTarget) {
    try {
      checkReinitialize();
      const instance = {
        instance: Reflect.construct(ctor, args, newTarget),
        instanceId: initState.instanceId,
        ctor,
        args,
        newTarget
      };
      return new Proxy(instance, instanceProxyHooks);
    } catch (e) {
      initState.criticalError = true;
      throw e;
    }
  }
};

export default Entrypoint;
