//! Full JSRPC client & server compatibility implementation (`jsrpc.spec.ts`, 22 tests):
//! - `LocalCounter` and `LocalSub` (`#[rpc_target]`)
//! - `RpcService` (`#[entrypoint]`) and `RpcObject` (`#[durable_object]`)
//! - Client routes calling `env.helper_rpc_ep()` (`RpcProvider` on `helper`).

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use js_sys::{
    Array, Date, Function, JsOption, JsString, Map, Number, Object, Promise, RangeError, Reflect,
    RegExp, Set, TypeError, Uint8Array, Undefined,
};
use wasm_bindgen::prelude::*;
use worker::*;

use crate::env::{RpcCounterStub, RpcCounterTarget, RpcProviderStubKind};
use crate::util::query;
use crate::Env;

type TransformFn =
    Function<fn(JsValue, TransformStreamDefaultController) -> JsOption<Promise<Undefined>>>;
type StartFn = Function<fn(ReadableStreamDefaultController) -> JsOption<Promise<Undefined>>>;
type WriteFn =
    Function<fn(JsValue, WritableStreamDefaultController) -> JsOption<Promise<Undefined>>>;

fn json_obj(entries: &[(&str, JsValue)]) -> Result<Object> {
    let obj = Object::new();
    for (k, v) in entries {
        Reflect::set(&obj, *k, v)?;
    }
    Ok(obj)
}

fn json_res(entries: &[(&str, JsValue)]) -> Result<Response> {
    let val: JsValue = json_obj(entries)?.into();
    Ok(Response::json(&val)?)
}

fn read_prefix(props: &JsValue) -> Option<String> {
    props
        .dyn_ref::<Object>()
        .and_then(|o| Reflect::get::<JsValue, _>(o, "prefix").ok().flatten())
        .and_then(|v| v.as_string())
}

// --- RpcTarget classes ---

#[rpc_target]
pub struct LocalCounter {
    n: Cell<f64>,
}

#[rpc_target]
impl LocalCounter {
    pub fn increment(&self, by: Option<f64>) -> f64 {
        let next = self.n.get() + by.unwrap_or(1.0);
        self.n.set(next);
        next
    }

    #[wasm_bindgen(getter)]
    pub fn value(&self) -> f64 {
        self.n.get()
    }
}

impl LocalCounter {
    pub fn with_initial(initial: f64) -> Self {
        Self {
            n: Cell::new(initial),
        }
    }
}

#[rpc_target]
pub struct LocalSub {
    tag: String,
}

#[rpc_target]
impl LocalSub {
    pub fn read(&self) -> String {
        format!("do-sub:{}", self.tag)
    }
}

// --- RpcService (named WorkerEntrypoint serving advanced JSRPC) ---

#[entrypoint]
pub struct RpcService {
    ctx: ExecutionContext,
    env: Env,
}

impl WorkerEntrypoint for RpcService {
    type Env = Env;

    fn new(ctx: ExecutionContext, env: Env) -> Self {
        Self { ctx, env }
    }
}

#[entrypoint]
impl RpcService {
    #[wasm_bindgen(getter)]
    pub fn label(&self) -> String {
        let prefix = read_prefix(&self.ctx.props()).unwrap_or_else(|| "none".to_owned());
        format!("rpc-service:{prefix}")
    }

    #[wasm_bindgen(getter)]
    pub fn computed(&self) -> String {
        format!("computed:{}", self.env.greeting())
    }

    #[wasm_bindgen(js_name = "makeCounter")]
    pub fn make_counter(&self, initial: f64) -> JsValue {
        into_rpc_target(LocalCounter::with_initial(initial))
    }

    #[wasm_bindgen(js_name = "applyCallback")]
    pub async fn apply_callback(&self, func: JsValue, value: String) -> Result<String> {
        let res = call_rpc_fn(&func, &JsValue::from_str(&value));
        let resolved = Promise::<JsValue>::resolve(&res).await?;
        Ok(resolved.as_string().unwrap_or_default())
    }

    #[wasm_bindgen(js_name = "makeMultiplier")]
    pub fn make_multiplier(&self, factor: f64) -> JsValue {
        let cb: Function<fn(f64) -> f64> = Function::from_fn(move |v: f64| factor * v);
        cb.into()
    }

