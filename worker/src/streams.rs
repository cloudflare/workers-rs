use std::{
    cell::RefCell,
    marker::PhantomData,
    pin::Pin,
    task::{Context, Poll, RawWaker, RawWakerVTable, Waker},
};

use futures_util::{Stream, TryStream};
use js_sys::{BigInt, Uint8Array};
use pin_project::pin_project;
use wasm_bindgen::{closure::Closure, prelude::wasm_bindgen, JsValue};
use web_sys::ReadableStream;
use worker_sys::FixedLengthStream as FixedLengthStreamSys;

use crate::{Error, Result};

// ---------------------------------------------------------------------------
// Fused inline_js bridge for both read (`ByteStream`) and write
// (`readable_stream_from_try_stream`) paths.
// ---------------------------------------------------------------------------

#[wasm_bindgen(inline_js = "
export function byte_stream_get_reader(stream) {
    return stream.getReader();
}
export function byte_stream_read(reader, slot, on_settle) {
    reader.read().then(
        (r) => on_settle(slot, r.done ? 2 : 1, r.done ? undefined : r.value),
        (e) => on_settle(slot, 0, e)
    );
}
export function byte_stream_cancel(reader) {
    try {
        const p = reader.cancel();
        if (p && typeof p.catch === 'function') p.catch(() => {});
    } catch (_) {}
}
export function byte_stream_release(reader) {
    try { reader.releaseLock(); } catch (_) {}
}

export function write_stream_create(id, on_pull, on_cancel) {
    return new ReadableStream({
        pull(controller) {
            return on_pull(id, controller);
        },
        cancel() {
            on_cancel(id);
        },
    });
}
export function write_stream_enqueue(controller, chunk) {
    try { controller.enqueue(chunk.slice()); } catch (_) {}
}
export function write_stream_close(controller) {
    try { controller.close(); } catch (_) {}
}
export function write_stream_error(controller, err) {
    try { controller.error(err); } catch (_) {}
}
let _deferred_resolve;
export function write_stream_new_promise() {
    return new Promise((r) => { _deferred_resolve = r; });
}
export function write_stream_take_resolve() {
    const r = _deferred_resolve;
    _deferred_resolve = undefined;
    return r;
}
export function write_stream_resolve(resolve) {
    resolve();
}
export function write_stream_queue_wake(id, on_wake) {
    queueMicrotask(() => on_wake(id));
}
")]
extern "C" {
    fn byte_stream_get_reader(stream: &ReadableStream) -> JsValue;
    fn byte_stream_read(reader: &JsValue, slot: u32, on_settle: &JsValue);
    fn byte_stream_cancel(reader: &JsValue);
    fn byte_stream_release(reader: &JsValue);

    fn write_stream_create(id: u32, on_pull: &JsValue, on_cancel: &JsValue) -> ReadableStream;
    fn write_stream_enqueue(controller: &JsValue, chunk: &[u8]);
    fn write_stream_close(controller: &JsValue);
    fn write_stream_error(controller: &JsValue, err: JsValue);
    fn write_stream_new_promise() -> JsValue;
    fn write_stream_take_resolve() -> JsValue;
    fn write_stream_resolve(resolve: &JsValue);
    fn write_stream_queue_wake(id: u32, on_wake: &JsValue);
}

// ---------------------------------------------------------------------------
// Read side: ByteStream + slab state machine
// ---------------------------------------------------------------------------

const READ_STATUS_ERR: u8 = 0;
const READ_STATUS_CHUNK: u8 = 1;
const READ_STATUS_DONE: u8 = 2;

enum ReadSlot<V> {
    Vacant,
    Pending { waker: Waker },
    Ready { status: u8, value: V },
    Abandoned,
}

struct ReadSlab<V> {
    slots: Vec<ReadSlot<V>>,
    free: Vec<usize>,
}

impl<V> ReadSlab<V> {
    const fn new() -> Self {
        Self {
            slots: Vec::new(),
            free: Vec::new(),
        }
    }

    fn alloc_pending(&mut self, waker: Waker) -> usize {
        if let Some(id) = self.free.pop() {
            self.slots[id] = ReadSlot::Pending { waker };
            id
        } else {
            let id = self.slots.len();
            self.slots.push(ReadSlot::Pending { waker });
            id
        }
    }

    fn poll_slot(&mut self, id: usize, new_waker: &Waker) -> Poll<(u8, V)> {
        let Some(slot) = self.slots.get_mut(id) else {
            return Poll::Pending;
        };
        match slot {
            ReadSlot::Pending { waker } => {
                if !waker.will_wake(new_waker) {
                    *waker = new_waker.clone();
                }
                Poll::Pending
            }
            ReadSlot::Ready { .. } => {
                let ReadSlot::Ready { status, value } = std::mem::replace(slot, ReadSlot::Vacant)
                else {
                    unreachable!()
                };
                self.free.push(id);
                Poll::Ready((status, value))
            }
            ReadSlot::Vacant | ReadSlot::Abandoned => {
                unreachable!("polled invalid read slot state")
            }
        }
    }

    /// Settle an in-flight read slot. Returns `(waker_to_wake, discarded_value)` so both
    /// waking and dropping happen outside the slab borrow.
    fn settle(&mut self, id: usize, status: u8, value: V) -> (Option<Waker>, Option<V>) {
        let Some(slot) = self.slots.get_mut(id) else {
            return (None, Some(value));
        };
        match slot {
            ReadSlot::Pending { .. } => {
                let ReadSlot::Pending { waker } =
                    std::mem::replace(slot, ReadSlot::Ready { status, value })
                else {
                    unreachable!()
                };
                (Some(waker), None)
            }
            ReadSlot::Abandoned => {
                *slot = ReadSlot::Vacant;
                self.free.push(id);
                (None, Some(value))
            }
            ReadSlot::Vacant | ReadSlot::Ready { .. } => (None, Some(value)),
        }
    }

    /// Abandon an in-flight or ready read slot when its `ByteStream` is dropped.
    /// Returns any unread value so it can be dropped outside the slab borrow.
    fn abandon(&mut self, id: usize) -> Option<V> {
        let slot = self.slots.get_mut(id)?;
        match slot {
            ReadSlot::Pending { .. } => {
                *slot = ReadSlot::Abandoned;
                None
            }
            ReadSlot::Ready { .. } => {
                let ReadSlot::Ready { value, .. } = std::mem::replace(slot, ReadSlot::Vacant)
                else {
                    unreachable!()
                };
                self.free.push(id);
                Some(value)
            }
            ReadSlot::Vacant | ReadSlot::Abandoned => None,
        }
    }
}

trait ReadHost {
    type Reader;
    type Value;

    fn with_slab<R>(f: impl FnOnce(&mut ReadSlab<Self::Value>) -> R) -> R;
    fn start_read(reader: &Self::Reader, slot: usize);
    fn cancel(reader: &Self::Reader);
    fn release(reader: &Self::Reader);
    fn into_chunk(value: Self::Value) -> Vec<u8>;
    fn into_error(value: Self::Value) -> Error;
}

struct ReadStreamInner<H: ReadHost> {
    reader: Option<H::Reader>,
    slot: Option<usize>,
    finished: bool,
}

impl<H: ReadHost> core::fmt::Debug for ReadStreamInner<H>
where
    H::Reader: core::fmt::Debug,
{
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("ByteStream")
            .field("reader", &self.reader)
            .field("slot", &self.slot)
            .field("finished", &self.finished)
            .finish()
    }
}

impl<H: ReadHost> ReadStreamInner<H> {
    fn new(reader: H::Reader) -> Self {
        Self {
            reader: Some(reader),
            slot: None,
            finished: false,
        }
    }

