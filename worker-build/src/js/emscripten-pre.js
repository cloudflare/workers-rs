// AUTO_INIT leaves `abort` without its `Module.onAbort` call, which is where
// wasm-bindgen runs the abort handler.
var abortWithoutHook = abort;
abort = (what) => {
  Module["onAbort"]?.(what);
  return abortWithoutHook(what);
};
