// `abortIsolate` is looked up as the module loads rather than imported, so a
// host without `cloudflare:workers`, such as a test runner, can still load
// the module. There, or on a workerd without the export, an abort condemns
// nothing and the aborted instance fails every later call, so it warns.
#[cfg(not(target_os = "emscripten"))]
#[wasm_bindgen::prelude::wasm_bindgen(inline_js = "
let abort, warned;
import('cloudflare:workers').then((m) => { abort = m.abortIsolate; }, () => {});
export function abortIsolate(reason) {
  if (abort) return abort(reason);
  if (warned) return;
  warned = true;
  console.warn('abortIsolate() is not available, which needs workerd 1.20260429.1 or later: the aborted WebAssembly instance stays in place, and every later request to it will fail');
}
export function abortIsolateAtPanic(message) {
  const error = new Error(message);
  abortIsolate(error.stack ?? String(error));
}
")]
extern "C" {
    /// Condemns the isolate and terminates its execution: its requests fail,
    /// and the next request starts a new isolate.
    #[wasm_bindgen(js_name = abortIsolate)]
    fn abort_isolate(reason: &str);

    /// `abort_isolate` with the current stack as the reason.
    #[cfg(not(panic = "unwind"))]
    #[wasm_bindgen(js_name = abortIsolateAtPanic)]
    fn abort_isolate_at_panic(message: &str);
}

/// An aborted instance (a panic under `panic=abort`, `unreachable`, OOM, a JS
/// exception crossing Wasm frames) can't be called again, and nothing waiting on
/// it can finish, so the isolate goes with it. Requires
/// `wasm-bindgen --force-enable-abort-handler`.
#[cfg(not(target_os = "emscripten"))]
fn on_abort() {
    abort_isolate("WebAssembly instance aborted");
}

/// Once per instance: logs panics with `console.error` and condemns the isolate
/// when the instance aborts.
///
/// Start functions run in link order, which is not defined between this crate's and an
/// app's, so every `#[event(start)]` calls this first: a hook the app sets there is
/// then never replaced by the default one.
///
/// Does nothing on Emscripten, which owns instantiation and whose default panic hook
/// already prints.
pub fn init() {
    #[cfg(not(target_os = "emscripten"))]
    {
        static INIT: std::sync::Once = std::sync::Once::new();
        INIT.call_once(|| {
            // The default of 10 frames ends before a panic's stack reaches the code
            // that panicked.
            js_sys::Error::set_stack_trace_limit(&100.into());
            std::panic::set_hook(Box::new(|info| {
                crate::console_error!("{info}");
                // With panic=abort the instance aborts when this hook returns. Condemn
                // the isolate here instead, where the stack is still the panic's.
                #[cfg(not(panic = "unwind"))]
                abort_isolate_at_panic(&format!("Rust panic: {info}"));
            }));
            wasm_bindgen::handler::set_on_abort(on_abort);
        });
    }
}

#[cfg(not(target_os = "emscripten"))]
#[wasm_bindgen::prelude::wasm_bindgen(start, private)]
fn __worker_start() {
    init();
}
