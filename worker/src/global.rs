use std::ops::Deref;

use js_sys::futures::JsFuture;
use wasm_bindgen::JsCast;

use crate::{request::Request, response::Response, AbortSignal, RequestInit, Result};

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

    /// Execute a Fetch call directly from a URL string without parsing into [`url::Url`] or
    /// constructing an intermediate [`Request`].
    pub async fn send_url(url: &str) -> Result<Response> {
        fetch_with_str(url, None).await
    }

    /// Execute a Fetch call directly from a URL string and [`RequestInit`] without parsing into
    /// [`url::Url`] or constructing an intermediate [`Request`].
    pub async fn send_url_with_init(url: &str, init: &RequestInit) -> Result<Response> {
        let worker: web_sys::WorkerGlobalScope = js_sys::global().unchecked_into();
        let js_init: web_sys::RequestInit = init.into();
        let promise = worker.fetch_with_str_and_init(url, &js_init);
        let resp = JsFuture::from(promise).await?;
        let resp: web_sys::Response = resp.unchecked_into();
        Ok(resp.into())
    }
}

async fn fetch_with_str(url: &str, signal: Option<&AbortSignal>) -> Result<Response> {
    let worker: web_sys::WorkerGlobalScope = js_sys::global().unchecked_into();
    let promise = match signal {
        Some(signal) => {
            let init = web_sys::RequestInit::new();
            init.set_signal(Some(signal.deref()));
            worker.fetch_with_str_and_init(url, &init)
        }
        None => worker.fetch_with_str(url),
    };
    let resp = JsFuture::from(promise).await?;
    let resp: web_sys::Response = resp.unchecked_into();
    Ok(resp.into())
}

async fn fetch_with_request(request: &Request, signal: Option<&AbortSignal>) -> Result<Response> {
    let worker: web_sys::WorkerGlobalScope = js_sys::global().unchecked_into();
    let req = request.inner();
    let promise = match signal {
        Some(signal) => {
            let init = web_sys::RequestInit::new();
            init.set_signal(Some(signal.deref()));
            worker.fetch_with_request_and_init(req, &init)
        }
        None => worker.fetch_with_request(req),
    };
    let resp = JsFuture::from(promise).await?;
    let edge_response: web_sys::Response = resp.unchecked_into();
    Ok(edge_response.into())
}
