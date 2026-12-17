use std::{fmt::Write as _, result::Result as StdResult};

use wasm_bindgen::{prelude::wasm_bindgen, JsValue};

#[wasm_bindgen(inline_js = "
function unpack_headers(packed) {
    const h = new Headers();
    let i = 0;
    const len = packed.length;
    while (i < len) {
        const kColon = packed.indexOf(':', i);
        const kLen = +packed.slice(i, kColon);
        const kStart = kColon + 1;
        const k = packed.slice(kStart, kStart + kLen);
        const vLenStart = kStart + kLen;
        const vColon = packed.indexOf(':', vLenStart);
        const vLen = +packed.slice(vLenStart, vColon);
        const vStart = vColon + 1;
        const v = packed.slice(vStart, vStart + vLen);
        h.append(k, v);
        i = vStart + vLen;
    }
    return h;
}

export async function fetch_bytes_js(url, method, packed_headers, body) {
    let resp;
    if (method === undefined && packed_headers === undefined && body === undefined) {
        resp = await fetch(url);
    } else {
        const init = {};
        if (method !== undefined) init.method = method;
        if (packed_headers !== undefined && packed_headers.length > 0) {
            init.headers = unpack_headers(packed_headers);
        }
        if (body !== undefined) {
            init.body = body;
        }
        resp = await fetch(url, init);
    }
    let meta = resp.status + ':';
    resp.headers.forEach((v, k) => {
        meta += k.length + ':' + k + v.length + ':' + v;
    });
    const buf = await resp.arrayBuffer();
    return { meta, bytes: new Uint8Array(buf) };
}

export function fetch_bytes_meta(res) {
    return res.meta;
}

export function fetch_bytes_body(res) {
    return res.bytes;
}

export function fetch_raw_js(url, method, packed_headers, body) {
    if (method === undefined && packed_headers === undefined && body === undefined) {
        return fetch(url);
    }
    const init = {};
    if (method !== undefined) init.method = method;
    if (packed_headers !== undefined && packed_headers.length > 0) {
        init.headers = unpack_headers(packed_headers);
    }
    if (body !== undefined) {
        init.body = body;
    }
    return fetch(url, init);
}

export function request_meta_packed(req) {
    const m = req.method;
    const u = req.url;
    let out = m.length + ':' + m + u.length + ':' + u;
    req.headers.forEach((v, k) => {
        out += k.length + ':' + k + v.length + ':' + v;
    });
    return out;
}

export function array_buffer_to_bytes(ab) {
    return new Uint8Array(ab);
}

export function new_response_bytes_packed(bytes, status, packed_headers) {
    if (packed_headers.length === 0) {
        return status === 200 ? new Response(bytes) : new Response(bytes, { status });
    }
    return new Response(bytes, { status, headers: unpack_headers(packed_headers) });
}

export function new_response_empty_packed(status, packed_headers) {
    if (packed_headers.length === 0) {
        return status === 200 ? new Response(null) : new Response(null, { status });
    }
    return new Response(null, { status, headers: unpack_headers(packed_headers) });
}

export function new_response_stream_packed(stream, status, packed_headers) {
    if (packed_headers.length === 0) {
        return status === 200 ? new Response(stream) : new Response(stream, { status });
    }
    return new Response(stream, { status, headers: unpack_headers(packed_headers) });
}
")]
extern "C" {
    pub(crate) fn fetch_bytes_js(
        url: &str,
        method: Option<&str>,
        packed_headers: Option<&str>,
        body: Option<&[u8]>,
    ) -> js_sys::Promise;

    pub(crate) fn fetch_bytes_meta(res: &JsValue) -> String;

    pub(crate) fn fetch_bytes_body(res: &JsValue) -> Vec<u8>;

    #[wasm_bindgen(catch)]
    pub(crate) fn fetch_raw_js(
        url: &str,
        method: Option<&str>,
        packed_headers: Option<&str>,
        body: Option<&[u8]>,
    ) -> StdResult<js_sys::Promise, JsValue>;

    pub(crate) fn request_meta_packed(req: &web_sys::Request) -> String;

    pub(crate) fn array_buffer_to_bytes(ab: JsValue) -> Vec<u8>;

    #[wasm_bindgen(catch)]
    pub(crate) fn new_response_bytes_packed(
        bytes: &[u8],
        status: u16,
        packed_headers: &str,
    ) -> StdResult<web_sys::Response, JsValue>;

    #[cfg(feature = "http")]
    #[wasm_bindgen(catch)]
    pub(crate) fn new_response_empty_packed(
        status: u16,
        packed_headers: &str,
    ) -> StdResult<web_sys::Response, JsValue>;

    #[cfg(feature = "http")]
    #[wasm_bindgen(catch)]
    pub(crate) fn new_response_stream_packed(
        stream: &web_sys::ReadableStream,
        status: u16,
        packed_headers: &str,
    ) -> StdResult<web_sys::Response, JsValue>;
}

