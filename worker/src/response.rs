use crate::cors::Cors;
use crate::error::Error;
use crate::headers::Headers;
use crate::ByteStream;
use crate::Result;
use crate::WebSocket;

#[cfg(feature = "http")]
use bytes::Bytes;
use futures_util::{TryStream, TryStreamExt};
use js_sys::Uint8Array;
use serde::{de::DeserializeOwned, Serialize};
use std::cell::OnceCell;
#[cfg(feature = "http")]
use std::convert::TryFrom;
use wasm_bindgen::JsCast;
use wasm_bindgen::JsValue;
use wasm_bindgen_futures::JsFuture;
use web_sys::ReadableStream;
use worker_sys::ext::{ResponseExt, ResponseInitExt};

#[derive(Debug, Clone)]
pub enum ResponseBody {
    Empty,
    Body(Vec<u8>),
    Stream(ReadableStream),
}

const CONTENT_TYPE: &str = "content-type";

/// A [Response](https://developer.mozilla.org/en-US/docs/Web/API/Response) representation for
/// working with or returning a response to a `Request`.
#[derive(Debug)]
pub struct Response {
    body: OnceCell<ResponseBody>,
    init: ResponseBuilder,
    edge_response: Option<web_sys::Response>,
    edge_body_available: bool,
    headers_loaded: bool,
    websocket_loaded: bool,
    cf_loaded: bool,
}

#[cfg(feature = "http")]
impl<B: http_body::Body<Data = Bytes> + 'static> TryFrom<http::Response<B>> for Response {
    type Error = crate::Error;
    fn try_from(res: http::Response<B>) -> Result<Self> {
        let resp = crate::http::response::to_wasm(res)?;
        Ok(resp.into())
    }
}

#[cfg(feature = "http")]
impl TryFrom<Response> for crate::HttpResponse {
    type Error = crate::Error;
    fn try_from(res: Response) -> Result<crate::HttpResponse> {
        let sys_resp: web_sys::Response = res.into();
        crate::http::response::from_wasm(sys_resp)
    }
}

impl Response {
    /// Construct a builder for a new `Response`.
    pub fn builder() -> ResponseBuilder {
        ResponseBuilder::new()
    }

    /// Create a `Response` using `B` as the body encoded as JSON. Sets the associated
    /// `Content-Type` header for the `Response` as `application/json`.
    pub fn from_json<B: Serialize>(value: &B) -> Result<Self> {
        ResponseBuilder::new().from_json(value)
    }

    /// Create a `Response` using the body encoded as HTML. Sets the associated `Content-Type`
    /// header for the `Response` as `text/html; charset=utf-8`.
    pub fn from_html(html: impl AsRef<str>) -> Result<Self> {
        ResponseBuilder::new().from_html(html)
    }

    /// Create a `Response` using unprocessed bytes provided. Sets the associated `Content-Type`
    /// header for the `Response` as `application/octet-stream`.
    pub fn from_bytes(bytes: Vec<u8>) -> Result<Self> {
        ResponseBuilder::new().from_bytes(bytes)
    }

    /// Create a `Response` using a `ResponseBody` variant. Sets a status code of 200 and an empty
    /// set of Headers. Modify the Response with methods such as `with_status` and `with_headers`.
    pub fn from_body(body: ResponseBody) -> Result<Self> {
        Ok(ResponseBuilder::new().body(body))
    }

    /// Create a `Response` using a `WebSocket` client. Configures the browser to switch protocols
    /// (using status code 101) and returns the websocket.
    pub fn from_websocket(websocket: WebSocket) -> Result<Self> {
        Ok(ResponseBuilder::new()
            .with_websocket(websocket)
            .with_status(101)
            .empty())
    }

    /// Create a `Response` using a [`Stream`](futures::stream::Stream) for the body. Sets a status
    /// code of 200 and an empty set of Headers. Modify the Response with methods such as
    /// `with_status` and `with_headers`.
    pub fn from_stream<S>(stream: S) -> Result<Self>
    where
        S: TryStream + 'static,
        S::Ok: Into<Vec<u8>>,
        S::Error: Into<Error>,
    {
        ResponseBuilder::new().from_stream(stream)
    }

