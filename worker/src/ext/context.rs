use std::future::Future;
use std::panic::AssertUnwindSafe;

use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::future_to_promise;

use crate::rpc::{call_loopback_with_props, get_export};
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

    /// Calls a loopback export binding from `ctx.exports` with dynamic `{ props }`.
    pub fn export_with_props<T: JsCast>(&self, name: &str, props: &JsValue) -> Result<T> {
        let exports = self.exports();
        let entry: JsValue = get_export(&exports, name)?;
        call_loopback_with_props(&entry, props)
    }
}

impl DurableObjectState {
    /// Reads a loopback binding from `state.exports` by export name.
    pub fn export<T: JsCast>(&self, name: &str) -> Result<T> {
        let exports = self.exports();
        get_export(&exports, name)
    }

    /// Calls a loopback export binding from `state.exports` with dynamic `{ props }`.
    pub fn export_with_props<T: JsCast>(&self, name: &str, props: &JsValue) -> Result<T> {
        let exports = self.exports();
        let entry: JsValue = get_export(&exports, name)?;
        call_loopback_with_props(&entry, props)
    }
}
