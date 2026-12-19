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