    /// Create a `Response` using unprocessed text provided. Sets the associated `Content-Type`
    /// header for the `Response` as `text/plain; charset=utf-8`.
    pub fn ok(body: impl Into<String>) -> Result<Self> {
        ResponseBuilder::new().ok(body)
    }

    /// Create an empty `Response` with a 200 status code.
    pub fn empty() -> Result<Self> {
        Ok(ResponseBuilder::new().empty())
    }

    /// A helper method to send an error message to a client. Will return `Err` if the status code
    /// provided is outside the valid HTTP error range of 400-599.
    pub fn error(msg: impl Into<String>, status: u16) -> Result<Self> {
        if !(400..=599).contains(&status) {
            return Err(Error::Internal(
                "error status codes must be in the 400-599 range! see https://developer.mozilla.org/en-US/docs/Web/HTTP/Status for more".into(),
            ));
        }

        Ok(ResponseBuilder::new()
            .with_status(status)
            .fixed(msg.into().into_bytes()))
    }

    /// Create a `Response` which redirects to the specified URL with default status_code of 302
    pub fn redirect(url: url::Url) -> Result<Self> {
        match web_sys::Response::redirect(url.as_str()) {
            Ok(edge_response) => Ok(Response::from(edge_response)),
            Err(err) => Err(Error::from(err)),
        }
    }

    /// Create a `Response` which redirects to the specified URL with a custom status_code
    pub fn redirect_with_status(url: url::Url, status_code: u16) -> Result<Self> {
        if !(300..=399).contains(&status_code) {
            return Err(Error::Internal(
                "redirect status codes must be in the 300-399 range! Please checkout https://developer.mozilla.org/en-US/docs/Web/HTTP/Status#redirection_messages for more".into(),
            ));
        }
        match web_sys::Response::redirect_with_status(url.as_str(), status_code) {
            Ok(edge_response) => Ok(Response::from(edge_response)),
            Err(err) => Err(Error::from(err)),
        }
    }

    /// Get the HTTP Status code of this `Response`.
    pub fn status_code(&self) -> u16 {
        self.init.status_code
    }

    /// Access this response's body
    pub fn body(&self) -> &ResponseBody {
        self.body.get_or_init(
            || match self.edge_response.as_ref().and_then(|res| res.body()) {
                Some(stream) => ResponseBody::Stream(stream),
                None => ResponseBody::Empty,
            },
        )
    }

    /// Access this response's body as plaintext.
    pub async fn text(&mut self) -> Result<String> {
        match self.body.get() {
            Some(ResponseBody::Body(bytes)) => {
                Ok(String::from_utf8(bytes.clone()).map_err(|e| Error::from(e.to_string()))?)
            }
            Some(ResponseBody::Empty) => Ok(String::new()),
            _ => {
                let bytes = self.bytes().await?;
                String::from_utf8(bytes).map_err(|e| Error::RustError(e.to_string()))
            }
        }
    }

    /// Access this response's body encoded as JSON.
    pub async fn json<B: DeserializeOwned>(&mut self) -> Result<B> {
        if let Some(ResponseBody::Body(bytes)) = self.body.get() {
            return serde_json::from_slice(bytes).map_err(Error::from);
        }
        serde_json::from_slice(&self.bytes().await?).map_err(Error::from)
    }

