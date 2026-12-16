//! Single-threaded, slab-backed direct-poll async executor for `wasm32-unknown-unknown`.
//!
//! Replaces `wasm_bindgen_futures::future_to_promise` on Workers exports and internal
//! `wait_until` / Durable Object bridges to eliminate:
//! - The extra `queueMicrotask` + `Queue` hop on every `.await` resumption.
//! - Per-task `Rc` waker allocations and refcount traffic.
//! - Promise executor closure / JS resolver allocation for sync-completing handlers.

#[cfg(any(all(target_arch = "wasm32", not(target_os = "emscripten")), test))]
use std::cell::{Cell, RefCell};
use std::future::Future;
#[cfg(any(all(target_arch = "wasm32", not(target_os = "emscripten")), test))]
use std::pin::Pin;
#[cfg(any(all(target_arch = "wasm32", not(target_os = "emscripten")), test))]
use std::task::{Context, Poll, RawWaker, RawWakerVTable, Waker};

use wasm_bindgen::JsValue;

/// Re-exports used by `worker-macros` when `WASM_BINDGEN_USE_JS_SYS` is enabled.
#[doc(hidden)]
pub mod __js_sys {
    pub use js_sys::JsString;
    pub use js_sys::Promise;

    pub mod futures {
        pub use super::super::future_to_promise;
        pub use js_sys::futures::spawn_local;
    }
}

/// Converts a Rust `Future` into a JavaScript `Promise` driven by the direct-poll executor.
///
/// On `wasm32-unknown-emscripten`, delegates directly to `js_sys::futures::future_to_promise` so
/// `wait_until` / Durable Object bridges never mix direct-poll with Emscripten's hosted Tokio
/// event loop.
///
/// The initial poll is deferred to a microtask (matching `wasm_bindgen_futures::future_to_promise`
/// so panics/aborts/JS errors during the first poll behave identically with the Workers panic
/// recovery shim). All subsequent external wakes (e.g. `Promise.then` or `setTimeout`) poll the
/// task directly inside the caller's turn when `POLL_DEPTH == 0`, eliminating the extra
/// `queueMicrotask` + `Queue` double-hop on every `.await`. Re-entrant wakes (`POLL_DEPTH > 0`)
/// and initial polls are batched into a single `Promise.resolve().then(drain)` V8 microtask
/// (avoiding `workerd`'s JSG `queueMicrotask` C++ crossing and per-wake closure allocation).
#[cfg(all(target_family = "wasm", not(target_os = "wasi"), panic = "unwind"))]
pub fn future_to_promise<F>(future: F) -> js_sys::Promise
where
    F: Future<Output = Result<JsValue, JsValue>> + 'static + std::panic::UnwindSafe,
{
    #[cfg(target_os = "emscripten")]
    {
        js_sys::futures::future_to_promise(future)
    }
    #[cfg(not(target_os = "emscripten"))]
    {
        spawn_future(Box::pin(future))
    }
}

/// Converts a Rust `Future` into a JavaScript `Promise` driven by the direct-poll executor.
#[cfg(not(all(target_family = "wasm", not(target_os = "wasi"), panic = "unwind")))]
pub fn future_to_promise<F>(future: F) -> js_sys::Promise
where
    F: Future<Output = Result<JsValue, JsValue>> + 'static,
{
    #[cfg(target_os = "emscripten")]
    {
        js_sys::futures::future_to_promise(future)
    }
    #[cfg(all(target_arch = "wasm32", not(target_os = "emscripten")))]
    {
        spawn_future(Box::pin(future))
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        drop(future);
        unimplemented!("worker::executor::future_to_promise is only supported on wasm32 targets")
    }
}

/// Resets JS-side resolver arrays and invalidates any pending pre-reset microtasks.
/// Called from `worker::init` on every Wasm instantiation / reinitialization.
#[cfg(all(target_arch = "wasm32", not(target_os = "emscripten")))]
pub(crate) fn reset_js_state() {
    runtime::reset_js_state();
}

#[cfg(any(all(target_arch = "wasm32", not(target_os = "emscripten")), test))]
mod core {
    use super::*;

    /// 18-bit slot index (up to 262,144 concurrent tasks) + 14-bit generation (16,384 wraps),
    /// packed directly into the `usize` `RawWaker` data pointer on wasm32.
    pub(super) const SLOT_BITS: u32 = 18;
    pub(super) const MAX_SLOTS: usize = 1 << SLOT_BITS;
    pub(super) const SLOT_MASK: usize = MAX_SLOTS - 1;
    pub(super) const GEN_MASK: u16 = ((1u32 << (32 - SLOT_BITS)) - 1) as u16;

    pub(super) type TaskFuture = Pin<Box<dyn Future<Output = Result<OutputVal, OutputVal>>>>;

    struct TaskState {
        /// `None` only while this task's future is checked out on the stack for polling.
        future: Option<TaskFuture>,
        /// Set when a wake arrived while this task was checked out or while a microtask
        /// wake is already scheduled for this `(slot, generation)`.
        wake_queued: bool,
    }

    pub(super) struct Slot {
        pub(super) generation: u16,
        task: Option<TaskState>,
    }

    pub(super) struct Slab {
        pub(super) slots: Vec<Slot>,
        pub(super) free_list: Vec<usize>,
    }

    impl Slab {
        const fn new() -> Self {
            Self {
                slots: Vec::new(),
                free_list: Vec::new(),
            }
        }

