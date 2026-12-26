//! `Response`, `ResponseInit` and its builder: kept in Wasm memory and sent with one call,
//! unless something needs the JS object.

use std::any::Any;
use std::cell::{OnceCell, RefCell};
use std::fmt;
use std::pin::Pin;

use futures_util::{Stream, TryStream, TryStreamExt};
use js_sys::Uint8Array;
use wasm_bindgen::JsValue;

use crate::{bindings, ByteStream, Cors, Error, ReadableStream, Result, WebSocket};

use super::{HeaderStr, Headers};

pub(crate) type BodyStream = Pin<Box<dyn Stream<Item = Result<Vec<u8>>>>>;

pub(crate) enum NativeBody {
    Empty,
    Bytes(Vec<u8>),
    Stream(BodyStream),
    Fd(u32),
}

pub(crate) struct NativeResponse {
    pub status: u16,
    pub headers: Headers,
    pub body: NativeBody,
}

/// An HTTP response. One built in Rust is sent through the core when the handler returns
/// it; one used as a JS `Response` (through `Deref`) or received from a JS API is a JS
/// `Response`.
pub struct Response {
    native: RefCell<Option<NativeResponse>>,
    js: OnceCell<bindings::Response>,
}

fn js_body(body: NativeBody) -> Option<ReadableStream<Uint8Array>> {
    match body {
        NativeBody::Empty => None,
        NativeBody::Bytes(bytes) => {
            let js = bindings::Response::new_with_buffer(&bytes[..]).ok()?;
            js.body()
        }
        NativeBody::Stream(stream) => Some(crate::readable_stream_from(stream)),
        NativeBody::Fd(fd) => Some(super::readable(fd)),
    }
}

fn js_response(
    native: NativeResponse,
    extra: Option<&bindings::ResponseInit>,
) -> Result<bindings::Response> {
    let init = match extra {
        Some(init) => init.clone(),
        None => bindings::ResponseInit::builder().build(),
    };
    init.set_status(native.status);
    init.set_headers_with_headers(native.headers.as_js());
    Ok(match native.body {
        NativeBody::Bytes(bytes) => {
            bindings::Response::new_with_buffer_and_init(&bytes[..], &init)?
        }
        body => {
            bindings::Response::new_with_readable_stream_and_init(js_body(body).as_ref(), &init)?
        }
    })
}

impl Response {
    fn from_native(native: NativeResponse) -> Self {
        Response {
            native: RefCell::new(Some(native)),
            js: OnceCell::new(),
        }
    }

    /// The generated `ResponseInit` builder's counterpart, which also carries the terminal
    /// constructors (`ok`, `error`, `empty`, `from_json`, ...).
    pub fn builder() -> ResponseInitBuilder {
        ResponseInit::builder()
    }

    fn is_native(&self) -> bool {
        self.js.get().is_none()
    }

    /// The JS `Response`, made on first use; from then on it holds the response.
    pub fn as_js(&self) -> &bindings::Response {
        self.js.get_or_init(|| {
            let native = self.native.borrow_mut().take().expect("native response");
            js_response(native, None).expect("a validated response converts to JS")
        })
    }

    pub fn into_js(self) -> bindings::Response {
        Clone::clone(self.as_js())
    }

    pub(crate) fn into_native(self) -> std::result::Result<NativeResponse, bindings::Response> {
        if let Some(js) = self.js.into_inner() {
            return Err(js);
        }
        Ok(self.native.into_inner().expect("native response"))
    }

    pub fn status(&self) -> u16 {
        if self.is_native() {
            if let Some(n) = self.native.borrow().as_ref() {
                return n.status;
            }
        }
        self.as_js().status()
    }

    pub fn ok(&self) -> bool {
        (200..300).contains(&self.status())
    }

    pub fn headers(&self) -> Headers {
        if self.is_native() {
            if let Some(n) = self.native.borrow().as_ref() {
                return n.headers.clone();
            }
        }
        self.as_js().headers().into()
    }

    fn take_native_body(&self) -> Option<NativeBody> {
        if !self.is_native() {
            return None;
        }
        let mut native = self.native.borrow_mut();
        let n = native.as_mut()?;
        Some(std::mem::replace(&mut n.body, NativeBody::Empty))
    }