    /// Access this response's body encoded as raw bytes.
    pub async fn bytes(&mut self) -> Result<Vec<u8>> {
        if self.edge_body_available {
            self.edge_body_available = false;
            if let Some(edge_resp) = self.edge_response.as_ref() {
                let promise = edge_resp.array_buffer()?;
                // Calling `arrayBuffer()` immediately locks/disturbs the JS Response body;
                // mark the cached body as empty so subsequent `.body()`, `.stream()`,
                // `.into_parts()`, or `.cloned()` calls do not expose a disturbed stream.
                self.body = OnceCell::from(ResponseBody::Empty);
                let ab = JsFuture::from(promise).await?;
                return Ok(Uint8Array::new(&ab).to_vec());
            }
        }
        match self.body() {
            ResponseBody::Body(bytes) => Ok(bytes.clone()),
            ResponseBody::Empty => Ok(Vec::new()),
            ResponseBody::Stream(_) => {
                self.stream()?
                    .try_fold(Vec::new(), |mut bytes, mut chunk| async move {
                        bytes.append(&mut chunk);
                        Ok(bytes)
                    })
                    .await
            }
        }
    }

    /// Access this response's body as a [`Stream`](futures::stream::Stream) of bytes.
    pub fn stream(&mut self) -> Result<ByteStream> {
        self.edge_body_available = false;
        let stream = match self.body() {
            ResponseBody::Stream(edge_request) => edge_request.clone(),
            _ => return Err(Error::RustError("body is not streamable".into())),
        };

        let stream = wasm_streams::ReadableStream::from_raw(stream.dyn_into().unwrap());

        Ok(ByteStream {
            inner: stream.into_stream(),
        })
    }

    // Get the WebSocket returned by the the server.
    pub fn websocket(self) -> Option<WebSocket> {
        if self.websocket_loaded {
            self.init.websocket
        } else {
            self.edge_response
                .and_then(|res| res.websocket().map(Into::into))
        }
    }

    /// Set this response's `Headers`.
    pub fn with_headers(mut self, headers: Headers) -> Self {
        self.init = self.init.with_headers(headers);
        self.headers_loaded = true;
        self
    }

    /// Set this response's status code.
    /// The Workers platform will reject HTTP status codes outside the range of 200..599 inclusive,
    /// and will throw a JavaScript `RangeError`, returning a response with an HTTP 500 status code.
    pub fn with_status(mut self, status_code: u16) -> Self {
        self.init = self.init.with_status(status_code);
        self
    }

    /// Sets this response's cors headers from the `Cors` struct.
    /// Example usage:
    /// ```
    /// use worker::*;
    /// fn fetch() -> worker::Result<Response> {
    ///     let cors = Cors::default();
    ///     Response::empty()?
    ///         .with_cors(&cors)
    /// }
    /// ```
    pub fn with_cors(mut self, cors: &Cors) -> Result<Self> {
        self.materialize_edge_headers();
        self.init = self.init.with_cors(cors)?;
        self.headers_loaded = true;
        Ok(self)
    }

    /// Sets this response's `webSocket` option.
    /// This will require a status code 101 to work.
    pub fn with_websocket(mut self, websocket: Option<WebSocket>) -> Self {
        self.init.websocket = websocket;
        self.websocket_loaded = true;
        self
    }

    /// Read the `encode_body` configuration for this `Response`.
    pub fn encode_body(&self) -> &EncodeBody {
        &self.init.encode_body
    }

    /// Set this response's `encodeBody` option.
    /// In most cases this is not needed, but it can be set to "manual" to
    /// return already compressed data to the user without re-compression.
    pub fn with_encode_body(mut self, encode_body: EncodeBody) -> Self {
        self.init.encode_body = encode_body;
        self
    }

    /// Read the `cf` information for this `Response`.
    pub fn cf<T: serde::de::DeserializeOwned>(&self) -> Result<Option<T>> {
        let cf = if self.cf_loaded {
            self.init.cf.clone()
        } else {
            self.edge_response.as_ref().and_then(|res| res.cf())
        };
        cf.map(|cf| serde_wasm_bindgen::from_value(cf.unchecked_into()))
            .transpose()
            .map_err(Error::SerdeWasmBindgenError)
    }

    /// Set this response's `cf` options. This is used by consumers of the `Response` for
    /// informational purposes and has no impact on Workers behavior.
    pub fn with_cf<T: serde::Serialize>(mut self, cf: Option<T>) -> Result<Self> {
        match cf {
            Some(cf) => self.init = self.init.with_cf(cf)?,
            None => self.init.cf = None,
        }
        self.cf_loaded = true;
        Ok(self)
    }

