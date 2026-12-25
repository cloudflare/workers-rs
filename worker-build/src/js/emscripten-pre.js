// AUTO_INIT leaves `abort` without its `Module.onAbort` call, which is where
// wasm-bindgen runs the abort handler.
var abortWithoutHook = abort;
abort = (what) => {
  // The handler ends the isolate before Emscripten would report this.
  if (what) err(what);
  // A stack overflow leaves the stack pointer out of bounds, and the handler
  // needs stack to run. A trap has already unwound the frames this discards.
  if (what instanceof WebAssembly.RuntimeError) {
    wasmExports["_emscripten_stack_restore"](wasmExports["emscripten_stack_get_base"]());
  }
  Module["onAbort"]?.(what);
  return abortWithoutHook(what);
};
