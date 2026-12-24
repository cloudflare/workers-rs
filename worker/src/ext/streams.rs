//! Bridges between JS `ReadableStream`s and Rust streams, with no per-chunk closures.
//!
//! A read that is waiting on JS, and a Rust stream that is a `ReadableStream`'s source,
//! each live in a slot of a thread-local slab. JS reaches them by slot through one
//! static closure per direction, so a chunk costs no `Closure`, `FinalizationRegistry`
//! entry or Rust-side `Promise` wrapper. A slot's key carries a generation, bumped when
//! the slot is freed, so a callback that arrives after its read or stream is gone (a
//! read settling after its `ByteStream` was dropped, a finalizer after a cancel) finds
//! a stale key and is ignored rather than acting on the slot's next occupant.
//!
//! Re-entrancy: a slab is only borrowed to move state in and out. Wakers are woken,
//! Rust streams polled and dropped, and JS called only once the borrow has ended, as
//! any of them may come back into this module. A `JsValue` may be dropped inside a
//! borrow, since that never calls back into Rust.
//!
//! After a trap the module is reinstantiated with fresh slabs (see `crate::init`); a JS
//! callback still pending from the old instance holds the old instance's closure, which
//! throws on call instead of reaching the new slabs.

use std::cell::RefCell;
use std::mem;
use std::pin::Pin;
use std::ptr;
use std::task::{Context, Poll, RawWaker, RawWakerVTable, Waker};

use futures_util::{Stream, TryStream, TryStreamExt};
use js_sys::Uint8Array;
use wasm_bindgen::prelude::*;

use crate::{
    Error, ReadableStream, ReadableStreamDefaultReader, Request, Response, ResponseInitBuilder,
    Result,
};

// Read events (`on_read`) and source events (`on_source`); the numbers are shared with
// the JS below.
const READ_CHUNK: u32 = 0;
const READ_DONE: u32 = 1;
const READ_ERROR: u32 = 2;
const SOURCE_PULL: u32 = 0;
const SOURCE_PARK: u32 = 1;
const SOURCE_WAKE: u32 = 2;
const SOURCE_CANCEL: u32 = 3;

#[wasm_bindgen(inline_js = r#"
export function read(reader, onRead, id, generation) {
    reader.read().then(
        (result) => onRead(id, generation, result.done ? 1 : 0, result.value),
        (error) => onRead(id, generation, 2, error),
    );
}

export function cancel(reader) {
    try {
        reader.cancel().catch(() => {});
    } catch {}
}

// A source the stream lets go of without cancelling it, such as the body of a Response
// that is never sent, still frees its Rust stream. The registered target is `pull`,
// which the stream must keep for as long as it may still pull.
const sources = new FinalizationRegistry(([onSource, id, generation]) => {
    try {
        onSource(3, id, generation);
    } catch {}
});

export function source(onSource, id, generation) {
    const source = {
        pull(controller) {
            if (!onSource(0, id, generation, controller)) {
                return new Promise((resolve) => onSource(1, id, generation, resolve));
            }
        },
        cancel() {
            onSource(3, id, generation);
        },
    };
    sources.register(source.pull, [onSource, id, generation]);
    return new ReadableStream(source);
}

export function wake(onSource, id, generation) {
    queueMicrotask(() => onSource(2, id, generation));
}

export function enqueue(controller, resolve, chunk) {
    try {
        controller.enqueue(chunk.slice());
    } catch {}
    resolve?.();
}

export function close(controller, resolve) {
    try {
        controller.close();
    } catch {}
    resolve?.();
}

export function error(controller, resolve, reason) {
    try {
        controller.error(reason);
    } catch {}
    resolve?.();
}
"#)]
extern "C" {
    #[wasm_bindgen(js_name = read)]
    fn js_read(reader: &JsValue, on_read: &OnRead, id: u32, generation: u32);
    #[wasm_bindgen(js_name = cancel)]
    fn js_cancel(reader: &JsValue);
    #[wasm_bindgen(js_name = source)]
    fn js_source(on_source: &OnSource, id: u32, generation: u32) -> JsValue;
    #[wasm_bindgen(js_name = wake)]
    fn js_wake(on_source: &OnSource, id: u32, generation: u32);
    #[wasm_bindgen(js_name = enqueue)]
    fn js_enqueue(controller: &JsValue, resolve: Option<&JsValue>, chunk: &[u8]);
    #[wasm_bindgen(js_name = close)]
    fn js_close(controller: &JsValue, resolve: Option<&JsValue>);
    #[wasm_bindgen(js_name = error)]
    fn js_error(controller: &JsValue, resolve: Option<&JsValue>, reason: JsValue);
}

