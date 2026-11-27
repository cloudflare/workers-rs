use wasm_bindgen::prelude::*;

mod glue {
    use super::*;

    #[wasm_bindgen]
    extern "C" {
        #[wasm_bindgen(extends = js_sys::Object)]
        pub type Headers;

        #[wasm_bindgen(method, catch, js_name = getAll)]
        pub fn get_all(this: &Headers, name: &str) -> Result<js_sys::Array, JsValue>;
    }
}

pub trait HeadersExt {
    /// The runtime throws a `TypeError` for any header name other than `Set-Cookie`.
    fn get_all(&self, name: &str) -> Result<js_sys::Array, JsValue>;
}

impl HeadersExt for web_sys::Headers {
    fn get_all(&self, name: &str) -> Result<js_sys::Array, JsValue> {
        self.unchecked_ref::<glue::Headers>().get_all(name)
    }
}
