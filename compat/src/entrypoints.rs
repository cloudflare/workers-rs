//! Named entrypoints (`NamedEntrypoint`, `FacetChild`, `FacetParent`, `EchoWorkflow`)
//! and routes for `exports.spec.ts` (23 tests) and `entrypoints.spec.ts` (9 tests).

use std::panic::AssertUnwindSafe;

use js_sys::{Array, Function, Object, Promise, Reflect, Uint8Array};
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::future_to_promise;
use worker::*;

use crate::env::{
    EchoWorkflowParams, EntrypointProps, GreeterStub, NamedEntrypointStub, QueueBatchInit,
    QueueBatchInitMessages, ScheduledInit,
};
use crate::util::{message_text, on_websocket_events, query, WebsocketEvent};
use crate::Env;

#[wasm_bindgen]
extern "C" {
    type TallyRpcStub;

    #[wasm_bindgen(method, catch)]
    fn add(this: &TallyRpcStub, by: f64) -> Promise<f64, worker::Error>;

    type FacetChildRpcStub;

    #[wasm_bindgen(method, catch)]
    fn describe(this: &FacetChildRpcStub) -> Promise<String, worker::Error>;
}

fn props_val(prefix: Option<&str>, count: Option<f64>) -> Result<JsValue> {
    let obj = Object::new();
    if let Some(p) = prefix {
        Reflect::set(&obj, "prefix", &JsValue::from_str(p))?;
    }
    if let Some(c) = count {
        Reflect::set(&obj, "count", &JsValue::from_f64(c))?;
    }
    Ok(obj.into())
}

fn read_props(val: &JsValue) -> (Option<String>, Option<f64>) {
    let Some(obj) = val.dyn_ref::<Object>() else {
        return (None, None);
    };
    let prefix = Reflect::get::<JsValue, _>(obj, "prefix")
        .ok()
        .flatten()
        .and_then(|v| v.as_string());
    let count = Reflect::get::<JsValue, _>(obj, "count")
        .ok()
        .flatten()
        .and_then(|v| v.as_f64());
    (prefix, count)
}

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

// --- NamedEntrypoint ---

#[entrypoint]
pub struct NamedEntrypoint {
    ctx: ExecutionContext,
    env: Env,
}

impl WorkerEntrypoint for NamedEntrypoint {
    type Env = Env;

    fn new(ctx: ExecutionContext, env: Env) -> Self {
        Self { ctx, env }
    }
}

#[entrypoint]
impl NamedEntrypoint {
    pub async fn fetch(&self, req: Request) -> Result<Response> {
        let props = self.ctx.props();
        let (prefix, count) = read_props(&props);
        let url = req.url_parsed()?;
        if url.path() == "/ws"
            && req
                .headers()
                .get("upgrade")?
                .as_deref()
                .map(|s| s.eq_ignore_ascii_case("websocket"))
                .unwrap_or(false)
        {
            let (client, server) = WebSocketPair::new()?.into();
            server.accept()?;
            let server_clone = server.clone();
            on_websocket_events(&server, move |event| {
                if let WebsocketEvent::Message(msg) = event {
                    if let Some(text) = message_text(&msg) {
                        let _ = server_clone.send_with_str(format!("ep-ws:{text}"));
                    }
                }
            })?;
            return Response::builder().from_websocket(client);
        }
        if url.path() == "/error" {
            return Err(Error::Rust("entrypoint fetch boom".to_owned()));
        }
        let prefix = prefix.unwrap_or_else(|| "none".to_owned());
        let count = count.map(|n| n as i64).unwrap_or(0);
        let method = req.method();
        if method == "POST" {
            let body = req.text().await?;
            return Response::builder().ok(format!(
                "POST {} body={body} greeting={} prefix={prefix} count={count}",
                url.path(),
                self.env.greeting()
            ));
        }
        Response::builder().ok(format!(
            "{method} {} greeting={} prefix={prefix} count={count}",
            url.path(),
            self.env.greeting()
        ))
    }

