//! A `#[pre_init]` function, whose state the build stores in the module.

use crate::{SomeSharedData, GLOBAL_STATE};
use std::sync::{
    atomic::{AtomicBool, AtomicU32, Ordering},
    LazyLock,
};
use worker::{pre_init, Env, Request, Response, Result};

/// How many times `init` has run for this instance's memory.
static RUNS: AtomicU32 = AtomicU32::new(0);

/// Whether the start functions had run when `init` did. `init` runs before
/// them, at build time or at the start of each instantiation.
static SAW_START: AtomicBool = AtomicBool::new(false);

/// Set to 1000 by `init`, then counts requests.
static HITS: AtomicU32 = AtomicU32::new(0);

static SQUARES: LazyLock<Vec<u64>> = LazyLock::new(|| (0..1000).map(|i| i * i).collect());

#[pre_init]
fn init() {
    RUNS.fetch_add(1, Ordering::SeqCst);
    SAW_START.store(GLOBAL_STATE.load(Ordering::SeqCst), Ordering::SeqCst);
    HITS.store(1000, Ordering::SeqCst);
    LazyLock::force(&SQUARES);
}

pub fn handle_pre_init(_req: Request, _env: Env, _data: SomeSharedData) -> Result<Response> {
    Response::from_json(&serde_json::json!({
        "runs": RUNS.load(Ordering::SeqCst),
        "sawStart": SAW_START.load(Ordering::SeqCst),
        "hits": HITS.fetch_add(1, Ordering::SeqCst) + 1,
        "square": SQUARES[12],
    }))
}
