//! `Request`: an incoming request read through the core until something needs the JS
//! object.

use std::cell::{Cell, OnceCell};
use std::fmt;

use crate::{bindings, ByteStream, Result};

use super::Headers;

struct Native {
    id: u32,
    method: OnceCell<String>,
    url: OnceCell<String>,
    headers: OnceCell<Headers>,
    body_used: Cell<bool>,
}

/// An HTTP request. One the runtime hands to `#[event(fetch)]` through the core is read
/// natively; one made in Rust, or one that has been used as a JS `Request` (through
/// `Deref` to the generated bindings), is a JS `Request`.
pub struct Request {
    native: Option<Native>,
    js: OnceCell<bindings::Request>,
}

impl Request {
    pub(crate) fn native(id: u32) -> Self {
        Request {
            native: Some(Native {
                id,
                method: OnceCell::new(),
                url: OnceCell::new(),
                headers: OnceCell::new(),
                body_used: Cell::new(false),
            }),
            js: OnceCell::new(),
        }
    }

    /// The live native state, or `None` once the request is a JS object.
    fn live(&self) -> Option<&Native> {
        if self.js.get().is_some() {
            return None;
        }
        self.native.as_ref()
    }

    /// The JS `Request`, made on first use. The core hands over the body as it stands.
    pub fn as_js(&self) -> &bindings::Request {
        self.js.get_or_init(|| {
            let native = self
                .native
                .as_ref()
                .expect("a JS request is set at construction");
            super::materialize_request(native.id)
        })
    }

    pub fn into_js(self) -> bindings::Request {
        Clone::clone(self.as_js())
    }

    pub fn method(&self) -> String {
        match self.live() {
            Some(n) => n.method.get_or_init(|| super::request_method(n.id)).clone(),
            None => self.as_js().method(),
        }
    }

    pub fn url(&self) -> String {
        match self.live() {
            Some(n) => n.url.get_or_init(|| super::request_url(n.id)).clone(),
            None => self.as_js().url(),
        }
    }

    /// The path component of the request URL, without the query or fragment.
    pub fn path(&self) -> String {
        let url = self.url();
        let rest = url.split_once("://").map_or(url.as_str(), |(_, r)| r);
        let path = rest.find('/').map_or("/", |i| &rest[i..]);
        path.split(['?', '#']).next().unwrap_or(path).to_owned()
    }

    pub fn headers(&self) -> Headers {
        match self.live() {
            Some(n) => n
                .headers
                .get_or_init(|| Headers::from_request(n.id))
                .clone(),
            None => self.as_js().headers().into(),
        }
    }

    /// The request body's descriptor, taken at most once.
    fn take_body(&self, n: &Native) -> Option<u32> {
        if n.body_used.replace(true) {
            return None;
        }
        super::request_body(n.id)
    }

    pub fn body_used(&self) -> bool {
        match self.live() {
            Some(n) => n.body_used.get(),
            None => self.as_js().body_used(),
        }
    }

    pub async fn bytes(&self) -> Result<Vec<u8>> {
        match self.live() {
            Some(n) => {
                if n.body_used.get() {
                    return Err(crate::Error::Rust("Body has already been used.".into()));
                }
                match self.take_body(n) {
                    Some(fd) => super::read_all(fd).await,
                    None => Ok(Vec::new()),
                }
            }
            None => Ok(self.as_js().bytes().await?.to_vec()),
        }
    }

    pub async fn text(&self) -> Result<String> {
        match self.live() {
            Some(_) => {
                let bytes = self.bytes().await?;
                Ok(match String::from_utf8(bytes) {
                    Ok(s) => s,
                    Err(e) => String::from_utf8_lossy(e.as_bytes()).into_owned(),
                })
            }
            None => Ok(self.as_js().text().await?),
        }
    }

    /// The body as a byte stream, if there is one.
    pub fn bytes_stream(&self) -> Option<ByteStream> {
        match self.live() {
            Some(n) => self.take_body(n).map(ByteStream::from_fd),
            None => self.as_js().body().map(ByteStream::from),
        }
    }

    pub fn new_with_str(input: impl wasm_bindgen::JsStringLike) -> Result<Request> {
        Ok(bindings::Request::new_with_str(input)?.into())
    }

    pub fn new_with_str_and_init(
        input: impl wasm_bindgen::JsStringLike,
        init: &bindings::RequestInit<bindings::IncomingRequestCfProperties>,
    ) -> Result<Request> {
        Ok(bindings::Request::new_with_str_and_init(input, init)?.into())
    }
}

impl From<bindings::Request> for Request {
    fn from(js: bindings::Request) -> Self {
        let req = Request {
            native: None,
            js: OnceCell::new(),
        };
        let _ = req.js.set(js);
        req
    }
}

impl From<Request> for bindings::Request {
    fn from(req: Request) -> Self {
        req.into_js()
    }
}

impl std::ops::Deref for Request {
    type Target = bindings::Request;

    fn deref(&self) -> &bindings::Request {
        self.as_js()
    }
}

impl Clone for Request {
    fn clone(&self) -> Self {
        Clone::clone(self.as_js()).into()
    }
}

impl fmt::Debug for Request {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.live() {
            Some(n) => f.debug_struct("Request").field("id", &n.id).finish(),
            None => self.as_js().fmt(f),
        }
    }
}
