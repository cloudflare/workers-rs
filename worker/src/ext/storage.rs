use js_sys::Function;
use wasm_bindgen::closure::ScopedClosure;
use wasm_bindgen::{JsCast, JsValue};

use crate::{DurableObjectStorage, Error, Result};

impl DurableObjectStorage {
    /// `storage.transactionSync(closure)` for a closure that can fail and borrow from its
    /// scope: an `Err` rolls the transaction back and is returned to the caller.
    ///
    /// A nested call is a savepoint: when it rolls back, the writes the outer
    /// transaction made before it are kept.
    pub fn try_transaction_sync<T>(&self, closure: impl FnOnce() -> Result<T>) -> Result<T> {
        let mut closure = Some(closure);
        let mut output = None;
        // The runtime rolls back when the callback throws, so an `Err` is thrown
        // and the error itself is kept for the caller.
        let mut body = || -> core::result::Result<JsValue, JsValue> {
            let closure = closure
                .take()
                .expect("transactionSync ran its closure twice");
            match closure() {
                Ok(value) => {
                    output = Some(Ok(value));
                    Ok(JsValue::UNDEFINED)
                }
                Err(err) => {
                    let thrown = JsValue::from_str(&err.to_string());
                    output = Some(Err(err));
                    Err(thrown)
                }
            }
        };
        let ran = {
            let body = ScopedClosure::borrow_mut_assert_unwind_safe(&mut body);
            // Cast: a closure that throws has no typed upcast to the callback's `fn() -> T`.
            let body: &Function<fn() -> JsValue> = body.as_js_value().unchecked_ref();
            self.transaction_sync(body)
        };
        match (ran, output) {
            (_, Some(Err(err))) => Err(err),
            (Ok(_), Some(Ok(value))) => Ok(value),
            (Ok(_), None) => Err(Error::Rust(
                "transactionSync did not run its closure".into(),
            )),
            // A panic caught at the closure boundary leaves no output.
            (Err(err), _) => Err(err),
        }
    }
}