    /// Read the `Headers` on this response.
    pub fn headers(&self) -> &Headers {
        if !self.headers_loaded {
            if let Some(edge_resp) = self.edge_response.as_ref() {
                return self
                    .init
                    .headers
                    .get_or_init(|| Headers(edge_resp.headers()));
            }
        }
        self.init.headers()
    }

    /// Get a mutable reference to the `Headers` on this response.
    pub fn headers_mut(&mut self) -> &mut Headers {
        self.materialize_edge_headers();
        self.init.headers_mut()
    }

    fn materialize_edge_headers(&mut self) {
        if !self.headers_loaded {
            if let Some(edge_resp) = self.edge_response.as_ref() {
                let _ = self
                    .init
                    .headers
                    .get_or_init(|| Headers(edge_resp.headers()));
            }
            self.headers_loaded = true;
        }
    }

    fn materialize_edge_metadata(&mut self) {
        self.materialize_edge_headers();
        if let Some(edge_resp) = self.edge_response.as_ref() {
            if !self.websocket_loaded {
                self.init.websocket = edge_resp.websocket().map(Into::into);
                self.websocket_loaded = true;
            }
            if !self.cf_loaded {
                self.init.cf = edge_resp.cf();
                self.cf_loaded = true;
            }
        }
    }

    /// Split the response into `ResponseBuilder` and `ResponseBody` so that it
    /// can be modified.
    pub fn into_parts(mut self) -> (ResponseBuilder, ResponseBody) {
        self.materialize_edge_metadata();
        let init = self.init;
        let body = if let Some(body) = self.body.into_inner() {
            body
        } else {
            match self.edge_response.as_ref().and_then(|res| res.body()) {
                Some(stream) => ResponseBody::Stream(stream),
                None => ResponseBody::Empty,
            }
        };
        (init, body)
    }

    /// Clones the response so it can be used multiple times.
    pub fn cloned(&mut self) -> Result<Self> {
        self.materialize_edge_metadata();
        if self.init.websocket.is_some() {
            return Err(Error::RustError("WebSockets cannot be cloned".into()));
        }

        let edge = web_sys::Response::from(&*self);
        let cloned = edge.clone()?;

        // Cloning a response might modify its body as it might need to tee the stream, so we'll
        // need to update it and detach any original edge response handle.
        self.edge_response = None;
        self.edge_body_available = false;
        self.body = OnceCell::from(match edge.body() {
            Some(stream) => ResponseBody::Stream(stream),
            None => ResponseBody::Empty,
        });

        let clone: Response = cloned.into();

        Ok(clone.with_encode_body(*self.encode_body()))
    }
}

#[test]
fn no_using_invalid_error_status_code() {
    assert!(Response::error("OK", 200).is_err());
    assert!(Response::error("600", 600).is_err());
    assert!(Response::error("399", 399).is_err());
}

#[non_exhaustive]
#[derive(Default, Debug, Clone, Copy)]
/// Control how the body of the response will be encoded by the runtime before
/// it is returned to the user.
pub enum EncodeBody {
    /// Response body will be compressed according to the content-encoding header when transmitting.
    /// This is the default.
    #[default]
    Automatic,
    /// Response body will be returned as-is, allowing to return pre-compressed data.
    /// The matching content-encoding header must be set manually.
    Manual,
}

#[derive(Debug, Clone)]
pub struct ResponseBuilder {
    status_code: u16,
    headers: OnceCell<Headers>,
    default_content_type: Option<&'static str>,
    websocket: Option<WebSocket>,
    encode_body: EncodeBody,
    cf: Option<js_sys::Object>,
}

impl ResponseBuilder {
    pub fn new() -> Self {
        Self {
            status_code: 200,
            headers: OnceCell::new(),
            default_content_type: None,
            websocket: None,
            encode_body: EncodeBody::default(),
            cf: None,
        }
    }

