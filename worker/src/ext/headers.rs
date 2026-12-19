use crate::Headers;

impl Default for Headers {
    fn default() -> Self {
        Headers::new().expect("`new Headers()` cannot throw")
    }
}

/// Skips invalid pairs. Use `append` to handle the error instead.
impl<K: AsRef<str>, V: AsRef<str>> FromIterator<(K, V)> for Headers {
    fn from_iter<I: IntoIterator<Item = (K, V)>>(iter: I) -> Self {
        let headers = Headers::default();
        for (name, value) in iter {
            let _ = headers.append(name.as_ref(), value.as_ref());
        }
        headers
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
mod http_impls {
    use std::str::FromStr;

    use http::{HeaderMap, HeaderName, HeaderValue};

    use crate::{Error, Headers, Result};

    /// Decode header bytes as UTF-8, replacing invalid sequences as the runtime does.
    impl TryFrom<&HeaderMap> for Headers {
        type Error = Error;

        fn try_from(map: &HeaderMap) -> Result<Self> {
            let headers = Headers::default();
            for (name, value) in map {
                let value = String::from_utf8_lossy(value.as_bytes());
                headers.append(name.as_str(), value.as_ref())?;
            }
            Ok(headers)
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
            let mut map = HeaderMap::new();
            for (name, value) in headers {
                let (name, value) = (String::from(name), String::from(value));
                let name = HeaderName::from_str(&name)
                    .map_err(|e| Error::Rust(format!("invalid header name `{name}`: {e}")))?;
                let value = HeaderValue::from_bytes(value.as_bytes()).map_err(|e| {
                    Error::Rust(format!("header `{name}` has an invalid value: {e}"))
                })?;
                map.append(name, value);
            }
            Ok(map)
        }
    }

    impl TryFrom<Headers> for HeaderMap {
        type Error = Error;

        fn try_from(headers: Headers) -> Result<Self> {
            (&headers).try_into()
        }
    }
}