    fn poll_next(&mut self, cx: &mut Context<'_>) -> Poll<Option<Result<Vec<u8>>>> {
        if self.finished {
            return Poll::Ready(None);
        }

        if let Some(id) = self.slot {
            let settled = H::with_slab(|slab| slab.poll_slot(id, cx.waker()));
            let (status, value) = match settled {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(pair) => pair,
            };
            self.slot = None;

            return match status {
                READ_STATUS_CHUNK => Poll::Ready(Some(Ok(H::into_chunk(value)))),
                READ_STATUS_DONE => {
                    self.finished = true;
                    if let Some(reader) = self.reader.take() {
                        H::release(&reader);
                    }
                    Poll::Ready(None)
                }
                READ_STATUS_ERR => {
                    self.finished = true;
                    if let Some(reader) = self.reader.take() {
                        H::release(&reader);
                    }
                    let err = H::into_error(value);
                    if err.to_string() == "Error: aborted" {
                        Poll::Ready(None)
                    } else {
                        Poll::Ready(Some(Err(err)))
                    }
                }
                _ => {
                    self.finished = true;
                    if let Some(reader) = self.reader.take() {
                        H::release(&reader);
                    }
                    Poll::Ready(None)
                }
            };
        }

        let Some(reader) = self.reader.as_ref() else {
            self.finished = true;
            return Poll::Ready(None);
        };

        let id = H::with_slab(|slab| slab.alloc_pending(cx.waker().clone()));
        self.slot = Some(id);
        H::start_read(reader, id);
        Poll::Pending
    }
}

impl<H: ReadHost> Drop for ReadStreamInner<H> {
    fn drop(&mut self) {
        if let Some(id) = self.slot.take() {
            let discarded = H::with_slab(|slab| slab.abandon(id));
            drop(discarded);
        }
        if let Some(reader) = self.reader.take() {
            if self.finished {
                H::release(&reader);
            } else {
                H::cancel(&reader);
            }
        }
    }
}

fn read_on_settle<H: ReadHost>(slot: usize, status: u8, value: H::Value) {
    let (waker, discarded) = H::with_slab(|slab| slab.settle(slot, status, value));
    drop(discarded);
    if let Some(waker) = waker {
        waker.wake();
    }
}

struct JsReadHost;

thread_local! {
    static READ_SLAB: RefCell<ReadSlab<JsValue>> = const { RefCell::new(ReadSlab::new()) };
    static READ_ON_SETTLE: Closure<dyn Fn(u32, u8, JsValue)> = Closure::new(on_js_read_settle);
}

fn on_js_read_settle(slot: u32, status: u8, value: JsValue) {
    read_on_settle::<JsReadHost>(slot as usize, status, value);
}

impl ReadHost for JsReadHost {
    type Reader = JsValue;
    type Value = JsValue;

    fn with_slab<R>(f: impl FnOnce(&mut ReadSlab<JsValue>) -> R) -> R {
        READ_SLAB.with(|slab| f(&mut slab.borrow_mut()))
    }

    fn start_read(reader: &JsValue, slot: usize) {
        READ_ON_SETTLE.with(|cb| {
            byte_stream_read(reader, slot as u32, cb.as_ref());
        });
    }

    fn cancel(reader: &JsValue) {
        byte_stream_cancel(reader);
    }

    fn release(reader: &JsValue) {
        byte_stream_release(reader);
    }

    fn into_chunk(value: JsValue) -> Vec<u8> {
        Uint8Array::from(value).to_vec()
    }

    fn into_error(value: JsValue) -> Error {
        Error::from(value)
    }
}

pub struct ByteStream {
    inner: ReadStreamInner<JsReadHost>,
}

impl core::fmt::Debug for ByteStream {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        core::fmt::Debug::fmt(&self.inner, f)
    }
}

impl From<ReadableStream> for ByteStream {
    fn from(stream: ReadableStream) -> Self {
        let reader = byte_stream_get_reader(&stream);
        Self {
            inner: ReadStreamInner::new(reader),
        }
    }
}

impl Stream for ByteStream {
    type Item = Result<Vec<u8>>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.get_mut().inner.poll_next(cx)
    }
}

// ---------------------------------------------------------------------------
// Write side: readable_stream_from_try_stream + slab state machine
// ---------------------------------------------------------------------------

const MAX_SYNC_REPOLLS: usize = 8;

type BoxedWriteStream<E> = Pin<Box<dyn Stream<Item = std::result::Result<Vec<u8>, E>> + 'static>>;

#[pin_project]
struct TryStreamAdapter<S, E> {
    #[pin]
    inner: S,
    _err: PhantomData<fn() -> E>,
}

impl<S, E> Stream for TryStreamAdapter<S, E>
where
    S: TryStream,
    S::Ok: Into<Vec<u8>>,
    S::Error: Into<E>,
{
    type Item = std::result::Result<Vec<u8>, E>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.project()
            .inner
            .try_poll_next(cx)
            .map(|opt| opt.map(|res| res.map(Into::into).map_err(Into::into)))
    }
}

enum WriteSlot<C, R, E> {
    Vacant,
    Idle {
        stream: BoxedWriteStream<E>,
    },
    Waiting {
        stream: BoxedWriteStream<E>,
        controller: C,
        resolve: R,
        wake_scheduled: bool,
    },
    Polling {
        woken: bool,
    },
    Cancelled,
}

enum PendingPoll {
    Cancelled,
    Repoll,
    Defer,
}

enum StoreWaiting<C, R, E> {
    Stored {
        need_schedule: bool,
    },
    Cancelled {
        stream: BoxedWriteStream<E>,
        controller: C,
        resolve: R,
    },
}

struct WriteSlab<C, R, E> {
    slots: Vec<WriteSlot<C, R, E>>,
    free: Vec<usize>,
}

impl<C, R, E> WriteSlab<C, R, E> {
    const fn new() -> Self {
        Self {
            slots: Vec::new(),
            free: Vec::new(),
        }
    }

    fn insert(&mut self, stream: BoxedWriteStream<E>) -> usize {
        if let Some(id) = self.free.pop() {
            self.slots[id] = WriteSlot::Idle { stream };
            id
        } else {
            let id = self.slots.len();
            self.slots.push(WriteSlot::Idle { stream });
            id
        }
    }

    fn take_for_pull(&mut self, id: usize) -> Option<BoxedWriteStream<E>> {
        let slot = self.slots.get_mut(id)?;
        match slot {
            WriteSlot::Idle { .. } => {
                let WriteSlot::Idle { stream } =
                    std::mem::replace(slot, WriteSlot::Polling { woken: false })
                else {
                    unreachable!()
                };
                Some(stream)
            }
            WriteSlot::Vacant
            | WriteSlot::Waiting { .. }
            | WriteSlot::Polling { .. }
            | WriteSlot::Cancelled => None,
        }
    }

    /// Record a `Waker::wake` notification for `id`.
    /// Returns `true` when the caller should schedule an asynchronous `on_wake`
    /// microtask (deduplicated per waiting cycle). Never polls synchronously so
    /// futures that mutate state right after calling `waker.wake_by_ref()`
    /// (such as `Delay`) always observe the updated state when polled.
    fn mark_wake(&mut self, id: usize) -> bool {
        match self.slots.get_mut(id) {
            Some(WriteSlot::Waiting { wake_scheduled, .. }) => {
                if *wake_scheduled {
                    false
                } else {
                    *wake_scheduled = true;
                    true
                }
            }
            Some(WriteSlot::Polling { woken }) => {
                *woken = true;
                false
            }
            _ => false,
        }
    }

