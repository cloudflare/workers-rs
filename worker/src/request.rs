use std::cell::OnceCell;
use std::convert::TryFrom;

use crate::{
    cf::Cf, error::Error, headers::Headers, http::Method, AbortSignal, ByteStream, FormData,
    RequestInit, Result,
};

use js_sys::futures::JsFuture;
use serde::de::DeserializeOwned;
#[cfg(test)]
use std::borrow::Cow;
#[cfg(test)]
use url::form_urlencoded::Parse;
use url::Url;
use wasm_bindgen::JsCast;
use worker_sys::ext::RequestExt;

/// A [Request](https://developer.mozilla.org/en-US/docs/Web/API/Request) representation for
/// handling incoming and creating outbound HTTP requests.
pub struct Request {
    method: OnceCell<Method>,
    path: OnceCell<String>,
    headers: OnceCell<Headers>,
    cf: OnceCell<Option<Cf>>,
    edge_request: web_sys::Request,
    body_used: bool,
    immutable: bool,
}

impl std::fmt::Debug for Request {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Request")
            .field("method", self.method_ref())
            .field("path", self.path_ref())
            .field("headers", self.headers())
            .field("cf", &self.cf())
            .field("edge_request", &self.edge_request)
            .field("body_used", &self.body_used)
            .field("immutable", &self.immutable)
            .finish()
    }
}

// SAFETY: Workers run in a single-threaded wasm32 isolate, so `Request` (including its
// lazy `OnceCell` caches and JS handles) is never accessed concurrently across threads.
unsafe impl Send for Request {}
unsafe impl Sync for Request {}

#[cfg(feature = "http")]
impl<B: http_body::Body<Data = bytes::Bytes> + 'static> TryFrom<http::Request<B>> for Request {
    type Error = crate::Error;
    fn try_from(req: http::Request<B>) -> Result<Self> {
        let web_request: web_sys::Request = crate::http::request::to_wasm(req)?;
        Ok(Request::from(web_request))
    }
}

#[cfg(feature = "http")]
impl TryFrom<Request> for crate::HttpRequest {
    type Error = crate::Error;
    fn try_from(req: Request) -> Result<Self> {
        crate::http::request::from_wasm(req.edge_request)
    }
}

impl From<web_sys::Request> for Request {
    fn from(req: web_sys::Request) -> Self {
        Self {
            method: OnceCell::new(),
            path: OnceCell::new(),
            headers: OnceCell::new(),
            cf: OnceCell::new(),
            edge_request: req,
            body_used: false,
            immutable: true,
        }
    }
}

/// Parses an HTTP method string into a [`Method`] without allocating an uppercased copy.
fn method_from_str(m: &str) -> Method {
    match m {
        "GET" => Method::Get,
        "POST" => Method::Post,
        "HEAD" => Method::Head,
        "PUT" => Method::Put,
        "PATCH" => Method::Patch,
        "DELETE" => Method::Delete,
        "OPTIONS" => Method::Options,
        "CONNECT" => Method::Connect,
        "TRACE" => Method::Trace,
        "REPORT" => Method::Report,
        _ if m.eq_ignore_ascii_case("HEAD") => Method::Head,
        _ if m.eq_ignore_ascii_case("POST") => Method::Post,
        _ if m.eq_ignore_ascii_case("PUT") => Method::Put,
        _ if m.eq_ignore_ascii_case("PATCH") => Method::Patch,
        _ if m.eq_ignore_ascii_case("DELETE") => Method::Delete,
        _ if m.eq_ignore_ascii_case("OPTIONS") => Method::Options,
        _ if m.eq_ignore_ascii_case("CONNECT") => Method::Connect,
        _ if m.eq_ignore_ascii_case("TRACE") => Method::Trace,
        _ if m.eq_ignore_ascii_case("REPORT") => Method::Report,
        _ => Method::Get,
    }
}

/// Extracts the path from an already-serialized WHATWG URL, as returned by
/// `web_sys::Request::url()`, without reparsing: special-scheme serialization
/// never emits an empty path, so the first `/` after the host always begins
/// the path, within which `?` and `#` are always percent-encoded.
fn path_from_url(url: &str) -> String {
    let host_start = match url.find("://") {
        Some(i) => i + 3,
        None => {
            let path = &url[..url.find(['?', '#']).unwrap_or(url.len())];
            return if path.starts_with('/') {
                path.to_string()
            } else {
                "/".to_string() + path
            };
        }
    };
    match url[host_start..].find('/') {
        Some(i) => {
            let path = &url[host_start + i..];
            path[..path.find(['?', '#']).unwrap_or(path.len())].to_string()
        }
        None => "/".to_string(),
    }
}

