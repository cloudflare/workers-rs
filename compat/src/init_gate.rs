use crate::util::{block_concurrency_while, sleep};
use crate::Env;
use std::cell::Cell;
use std::panic::AssertUnwindSafe;
use std::rc::Rc;
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::spawn_local;
use worker::*;

/// A Durable Object whose constructor gates its events on an init it doesn't
/// wait for: no event reaches it before the init settles.
#[durable_object]
pub struct InitGate {
    init_runs: AssertUnwindSafe<Rc<Cell<usize>>>,
    limit: AssertUnwindSafe<Rc<Cell<u64>>>,
}

impl DurableObject for InitGate {
    type Env = Env;

    fn new(state: DurableObjectState, _env: Env) -> InitGate {
        let init_runs = Rc::new(Cell::new(0));
        let limit = Rc::new(Cell::new(0));
        let (runs, l, storage) = (init_runs.clone(), limit.clone(), state.storage());
        let init = block_concurrency_while(&state, async move {
            runs.set(runs.get() + 1);
            sleep(200.0).await;
            let stored: u64 = storage.get_into("limit").await?.unwrap_or(100);
            storage.put_serialized("init_probe", &stored).await?;
            l.set(stored);
            Ok(())
        });
        spawn_local(async move {
            let _ = init.await;
        });
        Self {
            init_runs: AssertUnwindSafe(init_runs),
            limit: AssertUnwindSafe(limit),
        }
    }

    async fn fetch(&self, _req: Request) -> Result<Response> {
        Response::builder().ok(format!(
            "limit:{}:{}",
            self.limit.get(),
            self.init_runs.get()
        ))
    }
}

pub async fn handle_constructor_init(
    _req: Request,
    env: Env,
    _data: crate::SomeSharedData,
) -> Result<Response> {
    let namespace = env.init_gate();
    let stub = namespace.get(&namespace.id_from_name("constructor-init")?)?;
    stub.fetch_with_str("https://fake-host/limit").await
}