    fn take_for_wake(&mut self, id: usize) -> Option<(BoxedWriteStream<E>, C, R)> {
        let slot = self.slots.get_mut(id)?;
        match slot {
            WriteSlot::Waiting { .. } => {
                let WriteSlot::Waiting {
                    stream,
                    controller,
                    resolve,
                    ..
                } = std::mem::replace(slot, WriteSlot::Polling { woken: false })
                else {
                    unreachable!()
                };
                Some((stream, controller, resolve))
            }
            WriteSlot::Polling { woken } => {
                *woken = true;
                None
            }
            WriteSlot::Vacant | WriteSlot::Idle { .. } | WriteSlot::Cancelled => None,
        }
    }

    /// Return the stream to `Idle` after a chunk was yielded, or return `Some(stream)`
    /// if the stream was cancelled while `poll_next` was running (so the caller drops it
    /// outside the slab borrow and skips `enqueue`).
    fn finish_poll_keep(
        &mut self,
        id: usize,
        stream: BoxedWriteStream<E>,
    ) -> Option<BoxedWriteStream<E>> {
        match self.slots.get_mut(id) {
            Some(slot @ WriteSlot::Polling { .. }) => {
                *slot = WriteSlot::Idle { stream };
                None
            }
            Some(slot @ WriteSlot::Cancelled) => {
                *slot = WriteSlot::Vacant;
                self.free.push(id);
                Some(stream)
            }
            _ => Some(stream),
        }
    }

    /// Free the slot after EOF or error. Returns `true` if the stream was already cancelled.
    fn finish_poll_drop(&mut self, id: usize) -> bool {
        match self.slots.get_mut(id) {
            Some(slot @ WriteSlot::Polling { .. }) => {
                *slot = WriteSlot::Vacant;
                self.free.push(id);
                false
            }
            Some(slot @ WriteSlot::Cancelled) => {
                *slot = WriteSlot::Vacant;
                self.free.push(id);
                true
            }
            _ => true,
        }
    }

    fn check_pending_poll(&mut self, id: usize, can_repoll: bool) -> PendingPoll {
        match self.slots.get_mut(id) {
            Some(WriteSlot::Polling { woken }) => {
                if *woken && can_repoll {
                    *woken = false;
                    PendingPoll::Repoll
                } else {
                    PendingPoll::Defer
                }
            }
            Some(slot @ WriteSlot::Cancelled) => {
                *slot = WriteSlot::Vacant;
                self.free.push(id);
                PendingPoll::Cancelled
            }
            _ => PendingPoll::Cancelled,
        }
    }

    fn store_waiting(
        &mut self,
        id: usize,
        stream: BoxedWriteStream<E>,
        controller: C,
        resolve: R,
    ) -> StoreWaiting<C, R, E> {
        match self.slots.get_mut(id) {
            Some(slot @ WriteSlot::Polling { .. }) => {
                let WriteSlot::Polling { woken } = std::mem::replace(
                    slot,
                    WriteSlot::Waiting {
                        stream,
                        controller,
                        resolve,
                        wake_scheduled: false,
                    },
                ) else {
                    unreachable!()
                };
                if woken {
                    if let WriteSlot::Waiting { wake_scheduled, .. } = slot {
                        *wake_scheduled = true;
                    }
                }
                StoreWaiting::Stored {
                    need_schedule: woken,
                }
            }
            Some(slot @ WriteSlot::Cancelled) => {
                *slot = WriteSlot::Vacant;
                self.free.push(id);
                StoreWaiting::Cancelled {
                    stream,
                    controller,
                    resolve,
                }
            }
            _ => StoreWaiting::Cancelled {
                stream,
                controller,
                resolve,
            },
        }
    }

    #[allow(clippy::type_complexity)]
    fn cancel(&mut self, id: usize) -> Option<(BoxedWriteStream<E>, Option<C>, Option<R>)> {
        let slot = self.slots.get_mut(id)?;
        match slot {
            WriteSlot::Idle { .. } => {
                let WriteSlot::Idle { stream } = std::mem::replace(slot, WriteSlot::Vacant) else {
                    unreachable!()
                };
                self.free.push(id);
                Some((stream, None, None))
            }
            WriteSlot::Waiting { .. } => {
                let WriteSlot::Waiting {
                    stream,
                    controller,
                    resolve,
                    ..
                } = std::mem::replace(slot, WriteSlot::Vacant)
                else {
                    unreachable!()
                };
                self.free.push(id);
                Some((stream, Some(controller), Some(resolve)))
            }
            WriteSlot::Polling { .. } => {
                *slot = WriteSlot::Cancelled;
                None
            }
            WriteSlot::Vacant | WriteSlot::Cancelled => None,
        }
    }
}

trait WriteHost {
    type Controller;
    type Promise;
    type Resolve;
    type Error;

    fn with_slab<T>(
        f: impl FnOnce(&mut WriteSlab<Self::Controller, Self::Resolve, Self::Error>) -> T,
    ) -> T;
    fn enqueue(controller: &Self::Controller, chunk: &[u8]);
    fn close(controller: &Self::Controller);
    fn error(controller: &Self::Controller, err: Self::Error);
    fn new_deferred() -> (Self::Promise, Self::Resolve);
    fn resolve(resolve: Self::Resolve);
    fn make_waker(id: usize) -> Waker;
    fn schedule_wake(id: usize);
}

fn drive_write_poll<H: WriteHost>(
    id: usize,
    mut stream: BoxedWriteStream<H::Error>,
    controller: H::Controller,
    resolve: Option<H::Resolve>,
) -> Option<H::Promise> {
    let waker = H::make_waker(id);
    let mut cx = Context::from_waker(&waker);
    let mut repolls = 0;

    loop {
        match stream.as_mut().poll_next(&mut cx) {
            Poll::Ready(Some(Ok(chunk))) => {
                let cancelled = H::with_slab(|slab| slab.finish_poll_keep(id, stream));
                if let Some(stream) = cancelled {
                    drop(stream);
                } else {
                    H::enqueue(&controller, &chunk);
                }
                if let Some(resolve) = resolve {
                    H::resolve(resolve);
                }
                return None;
            }
            Poll::Ready(None) => {
                let cancelled = H::with_slab(|slab| slab.finish_poll_drop(id));
                drop(stream);
                if !cancelled {
                    H::close(&controller);
                }
                if let Some(resolve) = resolve {
                    H::resolve(resolve);
                }
                return None;
            }
            Poll::Ready(Some(Err(err))) => {
                let cancelled = H::with_slab(|slab| slab.finish_poll_drop(id));
                drop(stream);
                if !cancelled {
                    H::error(&controller, err);
                }
                if let Some(resolve) = resolve {
                    H::resolve(resolve);
                }
                return None;
            }
            Poll::Pending => {
                match H::with_slab(|slab| slab.check_pending_poll(id, repolls < MAX_SYNC_REPOLLS)) {
                    PendingPoll::Cancelled => {
                        drop(stream);
                        if let Some(resolve) = resolve {
                            H::resolve(resolve);
                        }
                        return None;
                    }
                    PendingPoll::Repoll => {
                        repolls += 1;
                        continue;
                    }
                    PendingPoll::Defer => {
                        let (promise, resolve) = match resolve {
                            Some(resolve) => (None, resolve),
                            None => {
                                let (promise, resolve) = H::new_deferred();
                                (Some(promise), resolve)
                            }
                        };
                        let outcome = H::with_slab(|slab| {
                            slab.store_waiting(id, stream, controller, resolve)
                        });
                        match outcome {
                            StoreWaiting::Stored { need_schedule } => {
                                if need_schedule {
                                    H::schedule_wake(id);
                                }
                            }
                            StoreWaiting::Cancelled {
                                stream,
                                controller,
                                resolve,
                            } => {
                                drop(stream);
                                drop(controller);
                                H::resolve(resolve);
                            }
                        }
                        return promise;
                    }
                }
            }
        }
    }
}

