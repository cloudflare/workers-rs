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

// The calls still waiting on the Wasm instance, by the instance they wait on.
const pending = new Map();

// A trap ends the instance, so no call waiting on it can finish: fail them
// all, rather than leave them to be canceled as hung. A panic's trap fails
// them with the panic's error, which says where the panic happened. That
// includes calls the panic only interrupted, as which call's future panicked
// isn't known here. Returns the error to fail a call with.
function handleMaybeCritical(e) {
  if (!(e instanceof WebAssembly.RuntimeError)) return e;
  console.error('Critical', e);
  initState.criticalError = true;
  const error = initState.panicError ?? e;
  if (error !== e) error.cause = e;
  initState.panicError = null;
  for (const reject of pending.keys()) reject(error);
  pending.clear();
  return error;
}

// `promise`, or a failure if the instance traps first.
function untilAborted(promise) {
  // Calls left on an instance that was since replaced never settle, so the
  // runtime cancels them as hung: forget them.
  for (const [reject, id] of pending) {
    if (id !== initState.instanceId) pending.delete(reject);
  }
  return new Promise((resolve, reject) => {
    pending.set(reject, initState.instanceId);
    promise
      .then(resolve, (e) => reject(handleMaybeCritical(e)))
      .finally(() => pending.delete(reject));
  });
}

class Entrypoint extends WorkerEntrypoint {}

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
    try {
      checkReinitialize();
      const instance = {
        instance: Reflect.construct(ctor, args, newTarget),
        instanceId: initState.instanceId,
        ctor,
        args,
        newTarget
      };
      return new Proxy(instance, {
        ...instanceProxyHooks,
        get(target, prop, receiver) {
          if (target.instanceId !== initState.instanceId) {
            try {
              target.instance = Reflect.construct(target.ctor, target.args, target.newTarget);
            } catch (e) {
              throw handleMaybeCritical(e);
            }
            target.instanceId = initState.instanceId;
          }
          const original = Reflect.get(target.instance, prop, receiver);
          if (typeof original !== 'function') return original;
          return new Proxy(original, {
            apply(target, thisArg, argArray) {
              checkReinitialize();
              try {
                const result = target.apply(thisArg, argArray);
                return result instanceof Promise ? untilAborted(result) : result;
              } catch (e) {
                throw handleMaybeCritical(e);
              }
            }
          });
        }
      });
    } catch (e) {
      const error = handleMaybeCritical(e);
      initState.criticalError = true;
      throw error;
    }
  }
};

export default new Proxy(Entrypoint, classProxyHooks);
