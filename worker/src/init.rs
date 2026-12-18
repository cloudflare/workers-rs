use std::panic;
use wasm_bindgen::prelude::*;

#[wasm_bindgen(inline_js = "
export const state = globalThis.__worker_init_state = { criticalError: false, instanceId: 0, panicError: null };
")]
extern "C" {
    type InitState;

    #[wasm_bindgen(thread_local_v2, js_name = state)]
    static INIT_STATE: InitState;

    /// The last panic's error, made where the panic happened, which the shim
    /// fails the call with or takes the stack of.
    #[wasm_bindgen(method, setter, js_name = panicError)]
    fn set_panic_error(this: &InitState, val: Option<&js_sys::Error>);

    #[cfg(not(panic = "unwind"))]
    #[wasm_bindgen(method, setter, js_name = criticalError)]
    fn set_critical_error(this: &InitState, val: bool);

    #[wasm_bindgen(method, getter, js_name = instanceId)]
    fn instance_id(this: &InitState) -> u32;

    #[wasm_bindgen(method, setter, js_name = instanceId)]
    fn set_instance_id(this: &InitState, val: u32);
}

// On abort -> reinit. Emscripten owns instantiation, so there is no
// instance to reset there.
#[cfg(not(target_os = "emscripten"))]
fn on_abort() {
    wasm_bindgen::handler::schedule_reinit();
}

#[wasm_bindgen(start, private)]
fn init() {
    let default_hook = panic::take_hook();
    panic::set_hook(Box::new(move |info| {
        default_hook(info);
        let message = info.to_string();
        let panic_err = js_sys::Error::new(&format!("Rust panic: {message}"));
        INIT_STATE.with(|s| s.set_panic_error(Some(&panic_err)));
        web_sys::console::error_2(&"Critical".into(), &panic_err.into());
        #[cfg(not(panic = "unwind"))]
        {
            INIT_STATE.with(|s| s.set_critical_error(true));
        }
    }));

    INIT_STATE.with(|s| {
        let id = s.instance_id();
        s.set_instance_id(id + 1);
        // A panic of the previous instance whose trap the shim never saw,
        // as from a timer callback, isn't this instance's.
        s.set_panic_error(None);
    });

    #[cfg(not(target_os = "emscripten"))]
    wasm_bindgen::handler::set_on_abort(on_abort);
}

#[wasm_bindgen(js_name = "__worker_init_state")]
pub fn worker_init_state() -> JsValue {
    INIT_STATE.with(|s| s.into())
}
