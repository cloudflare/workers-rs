use crate::ExecutionContext;

/// An entrypoint class, reached through a service binding or `ctx.exports`. Implement on a
/// struct marked `#[entrypoint]`, which exports the struct as a JS class deriving from
/// `WorkerEntrypoint`.
///
/// `Env` is the app's generated environment type. `Ctx` defaults to [`ExecutionContext`]
/// and can be set to the app's generated context type (e.g. `AppExecutionContext<MyProps>`)
/// so `ctx.exports()` and `ctx.props()` are strongly typed without casts or string lookups.
pub trait WorkerEntrypoint<Ctx = ExecutionContext>: has_entrypoint_attribute + Sized {
    type Env;

    fn new(ctx: Ctx, env: Self::Env) -> Self;
}

/// Only `#[entrypoint]` implements this, as `has_durable_object_attribute` is for
/// `#[durable_object]`.
#[doc(hidden)]
#[allow(non_camel_case_types)]
pub trait has_entrypoint_attribute {}