    pub fn greet(&self, name: String) -> String {
        let props = self.ctx.props();
        let (prefix, _) = read_props(&props);
        let prefix = prefix.unwrap_or_else(|| self.env.greeting());
        format!("{prefix}, {name}")
    }

    #[wasm_bindgen(js_name = "echoProps")]
    pub fn echo_props(&self) -> Result<EntrypointProps> {
        let props = self.ctx.props();
        let (prefix, count) = read_props(&props);
        let out = EntrypointProps::new();
        if let Some(p) = prefix {
            out.set_prefix(p);
        }
        if let Some(c) = count {
            out.set_count(c);
        }
        Ok(out)
    }

    #[wasm_bindgen(js_name = "nestedGreet")]
    pub async fn nested_greet(&self, name: String) -> Result<String> {
        let props = self.ctx.props();
        let (prefix, count) = read_props(&props);
        let prefix = prefix.unwrap_or_else(|| "none".to_owned());
        let count = count.unwrap_or(0.0);
        let next = props_val(Some(&format!("nested:{prefix}")), Some(count + 1.0))?;
        let stub: NamedEntrypointStub = self.ctx.export_with_props("NamedEntrypoint", &next)?;
        stub.greet(name).await
    }

    pub fn notify(&self, id: String, note: String) -> String {
        let helper = self.env.helper();
        self.ctx.spawn(async move {
            let init = RequestInit::builder()
                .method("POST")
                .body_with_str(note)
                .build();
            let _ = helper
                .fetch_with_str_and_init(format!("http://helper/note?id={id}"), &init)
                .await;
        });
        "queued".to_owned()
    }

    pub async fn scheduled(&self, controller: ScheduledController) -> Result<()> {
        let id = format!("named-scheduled:{}", controller.scheduled_time() as i64);
        let init = RequestInit::builder()
            .method("POST")
            .body_with_str(controller.cron())
            .build();
        self.env
            .helper()
            .fetch_with_str_and_init(format!("http://helper/note?id={id}"), &init)
            .await?;
        Ok(())
    }

    pub async fn queue(&self, batch: JsValue) -> Result<()> {
        let obj: &Object = batch.unchecked_ref();
        let queue_name = Reflect::get::<JsValue, _>(obj, "queue")?
            .and_then(|v| v.as_string())
            .unwrap_or_default();
        let messages: Array<JsValue> = Reflect::get::<JsValue, _>(obj, "messages")?
            .ok_or_else(|| Error::Rust("missing batch.messages".to_owned()))?
            .unchecked_into();
        let first_val = messages
            .get(0)
            .ok_or_else(|| Error::Rust("empty batch.messages".to_owned()))?;
        let first: &Object = first_val.unchecked_ref();
        let id = Reflect::get::<JsValue, _>(first, "id")?
            .and_then(|v| v.as_string())
            .unwrap_or_default();
        let body = Reflect::get::<JsValue, _>(first, "body")?
            .and_then(|v| v.as_string())
            .unwrap_or_default();
        let init = RequestInit::builder()
            .method("POST")
            .body_with_str(format!("{queue_name}:{body}"))
            .build();
        self.env
            .helper()
            .fetch_with_str_and_init(format!("http://helper/note?id=named-queue:{id}"), &init)
            .await?;
        Ok(())
    }

    pub async fn tail(&self, events: Array<JsValue>) -> Result<()> {
        let props = self.ctx.props();
        let (prefix, _) = read_props(&props);
        let prefix = prefix.unwrap_or_else(|| "none".to_owned());
        let init = RequestInit::builder()
            .method("POST")
            .body_with_str(format!("{prefix}:{}", events.length()))
            .build();
        self.env
            .helper()
            .fetch_with_str_and_init(format!("http://helper/note?id=named-tail:{prefix}"), &init)
            .await?;
        Ok(())
    }