    fn build_default_headers(&self) -> Headers {
        let headers = Headers::new();
        if let Some(ct) = self.default_content_type {
            // Static valid header name and ASCII content-type value cannot fail.
            let _ = headers.set(CONTENT_TYPE, ct);
        }
        headers
    }

    fn headers(&self) -> &Headers {
        self.headers.get_or_init(|| self.build_default_headers())
    }

    fn headers_mut(&mut self) -> &mut Headers {
        let _ = self.headers();
        self.headers.get_mut().unwrap()
    }

    fn into_headers(self) -> Option<Headers> {
        if let Some(headers) = self.headers.into_inner() {
            Some(headers)
        } else {
            self.default_content_type.map(|ct| {
                let headers = Headers::new();
                let _ = headers.set(CONTENT_TYPE, ct);
                headers
            })
        }
    }

    fn set_content_type(&mut self, value: &'static str) -> Result<()> {
        if let Some(headers) = self.headers.get() {
            headers.set(CONTENT_TYPE, value)?;
        } else {
            self.default_content_type = Some(value);
        }
        Ok(())
    }

    /// Set this response's status code.
    /// The Workers platform will reject HTTP status codes outside the range of 200..599 inclusive,
    /// and will throw a JavaScript `RangeError`, returning a response with an HTTP 500 status code.
    pub fn with_status(mut self, status: u16) -> Self {
        self.status_code = status;
        self
    }

    /// Set this response's `Headers`.
    pub fn with_headers(mut self, headers: Headers) -> Self {
        self.headers = OnceCell::from(headers);
        self.default_content_type = None;
        self
    }

    /// Set a single header on this response.
    pub fn with_header(self, key: &str, value: &str) -> Result<Self> {
        self.headers().set(key, value)?;
        Ok(self)
    }

    /// Sets this response's cors headers from the `Cors` struct.
    /// Example usage:
    /// ```
    /// use worker::*;
    /// fn fetch() -> worker::Result<Response> {
    ///     let cors = Cors::default();
    ///     Ok(ResponseBuilder::new()
    ///         .with_cors(&cors)?
    ///         .empty())
    /// }
    /// ```
    pub fn with_cors(mut self, cors: &Cors) -> Result<Self> {
        let mut headers = match self.headers.take() {
            Some(headers) => headers.clone(),
            None => self.build_default_headers(),
        };
        cors.apply_headers(&mut headers)?;
        Ok(self.with_headers(headers))
    }

    /// Sets this response's `webSocket` option.
    /// This will require a status code 101 to work.
    pub fn with_websocket(mut self, websocket: WebSocket) -> Self {
        self.websocket = Some(websocket);
        self
    }

    /// Set this response's `encodeBody` option.
    /// In most cases this is not needed, but it can be set to "manual" to
    /// return already compressed data to the user without re-compression.
    pub fn with_encode_body(mut self, encode_body: EncodeBody) -> Self {
        self.encode_body = encode_body;
        self
    }

    /// Set this response's `cf` options. This is used by consumers of the `Response` for
    /// informational purposes and has no impact on Workers behavior.
    pub fn with_cf<T: serde::Serialize>(self, cf: T) -> Result<Self> {
        let value = serde_wasm_bindgen::to_value(&cf)?;
        if value.is_object() {
            let obj = value.unchecked_into::<js_sys::Object>();
            Ok(self.with_cf_raw(obj))
        } else {
            Err(Error::from("cf must be an object"))
        }
    }

    pub(crate) fn with_cf_raw(mut self, obj: js_sys::Object) -> Self {
        self.cf = Some(obj);
        self
    }

    /// Build a response with a fixed-length body.
    pub fn fixed(self, body: Vec<u8>) -> Response {
        self.body(ResponseBody::Body(body))
    }

    /// Build a response with a stream body.
    pub fn stream(self, stream: ReadableStream) -> Response {
        self.body(ResponseBody::Stream(stream))
    }