        /// Allocates a slot storing `future` queued for its initial microtask poll.
        fn alloc_queued(&mut self, future: TaskFuture) -> (usize, u16) {
            if let Some(idx) = self.free_list.pop() {
                let slot = &mut self.slots[idx];
                debug_assert!(slot.task.is_none());
                slot.task = Some(TaskState {
                    future: Some(future),
                    wake_queued: true,
                });
                (idx, slot.generation)
            } else {
                let idx = self.slots.len();
                assert!(
                    idx < MAX_SLOTS,
                    "worker executor task limit exceeded (max {MAX_SLOTS} concurrent tasks)"
                );
                self.slots.push(Slot {
                    generation: 0,
                    task: Some(TaskState {
                        future: Some(future),
                        wake_queued: true,
                    }),
                });
                (idx, 0)
            }
        }

        /// Retires the task (bumping generation and clearing `task`) without yet returning
        /// `idx` to `free_list`, preventing slot reuse while JS settles the promise.
        fn retire(&mut self, idx: usize) {
            let slot = &mut self.slots[idx];
            slot.generation = slot.generation.wrapping_add(1) & GEN_MASK;
            slot.task = None;
        }

        /// Returns a retired slot index to `free_list`.
        fn release(&mut self, idx: usize) {
            debug_assert!(self.slots[idx].task.is_none());
            self.free_list.push(idx);
        }

        /// Retires and immediately returns `idx` to `free_list`.
        fn free(&mut self, idx: usize) {
            self.retire(idx);
            self.release(idx);
        }
    }

    thread_local! {
        pub(super) static SLAB: RefCell<Slab> = const { RefCell::new(Slab::new()) };
        pub(super) static POLL_DEPTH: Cell<u32> = const { Cell::new(0) };
    }

    struct PollDepthGuard;

    impl PollDepthGuard {
        #[inline]
        fn enter() -> Self {
            POLL_DEPTH.with(|d| d.set(d.get() + 1));
            Self
        }
    }

    impl Drop for PollDepthGuard {
        #[inline]
        fn drop(&mut self) {
            POLL_DEPTH.with(|d| d.set(d.get() - 1));
        }
    }

    /// Cleans up a checked-out slab slot (and its JS promise handles, if allocated) if
    /// `Future::poll` unwinds via a foreign JS exception or uncaught panic.
    struct SlotCleanupGuard {
        slot: usize,
        has_promise: bool,
        armed: bool,
    }

    impl SlotCleanupGuard {
        #[inline]
        fn new(slot: usize, has_promise: bool) -> Self {
            Self {
                slot,
                has_promise,
                armed: true,
            }
        }

        #[inline]
        fn disarm(&mut self) {
            self.armed = false;
        }
    }

    impl Drop for SlotCleanupGuard {
        fn drop(&mut self) {
            if self.armed {
                SLAB.with(|slab| slab.borrow_mut().free(self.slot));
                if self.has_promise {
                    runtime::clear_promise(self.slot as u32);
                }
            }
        }
    }

    /// Returns a retired slot index to `free_list` once JS promise settlement finishes.
    struct ReleaseSlotOnDrop(usize);

    impl Drop for ReleaseSlotOnDrop {
        #[inline]
        fn drop(&mut self) {
            SLAB.with(|slab| slab.borrow_mut().release(self.0));
        }
    }

    #[inline]
    pub(super) fn encode_waker_data(slot: usize, gen: u16) -> *const () {
        debug_assert!(slot < MAX_SLOTS);
        debug_assert!(gen <= GEN_MASK);
        std::ptr::without_provenance(((gen as usize) << SLOT_BITS) | slot)
    }

    #[inline]
    pub(super) fn decode_waker_data(data: *const ()) -> (usize, u16) {
        let raw = data.addr();
        let slot = raw & SLOT_MASK;
        let gen = ((raw >> SLOT_BITS) as u16) & GEN_MASK;
        (slot, gen)
    }

    static WAKER_VTABLE: RawWakerVTable =
        RawWakerVTable::new(waker_clone, waker_wake, waker_wake_by_ref, waker_drop);

    unsafe fn waker_clone(data: *const ()) -> RawWaker {
        RawWaker::new(data, &WAKER_VTABLE)
    }

    unsafe fn waker_wake(data: *const ()) {
        let (slot, gen) = decode_waker_data(data);
        wake_task(slot, gen);
    }

    unsafe fn waker_wake_by_ref(data: *const ()) {
        let (slot, gen) = decode_waker_data(data);
        wake_task(slot, gen);
    }

    unsafe fn waker_drop(_data: *const ()) {}

    #[inline]
    pub(super) fn make_waker(slot: usize, gen: u16) -> Waker {
        let raw = RawWaker::new(encode_waker_data(slot, gen), &WAKER_VTABLE);
        // SAFETY: `WAKER_VTABLE` functions are safe to call on any thread-local wasm32
        // (or single-threaded test) executor; `data` encodes only `(slot, gen)` integers
        // with no heap ownership, so `clone` and `drop` are trivially sound.
        unsafe { Waker::from_raw(raw) }
    }

