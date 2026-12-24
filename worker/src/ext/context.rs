use std::future::Future;
use std::panic::AssertUnwindSafe;

use wasm_bindgen::JsValue;
use wasm_bindgen_futures::future_to_promise;

use crate::ExecutionContext;

impl<Props> ExecutionContext<Props> {
    /// Runs `future` in the background, keeping the invocation alive until it completes.
    /// The `Future` form of `wait_until`.
    pub fn spawn<F>(&self, future: F)
    where
        F: Future<Output = ()> + 'static,
    {
        self.wait_until(&future_to_promise(AssertUnwindSafe(async {
            future.await;
            Ok(JsValue::UNDEFINED)
        })))
    }
}
