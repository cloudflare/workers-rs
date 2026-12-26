use js_sys::Uint8Array;
use wasm_bindgen::prelude::wasm_bindgen;
use wasm_bindgen::JsStringLike;

use crate::{
    Cors, Error, Headers, JsException, ReadableStream, Response, ResponseInit, ResponseInitBuilder,
    Result, WebSocket,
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

// The builder's header edits (`header` and `cors`) run as one call into JS: done
// from Rust, each `Headers` operation and `ResponseInit` field access is a
// Wasm-to-JS call apiece.
//
// `ownHeaders` returns the builder's own `Headers`, made on the first edit. Any
// other `Headers` may be immutable or shared with the caller, so it is copied,
// and every other `HeadersInit` form goes through `new Headers(init)`.
//
// `setCors` takes `Cors::header_values` in the order of `corsHeaders`, which
// matches `CORS_HEADERS` in `cors.rs`, and sets those that are not `undefined`.
#[wasm_bindgen(
    inline_js = "
const owned = new WeakSet();
export function ownHeaders(init) {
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
",
    experimental_generic_mono
)]
extern "C" {
    #[wasm_bindgen(catch, js_name = ownHeaders)]
    fn own_headers(init: &ResponseInit) -> std::result::Result<Headers, JsException>;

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
}

impl ResponseInitBuilder {
    /// Sets `content-type` unless one was already provided.
    pub(crate) fn with_content_type(self, content_type: &str) -> Result<ResponseInit> {
        let init = self.build();
        let headers = own_headers(&init)?;
        if !headers.has("content-type")? {
            headers.set("content-type", content_type)?;
        }
        Ok(init)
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
        let init = self.with_content_type("text/plain; charset=utf-8")?;
        Ok(Response::new_with_str_and_init(body, &init)?)
    }

    /// A text body with `content-type: text/html; charset=utf-8`.
    pub fn from_html(self, html: impl JsStringLike) -> Result<Response> {
        let init = self.with_content_type("text/html; charset=utf-8")?;
        Ok(Response::new_with_str_and_init(html, &init)?)
    }

    /// A body of raw bytes, defaulting to `application/octet-stream`.
    pub fn from_bytes(self, bytes: impl AsRef<[u8]>) -> Result<Response> {
        let init = self.with_content_type("application/octet-stream")?;
        // Copied: a view would alias wasm memory, which can move before the body is read.
        Ok(Response::new_with_buffer_and_init(
            Uint8Array::from(bytes.as_ref()),
            &init,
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
        Ok(Response::new_with_str_and_init(
            msg,
            &self.status(status).build(),
        )?)
    }
}
