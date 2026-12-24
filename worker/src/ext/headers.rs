//! Bulk `Headers` conversions. Each JS-Wasm crossing has a fixed cost, so instead of one
//! `append` per header (or one iterator step per entry when reading), the entries travel
//! as a single packed string: `{name.length}:{name}{value.length}:{value}` per entry,
//! with lengths in UTF-16 code units so the JS side can slice without decoding.

use std::fmt::Write as _;

use wasm_bindgen::prelude::wasm_bindgen;

use crate::Headers;

#[wasm_bindgen(inline_js = r#"
function pack_entries(headers, packed) {
    headers.forEach((value, name) => {
        packed += `${name.length}:${name}${value.length}:${value}`;
    });
    return packed;
}

export function headers_entries_packed(headers) {
    return pack_entries(headers, '');
}

export function request_head_packed(request) {
    const { method, url } = request;
    return pack_entries(request.headers, `${method.length}:${method}${url.length}:${url}`);
}

export function response_head_packed(response) {
    const status = String(response.status);
    return pack_entries(response.headers, `${status.length}:${status}0:`);
}

export function headers_from_packed(packed) {
    const headers = new Headers();
    let i = 0;
    const field = () => {
        const colon = packed.indexOf(':', i);
        const end = colon + 1 + Number(packed.slice(i, colon));
        const value = packed.slice(colon + 1, end);
        i = end;
        return value;
    };
    while (i < packed.length) {
        const name = field();
        headers.append(name, field());
    }
    return headers;
}
"#)]
extern "C" {
    /// Every entry of `headers` in iteration order, packed. `forEach` visits the same
    /// entries as the iterator: names lowercased and sorted, repeated headers combined
    /// with `, ` except `set-cookie`, which yields one entry per cookie.
    fn headers_entries_packed(headers: &Headers) -> String;

    /// `new Headers()` with every packed entry appended in order. Throws the first
    /// `append` error, the same `TypeError` a per-header `append` would.
    #[wasm_bindgen(catch)]
    fn headers_from_packed(packed: &str) -> crate::Result<Headers>;

    /// The method and URL of `request` as the first packed pair, then its headers.
    #[cfg(feature = "http")]
    fn request_head_packed(request: &crate::Request) -> String;

    /// The status of `response` and an empty value as the first packed pair, then its
    /// headers.
    #[cfg(feature = "http")]
    fn response_head_packed(response: &crate::Response) -> String;
}

/// Length of `s` as JS sees it, in UTF-16 code units.
fn utf16_len(s: &str) -> usize {
    if s.is_ascii() {
        s.len()
    } else {
        s.encode_utf16().count()
    }
}

/// Packs `entries` for `headers_from_packed`.
fn pack<K: AsRef<str>, V: AsRef<str>>(entries: impl IntoIterator<Item = (K, V)>) -> String {
    let mut packed = String::new();
    for (name, value) in entries {
        let (name, value) = (name.as_ref(), value.as_ref());
        let _ = write!(
            packed,
            "{}:{name}{}:{value}",
            utf16_len(name),
            utf16_len(value)
        );
    }
    packed
}

/// Splits one `{len}:{field}` off the front of `s`, `len` counting UTF-16 code units.
/// `None` if `s` is malformed or `len` ends inside a character.
fn take_field(s: &str) -> Option<(&str, &str)> {
    let (len, rest) = s.split_once(':')?;
    let len: usize = len.parse().ok()?;
    // An ASCII prefix has one code unit per byte.
    if let Some(field) = rest.get(..len) {
        if field.is_ascii() {
            return Some(rest.split_at(len));
        }
    }
    let mut units = len;
    let mut end = 0;
    for ch in rest.chars() {
        if units == 0 {
            break;
        }
        units = units.checked_sub(ch.len_utf16())?;
        end += ch.len_utf8();
    }
    (units == 0).then(|| rest.split_at(end))
}

/// Iterates the `(name, value)` entries of a packed string, stopping at the first
/// malformed entry.
fn unpack(mut packed: &str) -> impl Iterator<Item = (&str, &str)> {
    std::iter::from_fn(move || {
        let (name, rest) = take_field(packed)?;
        let (value, rest) = take_field(rest)?;
        packed = rest;
        Some((name, value))
    })
    .fuse()
}

/// Builds a `Headers` from packed entries, skipping invalid ones. One crossing unless
/// some entry is invalid, which falls back to an `append` per entry.
fn from_packed_lossy(packed: &str) -> Headers {
    headers_from_packed(packed).unwrap_or_else(|_| {
        let headers = Headers::default();
        for (name, value) in unpack(packed) {
            let _ = headers.append(name, value);
        }
        headers
    })
}

impl Default for Headers {
    fn default() -> Self {
        Headers::new().expect("`new Headers()` cannot throw")
    }
}

/// Skips invalid pairs. Use `append` to handle the error instead.
impl<K: AsRef<str>, V: AsRef<str>> FromIterator<(K, V)> for Headers {
    fn from_iter<I: IntoIterator<Item = (K, V)>>(iter: I) -> Self {
        from_packed_lossy(&pack(iter))
    }
}

impl<'a, K: AsRef<str>, V: AsRef<str>> FromIterator<&'a (K, V)> for Headers {
    fn from_iter<I: IntoIterator<Item = &'a (K, V)>>(iter: I) -> Self {
        iter.into_iter()
            .map(|(name, value)| (name.as_ref(), value.as_ref()))
            .collect()
    }
}

#[cfg(feature = "http")]
pub(crate) use http_impls::{request_head, response_head};

#[cfg(feature = "http")]
mod http_impls {
    use std::str::FromStr;

    use http::{HeaderMap, HeaderName, HeaderValue};

