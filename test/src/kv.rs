use super::SomeSharedData;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use worker::{Env, KvError, Request, Response, Result};

macro_rules! kv_assert_eq {
    ($left: expr, $right: expr) => {{
        let left = &$left;
        let right = &$right;
        if left != right {
            Err(worker::Error::RustError(format!(
                "{:#?} != {:#?}",
                left, right
            )))
        } else {
            Ok(())
        }
    }};
}

#[worker::send]
pub async fn handle_post_key_value(
    req: Request,
    env: Env,
    _data: SomeSharedData,
) -> Result<Response> {
    let uri = req.url()?;
    let mut segments = uri.path_segments().unwrap();
    let key = segments.nth(1);
    let value = segments.next();
    let kv = env.kv("SOME_NAMESPACE")?;
    if let Some(key) = key {
        if let Some(value) = value {
            kv.put(key, value)?.execute().await?;
        }
    }

    Response::from_json(&kv.list().execute().await?)
}

const TEST_NAMESPACE: &str = "TEST";

#[worker::send]
pub async fn get(_req: Request, env: Env, _data: SomeSharedData) -> Result<Response> {
    let store = env.kv(TEST_NAMESPACE)?;
    let value = store.get("simple").text().await?;
    match value {
        Some(e) => Response::ok(e),
        None => Response::error("not found", 404),
    }
}

#[worker::send]
pub async fn get_not_found(_req: Request, env: Env, _data: SomeSharedData) -> Result<Response> {
    let store = env.kv(TEST_NAMESPACE)?;
    let value = store.get("not_found").text().await?;
    match value {
        Some(_) => Response::error("unexpected value present", 500),
        None => Response::ok("passed"),
    }
}

#[worker::send]
pub async fn list_keys(_req: Request, env: Env, _data: SomeSharedData) -> Result<Response> {
    let store = env.kv(TEST_NAMESPACE)?;
    let list_res = store.list().execute().await?;

    // TODO: Test cursor and things.
    kv_assert_eq!(list_res.keys.len(), 1)?;

    Response::ok("passed")
}

#[worker::send]
pub async fn put_simple(_req: Request, env: Env, _data: SomeSharedData) -> Result<Response> {
    let store = env.kv(TEST_NAMESPACE)?;
    store.put("put_a", "test")?.execute().await?;

    let val = store.get("put_a").text().await?.unwrap();
    kv_assert_eq!(val, "test")?;

    Response::ok("passed")
}

#[worker::send]
pub async fn put_metadata(_req: Request, env: Env, _data: SomeSharedData) -> Result<Response> {
    let store = env.kv(TEST_NAMESPACE)?;
    store.put("put_b", "test")?.metadata(100)?.execute().await?;

    let (val, meta) = store.get("put_b").text_with_metadata::<usize>().await?;
    kv_assert_eq!(val.unwrap(), "test")?;
    kv_assert_eq!(meta.unwrap(), 100)?;

    Response::ok("passed")
}

#[worker::send]
pub async fn put_expiration(_req: Request, env: Env, _data: SomeSharedData) -> Result<Response> {
    const EXPIRATION: u64 = 2_000_000_000;
    let store = env.kv(TEST_NAMESPACE)?;
    store
        .put("put_c", "test")?
        .expiration(EXPIRATION)
        .execute()
        .await?;

    let val = store.get("put_c").text().await?.unwrap();
    kv_assert_eq!(val, "test")?;

    let list = store.list().prefix("put_c".into()).execute().await?;
    let key = list
        .keys
        .into_iter()
        .find(|key| key.name == "put_c")
        .unwrap();
    kv_assert_eq!(key.expiration, Some(EXPIRATION))?;

    Response::ok("passed")
}

