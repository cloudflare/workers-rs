use crate::headers::{
    headers_entries_packed, headers_from_packed, pack_header_entry, unpack_header_entries,
};
use crate::Result;
use http::{HeaderMap, HeaderName, HeaderValue};

pub(crate) fn header_map_from_web_sys_headers(
    from_headers: web_sys::Headers,
    to_headers: &mut HeaderMap,
) -> Result<()> {
    let packed = headers_entries_packed(&from_headers);
    for (key, value) in unpack_header_entries(&packed) {
        to_headers.append(
            HeaderName::from_bytes(key.as_bytes())?,
            HeaderValue::from_bytes(value.as_bytes())?,
        );
    }
    Ok(())
}

pub(crate) fn web_sys_headers_from_header_map(headers: &HeaderMap) -> Result<web_sys::Headers> {
    if headers.is_empty() {
        return Ok(web_sys::Headers::new()?);
    }
    let mut packed = String::with_capacity(headers.len() * 48);
    for (key, value) in headers.iter() {
        let value = std::str::from_utf8(value.as_bytes())?;
        pack_header_entry(&mut packed, key.as_str(), value);
    }
    Ok(headers_from_packed(&packed)?)
}
