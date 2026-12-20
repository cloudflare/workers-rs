use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use serde::{Deserialize, Serialize};
use worker::js_sys::{self, Function, Promise};
use worker::wasm_bindgen::{JsCast, JsValue};
use worker::{Context, Env, Error, Request, Response, Result};

use crate::SomeSharedData;

#[derive(Debug, Serialize, Deserialize, PartialEq)]
struct EchoPayload {
    label: String,
    counts: BTreeMap<String, u32>,
}

/// Named `WorkerEntrypoint` exported from Rust via `#[worker::entrypoint]`.
#[worker::entrypoint]
pub struct RpcCalculator {
    _ctx: Context,
    env: Env,
    // Deliberately `!UnwindSafe` to verify `#[entrypoint]` async methods compile
    // without `AssertUnwindSafe` under `--panic-unwind` / `--emscripten`.
    calls: Rc<RefCell<u32>>,
}

#[worker::entrypoint]
impl RpcCalculator {
    pub fn new(ctx: Context, env: Env) -> Self {
        Self {
            _ctx: ctx,
            env,
            calls: Rc::new(RefCell::new(0)),
        }
    }

    pub async fn add(&self, a: u32, b: u32) -> Result<u32> {
        *self.calls.borrow_mut() += 1;
        // Cross an await boundary while holding `&self` (which contains `Rc<RefCell<u32>>`).
        let p = worker::js::future_to_promise(async { Ok(JsValue::UNDEFINED) });
        js_sys::futures::JsFuture::from(p).await?;
        Ok(a + b)
    }

    pub fn multiply(&self, a: u32, b: u32) -> u32 {
        a * b
    }

    pub async fn echo_object(&self, payload: JsValue) -> Result<JsValue> {
        let mut decoded: EchoPayload = worker::rpc::from_js(payload)?;
        decoded.counts.insert("from_rust".to_string(), 7);
        worker::rpc::to_js(&decoded)
    }

    pub async fn read_var(&self) -> Result<String> {
        Ok(self.env.var("SOME_VARIABLE")?.to_string())
    }

    pub async fn fail(&self) -> Result<u32> {
        Err(Error::RustError("intentional rpc failure".to_string()))
    }

    pub async fn panic_rpc(&self) -> Result<u32> {
        *self.calls.borrow_mut() += 1;
        panic!("intentional entrypoint panic");
    }

    pub async fn fetch(&self, req: Request) -> Result<Response> {
        Response::ok(format!("entrypoint-fetch:{}", req.path()))
    }
}

#[worker::send]
pub async fn handle_rpc_test(_req: Request, env: Env, _data: SomeSharedData) -> Result<Response> {
    // 1. Call the Rust named WorkerEntrypoint over real workerd Workers RPC.
    let calc = env.rpc("RPC_CALC")?;

    let sum: u32 = calc
        .call("add", &[JsValue::from(19), JsValue::from(23)])?
        .json()
        .await?;
    if sum != 42 {
        return Response::error(format!("expected 42, got {sum}"), 500);
    }

    let prod: u32 = calc
        .call("multiply", &[JsValue::from(6), JsValue::from(7)])?
        .json()
        .await?;
    if prod != 42 {
        return Response::error(format!("expected 42, got {prod}"), 500);
    }

    let var_val: String = calc.call0("read_var")?.json().await?;
    if var_val != "some value" {
        return Response::error(format!("unexpected var: {var_val}"), 500);
    }

    let mut counts = BTreeMap::new();
    counts.insert("a".to_string(), 1);
    let payload = worker::rpc::to_js(&EchoPayload {
        label: "ping".to_string(),
        counts,
    })?;
    let echoed: EchoPayload = calc.call1("echo_object", &payload)?.json().await?;
    if echoed.label != "ping"
        || echoed.counts.get("a") != Some(&1)
        || echoed.counts.get("from_rust") != Some(&7)
    {
        return Response::error(format!("unexpected echo: {echoed:?}"), 500);
    }

    // Error propagation from #[entrypoint] async method.
    if calc.call0("fail")?.await.is_ok() {
        return Response::error("expected RPC error from fail()", 500);
    }

    // HTTP fetch against the same named WorkerEntrypoint.
    #[cfg(feature = "http")]
    let fetch_text = {
        let fetch_resp = env
            .service("RPC_CALC")?
            .fetch("http://calc/hello", None)
            .await?;
        let mut resp: Response = fetch_resp.try_into()?;
        resp.text().await?
    };
    #[cfg(not(feature = "http"))]
    let fetch_text = {
        let mut fetch_resp = env
            .service("RPC_CALC")?
            .fetch("http://calc/hello", None)
            .await?;
        fetch_resp.text().await?
    };
    if fetch_text != "entrypoint-fetch:/hello" {
        return Response::error(format!("unexpected entrypoint fetch: {fetch_text}"), 500);
    }

    // 2. Call the JS WorkerEntrypoint + RpcTarget to exercise Proxy RpcStub,
    //    non-Promise RpcPromise, promise pipelining, property access, and a
    //    remote method literally named `.call`.
    let target = env.rpc("RPC_TARGET")?;

    let version: String = target.property("version")?.json().await?;
    if version != "v1" {
        return Response::error(format!("unexpected version: {version}"), 500);
    }

    // Pipelined call on an unresolved RpcPromise (never cast to js_sys::Promise!).
    let pipelined: u32 = target
        .call1("getCounter", &JsValue::from(10))?
        .call1("increment", &JsValue::from(5))?
        .json()
        .await?;
    if pipelined != 15 {
        return Response::error(format!("expected pipelined 15, got {pipelined}"), 500);
    }

    // Remote object with a method named `call`.
    let nested_call: u32 = target
        .property("nested")?
        .call1("call", &JsValue::from(41))?
        .json()
        .await?;
    if nested_call != 42 {
        return Response::error(format!("expected nested.call 42, got {nested_call}"), 500);
    }

    Response::ok("rpc-ok")
}

