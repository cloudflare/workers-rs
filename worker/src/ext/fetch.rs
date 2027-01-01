use js_sys::Object;
use wasm_bindgen::convert::Upcast;
use wasm_bindgen::{JsCast, JsValue};

use crate::{
    fetch_with_request, fetch_with_request_and_init, fetch_with_str, fetch_with_str_and_init,
    AbortController, AbortSignal, Request, RequestInit, RequestInitCfProperties, Response, Result,
};

/// A fetch call built from a URL or a `Request`; `send` runs it. A thin convenience
/// over the generated `fetch` / `fetch_with_str` for code written against `worker`.
#[derive(Debug)]
pub enum Fetch {
    Url(String),
    Request(Request),
}

impl Fetch {
    pub async fn send(&self) -> Result<Response> {
        match self {
            Fetch::Url(url) => fetch_with_str(url).await,
            Fetch::Request(req) => fetch_with_request::<wasm_bindgen::JsValue>(req.upcast()).await,
        }
    }

    pub async fn send_with_signal(&self, signal: &AbortSignal) -> Result<Response> {
        let init = RequestInit::<crate::RequestInitCfProperties>::builder_typed()
            .signal(signal)
            .build();
        match self {
            Fetch::Url(url) => fetch_with_str_and_init(url, &init).await,
            Fetch::Request(req) => {
                fetch_with_request_and_init::<wasm_bindgen::JsValue>(req.upcast(), &init).await
            }
        }
    }
}

impl From<String> for Fetch {
    fn from(url: String) -> Self {
        Fetch::Url(url)
    }
}

impl From<&str> for Fetch {
    fn from(url: &str) -> Self {
        Fetch::Url(url.to_owned())
    }
}

impl From<Request> for Fetch {
    fn from(req: Request) -> Self {
        Fetch::Request(req)
    }
}

/// A request made with [`RequestInit::builder()`], whose `cf` type is `Object`.
impl From<Request<JsValue, Object>> for Fetch {
    fn from(req: Request<JsValue, Object>) -> Self {
        Fetch::Request(req.unchecked_into())
    }
}

/// A request made with a `RequestInit<RequestInitCfProperties>`.
impl From<Request<JsValue, RequestInitCfProperties>> for Fetch {
    fn from(req: Request<JsValue, RequestInitCfProperties>) -> Self {
        Fetch::Request(req.unchecked_into())
    }
}

/// [`RequestInit::builder()`] builds a `RequestInit<Object>`, as the `cf` of a
/// `RequestInit` may be either kind of `cf` object, while the global `fetch` takes a
/// `RequestInit<RequestInitCfProperties>`: `fetch_with_str_and_init(url, &init.into())`.
impl From<RequestInit> for RequestInit<RequestInitCfProperties> {
    fn from(init: RequestInit) -> Self {
        init.unchecked_into()
    }
}

#[cfg(feature = "url")]
impl From<url::Url> for Fetch {
    fn from(url: url::Url) -> Self {
        Fetch::Url(url.into())
    }
}

impl Default for AbortController {
    fn default() -> Self {
        Self::new()
    }
}
