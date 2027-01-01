//! Ergonomics layered over the ts-gen-generated Vectorize bindings.
//!
//! The raw `#[wasm_bindgen]` surface (the [`Vectorize`] index handle plus the
//! [`VectorizeVector`], [`VectorizeQueryOptions`], [`VectorizeMatches`] types
//! and their builders) is generated from `types/vectorize.d.ts` into
//! [`crate::bindings::vectorize`] and re-exported here unchanged. This module
//! adds only what ts-gen can't infer:
//!
//! * the [`EnvBinding`] impl that backs [`Env::vectorize`](crate::Env::vectorize), and
//! * a handful of `f32`/serde conveniences. Embeddings are almost always
//!   `f32`, while the generated `number[]` overloads land on `f64`, and the
//!   freeform metadata/filter types come through as opaque JS objects.

use serde::{de::DeserializeOwned, Serialize};
use serde_wasm_bindgen::Serializer;
use wasm_bindgen::{JsCast, JsValue};

pub use crate::bindings::vectorize::*;
use crate::{env::EnvBinding, Result};

impl EnvBinding for Vectorize {
    const TYPE_NAME: &'static str = "VectorizeIndexImpl";

    // The runtime hands back an instance of workerd's internal
    // `VectorizeIndexImpl` class, but that name is an implementation detail
    // that has moved across Vectorize versions (the beta exposed
    // `VectorizeIndex`). As with `SendEmail`, we trust the object the runtime
    // provides for the configured binding and skip the `constructor.name`
    // check the default `EnvBinding::get` performs.
    fn get(val: JsValue) -> Result<Self> {
        Ok(val.unchecked_into())
    }
}

impl Vectorize {
    /// Similarity search using an `f32` embedding, the representation almost
    /// every model emits.
    ///
    /// Convenience over [`Vectorize::query_with_float32_array_and_options`]
    /// that converts the slice to a `Float32Array` for you. Build `options`
    /// with [`VectorizeQueryOptions::builder`] (or pass
    /// `&VectorizeQueryOptions::new()` for defaults).
    pub async fn query_f32(
        &self,
        vector: &[f32],
        options: &VectorizeQueryOptions,
    ) -> Result<VectorizeMatches> {
        let array = js_sys::Float32Array::from(vector);
        Ok(self
            .query_with_float32_array_and_options(&array, options)
            .await?)
    }
}

impl VectorizeVector {
    /// Build a vector from an `f32` embedding slice, the `f32` counterpart to
    /// the generated [`VectorizeVector::new_with_slice`] (which takes `&[f64]`).
    pub fn from_f32(id: &str, values: &[f32]) -> Self {
        Self::new(id, &js_sys::Float32Array::from(values))
    }

    /// Attach metadata serialized from any [`Serialize`] value, rather than
    /// hand-building the underlying JS object. `None` fields are omitted, since
    /// Vectorize metadata has no `null`.
    pub fn set_metadata_from<T: Serialize>(&self, metadata: &T) -> Result<()> {
        // Metadata must be a plain object, but maps serialize to a JS `Map` by default.
        let serializer = Serializer::new().serialize_maps_as_objects(true);
        self.set_metadata(&metadata.serialize(&serializer)?.unchecked_into());
        Ok(())
    }
}

impl VectorizeMatch {
    /// Deserialize this match's metadata into a typed value, when the query
    /// requested metadata (`returnMetadata`).
    pub fn metadata_into<T: DeserializeOwned>(&self) -> Result<Option<T>> {
        match self.metadata() {
            Some(obj) => Ok(Some(serde_wasm_bindgen::from_value(obj.into())?)),
            None => Ok(None),
        }
    }
}

impl VectorizeVectorMetadataFilter {
    /// Build a metadata filter from any [`Serialize`] value (e.g. a
    /// `serde_json::json!({ "genre": { "$in": ["comedy", "drama"] } })`).
    ///
    /// The upstream filter type is a TypeScript mapped type, which ts-gen
    /// can't translate into fields, so it surfaces as an opaque JS object;
    /// this is the ergonomic way to populate it. The operator keys can be
    /// written as string literals or via [`VectorizeVectorMetadataFilterOp::as_str`]
    /// / [`VectorizeVectorMetadataFilterCollectionOp::as_str`].
    ///
    /// The filter is serialized JSON-compatibly: maps as plain objects, `None`
    /// as `null`. Vectorize ignores a `Map`-shaped filter, and an `undefined`
    /// operand is dropped from the request, so either would silently return
    /// unfiltered results.
    pub fn from_serde<T: Serialize>(filter: &T) -> Result<Self> {
        Ok(filter
            .serialize(&Serializer::json_compatible())?
            .unchecked_into())
    }
}

impl VectorizeVectorMetadataFilterOp {
    /// The operator as its Vectorize filter key (e.g. `"$eq"`).
    ///
    /// wasm-bindgen emits a `to_str` for string enums but keeps it private, so
    /// we re-expose the mapping here for building filters with typed operators.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Eq => "$eq",
            Self::Ne => "$ne",
            Self::Lt => "$lt",
            Self::Lte => "$lte",
            Self::Gt => "$gt",
            Self::Gte => "$gte",
            // `__Invalid` (wasm-bindgen's hidden catch-all for unknown JS
            // strings) is unreachable for a locally-constructed operator.
            _ => "",
        }
    }
}

impl VectorizeVectorMetadataFilterCollectionOp {
    /// The collection operator as its Vectorize filter key (`"$in"` / `"$nin"`).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::In => "$in",
            Self::Nin => "$nin",
            _ => "",
        }
    }
}

#[cfg(test)]
mod send_check {
    // `Vectorize` is a raw `#[wasm_bindgen]` extern type, which wasm-bindgen
    // makes `Send + Sync`. This compile-time check guards against an upstream
    // regression, since the binding is awaited across `#[worker::send]` boundaries.
    use super::Vectorize;
    fn _assert_send<T: Send>() {}
    #[allow(dead_code)]
    fn _check() {
        _assert_send::<Vectorize>();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};
    use wasm_bindgen_test::*;

    fn json_of(value: &JsValue) -> Value {
        let text = String::from(js_sys::JSON::stringify(value).unwrap());
        serde_json::from_str(&text).unwrap()
    }

    #[wasm_bindgen_test]
    fn filter_keeps_null_operands() {
        for filter in [
            json!({ "genre": null }),
            json!({ "genre": { "$ne": null } }),
            json!({ "genre": { "$in": ["comedy", "drama"] }, "year": { "$gte": 2020 } }),
        ] {
            let js = VectorizeVectorMetadataFilter::from_serde(&filter).unwrap();
            assert_eq!(json_of(&js), filter);
        }
    }

    #[wasm_bindgen_test]
    fn metadata_is_a_plain_object_without_none_fields() {
        #[derive(Serialize)]
        struct Metadata {
            genre: &'static str,
            year: Option<u32>,
        }

        let vector = VectorizeVector::from_f32("doc-1", &[1.0]);
        vector
            .set_metadata_from(&Metadata {
                genre: "comedy",
                year: None,
            })
            .unwrap();
        assert_eq!(
            json_of(&vector.metadata().unwrap()),
            json!({ "genre": "comedy" })
        );

        vector
            .set_metadata_from(&json!({ "genre": "drama" }))
            .unwrap();
        assert_eq!(
            json_of(&vector.metadata().unwrap()),
            json!({ "genre": "drama" })
        );
    }
}