    use super::{
        headers_entries_packed, headers_from_packed, pack, request_head_packed,
        response_head_packed, unpack,
    };
    use crate::{Error, Headers, Request, Response, Result};

    /// Collects unpacked entries into a `HeaderMap`, failing on the first entry `http`
    /// rejects.
    fn header_map<'a>(entries: impl Iterator<Item = (&'a str, &'a str)>) -> Result<HeaderMap> {
        let mut map = HeaderMap::new();
        for (name, value) in entries {
            let name = HeaderName::from_str(name)
                .map_err(|e| Error::Rust(format!("invalid header name `{name}`: {e}")))?;
            let value = HeaderValue::from_bytes(value.as_bytes())
                .map_err(|e| Error::Rust(format!("header `{name}` has an invalid value: {e}")))?;
            map.append(name, value);
        }
        Ok(map)
    }

    /// The method, URL and headers of `request`, read in one crossing.
    pub(crate) fn request_head(request: &Request) -> Result<(String, String, HeaderMap)> {
        let packed = request_head_packed(request);
        let mut entries = unpack(&packed);
        let (method, url) = entries
            .next()
            .ok_or_else(|| Error::Rust("unreadable request method and URL".into()))?;
        Ok((method.to_owned(), url.to_owned(), header_map(entries)?))
    }

    /// The status and headers of `response`, read in one crossing.
    pub(crate) fn response_head(response: &Response) -> Result<(u16, HeaderMap)> {
        let packed = response_head_packed(response);
        let mut entries = unpack(&packed);
        let status = entries
            .next()
            .and_then(|(status, _)| status.parse().ok())
            .ok_or_else(|| Error::Rust("unreadable response status".into()))?;
        Ok((status, header_map(entries)?))
    }

    /// Decode header bytes as UTF-8, replacing invalid sequences as the runtime does.
    impl TryFrom<&HeaderMap> for Headers {
        type Error = Error;

        fn try_from(map: &HeaderMap) -> Result<Self> {
            headers_from_packed(&pack(
                map.iter()
                    .map(|(name, value)| (name, String::from_utf8_lossy(value.as_bytes()))),
            ))
        }
    }

    impl TryFrom<HeaderMap> for Headers {
        type Error = Error;

        fn try_from(map: HeaderMap) -> Result<Self> {
            (&map).try_into()
        }
    }

    impl TryFrom<&Headers> for HeaderMap {
        type Error = Error;

        fn try_from(headers: &Headers) -> Result<Self> {
            header_map(unpack(&headers_entries_packed(headers)))
        }
    }

    impl TryFrom<Headers> for HeaderMap {
        type Error = Error;

        fn try_from(headers: Headers) -> Result<Self> {
            (&headers).try_into()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{pack, unpack};

    /// Packs `entries`, checks they unpack unchanged and returns the packed form.
    fn round_trip(entries: &[(&str, &str)]) -> String {
        let packed = pack(entries.iter().copied());
        assert_eq!(unpack(&packed).collect::<Vec<_>>(), entries);
        packed
    }

    #[test]
    fn empty() {
        assert_eq!(round_trip(&[]), "");
    }

    #[test]
    fn head_pair_then_headers() {
        // The layout `response_head_packed` and `request_head_packed` write.
        let entries: Vec<_> = unpack("3:2000:12:content-type10:text/plain").collect();
        assert_eq!(entries, [("200", ""), ("content-type", "text/plain")]);
        let entries: Vec<_> = unpack("3:GET19:https://example.com").collect();
        assert_eq!(entries, [("GET", "https://example.com")]);
    }

    #[test]
    fn ascii() {
        let packed = round_trip(&[
            ("content-type", "application/json; charset=utf-8"),
            ("cache-control", "no-cache"),
        ]);
        assert_eq!(
            packed,
            "12:content-type31:application/json; charset=utf-813:cache-control8:no-cache"
        );
    }

    #[test]
    fn repeated_and_empty_values() {
        round_trip(&[
            ("set-cookie", "a=1; Path=/"),
            ("set-cookie", "b=2; HttpOnly"),
            ("x-empty", ""),
            ("", ""),
            ("x-after-empty", "ok"),
        ]);
    }

    #[test]
    fn colons_and_digits_in_fields() {
        round_trip(&[
            ("date", "Mon, 15 Dec 2026 12:34:56 GMT"),
            ("x-tricky", "3:foo4:bar:99:baz"),
            ("x-digits", "0:1234567890:"),
        ]);
    }

    #[test]
    fn non_ascii_counts_utf16_units() {
        let packed = round_trip(&[
            ("x-before", "ascii"),
            ("x-latin1", "café"),
            ("x-bmp", "日本語 €100"),
            ("x-astral", "a🦀b🚀"),
            ("x-empty", ""),
            ("x-after", "12:34"),
        ]);
        // Lengths match JS `String.prototype.length`: a surrogate pair counts as two.
        assert!(packed.contains("8:x-latin14:café"));
        assert!(packed.contains("5:x-bmp8:日本語 €100"));
        assert!(packed.contains("8:x-astral6:a🦀b🚀"));
    }

    #[test]
    fn malformed_stops_without_panicking() {
        for bad in [
            "no-colon",
            "abc:foo",
            "10:short",
            "3:key",
            "3:key10:short",
            "-1:k1:v",
            "1:k1:🦀",
            "1:k5:é",
        ] {
            let mut entries = unpack(bad);
            assert_eq!(entries.next(), None, "{bad:?}");
            assert_eq!(entries.next(), None, "{bad:?}");
        }
        // Entries before the malformed one are still yielded.
        assert_eq!(unpack("1:a1:b3:key").collect::<Vec<_>>(), [("a", "b")]);
    }
}