#[worker::send]
pub async fn handle_js_helpers(
    _req: Request,
    _env: Env,
    _data: SomeSharedData,
) -> Result<Response> {
    // Capture `!UnwindSafe` Rc<RefCell<u32>> with ZERO AssertUnwindSafe wrappers.
    let state = Rc::new(RefCell::new(0u32));

    let s1 = state.clone();
    let cb = worker::js::closure::<dyn FnMut(u32) -> u32, _>(move |x: u32| {
        *s1.borrow_mut() += x;
        *s1.borrow()
    });
    let cb_fn: &Function = cb.as_ref().unchecked_ref();
    let r1 = cb_fn.call1(&JsValue::UNDEFINED, &JsValue::from(10))?;
    if r1.as_f64() != Some(10.0) {
        return Response::error("closure failed", 500);
    }

    let s2 = state.clone();
    let once = worker::js::closure_once::<dyn FnMut() -> u32, _, _, _>(move || {
        *s2.borrow_mut() += 5;
        *s2.borrow()
    });
    let once_fn: &Function = once.as_ref().unchecked_ref();
    let r2 = once_fn.call0(&JsValue::UNDEFINED)?;
    if r2.as_f64() != Some(15.0) {
        return Response::error("closure_once failed", 500);
    }

    let s3 = state.clone();
    let once_js = worker::js::closure_once_into_js::<dyn FnMut() -> u32, _, _, _>(move || {
        *s3.borrow_mut() += 7;
        *s3.borrow()
    });
    let once_js_fn: Function = once_js.unchecked_into();
    let r3 = once_js_fn.call0(&JsValue::UNDEFINED)?;
    if r3.as_f64() != Some(22.0) {
        return Response::error("closure_once_into_js failed", 500);
    }

    let s4 = state.clone();
    let promise: Promise = worker::js::future_to_promise(async move {
        *s4.borrow_mut() += 20;
        Ok(JsValue::from(*s4.borrow()))
    });
    let r4 = js_sys::futures::JsFuture::from(promise).await?;
    if r4.as_f64() != Some(42.0) || *state.borrow() != 42 {
        return Response::error("future_to_promise failed", 500);
    }

    Response::ok("js-helpers-ok")
}

#[worker::send]
pub async fn handle_rpc_panic_catching(
    _req: Request,
    env: Env,
    _data: SomeSharedData,
) -> Result<Response> {
    #[cfg(not(panic = "unwind"))]
    {
        let _ = env;
        return Response::ok("panic-abort");
    }

    #[cfg(panic = "unwind")]
    {
        // 1. Panicking inside worker::js::closure becomes a caught JS exception.
        let cell = Rc::new(RefCell::new(0u32));
        let c1 = cell.clone();
        let cb = worker::js::closure::<dyn FnMut(), _>(move || {
            *c1.borrow_mut() += 1;
            panic!("closure panic");
        });
        let cb_fn: &Function = cb.as_ref().unchecked_ref();
        if cb_fn.call0(&JsValue::UNDEFINED).is_ok() {
            return Response::error("expected closure panic to throw", 500);
        }

        // 2. Panicking inside worker::js::closure_once_into_js becomes a caught JS exception.
        let c2 = cell.clone();
        let once_js = worker::js::closure_once_into_js::<dyn FnMut(), _, _, _>(move || -> () {
            *c2.borrow_mut() += 1;
            panic!("once_into_js panic");
        });
        let once_fn: Function = once_js.unchecked_into();
        if once_fn.call0(&JsValue::UNDEFINED).is_ok() {
            return Response::error("expected closure_once_into_js panic to throw", 500);
        }

        // 3. Panicking inside worker::js::future_to_promise rejects the returned Promise.
        let c3 = cell.clone();
        let p = worker::js::future_to_promise(async move {
            *c3.borrow_mut() += 1;
            panic!("future_to_promise panic");
        });
        if js_sys::futures::JsFuture::from(p).await.is_ok() {
            return Response::error("expected future_to_promise panic to reject", 500);
        }

        // 4. Panicking inside #[worker::entrypoint] reaches the RPC caller as an error.
        let calc = env.rpc("RPC_CALC")?;
        if calc.call0("panic_rpc")?.await.is_ok() {
            return Response::error("expected entrypoint panic to fail RPC call", 500);
        }

        // Verify the missing-method error reports the JS typeof rather than `<unknown>`.
        match calc.property("missing_prop") {
            Ok(_) => {}
            Err(e) => return Response::error(format!("unexpected property error: {e}"), 500),
        }
        let plain = worker::rpc::RpcStub::new(js_sys::Object::new());
        let err = plain.call0("nope").unwrap_err().to_string();
        if !err.contains("`undefined`") {
            return Response::error(format!("expected `undefined` in error, got: {err}"), 500);
        }

        Response::ok("panic-unwind-ok")
    }
}
