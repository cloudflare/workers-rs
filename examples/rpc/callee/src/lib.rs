//! The served side: a `Greeter` entrypoint, which the caller reaches through a
//! service binding, and a `Tally` Durable Object, which both Workers call.
#![cfg(any(js_sys_unstable_apis, target_arch = "wasm32"))]

use std::cell::Cell;

use futures_util::{stream, StreamExt};
use js_sys::{Date, JsString, Map, Number, RangeError};
use serde::{Deserialize, Serialize};
use wasm_bindgen::prelude::*;
use worker::rpc::{ExportsExt, RpcTarget, Serde, Stub};
use worker::*;

#[allow(clippy::all, dead_code)]
mod env;
use env::{Env, Exports};

#[derive(Deserialize)]
pub struct Order {
    item: String,
    tags: Vec<String>,
}

#[derive(Serialize)]
pub struct Summary {
    item: String,
    count: u32,
}

#[entrypoint]
pub struct Greeter {
    env: Env,
}

impl WorkerEntrypoint for Greeter {
    type Env = Env;

    fn new(_ctx: ExecutionContext, env: Env) -> Self {
        Self { env }
    }
}

#[entrypoint]
impl Greeter {
    pub fn greet(&self, name: String) -> String {
        format!("Hello, {name}")
    }

    pub fn add(&self, a: f64, b: f64) -> f64 {
        a + b
    }

    /// A `bigint` result.
    pub fn factorial(&self, n: u32) -> u64 {
        (1..=u64::from(n)).product()
    }

    /// Rejects with a `RangeError`, which the caller sees as one.
    pub fn fail(&self, message: String) -> Result<(), JsValue> {
        Err(RangeError::new(&message).into())
    }

    /// Rejects with a Rust-side error, which crosses as a plain `Error`.
    #[wasm_bindgen(js_name = failRust)]
    pub fn fail_rust(&self, message: String) -> Result<()> {
        Err(Error::Rust(message))
    }

    /// A serde argument and result.
    pub fn describe(&self, order: Serde<Order>) -> Result<Serde<Summary>> {
        let order = order.into_inner()?;
        Serde::new(&Summary {
            count: order.tags.len() as u32,
            item: order.item,
        })
    }

    /// An object passed by reference: the caller gets a stub of the counter.
    pub fn counter(&self, start: f64) -> RpcTarget {
        RpcTarget::new(Counter {
            value: Cell::new(start),
        })
    }

    /// A `Date` one second after `at`.
    pub fn later(&self, at: Date) -> Date {
        Date::new(&Number::from(at.get_time() + 1000.0).into())
    }

    pub fn reverse(&self, mut bytes: Vec<u8>) -> Vec<u8> {
        bytes.reverse();
        bytes
    }

    /// A `Map` of each letter of `word` to its count.
    pub fn letters(&self, word: String) -> Map<JsString, Number> {
        let mut counts = std::collections::BTreeMap::new();
        for c in word.chars() {
            *counts.entry(c.to_string()).or_insert(0.0) += 1.0;
        }
        let map = Map::new_typed();
        for (letter, count) in counts {
            map.set(&JsString::from(letter), &Number::from(count));
        }
        map
    }

    /// A byte stream of the numbers `from` down to 1, one line each.
    pub fn countdown(&self, from: u32) -> ReadableStream<js_sys::Uint8Array> {
        let lines = stream::iter((1..=from).rev()).map(|n| Ok::<_, Error>(format!("{n}\n")));
        readable_stream_from(lines)
    }

    /// The total of the bytes the caller streams.
    pub async fn sum(&self, stream: ReadableStream) -> Result<u32> {
        let mut bytes = ByteStream::from(stream);
        let mut total = 0;
        while let Some(chunk) = bytes.next().await {
            total += chunk?.iter().map(|&b| u32::from(b)).sum::<u32>();
        }
        Ok(total)
    }

    /// Calls the caller's function `f` back with `x` doubled.
    pub async fn apply(&self, f: JsValue, x: f64) -> Result<f64> {
        let value = f.invoke((x * 2.0,)).await?;
        value
            .as_f64()
            .ok_or_else(|| Error::Rust("the callback did not return a number".into()))
    }

    /// Calls `increment` on a counter the caller passes by reference.
    pub async fn bump(&self, counter: JsValue, by: f64) -> Result<f64> {
        let value = counter.call("increment", (by,)).await?;
        Ok(value.as_f64().unwrap_or_default())
    }

    /// The entrypoint calling the Durable Object, for the caller.
    pub async fn tally(&self, name: String, by: f64) -> Result<f64> {
        let stub = self.env.tally().get_by_name(name)?;
        stub.rpc().add(by).await
    }
}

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

    #[wasm_bindgen(getter)]
    pub fn value(&self) -> f64 {
        self.value.get()
    }
}

#[durable_object(fetch)]
pub struct Tally {
    state: DurableObjectState,
}

impl DurableObject for Tally {
    type Env = Env;

    fn new(state: DurableObjectState, _env: Env) -> Self {
        Self { state }
    }

    async fn fetch(&self, _req: Request) -> Result<Response> {
        let count = self.state.storage().get_typed::<f64>("count").await?;
        Response::builder().ok(format!("count={}", count.unwrap_or(0.0)))
    }
}

#[wasm_bindgen]
impl Tally {
    pub async fn add(&self, by: f64) -> Result<f64> {
        let storage = self.state.storage();
        let count = storage.get_typed::<f64>("count").await?.unwrap_or(0.0) + by;
        storage.put("count", count).await?;
        Ok(count)
    }
}

/// Calls this Worker's own `Greeter` through `ctx.exports`.
#[event(fetch)]
async fn fetch(_req: Request, _env: Env, ctx: ExecutionContext) -> Result<Response> {
    let exports: Exports = ctx.exports_as();
    let greeting = exports.greeter().greet("self").await?;
    Response::builder().ok(greeting)
}