    enum PollOutcome {
        Ready(Result<OutputVal, OutputVal>),
        Pending,
        #[cfg(any(
            all(target_family = "wasm", not(target_os = "wasi"), panic = "unwind"),
            all(test, not(target_arch = "wasm32"))
        ))]
        Panicked(Box<dyn std::any::Any + Send>),
    }

    #[inline]
    fn poll_future(future: &mut TaskFuture, cx: &mut Context<'_>) -> PollOutcome {
        #[cfg(any(
            all(target_family = "wasm", not(target_os = "wasi"), panic = "unwind"),
            all(test, not(target_arch = "wasm32"))
        ))]
        {
            match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                future.as_mut().poll(cx)
            })) {
                Ok(Poll::Ready(res)) => PollOutcome::Ready(res),
                Ok(Poll::Pending) => PollOutcome::Pending,
                Err(payload) => PollOutcome::Panicked(payload),
            }
        }
        #[cfg(not(any(
            all(target_family = "wasm", not(target_os = "wasi"), panic = "unwind"),
            all(test, not(target_arch = "wasm32"))
        )))]
        {
            match future.as_mut().poll(cx) {
                Poll::Ready(res) => PollOutcome::Ready(res),
                Poll::Pending => PollOutcome::Pending,
            }
        }
    }

    pub(super) fn spawn_future(future: TaskFuture) -> PromiseHandle {
        let (slot, gen) = SLAB.with(|slab| slab.borrow_mut().alloc_queued(future));
        runtime::spawn_promise(slot as u32, gen)
    }

    fn poll_checked_out_task(slot: usize, gen: u16, future: TaskFuture) {
        // Drop order on unwind: `future` -> `poll_guard` -> `cleanup`.
        let mut cleanup = SlotCleanupGuard::new(slot, true);
        let poll_guard = PollDepthGuard::enter();
        let mut future = future;

        let waker = make_waker(slot, gen);
        let mut cx = Context::from_waker(&waker);
        let outcome = poll_future(&mut future, &mut cx);

        match outcome {
            PollOutcome::Pending => {
                drop(poll_guard);
                let needs_wake = SLAB.with(|slab| {
                    let mut slab = slab.borrow_mut();
                    let task = slab.slots[slot]
                        .task
                        .as_mut()
                        .expect("checked-out task missing from slab");
                    task.future = Some(future);
                    task.wake_queued
                });
                cleanup.disarm();
                if needs_wake {
                    runtime::schedule_wake(slot as u32, gen);
                }
            }
            settled => {
                // Drop future while `poll_guard` is active so any wakes in `Drop` defer safely.
                drop(future);
                drop(poll_guard);
                SLAB.with(|slab| slab.borrow_mut().retire(slot));
                cleanup.disarm();
                let _release = ReleaseSlotOnDrop(slot);
                match settled {
                    PollOutcome::Ready(Ok(val)) => runtime::resolve_promise(slot as u32, val),
                    PollOutcome::Ready(Err(err)) => runtime::reject_promise(slot as u32, err),
                    #[cfg(any(
                        all(target_family = "wasm", not(target_os = "wasi"), panic = "unwind"),
                        all(test, not(target_arch = "wasm32"))
                    ))]
                    PollOutcome::Panicked(payload) => {
                        let err = runtime::panic_to_error(payload);
                        runtime::reject_promise(slot as u32, err);
                    }
                    PollOutcome::Pending => unreachable!(),
                }
            }
        }
    }

    fn wake_task(slot: usize, gen: u16) {
        if POLL_DEPTH.with(Cell::get) == 0 {
            // Direct-poll fast path: resume immediately inside the caller's microtask / callback.
            let future = SLAB.with(|slab| {
                let mut slab = slab.borrow_mut();
                let entry = slab.slots.get_mut(slot)?;
                if entry.generation != gen {
                    return None;
                }
                let task = entry.task.as_mut()?;
                let future = task.future.take()?;
                task.wake_queued = false;
                Some(future)
            });
            if let Some(future) = future {
                poll_checked_out_task(slot, gen, future);
            }
        } else {
            // Re-entrant wake from inside an active poll: defer via the batched Promise microtask.
            let should_schedule = SLAB.with(|slab| {
                let mut slab = slab.borrow_mut();
                let Some(entry) = slab.slots.get_mut(slot) else {
                    return false;
                };
                if entry.generation != gen {
                    return false;
                }
                let Some(task) = entry.task.as_mut() else {
                    return false;
                };
                if task.future.is_none() {
                    // Checked out on the current stack; its poll frame will schedule one
                    // microtask if it returns Pending.
                    task.wake_queued = true;
                    return false;
                }
                if task.wake_queued {
                    return false;
                }
                task.wake_queued = true;
                true
            });
            if should_schedule {
                runtime::schedule_wake(slot as u32, gen);
            }
        }
    }

    pub(super) fn poll_scheduled(slot: usize, gen: u16) {
        let future = SLAB.with(|slab| {
            let mut slab = slab.borrow_mut();
            let entry = slab.slots.get_mut(slot)?;
            if entry.generation != gen {
                return None;
            }
            let task = entry.task.as_mut()?;
            if !task.wake_queued {
                return None;
            }
            let future = task.future.take()?;
            task.wake_queued = false;
            Some(future)
        });
        if let Some(future) = future {
            poll_checked_out_task(slot, gen, future);
        }
    }
}

#[cfg(all(target_arch = "wasm32", not(target_os = "emscripten")))]
use core::spawn_future;
#[cfg(all(target_arch = "wasm32", not(target_os = "emscripten")))]
type OutputVal = JsValue;
#[cfg(all(target_arch = "wasm32", not(target_os = "emscripten")))]
type PromiseHandle = js_sys::Promise;

