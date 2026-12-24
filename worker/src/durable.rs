use crate::{DataKind, DurableObjectState, Error, Request, Response, Result, WebSocket};

/// A Durable Object class. Implement on a struct marked `#[durable_object]`, which
/// exports the struct as the JS class and forwards the platform's calls here.
///
/// `Env` is the app's generated environment type. `State` defaults to
/// [`DurableObjectState`] and can be set to the app's generated state type (e.g.
/// `AppDurableObjectState<MyProps>`) so `state.exports()` and `state.props()` are
/// strongly typed. The `websocket_*` handlers are the hibernation API callbacks;
/// `message` is the generated `string | ArrayBuffer` union, the same type
/// `MessageEvent::data()` returns.
#[allow(async_fn_in_trait)]
pub trait DurableObject<State = DurableObjectState>: has_durable_object_attribute + Sized {
    type Env;

    fn new(state: State, env: Self::Env) -> Self;

    async fn fetch(&self, req: Request) -> Result<Response>;

    async fn alarm(&self) -> Result<()> {
        Err(Error::Rust("alarm() handler not implemented".to_owned()))
    }

    /// A hibernated socket's message is `String` or `ArrayBuffer`, never the other arms.
    #[allow(unused_variables)]
    async fn websocket_message(&self, ws: WebSocket, message: DataKind) -> Result<()> {
        Err(Error::Rust(
            "websocket_message() handler not implemented".to_owned(),
        ))
    }

    #[allow(unused_variables)]
    async fn websocket_close(
        &self,
        ws: WebSocket,
        code: usize,
        reason: String,
        was_clean: bool,
    ) -> Result<()> {
        Err(Error::Rust(
            "websocket_close() handler not implemented".to_owned(),
        ))
    }

    #[allow(unused_variables)]
    async fn websocket_error(&self, ws: WebSocket, error: Error) -> Result<()> {
        Err(Error::Rust(
            "websocket_error() handler not implemented".to_owned(),
        ))
    }
}

/// Only `#[durable_object]` implements this, so a `DurableObject` impl whose struct
/// lacks the attribute (and so exports no class) fails to compile with the attribute's
/// name in the error.
#[doc(hidden)]
#[allow(non_camel_case_types)]
pub trait has_durable_object_attribute {}