    /// Build a response from a [`ResponseBody`].
    pub fn body(self, body: ResponseBody) -> Response {
        Response {
            body: OnceCell::from(body),
            init: self,
            edge_response: None,
            edge_body_available: false,
            headers_loaded: true,
            websocket_loaded: true,
            cf_loaded: true,
        }
    }

    /// Build a response with an empty body.
    pub fn empty(self) -> Response {
        self.body(ResponseBody::Empty)
    }

    /// Create a `Response` using `B` as the body encoded as JSON. Sets the associated
    /// `Content-Type` header for the `Response` as `application/json`.
    pub fn from_json<B: Serialize>(mut self, value: &B) -> Result<Response> {
        if let Ok(data) = serde_json::to_string(value) {
            self.set_content_type("application/json")?;
            Ok(self.fixed(data.into_bytes()))
        } else {
            Err(Error::Json(("Failed to encode data to json".into(), 500)))
        }
    }

    /// Create a `Response` using the body encoded as HTML. Sets the associated `Content-Type`
    /// header for the `Response` as `text/html; charset=utf-8`.
    pub fn from_html(mut self, html: impl AsRef<str>) -> Result<Response> {
        self.set_content_type("text/html; charset=utf-8")?;
        let data = html.as_ref().as_bytes().to_vec();
        Ok(self.fixed(data))
    }

    /// Create a `Response` using unprocessed bytes provided. Sets the associated `Content-Type`
    /// header for the `Response` as `application/octet-stream`.
    pub fn from_bytes(mut self, bytes: Vec<u8>) -> Result<Response> {
        self.set_content_type("application/octet-stream")?;
        Ok(self.fixed(bytes))
    }

    /// Create a `Response` using a [`Stream`](futures::stream::Stream) for the body. Sets a status
    /// code of 200 and an empty set of Headers. Modify the Response with methods such as
    /// `with_status` and `with_headers`.
    pub fn from_stream<S>(self, stream: S) -> Result<Response>
    where
        S: TryStream + 'static,
        S::Ok: Into<Vec<u8>>,
        S::Error: Into<Error>,
    {
        let js_stream = stream
            .map_ok(|item| -> Vec<u8> { item.into() })
            .map_ok(|chunk| Uint8Array::from(chunk.as_slice()).into())
            .map_err(|err| -> crate::Error { err.into() })
            .map_err(|e| JsValue::from(e.to_string()));

        let stream = wasm_streams::ReadableStream::from_stream(js_stream);
        let stream: ReadableStream = stream.into_raw().dyn_into().unwrap();

        Ok(self.stream(stream))
    }

    /// Create a `Response` using unprocessed text provided. Sets the associated `Content-Type`
    /// header for the `Response` as `text/plain; charset=utf-8`.
    pub fn ok(mut self, body: impl Into<String>) -> Result<Response> {
        self.set_content_type("text/plain; charset=utf-8")?;

        Ok(self.fixed(body.into().into_bytes()))
    }

    /// A helper method to send an error message to a client. Will return `Err` if the status code
    /// provided is outside the valid HTTP error range of 400-599.
    pub fn error(self, msg: impl Into<String>, status: u16) -> Result<Response> {
        if !(400..=599).contains(&status) {
            return Err(Error::Internal(
                "error status codes must be in the 400-599 range! see https://developer.mozilla.org/en-US/docs/Web/HTTP/Status for more".into(),
            ));
        }

        Ok(self.with_status(status).fixed(msg.into().into_bytes()))
    }
}

impl From<ResponseBuilder> for web_sys::ResponseInit {
    fn from(init: ResponseBuilder) -> Self {
        let mut edge_init = web_sys::ResponseInit::new();
        edge_init.set_status(init.status_code);
        if let Some(websocket) = &init.websocket {
            edge_init
                .websocket(websocket.as_ref())
                .expect("failed to set websocket");
        }
        if matches!(init.encode_body, EncodeBody::Manual) {
            edge_init
                .encode_body("manual")
                .expect("failed to set encode_body");
        }
        if let Some(cf) = &init.cf {
            edge_init.cf(cf).expect("failed to set cf");
        }
        if let Some(headers) = init.into_headers() {
            edge_init.set_headers(&headers.0);
        }
        edge_init
    }
}