    pub async fn connect(&self, socket: Socket) -> Result<()> {
        let props = self.ctx.props();
        let (prefix, _) = read_props(&props);
        let prefix = prefix.unwrap_or_else(|| "none".to_owned());
        let writer = socket.writable().get_writer()?;
        let msg = format!("connect:{prefix}");
        let bytes = Uint8Array::from(msg.as_bytes());
        writer.write_with_chunk(bytes).await?;
        writer.close().await?;
        writer.release_lock()?;
        Ok(())
    }
}

// --- FacetChild & FacetParent ---

#[durable_object]
pub struct FacetChild {
    state: DurableObjectState,
}

impl DurableObject for FacetChild {
    type Env = Env;

    fn new(state: DurableObjectState, _env: Env) -> Self {
        Self { state }
    }

    async fn fetch(&self, _req: Request) -> Result<Response> {
        Response::builder().ok(self.describe())
    }
}

#[wasm_bindgen]
impl FacetChild {
    pub fn describe(&self) -> String {
        let props = self.state.props();
        let (prefix, count) = read_props(&props);
        let prefix = prefix.unwrap_or_else(|| "none".to_owned());
        let count = count.map(|n| n as i64).unwrap_or(0);
        format!("{prefix}:{count}")
    }
}

#[durable_object]
pub struct FacetParent {
    state: DurableObjectState,
}

impl DurableObject for FacetParent {
    type Env = Env;

    fn new(state: DurableObjectState, _env: Env) -> Self {
        Self { state }
    }

    async fn fetch(&self, req: Request) -> Result<Response> {
        let url = req.url_parsed()?;
        match url.path() {
            "/do-exports/entrypoint" => {
                let p = props_val(Some(&query(&req, "prefix")?), None)?;
                let stub: NamedEntrypointStub =
                    self.state.export_with_props("NamedEntrypoint", &p)?;
                let greeting = stub.greet(query(&req, "name")?).await?;
                Response::builder().ok(greeting)
            }
            "/do-exports/do" => {
                let by: f64 = query(&req, "by")?.parse().unwrap_or(0.0);
                let ns: DurableObjectNamespace = self.state.export("Tally")?;
                let stub = ns.get_by_name(query(&req, "tally")?)?;
                let total = stub.unchecked_ref::<TallyRpcStub>().add(by).await?;
                Response::builder().ok(format!("{}", total as i64))
            }
            "/do-exports/facet" => {
                let facet_name = query(&req, "facet")?;
                let prefix = query(&req, "prefix")?;
                let count: f64 = query(&req, "count")?.parse().unwrap_or(0.0);
                let state = self.state.clone();
                let get_opts: Function<fn() -> Object> = Function::once(move || {
                    let p = props_val(Some(&prefix), Some(count)).expect("props");
                    let cls: JsValue = state
                        .export_with_props("FacetChild", &p)
                        .expect("FacetChild loopback");
                    let opts = Object::new();
                    Reflect::set(&opts, "class", &cls).expect("set class");
                    opts
                });
                let child = self
                    .state
                    .facets()
                    .get(facet_name, get_opts.unchecked_ref())?;
                let desc = child
                    .unchecked_ref::<FacetChildRpcStub>()
                    .describe()
                    .await?;
                Response::builder().ok(desc)
            }
            _ => Response::builder().error("Not Found", 404),
        }
    }
}

// --- EchoWorkflow ---

#[workflow]
pub struct EchoWorkflow {
    env: Env,
}

impl WorkflowEntrypoint for EchoWorkflow {
    type Env = Env;

    fn new(_ctx: ExecutionContext, env: Env) -> Self {
        Self { env }
    }
}