impl TryFrom<Request> for web_sys::Request {
    type Error = Error;
    fn try_from(req: Request) -> Result<Self> {
        req.inner().clone().map_err(Error::from)
    }
}

impl TryFrom<&Request> for web_sys::Request {
    type Error = Error;
    fn try_from(req: &Request) -> Result<Self> {
        req.inner().clone().map_err(Error::from)
    }
}

impl Request {
    /// Construct a new `Request` with an HTTP Method.
    pub fn new(uri: &str, method: Method) -> Result<Self> {
        let edge_request = if method == Method::Get {
            web_sys::Request::new_with_str(uri)
        } else {
            let init = web_sys::RequestInit::new();
            init.set_method(method.as_ref());
            web_sys::Request::new_with_str_and_init(uri, &init)
        }
        .map_err(|e| {
            Error::JsError(
                e.as_string()
                    .unwrap_or_else(|| "invalid URL or method for Request".to_string()),
            )
        })?;

        Ok(Self {
            method: OnceCell::from(method),
            path: OnceCell::new(),
            headers: OnceCell::new(),
            cf: OnceCell::new(),
            edge_request,
            body_used: false,
            immutable: false,
        })
    }

    /// Construct a new `Request` with a `RequestInit` configuration.
    pub fn new_with_init(uri: &str, init: &RequestInit) -> Result<Self> {
        let edge_request =
            web_sys::Request::new_with_str_and_init(uri, &init.into()).map_err(|e| {
                Error::JsError(
                    e.as_string()
                        .unwrap_or_else(|| "invalid URL or options for Request".to_string()),
                )
            })?;

        Ok(Self {
            method: OnceCell::from(init.method.clone()),
            path: OnceCell::new(),
            headers: OnceCell::new(),
            cf: OnceCell::new(),
            edge_request,
            body_used: false,
            immutable: false,
        })
    }

    /// Access this request's body encoded as JSON.
    pub async fn json<B: DeserializeOwned>(&mut self) -> Result<B> {
        if !self.body_used {
            self.body_used = true;
            return JsFuture::from(self.edge_request.json()?)
                .await
                .map_err(|e| {
                    Error::JsError(
                        e.as_string()
                            .unwrap_or_else(|| "failed to get JSON for body value".into()),
                    )
                })
                .and_then(|val| serde_wasm_bindgen::from_value(val).map_err(Error::from));
        }

        Err(Error::BodyUsed)
    }

    /// Access this request's body as plaintext.
    pub async fn text(&mut self) -> Result<String> {
        if !self.body_used {
            self.body_used = true;
            return JsFuture::from(self.edge_request.text()?)
                .await
                .map(|val| val.as_string().unwrap())
                .map_err(|e| {
                    Error::JsError(
                        e.as_string()
                            .unwrap_or_else(|| "failed to get text for body value".into()),
                    )
                });
        }

        Err(Error::BodyUsed)
    }

    /// Access this request's body as raw bytes.
    pub async fn bytes(&mut self) -> Result<Vec<u8>> {
        if !self.body_used {
            self.body_used = true;
            return JsFuture::from(self.edge_request.array_buffer()?)
                .await
                .map(|val| js_sys::Uint8Array::new(&val).to_vec())
                .map_err(|e| {
                    Error::JsError(
                        e.as_string()
                            .unwrap_or_else(|| "failed to read array buffer from request".into()),
                    )
                });
        }

        Err(Error::BodyUsed)
    }

    /// Access this request's body as a form-encoded payload and pull out fields and files.
    pub async fn form_data(&mut self) -> Result<FormData> {
        if !self.body_used {
            self.body_used = true;
            return JsFuture::from(self.edge_request.form_data()?)
                .await
                .map(|val| val.into())
                .map_err(|e| {
                    Error::JsError(
                        e.as_string()
                            .unwrap_or_else(|| "failed to get form data from request".into()),
                    )
                });
        }

        Err(Error::BodyUsed)
    }

    /// Access this request's body as a [`Stream`](futures::stream::Stream) of bytes.
    pub fn stream(&mut self) -> Result<ByteStream> {
        if self.body_used {
            return Err(Error::BodyUsed);
        }

        self.body_used = true;

        let stream = self
            .edge_request
            .body()
            .ok_or_else(|| Error::RustError("no body for request".into()))?;

        let stream = wasm_streams::ReadableStream::from_raw(stream.dyn_into().unwrap());
        Ok(ByteStream {
            inner: stream.into_stream(),
        })
    }

