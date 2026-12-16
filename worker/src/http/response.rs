use super::header::{header_map_from_web_sys_headers, web_sys_headers_from_header_map};
use crate::http::body::Body;
use crate::HttpResponse;
use crate::Result;
use crate::WebSocket;
use bytes::Bytes;

use crate::http::body::ImmediateBody;
use crate::response::EncodeBody;
use crate::CfResponseProperties;
use crate::Headers;
use crate::ResponseBuilder;
use js_sys::{BigInt, Uint8Array};
use wasm_bindgen::JsCast;
use worker_sys::ext::ResponseExt;

/// **Requires** `http` feature. Convert generic [`http::Response<B>`](crate::HttpResponse)
/// to [`web_sys::Response`](web_sys::Response) where `B` can be any [`http_body::Body`](http_body::Body)
pub fn to_wasm<B>(mut res: http::Response<B>) -> Result<web_sys::Response>
where
    B: http_body::Body<Data = Bytes> + 'static,
{
    let headers = web_sys_headers_from_header_map(res.headers())?;
    let mut init = ResponseBuilder::new()
        .with_status(res.status().as_u16())
        .with_headers(Headers(headers));

    if let Some(ws) = res.extensions_mut().remove::<WebSocket>() {
        init = init.with_websocket(ws);
    }
    if let Some(encode_body) = res.extensions_mut().remove::<EncodeBody>() {
        init = init.with_encode_body(encode_body);
    }
    if let Some(CfResponseProperties(obj)) = res.extensions_mut().remove::<CfResponseProperties>() {
        init = init.with_cf_raw(obj);
    }

    let body = res.into_body();
    let exact_length = body.size_hint().exact();
    let edge_init: web_sys::ResponseInit = init.into();

    match ImmediateBody::from_body(body) {
        ImmediateBody::Empty => Ok(web_sys::Response::new_with_opt_str_and_init(
            None, &edge_init,
        )?),
        ImmediateBody::Single(bytes) => {
            // SAFETY: `edge_init` is already constructed and no Wasm allocations occur
            // between creating the view and `new Response(view, init)`, which copies the
            // BufferSource synchronously per the Fetch spec.
            let view = unsafe { Uint8Array::view(&bytes) };
            Ok(web_sys::Response::new_with_opt_buffer_source_and_init(
                Some(&view),
                &edge_init,
            )?)
        }
        ImmediateBody::Stream(body_stream) => {
            let stream = wasm_streams::ReadableStream::from_stream(body_stream).into_raw();
            // workerd only emits Content-Length for a FixedLengthStream body, which also
            // errors the response if the body yields a different number of bytes.
            let readable_stream = match exact_length {
                Some(length) => {
                    let fixed = worker_sys::FixedLengthStream::new_big_int(BigInt::from(length))?;
                    stream.pipe_through(fixed.unchecked_ref())
                }
                None => stream,
            };
            Ok(web_sys::Response::new_with_opt_readable_stream_and_init(
                Some(&readable_stream),
                &edge_init,
            )?)
        }
    }
}

/// **Requires** `http` feature. Convert [`web_sys::Response`](web_sys::Response)
/// to [`worker::HttpResponse`](crate::HttpResponse)
pub fn from_wasm(res: web_sys::Response) -> Result<HttpResponse> {
    let mut builder =
        http::response::Builder::new().status(http::StatusCode::from_u16(res.status())?);
    if let Some(headers) = builder.headers_mut() {
        header_map_from_web_sys_headers(res.headers(), headers)?;
    }
    if let Some(ws) = res.websocket() {
        builder = builder.extension(WebSocket::from(ws));
    }
    if let Some(cf) = res.cf() {
        builder = builder.extension(CfResponseProperties(cf));
    }
    Ok(if let Some(body) = res.body() {
        builder.body(Body::new(body))?
    } else {
        builder.body(Body::empty())?
    })
}

#[cfg(feature = "axum")]
impl From<crate::Response> for http::Response<axum::body::Body> {
    fn from(resp: crate::Response) -> http::Response<axum::body::Body> {
        let res: web_sys::Response = resp.into();
        let mut builder = http::response::Builder::new()
            .status(http::StatusCode::from_u16(res.status()).unwrap());
        if let Some(headers) = builder.headers_mut() {
            crate::http::header::header_map_from_web_sys_headers(res.headers(), headers).unwrap();
        }
        if let Some(ws) = res.websocket() {
            builder = builder.extension(WebSocket::from(ws));
        }
        if let Some(cf) = res.cf() {
            builder = builder.extension(CfResponseProperties(cf));
        }
        if let Some(body) = res.body() {
            builder
                .body(axum::body::Body::new(crate::Body::new(body)))
                .unwrap()
        } else {
            builder
                .body(axum::body::Body::new(crate::Body::empty()))
                .unwrap()
        }
    }
}