fn write_on_pull<H: WriteHost>(id: usize, controller: H::Controller) -> Option<H::Promise> {
    let stream = H::with_slab(|slab| slab.take_for_pull(id))?;
    drive_write_poll::<H>(id, stream, controller, None)
}

fn write_request_wake<H: WriteHost>(id: usize) {
    if H::with_slab(|slab| slab.mark_wake(id)) {
        H::schedule_wake(id);
    }
}

fn write_on_wake<H: WriteHost>(id: usize) {
    let Some((stream, controller, resolve)) = H::with_slab(|slab| slab.take_for_wake(id)) else {
        return;
    };
    let _ = drive_write_poll::<H>(id, stream, controller, Some(resolve));
}

fn write_on_cancel<H: WriteHost>(id: usize) {
    let cancelled = H::with_slab(|slab| slab.cancel(id));
    if let Some((stream, controller, resolve)) = cancelled {
        drop(stream);
        drop(controller);
        if let Some(resolve) = resolve {
            H::resolve(resolve);
        }
    }
}

struct JsWriteHost;

thread_local! {
    static WRITE_SLAB: RefCell<WriteSlab<JsValue, JsValue, JsValue>> =
        const { RefCell::new(WriteSlab::new()) };
    static WRITE_ON_PULL: Closure<dyn Fn(u32, JsValue) -> JsValue> =
        Closure::new(on_js_write_pull);
    static WRITE_ON_CANCEL: Closure<dyn Fn(u32)> =
        Closure::new(on_js_write_cancel);
    static WRITE_ON_WAKE: Closure<dyn Fn(u32)> =
        Closure::new(on_js_write_wake);
}

fn on_js_write_pull(id: u32, controller: JsValue) -> JsValue {
    write_on_pull::<JsWriteHost>(id as usize, controller).unwrap_or(JsValue::UNDEFINED)
}

fn on_js_write_cancel(id: u32) {
    write_on_cancel::<JsWriteHost>(id as usize);
}

fn on_js_write_wake(id: u32) {
    write_on_wake::<JsWriteHost>(id as usize);
}

const JS_WRITE_WAKER_VTABLE: RawWakerVTable = RawWakerVTable::new(
    js_write_waker_clone,
    js_write_waker_wake,
    js_write_waker_wake_by_ref,
    js_write_waker_drop,
);

unsafe fn js_write_waker_clone(data: *const ()) -> RawWaker {
    RawWaker::new(data, &JS_WRITE_WAKER_VTABLE)
}

unsafe fn js_write_waker_wake(data: *const ()) {
    write_request_wake::<JsWriteHost>(data as usize);
}

unsafe fn js_write_waker_wake_by_ref(data: *const ()) {
    write_request_wake::<JsWriteHost>(data as usize);
}

unsafe fn js_write_waker_drop(_data: *const ()) {}

impl WriteHost for JsWriteHost {
    type Controller = JsValue;
    type Promise = JsValue;
    type Resolve = JsValue;
    type Error = JsValue;

    fn with_slab<T>(f: impl FnOnce(&mut WriteSlab<JsValue, JsValue, JsValue>) -> T) -> T {
        WRITE_SLAB.with(|slab| f(&mut slab.borrow_mut()))
    }

    fn enqueue(controller: &JsValue, chunk: &[u8]) {
        write_stream_enqueue(controller, chunk);
    }

    fn close(controller: &JsValue) {
        write_stream_close(controller);
    }

    fn error(controller: &JsValue, err: JsValue) {
        write_stream_error(controller, err);
    }

    fn new_deferred() -> (JsValue, JsValue) {
        let promise = write_stream_new_promise();
        let resolve = write_stream_take_resolve();
        (promise, resolve)
    }

    fn resolve(resolve: JsValue) {
        write_stream_resolve(&resolve);
    }

    fn make_waker(id: usize) -> Waker {
        let raw = RawWaker::new(id as *const (), &JS_WRITE_WAKER_VTABLE);
        // SAFETY: `JS_WRITE_WAKER_VTABLE` encodes the slot index as an integer in the data
        // pointer, never dereferences it, and has no allocation to free on drop.
        unsafe { Waker::from_raw(raw) }
    }

    fn schedule_wake(id: usize) {
        WRITE_ON_WAKE.with(|cb| {
            write_stream_queue_wake(id as u32, cb.as_ref());
        });
    }
}

pub(crate) fn readable_stream_from_try_stream<S>(stream: S) -> ReadableStream
where
    S: TryStream + 'static,
    S::Ok: Into<Vec<u8>>,
    S::Error: Into<JsValue>,
{
    let boxed: BoxedWriteStream<JsValue> = Box::pin(TryStreamAdapter {
        inner: stream,
        _err: PhantomData,
    });
    let id = JsWriteHost::with_slab(|slab| slab.insert(boxed));
    WRITE_ON_PULL.with(|on_pull| {
        WRITE_ON_CANCEL
            .with(|on_cancel| write_stream_create(id as u32, on_pull.as_ref(), on_cancel.as_ref()))
    })
}

// ---------------------------------------------------------------------------
// FixedLengthStream
// ---------------------------------------------------------------------------

#[pin_project]
pub struct FixedLengthStream {
    length: u64,
    #[pin]
    bytes_read: u64,
    #[pin]
    inner: Pin<Box<dyn Stream<Item = Result<Vec<u8>>> + 'static>>,
}

impl core::fmt::Debug for FixedLengthStream {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("FixedLengthStream")
            .field("length", &self.length)
            .field("bytes_read", &self.bytes_read)
            .finish()
    }
}

impl FixedLengthStream {
    pub fn wrap(stream: impl Stream<Item = Result<Vec<u8>>> + 'static, length: u64) -> Self {
        Self {
            length,
            bytes_read: 0,
            inner: Box::pin(stream),
        }
    }
}

impl Stream for FixedLengthStream {
    type Item = Result<Vec<u8>>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let mut this = self.project();
        let item = if let Some(res) = futures_util::ready!(this.inner.poll_next(cx)) {
            let chunk = match res {
                Ok(chunk) => chunk,
                Err(err) => return Poll::Ready(Some(Err(err))),
            };

            *this.bytes_read += chunk.len() as u64;

            if *this.bytes_read > *this.length {
                let err = Error::from(format!(
                    "fixed length stream had different length than expected (expected {}, got {})",
                    *this.length, *this.bytes_read,
                ));
                Some(Err(err))
            } else {
                Some(Ok(chunk))
            }
        } else if *this.bytes_read != *this.length {
            let err = Error::from(format!(
                "fixed length stream had different length than expected (expected {}, got {})",
                *this.length, *this.bytes_read,
            ));
            Some(Err(err))
        } else {
            None
        };

        Poll::Ready(item)
    }
}

impl From<FixedLengthStream> for FixedLengthStreamSys {
    fn from(stream: FixedLengthStream) -> Self {
        let raw = if stream.length < u32::MAX as u64 {
            FixedLengthStreamSys::new(stream.length as u32).unwrap()
        } else {
            FixedLengthStreamSys::new_big_int(BigInt::from(stream.length)).unwrap()
        };

        let js_stream = readable_stream_from_try_stream(stream);
        let _ = js_stream.pipe_to(&raw.writable());

        raw
    }
}