type OnRead = Closure<dyn Fn(u32, u32, u32, JsValue)>;
type OnSource = Closure<dyn Fn(u32, u32, u32, JsValue) -> bool>;

/// A Rust stream as a `ReadableStream` source.
type Body = Pin<Box<dyn Stream<Item = std::result::Result<Vec<u8>, JsValue>>>>;

thread_local! {
    static READS: RefCell<Slab<Read>> = const { RefCell::new(Slab::new()) };
    static SOURCES: RefCell<Slab<Source>> = const { RefCell::new(Slab::new()) };
    static ON_READ: OnRead = Closure::new(on_read);
    static ON_SOURCE: OnSource = Closure::new(on_source);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Key {
    id: u32,
    generation: u32,
}

/// Slots reused through a free list; each keeps its generation while vacant.
struct Slab<T> {
    slots: Vec<(u32, Option<T>)>,
    free: Vec<u32>,
}

impl<T> Slab<T> {
    const fn new() -> Self {
        Self {
            slots: Vec::new(),
            free: Vec::new(),
        }
    }

    fn insert(&mut self, value: T) -> Key {
        let id = match self.free.pop() {
            Some(id) => id,
            None => {
                self.slots.push((0, None));
                (self.slots.len() - 1) as u32
            }
        };
        let slot = &mut self.slots[id as usize];
        slot.1 = Some(value);
        Key {
            id,
            generation: slot.0,
        }
    }

    fn get_mut(&mut self, key: Key) -> Option<&mut T> {
        match self.slots.get_mut(key.id as usize)? {
            (generation, value) if *generation == key.generation => value.as_mut(),
            _ => None,
        }
    }

    /// The occupant of `id` whatever its generation, for a waker that has only the id.
    fn occupant_mut(&mut self, id: u32) -> Option<(Key, &mut T)> {
        let (generation, value) = self.slots.get_mut(id as usize)?;
        let key = Key {
            id,
            generation: *generation,
        };
        Some((key, value.as_mut()?))
    }

    fn remove(&mut self, key: Key) -> Option<T> {
        let (generation, value) = self.slots.get_mut(key.id as usize)?;
        if *generation != key.generation {
            return None;
        }
        let value = value.take()?;
        *generation = generation.wrapping_add(1);
        self.free.push(key.id);
        Some(value)
    }
}

/// A `reader.read()` in flight for a `ByteStream`.
enum Read {
    /// Not settled yet; the waker is the last poll's.
    Pending(Waker),
    /// Settled with a `READ_*` event and its value, waiting to be polled.
    Settled(u32, JsValue),
}

/// The static callback every read settles through.
fn on_read(id: u32, generation: u32, event: u32, value: JsValue) {
    let key = Key { id, generation };
    let waker = READS.with_borrow_mut(|reads| match reads.get_mut(key) {
        Some(read @ Read::Pending(_)) => match mem::replace(read, Read::Settled(event, value)) {
            Read::Pending(waker) => Some(waker),
            Read::Settled(..) => unreachable!(),
        },
        // The `ByteStream` was dropped or released its reader.
        _ => None,
    });
    if let Some(waker) = waker {
        waker.wake();
    }
}

/// A `ReadableStream` of bytes as a Rust `Stream` of chunks; also the body type of
/// `http::Request`/`http::Response` under the `http` feature, where a request without a
/// body is the empty stream.
///
/// The JS stream is kept as it was given and only locked to a reader on the first poll,
/// so `into_inner()` hands the original object back rather than re-wrapping the Rust side
/// as a new `ReadableStream`. Dropping a `ByteStream` that was polled cancels the stream,
/// as a dropped body should; `into_inner()` only releases the reader's lock, so a
/// consumer can continue from the chunks not yet read.
///
/// Each read settles into a slot of a thread-local slab through one static callback,
/// so reading costs no closure per chunk.
#[derive(Debug)]
pub struct ByteStream {
    raw: Option<ReadableStream<Uint8Array>>,
    reader: Option<ReadableStreamDefaultReader<Uint8Array>>,
    read: Option<Key>,
    done: bool,
}

// SAFETY: single-threaded target; see `crate::send`.
#[cfg(not(target_feature = "atomics"))]
unsafe impl Send for ByteStream {}

impl ByteStream {
    /// A stream that is already at its end.
    pub fn empty() -> Self {
        Self {
            raw: None,
            reader: None,
            read: None,
            done: true,
        }
    }

    /// Back to the JS `ReadableStream` this was made from, releasing the reader's lock;
    /// `None` for the empty stream.
    pub fn into_inner(mut self) -> Option<ReadableStream<Uint8Array>> {
        self.abandon_read();
        if let Some(reader) = self.reader.take() {
            let _ = reader.release_lock();
        }
        self.raw.take()
    }

    /// Frees the slot of a read in flight; when it settles, its key is stale.
    fn abandon_read(&mut self) {
        if let Some(key) = self.read.take() {
            let read = READS.with_borrow_mut(|reads| reads.remove(key));
            // A pending read's waker is dropped here, outside the borrow.
            drop(read);
        }
    }
}

impl From<ReadableStream<Uint8Array>> for ByteStream {
    fn from(stream: ReadableStream<Uint8Array>) -> Self {
        Self {
            raw: Some(stream),
            reader: None,
            read: None,
            done: false,
        }
    }
}

/// A stream of unknown chunk type is read as bytes, e.g. a KV or R2 value.
impl From<ReadableStream> for ByteStream {
    fn from(stream: ReadableStream) -> Self {
        stream.unchecked_into::<ReadableStream<Uint8Array>>().into()
    }
}

/// Cancels synchronously: the cancel promise's rejection is dropped in JS, and a read
/// still in flight resolves into a slot that is already free.
impl Drop for ByteStream {
    fn drop(&mut self) {
        self.abandon_read();
        if let Some(reader) = self.reader.take() {
            js_cancel(&reader);
        }
    }
}

impl ByteStream {
    fn poll_read(&mut self, cx: &mut Context<'_>) -> Poll<Result<Option<Vec<u8>>>> {
        if self.reader.is_none() {
            let Some(raw) = self.raw.as_ref() else {
                return Poll::Ready(Ok(None));
            };
            match raw.get_reader() {
                Ok(reader) => self.reader = Some(reader),
                Err(e) => return Poll::Ready(Err(e.into())),
            }
        }
        let mut waker = cx.waker().clone();
        let Some(key) = self.read else {
            let key = READS.with_borrow_mut(|reads| reads.insert(Read::Pending(waker)));
            self.read = Some(key);
            let reader = self.reader.as_ref().expect("reader acquired above");
            ON_READ.with(|on_read| js_read(reader, on_read, key.id, key.generation));
            return Poll::Pending;
        };
        let settled = READS.with_borrow_mut(|reads| match reads.get_mut(key) {
            Some(Read::Pending(pending)) => {
                mem::swap(pending, &mut waker);
                None
            }
            Some(Read::Settled(..)) => reads.remove(key),
            None => unreachable!("a read in flight keeps its slot"),
        });
        // `waker` is now the one replaced, or the unused clone: dropped outside the borrow.
        let Some(Read::Settled(event, value)) = settled else {
            return Poll::Pending;
        };
        self.read = None;
        Poll::Ready(match event {
            READ_CHUNK if value.is_undefined() => Ok(Some(Vec::new())),
            READ_CHUNK => Ok(Some(value.unchecked_into::<Uint8Array>().to_vec())),
            READ_DONE => Ok(None),
            READ_ERROR => Err(Error::from(value)),
            _ => unreachable!("unknown read event {event}"),
        })
    }
}

impl Stream for ByteStream {
    type Item = Result<Vec<u8>>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = self.get_mut();
        if this.done {
            return Poll::Ready(None);
        }
        let item = match futures_util::ready!(this.poll_read(cx)) {
            Ok(Some(chunk)) => Some(Ok(chunk)),
            Ok(None) => None,
            // The platform rejects pending reads with "aborted" when the other side goes
            // away; that is the end of the stream, not an error.
            Err(Error::Js(crate::JsException::Error(e))) if e.message() == "aborted" => None,
            Err(Error::Js(crate::JsException::Other(value))) if value == "aborted" => None,
            Err(e) => Some(Err(e)),
        };
        if !matches!(item, Some(Ok(_))) {
            this.done = true;
            this.reader = None;
        }
        Poll::Ready(item)
    }
}