#[inline]
fn utf16_len(s: &str) -> usize {
    if s.is_ascii() {
        s.len()
    } else {
        s.encode_utf16().count()
    }
}

pub(crate) fn pack_entry(buf: &mut String, name: &str, value: &str) {
    let _ = write!(
        buf,
        "{}:{}{}:{}",
        utf16_len(name),
        name,
        utf16_len(value),
        value
    );
}

pub(crate) fn pack_header_slice(headers: &[(&str, &str)]) -> String {
    if headers.is_empty() {
        return String::new();
    }
    let mut packed = String::with_capacity(headers.len() * 48);
    for &(name, value) in headers {
        pack_entry(&mut packed, name, value);
    }
    packed
}

#[inline]
pub(crate) fn take_len_prefixed(s: &str, is_ascii: bool) -> Option<(&str, &str)> {
    let colon = s.as_bytes().iter().position(|&b| b == b':')?;
    let utf16_len: usize = s[..colon].parse().ok()?;
    let rest = &s[colon + 1..];
    if is_ascii {
        if utf16_len > rest.len() {
            return None;
        }
        return Some(rest.split_at(utf16_len));
    }
    if utf16_len == 0 {
        return Some(("", rest));
    }
    let mut remaining_units = utf16_len;
    for (idx, ch) in rest.char_indices() {
        let u = ch.len_utf16();
        if u > remaining_units {
            return None;
        }
        remaining_units -= u;
        if remaining_units == 0 {
            return Some(rest.split_at(idx + ch.len_utf8()));
        }
    }
    None
}

pub(crate) struct UnpackEntries<'a> {
    rest: &'a str,
    is_ascii: bool,
}

impl<'a> Iterator for UnpackEntries<'a> {
    type Item = (&'a str, &'a str);

    fn next(&mut self) -> Option<Self::Item> {
        if self.rest.is_empty() {
            return None;
        }
        let Some((key, after_key)) = take_len_prefixed(self.rest, self.is_ascii) else {
            self.rest = "";
            return None;
        };
        let Some((value, after_val)) = take_len_prefixed(after_key, self.is_ascii) else {
            self.rest = "";
            return None;
        };
        self.rest = after_val;
        Some((key, value))
    }
}

pub(crate) fn unpack_entries(packed: &str) -> UnpackEntries<'_> {
    UnpackEntries {
        rest: packed,
        is_ascii: packed.is_ascii(),
    }
}

/// Splits a packed `request_meta_packed` buffer into `(method, url, headers_iter)`.
pub(crate) fn unpack_request_meta(packed: &str) -> (&str, &str, UnpackEntries<'_>) {
    let is_ascii = packed.is_ascii();
    let Some((method, after_method)) = take_len_prefixed(packed, is_ascii) else {
        return ("GET", "", UnpackEntries { rest: "", is_ascii });
    };
    let Some((url, rest)) = take_len_prefixed(after_method, is_ascii) else {
        return (method, "", UnpackEntries { rest: "", is_ascii });
    };
    (method, url, UnpackEntries { rest, is_ascii })
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    #[test]
    fn pack_and_unpack_headers_roundtrip() {
        let input = [
            ("content-type", "application/json; charset=utf-8"),
            ("set-cookie", "a=1; Path=/"),
            ("set-cookie", "b=2; HttpOnly"),
            ("x-colon", "1:2:3:4"),
            ("x-empty", ""),
            ("x-unicode", "café 🦀 日本語"),
        ];
        let packed = pack_header_slice(&input);
        let out: Vec<_> = unpack_entries(&packed).collect();
        assert_eq!(out, input);
    }

    #[test]
    fn unpack_request_meta_roundtrip() {
        let mut buf = String::new();
        pack_entry(&mut buf, "POST", "https://example.com/api?a=1&b=2");
        pack_entry(&mut buf, "authorization", "Bearer tok:123");
        pack_entry(&mut buf, "x-unicode", "héllo🚀");

        let (method, url, headers) = unpack_request_meta(&buf);
        assert_eq!(method, "POST");
        assert_eq!(url, "https://example.com/api?a=1&b=2");
        let hdrs: Vec<_> = headers.collect();
        assert_eq!(
            hdrs,
            vec![
                ("authorization", "Bearer tok:123"),
                ("x-unicode", "héllo🚀"),
            ]
        );
    }

    #[test]
    fn unpack_malformed_does_not_panic() {
        for bad in ["", "bad", "5:hi", "1:k1:🦀", "3:GET99:short"] {
            let mut it = unpack_entries(bad);
            let _ = it.by_ref().collect::<Vec<_>>();
            assert_eq!(it.next(), None);

            let (_, _, mut hdrs) = unpack_request_meta(bad);
            let _ = hdrs.by_ref().collect::<Vec<_>>();
            assert_eq!(hdrs.next(), None);
        }
    }
}
