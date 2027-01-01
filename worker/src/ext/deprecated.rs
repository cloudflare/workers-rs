//! The `Response` constructors of `worker` 0.9 and 0.10, kept so code written for them
//! still compiles and the deprecation warning names the builder call that replaces it.
//!
//! `Response::ok`, `Response::error` and `Response::redirect` have no shim: the
//! generated bindings already use those names for the JS `ok` getter and the static
//! `Response.error()` and `Response.redirect()`.

use futures_util::TryStream;

use crate::{Error, Response, Result, WebSocket};

impl Response {
    /// A text body with `content-type: text/html; charset=utf-8`.
    #[deprecated(note = "use `Response::builder().from_html(html)`")]
    pub fn from_html(html: impl AsRef<str>) -> Result<Response> {
        Response::builder().from_html(html.as_ref())
    }

    /// A body of raw bytes with `content-type: application/octet-stream`.
    #[deprecated(note = "use `Response::builder().from_bytes(bytes)`")]
    pub fn from_bytes(bytes: impl AsRef<[u8]>) -> Result<Response> {
        Response::builder().from_bytes(bytes)
    }

    /// A response with no body.
    #[deprecated(note = "use `Response::builder().empty()`")]
    pub fn empty() -> Result<Response> {
        Response::builder().empty()
    }

    /// A response whose body is streamed from a Rust `Stream` of byte chunks.
    #[deprecated(note = "use `Response::builder().from_stream(stream)`")]
    pub fn from_stream<S>(stream: S) -> Result<Response>
    where
        S: TryStream + 'static,
        S::Ok: Into<Vec<u8>>,
        S::Error: Into<Error>,
    {
        Response::builder().from_stream(stream)
    }

    /// The `101 Switching Protocols` response that hands `ws` to the client.
    #[deprecated(note = "use `Response::builder().from_websocket(ws)`")]
    pub fn from_websocket(ws: WebSocket) -> Result<Response> {
        Response::builder().from_websocket(ws)
    }

    /// A body of `value` as `serde_json` writes it, with `content-type: application/json`.
    #[cfg(feature = "serde")]
    #[deprecated(note = "use `Response::builder().from_json(value)`")]
    pub fn from_json<T: serde::Serialize + ?Sized>(value: &T) -> Result<Response> {
        Response::builder().from_json(value)
    }
}