#[cfg(feature = "http")]
impl http_body::Body for ByteStream {
    type Data = bytes::Bytes;
    type Error = Error;

    fn poll_frame(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<http_body::Frame<Self::Data>>>> {
        self.poll_next(cx)
            .map_ok(|chunk| http_body::Frame::data(bytes::Bytes::from(chunk)))
    }

    fn is_end_stream(&self) -> bool {
        self.done
    }
}

/// Turns a Rust byte stream into a JS `ReadableStream` of `Uint8Array` chunks,
/// the form `BodyInit` names; errors reject the read.
///
/// The stream rests in a slot of a thread-local slab, and the JS source's `pull` and
/// `cancel` reach it through one static callback. A chunk the stream has ready is
/// enqueued within `pull`, with no `Promise`; otherwise `pull` returns one that is
/// resolved once a wake, deferred to a microtask and coalesced while one is queued,
/// has polled the stream to its next chunk, end or error.
pub fn readable_stream_from<S>(stream: S) -> ReadableStream<Uint8Array>
where
    S: TryStream + 'static,
    S::Ok: Into<Vec<u8>>,
    S::Error: Into<Error>,
{
    let body: Body = Box::pin(
        stream
            .map_ok(Into::into)
            .map_err(|err| JsValue::from(err.into())),
    );
    let key = SOURCES.with_borrow_mut(|sources| sources.insert(Source::Idle(body)));
    ON_SOURCE
        .with(|on_source| js_source(on_source, key.id, key.generation))
        .unchecked_into()
}

/// A Rust stream behind a `ReadableStream`.
enum Source {
    /// No pull is outstanding.
    Idle(Body),
    /// Being polled: the stream is on the stack, and a wake meanwhile sets `woken`.
    Polling { woken: bool },
    /// The last poll was pending, so the pull's promise is outstanding (`resolve` is
    /// filled in by `SOURCE_PARK` as soon as `pull` creates it). `wake_queued` coalesces
    /// wakes until the queued one runs.
    Waiting {
        body: Body,
        controller: JsValue,
        resolve: Option<JsValue>,
        wake_queued: bool,
    },
}

/// The static callback every source event comes through. For `SOURCE_PULL`, whether
/// the pull is over (`false` asks `pull` for a promise to park).
fn on_source(event: u32, id: u32, generation: u32, value: JsValue) -> bool {
    let key = Key { id, generation };
    match event {
        SOURCE_PULL => {
            let body = SOURCES.with_borrow_mut(|sources| match sources.get_mut(key)? {
                source @ Source::Idle(_) => {
                    match mem::replace(source, Source::Polling { woken: false }) {
                        Source::Idle(body) => Some(body),
                        _ => unreachable!(),
                    }
                }
                _ => None,
            });
            // The stream only pulls once the previous pull is over, so it is Idle.
            body.is_none_or(|body| drive(key, body, value, None))
        }
        SOURCE_PARK => {
            SOURCES.with_borrow_mut(|sources| {
                if let Some(Source::Waiting { resolve, .. }) = sources.get_mut(key) {
                    *resolve = Some(value);
                }
            });
            true
        }
        SOURCE_WAKE => {
            let waiting = SOURCES.with_borrow_mut(|sources| match sources.get_mut(key)? {
                source @ Source::Waiting { .. } => {
                    match mem::replace(source, Source::Polling { woken: false }) {
                        Source::Waiting {
                            body,
                            controller,
                            resolve,
                            ..
                        } => Some((body, controller, resolve)),
                        _ => unreachable!(),
                    }
                }
                _ => None,
            });
            if let Some((body, controller, resolve)) = waiting {
                drive(key, body, controller, resolve);
            }
            true
        }
        // Cancelled, or the source was collected. A stream being polled is dropped by
        // `drive` once it finds its slot gone.
        SOURCE_CANCEL => {
            let source = SOURCES.with_borrow_mut(|sources| sources.remove(key));
            drop(source);
            true
        }
        _ => unreachable!("unknown source event {event}"),
    }
}

/// Polls a source's stream once and delivers the outcome to its controller, resolving
/// the pull's promise if there is one. Whether the pull is over.
fn drive(key: Key, mut body: Body, controller: JsValue, resolve: Option<JsValue>) -> bool {
    let waker = source_waker(key.id);
    let polled = body.as_mut().poll_next(&mut Context::from_waker(&waker));
    match polled {
        Poll::Ready(Some(Ok(chunk))) => {
            // Back to Idle before the enqueue, which may lead the stream to pull again.
            let cancelled = SOURCES.with_borrow_mut(|sources| match sources.get_mut(key) {
                Some(source) => {
                    *source = Source::Idle(body);
                    None
                }
                None => Some(body),
            });
            match cancelled {
                Some(body) => drop(body),
                None => js_enqueue(&controller, resolve.as_ref(), &chunk),
            }
            true
        }
        Poll::Ready(end) => {
            let live = SOURCES.with_borrow_mut(|sources| sources.remove(key).is_some());
            drop(body);
            match end {
                _ if !live => {}
                Some(Err(reason)) => js_error(&controller, resolve.as_ref(), reason),
                _ => js_close(&controller, resolve.as_ref()),
            }
            true
        }
        Poll::Pending => {
            let parked = SOURCES.with_borrow_mut(|sources| match sources.get_mut(key) {
                Some(source) => {
                    let woken = matches!(source, Source::Polling { woken: true });
                    *source = Source::Waiting {
                        body,
                        controller,
                        resolve,
                        wake_queued: woken,
                    };
                    Ok(woken)
                }
                None => Err(body),
            });
            match parked {
                Ok(woken) => {
                    if woken {
                        ON_SOURCE.with(|on_source| js_wake(on_source, key.id, key.generation));
                    }
                    false
                }
                Err(body) => {
                    drop(body);
                    true
                }
            }
        }
    }
}

/// A waker for the source in slot `id`. It owns nothing: the id is the data pointer.
/// A stale one, kept by a stream past its end, at worst wakes the slot's next occupant
/// spuriously, which costs it one extra poll.
fn source_waker(id: u32) -> Waker {
    const VTABLE: RawWakerVTable = RawWakerVTable::new(clone_waker, wake, wake, drop_waker);

    unsafe fn clone_waker(data: *const ()) -> RawWaker {
        RawWaker::new(data, &VTABLE)
    }

    unsafe fn wake(data: *const ()) {
        wake_source(data.addr() as u32);
    }

    unsafe fn drop_waker(_: *const ()) {}

    // SAFETY: the vtable never dereferences the data pointer and has nothing to free.
    unsafe { Waker::from_raw(RawWaker::new(ptr::without_provenance(id as usize), &VTABLE)) }
}

/// Never polls in place, as the waker may be called from anywhere, including within
/// the source's own poll; a source that is waiting gets one microtask queued.
fn wake_source(id: u32) {
    let queue = SOURCES.with_borrow_mut(|sources| match sources.occupant_mut(id)? {
        (_, Source::Polling { woken }) => {
            *woken = true;
            None
        }
        (key, Source::Waiting { wake_queued, .. }) if !*wake_queued => {
            *wake_queued = true;
            Some(key)
        }
        _ => None,
    });
    if let Some(key) = queue {
        ON_SOURCE.with(|on_source| js_wake(on_source, key.id, key.generation));
    }
}

impl Request {
    /// The body as a byte stream, if there is one.
    pub fn bytes_stream(&self) -> Option<ByteStream> {
        self.body().map(ByteStream::from)
    }
}

impl Response {
    /// The body as a byte stream, if there is one.
    pub fn bytes_stream(&self) -> Option<ByteStream> {
        self.body().map(ByteStream::from)
    }
}

impl ResponseInitBuilder {
    /// A response whose body is streamed from a Rust `Stream` of byte chunks.
    pub fn from_stream<S>(self, stream: S) -> Result<Response>
    where
        S: TryStream + 'static,
        S::Ok: Into<Vec<u8>>,
        S::Error: Into<Error>,
    {
        Ok(Response::new_with_readable_stream_and_init(
            Some(&readable_stream_from(stream)),
            &self.build(),
        )?)
    }
}
