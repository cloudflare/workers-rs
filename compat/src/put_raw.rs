use crate::Env;
use js_sys::Uint8Array;
use std::collections::HashMap;
use wasm_bindgen::convert::Upcast;
use wasm_bindgen::prelude::*;
use worker::*;

use crate::SomeSharedData;

#[durable_object]
pub struct PutRawTestObject {
    state: DurableObjectState,
}

impl PutRawTestObject {
    async fn put_raw(&self) -> Result<()> {
        let storage = self.state.storage();
        let bytes = Uint8Array::new_with_length(3);
        bytes.copy_from(b"123");
        storage.put("bytes", &bytes).await?;
        let bytes: Vec<u8> = storage
            .get_into("bytes")
            .await?
            .expect("get after put yielded nothing");
        storage.delete("bytes").await?;
        assert_eq!(
            bytes, b"123",
            "eficient serialization of bytes is not preserved"
        );
        Ok(())
    }

    async fn put_multiple_raw(&self) -> Result<()> {
        const BAR: &[u8] = b"bar";
        let storage = self.state.storage();
        let entries = js_sys::Object::from_iter([("foo", Uint8Array::from(BAR))]);
        storage.put_with_entries(&entries).await?;

        assert_eq!(
            storage
                .get_into::<Vec<u8>>("foo")
                .await?
                .expect("get('foo') yielded nothing"),
            BAR,
            "Didn't get the right thing with put_multiple_raw"
        );

        Ok(())
    }

    async fn put_multiple_map(&self) -> Result<()> {
        let storage = self.state.storage();
        let values = HashMap::from([("map_one", 1), ("map_two", 2)]);
        storage.put_entries_serialized(&values).await?;

        assert_eq!(
            storage.get_into::<i32>("map_one").await?,
            Some(1),
            "Didn't store the first entry of a map with put_entries_serialized"
        );
        assert_eq!(
            storage.get_into::<i32>("map_two").await?,
            Some(2),
            "Didn't store the second entry of a map with put_entries_serialized"
        );

        // Only the entries container becomes an object: each value is stored as
        // `put_serialized` stores it.
        let nested = HashMap::from([(1u32, "a".to_string())]);
        storage.put_serialized("single", &nested).await?;
        storage
            .put_entries_serialized(&HashMap::from([("multiple", &nested)]))
            .await?;
        for key in ["single", "multiple"] {
            let stored = storage.get_typed::<JsValue>(key).await?;
            assert!(
                stored.is_some_and(|value| value.is_instance_of::<js_sys::Map>()),
                "Didn't store the map under '{key}' as a Map"
            );
        }
        assert_eq!(
            storage.get_into::<HashMap<u32, String>>("multiple").await?,
            Some(nested),
            "Didn't round-trip a map value stored with put_entries_serialized"
        );

        assert!(
            storage.put_entries_serialized(&1).await.is_err(),
            "Didn't reject entries that are neither a struct nor a map"
        );
        for key in ["map_one", "map_two", "single", "multiple"] {
            storage.delete(key).await?;
        }

        Ok(())
    }
}

impl DurableObject for PutRawTestObject {
    type Env = Env;

    fn new(state: DurableObjectState, _env: Env) -> PutRawTestObject {
        Self { state }
    }

    async fn fetch(&self, _req: Request) -> Result<Response> {
        self.put_raw().await?;
        self.put_multiple_raw().await?;
        self.put_multiple_map().await?;

        Response::builder().ok("ok")
    }
}

pub(crate) async fn handle_put_raw(
    req: Request,
    env: Env,
    _data: SomeSharedData,
) -> Result<Response> {
    let namespace = env.put_raw_test_object();
    let id = namespace.new_unique_id()?;
    let stub = namespace.get(&id)?;
    stub.fetch_with_request::<JsValue>(req.upcast()).await
}
