use crate::ExecutionContext;

/// A named entrypoint class, reached through a service binding. Implement on a struct
/// marked `#[entrypoint]`, which exports the struct as a JS class deriving from
/// `WorkerEntrypoint`.
///
/// `Env` is the app's generated environment type. The methods a caller reaches over
/// RPC are the struct's own `#[wasm_bindgen]` methods.
pub trait WorkerEntrypoint: has_entrypoint_attribute + Sized {
    type Env;

    fn new(ctx: ExecutionContext, env: Self::Env) -> Self;
}

/// Only `#[entrypoint]` implements this, as `has_durable_object_attribute` is for
/// `#[durable_object]`.
#[doc(hidden)]
#[allow(non_camel_case_types)]
pub trait has_entrypoint_attribute {}