    /// Get the `Headers` for this request.
    pub fn headers(&self) -> &Headers {
        self.headers
            .get_or_init(|| Headers(self.edge_request.headers()))
    }

    /// Get a mutable reference to this request's `Headers`.
    /// **Note:** they can only be modified if the request was created from scratch or cloned.
    pub fn headers_mut(&mut self) -> Result<&mut Headers> {
        if self.immutable {
            return Err(Error::JsError(
                "Cannot get a mutable reference to an immutable headers object.".into(),
            ));
        }
        self.headers
            .get_or_init(|| Headers(self.edge_request.headers()));
        Ok(self.headers.get_mut().unwrap())
    }

    /// Access this request's Cloudflare-specific properties.
    ///
    /// # Note
    ///
    /// Request objects constructed by the user and not the runtime will not have a [Cf] associated.
    ///
    /// See [workerd#825](https://github.com/cloudflare/workerd/issues/825)
    pub fn cf(&self) -> Option<&Cf> {
        self.cf
            .get_or_init(|| self.edge_request.cf().map(Into::into))
            .as_ref()
    }

    fn method_ref(&self) -> &Method {
        self.method
            .get_or_init(|| method_from_str(&self.edge_request.method()))
    }

    /// The HTTP Method associated with this `Request`.
    pub fn method(&self) -> Method {
        self.method_ref().clone()
    }

    fn path_ref(&self) -> &String {
        self.path
            .get_or_init(|| path_from_url(&self.edge_request.url()))
    }

    /// The URL Path of this `Request`.
    pub fn path(&self) -> String {
        self.path_ref().clone()
    }

    /// Get a mutable reference to this request's path.
    /// **Note:** they can only be modified if the request was created from scratch or cloned.
    pub fn path_mut(&mut self) -> Result<&mut String> {
        if self.immutable {
            return Err(Error::JsError(
                "Cannot get a mutable reference to an immutable path.".into(),
            ));
        }
        self.path
            .get_or_init(|| path_from_url(&self.edge_request.url()));
        Ok(self.path.get_mut().unwrap())
    }

    /// The parsed [`url::Url`] of this `Request`.
    pub fn url(&self) -> Result<Url> {
        let url = self.edge_request.url();
        url.parse()
            .map_err(|e| Error::RustError(format!("failed to parse Url from {e}: {url}")))
    }

    /// The raw URL string of this `Request`, without parsing it into a [`url::Url`].
    pub fn url_str(&self) -> String {
        self.edge_request.url()
    }

    /// The [`AbortSignal`] of this `Request`. For an incoming request it is aborted when the
    /// client disconnects before the response is complete, so long-running work can stop or
    /// clean up.
    ///
    /// Incoming requests need the [`enable_request_signal`] compatibility flag; without it the
    /// signal is never aborted. Passing it on to a subrequest, for example with
    /// [`Fetch::send_with_signal`](crate::Fetch::send_with_signal), also needs the
    /// `request_signal_passthrough` flag; without it the subrequest ignores the signal.
    ///
    /// [`enable_request_signal`]: https://developers.cloudflare.com/workers/configuration/compatibility-flags/#enable-requestsignal-for-incoming-requests
    pub fn signal(&self) -> AbortSignal {
        self.edge_request.signal().into()
    }

    /// Deserialize the url query
    pub fn query<Q: DeserializeOwned>(&self) -> Result<Q> {
        let url = self.url()?;
        let pairs = url.query_pairs();
        let deserializer = serde_urlencoded::Deserializer::new(pairs);

        Q::deserialize(deserializer).map_err(Error::from)
    }

    #[allow(clippy::should_implement_trait)]
    pub fn clone(&self) -> Result<Self> {
        self.edge_request
            .clone()
            .map(|req| req.into())
            .map_err(Error::from)
    }

    pub fn clone_mut(&self) -> Result<Self> {
        let mut req: Request = web_sys::Request::new_with_request(&self.edge_request)?.into();
        req.immutable = false;
        Ok(req)
    }

    pub fn inner(&self) -> &web_sys::Request {
        &self.edge_request
    }
}

#[cfg(test)]
pub struct ParamIter<'a> {
    inner: Parse<'a>,
    key: &'a str,
}

#[cfg(test)]
impl<'a> Iterator for ParamIter<'a> {
    type Item = Cow<'a, str>;

    fn next(&mut self) -> Option<Self::Item> {
        let key = self.key;
        Some(self.inner.find(|(k, _)| k == key)?.1)
    }
}

