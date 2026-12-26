//! `Headers`: a header list in Wasm memory until something needs the JS object.

use std::borrow::Cow;
use std::cell::{OnceCell, RefCell};
use std::fmt;
use std::rc::Rc;

use js_sys::JsString;

use crate::{bindings, Error, Result};

/// The string forms a header name or value (or a text body) is accepted in.
pub trait HeaderStr {
    fn header_str(&self) -> Cow<'_, str>;

    /// The string, moved rather than copied where it is already owned.
    fn into_header_string(self) -> String
    where
        Self: Sized,
    {
        self.header_str().into_owned()
    }
}

impl HeaderStr for &str {
    fn header_str(&self) -> Cow<'_, str> {
        Cow::Borrowed(self)
    }
}
impl HeaderStr for String {
    fn header_str(&self) -> Cow<'_, str> {
        Cow::Borrowed(self)
    }

    fn into_header_string(self) -> String {
        self
    }
}
impl HeaderStr for &String {
    fn header_str(&self) -> Cow<'_, str> {
        Cow::Borrowed(self)
    }
}
impl HeaderStr for &Box<str> {
    fn header_str(&self) -> Cow<'_, str> {
        Cow::Borrowed(self)
    }
}
impl HeaderStr for &Cow<'_, str> {
    fn header_str(&self) -> Cow<'_, str> {
        Cow::Borrowed(self)
    }
}
impl HeaderStr for JsString {
    fn header_str(&self) -> Cow<'_, str> {
        Cow::Owned(String::from(self))
    }
}
impl HeaderStr for &JsString {
    fn header_str(&self) -> Cow<'_, str> {
        Cow::Owned(String::from(*self))
    }
}

/// An incoming request's header list as the host encodes it, read in place.
pub(crate) struct Raw {
    buf: Vec<u8>,
    // (name start, name end, value end) per header; the value starts at the name's end.
    spans: Vec<(u32, u32, u32)>,
}

impl Raw {
    /// Parses the host's encoding (see the wasm-io ABI). Gives the buffer back if a name or
    /// value is not UTF-8, for the caller to decode lossily.
    fn parse(buf: Vec<u8>) -> std::result::Result<Raw, Vec<u8>> {
        match Self::spans(&buf) {
            Some(spans) => Ok(Raw { buf, spans }),
            None => Err(buf),
        }
    }

    fn spans(buf: &[u8]) -> Option<Vec<(u32, u32, u32)>> {
        let mut spans = Vec::with_capacity(32);
        let mut at = 0usize;
        while buf.len() - at >= 8 {
            let n = u32::from_le_bytes(buf[at..at + 4].try_into().ok()?) as usize;
            let v = u32::from_le_bytes(buf[at + 4..at + 8].try_into().ok()?) as usize;
            let start = at + 8;
            if buf.len() - start < n + v {
                break;
            }
            // Names are ASCII tokens; values may be any UTF-8.
            if !buf[start..start + n].is_ascii() {
                return None;
            }
            std::str::from_utf8(&buf[start + n..start + n + v]).ok()?;
            spans.push((start as u32, (start + n) as u32, (start + n + v) as u32));
            at = start + n + v;
        }
        Some(spans)
    }

    fn pairs(&self) -> impl Iterator<Item = (&str, &str)> {
        self.spans.iter().map(|&(a, b, c)| {
            // SAFETY: `parse` checked that both ranges are UTF-8.
            unsafe {
                (
                    std::str::from_utf8_unchecked(&self.buf[a as usize..b as usize]),
                    std::str::from_utf8_unchecked(&self.buf[b as usize..c as usize]),
                )
            }
        })
    }
}

/// A header list shared by copies until one of them changes it.
#[derive(Clone)]
pub(crate) enum Store {
    Raw(Rc<Raw>),
    List(Rc<Vec<(String, String)>>),
}

impl Default for Store {
    fn default() -> Self {
        Store::List(Rc::new(Vec::new()))
    }
}