    pub async fn bytes(&self) -> Result<Vec<u8>> {
        match self.take_native_body() {
            Some(NativeBody::Empty) => Ok(Vec::new()),
            Some(NativeBody::Bytes(bytes)) => Ok(bytes),
            Some(NativeBody::Fd(fd)) => super::read_all(fd).await,
            Some(NativeBody::Stream(stream)) => {
                let chunks: Vec<Vec<u8>> = stream.try_collect().await?;
                Ok(chunks.concat())
            }
            None => Ok(self.as_js().bytes().await?.to_vec()),
        }
    }

    pub async fn text(&self) -> Result<String> {
        if !self.is_native() {
            return Ok(self.as_js().text().await?);
        }
        let bytes = self.bytes().await?;
        Ok(match String::from_utf8(bytes) {
            Ok(s) => s,
            Err(e) => String::from_utf8_lossy(e.as_bytes()).into_owned(),
        })
    }

    /// The body as a byte stream, if there is one.
    pub fn bytes_stream(&self) -> Option<ByteStream> {
        match self.take_native_body() {
            Some(NativeBody::Empty) => None,
            Some(NativeBody::Bytes(bytes)) => Some(ByteStream::from_rust(Box::pin(
                futures_util::stream::once(async move { Ok(bytes) }),
            ))),
            Some(NativeBody::Fd(fd)) => Some(ByteStream::from_fd(fd)),
            Some(NativeBody::Stream(stream)) => Some(ByteStream::from_rust(stream)),
            None => self.as_js().body().map(ByteStream::from),
        }
    }

    /// Splits the response into a builder holding its status and headers plus the body
    /// stream, so a new response can be made with changes.
    pub fn into_parts(self) -> (ResponseInitBuilder, Option<ReadableStream<Uint8Array>>) {
        match self.into_native() {
            Ok(native) => {
                let builder = Response::builder()
                    .status(native.status)
                    .headers_with_headers(&native.headers);
                (builder, js_body(native.body))
            }
            Err(js) => {
                let mut builder = Response::builder()
                    .status(js.status())
                    .headers_with_headers(&js.headers().into());
                if let Some(ws) = js.web_socket() {
                    builder = builder.web_socket(&ws);
                }
                let cf = js.cf();
                if !cf.is_undefined() && !cf.is_null() {
                    builder = builder.cf(&cf);
                }
                (builder, js.body())
            }
        }
    }

    /// Applies `cors` to this response's headers.
    pub fn with_cors(self, cors: &Cors) -> Result<Self> {
        cors.apply_headers(&self.headers())?;
        Ok(self)
    }

    pub fn new() -> Result<Response> {
        ResponseInit::builder().empty()
    }

    /// `new Response(text)`.
    pub fn new_with_str(body: impl HeaderStr) -> Result<Response> {
        Self::new_with_str_and_init(body, &ResponseInit::default())
    }

    /// `new Response(text, init)`: `content-type: text/plain;charset=UTF-8` unless `init`
    /// sets one.
    pub fn new_with_str_and_init(body: impl HeaderStr, init: &ResponseInit) -> Result<Response> {
        init.make(
            NativeBody::Bytes(body.header_str().into_owned().into_bytes()),
            Some("text/plain;charset=UTF-8"),
        )
    }

    pub fn new_with_buffer_and_init(
        body: impl AsRef<[u8]>,
        init: &ResponseInit,
    ) -> Result<Response> {
        init.make(NativeBody::Bytes(body.as_ref().to_vec()), None)
    }

    pub fn new_with_readable_stream_and_init(
        body: Option<&ReadableStream<Uint8Array>>,
        init: &ResponseInit,
    ) -> Result<Response> {
        let js_init = init.to_js();
        Ok(bindings::Response::new_with_readable_stream_and_init(body, &js_init)?.into())
    }
}

impl From<bindings::Response> for Response {
    fn from(js: bindings::Response) -> Self {
        let res = Response {
            native: RefCell::new(None),
            js: OnceCell::new(),
        };
        let _ = res.js.set(js);
        res
    }
}

impl From<Response> for bindings::Response {
    fn from(res: Response) -> Self {
        res.into_js()
    }
}

impl std::ops::Deref for Response {
    type Target = bindings::Response;

    fn deref(&self) -> &bindings::Response {
        self.as_js()
    }
}

impl fmt::Debug for Response {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.is_native() {
            if let Some(n) = self.native.borrow().as_ref() {
                return f
                    .debug_struct("Response")
                    .field("status", &n.status)
                    .field("headers", &n.headers)
                    .finish();
            }
        }
        self.as_js().fmt(f)
    }
}

