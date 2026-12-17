use crate::http::body::Body;
use crate::Cf;
use crate::Result;
use crate::{http::redirect::RequestRedirect, AbortSignal};
use worker_sys::ext::RequestExt;

use crate::http::body::BodyStream;
use crate::http::header::web_sys_headers_from_header_map;
use crate::packed_ffi::{request_meta_packed, unpack_request_meta};
use bytes::Bytes;
use http::header::{HeaderName, HeaderValue};

fn version_from_string(version: &str) -> http::Version {
    match version {
        "HTTP/0.9" => http::Version::HTTP_09,
        "HTTP/1.0" => http::Version::HTTP_10,
        "HTTP/1.1" => http::Version::HTTP_11,
        "HTTP/2" => http::Version::HTTP_2,
        "HTTP/3" => http::Version::HTTP_3,
        _ => unreachable!("no other versions exist"),
    }
}

/// **Requires** `http` feature. Convert [`web_sys::Request`](web_sys::Request)
/// to [`worker::HttpRequest`](crate::HttpRequest)
pub fn from_wasm(req: web_sys::Request) -> Result<http::Request<Body>> {
    let packed = request_meta_packed(&req);
    let (method, url, headers_iter) = unpack_request_meta(&packed);
    let mut builder = http::request::Builder::new()
        .uri(url)
        .extension(AbortSignal::from(req.signal()))
        .extension(RequestRedirect::from(req.redirect()))
        .method(method);

    if let Some(headers) = builder.headers_mut() {
        for (key, value) in headers_iter {
            headers.append(
                HeaderName::from_bytes(key.as_bytes())?,
                HeaderValue::from_bytes(value.as_bytes())?,
            );
        }
    }

    if let Some(cf) = req.cf() {
        builder = builder
            .version(version_from_string(
                &cf.http_protocol()
                    .unwrap_or_else(|_| String::from("HTTP/1.1")),
            ))
            .extension(Cf::new(cf));
    }

    Ok(if let Some(body) = req.body() {
        builder.body(Body::new(body))?
    } else {
        builder.body(Body::empty())?
    })
}

/// **Requires** `http` feature. Convert [`http::Request`](http::Request)
/// to [`web_sys::Request`](web_sys::Request)
pub fn to_wasm<B: http_body::Body<Data = Bytes> + 'static>(
    mut req: http::Request<B>,
) -> Result<web_sys::Request> {
    let init = web_sys::RequestInit::new();
    init.set_method(req.method().as_str());
    let headers = web_sys_headers_from_header_map(req.headers())?;
    init.set_headers(headers.as_ref());
    let uri = req.uri().to_string();

    let signal = req.extensions_mut().remove::<AbortSignal>();
    init.set_signal(signal.as_ref().map(|s| s.inner()));

    if let Some(redirect) = req.extensions_mut().remove::<RequestRedirect>() {
        init.set_redirect(redirect.into());
    }

    if let Some(cf) = req.extensions_mut().remove::<Cf>() {
        // TODO: this should be handled in worker-sys
        let r = ::js_sys::Reflect::set(
            init.as_ref(),
            &wasm_bindgen::JsValue::from("cf"),
            &wasm_bindgen::JsValue::from(cf.inner()),
        );
        debug_assert!(
            r.is_ok(),
            "setting properties should never fail on our dictionary objects"
        );
        let _ = r;
    }

    let body = req.into_body();
    if !body.is_end_stream() {
        let readable_stream =
            wasm_streams::ReadableStream::from_stream(BodyStream::new(body)).into_raw();
        init.set_body(readable_stream.as_ref());
    }

    Ok(web_sys::Request::new_with_str_and_init(&uri, &init)?)
}
