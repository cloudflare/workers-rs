use js_sys::Uint8Array;
use wasm_bindgen::prelude::wasm_bindgen;
use wasm_bindgen::JsStringLike;

use crate::{
    Cors, Error, JsException, ReadableStream, Response, ResponseInit, ResponseInitBuilder, Result,
    WebSocket,
};

impl Response {
    /// The generated `ResponseInit` builder, which also carries the `worker`-style
    /// terminal constructors (`ok`, `error`, `empty`, `from_json`, ...).
    pub fn builder() -> ResponseInitBuilder {
        ResponseInit::builder()
    }

    /// Splits the response into a builder holding its status, headers, `webSocket` and
    /// `cf`, plus the body stream, so a new response can be constructed with changes; a
    /// JS `Response` is immutable. `statusText` is not carried: the platform derives the
    /// default from the final status. `builder.body(body)` reassembles.
    pub fn into_parts(self) -> (ResponseInitBuilder, Option<ReadableStream<Uint8Array>>) {
        let mut builder = Response::builder()
            .status(self.status())
            .headers_with_headers(&self.headers());
        if let Some(ws) = self.web_socket() {
            builder = builder.web_socket(&ws);
        }
        let cf = self.cf();
        if !cf.is_undefined() && !cf.is_null() {
            builder = builder.cf(&cf);
        }
        (builder, self.body())
    }
}

// The builder's header edits (`header` and `cors`) and its text and byte
// constructors each run as one call into JS: done from Rust, each `Headers`
// operation, the `ResponseInit` field accesses and the constructor are a
// Wasm-to-JS call apiece.
//
// `ownHeaders` returns the builder's own `Headers`, made on the first edit. Any
// other `Headers` may be immutable or shared with the caller, so it is copied,
// and every other `HeadersInit` form goes through `new Headers(init)`.
//
// `setCors` takes `Cors::header_values` in the order of `corsHeaders`, which
// matches `CORS_HEADERS` in `cors.rs`, and sets those that are not `undefined`.
//
// `withContentType` sets `content-type` unless one was provided. The builder is
// consumed by the constructor that calls it, so when it has no headers, a
// record carries the one header instead of a `Headers`.
#[wasm_bindgen(
    inline_js = "
const owned = new WeakSet();
const contentTypes = [
  'text/plain; charset=utf-8',
  'text/html; charset=utf-8',
  'application/json',
  'application/octet-stream',
];
function ownHeaders(init) {
  const headers = init.headers;
  if (owned.has(headers)) return headers;
  const own = headers == null ? new Headers() : new Headers(headers);
  owned.add(own);
  init.headers = own;
  return own;
}
export function setHeader(init, name, value) {
  ownHeaders(init).set(name, value);
}
const corsHeaders = [
  'Access-Control-Allow-Credentials',
  'Access-Control-Max-Age',
  'Access-Control-Allow-Origin',
  'Access-Control-Allow-Methods',
  'Access-Control-Allow-Headers',
  'Access-Control-Expose-Headers',
];
export function setCors(init, ...values) {
  const headers = ownHeaders(init);
  for (let i = 0; i < corsHeaders.length; i++) {
    if (values[i] !== undefined) headers.set(corsHeaders[i], values[i]);
  }
}
function withContentType(init, type) {
  const headers = init.headers;
  if (headers == null) {
    init.headers = { 'content-type': contentTypes[type] };
    return init;
  }
  const own = owned.has(headers) ? headers : new Headers(headers);
  if (!own.has('content-type')) own.set('content-type', contentTypes[type]);
  if (own !== headers) init.headers = own;
  return init;
}
export function textResponse(init, body, type) {
  return new Response(body, withContentType(init, type));
}
export function bytesResponse(init, bytes, type) {
  const body = new Uint8Array(bytes);
  return new Response(body, withContentType(init, type));
}
export function statusResponse(init, body, status) {
  init.status = status;
  return new Response(body, init);
}
",
    experimental_generic_mono
)]
extern "C" {
    #[wasm_bindgen(catch, js_name = setHeader)]
    fn set_header(
        init: &ResponseInit,
        name: impl JsStringLike,
        value: impl JsStringLike,
    ) -> std::result::Result<(), JsException>;

    // The values of `Cors::header_values`, `None` for a header left unset.
    #[wasm_bindgen(catch, js_name = setCors)]
    fn set_cors(
        init: &ResponseInit,
        credentials: Option<&str>,
        max_age: Option<&str>,
        origin: Option<&str>,
        methods: Option<&str>,
        allowed_headers: Option<&str>,
        exposed_headers: Option<&str>,
    ) -> std::result::Result<(), JsException>;

    #[wasm_bindgen(catch, js_name = textResponse)]
    fn text_response(
        init: &ResponseInit,
        body: impl JsStringLike,
        content_type: u32,
    ) -> std::result::Result<Response, JsException>;

    // `bytes` is a view of wasm memory, which can move before the body is read,
    // so the JS side copies it.
    #[wasm_bindgen(catch, js_name = bytesResponse)]
    fn bytes_response(
        init: &ResponseInit,
        bytes: &[u8],
        content_type: u32,
    ) -> std::result::Result<Response, JsException>;

    #[wasm_bindgen(catch, js_name = statusResponse)]
    fn status_response(
        init: &ResponseInit,
        body: impl JsStringLike,
        status: u16,
    ) -> std::result::Result<Response, JsException>;
}