#[workflow]
impl EchoWorkflow {
    pub async fn run(&self, event: WorkflowEvent, step: WorkflowStep) -> Result<String> {
        let payload = event.payload();
        let obj: &Object = payload.unchecked_ref();
        let message = Reflect::get::<JsValue, _>(obj, "message")?
            .and_then(|v| v.as_string())
            .unwrap_or_default();
        let wait_event = Reflect::get::<JsValue, _>(obj, "waitEvent")?
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let greeting = self.env.greeting();
        let step_cb: Function<fn() -> Promise<JsValue>> = Function::once(move || {
            future_to_promise(AssertUnwindSafe(async move {
                Ok(JsValue::from_str(&format!("{greeting}:{message}")))
            }))
        });
        let first = step
            .do_step("echo", &step_cb)?
            .await?
            .as_string()
            .unwrap_or_default();
        if wait_event {
            let opts: JsValue = json_obj(&[
                ("type", JsValue::from_str("go")),
                ("timeout", JsValue::from_str("10 seconds")),
            ])?
            .into();
            let ev = step.wait_for_event("wait-go", &opts)?.await?;
            let ev_payload = Reflect::get::<JsValue, _>(&ev, "payload")?.unwrap_or(JsValue::NULL);
            let val = ev_payload
                .dyn_ref::<Object>()
                .and_then(|o| Reflect::get::<JsValue, _>(o, "val").ok().flatten())
                .and_then(|v| v.as_string())
                .unwrap_or_default();
            return Ok(format!("{first}|ev:{val}"));
        }
        Ok(first)
    }
}

// --- Route handlers ---

async fn read_stream_text(stream: &ReadableStream<Uint8Array>) -> Result<String> {
    let res = Response::new_with_readable_stream(stream)?;
    res.text().await
}

async fn poll_workflow_output(inst: &WorkflowInstance) -> Result<String> {
    for _ in 0..60 {
        let st = inst.status()?.await?;
        let status = Reflect::get::<JsValue, _>(&st, "status")?
            .and_then(|v| v.as_string())
            .unwrap_or_default();
        if status == "complete" {
            return Ok(Reflect::get::<JsValue, _>(&st, "output")?
                .and_then(|v| v.as_string())
                .unwrap_or_default());
        }
        if status == "errored" {
            return Err(Error::Rust("workflow errored".to_owned()));
        }
        scheduler().wait(50.0).await?;
    }
    Err(Error::Rust("workflow did not complete in time".to_owned()))
}