// ---------------------------------------------------------------------------
// Unit tests for read & write slab state machines (host-runnable)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        cell::Cell,
        collections::VecDeque,
        rc::Rc,
        sync::{
            atomic::{AtomicUsize, Ordering},
            Arc,
        },
        task::{Wake, Waker},
    };

    struct CountWaker(AtomicUsize);

    impl CountWaker {
        fn new() -> (Arc<Self>, Waker) {
            let counter = Arc::new(Self(AtomicUsize::new(0)));
            let waker = Waker::from(counter.clone());
            (counter, waker)
        }

        fn count(&self) -> usize {
            self.0.load(Ordering::SeqCst)
        }
    }

    impl Wake for CountWaker {
        fn wake(self: Arc<Self>) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }

        fn wake_by_ref(self: &Arc<Self>) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    // ---- Read side mock host ----

    #[derive(Debug, Clone)]
    enum MockReadValue {
        Chunk(Vec<u8>),
        Done,
        Err(String),
    }

    #[derive(Debug, Default)]
    struct MockReaderState {
        reads_started: Vec<usize>,
        cancelled: usize,
        released: usize,
    }

    #[derive(Debug, Clone)]
    struct MockReader(Rc<RefCell<MockReaderState>>);

    impl MockReader {
        fn new() -> Self {
            Self(Rc::new(RefCell::new(MockReaderState::default())))
        }
    }

    struct MockReadHost;

    thread_local! {
        static TEST_READ_SLAB: RefCell<ReadSlab<MockReadValue>> =
            const { RefCell::new(ReadSlab::new()) };
    }

    fn reset_test_read_slab() {
        TEST_READ_SLAB.with(|s| *s.borrow_mut() = ReadSlab::new());
    }

    fn active_read_slots() -> usize {
        TEST_READ_SLAB.with(|s| {
            s.borrow()
                .slots
                .iter()
                .filter(|slot| !matches!(slot, ReadSlot::Vacant))
                .count()
        })
    }

    impl ReadHost for MockReadHost {
        type Reader = MockReader;
        type Value = MockReadValue;

        fn with_slab<R>(f: impl FnOnce(&mut ReadSlab<MockReadValue>) -> R) -> R {
            TEST_READ_SLAB.with(|s| f(&mut s.borrow_mut()))
        }

        fn start_read(reader: &MockReader, slot: usize) {
            reader.0.borrow_mut().reads_started.push(slot);
        }

        fn cancel(reader: &MockReader) {
            reader.0.borrow_mut().cancelled += 1;
        }

        fn release(reader: &MockReader) {
            reader.0.borrow_mut().released += 1;
        }

        fn into_chunk(value: MockReadValue) -> Vec<u8> {
            match value {
                MockReadValue::Chunk(b) => b,
                other => panic!("expected chunk, got {other:?}"),
            }
        }

        fn into_error(value: MockReadValue) -> Error {
            match value {
                MockReadValue::Err(msg) => Error::JsError(msg),
                other => panic!("expected error, got {other:?}"),
            }
        }
    }

    #[test]
    fn read_chunk_then_done() {
        reset_test_read_slab();
        let reader = MockReader::new();
        let mut stream = ReadStreamInner::<MockReadHost>::new(reader.clone());
        let (waker_hits, waker) = CountWaker::new();
        let mut cx = Context::from_waker(&waker);

        // First poll starts read 0.
        assert!(stream.poll_next(&mut cx).is_pending());
        assert_eq!(reader.0.borrow().reads_started, vec![0]);

        // Settle with first chunk.
        read_on_settle::<MockReadHost>(0, READ_STATUS_CHUNK, MockReadValue::Chunk(b"hello".into()));
        assert_eq!(waker_hits.count(), 1);
        match stream.poll_next(&mut cx) {
            Poll::Ready(Some(Ok(bytes))) => assert_eq!(bytes, b"hello"),
            other => panic!("unexpected poll result: {other:?}"),
        }
        assert_eq!(active_read_slots(), 0);

        // Second poll reuses slot 0 for next chunk.
        assert!(stream.poll_next(&mut cx).is_pending());
        assert_eq!(reader.0.borrow().reads_started, vec![0, 0]);
        read_on_settle::<MockReadHost>(
            0,
            READ_STATUS_CHUNK,
            MockReadValue::Chunk(b" world".into()),
        );
        assert_eq!(waker_hits.count(), 2);
        match stream.poll_next(&mut cx) {
            Poll::Ready(Some(Ok(bytes))) => assert_eq!(bytes, b" world"),
            other => panic!("unexpected poll result: {other:?}"),
        }

        // Third poll settles with done.
        assert!(stream.poll_next(&mut cx).is_pending());
        read_on_settle::<MockReadHost>(0, READ_STATUS_DONE, MockReadValue::Done);
        assert!(matches!(stream.poll_next(&mut cx), Poll::Ready(None)));
        assert_eq!(reader.0.borrow().released, 1);
        assert_eq!(reader.0.borrow().cancelled, 0);
        assert_eq!(active_read_slots(), 0);

        // Subsequent poll stays finished without starting another read.
        let reads_before = reader.0.borrow().reads_started.len();
        assert!(matches!(stream.poll_next(&mut cx), Poll::Ready(None)));
        assert_eq!(reader.0.borrow().reads_started.len(), reads_before);

        drop(stream);
        assert_eq!(reader.0.borrow().released, 1);
        assert_eq!(reader.0.borrow().cancelled, 0);
    }

    #[test]
    fn read_error_marks_finished_and_releases() {
        reset_test_read_slab();
        let reader = MockReader::new();
        let mut stream = ReadStreamInner::<MockReadHost>::new(reader.clone());
        let (_hits, waker) = CountWaker::new();
        let mut cx = Context::from_waker(&waker);

        assert!(stream.poll_next(&mut cx).is_pending());
        read_on_settle::<MockReadHost>(0, READ_STATUS_ERR, MockReadValue::Err("boom".into()));

        match stream.poll_next(&mut cx) {
            Poll::Ready(Some(Err(err))) => assert!(err.to_string().contains("boom")),
            other => panic!("expected error, got {other:?}"),
        }
        assert_eq!(reader.0.borrow().released, 1);
        assert_eq!(reader.0.borrow().cancelled, 0);
        assert_eq!(active_read_slots(), 0);

        // Subsequent poll returns None without starting a new read.
        assert!(matches!(stream.poll_next(&mut cx), Poll::Ready(None)));
        assert_eq!(reader.0.borrow().reads_started.len(), 1);
    }

    #[test]
    fn read_abort_error_yields_none() {
        reset_test_read_slab();
        let reader = MockReader::new();
        let mut stream = ReadStreamInner::<MockReadHost>::new(reader.clone());
        let (_hits, waker) = CountWaker::new();
        let mut cx = Context::from_waker(&waker);

        assert!(stream.poll_next(&mut cx).is_pending());
        read_on_settle::<MockReadHost>(
            0,
            READ_STATUS_ERR,
            MockReadValue::Err("Error: aborted".into()),
        );

        assert!(matches!(stream.poll_next(&mut cx), Poll::Ready(None)));
        assert_eq!(reader.0.borrow().released, 1);
        assert_eq!(reader.0.borrow().cancelled, 0);
        assert_eq!(active_read_slots(), 0);
    }

    #[test]
    fn read_drop_while_pending_abandons_and_cancels() {
        reset_test_read_slab();
        let reader1 = MockReader::new();
        let mut stream1 = ReadStreamInner::<MockReadHost>::new(reader1.clone());
        let (hits1, waker1) = CountWaker::new();
        let mut cx1 = Context::from_waker(&waker1);

        assert!(stream1.poll_next(&mut cx1).is_pending());
        assert_eq!(reader1.0.borrow().reads_started, vec![0]);

        // Drop stream1 while read 0 is still in flight.
        drop(stream1);
        assert_eq!(reader1.0.borrow().cancelled, 1);
        assert_eq!(reader1.0.borrow().released, 0);
        // Slot 0 stays reserved as Abandoned until the late callback fires.
        assert_eq!(active_read_slots(), 1);

        // A new stream must NOT reuse slot 0 while it is Abandoned.
        let reader2 = MockReader::new();
        let mut stream2 = ReadStreamInner::<MockReadHost>::new(reader2.clone());
        let (hits2, waker2) = CountWaker::new();
        let mut cx2 = Context::from_waker(&waker2);
        assert!(stream2.poll_next(&mut cx2).is_pending());
        assert_eq!(reader2.0.borrow().reads_started, vec![1]);

        // Late settle for abandoned slot 0 frees it without waking anyone.
        read_on_settle::<MockReadHost>(0, READ_STATUS_DONE, MockReadValue::Done);
        assert_eq!(hits1.count(), 0);
        assert_eq!(hits2.count(), 0);
        assert_eq!(active_read_slots(), 1);

        // Stream 2 settles normally and frees slot 1.
        read_on_settle::<MockReadHost>(1, READ_STATUS_CHUNK, MockReadValue::Chunk(b"ok".into()));
        assert_eq!(hits2.count(), 1);
        match stream2.poll_next(&mut cx2) {
            Poll::Ready(Some(Ok(bytes))) => assert_eq!(bytes, b"ok"),
            other => panic!("unexpected poll result: {other:?}"),
        }
        assert_eq!(active_read_slots(), 0);

        // Dropping stream2 between chunks cancels reader2.
        drop(stream2);
        assert_eq!(reader2.0.borrow().cancelled, 1);
    }

    #[test]
    fn read_drop_before_poll_cancels_reader() {
        reset_test_read_slab();
        let reader = MockReader::new();
        let stream = ReadStreamInner::<MockReadHost>::new(reader.clone());
        drop(stream);
        assert_eq!(reader.0.borrow().cancelled, 1);
        assert_eq!(reader.0.borrow().released, 0);
        assert_eq!(active_read_slots(), 0);
    }

    #[test]
    fn read_drop_while_ready_frees_immediately_and_cancels() {
        reset_test_read_slab();
        let reader = MockReader::new();
        let mut stream = ReadStreamInner::<MockReadHost>::new(reader.clone());
        let (_hits, waker) = CountWaker::new();
        let mut cx = Context::from_waker(&waker);

        assert!(stream.poll_next(&mut cx).is_pending());
        read_on_settle::<MockReadHost>(
            0,
            READ_STATUS_CHUNK,
            MockReadValue::Chunk(b"unused".into()),
        );
        assert_eq!(active_read_slots(), 1);

        drop(stream);
        assert_eq!(active_read_slots(), 0);
        assert_eq!(reader.0.borrow().cancelled, 1);
    }

    #[test]
    fn read_waker_updated_and_reentrant_settle_safe() {
        reset_test_read_slab();
        let reader = MockReader::new();
        let stream = Rc::new(RefCell::new(ReadStreamInner::<MockReadHost>::new(
            reader.clone(),
        )));

        let (hits1, waker1) = CountWaker::new();
        let mut cx1 = Context::from_waker(&waker1);
        assert!(stream.borrow_mut().poll_next(&mut cx1).is_pending());

        // Re-poll with a second waker while still pending; must not start a second read.
        let (hits2, waker2) = CountWaker::new();
        let mut cx2 = Context::from_waker(&waker2);
        assert!(stream.borrow_mut().poll_next(&mut cx2).is_pending());
        assert_eq!(reader.0.borrow().reads_started.len(), 1);

        read_on_settle::<MockReadHost>(0, READ_STATUS_CHUNK, MockReadValue::Chunk(b"hi".into()));
        assert_eq!(hits1.count(), 0);
        assert_eq!(hits2.count(), 1);

        // Drain the ready chunk so we can test re-entrant poll inside waker.wake().
        assert!(matches!(
            stream.borrow_mut().poll_next(&mut cx2),
            Poll::Ready(Some(Ok(_)))
        ));

        // Now use a waker that re-entrantly polls the stream inside `on_settle`.
        let received = Rc::new(RefCell::new(None));
        struct ReentrantWaker {
            stream: Rc<RefCell<ReadStreamInner<MockReadHost>>>,
            received: Rc<RefCell<Option<Vec<u8>>>>,
        }
        // SAFETY: only used on a single test thread.
        unsafe impl Send for ReentrantWaker {}
        unsafe impl Sync for ReentrantWaker {}
        impl Wake for ReentrantWaker {
            fn wake(self: Arc<Self>) {
                let waker = Waker::from(self.clone());
                let mut cx = Context::from_waker(&waker);
                if let Poll::Ready(Some(Ok(bytes))) = self.stream.borrow_mut().poll_next(&mut cx) {
                    *self.received.borrow_mut() = Some(bytes);
                }
            }
        }

        let rw = Arc::new(ReentrantWaker {
            stream: stream.clone(),
            received: received.clone(),
        });
        let waker = Waker::from(rw);
        let mut cx = Context::from_waker(&waker);
        assert!(stream.borrow_mut().poll_next(&mut cx).is_pending());

        // Must NOT panic with RefCell BorrowMutError when waker re-polls synchronously.
        read_on_settle::<MockReadHost>(
            0,
            READ_STATUS_CHUNK,
            MockReadValue::Chunk(b"reentrant".into()),
        );
        assert_eq!(received.borrow().as_deref(), Some(b"reentrant".as_slice()));
    }

    // ---- Write side mock host ----

    #[derive(Debug, Default)]
    struct MockControllerState {
        chunks: Vec<Vec<u8>>,
        closed: bool,
        errors: Vec<String>,
    }

    #[derive(Debug, Clone)]
    struct MockController(Rc<RefCell<MockControllerState>>);

    impl MockController {
        fn new() -> Self {
            Self(Rc::new(RefCell::new(MockControllerState::default())))
        }
    }

    #[derive(Debug, Clone)]
    struct MockPromise(Rc<Cell<bool>>);

    impl MockPromise {
        fn is_resolved(&self) -> bool {
            self.0.get()
        }
    }

    struct MockResolve(Rc<Cell<bool>>);

    struct MockWriteHost;

    thread_local! {
        static TEST_WRITE_SLAB: RefCell<WriteSlab<MockController, MockResolve, String>> =
            const { RefCell::new(WriteSlab::new()) };
        static TEST_DEFERRED_COUNT: Cell<usize> = const { Cell::new(0) };
        static TEST_SCHEDULED_WAKES: RefCell<VecDeque<usize>> = const { RefCell::new(VecDeque::new()) };
    }

    fn reset_test_write_host() {
        TEST_WRITE_SLAB.with(|s| *s.borrow_mut() = WriteSlab::new());
        TEST_DEFERRED_COUNT.with(|c| c.set(0));
        TEST_SCHEDULED_WAKES.with(|q| q.borrow_mut().clear());
    }

    fn active_write_slots() -> usize {
        TEST_WRITE_SLAB.with(|s| {
            s.borrow()
                .slots
                .iter()
                .filter(|slot| !matches!(slot, WriteSlot::Vacant))
                .count()
        })
    }

    fn deferred_count() -> usize {
        TEST_DEFERRED_COUNT.with(Cell::get)
    }

    fn drain_scheduled_wakes() {
        while let Some(id) = TEST_SCHEDULED_WAKES.with(|q| q.borrow_mut().pop_front()) {
            write_on_wake::<MockWriteHost>(id);
        }
    }

    const MOCK_WRITE_WAKER_VTABLE: RawWakerVTable = RawWakerVTable::new(
        mock_write_waker_clone,
        mock_write_waker_wake,
        mock_write_waker_wake_by_ref,
        mock_write_waker_drop,
    );

    unsafe fn mock_write_waker_clone(data: *const ()) -> RawWaker {
        RawWaker::new(data, &MOCK_WRITE_WAKER_VTABLE)
    }

    unsafe fn mock_write_waker_wake(data: *const ()) {
        write_on_wake::<MockWriteHost>(data as usize);
    }

    unsafe fn mock_write_waker_wake_by_ref(data: *const ()) {
        write_on_wake::<MockWriteHost>(data as usize);
    }

    unsafe fn mock_write_waker_drop(_data: *const ()) {}

    impl WriteHost for MockWriteHost {
        type Controller = MockController;
        type Promise = MockPromise;
        type Resolve = MockResolve;
        type Error = String;

        fn with_slab<T>(
            f: impl FnOnce(&mut WriteSlab<MockController, MockResolve, String>) -> T,
        ) -> T {
            TEST_WRITE_SLAB.with(|s| f(&mut s.borrow_mut()))
        }

        fn enqueue(controller: &MockController, chunk: &[u8]) {
            controller.0.borrow_mut().chunks.push(chunk.to_vec());
        }

        fn close(controller: &MockController) {
            controller.0.borrow_mut().closed = true;
        }

        fn error(controller: &MockController, err: String) {
            controller.0.borrow_mut().errors.push(err);
        }

        fn new_deferred() -> (MockPromise, MockResolve) {
            TEST_DEFERRED_COUNT.with(|c| c.set(c.get() + 1));
            let resolved = Rc::new(Cell::new(false));
            (MockPromise(resolved.clone()), MockResolve(resolved))
        }

        fn resolve(resolve: MockResolve) {
            assert!(!resolve.0.replace(true), "promise resolved twice");
        }

        fn make_waker(id: usize) -> Waker {
            let raw = RawWaker::new(id as *const (), &MOCK_WRITE_WAKER_VTABLE);
            unsafe { Waker::from_raw(raw) }
        }

        fn schedule_wake(id: usize) {
            TEST_SCHEDULED_WAKES.with(|q| q.borrow_mut().push_back(id));
        }
    }

    type MockPollItem = Poll<Option<std::result::Result<Vec<u8>, String>>>;
    type MockItemQueue = Rc<RefCell<VecDeque<MockPollItem>>>;

    struct ManualStream {
        items: MockItemQueue,
        waker: Rc<RefCell<Option<Waker>>>,
        dropped: Rc<Cell<bool>>,
    }

    impl Stream for ManualStream {
        type Item = std::result::Result<Vec<u8>, String>;

        fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
            *self.waker.borrow_mut() = Some(cx.waker().clone());
            self.items.borrow_mut().pop_front().unwrap_or(Poll::Pending)
        }
    }

    impl Drop for ManualStream {
        fn drop(&mut self) {
            self.dropped.set(true);
        }
    }

    struct ManualStreamHandle {
        id: usize,
        items: MockItemQueue,
        waker: Rc<RefCell<Option<Waker>>>,
        dropped: Rc<Cell<bool>>,
    }

    fn make_manual_stream(items: Vec<MockPollItem>) -> ManualStreamHandle {
        let items = Rc::new(RefCell::new(VecDeque::from(items)));
        let waker = Rc::new(RefCell::new(None));
        let dropped = Rc::new(Cell::new(false));
        let stream = ManualStream {
            items: items.clone(),
            waker: waker.clone(),
            dropped: dropped.clone(),
        };
        let id = MockWriteHost::with_slab(|slab| slab.insert(Box::pin(stream)));
        ManualStreamHandle {
            id,
            items,
            waker,
            dropped,
        }
    }

    #[test]
    fn write_sync_ready_zero_promises_and_close() {
        reset_test_write_host();
        let ManualStreamHandle { id, dropped, .. } = make_manual_stream(vec![
            Poll::Ready(Some(Ok(b"one".to_vec()))),
            Poll::Ready(Some(Ok(b"two".to_vec()))),
            Poll::Ready(None),
        ]);
        let ctrl = MockController::new();

        assert!(write_on_pull::<MockWriteHost>(id, ctrl.clone()).is_none());
        assert!(write_on_pull::<MockWriteHost>(id, ctrl.clone()).is_none());
        assert!(write_on_pull::<MockWriteHost>(id, ctrl.clone()).is_none());

        assert_eq!(deferred_count(), 0);
        assert_eq!(
            ctrl.0.borrow().chunks,
            vec![b"one".to_vec(), b"two".to_vec()]
        );
        assert!(ctrl.0.borrow().closed);
        assert!(ctrl.0.borrow().errors.is_empty());
        assert!(dropped.get());
        assert_eq!(active_write_slots(), 0);
    }

    #[test]
    fn write_pending_wake_ready_and_spurious_wake() {
        reset_test_write_host();
        let ManualStreamHandle {
            id,
            items,
            waker: waker_slot,
            dropped,
        } = make_manual_stream(vec![Poll::Pending]);
        let ctrl = MockController::new();

        // First pull is pending -> returns deferred promise.
        let promise = write_on_pull::<MockWriteHost>(id, ctrl.clone()).expect("expected promise");
        assert!(!promise.is_resolved());
        assert_eq!(deferred_count(), 1);

        // Spurious wake while still pending leaves promise unresolved.
        let waker = waker_slot.borrow().clone().unwrap();
        waker.wake_by_ref();
        assert!(!promise.is_resolved());
        assert!(ctrl.0.borrow().chunks.is_empty());

        // Push a chunk and wake -> enqueues chunk and resolves promise.
        items
            .borrow_mut()
            .push_back(Poll::Ready(Some(Ok(b"async-chunk".to_vec()))));
        waker.wake();
        assert!(promise.is_resolved());
        assert_eq!(ctrl.0.borrow().chunks, vec![b"async-chunk".to_vec()]);
        assert!(!dropped.get());

        // Next pull hits EOF synchronously (zero new promises).
        items.borrow_mut().push_back(Poll::Ready(None));
        assert!(write_on_pull::<MockWriteHost>(id, ctrl.clone()).is_none());
        assert_eq!(deferred_count(), 1);
        assert!(ctrl.0.borrow().closed);
        assert!(dropped.get());
        assert_eq!(active_write_slots(), 0);
    }

    #[test]
    fn write_sync_and_async_error() {
        reset_test_write_host();
        // Sync error.
        let ManualStreamHandle {
            id: id1,
            dropped: dropped1,
            ..
        } = make_manual_stream(vec![Poll::Ready(Some(Err("sync-err".into())))]);
        let ctrl1 = MockController::new();
        assert!(write_on_pull::<MockWriteHost>(id1, ctrl1.clone()).is_none());
        assert_eq!(ctrl1.0.borrow().errors, vec!["sync-err".to_string()]);
        assert!(!ctrl1.0.borrow().closed);
        assert!(dropped1.get());
        assert_eq!(active_write_slots(), 0);

        // Async error.
        let ManualStreamHandle {
            id: id2,
            items: items2,
            waker: waker2,
            dropped: dropped2,
        } = make_manual_stream(vec![Poll::Pending]);
        assert_eq!(id2, id1); // Slot reused!
        let ctrl2 = MockController::new();
        let promise = write_on_pull::<MockWriteHost>(id2, ctrl2.clone()).expect("expected promise");
        assert!(!promise.is_resolved());

        items2
            .borrow_mut()
            .push_back(Poll::Ready(Some(Err("async-err".into()))));
        let waker = waker2.borrow().clone().unwrap();
        waker.wake();
        assert!(promise.is_resolved());
        assert_eq!(ctrl2.0.borrow().errors, vec!["async-err".to_string()]);
        assert!(dropped2.get());
        assert_eq!(active_write_slots(), 0);
    }

    #[test]
    fn write_cancel_while_waiting_resolves_promise_and_ignores_late_wake() {
        reset_test_write_host();
        let ManualStreamHandle {
            id,
            items,
            waker: waker_slot,
            dropped,
        } = make_manual_stream(vec![Poll::Pending]);
        let ctrl = MockController::new();

        let promise = write_on_pull::<MockWriteHost>(id, ctrl.clone()).expect("expected promise");
        let waker = waker_slot.borrow().clone().unwrap();
        assert!(!promise.is_resolved());
        assert!(!dropped.get());

        // Cancel while waiting -> drops stream, frees slot, resolves pending promise.
        write_on_cancel::<MockWriteHost>(id);
        assert!(dropped.get());
        assert!(promise.is_resolved());
        assert_eq!(active_write_slots(), 0);

        // Late wake after cancel is a harmless no-op.
        items
            .borrow_mut()
            .push_back(Poll::Ready(Some(Ok(b"late".to_vec()))));
        waker.wake();
        assert!(ctrl.0.borrow().chunks.is_empty());
        assert!(!ctrl.0.borrow().closed);
    }

    #[test]
    fn write_cancel_while_idle_drops_stream() {
        reset_test_write_host();
        let ManualStreamHandle { id, dropped, .. } =
            make_manual_stream(vec![Poll::Ready(Some(Ok(b"a".to_vec())))]);
        let ctrl = MockController::new();
        assert!(write_on_pull::<MockWriteHost>(id, ctrl.clone()).is_none());
        assert!(!dropped.get());

        write_on_cancel::<MockWriteHost>(id);
        assert!(dropped.get());
        assert_eq!(active_write_slots(), 0);
    }

    #[test]
    fn write_sync_self_wake_repolls_and_caps_loop() {
        reset_test_write_host();

        // Stream that calls wake_by_ref() synchronously N times before yielding a chunk.
        struct SelfWakingStream {
            remaining_yields: usize,
            chunk: Option<Vec<u8>>,
        }
        impl Stream for SelfWakingStream {
            type Item = std::result::Result<Vec<u8>, String>;
            fn poll_next(
                mut self: Pin<&mut Self>,
                cx: &mut Context<'_>,
            ) -> Poll<Option<Self::Item>> {
                if self.remaining_yields > 0 {
                    self.remaining_yields -= 1;
                    cx.waker().wake_by_ref();
                    Poll::Pending
                } else {
                    Poll::Ready(self.chunk.take().map(Ok))
                }
            }
        }

        // Case 1: 2 yields (within MAX_SYNC_REPOLLS) -> resolves synchronously with 0 promises.
        let id1 = MockWriteHost::with_slab(|slab| {
            slab.insert(Box::pin(SelfWakingStream {
                remaining_yields: 2,
                chunk: Some(b"fast".to_vec()),
            }))
        });
        let ctrl1 = MockController::new();
        assert!(write_on_pull::<MockWriteHost>(id1, ctrl1.clone()).is_none());
        assert_eq!(deferred_count(), 0);
        assert_eq!(ctrl1.0.borrow().chunks, vec![b"fast".to_vec()]);
        write_on_cancel::<MockWriteHost>(id1);

        // Case 2: exceeds MAX_SYNC_REPOLLS -> yields via deferred promise + schedule_wake.
        let id2 = MockWriteHost::with_slab(|slab| {
            slab.insert(Box::pin(SelfWakingStream {
                remaining_yields: MAX_SYNC_REPOLLS + 2,
                chunk: Some(b"deferred".to_vec()),
            }))
        });
        let ctrl2 = MockController::new();
        let promise = write_on_pull::<MockWriteHost>(id2, ctrl2.clone()).expect("expected promise");
        assert!(!promise.is_resolved());
        drain_scheduled_wakes();
        assert!(promise.is_resolved());
        assert_eq!(ctrl2.0.borrow().chunks, vec![b"deferred".to_vec()]);
        write_on_cancel::<MockWriteHost>(id2);
        assert_eq!(active_write_slots(), 0);
    }

    #[test]
    fn write_reentrant_cancel_during_poll_is_safe() {
        reset_test_write_host();
        let id_cell = Rc::new(Cell::new(0usize));
        let dropped = Rc::new(Cell::new(false));

        struct SelfCancellingStream {
            id: Rc<Cell<usize>>,
            dropped: Rc<Cell<bool>>,
        }
        impl Stream for SelfCancellingStream {
            type Item = std::result::Result<Vec<u8>, String>;
            fn poll_next(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
                write_on_cancel::<MockWriteHost>(self.id.get());
                Poll::Ready(Some(Ok(b"should-not-enqueue".to_vec())))
            }
        }
        impl Drop for SelfCancellingStream {
            fn drop(&mut self) {
                self.dropped.set(true);
            }
        }

        let id = MockWriteHost::with_slab(|slab| {
            slab.insert(Box::pin(SelfCancellingStream {
                id: id_cell.clone(),
                dropped: dropped.clone(),
            }))
        });
        id_cell.set(id);

        let ctrl = MockController::new();
        assert!(write_on_pull::<MockWriteHost>(id, ctrl.clone()).is_none());
        assert!(dropped.get());
        assert!(ctrl.0.borrow().chunks.is_empty());
        assert_eq!(active_write_slots(), 0);
    }

    #[test]
    fn write_reentrant_cancel_during_wake_resolves_promise() {
        reset_test_write_host();
        let id_cell = Rc::new(Cell::new(0usize));
        let dropped = Rc::new(Cell::new(false));
        let waker_slot: Rc<RefCell<Option<Waker>>> = Rc::new(RefCell::new(None));

        struct CancelOnSecondPoll {
            id: Rc<Cell<usize>>,
            dropped: Rc<Cell<bool>>,
            waker: Rc<RefCell<Option<Waker>>>,
            polled_once: bool,
        }
        impl Stream for CancelOnSecondPoll {
            type Item = std::result::Result<Vec<u8>, String>;
            fn poll_next(
                mut self: Pin<&mut Self>,
                cx: &mut Context<'_>,
            ) -> Poll<Option<Self::Item>> {
                if !self.polled_once {
                    self.polled_once = true;
                    *self.waker.borrow_mut() = Some(cx.waker().clone());
                    Poll::Pending
                } else {
                    write_on_cancel::<MockWriteHost>(self.id.get());
                    Poll::Pending
                }
            }
        }
        impl Drop for CancelOnSecondPoll {
            fn drop(&mut self) {
                self.dropped.set(true);
            }
        }

        let id = MockWriteHost::with_slab(|slab| {
            slab.insert(Box::pin(CancelOnSecondPoll {
                id: id_cell.clone(),
                dropped: dropped.clone(),
                waker: waker_slot.clone(),
                polled_once: false,
            }))
        });
        id_cell.set(id);

        let ctrl = MockController::new();
        let promise = write_on_pull::<MockWriteHost>(id, ctrl.clone()).expect("expected promise");
        assert!(!promise.is_resolved());

        let waker = waker_slot.borrow().clone().unwrap();
        waker.wake();
        assert!(dropped.get());
        assert!(promise.is_resolved());
        assert!(ctrl.0.borrow().chunks.is_empty());
        assert_eq!(active_write_slots(), 0);
    }
}