#[derive(Default)]
struct Native {
    store: Store,
    // An incoming request whose headers have not been copied in yet.
    source: Option<u32>,
    immutable: bool,
}

impl Native {
    fn load(&mut self) {
        if let Some(req) = self.source.take() {
            self.store = super::request_headers(req);
        }
    }

    fn pairs(&self) -> Vec<(&str, &str)> {
        match &self.store {
            Store::Raw(raw) => raw.pairs().collect(),
            Store::List(list) => list.iter().map(|(n, v)| (n.as_str(), v.as_str())).collect(),
        }
    }

    fn list_mut(&mut self) -> &mut Vec<(String, String)> {
        if let Store::Raw(raw) = &self.store {
            let list = raw
                .pairs()
                .map(|(n, v)| (n.to_owned(), v.to_owned()))
                .collect();
            self.store = Store::List(Rc::new(list));
        }
        match &mut self.store {
            Store::List(list) => Rc::make_mut(list),
            Store::Raw(_) => unreachable!(),
        }
    }
}

pub(crate) fn store_from_raw(buf: Vec<u8>) -> Store {
    match Raw::parse(buf) {
        Ok(raw) => Store::Raw(Rc::new(raw)),
        Err(buf) => Store::List(Rc::new(super::decode_headers(&buf))),
    }
}

struct Inner {
    native: RefCell<Native>,
    js: OnceCell<bindings::Headers>,
}

/// The headers of a request or response. Clones share one list, as handles to a JS
/// `Headers` share one object.
#[derive(Clone)]
pub struct Headers(Rc<Inner>);

/// One `entries()` item; `into_tuple()` gives the name and value.
#[derive(Debug, Clone)]
pub struct HeaderEntry(String, String);

impl HeaderEntry {
    pub fn into_tuple(self) -> (String, String) {
        (self.0, self.1)
    }
}

/// Equality of two lower-case names, checking the length and last byte first: names in one
/// list often share a prefix, and Wasm's `memcmp` is a byte loop.
fn same_name(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.as_bytes().last() == b.as_bytes().last() && a == b
}

fn is_token(c: u8) -> bool {
    c.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&c)
}

/// Checks a name used for a lookup; stored names are lower case.
fn check_name(name: &str) -> Result<&str> {
    if name.is_empty() || !name.bytes().all(is_token) {
        return Err(Error::Rust(format!("invalid header name: {name:?}")));
    }
    Ok(name)
}

fn owned_name(mut name: String) -> Result<String> {
    if name.is_empty() || !name.bytes().all(is_token) {
        return Err(Error::Rust(format!("invalid header name: {name:?}")));
    }
    name.make_ascii_lowercase();
    Ok(name)
}

fn owned_value(value: String) -> Result<String> {
    const WS: [char; 4] = [' ', '\t', '\r', '\n'];
    let trimmed = value.trim_matches(WS);
    if trimmed.bytes().any(|c| c == 0 || c == b'\r' || c == b'\n') {
        return Err(Error::Rust(format!("invalid header value: {trimmed:?}")));
    }
    Ok(if trimmed.len() == value.len() {
        value
    } else {
        trimmed.to_owned()
    })
}

impl Headers {
    fn with_native(native: Native) -> Self {
        Headers(Rc::new(Inner {
            native: RefCell::new(native),
            js: OnceCell::new(),
        }))
    }

    /// An empty header list.
    pub fn new() -> Result<Headers> {
        Ok(Self::with_native(Native::default()))
    }

    /// A copy of `init`.
    pub fn new_with_headers(init: &Headers) -> Result<Headers> {
        Ok(init.snapshot())
    }

    pub fn new_with_headers_init(init: &bindings::HeadersInit) -> Result<Headers> {
        Ok(bindings::Headers::new_with_headers_init(init)?.into())
    }

    pub fn new_with_iterable(init: &wasm_bindgen::JsValue) -> Result<Headers> {
        Ok(bindings::Headers::new_with_iterable(init)?.into())
    }