/// The status and headers of a response to be made. Options only a JS `Response` carries
/// (`cf`, `webSocket`, `statusText`, `encodeBody`) make the response a JS one.
#[derive(Clone, Default, Debug)]
pub struct ResponseInit {
    status: Option<u16>,
    headers: Option<Headers>,
    // Whether `headers` was made by the builder, and so may be edited in place.
    owned_headers: bool,
    js: Option<bindings::ResponseInit>,
}

impl ResponseInit {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn builder() -> ResponseInitBuilder {
        ResponseInitBuilder {
            inner: Self::default(),
        }
    }

    pub fn status(&self) -> Option<u16> {
        self.status
    }

    pub fn headers(&self) -> Option<Headers> {
        self.headers.clone()
    }

    fn js_extra(&mut self) -> &bindings::ResponseInit {
        self.js
            .get_or_insert_with(|| bindings::ResponseInit::builder().build())
    }

    /// The equivalent JS `ResponseInit`.
    pub fn to_js(&self) -> bindings::ResponseInit {
        let init = match &self.js {
            Some(init) => init.clone(),
            None => bindings::ResponseInit::builder().build(),
        };
        if let Some(status) = self.status {
            init.set_status(status);
        }
        if let Some(headers) = &self.headers {
            init.set_headers_with_headers(headers.as_js());
        }
        init
    }

    /// A response with `body`, adding `content-type: default_type` unless one is set.
    fn make(&self, body: NativeBody, default_type: Option<&str>) -> Result<Response> {
        let headers = match &self.headers {
            Some(h) => h.snapshot(),
            None => Headers::new()?,
        };
        if let Some(content_type) = default_type {
            if !matches!(body, NativeBody::Empty) && !headers.has("content-type")? {
                headers.append("content-type", content_type)?;
            }
        }
        let native = NativeResponse {
            status: self.status.unwrap_or(200),
            headers,
            body,
        };
        if let Some(extra) = &self.js {
            return Ok(js_response(native, Some(extra))?.into());
        }
        if !(200..=599).contains(&native.status) {
            return Err(Error::Rust(format!(
                "responses may only be constructed with status codes in the range 200 to 599, got {}",
                native.status
            )));
        }
        if matches!(native.status, 204 | 205 | 304) && !matches!(native.body, NativeBody::Empty) {
            return Err(Error::Rust(format!(
                "a response with null body status {} cannot have a body",
                native.status
            )));
        }
        Ok(Response::from_native(native))
    }
}

impl From<ResponseInitBuilder> for ResponseInit {
    fn from(builder: ResponseInitBuilder) -> Self {
        builder.inner
    }
}

/// Builds a `ResponseInit`, and with its terminal methods a `Response`.
#[derive(Debug, Default)]
pub struct ResponseInitBuilder {
    inner: ResponseInit,
}

impl ResponseInitBuilder {
    pub fn status(mut self, status: u16) -> Self {
        self.inner.status = Some(status);
        self
    }

    pub fn status_text(mut self, text: impl wasm_bindgen::JsStringLike) -> Self {
        self.inner.js_extra().set_status_text(text);
        self
    }

    pub fn headers_with_headers(mut self, headers: &Headers) -> Self {
        self.inner.headers = Some(headers.clone());
        self.inner.owned_headers = false;
        self
    }

    pub fn headers(self, headers: &bindings::HeadersInit) -> Self {
        match Headers::new_with_headers_init(headers) {
            Ok(h) => self.headers_with_headers(&h),
            Err(_) => self,
        }
    }

    pub fn headers_with_record(self, headers: &js_sys::Object<js_sys::JsString>) -> Self {
        match Headers::new_with_record(headers) {
            Ok(h) => self.headers_with_headers(&h),
            Err(_) => self,
        }
    }

    pub fn headers_with_iterable(self, headers: &JsValue) -> Self {
        match Headers::new_with_iterable(headers) {
            Ok(h) => self.headers_with_headers(&h),
            Err(_) => self,
        }
    }

    pub fn cf(mut self, cf: &JsValue) -> Self {
        self.inner.js_extra().set_cf(cf);
        self
    }

    pub fn web_socket(mut self, ws: &WebSocket) -> Self {
        self.inner.js_extra().set_web_socket(ws);
        self
    }

    pub fn encode_body(mut self, encode: bindings::ResponseInitEncodeBody) -> Self {
        self.inner.js_extra().set_encode_body(encode);
        self
    }

    pub fn build(self) -> ResponseInit {
        self.inner
    }

