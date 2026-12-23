use std::future::Future;
use std::panic::AssertUnwindSafe;

use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::future_to_promise;

use crate::rpc::get_export;
use crate::{DurableObjectState, ExecutionContext, Result};

impl ExecutionContext {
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

    /// Reads a loopback binding from `ctx.exports` by export name.
    pub fn export<T: JsCast>(&self, name: &str) -> Result<T> {
        let exports = self.exports();
        get_export(&exports, name)
    }
}

impl DurableObjectState {
    /// Reads a loopback binding from `state.exports` by export name.
    pub fn export<T: JsCast>(&self, name: &str) -> Result<T> {
        let exports = self.exports();
        get_export(&exports, name)
    }
}
