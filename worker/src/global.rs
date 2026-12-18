use std::ops::Deref;

use js_sys::futures::JsFuture;
use serde::de::DeserializeOwned;
use wasm_bindgen::{JsCast, JsValue};

use crate::{
    error::Error,
    http::Method,
    packed_ffi::{
        fetch_bytes_body, fetch_bytes_js, fetch_bytes_meta, fetch_raw_js, pack_header_slice,
        unpack_entries,
    },
    request::Request,
    response::Response,
    AbortSignal, Result,
};

/// Response returned by [`Fetch::send_bytes`] and [`Fetch::send_bytes_with_init`], containing
/// the HTTP status code, packed response headers, and buffered body bytes collected in a single
/// JS async crossing.
#[derive(Debug)]
pub struct FetchBytesResponse {
    status: u16,
    meta: String,
    headers_offset: usize,
    body: Vec<u8>,
}

impl FetchBytesResponse {
    /// Returns the HTTP status code of the response.
    pub fn status_code(&self) -> u16 {
        self.status
    }

    /// Visits every `(name, value)` response header pair borrowed directly from the packed buffer.
    pub fn for_each_header(&self, mut f: impl FnMut(&str, &str)) {
        for (k, v) in unpack_entries(&self.meta[self.headers_offset..]) {
            f(k, v);
        }
    }

    /// Returns the buffered response body bytes.
    pub fn body(&self) -> &[u8] {
        &self.body
    }

    /// Consumes the response and returns the buffered body bytes.
    pub fn into_body(self) -> Vec<u8> {
        self.body
    }

    /// Returns the buffered response body decoded as UTF-8 text.
    pub fn text(&self) -> Result<&str> {
        std::str::from_utf8(&self.body).map_err(|e| Error::RustError(e.to_string()))
    }

    /// Deserializes the buffered response body as JSON.
    pub fn json<T: DeserializeOwned>(&self) -> Result<T> {
        serde_json::from_slice(&self.body).map_err(Error::from)
    }
}

fn unpack_fetch_bytes_result(res: &JsValue) -> FetchBytesResponse {
    let meta = fetch_bytes_meta(res);
    let body = fetch_bytes_body(res);
    let (status, headers_offset) = match meta.find(':') {
        Some(idx) => (meta[..idx].parse::<u16>().unwrap_or(502), idx + 1),
        None => (502, meta.len()),
    };
    FetchBytesResponse {
        status,
        meta,
        headers_offset,
        body,
    }
}

/// Construct a Fetch call from a URL string or a Request object. Call its `send` method to execute
/// the request.
#[derive(Debug)]
pub enum Fetch {
    Url(url::Url),
    Request(Request),
}

impl Fetch {
    /// Execute a Fetch call and receive a Response.
    pub async fn send(&self) -> Result<Response> {
        match self {
            Fetch::Url(url) => fetch_with_str(url.as_ref(), None).await,
            Fetch::Request(req) => fetch_with_request(req, None).await,
        }
    }

    /// Execute a Fetch call and receive a Response.
    pub async fn send_with_signal(&self, signal: &AbortSignal) -> Result<Response> {
        match self {
            Fetch::Url(url) => fetch_with_str(url.as_ref(), Some(signal)).await,
            Fetch::Request(req) => fetch_with_request(req, Some(signal)).await,
        }
    }

    /// Execute a GET `fetch(url)` and collect its status, headers, and full body bytes in a
    /// single JS async crossing without intermediate `Request`, `Response`, or `Headers` handles.
    pub async fn send_bytes(url: &str) -> Result<FetchBytesResponse> {
        let promise = fetch_bytes_js(url, None, None, None);
        let res = JsFuture::from(promise).await?;
        Ok(unpack_fetch_bytes_result(&res))
    }

    /// Execute a `fetch(url, init)` with an HTTP method, header pairs, and optional body bytes,
    /// collecting status, headers, and full body bytes in a single JS async crossing.
    pub async fn send_bytes_with_init(
        url: &str,
        method: &Method,
        headers: &[(&str, &str)],
        body: Option<&[u8]>,
    ) -> Result<FetchBytesResponse> {
        let method_opt = (*method != Method::Get).then(|| method.as_ref());
        let packed = pack_header_slice(headers);
        let headers_opt = (!packed.is_empty()).then_some(packed.as_str());
        let promise = fetch_bytes_js(url, method_opt, headers_opt, body);
        let res = JsFuture::from(promise).await?;
        Ok(unpack_fetch_bytes_result(&res))
    }

    /// Execute a `fetch(url, init)` with an HTTP method, header pairs, and optional body bytes,
    /// returning a streaming [`Response`] without constructing intermediate `Headers`,
    /// `RequestInit`, or `Request` wrappers.
    pub async fn send_url_with_parts(
        url: &str,
        method: &Method,
        headers: &[(&str, &str)],
        body: Option<&[u8]>,
    ) -> Result<Response> {
        let method_opt = (*method != Method::Get).then(|| method.as_ref());
        let packed = pack_header_slice(headers);
        let headers_opt = (!packed.is_empty()).then_some(packed.as_str());
        let promise = fetch_raw_js(url, method_opt, headers_opt, body)?;
        let resp = JsFuture::from(promise).await?;
        let resp: web_sys::Response = resp.unchecked_into();
        Ok(resp.into())
    }
}

async fn fetch_with_str(url: &str, signal: Option<&AbortSignal>) -> Result<Response> {
    let promise = match signal {
        Some(signal) => {
            let init = web_sys::RequestInit::new();
            init.set_signal(Some(signal.deref()));
            let worker: web_sys::WorkerGlobalScope = js_sys::global().unchecked_into();
            worker.fetch_with_str_and_init(url, &init)
        }
        None => fetch_raw_js(url, None, None, None)?,
    };
    let resp = JsFuture::from(promise).await?;
    let resp: web_sys::Response = resp.unchecked_into();
    Ok(resp.into())
}

async fn fetch_with_request(request: &Request, signal: Option<&AbortSignal>) -> Result<Response> {
    let init = web_sys::RequestInit::new();
    init.set_signal(signal.map(|x| x.deref()));

    let worker: web_sys::WorkerGlobalScope = js_sys::global().unchecked_into();
    let req = request.inner();
    let promise = worker.fetch_with_request_and_init(req, &init);
    let resp = JsFuture::from(promise).await?;
    let edge_response: web_sys::Response = resp.dyn_into()?;
    Ok(edge_response.into())
}