#[cfg(all(target_arch = "wasm32", not(target_os = "emscripten")))]
mod runtime {
    use std::cell::Cell;
    use wasm_bindgen::prelude::*;

    use super::core::poll_scheduled;

    #[wasm_bindgen(inline_js = "
const RESOLVED = Promise.resolve();
const RESOLVERS = [];
const REJECTORS = [];
const PENDING = [];
let drain_scheduled = false;
let wake_cb = null;
let instance_id = 0;

function drain() {
    const len = PENDING.length;
    if (len === 0) {
        drain_scheduled = false;
        return;
    }
    const id = instance_id;
    let i = 0;
    while (i < len) {
        const slot = PENDING[i++];
        const gen = PENDING[i++];
        if (id !== instance_id || wake_cb === null) {
            PENDING.length = 0;
            drain_scheduled = false;
            return;
        }
        try {
            wake_cb(slot, gen);
        } catch (e) {
            if (e instanceof WebAssembly.RuntimeError && globalThis.__worker_init_state) {
                globalThis.__worker_init_state.criticalError = true;
            }
            if (i < PENDING.length && id === instance_id) {
                PENDING.splice(0, i);
                drain_scheduled = true;
                RESOLVED.then(drain);
            } else {
                PENDING.length = 0;
                drain_scheduled = false;
            }
            throw e;
        }
    }
    if (PENDING.length > len) {
        PENDING.splice(0, len);
        drain_scheduled = true;
        RESOLVED.then(drain);
    } else {
        PENDING.length = 0;
        drain_scheduled = false;
    }
}

export function spawn_promise(slot, gen) {
    const p = new Promise((resolve, reject) => {
        RESOLVERS[slot] = resolve;
        REJECTORS[slot] = reject;
    });
    PENDING.push(slot, gen);
    if (!drain_scheduled) {
        drain_scheduled = true;
        RESOLVED.then(drain);
    }
    return p;
}

export function resolve_promise(slot, val) {
    const resolve = RESOLVERS[slot];
    RESOLVERS[slot] = undefined;
    REJECTORS[slot] = undefined;
    resolve(val);
}

export function reject_promise(slot, err) {
    const reject = REJECTORS[slot];
    RESOLVERS[slot] = undefined;
    REJECTORS[slot] = undefined;
    reject(err);
}

export function clear_promise(slot) {
    RESOLVERS[slot] = undefined;
    REJECTORS[slot] = undefined;
}

export function init_wake_trampoline(cb) {
    wake_cb = cb;
}

export function schedule_wake(slot, gen) {
    PENDING.push(slot, gen);
    if (!drain_scheduled) {
        drain_scheduled = true;
        RESOLVED.then(drain);
    }
}

export function reset_js_state() {
    instance_id++;
    PENDING.length = 0;
    drain_scheduled = false;
    RESOLVERS.length = 0;
    REJECTORS.length = 0;
    wake_cb = null;
}
")]
    extern "C" {
        #[wasm_bindgen(js_name = spawn_promise)]
        fn js_spawn_promise(slot: u32, gen: u32) -> js_sys::Promise;
        pub(super) fn resolve_promise(slot: u32, val: JsValue);
        pub(super) fn reject_promise(slot: u32, err: JsValue);
        pub(super) fn clear_promise(slot: u32);
        fn init_wake_trampoline(cb: JsValue);
        #[wasm_bindgen(js_name = schedule_wake)]
        fn js_schedule_wake(slot: u32, gen: u32);
        #[wasm_bindgen(js_name = reset_js_state)]
        fn js_reset_js_state();
    }

    thread_local! {
        static WAKE_TRAMPOLINE_INIT: Cell<bool> = const { Cell::new(false) };
    }

    #[inline]
    fn ensure_trampoline() {
        WAKE_TRAMPOLINE_INIT.with(|init| {
            if !init.get() {
                let cb = Closure::<dyn Fn(u32, u32)>::new(|slot: u32, gen: u32| {
                    poll_scheduled(slot as usize, gen as u16);
                });
                init_wake_trampoline(cb.into_js_value());
                init.set(true);
            }
        });
    }

    pub(super) fn spawn_promise(slot: u32, gen: u16) -> js_sys::Promise {
        ensure_trampoline();
        js_spawn_promise(slot, u32::from(gen))
    }

    pub(super) fn schedule_wake(slot: u32, gen: u16) {
        ensure_trampoline();
        js_schedule_wake(slot, u32::from(gen));
    }

    pub(super) fn reset_js_state() {
        WAKE_TRAMPOLINE_INIT.with(|init| init.set(false));
        js_reset_js_state();
    }

