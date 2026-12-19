use std::panic::AssertUnwindSafe;

use js_sys::{Function, JsString, Map, Promise};
use serde::Deserialize;
use wasm_bindgen::convert::Upcast;
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::future_to_promise;
use worker::*;

use crate::util::query;
use crate::Env;

#[durable_object(alarm)]
pub struct Tally {
    state: DurableObjectState,
    env: Env,
}

#[derive(Deserialize)]
struct Visit {
    id: u32,
    note: String,
}

#[derive(Deserialize)]
struct Hits {
    hits: u32,
    top: u32,
}

async fn count(storage: &DurableObjectStorage, key: &str) -> Result<f64> {
    Ok(storage.get_typed::<f64>(key).await?.unwrap_or(0.0))
}

fn listed(entries: Map<JsString, JsValue>) -> Result<Response> {
    let keys: Vec<String> = entries.keys().into_iter().map(String::from).collect();
    Response::builder().ok(format!("size={} keys={}", entries.size(), keys.join(",")))
}

impl Tally {
    async fn transaction(&self, storage: &DurableObjectStorage) -> Result<Response> {
        let closure: Function<fn(DurableObjectTransaction) -> Promise<JsValue>> =
            Function::once(|txn: DurableObjectTransaction| {
                future_to_promise(AssertUnwindSafe(async move {
                    let count = txn.get_typed::<f64>("count").await?.unwrap_or(0.0) + 1.0;
                    txn.put("count", count).await?;
                    Ok(JsValue::from(count))
                }))
            });
        let count = storage.transaction(&closure).await?;
        Response::builder().ok(format!("count={}", count.as_f64().unwrap_or_default()))
    }

    fn sql(&self, sql: &SqlStorage, route: &str, note: String) -> Result<Response> {
        sql.exec(
            "CREATE TABLE IF NOT EXISTS visits (id INTEGER PRIMARY KEY, note TEXT)",
            &[],
        )?;
        sql.exec("INSERT INTO visits (note) VALUES (?)", &[note.into()])?;
        let body = match route {
            "rows" => {
                let cursor = sql.exec_typed::<JsValue>(
                    "SELECT id, note FROM visits ORDER BY id DESC LIMIT ?",
                    &[3.into()],
                )?;
                let mut lines = Vec::new();
                for row in &cursor {
                    let visit: Visit = serde_wasm_bindgen::from_value(row)?;
                    lines.push(format!("{}:{}", visit.id, visit.note));
                }
                lines.join("\n")
            }
            "columns" => sql
                .exec("SELECT id, note FROM visits", &[])?
                .column_names()
                .join(","),
            "rows-read" => {
                let cursor = sql.exec("SELECT id, note FROM visits", &[])?;
                cursor.to_array()?;
                format!("rowsRead={}", cursor.rows_read())
            }
            "one" => {
                let cursor = sql.exec_typed::<JsValue>(
                    "SELECT COUNT(*) AS hits, MAX(id) AS top FROM visits",
                    &[],
                )?;
                let row: Hits = serde_wasm_bindgen::from_value(cursor.one()?)?;
                format!("hits={} top={}", row.hits, row.top)
            }
            _ => return Response::builder().error("Not Found", 404),
        };
        Response::builder().ok(body)
    }
}

#[wasm_bindgen]
impl Tally {
    /// Called over RPC through the stub.
    pub async fn add(&self, by: f64) -> Result<f64> {
        AssertUnwindSafe(async move {
            let storage = self.state.storage();
            let total = count(&storage, "count").await? + by;
            storage.put("count", total).await?;
            Ok(total)
        })
        .await
    }
}

#[wasm_bindgen]
extern "C" {
    type TallyStub;

    #[wasm_bindgen(method, catch)]
    async fn add(this: &TallyStub, by: f64) -> std::result::Result<JsValue, JsValue>;
}

impl DurableObject for Tally {
    type Env = Env;

    fn new(state: DurableObjectState, env: Env) -> Self {
        Self { state, env }
    }

    async fn fetch(&self, req: Request) -> Result<Response> {
        let storage = self.state.storage();
        let path = req.path();
        let segments: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).skip(1).collect();
        let body = match segments.as_slice() {
            ["increment"] => {
                let count = count(&storage, "count").await? + 1.0;
                storage.put("count", count).await?;
                format!("count={count}")
            }
            ["transaction"] => return self.transaction(&storage).await,
            ["list"] => {
                storage.put("count", 1).await?;
                storage.put("color", "teal").await?;
                return listed(storage.list().await?);
            }
            ["list-prefix"] => {
                storage.put("at:1", 1).await?;
                storage.put("at:2", 2).await?;
                storage.put("count", 1).await?;
                let options = DurableObjectListOptions::builder().prefix("at:").build();
                return listed(storage.list_with_options(&options).await?);
            }
            ["delete"] => {
                storage.put("color", "teal").await?;
                let deleted = storage.delete("color").await?;
                let again = storage.delete("color").await?;
                format!("deleted={deleted} again={again}")
            }
            ["delete-many"] => {
                storage.put("a", 1).await?;
                storage.put("b", 2).await?;
                let deleted = storage.delete_with_keys(&["a", "b", "c"]).await?;
                format!("deleted={deleted}")
            }
            ["sql", route] => return self.sql(&storage.sql(), route, query(&req, "note")?),
            ["alarm", "set"] => {
                storage.set_alarm(js_sys::Date::now() + 20.0).await?;
                "set".to_owned()
            }
            ["alarm", "fired"] => format!("alarms={}", count(&storage, "alarms").await?),
            ["env"] => self.env.greeting(),
            ["throw"] => {
                return Err(JsException::TypeError(js_sys::TypeError::new("tally refused")).into())
            }
            _ => return Response::builder().error("Not Found", 404),
        };
        Response::builder().ok(body)
    }

    async fn alarm(&self) -> Result<()> {
        let storage = self.state.storage();
        let alarms = count(&storage, "alarms").await? + 1.0;
        storage.put("alarms", alarms).await
    }
}

pub async fn handle(req: Request, env: Env, segments: &[&str]) -> Result<Response> {
    let stub = env.tally().get_by_name(query(&req, "name")?)?;
    match segments {
        ["rpc", "add"] => {
            let by = query(&req, "by")?.parse().unwrap_or_default();
            let total = stub.unchecked_ref::<TallyStub>().add(by).await?;
            Response::builder().ok(format!("total={}", total.as_f64().unwrap_or_default()))
        }
        ["throw"] => match stub.fetch_with_request::<JsValue>(req.upcast()).await {
            Err(e) => Response::builder().ok(e.to_string()),
            Ok(_) => Response::builder().ok("no error"),
        },
        _ => stub.fetch_with_request::<JsValue>(req.upcast()).await,
    }
}