impl From<Response> for web_sys::Response {
    fn from(mut res: Response) -> Self {
        res.materialize_edge_metadata();
        let edge_init: web_sys::ResponseInit = res.init.into();
        let body = if let Some(body) = res.body.into_inner() {
            body
        } else {
            match res.edge_response.as_ref().and_then(|edge| edge.body()) {
                Some(stream) => ResponseBody::Stream(stream),
                None => ResponseBody::Empty,
            }
        };
        match body {
            ResponseBody::Body(bytes) => {
                // SAFETY: `edge_init` was already constructed above so no Wasm allocations
                // (which could grow linear memory and detach the view) occur while `view` is
                // live. `bytes` outlives `view`, and `new Response(...)` copies the buffer
                // synchronously without re-entering Wasm.
                let view = unsafe { Uint8Array::view(&bytes) };
                web_sys::Response::new_with_opt_buffer_source_and_init(Some(&view), &edge_init)
                    .unwrap()
            }
            ResponseBody::Stream(stream) => {
                web_sys::Response::new_with_opt_readable_stream_and_init(Some(&stream), &edge_init)
                    .unwrap()
            }
            ResponseBody::Empty => {
                web_sys::Response::new_with_opt_str_and_init(None, &edge_init).unwrap()
            }
        }
    }
}

impl From<&Response> for web_sys::Response {
    fn from(res: &Response) -> Self {
        let mut init = res.init.clone();
        if let Some(edge_resp) = res.edge_response.as_ref() {
            if !res.headers_loaded && init.headers.get().is_none() {
                let _ = init.headers.set(Headers(edge_resp.headers()));
            }
            if !res.websocket_loaded {
                init.websocket = edge_resp.websocket().map(Into::into);
            }
            if !res.cf_loaded {
                init.cf = edge_resp.cf();
            }
        }
        let edge_init: web_sys::ResponseInit = init.into();
        match res.body() {
            ResponseBody::Body(bytes) => {
                // SAFETY: `edge_init` was already constructed above so no Wasm allocations
                // (which could grow linear memory and detach the view) occur while `view` is
                // live. `bytes` outlives `view`, and `new Response(...)` copies the buffer
                // synchronously without re-entering Wasm.
                let view = unsafe { Uint8Array::view(bytes) };
                web_sys::Response::new_with_opt_buffer_source_and_init(Some(&view), &edge_init)
                    .unwrap()
            }
            ResponseBody::Stream(stream) => {
                web_sys::Response::new_with_opt_readable_stream_and_init(Some(stream), &edge_init)
                    .unwrap()
            }
            ResponseBody::Empty => {
                web_sys::Response::new_with_opt_str_and_init(None, &edge_init).unwrap()
            }
        }
    }
}

impl From<web_sys::Response> for Response {
    fn from(res: web_sys::Response) -> Self {
        let builder = ResponseBuilder {
            status_code: res.status(),
            headers: OnceCell::new(),
            default_content_type: None,
            websocket: None,
            encode_body: EncodeBody::Automatic,
            cf: None,
        };
        Response {
            body: OnceCell::new(),
            init: builder,
            edge_response: Some(res),
            edge_body_available: true,
            headers_loaded: false,
            websocket_loaded: false,
            cf_loaded: false,
        }
    }
}

/// A trait used to represent any viable Response type that can be used in the Worker.
/// The only requirement is that it be convertible to a web_sys::Response.
pub trait IntoResponse {
    fn into_raw(
        self,
    ) -> std::result::Result<web_sys::Response, impl Into<Box<dyn std::error::Error>>>;
}

impl IntoResponse for web_sys::Response {
    fn into_raw(
        self,
    ) -> std::result::Result<web_sys::Response, impl Into<Box<dyn std::error::Error>>> {
        Ok::<web_sys::Response, Error>(self)
    }
}

