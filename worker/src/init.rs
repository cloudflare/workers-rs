use std::panic;
use wasm_bindgen::prelude::*;

// `abortIsolate` is looked up as the module loads rather than imported, so a
// host without `cloudflare:workers`, such as a test runner, can still load
// the module. There, or before the lookup settles, an abort condemns nothing.
#[cfg(not(target_os = "emscripten"))]
#[wasm_bindgen(inline_js = "
let abort;
import('cloudflare:workers').then((m) => { abort = m.abortIsolate; }, () => {});
export function abortIsolate(reason) { abort?.(reason); }
")]
extern "C" {
    /// Condemns the isolate and terminates its execution: its requests fail,
    /// and the next request starts a new isolate.
    #[wasm_bindgen(js_name = abortIsolate)]
    fn abort_isolate(reason: &str);
}

// An aborted instance can't be called again, and nothing waiting on it can
// finish, so the isolate goes with it.
#[cfg(not(target_os = "emscripten"))]
fn on_abort() {
    abort_isolate("WebAssembly instance aborted");
}

#[wasm_bindgen(start, private)]
fn init() {
    // The default of 10 frames ends before a panic's stack reaches the code
    // that panicked.
    if let Ok(error) = js_sys::Reflect::get(&js_sys::global(), &"Error".into()) {
        let _ = js_sys::Reflect::set(&error, &"stackTraceLimit".into(), &100.into());
    }

    let default_hook = panic::take_hook();
    panic::set_hook(Box::new(move |info| {
        default_hook(info);
        let panic_err = js_sys::Error::new(&format!("Rust panic: {info}"));
        web_sys::console::error_2(&"Critical".into(), &panic_err);
        // With panic=abort the instance aborts when this hook returns. Condemn
        // the isolate here instead, where the stack is still the panic's.
        #[cfg(all(not(panic = "unwind"), not(target_os = "emscripten")))]
        {
            let reason = js_sys::Reflect::get(&panic_err, &"stack".into())
                .ok()
                .and_then(|stack| stack.as_string())
                .unwrap_or_else(|| String::from(panic_err.to_string()));
            abort_isolate(&reason);
        }
    }));

    #[cfg(not(target_os = "emscripten"))]
    wasm_bindgen::handler::set_on_abort(on_abort);
}
