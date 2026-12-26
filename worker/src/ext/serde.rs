use serde::de::DeserializeOwned;
use serde::Serialize;

use js_sys::{JsString, Map, Object};
use wasm_bindgen::{JsCast, JsValue};

#[cfg(not(feature = "io-core"))]
use crate::ResponseInitBuilder;
use crate::{
    DurableObjectGetOptions, DurableObjectStorage, Error, Message, Request, Response, Result,
};

impl Request {
    /// Reads the body as JSON into `T`.
    pub async fn json_into<T: DeserializeOwned>(&self) -> Result<T> {
        Ok(serde_json::from_str(&self.text().await?)?)
    }
}

impl Response {
    /// Reads the body as JSON into `T`.
    pub async fn json_into<T: DeserializeOwned>(&self) -> Result<T> {
        Ok(serde_json::from_str(&self.text().await?)?)
    }
}

#[cfg(not(feature = "io-core"))]
impl ResponseInitBuilder {
    /// A body of `value` as `serde_json` writes it, defaulting to
    /// `content-type: application/json` as `Response.json()` does.
    pub fn from_json<T: Serialize + ?Sized>(self, value: &T) -> Result<Response> {
        let body = serde_json::to_string(value)?;
        let init = self.with_content_type("application/json")?;
        Ok(Response::new_with_str_and_init(body, &init)?)
    }
}

impl Message {
    /// Deserializes the message body.
    pub fn body_into<T: DeserializeOwned>(&self) -> Result<T> {
        Ok(serde_wasm_bindgen::from_value(self.body())?)
    }
}

impl DurableObjectStorage {
    /// `storage.get(key)` deserialized; `None` when the key is absent. Values go through
    /// `serde_wasm_bindgen` both ways, so a `put_serialized` value round-trips.
    pub async fn get_into<T: DeserializeOwned>(&self, key: &str) -> Result<Option<T>> {
        let value = self.get_typed::<JsValue>(key).await?;
        Ok(value.map(serde_wasm_bindgen::from_value).transpose()?)
    }

    /// [`get_into`](Self::get_into) with `DurableObjectGetOptions` (`allowConcurrency`, `noCache`).
    pub async fn get_into_with_options<T: DeserializeOwned>(
        &self,
        key: &str,
        options: &DurableObjectGetOptions,
    ) -> Result<Option<T>> {
        let value = self.get_with_options_typed::<JsValue>(key, options).await?;
        Ok(value.map(serde_wasm_bindgen::from_value).transpose()?)
    }

    /// `storage.put(key, value)` with `value` serialized through `serde_wasm_bindgen`;
    /// maps become `Map`s, which structured clone preserves.
    pub async fn put_serialized<T: Serialize + ?Sized>(&self, key: &str, value: &T) -> Result<()> {
        self.put(key, &serde_wasm_bindgen::to_value(value)?).await
    }

    /// `storage.put(entries)`: each field of `entries` (a struct or a map) is stored under
    /// its name, its value serialized as `put_serialized` would.
    pub async fn put_entries_serialized<T: Serialize + ?Sized>(&self, entries: &T) -> Result<()> {
        let entries = serde_wasm_bindgen::to_value(entries)?;
        // A `Map` has no own properties for the runtime to read entries from.
        let entries: Object = if entries.is_instance_of::<Map>() {
            Object::from_entries_typed(entries.unchecked_ref::<Map<JsString, JsValue>>())?
        } else if entries.is_object() {
            entries.unchecked_into()
        } else {
            return Err(Error::Rust("entries must be a struct or a map".into()));
        };
        self.put_with_entries(&entries).await
    }
}