/// The default `content-type` of a builder constructor, as an index into the
/// snippet's `contentTypes`.
#[derive(Clone, Copy)]
#[repr(u32)]
pub(crate) enum ContentType {
    Text = 0,
    Html = 1,
    #[cfg(feature = "serde")]
    Json = 2,
    Bytes = 3,
}

impl ResponseInitBuilder {
    /// A response with `body`, setting `content_type` unless one was provided.
    pub(crate) fn text_with_type(
        self,
        body: impl JsStringLike,
        content_type: ContentType,
    ) -> Result<Response> {
        Ok(text_response(&self.build(), body, content_type as u32)?)
    }

    /// Sets one header, keeping those set before.
    pub fn header(self, name: impl JsStringLike, value: impl JsStringLike) -> Result<Self> {
        let init = self.build();
        set_header(&init, name, value)?;
        Ok(init.into())
    }

    /// Applies `cors` to the headers set so far.
    pub fn cors(self, cors: &Cors) -> Result<Self> {
        let init = self.build();
        let [credentials, max_age, origin, methods, allowed, exposed] = cors.header_values();
        set_cors(
            &init,
            credentials.as_deref(),
            max_age.as_deref(),
            origin.as_deref(),
            methods.as_deref(),
            allowed.as_deref(),
            exposed.as_deref(),
        )?;
        Ok(init.into())
    }

    /// A text body with `content-type: text/plain; charset=utf-8`.
    pub fn ok(self, body: impl JsStringLike) -> Result<Response> {
        self.text_with_type(body, ContentType::Text)
    }

    /// A text body with `content-type: text/html; charset=utf-8`.
    pub fn from_html(self, html: impl JsStringLike) -> Result<Response> {
        self.text_with_type(html, ContentType::Html)
    }

    /// A body of raw bytes, defaulting to `application/octet-stream`.
    pub fn from_bytes(self, bytes: impl AsRef<[u8]>) -> Result<Response> {
        Ok(bytes_response(
            &self.build(),
            bytes.as_ref(),
            ContentType::Bytes as u32,
        )?)
    }

    /// A response with no body. Required for null-body statuses such as 204 and 304.
    pub fn empty(self) -> Result<Response> {
        Ok(Response::new_with_readable_stream_and_init(
            None,
            &self.build(),
        )?)
    }

    /// A body taken from a JS stream, as returned by `Response::body()` or
    /// `into_parts()`; `None` is an empty body.
    pub fn body(self, body: Option<ReadableStream<Uint8Array>>) -> Result<Response> {
        match body {
            Some(stream) => Ok(Response::new_with_readable_stream_and_init(
                Some(&stream),
                &self.build(),
            )?),
            None => self.empty(),
        }
    }

    /// The `101 Switching Protocols` response that hands `ws` to the client.
    pub fn from_websocket(self, ws: WebSocket) -> Result<Response> {
        self.status(101).web_socket(&ws).empty()
    }

    /// A text body with an error status. `status` must be in `400..=599`.
    pub fn error(self, msg: impl JsStringLike, status: u16) -> Result<Response> {
        if !(400..=599).contains(&status) {
            return Err(Error::Rust(format!(
                "error status codes must be in the 400-599 range, got {status}"
            )));
        }
        Ok(status_response(&self.build(), msg, status)?)
    }
}
