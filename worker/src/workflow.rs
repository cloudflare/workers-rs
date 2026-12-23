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