    #[cfg(all(not(target_os = "wasi"), panic = "unwind"))]
    #[inline]
    pub(super) fn panic_to_error(payload: Box<dyn std::any::Any + Send>) -> JsValue {
        wasm_bindgen::__rt::panic_to_panic_error(payload)
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
type OutputVal = String;
#[cfg(all(test, not(target_arch = "wasm32")))]
type PromiseHandle = runtime::TestPromise;

#[cfg(all(test, not(target_arch = "wasm32")))]
mod runtime {
    use std::cell::RefCell;
    use std::collections::VecDeque;
    use std::rc::Rc;

    use super::core::{poll_scheduled, POLL_DEPTH, SLAB};

    #[derive(Debug, Clone, PartialEq, Eq)]
    pub(super) enum Settlement {
        Pending,
        Resolved(String),
        Rejected(String),
    }

    #[derive(Debug, Clone)]
    pub(super) struct TestPromise(Rc<RefCell<Settlement>>);

    impl TestPromise {
        pub(super) fn state(&self) -> Settlement {
            self.0.borrow().clone()
        }
    }

    #[derive(Default)]
    pub(super) struct MockJs {
        resolvers: Vec<Option<Rc<RefCell<Settlement>>>>,
        pub(super) microtasks: VecDeque<(u32, u16)>,
        pub(super) spawn_promise_calls: usize,
        pub(super) microtask_calls: usize,
    }

    thread_local! {
        pub(super) static MOCK_JS: RefCell<MockJs> = RefCell::new(MockJs::default());
    }

    pub(super) fn reset_all() {
        MOCK_JS.with(|m| *m.borrow_mut() = MockJs::default());
        SLAB.with(|s| {
            let mut s = s.borrow_mut();
            s.slots.clear();
            s.free_list.clear();
        });
        POLL_DEPTH.with(|d| d.set(0));
    }

    pub(super) fn drain_microtasks() -> usize {
        let mut drained = 0;
        loop {
            let next = MOCK_JS.with(|m| m.borrow_mut().microtasks.pop_front());
            let Some((slot, gen)) = next else {
                break;
            };
            drained += 1;
            poll_scheduled(slot as usize, gen);
        }
        drained
    }

    pub(super) fn spawn_promise(slot: u32, gen: u16) -> TestPromise {
        let idx = slot as usize;
        let cell = Rc::new(RefCell::new(Settlement::Pending));
        MOCK_JS.with(|m| {
            let mut m = m.borrow_mut();
            m.spawn_promise_calls += 1;
            if m.resolvers.len() <= idx {
                m.resolvers.resize(idx + 1, None);
            }
            assert!(
                m.resolvers[idx].is_none(),
                "resolver slot {idx} overwritten before settle"
            );
            m.resolvers[idx] = Some(cell.clone());
            m.microtasks.push_back((slot, gen));
        });
        TestPromise(cell)
    }

    pub(super) fn resolve_promise(slot: u32, val: String) {
        let cell = MOCK_JS.with(|m| {
            m.borrow_mut().resolvers[slot as usize]
                .take()
                .expect("resolve_promise called on empty slot")
        });
        *cell.borrow_mut() = Settlement::Resolved(val);
    }

    pub(super) fn reject_promise(slot: u32, err: String) {
        let cell = MOCK_JS.with(|m| {
            m.borrow_mut().resolvers[slot as usize]
                .take()
                .expect("reject_promise called on empty slot")
        });
        *cell.borrow_mut() = Settlement::Rejected(err);
    }

    pub(super) fn clear_promise(slot: u32) {
        MOCK_JS.with(|m| {
            let mut m = m.borrow_mut();
            if let Some(entry) = m.resolvers.get_mut(slot as usize) {
                *entry = None;
            }
        });
    }

    pub(super) fn schedule_wake(slot: u32, gen: u16) {
        MOCK_JS.with(|m| {
            let mut m = m.borrow_mut();
            m.microtask_calls += 1;
            m.microtasks.push_back((slot, gen));
        });
    }

    pub(super) fn panic_to_error(payload: Box<dyn std::any::Any + Send>) -> String {
        let msg = if let Some(s) = payload.downcast_ref::<&str>() {
            *s
        } else if let Some(s) = payload.downcast_ref::<String>() {
            s.as_str()
        } else {
            "No panic message available"
        };
        format!("PanicError: {msg}")
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::future::Future;
    use std::pin::Pin;
    use std::rc::Rc;
    use std::task::{Context, Poll, Waker};

    use super::core::{
        decode_waker_data, encode_waker_data, make_waker, spawn_future, GEN_MASK, MAX_SLOTS,
        POLL_DEPTH, SLAB,
    };
    use super::runtime::{drain_microtasks, reset_all, Settlement, MOCK_JS};

    type ReadyCell = Rc<Cell<Option<Result<String, String>>>>;
    type WakerCell = Rc<RefCell<Option<Waker>>>;
    type PollCount = Rc<Cell<usize>>;

    struct ManualFuture {
        ready: ReadyCell,
        waker: WakerCell,
        polls: PollCount,
    }

    impl ManualFuture {
        fn new() -> (Self, ReadyCell, WakerCell, PollCount) {
            let ready = Rc::new(Cell::new(None));
            let waker = Rc::new(RefCell::new(None));
            let polls = Rc::new(Cell::new(0));
            (
                Self {
                    ready: ready.clone(),
                    waker: waker.clone(),
                    polls: polls.clone(),
                },
                ready,
                waker,
                polls,
            )
        }
    }

    impl Future for ManualFuture {
        type Output = Result<String, String>;

        fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
            self.polls.set(self.polls.get() + 1);
            if let Some(res) = self.ready.take() {
                Poll::Ready(res)
            } else {
                *self.waker.borrow_mut() = Some(cx.waker().clone());
                Poll::Pending
            }
        }
    }

    #[test]
    fn waker_encoding_roundtrip_boundaries() {
        for &(slot, gen) in &[
            (0usize, 0u16),
            (1, 1),
            (MAX_SLOTS - 1, GEN_MASK),
            (12_345, 9_999),
            (MAX_SLOTS - 1, 0),
            (0, GEN_MASK),
        ] {
            let encoded = encode_waker_data(slot, gen);
            assert_eq!(decode_waker_data(encoded), (slot, gen));
        }

        let w1 = make_waker(42, 7);
        let w2 = w1.clone();
        let w3 = make_waker(42, 8);
        assert!(w1.will_wake(&w2));
        assert!(!w1.will_wake(&w3));
    }

    #[test]
    fn initial_poll_defers_and_resolves_ok() {
        reset_all();
        let p = spawn_future(Box::pin(async { Ok("hello".to_string()) }));
        assert_eq!(p.state(), Settlement::Pending);
        assert_eq!(drain_microtasks(), 1);
        assert_eq!(p.state(), Settlement::Resolved("hello".to_string()));
        MOCK_JS.with(|m| {
            let m = m.borrow();
            assert_eq!(m.spawn_promise_calls, 1);
            assert_eq!(m.microtask_calls, 0);
        });
        assert_eq!(POLL_DEPTH.with(Cell::get), 0);
        SLAB.with(|s| {
            let s = s.borrow();
            assert_eq!(s.slots.len(), 1);
            assert_eq!(s.free_list, vec![0]);
            assert_eq!(s.slots[0].generation, 1);
        });
    }

    #[test]
    fn initial_poll_defers_and_rejects_err() {
        reset_all();
        let p = spawn_future(Box::pin(async { Err("bad".to_string()) }));
        assert_eq!(p.state(), Settlement::Pending);
        assert_eq!(drain_microtasks(), 1);
        assert_eq!(p.state(), Settlement::Rejected("bad".to_string()));
        MOCK_JS.with(|m| {
            let m = m.borrow();
            assert_eq!(m.spawn_promise_calls, 1);
            assert_eq!(m.microtask_calls, 0);
        });
        assert_eq!(POLL_DEPTH.with(Cell::get), 0);
    }

    #[test]
    fn initial_poll_panic_rejects_and_frees_slot() {
        reset_all();
        let p = spawn_future(Box::pin(async {
            panic!("boom on initial poll");
        }));
        assert_eq!(p.state(), Settlement::Pending);
        assert_eq!(drain_microtasks(), 1);
        assert_eq!(
            p.state(),
            Settlement::Rejected("PanicError: boom on initial poll".to_string())
        );
        assert_eq!(POLL_DEPTH.with(Cell::get), 0);
        SLAB.with(|s| {
            let s = s.borrow();
            assert_eq!(s.free_list, vec![0]);
            assert_eq!(s.slots[0].generation, 1);
        });
    }

    #[test]
    fn async_direct_poll_uses_zero_extra_microtasks() {
        reset_all();
        let (fut, ready, waker, polls) = ManualFuture::new();
        let p = spawn_future(Box::pin(fut));
        assert_eq!(p.state(), Settlement::Pending);
        assert_eq!(drain_microtasks(), 1);
        assert_eq!(polls.get(), 1);
        MOCK_JS.with(|m| assert_eq!(m.borrow().spawn_promise_calls, 1));

        // External wake at POLL_DEPTH == 0 polls directly and resolves immediately.
        ready.set(Some(Ok("done".to_string())));
        waker.borrow_mut().take().unwrap().wake();

        assert_eq!(p.state(), Settlement::Resolved("done".to_string()));
        assert_eq!(polls.get(), 2);
        MOCK_JS.with(|m| assert_eq!(m.borrow().microtask_calls, 0));
        assert_eq!(POLL_DEPTH.with(Cell::get), 0);
        SLAB.with(|s| assert_eq!(s.borrow().free_list, vec![0]));
    }

    #[test]
    fn multi_step_async_direct_poll() {
        reset_all();
        let step = Rc::new(Cell::new(0usize));
        let waker = Rc::new(RefCell::new(None::<Waker>));
        let step_c = step.clone();
        let waker_c = waker.clone();

        struct StepFut {
            step: Rc<Cell<usize>>,
            waker: Rc<RefCell<Option<Waker>>>,
        }
        impl Future for StepFut {
            type Output = Result<String, String>;
            fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
                let s = self.step.get();
                self.step.set(s + 1);
                if s >= 3 {
                    Poll::Ready(Ok("step3".to_string()))
                } else {
                    *self.waker.borrow_mut() = Some(cx.waker().clone());
                    Poll::Pending
                }
            }
        }

        let p = spawn_future(Box::pin(StepFut {
            step: step_c,
            waker: waker_c,
        }));
        assert_eq!(drain_microtasks(), 1);
        assert_eq!(step.get(), 1);
        assert_eq!(p.state(), Settlement::Pending);

        let w = waker.borrow().clone().unwrap();
        w.wake_by_ref();
        assert_eq!(step.get(), 2);
        assert_eq!(p.state(), Settlement::Pending);

        let w = waker.borrow().clone().unwrap();
        w.wake_by_ref();
        assert_eq!(step.get(), 3);
        assert_eq!(p.state(), Settlement::Pending);

        waker.borrow_mut().take().unwrap().wake();
        assert_eq!(step.get(), 4);
        assert_eq!(p.state(), Settlement::Resolved("step3".to_string()));
        MOCK_JS.with(|m| assert_eq!(m.borrow().microtask_calls, 0));
    }

    #[test]
    fn self_wake_during_initial_poll_schedules_one_microtask() {
        reset_all();
        struct YieldOnce(bool);
        impl Future for YieldOnce {
            type Output = Result<String, String>;
            fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
                if self.0 {
                    Poll::Ready(Ok("yielded".to_string()))
                } else {
                    self.0 = true;
                    // Multiple wakes during poll must coalesce into a single microtask.
                    cx.waker().wake_by_ref();
                    cx.waker().wake_by_ref();
                    Poll::Pending
                }
            }
        }

        let p = spawn_future(Box::pin(YieldOnce(false)));
        assert_eq!(p.state(), Settlement::Pending);
        assert_eq!(drain_microtasks(), 2);
        MOCK_JS.with(|m| assert_eq!(m.borrow().microtask_calls, 1));
        assert_eq!(p.state(), Settlement::Resolved("yielded".to_string()));
    }