pub async fn handle_exports(
    req: Request,
    env: Env,
    ctx: ExecutionContext,
    segments: &[&str],
) -> Result<Response> {
    match segments {
        ["greeter"] => {
            let greeter: GreeterStub = ctx.export("Greeter")?;
            let greeting = greeter.greet(query(&req, "name")?).await?;
            Response::builder().ok(greeting)
        }
        ["entrypoint", "fetch"] => {
            let ep: NamedEntrypointStub = ctx.export("NamedEntrypoint")?;
            ep.fetch_with_str(format!("http://worker.test{}", query(&req, "path")?))
                .await
        }
        ["entrypoint", "props-rpc"] => {
            let count: f64 = query(&req, "count")?.parse().unwrap_or(0.0);
            let p = props_val(Some(&query(&req, "prefix")?), Some(count))?;
            let stub: NamedEntrypointStub = ctx.export_with_props("NamedEntrypoint", &p)?;
            let greeting = stub.greet(query(&req, "name")?).await?;
            let echoed = stub.echo_props().await?;
            json_res(&[
                ("greeting", JsValue::from_str(&greeting)),
                ("props", echoed.into()),
            ])
        }
        ["entrypoint", "props-fetch"] => {
            let count: f64 = query(&req, "count")?.parse().unwrap_or(0.0);
            let p = props_val(Some(&query(&req, "prefix")?), Some(count))?;
            let stub: NamedEntrypointStub = ctx.export_with_props("NamedEntrypoint", &p)?;
            stub.fetch_with_str(format!("http://worker.test{}", query(&req, "path")?))
                .await
        }
        ["entrypoint", "props-isolation"] => {
            let p1 = props_val(Some(&query(&req, "a")?), Some(1.0))?;
            let p2 = props_val(Some(&query(&req, "b")?), Some(2.0))?;
            let s1: NamedEntrypointStub = ctx.export_with_props("NamedEntrypoint", &p1)?;
            let s2: NamedEntrypointStub = ctx.export_with_props("NamedEntrypoint", &p2)?;
            let plain_stub: NamedEntrypointStub = ctx.export("NamedEntrypoint")?;
            let first = s1.echo_props().await?;
            let second = s2.echo_props().await?;
            let plain = plain_stub.echo_props().await?;
            json_res(&[
                ("first", first.into()),
                ("second", second.into()),
                ("plain", plain.into()),
            ])
        }
        ["entrypoint", "scheduled"] => {
            let time: f64 = query(&req, "time")?.parse().unwrap_or(0.0);
            let ep: NamedEntrypointStub = ctx.export("NamedEntrypoint")?;
            ep.scheduled(&ScheduledInit::new(query(&req, "cron")?, time))
                .await?;
            Response::builder().ok("ok")
        }
        ["entrypoint", "queue"] => {
            let ep: NamedEntrypointStub = ctx.export("NamedEntrypoint")?;
            let msg = QueueBatchInitMessages::new(query(&req, "id")?, query(&req, "body")?, 1.0);
            let batch = QueueBatchInit::new(query(&req, "queue")?, &[msg]);
            ep.queue(&batch).await?;
            Response::builder().ok("ok")
        }
        ["entrypoint", "connect"] => {
            let p = props_val(Some(&query(&req, "prefix")?), None)?;
            let stub: NamedEntrypointStub = ctx.export_with_props("NamedEntrypoint", &p)?;
            let sock = stub.connect_with_str("127.0.0.1:80")?;
            let text = read_stream_text(&sock.readable()).await?;
            Response::builder().ok(text)
        }
        ["default", "fetch"] => {
            let count: f64 = query(&req, "count")?.parse().unwrap_or(0.0);
            let def: Fetcher = ctx.export("default")?;
            let plain = def
                .fetch_with_str("http://worker.test/exports/self-echo")
                .await?
                .json()
                .await?;
            let p = props_val(Some(&query(&req, "prefix")?), Some(count))?;
            let def_props: Fetcher = ctx.export_with_props("default", &p)?;
            let with_props = def_props
                .fetch_with_str("http://worker.test/exports/self-echo")
                .await?
                .json()
                .await?;
            json_res(&[("plain", plain), ("withProps", with_props)])
        }
        ["self-echo"] => {
            let props = ctx.props();
            let (prefix, count) = read_props(&props);
            Ok(Response::json(&props_val(prefix.as_deref(), count)?)?)
        }
        ["do", "fetch"] => {
            let ns: DurableObjectNamespace = ctx.export("Tally")?;
            ns.get_by_name(query(&req, "name")?)?
                .fetch_with_str("http://tally/tally/increment")
                .await
        }
        ["do", "rpc"] => {
            let by: f64 = query(&req, "by")?.parse().unwrap_or(0.0);
            let ns: DurableObjectNamespace = ctx.export("Tally")?;
            let stub = ns.get_by_name(query(&req, "name")?)?;
            let total = stub.unchecked_ref::<TallyRpcStub>().add(by).await?;
            Response::builder().ok(format!("{}", total as i64))
        }
        ["do", "namespace-ids"] => {
            let ns: DurableObjectNamespace = ctx.export("Tally")?;
            let id = ns.id_from_name(query(&req, "name")?)?;
            let id_str = id.to_string();
            let parsed = ns.id_from_string(&id_str)?;
            let same_id = id.equals(&parsed);
            let named = ns
                .get(&parsed)?
                .fetch_with_str("http://tally/tally/increment")
                .await?
                .text()
                .await?;
            let uniq_id = ns.new_unique_id()?;
            let unique = ns
                .get(&uniq_id)?
                .fetch_with_str("http://tally/tally/increment")
                .await?
                .text()
                .await?;
            json_res(&[
                ("named", JsValue::from_str(&named)),
                ("unique", JsValue::from_str(&unique)),
                ("sameId", JsValue::from_bool(same_id)),
            ])
        }
        ["from-do", "entrypoint"] => {
            let ns: DurableObjectNamespace = ctx.export("FacetParent")?;
            ns.get_by_name(query(&req, "do")?)?
                .fetch_with_str(format!(
                    "http://fp/do-exports/entrypoint?prefix={}&name={}",
                    query(&req, "prefix")?,
                    query(&req, "name")?
                ))
                .await
        }
        ["from-do", "do"] => {
            let ns: DurableObjectNamespace = ctx.export("FacetParent")?;
            ns.get_by_name(query(&req, "do")?)?
                .fetch_with_str(format!(
                    "http://fp/do-exports/do?tally={}&by={}",
                    query(&req, "tally")?,
                    query(&req, "by")?
                ))
                .await
        }
        ["facet"] => {
            let ns: DurableObjectNamespace = ctx.export("FacetParent")?;
            ns.get_by_name(query(&req, "do")?)?
                .fetch_with_str(format!(
                    "http://fp/do-exports/facet?facet={}&prefix={}&count={}",
                    query(&req, "facet")?,
                    query(&req, "prefix")?,
                    query(&req, "count")?
                ))
                .await
        }
        ["workflow"] => {
            let wf: Workflow = ctx.export("EchoWorkflow")?;
            let params = EchoWorkflowParams::new(query(&req, "message")?);
            let opts: JsValue = json_obj(&[
                ("id", JsValue::from_str(&query(&req, "id")?)),
                ("params", params.into()),
            ])?
            .into();
            let inst = wf.create(&opts)?.await?;
            Response::builder().ok(poll_workflow_output(&inst).await?)
        }
        ["workflow", "batch-and-event"] => {
            let wf: Workflow = ctx.export("EchoWorkflow")?;
            let b1 = query(&req, "b1")?;
            let b2 = query(&req, "b2")?;
            let batch_arr = Array::of2(
                &json_obj(&[
                    ("id", JsValue::from_str(&b1)),
                    ("params", EchoWorkflowParams::new("one").into()),
                ])?
                .into(),
                &json_obj(&[
                    ("id", JsValue::from_str(&b2)),
                    ("params", EchoWorkflowParams::new("two").into()),
                ])?
                .into(),
            );
            let batch = wf.create_batch(&batch_arr)?.await?;
            let batch_ids: Array<JsValue> = Array::new();
            for i in 0..batch.length() {
                if let Some(inst) = batch.get(i) {
                    batch_ids.push(&JsValue::from_str(&inst.id()));
                }
            }
            let ev_params = EchoWorkflowParams::builder(query(&req, "message")?)
                .wait_event(true)
                .build();
            let ev_opts: JsValue = json_obj(&[
                ("id", JsValue::from_str(&query(&req, "evId")?)),
                ("params", ev_params.into()),
            ])?
            .into();
            let ev_inst = wf.create(&ev_opts)?.await?;
            scheduler().wait(100.0).await?;
            let send_opts: JsValue = json_obj(&[
                ("type", JsValue::from_str("go")),
                (
                    "payload",
                    json_obj(&[("val", JsValue::from_str(&query(&req, "val")?))])?.into(),
                ),
            ])?
            .into();
            ev_inst.send_event(&send_opts)?.await?;
            let event_output = poll_workflow_output(&ev_inst).await?;
            json_res(&[
                ("batchIds", batch_ids.into()),
                ("eventOutput", JsValue::from_str(&event_output)),
            ])
        }
        ["module-import"] => {
            let exports = cloudflare_exports();
            let ep_raw: JsValue = get_export(&exports, "NamedEntrypoint")?;
            let p = props_val(Some(&query(&req, "prefix")?), None)?;
            let stub: NamedEntrypointStub = call_loopback_with_props(&ep_raw, &p)?;
            let greeting = stub.greet(query(&req, "name")?).await?;
            let ns: DurableObjectNamespace = get_export(&exports, "Tally")?;
            let tally_stub = ns.get_by_name(query(&req, "tally")?)?;
            let total = tally_stub.unchecked_ref::<TallyRpcStub>().add(4.0).await?;
            json_res(&[
                ("greeting", JsValue::from_str(&greeting)),
                ("total", JsValue::from_f64(total)),
            ])
        }
        ["with-exports"] => {
            let override_obj: JsValue =
                json_obj(&[("custom", JsValue::from_str(&query(&req, "value")?))])?.into();
            let cb: Function<fn() -> JsValue> = Function::once(|| {
                let ex = cloudflare_exports();
                ex.dyn_ref::<Object>()
                    .and_then(|o| Reflect::get::<JsValue, _>(o, "custom").ok().flatten())
                    .unwrap_or(JsValue::UNDEFINED)
            });
            let inside = with_exports(&override_obj, &cb)?
                .as_string()
                .unwrap_or_default();
            let greeter: GreeterStub = get_export(&cloudflare_exports(), "Greeter")?;
            let after = greeter.greet(query(&req, "name")?).await?;
            json_res(&[
                ("inside", JsValue::from_str(&inside)),
                ("after", JsValue::from_str(&after)),
            ])
        }
        ["with-env-and-exports"] => {
            let new_env: JsValue =
                json_obj(&[("GREETING", JsValue::from_str(&query(&req, "envVal")?))])?.into();
            let new_exp: JsValue =
                json_obj(&[("custom", JsValue::from_str(&query(&req, "expVal")?))])?.into();
            let cb: Function<fn() -> JsValue> = Function::once(|| {
                let e = cloudflare_env()
                    .dyn_ref::<Object>()
                    .and_then(|o| Reflect::get::<JsValue, _>(o, "GREETING").ok().flatten())
                    .and_then(|v| v.as_string())
                    .unwrap_or_default();
                let x = cloudflare_exports()
                    .dyn_ref::<Object>()
                    .and_then(|o| Reflect::get::<JsValue, _>(o, "custom").ok().flatten())
                    .and_then(|v| v.as_string())
                    .unwrap_or_default();
                JsValue::from_str(&format!("{e}:{x}"))
            });
            let inside = with_env_and_exports(&new_env, &new_exp, &cb)?
                .as_string()
                .unwrap_or_default();
            let greeter: GreeterStub = get_export(&cloudflare_exports(), "Greeter")?;
            let after = greeter.greet(query(&req, "name")?).await?;
            json_res(&[
                ("inside", JsValue::from_str(&inside)),
                ("after", JsValue::from_str(&after)),
            ])
        }
        ["pass-to-worker"] => {
            let p = props_val(Some(&query(&req, "prefix")?), Some(9.0))?;
            let stub: Fetcher = ctx.export_with_props("NamedEntrypoint", &p)?;
            let reply = env
                .helper_rpc()
                .call_entrypoint_stub(&stub, query(&req, "name")?)
                .await?;
            Response::builder().ok(reply)
        }
        ["dynamic-worker"] => {
            let prefix = query(&req, "prefix")?;
            let outbound = query(&req, "outbound")?;
            let name = query(&req, "name")?;
            let ep_env: Fetcher =
                ctx.export_with_props("NamedEntrypoint", &props_val(Some(&prefix), Some(5.0))?)?;
            let ep_out: Fetcher =
                ctx.export_with_props("NamedEntrypoint", &props_val(Some(&outbound), Some(8.0))?)?;
            let name_json = serde_json::to_string(&name).unwrap();
            let code_src = format!(
                "export default {{ async fetch(req, env) {{ const g = await env.EP.greet({name_json}); const o = await (await fetch(\"http://intercepted.test/dyn-path\")).text(); return new Response(g + \"|\" + o); }} }};"
            );
            let get_code: Function<fn() -> Object> = Function::once(move || {
                let modules = json_obj(&[("dyn.js", JsValue::from_str(&code_src))]).unwrap();
                let dyn_env = json_obj(&[("EP", ep_env.into())]).unwrap();
                json_obj(&[
                    ("compatibilityDate", JsValue::from_str("2026-03-17")),
                    ("mainModule", JsValue::from_str("dyn.js")),
                    ("modules", modules.into()),
                    ("env", dyn_env.into()),
                    ("globalOutbound", ep_out.into()),
                ])
                .unwrap()
            });
            let worker_stub = env
                .loader()
                .get(Some(&format!("dyn-{prefix}")), &get_code)?;
            worker_stub
                .get_entrypoint()?
                .fetch_with_str("http://dyn/")
                .await
        }
        ["dynamic-worker", "tail"] => {
            let prefix = query(&req, "prefix")?;
            let tail_ep: Fetcher =
                ctx.export_with_props("NamedEntrypoint", &props_val(Some(&prefix), None)?)?;
            let get_code: Function<fn() -> Object> = Function::once(move || {
                let modules = json_obj(&[(
                    "d.js",
                    JsValue::from_str(
                        "export default { fetch() { console.log(\"t\"); return new Response(\"dyn-tailed\"); } };",
                    ),
                )])
                .unwrap();
                let tail_val: JsValue = tail_ep.into();
                let tails: Array<JsValue> = Array::of1(&tail_val);
                json_obj(&[
                    ("compatibilityDate", JsValue::from_str("2026-03-17")),
                    ("mainModule", JsValue::from_str("d.js")),
                    ("modules", modules.into()),
                    ("tails", tails.into()),
                ])
                .unwrap()
            });
            let worker_stub = env
                .loader()
                .get(Some(&format!("tail-{prefix}")), &get_code)?;
            worker_stub
                .get_entrypoint()?
                .fetch_with_str("http://dyn/")
                .await
        }
        _ => Response::builder().error("Not Found", 404),
    }
}