/// A trait used to represent any viable Request type that can be used in the Worker.
/// The only requirement is that it be convertible from a web_sys::Request.
pub trait FromRequest: std::marker::Sized {
    fn from_raw(
        request: web_sys::Request,
    ) -> std::result::Result<Self, impl Into<Box<dyn std::error::Error>>>;
}

impl FromRequest for web_sys::Request {
    fn from_raw(
        request: web_sys::Request,
    ) -> std::result::Result<Self, impl Into<Box<dyn std::error::Error>>> {
        Ok::<web_sys::Request, Error>(request)
    }
}

impl FromRequest for Request {
    fn from_raw(
        request: web_sys::Request,
    ) -> std::result::Result<Self, impl Into<Box<dyn std::error::Error>>> {
        Ok::<Request, Error>(request.into())
    }
}

#[cfg(feature = "http")]
impl FromRequest for crate::HttpRequest {
    fn from_raw(
        request: web_sys::Request,
    ) -> std::result::Result<Self, impl Into<Box<dyn std::error::Error>>> {
        crate::http::request::from_wasm(request)
    }
}

#[cfg(test)]
mod test {
    use super::*;

    #[test]
    fn path_from_url_matches_url_parse() {
        for (url, path) in [
            ("https://example.com/", "/"),
            ("https://example.com/foo/bar", "/foo/bar"),
            ("https://example.com/foo?a=1&b=/x", "/foo"),
            ("https://example.com/foo#/frag?x", "/foo"),
            ("https://example.com:8080/foo", "/foo"),
            ("https://example.com/a%3F%23%2Fb?c", "/a%3F%23%2Fb"),
            ("https://example.com?query", "/"),
            ("https://example.com#frag", "/"),
        ] {
            assert_eq!(path_from_url(url), path, "{url}");
            assert_eq!(
                Url::parse(url).unwrap().path(),
                path,
                "url crate disagrees for {url}"
            );
        }
        // non-absolute fallbacks retain prior behavior
        assert_eq!(path_from_url("/already/a/path"), "/already/a/path");
        assert_eq!(path_from_url("no-scheme"), "/no-scheme");
    }

    #[test]
    fn path_from_url_strips_query_and_fragment() {
        assert_eq!(path_from_url("https://example.com/a/b?x=1#y"), "/a/b");
        assert_eq!(path_from_url("https://example.com"), "/");
        assert_eq!(path_from_url("foo?bar=1"), "/foo");
        assert_eq!(path_from_url("/foo/bar#frag"), "/foo/bar");
        assert_eq!(path_from_url("?only=query"), "/");
    }

    #[test]
    fn method_from_str_matches_method_from_string() {
        for input in [
            "GET", "get", "Get", "HEAD", "head", "POST", "post", "Post", "PUT", "put", "PATCH",
            "patch", "DELETE", "delete", "OPTIONS", "options", "CONNECT", "connect", "TRACE",
            "trace", "REPORT", "report", "UNKNOWN", "",
        ] {
            assert_eq!(
                method_from_str(input),
                Method::from(input.to_string()),
                "mismatch for {input:?}"
            );
        }
    }

    /// Used to add additional helper functions to url::Url
    pub trait UrlExt {
        /// Given a query parameter, returns the value of the first occurrence of that parameter if it
        /// exists
        fn param<'a>(&'a self, key: &'a str) -> Option<Cow<'a, str>> {
            self.param_iter(key).next()
        }
        /// Given a query parameter, returns an Iterator of values for that parameter in the url's
        /// query string
        fn param_iter<'a>(&'a self, key: &'a str) -> ParamIter<'a>;
    }

    impl UrlExt for Url {
        fn param_iter<'a>(&'a self, key: &'a str) -> ParamIter<'a> {
            ParamIter {
                inner: self.query_pairs(),
                key,
            }
        }
    }

    #[test]
    fn url_param_works() {
        let url = Url::parse("https://example.com/foo.html?a=foo&b=bar&a=baz").unwrap();
        assert_eq!(url.param("a").as_deref(), Some("foo"));
        assert_eq!(url.param("b").as_deref(), Some("bar"));
        assert_eq!(url.param("c").as_deref(), None);
        let mut a_values = url.param_iter("a");
        assert_eq!(a_values.next().as_deref(), Some("foo"));
        assert_eq!(a_values.next().as_deref(), Some("baz"));
        assert_eq!(a_values.next(), None);
    }

    #[test]
    fn clone_mut_works() {
        let req = Request::new(
            "https://example.com/foo.html?a=foo&b=bar&a=baz",
            crate::Method::Get,
        )
        .unwrap();
        assert!(!req.immutable);
        let mut_req = req.clone_mut().unwrap();
        assert!(mut_req.immutable);
    }
}