    #[test]
    fn self_wake_then_ready_schedules_no_microtask() {
        reset_all();
        struct WakeThenReady;
        impl Future for WakeThenReady {
            type Output = Result<String, String>;
            fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
                cx.waker().wake_by_ref();
                Poll::Ready(Ok("immediate".to_string()))
            }
        }

        let p = spawn_future(Box::pin(WakeThenReady));
        assert_eq!(drain_microtasks(), 1);
        assert_eq!(p.state(), Settlement::Resolved("immediate".to_string()));
        MOCK_JS.with(|m| {
            let m = m.borrow();
            assert_eq!(m.spawn_promise_calls, 1);
            assert_eq!(m.microtask_calls, 0);
        });
    }

    #[test]
    fn reentrant_cross_task_wake_defers_and_deduplicates() {
        reset_all();
        let (fut_b, ready_b, waker_b, polls_b) = ManualFuture::new();
        let p_b = spawn_future(Box::pin(fut_b));
        assert_eq!(drain_microtasks(), 1);
        assert_eq!(polls_b.get(), 1);
        assert_eq!(p_b.state(), Settlement::Pending);

        // Task A wakes Task B multiple times during Task A's own poll (POLL_DEPTH == 1).
        let ready_b_c = ready_b.clone();
        let waker_b_c = waker_b.clone();
        let polls_b_during_a = Rc::new(Cell::new(0usize));
        let polls_b_during_a_c = polls_b_during_a.clone();
        let polls_b_c = polls_b.clone();

        let p_a = spawn_future(Box::pin(async move {
            ready_b_c.set(Some(Ok("from-a".to_string())));
            let w = waker_b_c.borrow().clone().unwrap();
            w.wake_by_ref();
            w.wake_by_ref();
            w.wake();
            // Task B must NOT have been polled synchronously inside Task A's poll.
            polls_b_during_a_c.set(polls_b_c.get());
            Ok("a-done".to_string())
        }));

        assert_eq!(drain_microtasks(), 2);
        assert_eq!(p_a.state(), Settlement::Resolved("a-done".to_string()));
        assert_eq!(polls_b_during_a.get(), 1);
        assert_eq!(polls_b.get(), 2);
        assert_eq!(p_b.state(), Settlement::Resolved("from-a".to_string()));
        MOCK_JS.with(|m| assert_eq!(m.borrow().microtask_calls, 1));
    }

    #[test]
    fn nested_spawn_inside_poll_avoids_refcell_conflict() {
        reset_all();
        let (inner_fut, inner_ready, inner_waker, inner_polls) = ManualFuture::new();
        let inner_promise = Rc::new(RefCell::new(None));
        let inner_promise_c = inner_promise.clone();

        let outer = spawn_future(Box::pin(async move {
            let sync_p = spawn_future(Box::pin(async { Ok("nested-sync".to_string()) }));
            assert_eq!(sync_p.state(), Settlement::Pending);
            let async_p = spawn_future(Box::pin(inner_fut));
            *inner_promise_c.borrow_mut() = Some(async_p);
            Ok("outer".to_string())
        }));

        assert_eq!(drain_microtasks(), 3);
        assert_eq!(outer.state(), Settlement::Resolved("outer".to_string()));
        assert_eq!(POLL_DEPTH.with(Cell::get), 0);
        assert_eq!(inner_polls.get(), 1);

        inner_ready.set(Some(Ok("nested-async".to_string())));
        inner_waker.borrow_mut().take().unwrap().wake();
        assert_eq!(
            inner_promise.borrow().as_ref().unwrap().state(),
            Settlement::Resolved("nested-async".to_string())
        );
    }

    #[test]
    fn stale_waker_after_slot_reuse_is_ignored() {
        reset_all();
        let (fut1, ready1, waker1, _) = ManualFuture::new();
        let p1 = spawn_future(Box::pin(fut1));
        assert_eq!(drain_microtasks(), 1);
        let stale_waker = waker1.borrow().clone().unwrap();

        ready1.set(Some(Ok("first".to_string())));
        waker1.borrow_mut().take().unwrap().wake();
        assert_eq!(p1.state(), Settlement::Resolved("first".to_string()));

        // Reuse slot 0 with a new generation.
        let (fut2, ready2, waker2, polls2) = ManualFuture::new();
        let p2 = spawn_future(Box::pin(fut2));
        assert_eq!(drain_microtasks(), 1);
        assert_eq!(polls2.get(), 1);
        SLAB.with(|s| {
            let s = s.borrow();
            assert_eq!(s.slots.len(), 1);
            assert_eq!(s.slots[0].generation, 1);
        });

        // Waking with task 1's stale waker must be a safe no-op.
        stale_waker.wake_by_ref();
        stale_waker.wake();
        assert_eq!(polls2.get(), 1);
        assert_eq!(p2.state(), Settlement::Pending);

        ready2.set(Some(Ok("second".to_string())));
        waker2.borrow_mut().take().unwrap().wake();
        assert_eq!(polls2.get(), 2);
        assert_eq!(p2.state(), Settlement::Resolved("second".to_string()));
    }

    #[test]
    fn stale_microtask_skipped_after_direct_poll() {
        reset_all();
        let (fut_b, ready_b, waker_b, polls_b) = ManualFuture::new();
        let p_b = spawn_future(Box::pin(fut_b));
        assert_eq!(drain_microtasks(), 1);
        assert_eq!(polls_b.get(), 1);

        // Queue a microtask for Task B from inside Task A's poll.
        let w = waker_b.borrow().clone().unwrap();
        let _p_a = spawn_future(Box::pin(async move {
            w.wake();
            Ok("a".to_string())
        }));
        // Run ONLY Task A's initial microtask (not Task B's queued microtask yet).
        let first = MOCK_JS.with(|m| m.borrow_mut().microtasks.pop_front().unwrap());
        super::core::poll_scheduled(first.0 as usize, first.1);
        MOCK_JS.with(|m| assert_eq!(m.borrow().microtask_calls, 1));

        // Before the microtask runs, wake Task B externally (direct-poll).
        let w = waker_b.borrow().clone().unwrap();
        w.wake_by_ref();
        assert_eq!(polls_b.get(), 2);
        assert_eq!(p_b.state(), Settlement::Pending);

        // Now draining the queued microtask must NOT cause a spurious 3rd poll.
        assert_eq!(drain_microtasks(), 1);
        assert_eq!(polls_b.get(), 2);

        ready_b.set(Some(Ok("done".to_string())));
        waker_b.borrow_mut().take().unwrap().wake();
        assert_eq!(polls_b.get(), 3);
        assert_eq!(p_b.state(), Settlement::Resolved("done".to_string()));
    }

    #[test]
    fn panic_on_async_poll_rejects_and_frees_slot() {
        reset_all();
        let waker = Rc::new(RefCell::new(None::<Waker>));
        let waker_c = waker.clone();
        struct PanicOnSecondPoll {
            polled: bool,
            waker: Rc<RefCell<Option<Waker>>>,
        }
        impl Future for PanicOnSecondPoll {
            type Output = Result<String, String>;
            fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
                if !self.polled {
                    self.polled = true;
                    *self.waker.borrow_mut() = Some(cx.waker().clone());
                    Poll::Pending
                } else {
                    panic!("async poll boom");
                }
            }
        }

        let p = spawn_future(Box::pin(PanicOnSecondPoll {
            polled: false,
            waker: waker_c,
        }));
        assert_eq!(drain_microtasks(), 1);
        assert_eq!(p.state(), Settlement::Pending);

        waker.borrow_mut().take().unwrap().wake();
        assert_eq!(
            p.state(),
            Settlement::Rejected("PanicError: async poll boom".to_string())
        );
        assert_eq!(POLL_DEPTH.with(Cell::get), 0);
        SLAB.with(|s| {
            let s = s.borrow();
            assert_eq!(s.free_list, vec![0]);
            assert_eq!(s.slots[0].generation, 1);
        });
    }

    #[test]
    fn wake_during_future_drop_defers_safely() {
        reset_all();
        let (fut_b, ready_b, waker_b, polls_b) = ManualFuture::new();
        let p_b = spawn_future(Box::pin(fut_b));
        assert_eq!(drain_microtasks(), 1);
        assert_eq!(polls_b.get(), 1);

        struct WakeOnDrop(Option<Waker>, Rc<Cell<Option<Result<String, String>>>>);
        impl Drop for WakeOnDrop {
            fn drop(&mut self) {
                self.1.set(Some(Ok("from-drop".to_string())));
                if let Some(w) = self.0.take() {
                    w.wake();
                }
            }
        }

        let guard = WakeOnDrop(waker_b.borrow_mut().take(), ready_b);
        let p_a = spawn_future(Box::pin(async move {
            let _keep = guard;
            Ok("a-done".to_string())
        }));

        // Run Task A's microtask only first: wake happens during Drop while POLL_DEPTH == 1.
        let first = MOCK_JS.with(|m| m.borrow_mut().microtasks.pop_front().unwrap());
        super::core::poll_scheduled(first.0 as usize, first.1);
        assert_eq!(p_a.state(), Settlement::Resolved("a-done".to_string()));
        assert_eq!(polls_b.get(), 1);
        MOCK_JS.with(|m| assert_eq!(m.borrow().microtask_calls, 1));

        assert_eq!(drain_microtasks(), 1);
        assert_eq!(polls_b.get(), 2);
        assert_eq!(p_b.state(), Settlement::Resolved("from-drop".to_string()));
    }

    #[test]
    fn slot_generation_wraps_cleanly() {
        reset_all();
        let iterations = usize::from(GEN_MASK) + 5;
        for _ in 0..iterations {
            let p = spawn_future(Box::pin(async { Ok("ok".to_string()) }));
            assert_eq!(drain_microtasks(), 1);
            assert_eq!(p.state(), Settlement::Resolved("ok".to_string()));
        }
        SLAB.with(|s| {
            let s = s.borrow();
            assert_eq!(s.slots.len(), 1);
            assert_eq!(s.slots[0].generation, 4);
        });
    }
}