    pub fn new_with_record(init: &js_sys::Object<JsString>) -> Result<Headers> {
        Ok(bindings::Headers::new_with_record(init)?.into())
    }

    pub(crate) fn from_request(req: u32) -> Headers {
        Self::with_native(Native {
            store: Store::default(),
            source: Some(req),
            immutable: true,
        })
    }

    fn js_mode(&self) -> Option<&bindings::Headers> {
        self.0.js.get()
    }

    /// The JS `Headers` for this list, made on first use; from then on it holds the headers.
    pub fn as_js(&self) -> &bindings::Headers {
        self.0.js.get_or_init(|| {
            let mut native = self.0.native.borrow_mut();
            native.load();
            let js = bindings::Headers::new().expect("`new Headers()` cannot throw");
            for (name, value) in native.pairs() {
                let _ = js.append(name, value);
            }
            native.store = Store::default();
            js
        })
    }

    pub fn into_js(self) -> bindings::Headers {
        self.as_js().clone()
    }

    /// Runs `f` over the raw list: names lower case, in insertion order, not combined.
    pub(crate) fn with_list<R>(&self, f: impl FnOnce(&[(&str, &str)]) -> R) -> R {
        if let Some(js) = self.js_mode() {
            let list: Vec<(String, String)> = js
                .into_iter()
                .map(|(n, v)| (String::from(n), String::from(v)))
                .collect();
            let pairs: Vec<(&str, &str)> =
                list.iter().map(|(n, v)| (n.as_str(), v.as_str())).collect();
            return f(&pairs);
        }
        let mut native = self.0.native.borrow_mut();
        native.load();
        f(&native.pairs())
    }

    /// An independent copy, as `new Headers(headers)` makes. The list is shared until one
    /// side changes it.
    pub(crate) fn snapshot(&self) -> Headers {
        let store = if let Some(js) = self.js_mode() {
            let list = js
                .into_iter()
                .map(|(n, v)| (String::from(n), String::from(v)))
                .collect();
            Store::List(Rc::new(list))
        } else {
            let mut native = self.0.native.borrow_mut();
            native.load();
            native.store.clone()
        };
        Self::with_native(Native {
            store,
            source: None,
            immutable: false,
        })
    }

    fn edit(&self, f: impl FnOnce(&mut Vec<(String, String)>)) -> Result<()> {
        let mut native = self.0.native.borrow_mut();
        if native.immutable {
            return Err(Error::Rust("Can't modify immutable headers.".into()));
        }
        native.load();
        f(native.list_mut());
        Ok(())
    }

    pub fn get(&self, name: impl HeaderStr) -> Result<Option<String>> {
        if let Some(js) = self.js_mode() {
            return Ok(js.get(name.header_str().as_ref())?);
        }
        let name = name.header_str();
        let name = check_name(&name)?;
        Ok(self.with_list(|list| {
            let mut values = list
                .iter()
                .filter(|(n, _)| n.eq_ignore_ascii_case(name))
                .map(|(_, v)| *v);
            let first = values.next()?.to_owned();
            Some(values.fold(first, |mut acc, v| {
                acc.push_str(", ");
                acc.push_str(v);
                acc
            }))
        }))
    }

    pub fn has(&self, name: impl HeaderStr) -> Result<bool> {
        if let Some(js) = self.js_mode() {
            return Ok(js.has(name.header_str().as_ref())?);
        }
        let name = name.header_str();
        let name = check_name(&name)?;
        Ok(self.with_list(|list| list.iter().any(|(n, _)| n.eq_ignore_ascii_case(name))))
    }

