use super::header::{header_map_from_web_sys_headers, web_sys_headers_from_header_map};
use crate::http::body::Body;
use crate::packed_ffi::{new_response_empty_packed, new_response_stream_packed, pack_entry};
use crate::HttpResponse;
use crate::Result;
use crate::WebSocket;
use bytes::Bytes;

use crate::http::body::BodyStream;
use crate::response::EncodeBody;
use crate::CfResponseProperties;
use crate::Headers;
use crate::ResponseBuilder;
use js_sys::BigInt;
use wasm_bindgen::JsCast;
use worker_sys::ext::ResponseExt;

/// **Requires** `http` feature. Convert generic [`http::Response<B>`](crate::HttpResponse)
/// to [`web_sys::Response`](web_sys::Response) where `B` can be any [`http_body::Body`](http_body::Body)
pub fn to_wasm<B>(mut res: http::Response<B>) -> Result<web_sys::Response>
where
    B: http_body::Body<Data = Bytes> + 'static,
{
    let status = res.status().as_u16();
    let ws = res.extensions_mut().remove::<WebSocket>();
    let encode_body = res.extensions_mut().remove::<EncodeBody>();
    let cf = res.extensions_mut().remove::<CfResponseProperties>();

    let use_fused =
        ws.is_none() && cf.is_none() && !matches!(encode_body, Some(EncodeBody::Manual));

    if use_fused {
        let mut packed = String::with_capacity(res.headers().len() * 48);
        for (key, value) in res.headers().iter() {
            let value = std::str::from_utf8(value.as_bytes())?;
            pack_entry(&mut packed, key.as_str(), value);
        }
        let body = res.into_body();
        if body.is_end_stream() {
            return Ok(new_response_empty_packed(status, &packed)?);
        }
        let exact_length = body.size_hint().exact();
        let stream = wasm_streams::ReadableStream::from_stream(BodyStream::new(body)).into_raw();
        let readable_stream = match exact_length {
            Some(length) => {
                let fixed = worker_sys::FixedLengthStream::new_big_int(BigInt::from(length))?;
                stream.pipe_through(fixed.unchecked_ref())
            }
            None => stream,
        };
        return Ok(new_response_stream_packed(
            &readable_stream,
            status,
            &packed,
        )?);
    }

    let headers = web_sys_headers_from_header_map(res.headers())?;
    let mut init = ResponseBuilder::new()
        .with_status(status)
        .with_headers(Headers(headers));

    if let Some(ws) = ws {
        init = init.with_websocket(ws);
    }
    if let Some(encode_body) = encode_body {
        init = init.with_encode_body(encode_body);
    }
    if let Some(CfResponseProperties(obj)) = cf {
        init = init.with_cf_raw(obj);
    }

    let body = res.into_body();
    // I'm not sure how we are supposed to determine if there is no
    // body for an `http::Response`, seems like this may be the only
    // option given the trait? This appears to work for things like
    // `hyper::Empty`.
    let readable_stream = if body.is_end_stream() {
        None
    } else {
        let exact_length = body.size_hint().exact();
        let stream = wasm_streams::ReadableStream::from_stream(BodyStream::new(body)).into_raw();
        // workerd only emits Content-Length for a FixedLengthStream body, which also
        // errors the response if the body yields a different number of bytes.
        match exact_length {
            Some(length) => {
                let fixed = worker_sys::FixedLengthStream::new_big_int(BigInt::from(length))?;
                Some(stream.pipe_through(fixed.unchecked_ref()))
            }
            None => Some(stream),
        }
    };

    Ok(web_sys::Response::new_with_opt_readable_stream_and_init(
        readable_stream.as_ref(),
        &init.into(),
    )?)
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
