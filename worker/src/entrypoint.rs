use crate::ExecutionContext;

/// An entrypoint class, reached through a service binding. Implement on a struct
/// marked `#[entrypoint]`, which exports the struct as a JS class deriving from
/// `WorkerEntrypoint`.
///
/// `Env` is the app's generated environment type. The handlers the runtime calls and
/// the methods a caller reaches over RPC are those of the struct's `#[entrypoint] impl`.
pub trait WorkerEntrypoint: has_entrypoint_attribute + Sized {
    type Env;

    fn new(ctx: ExecutionContext, env: Self::Env) -> Self;
}

/// Only `#[entrypoint]` implements this, as `has_durable_object_attribute` is for
/// `#[durable_object]`.
#[doc(hidden)]
#[allow(non_camel_case_types)]
pub trait has_entrypoint_attribute {}