    pub fn set(&self, name: impl HeaderStr, value: impl HeaderStr) -> Result<()> {
        if let Some(js) = self.js_mode() {
            return Ok(js.set(name.header_str().as_ref(), value.header_str().as_ref())?);
        }
        let name = owned_name(name.into_header_string())?;
        let value = owned_value(value.into_header_string())?;
        self.edit(|list| match list.iter().position(|(n, _)| same_name(n, &name)) {
            Some(i) => {
                list[i].1 = value;
                let mut j = i + 1;
                while j < list.len() {
                    if same_name(&list[j].0, &name) {
                        list.remove(j);
                    } else {
                        j += 1;
                    }
                }
            }
            None => list.push((name, value)),
        })
    }

    pub fn append(&self, name: impl HeaderStr, value: impl HeaderStr) -> Result<()> {
        if let Some(js) = self.js_mode() {
            return Ok(js.append(name.header_str().as_ref(), value.header_str().as_ref())?);
        }
        let name = owned_name(name.into_header_string())?;
        let value = owned_value(value.into_header_string())?;
        self.edit(|list| list.push((name, value)))
    }

    pub fn delete(&self, name: impl HeaderStr) -> Result<()> {
        if let Some(js) = self.js_mode() {
            return Ok(js.delete(name.header_str().as_ref())?);
        }
        let name = name.header_str();
        let name = check_name(&name)?;
        self.edit(|list| list.retain(|(n, _)| !n.eq_ignore_ascii_case(name)))
    }

    /// The headers as the Fetch standard iterates them: sorted by name, with repeated
    /// names combined except `set-cookie`.
    fn sorted(&self) -> Vec<(String, String)> {
        if let Some(js) = self.js_mode() {
            // A JS `Headers` already iterates in this order.
            return js
                .into_iter()
                .map(|(n, v)| (String::from(n), String::from(v)))
                .collect();
        }
        self.with_list(|pairs| {
            let mut list = pairs.to_vec();
            list.sort_by(|a, b| a.0.cmp(b.0));
            let mut out: Vec<(String, String)> = Vec::with_capacity(list.len());
            for (name, value) in list {
                match out.last_mut() {
                    Some(last) if last.0 == name && name != "set-cookie" => {
                        last.1.push_str(", ");
                        last.1.push_str(value);
                    }
                    _ => out.push((name.to_owned(), value.to_owned())),
                }
            }
            out
        })
    }

    pub fn entries(&self) -> std::vec::IntoIter<HeaderEntry> {
        self.sorted()
            .into_iter()
            .map(|(n, v)| HeaderEntry(n, v))
            .collect::<Vec<_>>()
            .into_iter()
    }

    pub fn keys(&self) -> std::vec::IntoIter<String> {
        self.sorted()
            .into_iter()
            .map(|(n, _)| n)
            .collect::<Vec<_>>()
            .into_iter()
    }

    pub fn values(&self) -> std::vec::IntoIter<String> {
        self.sorted()
            .into_iter()
            .map(|(_, v)| v)
            .collect::<Vec<_>>()
            .into_iter()
    }

    pub fn get_set_cookie(&self) -> Vec<String> {
        if let Some(js) = self.js_mode() {
            return js.get_set_cookie();
        }
        self.with_list(|list| {
            list.iter()
                .filter(|(n, _)| *n == "set-cookie")
                .map(|(_, v)| (*v).to_owned())
                .collect()
        })
    }
}

impl From<bindings::Headers> for Headers {
    fn from(js: bindings::Headers) -> Self {
        let headers = Self::with_native(Native::default());
        let _ = headers.0.js.set(js);
        headers
    }
}

impl From<Headers> for bindings::Headers {
    fn from(headers: Headers) -> Self {
        headers.into_js()
    }
}

impl std::ops::Deref for Headers {
    type Target = bindings::Headers;

    fn deref(&self) -> &bindings::Headers {
        self.as_js()
    }
}

impl<'a> IntoIterator for &'a Headers {
    type Item = (String, String);
    type IntoIter = std::vec::IntoIter<(String, String)>;

    fn into_iter(self) -> Self::IntoIter {
        self.sorted().into_iter()
    }
}

impl fmt::Debug for Headers {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_map().entries(self.sorted()).finish()
    }
}