pub async fn handle_entrypoints(
    req: Request,
    env: Env,
    ctx: ExecutionContext,
    segments: &[&str],
) -> Result<Response> {
    match segments {
        ["fetch"] => {
            let target = format!("http://worker.test{}", query(&req, "path")?);
            if req.method() == "POST" {
                let body = req.text().await?;
                let init = RequestInit::builder()
                    .method("POST")
                    .body_with_str(body)
                    .build();
                return env.named_ep().fetch_with_str_and_init(target, &init).await;
            }
            env.named_ep().fetch_with_str(target).await
        }
        ["static-props"] => {
            let ep = env.named_ep_props();
            let greeting = ep.greet(query(&req, "name")?).await?;
            let props = ep.echo_props().await?;
            let fetched = ep
                .fetch_with_str(format!("http://worker.test{}", query(&req, "path")?))
                .await?
                .text()
                .await?;
            json_res(&[
                ("greeting", JsValue::from_str(&greeting)),
                ("props", props.into()),
                ("fetched", JsValue::from_str(&fetched)),
            ])
        }
        ["nested"] => {
            let greeting = env
                .named_ep_props()
                .nested_greet(query(&req, "name")?)
                .await?;
            Response::builder().ok(greeting)
        }
        ["wait-until"] => {
            let reply = env
                .named_ep()
                .notify(query(&req, "id")?, query(&req, "note")?)
                .await?;
            Response::builder().ok(reply)
        }
        ["multi"] => {
            let name = query(&req, "name")?;
            let greeter = env.greeter().greet(&name).await?;
            let p = props_val(Some(&query(&req, "prefix")?), None)?;
            let named_stub: NamedEntrypointStub = ctx.export_with_props("NamedEntrypoint", &p)?;
            let named = named_stub.greet(name).await?;
            json_res(&[
                ("greeter", JsValue::from_str(&greeter)),
                ("named", JsValue::from_str(&named)),
            ])
        }
        _ => Response::builder().error("Not Found", 404),
    }
}
