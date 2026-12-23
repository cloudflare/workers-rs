use js_sys::{Array, Function, Object, Promise};
use wasm_bindgen::prelude::*;

use crate::ExecutionContext;

/// A Workflow entrypoint class, invoked via a Workflow binding or `ctx.exports`.
/// Implement on a struct marked `#[workflow]`, which exports the struct as a JS class
/// deriving from `WorkflowEntrypoint`.
pub trait WorkflowEntrypoint: has_workflow_attribute + Sized {
    type Env;

    fn new(ctx: ExecutionContext, env: Self::Env) -> Self;
}

#[doc(hidden)]
#[allow(non_camel_case_types)]
pub trait has_workflow_attribute {}

#[wasm_bindgen]
extern "C" {
    /// A Cloudflare Workflow binding (`env.MY_WORKFLOW` or `ctx.exports.MyWorkflow`).
    #[wasm_bindgen(extends = Object)]
    #[derive(Clone, Debug)]
    pub type Workflow;

    #[wasm_bindgen(method, catch)]
    pub fn get(this: &Workflow, id: &str) -> Result<Promise<WorkflowInstance>, JsValue>;

    #[wasm_bindgen(method, catch)]
    pub fn create(this: &Workflow, options: &JsValue)
        -> Result<Promise<WorkflowInstance>, JsValue>;

    #[wasm_bindgen(method, js_name = "createBatch", catch)]
    pub fn create_batch(
        this: &Workflow,
        batch: &Array<JsValue>,
    ) -> Result<Promise<Array<WorkflowInstance>>, JsValue>;

    /// A handle to a running or completed Workflow instance.
    #[wasm_bindgen(extends = Object)]
    #[derive(Clone, Debug)]
    pub type WorkflowInstance;

    #[wasm_bindgen(method, getter)]
    pub fn id(this: &WorkflowInstance) -> String;

    #[wasm_bindgen(method, catch)]
    pub fn status(this: &WorkflowInstance) -> Result<Promise<Object>, JsValue>;

    #[wasm_bindgen(method, js_name = "sendEvent", catch)]
    pub fn send_event(this: &WorkflowInstance, options: &JsValue) -> Result<Promise, JsValue>;

    /// The event delivered to `WorkflowEntrypoint::run`.
    #[wasm_bindgen(extends = Object)]
    #[derive(Clone, Debug)]
    pub type WorkflowEvent;

    #[wasm_bindgen(method, getter)]
    pub fn payload(this: &WorkflowEvent) -> JsValue;

    #[wasm_bindgen(method, getter, js_name = "instanceId")]
    pub fn instance_id(this: &WorkflowEvent) -> String;

    /// The step runner delivered to `WorkflowEntrypoint::run`.
    #[wasm_bindgen(extends = Object)]
    #[derive(Clone, Debug)]
    pub type WorkflowStep;

    #[wasm_bindgen(method, js_name = "do", catch)]
    pub fn do_step(
        this: &WorkflowStep,
        name: &str,
        callback: &Function<fn() -> Promise<JsValue>>,
    ) -> Result<Promise<JsValue>, JsValue>;

    #[wasm_bindgen(method, js_name = "waitForEvent", catch)]
    pub fn wait_for_event(
        this: &WorkflowStep,
        name: &str,
        options: &JsValue,
    ) -> Result<Promise<Object>, JsValue>;
}
