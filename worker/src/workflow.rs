use std::future::Future;
use std::panic::AssertUnwindSafe;

use js_sys::{Function, Promise};
use wasm_bindgen::JsValue;
use wasm_bindgen_futures::future_to_promise;

use crate::{ExecutionContext, Result, WorkflowStep, WorkflowStepContext};

/// A Workflow entrypoint class, invoked via a Workflow binding or `ctx.exports`.
/// Implement on a struct marked `#[workflow]`, which exports the struct as a JS class
/// deriving from `WorkflowEntrypoint`.
///
/// `Ctx` defaults to [`ExecutionContext`] and can be set to the app's generated context type.
pub trait WorkflowEntrypoint<Ctx = ExecutionContext>: has_workflow_attribute + Sized {
    type Env;

    fn new(ctx: Ctx, env: Self::Env) -> Self;
}

impl WorkflowStep {
    /// Runs an async durable step closure (`step.do(name, async (ctx) => ...)`).
    pub async fn do_step<F, Fut>(&self, name: &str, f: F) -> Result<JsValue>
    where
        F: FnOnce(WorkflowStepContext) -> Fut + 'static,
        Fut: Future<Output = Result<JsValue>> + 'static,
    {
        let cb: Function<fn(WorkflowStepContext) -> Promise<JsValue>> =
            Function::once(move |ctx: WorkflowStepContext| {
                future_to_promise(AssertUnwindSafe(async move {
                    f(ctx).await.map_err(JsValue::from)
                }))
            });
        self.do_(name, &cb).await
    }
}

#[doc(hidden)]
#[allow(non_camel_case_types)]
pub trait has_workflow_attribute {}