    /// Hands the headers set so far to `edit` and resumes the chain. Only headers this
    /// builder made are edited in place; others may be shared with the caller, so they are
    /// copied first.
    fn edit_headers(mut self, edit: impl FnOnce(&Headers) -> Result<()>) -> Result<Self> {
        if !self.inner.owned_headers {
            let headers = match &self.inner.headers {
                Some(h) => h.snapshot(),
                None => Headers::new()?,
            };
            self.inner.headers = Some(headers);
            self.inner.owned_headers = true;
        }
        edit(self.inner.headers.as_ref().expect("set above"))?;
        Ok(self)
    }

    /// Sets one header, keeping those set before.
    pub fn header(self, name: impl HeaderStr, value: impl HeaderStr) -> Result<Self> {
        self.edit_headers(|headers| headers.set(name, value))
    }

    /// Applies `cors` to the headers set so far.
    pub fn cors(self, cors: &Cors) -> Result<Self> {
        self.edit_headers(|headers| cors.apply_headers(headers))
    }

    /// A text body with `content-type: text/plain; charset=utf-8`.
    pub fn ok(self, body: impl HeaderStr) -> Result<Response> {
        let body = NativeBody::Bytes(body.header_str().into_owned().into_bytes());
        self.inner.make(body, Some("text/plain; charset=utf-8"))
    }

    /// A text body with `content-type: text/html; charset=utf-8`.
    pub fn from_html(self, html: impl HeaderStr) -> Result<Response> {
        let body = NativeBody::Bytes(html.header_str().into_owned().into_bytes());
        self.inner.make(body, Some("text/html; charset=utf-8"))
    }

    /// A body of raw bytes, defaulting to `application/octet-stream`.
    pub fn from_bytes(self, bytes: impl AsRef<[u8]>) -> Result<Response> {
        let body = NativeBody::Bytes(bytes.as_ref().to_vec());
        self.inner.make(body, Some("application/octet-stream"))
    }

    /// A body of `value` as `serde_json` writes it, defaulting to
    /// `content-type: application/json`.
    #[cfg(feature = "serde")]
    pub fn from_json<T: serde::Serialize + ?Sized>(self, value: &T) -> Result<Response> {
        let body = NativeBody::Bytes(serde_json::to_vec(value)?);
        self.inner.make(body, Some("application/json"))
    }

    /// A response with no body. Required for null-body statuses such as 204 and 304.
    pub fn empty(self) -> Result<Response> {
        self.inner.make(NativeBody::Empty, None)
    }

    /// A body taken from a JS stream; `None` is an empty body.
    pub fn body(self, body: Option<ReadableStream<Uint8Array>>) -> Result<Response> {
        match body {
            Some(stream) => Response::new_with_readable_stream_and_init(Some(&stream), &self.inner),
            None => self.empty(),
        }
    }

    /// A body streamed from a Rust `Stream` of byte chunks.
    pub fn from_stream<S>(self, stream: S) -> Result<Response>
    where
        S: TryStream + 'static,
        S::Ok: Into<Vec<u8>>,
        S::Error: Into<Error>,
    {
        // A request body passed through unread goes back to the runtime as a descriptor,
        // which it pumps without the chunks entering Wasm memory.
        let mut slot = Some(stream);
        if let Some(Some(body)) = (&mut slot as &mut dyn Any).downcast_mut::<Option<ByteStream>>() {
            if let Some(fd) = body.take_fd() {
                return self.inner.make(NativeBody::Fd(fd), None);
            }
        }
        let stream = slot.expect("put back above");
        let stream: BodyStream = Box::pin(stream.map_ok(Into::into).map_err(Into::into));
        self.inner.make(NativeBody::Stream(stream), None)
    }

    /// The `101 Switching Protocols` response that hands `ws` to the client.
    pub fn from_websocket(self, ws: WebSocket) -> Result<Response> {
        self.status(101).web_socket(&ws).empty()
    }

    /// A text body with an error status. `status` must be in `400..=599`.
    pub fn error(self, msg: impl HeaderStr, status: u16) -> Result<Response> {
        if !(400..=599).contains(&status) {
            return Err(Error::Rust(format!(
                "error status codes must be in the 400-599 range, got {status}"
            )));
        }
        let body = NativeBody::Bytes(msg.header_str().into_owned().into_bytes());
        self.status(status)
            .inner
            .make(body, Some("text/plain;charset=UTF-8"))
    }
}
