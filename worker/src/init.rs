/// A trap (panic under `panic=abort`, `unreachable`, OOM, a JS exception crossing
/// Wasm frames) leaves the shadow stack and Rust state inconsistent, so the glue
/// reinstantiates the module before the next call into it. Requires
/// `wasm-bindgen --force-enable-abort-handler`.
#[cfg(not(target_os = "emscripten"))]
fn on_abort() {
    wasm_bindgen::handler::schedule_reinit();
}

/// Once per instance: logs panics with `console.error` and reinstantiates after a trap.
///
/// Start functions run in link order, which is not defined between this crate's and an
/// app's, so every `#[event(start)]` calls this first: a hook the app sets there is
/// then never replaced by the default one.
///
/// Does nothing on Emscripten, which owns instantiation, so there is no instance to
/// reinstantiate, and whose default panic hook already prints.
pub fn init() {
    #[cfg(not(target_os = "emscripten"))]
    {
        static INIT: std::sync::Once = std::sync::Once::new();
        INIT.call_once(|| {
            std::panic::set_hook(Box::new(|info| crate::console_error!("{info}")));
            wasm_bindgen::handler::set_on_abort(on_abort);
        });
    }
}

#[cfg(not(target_os = "emscripten"))]
#[wasm_bindgen::prelude::wasm_bindgen(start, private)]
fn __worker_start() {
    init();
}