#[worker::send]
pub async fn put_metadata_struct(
    _req: Request,
    env: Env,
    _data: SomeSharedData,
) -> Result<Response> {
    #[derive(Debug, Default, Deserialize, Serialize, PartialEq, Clone)]
    pub struct TestStruct {
        pub a: String,
        pub b: usize,
    }

    let put_meta = TestStruct::default();

    let store = env.kv(TEST_NAMESPACE)?;
    store
        .put("put_d", "test")?
        .metadata(put_meta.clone())?
        .execute()
        .await?;

    let (val, meta) = store
        .get("put_d")
        .text_with_metadata::<TestStruct>()
        .await?;

    kv_assert_eq!(val.unwrap(), "test")?;
    kv_assert_eq!(meta.unwrap(), put_meta)?;

    Response::ok("passed")
}

/// A value with map-shaped fields, stored with the plain `KvStore::put`.
#[derive(Debug, Deserialize, Serialize, PartialEq, Clone)]
pub struct MapValue {
    pub id: String,
    pub map: HashMap<String, String>,
    pub value: serde_json::Value,
}

#[worker::send]
pub async fn put_struct_map(mut req: Request, env: Env, _data: SomeSharedData) -> Result<Response> {
    let input: MapValue = req.json().await?;

    let store = env.kv(TEST_NAMESPACE)?;
    store.put("put_struct_map", &input)?.execute().await?;

    let val = store.get("put_struct_map").json::<MapValue>().await?;
    kv_assert_eq!(val, Some(input))?;

    Response::ok("passed")
}

#[worker::send]
pub async fn get_json(_req: Request, env: Env, _data: SomeSharedData) -> Result<Response> {
    let store = env.kv(TEST_NAMESPACE)?;
    store
        .put("json_a", vec![1, 2, 3])?
        .metadata(7)?
        .execute()
        .await?;
    store
        .put("json_null", "null")?
        .metadata(8)?
        .execute()
        .await?;

    let a = Some(vec![1u32, 2, 3]);
    kv_assert_eq!(store.get("json_a").json::<Vec<u32>>().await?, a)?;
    kv_assert_eq!(store.get("json_null").json::<Vec<u32>>().await?, None)?;
    kv_assert_eq!(store.get("json_missing").json::<Vec<u32>>().await?, None)?;
    kv_assert_eq!(
        store
            .get("json_a")
            .json_with_metadata::<Vec<u32>, u32>()
            .await?,
        (a.clone(), Some(7))
    )?;
    kv_assert_eq!(
        store
            .get("json_null")
            .json_with_metadata::<Vec<u32>, u32>()
            .await?,
        (None, Some(8))
    )?;

    let keys = ["json_a", "json_null", "json_missing"];
    let values = store.get_bulk(&keys).json::<Vec<u32>>().await?;
    kv_assert_eq!(values.get("json_a").unwrap(), &a)?;
    kv_assert_eq!(values.get("json_null").unwrap(), &None)?;
    kv_assert_eq!(values.get("json_missing").unwrap(), &None)?;

    let values = store
        .get_bulk(&keys)
        .json_with_metadata::<Vec<u32>, u32>()
        .await?;
    kv_assert_eq!(values.get("json_a").unwrap(), &(a, Some(7)))?;
    kv_assert_eq!(values.get("json_null").unwrap(), &(None, Some(8)))?;
    kv_assert_eq!(values.get("json_missing").unwrap(), &(None, None))?;

    // Values `put` writes read back exactly, which `JSON.parse` can't do for
    // integers above 2^53 or for non-string map keys.
    let map = HashMap::from([(1u32, "one".to_string())]);
    store.put("json_u64", u64::MAX)?.execute().await?;
    store.put("json_map", &map)?.execute().await?;
    kv_assert_eq!(store.get("json_u64").json::<u64>().await?, Some(u64::MAX))?;
    kv_assert_eq!(
        store.get("json_map").json::<HashMap<u32, String>>().await?,
        Some(map.clone())
    )?;
    let values = store.get_bulk(&["json_u64"]).json::<u64>().await?;
    kv_assert_eq!(values.get("json_u64").unwrap(), &Some(u64::MAX))?;
    let values = store
        .get_bulk(&["json_map"])
        .json::<HashMap<u32, String>>()
        .await?;
    kv_assert_eq!(values.get("json_map").unwrap(), &Some(map))?;

    // A value that isn't JSON is a serialization error.
    store.put("json_bad", "not json")?.execute().await?;
    let single = store.get("json_bad").json::<Vec<u32>>().await;
    let bulk = store.get_bulk(&["json_bad"]).json::<Vec<u32>>().await;
    if !matches!(single, Err(KvError::Serialization(_)))
        || !matches!(bulk, Err(KvError::Serialization(_)))
    {
        return Response::error("expected a serialization error for a non-JSON value", 500);
    }

    Response::ok("passed")
}