    #[wasm_bindgen(js_name = "upperStream")]
    pub fn upper_stream(&self, stream: ReadableStream) -> Result<ReadableStream> {
        let decoder = TextDecoder::new()?;
        let encoder = TextEncoder::new()?;
        let transform: TransformFn = Function::from_fn(
            move |chunk: JsValue, ctrl: TransformStreamDefaultController| {
                let bytes: Uint8Array = chunk.unchecked_into();
                let text = decoder
                    .decode_with_input(&bytes)
                    .unwrap_or_default()
                    .to_uppercase();
                if let Ok(out) = encoder.encode_with_input(text) {
                    let _ = ctrl.enqueue_with_chunk(out.into());
                }
                JsOption::new()
            },
        );
        let transformer = Transformer::builder_typed().transform(&transform).build();
        let ts = TransformStream::new_with_transformer(&transformer)?;
        stream.pipe_through(ts.unchecked_ref())
    }

    #[wasm_bindgen(js_name = "handleRpcRequest")]
    pub async fn handle_rpc_request(&self, request: Request) -> Result<Response> {
        let method = request.method();
        let hdr = request.headers().get("x-rpc")?.unwrap_or_default();
        let body = request.text().await?.to_uppercase();
        Response::builder()
            .status(202)
            .header("x-rpc-reply", hdr)?
            .ok(format!("{method}:{body}"))
    }

    #[wasm_bindgen(js_name = "roundTrip")]
    pub fn round_trip(&self, value: JsValue) -> JsValue {
        value
    }

    pub fn fail(&self, kind: String, message: String) -> std::result::Result<(), JsValue> {
        if kind == "range" {
            Err(RangeError::new(&message).into())
        } else {
            Err(TypeError::new(&message).into())
        }
    }
}

// --- RpcObject (Durable Object serving RpcTarget + typed RPC errors) ---

#[durable_object]
pub struct RpcObject {}

impl DurableObject for RpcObject {
    type Env = Env;

    fn new(_state: DurableObjectState, _env: Env) -> Self {
        Self {}
    }

    async fn fetch(&self, _req: Request) -> Result<Response> {
        Response::builder().ok("ok")
    }
}

#[wasm_bindgen]
impl RpcObject {
    #[wasm_bindgen(js_name = "makeSub")]
    pub fn make_sub(&self, tag: String) -> JsValue {
        into_rpc_target(LocalSub { tag })
    }

    pub fn fail(&self, message: String) -> std::result::Result<(), JsValue> {
        Err(RangeError::new(&message).into())
    }
}

// --- Client-side JSRPC routes (calling env.helper_rpc_ep() = RpcProvider on helper) ---

fn make_bytes_stream(a: String, b: String) -> Result<ReadableStream> {
    let start: StartFn = Function::once(move |ctrl: ReadableStreamDefaultController| {
        let _ = ctrl.enqueue_with_chunk(Uint8Array::from(a.as_bytes()).into());
        let _ = ctrl.enqueue_with_chunk(Uint8Array::from(b.as_bytes()).into());
        let _ = ctrl.close();
        JsOption::new()
    });
    let source = UnderlyingSource::builder_typed().start(&start).build();
    ReadableStream::new_with_underlying_source(&source)
}

