use crate::{error::Error, Result};

use std::{fmt::Write as _, iter::FromIterator, result::Result as StdResult, str::FromStr};

use http::{header::HeaderName, HeaderMap, HeaderValue};
use wasm_bindgen::{prelude::wasm_bindgen, JsValue};
use worker_sys::ext::HeadersExt;

#[wasm_bindgen(inline_js = "
export function headers_is_empty(h) {
    for (const _ of h.keys()) return false;
    return true;
}

export function headers_entries_packed(h) {
    let out = '';
    h.forEach((v, k) => {
        out += k.length + ':' + k + v.length + ':' + v;
    });
    return out;
}

export function headers_from_packed(packed) {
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
")]
extern "C" {
    fn headers_is_empty(headers: &web_sys::Headers) -> bool;

    pub(crate) fn headers_entries_packed(headers: &web_sys::Headers) -> String;

    #[wasm_bindgen(catch)]
    pub(crate) fn headers_from_packed(packed: &str) -> StdResult<web_sys::Headers, JsValue>;
}

#[inline]
fn utf16_len(s: &str) -> usize {
    if s.is_ascii() {
        s.len()
    } else {
        s.encode_utf16().count()
    }
}

pub(crate) fn pack_header_entry(buf: &mut String, name: &str, value: &str) {
    let _ = write!(
        buf,
        "{}:{}{}:{}",
        utf16_len(name),
        name,
        utf16_len(value),
        value
    );
}

#[inline]
fn take_len_prefixed(s: &str, is_ascii: bool) -> Option<(&str, &str)> {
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

struct UnpackHeaderEntries<'a> {
    rest: &'a str,
    is_ascii: bool,
}

impl<'a> Iterator for UnpackHeaderEntries<'a> {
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

pub(crate) fn unpack_header_entries(packed: &str) -> impl Iterator<Item = (&str, &str)> {
    UnpackHeaderEntries {
        rest: packed,
        is_ascii: packed.is_ascii(),
    }
}

fn headers_from_packed_lossy(packed: &str) -> Headers {
    if packed.is_empty() {
        return Headers::new();
    }
    match headers_from_packed(packed) {
        Ok(headers) => Headers(headers),
        Err(_) => {
            let headers = Headers::new();
            for (name, value) in unpack_header_entries(packed) {
                headers.append(name, value).ok();
            }
            headers
        }
    }
}

/// A [Headers](https://developer.mozilla.org/en-US/docs/Web/API/Headers) representation used in
/// Request and Response objects.
pub struct Headers(pub web_sys::Headers);

impl std::fmt::Debug for Headers {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Headers {\n")?;
        for (k, v) in self.entries() {
            f.write_str(&format!("{k} = {v}\n"))?;
        }
        f.write_str("}\n")
    }
}

impl Headers {
    /// Construct a new `Headers` struct.
    pub fn new() -> Self {
        Default::default()
    }

    /// Returns all the values of a header within a `Headers` object with a given name.
    /// Returns an error if the name is invalid (e.g. contains spaces)
    pub fn get(&self, name: &str) -> Result<Option<String>> {
        self.0.get(name).map_err(Error::from)
    }

    /// Returns true if the headers object has no entries.
    pub fn is_empty(&self) -> bool {
        headers_is_empty(&self.0)
    }

    /// Returns a boolean stating whether a `Headers` object contains a certain header.
    /// Returns an error if the name is invalid (e.g. contains spaces)
    pub fn has(&self, name: &str) -> Result<bool> {
        self.0.has(name).map_err(Error::from)
    }

    /// Returns an error if the name is invalid (e.g. contains spaces)
    pub fn append(&self, name: &str, value: &str) -> Result<()> {
        self.0.append(name, value).map_err(Error::from)
    }

    /// Sets a new value for an existing header inside a `Headers` object, or adds the header if it does not already exist.
    /// Returns an error if the name is invalid (e.g. contains spaces)
    pub fn set(&self, name: &str, value: &str) -> Result<()> {
        self.0.set(name, value).map_err(Error::from)
    }

    /// Deletes a header from a `Headers` object.
    /// Returns an error if the name is invalid (e.g. contains spaces)
    /// or if the JS Headers object's guard is immutable (e.g. for an incoming request)
    pub fn delete(&self, name: &str) -> Result<()> {
        self.0.delete(name).map_err(Error::from)
    }

    /// Visits every `(name, value)` header pair borrowed from a single batched JS FFI buffer,
    /// avoiding per-header `String` allocations.
    pub fn for_each_entry(&self, mut f: impl FnMut(&str, &str)) {
        let packed = headers_entries_packed(&self.0);
        for (k, v) in unpack_header_entries(&packed) {
            f(k, v);
        }
    }

    /// Returns an iterator allowing to go through all key/value pairs contained in this object.
    pub fn entries(&self) -> HeaderIterator {
        let packed = headers_entries_packed(&self.0);
        unpack_header_entries(&packed)
            .map(|(k, v)| (k.to_owned(), v.to_owned()))
            .collect::<Vec<_>>()
            .into_iter()
    }

    /// Returns an iterator allowing you to go through all keys of the key/value pairs contained in
    /// this object.
    pub fn keys(&self) -> impl Iterator<Item = String> {
        self.0
            .keys()
            .into_iter()
            // The keys iterator.next() will always return a proper value containing a string
            .map(|a| a.unwrap().as_string().unwrap())
    }

    /// Returns an iterator allowing you to go through all values of the key/value pairs contained
    /// in this object.
    pub fn values(&self) -> impl Iterator<Item = String> {
        self.0
            .values()
            .into_iter()
            // The values iterator.next() will always return a proper value containing a string
            .map(|a| a.unwrap().as_string().unwrap())
    }

    /// Returns all the values of a header within a `Headers` object with a given name.
    pub fn get_all(&self, name: &str) -> Result<Vec<String>> {
        let array = self.0.get_all(name);
        array
            .iter()
            .map(|v| {
                v.as_string()
                    .ok_or_else(|| Error::JsError("Invalid header value".into()))
            })
            .collect()
    }
}

impl Default for Headers {
    fn default() -> Self {
        // This cannot throw an error: https://developer.mozilla.org/en-US/docs/Web/API/Headers/Headers
        Headers(web_sys::Headers::new().unwrap())
    }
}

type HeaderIterator = std::vec::IntoIter<(String, String)>;

impl IntoIterator for &Headers {
    type Item = (String, String);

    type IntoIter = HeaderIterator;

    fn into_iter(self) -> Self::IntoIter {
        self.entries()
    }
}

impl<T: AsRef<str>> FromIterator<(T, T)> for Headers {
    fn from_iter<U: IntoIterator<Item = (T, T)>>(iter: U) -> Self {
        let iter = iter.into_iter();
        let (lower, _) = iter.size_hint();
        let mut packed = String::with_capacity(lower.min(256) * 48);
        for (name, value) in iter {
            pack_header_entry(&mut packed, name.as_ref(), value.as_ref());
        }
        headers_from_packed_lossy(&packed)
    }
}

impl<'a, T: AsRef<str>> FromIterator<&'a (T, T)> for Headers {
    fn from_iter<U: IntoIterator<Item = &'a (T, T)>>(iter: U) -> Self {
        let iter = iter.into_iter();
        let (lower, _) = iter.size_hint();
        let mut packed = String::with_capacity(lower.min(256) * 48);
        for (name, value) in iter {
            pack_header_entry(&mut packed, name.as_ref(), value.as_ref());
        }
        headers_from_packed_lossy(&packed)
    }
}

impl AsRef<JsValue> for Headers {
    fn as_ref(&self) -> &JsValue {
        &self.0
    }
}

impl From<&HeaderMap> for Headers {
    fn from(map: &HeaderMap) -> Self {
        if map.is_empty() {
            return Headers::new();
        }
        let mut packed = String::with_capacity(map.len() * 48);
        for (name, value) in map.iter() {
            let value = String::from_utf8_lossy(value.as_bytes());
            pack_header_entry(&mut packed, name.as_str(), &value);
        }
        headers_from_packed_lossy(&packed)
    }
}

impl From<HeaderMap> for Headers {
    fn from(map: HeaderMap) -> Self {
        (&map).into()
    }
}

impl From<&Headers> for HeaderMap {
    fn from(headers: &Headers) -> Self {
        let packed = headers_entries_packed(&headers.0);
        unpack_header_entries(&packed)
            .map(|(name, value)| {
                (
                    HeaderName::from_str(name).unwrap(),
                    HeaderValue::from_bytes(value.as_bytes()).unwrap(),
                )
            })
            .collect()
    }
}

impl From<Headers> for HeaderMap {
    fn from(headers: Headers) -> Self {
        (&headers).into()
    }
}

impl Clone for Headers {
    fn clone(&self) -> Self {
        // Headers constructor doesn't throw an error
        Headers(web_sys::Headers::new_with_headers(&self.0).unwrap())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pack_all(entries: &[(&str, &str)]) -> String {
        let mut buf = String::new();
        for &(k, v) in entries {
            pack_header_entry(&mut buf, k, v);
        }
        buf
    }

    #[test]
    fn unpack_empty() {
        assert_eq!(unpack_header_entries("").collect::<Vec<_>>(), vec![]);
    }

    #[test]
    fn pack_unpack_ascii() {
        let entries = [
            ("content-type", "application/json; charset=utf-8"),
            ("cache-control", "no-cache"),
            ("x-request-id", "abc-123"),
        ];
        let packed = pack_all(&entries);
        assert!(packed.is_ascii());
        assert_eq!(
            unpack_header_entries(&packed).collect::<Vec<_>>(),
            entries.to_vec()
        );
    }

    #[test]
    fn pack_unpack_multiple_and_empty_values() {
        let entries = [
            ("set-cookie", "a=1; Path=/"),
            ("set-cookie", "b=2; HttpOnly"),
            ("x-empty", ""),
            ("", ""),
            ("x-after-empty", "ok"),
        ];
        let packed = pack_all(&entries);
        assert_eq!(
            unpack_header_entries(&packed).collect::<Vec<_>>(),
            entries.to_vec()
        );
    }

    #[test]
    fn pack_unpack_colons_and_digits() {
        let entries = [
            ("date", "Mon, 15 Dec 2026 12:34:56 GMT"),
            ("x-tricky", "3:foo4:bar:99:baz"),
            ("x-digits", "0:1234567890:"),
            ("x-multiline", "a:1\r\nb:2"),
        ];
        let packed = pack_all(&entries);
        assert_eq!(
            unpack_header_entries(&packed).collect::<Vec<_>>(),
            entries.to_vec()
        );
    }

    #[test]
    fn pack_unpack_non_ascii_latin1_and_unicode() {
        let entries = [
            ("x-before", "ascii"),
            ("cookie", "lang=Português"),
            ("x-latin1", "café naïve résumé"),
            ("x-bmp", "日本語 €100"),
            ("x-astral", "a🦀b🚀"),
            ("x-empty-after-unicode", ""),
            ("x-after", "12:34"),
        ];
        let packed = pack_all(&entries);
        assert!(!packed.is_ascii());
        // Verify exact UTF-16 code unit lengths match JS String.prototype.length.
        assert!(packed.contains("6:cookie14:lang=Português"));
        assert!(packed.contains("8:x-astral6:a🦀b🚀"));
        assert_eq!(
            unpack_header_entries(&packed).collect::<Vec<_>>(),
            entries.to_vec()
        );
    }

    #[test]
    fn unpack_malformed_does_not_panic() {
        for bad in [
            "no-colon",
            "abc:foo",
            "10:short",
            "3:key",
            "3:key10:short",
            "1:k1:🦀",
            "1:k5:é",
        ] {
            let mut iter = unpack_header_entries(bad);
            let _ = iter.by_ref().collect::<Vec<_>>();
            // Fused after malformed input.
            assert_eq!(iter.next(), None);
        }
    }
}
