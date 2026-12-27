use wasm_bindgen::{JsCast, JsValue};

use crate::JsException;

/// The error type every binding in this crate returns through `?`.
///
/// Every caught JS value is classified through `JsException::from`, so a
/// thrown `TypeError` is `Js(JsException::TypeError(_))` whether or not the
/// binding documented it; `@throws` only narrows the binding's own
/// signature to `JsException`. `Rust` carries failures originating on the
/// Rust side.
#[derive(Debug)]
pub enum Error {
    Js(JsException),
    Rust(String),
    #[cfg(feature = "serde")]
    Serde(serde_json::Error),
}

pub type Result<T, E = Error> = core::result::Result<T, E>;

// A `Promise<T, Error>` rejection crosses the ABI as its `E`, so the error
// is read as the rejection reason it is built from.
impl wasm_bindgen::describe::WasmDescribe for Error {
    fn describe() {
        <JsValue as wasm_bindgen::describe::WasmDescribe>::describe()
    }
}

impl wasm_bindgen::convert::FromWasmAbi for Error {
    type Abi = <JsValue as wasm_bindgen::convert::FromWasmAbi>::Abi;

    unsafe fn from_abi(js: Self::Abi) -> Self {
        Error::from(unsafe { <JsValue as wasm_bindgen::convert::FromWasmAbi>::from_abi(js) })
    }
}

impl From<JsValue> for Error {
    fn from(value: JsValue) -> Self {
        Error::Js(JsException::from(value))
    }
}

impl From<JsException> for Error {
    fn from(error: JsException) -> Self {
        Error::Js(error)
    }
}

impl From<String> for Error {
    fn from(message: String) -> Self {
        Error::Rust(message)
    }
}

// Lets `?` pass through a `Result<T, Infallible>`, such as an axum `Router::call`.
impl From<core::convert::Infallible> for Error {
    fn from(never: core::convert::Infallible) -> Self {
        match never {}
    }
}

impl From<js_sys::Error> for Error {
    fn from(error: js_sys::Error) -> Self {
        Error::from(JsValue::from(error))
    }
}

impl From<std::io::Error> for Error {
    fn from(error: std::io::Error) -> Self {
        Error::Rust(error.to_string())
    }
}

impl From<core::str::Utf8Error> for Error {
    fn from(error: core::str::Utf8Error) -> Self {
        Error::Rust(error.to_string())
    }
}

impl From<std::string::FromUtf8Error> for Error {
    fn from(error: std::string::FromUtf8Error) -> Self {
        Error::Rust(error.to_string())
    }
}

impl From<&str> for Error {
    fn from(message: &str) -> Self {
        Error::Rust(message.to_string())
    }
}

#[cfg(feature = "serde")]
impl From<serde_json::Error> for Error {
    fn from(error: serde_json::Error) -> Self {
        Error::Serde(error)
    }
}

#[cfg(feature = "serde")]
impl From<serde_wasm_bindgen::Error> for Error {
    fn from(error: serde_wasm_bindgen::Error) -> Self {
        Error::from(JsValue::from(error))
    }
}

#[cfg(feature = "serde")]
impl From<serde_urlencoded::de::Error> for Error {
    fn from(error: serde_urlencoded::de::Error) -> Self {
        Error::Rust(error.to_string())
    }
}

#[cfg(feature = "url")]
impl From<url::ParseError> for Error {
    fn from(error: url::ParseError) -> Self {
        Error::Rust(error.to_string())
    }
}

impl From<Error> for JsValue {
    fn from(error: Error) -> Self {
        match error {
            Error::Js(error) => error.into(),
            other => js_sys::Error::new(&other.to_string()).into(),
        }
    }
}

impl core::fmt::Display for Error {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Error::Js(error) => {
                let value: &JsValue = error.as_ref();
                match value.dyn_ref::<js_sys::Error>() {
                    Some(e) => write!(f, "{}: {}", e.name(), e.message()),
                    None => error.fmt(f),
                }
            }
            Error::Rust(message) => f.write_str(message),
            #[cfg(feature = "serde")]
            Error::Serde(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for Error {}
