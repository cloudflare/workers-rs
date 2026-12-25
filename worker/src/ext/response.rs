use js_sys::{Uint8Array, WeakSet};
use wasm_bindgen::{JsCast, JsStringLike};

use crate::{
    Cors, Error, Headers, HeadersInit, ReadableStream, Response, ResponseInit, ResponseInitBuilder,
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

/// `headers` may hold any `HeadersInit`; `new Headers(init)` normalizes all forms.
fn headers_of(init: &ResponseInit) -> Result<Headers> {
    Ok(match init.headers() {
        Some(HeadersInit::Headers(headers)) => Headers::new_with_headers(&headers)?,
        Some(HeadersInit::Record(record)) => Headers::new_with_record(&record)?,
        Some(HeadersInit::JsValue(pairs)) => Headers::new_with_headers(pairs.unchecked_ref())?,
        None => Headers::default(),
    })
}

thread_local! {
    static OWNED_HEADERS: WeakSet<Headers> = WeakSet::new();
}

impl ResponseInitBuilder {
    /// Hands the headers set so far to `edit` as a `Headers` and resumes the chain.
    /// Only a `Headers` an earlier edit created is edited in place: any other may be
    /// immutable or shared with the caller, so it is copied first.
    fn edit_headers(self, edit: impl FnOnce(&Headers) -> Result<()>) -> Result<Self> {
        let init = self.build();
        match init.headers() {
            Some(HeadersInit::Headers(headers))
                if OWNED_HEADERS.with(|owned| owned.has(&headers)) =>
            {
                edit(&headers)?;
            }
            _ => {
                let headers = headers_of(&init)?;
                edit(&headers)?;
                OWNED_HEADERS.with(|owned| owned.add(&headers));
                init.set_headers_with_headers(&headers);
            }
        }
        Ok(init.into())
    }

    /// Sets `content-type` unless one was already provided.
    pub(crate) fn with_content_type(self, content_type: &str) -> Result<ResponseInit> {
        Ok(self
            .edit_headers(|headers| {
                if !headers.has("content-type")? {
                    headers.set("content-type", content_type)?;
                }
                Ok(())
            })?
            .build())
    }

    /// Sets one header, keeping those set before.
    pub fn header(self, name: impl JsStringLike, value: impl JsStringLike) -> Result<Self> {
        self.edit_headers(|headers| Ok(headers.set(name, value)?))
    }

    /// Applies `cors` to the headers set so far.
    pub fn cors(self, cors: &Cors) -> Result<Self> {
        self.edit_headers(|headers| cors.apply_headers(headers))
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
