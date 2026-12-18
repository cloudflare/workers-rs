import { WorkerEntrypoint } from "cloudflare:workers";
import * as exports from "./index_bg.js";

Error.stackTraceLimit = 100;
const initState = exports.__worker_init_state();

class Entrypoint extends WorkerEntrypoint {}

// A PanicError is made where the panic was caught, after unwinding, so its
// stack doesn't show where the panic happened. Give it the stack of the panic
// hook's error, made before unwinding, whose message ends with the panic's.
// The hook keeps only the last panic, so of two that panic with the same
// message before the first call fails, the first gets the second's stack.
function withPanicStack(e) {
  const panicError = initState.panicError;
  if (e?.name !== 'PanicError' || !panicError?.message.endsWith(`:\n${e.message}`)) return e;
  initState.panicError = null;
  e.stack = String(e) + panicError.stack.slice(String(panicError).length);
  return e;
}

function callWithPanicStack(target, thisArg, argArray) {
  try {
    const result = Reflect.apply(target, thisArg, argArray);
    return result instanceof Promise ? result.catch((e) => { throw withPanicStack(e); }) : result;
  } catch (e) {
    throw withPanicStack(e);
  }
}

$HANDLERS

const instanceProxyHooks = {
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
    const instance = {
      instance: callWithPanicStack(Reflect.construct, null, [ctor, args, newTarget]),
      instanceId: initState.instanceId,
      ctor,
      args,
      newTarget
    };
    return new Proxy(instance, {
      ...instanceProxyHooks,
      get(target, prop, receiver) {
        if (target.instanceId !== initState.instanceId) {
          target.instance = callWithPanicStack(Reflect.construct, null, [target.ctor, target.args, target.newTarget]);
          target.instanceId = initState.instanceId;
        }
        const original = Reflect.get(target.instance, prop, receiver);
        if (typeof original !== 'function') return original;
        return new Proxy(original, { apply: callWithPanicStack });
      }
    });
  }
};

export default new Proxy(Entrypoint, classProxyHooks);
