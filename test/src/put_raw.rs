use std::collections::HashMap;
use std::convert::TryFrom;
use worker::{
    durable_object,
    js_sys::{self, Uint8Array},
    wasm_bindgen::{self, JsCast, JsValue},
    DurableObject, Env, Request, Response, Result, State,
};

use crate::SomeSharedData;

#[durable_object]
pub struct PutRawTestObject {
    state: State,
}

impl PutRawTestObject {
    async fn put_raw(&self) -> Result<()> {
        let storage = self.state.storage();
        let bytes = Uint8Array::new_with_length(3);
        bytes.copy_from(b"123");
        storage.put_raw("bytes", bytes).await?;
        let bytes = storage
            .get::<Vec<u8>>("bytes")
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
        let obj = js_sys::Object::new();
        let value = Uint8Array::new_with_length(u32::try_from(BAR.len()).unwrap());
        value.copy_from(BAR);
        js_sys::Reflect::set(&obj, &JsValue::from_str("foo"), &value.into())?;
        storage.put_multiple_raw(obj).await?;

        assert_eq!(
            storage
                .get::<Vec<u8>>("foo")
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
        storage.put_multiple(values).await?;

        assert_eq!(
            storage.get::<i32>("map_one").await?,
            Some(1),
            "Didn't store the first entry of a map with put_multiple"
        );
        assert_eq!(
            storage.get::<i32>("map_two").await?,
            Some(2),
            "Didn't store the second entry of a map with put_multiple"
        );
        storage.delete_multiple(vec!["map_one", "map_two"]).await?;

        // Only the entries container becomes an object: each value is stored as `put` stores it.
        let nested = HashMap::from([(1u32, "a".to_string())]);
        storage.put("single", &nested).await?;
        storage
            .put_multiple(HashMap::from([("multiple", &nested)]))
            .await?;
        let stored = storage.get_multiple(vec!["single", "multiple"]).await?;
        for key in ["single", "multiple"] {
            assert!(
                stored.get(&key.into()).is_instance_of::<js_sys::Map>(),
                "Didn't store the map under '{key}' as a Map"
            );
        }
        assert_eq!(
            storage.get::<HashMap<u32, String>>("multiple").await?,
            Some(nested),
            "Didn't round-trip a map value stored with put_multiple"
        );

        storage
            .transaction(
                |txn| async move { txn.put_multiple(HashMap::from([("txn_one", 1)])).await },
            )
            .await?;
        assert_eq!(
            storage.get::<i32>("txn_one").await?,
            Some(1),
            "Didn't store the entry of a map with Transaction::put_multiple"
        );

        assert!(
            storage.put_multiple(1).await.is_err(),
            "Didn't reject entries that are neither a struct nor a map"
        );
        storage
            .delete_multiple(vec!["single", "multiple", "txn_one"])
            .await?;

        Ok(())
    }
}

impl DurableObject for PutRawTestObject {
    fn new(state: State, _env: Env) -> Self {
        Self { state }
    }

    async fn fetch(&self, _: Request) -> Result<Response> {
        self.put_raw().await?;
        self.put_multiple_raw().await?;
        self.put_multiple_map().await?;

        Response::ok("ok")
    }
}

#[worker::send]
pub(crate) async fn handle_put_raw(
    req: Request,
    env: Env,
    _data: SomeSharedData,
) -> Result<Response> {
    let namespace = env.durable_object("PUT_RAW_TEST_OBJECT")?;
    let id = namespace.unique_id()?;
    let stub = id.get_stub()?;
    stub.fetch_with_request(req).await
}