pub async fn handle(req: Request, env: Env, segments: &[&str]) -> Result<Response> {
    let rpc = env.helper_rpc_ep();
    match segments {
        ["client", "counter"] => {
            let initial: f64 = query(&req, "initial")?.parse().unwrap_or(0.0);
            let a: f64 = query(&req, "a")?.parse().unwrap_or(1.0);
            let b: f64 = query(&req, "b")?.parse().unwrap_or(1.0);
            let counter = RpcStub::new(rpc.make_counter(initial).await?);
            let first = counter.increment_with_by(a).await?;
            let second = counter.increment_with_by(b).await?;
            let value = counter.value().await?.value_of();
            json_res(&[
                ("first", JsValue::from_f64(first)),
                ("second", JsValue::from_f64(second)),
                ("value", JsValue::from_f64(value)),
            ])
        }
        ["client", "dup-dispose"] => {
            let id = query(&req, "id")?;
            let t1 = RpcStub::new(rpc.make_tracked(id).await?);
            let t2 = t1.dup();
            let raw_t1 = t1.clone_ref_for_test();
            t1.dispose();
            let disposed_failed = raw_t1.ping().await.is_err();
            let copy_reply = t2.ping().await?;
            t2.dispose();
            json_res(&[
                ("disposedFailed", JsValue::from_bool(disposed_failed)),
                ("copyReply", JsValue::from_str(&copy_reply)),
            ])
        }
        ["client", "pipeline"] => {
            let initial: f64 = query(&req, "initial")?.parse().unwrap_or(0.0);
            let by: f64 = query(&req, "by")?.parse().unwrap_or(1.0);
            let x: f64 = query(&req, "x")?.parse().unwrap_or(0.0);
            // Single round-trip pipelined call without awaiting make_counter first.
            let pipelined = rpc
                .make_counter(initial)
                .pipeline::<RpcCounterStub>()
                .increment_with_by(by)
                .await?;
            let doubled = rpc.nested().double(x).await?;
            json_res(&[
                ("pipelined", JsValue::from_f64(pipelined)),
                ("doubled", JsValue::from_f64(doubled)),
            ])
        }
        ["client", "properties"] => {
            let label = String::from(rpc.label().await?);
            let computed = String::from(rpc.computed().await?);
            let nested_tag = String::from(rpc.nested().tag().await?);
            json_res(&[
                ("label", JsValue::from_str(&label)),
                ("computed", JsValue::from_str(&computed)),
                ("nestedTag", JsValue::from_str(&nested_tag)),
            ])
        }
        ["client", "callback"] => {
            let arg = query(&req, "arg")?;
            let cb: Function<fn(JsString) -> JsValue> = Function::from_fn(|s: JsString| {
                JsValue::from_str(&format!("cb:{}", String::from(s).to_uppercase()))
            });
            let single = rpc.invoke_callback(&cb, &arg).await?;
            let mapped_vec = rpc.map_with(&["a", arg.as_str()], &cb).await?;
            let mapped = Array::new();
            for item in mapped_vec {
                mapped.push(&JsValue::from_str(&item));
            }
            json_res(&[
                ("single", JsValue::from_str(&single)),
                ("mapped", mapped.into()),
            ])
        }
        ["client", "returned-fn"] => {
            let base: f64 = query(&req, "base")?.parse().unwrap_or(0.0);
            let x: f64 = query(&req, "x")?.parse().unwrap_or(0.0);
            let adder = RpcStub::new(rpc.make_adder(base).await?);
            let sum = call_rpc_fn(adder.as_ref(), &Number::from(x).into())
                .unchecked_into::<Promise<Number>>()
                .await?
                .value_of();
            Response::builder().ok(format!("{}", sum as i64))
        }
        ["client", "pass-target"] => {
            let initial: f64 = query(&req, "initial")?.parse().unwrap_or(0.0);
            let a: f64 = query(&req, "a")?.parse().unwrap_or(0.0);
            let b: f64 = query(&req, "b")?.parse().unwrap_or(0.0);
            let local = into_rpc_target(LocalCounter::with_initial(initial));
            let total = rpc
                .drive_target(local.unchecked_ref::<RpcCounterTarget>(), &[a, b])
                .await?;
            Response::builder().ok(format!("{}", total as i64))
        }
        ["client", "rich-types"] => {
            let iso = query(&req, "iso")?;
            let key = query(&req, "key")?;
            let val = query(&req, "val")?;
            let date = Date::new(&JsValue::from_str(&iso));
            let re = RegExp::new("abc", "gi");
            let map: Map<JsValue, JsValue> = Map::new();
            map.set(&JsValue::from_str(&key), &JsValue::from_str(&val));
            let set: Set<JsValue> = Set::new();
            set.add(&JsValue::from_str(&key));
            set.add(&JsValue::from_str(&val));
            let bytes = Uint8Array::from(&[9u8, 8, 7][..]);
            let payload: JsValue = json_obj(&[
                ("date", date.into()),
                ("re", re.into()),
                ("map", map.into()),
                ("set", set.into()),
                ("bytes", bytes.into()),
            ])?
            .into();
            let rt = rpc.round_trip(&payload).await?;
            let rt_obj: &Object = rt.unchecked_ref();
            let rt_date = Reflect::get::<JsValue, _>(rt_obj, "date")?
                .and_then(|v| v.dyn_into::<Date>().ok())
                .map(|d| d.to_iso_string())
                .unwrap_or_else(|| "not-date".to_owned());
            let rt_re = Reflect::get::<JsValue, _>(rt_obj, "re")?
                .and_then(|v| v.dyn_into::<RegExp>().ok())
                .map(|r| format!("{}/{}", r.source(), r.flags()))
                .unwrap_or_else(|| "not-re".to_owned());
            let rt_map = Reflect::get::<JsValue, _>(rt_obj, "map")?
                .and_then(|v| v.dyn_into::<Map<JsValue, JsValue>>().ok())
                .and_then(|m| m.get(&JsValue::from_str(&key)))
                .and_then(|v| v.as_string())
                .unwrap_or_else(|| "not-map".to_owned());
            let rt_set = Array::new();
            if let Some(s) = Reflect::get::<JsValue, _>(rt_obj, "set")?
                .and_then(|v| v.dyn_into::<Set<JsValue>>().ok())
            {
                for v in s.values() {
                    rt_set.push(&v);
                }
            }
            let rt_bytes = Array::new();
            if let Some(u) = Reflect::get::<JsValue, _>(rt_obj, "bytes")?
                .and_then(|v| v.dyn_into::<Uint8Array>().ok())
            {
                for b in u.to_vec() {
                    rt_bytes.push(&JsValue::from_f64(f64::from(b)));
                }
            }
            json_res(&[
                ("date", JsValue::from_str(&rt_date)),
                ("re", JsValue::from_str(&rt_re)),
                ("map", JsValue::from_str(&rt_map)),
                ("set", rt_set.into()),
                ("bytes", rt_bytes.into()),
            ])
        }
        ["client", "readable-stream"] => {
            let rs = make_bytes_stream(query(&req, "a")?, query(&req, "b")?)?;
            let out_stream = rpc.upper_stream(&rs).await?;
            let text = Response::new_with_readable_stream(out_stream.unchecked_ref())?
                .text()
                .await?;
            Response::builder().ok(text)
        }
        ["client", "writable-stream"] => {
            let acc = Rc::new(RefCell::new(String::new()));
            let acc_w = acc.clone();
            let decoder = TextDecoder::new()?;
            let write_fn: WriteFn = Function::from_fn(
                move |chunk: JsValue, _ctrl: WritableStreamDefaultController| {
                    let bytes: Uint8Array = chunk.unchecked_into();
                    if let Ok(s) = decoder.decode_with_input(&bytes) {
                        acc_w.borrow_mut().push_str(&s);
                    }
                    JsOption::new()
                },
            );
            let sink = UnderlyingSink::builder_typed().write(&write_fn).build();
            let ws = WritableStream::new_with_underlying_sink(&sink)?;
            let a = query(&req, "a")?;
            let b = query(&req, "b")?;
            rpc.write_to_stream(&ws, &[a.as_str(), b.as_str()]).await?;
            let out = acc.borrow().clone();
            Response::builder().ok(out)
        }
        ["client", "request-response"] => {
            let headers = Headers::new()?;
            headers.set("x-in", query(&req, "hdr")?)?;
            let init = RequestInit::builder()
                .method("POST")
                .headers_with_headers(&headers)
                .body_with_str(query(&req, "body")?)
                .build();
            let outbound = Request::new_with_str_and_init("http://x/in", &init)?;
            let resp = rpc.transform_request(outbound.unchecked_ref()).await?;
            let status = resp.status();
            let header = resp.headers().get("x-out")?.unwrap_or_default();
            let body = resp.text().await?;
            json_res(&[
                ("status", JsValue::from_f64(f64::from(status))),
                ("header", JsValue::from_str(&header)),
                ("body", JsValue::from_str(&body)),
            ])
        }
        ["client", "error"] => {
            let kind = match query(&req, "kind")?.as_str() {
                "range" => RpcProviderStubKind::Range,
                "async" => RpcProviderStubKind::Async,
                _ => RpcProviderStubKind::Type,
            };
            let msg = query(&req, "msg")?;
            match rpc.throw_error(kind, msg).await {
                Ok(()) => Response::builder().ok("no error"),
                Err(e) => Response::builder().ok(e.to_string()),
            }
        }
        _ => Response::builder().error("Not Found", 404),
    }
}

trait CloneRefForTest<T> {
    fn clone_ref_for_test(&self) -> T;
}

impl<T: JsCast + Clone> CloneRefForTest<T> for RpcStub<T> {
    fn clone_ref_for_test(&self) -> T {
        (**self).clone()
    }
}
