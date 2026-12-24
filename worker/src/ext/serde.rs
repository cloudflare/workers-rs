use serde::de::DeserializeOwned;
use serde::Serialize;

use js_sys::Object;
use wasm_bindgen::{JsCast, JsValue};

use crate::{
    DurableObjectGetOptions, DurableObjectStorage, Message, Request, Response, ResponseInitBuilder,
    Result,
};

impl Request {
    /// Reads the body as JSON into `T`.
    pub async fn json_into<T: DeserializeOwned>(&self) -> Result<T> {
        json_from_body(&self.bytes().await?.to_vec())
    }
}

impl Response {
    /// Reads the body as JSON into `T`.
    pub async fn json_into<T: DeserializeOwned>(&self) -> Result<T> {
        json_from_body(&self.bytes().await?.to_vec())
    }
}

/// Parses a JSON body straight from its bytes, skipping the UTF-8 decode to a JS string
/// that `text()` makes and the re-encode back. Like `text()`, ignores a UTF-8 byte order
/// mark.
fn json_from_body<T: DeserializeOwned>(body: &[u8]) -> Result<T> {
    let body = body.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(body);
    Ok(serde_json::from_slice(body)?)
}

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

    /// `storage.put(entries)`: each field of `entries` (a struct or a string-keyed map) is
    /// stored under its name, its value serialized as `put_serialized` would.
    pub async fn put_entries_serialized<T: Serialize + ?Sized>(&self, entries: &T) -> Result<()> {
        let serializer = serde_wasm_bindgen::Serializer::new().serialize_maps_as_objects(true);
        let entries: Object = entries.serialize(&serializer)?.unchecked_into();
        self.put_with_entries(&entries).await
    }
}

#[cfg(test)]
mod tests {
    use super::json_from_body;

    #[test]
    fn json_from_body_ignores_a_byte_order_mark() {
        let value: Vec<u32> = json_from_body(b"\xEF\xBB\xBF[1, 2]").unwrap();
        assert_eq!(value, [1, 2]);
        let value: String = json_from_body("\"caf\u{e9}\"".as_bytes()).unwrap();
        assert_eq!(value, "caf\u{e9}");
    }
}