#[worker::send]
pub async fn get_bulk(_req: Request, env: Env, _data: SomeSharedData) -> Result<Response> {
    let store = env.kv(TEST_NAMESPACE)?;
    store.put("bulk_a", "value_a")?.execute().await?;
    store.put("bulk_b", "value_b")?.execute().await?;

    let values = store
        .get_bulk(&["bulk_a", "bulk_b", "bulk_missing"])
        .text()
        .await?;
    kv_assert_eq!(values.get("bulk_a").unwrap(), &Some("value_a".to_string()))?;
    kv_assert_eq!(values.get("bulk_b").unwrap(), &Some("value_b".to_string()))?;
    kv_assert_eq!(values.get("bulk_missing").unwrap(), &None)?;

    Response::ok("passed")
}

#[worker::send]
pub async fn get_bulk_with_metadata(
    _req: Request,
    env: Env,
    _data: SomeSharedData,
) -> Result<Response> {
    let store = env.kv(TEST_NAMESPACE)?;
    store
        .put("bulk_meta_a", "value_a")?
        .metadata(100)?
        .execute()
        .await?;
    store.put("bulk_meta_b", "{\"n\":1}")?.execute().await?;
    let keys = ["bulk_meta_a", "bulk_meta_b", "bulk_meta_missing"];

    let values = store.get_bulk(&keys).text_with_metadata::<usize>().await?;
    kv_assert_eq!(
        values.get("bulk_meta_a").unwrap(),
        &(Some("value_a".to_string()), Some(100))
    )?;
    kv_assert_eq!(
        values.get("bulk_meta_b").unwrap(),
        &(Some("{\"n\":1}".to_string()), None)
    )?;
    kv_assert_eq!(values.get("bulk_meta_missing").unwrap(), &(None, None))?;

    let values = store
        .get_bulk(&keys[1..])
        .json_with_metadata::<serde_json::Value, usize>()
        .await?;
    kv_assert_eq!(
        values.get("bulk_meta_b").unwrap(),
        &(Some(serde_json::json!({"n": 1})), None)
    )?;
    kv_assert_eq!(values.get("bulk_meta_missing").unwrap(), &(None, None))?;

    Response::ok("passed")
}

#[worker::send]
pub async fn get_bulk_empty(_req: Request, env: Env, _data: SomeSharedData) -> Result<Response> {
    let store = env.kv(TEST_NAMESPACE)?;
    let empty: &[&str] = &[];
    let values = store.get_bulk(empty).text().await?;
    kv_assert_eq!(values.len(), 0)?;

    Response::ok("passed")
}

#[worker::send]
pub async fn get_bulk_limit(_req: Request, env: Env, _data: SomeSharedData) -> Result<Response> {
    let store = env.kv(TEST_NAMESPACE)?;
    let keys: Vec<String> = (0..101).map(|i| format!("key_{i}")).collect();
    let key_refs: Vec<&str> = keys.iter().map(|s| s.as_str()).collect();

    match store.get_bulk(&key_refs).text().await {
        Err(_) => Response::ok("passed"),
        Ok(_) => Response::error("expected error for >100 keys", 500),
    }
}