impl IntoResponse for Response {
    fn into_raw(
        self,
    ) -> std::result::Result<web_sys::Response, impl Into<Box<dyn std::error::Error>>> {
        Ok::<web_sys::Response, Error>(self.into())
    }
}

#[cfg(feature = "http")]
impl<B> IntoResponse for http::Response<B>
where
    B: http_body::Body<Data = Bytes> + 'static,
{
    fn into_raw(
        self,
    ) -> std::result::Result<web_sys::Response, impl Into<Box<dyn std::error::Error>>> {
        crate::http::response::to_wasm(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::future::Future;
    use std::pin::Pin;
    use std::task::{Context, Poll, Waker};

    fn poll_ready<F: Future>(fut: F) -> F::Output {
        let mut fut = Box::pin(fut);
        let waker = Waker::noop();
        let mut cx = Context::from_waker(waker);
        match Pin::as_mut(&mut fut).poll(&mut cx) {
            Poll::Ready(out) => out,
            Poll::Pending => panic!("expected future to resolve immediately"),
        }
    }

    #[test]
    fn lazy_headers_avoid_eager_allocation() {
        let resp = Response::from_bytes(vec![1, 2, 3]).unwrap();
        assert!(resp.init.headers.get().is_none());
        assert_eq!(
            resp.init.default_content_type,
            Some("application/octet-stream")
        );

        let resp = Response::ok("hello").unwrap();
        assert!(resp.init.headers.get().is_none());
        assert_eq!(
            resp.init.default_content_type,
            Some("text/plain; charset=utf-8")
        );

        let resp = Response::from_html("<p>hi</p>").unwrap();
        assert!(resp.init.headers.get().is_none());
        assert_eq!(
            resp.init.default_content_type,
            Some("text/html; charset=utf-8")
        );

        let resp = Response::from_json(&serde_json::json!({"a": 1})).unwrap();
        assert!(resp.init.headers.get().is_none());
        assert_eq!(resp.init.default_content_type, Some("application/json"));

        let resp = Response::empty().unwrap();
        assert!(resp.init.headers.get().is_none());
        assert_eq!(resp.init.default_content_type, None);

        let resp = Response::error("bad request", 400).unwrap();
        assert!(resp.init.headers.get().is_none());
        assert_eq!(resp.init.default_content_type, None);
        assert_eq!(resp.status_code(), 400);

        let (builder, _) = Response::from_bytes(vec![42]).unwrap().into_parts();
        let cloned_builder = builder.clone();
        assert!(cloned_builder.headers.get().is_none());
        assert_eq!(
            cloned_builder.default_content_type,
            Some("application/octet-stream")
        );
    }

    #[test]
    fn response_json_and_bytes_from_memory_and_empty() {
        #[derive(Debug, PartialEq, serde::Serialize, serde::Deserialize)]
        struct Payload {
            hello: String,
            count: u32,
        }

        let expected = Payload {
            hello: "world".into(),
            count: 7,
        };
        let mut resp = Response::from_json(&expected).unwrap();
        assert_eq!(poll_ready(resp.json::<Payload>()).unwrap(), expected);
        assert_eq!(
            poll_ready(resp.bytes()).unwrap(),
            serde_json::to_vec(&expected).unwrap()
        );
        assert_eq!(
            poll_ready(resp.text()).unwrap(),
            serde_json::to_string(&expected).unwrap()
        );

        let mut empty = Response::empty().unwrap();
        assert!(poll_ready(empty.bytes()).unwrap().is_empty());
        assert!(poll_ready(empty.text()).unwrap().is_empty());
        assert!(matches!(
            poll_ready(empty.json::<Payload>()),
            Err(Error::SerdeJsonError(_))
        ));

        let mut invalid = Response::from_bytes(b"not json".to_vec()).unwrap();
        assert!(matches!(
            poll_ready(invalid.json::<Payload>()),
            Err(Error::SerdeJsonError(_))
        ));
    }
}
