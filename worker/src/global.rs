use std::ops::Deref;

use js_sys::futures::JsFuture;
use wasm_bindgen::JsCast;

use crate::{request::Request, response::Response, AbortSignal, Result};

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
