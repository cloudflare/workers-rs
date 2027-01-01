//! The calling side: every route calls the callee's `Greeter` entrypoint or
//! its `Tally` Durable Object through the bindings generated from
//! `remote.d.ts`, and answers with what came back.
#![cfg(any(js_sys_unstable_apis, target_arch = "wasm32"))]

use futures_util::{stream, StreamExt};
use js_sys::{Date, Function, JsString, Number};
use serde::{Deserialize, Serialize};
use std::cell::Cell;
use std::sync::atomic::{AtomicU32, Ordering};
use wasm_bindgen::JsCast;

use wasm_bindgen::prelude::wasm_bindgen;
use worker::rpc::{PromiseExt, RpcTarget, Serde, Stub};
use worker::*;

#[allow(clippy::all, dead_code)]
mod remote;
use remote::{CounterStub, Env, Order};

fn text(body: impl Into<String>) -> Result<Response> {
    Response::builder().ok(body.into())
}

#[derive(Serialize)]
struct Item {
    item: String,
    tags: Vec<String>,
}

#[derive(Deserialize)]
struct Summary {
    item: String,
    count: u32,
}

#[event(fetch, respond_with_errors)]
async fn fetch(req: Request, env: Env, _ctx: ExecutionContext) -> Result<Response> {
    let name = Url::new(req.url())?
        .search_params()
        .get("name")
        .unwrap_or_default();
    let greeter = env.greeter();
    match req.path().as_str() {
        // Typed calls through the generated interface.
        "/greet" => text(greeter.greet("Ada").await?),
        "/add" => text(greeter.add(2.0, 3.0).await?.to_string()),
        "/factorial" => text(format!("{}", greeter.factorial(20.0).await?)),
        "/describe" => {
            let summary = greeter
                .describe(&Order::new("tea", &["hot", "green"]))
                .await?;
            text(format!("{} {}", summary.item(), summary.count()))
        }
        // Errors: a remote exception rejects the call with its class.
        "/fail" => match greeter.fail("too big").await {
            Ok(()) => text("no error"),
            Err(Error::Js(JsException::RangeError(e))) => {
                text(format!("RangeError {}", e.message()))
            }
            Err(e) => text(format!("other {e}")),
        },
        "/fail-rust" => match greeter.fail_rust("from rust").await {
            Ok(()) => text("no error"),
            Err(e) => text(e.to_string()),
        },
        "/missing" => match greeter.call("nope", ()).await {
            Ok(_) => text("no error"),
            Err(e) => text(e.to_string()),
        },
        // Calls by name, with serde values.
        "/dynamic" => {
            let sum = greeter.call("add", (4, 5)).await?;
            text(format!("{:?}", sum.as_f64()))
        }
        "/serde" => {
            let item = Item {
                item: "cake".into(),
                tags: vec!["sweet".into()],
            };
            let summary: Summary = greeter
                .call("describe", (Serde::new(&item)?,))
                .deserialize()
                .await?;
            text(format!("{} {}", summary.item, summary.count))
        }
        // Pipelining: increment() is sent with counter(), before it settles.
        "/pipeline" => {
            let counter = greeter.counter(10.0);
            let value = counter.pipeline().increment(5.0).await?;
            text(value.to_string())
        }
        "/pipeline-dynamic" => {
            let value = greeter
                .call("counter", (1,))
                .call("increment", (2,))
                .await?;
            text(format!("{:?}", value.as_f64()))
        }
        // A call that fails before it is sent: calls chained on it, by name
        // or typed, fail with its error.
        "/chain-failed" => {
            let failed = js_sys::Object::new().call("missing", ());
            let by_name = failed.call("next", ()).get("after").await;
            let counter = failed.cast::<CounterStub>();
            let method = counter.increment(1.0).await;
            let getter = counter.value().await.map_err(Error::from);
            counter.dispose()?;
            text(format!(
                "{} | {} | {}",
                by_name.unwrap_err(),
                method.unwrap_err(),
                getter.unwrap_err()
            ))
        }
        // An RpcTarget kept across calls, read through its getter, then disposed.
        "/target" => {
            let counter: CounterStub = greeter.counter(100.0).await?;
            counter.increment(1.0).await?;
            counter.increment(2.0).await?;
            let value = counter.value().await?;
            counter.dispose()?;
            let after = match counter.increment(1.0).await {
                Ok(_) => "still usable".to_owned(),
                Err(e) => e.to_string(),
            };
            text(format!("{} | {after}", value.value_of()))
        }
        // A counter this Worker serves: the callee calls it back, and the
        // runtime disposes the stub it was given when the call ends, which
        // frees the struct here.
        "/target-param" => {
            let before = DROPS.load(Ordering::Relaxed);
            let counter = RpcTarget::new(Counter {
                value: Cell::new(3.0),
            });
            let value = greeter.bump(&counter, 5.0).await?;
            drop(counter);
            // The runtime disposes it after the call settles, not before.
            let mut freed = 0;
            for _ in 0..50 {
                Delay::from(std::time::Duration::from_millis(20)).await;
                freed = DROPS.load(Ordering::Relaxed) - before;
                if freed > 0 {
                    break;
                }
            }
            text(format!("{value} freed {freed}"))
        }
        // Structured-clone types.
        "/date" => {
            let at = Date::new(&Number::from(1_700_000_000_000.0).into());
            let later = greeter.later(&at).await?;
            text(format!("{}", later.get_time()))
        }
        "/bytes" => {
            let bytes = greeter.reverse_with_slice(&[1, 2, 3, 250]).await?;
            text(format!("{:?}", bytes.to_vec()))
        }
        "/map" => {
            let map = greeter.letters("hello").await?;
            let l = map.get(&JsString::from("l")).map(|n| n.value_of());
            text(format!("size={} l={l:?}", map.size()))
        }
        // Streams in both directions.
        "/stream-out" => {
            let stream = greeter.countdown(3.0).await?;
            let mut bytes = ByteStream::from(stream);
            let mut body = Vec::new();
            while let Some(chunk) = bytes.next().await {
                body.extend(chunk?);
            }
            text(String::from_utf8_lossy(&body).replace('\n', " "))
        }
        "/stream-in" => {
            let chunks = stream::iter([vec![1u8, 2, 3], vec![4, 5]]).map(Ok::<_, Error>);
            let stream = readable_stream_from(chunks);
            text(greeter.sum(stream.unchecked_ref()).await?.to_string())
        }
        // A function passed by reference: the callee calls it back.
        "/callback" => {
            let f: Function<fn(Number) -> Number> =
                Function::from_fn(|x: Number| Number::from(x.value_of() + 1.0));
            text(greeter.apply(&f, 20.0).await?.to_string())
        }
        // The callee's Durable Object, directly and through the entrypoint.
        "/do" => {
            let stub = env.tally().get_by_name(name.as_str())?;
            text(stub.rpc().add(1.0).await?.to_string())
        }
        "/do-via-entrypoint" => text(greeter.tally(name.as_str(), 10.0).await?.to_string()),
        // The callee's fetch calls its own Greeter through `ctx.exports`.
        "/exports" => {
            let response = env.callee().fetch_with_str("http://callee/").await?;
            text(response.text().await?)
        }
        _ => Response::builder().error("Not Found", 404),
    }
}

static DROPS: AtomicU32 = AtomicU32::new(0);

#[wasm_bindgen]
pub struct Counter {
    value: Cell<f64>,
}

// A panic part way through `increment` leaves at worst a stale count, so the
// methods may be called again after one (`panic = "unwind"` builds ask).
impl std::panic::RefUnwindSafe for Counter {}

#[wasm_bindgen]
impl Counter {
    pub fn increment(&self, by: f64) -> f64 {
        self.value.set(self.value.get() + by);
        self.value.get()
    }
}

impl Drop for Counter {
    fn drop(&mut self) {
        DROPS.fetch_add(1, Ordering::Relaxed);
    }
}
